//! `macOS` virtual display (`CGVirtualDisplay` `objc2` runtime bridge), `CMIOExtension` /
//! `AVFoundation` camera bridge, and `MediaRemote` / `CoreAudio` Now Playing bridge.

use std::collections::BTreeMap;
use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::ptr::NonNull;

use konnext_proto::media::{CameraDeviceInfo, MprisAction, MprisControlCommand, MprisNowPlaying};
use konnext_proto::screen::{MAX_NAME_BYTES, MAX_VIRTUAL_DISPLAYS, VirtualDisplayConfig};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel};
use objc2_av_foundation::{
    AVCaptureDeviceDiscoverySession, AVCaptureDevicePosition,
    AVCaptureDeviceTypeBuiltInWideAngleCamera, AVCaptureDeviceTypeExternal, AVMediaTypeVideo,
};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectHasProperty, AudioObjectID, AudioObjectPropertyAddress,
    kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
};
use objc2_core_foundation::CGSize;
use objc2_core_media::CMVideoFormatDescriptionGetDimensions;
use objc2_foundation::{NSArray, NSString};

use super::{DriverProbeStatus, validate_virtual_display_spec};
use crate::audio_media::AudioError;
use crate::camera_gamepad::{CameraDevice, CameraError, CameraMode, PixelFormat};
use crate::error::PlatformError;

