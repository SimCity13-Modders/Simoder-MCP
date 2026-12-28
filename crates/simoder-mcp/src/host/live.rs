#![forbid(unsafe_code)]

//! Live in-process host backend ([`LiveHostBackend`]) backed by actual Simoder files (`logs/`, `config.toon`,
//! `state.toon`, `native_trust.toon`, `mods/`), Win32 module enumeration, checked process memory reads,
//! and background game operations through Simoder’s semantic host table.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};

use super::live_session::{
    eval_router_op, execute_native_session, is_loaded_city, parse_operation_reply,
    resolve_session_target,
};
use super::live_util::{format_utc_now, parse_hex_address, scan_mod_summaries};
use super::{
    ExternalModTool, GameOperationFn, HostDispatchProvider, HostExternalToolsBridge, HostLogFn,
    LogQuery, StandardHostBackend,
};
use crate::auth::ExecutionPermit;
use crate::config::{DEFAULT_LOG_TAIL_LINES, MAX_LOG_TAIL_LINES, max_memory_read_bytes};
use crate::types::{
    AllowedKey, LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest,
    RoadDrawType, StartupStage, ZoneType,
};

mod actions;
mod builder;
mod mods;
mod observe;
mod session;
mod support;

/// A host-owned operation that changes the active mod lifecycle state.
pub(crate) type ModControlFn = Arc<dyn Fn(&str, bool) -> Result<(), String> + Send + Sync>;
/// Read the loader's current mod snapshot.
pub(crate) type RuntimeSnapshotFn = Arc<dyn Fn() -> Result<JsonValue, String> + Send + Sync>;
/// Install the retail debug-tool overlay through the host's v5 capability (`ABI v5`).
pub(crate) type DebugToolOverlayFn =
    Arc<dyn Fn(Option<u32>, Option<u32>) -> Result<JsonValue, String> + Send + Sync>;
pub(super) const ROUTER_TIMEOUT_MS: u32 = 8_000;

/// Operation-contract version this client understands.
///
/// The host advertises it once through `capabilities`. Owner-bound operations are only dispatched to
/// a host whose contract version is at least this value; older hosts keep their observation tools and
/// report every owner-bound tool as unavailable with the concrete version they advertised.
pub(super) const CLIENT_CONTRACT_VERSION: u64 = 1;

/// How long one request waits for another request's owning-thread operation before it is refused.
///
/// The wait is bounded so a second client can never hold its HTTP connection behind a slow or stuck
/// game-thread read.
const SESSION_LOCK_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Live [`HostDispatchProvider`] serving real host logs, mod runtime files, process modules,
/// process memory inspection, and host-owned game operations.
pub struct LiveHostBackend {
    pub(super) game_pid: u32,
    game_root: Option<PathBuf>,
    pub(super) game_operations: Option<GameOperationFn>,
    pub(super) authorized_operations: Option<super::AuthorizedGameOperationFn>,
    /// Contract version the host advertised once; `None` until the handshake reply is read.
    host_contract: std::sync::OnceLock<Option<u64>>,
    host_log: Option<HostLogFn>,
    external_tools: Option<HostExternalToolsBridge>,
    mod_control: Option<ModControlFn>,
    runtime_snapshot: Option<RuntimeSnapshotFn>,
    debug_tool_overlay: Option<DebugToolOverlayFn>,
    fallback: StandardHostBackend,
    pub(super) session_mutex: Mutex<()>,
    stage_tracker: Mutex<super::startup_state::StageTracker>,
    stall_threshold_secs: u64,
}

impl LiveHostBackend {
    /// Borrow the underlying [`StandardHostBackend`] (for decoupled mod tool registration).
    pub const fn fallback(&self) -> &StandardHostBackend {
        &self.fallback
    }
}

/// Extract the host-issued frame identity and image payload used by MCP.
fn decode_frame_result(frame: &JsonValue) -> Result<(JsonValue, String), McpToolError> {
    let png = frame
        .get("pngBase64")
        .and_then(JsonValue::as_str)
        .filter(|data| !data.is_empty())
        .ok_or(McpToolError::NoFrame)?;
    let metadata = frame
        .get("metadata")
        .filter(|metadata| {
            metadata
                .get("captureId")
                .and_then(JsonValue::as_str)
                .is_some()
        })
        .ok_or_else(|| {
            McpToolError::public("Simoder returned a frame without a capture identity")
        })?;
    Ok((metadata.clone(), png.to_owned()))
}

