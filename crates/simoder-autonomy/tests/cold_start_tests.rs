#![forbid(unsafe_code)]

//! Cold-start tests: concrete blocked classification and a loopback readiness fixture.
//!
//! These tests never launch a URI and never touch the installed game; the readiness case uses a
//! one-shot loopback HTTP fixture that answers the authenticated `tools/list` frame.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use simoder_autonomy::cold_start::{
    BlockedEvidence, ColdStartOptions, MCP_MOD_DLL_RELATIVE_PATH, MCP_TOKEN_RELATIVE_PATH,
    classify_blocked, exit_code, run,
};
use simoder_autonomy::endpoint::ProbeOutcome;

/// Evidence for a running, installed game whose authenticated endpoint is ready.
fn ready_evidence() -> BlockedEvidence {
    BlockedEvidence {
        launch_error: None,
        game_running: true,
        launcher_processes: Vec::new(),
        mcp_mod_installed: true,
        token_present: true,
        last_probe: ProbeOutcome::Ready {
            tool_count: 1,
            tool_names: vec!["simcity_get_startup_state".into()],
        },
        game_window_titles: vec!["SimCity".into()],
        foreground_title: Some("SimCity".into()),
    }
}

/// A launch refused by the shell is the first concrete block.
#[test]
fn shell_launch_failure_is_reported_concretely() {
    let mut evidence = ready_evidence();
    evidence.launch_error = Some("ShellExecuteW rejected the launch URI with code 2".into());
    let blocked = classify_blocked(&evidence);
    assert_eq!(blocked.reason, "launch-failed");
    assert!(blocked.detail.contains("code 2"));
}

/// A game that never starts is distinguished from an EA App sign-in/update gate.
#[test]
fn unstarted_game_reports_the_launcher_gate() {
    let mut evidence = ready_evidence();
    evidence.game_running = false;
    let blocked = classify_blocked(&evidence);
    assert_eq!(blocked.reason, "game-not-running");
    evidence.launcher_processes = vec!["EADesktop.exe".into()];
    let blocked = classify_blocked(&evidence);
    assert_eq!(blocked.reason, "ea-app-sign-in-or-update-required");
    assert!(blocked.detail.contains("EADesktop.exe"));
}

/// A missing DevTool installation is reported before any endpoint diagnosis.
#[test]
fn missing_devtool_installation_is_reported() {
    let mut evidence = ready_evidence();
    evidence.mcp_mod_installed = false;
    let blocked = classify_blocked(&evidence);
    assert_eq!(blocked.reason, "mcp-mod-not-installed");
    assert!(blocked.detail.contains(MCP_MOD_DLL_RELATIVE_PATH));
}

/// Login, update and consent window gates are mapped to concrete reasons.
#[test]
fn login_update_and_consent_gates_are_classified_from_observed_titles() {
    let cases = [
        ("EA App - Update required", "update-required"),
        ("Sign in to your EA account", "login-required"),
        ("Terms of Service agreement", "consent-required"),
    ];
    for (title, expected) in cases {
        let mut evidence = ready_evidence();
        evidence.game_window_titles = vec![title.to_owned()];
        evidence.foreground_title = Some(title.to_owned());
        let blocked = classify_blocked(&evidence);
        assert_eq!(blocked.reason, expected, "title '{title}'");
        assert!(blocked.detail.contains(title));
    }
}

/// An unissued token names the pending native-trust/loading gate instead of guessing a reason.
#[test]
fn unissued_mcp_token_is_a_concrete_block() {
    let mut evidence = ready_evidence();
    evidence.token_present = false;
    evidence.last_probe = ProbeOutcome::TokenMissing;
    let blocked = classify_blocked(&evidence);
    assert_eq!(blocked.reason, "mcp-token-not-issued");
    assert!(blocked.detail.contains(MCP_TOKEN_RELATIVE_PATH));
    assert!(blocked.detail.contains("Native DLLs"));
}

/// Endpoint authentication failures stay distinguishable from transport unavailability.
#[test]
fn endpoint_failures_are_classified_by_their_concrete_state() {
    let mut evidence = ready_evidence();
    evidence.last_probe = ProbeOutcome::Unauthenticated {
        status: 401,
        detail: "unknown bearer token".into(),
    };
    assert_eq!(classify_blocked(&evidence).reason, "authentication-refused");
    evidence.last_probe = ProbeOutcome::Rejected {
        status: 400,
        detail: "Unexpected HTTP body".into(),
    };
    assert_eq!(classify_blocked(&evidence).reason, "mcp-endpoint-rejected");
    evidence.last_probe = ProbeOutcome::Unreachable {
        detail: "connect 127.0.0.1:47391: refused".into(),
    };
    assert_eq!(classify_blocked(&evidence).reason, "mcp-endpoint-not-ready");
}

