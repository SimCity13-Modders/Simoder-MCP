#![forbid(unsafe_code)]

//! Regression guard: the Codex bridge never launches a URI or a process.
//!
//! Cold start belongs to the on-demand `simoder-cold-start` DevTools program. The bridge only
//! forwards JSON-RPC to a running loopback endpoint and advertises an empty catalog while that
//! endpoint is offline.
//!
//! The bridge script is owned by the agent-configuration repository. This guard is deterministic:
//! it always scans the checked-in bridge snapshot and additionally scans the live script when
//! `SIMODER_MCP_BRIDGE` names it or the workspace checkout contains it. It never skips.

use std::path::{Path, PathBuf};

/// Checked-in snapshot of the configuration-owned Codex bridge (`tests/fixtures/`).
const BRIDGE_FIXTURE: &str = include_str!("fixtures/simoder-mcp-bridge.mjs");

/// Tokens that would mean the bridge can activate EA App/SimCity or spawn a process.
const FORBIDDEN: &[&str] = &[
    "child_process",
    "spawn(",
    "spawnSync",
    "exec(",
    "execFile",
    "execSync",
    "fork(",
    "origin2://",
    "link2ea://",
    "ShellExecute",
    "ProcessStartInfo",
    "start \"\"",
];

/// Resolve an explicitly configured or workspace-local bridge script.
///
/// `SIMODER_MCP_BRIDGE` is authoritative when set and must name a readable file. Without it, the
/// live workspace script is used when present; a standalone checkout falls back to the fixture.
fn live_bridge_path() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("SIMODER_MCP_BRIDGE") {
        let path = PathBuf::from(raw);
        assert!(
            path.is_file(),
            "SIMODER_MCP_BRIDGE must name an existing bridge script: {}",
            path.display()
        );
        return Some(path);
    }
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .parent()
        .expect("repository root")
        .parent()
        .expect("workspace root");
    let path = repository
        .join(".dsh")
        .join("bundles")
        .join("simcity-ecosystem")
        .join("bin")
        .join("simoder-mcp-bridge.mjs");
    path.is_file().then_some(path)
}

/// Assert the bridge contains no launch primitive and keeps the versioned background route.
fn assert_bridge_contract(text: &str, origin: &str) {
    for forbidden in FORBIDDEN {
        assert!(
            !text.contains(forbidden),
            "{origin} contains the automatic-launch token {forbidden}"
        );
    }
    assert!(
        text.contains("/background-v1"),
        "{origin} must keep the versioned background transport route"
    );
    assert!(
        text.contains("handleOfflineFallback"),
        "{origin} must keep its explicit offline fallback instead of launching the game"
    );
}

/// The bridge contains no launch primitive and keeps the versioned background route.
#[test]
fn codex_bridge_never_launches_an_uri_or_process() {
    assert_bridge_contract(BRIDGE_FIXTURE, "checked-in bridge fixture");
    if let Some(path) = live_bridge_path() {
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read bridge {}: {error}", path.display()));
        assert_bridge_contract(&text, &path.display().to_string());
    }
}
