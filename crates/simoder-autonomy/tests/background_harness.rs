#![forbid(unsafe_code)]

//! MCP-side background-acceptance harness with an independent observer process.
//!
//! The test starts `simoder-background-observer` as a separate process, waits for its ready
//! handshake, drives the MCP shadow operations (`simcity_enter_game`, `simcity_load_city`) and
//! `simcity_capture_window` against a synthetic host, then stops the observer and checks that the
//! foreground window, cursor position and input stream are unchanged. The synthetic host's window
//! state proves the MCP capture contract: capturing an obscured window returns a frame while a
//! minimized window returns the structured `no_frame` state.
//!
//! The combined report is written to a repository-ignored writable directory and its path is
//! printed, so the acceptance run leaves a machine-readable record. The report directory defaults
//! to `target/background-acceptance` and can be overridden with `SIMODER_BACKGROUND_ACCEPTANCE_DIR`
//! (exact directory) or `SIMODER_EVIDENCE_DIR` (evidence root, report in its `background-acceptance`
//! subdirectory); see [docs/background-acceptance.md](../../../docs/background-acceptance.md).

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as JsonValue, json};
use simoder_autonomy::observer::ObserverReport;
use simoder_autonomy::report::write_json_atomic;
use simoder_mcp::{
    AuthorizedGameOperationFn, GameOperationFn, LiveHostBackend, McpAuthManager, McpServerEngine,
    McpToolError, NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult,
};

/// Synthetic window states of the host bridge.
const OBSCURED: u8 = 0;
/// The game window is minimized, so the host presents no frame.
const MINIMIZED: u8 = 1;
/// Synthetic scene: the game is at its main menu.
const MENU: u8 = 0;
/// Synthetic scene: the requested Sandbox city is finalized.
const CITY: u8 = 1;
/// Host-issued frame identity used by the capture fixture.
const CAPTURE_ID: &str = "00000000000000aa";
/// Opaque base64 frame payload the MCP server must forward unchanged.
const FIXTURE_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// Synthetic host shared by the read and authorized bridges.
struct ShadowHost {
    scene: Arc<AtomicU8>,
    window: Arc<AtomicU8>,
    observed: Arc<Mutex<Vec<JsonValue>>>,
}

