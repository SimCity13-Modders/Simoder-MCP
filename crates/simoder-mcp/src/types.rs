#![forbid(unsafe_code)]

//! Domain DTOs, single-source `strum` enums, MCP content blocks, and structured tool error types for `simoder-mcp`.

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use serde_with::DeserializeFromStr;
use strum::{EnumString, IntoStaticStr, VariantArray};

use crate::config::MAX_MCP_ERROR_MESSAGE_BYTES;

/// Top-level protocol, lifecycle, and transport errors in `simoder-mcp`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    /// Frame exceeded the `32 MiB` size bound ([`crate::config::MAX_MCP_FRAME_BYTES`]).
    #[error("Broker response exceeded its size bound")]
    FrameTooLarge(usize),
    /// Empty EOF or malformed JSON-RPC frame.
    #[error("The input does not contain any JSON tokens: {0}")]
    InvalidJson(String),
    /// Native MCP mod is not currently in the `Active` admitted state (for example game stopped or mod quiesced).
    #[error("MCP service is unavailable: native mod is not admitted in an active game session")]
    ServiceUnavailable,
    /// Client session is missing, expired, unconsented, or lacking required permission grants.
    #[error("MCP authorization denied: {0}")]
    AuthorizationDenied(String),
}

/// Classification of tool execution failures determining whether detailed diagnostics are disclosed on the wire.
///
/// Mirrors the client-boundary disclosure rules verified against the legacy reference fixtures:
/// - [`Self::PublicMcp`] (validation, native session, partial/unknown mutation, or auth denial) surfaces its message
///   truncated to [`MAX_MCP_ERROR_MESSAGE_BYTES`] (`4096` bytes): `"An error occurred invoking '<tool>': <msg>"`.
/// - [`Self::StatePrecondition`] reports a recoverable state precondition failure with structured recovery
///   details (current/required stage, next tool, retry hint) in `structuredContent`.
/// - [`Self::InternalMasked`] masks internal host/broker exceptions so sensitive details never leak:
///   `"An error occurred invoking '<tool>'."`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpToolError {
    /// Publicly reportable validation, native session, or permission failure (truncated to `4096` bytes).
    PublicMcp(String),
    /// Simoder could not produce a renderer frame for this request.
    NoFrame,
    /// Simoder published an operation handle, but the reply could not establish the outcome.
    GameOperationIndeterminate(String),
    /// Recoverable state precondition failure carrying structured recovery details.
    ///
    /// Boxed so [`McpToolError`] stays small for Clippy's `result_large_err` lint.
    StatePrecondition(Box<StatePreconditionError>),
    /// Internal/generic backend failure whose raw message must not be disclosed to the client.
    InternalMasked(String),
}

/// Truncate `raw` to at most [`MAX_MCP_ERROR_MESSAGE_BYTES`] bytes on a UTF-8 char boundary.
fn truncate_error_message(raw: String) -> String {
    if raw.len() <= MAX_MCP_ERROR_MESSAGE_BYTES {
        raw
    } else {
        let mut end = MAX_MCP_ERROR_MESSAGE_BYTES;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        raw[..end].to_string()
    }
}

impl McpToolError {
    /// Construct a [`Self::PublicMcp`] error with deterministic `4096`-byte UTF-8 boundary truncation.
    pub fn public(message: impl Into<String>) -> Self {
        Self::PublicMcp(truncate_error_message(message.into()))
    }

    /// Construct a [`Self::StatePrecondition`] error, truncating `details.message` to
    /// [`MAX_MCP_ERROR_MESSAGE_BYTES`] on a UTF-8 char boundary.
    pub fn state_precondition(mut details: StatePreconditionError) -> Self {
        details.message = truncate_error_message(details.message);
        Self::StatePrecondition(Box::new(details))
    }

