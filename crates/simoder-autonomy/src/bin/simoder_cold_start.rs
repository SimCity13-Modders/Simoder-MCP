#![forbid(unsafe_code)]

//! DevTools-side cold-start entry point.
//!
//! Invoked on demand by the lead, never by the Codex bridge and never by the in-game MCP module:
//!
//! ```text
//! simoder-cold-start [--timeout-seconds 180] [--game-root PATH]
//!                    [--token-file PATH] [--url URL] [--launch-uri URI]
//!                    [--observe-only] [--json] [--report PATH]
//!                    [--fresh-region TEMPLATE] [--region-name NAME] [--claim-uid UID]
//!                    [--load-region ID]
//!                    [--capture PNG] [--settle-seconds N] [--flow-timeout-seconds N]
//!                    [--flow-report PATH]
//! ```
//!
//! The optional QA flow runs after the endpoint is ready: it enters the game, optionally creates
//! a fresh region or loads an existing one, claims/loads a city, waits for the city and captures a
//! PNG. Reusing a region after a rebuild is not supported yet: the saved city state is authoritative
//! and a load without it fails with result code 102, so iteration creates a fresh region.
//!
//! Exit codes: `0` ready, `2` blocked (concrete reason in the report), `3` endpoint ready but
//! activation unqualified, `4` QA flow failure, `1` usage or report failure.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use simoder_autonomy::cold_start::{ColdStartOptions, exit_code, run};
use simoder_autonomy::endpoint::LoopbackEndpoint;
use simoder_autonomy::qa_flow::{QaFlowOptions, QaFlowReport, run_qa_flow};
use simoder_autonomy::report::write_json_atomic;

/// One parsed command line.
struct Arguments {
    options: ColdStartOptions,
    flow: QaFlowOptions,
    flow_report_path: Option<PathBuf>,
    json: bool,
    report_path: Option<PathBuf>,
}

