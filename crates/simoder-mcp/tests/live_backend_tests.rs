#![forbid(unsafe_code)]

//! Integration tests for [`LiveHostBackend`] filesystem log tailing, runtime state inspection,
//! and Win32 live process module enumeration / checked memory reading.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{GameOperationFn, HostDispatchProvider, LiveHostBackend, LogQuery};

/// A live backend must not report fixture success for unsupported host operations.
#[test]
fn unavailable_live_operations_fail_closed() {
    let backend = LiveHostBackend::new(std::process::id(), None);
    assert!(backend.set_mod_enabled("project-orion", true).is_err());
    assert!(backend.set_mod_enabled("project-orion", false).is_err());
    assert!(backend.export_game_code().is_err());
    assert!(backend.unlock_debug_tools(None, None).is_err());
    assert!(backend.get_bridge_telemetry(None).is_err());
    assert!(
        backend
            .start_session(simoder_mcp::LaunchMode::Continue, None, None)
            .is_err()
    );
    assert!(
        backend
            .start_session(simoder_mcp::LaunchMode::Play, Some("region"), Some("city"))
            .is_err()
    );
    assert_eq!(
        backend.get_capabilities()["result"]["loaderControlReady"],
        false
    );
    assert_eq!(
        backend.get_capabilities()["result"]["gameCodeExportConfigured"],
        false
    );
    assert_eq!(
        backend.get_capabilities()["result"]["openScpExtensions"],
        json!(["simoder_inspect_sldelta"])
    );
}

/// A renderer that cannot produce a current frame returns an error without image content.
#[test]
fn no_frame_is_structured_without_a_fallback_capture() {
    use simoder_mcp::{CallToolResult, McpToolError};
    let bridge: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "capture-frame");
        Err(McpToolError::NoFrame)
    });
    let backend = LiveHostBackend::with_game_operations(std::process::id(), None, Some(bridge));
    let err = backend.capture_window("auto").unwrap_err();
    let result = CallToolResult::error("simcity_capture_window", &err);
    assert!(result.is_error);
    assert_eq!(
        result.structured_content,
        Some(json!({"status": "no_frame"}))
    );
    assert_eq!(result.content.len(), 1);
}

/// Renderer pixels and identity from one host response reach the MCP client together.
#[test]
fn renderer_capture_uses_the_host_frame_and_metadata() {
    let metadata = json!({"captureId":"0000000000000002","width":1,"height":1,
        "capturedAtUnixMs":12,"frameWidth":1,"frameHeight":1,"source":"d3d9_back_buffer"});
    let expected = metadata.clone();
    let bridge: GameOperationFn = Arc::new(move |packet, _| {
        assert_eq!(
            serde_json::from_str::<JsonValue>(packet).unwrap(),
            json!({"op":"capture-frame","target":"game"})
        );
        Ok(json!({"ok":true,"result":{"metadata":metadata,"pngBase64":"fixture-png"}}).to_string())
    });
    let backend = LiveHostBackend::with_game_operations(std::process::id(), None, Some(bridge));
    let (observed, png) = backend.capture_window("game").unwrap();
    assert_eq!(observed, expected);
    assert_eq!(png, "fixture-png");
}

/// Use the scoped renderer when advertised and propagate a failed capture without a legacy retry.
#[test]
fn live_protocol_routes_capture_and_capture_status_to_the_scoped_host() {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };

    let reads: GameOperationFn = Arc::new(|packet, _| {
        assert_eq!(
            serde_json::from_str::<JsonValue>(packet).unwrap(),
            json!({"op":"capabilities"})
        );
        Ok(json!({"ok":true,"result":{
            "contractVersion":1, "moduleLifecycleAbi":2,
            "routes":["capture-frame"], "authorizedRoutes":["operation-status"], "ownedCaptureReceipts":true
        }}).to_string())
    });
    let capture_id = "0000000000000002";
    let backend = LiveHostBackend::with_game_operations(1, None, Some(reads))
        .with_authorized_game_operations(Some(Arc::new(move |_, packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            let result = match packet["op"].as_str() {
                Some("capture-frame") if packet["target"] == "auto" => {
                    json!({"metadata":{"captureId":capture_id},"pngBase64":"fixture-png"})
                }
                Some("capture-frame") if packet["target"] == "game" => {
                    return Err(simoder_mcp::McpToolError::NoFrame);
                }
                Some("capture-status") => {
                    assert_eq!(packet["captureId"], capture_id);
                    json!({"captureId":capture_id,"bindingValid":true})
                }
                op => panic!("unexpected scoped operation {op:?}"),
            };
            Ok(json!({"ok":true,"result":result}).to_string())
        })));
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::default();
    auth.register_full_session("test", "client", "token");
    let engine = McpServerEngine::new(lifecycle, auth, Arc::new(backend));
    let call = |name, arguments| {
        engine.handle_jsonrpc(&json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}
        }), "test", "token").unwrap().unwrap()["result"].clone()
    };
    let capture = call("simcity_capture_window", json!({}));
    assert_eq!(capture["structuredContent"]["captureId"], capture_id);
    assert_eq!(capture["content"][1]["data"], "fixture-png");
    let status = call(
        "simoder_get_game_operation",
        json!({"captureId":capture_id}),
    );
    assert_eq!(status["structuredContent"]["result"]["bindingValid"], true);
    for args in [
        json!({}),
        json!({"captureId":capture_id,"operationId":capture_id}),
    ] {
        assert_eq!(call("simoder_get_game_operation", args)["isError"], true);
    }
    let unavailable = call("simcity_capture_window", json!({"target":"game"}));
    assert_eq!(unavailable["isError"], true);
    assert_eq!(unavailable["structuredContent"]["status"], "no_frame");
}

