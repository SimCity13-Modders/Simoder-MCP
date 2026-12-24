#![allow(unsafe_code)]

//! Isolated Win32 boundary for the DevTools-side autonomy programs.
//!
//! This module owns every `unsafe` operation in the crate: read-only activation sampling
//! (foreground window, cursor, last input tick, process and window inventories), one URI launch
//! through `ShellExecuteW`, and the low-level input hooks used by the independent observer. No
//! desktop capture, no cursor move, no activation call and no input injection exists here; the
//! process-wide input hooks only record the events the session already produced.

use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EnumWindows, GetCursorPos, GetForegroundWindow,
    GetWindowTextW, GetWindowThreadProcessId, HC_ACTION, IsIconic, IsWindowVisible,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_REMOVE, PeekMessageW,
    SW_SHOWNORMAL, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::report::{
    ActivationSnapshot, CursorSnapshot, InputEvent, ProcessSnapshot, WindowObservation,
    WindowSnapshot,
};

/// Win32 tick value reported when `GetTickCount` is unavailable.
const UNKNOWN_TICK: u32 = 0;

/// Process-level flag that stops the hook thread's message pump.
static HOOK_STOP: AtomicBool = AtomicBool::new(false);

/// Input events recorded by the process-wide low-level hooks.
static HOOK_EVENTS: Mutex<Vec<InputEvent>> = Mutex::new(Vec::new());

/// Owned Win32 handle closed exactly once on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: valid handle owned by this guard and closed exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Decode a NUL-terminated UTF-16 buffer.
fn utf16_z(buffer: &[u16]) -> String {
    let length = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..length])
}

/// Encode a string as a NUL-terminated UTF-16 vector.
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Read the title of one window; an untitled window yields an empty string.
fn window_title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    // SAFETY: `hwnd` is a live window handle from the current desktop and the buffer is valid
    // writable storage for its declared length.
    let length = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buffer[..length as usize])
    }
}

/// Describe the current foreground window, or `None` when no window holds foreground focus.
fn foreground_window() -> Option<WindowSnapshot> {
    // SAFETY: `GetForegroundWindow` returns the current desktop foreground window or null.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let mut process_id = 0u32;
    // SAFETY: `hwnd` came from `GetForegroundWindow`; `process_id` is writable storage.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, &mut process_id);
    }
    Some(WindowSnapshot {
        handle: hwnd as usize as u64,
        process_id,
        title: window_title(hwnd),
    })
}

