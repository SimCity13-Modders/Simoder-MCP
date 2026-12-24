#![forbid(unsafe_code)]

//! DevTools-side cold start: launch SimCity through the EA superlink, wait for the *authenticated*
//! in-game MCP endpoint, and classify a login/update/consent/installation block with an observable
//! reason. The program runs outside the game install and outside the Codex bridge; it never
//! captures the desktop and never injects input.
//!
//! Activation measurement: the foreground window and cursor are sampled before the launch request
//! and after the wait. Any foreground window change caused by the launch is reported as an
//! unqualified activation instead of being folded into a success. A launched game that never takes
//! focus stays qualified.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::endpoint::{LoopbackEndpoint, ProbeOutcome};
use crate::report::{
    ActivationSnapshot, CursorSnapshot, ProcessSnapshot, REPORT_SCHEMA_VERSION, WindowObservation,
    WindowSnapshot, now_unix_ms,
};

mod run;
pub use run::{exit_code, run};

/// Default loopback endpoint of the in-game MCP module (background transport route).
pub const DEFAULT_ENDPOINT_URL: &str = "http://127.0.0.1:47391/mcp/background-v1";
/// Environment variable naming the SimCity installation root explicitly.
pub const ENV_GAME_ROOT: &str = "SIMODER_GAME_ROOT";
/// Game image name observed through Toolhelp32.
pub const GAME_IMAGE: &str = "SimCity.exe";
/// EA launcher images whose presence explains a blocked launch.
pub const LAUNCHER_IMAGES: &[&str] = &[
    "EADesktop.exe",
    "EA app.exe",
    "Origin.exe",
    "EAUpdater.exe",
    "EABackgroundService.exe",
    "OriginClientService.exe",
];
/// Official EA superlink that starts the installed game without a Simoder watcher.
pub const DEFAULT_LAUNCH_URI: &str = "origin2://game/launch/?offerIds=71654,71480,71630,71650,71573,71631,71652,71572,71632,1004769,1004768,1004771,1004770,1008749,1008760,1008761,1008762,1008763,1008764,1008776,1008777,1008778,1008779,1015233,1015232,1015226&title=SimCity%u2122%u003a%u0020Complete%u0020Edition&cmdParams=";

/// Install root of the DevTool mod inside the game install.
pub const MCP_MOD_DLL_RELATIVE_PATH: &str = "mods/simoder.devtools/simoder_mcp.dll";
/// Token file the native MCP module issues after admission.
pub const MCP_TOKEN_RELATIVE_PATH: &str = "simoder/mcp_token.txt";

/// Inputs of one cold-start attempt.
#[derive(Debug, Clone)]
pub struct ColdStartOptions {
    /// Loopback endpoint to wait for.
    pub endpoint_url: String,
    /// Bearer token file written by the in-game module.
    pub token_file: PathBuf,
    /// Game install root (token file and DevTool mod live below it).
    pub game_root: PathBuf,
    /// EA superlink used when the game is not running.
    pub launch_uri: String,
    /// Total wait budget after the launch request.
    pub timeout: Duration,
    /// Delay between process/endpoint samples.
    pub poll_interval: Duration,
    /// When false the attempt only observes; it never requests a launch.
    pub launch: bool,
}

impl ColdStartOptions {
    /// Resolve the default paths from an explicit environment variable or the running install.
    ///
    /// Returns an error instead of guessing a machine-specific default when neither a running
    /// `SimCity.exe` installation nor [`ENV_GAME_ROOT`] identifies the game root.
    pub fn defaults() -> Result<Self, String> {
        detect_game_root()
            .map(Self::for_game_root)
            .ok_or_else(missing_game_root_message)
    }

    /// Resolve the default endpoint and token file below `game_root`.
    pub fn for_game_root(game_root: PathBuf) -> Self {
        let endpoint_url =
            std::env::var("SIMODER_MCP_URL").unwrap_or_else(|_| DEFAULT_ENDPOINT_URL.to_owned());
        let launch_uri = std::env::var("SIMODER_EA_LAUNCH_URI")
            .unwrap_or_else(|_| DEFAULT_LAUNCH_URI.to_owned());
        let token_file = game_root.join(MCP_TOKEN_RELATIVE_PATH);
        Self {
            endpoint_url,
            token_file,
            game_root,
            launch_uri,
            timeout: Duration::from_secs(180),
            poll_interval: Duration::from_millis(500),
            launch: true,
        }
    }

