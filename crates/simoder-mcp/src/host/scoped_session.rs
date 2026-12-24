#![forbid(unsafe_code)]

//! Owner-bound session commands and postcondition polling for the live MCP backend.

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as JsonValue, json};

use super::live::{LiveHostBackend, ROUTER_TIMEOUT_MS};
use super::live_session::{eval_router_op, is_loaded_city, load_aborted, parse_operation_reply};
use super::live_util::format_utc_now;
use crate::auth::ExecutionPermit;
use crate::types::{McpToolError, NativeSessionOperation, NativeSessionRequest};

const POLL_INTERVAL: Duration = Duration::from_millis(200);

impl LiveHostBackend {
    /// Submit or inspect a host-owned operation using the authenticated request's permit.
    pub(super) fn scoped_operation(
        &self,
        permit: &ExecutionPermit<'_>,
        request: JsonValue,
        timeout_ms: u32,
    ) -> Result<JsonValue, McpToolError> {
        if let Some(reason) = self.contract_refusal() {
            return Err(McpToolError::public(reason));
        }
        let callback = self.authorized_operations.as_ref().ok_or_else(|| {
            McpToolError::public(
                "This Simoder host lacks owner-bound game operations (semantic table v7)",
            )
        })?;
        let packet = super::live_util::without_absent_members(request);
        let result = parse_operation_reply(&callback(permit, &packet.to_string(), timeout_ms)?)?;
        if result
            .get("operationId")
            .and_then(JsonValue::as_str)
            .is_none()
            || result
                .get("dispatchState")
                .and_then(JsonValue::as_str)
                .is_none()
        {
            return Err(McpToolError::public("Invalid host game-operation receipt"));
        }
        Ok(result)
    }

