use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::desktop_deep::{
    ClipboardPngChunk, DebugTelemetrySnapshot, EdgeDragTransfer, MediaKeyAction,
    NotificationActionInvoke, NotificationInlineReply, NotificationProgressUpdate,
    OverviewQuickAction, PeerBatteryStatus, PortalReturnMode, TrackpadGesture,
};
use crate::drive::{
    DriveConflictNotice, DriveFolderMeta, DriveRequestFile, DriveSyncManifest, MAX_SHARED_FOLDERS,
    MountOffer,
};
use crate::error::ProtoError;
use crate::identity::CertFingerprint;
use crate::media::{
    AudioPcmPacket, AudioStreamConfig, CameraDeviceInfo, CameraFrameMeta, CameraStreamControl,
    MAX_CAMERA_DEVICES, MAX_MIXER_APPS, MixerAppEntry, MixerUpdateCommand, MprisControlCommand,
    MprisNowPlaying, VideoFrameMeta, VideoKeyframeRequest, VideoStreamConfig,
};
use crate::mobile::{
    ApkPushOffer, CallActionCommand, CallLogEntry, CallStateEvent, LaunchPhoneAppCommand,
    MAX_CALL_LOG_ENTRIES, MAX_PHONE_APPS, MAX_SMS_MESSAGES_PER_PAGE, MAX_SMS_THREADS_PER_PAGE,
    MessagingAppReply, MobilePeerProfile, PhoneAppInfo, PhoneNetClose, PhoneNetData, PhoneNetOpen,
    PhoneNetStatus, PhoneStorageSummary, PhoneTouchEvent, PhotoBackupDeltaRequest,
    PhotoBackupManifest, PhotoGalleryPage, PhotoThumbnailChunk, SendSmsCommand, SmsMessageEntry,
    SmsThreadSummary, UsbKeyboardHidEvent, WirelessDebugPairSpec,
};
use crate::offnet::{OffNetAuthConfirm, OffNetSpakeHello};
use crate::phase4::{
    AirPlayReceiverStatus, BiometricUnlockChallenge, BiometricUnlockResponse, DeckActionInvoke,
    DeckTelemetrySnapshot, IpaProvisionStatus, IphoneUsbSessionOffer, MeshClipboardRelay,
    MeshManagerApproval, MeshNotificationRelay, MeshTopologyUpdate, ProximityLockSignal,
    ReZumeDecision, ReZumeOffer, SmbShareOffer, WakeOnLanCommand,
};
use crate::screen::{
    AppWindowList, LaserAnnotationEvent, MoveWindowCommand, ScreenFrameMeta, ScreenStreamStart,
    ScreenStreamStop, VirtualDisplayConfig, check, signed_unit, unit,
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

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StylusSample {
    pub x_norm: f32,
    pub y_norm: f32,
    pub pressure: f32,
    pub tilt_x: f32,
    pub tilt_y: f32,
    pub barrel_button: bool,
    pub eraser: bool,
    pub tip_down: bool,
}

impl StylusSample {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            unit(self.x_norm)
                && unit(self.y_norm)
                && unit(self.pressure)
                && signed_unit(self.tilt_x)
                && signed_unit(self.tilt_y),
            "stylus sample coordinates, pressure, or tilt out of finite unit bounds",
        )
    }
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
    // Phase 2.5: Video codecs, stylus, off-net auth, and desktop deep parity
    VideoStreamStart(VideoStreamConfig),
    VideoFrame(VideoFrameMeta),
    VideoKeyframeRequest(VideoKeyframeRequest),
    StylusInput(StylusSample),
    OffNetSpakeHello(OffNetSpakeHello),
    OffNetAuthConfirm(OffNetAuthConfirm),
    OverviewAction(OverviewQuickAction),
    PeerBattery(PeerBatteryStatus),
    PortalReturnPolicy(PortalReturnMode),
    TrackpadGesture(TrackpadGesture),
    MediaKey(MediaKeyAction),
    EdgeDragTransfer(EdgeDragTransfer),
    ClipboardPngChunk(ClipboardPngChunk),
    NotificationActionInvoke(NotificationActionInvoke),
    NotificationInlineReply(NotificationInlineReply),
    NotificationProgressUpdate(NotificationProgressUpdate),
    DebugTelemetry(DebugTelemetrySnapshot),
    // Phase 3: Mobile / TV Slint apps, Telephony, Photos, PhoneNet, Touch & USB HID
    MobileProfile(MobilePeerProfile),
    SmsThreads(Vec<SmsThreadSummary>),
    SmsMessages(Vec<SmsMessageEntry>),
    SendSms(SendSmsCommand),
    MessagingAppReply(MessagingAppReply),
    CallLogs(Vec<CallLogEntry>),
    CallState(CallStateEvent),
    CallAction(CallActionCommand),
    PhotoGalleryPage(PhotoGalleryPage),
    PhotoThumbnail(PhotoThumbnailChunk),
    PhotoBackupManifest(PhotoBackupManifest),
    PhotoBackupDelta(PhotoBackupDeltaRequest),
    PhoneStorage(PhoneStorageSummary),
    PhoneTouch(PhoneTouchEvent),
    PhoneApps(Vec<PhoneAppInfo>),
    LaunchPhoneApp(LaunchPhoneAppCommand),
    ApkPushOffer(ApkPushOffer),
    WirelessDebugPair(WirelessDebugPairSpec),
    PhoneNetOpen(PhoneNetOpen),
    PhoneNetData(PhoneNetData),
    PhoneNetClose(PhoneNetClose),
    PhoneNetStatus(PhoneNetStatus),
    UsbKeyboardHid(UsbKeyboardHidEvent),
    // Phase 4: Mesh, Deck, ReZume, Phone Unlock, AirPlay & SMB, Konnext iPhone
    MeshClipboardRelay(MeshClipboardRelay),
    MeshNotificationRelay(MeshNotificationRelay),
    MeshTopologyUpdate(MeshTopologyUpdate),
    MeshManagerApproval(MeshManagerApproval),
    WakeOnLanCommand(WakeOnLanCommand),
    DeckActionInvoke(DeckActionInvoke),
    DeckTelemetrySnapshot(DeckTelemetrySnapshot),
    ReZumeOffer(ReZumeOffer),
    ReZumeDecision(ReZumeDecision),
    BiometricUnlockChallenge(BiometricUnlockChallenge),
    BiometricUnlockResponse(BiometricUnlockResponse),
    ProximityLockSignal(ProximityLockSignal),
    SmbShareOffer(SmbShareOffer),
    AirPlayReceiverStatus(AirPlayReceiverStatus),
    IphoneUsbSessionOffer(IphoneUsbSessionOffer),
    IpaProvisionStatus(IpaProvisionStatus),
}

