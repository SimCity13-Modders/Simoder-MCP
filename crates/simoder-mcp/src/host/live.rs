#![forbid(unsafe_code)]

//! Live in-process host backend ([`LiveHostBackend`]) backed by actual Simoder files (`logs/`, `config.toon`,
//! `state.toon`, `native_trust.toon`, `mods/`), Win32 module enumeration, checked process memory reads,
//! real window PNG captures, Win32 viewport input, and `EAWebKit` semantic JS execution via ABI v2.

use std::fs::{self, File};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};

use super::live_session::{
    eval_router_op, execute_native_session, map_native_phase_to_stage, resolve_session_target,
};
use super::live_util::{format_utc_now, parse_hex_address, scan_mod_summaries};
use super::{
    ExternalModTool, HostDispatchProvider, HostExternalToolsBridge, HostLogFn, StandardHostBackend,
    UiJsEvalFn,
};
use crate::config::{DEFAULT_LOG_TAIL_LINES, MAX_LOG_TAIL_LINES, MAX_MEMORY_READ_BYTES};
use crate::types::{
    AllowedKey, LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest, RoadDrawType, StartupStage,
    ZoneType,
};

const CAPTURE_FRESHNESS_LIMIT: Duration = Duration::from_secs(30);
/// A host-owned operation that changes the active mod lifecycle state.
pub(crate) type ModControlFn = Arc<dyn Fn(&str, bool) -> Result<(), String> + Send + Sync>;
/// Read the loader's current mod snapshot.
pub(crate) type RuntimeSnapshotFn = Arc<dyn Fn() -> Result<JsonValue, String> + Send + Sync>;
/// Install the retail debug-tool overlay through the host's v5 capability (`ABI v5`).
pub(crate) type DebugToolOverlayFn =
    Arc<dyn Fn(Option<u32>, Option<u32>) -> Result<JsonValue, String> + Send + Sync>;
pub(super) const ROUTER_TIMEOUT_MS: u32 = 8_000;

/// How long one request waits for another request's owning-thread operation before it is refused.
///
/// The wait is bounded so a second client can never hold its HTTP connection behind a slow or stuck
/// game-thread read (`MiamiCenter/Simoder-DevTools-MCP#9`).
const SESSION_LOCK_TIMEOUT: Duration = Duration::from_millis(2_000);

struct CachedCapture {
    capture_id: String,
    hwnd: usize,
    captured_at: Instant,
    metadata: JsonValue,
    png_base64: String,
}

/// Live [`HostDispatchProvider`] serving real host logs, mod runtime files, process modules,
/// process memory inspection, Win32 window captures/input, and live `EAWebKit` semantic JS actions.
pub struct LiveHostBackend {
    pub(super) game_pid: u32,
    game_root: Option<PathBuf>,
    pub(super) js_bridge: Option<UiJsEvalFn>,
    host_log: Option<HostLogFn>,
    external_tools: Option<HostExternalToolsBridge>,
    mod_control: Option<ModControlFn>,
    runtime_snapshot: Option<RuntimeSnapshotFn>,
    debug_tool_overlay: Option<DebugToolOverlayFn>,
    fallback: StandardHostBackend,
    pub(super) session_mutex: Mutex<()>,
    capture_seq: AtomicU64,
    last_capture: Mutex<Option<CachedCapture>>,
}

impl LiveHostBackend {
    /// Construct a [`LiveHostBackend`] bound to `game_pid` and optional `<game_root>` without a JS bridge.
    pub fn new(game_pid: u32, game_root: Option<PathBuf>) -> Self {
        Self::with_js_bridge(game_pid, game_root, None)
    }

    /// Construct a [`LiveHostBackend`] bound to `game_pid`, optional `<game_root>`, and ABI v2 `js_bridge`.
    pub fn with_js_bridge(
        game_pid: u32,
        game_root: Option<PathBuf>,
        js_bridge: Option<UiJsEvalFn>,
    ) -> Self {
        Self {
            game_pid,
            game_root,
            js_bridge,
            host_log: None,
            external_tools: None,
            mod_control: None,
            runtime_snapshot: None,
            debug_tool_overlay: None,
            fallback: StandardHostBackend::new(game_pid),
            session_mutex: Mutex::new(()),
            capture_seq: AtomicU64::new(1),
            last_capture: Mutex::new(None),
        }
    }