impl ShadowHost {
    /// Create the host at the main menu with an obscured window.
    fn new() -> Self {
        Self {
            scene: Arc::new(AtomicU8::new(MENU)),
            window: Arc::new(AtomicU8::new(OBSCURED)),
            observed: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Capability reply: negotiated contract v1, routed observe/capture and scoped session actions.
    fn capabilities() -> String {
        json!({"ok":true,"result":{
            "contractVersion":1,
            "moduleLifecycleAbi":2,
            "routes":["observe","capture-frame"],
            "authorizedRoutes":["enter-menu","load-city","operation-status"],
            "ownedCaptureReceipts":false
        }})
        .to_string()
    }

    /// Observation of the current synthetic scene.
    fn observation(&self) -> String {
        let observation = if self.scene.load(Ordering::SeqCst) == MENU {
            json!({"phase":"main_menu","offlineMode":true,"nativeMode":"singlePlayer"})
        } else {
            json!({"phase":"city","loadingFinalized":true,"offlineMode":true,
                "nativeMode":"singlePlayer","regionId":"6","cityId":"34","cityUid":"1026"})
        };
        json!({"ok":true,"result":observation}).to_string()
    }

    /// One renderer capture in the current synthetic window state.
    fn capture(&self) -> Result<String, McpToolError> {
        if self.window.load(Ordering::SeqCst) == MINIMIZED {
            return Err(McpToolError::NoFrame);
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

    /// Read bridge used by routed observations and contract negotiation.
    fn reads(self: &Arc<Self>) -> GameOperationFn {
        let host = Arc::clone(self);
        Arc::new(move |packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            host.observed.lock().unwrap().push(packet.clone());
            match packet["op"].as_str() {
                Some("capabilities") => Ok(Self::capabilities()),
                Some("observe") => Ok(host.observation()),
                Some("capture-frame") => host.capture(),
                other => panic!("unexpected read operation {other:?}"),
            }
        })
    }

    /// Owner-bound bridge used by the shadow session operations.
    fn authorized(self: &Arc<Self>) -> AuthorizedGameOperationFn {
        let host = Arc::clone(self);
        Arc::new(move |_, packet, _| {
            let packet: JsonValue = serde_json::from_str(packet).unwrap();
            host.observed.lock().unwrap().push(packet.clone());
            match packet["op"].as_str() {
                Some("enter-menu") => {
                    assert_eq!(packet, json!({"op":"enter-menu"}));
                    host.scene.store(MENU, Ordering::SeqCst);
                    Ok(json!({"ok":true,"result":{
                        "operationId":"0000000100000001",
                        "dispatchState":"returned",
                        "result":{"requested":true}
                    }})
                    .to_string())
                }
                Some("load-city") => {
                    assert_eq!(
                        packet,
                        json!({"op":"load-city","regionId":6,"cityId":34,"cityUid":1026})
                    );
                    host.scene.store(CITY, Ordering::SeqCst);
                    Ok(json!({"ok":true,"result":{
                        "operationId":"0000000100000002",
                        "dispatchState":"returned",
                        "result":{"regionId":"6","cityId":"34","cityUid":"1026"}
                    }})
                    .to_string())
                }
                other => panic!("unexpected owner-bound operation {other:?}"),
            }
        })
    }
}

/// Build the admitted MCP engine bound to the synthetic host.
fn engine_for(host: &Arc<ShadowHost>) -> McpServerEngine {
    let backend = LiveHostBackend::with_game_operations(1, None, Some(host.reads()))
        .with_authorized_game_operations(Some(host.authorized()));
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

/// Invoke one catalog tool as the authenticated synthetic client.
fn call(engine: &McpServerEngine, name: &str, arguments: JsonValue) -> JsonValue {
    engine
        .handle_jsonrpc(
            &json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}
            }),
            "test",
            "token",
        )
        .unwrap()
        .unwrap()["result"]
        .clone()
}

/// Observer process guard: stops the child and preserves the report even on a panic.
struct ObserverProcess {
    child: Option<Child>,
    stop: PathBuf,
    report: PathBuf,
    ready: PathBuf,
}

impl ObserverProcess {
    /// Spawn the observer binary for one bounded window.
    fn start(directory: &Path) -> Self {
        let report = directory.join("observer-report.json");
        let ready = directory.join("observer-ready.json");
        let stop = directory.join("observer-stop");
        let child = Command::new(env!("CARGO_BIN_EXE_simoder-background-observer"))
            .arg("--report")
            .arg(&report)
            .arg("--ready")
            .arg(&ready)
            .arg("--stop")
            .arg(&stop)
            .arg("--duration-ms")
            .arg("8000")
            .arg("--interval-ms")
            .arg("10")
            .spawn()
            .expect("spawn background observer");
        Self {
            child: Some(child),
            stop,
            report,
            ready,
        }
    }

    /// Wait for the hook/baseline handshake.
    fn wait_ready(&self) -> JsonValue {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&self.ready) {
                return serde_json::from_str(&text).expect("observer ready JSON");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("observer did not signal readiness");
    }

    /// Stop the observer and parse its independent report.
    fn finish(mut self) -> ObserverReport {
        self.stop_now();
        let text = std::fs::read_to_string(&self.report).expect("observer report");
        let raw: JsonValue = serde_json::from_str(&text).expect("observer report JSON");
        serde_json::from_value(raw).expect("observer report schema")
    }

    /// Request the observer to finalize and wait for it.
    fn stop_now(&mut self) {
        let _ = std::fs::write(&self.stop, b"stop");
        let Some(mut child) = self.child.take() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }
        }
    }
}

