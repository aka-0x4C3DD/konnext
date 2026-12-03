//! Real X11 tests for capture, window enumeration/move and `RandR` virtual displays.
//!
//! They connect to `$DISPLAY` (CI Tier 1 runs under `xvfb-run -a`), create their own small
//! short-lived windows and never touch other windows. Without an X server they FAIL loudly.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};
use tokio::sync::Mutex;

static DISPLAY_MUTEX: Mutex<()> = Mutex::const_new(());

use konnext_platform::app_windows::{list_windows, move_window};
use konnext_platform::display_kvm::enumerate_monitors;
use konnext_platform::screen_capture::{CapturedFrame, capture_native};
use konnext_platform::virtual_display::VirtualDisplayManager;
use konnext_platform::virtual_display::x11::monitor_name;
use konnext_proto::screen::{
    AppWindowInfo, MAX_VIRTUAL_DISPLAYS, MoveWindowCommand, ScreenSource, VirtualDisplayConfig,
};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const FILL: [u8; 3] = [0x33, 0x99, 0xCC];
const TIMEOUT: Duration = Duration::from_secs(15);

fn blocked(reason: &str) -> ! {
    panic!("BLOCKED/NOT EXECUTED: {reason}");
}

struct TestWindow {
    conn: RustConnection,
    id: u32,
    title: String,
}

impl TestWindow {
    fn create(x: i16, y: i16, w: u16, h: u16, override_redirect: bool) -> Self {
        if std::env::var_os("DISPLAY").is_none() {
            blocked("DISPLAY is not set; run under xvfb-run -a or a desktop session");
        }
        let (conn, screen) = x11rb::connect(None)
            .unwrap_or_else(|e| blocked(&format!("cannot connect to the X server: {e}")));
        let root = conn.setup().roots[screen].root;
        let id = conn.generate_id().unwrap();
        let pixel = u32::from_be_bytes([0, FILL[0], FILL[1], FILL[2]]);
        let title = format!("konnext-test-{}", uuid_like());
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            id,
            root,
            x,
            y,
            w,
            h,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .background_pixel(pixel)
                .override_redirect(u32::from(override_redirect))
                .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY),
        )
        .unwrap();
        let utf8 = conn
            .intern_atom(false, b"UTF8_STRING")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        let net_name = conn
            .intern_atom(false, b"_NET_WM_NAME")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        conn.change_property8(PropMode::REPLACE, id, net_name, utf8, title.as_bytes())
            .unwrap();
        conn.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )
        .unwrap();
        conn.change_property8(
            PropMode::REPLACE,
            id,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"konnext-test\0KonnextTest\0",
        )
        .unwrap();
        conn.map_window(id).unwrap();
        conn.flush().unwrap();
        let win = Self { conn, id, title };
        win.wait_exposed();
        win
    }

    fn wait_exposed(&self) {
        let start = Instant::now();
        while start.elapsed() < TIMEOUT {
            if let Some(Event::Expose(e)) = self.conn.poll_for_event().unwrap() {
                if e.window == self.id {
                    self.conn.clear_area(false, self.id, 0, 0, 0, 0).unwrap();
                    self.conn.flush().unwrap();
                    return;
                }
            } else {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        panic!("test window was never exposed");
    }

    fn find(&self) -> Option<AppWindowInfo> {
        list_windows()
            .unwrap()
            .into_iter()
            .find(|w| w.window_id == u64::from(self.id))
    }

    fn wait_listed(&self) -> AppWindowInfo {
        poll(|| self.find()).expect("test window never appeared in list_windows()")
    }

    /// `_NET_FRAME_EXTENTS` (left, right, top, bottom) added by a reparenting window manager.
    fn frame_extents(&self) -> (i32, i32) {
        let atom = self
            .conn
            .intern_atom(false, b"_NET_FRAME_EXTENTS")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        let r = self
            .conn
            .get_property(false, self.id, atom, AtomEnum::CARDINAL, 0, 4)
            .unwrap()
            .reply()
            .unwrap();
        let v: Vec<i32> = r
            .value
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| i32::try_from(u32::from_ne_bytes(c)).unwrap())
            .collect();
        if v.len() == 4 { (v[0], v[2]) } else { (0, 0) }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.id);
        let _ = self.conn.flush();
    }
}

