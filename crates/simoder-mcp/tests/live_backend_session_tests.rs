#![forbid(unsafe_code)]

//! Integration tests for session dispatch, audit logging and external mod tools on [`LiveHostBackend`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{
    GameOperationFn, HostDispatchProvider, LiveHostBackend, NativeSessionOperation,
    NativeSessionRequest, RoadDrawType,
};

#[test]
fn live_backend_dispatches_session_tools_and_builder_commands_through_game_operations() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let mock_js: GameOperationFn = Arc::new(move |packet_json, _timeout_ms| {
        calls_ref.fetch_add(1, Ordering::Relaxed);
        let pkt: JsonValue = serde_json::from_str(packet_json).unwrap();
        let op = pkt["op"].as_str().unwrap_or("");
        let result = match op {
            "observe" => json!({
                "phase": "city",
                "loadingFinalized": true,
                "cityId": "2",
                "cityUid": "300",
                "regionId": "10"
            }),
            "get-build-tools" => json!({
                "selectedToolId": 555,
                "knownCategories": { "roads": 1577763374, "zones": 831766718 },
                "toolsByCategory": { "roads": [{ "toolId": 9001 }] }
            }),
            "select-tool" => panic!("unscoped selection reached the game bridge"),
            "move-camera" => panic!("unscoped camera call reached the game bridge"),
            "eval-ui-bridge" => json!({
                "method": pkt["method"],
                "verb": pkt["verb"],
                "response": { "activeBoxId": "2" }
            }),
            other => json!({ "echoOp": other }),
        };
        Ok(json!({ "ok": true, "operation": op, "result": result }).to_string())
    });

    let backend = LiveHostBackend::with_game_operations(std::process::id(), None, Some(mock_js));

    assert_eq!(
        backend.get_capabilities()["result"]["gameOperationsConfigured"],
        true
    );

    let obs = backend
        .native_session(NativeSessionRequest {
            consent_id: None,
            operation: NativeSessionOperation::Observe,
            region_id: None,
            city_id: None,
            template_id: None,
            name: None,
            argument: None,
            timeout_seconds: 5,
        })
        .unwrap();
    assert_eq!(obs["result"]["result"]["phase"], "city");

    let startup = backend.get_startup_state().unwrap();
    assert_eq!(startup["stage"], "inCity");

    let tools = backend.get_build_tools(Some("roads")).unwrap();
    assert_eq!(
        tools["result"]["toolsByCategory"]["roads"][0]["toolId"],
        9001
    );

    assert!(
        backend
            .select_tool(Some(9001), false, Some(RoadDrawType::Straight))
            .is_err()
    );

    assert!(backend.move_camera(100.0, 0.0, 200.0, Some(90.0)).is_err());

    assert!(
        backend
            .eval_ui_bridge("PostGameCommand", "loadGame/2")
            .is_err()
    );
    let eval = backend
        .eval_ui_bridge("RequestGameData", "activeBoxId")
        .unwrap();
    assert_eq!(eval["result"]["response"]["activeBoxId"], "2");

    let ui_tree = backend
        .inspect_ui_tree(Some(241896001), 3, true, 50)
        .unwrap();
    assert_eq!(ui_tree["result"]["echoOp"], "inspect-ui-tree");

    let dom = backend
        .query_ui_dom("[data-simoder-slot]", 16, true)
        .unwrap();
    assert_eq!(dom["result"]["echoOp"], "query-ui-dom");

    let ui_state = backend.get_ui_state().unwrap();
    assert_eq!(ui_state["result"]["echoOp"], "simoder-ui-state");

    // Full native lifecycle: region templates, sandbox creation, city claim, city load, world inspection.
    let templates = backend
        .native_session(NativeSessionRequest {
            consent_id: None,
            operation: NativeSessionOperation::RegionTemplates,
            region_id: None,
            city_id: None,
            template_id: None,
            name: None,
            argument: None,
            timeout_seconds: 5,
        })
        .unwrap();
    assert_eq!(templates["result"]["result"]["echoOp"], "region-templates");

    let created = backend
        .native_session(NativeSessionRequest {
            consent_id: None,
            operation: NativeSessionOperation::CreateSandboxRegion,
            region_id: None,
            city_id: None,
            template_id: Some(77),
            name: Some("TestSandbox".into()),
            argument: None,
            timeout_seconds: 5,
        })
        .unwrap();
    assert_eq!(
        created["result"]["result"]["echoOp"],
        "create-sandbox-region"
    );

    assert!(calls.load(Ordering::Relaxed) >= 8);
}

