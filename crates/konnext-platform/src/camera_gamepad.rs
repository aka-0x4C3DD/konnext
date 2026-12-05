//! Camera sharing, virtual camera output and gamepad forwarding.
//!
//! * **Camera capture** (Linux `V4L2`, raw `ioctl`s via `libc`): enumerate `/dev/video*` capture
//!   nodes and stream frames with `mmap` buffers (`MJPEG` is forwarded as `Jpeg`, `YUYV` is
//!   converted to `Rgba8` for the wire; the raw bytes stay available on [`RawFrame`]).
//! * **Virtual camera** (Linux `v4l2loopback`): write real `YUYV` or `MJPEG` frames to a loopback
//!   output node.
//! * **Gamepad**: poll physical pads with `gilrs` into [`KvmDatagram::GamepadInput`] and replay
//!   received datagrams through a `/dev/uinput` virtual pad (Linux only).
//!
//! Windows/`macOS` camera access and gamepad injection are not implemented: every such entry point
//! returns [`CameraError::Unsupported`], never a fake success. Peer-facing capability checks live
//! in the core crate, not here.
//!
//! Kernel ABI structs are `#[repr(C)]` and sized for 64-bit Linux (`x86_64`/`aarch64`); the Linux
//! backend is compiled only there, other targets get the `Unsupported` backend.

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use konnext_proto::error::ProtoError;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::{CameraDeviceInfo, CameraFrameMeta};
use konnext_proto::message::KvmDatagram;
use konnext_proto::screen::{FrameFormat, MAX_NAME_BYTES};
use thiserror::Error;
use uuid::Uuid;

/// Errors from the camera, virtual camera and gamepad backends.
#[derive(Debug, Error)]
pub enum CameraError {
    #[error("{what} is not supported on this operating system")]
    Unsupported { what: &'static str },
    #[error("{path} is unavailable: {source}")]
    Unavailable {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("{op} failed: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("device cannot do that: {0}")]
    Device(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("no frame arrived within {0:?}")]
    Timeout(Duration),
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
}

/// Pixel formats Konnext can capture from or write to a `V4L2` node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Packed 4:2:2 (`Y0 U Y1 V`), 2 bytes per pixel.
    Yuyv,
    /// Motion-JPEG, one JPEG image per frame.
    Mjpeg,
}

impl PixelFormat {
    /// `V4L2` fourcc code (`v4l2_fourcc`, little-endian packing).
    #[must_use]
    pub const fn fourcc(self) -> u32 {
        match self {
            Self::Yuyv => u32::from_le_bytes(*b"YUYV"),
            Self::Mjpeg => u32::from_le_bytes(*b"MJPG"),
        }
    }

    #[must_use]
    pub const fn from_fourcc(code: u32) -> Option<Self> {
        if code == Self::Yuyv.fourcc() {
            Some(Self::Yuyv)
        } else if code == Self::Mjpeg.fourcc() {
            Some(Self::Mjpeg)
        } else {
            None
        }
    }
}

/// One capture mode advertised by a camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraMode {
    pub pixel: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u8,
}

/// A capture-capable camera node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    pub path: PathBuf,
    pub info: CameraDeviceInfo,
    pub modes: Vec<CameraMode>,
}

/// Requested capture settings (the driver may adjust the size; read it back from the capture).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRequest {
    pub width: u32,
    pub height: u32,
    pub fps: u8,
    /// Tried first; the other supported format is the fallback.
    pub prefer: PixelFormat,
}

/// A frame exactly as the driver delivered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    pub pixel: PixelFormat,
    pub width: u32,
    pub height: u32,
    /// Bytes per row for `Yuyv` (ignored for `Mjpeg`).
    pub stride: u32,
    pub sequence: u32,
    pub data: Vec<u8>,
}

impl RawFrame {
    /// Convert to the wire representation: `Mjpeg` -> `Jpeg` unchanged, `Yuyv` -> `Rgba8`.
    pub fn into_wire(
        self,
        stream_id: Uuid,
        seq: u64,
    ) -> Result<(CameraFrameMeta, Vec<u8>), CameraError> {
        let (format, payload) = match self.pixel {
            PixelFormat::Mjpeg => (FrameFormat::Jpeg, self.data),
            PixelFormat::Yuyv => (
                FrameFormat::Rgba8,
                yuyv_to_rgba(self.width, self.height, self.stride, &self.data)?,
            ),
        };
        let meta = build_frame_meta(stream_id, seq, format, self.width, self.height, &payload)?;
        Ok((meta, payload))
    }
}

/// Convert packed `YUYV` (`BT.601` limited range) to `RGBA8` with opaque alpha.
pub fn yuyv_to_rgba(
    width: u32,
    height: u32,
    stride: u32,
    data: &[u8],
) -> Result<Vec<u8>, CameraError> {
    let (width_px, height_px, row_stride) = (width as usize, height as usize, stride as usize);
    if width_px == 0
        || height_px == 0
        || !width_px.is_multiple_of(2)
        || row_stride < width_px * 2
        || data.len() < row_stride * (height_px - 1) + width_px * 2
    {
        return Err(CameraError::Invalid(format!(
            "YUYV buffer of {} bytes does not hold {width}x{height} (stride {row_stride})",
            data.len()
        )));
    }
    let mut out = Vec::with_capacity(width_px * height_px * 4);
    for row in 0..height_px {
        let row_bytes = &data[row * row_stride..row * row_stride + width_px * 2];
        for quad in row_bytes.as_chunks::<4>().0 {
            let (cb, cr) = (i32::from(quad[1]) - 128, i32::from(quad[3]) - 128);
            for luma in [quad[0], quad[2]] {
                let scaled = 298 * (i32::from(luma) - 16) + 128;
                let rgb = [
                    scaled + 409 * cr,
                    scaled - 100 * cb - 208 * cr,
                    scaled + 516 * cb,
                ];
                out.extend(rgb.map(|ch| u8::try_from((ch >> 8).clamp(0, 255)).unwrap_or(u8::MAX)));
                out.push(u8::MAX);
            }
        }
    }
    Ok(out)
}

/// Convert `RGBA8` to packed `YUYV` (`BT.601` limited range) for virtual-camera output.
pub fn rgba_to_yuyv(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, CameraError> {
    let (width_px, height_px) = (width as usize, height as usize);
    let expected = width_px.saturating_mul(height_px).saturating_mul(4);
    if width_px == 0 || height_px == 0 || !width_px.is_multiple_of(2) || rgba.len() != expected {
        return Err(CameraError::Invalid(format!(
            "RGBA8 buffer of {} bytes does not match even {width}x{height}",
            rgba.len()
        )));
    }
    let mut out = Vec::with_capacity(width_px * height_px * 2);
    for pair in rgba.as_chunks::<8>().0 {
        let (r0, g0, b0) = (i32::from(pair[0]), i32::from(pair[1]), i32::from(pair[2]));
        let (r1, g1, b1) = (i32::from(pair[4]), i32::from(pair[5]), i32::from(pair[6]));
        let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;
        let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;
        let r_avg = i32::midpoint(r0, r1);
        let g_avg = i32::midpoint(g0, g1);
        let b_avg = i32::midpoint(b0, b1);
        let cb = ((-38 * r_avg - 74 * g_avg + 112 * b_avg + 128) >> 8) + 128;
        let cr = ((112 * r_avg - 94 * g_avg - 18 * b_avg + 128) >> 8) + 128;
        out.extend([y0, cb, y1, cr].map(|val| u8::try_from(val.clamp(0, 255)).unwrap_or(u8::MAX)));
    }
    Ok(out)
}

/// Build a validated [`CameraFrameMeta`] (length + `BLAKE3` hash of `payload`).
pub fn build_frame_meta(
    stream_id: Uuid,
    seq: u64,
    format: FrameFormat,
    width: u32,
    height: u32,
    payload: &[u8],
) -> Result<CameraFrameMeta, CameraError> {
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| CameraError::Invalid("camera frame larger than 4 GiB".into()))?;
    let meta = CameraFrameMeta {
        stream_id,
        seq,
        format,
        width,
        height,
        payload_len,
        blake3_hash: *blake3::hash(payload).as_bytes(),
    };
    meta.validate()?;
    Ok(meta)
}

/// `true` when `meta` is in range and describes exactly `payload` (length and `BLAKE3` hash).
#[must_use]
pub fn verify_frame(meta: &CameraFrameMeta, payload: &[u8]) -> bool {
    meta.validate().is_ok()
        && u32::try_from(payload.len()).is_ok_and(|n| n == meta.payload_len)
        && blake3::hash(payload) == blake3::Hash::from_bytes(meta.blake3_hash)
}

/// A `v4l2loopback` (or any `V4L2_CAP_VIDEO_OUTPUT`) node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualCameraDevice {
    pub path: PathBuf,
    pub card: String,
    pub driver: String,
}