    /// Acquire the single owning-thread operation slot within [`SESSION_LOCK_TIMEOUT`].
    ///
    /// Every live game read runs on the game's owning thread, so at most one runs at a time. A
    /// blocking acquire would hold this request's HTTP connection until the other operation finishes
    /// — or forever when the game thread is busy. Refusing after a bounded wait keeps the transport
    /// responsive and returns a structured, retryable refusal instead
    /// (`MiamiCenter/Simoder-DevTools-MCP#9`).
    pub(super) fn lock_session(&self) -> Result<parking_lot::MutexGuard<'_, ()>, McpToolError> {
        self.session_mutex
            .try_lock_for(SESSION_LOCK_TIMEOUT)
            .ok_or_else(|| {
                McpToolError::public(
                    "The game's owning thread is busy with another MCP operation (owning_thread_busy); inspect state and retry",
                )
            })
    }

    /// Attach the negotiated loader lifecycle callback.
    pub(crate) fn with_mod_control(mut self, control: Option<ModControlFn>) -> Self {
        self.mod_control = control;
        self
    }

    /// Attach the negotiated loader snapshot callback.
    pub(crate) fn with_runtime_snapshot(mut self, snapshot: Option<RuntimeSnapshotFn>) -> Self {
        self.runtime_snapshot = snapshot;
        self
    }

    /// Attach the negotiated v5 debug-tool overlay installation callback.
    pub(crate) fn with_debug_tool_overlay(mut self, overlay: Option<DebugToolOverlayFn>) -> Self {
        self.debug_tool_overlay = overlay;
        self
    }

    /// Attach an optional [`HostLogFn`] forwarding MCP events into `Simoder`'s console pipeline.
    pub fn with_host_log(mut self, host_log: Option<HostLogFn>) -> Self {
        self.host_log = host_log;
        self
    }

    /// Attach an optional [`HostExternalToolsBridge`] for `Simoder` host-registered mod tools.
    pub fn with_external_tools(
        mut self,
        external_tools: Option<HostExternalToolsBridge>,
    ) -> Self {
        self.external_tools = external_tools;
        self
    }

    /// Borrow the underlying [`StandardHostBackend`] (for decoupled mod tool registration).
    pub const fn fallback(&self) -> &StandardHostBackend {
        &self.fallback
    }

    fn simoder_dir(&self) -> Option<PathBuf> {
        self.game_root.as_ref().map(|root| root.join("simoder"))
    }

    fn capture_live_window_impl(&self, target: &str) -> Result<(JsonValue, String), McpToolError> {
        #[cfg(windows)]
        {
            let (win, png_base64) =
                super::win32_live::capture_process_window_for_target(self.game_pid, target)
                    .map_err(McpToolError::public)?;
            let seq = self.capture_seq.fetch_add(1, Ordering::Relaxed);
            let capture_id = format!("live-cap-{}-{seq}", self.game_pid);
            let captured_at_utc = format_utc_now();
            let metadata = json!({
                "captureId": capture_id,
                "capturedAtUtc": captured_at_utc,
                "window": {
                    "handle": win.handle,
                    "processId": win.process_id,
                    "processName": "SimCity.exe",
                    "title": win.title,
                    "left": win.left,
                    "top": win.top,
                    "width": win.width,
                    "height": win.height,
                    "clientLeft": win.client_left,
                    "clientTop": win.client_top,
                    "clientWidth": win.client_width,
                    "clientHeight": win.client_height,
                    "isForeground": win.is_foreground,
                    "isAllowed": true
                },
                "accessibleControls": []
            });
            *self.last_capture.lock() = Some(CachedCapture {
                capture_id,
                hwnd: win.handle,
                captured_at: Instant::now(),
                metadata: metadata.clone(),
                png_base64: png_base64.clone(),
            });
            Ok((metadata, png_base64))
        }
        #[cfg(not(windows))]
        {
            let _ = &self.capture_seq;
            Err(McpToolError::public(
                "window capture is only supported on Windows hosts",
            ))
        }
    }
}

