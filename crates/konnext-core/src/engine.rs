use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_net::ble_transport::BlePipeTransport;
use konnext_net::discovery::{
    DiscoveryAnnouncement, DiscoverySocket, MdnsAdvertiser, local_lan_ips,
};
use konnext_net::files::{ReceiveSandbox, receive_file_from_connection, send_file_over_connection};
use konnext_net::offnet_session::OffNetSession;
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_net::wifi_direct::WifiDirectTransport;
use konnext_platform::display_kvm::{MonitorInfo, enumerate_monitors};
use konnext_platform::keystore::IdentityKeystore;
use konnext_platform::rezume_os::WindowChooserEntry;
use konnext_platform::video_codec::negotiate_stream_codec;
use konnext_proto::desktop_deep::{
    DebugTelemetrySnapshot, EdgeDragTransfer, MediaKeyAction, NotificationActionInvoke,
    NotificationInlineReply, NotificationProgressUpdate, OverviewQuickAction, PeerBatteryStatus,
    PortalReturnMode, TrackpadGesture,
};
use konnext_proto::drive::{DriveConflictNotice, MountEndpointInfo, MountProtocol};
use konnext_proto::error::ProtoError;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::media::{
    CameraDeviceInfo, CameraFrameMeta, CameraStreamControl, MixerAppEntry, MixerUpdateCommand,
    MprisControlCommand, MprisNowPlaying, VideoCodec, VideoKeyframeRequest, VideoStreamConfig,
};
use konnext_proto::message::{
    Envelope, FileEntryMeta, KvmDatagram, KvmReliableEvent, PeerOs, ScreenEdge, StylusSample,
};
use konnext_proto::mobile::{
    ApkPushOffer, CallActionCommand, CallLogEntry, CallStateEvent, LaunchPhoneAppCommand,
    MessagingAppReply, MobilePeerProfile, PhoneAppInfo, PhoneNetStatus, PhoneStorageSummary,
    PhoneTouchEvent, PhotoGalleryPage, SendSmsCommand, SmsMessageEntry, SmsThreadSummary,
    UsbKeyboardHidEvent, WirelessDebugPairSpec,
};
use konnext_proto::offnet::TransportKind;
use konnext_proto::pairing::{PairQrPayload, generate_sas_code};
use konnext_proto::phase4::{
    AirPlayReceiverStatus, BiometricModality, BiometricUnlockChallenge, DaemonMode,
    DeckActionInvoke, DeckPreset, DeckTelemetrySnapshot, IpaProvisionStatus, IphoneUsbSessionOffer,
    MeshClipboardRelay, MeshManagerApproval, MeshNotificationRelay, MeshScreenPlacement,
    MeshShareCell, MeshTopologyUpdate, ProximityLockSignal, ReZumeDecision, ReZumeOffer,
    SmbShareOffer,
};
use konnext_proto::screen::{
    AnnotationAction, AppWindowInfo, MoveWindowCommand, ScreenStreamStart, VirtualDisplayConfig,
};
use konnext_proto::transport::{PeerSessionInfo, PeerTransport as _};
use konnext_proto::{Capability, CapabilitySet, PROTOCOL_VERSION};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::av_pty::TerminalClient;
use crate::clipboard::{
    ClipboardEntry, ClipboardKeyProvider, ClipboardPrivacyHint, ClipboardTracker,
    KeyringClipboardKeyProvider, LocalKeyFileProvider, PersistentClipboardStore, now_secs,
};
use crate::debug_diag::{
    DefaultTransportProbe, EngineAvailability, EnginesStatus, TransportProbe, redact_diagnostics,
};
use crate::drive::{DriveFolderSummary, DriveManager};
use crate::drop_room::{DropItem, DropRoom};
use crate::engine_phase2::{DriveOp, EnginePhase2, LocalDisplayOp};
use crate::engine_phase4::{EnginePhase4, Phase4Ctx, Phase4InternalEvent};
use crate::error::CoreError;
use crate::kvm::{
    DatagramSequenceFilter, LayoutMap, ModifierGuard, MonitorRect, PeerDockPlacement,
};
use crate::kvm_deep::{
    DeepActionDriver, DefaultDeepActionDriver, DefaultHostControlDriver, HostControlDriver,
};
use crate::modmap::StatefulModifierMapper;
use crate::notifications::{
    MirroredNotification, NotifDelivery, current_minute_of_day, evaluate_notification,
};
use crate::otp::extract_otp;
use crate::phone_modules::{
    CallMediaDriver, DefaultCallMediaDriver, DefaultPhoneNetDriver, DefaultUsbAdbDriver,
    PhoneManager, PhoneNetDriver, UsbAdbDriver,
};
use crate::phone_unlock::ProximityLockConfig;
use crate::screen_apps::ReceivedFrame;
use crate::shelf::{
    OfferDisposition, PendingFileOffer, TransferRecord, TransferStatus, evaluate_incoming_offer,
};
use crate::store::{AllowIncomingTerminal, AppConfig, CoreStore, PairedPeer};

/// Connected peer session over QUIC LAN, BLE GATT, Wi-Fi Direct, or Tailscale/WireGuard.
#[derive(Clone)]
pub enum PeerSession {
    Quic(Arc<QuicPeerSession>),
    Ble(Arc<BlePipeTransport>),
    WifiDirect(Arc<WifiDirectTransport>),
    OffNet(Arc<OffNetSession>),
}

macro_rules! delegate_transport {
    ($self:expr, $inner:ident => $body:expr) => {
        match $self {
            Self::Quic($inner) => $body,
            Self::Ble($inner) => $body,
            Self::WifiDirect($inner) => $body,
            Self::OffNet($inner) => $body,
        }
    };
}

impl PeerSession {
    #[must_use]
    pub const fn quic(&self) -> Option<&Arc<QuicPeerSession>> {
        match self {
            Self::Quic(sess) => Some(sess),
            Self::Ble(_) | Self::WifiDirect(_) | Self::OffNet(_) => None,
        }
    }

    #[must_use]
    pub fn info(&self) -> &PeerSessionInfo {
        delegate_transport!(self, s => s.info())
    }

    #[must_use]
    pub fn peer_cert_der(&self) -> Option<&[u8]> {
        delegate_transport!(self, s => s.peer_cert_der())
    }

    #[must_use]
    pub fn transport_kind(&self) -> TransportKind {
        delegate_transport!(self, s => s.transport_kind())
    }

    #[must_use]
    pub fn rejected_frames_count(&self) -> u64 {
        match self {
            Self::Quic(_) => 0,
            Self::Ble(s) => s.rejected_frames_count(),
            Self::WifiDirect(s) => s.rejected_frames_count(),
            Self::OffNet(s) => s.rejected_frames_count(),
        }
    }

    #[must_use]
    pub fn rtt_ms(&self) -> u32 {
        match self {
            Self::Quic(s) => u32::try_from(s.connection().rtt().as_millis()).unwrap_or(u32::MAX),
            Self::Ble(_) | Self::WifiDirect(_) | Self::OffNet(_) => 0,
        }
    }

    pub async fn send_control(&self, envelope: &Envelope) -> Result<(), ProtoError> {
        delegate_transport!(self, s => s.send_control(envelope).await)
    }

    pub async fn recv_control(&self) -> Result<Envelope, ProtoError> {
        delegate_transport!(self, s => s.recv_control().await)
    }

    pub fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError> {
        delegate_transport!(self, s => s.send_datagram(datagram))
    }

    pub async fn recv_datagram(&self) -> Result<KvmDatagram, ProtoError> {
        delegate_transport!(self, s => s.recv_datagram().await)
    }
}

impl std::fmt::Debug for PeerSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerSession")
            .field("transport", &self.transport_kind())
            .field("peer", &self.info().peer_fingerprint.device_id())
            .field("remote_addr", &self.info().remote_addr)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub device_name: String,
    pub os: PeerOs,
    pub addr: SocketAddr,
    pub fingerprint: CertFingerprint,
}

/// Injectable platform/transport driver seams for `KonnextEngine`.
#[derive(Clone)]
pub struct EngineDrivers {
    pub host_control: Arc<dyn HostControlDriver>,
    pub deep_actions: Arc<dyn DeepActionDriver>,
    pub transport_probe: Arc<dyn TransportProbe>,
    pub clipboard_key_provider: Option<Arc<dyn ClipboardKeyProvider>>,
    pub call_media: Arc<dyn CallMediaDriver>,
    pub phonenet: Arc<dyn PhoneNetDriver>,
    pub usb_adb: Arc<dyn UsbAdbDriver>,
}

