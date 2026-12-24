#![forbid(unsafe_code)]

//! Unit tests for the one-command QA flow and its transport helpers.

use super::*;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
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

fn tool_result(payload: serde_json::Value) -> String {
    let body = serde_json::json!({"jsonrpc":"2.0","id":"simoder-qa-flow","result":{"content":[],"structuredContent":payload}}).to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// One-command fresh-region flow creates, claims, loads, gates on the in-game UI and records
/// the capture identity and bytes through a loopback mock of the MCP transport.
#[test]
fn run_qa_flow_creates_claims_loads_gates_ui_and_captures() {
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("token.txt");
    fs::write(&token_path, "test-token").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        let mut stage = "mainMenu".to_string();
        let mut claimed = false;
        let mut ui_phase = "ingame.hud".to_string();
        while !server_stop.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(_) => break,
            };
            stream.set_nonblocking(false).unwrap();
            let request = read_http_request(&mut stream);
            let body = request
                .split_once("\r\n\r\n")
                .map(|(_, body)| body)
                .unwrap_or("");
            let call: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let name = call["params"]["name"].as_str().unwrap_or("");
            let payload = match name {
                "simcity_get_startup_state" => serde_json::json!({"stage": stage}),
                "simcity_get_region_templates" => {
                    serde_json::json!({"regionTemplates":[{"key":"42","name":"test"}]})
                }
                "simcity_create_sandbox_region" => serde_json::json!({"completed": true}),
                "simcity_get_regions" => {
                    serde_json::json!({"regions":[{"id":7,"name":"QA Region","boxes":[{"id":9,"uid":1030,"isClaimed":claimed}]}]})
                }
                "simcity_claim_city" => {
                    claimed = true;
                    serde_json::json!({"completed": true})
                }
                "simcity_load_city" => {
                    stage = "inCity".to_string();
                    ui_phase = "loading".to_string();
                    serde_json::json!({"completed": true})
                }
                "simoder_get_ui_state" => {
                    if ui_phase == "loading" {
                        ui_phase = "ingame.hud".to_string();
                    }
                    serde_json::json!({"result":{"uiHost":{"lastPhase": ui_phase}}})
                }
                "simcity_capture_window" => serde_json::json!({
                    "envelope": true,
                    "metadata": {"captureId": "000000000000002a"}
                }),
                other => panic!("unexpected tool call {other}"),
            };
            let response = if payload.get("envelope") == Some(&serde_json::Value::Bool(true)) {
                let body = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": "simoder-qa-flow",
                    "result": {
                        "content": [{"type": "image", "data": "AAEC"}],
                        "structuredContent": {"metadata": payload["metadata"]}
                    }
                })
                .to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                tool_result(payload)
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let endpoint = LoopbackEndpoint::new(
        &format!("http://127.0.0.1:{port}/mcp/background-v1"),
        token_path,
    )
    .unwrap();
    let capture_path = dir.path().join("capture.png");
    let options = QaFlowOptions {
        fresh_region: Some("test".into()),
        region_name: Some("QA Region".into()),
        claim_uid: Some(1030),
        capture: Some(capture_path.clone()),
        settle: Duration::ZERO,
        timeout: Duration::from_secs(15),
        ..QaFlowOptions::default()
    };
    let report = run_qa_flow(&endpoint, &options);
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(report.outcome, "ok", "{report:?}");
    assert_eq!(report.region_id, Some(7));
    assert_eq!(report.city_uid, Some(1030));
    assert_eq!(report.box_id, Some(9));
    assert_eq!(report.capture_bytes, Some(3));
    assert_eq!(report.capture_id.as_deref(), Some("000000000000002a"));
    assert_eq!(fs::read(&capture_path).unwrap(), vec![0, 1, 2]);
    assert!(
        report
            .steps
            .iter()
            .any(|step| step == "ui phase: ingame.hud")
    );
}

#[test]
fn helper_rules_match_the_capture_and_operation_contracts() {
    assert!(ui_is_ingame("ingame.hud"));
    assert!(ui_is_ingame("ingame"));
    assert!(!ui_is_ingame("ingame.options"));
    assert!(!ui_is_ingame("loading"));
    assert!(!ui_is_ingame("main.menu"));
    assert!(is_transient("connect 127.0.0.1:47391: os error 10061"));
    assert!(!is_transient("endpoint refused the bearer token"));
    assert!(operation_result(&serde_json::json!({"completed": true})).is_ok());
    assert!(
        operation_result(&serde_json::json!({"completed": false, "reason": "denied"})).is_err()
    );
}

#[test]
fn base64_decodes_standard_padded_payloads() {
    assert_eq!(decode_base64("SGVsbG8=").unwrap(), b"Hello");
    assert_eq!(decode_base64("SGVsbG8").unwrap(), b"Hello");
    assert_eq!(decode_base64("AAEC").unwrap(), vec![0, 1, 2]);
    assert_eq!(decode_base64("").unwrap(), Vec::<u8>::new());
    assert!(decode_base64("@@").is_err());
}
