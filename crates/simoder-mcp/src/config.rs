#![forbid(unsafe_code)]

//! Protocol constants, ABI v2 contract fingerprints, payload size bounds, and `Simoder-OpenSCP`
//! retail debug-tool identifiers for `simoder-mcp`.

/// Canonical `Simoder-SDK/Native/native.h` normative contract bundle SHA-256 hex digest (`SD_CONTRACT_SHA256_HEX`).
pub const SD_CONTRACT_SHA256_HEX: &str =
    "00c98e36f669c6c4f16f7ffd9073130ae9798543b3d0759d7c1937f443e6e236";

/// Root host ABI version (`SD_U2A_HOST_VERSION = 2`).
pub const SD_U2A_HOST_VERSION: u32 = 2;

/// Base contract version required by `SdModuleDescriptorV2` (`SD_BASE_CONTRACT_VERSION = 1`).
pub const SD_BASE_CONTRACT_VERSION: u32 = 1;

/// Exact byte size of `SdModuleDescriptorV2` (`56` bytes).
pub const SD_MODULE_DESCRIPTOR_V2_SIZE: u32 = 56;

/// Maximum number of active/retained module owner generations tracked in the native mod DLL (`128`).
pub const MAX_MODULE_GENERATIONS: usize = 128;

/// MCP protocol revision negotiated with current clients (`2025-11-25`).
pub const MCP_PROTOCOL_VERSION_2025_11_25: &str = "2025-11-25";

/// Canonical native MCP DevTool mod identifier (`mods/simoder.devtools/mod.toml` `[metadata] id`).
pub const MCP_NATIVE_MOD_ID: &str = "simoder.devtools";

/// Server name advertised in the MCP `initialize` response.
pub const MCP_SERVER_NAME: &str = "simoder-mcp";

/// Server semantic version advertised in the MCP `initialize` response.
pub const MCP_SERVER_VERSION: &str = "0.2.0";

/// Cross-tool safety and workflow instructions returned during MCP `initialize`.
pub const MCP_SERVER_INSTRUCTIONS: &str = "Simoder native MCP DevTool (.dll) operates inside the running SimCity process via Simoder's ABI v2 host boundary. No MCP tools are callable when the game is not running or when the mod is quiesced. Every tool invocation requires an authenticated client session, explicit user agent-access consent, and applicable permission grants. Mutations (region creation, city claim, city load) are never retried automatically; inspect session/regions state before retrying after a partial or unknown outcome.";

/// Maximum character/byte length (`4096`) preserved on public native/MCP tool error messages before truncation.
pub const MAX_MCP_ERROR_MESSAGE_BYTES: usize = 4096;

/// Maximum inbound JSON-RPC request frame size (`32 MiB`, matching `UserPipe` and client-boundary tests).
pub const MAX_MCP_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Maximum complete JSON-RPC response body (`64 MiB`) the loopback Streamable HTTP transport writes.
///
/// A capture result carries a base64 `image/png` content block *and* its `structuredContent`, so one
/// response is several times the PNG size. A response above this bound is answered with one complete
/// JSON-RPC error ([`JSONRPC_PAYLOAD_TOO_LARGE_CODE`]) that reports the observed size rather than a
/// truncated body or a dropped connection.
pub const MAX_MCP_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// JSON-RPC error code returned when one response would exceed [`MAX_MCP_RESPONSE_BYTES`].
///
/// The error object also carries `data.error = "payload_too_large"`, `data.observedBytes`, and
/// `data.limitBytes`. MCP JSON-RPC errors are delivered with HTTP `200` so the client always receives
/// one complete, parseable frame.
pub const JSONRPC_PAYLOAD_TOO_LARGE_CODE: i64 = -32002;

/// Maximum valid `offset` parameter for `simcity_get_world_units` (`0..=999_999`).
pub const MAX_WORLD_UNIT_OFFSET: i64 = 999_999;

/// Minimum valid `limit` parameter for `simcity_get_world_units` (`1`).
pub const MIN_WORLD_UNIT_LIMIT: i64 = 1;

/// Maximum valid `limit` parameter for `simcity_get_world_units` (`64`).
pub const MAX_WORLD_UNIT_LIMIT: i64 = 64;

/// Minimum valid `timeoutSeconds` for `simcity_wait_for_stage` (`1`).
pub const MIN_WAIT_STAGE_TIMEOUT_SECS: i64 = 1;

