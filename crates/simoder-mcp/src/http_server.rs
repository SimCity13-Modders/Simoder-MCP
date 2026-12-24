#![forbid(unsafe_code)]

//! In-process Streamable HTTP (`127.0.0.1:47391/mcp`) transport server hosted inside `simoder_mcp.dll`
//! when `SimCity.exe` is running and `simoder.devtools.mcp` is admitted (`ADR 0001`).
//!
//! Enforces loopback-only default binding, bounded request framing ([`MAX_MCP_FRAME_BYTES`]),
//! bounded response framing ([`MAX_MCP_RESPONSE_BYTES`]), client authorization (`McpAuthManager`),
//! graceful response delivery, and immediate shutdown on `QuiesceV2` / process exit.
//!
//! # Response framing
//!
//! Every JSON-RPC response is serialized in full and answered with an exact `Content-Length` and a
//! single `application/json` body; there is no SSE or chunked response path. A capture result
//! carries a base64 `image/png` content block plus its `structuredContent`, so one response can be
//! several megabytes. A response above [`MAX_MCP_RESPONSE_BYTES`] is replaced by a complete, small
//! JSON-RPC error (`payload_too_large`, observed and limit byte counts in `error.data`) instead of
//! a truncated body or a dropped connection.
//!
//! # Connection teardown
//!
//! After writing a response the worker waits, boundedly, for the client to close its side before the
//! socket is dropped. Windows aborts a connection whose response bytes are still queued in the send
//! buffer when the owning handle closes, which cut multi-megabyte capture responses at roughly one
//! socket buffer and surfaced to the client as `ECONNRESET`; the last response byte is acknowledged
//! before teardown.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_CONCURRENT_CONNECTIONS: usize = 16;
const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_HTTP_LINE_BYTES: usize = 8 * 1024;
/// Maximum request header fields handed to `httparse`; a request above it is bounded like an
/// oversized header block (`431`), never an unbounded allocation.
const MAX_HTTP_HEADERS: usize = 64;

mod dispatch;
mod head;
mod response;

use dispatch::*;
use head::*;
use response::*;

struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

use parking_lot::Mutex;
use serde_json::{Value as JsonValue, json};

use crate::config::{
    JSONRPC_PAYLOAD_TOO_LARGE_CODE, MAX_MCP_FRAME_BYTES, MAX_MCP_RESPONSE_BYTES,
    MCP_HTTP_BACKGROUND_PATH, MCP_HTTP_ENDPOINT_PATH, MCP_HTTP_HEALTH_PATH, MCP_SERVER_NAME,
    MCP_SERVER_VERSION,
};
use crate::protocol::McpServerEngine;
use crate::types::McpError;

/// Active handle to the background Streamable HTTP MCP listener thread.
pub struct McpHttpServerHandle {
    local_addr: SocketAddr,
    stop_flag: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl McpHttpServerHandle {
    /// Validate `bind_addr_str`, bind a loopback TCP listener, and start the HTTP worker thread.
    ///
    /// Unconditionally rejects non-loopback bind addresses because plaintext HTTP without TLS and
    /// certificate validation violates `ADR 0001`.
    pub fn start(
        bind_addr_str: &str,
        engine: Arc<McpServerEngine>,
        default_session_id: String,
        _default_token: String,
        _require_explicit_token: bool,
    ) -> Result<Self, String> {
        let addr: SocketAddr = bind_addr_str
            .parse()
            .map_err(|e| format!("invalid MCP HTTP bind address '{bind_addr_str}': {e}"))?;

        if !addr.ip().is_loopback() {
            return Err(format!(
                "refusing non-loopback MCP bind address '{addr}': plaintext HTTP is forbidden outside loopback; TLS and certificate validation are required (ADR 0001)"
            ));
        }

        let listener =
            TcpListener::bind(addr).map_err(|e| format!("failed to bind MCP HTTP {addr}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("failed to inspect local MCP HTTP address: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to configure nonblocking MCP HTTP listener: {e}"))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);

        let handle = thread::Builder::new()
            .name("simoder-mcp-http".to_string())
            .spawn(move || {
                accept_loop(listener, worker_stop, engine, default_session_id);
            })
            .map_err(|e| format!("failed to spawn MCP HTTP thread: {e}"))?;

        Ok(Self {
            local_addr,
            stop_flag,
            worker: Mutex::new(Some(handle)),
        })
    }

    /// Return the actual bound loopback [`SocketAddr`].
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signal the HTTP listener thread to terminate and wait briefly for it to exit.
    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for McpHttpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(
    listener: TcpListener,
    stop_flag: Arc<AtomicBool>,
    engine: Arc<McpServerEngine>,
    default_session_id: String,
) {
    let active_connections = Arc::new(AtomicUsize::new(0));
    while !stop_flag.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((mut stream, _peer)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                // A response can be large (the scrui UI tree is the largest one); a 5 s write cutoff
                // truncated it and the client observed ECONNRESET although the tool had run.
                let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
                let acquired =
                    active_connections.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                        (n < MAX_CONCURRENT_CONNECTIONS).then_some(n + 1)
                    });
                if acquired.is_err() {
                    write_jsonrpc_http_error(
                        &mut stream,
                        "503 Service Unavailable",
                        -32000,
                        "Too many concurrent MCP HTTP connections",
                    );
                    continue;
                }
                let guard = ConnectionGuard(Arc::clone(&active_connections));
                let conn_engine = Arc::clone(&engine);
                let conn_session = default_session_id.clone();
                static LAST_SPAWN_ERR_MS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                if let Err(error) = thread::Builder::new()
                    .name("simoder-mcp-conn".to_string())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream, &conn_engine, &conn_session);
                    })
                {
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    let prev = LAST_SPAWN_ERR_MS.load(Ordering::Relaxed);
                    if now_ms.saturating_sub(prev) >= 5000
                        && LAST_SPAWN_ERR_MS
                            .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                    {
                        eprintln!("Simoder MCP: failed to start connection worker: {error}");
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

#[cfg(test)]
mod tests;
