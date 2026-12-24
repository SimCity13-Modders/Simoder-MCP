#![forbid(unsafe_code)]

//! One-command QA orchestration on top of the authenticated in-game MCP endpoint.
//!
//! [`run_qa_flow`] turns the manual multi-step test loop (enter game, create a fresh region,
//! claim a city, load it, wait for the city, capture a PNG) into a single call. It only uses
//! authenticated MCP `tools/call` requests through [`LoopbackEndpoint`]; it never injects input,
//! activates windows or captures the desktop.
//!

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use base64::Engine as _;

use crate::endpoint::LoopbackEndpoint;
use crate::report::now_unix_ms;

mod client;
mod steps;
use client::*;
use steps::*;

/// Inputs of one QA flow run.
#[derive(Debug, Clone)]
pub struct QaFlowOptions {
    /// Create a fresh Sandbox region from this template key or name, then claim/load a city.
    pub fresh_region: Option<String>,
    /// Load a city from an existing region id instead of creating a region.
    pub load_region: Option<u32>,
    /// Explicit new-region name; generated when absent.
    pub region_name: Option<String>,
    /// City uid to claim/load; the first box is used when absent.
    pub claim_uid: Option<u32>,
    /// Output PNG path for the city capture.
    pub capture: Option<PathBuf>,
    /// Wait after the city is entered before capturing (render settle).
    pub settle: Duration,
    /// Overall flow budget.
    pub timeout: Duration,
}

impl Default for QaFlowOptions {
    fn default() -> Self {
        Self {
            fresh_region: None,
            load_region: None,
            region_name: None,
            claim_uid: None,
            capture: None,
            settle: Duration::from_secs(20),
            timeout: Duration::from_secs(180),
        }
    }
}

/// Result of one QA flow run; serialized into the cold-start report by the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QaFlowReport {
    /// `ok` or `error`.
    pub outcome: String,
    /// Ordered human-readable steps performed.
    pub steps: Vec<String>,
    /// Region id used by the flow.
    pub region_id: Option<u32>,
    /// Region name used by the flow.
    pub region_name: Option<String>,
    /// Claimed/loaded city uid.
    pub city_uid: Option<u32>,
    /// Claimed/loaded box id.
    pub box_id: Option<u32>,
    /// Written capture path.
    pub capture_path: Option<String>,
    /// Capture PNG byte count.
    pub capture_bytes: Option<usize>,
    /// Renderer-issued capture identity returned by the MCP frame response.
    pub capture_id: Option<String>,
    /// Concrete error when `outcome` is `error`.
    pub error: Option<String>,
}

impl QaFlowReport {
    fn new() -> Self {
        Self {
            outcome: "error".into(),
            steps: Vec::new(),
            region_id: None,
            region_name: None,
            city_uid: None,
            box_id: None,
            capture_path: None,
            capture_bytes: None,
            capture_id: None,
            error: None,
        }
    }

    fn fail(mut self, detail: String) -> Self {
        self.outcome = "error".into();
        self.error = Some(detail);
        self
    }
}

/// A region row read from `simcity_get_regions`.
#[derive(Debug, Clone)]
struct RegionRow {
    id: u32,
    name: String,
    boxes: Vec<BoxRow>,
}

/// A claimable box row read from `simcity_get_regions`.
#[derive(Debug, Clone)]
struct BoxRow {
    id: u32,
    uid: u32,
    claimed: bool,
}

/// Find a key in a JSON value tree (the MCP tools wrap their payloads at different depths).
fn find_key<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            map.values().find_map(|child| find_key(child, key))
        }
        serde_json::Value::Array(items) => items.iter().find_map(|child| find_key(child, key)),
        _ => None,
    }
}