    /// Submit an authorized action within the remaining owning-thread dispatch budget.
    pub(super) fn submit_scoped_operation(
        &self,
        permit: &ExecutionPermit<'_>,
        packet: JsonValue,
        deadline: Instant,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self
            .lock_session_for(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| {
                if Instant::now() >= deadline {
                    McpToolError::public("Game operation expired before dispatch")
                } else {
                    error
                }
            })?;
        let dispatch_timeout = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u128::from(ROUTER_TIMEOUT_MS)) as u32;
        if dispatch_timeout == 0 {
            return Err(McpToolError::public(
                "Game operation expired before dispatch",
            ));
        }
        self.scoped_operation(permit, packet, dispatch_timeout)
    }

    /// Verify the state reached by a front-end action and retain its dispatch receipt.
    pub(super) fn scoped_session_transition(
        &self,
        request: NativeSessionRequest,
        permit: &ExecutionPermit<'_>,
    ) -> Result<JsonValue, McpToolError> {
        let operation = match request.operation {
            NativeSessionOperation::EnterMenu => "enter-menu",
            NativeSessionOperation::SkipIntro => "ui-action",
            NativeSessionOperation::LoadCity => "load-city",
            NativeSessionOperation::SaveCity => "save-city",
            NativeSessionOperation::ReturnToMenu => "return-to-menu",
            NativeSessionOperation::CreateSandboxRegion => "create-sandbox-region",
            NativeSessionOperation::ClaimCity => "claim-city",
            _ => {
                return Err(McpToolError::public(
                    "Unsupported scoped session transition",
                ));
            }
        };
        let packet = match request.operation {
            NativeSessionOperation::LoadCity => {
                let city_uid = request
                    .argument
                    .as_deref()
                    .map(|value| {
                        value
                            .parse::<u32>()
                            .ok()
                            .filter(|uid| *uid != 0)
                            .ok_or_else(|| McpToolError::public("Invalid city UID"))
                    })
                    .transpose()?;
                json!({"op":operation, "regionId":request.region_id,
                    "cityId":request.city_id, "cityUid":city_uid,
                    "consentId":request.consent_id})
            }
            NativeSessionOperation::CreateSandboxRegion => {
                let template_id = request
                    .template_id
                    .filter(|id| *id != 0)
                    .ok_or_else(|| McpToolError::public("Invalid region template ID"))?;
                let name = request
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| McpToolError::public("Region name is required"))?;
                json!({"op":operation, "templateId":template_id, "regionName":name})
            }
            NativeSessionOperation::ClaimCity => {
                let region_id = request
                    .region_id
                    .filter(|id| *id != 0)
                    .ok_or_else(|| McpToolError::public("Invalid region ID"))?;
                let city_id = request
                    .city_id
                    .filter(|id| *id != 0)
                    .ok_or_else(|| McpToolError::public("Invalid city ID"))?;
                let name = request
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| McpToolError::public("City name is required"))?;
                json!({"op":operation, "regionId":region_id, "cityId":city_id, "cityName":name})
            }
            NativeSessionOperation::SkipIntro => {
                json!({"op":"ui-action", "action":"intro.skip", "enabled":true})
            }
            _ => json!({"op":operation}),
        };
        let max_timeout = crate::config::max_wait_timeout_secs().min(i64::from(i32::MAX)) as i32;
        let timeout_seconds = request.timeout_seconds.clamp(1, max_timeout) as u32;
        let deadline = Instant::now() + Duration::from_secs(u64::from(timeout_seconds));
        let mut receipt = match self.submit_scoped_operation(permit, packet, deadline) {
            Ok(receipt) => receipt,
            Err(error) => {
                if let Some(pending) = pending_consent_from_error(&error) {
                    // The host held the load behind an in-game consent prompt: return the
                    // 15-field `pendingConsent` receipt and let the client retry `load-city` with
                    // its `consentId` (never auto-retry the mutation inside this call).
                    return Ok(json!({
                        "result": {
                            "pendingConsent": pending,
                            "processId": self.game_pid,
                            "observedAtUtc": format_utc_now(),
                        }
                    }));
                }
                return Err(error);
            }
        };
        match receipt["dispatchState"].as_str() {
            Some("returned") => {
                if matches!(request.operation, NativeSessionOperation::SkipIntro) {
                    receipt["completed"] = json!(
                        receipt["result"]["applied"] == true
                            && receipt["result"]["introPlaying"] == false
                    );
                } else if operation == "save-city" {
                    receipt["completed"] = json!(receipt["result"]["saved"] == true);
                } else if operation == "return-to-menu" && receipt["result"]["queued"] != true {
                    receipt["completed"] = match receipt["result"]["exitDispatchState"].as_str() {
                        Some("cancelled" | "rejected") => json!(false),
                        _ => JsonValue::Null,
                    };
                } else if operation == "create-sandbox-region" {
                    receipt["completed"] = json!(
                        receipt["result"]["sandbox"] == true
                            && receipt["result"]["regionId"]
                                .as_str()
                                .is_some_and(|s| !s.is_empty())
                    );
                } else if operation == "claim-city" {
                    receipt["completed"] = json!(receipt["result"]["claimed"] == true);
                } else {
                    let city = (operation == "load-city").then(|| receipt["result"].clone());
                    self.observe_postcondition(permit, deadline, &mut receipt, city.as_ref());
                }
            }
            Some("cancelled" | "rejected") => receipt["completed"] = json!(false),
            _ => receipt["completed"] = JsonValue::Null,
        }
        receipt["processId"] = json!(self.game_pid);
        receipt["observedAtUtc"] = json!(format_utc_now());
        Ok(json!({"result":receipt}))
    }

    /// Wait for the menu or the exact loaded city, keeping a recoverable receipt on timeout.
    fn observe_postcondition(
        &self,
        permit: &ExecutionPermit<'_>,
        deadline: Instant,
        receipt: &mut JsonValue,
        city: Option<&JsonValue>,
    ) {
        receipt["completed"] = JsonValue::Null;
        let mut saw_loading = false;
        while permit.is_current() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let timeout_ms = u32::try_from(remaining.as_millis().clamp(1, 1_000)).unwrap_or(1_000);
            if let Ok(state) = eval_router_op(
                self.game_operations.as_ref(),
                json!({"op":"observe"}),
                timeout_ms,
            ) {
                let phase = state["phase"].as_str().unwrap_or("");
                if city.map_or(phase == "main_menu", |target| {
                    is_loaded_city(&state, target)
                }) {
                    receipt["completed"] = json!(true);
                    receipt["observation"] = state;
                    return;
                }
                if city.is_some() && load_aborted(phase, saw_loading) {
                    receipt["completed"] = json!(false);
                    receipt["reason"] = json!(
                        "The game returned to the main menu before finalizing the requested city"
                    );
                    receipt["observation"] = state;
                    return;
                }
                if city.is_none() && phase == "intro" {
                    receipt["observation"] = state;
                    return;
                }
                saw_loading |= phase == "loading";
            }
            thread::sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        }
    }
}

