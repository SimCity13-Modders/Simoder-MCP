#![allow(unsafe_code)]

//! Safe RAII-guarded Win32 inspection and window-capture primitives for [`super::LiveHostBackend`].
//!
//! Operates in-process (`x86` and `x86_64` compatible) inside `SimCity.exe` using `kernel32`, `user32`,
//! and `gdi32` entrypoints with compile-time ABI struct size assertions and deterministic handle cleanup.

use std::ffi::c_void;
use std::io::Cursor;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

type Handle = *mut c_void;
type Hwnd = *mut c_void;
type Hdc = *mut c_void;
type Hgdiobj = *mut c_void;
type Hbitmap = *mut c_void;

const INVALID_HANDLE_VALUE_ADDR: usize = !0usize;
const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
const MEM_COMMIT: u32 = 0x1000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;
const DIB_RGB_COLORS: u32 = 0;
const BI_RGB: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
const PW_RENDERFULLCONTENT: u32 = 2;
/// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`; negative values are valid context handles.
const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
/// `GW_HWNDPREV`: the next window above this one in z-order, used for occlusion checks.
const GW_HWNDPREV: u32 = 3;
const WM_CLOSE: u32 = 0x0010;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const MK_LBUTTON: usize = 0x0001;
const DEV_CONSOLE_TITLE: &str = "Simoder Developer Console";

/// Virtual-key constants mapped from allowlisted MCP keys and building rotation shortcuts.
pub const VK_RETURN: u16 = 0x0D;
/// Escape virtual key.
pub const VK_ESCAPE: u16 = 0x1B;
/// Spacebar virtual key.
pub const VK_SPACE: u16 = 0x20;
/// Comma key (`','` — rotate building counter-clockwise in SimCity).
pub const VK_OEM_COMMA: u16 = 0xBC;
/// Period key (`'.'` — rotate building clockwise in SimCity).
pub const VK_OEM_PERIOD: u16 = 0xBE;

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
    /// Win32 window class used to distinguish the game from auxiliary windows.
    pub class_name: String,
    /// Outer window left screen coordinate.
    pub left: i32,
    /// Outer window top screen coordinate.
    pub top: i32,
    /// Outer window width in pixels.
    pub width: i32,
    /// Outer window height in pixels.
    pub height: i32,
    /// Client area screen left coordinate.
    pub client_left: i32,
    /// Client area screen top coordinate.
    pub client_top: i32,
    /// Client area width in pixels.
    pub client_width: i32,
    /// Client area height in pixels.
    pub client_height: i32,
    /// True when this window currently holds foreground focus.
    pub is_foreground: bool,
}

#[repr(C)]
struct ModuleEntry32W {
    dw_size: u32,
    th32_module_id: u32,
    th32_process_id: u32,
    glbl_cnt_usage: u32,
    proc_cnt_usage: u32,
    mod_base_addr: *mut u8,
    mod_base_size: u32,
    h_module: Handle,
    sz_module: [u16; 256],
    sz_exe_path: [u16; 260],
}

#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<ModuleEntry32W>() == 1064);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ModuleEntry32W>() == 1080);

#[repr(C)]
struct MemoryBasicInformation {
    base_address: usize,
    allocation_base: usize,
    allocation_protect: u32,
    #[cfg(target_pointer_width = "64")]
    partition_id: u32,
    region_size: usize,
    state: u32,
    protect: u32,
    type_: u32,
}

#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<MemoryBasicInformation>() == 28);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<MemoryBasicInformation>() == 48);

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

const _: () = assert!(size_of::<BitmapInfoHeader>() == 40);

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct BitmapInfo {
    bmi_header: BitmapInfoHeader,
    bmi_colors: [u32; 1],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> Handle;
    fn Module32FirstW(h_snapshot: Handle, lpme: *mut ModuleEntry32W) -> i32;
    fn Module32NextW(h_snapshot: Handle, lpme: *mut ModuleEntry32W) -> i32;
    fn CloseHandle(h_object: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn ReadProcessMemory(
        h_process: Handle,
        lp_base_address: *const c_void,
        lp_buffer: *mut c_void,
        n_size: usize,
        lp_number_of_bytes_read: *mut usize,
    ) -> i32;
    fn VirtualQuery(
        lp_address: *const c_void,
        lp_buffer: *mut MemoryBasicInformation,
        dw_length: usize,
    ) -> usize;
    fn GetLastError() -> u32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: Handle,
    ) -> Handle;
    fn GetConsoleMode(h_console_handle: Handle, lp_mode: *mut u32) -> i32;
}

