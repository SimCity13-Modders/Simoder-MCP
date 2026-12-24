#![forbid(unsafe_code)]

//! Connection dispatch: read one bounded request, authenticate it and route it to the MCP engine.
//!
//! Dispatch owns request validation (Host/Origin loopback, bearer token, session authorization),
//! body framing selection and JSON-RPC error mapping, and waits boundedly for peer close before
//! the socket handle is dropped.

use super::*;

pub(super) fn handle_connection(
    mut stream: TcpStream,
    engine: &Arc<McpServerEngine>,
    default_session_id: &str,
) {
    let cloned = match stream.try_clone() {
        Ok(cloned) => cloned,
        Err(error) => {
            eprintln!("Simoder MCP: failed to clone HTTP connection: {error}");
            return;
        }
    };
    let mut reader = BufReader::new(cloned);
    serve_connection(&mut stream, &mut reader, engine, default_session_id);
    wait_for_peer_close(&mut reader);
}

/// Wait, boundedly, for the client to close its side of the connection after the response.
///
/// The client closes only after it consumed the declared `Content-Length` body, so the wait proves
/// every response byte reached the peer before the socket handle is dropped: closing a Windows
/// socket while response bytes are still queued aborts the connection and discards them. The
/// connection's read timeout bounds the wait for a client that
/// keeps its side open, and the response has already been written, so a timeout only ends teardown.
pub(super) fn wait_for_peer_close(reader: &mut BufReader<TcpStream>) {
    let mut sink = [0u8; 4096];
    loop {
        match reader.read(&mut sink) {
            Ok(0) => return,
            Ok(_) => continue,
            Err(_) => return,
        }
    }
}