/// State of an open virtual-camera writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualCameraStatus {
    pub device: VirtualCameraDevice,
    pub pixel: PixelFormat,
    pub width: u32,
    pub height: u32,
}

#[cfg_attr(
    not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
    allow(dead_code)
)]
fn clamp_name(name: &str, fallback: &str) -> String {
    let name = name.trim();
    let name = if name.is_empty() { fallback } else { name };
    let mut end = name.len().min(MAX_NAME_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_owned()
}

// ---------------------------------------------------------------------------------------------
// Gamepad: polling, button/axis mapping
// ---------------------------------------------------------------------------------------------

/// Stable bit positions of `GamepadInput::buttons_mask` (part of the wire contract; never renumber).
pub mod button {
    pub const SOUTH: u32 = 1 << 0;
    pub const EAST: u32 = 1 << 1;
    pub const WEST: u32 = 1 << 2;
    pub const NORTH: u32 = 1 << 3;
    pub const LEFT_SHOULDER: u32 = 1 << 4;
    pub const RIGHT_SHOULDER: u32 = 1 << 5;
    pub const SELECT: u32 = 1 << 6;
    pub const START: u32 = 1 << 7;
    pub const MODE: u32 = 1 << 8;
    pub const LEFT_THUMB: u32 = 1 << 9;
    pub const RIGHT_THUMB: u32 = 1 << 10;
    pub const DPAD_UP: u32 = 1 << 11;
    pub const DPAD_DOWN: u32 = 1 << 12;
    pub const DPAD_LEFT: u32 = 1 << 13;
    pub const DPAD_RIGHT: u32 = 1 << 14;
    pub const C: u32 = 1 << 15;
    pub const Z: u32 = 1 << 16;
    /// Digital state of the analogue left trigger (`lt` carries the analogue value).
    pub const LEFT_TRIGGER: u32 = 1 << 17;
    /// Digital state of the analogue right trigger (`rt` carries the analogue value).
    pub const RIGHT_TRIGGER: u32 = 1 << 18;
    /// Union of every defined bit; peers' unknown bits are dropped on injection.
    pub const ALL: u32 = (1 << 19) - 1;
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const GILRS_BUTTONS: [(gilrs::Button, u32); 19] = [
    (gilrs::Button::South, button::SOUTH),
    (gilrs::Button::East, button::EAST),
    (gilrs::Button::West, button::WEST),
    (gilrs::Button::North, button::NORTH),
    (gilrs::Button::LeftTrigger, button::LEFT_SHOULDER),
    (gilrs::Button::RightTrigger, button::RIGHT_SHOULDER),
    (gilrs::Button::Select, button::SELECT),
    (gilrs::Button::Start, button::START),
    (gilrs::Button::Mode, button::MODE),
    (gilrs::Button::LeftThumb, button::LEFT_THUMB),
    (gilrs::Button::RightThumb, button::RIGHT_THUMB),
    (gilrs::Button::DPadUp, button::DPAD_UP),
    (gilrs::Button::DPadDown, button::DPAD_DOWN),
    (gilrs::Button::DPadLeft, button::DPAD_LEFT),
    (gilrs::Button::DPadRight, button::DPAD_RIGHT),
    (gilrs::Button::C, button::C),
    (gilrs::Button::Z, button::Z),
    (gilrs::Button::LeftTrigger2, button::LEFT_TRIGGER),
    (gilrs::Button::RightTrigger2, button::RIGHT_TRIGGER),
];

/// Scale a normalised stick axis (-1.0..=1.0, `NaN` -> 0) to the wire `i16`.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // clamped to [-32767, 32767] before the cast
pub fn scale_axis(value: f32) -> i16 {
    if value.is_nan() {
        return 0;
    }
    (value.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

/// Scale a normalised trigger (0.0..=1.0, `NaN` -> 0) to the wire `u8`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to [0, 255]
pub fn scale_trigger(value: f32) -> u8 {
    if value.is_nan() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u8
}

/// One gamepad snapshot in wire units. `+Y` is stick-up (`gilrs` convention); the Linux injector
/// negates Y because `evdev`'s Y grows downwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GamepadState {
    pub buttons_mask: u32,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
}

impl GamepadState {
    #[must_use]
    pub fn from_datagram(dgram: &KvmDatagram) -> Option<Self> {
        match *dgram {
            KvmDatagram::GamepadInput {
                buttons_mask,
                lx,
                ly,
                rx,
                ry,
                lt,
                rt,
                ..
            } => Some(Self {
                buttons_mask,
                lx,
                ly,
                rx,
                ry,
                lt,
                rt,
            }),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_datagram(self, controller_id: u8, seq: u64) -> KvmDatagram {
        KvmDatagram::GamepadInput {
            controller_id,
            seq,
            buttons_mask: self.buttons_mask,
            lx: self.lx,
            ly: self.ly,
            rx: self.rx,
            ry: self.ry,
            lt: self.lt,
            rt: self.rt,
        }
    }

    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    fn from_gilrs(pad: &gilrs::Gamepad<'_>) -> Self {
        use gilrs::{Axis, Button};
        let mut buttons_mask = GILRS_BUTTONS
            .iter()
            .filter(|(btn, _)| pad.is_pressed(*btn))
            .fold(0, |mask, (_, bit)| mask | bit);
        // Hat-style D-pads report as axes; fold them into the same bits.
        let (hat_x, hat_y) = (pad.value(Axis::DPadX), pad.value(Axis::DPadY));
        for (active, bit) in [
            (hat_y > 0.5, button::DPAD_UP),
            (hat_y < -0.5, button::DPAD_DOWN),
            (hat_x < -0.5, button::DPAD_LEFT),
            (hat_x > 0.5, button::DPAD_RIGHT),
        ] {
            if active {
                buttons_mask |= bit;
            }
        }
        let trigger = |btn: Button| {
            pad.button_data(btn)
                .map_or(0.0, gilrs::ev::state::ButtonData::value)
        };
        Self {
            buttons_mask,
            lx: scale_axis(pad.value(Axis::LeftStickX)),
            ly: scale_axis(pad.value(Axis::LeftStickY)),
            rx: scale_axis(pad.value(Axis::RightStickX)),
            ry: scale_axis(pad.value(Axis::RightStickY)),
            lt: scale_trigger(trigger(Button::LeftTrigger2)),
            rt: scale_trigger(trigger(Button::RightTrigger2)),
        }
    }
}

/// A connected physical gamepad, for the UI list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamepadInfo {
    pub controller_id: u8,
    pub name: String,
    pub connected: bool,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod desktop_gamepad {
    use super::{
        BTreeSet, CameraError, GamepadInfo, GamepadState, HashMap, KvmDatagram, clamp_name, io,
    };

    /// Polls physical gamepads through `gilrs`.
    pub struct GamepadReader {
        gilrs: gilrs::Gilrs,
        seqs: HashMap<u8, u64>,
    }

    fn controller_id(id: gilrs::GamepadId) -> u8 {
        u8::try_from(usize::from(id)).unwrap_or(u8::MAX)
    }

    impl GamepadReader {
        pub fn new() -> Result<Self, CameraError> {
            match gilrs::Gilrs::new() {
                Ok(gilrs) => Ok(Self {
                    gilrs,
                    seqs: HashMap::new(),
                }),
                Err(gilrs::Error::NotImplemented(_)) => Err(CameraError::Unsupported {
                    what: "gamepad input",
                }),
                Err(other) => Err(CameraError::Io {
                    op: "initialise gilrs",
                    source: io::Error::other(other.to_string()),
                }),
            }
        }

        /// Currently connected pads (cheap; call from a UI tick).
        #[must_use]
        pub fn pads(&self) -> Vec<GamepadInfo> {
            self.gilrs
                .gamepads()
                .map(|(id, pad)| GamepadInfo {
                    controller_id: controller_id(id),
                    name: clamp_name(pad.name(), "Gamepad"),
                    connected: pad.is_connected(),
                })
                .collect()
        }

        /// Drain pending events and return one `GamepadInput` datagram per pad that changed, with a
        /// per-controller monotonically increasing `seq` (starting at 1).
        pub fn poll(&mut self) -> Vec<KvmDatagram> {
            let mut changed = BTreeSet::new();
            while let Some(event) = self.gilrs.next_event() {
                if !matches!(
                    event.event,
                    gilrs::EventType::Disconnected | gilrs::EventType::Dropped
                ) {
                    changed.insert(usize::from(event.id));
                }
            }
            let mut out = Vec::new();
            for raw in changed {
                let Some((id, pad)) = self
                    .gilrs
                    .gamepads()
                    .find(|(id, _)| usize::from(*id) == raw)
                else {
                    continue;
                };
                let state = GamepadState::from_gilrs(&pad);
                let cid = controller_id(id);
                let seq = self.seqs.entry(cid).or_insert(0);
                *seq += 1;
                out.push(state.to_datagram(cid, *seq));
            }
            out
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use desktop_gamepad::GamepadReader;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod mobile_gamepad {
    use super::{CameraError, GamepadInfo, KvmDatagram};

    /// Gamepad polling handle (mobile controllers use Android/iOS platform bridge).
    pub struct GamepadReader(std::convert::Infallible);

    impl GamepadReader {
        pub fn new() -> Result<Self, CameraError> {
            Err(CameraError::Unsupported {
                what: "gamepad input",
            })
        }

        #[must_use]
        pub const fn pads(&self) -> Vec<GamepadInfo> {
            match self.0 {}
        }

        pub const fn poll(&mut self) -> Vec<KvmDatagram> {
            match self.0 {}
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub use mobile_gamepad::GamepadReader;

/// Default inactivity window after which held remote gamepad inputs and virtual controllers are
/// automatically released and torn down.
pub const GAMEPAD_IDLE_RELEASE_TIMEOUT: Duration = Duration::from_secs(30);

/// Cross-platform availability of local virtual gamepad injection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GamepadInjectorState {
    #[default]
    Ready,
    Unavailable {
        reason: String,
    },
    /// `macOS` can capture and send local physical gamepads to peers, but Apple HID `DriverKit`
    /// entitlement limits prevent third-party apps from hosting a local virtual gamepad.
    SendOnlyMacOs {
        reason: String,
    },
    UnsupportedOs {
        reason: String,
    },
}

/// Probe local OS support for hosting a virtual gamepad (`uinput` on Linux, `ViGEmBus` on Windows,
/// send-only on `macOS`).
#[must_use]
pub fn probe_gamepad_injector_state() -> GamepadInjectorState {
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        match std::fs::OpenOptions::new().write(true).open("/dev/uinput") {
            Ok(_) => GamepadInjectorState::Ready,
            Err(err) => GamepadInjectorState::Unavailable {
                reason: format!(
                    "/dev/uinput is unavailable ({err}); load uinput with write access to inject remote controllers."
                ),
            },
        }
    }
    #[cfg(target_os = "windows")]
    {
        let status = crate::win_mac_drivers::probe_vigembus();
        if status.installed {
            GamepadInjectorState::Ready
        } else {
            GamepadInjectorState::Unavailable {
                reason: status.setup_hint.map_or(status.detail.clone(), |hint| {
                    format!("{} {hint}", status.detail)
                }),
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        GamepadInjectorState::SendOnlyMacOs {
            reason: "macOS can capture and forward physical controllers to peers (send-only); hosting a virtual gamepad requires Apple HID DriverKit system entitlements.".to_owned(),
        }
    }
    #[cfg(not(any(
        all(target_os = "linux", target_pointer_width = "64"),
        target_os = "windows",
        target_os = "macos"
    )))]
    {
        GamepadInjectorState::UnsupportedOs {
            reason: "Virtual gamepad injection is not implemented on this operating system."
                .to_owned(),
        }
    }
}

/// Neutral release instruction emitted by [`GamepadIdleTracker`] when a virtual pad idles out or
/// its owning peer disconnects / loses `Capability::Kvm`.
#[derive(Debug, Clone, PartialEq)]
pub struct GamepadReleaseDirective {
    pub peer_fp: CertFingerprint,
    pub controller_id: u8,
    pub neutral_datagram: KvmDatagram,
}

#[derive(Debug, Clone)]
struct TrackedController {
    activity_at: Instant,
    seq: u64,
}

/// Watchdog tracking active remote virtual controllers and enforcing the 30-second idle
/// auto-release as well as immediate teardown on capability revocation or peer disconnect.
#[derive(Debug)]
pub struct GamepadIdleTracker {
    timeout: Duration,
    active: HashMap<(CertFingerprint, u8), TrackedController>,
}

impl Default for GamepadIdleTracker {
    fn default() -> Self {
        Self::new(GAMEPAD_IDLE_RELEASE_TIMEOUT)
    }
}

impl GamepadIdleTracker {
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            active: HashMap::new(),
        }
    }

    #[must_use]
    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Record a peer `GamepadInput` datagram at `now`. Returns `false` if `dgram` is not a gamepad
    /// input or has a stale sequence number.
    pub fn record_input_at(
        &mut self,
        peer_fp: CertFingerprint,
        dgram: &KvmDatagram,
        now: Instant,
    ) -> bool {
        let KvmDatagram::GamepadInput {
            controller_id, seq, ..
        } = *dgram
        else {
            return false;
        };
        let Some(_state) = GamepadState::from_datagram(dgram) else {
            return false;
        };
        if let Some(existing) = self.active.get_mut(&(peer_fp, controller_id)) {
            if seq <= existing.seq {
                return false;
            }
            existing.activity_at = now;
            existing.seq = seq;
            return true;
        }
        self.active.insert(
            (peer_fp, controller_id),
            TrackedController {
                activity_at: now,
                seq,
            },
        );
        true
    }

    /// Convenience wrapper recording a datagram at `Instant::now()`.
    pub fn record_input(&mut self, peer_fp: CertFingerprint, dgram: &KvmDatagram) -> bool {
        self.record_input_at(peer_fp, dgram, Instant::now())
    }

    /// Release any virtual controller whose last input is at least `timeout` older than `now`.
    pub fn poll_expired_at(&mut self, now: Instant) -> Vec<GamepadReleaseDirective> {
        let mut expired_keys: Vec<(CertFingerprint, u8)> = self
            .active
            .iter()
            .filter_map(|(&key, entry)| {
                (now.saturating_duration_since(entry.activity_at) >= self.timeout).then_some(key)
            })
            .collect();
        expired_keys.sort_by_key(|(fp, cid)| (fp.0, *cid));
        self.drain_keys(&expired_keys)
    }

    /// Release any virtual controller idle at `Instant::now()`.
    pub fn poll_expired(&mut self) -> Vec<GamepadReleaseDirective> {
        self.poll_expired_at(Instant::now())
    }

    /// Immediately release all held inputs and tear down virtual devices owned by `peer_fp`
    /// (called on `Capability::Kvm` revocation or disconnect).
    pub fn revoke_or_disconnect_peer(
        &mut self,
        peer_fp: &CertFingerprint,
    ) -> Vec<GamepadReleaseDirective> {
        let mut keys: Vec<(CertFingerprint, u8)> = self
            .active
            .keys()
            .filter(|(fp, _)| fp == peer_fp)
            .copied()
            .collect();
        keys.sort_by_key(|(fp, cid)| (fp.0, *cid));
        self.drain_keys(&keys)
    }

    fn drain_keys(&mut self, keys: &[(CertFingerprint, u8)]) -> Vec<GamepadReleaseDirective> {
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = self.active.remove(key) {
                let neutral_datagram =
                    GamepadState::default().to_datagram(key.1, entry.seq.saturating_add(1));
                out.push(GamepadReleaseDirective {
                    peer_fp: key.0,
                    controller_id: key.1,
                    neutral_datagram,
                });
            }
        }
        out
    }
}

/// Cross-platform virtual gamepad host combining native device injection (`uinput` / `ViGEmBus`)
/// with [`GamepadIdleTracker`] auto-release and immediate revoke/disconnect teardown.
pub struct VirtualGamepadSession {
    tracker: GamepadIdleTracker,
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    devices: HashMap<(CertFingerprint, u8), UinputGamepad>,
    #[cfg(target_os = "windows")]
    vigem: Option<crate::win_mac_drivers::windows::VigEmClient>,
    #[cfg(target_os = "windows")]
    devices: HashMap<(CertFingerprint, u8), crate::win_mac_drivers::windows::VigEmTarget>,
}

impl Default for VirtualGamepadSession {
    fn default() -> Self {
        Self::new(GAMEPAD_IDLE_RELEASE_TIMEOUT)
    }
}

impl VirtualGamepadSession {
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            tracker: GamepadIdleTracker::new(timeout),
            #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
            devices: HashMap::new(),
            #[cfg(target_os = "windows")]
            vigem: None,
            #[cfg(target_os = "windows")]
            devices: HashMap::new(),
        }
    }

    /// Inject `dgram` into the OS virtual controller for `(peer_fp, controller_id)`.
    pub fn inject(
        &mut self,
        peer_fp: CertFingerprint,
        dgram: &KvmDatagram,
    ) -> Result<(), CameraError> {
        let KvmDatagram::GamepadInput { controller_id, .. } = *dgram else {
            return Err(CameraError::Invalid("not a GamepadInput datagram".into()));
        };
        if !self.tracker.record_input(peer_fp, dgram) {
            return Ok(());
        }
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.devices.entry((peer_fp, controller_id))
            {
                let pad = UinputGamepad::create(&format!("Konnext Gamepad {controller_id}"))?;
                entry.insert(pad);
            }
            if let Some(pad) = self.devices.get_mut(&(peer_fp, controller_id)) {
                pad.inject(dgram)?;
            }
            Ok(())
        }
        #[cfg(target_os = "windows")]
        {
            let state = GamepadState::from_datagram(dgram)
                .ok_or_else(|| CameraError::Invalid("not a GamepadInput datagram".into()))?;
            if self.vigem.is_none() {
                self.vigem = Some(crate::win_mac_drivers::windows::VigEmClient::connect()?);
            }
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.devices.entry((peer_fp, controller_id))
                && let Some(bus) = self.vigem.as_mut()
            {
                let target = bus.plugin(crate::win_mac_drivers::ViGEmTargetKind::Xbox360)?;
                entry.insert(target);
            }
            if let Some(target) = self.devices.get_mut(&(peer_fp, controller_id)) {
                target.submit(&state)?;
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            let _ = (peer_fp, controller_id);
            Err(CameraError::Unsupported {
                what: "macOS virtual gamepad hosting (send-only due to Apple HID entitlements)",
            })
        }
        #[cfg(not(any(
            all(target_os = "linux", target_pointer_width = "64"),
            target_os = "windows",
            target_os = "macos"
        )))]
        {
            let _ = (peer_fp, controller_id);
            Err(CameraError::Unsupported {
                what: "gamepad injection",
            })
        }
    }

    #[must_use]
    pub fn active_count(&self) -> usize {
        self.tracker.active_count()
    }

    /// Release and tear down any virtual controllers idle longer than `tracker.timeout()`.
    pub fn sweep_idle(&mut self) -> Vec<GamepadReleaseDirective> {
        let released = self.tracker.poll_expired();
        #[cfg(any(
            all(target_os = "linux", target_pointer_width = "64"),
            target_os = "windows"
        ))]
        self.teardown_directives(&released);
        released
    }

    /// Immediately neutralize and unplug all virtual controllers for `peer_fp`.
    pub fn revoke_or_disconnect_peer(
        &mut self,
        peer_fp: &CertFingerprint,
    ) -> Vec<GamepadReleaseDirective> {
        let released = self.tracker.revoke_or_disconnect_peer(peer_fp);
        #[cfg(any(
            all(target_os = "linux", target_pointer_width = "64"),
            target_os = "windows"
        ))]
        self.teardown_directives(&released);
        released
    }

    #[cfg(any(
        all(target_os = "linux", target_pointer_width = "64"),
        target_os = "windows"
    ))]
    fn teardown_directives(&mut self, directives: &[GamepadReleaseDirective]) {
        for dir in directives {
            #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
            if let Some(mut pad) = self.devices.remove(&(dir.peer_fp, dir.controller_id)) {
                let _ = pad.inject(&dir.neutral_datagram);
            }
            #[cfg(target_os = "windows")]
            if let Some(target) = self.devices.remove(&(dir.peer_fp, dir.controller_id)) {
                let _ = target.unplug();
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Linux backend: V4L2 capture, v4l2loopback writer, uinput gamepad
// ---------------------------------------------------------------------------------------------

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub use linux::{
    CameraCapture, UinputGamepad, VirtualCameraWriter, enumerate_cameras, find_virtual_cameras,
};
#[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
pub use unsupported::{
    CameraCapture, UinputGamepad, VirtualCameraWriter, enumerate_cameras, find_virtual_cameras,
};

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub mod linux {
    //! Raw `V4L2` / `uinput` access. Casts below are between kernel ABI integer widths.
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )]

    use std::ffi::c_int;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use konnext_proto::media::CameraDeviceInfo;
    use konnext_proto::message::KvmDatagram;
    use konnext_proto::screen::MAX_DISPLAY_DIMENSION;

    use super::{
        CameraDevice, CameraError, CameraMode, CaptureRequest, GamepadState, PixelFormat, RawFrame,
        VirtualCameraDevice, VirtualCameraStatus, button, clamp_name,
    };

    // --- kernel ABI structs (include/uapi/linux/videodev2.h, 64-bit layout) ---------------------

    /// All-zero is a valid value for every implementor (plain integers/arrays only).
    trait Zeroable: Sized {
        fn zeroed() -> Self {
            // SAFETY: implementors are `#[repr(C)]` aggregates of integers and integer arrays.
            unsafe { std::mem::zeroed() }
        }
    }

    macro_rules! abi_struct {
        ($(#[$m:meta])* $name:ident { $($f:ident : $t:ty),* $(,)? }) => {
            $(#[$m])*
            #[repr(C)]
            #[derive(Clone, Copy)]
            pub struct $name { $(pub $f: $t),* }
            impl Zeroable for $name {}
        };
    }

    abi_struct!(
        /// `struct v4l2_capability` (104 bytes).
        V4l2Capability {
            driver: [u8; 16],
            card: [u8; 32],
            bus_info: [u8; 32],
            version: u32,
            capabilities: u32,
            device_caps: u32,
            reserved: [u32; 3],
        }
    );
    abi_struct!(
        /// `struct v4l2_fmtdesc` (64 bytes).
        V4l2FmtDesc {
            index: u32,
            type_: u32,
            flags: u32,
            description: [u8; 32],
            pixelformat: u32,
            mbus_code: u32,
            reserved: [u32; 3],
        }
    );
    abi_struct!(
        /// `struct v4l2_pix_format` (48 bytes).
        V4l2PixFormat {
            width: u32,
            height: u32,
            pixelformat: u32,
            field: u32,
            bytesperline: u32,
            sizeimage: u32,
            colorspace: u32,
            priv_: u32,
            flags: u32,
            ycbcr_enc: u32,
            quantization: u32,
            xfer_func: u32,
        }
    );
    abi_struct!(
        /// `struct v4l2_format` (208 bytes; the 8-byte union alignment pads after `type`).
        V4l2Format {
            type_: u32,
            pad: u32,
            pix: V4l2PixFormat,
            rest: [u64; 19]
        }
    );
    abi_struct!(
        /// `struct v4l2_requestbuffers` (20 bytes).
        V4l2RequestBuffers {
            count: u32,
            type_: u32,
            memory: u32,
            capabilities: u32,
            flags: u8,
            reserved: [u8; 3],
        }
    );
    abi_struct!(
        /// `struct v4l2_buffer` (88 bytes). `m` is the `offset`/`userptr` union.
        V4l2Buffer {
            index: u32,
            type_: u32,
            bytesused: u32,
            flags: u32,
            field: u32,
            timestamp: libc::timeval,
            timecode: [u32; 4],
            sequence: u32,
            memory: u32,
            m: u64,
            length: u32,
            reserved2: u32,
            request_fd: i32,
        }
    );
    abi_struct!(
        /// `struct v4l2_streamparm` (204 bytes), capture member flattened.
        V4l2StreamParm {
            type_: u32,
            capability: u32,
            capturemode: u32,
            tpf_numerator: u32,
            tpf_denominator: u32,
            extendedmode: u32,
            readbuffers: u32,
            reserved: [u32; 4],
            rest: [u8; 160],
        }
    );
    abi_struct!(
        /// `struct v4l2_frmsizeenum` (44 bytes); `u` is discrete or stepwise sizes.
        V4l2FrmSizeEnum {
            index: u32,
            pixel_format: u32,
            type_: u32,
            u: [u32; 6],
            reserved: [u32; 2]
        }
    );
    abi_struct!(
        /// `struct v4l2_frmivalenum` (52 bytes); `u` is discrete or stepwise intervals.
        V4l2FrmIvalEnum {
            index: u32,
            pixel_format: u32,
            width: u32,
            height: u32,
            type_: u32,
            u: [u32; 6],
            reserved: [u32; 2],
        }
    );

    // --- constants ----------------------------------------------------------------------------

    const BUF_TYPE_CAPTURE: u32 = 1;
    const BUF_TYPE_OUTPUT: u32 = 2;
    const MEMORY_MMAP: u32 = 1;
    const FIELD_NONE: u32 = 1;
    const CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
    const CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
    const CAP_STREAMING: u32 = 0x0400_0000;
    const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
    const BUF_FLAG_ERROR: u32 = 0x0000_0040;
    const FRMSIZE_DISCRETE: u32 = 1;
    const BUFFER_COUNT: u32 = 4;
    const LOOPBACK_DRIVER: &str = "v4l2 loopback";

    const IOC_WRITE: u32 = 1;
    const IOC_READ: u32 = 2;

    const fn ioc(dir: u32, ty: u8, nr: u32, size: usize) -> libc::Ioctl {
        ((dir << 30) | ((size as u32) << 16) | ((ty as u32) << 8) | nr) as libc::Ioctl
    }

    const VIDIOC_QUERYCAP: libc::Ioctl = ioc(IOC_READ, b'V', 0, size_of::<V4l2Capability>());
    const VIDIOC_ENUM_FMT: libc::Ioctl =
        ioc(IOC_READ | IOC_WRITE, b'V', 2, size_of::<V4l2FmtDesc>());
    const VIDIOC_G_FMT: libc::Ioctl = ioc(IOC_READ | IOC_WRITE, b'V', 4, size_of::<V4l2Format>());
    const VIDIOC_S_FMT: libc::Ioctl = ioc(IOC_READ | IOC_WRITE, b'V', 5, size_of::<V4l2Format>());
    const VIDIOC_REQBUFS: libc::Ioctl = ioc(
        IOC_READ | IOC_WRITE,
        b'V',
        8,
        size_of::<V4l2RequestBuffers>(),
    );
    const VIDIOC_QUERYBUF: libc::Ioctl =
        ioc(IOC_READ | IOC_WRITE, b'V', 9, size_of::<V4l2Buffer>());
    const VIDIOC_QBUF: libc::Ioctl = ioc(IOC_READ | IOC_WRITE, b'V', 15, size_of::<V4l2Buffer>());
    const VIDIOC_DQBUF: libc::Ioctl = ioc(IOC_READ | IOC_WRITE, b'V', 17, size_of::<V4l2Buffer>());
    const VIDIOC_STREAMON: libc::Ioctl = ioc(IOC_WRITE, b'V', 18, size_of::<c_int>());
    const VIDIOC_STREAMOFF: libc::Ioctl = ioc(IOC_WRITE, b'V', 19, size_of::<c_int>());
    const VIDIOC_S_PARM: libc::Ioctl =
        ioc(IOC_READ | IOC_WRITE, b'V', 22, size_of::<V4l2StreamParm>());
    const VIDIOC_ENUM_FRAMESIZES: libc::Ioctl =
        ioc(IOC_READ | IOC_WRITE, b'V', 74, size_of::<V4l2FrmSizeEnum>());
    const VIDIOC_ENUM_FRAMEINTERVALS: libc::Ioctl =
        ioc(IOC_READ | IOC_WRITE, b'V', 75, size_of::<V4l2FrmIvalEnum>());

    /// Every `V4L2` `ioctl` request number this module issues, for ABI tests.
    pub const IOCTL_NUMBERS: [(&str, libc::Ioctl); 13] = [
        ("VIDIOC_QUERYCAP", VIDIOC_QUERYCAP),
        ("VIDIOC_ENUM_FMT", VIDIOC_ENUM_FMT),
        ("VIDIOC_G_FMT", VIDIOC_G_FMT),
        ("VIDIOC_S_FMT", VIDIOC_S_FMT),
        ("VIDIOC_REQBUFS", VIDIOC_REQBUFS),
        ("VIDIOC_QUERYBUF", VIDIOC_QUERYBUF),
        ("VIDIOC_QBUF", VIDIOC_QBUF),
        ("VIDIOC_DQBUF", VIDIOC_DQBUF),
        ("VIDIOC_STREAMON", VIDIOC_STREAMON),
        ("VIDIOC_STREAMOFF", VIDIOC_STREAMOFF),
        ("VIDIOC_S_PARM", VIDIOC_S_PARM),
        ("VIDIOC_ENUM_FRAMESIZES", VIDIOC_ENUM_FRAMESIZES),
        ("VIDIOC_ENUM_FRAMEINTERVALS", VIDIOC_ENUM_FRAMEINTERVALS),
    ];

    fn xioctl<T>(file: &File, request: libc::Ioctl, arg: &mut T) -> io::Result<()> {
        loop {
            // SAFETY: `file` owns a valid fd; `arg` is an exclusive, live `#[repr(C)]` value whose
            // size is the one encoded in `request`, so the kernel stays within it.
            let rc = unsafe { libc::ioctl(file.as_raw_fd(), request, std::ptr::from_mut(arg)) };
            if rc >= 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    fn ioctl_int(file: &File, request: libc::Ioctl, value: c_int) -> io::Result<()> {
        // SAFETY: `file` owns a valid fd and these requests take a plain `int` argument.
        let rc = unsafe { libc::ioctl(file.as_raw_fd(), request, value) };
        if rc >= 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn io_op(op: &'static str) -> impl Fn(io::Error) -> CameraError {
        move |source| CameraError::Io { op, source }
    }

    fn open_node(path: &Path, write: bool) -> Result<File, CameraError> {
        OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .map_err(|source| CameraError::Unavailable {
                path: path.display().to_string(),
                source,
            })
    }

    fn cstr(bytes: &[u8]) -> String {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    }

    fn query_caps(file: &File) -> io::Result<V4l2Capability> {
        let mut caps = V4l2Capability::zeroed();
        xioctl(file, VIDIOC_QUERYCAP, &mut caps)?;
        Ok(caps)
    }

    /// Capabilities of *this* node (`device_caps`) when the driver reports them.
    fn node_caps(caps: &V4l2Capability) -> u32 {
        if caps.capabilities & CAP_DEVICE_CAPS == 0 {
            caps.capabilities
        } else {
            caps.device_caps
        }
    }

    /// `/dev/videoN` nodes sorted by `N`.
    fn video_nodes() -> Result<Vec<PathBuf>, CameraError> {
        let dir = std::fs::read_dir("/dev").map_err(io_op("list /dev"))?;
        let mut nodes: Vec<(u32, PathBuf)> = dir
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let n = name.strip_prefix("video")?.parse().ok()?;
                Some((n, entry.path()))
            })
            .collect();
        nodes.sort();
        Ok(nodes.into_iter().map(|(_, p)| p).collect())
    }

    // --- enumeration --------------------------------------------------------------------------

    /// Capture-capable (`VIDEO_CAPTURE` + `STREAMING`) cameras that offer `YUYV` or `MJPEG`.
    /// Metadata nodes, output-only nodes and unreadable nodes are skipped. An empty list is valid.
    pub fn enumerate_cameras() -> Result<Vec<CameraDevice>, CameraError> {
        let mut found = Vec::new();
        for path in video_nodes()? {
            match probe_camera(&path) {
                Ok(Some(device)) => found.push(device),
                Ok(None) => {}
                Err(err) => tracing::debug!(path = %path.display(), %err, "skipping video node"),
            }
        }
        Ok(found)
    }

    fn probe_camera(path: &Path) -> Result<Option<CameraDevice>, CameraError> {
        let file = open_node(path, false)?;
        let caps = query_caps(&file).map_err(io_op("VIDIOC_QUERYCAP"))?;
        let node = node_caps(&caps);
        if node & CAP_VIDEO_CAPTURE == 0 || node & CAP_STREAMING == 0 {
            return Ok(None);
        }
        let modes = collect_modes(&file);
        let Some(best) = modes
            .iter()
            .max_by_key(|m| (u64::from(m.width) * u64::from(m.height), m.fps))
        else {
            return Ok(None);
        };
        let id = path.display().to_string();
        let info = CameraDeviceInfo {
            device_id: clamp_name(&id, "camera"),
            name: clamp_name(&cstr(&caps.card), &id),
            max_width: best.width.min(MAX_DISPLAY_DIMENSION),
            max_height: best.height.min(MAX_DISPLAY_DIMENSION),
            max_fps: best.fps,
        };
        if info.validate().is_err() {
            return Ok(None);
        }
        Ok(Some(CameraDevice {
            path: path.to_path_buf(),
            info,
            modes,
        }))
    }

    fn collect_modes(file: &File) -> Vec<CameraMode> {
        let mut modes = Vec::new();
        for index in 0.. {
            let mut desc = V4l2FmtDesc::zeroed();
            desc.index = index;
            desc.type_ = BUF_TYPE_CAPTURE;
            if xioctl(file, VIDIOC_ENUM_FMT, &mut desc).is_err() {
                break;
            }
            if let Some(pixel) = PixelFormat::from_fourcc(desc.pixelformat) {
                collect_sizes(file, pixel, &mut modes);
            }
        }
        modes
    }

    fn collect_sizes(file: &File, pixel: PixelFormat, modes: &mut Vec<CameraMode>) {
        for index in 0.. {
            let mut size = V4l2FrmSizeEnum::zeroed();
            size.index = index;
            size.pixel_format = pixel.fourcc();
            if xioctl(file, VIDIOC_ENUM_FRAMESIZES, &mut size).is_err() {
                break;
            }
            // discrete: (w, h); stepwise/continuous: (min_w, max_w, step_w, min_h, max_h, step_h)
            let discrete = size.type_ == FRMSIZE_DISCRETE;
            let (width, height) = if discrete {
                (size.u[0], size.u[1])
            } else {
                (size.u[1], size.u[4])
            };
            if width > 0 && height > 0 {
                let fps = max_fps(file, pixel, width, height);
                modes.push(CameraMode {
                    pixel,
                    width,
                    height,
                    fps,
                });
            }
            if !discrete {
                break;
            }
        }
    }

    /// Highest frame rate offered at `width`x`height`; 30 when the driver does not say.
    fn max_fps(file: &File, pixel: PixelFormat, width: u32, height: u32) -> u8 {
        let mut best = 0u32;
        for index in 0.. {
            let mut ival = V4l2FrmIvalEnum::zeroed();
            ival.index = index;
            ival.pixel_format = pixel.fourcc();
            ival.width = width;
            ival.height = height;
            if xioctl(file, VIDIOC_ENUM_FRAMEINTERVALS, &mut ival).is_err() {
                break;
            }
            // discrete: (num, den); stepwise: (min.num, min.den, ...) - the minimum interval.
            if let Some(fps) = ival.u[1].checked_div(ival.u[0]) {
                best = best.max(fps);
            }
            if ival.type_ != FRMSIZE_DISCRETE {
                break;
            }
        }
        if best == 0 {
            30
        } else {
            u8::try_from(best.min(120)).unwrap_or(120)
        }
    }

    // --- capture ------------------------------------------------------------------------------

    struct MappedBuffer {
        ptr: *mut libc::c_void,
        len: usize,
    }

    /// An open, streaming `V4L2` capture node (`mmap` buffers). Dropping stops the stream, unmaps
    /// the buffers and closes the device.
    pub struct CameraCapture {
        file: File,
        buffers: Vec<MappedBuffer>,
        streaming: bool,
        pixel: PixelFormat,
        width: u32,
        height: u32,
        stride: u32,
    }

    // SAFETY: the mappings are owned exclusively by this value and only accessed through `&self`/
    // `&mut self`; the kernel objects behind the fd have no thread affinity.
    unsafe impl Send for CameraCapture {}

    fn set_format(
        file: &File,
        buf_type: u32,
        pixel: PixelFormat,
        width: u32,
        height: u32,
    ) -> io::Result<V4l2PixFormat> {
        let mut fmt = V4l2Format::zeroed();
        fmt.type_ = buf_type;
        fmt.pix.width = width;
        fmt.pix.height = height;
        fmt.pix.pixelformat = pixel.fourcc();
        fmt.pix.field = FIELD_NONE;
        fmt.pix.sizeimage = width.saturating_mul(height).saturating_mul(2);
        if pixel == PixelFormat::Yuyv {
            fmt.pix.bytesperline = width.saturating_mul(2);
        }
        xioctl(file, VIDIOC_S_FMT, &mut fmt)?;
        Ok(fmt.pix)
    }

    impl CameraCapture {
        /// Open `path`, negotiate `req.prefer` (falling back to the other format) and start streaming.
        pub fn open(path: &Path, req: &CaptureRequest) -> Result<Self, CameraError> {
            let file = open_node(path, true)?;
            let caps = query_caps(&file).map_err(io_op("VIDIOC_QUERYCAP"))?;
            let node = node_caps(&caps);
            if node & CAP_VIDEO_CAPTURE == 0 || node & CAP_STREAMING == 0 {
                return Err(CameraError::Device(format!(
                    "{} is not a streaming video capture device",
                    path.display()
                )));
            }
            let (pixel, pix) = negotiate(&file, req)?;
            set_fps(&file, req.fps);
            let mut capture = Self {
                file,
                buffers: Vec::new(),
                streaming: false,
                pixel,
                width: pix.width,
                height: pix.height,
                stride: pix.bytesperline,
            };
            capture.map_buffers()?;
            capture.start()?;
            Ok(capture)
        }

        /// Negotiated `(format, width, height)`.
        #[must_use]
        pub const fn format(&self) -> (PixelFormat, u32, u32) {
            (self.pixel, self.width, self.height)
        }

        fn map_buffers(&mut self) -> Result<(), CameraError> {
            let mut req = V4l2RequestBuffers::zeroed();
            req.count = BUFFER_COUNT;
            req.type_ = BUF_TYPE_CAPTURE;
            req.memory = MEMORY_MMAP;
            xioctl(&self.file, VIDIOC_REQBUFS, &mut req).map_err(io_op("VIDIOC_REQBUFS"))?;
            if req.count < 2 {
                return Err(CameraError::Device(
                    "driver granted fewer than 2 buffers".into(),
                ));
            }
            for index in 0..req.count {
                let mut buf = V4l2Buffer::zeroed();
                buf.index = index;
                buf.type_ = BUF_TYPE_CAPTURE;
                buf.memory = MEMORY_MMAP;
                xioctl(&self.file, VIDIOC_QUERYBUF, &mut buf).map_err(io_op("VIDIOC_QUERYBUF"))?;
                // `m.offset` is the first 4 bytes of the union in either endianness.
                let [b0, b1, b2, b3, ..] = buf.m.to_ne_bytes();
                let offset = u32::from_ne_bytes([b0, b1, b2, b3]);
                let len = buf.length as usize;
                // SAFETY: mapping a kernel-provided buffer (`offset`/`length` from QUERYBUF) of the
                // fd we own; a fresh mapping at a kernel-chosen address cannot alias Rust memory.
                let ptr = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        len,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        self.file.as_raw_fd(),
                        libc::off_t::from(offset),
                    )
                };
                if ptr == libc::MAP_FAILED {
                    return Err(CameraError::Io {
                        op: "mmap capture buffer",
                        source: io::Error::last_os_error(),
                    });
                }
                self.buffers.push(MappedBuffer { ptr, len });
                self.queue(index)?;
            }
            Ok(())
        }

        fn queue(&self, index: u32) -> Result<(), CameraError> {
            let mut buf = V4l2Buffer::zeroed();
            buf.index = index;
            buf.type_ = BUF_TYPE_CAPTURE;
            buf.memory = MEMORY_MMAP;
            xioctl(&self.file, VIDIOC_QBUF, &mut buf).map_err(io_op("VIDIOC_QBUF"))
        }

        fn start(&mut self) -> Result<(), CameraError> {
            let mut buf_type = BUF_TYPE_CAPTURE as c_int;
            xioctl(&self.file, VIDIOC_STREAMON, &mut buf_type).map_err(io_op("VIDIOC_STREAMON"))?;
            self.streaming = true;
            Ok(())
        }

        fn wait_readable(&self, left: Duration) -> Result<(), CameraError> {
            let mut pfd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = c_int::try_from(left.as_millis().saturating_add(1)).unwrap_or(c_int::MAX);
            // SAFETY: `pfd` is one valid, exclusively borrowed pollfd and nfds is 1.
            let rc = unsafe { libc::poll(&raw mut pfd, 1, ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(CameraError::Io {
                        op: "poll capture device",
                        source: err,
                    });
                }
            }
            Ok(())
        }

        /// Block up to `timeout` for the next complete frame (error/empty buffers are dropped).
        pub fn next_frame(&mut self, timeout: Duration) -> Result<RawFrame, CameraError> {
            let deadline = Instant::now() + timeout;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(CameraError::Timeout(timeout));
                }
                self.wait_readable(left)?;
                let mut buf = V4l2Buffer::zeroed();
                buf.type_ = BUF_TYPE_CAPTURE;
                buf.memory = MEMORY_MMAP;
                match xioctl(&self.file, VIDIOC_DQBUF, &mut buf) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(source) => {
                        return Err(CameraError::Io {
                            op: "VIDIOC_DQBUF",
                            source,
                        });
                    }
                }
                let mapped = self.buffers.get(buf.index as usize).ok_or_else(|| {
                    CameraError::Device(format!("driver returned unknown buffer {}", buf.index))
                })?;
                let used = (buf.bytesused as usize).min(mapped.len);
                // SAFETY: `ptr..ptr+len` is a live mapping owned by `self`; `used <= len`; the
                // buffer is dequeued so the driver is not writing it until we requeue below.
                let data =
                    unsafe { std::slice::from_raw_parts(mapped.ptr.cast::<u8>(), used) }.to_vec();
                self.queue(buf.index)?;
                if used > 0 && buf.flags & BUF_FLAG_ERROR == 0 {
                    return Ok(RawFrame {
                        pixel: self.pixel,
                        width: self.width,
                        height: self.height,
                        stride: self.stride,
                        sequence: buf.sequence,
                        data,
                    });
                }
            }
        }
    }

    fn negotiate(
        file: &File,
        req: &CaptureRequest,
    ) -> Result<(PixelFormat, V4l2PixFormat), CameraError> {
        let other = match req.prefer {
            PixelFormat::Yuyv => PixelFormat::Mjpeg,
            PixelFormat::Mjpeg => PixelFormat::Yuyv,
        };
        let mut last = None;
        for pixel in [req.prefer, other] {
            match set_format(file, BUF_TYPE_CAPTURE, pixel, req.width, req.height) {
                Ok(pix) if pix.pixelformat == pixel.fourcc() && pix.width > 0 && pix.height > 0 => {
                    return Ok((pixel, pix));
                }
                Ok(_) => {}
                Err(err) => last = Some(err),
            }
        }
        // Drivers like `v4l2loopback` with an active writer lock the stream format and reject
        // `VIDIOC_S_FMT` with `EBUSY`; read back the locked format via `VIDIOC_G_FMT`.
        let mut current = V4l2Format::zeroed();
        current.type_ = BUF_TYPE_CAPTURE;
        if xioctl(file, VIDIOC_G_FMT, &mut current).is_ok()
            && let Some(pixel) = PixelFormat::from_fourcc(current.pix.pixelformat)
            && current.pix.width > 0
            && current.pix.height > 0
        {
            return Ok((pixel, current.pix));
        }
        Err(last.map_or_else(
            || CameraError::Device("camera offers neither YUYV nor MJPEG".into()),
            io_op("VIDIOC_S_FMT"),
        ))
    }

    /// Best-effort frame-rate request; drivers without frame-rate control keep their default.
    fn set_fps(file: &File, fps: u8) {
        let mut parm = V4l2StreamParm::zeroed();
        parm.type_ = BUF_TYPE_CAPTURE;
        parm.tpf_numerator = 1;
        parm.tpf_denominator = u32::from(fps.max(1));
        if let Err(err) = xioctl(file, VIDIOC_S_PARM, &mut parm) {
            tracing::debug!(%err, "VIDIOC_S_PARM not applied");
        }
    }

    impl Drop for CameraCapture {
        fn drop(&mut self) {
            if self.streaming {
                let mut buf_type = BUF_TYPE_CAPTURE as c_int;
                // Errors are unreportable in Drop; closing the fd below stops the stream anyway.
                let _ = xioctl(&self.file, VIDIOC_STREAMOFF, &mut buf_type);
            }
            for buffer in &self.buffers {
                // SAFETY: each mapping was created by `mmap` with exactly this ptr/len and is
                // unmapped once; no slice into it outlives `next_frame`.
                unsafe { libc::munmap(buffer.ptr, buffer.len) };
            }
        }
    }

    // --- virtual camera (v4l2loopback) --------------------------------------------------------

    /// Nodes that accept frames from a producer (`VIDEO_OUTPUT`, or the `v4l2loopback` driver
    /// whose capability bits flip with `exclusive_caps`). Empty means the driver is missing.
    pub fn find_virtual_cameras() -> Result<Vec<VirtualCameraDevice>, CameraError> {
        let mut found = Vec::new();
        for path in video_nodes()? {
            let Ok(file) = open_node(&path, false) else {
                continue;
            };
            let Ok(caps) = query_caps(&file) else {
                continue;
            };
            let driver = cstr(&caps.driver);
            if node_caps(&caps) & CAP_VIDEO_OUTPUT != 0 || driver == LOOPBACK_DRIVER {
                found.push(VirtualCameraDevice {
                    path,
                    card: clamp_name(&cstr(&caps.card), "Virtual camera"),
                    driver,
                });
            }
        }
        Ok(found)
    }

    /// Writes `YUYV` or `MJPEG` frames into a `v4l2loopback` output node with `write(2)`.
    pub struct VirtualCameraWriter {
        file: File,
        status: VirtualCameraStatus,
        frame_len: usize,
    }

    impl VirtualCameraWriter {
        pub fn open(path: &Path, width: u32, height: u32) -> Result<Self, CameraError> {
            Self::open_with_format(path, PixelFormat::Yuyv, width, height)
        }

        pub fn open_with_format(
            path: &Path,
            pixel: PixelFormat,
            width: u32,
            height: u32,
        ) -> Result<Self, CameraError> {
            let file = open_node(path, true)?;
            let caps = query_caps(&file).map_err(io_op("VIDIOC_QUERYCAP"))?;
            let driver = cstr(&caps.driver);
            if node_caps(&caps) & CAP_VIDEO_OUTPUT == 0 && driver != LOOPBACK_DRIVER {
                return Err(CameraError::Device(format!(
                    "{} has no video output capability (is v4l2loopback loaded?)",
                    path.display()
                )));
            }
            let pix = set_format(&file, BUF_TYPE_OUTPUT, pixel, width, height)
                .map_err(io_op("VIDIOC_S_FMT (output)"))?;
            if pix.pixelformat != pixel.fourcc() || pix.width == 0 || pix.height == 0 {
                return Err(CameraError::Device(format!(
                    "output node refused {pixel:?}"
                )));
            }
            let frame_len =
                (pix.sizeimage as usize).max((pix.width as usize) * (pix.height as usize) * 2);
            Ok(Self {
                file,
                status: VirtualCameraStatus {
                    device: VirtualCameraDevice {
                        path: path.to_path_buf(),
                        card: clamp_name(&cstr(&caps.card), "Virtual camera"),
                        driver,
                    },
                    pixel,
                    width: pix.width,
                    height: pix.height,
                },
                frame_len,
            })
        }

        #[must_use]
        pub const fn status(&self) -> &VirtualCameraStatus {
            &self.status
        }

        /// Exact frame byte count for `Yuyv`, or maximum accepted frame size for `Mjpeg`.
        #[must_use]
        pub const fn frame_len(&self) -> usize {
            self.frame_len
        }

        /// Write one `YUYV` or `MJPEG` frame via `write(2)`.
        pub fn write_frame(&mut self, bytes: &[u8]) -> Result<(), CameraError> {
            let valid = match self.status.pixel {
                PixelFormat::Yuyv => bytes.len() == self.frame_len,
                PixelFormat::Mjpeg => !bytes.is_empty() && bytes.len() <= self.frame_len,
            };
            if !valid {
                return Err(CameraError::Invalid(format!(
                    "frame is {} bytes, device {:?} expects {}",
                    bytes.len(),
                    self.status.pixel,
                    self.frame_len
                )));
            }
            loop {
                match self.file.write_all(bytes) {
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    other => return other.map_err(io_op("write virtual camera frame")),
                }
            }
        }
    }

    // --- uinput gamepad -----------------------------------------------------------------------

    const EV_SYN: u16 = 0;
    const EV_KEY: u16 = 1;
    const EV_ABS: u16 = 3;
    const SYSNAME_LEN: usize = 64;
    const MAX_NAME: usize = 80;
    const UI_DEV_CREATE: libc::Ioctl = ioc(0, b'U', 1, 0);
    const UI_DEV_DESTROY: libc::Ioctl = ioc(0, b'U', 2, 0);
    const UI_DEV_SETUP: libc::Ioctl = ioc(IOC_WRITE, b'U', 3, size_of::<libc::uinput_setup>());
    const UI_ABS_SETUP: libc::Ioctl = ioc(IOC_WRITE, b'U', 4, size_of::<libc::uinput_abs_setup>());
    const UI_SET_EVBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 100, size_of::<c_int>());
    const UI_SET_KEYBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 101, size_of::<c_int>());
    const UI_SET_ABSBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 103, size_of::<c_int>());
    const UI_GET_SYSNAME: libc::Ioctl = ioc(IOC_READ, b'U', 44, SYSNAME_LEN);

    /// `(wire bit, evdev BTN_* code)` (`linux/input-event-codes.h`).
    pub const EVDEV_BUTTONS: [(u32, u16); 19] = [
        (button::SOUTH, 0x130),
        (button::EAST, 0x131),
        (button::C, 0x132),
        (button::NORTH, 0x133),
        (button::WEST, 0x134),
        (button::Z, 0x135),
        (button::LEFT_SHOULDER, 0x136),
        (button::RIGHT_SHOULDER, 0x137),
        (button::LEFT_TRIGGER, 0x138),
        (button::RIGHT_TRIGGER, 0x139),
        (button::SELECT, 0x13a),
        (button::START, 0x13b),
        (button::MODE, 0x13c),
        (button::LEFT_THUMB, 0x13d),
        (button::RIGHT_THUMB, 0x13e),
        (button::DPAD_UP, 0x220),
        (button::DPAD_DOWN, 0x221),
        (button::DPAD_LEFT, 0x222),
        (button::DPAD_RIGHT, 0x223),
    ];

    /// `evdev` `ABS_*` codes: left stick, right stick, triggers.
    pub const ABS_X: u16 = 0;
    pub const ABS_Y: u16 = 1;
    pub const ABS_Z: u16 = 2;
    pub const ABS_RX: u16 = 3;
    pub const ABS_RY: u16 = 4;
    pub const ABS_RZ: u16 = 5;

    /// A virtual gamepad exposed through `/dev/uinput`; destroyed on drop.
    pub struct UinputGamepad {
        file: File,
        created: bool,
        event_path: Option<PathBuf>,
    }

    impl UinputGamepad {
        /// Create the virtual pad. Fails with [`CameraError::Unavailable`] when `/dev/uinput` is
        /// missing or not writable by this user.
        pub fn create(name: &str) -> Result<Self, CameraError> {
            if name.is_empty() || name.len() >= MAX_NAME {
                return Err(CameraError::Invalid(format!(
                    "uinput name must be 1..{MAX_NAME} bytes"
                )));
            }
            let path = "/dev/uinput";
            let file = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(path)
                .map_err(|source| CameraError::Unavailable {
                    path: path.into(),
                    source,
                })?;
            let mut pad = Self {
                file,
                created: false,
                event_path: None,
            };
            pad.configure(name)?;
            pad.created = true;
            pad.event_path = pad.find_event_path();
            Ok(pad)
        }

        fn configure(&self, name: &str) -> Result<(), CameraError> {
            let op = io_op("configure uinput gamepad");
            for code in [EV_KEY, EV_ABS] {
                ioctl_int(&self.file, UI_SET_EVBIT, c_int::from(code)).map_err(&op)?;
            }
            for (_, code) in EVDEV_BUTTONS {
                ioctl_int(&self.file, UI_SET_KEYBIT, c_int::from(code)).map_err(&op)?;
            }
            let stick_max = i32::from(i16::MAX);
            for code in [ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ] {
                ioctl_int(&self.file, UI_SET_ABSBIT, c_int::from(code)).map_err(&op)?;
                let (minimum, maximum) = if code == ABS_Z || code == ABS_RZ {
                    (0, 255)
                } else {
                    (-stick_max, stick_max)
                };
                let mut abs = libc::uinput_abs_setup {
                    code,
                    absinfo: libc::input_absinfo {
                        value: 0,
                        minimum,
                        maximum,
                        fuzz: 0,
                        flat: 0,
                        resolution: 0,
                    },
                };
                xioctl(&self.file, UI_ABS_SETUP, &mut abs).map_err(&op)?;
            }
            // SAFETY: `uinput_setup` is plain integers/chars; all-zero is a valid value.
            let mut setup: libc::uinput_setup = unsafe { std::mem::zeroed() };
            setup.id = libc::input_id {
                bustype: 0x03,
                vendor: 0x1209,
                product: 0x4b01,
                version: 1,
            };
            for (dst, src) in setup.name.iter_mut().zip(name.bytes()) {
                *dst = src as libc::c_char;
            }
            xioctl(&self.file, UI_DEV_SETUP, &mut setup).map_err(&op)?;
            ioctl_int(&self.file, UI_DEV_CREATE, 0).map_err(&op)
        }

        /// `/dev/input/eventN` of the created pad, when `sysfs` revealed it.
        #[must_use]
        pub fn event_path(&self) -> Option<&Path> {
            self.event_path.as_deref()
        }

        fn find_event_path(&self) -> Option<PathBuf> {
            let mut sysname = [0u8; SYSNAME_LEN];
            xioctl(&self.file, UI_GET_SYSNAME, &mut sysname).ok()?;
            let dir = Path::new("/sys/devices/virtual/input").join(cstr(&sysname));
            for _ in 0..200 {
                let event = std::fs::read_dir(&dir).ok().and_then(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter_map(|e| e.file_name().into_string().ok())
                        .find(|n| n.starts_with("event"))
                });
                if let Some(event) = event {
                    return Some(Path::new("/dev/input").join(event));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        }

        /// Replay a `GamepadInput` datagram (unknown button bits are dropped, Y is negated for
        /// `evdev`). Any other datagram is rejected.
        pub fn inject(&mut self, dgram: &KvmDatagram) -> Result<(), CameraError> {
            let state = GamepadState::from_datagram(dgram)
                .ok_or_else(|| CameraError::Invalid("not a GamepadInput datagram".into()))?;
            self.inject_state(&state)
        }

        pub fn inject_state(&mut self, state: &GamepadState) -> Result<(), CameraError> {
            let ev = |type_, code, value| libc::input_event {
                time: libc::timeval {
                    tv_sec: 0,
                    tv_usec: 0,
                },
                type_,
                code,
                value,
            };
            let clamp_stick =
                |val: i16| i32::from(val).clamp(-i32::from(i16::MAX), i32::from(i16::MAX));
            let mut events: Vec<libc::input_event> = EVDEV_BUTTONS
                .iter()
                .map(|&(bit, code)| ev(EV_KEY, code, i32::from(state.buttons_mask & bit != 0)))
                .collect();
            events.extend([
                ev(EV_ABS, ABS_X, clamp_stick(state.lx)),
                ev(EV_ABS, ABS_Y, clamp_stick(state.ly.saturating_neg())),
                ev(EV_ABS, ABS_RX, clamp_stick(state.rx)),
                ev(EV_ABS, ABS_RY, clamp_stick(state.ry.saturating_neg())),
                ev(EV_ABS, ABS_Z, i32::from(state.lt)),
                ev(EV_ABS, ABS_RZ, i32::from(state.rt)),
                ev(EV_SYN, 0, 0),
            ]);
            // SAFETY: `input_event` is `#[repr(C)]` with no padding (24 bytes on 64-bit), so its
            // memory is fully initialised and viewable as bytes for the slice's exact extent.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    events.as_ptr().cast::<u8>(),
                    std::mem::size_of_val(events.as_slice()),
                )
            };
            self.file
                .write_all(bytes)
                .map_err(io_op("write uinput events"))
        }
    }

    impl Drop for UinputGamepad {
        fn drop(&mut self) {
            if self.created {
                // Nothing to report from Drop; closing the fd also removes the device.
                let _ = ioctl_int(&self.file, UI_DEV_DESTROY, 0);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Fallback backend: explicit Unsupported (never a fake success)
// ---------------------------------------------------------------------------------------------

#[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
mod unsupported {
    #![allow(clippy::unused_self, clippy::unnecessary_wraps)]

    use std::convert::Infallible;
    use std::path::Path;
    use std::time::Duration;

    use konnext_proto::message::KvmDatagram;

    use super::{
        CameraDevice, CameraError, CaptureRequest, GamepadState, PixelFormat, RawFrame,
        VirtualCameraDevice, VirtualCameraStatus,
    };

    const fn unsupported<T>(what: &'static str) -> Result<T, CameraError> {
        Err(CameraError::Unsupported { what })
    }

    pub fn enumerate_cameras() -> Result<Vec<CameraDevice>, CameraError> {
        unsupported("camera enumeration")
    }

    pub fn find_virtual_cameras() -> Result<Vec<VirtualCameraDevice>, CameraError> {
        unsupported("virtual camera output")
    }

    /// Uninhabited: no capture can exist on this OS.
    pub struct CameraCapture(Infallible);

    impl CameraCapture {
        pub fn open(_path: &Path, _req: &CaptureRequest) -> Result<Self, CameraError> {
            unsupported("camera capture")
        }

        #[must_use]
        pub const fn format(&self) -> (PixelFormat, u32, u32) {
            match self.0 {}
        }

        pub fn next_frame(&mut self, _timeout: Duration) -> Result<RawFrame, CameraError> {
            match self.0 {}
        }
    }

    /// Uninhabited: no virtual camera can be opened on this OS.
    pub struct VirtualCameraWriter(Infallible);

    impl VirtualCameraWriter {
        pub fn open(_path: &Path, _width: u32, _height: u32) -> Result<Self, CameraError> {
            unsupported("virtual camera output")
        }

        pub fn open_with_format(
            _path: &Path,
            _pixel: PixelFormat,
            _width: u32,
            _height: u32,
        ) -> Result<Self, CameraError> {
            unsupported("virtual camera output")
        }

        #[must_use]
        pub const fn status(&self) -> &VirtualCameraStatus {
            match self.0 {}
        }

        #[must_use]
        pub const fn frame_len(&self) -> usize {
            match self.0 {}
        }

        pub fn write_frame(&mut self, _bytes: &[u8]) -> Result<(), CameraError> {
            match self.0 {}
        }
    }

    /// Uninhabited: gamepad injection is not implemented on this OS.
    pub struct UinputGamepad(Infallible);

    impl UinputGamepad {
        pub fn create(_name: &str) -> Result<Self, CameraError> {
            unsupported("gamepad injection")
        }

        #[must_use]
        pub const fn event_path(&self) -> Option<&Path> {
            match self.0 {}
        }

        pub fn inject(&mut self, _dgram: &KvmDatagram) -> Result<(), CameraError> {
            match self.0 {}
        }

        pub fn inject_state(&mut self, _state: &GamepadState) -> Result<(), CameraError> {
            match self.0 {}
        }
    }
}
