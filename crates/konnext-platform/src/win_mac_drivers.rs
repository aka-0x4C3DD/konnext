//! Windows (`ViGEmBus`, IDD, `MediaFoundation`/`DirectShow`, SMTC) and `macOS` (`CGVirtualDisplay`,
//! `CMIOExtension`/`AVFoundation`, `MediaRemote`/`CoreAudio`) driver bridges, shared wire ABI
//! definitions, and live driver availability probes.

use konnext_proto::screen::{MAX_VIRTUAL_DISPLAYS, VirtualDisplayConfig};

use crate::camera_gamepad::{CameraDevice, CameraError, GamepadState, button};
use crate::error::PlatformError;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

/// Windows `ViGEmBus` kernel device path.
pub const VIGEM_DEVICE_PATH: &str = r"\\.\ViGEmBus";
/// `ViGEmBus` protocol compatibility version expected by the client IOCTLs.
pub const VIGEM_COMMON_VERSION: u32 = 0x0001;

const FILE_DEVICE_BUSENUM: u32 = 0x002A;
const METHOD_BUFFERED: u32 = 0;
const FILE_WRITE_DATA: u32 = 2;
const IOCTL_VIGEM_BASE: u32 = 0x801;

/// Minimum and maximum custom dimensions supported by Windows IDD and `macOS` virtual displays.
pub const IDD_MIN_DIMENSION: u32 = 320;
pub const IDD_MAX_DIMENSION: u32 = 7_680;

/// Construct a Windows `CTL_CODE` value from `(device_type, function, method, access)`.
#[must_use]
pub const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

pub const IOCTL_VIGEM_PLUGIN_TARGET: u32 = ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_VIGEM_UNPLUG_TARGET: u32 = ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 0x001,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_VIGEM_CHECK_VERSION: u32 = ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 0x002,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_VIGEM_WAIT_DEVICE_READY: u32 = ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 0x003,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_XUSB_SUBMIT_REPORT: u32 = ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 0x201,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);
pub const IOCTL_DS4_SUBMIT_REPORT: u32 = ctl_code(
    FILE_DEVICE_BUSENUM,
    IOCTL_VIGEM_BASE + 0x202,
    METHOD_BUFFERED,
    FILE_WRITE_DATA,
);

/// Emulated controller kind attached to `ViGEmBus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ViGEmTargetKind {
    Xbox360 = 0,
    DualShock4 = 2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigEmCheckVersion {
    pub size: u32,
    pub version: u32,
}

impl VigEmCheckVersion {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            size: 8,
            version: VIGEM_COMMON_VERSION,
        }
    }
}

