use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::drive::{
    DriveConflictNotice, DriveFolderMeta, DriveRequestFile, DriveSyncManifest, MAX_SHARED_FOLDERS,
    MountOffer,
};
use crate::error::ProtoError;
use crate::identity::CertFingerprint;
use crate::media::{
    AudioPcmPacket, AudioStreamConfig, CameraDeviceInfo, CameraFrameMeta, CameraStreamControl,
    MAX_CAMERA_DEVICES, MAX_MIXER_APPS, MixerAppEntry, MixerUpdateCommand, MprisControlCommand,
    MprisNowPlaying,
};
use crate::screen::{
    AppWindowList, LaserAnnotationEvent, MoveWindowCommand, ScreenFrameMeta, ScreenStreamStart,
    ScreenStreamStop, VirtualDisplayConfig, check,
};
use crate::terminal::{PtyClosed, PtyInput, PtyOpenDecision, PtyOpenRequest, PtyOutput, PtyResize};
use crate::{Capability, CapabilitySet};

pub const MAX_CONTROL_FRAME_BYTES: usize = 256 * 1024;
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_AUTO_ACCEPT_CAP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_DROP_TEXT_BYTES: usize = 32 * 1024;
pub const MAX_DROP_FILE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerOs {
    Linux,
    Windows,
    MacOs,
    Android,
    AndroidTv,
    Ios,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScreenEdge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntryMeta {
    pub relative_path: String,
    pub size: u64,
    pub blake3_hash: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum KvmReliableEvent {
    EdgeCross {
        edge: ScreenEdge,
        offset_norm: f32,
    },
    EdgeReturn {
        edge: ScreenEdge,
        offset_norm: f32,
    },
    Key {
        scancode: u32,
        pressed: bool,
        modifiers: u8,
    },
    Button {
        button: MouseButton,
        pressed: bool,
    },
    Wheel {
        dx: f32,
        dy: f32,
    },
    JumpHere,
    ReleaseAllModifiers,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Envelope {
    Hello {
        protocol_version: u16,
        device_id: String,
        device_name: String,
        os: PeerOs,
    },
    Welcome {
        protocol_version: u16,
        device_id: String,
        device_name: String,
        os: PeerOs,
        granted_to_peer: CapabilitySet,
    },
    PairInit {
        device_id: String,
        device_name: String,
        os: PeerOs,
        spake_msg: Vec<u8>,
    },
    PairReply {
        device_id: String,
        device_name: String,
        os: PeerOs,
        spake_msg: Vec<u8>,
        confirm_mac: [u8; 32],
    },
    PairFinalize {
        confirm_mac: [u8; 32],
        requested_caps: CapabilitySet,
    },
    PairOutcome {
        accepted: bool,
        granted_to_peer: CapabilitySet,
        peer_fingerprint: CertFingerprint,
        reason: Option<String>,
    },
    Idle {
        on: bool,
    },
    Ping {
        seq: u64,
    },
    Pong {
        seq: u64,
    },
    CapabilityUpdate {
        granted_to_peer: CapabilitySet,
    },
    Kvm(KvmReliableEvent),
    ClipText {
        seq: u64,
        blake3_hash: [u8; 32],
        text: String,
    },
    ClipImageMeta {
        seq: u64,
        width: u32,
        height: u32,
        png_len: u32,
        blake3_hash: [u8; 32],
    },
    FileOffer {
        transfer_id: Uuid,
        files: Vec<FileEntryMeta>,
        shelf_only: bool,
    },
    FileDecision {
        transfer_id: Uuid,
        accepted: bool,
    },
    FileRangeHeader {
        transfer_id: Uuid,
        file_index: u32,
        offset: u64,
        len: u64,
    },
    FileComplete {
        transfer_id: Uuid,
        file_index: u32,
        blake3_hash: [u8; 32],
    },
    Notification {
        id: Uuid,
        app_name: String,
        title: String,
        body: String,
        timestamp_ms: u64,
    },
    DropEntry {
        id: Uuid,
        from_name: String,
        text: String,
        timestamp_ms: u64,
    },
    DropDelete {
        id: Uuid,
    },
    // Screen / apps / virtual displays (`Capability::Screen`)
    ScreenStreamStart(ScreenStreamStart),
    ScreenStreamStop(ScreenStreamStop),
    ScreenFrame(ScreenFrameMeta),
    ScreenAnnotation(LaserAnnotationEvent),
    VirtualDisplay(VirtualDisplayConfig),
    AppWindowListRequest,
    AppWindows(AppWindowList),
    MoveWindow(MoveWindowCommand),
    // Konnext Drive / mounts (`Capability::Files`)
    DriveFolders(Vec<DriveFolderMeta>),
    DriveManifest(DriveSyncManifest),
    DriveRequest(DriveRequestFile),
    DriveConflict(DriveConflictNotice),
    MountOffer(MountOffer),
    MountRevoke {
        offer_id: Uuid,
    },
    // Audio (`Capability::Audio`)
    AudioConfig(AudioStreamConfig),
    AudioPcm(AudioPcmPacket),
    MixerState(Vec<MixerAppEntry>),
    MixerUpdate(MixerUpdateCommand),
    NowPlaying(MprisNowPlaying),
    MprisControl(MprisControlCommand),
    // Camera (`Capability::Camera`)
    CameraDevices(Vec<CameraDeviceInfo>),
    CameraControl(CameraStreamControl),
    CameraFrame(CameraFrameMeta),
    // Terminal (`Capability::Terminal`)
    PtyOpen(PtyOpenRequest),
    PtyDecision(PtyOpenDecision),
    PtyOutput(PtyOutput),
    PtyInput(PtyInput),
    PtyResize(PtyResize),
    PtyClosed(PtyClosed),
}

impl Envelope {
    /// Capability class of this message, `None` for handshake/control/notification traffic.
    /// The match is exhaustive on purpose: a new variant must pick its capability.
    #[must_use]
    pub const fn required_capability(&self) -> Option<Capability> {
        match self {
            Self::Hello { .. }
            | Self::Welcome { .. }
            | Self::PairInit { .. }
            | Self::PairReply { .. }
            | Self::PairFinalize { .. }
            | Self::PairOutcome { .. }
            | Self::Idle { .. }
            | Self::Ping { .. }
            | Self::Pong { .. }
            | Self::CapabilityUpdate { .. }
            | Self::Notification { .. }
            | Self::DropEntry { .. }
            | Self::DropDelete { .. } => None,
            Self::Kvm(_) => Some(Capability::Kvm),
            Self::ClipText { .. } | Self::ClipImageMeta { .. } => Some(Capability::Clipboard),
            Self::FileOffer { .. }
            | Self::FileDecision { .. }
            | Self::FileRangeHeader { .. }
            | Self::FileComplete { .. }
            | Self::DriveFolders(_)
            | Self::DriveManifest(_)
            | Self::DriveRequest(_)
            | Self::DriveConflict(_)
            | Self::MountOffer(_)
            | Self::MountRevoke { .. } => Some(Capability::Files),
            Self::ScreenStreamStart(_)
            | Self::ScreenStreamStop(_)
            | Self::ScreenFrame(_)
            | Self::ScreenAnnotation(_)
            | Self::VirtualDisplay(_)
            | Self::AppWindowListRequest
            | Self::AppWindows(_)
            | Self::MoveWindow(_) => Some(Capability::Screen),
            Self::AudioConfig(_)
            | Self::AudioPcm(_)
            | Self::MixerState(_)
            | Self::MixerUpdate(_)
            | Self::NowPlaying(_)
            | Self::MprisControl(_) => Some(Capability::Audio),
            Self::CameraDevices(_) | Self::CameraControl(_) | Self::CameraFrame(_) => {
                Some(Capability::Camera)
            }
            Self::PtyOpen(_)
            | Self::PtyDecision(_)
            | Self::PtyOutput(_)
            | Self::PtyInput(_)
            | Self::PtyResize(_)
            | Self::PtyClosed(_) => Some(Capability::Terminal),
        }
    }

    /// `true` when the sender asks *this* device to act or expose a resource, so the
    /// dispatcher must `CapabilitySet::require(required_capability())` against what this
    /// device granted that peer. `false` for data/answers flowing back to a requester
    /// (frames, window lists, `PtyOutput`, offers): the remote side already enforced its own ACL.
    #[must_use]
    pub const fn is_host_request(&self) -> bool {
        matches!(
            self,
            Self::ScreenStreamStart(_)
                | Self::ScreenStreamStop(_)
                | Self::ScreenAnnotation(_)
                | Self::VirtualDisplay(_)
                | Self::AppWindowListRequest
                | Self::MoveWindow(_)
                | Self::DriveManifest(_)
                | Self::DriveRequest(_)
                | Self::DriveConflict(_)
                | Self::MountRevoke { .. }
                | Self::AudioConfig(_)
                | Self::MixerUpdate(_)
                | Self::MprisControl(_)
                | Self::CameraControl(_)
                | Self::PtyOpen(_)
                | Self::PtyInput(_)
                | Self::PtyResize(_)
        )
    }

    /// Bounds-check Phase 2 payloads; run on both encode and decode.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::ScreenStreamStart(m) => m.validate(),
            Self::ScreenFrame(m) => m.validate(),
            Self::ScreenAnnotation(m) => m.validate(),
            Self::VirtualDisplay(m) => m.validate(),
            Self::AppWindows(m) => m.validate(),
            Self::DriveFolders(v) => {
                check(v.len() <= MAX_SHARED_FOLDERS, "too many shared folders")?;
                v.iter().try_for_each(DriveFolderMeta::validate)
            }
            Self::DriveManifest(m) => m.validate(),
            Self::DriveRequest(m) => m.validate(),
            Self::DriveConflict(m) => m.validate(),
            Self::MountOffer(m) => m.validate(),
            Self::AudioConfig(m) => m.validate(),
            Self::AudioPcm(m) => m.validate(),
            Self::MixerState(v) => {
                check(v.len() <= MAX_MIXER_APPS, "too many mixer apps")?;
                v.iter().try_for_each(MixerAppEntry::validate)
            }
            Self::MixerUpdate(m) => m.validate(),
            Self::NowPlaying(m) => m.validate(),
            Self::MprisControl(m) => m.validate(),
            Self::CameraDevices(v) => {
                check(v.len() <= MAX_CAMERA_DEVICES, "too many camera devices")?;
                v.iter().try_for_each(CameraDeviceInfo::validate)
            }
            Self::CameraControl(m) => m.validate(),
            Self::CameraFrame(m) => m.validate(),
            Self::PtyOpen(m) => m.validate(),
            Self::PtyDecision(m) => m.validate(),
            Self::PtyOutput(m) => m.validate(),
            Self::PtyInput(m) => m.validate(),
            Self::PtyResize(m) => m.validate(),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KvmDatagram {
    PointerRunningTotal {
        session_epoch: u32,
        seq: u64,
        total_dx: i64,
        total_dy: i64,
    },
    GamepadInput {
        controller_id: u8,
        seq: u64,
        buttons_mask: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u8,
        rt: u8,
    },
}

impl KvmDatagram {
    #[must_use]
    pub const fn required_capability(&self) -> Capability {
        match self {
            Self::PointerRunningTotal { .. } | Self::GamepadInput { .. } => Capability::Kvm,
        }
    }
}

pub fn encode_envelope(env: &Envelope) -> Result<Vec<u8>, ProtoError> {
    env.validate()?;
    let bytes = postcard::to_allocvec(env)?;
    if bytes.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: bytes.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    Ok(bytes)
}

pub fn decode_envelope(bytes: &[u8]) -> Result<Envelope, ProtoError> {
    if bytes.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: bytes.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let env: Envelope = postcard::from_bytes(bytes)?;
    env.validate()?;
    Ok(env)
}

pub fn encode_datagram(dgram: &KvmDatagram) -> Result<Vec<u8>, ProtoError> {
    Ok(postcard::to_allocvec(dgram)?)
}

pub fn decode_datagram(bytes: &[u8]) -> Result<KvmDatagram, ProtoError> {
    Ok(postcard::from_bytes(bytes)?)
}
