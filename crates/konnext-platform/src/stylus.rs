//! Cross-OS stylus/pen sample normalization, tablet mapping, capture, and OS injection.
//!
//! * **Linux (`linux`):** `/dev/uinput` virtual drawing tablet (`ABS_X`, `ABS_Y`,
//!   `ABS_PRESSURE`, `ABS_TILT_X`, `ABS_TILT_Y`, `BTN_TOOL_PEN`, `BTN_TOOL_RUBBER`, `BTN_TOUCH`,
//!   `BTN_STYLUS`, `INPUT_PROP_DIRECT`).
//! * **Windows (`windows`):** `PT_PEN` synthetic pointer device (`CreateSyntheticPointerDevice` /
//!   `InjectSyntheticPointerInput`) and `GetPointerPenInfo` capture conversion.
//! * **macOS (`macos`):** `CGEvent` tablet proximity and tablet point field injection/extraction.

use konnext_proto::message::StylusSample;

use crate::display_kvm::MonitorInfo;
use crate::error::PlatformError;

pub const UINPUT_AXIS_MAX: i32 = 32_767;
pub const UINPUT_PRESSURE_MAX: i32 = 4_095;
pub const WINDOWS_PEN_PRESSURE_MAX: u32 = 1_024;
pub const STYLUS_TILT_MAX_DEGREES: i32 = 90;

pub(crate) fn stylus_err(msg: impl Into<String>) -> PlatformError {
    PlatformError::DisplayKvm(format!("stylus: {}", msg.into()))
}

/// Active stylus tool tip kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylusToolKind {
    Pen,
    Eraser,
}

/// Target desktop/display coordinate space for mapping normalized stylus `(x_norm, y_norm)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabletBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl TabletBounds {
    /// Select bounds for `monitor_index`, falling back to the primary monitor (or 1920x1080).
    #[must_use]
    pub fn from_monitors(monitors: &[MonitorInfo], monitor_index: Option<usize>) -> Self {
        let chosen = monitor_index
            .and_then(|idx| monitors.get(idx))
            .or_else(|| monitors.iter().find(|m| m.primary))
            .or_else(|| monitors.first());
        chosen.map_or(
            Self {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            |m| Self {
                x: m.x,
                y: m.y,
                width: m.width.max(1),
                height: m.height.max(1),
            },
        )
    }
}

/// Raw integer stylus readings from an OS digitizer before normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawStylusReading {
    pub x: i32,
    pub y: i32,
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
    pub pressure: i32,
    pub max_pressure: i32,
    pub tilt_x_deg: i32,
    pub tilt_y_deg: i32,
    pub barrel_button: bool,
    pub eraser: bool,
    pub tip_down: bool,
}

/// Bounded integer tablet axes and pixel coordinates derived from a validated [`StylusSample`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappedTabletPoint {
    pub pixel_x: i32,
    pub pixel_y: i32,
    pub abs_x: i32,
    pub abs_y: i32,
    pub uinput_pressure: i32,
    pub win_pressure: u32,
    pub tilt_x_deg: i32,
    pub tilt_y_deg: i32,
    pub tool: StylusToolKind,
    pub tip_down: bool,
    pub barrel_button: bool,
}

/// Stylus capability status for the current host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StylusCapabilities {
    pub backend_name: String,
    pub injection_ready: bool,
    pub pressure_levels: u32,
    pub supports_tilt: bool,
    pub supports_eraser: bool,
}

/// Clamp finite stylus axes into protocol unit bounds and verify via [`StylusSample::validate`].
///
/// Rejects `NaN` or infinite floats rather than masking corrupted telemetry.
#[expect(clippy::too_many_arguments)]
pub fn clamp_stylus_sample(
    x_norm: f32,
    y_norm: f32,
    pressure: f32,
    tilt_x: f32,
    tilt_y: f32,
    barrel_button: bool,
    eraser: bool,
    tip_down: bool,
) -> Result<StylusSample, PlatformError> {
    for (name, val) in [
        ("x_norm", x_norm),
        ("y_norm", y_norm),
        ("pressure", pressure),
        ("tilt_x", tilt_x),
        ("tilt_y", tilt_y),
    ] {
        if !val.is_finite() {
            return Err(stylus_err(format!("non-finite stylus axis {name}")));
        }
    }
    let sample = StylusSample {
        x_norm: x_norm.clamp(0.0, 1.0),
        y_norm: y_norm.clamp(0.0, 1.0),
        pressure: pressure.clamp(0.0, 1.0),
        tilt_x: tilt_x.clamp(-1.0, 1.0),
        tilt_y: tilt_y.clamp(-1.0, 1.0),
        barrel_button,
        eraser,
        tip_down,
    };
    sample.validate()?;
    Ok(sample)
}