/// The report exit code is the automation contract: ready, blocked, unqualified.
#[test]
fn exit_codes_map_to_the_outcome() {
    let mut options = ColdStartOptions::for_game_root(PathBuf::from("fixture-root"));
    options.launch = false;
    options.timeout = Duration::from_millis(1);
    options.poll_interval = Duration::from_millis(1);
    options.endpoint_url = "http://127.0.0.1:1/mcp/background-v1".into();
    let report = run(&options);
    assert_eq!(report.outcome, "blocked");
    assert_eq!(exit_code(&report), 2);
    assert!(report.launch.uri.is_none());
    assert!(!report.launch.requested);
}

/// An invalid endpoint is refused before the game is touched.
#[test]
fn invalid_endpoint_is_a_concrete_block_without_a_launch_request() {
    let mut options = ColdStartOptions::for_game_root(PathBuf::from("fixture-root"));
    options.launch = false;
    options.endpoint_url = "http://example.test:47391/mcp".into();
    let report = run(&options);
    assert_eq!(report.outcome, "blocked");
    assert_eq!(report.blocked_reason.as_deref(), Some("invalid-endpoint"));
    assert!(!report.launch.requested);
    assert_eq!(report.endpoint.attempts, 0);
}

/// Serve one authenticated `tools/list` response on a loopback fixture and return its URL.
fn spawn_ready_endpoint() -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback fixture");
    let address = listener.local_addr().expect("fixture address");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        // Read the complete request: headers plus the declared body. Stopping at the header
        // terminator would leave body bytes unread and make the close an RST that discards the
        // response.
        let mut request = [0u8; 4096];
        let mut read = 0usize;
        let mut expected_total = None;
        while read < request.len() {
            match stream.read(&mut request[read..]) {
                Ok(0) => break,
                Ok(count) => {
                    read += count;
                    if expected_total.is_none()
                        && let Some(position) = request[..read]
                            .windows(4)
                            .position(|window| window == b"\r\n\r\n")
                    {
                        let head = String::from_utf8_lossy(&request[..position]);
                        let content_length = head
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("Content-Length:")
                                    .map(str::trim)
                                    .and_then(|value| value.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        expected_total = Some(position + 4 + content_length);
                    }
                    if expected_total.is_some_and(|total| read >= total) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&request[..read]).to_string();
        let _ = sender.send(text);
        let body = r#"{"jsonrpc":"2.0","id":"simoder-cold-start","result":{"tools":[{"name":"simcity_get_startup_state"},{"name":"simcity_capture_window"}]}}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        // Drain anything still pending and half-close before dropping the socket, so the client
        // always reads a complete response instead of a reset discard.
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
        let mut leftover = [0u8; 64];
        let _ = stream.read(&mut leftover);
        let _ = stream.shutdown(std::net::Shutdown::Write);
        std::thread::sleep(Duration::from_millis(20));
    });
    (format!("http://{address}/mcp/background-v1"), receiver)
}

/// The cold-start entry becomes ready only after the authenticated catalog is read.
#[test]
fn authenticated_endpoint_readiness_is_measured_without_a_launch() {
    let directory = tempfile::tempdir().expect("tempdir");
    let token_file = directory.path().join("simoder").join("mcp_token.txt");
    std::fs::create_dir_all(token_file.parent().expect("token parent")).expect("token directory");
    std::fs::write(&token_file, "fixture-bearer-token\n").expect("write token");
    let (url, request) = spawn_ready_endpoint();
    let mut options = ColdStartOptions::for_game_root(directory.path().to_path_buf());
    options.endpoint_url = url.clone();
    options.token_file = token_file.clone();
    options.launch = false;
    options.timeout = Duration::from_secs(5);
    options.poll_interval = Duration::from_millis(10);
    let report = run(&options);
    assert!(report.endpoint.ready, "{report:#?}");
    assert_eq!(report.endpoint.state, "ready");
    assert_eq!(report.endpoint.tool_count, Some(2));
    assert!(!report.launch.requested);
    assert!(report.launch.uri.is_none());
    assert!(
        report.outcome == "ready" || report.outcome == "unqualified",
        "unexpected outcome {}",
        report.outcome
    );
    assert_eq!(report.outcome == "ready", report.activation.qualified);
    let request = request
        .recv_timeout(Duration::from_secs(5))
        .expect("request observed");
    assert!(
        request.starts_with("POST /mcp/background-v1 HTTP/1.1"),
        "{request}"
    );
    assert!(
        request.contains("Authorization: Bearer fixture-bearer-token"),
        "{request}"
    );
    assert!(request.contains("\"method\":\"tools/list\""), "{request}");
}
