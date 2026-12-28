#![forbid(unsafe_code)]

//! MCP-side acceptance cases for `simcity_capture_window` against a synthetic host bridge.
//!
//! The host owns the window state: capturing an obscured window returns a fresh renderer frame, a
//! minimized window returns either an explicitly stale last frame (`fresh:false`, `stale:true`) or
//! the structured `no_frame` error when no last frame is available. These fixtures exercise the MCP
//! request/response path only; the request carries no window or desktop parameter and no image is
//! produced by the MCP server itself.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::{Value as JsonValue, json};
use simoder_mcp::{
    GameOperationFn, LiveHostBackend, McpAuthManager, McpServerEngine, NativeMcpLifecycle,
    SdHandle, SdHostApiV2, SdResult,
};

/// Synthetic window state: the game window is fully covered by another window.
const OBSCURED: u8 = 0;
/// Synthetic window state: the game window is minimized and presents no new frame.
const MINIMIZED: u8 = 1;
/// Synthetic window state: minimized, with a last fresh frame available as a stale fallback.
const STALE: u8 = 2;

/// Host-issued frame identity used by the fixture.
const CAPTURE_ID: &str = "00000000000000aa";
/// Non-receipt identity used for the explicitly stale minimized frame.
const STALE_CAPTURE_ID: &str = "00000000000000ab";
/// Opaque base64 frame payload; the MCP server must forward it unchanged.
const FIXTURE_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// Advertised capability reply shared by both capture paths.
fn capabilities() -> JsonValue {
    json!({"ok":true,"result":{
        "contractVersion":1,
        "moduleLifecycleAbi":2,
        "routes":["capture-frame"],
        "authorizedRoutes":["operation-status"],
        "ownedCaptureReceipts":true
    }})
}

/// Host reply for one `capture-frame` request in the current synthetic window state.
fn capture_reply(window: u8, packet: &JsonValue) -> Result<String, simoder_mcp::McpToolError> {
    assert_eq!(packet["op"], "capture-frame");
    if window == MINIMIZED {
        return Err(simoder_mcp::McpToolError::NoFrame);
    }
    if window == STALE {
        return Ok(json!({"ok":true,"result":{
            "metadata":{
                "captureId":STALE_CAPTURE_ID,
                "capturedAtUnixMs":5,
                "ageMs":7000,
                "fresh":false,
                "stale":true,
                "staleReason":"minimized",
                "width":1,
                "height":1,
                "frameWidth":1,
                "frameHeight":1,
                "source":"d3d9_back_buffer"
            },
            "pngBase64":FIXTURE_PNG
        }})
        .to_string());
    }
    Ok(json!({"ok":true,"result":{
        "metadata":{
            "captureId":CAPTURE_ID,
            "capturedAtUnixMs":12,
            "width":1,
            "height":1,
            "frameWidth":1,
            "frameHeight":1,
            "source":"d3d9_back_buffer"
        },
        "pngBase64":FIXTURE_PNG
    }})
    .to_string())
}

/// Build one admitted MCP engine bound to the supplied host bridge callbacks.
fn admitted_engine(
    reads: GameOperationFn,
    authorized: Option<simoder_mcp::AuthorizedGameOperationFn>,
) -> McpServerEngine {
    let backend = LiveHostBackend::with_game_operations(1, None, Some(reads))
        .with_authorized_game_operations(authorized);
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let mut auth = McpAuthManager::default();
    auth.register_full_session("test", "client", "token");
    McpServerEngine::new(lifecycle, auth, Arc::new(backend))
}

/// Build one admitted MCP engine bound to a synthetic host whose window state is `window`.
fn engine_for(window: Arc<AtomicU8>) -> McpServerEngine {
    let window_for_reads = Arc::clone(&window);
    let reads: GameOperationFn = Arc::new(move |packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        if packet["op"] == "capabilities" {
            return Ok(capabilities().to_string());
        }
        capture_reply(window_for_reads.load(Ordering::SeqCst), &packet)
    });
    let window_for_authorized = Arc::clone(&window);
    admitted_engine(
        reads,
        Some(Arc::new(move |_, packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            capture_reply(window_for_authorized.load(Ordering::SeqCst), &packet)
        })),
    )
}

