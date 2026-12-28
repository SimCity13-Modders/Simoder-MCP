#![deny(unsafe_code)]

//! Host dispatch provider trait, live Win32/filesystem backend ([`LiveHostBackend`]),
//! reference fixture backend ([`StandardHostBackend`]), and decoupled mod tool extension descriptors (`ADR-001`, `ADR-004`).

pub mod backend;
mod code_export;
pub mod live;
mod live_builder;
mod live_session;
mod live_util;
mod logs;
pub mod openscp;
mod scoped_session;
mod startup_state;
#[cfg(windows)]
mod win32_live;

use std::sync::Arc;

pub use backend::*;
pub use live::*;
pub use live_util::format_utc_now;
pub use logs::*;
pub use openscp::*;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::auth::ExecutionPermit;
use crate::types::{
    AllowedKey, LaunchMode, McpToolError, NativeSessionRequest, RoadDrawType, StartupStage,
    ToolDefinition, ZoneType,
};

/// Synchronous callback submitting a named request to the Simoder game-operation host.
pub type GameOperationFn =
    Arc<dyn Fn(&str, u32) -> Result<String, McpToolError> + Send + Sync + 'static>;

/// Synchronous call to Simoder with a request-scoped authorization lease.
pub type AuthorizedGameOperationFn = Arc<
    dyn Fn(&ExecutionPermit<'_>, &str, u32) -> Result<String, McpToolError> + Send + Sync + 'static,
>;

/// Callback forwarding MCP diagnostic events `(level, source, message)` into `Simoder`'s console logger.
pub type HostLogFn = Arc<dyn Fn(&str, &str, &str) + Send + Sync + 'static>;

/// Decoupled mod tool descriptor registered in `Simoder`'s host registry (`ADR-004`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalModTool {
    /// Host-verified owning mod ID (for example `"example.traffic-analytics"`).
    pub owner_mod_id: String,
    /// Host-verified owning mod generation (`>= 1`).
    pub owner_generation: u64,
    /// Tool definition (`name` is automatically namespaced as `"<owner_mod_id>.<tool_name>"`).
    pub definition: ToolDefinition,
    /// Required permission grant strings checked before invoking this tool.
    pub required_grants: Vec<String>,
}

/// Callback handler executing a mod-registered tool on the host.
pub type ExternalModToolHandler =
    Arc<dyn Fn(&JsonValue) -> Result<JsonValue, McpToolError> + Send + Sync + 'static>;

/// Callback listing active mod-registered tools from `Simoder`'s host registry (`ABI v2`, `version >= 3`).
pub type HostExternalToolsListFn = Arc<dyn Fn() -> Vec<ExternalModTool> + Send + Sync + 'static>;

/// Callback invoking one mod-registered tool through `Simoder`'s host registry (`ABI v2`, `version >= 3`).
pub type HostExternalToolInvokeFn = Arc<
    dyn Fn(&str, &JsonValue, &[String]) -> Result<JsonValue, McpToolError> + Send + Sync + 'static,
>;

/// Host-bound bridge for discovering and invoking decoupled mod tools registered in `Simoder`.
#[derive(Clone)]
pub struct HostExternalToolsBridge {
    /// Lists active mod tools from `Simoder`.
    pub list_tools: HostExternalToolsListFn,
    /// Invokes a named mod tool on `Simoder`.
    pub invoke_tool: HostExternalToolInvokeFn,
}

/// Record of a backend call captured for compatibility and provenance verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedBackendCall {
    /// Target host/broker route name.
    pub route: String,
    /// Projected typed arguments sent to the host route.
    pub arguments: JsonValue,
}

/// Fault-injection mode for verifying error projection, `4096`-byte truncation, and partial/unknown mutation outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendSimulationMode {
    /// Normal successful operation.
    #[default]
    Success,
    /// Publicly reportable MCP/native error (`McpException`).
    McpError,
    /// Generic internal host failure whose sensitive details must be masked on the wire.
    GenericError,
    /// `simcity_create_sandbox_region` partial outcome requiring user inspection before retry.
    PartialCreate,
    /// `simcity_claim_city` partial outcome requiring user inspection before retry.
    PartialClaim,
    /// `simcity_load_city` unacknowledged outcome requiring session inspection before retry.
    UnknownOutcome,
    /// `simcity_get_diagnostics` without a recent window screenshot (`LastCapture == null`).
    WithoutImage,
    /// Native error exceeding `4096` bytes to verify deterministic `4096`-byte truncation.
    OversizedNativeError4100,
}