impl HostDispatchProvider for LiveHostBackend {
    fn game_operation_routes(&self) -> Option<Vec<String>> {
        self.op_game_operation_routes()
    }

    fn native_session(&self, request: NativeSessionRequest) -> Result<JsonValue, McpToolError> {
        self.op_native_session(request)
    }

    fn native_session_authorized(
        &self,
        request: NativeSessionRequest,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_native_session_authorized(request, permit)
    }

    fn game_operation_status(
        &self,
        operation_id: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_game_operation_status(operation_id, permit)
    }

    fn read_game_memory(&self, address: &str, length: i64) -> Result<JsonValue, McpToolError> {
        self.op_read_game_memory(address, length)
    }

    fn get_game_modules(&self) -> Result<JsonValue, McpToolError> {
        self.op_get_game_modules()
    }

    fn export_game_code(&self) -> Result<JsonValue, McpToolError> {
        self.op_export_game_code()
    }

    fn log_event(&self, level: &str, source: &str, message: &str) {
        self.op_log_event(level, source, message)
    }

    fn set_mod_enabled(&self, mod_id: &str, enabled: bool) -> Result<JsonValue, McpToolError> {
        self.op_set_mod_enabled(mod_id, enabled)
    }

    fn close_game(&self) -> Result<JsonValue, McpToolError> {
        self.op_close_game()
    }

    fn close_game_authorized(
        &self,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_close_game_authorized(permit)
    }