/// Catalog discovery hides game actions absent from the host's route list.
#[test]
fn live_catalog_only_advertises_host_game_routes() {
    use simoder_mcp::{McpAuthManager, McpServerEngine, NativeMcpLifecycle};

    let bridge: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "capabilities");
        Ok(json!({"ok": true, "result": {"routes": ["observe"]}}).to_string())
    });
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        std::process::id(),
        None,
        Some(bridge),
    ));
    let engine = McpServerEngine::new(
        Arc::new(NativeMcpLifecycle::new()),
        McpAuthManager::new(1),
        backend,
    );
    let tools = engine.list_all_tools();
    assert!(
        tools
            .iter()
            .any(|tool| tool.name == "simcity_get_native_session")
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool.name == "simoder_get_capabilities")
    );
    assert!(!tools.iter().any(|tool| tool.name == "simcity_drag"));
    assert!(!tools.iter().any(|tool| tool.name == "simcity_enter_game"));
}

/// Live v7 actions delegate to Simoder and keep dispatch separate from observation.
#[test]
fn play_uses_a_scoped_load_and_resolves_only_the_exact_game_postcondition() {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };

    let observations = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&observations);
    let reads: GameOperationFn = Arc::new(move |packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        let response = match packet["op"].as_str() {
            Some("capabilities") => json!({"contractVersion":1,"moduleLifecycleAbi":2}),
            Some("regions") => json!({"regions":[{"id":6,"name":"Test","sandbox":true,
                "boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]}),
            Some("observe") => match observed.fetch_add(1, Ordering::SeqCst) {
                0 => json!({"phase":"main_menu","offlineMode":true,"nativeMode":"singlePlayer"}),
                index => {
                    json!({"phase":"city","loadingFinalized":true,"regionId":"6","cityId":"34",
                    "cityUid": if index == 1 { "999" } else { "1026" },
                    "nativeMode": if index == 2 { "multiplayer" } else { "singlePlayer" },
                    "offlineMode": match index { 3 => json!(false), 4 => json!("invalid"), _ => JsonValue::Null }})
                }
            },
            op => panic!("unexpected read {op:?}"),
        };
        Ok(json!({"ok":true,"result":response}).to_string())
    });
    let backend = LiveHostBackend::with_game_operations(1, None, Some(reads))
        .with_authorized_game_operations(Some(Arc::new(|_, packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            if packet["op"] == "move-camera" {
                assert_eq!(packet, json!({"op":"move-camera","x":10.0,"y":50.0,"z":-12.0,"rotate":90.0}));
                return Ok(json!({"ok":true,"result":{"operationId":"0000000100000003",
                    "dispatchState":"returned","result":{"queued":true,"camera":{"position":[0,0,0]}}}}).to_string());
            }
            if packet["op"] == "select-tool" {
                assert_eq!(packet, json!({"op":"select-tool","toolId":9001,"deselect":false,"roadDrawType":1}));
                return Ok(json!({"ok":true,"result":{"operationId":"0000000100000005",
                    "dispatchState":"returned","result":{"queued":true,"selectionConfirmed":null}}}).to_string());
            }
            if packet["op"] == "close-game" {
                assert_eq!(packet, json!({"op":"close-game"}));
                return Ok(json!({"ok":true,"result":{"operationId":"0000000100000007",
                    "dispatchState":"returned","result":{"saved":true,"queued":true}}}).to_string());
            }
            assert_eq!(packet, json!({"op":"load-city","regionId":6,"cityId":34,"cityUid":1026}));
            Ok(json!({"ok":true,"result":{"operationId":"0000000100000002","dispatchState":"returned",
                "result":{"regionId":"6","cityId":"34","cityUid":"1026"}}}).to_string())
        })));
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::default();
    auth.register_full_session("test", "client", "token");
    let engine = McpServerEngine::new(lifecycle, auth, Arc::new(backend));
    let response = engine.handle_jsonrpc(&json!({
        "jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"simcity_start_session","arguments":{"mode":"Play","regionName":"Test","cityName":"City"}}
    }), "test", "token").unwrap().unwrap();
    let result = &response["result"]["structuredContent"]["result"];
    assert_eq!(result["completed"], true);
    assert_eq!(result["observation"]["cityUid"], "1026");
    assert_eq!(result["operationId"], "0000000100000002");
    assert_eq!(observations.load(Ordering::SeqCst), 6);

    let response = engine.handle_jsonrpc(&json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"simcity_move_camera","arguments":{"x":10,"y":50,"z":-12,"rotate":90}}
    }), "test", "token").unwrap().unwrap();
    let movement = &response["result"]["structuredContent"]["result"];
    assert_eq!(movement["operationId"], "0000000100000003");
    assert_eq!(movement["result"]["queued"], true);
    assert_eq!(movement["result"]["camera"]["position"], json!([0, 0, 0]));
    assert!(movement.get("completed").is_none());
    let response = engine.handle_jsonrpc(&json!({
        "jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"simcity_select_tool","arguments":{"toolId":9001,"roadDrawType":"straight"}}
    }), "test", "token").unwrap().unwrap();
    let selection = &response["result"]["structuredContent"]["result"];
    assert_eq!(selection["operationId"], "0000000100000005");
    assert_eq!(selection["result"]["queued"], true);
    assert!(selection["result"]["selectionConfirmed"].is_null());
    let response = engine
        .handle_jsonrpc(
            &json!({
                "jsonrpc":"2.0","id":4,"method":"tools/call",
                "params":{"name":"simcity_close_game","arguments":{}}
            }),
            "test",
            "token",
        )
        .unwrap()
        .unwrap();
    let shutdown = &response["result"]["structuredContent"]["result"];
    assert_eq!(shutdown["operationId"], "0000000100000007");
    assert_eq!(shutdown["result"]["saved"], true);
    assert_eq!(shutdown["result"]["queued"], true);
    assert!(shutdown.get("completed").is_none());
}

