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
            "routes":["observe"],
            "authorizedRoutes":["click","drag","build-road","assign-zone","place-building"],
            "operations":[
                {"operation":"click","ready":true},
                {"operation":"drag","ready":true},
                {"operation":"build-road","ready":true},
                {"operation":"assign-zone","ready":true},
                {"operation":"place-building","ready":true}
            ]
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
    let tools = engine.list_all_tools();
    for tool in [
        "simcity_click",
        "simcity_drag",
        "simcity_build_road",
        "simcity_assign_zone",
        "simcity_place_building",
    ] {
        assert!(
            tools.iter().any(|definition| definition.name == tool),
            "{tool} must be published when the host reports its operation ready"
        );
    }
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

fn ready_interaction_engine(
    authorized: simoder_mcp::AuthorizedGameOperationFn,
) -> simoder_mcp::McpServerEngine {
    use simoder_mcp::{
        McpAuthManager, McpServerEngine, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
    };

    let reads: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        assert_eq!(packet["op"], "capabilities");
        Ok(json!({"ok":true,"result":{
            "contractVersion":1, "moduleLifecycleAbi":2,
            "routes":["observe"],
            "authorizedRoutes":["click","drag","build-road","assign-zone","place-building"],
            "operations":[
                {"operation":"click","ready":true},
                {"operation":"drag","ready":true},
                {"operation":"build-road","ready":true},
                {"operation":"assign-zone","ready":true},
                {"operation":"place-building","ready":true}
            ]
        }})
        .to_string())
    });
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(std::process::id(), None, Some(reads))
            .with_authorized_game_operations(Some(authorized)),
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
    McpServerEngine::new(lifecycle, auth, backend)
}

/// Non-success `dispatchState` receipts from `submit_builder_operation` map truthfully to
/// `indeterminate` (with `operationId`), `rejected`/`cancelled` reasons, and invalid-receipt errors.
#[test]
fn builder_dispatch_state_errors_map_indeterminate_rejected_cancelled_and_invalid() {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    let replies = Arc::new(Mutex::new(VecDeque::from(vec![
        json!({"ok":true,"result":{"operationId":"0000000100000009","dispatchState":"indeterminate"}}),
        json!({"ok":true,"result":{"operationId":"000000010000000a","dispatchState":"rejected","reason":"The active city is not a claimed Sandbox city"}}),
        json!({"ok":true,"result":{"operationId":"000000010000000b","dispatchState":"cancelled","reason":"Game operation expired before queue admission"}}),
        json!({"ok":true,"result":{"operationId":"000000010000000c","dispatchState":"cancelled"}}),
        json!({"ok":true,"result":{"operationId":"000000010000000d","dispatchState":"mystery"}}),
        json!({"ok":true,"result":{"operationId":"000000010000000e"}}),
    ])));
    let queue = Arc::clone(&replies);
    let engine = ready_interaction_engine(Arc::new(move |_, _, _| {
        Ok(queue.lock().unwrap().pop_front().unwrap().to_string())
    }));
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

    let click_args =
        json!({"captureId":"0000000000000004","normalizedX":0.5,"normalizedY":0.25});
    let road_args =
        json!({"worldStartX":10.0,"worldStartY":20.0,"worldEndX":30.0,"worldEndY":20.0});

    // indeterminate -> GameOperationIndeterminate with structured dispatchState and operationId.
    let indeterminate = call("simcity_click", click_args.clone());
    assert_eq!(indeterminate["result"]["isError"], true);
    assert_eq!(
        indeterminate["result"]["structuredContent"]["dispatchState"],
        "indeterminate"
    );
    assert_eq!(
        indeterminate["result"]["structuredContent"]["operationId"],
        "0000000100000009"
    );
    let text = serde_json::to_string(&indeterminate["result"]["content"]).unwrap();
    assert!(
        text.contains("0000000100000009"),
        "indeterminate text must carry operationId: {text}"
    );

    // rejected -> public error forwarding concrete reason.
    let rejected = call("simcity_build_road", road_args.clone());
    assert_eq!(rejected["result"]["isError"], true);
    let text = serde_json::to_string(&rejected["result"]["content"]).unwrap();
    assert!(
        text.contains("The active city is not a claimed Sandbox city"),
        "rejected text must forward reason: {text}"
    );

    // cancelled with explicit reason -> public error forwarding concrete reason.
    let cancelled = call("simcity_click", click_args.clone());
    assert_eq!(cancelled["result"]["isError"], true);
    let text = serde_json::to_string(&cancelled["result"]["content"]).unwrap();
    assert!(
        text.contains("Game operation expired before queue admission"),
        "cancelled text must forward reason: {text}"
    );

    // cancelled without reason -> safe default fallback.
    let cancelled_default = call("simcity_click", click_args.clone());
    assert_eq!(cancelled_default["result"]["isError"], true);
    let text = serde_json::to_string(&cancelled_default["result"]["content"]).unwrap();
    assert!(
        text.contains("the host did not apply the interaction"),
        "cancelled without reason must use default text: {text}"
    );

    // unrecognized or missing dispatchState -> invalid receipt error.
    for _ in 0..2 {
        let invalid = call("simcity_build_road", road_args.clone());
        assert_eq!(invalid["result"]["isError"], true);
        let text = serde_json::to_string(&invalid["result"]["content"]).unwrap();
        assert!(
            text.contains("Invalid host game-operation receipt"),
            "invalid dispatchState must fail closed: {text}"
        );
    }
    assert!(replies.lock().unwrap().is_empty());
}

