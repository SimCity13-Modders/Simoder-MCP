#![forbid(unsafe_code)]

//! Integration tests for owner-bound `simcity_create_sandbox_region` and `simcity_claim_city`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{
    AuthorizedGameOperationFn, GameOperationFn, HostDispatchProvider, LiveHostBackend,
    McpAuthManager, McpServerEngine, McpToolError, NativeMcpLifecycle, SdHandle, SdHostApiV2,
};

/// Wrap an inner operation result in the owner-bound receipt envelope expected by
/// `scoped_operation` (`{ok, result: {operationId, dispatchState, result}}`).
fn receipt(inner: JsonValue) -> Result<String, McpToolError> {
    Ok(json!({
        "ok": true,
        "result": {
            "operationId": "0000000000000001",
            "dispatchState": "returned",
            "result": inner
        }
    })
    .to_string())
}

/// Build a `GameOperationFn` that answers `observe` and `capabilities` (with the negotiated
/// contract version and authorized routes) and fails loudly on any unexpected operation.
fn observe_bridge(observe: JsonValue) -> GameOperationFn {
    Arc::new(move |request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
        match parsed.get("op").and_then(JsonValue::as_str) {
            Some("observe") => Ok(json!({"ok": true, "result": observe.clone()}).to_string()),
            Some("capabilities") => Ok(json!({
                "ok": true,
                "result": {
                    "contractVersion": 1,
                    "routes": ["observe", "region-templates", "regions", "region-details"],
                    "authorizedRoutes": ["create-sandbox-region", "claim-city", "load-city"]
                }
            })
            .to_string()),
            other => Err(McpToolError::public(format!("unexpected op: {other:?}"))),
        }
    })
}

/// Build an `AuthorizedGameOperationFn` that records the exact packet it receives and answers
/// with `inner` wrapped in the owner-bound receipt envelope.
fn recording_authorized(
    captured: Arc<std::sync::Mutex<Option<JsonValue>>>,
    inner: JsonValue,
) -> AuthorizedGameOperationFn {
    Arc::new(move |_permit, request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
        *captured.lock().expect("capture mutex") = Some(parsed);
        receipt(inner.clone())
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

/// Invoke `tool` with `arguments` through the owner-bound JSON-RPC `tools/call` path and return
/// the `result` object of the response.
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

/// AC-1: `simcity_create_sandbox_region` dispatches the owner-bound `create-sandbox-region`
/// packet with no null members and confirms completion from the host receipt.
#[test]
fn create_sandbox_region_dispatches_owner_bound_packet_without_nulls_and_confirms_completion() {
    let captured = Arc::new(std::sync::Mutex::new(None));
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(
            1,
            None,
            Some(observe_bridge(json!({"phase": "main_menu"}))),
        )
        .with_authorized_game_operations(Some(recording_authorized(
            Arc::clone(&captured),
            json!({
                "regionId": "90",
                "regionName": "Superflat Test",
                "templateId": "4096",
                "sandbox": true
            }),
        ))),
    );
    let engine = engine_for(backend);
    let result = call_tool(
        &engine,
        "simcity_create_sandbox_region",
        json!({"templateId": 4096, "regionName": "Superflat Test"}),
    );
    let packet = captured
        .lock()
        .expect("capture mutex")
        .clone()
        .expect("authorized callback must have been invoked");
    assert_eq!(packet["op"], "create-sandbox-region");
    assert_eq!(packet["templateId"], 4096);
    assert_eq!(packet["regionName"], "Superflat Test");
    let object = packet.as_object().expect("packet must be a JSON object");
    assert!(
        object.values().all(|value| !value.is_null()),
        "packet must not contain null members: {packet}"
    );
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["result"]["completed"], true);
    assert_eq!(
        result["structuredContent"]["result"]["result"]["regionId"],
        "90"
    );
}

/// AC-2: `simcity_claim_city` dispatches the owner-bound `claim-city` packet with no null members
/// and confirms completion from the host receipt.
#[test]
fn claim_city_dispatches_owner_bound_packet_and_confirms_completion() {
    let captured = Arc::new(std::sync::Mutex::new(None));
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(
            1,
            None,
            Some(observe_bridge(json!({"phase": "main_menu"}))),
        )
        .with_authorized_game_operations(Some(recording_authorized(
            Arc::clone(&captured),
            json!({
                "regionId": "90",
                "cityId": "201",
                "cityUid": "1042",
                "cityName": "North Bay",
                "claimed": true
            }),
        ))),
    );
    let engine = engine_for(backend);
    let result = call_tool(
        &engine,
        "simcity_claim_city",
        json!({"regionId": 90, "cityId": 201, "cityName": "North Bay"}),
    );
    let packet = captured
        .lock()
        .expect("capture mutex")
        .clone()
        .expect("authorized callback must have been invoked");
    assert_eq!(packet["op"], "claim-city");
    assert_eq!(packet["regionId"], 90);
    assert_eq!(packet["cityId"], 201);
    assert_eq!(packet["cityName"], "North Bay");
    let object = packet.as_object().expect("packet must be a JSON object");
    assert!(
        object.values().all(|value| !value.is_null()),
        "packet must not contain null members: {packet}"
    );
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["result"]["completed"], true);
    assert_eq!(
        result["structuredContent"]["result"]["result"]["cityUid"],
        "1042"
    );
}

