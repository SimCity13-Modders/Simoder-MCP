//! actions operations for `StandardHostBackend` (split from the host dispatch monolith).

use super::*;

impl StandardHostBackend {
    pub(super) fn op_capture_window(
        &self,
        target: &str,
    ) -> Result<(JsonValue, String), McpToolError> {
        self.record_and_check(
            "CaptureWindow",
            json!({ "target": target }),
            (
                Self::fixture_capture_metadata(),
                Self::FIXTURE_PNG_BASE64.to_string(),
            ),
        )
    }

    pub(super) fn op_click(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "Click",
            json!({
                "captureId": capture_id,
                "normalizedX": normalized_x,
                "normalizedY": normalized_y
            }),
            json!({
                "result": {
                    "accepted": true,
                    "mechanism": "synthetic-input-path"
                }
            }),
        )
    }

    pub(super) fn op_drag(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "Drag",
            json!({
                "captureId": capture_id,
                "startX": start_x,
                "startY": start_y,
                "endX": end_x,
                "endY": end_y,
                "steps": steps
            }),
            json!({
                "result": {
                    "accepted": true,
                    "steps": steps,
                    "mechanism": "synthetic-input-path"
                }
            }),
        )
    }

    pub(super) fn op_send_key(
        &self,
        target: &str,
        key: AllowedKey,
    ) -> Result<JsonValue, McpToolError> {
        let key_str: &'static str = key.into();
        self.record_and_check(
            "SendKey",
            json!({ "target": target, "key": key_str }),
            json!({
                "result": {
                    "accepted": true,
                    "key": key_str.to_ascii_lowercase(),
                    "target": target
                }
            }),
        )
    }

    pub(super) fn op_confirm_stage(
        &self,
        capture_id: &str,
        stage: StartupStage,
        confidence: f64,
        note: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        let stage_str: &'static str = stage.into();
        self.record_and_check(
            "ConfirmStage",
            json!({
                "captureId": capture_id,
                "stage": stage_str,
                "confidence": confidence,
                "note": note
            }),
            Self::fixture_session_state(),
        )
    }

    pub(super) fn op_wait_for_stage(
        &self,
        stage: StartupStage,
        timeout_seconds: i64,
    ) -> Result<JsonValue, McpToolError> {
        let stage_str: &'static str = stage.into();
        self.record_and_check(
            "WaitForStage",
            json!({
                "stage": stage_str,
                "timeoutSeconds": timeout_seconds
            }),
            Self::fixture_session_state(),
        )
    }

    pub(super) fn op_get_build_tools(
        &self,
        category: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "GetBuildTools",
            json!({ "category": category }),
            json!({
                "result": {
                    "selectedToolId": null,
                    "categories": [
                        { "label": "roads", "categoryId": 1577763374_u32 },
                        { "label": "zones", "categoryId": 831766718_u32 }
                    ],
                    "roadDrawTypes": { "curvy": 0, "straight": 1, "grid": 2, "arc": 3, "circle": 4 }
                }
            }),
        )
    }

    pub(super) fn op_select_tool(
        &self,
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
    ) -> Result<JsonValue, McpToolError> {
        let mode_str: Option<&'static str> = road_draw_type.map(Into::into);
        self.record_and_check(
            "SelectTool",
            json!({
                "toolId": tool_id,
                "deselect": deselect,
                "roadDrawType": mode_str
            }),
            json!({
                "result": {
                    "requestedToolId": tool_id,
                    "deselected": deselect && tool_id.is_none(),
                    "selectedToolId": if deselect && tool_id.is_none() { JsonValue::Null } else { json!(tool_id) },
                    "roadDrawType": mode_str
                }
            }),
        )
    }

    pub(super) fn op_move_camera(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "MoveCamera",
            json!({ "x": x, "y": y, "z": z, "rotate": rotate }),
            json!({
                "result": {
                    "moved": true,
                    "position": [x, y, z],
                    "rotate": rotate
                }
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn op_build_road(
        &self,
        tool_id: Option<u32>,
        draw_type: RoadDrawType,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        let draw_str: &'static str = draw_type.into();
        self.record_and_check(
            "BuildRoad",
            json!({
                "toolId": tool_id,
                "drawType": draw_str,
                "startX": start_x,
                "startY": start_y,
                "endX": end_x,
                "endY": end_y,
                "steps": steps
            }),
            json!({
                "result": {
                    "completed": true,
                    "drawType": draw_str,
                    "toolId": tool_id,
                    "newUnits": []
                }
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn op_assign_zone(
        &self,
        zone_type: ZoneType,
        tool_id: Option<u32>,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        let zone_str: &'static str = zone_type.into();
        self.record_and_check(
            "AssignZone",
            json!({
                "zoneType": zone_str,
                "toolId": tool_id,
                "startX": start_x,
                "startY": start_y,
                "endX": end_x,
                "endY": end_y,
                "steps": steps
            }),
            json!({
                "result": {
                    "completed": true,
                    "zoneType": zone_str,
                    "toolId": tool_id
                }
            }),
        )
    }

    pub(super) fn op_place_building(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "PlaceBuilding",
            json!({
                "toolId": tool_id,
                "normalizedX": normalized_x,
                "normalizedY": normalized_y,
                "rotateSteps": rotate_steps
            }),
            json!({
                "result": {
                    "completed": true,
                    "toolId": tool_id,
                    "rotateSteps": rotate_steps,
                    "newUnits": []
                }
            }),
        )
    }

    pub(super) fn op_inspect_ui_tree(
        &self,
        control_id: Option<u32>,
        max_depth: u32,
        visible_only: bool,
        max_nodes: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "InspectUiTree",
            json!({
                "controlId": control_id,
                "maxDepth": max_depth,
                "visibleOnly": visible_only,
                "maxNodes": max_nodes
            }),
            json!({
                "result": {
                    "viewport": { "width": 1280, "height": 720 },
                    "rootControlId": control_id.unwrap_or(241896001),
                    "nodeCount": 1,
                    "truncated": false,
                    "nodes": [
                        {
                            "depth": 0,
                            "controlId": control_id.unwrap_or(241896001),
                            "visible": true,
                            "width": 300,
                            "height": 201
                        }
                    ]
                }
            }),
        )
    }

    pub(super) fn op_query_ui_dom(
        &self,
        selector: &str,
        limit: u32,
        include_computed_style: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "QueryUiDom",
            json!({
                "selector": selector,
                "limit": limit,
                "includeComputedStyle": include_computed_style
            }),
            json!({
                "result": {
                    "viewport": { "width": 1280, "height": 720 },
                    "selector": selector,
                    "matchedCount": 0,
                    "elements": []
                }
            }),
        )
    }

    pub(super) fn op_get_ui_state(&self) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "GetSimoderUiState",
            json!({}),
            json!({
                "result": {
                    "viewport": { "width": 1280, "height": 720 },
                    "observation": { "phase": "main_menu" },
                    "stylesInjected": true,
                    "slots": [],
                    "patches": []
                }
            }),
        )
    }
}
