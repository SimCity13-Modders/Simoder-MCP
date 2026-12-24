#![forbid(unsafe_code)]

//! Integration tests for owner-bound contract negotiation and normalized world/gesture packets.

use std::sync::Arc;

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{GameOperationFn, LiveHostBackend};

/// An owner-bound tool stays unpublished and refuses with the concrete reason when the host does
/// not advertise a negotiated operation contract.
#[test]
fn owner_bound_tools_require_a_negotiated_contract() {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };

    let reads: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "capabilities");
        // A host that predates the negotiated contract: it lists the owner-bound route but has no
        // `contractVersion`, so the client must not dispatch into that surface.
        Ok(json!({"ok":true,"result":{
            "routes":["observe"], "authorizedRoutes":["move-camera"], "ownedCaptureReceipts":true
        }})
        .to_string())
    });
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(std::process::id(), None, Some(reads))
            .with_authorized_game_operations(Some(Arc::new(|_, _, _| {
                panic!("an unnegotiated owner-bound operation must not be dispatched")
            }))),
    );
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::default();
    auth.register_full_session("test", "client", "token");
    let engine = McpServerEngine::new(lifecycle, auth, backend);
    let tools = engine.list_all_tools();
    assert!(
        !tools.iter().any(|tool| tool.name == "simcity_move_camera"),
        "an unnegotiated host must not publish owner-bound tools"
    );
    let response = engine
        .handle_jsonrpc(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"simcity_move_camera","arguments":{"x":1,"y":2,"z":3}}}),
            "test",
            "token",
        )
        .unwrap()
        .unwrap();
    assert_eq!(response["result"]["isError"], true);
    let reported = serde_json::to_string(&response["result"]["content"]).unwrap();
    assert!(
        reported.contains("negotiated game-operation contract"),
        "the refusal must name the missing contract: {reported}"
    );
}

/// World and gesture tools use the same owner-bound permit and send normalized envelopes.
#[test]
fn world_and_gesture_packets_are_owner_bound_and_carry_no_null_members() {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };
    use std::sync::Mutex;

    let sent = Arc::new(Mutex::new(Vec::<JsonValue>::new()));
    let recorded = Arc::clone(&sent);
    let reads: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "capabilities");
        Ok(json!({"ok":true,"result":{
            "contractVersion":1, "moduleLifecycleAbi":2,
            "routes":["observe","click","drag","build-road","place-building"],
            "authorizedRoutes":[]
        }})
        .to_string())
    });
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(std::process::id(), None, Some(reads))
            .with_authorized_game_operations(Some(Arc::new(move |_, packet, _| {
                let packet: JsonValue = serde_json::from_str(packet).unwrap();
                recorded.lock().unwrap().push(packet.clone());
                if packet["op"] == "build-road" {
                    return Err(simoder_mcp::McpToolError::public(
                        "Simoder has no qualified background interaction seam for world mutation",
                    ));
                }
                Ok(json!({"ok":true,"result":{"operationId":"0000000100000009",
                    "dispatchState":"returned","result":{"queued":true}}})
                .to_string())
            }))),
    );
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::default();
    auth.register_full_session("test", "client", "token");
    let engine = McpServerEngine::new(lifecycle, auth, backend);
    let call = |name, arguments| {
        engine
            .handle_jsonrpc(
                &json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":name,"arguments":arguments}}),
                "test",
                "token",
            )
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        call(
            "simcity_click",
            json!({"captureId":"0000000000000004","normalizedX":0.5,"normalizedY":0.25})
        )["result"]["isError"],
        false
    );
    let build = call(
        "simcity_build_road",
        json!({"worldStartX":10.0,"worldStartY":20.0,"worldEndX":30.0,"worldEndY":20.0}),
    );
    assert_eq!(build["result"]["isError"], true);
    let reported = serde_json::to_string(&build["result"]["content"]).unwrap();
    assert!(
        reported.contains("no qualified background interaction seam"),
        "the host's concrete refusal reason must reach the client: {reported}"
    );

    let packets = sent.lock().unwrap().clone();
    assert_eq!(
        packets.len(),
        2,
        "each tool must dispatch exactly once: {packets:?}"
    );
    assert_eq!(
        packets[0],
        json!({"op":"click","captureId":"0000000000000004","x":0.5,"y":0.25})
    );
    assert_eq!(
        packets[1],
        json!({"op":"build-road","drawType":"straight",
            "start":{"x":10.0,"y":20.0},"end":{"x":30.0,"y":20.0},"steps":12})
    );
    for packet in &packets {
        let object = packet.as_object().expect("object packet");
        assert!(
            object.values().all(|value| !value.is_null()),
            "no named operation may receive an absent member: {packet}"
        );
    }
}