impl Envelope {
    /// Capability class of this message, `None` for handshake/control/notification traffic.
    /// The match is exhaustive on purpose: a new variant must pick its capability.
    #[must_use]
    #[allow(clippy::too_many_lines)]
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
            | Self::DropDelete { .. }
            | Self::OffNetSpakeHello(_)
            | Self::OffNetAuthConfirm(_)
            | Self::PeerBattery(_)
            | Self::NotificationProgressUpdate(_)
            | Self::DebugTelemetry(_)
            | Self::MobileProfile(_)
            | Self::MeshNotificationRelay(_) => None,
            Self::Kvm(_)
            | Self::StylusInput(_)
            | Self::PortalReturnPolicy(_)
            | Self::TrackpadGesture(_)
            | Self::MediaKey(_)
            | Self::NotificationActionInvoke(_)
            | Self::NotificationInlineReply(_)
            | Self::PhoneTouch(_)
            | Self::UsbKeyboardHid(_)
            | Self::DeckActionInvoke(_)
            | Self::DeckTelemetrySnapshot(_) => Some(Capability::Kvm),
            Self::ClipText { .. }
            | Self::ClipImageMeta { .. }
            | Self::ClipboardPngChunk(_)
            | Self::MeshClipboardRelay(_) => Some(Capability::Clipboard),
            Self::FileOffer { .. }
            | Self::FileDecision { .. }
            | Self::FileRangeHeader { .. }
            | Self::FileComplete { .. }
            | Self::DriveFolders(_)
            | Self::DriveManifest(_)
            | Self::DriveRequest(_)
            | Self::DriveConflict(_)
            | Self::MountOffer(_)
            | Self::MountRevoke { .. }
            | Self::PhotoGalleryPage(_)
            | Self::PhotoThumbnail(_)
            | Self::PhotoBackupManifest(_)
            | Self::PhotoBackupDelta(_)
            | Self::PhoneStorage(_)
            | Self::ApkPushOffer(_)
            | Self::ReZumeOffer(_)
            | Self::ReZumeDecision(_)
            | Self::SmbShareOffer(_)
            | Self::IpaProvisionStatus(_) => Some(Capability::Files),
            Self::ScreenStreamStart(_)
            | Self::ScreenStreamStop(_)
            | Self::ScreenFrame(_)
            | Self::ScreenAnnotation(_)
            | Self::VirtualDisplay(_)
            | Self::AppWindowListRequest
            | Self::AppWindows(_)
            | Self::MoveWindow(_)
            | Self::VideoStreamStart(_)
            | Self::VideoFrame(_)
            | Self::VideoKeyframeRequest(_)
            | Self::PhoneApps(_)
            | Self::LaunchPhoneApp(_)
            | Self::WirelessDebugPair(_)
            | Self::MeshTopologyUpdate(_)
            | Self::AirPlayReceiverStatus(_)
            | Self::IphoneUsbSessionOffer(_) => Some(Capability::Screen),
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
            Self::SmsThreads(_)
            | Self::SmsMessages(_)
            | Self::SendSms(_)
            | Self::MessagingAppReply(_)
            | Self::CallLogs(_)
            | Self::CallState(_)
            | Self::CallAction(_) => Some(Capability::Telephony),
            Self::PhoneNetOpen(_)
            | Self::PhoneNetData(_)
            | Self::PhoneNetClose(_)
            | Self::PhoneNetStatus(_) => Some(Capability::PhoneNet),
            Self::MeshManagerApproval(_) | Self::WakeOnLanCommand(_) => Some(Capability::Power),
            Self::BiometricUnlockChallenge(_)
            | Self::BiometricUnlockResponse(_)
            | Self::ProximityLockSignal(_) => Some(Capability::Unlock),
            Self::OverviewAction(action) => Some(action.required_capability()),
            Self::EdgeDragTransfer(drag) => Some(drag.required_capability()),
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
                | Self::VideoStreamStart(_)
                | Self::VideoKeyframeRequest(_)
                | Self::StylusInput(_)
                | Self::OverviewAction(_)
                | Self::PortalReturnPolicy(_)
                | Self::TrackpadGesture(_)
                | Self::MediaKey(_)
                | Self::EdgeDragTransfer(_)
                | Self::NotificationActionInvoke(_)
                | Self::NotificationInlineReply(_)
                | Self::SendSms(_)
                | Self::MessagingAppReply(_)
                | Self::CallAction(_)
                | Self::PhotoBackupDelta(_)
                | Self::PhoneTouch(_)
                | Self::LaunchPhoneApp(_)
                | Self::ApkPushOffer(_)
                | Self::WirelessDebugPair(_)
                | Self::PhoneNetOpen(_)
                | Self::UsbKeyboardHid(_)
                | Self::MeshManagerApproval(_)
                | Self::WakeOnLanCommand(_)
                | Self::DeckActionInvoke(_)
                | Self::BiometricUnlockChallenge(_)
                | Self::ProximityLockSignal(_)
        )
    }

    /// Bounds-check Phase 2, Phase 2.5, and Phase 3 payloads; run on both encode and decode.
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
            Self::VideoStreamStart(m) => m.validate(),
            Self::VideoFrame(m) => m.validate(),
            Self::StylusInput(m) => m.validate(),
            Self::OffNetSpakeHello(m) => m.validate(),
            Self::OverviewAction(m) => m.validate(),
            Self::PeerBattery(m) => m.validate(),
            Self::TrackpadGesture(m) => m.validate(),
            Self::EdgeDragTransfer(m) => m.validate(),
            Self::ClipboardPngChunk(m) => m.validate(),
            Self::NotificationActionInvoke(m) => m.validate(),
            Self::NotificationInlineReply(m) => m.validate(),
            Self::NotificationProgressUpdate(m) => m.validate(),
            Self::DebugTelemetry(m) => m.validate(),
            Self::MobileProfile(m) => m.validate(),
            Self::SmsThreads(v) => {
                check(
                    v.len() <= MAX_SMS_THREADS_PER_PAGE,
                    "too many SMS threads in page",
                )?;
                v.iter().try_for_each(SmsThreadSummary::validate)
            }
            Self::SmsMessages(v) => {
                check(
                    v.len() <= MAX_SMS_MESSAGES_PER_PAGE,
                    "too many SMS messages in page",
                )?;
                v.iter().try_for_each(SmsMessageEntry::validate)
            }
            Self::SendSms(m) => m.validate(),
            Self::MessagingAppReply(m) => m.validate(),
            Self::CallLogs(v) => {
                check(v.len() <= MAX_CALL_LOG_ENTRIES, "too many call log entries")?;
                v.iter().try_for_each(CallLogEntry::validate)
            }
            Self::CallState(m) => m.validate(),
            Self::CallAction(m) => m.validate(),
            Self::PhotoGalleryPage(m) => m.validate(),
            Self::PhotoThumbnail(m) => m.validate(),
            Self::PhotoBackupManifest(m) => m.validate(),
            Self::PhotoBackupDelta(m) => m.validate(),
            Self::PhoneStorage(m) => m.validate(),
            Self::PhoneTouch(m) => m.validate(),
            Self::PhoneApps(v) => {
                check(v.len() <= MAX_PHONE_APPS, "too many phone apps")?;
                v.iter().try_for_each(PhoneAppInfo::validate)
            }
            Self::LaunchPhoneApp(m) => m.validate(),
            Self::ApkPushOffer(m) => m.validate(),
            Self::WirelessDebugPair(m) => m.validate(),
            Self::PhoneNetOpen(m) => m.validate(),
            Self::PhoneNetData(m) => m.validate(),
            Self::PhoneNetClose(m) => m.validate(),
            Self::PhoneNetStatus(m) => m.validate(),
            Self::UsbKeyboardHid(m) => m.validate(),
            other => other.validate_phase4(),
        }
    }

    fn validate_phase4(&self) -> Result<(), ProtoError> {
        match self {
            Self::MeshClipboardRelay(m) => m.validate(),
            Self::MeshNotificationRelay(m) => m.validate(),
            Self::MeshTopologyUpdate(m) => m.validate(),
            Self::MeshManagerApproval(m) => m.validate(),
            Self::WakeOnLanCommand(m) => m.validate(),
            Self::DeckActionInvoke(m) => m.validate(),
            Self::DeckTelemetrySnapshot(m) => m.validate(),
            Self::ReZumeOffer(m) => m.validate(),
            Self::ReZumeDecision(m) => m.validate(),
            Self::BiometricUnlockChallenge(m) => m.validate(),
            Self::BiometricUnlockResponse(m) => m.validate(),
            Self::ProximityLockSignal(m) => m.validate(),
            Self::SmbShareOffer(m) => m.validate(),
            Self::AirPlayReceiverStatus(m) => m.validate(),
            Self::IphoneUsbSessionOffer(m) => m.validate(),
            Self::IpaProvisionStatus(m) => m.validate(),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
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
    StylusInput {
        seq: u64,
        sample: StylusSample,
    },
}

impl KvmDatagram {
    #[must_use]
    pub const fn required_capability(&self) -> Capability {
        match self {
            Self::PointerRunningTotal { .. }
            | Self::GamepadInput { .. }
            | Self::StylusInput { .. } => Capability::Kvm,
        }
    }

    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::PointerRunningTotal { .. } | Self::GamepadInput { .. } => Ok(()),
            Self::StylusInput { sample, .. } => sample.validate(),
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
    dgram.validate()?;
    Ok(postcard::to_allocvec(dgram)?)
}

pub fn decode_datagram(bytes: &[u8]) -> Result<KvmDatagram, ProtoError> {
    let dgram: KvmDatagram = postcard::from_bytes(bytes)?;
    dgram.validate()?;
    Ok(dgram)
}
