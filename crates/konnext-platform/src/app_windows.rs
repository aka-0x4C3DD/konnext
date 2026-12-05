//! Real top-level window enumeration and "Move Windows" execution.
//!
//! `monitor_id` fields index [`crate::display_kvm::enumerate_monitors`].

use konnext_proto::screen::{AppWindowInfo, MoveWindowCommand};

use crate::error::PlatformError;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
pub mod x11;

pub(crate) fn window_err(msg: impl Into<String>) -> PlatformError {
    PlatformError::DisplayKvm(format!("app windows: {}", msg.into()))
}

/// Truncate to at most `max` bytes on a char boundary.
#[must_use]
pub fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Index of the monitor containing the centre of the rectangle, falling back to monitor 0.
#[must_use]
pub fn monitor_index_for(
    monitors: &[crate::display_kvm::MonitorInfo],
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> u32 {
    let cx = i64::from(x) + i64::from(width) / 2;
    let cy = i64::from(y) + i64::from(height) / 2;
    monitors
        .iter()
        .position(|m| {
            cx >= i64::from(m.x)
                && cx < i64::from(m.x) + i64::from(m.width)
                && cy >= i64::from(m.y)
                && cy < i64::from(m.y) + i64::from(m.height)
        })
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or(0)
}

/// Enumerate visible top-level application windows (at most `MAX_APP_WINDOWS`).
pub fn list_windows() -> Result<Vec<AppWindowInfo>, PlatformError> {
    #[cfg(target_os = "linux")]
    return x11::list_windows();
    #[cfg(target_os = "windows")]
    return windows::list_windows();
    #[cfg(target_os = "macos")]
    return macos::list_windows();
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Err(window_err(
        "top-level window enumeration is unsupported on this OS",
    ))
}

/// Move a window onto `target_monitor_id` at offset (`x`, `y`) from that monitor's origin.
pub fn move_window(cmd: &MoveWindowCommand) -> Result<(), PlatformError> {
    let monitors = crate::display_kvm::enumerate_monitors();
    let target = usize::try_from(cmd.target_monitor_id)
        .ok()
        .and_then(|i| monitors.get(i))
        .ok_or_else(|| window_err(format!("unknown monitor {}", cmd.target_monitor_id)))?;
    let abs_x = target
        .x
        .checked_add(cmd.x)
        .ok_or_else(|| window_err("x offset overflows"))?;
    let abs_y = target
        .y
        .checked_add(cmd.y)
        .ok_or_else(|| window_err("y offset overflows"))?;
    #[cfg(target_os = "linux")]
    return x11::move_window_to(cmd.window_id, abs_x, abs_y);
    #[cfg(target_os = "windows")]
    return windows::move_window_to(cmd.window_id, abs_x, abs_y);
    #[cfg(target_os = "macos")]
    return macos::move_window_to(cmd.window_id, abs_x, abs_y);
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (abs_x, abs_y);
        Err(window_err("window movement is unsupported on this OS"))
    }
}