    /// Path of the installed DevTool mod DLL.
    pub fn mod_dll_path(&self) -> PathBuf {
        self.game_root.join(MCP_MOD_DLL_RELATIVE_PATH)
    }
}

/// Detect the SimCity installation root without a compiled-in machine path.
///
/// Precedence: the `SIMODER_GAME_ROOT` environment variable, then the parent directory of a
/// currently running `SimCity.exe`. Returns `None` when the game is not running and no root was
/// configured; callers must then require an explicit `--game-root`.
pub fn detect_game_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os(ENV_GAME_ROOT) {
        let root = PathBuf::from(root);
        if !root.as_os_str().is_empty() {
            return Some(root);
        }
    }
    #[cfg(windows)]
    {
        crate::win32::process_named_one(GAME_IMAGE)
            .and_then(|process| process.executable)
            .and_then(|path| {
                PathBuf::from(path)
                    .parent()
                    .map(std::path::Path::to_path_buf)
            })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Actionable error text for a missing game root.
pub fn missing_game_root_message() -> String {
    format!(
        "no game root: pass --game-root or set {ENV_GAME_ROOT}; a running {GAME_IMAGE} installation is detected automatically"
    )
}

/// One foreground activation transition observed while waiting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FocusEvent {
    /// Milliseconds after the attempt started.
    pub at_elapsed_ms: u64,
    /// Foreground process identifier.
    pub process_id: u32,
    /// Foreground process image name when readable.
    pub process_name: Option<String>,
    /// Foreground window title.
    pub title: String,
}

/// Launch request outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchReport {
    /// True when this attempt asked the shell to open the EA superlink.
    pub requested: bool,
    /// Superlink that was requested.
    pub uri: Option<String>,
    /// `ShellExecuteW` result code above 32 when the request was accepted.
    pub shell_code: Option<i32>,
    /// Concrete launch failure when the shell refused the URI.
    pub error: Option<String>,
    /// Request timestamp in Unix epoch milliseconds.
    pub requested_at_unix_ms: Option<u64>,
}

/// Endpoint readiness observation, including the final authenticated probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointReport {
    /// Probed loopback URL.
    pub url: String,
    /// Bearer token file path.
    pub token_file: String,
    /// True when the token file exists and is non-empty.
    pub token_present: bool,
    /// True when the authenticated catalog was read.
    pub ready: bool,
    /// Last probe outcome token (`ready`, `token-missing`, `unreachable`, ...).
    pub state: String,
    /// Last probe detail.
    pub detail: String,
    /// Number of advertised tools on success.
    pub tool_count: Option<usize>,
    /// Completed probe attempts.
    pub attempts: u64,
    /// Bounded per-attempt probe transcript for diagnosing a blocked start.
    pub probe_history: Vec<String>,
}

/// Activation measurement before and after the launch/wait window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationReport {
    /// Foreground window before any launch request.
    pub foreground_before: Option<WindowSnapshot>,
    /// Foreground window after the wait.
    pub foreground_after: Option<WindowSnapshot>,
    /// Cursor position before any launch request.
    pub cursor_before: CursorSnapshot,
    /// Cursor position after the wait.
    pub cursor_after: CursorSnapshot,
    /// Last input tick before any launch request.
    pub last_input_tick_before: u32,
    /// Last input tick after the wait.
    pub last_input_tick_after: u32,
    /// Foreground transitions observed while waiting.
    pub focus_events: Vec<FocusEvent>,
    /// True when the attempt changed no foreground window.
    pub qualified: bool,
    /// Concrete reason the activation measurement is unqualified.
    pub unqualified_reason: Option<String>,
}

/// Complete cold-start report; the CLI prints or persists one of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColdStartReport {
    /// Report schema version.
    pub schema_version: u32,
    /// `ready`, `blocked` or `unqualified`.
    pub outcome: String,
    /// Concrete blocked reason token, when blocked.
    pub blocked_reason: Option<String>,
    /// Concrete blocked detail, when blocked.
    pub blocked_detail: Option<String>,
    /// Attempt window in Unix epoch milliseconds.
    pub started_at_unix_ms: u64,
    /// Completion timestamp in Unix epoch milliseconds.
    pub finished_at_unix_ms: u64,
    /// Time spent waiting for the endpoint.
    pub waited_ms: u64,
    /// Endpoint readiness observation.
    pub endpoint: EndpointReport,
    /// Launch request observation.
    pub launch: LaunchReport,
    /// Activation measurement.
    pub activation: ActivationReport,
    /// Notable processes observed at the end of the attempt.
    pub processes: Vec<ProcessSnapshot>,
    /// Windows of the game process observed at the end of the attempt.
    pub windows: Vec<WindowObservation>,
    /// Explicit limitations and acceptance notes.
    pub notes: Vec<String>,
}

