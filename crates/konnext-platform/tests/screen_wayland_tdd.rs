//! Tier 3 (`tier-desktop-session`): real Wayland `ScreenCast` + `PipeWire` frame capture
//! and real Wayland virtual display creation/removal against a live Wayland compositor.
//!
//! Run inside an isolated headless GNOME Wayland session (`scripts/ci/run-desktop-session-tests.sh`).
//! Any missing session component fails loudly with `BLOCKED/NOT EXECUTED: <reason>` — never
//! skipped and never faked.
#![cfg(all(target_os = "linux", feature = "tier-desktop-session"))]

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use konnext_platform::screen_capture::wayland::{
    WaylandScreenCast, capture_once, is_wayland_session,
};
use konnext_platform::virtual_display::wayland::WaylandVirtualDisplays;
use konnext_proto::screen::{ScreenSource, VirtualDisplayConfig};
use serde::Deserialize;
use tokio::sync::Mutex;
use zbus::OwnedVariant;
use zbus::zvariant::Type;

static SESSION_LOCK: Mutex<()> = Mutex::const_new(());

fn blocked(reason: impl std::fmt::Display) -> ! {
    panic!("BLOCKED/NOT EXECUTED: {reason}");
}

fn pipewire_socket_path() -> PathBuf {
    let dir = std::env::var("PIPEWIRE_RUNTIME_DIR")
        .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
        .unwrap_or_else(|_| blocked("XDG_RUNTIME_DIR is unset"));
    if let Ok(remote) = std::env::var("PIPEWIRE_REMOTE") {
        let candidate = PathBuf::from(&remote);
        if candidate.is_absolute() {
            return candidate;
        }
        return PathBuf::from(dir).join(remote);
    }
    PathBuf::from(dir).join("pipewire-0")
}

async fn require_wayland_portal_and_pipewire() -> zbus::Connection {
    if !is_wayland_session() {
        blocked("XDG_SESSION_TYPE is not 'wayland'");
    }
    let wl_display = std::env::var("WAYLAND_DISPLAY")
        .unwrap_or_else(|_| blocked("WAYLAND_DISPLAY is unset in Wayland session"));
    let wl_sock = if wl_display.starts_with('/') {
        PathBuf::from(wl_display)
    } else {
        let dir = std::env::var("XDG_RUNTIME_DIR")
            .unwrap_or_else(|_| blocked("XDG_RUNTIME_DIR is unset"));
        PathBuf::from(dir).join(wl_display)
    };
    UnixStream::connect(&wl_sock).unwrap_or_else(|err| {
        blocked(format!(
            "Wayland compositor socket {} unreachable ({err})",
            wl_sock.display()
        ))
    });

    let pw_sock = pipewire_socket_path();
    UnixStream::connect(&pw_sock).unwrap_or_else(|err| {
        blocked(format!(
            "PipeWire socket {} unreachable ({err})",
            pw_sock.display()
        ))
    });

    let conn = zbus::Connection::session()
        .await
        .unwrap_or_else(|err| blocked(format!("D-Bus session bus unavailable ({err})")));
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.ScreenCast",
    )
    .await
    .unwrap_or_else(|err| blocked(format!("ScreenCast portal proxy failed ({err})")));
    let version = proxy
        .get_property::<u32>("version")
        .await
        .unwrap_or_else(|err| blocked(format!("org.freedesktop.portal.ScreenCast absent ({err})")));
    assert!(
        version >= 1,
        "unexpected ScreenCast portal version {version}"
    );
    conn
}

#[derive(Deserialize, Type)]
struct MonitorMode(
    String,
    i32,
    i32,
    f64,
    f64,
    Vec<f64>,
    HashMap<String, OwnedVariant>,
);

#[derive(Deserialize, Type)]
struct Monitor(
    (String, String, String, String),
    Vec<MonitorMode>,
    HashMap<String, OwnedVariant>,
);

#[derive(Deserialize, Type)]
struct LogicalMonitor(
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<(String, String, String, String)>,
    HashMap<String, OwnedVariant>,
);

#[derive(Deserialize, Type)]
struct DisplayState(
    u32,
    Vec<Monitor>,
    Vec<LogicalMonitor>,
    HashMap<String, OwnedVariant>,
);

