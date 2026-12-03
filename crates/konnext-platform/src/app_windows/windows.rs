//! Windows top-level application window enumeration and positioning (`EnumWindows`, `SetWindowPos`).
//!
//! # DPI-awareness caveat
//!
//! `GetWindowRect` and `SetWindowPos` operate in virtual-screen coordinates relative to the
//! calling process's DPI awareness context (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` gives
//! physical pixels across mixed-DPI monitors; DPI-unaware processes see DWM-scaled coordinates).

use std::mem::size_of;

use konnext_proto::screen::{AppWindowInfo, MAX_APP_WINDOWS, MAX_NAME_BYTES, MAX_TITLE_BYTES};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WINDOW_EX_STYLE,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

use super::{monitor_index_for, truncate_utf8, window_err};
use crate::display_kvm::{MonitorInfo, enumerate_monitors};
use crate::error::PlatformError;

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by a successful `OpenProcess` call and has not been closed.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct EnumContext<'a> {
    monitors: &'a [MonitorInfo],
    windows: Vec<AppWindowInfo>,
}

fn is_dwm_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let cb = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: `cloaked` is a valid writable `u32` matching `DWMWA_CLOAKED`'s `DWORD` payload.
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), cb) }.is_ok()
        && cloaked != 0
}

fn is_eligible_app_window(hwnd: HWND) -> bool {
    // SAFETY: `IsWindowVisible` and `IsIconic` safely inspect any candidate `HWND`.
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
    if !visible {
        return false;
    }

    // SAFETY: `GetWindowLongPtrW` safely reads the window's extended style bits.
    let ex_bits = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let ex_style =
        WINDOW_EX_STYLE(u32::try_from(ex_bits.cast_unsigned() & 0xFFFF_FFFF).unwrap_or(0));
    if (ex_style & WS_EX_TOOLWINDOW).0 != 0 || (ex_style & WS_EX_NOACTIVATE).0 != 0 {
        return false;
    }

    // Skip owned dialog/popup windows unless explicitly marked `WS_EX_APPWINDOW`.
    // SAFETY: `GetWindow` with `GW_OWNER` safely queries the owner window handle.
    let has_owner = unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|owner| !owner.0.is_null());
    if has_owner && (ex_style & WS_EX_APPWINDOW).0 == 0 {
        return false;
    }

    !is_dwm_cloaked(hwnd)
}

fn window_title(hwnd: HWND) -> Option<String> {
    // SAFETY: `GetWindowTextLengthW` safely queries the UTF-16 title length in `u16` code units.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    let cap = usize::try_from(len).ok()?.checked_add(1)?;
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; cap.min(1024)];
    // SAFETY: `GetWindowTextW` writes at most `buf.len()` `u16` elements into `buf`.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let n = usize::try_from(copied).ok()?;
    if n == 0 || n > buf.len() {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..n]);
    (!text.trim().is_empty()).then_some(text)
}

fn process_name_for_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` opens a read-only query handle.
    let Ok(raw_handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return String::new();
    };
    if raw_handle.0.is_null() {
        return String::new();
    }
    let handle = OwnedHandle(raw_handle);
    let mut buf = [0u16; 512];
    let mut len = u32::try_from(buf.len()).unwrap_or(512);
    // SAFETY: `handle.0` is live, `buf` holds `len` writable `u16` elements, and `len` is updated
    // on success to the count of characters written (excluding the terminating NUL).
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &raw mut len,
        )
    }
    .is_ok();
    if !ok {
        return String::new();
    }
    let count = usize::try_from(len).unwrap_or(0).min(buf.len());
    let full_path = String::from_utf16_lossy(&buf[..count]);
    let base = full_path.rsplit(['\\', '/']).next().unwrap_or(&full_path);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base)
        .to_string()
}

fn inspect_window(hwnd: HWND, monitors: &[MonitorInfo]) -> Option<AppWindowInfo> {
    if !is_eligible_app_window(hwnd) {
        return None;
    }
    let title = window_title(hwnd)?;
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid writable `RECT`.
    unsafe { GetWindowRect(hwnd, &raw mut rect) }.ok()?;
    let width = u32::try_from(rect.right.saturating_sub(rect.left)).ok()?;
    let height = u32::try_from(rect.bottom.saturating_sub(rect.top)).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid writable `u32` out-pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
    }
    let app_name = process_name_for_pid(pid);
    Some(AppWindowInfo {
        window_id: hwnd.0 as usize as u64,
        app_name: truncate_utf8(&app_name, MAX_NAME_BYTES),
        title: truncate_utf8(&title, MAX_TITLE_BYTES),
        monitor_id: monitor_index_for(monitors, rect.left, rect.top, width, height),
        x: rect.left,
        y: rect.top,
        width,
        height,
    })
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(0);
    }
    // SAFETY: `lparam` was constructed from `&raw mut ctx` in `list_windows` for the synchronous
    // duration of `EnumWindows`, with exclusive mutable access on this thread.
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumContext<'_>) };
    if ctx.windows.len() >= MAX_APP_WINDOWS {
        return BOOL(1);
    }
    if let Some(info) = inspect_window(hwnd, ctx.monitors) {
        ctx.windows.push(info);
    }
    BOOL(1)
}

/// Enumerate visible, non-cloaked top-level application windows on the current desktop.
pub(super) fn list_windows() -> Result<Vec<AppWindowInfo>, PlatformError> {
    let monitors = enumerate_monitors();
    let mut ctx = EnumContext {
        monitors: &monitors,
        windows: Vec::new(),
    };
    let lparam = LPARAM((&raw mut ctx) as isize);
    // SAFETY: `enum_window_proc` is a non-unwinding `extern "system"` callback and `ctx` outlives
    // the synchronous `EnumWindows` invocation.
    unsafe { EnumWindows(Some(enum_window_proc), lparam) }
        .map_err(|e| window_err(format!("EnumWindows failed: {e}")))?;
    Ok(ctx.windows)
}

/// Move `window_id` to virtual-desktop coordinates `(x, y)` without resizing, reordering, or activating.
pub(super) fn move_window_to(window_id: u64, x: i32, y: i32) -> Result<(), PlatformError> {
    let raw_hwnd =
        usize::try_from(window_id).map_err(|_| window_err("window id overflows HWND"))?;
    if raw_hwnd == 0 {
        return Err(window_err("null window id"));
    }
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` safely validates whether `hwnd` names a live window.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err(window_err(format!("window {window_id:#x} does not exist")));
    }
    // SAFETY: `hwnd` was verified above; `SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE` ignores
    // `hwndinsertafter`, `cx`, and `cy` and moves the window to `(x, y)`.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
    .map_err(|e| window_err(format!("SetWindowPos({window_id:#x}) failed: {e}")))
}