impl Drop for ObserverProcess {
    fn drop(&mut self) {
        self.stop_now();
    }
}

/// One measured attempt: observer session plus the MCP shadow operations.
struct Measurement {
    observer: ObserverReport,
    operations: Vec<JsonValue>,
    capture_states: JsonValue,
    ready: JsonValue,
}

/// Run the MCP shadow operations while the independent observer is armed.
fn measure_once() -> Measurement {
    let directory = tempfile::tempdir().expect("observer tempdir");
    let observer = ObserverProcess::start(directory.path());
    let ready = observer.wait_ready();
    let host = Arc::new(ShadowHost::new());
    let engine = engine_for(&host);
    let mut operations = Vec::new();

    let entered = call(&engine, "simcity_enter_game", json!({}));
    assert_eq!(entered["isError"], false, "{entered}");
    assert_eq!(entered["structuredContent"]["result"]["completed"], true);
    operations.push(json!({"name":"simcity_enter_game","result":entered["structuredContent"]["result"].clone()}));

    let loaded = call(
        &engine,
        "simcity_load_city",
        json!({"regionId":6,"cityId":34,"cityUid":1026}),
    );
    assert_eq!(loaded["isError"], false, "{loaded}");
    assert_eq!(loaded["structuredContent"]["result"]["completed"], true);
    operations.push(
        json!({"name":"simcity_load_city","result":loaded["structuredContent"]["result"].clone()}),
    );

    let obscured = call(&engine, "simcity_capture_window", json!({"target":"auto"}));
    assert_eq!(obscured["isError"], false, "{obscured}");
    assert_eq!(obscured["structuredContent"]["captureId"], CAPTURE_ID);
    assert_eq!(obscured["content"][1]["data"], FIXTURE_PNG);
    operations.push(json!({"name":"simcity_capture_window","state":"obscured","result":obscured["structuredContent"].clone()}));

    host.window.store(MINIMIZED, Ordering::SeqCst);
    let minimized = call(&engine, "simcity_capture_window", json!({"target":"game"}));
    assert_eq!(minimized["isError"], true, "{minimized}");
    assert_eq!(minimized["structuredContent"], json!({"status":"no_frame"}));
    operations.push(json!({"name":"simcity_capture_window","state":"minimized","result":minimized["structuredContent"].clone()}));

    host.window.store(OBSCURED, Ordering::SeqCst);
    let recovered = call(&engine, "simcity_capture_window", json!({"target":"auto"}));
    assert_eq!(recovered["isError"], false, "{recovered}");
    operations.push(json!({"name":"simcity_capture_window","state":"obscured-again","result":recovered["structuredContent"].clone()}));

    let capture_states = json!({
        "obscured":"frame",
        "minimized":"no_frame",
        "obscuredAfterMinimized":"frame",
        "expectedCaptureId":CAPTURE_ID
    });
    Measurement {
        observer: observer.finish(),
        operations,
        capture_states,
        ready,
    }
}

/// Repository-ignored report directory used when no environment override is set.
const DEFAULT_EVIDENCE_SUBDIR: &str = "target/background-acceptance";

/// Repository root derived from this integration test's crate manifest directory.
fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .parent()
        .expect("repository root")
        .to_path_buf()
}

/// Directory of this workspace's background-acceptance evidence report.
///
/// Resolution order:
/// 1. `SIMODER_BACKGROUND_ACCEPTANCE_DIR` — exact report directory;
/// 2. `SIMODER_EVIDENCE_DIR` — evidence root; the report goes in its `background-acceptance`
///    subdirectory;
/// 3. `<repository>/target/background-acceptance` — a repository-ignored writable default, because
///    the repository `.analysis` directory inherits a workspace ACL that can deny writes under
///    restricted tokens.
///
/// Relative environment paths resolve against the repository root so the report location does not
/// depend on the process working directory. Empty or whitespace-only values are treated as unset.
fn evidence_directory() -> PathBuf {
    resolve_evidence_directory(
        &repository_root(),
        std::env::var("SIMODER_BACKGROUND_ACCEPTANCE_DIR")
            .ok()
            .as_deref(),
        std::env::var("SIMODER_EVIDENCE_DIR").ok().as_deref(),
    )
}

