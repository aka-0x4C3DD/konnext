//! Windows per-application audio session mixer via WASAPI
//! (`IAudioSessionManager2` + `ISimpleAudioVolume`).

use konnext_proto::media::{MAX_MIXER_APPS, MixerAppEntry, MixerUpdateCommand};
use windows::Win32::Foundation::{CloseHandle, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    AudioSessionStateExpired, IAudioSessionControl, IAudioSessionControl2, IAudioSessionEnumerator,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR};

use super::super::AudioError;
use super::truncate;

fn win_err(e: impl std::fmt::Display) -> AudioError {
    AudioError::Mixer(e.to_string())
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, AudioError> {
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
            Err(AudioError::Mixer(hr.message()))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn session_enumerator() -> Result<IAudioSessionEnumerator, AudioError> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(win_err)?;
    let device: IMMDevice =
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(win_err)?;
    let mgr: IAudioSessionManager2 =
        unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(win_err)?;
    unsafe { mgr.GetSessionEnumerator() }.map_err(win_err)
}

fn take_pwstr(pw: Option<PWSTR>) -> Option<String> {
    let pw = pw?;
    if pw.is_null() {
        return None;
    }
    let text = unsafe { pw.to_string() }.ok();
    unsafe {
        CoTaskMemFree(Some(pw.as_ptr().cast()));
    }
    text.filter(|s| !s.trim().is_empty())
}

fn process_exe_name(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0_u16; 512];
    let mut len = u32::try_from(buf.len()).unwrap_or(512);
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR::from_raw(buf.as_mut_ptr()),
            &raw mut len,
        )
    }
    .is_ok();
    let _ = unsafe { CloseHandle(handle) };
    if !ok || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..usize::try_from(len).unwrap_or(0)]);
    let base = full.rsplit(['\\', '/']).next()?.trim();
    (!base.is_empty()).then(|| base.to_owned())
}

fn session_identity(ctrl: &IAudioSessionControl) -> Option<(String, String)> {
    if unsafe { ctrl.GetState() }.ok()? == AudioSessionStateExpired {
        return None;
    }
    let ctrl2: IAudioSessionControl2 = ctrl.cast().ok()?;
    let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
    let display = take_pwstr(unsafe { ctrl.GetDisplayName() }.ok());
    if pid == 0 {
        let name = display.unwrap_or_else(|| "System Sounds".to_owned());
        return Some(("system".to_owned(), truncate(&name)));
    }
    let exe = process_exe_name(pid);
    let app_id = truncate(&exe.clone().unwrap_or_else(|| pid.to_string()));
    let name = truncate(&display.or(exe).unwrap_or_else(|| format!("PID {pid}")));
    Some((app_id, name))
}

/// Applications currently holding WASAPI audio sessions on the default output.
pub fn list_apps() -> Result<Vec<MixerAppEntry>, AudioError> {
    let _com = ComGuard::init()?;
    let sessions = session_enumerator()?;
    let count = unsafe { sessions.GetCount() }.map_err(win_err)?;
    let mut out: Vec<MixerAppEntry> = Vec::new();
    for idx in 0..count {
        let Ok(ctrl) = (unsafe { sessions.GetSession(idx) }) else {
            continue;
        };
        let Some((app_id, name)) = session_identity(&ctrl) else {
            continue;
        };
        let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() else {
            continue;
        };
        let Ok(level) = (unsafe { vol.GetMasterVolume() }) else {
            continue;
        };
        let muted = unsafe { vol.GetMute() }.is_ok_and(windows::core::BOOL::as_bool);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let volume_percent = ((level.clamp(0.0, 1.5) * 100.0).round() as u16).min(150);
        if let Some(existing) = out.iter_mut().find(|e| e.app_id == app_id) {
            existing.muted &= muted;
        } else if out.len() < MAX_MIXER_APPS {
            out.push(MixerAppEntry {
                app_id,
                name,
                volume_percent,
                muted,
            });
        }
    }
    Ok(out)
}

/// Apply volume/mute to every active WASAPI session matching `cmd.app_id`.
pub fn apply_update(cmd: &MixerUpdateCommand) -> Result<(), AudioError> {
    cmd.validate()?;
    let _com = ComGuard::init()?;
    let sessions = session_enumerator()?;
    let count = unsafe { sessions.GetCount() }.map_err(win_err)?;
    let level = (f32::from(cmd.volume_percent) / 100.0).clamp(0.0, 1.0);
    let mut matched = false;
    for idx in 0..count {
        let Ok(ctrl) = (unsafe { sessions.GetSession(idx) }) else {
            continue;
        };
        if session_identity(&ctrl).is_none_or(|(id, _)| id != cmd.app_id) {
            continue;
        }
        let vol: ISimpleAudioVolume = ctrl.cast().map_err(win_err)?;
        unsafe { vol.SetMasterVolume(level, std::ptr::null()) }.map_err(win_err)?;
        unsafe { vol.SetMute(cmd.muted, std::ptr::null()) }.map_err(win_err)?;
        matched = true;
    }
    if matched {
        Ok(())
    } else {
        Err(AudioError::InvalidAppId)
    }
}