fn key_str(value: &serde_json::Value, key: &str) -> Option<String> {
    find_key(value, key).and_then(|found| match found {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

fn key_u64(value: &serde_json::Value, key: &str) -> Option<u64> {
    find_key(value, key).and_then(|found| match found {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    })
}

fn key_bool(value: &serde_json::Value, key: &str) -> Option<bool> {
    find_key(value, key).and_then(|found| match found {
        serde_json::Value::Bool(flag) => Some(*flag),
        serde_json::Value::String(text) => match text.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    })
}

/// Run the configured QA flow against an already-ready authenticated endpoint.
pub fn run_qa_flow(endpoint: &LoopbackEndpoint, options: &QaFlowOptions) -> QaFlowReport {
    let mut report = QaFlowReport::new();
    let deadline = Instant::now() + options.timeout;
    let result = (|| -> Result<(), String> {
        if options.fresh_region.is_some() && options.load_region.is_some() {
            return Err("--fresh-region and --load-region are mutually exclusive".into());
        }
        let capture_only = options.fresh_region.is_none() && options.load_region.is_none();
        if !capture_only || stage(endpoint, deadline)? != "inCity" {
            ensure_main_menu(endpoint, remaining(deadline)?, &mut report.steps)?;
        }
        let (region, box_row) = if let Some(template) = &options.fresh_region {
            let template_id = resolve_template(endpoint, template, deadline)?;
            report
                .steps
                .push(format!("resolved template '{template}' -> {template_id}"));
            let region_name = options
                .region_name
                .clone()
                .unwrap_or_else(|| format!("QA {template} {}", now_unix_ms() / 1000 % 1_000_000));
            let created = call_with_deadline(
                endpoint,
                "simcity_create_sandbox_region",
                serde_json::json!({"regionName": region_name, "templateId": template_id}),
                deadline,
            )?;
            operation_result(&created)?;
            report.steps.push(format!("created region '{region_name}'"));
            let region = wait_for_region(endpoint, &region_name, deadline)?;
            let box_row = select_box(&region, options.claim_uid)?;
            claim_box(endpoint, region.id, &box_row, &mut report.steps, deadline)?;
            (region.clone(), box_row)
        } else if let Some(region_id) = options.load_region {
            let region = regions(endpoint, deadline)?
                .into_iter()
                .find(|region| region.id == region_id)
                .ok_or_else(|| format!("region {region_id} not found"))?;
            let box_row = select_box(&region, options.claim_uid)?;
            claim_box(endpoint, region.id, &box_row, &mut report.steps, deadline)?;
            (region, box_row)
        } else {
            if options.capture.is_none() {
                return Err(
                    "nothing to do: pass --fresh-region, --load-region or --capture".into(),
                );
            }
            if stage(endpoint, deadline)? != "inCity" {
                return Err(
                    "--capture without --fresh-region/--load-region requires an active city".into(),
                );
            }
            report
                .steps
                .push("capture-only flow in the active city".into());
            (
                RegionRow {
                    id: 0,
                    name: String::new(),
                    boxes: Vec::new(),
                },
                BoxRow {
                    id: 0,
                    uid: 0,
                    claimed: true,
                },
            )
        };
        report.region_id = (region.id != 0).then_some(region.id);
        report.region_name = (!region.name.is_empty()).then_some(region.name.clone());
        report.box_id = (box_row.id != 0).then_some(box_row.id);
        report.city_uid = (box_row.uid != 0).then_some(box_row.uid);
        if options.fresh_region.is_some() || options.load_region.is_some() {
            load_city(endpoint, region.id, &box_row, &mut report.steps, deadline)?;
            wait_in_city(endpoint, remaining(deadline)?, &mut report.steps)?;
        }
        if options.capture.is_some() {
            wait_ui_ingame(endpoint, remaining(deadline)?, &mut report.steps)?;
            // The whole wait, including settle, stays inside the flow budget.
            let settle = options.settle.min(remaining(deadline)?);
            sleep_ms(settle.as_millis() as u64);
            report
                .steps
                .push(format!("settled {} ms before capture", settle.as_millis()));
            // Re-check after the settle: the UI must still be the in-game HUD, not a menu/loading
            // overlay that appeared while waiting.
            wait_ui_ingame(endpoint, remaining(deadline)?, &mut report.steps)?;
        }
        if let Some(path) = &options.capture {
            let (bytes, capture_id) = capture(endpoint, path, &mut report.steps, deadline)?;
            report.capture_path = Some(path.display().to_string());
            report.capture_bytes = Some(bytes);
            report.capture_id = capture_id;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            report.outcome = "ok".into();
            report
        }
        Err(detail) => report.fail(detail),
    }
}

#[cfg(test)]
#[path = "qa_flow_tests.rs"]
mod tests;
