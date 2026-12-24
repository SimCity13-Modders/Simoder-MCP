#![forbid(unsafe_code)]

//! Effective built-in grant set for the native MCP module's loopback bootstrap session.
//!
//! Six of the seven built-in [`McpGrant`]s are granted unconditionally because they only read
//! state or drive diagnostics. `session.mutate` is different: it authorizes in-process game
//! mutations, so the bootstrap grants it only when the shared `simoder/config.toon` arms the
//! strict `automation` scope:
//!
//! ```toon
//! automation:
//!   sandbox: true
//!   regionId: 6
//!   cityId: 34
//!   cityUid: 1026
//! ```
//!
//! or the sandbox-class form (`sandbox: true`, `sandboxClass: true`, no identifiers). The schema,
//! field aliases and validation rules are identical to the host's `AutomationConfig` in
//! `simoder-formats`: `automation` is the single source of truth for both the host's in-process
//! city scope and this module's `session.mutate` grant. The host's public
//! `AutomationConfig::is_armed` predicate is the contract this module mirrors; an armed scope
//! grants the grant, while a missing table, `sandbox: false` (even with staged identifiers), a
//! partial/invalid scope, or an unreadable/malformed document denies it.
//!
//! The retired `mcp.allowGameActions` table and the `SIMODER_MCP_ALLOW_GAME_ACTIONS` environment
//! override are no longer read: the `mcp` root table is a non-functional unknown key for the host
//! (reported once by the loader as ignored), and a legacy `mcp` table alone never grants. The
//! module ignores sibling root tables of the shared document and only parses `automation`; inside
//! `automation` unknown fields, wrong value types, zero identifiers and duplicate keys fail the
//! declaration. A present but unusable declaration grants nothing and does not fall back.
//!
//! The effective decision and its source are recorded once in the host console at MCP admission
//! through [`log_startup`].

use std::fs::File;
use std::io::Read as _;
use std::num::NonZeroU32;
use std::path::Path;

use serde::Deserialize;
use strum::VariantArray;

use crate::auth::McpGrant;
use crate::config::{CONFIG_TOON_RELATIVE_PATH, MAX_CONFIG_TOON_FILE_BYTES};
use crate::host::HostLogFn;

/// UTF-8 byte order mark stripped before strict TOON decoding, matching the host codec.
const UTF8_BOM: &str = "\u{FEFF}";

/// Log source name used for the startup grant line in the host console.
const LOG_SOURCE: &str = "simoder-mcp";

/// Maximum characters of a diagnostic reason preserved in the startup log line.
const MAX_LOG_DETAIL_CHARS: usize = 160;

/// Default `automation.promptTimeoutSeconds` (kept in parity with the host's strict schema).
const DEFAULT_PROMPT_TIMEOUT_SECONDS: u16 = 120;
/// Accepted `automation.promptTimeoutSeconds` bounds.
const MIN_PROMPT_TIMEOUT_SECONDS: u16 = 10;
const MAX_PROMPT_TIMEOUT_SECONDS: u16 = 600;

/// Origin of the effective `session.mutate` decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantSource {
    /// No armed `automation` scope declared mutations; mutations stay denied.
    Default,
    /// The armed `automation` scope in `simoder/config.toon` declared the decision.
    Automation,
    /// `simoder/config.toon` or its `automation` table could not be trusted, so mutations stay
    /// denied.
    InvalidConfig,
}

impl GrantSource {
    /// Return the lowercase source name reported in the startup log line.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Automation => "automation",
            Self::InvalidConfig => "config-invalid",
        }
    }

    /// Whether the source is a declaration that failed and must not grant anything.
    const fn is_invalid(self) -> bool {
        matches!(self, Self::InvalidConfig)
    }
}

/// Effective `session.mutate` decision together with the declaration that produced it.
#[derive(Debug)]
pub(crate) struct GrantResolution {
    /// Whether the bootstrap session receives `session.mutate`.
    game_actions: bool,
    /// Source of [`Self::game_actions`].
    source: GrantSource,
    /// Why the decision is `false` or unconfigured, when that is worth reporting.
    detail: Option<String>,
}

impl GrantResolution {
    /// Build a resolution from its parts.
    const fn new(game_actions: bool, source: GrantSource, detail: Option<String>) -> Self {
        Self {
            game_actions,
            source,
            detail,
        }
    }

    /// Built-in grant identifiers for the local bootstrap session.
    ///
    /// [`McpGrant::SessionMutate`] is present only when the resolution enabled game actions; every
    /// other built-in grant is always present.
    pub(crate) fn grant_ids(&self) -> Vec<String> {
        McpGrant::VARIANTS
            .iter()
            .filter(|grant| self.game_actions || **grant != McpGrant::SessionMutate)
            .map(|grant| grant.as_str().to_owned())
            .collect()
    }

