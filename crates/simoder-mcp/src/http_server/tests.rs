#![forbid(unsafe_code)]

//! Focused transport tests for response framing and bounded request-head parsing.

use super::*;

/// A response above the bound is replaced by one complete `payload_too_large` JSON-RPC
/// error carrying the observed and configured sizes; the id is preserved.
#[test]
fn response_above_the_limit_fails_closed_with_the_observed_size() {
    let response = json!({"jsonrpc": "2.0", "id": 7, "result": {"blob": "x".repeat(4096)}});
    let framed: JsonValue = serde_json::from_slice(&frame_jsonrpc_response(&response, 1024))
        .expect("valid JSON-RPC error");
    assert_eq!(framed["jsonrpc"], "2.0");
    assert_eq!(framed["id"], 7);
    assert_eq!(framed["error"]["code"], JSONRPC_PAYLOAD_TOO_LARGE_CODE);
    assert_eq!(framed["error"]["data"]["error"], "payload_too_large");
    assert_eq!(framed["error"]["data"]["limitBytes"], 1024);
    let observed = framed["error"]["data"]["observedBytes"]
        .as_u64()
        .expect("observed size");
    assert!(
        observed > 1024,
        "observed size is the serialized response length, not the payload"
    );
    assert!(
        framed["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("payload_too_large")
    );
}

/// The documented `64 MiB` transport bound fails closed instead of writing a truncated body.
#[test]
fn documented_response_limit_is_enforced() {
    assert_eq!(MAX_MCP_RESPONSE_BYTES, 64 * 1024 * 1024);
    let boundary =
        json!({"jsonrpc": "2.0", "id": 1, "result": {"blob": "x".repeat(MAX_MCP_RESPONSE_BYTES)}});
    let framed: JsonValue =
        serde_json::from_slice(&frame_jsonrpc_response(&boundary, MAX_MCP_RESPONSE_BYTES))
            .expect("valid JSON-RPC error");
    assert_eq!(framed["error"]["data"]["error"], "payload_too_large");
    assert_eq!(
        framed["error"]["data"]["limitBytes"],
        MAX_MCP_RESPONSE_BYTES
    );
    assert!(
        framed["error"]["data"]["observedBytes"]
            .as_u64()
            .unwrap_or(0)
            > MAX_MCP_RESPONSE_BYTES as u64
    );
}

/// A response under the bound is delivered byte for byte with no re-encoding.
#[test]
fn response_under_the_limit_is_serialized_verbatim() {
    let response = json!({"jsonrpc": "2.0", "id": 3, "result": {"task": "do it", "value": 1.5}});
    let expected = serde_json::to_vec(&response).expect("serialize reference response");
    assert_eq!(
        frame_jsonrpc_response(&response, MAX_MCP_RESPONSE_BYTES),
        expected
    );
}

/// The response bound is inclusive: a body exactly at the limit is delivered verbatim, while one
/// byte less replaces it with the complete typed error (id preserved, observed/limit reported).
#[test]
fn response_limit_boundary_is_exact_and_typed() {
    let response = json!({"jsonrpc": "2.0", "id": 7, "result": {"blob": "x".repeat(4096)}});
    let serialized = serde_json::to_vec(&response).expect("serialize boundary response");
    let exact = serialized.len();
    assert_eq!(
        frame_jsonrpc_response(&response, exact),
        serialized,
        "a response exactly at the limit is delivered verbatim"
    );
    let framed: JsonValue = serde_json::from_slice(&frame_jsonrpc_response(&response, exact - 1))
        .expect("limit error must be complete JSON");
    assert_eq!(framed["jsonrpc"], "2.0");
    assert_eq!(framed["id"], 7);
    assert!(framed.get("result").is_none());
    assert_eq!(framed["error"]["code"], JSONRPC_PAYLOAD_TOO_LARGE_CODE);
    assert_eq!(framed["error"]["data"]["error"], "payload_too_large");
    assert_eq!(framed["error"]["data"]["observedBytes"], exact);
    assert_eq!(framed["error"]["data"]["limitBytes"], exact - 1);
}

fn read_head(raw: &[u8]) -> Result<Vec<u8>, RequestHeadError> {
    read_request_head(&mut std::io::Cursor::new(raw))
}

/// `httparse` parses the request line and headers; the MCP-specific bounded fields keep their
/// case-insensitive, trim, query-strip and duplicate-agreement semantics.
#[test]
fn request_head_is_parsed_with_mcp_fields() {
    let raw = b"POST /mcp?probe=1 HTTP/1.1\r\nHost: 127.0.0.1:47391\r\nAuthorization: Bearer tok-1\r\nMcp-Session-Id: sess-1\r\nOrigin: http://127.0.0.1:47391\r\nContent-Length: 12\r\nContent-Type: application/json\r\n\r\n";
    let head = read_head(raw).expect("bounded head");
    let parsed = parse_request_head(&head).expect("httparse request head");
    assert_eq!(parsed.method, "POST");
    assert_eq!(parsed.path, "/mcp?probe=1");
    assert_eq!(parsed.content_length, 12);
    assert!(!parsed.is_chunked);
    assert_eq!(parsed.auth_bearer.as_deref(), Some("tok-1"));
    assert_eq!(parsed.session_header.as_deref(), Some("sess-1"));
    assert_eq!(parsed.host_header.as_deref(), Some("127.0.0.1:47391"));
    assert_eq!(
        parsed.origin_header.as_deref(),
        Some("http://127.0.0.1:47391")
    );
}

/// Malformed and oversized heads map to the documented bounded error shape (400/431) and never
/// panic or read past a line/header bound.
#[test]
fn malformed_and_oversized_request_heads_map_to_bounded_errors() {
    assert_eq!(
        parse_request_head(b"GET\r\n\r\n").unwrap_err(),
        RequestHeadError::MalformedRequestLine
    );
    assert_eq!(
        parse_request_head(b"GET / HTTP/1.1\r\nBad Header\r\n\r\n").unwrap_err(),
        RequestHeadError::MalformedHeaders
    );
    assert_eq!(
        read_head(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n").unwrap_err(),
        RequestHeadError::UnreadableHeaders
    );
    let mut long_line = b"GET /".to_vec();
    long_line.extend(std::iter::repeat_n(b'a', MAX_HTTP_LINE_BYTES));
    long_line.extend_from_slice(b" HTTP/1.1\r\n\r\n");
    assert_eq!(
        read_head(&long_line).unwrap_err(),
        RequestHeadError::UnreadableRequestLine
    );
    let mut many_headers = b"GET /health HTTP/1.1\r\n".to_vec();
    let value = "v".repeat(2048);
    for index in 0..20 {
        many_headers.extend_from_slice(format!("X-Fill-{index}: {value}\r\n").as_bytes());
    }
    many_headers.extend_from_slice(b"\r\n");
    assert_eq!(
        read_head(&many_headers).unwrap_err(),
        RequestHeadError::HeadersTooLarge
    );
    for (error, status, body) in [
        (
            RequestHeadError::UnreadableRequestLine,
            "400 Bad Request",
            b"Malformed or oversized HTTP request line".as_slice(),
        ),
        (
            RequestHeadError::MalformedRequestLine,
            "400 Bad Request",
            b"Malformed HTTP request line".as_slice(),
        ),
        (
            RequestHeadError::UnreadableHeaders,
            "400 Bad Request",
            b"Malformed or oversized HTTP headers".as_slice(),
        ),
        (
            RequestHeadError::HeadersTooLarge,
            "431 Request Header Fields Too Large",
            b"HTTP headers exceed limit".as_slice(),
        ),
        (
            RequestHeadError::MalformedHeaders,
            "400 Bad Request",
            b"Malformed HTTP headers".as_slice(),
        ),
        (
            RequestHeadError::InvalidContentLength,
            "400 Bad Request",
            b"Malformed Content-Length".as_slice(),
        ),
    ] {
        assert_eq!(error.response(), (status, body));
    }
}

/// `Content-Length` accepts digits only, tolerates an identical duplicate, and rejects a
/// conflicting duplicate or a non-numeric value (HTTP request-smuggling guard).
#[test]
fn content_length_edge_cases_are_strict_and_bounded() {
    let parse = |headers: &str| {
        let raw = format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}\r\n");
        parse_request_head(&read_head(raw.as_bytes()).expect("head"))
    };
    assert_eq!(parse("Content-Length: 12\r\n").unwrap().content_length, 12);
    assert_eq!(
        parse("Content-Length: 5\r\nContent-Length: 5\r\n")
            .unwrap()
            .content_length,
        5
    );
    assert_eq!(
        parse("Content-Length: 5\r\nContent-Length: 6\r\n").unwrap_err(),
        RequestHeadError::InvalidContentLength
    );
    assert_eq!(
        parse("Content-Length: abc\r\n").unwrap_err(),
        RequestHeadError::InvalidContentLength
    );
    assert_eq!(
        parse("Content-Length: \r\n").unwrap_err(),
        RequestHeadError::InvalidContentLength
    );
    let chunked = parse("Transfer-Encoding: chunked\r\nContent-Length: 5\r\n").unwrap();
    assert!(
        chunked.is_chunked,
        "Transfer-Encoding: chunked is preserved"
    );
    assert_eq!(
        chunked.content_length, 5,
        "the raw Content-Length value stays visible"
    );
}

/// Chunked framing uses `httparse::parse_chunk_size`; valid chunks/trailers arrive whole, a
/// malformed size or missing CRLF is rejected, and the frame bound maps to `TooLarge`.
#[test]
fn chunked_body_edge_cases_are_bounded() {
    let mut valid = std::io::Cursor::new(
        b"4;ext=1\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Trailer: yes\r\n\r\n".as_slice(),
    );
    assert_eq!(
        read_chunked_body(&mut valid, 1024).expect("valid chunked body"),
        b"Wikipedia"
    );
    let mut bad_size = std::io::Cursor::new(b"zz\r\nhello\r\n0\r\n\r\n".as_slice());
    assert!(matches!(
        read_chunked_body(&mut bad_size, 1024),
        Err(ChunkedReadError::Malformed)
    ));
    let mut missing_crlf = std::io::Cursor::new(b"4\r\nWikiXX0\r\n\r\n".as_slice());
    assert!(matches!(
        read_chunked_body(&mut missing_crlf, 1024),
        Err(ChunkedReadError::Malformed)
    ));
    let mut too_large = std::io::Cursor::new(b"5\r\nWikipedia\r\n0\r\n\r\n".as_slice());
    assert!(matches!(
        read_chunked_body(&mut too_large, 4),
        Err(ChunkedReadError::TooLarge)
    ));
    let mut eof_before_chunk = std::io::Cursor::new(b"4\r\nWi".as_slice());
    assert!(matches!(
        read_chunked_body(&mut eof_before_chunk, 1024),
        Err(ChunkedReadError::Malformed)
    ));
}