/// Default maximum valid `timeoutSeconds` for `simcity_wait_for_stage` and session-transition tools
/// (`300` seconds).
///
/// The effective ceiling can be raised per installation with [`ENV_MCP_MAX_WAIT_TIMEOUT_SECS`] up to
/// [`HARD_MAX_WAIT_TIMEOUT_SECS`]; the value is a client wait bound, not a host-operation timeout.
pub const MAX_WAIT_STAGE_TIMEOUT_SECS: i64 = 300;

/// Environment variable overriding the maximum accepted `timeoutSeconds` (`1..=3600`).
pub const ENV_MCP_MAX_WAIT_TIMEOUT_SECS: &str = "SIMODER_MCP_MAX_WAIT_TIMEOUT_SECS";

/// Hard ceiling (`3600` seconds) for [`ENV_MCP_MAX_WAIT_TIMEOUT_SECS`].
pub const HARD_MAX_WAIT_TIMEOUT_SECS: i64 = 3_600;

/// Default threshold (`90` seconds) before `simcity_wait_for_stage` reports
/// `SuspectedInfiniteLoading` for a stalled loading/starting stage.
///
/// This is a diagnostic signal only: it never triggers a force-kill or any other
/// destructive action against the game process.
pub const DEFAULT_LOADING_STALL_THRESHOLD_SECS: u64 = 90;

/// Minimum valid `length` for `simoder_read_game_memory` (`1` byte).
pub const MIN_MEMORY_READ_BYTES: i64 = 1;

/// Default maximum valid `length` for `simoder_read_game_memory` (`1 MiB`).
///
/// The effective ceiling can be raised per installation with [`ENV_MCP_MAX_MEMORY_READ_BYTES`] up to
/// [`HARD_MAX_MEMORY_READ_BYTES`]. A read returns hexadecimal bytes and a SHA-256 digest, so the
/// hard ceiling (`16 MiB`) still fits the `64 MiB` response bound.
pub const MAX_MEMORY_READ_BYTES: i64 = 1024 * 1024;

/// Environment variable overriding the maximum `simoder_read_game_memory` length in bytes.
pub const ENV_MCP_MAX_MEMORY_READ_BYTES: &str = "SIMODER_MCP_MAX_MEMORY_READ_BYTES";

/// Hard ceiling (`16 MiB`) for [`ENV_MCP_MAX_MEMORY_READ_BYTES`].
pub const HARD_MAX_MEMORY_READ_BYTES: i64 = 16 * 1024 * 1024;

/// Maximum number of log lines returned by `simoder_get_logs` (`200`).
pub const MAX_LOG_TAIL_LINES: i64 = 200;

/// Default number of log lines returned by `simoder_get_logs` (`80`).
pub const DEFAULT_LOG_TAIL_LINES: i64 = 80;

/// Default loopback bind address for the game-hosted Streamable HTTP MCP server (`ADR 0001`).
pub const DEFAULT_MCP_HTTP_BIND: &str = "127.0.0.1:47391";

/// Streamable HTTP endpoint path for MCP JSON-RPC requests (`http://127.0.0.1:47391/mcp`).
pub const MCP_HTTP_ENDPOINT_PATH: &str = "/mcp";

/// Route required by the Codex bridge so a legacy native mod cannot receive its tool calls.
pub const MCP_HTTP_BACKGROUND_PATH: &str = "/mcp/background-v1";

/// Loopback health endpoint path (`http://127.0.0.1:47391/health`).
pub const MCP_HTTP_HEALTH_PATH: &str = "/health";

/// Environment variable overriding the loopback bind address; a non-loopback address is refused.
pub const ENV_MCP_HTTP_BIND: &str = "SIMODER_MCP_BIND";

/// Environment variable configuring an explicit bearer token requirement.
pub const ENV_MCP_HTTP_TOKEN: &str = "SIMODER_MCP_TOKEN";

/// Relative path under the game root of the Simoder configuration document shared with the host.
///
/// The host seeds and validates this document; its strict `automation` root table is the single
/// source for the in-process city scope and the native MCP module's `session.mutate` grant.
/// See the `crate::grants` module for the exact schema and validation.
pub const CONFIG_TOON_RELATIVE_PATH: &str = "simoder/config.toon";

/// Maximum accepted byte size (`1 MiB`) of `simoder/config.toon`.
///
/// Matches the host's TOON input ceiling (`TOON_MAX_FILE_BYTES` in `simoder-formats`) so a document
/// the host accepts is never silently truncated here; anything larger is rejected whole.
pub const MAX_CONFIG_TOON_FILE_BYTES: usize = 1024 * 1024;

