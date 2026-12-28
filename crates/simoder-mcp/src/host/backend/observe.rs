//! observe operations for `StandardHostBackend` (split from the host dispatch monolith).

use super::*;

impl StandardHostBackend {
    pub(super) fn op_get_diagnostics(&self) -> Result<(JsonValue, Option<String>), McpToolError> {
        let without_image = *self.mode.lock() == BackendSimulationMode::WithoutImage;
        let last_capture = if without_image {
            JsonValue::Null
        } else {
            Self::fixture_capture_metadata()
        };
        let png = if without_image {
            None
        } else {
            Some(Self::FIXTURE_PNG_BASE64.to_string())
        };
        self.record_and_check(
            "GetDiagnostics",
            json!({}),
            (
                json!({
                    "state": Self::fixture_session_state(),
                    "overlayModules": ["synthetic-module"],
                    "recentLogLines": ["synthetic-log"],
                    "regionLoadDiagnostics": {
                        "available": true,
                        "capacity": 32,
                        "count": 1,
                        "entries": [{
                            "kind": "load-result",
                            "reason": "failed",
                            "stage": "load-result",
                            "regionId": 22,
                            "cityUid": 1026,
                            "environment": "0xBF054698",
                            "code": "102",
                            "resource": null,
                            "detail": null,
                            "line": "region-load stage=load-result outcome=failed result=102 message_id=10014 code=102 ids=region=22 city=1026",
                            "sequence": 0
                        }]
                    },
                    "regionRuntime": {
                        "available": false,
                        "reason": "fixture-backend"
                    },
                    "lastCapture": last_capture,
                    "generatedAtUtc": Self::FIXTURE_TIME_UTC
                }),
                png,
            ),
        )
    }

