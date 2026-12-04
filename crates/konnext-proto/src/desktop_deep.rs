use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::Capability;
use crate::drive::valid_path;
use crate::error::ProtoError;
use crate::message::{FileEntryMeta, MAX_CLIPBOARD_IMAGE_BYTES, ScreenEdge};
use crate::offnet::TransportKind;
use crate::screen::{MAX_NAME_BYTES, MAX_TITLE_BYTES, check, unit};

pub const MAX_EDGE_DRAG_FILES: usize = 64;
pub const MAX_CLIPBOARD_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_NOTIFICATION_ACTION_BYTES: usize = 64;
pub const MAX_NOTIFICATION_TEXT_BYTES: usize = 4_096;
pub const MAX_DIAGNOSTIC_LINES: usize = 64;
pub const MAX_DIAGNOSTIC_ENGINES: usize = 16;
pub const MAX_DIAGNOSTIC_TEXT_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverviewQuickAction {
    Ring,
    LockScreen,
    Sleep,
    SetDoNotDisturb(bool),
    SetMasterVolume(u8),
}

impl OverviewQuickAction {
    #[must_use]
    pub const fn required_capability(self) -> Capability {
        match self {
            Self::Ring | Self::SetMasterVolume(_) => Capability::Audio,
            Self::LockScreen | Self::Sleep | Self::SetDoNotDisturb(_) => Capability::Power,
        }
    }

    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::SetMasterVolume(pct) => check(*pct <= 100, "master volume exceeds 100"),
            Self::Ring | Self::LockScreen | Self::Sleep | Self::SetDoNotDisturb(_) => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerBatteryStatus {
    pub present: bool,
    pub percent: u8,
    pub charging: bool,
}

impl PeerBatteryStatus {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let ok = if self.present {
            self.percent <= 100
        } else {
            self.percent == 0 && !self.charging
        };
        check(ok, "peer battery status out of range")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PortalReturnMode {
    GoingThere,
    ComingBack,
    #[default]
    Both,
}

impl PortalReturnMode {
    #[must_use]
    pub const fn applies_going_there(self) -> bool {
        matches!(self, Self::GoingThere | Self::Both)
    }