    /// Format the wire error text returned in `CallToolResult.content[0].text` for `tool_name`.
    pub fn format_wire_text(&self, tool_name: &str) -> String {
        match self {
            Self::PublicMcp(msg) => format!("An error occurred invoking '{tool_name}': {msg}"),
            Self::NoFrame => format!("An error occurred invoking '{tool_name}': no_frame"),
            Self::GameOperationIndeterminate(id) => format!(
                "The outcome of '{tool_name}' is unknown. Check operation {id} before retrying."
            ),
            Self::StatePrecondition(details) => {
                let mut text = format!(
                    "An error occurred invoking '{tool_name}': {}",
                    details.message
                );
                if let Some(next_tool) = &details.next_tool {
                    let args_json = details
                        .next_tool_args
                        .as_ref()
                        .and_then(|args| serde_json::to_string(args).ok())
                        .unwrap_or_else(|| "{}".to_string());
                    text.push_str(&format!("\nNext: call {next_tool}({args_json})"));
                    if let Some(retry) = &details.then_retry {
                        text.push_str(&format!(", then retry {retry}"));
                    }
                }
                text
            }
            Self::InternalMasked(_) => format!("An error occurred invoking '{tool_name}'."),
        }
    }
}

/// Requested path through the SimCity front-end.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(ascii_case_insensitive)]
pub enum LaunchMode {
    /// Resume the most recent save.
    Continue,
    /// Enter play mode targeting a specific region and city.
    Play,
}

/// Externally meaningful SimCity startup and session stages.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[serde(rename_all = "camelCase")]
#[strum(ascii_case_insensitive)]
pub enum StartupStage {
    /// No active startup workflow.
    Idle,
    /// EA App is launching.
    EaStarting,
    /// EA App displayed an administrator notice.
    EaAdministratorNotice,
    /// Waiting for manual user approval of a Windows UAC prompt.
    AwaitingUac,
    /// Launcher play button stage.
    LauncherPlay,
    /// `SimCity.exe` process is starting.
    GameStarting,
    /// Intro movie is playing.
    Intro,
    /// Welcome overlay screen.
    Welcome,
    /// Main menu is ready.
    MainMenu,
    /// Region/city save selection screen.
    SaveSelection,
    /// Launcher/front-end preload stage distinct from [`Self::CityLoading`].
    ///
    /// Covers launcher or front-end asset preloading before the city simulation itself begins loading.
    FrontendLoading,
    /// City simulation is loading.
    CityLoading,
    /// City is loaded and finalized (`in_city`).
    InCity,
    /// Manual human action is required before proceeding.
    HumanActionRequired,
    /// Diagnostic indicator of a suspected infinite loading stall (never triggers force-kill).
    SuspectedInfiniteLoading,
    /// Startup workflow failed.
    Failed,
}

/// Machine-readable classification of a recoverable state precondition failure.
///
/// Serialized as `snake_case` on the wire and parsed case-insensitively via `strum`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum StatePreconditionCode {
    /// The current [`StartupStage`] does not satisfy the tool's required stage.
    RequiresStage,
    /// A city must be loaded before the tool can run.
    RequiresCity,
    /// A fresh window capture is required before the tool can run.
    RequiresCapture,
    /// Manual human action is required before the tool can proceed.
    RequiresHumanAction,
    /// The startup workflow appears stalled and needs attention.
    Stalled,
}

/// Structured recovery details for a [`McpToolError::StatePrecondition`] failure.
///
/// Never place sensitive data (filesystem paths, PIDs, tokens, or credentials) into this struct;
/// it is surfaced to MCP clients in `structuredContent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatePreconditionError {
    /// Machine-readable precondition failure classification.
    pub code: StatePreconditionCode,
    /// Human-readable explanation of the precondition failure.
    pub message: String,
    /// Observed startup stage at the time of failure, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_stage: Option<StartupStage>,
    /// Startup stage required before the tool can succeed, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_stage: Option<StartupStage>,
    /// Name of the tool the client should call next to recover.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_tool: Option<String>,
    /// JSON arguments to pass to [`Self::next_tool`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_tool_args: Option<JsonValue>,
    /// Name of the tool to retry after [`Self::next_tool`] succeeds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub then_retry: Option<String>,
    /// Number of seconds the workflow has been stalled, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stalled_seconds: Option<u64>,
}

