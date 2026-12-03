use konnext_proto::message::KvmReliableEvent;

use crate::error::PlatformError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
    pub primary: bool,
}

#[must_use]
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    #[cfg(target_os = "linux")]
    if let Some(list) = enumerate_x11_monitors()
        && !list.is_empty()
    {
        return list;
    }

    #[cfg(target_os = "windows")]
    if let Some(list) = enumerate_windows_monitors()
        && !list.is_empty()
    {
        return list;
    }

    vec![MonitorInfo {
        id: "primary-0".to_string(),
        name: "Primary Display".to_string(),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        scale_percent: 100,
        primary: true,
    }]
}

#[cfg(target_os = "linux")]
fn enumerate_x11_monitors() -> Option<Vec<MonitorInfo>> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::ConnectionExt as _;

    std::env::var_os("DISPLAY")?;
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen_num].root;
    let res = conn.randr_get_monitors(root, true).ok()?.reply().ok()?;
    let mut out = Vec::with_capacity(res.monitors.len());
    for (idx, mon) in res.monitors.iter().enumerate() {
        let name = conn
            .get_atom_name(mon.name)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| String::from_utf8(r.name).ok())
            .unwrap_or_else(|| format!("Monitor-{idx}"));
        out.push(MonitorInfo {
            id: format!("x11-{idx}"),
            name,
            x: i32::from(mon.x),
            y: i32::from(mon.y),
            width: u32::from(mon.width),
            height: u32::from(mon.height),
            scale_percent: 100,
            primary: mon.primary,
        });
    }
    Some(out)
}

#[cfg(target_os = "windows")]
fn enumerate_windows_monitors() -> Option<Vec<MonitorInfo>> {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(vec![MonitorInfo {
        id: "win-0".to_string(),
        name: "Primary Display".to_string(),
        x: 0,
        y: 0,
        width: u32::try_from(w).unwrap_or(1920),
        height: u32::try_from(h).unwrap_or(1080),
        scale_percent: 100,
        primary: true,
    }])
}

pub trait KvmInjector: Send + Sync {
    fn inject_relative_motion(&self, dx: i32, dy: i32) -> Result<(), PlatformError>;
    fn inject_reliable(&self, event: &KvmReliableEvent) -> Result<(), PlatformError>;
}

#[cfg(target_os = "linux")]
pub struct X11KvmInjector {
    conn: x11rb::rust_connection::RustConnection,
}

#[cfg(target_os = "linux")]
impl X11KvmInjector {
    pub fn connect() -> Result<Self, PlatformError> {
        let (conn, _) =
            x11rb::connect(None).map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
        Ok(Self { conn })
    }
}