fn normalize_span(val: i32, min: i32, max: i32, name: &str) -> Result<f32, PlatformError> {
    if max <= min {
        return Err(stylus_err(format!(
            "invalid {name} axis range {min}..={max}"
        )));
    }
    let span = f64::from(max) - f64::from(min);
    let norm = (f64::from(val) - f64::from(min)) / span;
    #[expect(clippy::cast_possible_truncation)]
    let out = (norm.clamp(0.0, 1.0)) as f32;
    Ok(out)
}

fn normalize_tilt_deg(deg: i32) -> f32 {
    let clamped = deg.clamp(-STYLUS_TILT_MAX_DEGREES, STYLUS_TILT_MAX_DEGREES);
    #[expect(clippy::cast_possible_truncation)]
    let out = (f64::from(clamped) / f64::from(STYLUS_TILT_MAX_DEGREES)).clamp(-1.0, 1.0) as f32;
    out
}

/// Convert raw digitizer integer coordinates/pressure/tilt degrees into a validated [`StylusSample`].
pub fn normalize_raw_stylus_axes(raw: RawStylusReading) -> Result<StylusSample, PlatformError> {
    let x_norm = normalize_span(raw.x, raw.min_x, raw.max_x, "x")?;
    let y_norm = normalize_span(raw.y, raw.min_y, raw.max_y, "y")?;
    let pressure = if raw.max_pressure <= 0 {
        if raw.tip_down { 1.0 } else { 0.0 }
    } else {
        normalize_span(raw.pressure, 0, raw.max_pressure, "pressure")?
    };
    let tilt_x = normalize_tilt_deg(raw.tilt_x_deg);
    let tilt_y = normalize_tilt_deg(raw.tilt_y_deg);
    clamp_stylus_sample(
        x_norm,
        y_norm,
        pressure,
        tilt_x,
        tilt_y,
        raw.barrel_button,
        raw.eraser,
        raw.tip_down,
    )
}

#[expect(clippy::cast_possible_truncation)]
fn scale_unit_i32(unit: f32, max: i32) -> i32 {
    (f64::from(unit.clamp(0.0, 1.0)) * f64::from(max))
        .round()
        .clamp(0.0, f64::from(max)) as i32
}

#[expect(clippy::cast_possible_truncation)]
fn scale_signed_i32(unit: f32, max_abs: i32) -> i32 {
    (f64::from(unit.clamp(-1.0, 1.0)) * f64::from(max_abs))
        .round()
        .clamp(-f64::from(max_abs), f64::from(max_abs)) as i32
}

/// Validate `sample` and map it to bounded OS pixel, uinput, and Win32 `POINTER_PEN_INFO` values.
#[expect(clippy::cast_possible_truncation)]
pub fn map_sample_to_tablet(
    sample: &StylusSample,
    bounds: TabletBounds,
) -> Result<MappedTabletPoint, PlatformError> {
    sample.validate()?;
    if bounds.width == 0 || bounds.height == 0 {
        return Err(stylus_err(
            "tablet bounds width and height must be positive",
        ));
    }
    let offset_x = (f64::from(sample.x_norm) * f64::from(bounds.width)).round() as i64;
    let offset_y = (f64::from(sample.y_norm) * f64::from(bounds.height)).round() as i64;
    let max_x = i64::from(bounds.x) + i64::from(bounds.width);
    let max_y = i64::from(bounds.y) + i64::from(bounds.height);
    let pixel_x = i32::try_from((i64::from(bounds.x) + offset_x).clamp(i64::from(bounds.x), max_x))
        .unwrap_or(bounds.x);
    let pixel_y = i32::try_from((i64::from(bounds.y) + offset_y).clamp(i64::from(bounds.y), max_y))
        .unwrap_or(bounds.y);

    let effective_pressure = if sample.tip_down {
        sample.pressure
    } else {
        0.0
    };
    let uinput_pressure = scale_unit_i32(effective_pressure, UINPUT_PRESSURE_MAX);
    let win_pressure = u32::try_from(scale_unit_i32(
        effective_pressure,
        i32::try_from(WINDOWS_PEN_PRESSURE_MAX).unwrap_or(1024),
    ))
    .unwrap_or(0);

    Ok(MappedTabletPoint {
        pixel_x,
        pixel_y,
        abs_x: scale_unit_i32(sample.x_norm, UINPUT_AXIS_MAX),
        abs_y: scale_unit_i32(sample.y_norm, UINPUT_AXIS_MAX),
        uinput_pressure,
        win_pressure,
        tilt_x_deg: scale_signed_i32(sample.tilt_x, STYLUS_TILT_MAX_DEGREES),
        tilt_y_deg: scale_signed_i32(sample.tilt_y, STYLUS_TILT_MAX_DEGREES),
        tool: if sample.eraser {
            StylusToolKind::Eraser
        } else {
            StylusToolKind::Pen
        },
        tip_down: sample.tip_down,
        barrel_button: sample.barrel_button,
    })
}

