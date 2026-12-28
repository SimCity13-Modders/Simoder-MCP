#![forbid(unsafe_code)]

//! Deterministic host backend implementation ([`StandardHostBackend`]) supporting contract verification,
//! `Simoder-OpenSCP` diagnostics, and live decoupled mod tool registration (`ADR-004`).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value as JsonValue, json};

use super::{
    BackendSimulationMode, ExternalModTool, ExternalModToolHandler, HostDispatchProvider, LogQuery,
    RecordedBackendCall, build_openscp_bridge_telemetry_snapshot,
    build_openscp_debug_tools_descriptor, decode_openscp_sldelta_v4_hex,
};
use crate::types::{
    AllowedKey, LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest,
    RoadDrawType, StartupStage, ZoneType,
};

mod actions;
mod observe;
mod session;

struct RegisteredExternalTool {
    meta: ExternalModTool,
    handler: ExternalModToolHandler,
}

/// Host backend implementation supporting both deterministic reference fixture verification
/// and live decoupled mod tool registration (`ADR-004`).
pub struct StandardHostBackend {
    mode: parking_lot::Mutex<BackendSimulationMode>,
    calls: parking_lot::Mutex<Vec<RecordedBackendCall>>,
    external_tools: parking_lot::Mutex<BTreeMap<String, RegisteredExternalTool>>,
    active_mod_generations: parking_lot::Mutex<BTreeMap<String, u64>>,
    game_pid: u32,
}

impl Default for StandardHostBackend {
    fn default() -> Self {
        Self::new(4242)
    }
}

impl StandardHostBackend {
    /// Fixed synthetic timestamp matching `Fixtures/game.json` (`2026-01-02T03:04:05+00:00`).
    pub const FIXTURE_TIME_UTC: &'static str = "2026-01-02T03:04:05+00:00";

    /// 1x1 transparent PNG base64 fixture for window capture testing.
    pub const FIXTURE_PNG_BASE64: &'static str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    /// Construct a [`StandardHostBackend`] bound to `game_pid`.
    pub fn new(game_pid: u32) -> Self {
        Self {
            mode: parking_lot::Mutex::new(BackendSimulationMode::Success),
            calls: parking_lot::Mutex::new(Vec::new()),
            external_tools: parking_lot::Mutex::new(BTreeMap::new()),
            active_mod_generations: parking_lot::Mutex::new(BTreeMap::new()),
            game_pid,
        }
    }

    /// Set the [`BackendSimulationMode`] for testing error boundaries and partial mutation outcomes.
    pub fn set_mode(&self, mode: BackendSimulationMode) {
        *self.mode.lock() = mode;
    }

    /// Clear and return all recorded backend calls since the last drain.
    pub fn take_recorded_calls(&self) -> Vec<RecordedBackendCall> {
        std::mem::take(&mut *self.calls.lock())
    }

    /// Register a decoupled mod tool in the host backend (`ADR-004`).
    pub fn register_mod_tool(
        &self,
        mut tool: ExternalModTool,
        handler: ExternalModToolHandler,
    ) -> Result<String, String> {
        if tool.owner_mod_id.is_empty() || tool.owner_generation == 0 {
            return Err("invalid owner_mod_id or generation 0".into());
        }
        let prefix = format!("{}.", tool.owner_mod_id);
        let canonical = if tool.definition.name.starts_with(&prefix) {
            tool.definition.name.clone()
        } else {
            format!("{prefix}{}", tool.definition.name)
        };
        let mut tools = self.external_tools.lock();
        if tools.contains_key(&canonical) {
            return Err(format!("duplicate mod tool '{canonical}'"));
        }
        tool.definition.name = canonical.clone();
        self.active_mod_generations
            .lock()
            .insert(tool.owner_mod_id.clone(), tool.owner_generation);
        tools.insert(
            canonical.clone(),
            RegisteredExternalTool {
                meta: tool,
                handler,
            },
        );
        Ok(canonical)
    }

    /// Revoke all tools registered by `(mod_id, generation)` when that mod is disabled or reloaded.
    pub fn revoke_mod_generation(&self, mod_id: &str, generation: u64) -> usize {
        let mut active = self.active_mod_generations.lock();
        if active.get(mod_id).copied() == Some(generation) {
            active.remove(mod_id);
        }
        let mut tools = self.external_tools.lock();
        let before = tools.len();
        tools.retain(|_, t| {
            !(t.meta.owner_mod_id == mod_id && t.meta.owner_generation == generation)
        });
        before - tools.len()
    }

