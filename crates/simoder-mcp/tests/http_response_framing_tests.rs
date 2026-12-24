#![forbid(unsafe_code)]

//! Integration tests for large JSON-RPC response framing over the loopback Streamable HTTP transport.
//!
//! A `simcity_capture_window` result carries a base64 `image/png` content block plus its
//! `structuredContent`, so one `tools/call` response can be several megabytes. These tests drive the
//! real capture tool through a synthesized game-operation bridge and prove that such a response
//! arrives as one complete HTTP body, that `Content-Length` matches the delivered bytes exactly, that
//! the body is the JSON-RPC response object, and that the host's image payload is preserved byte for
//! byte instead of being cut at any socket or buffer boundary.
//!
//! The live failure this covers returned only the first socket buffer (64–128 KiB) of a city capture
//! and reset the connection after the server dropped the socket before the response drained.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;

use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};
use simoder_mcp::{
    GameOperationFn, LiveHostBackend, McpAuthManager, McpHttpServerHandle, McpServerEngine,
    McpToolError, NativeMcpLifecycle, SdHandle, SdHostApiV2,
};

/// Deterministic base64 alphabet bytes; a synthetic image payload uses only this alphabet.
const BASE64_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Build a deterministic base64-shaped payload of `bytes` characters.
fn synthetic_image(bytes: usize) -> String {
    let mut out = String::with_capacity(bytes);
    for index in 0..bytes {
        out.push(char::from(BASE64_ALPHABET[index % BASE64_ALPHABET.len()]));
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// One complete HTTP/1.1 exchange read from the loopback server.
struct HttpResponse {
    status: u16,
    content_length: usize,
    body: Vec<u8>,
}

/// Send one raw HTTP request and read the whole declared response body.
fn send_http(addr: SocketAddr, request: &str) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).expect("connect to loopback HTTP MCP");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .expect("set read timeout");
    stream
        .write_all(request.as_bytes())
        .expect("write HTTP request");
    stream.flush().expect("flush HTTP request");

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    assert!(
        reader
            .read_line(&mut status_line)
            .expect("read HTTP status line")
            > 0,
        "connection closed before the status line"
    );
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("malformed HTTP status line: {status_line:?}"));

    let mut content_length = None;
    loop {
        let mut line = String::new();
        assert!(
            reader.read_line(&mut line).expect("read HTTP header") > 0,
            "connection closed before the header terminator"
        );
        if line == "\r\n" {
            break;
        }
        let Some((name, value)) = line.trim_end().split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.trim().parse::<usize>().expect("valid Content-Length"));
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            panic!("responses must be framed with Content-Length, saw: {line}");
        }
    }

    let declared = content_length.expect("response must declare Content-Length");
    let mut body = vec![0u8; declared];
    let mut delivered = 0usize;
    while delivered < declared {
        match reader.read(&mut body[delivered..]) {
            Ok(0) => {
                panic!("server delivered {delivered} of {declared} declared body bytes before EOF")
            }
            Ok(read) => delivered += read,
            Err(error) => {
                panic!("server delivered {delivered} of {declared} declared body bytes: {error}")
            }
        }
    }
    HttpResponse {
        status,
        content_length: declared,
        body,
    }
}