/// Provenance source of a [`StartupStage`] observation.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(ascii_case_insensitive)]
pub enum StageSource {
    /// Authoritative native engine/bridge observation.
    NativeObservation,
    /// Visually inferred by an AI agent backed by a fresh `capture_id`.
    AiConfirmed,
    /// Stage transition wait timed out.
    Timeout,
    /// Internally synthesized fallback state.
    Internal,
}

/// Allowlisted keyboard keys accepted by `simcity_send_key`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(ascii_case_insensitive)]
pub enum AllowedKey {
    /// Escape key (`Escape`).
    Escape,
    /// Enter / Return key (`Enter`).
    Enter,
    /// Space bar (`Space`).
    Space,
}

/// Supported SimCity road drawing geometry modes (`RoadDrawType`).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Default,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(ascii_case_insensitive)]
#[repr(u32)]
pub enum RoadDrawType {
    /// Freehand curved road (`kRoadTypeCurvy = 0`).
    #[strum(to_string = "curvy")]
    Curvy = 0,
    /// Straight road segment (`kRoadTypeStraight = 1`).
    #[default]
    #[strum(to_string = "straight")]
    Straight = 1,
    /// Rectangular grid roads (`kRoadTypeGrid = 2`).
    #[strum(to_string = "grid")]
    Grid = 2,
    /// Circular arc segment (`kRoadTypeArc = 3`).
    #[strum(to_string = "arc")]
    Arc = 3,
    /// Closed circle loop (`kRoadTypeCircle = 4`).
    #[strum(to_string = "circle")]
    Circle = 4,
}

/// Supported RCI zoning modes for `simcity_assign_zone`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    DeserializeFromStr,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[strum(ascii_case_insensitive)]
pub enum ZoneType {
    /// Residential zone (`LotZoneResidential`).
    #[strum(to_string = "residential")]
    Residential,
    /// Commercial zone (`LotZoneCommercial`).
    #[strum(to_string = "commercial")]
    Commercial,
    /// Industrial zone (`LotZoneIndustrial`).
    #[strum(to_string = "industrial")]
    Industrial,
    /// Remove existing zoning (`Dezone`).
    #[strum(to_string = "unzone")]
    Unzone,
}

/// Semantic native session operations executed on the game's verified owning thread.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, IntoStaticStr, VariantArray,
)]
pub enum NativeSessionOperation {
    /// Request the Base-owned `intro.skip` UI action through the generic host `ui-action` transport.
    SkipIntro,
    /// Observe updater/menu/loading/city state and save identities.
    Observe,
    /// Complete updater (`UPDATE_COMPLETE`) and await main menu readiness.
    EnterMenu,
    /// Query active `RegionTemplates`.
    RegionTemplates,
    /// Query offline `PlayingRegions` and Sandbox flags.
    Regions,
    /// Query `GetRegionDetails` for a specific `region_id`.
    RegionDetails,
    /// Create a new offline Sandbox region via `CreateRegion`.
    CreateSandboxRegion,
    /// Claim an unclaimed city box in a Sandbox region via `CreateBox`.
    ClaimCity,
    /// Load a claimed Sandbox city and await `isLoadingFinalized`.
    LoadCity,
    /// Ask Simoder to save the configured active Sandbox city.
    SaveCity,
    /// Save the configured active city and return to the menu after confirmation.
    ReturnToMenu,
    /// List a bounded page (`offset`, `limit`) of `slot,stamp` world unit references.
    InspectWorldUnits,
    /// Inspect position, name, and property key of one `slot,stamp` world unit reference.
    InspectWorldUnit,
}

/// Typed request envelope passed to the host native session adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionRequest {
    /// Operation kind.
    pub operation: NativeSessionOperation,
    /// Optional target region ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region_id: Option<u32>,
    /// Optional target city box ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city_id: Option<u32>,
    /// Optional region template ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_id: Option<u32>,
    /// Optional explicit region or city name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional string argument (such as `"offset,limit"` or `"slot,stamp"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument: Option<String>,
    /// Optional consent id returned by a prior `pendingConsent` reply; retrying `load-city` with it
    /// polls the prompt, consumes an allowed grant once and
    /// dispatches, or returns the denial reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_id: Option<String>,
    /// Bounded operation timeout in seconds.
    pub timeout_seconds: i32,
}

