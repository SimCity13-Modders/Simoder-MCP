#![forbid(unsafe_code)]

//! Integration tests for [`LiveHostBackend`] filesystem log tailing, runtime state inspection,
//! and Win32 live process module enumeration / checked memory reading.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{
    HostDispatchProvider, LiveHostBackend, NativeSessionOperation, NativeSessionRequest,
    RoadDrawType, UiJsEvalFn,
};

/// A live backend must not report fixture success for unsupported host operations.
#[test]
fn unavailable_live_operations_fail_closed() {
    let backend = LiveHostBackend::new(std::process::id(), None);
    assert!(backend.set_mod_enabled("project-orion", true).is_err());
    assert!(backend.set_mod_enabled("project-orion", false).is_err());
    assert!(backend.export_game_code().is_err());
    assert!(backend.unlock_debug_tools(None, None).is_err());
    assert!(backend.get_bridge_telemetry(None).is_err());
    assert!(backend.start_session(simoder_mcp::LaunchMode::Continue, None, None).is_err());
    assert!(backend.start_session(simoder_mcp::LaunchMode::Play, Some("region"), Some("city")).is_err());
    assert_eq!(backend.get_capabilities()["result"]["loaderControlReady"], false);
    assert_eq!(backend.get_capabilities()["result"]["gameCodeExportConfigured"], false);
    assert_eq!(backend.get_capabilities()["result"]["openScpExtensions"], json!(["simoder_inspect_sldelta"]));
}

/// @summary Recognize an already-loaded exact target without dispatching a game mutation.
#[test]
fn start_session_confirms_only_an_exact_already_loaded_target() {
    let bridge: UiJsEvalFn = Arc::new(|_, packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        let result = match packet["op"].as_str().unwrap() {
            "regions" => json!({"regions":[{"id":6,"name":"Test","sandbox":true,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]}),
            "observe" => json!({"phase":"city","loadingFinalized":true,"regionId":"6","cityId":"34","cityUid":"1026"}),
            "eval-ui-bridge" => json!({"response":{"id":34,"uid":1026}}),
            operation => panic!("unexpected mutation: {operation}"),
        };
        Ok(json!({"ok":true,"result":result}).to_string())
    });
    let backend = LiveHostBackend::with_js_bridge(std::process::id(), None, Some(bridge));
    let play = backend.start_session(simoder_mcp::LaunchMode::Play, Some("Test"), Some("City")).unwrap();
    assert_eq!(play["result"]["alreadyActive"], true);
    assert!(backend.start_session(simoder_mcp::LaunchMode::Continue, None, None).is_ok());
    assert!(backend.start_session(simoder_mcp::LaunchMode::Play, Some("Test"), Some("Wrong")).is_err());

    let other_bridge: UiJsEvalFn = Arc::new(|_, packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        let result = match packet["op"].as_str().unwrap() {
            "regions" => json!({"regions":[{"id":6,"name":"Test","sandbox":true,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]}),
            "observe" => json!({"phase":"city","loadingFinalized":true,"regionId":"6","cityId":"34","cityUid":"999"}),
            operation => panic!("unexpected mutation: {operation}"),
        };
        Ok(json!({"ok":true,"result":result}).to_string())
    });
    let other = LiveHostBackend::with_js_bridge(std::process::id(), None, Some(other_bridge));
    assert!(other.start_session(simoder_mcp::LaunchMode::Play, Some("Test"), Some("City")).is_err());
}

/// @summary Live telemetry forwards the filter and returns the owning UI host's observation.
#[test]
fn live_bridge_telemetry_uses_ui_bridge_without_fixture_data() {
    let bridge: UiJsEvalFn = Arc::new(|_, packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "bridge-telemetry");
        assert_eq!(packet["channel"], "query");
        Ok(json!({"ok": true, "result": {
            "scope": "eawebkit-javascript-wrappers", "channelFilter": "query",
            "records": [{"channel": "query", "operation": "RegionID"}]
        }}).to_string())
    });
    let backend = LiveHostBackend::with_js_bridge(std::process::id(), None, Some(bridge));
    let actual = backend.get_bridge_telemetry(Some("query")).unwrap();
    assert_eq!(actual["result"]["scope"], "eawebkit-javascript-wrappers");
    assert_eq!(actual["result"]["records"][0]["operation"], "RegionID");
}