    pub(super) fn op_get_runtime_state(&self) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "GetRuntimeEvidence",
            json!({}),
            json!({
                "result": {
                    "available": false,
                    "fresh": false,
                    "message": "synthetic unavailable evidence",
                    "snapshot": null,
                    "readAtUtc": Self::FIXTURE_TIME_UTC
                }
            }),
        )
    }

    pub(super) fn op_get_logs(&self, query: LogQuery<'_>) -> Result<JsonValue, McpToolError> {
        let mut arguments = json!({ "modId": query.mod_id, "limit": query.limit });
        let mut result = json!({
            "lines": ["synthetic-log"],
            "modId": query.mod_id,
            "readAtUtc": Self::FIXTURE_TIME_UTC
        });
        if let Some(level) = query.level {
            arguments["level"] = json!(level.as_str());
            result["level"] = json!(level.as_str());
        }
        if let Some(source) = query.source {
            arguments["source"] = json!(source);
            result["source"] = json!(source);
        }
        if let Some(contains) = query.contains {
            arguments["contains"] = json!(contains);
            result["contains"] = json!(contains);
        }
        self.record_and_check("GetModLogs", arguments, json!({ "result": result }))
    }

    pub(super) fn op_get_capabilities(&self) -> JsonValue {
        json!({
            "result": {
                "schemaVersion": 2,
                "nativeModDll": true,
                "hostAbiVersion": 2,
                "gamePid": self.game_pid,
                "loaderControlReady": true,
                "openScpExtensions": [
                    "simoder_unlock_debug_tools",
                    "simoder_get_bridge_telemetry",
                    "simoder_inspect_sldelta",
                    "simoder_eval_ui_bridge"
                ],
                "decoupledModToolsRegistered": self.op_list_external_mod_tools().len()
            }
        })
    }

    pub(super) fn op_get_service_info(&self) -> JsonValue {
        json!({
            "result": {
                "serverPid": self.game_pid,
                "gamePid": self.game_pid,
                "transport": "native-mod-dll-abi-v2"
            }
        })
    }

    pub(super) fn op_unlock_debug_tools(
        &self,
        category: Option<u32>,
        ui_category: Option<u32>,
    ) -> Result<JsonValue, McpToolError> {
        let (cat, ui_cat, payload) = build_openscp_debug_tools_descriptor(category, ui_category);
        self.record_and_check(
            "OpenScpUnlockDebugTools",
            json!({ "category": cat, "uiCategory": ui_cat }),
            payload,
        )
    }

    pub(super) fn op_get_bridge_telemetry(
        &self,
        channel: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "OpenScpGetBridgeTelemetry",
            json!({ "channel": channel }),
            build_openscp_bridge_telemetry_snapshot(channel),
        )
    }

    pub(super) fn op_inspect_sldelta(&self, payload_hex: &str) -> Result<JsonValue, McpToolError> {
        let (byte_len, payload) = decode_openscp_sldelta_v4_hex(payload_hex)?;
        self.record_and_check(
            "OpenScpInspectSlDelta",
            json!({ "byteLength": byte_len }),
            payload,
        )
    }

    pub(super) fn op_eval_ui_bridge(
        &self,
        method: &str,
        verb: &str,
    ) -> Result<JsonValue, McpToolError> {
        if method != "RequestGameData" {
            return Err(McpToolError::public("method must be RequestGameData"));
        }
        if verb.trim().is_empty() {
            return Err(McpToolError::public("bridge verb cannot be empty"));
        }
        self.record_and_check(
            "OpenScpEvalUiBridge",
            json!({ "method": method, "verb": verb }),
            json!({
                "result": {
                    "dispatched": true,
                    "method": method,
                    "verb": verb
                }
            }),
        )
    }

    pub(super) fn op_list_external_mod_tools(&self) -> Vec<ExternalModTool> {
        let active = self.active_mod_generations.lock();
        self.external_tools
            .lock()
            .values()
            .filter(|t| active.get(&t.meta.owner_mod_id).copied() == Some(t.meta.owner_generation))
            .map(|t| t.meta.clone())
            .collect()
    }

    pub(super) fn op_get_region_runtime(
        &self,
        sample_x: Option<f64>,
        sample_y: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "region-runtime",
            json!({ "sampleX": sample_x, "sampleY": sample_y }),
            json!({
                "available": true,
                "profileSource": "retailDefault",
                "heightBuffers": {
                    "available": false,
                    "reason": "no-qualified-runtime-terrain-buffer-seam"
                }
            }),
        )
    }

    pub(super) fn op_validate_region_mod(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "region-validate",
            json!({ "modId": mod_id }),
            json!({
                "available": true,
                "valid": true,
                "modId": mod_id,
                "validRegions": [],
                "findings": []
            }),
        )
    }

    pub(super) fn op_get_region_metadata(
        &self,
        template: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "region-metadata",
            json!({ "template": template }),
            json!({
                "available": true,
                "registeredEnvironments": [],
                "claimTemplates": [],
                "modSettings": {
                    "available": true,
                    "storageDir": "simoder/mod-settings",
                    "format": "toon"
                }
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn op_region_upgrade(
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
        self.record_and_check(
            "region-upgrade",
            json!({
                "action": action,
                "phase": phase,
                "saveRegionId": save_region_id,
                "modId": mod_id,
                "regionName": region_name,
                "applyDepositMasks": apply_deposit_masks,
                "confirmFullReset": confirm_full_reset,
                "reason": reason,
            }),
            json!({
                "availableBaselines": [],
                "saveRegionId": save_region_id,
                "ledger": null,
            }),
        )
    }

    pub(super) fn op_get_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "mod-settings-get",
            json!({ "modId": mod_id }),
            json!({
                "available": true,
                "modId": mod_id,
                "storagePath": format!("simoder/mod-settings/{mod_id}/settings.toon"),
                "format": "toon",
                "values": {}
            }),
        )
    }

    pub(super) fn op_set_mod_settings(
        &self,
        mod_id: &str,
        values: &serde_json::Map<String, JsonValue>,
        merge: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "mod-settings-set",
            json!({ "modId": mod_id, "values": values, "merge": merge }),
            json!({
                "available": true,
                "modId": mod_id,
                "storagePath": format!("simoder/mod-settings/{mod_id}/settings.toon"),
                "format": "toon",
                "merge": merge,
                "values": values
            }),
        )
    }

    pub(super) fn op_reset_mod_settings(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "mod-settings-reset",
            json!({ "modId": mod_id }),
            json!({
                "available": true,
                "modId": mod_id,
                "storagePath": format!("simoder/mod-settings/{mod_id}/settings.toon"),
                "reset": true
            }),
        )
    }

    pub(super) fn op_invoke_external_mod_tool(
        &self,
        tool_name: &str,
        arguments: &JsonValue,
        _granted: &[String],
    ) -> Result<JsonValue, McpToolError> {
        let active = self.active_mod_generations.lock();
        let tools = self.external_tools.lock();
        let Some(entry) = tools.get(tool_name) else {
            return Err(McpToolError::public(format!(
                "unknown or unregistered tool '{tool_name}'"
            )));
        };
        if active.get(&entry.meta.owner_mod_id).copied() != Some(entry.meta.owner_generation) {
            return Err(McpToolError::public(format!(
                "tool '{tool_name}' belongs to a stale unloaded mod generation"
            )));
        }
        let handler = Arc::clone(&entry.handler);
        drop(tools);
        drop(active);
        let payload = handler(arguments)?;
        Ok(json!({ "result": payload }))
    }
}