    #[must_use]
    pub const fn applies_coming_back(self) -> bool {
        matches!(self, Self::ComingBack | Self::Both)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackpadGesture {
    SwipeLeft,
    SwipeRight,
    SwipeUp,
    SwipeDown,
    PinchZoom { scale_delta_milli: i16 },
    ShowDesktop,
}

impl TrackpadGesture {
    pub fn validate(&self) -> Result<(), ProtoError> {
        match *self {
            Self::PinchZoom { scale_delta_milli } => check(
                scale_delta_milli != 0 && (-10_000..=10_000).contains(&scale_delta_milli),
                "pinch zoom scale delta out of range",
            ),
            Self::SwipeLeft
            | Self::SwipeRight
            | Self::SwipeUp
            | Self::SwipeDown
            | Self::ShowDesktop => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKeyAction {
    BrightnessUp,
    BrightnessDown,
    Mute,
    VolumeUp,
    VolumeDown,
    PlayPause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeDragModifier {
    RightCtrl,
    RightCmd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeDragPayload {
    Files {
        transfer_id: Uuid,
        files: Vec<FileEntryMeta>,
    },
    Window {
        window_id: u64,
        target_monitor_id: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeDragTransfer {
    pub edge: ScreenEdge,
    pub offset_norm: f32,
    pub modifier: EdgeDragModifier,
    pub payload: EdgeDragPayload,
}

impl EdgeDragTransfer {
    #[must_use]
    pub const fn required_capability(&self) -> Capability {
        match self.payload {
            EdgeDragPayload::Files { .. } => Capability::Files,
            EdgeDragPayload::Window { .. } => Capability::Screen,
        }
    }

    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            unit(self.offset_norm),
            "edge drag offset must be finite in 0..=1",
        )?;
        match &self.payload {
            EdgeDragPayload::Files { files, .. } => check(
                !files.is_empty()
                    && files.len() <= MAX_EDGE_DRAG_FILES
                    && files.iter().all(|f| valid_path(&f.relative_path)),
                "edge drag file list empty, oversized, or unsafe path",
            ),
            EdgeDragPayload::Window { .. } => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardPngChunk {
    pub seq: u64,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub total_len: u32,
    pub image_blake3: [u8; 32],
    pub data: Vec<u8>,
}

impl ClipboardPngChunk {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let total_len = usize::try_from(self.total_len)
            .map_err(|_| ProtoError::Invalid("clipboard total_len invalid".into()))?;
        check(
            total_len > 0
                && total_len <= MAX_CLIPBOARD_IMAGE_BYTES
                && !self.data.is_empty()
                && self.data.len() <= MAX_CLIPBOARD_CHUNK_BYTES
                && self.data.len() <= total_len
                && self.total_chunks > 0
                && self.chunk_index < self.total_chunks
                && self.total_chunks <= self.total_len,
            "clipboard PNG chunk out of bounds",
        )
    }
}

/// Split a `<= 16 MiB` PNG payload into validated control-frame-safe chunks matching `ClipImageMeta`.
pub fn chunk_clipboard_png(
    seq: u64,
    png_bytes: &[u8],
) -> Result<Vec<ClipboardPngChunk>, ProtoError> {
    if png_bytes.is_empty() || png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(ProtoError::Invalid(
            "clipboard PNG payload empty or exceeds 16 MiB".into(),
        ));
    }
    let total_len = u32::try_from(png_bytes.len())
        .map_err(|_| ProtoError::Invalid("clipboard PNG length overflow".into()))?;
    let image_blake3 = *blake3::hash(png_bytes).as_bytes();
    let total_chunks = u32::try_from(png_bytes.len().div_ceil(MAX_CLIPBOARD_CHUNK_BYTES))
        .map_err(|_| ProtoError::Invalid("clipboard PNG chunk count overflow".into()))?;

    let mut out = Vec::with_capacity(total_chunks as usize);
    for (idx, slice) in png_bytes.chunks(MAX_CLIPBOARD_CHUNK_BYTES).enumerate() {
        let chunk_index = u32::try_from(idx)
            .map_err(|_| ProtoError::Invalid("clipboard chunk index overflow".into()))?;
        let chunk = ClipboardPngChunk {
            seq,
            chunk_index,
            total_chunks,
            total_len,
            image_blake3,
            data: slice.to_vec(),
        };
        chunk.validate()?;
        out.push(chunk);
    }
    Ok(out)
}

/// Reassemble out-of-order `ClipboardPngChunk`s and verify exact length + constant-time BLAKE3 digest.
pub fn reassemble_clipboard_png(
    chunks: &[ClipboardPngChunk],
    expected_len: u32,
    expected_hash: [u8; 32],
) -> Result<Vec<u8>, ProtoError> {
    let Some(first) = chunks.first() else {
        return Err(ProtoError::Invalid("no clipboard PNG chunks".into()));
    };
    first.validate()?;
    check(
        first.total_len == expected_len
            && bool::from(first.image_blake3.ct_eq(&expected_hash))
            && chunks.len() == first.total_chunks as usize,
        "clipboard PNG chunk header mismatch or incomplete set",
    )?;

    let mut slots: Vec<Option<&[u8]>> = vec![None; first.total_chunks as usize];
    for c in chunks {
        c.validate()?;
        check(
            c.seq == first.seq
                && c.total_chunks == first.total_chunks
                && c.total_len == expected_len
                && bool::from(c.image_blake3.ct_eq(&expected_hash)),
            "inconsistent clipboard PNG chunk metadata",
        )?;
        let slot = &mut slots[c.chunk_index as usize];
        check(slot.is_none(), "duplicate clipboard PNG chunk index")?;
        *slot = Some(&c.data);
    }

    let mut assembled = Vec::with_capacity(expected_len as usize);
    for slice in slots {
        let bytes =
            slice.ok_or_else(|| ProtoError::Invalid("missing clipboard PNG chunk".into()))?;
        assembled.extend_from_slice(bytes);
    }
    check(
        assembled.len() == expected_len as usize,
        "reassembled clipboard PNG length mismatch",
    )?;
    let actual_hash = *blake3::hash(&assembled).as_bytes();
    check(
        bool::from(actual_hash.ct_eq(&expected_hash)),
        "reassembled clipboard PNG BLAKE3 mismatch",
    )?;
    Ok(assembled)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationActionInvoke {
    pub notification_id: Uuid,
    pub action_id: String,
}

impl NotificationActionInvoke {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.action_id.is_empty() && self.action_id.len() <= MAX_NOTIFICATION_ACTION_BYTES,
            "notification action id out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationInlineReply {
    pub notification_id: Uuid,
    pub action_id: String,
    pub reply_text: String,
}

impl NotificationInlineReply {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.action_id.is_empty()
                && self.action_id.len() <= MAX_NOTIFICATION_ACTION_BYTES
                && !self.reply_text.is_empty()
                && self.reply_text.len() <= MAX_NOTIFICATION_TEXT_BYTES
                && !self.reply_text.contains('\0'),
            "notification inline reply invalid or out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationProgressUpdate {
    pub notification_id: Uuid,
    pub title: String,
    pub progress_percent: Option<u8>,
    pub completed: bool,
}

impl NotificationProgressUpdate {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.title.is_empty()
                && self.title.len() <= MAX_TITLE_BYTES
                && self.progress_percent.is_none_or(|p| p <= 100),
            "notification progress update out of bounds",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerDiagnosticLine {
    pub timestamp_ms: u64,
    pub severity: DiagnosticSeverity,
    pub subsystem: String,
    pub message: String,
}

impl PeerDiagnosticLine {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.subsystem.is_empty()
                && self.subsystem.len() <= MAX_NAME_BYTES
                && !self.message.is_empty()
                && self.message.len() <= MAX_DIAGNOSTIC_TEXT_BYTES,
            "peer diagnostic line out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugTelemetrySnapshot {
    pub transport: TransportKind,
    pub engines_in_use: Vec<String>,
    pub rtt_ms: u32,
    pub dropped_datagrams: u64,
    pub lines: Vec<PeerDiagnosticLine>,
}

impl DebugTelemetrySnapshot {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.engines_in_use.len() <= MAX_DIAGNOSTIC_ENGINES
                && self
                    .engines_in_use
                    .iter()
                    .all(|e| !e.is_empty() && e.len() <= MAX_NAME_BYTES)
                && self.lines.len() <= MAX_DIAGNOSTIC_LINES,
            "debug telemetry snapshot exceeds bounds",
        )?;
        self.lines.iter().try_for_each(PeerDiagnosticLine::validate)
    }
}
