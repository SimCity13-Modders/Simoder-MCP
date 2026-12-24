//! Process-wide lifecycle/HTTP singleton bootstrap and token resolution for the ABI exports.

use super::*;

static GLOBAL_LIFECYCLE: OnceLock<Arc<NativeMcpLifecycle>> = OnceLock::new();
static GLOBAL_HTTP_SERVER: OnceLock<Mutex<Option<McpHttpServerHandle>>> = OnceLock::new();
pub(super) static GLOBAL_LIFECYCLE_EXPORT_LOCK: Mutex<()> = Mutex::new(());
#[cfg(not(test))]
static GLOBAL_SINGLETON_MUTEX: OnceLock<Mutex<usize>> = OnceLock::new();

#[cfg(all(windows, not(test)))]
#[allow(unsafe_code)]
mod singleton_ffi {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    const ERROR_ALREADY_EXISTS: u32 = 183;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn ReleaseMutex(h_mutex: *mut c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    #[allow(unsafe_code)]
    pub(super) fn acquire(name: &str) -> Result<usize, super::SdResult> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Valid NUL-terminated UTF-16 Win32 named mutex string in local session namespace.
        let handle = unsafe { CreateMutexW(null_mut(), 1, wide.as_ptr()) };
        if handle.is_null() {
            return Err(super::SdResult::OperationFailed);
        }
        // SAFETY: Query immediately after `CreateMutexW` to detect duplicate owner across instances.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(super::SdResult::Conflict);
        }
        Ok(handle as usize)
    }

    #[allow(unsafe_code)]
    pub(super) fn release(raw: usize) {
        if raw != 0 {
            let h = raw as *mut c_void;
            // SAFETY: Valid mutex handle acquired earlier by `acquire`.
            unsafe {
                let _ = ReleaseMutex(h);
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Access the process-wide [`NativeMcpLifecycle`] singleton backing the DLL's C ABI v2 exports.
pub fn global_mcp_lifecycle() -> &'static Arc<NativeMcpLifecycle> {
    GLOBAL_LIFECYCLE.get_or_init(|| Arc::new(NativeMcpLifecycle::new()))
}

fn global_http_slot() -> &'static Mutex<Option<McpHttpServerHandle>> {
    GLOBAL_HTTP_SERVER.get_or_init(|| Mutex::new(None))
}

#[cfg(not(test))]
fn global_singleton_slot() -> &'static Mutex<usize> {
    GLOBAL_SINGLETON_MUTEX.get_or_init(|| Mutex::new(0))
}

#[cfg(not(test))]
fn acquire_singleton_guard() -> SdResult {
    let mut slot = global_singleton_slot().lock();
    if *slot != 0 {
        return SdResult::Ok;
    }
    #[cfg(windows)]
    {
        match singleton_ffi::acquire(MCP_SINGLETON_MUTEX_NAME) {
            Ok(raw) => {
                *slot = raw;
                SdResult::Ok
            }
            Err(err) => err,
        }
    }
    #[cfg(not(windows))]
    {
        *slot = 1;
        SdResult::Ok
    }
}

#[cfg(not(test))]
fn release_singleton_guard() {
    let raw = {
        let mut slot = global_singleton_slot().lock();
        let prev = *slot;
        *slot = 0;
        prev
    };
    #[cfg(windows)]
    singleton_ffi::release(raw);
    #[cfg(not(windows))]
    let _ = raw;
}

#[cfg(not(test))]
fn detect_game_root() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent().map(Path::to_path_buf))
}

#[cfg(not(test))]
fn resolve_or_create_mcp_token(game_root: Option<&Path>) -> String {
    if let Ok(val) = std::env::var(ENV_MCP_HTTP_TOKEN) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let token_path = game_root.map(|root| root.join(MCP_TOKEN_RELATIVE_PATH));
    if let Some(ref path) = token_path
        && let Ok(existing) = fs::read_to_string(path)
    {
        let trimmed = existing.trim();
        if trimmed.len() >= 16 {
            return trimmed.to_string();
        }
    }

    let stack_marker = 0_usize;
    let heap_marker = Box::new(std::process::id());
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let mut hasher = Sha256::new();
    hasher.update(now_ns.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update((&stack_marker as *const usize as usize).to_le_bytes());
    hasher.update((&*heap_marker as *const u32 as usize).to_le_bytes());
    let generated = hex::encode(hasher.finalize());

    if let Some(path) = token_path {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, format!("{generated}\n"));
    }
    generated
}

#[cfg(not(test))]
pub(super) fn start_global_http_server_on_admit() -> SdResult {
    let mutex_res = acquire_singleton_guard();
    if mutex_res != SdResult::Ok {
        return mutex_res;
    }

    let mut slot = global_http_slot().lock();
    if slot.is_some() {
        return SdResult::Ok;
    }
    let lifecycle = Arc::clone(global_mcp_lifecycle());
    let game_root = detect_game_root();
    let token = resolve_or_create_mcp_token(game_root.as_deref());
    let log_bridge = crate::abi_bridges::host_log_bridge();
    // Resolve the grant declaration from the launcher environment or the shared `simoder/config.toon`
    // document, report its source once, and provision the loopback session with exactly those grants.
    let grants = crate::grants::resolve(game_root.as_deref());
    crate::grants::log_startup(&grants, log_bridge.as_ref());
    let mut auth = McpAuthManager::new(1);
    auth.register_session(
        DEFAULT_LOOPBACK_SESSION_ID,
        "antigravity-http-client",
        &token,
        true,
        grants.grant_ids(),
    );
    let backend = Arc::new(
        LiveHostBackend::with_game_operations(
            std::process::id(),
            game_root,
            crate::abi_bridges::host_game_operations(),
        )
        .with_authorized_game_operations(crate::abi_bridges::host_scoped_game_operations())
        .with_host_log(log_bridge.clone())
        .with_mod_control(crate::abi_bridges::host_mod_control_bridge())
        .with_runtime_snapshot(crate::abi_bridges::host_runtime_snapshot_bridge())
        .with_debug_tool_overlay(crate::abi_bridges::host_debug_tool_overlay_bridge())
        .with_external_tools(crate::abi_bridges::host_external_tools_bridge(log_bridge)),
    );
    let engine = Arc::new(McpServerEngine::new(lifecycle, auth, backend));
    let bind = std::env::var(ENV_MCP_HTTP_BIND)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MCP_HTTP_BIND.to_string());

    match McpHttpServerHandle::start(
        &bind,
        engine,
        DEFAULT_LOOPBACK_SESSION_ID.to_string(),
        token,
        true,
    ) {
        Ok(handle) => {
            *slot = Some(handle);
            SdResult::Ok
        }
        Err(_) => {
            release_singleton_guard();
            SdResult::Conflict
        }
    }
}

pub(super) fn stop_global_http_server() {
    if let Some(handle) = global_http_slot().lock().take() {
        handle.stop();
    }
    #[cfg(not(test))]
    release_singleton_guard();
}
