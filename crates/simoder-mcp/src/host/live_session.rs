#![forbid(unsafe_code)]

//! Live `EAWebKit` ES5 router client (`session_router.js`), bounded postcondition polling,
//! and unit/zone diff utilities backing [`super::LiveHostBackend`].

use std::collections::BTreeSet;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as JsonValue, json};

use super::UiJsEvalFn;
use crate::types::{LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest, StartupStage};

/// Verified strict-ES5 router script executed inside SimCity's active `EAWebKit` view.
pub(super) const SESSION_ROUTER_JS: &str = include_str!("session_router.js");

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const DEFAULT_ROUTER_TIMEOUT_MS: u32 = 8_000;

/// @summary Resolve a unique claimed Sandbox city from the game's actual region and latest-box data.
/// @return Canonical region, city and city UID, or an error before any game mutation.
pub(super) fn resolve_session_target(
    regions: &JsonValue,
    latest: Option<&JsonValue>,
    mode: LaunchMode,
    region_name: Option<&str>,
    city_name: Option<&str>,
) -> Result<JsonValue, McpToolError> {
    let entries = regions.get("regions").and_then(JsonValue::as_array)
        .ok_or_else(|| McpToolError::public("Region list is incomplete"))?;
    let latest_id = match mode {
        LaunchMode::Continue => Some(canonical_id(latest.and_then(|v| v.get("id")))?),
        LaunchMode::Play => {
            if region_name.is_none_or(str::is_empty) || city_name.is_none_or(str::is_empty) {
                return Err(McpToolError::public("Play requires exact nonempty region and city names"));
            }
            None
        }
    };
    let mut matches = Vec::new();
    for region in entries {
        if matches!(mode, LaunchMode::Play) && region.get("name").and_then(JsonValue::as_str) != region_name { continue; }
        let boxes = region.get("boxes").and_then(JsonValue::as_array)
            .ok_or_else(|| McpToolError::public("Region city listing is incomplete"))?;
        for city in boxes {
            let selected = match mode {
                LaunchMode::Play => city.get("name").and_then(JsonValue::as_str) == city_name,
                LaunchMode::Continue => canonical_id(city.get("id")).ok().as_deref() == latest_id.as_deref(),
            };
            if selected { matches.push((region, city)); }
        }
    }
    if matches.len() != 1 { return Err(McpToolError::public("Requested city was not uniquely identified")); }
    let (region, city) = matches[0];
    if !matches!(region.get("sandbox"), Some(JsonValue::Bool(true))) && region.get("sandbox").and_then(JsonValue::as_str) != Some("true") {
        return Err(McpToolError::public("Requested region is not confirmed Sandbox"));
    }
    if !matches!(city.get("isClaimed"), Some(JsonValue::Bool(true))) && city.get("isClaimed").and_then(JsonValue::as_str) != Some("true") {
        return Err(McpToolError::public("Requested city is not confirmed claimed"));
    }
    let city_uid = canonical_id(city.get("uid"))?;
    if matches!(mode, LaunchMode::Continue) && canonical_id(latest.and_then(|v| v.get("uid")))? != city_uid {
        return Err(McpToolError::public("Latest city UID does not match the region listing"));
    }
    Ok(json!({"regionId": canonical_id(region.get("id"))?, "cityId": canonical_id(city.get("id"))?, "cityUid": city_uid}))
}

/// @summary Accept positive canonical 32-bit identifiers from game JSON strings or numbers.
fn canonical_id(value: Option<&JsonValue>) -> Result<String, McpToolError> {
    let text = match value {
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Number(n)) => n.to_string(),
        _ => return Err(McpToolError::public("Missing native identity")),
    };
    if text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) || text.parse::<u32>().ok().filter(|n| *n > 0).is_none() {
        return Err(McpToolError::public("Invalid native identity"));
    }
    Ok(text)
}

/// Execute one JSON packet operation against [`SESSION_ROUTER_JS`] through `js_bridge`.
pub(super) fn eval_router_op(
    js_bridge: Option<&UiJsEvalFn>,
    packet: JsonValue,
    timeout_ms: u32,
) -> Result<JsonValue, McpToolError> {
    let bridge = js_bridge.ok_or_else(|| {
        McpToolError::public("EAWebKit semantic bridge is unavailable in this host session")
    })?;
    let packet_json = serde_json::to_string(&packet)
        .map_err(|e| McpToolError::public(format!("failed serializing router packet: {e}")))?;
    let raw_reply =
        (bridge)(SESSION_ROUTER_JS, &packet_json, timeout_ms).map_err(McpToolError::public)?;
    let parsed: JsonValue = serde_json::from_str(&raw_reply).map_err(|e| {
        McpToolError::public(format!(
            "EAWebKit session router returned malformed JSON ({e})"
        ))
    })?;
    if parsed.get("ok").and_then(JsonValue::as_bool) != Some(true) {
        return Err(McpToolError::public(format!(
            "Native game operation failed: {raw_reply}"
        )));
    }
    Ok(parsed.get("result").cloned().unwrap_or(JsonValue::Null))
}

