#![deny(unsafe_code)]

//! DevTools-side autonomy programs for the Simoder MCP fleet.
//!
//! This crate lives outside the game install and is not part of the shipped
//! `simoder_mcp.dll`:
//!
//! - [`cold_start`] launches SimCity through the EA superlink, waits for the *authenticated*
//!   in-game MCP endpoint, and reports a concrete blocked state for login/update/consent or a
//!   missing installation. It measures the foreground window and cursor before and after the
//!   launch so an unavoidable EA App/SimCity activation is recorded as an unqualified acceptance
//!   item instead of being reported as a background success.
//! - [`observer`] is the independent background-acceptance observer. It samples activation and
//!   records session input events from low-level hooks in a separate process, so the MCP-side
//!   harness cannot be fooled by in-process state.
//!
//! Neither program captures the desktop, moves the cursor, activates a window or injects input.
//! Both write versioned JSON reports through [`report::write_json_atomic`].

pub mod cold_start;
pub mod endpoint;
pub mod observer;
pub mod qa_flow;
pub mod report;

#[cfg(windows)]
pub mod win32;