fn uuid_like() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    )
}

fn poll<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    while start.elapsed() < TIMEOUT {
        if let Some(v) = f() {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn is_fill(f: &CapturedFrame, x: u32, y: u32) -> bool {
    f.pixel(x, y) == Some([FILL[0], FILL[1], FILL[2], 0xFF])
}

#[test]
fn enumeration_reports_real_title_class_size_and_monitor() {
    let _guard = DISPLAY_MUTEX.blocking_lock();
    let win = TestWindow::create(40, 40, 160, 100, false);
    let info = win.wait_listed();
    assert_eq!(info.title, win.title);
    assert_eq!(info.app_name, "KonnextTest");
    assert_eq!((info.width, info.height), (160, 100));
    assert!((info.monitor_id as usize) < enumerate_monitors().len());
}

#[test]
fn window_capture_returns_the_known_fill_colour() {
    let _guard = DISPLAY_MUTEX.blocking_lock();
    let win = TestWindow::create(60, 60, 160, 100, false);
    let frame = poll(|| {
        let f = capture_native(ScreenSource::Window {
            window_id: u64::from(win.id),
        })
        .ok()?;
        is_fill(&f, 80, 50).then_some(f)
    })
    .expect("window capture never showed the fill colour");
    assert_eq!((frame.width, frame.height), (160, 100));
    assert_eq!(frame.rgba.len(), 160 * 100 * 4);
    for (x, y) in [(0, 0), (159, 0), (0, 99), (159, 99), (80, 50)] {
        assert!(
            is_fill(&frame, x, y),
            "pixel ({x},{y}) = {:?}",
            frame.pixel(x, y)
        );
    }
}

#[test]
fn monitor_capture_matches_the_monitor_geometry() {
    let _guard = DISPLAY_MUTEX.blocking_lock();
    let monitors = enumerate_monitors();
    let ox = i16::try_from(monitors[0].x + 24).unwrap();
    let oy = i16::try_from(monitors[0].y + 24).unwrap();
    let win = TestWindow::create(ox, oy, 64, 64, false);
    let info = win.wait_listed();
    let px_x = u32::try_from(info.x - monitors[0].x + 32).unwrap();
    let px_y = u32::try_from(info.y - monitors[0].y + 32).unwrap();
    let frame = poll(|| {
        let f = capture_native(ScreenSource::Monitor { monitor_id: 0 }).ok()?;
        is_fill(&f, px_x, px_y).then_some(f)
    })
    .unwrap_or_else(|| {
        let f = capture_native(ScreenSource::Monitor { monitor_id: 0 }).unwrap();
        panic!(
            "monitor capture pixel at ({px_x},{px_y}) = {:?}, win={info:?}, mon0={:?}",
            f.pixel(px_x, px_y),
            monitors[0]
        )
    });
    assert_eq!(
        (frame.width, frame.height),
        (monitors[0].width, monitors[0].height)
    );
    assert_eq!(
        frame.rgba.len(),
        frame.width as usize * frame.height as usize * 4
    );
    let small = frame.downscale_to_fit(320, 180);
    assert!(small.width <= 320 && small.height <= 180);
    assert_eq!(
        small.rgba.len(),
        small.width as usize * small.height as usize * 4
    );
}

#[test]
fn move_window_changes_the_real_geometry() {
    let _guard = DISPLAY_MUTEX.blocking_lock();
    let win = TestWindow::create(50, 50, 160, 100, false);
    let before = win.wait_listed();
    let monitors = enumerate_monitors();
    let cmd = MoveWindowCommand {
        window_id: u64::from(win.id),
        target_monitor_id: 0,
        x: 300,
        y: 220,
        stream_to_peer: false,
    };
    move_window(&cmd).unwrap();
    let (left, top) = win.frame_extents();
    let want = (monitors[0].x + 300 + left, monitors[0].y + 220 + top);
    let after = poll(|| {
        let w = win.find()?;
        ((w.x, w.y) == want).then_some(w)
    })
    .unwrap_or_else(|| {
        panic!(
            "window stayed at {:?}, wanted {want:?}",
            win.find().map(|w| (w.x, w.y))
        )
    });
    assert_ne!((before.x, before.y), (after.x, after.y));
}

#[test]
fn move_to_unknown_monitor_or_window_is_an_error() {
    let _guard = DISPLAY_MUTEX.blocking_lock();
    let win = TestWindow::create(10, 10, 80, 60, false);
    let bad_monitor = MoveWindowCommand {
        window_id: u64::from(win.id),
        target_monitor_id: 999,
        x: 0,
        y: 0,
        stream_to_peer: false,
    };
    assert!(move_window(&bad_monitor).is_err());
    let bad_window = MoveWindowCommand {
        window_id: 0x7fff_fff0,
        target_monitor_id: 0,
        ..bad_monitor
    };
    assert!(move_window(&bad_window).is_err());
}

fn cfg(id: u8, enabled: bool) -> VirtualDisplayConfig {
    VirtualDisplayConfig {
        id,
        name: format!("Konnext {id}"),
        width: 1280,
        height: 720,
        refresh_hz: 60,
        scale_percent: 100,
        enabled,
    }
}

fn live_virtual_monitors() -> usize {
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let reply = conn
        .randr_get_monitors(root, false)
        .unwrap()
        .reply()
        .unwrap();
    let max_id = u8::try_from(MAX_VIRTUAL_DISPLAYS).unwrap();
    let names: Vec<String> = (0..max_id).map(monitor_name).collect();
    reply
        .monitors
        .iter()
        .filter(|m| {
            let atom = conn.get_atom_name(m.name).unwrap().reply().unwrap();
            names.contains(&String::from_utf8_lossy(&atom.name).into_owned())
        })
        .count()
}

#[tokio::test]
async fn randr_virtual_displays_up_to_ten_then_cleanup() {
    let _guard = DISPLAY_MUTEX.lock().await;
    if std::env::var_os("DISPLAY").is_none() {
        blocked("DISPLAY is not set; RandR 1.5 virtual monitors need an X server");
    }
    let mut mgr = VirtualDisplayManager::x11()
        .unwrap_or_else(|e| blocked(&format!("RandR 1.5 unavailable: {e}")));
    let base = live_virtual_monitors();
    for id in 0..u8::try_from(MAX_VIRTUAL_DISPLAYS).unwrap() {
        mgr.apply(cfg(id, true)).await.unwrap();
    }
    assert_eq!(mgr.configs().len(), MAX_VIRTUAL_DISPLAYS);
    assert_eq!(live_virtual_monitors(), base + MAX_VIRTUAL_DISPLAYS);
    // An 11th display is rejected, and so is any id outside 0..10.
    assert!(
        mgr.apply(cfg(u8::try_from(MAX_VIRTUAL_DISPLAYS).unwrap(), true))
            .await
            .is_err()
    );
    // Re-applying an existing id replaces it instead of adding one.
    mgr.apply(cfg(3, true)).await.unwrap();
    assert_eq!(live_virtual_monitors(), base + MAX_VIRTUAL_DISPLAYS);
    // Global extended-display toggle detaches and re-attaches enabled displays without losing configs.
    mgr.set_extended(false).await.unwrap();
    assert!(!mgr.extended_enabled());
    assert_eq!(live_virtual_monitors(), base);
    assert_eq!(mgr.configs().len(), MAX_VIRTUAL_DISPLAYS);
    mgr.set_extended(true).await.unwrap();
    assert!(mgr.extended_enabled());
    assert_eq!(live_virtual_monitors(), base + MAX_VIRTUAL_DISPLAYS);
    // Disabling one display removes its monitor but keeps its configuration.
    mgr.apply(cfg(3, false)).await.unwrap();
    assert_eq!(live_virtual_monitors(), base + MAX_VIRTUAL_DISPLAYS - 1);
    assert_eq!(mgr.configs().len(), MAX_VIRTUAL_DISPLAYS);
    mgr.remove(3).await.unwrap();
    assert!(mgr.remove(3).await.is_err());
    drop(mgr);
    assert_eq!(
        live_virtual_monitors(),
        base,
        "dropping the manager must delete its monitors"
    );
}
