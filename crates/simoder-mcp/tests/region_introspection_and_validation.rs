#![forbid(unsafe_code)]

//! Integration tests for read-only region runtime introspection, single-source Schema 4
//! validation pass-through, and region/claim metadata.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{
    GameOperationFn, LiveHostBackend, McpAuthManager, McpServerEngine, McpToolError,
    NativeMcpLifecycle, SdHandle, SdHostApiV2,
};

/// Build a `GameOperationFn` that records every packet it receives and answers each `op` with the
/// matching entry from `responses`; unknown operations fail loudly.
fn recording_bridge(
    captured: Arc<std::sync::Mutex<Vec<JsonValue>>>,
    responses: JsonValue,
) -> GameOperationFn {
    Arc::new(move |request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
        let op = parsed
            .get("op")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_string();
        captured.lock().expect("capture mutex").push(parsed);
        match responses.get(&op) {
            Some(JsonValue::String(message)) => Err(McpToolError::public(message.clone())),
            Some(answer) => Ok(json!({"ok": true, "result": answer}).to_string()),
            None => Err(McpToolError::public(format!("unexpected op: {op}"))),
        }
    })
}

/// Construct an admitted [`McpServerEngine`] bound to `backend` with a read-only
/// (`session.read` only) test session.
fn read_only_engine(backend: Arc<LiveHostBackend>) -> McpServerEngine {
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
    let mut auth = McpAuthManager::new(1);
    auth.register_session("sess", "client", "tok", true, ["session.read".to_string()]);
    McpServerEngine::new(lifecycle, auth, backend)
}

/// Invoke `tool` with `arguments` through the JSON-RPC `tools/call` path and return the `result`
/// object of the response.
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

/// AC-1: `simcity_get_region_runtime` forwards the sample coordinates verbatim and preserves the
/// host snapshot, while a half-pair sample is rejected before reaching the host.
#[test]
fn region_runtime_passes_sample_coordinates_and_preserves_host_snapshot() {
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let snapshot = json!({
        "profile": {"name": "superflat", "schema": 4},
        "zoningGrid": {"width": 64, "height": 64},
        "shaderIsolation0469A3F7": {"isolated": true},
        "heightBuffers": {
            "available": true,
            "physicsBuffer": {"heightMeters": 12.5},
            "f0OriginalBuffer": {"heightMeters": 13.25},
            "waterLevel": {"waterLevelMeters": 10.0, "planeModel": "per-city-scalar"}
        },
        "elevationSample": {
            "physicsHeightMeters": 12.5,
            "f0OriginalHeightMeters": 13.25,
            "isUnderwaterPhysics": false
        }
    });
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(recording_bridge(
            Arc::clone(&captured),
            json!({"region-runtime": snapshot.clone()}),
        )),
    ));
    let engine = read_only_engine(backend);

    let result = call_tool(
        &engine,
        "simcity_get_region_runtime",
        json!({"sampleX": 128.5, "sampleY": -64.0}),
    );
    assert_eq!(result["isError"], false);
    let packets = captured.lock().expect("capture mutex").clone();
    assert_eq!(packets.len(), 1, "exactly one host packet expected");
    let packet = &packets[0];
    assert_eq!(packet["op"], "region-runtime");
    assert_eq!(packet["sampleX"], 128.5);
    assert_eq!(packet["sampleY"], -64.0);
    let structured = &result["structuredContent"];
    assert_eq!(structured["profile"], snapshot["profile"]);
    assert_eq!(structured["zoningGrid"], snapshot["zoningGrid"]);
    assert_eq!(
        structured["shaderIsolation0469A3F7"],
        snapshot["shaderIsolation0469A3F7"]
    );
    assert_eq!(structured["heightBuffers"]["available"], true);
    assert_eq!(
        structured["heightBuffers"]["physicsBuffer"]["heightMeters"],
        snapshot["heightBuffers"]["physicsBuffer"]["heightMeters"]
    );
    assert_eq!(
        structured["heightBuffers"]["f0OriginalBuffer"]["heightMeters"],
        snapshot["heightBuffers"]["f0OriginalBuffer"]["heightMeters"]
    );
    assert_eq!(
        structured["heightBuffers"]["waterLevel"]["waterLevelMeters"],
        snapshot["heightBuffers"]["waterLevel"]["waterLevelMeters"]
    );
    assert_eq!(
        structured["heightBuffers"]["waterLevel"]["planeModel"],
        "per-city-scalar"
    );
    assert_eq!(
        structured["elevationSample"]["physicsHeightMeters"],
        snapshot["elevationSample"]["physicsHeightMeters"]
    );
    assert_eq!(
        structured["elevationSample"]["f0OriginalHeightMeters"],
        snapshot["elevationSample"]["f0OriginalHeightMeters"]
    );
    assert_eq!(
        structured["elevationSample"]["isUnderwaterPhysics"],
        snapshot["elevationSample"]["isUnderwaterPhysics"]
    );

    let before = captured.lock().expect("capture mutex").len();
    let rejected = call_tool(
        &engine,
        "simcity_get_region_runtime",
        json!({"sampleX": 10.0}),
    );
    assert_eq!(rejected["isError"], true);
    assert_eq!(
        captured.lock().expect("capture mutex").len(),
        before,
        "half-pair sample must be rejected before reaching the host"
    );
}