    /// Render the one-line startup report as `(host log level, message)`.
    ///
    /// The message has the shape `simoder-mcp grants: game-actions=configured(automation)
    /// other=always(...)`, with `denied(config-invalid)` when the document or its `automation`
    /// table failed validation and `disabled(default)` when no scope is armed.
    pub(crate) fn startup_log(&self) -> (&'static str, String) {
        let state = match (self.game_actions, self.source) {
            (true, source) => format!("configured({})", source.as_str()),
            (false, GrantSource::Default) => "disabled(default)".to_owned(),
            (false, source) => format!("denied({})", source.as_str()),
        };
        let always = McpGrant::VARIANTS
            .iter()
            .filter(|grant| **grant != McpGrant::SessionMutate)
            .map(|grant| grant.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let mut message =
            format!("simoder-mcp grants: game-actions={state} other=always({always})");
        if let Some(detail) = &self.detail {
            message.push_str(" detail=");
            message.push_str(&bounded(detail, MAX_LOG_DETAIL_CHARS));
        }
        let level = if self.source.is_invalid() {
            "warn"
        } else {
            "info"
        };
        (level, message)
    }
}

/// Resolve the effective `session.mutate` decision for this process.
///
/// Reads `simoder/config.toon` under `game_root`; the armed `automation` scope is the only grant
/// source.
pub(crate) fn resolve(game_root: Option<&Path>) -> GrantResolution {
    resolve_with(game_root)
}

/// Resolve the effective `session.mutate` decision from an explicit game root without touching the
/// process environment, so fail-closed behaviour is unit-testable.
pub(crate) fn resolve_with(game_root: Option<&Path>) -> GrantResolution {
    let Some(root) = game_root else {
        return GrantResolution::new(
            false,
            GrantSource::Default,
            Some("game root unavailable; simoder/config.toon was not consulted".to_owned()),
        );
    };
    match load_automation_grant(root) {
        Ok(Some(true)) => GrantResolution::new(true, GrantSource::Automation, None),
        Ok(_) => GrantResolution::new(false, GrantSource::Default, None),
        Err(error) => {
            GrantResolution::new(false, GrantSource::InvalidConfig, Some(error.to_string()))
        }
    }
}

/// Emit the effective grant decision through the host console log when `log` is available.
pub(crate) fn log_startup(resolution: &GrantResolution, log: Option<&HostLogFn>) {
    let Some(log) = log else {
        return;
    };
    let (level, message) = resolution.startup_log();
    log(level, LOG_SOURCE, &message);
}

/// Load the `automation` grant decision from `simoder/config.toon` under `game_root`.
///
/// Returns `Ok(Some(true))` when the scope is valid and armed, `Ok(Some(false))` when the table is
/// present but `sandbox: false` (valid staged declaration, not armed), `Ok(None)` when the document
/// or table is absent, and an error when the document exists but cannot be trusted or the
/// `automation` table violates the schema/validation. The legacy `mcp` root table is ignored.
pub(crate) fn load_automation_grant(game_root: &Path) -> Result<Option<bool>, GrantsConfigError> {
    let path = game_root.join(CONFIG_TOON_RELATIVE_PATH);
    match read_bounded_config_text(&path)? {
        Some(text) => parse_config_text(&text),
        None => Ok(None),
    }
}

/// Parse the strict `automation` table from a shared `config.toon` document.
///
/// Only the `automation` root table belongs to this crate; every other root table (including the
/// retired `mcp` table) belongs to the host's configuration schema or history and is ignored here.
/// Inside `automation`, unknown keys are rejected and validation matches the host's
/// `AutomationConfig::is_armed` contract.
fn parse_config_text(text: &str) -> Result<Option<bool>, GrantsConfigError> {
    let clean = text.strip_prefix(UTF8_BOM).unwrap_or(text);
    let document: ConfigDocument =
        serde_toon::from_str_with_options(clean, serde_toon::DecodeOptions::strict())?;
    let Some(table) = document.automation else {
        return Ok(None);
    };
    table.is_armed().map(Some)
}

/// Read `config.toon` as UTF-8 within [`MAX_CONFIG_TOON_FILE_BYTES`].
///
/// Returns `Ok(None)` for an absent document, and an error for anything that cannot be read in
/// full inside the ceiling, so an oversized or unreadable document denies instead of truncating.
fn read_bounded_config_text(path: &Path) -> Result<Option<String>, GrantsConfigError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(GrantsConfigError::Read(error)),
    };
    if file.metadata()?.len() > MAX_CONFIG_TOON_FILE_BYTES as u64 {
        return Err(GrantsConfigError::Oversized);
    }
    let mut raw = Vec::new();
    file.take(MAX_CONFIG_TOON_FILE_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    if raw.len() > MAX_CONFIG_TOON_FILE_BYTES {
        return Err(GrantsConfigError::Oversized);
    }
    String::from_utf8(raw)
        .map(Some)
        .map_err(|_| GrantsConfigError::NotUtf8)
}

/// Truncate a diagnostic string to `max_chars` characters without splitting a UTF-8 sequence.
fn bounded(text: &str, max_chars: usize) -> String {
    let mut truncated = text.chars().take(max_chars).collect::<String>();
    if truncated.chars().count() < text.chars().count() {
        truncated.push('…');
    }
    truncated
}