/// Interaction tools fail closed on malformed optional `toolId`/`drawType` and out-of-range
/// `steps`/`rotateSteps` while admitting the host's full `1..=256` and `-16..=16` bounds.
#[test]
fn builder_tools_fail_closed_on_malformed_optional_args_and_out_of_range_bounds() {
    use std::sync::Mutex;

    let sent = Arc::new(Mutex::new(Vec::<JsonValue>::new()));
    let recorded = Arc::clone(&sent);
    let engine = ready_interaction_engine(Arc::new(move |_, packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        recorded.lock().unwrap().push(packet);
        Ok(json!({"ok":true,"result":{"operationId":"0000000100000010",
            "dispatchState":"returned","result":{"queued":true}}})
        .to_string())
    }));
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

    for (tool, args) in [
        (
            "simcity_build_road",
            json!({"toolId": -1, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"toolId": 0, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"toolId": "bad", "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"toolId": 5_000_000_000u64, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"drawType": 123, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"drawType": "spiral", "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"steps": 0, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_build_road",
            json!({"steps": 257, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_assign_zone",
            json!({"zoneType": "residential", "toolId": "bad", "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_assign_zone",
            json!({"zoneType": "residential", "steps": -5, "worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0}),
        ),
        (
            "simcity_drag",
            json!({"captureId": "0000000000000004", "startX": 0.1, "startY": 0.2, "endX": 0.8, "endY": 0.9, "steps": 0}),
        ),
        (
            "simcity_drag",
            json!({"captureId": "0000000000000004", "startX": 0.1, "startY": 0.2, "endX": 0.8, "endY": 0.9, "steps": 257}),
        ),
        (
            "simcity_place_building",
            json!({"toolId": 0, "worldX": 1.0, "worldY": 2.0}),
        ),
        (
            "simcity_place_building",
            json!({"toolId": 9, "worldX": 1.0, "worldY": 2.0, "rotateSteps": -17}),
        ),
        (
            "simcity_place_building",
            json!({"toolId": 9, "worldX": 1.0, "worldY": 2.0, "rotateSteps": 17}),
        ),
        (
            "simcity_place_building",
            json!({"toolId": 9, "worldX": 1.0, "worldY": 2.0, "rotateSteps": "2"}),
        ),
    ] {
        let response = call(tool, args.clone());
        assert_eq!(
            response["result"]["isError"], true,
            "{tool} with {args} must fail closed"
        );
    }
    assert!(
        sent.lock().unwrap().is_empty(),
        "malformed arguments must never reach the host"
    );

    // Valid host-aligned boundaries pass through without silent clamping.
    assert_eq!(
        call(
            "simcity_drag",
            json!({"captureId": "0000000000000004", "startX": 0.1, "startY": 0.2, "endX": 0.8, "endY": 0.9, "steps": 256}),
        )["result"]["isError"],
        false
    );
    assert_eq!(
        call(
            "simcity_build_road",
            json!({"worldStartX": 1.0, "worldStartY": 2.0, "worldEndX": 3.0, "worldEndY": 4.0, "steps": 1}),
        )["result"]["isError"],
        false
    );
    assert_eq!(
        call(
            "simcity_place_building",
            json!({"toolId": 9, "worldX": 1.0, "worldY": 2.0, "rotateSteps": -16}),
        )["result"]["isError"],
        false
    );
    assert_eq!(
        call(
            "simcity_place_building",
            json!({"toolId": 9, "worldX": 1.0, "worldY": 2.0, "rotateSteps": 16}),
        )["result"]["isError"],
        false
    );
    let packets = sent.lock().unwrap().clone();
    assert_eq!(packets.len(), 4);
    assert_eq!(packets[0]["steps"], 256);
    assert_eq!(packets[1]["steps"], 1);
    assert_eq!(packets[2]["rotateSteps"], -16);
    assert_eq!(packets[3]["rotateSteps"], 16);
}