/// AC-2: `simcity_get_diagnostics` exposes `regionRuntime` when the host answers the route and
/// falls back to `host-route-unavailable` when the host rejects it.
#[test]
fn diagnostics_exposes_region_runtime_and_falls_back_cleanly_on_older_hosts() {
    let runtime = json!({
        "available": true,
        "profile": {"name": "superflat"},
        "zoningGrid": {"width": 64, "height": 64},
        "shaderIsolation0469A3F7": {"isolated": true},
        "heightBuffers": {"available": false}
    });
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(recording_bridge(
            Arc::clone(&captured),
            json!({
                "observe": {"phase": "city"},
                "capabilities": {"contractVersion": 1, "routes": ["observe", "region-runtime"]},
                "region-runtime": runtime.clone()
            }),
        )),
    ));
    let engine = read_only_engine(backend);
    let result = call_tool(&engine, "simcity_get_diagnostics", json!({}));
    assert_eq!(result["isError"], false);
    assert_eq!(
        result["structuredContent"]["regionRuntime"]["available"],
        true
    );

    let older_captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let older_backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(recording_bridge(
            Arc::clone(&older_captured),
            json!({
                "observe": {"phase": "city"},
                "capabilities": {"contractVersion": 1, "routes": ["observe"]},
                "region-runtime": "region-runtime route is unavailable on this host"
            }),
        )),
    ));
    let older_engine = read_only_engine(older_backend);
    let fallback = call_tool(&older_engine, "simcity_get_diagnostics", json!({}));
    assert_eq!(fallback["isError"], false);
    assert_eq!(
        fallback["structuredContent"]["regionRuntime"],
        json!({"available": false, "reason": "host-route-unavailable"})
    );
}

/// AC-3: `simoder_validate_region_mod` forwards the exact `region-validate` packet and returns the
/// host's rule findings verbatim without duplicating validation logic.
#[test]
fn validate_region_mod_forwards_mod_id_and_returns_exact_host_rule_findings() {
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let findings = json!({
        "findings": [
            {
                "rule": "schema4.region.template",
                "location": "region.templateId",
                "message": "templateId must reference a Schema 4 template"
            }
        ]
    });
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(recording_bridge(
            Arc::clone(&captured),
            json!({"region-validate": findings.clone()}),
        )),
    ));
    let engine = read_only_engine(backend);
    let result = call_tool(
        &engine,
        "simoder_validate_region_mod",
        json!({"modId": "simoder.schema4-superflat"}),
    );
    assert_eq!(result["isError"], false);
    let packets = captured.lock().expect("capture mutex").clone();
    assert_eq!(packets.len(), 1, "exactly one host packet expected");
    assert_eq!(
        packets[0],
        json!({"op": "region-validate", "modId": "simoder.schema4-superflat"})
    );
    assert_eq!(
        result["structuredContent"]["findings"],
        findings["findings"]
    );
}