/// Map native `observe` phase strings onto typed [`StartupStage`] camelCase names.
pub(super) fn map_native_phase_to_stage(obs: &JsonValue) -> Option<StartupStage> {
    match obs.get("phase").and_then(JsonValue::as_str) {
        Some("updater") => Some(StartupStage::LauncherPlay),
        Some("intro") => Some(StartupStage::Intro),
        Some("main_menu") => Some(StartupStage::MainMenu),
        Some("loading") => Some(StartupStage::CityLoading),
        Some("city") => Some(StartupStage::InCity),
        _ => None,
    }
}

/// Execute a typed [`NativeSessionRequest`] against live `SimCity.exe` with postcondition polling.
pub(super) fn execute_native_session(
    js_bridge: Option<&UiJsEvalFn>,
    game_pid: u32,
    request: NativeSessionRequest,
    observed_at_utc: &dyn Fn() -> String,
) -> Result<JsonValue, McpToolError> {
    let timeout_secs = u64::try_from(request.timeout_seconds.max(1)).unwrap_or(60);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);

    if request.operation != NativeSessionOperation::Observe {
        let _ = eval_router_op(
            js_bridge,
            json!({ "op": "observe" }),
            DEFAULT_ROUTER_TIMEOUT_MS,
        )?;
    }

    if request.operation == NativeSessionOperation::LoadCity {
        await_frontend_ready(js_bridge, deadline)?;
    }

    let op_name = match request.operation {
        NativeSessionOperation::SkipIntro => "skip-intro",
        NativeSessionOperation::Observe => "observe",
        NativeSessionOperation::EnterMenu => "enter-menu",
        NativeSessionOperation::RegionTemplates => "region-templates",
        NativeSessionOperation::Regions => "regions",
        NativeSessionOperation::RegionDetails => "region-details",
        NativeSessionOperation::CreateSandboxRegion => "create-sandbox-region",
        NativeSessionOperation::ClaimCity => "claim-city",
        NativeSessionOperation::LoadCity => "load-city",
        NativeSessionOperation::InspectWorldUnits => "world-units",
        NativeSessionOperation::InspectWorldUnit => "world-unit",
    };

    let packet = json!({
        "op": op_name,
        "regionId": request.region_id,
        "cityId": request.city_id,
        "templateId": request.template_id,
        "regionName": request.name,
        "cityName": request.name,
        "argument": request.argument,
    });
    let initial_result = eval_router_op(js_bridge, packet, DEFAULT_ROUTER_TIMEOUT_MS)?;

    if !matches!(
        request.operation,
        NativeSessionOperation::EnterMenu | NativeSessionOperation::LoadCity
    ) {
        return Ok(json!({
            "result": {
                "processId": game_pid,
                "observedAtUtc": observed_at_utc(),
                "result": initial_result
            }
        }));
    }

    while Instant::now() < deadline {
        let Ok(observation) = eval_router_op(
            js_bridge,
            json!({ "op": "observe" }),
            DEFAULT_ROUTER_TIMEOUT_MS,
        ) else {
            thread::sleep(POLL_INTERVAL);
            continue;
        };
        let phase = observation
            .get("phase")
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        if phase == "intro" {
            let _ = eval_router_op(
                js_bridge,
                json!({ "op": "skip-intro" }),
                DEFAULT_ROUTER_TIMEOUT_MS,
            );
            thread::sleep(POLL_INTERVAL);
            continue;
        }
        let completed = match request.operation {
            NativeSessionOperation::EnterMenu => matches!(phase, "main_menu" | "city"),
            NativeSessionOperation::LoadCity => is_loaded_city(&observation, &initial_result),
            _ => false,
        };
        if completed {
            return Ok(json!({
                "result": {
                    "completed": true,
                    "processId": game_pid,
                    "observedAtUtc": observed_at_utc(),
                    "result": observation
                }
            }));
        }
        thread::sleep(POLL_INTERVAL);
    }

    Err(McpToolError::public(
        "Native command was accepted but its requested menu/city postcondition was not observed before timeout. Inspect the current session before retrying.",
    ))
}

fn await_frontend_ready(
    js_bridge: Option<&UiJsEvalFn>,
    deadline: Instant,
) -> Result<(), McpToolError> {
    while Instant::now() < deadline {
        let Ok(state) = eval_router_op(
            js_bridge,
            json!({ "op": "observe" }),
            DEFAULT_ROUTER_TIMEOUT_MS,
        ) else {
            thread::sleep(POLL_INTERVAL);
            continue;
        };
        match state.get("phase").and_then(JsonValue::as_str) {
            Some("main_menu" | "city") => return Ok(()),
            Some("updater") => {
                return Err(McpToolError::public(
                    "Enter the game before requesting a city load.",
                ));
            }
            Some("intro") => {
                let _ = eval_router_op(
                    js_bridge,
                    json!({ "op": "skip-intro" }),
                    DEFAULT_ROUTER_TIMEOUT_MS,
                );
            }
            _ => {}
        }
        thread::sleep(POLL_INTERVAL);
    }
    Err(McpToolError::public(
        "Intro/preload did not complete; no city load command was published.",
    ))
}

