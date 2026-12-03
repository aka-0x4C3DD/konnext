//! Tier 3 (`tier-desktop-session`): real checks inside the isolated headless GNOME
//! Wayland session built by `scripts/ci/run-desktop-session-tests.sh`.
//! A missing service fails loudly with `BLOCKED/NOT EXECUTED: ...`, never a skip.
#![cfg(all(target_os = "linux", feature = "tier-desktop-session"))]

mod common;

use std::{collections::HashMap, os::unix::net::UnixStream, path::PathBuf, process::Command};

use common::blocked;
use serde::Deserialize;
use zbus::{OwnedVariant, zvariant::Type};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

async fn session_bus() -> zbus::Connection {
    match zbus::Connection::session().await {
        Ok(conn) => conn,
        Err(err) => blocked(&format!("no D-Bus session bus ({err})")),
    }
}

async fn portal_version(conn: &zbus::Connection, interface: &str) -> u32 {
    let proxy = zbus::Proxy::new(conn, PORTAL_DEST, PORTAL_PATH, interface.to_owned())
        .await
        .unwrap_or_else(|err| blocked(&format!("{interface} proxy failed ({err})")));
    proxy
        .get_property::<u32>("version")
        .await
        .unwrap_or_else(|err| {
            blocked(&format!(
                "{interface} not provided by xdg-desktop-portal + the GNOME backend ({err})"
            ))
        })
}

#[tokio::test]
async fn portals_screencast_remotedesktop_inputcapture_are_present() {
    let conn = session_bus().await;
    for interface in [
        "org.freedesktop.portal.ScreenCast",
        "org.freedesktop.portal.RemoteDesktop",
        "org.freedesktop.portal.InputCapture",
    ] {
        let version = portal_version(&conn, interface).await;
        assert!(version >= 1, "{interface} reports version {version}");
        println!("{interface} version {version}");
    }
}

fn pipewire_socket() -> PathBuf {
    if let Ok(remote) = std::env::var("PIPEWIRE_REMOTE") {
        let path = PathBuf::from(&remote);
        if path.is_absolute() {
            return path;
        }
        let dir = std::env::var("PIPEWIRE_RUNTIME_DIR")
            .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
            .unwrap_or_else(|_| blocked("XDG_RUNTIME_DIR unset"));
        return PathBuf::from(dir).join(remote);
    }
    let dir = std::env::var("PIPEWIRE_RUNTIME_DIR")
        .or_else(|_| std::env::var("XDG_RUNTIME_DIR"))
        .unwrap_or_else(|_| blocked("XDG_RUNTIME_DIR unset"));
    PathBuf::from(dir).join("pipewire-0")
}

#[test]
fn pipewire_daemon_answers_on_its_socket() {
    let socket = pipewire_socket();
    if let Err(err) = UnixStream::connect(&socket) {
        blocked(&format!(
            "PipeWire daemon unreachable at {} ({err})",
            socket.display()
        ));
    }
    let out = Command::new("pw-cli")
        .args(["info", "0"])
        .output()
        .unwrap_or_else(|err| {
            blocked(&format!(
                "pw-cli not runnable ({err}); install pipewire-bin"
            ))
        });
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("core"),
        "pw-cli info 0 failed ({}): {text} {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let nodes = Command::new("pw-cli")
        .args(["ls", "Node"])
        .output()
        .unwrap_or_else(|err| blocked(&format!("pw-cli ls Node failed ({err})")));
    let nodes_text = String::from_utf8_lossy(&nodes.stdout);
    assert!(
        nodes.status.success()
            && nodes_text.contains("konnext-virtual-sink")
            && nodes_text.contains("konnext-virtual-source"),
        "PipeWire missing virtual audio sink/source: {nodes_text}"
    );
    let pactl = Command::new("pactl")
        .arg("info")
        .output()
        .unwrap_or_else(|err| {
            blocked(&format!(
                "pactl not runnable ({err}); install pulseaudio-utils"
            ))
        });
    let pactl_text = String::from_utf8_lossy(&pactl.stdout);
    assert!(
        pactl.status.success()
            && pactl_text.contains("Default Sink: konnext-virtual-sink")
            && pactl_text.contains("Default Source: konnext-virtual-source"),
        "PipeWire-Pulse default sink/source mismatch: {pactl_text}"
    );
}