#[test]
fn mcp_tools_call_forwards_audit_logs_to_host_logger() {
    use parking_lot::Mutex;
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
        host::{HostLogFn, LiveHostBackend},
    };

    let logs: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let logs_clone = Arc::clone(&logs);
    let logger: HostLogFn = Arc::new(move |level, source, msg| {
        logs_clone
            .lock()
            .push((level.to_string(), source.to_string(), msg.to_string()));
    });

    let backend = Arc::new(
        LiveHostBackend::with_game_operations(std::process::id(), None, None)
            .with_host_log(Some(logger)),
    );
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    let host_api = SdHostApiV2::new(owner);
    assert_eq!(lifecycle.prepare_v2(&host_api), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("sess-log", "client", "tok-log");
    let engine = McpServerEngine::new(lifecycle, auth, backend);

    for (name, arguments) in [
        (
            "simoder_set_mod_enabled",
            json!({"modId": "project-orion", "enabled": true}),
        ),
        ("simoder_export_game_code", json!({})),
        ("simoder_unlock_debug_tools", json!({})),
        ("simoder_get_bridge_telemetry", json!({})),
    ] {
        let req = json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let response = engine
            .handle_jsonrpc(&req, "sess-log", "tok-log")
            .unwrap()
            .unwrap();
        assert_eq!(response["result"]["isError"], true, "{name}: {response}");
    }

    let req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "simoder_get_service_info", "arguments": {} }
    });
    let resp = engine
        .handle_jsonrpc(&req, "sess-log", "tok-log")
        .unwrap()
        .unwrap();
    assert!(resp.to_string().contains("gamePid"));

    let captured = logs.lock();
    assert!(
        captured.iter().any(|(lvl, src, msg)| lvl == "info"
            && src == "simoder-mcp"
            && msg.contains("simoder_get_service_info")),
        "expected MCP tools/call log entry, got: {captured:?}"
    );
    drop(captured);

    let unknown_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "simoder_nonexistent_tool", "arguments": {} }
    });
    let _ = engine
        .handle_jsonrpc(&unknown_req, "sess-log", "tok-log")
        .unwrap();

    let captured = logs.lock();
    assert!(
        captured.iter().any(|(lvl, src, msg)| lvl == "warn"
            && src == "simoder-mcp"
            && msg.contains("simoder_nonexistent_tool")),
        "expected MCP unknown tool warn log entry, got: {captured:?}"
    );
}

