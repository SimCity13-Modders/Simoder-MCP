#![forbid(unsafe_code)]

//! Built-in MCP tool catalog (`42` simulation, session, builder, UI, `Simoder-OpenSCP`, and telemetry tools),
//! JSON schemas, required permission grants, and strict argument validators.

pub mod definitions;
mod execute;
pub mod status;
mod validate;

use validate::*;
pub use validate::{validate_canonical_unit_ref, validate_world_pagination};

use serde::Serialize;
use serde_json::Value as JsonValue;
use serde_with::DeserializeFromStr;
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::auth::{ExecutionPermit, McpGrant};
use crate::config::{
    DEFAULT_LOG_TAIL_LINES, MAX_LOG_TAIL_LINES, MIN_MEMORY_READ_BYTES, MIN_WAIT_STAGE_TIMEOUT_SECS,
    max_memory_read_bytes, max_wait_timeout_secs,
};
use crate::host::{HostDispatchProvider, LogQuery};
use crate::types::{
    CallToolResult, LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest,
    RoadDrawType, StartupStage, ZoneType,
};

/// Single-source enumeration of all built-in tools served by `simoder-mcp` (`ADR-003`).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
pub enum BuiltinToolId {
    /// `simcity_assign_zone`
    #[strum(to_string = "simcity_assign_zone")]
    SimCityAssignZone,
    /// `simcity_build_road`
    #[strum(to_string = "simcity_build_road")]
    SimCityBuildRoad,
    /// `simcity_capture_window`
    #[strum(to_string = "simcity_capture_window")]
    SimCityCaptureWindow,
    /// `simcity_claim_city`
    #[strum(to_string = "simcity_claim_city")]
    SimCityClaimCity,
    /// `simcity_click`
    #[strum(to_string = "simcity_click")]
    SimCityClick,
    /// `simcity_close_game`
    #[strum(to_string = "simcity_close_game")]
    SimCityCloseGame,
    /// `simcity_create_sandbox_region`
    #[strum(to_string = "simcity_create_sandbox_region")]
    SimCityCreateSandboxRegion,
    /// `simcity_drag`
    #[strum(to_string = "simcity_drag")]
    SimCityDrag,
    /// `simcity_enter_game`
    #[strum(to_string = "simcity_enter_game")]
    SimCityEnterGame,
    /// `simcity_get_build_tools`
    #[strum(to_string = "simcity_get_build_tools")]
    SimCityGetBuildTools,
    /// `simcity_get_diagnostics`
    #[strum(to_string = "simcity_get_diagnostics")]
    SimCityGetDiagnostics,
    /// `simcity_get_native_session`
    #[strum(to_string = "simcity_get_native_session")]
    SimCityGetNativeSession,
    /// `simcity_get_region_details`
    #[strum(to_string = "simcity_get_region_details")]
    SimCityGetRegionDetails,
    /// `simcity_get_region_metadata`
    #[strum(to_string = "simcity_get_region_metadata")]
    SimCityGetRegionMetadata,
    /// `simcity_get_region_runtime`
    #[strum(to_string = "simcity_get_region_runtime")]
    SimCityGetRegionRuntime,
    /// `simcity_get_region_templates`
    #[strum(to_string = "simcity_get_region_templates")]
    SimCityGetRegionTemplates,
    /// `simcity_get_regions`
    #[strum(to_string = "simcity_get_regions")]
    SimCityGetRegions,
    /// `simcity_region_upgrade`
    #[strum(to_string = "simcity_region_upgrade")]
    SimCityRegionUpgrade,
    /// `simcity_get_startup_state`
    #[strum(to_string = "simcity_get_startup_state")]
    SimCityGetStartupState,
    /// `simcity_get_world_unit`
    #[strum(to_string = "simcity_get_world_unit")]
    SimCityGetWorldUnit,
    /// `simcity_get_world_units`
    #[strum(to_string = "simcity_get_world_units")]
    SimCityGetWorldUnits,
    /// `simcity_inspect_ui_tree`
    #[strum(to_string = "simcity_inspect_ui_tree")]
    SimCityInspectUiTree,
    /// `simcity_load_city`
    #[strum(to_string = "simcity_load_city")]
    SimCityLoadCity,
    /// `simcity_save_city`
    #[strum(to_string = "simcity_save_city")]
    SimCitySaveCity,
    /// `simcity_return_to_menu`
    #[strum(to_string = "simcity_return_to_menu")]
    SimCityReturnToMenu,
    /// `simcity_move_camera`
    #[strum(to_string = "simcity_move_camera")]
    SimCityMoveCamera,
    /// `simcity_place_building`
    #[strum(to_string = "simcity_place_building")]
    SimCityPlaceBuilding,
    /// `simcity_query_ui_dom`
    #[strum(to_string = "simcity_query_ui_dom")]
    SimCityQueryUiDom,
    /// `simcity_select_tool`
    #[strum(to_string = "simcity_select_tool")]
    SimCitySelectTool,
    /// `simcity_skip_intro`
    #[strum(to_string = "simcity_skip_intro")]
    SimCitySkipIntro,
    /// `simcity_start_session`
    #[strum(to_string = "simcity_start_session")]
    SimCityStartSession,
    /// `simcity_wait_for_stage`
    #[strum(to_string = "simcity_wait_for_stage")]
    SimCityWaitForStage,
    /// `simoder_eval_ui_bridge` (`Simoder-OpenSCP` extension)
    #[strum(to_string = "simoder_eval_ui_bridge")]
    SimoderEvalUiBridge,
    /// `simoder_export_game_code`
    #[strum(to_string = "simoder_export_game_code")]
    SimoderExportGameCode,
    /// `simoder_get_bridge_telemetry` (`Simoder-OpenSCP` extension)
    #[strum(to_string = "simoder_get_bridge_telemetry")]
    SimoderGetBridgeTelemetry,
    /// `simoder_get_capabilities`
    #[strum(to_string = "simoder_get_capabilities")]
    SimoderGetCapabilities,
    /// `simoder_get_game_modules`
    #[strum(to_string = "simoder_get_game_modules")]
    SimoderGetGameModules,
    /// `simoder_get_game_operation`
    #[strum(to_string = "simoder_get_game_operation")]
    SimoderGetGameOperation,
    /// `simoder_get_mod_settings`
    #[strum(to_string = "simoder_get_mod_settings")]
    SimoderGetModSettings,
    /// `simoder_get_logs`
    #[strum(to_string = "simoder_get_logs")]
    SimoderGetLogs,
    /// `simoder_get_runtime_state`
    #[strum(to_string = "simoder_get_runtime_state")]
    SimoderGetRuntimeState,
    /// `simoder_get_service_info`
    #[strum(to_string = "simoder_get_service_info")]
    SimoderGetServiceInfo,
    /// `simoder_get_ui_state`
    #[strum(to_string = "simoder_get_ui_state")]
    SimoderGetUiState,
    /// `simoder_inspect_sldelta` (`Simoder-OpenSCP` extension)
    #[strum(to_string = "simoder_inspect_sldelta")]
    SimoderInspectSlDelta,
    /// `simoder_read_game_memory`
    #[strum(to_string = "simoder_read_game_memory")]
    SimoderReadGameMemory,
    /// `simoder_reset_mod_settings`
    #[strum(to_string = "simoder_reset_mod_settings")]
    SimoderResetModSettings,
    /// `simoder_set_mod_enabled`
    #[strum(to_string = "simoder_set_mod_enabled")]
    SimoderSetModEnabled,
    /// `simoder_set_mod_settings`
    #[strum(to_string = "simoder_set_mod_settings")]
    SimoderSetModSettings,
    /// `simoder_validate_region_mod`
    #[strum(to_string = "simoder_validate_region_mod")]
    SimoderValidateRegionMod,
    /// `simoder_unlock_debug_tools` (`Simoder-OpenSCP` extension)
    #[strum(to_string = "simoder_unlock_debug_tools")]
    SimoderUnlockDebugTools,
}

