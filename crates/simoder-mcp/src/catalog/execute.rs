#![forbid(unsafe_code)]

//! Dispatch for every built-in MCP tool: argument parsing, host/provider calls and typed error mapping.
//!
//! The dispatch table lives in its own module so the catalog enum, grant table and JSON schemas stay
//! reviewable beside each other while the execution surface grows independently.

use super::*;

impl BuiltinToolId {
    /// Validate arguments and carry the authenticated request's permit to the game host.
    pub(crate) fn execute_authorized(
        self,
        args: &JsonValue,
        host: &dyn HostDispatchProvider,
        permit: Option<&ExecutionPermit<'_>>,
    ) -> Result<CallToolResult, McpToolError> {
        let scoped_session = |request: NativeSessionRequest| match permit {
            Some(permit) => host.native_session_authorized(request, permit),
            None => host.native_session(request),
        };
        match self {
            Self::SimoderGetCapabilities => Ok(CallToolResult::success(host.get_capabilities())),
            Self::SimoderGetServiceInfo => Ok(CallToolResult::success(host.get_service_info())),
            Self::SimoderGetUiState => host.get_ui_state().map(CallToolResult::success),
            Self::SimCityInspectUiTree => {
                let control_id = args
                    .get("controlId")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let max_depth = args
                    .get("maxDepth")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(3)
                    .clamp(0, 8) as u32;
                let visible_only = args
                    .get("visibleOnly")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                let max_nodes = args
                    .get("maxNodes")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(120)
                    .clamp(1, 300) as u32;
                host.inspect_ui_tree(control_id, max_depth, visible_only, max_nodes)
                    .map(CallToolResult::success)
            }
            Self::SimCityQueryUiDom => {
                let selector = require_str(args, "selector")?.trim();
                if selector.is_empty() || selector.len() > 256 {
                    return Err(McpToolError::public("selector must be 1..=256 characters"));
                }
                let limit = args
                    .get("limit")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(32)
                    .clamp(1, 100) as u32;
                let include_computed_style = args
                    .get("includeComputedStyle")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                host.query_ui_dom(selector, limit, include_computed_style)
                    .map(CallToolResult::success)
            }
            Self::SimCityGetStartupState => host.get_startup_state().map(CallToolResult::success),
            Self::SimCityCloseGame => match permit {
                Some(permit) => host.close_game_authorized(permit),
                None => host.close_game(),
            }
            .map(CallToolResult::success),
            Self::SimoderGetRuntimeState => host.get_runtime_state().map(CallToolResult::success),
            Self::SimoderGetGameModules => host.get_game_modules().map(CallToolResult::success),
            Self::SimoderGetGameOperation => {
                let permit = permit.ok_or_else(|| {
                    McpToolError::public("Status lookup requires an authenticated session")
                })?;
                let status = match (args.get("operationId"), args.get("captureId")) {
                    (Some(_), None) => {
                        host.game_operation_status(require_str(args, "operationId")?, permit)
                    }
                    (None, Some(_)) => host.capture_status(require_str(args, "captureId")?, permit),
                    _ => {
                        return Err(McpToolError::public(
                            "Supply exactly one of operationId or captureId",
                        ));
                    }
                };
                status.map(CallToolResult::success)
            }
            Self::SimoderExportGameCode => host.export_game_code().map(CallToolResult::success),
            Self::SimCitySkipIntro => scoped_session(NativeSessionRequest {
                consent_id: None,
                operation: NativeSessionOperation::SkipIntro,
                region_id: None,
                city_id: None,
                template_id: None,
                name: None,
                argument: None,
                timeout_seconds: 60,
            })
            .map(CallToolResult::success),
            Self::SimCityGetNativeSession => host
                .native_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::Observe,
                    region_id: None,
                    city_id: None,
                    template_id: None,
                    name: None,
                    argument: None,
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success),
            Self::SimCityEnterGame => {
                let timeout = session_timeout(args, 60)?;
                scoped_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::EnterMenu,
                    region_id: None,
                    city_id: None,
                    template_id: None,
                    name: None,
                    argument: None,
                    timeout_seconds: timeout,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityGetRegionTemplates => host
                .native_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::RegionTemplates,
                    region_id: None,
                    city_id: None,
                    template_id: None,
                    name: None,
                    argument: None,
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success),
            Self::SimCityGetRegions => host
                .native_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::Regions,
                    region_id: None,
                    city_id: None,
                    template_id: None,
                    name: None,
                    argument: None,
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success),
            Self::SimCityGetRegionDetails => {
                let region_id = require_u32(args, "regionId")?;
                host.native_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::RegionDetails,
                    region_id: Some(region_id),
                    city_id: None,
                    template_id: None,
                    name: None,
                    argument: None,
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityCreateSandboxRegion => {
                let template_id = require_u32(args, "templateId")?;
                let region_name = require_str(args, "regionName")?.to_string();
                scoped_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::CreateSandboxRegion,
                    region_id: None,
                    city_id: None,
                    template_id: Some(template_id),
                    name: Some(region_name),
                    argument: None,
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityClaimCity => {
                let region_id = require_u32(args, "regionId")?;
                let city_id = require_u32(args, "cityId")?;
                let city_name = require_str(args, "cityName")?.to_string();
                scoped_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::ClaimCity,
                    region_id: Some(region_id),
                    city_id: Some(city_id),
                    template_id: None,
                    name: Some(city_name),
                    argument: None,
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityLoadCity => {
                let region_id = require_u32(args, "regionId")?;
                let city_id = require_u32(args, "cityId")?;
                let timeout = session_timeout(args, 90)?;
                let consent_id = match args.get("consentId") {
                    None | Some(JsonValue::Null) => None,
                    Some(JsonValue::String(value)) => {
                        let value = value.trim();
                        if value.is_empty()
                            || value.len() > 64
                            || value.chars().any(char::is_control)
                        {
                            return Err(McpToolError::public(
                                "consentId must be 1..=64 printable characters",
                            ));
                        }
                        Some(value.to_owned())
                    }
                    Some(_) => return Err(McpToolError::public("consentId must be a string")),
                };
                scoped_session(NativeSessionRequest {
                    consent_id,
                    operation: NativeSessionOperation::LoadCity,
                    region_id: Some(region_id),
                    city_id: Some(city_id),
                    template_id: None,
                    name: None,
                    argument: args
                        .get("cityUid")
                        .filter(|value| !value.is_null())
                        .map(|_| require_u32(args, "cityUid"))
                        .transpose()?
                        .map(|uid| uid.to_string()),
                    timeout_seconds: timeout,
                })
                .map(CallToolResult::success)
            }
            Self::SimCitySaveCity | Self::SimCityReturnToMenu => {
                let operation = if self == Self::SimCitySaveCity {
                    NativeSessionOperation::SaveCity
                } else {
                    NativeSessionOperation::ReturnToMenu
                };
                scoped_session(NativeSessionRequest {
                    consent_id: None,
                    operation,
                    region_id: None,
                    city_id: None,
                    template_id: None,
                    name: None,
                    argument: None,
                    timeout_seconds: session_timeout(args, 60)?,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityGetWorldUnits => {
                let region_id = require_u32(args, "regionId")?;
                let city_id = require_u32(args, "cityId")?;
                let offset = args.get("offset").and_then(JsonValue::as_i64).unwrap_or(0);
                let limit = args.get("limit").and_then(JsonValue::as_i64).unwrap_or(32);
                validate_world_pagination(offset, limit)?;
                host.native_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::InspectWorldUnits,
                    region_id: Some(region_id),
                    city_id: Some(city_id),
                    template_id: None,
                    name: None,
                    argument: Some(format!("{offset},{limit}")),
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityGetWorldUnit => {
                let region_id = require_u32(args, "regionId")?;
                let city_id = require_u32(args, "cityId")?;
                let unit_ref = require_str(args, "unitRef")?;
                validate_canonical_unit_ref(unit_ref)?;
                host.native_session(NativeSessionRequest {
                    consent_id: None,
                    operation: NativeSessionOperation::InspectWorldUnit,
                    region_id: Some(region_id),
                    city_id: Some(city_id),
                    template_id: None,
                    name: None,
                    argument: Some(unit_ref.to_string()),
                    timeout_seconds: 60,
                })
                .map(CallToolResult::success)
            }
            Self::SimCityStartSession => {
                let raw_mode = require_str(args, "mode")?;
                let mode: LaunchMode = raw_mode.parse().map_err(|_| {
                    McpToolError::public(format!("invalid LaunchMode '{raw_mode}'"))
                })?;
                let region_name = args.get("regionName").and_then(JsonValue::as_str);
                let city_name = args.get("cityName").and_then(JsonValue::as_str);
                match permit {
                    Some(permit) => {
                        host.start_session_authorized(mode, region_name, city_name, permit)
                    }
                    None => host.start_session(mode, region_name, city_name),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityCaptureWindow => {
                let target = match args.get("target") {
                    None => "auto",
                    Some(_) => require_str(args, "target")?,
                };
                if !matches!(target, "auto" | "game") {
                    return Err(McpToolError::public("Capture target must be auto or game"));
                }
                let (metadata, png_b64) = match permit {
                    Some(permit) => host.capture_window_authorized(target, permit)?,
                    None => host.capture_window(target)?,
                };
                Ok(CallToolResult::success_with_png(metadata, png_b64))
            }
            Self::SimCityClick => {
                let capture_id = require_str(args, "captureId")?;
                let nx = require_norm_f64(args, "normalizedX")?;
                let ny = require_norm_f64(args, "normalizedY")?;
                match permit {
                    Some(permit) => host.click_authorized(capture_id, nx, ny, permit),
                    None => host.click(capture_id, nx, ny),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityDrag => {
                let capture_id = require_str(args, "captureId")?;
                let sx = require_norm_f64(args, "startX")?;
                let sy = require_norm_f64(args, "startY")?;
                let ex = require_norm_f64(args, "endX")?;
                let ey = require_norm_f64(args, "endY")?;
                let steps = args
                    .get("steps")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(12)
                    .clamp(4, 40) as u32;
                match permit {
                    Some(permit) => host.drag_authorized(capture_id, sx, sy, ex, ey, steps, permit),
                    None => host.drag(capture_id, sx, sy, ex, ey, steps),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityWaitForStage => {
                let raw_stage = require_str(args, "stage")?;
                let stage: StartupStage = raw_stage
                    .parse()
                    .map_err(|_| McpToolError::public(format!("invalid stage '{raw_stage}'")))?;
                let timeout = require_i64(args, "timeoutSeconds")?;
                let max_timeout = max_wait_timeout_secs();
                if !(MIN_WAIT_STAGE_TIMEOUT_SECS..=max_timeout).contains(&timeout) {
                    return Err(McpToolError::public(format!(
                        "Use timeoutSeconds between 1 and {max_timeout}."
                    )));
                }
                host.wait_for_stage(stage, timeout)
                    .map(CallToolResult::success)
            }
            Self::SimCityGetDiagnostics => {
                let (metadata, maybe_png) = host.get_diagnostics()?;
                match maybe_png {
                    Some(png_b64) => Ok(CallToolResult::success_with_png(metadata, png_b64)),
                    None => Ok(CallToolResult::success(metadata)),
                }
            }
            Self::SimoderSetModEnabled => {
                let mod_id = require_str(args, "modId")?;
                let enabled = require_bool(args, "enabled")?;
                host.set_mod_enabled(mod_id, enabled)
                    .map(CallToolResult::success)
            }
            Self::SimoderGetModSettings => {
                let mod_id = require_str(args, "modId")?;
                host.get_mod_settings(mod_id).map(CallToolResult::success)
            }
            Self::SimoderSetModSettings => {
                let mod_id = require_str(args, "modId")?;
                let values = args
                    .get("values")
                    .and_then(JsonValue::as_object)
                    .ok_or_else(|| {
                        McpToolError::public("missing required object argument 'values'")
                    })?;
                let merge = match args.get("merge") {
                    None | Some(JsonValue::Null) => false,
                    Some(value) => value.as_bool().ok_or_else(|| {
                        McpToolError::public("argument 'merge' must be a boolean")
                    })?,
                };
                match permit {
                    Some(permit) => host.set_mod_settings_authorized(mod_id, values, merge, permit),
                    None => host.set_mod_settings(mod_id, values, merge),
                }
                .map(CallToolResult::success)
            }
            Self::SimoderResetModSettings => {
                let mod_id = require_str(args, "modId")?;
                match permit {
                    Some(permit) => host.reset_mod_settings_authorized(mod_id, permit),
                    None => host.reset_mod_settings(mod_id),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityGetRegionRuntime => {
                let sample_x = optional_finite_f64(args, "sampleX")?;
                let sample_y = optional_finite_f64(args, "sampleY")?;
                host.get_region_runtime(sample_x, sample_y)
                    .map(CallToolResult::success)
            }
            Self::SimCityGetRegionMetadata => {
                let template = args.get("template").and_then(JsonValue::as_str);
                host.get_region_metadata(template)
                    .map(CallToolResult::success)
            }
            Self::SimoderValidateRegionMod => {
                let mod_id = require_str(args, "modId")?;
                host.validate_region_mod(mod_id)
                    .map(CallToolResult::success)
            }
            Self::SimoderGetLogs => {
                let mod_id = args.get("modId").and_then(JsonValue::as_str);
                let limit = args
                    .get("limit")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(DEFAULT_LOG_TAIL_LINES)
                    .clamp(1, MAX_LOG_TAIL_LINES);
                let query = LogQuery {
                    mod_id,
                    limit,
                    level: parse_log_level(args)?,
                    source: optional_log_text(args, "source")?,
                    contains: optional_log_text(args, "contains")?,
                };
                host.get_logs(query).map(CallToolResult::success)
            }
            Self::SimoderReadGameMemory => {
                let address = require_str(args, "address")?;
                let length = require_i64(args, "length")?;
                let max_length = max_memory_read_bytes();
                if !(MIN_MEMORY_READ_BYTES..=max_length).contains(&length) {
                    return Err(McpToolError::public(format!("Use length 1..{max_length}.")));
                }
                host.read_game_memory(address, length)
                    .map(CallToolResult::success)
            }
            Self::SimoderUnlockDebugTools => {
                let category = args
                    .get("category")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let ui_category = args
                    .get("uiCategory")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                host.unlock_debug_tools(category, ui_category)
                    .map(CallToolResult::success)
            }
            Self::SimoderGetBridgeTelemetry => {
                let channel = args.get("channel").and_then(JsonValue::as_str);
                host.get_bridge_telemetry(channel)
                    .map(CallToolResult::success)
            }
            Self::SimoderInspectSlDelta => {
                let payload_hex = require_str(args, "payloadHex")?;
                host.inspect_sldelta(payload_hex)
                    .map(CallToolResult::success)
            }
            Self::SimoderEvalUiBridge => {
                let method = require_str(args, "method")?;
                let verb = require_str(args, "verb")?;
                host.eval_ui_bridge(method, verb)
                    .map(CallToolResult::success)
            }
            Self::SimCityGetBuildTools => {
                let category = args.get("category").and_then(JsonValue::as_str);
                host.get_build_tools(category).map(CallToolResult::success)
            }
            Self::SimCitySelectTool => {
                let tool_id = match args.get("toolId") {
                    None | Some(JsonValue::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .and_then(|id| u32::try_from(id).ok())
                            .filter(|id| *id != 0)
                            .ok_or_else(|| McpToolError::public("toolId must be a positive u32"))?,
                    ),
                };
                let deselect = match args.get("deselect") {
                    None => false,
                    Some(value) => value
                        .as_bool()
                        .ok_or_else(|| McpToolError::public("deselect must be a boolean"))?,
                };
                let road_draw_type = match args.get("roadDrawType") {
                    None | Some(JsonValue::Null) => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .and_then(|mode| mode.parse::<RoadDrawType>().ok())
                            .ok_or_else(|| McpToolError::public("Unknown road draw type"))?,
                    ),
                };
                if deselect == tool_id.is_some() || (deselect && road_draw_type.is_some()) {
                    return Err(McpToolError::public(
                        "Supply a tool ID and optional road mode, or request deselection",
                    ));
                }
                match permit {
                    Some(permit) => {
                        host.select_tool_authorized(tool_id, deselect, road_draw_type, permit)
                    }
                    None => host.select_tool(tool_id, deselect, road_draw_type),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityMoveCamera => {
                let x = require_f64(args, "x")?;
                let y = require_f64(args, "y")?;
                let z = require_f64(args, "z")?;
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    return Err(McpToolError::public("camera x, y, z must be finite"));
                }
                let rotate = match args.get("rotate") {
                    None | Some(JsonValue::Null) => None,
                    Some(value) => Some(
                        value
                            .as_f64()
                            .filter(|angle| angle.is_finite())
                            .ok_or_else(|| McpToolError::public("camera rotate must be finite"))?,
                    ),
                };
                match permit {
                    Some(permit) => host.move_camera_authorized(x, y, z, rotate, permit),
                    None => host.move_camera(x, y, z, rotate),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityBuildRoad => {
                let tool_id = args
                    .get("toolId")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let draw_type = match args.get("drawType").and_then(JsonValue::as_str) {
                    Some(raw) => raw
                        .parse::<RoadDrawType>()
                        .map_err(|_| McpToolError::public(format!("invalid drawType '{raw}'")))?,
                    None => RoadDrawType::Straight,
                };
                let sx = require_f64(args, "worldStartX")?;
                let sy = require_f64(args, "worldStartY")?;
                let ex = require_f64(args, "worldEndX")?;
                let ey = require_f64(args, "worldEndY")?;
                let steps = args
                    .get("steps")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(12)
                    .clamp(4, 40) as u32;
                match permit {
                    Some(permit) => host
                        .build_road_authorized(tool_id, draw_type, sx, sy, ex, ey, steps, permit),
                    None => host.build_road(tool_id, draw_type, sx, sy, ex, ey, steps),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityAssignZone => {
                let raw_zone = require_str(args, "zoneType")?;
                let zone_type: ZoneType = raw_zone
                    .parse()
                    .map_err(|_| McpToolError::public(format!("invalid zoneType '{raw_zone}'")))?;
                let tool_id = args
                    .get("toolId")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let sx = require_f64(args, "worldStartX")?;
                let sy = require_f64(args, "worldStartY")?;
                let ex = require_f64(args, "worldEndX")?;
                let ey = require_f64(args, "worldEndY")?;
                let steps = args
                    .get("steps")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(10)
                    .clamp(4, 40) as u32;
                match permit {
                    Some(permit) => host
                        .assign_zone_authorized(zone_type, tool_id, sx, sy, ex, ey, steps, permit),
                    None => host.assign_zone(zone_type, tool_id, sx, sy, ex, ey, steps),
                }
                .map(CallToolResult::success)
            }
            Self::SimCityPlaceBuilding => {
                let tool_id = require_u32(args, "toolId")?;
                let nx = require_f64(args, "worldX")?;
                let ny = require_f64(args, "worldY")?;
                let rotate_steps = args
                    .get("rotateSteps")
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(0)
                    .clamp(-4, 4) as i32;
                match permit {
                    Some(permit) => {
                        host.place_building_authorized(tool_id, nx, ny, rotate_steps, permit)
                    }
                    None => host.place_building(tool_id, nx, ny, rotate_steps),
                }
                .map(CallToolResult::success)
            }
        }
    }
}