/// Recognize the host's pending-consent reply (`SdResult::Denied` carrying the 15-field
/// `PendingConsent` JSON in the reply buffer) and return the receipt unchanged.
///
/// A plain denial reason is not JSON and stays an ordinary public tool error. The receipt is only
/// accepted when it has a `consentId`, a known `state` and the exact city/action fields the host
/// emits, so arbitrary JSON in an error message cannot masquerade as a prompt.
pub(super) fn pending_consent_from_error(error: &McpToolError) -> Option<JsonValue> {
    let McpToolError::PublicMcp(text) = error else {
        return None;
    };
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: JsonValue = serde_json::from_str(trimmed).ok()?;
    let object = value.as_object()?;
    let state = object.get("state").and_then(JsonValue::as_str)?;
    if !matches!(
        state,
        "pending" | "allowed" | "denied" | "timeout" | "revoked" | "consumed"
    ) {
        return None;
    }
    let consent_id = object.get("consentId").and_then(JsonValue::as_str)?;
    if consent_id.is_empty() {
        return None;
    }
    let action = object.get("action").and_then(JsonValue::as_str)?;
    if !matches!(action, "load" | "save" | "exit") {
        return None;
    }
    for key in [
        "regionId",
        "cityId",
        "cityUid",
        "deadlineUnix",
        "remainingMs",
    ] {
        object.get(key)?;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending_receipt() -> JsonValue {
        json!({
            "consentId": "c1",
            "state": "pending",
            "action": "load",
            "regionId": 6,
            "cityId": 35,
            "cityUid": 1027,
            "regionName": "Riverbend",
            "cityName": "East Shore",
            "requester": "MCP / DevTools",
            "reason": "outside configured scope",
            "scope": "none",
            "deadlineUnix": 1765800120_u64,
            "remainingMs": 120000,
            "decisionReason": null,
            "revokedReason": null
        })
    }

    /// A `Denied` reply carrying the host's `pendingConsent` JSON is recognized and preserved.
    #[test]
    fn pending_consent_json_is_recognized_in_a_denied_error() {
        let receipt = pending_receipt();
        let error = McpToolError::public(receipt.to_string());
        let parsed = pending_consent_from_error(&error).expect("pending receipt");
        assert_eq!(parsed, receipt);
        assert_eq!(parsed["consentId"], "c1");
        assert_eq!(parsed["state"], "pending");
    }

    /// Plain denial text and malformed/partial JSON stay ordinary tool errors; no auto-retry.
    #[test]
    fn plain_denials_and_bad_json_are_not_pending_consent() {
        for text in [
            "MCP consent was denied for this city",
            "MCP consent timed out for this city",
            "MCP consent was revoked for this city",
            "MCP consent was already consumed",
            "{\"state\":\"pending\"}",
            "{\"consentId\":\"c1\",\"state\":\"unknown\",\"action\":\"load\",\"regionId\":6,\"cityId\":35,\"cityUid\":1027,\"deadlineUnix\":1,\"remainingMs\":1}",
            "{\"consentId\":\"\",\"state\":\"pending\",\"action\":\"load\",\"regionId\":6,\"cityId\":35,\"cityUid\":1027,\"deadlineUnix\":1,\"remainingMs\":1}",
            "not json",
        ] {
            assert!(
                pending_consent_from_error(&McpToolError::public(text)).is_none(),
                "{text:?} must not be treated as a pending receipt"
            );
        }
        assert!(pending_consent_from_error(&McpToolError::NoFrame).is_none());
        assert!(
            pending_consent_from_error(&McpToolError::GameOperationIndeterminate("c1".into()))
                .is_none()
        );
    }
}
