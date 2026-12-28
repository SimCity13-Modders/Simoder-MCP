#![allow(unsafe_code)]

//! Unit tests for the host semantic ABI bridge builders; the fixture callbacks use raw ABI pointers.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static GAME_CALLS: AtomicUsize = AtomicUsize::new(0);
static SCOPED_CALLS: AtomicUsize = AtomicUsize::new(0);
static INVOKE_CALLS: AtomicUsize = AtomicUsize::new(0);
static STATUS: AtomicUsize = AtomicUsize::new(SdResult::BufferSmall as usize);
static API_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
const MISSING_SEAM_TEXT: &[u8] =
    b"Simoder has no qualified background interaction seam for world mutation";

extern "C" fn scoped_unavailable_operation(
    _permit: *const GameOperationPermitRaw,
    request: *const u8,
    request_len: usize,
    out_buf: *mut u8,
    capacity: usize,
    length: *mut usize,
    id: *mut u64,
    _: u32,
) -> u32 {
    // SAFETY: The FFI bridge supplies a live request slice and writable output buffer/scalars.
    let request = unsafe { std::slice::from_raw_parts(request, request_len) };
    let payload = if request.windows(b"capture-frame".len()).any(|w| w == b"capture-frame") {
        b"no_frame".as_slice()
    } else {
        MISSING_SEAM_TEXT
    };
    let copy_len = payload.len().min(capacity);
    // SAFETY: The bridge supplies writable buffers and output scalars for this call.
    unsafe {
        std::ptr::copy_nonoverlapping(payload.as_ptr(), out_buf, copy_len);
        *length = copy_len;
        *id = 0;
    }
    SdResult::CapabilityUnavailable as u32
}

extern "C" fn eval(
    _: *const u8,
    _: usize,
    _: *const u8,
    _: usize,
    _: *mut u8,
    _: usize,
    _: *mut usize,
    _: u32,
) -> u32 {
    panic!("legacy script callback must be unused")
}

extern "C" fn operation(
    _: *const u8,
    _: usize,
    _: *mut u8,
    cap: usize,
    out: *mut usize,
    _: u32,
) -> u32 {
    GAME_CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: The bridge supplies a valid length pointer.
    unsafe {
        *out = cap + 1;
    }
    SdResult::BufferSmall as u32
}

extern "C" fn scoped_operation(
    permit: *const GameOperationPermitRaw,
    _: *const u8,
    _: usize,
    _: *mut u8,
    capacity: usize,
    length: *mut usize,
    id: *mut u64,
    _: u32,
) -> u32 {
    SCOPED_CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: The FFI bridge supplied a live permit and writable output scalars.
    let permit = unsafe { &*permit };
    if permit.scope == 0
        || !permit
            .check
            .is_some_and(|check| check(permit.context) == SdResult::Ok as u32)
    {
        return SdResult::Denied as u32;
    }
    // SAFETY: The output scalars are writable for this callback's lifetime.
    unsafe {
        *length = capacity + 1;
        *id = 0x0000_0001_0000_0002;
    }
    SdResult::BufferSmall as u32
}
extern "C" fn log(_: u32, _: *const u8, _: usize, _: *const u8, _: usize) -> u32 {
    SdResult::Ok as u32
}
extern "C" fn list(_: *mut u8, _: usize, _: *mut usize) -> u32 {
    SdResult::Ok as u32
}
extern "C" fn unavailable_control(
    _: *const u8,
    _: usize,
    _: u32,
    _: *mut u8,
    _: usize,
    _: *mut usize,
) -> u32 {
    SdResult::CapabilityUnavailable as u32
}
extern "C" fn unavailable_snapshot(_: *mut u8, _: usize, _: *mut usize) -> u32 {
    SdResult::CapabilityUnavailable as u32
}
extern "C" fn invoke(
    _: *const u8,
    _: usize,
    _: *const u8,
    _: usize,
    _: *const u8,
    _: usize,
    _: *mut u8,
    cap: usize,
    out: *mut usize,
) -> u32 {
    INVOKE_CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: The bridge supplies a valid pointer to the output length for this call.
    unsafe {
        *out = cap + 1;
    }
    STATUS.load(Ordering::SeqCst) as u32
}

