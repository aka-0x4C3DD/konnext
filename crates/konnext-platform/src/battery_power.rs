//! Host battery/AC probe and capability-gated Overview quick actions (`Ring`, `LockScreen`,
//! `Sleep`, `SetDoNotDisturb`, `SetMasterVolume`), invoked strictly without shell interpolation.

use std::fs;
use std::io;
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::{Command, Stdio};

use konnext_proto::CapabilitySet;
use konnext_proto::desktop_deep::{OverviewQuickAction, PeerBatteryStatus};

use crate::error::PlatformError;

#[cfg(target_os = "macos")]
fn run_fixed_argv_ok(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn run_fixed_argv_checked(program: &str, args: &[&str]) -> Result<(), PlatformError> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(PlatformError::DisplayKvm(format!(
            "{program} failed ({}): {}",
            out.status,
            stderr.trim()
        )))
    }
}

/// Probe host laptop battery and AC state across Linux, Windows, and `macOS`.
#[must_use]
pub fn probe_battery_status() -> PeerBatteryStatus {
    #[cfg(target_os = "linux")]
    {
        probe_linux_power_supply(Path::new("/sys/class/power_supply"))
    }
    #[cfg(target_os = "windows")]
    {
        probe_windows_power_status()
    }
    #[cfg(target_os = "macos")]
    {
        probe_macos_battery()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        }
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse::<u64>().ok()
}

/// Parse Linux `sysfs` power supply directory (default `/sys/class/power_supply`) into a validated
/// [`PeerBatteryStatus`], ignoring peripheral batteries (`scope == "Device"`).
#[must_use]
pub fn probe_linux_power_supply(root: &Path) -> PeerBatteryStatus {
    let Ok(entries) = fs::read_dir(root) else {
        return PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        };
    };

    let mut total_pct: u64 = 0;
    let mut battery_count: u64 = 0;
    let mut any_charging = false;

    for entry in entries.flatten() {
        let p = entry.path();
        if read_trimmed(&p.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        if let Some(scope) = read_trimmed(&p.join("scope"))
            && !scope.eq_ignore_ascii_case("System")
        {
            continue;
        }
        if read_trimmed(&p.join("present")).as_deref() == Some("0") {
            continue;
        }

        let pct = read_u64(&p.join("capacity"))
            .or_else(|| {
                let now =
                    read_u64(&p.join("energy_now")).or_else(|| read_u64(&p.join("charge_now")))?;
                let full = read_u64(&p.join("energy_full"))
                    .or_else(|| read_u64(&p.join("charge_full")))?;
                (full > 0).then(|| (now.saturating_mul(100) / full).min(100))
            })
            .unwrap_or(0)
            .min(100);

        if let Some(status) = read_trimmed(&p.join("status"))
            && status.eq_ignore_ascii_case("Charging")
        {
            any_charging = true;
        }

        total_pct = total_pct.saturating_add(pct);
        battery_count += 1;
    }

    if battery_count == 0 {
        return PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        };
    }

    let percent = u8::try_from((total_pct / battery_count).min(100)).unwrap_or(100);
    PeerBatteryStatus {
        present: true,
        percent,
        charging: any_charging,
    }
}

/// Parse `pmset -g batt` output from `macOS` into a validated [`PeerBatteryStatus`].
#[must_use]
pub fn parse_pmset_batt(output: &str) -> PeerBatteryStatus {
    for line in output.lines() {
        if !line.contains("InternalBattery") {
            continue;
        }
        let Some(pct) = line.split_whitespace().find_map(|tok| {
            let trimmed = tok.trim_end_matches(';');
            let num = trimmed.strip_suffix('%')?;
            num.parse::<u8>().ok().map(|v| v.min(100))
        }) else {
            continue;
        };
        let charging = line
            .split(';')
            .map(|seg| seg.trim().to_ascii_lowercase())
            .any(|seg| seg == "charging" || seg.starts_with("charging "));
        return PeerBatteryStatus {
            present: true,
            percent: pct,
            charging,
        };
    }
    PeerBatteryStatus {
        present: false,
        percent: 0,
        charging: false,
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_battery() -> PeerBatteryStatus {
    let Ok(out) = Command::new("pmset")
        .args(["-g", "batt"])
        .stdin(Stdio::null())
        .output()
    else {
        return PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        };
    };
    if !out.status.success() {
        return PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        };
    }
    parse_pmset_batt(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(target_os = "windows")]
fn probe_windows_power_status() -> PeerBatteryStatus {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut st = SYSTEM_POWER_STATUS::default();
    // SAFETY: `st` is a writable `SYSTEM_POWER_STATUS` struct.
    if unsafe { GetSystemPowerStatus(&raw mut st) }.is_err() {
        return PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        };
    }
    // 128 = no system battery, 255 = unknown status.
    if (st.BatteryFlag & 128) != 0 || st.BatteryFlag == 255 || st.BatteryLifePercent > 100 {
        return PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        };
    }
    let charging =
        (st.BatteryFlag & 8) != 0 || (st.ACLineStatus == 1 && st.BatteryLifePercent < 100);
    PeerBatteryStatus {
        present: true,
        percent: st.BatteryLifePercent,
        charging,
    }
}

