#![allow(unsafe_code)]

//! Safe RAII-guarded Win32 read-only inspection primitives for [`super::LiveHostBackend`].
//!
//! Runs inside SimCity using generated Win32 bindings and owned handle cleanup.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE,
    RECT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible,
};

/// Metadata for a single loaded DLL/EXE module observed in the target game process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveModuleInfo {
    /// Module filename (for example `"SimCity.exe"`, `"d3d9.dll"`, `"simoder_mcp.dll"`).
    pub name: String,
    /// Full Win32 filesystem path to the loaded module.
    pub path: String,
    /// Runtime virtual base address in process address space.
    pub base_address: usize,
    /// Mapped image size in bytes.
    pub image_size: u32,
}

/// Geometry and metadata for a visible top-level window owned by the target game process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveWindowInfo {
    /// Raw Win32 `HWND` numeric value.
    pub handle: usize,
    /// Owning process identifier.
    pub process_id: u32,
    /// Window title text.
    pub title: String,
    /// Outer window width in pixels.
    pub width: i32,
    /// Outer window height in pixels.
    pub height: i32,
    /// True when this window currently holds foreground focus.
    pub is_foreground: bool,
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Valid Win32 handle owned by this guard.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Enumerate all loaded PE modules in `pid` via Win32 Toolhelp32 snapshots.
pub fn enumerate_process_modules(pid: u32) -> Result<Vec<LiveModuleInfo>, String> {
    // SAFETY: Standard Win32 module snapshot for `pid`.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        // SAFETY: Query immediately after failure.
        let err = unsafe { GetLastError() };
        return Err(format!("CreateToolhelp32Snapshot failed (win32={err})"));
    }
    let snapshot = OwnedHandle(raw);

    let mut entry = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };

    let mut modules = Vec::new();
    // SAFETY: Valid snapshot handle and `ModuleEntry32W`.
    if unsafe { Module32FirstW(snapshot.0, &mut entry) } == 0 {
        return Ok(modules);
    }

    loop {
        modules.push(LiveModuleInfo {
            name: utf16_z_to_string(&entry.szModule),
            path: utf16_z_to_string(&entry.szExePath),
            base_address: entry.modBaseAddr as usize,
            image_size: entry.modBaseSize,
        });
        // SAFETY: Advances iterator across remaining Toolhelp32 modules.
        if unsafe { Module32NextW(snapshot.0, &mut entry) } == 0 {
            break;
        }
    }
    Ok(modules)
}

/// Safely verify readable committed memory pages via `VirtualQuery` and read bytes with `ReadProcessMemory`.
pub fn read_process_memory_checked(address: usize, length: usize) -> Result<Vec<u8>, String> {
    if address == 0 {
        return Err("cannot read from null virtual address 0x0".into());
    }
    let end = address
        .checked_add(length)
        .ok_or_else(|| "virtual address + length overflows pointer width".to_string())?;

    let mut cursor = address;
    while cursor < end {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `VirtualQuery` safely queries page state in the current process without faulting.
        let queried = unsafe {
            VirtualQuery(
                cursor as *const c_void,
                &mut mbi,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.RegionSize == 0 {
            return Err(format!("VirtualQuery failed at 0x{cursor:X}"));
        }
        if mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0 {
            return Err(format!(
                "address range around 0x{cursor:X} is uncommitted or non-readable (state={:#x}, protect={:#x})",
                mbi.State, mbi.Protect
            ));
        }
        let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        if region_end <= cursor {
            return Err(format!("invalid memory region bounds at 0x{cursor:X}"));
        }
        cursor = region_end;
    }

    let mut buf = vec![0u8; length];
    let mut bytes_read: usize = 0;
    // SAFETY: `buf` has capacity `length` and `ReadProcessMemory` safely copies from `address`.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const c_void,
            buf.as_mut_ptr() as *mut c_void,
            length,
            &mut bytes_read,
        )
    };
    if ok == 0 || bytes_read != length {
        // SAFETY: Query immediately after failure.
        let err = unsafe { GetLastError() };
        return Err(format!(
            "ReadProcessMemory failed at 0x{address:X} (win32={err}, read={bytes_read}/{length})"
        ));
    }
    Ok(buf)
}