fn post_tools_call(addr: SocketAddr, name: &str, arguments: JsonValue) -> HttpResponse {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
    .to_string();
    send_http(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer tok-framing\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
}

/// Serve `simcity_capture_window` from a synthesized `capture-frame` host reply of `image_bytes`.
fn start_capture_server(image_bytes: usize) -> (McpHttpServerHandle, SocketAddr) {
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    lifecycle.prepare_v2(&SdHostApiV2::new(owner));
    lifecycle.admit_v2(owner);

    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("sess-framing", "framing-test-client", "tok-framing");

    let png_base64 = synthetic_image(image_bytes);
    let operations: GameOperationFn = Arc::new(move |request: &str, _timeout_ms: u32| {
        let parsed: JsonValue = serde_json::from_str(request)
            .map_err(|error| McpToolError::public(format!("synthetic request JSON: {error}")))?;
        match parsed.get("op").and_then(JsonValue::as_str) {
            Some("capture-frame") => serde_json::to_string(&json!({
                "ok": true,
                "result": {
                    "pngBase64": png_base64,
                    "metadata": {
                        "captureId": "0000000000000001",
                        "capturedAtUnixMs": 1,
                        "frameWidth": 3840,
                        "frameHeight": 2160,
                        "width": 1125,
                        "height": 720,
                        "source": "d3d9_back_buffer"
                    }
                }
            }))
            .map_err(|error| McpToolError::public(format!("synthetic reply JSON: {error}"))),
            Some("capabilities") => Ok(json!({
                "ok": true,
                "result": { "contractVersion": 1, "routes": ["capture-frame"], "ownedCaptureReceipts": false }
            })
            .to_string()),
            other => Err(McpToolError::public(format!("unexpected synthetic operation {other:?}"))),
        }
    });

    let backend = Arc::new(LiveHostBackend::with_game_operations(
        std::process::id(),
        None,
        Some(operations),
    ));
    let engine = Arc::new(McpServerEngine::new(Arc::clone(&lifecycle), auth, backend));
    let server = McpHttpServerHandle::start(
        "127.0.0.1:0",
        engine,
        "sess-framing".to_string(),
        "tok-framing".to_string(),
        true,
    )
    .expect("start ephemeral HTTP MCP server");
    let addr = server.local_addr();
    (server, addr)
}

/// Assert that one capture response of `image_bytes` arrives completely and unchanged.
fn assert_capture_response_is_complete(image_bytes: usize) {
    let (server, addr) = start_capture_server(image_bytes);
    let response = post_tools_call(addr, "simcity_capture_window", json!({"target": "game"}));

    assert_eq!(response.status, 200, "capture must succeed");
    assert_eq!(
        response.body.len(),
        response.content_length,
        "delivered body bytes must equal the declared Content-Length"
    );
    assert!(
        response.content_length > image_bytes,
        "a {image_bytes}-byte image must produce a larger JSON-RPC body, got {}",
        response.content_length
    );

    let parsed: JsonValue =
        serde_json::from_slice(&response.body).expect("complete body must be valid JSON");
    assert_eq!(parsed["jsonrpc"], "2.0");
    assert_eq!(parsed["id"], 1);
    assert_eq!(parsed["result"]["isError"], false);
    assert_eq!(
        parsed["result"]["structuredContent"]["captureId"],
        "0000000000000001"
    );

    let image = parsed["result"]["content"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "image"))
        .expect("capture result must carry an image content block");
    assert_eq!(image["mimeType"], "image/png");
    let delivered = image["data"].as_str().expect("base64 image data");
    assert_eq!(
        delivered.len(),
        image_bytes,
        "image payload length must be preserved"
    );
    assert_eq!(
        sha256_hex(delivered.as_bytes()),
        sha256_hex(synthetic_image(image_bytes).as_bytes()),
        "image payload bytes must be preserved exactly"
    );

    server.stop();
}

/// A frame larger than one socket buffer; the live failure cut exactly here (128 KiB).
#[test]
fn capture_response_above_128_kib_is_delivered_completely() {
    assert_capture_response_is_complete(192 * 1024);
}

/// A capture-sized response above one mebibyte, larger than the live ~1.1 MB PNG.
#[test]
fn capture_response_above_1_mib_is_delivered_completely() {
    assert_capture_response_is_complete(1536 * 1024);
}

/// A capture response above the 64 MiB `MAX_MCP_RESPONSE_BYTES` limit must not truncate or reset the
/// connection: the transport delivers one complete, small JSON-RPC error
/// (`-32002 payload_too_large`, observed/limit byte counts) with an exact `Content-Length`, and the
/// client parses it as JSON.
#[test]
fn capture_response_above_the_64_mib_limit_fails_closed_with_typed_error() {
    const LIMIT: usize = 64 * 1024 * 1024;
    // 65 MiB of base64-shaped image data guarantees the serialized JSON-RPC body exceeds 64 MiB.
    let (server, addr) = start_capture_server(65 * 1024 * 1024);
    let response = post_tools_call(addr, "simcity_capture_window", json!({"target": "game"}));

    assert_eq!(
        response.status, 200,
        "oversized response is a complete JSON-RPC error"
    );
    assert_eq!(
        response.body.len(),
        response.content_length,
        "typed error body must be delivered completely with an exact Content-Length"
    );
    assert!(
        response.content_length < 4096,
        "the payload_too_large error must be small, got {} bytes",
        response.content_length
    );
    let parsed: JsonValue =
        serde_json::from_slice(&response.body).expect("typed error body must be complete JSON");
    assert_eq!(parsed["jsonrpc"], "2.0");
    assert_eq!(parsed["id"], 1, "the JSON-RPC id survives the limit error");
    assert!(
        parsed.get("result").is_none(),
        "no partial capture result may be returned"
    );
    assert_eq!(parsed["error"]["code"], -32002);
    assert_eq!(parsed["error"]["data"]["error"], "payload_too_large");
    assert_eq!(parsed["error"]["data"]["limitBytes"], LIMIT);
    assert!(
        parsed["error"]["data"]["observedBytes"]
            .as_u64()
            .unwrap_or(0)
            > LIMIT as u64,
        "observedBytes must report the oversized serialized response"
    );
    assert!(
        parsed["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("payload_too_large")),
        "{parsed}"
    );
    server.stop();
}
