use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::CapabilitySet;
use crate::error::ProtoError;
use crate::identity::CertFingerprint;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KvmDatagram {
    PointerRunningTotal {
        session_epoch: u32,
        seq: u64,
        total_dx: i64,
        total_dy: i64,
    },
}

pub fn encode_envelope(env: &Envelope) -> Result<Vec<u8>, ProtoError> {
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
    Ok(postcard::from_bytes(bytes)?)
}

pub fn encode_datagram(dgram: &KvmDatagram) -> Result<Vec<u8>, ProtoError> {
    Ok(postcard::to_allocvec(dgram)?)
}

pub fn decode_datagram(bytes: &[u8]) -> Result<KvmDatagram, ProtoError> {
    Ok(postcard::from_bytes(bytes)?)
}