/// Invoke `simcity_capture_window` as the authenticated synthetic client.
fn capture(engine: &McpServerEngine, arguments: JsonValue) -> JsonValue {
    engine
        .handle_jsonrpc(
            &json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"simcity_capture_window","arguments":arguments}
            }),
            "test",
            "token",
        )
        .unwrap()
        .unwrap()["result"]
        .clone()
}

/// An obscured window still yields a fresh frame, identity and PNG block.
#[test]
fn obscured_window_capture_returns_a_fresh_frame() {
    let engine = engine_for(Arc::new(AtomicU8::new(OBSCURED)));
    for arguments in [
        json!({}),
        json!({"target": "auto"}),
        json!({"target": "game"}),
    ] {
        let result = capture(&engine, arguments);
        assert_eq!(result["isError"], false);
        assert_eq!(result["structuredContent"]["captureId"], CAPTURE_ID);
        assert_eq!(result["content"][1]["type"], "image");
        assert_eq!(result["content"][1]["mimeType"], "image/png");
        assert_eq!(result["content"][1]["data"], FIXTURE_PNG);
    }
}

/// A minimized window presents no frame and reports the structured `no_frame` state.
#[test]
fn minimized_window_capture_reports_no_frame_without_image_content() {
    let engine = engine_for(Arc::new(AtomicU8::new(MINIMIZED)));
    for arguments in [json!({}), json!({"target": "game"})] {
        let result = capture(&engine, arguments);
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"], json!({"status": "no_frame"}));
        assert_eq!(result["content"].as_array().map(Vec::len), Some(1));
        assert_eq!(result["content"][0]["type"], "text");
    }
}

/// Recovering the presentation returns frames again without a lingering no_frame state.
#[test]
fn minimized_then_obscured_capture_recovers_in_the_same_session() {
    let window = Arc::new(AtomicU8::new(MINIMIZED));
    let engine = engine_for(Arc::clone(&window));
    assert_eq!(capture(&engine, json!({}))["isError"], true);
    window.store(OBSCURED, Ordering::SeqCst);
    let result = capture(&engine, json!({}));
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["captureId"], CAPTURE_ID);
}

/// A minimized stale last-frame is forwarded with its explicit stale flags; MCP never rewrites it
/// into a fresh frame.
#[test]
fn minimized_stale_last_frame_is_forwarded_without_claiming_freshness() {
    let engine = engine_for(Arc::new(AtomicU8::new(STALE)));
    let result = capture(&engine, json!({}));
    assert_eq!(result["isError"], false);
    let metadata = &result["structuredContent"];
    assert_eq!(metadata["captureId"], STALE_CAPTURE_ID);
    assert_eq!(metadata["fresh"], false);
    assert_eq!(metadata["stale"], true);
    assert_eq!(metadata["staleReason"], "minimized");
    assert_eq!(metadata["capturedAtUnixMs"], 5);
    assert_eq!(metadata["ageMs"], 7000);
    assert_eq!(result["content"][1]["type"], "image");
    assert_eq!(result["content"][1]["mimeType"], "image/png");
    assert_eq!(result["content"][1]["data"], FIXTURE_PNG);
}

/// The MCP request carries only the renderer selector; no window handle, rectangle or desktop input.
#[test]
fn capture_request_carries_no_window_or_desktop_parameter() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<JsonValue>::new()));
    let seen_by_reads = Arc::clone(&seen);
    let reads: GameOperationFn = Arc::new(move |packet, _| {
        let packet: JsonValue = serde_json::from_str(packet).unwrap();
        seen_by_reads.lock().unwrap().push(packet.clone());
        if packet["op"] == "capabilities" {
            return Ok(capabilities().to_string());
        }
        Ok(
            json!({"ok":true,"result":{"metadata":{"captureId":CAPTURE_ID},
            "pngBase64":FIXTURE_PNG}})
            .to_string(),
        )
    });
    let backend_reads = reads;
    let engine = admitted_engine(backend_reads, None);
    let result = capture(&engine, json!({"target": "game"}));
    assert_eq!(result["isError"], false);
    let observed = seen.lock().unwrap().clone();
    assert_eq!(
        observed,
        vec![json!({"op":"capture-frame","target":"game"})]
    );
    assert_eq!(
        observed[0].as_object().map(serde_json::Map::len),
        Some(2),
        "only the named operation and renderer selector may travel"
    );
}