/// AC-4: `simcity_get_region_metadata` omits `template` when absent, forwards it when supplied,
/// and surfaces the ModSettings storage metadata.
#[test]
fn region_metadata_forwards_optional_template_without_nulls_and_surfaces_deferred_mod_settings() {
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let metadata = json!({
        "claimTemplates": [{"id": "4096", "name": "Superflat", "deposit": 250000}],
        "modSettings": {"available": true, "storageDir": "simoder/mod-settings", "format": "toon"}
    });
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(recording_bridge(
            Arc::clone(&captured),
            json!({"region-metadata": metadata.clone()}),
        )),
    ));
    let engine = read_only_engine(backend);

    let without_template = call_tool(&engine, "simcity_get_region_metadata", json!({}));
    assert_eq!(without_template["isError"], false);
    let packets = captured.lock().expect("capture mutex").clone();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0]["op"], "region-metadata");
    assert!(
        packets[0].get("template").is_none(),
        "template key must be absent when not supplied: {}",
        packets[0]
    );
    assert_eq!(
        without_template["structuredContent"]["claimTemplates"],
        metadata["claimTemplates"]
    );
    assert_eq!(
        without_template["structuredContent"]["modSettings"]["available"],
        true
    );
    assert_eq!(
        without_template["structuredContent"]["modSettings"]["storageDir"],
        "simoder/mod-settings"
    );
    assert_eq!(
        without_template["structuredContent"]["modSettings"]["format"],
        "toon"
    );

    let with_template = call_tool(
        &engine,
        "simcity_get_region_metadata",
        json!({"template": "superflat"}),
    );
    assert_eq!(with_template["isError"], false);
    let packets = captured.lock().expect("capture mutex").clone();
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[1]["op"], "region-metadata");
    assert_eq!(packets[1]["template"], "superflat");
    assert_eq!(
        with_template["structuredContent"]["modSettings"]["available"],
        true
    );
}

