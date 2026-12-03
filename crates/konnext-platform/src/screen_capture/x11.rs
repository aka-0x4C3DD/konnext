//! X11 capture through the core-protocol `GetImage` request.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder, MapState};
use x11rb::rust_connection::RustConnection;

use super::{CapturedFrame, capture_err};
use crate::error::PlatformError;

/// Connect to the X server named by `$DISPLAY`; fails loudly when there is none.
pub fn connect() -> Result<(RustConnection, usize), PlatformError> {
    if std::env::var_os("DISPLAY").is_none() {
        return Err(capture_err(
            "DISPLAY is not set (no X server to capture from)",
        ));
    }
    x11rb::connect(None).map_err(|e| capture_err(format!("cannot connect to X server: {e}")))
}

/// Capture a rectangle of the root window (virtual desktop coordinates).
pub fn capture_region(x: i32, y: i32, w: u32, h: u32) -> Result<CapturedFrame, PlatformError> {
    let (conn, screen) = connect()?;
    let root = conn.setup().roots[screen].root;
    let (x, y) = (
        i16::try_from(x).map_err(|_| capture_err("x out of range"))?,
        i16::try_from(y).map_err(|_| capture_err("y out of range"))?,
    );
    let (w, h) = (
        u16::try_from(w).map_err(|_| capture_err("width out of range"))?,
        u16::try_from(h).map_err(|_| capture_err("height out of range"))?,
    );
    capture_drawable(&conn, root, x, y, w, h)
}

/// Capture the full contents of one (viewable) window.
pub fn capture_window(window_id: u64) -> Result<CapturedFrame, PlatformError> {
    let window =
        u32::try_from(window_id).map_err(|_| capture_err("window id is not an X11 XID"))?;
    let (conn, _) = connect()?;
    capture_window_with(&conn, window)
}

/// Capture a window using an existing connection.
pub fn capture_window_with(
    conn: &RustConnection,
    window: u32,
) -> Result<CapturedFrame, PlatformError> {
    let attrs = conn
        .get_window_attributes(window)
        .map_err(|e| capture_err(e.to_string()))?
        .reply()
        .map_err(|e| capture_err(format!("window {window:#x}: {e}")))?;
    if attrs.map_state != MapState::VIEWABLE {
        return Err(capture_err(format!("window {window:#x} is not viewable")));
    }
    let geo = conn
        .get_geometry(window)
        .map_err(|e| capture_err(e.to_string()))?
        .reply()
        .map_err(|e| capture_err(format!("window {window:#x}: {e}")))?;
    capture_drawable(conn, window, 0, 0, geo.width, geo.height)
}

/// `GetImage` on any drawable, converted to RGBA.
pub fn capture_drawable(
    conn: &RustConnection,
    drawable: u32,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
) -> Result<CapturedFrame, PlatformError> {
    if w == 0 || h == 0 {
        return Err(capture_err("empty capture area"));
    }
    let setup = conn.setup();
    if setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err(capture_err("big-endian X servers are not supported"));
    }
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, drawable, x, y, w, h, !0)
        .map_err(|e| capture_err(e.to_string()))?
        .reply()
        .map_err(|e| capture_err(format!("GetImage failed: {e}")))?;
    let bpp = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth)
        .map(|f| f.bits_per_pixel);
    if bpp != Some(32) {
        return Err(capture_err(format!(
            "unsupported pixel format (depth {}, {bpp:?} bpp); need 32 bpp",
            reply.depth
        )));
    }
    let expected = usize::from(w) * usize::from(h) * 4;
    if reply.data.len() != expected {
        return Err(capture_err("GetImage returned an unexpected byte count"));
    }
    let mut rgba = reply.data;
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 0xFF;
    }
    Ok(CapturedFrame {
        width: u32::from(w),
        height: u32::from(h),
        rgba,
    })
}