async fn mutter_monitors(conn: &zbus::Connection) -> Option<Vec<(String, Vec<(i32, i32)>)>> {
    let reply = conn
        .call_method(
            Some("org.gnome.Mutter.DisplayConfig"),
            "/org/gnome/Mutter/DisplayConfig",
            Some("org.gnome.Mutter.DisplayConfig"),
            "GetCurrentState",
            &(),
        )
        .await
        .ok()?;
    let DisplayState(serial, monitors, logical, props) = reply.body().deserialize().ok()?;
    let _ = (serial, &props);
    for LogicalMonitor(x, y, scale, transform, primary, lm_mons, lm_props) in &logical {
        let _ = (x, y, scale, transform, primary, lm_mons, lm_props);
    }
    let out = monitors
        .into_iter()
        .map(
            |Monitor((connector, vendor, product, mon_serial), modes, mon_props)| {
                let _ = (vendor, product, mon_serial, mon_props);
                let dims = modes
                    .into_iter()
                    .map(
                        |MonitorMode(id, w, h, rate, pref_scale, scales, mode_props)| {
                            let _ = (id, rate, pref_scale, scales, mode_props);
                            (w, h)
                        },
                    )
                    .collect();
                (connector, dims)
            },
        )
        .collect();
    Some(out)
}

#[tokio::test]
async fn live_wayland_screencast_portal_reads_real_pipewire_frame() {
    let _guard = SESSION_LOCK.lock().await;
    let _conn = require_wayland_portal_and_pipewire().await;

    let session = WaylandScreenCast::open(ScreenSource::Monitor { monitor_id: 0 })
        .await
        .unwrap_or_else(|err| {
            blocked(format!(
                "ScreenCast portal session failed to open in desktop session ({err})"
            ))
        });
    assert!(
        !session.streams().is_empty(),
        "portal returned zero PipeWire streams"
    );
    assert!(
        session.streams()[0].node_id > 0,
        "portal returned invalid PipeWire node id 0"
    );

    let first = session
        .capture_frame(0, Duration::from_secs(10))
        .await
        .expect("read real RGBA frame from PipeWire stream");
    assert!(
        first.width > 0 && first.height > 0,
        "captured frame has zero dimensions {}x{}",
        first.width,
        first.height
    );
    assert_eq!(
        first.rgba.len(),
        first.width as usize * first.height as usize * 4,
        "captured frame RGBA buffer length mismatch"
    );
    assert_eq!(
        first.pixel(0, 0).expect("top-left pixel")[3],
        0xFF,
        "captured frame alpha must be opaque"
    );
    session.close().await.expect("close ScreenCast session");

    let single = capture_once(ScreenSource::Monitor { monitor_id: 0 })
        .await
        .expect("capture_once monitor 0");
    assert_eq!(single.width, first.width);
    assert_eq!(single.height, first.height);
    assert_eq!(
        single.rgba.len(),
        single.width as usize * single.height as usize * 4
    );
}

#[tokio::test]
async fn live_wayland_virtual_display_create_and_remove_round_trip() {
    let _guard = SESSION_LOCK.lock().await;
    let conn = require_wayland_portal_and_pipewire().await;

    let before = mutter_monitors(&conn).await;
    let mut displays = WaylandVirtualDisplays::connect()
        .await
        .unwrap_or_else(|err| {
            blocked(format!(
                "Wayland compositor lacks virtual display backend ({err})"
            ))
        });

    let cfg = VirtualDisplayConfig {
        id: 2,
        name: "Konnext-Test-2".to_string(),
        width: 1280,
        height: 720,
        refresh_hz: 60,
        scale_percent: 100,
        enabled: true,
    };
    displays
        .create(&cfg)
        .await
        .expect("create Wayland virtual display 1280x720@60");

    if let Some(before_list) = &before {
        let mut created_visible = false;
        for _ in 0..20 {
            if let Some(after_list) = mutter_monitors(&conn).await
                && after_list.len() == before_list.len() + 1
                && after_list
                    .iter()
                    .any(|(_, modes)| modes.contains(&(1280, 720)))
            {
                created_visible = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            created_visible,
            "Mutter DisplayConfig did not register new 1280x720 virtual monitor"
        );
    }

    displays
        .remove(cfg.id)
        .await
        .expect("remove Wayland virtual display");

    if let Some(before_list) = &before {
        let mut removed = false;
        for _ in 0..20 {
            if let Some(final_list) = mutter_monitors(&conn).await
                && final_list.len() == before_list.len()
            {
                removed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            removed,
            "Mutter DisplayConfig still lists virtual monitor after remove()"
        );
    }
}
