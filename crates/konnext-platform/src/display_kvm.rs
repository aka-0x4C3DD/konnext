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

    #[cfg(target_os = "macos")]
    if let Some(list) = enumerate_macos_monitors()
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
fn send_win32_inputs(
    inputs: &[windows::Win32::UI::Input::KeyboardAndMouse::INPUT],
) -> Result<(), PlatformError> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, SendInput};
    let cb = i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(0);
    let sent = unsafe { SendInput(inputs, cb) };
    if sent == 0 {
        return Err(PlatformError::DisplayKvm("SendInput failed".into()));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn inject_win32_wheel(dx: f32, dy: f32) -> Result<(), PlatformError> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };

    #[expect(clippy::cast_possible_truncation)]
    let vertical = (dy * 120.0).round() as i32;
    if vertical != 0 {
        send_win32_inputs(&[INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: vertical.cast_unsigned(),
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }])?;
    }
    #[expect(clippy::cast_possible_truncation)]
    let horiz = (dx * 120.0).round() as i32;
    if horiz != 0 {
        send_win32_inputs(&[INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: horiz.cast_unsigned(),
                    dwFlags: MOUSEEVENTF_HWHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }])?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
impl KvmInjector for WindowsKvmInjector {
    fn inject_relative_motion(&self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
        };
        send_win32_inputs(&[INPUT {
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
        }])
    }

    fn inject_reliable(&self, event: &KvmReliableEvent) -> Result<(), PlatformError> {
        use konnext_proto::message::MouseButton;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
            KEYEVENTF_SCANCODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
            MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_XDOWN,
            MOUSEEVENTF_XUP, MOUSEINPUT, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
        };

        match event {
            KvmReliableEvent::Button { button, pressed } => {
                let (dw_flags, mouse_data) = match (button, *pressed) {
                    (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, 1),
                    (MouseButton::Back, false) => (MOUSEEVENTF_XUP, 1),
                    (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, 2),
                    (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, 2),
                };
                send_win32_inputs(&[INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: mouse_data,
                            dwFlags: dw_flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }])?;
            }
            KvmReliableEvent::Key {
                scancode, pressed, ..
            } => {
                let flags = if *pressed {
                    KEYEVENTF_SCANCODE
                } else {
                    KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
                };
                send_win32_inputs(&[INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: u16::try_from(*scancode).unwrap_or(0),
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }])?;
            }
            KvmReliableEvent::Wheel { dx, dy } => inject_win32_wheel(*dx, *dy)?,
            KvmReliableEvent::ReleaseAllModifiers => {
                let inputs: Vec<INPUT> = [VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN]
                    .into_iter()
                    .map(|vk| INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                wScan: 0,
                                dwFlags: KEYEVENTF_KEYUP,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    })
                    .collect();
                let _ = send_win32_inputs(&inputs);
            }
            KvmReliableEvent::EdgeCross { .. }
            | KvmReliableEvent::EdgeReturn { .. }
            | KvmReliableEvent::JumpHere => {}
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn enumerate_macos_monitors() -> Option<Vec<MonitorInfo>> {
    use objc2_core_graphics::{CGDisplayBounds, CGDisplayIsMain, CGError, CGGetActiveDisplayList};

    let mut ids = [0u32; 16];
    let mut count = 0u32;
    let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut count) };
    if err != CGError::Success || count == 0 {
        return None;
    }
    let slice = &ids[..usize::try_from(count).unwrap_or(0).min(ids.len())];
    let out = slice
        .iter()
        .enumerate()
        .map(|(idx, &did)| {
            let bounds = CGDisplayBounds(did);
            MonitorInfo {
                id: format!("macos-{did}"),
                name: if CGDisplayIsMain(did) {
                    "Primary Display".to_string()
                } else {
                    format!("Display {}", idx + 1)
                },
                x: bounds.origin.x.round() as i32,
                y: bounds.origin.y.round() as i32,
                width: bounds.size.width.max(1.0).round() as u32,
                height: bounds.size.height.max(1.0).round() as u32,
                scale_percent: 100,
                primary: CGDisplayIsMain(did),
            }
        })
        .collect();
    Some(out)
}

#[cfg(target_os = "macos")]
pub struct MacOsKvmInjector;

