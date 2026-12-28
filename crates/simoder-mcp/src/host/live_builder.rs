#![forbid(unsafe_code)]

//! City-building and live UI inspection helpers for [`LiveHostBackend`].

use std::time::{Duration, Instant};

use serde_json::{Value as JsonValue, json};

use super::live::{LiveHostBackend, ROUTER_TIMEOUT_MS};
use super::live_session::eval_router_op;
use crate::auth::ExecutionPermit;
use crate::types::{McpToolError, RoadDrawType, ZoneType};

impl LiveHostBackend {
    /// Dispatch one owner-bound world or gesture request within the owning-thread budget.
    fn submit_builder_operation(
        &self,
        permit: &ExecutionPermit<'_>,
        packet: JsonValue,
    ) -> Result<JsonValue, McpToolError> {
        let deadline = Instant::now() + Duration::from_millis(u64::from(ROUTER_TIMEOUT_MS));
        let receipt = self.submit_scoped_operation(permit, packet, deadline)?;
        match receipt.get("dispatchState").and_then(JsonValue::as_str) {
            Some("returned" | "queued" | "running") => Ok(json!({ "result": receipt })),
            Some("indeterminate") => Err(McpToolError::GameOperationIndeterminate(
                receipt
                    .get("operationId")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
            )),
            Some("rejected" | "cancelled") => Err(McpToolError::public(
                receipt
                    .get("reason")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("the host did not apply the interaction")
                    .to_owned(),
            )),
            _ => Err(McpToolError::public("Invalid host game-operation receipt")),
        }
    }

    /// Submit a road segment under the caller's permit; the host decides whether a seam exists.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_road_authorized_live(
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
        let draw_type: &str = draw_type.into();
        self.submit_builder_operation(
            permit,
            json!({
                "op": "build-road", "toolId": tool_id, "drawType": draw_type,
                "start": {"x": start_x, "y": start_y}, "end": {"x": end_x, "y": end_y},
                "steps": steps
            }),
        )
    }

    /// Submit a zoning change under the caller's permit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assign_zone_authorized_live(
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
        let zone_type: &str = zone_type.into();
        self.submit_builder_operation(
            permit,
            json!({
                "op": "assign-zone", "zoneType": zone_type, "toolId": tool_id,
                "start": {"x": start_x, "y": start_y}, "end": {"x": end_x, "y": end_y},
                "steps": steps
            }),
        )
    }

    /// Submit a building placement under the caller's permit.
    pub(super) fn place_building_authorized_live(
        &self,
        tool_id: u32,
        x: f64,
        y: f64,
        rotate_steps: i32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.submit_builder_operation(
            permit,
            json!({
                "op": "place-building", "toolId": tool_id, "position": {"x": x, "y": y},
                "rotateSteps": rotate_steps
            }),
        )
    }

    /// Submit a capture-bound click under the caller's permit.
    pub(super) fn click_authorized_live(
        &self,
        capture_id: &str,
        normalized_x: f64,
        normalized_y: f64,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.submit_builder_operation(
            permit,
            json!({
                "op": "click", "captureId": capture_id, "x": normalized_x, "y": normalized_y
            }),
        )
    }

    /// Submit a capture-bound drag under the caller's permit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn drag_authorized_live(
        &self,
        capture_id: &str,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.submit_builder_operation(
            permit,
            json!({
                "op": "drag", "captureId": capture_id, "startX": start_x, "startY": start_y,
                "endX": end_x, "endY": end_y, "steps": steps
            }),
        )
    }

    pub(super) fn get_build_tools_live(
        &self,
        category: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.session_mutex.lock();
        let res = eval_router_op(
            self.game_operations.as_ref(),
            json!({
                "op": "get-build-tools",
                "category": category
            }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": res }))
    }

    /// Request a road between two world coordinates.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_road_live(
        &self,
        tool_id: Option<u32>,
        draw_type: RoadDrawType,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        let draw_type: &str = draw_type.into();
        self.game_operation(json!({
            "op": "build-road", "toolId": tool_id, "drawType": draw_type,
            "start": {"x": start_x, "y": start_y}, "end": {"x": end_x, "y": end_y},
            "steps": steps
        }))
    }

    /// Request zoning on a world-space area.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assign_zone_live(
        &self,
        zone_type: ZoneType,
        tool_id: Option<u32>,
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        steps: u32,
    ) -> Result<JsonValue, McpToolError> {
        let zone_type: &str = zone_type.into();
        self.game_operation(json!({
            "op": "assign-zone", "zoneType": zone_type, "toolId": tool_id,
            "start": {"x": start_x, "y": start_y}, "end": {"x": end_x, "y": end_y},
            "steps": steps
        }))
    }

    /// Request placement with an explicit world position and game rotation.
    pub(super) fn place_building_live(
        &self,
        tool_id: u32,
        x: f64,
        y: f64,
        rotate_steps: i32,
    ) -> Result<JsonValue, McpToolError> {
        self.game_operation(json!({
            "op": "place-building", "toolId": tool_id, "position": {"x": x, "y": y},
            "rotateSteps": rotate_steps
        }))
    }

    pub(super) fn inspect_ui_tree_live(
        &self,
        control_id: Option<u32>,
        max_depth: u32,
        visible_only: bool,
        max_nodes: u32,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let res = eval_router_op(
            self.game_operations.as_ref(),
            json!({
                "op": "inspect-ui-tree",
                "controlId": control_id,
                "maxDepth": max_depth,
                "visibleOnly": visible_only,
                "maxNodes": max_nodes
            }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": res }))
    }

    pub(super) fn query_ui_dom_live(
        &self,
        selector: &str,
        limit: u32,
        include_computed_style: bool,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let res = eval_router_op(
            self.game_operations.as_ref(),
            json!({
                "op": "query-ui-dom",
                "selector": selector,
                "limit": limit,
                "includeComputedStyle": include_computed_style
            }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": res }))
    }

    pub(super) fn get_ui_state_live(&self) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let res = eval_router_op(
            self.game_operations.as_ref(),
            json!({ "op": "simoder-ui-state" }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": res }))
    }
}
