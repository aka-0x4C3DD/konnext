//! X11 window enumeration (`_NET_CLIENT_LIST`, falling back to the root's children when no
//! EWMH window manager runs) and moves (`_NET_MOVERESIZE_WINDOW`, or `ConfigureWindow` with no WM).

use konnext_proto::screen::{AppWindowInfo, MAX_APP_WINDOWS, MAX_NAME_BYTES, MAX_TITLE_BYTES};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, MapState,
    Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{monitor_index_for, truncate_utf8, window_err};
use crate::display_kvm::enumerate_monitors;
use crate::error::PlatformError;
use crate::screen_capture::x11::connect;

fn atom(conn: &RustConnection, name: &str) -> Result<Atom, PlatformError> {
    conn.intern_atom(false, name.as_bytes())
        .map_err(|e| window_err(e.to_string()))?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| window_err(e.to_string()))
}

fn property_bytes(
    conn: &RustConnection,
    window: Window,
    property: impl Into<Atom>,
    ty: impl Into<Atom>,
) -> Option<Vec<u8>> {
    let r = conn
        .get_property(false, window, property, ty, 0, 4096)
        .ok()?
        .reply()
        .ok()?;
    (r.format != 0 && !r.value.is_empty()).then_some(r.value)
}

fn window_list(conn: &RustConnection, root: Window) -> Result<Vec<Window>, PlatformError> {
    let client_list = atom(conn, "_NET_CLIENT_LIST")?;
    if let Some(bytes) = property_bytes(conn, root, client_list, AtomEnum::WINDOW) {
        return Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_ne_bytes(c))
            .collect());
    }
    // No EWMH window manager: top-level windows are the root's children.
    Ok(conn
        .query_tree(root)
        .map_err(|e| window_err(e.to_string()))?
        .reply()
        .map_err(|e| window_err(e.to_string()))?
        .children)
}

fn title_of(conn: &RustConnection, window: Window) -> Result<String, PlatformError> {
    let net_name = atom(conn, "_NET_WM_NAME")?;
    let utf8 = atom(conn, "UTF8_STRING")?;
    let raw = property_bytes(conn, window, net_name, utf8)
        .or_else(|| property_bytes(conn, window, AtomEnum::WM_NAME, AtomEnum::STRING));
    Ok(raw.map_or_else(String::new, |b| String::from_utf8_lossy(&b).into_owned()))
}

fn app_name_of(conn: &RustConnection, window: Window) -> String {
    // WM_CLASS is "instance\0class\0"; the class names the application.
    property_bytes(conn, window, AtomEnum::WM_CLASS, AtomEnum::STRING)
        .and_then(|b| {
            b.split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .nth(1)
                .or_else(|| b.split(|&c| c == 0).find(|s| !s.is_empty()))
                .map(|s| String::from_utf8_lossy(s).into_owned())
        })
        .unwrap_or_default()
}

fn describe(
    conn: &RustConnection,
    root: Window,
    window: Window,
    monitors: &[crate::display_kvm::MonitorInfo],
) -> Result<Option<AppWindowInfo>, PlatformError> {
    let Ok(attrs) = conn
        .get_window_attributes(window)
        .map_err(|e| window_err(e.to_string()))?
        .reply()
    else {
        return Ok(None); // window vanished between listing and querying
    };
    if attrs.map_state != MapState::VIEWABLE || attrs.override_redirect {
        return Ok(None);
    }
    let Ok(geo) = conn
        .get_geometry(window)
        .map_err(|e| window_err(e.to_string()))?
        .reply()
    else {
        return Ok(None);
    };
    let Ok(pos) = conn
        .translate_coordinates(window, root, 0, 0)
        .map_err(|e| window_err(e.to_string()))?
        .reply()
    else {
        return Ok(None);
    };
    let (x, y) = (i32::from(pos.dst_x), i32::from(pos.dst_y));
    let (width, height) = (u32::from(geo.width), u32::from(geo.height));
    Ok(Some(AppWindowInfo {
        window_id: u64::from(window),
        app_name: truncate_utf8(&app_name_of(conn, window), MAX_NAME_BYTES),
        title: truncate_utf8(&title_of(conn, window)?, MAX_TITLE_BYTES),
        monitor_id: monitor_index_for(monitors, x, y, width, height),
        x,
        y,
        width,
        height,
    }))
}

/// Visible top-level windows of the X server named by `$DISPLAY`.
pub fn list_windows() -> Result<Vec<AppWindowInfo>, PlatformError> {
    let (conn, screen) = connect().map_err(|e| window_err(e.to_string()))?;
    let root = conn.setup().roots[screen].root;
    let monitors = enumerate_monitors();
    let mut out = Vec::new();
    for window in window_list(&conn, root)? {
        if let Some(info) = describe(&conn, root, window, &monitors)? {
            out.push(info);
            if out.len() >= MAX_APP_WINDOWS {
                break;
            }
        }
    }
    Ok(out)
}

/// Move `window_id` so its client area starts at the absolute desktop point (`x`, `y`).
pub fn move_window_to(window_id: u64, x: i32, y: i32) -> Result<(), PlatformError> {
    let window = u32::try_from(window_id).map_err(|_| window_err("window id is not an X11 XID"))?;
    let (conn, screen) = connect().map_err(|e| window_err(e.to_string()))?;
    let root = conn.setup().roots[screen].root;
    if conn
        .get_window_attributes(window)
        .map_err(|e| window_err(e.to_string()))?
        .reply()
        .is_err()
    {
        return Err(window_err(format!("window {window:#x} does not exist")));
    }
    let wm_check = atom(&conn, "_NET_SUPPORTING_WM_CHECK")?;
    if property_bytes(&conn, root, wm_check, AtomEnum::WINDOW).is_some() {
        let moveresize = atom(&conn, "_NET_MOVERESIZE_WINDOW")?;
        // flags: gravity NorthWest (1) | x (1<<8) | y (1<<9) | source = pager (2<<12)
        let flags = 1 | (1 << 8) | (1 << 9) | (2 << 12);
        let data = [
            flags,
            u32::from_ne_bytes(x.to_ne_bytes()),
            u32::from_ne_bytes(y.to_ne_bytes()),
            0,
            0,
        ];
        let event = ClientMessageEvent::new(32, window, moveresize, data);
        conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )
        .map_err(|e| window_err(e.to_string()))?;
    } else {
        conn.configure_window(window, &ConfigureWindowAux::new().x(x).y(y))
            .map_err(|e| window_err(e.to_string()))?
            .check()
            .map_err(|e| window_err(format!("ConfigureWindow failed: {e}")))?;
    }
    conn.sync().map_err(|e| window_err(e.to_string()))?;
    Ok(())
}
