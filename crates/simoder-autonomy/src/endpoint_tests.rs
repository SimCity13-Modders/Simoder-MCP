#![forbid(unsafe_code)]

//! Unit tests for loopback endpoint validation, probing and classification.

use super::*;

/// Only loopback HTTP endpoints are accepted.
#[test]
fn endpoint_validation_rejects_remote_and_non_http_urls() {
    let token = PathBuf::from("token.txt");
    assert!(
        LoopbackEndpoint::new("http://127.0.0.1:47391/mcp/background-v1", token.clone()).is_ok()
    );
    assert!(LoopbackEndpoint::new("http://localhost:47391/mcp", token.clone()).is_ok());
    assert!(LoopbackEndpoint::new("http://[::1]:47391/mcp", token.clone()).is_ok());
    for url in [
        "https://127.0.0.1:47391/mcp",
        "http://example.test:47391/mcp",
        "http://127.0.0.1:47391/mcp?x=1",
        "http://user@127.0.0.1:47391/mcp",
        "ftp://127.0.0.1/mcp",
    ] {
        assert!(LoopbackEndpoint::new(url, token.clone()).is_err(), "{url}");
    }
}

/// A response without a catalog is refused instead of treated as ready.
/// Read one HTTP request (head + Content-Length body) from a loopback mock server.
fn read_request(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&data);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if body.len() >= length {
            break;
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// A successful tool call carries the bearer token and returns the MCP result envelope.
#[test]
fn call_tool_returns_the_result_envelope_over_loopback() {
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("token.txt");
    std::fs::write(&token_path, "test-token").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&mut stream);
        assert!(request.contains("Authorization: Bearer test-token"));
        assert!(request.contains("simcity_get_startup_state"));
        let body = r#"{"jsonrpc":"2.0","id":"simoder-qa-flow","result":{"content":[],"structuredContent":{"stage":"mainMenu"}}}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        let _ = stream.flush();
        let _ = stream.shutdown(std::net::Shutdown::Write);
        std::thread::sleep(Duration::from_millis(20));
    });
    let endpoint = LoopbackEndpoint::new(
        &format!("http://127.0.0.1:{port}/mcp/background-v1"),
        token_path,
    )
    .unwrap();
    let result = endpoint
        .call_tool("simcity_get_startup_state", serde_json::json!({}))
        .expect("tool result");
    assert_eq!(result["structuredContent"]["stage"], "mainMenu");
    server.join().unwrap();
}

/// After a request reached the endpoint, its transport failure is returned instead of retried.
#[test]
fn call_tool_does_not_retry_after_the_request_was_sent() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("token.txt");
    std::fs::write(&token_path, "test-token").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = accepted.clone();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    counter.fetch_add(1, Ordering::SeqCst);
                    let _ = read_request(&mut stream);
                    // Truncated response: the request was delivered, so no retry is allowed.
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n{");
                    drop(stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let endpoint = LoopbackEndpoint::new(
        &format!("http://127.0.0.1:{port}/mcp/background-v1"),
        token_path,
    )
    .unwrap();
    assert!(
        endpoint
            .call_tool_with_timeout(
                "simcity_create_sandbox_region",
                serde_json::json!({"regionName": "QA", "templateId": 1}),
                Duration::from_secs(2),
            )
            .is_err()
    );
    server.join().unwrap();
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "mutation must not be replayed"
    );
}

/// A silent endpoint is bounded by the explicit per-call timeout.
#[test]
fn call_tool_timeout_bounds_a_silent_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("token.txt");
    std::fs::write(&token_path, "test-token").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_request(&mut stream);
        // Deliberately never answer; the client must time out on its own.
        std::thread::sleep(Duration::from_millis(900));
    });
    let endpoint = LoopbackEndpoint::new(
        &format!("http://127.0.0.1:{port}/mcp/background-v1"),
        token_path,
    )
    .unwrap();
    let started = Instant::now();
    let error = endpoint
        .call_tool_with_timeout(
            "simcity_get_startup_state",
            serde_json::json!({}),
            Duration::from_millis(300),
        )
        .expect_err("silent endpoint must time out");
    assert!(started.elapsed() < Duration::from_millis(800), "{error}");
    let lower = error.to_ascii_lowercase();
    assert!(
        lower.contains("timed out")
            || lower.contains("10060")
            || lower.contains("read tool response"),
        "{error}"
    );
    server.join().unwrap();
}

/// A response without a catalog is refused instead of treated as ready.
#[test]
fn probe_decoding_requires_an_authenticated_catalog() {
    let ready =
        b"HTTP/1.1 200 OK\r\nContent-Length: 31\r\n\r\n{\"result\":{\"tools\":[{\"name\":\"x\"}]}}";
    assert_eq!(
        decode_response(ready),
        ProbeOutcome::Ready {
            tool_count: 1,
            tool_names: vec!["x".into()]
        }
    );
    assert!(matches!(
        decode_response(b"HTTP/1.1 401 Unauthorized\r\n\r\nnope"),
        ProbeOutcome::Unauthenticated { status: 401, .. }
    ));
    assert!(matches!(
        decode_response(b"HTTP/1.1 200 OK\r\n\r\n{\"result\":{}}"),
        ProbeOutcome::Rejected { .. }
    ));
    assert!(matches!(
        decode_response(b"not http"),
        ProbeOutcome::Rejected { .. }
    ));
}
