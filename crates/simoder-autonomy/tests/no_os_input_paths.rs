#![forbid(unsafe_code)]

//! Static guard: the DevTools autonomy programs hold no input-injection, cursor or activation path.
//!
//! The cold-start program may request one EA superlink through the shell and the observer may
//! install read-only low-level hooks, but neither may inject input, move the cursor, activate a
//! window or capture the desktop. This test scans the crate sources so a future change cannot add
//! one silently.

use std::path::Path;

/// Mutating Win32 APIs and desktop-capture entry points forbidden in this crate.
const FORBIDDEN: &[&str] = &[
    "SendInput(",
    "mouse_event(",
    "keybd_event(",
    "SetCursorPos(",
    "SetForegroundWindow(",
    "SetActiveWindow(",
    "BlockInput(",
    "ClipCursor(",
    "AttachThreadInput(",
    "SendMessageW(",
    "PostMessageW(",
    "BitBlt(",
    "PrintWindow(",
    "GetDC(",
    "CreateDCW(",
    "CreateCompatibleDC(",
    "SwitchToThisWindow(",
    "ShowWindow(",
];

/// Collect every Rust source file below `directory`.
fn rust_sources(directory: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("read source directory {}: {error}", directory.display()))
    {
        let path = entry
            .unwrap_or_else(|error| panic!("read directory entry: {error}"))
            .path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

/// No autonomy source may reference a mutating input, activation or desktop-capture API.
#[test]
fn autonomy_sources_have_no_input_or_desktop_capture_path() {
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    rust_sources(&source_root, &mut sources);
    assert!(
        !sources.is_empty(),
        "no Rust sources found below {}",
        source_root.display()
    );
    for source in sources {
        let text = std::fs::read_to_string(&source)
            .unwrap_or_else(|error| panic!("read {}: {error}", source.display()));
        for forbidden in FORBIDDEN {
            assert!(
                !text.contains(forbidden),
                "{} references the forbidden input/activation/desktop-capture API {forbidden}",
                source.display()
            );
        }
    }
}
