#![forbid(unsafe_code)]

//! Machine-readable report types shared by the DevTools-side cold-start entry and the independent
//! background observer, plus the single atomic-report writer used by both binaries.
//!
//! Every timestamp is Unix epoch milliseconds so the report stays deterministic and needs no
//! time-zone database. The report schema is versioned; a consumer must reject an unknown
//! `schemaVersion` instead of guessing.

use std::io::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Report schema version understood by this release.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// One top-level window identity observed through Win32, never captured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowSnapshot {
    /// Raw `HWND` value.
    pub handle: u64,
    /// Owning process identifier.
    pub process_id: u32,
    /// Visible window title text.
    pub title: String,
}

/// System cursor position in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorSnapshot {
    /// Horizontal screen coordinate.
    pub x: i32,
    /// Vertical screen coordinate.
    pub y: i32,
}

/// Read-only activation observation: foreground window, cursor and last input tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationSnapshot {
    /// Current foreground window, or `None` when the desktop has no foreground window.
    pub foreground: Option<WindowSnapshot>,
    /// Cursor position at sampling time.
    pub cursor: CursorSnapshot,
    /// System tick of the most recent session input event (`GetLastInputInfo`).
    pub last_input_tick: u32,
}

/// One mouse or keyboard event observed by the low-level hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputEvent {
    /// `"mouse"` or `"keyboard"`.
    pub kind: String,
    /// Win32 message name or virtual-key name.
    pub event: String,
    /// True when the event was injected by `SendInput`/`mouse_event`/`keybd_event`.
    pub injected: bool,
    /// Event tick reported by Win32.
    pub tick_ms: u32,
}

/// One observed process with its executable path when readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSnapshot {
    /// Image file name (for example `SimCity.exe`).
    pub name: String,
    /// Process identifier.
    pub process_id: u32,
    /// Full image path when it could be read.
    pub executable: Option<String>,
}

/// One window of an observed process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowObservation {
    /// Owning process identifier.
    pub process_id: u32,
    /// Window title text.
    pub title: String,
    /// `IsWindowVisible`.
    pub visible: bool,
    /// `IsIconic`: the window is minimized and presents no frame.
    pub minimized: bool,
    /// True when this window is the current foreground window.
    pub foreground: bool,
}

/// Current Unix epoch milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

/// Write one report as pretty JSON, creating the parent directory and replacing the destination
/// atomically through a temporary file in the same directory.
///
/// This is the single owner of report persistence in this crate.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err(format!(
            "report path {} has no parent directory",
            path.display()
        ));
    };
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("create report directory {}: {error}", parent.display()))?;
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| format!("serialize report: {error}"))?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("report"),
        std::process::id()
    ));
    let mut file = std::fs::File::create(&temporary)
        .map_err(|error| format!("create temporary report {}: {error}", temporary.display()))?;
    file.write_all(&bytes)
        .map_err(|error| format!("write temporary report {}: {error}", temporary.display()))?;
    file.sync_all()
        .map_err(|error| format!("sync temporary report {}: {error}", temporary.display()))?;
    drop(file);
    std::fs::rename(&temporary, path).map_err(|error| {
        format!(
            "replace report {} with {}: {error}",
            path.display(),
            temporary.display()
        )
    })
}