/// Parse the supported command line or return the usage text.
fn parse(arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
    let mut options = ColdStartOptions::for_game_root(PathBuf::new());
    let mut explicit_game_root: Option<PathBuf> = None;
    let mut explicit_token_file: Option<PathBuf> = None;
    let mut flow = QaFlowOptions::default();
    let mut flow_report_path = None;
    let mut json = false;
    let mut report_path = None;
    let mut arguments = arguments.peekable();
    while let Some(argument) = arguments.next() {
        let mut value = |name: &str| -> Result<String, String> {
            arguments
                .next()
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match argument.as_str() {
            "--timeout-seconds" => {
                let seconds = value("--timeout-seconds")?
                    .parse::<u64>()
                    .map_err(|error| format!("invalid --timeout-seconds: {error}"))?;
                options.timeout = Duration::from_secs(seconds.clamp(1, 3_600));
            }
            "--game-root" => {
                explicit_game_root = Some(PathBuf::from(value("--game-root")?));
            }
            "--token-file" => explicit_token_file = Some(PathBuf::from(value("--token-file")?)),
            "--url" => options.endpoint_url = value("--url")?,
            "--launch-uri" => options.launch_uri = value("--launch-uri")?,
            "--observe-only" => options.launch = false,
            "--fresh-region" => flow.fresh_region = Some(value("--fresh-region")?),
            "--load-region" => {
                let id = value("--load-region")?
                    .parse::<u32>()
                    .map_err(|error| format!("invalid --load-region: {error}"))?;
                flow.load_region = Some(id);
            }
            "--region-name" => flow.region_name = Some(value("--region-name")?),
            "--claim-uid" => {
                let uid = value("--claim-uid")?
                    .parse::<u32>()
                    .map_err(|error| format!("invalid --claim-uid: {error}"))?;
                flow.claim_uid = Some(uid);
            }
            "--capture" => flow.capture = Some(PathBuf::from(value("--capture")?)),
            "--settle-seconds" => {
                let seconds = value("--settle-seconds")?
                    .parse::<u64>()
                    .map_err(|error| format!("invalid --settle-seconds: {error}"))?;
                flow.settle = Duration::from_secs(seconds.min(120));
            }
            "--flow-timeout-seconds" => {
                let seconds = value("--flow-timeout-seconds")?
                    .parse::<u64>()
                    .map_err(|error| format!("invalid --flow-timeout-seconds: {error}"))?;
                flow.timeout = Duration::from_secs(seconds.clamp(10, 900));
            }
            "--flow-report" => flow_report_path = Some(PathBuf::from(value("--flow-report")?)),
            "--json" => json = true,
            "--report" => report_path = Some(PathBuf::from(value("--report")?)),
            "--help" | "-h" => {
                return Err("help".into());
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    let game_root = explicit_game_root
        .or_else(simoder_autonomy::cold_start::detect_game_root)
        .ok_or_else(simoder_autonomy::cold_start::missing_game_root_message)?;
    options.game_root = game_root;
    options.token_file = explicit_token_file.unwrap_or_else(|| {
        options
            .game_root
            .join(simoder_autonomy::cold_start::MCP_TOKEN_RELATIVE_PATH)
    });
    Ok(Arguments {
        options,
        flow,
        flow_report_path,
        json,
        report_path,
    })
}

/// Print the supported command line.
fn usage() {
    eprintln!(
        "usage: simoder-cold-start [--timeout-seconds N] [--game-root PATH] [--token-file PATH] \
 [--url URL] [--launch-uri URI] [--observe-only] [--json] [--report PATH] \
 [--fresh-region TEMPLATE] [--region-name NAME] [--claim-uid UID] [--load-region ID] \
 [--capture PNG] [--settle-seconds N] \
 [--flow-timeout-seconds N] [--flow-report PATH]"
    );
    eprintln!(
        "  default endpoint: {}",
        simoder_autonomy::cold_start::DEFAULT_ENDPOINT_URL
    );
    eprintln!(
        "  game root: --game-root PATH, {}, or the running SimCity.exe installation",
        simoder_autonomy::cold_start::ENV_GAME_ROOT
    );
    eprintln!(
        "exit codes: 0 ready, 2 blocked, 3 unqualified, 4 QA flow failure, 1 usage/report failure"
    );
}

/// A ready endpoint may run the QA flow even when activation was unqualified; a blocked
/// cold start never does.
fn flow_allowed(outcome: &str) -> bool {
    matches!(outcome, "ready" | "unqualified")
}

/// Run one cold-start attempt, persist the report and print the outcome.
fn main() -> ExitCode {
    let parsed = match parse(std::env::args().skip(1)) {
        Ok(parsed) => parsed,
        Err(error) => {
            if error != "help" {
                eprintln!("error: {error}");
            }
            usage();
            return ExitCode::from(1);
        }
    };
    let report = run(&parsed.options);
    let flow_requested = parsed.flow.fresh_region.is_some()
        || parsed.flow.load_region.is_some()
        || parsed.flow.capture.is_some();
    let flow_report: Option<QaFlowReport> = if flow_allowed(&report.outcome) && flow_requested {
        let endpoint = LoopbackEndpoint::new(
            &parsed.options.endpoint_url,
            parsed.options.token_file.clone(),
        );
        match endpoint {
            Ok(endpoint) => Some(run_qa_flow(&endpoint, &parsed.flow)),
            Err(detail) => {
                let flow = QaFlowReport {
                    outcome: "error".into(),
                    steps: Vec::new(),
                    region_id: None,
                    region_name: None,
                    city_uid: None,
                    box_id: None,
                    capture_path: None,
                    capture_bytes: None,
                    capture_id: None,
                    error: Some(detail),
                };
                Some(flow)
            }
        }
    } else {
        None
    };
    if let Some(path) = &parsed.report_path
        && let Err(error) = write_json_atomic(path, &report)
    {
        eprintln!("error: {error}");
        return ExitCode::from(1);
    }
    if parsed.json {
        let payload = match &flow_report {
            Some(flow) => serde_json::json!({"coldStart": report, "qaFlow": flow}),
            None => serde_json::to_value(&report).unwrap_or_default(),
        };
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => println!("{text}"),
            Err(error) => {
                eprintln!("error: serialize report: {error}");
                return ExitCode::from(1);
            }
        }
    } else {
        println!(
            "outcome: {} (waited {} ms, endpoint {}, activation {})",
            report.outcome,
            report.waited_ms,
            report.endpoint.state,
            if report.activation.qualified {
                "qualified"
            } else {
                "unqualified"
            }
        );
        if let (Some(reason), Some(detail)) = (&report.blocked_reason, &report.blocked_detail) {
            println!("blocked: {reason} - {detail}");
        }
        if let Some(reason) = &report.activation.unqualified_reason {
            println!("activation: {reason}");
        }
        println!("endpoint: {}", report.endpoint.detail);
        if let (Some(before), Some(after)) = (
            &report.activation.foreground_before,
            &report.activation.foreground_after,
        ) {
            println!(
                "foreground before/after: [{:#x} {:?} / {:#x} {:?}]",
                before.handle, before.title, after.handle, after.title
            );
        }
        println!(
            "cursor before/after: ({}, {}) -> ({}, {})",
            report.activation.cursor_before.x,
            report.activation.cursor_before.y,
            report.activation.cursor_after.x,
            report.activation.cursor_after.y
        );
        if let Some(path) = &parsed.report_path {
            println!("report: {}", path.display());
        }
        if let Some(flow) = &flow_report {
            println!("qa flow: {}", flow.outcome);
            for step in &flow.steps {
                println!("  - {step}");
            }
            if let Some(path) = &flow.capture_path {
                println!("capture: {path}");
            }
            if let Some(error) = &flow.error {
                println!("flow error: {error}");
            }
        }
    }
    if let Some(flow) = &flow_report
        && let Some(path) = &parsed.flow_report_path
        && let Err(error) = write_json_atomic(path, flow)
    {
        eprintln!("error: {error}");
        return ExitCode::from(1);
    }
    if flow_report
        .as_ref()
        .is_some_and(|flow| flow.outcome != "ok")
    {
        return ExitCode::from(4);
    }
    let code = exit_code(&report);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use simoder_autonomy::cold_start::MCP_TOKEN_RELATIVE_PATH;

    #[test]
    fn qa_flow_runs_for_ready_and_unqualified_but_not_blocked() {
        assert!(flow_allowed("ready"));
        assert!(flow_allowed("unqualified"));
        assert!(!flow_allowed("blocked"));
        assert!(!flow_allowed(""));
    }

    /// An explicit `--game-root` determines the default token file without a compiled-in root.
    #[test]
    fn game_root_argument_derives_the_token_file() {
        let parsed = parse(
            ["--game-root", "C:/ExampleInstall"]
                .into_iter()
                .map(String::from),
        )
        .unwrap();
        assert_eq!(parsed.options.game_root, PathBuf::from("C:/ExampleInstall"));
        assert_eq!(
            parsed.options.token_file,
            PathBuf::from("C:/ExampleInstall").join(MCP_TOKEN_RELATIVE_PATH)
        );
    }

    /// An explicit `--token-file` wins regardless of argument order.
    #[test]
    fn explicit_token_file_wins_over_the_derived_path() {
        let parsed = parse(
            [
                "--token-file",
                "C:/custom/token.txt",
                "--game-root",
                "C:/ExampleInstall",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        assert_eq!(
            parsed.options.token_file,
            PathBuf::from("C:/custom/token.txt")
        );
        assert_eq!(parsed.options.game_root, PathBuf::from("C:/ExampleInstall"));
    }
}
