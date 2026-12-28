#![forbid(unsafe_code)]

//! Argument validation and typed parser helpers shared by the built-in MCP tool catalog.
//!
//! Every helper fails closed with [`McpToolError::public`] so a malformed request never reaches the
//! game host.

use serde_json::Value as JsonValue;

use crate::config::{
    MAX_WORLD_UNIT_LIMIT, MAX_WORLD_UNIT_OFFSET, MIN_WAIT_STAGE_TIMEOUT_SECS, MIN_WORLD_UNIT_LIMIT,
    max_wait_timeout_secs,
};
use crate::host::LogLevelFilter;
use crate::types::{McpToolError, RoadDrawType};

/// Smallest interaction step count accepted by the host (`1`).
const MIN_INTERACTION_STEPS: i64 = 1;
/// Largest interaction step count accepted by the host (`256`).
const MAX_INTERACTION_STEPS: i64 = 256;
/// Smallest building rotation step count accepted by the host (`-16`).
const MIN_ROTATION_STEPS: i64 = -16;
/// Largest building rotation step count accepted by the host (`16`).
const MAX_ROTATION_STEPS: i64 = 16;

/// Validate `offset` (`0..=999_999`) and `limit` (`1..=64`) for `simcity_get_world_units`.
pub fn validate_world_pagination(offset: i64, limit: i64) -> Result<(), McpToolError> {
    if !(0..=MAX_WORLD_UNIT_OFFSET).contains(&offset)
        || !(MIN_WORLD_UNIT_LIMIT..=MAX_WORLD_UNIT_LIMIT).contains(&limit)
    {
        return Err(McpToolError::public(
            "Use offset 0..999999 and limit 1..64.",
        ));
    }
    Ok(())
}

/// Validate canonical `"slot,stamp"` world unit references (`\A(0|[1-9][0-9]{0,9}),(0|[1-9][0-9]{0,9})\z` within `i32`/`u32` bounds).
pub fn validate_canonical_unit_ref(unit_ref: &str) -> Result<(i32, u32), McpToolError> {
    let err = || {
        McpToolError::public(
            "Use a canonical native slot,stamp reference within int32/uint32 bounds.",
        )
    };
    let Some((slot_str, stamp_str)) = unit_ref.split_once(',') else {
        return Err(err());
    };
    if !is_canonical_decimal_segment(slot_str) || !is_canonical_decimal_segment(stamp_str) {
        return Err(err());
    }
    let slot = slot_str.parse::<i32>().map_err(|_| err())?;
    let stamp = stamp_str.parse::<u32>().map_err(|_| err())?;
    Ok((slot, stamp))
}

pub(super) fn is_canonical_decimal_segment(s: &str) -> bool {
    if s.is_empty() || s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s == "0" || !s.starts_with('0')
}

/// Validate session deadlines before dispatching a potentially mutating operation.
pub(super) fn session_timeout(args: &JsonValue, default: i32) -> Result<i32, McpToolError> {
    let max_timeout = max_wait_timeout_secs();
    match args.get("timeoutSeconds") {
        None => Ok(default),
        Some(value) => value
            .as_i64()
            .filter(|v| (MIN_WAIT_STAGE_TIMEOUT_SECS..=max_timeout).contains(v))
            .map(|v| v as i32)
            .ok_or_else(|| {
                McpToolError::public(format!("Use timeoutSeconds between 1 and {max_timeout}."))
            }),
    }
}

pub(super) fn require_str<'a>(args: &'a JsonValue, field: &str) -> Result<&'a str, McpToolError> {
    args.get(field)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| McpToolError::public(format!("missing required string argument '{field}'")))
}

pub(super) fn require_u32(args: &JsonValue, field: &str) -> Result<u32, McpToolError> {
    args.get(field)
        .and_then(JsonValue::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| McpToolError::public(format!("missing required uint32 argument '{field}'")))
}

/// Require a positive (`>= 1`) `u32` identifier, failing closed on zero, negative, or non-integer
/// values.
pub(super) fn require_positive_u32(args: &JsonValue, field: &str) -> Result<u32, McpToolError> {
    args.get(field)
        .and_then(JsonValue::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v != 0)
        .ok_or_else(|| McpToolError::public(format!("{field} must be a positive u32")))
}

/// Parse an optional positive (`>= 1`) `u32` identifier; absent or `null` yields `Ok(None)`, while
/// any other non-positive or wrong-typed value fails closed.
pub(super) fn optional_positive_u32(
    args: &JsonValue,
    field: &str,
) -> Result<Option<u32>, McpToolError> {
    match args.get(field) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v != 0)
            .map(Some)
            .ok_or_else(|| McpToolError::public(format!("{field} must be a positive u32"))),
    }
}

