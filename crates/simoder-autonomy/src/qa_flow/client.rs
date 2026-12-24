//! Focused helpers split from the parent module.

use super::*;
/// Call a tool once with the remaining flow budget; a mutation must never be retried after it
/// may have been sent (only [`call_read`] retries idempotent operations).
pub(super) fn call_with_deadline(
    endpoint: &LoopbackEndpoint,
    name: &str,
    arguments: serde_json::Value,
    deadline: Instant,
) -> Result<serde_json::Value, String> {
    let left = remaining(deadline)?;
    endpoint.call_tool_with_timeout(name, arguments, left)
}

/// True when a tool-call error is a transient loopback transport failure worth retrying while
/// the game restarts its render/MCP thread (connect refused or a bounded read timeout).
pub(super) fn is_transient(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("connect ")
        || lower.contains("read tool response")
        || lower.contains("write tool request")
        || lower.contains("timed out")
        || lower.contains("os error 10060")
        || lower.contains("os error 10061")
}

/// Call a read-only or idempotent tool, retrying transient failures only while `deadline` allows.
pub(super) fn call_read(
    endpoint: &LoopbackEndpoint,
    name: &str,
    arguments: serde_json::Value,
    deadline: Instant,
) -> Result<serde_json::Value, String> {
    let mut last = String::from("QA flow timed out before the call could be retried");
    loop {
        let left = match remaining(deadline) {
            Ok(left) => left,
            Err(_) => return Err(last),
        };
        match endpoint.call_tool_with_timeout(name, arguments.clone(), left) {
            Ok(value) => return Ok(value),
            Err(error) if is_transient(&error) => {
                last = error;
                let left = remaining(deadline).unwrap_or_default();
                if left.is_zero() {
                    return Err(last);
                }
                sleep_ms(left.min(Duration::from_millis(1500)).as_millis() as u64);
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn stage(endpoint: &LoopbackEndpoint, deadline: Instant) -> Result<String, String> {
    let state = call_read(
        endpoint,
        "simcity_get_startup_state",
        serde_json::json!({}),
        deadline,
    )?;
    key_str(&state, "stage").ok_or_else(|| "startup state has no stage".to_string())
}

/// Return `ok`/`error` detail for one game-operation result envelope.
pub(super) fn operation_result(value: &serde_json::Value) -> Result<(), String> {
    if key_bool(value, "completed") == Some(true) {
        return Ok(());
    }
    let reason = key_str(value, "reason")
        .or_else(|| key_str(value, "error"))
        .unwrap_or_else(|| "game operation was not completed".to_string());
    Err(reason)
}

pub(super) fn sleep_ms(milliseconds: u64) {
    std::thread::sleep(Duration::from_millis(milliseconds));
}

/// Decode a standard base64 payload (padded or unpadded) from an MCP image block using the
/// workspace `base64` codec after removing transport whitespace.
pub(super) fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = input
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(cleaned.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(cleaned.as_bytes()))
        .map_err(|error| format!("invalid base64 capture payload: {error}"))
}

pub(super) fn capture(
    endpoint: &LoopbackEndpoint,
    path: &Path,
    steps: &mut Vec<String>,
    deadline: Instant,
) -> Result<(usize, Option<String>), String> {
    let response = call_read(
        endpoint,
        "simcity_capture_window",
        serde_json::json!({"target": "auto"}),
        deadline,
    )?;
    let capture_id = key_str(&response, "captureId");
    let content = find_key(&response, "content")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "capture result has no content array".to_string())?;
    let data = content
        .iter()
        .find(|block| block.get("type").and_then(serde_json::Value::as_str) == Some("image"))
        .and_then(|block| block.get("data").and_then(serde_json::Value::as_str))
        .ok_or_else(|| "capture result has no image block".to_string())?;
    let bytes = decode_base64(data)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    fs::write(path, &bytes).map_err(|error| format!("write {}: {error}", path.display()))?;
    steps.push(format!(
        "captured {} bytes to {} (captureId {})",
        bytes.len(),
        path.display(),
        capture_id.as_deref().unwrap_or("unavailable")
    ));
    Ok((bytes.len(), capture_id))
}

pub(super) fn remaining(deadline: Instant) -> Result<Duration, String> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "QA flow timed out".to_string())
}
