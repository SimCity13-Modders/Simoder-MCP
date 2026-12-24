#![forbid(unsafe_code)]

//! Machine-checked catalog disposition matrix.
//!
//! [`docs/tool-inventory.md`] must contain one row per built-in tool with the label from
//! [`BuiltinToolId::disposition`], and the live catalog (filtered by a host that advertises every
//! availability-ready route) must be a subset of the documented set. A new tool, a stale row or a
//! live tool without a documented disposition fails this test.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value as JsonValue, json};
use simoder_mcp::catalog::status::{
    MISSING_EXECUTION_SCOPE_DETAIL, MISSING_INTERACTION_SEAM_DETAIL, RETIRED_TOOLS, ToolDisposition,
};
use simoder_mcp::{
    BuiltinToolId, GameOperationFn, LiveHostBackend, McpAuthManager, McpServerEngine, McpToolError,
    NativeMcpLifecycle,
};
use strum::VariantArray;

/// Path of the maintained tool inventory relative to this crate.
const INVENTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/tool-inventory.md");

/// One parsed matrix row: label and evidence cells.
struct DocumentedRow {
    label: String,
    evidence: String,
}

/// Parse the documented `| Tool | Disposition | Evidence |` rows.
fn documented_rows() -> BTreeMap<String, DocumentedRow> {
    let text = std::fs::read_to_string(INVENTORY)
        .unwrap_or_else(|error| panic!("read {INVENTORY}: {error}"));
    let mut rows = BTreeMap::new();
    for line in text.lines() {
        let Some(cells) = line.strip_prefix("| `") else {
            continue;
        };
        let mut parts = cells.split('|');
        let Some(name_end) = parts.next() else {
            continue;
        };
        let name = name_end.trim().trim_end_matches('`');
        if !(name.starts_with("simcity_") || name.starts_with("simoder_")) {
            continue;
        }
        let label = parts.next().unwrap_or_default().trim().to_owned();
        let evidence = parts.next().unwrap_or_default().trim().to_owned();
        let previous = rows.insert(name.to_owned(), DocumentedRow { label, evidence });
        assert!(previous.is_none(), "duplicate documented row for {name}");
    }
    rows
}

