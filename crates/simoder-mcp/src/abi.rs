//! Native Module Host Boundary (`ABI v2`) for `simoder_mcp.dll` (`Simoder-SDK/Native/native.h`)
//! and the host semantic table (`Simoder-SDK/Native/semantic_host.h`).
//!
//! Exports the five undecorated C ABI v2 lifecycle functions required by `Simoder`:
//! - [`SimoderModule_QueryV2`]
//! - [`SimoderModule_PrepareV2`]
//! - [`SimoderModule_AdmitV2`]
//! - [`SimoderModule_QuiesceV2`]
//! - [`SimoderModule_DrainV2`]
//!
//! Enforces single-owner game-bound lifetime:
//! `PrepareV2` stages the generation without opening a listener; `AdmitV2` activates MCP only after
//! native trust and base readiness; `QuiesceV2` immediately closes MCP admission on mod disable or
//! game shutdown; `DrainV2` returns [`SdResult::Busy`] while any tool call is in flight.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
#[cfg(not(test))]
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
#[cfg(not(test))]
use sha2::{Digest, Sha256};
use strum::{FromRepr, IntoStaticStr, VariantArray};

#[cfg(not(test))]
use crate::auth::McpAuthManager;
#[cfg(not(test))]
use crate::config::{
    DEFAULT_LOOPBACK_SESSION_ID, DEFAULT_MCP_HTTP_BIND, ENV_MCP_HTTP_BIND, ENV_MCP_HTTP_TOKEN,
    MCP_SINGLETON_MUTEX_NAME, MCP_TOKEN_RELATIVE_PATH,
};
use crate::config::{
    MAX_MODULE_GENERATIONS, SD_BASE_CONTRACT_VERSION, SD_CONTRACT_SHA256_HEX,
    SD_MODULE_DESCRIPTOR_V2_SIZE, SD_U2A_HOST_VERSION,
};
#[cfg(not(test))]
use crate::host::LiveHostBackend;
use crate::http_server::McpHttpServerHandle;
#[cfg(not(test))]
use crate::protocol::McpServerEngine;

mod bootstrap;
mod lifecycle;

pub use bootstrap::global_mcp_lifecycle;
use bootstrap::*;

/// Native module ABI v2 result codes (`SdResult` `0..=16` in `Simoder-SDK/Native/{abi_v1.h,native.h}`).
#[repr(u32)]
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    FromRepr,
    IntoStaticStr,
    VariantArray,
)]
pub enum SdResult {
    /// Operation succeeded (`SD_OK = 0`).
    Ok = 0,
    /// Invalid argument, null pointer, or malformed descriptor (`SD_INVALID = 1`).
    Invalid = 1,
    /// Incompatible host/module ABI version or contract SHA-256 (`SD_VERSION = 2`).
    Version = 2,
    /// Handle, generation, or invocation reference is stale (`SD_STALE = 3`).
    Stale = 3,
    /// Permission, trust, or authentication check denied (`SD_DENIED = 4`).
    Denied = 4,
    /// Required provider or base runtime is not ready (`SD_NOT_READY = 5`).
    NotReady = 5,
    /// Resource or callback is still in flight; retain module without forced unload (`SD_BUSY = 6`).
    Busy = 6,
    /// Duplicate active owner or conflicting state revision (`SD_CONFLICT = 7`).
    Conflict = 7,
    /// Uncommitted operation was cancelled (`SD_CANCELLED = 8`).
    Cancelled = 8,
    /// Outcome could not be confirmed before deadline (`SD_INDETERMINATE = 9`).
    Indeterminate = 9,
    /// Retained native image or generation budget exhausted; process restart required (`SD_RESTART_REQUIRED = 10`).
    RestartRequired = 10,
    /// Caller buffer capacity is smaller than `required` (`SD_BUFFER_SMALL = 11`).
    BufferSmall = 11,
    /// Requested optional capability or cached snapshot is unavailable (`SD_CAPABILITY_UNAVAILABLE = 12`).
    CapabilityUnavailable = 12,
    /// City or region context epoch expired (`SD_CONTEXT_EXPIRED = 13`).
    ContextExpired = 13,
    /// Underlying game or runtime operation failed (`SD_OPERATION_FAILED = 14`).
    OperationFailed = 14,
    /// Per-generation task, mailbox, or subscription cap reached (`SD_RESOURCE_LIMIT = 15`).
    ResourceLimit = 15,
    /// Operation exceeded its bounded execution deadline (`SD_DEADLINE = 16`).
    Deadline = 16,
}

