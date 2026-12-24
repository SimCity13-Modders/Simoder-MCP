//! actions operations for `LiveHostBackend` (split from the host dispatch monolith).

use super::*;

impl LiveHostBackend {
    pub(super) fn op_capture_window(
        &self,
        target: &str,
    ) -> Result<(JsonValue, String), McpToolError> {
        let frame = eval_router_op(
            self.game_operations.as_ref(),
            json!({"op": "capture-frame", "target": target}),
            ROUTER_TIMEOUT_MS,
        )?;
        decode_frame_result(&frame)
    }

    pub(super) fn op_capture_window_authorized(
        &self,
        target: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<(JsonValue, String), McpToolError> {
        if let Some(callback) = &self.authorized_operations {
            let capabilities = eval_router_op(
                self.game_operations.as_ref(),
                json!({"op":"capabilities"}),
                ROUTER_TIMEOUT_MS,
            )?;
            if capabilities["ownedCaptureReceipts"] == true {
                let request = json!({"op":"capture-frame", "target":target}).to_string();
                return decode_frame_result(&parse_operation_reply(&callback(
                    permit,
                    &request,
                    ROUTER_TIMEOUT_MS,
                )?)?);
            }
        }
        self.op_capture_window(target)
    }

    pub(super) fn op_capture_status(
        &self,
        capture_id: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        let callback = self.authorized_operations.as_ref().ok_or_else(|| {
            McpToolError::public(
                "Capture status requires a Simoder host with session-bound captures",
            )
        })?;
        let request = json!({"op":"capture-status", "captureId":capture_id}).to_string();
        let result = parse_operation_reply(&callback(permit, &request, ROUTER_TIMEOUT_MS)?)?;
        Ok(json!({"result":result}))
    }

    pub(super) fn op_click(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
    ) -> Result<JsonValue, McpToolError> {
        self.game_operation(json!({
            "op": "click", "captureId": capture_id, "x": normalized_x, "y": normalized_y
        }))
    }

    pub(super) fn op_drag(
        &self,
        capture_id: &str,
        sx: f64,
        sy: f64,
        ex: f64,
        ey: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.game_operation(json!({
            "op": "drag", "captureId": capture_id, "startX": sx, "startY": sy,
            "endX": ex, "endY": ey, "steps": steps
        }))
    }

    pub(super) fn op_send_key(
        &self,
        _target: &str,
        _key: AllowedKey,
    ) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Use named game operations in place of simcity_send_key.",
        ))
    }

    pub(super) fn op_confirm_stage(
        &self,
        _capture_id: &str,
        stage: StartupStage,
        _confidence: f64,
        _note: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        let state = self.op_get_startup_state()?;
        if state["source"] == "nativeObservation" && state["stage"] == json!(stage) {
            return Ok(state);
        }
        Err(McpToolError::public(
            "Requested stage was not observed by Simoder.",
        ))
    }

    pub(super) fn op_wait_for_stage(
        &self,
        stage: StartupStage,
        timeout_seconds: i64,
    ) -> Result<JsonValue, McpToolError> {
        let max_timeout = crate::config::max_wait_timeout_secs();
        let deadline =
            Instant::now() + Duration::from_secs(timeout_seconds.clamp(1, max_timeout) as u64);
        let expected_json = serde_json::to_value(stage).unwrap_or_else(|_| json!("mainMenu"));
        loop {
            let state = self.op_get_startup_state()?;
            if state["stage"] == expected_json {
                return Ok(state);
            }
            let current_stage = state["stage"]
                .as_str()
                .and_then(|s| s.parse::<StartupStage>().ok());
            let stalled_seconds = state["details"]["stalledSeconds"].as_u64().unwrap_or(0);
            if let Some(early_err) = crate::host::startup_state::wait_for_stage_early_outcome(
                current_stage,
                stage,
                stalled_seconds,
                self.stall_threshold_secs,
            ) {
                return Err(early_err);
            }
            if Instant::now() >= deadline {
                return Err(McpToolError::public(format!(
                    "Timed out waiting for stage {expected_json}; last observed stage: {}",
                    state["stage"]
                )));
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    pub(super) fn op_get_build_tools(
        &self,
        category: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.get_build_tools_live(category)
    }

    pub(super) fn op_select_tool(
        &self,
        _tool_id: Option<u32>,
        _deselect: bool,
        _road_draw_type: Option<RoadDrawType>,
    ) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Palette commands require owner-bound game authorization",
        ))
    }

    pub(super) fn op_select_tool_authorized(
        &self,
        tool_id: Option<u32>,
        deselect: bool,
        road_draw_type: Option<RoadDrawType>,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        let deadline = Instant::now() + Duration::from_millis(u64::from(ROUTER_TIMEOUT_MS));
        self.submit_scoped_operation(
            permit,
            json!({"op":"select-tool", "toolId":tool_id, "deselect":deselect,
                "roadDrawType":road_draw_type.map(|mode| mode as u32)}),
            deadline,
        )
        .map(|receipt| json!({"result":receipt}))
    }

    pub(super) fn op_move_camera(
        &self,
        _x: f64,
        _y: f64,
        _z: f64,
        _rotate: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Camera commands require owner-bound game authorization",
        ))
    }

    pub(super) fn op_move_camera_authorized(
        &self,
        x: f64,
        y: f64,
        z: f64,
        rotate: Option<f64>,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        let deadline = Instant::now() + Duration::from_millis(u64::from(ROUTER_TIMEOUT_MS));
        self.submit_scoped_operation(
            permit,
            json!({"op":"move-camera", "x":x, "y":y, "z":z, "rotate":rotate}),
            deadline,
        )
        .map(|receipt| json!({"result":receipt}))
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
        self.build_road_live(tool_id, draw_type, start_x, start_y, end_x, end_y, steps)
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
        self.assign_zone_live(zone_type, tool_id, start_x, start_y, end_x, end_y, steps)
    }

    pub(super) fn op_place_building(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
    ) -> Result<JsonValue, McpToolError> {
        self.place_building_live(tool_id, normalized_x, normalized_y, rotate_steps)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn op_build_road_authorized(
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
        self.build_road_authorized_live(
            tool_id, draw_type, start_x, start_y, end_x, end_y, steps, permit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn op_assign_zone_authorized(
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
        self.assign_zone_authorized_live(
            zone_type, tool_id, start_x, start_y, end_x, end_y, steps, permit,
        )
    }

    pub(super) fn op_place_building_authorized(
        &self,
        tool_id: u32,
        normalized_x: f64,
        normalized_y: f64,
        rotate_steps: i32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.place_building_authorized_live(
            tool_id,
            normalized_x,
            normalized_y,
            rotate_steps,
            permit,
        )
    }

    pub(super) fn op_click_authorized(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.click_authorized_live(capture_id, normalized_x, normalized_y, permit)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn op_drag_authorized(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.drag_authorized_live(capture_id, start_x, start_y, end_x, end_y, steps, permit)
    }

    pub(super) fn op_inspect_ui_tree(
        &self,
        control_id: Option<u32>,
        max_depth: u32,
        visible_only: bool,
        max_nodes: u32,
    ) -> Result<JsonValue, McpToolError> {
        self.inspect_ui_tree_live(control_id, max_depth, visible_only, max_nodes)
    }

    pub(super) fn op_query_ui_dom(
        &self,
        selector: &str,
        limit: u32,
        include_computed_style: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.query_ui_dom_live(selector, limit, include_computed_style)
    }

    pub(super) fn op_get_ui_state(&self) -> Result<JsonValue, McpToolError> {
        self.get_ui_state_live()
    }
}
