#![forbid(unsafe_code)]

//! Readiness probe for the authenticated in-game MCP endpoint.
//!
//! The cold-start entry waits for the *authenticated* endpoint rather than for a process or a
//! window: only an admitted native MCP module that accepted the loopback bearer token answers
//! `tools/list`. The probe is restricted to loopback, sends one bounded JSON-RPC frame, and never
//! captures, activates or inputs anything.

use std::io::{Read as _, Write as _};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Maximum response body this probe accepts; an MCP catalog is far smaller.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Maximum response body a tool call accepts (a capture PNG is base64-encoded inline).
const MAX_TOOL_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Read/write budget for one probe.
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Read/write budget for one game tool call (region creation and city load can take seconds).
const TOOL_TIMEOUT: Duration = Duration::from_secs(90);
/// TCP connect budget; a local game endpoint accepts or refuses immediately when it is up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Validated loopback endpoint with the bearer-token file path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackEndpoint {
    /// Original URL reported back to the caller.
    pub url: String,
    /// Loopback host name (`127.0.0.1` or `localhost`).
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Request path (for example `/mcp/background-v1`).
    pub path: String,
    /// Path of the bearer token issued by the in-game MCP module.
    pub token_file: PathBuf,
}

/// Result of one authenticated readiness probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The endpoint accepted the token and listed the live catalog.
    Ready {
        /// Number of advertised tools.
        tool_count: usize,
        /// Advertised tool names.
        tool_names: Vec<String>,
    },
    /// The token file does not exist or is empty.
    TokenMissing,
    /// The endpoint answered but rejected the bearer token.
    Unauthenticated {
        /// HTTP status code.
        status: u16,
        /// Concrete response detail.
        detail: String,
    },
    /// The endpoint is not accepting connections (game or MCP mod not up yet).
    Unreachable {
        /// Concrete connection failure.
        detail: String,
    },
    /// The endpoint answered with an error or an unusable body.
    Rejected {
        /// HTTP status code.
        status: u16,
        /// Concrete response detail.
        detail: String,
    },
}

impl ProbeOutcome {
    /// True only when the authenticated catalog was read.
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// Stable machine-readable outcome token.
    pub const fn state(&self) -> &'static str {
        match self {
            Self::Ready { .. } => "ready",
            Self::TokenMissing => "token-missing",
            Self::Unauthenticated { .. } => "unauthenticated",
            Self::Unreachable { .. } => "unreachable",
            Self::Rejected { .. } => "rejected",
        }
    }

    /// Human-readable detail for the report.
    pub fn detail(&self) -> String {
        match self {
            Self::Ready { tool_count, .. } => {
                format!("authenticated catalog advertised {tool_count} tools")
            }
            Self::TokenMissing => "the bearer token file is missing or empty".into(),
            Self::Unauthenticated { status, detail } => {
                format!("endpoint refused the bearer token (HTTP {status}): {detail}")
            }
            Self::Unreachable { detail } => detail.clone(),
            Self::Rejected { status, detail } => {
                format!("endpoint answered HTTP {status} without a usable catalog: {detail}")
            }
        }
    }
}

