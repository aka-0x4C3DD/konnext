//! X11 capture through the core-protocol `GetImage` request.
//!
//! On native X11 (`Xorg`, `Xvfb`) the root window holds the composited desktop pixmap, so a single
//! `GetImage` on `root` captures a monitor region. On rootless `Xwayland`, the X server exposes no
//! root pixmap (`GetImage` on `root` returns `BadMatch` by design); in that case `capture_region`
//! composites viewable X11 windows in stacking order via per-window `GetImage`.

use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, ImageFormat, ImageOrder, MapState, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::{CapturedFrame, capture_err};
use crate::error::PlatformError;

const MAX_TREE_DEPTH: u8 = 3;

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
    if w == 0 || h == 0 {
        return Err(capture_err("empty capture area"));
    }
    let (conn, screen) = connect()?;
    let root = conn.setup().roots[screen].root;
    let rx = i16::try_from(x).map_err(|_| capture_err("x out of range"))?;
    let ry = i16::try_from(y).map_err(|_| capture_err("y out of range"))?;
    let rw = u16::try_from(w).map_err(|_| capture_err("width out of range"))?;
    let rh = u16::try_from(h).map_err(|_| capture_err("height out of range"))?;
    match get_image_rgba(&conn, root, rx, ry, rw, rh) {
        Ok(frame) => Ok(frame),
        Err(ReplyError::X11Error(err)) if err.error_kind == ErrorKind::Match => {
            capture_rootless_stack(&conn, root, (x, y, w, h))
        }
        Err(err) => Err(capture_err(format!("GetImage failed: {err}"))),
    }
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
    get_image_rgba(conn, drawable, x, y, w, h)
        .map_err(|e| capture_err(format!("GetImage failed: {e}")))
}

fn get_image_rgba(
    conn: &RustConnection,
    drawable: u32,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
) -> Result<CapturedFrame, ReplyError> {
    let setup = conn.setup();
    if setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err(x11rb::errors::ConnectionError::UnsupportedExtension.into());
    }
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, drawable, x, y, w, h, !0)?
        .reply()?;
    let bpp = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth)
        .map(|f| f.bits_per_pixel);
    let rgba = decode_zpixmap(reply.data, usize::from(w), usize::from(h), bpp).ok_or(
        x11rb::errors::ConnectionError::ParseError(x11rb::errors::ParseError::InvalidValue),
    )?;
    Ok(CapturedFrame {
        width: u32::from(w),
        height: u32::from(h),
        rgba,
    })
}

