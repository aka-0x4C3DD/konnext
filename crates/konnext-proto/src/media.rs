use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ProtoError;
use crate::screen::{
    FrameFormat, MAX_DISPLAY_DIMENSION, MAX_FRAME_PAYLOAD_BYTES, MAX_NAME_BYTES, MAX_TITLE_BYTES,
    ScreenSource, ScreenStreamStart, check,
};

/// PCM payload per packet; ~340 ms of 48 kHz stereo S16 at the cap.
pub const MAX_AUDIO_PACKET_BYTES: usize = 64 * 1024;
pub const MAX_MIXER_APPS: usize = 64;
pub const MAX_CAMERA_DEVICES: usize = 16;
pub const MAX_VIDEO_WIDTH: u32 = 7_680;
pub const MAX_VIDEO_HEIGHT: u32 = 4_320;
pub const MAX_VIDEO_CODECS_PER_OFFER: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum VideoCodec {
    #[default]
    RawRgba8,
    H264,
    Hevc,
}

impl VideoCodec {
    #[must_use]
    pub const fn is_compressed(self) -> bool {
        matches!(self, Self::H264 | Self::Hevc)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum StreamPlaybackMode {
    Fastest,
    #[default]
    Smooth,
    Steady,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoStreamConfig {
    pub stream_id: Uuid,
    pub source: ScreenSource,
    pub preferred_codecs: Vec<VideoCodec>,
    pub playback_mode: StreamPlaybackMode,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u8,
}

impl VideoStreamConfig {
    #[must_use]
    pub fn from_screen_start(
        start: &ScreenStreamStart,
        preferred_codecs: Vec<VideoCodec>,
        playback_mode: StreamPlaybackMode,
    ) -> Self {
        Self {
            stream_id: start.stream_id,
            source: start.source,
            preferred_codecs,
            playback_mode,
            max_width: start.max_width.min(MAX_VIDEO_WIDTH),
            max_height: start.max_height.min(MAX_VIDEO_HEIGHT),
            max_fps: start.max_fps,
        }
    }

    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.preferred_codecs.is_empty()
                && self.preferred_codecs.len() <= MAX_VIDEO_CODECS_PER_OFFER
                && (1..=MAX_VIDEO_WIDTH).contains(&self.max_width)
                && (1..=MAX_VIDEO_HEIGHT).contains(&self.max_height)
                && (1..=240).contains(&self.max_fps),
            "video stream config out of 8K/codec/fps bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFrameMeta {
    pub stream_id: Uuid,
    pub seq: u64,
    pub codec: VideoCodec,
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: u64,
    pub payload_len: u32,
    pub blake3_hash: [u8; 32],
}

impl VideoFrameMeta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (1..=MAX_VIDEO_WIDTH).contains(&self.width)
                && (1..=MAX_VIDEO_HEIGHT).contains(&self.height)
                && (1..=MAX_FRAME_PAYLOAD_BYTES).contains(&self.payload_len),
            "video frame dimensions or payload length out of bounds",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoKeyframeRequest {
    pub stream_id: Uuid,
    pub reason_seq: u64,
}

/// Select the highest-priority codec offered by the requester that the sender supports.
#[must_use]
pub fn negotiate_video_codec(offered: &[VideoCodec], supported: &[VideoCodec]) -> VideoCodec {
    offered
        .iter()
        .copied()
        .find(|codec| supported.contains(codec))
        .unwrap_or(VideoCodec::RawRgba8)
}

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
