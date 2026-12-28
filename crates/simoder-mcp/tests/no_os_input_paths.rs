#![forbid(unsafe_code)]

//! Static guard: the in-game MCP module must never declare a Windows desktop-capture or
//! input-injection path.
//!
//! Foreground, cursor and keyboard/mouse state are read-only observations owned by Simoder; the MCP
//! server communicates only through the `ABI v2` host boundary and the loopback transport. This test
//! fails on any source reference to a mutating Win32 input, activation or desktop-capture API so a
//! future change cannot reintroduce one silently.

use std::path::Path;

/// Mutating Win32 APIs and message families that would break background autonomy.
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
    "SwitchToThisWindow(",
    "BringWindowToTop(",
    "FlashWindow",
    "SetFocus(",
    "SetWindowsHookEx(",
    "ShowWindow(",
    "PostMessageW(",
    "SendMessageW(",
    "PostMessageA(",
    "SendMessageA(",
    "BitBlt(",
    "PrintWindow(",
    "GetDC(",
    "GetWindowDC(",
    "CreateDCW(",
    "CreateCompatibleDC(",
    "WM_MOUSE",
    "WM_KEY",
    "WM_SYSKEY",
    "WM_CHAR",
    "WM_LBUTTON",
    "WM_RBUTTON",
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

/// No MCP source file may reference a mutating input, activation or desktop-capture API.
#[test]
fn mcp_sources_have_no_os_input_or_desktop_capture_path() {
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
                "{} references the forbidden OS-input/desktop-capture API {forbidden}",
                source.display()
            );
        }
    }
}

/// The catalog never advertises an OS-input or desktop-capture tool name.
#[test]
fn catalog_advertises_no_os_input_tools() {
    use strum::VariantArray;

    for tool in simoder_mcp::BuiltinToolId::VARIANTS {
        let name = tool.as_str();
        for forbidden in [
            "send_key",
            "confirm_stage",
            "desktop",
            "screen_capture",
            "type_text",
        ] {
            assert!(
                !name.contains(forbidden),
                "catalog tool {name} exposes the retired OS-input surface {forbidden}"
            );
        }
    }
}
