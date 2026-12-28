//! observe operations for `LiveHostBackend` (split from the host dispatch monolith).

use super::*;

impl LiveHostBackend {
    pub(super) fn op_read_game_memory(
        &self,
        address: &str,
        length: i64,
    ) -> Result<JsonValue, McpToolError> {
        let max_length = max_memory_read_bytes();
        if length <= 0 || length > max_length {
            return Err(McpToolError::public(format!(
                "length {length} out of bounds 1..={max_length}"
            )));
        }
        let parsed = parse_hex_address(address)?;
        #[cfg(windows)]
        {
            let bytes =
                crate::host::win32_live::read_process_memory_checked(parsed, length as usize)
                    .map_err(McpToolError::public)?;
            let digest = hex::encode(Sha256::digest(&bytes));
            Ok(json!({
                "processId": self.game_pid,
                "address": format!("0x{parsed:08X}"),
                "length": bytes.len(),
                "hex": hex::encode(&bytes),
                "sha256": digest,
                "readAtUtc": format_utc_now()
            }))
        }
        #[cfg(not(windows))]
        {
            let _ = parsed;
            Err(McpToolError::public(
                "live memory inspection is only supported on Windows",
            ))
        }
    }

    pub(super) fn op_get_game_modules(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        {
            let modules = crate::host::win32_live::enumerate_process_modules(self.game_pid)
                .map_err(McpToolError::public)?;
            let projected: Vec<JsonValue> = modules
                .into_iter()
                .map(|m| {
                    json!({
                        "name": m.name,
                        "path": m.path,
                        "baseAddress": format!("0x{:08X}", m.base_address),
                        "imageSize": m.image_size
                    })
                })
                .collect();
            Ok(json!({
                "result": {
                    "processId": self.game_pid,
                    "observedAtUtc": format_utc_now(),
                    "modules": projected
                }
            }))
        }
        #[cfg(not(windows))]
        {
            Err(McpToolError::public(
                "module enumeration is only supported on Windows",
            ))
        }
    }

    pub(super) fn op_export_game_code(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        {
            let root = self
                .game_root
                .as_deref()
                .ok_or_else(|| McpToolError::public("game root unavailable for code export"))?;
            crate::host::code_export::export_game_code(self.game_pid, root)
                .map_err(McpToolError::public)
        }
        #[cfg(not(windows))]
        {
            Err(McpToolError::public(
                "live code export is only supported on Windows",
            ))
        }
    }