/// Relative file path under the game root storing the generated loopback bearer token.
pub const MCP_TOKEN_RELATIVE_PATH: &str = "simoder/mcp_token.txt";

/// Named Win32 mutex enforcing one active MCP service generation per Windows session (`ADR 0001`).
pub const MCP_SINGLETON_MUTEX_NAME: &str = r"Local\SimoderMcpDevToolSingletonV2";

/// Default local developer session identifier for loopback Streamable HTTP clients.
pub const DEFAULT_LOOPBACK_SESSION_ID: &str = "loopback-game-session";

/// Retail SimCity DBPF tool-definition group (`0x09878A01`, `Simoder-OpenSCP` `sc_properties::debug_tools::TOOL_GROUP`).
pub const OPENSCP_TOOL_GROUP: u32 = 0x0987_8A01;

/// Retail parent instance shared by 310 visible building tools (`0xAF042E9A`, `LIVE_TOOL_PARENT`).
pub const OPENSCP_LIVE_TOOL_PARENT: u32 = 0xAF04_2E9A;

/// Default target menu category for unlocking retail debug tools (`0xC710B6E9`, `DEFAULT_CATEGORY`).
pub const OPENSCP_DEFAULT_CATEGORY: u32 = 0xC710_B6E9;

/// Default target UI subcategory for unlocking retail debug tools (`0x9D2EF585`, `DEFAULT_UI_CATEGORY`).
pub const OPENSCP_DEFAULT_UI_CATEGORY: u32 = 0x9D2E_F585;

/// Retail instances of the three property-gated SimCity development tools (`Edit Unit Prop`, `Edit Snap Points`, `Unit Connecter`).
pub const OPENSCP_DEBUG_TOOLS: [u32; 3] = [0x53B7_7423, 0xA2AA_4268, 0xB65E_1F2E];

/// Parse a positive integer environment override and clamp it to `1..=hard_max`.
///
/// Absent, non-Unicode, unparsable or non-positive values fall back to `default` so a malformed
/// override never shrinks or widens the bound unexpectedly.
pub fn configured_cap(raw: Option<&std::ffi::OsStr>, default: i64, hard_max: i64) -> i64 {
    raw.and_then(|value| value.to_str())
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0)
        .map_or(default, |value| value.clamp(1, hard_max))
}

/// Effective maximum `simoder_read_game_memory` length in bytes.
pub fn max_memory_read_bytes() -> i64 {
    configured_cap(
        std::env::var_os(ENV_MCP_MAX_MEMORY_READ_BYTES).as_deref(),
        MAX_MEMORY_READ_BYTES,
        HARD_MAX_MEMORY_READ_BYTES,
    )
}

/// Effective maximum `timeoutSeconds` accepted by wait and session-transition tools.
pub fn max_wait_timeout_secs() -> i64 {
    configured_cap(
        std::env::var_os(ENV_MCP_MAX_WAIT_TIMEOUT_SECS).as_deref(),
        MAX_WAIT_STAGE_TIMEOUT_SECS,
        HARD_MAX_WAIT_TIMEOUT_SECS,
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    // The hard ceilings hold at compile time; this also documents the response-budget relationship.
    const _: () = assert!(MAX_MEMORY_READ_BYTES <= HARD_MAX_MEMORY_READ_BYTES);
    const _: () = assert!(HARD_MAX_MEMORY_READ_BYTES * 2 < MAX_MCP_RESPONSE_BYTES as i64);
    const _: () = assert!(MAX_WAIT_STAGE_TIMEOUT_SECS <= HARD_MAX_WAIT_TIMEOUT_SECS);

    /// Environment overrides are clamped to the documented hard ceiling and ignore malformed input.
    #[test]
    fn configured_cap_clamps_overrides_and_falls_back_on_invalid_values() {
        assert_eq!(configured_cap(None, 300, 3_600), 300);
        assert_eq!(configured_cap(Some(OsStr::new("900")), 300, 3_600), 900);
        assert_eq!(configured_cap(Some(OsStr::new(" 900 ")), 300, 3_600), 900);
        assert_eq!(configured_cap(Some(OsStr::new("9000")), 300, 3_600), 3_600);
        assert_eq!(configured_cap(Some(OsStr::new("0")), 300, 3_600), 300);
        assert_eq!(configured_cap(Some(OsStr::new("-5")), 300, 3_600), 300);
        assert_eq!(
            configured_cap(Some(OsStr::new("not-a-number")), 300, 3_600),
            300
        );
    }
}