/// Parse an optional [`RoadDrawType`] with a default when absent or `null`, failing closed on
/// non-string or unrecognized values.
pub(super) fn optional_road_draw_type(
    args: &JsonValue,
    field: &str,
    default: RoadDrawType,
) -> Result<RoadDrawType, McpToolError> {
    match args.get(field) {
        None | Some(JsonValue::Null) => Ok(default),
        Some(JsonValue::String(raw)) => raw
            .parse::<RoadDrawType>()
            .map_err(|_| McpToolError::public(format!("invalid {field} '{raw}'"))),
        Some(_) => Err(McpToolError::public(format!(
            "{field} must be a road draw type string"
        ))),
    }
}

/// Parse an optional interaction `steps` count aligned with the host's `1..=256` bound.
pub(super) fn optional_interaction_steps(
    args: &JsonValue,
    default: u32,
) -> Result<u32, McpToolError> {
    match args.get("steps") {
        None | Some(JsonValue::Null) => Ok(default),
        Some(value) => value
            .as_i64()
            .filter(|v| (MIN_INTERACTION_STEPS..=MAX_INTERACTION_STEPS).contains(v))
            .map(|v| v as u32)
            .ok_or_else(|| McpToolError::public("steps must be an integer within 1..=256")),
    }
}

/// Parse an optional building `rotateSteps` count aligned with the host's `-16..=16` bound.
pub(super) fn optional_rotation_steps(args: &JsonValue) -> Result<i32, McpToolError> {
    match args.get("rotateSteps") {
        None | Some(JsonValue::Null) => Ok(0),
        Some(value) => value
            .as_i64()
            .filter(|v| (MIN_ROTATION_STEPS..=MAX_ROTATION_STEPS).contains(v))
            .map(|v| v as i32)
            .ok_or_else(|| McpToolError::public("rotateSteps must be an integer within -16..=16")),
    }
}

pub(super) fn require_i64(args: &JsonValue, field: &str) -> Result<i64, McpToolError> {
    args.get(field)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| McpToolError::public(format!("missing required integer argument '{field}'")))
}

pub(super) fn require_f64(args: &JsonValue, field: &str) -> Result<f64, McpToolError> {
    args.get(field)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| McpToolError::public(format!("missing required number argument '{field}'")))
}

pub(super) fn require_norm_f64(args: &JsonValue, field: &str) -> Result<f64, McpToolError> {
    let val = require_f64(args, field)?;
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(McpToolError::public(format!(
            "argument '{field}' must be within 0.0..=1.0"
        )));
    }
    Ok(val)
}

pub(super) fn require_bool(args: &JsonValue, field: &str) -> Result<bool, McpToolError> {
    args.get(field)
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| McpToolError::public(format!("missing required boolean argument '{field}'")))
}

pub(super) fn optional_finite_f64(
    args: &JsonValue,
    field: &str,
) -> Result<Option<f64>, McpToolError> {
    match args.get(field) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or_else(|| {
                McpToolError::public(format!("argument '{field}' must be a finite number"))
            }),
    }
}

/// Parse the optional `level` argument into a minimum [`LogLevelFilter`].
///
/// Omitted, `null`, and empty values mean no level filter. Any other non-empty value must parse
/// case-insensitively to a canonical level or fails closed with [`McpToolError::public`].
pub(super) fn parse_log_level(args: &JsonValue) -> Result<Option<LogLevelFilter>, McpToolError> {
    let Some(raw) = optional_log_text(args, "level")? else {
        return Ok(None);
    };
    raw.parse::<LogLevelFilter>().map(Some).map_err(|_| {
        McpToolError::public(format!(
            "invalid level '{raw}'; expected trace, debug, info, warn, or error"
        ))
    })
}

/// Parse one optional string log filter (`level`, `source`, or `contains`).
///
/// Omitted and `null` values are unset; an empty string is treated as unset for backward
/// compatibility. Any non-string, non-null value fails closed with [`McpToolError::public`].
pub(super) fn optional_log_text<'a>(
    args: &'a JsonValue,
    field: &str,
) -> Result<Option<&'a str>, McpToolError> {
    match args.get(field) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(value)) if value.is_empty() => Ok(None),
        Some(JsonValue::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(McpToolError::public(format!(
            "argument '{field}' must be a string or null"
        ))),
    }
}

#[cfg(test)]
#[path = "session_timeout_tests.rs"]
mod session_timeout_tests;