/// Sample the cursor position; an unreadable position reports the origin.
fn cursor_position() -> CursorSnapshot {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` is writable storage for one screen coordinate pair.
    let read = unsafe { GetCursorPos(&mut point) };
    if read == 0 {
        CursorSnapshot { x: 0, y: 0 }
    } else {
        CursorSnapshot {
            x: point.x,
            y: point.y,
        }
    }
}

/// Read the session's most recent input tick, or `UNKNOWN_TICK` when unavailable.
fn last_input_tick() -> u32 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is writable storage and declares its own size.
    let read = unsafe { GetLastInputInfo(&mut info) };
    if read == 0 { UNKNOWN_TICK } else { info.dwTime }
}

/// Read one process image path without requiring a handle with more than query rights.
fn process_executable(process_id: u32) -> Option<String> {
    // SAFETY: `OpenProcess` is called with the minimal query right; the returned handle is owned.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return None;
    }
    let handle = OwnedHandle(raw);
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the handle is open with query rights and `buffer`/`length` describe writable storage.
    let read = unsafe { QueryFullProcessImageNameW(handle.0, 0, buffer.as_mut_ptr(), &mut length) };
    if read == 0 || length == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

/// Enumerate every running process image name and identifier.
fn all_processes() -> Vec<ProcessSnapshot> {
    // SAFETY: process snapshot has no preconditions and the handle is owned.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let snapshot = OwnedHandle(raw);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: valid snapshot handle and initialized entry structure.
    if unsafe { Process32FirstW(snapshot.0, &mut entry) } == 0 {
        return Vec::new();
    }
    let mut processes = Vec::new();
    loop {
        let name = utf16_z(&entry.szExeFile);
        let process_id = entry.th32ProcessID;
        if !name.is_empty() {
            processes.push(ProcessSnapshot {
                executable: None,
                name,
                process_id,
            });
        }
        // SAFETY: advances the Toolhelp32 iterator over the remaining processes.
        if unsafe { Process32NextW(snapshot.0, &mut entry) } == 0 {
            break;
        }
    }
    processes
}

/// Enumerate the running processes whose image names equal one of `names` (case-insensitive).
pub fn processes_named(names: &[&str]) -> Vec<ProcessSnapshot> {
    all_processes()
        .into_iter()
        .filter(|process| {
            names
                .iter()
                .any(|name| process.name.eq_ignore_ascii_case(name))
        })
        .map(|mut process| {
            process.executable = process_executable(process.process_id);
            process
        })
        .collect()
}

/// Map an image name back to its process identifier for a currently running process.
pub fn process_named_one(name: &str) -> Option<ProcessSnapshot> {
    processes_named(&[name]).into_iter().next()
}

/// Read a process image name by identifier for report attribution.
pub fn image_name(process_id: u32) -> Option<String> {
    all_processes()
        .into_iter()
        .find(|process| process.process_id == process_id)
        .map(|process| process.name)
}

/// Sample foreground window, cursor and last input tick without activating or capturing anything.
pub fn sample_activation() -> ActivationSnapshot {
    ActivationSnapshot {
        foreground: foreground_window(),
        cursor: cursor_position(),
        last_input_tick: last_input_tick(),
    }
}

/// Enumerate the visible top-level windows of one process.
pub fn process_windows(process_id: u32) -> Vec<WindowObservation> {
    struct EnumState {
        process_id: u32,
        foreground: u64,
        windows: Vec<WindowObservation>,
    }

    /// Collect one visible top-level window owned by the target process.
    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` points at the `EnumState` living on `process_windows`' stack for the
        // whole synchronous `EnumWindows` call.
        let state = unsafe { &mut *(lparam as *mut EnumState) };
        let mut owner = 0u32;
        // SAFETY: `hwnd` is provided by `EnumWindows`; `owner` is writable storage.
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &mut owner);
        }
        if owner != state.process_id {
            return 1;
        }
        let title = window_title(hwnd);
        if title.is_empty() {
            return 1;
        }
        // SAFETY: visibility/iconic state queries accept any valid window handle.
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        // SAFETY: same as above.
        let minimized = unsafe { IsIconic(hwnd) } != 0;
        state.windows.push(WindowObservation {
            process_id: owner,
            title,
            visible,
            minimized,
            foreground: hwnd as usize as u64 == state.foreground,
        });
        1
    }

    // SAFETY: `GetForegroundWindow` has no preconditions.
    let foreground = unsafe { GetForegroundWindow() } as usize as u64;
    let mut state = EnumState {
        process_id,
        foreground,
        windows: Vec::new(),
    };
    // SAFETY: `&mut state` remains valid for the duration of the synchronous enumeration.
    unsafe {
        let _ = EnumWindows(Some(callback), &mut state as *mut EnumState as isize);
    }
    state.windows
}

/// Ask the shell to open one URI (the EA App superlink) and return its `ShellExecuteW` code.
///
/// A return value of `32` or less is a Win32 error; anything above is success.
pub fn launch_uri(uri: &str) -> Result<i32, String> {
    let operation = wide("open");
    let target = wide(uri);
    // SAFETY: both strings are NUL-terminated UTF-16 buffers living for the call; `null` means
    // "no parent window", "no parameters" and "current directory".
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result as isize as i32;
    if code <= 32 {
        // SAFETY: query immediately after the failed call.
        let last_error = unsafe { GetLastError() };
        return Err(format!(
            "ShellExecuteW rejected the launch URI with code {code} (win32={last_error})"
        ));
    }
    Ok(code)
}

/// Process-wide low-level input hooks.
///
/// The hooks only record mouse and keyboard events that the session already produced; they never
/// inject, block or modify input. One session per process is supported.
pub struct InputHooks {
    thread: Option<JoinHandle<()>>,
}

