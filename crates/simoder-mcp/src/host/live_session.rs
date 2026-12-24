#![forbid(unsafe_code)]

//! Live `EAWebKit` ES5 router client (`session_router.js`), bounded postcondition polling,
//! and unit/zone diff utilities backing [`super::LiveHostBackend`].

#[cfg(test)]
use std::collections::BTreeSet;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as JsonValue, json};

use super::GameOperationFn;
use crate::types::{LaunchMode, McpToolError, NativeSessionOperation, NativeSessionRequest};

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const DEFAULT_ROUTER_TIMEOUT_MS: u32 = 8_000;

/// Resolve a unique claimed Sandbox city from the game's actual region and latest-box data.
///
/// Returns the canonical region, city and city UID, or an error before any game mutation.
pub(super) fn resolve_session_target(
    regions: &JsonValue,
    latest: Option<&JsonValue>,
    mode: LaunchMode,
    region_name: Option<&str>,
    city_name: Option<&str>,
) -> Result<JsonValue, McpToolError> {
    let entries = regions
        .get("regions")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| McpToolError::public("Region list is incomplete"))?;
    let latest_id = match mode {
        LaunchMode::Continue => Some(canonical_id(latest.and_then(|v| v.get("id")))?),
        LaunchMode::Play => {
            if region_name.is_none_or(str::is_empty) || city_name.is_none_or(str::is_empty) {
                return Err(McpToolError::public(
                    "Play requires exact nonempty region and city names",
                ));
            }
            None
        }
    };
    let mut matches = Vec::new();
    for region in entries {
        if matches!(mode, LaunchMode::Play)
            && region.get("name").and_then(JsonValue::as_str) != region_name
        {
            continue;
        }
        let boxes = region
            .get("boxes")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| McpToolError::public("Region city listing is incomplete"))?;
        for city in boxes {
            let selected = match mode {
                LaunchMode::Play => city.get("name").and_then(JsonValue::as_str) == city_name,
                LaunchMode::Continue => {
                    canonical_id(city.get("id")).ok().as_deref() == latest_id.as_deref()
                }
            };
            if selected {
                matches.push((region, city));
            }
        }
    }
    if matches.len() != 1 {
        return Err(McpToolError::public(
            "Requested city was not uniquely identified",
        ));
    }
    let (region, city) = matches[0];
    if !matches!(region.get("sandbox"), Some(JsonValue::Bool(true)))
        && region.get("sandbox").and_then(JsonValue::as_str) != Some("true")
    {
        return Err(McpToolError::public(
            "Requested region is not confirmed Sandbox",
        ));
    }
    if !matches!(city.get("isClaimed"), Some(JsonValue::Bool(true)))
        && city.get("isClaimed").and_then(JsonValue::as_str) != Some("true")
    {
        return Err(McpToolError::public(
            "Requested city is not confirmed claimed",
        ));
    }
    let city_uid = canonical_id(city.get("uid"))?;
    if matches!(mode, LaunchMode::Continue)
        && canonical_id(latest.and_then(|v| v.get("uid")))? != city_uid
    {
        return Err(McpToolError::public(
            "Latest city UID does not match the region listing",
        ));
    }
    Ok(
        json!({"regionId": canonical_id(region.get("id"))?, "cityId": canonical_id(city.get("id"))?, "cityUid": city_uid}),
    )
}

/// Accept positive canonical 32-bit identifiers from game JSON strings or numbers.
fn canonical_id(value: Option<&JsonValue>) -> Result<String, McpToolError> {
    let text = match value {
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Number(n)) => n.to_string(),
        _ => return Err(McpToolError::public("Missing native identity")),
    };
    if text.starts_with('0')
        || !text.bytes().all(|byte| byte.is_ascii_digit())
        || text.parse::<u32>().ok().filter(|n| *n > 0).is_none()
    {
        return Err(McpToolError::public("Invalid native identity"));
    }
    Ok(text)
}

/// Submit one named JSON operation to the Simoder host and decode its reply.
///
/// Null top-level members are removed before serialization: the host decodes each named operation
/// with `deny_unknown_fields`, so an optional field the operation does not use has to be absent.
pub(super) fn eval_router_op(
    game_operations: Option<&GameOperationFn>,
    packet: JsonValue,
    timeout_ms: u32,
) -> Result<JsonValue, McpToolError> {
    let bridge = game_operations.ok_or_else(|| {
        McpToolError::public("Simoder semantic game operations require host table v6")
    })?;
    let packet_json = serde_json::to_string(&super::live_util::without_absent_members(packet))
        .map_err(|e| McpToolError::public(format!("failed serializing router packet: {e}")))?;
    let raw_reply = bridge(&packet_json, timeout_ms)?;
    parse_operation_reply(&raw_reply)
}