    fn start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_start_session(mode, region_name, city_name)
    }

    fn start_session_authorized(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_start_session_authorized(mode, region_name, city_name, permit)
    }

    fn get_startup_state(&self) -> Result<JsonValue, McpToolError> {
        self.op_get_startup_state()
    }

    fn capture_window(&self, target: &str) -> Result<(JsonValue, String), McpToolError> {
        self.op_capture_window(target)
    }

    fn capture_window_authorized(
        &self,
        target: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<(JsonValue, String), McpToolError> {
        self.op_capture_window_authorized(target, permit)
    }

    fn capture_status(
        &self,
        capture_id: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_capture_status(capture_id, permit)
    }

    fn click(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
    ) -> Result<JsonValue, McpToolError> {
        self.op_click(capture_id, normalized_x, normalized_y)
    }

    fn drag(
        &self,
        capture_id: &str,
        sx: f64,
        sy: f64,
        ex: f64,
        ey: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.op_drag(capture_id, sx, sy, ex, ey, steps)
    }

    fn send_key(&self, _target: &str, _key: AllowedKey) -> Result<JsonValue, McpToolError> {
        self.op_send_key(_target, _key)
    }

    fn confirm_stage(
        &self,
        _capture_id: &str,
        stage: StartupStage,
        _confidence: f64,
        _note: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_confirm_stage(_capture_id, stage, _confidence, _note)
    }

    fn wait_for_stage(
        &self,
        stage: StartupStage,
        timeout_seconds: i64,
    ) -> Result<JsonValue, McpToolError> {
        self.op_wait_for_stage(stage, timeout_seconds)
    }

    fn get_diagnostics(&self) -> Result<(JsonValue, Option<String>), McpToolError> {
        self.op_get_diagnostics()
    }

    fn get_runtime_state(&self) -> Result<JsonValue, McpToolError> {
        self.op_get_runtime_state()
    }

    fn get_logs(&self, query: LogQuery<'_>) -> Result<JsonValue, McpToolError> {
        self.op_get_logs(query)
    }

    fn get_capabilities(&self) -> JsonValue {
        self.op_get_capabilities()
    }

    fn get_service_info(&self) -> JsonValue {
        self.op_get_service_info()
    }

    fn unlock_debug_tools(
        &self,
        category: Option<u32>,
        ui_category: Option<u32>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_unlock_debug_tools(category, ui_category)
    }

    fn get_bridge_telemetry(&self, channel: Option<&str>) -> Result<JsonValue, McpToolError> {
        self.op_get_bridge_telemetry(channel)
    }

    fn inspect_sldelta(&self, payload_hex: &str) -> Result<JsonValue, McpToolError> {
        self.op_inspect_sldelta(payload_hex)
    }

    fn eval_ui_bridge(&self, method: &str, verb: &str) -> Result<JsonValue, McpToolError> {
        self.op_eval_ui_bridge(method, verb)
    }

    fn get_build_tools(&self, category: Option<&str>) -> Result<JsonValue, McpToolError> {
        self.op_get_build_tools(category)
    }

    fn select_tool(
        &self,
        _tool_id: Option<u32>,
        _deselect: bool,
        _road_draw_type: Option<RoadDrawType>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_select_tool(_tool_id, _deselect, _road_draw_type)
    }

    fn select_tool_authorized(
        &self,
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_select_tool_authorized(tool_id, deselect, road_draw_type, permit)
    }

    fn move_camera(
        &self,
        _x: f64,
        _y: f64,
        _z: f64,
        _rotate: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_move_camera(_x, _y, _z, _rotate)
    }

    fn move_camera_authorized(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_move_camera_authorized(x, y, z, rotate, permit)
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
        self.op_build_road(tool_id, draw_type, start_x, start_y, end_x, end_y, steps)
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
        self.op_assign_zone(zone_type, tool_id, start_x, start_y, end_x, end_y, steps)
    }

    fn place_building(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
    ) -> Result<JsonValue, McpToolError> {
        self.op_place_building(tool_id, normalized_x, normalized_y, rotate_steps)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_road_authorized(
        &self,
        tool_id: Option<u32>,
        draw_type: RoadDrawType,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_build_road_authorized(
            tool_id, draw_type, start_x, start_y, end_x, end_y, steps, permit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn assign_zone_authorized(
        &self,
        zone_type: ZoneType,
        tool_id: Option<u32>,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_assign_zone_authorized(
            zone_type, tool_id, start_x, start_y, end_x, end_y, steps, permit,
        )
    }

    fn place_building_authorized(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_place_building_authorized(tool_id, normalized_x, normalized_y, rotate_steps, permit)
    }

    fn click_authorized(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_click_authorized(capture_id, normalized_x, normalized_y, permit)
    }

    #[allow(clippy::too_many_arguments)]
    fn drag_authorized(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_drag_authorized(capture_id, start_x, start_y, end_x, end_y, steps, permit)
    }

    fn list_external_mod_tools(&self) -> Vec<ExternalModTool> {
        self.op_list_external_mod_tools()
    }

    fn inspect_ui_tree(
        &self,
        control_id: Option<u32>,
        max_depth: u32,
        visible_only: bool,
        max_nodes: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.op_inspect_ui_tree(control_id, max_depth, visible_only, max_nodes)
    }

    fn query_ui_dom(
        &self,
        selector: &str,
        limit: u32,
        include_computed_style: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.op_query_ui_dom(selector, limit, include_computed_style)
    }

    fn get_ui_state(&self) -> Result<JsonValue, McpToolError> {
        self.op_get_ui_state()
    }

    fn get_region_runtime(
        &self,
        sample_x: Option<f64>,
        sample_y: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_get_region_runtime(sample_x, sample_y)
    }

    fn validate_region_mod(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.op_validate_region_mod(mod_id)
    }

    fn get_region_metadata(&self, template: Option<&str>) -> Result<JsonValue, McpToolError> {
        self.op_get_region_metadata(template)
    }

    fn region_upgrade(
        &self,
        action: &str,
        phase: &str,
        save_region_id: Option<u32>,
        mod_id: Option<&str>,
        region_name: Option<&str>,
        apply_deposit_masks: Option<bool>,
        confirm_full_reset: bool,
        reason: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_region_upgrade(
            action,
            phase,
            save_region_id,
            mod_id,
            region_name,
            apply_deposit_masks,
            confirm_full_reset,
            reason,
        )
    }

    fn get_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.op_get_mod_settings(mod_id)
    }

    fn set_mod_settings(
        &self,
        _mod_id: &str,
        _values: &serde_json::Map<String, JsonValue>,
        _merge: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.op_set_mod_settings(_mod_id, _values, _merge)
    }

    fn set_mod_settings_authorized(
        &self,
        mod_id: &str,
        values: &serde_json::Map<String, JsonValue>,
        merge: bool,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_set_mod_settings_authorized(mod_id, values, merge, permit)
    }

    fn reset_mod_settings(&self, _mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.op_reset_mod_settings(_mod_id)
    }

    fn reset_mod_settings_authorized(
        &self,
        mod_id: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_reset_mod_settings_authorized(mod_id, permit)
    }

    fn invoke_external_mod_tool(
        &self,
        tool_name: &str,
        arguments: &JsonValue,
        granted: &[String],
    ) -> Result<JsonValue, McpToolError> {
        self.op_invoke_external_mod_tool(tool_name, arguments, granted)
    }
}

#[cfg(test)]
#[cfg(test)]
mod loader_bridge_tests;