impl LoopbackEndpoint {
    /// Validate `url` as a loopback HTTP endpoint and bind the token file path.
    ///
    /// A non-loopback URL is refused: the cold-start entry must never probe a remote host or send
    /// the local bearer token off the machine.
    pub fn new(url: &str, token_file: PathBuf) -> Result<Self, String> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            format!("cold-start endpoint must be plain http on loopback, got '{url}'")
        })?;
        if rest.contains('?') || rest.contains('#') || rest.contains('@') {
            return Err(format!(
                "cold-start endpoint must not carry query, fragment or userinfo: '{url}'"
            ));
        }
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() {
            return Err(format!("cold-start endpoint has no authority: '{url}'"));
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (host, remainder) = bracketed
                .split_once(']')
                .ok_or_else(|| format!("invalid IPv6 authority '{authority}'"))?;
            let port = match remainder.strip_prefix(':') {
                Some(port) => parse_port(port)?,
                None if remainder.is_empty() => 80,
                None => return Err(format!("invalid authority '{authority}'")),
            };
            (host.to_string(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host.to_string(), parse_port(port)?),
                None => (authority.to_string(), 80),
            }
        };
        if !is_loopback_host(&host) {
            return Err(format!(
                "cold-start endpoint must be loopback (127.0.0.1, localhost or [::1]), got '{host}'"
            ));
        }
        if path.is_empty() || !path.starts_with('/') {
            return Err(format!("cold-start endpoint path is invalid: '{path}'"));
        }
        Ok(Self {
            url: url.to_owned(),
            host,
            port,
            path,
            token_file,
        })
    }

    /// Read the bearer token issued by the in-game MCP module.
    pub fn bearer_token(&self) -> Result<String, String> {
        let raw = std::fs::read_to_string(&self.token_file)
            .map_err(|error| format!("read token file {}: {error}", self.token_file.display()))?;
        let token = raw.trim();
        if token.is_empty() {
            return Err(format!("token file {} is empty", self.token_file.display()));
        }
        if token
            .bytes()
            .any(|byte| byte == b'\r' || byte == b'\n' || byte == b'\0')
        {
            return Err(format!(
                "token file {} contains control characters",
                self.token_file.display()
            ));
        }
        Ok(token.to_owned())
    }

    /// Resolve the endpoint to loopback socket addresses only.
    fn loopback_addresses(&self) -> Result<Vec<SocketAddr>, String> {
        let resolved: Vec<SocketAddr> = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|error| format!("resolve {}:{}: {error}", self.host, self.port))?
            .collect();
        if resolved.is_empty() {
            return Err(format!(
                "{}:{} resolved to no address",
                self.host, self.port
            ));
        }
        for address in &resolved {
            if !address.ip().is_loopback() {
                return Err(format!(
                    "{}:{} resolved outside loopback ({})",
                    self.host,
                    self.port,
                    address.ip()
                ));
            }
        }
        Ok(resolved)
    }

    /// Run one authenticated `tools/list` probe against the live endpoint.
    pub fn probe(&self) -> ProbeOutcome {
        let token = match self.bearer_token() {
            Ok(token) => token,
            Err(_) => return ProbeOutcome::TokenMissing,
        };
        let addresses = match self.loopback_addresses() {
            Ok(addresses) => addresses,
            Err(detail) => return ProbeOutcome::Unreachable { detail },
        };
        let mut last_error = String::new();
        for address in addresses {
            match TcpStream::connect_timeout(&address, IO_TIMEOUT) {
                Ok(stream) => return exchange(&stream, self, &token),
                Err(error) => last_error = format!("connect {address}: {error}"),
            }
        }
        ProbeOutcome::Unreachable { detail: last_error }
    }

    /// Call one authenticated MCP tool and return its JSON-RPC `result` object.
    ///
    /// The call is restricted to the same validated loopback endpoint and bearer token as
    /// [`Self::probe`]. It is the single tool-call transport used by the QA flow orchestration;
    /// no desktop input, activation or capture happens here. A JSON-RPC error or a tool
    /// `isError` result becomes a concrete `Err` string; successful results keep the full
    /// MCP `result` envelope (`content` blocks, including base64 images, and `structuredContent`).
    ///
    /// # Errors
    ///
    /// Returns a concrete transport, authentication, JSON-RPC or tool-error message.
    pub fn call_tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.call_tool_with_timeout(name, arguments, TOOL_TIMEOUT)
    }

    /// Call one tool with an explicit request/response budget bounded by `timeout`.
    ///
    /// A connect failure may try the next resolved loopback address because no request bytes were
    /// sent. Once a connection was established, a write/read failure is returned immediately: the
    /// request may already have reached the game, so retrying a mutation on another address could
    /// duplicate it. Callers retry only read-only or idempotent operations, and only while their
    /// own deadline permits.
    ///
    /// # Errors
    ///
    /// Returns a concrete connect, transport, authentication, JSON-RPC or tool-error message.
    pub fn call_tool_with_timeout(
        &self,
        name: &str,
        arguments: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, String> {
        let token = self.bearer_token()?;
        let addresses = self.loopback_addresses()?;
        let deadline = Instant::now() + timeout;
        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "simoder-qa-flow",
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        })
        .to_string();
        let request = format!(
            "POST {} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.path,
            self.host,
            self.port,
            body.len()
        );
        let mut last_error = String::new();
        for address in addresses {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("tool call timed out before connecting".into());
            }
            match TcpStream::connect_timeout(&address, left.min(CONNECT_TIMEOUT)) {
                Ok(stream) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err("tool call timed out before sending".into());
                    }
                    return exchange_tool(&stream, &request, left);
                }
                Err(error) => last_error = format!("connect {address}: {error}"),
            }
        }
        Err(last_error)
    }
}

/// Parse and validate one decimal TCP port.
fn parse_port(raw: &str) -> Result<u16, String> {
    raw.parse::<u16>()
        .map_err(|error| format!("invalid port '{raw}': {error}"))
}

/// Accept the loopback host spellings and nothing else.
fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