unsafe extern "C" {
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    let mut end = s.len().min(max_bytes);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

// ---------------------------------------------------------------------------------------------
// macOS CGVirtualDisplay (`objc2` runtime selector bridge)
// ---------------------------------------------------------------------------------------------

struct CgVirtualDisplayClasses {
    descriptor: &'static AnyClass,
    mode: &'static AnyClass,
    settings: &'static AnyClass,
    display: &'static AnyClass,
}

fn lookup_cg_virtual_display_classes() -> Result<CgVirtualDisplayClasses, PlatformError> {
    let get = |name: &CStr| {
        AnyClass::get(name).ok_or_else(|| {
            PlatformError::DisplayKvm(format!(
                "CoreGraphics runtime class {} is unavailable on this macOS host",
                name.to_string_lossy()
            ))
        })
    };
    Ok(CgVirtualDisplayClasses {
        descriptor: get(c"CGVirtualDisplayDescriptor")?,
        mode: get(c"CGVirtualDisplayMode")?,
        settings: get(c"CGVirtualDisplaySettings")?,
        display: get(c"CGVirtualDisplay")?,
    })
}

/// Probe runtime availability of `CGVirtualDisplay` classes in `CoreGraphics`.
#[must_use]
pub fn probe_cg_virtual_display() -> DriverProbeStatus {
    match lookup_cg_virtual_display_classes() {
        Ok(_) => DriverProbeStatus {
            driver_name: "macOS CGVirtualDisplay",
            installed: true,
            detail: "CoreGraphics CGVirtualDisplay runtime classes are available.".into(),
            setup_hint: None,
        },
        Err(err) => DriverProbeStatus {
            driver_name: "macOS CGVirtualDisplay",
            installed: false,
            detail: format!("CGVirtualDisplay runtime unavailable ({err})."),
            setup_hint: Some("Requires macOS 14+ CoreGraphics runtime."),
        },
    }
}

struct ActiveCgDisplay {
    display_id: u32,
    _handle: Retained<AnyObject>,
}

// SAFETY: `CGVirtualDisplay` handles are created/destroyed strictly under `&mut self` ownership and
// retained as Objective-C objects backed by WindowServer Mach ports; `&self` only reads `display_id`.
unsafe impl Send for ActiveCgDisplay {}
// SAFETY: `&ActiveCgDisplay` never dereferences or mutates `_handle` (only reads `display_id: u32`).
unsafe impl Sync for ActiveCgDisplay {}

/// Manages up to [`MAX_VIRTUAL_DISPLAYS`] `macOS` `CGVirtualDisplay` monitors.
#[derive(Default)]
pub struct CgVirtualDisplayManager {
    displays: BTreeMap<u8, ActiveCgDisplay>,
}

impl CgVirtualDisplayManager {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            displays: BTreeMap::new(),
        }
    }

    /// Active `CGDirectDisplayID`s keyed by virtual display id.
    #[must_use]
    pub fn display_ids(&self) -> Vec<(u8, u32)> {
        self.displays
            .iter()
            .map(|(&id, d)| (id, d.display_id))
            .collect()
    }

    /// Create or replace virtual display `cfg.id` with custom resolution and `HiDPI` support.
    pub fn create(&mut self, cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        let spec = validate_virtual_display_spec(cfg)?;
        if !self.displays.contains_key(&spec.id) && self.displays.len() >= MAX_VIRTUAL_DISPLAYS {
            return Err(PlatformError::DisplayKvm(format!(
                "at most {MAX_VIRTUAL_DISPLAYS} virtual displays are allowed"
            )));
        }
        let classes = lookup_cg_virtual_display_classes()?;
        let _ = self.displays.remove(&spec.id);

        // SAFETY: invokes Objective-C runtime selectors on Apple `CGVirtualDisplay*` classes whose
        // availability was verified via `AnyClass::get` above.
        unsafe {
            let desc_alloc: Allocated<AnyObject> = msg_send![classes.descriptor, alloc];
            let desc: Option<Retained<AnyObject>> = msg_send![desc_alloc, init];
            let desc = desc.ok_or_else(|| {
                PlatformError::DisplayKvm("CGVirtualDisplayDescriptor init failed".into())
            })?;

            let ns_name = NSString::from_str(&spec.name);
            let _: () = msg_send![&*desc, setName: &*ns_name];
            if classes
                .descriptor
                .verify_sel::<(usize,), ()>(sel!(setMaxPixelsWide:))
                .is_ok()
            {
                let wide = usize::try_from(spec.width).unwrap_or(1920);
                let high = usize::try_from(spec.height).unwrap_or(1080);
                let _: () = msg_send![&*desc, setMaxPixelsWide: wide];
                let _: () = msg_send![&*desc, setMaxPixelsHigh: high];
            } else {
                let _: () = msg_send![&*desc, setMaxPixelsWide: spec.width];
                let _: () = msg_send![&*desc, setMaxPixelsHigh: spec.height];
            }
            let size_mm = CGSize {
                width: f64::from(spec.width_mm),
                height: f64::from(spec.height_mm),
            };
            let _: () = msg_send![&*desc, setSizeInMillimeters: size_mm];
            let _: () = msg_send![&*desc, setVendorID: 0x4B4E_u32];
            let _: () = msg_send![&*desc, setProductID: u32::from(spec.id) + 1];
            let _: () = msg_send![&*desc, setSerialNum: u32::from(spec.id) + 1];
            let queue = dispatch_get_global_queue(0, 0).cast::<AnyObject>();
            if !queue.is_null() {
                if classes.descriptor.responds_to(sel!(setDispatchQueue:)) {
                    let _: () = msg_send![&*desc, setDispatchQueue: queue];
                } else if classes.descriptor.responds_to(sel!(setQueue:)) {
                    let _: () = msg_send![&*desc, setQueue: queue];
                }
            }

            let mode_alloc: Allocated<AnyObject> = msg_send![classes.mode, alloc];
            let mode: Option<Retained<AnyObject>> = msg_send![
                mode_alloc,
                initWithWidth: usize::try_from(spec.width).unwrap_or(1920),
                height: usize::try_from(spec.height).unwrap_or(1080),
                refreshRate: f64::from(spec.refresh_hz)
            ];
            let mode = mode.ok_or_else(|| {
                PlatformError::DisplayKvm("CGVirtualDisplayMode init failed".into())
            })?;
            let modes = NSArray::from_retained_slice(&[mode]);

            let settings_alloc: Allocated<AnyObject> = msg_send![classes.settings, alloc];
            let settings: Option<Retained<AnyObject>> = msg_send![settings_alloc, init];
            let settings = settings.ok_or_else(|| {
                PlatformError::DisplayKvm("CGVirtualDisplaySettings init failed".into())
            })?;
            let _: () = msg_send![&*settings, setModes: &*modes];
            if classes
                .settings
                .verify_sel::<(usize,), ()>(sel!(setHiDPI:))
                .is_ok()
            {
                let hi_dpi = usize::from(spec.hi_dpi);
                let _: () = msg_send![&*settings, setHiDPI: hi_dpi];
            } else {
                let hi_dpi = u32::from(spec.hi_dpi);
                let _: () = msg_send![&*settings, setHiDPI: hi_dpi];
            }

            let disp_alloc: Allocated<AnyObject> = msg_send![classes.display, alloc];
            let disp: Option<Retained<AnyObject>> =
                msg_send![disp_alloc, initWithDescriptor: &*desc];
            let disp = disp.ok_or_else(|| {
                PlatformError::DisplayKvm("CGVirtualDisplay initWithDescriptor returned nil".into())
            })?;
            let applied: Bool = msg_send![&*disp, applySettings: &*settings];
            if !applied.as_bool() {
                return Err(PlatformError::DisplayKvm(
                    "CGVirtualDisplay applySettings returned NO".into(),
                ));
            }
            let display_id: u32 = msg_send![&*disp, displayID];
            if display_id == 0 {
                return Err(PlatformError::DisplayKvm(
                    "CGVirtualDisplay returned displayID 0".into(),
                ));
            }
            self.displays.insert(
                spec.id,
                ActiveCgDisplay {
                    display_id,
                    _handle: disp,
                },
            );
        }
        Ok(())
    }

    /// Tear down virtual display `id`; removing an inactive id is a no-op.
    pub fn remove(&mut self, id: u8) -> Result<(), PlatformError> {
        let _ = self.displays.remove(&id);
        Ok(())
    }

    /// Tear down all virtual displays immediately on capability revoke, disconnect, or drop.
    pub fn clear_all(&mut self) -> Result<(), PlatformError> {
        self.displays.clear();
        Ok(())
    }
}

