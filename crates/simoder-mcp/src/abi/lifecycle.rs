//! Native module lifecycle state machine and ownership/generation guards (split from the ABI monolith).

use super::*;

impl NativeMcpLifecycle {
    /// Create a fresh [`NativeMcpLifecycle`] tracker.
    pub const fn new() -> Self {
        Self {
            generations: Mutex::new(Vec::new()),
        }
    }

    /// Safe implementation of `SimoderModule_QueryV2`.
    pub fn query_v2(&self, host_version: u32, out: &mut SdModuleDescriptorV2) -> SdResult {
        if host_version != SD_U2A_HOST_VERSION
            || out.header.size != SD_MODULE_DESCRIPTOR_V2_SIZE
            || out.header.version != SD_U2A_HOST_VERSION
        {
            return SdResult::Version;
        }
        let Ok(bytes) = hex::decode(SD_CONTRACT_SHA256_HEX) else {
            return SdResult::Invalid;
        };
        let Ok(digest) = <[u8; 32]>::try_from(bytes.as_slice()) else {
            return SdResult::Invalid;
        };
        out.host_version = SD_U2A_HOST_VERSION;
        out.base_contract_version = SD_BASE_CONTRACT_VERSION;
        out.reserved0 = 0;
        out.reserved1 = 0;
        out.contract_sha256 = digest;
        SdResult::Ok
    }

    /// Safe implementation of `SimoderModule_PrepareV2`.
    pub fn prepare_v2(&self, host: &SdHostApiV2) -> SdResult {
        if host.header.version != SD_U2A_HOST_VERSION
            || host.header.size != size_of::<SdHostApiV2>() as u32
            || host.owner.generation == 0
        {
            return SdResult::Invalid;
        }
        let mut gens = self.generations.lock();
        if gens.len() >= MAX_MODULE_GENERATIONS {
            return SdResult::RestartRequired;
        }
        // Reject duplicate active or non-drained owner.
        if gens
            .iter()
            .any(|g| g.owner == host.owner || g.state != ModuleScopeState::Drained)
        {
            return SdResult::Conflict;
        }
        gens.push(GenerationSlot {
            owner: host.owner,
            state: ModuleScopeState::Prepared,
            in_flight_calls: 0,
        });
        SdResult::Ok
    }

    /// Safe implementation of `SimoderModule_AdmitV2`.
    pub fn admit_v2(&self, owner: SdHandle) -> SdResult {
        let mut gens = self.generations.lock();
        if gens
            .iter()
            .any(|g| g.owner != owner && g.state == ModuleScopeState::Active)
        {
            return SdResult::Conflict;
        }
        let Some(slot) = gens.iter_mut().find(|g| g.owner == owner) else {
            return SdResult::Stale;
        };
        if slot.state != ModuleScopeState::Prepared {
            return SdResult::Invalid;
        }
        slot.state = ModuleScopeState::Active;
        SdResult::Ok
    }

    /// Safe implementation of `SimoderModule_QuiesceV2` (idempotent, nonblocking, immediately closes MCP admission).
    pub fn quiesce_v2(&self, owner: SdHandle) -> SdResult {
        self.quiesce_then(owner, || {})
    }

    /// Close admission for the specified live generation before running teardown.
    pub(super) fn quiesce_then(&self, owner: SdHandle, teardown: impl FnOnce()) -> SdResult {
        {
            let mut gens = self.generations.lock();
            let Some(slot) = gens.iter_mut().find(|g| g.owner == owner) else {
                return SdResult::Stale;
            };
            if slot.state == ModuleScopeState::Drained {
                return SdResult::Ok;
            }
            slot.state = ModuleScopeState::Stopping;
        }
        teardown();
        SdResult::Ok
    }

    /// Safe implementation of `SimoderModule_DrainV2` (returns `SdResult::Busy` while MCP tool calls are in flight).
    pub fn drain_v2(&self, owner: SdHandle) -> SdResult {
        let mut gens = self.generations.lock();
        let Some(slot) = gens.iter_mut().find(|g| g.owner == owner) else {
            return SdResult::Stale;
        };
        if slot.in_flight_calls > 0 {
            return SdResult::Busy;
        }
        slot.state = ModuleScopeState::Drained;
        SdResult::Ok
    }

    /// Return the currently active owner handle, if an admitted generation is running.
    pub fn active_owner(&self) -> Option<SdHandle> {
        let gens = self.generations.lock();
        gens.iter()
            .find(|g| g.state == ModuleScopeState::Active)
            .map(|g| g.owner)
    }

    /// Return the [`ModuleScopeState`] for `owner`.
    pub fn state_of(&self, owner: SdHandle) -> Option<ModuleScopeState> {
        let gens = self.generations.lock();
        gens.iter().find(|g| g.owner == owner).map(|g| g.state)
    }

    /// Check exact owner admission without waiting on the lifecycle lock.
    pub(crate) fn owner_is_active_now(&self, owner: SdHandle) -> bool {
        self.generations.try_lock().is_some_and(|generations| {
            generations
                .iter()
                .any(|slot| slot.owner == owner && slot.state == ModuleScopeState::Active)
        })
    }

    /// Try to acquire an in-flight call lease on the currently active generation (`RAII` guard).
    pub fn try_enter_call(&self) -> Result<SdHandle, SdResult> {
        let mut gens = self.generations.lock();
        let Some(slot) = gens
            .iter_mut()
            .find(|g| g.state == ModuleScopeState::Active)
        else {
            return Err(SdResult::NotReady);
        };
        slot.in_flight_calls = slot.in_flight_calls.saturating_add(1);
        Ok(slot.owner)
    }

    /// Release an in-flight call lease on `owner`.
    pub fn leave_call(&self, owner: SdHandle) {
        let mut gens = self.generations.lock();
        if let Some(slot) = gens.iter_mut().find(|g| g.owner == owner) {
            slot.in_flight_calls = slot.in_flight_calls.saturating_sub(1);
        }
    }

    /// Simulate an in-flight call count adjustment for deterministic `DrainV2` `SD_BUSY` testing.
    pub fn set_in_flight_for_test(&self, owner: SdHandle, count: usize) {
        let mut gens = self.generations.lock();
        if let Some(slot) = gens.iter_mut().find(|g| g.owner == owner) {
            slot.in_flight_calls = count;
        }
    }
}
