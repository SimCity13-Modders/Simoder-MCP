#![forbid(unsafe_code)]

//! Integration tests for the consent-gated `simcity_load_city` retry flow.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{GameOperationFn, LiveHostBackend};

/// A pending host consent becomes `result.pendingConsent`; retrying the same tool call
/// with `consentId` polls while pending and dispatches once when allowed. No internal auto-retry.
#[test]
fn load_city_pending_consent_polls_then_dispatches_once_without_auto_retry() {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };

    let receipt = json!({
        "consentId": "c1", "state": "pending", "action": "load",
        "regionId": 6, "cityId": 34, "cityUid": 1026,
        "regionName": "Test", "cityName": "City", "requester": "MCP / DevTools",
        "reason": "outside configured scope", "scope": "none",
        "deadlineUnix": 1_765_800_120_u64, "remainingMs": 120_000,
        "decisionReason": null, "revokedReason": null
    });
    let reads: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        let result = match packet["op"].as_str() {
            Some("capabilities") => json!({"contractVersion":1,"moduleLifecycleAbi":2}),
            Some("observe") => json!({
                "phase":"city","loadingFinalized":true,"regionId":"6","cityId":"34",
                "cityUid":"1026","nativeMode":"singlePlayer"
            }),
            Some(other) => panic!("unexpected read {other:?}"),
            None => panic!("unexpected read packet {packet}"),
        };
        Ok(json!({"ok":true,"result":result}).to_string())
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::<JsonValue>::new()));
    let callback_calls = Arc::clone(&calls);
    let callback_seen = Arc::clone(&seen);
    let pending = receipt.clone();
    let backend = LiveHostBackend::with_game_operations(1, None, Some(reads))
        .with_authorized_game_operations(Some(Arc::new(move |_, packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            assert_eq!(packet["op"], "load-city");
            callback_seen.lock().unwrap().push(packet.clone());
            let call = callback_calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                assert!(packet.get("consentId").is_none());
                return Err(simoder_mcp::McpToolError::public(pending.to_string()));
            }
            assert_eq!(packet["consentId"], "c1");
            if call == 1 {
                // Still pending: the retry returns the same receipt, no dispatch.
                return Err(simoder_mcp::McpToolError::public(pending.to_string()));
            }
            Ok(json!({"ok":true,"result":{"operationId":"0000000100000002",
                "dispatchState":"returned","result":{"regionId":"6","cityId":"34","cityUid":"1026"}}})
                .to_string())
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

    let call = |id: u64, args: JsonValue| {
        engine
            .handle_jsonrpc(
                &json!({
                    "jsonrpc":"2.0","id":id,"method":"tools/call",
                    "params":{"name":"simcity_load_city","arguments":args}
                }),
                "test",
                "token",
            )
            .unwrap()
            .unwrap()
    };

    // 1. First call: host holds the load behind the prompt; no dispatch, receipt returned.
    let first = call(1, json!({"regionId":6,"cityId":34,"cityUid":1026}));
    let pending_one = &first["result"]["structuredContent"]["result"]["pendingConsent"];
    assert_eq!(pending_one["consentId"], "c1");
    assert_eq!(pending_one["state"], "pending");
    assert_eq!(pending_one["cityUid"], 1026);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "no internal retry on pending"
    );

    // 2. Retry with consentId while still pending: pending receipt again, no dispatch.
    let second = call(
        2,
        json!({"regionId":6,"cityId":34,"cityUid":1026,"consentId":"c1"}),
    );
    assert_eq!(
        second["result"]["structuredContent"]["result"]["pendingConsent"]["state"],
        "pending"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2, "poll is one host call");

    // 3. Retry with consentId once allowed: host consumes the grant and loads in that same call.
    let third = call(
        3,
        json!({"regionId":6,"cityId":34,"cityUid":1026,"consentId":"c1"}),
    );
    let result = &third["result"]["structuredContent"]["result"];
    assert_eq!(result["operationId"], "0000000100000002");
    assert_eq!(result["completed"], true);
    assert!(result.get("pendingConsent").is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let packets = seen.lock().unwrap().clone();
    assert_eq!(packets.len(), 3);
    assert_eq!(
        packets[0],
        json!({"op":"load-city","regionId":6,"cityId":34,"cityUid":1026})
    );
    assert_eq!(
        packets[1],
        json!({"op":"load-city","regionId":6,"cityId":34,"cityUid":1026,"consentId":"c1"})
    );
}

/// Denied/timeout/revoked/consumed host denials stay readable tool failures, not pending receipts.
#[test]
fn load_city_consent_denial_is_a_readable_failure() {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };

    let reads: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(
            packet["op"], "capabilities",
            "a denied load must not observe"
        );
        Ok(json!({"ok":true,"result":{"contractVersion":1,"moduleLifecycleAbi":2}}).to_string())
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let callback_calls = Arc::clone(&calls);
    let backend = LiveHostBackend::with_game_operations(1, None, Some(reads))
        .with_authorized_game_operations(Some(Arc::new(move |_, packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            assert_eq!(packet["consentId"], "c1");
            assert_eq!(callback_calls.fetch_add(1, Ordering::SeqCst), 0);
            Err(simoder_mcp::McpToolError::public(
                "MCP consent was denied for this city",
            ))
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
    let response = engine
        .handle_jsonrpc(
            &json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"simcity_load_city",
                    "arguments":{"regionId":6,"cityId":34,"cityUid":1026,"consentId":"c1"}}
            }),
            "test",
            "token",
        )
        .unwrap()
        .unwrap();
    let text = response.to_string();
    assert!(
        text.contains("MCP consent was denied for this city"),
        "readable denial expected, got {text}"
    );
    assert!(
        !text.contains("pendingConsent"),
        "denial must not be pending: {text}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "no auto-retry after denial"
    );
}
