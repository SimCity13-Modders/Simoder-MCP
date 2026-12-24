#![forbid(unsafe_code)]

//! Startup stage classification, stage-age tracking, stall detection, and state-precondition choreography.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value as JsonValue, json};

use crate::types::{McpToolError, StartupStage, StatePreconditionCode, StatePreconditionError};

/// Map a native observation payload's `phase` to a [`StartupStage`].
///
/// Returns `None` when the phase is missing or unrecognized so callers never guess.
pub(super) fn map_native_phase_to_stage(obs: &JsonValue) -> Option<StartupStage> {
    let phase = obs.get("phase").and_then(JsonValue::as_str)?;
    match phase {
        "updater" => Some(StartupStage::LauncherPlay),
        "intro" => Some(StartupStage::Intro),
        "welcome" => Some(StartupStage::Welcome),
        "main_menu" => Some(StartupStage::MainMenu),
        "frontend_loading" => Some(StartupStage::FrontendLoading),
        "loading" => Some(classify_loading_phase(obs)),
        "city" => Some(StartupStage::InCity),
        _ => None,
    }
}

/// Distinguish front-end preload from city loading for `phase == "loading"`.
fn classify_loading_phase(obs: &JsonValue) -> StartupStage {
    let preload_done = obs
        .get("launcherPreload")
        .and_then(|p| p.get("preloadDone"))
        .and_then(JsonValue::as_bool);
    if preload_done == Some(false) {
        return StartupStage::FrontendLoading;
    }
    let has_city_signal = has_nonzero_id(obs.get("activeBoxId"))
        || has_nonzero_id(obs.get("cityId"))
        || obs.get("loadingScreenVisible").and_then(JsonValue::as_bool) == Some(true)
        || preload_done == Some(true);
    if has_city_signal {
        StartupStage::CityLoading
    } else {
        StartupStage::FrontendLoading
    }
}

/// Whether a JSON id value is present, non-empty, and not `"0"` / `0`.
fn has_nonzero_id(value: Option<&JsonValue>) -> bool {
    match value {
        Some(JsonValue::String(s)) => !s.is_empty() && s != "0",
        Some(JsonValue::Number(n)) => n.as_u64().is_some_and(|v| v > 0),
        _ => false,
    }
}

/// Current stage plus its age and stall duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StageAge {
    /// Observed startup stage.
    pub stage: StartupStage,
    /// UTC epoch milliseconds when the stage started.
    pub stage_since_ms: u64,
    /// Seconds elapsed in the current stage.
    pub stalled_seconds: u64,
}

/// Tracks the last observed stage and when it started.
#[derive(Debug, Default)]
pub(super) struct StageTracker {
    stage: Option<StartupStage>,
    since: Option<Instant>,
    stage_since_ms: u64,
}

impl StageTracker {
    /// Observe `stage` using the current clock.
    pub(super) fn observe(&mut self, stage: StartupStage) -> StageAge {
        self.observe_at(stage, Instant::now(), now_epoch_ms())
    }

    /// Observe `stage` at an explicit instant and epoch timestamp.
    pub(super) fn observe_at(
        &mut self,
        stage: StartupStage,
        now: Instant,
        now_ms: u64,
    ) -> StageAge {
        if self.stage != Some(stage) {
            self.stage = Some(stage);
            self.since = Some(now);
            self.stage_since_ms = now_ms;
            return StageAge {
                stage,
                stage_since_ms: now_ms,
                stalled_seconds: 0,
            };
        }
        let stalled_seconds = self
            .since
            .map(|since| now.saturating_duration_since(since).as_secs())
            .unwrap_or(0);
        StageAge {
            stage,
            stage_since_ms: self.stage_since_ms,
            stalled_seconds,
        }
    }
}

/// Current UTC epoch milliseconds, or `0` if the clock is before the epoch.
fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Project startup details for tool responses without inventing absent values.
pub(super) fn extract_startup_details(obs: Option<&JsonValue>, age: StageAge) -> JsonValue {
    let mut out = Map::new();
    out.insert("stageSinceMs".into(), json!(age.stage_since_ms));
    out.insert("stalledSeconds".into(), json!(age.stalled_seconds));
    out.insert("loadingFinalizedScope".into(), json!("cityOnly"));
    if let Some(obs) = obs {
        if let Some(preload) = obs.get("launcherPreload").and_then(JsonValue::as_object) {
            let mut projected = Map::new();
            for key in ["preloadDone", "preloadFinished", "completed", "total"] {
                if let Some(v) = preload.get(key) {
                    projected.insert(key.into(), v.clone());
                }
            }
            if let Some(stage) = preload.get("stage").and_then(JsonValue::as_str) {
                projected.insert("stage".into(), json!(stage));
            }
            out.insert("launcherPreload".into(), JsonValue::Object(projected));
        }
        if let Some(network) = obs.get("network").and_then(JsonValue::as_object) {
            let mut projected = Map::new();
            for key in [
                "networkOnline",
                "serverOnline",
                "connected",
                "hasInternetConnection",
                "servicesOnline",
            ] {
                if let Some(v) = network.get(key) {
                    projected.insert(key.into(), v.clone());
                }
            }
            out.insert("network".into(), JsonValue::Object(projected));
        }
    }
    JsonValue::Object(out)
}

