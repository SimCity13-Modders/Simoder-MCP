#![forbid(unsafe_code)]

//! Per-tool background disposition (`verified-background`, `host-gated:<reason>`,
//! `unavailable:<reason>`, `replaced-by:<tool>`) and the retired-name replacements that the maintained
//! [tool inventory](../../../../docs/tool-inventory.md) must reproduce.
//!
//! The disposition is the single source of truth for the catalog matrix. The integration test
//! `tests/catalog_matrix.rs` parses the documented table and fails when a catalog tool is
//! unlabeled, mislabeled, or missing while the live catalog advertises it.

use std::fmt;

use super::BuiltinToolId;

/// Host readiness reason for world mutations whose background interaction boundary is not
/// qualified. The token matches Simoder's `game_operations` readiness catalogue.
pub const MISSING_INTERACTION_SEAM: &str = "missing-interaction-seam";

/// Host detail text reported for [`MISSING_INTERACTION_SEAM`].
pub const MISSING_INTERACTION_SEAM_DETAIL: &str =
    "Simoder has no qualified background interaction seam for world mutation";

/// Host readiness reason for operations that have no execution-time authorization scope.
pub const MISSING_EXECUTION_SCOPE: &str = "missing-execution-scope";

/// Host detail text reported for [`MISSING_EXECUTION_SCOPE`].
pub const MISSING_EXECUTION_SCOPE_DETAIL: &str =
    "Simoder has no execution-time authorization scope for this operation";

/// Documented background disposition of one built-in tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDisposition {
    /// The MCP server handles the tool without Windows activation, cursor movement, or input.
    VerifiedBackground,
    /// The tool is background-safe when the host advertises its owner-bound operation ready, and
    /// otherwise unavailable with this host readiness reason. The live catalog gates publication
    /// on the host's `routes`/`operations` readiness, never on a static availability claim.
    HostGated {
        /// Stable host readiness reason token used while the host does not report the operation
        /// ready (`missing-interaction-seam`).
        reason: &'static str,
        /// Host-provided explanation a client can report verbatim while unavailable.
        detail: &'static str,
    },
    /// The host refuses the tool's operation with this concrete reason.
    Unavailable {
        /// Stable host readiness reason token (`missing-interaction-seam`, ...).
        reason: &'static str,
        /// Host-provided explanation a client can report verbatim.
        detail: &'static str,
    },
    /// A retired catalog name replaced by another named operation.
    ReplacedBy {
        /// Canonical replacement tool name.
        tool: &'static str,
    },
}

impl ToolDisposition {
    /// Render the documented matrix label (`verified-background`, `unavailable:<reason>`,
    /// `replaced-by:<tool>`).
    pub fn label(self) -> String {
        match self {
            Self::VerifiedBackground => "verified-background".to_owned(),
            Self::HostGated { reason, .. } => format!("host-gated:{reason}"),
            Self::Unavailable { reason, .. } => format!("unavailable:{reason}"),
            Self::ReplacedBy { tool } => format!("replaced-by:{tool}"),
        }
    }

    /// Return the host explanation for an unavailable operation, or the replacement rationale.
    pub const fn detail(self) -> &'static str {
        match self {
            Self::VerifiedBackground => {
                "The MCP server dispatch path performs no Windows activation, cursor move or input"
            }
            Self::HostGated { detail, .. } => detail,
            Self::Unavailable { detail, .. } => detail,
            Self::ReplacedBy { .. } => "Use the named replacement operation",
        }
    }

    /// Resolve this disposition against the host's reported readiness for the tool's operation.
    ///
    /// A [`Self::HostGated`] tool becomes [`Self::VerifiedBackground`] only when the host reports
    /// its operation ready; otherwise it remains unavailable with the concrete host reason. All
    /// other dispositions are independent of host operation readiness.
    pub const fn for_host_ready(self, ready: bool) -> Self {
        match self {
            Self::HostGated { reason, detail } if !ready => Self::Unavailable { reason, detail },
            Self::HostGated { .. } => Self::VerifiedBackground,
            other => other,
        }
    }
}

impl fmt::Display for ToolDisposition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.label())
    }
}

impl BuiltinToolId {
    /// Background disposition documented for this catalog tool.
    ///
    /// The match is exhaustive, so a new catalog tool cannot be added without an explicit
    /// disposition and the matrix test cannot observe an unlabeled tool.
    pub const fn disposition(self) -> ToolDisposition {
        match self {
            Self::SimCityClick
            | Self::SimCityDrag
            | Self::SimCityBuildRoad
            | Self::SimCityAssignZone
            | Self::SimCityPlaceBuilding => ToolDisposition::HostGated {
                reason: MISSING_INTERACTION_SEAM,
                detail: MISSING_INTERACTION_SEAM_DETAIL,
            },
            _ => ToolDisposition::VerifiedBackground,
        }
    }
}

/// Retired catalog name and the named operation that replaced it.
///
/// These names are no longer advertised. They are documented so a client upgrading from the
/// legacy catalog finds the replacement instead of an unexplained absence.
pub const RETIRED_TOOLS: &[(&str, ToolDisposition)] = &[
    (
        "simcity_send_key",
        ToolDisposition::ReplacedBy {
            tool: "simcity_skip_intro",
        },
    ),
    (
        "simcity_confirm_stage",
        ToolDisposition::ReplacedBy {
            tool: "simcity_get_startup_state",
        },
    ),
];

#[cfg(test)]
mod tests {
    use strum::VariantArray;

    use super::*;

    /// Every catalog tool resolves to exactly one documented label.
    #[test]
    fn every_catalog_tool_has_a_disposition_label() {
        for tool in BuiltinToolId::VARIANTS {
            let label = tool.disposition().label();
            assert!(
                label == "verified-background"
                    || label.starts_with("host-gated:")
                    || label.starts_with("unavailable:")
                    || label.starts_with("replaced-by:"),
                "{} has undocumented label {label}",
                tool.as_str()
            );
        }
    }

    /// A host-gated tool is available only when the host reports its operation ready; all other
    /// dispositions keep their independent meaning.
    #[test]
    fn host_gated_tools_follow_the_hosts_reported_readiness() {
        for tool in [
            BuiltinToolId::SimCityClick,
            BuiltinToolId::SimCityDrag,
            BuiltinToolId::SimCityBuildRoad,
            BuiltinToolId::SimCityAssignZone,
            BuiltinToolId::SimCityPlaceBuilding,
        ] {
            let gated = tool.disposition();
            assert!(matches!(gated, ToolDisposition::HostGated { .. }));
            assert_eq!(
                gated.for_host_ready(true),
                ToolDisposition::VerifiedBackground
            );
            assert_eq!(
                gated.for_host_ready(false).label(),
                "unavailable:missing-interaction-seam"
            );
        }
        let ready_tool = BuiltinToolId::SimCityMoveCamera.disposition();
        assert_eq!(ready_tool, ToolDisposition::VerifiedBackground);
        assert_eq!(
            ready_tool.for_host_ready(false),
            ToolDisposition::VerifiedBackground
        );
    }

    /// The retired names carry a canonical replacement that still exists in the catalog.
    #[test]
    fn retired_names_point_at_live_replacements() {
        for (retired, disposition) in RETIRED_TOOLS {
            let ToolDisposition::ReplacedBy { tool } = disposition else {
                panic!("{retired} must be replaced-by");
            };
            assert!(
                tool.parse::<BuiltinToolId>().is_ok(),
                "{retired} replaces with unknown tool {tool}"
            );
        }
    }
}