#[test]
fn live_backend_discovers_and_invokes_host_external_mod_tools() {
    use simoder_mcp::{
        ExternalModTool, HostExternalToolsBridge, McpAuthManager, McpServerEngine,
        NativeMcpLifecycle, SD_U2A_HOST_VERSION, SdHandle, SdHostApiV2, SdModuleDescriptorV2,
        SdResult, ToolAnnotations, ToolDefinition,
    };

    let tool = ExternalModTool {
        owner_mod_id: "simoder.ui_inspector".to_string(),
        owner_generation: 1,
        definition: ToolDefinition {
            name: "simoder.ui_inspector.get_selection".to_string(),
            description: "Read inspected UI element".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
            output_schema: None,
            annotations: ToolAnnotations::read_only(true),
        },
        required_grants: vec!["session.read".to_string()],
    };
    let tool_clone = tool.clone();
    let bridge = HostExternalToolsBridge {
        list_tools: Arc::new(move || vec![tool_clone.clone()]),
        invoke_tool: Arc::new(|name, args, granted| {
            assert!(
                granted.iter().any(|g| g == "session.read"),
                "expected 'session.read' grant forwarded to host bridge, got: {granted:?}"
            );
            Ok(serde_json::json!({
                "invoked": name,
                "args": args,
                "granted": granted,
                "selector": "#btn-play"
            }))
        }),
    };

    let backend =
        Arc::new(LiveHostBackend::new(std::process::id(), None).with_external_tools(Some(bridge)));
    assert_eq!(
        backend.get_capabilities()["result"]["decoupledModToolsRegistered"],
        1
    );
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let mut desc = SdModuleDescriptorV2::new_for_query();
    assert_eq!(
        lifecycle.query_v2(SD_U2A_HOST_VERSION, &mut desc),
        SdResult::Ok
    );
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    let host = SdHostApiV2::new(owner);
    assert_eq!(lifecycle.prepare_v2(&host), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);

    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("sess-ext", "client", "tok-ext");
    let engine = McpServerEngine::new(lifecycle, auth, backend);

    let list_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    });
    let list_resp = engine
        .handle_jsonrpc(&list_req, "sess-ext", "tok-ext")
        .unwrap()
        .unwrap();
    assert!(
        list_resp
            .to_string()
            .contains("simoder.ui_inspector.get_selection")
    );

    let call_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "simoder.ui_inspector.get_selection",
            "arguments": {"copyToClipboard": false}
        }
    });
    let call_resp = engine
        .handle_jsonrpc(&call_req, "sess-ext", "tok-ext")
        .unwrap()
        .unwrap();
    assert!(call_resp.to_string().contains("#btn-play"));
}

/// Unauthenticated external calls must not consult host tool discovery.
#[test]
fn external_tool_discovery_requires_authentication() {
    use simoder_mcp::{
        HostExternalToolsBridge, McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle,
        SdHostApiV2, SdResult,
    };

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_bridge = Arc::clone(&calls);
    let bridge = HostExternalToolsBridge {
        list_tools: Arc::new(move || {
            calls_for_bridge.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        }),
        invoke_tool: Arc::new(|_, _, _| panic!("unregistered tool must not run")),
    };
    let backend =
        Arc::new(LiveHostBackend::new(std::process::id(), None).with_external_tools(Some(bridge)));
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("session", "client", "token");
    let engine = McpServerEngine::new(lifecycle, auth, backend);
    let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"external.unknown", "arguments":{}}});

    let denied = engine
        .handle_jsonrpc(&request, "session", "wrong")
        .unwrap()
        .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let unknown = engine
        .handle_jsonrpc(&request, "session", "token")
        .unwrap()
        .unwrap();
    assert_eq!(unknown["result"]["isError"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// A read-only diagnostics tool with `requiredGrants: []` is listed and callable once the MCP
/// client has consented; no per-tool grant is needed (DevTools Diagnostics slice 1).
#[test]
fn external_read_only_tool_without_required_grants_needs_only_mcp_consent() {
    use simoder_mcp::{
        ExternalModTool, HostExternalToolsBridge, McpAuthManager, McpServerEngine,
        NativeMcpLifecycle, SD_U2A_HOST_VERSION, SdHandle, SdHostApiV2, SdModuleDescriptorV2,
        SdResult, ToolAnnotations, ToolDefinition,
    };

    let tool = ExternalModTool {
        owner_mod_id: "simoder.diagnostics".to_string(),
        owner_generation: 1,
        definition: ToolDefinition {
            name: "simoder.diagnostics.get_host_status".to_string(),
            description: "Read host diagnostics status.".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
            output_schema: Some(json!({"type": "object", "required": ["available"]})),
            annotations: ToolAnnotations::read_only(true),
        },
        required_grants: vec![],
    };
    let tool_clone = tool.clone();
    let bridge = HostExternalToolsBridge {
        list_tools: Arc::new(move || vec![tool_clone.clone()]),
        invoke_tool: Arc::new(|name, args, granted| {
            assert!(
                granted.is_empty(),
                "diagnostics tools must not require per-tool grants"
            );
            Ok(json!({"available": true, "invoked": name, "args": args}))
        }),
    };
    let backend =
        Arc::new(LiveHostBackend::new(std::process::id(), None).with_external_tools(Some(bridge)));
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let mut desc = SdModuleDescriptorV2::new_for_query();
    assert_eq!(
        lifecycle.query_v2(SD_U2A_HOST_VERSION, &mut desc),
        SdResult::Ok
    );
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    let host = SdHostApiV2::new(owner);
    assert_eq!(lifecycle.prepare_v2(&host), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);

    let mut auth = McpAuthManager::new(1);
    // Explicit MCP consent with zero built-in or custom grants.
    auth.register_session(
        "sess-diag",
        "client-diag",
        "tok-diag",
        true,
        std::iter::empty::<String>(),
    );
    let engine = McpServerEngine::new(lifecycle, auth, backend);

    let list_req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let list_resp = engine
        .handle_jsonrpc(&list_req, "sess-diag", "tok-diag")
        .unwrap()
        .unwrap();
    let listed = list_resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "simoder.diagnostics.get_host_status")
        .expect("external diagnostics tool listed without grants");
    assert_eq!(listed["outputSchema"]["type"], "object");

    let call_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": "simoder.diagnostics.get_host_status", "arguments": {}}
    });
    let call_resp = engine
        .handle_jsonrpc(&call_req, "sess-diag", "tok-diag")
        .unwrap()
        .unwrap();
    assert_eq!(call_resp["result"]["isError"], json!(false));
    assert_eq!(
        call_resp["result"]["structuredContent"]["available"],
        json!(true)
    );
}