/// Resolve the report directory for `repository` from optional environment override values.
fn resolve_evidence_directory(
    repository: &Path,
    acceptance_override: Option<&str>,
    evidence_override: Option<&str>,
) -> PathBuf {
    let non_empty = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(directory) = non_empty(acceptance_override) {
        return absolutize(repository, directory);
    }
    if let Some(root) = non_empty(evidence_override) {
        return absolutize(repository, root).join("background-acceptance");
    }
    repository.join(DEFAULT_EVIDENCE_SUBDIR)
}

/// Resolve a possibly relative path against `repository`; absolute paths pass through unchanged.
fn absolutize(repository: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        repository.join(path)
    }
}

/// Default and environment-override resolution of the report directory.
#[test]
fn evidence_directory_resolves_default_and_overrides() {
    let repository = Path::new("C:/repo");
    assert_eq!(
        resolve_evidence_directory(repository, None, None),
        repository.join("target").join("background-acceptance")
    );
    assert_eq!(
        resolve_evidence_directory(repository, Some("C:/evidence/bg"), None),
        PathBuf::from("C:/evidence/bg")
    );
    assert_eq!(
        resolve_evidence_directory(repository, None, Some("evidence")),
        repository.join("evidence").join("background-acceptance")
    );
    assert_eq!(
        resolve_evidence_directory(repository, Some("  "), Some("  ")),
        repository.join("target").join("background-acceptance")
    );
    assert_eq!(
        resolve_evidence_directory(repository, Some(""), Some("rel-evidence")),
        repository
            .join("rel-evidence")
            .join("background-acceptance")
    );
}

/// The MCP shadow operations and capture must not change activation, cursor or input.
#[test]
fn mcp_shadow_operations_and_capture_leave_activation_cursor_and_input_unchanged() {
    let mut attempts = 0u32;
    let mut last: Option<Measurement> = None;
    for _ in 0..5 {
        attempts += 1;
        let measured = measure_once();
        assert_eq!(
            measured.observer.injected_input_events, 0,
            "the MCP operations injected input: {:#?}",
            measured.observer.input_events
        );
        let qualified = measured.observer.qualified;
        last = Some(measured);
        if qualified {
            break;
        }
    }
    let measured = last.expect("at least one measured attempt");
    assert!(
        measured.observer.qualified,
        "no uncontaminated measurement window after {attempts} attempts; the desktop was busy, so rerun when input is idle: {:#?}",
        measured.observer
    );
    assert!(!measured.observer.foreground_changed);
    assert!(!measured.observer.cursor_moved);
    assert!(measured.observer.observer_process_id != std::process::id());
    assert_eq!(measured.ready["hooksActive"], true);

    let combined = json!({
        "schemaVersion":1,
        "harness":"mcp-background-acceptance",
        "measuredProcess":"in-process mcp engine + separate observer process",
        "attempts":attempts,
        "observer":measured.observer.clone(),
        "mcpOperations":measured.operations,
        "captureState":measured.capture_states,
        "qualified":measured.observer.qualified,
        "notes":[
            "the observer is a separate process with low-level mouse/keyboard hooks",
            "the synthetic host owns the window state; capture proves the MCP request/response contract only",
            "real installed-game obscured/minimized acceptance remains a lead-run item"
        ]
    });
    let directory = evidence_directory();
    let path = directory.join("mcp-background-report.json");
    write_json_atomic(&path, &combined).expect("write background acceptance report");
    eprintln!("background acceptance report: {}", path.display());
    assert_eq!(combined["captureState"]["obscured"], "frame");
    assert_eq!(combined["captureState"]["minimized"], "no_frame");
}