fn decode_zpixmap(mut data: Vec<u8>, w: usize, h: usize, bpp: Option<u8>) -> Option<Vec<u8>> {
    match bpp? {
        32 => {
            if data.len() != w.checked_mul(h)?.checked_mul(4)? {
                return None;
            }
            for px in data.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 0xFF;
            }
            Some(data)
        }
        24 => {
            let row_stride = (w.checked_mul(3)? + 3) & !3;
            if data.len() < row_stride.checked_mul(h)? {
                return None;
            }
            let mut out = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                let slice = &data[row * row_stride..row * row_stride + w * 3];
                for bgr in slice.as_chunks::<3>().0 {
                    out.extend_from_slice(&[bgr[2], bgr[1], bgr[0], 0xFF]);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn wm_client_base(conn: &RustConnection, root: u32) -> Option<(u32, u32)> {
    let client_mask = !conn.setup().resource_id_mask;
    let atom = conn
        .intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let prop = conn
        .get_property(false, root, atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let bytes: [u8; 4] = prop.value.get(..4)?.try_into().ok()?;
    let wm_win = u32::from_ne_bytes(bytes);
    (wm_win != 0).then_some((wm_win & client_mask, client_mask))
}

fn capture_rootless_stack(
    conn: &RustConnection,
    root: u32,
    region: (i32, i32, u32, u32),
) -> Result<CapturedFrame, PlatformError> {
    let (_, _, rw, rh) = region;
    let pixels = usize::try_from(rw)
        .ok()
        .and_then(|w| w.checked_mul(usize::try_from(rh).ok()?))
        .ok_or_else(|| capture_err("region dimensions overflow"))?;
    let mut canvas = vec![0u8; pixels * 4];
    for px in canvas.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    let wm_base = wm_client_base(conn, root);
    let children = conn
        .query_tree(root)
        .map_err(|e| capture_err(e.to_string()))?
        .reply()
        .map_err(|e| capture_err(e.to_string()))?
        .children;
    for win in children {
        blit_subtree(conn, root, win, region, wm_base, &mut canvas, 0);
    }
    Ok(CapturedFrame {
        width: rw,
        height: rh,
        rgba: canvas,
    })
}

fn blit_subtree(
    conn: &RustConnection,
    root: u32,
    win: u32,
    region: (i32, i32, u32, u32),
    wm_base: Option<(u32, u32)>,
    canvas: &mut [u8],
    depth: u8,
) {
    if depth > MAX_TREE_DEPTH {
        return;
    }
    let Ok(Ok(attrs)) = conn
        .get_window_attributes(win)
        .map(x11rb::cookie::Cookie::reply)
    else {
        return;
    };
    if attrs.map_state != MapState::VIEWABLE || attrs.class != WindowClass::INPUT_OUTPUT {
        return;
    }
    // Rootless Wayland WMs (e.g. Mutter `guard_window`) map an internal fullscreen X11 window
    // on the WM connection to hold X11 focus; never blit WM-owned windows directly, only
    // recurse in case a reparenting WM placed real client windows underneath one.
    let owned_by_wm = wm_base.is_some_and(|(base, mask)| (win & mask) == base);
    if !owned_by_wm {
        blit_window_intersection(conn, root, win, region, canvas);
    }
    if let Ok(Ok(tree)) = conn.query_tree(win).map(x11rb::cookie::Cookie::reply) {
        for child in tree.children {
            blit_subtree(conn, root, child, region, wm_base, canvas, depth + 1);
        }
    }
}

fn blit_window_intersection(
    conn: &RustConnection,
    root: u32,
    win: u32,
    (rx, ry, rw, rh): (i32, i32, u32, u32),
    canvas: &mut [u8],
) {
    let (Ok(Ok(geo)), Ok(Ok(pos))) = (
        conn.get_geometry(win).map(x11rb::cookie::Cookie::reply),
        conn.translate_coordinates(win, root, 0, 0)
            .map(x11rb::cookie::Cookie::reply),
    ) else {
        return;
    };
    let (wx, wy) = (i32::from(pos.dst_x), i32::from(pos.dst_y));
    let (ww, wh) = (i32::from(geo.width), i32::from(geo.height));
    let (rx1, ry1) = (
        rx.saturating_add_unsigned(rw),
        ry.saturating_add_unsigned(rh),
    );
    let (ix0, iy0) = (wx.max(rx), wy.max(ry));
    let (ix1, iy1) = (
        wx.saturating_add(ww).min(rx1),
        wy.saturating_add(wh).min(ry1),
    );
    if ix0 >= ix1 || iy0 >= iy1 {
        return;
    }
    let (Ok(sx), Ok(sy), Ok(iw), Ok(ih)) = (
        i16::try_from(ix0 - wx),
        i16::try_from(iy0 - wy),
        u16::try_from(ix1 - ix0),
        u16::try_from(iy1 - iy0),
    ) else {
        return;
    };
    let Ok(sub) = get_image_rgba(conn, win, sx, sy, iw, ih) else {
        return;
    };
    let dst_stride = rw as usize * 4;
    let src_stride = usize::from(iw) * 4;
    let (Ok(dx), Ok(dy)) = (usize::try_from(ix0 - rx), usize::try_from(iy0 - ry)) else {
        return;
    };
    for row in 0..usize::from(ih) {
        let dst_off = (dy + row) * dst_stride + dx * 4;
        let src_off = row * src_stride;
        canvas[dst_off..dst_off + src_stride]
            .copy_from_slice(&sub.rgba[src_off..src_off + src_stride]);
    }
}