/// Enforce `granted.require(action.required_capability())` and `action.validate()`, then execute
/// the host quick action.
pub fn execute_authorized_overview_action(
    action: OverviewQuickAction,
    granted: CapabilitySet,
) -> Result<(), PlatformError> {
    action.validate()?;
    granted
        .require(action.required_capability())
        .map_err(|err| {
            PlatformError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                err.to_string(),
            ))
        })?;
    execute_overview_action(action)
}

/// Execute a validated host power/volume/DND/ring action using strict OS APIs or fixed-argv tools
/// with zero shell interpolation.
pub fn execute_overview_action(action: OverviewQuickAction) -> Result<(), PlatformError> {
    action.validate()?;
    #[cfg(target_os = "linux")]
    {
        execute_linux(action)
    }
    #[cfg(target_os = "windows")]
    {
        execute_windows(action)
    }
    #[cfg(target_os = "macos")]
    {
        execute_macos(action)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err(PlatformError::DisplayKvm(
            "overview host action unsupported on this OS".into(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn execute_linux(action: OverviewQuickAction) -> Result<(), PlatformError> {
    match action {
        OverviewQuickAction::Ring => {
            let played = Command::new("canberra-gtk-play")
                .args(["-i", "bell"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
                || (Path::new("/usr/share/sounds/freedesktop/stereo/bell.oga").exists()
                    && Command::new("paplay")
                        .arg("/usr/share/sounds/freedesktop/stereo/bell.oga")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success()));
            if !played {
                tracing::info!(
                    "Konnext host ring requested (no audio bell binary; emitting BEL + notice)"
                );
            }
            crate::tray_notify::send_notification(
                "Konnext Ring",
                "A paired device rang this computer.",
            );
            Ok(())
        }
        OverviewQuickAction::LockScreen => run_fixed_argv_checked("loginctl", &["lock-session"]),
        OverviewQuickAction::Sleep => run_fixed_argv_checked("systemctl", &["suspend"]),
        OverviewQuickAction::SetDoNotDisturb(enabled) => {
            let show_banners = if enabled { "false" } else { "true" };
            run_fixed_argv_checked(
                "gsettings",
                &[
                    "set",
                    "org.gnome.desktop.notifications",
                    "show-banners",
                    show_banners,
                ],
            )
        }
        OverviewQuickAction::SetMasterVolume(pct) => {
            let scalar = format!("{:.2}", f32::from(pct) / 100.0);
            let wpctl_ok = Command::new("wpctl")
                .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &scalar])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if wpctl_ok {
                return Ok(());
            }
            let pct_arg = format!("{pct}%");
            if Command::new("pactl")
                .args(["set-sink-volume", "@DEFAULT_SINK@", &pct_arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                return Ok(());
            }
            run_fixed_argv_checked("amixer", &["-q", "sset", "Master", &pct_arg])
        }
    }
}

#[cfg(target_os = "windows")]
fn execute_windows(action: OverviewQuickAction) -> Result<(), PlatformError> {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows::Win32::System::Power::SetSuspendState;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::Win32::System::Shutdown::LockWorkStation;
    use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;
    use windows::core::PCWSTR;

    match action {
        OverviewQuickAction::Ring => {
            // SAFETY: `MB_ICONASTERISK` is a standard system sound constant.
            let _ = unsafe { MessageBeep(MB_ICONASTERISK) };
            crate::tray_notify::send_notification(
                "Konnext Ring",
                "A paired device rang this computer.",
            );
            Ok(())
        }
        OverviewQuickAction::LockScreen => {
            // SAFETY: `LockWorkStation` locks the interactive Windows desktop session.
            unsafe { LockWorkStation() }
                .map_err(|e| PlatformError::DisplayKvm(format!("LockWorkStation failed: {e}")))
        }
        OverviewQuickAction::Sleep => {
            // SAFETY: requests normal system suspend without forcing apps or disabling wake events.
            let ok = unsafe { SetSuspendState(0, 0, 0) };
            if ok != 0 {
                Ok(())
            } else {
                Err(PlatformError::DisplayKvm("SetSuspendState failed".into()))
            }
        }
        OverviewQuickAction::SetDoNotDisturb(enabled) => {
            let subkey: Vec<u16> =
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Notifications\Settings"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
            let val_name: Vec<u16> = "NOC_GLOBAL_SETTING_TOASTS_ENABLED"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut hkey = HKEY::default();
            // SAFETY: opens/creates HKCU notifications setting key with `KEY_WRITE`.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    None,
                    &raw mut hkey,
                    None,
                )
            };
            if status.0 != 0 {
                return Err(PlatformError::DisplayKvm(format!(
                    "RegCreateKeyExW failed with win32 error {}",
                    status.0
                )));
            }
            let dword: u32 = u32::from(!enabled);
            let bytes = dword.to_le_bytes();
            // SAFETY: `hkey` is open and `bytes` is a 4-byte `REG_DWORD`.
            let write_status = unsafe {
                RegSetValueExW(
                    hkey,
                    PCWSTR(val_name.as_ptr()),
                    None,
                    REG_DWORD,
                    Some(&bytes),
                )
            };
            // SAFETY: `hkey` was opened by `RegCreateKeyExW`.
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            if write_status.0 == 0 {
                Ok(())
            } else {
                Err(PlatformError::DisplayKvm(format!(
                    "RegSetValueExW failed with win32 error {}",
                    write_status.0
                )))
            }
        }
        OverviewQuickAction::SetMasterVolume(pct) => {
            // SAFETY: initializes COM MTA for WASAPI endpoint volume control.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let should_uninit = hr.is_ok();
            if hr.is_err() && hr != RPC_E_CHANGED_MODE {
                return Err(PlatformError::DisplayKvm(hr.message()));
            }
            let res = (|| -> Result<(), PlatformError> {
                // SAFETY: instantiates `MMDeviceEnumerator` and activates `IAudioEndpointVolume`.
                unsafe {
                    let enumerator: IMMDeviceEnumerator =
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                            .map_err(|e| PlatformError::DisplayKvm(e.message()))?;
                    let device: IMMDevice = enumerator
                        .GetDefaultAudioEndpoint(eRender, eConsole)
                        .map_err(|e| PlatformError::DisplayKvm(e.message()))?;
                    let vol: IAudioEndpointVolume = device
                        .Activate(CLSCTX_ALL, None)
                        .map_err(|e| PlatformError::DisplayKvm(e.message()))?;
                    let scalar = (f32::from(pct) / 100.0).clamp(0.0, 1.0);
                    vol.SetMasterVolumeLevelScalar(scalar, std::ptr::null())
                        .map_err(|e| PlatformError::DisplayKvm(e.message()))
                }
            })();
            if should_uninit {
                // SAFETY: balances `CoInitializeEx`.
                unsafe {
                    CoUninitialize();
                }
            }
            res
        }
    }
}

#[cfg(target_os = "macos")]
fn execute_macos(action: OverviewQuickAction) -> Result<(), PlatformError> {
    use core::ffi::c_void;
    use core::mem::size_of;
    use core::ptr::{NonNull, null};

    use objc2_core_audio::{
        AudioObjectGetPropertyData, AudioObjectHasProperty, AudioObjectID,
        AudioObjectPropertyAddress, AudioObjectSetPropertyData, kAudioDevicePropertyVolumeScalar,
        kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    };

    match action {
        OverviewQuickAction::Ring => {
            let _ = run_fixed_argv_ok("afplay", &["/System/Library/Sounds/Glass.aiff"]);
            crate::tray_notify::send_notification(
                "Konnext Ring",
                "A paired device rang this computer.",
            );
            Ok(())
        }
        OverviewQuickAction::LockScreen => {
            type FnSacLock = unsafe extern "C" fn();
            let path = c"/System/Library/PrivateFrameworks/login.framework/login";
            // SAFETY: `path` is a static C string to Apple's login framework.
            let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
            if !handle.is_null() {
                // SAFETY: `handle` is open and `SACLockScreenImmediate` takes no arguments.
                let sym = unsafe { libc::dlsym(handle, c"SACLockScreenImmediate".as_ptr()) };
                let locked = if sym.is_null() {
                    false
                } else {
                    // SAFETY: `SACLockScreenImmediate` signature is `extern "C" fn()`.
                    let f: FnSacLock = unsafe { std::mem::transmute(sym) };
                    unsafe { f() };
                    true
                };
                // SAFETY: balances `dlopen`.
                unsafe {
                    libc::dlclose(handle);
                }
                if locked {
                    return Ok(());
                }
            }
            if run_fixed_argv_ok("pmset", &["displaysleepnow"]) {
                Ok(())
            } else {
                Err(PlatformError::DisplayKvm("macOS LockScreen failed".into()))
            }
        }
        OverviewQuickAction::Sleep => {
            if run_fixed_argv_ok("pmset", &["sleepnow"]) {
                Ok(())
            } else {
                Err(PlatformError::DisplayKvm("pmset sleepnow failed".into()))
            }
        }
        OverviewQuickAction::SetDoNotDisturb(enabled) => {
            let flag = if enabled { "true" } else { "false" };
            if run_fixed_argv_ok(
                "defaults",
                &[
                    "-currentHost",
                    "write",
                    "com.apple.notificationcenterui",
                    "doNotDisturb",
                    "-boolean",
                    flag,
                ],
            ) {
                Ok(())
            } else {
                Err(PlatformError::DisplayKvm(
                    "macOS defaults doNotDisturb update failed".into(),
                ))
            }
        }
        OverviewQuickAction::SetMasterVolume(pct) => {
            let sys = AudioObjectID::try_from(kAudioObjectSystemObject).unwrap_or(1);
            let dev_addr = AudioObjectPropertyAddress {
                mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            };
            let mut device: AudioObjectID = 0;
            let mut size = u32::try_from(size_of::<AudioObjectID>()).unwrap_or(4);
            // SAFETY: queries default output device ID.
            let st = unsafe {
                AudioObjectGetPropertyData(
                    sys,
                    NonNull::from(&dev_addr),
                    0,
                    null(),
                    NonNull::from(&mut size),
                    NonNull::from(&mut device).cast(),
                )
            };
            if st != 0 || device == 0 {
                return Err(PlatformError::DisplayKvm(format!(
                    "CoreAudio default output query failed ({st})"
                )));
            }
            let mut scalar = (f32::from(pct) / 100.0).clamp(0.0, 1.0);
            let f32_size = u32::try_from(size_of::<f32>()).unwrap_or(4);
            let mut applied = false;
            for elem in [kAudioObjectPropertyElementMain, 1, 2] {
                let addr = AudioObjectPropertyAddress {
                    mSelector: kAudioDevicePropertyVolumeScalar,
                    mScope: kAudioObjectPropertyScopeOutput,
                    mElement: elem,
                };
                // SAFETY: checks whether `device` exposes output volume scalar on `elem`.
                if unsafe { AudioObjectHasProperty(device, NonNull::from(&addr)) } {
                    let data_ptr: NonNull<c_void> = NonNull::from(&mut scalar).cast();
                    // SAFETY: `scalar` is an initialized `f32` of size `f32_size`.
                    if unsafe {
                        AudioObjectSetPropertyData(
                            device,
                            NonNull::from(&addr),
                            0,
                            null(),
                            f32_size,
                            data_ptr,
                        )
                    } == 0
                    {
                        applied = true;
                    }
                }
            }
            if applied {
                Ok(())
            } else {
                Err(PlatformError::DisplayKvm(
                    "CoreAudio device rejected volume update".into(),
                ))
            }
        }
    }
}