/// Tools allowed for the observed stage; empty when the stage is unrecognized.
pub(super) fn allowed_tools_for_stage(observed_stage: Option<StartupStage>) -> Vec<&'static str> {
    let Some(stage) = observed_stage else {
        return Vec::new();
    };
    match stage {
        StartupStage::LauncherPlay => vec![
            "simcity_get_startup_state",
            "simcity_get_native_session",
            "simcity_get_diagnostics",
            "simcity_wait_for_stage",
            "simcity_enter_game",
        ],
        StartupStage::Intro => vec![
            "simcity_get_startup_state",
            "simcity_get_native_session",
            "simcity_get_diagnostics",
            "simcity_wait_for_stage",
            "simcity_skip_intro",
        ],
        StartupStage::FrontendLoading | StartupStage::GameStarting | StartupStage::CityLoading => {
            vec![
                "simcity_get_startup_state",
                "simcity_get_native_session",
                "simcity_get_diagnostics",
                "simcity_wait_for_stage",
            ]
        }
        StartupStage::MainMenu | StartupStage::SaveSelection => vec![
            "simcity_get_startup_state",
            "simcity_get_native_session",
            "simcity_get_diagnostics",
            "simcity_wait_for_stage",
            "simcity_get_regions",
            "simcity_get_region_templates",
            "simcity_get_region_details",
            "simcity_create_sandbox_region",
            "simcity_claim_city",
            "simcity_load_city",
            "simcity_start_session",
            "simcity_inspect_ui_tree",
            "simcity_query_ui_dom",
            "simoder_get_ui_state",
        ],
        StartupStage::InCity => vec![
            "simcity_get_startup_state",
            "simcity_get_native_session",
            "simcity_get_diagnostics",
            "simcity_wait_for_stage",
            "simcity_get_regions",
            "simcity_get_region_details",
            "simcity_get_world_units",
            "simcity_get_world_unit",
            "simcity_get_build_tools",
            "simcity_capture_window",
            "simcity_move_camera",
            "simcity_select_tool",
            "simcity_save_city",
            "simcity_return_to_menu",
            "simcity_close_game",
            "simcity_inspect_ui_tree",
            "simcity_query_ui_dom",
            "simoder_get_ui_state",
        ],
        StartupStage::Welcome
        | StartupStage::HumanActionRequired
        | StartupStage::AwaitingUac
        | StartupStage::EaAdministratorNotice
        | StartupStage::SuspectedInfiniteLoading
        | StartupStage::Failed => vec![
            "simcity_get_startup_state",
            "simcity_get_native_session",
            "simcity_get_diagnostics",
        ],
        StartupStage::Idle | StartupStage::EaStarting => vec![
            "simcity_get_startup_state",
            "simcity_get_diagnostics",
            "simcity_wait_for_stage",
        ],
    }
}

/// Build the precondition error for `simcity_start_session`.
pub(super) fn start_session_precondition(current_stage: Option<StartupStage>) -> McpToolError {
    let (code, next_tool, next_tool_args) = match current_stage {
        Some(StartupStage::LauncherPlay) => (
            StatePreconditionCode::RequiresStage,
            Some("simcity_enter_game"),
            Some(json!({"timeoutSeconds": 120})),
        ),
        Some(StartupStage::Intro) => (
            StatePreconditionCode::RequiresStage,
            Some("simcity_skip_intro"),
            Some(json!({})),
        ),
        Some(
            StartupStage::Welcome
            | StartupStage::HumanActionRequired
            | StartupStage::AwaitingUac
            | StartupStage::EaAdministratorNotice,
        ) => (StatePreconditionCode::RequiresHumanAction, None, None),
        Some(
            StartupStage::GameStarting | StartupStage::FrontendLoading | StartupStage::CityLoading,
        ) => (
            StatePreconditionCode::RequiresStage,
            Some("simcity_wait_for_stage"),
            Some(json!({"stage": "mainMenu", "timeoutSeconds": 120})),
        ),
        Some(StartupStage::InCity) => (
            StatePreconditionCode::RequiresStage,
            Some("simcity_return_to_menu"),
            Some(json!({"timeoutSeconds": 90})),
        ),
        Some(StartupStage::SuspectedInfiniteLoading) => (
            StatePreconditionCode::Stalled,
            Some("simcity_get_diagnostics"),
            Some(json!({})),
        ),
        Some(StartupStage::MainMenu) => (
            StatePreconditionCode::RequiresHumanAction,
            Some("simcity_get_diagnostics"),
            Some(json!({})),
        ),
        None | Some(_) => (
            StatePreconditionCode::RequiresStage,
            Some("simcity_get_startup_state"),
            Some(json!({})),
        ),
    };
    McpToolError::state_precondition(StatePreconditionError {
        code,
        message: "Starting a different city requires a confirmed offline main menu; no load was dispatched"
            .to_string(),
        current_stage,
        required_stage: Some(StartupStage::MainMenu),
        next_tool: next_tool.map(str::to_string),
        next_tool_args,
        then_retry: Some("simcity_start_session".to_string()),
        stalled_seconds: None,
    })
}

