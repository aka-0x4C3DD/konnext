//! Windows virtual driver clients (`ViGEmBus`, IDD `IddCx`, `MediaFoundation`/`DirectShow`
//! cameras, and `WinRT` SMTC Now Playing).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::Write as _;
use std::mem::size_of;
use std::ptr::NonNull;

use konnext_proto::media::{MprisAction, MprisControlCommand, MprisNowPlaying};
use konnext_proto::screen::{
    MAX_DISPLAY_DIMENSION, MAX_NAME_BYTES, MAX_TITLE_BYTES, MAX_VIRTUAL_DISPLAYS,
    VirtualDisplayConfig,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, RPC_E_CHANGED_MODE, S_OK,
};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICE_MIRRORING_DRIVER, DISPLAY_DEVICEW, EnumDisplayDevicesW,
};
use windows::Win32::Media::DirectShow::ICreateDevEnum;
use windows::Win32::Media::MediaFoundation::{
    CLSID_SystemDeviceEnum, CLSID_VideoInputDeviceCategory, IMFActivate, IMFAsyncCallback,
    IMFAttributes, IMFVirtualCamera, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_VERSION, MFCreateAttributes,
    MFEnumDeviceSources, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup,
    MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime_Session,
    MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, IBindCtx, IEnumMoniker, IMoniker,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{GUID, HRESULT, HSTRING, PCSTR, PCWSTR, PWSTR};

use super::{
    DriverProbeStatus, Ds4SubmitReport, IOCTL_DS4_SUBMIT_REPORT, IOCTL_VIGEM_CHECK_VERSION,
    IOCTL_VIGEM_PLUGIN_TARGET, IOCTL_VIGEM_UNPLUG_TARGET, IOCTL_VIGEM_WAIT_DEVICE_READY,
    IOCTL_XUSB_SUBMIT_REPORT, VIGEM_DEVICE_PATH, ViGEmTargetKind, VigEmCheckVersion,
    VigEmPluginTarget, VigEmUnplugTarget, VigEmWaitDeviceReady, XusbSubmitReport,
    gamepad_state_to_ds4_report, gamepad_state_to_xusb_report, validate_virtual_display_spec,
};
use crate::audio_media::AudioError;
use crate::camera_gamepad::{CameraDevice, CameraError, CameraMode, GamepadState, PixelFormat};
use crate::error::PlatformError;

const IDD_PIPE_CANDIDATES: &[&str] = &[
    r"\\.\pipe\KonnextVdd",
    r"\\.\pipe\VirtualDisplayDriver",
    r"\\.\ParsecVdd",
];

const IDD_ADAPTER_MARKERS: &[&str] = &[
    "konnext virtual display",
    "iddcx",
    "virtual display driver",
    "parsec virtual display",
    "indirect display",
];

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_slice_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    let mut end = s.len().min(max_bytes);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 kernel device `HANDLE`s opened via `CreateFileW` have no thread affinity;
// `DeviceIoControl` and `CloseHandle` are thread-safe and lifetime stays owned here.
unsafe impl Send for OwnedHandle {}
// SAFETY: `&OwnedHandle` only performs kernel `DeviceIoControl` operations on a valid OS handle.
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was opened via `CreateFileW` and has not yet been closed.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct OwnedModule(HMODULE);

impl Drop for OwnedModule {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by `LoadLibraryW` and has not been freed.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: initializes COM MTA for the current thread when not already initialized.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(hr.message())
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: balances a matching successful `CoInitializeEx` on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn open_device_handle(path: &str) -> Result<OwnedHandle, std::io::Error> {
    let wide = to_wide_null(path);
    // SAFETY: `wide` is NUL-terminated UTF-16; `CreateFileW` opens an existing kernel/pipe device.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))?;
    Ok(OwnedHandle(handle))
}

fn send_ioctl_in<T>(handle: &OwnedHandle, code: u32, payload: &T) -> Result<(), CameraError> {
    let in_size = u32::try_from(size_of::<T>())
        .map_err(|_| CameraError::Invalid("IOCTL payload size overflow".into()))?;
    let mut returned = 0u32;
    // SAFETY: `handle.0` is an open device handle and `payload` points to `in_size` readable bytes.
    unsafe {
        DeviceIoControl(
            handle.0,
            code,
            Some(std::ptr::from_ref(payload).cast()),
            in_size,
            None,
            0,
            Some(&raw mut returned),
            None,
        )
    }
    .map_err(|err| CameraError::Io {
        op: "ViGEmBus DeviceIoControl",
        source: std::io::Error::from_raw_os_error(err.code().0),
    })
}

// ---------------------------------------------------------------------------------------------
// ViGEmBus user-space IOCTL client
// ---------------------------------------------------------------------------------------------

/// Probes whether Nefarius `ViGEmBus` (`\\.\ViGEmBus`) is installed and responding.
#[must_use]
pub fn probe_vigembus() -> DriverProbeStatus {
    match VigEmClient::connect() {
        Ok(_) => DriverProbeStatus {
            driver_name: "ViGEmBus",
            installed: true,
            detail: "ViGEmBus kernel bus driver is installed and ready (Xbox 360 / DualShock 4)."
                .into(),
            setup_hint: None,
        },
        Err(err) => DriverProbeStatus {
            driver_name: "ViGEmBus",
            installed: false,
            detail: format!("ViGEmBus unavailable ({err})."),
            setup_hint: Some(
                "Install Nefarius ViGEmBus (https://github.com/nefarius/ViGEmBus/releases) to enable remote controller injection on Windows.",
            ),
        },
    }
}

/// Active connection to `\\.\ViGEmBus`.
pub struct VigEmClient {
    handle: OwnedHandle,
    next_serial: u32,
}

impl VigEmClient {
    /// Open `\\.\ViGEmBus` and verify protocol version compatibility.
    pub fn connect() -> Result<Self, CameraError> {
        let handle =
            open_device_handle(VIGEM_DEVICE_PATH).map_err(|source| CameraError::Unavailable {
                path: VIGEM_DEVICE_PATH.to_string(),
                source,
            })?;
        let check = VigEmCheckVersion::new();
        send_ioctl_in(&handle, IOCTL_VIGEM_CHECK_VERSION, &check)?;
        Ok(Self {
            handle,
            next_serial: 1,
        })
    }

    /// Plug in a new virtual Xbox 360 or `DualShock` 4 target and wait until `PnP` reports it ready.
    pub fn plugin(&mut self, kind: ViGEmTargetKind) -> Result<VigEmTarget, CameraError> {
        let serial_no = self.next_serial;
        self.next_serial = self.next_serial.saturating_add(1);
        let req = VigEmPluginTarget::new(serial_no, kind);
        send_ioctl_in(&self.handle, IOCTL_VIGEM_PLUGIN_TARGET, &req)?;

        let wait = VigEmWaitDeviceReady::new(serial_no);
        if let Err(err) = send_ioctl_in(&self.handle, IOCTL_VIGEM_WAIT_DEVICE_READY, &wait) {
            let unplug = VigEmUnplugTarget::new(serial_no);
            let _ = send_ioctl_in(&self.handle, IOCTL_VIGEM_UNPLUG_TARGET, &unplug);
            return Err(err);
        }

        let bus_handle = open_device_handle(VIGEM_DEVICE_PATH).map_err(|source| {
            let unplug = VigEmUnplugTarget::new(serial_no);
            let _ = send_ioctl_in(&self.handle, IOCTL_VIGEM_UNPLUG_TARGET, &unplug);
            CameraError::Unavailable {
                path: VIGEM_DEVICE_PATH.to_string(),
                source,
            }
        })?;

        Ok(VigEmTarget {
            handle: bus_handle,
            serial_no,
            kind,
            plugged: true,
        })
    }
}

/// Plugged-in virtual controller target on `ViGEmBus`; automatically neutralizes & unplugs on drop.
pub struct VigEmTarget {
    handle: OwnedHandle,
    serial_no: u32,
    kind: ViGEmTargetKind,
    plugged: bool,
}

impl VigEmTarget {
    #[must_use]
    pub const fn serial_no(&self) -> u32 {
        self.serial_no
    }

    #[must_use]
    pub const fn kind(&self) -> ViGEmTargetKind {
        self.kind
    }

    /// Submit an input snapshot to the virtual Xbox 360 or `DualShock` 4 target.
    pub fn submit(&mut self, state: &GamepadState) -> Result<(), CameraError> {
        if !self.plugged {
            return Err(CameraError::Device("ViGEm target already unplugged".into()));
        }
        match self.kind {
            ViGEmTargetKind::Xbox360 => {
                let pkt =
                    XusbSubmitReport::new(self.serial_no, gamepad_state_to_xusb_report(state));
                send_ioctl_in(&self.handle, IOCTL_XUSB_SUBMIT_REPORT, &pkt)
            }
            ViGEmTargetKind::DualShock4 => {
                let pkt = Ds4SubmitReport::new(self.serial_no, gamepad_state_to_ds4_report(state));
                send_ioctl_in(&self.handle, IOCTL_DS4_SUBMIT_REPORT, &pkt)
            }
        }
    }

    /// Neutralize held buttons/axes and cleanly unplug the virtual device.
    pub fn unplug(mut self) -> Result<(), CameraError> {
        self.unplug_inner()
    }

    fn unplug_inner(&mut self) -> Result<(), CameraError> {
        if !self.plugged {
            return Ok(());
        }
        let _ = self.submit(&GamepadState::default());
        self.plugged = false;
        let req = VigEmUnplugTarget::new(self.serial_no);
        send_ioctl_in(&self.handle, IOCTL_VIGEM_UNPLUG_TARGET, &req)
    }
}

impl Drop for VigEmTarget {
    fn drop(&mut self) {
        let _ = self.unplug_inner();
    }
}

// ---------------------------------------------------------------------------------------------
// Windows Indirect Display Driver (IDD) client
// ---------------------------------------------------------------------------------------------

/// Probe active Windows display adapters and IDD control pipes for a signed IDD virtual display.
#[must_use]
pub fn probe_idd_driver() -> DriverProbeStatus {
    let mut active_pipe = None;
    for candidate in IDD_PIPE_CANDIDATES {
        if open_device_handle(candidate).is_ok() {
            active_pipe = Some(*candidate);
            break;
        }
    }

    let mut matched_adapter = None;
    let mut idx = 0u32;
    loop {
        let mut dev = DISPLAY_DEVICEW {
            cb: u32::try_from(size_of::<DISPLAY_DEVICEW>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `dev.cb` is initialized to `size_of::<DISPLAY_DEVICEW>()` and `dev` is writable.
        let ok = unsafe { EnumDisplayDevicesW(PCWSTR::null(), idx, &raw mut dev, 0) }.as_bool();
        if !ok {
            break;
        }
        idx = idx.saturating_add(1);
        let desc = wide_slice_to_string(&dev.DeviceString);
        let dev_id = wide_slice_to_string(&dev.DeviceID);
        let combined = format!("{desc} {dev_id}").to_ascii_lowercase();
        let is_mirror_or_idd = (dev.StateFlags & DISPLAY_DEVICE_MIRRORING_DRIVER).0 != 0
            || IDD_ADAPTER_MARKERS.iter().any(|m| combined.contains(m));
        if is_mirror_or_idd {
            matched_adapter = Some(desc);
            break;
        }
    }

    match (active_pipe, matched_adapter) {
        (Some(pipe), adapter) => DriverProbeStatus {
            driver_name: "Windows IDD",
            installed: true,
            detail: format!(
                "IDD virtual display pipe {pipe} active{}",
                adapter.map_or_else(String::new, |a| format!(" (adapter: {a})"))
            ),
            setup_hint: None,
        },
        (None, Some(adapter)) => DriverProbeStatus {
            driver_name: "Windows IDD",
            installed: false,
            detail: format!(
                "Found display adapter '{adapter}', but no user-mode IDD control pipe is listening."
            ),
            setup_hint: Some("Start the signed IDD companion service or install Konnext IDD."),
        },
        (None, None) => DriverProbeStatus {
            driver_name: "Windows IDD",
            installed: false,
            detail: "No signed Windows Indirect Display Driver (IddCx) is installed.".into(),
            setup_hint: Some(
                "Install a signed IddCx Virtual Display Driver (e.g., Konnext IDD / Parsec VDD) to create extended displays.",
            ),
        },
    }
}

/// Manages up to [`MAX_VIRTUAL_DISPLAYS`] Windows IDD virtual displays (`320..=7680`).
pub struct WindowsIddClient {
    pipe_path: Option<String>,
    active: BTreeMap<u8, VirtualDisplayConfig>,
}

impl WindowsIddClient {
    /// Detect an active IDD user-mode control pipe (never fabricates success when missing).
    #[must_use]
    pub fn detect() -> Self {
        let pipe_path = IDD_PIPE_CANDIDATES
            .iter()
            .find(|p| open_device_handle(p).is_ok())
            .map(|p| (*p).to_string());
        Self {
            pipe_path,
            active: BTreeMap::new(),
        }
    }

    /// Create or update virtual display `cfg.id` (`320..=7680`, `<= 10` displays).
    pub fn create(&mut self, cfg: &VirtualDisplayConfig) -> Result<(), PlatformError> {
        let spec = validate_virtual_display_spec(cfg)?;
        if !self.active.contains_key(&spec.id) && self.active.len() >= MAX_VIRTUAL_DISPLAYS {
            return Err(PlatformError::DisplayKvm(format!(
                "at most {MAX_VIRTUAL_DISPLAYS} virtual displays are allowed"
            )));
        }
        let Some(pipe) = &self.pipe_path else {
            return Err(PlatformError::DisplayKvm(
                "Windows IDD driver is not installed (missing signed IddCx adapter / control pipe)"
                    .into(),
            ));
        };
        let cmd = serde_json::json!({
            "op": "apply",
            "id": spec.id,
            "name": spec.name,
            "width": spec.width,
            "height": spec.height,
            "refresh_hz": spec.refresh_hz,
            "scale_percent": spec.scale_percent,
        });
        write_idd_pipe_command(pipe, &cmd.to_string())?;
        self.active.insert(cfg.id, cfg.clone());
        Ok(())
    }

    /// Remove virtual display `id`; no-op if not currently active.
    pub fn remove(&mut self, id: u8) -> Result<(), PlatformError> {
        if self.active.remove(&id).is_none() {
            return Ok(());
        }
        if let Some(pipe) = &self.pipe_path {
            let cmd = serde_json::json!({ "op": "remove", "id": id });
            write_idd_pipe_command(pipe, &cmd.to_string())?;
        }
        Ok(())
    }

    /// Tear down all active virtual displays cleanly (revoke / disconnect / drop).
    pub fn clear_all(&mut self) -> Result<(), PlatformError> {
        let ids: Vec<u8> = self.active.keys().copied().collect();
        let mut first_err = None;
        for id in ids {
            if let Err(err) = self.remove(id)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl Drop for WindowsIddClient {
    fn drop(&mut self) {
        let _ = self.clear_all();
    }
}

fn write_idd_pipe_command(pipe: &str, line: &str) -> Result<(), PlatformError> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe)
        .map_err(|err| PlatformError::DisplayKvm(format!("Windows IDD pipe {pipe}: {err}")))?;
    writeln!(file, "{line}")
        .map_err(|err| PlatformError::DisplayKvm(format!("Windows IDD write failed: {err}")))?;
    file.flush()
        .map_err(|err| PlatformError::DisplayKvm(format!("Windows IDD flush failed: {err}")))
}

// ---------------------------------------------------------------------------------------------
// Windows MediaFoundation camera enumeration + MFCreateVirtualCamera / DirectShow bridge
// ---------------------------------------------------------------------------------------------

fn take_mf_allocated_string(attr: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut pw = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: `attr` is a live COM object; `GetAllocatedString` allocates `pw` via `CoTaskMemAlloc`.
    let res = unsafe { attr.GetAllocatedString(key, &raw mut pw, &raw mut len) };
    if res.is_err() || pw.is_null() {
        return None;
    }
    // SAFETY: `pw` is valid NUL-terminated UTF-16 from MediaFoundation; freed immediately after.
    let text = unsafe { pw.to_string() }.ok();
    // SAFETY: `pw` was allocated by `IMFAttributes::GetAllocatedString` (`CoTaskMemAlloc`).
    unsafe {
        CoTaskMemFree(Some(pw.as_ptr().cast()));
    }
    text.filter(|s| !s.trim().is_empty())
}

/// Enumerate Windows video capture devices using `MediaFoundation` (`MFEnumDeviceSources`).
pub fn enumerate_mf_cameras() -> Result<Vec<CameraDevice>, CameraError> {
    let _com = ComGuard::init().map_err(CameraError::Device)?;
    // SAFETY: initializes MediaFoundation on the calling process/thread.
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
        .map_err(|e| CameraError::Device(e.message()))?;

    let result = (|| -> Result<Vec<CameraDevice>, CameraError> {
        let mut attrs: Option<IMFAttributes> = None;
        // SAFETY: allocates a 1-slot `IMFAttributes` store.
        unsafe { MFCreateAttributes(&raw mut attrs, 1) }
            .map_err(|e| CameraError::Device(e.message()))?;
        let attrs =
            attrs.ok_or_else(|| CameraError::Device("MFCreateAttributes returned null".into()))?;
        // SAFETY: `MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE` expects the video capture source GUID.
        unsafe {
            attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
        }
        .map_err(|e| CameraError::Device(e.message()))?;

        let mut raw_list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: `MFEnumDeviceSources` writes `count` `IMFActivate` pointers into `CoTaskMemAlloc` array.
        unsafe { MFEnumDeviceSources(&attrs, &raw mut raw_list, &raw mut count) }
            .map_err(|e| CameraError::Device(e.message()))?;

        let mut devices = Vec::new();
        if !raw_list.is_null() && count > 0 {
            let n = usize::try_from(count).unwrap_or(0);
            // SAFETY: `raw_list` has `n` `Option<IMFActivate>` slots allocated by `MFEnumDeviceSources`.
            let slice = unsafe { std::slice::from_raw_parts_mut(raw_list, n) };
            for (idx, slot) in slice.iter_mut().enumerate() {
                let Some(activate) = slot.take() else {
                    continue;
                };
                let attr_ref: &IMFAttributes = &activate;
                let name =
                    take_mf_allocated_string(attr_ref, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                        .unwrap_or_else(|| format!("Windows Camera {idx}"));
                let sym = take_mf_allocated_string(
                    attr_ref,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )
                .unwrap_or_else(|| format!("mf-cam-{idx}"));
                let info = konnext_proto::media::CameraDeviceInfo {
                    device_id: truncate_utf8(&sym, MAX_NAME_BYTES),
                    name: truncate_utf8(&name, MAX_NAME_BYTES),
                    max_width: 1920.min(MAX_DISPLAY_DIMENSION),
                    max_height: 1080.min(MAX_DISPLAY_DIMENSION),
                    max_fps: 30,
                };
                if info.validate().is_ok() {
                    devices.push(CameraDevice {
                        path: std::path::PathBuf::from(&info.device_id),
                        info,
                        modes: vec![CameraMode {
                            pixel: PixelFormat::Yuyv,
                            width: 1280,
                            height: 720,
                            fps: 30,
                        }],
                    });
                }
            }
            // SAFETY: `raw_list` array itself was allocated via `CoTaskMemAlloc` by `MFEnumDeviceSources`.
            unsafe {
                CoTaskMemFree(Some(raw_list.cast()));
            }
        }
        Ok(devices)
    })();

    // SAFETY: balances `MFStartup` above regardless of enumeration outcome.
    unsafe {
        let _ = MFShutdown();
    }
    if let Ok(list) = &result
        && list.is_empty()
        && let Ok(dshow) = enumerate_directshow_cameras()
        && !dshow.is_empty()
    {
        return Ok(dshow);
    }
    result
}

/// Fallback `DirectShow` video capture enumerator via `CLSID_SystemDeviceEnum` / `ICreateDevEnum`.
pub fn enumerate_directshow_cameras() -> Result<Vec<CameraDevice>, CameraError> {
    let _com = ComGuard::init().map_err(CameraError::Device)?;
    // SAFETY: instantiates the standard Windows DirectShow system device enumerator.
    let dev_enum: ICreateDevEnum =
        unsafe { CoCreateInstance(&CLSID_SystemDeviceEnum, None, CLSCTX_ALL) }
            .map_err(|e| CameraError::Device(e.message()))?;
    let mut enum_moniker: Option<IEnumMoniker> = None;
    // SAFETY: queries `CLSID_VideoInputDeviceCategory` monikers.
    unsafe {
        dev_enum.CreateClassEnumerator(&CLSID_VideoInputDeviceCategory, &raw mut enum_moniker, 0)
    }
    .map_err(|e| CameraError::Device(e.message()))?;
    let Some(enum_moniker) = enum_moniker else {
        return Ok(Vec::new());
    };
    let mut devices = Vec::new();
    let mut idx = 0usize;
    loop {
        let mut monikers: [Option<IMoniker>; 1] = [None];
        let mut fetched = 0u32;
        // SAFETY: `monikers` holds 1 writable `Option<IMoniker>` slot.
        let hr = unsafe { enum_moniker.Next(&mut monikers, Some(&raw mut fetched)) };
        if hr != S_OK || fetched == 0 {
            break;
        }
        if let Some(moniker) = monikers[0].take() {
            // SAFETY: queries the moniker display name; freed via `CoTaskMemFree`.
            let display = unsafe { moniker.GetDisplayName(None::<&IBindCtx>, None::<&IMoniker>) }
                .ok()
                .and_then(|pw| {
                    if pw.is_null() {
                        return None;
                    }
                    let s = unsafe { pw.to_string() }.ok();
                    unsafe { CoTaskMemFree(Some(pw.as_ptr().cast())) };
                    s
                })
                .unwrap_or_else(|| format!("dshow-cam-{idx}"));
            let info = konnext_proto::media::CameraDeviceInfo {
                device_id: truncate_utf8(&display, MAX_NAME_BYTES),
                name: truncate_utf8(&format!("DirectShow Camera {idx}"), MAX_NAME_BYTES),
                max_width: 1920.min(MAX_DISPLAY_DIMENSION),
                max_height: 1080.min(MAX_DISPLAY_DIMENSION),
                max_fps: 30,
            };
            if info.validate().is_ok() {
                devices.push(CameraDevice {
                    path: std::path::PathBuf::from(&info.device_id),
                    info,
                    modes: vec![CameraMode {
                        pixel: PixelFormat::Yuyv,
                        width: 1280,
                        height: 720,
                        fps: 30,
                    }],
                });
            }
            idx += 1;
        }
    }
    Ok(devices)
}

type FnMfCreateVirtualCamera = unsafe extern "system" fn(
    i32,
    i32,
    i32,
    PCWSTR,
    PCWSTR,
    *const GUID,
    u32,
    *mut *mut c_void,
) -> HRESULT;

fn resolve_mf_create_virtual_camera() -> Result<(OwnedModule, FnMfCreateVirtualCamera), CameraError>
{
    let dll = to_wide_null("mfsensorgroup.dll");
    // SAFETY: loads optional Windows 11 FrameServer DLL dynamically so Server 2022/Win10 never fail import resolution.
    let module = unsafe { LoadLibraryW(PCWSTR(dll.as_ptr())) }.map_err(|_| CameraError::Unsupported {
        what: "Windows MFCreateVirtualCamera (mfsensorgroup.dll missing; requires Windows 11 22H2+)",
    })?;
    let owned = OwnedModule(module);
    // SAFETY: `owned.0` is a loaded module and symbol name is NUL-terminated ASCII.
    let proc = unsafe { GetProcAddress(owned.0, PCSTR(c"MFCreateVirtualCamera".as_ptr().cast())) }
        .ok_or(CameraError::Unsupported {
            what: "MFCreateVirtualCamera export missing from mfsensorgroup.dll",
        })?;
    // SAFETY: `MFCreateVirtualCamera` ABI matches Microsoft's documented `mfvirtualcamera.h` signature.
    let fn_ptr: FnMfCreateVirtualCamera = unsafe { std::mem::transmute(proc) };
    Ok((owned, fn_ptr))
}

/// Probe `MFCreateVirtualCamera` availability without crashing on Windows Server / Win10.
#[must_use]
pub fn probe_virtual_camera() -> DriverProbeStatus {
    match resolve_mf_create_virtual_camera() {
        Ok(_) => DriverProbeStatus {
            driver_name: "Windows MediaFoundation Virtual Camera",
            installed: true,
            detail: "mfsensorgroup.dll exports MFCreateVirtualCamera (FrameServer virtual camera ready).".into(),
            setup_hint: None,
        },
        Err(err) => DriverProbeStatus {
            driver_name: "Windows MediaFoundation Virtual Camera",
            installed: false,
            detail: format!("MFCreateVirtualCamera unavailable ({err})."),
            setup_hint: Some(
                "Requires Windows 11 22H2+ (mfsensorgroup.dll) with registered Konnext IMFMediaSource CLSID or DirectShow virtual filter.",
            ),
        },
    }
}

/// Windows 11+ `IMFVirtualCamera` wrapper that stops, removes, and shuts down cleanly on drop.
pub struct WindowsVirtualCamera {
    _module: OwnedModule,
    _com: ComGuard,
    camera: IMFVirtualCamera,
    active: bool,
}

impl WindowsVirtualCamera {
    /// Register and start a `MediaFoundation` software virtual camera backed by `source_clsid`.
    pub fn start(friendly_name: &str, source_clsid: &str) -> Result<Self, CameraError> {
        let com = ComGuard::init().map_err(CameraError::Device)?;
        let (module, create_fn) = resolve_mf_create_virtual_camera()?;
        let wide_name = to_wide_null(friendly_name);
        let wide_clsid = to_wide_null(source_clsid);
        let mut raw_cam: *mut c_void = std::ptr::null_mut();
        // SAFETY: arguments match `MFCreateVirtualCamera` and `raw_cam` receives an owned `IMFVirtualCamera`.
        let hr = unsafe {
            create_fn(
                MFVirtualCameraType_SoftwareCameraSource.0,
                MFVirtualCameraLifetime_Session.0,
                MFVirtualCameraAccess_CurrentUser.0,
                PCWSTR(wide_name.as_ptr()),
                PCWSTR(wide_clsid.as_ptr()),
                std::ptr::null(),
                0,
                &raw mut raw_cam,
            )
        };
        hr.ok().map_err(|e| CameraError::Device(e.message()))?;
        let ptr = NonNull::new(raw_cam)
            .ok_or_else(|| CameraError::Device("MFCreateVirtualCamera returned null".into()))?;
        // SAFETY: `MFCreateVirtualCamera` succeeded and returned an owned `IMFVirtualCamera` pointer.
        let camera: IMFVirtualCamera = unsafe { windows::core::Interface::from_raw(ptr.as_ptr()) };
        // SAFETY: `camera` is a valid newly created `IMFVirtualCamera`.
        unsafe { camera.Start(None::<&IMFAsyncCallback>) }.map_err(|e| {
            let _ = unsafe { camera.Shutdown() };
            CameraError::Device(e.message())
        })?;
        Ok(Self {
            _module: module,
            _com: com,
            camera,
            active: true,
        })
    }

    /// Stop, remove from `FrameServer`, and shut down the virtual camera.
    pub fn teardown(&mut self) -> Result<(), CameraError> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        // SAFETY: `self.camera` is an initialized `IMFVirtualCamera`.
        unsafe {
            let _ = self.camera.Stop();
            let _ = self.camera.Remove();
            self.camera
                .Shutdown()
                .map_err(|e| CameraError::Device(e.message()))
        }
    }
}

impl Drop for WindowsVirtualCamera {
    fn drop(&mut self) {
        let _ = self.teardown();
    }
}

// ---------------------------------------------------------------------------------------------
// Windows SMTC (`GlobalSystemMediaTransportControlsSessionManager`) Now Playing bridge
// ---------------------------------------------------------------------------------------------

fn smtc_manager() -> Result<(ComGuard, GlobalSystemMediaTransportControlsSessionManager), AudioError>
{
    let com = ComGuard::init().map_err(AudioError::Player)?;
    let mgr = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .map_err(|e| AudioError::Player(e.message()))?
        .join()
        .map_err(|e| AudioError::Player(e.message()))?;
    Ok((com, mgr))
}

fn ticks_100ns_to_ms(ticks: i64) -> u64 {
    u64::try_from(ticks.max(0)).unwrap_or(0) / 10_000
}

fn read_smtc_session(
    session: &GlobalSystemMediaTransportControlsSession,
) -> Option<MprisNowPlaying> {
    let app_id = session.SourceAppUserModelId().ok()?.to_string_lossy();
    let player_id = truncate_utf8(
        if app_id.trim().is_empty() {
            "windows.smtc"
        } else {
            &app_id
        },
        MAX_NAME_BYTES,
    );
    let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = truncate_utf8(
        &props
            .Title()
            .unwrap_or_else(|_| HSTRING::new())
            .to_string_lossy(),
        MAX_TITLE_BYTES,
    );
    let artist = truncate_utf8(
        &props
            .Artist()
            .unwrap_or_else(|_| HSTRING::new())
            .to_string_lossy(),
        MAX_TITLE_BYTES,
    );
    let album = truncate_utf8(
        &props
            .AlbumTitle()
            .unwrap_or_else(|_| HSTRING::new())
            .to_string_lossy(),
        MAX_TITLE_BYTES,
    );
    let playing = session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .is_ok_and(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
    let (position_ms, length_ms) = session.GetTimelineProperties().map_or((0, 0), |tl| {
        let pos = tl.Position().map_or(0, |t| ticks_100ns_to_ms(t.duration));
        let end = tl.EndTime().map_or(0, |t| ticks_100ns_to_ms(t.duration));
        (pos, end)
    });
    let np = MprisNowPlaying {
        player_id,
        title,
        artist,
        album,
        playing,
        position_ms,
        length_ms,
    };
    np.validate().ok().map(|()| np)
}

/// Enumerate active Windows SMTC media sessions (`NowPlaying`).
pub fn list_smtc_now_playing() -> Result<Vec<MprisNowPlaying>, AudioError> {
    let (_com, mgr) = smtc_manager()?;
    let sessions = mgr
        .GetSessions()
        .map_err(|e| AudioError::Player(e.message()))?;
    let mut out = Vec::new();
    for session in &sessions {
        if let Some(np) = read_smtc_session(&session) {
            out.push(np);
        }
    }
    Ok(out)
}

/// Dispatch transport control command (`Play`, `Pause`, `Next`, `SeekTo`, etc.) to a Windows SMTC session.
pub fn control_smtc_now_playing(cmd: &MprisControlCommand) -> Result<(), AudioError> {
    cmd.validate()?;
    let (_com, mgr) = smtc_manager()?;
    let sessions = mgr
        .GetSessions()
        .map_err(|e| AudioError::Player(e.message()))?;
    let target = sessions
        .into_iter()
        .find(|s| {
            s.SourceAppUserModelId().is_ok_and(|id| {
                truncate_utf8(&id.to_string_lossy(), MAX_NAME_BYTES) == cmd.player_id
            })
        })
        .ok_or(AudioError::InvalidPlayerId)?;

    let ok = match cmd.action {
        MprisAction::Play => target.TryPlayAsync(),
        MprisAction::Pause => target.TryPauseAsync(),
        MprisAction::PlayPause => target.TryTogglePlayPauseAsync(),
        MprisAction::Stop => target.TryStopAsync(),
        MprisAction::Next => target.TrySkipNextAsync(),
        MprisAction::Previous => target.TrySkipPreviousAsync(),
        MprisAction::SeekTo { position_ms } => {
            let ticks = i64::try_from(position_ms.saturating_mul(10_000)).unwrap_or(i64::MAX);
            target.TryChangePlaybackPositionAsync(ticks)
        }
    }
    .map_err(|e| AudioError::Player(e.message()))?
    .join()
    .map_err(|e| AudioError::Player(e.message()))?;

    if ok {
        Ok(())
    } else {
        Err(AudioError::Player(format!(
            "SMTC session '{}' rejected command {:?}",
            cmd.player_id, cmd.action
        )))
    }
}
