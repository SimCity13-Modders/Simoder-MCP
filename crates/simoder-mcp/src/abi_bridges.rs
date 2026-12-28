#![allow(unsafe_code)]

//! Host-bound FFI bridge builders connecting `simoder_mcp.dll` to `Simoder`'s
//! `SdSemanticHostApiV2` function table.

use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::abi::{
    GameOperationPermitRaw, HOST_SEMANTIC_API_PTR, SdHeader, SdResult, SdSemanticHostApiV2,
};
use crate::auth::ExecutionPermit;
use crate::types::McpToolError;

/// Negotiate the host's v4 mod-control callback without retrying mutations.
pub(crate) fn host_mod_control_bridge() -> Option<crate::host::live::ModControlFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    // SAFETY: The admitted host keeps the table alive for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum = std::mem::offset_of!(SdSemanticHostApiV2, set_mod_enabled) + size_of::<usize>();
    if header.version < 4 || (header.size as usize) < minimum {
        return None;
    }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe {
        std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).set_mod_enabled).read()
    }?;
    Some(Arc::new(move |id, enabled| {
        let mut output = vec![0u8; 4096];
        let mut length = 0;
        let result = callback(
            id.as_ptr(),
            id.len(),
            u32::from(enabled),
            output.as_mut_ptr(),
            output.len(),
            &mut length,
        );
        if result == SdResult::Ok as u32 {
            return Ok(());
        }
        let detail = String::from_utf8_lossy(&output[..length.min(output.len())]);
        Err(if detail.is_empty() {
            format!("host mod action failed (code {result})")
        } else {
            detail.into_owned()
        })
    }))
}

/// Negotiate the host's read-only current mod snapshot.
pub(crate) fn host_runtime_snapshot_bridge() -> Option<crate::host::live::RuntimeSnapshotFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    // SAFETY: The admitted host keeps the table alive for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum = std::mem::offset_of!(SdSemanticHostApiV2, runtime_snapshot) + size_of::<usize>();
    if header.version < 4 || (header.size as usize) < minimum {
        return None;
    }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe {
        std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).runtime_snapshot).read()
    }?;
    Some(Arc::new(move || {
        let mut output = vec![0u8; 1024 * 1024];
        let mut length = 0;
        let result = callback(output.as_mut_ptr(), output.len(), &mut length);
        if result != SdResult::Ok as u32 || length > output.len() {
            return Err(format!(
                "host runtime snapshot failed (code {result}, size {length})"
            ));
        }
        serde_json::from_slice(&output[..length]).map_err(|error| error.to_string())
    }))
}

/// Negotiate the host's v5 debug-tool overlay installation callback.
pub(crate) fn host_debug_tool_overlay_bridge() -> Option<crate::host::live::DebugToolOverlayFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    // SAFETY: The admitted host keeps the table alive for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum =
        std::mem::offset_of!(SdSemanticHostApiV2, install_debug_tool_overlay) + size_of::<usize>();
    if header.version < 5 || (header.size as usize) < minimum {
        return None;
    }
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
        serde_json::from_str(&detail)
            .map_err(|error| format!("host debug-tool overlay returned invalid JSON ({error})"))
    }))
}

fn emit_bridge_warn(log_fn: &Option<crate::host::HostLogFn>, message: &str) {
    if let Some(log) = log_fn {
        log("warn", "simoder-mcp.abi", message);
    }
}

/// Buffer for a base64-encoded PNG and its frame metadata (`8 MiB`).
///
/// Simoder downscales a capture to fit `1280 × 720`; its unpremultiplied RGBA bytes are at most
/// `3,686,400`, and base64 expands them to at most `4,915,200` bytes before PNG/JSON overhead.
/// `8 MiB` therefore fits a worst-case incompressible wire frame without failing the operation
/// after the game already produced it, while staying far below the `64 MiB` HTTP response bound.
const GAME_FRAME_RESPONSE_CAPACITY: usize = 8 * 1024 * 1024;

