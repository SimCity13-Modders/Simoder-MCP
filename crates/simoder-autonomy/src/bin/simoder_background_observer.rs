#![forbid(unsafe_code)]

//! Independent background-acceptance observer process.
//!
//! The harness starts this program, waits for the `--ready` file, performs the MCP operations it
//! wants to measure, then creates the `--stop` file. The observer samples the foreground window,
//! cursor and last input tick and records every session mouse/keyboard event through low-level
//! hooks, including Win32's `injected` flag, and writes one machine-readable report.
//!
//! ```text
//! simoder-background-observer --report PATH [--duration-ms 5000] [--interval-ms 10]
//!                             [--ready PATH] [--stop PATH]
//! ```
//!
//! Exit codes: `0` report written, `1` usage, hook or report failure.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use simoder_autonomy::observer::{ObserverOptions, run};
use simoder_autonomy::report::write_json_atomic;

/// One parsed command line.
struct Arguments {
    options: ObserverOptions,
    report_path: PathBuf,
}

/// Parse the supported command line or return the usage text.
fn parse(arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
    let mut duration = Duration::from_millis(5_000);
    let mut interval = Duration::from_millis(10);
    let mut report_path = None;
    let mut ready_file = None;
    let mut stop_file = None;
    let mut arguments = arguments.peekable();
    while let Some(argument) = arguments.next() {
        let mut value = |name: &str| -> Result<String, String> {
            arguments
                .next()
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match argument.as_str() {
            "--duration-ms" => {
                let millis = value("--duration-ms")?
                    .parse::<u64>()
                    .map_err(|error| format!("invalid --duration-ms: {error}"))?;
                duration = Duration::from_millis(millis.clamp(1, 600_000));
            }
            "--interval-ms" => {
                let millis = value("--interval-ms")?
                    .parse::<u64>()
                    .map_err(|error| format!("invalid --interval-ms: {error}"))?;
                interval = Duration::from_millis(millis.clamp(1, 1_000));
            }
            "--report" => report_path = Some(PathBuf::from(value("--report")?)),
            "--ready" => ready_file = Some(PathBuf::from(value("--ready")?)),
            "--stop" => stop_file = Some(PathBuf::from(value("--stop")?)),
            "--help" | "-h" => return Err("help".into()),
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    let report_path = report_path.ok_or_else(|| "--report PATH is required".to_owned())?;
    Ok(Arguments {
        options: ObserverOptions {
            duration,
            interval,
            ready_file,
            stop_file,
        },
        report_path,
    })
}

/// Print the supported command line.
fn usage() {
    eprintln!(
        "usage: simoder-background-observer --report PATH [--duration-ms N] [--interval-ms N] \
[--ready PATH] [--stop PATH]"
    );
}

/// Run one observation window, persist the report and print its summary.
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
    let report = match run(&parsed.options) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(1);
        }
    };
    if let Err(error) = write_json_atomic(&parsed.report_path, &report) {
        eprintln!("error: {error}");
        return ExitCode::from(1);
    }
    println!(
        "observer: qualified={} contaminated={} foreground_changed={} cursor_moved={} injected={} user_events={} samples={} elapsed={}ms",
        report.qualified,
        report.contaminated,
        report.foreground_changed,
        report.cursor_moved,
        report.injected_input_events,
        report.user_input_events,
        report.samples.len(),
        report.elapsed_ms
    );
    println!("report: {}", parsed.report_path.display());
    ExitCode::SUCCESS
}
