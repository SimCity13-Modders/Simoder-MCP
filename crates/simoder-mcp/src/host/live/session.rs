//! session operations for `LiveHostBackend` (split from the host dispatch monolith).

use super::*;

impl LiveHostBackend {
    pub(super) fn op_game_operation_routes(&self) -> Option<Vec<String>> {
        let capabilities = eval_router_op(
            self.game_operations.as_ref(),
            json!({"op":"capabilities"}),
            ROUTER_TIMEOUT_MS,
        )
        .ok();
        let contract = capabilities
            .as_ref()
            .and_then(|value| value.get("contractVersion")?.as_u64());
        let _ = self.host_contract.set(contract);
        let routes = |name| {
            capabilities
                .as_ref()
                .and_then(|value| value.get(name)?.as_array())
                .into_iter()
                .flatten()
                .filter_map(JsonValue::as_str)
        };
        let mut available: Vec<String> = routes("routes").map(str::to_owned).collect();
        // Owner-bound tools are only published for a host whose negotiated contract this client
        // understands. Their concrete refusal reason is exposed by `simoder_get_capabilities`.
        if self.contract_refusal().is_none() {
            available.extend(routes("authorizedRoutes").map(str::to_owned));
        }
        // The per-operation readiness catalogue is authoritative when a host sends it: a
        // `ready: true` entry publishes its operation (including owner-bound interaction
        // operations once a native seam is installed) and a `ready: false` entry withdraws it with
        // the host's concrete reason even if a route list named it. Older hosts without an
        // `operations` catalogue keep the route-list behaviour.
        if let Some(operations) = capabilities
            .as_ref()
            .and_then(|value| value.get("operations")?.as_array())
        {
            let contract_ready = self.contract_refusal().is_none();
            for entry in operations {
                let Some(name) = entry.get("operation").and_then(JsonValue::as_str) else {
                    continue;
                };
                let ready = entry
                    .get("ready")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                if ready {
                    if contract_ready && !available.iter().any(|route| route == name) {
                        available.push(name.to_owned());
                    }
                } else {
                    available.retain(|route| route != name);
                }
            }
        }
        Some(available)
    }

    pub(super) fn op_native_session(
        &self,
        request: NativeSessionRequest,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        execute_native_session(
            self.game_operations.as_ref(),
            self.game_pid,
            request,
            &format_utc_now,
        )
    }

    pub(super) fn op_native_session_authorized(
        &self,
        request: NativeSessionRequest,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        if matches!(
            request.operation,
            NativeSessionOperation::EnterMenu
                | NativeSessionOperation::SkipIntro
                | NativeSessionOperation::LoadCity
                | NativeSessionOperation::SaveCity
                | NativeSessionOperation::ReturnToMenu
                | NativeSessionOperation::CreateSandboxRegion
                | NativeSessionOperation::ClaimCity
        ) {
            return self.scoped_session_transition(request, permit);
        }
        self.op_native_session(request)
    }

    pub(super) fn op_game_operation_status(
        &self,
        operation_id: &str,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.scoped_operation(
            permit,
            json!({"op":"operation-status", "operationId":operation_id}),
            ROUTER_TIMEOUT_MS,
        )
        .map(|result| json!({"result":result}))
    }

    pub(super) fn op_log_event(&self, level: &str, source: &str, message: &str) {
        if let Some(cb) = &self.host_log {
            cb(level, source, message);
        }
    }

    pub(super) fn op_set_mod_enabled(
        &self,
        mod_id: &str,
        enabled: bool,
    ) -> Result<JsonValue, McpToolError> {
        let control = self.mod_control.as_ref().ok_or_else(|| {
            McpToolError::public(
                "Live mod control is unavailable: no host mod-control capability is connected",
            )
        })?;
        control(mod_id, enabled).map_err(McpToolError::public)?;
        Ok(
            json!({ "result": { "modId": mod_id, "enabled": enabled, "scope": "global", "note": "Region overrides and asynchronous script initialization can change the effective runtime state." } }),
        )
    }

    pub(super) fn op_close_game(&self) -> Result<JsonValue, McpToolError> {
        Err(McpToolError::public(
            "Closing the game requires owner-bound game authorization",
        ))
    }

    pub(super) fn op_close_game_authorized(
        &self,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        let deadline = Instant::now() + Duration::from_millis(u64::from(ROUTER_TIMEOUT_MS));
        self.submit_scoped_operation(permit, json!({"op":"close-game"}), deadline)
            .map(|receipt| json!({"result":receipt}))
    }