/// Evidence used to explain a blocked cold start.
#[derive(Debug, Clone)]
pub struct BlockedEvidence {
    /// Concrete shell launch failure, when the URI could not be requested.
    pub launch_error: Option<String>,
    /// True when the game process was running at the end of the attempt.
    pub game_running: bool,
    /// Running EA launcher images.
    pub launcher_processes: Vec<String>,
    /// True when the DevTool mod DLL exists below the game root.
    pub mcp_mod_installed: bool,
    /// True when the bearer token file exists and is non-empty.
    pub token_present: bool,
    /// Final probe outcome.
    pub last_probe: ProbeOutcome,
    /// Titles of the game process windows.
    pub game_window_titles: Vec<String>,
    /// Foreground window title at the end of the attempt.
    pub foreground_title: Option<String>,
}

/// Concrete blocked state shared by the report and the CLI exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedState {
    /// Stable reason token.
    pub reason: String,
    /// Concrete human-readable explanation.
    pub detail: String,
}

/// Classify the concrete blocked state from observed evidence.
///
/// The precedence follows what the client can act on: a failed shell request, a game that never
/// started (with or without the EA launcher), a missing DevTool installation, a visible
/// login/update/consent gate, an unissued MCP token (native trust approval or admission still
/// pending), an endpoint that refused the token, and finally an endpoint that simply is not ready.
pub fn classify_blocked(evidence: &BlockedEvidence) -> BlockedState {
    let blocked = |reason: &str, detail: String| BlockedState {
        reason: reason.to_owned(),
        detail,
    };
    if let Some(error) = &evidence.launch_error {
        return blocked("launch-failed", error.clone());
    }
    if !evidence.game_running {
        if !evidence.launcher_processes.is_empty() {
            return blocked(
                "ea-app-sign-in-or-update-required",
                format!(
                    "EA launcher process(es) {} are running but SimCity.exe did not start; finish EA App sign-in or update, then retry",
                    evidence.launcher_processes.join(", ")
                ),
            );
        }
        return blocked(
            "game-not-running",
            "SimCity.exe is not running and the launch URI did not start it".to_owned(),
        );
    }
    if !evidence.mcp_mod_installed {
        return blocked(
            "mcp-mod-not-installed",
            format!(
                "the DevTool mod is not installed at the expected path ({MCP_MOD_DLL_RELATIVE_PATH} below the game root)"
            ),
        );
    }
    let titles: Vec<&String> = evidence
        .game_window_titles
        .iter()
        .chain(evidence.foreground_title.iter())
        .collect();
    if let Some((reason, title)) = match_window_gate(&titles) {
        return blocked(
            reason,
            format!("the game or launcher window '{title}' is waiting for human action"),
        );
    }
    if !evidence.token_present {
        return blocked(
            "mcp-token-not-issued",
            format!(
                "the game is running but did not issue {MCP_TOKEN_RELATIVE_PATH}; native trust approval (Mods -> Native DLLs), module loading or an unobserved login/update gate may still be pending"
            ),
        );
    }
    match &evidence.last_probe {
        ProbeOutcome::Unauthenticated { status, detail } => blocked(
            "authentication-refused",
            format!("the endpoint rejected the bearer token (HTTP {status}): {detail}"),
        ),
        ProbeOutcome::Rejected { status, detail } => blocked(
            "mcp-endpoint-rejected",
            format!("the endpoint answered HTTP {status} without a usable catalog: {detail}"),
        ),
        ProbeOutcome::Unreachable { detail } => blocked(
            "mcp-endpoint-not-ready",
            format!("the token exists but the authenticated endpoint is not reachable: {detail}"),
        ),
        ProbeOutcome::TokenMissing | ProbeOutcome::Ready { .. } => blocked(
            "mcp-endpoint-not-ready",
            "the authenticated endpoint did not answer tools/list before the timeout".to_owned(),
        ),
    }
}