/// Cross-OS stylus event injection interface.
pub trait StylusInjector: Send {
    fn backend_name(&self) -> &'static str;
    fn inject_sample(&mut self, sample: &StylusSample) -> Result<(), PlatformError>;
}

/// Probe stylus injection capability on the running OS.
#[must_use]
pub fn probe_stylus_support() -> StylusCapabilities {
    #[cfg(target_os = "linux")]
    {
        use std::fs::OpenOptions;
        use std::os::unix::fs::OpenOptionsExt as _;
        let writable = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/uinput")
            .is_ok();
        StylusCapabilities {
            backend_name: "linux-uinput-tablet".to_string(),
            injection_ready: writable,
            pressure_levels: u32::try_from(UINPUT_PRESSURE_MAX).unwrap_or(4095) + 1,
            supports_tilt: true,
            supports_eraser: true,
        }
    }
    #[cfg(target_os = "windows")]
    {
        StylusCapabilities {
            backend_name: "windows-pt-pen".to_string(),
            injection_ready: true,
            pressure_levels: WINDOWS_PEN_PRESSURE_MAX + 1,
            supports_tilt: true,
            supports_eraser: true,
        }
    }
    #[cfg(target_os = "macos")]
    {
        StylusCapabilities {
            backend_name: "macos-cgevent-tablet".to_string(),
            injection_ready: true,
            pressure_levels: 4096,
            supports_tilt: true,
            supports_eraser: true,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        StylusCapabilities {
            backend_name: "mobile-touch".to_string(),
            injection_ready: false,
            pressure_levels: 0,
            supports_tilt: false,
            supports_eraser: false,
        }
    }
}

/// Connect the native OS stylus injector targeting `bounds`.
pub fn connect_default_stylus_injector(
    bounds: TabletBounds,
) -> Result<Box<dyn StylusInjector>, PlatformError> {
    #[cfg(target_os = "linux")]
    {
        let _ = bounds;
        Ok(Box::new(linux::UinputStylus::create(
            "Konnext Virtual Stylus",
        )?))
    }
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows::WindowsStylusInjector::new(bounds)?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(macos::MacOsStylusInjector::new(bounds)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = bounds;
        Err(stylus_err("stylus injection is unsupported on this OS"))
    }
}

// -------------------------------------------------------------------------------------------------
// Linux `/dev/uinput` virtual drawing tablet
// -------------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
pub mod linux {
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )]

    use std::ffi::c_int;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write as _};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use konnext_proto::message::StylusSample;

    use super::{
        RawStylusReading, STYLUS_TILT_MAX_DEGREES, StylusInjector, StylusToolKind, TabletBounds,
        UINPUT_AXIS_MAX, UINPUT_PRESSURE_MAX, map_sample_to_tablet, normalize_raw_stylus_axes,
        stylus_err,
    };
    use crate::error::PlatformError;

    pub const EV_SYN: u16 = 0x00;
    pub const EV_KEY: u16 = 0x01;
    pub const EV_ABS: u16 = 0x03;

    pub const SYN_REPORT: u16 = 0x00;

    pub const BTN_TOOL_PEN: u16 = 0x140;
    pub const BTN_TOOL_RUBBER: u16 = 0x141;
    pub const BTN_TOUCH: u16 = 0x14a;
    pub const BTN_STYLUS: u16 = 0x14b;

    pub const ABS_X: u16 = 0x00;
    pub const ABS_Y: u16 = 0x01;
    pub const ABS_PRESSURE: u16 = 0x18;
    pub const ABS_TILT_X: u16 = 0x1a;
    pub const ABS_TILT_Y: u16 = 0x1b;

    pub const INPUT_PROP_DIRECT: u16 = 0x01;

    const MAX_NAME: usize = 80;
    const SYSNAME_LEN: usize = 64;
    const IOC_WRITE: u32 = 1;
    const IOC_READ: u32 = 2;

    const fn ioc(dir: u32, ty: u8, nr: u32, size: usize) -> libc::Ioctl {
        ((dir << 30) | ((size as u32) << 16) | ((ty as u32) << 8) | nr) as libc::Ioctl
    }

    pub const UI_DEV_CREATE: libc::Ioctl = ioc(0, b'U', 1, 0);
    pub const UI_DEV_DESTROY: libc::Ioctl = ioc(0, b'U', 2, 0);
    pub const UI_DEV_SETUP: libc::Ioctl = ioc(IOC_WRITE, b'U', 3, size_of::<libc::uinput_setup>());
    pub const UI_ABS_SETUP: libc::Ioctl =
        ioc(IOC_WRITE, b'U', 4, size_of::<libc::uinput_abs_setup>());
    pub const UI_SET_EVBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 100, size_of::<c_int>());
    pub const UI_SET_KEYBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 101, size_of::<c_int>());
    pub const UI_SET_ABSBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 103, size_of::<c_int>());
    pub const UI_SET_PROPBIT: libc::Ioctl = ioc(IOC_WRITE, b'U', 110, size_of::<c_int>());
    pub const UI_GET_SYSNAME: libc::Ioctl = ioc(IOC_READ, b'U', 44, SYSNAME_LEN);

    /// Complete deterministic `/dev/uinput` setup payload for a stylus digitizer.
    #[derive(Clone, Copy)]
    pub struct UinputTabletPlan {
        pub ev_bits: [u16; 2],
        pub key_bits: [u16; 4],
        pub prop_bits: [u16; 1],
        pub abs_setups: [libc::uinput_abs_setup; 5],
        pub device_setup: libc::uinput_setup,
    }

    fn abs_setup(code: u16, minimum: i32, maximum: i32, resolution: i32) -> libc::uinput_abs_setup {
        libc::uinput_abs_setup {
            code,
            absinfo: libc::input_absinfo {
                value: 0,
                minimum,
                maximum,
                fuzz: 0,
                flat: 0,
                resolution,
            },
        }
    }

    /// Build the exact `/dev/uinput` ioctl capability & axis descriptor without touching `/dev/uinput`.
    pub fn build_uinput_tablet_plan(name: &str) -> Result<UinputTabletPlan, PlatformError> {
        if name.is_empty() || name.len() >= MAX_NAME {
            return Err(stylus_err(format!(
                "uinput tablet name must be 1..{MAX_NAME} bytes"
            )));
        }
        // SAFETY: `libc::uinput_setup` is a plain C aggregate of integers and `c_char` bytes.
        let mut device_setup: libc::uinput_setup = unsafe { std::mem::zeroed() };
        device_setup.id = libc::input_id {
            bustype: 0x03, // BUS_USB
            vendor: 0x1209,
            product: 0x4b02,
            version: 1,
        };
        for (dst, src) in device_setup.name.iter_mut().zip(name.bytes()) {
            *dst = src as libc::c_char;
        }
        Ok(UinputTabletPlan {
            ev_bits: [EV_KEY, EV_ABS],
            key_bits: [BTN_TOOL_PEN, BTN_TOOL_RUBBER, BTN_TOUCH, BTN_STYLUS],
            prop_bits: [INPUT_PROP_DIRECT],
            abs_setups: [
                abs_setup(ABS_X, 0, UINPUT_AXIS_MAX, 100),
                abs_setup(ABS_Y, 0, UINPUT_AXIS_MAX, 100),
                abs_setup(ABS_PRESSURE, 0, UINPUT_PRESSURE_MAX, 0),
                abs_setup(
                    ABS_TILT_X,
                    -STYLUS_TILT_MAX_DEGREES,
                    STYLUS_TILT_MAX_DEGREES,
                    1,
                ),
                abs_setup(
                    ABS_TILT_Y,
                    -STYLUS_TILT_MAX_DEGREES,
                    STYLUS_TILT_MAX_DEGREES,
                    1,
                ),
            ],
            device_setup,
        })
    }

    /// Encode one [`StylusSample`] into `evdev` `input_event` packets terminated by `SYN_REPORT`.
    pub fn encode_uinput_stylus_events(
        sample: &StylusSample,
    ) -> Result<Vec<libc::input_event>, PlatformError> {
        let mapped = map_sample_to_tablet(
            sample,
            TabletBounds {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        )?;
        let ev = |type_: u16, code: u16, value: i32| libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_,
            code,
            value,
        };
        let (pen_active, rubber_active) = match mapped.tool {
            StylusToolKind::Pen => (1, 0),
            StylusToolKind::Eraser => (0, 1),
        };
        Ok(vec![
            ev(EV_KEY, BTN_TOOL_PEN, pen_active),
            ev(EV_KEY, BTN_TOOL_RUBBER, rubber_active),
            ev(EV_KEY, BTN_TOUCH, i32::from(mapped.tip_down)),
            ev(EV_KEY, BTN_STYLUS, i32::from(mapped.barrel_button)),
            ev(EV_ABS, ABS_X, mapped.abs_x),
            ev(EV_ABS, ABS_Y, mapped.abs_y),
            ev(EV_ABS, ABS_PRESSURE, mapped.uinput_pressure),
            ev(EV_ABS, ABS_TILT_X, mapped.tilt_x_deg),
            ev(EV_ABS, ABS_TILT_Y, mapped.tilt_y_deg),
            ev(EV_SYN, SYN_REPORT, 0),
        ])
    }

    /// Snapshot of Linux `evdev` stylus axis and tool bits.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EvdevStylusState {
        pub abs_x: i32,
        pub abs_y: i32,
        pub pressure: i32,
        pub tilt_horizontal_deg: i32,
        pub tilt_vertical_deg: i32,
        pub barrel_button: bool,
        pub eraser: bool,
        pub tip_down: bool,
    }

    /// Normalize a Linux `evdev` tablet snapshot into a validated [`StylusSample`].
    pub fn stylus_sample_from_evdev_state(
        state: EvdevStylusState,
    ) -> Result<StylusSample, PlatformError> {
        normalize_raw_stylus_axes(RawStylusReading {
            x: state.abs_x,
            y: state.abs_y,
            min_x: 0,
            max_x: UINPUT_AXIS_MAX,
            min_y: 0,
            max_y: UINPUT_AXIS_MAX,
            pressure: state.pressure,
            max_pressure: UINPUT_PRESSURE_MAX,
            tilt_x_deg: state.tilt_horizontal_deg,
            tilt_y_deg: state.tilt_vertical_deg,
            barrel_button: state.barrel_button,
            eraser: state.eraser,
            tip_down: state.tip_down,
        })
    }

    fn xioctl<T>(file: &File, request: libc::Ioctl, arg: &mut T) -> io::Result<()> {
        loop {
            // SAFETY: `file` owns a live `/dev/uinput` fd and `arg` matches `request`'s C struct size.
            let rc = unsafe { libc::ioctl(file.as_raw_fd(), request, core::ptr::from_mut(arg)) };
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
        // SAFETY: `file` owns a live `/dev/uinput` fd and `request` takes a scalar `c_int`.
        let rc = unsafe { libc::ioctl(file.as_raw_fd(), request, value) };
        if rc >= 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Live `/dev/uinput` virtual drawing tablet; destroyed cleanly on [`Drop`].
    pub struct UinputStylus {
        file: File,
        created: bool,
        event_path: Option<PathBuf>,
    }

    impl UinputStylus {
        /// Create a virtual `/dev/uinput` stylus tablet device.
        pub fn create(name: &str) -> Result<Self, PlatformError> {
            let mut plan = build_uinput_tablet_plan(name)?;
            let file = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open("/dev/uinput")?;
            let mut dev = Self {
                file,
                created: false,
                event_path: None,
            };
            dev.apply_plan(&mut plan)?;
            dev.created = true;
            dev.event_path = dev.find_event_path();
            Ok(dev)
        }

        fn apply_plan(&self, plan: &mut UinputTabletPlan) -> Result<(), PlatformError> {
            for code in plan.ev_bits {
                ioctl_int(&self.file, UI_SET_EVBIT, c_int::from(code))?;
            }
            for code in plan.key_bits {
                ioctl_int(&self.file, UI_SET_KEYBIT, c_int::from(code))?;
            }
            for prop in plan.prop_bits {
                ioctl_int(&self.file, UI_SET_PROPBIT, c_int::from(prop))?;
            }
            for abs in &mut plan.abs_setups {
                ioctl_int(&self.file, UI_SET_ABSBIT, c_int::from(abs.code))?;
                xioctl(&self.file, UI_ABS_SETUP, abs)?;
            }
            xioctl(&self.file, UI_DEV_SETUP, &mut plan.device_setup)?;
            ioctl_int(&self.file, UI_DEV_CREATE, 0)?;
            Ok(())
        }

        #[must_use]
        pub fn event_path(&self) -> Option<&Path> {
            self.event_path.as_deref()
        }

        fn find_event_path(&self) -> Option<PathBuf> {
            let mut sysname = [0u8; SYSNAME_LEN];
            xioctl(&self.file, UI_GET_SYSNAME, &mut sysname).ok()?;
            let end = sysname
                .iter()
                .position(|b| *b == 0)
                .unwrap_or(sysname.len());
            let dir = Path::new("/sys/devices/virtual/input")
                .join(String::from_utf8_lossy(&sysname[..end]).as_ref());
            for _ in 0..25 {
                if let Some(event) = std::fs::read_dir(&dir).ok().and_then(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter_map(|e| e.file_name().into_string().ok())
                        .find(|n| n.starts_with("event"))
                }) {
                    return Some(Path::new("/dev/input").join(event));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        }

        /// Write a validated [`StylusSample`] to `/dev/uinput`.
        pub fn inject_sample(&mut self, sample: &StylusSample) -> Result<(), PlatformError> {
            let events = encode_uinput_stylus_events(sample)?;
            // SAFETY: `libc::input_event` is `#[repr(C)]` plain integers without uninitialized
            // padding on 64-bit Linux; viewing the slice as bytes is valid for its exact length.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    events.as_ptr().cast::<u8>(),
                    std::mem::size_of_val(events.as_slice()),
                )
            };
            self.file.write_all(bytes)?;
            Ok(())
        }
    }

    impl StylusInjector for UinputStylus {
        fn backend_name(&self) -> &'static str {
            "linux-uinput-tablet"
        }

        fn inject_sample(&mut self, sample: &StylusSample) -> Result<(), PlatformError> {
            Self::inject_sample(self, sample)
        }
    }

    impl Drop for UinputStylus {
        fn drop(&mut self) {
            if self.created {
                let _ = ioctl_int(&self.file, UI_DEV_DESTROY, 0);
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Windows `PT_PEN` synthetic pointer injection & capture
// -------------------------------------------------------------------------------------------------

#[cfg(target_os = "windows")]
pub mod windows {
    use konnext_proto::message::StylusSample;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Controls::{
        CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
        POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
    };
    use windows::Win32::UI::Input::Pointer::{
        GetPointerPenInfo, InjectSyntheticPointerInput, POINTER_FLAG_CONFIDENCE, POINTER_FLAG_DOWN,
        POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_NONE, POINTER_FLAG_UP,
        POINTER_FLAG_UPDATE, POINTER_INFO, POINTER_PEN_INFO,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PEN_FLAG_NONE, PEN_MASK_PRESSURE,
        PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN,
    };

    use super::{
        RawStylusReading, StylusInjector, StylusToolKind, TabletBounds, WINDOWS_PEN_PRESSURE_MAX,
        map_sample_to_tablet, normalize_raw_stylus_axes, stylus_err,
    };
    use crate::error::PlatformError;

    /// Build a Win32 `POINTER_TYPE_INFO` (`PT_PEN`) payload tracking tip down/move/up transitions.
    pub fn build_pointer_pen_info(
        sample: &StylusSample,
        bounds: TabletBounds,
        was_tip_down: bool,
        frame_id: u32,
    ) -> Result<POINTER_TYPE_INFO, PlatformError> {
        let mapped = map_sample_to_tablet(sample, bounds)?;
        let mut pointer_flags = POINTER_FLAG_INRANGE | POINTER_FLAG_CONFIDENCE;
        if mapped.tip_down {
            pointer_flags |= POINTER_FLAG_INCONTACT;
            pointer_flags |= if was_tip_down {
                POINTER_FLAG_UPDATE
            } else {
                POINTER_FLAG_DOWN
            };
        } else if was_tip_down {
            pointer_flags |= POINTER_FLAG_UP;
        } else {
            pointer_flags |= POINTER_FLAG_UPDATE;
        }
        if pointer_flags == POINTER_FLAG_NONE {
            pointer_flags = POINTER_FLAG_UPDATE;
        }

        let mut pen_flags = PEN_FLAG_NONE;
        if mapped.barrel_button {
            pen_flags |= PEN_FLAG_BARREL;
        }
        if matches!(mapped.tool, StylusToolKind::Eraser) {
            pen_flags |= PEN_FLAG_ERASER | PEN_FLAG_INVERTED;
        }

        let pen_info = POINTER_PEN_INFO {
            pointerInfo: POINTER_INFO {
                pointerType: PT_PEN,
                pointerId: 0,
                frameId: frame_id,
                pointerFlags: pointer_flags,
                ptPixelLocation: POINT {
                    x: mapped.pixel_x,
                    y: mapped.pixel_y,
                },
                ptPixelLocationRaw: POINT {
                    x: mapped.pixel_x,
                    y: mapped.pixel_y,
                },
                ..POINTER_INFO::default()
            },
            penFlags: pen_flags,
            penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
            pressure: mapped.win_pressure,
            rotation: 0,
            tiltX: mapped.tilt_x_deg,
            tiltY: mapped.tilt_y_deg,
        };

        Ok(POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 { penInfo: pen_info },
        })
    }

    /// Convert a captured Win32 `POINTER_PEN_INFO` into a validated [`StylusSample`].
    pub fn stylus_sample_from_pointer_pen_info(
        info: &POINTER_PEN_INFO,
        bounds: TabletBounds,
    ) -> Result<StylusSample, PlatformError> {
        let max_x = bounds
            .x
            .saturating_add(i32::try_from(bounds.width.max(1)).unwrap_or(1920));
        let max_y = bounds
            .y
            .saturating_add(i32::try_from(bounds.height.max(1)).unwrap_or(1080));
        let tip_down = (info.pointerInfo.pointerFlags & POINTER_FLAG_INCONTACT)
            != POINTER_FLAG_NONE
            || (info.pointerInfo.pointerFlags & POINTER_FLAG_DOWN) != POINTER_FLAG_NONE;
        let barrel_button = (info.penFlags & PEN_FLAG_BARREL) != 0;
        let eraser = (info.penFlags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED)) != 0;
        let pressure = i32::try_from(info.pressure).unwrap_or(0);
        normalize_raw_stylus_axes(RawStylusReading {
            x: info.pointerInfo.ptPixelLocation.x,
            y: info.pointerInfo.ptPixelLocation.y,
            min_x: bounds.x,
            max_x,
            min_y: bounds.y,
            max_y,
            pressure,
            max_pressure: i32::try_from(WINDOWS_PEN_PRESSURE_MAX).unwrap_or(1024),
            tilt_x_deg: info.tiltX,
            tilt_y_deg: info.tiltY,
            barrel_button,
            eraser,
            tip_down,
        })
    }

    /// Read a live `WM_POINTER*` pen event via `GetPointerPenInfo` and convert to [`StylusSample`].
    pub fn capture_pointer_pen_sample(
        pointer_id: u32,
        bounds: TabletBounds,
    ) -> Result<StylusSample, PlatformError> {
        let mut info = POINTER_PEN_INFO::default();
        // SAFETY: `info` is a valid initialized `POINTER_PEN_INFO` output struct.
        unsafe { GetPointerPenInfo(pointer_id, &raw mut info) }
            .map_err(|e| stylus_err(format!("GetPointerPenInfo({pointer_id}) failed: {e}")))?;
        stylus_sample_from_pointer_pen_info(&info, bounds)
    }

    /// Live Windows synthetic `PT_PEN` pointer injector (`InjectSyntheticPointerInput`).
    pub struct WindowsStylusInjector {
        device: HSYNTHETICPOINTERDEVICE,
        bounds: TabletBounds,
        was_tip_down: bool,
        frame_id: u32,
    }

    // SAFETY: `HSYNTHETICPOINTERDEVICE` has no thread affinity and access is serialized via `&mut self`.
    unsafe impl Send for WindowsStylusInjector {}

    impl WindowsStylusInjector {
        pub fn new(bounds: TabletBounds) -> Result<Self, PlatformError> {
            // SAFETY: Allocates a 1-contact synthetic `PT_PEN` device destroyed in `Drop`.
            let device =
                unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }
                    .map_err(|e| {
                        stylus_err(format!("CreateSyntheticPointerDevice(PT_PEN) failed: {e}"))
                    })?;
            Ok(Self {
                device,
                bounds,
                was_tip_down: false,
                frame_id: 1,
            })
        }
    }

    impl StylusInjector for WindowsStylusInjector {
        fn backend_name(&self) -> &'static str {
            "windows-pt-pen"
        }

        fn inject_sample(&mut self, sample: &StylusSample) -> Result<(), PlatformError> {
            let pti =
                build_pointer_pen_info(sample, self.bounds, self.was_tip_down, self.frame_id)?;
            self.frame_id = self.frame_id.wrapping_add(1).max(1);
            // SAFETY: `self.device` is live and `[pti]` is a valid 1-element `POINTER_TYPE_INFO` slice.
            unsafe { InjectSyntheticPointerInput(self.device, &[pti]) }
                .map_err(|e| stylus_err(format!("InjectSyntheticPointerInput failed: {e}")))?;
            self.was_tip_down = sample.tip_down;
            Ok(())
        }
    }

    impl Drop for WindowsStylusInjector {
        fn drop(&mut self) {
            // SAFETY: `self.device` was created by `CreateSyntheticPointerDevice` and is destroyed once.
            unsafe {
                DestroySyntheticPointerDevice(self.device);
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------
// macOS `CGEvent` tablet proximity and point fields
// -------------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
pub mod macos {
    use konnext_proto::message::StylusSample;
    use objc2_core_foundation::CGPoint;
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventMouseSubtype, CGEventTapLocation, CGEventType, CGMouseButton,
    };

    use super::{
        StylusInjector, StylusToolKind, TabletBounds, clamp_stylus_sample, map_sample_to_tablet,
        stylus_err,
    };
    use crate::error::PlatformError;

    const POINTER_TYPE_PEN: i64 = 1;
    const POINTER_TYPE_ERASER: i64 = 3;

    /// Injects macOS `CGEvent` tablet proximity and tablet-point events with pressure/tilt.
    pub struct MacOsStylusInjector {
        bounds: TabletBounds,
        last_tool: Option<StylusToolKind>,
        was_tip_down: bool,
    }

    impl MacOsStylusInjector {
        #[must_use]
        pub const fn new(bounds: TabletBounds) -> Self {
            Self {
                bounds,
                last_tool: None,
                was_tip_down: false,
            }
        }

        fn post_proximity(tool: StylusToolKind, enter: bool) -> Result<(), PlatformError> {
            let ev = CGEvent::new(None)
                .ok_or_else(|| stylus_err("CGEvent allocation for TabletProximity failed"))?;
            CGEvent::set_type(Some(&ev), CGEventType::TabletProximity);
            let ptr_type = match tool {
                StylusToolKind::Pen => POINTER_TYPE_PEN,
                StylusToolKind::Eraser => POINTER_TYPE_ERASER,
            };
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletProximityEventEnterProximity,
                i64::from(enter),
            );
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletProximityEventPointerType,
                ptr_type,
            );
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletProximityEventTabletID,
                1,
            );
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletProximityEventDeviceID,
                1,
            );
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
            Ok(())
        }
    }

    impl StylusInjector for MacOsStylusInjector {
        fn backend_name(&self) -> &'static str {
            "macos-cgevent-tablet"
        }

        fn inject_sample(&mut self, sample: &StylusSample) -> Result<(), PlatformError> {
            let mapped = map_sample_to_tablet(sample, self.bounds)?;
            if self.last_tool != Some(mapped.tool) {
                if let Some(prev) = self.last_tool {
                    Self::post_proximity(prev, false)?;
                }
                Self::post_proximity(mapped.tool, true)?;
                self.last_tool = Some(mapped.tool);
            }

            let ev_type = match (self.was_tip_down, mapped.tip_down) {
                (false, true) => CGEventType::LeftMouseDown,
                (true, true) => CGEventType::LeftMouseDragged,
                (true, false) => CGEventType::LeftMouseUp,
                (false, false) => CGEventType::MouseMoved,
            };
            let loc = CGPoint::new(f64::from(mapped.pixel_x), f64::from(mapped.pixel_y));
            let ev = CGEvent::new_mouse_event(None, ev_type, loc, CGMouseButton::Left)
                .ok_or_else(|| stylus_err("CGEvent mouse tablet allocation failed"))?;
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::MouseEventSubtype,
                i64::from(CGEventMouseSubtype::TabletPoint.0),
            );
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletEventPointX,
                i64::from(mapped.pixel_x),
            );
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletEventPointY,
                i64::from(mapped.pixel_y),
            );
            let btn_mask = i64::from(mapped.tip_down) | (i64::from(mapped.barrel_button) << 1);
            CGEvent::set_integer_value_field(
                Some(&ev),
                CGEventField::TabletEventPointButtons,
                btn_mask,
            );
            let pressure = if mapped.tip_down {
                f64::from(sample.pressure)
            } else {
                0.0
            };
            CGEvent::set_double_value_field(
                Some(&ev),
                CGEventField::TabletEventPointPressure,
                pressure,
            );
            CGEvent::set_double_value_field(
                Some(&ev),
                CGEventField::TabletEventTiltX,
                f64::from(sample.tilt_x),
            );
            CGEvent::set_double_value_field(
                Some(&ev),
                CGEventField::TabletEventTiltY,
                f64::from(sample.tilt_y),
            );
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
            self.was_tip_down = mapped.tip_down;
            Ok(())
        }
    }

    /// Extract a [`StylusSample`] from a macOS `CGEvent` carrying tablet-point fields.
    #[expect(clippy::cast_possible_truncation)]
    pub fn stylus_sample_from_cgevent(
        event: &CGEvent,
        bounds: TabletBounds,
    ) -> Result<Option<StylusSample>, PlatformError> {
        let subtype = CGEvent::integer_value_field(Some(event), CGEventField::MouseEventSubtype);
        let ev_type = CGEvent::r#type(Some(event));
        if ev_type != CGEventType::TabletPointer
            && subtype != i64::from(CGEventMouseSubtype::TabletPoint.0)
        {
            return Ok(None);
        }
        let loc = CGEvent::location(Some(event));
        let w = f64::from(bounds.width.max(1));
        let h = f64::from(bounds.height.max(1));
        let x_norm = ((loc.x - f64::from(bounds.x)) / w) as f32;
        let y_norm = ((loc.y - f64::from(bounds.y)) / h) as f32;
        let pressure =
            CGEvent::double_value_field(Some(event), CGEventField::TabletEventPointPressure) as f32;
        let tilt_x =
            CGEvent::double_value_field(Some(event), CGEventField::TabletEventTiltX) as f32;
        let tilt_y =
            CGEvent::double_value_field(Some(event), CGEventField::TabletEventTiltY) as f32;
        let buttons =
            CGEvent::integer_value_field(Some(event), CGEventField::TabletEventPointButtons);
        let ptr_type = CGEvent::integer_value_field(
            Some(event),
            CGEventField::TabletProximityEventPointerType,
        );
        let tip_down = (buttons & 1) != 0 || pressure > 0.0;
        let barrel_button = (buttons & 2) != 0;
        let eraser = ptr_type == POINTER_TYPE_ERASER;
        Ok(Some(clamp_stylus_sample(
            x_norm,
            y_norm,
            pressure,
            tilt_x,
            tilt_y,
            barrel_button,
            eraser,
            tip_down,
        )?))
    }
}
