//! Construction and configuration builders for `LiveHostBackend`.

use super::*;

impl LiveHostBackend {
    /// Construct a [`LiveHostBackend`] bound to `game_pid` and optional `<game_root>` without game-operation callbacks.
    pub fn new(game_pid: u32, game_root: Option<PathBuf>) -> Self {
        Self::with_game_operations(game_pid, game_root, None)
    }

    /// Construct a [`LiveHostBackend`] bound to `game_pid`, optional `<game_root>`, and semantic v6 `game_operations`.
    pub fn with_game_operations(
        game_pid: u32,
        game_root: Option<PathBuf>,
        game_operations: Option<GameOperationFn>,
    ) -> Self {
        Self {
            game_pid,
            game_root,
            game_operations,
            authorized_operations: None,
            host_contract: std::sync::OnceLock::new(),
            host_log: None,
            external_tools: None,
            mod_control: None,
            runtime_snapshot: None,
            debug_tool_overlay: None,
            fallback: StandardHostBackend::new(game_pid),
            session_mutex: Mutex::new(()),
            stage_tracker: Mutex::new(crate::host::startup_state::StageTracker::default()),
            stall_threshold_secs: crate::config::DEFAULT_LOADING_STALL_THRESHOLD_SECS,
        }
    }

    /// Override the stall threshold (seconds) used by `simcity_wait_for_stage` before it
    /// reports `SuspectedInfiniteLoading`.
    ///
    /// Intended for integration tests that need a short deterministic threshold without
    /// long sleeps; production callers keep [`crate::config::DEFAULT_LOADING_STALL_THRESHOLD_SECS`].
    pub fn with_stall_threshold_secs(mut self, secs: u64) -> Self {
        self.stall_threshold_secs = secs;
        self
    }

    /// Install the negotiated owner-bound Simoder operation callback.
    pub fn with_authorized_game_operations(
        mut self,
        operations: Option<crate::host::AuthorizedGameOperationFn>,
    ) -> Self {
        self.authorized_operations = operations;
        self
    }

    /// Attach the negotiated loader lifecycle callback.
    pub(crate) fn with_mod_control(mut self, control: Option<ModControlFn>) -> Self {
        self.mod_control = control;
        self
    }

    /// Attach the negotiated loader snapshot callback.
    pub(crate) fn with_runtime_snapshot(mut self, snapshot: Option<RuntimeSnapshotFn>) -> Self {
        self.runtime_snapshot = snapshot;
        self
    }

    /// Attach the negotiated v5 debug-tool overlay installation callback.
    pub(crate) fn with_debug_tool_overlay(mut self, overlay: Option<DebugToolOverlayFn>) -> Self {
        self.debug_tool_overlay = overlay;
        self
    }

    /// Attach an optional [`HostLogFn`] forwarding MCP events into `Simoder`'s console pipeline.
    pub fn with_host_log(mut self, host_log: Option<HostLogFn>) -> Self {
        self.host_log = host_log;
        self
    }

    /// Attach an optional [`HostExternalToolsBridge`] for `Simoder` host-registered mod tools.
    pub fn with_external_tools(mut self, external_tools: Option<HostExternalToolsBridge>) -> Self {
        self.external_tools = external_tools;
        self
    }
}