#[test]
fn wayland_compositor_socket_accepts_clients() {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| {
        blocked("WAYLAND_DISPLAY unset: no Wayland compositor in this session")
    });
    let socket = if display.starts_with('/') {
        PathBuf::from(display)
    } else {
        let dir =
            std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| blocked("XDG_RUNTIME_DIR unset"));
        PathBuf::from(dir).join(display)
    };
    if let Err(err) = UnixStream::connect(&socket) {
        blocked(&format!(
            "Wayland socket {} refused ({err})",
            socket.display()
        ));
    }
}

#[test]
fn isolated_x11_display_supports_randr_1_5() {
    use x11rb::{connection::Connection as _, protocol::randr::ConnectionExt as _};

    let display = std::env::var("DISPLAY")
        .unwrap_or_else(|_| blocked("DISPLAY unset: no isolated X11 server in this session"));
    let (conn, screen_num) = x11rb::connect(Some(&display))
        .unwrap_or_else(|err| blocked(&format!("X11 server {display} unreachable ({err})")));
    let ver = conn
        .randr_query_version(1, 5)
        .unwrap_or_else(|err| blocked(&format!("RandR query failed on {display} ({err})")))
        .reply()
        .unwrap_or_else(|err| blocked(&format!("RandR unavailable on {display} ({err})")));
    assert!(
        (ver.major_version, ver.minor_version) >= (1, 5),
        "RandR >= 1.5 required on {display}, got {}.{}",
        ver.major_version,
        ver.minor_version
    );
    let root = conn.setup().roots[screen_num].root;
    conn.randr_get_monitors(root, false)
        .unwrap_or_else(|err| {
            blocked(&format!(
                "RandR GetMonitors send failed on {display} ({err})"
            ))
        })
        .reply()
        .unwrap_or_else(|err| blocked(&format!("RandR GetMonitors failed on {display} ({err})")));
}

// org.gnome.Mutter.DisplayConfig.GetCurrentState: `ua((ssss)a(siiddada{sv})a{sv})
// a(iiduba(ssss)a{sv})a{sv}`.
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

#[tokio::test]
async fn wayland_virtual_monitor_is_present() {
    let conn = session_bus().await;
    let reply = conn
        .call_method(
            Some("org.gnome.Mutter.DisplayConfig"),
            "/org/gnome/Mutter/DisplayConfig",
            Some("org.gnome.Mutter.DisplayConfig"),
            "GetCurrentState",
            &(),
        )
        .await
        .unwrap_or_else(|err| blocked(&format!("org.gnome.Mutter.DisplayConfig missing ({err})")));
    let state: DisplayState = reply.body().deserialize().expect("decode GetCurrentState");
    let DisplayState(serial, monitors, logical, props) = state;
    let _ = (serial, &props);
    let virtual_monitor = monitors
        .iter()
        .find(|Monitor((connector, ..), ..)| connector.starts_with("Meta-"))
        .unwrap_or_else(|| {
            blocked(&format!(
                "no mutter virtual monitor (connectors: {:?})",
                monitors.iter().map(|m| &(m.0).0).collect::<Vec<_>>()
            ))
        });
    let Monitor((connector, vendor, product, mon_serial), modes, mon_props) = virtual_monitor;
    let _ = (vendor, product, mon_serial, mon_props);
    assert!(
        modes.iter().any(
            |MonitorMode(id, w, h, rate, pref_scale, scales, mode_props)| {
                let _ = (id, rate, pref_scale, scales, mode_props);
                *w >= 640 && *h >= 480
            }
        ),
        "{connector} exposes no usable mode"
    );
    assert!(
        logical.iter().any(
            |LogicalMonitor(x, y, scale, transform, primary, lm_monitors, lm_props)| {
                let _ = (x, y, scale, transform, primary, lm_props);
                lm_monitors.iter().any(|(c, ..)| c == connector)
            }
        ),
        "{connector} is not part of an active logical monitor"
    );
}