/// Denial logging may reenter authentication without waiting for the caller's lock.
#[test]
fn denial_logging_does_not_hold_auth_lock() {
    use parking_lot::Mutex;
    use simoder_mcp::{
        ExternalModTool, HostExternalToolsBridge, McpAuthManager, McpServerEngine,
        NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult, ToolAnnotations, ToolDefinition,
        host::HostLogFn,
    };
    use std::{
        sync::{Weak, mpsc},
        time::Duration,
    };

    let engine_slot: Arc<Mutex<Weak<McpServerEngine>>> = Arc::new(Mutex::new(Weak::new()));
    let engine_for_log = Arc::clone(&engine_slot);
    let unlocked = Arc::new(AtomicUsize::new(0));
    let unlocked_for_log = Arc::clone(&unlocked);
    let logger: HostLogFn = Arc::new(move |_, _, _| {
        let Some(engine) = engine_for_log.lock().upgrade() else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            engine.with_auth_mut(|_| ());
            let _ = sender.send(());
        });
        if receiver.recv_timeout(Duration::from_secs(2)).is_ok() {
            unlocked_for_log.fetch_add(1, Ordering::SeqCst);
        }
    });
    let tool = ExternalModTool {
        owner_mod_id: "test.mod".to_string(),
        owner_generation: 1,
        definition: ToolDefinition {
            name: "test.external".to_string(),
            description: "Test external authorization".to_string(),
            input_schema: json!({"type":"object"}),
            output_schema: None,
            annotations: ToolAnnotations::read_only(true),
        },
        required_grants: vec!["mods.control".to_string()],
    };
    let bridge = HostExternalToolsBridge {
        list_tools: Arc::new(move || vec![tool.clone()]),
        invoke_tool: Arc::new(|_, _, _| panic!("denied tool must not run")),
    };
    let backend = Arc::new(
        LiveHostBackend::new(std::process::id(), None)
            .with_external_tools(Some(bridge))
            .with_host_log(Some(logger)),
    );
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::new(1);
    auth.register_session(
        "session",
        "client",
        "token",
        true,
        ["session.read".to_string()],
    );
    let engine = Arc::new(McpServerEngine::new(lifecycle, auth, backend));
    *engine_slot.lock() = Arc::downgrade(&engine);

    for (name, token) in [
        ("simoder_get_service_info", "wrong"),
        ("test.external", "wrong"),
        ("test.external", "token"),
    ] {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":name, "arguments":{}}});
        let response = engine
            .handle_jsonrpc(&request, "session", token)
            .unwrap()
            .unwrap();
        assert_eq!(response["result"]["isError"], true);
    }
    assert_eq!(unlocked.load(Ordering::SeqCst), 3);
}