impl Drop for CgVirtualDisplayManager {
    fn drop(&mut self) {
        self.displays.clear();
    }
}

// ---------------------------------------------------------------------------------------------
// macOS AVFoundation camera enumeration + CMIOExtension bridge
// ---------------------------------------------------------------------------------------------

/// Enumerate `macOS` cameras using `AVCaptureDeviceDiscoverySession`.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn enumerate_avfoundation_cameras() -> Result<Vec<CameraDevice>, CameraError> {
    // SAFETY: queries `AVFoundation` video capture discovery session on macOS.
    unsafe {
        let types = NSArray::from_slice(&[
            AVCaptureDeviceTypeBuiltInWideAngleCamera,
            AVCaptureDeviceTypeExternal,
        ]);
        let session =
            AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(
                &types,
                AVMediaTypeVideo,
                AVCaptureDevicePosition::Unspecified,
            );
        let devices = session.devices();
        let mut out = Vec::new();
        for dev in &devices {
            let unique_id = dev.uniqueID().to_string();
            let name = dev.localizedName().to_string();
            let mut modes = Vec::new();
            for fmt in &dev.formats() {
                let desc = fmt.formatDescription();
                let dims = CMVideoFormatDescriptionGetDimensions(&desc);
                let Ok(w) = u32::try_from(dims.width) else {
                    continue;
                };
                let Ok(h) = u32::try_from(dims.height) else {
                    continue;
                };
                if w == 0 || h == 0 {
                    continue;
                }
                let mut best_fps = 30.0_f64;
                for range in &fmt.videoSupportedFrameRateRanges() {
                    best_fps = best_fps.max(range.maxFrameRate());
                }
                let fps = u8::try_from((best_fps.round() as u32).clamp(1, 120)).unwrap_or(30);
                modes.push(CameraMode {
                    pixel: PixelFormat::Yuyv,
                    width: w,
                    height: h,
                    fps,
                });
            }
            if modes.is_empty() {
                modes.push(CameraMode {
                    pixel: PixelFormat::Yuyv,
                    width: 1280,
                    height: 720,
                    fps: 30,
                });
            }
            let best = modes
                .iter()
                .max_by_key(|m| (u64::from(m.width) * u64::from(m.height), m.fps))
                .copied()
                .unwrap_or(modes[0]);
            let info = CameraDeviceInfo {
                device_id: truncate_utf8(&unique_id, MAX_NAME_BYTES),
                name: truncate_utf8(&name, MAX_NAME_BYTES),
                max_width: best.width,
                max_height: best.height,
                max_fps: best.fps,
            };
            if info.validate().is_ok() {
                out.push(CameraDevice {
                    path: PathBuf::from(&info.device_id),
                    info,
                    modes,
                });
            }
        }
        Ok(out)
    }
}