/// Abstract host bridge connecting `simoder_mcp.dll` to `Simoder` (`d3d9.dll`) without bundling Simoder crates.
pub trait HostDispatchProvider: Send + Sync {
    /// Return the host's available named game routes. A fixture may declare its whole test catalog.
    fn game_operation_routes(&self) -> Option<Vec<String>> {
        None
    }

    /// Run a session operation admitted through the current MCP request.
    fn native_session_authorized(
        &self,
        request: NativeSessionRequest,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.native_session(request)
    }

    /// Read a host-owned operation status in this client's namespace.
    fn game_operation_status(
        &self,
        _operation_id: &str,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Operation status requires an owner-bound Simoder host",
        ))
    }

    /// Execute a native session or world inspection operation on the game's verified owning thread.
    fn native_session(&self, request: NativeSessionRequest) -> Result<JsonValue, McpToolError>;

    /// Read a bounded byte range (default `1..=1 MiB`; see
    /// [`crate::config::ENV_MCP_MAX_MEMORY_READ_BYTES`]) at a hexadecimal virtual address in the
    /// owning game's 32-bit address space.
    fn read_game_memory(&self, address: &str, length: i64) -> Result<JsonValue, McpToolError>;

    /// List loaded modules of the owning game process.
    fn get_game_modules(&self) -> Result<JsonValue, McpToolError>;

    /// Export live executable PE sections and provenance metadata for REA/Ghidra analysis.
    fn export_game_code(&self) -> Result<JsonValue, McpToolError>;

    /// Enable or disable one discovered mod ID through `Simoder`'s mod manager.
    fn set_mod_enabled(&self, mod_id: &str, enabled: bool) -> Result<JsonValue, McpToolError>;

    /// Request normal game exit through the host on explicit user instruction.
    fn close_game(&self) -> Result<JsonValue, McpToolError>;

    /// Request the game's normal exit under the authenticated caller's execution permit.
    fn close_game_authorized(
        &self,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.close_game()
    }

    /// Start or observe a game startup session (`Continue` or `Play`).
    fn start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
    ) -> Result<JsonValue, McpToolError>;

    /// Confirm or load a session target under the authenticated request's permit.
    fn start_session_authorized(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.start_session(mode, region_name, city_name)
    }

    /// Read current startup state without launching or mutating anything.
    fn get_startup_state(&self) -> Result<JsonValue, McpToolError>;

    /// Capture a renderer frame from the game, returning `(metadata, png_base64)`.
    fn capture_window(&self, target: &str) -> Result<(JsonValue, String), McpToolError>;

    /// Capture a renderer frame and bind its identity to the current session when supported.
    fn capture_window_authorized(
        &self,
        target: &str,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<(JsonValue, String), McpToolError> {
        self.capture_window(target)
    }

    /// Check that a capture is fresh and belongs to the current session and window geometry.
    fn capture_status(
        &self,
        _capture_id: &str,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Capture status requires a Simoder host with session-bound captures",
        ))
    }

    /// Send a capture-bound normalized click (`0.0..=1.0`).
    fn click(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
    ) -> Result<JsonValue, McpToolError>;

    /// Send a capture-bound normalized left-button drag (`0.0..=1.0`).
    fn drag(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError>;

    /// Send one allowlisted key (`Escape`, `Enter`, `Space`) to an allowlisted window.
    fn send_key(&self, target: &str, key: AllowedKey) -> Result<JsonValue, McpToolError>;

    /// Record an AI-confirmed startup stage backed by a fresh `capture_id`.
    fn confirm_stage(
        &self,
        capture_id: &str,
        stage: StartupStage,
        confidence: f64,
        note: Option<&str>,
    ) -> Result<JsonValue, McpToolError>;

    /// Wait for a target startup stage (default bound `1..=300` seconds; see
    /// [`crate::config::ENV_MCP_MAX_WAIT_TIMEOUT_SECS`]).
    fn wait_for_stage(
        &self,
        stage: StartupStage,
        timeout_seconds: i64,
    ) -> Result<JsonValue, McpToolError>;

    /// Collect bounded startup diagnostics and optional last capture PNG (`(metadata, Option<png_base64>)`).
    fn get_diagnostics(&self) -> Result<(JsonValue, Option<String>), McpToolError>;

    /// Read `Simoder`'s atomic runtime state snapshot (mods, overrides, pending changes, conflicts).
    fn get_runtime_state(&self) -> Result<JsonValue, McpToolError>;

    /// Read up to `200` recent matching lines from the `Simoder` diagnostic log pipeline.
    ///
    /// The [`LogQuery`] carries the exact mod ID filter plus optional minimum severity, bracketed
    /// source tag, and substring filters applied before collecting the bounded tail.
    fn get_logs(&self, query: LogQuery<'_>) -> Result<JsonValue, McpToolError>;

    /// Read `simoder_get_capabilities` descriptor from the host runtime.
    fn get_capabilities(&self) -> JsonValue;

    /// Read `simoder_get_service_info` (`serverPid`, `gamePid`, `transport`).
    fn get_service_info(&self) -> JsonValue;

    /// Forward an MCP tool or lifecycle diagnostic event into `Simoder`'s log pipeline.
    fn log_event(&self, _level: &str, _source: &str, _message: &str) {}

    /// `Simoder-OpenSCP` extension: generate/inspect the retail debug-tools unlock DBPF overlay
    /// (`sc_properties::debug_tools::build_debug_tools_overlay`).
    fn unlock_debug_tools(
        &self,
        category: Option<u32>,
        ui_category: Option<u32>,
    ) -> Result<JsonValue, McpToolError>;

    /// Query bounded EAWebKit JavaScript bridge observations, hook coverage and clock data.
    ///
    /// `channel` optionally restricts the result to one exact channel name. Returns the live
    /// observation or a failure when the active UI cannot provide it.
    fn get_bridge_telemetry(&self, channel: Option<&str>) -> Result<JsonValue, McpToolError>;

    /// `Simoder-OpenSCP` extension: inspect retail `SLDelta` v4 container records and `cEcoGame` rule telemetry.
    fn inspect_sldelta(&self, payload_hex: &str) -> Result<JsonValue, McpToolError>;

    /// `Simoder-OpenSCP` extension: read a validated `RequestGameData` query.
    fn eval_ui_bridge(&self, method: &str, verb: &str) -> Result<JsonValue, McpToolError>;

    /// Query city-building tool palette categories and tool IDs in an active city session.
    fn get_build_tools(&self, category: Option<&str>) -> Result<JsonValue, McpToolError>;

    /// Select (or deselect) a city-building tool ID and optional road draw mode.
    fn select_tool(
        &self,
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
    ) -> Result<JsonValue, McpToolError>;

    /// Submit a palette action under the authenticated caller's execution permit.
    fn select_tool_authorized(
        &self,
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.select_tool(tool_id, deselect, road_draw_type)
    }

    /// Request a camera move in a local fixture or through host-specific authorization.
    fn move_camera(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
    ) -> Result<JsonValue, McpToolError>;

    /// Submit a camera target under the authenticated caller's execution permit.
    fn move_camera_authorized(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.move_camera(x, y, z, rotate)
    }

    /// Build a road between two world coordinates using the selected road tool and draw mode.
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
    ) -> Result<JsonValue, McpToolError>;

    /// Assign (or remove) RCI zoning within a world-space area in the active city.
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
    ) -> Result<JsonValue, McpToolError>;

    /// Place a building (`tool_id`) at a world position with optional rotation steps.
    fn place_building(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
    ) -> Result<JsonValue, McpToolError>;

    /// Submit a road segment under the authenticated caller's execution permit.
    ///
    /// The host validates the world coordinates and then applies the request through its own
    /// interaction primitives. A host without a qualified seam reports the concrete refusal reason.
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
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.build_road(tool_id, draw_type, start_x, start_y, end_x, end_y, steps)
    }

    /// Submit a zoning change under the authenticated caller's execution permit.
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
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.assign_zone(zone_type, tool_id, start_x, start_y, end_x, end_y, steps)
    }

    /// Submit a building placement under the authenticated caller's execution permit.
    fn place_building_authorized(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.place_building(tool_id, normalized_x, normalized_y, rotate_steps)
    }

    /// Submit a capture-bound click under the authenticated caller's execution permit.
    fn click_authorized(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.click(capture_id, normalized_x, normalized_y)
    }

    /// Submit a capture-bound drag under the authenticated caller's execution permit.
    #[allow(clippy::too_many_arguments)]
    fn drag_authorized(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.drag(capture_id, start_x, start_y, end_x, end_y, steps)
    }

    /// Inspect the live `scrui` UI control hierarchy inside EAWebKit.
    fn inspect_ui_tree(
        &self,
        control_id: Option<u32>,
        max_depth: u32,
        visible_only: bool,
        max_nodes: u32,
    ) -> Result<JsonValue, McpToolError>;

    /// Query live EAWebKit DOM elements by CSS selector and inspect rects + computed styles.
    fn query_ui_dom(
        &self,
        selector: &str,
        limit: u32,
        include_computed_style: bool,
    ) -> Result<JsonValue, McpToolError>;

    /// Inspect Simoder's live declarative UI host state, slot containers, and mounted patches.
    fn get_ui_state(&self) -> Result<JsonValue, McpToolError>;

    /// List currently active decoupled mod extension tools registered in `Simoder`'s `HostToolRegistry`.
    fn list_external_mod_tools(&self) -> Vec<ExternalModTool>;

    /// Invoke a decoupled mod extension tool by its canonical namespaced name (`"<mod_id>.<tool_name>"`)
    /// with the caller's verified permission grants.
    fn invoke_external_mod_tool(
        &self,
        tool_name: &str,
        arguments: &JsonValue,
        granted: &[String],
    ) -> Result<JsonValue, McpToolError>;

    /// Read the host's region runtime profile and terrain-buffer availability.
    ///
    /// `sample_x` and `sample_y` must be supplied together or omitted together; the host owns
    /// all coordinate validation and reports the concrete refusal reason.
    fn get_region_runtime(
        &self,
        sample_x: Option<f64>,
        sample_y: Option<f64>,
    ) -> Result<JsonValue, McpToolError>;

    /// Validate one region mod against the host's Schema 4 rules and path containment.
    ///
    /// All validation logic is owned by `Simoder`; this client only forwards the request.
    fn validate_region_mod(&self, mod_id: &str) -> Result<JsonValue, McpToolError>;

    /// Read the host's registered region environments, claim templates, and mod settings availability.
    fn get_region_metadata(&self, template: Option<&str>) -> Result<JsonValue, McpToolError>;

    /// Inspect, preview, non-destructively upgrade, or full-reset a saved Schema 4 region (#191).
    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<JsonValue, McpToolError>;

    /// Read one mod's persisted TOON settings through the Simoder host contract.
    fn get_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError>;

    /// Replace or merge one mod's persisted TOON settings through the Simoder host contract.
    fn set_mod_settings(
        &self,
        mod_id: &str,
        values: &serde_json::Map<String, JsonValue>,
        merge: bool,
    ) -> Result<JsonValue, McpToolError>;

    /// Replace or merge one mod's persisted TOON settings under the authenticated caller's permit.
    fn set_mod_settings_authorized(
        &self,
        mod_id: &str,
        values: &serde_json::Map<String, JsonValue>,
        merge: bool,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.set_mod_settings(mod_id, values, merge)
    }

    /// Reset one mod's persisted TOON settings through the Simoder host contract.
    fn reset_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError>;

    /// Reset one mod's persisted TOON settings under the authenticated caller's permit.
    fn reset_mod_settings_authorized(
        &self,
        mod_id: &str,
        _permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.reset_mod_settings(mod_id)
    }
}
