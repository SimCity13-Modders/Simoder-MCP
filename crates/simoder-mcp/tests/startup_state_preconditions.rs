#![forbid(unsafe_code)]

//! Integration tests for startup stage separation (`#6`) and structured state-precondition errors (`#7`).

use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{
    GameOperationFn, HostDispatchProvider, LiveHostBackend, McpAuthManager, McpServerEngine,
    NativeMcpLifecycle, SdHandle, SdHostApiV2,
};

/// Wrap a router result payload in the host's `{ok, result}` reply envelope.
fn ok_reply(result: JsonValue) -> Result<String, simoder_mcp::McpToolError> {
    Ok(json!({"ok": true, "result": result}).to_string())
}

/// Build a `GameOperationFn` that answers `observe` with `observe` and `capabilities` with a
/// minimal route list, failing loudly on any unexpected operation.
fn observe_bridge(observe: JsonValue) -> GameOperationFn {
    Arc::new(move |request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| simoder_mcp::McpToolError::public(format!("bad request: {e}")))?;
        match parsed.get("op").and_then(JsonValue::as_str) {
            Some("observe") => ok_reply(observe.clone()),
            Some("capabilities") => ok_reply(json!({
                "contractVersion": 1,
                "routes": ["observe", "regions", "eval-ui-bridge"],
                "authorizedRoutes": []
            })),
            Some("regions") => ok_reply(json!({"regions": []})),
            Some("eval-ui-bridge") => {
                ok_reply(json!({"response": {"regionId": "1", "cityId": "2", "cityUid": "3"}}))
            }
            other => Err(simoder_mcp::McpToolError::public(format!(
                "unexpected op: {other:?}"
            ))),
        }
    })
}

/// Build a `GameOperationFn` that answers `observe` with `observe`, `regions` with a single
/// claimed Sandbox city, and `eval-ui-bridge` (`LatestBox`) with that city's identity.
fn session_bridge(observe: JsonValue) -> GameOperationFn {
    Arc::new(move |request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| simoder_mcp::McpToolError::public(format!("bad request: {e}")))?;
        match parsed.get("op").and_then(JsonValue::as_str) {
            Some("observe") => ok_reply(observe.clone()),
            Some("regions") => ok_reply(json!({
                "regions": [{
                    "id": "1",
                    "name": "TestRegion",
                    "sandbox": true,
                    "boxes": [{
                        "id": "2",
                        "uid": "3",
                        "name": "TestCity",
                        "isClaimed": true
                    }]
                }]
            })),
            Some("eval-ui-bridge") => ok_reply(json!({"response": {"id": "2", "uid": "3"}})),
            Some("capabilities") => ok_reply(json!({
                "contractVersion": 1,
                "routes": ["observe", "regions", "eval-ui-bridge"],
                "authorizedRoutes": []
            })),
            other => Err(simoder_mcp::McpToolError::public(format!(
                "unexpected op: {other:?}"
            ))),
        }
    })
}

/// Construct an admitted [`McpServerEngine`] bound to `backend` with a full-grant test session.
fn engine_for(backend: Arc<LiveHostBackend>) -> McpServerEngine {
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(
        lifecycle.prepare_v2(&SdHostApiV2::new(owner)),
        simoder_mcp::SdResult::Ok
    );
    assert_eq!(lifecycle.admit_v2(owner), simoder_mcp::SdResult::Ok);
    let mut auth = McpAuthManager::default();
    auth.register_full_session("sess", "client", "tok");
    McpServerEngine::new(lifecycle, auth, backend)
}

/// Invoke `tool` with `arguments` through the JSON-RPC `tools/call` path and return the
/// `result` object of the response.
fn call_tool(engine: &McpServerEngine, tool: &str, arguments: JsonValue) -> JsonValue {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}
    });
    let resp = engine
        .handle_jsonrpc(&req, "sess", "tok")
        .expect("jsonrpc call should not fail at transport level")
        .expect("tools/call must produce a response");
    resp.get("result")
        .cloned()
        .expect("response must carry result")
}

/// Extract `content[0].text` from a `CallToolResult` wire object.
fn text_of(result: &JsonValue) -> &str {
    result["content"][0]["text"]
        .as_str()
        .expect("content[0].text must be a string")
}

/// AC-1: `phase: "loading"` with an unfinished launcher preload maps to `frontendLoading`,
/// `phase: "frontend_loading"` maps to `frontendLoading`, and a city signal maps to `cityLoading`.
#[test]
fn frontend_loading_never_maps_to_city_loading_while_city_loading_does() {
    let frontend_preload = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({
            "phase": "loading",
            "loadingFinalized": false,
            "launcherPreload": {
                "preloadDone": false,
                "preloadFinished": null,
                "completed": 4,
                "total": 4
            }
        }))),
    );
    let state = frontend_preload.get_startup_state().unwrap();
    assert_eq!(state["stage"], "frontendLoading");
    assert_ne!(state["stage"], "cityLoading");

    let frontend_phase = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({
            "phase": "frontend_loading",
            "loadingFinalized": false
        }))),
    );
    assert_eq!(
        frontend_phase.get_startup_state().unwrap()["stage"],
        "frontendLoading"
    );

    let city = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({
            "phase": "loading",
            "loadingFinalized": false,
            "activeBoxId": "1042",
            "loadingScreenVisible": true
        }))),
    );
    assert_eq!(city.get_startup_state().unwrap()["stage"], "cityLoading");
}