/// Host-allocated opaque handle (`SdHandle`: `slot` + `generation`, 8 bytes).
#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct SdHandle {
    /// 32-bit slot index in the host registry.
    pub slot: u32,
    /// 32-bit monotonic generation counter.
    pub generation: u32,
}

/// Structure negotiation header prefix (`SdHeader`: `size` + `version`, 8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SdHeader {
    /// Exact structure byte size.
    pub size: u32,
    /// Structure schema version.
    pub version: u32,
}

/// Root host table passed to `SimoderModule_PrepareV2` (`SdHostApiV2` in `Simoder-SDK/Native/native.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdHostApiV2 {
    /// Negotiation header (`version == 2`, `size == 32` on x86).
    pub header: SdHeader,
    /// Host-issued native module generation handle.
    pub owner: SdHandle,
    /// Opaque pointer to `SdLifecycleApi` (or `0` when absent).
    pub lifecycle_api_ptr: usize,
    /// Opaque pointer to `SdDispatchApi` (or `0` when absent).
    pub dispatch_api_ptr: usize,
    /// Opaque pointer to `SdCredentialApi` (or `0` when absent).
    pub credential_api_ptr: usize,
    /// Opaque pointer to the host semantic table (`SdSemanticHostApiV2` in
    /// `Simoder-SDK/Native/semantic_host.h`, schema version 7 on the current host, or `0` when
    /// absent). The frozen baseline `native.h` types this slot as `const SdSemanticApi *`; the
    /// published table layout is [`SdSemanticHostApiV2`] below.
    pub semantic_api_ptr: usize,
}

impl SdHostApiV2 {
    /// Construct a valid `SdHostApiV2` table for `owner`.
    pub const fn new(owner: SdHandle) -> Self {
        Self {
            header: SdHeader {
                size: size_of::<Self>() as u32,
                version: SD_U2A_HOST_VERSION,
            },
            owner,
            lifecycle_api_ptr: 0,
            dispatch_api_ptr: 0,
            credential_api_ptr: 0,
            semantic_api_ptr: 0,
        }
    }
}