/// Early-out precondition for `simcity_wait_for_stage`; `None` means keep polling.
pub(super) fn wait_for_stage_early_outcome(
    current_stage: Option<StartupStage>,
    target_stage: StartupStage,
    stalled_seconds: u64,
    stall_threshold_seconds: u64,
) -> Option<McpToolError> {
    if current_stage == Some(target_stage) {
        return None;
    }
    let build = |code: StatePreconditionCode,
                 message: String,
                 current: Option<StartupStage>,
                 next_tool: &str,
                 next_tool_args: JsonValue,
                 stalled: Option<u64>| {
        Some(McpToolError::state_precondition(StatePreconditionError {
            code,
            message,
            current_stage: current,
            required_stage: Some(target_stage),
            next_tool: Some(next_tool.to_string()),
            next_tool_args: Some(next_tool_args),
            then_retry: Some("simcity_wait_for_stage".to_string()),
            stalled_seconds: stalled,
        }))
    };
    match current_stage {
        Some(StartupStage::LauncherPlay)
            if matches!(
                target_stage,
                StartupStage::MainMenu
                    | StartupStage::SaveSelection
                    | StartupStage::FrontendLoading
                    | StartupStage::CityLoading
                    | StartupStage::InCity
            ) =>
        {
            build(
                StatePreconditionCode::RequiresStage,
                "launcherPlay requires entering the game first before waiting for the target stage"
                    .to_string(),
                current_stage,
                "simcity_enter_game",
                json!({"timeoutSeconds": 120}),
                None,
            )
        }
        Some(StartupStage::Intro)
            if matches!(
                target_stage,
                StartupStage::MainMenu
                    | StartupStage::SaveSelection
                    | StartupStage::CityLoading
                    | StartupStage::InCity
            ) =>
        {
            build(
                StatePreconditionCode::RequiresStage,
                "intro is playing; skip the intro before waiting for the target stage".to_string(),
                current_stage,
                "simcity_skip_intro",
                json!({}),
                None,
            )
        }
        Some(
            StartupStage::Welcome
            | StartupStage::HumanActionRequired
            | StartupStage::AwaitingUac
            | StartupStage::EaAdministratorNotice
            | StartupStage::Failed,
        ) => build(
            StatePreconditionCode::RequiresHumanAction,
            "manual human action is required before the target stage can be reached".to_string(),
            current_stage,
            "simcity_get_diagnostics",
            json!({}),
            None,
        ),
        Some(stage @ StartupStage::SuspectedInfiniteLoading) => build(
            StatePreconditionCode::Stalled,
            format!(
                "suspectedInfiniteLoading: stage {stage:?} has been stalled for {stalled_seconds}s"
            ),
            Some(StartupStage::SuspectedInfiniteLoading),
            "simcity_get_diagnostics",
            json!({}),
            Some(stalled_seconds),
        ),
        Some(
            stage @ (StartupStage::FrontendLoading
            | StartupStage::CityLoading
            | StartupStage::GameStarting),
        ) if stall_threshold_seconds > 0 && stalled_seconds >= stall_threshold_seconds => build(
            StatePreconditionCode::Stalled,
            format!(
                "suspectedInfiniteLoading: stage {stage:?} has been stalled for {stalled_seconds}s"
            ),
            Some(StartupStage::SuspectedInfiniteLoading),
            "simcity_get_diagnostics",
            json!({}),
            Some(stalled_seconds),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn maps_frontend_vs_city_loading() {
        let frontend = json!({"phase": "loading", "launcherPreload": {"preloadDone": false}});
        assert_eq!(
            map_native_phase_to_stage(&frontend),
            Some(StartupStage::FrontendLoading)
        );
        let city = json!({"phase": "loading", "cityId": "42"});
        assert_eq!(
            map_native_phase_to_stage(&city),
            Some(StartupStage::CityLoading)
        );
        let bare = json!({"phase": "loading"});
        assert_eq!(
            map_native_phase_to_stage(&bare),
            Some(StartupStage::FrontendLoading)
        );
    }

    #[test]
    fn tracker_resets_and_accumulates_stall() {
        let mut tracker = StageTracker::default();
        let t0 = Instant::now();
        let first = tracker.observe_at(StartupStage::CityLoading, t0, 1_000);
        assert_eq!(first.stalled_seconds, 0);
        assert_eq!(first.stage_since_ms, 1_000);
        let later = tracker.observe_at(
            StartupStage::CityLoading,
            t0 + Duration::from_secs(5),
            6_000,
        );
        assert_eq!(later.stalled_seconds, 5);
        assert_eq!(later.stage_since_ms, 1_000);
        let changed = tracker.observe_at(StartupStage::InCity, t0 + Duration::from_secs(9), 10_000);
        assert_eq!(changed.stalled_seconds, 0);
        assert_eq!(changed.stage_since_ms, 10_000);
    }

    #[test]
    fn unknown_stage_allows_no_tools() {
        assert!(allowed_tools_for_stage(None).is_empty());
    }
}