/// AC-3: a session lacking `session.mutate` is denied before any host callback runs, and a host
/// that does not negotiate `contractVersion: 1` refuses dispatch cleanly.
#[test]
fn create_and_claim_require_session_mutate_grant_and_negotiated_contract() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let authorized: AuthorizedGameOperationFn = Arc::new(move |_permit, _request, _timeout_ms| {
        counter.fetch_add(1, Ordering::SeqCst);
        receipt(json!({"regionId": "90", "sandbox": true}))
    });
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(
            1,
            None,
            Some(observe_bridge(json!({"phase": "main_menu"}))),
        )
        .with_authorized_game_operations(Some(authorized)),
    );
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
    auth.register_session("sess", "client", "tok", true, ["session.read".to_string()]);
    let engine = McpServerEngine::new(lifecycle, auth, backend);
    let result = call_tool(
        &engine,
        "simcity_create_sandbox_region",
        json!({"templateId": 4096, "regionName": "Superflat Test"}),
    );
    assert_eq!(result["isError"], true);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "host callback must not run without session.mutate"
    );

    let no_contract: GameOperationFn = Arc::new(|request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
        match parsed.get("op").and_then(JsonValue::as_str) {
            Some("observe") => {
                Ok(json!({"ok": true, "result": {"phase": "main_menu"}}).to_string())
            }
            Some("capabilities") => Ok(json!({
                "ok": true,
                "result": {"routes": ["observe"], "authorizedRoutes": []}
            })
            .to_string()),
            other => Err(McpToolError::public(format!("unexpected op: {other:?}"))),
        }
    });
    let refused_calls = Arc::new(AtomicUsize::new(0));
    let refused_counter = Arc::clone(&refused_calls);
    let refused_authorized: AuthorizedGameOperationFn =
        Arc::new(move |_permit, _request, _timeout_ms| {
            refused_counter.fetch_add(1, Ordering::SeqCst);
            receipt(json!({"regionId": "90", "sandbox": true}))
        });
    let refused_backend = Arc::new(
        LiveHostBackend::with_game_operations(1, None, Some(no_contract))
            .with_authorized_game_operations(Some(refused_authorized)),
    );
    let refused_engine = engine_for(refused_backend);
    let refused = call_tool(
        &refused_engine,
        "simcity_create_sandbox_region",
        json!({"templateId": 4096, "regionName": "Superflat Test"}),
    );
    assert_eq!(refused["isError"], true);
    assert_eq!(
        refused_calls.load(Ordering::SeqCst),
        0,
        "host callback must not run without a negotiated contract"
    );
}

/// AC-4: a host scope refusal surfaces as a clean `isError: true` tool result and the authorized
/// callback is invoked exactly once (no automatic retry).
#[test]
fn host_scope_refusal_surfaces_cleanly_without_retry() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let authorized: AuthorizedGameOperationFn = Arc::new(move |_permit, _request, _timeout_ms| {
        counter.fetch_add(1, Ordering::SeqCst);
        Err(McpToolError::public(
            "Creating a Sandbox region requires sandboxClass automation scope",
        ))
    });
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(
            1,
            None,
            Some(observe_bridge(json!({"phase": "main_menu"}))),
        )
        .with_authorized_game_operations(Some(authorized)),
    );
    let engine = engine_for(backend);
    let result = call_tool(
        &engine,
        "simcity_create_sandbox_region",
        json!({"templateId": 4096, "regionName": "Superflat Test"}),
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "callback must be invoked exactly once"
    );
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"]
        .as_str()
        .expect("content[0].text must be a string");
    assert!(
        text.contains("Creating a Sandbox region requires sandboxClass automation scope"),
        "unexpected error text: {text}"
    );
}

/// AC-5: `get_startup_state` at `phase: "main_menu"` advertises both region-creation and
/// city-claim tools in `allowedTools`.
#[test]
fn main_menu_allowed_tools_include_create_region_and_claim_city() {
    let backend = LiveHostBackend::with_game_operations(
        1,
        None,
        Some(observe_bridge(json!({"phase": "main_menu"}))),
    );
    let state = backend.get_startup_state().unwrap();
    let allowed = state["allowedTools"]
        .as_array()
        .expect("allowedTools must be an array");
    assert!(
        allowed
            .iter()
            .any(|tool| tool == "simcity_create_sandbox_region"),
        "allowedTools must include simcity_create_sandbox_region: {allowed:?}"
    );
    assert!(
        allowed.iter().any(|tool| tool == "simcity_claim_city"),
        "allowedTools must include simcity_claim_city: {allowed:?}"
    );
}