/// Host semantic table published at `SdHostApiV2::semantic_api_ptr`.
///
/// Mirrors `SdSemanticHostApiV2` in `Simoder-SDK/Native/semantic_host.h` and
/// `SdSemanticHostApiV2Raw` in Simoder's `win32_semantic_abi.rs` field-for-field. The layout is
/// `44` bytes on `i686` and `80` bytes on `x86_64`; the layout test at the bottom of this module
/// pins every field offset against the SDK declaration. The MCP mirror wraps the always-populated
/// v4/v5 callbacks (`set_mod_enabled`, `runtime_snapshot`, `install_debug_tool_overlay`) in
/// `Option` to null-check the slots defensively; `Option<extern "C" fn>` has the same pointer
/// representation as the SDK's non-null function pointer, so sizes and offsets do not change.
/// Version gates (`header.version` and `header.size`) are checked before each optional callback
/// is read.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdSemanticHostApiV2 {
    /// Exact struct byte size (`>= 12`/`16` on `i686`, `>= 16`/`24` on `x86_64`).
    pub size: u32,
    /// Schema version (`1`..=`7`).
    pub version: u32,
    /// Owning-thread JS evaluation callback (`(script_fn, arg_json) -> Result<String, String>`).
    pub eval_ui_js: extern "C" fn(
        script_ptr: *const u8,
        script_len: usize,
        arg_ptr: *const u8,
        arg_len: usize,
        out_buf: *mut u8,
        out_cap: usize,
        out_len: *mut usize,
        timeout_ms: u32,
    ) -> u32,
    /// Optional v2 host log forwarding callback (`(level, source, message) -> SdResult`).
    pub log_message: extern "C" fn(
        level: u32,
        source_ptr: *const u8,
        source_len: usize,
        msg_ptr: *const u8,
        msg_len: usize,
    ) -> u32,
    /// Optional v3 host mod-tool listing callback (`(out_buf, out_cap, out_len) -> SdResult`).
    pub list_mod_tools: extern "C" fn(out_buf: *mut u8, out_cap: usize, out_len: *mut usize) -> u32,
    /// Optional v3 host mod-tool invocation callback with explicit caller grants.
    pub invoke_mod_tool: extern "C" fn(
        name_ptr: *const u8,
        name_len: usize,
        args_ptr: *const u8,
        args_len: usize,
        grants_ptr: *const u8,
        grants_len: usize,
        out_buf: *mut u8,
        out_cap: usize,
        out_len: *mut usize,
    ) -> u32,
    /// Optional v4 game-thread mod lifecycle action.
    pub set_mod_enabled:
        Option<extern "C" fn(*const u8, usize, u32, *mut u8, usize, *mut usize) -> u32>,
    /// Optional v4 current loader snapshot callback.
    pub runtime_snapshot: Option<extern "C" fn(*mut u8, usize, *mut usize) -> u32>,
    /// Optional v5 game-thread retail debug-tool overlay installation callback.
    pub install_debug_tool_overlay:
        Option<extern "C" fn(u32, u32, *mut u8, usize, *mut usize) -> u32>,
    /// Optional v6 named game-operation callback. The Simoder host owns the implementation.
    pub game_operation:
        Option<extern "C" fn(*const u8, usize, *mut u8, usize, *mut usize, u32) -> u32>,
    /// Optional v7 operation with an owner-bound, live permit and status handle.
    pub scoped_game_operation: Option<ScopedGameOperationFn>,
}

#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<SdSemanticHostApiV2>() == 44);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<SdSemanticHostApiV2>() == 80);

/// v7 operation callback (`SdSemanticScopedGameOperationFn` in `Native/semantic_host.h`).
/// The borrowed permit remains valid until the callback returns.
pub type ScopedGameOperationFn = extern "C" fn(
    *const GameOperationPermitRaw,
    *const u8,
    usize,
    *mut u8,
    usize,
    *mut usize,
    *mut u64,
    u32,
) -> u32;

/// Native owner and non-secret session scope with a borrowed permission check.
///
/// Mirrors `SdGameOperationPermit` in `Native/semantic_host.h` and `GameOperationPermitRaw` in
/// Simoder's `win32_semantic_abi.rs` field-for-field (`24` bytes on `i686`, `32` on `x86_64`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GameOperationPermitRaw {
    /// Owner issued by the native loader.
    pub owner: SdHandle,
    /// Authenticated session registration, used to scope result lookup.
    pub scope: u64,
    /// Nonblocking check returning `SdResult::Ok` while the capability is still valid.
    pub check: Option<extern "C" fn(usize) -> u32>,
    /// Caller-owned context valid for the duration of the scoped native call.
    pub context: usize,
}

#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<GameOperationPermitRaw>() == 24);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<GameOperationPermitRaw>() == 32);

pub(crate) static HOST_SEMANTIC_API_PTR: AtomicUsize = AtomicUsize::new(0);

/// Module contract identity descriptor populated by `SimoderModule_QueryV2` (`SdModuleDescriptorV2`, 56 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdModuleDescriptorV2 {
    /// Negotiation header (`size == 56`, `version == 2`).
    pub header: SdHeader,
    /// Requested host ABI version (`2`).
    pub host_version: u32,
    /// Required base contract version (`1`).
    pub base_contract_version: u32,
    /// Reserved field (must be `0`).
    pub reserved0: u32,
    /// Reserved field (must be `0`).
    pub reserved1: u32,
    /// 32-byte raw SHA-256 digest matching [`SD_CONTRACT_SHA256_HEX`].
    pub contract_sha256: [u8; 32],
}