/// Negotiate the named game-operation callback without falling back to arbitrary script evaluation.
pub(crate) fn host_game_operations() -> Option<crate::host::GameOperationFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    // SAFETY: Simoder keeps the admitted host header valid for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum = std::mem::offset_of!(SdSemanticHostApiV2, game_operation) + size_of::<usize>();
    if header.version < 6 || (header.size as usize) < minimum {
        return None;
    }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe {
        std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).game_operation).read()
    }?;
    Some(Arc::new(move |request, timeout_ms| {
        let mut output = vec![0u8; GAME_FRAME_RESPONSE_CAPACITY];
        let mut length = 0;
        let result = callback(
            request.as_ptr(),
            request.len(),
            output.as_mut_ptr(),
            output.len(),
            &mut length,
            timeout_ms,
        );
        if result == SdResult::BufferSmall as u32 || length > output.len() {
            return Err(McpToolError::public(
                "Host game-operation response exceeded its limit; the operation may have executed. Inspect state before retrying.",
            ));
        }
        let text = String::from_utf8_lossy(&output[..length]).into_owned();
        if result == SdResult::Ok as u32 {
            Ok(text)
        } else if result == SdResult::CapabilityUnavailable as u32 && text == "no_frame" {
            Err(McpToolError::NoFrame)
        } else if text.is_empty() {
            Err(McpToolError::public(format!(
                "Simoder game operation failed (SdResult={result})"
            )))
        } else {
            Err(McpToolError::public(text))
        }
    }))
}

extern "C" fn check_operation_permit(context: usize) -> u32 {
    if context == 0 {
        return SdResult::Denied as u32;
    }
    // SAFETY: The v7 host only calls this during the scoped call that borrowed this permit.
    let permit = unsafe { &*(context as *const ExecutionPermit<'_>) };
    if permit.is_current() {
        SdResult::Ok as u32
    } else {
        SdResult::Denied as u32
    }
}

/// Negotiate the v7 owner-bound operations while retaining read-only support on v6.
pub(crate) fn host_scoped_game_operations() -> Option<crate::host::AuthorizedGameOperationFn> {
    let raw = HOST_SEMANTIC_API_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    // SAFETY: The admitted host keeps the header valid for the module lifetime.
    let header = unsafe { *(raw as *const SdHeader) };
    let minimum =
        std::mem::offset_of!(SdSemanticHostApiV2, scoped_game_operation) + size_of::<usize>();
    if header.version < 7 || (header.size as usize) < minimum {
        return None;
    }
    // SAFETY: Version and size establish that this appended field is present.
    let callback = unsafe {
        std::ptr::addr_of!((*(raw as *const SdSemanticHostApiV2)).scoped_game_operation).read()
    }?;
    Some(Arc::new(move |permit, request, timeout_ms| {
        let (owner, scope) = permit.scope();
        let native = GameOperationPermitRaw {
            owner,
            scope,
            check: Some(check_operation_permit),
            context: std::ptr::from_ref(permit) as usize,
        };
        let is_capture = serde_json::from_str::<serde_json::Value>(request)
            .is_ok_and(|value| value["op"] == "capture-frame");
        let capacity = if is_capture {
            GAME_FRAME_RESPONSE_CAPACITY
        } else {
            16 * 1024
        };
        let mut output = vec![0u8; capacity];
        let mut length = 0;
        let mut id = 0;
        let result = callback(
            &native,
            request.as_ptr(),
            request.len(),
            output.as_mut_ptr(),
            output.len(),
            &mut length,
            &mut id,
            timeout_ms,
        );
        if result == SdResult::Ok as u32 && length <= output.len() {
            return String::from_utf8(output[..length].to_vec()).map_err(|_| {
                if id == 0 {
                    McpToolError::public("Invalid host status response")
                } else {
                    McpToolError::GameOperationIndeterminate(format!("{id:016x}"))
                }
            });
        }
        if id != 0 {
            return Err(McpToolError::GameOperationIndeterminate(format!(
                "{id:016x}"
            )));
        }
        if result == SdResult::CapabilityUnavailable as u32
            && output.get(..length) == Some(b"no_frame")
        {
            return Err(McpToolError::NoFrame);
        }
        if matches!(
            SdResult::from_repr(result),
            Some(SdResult::Denied | SdResult::CapabilityUnavailable)
        ) && (1..=output.len()).contains(&length)
        {
            let detail = String::from_utf8_lossy(&output[..length]);
            if !detail.trim().is_empty() {
                return Err(McpToolError::public(detail));
            }
        }
        let reason = match SdResult::from_repr(result) {
            Some(SdResult::Denied) => "Game operation authority was revoked, busy, or stale",
            Some(SdResult::Stale) => "Game operation was not found for this session",
            Some(SdResult::ResourceLimit) => "Too many game operations are in progress",
            Some(SdResult::Invalid) => "Invalid scoped game operation",
            _ => "Simoder could not process the scoped game operation",
        };
        Err(McpToolError::public(reason))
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

    let invoke_tool: crate::host::HostExternalToolInvokeFn = Arc::new(
        move |name, args, granted| {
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
        },
    );

    Some(crate::host::HostExternalToolsBridge {
        list_tools,
        invoke_tool,
    })
}

#[cfg(test)]
#[path = "abi_bridges_tests.rs"]
mod tests;
