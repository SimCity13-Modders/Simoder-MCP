#![forbid(unsafe_code)]

//! Live `EAWebKit` ES5 router client (`session_router.js`), bounded postcondition polling,
//! and unit/zone diff utilities backing [`super::LiveHostBackend`].

use std::collections::BTreeSet;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as JsonValue, json};

use super::UiJsEvalFn;
use crate::types::{LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest, StartupStage};

/// Verified strict-ES5 router script executed inside SimCity's active `EAWebKit` view.
pub(super) const SESSION_ROUTER_JS: &str = include_str!("session_router.js");

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const DEFAULT_ROUTER_TIMEOUT_MS: u32 = 8_000;

/// How long a dispatched load may stay off the `loading` phase before the tool stops waiting.
///
/// The retail front end reaches its loading phase within a frame or two of an accepted command, so a
/// dispatch that produced no loading phase for this long is blocked rather than slow.
const LOAD_DISPATCH_STALL: Duration = Duration::from_secs(15);

/// Poll stride for the front-end alert check: every `ALERT_POLL_STRIDE` polls.
const ALERT_POLL_STRIDE: u32 = 5;

/// Front-end panel class that hosts every retail alert dialog.
const FRONT_END_ALERT_PANEL_SELECTOR: &str = "div.Panel_flatFill_Bottom";