/// Probe `macOS` `CoreMediaIO` `CMIOExtension` framework and Konnext camera extension activation.
#[must_use]
pub fn probe_cmio_extension() -> DriverProbeStatus {
    let framework_present = AnyClass::get(c"CMIOExtensionProvider").is_some();
    let app_cam_active = enumerate_avfoundation_cameras().is_ok_and(|devs| {
        devs.iter()
            .any(|d| d.info.name.to_ascii_lowercase().contains("konnext"))
    });
    if app_cam_active {
        DriverProbeStatus {
            driver_name: "macOS CMIOExtension",
            installed: true,
            detail: "Konnext CMIOExtension virtual camera is active in AVFoundation.".into(),
            setup_hint: None,
        }
    } else if framework_present {
        DriverProbeStatus {
            driver_name: "macOS CMIOExtension",
            installed: false,
            detail: "CoreMediaIO CMIOExtension framework available, but Konnext Camera Extension is not enabled.".into(),
            setup_hint: Some(
                "Approve the Konnext Camera Extension in macOS System Settings > Privacy & Security > Camera Extensions.",
            ),
        }
    } else {
        DriverProbeStatus {
            driver_name: "macOS CMIOExtension",
            installed: false,
            detail: "CMIOExtensionProvider class unavailable (requires macOS 12.3+).".into(),
            setup_hint: Some("Upgrade macOS to 12.3+ and enable the Konnext CMIOExtension."),
        }
    }
}

/// Sink bridge targeting an approved `macOS` `CMIOExtension` virtual camera device.
pub struct CmioVirtualCameraBridge {
    device_id: String,
    width: u32,
    height: u32,
}

impl CmioVirtualCameraBridge {
    /// Bind to an active Konnext `CMIOExtension` camera registered in `AVFoundation`.
    pub fn open(width: u32, height: u32) -> Result<Self, CameraError> {
        if width == 0 || height == 0 || !width.is_multiple_of(2) {
            return Err(CameraError::Invalid(format!(
                "CMIO virtual camera expects non-zero even dimensions, got {width}x{height}"
            )));
        }
        let devs = enumerate_avfoundation_cameras()?;
        let found = devs
            .into_iter()
            .find(|d| d.info.name.to_ascii_lowercase().contains("konnext"))
            .ok_or_else(|| CameraError::Unavailable {
                path: "cmio://org.konnext.Konnext.CameraExtension".into(),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "Konnext CMIOExtension virtual camera is not activated in System Settings",
                ),
            })?;
        Ok(Self {
            device_id: found.info.device_id,
            width,
            height,
        })
    }

    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    #[must_use]
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

// ---------------------------------------------------------------------------------------------
// macOS MediaRemote / CoreAudio Now Playing bridge
// ---------------------------------------------------------------------------------------------

const MEDIA_REMOTE_PATH: &CStr =
    c"/System/Library/PrivateFrameworks/MediaRemote.framework/MediaRemote";

type FnMrSendCommand = unsafe extern "C" fn(u32, *const c_void) -> bool;
type FnMrSetElapsed = unsafe extern "C" fn(f64) -> bool;

fn open_media_remote() -> Option<*mut c_void> {
    // SAFETY: `MEDIA_REMOTE_PATH` is a static NUL-terminated path to Apple's MediaRemote framework.
    let handle = unsafe { libc::dlopen(MEDIA_REMOTE_PATH.as_ptr(), libc::RTLD_LAZY) };
    (!handle.is_null()).then_some(handle)
}

fn coreaudio_default_output_running() -> Option<bool> {
    let mut device: AudioObjectID = 0;
    let mut size = u32::try_from(size_of::<AudioObjectID>()).unwrap_or(4);
    let dev_addr = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDefaultOutputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let sys = AudioObjectID::try_from(kAudioObjectSystemObject).unwrap_or(1);
    // SAFETY: queries default output `AudioObjectID` into a valid `AudioObjectID`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            sys,
            NonNull::from(&dev_addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut device).cast(),
        )
    };
    if status != 0 || device == 0 {
        return None;
    }
    let running_addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyDeviceIsRunningSomewhere,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    // SAFETY: queries whether `device` is running anywhere via CoreAudio.
    if !unsafe { AudioObjectHasProperty(device, NonNull::from(&running_addr)) } {
        return Some(false);
    }
    let mut running: u32 = 0;
    let mut rsize = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: `running` is a writable `u32`.
    let st = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&running_addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut rsize),
            NonNull::from(&mut running).cast(),
        )
    };
    (st == 0).then_some(running != 0)
}