impl SdModuleDescriptorV2 {
    /// Construct an empty caller-sized V2 descriptor header ready for `SimoderModule_QueryV2`.
    pub const fn new_for_query() -> Self {
        Self {
            header: SdHeader {
                size: SD_MODULE_DESCRIPTOR_V2_SIZE,
                version: SD_U2A_HOST_VERSION,
            },
            host_version: 0,
            base_contract_version: 0,
            reserved0: 0,
            reserved1: 0,
            contract_sha256: [0; 32],
        }
    }
}

/// Internal lifecycle state of one native MCP module generation (`native-module-boundary.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModuleScopeState {
    /// Staged by `PrepareV2`; MCP listener and tools are not yet callable.
    Prepared,
    /// Admitted by `AdmitV2`; MCP server is active and bound to this single owner generation.
    Active,
    /// Quiesced by `QuiesceV2`; new MCP calls are rejected, waiting for in-flight calls to finish.
    Stopping,
    /// Drained by `DrainV2`; all resources released, generation permanently retired.
    Drained,
}

#[derive(Debug, Clone)]
struct GenerationSlot {
    owner: SdHandle,
    state: ModuleScopeState,
    in_flight_calls: usize,
}

/// Thread-safe lifecycle coordinator backing the native mod `.dll` exports (single-owner contract).
#[derive(Debug, Default)]
pub struct NativeMcpLifecycle {
    generations: Mutex<Vec<GenerationSlot>>,
}

/// Required undecorated C ABI v2 export (`SimoderModule_QueryV2`) negotiating host version 2 and contract SHA-256.
// SAFETY: Required undecorated C ABI v2 export symbol (`Simoder-SDK/Native/native.h`) invoked by `Simoder` after PE export verification.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn SimoderModule_QueryV2(
    host_version: u32,
    descriptor: Option<&mut SdModuleDescriptorV2>,
) -> SdResult {
    let Some(desc) = descriptor else {
        return SdResult::Invalid;
    };
    global_mcp_lifecycle().query_v2(host_version, desc)
}

/// Required undecorated C ABI v2 export (`SimoderModule_PrepareV2`) staging a fresh native module generation.
// SAFETY: Required undecorated C ABI v2 export symbol (`Simoder-SDK/Native/native.h`) invoked by `Simoder` outside loader locks.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn SimoderModule_PrepareV2(host: Option<&SdHostApiV2>) -> SdResult {
    let _lifecycle_guard = GLOBAL_LIFECYCLE_EXPORT_LOCK.lock();
    let Some(host_ref) = host else {
        return SdResult::Invalid;
    };
    let res = global_mcp_lifecycle().prepare_v2(host_ref);
    if res == SdResult::Ok {
        HOST_SEMANTIC_API_PTR.store(host_ref.semantic_api_ptr, Ordering::Release);
    }
    res
}

/// Required undecorated C ABI v2 export (`SimoderModule_AdmitV2`) activating the MCP service after native trust and base readiness.
// SAFETY: Required undecorated C ABI v2 export symbol (`Simoder-SDK/Native/native.h`) invoked by `Simoder` after native trust and base readiness.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn SimoderModule_AdmitV2(owner: SdHandle) -> SdResult {
    let _lifecycle_guard = GLOBAL_LIFECYCLE_EXPORT_LOCK.lock();
    let res = global_mcp_lifecycle().admit_v2(owner);
    #[cfg(not(test))]
    if res == SdResult::Ok {
        let http_res = start_global_http_server_on_admit();
        if http_res != SdResult::Ok {
            let _ = global_mcp_lifecycle().quiesce_v2(owner);
            return http_res;
        }
    }
    res
}

/// Required undecorated C ABI v2 export (`SimoderModule_QuiesceV2`) immediately closing MCP request admission.
// SAFETY: Required undecorated C ABI v2 export symbol (`Simoder-SDK/Native/native.h`) invoked by `Simoder` to close admission nonblockingly.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn SimoderModule_QuiesceV2(owner: SdHandle) -> SdResult {
    let _lifecycle_guard = GLOBAL_LIFECYCLE_EXPORT_LOCK.lock();
    global_mcp_lifecycle().quiesce_then(owner, || {
        HOST_SEMANTIC_API_PTR.store(0, Ordering::Release);
        stop_global_http_server();
    })
}