/// Map login, update and consent window-title gates to their concrete blocked reasons.
fn match_window_gate<'a>(titles: &[&'a String]) -> Option<(&'static str, &'a str)> {
    const UPDATE: &[&str] = &["update", "updating", "download", "patching"];
    const LOGIN: &[&str] = &[
        "sign in", "sign-in", "signin", "login", "log in", "log-in", "account",
    ];
    const CONSENT: &[&str] = &[
        "approve",
        "consent",
        "eula",
        "terms",
        "agreement",
        "permission",
        "trust",
    ];
    for (reason, needles) in [
        ("update-required", UPDATE),
        ("login-required", LOGIN),
        ("consent-required", CONSENT),
    ] {
        for title in titles {
            let lower = title.to_ascii_lowercase();
            if needles.iter().any(|needle| lower.contains(needle)) {
                return Some((reason, title.as_str()));
            }
        }
    }
    None
}

/// Read-only process/window/activation helpers shared with the observer binary.
#[cfg(windows)]
mod platform {
    use super::*;
    use crate::win32;

    /// Sample foreground, cursor and input tick.
    pub fn sample() -> ActivationSnapshot {
        win32::sample_activation()
    }

    /// Enumerate the running game and EA launcher processes.
    pub fn notable_processes(
        _options: &ColdStartOptions,
    ) -> (Option<ProcessSnapshot>, Vec<ProcessSnapshot>) {
        let game = win32::process_named_one(GAME_IMAGE);
        let mut launcher_images: Vec<&str> = LAUNCHER_IMAGES.to_vec();
        if game.is_some() {
            launcher_images.clear();
        }
        let launchers = win32::processes_named(&launcher_images);
        (game, launchers)
    }

    /// Enumerate the visible windows of the game process.
    pub fn game_windows(game: &Option<ProcessSnapshot>) -> Vec<WindowObservation> {
        game.as_ref()
            .map(|process| win32::process_windows(process.process_id))
            .unwrap_or_default()
    }

    /// Request the EA superlink through the shell.
    pub fn launch(uri: &str) -> Result<i32, String> {
        win32::launch_uri(uri)
    }

    /// Read the image name of one process for focus attribution.
    pub fn image_name(process_id: u32) -> Option<String> {
        win32::image_name(process_id)
    }

    /// True when the game process image name matches the expected game.
    pub fn is_game_process(process_name: Option<&str>) -> bool {
        process_name.is_some_and(|name| name.eq_ignore_ascii_case(GAME_IMAGE))
    }

    /// True when a process image name belongs to the EA launcher family.
    pub fn is_launcher_process(process_name: Option<&str>) -> bool {
        process_name.is_some_and(|name| {
            LAUNCHER_IMAGES
                .iter()
                .any(|launcher| name.eq_ignore_ascii_case(launcher))
        })
    }
}

/// Platform implementation of one attempt; split so the report type stays platform-neutral.
#[cfg(windows)]

/// Non-Windows builds can report the contract but cannot observe Win32 activation.
#[cfg(not(windows))]
fn run_platform(
    options: &ColdStartOptions,
    endpoint: &LoopbackEndpoint,
    endpoint_report: &mut EndpointReport,
    launch: &mut LaunchReport,
    notes: &mut Vec<String>,
    _started: Instant,
    started_at_unix_ms: u64,
) -> ColdStartReport {
    endpoint_report.state = "unsupported-platform".into();
    endpoint_report.detail = "cold start requires the Windows desktop".into();
    notes.push("this build cannot observe Win32 activation".to_owned());
    let sample = ActivationSnapshot {
        foreground: None,
        cursor: CursorSnapshot { x: 0, y: 0 },
        last_input_tick: 0,
    };
    ColdStartReport {
        schema_version: REPORT_SCHEMA_VERSION,
        outcome: "blocked".into(),
        blocked_reason: Some("unsupported-platform".into()),
        blocked_detail: Some(format!("{endpoint:?}")),
        started_at_unix_ms,
        finished_at_unix_ms: now_unix_ms(),
        waited_ms: 0,
        endpoint: endpoint_report.clone(),
        launch: launch.clone(),
        activation: ActivationReport {
            foreground_before: sample.foreground.clone(),
            foreground_after: sample.foreground,
            cursor_before: sample.cursor,
            cursor_after: sample.cursor,
            last_input_tick_before: 0,
            last_input_tick_after: 0,
            focus_events: Vec::new(),
            qualified: false,
            unqualified_reason: Some("cold start requires the Windows desktop".into()),
        },
        processes: Vec::new(),
        windows: Vec::new(),
        notes: notes.clone(),
    }
}
