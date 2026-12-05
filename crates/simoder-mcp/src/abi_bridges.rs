#![allow(unsafe_code)]

//! Host-bound FFI bridge builders connecting `simoder_mcp.dll` to `Simoder`'s
//! `SdSemanticHostApiV2` (`v1..=v3`) function table.

use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::abi::{HOST_SEMANTIC_API_PTR, SdHeader, SdResult, SdSemanticHostApiV2};

/// Negotiate the host's v4 mod-control callback without retrying mutations.
pub(crate) fn host_mod_control_bridge() -> Option<crate::host::live::ModControlFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 { return None; }
    // SAFETY: The admitted host keeps the table alive for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum = std::mem::offset_of!(SdSemanticHostApiV2, set_mod_enabled) + size_of::<usize>();
    if header.version < 4 || (header.size as usize) < minimum { return None; }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe { std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).set_mod_enabled).read() }?;
    Some(Arc::new(move |id, enabled| {
        let mut output = vec![0u8; 4096];
        let mut length = 0;
        let result = callback(id.as_ptr(), id.len(), u32::from(enabled), output.as_mut_ptr(), output.len(), &mut length);
        if result == SdResult::Ok as u32 { return Ok(()); }
        let detail = String::from_utf8_lossy(&output[..length.min(output.len())]);
        Err(if detail.is_empty() { format!("host mod action failed (code {result})") } else { detail.into_owned() })
    }))
}

/// Negotiate the host's read-only current mod snapshot.
pub(crate) fn host_runtime_snapshot_bridge() -> Option<crate::host::live::RuntimeSnapshotFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 { return None; }
    // SAFETY: The admitted host keeps the table alive for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum = std::mem::offset_of!(SdSemanticHostApiV2, runtime_snapshot) + size_of::<usize>();
    if header.version < 4 || (header.size as usize) < minimum { return None; }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe { std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).runtime_snapshot).read() }?;
    Some(Arc::new(move || {
        let mut output = vec![0u8; 1024 * 1024];
        let mut length = 0;
        let result = callback(output.as_mut_ptr(), output.len(), &mut length);
        if result != SdResult::Ok as u32 || length > output.len() {
            return Err(format!("host runtime snapshot failed (code {result}, size {length})"));
        }
        serde_json::from_slice(&output[..length]).map_err(|error| error.to_string())
    }))
}

/// Negotiate the host's v5 debug-tool overlay installation callback.
pub(crate) fn host_debug_tool_overlay_bridge() -> Option<crate::host::live::DebugToolOverlayFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 { return None; }
    // SAFETY: The admitted host keeps the table alive for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum = std::mem::offset_of!(SdSemanticHostApiV2, install_debug_tool_overlay) + size_of::<usize>();
    if header.version < 5 || (header.size as usize) < minimum { return None; }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe {
        std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).install_debug_tool_overlay).read()
    }?;
    Some(Arc::new(move |category, ui_category| {
        let mut output = vec![0u8; 4096];
        let mut length = 0;
        let result = callback(
            category.unwrap_or(0),
            ui_category.unwrap_or(0),
            output.as_mut_ptr(),
            output.len(),
            &mut length,
        );
        let detail = String::from_utf8_lossy(&output[..length.min(output.len())]);
        if result != SdResult::Ok as u32 {
            return Err(if detail.trim().is_empty() {
                format!("host debug-tool overlay failed (code {result})")
            } else {
                detail.into_owned()
            });
        }
        serde_json::from_str(&detail).map_err(|error| {
            format!("host debug-tool overlay returned invalid JSON ({error})")
        })
    }))
}

fn emit_bridge_warn(log_fn: &Option<crate::host::HostLogFn>, message: &str) {
    if let Some(log) = log_fn {
        log("warn", "simoder-mcp.abi", message);
    }
}