/// Decode the host's `{ok, operation, result}` envelope into its result value.
pub(super) fn parse_operation_reply(raw_reply: &str) -> Result<JsonValue, McpToolError> {
    let parsed: JsonValue = serde_json::from_str(raw_reply).map_err(|e| {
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

/// Execute a typed [`NativeSessionRequest`] against live `SimCity.exe` with postcondition polling.
pub(super) fn execute_native_session(
    game_operations: Option<&GameOperationFn>,
    game_pid: u32,
    request: NativeSessionRequest,
    observed_at_utc: &dyn Fn() -> String,
) -> Result<JsonValue, McpToolError> {
    let timeout_secs = u64::try_from(request.timeout_seconds.max(1)).unwrap_or(60);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);

    if request.operation != NativeSessionOperation::Observe {
        let _ = eval_router_op(
            game_operations,
            json!({ "op": "observe" }),
            DEFAULT_ROUTER_TIMEOUT_MS,
        )?;
    }

    if request.operation == NativeSessionOperation::LoadCity {
        await_frontend_ready(game_operations, deadline)?;
    }
    let load_log_len = (request.operation == NativeSessionOperation::LoadCity)
        .then(loader_log_len)
        .flatten();

    let op_name = match request.operation {
        NativeSessionOperation::SkipIntro => "ui-action",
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
        // Saving, returning to the menu and closing the game need the owner-bound v7 permit, so
        // they never travel through this unbound observation path.
        NativeSessionOperation::SaveCity | NativeSessionOperation::ReturnToMenu => {
            return Err(McpToolError::public(
                "This game operation requires an owner-bound Simoder host",
            ));
        }
    };

    let packet = match request.operation {
        NativeSessionOperation::RegionDetails => json!({
            "op": op_name,
            "regionId": request.region_id.ok_or_else(|| McpToolError::public("regionId is required"))?,
        }),
        NativeSessionOperation::InspectWorldUnits | NativeSessionOperation::InspectWorldUnit => {
            json!({
                "op": op_name,
                "regionId": request.region_id.ok_or_else(|| McpToolError::public("regionId is required"))?,
                "cityId": request.city_id.ok_or_else(|| McpToolError::public("cityId is required"))?,
                "argument": request.argument.as_deref().ok_or_else(|| McpToolError::public("argument is required"))?,
            })
        }
        NativeSessionOperation::SkipIntro => {
            json!({"op":"ui-action", "action":"intro.skip", "enabled":true})
        }
        // Every other operation declares no identity member; sending one would be an unknown field.
        _ => json!({ "op": op_name }),
    };
    let initial_result = eval_router_op(game_operations, packet, DEFAULT_ROUTER_TIMEOUT_MS)?;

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
    while Instant::now() < deadline {
        let Ok(observation) = eval_router_op(
            game_operations,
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
                game_operations,
                json!({"op":"ui-action", "action":"intro.skip", "enabled":true}),
                DEFAULT_ROUTER_TIMEOUT_MS,
            );
            thread::sleep(POLL_INTERVAL);
            continue;
        }
        if request.operation == NativeSessionOperation::LoadCity {
            saw_loading |= phase == "loading";
            if load_aborted(phase, saw_loading) || load_log_failure(load_log_len) {
                return Err(McpToolError::public(
                    "The game returned to its main menu while loading the city, so the load was refused or failed (retail records SC_CITY_LOAD_FAILED_ERROR). Inspect the city save and the selected region environment before retrying.",
                ));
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
    game_operations: Option<&GameOperationFn>,
    deadline: Instant,
) -> Result<(), McpToolError> {
    while Instant::now() < deadline {
        let Ok(state) = eval_router_op(
            game_operations,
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
                    game_operations,
                    json!({"op":"ui-action", "action":"intro.skip", "enabled":true}),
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

/// Detect that a city load was aborted: once the game has shown its loading phase, a
/// return to the main menu means the load was refused or failed, so the tool reports an error
/// instead of waiting out its whole timeout.
pub(super) fn load_aborted(phase: &str, saw_loading: bool) -> bool {
    saw_loading && phase == "main_menu"
}

/// Detect the retail's load-failure report in a chunk of the loader log.
///
/// The game logs `AddTelemetry(SC_CITY_LOAD_FAILED_ERROR <code>)` when it abandons a city load, so
/// the tool can report the failure immediately instead of waiting out its timeout: the router's
/// `observe` state after a failed load is identical to the state before it.
fn log_reports_load_failure(tail: &str) -> bool {
    tail.contains("SC_CITY_LOAD_FAILED_ERROR")
}

/// Candidate loader-log paths, most specific root first.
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

/// Loader log of the running game: the first candidate that exists on disk.
fn loader_log_path() -> Option<PathBuf> {
    loader_log_paths().into_iter().find(|path| path.is_file())
}

/// Current loader-log length, taken before a load dispatch.
fn loader_log_len() -> Option<u64> {
    let Some(path) = loader_log_path() else {
        record_load_check_line(&format!(
            "baseline=no_log candidates={:?}",
            loader_log_paths()
        ));
        return None;
    };
    match std::fs::metadata(&path) {
        Ok(metadata) => Some(metadata.len()),
        Err(error) => {
            record_load_check_line(&format!(
                "baseline=metadata_failed path={path:?} error={error}"
            ));
            None
        }
    }
}

/// Whether the loader log appended a retail load-failure report after `since`.
///
/// The loader log is verbose (hundreds of lines per second while the game boots or loads), so the
/// window from the pre-dispatch length is generous: a failed load writes its telemetry only after
/// the retail loading screen has already produced a lot of output.
fn load_log_failure(since: Option<u64>) -> bool {
    let Some(since) = since else {
        record_load_check_line("skip=no_baseline");
        return false;
    };
    let Some(path) = loader_log_path() else {
        record_load_check_line("skip=no_path");
        return false;
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        record_load_check_line("skip=open_failed");
        return false;
    };
    if file.seek(SeekFrom::Start(since)).is_err() {
        record_load_check_line("skip=seek_failed");
        return false;
    }
    let mut appended = Vec::new();
    if file.take(1024 * 1024).read_to_end(&mut appended).is_err() {
        record_load_check_line("skip=read_failed");
        return false;
    }
    // The loader log interleaves game text that is not valid UTF-8, so a lossy decode is required:
    // `read_to_string` would fail and silently disable the check.
    let matched = log_reports_load_failure(&String::from_utf8_lossy(&appended));
    record_load_check_line(&format!(
        "since={since} appended={} matched={matched}",
        appended.len()
    ));
    matched
}

/// Append one diagnostic line for the load-failure check.
///
/// Temporary instrumentation: the check is silent by design, so proving why it does not fire inside
/// the running game needs a written record. It lives in the process temp directory so it can be read
/// even when the loader-log path itself is the failing part.
fn record_load_check_line(line: &str) {
    let path = std::env::temp_dir().join("mcp-load-check.log");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()));
}

pub(super) fn is_loaded_city(observation: &JsonValue, expected: &JsonValue) -> bool {
    observation["phase"].as_str() == Some("city")
        && observation["loadingFinalized"] == true
        && observation["nativeMode"].as_str() == Some("singlePlayer")
        && matches!(
            observation.get("offlineMode"),
            None | Some(JsonValue::Null | JsonValue::Bool(true))
        )
        && ["cityId", "cityUid", "regionId"].into_iter().all(|field| {
            expected
                .get(field)
                .and_then(JsonValue::as_str)
                .is_some_and(|id| observation.get(field).and_then(JsonValue::as_str) == Some(id))
        })
}

/// Validate and extract a complete unit snapshot rather than treating missing data as empty.
///
/// Only the regression test drives this today: the world mutations that need to prove a zoning or
/// placement effect are refused until a qualified seam exists, so their postcondition comparison is
/// the consumer this validation is written for.
///
/// - `snapshot`: Router response for the active city.
///
/// Returns unique canonical references or an error if the snapshot is incomplete or malformed.
#[cfg(test)]
pub(super) fn extract_unit_ref_set(snapshot: &JsonValue) -> Result<BTreeSet<String>, McpToolError> {
    let array = snapshot
        .get("unitRefs")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| McpToolError::public("unit snapshot has no reference array"))?;
    if array.len() > 100_000
        || snapshot.get("total").and_then(JsonValue::as_u64) != Some(array.len() as u64)
    {
        return Err(McpToolError::public(
            "unit snapshot is incomplete or exceeds its limit",
        ));
    }
    let mut refs = BTreeSet::new();
    for value in array {
        let text = value
            .as_str()
            .ok_or_else(|| McpToolError::public("unit snapshot contains a non-string reference"))?;
        let Some((slot, stamp)) = text.split_once(',') else {
            return Err(McpToolError::public(
                "unit snapshot contains an invalid reference",
            ));
        };
        let valid = slot
            .parse::<i32>()
            .ok()
            .filter(|v| *v >= 0)
            .is_some_and(|v| v.to_string() == slot)
            && stamp
                .parse::<u32>()
                .ok()
                .is_some_and(|v| v.to_string() == stamp);
        if !valid || !refs.insert(text.to_string()) {
            return Err(McpToolError::public(
                "unit snapshot contains invalid or duplicate references",
            ));
        }
    }
    Ok(refs)
}

/// Ensure two snapshots describe the same finalized city before comparing their contents.
#[cfg(test)]
pub(super) fn same_city_snapshot(before: &JsonValue, after: &JsonValue) -> bool {
    ["regionId", "cityId", "cityUid"].iter().all(|key| {
        before
            .get(*key)
            .and_then(JsonValue::as_str)
            .is_some_and(|value| {
                !value.is_empty()
                    && value != "0"
                    && after.get(*key).and_then(JsonValue::as_str) == Some(value)
            })
    })
}

#[cfg(test)]
#[path = "live_session_tests.rs"]
mod snapshot_tests;