/// Required undecorated C ABI v2 export (`SimoderModule_DrainV2`) confirming no in-flight MCP tool calls remain.
// SAFETY: Required undecorated C ABI v2 export symbol (`Simoder-SDK/Native/native.h`) invoked by `Simoder` to check drain completion.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn SimoderModule_DrainV2(owner: SdHandle) -> SdResult {
    let _lifecycle_guard = GLOBAL_LIFECYCLE_EXPORT_LOCK.lock();
    let lifecycle = global_mcp_lifecycle();
    let result = lifecycle.quiesce_then(owner, || {
        HOST_SEMANTIC_API_PTR.store(0, Ordering::Release);
        stop_global_http_server();
    });
    if result != SdResult::Ok {
        return result;
    }
    lifecycle.drain_v2(owner)
}

#[cfg(test)]
mod quiesce_tests;

#[cfg(test)]
mod layout_tests {
    use std::mem::{offset_of, size_of};

    use super::{GameOperationPermitRaw, SdHostApiV2, SdSemanticHostApiV2};

    /// Pin the host semantic table and permit offsets to `Simoder-SDK/Native/semantic_host.h`.
    #[test]
    fn semantic_host_table_matches_sdk_declaration_layout() {
        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(size_of::<SdHostApiV2>(), 32);
            assert_eq!(size_of::<SdSemanticHostApiV2>(), 44);
            assert_eq!(offset_of!(SdSemanticHostApiV2, eval_ui_js), 8);
            assert_eq!(offset_of!(SdSemanticHostApiV2, log_message), 12);
            assert_eq!(offset_of!(SdSemanticHostApiV2, list_mod_tools), 16);
            assert_eq!(offset_of!(SdSemanticHostApiV2, invoke_mod_tool), 20);
            assert_eq!(offset_of!(SdSemanticHostApiV2, set_mod_enabled), 24);
            assert_eq!(offset_of!(SdSemanticHostApiV2, runtime_snapshot), 28);
            assert_eq!(
                offset_of!(SdSemanticHostApiV2, install_debug_tool_overlay),
                32
            );
            assert_eq!(offset_of!(SdSemanticHostApiV2, game_operation), 36);
            assert_eq!(offset_of!(SdSemanticHostApiV2, scoped_game_operation), 40);
            assert_eq!(size_of::<GameOperationPermitRaw>(), 24);
            assert_eq!(offset_of!(GameOperationPermitRaw, scope), 8);
            assert_eq!(offset_of!(GameOperationPermitRaw, check), 16);
            assert_eq!(offset_of!(GameOperationPermitRaw, context), 20);
        }
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<SdHostApiV2>(), 48);
            assert_eq!(size_of::<SdSemanticHostApiV2>(), 80);
            assert_eq!(offset_of!(SdSemanticHostApiV2, eval_ui_js), 8);
            assert_eq!(offset_of!(SdSemanticHostApiV2, log_message), 16);
            assert_eq!(offset_of!(SdSemanticHostApiV2, list_mod_tools), 24);
            assert_eq!(offset_of!(SdSemanticHostApiV2, invoke_mod_tool), 32);
            assert_eq!(offset_of!(SdSemanticHostApiV2, set_mod_enabled), 40);
            assert_eq!(offset_of!(SdSemanticHostApiV2, runtime_snapshot), 48);
            assert_eq!(
                offset_of!(SdSemanticHostApiV2, install_debug_tool_overlay),
                56
            );
            assert_eq!(offset_of!(SdSemanticHostApiV2, game_operation), 64);
            assert_eq!(offset_of!(SdSemanticHostApiV2, scoped_game_operation), 72);
            assert_eq!(size_of::<GameOperationPermitRaw>(), 32);
            assert_eq!(offset_of!(GameOperationPermitRaw, scope), 8);
            assert_eq!(offset_of!(GameOperationPermitRaw, check), 16);
            assert_eq!(offset_of!(GameOperationPermitRaw, context), 24);
        }
    }
}