/// Build a safe host-bound [`crate::host::UiJsEvalFn`] closure when `Simoder` provided a valid
/// `SdSemanticHostApiV2` pointer in `SimoderModule_PrepareV2`.
pub(crate) fn host_eval_ui_js_bridge() -> Option<crate::host::UiJsEvalFn> {
    let raw_ptr = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw_ptr == 0 {
        return None;
    }
    // SAFETY: `Simoder` keeps `SEMANTIC_HOST_API_V2` static for the process lifetime while this DLL is admitted.
    let size_and_ver = unsafe { *(raw_ptr as *const SdHeader) };
    const V1_MIN_SIZE: usize =
        std::mem::offset_of!(SdSemanticHostApiV2, eval_ui_js) + size_of::<usize>();
    if (size_and_ver.size as usize) < V1_MIN_SIZE || size_and_ver.version < 1 {
        return None;
    }
    // SAFETY: `size_and_ver.size >= V1_MIN_SIZE` guarantees `eval_ui_js` lies within the host struct on both 32-bit and 64-bit targets.
    let eval_fn = unsafe {
        std::ptr::addr_of!((*(raw_ptr as *const SdSemanticHostApiV2)).eval_ui_js).read()
    };
    Some(Arc::new(move |script: &str, arg: &str, timeout_ms: u32| {
        let cap = 4 * 1024 * 1024;
        let mut buf = vec![0u8; cap];
        let mut out_len: usize = 0;
        let code = (eval_fn)(
            script.as_ptr(),
            script.len(),
            if arg.is_empty() {
                std::ptr::null()
            } else {
                arg.as_ptr()
            },
            arg.len(),
            buf.as_mut_ptr(),
            cap,
            &mut out_len,
            timeout_ms,
        );
        if code == SdResult::BufferSmall as u32 || out_len > cap {
            return Err("Host EAWebKit response exceeded its limit; the operation may have executed. Inspect state before retrying.".into());
        }
        if code == SdResult::Deadline as u32 {
            return Err("Host EAWebKit operation timed out and may still execute. Inspect state before retrying.".into());
        }
        let actual_len = out_len.min(buf.len());
        let text = String::from_utf8_lossy(&buf[..actual_len]).into_owned();
        if code == SdResult::Ok as u32 {
            Ok(text)
        } else if text.is_empty() {
            Err(format!("Host EAWebKit bridge failed (SdResult={code})"))
        } else {
            Err(text)
        }
    }))
}

/// Build a host-bound [`crate::host::HostLogFn`] forwarding MCP logs to `Simoder` (`version >= 2`).
pub(crate) fn host_log_bridge() -> Option<crate::host::HostLogFn> {
    let raw_ptr = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw_ptr == 0 {
        return None;
    }
    // SAFETY: `Simoder` keeps `SEMANTIC_HOST_API_V2` static for the process lifetime while this DLL is admitted.
    let size_and_ver = unsafe { *(raw_ptr as *const SdHeader) };
    const V2_MIN_SIZE: usize =
        std::mem::offset_of!(SdSemanticHostApiV2, log_message) + size_of::<usize>();
    if (size_and_ver.size as usize) < V2_MIN_SIZE || size_and_ver.version < 2 {
        return None;
    }
    // SAFETY: `size_and_ver.size >= V2_MIN_SIZE` guarantees `log_message` lies within the host struct.
    let log_fn = unsafe {
        std::ptr::addr_of!((*(raw_ptr as *const SdSemanticHostApiV2)).log_message).read()
    };
    Some(Arc::new(move |level: &str, source: &str, message: &str| {
        let lvl = match level {
            "trace" => 0,
            "debug" => 1,
            "info" => 2,
            "warn" | "warning" => 3,
            _ => 4,
        };
        let _ = (log_fn)(
            lvl,
            source.as_ptr(),
            source.len(),
            message.as_ptr(),
            message.len(),
        );
    }))
}