type EnumWindowsProc = unsafe extern "system" fn(hwnd: Hwnd, lparam: isize) -> i32;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(lp_enum_func: EnumWindowsProc, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, lpdw_process_id: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: Hwnd) -> i32;
    fn GetWindowRect(hwnd: Hwnd, lp_rect: *mut Rect) -> i32;
    fn GetClientRect(hwnd: Hwnd, lp_rect: *mut Rect) -> i32;
    fn ClientToScreen(hwnd: Hwnd, lp_point: *mut Point) -> i32;
    fn GetWindowTextW(hwnd: Hwnd, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn GetClassNameW(hwnd: Hwnd, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn GetWindow(hwnd: Hwnd, cmd: u32) -> Hwnd;
    fn GetDC(hwnd: Hwnd) -> Hdc;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn GetWindowDC(hwnd: Hwnd) -> Hdc;
    fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
    fn PrintWindow(hwnd: Hwnd, hdc_blt: Hdc, n_flags: u32) -> i32;
    fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
    fn DeleteDC(hdc: Hdc) -> i32;
    fn CreateDIBSection(
        hdc: Hdc,
        pbmi: *const BitmapInfo,
        usage: u32,
        ppv_bits: *mut *mut c_void,
        h_section: Handle,
        offset: u32,
    ) -> Hbitmap;
    fn SelectObject(hdc: Hdc, h: Hgdiobj) -> Hgdiobj;
    fn DeleteObject(ho: Hgdiobj) -> i32;
    fn BitBlt(
        hdc: Hdc,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        hdc_src: Hdc,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    fn GdiFlush() -> i32;
}

struct OwnedHandle(Handle);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 as usize != INVALID_HANDLE_VALUE_ADDR {
            // SAFETY: Valid Win32 handle owned by this guard.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct WindowDcGuard(Hwnd, Hdc);
impl Drop for WindowDcGuard {
    fn drop(&mut self) {
        if !self.1.is_null() {
            // SAFETY: `GetWindowDC` handle paired with its exact window handle.
            unsafe {
                let _ = ReleaseDC(self.0, self.1);
            }
        }
    }
}

struct MemDcGuard(Hdc);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Memory DC created via `CreateCompatibleDC`.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct GdiObjectGuard(Hgdiobj);
impl Drop for GdiObjectGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: GDI HBITMAP created via `CreateDIBSection` and unselected before drop.
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

/// Enumerate all loaded PE modules in `pid` via Win32 Toolhelp32 snapshots.
pub fn enumerate_process_modules(pid: u32) -> Result<Vec<LiveModuleInfo>, String> {
    // SAFETY: Standard Win32 module snapshot for `pid`.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if raw.is_null() || raw as usize == INVALID_HANDLE_VALUE_ADDR {
        // SAFETY: Query immediately after failure.
        let err = unsafe { GetLastError() };
        return Err(format!("CreateToolhelp32Snapshot failed (win32={err})"));
    }
    let snapshot = OwnedHandle(raw);

    // SAFETY: Properly sized `ModuleEntry32W` initialized with zeroed memory + `dw_size`.
    let mut entry: ModuleEntry32W = unsafe { zeroed() };
    entry.dw_size = size_of::<ModuleEntry32W>() as u32;

    let mut modules = Vec::new();
    // SAFETY: Valid snapshot handle and `ModuleEntry32W`.
    if unsafe { Module32FirstW(snapshot.0, &mut entry) } == 0 {
        return Ok(modules);
    }

    loop {
        modules.push(LiveModuleInfo {
            name: utf16_z_to_string(&entry.sz_module),
            path: utf16_z_to_string(&entry.sz_exe_path),
            base_address: entry.mod_base_addr as usize,
            image_size: entry.mod_base_size,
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
        // SAFETY: Valid output `MemoryBasicInformation` passed to `VirtualQuery`.
        let mut mbi: MemoryBasicInformation = unsafe { zeroed() };
        // SAFETY: `VirtualQuery` safely queries page state in the current process without faulting.
        let queried = unsafe {
            VirtualQuery(
                cursor as *const c_void,
                &mut mbi,
                size_of::<MemoryBasicInformation>(),
            )
        };
        if queried == 0 || mbi.region_size == 0 {
            return Err(format!("VirtualQuery failed at 0x{cursor:X}"));
        }
        if mbi.state != MEM_COMMIT || (mbi.protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0 {
            return Err(format!(
                "address range around 0x{cursor:X} is uncommitted or non-readable (state={:#x}, protect={:#x})",
                mbi.state, mbi.protect
            ));
        }
        let region_end = mbi.base_address.saturating_add(mbi.region_size);
        if region_end <= cursor {
            break;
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

    unsafe extern "system" fn callback(hwnd: Hwnd, lparam: isize) -> i32 {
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

        let mut wr = Rect::default();
        // SAFETY: Query outer window rect.
        if unsafe { GetWindowRect(hwnd, &mut wr) } == 0 {
            return 1;
        }
        let width = wr.right - wr.left;
        let height = wr.bottom - wr.top;
        if width <= 0 || height <= 0 {
            return 1;
        }

        let mut cr = Rect::default();
        // SAFETY: Query client rect.
        let _ = unsafe { GetClientRect(hwnd, &mut cr) };
        let mut client_pt = Point { x: 0, y: 0 };
        // SAFETY: Translate client (0,0) to screen coordinates.
        let _ = unsafe { ClientToScreen(hwnd, &mut client_pt) };

        let mut title_buf = [0u16; 256];
        // SAFETY: Read window title up to 255 UTF-16 code units.
        let title_len =
            unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
        let title = if title_len > 0 {
            String::from_utf16_lossy(&title_buf[..title_len as usize])
        } else {
            String::new()
        };

        let mut class_buf = [0u16; 256];
        // SAFETY: The buffer is writable and hwnd is supplied by EnumWindows.
        let class_len = unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32) };
        let class_name = if class_len > 0 {
            String::from_utf16_lossy(&class_buf[..class_len as usize])
        } else {
            String::new()
        };
        let hwnd_val = hwnd as usize;
        state.windows.push(LiveWindowInfo {
            handle: hwnd_val,
            process_id: pid,
            title,
            class_name,
            left: wr.left,
            top: wr.top,
            width,
            height,
            client_left: client_pt.x,
            client_top: client_pt.y,
            client_width: (cr.right - cr.left).max(1),
            client_height: (cr.bottom - cr.top).max(1),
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
        let _ = EnumWindows(callback, &mut state as *mut EnumState as isize);
    }
    state.windows
}

/// Capture either the primary game window (`target = "auto"`) or `"Simoder Developer Console"`
/// (`target = "console"`) owned by `pid` into base64-encoded PNG pixels.
pub fn capture_process_window_for_target(
    pid: u32,
    target: &str,
) -> Result<(LiveWindowInfo, String), String> {
    let win = select_window_for_target(pid, target)?;
    let png_base64 = capture_hwnd_png(&win)?;
    Ok((win, png_base64))
}

/// Resolve an explicitly named window owned by the game process.
pub fn select_window_for_target(pid: u32, target: &str) -> Result<LiveWindowInfo, String> {
    if target.eq_ignore_ascii_case("console") {
        select_console_window(pid)
    } else if target.eq_ignore_ascii_case("simcity") {
        select_game_window(pid)
    } else if target.eq_ignore_ascii_case("auto") {
        select_primary_window(pid)
    } else {
        Err("target must be auto, simcity, or console".into())
    }
}

/// Select the uniquely identified game canvas, never an auxiliary window.
pub fn select_game_window(pid: u32) -> Result<LiveWindowInfo, String> {
    select_game_window_from(list_process_windows(pid), pid)
}

/// Reject missing or ambiguous game windows instead of selecting an unrelated window.
fn select_game_window_from(windows: Vec<LiveWindowInfo>, pid: u32) -> Result<LiveWindowInfo, String> {
    let mut candidates = windows.into_iter().filter(|window| window.class_name == "Canvas");
    let window = candidates.next().ok_or_else(|| format!("no visible game Canvas window found for pid {pid}"))?;
    if candidates.next().is_some() {
        return Err(format!("multiple game Canvas windows found for pid {pid}"));
    }
    Ok(window)
}

#[cfg(test)]
mod game_window_selection_tests {
    use super::{LiveWindowInfo, capture_failure, capture_is_black, select_game_window_from};

    /// @summary Alpha bytes alone cannot make an otherwise black capture usable.
    #[test]
    fn identifies_black_capture_by_color_channels() {
        assert!(capture_is_black(&[0, 0, 0, 255, 0, 0, 0, 0]));
        assert!(!capture_is_black(&[0, 0, 0, 255, 0, 1, 0, 0]));
    }

    /// @summary A capture failure names the geometry and every attempted method, so the report
    /// distinguishes an off-screen window from a rendering path that really returns black.
    #[test]
    fn capture_failure_reports_geometry_and_probes() {
        let probes = vec!["print_full=black".to_string(), "screen=skipped(not_foreground_or_offscreen)".to_string()];
        let message = capture_failure("only black pixels", &window(7, "Canvas", false), &probes);
        assert!(message.starts_with("only black pixels"));
        assert!(message.contains("window=100x100@0,0"));
        assert!(message.contains("print_full=black"));
        assert!(message.contains("screen=skipped(not_foreground_or_offscreen)"));
        assert!(message.contains("dpiAware=per-monitor-v2"));
    }

    /// @summary Capture an explicitly selected live game window for visual validation.
    #[test]
    #[ignore = "requires a running foreground game and explicit output path"]
    fn captures_live_game_window() {
        use base64::Engine;
        let pid = std::env::var("SIMODER_CAPTURE_TEST_PID").unwrap().parse().unwrap();
        let output = std::env::var_os("SIMODER_CAPTURE_TEST_OUTPUT").unwrap();
        let (_, png) = super::capture_process_window_for_target(pid, "simcity").unwrap();
        std::fs::write(output, base64::engine::general_purpose::STANDARD.decode(png).unwrap()).unwrap();
    }

    /// Construct a window observation for safe target-selection tests.
    fn window(handle: usize, class_name: &str, foreground: bool) -> LiveWindowInfo {
        LiveWindowInfo {
            handle, process_id: 42, title: String::new(), class_name: class_name.into(),
            left: 0, top: 0, width: 100, height: 100, client_left: 0, client_top: 0,
            client_width: 100, client_height: 100, is_foreground: foreground,
        }
    }

    #[test]
    fn selects_canvas_even_when_gallery_is_foreground() {
        let windows = vec![window(1, "Canvas", false), window(2, "tao window", true)];
        assert_eq!(select_game_window_from(windows, 42).unwrap().handle, 1);
    }

    #[test]
    fn rejects_missing_or_ambiguous_canvas() {
        assert!(select_game_window_from(vec![window(2, "tao window", true)], 42).is_err());
        assert!(select_game_window_from(vec![window(1, "Canvas", false), window(2, "Canvas", true)], 42).is_err());
    }
}

/// Select the visible `"Simoder Developer Console"` window owned by `pid`.
pub fn select_console_window(pid: u32) -> Result<LiveWindowInfo, String> {
    list_process_windows(pid)
        .into_iter()
        .find(|w| w.title.eq_ignore_ascii_case(DEV_CONSOLE_TITLE))
        .ok_or_else(|| format!("no visible '{DEV_CONSOLE_TITLE}' window found for pid {pid}"))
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
    const GENERIC_READ_WRITE: u32 = 0x8000_0000 | 0x4000_0000;
    const FILE_SHARE_READ_WRITE: u32 = 0x0000_0001 | 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    let conout: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    // SAFETY: `conout` is null-terminated UTF-16; returned handle is checked and closed below.
    let handle = unsafe {
        CreateFileW(
            conout.as_ptr(),
            GENERIC_READ_WRITE,
            FILE_SHARE_READ_WRITE,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle.is_null() || handle as usize == INVALID_HANDLE_VALUE_ADDR {
        return ConsoleModeDiagnostics {
            attached: false,
            mode: 0,
            processed_output: false,
            virtual_terminal_processing: false,
        };
    }
    let mut mode: u32 = 0;
    // SAFETY: `handle` is a valid open `CONOUT$` handle and `mode` points to initialized stack storage.
    let ok = unsafe { GetConsoleMode(handle, &mut mode) } != 0;
    // SAFETY: `handle` was opened by `CreateFileW` above and is closed once here.
    unsafe {
        let _ = CloseHandle(handle);
    }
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

/// Select the primary visible `SimCity` window owned by `pid` (excluding the developer console).
pub fn select_primary_window(pid: u32) -> Result<LiveWindowInfo, String> {
    let mut windows: Vec<LiveWindowInfo> = list_process_windows(pid)
        .into_iter()
        .filter(|w| !w.title.eq_ignore_ascii_case(DEV_CONSOLE_TITLE))
        .collect();
    if windows.is_empty() {
        windows = list_process_windows(pid);
    }
    if windows.is_empty() {
        return Err(format!("no visible top-level window found for pid {pid}"));
    }
    windows.sort_by_key(|w| {
        let area = (w.width.max(0) as i64) * (w.height.max(0) as i64);
        (w.is_foreground, area)
    });
    Ok(windows.pop().expect("non-empty verified"))
}

fn verify_owned_hwnd(pid: u32, hwnd_val: usize) -> Result<LiveWindowInfo, String> {
    list_process_windows(pid)
        .into_iter()
        .find(|w| w.handle == hwnd_val && !w.title.eq_ignore_ascii_case(DEV_CONSOLE_TITLE))
        .ok_or_else(|| format!("window handle {hwnd_val} is no longer active for pid {pid}"))
}

fn pack_lparam(x: i32, y: i32) -> isize {
    (((y as i16 as u16 as u32) << 16) | (x as i16 as u16 as u32)) as isize
}

fn norm_to_client_coords(win: &LiveWindowInfo, norm_x: f64, norm_y: f64) -> (i32, i32) {
    let max_x = (win.client_width - 1).max(0) as f64;
    let max_y = (win.client_height - 1).max(0) as f64;
    let cx = (norm_x.clamp(0.0, 1.0) * max_x).round() as i32;
    let cy = (norm_y.clamp(0.0, 1.0) * max_y).round() as i32;
    (cx, cy)
}

/// Post a left mouse click at `(norm_x, norm_y)` within the verified client area of `hwnd_val`.
pub fn send_client_click(
    pid: u32,
    hwnd_val: usize,
    norm_x: f64,
    norm_y: f64,
) -> Result<(i32, i32), String> {
    let win = verify_owned_hwnd(pid, hwnd_val)?;
    let (cx, cy) = norm_to_client_coords(&win, norm_x, norm_y);
    let lp = pack_lparam(cx, cy);
    let hwnd = win.handle as Hwnd;
    // SAFETY: Verified live top-level window owned by our PID.
    unsafe {
        if PostMessageW(hwnd, WM_MOUSEMOVE, 0, lp) == 0 {
            return Err("PostMessageW(WM_MOUSEMOVE) failed before mouse-down".into());
        }
        if PostMessageW(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, lp) == 0 {
            return Err("PostMessageW(WM_LBUTTONDOWN) failed".into());
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(40));
    // SAFETY: Paired mouse-up on verified HWND.
    unsafe {
        if PostMessageW(hwnd, WM_LBUTTONUP, 0, lp) == 0 {
            return Err("mouse-down was queued but mouse-up failed; input outcome is unknown".into());
        }
    }
    Ok((cx, cy))
}

/// Post a smooth interpolated left-button drag across the verified client area (`steps` in `4..=40`).
#[allow(clippy::too_many_arguments)]
/// Start and end client coordinate pair for mouse drag actions.
pub type DragCoordinates = ((i32, i32), (i32, i32));

pub fn send_client_drag(
    pid: u32,
    hwnd_val: usize,
    start_x: f64,
    start_y: f64,
    end_x: f64,
    end_y: f64,
    steps: u32,
) -> Result<DragCoordinates, String> {
    let win = verify_owned_hwnd(pid, hwnd_val)?;
    let (sx, sy) = norm_to_client_coords(&win, start_x, start_y);
    let (ex, ey) = norm_to_client_coords(&win, end_x, end_y);
    let steps = steps.clamp(4, 40);
    let hwnd = win.handle as Hwnd;
    let start_lp = pack_lparam(sx, sy);

    // SAFETY: Verified live top-level window owned by our PID.
    unsafe {
        if PostMessageW(hwnd, WM_MOUSEMOVE, 0, start_lp) == 0 {
            return Err("PostMessageW(WM_MOUSEMOVE) failed before drag".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        if PostMessageW(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, start_lp) == 0 {
            return Err("PostMessageW(WM_LBUTTONDOWN) failed".into());
        }
    }

    let mut move_failed = false;
    for idx in 1..=steps {
        let t = (idx as f64) / (steps as f64);
        let mx = ((sx as f64) + ((ex - sx) as f64) * t).round() as i32;
        let my = ((sy as f64) + ((ey - sy) as f64) * t).round() as i32;
        let lp = pack_lparam(mx, my);
        // SAFETY: Interpolated drag move with `MK_LBUTTON`.
        unsafe {
            if PostMessageW(hwnd, WM_MOUSEMOVE, MK_LBUTTON, lp) == 0 {
                move_failed = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(18));
    }

    let end_lp = pack_lparam(ex, ey);
    // SAFETY: Paired mouse-up on verified HWND.
    unsafe {
        if PostMessageW(hwnd, WM_LBUTTONUP, 0, end_lp) == 0 {
            return Err("drag started but mouse-up failed; input outcome is unknown".into());
        }
    }
    if move_failed {
        return Err("drag move failed after mouse-down; mouse-up was queued and outcome is unknown".into());
    }
    Ok(((sx, sy), (ex, ey)))
}

/// Post a key press/release (`WM_KEYDOWN` + `WM_KEYUP`) for virtual key `vk` to the verified game window.
pub fn send_window_key(pid: u32, hwnd_val: usize, vk: u16) -> Result<(), String> {
    let win = verify_owned_hwnd(pid, hwnd_val)?;
    let hwnd = win.handle as Hwnd;
    // SAFETY: Verified live top-level window owned by our PID.
    unsafe {
        if PostMessageW(hwnd, WM_KEYDOWN, usize::from(vk), 0) == 0 {
            return Err("PostMessageW(WM_KEYDOWN) failed".into());
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(25));
    // SAFETY: Paired key-up on verified HWND.
    unsafe {
        if PostMessageW(hwnd, WM_KEYUP, usize::from(vk), 0) == 0 {
            return Err("key-down was queued but key-up failed; input outcome is unknown".into());
        }
    }
    Ok(())
}

/// @summary Detect a capture whose RGB channels contain no visible pixel information.
fn capture_is_black(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>().0.iter().all(|pixel| pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0)
}

/// @summary Revalidate the foreground game's owner and exact window rectangle around a screen capture.
fn foreground_window_matches(win: &LiveWindowInfo) -> bool {
    let hwnd = win.handle as Hwnd;
    let mut rect = Rect::default();
    let mut pid = 0;
    // SAFETY: The pointers address writable stack values and the HWND is only queried.
    unsafe {
        GetForegroundWindow() == hwnd && IsWindowVisible(hwnd) != 0
            && GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid == win.process_id
            && GetWindowRect(hwnd, &mut rect) != 0
            && rect.left == win.left && rect.top == win.top
            && rect.right.checked_sub(rect.left) == Some(win.width)
            && rect.bottom.checked_sub(rect.top) == Some(win.height)
    }
}

/// @summary Make this process per-monitor DPI aware once, so every window rectangle, screen
/// metric and capture buffer uses physical pixels on a scaled display.
///
/// A DPI-unaware process is served virtualized rectangles for windows owned by an aware process
/// such as the game, so a capture sized from `GetWindowRect` samples the wrong area of the swap
/// chain and can come back black while the game is visibly rendering. `SetProcessDpiAwarenessContext`
/// fails with `ERROR_ACCESS_DENIED` when the context was already set (for example by a host
/// manifest), which is not an error here; the older `SetProcessDPIAware` is the fallback for a
/// system that does not know the v2 context.
fn ensure_dpi_awareness() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: Both calls only raise this process's DPI awareness; the previous awareness
        // stays in effect when a call fails, so a failure only forfeits the sharper mapping.
        unsafe {
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
                let _ = SetProcessDPIAware();
            }
        }
    });
}

/// @summary Describe a capture failure with the geometry and every attempted method, so a report
/// says which path produced black pixels instead of only that the image was black.
fn capture_failure(reason: &str, win: &LiveWindowInfo, probes: &[String]) -> String {
    // SAFETY: `GetSystemMetrics` only reads primary-screen metrics and has no side effects.
    let (screen_w, screen_h) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    format!(
        "{reason} [window={}x{}@{},{} screen={screen_w}x{screen_h} dpiAware=per-monitor-v2 probes={}]",
        win.width,
        win.height,
        win.left,
        win.top,
        probes.join(","),
    )
}

/// @summary Report the visible windows stacked above `win` whose rectangle overlaps it.
///
/// A window-DC read returns black for the game's Direct3D swap chain, so the capture falls back to
/// reading the screen rectangle the game occupies. That works without taking focus — an agent must
/// not steal the user's foreground window — but it would record whatever covers the rectangle. This
/// walk decides whether the rectangle is actually visible: a clean capture is only claimed when no
/// visible window above the game overlaps it.
///
/// @return Titles of up to eight overlapping windows, empty when the game's rectangle is uncovered.
fn blocking_windows_above(win: &LiveWindowInfo) -> Vec<String> {
    let target = win.handle as Hwnd;
    let mut out = Vec::new();
    // SAFETY: The z-order walk only queries window state and stops at the top of the z-order.
    let mut cursor = unsafe { GetWindow(target, GW_HWNDPREV) };
    while !cursor.is_null() && out.len() < 8 {
        let mut rect = Rect::default();
        // SAFETY: Both calls only read the window; an invalid handle only yields zero.
        let visible = unsafe { IsWindowVisible(cursor) != 0 && GetWindowRect(cursor, &mut rect) != 0 };
        if visible && rectangles_overlap(rect.left, rect.top, rect.right, rect.bottom, win) {
            let mut buffer = [0u16; 128];
            // SAFETY: `buffer` has room for 128 UTF-16 units and the call writes at most that many.
            let len = unsafe { GetWindowTextW(cursor, buffer.as_mut_ptr(), 128) }.max(0) as usize;
            out.push(utf16_z_to_string(&buffer[..len.min(buffer.len())]));
        }
        // SAFETY: Continues the same z-order walk towards the topmost window.
        cursor = unsafe { GetWindow(cursor, GW_HWNDPREV) };
    }
    out
}

/// @summary Whether an absolute rectangle intersects the window's rectangle.
fn rectangles_overlap(left: i32, top: i32, right: i32, bottom: i32, win: &LiveWindowInfo) -> bool {
    let win_right = win.left.saturating_add(win.width);
    let win_bottom = win.top.saturating_add(win.height);
    left < win_right && win.left < right && top < win_bottom && win.top < bottom
}

fn capture_hwnd_png(win: &LiveWindowInfo) -> Result<String, String> {
    ensure_dpi_awareness();
    let hwnd = win.handle as Hwnd;
    let w = win.width.clamp(1, 8192);
    let h = win.height.clamp(1, 8192);

    // SAFETY: Acquire window DC paired with `WindowDcGuard`.
    let hdc_win = unsafe { GetWindowDC(hwnd) };
    if hdc_win.is_null() {
        return Err("GetWindowDC returned null".into());
    }
    let _win_guard = WindowDcGuard(hwnd, hdc_win);

    // SAFETY: Create compatible memory DC paired with `MemDcGuard`.
    let hdc_mem = unsafe { CreateCompatibleDC(hdc_win) };
    if hdc_mem.is_null() {
        return Err("CreateCompatibleDC returned null".into());
    }
    let _mem_guard = MemDcGuard(hdc_mem);

    let bmi = BitmapInfo {
        bmi_header: BitmapInfoHeader {
            bi_size: size_of::<BitmapInfoHeader>() as u32,
            bi_width: w,
            bi_height: -h, // Negative height = top-down DIB origin at top-left.
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            ..Default::default()
        },
        bmi_colors: [0],
    };

    let mut bits_ptr: *mut c_void = null_mut();
    // SAFETY: Allocates 32-bit top-down DIB buffer valid until `hbm` is deleted.
    let hbm = unsafe {
        CreateDIBSection(
            hdc_win,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            null_mut(),
            0,
        )
    };
    if hbm.is_null() || bits_ptr.is_null() {
        return Err("CreateDIBSection failed".into());
    }
    let _bm_guard = GdiObjectGuard(hbm as Hgdiobj);

    // SAFETY: Select DIB into compatible memory DC, restore old bitmap before deleting `_bm_guard`.
    let prev_obj = unsafe { SelectObject(hdc_mem, hbm as Hgdiobj) };
    let pixel_count = (w as usize) * (h as usize);
    let mut printed = false;
    let mut visible = false;
    let mut probes: Vec<String> = Vec::new();
    for method in 0..3 {
        let name = match method {
            0 => "print_full",
            1 => "print_border",
            _ => "window_blt",
        };
        // SAFETY: The DIB is selected into a valid memory DC; the window DC remains live.
        let succeeded = unsafe {
            match method {
                0 => PrintWindow(hwnd, hdc_mem, PW_RENDERFULLCONTENT) != 0,
                1 => PrintWindow(hwnd, hdc_mem, 0) != 0,
                _ => BitBlt(hdc_mem, 0, 0, w, h, hdc_win, 0, 0, SRCCOPY) != 0,
            }
        };
        if succeeded {
            printed = true;
            // SAFETY: Flush drawing before inspecting the DIB, which is valid until its guard drops.
            unsafe { GdiFlush(); }
            let pixels = unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, pixel_count * 4) };
            let black = capture_is_black(pixels);
            probes.push(format!("{name}={}", if black { "black" } else { "ok" }));
            if !black {
                visible = true;
                break;
            }
        } else {
            probes.push(format!("{name}=failed"));
        }
    }
    if !visible {
        // SAFETY: Query visibility and primary-screen dimensions before using the screen DC.
        let on_screen = unsafe {
            IsWindowVisible(hwnd) != 0 && win.left >= 0 && win.top >= 0
                && win.left.checked_add(w).is_some_and(|right| right <= GetSystemMetrics(0))
                && win.top.checked_add(h).is_some_and(|bottom| bottom <= GetSystemMetrics(1))
        };
        if !on_screen {
            probes.push("screen=skipped(offscreen_or_hidden)".to_string());
        } else {
            // Capture never takes focus: the user keeps their foreground window. The rectangle is
            // only trusted when no visible window above the game overlaps it, so a covered window
            // yields a reported reason instead of an image of somebody else's window.
            let blocking = blocking_windows_above(win);
            if !blocking.is_empty() {
                probes.push(format!("screen=covered({})", blocking.join("|")));
            } else {
                let mut rect = Rect::default();
                // SAFETY: The read only queries the window rectangle.
                let unchanged = unsafe {
                    GetWindowRect(hwnd, &mut rect) != 0
                        && rect.left == win.left && rect.top == win.top
                        && rect.right.checked_sub(rect.left) == Some(win.width)
                        && rect.bottom.checked_sub(rect.top) == Some(win.height)
                };
                probes.push(format!("foreground={}", foreground_window_matches(win)));
                if !unchanged {
                    probes.push("screen=skipped(window_geometry_changed)".to_string());
                } else {
                    // SAFETY: A null HWND requests the screen DC and is paired with ReleaseDC(NULL, ...).
                    let screen_dc = unsafe { GetDC(null_mut()) };
                    if screen_dc.is_null() {
                        probes.push("screen=no_dc".to_string());
                    } else {
                        let _screen_guard = WindowDcGuard(null_mut(), screen_dc);
                        // SAFETY: Both DCs are valid; source coordinates are within the primary screen.
                        let succeeded = unsafe { BitBlt(hdc_mem, 0, 0, w, h, screen_dc, win.left, win.top, SRCCOPY) != 0 };
                        unsafe { GdiFlush(); }
                        // SAFETY: The DIB remains allocated and selected until the guards are dropped.
                        let pixels = unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, pixel_count * 4) };
                        if succeeded && !capture_is_black(pixels) {
                            visible = true;
                            printed = true;
                            probes.push("screen=ok".to_string());
                        } else {
                            probes.push(format!("screen={}", if succeeded { "black" } else { "failed" }));
                        }
                    }
                }
            }
        }
    }
    // SAFETY: Flush GDI drawing commands and unselect our bitmap.
    unsafe {
        let _ = GdiFlush();
        let _ = SelectObject(hdc_mem, prev_obj);
    }
    if !printed {
        return Err(capture_failure(
            "PrintWindow and BitBlt both failed capturing the game window",
            win,
            &probes,
        ));
    }
    if !visible {
        return Err(capture_failure(
            "Window capture returned only black pixels; a visible game image could not be verified",
            win,
            &probes,
        ));
    }

    // SAFETY: `bits_ptr` points to `w * h * 4` bytes owned by live `hbm` until `_bm_guard` drops.
    let bgra = unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, pixel_count * 4) };
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    let (chunks, _) = bgra.as_chunks::<4>();
    for px in chunks {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut png_bytes), w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header encode error: {e}"))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| format!("PNG pixel encode error: {e}"))?;
    }

    Ok(BASE64_STANDARD.encode(&png_bytes))
}

/// Request graceful closure of a window via `WM_CLOSE`.
pub fn post_close_window(hwnd: usize) -> bool {
    if hwnd == 0 {
        return false;
    }
    // SAFETY: Posts nonblocking `WM_CLOSE` message to top-level process window.
    unsafe { PostMessageW(hwnd as Hwnd, WM_CLOSE, 0, 0) != 0 }
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
