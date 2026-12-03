//! Per-application volume mixer.
//!
//! Linux drives `pactl` (`PulseAudio` / `PipeWire`-pulse) with an argv vector -
//! peer-supplied ids are only ever matched against the live sink-input list
//! and then passed as numeric indices, never to a shell.

use std::collections::BTreeMap;

#[cfg(not(any(windows, target_os = "macos")))]
use konnext_proto::media::MixerUpdateCommand;
use konnext_proto::media::{MAX_MIXER_APPS, MixerAppEntry};
use konnext_proto::screen::MAX_NAME_BYTES;
use serde::Deserialize;

use super::AudioError;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// One `PulseAudio` sink input (one playing stream of an application).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkInput {
    pub index: u64,
    pub entry: MixerAppEntry,
}

#[derive(Deserialize)]
struct RawChannel {
    value_percent: String,
}

#[derive(Deserialize)]
struct RawSinkInput {
    index: u64,
    #[serde(default)]
    mute: bool,
    #[serde(default)]
    volume: BTreeMap<String, RawChannel>,
    #[serde(default)]
    properties: BTreeMap<String, serde_json::Value>,
}

fn truncate(s: &str) -> String {
    let mut end = s.len().min(MAX_NAME_BYTES);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn prop<'a>(raw: &'a RawSinkInput, key: &str) -> Option<&'a str> {
    raw.properties
        .get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
}

fn parse_percent(s: &str) -> u16 {
    s.trim()
        .trim_end_matches('%')
        .parse::<u16>()
        .map_or(0, |v| v.min(150))
}

/// Parse the output of `pactl --format=json list sink-inputs`.
///
/// `app_id` is `application.process.binary`, falling back to the sink-input
/// index; the volume is the first channel's `value_percent` (clamped to 150).
pub fn parse_sink_inputs(json: &str) -> Result<Vec<SinkInput>, AudioError> {
    let raw: Vec<RawSinkInput> = serde_json::from_str(json)?;
    Ok(raw
        .iter()
        .map(|r| {
            let app_id =
                prop(r, "application.process.binary").map_or_else(|| r.index.to_string(), truncate);
            let name = prop(r, "application.name")
                .or_else(|| prop(r, "media.name"))
                .map_or_else(|| app_id.clone(), truncate);
            let volume_percent = r
                .volume
                .values()
                .next()
                .map_or(0, |c| parse_percent(&c.value_percent));
            SinkInput {
                index: r.index,
                entry: MixerAppEntry {
                    app_id,
                    name,
                    volume_percent,
                    muted: r.mute,
                },
            }
        })
        .collect())
}

/// One entry per `app_id`: first stream's volume, muted only if all are.
#[must_use]
pub fn merge_entries(inputs: &[SinkInput]) -> Vec<MixerAppEntry> {
    let mut out: Vec<MixerAppEntry> = Vec::new();
    for input in inputs {
        match out.iter_mut().find(|e| e.app_id == input.entry.app_id) {
            Some(e) => e.muted &= input.entry.muted,
            None => out.push(input.entry.clone()),
        }
    }
    out.truncate(MAX_MIXER_APPS);
    out
}

/// Sink-input indices of the streams belonging to `app_id` in the live list.
pub fn resolve_targets(inputs: &[SinkInput], app_id: &str) -> Result<Vec<u64>, AudioError> {
    let found: Vec<u64> = inputs
        .iter()
        .filter(|i| i.entry.app_id == app_id)
        .map(|i| i.index)
        .collect();
    if found.is_empty() {
        Err(AudioError::InvalidAppId)
    } else {
        Ok(found)
    }
}

#[cfg(target_os = "linux")]
fn pactl(args: &[&str]) -> Result<Vec<u8>, AudioError> {
    let out = std::process::Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                AudioError::Unsupported("per-app mixer needs pactl (PulseAudio or PipeWire-pulse)")
            }
            _ => AudioError::Io(e),
        })?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(AudioError::Mixer(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn live_sink_inputs() -> Result<Vec<SinkInput>, AudioError> {
    let json = pactl(&["--format=json", "list", "sink-inputs"])?;
    parse_sink_inputs(&String::from_utf8_lossy(&json))
}

/// Applications currently playing audio.
#[cfg(target_os = "linux")]
pub fn list_apps() -> Result<Vec<MixerAppEntry>, AudioError> {
    Ok(merge_entries(&live_sink_inputs()?))
}

/// Set volume and mute of every stream of `cmd.app_id`.
#[cfg(target_os = "linux")]
pub fn apply_update(cmd: &MixerUpdateCommand) -> Result<(), AudioError> {
    cmd.validate()?;
    for index in resolve_targets(&live_sink_inputs()?, &cmd.app_id)? {
        let index = index.to_string();
        let volume = format!("{}%", cmd.volume_percent);
        pactl(&["set-sink-input-volume", &index, &volume])?;
        pactl(&[
            "set-sink-input-mute",
            &index,
            if cmd.muted { "1" } else { "0" },
        ])?;
    }
    Ok(())
}

#[cfg(windows)]
pub use windows::{apply_update, list_apps};

#[cfg(target_os = "macos")]
pub use macos::{apply_update, list_apps};

/// Mixer control is not implemented for this OS.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn list_apps() -> Result<Vec<MixerAppEntry>, AudioError> {
    Err(AudioError::Unsupported("per-app mixer"))
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn apply_update(_cmd: &MixerUpdateCommand) -> Result<(), AudioError> {
    Err(AudioError::Unsupported("per-app mixer"))
}