pub(super) fn serve_connection(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    engine: &Arc<McpServerEngine>,
    default_session_id: &str,
) {
    let head = match read_request_head(reader) {
        Ok(head) => head,
        Err(error) => {
            let (status, body) = error.response();
            write_http_response(stream, status, "text/plain", body, None);
            return;
        }
    };
    let RequestHead {
        method,
        path: raw_path,
        content_length,
        is_chunked,
        auth_bearer,
        session_header,
        host_header,
        origin_header,
    } = match parse_request_head(&head) {
        Ok(parsed) => parsed,
        Err(error) => {
            let (status, body) = error.response();
            write_http_response(stream, status, "text/plain", body, None);
            return;
        }
    };
    let path = raw_path.split('?').next().unwrap_or(&raw_path);
    let path = if path == MCP_HTTP_BACKGROUND_PATH {
        MCP_HTTP_ENDPOINT_PATH
    } else {
        path
    };

    if method == "POST" && path == MCP_HTTP_ENDPOINT_PATH {
        if !is_valid_loopback_host(host_header.as_deref()) {
            write_jsonrpc_http_error(
                stream,
                "403 Forbidden",
                -32001,
                "Rejected non-loopback or missing Host header",
            );
            return;
        }
        if origin_header
            .as_deref()
            .is_some_and(|origin| !is_valid_loopback_origin(origin))
        {
            write_jsonrpc_http_error(
                stream,
                "403 Forbidden",
                -32001,
                "Rejected non-loopback Origin header",
            );
            return;
        }
        let Some(token) = auth_bearer.as_deref().filter(|t| !t.is_empty()) else {
            write_jsonrpc_http_error(
                stream,
                "401 Unauthorized",
                -32001,
                "Missing Authorization Bearer token",
            );
            return;
        };
        let session_id = session_header.as_deref().unwrap_or(default_session_id);
        let authorized =
            engine.with_auth_mut(|auth| auth.authorize_call(session_id, token, &[]).is_ok());
        if !authorized {
            write_jsonrpc_http_error(
                stream,
                "401 Unauthorized",
                -32001,
                "Session authorization failed",
            );
            return;
        }
    } else if content_length != 0 || is_chunked {
        write_http_response(
            stream,
            "400 Bad Request",
            "text/plain",
            b"Unexpected HTTP body",
            None,
        );
        return;
    }

    let body = if is_chunked {
        match read_chunked_body(reader, MAX_MCP_FRAME_BYTES) {
            Ok(bytes) => bytes,
            Err(ChunkedReadError::TooLarge) => {
                write_jsonrpc_http_error(
                    stream,
                    "413 Payload Too Large",
                    -32600,
                    &format!("Request frame exceeds the {MAX_MCP_FRAME_BYTES}-byte limit"),
                );
                return;
            }
            Err(ChunkedReadError::Malformed) => {
                write_http_response(
                    stream,
                    "400 Bad Request",
                    "text/plain",
                    b"Malformed chunked HTTP body",
                    None,
                );
                return;
            }
        }
    } else {
        if content_length > MAX_MCP_FRAME_BYTES {
            write_jsonrpc_http_error(
                stream,
                "413 Payload Too Large",
                -32600,
                &format!("Request frame exceeds the {MAX_MCP_FRAME_BYTES}-byte limit"),
            );
            return;
        }
        let mut buf = vec![0u8; content_length];
        if content_length > 0 && reader.read_exact(&mut buf).is_err() {
            write_http_response(
                stream,
                "400 Bad Request",
                "text/plain",
                b"Incomplete HTTP body",
                None,
            );
            return;
        }
        buf
    };

    match (method.as_str(), path) {
        ("GET", MCP_HTTP_HEALTH_PATH) => {
            let payload = json!({
                "status": "ok",
                "server": MCP_SERVER_NAME,
                "version": MCP_SERVER_VERSION,
                "transport": "streamable-http",
                "gamePid": std::process::id(),
                "active": engine.lifecycle().active_owner().is_some(),
            });
            let serialized = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
            write_http_response(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                &serialized,
                None,
            );
        }
        ("GET", MCP_HTTP_ENDPOINT_PATH) => {
            write_http_response(
                stream,
                "405 Method Not Allowed",
                "text/plain",
                b"Use POST /mcp for Streamable HTTP JSON-RPC requests",
                Some(("Allow", "POST, DELETE, OPTIONS")),
            );
        }
        ("OPTIONS", MCP_HTTP_ENDPOINT_PATH) => {
            write_http_response(
                stream,
                "204 No Content",
                "text/plain",
                b"",
                Some(("Allow", "POST, DELETE, OPTIONS")),
            );
        }
        ("DELETE", MCP_HTTP_ENDPOINT_PATH) => {
            write_http_response(stream, "204 No Content", "text/plain", b"", None);
        }
        ("POST", MCP_HTTP_ENDPOINT_PATH) => {
            let Ok(body_str) = std::str::from_utf8(&body) else {
                write_http_response(
                    stream,
                    "400 Bad Request",
                    "application/json",
                    br#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"Request body must be valid UTF-8"}}"#,
                    None,
                );
                return;
            };

            let session_id = session_header.as_deref().unwrap_or(default_session_id);
            let Some(token) = auth_bearer.as_deref().filter(|t| !t.is_empty()) else {
                write_jsonrpc_http_error(
                    stream,
                    "401 Unauthorized",
                    -32001,
                    "Missing Authorization Bearer token (anonymous loopback access is forbidden per ADR 0001)",
                );
                return;
            };

            // A dispatch that panics unwinds the connection thread and drops the socket, which the
            // client observes as ECONNRESET even though the request may have run. Catch it and answer
            // with a structured error instead.
            let dispatch = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine.handle_raw_frame(body_str, session_id, token)
            }));
            let Ok(dispatched) = dispatch else {
                write_jsonrpc_http_error(
                    stream,
                    "500 Internal Server Error",
                    -32603,
                    "MCP dispatch failed while the game thread was busy; inspect state and retry",
                );
                return;
            };
            match dispatched {
                Ok(Some(response_json)) => {
                    let bytes = frame_jsonrpc_response(&response_json, MAX_MCP_RESPONSE_BYTES);
                    write_http_response(
                        stream,
                        "200 OK",
                        "application/json; charset=utf-8",
                        &bytes,
                        Some(("Mcp-Session-Id", session_id)),
                    );
                }
                Ok(None) => {
                    write_http_response(
                        stream,
                        "202 Accepted",
                        "application/json; charset=utf-8",
                        b"",
                        Some(("Mcp-Session-Id", session_id)),
                    );
                }
                Err(McpError::ServiceUnavailable) => {
                    write_jsonrpc_http_error(
                        stream,
                        "503 Service Unavailable",
                        -32000,
                        "MCP service is not active (game stopped or module quiesced)",
                    );
                }
                Err(McpError::AuthorizationDenied(msg)) => {
                    write_jsonrpc_http_error(stream, "401 Unauthorized", -32001, &msg);
                }
                Err(err) => {
                    write_jsonrpc_http_error(stream, "400 Bad Request", -32600, &err.to_string());
                }
            }
        }
        _ => {
            write_http_response(stream, "404 Not Found", "text/plain", b"Not Found", None);
        }
    }
}
