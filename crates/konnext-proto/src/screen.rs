use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ProtoError;
pub use crate::media::{
    MAX_VIDEO_HEIGHT, MAX_VIDEO_WIDTH, StreamPlaybackMode, VideoCodec, VideoFrameMeta,
    VideoKeyframeRequest, VideoStreamConfig, negotiate_video_codec,
};
pub use crate::message::StylusSample;

pub const MAX_VIRTUAL_DISPLAYS: usize = 10;
pub const MAX_APP_WINDOWS: usize = 256;
/// Encoded screen/camera frame payload carried on its own stream after the meta header.
pub const MAX_FRAME_PAYLOAD_BYTES: u32 = 8 * 1024 * 1024;
pub const MAX_DISPLAY_DIMENSION: u32 = 16_384;
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_TITLE_BYTES: usize = 256;

pub(crate) fn check(ok: bool, what: &str) -> Result<(), ProtoError> {
    if ok {
        Ok(())
    } else {
        Err(ProtoError::Invalid(what.to_string()))
    }
}

pub(crate) fn unit(v: f32) -> bool {
    v.is_finite() && (0.0..=1.0).contains(&v)
}

pub(crate) fn signed_unit(v: f32) -> bool {
    v.is_finite() && (-1.0..=1.0).contains(&v)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameFormat {
    Rgba8,
    Bgra8,
    Jpeg,
    Png,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenSource {
    Monitor { monitor_id: u32 },
    Window { window_id: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenStreamStart {
    pub stream_id: Uuid,
    pub source: ScreenSource,
    pub format: FrameFormat,
    pub max_fps: u8,
    pub max_width: u32,
    pub max_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenStreamStop {
    pub stream_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenFrameMeta {
    pub stream_id: Uuid,
    pub seq: u64,
    pub source: ScreenSource,
    pub format: FrameFormat,
    pub width: u32,
    pub height: u32,
    pub payload_len: u32,
    pub blake3_hash: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum AnnotationAction {
    Laser {
        x_norm: f32,
        y_norm: f32,
        active: bool,
    },
    StrokeStart {
        stroke_id: u32,
        x_norm: f32,
        y_norm: f32,
        color_rgba: u32,
        width_px: u8,
    },
    StrokePoint {
        stroke_id: u32,
        x_norm: f32,
        y_norm: f32,
    },
    StrokeEnd {
        stroke_id: u32,
    },
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LaserAnnotationEvent {
    pub stream_id: Uuid,
    pub action: AnnotationAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDisplayConfig {
    pub id: u8,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub scale_percent: u16,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowInfo {
    pub window_id: u64,
    pub app_name: String,
    pub title: String,
    pub monitor_id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowList {
    pub windows: Vec<AppWindowInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveWindowCommand {
    pub window_id: u64,
    pub target_monitor_id: u32,
    pub x: i32,
    pub y: i32,
    pub stream_to_peer: bool,
}

impl ScreenStreamStart {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (1..=MAX_DISPLAY_DIMENSION).contains(&self.max_width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.max_height)
                && (1..=240).contains(&self.max_fps),
            "screen stream dimensions or fps out of range",
        )
    }
}

impl ScreenFrameMeta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (1..=MAX_DISPLAY_DIMENSION).contains(&self.width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.height)
                && (1..=MAX_FRAME_PAYLOAD_BYTES).contains(&self.payload_len),
            "screen frame dimensions or payload length out of range",
        )
    }
}

impl LaserAnnotationEvent {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let ok = match self.action {
            AnnotationAction::Laser { x_norm, y_norm, .. }
            | AnnotationAction::StrokeStart { x_norm, y_norm, .. }
            | AnnotationAction::StrokePoint { x_norm, y_norm, .. } => unit(x_norm) && unit(y_norm),
            AnnotationAction::StrokeEnd { .. } | AnnotationAction::Clear => true,
        };
        check(ok, "annotation coordinates must be normalized to 0..=1")
    }
}

impl VirtualDisplayConfig {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            usize::from(self.id) < MAX_VIRTUAL_DISPLAYS
                && !self.name.is_empty()
                && self.name.len() <= MAX_NAME_BYTES
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.height)
                && (1..=480).contains(&self.refresh_hz)
                && (50..=400).contains(&self.scale_percent),
            "virtual display config out of range",
        )
    }
}

impl AppWindowList {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.windows.len() <= MAX_APP_WINDOWS
                && self.windows.iter().all(|w| {
                    w.app_name.len() <= MAX_NAME_BYTES && w.title.len() <= MAX_TITLE_BYTES
                }),
            "app window list exceeds bounds",
        )
    }
}