impl Default for VigEmCheckVersion {
    fn default() -> Self {
        Self::new()
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigEmPluginTarget {
    pub size: u32,
    pub serial_no: u32,
    pub target_type: u32,
    pub vendor_id: u16,
    pub product_id: u16,
}

impl VigEmPluginTarget {
    #[must_use]
    pub const fn new(serial_no: u32, kind: ViGEmTargetKind) -> Self {
        let (vendor_id, product_id) = match kind {
            ViGEmTargetKind::Xbox360 => (0x045E, 0x028E),
            ViGEmTargetKind::DualShock4 => (0x054C, 0x05C4),
        };
        Self {
            size: 16,
            serial_no,
            target_type: kind as u32,
            vendor_id,
            product_id,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigEmUnplugTarget {
    pub size: u32,
    pub serial_no: u32,
}

impl VigEmUnplugTarget {
    #[must_use]
    pub const fn new(serial_no: u32) -> Self {
        Self { size: 8, serial_no }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VigEmWaitDeviceReady {
    pub size: u32,
    pub serial_no: u32,
}

impl VigEmWaitDeviceReady {
    #[must_use]
    pub const fn new(serial_no: u32) -> Self {
        Self { size: 8, serial_no }
    }
}

/// Xbox 360 (`XUSB`) report payload matching `XINPUT_GAMEPAD`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XusbReport {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XusbSubmitReport {
    pub size: u32,
    pub serial_no: u32,
    pub report: XusbReport,
}

impl XusbSubmitReport {
    #[must_use]
    pub const fn new(serial_no: u32, report: XusbReport) -> Self {
        Self {
            size: 20,
            serial_no,
            report,
        }
    }
}

/// Sony `DualShock` 4 HID input report payload (packed 9 bytes).
#[repr(C, packed)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ds4Report {
    pub thumb_lx: u8,
    pub thumb_ly: u8,
    pub thumb_rx: u8,
    pub thumb_ry: u8,
    pub buttons: u16,
    pub special: u8,
    pub trigger_l: u8,
    pub trigger_r: u8,
}

impl Default for Ds4Report {
    fn default() -> Self {
        Self {
            thumb_lx: 0x80,
            thumb_ly: 0x80,
            thumb_rx: 0x80,
            thumb_ry: 0x80,
            buttons: 0x0008,
            special: 0,
            trigger_l: 0,
            trigger_r: 0,
        }
    }
}

#[repr(C, packed)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ds4SubmitReport {
    pub size: u32,
    pub serial_no: u32,
    pub report: Ds4Report,
}

impl Ds4SubmitReport {
    #[must_use]
    pub const fn new(serial_no: u32, report: Ds4Report) -> Self {
        Self {
            size: 17,
            serial_no,
            report,
        }
    }
}

/// Map a wire [`GamepadState`] into an Xbox 360 (`XUSB`) report.
#[must_use]
pub const fn gamepad_state_to_xusb_report(state: &GamepadState) -> XusbReport {
    const MAP: [(u32, u16); 15] = [
        (button::DPAD_UP, 0x0001),
        (button::DPAD_DOWN, 0x0002),
        (button::DPAD_LEFT, 0x0004),
        (button::DPAD_RIGHT, 0x0008),
        (button::START, 0x0010),
        (button::SELECT, 0x0020),
        (button::LEFT_THUMB, 0x0040),
        (button::RIGHT_THUMB, 0x0080),
        (button::LEFT_SHOULDER, 0x0100),
        (button::RIGHT_SHOULDER, 0x0200),
        (button::MODE, 0x0400),
        (button::SOUTH, 0x1000),
        (button::EAST, 0x2000),
        (button::WEST, 0x4000),
        (button::NORTH, 0x8000),
    ];
    let mut buttons = 0u16;
    let mut i = 0;
    while i < MAP.len() {
        if (state.buttons_mask & MAP[i].0) != 0 {
            buttons |= MAP[i].1;
        }
        i += 1;
    }
    XusbReport {
        buttons,
        left_trigger: state.lt,
        right_trigger: state.rt,
        thumb_lx: state.lx,
        thumb_ly: state.ly,
        thumb_rx: state.rx,
        thumb_ry: state.ry,
    }
}

/// Scale signed 16-bit stick (`-32767..=32767`) into DS4 unsigned byte (`0..=255`, `128` center).
const fn scale_ds4_axis(val: i16, invert: bool) -> u8 {
    let clamped = if val == i16::MIN { -32767 } else { val as i32 };
    let signed = if invert { -clamped } else { clamped };
    let shifted = ((signed + 32_768) * 255 + 32_767) / 65_535;
    if shifted <= 0 {
        0
    } else if shifted >= 255 {
        255
    } else {
        shifted.to_le_bytes()[0]
    }
}

/// Map a wire [`GamepadState`] into a Sony `DualShock` 4 report.
#[must_use]
pub const fn gamepad_state_to_ds4_report(state: &GamepadState) -> Ds4Report {
    const MAP: [(u32, u16); 12] = [
        (button::WEST, 1 << 4),
        (button::SOUTH, 1 << 5),
        (button::EAST, 1 << 6),
        (button::NORTH, 1 << 7),
        (button::LEFT_SHOULDER, 1 << 8),
        (button::RIGHT_SHOULDER, 1 << 9),
        (button::LEFT_TRIGGER, 1 << 10),
        (button::RIGHT_TRIGGER, 1 << 11),
        (button::SELECT, 1 << 12),
        (button::START, 1 << 13),
        (button::LEFT_THUMB, 1 << 14),
        (button::RIGHT_THUMB, 1 << 15),
    ];
    let up = (state.buttons_mask & button::DPAD_UP) != 0;
    let down = (state.buttons_mask & button::DPAD_DOWN) != 0;
    let left = (state.buttons_mask & button::DPAD_LEFT) != 0;
    let right = (state.buttons_mask & button::DPAD_RIGHT) != 0;
    let dpad: u16 = match (up, right, down, left) {
        (true, false, false, false) => 0,
        (true, true, false, false) => 1,
        (false, true, false, false) => 2,
        (false, true, true, false) => 3,
        (false, false, true, false) => 4,
        (false, false, true, true) => 5,
        (false, false, false, true) => 6,
        (true, false, false, true) => 7,
        _ => 8,
    };
    let mut buttons = dpad;
    let mut i = 0;
    while i < MAP.len() {
        if (state.buttons_mask & MAP[i].0) != 0 {
            buttons |= MAP[i].1;
        }
        i += 1;
    }
    let special = if (state.buttons_mask & button::MODE) != 0 {
        0x01
    } else {
        0
    };
    Ds4Report {
        thumb_lx: scale_ds4_axis(state.lx, false),
        thumb_ly: scale_ds4_axis(state.ly, true),
        thumb_rx: scale_ds4_axis(state.rx, false),
        thumb_ry: scale_ds4_axis(state.ry, true),
        buttons,
        special,
        trigger_l: state.lt,
        trigger_r: state.rt,
    }
}

/// Validated geometry/scaling specification for Windows IDD and `macOS` `CGVirtualDisplay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedVirtualDisplaySpec {
    pub id: u8,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub scale_percent: u16,
    pub hi_dpi: bool,
    pub width_mm: u32,
    pub height_mm: u32,
}

/// Validate `cfg` against `<= 10` displays and `320..=7680` custom sizes.
pub fn validate_virtual_display_spec(
    cfg: &VirtualDisplayConfig,
) -> Result<ValidatedVirtualDisplaySpec, PlatformError> {
    cfg.validate()?;
    if usize::from(cfg.id) >= MAX_VIRTUAL_DISPLAYS {
        return Err(PlatformError::DisplayKvm(format!(
            "virtual display id {} exceeds max {MAX_VIRTUAL_DISPLAYS}",
            cfg.id
        )));
    }
    if !(IDD_MIN_DIMENSION..=IDD_MAX_DIMENSION).contains(&cfg.width)
        || !(IDD_MIN_DIMENSION..=IDD_MAX_DIMENSION).contains(&cfg.height)
    {
        return Err(PlatformError::DisplayKvm(format!(
            "virtual display size {}x{} must be within {IDD_MIN_DIMENSION}..={IDD_MAX_DIMENSION}",
            cfg.width, cfg.height
        )));
    }
    // ~96 DPI physical aspect approximation in millimeters.
    let width_mm = ((u64::from(cfg.width) * 265) / 1000).clamp(50, 4000);
    let height_mm = ((u64::from(cfg.height) * 265) / 1000).clamp(50, 4000);
    Ok(ValidatedVirtualDisplaySpec {
        id: cfg.id,
        name: cfg.name.clone(),
        width: cfg.width,
        height: cfg.height,
        refresh_hz: cfg.refresh_hz,
        scale_percent: cfg.scale_percent,
        hi_dpi: cfg.scale_percent >= 150,
        width_mm: u32::try_from(width_mm).unwrap_or(527),
        height_mm: u32::try_from(height_mm).unwrap_or(296),
    })
}

/// Real probe status for an external virtual driver or OS media bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverProbeStatus {
    pub driver_name: &'static str,
    pub installed: bool,
    pub detail: String,
    pub setup_hint: Option<&'static str>,
}

/// Probe `ViGEmBus` (`\\.\ViGEmBus`) availability and setup guidance.
#[must_use]
pub fn probe_vigembus() -> DriverProbeStatus {
    #[cfg(target_os = "windows")]
    {
        windows::probe_vigembus()
    }
    #[cfg(not(target_os = "windows"))]
    {
        DriverProbeStatus {
            driver_name: "ViGEmBus",
            installed: false,
            detail: "ViGEmBus virtual gamepad bus is Windows-only.".into(),
            setup_hint: Some("Install Nefarius ViGEmBus driver on Windows."),
        }
    }
}

/// Probe Windows IDD (`IddCx`) virtual display driver availability.
#[must_use]
pub fn probe_windows_idd() -> DriverProbeStatus {
    #[cfg(target_os = "windows")]
    {
        windows::probe_idd_driver()
    }
    #[cfg(not(target_os = "windows"))]
    {
        DriverProbeStatus {
            driver_name: "Windows IDD",
            installed: false,
            detail: "Windows Indirect Display Driver is Windows-only.".into(),
            setup_hint: Some("Install signed Konnext/IddCx Virtual Display Driver on Windows."),
        }
    }
}

/// Probe Windows `MFCreateVirtualCamera` / `DirectShow` virtual camera availability.
#[must_use]
pub fn probe_windows_virtual_camera() -> DriverProbeStatus {
    #[cfg(target_os = "windows")]
    {
        windows::probe_virtual_camera()
    }
    #[cfg(not(target_os = "windows"))]
    {
        DriverProbeStatus {
            driver_name: "Windows MediaFoundation Virtual Camera",
            installed: false,
            detail: "Windows MediaFoundation virtual camera is Windows-only.".into(),
            setup_hint: Some("Requires Windows 11 mfsensorgroup.dll or signed DirectShow sink."),
        }
    }
}

/// Probe `macOS` `CGVirtualDisplay` CoreGraphics runtime class availability.
#[must_use]
pub fn probe_macos_cg_virtual_display() -> DriverProbeStatus {
    #[cfg(target_os = "macos")]
    {
        macos::probe_cg_virtual_display()
    }
    #[cfg(not(target_os = "macos"))]
    {
        DriverProbeStatus {
            driver_name: "macOS CGVirtualDisplay",
            installed: false,
            detail: "CGVirtualDisplay is macOS-only.".into(),
            setup_hint: None,
        }
    }
}

/// Probe `macOS` `CMIOExtension` / `AVFoundation` camera bridge availability.
#[must_use]
pub fn probe_macos_cmio_camera() -> DriverProbeStatus {
    #[cfg(target_os = "macos")]
    {
        macos::probe_cmio_extension()
    }
    #[cfg(not(target_os = "macos"))]
    {
        DriverProbeStatus {
            driver_name: "macOS CMIOExtension",
            installed: false,
            detail: "CoreMediaIO CMIOExtension is macOS-only.".into(),
            setup_hint: Some("Enable Konnext Camera Extension in macOS System Settings."),
        }
    }
}

/// Cross-OS capture camera enumeration (`V4L2` on Linux, `MediaFoundation`/`DirectShow` on Windows,
/// `AVFoundation` on `macOS`).
pub fn enumerate_system_cameras() -> Result<Vec<CameraDevice>, CameraError> {
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        crate::camera_gamepad::enumerate_cameras()
    }
    #[cfg(target_os = "windows")]
    {
        windows::enumerate_mf_cameras()
    }
    #[cfg(target_os = "macos")]
    {
        macos::enumerate_avfoundation_cameras()
    }
    #[cfg(not(any(
        all(target_os = "linux", target_pointer_width = "64"),
        target_os = "windows",
        target_os = "macos"
    )))]
    {
        Err(CameraError::Unsupported {
            what: "camera enumeration",
        })
    }
}