fn is_loaded_city(observation: &JsonValue, expected: &JsonValue) -> bool {
    observation
        .get("loadingFinalized")
        .and_then(JsonValue::as_bool)
        == Some(true)
        && observation.get("cityId") == expected.get("cityId")
        && observation.get("cityUid") == expected.get("cityUid")
        && observation.get("regionId") == expected.get("regionId")
}

/// @summary Validate and extract a complete unit snapshot rather than treating missing data as empty.
/// @param snapshot Router response for the active city.
/// @return Unique canonical references or an error if the snapshot is incomplete or malformed.
pub(super) fn extract_unit_ref_set(snapshot: &JsonValue) -> Result<BTreeSet<String>, McpToolError> {
    let array = snapshot.get("unitRefs").and_then(JsonValue::as_array)
        .ok_or_else(|| McpToolError::public("unit snapshot has no reference array"))?;
    if array.len() > 100_000 || snapshot.get("total").and_then(JsonValue::as_u64) != Some(array.len() as u64) {
        return Err(McpToolError::public("unit snapshot is incomplete or exceeds its limit"));
    }
    let mut refs = BTreeSet::new();
    for value in array {
        let text = value.as_str().ok_or_else(|| McpToolError::public("unit snapshot contains a non-string reference"))?;
        let Some((slot, stamp)) = text.split_once(',') else { return Err(McpToolError::public("unit snapshot contains an invalid reference")); };
        let valid = slot.parse::<i32>().ok().filter(|v| *v >= 0).is_some_and(|v| v.to_string() == slot)
            && stamp.parse::<u32>().ok().is_some_and(|v| v.to_string() == stamp);
        if !valid || !refs.insert(text.to_string()) {
            return Err(McpToolError::public("unit snapshot contains invalid or duplicate references"));
        }
    }
    Ok(refs)
}

/// @summary Ensure two snapshots describe the same finalized city before comparing their contents.
pub(super) fn same_city_snapshot(before: &JsonValue, after: &JsonValue) -> bool {
    ["regionId", "cityId", "cityUid"].iter().all(|key| {
        before.get(*key).and_then(JsonValue::as_str).is_some_and(|value| {
            !value.is_empty() && value != "0" && after.get(*key).and_then(JsonValue::as_str) == Some(value)
        })
    })
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    /// @summary Resolve exact targets and reject stale, duplicate or unsafe city identities.
    #[test]
    fn resolves_unique_claimed_sandbox_city() {
        let regions = json!({"regions":[{"id":6,"name":"Test","sandbox":true,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":"true"}]}]});
        let latest = json!({"id":34,"uid":1026});
        let expected = json!({"regionId":"6","cityId":"34","cityUid":"1026"});
        assert_eq!(resolve_session_target(&regions, Some(&latest), LaunchMode::Continue, None, None).unwrap(), expected);
        assert_eq!(resolve_session_target(&regions, None, LaunchMode::Play, Some("Test"), Some("City")).unwrap(), expected);
        assert!(resolve_session_target(&regions, Some(&json!({"id":34,"uid":999})), LaunchMode::Continue, None, None).is_err());
        let duplicates = json!({"regions":[regions["regions"][0].clone(),regions["regions"][0].clone()]});
        assert!(resolve_session_target(&duplicates, None, LaunchMode::Play, Some("Test"), Some("City")).is_err());
        let unsafe_region = json!({"regions":[{"id":6,"name":"Test","sandbox":false,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]});
        assert!(resolve_session_target(&unsafe_region, None, LaunchMode::Play, Some("Test"), Some("City")).is_err());
        assert!(canonical_id(Some(&json!("+1"))).is_err());
        assert!(canonical_id(Some(&json!("01"))).is_err());
    }

    /// @summary Reject malformed, partial and duplicate snapshots and detect a changed city.
    #[test]
    fn validates_unit_snapshot_and_city_identity() {
        let valid = json!({"regionId":"3", "cityId":"4", "cityUid":"5", "total":2, "unitRefs":["1,2", "3,4"]});
        assert_eq!(extract_unit_ref_set(&valid).unwrap().len(), 2);
        assert!(extract_unit_ref_set(&json!({"total":0})).is_err());
        assert!(extract_unit_ref_set(&json!({"total":2,"unitRefs":["1,2"]})).is_err());
        assert!(extract_unit_ref_set(&json!({"total":2,"unitRefs":["1,2","1,2"]})).is_err());
        assert!(extract_unit_ref_set(&json!({"total":1,"unitRefs":["01,2"]})).is_err());
        assert!(same_city_snapshot(&valid, &valid));
        assert!(!same_city_snapshot(&valid, &json!({"regionId":"3", "cityId":"4", "cityUid":"6"})));
    }
}