/// Strict document wrapper for the shared `config.toon` root, declaring only this crate's table.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ConfigDocument {
    /// The single grant source; absent means "not configured".
    #[serde(rename = "automation")]
    automation: Option<AutomationTable>,
}

/// Strict `automation` root table of `simoder/config.toon`, mirroring the host's
/// `AutomationConfig` schema and aliases — including the consent-prompt keys, which do not
/// change the `session.mutate` decision but must pass the same strict schema before the host
/// accepts the document.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct AutomationTable {
    /// Whether the MCP module may use the in-process automation scope.
    sandbox: bool,
    /// Whether an armed scope with no identifiers admits any game-side Sandbox city.
    #[serde(alias = "sandbox_class")]
    sandbox_class: bool,
    /// Region that contains the single authorized city.
    #[serde(alias = "region_id")]
    region_id: Option<NonZeroU32>,
    /// Box/city identifier of the single authorized city.
    #[serde(alias = "city_id")]
    city_id: Option<NonZeroU32>,
    /// Persisted city UID of the single authorized city.
    #[serde(alias = "city_uid")]
    city_uid: Option<NonZeroU32>,
    /// Host-side consent prompt switch; validated for schema parity only, never read for the
    /// grant (`allowPromptOutsideScope: false` does not withhold `session.mutate`).
    #[serde(
        alias = "allow_prompt_outside_scope",
        alias = "promptOutsideScope",
        alias = "prompt_outside_scope"
    )]
    allow_prompt_outside_scope: bool,
    /// Host-side consent prompt timeout; validated for schema parity only (`10..=600`, default
    /// `120`).
    #[serde(alias = "prompt_timeout_seconds")]
    prompt_timeout_seconds: u16,
}

impl Default for AutomationTable {
    fn default() -> Self {
        Self {
            sandbox: false,
            sandbox_class: false,
            region_id: None,
            city_id: None,
            city_uid: None,
            allow_prompt_outside_scope: true,
            prompt_timeout_seconds: DEFAULT_PROMPT_TIMEOUT_SECONDS,
        }
    }
}

impl AutomationTable {
    /// Mirror of the host's `AutomationConfig::is_armed`: `sandbox: true` plus either all three
    /// exact-city identifiers or `sandboxClass: true` with no identifiers. `sandbox: false` (even
    /// with staged identifiers) is valid but not armed; partial identifiers and `sandboxClass`
    /// without `sandbox` are invalid.
    fn is_armed(&self) -> Result<bool, GrantsConfigError> {
        if !(MIN_PROMPT_TIMEOUT_SECONDS..=MAX_PROMPT_TIMEOUT_SECONDS)
            .contains(&self.prompt_timeout_seconds)
        {
            return Err(GrantsConfigError::Automation(format!(
                "automation.promptTimeoutSeconds must be between {MIN_PROMPT_TIMEOUT_SECONDS} and {MAX_PROMPT_TIMEOUT_SECONDS} seconds (found {})",
                self.prompt_timeout_seconds
            )));
        }
        if self.sandbox_class && !self.sandbox {
            return Err(GrantsConfigError::Automation(
                "automation.sandboxClass requires automation.sandbox: true".to_owned(),
            ));
        }
        if !self.sandbox {
            return Ok(false);
        }
        let identifiers = [
            self.region_id.is_some(),
            self.city_id.is_some(),
            self.city_uid.is_some(),
        ];
        match identifiers.iter().filter(|present| **present).count() {
            3 => Ok(true),
            0 if self.sandbox_class => Ok(true),
            0 => Err(GrantsConfigError::Automation(
                "automation.sandbox requires automation.regionId, automation.cityId and automation.cityUid, or automation.sandboxClass: true".to_owned(),
            )),
            _ => Err(GrantsConfigError::Automation(
                "automation.sandbox requires all three of automation.regionId, automation.cityId and automation.cityUid when any identifier is set".to_owned(),
            )),
        }
    }
}

/// Reason `simoder/config.toon` could not provide a usable `automation` declaration.
#[derive(Debug, thiserror::Error)]
pub(crate) enum GrantsConfigError {
    /// The document exceeds [`MAX_CONFIG_TOON_FILE_BYTES`].
    #[error("config.toon exceeds the 1 MiB size limit")]
    Oversized,
    /// The document is not valid UTF-8.
    #[error("config.toon is not valid UTF-8")]
    NotUtf8,
    /// The document could not be opened or read.
    #[error("config.toon could not be read: {0}")]
    Read(#[from] std::io::Error),
    /// The document is not strict TOON, or its `automation` table violates the schema.
    #[error("config.toon is not valid TOON: {0}")]
    Toon(#[from] serde_toon::Error),
    /// The `automation` table violates the host's scope validation.
    #[error("{0}")]
    Automation(String),
}

#[cfg(test)]
mod tests;