/// Enumerate visible top-level windows belonging to `target_pid`.
pub fn list_process_windows(target_pid: u32) -> Vec<LiveWindowInfo> {
    struct EnumState {
        target_pid: u32,
        fg_hwnd: usize,
        windows: Vec<LiveWindowInfo>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: isize) -> i32 {
        // SAFETY: `lparam` points to `EnumState` on `list_process_windows` stack for the duration of `EnumWindows`.
        let state = unsafe { &mut *(lparam as *mut EnumState) };
        let mut pid: u32 = 0;
        // SAFETY: Valid `HWND` supplied by `EnumWindows`.
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid != state.target_pid {
            return 1;
        }
        // SAFETY: Check window visibility.
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }

        let mut wr = RECT::default();
        // SAFETY: Query outer window rect.
        if unsafe { GetWindowRect(hwnd, &mut wr) } == 0 {
            return 1;
        }
        let width = wr.right - wr.left;
        let height = wr.bottom - wr.top;
        if width <= 0 || height <= 0 {
            return 1;
        }

        let mut title_buf = [0u16; 256];
        // SAFETY: Read window title up to 255 UTF-16 code units.
        let title_len =
            unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
        let title = if title_len > 0 {
            String::from_utf16_lossy(&title_buf[..title_len as usize])
        } else {
            String::new()
        };

        let hwnd_val = hwnd as usize;
        state.windows.push(LiveWindowInfo {
            handle: hwnd_val,
            process_id: pid,
            title,
            width,
            height,
            is_foreground: hwnd_val == state.fg_hwnd,
        });
        1
    }

    // SAFETY: `GetForegroundWindow` returns current foreground HWND or null.
    let fg = unsafe { GetForegroundWindow() } as usize;
    let mut state = EnumState {
        target_pid,
        fg_hwnd: fg,
        windows: Vec::new(),
    };
    // SAFETY: Stack pointer `&mut state` remains valid until `EnumWindows` returns synchronously.
    unsafe {
        let _ = EnumWindows(Some(callback), &mut state as *mut EnumState as isize);
    }
    state.windows
}

/// Console output mode diagnostics read from the process's attached `CONOUT$` handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleModeDiagnostics {
    /// True when `CONOUT$` is openable and `GetConsoleMode` succeeded.
    pub attached: bool,
    /// Raw Win32 console mode bitmask (`0` when detached).
    pub mode: u32,
    /// True when `ENABLE_PROCESSED_OUTPUT` (`0x0001`) is enabled.
    pub processed_output: bool,
    /// True when `ENABLE_VIRTUAL_TERMINAL_PROCESSING` (`0x0004`) is enabled (ANSI colors).
    pub virtual_terminal_processing: bool,
}

/// Inspect `CONOUT$` via `GetConsoleMode` to verify whether ANSI VT color processing is enabled.
pub fn inspect_developer_console_mode() -> ConsoleModeDiagnostics {
    let conout: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    // SAFETY: `conout` is null-terminated UTF-16; returned handle is checked and closed below.
    let handle = unsafe {
        CreateFileW(
            conout.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return ConsoleModeDiagnostics {
            attached: false,
            mode: 0,
            processed_output: false,
            virtual_terminal_processing: false,
        };
    }
    let mut mode: u32 = 0;
    let handle = OwnedHandle(handle);
    // SAFETY: `handle` is a valid open `CONOUT$` handle and `mode` points to initialized stack storage.
    let ok = unsafe { GetConsoleMode(handle.0, &mut mode) } != 0;
    if !ok {
        return ConsoleModeDiagnostics {
            attached: false,
            mode: 0,
            processed_output: false,
            virtual_terminal_processing: false,
        };
    }
    ConsoleModeDiagnostics {
        attached: true,
        mode,
        processed_output: (mode & ENABLE_PROCESSED_OUTPUT) != 0,
        virtual_terminal_processing: (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0,
    }
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