    fn record_and_check<T>(
        &self,
        route: &str,
        arguments: JsonValue,
        value: T,
    ) -> Result<T, McpToolError> {
        self.calls.lock().push(RecordedBackendCall {
            route: route.to_string(),
            arguments,
        });
        match *self.mode.lock() {
            BackendSimulationMode::Success | BackendSimulationMode::WithoutImage => Ok(value),
            BackendSimulationMode::McpError => Err(McpToolError::public(
                "synthetic_backend_denied: no operation committed",
            )),
            BackendSimulationMode::GenericError => Err(McpToolError::InternalMasked(
                "synthetic_sensitive_detail".into(),
            )),
            BackendSimulationMode::PartialCreate => Err(McpToolError::public(
                "Native game operation failed: {\"ok\":false,\"partial\":{\"createdRegionId\":\"1\"},\"error\":\"The created region did not confirm Sandbox; inspect its identity before retrying.\"}",
            )),
            BackendSimulationMode::PartialClaim => Err(McpToolError::public(
                "Native game operation failed: {\"ok\":false,\"partial\":{\"regionId\":\"1\",\"cityId\":\"2\",\"claimMayHaveCompleted\":true},\"error\":\"Native claim did not confirm ownership; do not retry implicitly.\"}",
            )),
            BackendSimulationMode::UnknownOutcome => Err(McpToolError::public(
                "Native request synthetic-request has no completed acknowledgement. Its outcome is unknown; inspect session/regions before retrying a mutation.",
            )),
            BackendSimulationMode::OversizedNativeError4100 => {
                Err(McpToolError::public("x".repeat(4100)))
            }
        }
    }

    fn fixture_session_state() -> JsonValue {
        json!({
            "sessionId": "synthetic-session",
            "target": {
                "mode": "play",
                "regionName": "Fixture region",
                "cityName": "Fixture city"
            },
            "stage": "inCity",
            "source": "nativeObservation",
            "confidence": 1,
            "humanAction": null,
            "updatedAtUtc": Self::FIXTURE_TIME_UTC,
            "processes": [],
            "windows": [],
            "timeline": []
        })
    }

    fn fixture_capture_metadata() -> JsonValue {
        json!({
            "captureId": "synthetic-capture",
            "capturedAtUtc": Self::FIXTURE_TIME_UTC,
            "window": {
                "handle": 0,
                "processId": 0,
                "processName": "fixture",
                "title": "Synthetic window",
                "left": 0,
                "top": 0,
                "width": 1,
                "height": 1,
                "clientLeft": 0,
                "clientTop": 0,
                "clientWidth": 1,
                "clientHeight": 1,
                "isForeground": false,
                "isAllowed": false
            },
            "accessibleControls": []
        })
    }
}

impl HostDispatchProvider for StandardHostBackend {
    fn native_session(&self, request: NativeSessionRequest) -> Result<JsonValue, McpToolError> {
        self.op_native_session(request)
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

    fn set_mod_enabled(&self, mod_id: &str, enabled: bool) -> Result<JsonValue, McpToolError> {
        self.op_set_mod_enabled(mod_id, enabled)
    }

    fn close_game(&self) -> Result<JsonValue, McpToolError> {
        self.op_close_game()
    }

    fn start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_start_session(mode, region_name, city_name)
    }

    fn get_startup_state(&self) -> Result<JsonValue, McpToolError> {
        self.op_get_startup_state()
    }

    fn capture_window(&self, target: &str) -> Result<(JsonValue, String), McpToolError> {
        self.op_capture_window(target)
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
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.op_drag(capture_id, start_x, start_y, end_x, end_y, steps)
    }

    fn send_key(&self, target: &str, key: AllowedKey) -> Result<JsonValue, McpToolError> {
        self.op_send_key(target, key)
    }

    fn confirm_stage(
        &self,
        capture_id: &str,
        stage: StartupStage,
        confidence: f64,
        note: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_confirm_stage(capture_id, stage, confidence, note)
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
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_select_tool(tool_id, deselect, road_draw_type)
    }

    fn move_camera(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        self.op_move_camera(x, y, z, rotate)
    }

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

    fn list_external_mod_tools(&self) -> Vec<ExternalModTool> {
        self.op_list_external_mod_tools()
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
        mod_id: &str,
        values: &serde_json::Map<String, JsonValue>,
        merge: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.op_set_mod_settings(mod_id, values, merge)
    }

    fn reset_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.op_reset_mod_settings(mod_id)
    }

    fn invoke_external_mod_tool(
        &self,
        tool_name: &str,
        arguments: &JsonValue,
        _granted: &[String],
    ) -> Result<JsonValue, McpToolError> {
        self.op_invoke_external_mod_tool(tool_name, arguments, _granted)
    }
}
