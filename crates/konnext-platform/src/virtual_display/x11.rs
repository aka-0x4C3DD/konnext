//! X11 `RandR` 1.5 user-defined monitors (`SetMonitor` / `DeleteMonitor`).

use std::collections::BTreeMap;

use konnext_proto::screen::VirtualDisplayConfig;
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{Atom, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

use super::display_err;
use crate::error::PlatformError;
use crate::screen_capture::x11::connect;

/// 25.4 mm per inch, at 96 dpi.
const MM_PER_PIXEL_X1000: u64 = 265;

pub struct RandrMonitors {
    conn: RustConnection,
    root: Window,
    names: BTreeMap<u8, Atom>,
}

/// Name given to the `RandR` monitor backing virtual display `id`.
#[must_use]
pub fn monitor_name(id: u8) -> String {
    format!("Konnext-Virtual-{id}")
}

fn mm(pixels: u32) -> u32 {
    u32::try_from(u64::from(pixels) * MM_PER_PIXEL_X1000 / 1000).unwrap_or(u32::MAX)
}

impl RandrMonitors {
    /// Connect and require `RandR` >= 1.5.
    pub fn connect() -> Result<Self, PlatformError> {
        let (conn, screen) = connect().map_err(|e| display_err(e.to_string()))?;
        let root = conn.setup().roots[screen].root;
        let v = conn
            .randr_query_version(1, 5)
            .map_err(|e| display_err(format!("RandR unavailable: {e}")))?
            .reply()
            .map_err(|e| display_err(format!("RandR unavailable: {e}")))?;
        if (v.major_version, v.minor_version) < (1, 5) {
            return Err(display_err(format!(
                "RandR {}.{} lacks the 1.5 monitor API",
                v.major_version, v.minor_version
            )));
        }
        Ok(Self {
            conn,
            root,
            names: BTreeMap::new(),
        })
    }

    /// Right edge of the current desktop, where extended displays are placed.
    fn desktop_right_edge(&self) -> Result<i16, PlatformError> {
        let monitors = self
            .conn
            .randr_get_monitors(self.root, true)
            .map_err(|e| display_err(e.to_string()))?
            .reply()
            .map_err(|e| display_err(e.to_string()))?;
        let edge = monitors
            .monitors
            .iter()
            .filter(|m| !self.names.values().any(|n| *n == m.name))
            .map(|m| i32::from(m.x) + i32::from(m.width))
            .max()
            .unwrap_or(0);
        i16::try_from(edge).map_err(|_| display_err("desktop too wide to extend"))
    }

    /// Create (or replace) the monitor for `cfg`, placed to the right of the real desktop.
    pub fn create(&mut self, cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        let name = self
            .conn
            .intern_atom(false, monitor_name(cfg.id).as_bytes())
            .map_err(|e| display_err(e.to_string()))?
            .reply()
            .map_err(|e| display_err(e.to_string()))?
            .atom;
        let stacked: i32 = self
            .names
            .iter()
            .filter(|(id, _)| **id < cfg.id)
            .count()
            .try_into()
            .unwrap_or(0);
        let x = i32::from(self.desktop_right_edge()?) + stacked;
        let info = randr::MonitorInfo {
            name,
            primary: false,
            automatic: false,
            x: i16::try_from(x).map_err(|_| display_err("x position out of range"))?,
            y: 0,
            width: u16::try_from(cfg.width)
                .map_err(|_| display_err("width exceeds RandR range"))?,
            height: u16::try_from(cfg.height)
                .map_err(|_| display_err("height exceeds RandR range"))?,
            width_in_millimeters: mm(cfg.width),
            height_in_millimeters: mm(cfg.height),
            outputs: Vec::new(),
        };
        self.conn
            .randr_set_monitor(self.root, info)
            .map_err(|e| display_err(e.to_string()))?
            .check()
            .map_err(|e| display_err(format!("SetMonitor rejected: {e}")))?;
        self.names.insert(cfg.id, name);
        Ok(())
    }

    /// Delete the monitor for `id`; removing an id that was never enabled is a no-op.
    pub fn remove(&mut self, id: u8) -> Result<(), PlatformError> {
        let Some(name) = self.names.remove(&id) else {
            return Ok(());
        };
        self.conn
            .randr_delete_monitor(self.root, name)
            .map_err(|e| display_err(e.to_string()))?
            .check()
            .map_err(|e| display_err(format!("DeleteMonitor rejected: {e}")))
    }
}

impl Drop for RandrMonitors {
    fn drop(&mut self) {
        for name in std::mem::take(&mut self.names).into_values() {
            if let Ok(cookie) = self.conn.randr_delete_monitor(self.root, name) {
                let _ = cookie.check();
            }
        }
    }
}