    pub(super) fn op_start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        self.resolve_and_start_session(mode, region_name, city_name, None)
    }

    pub(super) fn op_start_session_authorized(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        self.resolve_and_start_session(mode, region_name, city_name, Some(permit))
    }

    pub(super) fn op_get_startup_state(&self) -> Result<JsonValue, McpToolError> {
        #[cfg(windows)]
        let windows = crate::host::win32_live::list_process_windows(self.game_pid);
        #[cfg(not(windows))]
        let windows: Vec<()> = Vec::new();

        #[cfg(windows)]
        let projected_windows: Vec<JsonValue> = windows
            .iter()
            .map(|w| {
                json!({
                    "handle": w.handle,
                    "processId": w.process_id,
                    "title": w.title,
                    "width": w.width,
                    "height": w.height,
                    "isForeground": w.is_foreground
                })
            })
            .collect();
        #[cfg(not(windows))]
        let projected_windows: Vec<JsonValue> = Vec::new();

        let native_obs = self.game_operations.as_ref().and_then(|_| {
            eval_router_op(
                self.game_operations.as_ref(),
                json!({"op": "observe"}),
                2_000,
            )
            .ok()
        });

        let observed_stage = native_obs
            .as_ref()
            .and_then(crate::host::startup_state::map_native_phase_to_stage);
        let stage_enum = observed_stage.unwrap_or(StartupStage::GameStarting);
        let age = self.stage_tracker.lock().observe(stage_enum);
        let stage_val = serde_json::to_value(age.stage).unwrap_or_else(|_| json!("gameStarting"));
        let details = crate::host::startup_state::extract_startup_details(native_obs.as_ref(), age);
        let allowed_tools = crate::host::startup_state::allowed_tools_for_stage(observed_stage);

        Ok(json!({
            "sessionId": format!("live-pid-{}", self.game_pid),
            "target": {
                "mode": "observe",
                "gamePid": self.game_pid,
                "gameRoot": self.game_root.as_ref().map(|p| p.display().to_string()),
            },
            "stage": stage_val,
            "source": if observed_stage.is_some() { "nativeObservation" } else { "processObservation" },
            "confidence": if observed_stage.is_some() { 1.0 } else { 0.3 },
            "humanAction": null,
            "nativeObservation": native_obs,
            "details": details,
            "allowedTools": allowed_tools,
            "updatedAtUtc": format_utc_now(),
            "processes": [{ "pid": self.game_pid, "name": "SimCity.exe" }],
            "windows": projected_windows,
            "timeline": []
        }))
    }
}

impl LiveHostBackend {
    /// Resolve Continue or Play before handing the exact city to the scoped host.
    fn resolve_and_start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
        permit: Option<&ExecutionPermit<'_>>,
    ) -> Result<JsonValue, McpToolError> {
        let guard = self.lock_session()?;
        let regions = eval_router_op(
            self.game_operations.as_ref(),
            json!({"op":"regions"}),
            ROUTER_TIMEOUT_MS,
        )?;
        let latest = if matches!(mode, LaunchMode::Continue) {
            let result = eval_router_op(
                self.game_operations.as_ref(),
                json!({"op":"eval-ui-bridge", "method":"RequestGameData", "verb":"LatestBox"}),
                ROUTER_TIMEOUT_MS,
            )?;
            Some(
                result
                    .get("response")
                    .cloned()
                    .ok_or_else(|| McpToolError::public("Latest city response is incomplete"))?,
            )
        } else {
            None
        };
        let target =
            resolve_session_target(&regions, latest.as_ref(), mode, region_name, city_name)?;
        let observed = eval_router_op(
            self.game_operations.as_ref(),
            json!({"op":"observe"}),
            ROUTER_TIMEOUT_MS,
        )?;
        if is_loaded_city(&observed, &target) {
            return Ok(
                json!({"result":{"completed":true,"alreadyActive":true,"target":target,"observation":observed}}),
            );
        }
        if observed.get("phase").and_then(JsonValue::as_str) != Some("main_menu")
            || observed.get("offlineMode").and_then(JsonValue::as_bool) != Some(true)
        {
            let current_stage = crate::host::startup_state::map_native_phase_to_stage(&observed);
            return Err(crate::host::startup_state::start_session_precondition(
                current_stage,
            ));
        }
        let parse_target = |field: &str| -> Result<u32, McpToolError> {
            target
                .get(field)
                .and_then(JsonValue::as_str)
                .and_then(|value| value.parse::<u32>().ok())
                .ok_or_else(|| McpToolError::public("Resolved city identity is invalid"))
        };
        let request = NativeSessionRequest {
            consent_id: None,
            operation: NativeSessionOperation::LoadCity,
            region_id: Some(parse_target("regionId")?),
            city_id: Some(parse_target("cityId")?),
            template_id: None,
            name: None,
            argument: Some(parse_target("cityUid")?.to_string()),
            timeout_seconds: 90,
        };
        if let Some(permit) = permit {
            drop(guard);
            self.scoped_session_transition(request, permit)
        } else {
            execute_native_session(
                self.game_operations.as_ref(),
                self.game_pid,
                request,
                &format_utc_now,
            )
        }
    }
}