/// Build a host-bound [`crate::host::HostExternalToolsBridge`] (`version >= 3`).
pub(crate) fn host_external_tools_bridge(
    log_fn: Option<crate::host::HostLogFn>,
) -> Option<crate::host::HostExternalToolsBridge> {
    let raw_ptr = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw_ptr == 0 {
        return None;
    }
    // SAFETY: `Simoder` keeps `SEMANTIC_HOST_API_V2` static for the process lifetime while this DLL is admitted.
    let size_and_ver = unsafe { *(raw_ptr as *const SdHeader) };
    const V3_MIN_SIZE: usize =
        std::mem::offset_of!(SdSemanticHostApiV2, invoke_mod_tool) + size_of::<usize>();
    if (size_and_ver.size as usize) < V3_MIN_SIZE || size_and_ver.version < 3 {
        return None;
    }
    // SAFETY: `size_and_ver.size >= V3_MIN_SIZE` guarantees `list_mod_tools` and `invoke_mod_tool` are present.
    let (list_fn, invoke_fn) = unsafe {
        let api = raw_ptr as *const SdSemanticHostApiV2;
        (
            std::ptr::addr_of!((*api).list_mod_tools).read(),
            std::ptr::addr_of!((*api).invoke_mod_tool).read(),
        )
    };

    let list_log = log_fn.clone();
    let list_tools: crate::host::HostExternalToolsListFn = Arc::new(move || {
        let mut cap = 64 * 1024;
        let mut buf = vec![0u8; cap];
        let mut out_len: usize = 0;
        let mut code = (list_fn)(buf.as_mut_ptr(), cap, &mut out_len);
        if code == SdResult::BufferSmall as u32 && out_len > cap && out_len <= 256 * 1024 {
            cap = out_len;
            buf.resize(cap, 0);
            code = (list_fn)(buf.as_mut_ptr(), cap, &mut out_len);
        }
        if code != SdResult::Ok as u32 {
            emit_bridge_warn(
                &list_log,
                &format!("host list_mod_tools failed (SdResult={code})"),
            );
            return Vec::new();
        }
        let actual_len = out_len.min(buf.len());
        match serde_json::from_slice::<Vec<crate::host::ExternalModTool>>(&buf[..actual_len]) {
            Ok(tools) => tools,
            Err(err) => {
                emit_bridge_warn(
                    &list_log,
                    &format!("host list_mod_tools returned invalid JSON: {err}"),
                );
                Vec::new()
            }
        }
    });

    let invoke_tool: crate::host::HostExternalToolInvokeFn = Arc::new(move |name, args, granted| {
        let args_str = serde_json::to_string(args).map_err(|e| {
            crate::types::McpToolError::public(format!("failed serializing tool args: {e}"))
        })?;
        let grants_str = serde_json::to_string(granted).map_err(|e| {
            crate::types::McpToolError::public(format!("failed serializing tool grants: {e}"))
        })?;
        let cap = 256 * 1024;
        let mut buf = vec![0u8; cap];
        let mut out_len: usize = 0;
        let code = (invoke_fn)(
            name.as_ptr(),
            name.len(),
            args_str.as_ptr(),
            args_str.len(),
            grants_str.as_ptr(),
            grants_str.len(),
            buf.as_mut_ptr(),
            cap,
            &mut out_len,
        );
        if code == SdResult::BufferSmall as u32 || out_len > cap {
            return Err(crate::types::McpToolError::public(
                "Host mod-tool response exceeded its limit; the operation may have executed. Inspect state before retrying",
            ));
        }
        let actual_len = out_len.min(buf.len());
        if code != SdResult::Ok as u32 {
            let err_text = String::from_utf8_lossy(&buf[..actual_len]).into_owned();
            let detail = if err_text.trim().is_empty() {
                format!("Host mod tool '{name}' failed (SdResult={code})")
            } else {
                err_text
            };
            return Err(crate::types::McpToolError::public(detail));
        }
        serde_json::from_slice::<serde_json::Value>(&buf[..actual_len]).map_err(|e| {
            crate::types::McpToolError::public(format!(
                "Host mod tool '{name}' returned invalid JSON ({e})"
            ))
        })
    });

    Some(crate::host::HostExternalToolsBridge {
        list_tools,
        invoke_tool,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static EVAL_CALLS: AtomicUsize = AtomicUsize::new(0);
    static INVOKE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static STATUS: AtomicUsize = AtomicUsize::new(SdResult::BufferSmall as usize);

    extern "C" fn eval(_: *const u8, _: usize, _: *const u8, _: usize, _: *mut u8, cap: usize, out: *mut usize, _: u32) -> u32 {
        EVAL_CALLS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: The bridge supplies a valid pointer to the output length for this call.
        unsafe { *out = if STATUS.load(Ordering::SeqCst) == SdResult::Deadline as usize { 0 } else { cap + 1 }; }
        STATUS.load(Ordering::SeqCst) as u32
    }
    extern "C" fn log(_: u32, _: *const u8, _: usize, _: *const u8, _: usize) -> u32 { SdResult::Ok as u32 }
    extern "C" fn list(_: *mut u8, _: usize, _: *mut usize) -> u32 { SdResult::Ok as u32 }
    extern "C" fn unavailable_control(_: *const u8, _: usize, _: u32, _: *mut u8, _: usize, _: *mut usize) -> u32 { SdResult::CapabilityUnavailable as u32 }
    extern "C" fn unavailable_snapshot(_: *mut u8, _: usize, _: *mut usize) -> u32 { SdResult::CapabilityUnavailable as u32 }
    extern "C" fn invoke(_: *const u8, _: usize, _: *const u8, _: usize, _: *const u8, _: usize, _: *mut u8, cap: usize, out: *mut usize) -> u32 {
        INVOKE_CALLS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: The bridge supplies a valid pointer to the output length for this call.
        unsafe { *out = cap + 1; }
        STATUS.load(Ordering::SeqCst) as u32
    }

    /// Oversized responses must not repeat host calls that may mutate game state.
    #[test]
    fn oversized_results_do_not_reexecute_host_operations() {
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
        };
        HOST_SEMANTIC_API_PTR.store(&API as *const _ as usize, Ordering::Release);
        assert!(host_mod_control_bridge().is_none());
        assert!(host_runtime_snapshot_bridge().is_none());
        assert!(host_debug_tool_overlay_bridge().is_none());
        let eval_bridge = host_eval_ui_js_bridge().unwrap();
        let tools_bridge = host_external_tools_bridge(None).unwrap();
        assert!(eval_bridge("script", "{}", 1).unwrap_err().contains("may have executed"));
        assert!((tools_bridge.invoke_tool)("tool", &serde_json::json!({}), &[]).is_err());
        assert_eq!(EVAL_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(INVOKE_CALLS.load(Ordering::SeqCst), 1);
        STATUS.store(SdResult::Ok as usize, Ordering::SeqCst);
        assert!(eval_bridge("script", "{}", 1).is_err());
        assert!((tools_bridge.invoke_tool)("tool", &serde_json::json!({}), &[]).is_err());
        assert_eq!(EVAL_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(INVOKE_CALLS.load(Ordering::SeqCst), 2);
        STATUS.store(SdResult::Deadline as usize, Ordering::SeqCst);
        assert!(eval_bridge("script", "{}", 1).unwrap_err().contains("may still execute"));
        assert_eq!(EVAL_CALLS.load(Ordering::SeqCst), 3);
        static NULL_API: SdSemanticHostApiV2 = SdSemanticHostApiV2 {
            size: size_of::<SdSemanticHostApiV2>() as u32, version: 4,
            eval_ui_js: eval, log_message: log, list_mod_tools: list, invoke_mod_tool: invoke,
            set_mod_enabled: None, runtime_snapshot: None,
            install_debug_tool_overlay: None,
        };
        HOST_SEMANTIC_API_PTR.store(&NULL_API as *const _ as usize, Ordering::Release);
        assert!(host_mod_control_bridge().is_none());
        assert!(host_runtime_snapshot_bridge().is_none());
        assert!(host_debug_tool_overlay_bridge().is_none());
        HOST_SEMANTIC_API_PTR.store(0, Ordering::Release);
    }
}
