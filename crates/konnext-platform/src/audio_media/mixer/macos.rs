//! macOS `CoreAudio` mixer bridge.
//!
//! `CoreAudio` exposes the default output device's master scalar volume and mute
//! state, which is reported as a single `"default-output"` entry. Per-app
//! volume control is not provided by public `CoreAudio` HAL APIs without a
//! system audio tap, so [`apply_update`] returns [`AudioError::Unsupported`].

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr::{NonNull, null};

use konnext_proto::media::{MixerAppEntry, MixerUpdateCommand};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectHasProperty, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertyElement, AudioObjectPropertyScope, AudioObjectPropertySelector,
    kAudioDevicePropertyMute, kAudioDevicePropertyVolumeScalar,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
};

use super::super::AudioError;

fn address(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
    element: AudioObjectPropertyElement,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: element,
    }
}

fn has_property(object_id: AudioObjectID, addr: &AudioObjectPropertyAddress) -> bool {
    let ptr = NonNull::from(addr);
    unsafe { AudioObjectHasProperty(object_id, ptr) }
}

fn get_u32(object_id: AudioObjectID, addr: &AudioObjectPropertyAddress) -> Result<u32, AudioError> {
    let mut value: u32 = 0;
    let mut size = u32::try_from(size_of::<u32>()).unwrap_or(4);
    let addr_ptr = NonNull::from(addr);
    let size_ptr = NonNull::from(&mut size);
    let out_ptr: NonNull<c_void> = NonNull::from(&mut value).cast();
    let status =
        unsafe { AudioObjectGetPropertyData(object_id, addr_ptr, 0, null(), size_ptr, out_ptr) };
    if status == 0 {
        Ok(value)
    } else {
        Err(AudioError::Mixer(format!("CoreAudio OSStatus {status}")))
    }
}

fn get_f32(object_id: AudioObjectID, addr: &AudioObjectPropertyAddress) -> Result<f32, AudioError> {
    let mut value: f32 = 0.0;
    let mut size = u32::try_from(size_of::<f32>()).unwrap_or(4);
    let addr_ptr = NonNull::from(addr);
    let size_ptr = NonNull::from(&mut size);
    let out_ptr: NonNull<c_void> = NonNull::from(&mut value).cast();
    let status =
        unsafe { AudioObjectGetPropertyData(object_id, addr_ptr, 0, null(), size_ptr, out_ptr) };
    if status == 0 {
        Ok(value)
    } else {
        Err(AudioError::Mixer(format!("CoreAudio OSStatus {status}")))
    }
}

fn default_output_device() -> Result<AudioObjectID, AudioError> {
    let sys = AudioObjectID::try_from(kAudioObjectSystemObject).unwrap_or(1);
    let addr = address(
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    );
    let dev = get_u32(sys, &addr)?;
    if dev == 0 {
        Err(AudioError::NoDevice("output"))
    } else {
        Ok(dev)
    }
}

fn read_volume_percent(device: AudioObjectID) -> u16 {
    for element in [kAudioObjectPropertyElementMain, 1, 2] {
        let addr = address(
            kAudioDevicePropertyVolumeScalar,
            kAudioObjectPropertyScopeOutput,
            element,
        );
        if has_property(device, &addr)
            && let Ok(scalar) = get_f32(device, &addr)
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            return ((scalar.clamp(0.0, 1.5) * 100.0).round() as u16).min(150);
        }
    }
    100
}

fn read_muted(device: AudioObjectID) -> bool {
    let addr = address(
        kAudioDevicePropertyMute,
        kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain,
    );
    has_property(device, &addr) && get_u32(device, &addr).is_ok_and(|v| v != 0)
}

/// Returns the default `CoreAudio` output device volume as the sole mixer entry.
pub fn list_apps() -> Result<Vec<MixerAppEntry>, AudioError> {
    let device = default_output_device()?;
    Ok(vec![MixerAppEntry {
        app_id: "default-output".to_owned(),
        name: "Default Output".to_owned(),
        volume_percent: read_volume_percent(device),
        muted: read_muted(device),
    }])
}

/// Per-application volume control is unsupported on macOS `CoreAudio`.
pub fn apply_update(cmd: &MixerUpdateCommand) -> Result<(), AudioError> {
    cmd.validate()?;
    Err(AudioError::Unsupported(
        "per-app volume control is not supported on macOS CoreAudio",
    ))
}