/// Build the live catalog for a host that advertises every availability-ready operation.
fn live_catalog_names() -> Vec<String> {
    let bridge: GameOperationFn = Arc::new(|packet, _| {
        let packet: JsonValue = serde_json::from_str(packet)
            .unwrap_or_else(|error| panic!("decode live bridge packet: {error}"));
        assert_eq!(packet, json!({"op": "capabilities"}));
        Ok(json!({"ok":true,"result":{
            "contractVersion":1,
            "moduleLifecycleAbi":2,
            "routes":[
                "observe","regions","region-details","region-templates","world-units","world-unit",
                "zone-lots","unit-snapshot","get-build-tools","inspect-ui-tree","query-ui-dom",
                "simoder-ui-state","bridge-telemetry","eval-ui-bridge","capture-frame",
                "region-runtime","region-metadata","region-validate","mod-settings-get"
            ],
            "authorizedRoutes":[
                "enter-menu","ui-action","operation-status","load-city","save-city",
                "return-to-menu","close-game","move-camera","select-tool",
                "create-sandbox-region","claim-city","mod-settings-set","mod-settings-reset"
            ],
            "operations":[
                {"op":"mod-settings-get","ready":true},
                {"op":"mod-settings-set","ready":true},
                {"op":"mod-settings-reset","ready":true}
            ],
            "ownedCaptureReceipts":true
        }})
        .to_string())
    });
    let backend = LiveHostBackend::with_game_operations(std::process::id(), None, Some(bridge))
        .with_authorized_game_operations(Some(Arc::new(|_, _, _| {
            Err(McpToolError::public(
                "the catalog matrix test never dispatches a game operation",
            ))
        })));
    let engine = McpServerEngine::new(
        Arc::new(NativeMcpLifecycle::new()),
        McpAuthManager::new(1),
        Arc::new(backend),
    );
    engine
        .list_all_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

/// Every built-in tool carries exactly one documented label; unavailable labels carry the host text.
#[test]
fn every_documented_row_matches_the_catalog_disposition() {
    let rows = documented_rows();
    for tool in BuiltinToolId::VARIANTS {
        let name = tool.as_str();
        let row = rows
            .get(name)
            .unwrap_or_else(|| panic!("{name} has no documented disposition row"));
        let disposition = tool.disposition();
        assert_eq!(
            row.label,
            disposition.label(),
            "{name} documents '{}' but the catalog says '{}'",
            row.label,
            disposition.label()
        );
        if let ToolDisposition::Unavailable { detail, .. } = disposition {
            assert!(
                row.evidence.contains(detail),
                "{name} evidence must carry the host reason text '{detail}', got '{}'",
                row.evidence
            );
        }
    }
}

/// Retired names stay documented so an upgrading client finds the replacement.
#[test]
fn retired_names_are_documented_with_their_replacement() {
    let rows = documented_rows();
    for (name, disposition) in RETIRED_TOOLS {
        let row = rows
            .get(*name)
            .unwrap_or_else(|| panic!("retired {name} has no documented row"));
        assert_eq!(row.label, disposition.label());
    }
}

/// The matrix has no stale rows for names the catalog and retirement list do not define.
#[test]
fn documented_rows_contain_no_unknown_tools() {
    let rows = documented_rows();
    for name in rows.keys() {
        let live = name.parse::<BuiltinToolId>().is_ok();
        let retired = RETIRED_TOOLS.iter().any(|(retired, _)| retired == name);
        assert!(live || retired, "documented row {name} names no known tool");
    }
}

/// The live catalog is a subset of the documented matrix and contains only background-safe tools.
#[test]
fn live_advertised_catalog_is_fully_documented() {
    let rows = documented_rows();
    let live = live_catalog_names();
    assert_eq!(live.len(), 44, "unexpected live catalog: {live:?}");
    for name in &live {
        let row = rows
            .get(name)
            .unwrap_or_else(|| panic!("live tool {name} has no documented row"));
        assert_eq!(
            row.label, "verified-background",
            "live tool {name} must be background-safe, documented as '{}'",
            row.label
        );
    }
    for name in [
        "simcity_click",
        "simcity_drag",
        "simcity_build_road",
        "simcity_assign_zone",
        "simcity_place_building",
    ] {
        assert!(!live.iter().any(|tool| tool == name));
        assert_eq!(
            rows.get(name).map(|row| row.label.as_str()),
            Some("unavailable:missing-interaction-seam")
        );
    }
    for name in ["simcity_create_sandbox_region", "simcity_claim_city"] {
        assert!(live.iter().any(|tool| tool == name));
        assert_eq!(
            rows.get(name).map(|row| row.label.as_str()),
            Some("verified-background")
        );
    }
}

/// The documented counts are the acceptance numbers, not an estimate.
#[test]
fn documented_status_counts_match_the_catalog() {
    let rows = documented_rows();
    let count = |label: &str| rows.values().filter(|row| row.label == label).count();
    assert_eq!(count("verified-background"), 44);
    assert_eq!(count("unavailable:missing-interaction-seam"), 5);
    assert_eq!(count("unavailable:missing-execution-scope"), 0);
    assert_eq!(count("replaced-by:simcity_skip_intro"), 1);
    assert_eq!(count("replaced-by:simcity_get_startup_state"), 1);
    assert_eq!(
        count("unavailable:missing-interaction-seam")
            + count("unavailable:missing-execution-scope"),
        5
    );
    assert!(
        MISSING_INTERACTION_SEAM_DETAIL.contains("interaction seam")
            && MISSING_EXECUTION_SCOPE_DETAIL.contains("authorization scope")
    );
}

/// Path of the code-derived per-tool capability status table.
const CAPABILITY_STATUS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/capability-status.md"
);

/// Every catalog tool must have one capability row with the exact `required_grant()` and
/// `disposition()` from code; no unknown or duplicate tool rows are allowed.
#[test]
fn capability_status_table_matches_catalog_tools_grants_and_dispositions() {
    let text = std::fs::read_to_string(CAPABILITY_STATUS)
        .unwrap_or_else(|error| panic!("read {CAPABILITY_STATUS}: {error}"));
    let mut rows: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for line in text.lines() {
        if !(line.starts_with("| `simcity_") || line.starts_with("| `simoder_")) {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        assert_eq!(cells.len(), 5, "capability row must have 5 columns: {line}");
        let tool = cells[0].trim_matches('`').to_owned();
        assert!(!cells[1].is_empty(), "purpose missing for {tool}");
        assert!(!cells[3].is_empty(), "route/op missing for {tool}");
        let grant = cells[2].trim_matches('`').to_owned();
        let state = cells[4].to_owned();
        assert!(
            rows.insert(tool.clone(), (cells[1].to_owned(), grant, state))
                .is_none(),
            "duplicate capability row for {tool}"
        );
    }
    assert_eq!(
        rows.len(),
        BuiltinToolId::VARIANTS.len(),
        "capability status must cover every BuiltinToolId variant"
    );
    for tool in BuiltinToolId::VARIANTS {
        let name = tool.as_str();
        let Some((purpose, grant, state)) = rows.get(name) else {
            panic!("capability-status.md is missing catalog tool {name}");
        };
        assert!(!purpose.is_empty(), "purpose missing for {name}");
        assert_eq!(
            grant,
            tool.required_grant().as_str(),
            "grant mismatch for {name}"
        );
        let disposition = state.split(';').next().unwrap_or_default().trim();
        assert_eq!(
            disposition,
            tool.disposition().label(),
            "disposition mismatch for {name}"
        );
    }
    for name in rows.keys() {
        assert!(
            BuiltinToolId::VARIANTS
                .iter()
                .any(|tool| tool.as_str() == name),
            "capability-status.md documents unknown tool {name}"
        );
    }
}