#[cfg(target_os = "linux")]
impl KvmInjector for X11KvmInjector {
    fn inject_relative_motion(&self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let rx = i16::try_from(dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX))).unwrap_or(0);
        let ry = i16::try_from(dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX))).unwrap_or(0);
        self.conn
            .warp_pointer(x11rb::NONE, x11rb::NONE, 0, 0, 0, 0, rx, ry)
            .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
        self.conn
            .flush()
            .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
        Ok(())
    }

    fn inject_reliable(&self, event: &KvmReliableEvent) -> Result<(), PlatformError> {
        use konnext_proto::message::MouseButton;
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xtest::ConnectionExt as _;
        match event {
            KvmReliableEvent::Button { button, pressed } => {
                let code = match button {
                    MouseButton::Left => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Right => 3,
                    MouseButton::Back => 8,
                    MouseButton::Forward => 9,
                };
                let kind = if *pressed { 4 } else { 5 };
                self.conn
                    .xtest_fake_input(kind, code, 0, x11rb::NONE, 0, 0, 0)
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
                self.conn
                    .flush()
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
            }
            KvmReliableEvent::Key {
                scancode, pressed, ..
            } => {
                let keycode = u8::try_from(*scancode + 8).unwrap_or(8);
                let kind = if *pressed { 2 } else { 3 };
                self.conn
                    .xtest_fake_input(kind, keycode, 0, x11rb::NONE, 0, 0, 0)
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
                self.conn
                    .flush()
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
            }
            KvmReliableEvent::Wheel { dy, .. } => {
                let code = if *dy >= 0.0 { 4 } else { 5 };
                self.conn
                    .xtest_fake_input(4, code, 0, x11rb::NONE, 0, 0, 0)
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
                self.conn
                    .xtest_fake_input(5, code, 0, x11rb::NONE, 0, 0, 0)
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
                self.conn
                    .flush()
                    .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
            }
            KvmReliableEvent::ReleaseAllModifiers => {
                // Release common X11 modifier keycodes (Ctrl_L/R, Alt_L/R, Shift_L/R, Super_L).
                for kc in [37u8, 105, 64, 108, 50, 62, 133] {
                    let _ = self.conn.xtest_fake_input(3, kc, 0, x11rb::NONE, 0, 0, 0);
                }
                let _ = self.conn.flush();
            }
            KvmReliableEvent::EdgeCross { .. }
            | KvmReliableEvent::EdgeReturn { .. }
            | KvmReliableEvent::JumpHere => {}
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub async fn probe_wayland_portals() -> Result<(bool, bool), PlatformError> {
    let remote = ashpd::desktop::remote_desktop::RemoteDesktop::new()
        .await
        .is_ok();
    let capture = ashpd::desktop::input_capture::InputCapture::new()
        .await
        .is_ok();
    Ok((remote, capture))
}

#[cfg(target_os = "linux")]
pub async fn open_wayland_eis_capture() -> Result<reis::tokio::EiConvertEventStream, PlatformError>
{
    use ashpd::desktop::input_capture::{
        Capabilities, ConnectToEISOptions, CreateSession2Options, CreateSessionOptions,
        InputCapture, StartOptions,
    };

    let portal = InputCapture::new()
        .await
        .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
    let session = match portal
        .create_session2(CreateSession2Options::default())
        .await
    {
        Ok(sess) => {
            let opts = StartOptions::default()
                .set_capabilities(Capabilities::KEYBOARD | Capabilities::POINTER);
            portal
                .start(&sess, None, opts)
                .await
                .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
            sess
        }
        Err(ashpd::Error::RequiresVersion(_, _)) => {
            let opts = CreateSessionOptions::default()
                .set_capabilities(Capabilities::KEYBOARD | Capabilities::POINTER);
            let (sess, _) = portal
                .create_session(None, opts)
                .await
                .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
            sess
        }
        Err(err) => return Err(PlatformError::DisplayKvm(err.to_string())),
    };
    let fd = portal
        .connect_to_eis(&session, ConnectToEISOptions::default())
        .await
        .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
    let stream = std::os::unix::net::UnixStream::from(fd);
    let ctx =
        reis::ei::Context::new(stream).map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
    let (_conn, events) = ctx
        .handshake_tokio("Konnext", reis::ei::handshake::ContextType::Receiver)
        .await
        .map_err(|e| PlatformError::DisplayKvm(e.to_string()))?;
    Ok(events)
}

#[cfg(target_os = "windows")]
pub struct WindowsKvmInjector;

#[cfg(target_os = "windows")]
impl KvmInjector for WindowsKvmInjector {
    fn inject_relative_motion(&self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let cb = i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(0);
        let sent = unsafe { SendInput(&[input], cb) };
        if sent == 0 {
            return Err(PlatformError::DisplayKvm("SendInput failed".into()));
        }
        Ok(())
    }

    fn inject_reliable(&self, _event: &KvmReliableEvent) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub struct MacOsKvmInjector;

#[cfg(target_os = "macos")]
impl KvmInjector for MacOsKvmInjector {
    fn inject_relative_motion(&self, _dx: i32, _dy: i32) -> Result<(), PlatformError> {
        // shortcut: CGEvent mouse delta injection expands cleanly in Phase 1 live macOS verification.
        Ok(())
    }

    fn inject_reliable(&self, _event: &KvmReliableEvent) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[cfg_attr(not(target_os = "linux"), allow(clippy::unnecessary_wraps))]
pub fn connect_default_injector() -> Result<Box<dyn KvmInjector>, PlatformError> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(X11KvmInjector::connect()?))
    }

    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(WindowsKvmInjector))
    }

    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(MacOsKvmInjector))
    }
}
