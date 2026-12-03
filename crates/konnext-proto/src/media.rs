use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ProtoError;
use crate::screen::{
    FrameFormat, MAX_DISPLAY_DIMENSION, MAX_FRAME_PAYLOAD_BYTES, MAX_NAME_BYTES, MAX_TITLE_BYTES,
    check,
};

/// PCM payload per packet; ~340 ms of 48 kHz stereo S16 at the cap.
pub const MAX_AUDIO_PACKET_BYTES: usize = 64 * 1024;
pub const MAX_MIXER_APPS: usize = 64;
pub const MAX_CAMERA_DEVICES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioSampleFormat {
    S16Le,
    F32Le,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioStreamConfig {
    pub stream_id: Uuid,
    pub sample_rate: u32,
    pub channels: u8,
    pub format: AudioSampleFormat,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioPcmPacket {
    pub stream_id: Uuid,
    pub seq: u64,
    pub timestamp_ms: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerAppEntry {
    pub app_id: String,
    pub name: String,
    pub volume_percent: u16,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixerUpdateCommand {
    pub app_id: String,
    pub volume_percent: u16,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MprisNowPlaying {
    pub player_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub position_ms: u64,
    pub length_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MprisAction {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    SeekTo { position_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MprisControlCommand {
    pub player_id: String,
    pub action: MprisAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraDeviceInfo {
    pub device_id: String,
    pub name: String,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraStreamControl {
    pub stream_id: Uuid,
    pub device_id: String,
    pub enabled: bool,
    pub format: FrameFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraFrameMeta {
    pub stream_id: Uuid,
    pub seq: u64,
    pub format: FrameFormat,
    pub width: u32,
    pub height: u32,
    pub payload_len: u32,
    pub blake3_hash: [u8; 32],
}

fn short(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max
}

impl AudioStreamConfig {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (8_000..=192_000).contains(&self.sample_rate) && (1..=8).contains(&self.channels),
            "audio stream config out of range",
        )
    }
}

impl AudioPcmPacket {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.data.is_empty() && self.data.len() <= MAX_AUDIO_PACKET_BYTES,
            "audio packet exceeds MAX_AUDIO_PACKET_BYTES",
        )
    }
}

impl MixerAppEntry {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            short(&self.app_id, MAX_NAME_BYTES)
                && short(&self.name, MAX_NAME_BYTES)
                && self.volume_percent <= 150,
            "mixer entry out of range",
        )
    }
}

impl MixerUpdateCommand {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            short(&self.app_id, MAX_NAME_BYTES) && self.volume_percent <= 150,
            "mixer update out of range",
        )
    }
}

impl MprisNowPlaying {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            short(&self.player_id, MAX_NAME_BYTES)
                && self.title.len() <= MAX_TITLE_BYTES
                && self.artist.len() <= MAX_TITLE_BYTES
                && self.album.len() <= MAX_TITLE_BYTES,
            "now-playing metadata exceeds bounds",
        )
    }
}

impl MprisControlCommand {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            short(&self.player_id, MAX_NAME_BYTES),
            "mpris player id out of range",
        )
    }
}

impl CameraDeviceInfo {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            short(&self.device_id, MAX_NAME_BYTES)
                && short(&self.name, MAX_NAME_BYTES)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.max_width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.max_height),
            "camera device info out of range",
        )
    }
}

impl CameraStreamControl {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            short(&self.device_id, MAX_NAME_BYTES)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.height)
                && (1..=120).contains(&self.fps),
            "camera stream control out of range",
        )
    }
}

impl CameraFrameMeta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (1..=MAX_DISPLAY_DIMENSION).contains(&self.width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.height)
                && (1..=MAX_FRAME_PAYLOAD_BYTES).contains(&self.payload_len),
            "camera frame dimensions or payload length out of range",
        )
    }
}