/// Phrase carried by the retail's city-load failure alert.
const CITY_LOAD_FAILURE_ALERT: &str = "Unable to load the city";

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

    let mut dismissed_load_alert = false;
    if request.operation == NativeSessionOperation::LoadCity {
        await_frontend_ready(js_bridge, deadline)?;
        // A failed load leaves the retail alert open, and the front end ignores further commands
        // while it is showing: dismiss it here, and refuse when that is not possible.
        if let Some(alert) = front_end_city_load_alert(js_bridge) {
            if !dismiss_front_end_city_load_alert(js_bridge) {
                return Err(McpToolError::public(format!(
                    "The game is showing its city-load failure alert (\"{alert}\"), which blocks a new load, and the tool could not dismiss it: acknowledge the alert in the game and retry."
                )));
            }
            thread::sleep(POLL_INTERVAL);
            // Delivered events are not proof that the dialog closed, so the dismissal is verified.
            if let Some(alert) = front_end_city_load_alert(js_bridge) {
                return Err(McpToolError::public(format!(
                    "The game is showing its city-load failure alert (\"{alert}\") and kept it up after the tool's dismissal attempt: acknowledge the alert in the game and retry."
                )));
            }
            dismissed_load_alert = true;
        }
    }
    let load_log_len = (request.operation == NativeSessionOperation::LoadCity)
        .then(loader_log_len)
        .flatten();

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
    let dispatched_at = Instant::now();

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

    let mut saw_loading = false;
    let mut polls_without_loading: u32 = 0;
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
        if request.operation == NativeSessionOperation::LoadCity {
            saw_loading |= phase == "loading";
            if load_aborted(phase, saw_loading) || load_log_failure(load_log_len) {
                let detail = front_end_city_load_alert(js_bridge).map_or_else(
                    || {
                        "The game returned to its main menu while loading the city, so the load was refused or failed (retail records SC_CITY_LOAD_FAILED_ERROR). Inspect the city save and the selected region environment before retrying.".to_string()
                    },
                    |alert| {
                        format!(
                            "The game refused the city load (\"{alert}\") and returned to its main menu (retail records SC_CITY_LOAD_FAILED_ERROR). Inspect the city save and the selected region environment before retrying."
                        )
                    },
                );
                return Err(McpToolError::public(detail));
            }
            if !saw_loading {
                polls_without_loading += 1;
                if polls_without_loading.is_multiple_of(ALERT_POLL_STRIDE)
                    && let Some(alert) = front_end_city_load_alert(js_bridge)
                {
                    return Err(McpToolError::public(format!(
                        "The game is showing its city-load failure alert (\"{alert}\") and ignores new load commands until it is acknowledged: dismiss the alert and retry."
                    )));
                }
                if dispatched_at.elapsed() >= LOAD_DISPATCH_STALL {
                    return Err(McpToolError::public(
                        "The load command was accepted but the game never entered its loading phase: a front-end dialog (for example the retail load-failure alert) is blocking it. Dismiss any open dialog and retry.",
                    ));
                }
            }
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
                    "dismissedLoadAlert": dismissed_load_alert,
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

/// @summary Detect that a city load was aborted: once the game has shown its loading phase, a
/// return to the main menu means the load was refused or failed, so the tool reports an error
/// instead of waiting out its whole timeout.
fn load_aborted(phase: &str, saw_loading: bool) -> bool {
    saw_loading && phase == "main_menu"
}

/// @summary Detect the retail's load-failure report in a chunk of the loader log.
///
/// The game logs `AddTelemetry(SC_CITY_LOAD_FAILED_ERROR <code>)` when it abandons a city load, so
/// the tool can report the failure immediately instead of waiting out its timeout: the router's
/// `observe` state after a failed load is identical to the state before it.
fn log_reports_load_failure(tail: &str) -> bool {
    tail.contains("SC_CITY_LOAD_FAILED_ERROR")
}

/// @summary Read the retail's city-load failure alert from the front end, if it is showing.
///
/// A failed load leaves the retail's "Unable to load the city at this time." alert open, and the
/// front end ignores further commands while it is up: a load dispatched behind it never starts and
/// the tool would otherwise wait out its whole timeout with no observable effect. The alert text is
/// the game's own message, so it is reported instead of a generic timeout.
fn front_end_city_load_alert(js_bridge: Option<&UiJsEvalFn>) -> Option<String> {
    let reply = eval_router_op(
        js_bridge,
        json!({
            "op": "query-ui-dom",
            "selector": FRONT_END_ALERT_PANEL_SELECTOR,
            "limit": 32,
            "includeComputedStyle": false
        }),
        DEFAULT_ROUTER_TIMEOUT_MS,
    )
    .ok()?;
    visible_city_load_alert(&reply)
}

/// @summary Dismiss the retail's city-load failure alert so a load can be dispatched again.
///
/// Posted Win32 clicks do not reach the `EAWebKit` handlers, so the router dispatches the pointer
/// event sequence on the alert's own laid-out Okay button. `true` means an alert was laid out and
/// the events were delivered; the caller re-reads the front end to confirm the dismissal.
fn dismiss_front_end_city_load_alert(js_bridge: Option<&UiJsEvalFn>) -> bool {
    eval_router_op(
        js_bridge,
        json!({ "op": "dismiss-load-alert" }),
        DEFAULT_ROUTER_TIMEOUT_MS,
    )
    .ok()
    .and_then(|reply| reply.get("dismissed").and_then(JsonValue::as_bool))
    .unwrap_or(false)
}

/// @summary Extract the alert message from a `query-ui-dom` reply.
///
/// Every alert panel exists in the front end from the start, so only a panel with a laid-out box is
/// showing; a hidden panel reports a zero-width, zero-height rect.
fn visible_city_load_alert(reply: &JsonValue) -> Option<String> {
    reply
        .get("elements")?
        .as_array()?
        .iter()
        .find_map(|element| {
            let rect = element.get("rect")?;
            let visible = rect.get("width").and_then(JsonValue::as_f64).unwrap_or(0.0) > 0.0
                && rect.get("height").and_then(JsonValue::as_f64).unwrap_or(0.0) > 0.0;
            if !visible {
                return None;
            }
            city_load_alert_message(element.get("text").and_then(JsonValue::as_str)?)
        })
}

/// @summary Take the alert's own sentence out of the panel's concatenated label text.
///
/// The panel element's text is every child label joined without separators
/// (`ALERTUnable to load the city at this time. Please try again.texttexttextOkay…`), so the message
/// ends where the next label begins.
fn city_load_alert_message(panel_text: &str) -> Option<String> {
    let tail = &panel_text[panel_text.find(CITY_LOAD_FAILURE_ALERT)?..];
    let end = tail
        .find(".text")
        .map(|index| index + 1)
        .or_else(|| tail.find('.').map(|index| index + 1))
        .unwrap_or(tail.len());
    Some(tail[..end].trim().to_string())
}

/// @summary Candidate loader-log paths, most specific root first.
///
/// The DevTool mod runs inside the game process. The game executable sits one level below the
/// install root (`<root>/SimCity/SimCity.exe`, with the loader data in `<root>/simoder`), so both the
/// executable's parent and its grandparent are candidates; the process working directory is kept as
/// a last fallback.
fn loader_log_paths() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        roots.push(parent.to_path_buf());
        if let Some(install_root) = parent.parent() {
            roots.push(install_root.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir()
        && !roots.contains(&cwd)
    {
        roots.push(cwd);
    }
    roots
        .into_iter()
        .map(|root| root.join("simoder").join("logs").join("sc13modloader.log"))
        .collect()
}

/// @summary Loader log of the running game: the first candidate that exists on disk.
fn loader_log_path() -> Option<PathBuf> {
    loader_log_paths().into_iter().find(|path| path.is_file())
}

/// @summary Current loader-log length, taken before a load dispatch.
fn loader_log_len() -> Option<u64> {
    let path = loader_log_path()?;
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

/// @summary Whether the loader log appended a retail load-failure report after `since`.
///
/// The loader log is verbose (hundreds of lines per second while the game boots or loads), so the
/// window from the pre-dispatch length is generous: a failed load writes its telemetry only after
/// the retail loading screen has already produced a lot of output.
fn load_log_failure(since: Option<u64>) -> bool {
    let Some(since) = since else {
        return false;
    };
    let Some(path) = loader_log_path() else {
        return false;
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if file.seek(SeekFrom::Start(since)).is_err() {
        return false;
    }
    let mut appended = Vec::new();
    if file.take(1024 * 1024).read_to_end(&mut appended).is_err() {
        return false;
    }
    // The loader log interleaves game text that is not valid UTF-8, so a lossy decode is required:
    // `read_to_string` would fail and silently disable the check.
    log_reports_load_failure(&String::from_utf8_lossy(&appended))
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

    /// @summary A load aborts only after the loading phase was observed, so a slow dispatch is not
    /// mistaken for a refusal.
    #[test]
    fn detects_an_aborted_city_load() {
        assert!(load_aborted("main_menu", true));
        assert!(!load_aborted("main_menu", false));
        assert!(!load_aborted("loading", true));
        assert!(!load_aborted("city", true));
    }

    /// @summary The loader log's retail failure report is recognised; a normal log is not.
    #[test]
    fn detects_the_retail_load_failure_report() {
        assert!(log_reports_load_failure(
            "[GAME] AddTelemetry(SC_CITY_LOAD_FAILED_ERROR 102)"
        ));
        assert!(!log_reports_load_failure(
            "[LOADER] UI view phase -> 'city'"
        ));
    }

    /// @summary A visible retail alert yields the game's own message, while an unlaid-out alert
    /// panel (retail creates every dialog up front and hides it) is not mistaken for one.
    #[test]
    fn detects_the_retail_load_failure_alert() {
        fn panel(width: f64, text: &str) -> JsonValue {
            json!({"rect": {"width": width, "height": 30.0}, "text": text})
        }
        let alert = "ALERTUnable to load the city at this time. Please try again.texttexttextOkay";
        let showing = json!({"elements": [panel(0.0, alert), panel(463.0, alert)]});
        assert_eq!(
            visible_city_load_alert(&showing).as_deref(),
            Some("Unable to load the city at this time. Please try again.")
        );
        let hidden = json!({"elements": [panel(0.0, alert)]});
        assert_eq!(visible_city_load_alert(&hidden), None);
        let unrelated = json!({"elements": [panel(200.0, "Quit SimCitySave Game")]});
        assert_eq!(visible_city_load_alert(&unrelated), None);
        assert_eq!(visible_city_load_alert(&json!({"elements": []})), None);
        assert_eq!(visible_city_load_alert(&json!({})), None);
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