impl Default for EngineDrivers {
    fn default() -> Self {
        Self {
            host_control: Arc::new(DefaultHostControlDriver),
            deep_actions: Arc::new(DefaultDeepActionDriver::default()),
            transport_probe: Arc::new(DefaultTransportProbe),
            clipboard_key_provider: None,
            call_media: Arc::new(DefaultCallMediaDriver),
            phonenet: Arc::new(DefaultPhoneNetDriver::default()),
            usb_adb: Arc::new(DefaultUsbAdbDriver::default()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub identity_fp: CertFingerprint,
    pub device_id: String,
    pub quic_addr: SocketAddr,
    pub config_dir: PathBuf,
    pub config: AppConfig,
    pub allow_incoming_terminal: bool,
    pub peers: Vec<PairedPeer>,
    pub local_monitors: Vec<MonitorInfo>,
    pub drop_items: Vec<DropItem>,
    pub drive_folders: Vec<DriveFolderSummary>,
    pub drive_conflicts: Vec<DriveConflictNotice>,
    pub clipboard_history: Vec<ClipboardEntry>,
    pub engines_status: EnginesStatus,
    pub local_battery: Option<PeerBatteryStatus>,
    pub photo_backup_dir: Option<PathBuf>,
    pub photo_backup_synced: usize,
}

#[derive(Debug, Clone)]
pub enum EngineCommand {
    StartPairingHost {
        granted_caps: CapabilitySet,
    },
    CancelPairingHost,
    PairWithPeer {
        addr: SocketAddr,
        sas_code: String,
        requested_caps: CapabilitySet,
    },
    ConnectPeer {
        peer_fp: CertFingerprint,
        addr: SocketAddr,
    },
    DisconnectPeer {
        peer_fp: CertFingerprint,
    },
    UpdatePeerCaps {
        peer_fp: CertFingerprint,
        caps: CapabilitySet,
    },
    SetPeerAutoAcceptFiles {
        peer_fp: CertFingerprint,
        auto_accept: bool,
    },
    ForgetPeer {
        peer_fp: CertFingerprint,
    },
    SendClipboardText {
        text: String,
    },
    SendFiles {
        peer_fp: CertFingerprint,
        paths: Vec<PathBuf>,
        shelf_only: bool,
    },
    RespondFileOffer {
        transfer_id: Uuid,
        accept: bool,
        always_auto_accept: bool,
    },
    DockPeerMonitor {
        placement: PeerDockPlacement,
    },
    SendKvmReliable {
        peer_fp: CertFingerprint,
        event: KvmReliableEvent,
    },
    SendKvmPointerDelta {
        peer_fp: CertFingerprint,
        session_epoch: u32,
        seq: u64,
        total_dx: i64,
        total_dy: i64,
    },
    SaveConfig(Box<AppConfig>),
    SendNotification {
        app_name: String,
        title: String,
        body: String,
    },
    SendDropText {
        target_peer: Option<CertFingerprint>,
        text: String,
    },
    DeleteDropItem {
        id: Uuid,
    },
    SetAllowIncomingTerminal(bool),
    TerminateHostedTerminals,
    TerminalOpen {
        peer_fp: CertFingerprint,
        cols: u16,
        rows: u16,
    },
    TerminalInput {
        session_id: Uuid,
        bytes: Vec<u8>,
    },
    TerminalResize {
        session_id: Uuid,
        cols: u16,
        rows: u16,
    },
    TerminalClose {
        session_id: Uuid,
    },
    DriveAddFolder {
        path: PathBuf,
        name: String,
        read_only: bool,
    },
    DriveMirrorFolder {
        meta: konnext_proto::drive::DriveFolderMeta,
        path: PathBuf,
    },
    DriveRemoveFolder {
        folder_id: Uuid,
    },
    DriveSetReadOnly {
        folder_id: Uuid,
        read_only: bool,
    },
    DriveDismissConflict {
        folder_id: Uuid,
        conflict_copy_path: String,
    },
    DriveRescan,
    DriveSyncPeer {
        peer_fp: CertFingerprint,
    },
    MountStartHost {
        folder_id: Uuid,
        protocol: MountProtocol,
        read_only: bool,
    },
    MountStopHost,
    MountExpectOffer {
        peer_fp: CertFingerprint,
    },
    ScreenStartMirror {
        peer_fp: CertFingerprint,
        start: ScreenStreamStart,
    },
    ScreenStopMirror {
        peer_fp: CertFingerprint,
        stream_id: Uuid,
    },
    ScreenAnnotate {
        peer_fp: CertFingerprint,
        stream_id: Uuid,
        action: AnnotationAction,
    },
    ShareApplyVirtualDisplay(VirtualDisplayConfig),
    ShareRemoveVirtualDisplay(u8),
    ShareSetExtended(bool),
    ShareStartMonitor {
        peer_fp: CertFingerprint,
        monitor_id: u32,
    },
    ShareStopMonitor {
        peer_fp: CertFingerprint,
    },
    AppsRequestWindows {
        peer_fp: CertFingerprint,
    },
    AppsMoveWindow {
        peer_fp: CertFingerprint,
        cmd: MoveWindowCommand,
    },
    AudioSetStream {
        peer_fp: CertFingerprint,
        is_output: bool,
        enabled: bool,
        device_id: Option<String>,
    },
    AudioRemoteMixer {
        peer_fp: CertFingerprint,
        cmd: MixerUpdateCommand,
    },
    AudioRemoteMpris {
        peer_fp: CertFingerprint,
        cmd: MprisControlCommand,
    },
    CameraRequestRemote {
        peer_fp: CertFingerprint,
        control: CameraStreamControl,
    },
    GamepadSendDatagram {
        peer_fp: CertFingerprint,
        dgram: KvmDatagram,
    },
    SendClipboardPng {
        png_bytes: Vec<u8>,
    },
    ClearPersistentClipboardHistory,
    SendOverviewAction {
        peer_fp: CertFingerprint,
        action: OverviewQuickAction,
    },
    BroadcastBattery(PeerBatteryStatus),
    SendPortalReturnPolicy {
        peer_fp: CertFingerprint,
        mode: PortalReturnMode,
    },
    SendTrackpadGesture {
        peer_fp: CertFingerprint,
        gesture: TrackpadGesture,
    },
    SendMediaKey {
        peer_fp: CertFingerprint,
        action: MediaKeyAction,
    },
    SendEdgeDragTransfer {
        peer_fp: CertFingerprint,
        transfer: EdgeDragTransfer,
    },
    InvokeNotificationAction {
        peer_fp: CertFingerprint,
        notification_id: Uuid,
        action_id: String,
    },
    SendNotificationInlineReply {
        peer_fp: CertFingerprint,
        notification_id: Uuid,
        action_id: String,
        reply_text: String,
    },
    SendNotificationProgress {
        peer_fp: Option<CertFingerprint>,
        update: NotificationProgressUpdate,
    },
    SendStylusInput {
        peer_fp: CertFingerprint,
        sample: StylusSample,
        use_datagram: bool,
    },
    AttachOffNetTransport(PeerSession),
    RefreshEnginesStatus,
    RequestDebugTelemetry {
        peer_fp: CertFingerprint,
    },
    SetScreenStreamQuality {
        peer_fp: CertFingerprint,
        config: VideoStreamConfig,
    },
    RequestVideoKeyframe {
        peer_fp: CertFingerprint,
        stream_id: Uuid,
    },
    SendSms {
        peer_fp: CertFingerprint,
        cmd: SendSmsCommand,
    },
    SendMessagingAppReply {
        peer_fp: CertFingerprint,
        reply: MessagingAppReply,
    },
    SendCallAction {
        peer_fp: CertFingerprint,
        action: CallActionCommand,
    },
    SetPhotoBackupDir {
        path: PathBuf,
    },
    SetPhotoBackupAlbums {
        albums: Vec<String>,
    },
    StartPhotoBackup {
        peer_fp: CertFingerprint,
        album: String,
    },
    PhoneScreenTouch {
        peer_fp: CertFingerprint,
        event: PhoneTouchEvent,
    },
    LaunchPhoneApp {
        peer_fp: CertFingerprint,
        cmd: LaunchPhoneAppCommand,
    },
    StageAndPushApk {
        peer_fp: CertFingerprint,
        apk_path: PathBuf,
        package_name: String,
        version_name: String,
    },
    WirelessDebugPair {
        peer_fp: CertFingerprint,
        spec: WirelessDebugPairSpec,
        pairing_code: String,
    },
    WirelessDebugConnect {
        peer_fp: CertFingerprint,
        host: String,
        port: u16,
    },
    SetPhoneNetEnabled {
        peer_fp: CertFingerprint,
        enabled: bool,
    },
    SendUsbKeyboardHid {
        peer_fp: CertFingerprint,
        event: UsbKeyboardHidEvent,
    },
    SendUsbKeyboardScancode {
        peer_fp: CertFingerprint,
        scancode: u32,
        modifiers: u8,
        pressed: bool,
        iso_layout: String,
    },
    SetPhoneQuietAutoMount {
        peer_fp: CertFingerprint,
        enabled: bool,
    },
    // Phase 4: Mesh, Deck, ReZume, Login/Daemon, Phone Unlock, AirPlay & SMB, Konnext iPhone
    SendMeshClipboardRelay {
        text: String,
    },
    SendMeshNotificationRelay {
        id: Uuid,
        app_name: String,
        title: String,
        body: String,
    },
    UpdateMeshPeerStreams {
        screen: bool,
        audio: bool,
        camera: bool,
    },
    UpdateMeshPlacements {
        placements: Vec<MeshScreenPlacement>,
    },
    SetMeshShareCell {
        cell: MeshShareCell,
    },
    BroadcastMeshTopology,
    ApproveMeshManager {
        peer_fp: CertFingerprint,
        cert_der: Option<Vec<u8>>,
    },
    RevokeMeshManager {
        peer_fp: CertFingerprint,
    },
    SendMeshManagerApproval {
        to_peer: CertFingerprint,
        target_fp: CertFingerprint,
        approved_caps: CapabilitySet,
        approved: bool,
    },
    SetWolDestinationIp {
        ip: Option<IpAddr>,
    },
    SendWakeOnLan {
        peer_fp: Option<CertFingerprint>,
        mac: String,
        target_name: String,
        port: u16,
        destination: Option<SocketAddr>,
    },
    SetAcrossDevicesNotifications {
        enabled: bool,
    },
    SelectDeckPreset {
        preset: DeckPreset,
    },
    InvokeDeckAction {
        peer_fp: Option<CertFingerprint>,
        action: DeckActionInvoke,
    },
    CheckDeckGithubCi {
        repo_slug: String,
    },
    ToggleDeckObs {
        addr: String,
        password: Option<String>,
        connect: bool,
    },
    DeckObsControl {
        scene_or_action: String,
    },
    SendReZumeOffer {
        peer_fp: CertFingerprint,
        offer: ReZumeOffer,
    },
    StartReZumeLiveEditHost {
        peer_fp: Option<CertFingerprint>,
        root_dir: PathBuf,
        doc_path: String,
        app_name: String,
        title: String,
    },
    StopReZumeLiveEditHost {
        offer_id: Option<Uuid>,
    },
    RespondReZumeOffer {
        peer_fp: CertFingerprint,
        offer_id: Uuid,
        accepted: bool,
        selected_window_id: Option<u64>,
        reason: Option<String>,
    },
    RefreshReZumeCandidates,
    SetDaemonMode {
        mode: DaemonMode,
    },
    ProbeDaemonStatus,
    ConfigureProximityLock {
        config: ProximityLockConfig,
    },
    RecordProximityRssi {
        peer_fp: CertFingerprint,
        rssi_dbm: i16,
    },
    SendBiometricUnlockChallenge {
        peer_fp: CertFingerprint,
        ttl_ms: u64,
        reason: String,
    },
    RespondBiometricUnlockChallenge {
        peer_fp: CertFingerprint,
        challenge: BiometricUnlockChallenge,
        modality: BiometricModality,
        approved: bool,
    },
    StartAirPlayReceiver {
        receiver_name: String,
        pin: Option<String>,
        bind: Option<IpAddr>,
        airplay_port: u16,
        raop_port: u16,
        advertise_mdns: bool,
    },
    StopAirPlayReceiver,
    SetAirPlayPin {
        pin: Option<String>,
    },
    StartSmbShare {
        share_root: PathBuf,
        share_name: String,
        username: String,
        password: Option<String>,
        read_only: bool,
        bind: Option<IpAddr>,
        port: u16,
        announce_to_peer: Option<CertFingerprint>,
    },
    StopSmbShare,
    ProbeIphoneUsb,
    SignIphoneIpa {
        bundle_id: String,
        app_name: String,
        auto_refresh: bool,
    },
    BroadcastDiscovery,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    PairingHostReady {
        sas_code: String,
        qr_uri: String,
    },
    PeerDiscovered(DiscoveredPeer),
    PeerPaired(PairedPeer),
    PeersUpdated(Vec<PairedPeer>),
    SessionConnected(CertFingerprint),
    SessionDisconnected(CertFingerprint),
    ClipboardUpdated(ClipboardEntry),
    ClipboardHistoryLoaded(Vec<ClipboardEntry>),
    NotificationReceived(MirroredNotification),
    NotificationActionReceived {
        peer_fp: CertFingerprint,
        invoke: NotificationActionInvoke,
    },
    NotificationReplyReceived {
        peer_fp: CertFingerprint,
        reply: NotificationInlineReply,
    },
    NotificationProgressUpdated {
        peer_fp: CertFingerprint,
        update: NotificationProgressUpdate,
    },
    DropUpdated(Vec<DropItem>),
    IncomingFileOffer(PendingFileOffer),
    TransferUpdated(TransferRecord),
    FileTransferCompleted {
        transfer_id: Uuid,
        peer_fp: CertFingerprint,
        dest_path: PathBuf,
    },
    KvmReceived {
        peer_fp: CertFingerprint,
        event: KvmReliableEvent,
    },
    KvmPointerReceived {
        peer_fp: CertFingerprint,
        dx: i32,
        dy: i32,
    },
    DriveStateUpdated {
        folders: Vec<DriveFolderSummary>,
        conflicts: Vec<DriveConflictNotice>,
    },
    MountHostChanged {
        port: Option<u16>,
        token: Option<String>,
        error: Option<String>,
    },
    MountOfferReceived {
        peer_fp: CertFingerprint,
        endpoint: MountEndpointInfo,
    },
    MountOfferRevoked {
        peer_fp: CertFingerprint,
    },
    ScreenFrameReceived(ReceivedFrame),
    ScreenAnnotationReceived(AnnotationAction),
    AppWindowsReceived {
        peer_fp: CertFingerprint,
        windows: Vec<AppWindowInfo>,
    },
    AudioMixerReceived(Vec<MixerAppEntry>),
    NowPlayingReceived(MprisNowPlaying),
    CameraDevicesReceived(Vec<CameraDeviceInfo>),
    CameraFrameReceived {
        meta: CameraFrameMeta,
        payload: Vec<u8>,
    },
    TerminalUpdated {
        allow_incoming: bool,
        hosted_count: usize,
        client: TerminalClient,
    },
    PeerBatteryUpdated {
        peer_fp: CertFingerprint,
        battery: PeerBatteryStatus,
    },
    OverviewActionApplied {
        peer_fp: CertFingerprint,
        action: OverviewQuickAction,
    },
    PortalReturnPolicyUpdated {
        peer_fp: CertFingerprint,
        mode: PortalReturnMode,
    },
    TrackpadGestureReceived {
        peer_fp: CertFingerprint,
        gesture: TrackpadGesture,
    },
    MediaKeyReceived {
        peer_fp: CertFingerprint,
        action: MediaKeyAction,
    },
    EdgeDragTransferReceived {
        peer_fp: CertFingerprint,
        transfer: EdgeDragTransfer,
    },
    StylusReceived {
        peer_fp: CertFingerprint,
        sample: StylusSample,
    },
    DebugTelemetryReceived {
        peer_fp: CertFingerprint,
        snapshot: DebugTelemetrySnapshot,
    },
    MobileProfileUpdated {
        peer_fp: CertFingerprint,
        profile: MobilePeerProfile,
    },
    SmsThreadsUpdated {
        peer_fp: CertFingerprint,
        threads: Vec<SmsThreadSummary>,
    },
    SmsMessagesUpdated {
        peer_fp: CertFingerprint,
        messages: Vec<SmsMessageEntry>,
    },
    MessagingAppReplyQueued {
        peer_fp: CertFingerprint,
        reply: MessagingAppReply,
    },
    CallLogsUpdated {
        peer_fp: CertFingerprint,
        logs: Vec<CallLogEntry>,
    },
    PhoneCallStateUpdated {
        peer_fp: CertFingerprint,
        event: CallStateEvent,
        media_auto_paused: bool,
    },
    PhotoGalleryUpdated {
        peer_fp: CertFingerprint,
        page: PhotoGalleryPage,
    },
    PhotoThumbnailReady {
        peer_fp: CertFingerprint,
        photo_id: String,
        bytes: Vec<u8>,
    },
    PhotoBackupUpdated {
        peer_fp: Option<CertFingerprint>,
        root: Option<PathBuf>,
        synced_count: usize,
        pending_count: usize,
    },
    PhoneStorageUpdated {
        peer_fp: CertFingerprint,
        summary: PhoneStorageSummary,
    },
    PhoneTouchSent {
        peer_fp: CertFingerprint,
        event: PhoneTouchEvent,
    },
    PhoneAppsUpdated {
        peer_fp: CertFingerprint,
        apps: Vec<PhoneAppInfo>,
    },
    PhoneAppLaunched {
        peer_fp: CertFingerprint,
        cmd: LaunchPhoneAppCommand,
    },
    ApkPushStaged {
        peer_fp: CertFingerprint,
        offer: ApkPushOffer,
    },
    WirelessDebugUpdated {
        peer_fp: CertFingerprint,
        status: String,
        paired: bool,
        connected: bool,
    },
    PhoneNetStatusUpdated {
        peer_fp: CertFingerprint,
        status: PhoneNetStatus,
    },
    PhoneNetProxyUpdated {
        peer_fp: CertFingerprint,
        local_addr: Option<SocketAddr>,
    },
    PhoneQuietAutoMountUpdated {
        peer_fp: CertFingerprint,
        enabled: bool,
    },
    PhonePeerTeardown {
        peer_fp: CertFingerprint,
        revoked_caps: CapabilitySet,
    },
    // Phase 4: Mesh, Deck, ReZume, Login/Daemon, Phone Unlock, AirPlay & SMB, Konnext iPhone
    MeshTopologyUpdated {
        update: MeshTopologyUpdate,
        peer_count: usize,
        placements: Vec<MeshScreenPlacement>,
        share_matrix: Vec<MeshShareCell>,
    },
    MeshClipboardRelayed {
        from_peer: CertFingerprint,
        relay: MeshClipboardRelay,
    },
    MeshNotificationRelayed {
        from_peer: CertFingerprint,
        relay: MeshNotificationRelay,
    },
    MeshDedupStatsUpdated {
        accepted: u64,
        suppressed: u64,
    },
    MeshManagerAclUpdated {
        approved_managers: Vec<CertFingerprint>,
    },
    MeshManagerApprovalReceived {
        from_peer: CertFingerprint,
        approval: MeshManagerApproval,
    },
    WakeOnLanDispatched {
        from_peer: Option<CertFingerprint>,
        target_name: String,
        bytes_sent: usize,
    },
    DeckTelemetryUpdated {
        snapshot: DeckTelemetrySnapshot,
    },
    DeckActionReceived {
        from_peer: CertFingerprint,
        action: DeckActionInvoke,
    },
    ReZumeOfferReceived {
        from_peer: CertFingerprint,
        offer: ReZumeOffer,
        https_warning: bool,
    },
    ReZumeDecisionReceived {
        from_peer: CertFingerprint,
        decision: ReZumeDecision,
    },
    ReZumeLiveEditStarted {
        offer: ReZumeOffer,
    },
    ReZumeLiveEditStopped {
        offer_id: Option<Uuid>,
    },
    ReZumeCandidatesUpdated {
        windows: Vec<WindowChooserEntry>,
    },
    DaemonStatusUpdated {
        mode: DaemonMode,
        socket_ready: bool,
        ipc_reachable: bool,
        detail: String,
    },
    ProximityLockUpdated {
        peer_fp: CertFingerprint,
        signal: ProximityLockSignal,
        locked: bool,
    },
    BiometricChallengeIssued {
        peer_fp: CertFingerprint,
        challenge: BiometricUnlockChallenge,
    },
    BiometricChallengeReceived {
        from_peer: CertFingerprint,
        challenge: BiometricUnlockChallenge,
    },
    BiometricUnlockVerified {
        peer_fp: CertFingerprint,
        challenge_id: Uuid,
        modality: BiometricModality,
    },
    BiometricUnlockRejected {
        peer_fp: CertFingerprint,
        challenge_id: Uuid,
        reason: String,
    },
    AirPlayStatusUpdated {
        status: AirPlayReceiverStatus,
    },
    SmbShareStatusUpdated {
        offer: Option<SmbShareOffer>,
        addr: Option<SocketAddr>,
    },
    RemoteSmbShareOfferReceived {
        from_peer: CertFingerprint,
        offer: SmbShareOffer,
    },
    RemoteAirPlayStatusReceived {
        from_peer: CertFingerprint,
        status: AirPlayReceiverStatus,
    },
    RemoteIphoneUsbOfferReceived {
        from_peer: CertFingerprint,
        offer: IphoneUsbSessionOffer,
    },
    IphoneUsbDevicesUpdated {
        usbmux_ready: bool,
        devices: Vec<IphoneUsbSessionOffer>,
    },
    IpaProvisionStatusUpdated {
        status: IpaProvisionStatus,
    },
    EnginesStatusUpdated(EnginesStatus),
    Notice(String),
    Error(String),
}

#[derive(Clone)]
pub struct EngineHandle {
    cmd_tx: mpsc::UnboundedSender<EngineCommand>,
}

impl EngineHandle {
    pub fn send(&self, cmd: EngineCommand) -> Result<(), CoreError> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| CoreError::Io(std::io::Error::other("engine task stopped")))
    }
}

pub(crate) enum InternalEvent {
    SessionInbound {
        peer_fp: CertFingerprint,
        envelope: Envelope,
    },
    DatagramInbound {
        peer_fp: CertFingerprint,
        dgram: KvmDatagram,
    },
    SessionClosed {
        peer_fp: CertFingerprint,
    },
    AcceptedPinned(Result<QuicPeerSession, konnext_net::error::NetError>),
    FileReceived(Result<(Uuid, CertFingerprint, PathBuf), String>),
    DriveSyncFinished {
        peer_fp: CertFingerprint,
        result: Result<(), String>,
    },
    Phase4(Phase4InternalEvent),
}

struct PendingOutgoing {
    peer_fp: CertFingerprint,
    paths: Vec<PathBuf>,
    files: Vec<FileEntryMeta>,
}

struct ActivePairing {
    sas_code: String,
    granted_caps: CapabilitySet,
}

struct EngineRuntime {
    store: CoreStore,
    drop_room: DropRoom,
    persistent_clipboard: PersistentClipboardStore,
    drivers: EngineDrivers,
    engines_status: EnginesStatus,
    host_dnd: bool,
    local_battery: PeerBatteryStatus,
    stylus_seq: u64,
    identity: Arc<DeviceIdentity>,
    pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
    endpoint: KonnextEndpoint,
    discovery: Option<DiscoverySocket>,
    _mdns: Option<MdnsAdvertiser>,
    sessions: HashMap<CertFingerprint, PeerSession>,
    clipboard: ClipboardTracker,
    layout: LayoutMap,
    datagram_filter: HashMap<CertFingerprint, DatagramSequenceFilter>,
    modifier_guard: ModifierGuard,
    mod_mapper: StatefulModifierMapper,
    pending_outgoing: HashMap<Uuid, PendingOutgoing>,
    pending_incoming: HashMap<Uuid, PendingFileOffer>,
    discovered_os: HashMap<CertFingerprint, PeerOs>,
    phase2: EnginePhase2,
    phone: PhoneManager,
    phase4: EnginePhase4,
    ev_tx: mpsc::UnboundedSender<EngineEvent>,
    int_tx: mpsc::UnboundedSender<InternalEvent>,
}

macro_rules! phase4_ctx {
    ($self:expr) => {
        Phase4Ctx {
            identity: &$self.identity,
            store: &mut $self.store,
            clipboard: &mut $self.clipboard,
            persistent_clipboard: &mut $self.persistent_clipboard,
            drivers: &$self.drivers,
            sessions: &$self.sessions,
            ev_tx: &$self.ev_tx,
            int_tx: &$self.int_tx,
            host_dnd: $self.host_dnd,
        }
    };
}

pub struct KonnextEngine;

impl KonnextEngine {
    pub async fn spawn(
        config_dir: PathBuf,
        quic_port_override: Option<u16>,
    ) -> Result<
        (
            EngineHandle,
            mpsc::UnboundedReceiver<EngineEvent>,
            EngineSnapshot,
        ),
        CoreError,
    > {
        Self::spawn_with_drivers(config_dir, quic_port_override, EngineDrivers::default()).await
    }