#[test]
fn live_backend_reads_real_logs_and_runtime_state_from_game_root() {
    let dir = tempfile::tempdir().unwrap();
    let logs_dir = dir.path().join("simoder").join("logs");
    let mods_dir = dir.path().join("mods").join("sample.mod");
    fs::create_dir_all(&logs_dir).unwrap();
    fs::create_dir_all(&mods_dir).unwrap();

    fs::write(
        logs_dir.join("sc13modloader.log"),
        "[10:00:00] [LOADER] [simoder-d3d9] [INFO] Boot OK\n\
         [10:00:01] [MOD] [sample.mod] [INFO] Sample mod initialized\n\
         [10:00:01] [MOD] [other.mod] [INFO] mentions sample.mod without owning it\n\
         [10:00:02] [MOD] [other.mod] [WARN] Other warning\n",
    )
    .unwrap();
    fs::write(dir.path().join("simoder").join("config.toon"), "enabled: true\n").unwrap();
    fs::write(dir.path().join("simoder").join("state.toon"), "enabled[0]:\n").unwrap();
    fs::write(
        mods_dir.join("mod.toml"),
        "schemaVersion = 2\nformat = \"simoder.authoring\"\n\n[metadata]\nid = \"sample.mod\"\nversion = \"1.2.3\"\n",
    )
    .unwrap();

    let backend = LiveHostBackend::new(std::process::id(), Some(dir.path().to_path_buf()));

    let all_logs = backend.get_logs(None, 10).unwrap();
    assert_eq!(all_logs["result"]["lines"].as_array().unwrap().len(), 4);

    let filtered = backend.get_logs(Some("sample.mod"), 10).unwrap();
    let lines = filtered["result"]["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].as_str().unwrap().contains("Sample mod initialized"));

    let runtime_state = backend.get_runtime_state().unwrap();
    assert_eq!(runtime_state["result"]["available"], false);
    assert_eq!(runtime_state["result"]["fresh"], false);
    let mods = runtime_state["result"]["snapshot"]["discoveredMods"]
        .as_array()
        .unwrap();
    assert_eq!(mods.len(), 1);
    assert_eq!(mods[0]["id"], "sample.mod");
    assert_eq!(mods[0]["version"], "1.2.3");
}

#[cfg(windows)]
#[test]
fn live_backend_enumerates_current_process_modules_and_reads_checked_memory() {
    let backend = LiveHostBackend::new(std::process::id(), None);

    let modules_res = backend.get_game_modules().unwrap();
    let modules = modules_res["result"]["modules"].as_array().unwrap();
    assert!(!modules.is_empty());
    assert!(
        modules
            .iter()
            .any(|m| m["name"].as_str().unwrap_or("").eq_ignore_ascii_case("kernel32.dll")),
        "Expected kernel32.dll among live process modules"
    );

    let sentinel: [u8; 4] = [0xDE, 0xAD, 0xBE, 0xEF];
    let addr = format!("0x{:X}", sentinel.as_ptr() as usize);
    let mem = backend.read_game_memory(&addr, 4).unwrap();
    assert_eq!(mem["hex"], "deadbeef");
    assert_eq!(mem["length"], 4);

    // Null / invalid memory read must fail cleanly without panicking or crashing.
    assert!(backend.read_game_memory("0x0", 4).is_err());
}

#[test]
fn live_backend_dispatches_session_tools_and_builder_commands_through_js_bridge() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let mock_js: UiJsEvalFn = Arc::new(move |_script, packet_json, _timeout_ms| {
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
            "select-tool" => json!({
                "requestedToolId": pkt["toolId"],
                "selectedToolId": pkt["toolId"],
                "roadDrawType": pkt["roadDrawType"]
            }),
            "move-camera" => json!({
                "moved": true,
                "command": "camera/immediate/true/move/100, 0, 200/rotate/90"
            }),
            "eval-ui-bridge" => json!({
                "method": pkt["method"],
                "verb": pkt["verb"],
                "response": { "activeBoxId": "2" }
            }),
            other => json!({ "echoOp": other }),
        };
        Ok(json!({ "ok": true, "operation": op, "result": result }).to_string())
    });

    let backend = LiveHostBackend::with_js_bridge(std::process::id(), None, Some(mock_js));

    assert_eq!(
        backend.get_capabilities()["result"]["eawebkitSemanticBridgeReady"],
        true
    );

    let obs = backend
        .native_session(NativeSessionRequest {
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
    assert_eq!(tools["result"]["toolsByCategory"]["roads"][0]["toolId"], 9001);

    let selected = backend
        .select_tool(Some(9001), false, Some(RoadDrawType::Straight))
        .unwrap();
    assert_eq!(selected["result"]["selectedToolId"], 9001);
    assert_eq!(selected["result"]["roadDrawType"], 1);

    let cam = backend.move_camera(100.0, 0.0, 200.0, Some(90.0)).unwrap();
    assert_eq!(cam["result"]["moved"], true);

    let eval = backend
        .eval_ui_bridge("RequestGameData", "activeBoxId")
        .unwrap();
    assert_eq!(eval["result"]["response"]["activeBoxId"], "2");

    let ui_tree = backend.inspect_ui_tree(Some(241896001), 3, true, 50).unwrap();
    assert_eq!(ui_tree["result"]["echoOp"], "inspect-ui-tree");

    let dom = backend.query_ui_dom("[data-simoder-slot]", 16, true).unwrap();
    assert_eq!(dom["result"]["echoOp"], "query-ui-dom");

    let ui_state = backend.get_ui_state().unwrap();
    assert_eq!(ui_state["result"]["echoOp"], "simoder-ui-state");

    // Full native lifecycle: region templates, sandbox creation, city claim, city load, world inspection.
    let templates = backend
        .native_session(NativeSessionRequest {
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
        LiveHostBackend::with_js_bridge(std::process::id(), None, None).with_host_log(Some(logger)),
    );
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle { slot: 1, generation: 1 };
    let host_api = SdHostApiV2::new(owner);
    assert_eq!(lifecycle.prepare_v2(&host_api), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("sess-log", "client", "tok-log");
    let engine = McpServerEngine::new(lifecycle, auth, backend);

    for (name, arguments) in [
        ("simoder_set_mod_enabled", json!({"modId": "project-orion", "enabled": true})),
        ("simoder_export_game_code", json!({})),
        ("simoder_unlock_debug_tools", json!({})),
        ("simoder_get_bridge_telemetry", json!({})),
    ] {
        let req = json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let response = engine.handle_jsonrpc(&req, "sess-log", "tok-log").unwrap().unwrap();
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
        captured
            .iter()
            .any(|(lvl, src, msg)| lvl == "info" && src == "simoder-mcp" && msg.contains("simoder_get_service_info")),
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
        captured
            .iter()
            .any(|(lvl, src, msg)| lvl == "warn" && src == "simoder-mcp" && msg.contains("simoder_nonexistent_tool")),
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

    let backend = Arc::new(LiveHostBackend::new(std::process::id(), None).with_external_tools(Some(bridge)));
    assert_eq!(backend.get_capabilities()["result"]["decoupledModToolsRegistered"], 1);
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let mut desc = SdModuleDescriptorV2::new_for_query();
    assert_eq!(lifecycle.query_v2(SD_U2A_HOST_VERSION, &mut desc), SdResult::Ok);
    let owner = SdHandle { slot: 1, generation: 1 };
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
    assert!(list_resp.to_string().contains("simoder.ui_inspector.get_selection"));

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
    use simoder_mcp::{HostExternalToolsBridge, McpAuthManager, McpServerEngine,
        NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult};

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_bridge = Arc::clone(&calls);
    let bridge = HostExternalToolsBridge {
        list_tools: Arc::new(move || {
            calls_for_bridge.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        }),
        invoke_tool: Arc::new(|_, _, _| panic!("unregistered tool must not run")),
    };
    let backend = Arc::new(LiveHostBackend::new(std::process::id(), None).with_external_tools(Some(bridge)));
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle { slot: 1, generation: 1 };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("session", "client", "token");
    let engine = McpServerEngine::new(lifecycle, auth, backend);
    let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"external.unknown", "arguments":{}}});

    let denied = engine.handle_jsonrpc(&request, "session", "wrong").unwrap().unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let unknown = engine.handle_jsonrpc(&request, "session", "token").unwrap().unwrap();
    assert_eq!(unknown["result"]["isError"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Denial logging may reenter authentication without waiting for the caller's lock.
#[test]
fn denial_logging_does_not_hold_auth_lock() {
    use parking_lot::Mutex;
    use simoder_mcp::{ExternalModTool, HostExternalToolsBridge, McpAuthManager, McpServerEngine,
        NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult, ToolAnnotations, ToolDefinition,
        host::HostLogFn};
    use std::{sync::{Weak, mpsc}, time::Duration};

    let engine_slot: Arc<Mutex<Weak<McpServerEngine>>> = Arc::new(Mutex::new(Weak::new()));
    let engine_for_log = Arc::clone(&engine_slot);
    let unlocked = Arc::new(AtomicUsize::new(0));
    let unlocked_for_log = Arc::clone(&unlocked);
    let logger: HostLogFn = Arc::new(move |_, _, _| {
        let Some(engine) = engine_for_log.lock().upgrade() else { return };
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
    let backend = Arc::new(LiveHostBackend::new(std::process::id(), None)
        .with_external_tools(Some(bridge)).with_host_log(Some(logger)));
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle { slot: 1, generation: 1 };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::new(1);
    auth.register_session("session", "client", "token", true, ["session.read".to_string()]);
    let engine = Arc::new(McpServerEngine::new(lifecycle, auth, backend));
    *engine_slot.lock() = Arc::downgrade(&engine);

    for (name, token) in [("simoder_get_service_info", "wrong"),
        ("test.external", "wrong"), ("test.external", "token")] {
        let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":name, "arguments":{}}});
        let response = engine.handle_jsonrpc(&request, "session", token).unwrap().unwrap();
        assert_eq!(response["result"]["isError"], true);
    }
    assert_eq!(unlocked.load(Ordering::SeqCst), 3);
}