/// AC-5: `simoder_get_mod_settings` is read-only (`session.read` only), forwards the exact
/// `mod-settings-get` packet, returns the host payload verbatim, and rejects an empty `modId`.
#[test]
fn mod_settings_get_is_read_only_and_forwards_exact_host_route() {
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let host_payload = json!({
        "modId": "simoder.test",
        "settings": {"difficulty": "hard", "seed": 42},
        "exists": true
    });
    let backend = Arc::new(LiveHostBackend::with_game_operations(
        1,
        None,
        Some(recording_bridge(
            Arc::clone(&captured),
            json!({"mod-settings-get": host_payload.clone()}),
        )),
    ));
    let engine = read_only_engine(backend);

    let result = call_tool(
        &engine,
        "simoder_get_mod_settings",
        json!({"modId": "simoder.test"}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let packets = captured.lock().expect("capture mutex").clone();
    assert_eq!(packets.len(), 1, "exactly one host packet expected");
    assert_eq!(
        packets[0],
        json!({"op": "mod-settings-get", "modId": "simoder.test"})
    );
    assert_eq!(result["structuredContent"], host_payload);

    let before = captured.lock().expect("capture mutex").len();
    let rejected = call_tool(&engine, "simoder_get_mod_settings", json!({"modId": ""}));
    assert_eq!(rejected["isError"], true);
    assert_eq!(
        captured.lock().expect("capture mutex").len(),
        before,
        "empty modId must be rejected before reaching the host"
    );
}

/// AC-6: `simoder_set_mod_settings` and `simoder_reset_mod_settings` require `session.mutate` and
/// dispatch through the owner-bound permit callback with the negotiated semantic v7 contract.
#[test]
fn mod_settings_set_and_reset_require_session_mutate_and_owner_bound_contract() {
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let responses = json!({
        "capabilities": {
            "contractVersion": 1,
            "moduleLifecycleAbi": 2,
            "routes": ["mod-settings-get"],
            "authorizedRoutes": ["mod-settings-set", "mod-settings-reset"],
            "operations": [
                {"operation": "mod-settings-get", "ready": true},
                {"operation": "mod-settings-set", "ready": true},
                {"operation": "mod-settings-reset", "ready": true}
            ],
            "ownedCaptureReceipts": true
        },
        "mod-settings-set": {"modId": "simoder.test", "written": true},
        "mod-settings-reset": {"modId": "simoder.test", "removed": true}
    });
    let authorized_calls = Arc::new(AtomicUsize::new(0));
    let authorized_counter = Arc::clone(&authorized_calls);
    let captured_auth = Arc::clone(&captured);
    let captured_plain = Arc::clone(&captured);
    let responses_auth = responses.clone();
    let authorized_bridge: GameOperationFn = Arc::new(move |request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
        let op = parsed
            .get("op")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_string();
        if op != "capabilities" {
            captured_plain.lock().expect("capture mutex").push(parsed);
        }
        match responses.get(&op) {
            Some(answer) => Ok(json!({"ok": true, "result": answer}).to_string()),
            None => Err(McpToolError::public(format!("unexpected op: {op}"))),
        }
    });
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(1, None, Some(authorized_bridge))
            .with_authorized_game_operations(Some(Arc::new(
                move |_permit, request: &str, _timeout_ms: u32| {
                    authorized_counter.fetch_add(1, Ordering::SeqCst);
                    let parsed: JsonValue = serde_json::from_str(request)
                        .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
                    let op = parsed
                        .get("op")
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default()
                        .to_string();
                    captured_auth.lock().expect("capture mutex").push(parsed);
                    match responses_auth.get(&op) {
                        Some(answer) => Ok(json!({"ok": true, "result": answer}).to_string()),
                        None => Err(McpToolError::public(format!("unexpected op: {op}"))),
                    }
                },
            ))),
    );

    // 1. Without `session.mutate`, both mutating ModSettings tools are refused with zero host calls.
    let read_only = read_only_engine(Arc::clone(&backend));
    for (tool, arguments) in [
        (
            "simoder_set_mod_settings",
            json!({"modId": "simoder.test", "values": {"difficulty": "hard"}, "merge": true}),
        ),
        (
            "simoder_reset_mod_settings",
            json!({"modId": "simoder.test"}),
        ),
    ] {
        let denied = call_tool(&read_only, tool, arguments);
        assert_eq!(
            denied["isError"], true,
            "{tool} must require session.mutate"
        );
        assert!(
            denied["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("missing required permission grant 'session.mutate'"),
            "{denied}"
        );
    }
    assert!(
        captured.lock().expect("capture mutex").is_empty(),
        "refused mutations must never reach the host"
    );

    // 2. With `session.mutate`, both dispatch through the owner-bound permit callback.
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
    let mut auth = McpAuthManager::new(1);
    auth.register_session(
        "sess",
        "client",
        "tok",
        true,
        ["session.read".to_string(), "session.mutate".to_string()],
    );
    let engine = McpServerEngine::new(lifecycle, auth, backend);

    let set_result = call_tool(
        &engine,
        "simoder_set_mod_settings",
        json!({"modId": "simoder.test", "values": {"difficulty": "hard"}, "merge": true}),
    );
    assert_eq!(set_result["isError"], false, "{set_result}");
    let reset_result = call_tool(
        &engine,
        "simoder_reset_mod_settings",
        json!({"modId": "simoder.test"}),
    );
    assert_eq!(reset_result["isError"], false, "{reset_result}");

    let packets = captured.lock().expect("capture mutex").clone();
    assert_eq!(packets.len(), 2, "one packet per mutation: {packets:?}");
    assert_eq!(
        packets[0],
        json!({"op": "mod-settings-set", "modId": "simoder.test", "values": {"difficulty": "hard"}, "merge": true})
    );
    assert_eq!(
        packets[1],
        json!({"op": "mod-settings-reset", "modId": "simoder.test"})
    );
    assert_eq!(authorized_calls.load(Ordering::SeqCst), 2);
}

/// Guard that the read-only session never needs `session.mutate` for these introspection tools.
#[test]
fn introspection_tools_do_not_require_session_mutate() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let bridge: GameOperationFn = Arc::new(move |request: &str, _timeout_ms: u32| {
        counter.fetch_add(1, Ordering::SeqCst);
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|e| McpToolError::public(format!("bad request: {e}")))?;
        match parsed.get("op").and_then(JsonValue::as_str) {
            Some("region-runtime") => Ok(
                json!({"ok": true, "result": {"heightBuffers": {"available": false}}}).to_string(),
            ),
            other => Err(McpToolError::public(format!("unexpected op: {other:?}"))),
        }
    });
    let backend = Arc::new(LiveHostBackend::with_game_operations(1, None, Some(bridge)));
    let engine = read_only_engine(backend);
    let result = call_tool(
        &engine,
        "simcity_get_region_runtime",
        json!({"sampleX": 1.0, "sampleY": 2.0}),
    );
    assert_eq!(result["isError"], false);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