#[cfg(target_os = "macos")]
impl KvmInjector for MacOsKvmInjector {
    fn inject_relative_motion(&self, dx: i32, dy: i32) -> Result<(), PlatformError> {
        use objc2_core_foundation::CGPoint;
        use objc2_core_graphics::{
            CGEvent, CGEventField, CGEventTapLocation, CGEventType, CGMouseButton,
        };

        let cur = CGEvent::new(None).map_or_default(|ev| CGEvent::location(Some(&ev)));
        let next = CGPoint::new(cur.x + f64::from(dx), cur.y + f64::from(dy));
        let ev = CGEvent::new_mouse_event(None, CGEventType::MouseMoved, next, CGMouseButton::Left)
            .ok_or_else(|| {
                PlatformError::DisplayKvm("CGEvent MouseMoved allocation failed".into())
            })?;
        CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventDeltaX, i64::from(dx));
        CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventDeltaY, i64::from(dy));
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
        Ok(())
    }

    fn inject_reliable(&self, event: &KvmReliableEvent) -> Result<(), PlatformError> {
        use konnext_proto::message::MouseButton;
        use objc2_core_graphics::{
            CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, CGScrollEventUnit,
        };

        let cur = CGEvent::new(None).map_or_default(|ev| CGEvent::location(Some(&ev)));
        match event {
            KvmReliableEvent::Button { button, pressed } => {
                let (ev_type, cg_btn) = match (button, *pressed) {
                    (MouseButton::Left, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
                    (MouseButton::Left, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
                    (MouseButton::Right, true) => {
                        (CGEventType::RightMouseDown, CGMouseButton::Right)
                    }
                    (MouseButton::Right, false) => {
                        (CGEventType::RightMouseUp, CGMouseButton::Right)
                    }
                    (_, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center),
                    (_, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center),
                };
                if let Some(ev) = CGEvent::new_mouse_event(None, ev_type, cur, cg_btn) {
                    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
                }
            }
            KvmReliableEvent::Key {
                scancode, pressed, ..
            } => {
                if let Some(vk) = evdev_to_macos_keycode(*scancode)
                    && let Some(ev) = CGEvent::new_keyboard_event(None, vk, *pressed)
                {
                    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
                }
            }
            KvmReliableEvent::Wheel { dx, dy } => {
                #[expect(clippy::cast_possible_truncation)]
                let wy = dy.round() as i32;
                #[expect(clippy::cast_possible_truncation)]
                let wx = dx.round() as i32;
                if let Some(ev) =
                    CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 2, wy, wx, 0)
                {
                    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
                }
            }
            KvmReliableEvent::ReleaseAllModifiers => {
                // Left Command (55), Shift (56), Option (58), Control (59)
                for vk in [55u16, 56, 58, 59] {
                    if let Some(ev) = CGEvent::new_keyboard_event(None, vk, false) {
                        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
                    }
                }
            }
            KvmReliableEvent::EdgeCross { .. }
            | KvmReliableEvent::EdgeReturn { .. }
            | KvmReliableEvent::JumpHere => {}
        }
        Ok(())
    }
}

#[must_use]
pub const fn evdev_to_macos_keycode(scancode: u32) -> Option<u16> {
    match scancode {
        1 => Some(53),         // Escape
        2 => Some(18),         // 1
        3 => Some(19),         // 2
        4 => Some(20),         // 3
        5 => Some(21),         // 4
        6 => Some(23),         // 5
        7 => Some(22),         // 6
        8 => Some(26),         // 7
        9 => Some(28),         // 8
        10 => Some(25),        // 9
        11 => Some(29),        // 0
        14 => Some(51),        // Backspace
        15 => Some(48),        // Tab
        16 => Some(12),        // Q
        17 => Some(13),        // W
        18 => Some(14),        // E
        19 => Some(15),        // R
        20 => Some(17),        // T
        21 => Some(16),        // Y
        22 => Some(32),        // U
        23 => Some(34),        // I
        24 => Some(31),        // O
        25 => Some(35),        // P
        28 => Some(36),        // Return
        29 | 97 => Some(59),   // L/R Ctrl
        30 => Some(0),         // A
        31 => Some(1),         // S
        32 => Some(2),         // D
        33 => Some(3),         // F
        34 => Some(5),         // G
        35 => Some(4),         // H
        36 => Some(38),        // J
        37 => Some(40),        // K
        38 => Some(37),        // L
        42 => Some(56),        // Left Shift
        44 => Some(6),         // Z
        45 => Some(7),         // X
        46 => Some(8),         // C
        47 => Some(9),         // V
        48 => Some(11),        // B
        49 => Some(45),        // N
        50 => Some(46),        // M
        54 => Some(60),        // Right Shift
        56 | 100 => Some(58),  // L/R Alt -> Option
        57 => Some(49),        // Space
        103 => Some(126),      // Up
        105 => Some(123),      // Left
        106 => Some(124),      // Right
        108 => Some(125),      // Down
        125 | 126 => Some(55), // Super -> Command
        _ => None,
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

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err(PlatformError::DisplayKvm(
            "desktop KVM injection is unsupported on this OS".into(),
        ))
    }
}