/// Perform the request/response exchange over one connected socket.
fn exchange(stream: &TcpStream, endpoint: &LoopbackEndpoint, token: &str) -> ProbeOutcome {
    let body = r#"{"jsonrpc":"2.0","id":"simoder-cold-start","method":"tools/list","params":{}}"#;
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        endpoint.path,
        endpoint.host,
        endpoint.port,
        body.len()
    );
    if stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return ProbeOutcome::Unreachable {
            detail: "could not bound the endpoint socket timeout".into(),
        };
    }
    let mut writer = stream;
    if let Err(error) = writer.write_all(request.as_bytes()) {
        return ProbeOutcome::Unreachable {
            detail: format!("write request: {error}"),
        };
    }
    let mut response = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match writer.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                response.extend_from_slice(&chunk[..read]);
                if response.len() > MAX_RESPONSE_BYTES {
                    return ProbeOutcome::Rejected {
                        status: 0,
                        detail: format!("response exceeds {MAX_RESPONSE_BYTES} bytes"),
                    };
                }
            }
            Err(error) => {
                if response.is_empty() {
                    return ProbeOutcome::Unreachable {
                        detail: format!("read response: {error}"),
                    };
                }
                break;
            }
        }
    }
    decode_response(&response)
}

/// Decode one bounded HTTP/1.1 response into a probe outcome.
fn decode_response(response: &[u8]) -> ProbeOutcome {
    let text = String::from_utf8_lossy(response);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return ProbeOutcome::Rejected {
            status: 0,
            detail: "response has no HTTP header terminator".into(),
        };
    };
    let status_line = head.lines().next().unwrap_or_default();
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    let status = parts
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if !version.starts_with("HTTP/") || status == 0 {
        return ProbeOutcome::Rejected {
            status,
            detail: format!("invalid status line '{status_line}'"),
        };
    }
    if status == 401 || status == 403 {
        return ProbeOutcome::Unauthenticated {
            status,
            detail: truncate(body.trim()),
        };
    }
    if !(200..300).contains(&status) {
        return ProbeOutcome::Rejected {
            status,
            detail: truncate(body.trim()),
        };
    }
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body) else {
        return ProbeOutcome::Rejected {
            status,
            detail: format!("response body is not JSON: {}", truncate(body.trim())),
        };
    };
    if let Some(error) = parsed.get("error") {
        return ProbeOutcome::Rejected {
            status,
            detail: truncate(&error.to_string()),
        };
    }
    let Some(tools) = parsed
        .get("result")
        .and_then(|result| result.get("tools"))
        .and_then(serde_json::Value::as_array)
    else {
        return ProbeOutcome::Rejected {
            status,
            detail: "response result has no tools array".into(),
        };
    };
    ProbeOutcome::Ready {
        tool_count: tools.len(),
        tool_names: tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(serde_json::Value::as_str))
            .map(str::to_owned)
            .collect(),
    }
}

/// Clamp response detail so one hostile endpoint cannot flood the report.
fn truncate(text: &str) -> String {
    const LIMIT: usize = 512;
    if text.len() <= LIMIT {
        return text.to_owned();
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Exchange one authenticated `tools/call` request and return its MCP `result` envelope.
fn exchange_tool(
    stream: &TcpStream,
    request: &str,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    if stream.set_write_timeout(Some(timeout)).is_err()
        || stream.set_read_timeout(Some(timeout)).is_err()
    {
        return Err("could not bound the endpoint socket timeout".into());
    }
    let mut writer = stream;
    writer
        .write_all(request.as_bytes())
        .map_err(|error| format!("write tool request: {error}"))?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match writer.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                response.extend_from_slice(&chunk[..read]);
                if response.len() > MAX_TOOL_RESPONSE_BYTES {
                    return Err(format!(
                        "tool response exceeds {MAX_TOOL_RESPONSE_BYTES} bytes"
                    ));
                }
            }
            Err(error) => {
                if response.is_empty() {
                    return Err(format!("read tool response: {error}"));
                }
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&response);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Err("tool response has no HTTP header terminator".into());
    };
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status == 401 || status == 403 {
        return Err(format!(
            "endpoint refused the bearer token (HTTP {status}): {}",
            truncate(body.trim())
        ));
    }
    if !(200..300).contains(&status) {
        return Err(format!(
            "endpoint answered HTTP {status}: {}",
            truncate(body.trim())
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(body).map_err(|error| {
        format!(
            "tool response body is not JSON ({error}): {}",
            truncate(body.trim())
        )
    })?;
    if let Some(error) = parsed.get("error") {
        return Err(truncate(&error.to_string()));
    }
    let result = parsed
        .get("result")
        .cloned()
        .ok_or_else(|| "tool response has no JSON-RPC result".to_string())?;
    if result.get("isError").and_then(serde_json::Value::as_bool) == Some(true) {
        let detail = result
            .get("content")
            .and_then(serde_json::Value::as_array)
            .and_then(|blocks| {
                blocks
                    .iter()
                    .find_map(|block| block.get("text").and_then(serde_json::Value::as_str))
            })
            .unwrap_or("tool returned isError without detail");
        return Err(truncate(detail));
    }
    Ok(result)
}

#[cfg(test)]
#[path = "endpoint_tests.rs"]
mod tests;
