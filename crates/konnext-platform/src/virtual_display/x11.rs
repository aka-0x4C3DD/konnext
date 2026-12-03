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

struct ManagedMonitor {
    name: Atom,
    width: u16,
    height: u16,
}

pub struct RandrMonitors {
    conn: RustConnection,
    root: Window,
    monitors: BTreeMap<u8, ManagedMonitor>,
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
            monitors: BTreeMap::new(),
        })
    }

    /// Right edge of physical/non-Konnext monitors, where extended displays start.
    fn desktop_right_edge(&self) -> Result<i16, PlatformError> {
        let reply = self
            .conn
            .randr_get_monitors(self.root, true)
            .map_err(|e| display_err(e.to_string()))?
            .reply()
            .map_err(|e| display_err(e.to_string()))?;
        let edge = reply
            .monitors
            .iter()
            .filter(|m| !self.monitors.values().any(|v| v.name == m.name))
            .map(|m| i32::from(m.x) + i32::from(m.width))
            .max()
            .unwrap_or(0);
        i16::try_from(edge).map_err(|_| display_err("desktop too wide to extend"))
    }

    /// Compute side-by-side extended coordinates, wrapping onto a new row if `i16::MAX` is reached.
    fn placement_for(&self, id: u8, width: u16) -> Result<(i16, i16), PlatformError> {
        let base_x = i32::from(self.desktop_right_edge()?);
        let max_x = i32::from(i16::MAX);
        let mut x = base_x;
        let mut y = 0i32;
        let mut row_h = 0i32;
        for (&other_id, mon) in &self.monitors {
            if other_id >= id {
                break;
            }
            if x + i32::from(mon.width) > max_x {
                x = base_x;
                y = y.saturating_add(row_h.max(1));
                row_h = 0;
            }
            x += i32::from(mon.width);
            row_h = row_h.max(i32::from(mon.height));
        }
        if x + i32::from(width) > max_x {
            x = base_x;
            y = y.saturating_add(row_h.max(1));
        }
        Ok((
            i16::try_from(x).map_err(|_| display_err("x position out of range"))?,
            i16::try_from(y).map_err(|_| display_err("y position out of range"))?,
        ))
    }

    /// Create (or replace) the monitor for `cfg`, placed to the right of the real desktop.
    pub fn create(&mut self, cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        let width =
            u16::try_from(cfg.width).map_err(|_| display_err("width exceeds RandR range"))?;
        let height =
            u16::try_from(cfg.height).map_err(|_| display_err("height exceeds RandR range"))?;
        let name = self
            .conn
            .intern_atom(false, monitor_name(cfg.id).as_bytes())
            .map_err(|e| display_err(e.to_string()))?
            .reply()
            .map_err(|e| display_err(e.to_string()))?
            .atom;
        self.monitors.remove(&cfg.id);
        if let Ok(cookie) = self.conn.randr_delete_monitor(self.root, name) {
            let _ = cookie.check();
        }
        let (x, y) = self.placement_for(cfg.id, width)?;
        let info = randr::MonitorInfo {
            name,
            primary: false,
            automatic: false,
            x,
            y,
            width,
            height,
            width_in_millimeters: mm(cfg.width),
            height_in_millimeters: mm(cfg.height),
            outputs: Vec::new(),
        };
        self.conn
            .randr_set_monitor(self.root, info)
            .map_err(|e| display_err(e.to_string()))?
            .check()
            .map_err(|e| display_err(format!("SetMonitor rejected: {e}")))?;
        self.monitors.insert(
            cfg.id,
            ManagedMonitor {
                name,
                width,
                height,
            },
        );
        Ok(())
    }

    /// Delete the monitor for `id`; removing an id that was never enabled is a no-op.
    pub fn remove(&mut self, id: u8) -> Result<(), PlatformError> {
        let Some(mon) = self.monitors.remove(&id) else {
            return Ok(());
        };
        self.conn
            .randr_delete_monitor(self.root, mon.name)
            .map_err(|e| display_err(e.to_string()))?
            .check()
            .map_err(|e| display_err(format!("DeleteMonitor rejected: {e}")))
    }
}

impl Drop for RandrMonitors {
    fn drop(&mut self) {
        for mon in std::mem::take(&mut self.monitors).into_values() {
            if let Ok(cookie) = self.conn.randr_delete_monitor(self.root, mon.name) {
                let _ = cookie.check();
            }
        }
    }
}