/// Recognize an already-loaded exact target without dispatching a game mutation.
#[test]
fn start_session_confirms_only_an_exact_already_loaded_target() {
    let bridge: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        let result = match packet["op"].as_str().unwrap() {
            "regions" => {
                json!({"regions":[{"id":6,"name":"Test","sandbox":true,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]})
            }
            "observe" => {
                json!({"phase":"city","loadingFinalized":true,"nativeMode":"singlePlayer","regionId":"6","cityId":"34","cityUid":"1026"})
            }
            "eval-ui-bridge" => json!({"response":{"id":34,"uid":1026}}),
            operation => panic!("unexpected mutation: {operation}"),
        };
        Ok(json!({"ok":true,"result":result}).to_string())
    });
    let backend = LiveHostBackend::with_game_operations(std::process::id(), None, Some(bridge));
    let play = backend
        .start_session(simoder_mcp::LaunchMode::Play, Some("Test"), Some("City"))
        .unwrap();
    assert_eq!(play["result"]["alreadyActive"], true);
    assert!(
        backend
            .start_session(simoder_mcp::LaunchMode::Continue, None, None)
            .is_ok()
    );
    assert!(
        backend
            .start_session(simoder_mcp::LaunchMode::Play, Some("Test"), Some("Wrong"))
            .is_err()
    );

    let other_bridge: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        let result = match packet["op"].as_str().unwrap() {
            "regions" => {
                json!({"regions":[{"id":6,"name":"Test","sandbox":true,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]})
            }
            "observe" => {
                json!({"phase":"city","loadingFinalized":true,"regionId":"6","cityId":"34","cityUid":"999"})
            }
            operation => panic!("unexpected mutation: {operation}"),
        };
        Ok(json!({"ok":true,"result":result}).to_string())
    });
    let other = LiveHostBackend::with_game_operations(std::process::id(), None, Some(other_bridge));
    assert!(
        other
            .start_session(simoder_mcp::LaunchMode::Play, Some("Test"), Some("City"))
            .is_err()
    );
}

/// Live telemetry forwards the filter and returns the owning UI host's observation.
#[test]
fn live_bridge_telemetry_uses_ui_bridge_without_fixture_data() {
    let bridge: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "bridge-telemetry");
        assert_eq!(packet["channel"], "query");
        Ok(json!({"ok": true, "result": {
            "scope": "eawebkit-javascript-wrappers", "channelFilter": "query",
            "records": [{"channel": "query", "operation": "RegionID"}]
        }})
        .to_string())
    });
    let backend = LiveHostBackend::with_game_operations(std::process::id(), None, Some(bridge));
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
    fs::write(
        dir.path().join("simoder").join("config.toon"),
        "enabled: true\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("simoder").join("state.toon"),
        "enabled[0]:\n",
    )
    .unwrap();
    fs::write(
        mods_dir.join("mod.toml"),
        "schemaVersion = 2\nformat = \"simoder.authoring\"\n\n[metadata]\nid = \"sample.mod\"\nversion = \"1.2.3\"\n",
    )
    .unwrap();

    let backend = LiveHostBackend::new(std::process::id(), Some(dir.path().to_path_buf()));

    let all_logs = backend.get_logs(LogQuery::new(None, 10)).unwrap();
    assert_eq!(all_logs["result"]["lines"].as_array().unwrap().len(), 4);

    let filtered = backend
        .get_logs(LogQuery::new(Some("sample.mod"), 10))
        .unwrap();
    let lines = filtered["result"]["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0]
            .as_str()
            .unwrap()
            .contains("Sample mod initialized")
    );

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
        modules.iter().any(|m| m["name"]
            .as_str()
            .unwrap_or("")
            .eq_ignore_ascii_case("kernel32.dll")),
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