/// AC-2: `get_startup_state` exposes launcher preload progress, network flags, stage age,
/// stall seconds, and the `cityOnly` loading-finalized scope; `launcherPlay` allows
/// `simcity_enter_game` and never `simcity_send_key`.
#[test]
fn get_startup_state_exposes_preload_network_stall_and_allowed_tools() {
    let backend = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({
            "phase": "frontend_loading",
            "launcherPreload": {
                "preloadDone": false,
                "preloadFinished": null,
                "completed": 3,
                "total": 4
            },
            "network": {
                "networkOnline": true,
                "serverOnline": false,
                "connected": false,
                "hasInternetConnection": true,
                "servicesOnline": false
            }
        }))),
    );
    let state = backend.get_startup_state().unwrap();
    let details = &state["details"];
    assert_eq!(details["launcherPreload"]["completed"], 3);
    assert!(details["launcherPreload"]["preloadFinished"].is_null());
    assert_eq!(details["network"]["servicesOnline"], false);
    assert!(details["stageSinceMs"].as_u64().unwrap() > 0);
    assert_eq!(details["stalledSeconds"].as_u64(), Some(0));
    assert_eq!(details["loadingFinalizedScope"], "cityOnly");

    let launcher = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({"phase": "updater"}))),
    );
    let launcher_state = launcher.get_startup_state().unwrap();
    assert_eq!(launcher_state["stage"], "launcherPlay");
    let allowed = launcher_state["allowedTools"].as_array().unwrap();
    assert!(allowed.iter().any(|t| t == "simcity_enter_game"));
    assert!(!allowed.iter().any(|t| t == "simcity_send_key"));
}

/// AC-3: `simcity_wait_for_stage` reports `suspectedInfiniteLoading` once the stall threshold
/// elapses instead of waiting for the full timeout.
#[test]
fn wait_for_stage_reports_suspected_infinite_loading_after_threshold() {
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(
            1,
            None,
            Some(observe_bridge(json!({"phase": "frontend_loading"}))),
        )
        .with_stall_threshold_secs(1),
    );
    let engine = engine_for(backend);
    let started = Instant::now();
    let result = call_tool(
        &engine,
        "simcity_wait_for_stage",
        json!({"stage": "mainMenu", "timeoutSeconds": 10}),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "must early-out before timeout"
    );
    assert_eq!(result["isError"], true);
    let err = &result["structuredContent"]["error"];
    assert_eq!(err["code"], "stalled");
    assert_eq!(err["currentStage"], "suspectedInfiniteLoading");
    assert!(err["stalledSeconds"].as_u64().unwrap() >= 1);
    assert!(text_of(&result).contains("suspectedInfiniteLoading"));
}

/// AC-4: `simcity_start_session` at `launcherPlay` returns a structured `requires_stage`
/// precondition plus the legacy wire text with the recovery hint.
#[test]
fn start_session_at_launcher_play_returns_structured_precondition_and_legacy_text() {
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(session_bridge(
            json!({"phase": "updater", "offlineMode": true}),
        )),
    ));
    let engine = engine_for(backend);
    let result = call_tool(
        &engine,
        "simcity_start_session",
        json!({"mode": "Continue"}),
    );
    assert_eq!(result["isError"], true);
    let text = text_of(&result);
    assert!(text.contains(
        "An error occurred invoking 'simcity_start_session': Starting a different city requires a confirmed offline main menu; no load was dispatched"
    ));
    assert!(text.contains("Next: call simcity_enter_game("));
    let err = &result["structuredContent"]["error"];
    assert_eq!(err["code"], "requires_stage");
    assert_eq!(err["currentStage"], "launcherPlay");
    assert_eq!(err["requiredStage"], "mainMenu");
    assert_eq!(err["nextTool"], "simcity_enter_game");
    assert_eq!(err["thenRetry"], "simcity_start_session");
}

/// AC-5: `simcity_wait_for_stage` for an unreachable stage returns `requires_stage` immediately
/// instead of waiting out the timeout.
#[test]
fn wait_for_stage_for_unreachable_stage_returns_requires_stage_without_timeout() {
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(
            json!({"phase": "updater", "offlineMode": true}),
        )),
    ));
    let engine = engine_for(backend);
    let started = Instant::now();
    let result = call_tool(
        &engine,
        "simcity_wait_for_stage",
        json!({"stage": "mainMenu", "timeoutSeconds": 30}),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "must not wait for the 30s timeout"
    );
    assert_eq!(result["isError"], true);
    let err = &result["structuredContent"]["error"];
    assert_eq!(err["code"], "requires_stage");
    assert_eq!(err["currentStage"], "launcherPlay");
    assert_eq!(err["requiredStage"], "mainMenu");
    assert_eq!(err["nextTool"], "simcity_enter_game");
}

/// AC-6: a `PublicMcp` validation error never leaks `structuredContent`.
#[test]
fn public_mcp_error_keeps_structured_content_none() {
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({"phase": "updater"}))),
    ));
    let engine = engine_for(backend);
    let result = call_tool(
        &engine,
        "simcity_wait_for_stage",
        json!({"stage": "notAStage", "timeoutSeconds": 5}),
    );
    assert_eq!(result["isError"], true);
    assert!(result.get("structuredContent").is_none());
}

/// AC-7: an unrecognized phase (or a backend with no bridge) yields an empty `allowedTools` list.
#[test]
fn unknown_stage_yields_empty_allowed_tools() {
    let unknown = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({"phase": "unrecognized_phase"}))),
    );
    let state = unknown.get_startup_state().unwrap();
    assert_eq!(state["allowedTools"], json!([]));

    let no_bridge = LiveHostBackend::new(1, None);
    let state = no_bridge.get_startup_state().unwrap();
    assert_eq!(state["allowedTools"], json!([]));
}