    pub async fn spawn_with_drivers(
        config_dir: PathBuf,
        quic_port_override: Option<u16>,
        drivers: EngineDrivers,
    ) -> Result<
        (
            EngineHandle,
            mpsc::UnboundedReceiver<EngineEvent>,
            EngineSnapshot,
        ),
        CoreError,
    > {
        let (store, identity, pinned_peers, endpoint, discovery, mdns) =
            init_network(&config_dir, quic_port_override).await?;
        let drop_room = DropRoom::load_or_init(&config_dir)?;
        let key_provider = drivers.clipboard_key_provider.clone().unwrap_or_else(|| {
            if quic_port_override.is_some() {
                Arc::new(LocalKeyFileProvider::new(config_dir.join("clipboard.key")))
            } else {
                Arc::new(KeyringClipboardKeyProvider::new(
                    "primary",
                    config_dir.clone(),
                ))
            }
        });
        let persistent_clipboard = PersistentClipboardStore::open_or_init(
            &config_dir,
            key_provider,
            store.config.clipboard_ttl,
        )?;
        let (snapshot, engines_status, phase2, phone, local_battery_val, primary_rect) =
            build_runtime_parts(
                &config_dir,
                &store,
                &identity,
                &endpoint,
                &drivers,
                &drop_room,
                &persistent_clipboard,
                mdns.as_ref(),
            )
            .await?;

        let phase4 = EnginePhase4::new(
            identity.fingerprint(),
            &store.config,
            &config_dir,
            &store.peers(),
        );
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (int_tx, int_rx) = mpsc::unbounded_channel();

        let runtime = EngineRuntime {
            store,
            drop_room,
            persistent_clipboard,
            drivers,
            engines_status,
            host_dnd: false,
            local_battery: local_battery_val,
            stylus_seq: 0,
            identity,
            pinned_peers,
            endpoint,
            discovery,
            _mdns: mdns,
            sessions: HashMap::new(),
            clipboard: ClipboardTracker::default(),
            layout: LayoutMap::new(primary_rect),
            datagram_filter: HashMap::new(),
            modifier_guard: ModifierGuard::default(),
            mod_mapper: StatefulModifierMapper::default(),
            pending_outgoing: HashMap::new(),
            pending_incoming: HashMap::new(),
            discovered_os: HashMap::new(),
            phase2,
            phone,
            phase4,
            ev_tx,
            int_tx,
        };
        tokio::spawn(runtime.run(cmd_rx, int_rx));
        Ok((EngineHandle { cmd_tx }, ev_rx, snapshot))
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_runtime_parts(
    config_dir: &Path,
    store: &CoreStore,
    identity: &DeviceIdentity,
    endpoint: &KonnextEndpoint,
    drivers: &EngineDrivers,
    drop_room: &DropRoom,
    persistent_clipboard: &PersistentClipboardStore,
    mdns: Option<&MdnsAdvertiser>,
) -> Result<
    (
        EngineSnapshot,
        EnginesStatus,
        EnginePhase2,
        PhoneManager,
        PeerBatteryStatus,
        MonitorRect,
    ),
    CoreError,
> {
    let clipboard_history = if store.config.persistent_clipboard_enabled {
        persistent_clipboard.to_clipboard_entries()
    } else {
        Vec::new()
    };
    let device_id = identity.device_id();
    let drive_mgr = DriveManager::load_or_init(config_dir, &device_id, &store.config.device_name)
        .map_err(|e| CoreError::Io(std::io::Error::other(e.to_string())))?;
    let allow_term = store.config.allow_incoming_terminal.is_enabled();
    let phase2 = EnginePhase2::new(drive_mgr, allow_term);
    let phone = PhoneManager::load_or_init(config_dir, store.config.photo_backup_dir.as_deref())?;
    let photo_backup_dir = phone.photo_backup.backup_root().map(Path::to_path_buf);
    let photo_backup_synced = phone.photo_backup.synced_count();
    let (drive_folders, drive_conflicts) = phase2.drive_snapshot();
    let quic_addr = endpoint.local_addr()?;
    let (ble_gatt, wifi_direct) = drivers.transport_probe.probe_offnet_async().await;
    let (video_codec, video_backend) = drivers.transport_probe.active_video_backend();
    let engines_status = EnginesStatus {
        quic_active: true,
        quic_port: quic_addr.port(),
        mdns_active: mdns.is_some(),
        ble_gatt,
        wifi_direct,
        video_codec,
        video_backend,
        ..EnginesStatus::default()
    };
    let local_battery_val = drivers.host_control.read_battery();
    let local_monitors = enumerate_monitors();
    let primary_rect = primary_monitor_rect(&local_monitors);
    let snapshot = EngineSnapshot {
        identity_fp: identity.fingerprint(),
        device_id,
        quic_addr,
        config_dir: config_dir.to_path_buf(),
        config: store.config.clone(),
        allow_incoming_terminal: phase2.terminal_host.allow_incoming(),
        peers: store.peers(),
        local_monitors,
        drop_items: drop_room.items().to_vec(),
        drive_folders,
        drive_conflicts,
        clipboard_history,
        engines_status: engines_status.clone(),
        local_battery: Some(local_battery_val),
        photo_backup_dir,
        photo_backup_synced,
    };
    Ok((
        snapshot,
        engines_status,
        phase2,
        phone,
        local_battery_val,
        primary_rect,
    ))
}

async fn init_network(
    config_dir: &Path,
    quic_port_override: Option<u16>,
) -> Result<
    (
        CoreStore,
        Arc<DeviceIdentity>,
        Arc<RwLock<HashSet<CertFingerprint>>>,
        KonnextEndpoint,
        Option<DiscoverySocket>,
        Option<MdnsAdvertiser>,
    ),
    CoreError,
> {
    let state_existed = config_dir.join("state.json").exists();
    let mut store = CoreStore::load_or_init(config_dir)?;
    if quic_port_override.is_some() && !state_existed {
        store.config.receive_dir = config_dir.join("received");
        store.save()?;
    }

    let identity = if quic_port_override.is_some() {
        IdentityKeystore::load_or_create_file_only(
            "primary",
            &store.config.device_name,
            config_dir,
        )?
    } else {
        IdentityKeystore::load_or_create("primary", &store.config.device_name, config_dir)?
    };
    let identity = Arc::new(identity);
    let pinned_peers = Arc::new(RwLock::new(store.pinned_fingerprint_set()));

    let bind_port = quic_port_override.unwrap_or(store.config.quic_port);
    let bind_ip = if quic_port_override.is_some() {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let endpoint = KonnextEndpoint::bind(
        Arc::clone(&identity),
        SocketAddr::new(IpAddr::V4(bind_ip), bind_port),
        Arc::clone(&pinned_peers),
        LocalDeviceMeta {
            device_name: store.config.device_name.clone(),
            os: current_peer_os(),
        },
        false,
    )?;

    let discovery = if quic_port_override.is_some() {
        None
    } else {
        DiscoverySocket::bind(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            store.config.discovery_port,
        ))
        .await
        .ok()
    };

    let mdns = if quic_port_override.is_none() {
        let ips = local_lan_ips();
        let qport = endpoint.local_addr()?.port();
        if ips.is_empty() {
            None
        } else {
            MdnsAdvertiser::register(
                &DiscoveryAnnouncement {
                    device_id: identity.device_id(),
                    device_name: store.config.device_name.clone(),
                    os: current_peer_os(),
                    quic_port: qport,
                    fingerprint: identity.fingerprint(),
                },
                &ips,
            )
            .ok()
        }
    } else {
        None
    };

    Ok((store, identity, pinned_peers, endpoint, discovery, mdns))
}

fn primary_monitor_rect(monitors: &[MonitorInfo]) -> MonitorRect {
    monitors.first().map_or(
        MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        |m| MonitorRect {
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
        },
    )
}

impl EngineRuntime {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::UnboundedReceiver<EngineCommand>,
        mut int_rx: mpsc::UnboundedReceiver<InternalEvent>,
    ) {
        let mut active_pairing: Option<ActivePairing> = None;
        let idle_period = std::time::Duration::from_secs(1);
        let mut gamepad_idle_tick =
            tokio::time::interval_at(tokio::time::Instant::now() + idle_period, idle_period);
        gamepad_idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            if let Some(pair) = active_pairing.take() {
                let ep = self.endpoint.clone();
                let sas = pair.sas_code.clone();
                let caps = pair.granted_caps;
                let mut pair_fut = Box::pin(ep.accept_pairing_once(sas, caps));
                loop {
                    tokio::select! {
                        res = &mut pair_fut => {
                            match res {
                                Ok(fp) => self.record_paired_peer(fp, None, caps),
                                Err(err) => {
                                    let _ = self.ev_tx.send(EngineEvent::Error(format!("Pairing failed: {err}")));
                                }
                            }
                            break;
                        }
                        Some(cmd) = cmd_rx.recv() => {
                            if matches!(cmd, EngineCommand::Shutdown) {
                                self.phase4.shutdown_all().await;
                                return;
                            }
                            if matches!(cmd, EngineCommand::CancelPairingHost) {
                                break;
                            }
                            self.handle_command(cmd, &mut active_pairing).await;
                        }
                        Some(int) = int_rx.recv() => self.handle_internal(int).await,
                        _ = gamepad_idle_tick.tick() => {
                            self.phase2.sweep_idle_gamepads();
                        }
                    }
                }
                continue;
            }

            let ep = self.endpoint.clone();
            let mut accept_fut = Box::pin(ep.accept_pinned_session());
            while active_pairing.is_none() {
                tokio::select! {
                    res = &mut accept_fut => {
                        self.handle_internal(InternalEvent::AcceptedPinned(res)).await;
                        accept_fut = Box::pin(ep.accept_pinned_session());
                    }
                    Some(cmd) = cmd_rx.recv() => {
                        if matches!(cmd, EngineCommand::Shutdown) {
                            self.phase4.shutdown_all().await;
                            return;
                        }
                        self.handle_command(cmd, &mut active_pairing).await;
                    }
                    Some(int) = int_rx.recv() => self.handle_internal(int).await,
                    _ = gamepad_idle_tick.tick() => {
                        self.phase2.sweep_idle_gamepads();
                    }
                    Ok((ann, from)) = recv_discovery(self.discovery.as_ref()) => {
                        if ann.fingerprint != self.identity.fingerprint() {
                            self.discovered_os.insert(ann.fingerprint, ann.os);
                            let _ = self.ev_tx.send(EngineEvent::PeerDiscovered(DiscoveredPeer {
                                device_id: ann.device_id,
                                device_name: ann.device_name,
                                os: ann.os,
                                addr: SocketAddr::new(from.ip(), ann.quic_port),
                                fingerprint: ann.fingerprint,
                            }));
                        }
                    }
                }
            }
        }
    }