    pub(super) fn op_get_diagnostics(&self) -> Result<(JsonValue, Option<String>), McpToolError> {
        let state = self.op_get_startup_state()?;
        let logs = self.op_get_logs(LogQuery::new(None, 40))?;
        let recent_lines = logs
            .get("result")
            .and_then(|r| r.get("lines"))
            .cloned()
            .unwrap_or_else(|| json!([]));

        let module_names: Vec<String> = self
            .get_game_modules()
            .ok()
            .and_then(|v| {
                v.get("result")?.get("modules")?.as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("name").and_then(JsonValue::as_str).map(String::from))
                        .collect()
                })
            })
            .unwrap_or_default();
        // Read-only Simoder-side route (`load_diagnostics` ring); older hosts that do not know the
        // route return a clean unavailable object instead of failing the whole diagnostics call.
        let region_load_diagnostics = self
            .game_operation(json!({"op": "region-diagnostics"}))
            .unwrap_or_else(|_| json!({"available": false, "reason": "host-route-unavailable"}));
        let region_runtime = self
            .game_operation_result(json!({"op": "region-runtime"}))
            .unwrap_or_else(|_| json!({"available": false, "reason": "host-route-unavailable"}));

        Ok((
            json!({
                "state": state,
                "overlayModules": module_names,
                "recentLogLines": recent_lines,
                "regionLoadDiagnostics": region_load_diagnostics,
                "regionRuntime": region_runtime,
                "lastCapture": null,
                "generatedAtUtc": format_utc_now()
            }),
            None,
        ))
    }

    pub(super) fn op_get_runtime_state(&self) -> Result<JsonValue, McpToolError> {
        let now = format_utc_now();
        let loader_state = self
            .runtime_snapshot
            .as_ref()
            .map(|snapshot| snapshot().map_err(McpToolError::public))
            .transpose()?;
        let Some(root) = self.game_root.as_ref() else {
            return Ok(json!({
                "result": {
                    "available": loader_state.is_some(),
                    "fresh": loader_state.is_some(),
                    "message": "gameRoot unavailable for filesystem inspection",
                    "snapshot": {"loaderState": loader_state},
                    "readAtUtc": now
                }
            }));
        };
        let simoder_dir = root.join("simoder");
        let config_raw = fs::read_to_string(simoder_dir.join("config.toon")).ok();
        let state_raw = fs::read_to_string(simoder_dir.join("state.toon")).ok();
        let region_mods_raw = fs::read_to_string(simoder_dir.join("region_mods.toon")).ok();
        let trust_raw = fs::read_to_string(simoder_dir.join("native_trust.toon")).ok();
        let mods_dir = root.join("mods");
        let mods = scan_mod_summaries(&mods_dir);
        #[cfg(windows)]
        let dev_console = Some(crate::host::win32_live::inspect_developer_console_mode());
        #[cfg(not(windows))]
        let dev_console: Option<JsonValue> = None;

        Ok(json!({
            "result": {
                "available": loader_state.is_some(),
                "fresh": loader_state.is_some(),
                "message": if loader_state.is_some() { "Loader and filesystem observations read now; component snapshots are not atomic" } else { "Runtime snapshot unavailable; snapshot contains filesystem observations only" },
                "readAtUtc": now,
                "snapshot": {
                    "gamePid": self.game_pid,
                    "gameRoot": root.display().to_string(),
                    "modsDirectory": mods_dir.display().to_string(),
                    "discoveredMods": mods,
                    "configToon": config_raw,
                    "stateToon": state_raw,
                    "regionModsToon": region_mods_raw,
                    "nativeTrustToon": trust_raw,
                    "developerConsole": dev_console,
                    "loaderState": loader_state,
                }
            }
        }))
    }

    pub(super) fn op_get_logs(&self, query: LogQuery<'_>) -> Result<JsonValue, McpToolError> {
        let bounded = if query.limit <= 0 {
            DEFAULT_LOG_TAIL_LINES as usize
        } else {
            query.limit.min(MAX_LOG_TAIL_LINES) as usize
        };

        let mut lines = Vec::new();
        if let Some(simoder_dir) = self.simoder_dir() {
            let log_path = simoder_dir.join("logs").join("sc13modloader.log");
            if let Ok(file) = File::open(&log_path) {
                let reader = BufReader::new(file);
                let mut matched = VecDeque::with_capacity(bounded);
                for line in reader.lines().map_while(Result::ok) {
                    if !query.matches(&line) {
                        continue;
                    }
                    if matched.len() == bounded {
                        matched.pop_front();
                    }
                    matched.push_back(line);
                }
                lines.extend(matched);
            }
        }

        let mut result = json!({
            "lines": lines,
            "modId": query.mod_id,
            "readAtUtc": format_utc_now()
        });
        if let Some(object) = result.as_object_mut() {
            if let Some(level) = query.level {
                object.insert("level".into(), json!(level.as_str()));
            }
            if let Some(source) = query.source {
                object.insert("source".into(), json!(source));
            }
            if let Some(contains) = query.contains {
                object.insert("contains".into(), json!(contains));
            }
        }
        Ok(json!({ "result": result }))
    }

    pub(super) fn op_get_capabilities(&self) -> JsonValue {
        let mut caps = self.fallback.get_capabilities();
        caps["result"]["gameOperationsConfigured"] = json!(self.game_operations.is_some());
        caps["result"]["gameOperations"] = eval_router_op(
            self.game_operations.as_ref(),
            json!({"op": "capabilities"}),
            ROUTER_TIMEOUT_MS,
        )
        .ok()
        .unwrap_or(JsonValue::Null);
        caps["result"]["loaderControlReady"] = json!(self.mod_control.is_some());
        caps["result"]["bridgeTelemetryTransportConfigured"] =
            json!(self.game_operations.is_some());
        caps["result"]["debugToolOverlayReady"] = json!(self.debug_tool_overlay.is_some());
        caps["result"]["gameCodeExportConfigured"] =
            json!(cfg!(windows) && self.game_pid == std::process::id() && self.game_root.is_some());
        caps["result"]["decoupledModToolsRegistered"] =
            json!(self.op_list_external_mod_tools().len());
        caps["result"]["openScpExtensions"] = if self.game_operations.is_some() {
            json!(["simoder_inspect_sldelta", "simoder_eval_ui_bridge"])
        } else {
            json!(["simoder_inspect_sldelta"])
        };
        caps
    }

    pub(super) fn op_get_service_info(&self) -> JsonValue {
        self.fallback.get_service_info()
    }

    pub(super) fn op_unlock_debug_tools(
        &self,
        category: Option<u32>,
        ui_category: Option<u32>,
    ) -> Result<JsonValue, McpToolError> {
        let overlay = self.debug_tool_overlay.as_ref().ok_or_else(|| {
            McpToolError::public(
                "Live debug-tool overlay installation is unavailable: no host v5 overlay capability is connected",
            )
        })?;
        let payload = overlay(category, ui_category).map_err(McpToolError::public)?;
        Ok(json!({ "result": payload }))
    }

    pub(super) fn op_get_bridge_telemetry(
        &self,
        channel: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        let result = eval_router_op(
            self.game_operations.as_ref(),
            json!({ "op": "bridge-telemetry", "channel": channel }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": result }))
    }

    pub(super) fn op_inspect_sldelta(&self, payload_hex: &str) -> Result<JsonValue, McpToolError> {
        self.fallback.inspect_sldelta(payload_hex)
    }

    pub(super) fn op_eval_ui_bridge(
        &self,
        method: &str,
        verb: &str,
    ) -> Result<JsonValue, McpToolError> {
        if method != "RequestGameData" {
            return Err(McpToolError::public(
                "Use named game operations for actions. Only RequestGameData is accepted.",
            ));
        }
        let _guard = self.lock_session()?;
        let res = eval_router_op(
            self.game_operations.as_ref(),
            json!({
                "op": "eval-ui-bridge",
                "method": method,
                "verb": verb
            }),
            ROUTER_TIMEOUT_MS,
        )?;
        Ok(json!({ "result": res }))
    }

    pub(super) fn op_list_external_mod_tools(&self) -> Vec<ExternalModTool> {
        let mut tools = self
            .external_tools
            .as_ref()
            .map(|b| (b.list_tools)())
            .unwrap_or_default();
        tools.extend(self.fallback.list_external_mod_tools());
        tools
    }

    pub(super) fn op_get_region_runtime(
        &self,
        sample_x: Option<f64>,
        sample_y: Option<f64>,
    ) -> Result<JsonValue, McpToolError> {
        if sample_x.is_some() != sample_y.is_some() {
            return Err(McpToolError::public(
                "sampleX and sampleY must be supplied together",
            ));
        }
        if sample_x.is_some_and(|value| !value.is_finite())
            || sample_y.is_some_and(|value| !value.is_finite())
        {
            return Err(McpToolError::public(
                "sampleX and sampleY must be finite numbers",
            ));
        }
        let mut packet = json!({"op": "region-runtime"});
        if let (Some(x), Some(y)) = (sample_x, sample_y) {
            packet["sampleX"] = json!(x);
            packet["sampleY"] = json!(y);
        }
        self.game_operation_result(packet)
    }

    pub(super) fn op_validate_region_mod(&self, mod_id: &str) -> Result<JsonValue, McpToolError> {
        if mod_id.trim().is_empty() {
            return Err(McpToolError::public("modId is required"));
        }
        self.game_operation_result(json!({"op": "region-validate", "modId": mod_id}))
    }

    pub(super) fn op_get_region_metadata(
        &self,
        template: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.game_operation_result(json!({"op": "region-metadata", "template": template}))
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
        self.game_operation_result(json!({
            "op": "region-upgrade",
            "action": action,
            "phase": phase,
            "saveRegionId": save_region_id,
            "modId": mod_id,
            "regionName": region_name,
            "applyDepositMasks": apply_deposit_masks,
            "confirmFullReset": confirm_full_reset,
            "reason": reason,
        }))
    }
}