/// MCP tool behavioral annotations (`annotations` in `tools/list`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// Whether the tool performs destructive state changes.
    pub destructive_hint: bool,
    /// Whether repeated identical calls have no additional effect.
    pub idempotent_hint: bool,
    /// Whether the tool interacts with external open-world systems.
    pub open_world_hint: bool,
    /// Whether the tool is strictly read-only.
    pub read_only_hint: bool,
}

impl ToolAnnotations {
    /// Construct read-only tool annotations.
    pub const fn read_only(idempotent: bool) -> Self {
        Self {
            destructive_hint: false,
            idempotent_hint: idempotent,
            open_world_hint: false,
            read_only_hint: true,
        }
    }

    /// Construct state-mutating tool annotations.
    pub const fn mutating(idempotent: bool, destructive: bool) -> Self {
        Self {
            destructive_hint: destructive,
            idempotent_hint: idempotent,
            open_world_hint: false,
            read_only_hint: false,
        }
    }
}

/// Complete MCP tool definition advertised by `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    /// Unique tool identifier.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// JSON Schema for tool input arguments.
    pub input_schema: JsonValue,
    /// Optional JSON Schema for structured tool output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<JsonValue>,
    /// Behavioral hints for MCP clients.
    pub annotations: ToolAnnotations,
}

/// Content block inside an MCP `CallToolResult` (`text` or `image`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpContentBlock {
    /// UTF-8 text content block.
    Text {
        /// Serialized JSON or diagnostic error text.
        text: String,
    },
    /// Base64-encoded image content block (used by `simcity_capture_window` and `simcity_get_diagnostics`).
    #[serde(rename_all = "camelCase")]
    Image {
        /// Base64-encoded image payload.
        data: String,
        /// MIME type (always `"image/png"` for window captures).
        mime_type: String,
    },
}

/// Standardized MCP `tools/call` result envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    /// Content blocks (`text` and optional `image/png`).
    pub content: Vec<McpContentBlock>,
    /// Structured JSON payload, including recovery details for supported tool errors
    /// (such as `no_frame`, indeterminate operations, and [`McpToolError::StatePrecondition`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<JsonValue>,
    /// `true` when the tool call failed validation, authorization, or execution.
    pub is_error: bool,
}

impl CallToolResult {
    /// Construct a successful `CallToolResult` with matching `structuredContent` and JSON `text` block.
    pub fn success(structured: JsonValue) -> Self {
        let text = serde_json::to_string(&structured).unwrap_or_else(|_| "{}".into());
        Self {
            content: vec![McpContentBlock::Text { text }],
            structured_content: Some(structured),
            is_error: false,
        }
    }

    /// Construct a successful `CallToolResult` carrying both `structuredContent` metadata and a native `image/png` block.
    pub fn success_with_png(structured: JsonValue, png_base64: String) -> Self {
        let text = serde_json::to_string(&structured).unwrap_or_else(|_| "{}".into());
        Self {
            content: vec![
                McpContentBlock::Text { text },
                McpContentBlock::Image {
                    data: png_base64,
                    mime_type: "image/png".into(),
                },
            ],
            structured_content: Some(structured),
            is_error: false,
        }
    }

    /// Construct an error `CallToolResult` (`isError: true`) formatted according to [`McpToolError`].
    pub fn error(tool_name: &str, err: &McpToolError) -> Self {
        Self {
            content: vec![McpContentBlock::Text {
                text: err.format_wire_text(tool_name),
            }],
            structured_content: match err {
                McpToolError::NoFrame => Some(serde_json::json!({"status": "no_frame"})),
                McpToolError::GameOperationIndeterminate(id) => {
                    Some(serde_json::json!({"dispatchState": "indeterminate", "operationId": id}))
                }
                McpToolError::StatePrecondition(details) => {
                    Some(serde_json::json!({"error": details}))
                }
                _ => None,
            },
            is_error: true,
        }
    }
}