    async fn handle_command(
        &mut self,
        cmd: EngineCommand,
        active_pairing: &mut Option<ActivePairing>,
    ) {
        match cmd {
            EngineCommand::StartPairingHost { granted_caps } => {
                if let Ok(sas_code) = generate_sas_code() {
                    let qr_uri = build_pair_qr(&self.identity, &self.endpoint, &sas_code);
                    let _ = self.ev_tx.send(EngineEvent::PairingHostReady {
                        sas_code: sas_code.clone(),
                        qr_uri,
                    });
                    *active_pairing = Some(ActivePairing {
                        sas_code,
                        granted_caps,
                    });
                }
            }
            EngineCommand::CancelPairingHost | EngineCommand::Shutdown => {}
            EngineCommand::PairWithPeer {
                addr,
                sas_code,
                requested_caps,
            } => self.run_pair_with(addr, sas_code, requested_caps).await,
            EngineCommand::ConnectPeer { peer_fp, addr } => {
                self.run_connect_peer(peer_fp, addr).await;
            }
            EngineCommand::DisconnectPeer { peer_fp } => {
                self.teardown_disconnected_peer(peer_fp).await;
                let _ = self.ev_tx.send(EngineEvent::SessionDisconnected(peer_fp));
            }
            EngineCommand::UpdatePeerCaps { peer_fp, caps } => {
                self.update_peer_caps(peer_fp, caps).await;
            }
            EngineCommand::SetPeerAutoAcceptFiles {
                peer_fp,
                auto_accept,
            } => {
                if let Some(peer) = self.store.peer_mut(&peer_fp) {
                    peer.auto_accept_files = auto_accept;
                    let _ = self.store.save();
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::PeersUpdated(self.store.peers()));
                }
            }
            EngineCommand::ForgetPeer { peer_fp } => self.forget_peer(peer_fp).await,
            EngineCommand::SendClipboardText { text } => self.send_clipboard_text(&text).await,
            EngineCommand::SendFiles {
                peer_fp,
                paths,
                shelf_only,
            } => self.start_send_files(peer_fp, paths, shelf_only).await,
            EngineCommand::RespondFileOffer {
                transfer_id,
                accept,
                always_auto_accept,
            } => {
                self.respond_file_offer(transfer_id, accept, always_auto_accept)
                    .await;
            }
            EngineCommand::DockPeerMonitor { placement } => self.layout.dock_peer(placement),
            EngineCommand::SendKvmReliable { peer_fp, event } => {
                self.send_kvm_reliable(peer_fp, event).await;
            }
            EngineCommand::SendKvmPointerDelta {
                peer_fp,
                session_epoch,
                seq,
                total_dx,
                total_dy,
            } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_datagram(&KvmDatagram::PointerRunningTotal {
                        session_epoch,
                        seq,
                        total_dx,
                        total_dy,
                    });
                }
            }
            EngineCommand::SaveConfig(new_cfg) => {
                let allow_term = new_cfg.allow_incoming_terminal.is_enabled();
                self.persistent_clipboard.set_ttl(new_cfg.clipboard_ttl);
                self.store.config = *new_cfg;
                let _ = self.store.save();
                self.phase2.terminal_host.set_allow_incoming(allow_term);
                self.phase2.emit_terminal_state(&self.ev_tx);
            }
            EngineCommand::SendNotification {
                app_name,
                title,
                body,
            } => self.send_notification_envelope(app_name, title, body).await,
            EngineCommand::SendDropText { target_peer, text } => {
                self.send_drop_text(target_peer, text).await;
            }
            EngineCommand::DeleteDropItem { id } => self.delete_drop_item(id).await,
            EngineCommand::BroadcastDiscovery => self.broadcast_discovery().await,
            other => self.handle_phase2_command(other).await,
        }
    }

    async fn handle_phase2_command(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SetAllowIncomingTerminal(on) => {
                self.store.config.allow_incoming_terminal = AllowIncomingTerminal(on);
                let _ = self.store.save();
                self.phase2.terminal_host.set_allow_incoming(on);
                self.phase2.emit_terminal_state(&self.ev_tx);
            }
            EngineCommand::TerminateHostedTerminals => {
                self.phase2.terminal_host.close_all();
                self.phase2.emit_terminal_state(&self.ev_tx);
            }
            EngineCommand::TerminalOpen {
                peer_fp,
                cols,
                rows,
            } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .terminal_open(peer_fp, cols, rows, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::TerminalInput { session_id, bytes } => {
                self.phase2
                    .terminal_input(session_id, &bytes, &self.sessions, &self.ev_tx)
                    .await;
            }
            EngineCommand::TerminalResize {
                session_id,
                cols,
                rows,
            } => {
                self.phase2
                    .terminal_resize(session_id, cols, rows, &self.sessions, &self.ev_tx)
                    .await;
            }
            EngineCommand::TerminalClose { session_id } => {
                self.phase2
                    .terminal_close(session_id, &self.sessions, &self.ev_tx)
                    .await;
            }
            other => self.handle_phase2_storage_media(other).await,
        }
    }

    async fn handle_phase2_storage_media(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::DriveAddFolder {
                path,
                name,
                read_only,
            } => {
                self.phase2
                    .drive_mutate(
                        DriveOp::Add {
                            path,
                            name,
                            read_only,
                        },
                        &self.ev_tx,
                    )
                    .await;
            }
            EngineCommand::DriveMirrorFolder { meta, path } => {
                self.phase2
                    .drive_mutate(DriveOp::Mirror { meta, path }, &self.ev_tx)
                    .await;
            }
            EngineCommand::DriveRemoveFolder { folder_id } => {
                self.phase2
                    .drive_mutate(DriveOp::Remove(folder_id), &self.ev_tx)
                    .await;
            }
            EngineCommand::DriveSetReadOnly {
                folder_id,
                read_only,
            } => {
                self.phase2
                    .drive_mutate(DriveOp::SetReadOnly(folder_id, read_only), &self.ev_tx)
                    .await;
            }
            EngineCommand::DriveDismissConflict {
                folder_id,
                conflict_copy_path,
            } => {
                self.phase2
                    .drive_mutate(
                        DriveOp::DismissConflict(folder_id, conflict_copy_path),
                        &self.ev_tx,
                    )
                    .await;
            }
            EngineCommand::DriveRescan => {
                self.phase2.drive_mutate(DriveOp::Rescan, &self.ev_tx).await;
            }
            EngineCommand::DriveSyncPeer { peer_fp } => {
                self.trigger_drive_sync_peer(peer_fp);
            }
            other => self.handle_phase2_mount(other).await,
        }
    }

    fn trigger_drive_sync_peer(&mut self, peer_fp: CertFingerprint) {
        let sess = self.sessions.get(&peer_fp).cloned();
        let paired = self.store.pinned_fingerprint_set();
        let granted = self
            .store
            .peer(&peer_fp)
            .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
        self.phase2
            .drive_sync_peer(peer_fp, &paired, granted, sess, &self.int_tx, &self.ev_tx);
    }

    async fn handle_phase2_mount(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::MountStartHost {
                folder_id,
                protocol,
                read_only,
            } => {
                let lo = self
                    .endpoint
                    .local_addr()
                    .is_ok_and(|a| a.ip().is_loopback());
                self.phase2
                    .mount_start_host(
                        folder_id,
                        protocol,
                        read_only,
                        lo,
                        &self.sessions,
                        &self.ev_tx,
                    )
                    .await;
            }
            EngineCommand::MountStopHost => {
                self.phase2
                    .mount_stop_host(&self.sessions, &self.ev_tx)
                    .await;
            }
            EngineCommand::MountExpectOffer { peer_fp } => {
                let paired = self.store.pinned_fingerprint_set();
                let _ = self.phase2.mount_registry.expect_offer_from(
                    &paired,
                    peer_fp,
                    std::time::Instant::now(),
                );
            }
            other => self.handle_phase2_av_screen(other).await,
        }
    }

    async fn handle_phase2_av_screen(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::ScreenStartMirror { peer_fp, start } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .screen_start_mirror(peer_fp, start, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::ScreenStopMirror { peer_fp, stream_id } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .screen_stop_mirror(peer_fp, stream_id, sess.as_ref())
                    .await;
            }
            EngineCommand::ScreenAnnotate {
                peer_fp,
                stream_id,
                action,
            } => {
                EnginePhase2::screen_annotate(peer_fp, stream_id, action, &self.sessions).await;
            }
            EngineCommand::ShareApplyVirtualDisplay(cfg) => {
                self.phase2
                    .apply_local_virtual_display(LocalDisplayOp::Apply(cfg), &self.ev_tx)
                    .await;
            }
            EngineCommand::ShareRemoveVirtualDisplay(id) => {
                self.phase2
                    .apply_local_virtual_display(LocalDisplayOp::Remove(id), &self.ev_tx)
                    .await;
            }
            EngineCommand::ShareSetExtended(on) => {
                self.phase2
                    .apply_local_virtual_display(LocalDisplayOp::SetExtended(on), &self.ev_tx)
                    .await;
            }
            EngineCommand::ShareStartMonitor {
                peer_fp,
                monitor_id,
            } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                let granted = self
                    .store
                    .peer(&peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
                self.phase2
                    .share_start_monitor(peer_fp, monitor_id, granted, sess, &self.ev_tx);
            }
            EngineCommand::ShareStopMonitor { peer_fp } => {
                self.phase2.share_stop_monitor(peer_fp);
            }
            EngineCommand::AppsRequestWindows { peer_fp } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .apps_request(peer_fp, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::AppsMoveWindow { peer_fp, cmd } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .apps_move(peer_fp, cmd, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            other => self.handle_phase2_media(other).await,
        }
    }

    async fn handle_phase2_media(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::AudioSetStream {
                peer_fp,
                is_output,
                enabled,
                device_id,
            } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .audio_set_stream(is_output, enabled, device_id, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::AudioRemoteMixer { peer_fp, cmd } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::MixerUpdate(cmd)).await;
                }
            }
            EngineCommand::AudioRemoteMpris { peer_fp, cmd } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::MprisControl(cmd)).await;
                }
            }
            EngineCommand::CameraRequestRemote { peer_fp, control } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .camera_request_remote(peer_fp, control, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::GamepadSendDatagram { peer_fp, dgram } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_datagram(&dgram);
                }
            }
            other => self.handle_phase25_command(other).await,
        }
    }

    async fn handle_phase25_command(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SendClipboardPng { png_bytes } => {
                self.send_clipboard_png(png_bytes).await;
            }
            EngineCommand::ClearPersistentClipboardHistory => {
                if let Err(err) = self.persistent_clipboard.clear() {
                    let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
                } else {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::ClipboardHistoryLoaded(Vec::new()));
                }
            }
            EngineCommand::SendOverviewAction { peer_fp, action } => {
                if let Err(err) = action.validate() {
                    let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
                    return;
                }
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::OverviewAction(action)).await;
                }
            }
            EngineCommand::BroadcastBattery(battery) => {
                if battery.validate().is_ok() {
                    let env = Envelope::PeerBattery(battery);
                    for (fp, sess) in &self.sessions {
                        if self.store.peer(fp).is_some() {
                            let _ = sess.send_control(&env).await;
                        }
                    }
                }
            }
            EngineCommand::SendPortalReturnPolicy { peer_fp, mode } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::PortalReturnPolicy(mode)).await;
                }
            }
            EngineCommand::SendTrackpadGesture { peer_fp, gesture } => {
                if gesture.validate().is_ok()
                    && let Some(sess) = self.sessions.get(&peer_fp)
                {
                    let _ = sess.send_control(&Envelope::TrackpadGesture(gesture)).await;
                }
            }
            EngineCommand::SendMediaKey { peer_fp, action } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::MediaKey(action)).await;
                }
            }
            EngineCommand::SendEdgeDragTransfer { peer_fp, transfer } => {
                if let Err(err) = transfer.validate() {
                    let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
                    return;
                }
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess
                        .send_control(&Envelope::EdgeDragTransfer(transfer))
                        .await;
                }
            }
            other => self.handle_phase25_notif_diag(other).await,
        }
    }

    async fn handle_phase25_notif_diag(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::InvokeNotificationAction {
                peer_fp,
                notification_id,
                action_id,
            } => {
                let invoke = NotificationActionInvoke {
                    notification_id,
                    action_id,
                };
                if invoke.validate().is_ok()
                    && let Some(sess) = self.sessions.get(&peer_fp)
                {
                    let _ = sess
                        .send_control(&Envelope::NotificationActionInvoke(invoke))
                        .await;
                }
            }
            EngineCommand::SendNotificationInlineReply {
                peer_fp,
                notification_id,
                action_id,
                reply_text,
            } => {
                let reply = NotificationInlineReply {
                    notification_id,
                    action_id,
                    reply_text,
                };
                if let Err(err) = reply.validate() {
                    let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
                    return;
                }
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess
                        .send_control(&Envelope::NotificationInlineReply(reply))
                        .await;
                }
            }
            EngineCommand::SendNotificationProgress { peer_fp, update } => {
                if update.validate().is_err() {
                    return;
                }
                let env = Envelope::NotificationProgressUpdate(update);
                match peer_fp {
                    Some(fp) => {
                        if let Some(sess) = self.sessions.get(&fp) {
                            let _ = sess.send_control(&env).await;
                        }
                    }
                    None => {
                        for (fp, sess) in &self.sessions {
                            if self
                                .store
                                .peer(fp)
                                .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard))
                            {
                                let _ = sess.send_control(&env).await;
                            }
                        }
                    }
                }
            }
            other => self.handle_phase25_diag(other).await,
        }
    }

    async fn handle_phase25_diag(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SendStylusInput {
                peer_fp,
                sample,
                use_datagram,
            } => {
                if sample.validate().is_err() {
                    return;
                }
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    if use_datagram {
                        self.stylus_seq = self.stylus_seq.saturating_add(1);
                        let _ = sess.send_datagram(&KvmDatagram::StylusInput {
                            seq: self.stylus_seq,
                            sample,
                        });
                    } else {
                        let _ = sess.send_control(&Envelope::StylusInput(sample)).await;
                    }
                }
            }
            EngineCommand::AttachOffNetTransport(session) => {
                let fp = session.info().peer_fingerprint;
                if !self.store.pinned_fingerprint_set().contains(&fp) {
                    let _ = self.ev_tx.send(EngineEvent::Error(
                        "Rejected unpinned off-net transport session.".into(),
                    ));
                    return;
                }
                self.attach_peer_session(session, Some(fp));
            }
            EngineCommand::RefreshEnginesStatus => {
                self.refresh_engines_status(true).await;
            }
            EngineCommand::RequestDebugTelemetry { peer_fp } => {
                self.refresh_engines_status(false).await;
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let snap = self.engines_status.to_snapshot(
                        sess.transport_kind(),
                        sess.rtt_ms(),
                        sess.rejected_frames_count(),
                        Vec::new(),
                    );
                    let _ = sess.send_control(&Envelope::DebugTelemetry(snap)).await;
                }
            }
            EngineCommand::SetScreenStreamQuality { peer_fp, config } => {
                if let Err(err) = config.validate() {
                    let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
                    return;
                }
                let negotiated = negotiate_stream_codec(&config).unwrap_or(VideoCodec::RawRgba8);
                self.engines_status.video_codec = negotiated;
                let _ = self.ev_tx.send(EngineEvent::EnginesStatusUpdated(
                    self.engines_status.clone(),
                ));
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .screen_set_video_quality(peer_fp, config, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::RequestVideoKeyframe { peer_fp, stream_id } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess
                        .send_control(&Envelope::VideoKeyframeRequest(VideoKeyframeRequest {
                            stream_id,
                            reason_seq: 0,
                        }))
                        .await;
                }
            }
            other => {
                let remaining = {
                    let mut ctx4 = phase4_ctx!(self);
                    self.phase4.handle_command(&mut ctx4, other).await
                };
                if let Some(rem) = remaining {
                    let mut ctx = crate::engine_phase3::PhoneDispatchCtx {
                        store: &mut self.store,
                        phone: &mut self.phone,
                        drivers: &self.drivers,
                        sessions: &self.sessions,
                        ev_tx: &self.ev_tx,
                    };
                    crate::engine_phase3::handle_command(&mut ctx, rem).await;
                }
            }
        }
    }

    async fn refresh_engines_status(&mut self, refresh_video: bool) {
        let (ble_gatt, wifi_direct) = self.drivers.transport_probe.probe_offnet_async().await;
        self.engines_status.ble_gatt = ble_gatt;
        self.engines_status.wifi_direct = wifi_direct;
        self.apply_active_offnet_flags();
        if refresh_video {
            let (video_codec, video_backend) = self.drivers.transport_probe.active_video_backend();
            self.engines_status.video_codec = video_codec;
            self.engines_status.video_backend = video_backend;
        }
        let _ = self.ev_tx.send(EngineEvent::EnginesStatusUpdated(
            self.engines_status.clone(),
        ));
    }

    fn apply_active_offnet_flags(&mut self) {
        if self
            .sessions
            .values()
            .any(|s| s.transport_kind() == TransportKind::BleGatt)
        {
            self.engines_status.ble_gatt = EngineAvailability::Active;
        }
        if self
            .sessions
            .values()
            .any(|s| s.transport_kind() == TransportKind::WifiDirect)
        {
            self.engines_status.wifi_direct = EngineAvailability::Active;
        }
    }

    async fn teardown_disconnected_peer(&mut self, peer_fp: CertFingerprint) {
        self.sessions.remove(&peer_fp);
        self.phase2.on_peer_disconnected(peer_fp).await;
        self.phase4.on_peer_disconnected(peer_fp);
        {
            let mut ctx = crate::engine_phase3::PhoneDispatchCtx {
                store: &mut self.store,
                phone: &mut self.phone,
                drivers: &self.drivers,
                sessions: &self.sessions,
                ev_tx: &self.ev_tx,
            };
            crate::engine_phase3::on_disconnected(&mut ctx, peer_fp).await;
        }
        self.drivers.deep_actions.revoke_or_disconnect_stylus();
        self.refresh_engines_status(false).await;
    }

    async fn forget_peer(&mut self, peer_fp: CertFingerprint) {
        self.teardown_disconnected_peer(peer_fp).await;
        self.phase4.on_peer_forgotten(peer_fp);
        self.store.remove_peer(&peer_fp);
        if let Ok(mut pins) = self.pinned_peers.write() {
            pins.remove(&peer_fp);
        }
        let _ = self.store.save();
        let _ = self
            .ev_tx
            .send(EngineEvent::PeersUpdated(self.store.peers()));
    }

    async fn run_pair_with(
        &mut self,
        addr: SocketAddr,
        sas_code: String,
        requested_caps: CapabilitySet,
    ) {
        match self
            .endpoint
            .pair_with(addr, sas_code, requested_caps)
            .await
        {
            Ok(fp) => self.record_paired_peer(fp, Some(addr), requested_caps),
            Err(err) => {
                let _ = self
                    .ev_tx
                    .send(EngineEvent::Error(format!("Pairing failed: {err}")));
            }
        }
    }

    async fn run_connect_peer(&mut self, peer_fp: CertFingerprint, addr: SocketAddr) {
        match self.endpoint.connect_pinned(addr).await {
            Ok(session) => self.attach_session(session, Some(peer_fp)),
            Err(err) => {
                let _ = self
                    .ev_tx
                    .send(EngineEvent::Error(format!("Connect failed: {err}")));
            }
        }
    }

    async fn update_peer_caps(&mut self, peer_fp: CertFingerprint, caps: CapabilitySet) {
        let prev_caps = self
            .store
            .peer(&peer_fp)
            .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
        if let Some(peer) = self.store.peer_mut(&peer_fp) {
            peer.granted_caps = caps;
            let _ = self.store.save();
            let _ = self
                .ev_tx
                .send(EngineEvent::PeersUpdated(self.store.peers()));
        }
        if !caps.contains(Capability::Kvm) {
            self.drivers.deep_actions.revoke_or_disconnect_stylus();
        }
        self.phase2
            .on_peer_caps_updated(peer_fp, caps, &self.ev_tx)
            .await;
        {
            let mut ctx = crate::engine_phase3::PhoneDispatchCtx {
                store: &mut self.store,
                phone: &mut self.phone,
                drivers: &self.drivers,
                sessions: &self.sessions,
                ev_tx: &self.ev_tx,
            };
            crate::engine_phase3::on_caps_updated(&mut ctx, peer_fp, prev_caps, caps).await;
        }
        self.phase4
            .on_caps_updated(&self.store.peers(), peer_fp, prev_caps, caps, &self.ev_tx)
            .await;
        if let Some(sess) = self.sessions.get(&peer_fp) {
            let _ = sess
                .send_control(&Envelope::CapabilityUpdate {
                    granted_to_peer: caps,
                })
                .await;
        }
    }

    async fn send_clipboard_text(&mut self, text: &str) {
        if let Some((seq, hash, payload)) = self.clipboard.prepare_outbound_text(text) {
            if self.store.config.persistent_clipboard_enabled {
                let _ = self.persistent_clipboard.record_text(
                    text,
                    false,
                    ClipboardPrivacyHint::Normal,
                    now_secs(),
                );
            }
            let env = Envelope::ClipText {
                seq,
                blake3_hash: hash,
                text: payload,
            };
            for (fp, sess) in &self.sessions {
                let allowed = self
                    .store
                    .peer(fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed {
                    let _ = sess.send_control(&env).await;
                }
            }
        }
    }

    async fn send_clipboard_png(&mut self, png_bytes: Vec<u8>) {
        match self.clipboard.prepare_outbound_png(png_bytes.clone()) {
            Ok(Some((seq, width, height, blake3_hash, chunks))) => {
                if self.store.config.persistent_clipboard_enabled {
                    let _ = self.persistent_clipboard.record_png(
                        width,
                        height,
                        &png_bytes,
                        false,
                        ClipboardPrivacyHint::Normal,
                        now_secs(),
                    );
                }
                let png_len = u32::try_from(png_bytes.len()).unwrap_or(u32::MAX);
                let meta = Envelope::ClipImageMeta {
                    seq,
                    width,
                    height,
                    png_len,
                    blake3_hash,
                };
                for (fp, sess) in &self.sessions {
                    let allowed = self
                        .store
                        .peer(fp)
                        .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                    if !allowed {
                        continue;
                    }
                    let _ = sess.send_control(&meta).await;
                    for chunk in &chunks {
                        let _ = sess
                            .send_control(&Envelope::ClipboardPngChunk(chunk.clone()))
                            .await;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
            }
        }
    }

    async fn send_kvm_reliable(&mut self, peer_fp: CertFingerprint, mut event: KvmReliableEvent) {
        if let Some(sess) = self.sessions.get(&peer_fp) {
            if let KvmReliableEvent::Key {
                scancode, pressed, ..
            } = &mut event
            {
                let mapped =
                    self.mod_mapper
                        .map_key(*scancode, *pressed, &self.store.config.keyboard);
                *scancode = mapped;
                self.modifier_guard.observe_key(mapped, *pressed);
            }
            let _ = sess.send_control(&Envelope::Kvm(event)).await;
        }
    }

    async fn send_notification_envelope(&mut self, app_name: String, title: String, body: String) {
        let id = Uuid::new_v4();
        if self.store.config.across_devices_notifications {
            let mut ctx4 = phase4_ctx!(self);
            let _ = self
                .phase4
                .handle_command(
                    &mut ctx4,
                    EngineCommand::SendMeshNotificationRelay {
                        id,
                        app_name,
                        title,
                        body,
                    },
                )
                .await;
            return;
        }
        let env = Envelope::Notification {
            id,
            app_name,
            title,
            body,
            timestamp_ms: now_millis(),
        };
        for (fp, sess) in &self.sessions {
            let allowed = self
                .store
                .peer(fp)
                .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
            if allowed {
                let _ = sess.send_control(&env).await;
            }
        }
    }

    async fn send_drop_text(&mut self, target_peer: Option<CertFingerprint>, text: String) {
        let id = Uuid::new_v4();
        let timestamp_ms = now_millis();
        let item = DropItem {
            id,
            from_name: self.store.config.device_name.clone(),
            text: text.clone(),
            timestamp_ms,
            from_local: true,
        };
        if let Err(err) = self.drop_room.insert(item) {
            let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
            return;
        }
        let _ = self
            .ev_tx
            .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));

        let env = Envelope::DropEntry {
            id,
            from_name: self.store.config.device_name.clone(),
            text,
            timestamp_ms,
        };
        for (fp, sess) in &self.sessions {
            if let Some(only) = target_peer
                && *fp != only
            {
                continue;
            }
            let allowed = self
                .store
                .peer(fp)
                .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
            if allowed {
                let _ = sess.send_control(&env).await;
            }
        }
    }

    async fn delete_drop_item(&mut self, id: Uuid) {
        if let Ok(true) = self.drop_room.delete(id) {
            let _ = self
                .ev_tx
                .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));
            let env = Envelope::DropDelete { id };
            for (fp, sess) in &self.sessions {
                let allowed = self
                    .store
                    .peer(fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed {
                    let _ = sess.send_control(&env).await;
                }
            }
        }
    }

    async fn broadcast_discovery(&self) {
        if let Some(sock) = &self.discovery
            && let Ok(qaddr) = self.endpoint.local_addr()
        {
            let ann = DiscoveryAnnouncement {
                device_id: self.identity.device_id(),
                device_name: self.store.config.device_name.clone(),
                os: current_peer_os(),
                quic_port: qaddr.port(),
                fingerprint: self.identity.fingerprint(),
            };
            let target = SocketAddr::new(
                IpAddr::V4(Ipv4Addr::BROADCAST),
                self.store.config.discovery_port,
            );
            let _ = sock.send_to(&ann, target).await;
        }
    }

    async fn handle_internal(&mut self, event: InternalEvent) {
        match event {
            InternalEvent::AcceptedPinned(Ok(sess)) => self.attach_session(sess, None),
            InternalEvent::AcceptedPinned(Err(err)) => {
                tracing::debug!("pinned accept error: {err}");
            }
            InternalEvent::SessionClosed { peer_fp } => {
                self.teardown_disconnected_peer(peer_fp).await;
                self.mod_mapper.clear();
                if let Some(release) = self.modifier_guard.release_all_event() {
                    let _ = self.ev_tx.send(EngineEvent::KvmReceived {
                        peer_fp,
                        event: release,
                    });
                }
                let _ = self.ev_tx.send(EngineEvent::SessionDisconnected(peer_fp));
            }
            InternalEvent::DatagramInbound { peer_fp, dgram } => {
                let granted = self
                    .store
                    .peer(&peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
                if granted.contains(Capability::Kvm) {
                    if let KvmDatagram::StylusInput { sample, .. } = dgram {
                        let _ = self.drivers.deep_actions.on_stylus(&sample);
                        let _ = self
                            .ev_tx
                            .send(EngineEvent::StylusReceived { peer_fp, sample });
                        return;
                    }
                    let filter = self.datagram_filter.entry(peer_fp).or_default();
                    if let Some((dx, dy)) = filter.apply(&dgram) {
                        let _ =
                            self.ev_tx
                                .send(EngineEvent::KvmPointerReceived { peer_fp, dx, dy });
                    }
                    self.phase2
                        .handle_gamepad_datagram(peer_fp, granted, &dgram);
                }
            }
            InternalEvent::SessionInbound { peer_fp, envelope } => {
                self.dispatch_inbound_envelope(peer_fp, envelope).await;
            }
            InternalEvent::FileReceived(Ok((transfer_id, peer_fp, dest_path))) => {
                let _ = self.ev_tx.send(EngineEvent::FileTransferCompleted {
                    transfer_id,
                    peer_fp,
                    dest_path,
                });
            }
            InternalEvent::FileReceived(Err(err)) => {
                let _ = self.ev_tx.send(EngineEvent::Error(err));
            }
            InternalEvent::DriveSyncFinished { peer_fp, result } => {
                if self
                    .phase2
                    .on_drive_sync_finished(peer_fp, result, &self.ev_tx)
                {
                    self.trigger_drive_sync_peer(peer_fp);
                }
            }
            InternalEvent::Phase4(ev) => {
                let mut ctx4 = phase4_ctx!(self);
                self.phase4.handle_internal(&mut ctx4, ev);
            }
        }
    }

    async fn dispatch_inbound_envelope(&mut self, peer_fp: CertFingerprint, env: Envelope) {
        match env {
            Envelope::ClipText {
                blake3_hash, text, ..
            } => self.handle_inbound_clipboard_text(peer_fp, blake3_hash, &text),
            Envelope::ClipImageMeta {
                seq,
                width,
                height,
                png_len,
                blake3_hash,
            } => {
                let allowed = self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed {
                    self.clipboard.accept_inbound_png_meta(
                        peer_fp,
                        seq,
                        width,
                        height,
                        png_len,
                        blake3_hash,
                    );
                }
            }
            Envelope::ClipboardPngChunk(chunk) => {
                self.handle_inbound_clipboard_png_chunk(peer_fp, chunk);
            }
            Envelope::Kvm(event) => {
                let allowed = self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Kvm));
                if allowed {
                    let _ = self.ev_tx.send(EngineEvent::KvmReceived { peer_fp, event });
                }
            }
            Envelope::FileOffer {
                transfer_id, files, ..
            } => {
                self.handle_incoming_file_offer(peer_fp, transfer_id, files)
                    .await;
            }
            Envelope::FileDecision {
                transfer_id,
                accepted,
            } => self.handle_file_decision(peer_fp, transfer_id, accepted),
            Envelope::Notification {
                id,
                app_name,
                title,
                body,
                timestamp_ms,
            } => {
                self.handle_inbound_notification(peer_fp, id, app_name, title, body, timestamp_ms);
            }
            Envelope::DropEntry {
                id,
                from_name,
                text,
                timestamp_ms,
            } => {
                self.handle_inbound_drop(peer_fp, id, from_name, text, timestamp_ms);
            }
            Envelope::DropDelete { id } => {
                let allowed = self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed && self.drop_room.delete(id).unwrap_or(false) {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));
                }
            }
            other => self.dispatch_remaining_inbound(peer_fp, other).await,
        }
    }

    async fn dispatch_remaining_inbound(&mut self, peer_fp: CertFingerprint, other: Envelope) {
        let Some(remaining) = self.dispatch_inbound_phase25(peer_fp, other) else {
            return;
        };
        let after_phone = {
            let mut ctx = crate::engine_phase3::PhoneDispatchCtx {
                store: &mut self.store,
                phone: &mut self.phone,
                drivers: &self.drivers,
                sessions: &self.sessions,
                ev_tx: &self.ev_tx,
            };
            crate::engine_phase3::dispatch_inbound(&mut ctx, peer_fp, remaining).await
        };
        let Some(after_phone) = after_phone else {
            return;
        };
        let after_phase4 = {
            let mut ctx4 = phase4_ctx!(self);
            self.phase4
                .dispatch_inbound(&mut ctx4, peer_fp, after_phone)
                .await
        };
        let Some(rem) = after_phase4 else {
            return;
        };
        let granted = self
            .store
            .peer(&peer_fp)
            .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
        let paired_set = self.store.pinned_fingerprint_set();
        let sess = self.sessions.get(&peer_fp).cloned();
        self.phase2
            .dispatch_inbound(
                peer_fp,
                granted,
                &paired_set,
                rem,
                sess,
                &self.int_tx,
                &self.ev_tx,
            )
            .await;
    }

    fn handle_inbound_clipboard_text(
        &mut self,
        peer_fp: CertFingerprint,
        blake3_hash: [u8; 32],
        text: &str,
    ) {
        let allowed = self
            .store
            .peer(&peer_fp)
            .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
        if allowed
            && self.clipboard.accept_inbound_text(blake3_hash, text)
            && let Some(entry) = self.clipboard.history().front().cloned()
        {
            if self.store.config.persistent_clipboard_enabled {
                let _ = self.persistent_clipboard.record_text(
                    &entry.text,
                    true,
                    ClipboardPrivacyHint::Normal,
                    now_secs(),
                );
            }
            let _ = self.ev_tx.send(EngineEvent::ClipboardUpdated(entry));
        }
    }

    fn handle_inbound_clipboard_png_chunk(
        &mut self,
        peer_fp: CertFingerprint,
        chunk: konnext_proto::desktop_deep::ClipboardPngChunk,
    ) {
        let allowed = self
            .store
            .peer(&peer_fp)
            .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
        if !allowed {
            return;
        }
        match self.clipboard.accept_inbound_png_chunk(peer_fp, chunk) {
            Ok(Some(entry)) => {
                if self.store.config.persistent_clipboard_enabled
                    && let Some(img) = &entry.image_png
                {
                    let _ = self.persistent_clipboard.record_png(
                        img.width,
                        img.height,
                        &img.png_bytes,
                        true,
                        ClipboardPrivacyHint::Normal,
                        now_secs(),
                    );
                }
                let _ = self.ev_tx.send(EngineEvent::ClipboardUpdated(entry));
            }
            Ok(None) => {}
            Err(err) => {
                let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
            }
        }
    }

    fn dispatch_inbound_phase25(
        &mut self,
        peer_fp: CertFingerprint,
        env: Envelope,
    ) -> Option<Envelope> {
        let has_cap = |cap: Capability| {
            self.store
                .peer(&peer_fp)
                .is_some_and(|p| p.granted_caps.contains(cap))
        };
        match env {
            Envelope::OverviewAction(action) => {
                self.handle_inbound_overview_action(peer_fp, action);
                None
            }
            Envelope::PeerBattery(battery) => {
                if self.store.peer(&peer_fp).is_some() && battery.validate().is_ok() {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::PeerBatteryUpdated { peer_fp, battery });
                }
                None
            }
            Envelope::PortalReturnPolicy(mode) => {
                if has_cap(Capability::Kvm) {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::PortalReturnPolicyUpdated { peer_fp, mode });
                }
                None
            }
            Envelope::TrackpadGesture(gesture) => {
                if has_cap(Capability::Kvm) {
                    let _ = self.drivers.deep_actions.on_trackpad_gesture(gesture);
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::TrackpadGestureReceived { peer_fp, gesture });
                }
                None
            }
            Envelope::MediaKey(action) => {
                if has_cap(Capability::Kvm) {
                    let _ = self.drivers.deep_actions.on_media_key(action);
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::MediaKeyReceived { peer_fp, action });
                }
                None
            }
            Envelope::EdgeDragTransfer(transfer) => {
                if has_cap(transfer.required_capability()) {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::EdgeDragTransferReceived { peer_fp, transfer });
                }
                None
            }
            other => self.dispatch_inbound_notif_diag(peer_fp, other),
        }
    }

    fn dispatch_inbound_notif_diag(
        &mut self,
        peer_fp: CertFingerprint,
        env: Envelope,
    ) -> Option<Envelope> {
        let has_cap = |cap: Capability| {
            self.store
                .peer(&peer_fp)
                .is_some_and(|p| p.granted_caps.contains(cap))
        };
        match env {
            Envelope::NotificationActionInvoke(invoke) => {
                if has_cap(Capability::Kvm) {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::NotificationActionReceived { peer_fp, invoke });
                }
                None
            }
            Envelope::NotificationInlineReply(reply) => {
                if has_cap(Capability::Kvm) {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::NotificationReplyReceived { peer_fp, reply });
                }
                None
            }
            Envelope::NotificationProgressUpdate(update) => {
                if self.store.peer(&peer_fp).is_some() {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::NotificationProgressUpdated { peer_fp, update });
                }
                None
            }
            Envelope::StylusInput(sample) => {
                if has_cap(Capability::Kvm) {
                    let _ = self.drivers.deep_actions.on_stylus(&sample);
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::StylusReceived { peer_fp, sample });
                }
                None
            }
            Envelope::DebugTelemetry(mut snapshot) => {
                if self.store.peer(&peer_fp).is_some() && snapshot.validate().is_ok() {
                    for line in &mut snapshot.lines {
                        line.message = redact_diagnostics(&line.message);
                    }
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::DebugTelemetryReceived { peer_fp, snapshot });
                }
                None
            }
            Envelope::VideoStreamStart(config) => {
                if has_cap(Capability::Screen) {
                    let negotiated =
                        negotiate_stream_codec(&config).unwrap_or(VideoCodec::RawRgba8);
                    self.engines_status.video_codec = negotiated;
                    let _ = self.ev_tx.send(EngineEvent::EnginesStatusUpdated(
                        self.engines_status.clone(),
                    ));
                    return Some(Envelope::VideoStreamStart(config));
                }
                None
            }
            other => Some(other),
        }
    }

    fn handle_inbound_notification(
        &self,
        peer_fp: CertFingerprint,
        id: Uuid,
        app_name: String,
        title: String,
        body: String,
        timestamp_ms: u64,
    ) {
        let Some(peer) = self.store.peer(&peer_fp).cloned() else {
            return;
        };
        if !peer.granted_caps.contains(Capability::Clipboard) {
            return;
        }
        let delivery = evaluate_notification(
            &app_name,
            &self.store.config.notif_rules,
            self.store.config.quiet_hours,
            current_minute_of_day(),
        );
        if delivery == NotifDelivery::DropHidden {
            return;
        }
        let otp = extract_otp(&format!("{title} {body}"));
        let _ = self
            .ev_tx
            .send(EngineEvent::NotificationReceived(MirroredNotification {
                id,
                from_peer: peer_fp,
                from_device: peer.device_name,
                app_name,
                title,
                body,
                otp,
                timestamp_ms,
                quiet: self.host_dnd || delivery == NotifDelivery::QuietFeedOnly,
                actions: Vec::new(),
                supports_inline_reply: false,
                progress: None,
                last_reply: None,
            }));
    }

    fn handle_inbound_overview_action(
        &mut self,
        peer_fp: CertFingerprint,
        action: OverviewQuickAction,
    ) {
        let req = action.required_capability();
        let allowed = self
            .store
            .peer(&peer_fp)
            .is_some_and(|p| p.granted_caps.contains(req));
        if !allowed {
            let msg = format!(
                "rejected overview action {action:?} from {}: missing {req:?} capability",
                peer_fp.device_id()
            );
            tracing::warn!("{msg}");
            let _ = self.ev_tx.send(EngineEvent::Error(msg));
            return;
        }
        if let OverviewQuickAction::SetDoNotDisturb(enabled) = action {
            self.host_dnd = enabled;
            if let Err(err) = self.drivers.host_control.execute_overview_action(action) {
                tracing::debug!(
                    "OS DND setting unavailable ({err}); tracking Do Not Disturb in engine"
                );
            }
        } else if let Err(err) = self.drivers.host_control.execute_overview_action(action) {
            let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
            return;
        }
        let _ = self
            .ev_tx
            .send(EngineEvent::OverviewActionApplied { peer_fp, action });
    }

    fn handle_inbound_drop(
        &mut self,
        peer_fp: CertFingerprint,
        id: Uuid,
        from_name: String,
        text: String,
        timestamp_ms: u64,
    ) {
        let allowed = self
            .store
            .peer(&peer_fp)
            .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
        if allowed
            && self
                .drop_room
                .insert(DropItem {
                    id,
                    from_name,
                    text,
                    timestamp_ms,
                    from_local: false,
                })
                .unwrap_or(false)
        {
            let _ = self
                .ev_tx
                .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));
        }
    }

    async fn handle_incoming_file_offer(
        &mut self,
        peer_fp: CertFingerprint,
        transfer_id: Uuid,
        files: Vec<FileEntryMeta>,
    ) {
        let Some(peer) = self.store.peer(&peer_fp).cloned() else {
            return;
        };
        let decision = evaluate_incoming_offer(
            peer.granted_caps,
            peer.auto_accept_files,
            self.store.config.auto_accept_cap_bytes,
            &files,
        );
        match decision {
            Err(_) => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess
                        .send_control(&Envelope::FileDecision {
                            transfer_id,
                            accepted: false,
                        })
                        .await;
                }
            }
            Ok(OfferDisposition::AutoAccept) => {
                self.accept_and_spawn_receives(peer_fp, transfer_id, files)
                    .await;
            }
            Ok(OfferDisposition::PromptUser) => {
                let total_bytes = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.size));
                let offer = PendingFileOffer {
                    transfer_id,
                    from_peer: peer_fp,
                    from_name: peer.device_name,
                    files,
                    total_bytes,
                };
                self.pending_incoming.insert(transfer_id, offer.clone());
                let _ = self.ev_tx.send(EngineEvent::IncomingFileOffer(offer));
            }
        }
    }

    async fn respond_file_offer(
        &mut self,
        transfer_id: Uuid,
        accept: bool,
        always_auto_accept: bool,
    ) {
        let Some(offer) = self.pending_incoming.remove(&transfer_id) else {
            return;
        };
        if accept
            && always_auto_accept
            && let Some(peer) = self.store.peer_mut(&offer.from_peer)
        {
            peer.auto_accept_files = true;
            let _ = self.store.save();
            let _ = self
                .ev_tx
                .send(EngineEvent::PeersUpdated(self.store.peers()));
        }
        if accept {
            self.accept_and_spawn_receives(offer.from_peer, transfer_id, offer.files)
                .await;
        } else if let Some(sess) = self.sessions.get(&offer.from_peer) {
            let _ = sess
                .send_control(&Envelope::FileDecision {
                    transfer_id,
                    accepted: false,
                })
                .await;
        }
    }

    async fn accept_and_spawn_receives(
        &mut self,
        peer_fp: CertFingerprint,
        transfer_id: Uuid,
        files: Vec<FileEntryMeta>,
    ) {
        let Some(sess) = self.sessions.get(&peer_fp).cloned() else {
            return;
        };
        let Some(quic) = sess.quic().cloned() else {
            let _ = self.ev_tx.send(EngineEvent::Error(
                "File transfer requires a QUIC stream connection.".into(),
            ));
            return;
        };
        let Ok(sandbox) = ReceiveSandbox::new(&self.store.config.receive_dir) else {
            let _ = self
                .ev_tx
                .send(EngineEvent::Error("Cannot access receive folder".into()));
            return;
        };

        let conn = quic.connection().clone();
        let int_tx = self.int_tx.clone();
        tokio::spawn(async move {
            for meta in files {
                let res = receive_file_from_connection(
                    &conn,
                    &sandbox,
                    transfer_id,
                    &meta.relative_path,
                    meta.size,
                    meta.blake3_hash,
                )
                .await
                .map(|dest| (transfer_id, peer_fp, dest))
                .map_err(|e| format!("File receive failed: {e}"));
                let _ = int_tx.send(InternalEvent::FileReceived(res));
            }
        });

        let _ = sess
            .send_control(&Envelope::FileDecision {
                transfer_id,
                accepted: true,
            })
            .await;
    }

    async fn start_send_files(
        &mut self,
        peer_fp: CertFingerprint,
        paths: Vec<PathBuf>,
        shelf_only: bool,
    ) {
        let Some(sess) = self.sessions.get(&peer_fp).cloned() else {
            let _ = self
                .ev_tx
                .send(EngineEvent::Error("Peer is not connected".into()));
            return;
        };
        if sess.quic().is_none() {
            let _ = self.ev_tx.send(EngineEvent::Error(
                "File transfer requires a QUIC stream connection.".into(),
            ));
            return;
        }
        let mut files = Vec::new();
        let mut valid_paths = Vec::new();
        for path in paths {
            if let Ok(bytes) = tokio::fs::read(&path).await {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                files.push(FileEntryMeta {
                    relative_path: file_name,
                    size: bytes.len() as u64,
                    blake3_hash: *blake3::hash(&bytes).as_bytes(),
                });
                valid_paths.push(path);
            }
        }
        if files.is_empty() {
            return;
        }
        let transfer_id = Uuid::new_v4();
        let total_bytes = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.size));
        let first_name = files[0].relative_path.clone();
        self.pending_outgoing.insert(
            transfer_id,
            PendingOutgoing {
                peer_fp,
                paths: valid_paths,
                files: files.clone(),
            },
        );
        let _ = self
            .ev_tx
            .send(EngineEvent::TransferUpdated(TransferRecord {
                transfer_id,
                peer_fp,
                file_name: first_name,
                total_bytes,
                outgoing: true,
                status: TransferStatus::PendingApproval,
            }));
        let _ = sess
            .send_control(&Envelope::FileOffer {
                transfer_id,
                files,
                shelf_only,
            })
            .await;
    }

    fn handle_file_decision(
        &mut self,
        peer_fp: CertFingerprint,
        transfer_id: Uuid,
        accepted: bool,
    ) {
        let Some(pending) = self.pending_outgoing.remove(&transfer_id) else {
            if !accepted {
                self.phase2.forward_drive_refusal(peer_fp, transfer_id);
            }
            return;
        };
        let first_name = pending
            .files
            .first()
            .map_or_else(|| "file".to_string(), |f| f.relative_path.clone());
        let total_bytes = pending
            .files
            .iter()
            .fold(0u64, |acc, f| acc.saturating_add(f.size));
        if !accepted {
            let _ = self
                .ev_tx
                .send(EngineEvent::TransferUpdated(TransferRecord {
                    transfer_id,
                    peer_fp: pending.peer_fp,
                    file_name: first_name,
                    total_bytes,
                    outgoing: true,
                    status: TransferStatus::Declined,
                }));
            return;
        }
        let Some(sess) = self.sessions.get(&pending.peer_fp).cloned() else {
            return;
        };
        let Some(quic) = sess.quic().cloned() else {
            return;
        };
        let conn = quic.connection().clone();
        let ev_tx = self.ev_tx.clone();
        tokio::spawn(async move {
            for path in pending.paths {
                if let Err(err) = send_file_over_connection(&conn, transfer_id, &path, 4).await {
                    let _ = ev_tx.send(EngineEvent::TransferUpdated(TransferRecord {
                        transfer_id,
                        peer_fp: pending.peer_fp,
                        file_name: first_name.clone(),
                        total_bytes,
                        outgoing: true,
                        status: TransferStatus::Failed(err.to_string()),
                    }));
                    return;
                }
            }
            let _ = ev_tx.send(EngineEvent::TransferUpdated(TransferRecord {
                transfer_id,
                peer_fp: pending.peer_fp,
                file_name: first_name,
                total_bytes,
                outgoing: true,
                status: TransferStatus::Completed(PathBuf::new()),
            }));
        });
    }

    fn record_paired_peer(
        &mut self,
        fp: CertFingerprint,
        addr: Option<SocketAddr>,
        granted_caps: CapabilitySet,
    ) {
        let existing = self.store.peer(&fp).cloned();
        let peer = PairedPeer {
            fingerprint: fp,
            device_id: fp.device_id(),
            device_name: existing
                .as_ref()
                .map_or_else(|| fp.device_id(), |p| p.device_name.clone()),
            os: existing
                .as_ref()
                .map(|p| p.os)
                .or_else(|| self.discovered_os.get(&fp).copied())
                .unwrap_or(PeerOs::Linux),
            last_addr: addr.or_else(|| existing.and_then(|p| p.last_addr)),
            granted_caps,
            auto_accept_files: false,
        };
        self.store.upsert_peer(peer.clone());
        let _ = self.store.save();
        self.phase4.sync_store_peers(&self.store.peers());
        let _ = self.ev_tx.send(EngineEvent::PeerPaired(peer));
        let _ = self
            .ev_tx
            .send(EngineEvent::PeersUpdated(self.store.peers()));
    }

    fn attach_session(&mut self, session: QuicPeerSession, expected_fp: Option<CertFingerprint>) {
        self.attach_peer_session(PeerSession::Quic(Arc::new(session)), expected_fp);
    }

    fn attach_peer_session(&mut self, sess: PeerSession, expected_fp: Option<CertFingerprint>) {
        let fp = expected_fp.unwrap_or(sess.info().peer_fingerprint);
        self.sessions.insert(fp, sess.clone());
        let _ = self.ev_tx.send(EngineEvent::SessionConnected(fp));
        self.apply_active_offnet_flags();
        let _ = self.ev_tx.send(EngineEvent::EnginesStatusUpdated(
            self.engines_status.clone(),
        ));
        self.local_battery = self.drivers.host_control.read_battery();

        let ctrl_sess = sess.clone();
        let ctrl_tx = self.int_tx.clone();
        tokio::spawn(async move {
            loop {
                if let Ok(envelope) = ctrl_sess.recv_control().await {
                    let _ = ctrl_tx.send(InternalEvent::SessionInbound {
                        peer_fp: fp,
                        envelope,
                    });
                } else {
                    let _ = ctrl_tx.send(InternalEvent::SessionClosed { peer_fp: fp });
                    break;
                }
            }
        });

        let dg_sess = sess;
        let dg_tx = self.int_tx.clone();
        tokio::spawn(async move {
            while let Ok(dgram) = dg_sess.recv_datagram().await {
                let _ = dg_tx.send(InternalEvent::DatagramInbound { peer_fp: fp, dgram });
            }
        });
    }
}