impl InputHooks {
    /// Install the mouse and keyboard low-level hooks on a dedicated pumping thread.
    pub fn install() -> Result<Self, String> {
        if HOOK_STOP.swap(false, Ordering::SeqCst) {
            return Err("input hooks are already active in this process".into());
        }
        HOOK_EVENTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        let (sender, receiver) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("simoder-input-hooks".into())
            .spawn(move || hook_thread(sender))
            .map_err(|error| format!("spawn input hook thread: {error}"))?;
        match receiver.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                HOOK_STOP.store(true, Ordering::SeqCst);
                let _ = thread.join();
                Err(error)
            }
            Err(error) => {
                HOOK_STOP.store(true, Ordering::SeqCst);
                let _ = thread.join();
                Err(format!("input hooks did not report readiness: {error}"))
            }
        }
    }

    /// Snapshot every event recorded so far.
    pub fn recorded_events() -> Vec<InputEvent> {
        HOOK_EVENTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Drop for InputHooks {
    fn drop(&mut self) {
        HOOK_STOP.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Message-pump thread that owns both low-level hooks.
fn hook_thread(ready: std::sync::mpsc::Sender<Result<(), String>>) {
    // SAFETY: low-level hooks with a null module and thread id 0 observe the current desktop; the
    // returned handles are unhooked before this thread exits.
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), null_mut(), 0) };
    // SAFETY: same contract as the mouse hook.
    let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), null_mut(), 0) };
    if mouse.is_null() || keyboard.is_null() {
        // SAFETY: query immediately after the failed installation; unhook whichever succeeded.
        let last_error = unsafe { GetLastError() };
        if !mouse.is_null() {
            // SAFETY: `mouse` is a hook handle returned by this thread.
            unsafe {
                let _ = UnhookWindowsHookEx(mouse);
            }
        }
        if !keyboard.is_null() {
            // SAFETY: `keyboard` is a hook handle returned by this thread.
            unsafe {
                let _ = UnhookWindowsHookEx(keyboard);
            }
        }
        let _ = ready.send(Err(format!(
            "SetWindowsHookExW failed (win32={last_error}); install from an interactive desktop session"
        )));
        return;
    }
    let _ = ready.send(Ok(()));
    while !HOOK_STOP.load(Ordering::SeqCst) {
        let mut message = MSG::default();
        // SAFETY: the message structure is owned stack storage; the thread pumps its own queue so
        // the low-level hook callbacks are delivered.
        while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: standard message dispatch for this thread's queue.
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // SAFETY: both handles were returned by `SetWindowsHookExW` on this thread.
    unsafe {
        let _ = UnhookWindowsHookEx(mouse);
        let _ = UnhookWindowsHookEx(keyboard);
    }
}

/// Record one observed input event without blocking the hook callback.
fn record_event(event: InputEvent) {
    if let Ok(mut events) = HOOK_EVENTS.lock()
        && events.len() < 100_000
    {
        events.push(event);
    }
}

/// Map a mouse hook message to a stable report name.
fn mouse_event_name(message: u32) -> String {
    match message {
        WM_MOUSEMOVE => "WM_MOUSEMOVE".into(),
        WM_LBUTTONDOWN => "WM_LBUTTONDOWN".into(),
        WM_LBUTTONUP => "WM_LBUTTONUP".into(),
        WM_RBUTTONDOWN => "WM_RBUTTONDOWN".into(),
        WM_RBUTTONUP => "WM_RBUTTONUP".into(),
        WM_MBUTTONDOWN => "WM_MBUTTONDOWN".into(),
        WM_MBUTTONUP => "WM_MBUTTONUP".into(),
        WM_MOUSEWHEEL => "WM_MOUSEWHEEL".into(),
        WM_XBUTTONDOWN => "WM_XBUTTONDOWN".into(),
        WM_XBUTTONUP => "WM_XBUTTONUP".into(),
        other => format!("0x{other:04X}"),
    }
}

/// Map a keyboard hook message and virtual key to a stable report name.
fn keyboard_event_name(message: u32, virtual_key: u32) -> String {
    let message_name = match message {
        WM_KEYDOWN => "WM_KEYDOWN",
        WM_KEYUP => "WM_KEYUP",
        WM_SYSKEYDOWN => "WM_SYSKEYDOWN",
        WM_SYSKEYUP => "WM_SYSKEYUP",
        _ => "WM_KEY",
    };
    let key = match virtual_key {
        0x1B => "ESCAPE",
        0x0D => "RETURN",
        0x20 => "SPACE",
        0x09 => "TAB",
        0x25 => "LEFT",
        0x26 => "UP",
        0x27 => "RIGHT",
        0x28 => "DOWN",
        0x10 => "SHIFT",
        0x11 => "CONTROL",
        0x12 => "MENU",
        other => return format!("{message_name} vk:0x{other:02X}"),
    };
    format!("{message_name} {key}")
}

/// Low-level mouse hook callback: records and forwards the event.
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: the system passes a `MSLLHOOKSTRUCT` pointer for a WH_MOUSE_LL hook callback.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        record_event(InputEvent {
            kind: "mouse".into(),
            event: mouse_event_name(wparam as u32),
            injected: (info.flags & LLMHF_INJECTED) != 0,
            tick_ms: info.time,
        });
    }
    // SAFETY: chaining to the next hook is mandatory for WH_MOUSE_LL callbacks.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Low-level keyboard hook callback: records and forwards the event.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: the system passes a `KBDLLHOOKSTRUCT` pointer for a WH_KEYBOARD_LL callback.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        record_event(InputEvent {
            kind: "keyboard".into(),
            event: keyboard_event_name(wparam as u32, info.vkCode),
            injected: (info.flags & LLKHF_INJECTED) != 0,
            tick_ms: info.time,
        });
    }
    // SAFETY: chaining to the next hook is mandatory for WH_KEYBOARD_LL callbacks.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}