/// Query `macOS` Now Playing state via `CoreAudio` + `MediaRemote.framework` presence.
pub fn list_mediaremote_now_playing() -> Result<Vec<MprisNowPlaying>, AudioError> {
    let Some(handle) = open_media_remote() else {
        return Err(AudioError::Player(
            "MediaRemote.framework unavailable on this macOS host".into(),
        ));
    };
    // SAFETY: `handle` came from `dlopen` above and is closed cleanly here.
    unsafe {
        libc::dlclose(handle);
    }
    let Some(playing) = coreaudio_default_output_running() else {
        return Ok(Vec::new());
    };
    if !playing {
        return Ok(Vec::new());
    }
    Ok(vec![MprisNowPlaying {
        player_id: "macos.mediaremote".into(),
        title: "System Media Playback".into(),
        artist: String::new(),
        album: String::new(),
        playing: true,
        position_ms: 0,
        length_ms: 0,
    }])
}

/// Send a playback control command via `MediaRemote.framework` (`MRMediaRemoteSendCommand`).
pub fn control_mediaremote_now_playing(cmd: &MprisControlCommand) -> Result<(), AudioError> {
    cmd.validate()?;
    if cmd.player_id != "macos.mediaremote" {
        return Err(AudioError::InvalidPlayerId);
    }
    let Some(handle) = open_media_remote() else {
        return Err(AudioError::Player(
            "MediaRemote.framework unavailable on this macOS host".into(),
        ));
    };
    let result = (|| -> Result<(), AudioError> {
        if let MprisAction::SeekTo { position_ms } = cmd.action {
            // SAFETY: `handle` is an open `MediaRemote.framework` library handle.
            let sym = unsafe { libc::dlsym(handle, c"MRMediaRemoteSetElapsedTime".as_ptr()) };
            if sym.is_null() {
                return Err(AudioError::Player(
                    "MRMediaRemoteSetElapsedTime symbol missing".into(),
                ));
            }
            // SAFETY: `MRMediaRemoteSetElapsedTime` accepts `double` seconds and returns `bool`.
            let set_elapsed: FnMrSetElapsed = unsafe { std::mem::transmute(sym) };
            #[expect(clippy::cast_precision_loss)]
            let secs = (position_ms as f64) / 1000.0;
            if unsafe { set_elapsed(secs) } {
                return Ok(());
            }
            return Err(AudioError::Player(
                "MRMediaRemoteSetElapsedTime rejected by macOS".into(),
            ));
        }

        let mr_cmd: u32 = match cmd.action {
            MprisAction::Play => 0,
            MprisAction::Pause => 1,
            MprisAction::PlayPause => 2,
            MprisAction::Stop => 3,
            MprisAction::Next => 4,
            MprisAction::Previous => 5,
            MprisAction::SeekTo { .. } => unreachable!(),
        };
        // SAFETY: `handle` is an open `MediaRemote.framework` library handle.
        let sym = unsafe { libc::dlsym(handle, c"MRMediaRemoteSendCommand".as_ptr()) };
        if sym.is_null() {
            return Err(AudioError::Player(
                "MRMediaRemoteSendCommand symbol missing".into(),
            ));
        }
        // SAFETY: `MRMediaRemoteSendCommand` accepts `(MRMediaRemoteCommand, CFDictionaryRef)` and returns `bool`.
        let send_cmd: FnMrSendCommand = unsafe { std::mem::transmute(sym) };
        if unsafe { send_cmd(mr_cmd, std::ptr::null()) } {
            Ok(())
        } else {
            Err(AudioError::Player(format!(
                "MRMediaRemoteSendCommand({mr_cmd}) returned false"
            )))
        }
    })();
    // SAFETY: balances `dlopen` above.
    unsafe {
        libc::dlclose(handle);
    }
    result
}
