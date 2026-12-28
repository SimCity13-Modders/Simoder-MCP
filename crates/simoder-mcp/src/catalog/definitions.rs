#![forbid(unsafe_code)]

//! JSON Schema and metadata definitions for built-in tools in [`BuiltinToolId`].

use serde_json::json;

use super::BuiltinToolId;
use crate::config::{max_memory_read_bytes, max_wait_timeout_secs};
use crate::types::{ToolAnnotations, ToolDefinition};

impl BuiltinToolId {
    /// Build the [`ToolDefinition`] advertised in `tools/list`.
    pub fn definition(self) -> ToolDefinition {
        let (description, input_schema, annotations) = match self {
            Self::SimCityAssignZone => (
                "Request RCI zoning in a world-space area of the active Sandbox city.",
                json!({
                    "type": "object",
                    "properties": {
                        "zoneType": {"type": "string", "enum": ["residential", "commercial", "industrial", "unzone"]},
                        "toolId": {"type": ["integer", "null"], "minimum": 1, "maximum": 4294967295u64, "default": null},
                        "worldStartX": {"type": "number"},
                        "worldStartY": {"type": "number"},
                        "worldEndX": {"type": "number"},
                        "worldEndY": {"type": "number"},
                        "steps": {"type": "integer", "default": 10, "minimum": 1, "maximum": 256}
                    },
                    "required": ["zoneType", "worldStartX", "worldStartY", "worldEndX", "worldEndY"]
                }),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityBuildRoad => (
                "Request a road in world coordinates of the active Sandbox city.",
                json!({
                    "type": "object",
                    "properties": {
                        "toolId": {"type": ["integer", "null"], "minimum": 1, "maximum": 4294967295u64, "default": null},
                        "drawType": {"type": "string", "enum": ["curvy", "straight", "grid", "arc", "circle"], "default": "straight"},
                        "worldStartX": {"type": "number"},
                        "worldStartY": {"type": "number"},
                        "worldEndX": {"type": "number"},
                        "worldEndY": {"type": "number"},
                        "steps": {"type": "integer", "default": 12, "minimum": 1, "maximum": 256}
                    },
                    "required": ["worldStartX", "worldStartY", "worldEndX", "worldEndY"]
                }),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityCaptureWindow => (
                "Request a fresh SimCity renderer frame and captureId. Availability depends on Simoder renderer support.",
                json!({"type": "object", "properties": {"target": {"type": "string", "enum": ["auto", "game"], "default": "auto"}}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityClaimCity => (
                "Claim an exact unclaimed city/box ID in a Sandbox region via native CreateBox, with an explicit city name. Refuses non-Sandbox regions, foreign box IDs and already claimed cities.",
                json!({"type": "object", "properties": {"regionId": {"type": "integer"}, "cityId": {"type": "integer"}, "cityName": {"type": "string"}}, "required": ["regionId", "cityId", "cityName"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityClick => (
                "Request an in-game click at a normalized point in the identified Simoder frame.",
                json!({"type": "object", "properties": {"captureId": {"type": "string"}, "normalizedX": {"type": "number"}, "normalizedY": {"type": "number"}}, "required": ["captureId", "normalizedX", "normalizedY"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityCloseGame => (
                "On explicit user instruction, save the active configured SinglePlayer Sandbox and request normal game shutdown.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::mutating(false, true),
            ),
            Self::SimCityCreateSandboxRegion => (
                "Create a new offline Sandbox region through native CreateRegion using an ACTIVE template ID and explicit name.",
                json!({"type": "object", "properties": {"templateId": {"type": "integer"}, "regionName": {"type": "string"}}, "required": ["templateId", "regionName"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityDrag => (
                "Request an isolated in-game drag between normalized coordinates from the identified Simoder frame.",
                json!({
                    "type": "object",
                    "properties": {
                        "captureId": {"type": "string"},
                        "startX": {"type": "number"},
                        "startY": {"type": "number"},
                        "endX": {"type": "number"},
                        "endY": {"type": "number"},
                        "steps": {"type": "integer", "default": 12, "minimum": 1, "maximum": 256}
                    },
                    "required": ["captureId", "startX", "startY", "endX", "endY"]
                }),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityEnterGame => (
                "Enter the game using its native RequestUpdaterData UPDATE_COMPLETE command and wait for menu/city readiness.",
                json!({"type": "object", "properties": {"timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": max_wait_timeout_secs(), "default": 60}}}),
                ToolAnnotations::mutating(true, false),
            ),
            Self::SimCityGetBuildTools => (
                "Inspect available city-building tool palette categories, road/zone/building tool IDs, and currently selected tool inside an active finalized city.",
                json!({"type": "object", "properties": {"category": {"type": ["string", "null"], "default": null}}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityGetDiagnostics => (
                "Collect bounded startup timeline, focus/window state, overlay module names, recent EA/Simoder log tails, the bounded recent region-load diagnostics ring (kind/reason/stage/regionId/cityUid/environment/code/resource/detail/line; same codes and wording as the simoder.region log contract), and the active regionRuntime snapshot (read-only, no session.mutate grant).",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityGetNativeSession => (
                "Read native updater/menu/loading/city state through the DLL's verified owning thread. Returns loading finalization and current save identities.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimCityGetRegionDetails => (
                "Read GetRegionDetails for an exact region ID, including claimable/claimed boxes and regional city UIDs.",
                json!({"type": "object", "properties": {"regionId": {"type": "integer"}}, "required": ["regionId"]}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimCityGetRegionMetadata => (
                "Read declared mod region metadata from the Simoder host: registered environments, allocated claim-template entries, and per-city deposit ratings (coal/ore/oil/water) for Claim City. Reports ModSettings storage metadata (simoder/mod-settings/<modId>/settings.toon); use simoder_get_mod_settings, simoder_set_mod_settings, and simoder_reset_mod_settings for per-mod settings.",
                json!({"type": "object", "properties": {"template": {"type": ["string", "null"], "default": null}}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityRegionUpgrade => (
                "Inspect, dry-run preview, non-destructively upgrade (missing trade links/proxies + optional deposit masks), or explicitly full-reset a saved Schema 4 region with automatic timestamped backups (#191). Writes are allowed only in main_menu or region_view; full-reset requires confirmFullReset=true.",
                json!({
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": {"type": "string", "enum": ["status", "dry-run", "apply", "full-reset"]},
                        "phase": {"type": "string", "enum": ["main_menu", "region_view", "city_view", "unknown"], "default": "region_view"},
                        "saveRegionId": {"type": ["integer", "null"], "default": null},
                        "modId": {"type": ["string", "null"], "default": null},
                        "regionName": {"type": ["string", "null"], "default": null},
                        "applyDepositMasks": {"type": ["boolean", "null"], "default": null},
                        "confirmFullReset": {"type": "boolean", "default": false},
                        "reason": {"type": ["string", "null"], "default": null}
                    }
                }),
                ToolAnnotations::read_only(false),
            ),
            Self::SimCityGetRegionRuntime => (
                "Inspect active Simoder region-engine runtime parameters (environment, PlayArea, ecoSide, physicsFace, controlMap4Cpu/physicsFace stride, external cZoningGrid dimensions, 0x0469A3F7 shader isolation status) and live game-thread terrain height buffers (CPU physics height, F0 original height, and per-city water level plane) plus F0 coordinate indices at optional (sampleX, sampleY). Fails closed when terrain is unloaded or outside the live x86 render loop.",
                json!({"type": "object", "properties": {"sampleX": {"type": ["number", "null"], "default": null}, "sampleY": {"type": ["number", "null"], "default": null}}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityGetRegionTemplates => (
                "Read the game's native RegionTemplates data. Use an actual ACTIVE template key in Sandbox creation.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityGetRegions => (
                "Read native PlayingRegions, including Sandbox flags and save identities.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimCityGetStartupState => (
                "Read the current SimCity startup state without launching, clicking, typing, terminating, or restarting anything. Distinguishes frontendLoading from cityLoading, includes details (stageSinceMs, stalledSeconds, and observed launcherPreload/network fields when provided) plus allowedTools for the current stage. loadingFinalized applies only to city simulation (may be false in mainMenu).",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityGetWorldUnit => (
                "Inspect one native slot,stamp reference in the exact loaded Sandbox city: native reference, position, unit name and property key.",
                json!({"type": "object", "properties": {"regionId": {"type": "integer"}, "cityId": {"type": "integer"}, "unitRef": {"type": "string"}}, "required": ["regionId", "cityId", "unitRef"]}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimCityGetWorldUnits => (
                "List a bounded page of native unit references in the exact finalized Sandbox city. Each reference contains both slot and generation stamp.",
                json!({"type": "object", "properties": {"regionId": {"type": "integer"}, "cityId": {"type": "integer"}, "offset": {"type": "integer", "default": 0}, "limit": {"type": "integer", "default": 32}}, "required": ["regionId", "cityId"]}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimCityInspectUiTree => (
                "Inspect the live scrui UI control hierarchy (control IDs, coordinates, pinning, drawable types, styles, and bounding rects) inside EAWebKit.",
                json!({"type": "object", "properties": {"controlId": {"type": ["integer", "null"], "default": null}, "maxDepth": {"type": "integer", "default": 3, "minimum": 0, "maximum": 8}, "visibleOnly": {"type": "boolean", "default": true}, "maxNodes": {"type": "integer", "default": 120, "minimum": 1, "maximum": 300}}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCityLoadCity => (
                "Load a claimed Sandbox city using native loadGame and await isLoadingFinalized plus matching activeBoxId, ActiveCityUID and RegionID. Outside the configured automation scope the host may open an in-game consent prompt and return a `pendingConsent` receipt (state pending); retry the same call with `consentId` to poll, and once allowed the host consumes the one-shot consent and loads the city. Denied/timeout/revoked/consumed returns a readable failure; the tool never auto-retries the mutation.",
                json!({"type": "object", "properties": {"regionId": {"type": "integer"}, "cityId": {"type": "integer"}, "cityUid": {"type": ["integer", "null"], "minimum": 1}, "consentId": {"type": ["string", "null"], "maxLength": 64, "description": "Consent id from a prior pendingConsent receipt; retry with it to poll/consume."}, "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": max_wait_timeout_secs(), "default": 90}}, "required": ["regionId", "cityId"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCitySaveCity | Self::SimCityReturnToMenu => (
                if self == Self::SimCitySaveCity {
                    "Save the active configured SinglePlayer Sandbox city and report the engine's save confirmation."
                } else {
                    "Save the active configured SinglePlayer Sandbox city, then return to the menu after a fresh authorization check."
                },
                json!({"type": "object", "properties": {"timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": max_wait_timeout_secs(), "default": 60}}}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityMoveCamera => (
                "Queue a camera move in the configured SinglePlayer Sandbox and return the observed pose.",
                json!({"type": "object", "properties": {"x": {"type": "number"}, "y": {"type": "number"}, "z": {"type": "number"}, "rotate": {"type": ["number", "null"], "default": null}}, "required": ["x", "y", "z"]}),
                ToolAnnotations::mutating(true, false),
            ),
            Self::SimCityPlaceBuilding => (
                "Request a building at a world position with explicit game rotation.",
                json!({"type": "object", "properties": {"toolId": {"type": "integer", "minimum": 1, "maximum": 4294967295u64}, "worldX": {"type": "number"}, "worldY": {"type": "number"}, "rotateSteps": {"type": "integer", "default": 0, "minimum": -16, "maximum": 16}}, "required": ["toolId", "worldX", "worldY"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityQueryUiDom => (
                "Query live EAWebKit DOM elements by CSS selector and inspect tag, attributes, bounding rects, parent linkage, and computed CSS styles.",
                json!({"type": "object", "properties": {"selector": {"type": "string"}, "limit": {"type": "integer", "default": 32, "minimum": 1, "maximum": 100}, "includeComputedStyle": {"type": "boolean", "default": true}}, "required": ["selector"]}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimCitySelectTool => (
                "Queue selection of a visible, unlocked tool in the configured SinglePlayer Sandbox, or clear the current selection.",
                json!({"type": "object", "properties": {"toolId": {"type": ["integer", "null"], "minimum": 1, "maximum": 4294967295u64, "default": null}, "deselect": {"type": "boolean", "default": false}, "roadDrawType": {"type": ["string", "null"], "enum": ["curvy", "straight", "grid", "arc", "circle", null], "default": null}}}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCitySkipIntro => (
                "Request Simoder-Base’s 'intro.skip' UI action through the generic host ui-action transport (Base owns the intro-skip behavior).",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::mutating(true, false),
            ),
            Self::SimCityStartSession => (
                "Resolve an exact claimed Sandbox city in the running process and confirm its identity. Loading a different city requires a confirmed offline mainMenu and Simoder's scoped load capability; if the game is at launcherPlay call simcity_enter_game first, or at intro call simcity_skip_intro (precondition denials return structuredContent.error with nextTool).",
                json!({"type": "object", "properties": {"mode": {"type": "string", "enum": ["Continue", "Play"]}, "regionName": {"type": ["string", "null"], "default": null}, "cityName": {"type": ["string", "null"], "default": null}}, "required": ["mode"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimCityWaitForStage => (
                "Wait between 1 and 300 seconds by default (raise up to 3600 with SIMODER_MCP_MAX_WAIT_TIMEOUT_SECS) for a target stage, returning early with structuredContent.error for requires_stage (with nextTool), requires_human_action, or stalled (suspectedInfiniteLoading with stage and stalledSeconds; never force-kills).",
                json!({"type": "object", "properties": {"stage": {"type": "string"}, "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": max_wait_timeout_secs()}}, "required": ["stage", "timeoutSeconds"]}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderEvalUiBridge => (
                "Read an allowlisted game-data value through the Simoder host. method must be RequestGameData.",
                json!({"type": "object", "properties": {"method": {"type": "string", "enum": ["RequestGameData"]}, "verb": {"type": "string"}}, "required": ["method", "verb"]}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimoderExportGameCode => (
                "Export a PE analysis artifact to the game's fixed Simoder log directory for REA/Ghidra analysis.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimoderGetBridgeTelemetry => (
                "Inspect bounded EAWebKit JavaScript bridge observations, available hook coverage, capture quality, and observed clock/pause state.",
                json!({"type": "object", "properties": {"channel": {"type": ["string", "null"], "default": null}}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetCapabilities => (
                "Discover actual integration support, OpenSCP extensions, decoupled mod tool count, and fresh loader readiness.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetGameModules => (
                "List modules of the exact game instance owning the native MCP mod. Returns base addresses and image sizes.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetGameOperation => (
                "Inspect a submitted command's dispatch state, or check a capture's session, freshness and window geometry binding.",
                json!({
                    "type": "object",
                    "properties": {
                        "operationId": {"type": "string", "pattern": "^[0-9a-f]{16}$"},
                        "captureId": {"type": "string", "pattern": "^[0-9a-f]{16}$"}
                    },
                    "oneOf": [{"required": ["operationId"]}, {"required": ["captureId"]}]
                }),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetModSettings => (
                "Read one mod's persisted TOON settings (simoder/mod-settings/<modId>/settings.toon) through the Simoder host contract without duplicating validation logic in MCP.",
                json!({"type": "object", "properties": {"modId": {"type": "string"}}, "required": ["modId"]}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderSetModSettings => (
                "Replace or merge one mod's persisted TOON settings (simoder/mod-settings/<modId>/settings.toon) atomically through Simoder's owner-bound host contract (requires session.mutate).",
                json!({"type": "object", "properties": {"modId": {"type": "string"}, "values": {"type": "object"}, "merge": {"type": "boolean", "default": false}}, "required": ["modId", "values"]}),
                ToolAnnotations::mutating(false, true),
            ),
            Self::SimoderResetModSettings => (
                "Reset one mod's persisted TOON settings (remove simoder/mod-settings/<modId>/settings.toon) through Simoder's owner-bound host contract (requires session.mutate).",
                json!({"type": "object", "properties": {"modId": {"type": "string"}}, "required": ["modId"]}),
                ToolAnnotations::mutating(true, true),
            ),
            Self::SimoderGetLogs => (
                "Read up to 200 recent Simoder log lines, optionally filtering by exact modId, minimum level (trace, debug, info, warn, error; case-insensitive), bracketed source tag, and substring contains; all filters apply before limit.",
                json!({
                    "type": "object",
                    "properties": {
                        "modId": {"type": ["string", "null"], "default": null},
                        "limit": {"type": "integer", "default": 80},
                        "level": {"type": ["string", "null"], "default": null, "enum": ["trace", "debug", "info", "warn", "error", null]},
                        "source": {"type": ["string", "null"], "default": null},
                        "contains": {"type": ["string", "null"], "default": null}
                    }
                }),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetRuntimeState => (
                "Inspect the current loader mod snapshot when supported, otherwise report filesystem observations as unavailable runtime state.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetServiceInfo => (
                "Read the actual native MCP mod PID, owning game PID, and ABI v2 transport mode.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderGetUiState => (
                "Inspect Simoder's live declarative UI composition state inside EAWebKit: active phase, __simoderUiHost, injected stylesheets, slot containers, and mounted patches.",
                json!({"type": "object", "properties": {}}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderInspectSlDelta => (
                "Parse and validate a retail SLDelta v4 container hex payload, checking 0xFF020300 record headers and deltaId monotonicity (OpenSCP).",
                json!({"type": "object", "properties": {"payloadHex": {"type": "string"}}, "required": ["payloadHex"]}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderReadGameMemory => (
                "Read 1..1048576 bytes by default (raise up to 16777216 with SIMODER_MCP_MAX_MEMORY_READ_BYTES) at an exact hexadecimal virtual address in the owning game's 32-bit address space.",
                json!({"type": "object", "properties": {"address": {"type": "string"}, "length": {"type": "integer", "minimum": 1, "maximum": max_memory_read_bytes()}}, "required": ["address", "length"]}),
                ToolAnnotations::read_only(false),
            ),
            Self::SimoderSetModEnabled => (
                "Enable or disable one exact discovered authoring mod ID through the running Simoder DLL and report the committed setting.",
                json!({"type": "object", "properties": {"modId": {"type": "string"}, "enabled": {"type": "boolean"}}, "required": ["modId", "enabled"]}),
                ToolAnnotations::mutating(false, false),
            ),
            Self::SimoderValidateRegionMod => (
                "Validate one installed Schema 4 region mod through Simoder's single-source validator (load_region_mod) and return the exact RuleId findings without duplicating validation logic in MCP.",
                json!({"type": "object", "properties": {"modId": {"type": "string"}}, "required": ["modId"]}),
                ToolAnnotations::read_only(true),
            ),
            Self::SimoderUnlockDebugTools => (
                "Request an overlay for three retail development-tool menu properties. The host builds and mounts the patches in RAM and reports whether the tools became selectable; property patches alone do not prove executable tool implementations exist. A category or uiCategory of 0 (or null) selects the retail default.",
                json!({"type": "object", "properties": {"category": {"type": ["integer", "null"], "default": null}, "uiCategory": {"type": ["integer", "null"], "default": null}}}),
                ToolAnnotations::mutating(true, false),
            ),
        };
        ToolDefinition {
            name: self.as_str().to_string(),
            description: description.to_string(),
            input_schema,
            output_schema: Some(json!({"type": "object", "properties": {"result": true}})),
            annotations,
        }
    }
}