impl BuiltinToolId {
    /// Return the canonical tool name string.
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// Simoder game-operation capability required to advertise this tool in the live catalog.
    pub(crate) const fn game_operation(self) -> Option<&'static str> {
        Some(match self {
            Self::SimCityAssignZone => "assign-zone",
            Self::SimCityBuildRoad => "build-road",
            Self::SimCityCaptureWindow => "capture-frame",
            Self::SimCityClaimCity => "claim-city",
            Self::SimCityClick => "click",
            Self::SimCityCloseGame => "close-game",
            Self::SimCityCreateSandboxRegion => "create-sandbox-region",
            Self::SimCityDrag => "drag",
            Self::SimCityEnterGame => "enter-menu",
            Self::SimCityGetBuildTools => "get-build-tools",
            Self::SimCityGetNativeSession | Self::SimCityStartSession => "observe",
            Self::SimCityGetRegionDetails => "region-details",
            Self::SimCityGetRegionMetadata => "region-metadata",
            Self::SimCityGetRegionRuntime => "region-runtime",
            Self::SimCityGetRegionTemplates => "region-templates",
            Self::SimCityRegionUpgrade => "region-upgrade",
            Self::SimoderValidateRegionMod => "region-validate",
            Self::SimCityGetRegions => "regions",
            Self::SimCityGetWorldUnit => "world-unit",
            Self::SimCityGetWorldUnits => "world-units",
            Self::SimCityInspectUiTree => "inspect-ui-tree",
            Self::SimCityLoadCity => "load-city",
            Self::SimCitySaveCity => "save-city",
            Self::SimCityReturnToMenu => "return-to-menu",
            Self::SimCityMoveCamera => "move-camera",
            Self::SimCityPlaceBuilding => "place-building",
            Self::SimCityQueryUiDom => "query-ui-dom",
            Self::SimCitySelectTool => "select-tool",
            Self::SimCitySkipIntro => "ui-action",
            Self::SimoderEvalUiBridge => "eval-ui-bridge",
            Self::SimoderGetBridgeTelemetry => "bridge-telemetry",
            Self::SimoderGetGameOperation => "operation-status",
            Self::SimoderGetModSettings => "mod-settings-get",
            Self::SimoderSetModSettings => "mod-settings-set",
            Self::SimoderResetModSettings => "mod-settings-reset",
            Self::SimoderGetUiState => "simoder-ui-state",
            _ => return None,
        })
    }

    /// Return the required [`McpGrant`] permission for invoking this built-in tool.
    pub const fn required_grant(self) -> McpGrant {
        match self {
            Self::SimCityGetDiagnostics
            | Self::SimCityGetNativeSession
            | Self::SimCityGetRegionDetails
            | Self::SimCityGetRegionMetadata
            | Self::SimCityGetRegionRuntime
            | Self::SimCityGetRegionTemplates
            | Self::SimoderValidateRegionMod
            | Self::SimCityGetRegions
            | Self::SimCityGetStartupState
            | Self::SimCityInspectUiTree
            | Self::SimCityQueryUiDom
            | Self::SimCityWaitForStage
            | Self::SimoderGetCapabilities
            | Self::SimoderGetGameOperation
            | Self::SimoderGetModSettings
            | Self::SimoderGetServiceInfo
            | Self::SimoderGetUiState => McpGrant::SessionRead,

            Self::SimCityClaimCity
            | Self::SimCityCloseGame
            | Self::SimCityCreateSandboxRegion
            | Self::SimCityEnterGame
            | Self::SimCityLoadCity
            | Self::SimCitySaveCity
            | Self::SimCityReturnToMenu
            | Self::SimCitySkipIntro
            | Self::SimCityStartSession
            | Self::SimCitySelectTool
            | Self::SimCityMoveCamera
            | Self::SimCityBuildRoad
            | Self::SimCityAssignZone
            | Self::SimCityPlaceBuilding
            | Self::SimoderSetModSettings
            | Self::SimoderResetModSettings
            | Self::SimCityRegionUpgrade => McpGrant::SessionMutate,

            Self::SimCityGetWorldUnit | Self::SimCityGetWorldUnits | Self::SimCityGetBuildTools => {
                McpGrant::WorldInspect
            }

            Self::SimoderGetLogs | Self::SimoderGetRuntimeState | Self::SimoderSetModEnabled => {
                McpGrant::ModsControl
            }

            Self::SimoderExportGameCode
            | Self::SimoderGetGameModules
            | Self::SimoderReadGameMemory => McpGrant::MemoryAnalysis,

            Self::SimCityCaptureWindow | Self::SimCityClick | Self::SimCityDrag => {
                McpGrant::UiInput
            }

            Self::SimoderEvalUiBridge
            | Self::SimoderGetBridgeTelemetry
            | Self::SimoderInspectSlDelta
            | Self::SimoderUnlockDebugTools => McpGrant::OpenScpDiagnostics,
        }
    }

    /// Validate arguments and dispatch this built-in tool against `host`.
    pub fn execute(
        self,
        args: &JsonValue,
        host: &dyn HostDispatchProvider,
    ) -> Result<CallToolResult, McpToolError> {
        self.execute_authorized(args, host, None)
    }
}
