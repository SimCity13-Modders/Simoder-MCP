//! mods operations for `LiveHostBackend` (split from the host dispatch monolith).

use super::*;

impl LiveHostBackend {
    pub(super) fn op_get_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        if mod_id.trim().is_empty() {
            return Err(McpToolError::public("modId is required"));
        }
        self.game_operation_result(json!({"op": "mod-settings-get", "modId": mod_id}))
    }

    pub(super) fn op_set_mod_settings(
        &self,
        _mod_id: &str,
        _values: &serde_json::Map<String, JsonValue>,
        _merge: bool,
    ) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Mod settings writes require owner-bound game authorization",
        ))
    }

    pub(super) fn op_set_mod_settings_authorized(
        &self,
        mod_id: &str,
        values: &serde_json::Map<String, JsonValue>,
        merge: bool,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        if mod_id.trim().is_empty() {
            return Err(McpToolError::public("modId is required"));
        }
        self.authorized_game_operation_result(
            permit,
            json!({"op": "mod-settings-set", "modId": mod_id, "values": values, "merge": merge}),
        )
    }

    pub(super) fn op_reset_mod_settings(&self, _mod_id: &str) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Mod settings reset requires owner-bound game authorization",
        ))
    }

    pub(super) fn op_reset_mod_settings_authorized(
        &self,
        mod_id: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        if mod_id.trim().is_empty() {
            return Err(McpToolError::public("modId is required"));
        }
        self.authorized_game_operation_result(
            permit,
            json!({"op": "mod-settings-reset", "modId": mod_id}),
        )
    }

    pub(super) fn op_invoke_external_mod_tool(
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