async fn recv_discovery(
    sock: Option<&DiscoverySocket>,
) -> std::io::Result<(DiscoveryAnnouncement, SocketAddr)> {
    match sock {
        Some(s) => s
            .recv_from()
            .await
            .map_err(|e| std::io::Error::other(e.to_string())),
        None => std::future::pending().await,
    }
}

fn build_pair_qr(identity: &DeviceIdentity, endpoint: &KonnextEndpoint, sas: &str) -> String {
    let addr = endpoint
        .local_addr()
        .unwrap_or_else(|_| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 47900));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    PairQrPayload {
        version: PROTOCOL_VERSION,
        device_id: identity.device_id(),
        fingerprint: identity.fingerprint(),
        addr,
        sas_code: sas.to_string(),
        expires_unix_secs: now + 300,
    }
    .to_uri()
}

const fn current_peer_os() -> PeerOs {
    #[cfg(target_os = "windows")]
    {
        PeerOs::Windows
    }
    #[cfg(target_os = "macos")]
    {
        PeerOs::MacOs
    }
    #[cfg(target_os = "android")]
    {
        PeerOs::Android
    }
    #[cfg(target_os = "ios")]
    {
        PeerOs::Ios
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        PeerOs::Linux
    }
}

#[must_use]
pub fn now_millis() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    u64::try_from(millis).unwrap_or(u64::MAX)
}

#[must_use]
pub fn default_dock_edge_cycle(current: ScreenEdge) -> ScreenEdge {
    match current {
        ScreenEdge::Left => ScreenEdge::Right,
        ScreenEdge::Right => ScreenEdge::Top,
        ScreenEdge::Top => ScreenEdge::Bottom,
        ScreenEdge::Bottom => ScreenEdge::Left,
    }
}