/// Oversized responses must not repeat host calls that may mutate game state.
#[test]
fn oversized_results_do_not_reexecute_host_operations() {
    let _guard = API_TEST_LOCK.lock();
    static API: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
        size: size_of::<SdSemanticHostApiV2>() as u32,
        version: 3,
        eval_ui_js: eval,
        log_message: log,
        list_mod_tools: list,
        invoke_mod_tool: invoke,
        set_mod_enabled: Some(unavailable_control),
        runtime_snapshot: Some(unavailable_snapshot),
        install_debug_tool_overlay: None,
        game_operation: None,
        scoped_game_operation: None,
    };
    HOST_SEMANTIC_API_PTR.store(&API as *const _ as usize, Ordering::Release);
    assert!(host_mod_control_bridge().is_none());
    assert!(host_runtime_snapshot_bridge().is_none());
    assert!(host_debug_tool_overlay_bridge().is_none());
    assert!(host_game_operations().is_none());
    let tools_bridge = host_external_tools_bridge(None).unwrap();
    assert!((tools_bridge.invoke_tool)("tool", &serde_json::json!({}), &[]).is_err());
    assert_eq!(INVOKE_CALLS.load(Ordering::SeqCst), 1);
    STATUS.store(SdResult::Ok as usize, Ordering::SeqCst);
    assert!((tools_bridge.invoke_tool)("tool", &serde_json::json!({}), &[]).is_err());
    assert_eq!(INVOKE_CALLS.load(Ordering::SeqCst), 2);
    STATUS.store(SdResult::Deadline as usize, Ordering::SeqCst);
    static NULL_API: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
        size: size_of::<SdSemanticHostApiV2>() as u32,
        version: 4,
        eval_ui_js: eval,
        log_message: log,
        list_mod_tools: list,
        invoke_mod_tool: invoke,
        set_mod_enabled: None,
        runtime_snapshot: None,
        install_debug_tool_overlay: None,
        game_operation: None,
        scoped_game_operation: None,
    };
    HOST_SEMANTIC_API_PTR.store(&NULL_API as *const _ as usize, Ordering::Release);
    assert!(host_mod_control_bridge().is_none());
    assert!(host_runtime_snapshot_bridge().is_none());
    assert!(host_debug_tool_overlay_bridge().is_none());
    static TRUNCATED: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
        size: std::mem::offset_of!(SdSemanticHostApiV2, game_operation) as u32,
        version: 6,
        game_operation: Some(operation),
        ..NULL_API
    };
    HOST_SEMANTIC_API_PTR.store(&TRUNCATED as *const _ as usize, Ordering::Release);
    assert!(host_game_operations().is_none());
    static V6: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
        size: size_of::<SdSemanticHostApiV2>() as u32,
        version: 6,
        game_operation: Some(operation),
        ..NULL_API
    };
    HOST_SEMANTIC_API_PTR.store(&V6 as *const _ as usize, Ordering::Release);
    assert!(host_game_operations().unwrap()(r#"{"op":"observe"}"#, 100).is_err());
    assert_eq!(GAME_CALLS.load(Ordering::SeqCst), 1);
    assert!(host_scoped_game_operations().is_none());
    static V7: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
        size: size_of::<SdSemanticHostApiV2>() as u32,
        version: 7,
        scoped_game_operation: Some(scoped_operation),
        ..V6
    };
    HOST_SEMANTIC_API_PTR.store(&V7 as *const _ as usize, Ordering::Release);
    let bridge = host_scoped_game_operations().unwrap();
    let lifecycle = crate::abi::NativeMcpLifecycle::new();
    let owner = crate::abi::SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(
        lifecycle.prepare_v2(&crate::abi::SdHostApiV2::new(owner)),
        SdResult::Ok
    );
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let auth = parking_lot::Mutex::new(crate::auth::McpAuthManager::default());
    let session = {
        let mut auth = auth.lock();
        auth.register_full_session("test", "client", "token");
        auth.authorize_execution("test", "token", &["session.mutate".into()])
            .unwrap()
    };
    let permit = ExecutionPermit::new(owner, &lifecycle, &auth, session);
    assert_eq!(
        bridge(&permit, r#"{"op":"enter-menu"}"#, 100).unwrap_err(),
        McpToolError::GameOperationIndeterminate("0000000100000002".into())
    );
    assert_eq!(SCOPED_CALLS.load(Ordering::SeqCst), 1);
    auth.lock().revoke_permission("test", "session.mutate");
    assert!(matches!(
        bridge(&permit, r#"{"op":"enter-menu"}"#, 100),
        Err(McpToolError::PublicMcp(_))
    ));
    HOST_SEMANTIC_API_PTR.store(0, Ordering::Release);
}

/// `SdResult::CapabilityUnavailable` preserves concrete host refusal text (such as the missing
/// interaction-seam detail) while still mapping `"no_frame"` to [`McpToolError::NoFrame`].
#[test]
fn scoped_capability_unavailable_preserves_host_detail_and_no_frame() {
    let _guard = API_TEST_LOCK.lock();
    static V7_UNAVAILABLE: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
        size: size_of::<SdSemanticHostApiV2>() as u32,
        version: 7,
        eval_ui_js: eval,
        log_message: log,
        list_mod_tools: list,
        invoke_mod_tool: invoke,
        set_mod_enabled: None,
        runtime_snapshot: None,
        install_debug_tool_overlay: None,
        game_operation: None,
        scoped_game_operation: Some(scoped_unavailable_operation),
    };
    HOST_SEMANTIC_API_PTR.store(&V7_UNAVAILABLE as *const _ as usize, Ordering::Release);
    let bridge = host_scoped_game_operations().unwrap();
    let lifecycle = crate::abi::NativeMcpLifecycle::new();
    let owner = crate::abi::SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(
        lifecycle.prepare_v2(&crate::abi::SdHostApiV2::new(owner)),
        SdResult::Ok
    );
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let auth = parking_lot::Mutex::new(crate::auth::McpAuthManager::default());
    let session = {
        let mut auth = auth.lock();
        auth.register_full_session("test", "client", "token");
        auth.authorize_execution("test", "token", &["session.mutate".into()])
            .unwrap()
    };
    let permit = ExecutionPermit::new(owner, &lifecycle, &auth, session);

    assert_eq!(
        bridge(&permit, r#"{"op":"capture-frame"}"#, 100).unwrap_err(),
        McpToolError::NoFrame
    );
    assert_eq!(
        bridge(&permit, r#"{"op":"build-road"}"#, 100).unwrap_err(),
        McpToolError::public(std::str::from_utf8(MISSING_SEAM_TEXT).unwrap())
    );
    HOST_SEMANTIC_API_PTR.store(0, Ordering::Release);
}
