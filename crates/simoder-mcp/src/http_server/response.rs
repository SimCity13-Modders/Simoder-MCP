#![forbid(unsafe_code)]

//! JSON-RPC response framing, loopback authority validation and raw HTTP response writing.
//!
//! A response above the transport bound fails closed as a complete JSON-RPC error; a write failure
//! is logged and bounded by the connection teardown path.

use super::*;

/// Serialize one JSON-RPC response and enforce the documented transport response bound.
///
/// Returns the complete body to write. A response above `limit` is replaced by a small, complete
/// [`JSONRPC_PAYLOAD_TOO_LARGE_CODE`] error carrying the observed and limit byte counts, so the
/// transport never writes a truncated body or drops the connection for an oversized result.
pub(super) fn frame_jsonrpc_response(response: &JsonValue, limit: usize) -> Vec<u8> {
    let serialized = match serde_json::to_vec(response) {
        Ok(serialized) => serialized,
        Err(error) => {
            eprintln!("Simoder MCP: failed to serialize JSON-RPC response: {error}");
            return jsonrpc_error_bytes(
                response.get("id").cloned().unwrap_or(JsonValue::Null),
                -32603,
                "Internal error serializing the JSON-RPC response",
                None,
            );
        }
    };
    if serialized.len() <= limit {
        return serialized;
    }
    let observed = serialized.len();
    jsonrpc_error_bytes(
        response.get("id").cloned().unwrap_or(JsonValue::Null),
        JSONRPC_PAYLOAD_TOO_LARGE_CODE,
        &format!(
            "payload_too_large: the JSON-RPC response is {observed} bytes, above the {limit}-byte MCP response limit"
        ),
        Some(json!({
            "error": "payload_too_large",
            "observedBytes": observed,
            "limitBytes": limit,
        })),
    )
}

/// Serialize a JSON-RPC error envelope, falling back to a fixed mask-free body if serialization fails.
pub(super) fn jsonrpc_error_bytes(
    id: JsonValue,
    code: i64,
    message: &str,
    data: Option<JsonValue>,
) -> Vec<u8> {
    let mut error = json!({ "code": code, "message": message });
    if let Some(data) = data
        && let Some(fields) = error.as_object_mut()
    {
        fields.insert("data".to_string(), data);
    }
    let envelope = json!({ "jsonrpc": "2.0", "id": id, "error": error });
    serde_json::to_vec(&envelope).unwrap_or_else(|_| {
        br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Internal error framing the JSON-RPC response"}}"#.to_vec()
    })
}

pub(super) fn write_jsonrpc_http_error(
    stream: &mut TcpStream,
    status: &str,
    code: i64,
    message: &str,
) {
    let bytes = jsonrpc_error_bytes(JsonValue::Null, code, message, None);
    write_http_response(
        stream,
        status,
        "application/json; charset=utf-8",
        &bytes,
        None,
    );
}

pub(super) fn is_valid_loopback_host(host: Option<&str>) -> bool {
    let Some(raw) = host.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    is_loopback_authority(raw)
}

pub(super) fn is_valid_loopback_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let rest = if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        &trimmed[7..]
    } else if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    !authority.is_empty() && is_loopback_authority(authority)
}

pub(super) fn is_loopback_authority(authority: &str) -> bool {
    if let Some(rest) = authority.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port
        && (p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

pub(super) fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_header: Option<(&str, &str)>,
) {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some((k, v)) = extra_header {
        header.push_str(&format!("{k}: {v}\r\n"));
    }
    header.push_str("\r\n");
    if let Err(error) = stream
        .write_all(header.as_bytes())
        .and_then(|()| stream.write_all(body))
        .and_then(|()| stream.flush())
    {
        eprintln!("Simoder MCP: failed to write HTTP response: {error}");
    }
}
