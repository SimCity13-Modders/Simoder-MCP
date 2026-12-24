#![forbid(unsafe_code)]

//! Independent background-acceptance observer.
//!
//! The observer is a separate process so in-process success reporting cannot hide an activation,
//! cursor movement or injected input. It samples the foreground window, the cursor and the last
//! input tick on a bounded interval, records every mouse/keyboard event observed by process-wide
//! low-level hooks (including the `injected` flag), and produces one machine-readable report.
//!
//! The observer never captures the screen, never moves the cursor, never activates a window and
//! never injects input.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::report::{
    ActivationSnapshot, CursorSnapshot, InputEvent, REPORT_SCHEMA_VERSION, WindowSnapshot,
    now_unix_ms,
};

/// Inputs of one observer session.
#[derive(Debug, Clone)]
pub struct ObserverOptions {
    /// Maximum observation window.
    pub duration: Duration,
    /// Sampling interval.
    pub interval: Duration,
    /// File written once the hooks are installed and the baseline is sampled.
    pub ready_file: Option<PathBuf>,
    /// When the file appears, the session finalizes early.
    pub stop_file: Option<PathBuf>,
}

impl ObserverOptions {
    /// Bounded defaults for one measurement: `duration` with a 10 ms interval.
    pub fn new(duration: Duration) -> Self {
        Self {
            duration,
            interval: Duration::from_millis(10),
            ready_file: None,
            stop_file: None,
        }
    }
}

/// One periodic activation sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserverSample {
    /// Milliseconds since the baseline sample.
    pub elapsed_ms: u64,
    /// Foreground window at this sample.
    pub foreground: Option<WindowSnapshot>,
    /// Cursor position at this sample.
    pub cursor: CursorSnapshot,
    /// Last input tick at this sample.
    pub last_input_tick: u32,
    /// Number of hook events recorded up to this sample.
    pub input_events: usize,
}

/// Ready handshake written before the measured window starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserverReady {
    /// Report schema version.
    pub schema_version: u32,
    /// Session start timestamp in Unix epoch milliseconds.
    pub started_at_unix_ms: u64,
    /// Baseline activation sample.
    pub baseline: ActivationSnapshot,
    /// True when both low-level hooks installed.
    pub hooks_active: bool,
    /// Observer process identifier.
    pub observer_process_id: u32,
}

/// Complete independent observation of one measured window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObserverReport {
    /// Report schema version.
    pub schema_version: u32,
    /// Session start timestamp in Unix epoch milliseconds.
    pub started_at_unix_ms: u64,
    /// Session end timestamp in Unix epoch milliseconds.
    pub finished_at_unix_ms: u64,
    /// Measured window length.
    pub elapsed_ms: u64,
    /// Observer process identifier for cross-checking the harness.
    pub observer_process_id: u32,
    /// Activation before the measured window.
    pub baseline: ActivationSnapshot,
    /// Activation after the measured window.
    pub final_snapshot: ActivationSnapshot,
    /// Periodic samples taken during the window.
    pub samples: Vec<ObserverSample>,
    /// Mouse/keyboard events recorded during the window.
    pub input_events: Vec<InputEvent>,
    /// Number of recorded input events.
    pub input_event_count: usize,
    /// Number of events Win32 flagged as injected.
    pub injected_input_events: usize,
    /// Number of events not flagged as injected (session/user input).
    pub user_input_events: usize,
    /// True when the foreground window handle changed.
    pub foreground_changed: bool,
    /// True when the cursor position changed.
    pub cursor_moved: bool,
    /// True when user input makes the window unsuitable for attribution.
    pub contaminated: bool,
    /// True when no activation, cursor or input change was observed.
    pub qualified: bool,
    /// Explicit measurement limitations.
    pub limitations: Vec<String>,
}

/// Measure one bounded window and return the independent report.
#[cfg(windows)]
pub fn run(options: &ObserverOptions) -> Result<ObserverReport, String> {
    use crate::report::write_json_atomic;
    use crate::win32;

    let started_at_unix_ms = now_unix_ms();
    let _hooks = win32::InputHooks::install()?;
    let baseline = win32::sample_activation();
    let events_at_baseline = win32::InputHooks::recorded_events().len();
    let ready = ObserverReady {
        schema_version: REPORT_SCHEMA_VERSION,
        started_at_unix_ms,
        baseline: baseline.clone(),
        hooks_active: true,
        observer_process_id: std::process::id(),
    };
    if let Some(path) = &options.ready_file {
        write_json_atomic(path, &ready)?;
    }
    let started = Instant::now();
    let mut samples = Vec::new();
    loop {
        let sample = win32::sample_activation();
        samples.push(ObserverSample {
            elapsed_ms: started.elapsed().as_millis() as u64,
            foreground: sample.foreground,
            cursor: sample.cursor,
            last_input_tick: sample.last_input_tick,
            input_events: win32::InputHooks::recorded_events().len(),
        });
        if options.stop_file.as_ref().is_some_and(|path| path.exists()) {
            break;
        }
        let elapsed = started.elapsed();
        if elapsed >= options.duration {
            break;
        }
        let remaining = options.duration.saturating_sub(elapsed);
        std::thread::sleep(options.interval.min(remaining));
    }
    let final_snapshot = win32::sample_activation();
    let all_events = win32::InputHooks::recorded_events();
    let events: Vec<InputEvent> = all_events.into_iter().skip(events_at_baseline).collect();
    let injected = events.iter().filter(|event| event.injected).count();
    let user_events = events.len().saturating_sub(injected);
    let foreground_changed = baseline.foreground.as_ref().map(|window| window.handle)
        != final_snapshot
            .foreground
            .as_ref()
            .map(|window| window.handle);
    let cursor_moved = baseline.cursor != final_snapshot.cursor;
    let contaminated = user_events > 0;
    let qualified = !foreground_changed && !cursor_moved && injected == 0 && user_events == 0;
    Ok(ObserverReport {
        schema_version: REPORT_SCHEMA_VERSION,
        started_at_unix_ms,
        finished_at_unix_ms: now_unix_ms(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        observer_process_id: std::process::id(),
        baseline,
        final_snapshot,
        samples,
        input_event_count: events.len(),
        injected_input_events: injected,
        user_input_events: user_events,
        foreground_changed,
        cursor_moved,
        contaminated,
        qualified,
        input_events: events,
        limitations: vec![
            "foreground and cursor are sampled at interval boundaries and at the end of the window, not continuously".to_owned(),
            "the low-level hooks record session input events; a change made outside the Win32 input path would appear only as a foreground/cursor difference".to_owned(),
            "the observer captures no screen content and reads no game state".to_owned(),
            "a contaminated window (user input during the window) cannot be attributed to the automation under test".to_owned(),
        ],
    })
}

/// Non-Windows builds cannot install the Win32 low-level hooks.
#[cfg(not(windows))]
pub fn run(_options: &ObserverOptions) -> Result<ObserverReport, String> {
    Err("the background observer requires the Windows desktop".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Defaults are bounded: a short window and a small sampling interval.
    #[test]
    fn observer_defaults_are_bounded() {
        let options = ObserverOptions::new(Duration::from_millis(100));
        assert_eq!(options.duration, Duration::from_millis(100));
        assert!(options.interval <= Duration::from_millis(50));
        assert!(options.ready_file.is_none());
        assert!(options.stop_file.is_none());
    }
}