impl HostDispatchProvider for LiveHostBackend {
    fn native_session(&self, request: NativeSessionRequest) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        execute_native_session(
            self.js_bridge.as_ref(),
            self.game_pid,
            request,
            &format_utc_now,
        )
    }

    fn read_game_memory(&self, address: &str, length: i64) -> Result<JsonValue, McpToolError> {
        if length <= 0 || length > MAX_MEMORY_READ_BYTES {
            return Err(McpToolError::public(format!(
                "length {length} out of bounds 1..={MAX_MEMORY_READ_BYTES}"
            )));
        }
        let parsed = parse_hex_address(address)?;
        #[cfg(windows)]
        {
            let bytes = super::win32_live::read_process_memory_checked(parsed, length as usize)
                .map_err(McpToolError::public)?;
            let digest = hex::encode(Sha256::digest(&bytes));
            Ok(json!({
                "processId": self.game_pid,
                "address": format!("0x{parsed:08X}"),
                "length": bytes.len(),
                "hex": hex::encode(&bytes),
                "sha256": digest,
                "readAtUtc": format_utc_now()
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = parsed;
            Err(McpToolError::public(
                "live memory inspection is only supported on Windows",
            ))
        }
    }

    fn get_game_modules(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        {
            let modules = super::win32_live::enumerate_process_modules(self.game_pid)
                .map_err(McpToolError::public)?;
            let projected: Vec<JsonValue> = modules
                .into_iter()
                .map(|m| {
                    json!({
                        "name": m.name,
                        "path": m.path,
                        "baseAddress": format!("0x{:08X}", m.base_address),
                        "imageSize": m.image_size
                    })
                })
                .collect();
            Ok(json!({
                "result": {
                    "processId": self.game_pid,
                    "observedAtUtc": format_utc_now(),
                    "modules": projected
                }
            }))
        }
        #[cfg(not(windows))]
        {
            Err(McpToolError::public(
                "module enumeration is only supported on Windows",
            ))
        }
    }

    fn export_game_code(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        {
            let root = self.game_root.as_deref().ok_or_else(|| McpToolError::public("game root unavailable for code export"))?;
            super::code_export::export_game_code(self.game_pid, root).map_err(McpToolError::public)
        }
        #[cfg(not(windows))]
        {
            Err(McpToolError::public("live code export is only supported on Windows"))
        }
    }

    fn log_event(&self, level: &str, source: &str, message: &str) {
        if let Some(cb) = &self.host_log {
            cb(level, source, message);
        }
    }

    fn set_mod_enabled(&self, mod_id: &str, enabled: bool) -> Result<JsonValue, McpToolError> {
        let control = self.mod_control.as_ref().ok_or_else(|| McpToolError::public("Live mod control is unavailable: no host mod-control capability is connected"))?;
        control(mod_id, enabled).map_err(McpToolError::public)?;
        Ok(json!({ "result": { "modId": mod_id, "enabled": enabled, "scope": "global", "note": "Region overrides and asynchronous script initialization can change the effective runtime state." } }))
    }

    fn close_game(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        {
            let target = super::win32_live::select_game_window(self.game_pid)
                .map_err(McpToolError::public)?;
            let requested = super::win32_live::post_close_window(target.handle);
            Ok(json!({
                "result": {
                    "requested": requested,
                    "status": if requested { "close_queued" } else { "post_failed" },
                    "processId": self.game_pid,
                    "note": "Normal exit requested via WM_CLOSE without force termination."
                }
            }))
        }
        #[cfg(not(windows))]
        {
            Err(McpToolError::public("Live game close is only supported on Windows"))
        }
    }

    fn start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let regions = eval_router_op(self.js_bridge.as_ref(), json!({"op":"regions"}), ROUTER_TIMEOUT_MS)?;
        let latest = if matches!(mode, LaunchMode::Continue) {
            let result = eval_router_op(self.js_bridge.as_ref(), json!({"op":"eval-ui-bridge", "method":"RequestGameData", "verb":"LatestBox"}), ROUTER_TIMEOUT_MS)?;
            Some(result.get("response").cloned().ok_or_else(|| McpToolError::public("Latest city response is incomplete"))?)
        } else { None };
        let target = resolve_session_target(&regions, latest.as_ref(), mode, region_name, city_name)?;
        let observed = eval_router_op(self.js_bridge.as_ref(), json!({"op":"observe"}), ROUTER_TIMEOUT_MS)?;
        if observed.get("loadingFinalized").and_then(JsonValue::as_bool) == Some(true)
            && observed.get("regionId") == target.get("regionId")
            && observed.get("cityId") == target.get("cityId")
            && observed.get("cityUid") == target.get("cityUid") {
            return Ok(json!({"result":{"completed":true,"alreadyActive":true,"target":target,"observation":observed}}));
        }
        if observed.get("phase").and_then(JsonValue::as_str) != Some("main_menu")
            || observed.get("offlineMode").and_then(JsonValue::as_bool) != Some(true) {
            return Err(McpToolError::public("Starting a different city requires a confirmed offline main menu; no load was dispatched"));
        }
        let parse_target = |field: &str| -> Result<u32, McpToolError> {
            target.get(field).and_then(JsonValue::as_str).and_then(|value| value.parse::<u32>().ok())
                .ok_or_else(|| McpToolError::public("Resolved city identity is invalid"))
        };
        let request = NativeSessionRequest {
            operation: NativeSessionOperation::LoadCity,
            region_id: Some(parse_target("regionId")?),
            city_id: Some(parse_target("cityId")?),
            template_id: None,
            name: None,
            argument: Some(parse_target("cityUid")?.to_string()),
            timeout_seconds: 90,
        };
        execute_native_session(self.js_bridge.as_ref(), self.game_pid, request, &format_utc_now)
    }

    fn get_startup_state(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        let windows = super::win32_live::list_process_windows(self.game_pid);
        #[cfg(not(windows))]
        let windows: Vec<()> = Vec::new();

        #[cfg(windows)]
        let projected_windows: Vec<JsonValue> = windows
            .iter()
            .map(|w| {
                json!({
                    "handle": w.handle,
                    "processId": w.process_id,
                    "title": w.title,
                    "width": w.width,
                    "height": w.height,
                    "isForeground": w.is_foreground
                })
            })
            .collect();
        #[cfg(not(windows))]
        let projected_windows: Vec<JsonValue> = Vec::new();

        let native_obs = self
            .js_bridge
            .as_ref()
            .and_then(|_| eval_router_op(self.js_bridge.as_ref(), json!({"op": "observe"}), 2_000).ok());

        let observed_stage = native_obs.as_ref().and_then(map_native_phase_to_stage);
        let stage_enum = observed_stage.unwrap_or(StartupStage::GameStarting);
        let stage_val = serde_json::to_value(stage_enum).unwrap_or_else(|_| json!("gameStarting"));

        Ok(json!({
            "sessionId": format!("live-pid-{}", self.game_pid),
            "target": {
                "mode": "observe",
                "gamePid": self.game_pid,
                "gameRoot": self.game_root.as_ref().map(|p| p.display().to_string()),
            },
            "stage": stage_val,
            "source": if observed_stage.is_some() { "nativeObservation" } else { "processObservation" },
            "confidence": if observed_stage.is_some() { 1.0 } else { 0.3 },
            "humanAction": null,
            "nativeObservation": native_obs,
            "updatedAtUtc": format_utc_now(),
            "processes": [{ "pid": self.game_pid, "name": "SimCity.exe" }],
            "windows": projected_windows,
            "timeline": []
        }))
    }

    fn capture_window(&self, target: &str) -> Result<(JsonValue, String), McpToolError> {
        let _guard = self.lock_session()?;
        self.capture_live_window_impl(target)
    }

    fn click(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
    ) -> Result<JsonValue, McpToolError> {
        if !normalized_x.is_finite()
            || !normalized_y.is_finite()
            || !(0.0..=1.0).contains(&normalized_x)
            || !(0.0..=1.0).contains(&normalized_y)
        {
            return Err(McpToolError::public(
                "normalizedX and normalizedY must be finite values within 0.0..=1.0",
            ));
        }

        let hwnd = {
            let guard = self.last_capture.lock();
            let Some(cap) = guard.as_ref() else {
                return Err(McpToolError::public(
                    "capture_id unknown: call simcity_capture_window before clicking",
                ));
            };
            if cap.capture_id != capture_id {
                return Err(McpToolError::public(format!(
                    "stale or mismatched captureId '{capture_id}' (latest is '{}')",
                    cap.capture_id
                )));
            }
            if cap.captured_at.elapsed() > CAPTURE_FRESHNESS_LIMIT {
                return Err(McpToolError::public(format!(
                    "captureId '{capture_id}' expired (>30s old); capture again before clicking"
                )));
            }
            cap.hwnd
        };

        #[cfg(windows)]
        {
            let (cx, cy) =
                super::win32_live::send_client_click(self.game_pid, hwnd, normalized_x, normalized_y)
                    .map_err(McpToolError::public)?;
            Ok(json!({
                "result": {
                    "accepted": true,
                    "captureId": capture_id,
                    "clientX": cx,
                    "clientY": cy,
                    "mechanism": "win32-postmessage"
                }
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = hwnd;
            Err(McpToolError::public(
                "window click injection is only supported on Windows hosts",
            ))
        }
    }

    fn click_at(&self, normalized_x: f64, normalized_y: f64) -> Result<JsonValue, McpToolError> {
        if !normalized_x.is_finite()
            || !normalized_y.is_finite()
            || !(0.0..=1.0).contains(&normalized_x)
            || !(0.0..=1.0).contains(&normalized_y)
        {
            return Err(McpToolError::public(
                "normalizedX and normalizedY must be finite values within 0.0..=1.0",
            ));
        }
        #[cfg(windows)]
        {
            // The page rect is the client area, so the same normalized point applies; the window
            // itself is re-verified as owned by the game process before any message is posted.
            let win = super::win32_live::select_game_window(self.game_pid)
                .map_err(McpToolError::public)?;
            let (cx, cy) = super::win32_live::send_client_click(
                self.game_pid,
                win.handle,
                normalized_x,
                normalized_y,
            )
            .map_err(McpToolError::public)?;
            Ok(json!({
                "result": {
                    "accepted": true,
                    "clientX": cx,
                    "clientY": cy,
                    "mechanism": "win32-postmessage",
                    "verified": "window-ownership",
                    "capturedAt": JsonValue::Null
                }
            }))
        }
        #[cfg(not(windows))]
        {
            Err(McpToolError::public(
                "window click injection is only supported on Windows hosts",
            ))
        }
    }

    fn drag(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        for val in [start_x, start_y, end_x, end_y] {
            if !val.is_finite() || !(0.0..=1.0).contains(&val) {
                return Err(McpToolError::public(
                    "startX, startY, endX, and endY must be finite values within 0.0..=1.0",
                ));
            }
        }

        let hwnd = {
            let guard = self.last_capture.lock();
            let Some(cap) = guard.as_ref() else {
                return Err(McpToolError::public(
                    "capture_id unknown: call simcity_capture_window before dragging",
                ));
            };
            if cap.capture_id != capture_id {
                return Err(McpToolError::public(format!(
                    "stale or mismatched captureId '{capture_id}' (latest is '{}')",
                    cap.capture_id
                )));
            }
            if cap.captured_at.elapsed() > CAPTURE_FRESHNESS_LIMIT {
                return Err(McpToolError::public(format!(
                    "captureId '{capture_id}' expired (>30s old); capture again before dragging"
                )));
            }
            cap.hwnd
        };

        #[cfg(windows)]
        {
            let clamped_steps = steps.clamp(4, 40);
            let ((sx, sy), (ex, ey)) = super::win32_live::send_client_drag(
                self.game_pid,
                hwnd,
                start_x,
                start_y,
                end_x,
                end_y,
                clamped_steps,
            )
            .map_err(McpToolError::public)?;
            Ok(json!({
                "result": {
                    "accepted": true,
                    "captureId": capture_id,
                    "startClientX": sx,
                    "startClientY": sy,
                    "endClientX": ex,
                    "endClientY": ey,
                    "steps": clamped_steps,
                    "mechanism": "win32-postmessage-drag"
                }
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = (hwnd, steps);
            Err(McpToolError::public(
                "window drag injection is only supported on Windows hosts",
            ))
        }
    }

    fn send_key(&self, target: &str, key: AllowedKey) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        {
            let vk = match key {
                AllowedKey::Escape => super::win32_live::VK_ESCAPE,
                AllowedKey::Enter => super::win32_live::VK_RETURN,
                AllowedKey::Space => super::win32_live::VK_SPACE,
            };
            let win = super::win32_live::select_window_for_target(self.game_pid, target)
                .map_err(McpToolError::public)?;
            super::win32_live::send_window_key(self.game_pid, win.handle, vk)
                .map_err(McpToolError::public)?;
            let key_str: &'static str = key.into();
            Ok(json!({
                "result": {
                    "accepted": true,
                    "key": key_str.to_ascii_lowercase(),
                    "handle": win.handle
                }
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = (target, key);
            Err(McpToolError::public(
                "window key injection is only supported on Windows hosts",
            ))
        }
    }

    fn confirm_stage(
        &self,
        capture_id: &str,
        stage: StartupStage,
        confidence: f64,
        note: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        {
            let capture = self.last_capture.lock();
            let current = capture.as_ref().ok_or_else(|| McpToolError::public("captureId unknown: capture a window before confirming a stage"))?;
            if current.capture_id != capture_id || current.captured_at.elapsed() > CAPTURE_FRESHNESS_LIMIT {
                return Err(McpToolError::public("captureId is stale or does not match the latest capture"));
            }
        }
        let mut state = self.get_startup_state()?;
        state["stage"] = serde_json::to_value(stage).unwrap_or_else(|_| json!("mainMenu"));
        state["source"] = json!("aiConfirmed");
        state["confidence"] = json!(confidence);
        state["confirmedCaptureId"] = json!(capture_id);
        state["note"] = json!(note);
        Ok(state)
    }

    fn wait_for_stage(
        &self,
        stage: StartupStage,
        timeout_seconds: i64,
    ) -> Result<JsonValue, McpToolError> {
        let deadline = Instant::now() + Duration::from_secs(timeout_seconds.clamp(1, 300) as u64);
        let expected_json = serde_json::to_value(stage).unwrap_or_else(|_| json!("mainMenu"));
        loop {
            let state = self.get_startup_state()?;
            if state["stage"] == expected_json {
                return Ok(state);
            }
            if Instant::now() >= deadline {
                return Err(McpToolError::public(format!("Timed out waiting for stage {expected_json}; last observed stage: {}", state["stage"])));
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    fn get_diagnostics(&self) -> Result<(JsonValue, Option<String>), McpToolError> {
        let state = self.get_startup_state()?;
        let logs = self.get_logs(None, 40)?;
        let recent_lines = logs
            .get("result")
            .and_then(|r| r.get("lines"))
            .cloned()
            .unwrap_or_else(|| json!([]));

        let module_names: Vec<String> = self
            .get_game_modules()
            .ok()
            .and_then(|v| {
                v.get("result")?
                    .get("modules")?
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|m| m.get("name").and_then(JsonValue::as_str).map(String::from))
                            .collect()
                    })
            })
            .unwrap_or_default();

        let cached = self.last_capture.lock();
        let (last_cap_meta, png_opt) = if let Some(cap) = cached.as_ref() {
            (cap.metadata.clone(), Some(cap.png_base64.clone()))
        } else {
            drop(cached);
            match self.capture_live_window_impl("auto") {
                Ok((meta, b64)) => (meta, Some(b64)),
                Err(_) => (JsonValue::Null, None),
            }
        };

        Ok((
            json!({
                "state": state,
                "overlayModules": module_names,
                "recentLogLines": recent_lines,
                "lastCapture": last_cap_meta,
                "generatedAtUtc": format_utc_now()
            }),
            png_opt,
        ))
    }

    fn get_runtime_state(&self) -> Result<JsonValue, McpToolError> {
        let now = format_utc_now();
        let loader_state = self.runtime_snapshot.as_ref().map(|snapshot| snapshot().map_err(McpToolError::public)).transpose()?;
        let Some(root) = self.game_root.as_ref() else {
            return Ok(json!({
                "result": {
                    "available": loader_state.is_some(),
                    "fresh": loader_state.is_some(),
                    "message": "gameRoot unavailable for filesystem inspection",
                    "snapshot": {"loaderState": loader_state},
                    "readAtUtc": now
                }
            }));
        };
        let simoder_dir = root.join("simoder");
        let config_raw = fs::read_to_string(simoder_dir.join("config.toon")).ok();
        let state_raw = fs::read_to_string(simoder_dir.join("state.toon")).ok();
        let region_mods_raw = fs::read_to_string(simoder_dir.join("region_mods.toon")).ok();
        let trust_raw = fs::read_to_string(simoder_dir.join("native_trust.toon")).ok();
        let mods_dir = root.join("mods");
        let mods = scan_mod_summaries(&mods_dir);
        #[cfg(windows)]
        let dev_console = Some(super::win32_live::inspect_developer_console_mode());
        #[cfg(not(windows))]
        let dev_console: Option<JsonValue> = None;

        Ok(json!({
            "result": {
                "available": loader_state.is_some(),
                "fresh": loader_state.is_some(),
                "message": if loader_state.is_some() { "Loader and filesystem observations read now; component snapshots are not atomic" } else { "Runtime snapshot unavailable; snapshot contains filesystem observations only" },
                "readAtUtc": now,
                "snapshot": {
                    "gamePid": self.game_pid,
                    "gameRoot": root.display().to_string(),
                    "modsDirectory": mods_dir.display().to_string(),
                    "discoveredMods": mods,
                    "configToon": config_raw,
                    "stateToon": state_raw,
                    "regionModsToon": region_mods_raw,
                    "nativeTrustToon": trust_raw,
                    "developerConsole": dev_console,
                    "loaderState": loader_state,
                }
            }
        }))
    }

    fn get_logs(&self, mod_id: Option<&str>, limit: i64) -> Result<JsonValue, McpToolError> {
        let bounded = if limit <= 0 {
            DEFAULT_LOG_TAIL_LINES as usize
        } else {
            limit.min(MAX_LOG_TAIL_LINES) as usize
        };

        let mut lines = Vec::new();
        if let Some(simoder_dir) = self.simoder_dir() {
            let log_path = simoder_dir.join("logs").join("sc13modloader.log");
            if let Ok(file) = File::open(&log_path) {
                let reader = BufReader::new(file);
                let tag = mod_id.map(|id| format!("[{id}]"));
                let mut matched = VecDeque::with_capacity(bounded);
                for line in reader.lines().map_while(Result::ok) {
                    if tag.as_ref().is_some_and(|tag| !line.contains(tag)) { continue; }
                    if matched.len() == bounded { matched.pop_front(); }
                    matched.push_back(line);
                }
                lines.extend(matched);
            }
        }

        Ok(json!({
            "result": {
                "lines": lines,
                "modId": mod_id,
                "readAtUtc": format_utc_now()
            }
        }))
    }

    fn get_capabilities(&self) -> JsonValue {
        let mut caps = self.fallback.get_capabilities();
        caps["result"]["eawebkitSemanticBridgeReady"] = json!(self.js_bridge.is_some());
        caps["result"]["loaderControlReady"] = json!(self.mod_control.is_some());
        caps["result"]["bridgeTelemetryTransportConfigured"] = json!(self.js_bridge.is_some());
        caps["result"]["debugToolOverlayReady"] = json!(self.debug_tool_overlay.is_some());
        caps["result"]["gameCodeExportConfigured"] = json!(cfg!(windows)
            && self.game_pid == std::process::id() && self.game_root.is_some());
        caps["result"]["decoupledModToolsRegistered"] = json!(self.list_external_mod_tools().len());
        caps["result"]["openScpExtensions"] = if self.js_bridge.is_some() {
            json!(["simoder_inspect_sldelta", "simoder_eval_ui_bridge"])
        } else {
            json!(["simoder_inspect_sldelta"])
        };
        caps
    }

    fn get_service_info(&self) -> JsonValue {
        self.fallback.get_service_info()
    }

    fn unlock_debug_tools(
        &self,
        category: Option<u32>,
        ui_category: Option<u32>,
    ) -> Result<JsonValue, McpToolError> {
        let overlay = self.debug_tool_overlay.as_ref().ok_or_else(|| {
            McpToolError::public(
                "Live debug-tool overlay installation is unavailable: no host v5 overlay capability is connected",
            )
        })?;
        let payload = overlay(category, ui_category).map_err(McpToolError::public)?;
        Ok(json!({ "result": payload }))
    }

    fn get_bridge_telemetry(&self, channel: Option<&str>) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let result = eval_router_op(
            self.js_bridge.as_ref(),
            json!({ "op": "bridge-telemetry", "channel": channel }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": result }))
    }

    fn inspect_sldelta(&self, payload_hex: &str) -> Result<JsonValue, McpToolError> {
        self.fallback.inspect_sldelta(payload_hex)
    }

    fn eval_ui_bridge(&self, method: &str, verb: &str) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let res = eval_router_op(
            self.js_bridge.as_ref(),
            json!({
                "op": "eval-ui-bridge",
                "method": method,
                "verb": verb
            }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": res }))
    }

    fn get_build_tools(&self, category: Option<&str>) -> Result<JsonValue, McpToolError> {
        self.get_build_tools_live(category)
    }

    fn select_tool(
        &self,
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
    ) -> Result<JsonValue, McpToolError> {
        self.select_tool_live(tool_id, deselect, road_draw_type)
    }

    fn move_camera(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        self.move_camera_live(x, y, z, rotate)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_road(
        &self,
        tool_id: Option<u32>,
        draw_type: RoadDrawType,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.build_road_live(tool_id, draw_type, start_x, start_y, end_x, end_y, steps)
    }

    #[allow(clippy::too_many_arguments)]
    fn assign_zone(
        &self,
        zone_type: ZoneType,
        tool_id: Option<u32>,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.assign_zone_live(zone_type, tool_id, start_x, start_y, end_x, end_y, steps)
    }

    fn place_building(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
    ) -> Result<JsonValue, McpToolError> {
        self.place_building_live(tool_id, normalized_x, normalized_y, rotate_steps)
    }

    fn list_external_mod_tools(&self) -> Vec<ExternalModTool> {
        let mut tools = self
            .external_tools
            .as_ref()
            .map(|b| (b.list_tools)())
            .unwrap_or_default();
        tools.extend(self.fallback.list_external_mod_tools());
        tools
    }

    fn inspect_ui_tree(
        &self,
        control_id: Option<u32>,
        max_depth: u32,
        visible_only: bool,
        max_nodes: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.inspect_ui_tree_live(control_id, max_depth, visible_only, max_nodes)
    }

    fn query_ui_dom(
        &self,
        selector: &str,
        limit: u32,
        include_computed_style: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.query_ui_dom_live(selector, limit, include_computed_style)
    }

    fn get_ui_state(&self) -> Result<JsonValue, McpToolError> {
        self.get_ui_state_live()
    }

    fn invoke_external_mod_tool(
        &self,
        tool_name: &str,
        arguments: &JsonValue,
        granted: &[String],
    ) -> Result<JsonValue, McpToolError> {
        if self
            .fallback
            .list_external_mod_tools()
            .iter()
            .any(|t| t.definition.name == tool_name)
        {
            return self
                .fallback
                .invoke_external_mod_tool(tool_name, arguments, granted);
        }
        if let Some(bridge) = &self.external_tools {
            return (bridge.invoke_tool)(tool_name, arguments, granted);
        }
        self.fallback
            .invoke_external_mod_tool(tool_name, arguments, granted)
    }
}

#[cfg(test)]
mod loader_bridge_tests {
    use super::*;

    /// Propagate loader success and failure and expose only a real snapshot as fresh.
    #[test]
    fn loader_control_and_snapshot_use_host_callbacks() {
        let backend = LiveHostBackend::new(1, None)
            .with_mod_control(Some(Arc::new(|id, enabled| {
                if id == "example.mod" && enabled { Ok(()) } else { Err("rejected".into()) }
            })))
            .with_runtime_snapshot(Some(Arc::new(|| Ok(json!({"authoringMods": [{"modId": "example.mod"}]})))));
        assert_eq!(backend.get_capabilities()["result"]["loaderControlReady"], true);
        assert_eq!(backend.set_mod_enabled("example.mod", true).unwrap()["result"]["enabled"], true);
        assert!(backend.set_mod_enabled("unknown", false).is_err());
        let state = backend.get_runtime_state().unwrap();
        assert_eq!(state["result"]["fresh"], true);
        assert_eq!(state["result"]["snapshot"]["loaderState"]["authoringMods"][0]["modId"], "example.mod");
    }

    /// @summary Stage confirmation cannot claim an observation without a matching capture.
    #[test]
    fn stage_confirmation_requires_capture() {
        let backend = LiveHostBackend::new(1, None);
        assert!(backend.confirm_stage("missing", StartupStage::MainMenu, 1.0, None).is_err());
    }

    /// @summary A process or window alone cannot establish that the game reached its menu.
    #[test]
    fn startup_without_bridge_is_only_a_process_observation() {
        let state = LiveHostBackend::new(std::process::id(), None).get_startup_state().unwrap();
        assert_eq!(state["stage"], "gameStarting");
        assert_eq!(state["source"], "processObservation");
        assert_eq!(state["confidence"], 0.3);
    }

    /// @summary Waiting reports a timeout instead of claiming an unobserved stage.
    #[test]
    fn wait_for_stage_distinguishes_success_from_timeout() {
        let backend = LiveHostBackend::new(std::process::id(), None);
        assert!(backend.wait_for_stage(StartupStage::GameStarting, 1).is_ok());
        assert!(backend.wait_for_stage(StartupStage::MainMenu, 1).is_err());
    }

    /// The v5 overlay bridge forwards the host payload and fails closed when no bridge is connected.
    #[test]
    fn debug_tool_overlay_uses_host_bridge_and_fails_closed_when_absent() {
        let backend = LiveHostBackend::new(1, None);
        assert!(backend.unlock_debug_tools(None, None).is_err());
        let backend = LiveHostBackend::new(1, None).with_debug_tool_overlay(Some(Arc::new(
            |category, ui_category| {
                Ok(json!({
                    "patches": [],
                    "selectableVerified": false,
                    "category": category,
                    "uiCategory": ui_category
                }))
            },
        )));
        let result = backend.unlock_debug_tools(Some(7), Some(9)).unwrap();
        assert_eq!(result["result"]["selectableVerified"], false);
        assert_eq!(result["result"]["category"], 7);
        assert_eq!(result["result"]["uiCategory"], 9);
    }

    /// @summary A second owning-thread request is refused after a bounded wait instead of hanging.
    #[test]
    fn session_lock_refuses_a_second_client_after_a_bounded_wait() {
        let backend = LiveHostBackend::new(1, None);
        let held = backend.session_mutex.lock();
        let started = Instant::now();
        assert!(backend.lock_session().is_err());
        assert!(started.elapsed() >= SESSION_LOCK_TIMEOUT);
        drop(held);
        assert!(backend.lock_session().is_ok());
    }
}
