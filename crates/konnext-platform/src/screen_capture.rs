//! Real screen and window frame capture (X11 `GetImage`, Wayland `ScreenCast` portal, GDI, `CoreGraphics`).
//!
//! Every backend returns tightly packed RGBA8 so the transport can hash, encode and display
//! frames without caring which OS produced them.

use konnext_proto::screen::ScreenSource;

use crate::display_kvm::enumerate_monitors;
use crate::error::PlatformError;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
pub mod x11;

/// A captured frame: `rgba.len() == width * height * 4`, alpha always opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub(crate) fn capture_err(msg: impl Into<String>) -> PlatformError {
    PlatformError::DisplayKvm(format!("screen capture: {}", msg.into()))
}

impl CapturedFrame {
    /// Nearest-neighbour downscale so that the frame fits `max_w` x `max_h`; never upscales.
    #[must_use]
    pub fn downscale_to_fit(&self, max_w: u32, max_h: u32) -> Self {
        if self.width <= max_w && self.height <= max_h {
            return self.clone();
        }
        if self.width == 0 || self.height == 0 {
            return self.clone();
        }
        let max_w = max_w.max(1);
        let max_h = max_h.max(1);
        let (nw, nh) = if u64::from(max_w) * u64::from(self.height)
            <= u64::from(max_h) * u64::from(self.width)
        {
            let h = u64::from(self.height) * u64::from(max_w) / u64::from(self.width);
            (max_w, u32::try_from(h).unwrap_or(1).max(1))
        } else {
            let w = u64::from(self.width) * u64::from(max_h) / u64::from(self.height);
            (u32::try_from(w).unwrap_or(1).max(1), max_h)
        };
        let src_w = self.width as usize;
        let mut rgba = Vec::with_capacity(nw as usize * nh as usize * 4);
        for y in 0..nh {
            let sy =
                usize::try_from(u64::from(y) * u64::from(self.height) / u64::from(nh)).unwrap_or(0);
            for x in 0..nw {
                let sx = usize::try_from(u64::from(x) * u64::from(self.width) / u64::from(nw))
                    .unwrap_or(0);
                let at = (sy * src_w + sx) * 4;
                rgba.extend_from_slice(&self.rgba[at..at + 4]);
            }
        }
        Self {
            width: nw,
            height: nh,
            rgba,
        }
    }

    /// RGBA of the pixel at (`x`, `y`), `None` when outside the frame.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba.get(at..at + 4)?.try_into().ok()
    }
}

/// Capture `source` using the native session API.
///
/// Monitor ids index [`enumerate_monitors`]. On a Wayland session monitors are captured through
/// the `ScreenCast` portal (the compositor asks the user for consent); windows and X11 sessions
/// use the X server directly.
#[cfg_attr(not(target_os = "linux"), allow(clippy::unused_async))]
pub async fn capture(source: ScreenSource) -> Result<CapturedFrame, PlatformError> {
    #[cfg(target_os = "linux")]
    if matches!(source, ScreenSource::Monitor { .. }) && wayland::is_wayland_session() {
        return wayland::capture_once(source).await;
    }
    capture_native(source)
}

/// Synchronous capture through the X server / GDI / `CoreGraphics` (no portal).
pub fn capture_native(source: ScreenSource) -> Result<CapturedFrame, PlatformError> {
    match source {
        ScreenSource::Monitor { monitor_id } => {
            let monitors = enumerate_monitors();
            let m = usize::try_from(monitor_id)
                .ok()
                .and_then(|i| monitors.get(i))
                .ok_or_else(|| capture_err(format!("unknown monitor {monitor_id}")))?;
            capture_region(m.x, m.y, m.width, m.height)
        }
        ScreenSource::Window { window_id } => capture_window(window_id),
    }
}

fn capture_region(x: i32, y: i32, w: u32, h: u32) -> Result<CapturedFrame, PlatformError> {
    #[cfg(target_os = "linux")]
    return x11::capture_region(x, y, w, h);
    #[cfg(target_os = "windows")]
    return windows::capture_region(x, y, w, h);
    #[cfg(target_os = "macos")]
    return macos::capture_region(x, y, w, h);
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (x, y, w, h);
        Err(capture_err(
            "desktop screen capture is unsupported on this OS",
        ))
    }
}

fn capture_window(window_id: u64) -> Result<CapturedFrame, PlatformError> {
    #[cfg(target_os = "linux")]
    return x11::capture_window(window_id);
    #[cfg(target_os = "windows")]
    return windows::capture_window(window_id);
    #[cfg(target_os = "macos")]
    return macos::capture_window(window_id);
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = window_id;
        Err(capture_err("window capture is unsupported on this OS"))
    }
}
