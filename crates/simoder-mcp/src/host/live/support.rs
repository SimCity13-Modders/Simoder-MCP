//! Shared operation dispatch, contract-refusal and owning-thread lock helpers for `LiveHostBackend`.

use super::*;

impl LiveHostBackend {
    /// Concrete reason the host cannot accept owner-bound work, or `None` when the contract matches.
    ///
    /// A host that never answers `capabilities`, advertises no `contractVersion`, or advertises an
    /// older one keeps every observation tool but reports all owner-bound tools as unavailable with
    /// this reason instead of dispatching into an unnegotiated surface.
    pub(in crate::host) fn contract_refusal(&self) -> Option<String> {
        if self.authorized_operations.is_none() {
            return Some(
                "This Simoder host lacks owner-bound game operations (semantic table v7)".into(),
            );
        }
        match self.host_contract.get_or_init(|| {
            eval_router_op(
                self.game_operations.as_ref(),
                json!({"op":"capabilities"}),
                ROUTER_TIMEOUT_MS,
            )
            .ok()
            .and_then(|caps| caps.get("contractVersion").and_then(JsonValue::as_u64))
        }) {
            Some(version) if *version >= CLIENT_CONTRACT_VERSION => None,
            Some(version) => Some(format!(
                "This Simoder host negotiates game-operation contract v{version}, but this MCP client requires v{CLIENT_CONTRACT_VERSION}; owner-bound operations stay unavailable until the host is updated"
            )),
            None => Some(
                "The Simoder host did not advertise a negotiated game-operation contract; owner-bound operations are unavailable".into(),
            ),
        }
    }

    /// Acquire the single owning-thread operation slot within [`SESSION_LOCK_TIMEOUT`].
    ///
    /// Every live game read runs on the game's owning thread, so at most one runs at a time. A
    /// blocking acquire would hold this request's HTTP connection until the other operation finishes
    /// — or forever when the game thread is busy. Refusing after a bounded wait keeps the transport
    /// responsive and returns a structured, retryable refusal instead.
    pub(in crate::host) fn lock_session(
        &self,
    ) -> Result<parking_lot::MutexGuard<'_, ()>, McpToolError> {
        self.lock_session_for(SESSION_LOCK_TIMEOUT)
    }

    /// Wait at most the smaller of this call's budget and the session lock limit.
    pub(in crate::host) fn lock_session_for(
        &self,
        remaining: Duration,
    ) -> Result<parking_lot::MutexGuard<'_, ()>, McpToolError> {
        self.session_mutex
            .try_lock_for(remaining.min(SESSION_LOCK_TIMEOUT))
            .ok_or_else(|| {
                McpToolError::public(
                    "The game's owning thread is busy with another MCP operation (owning_thread_busy); inspect state and retry",
                )
            })
    }

    /// Submit one named operation to the game host while holding the existing session lock.
    pub(in crate::host) fn game_operation(
        &self,
        request: JsonValue,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        eval_router_op(self.game_operations.as_ref(), request, ROUTER_TIMEOUT_MS)
            .map(|result| json!({"result": result}))
    }

    /// Submit one named operation and return the host's unwrapped `result` directly.
    pub(in crate::host) fn game_operation_result(
        &self,
        request: JsonValue,
    ) -> Result<JsonValue, McpToolError> {
        let _guard = self.lock_session()?;
        eval_router_op(self.game_operations.as_ref(), request, ROUTER_TIMEOUT_MS)
    }

    /// Submit one owner-bound operation through the negotiated semantic table and unwrap its reply.
    pub(in crate::host) fn authorized_game_operation_result(
        &self,
        permit: &ExecutionPermit<'_>,
        mut packet: JsonValue,
    ) -> Result<JsonValue, McpToolError> {
        if let Some(reason) = self.contract_refusal() {
            return Err(McpToolError::public(reason));
        }
        let callback = self.authorized_operations.as_ref().ok_or_else(|| {
            McpToolError::public(
                "This Simoder host lacks owner-bound game operations (semantic table v7)",
            )
        })?;
        if let Some(object) = packet.as_object_mut() {
            object.retain(|_, value| !value.is_null());
        }
        let raw = callback(permit, &packet.to_string(), ROUTER_TIMEOUT_MS)?;
        parse_operation_reply(&raw)
    }

    pub(in crate::host) fn simoder_dir(&self) -> Option<PathBuf> {
        self.game_root.as_ref().map(|root| root.join("simoder"))
    }
}
