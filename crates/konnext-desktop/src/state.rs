use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use iced::widget::qr_code;
use iced::window;
use konnext_core::activity::{ActivityCategory, ActivityTimeline};
use konnext_core::clipboard::{ClipboardEntry, ClipboardHistoryTtl};
use konnext_core::drop_room::DropItem;
use konnext_core::engine::{DiscoveredPeer, EngineHandle, EngineSnapshot};
use konnext_core::i18n::{LanguagePreference, Locale, TextKey, t};
use konnext_core::kvm::PeerDockPlacement;
use konnext_core::kvm_deep::{
    GamepadIdleWatchdog, JumpChordRecorder, PlatformShellHookDriver, PlatformSshConfigDriver,
    ShakeDetector, ShakeToOpenShelfDetector, ShellHookDriver, ShellHookStatus, SshConfigDriver,
};
use konnext_core::modmap::{EdgeDragKey, EdgeGateModifier, LogicalMod};
use konnext_core::modules::ToggleableModule;
use konnext_core::notifications::{AppRuleMode, MirroredNotification};
use konnext_core::phone_modules::PhoneSessionState;
use konnext_core::shelf::{FileShelfState, TransferRecord};
use konnext_core::store::{AppConfig, ColorModePreference, PairedPeer, ThemePreference};
use konnext_platform::camera_gamepad::{
    GamepadInjectorState as PlatformGamepadInjectorState, GamepadReader, VirtualCameraWriter,
    probe_gamepad_injector_state,
};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_platform::mount_fs::MountCommand;
use konnext_platform::theme::DetectedTheme;
use konnext_platform::updater::ReleaseCheckResult;
use konnext_proto::desktop_deep::{
    MediaKeyAction, OverviewQuickAction, PeerBatteryStatus, PortalReturnMode, TrackpadGesture,
};
use konnext_proto::drive::MountProtocol;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::MprisNowPlaying;
use konnext_proto::message::{PeerOs, ScreenEdge};
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

use crate::app_phase4::{Phase4DesktopState, Phase4Msg};
use crate::cli_send::SendIpcServer;
use crate::theme::ThemeTokens;
use crate::views::apps::{AppsMsg, AppsState};
use crate::views::audio::{AudioDeviceChoice, AudioViewMsg, AudioViewState};
use crate::views::camera_controller::{
    CameraCardItem, CameraControllerViewState, CameraViewMsg, GamepadCardItem, PageLoadState,
    VirtualCameraState,
};
use crate::views::debug::{DebugMsg, DebugViewState};
use crate::views::drive_panel::{ConflictRow, DriveMsg, DriveViewModel, FolderRow, FolderStatus};
use crate::views::mirroring::{MirroringMsg, MirroringState};
use crate::views::mount::{MountMsg, MountViewModel, PeerChoice, ShareChoice};
use crate::views::share_screen::{SharePageState, ShareScreenMsg};
use crate::views::terminal::{TerminalMsg, TerminalViewState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowKind {
    Main,
    MirrorViewer,
    RemoteApp { window_id: u64, title: String },
    PhoneApp { app_id: String, title: String },
    FloatingFileShelf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageScope {
    Global,
    Computer,
    Phone,
}

#[must_use]
pub const fn is_computer_os(os: PeerOs) -> bool {
    matches!(os, PeerOs::Linux | PeerOs::Windows | PeerOs::MacOs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Connection,
    Mouse,
    Keyboard,
    Remote,
    Mirroring,
    ShareScreen,
    Apps,
    Messages,
    Calls,
    Photos,
    PhoneFiles,
    PhoneScreen,
    PhoneApps,
    Activity,
    Clipboard,
    Notifications,
    Files,
    Mount,
    Drop,
    Audio,
    CameraController,
    Terminal,
    Debug,
    MultiDevice,
    Deck,
    ReZume,
    LoginAdmin,
    PhoneUnlock,
    AirPlaySmb,
    KonnextIphone,
    General,
    About,
}

impl Page {
    pub const ALL: [Self; 33] = [
        Self::Overview,
        Self::Connection,
        Self::Mouse,
        Self::Keyboard,
        Self::Remote,
        Self::Mirroring,
        Self::ShareScreen,
        Self::Apps,
        Self::Messages,
        Self::Calls,
        Self::Photos,
        Self::PhoneFiles,
        Self::PhoneScreen,
        Self::PhoneApps,
        Self::Activity,
        Self::Clipboard,
        Self::Notifications,
        Self::Files,
        Self::Mount,
        Self::Drop,
        Self::Audio,
        Self::CameraController,
        Self::Terminal,
        Self::Debug,
        Self::MultiDevice,
        Self::Deck,
        Self::ReZume,
        Self::LoginAdmin,
        Self::PhoneUnlock,
        Self::AirPlaySmb,
        Self::KonnextIphone,
        Self::General,
        Self::About,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        self.localized_label(Locale::En)
    }

    #[must_use]
    pub const fn localized_label(self, locale: Locale) -> &'static str {
        match self {
            Self::Overview => t(locale, TextKey::NavOverview),
            Self::Connection => t(locale, TextKey::NavConnection),
            Self::Mouse => t(locale, TextKey::NavMouse),
            Self::Keyboard => t(locale, TextKey::NavKeyboard),
            Self::Remote => t(locale, TextKey::NavRemote),
            Self::Mirroring => t(locale, TextKey::NavMirroring),
            Self::ShareScreen => t(locale, TextKey::NavShareScreen),
            Self::Apps => t(locale, TextKey::NavApps),
            Self::Messages => t(locale, TextKey::NavMessages),
            Self::Calls => t(locale, TextKey::NavCalls),
            Self::Photos => t(locale, TextKey::NavPhotos),
            Self::PhoneFiles => t(locale, TextKey::NavPhoneFiles),
            Self::PhoneScreen => t(locale, TextKey::NavPhoneScreen),
            Self::PhoneApps => t(locale, TextKey::NavPhoneApps),
            Self::Activity => t(locale, TextKey::NavActivity),
            Self::Clipboard => t(locale, TextKey::NavClipboard),
            Self::Notifications => t(locale, TextKey::NavNotifications),
            Self::Files => t(locale, TextKey::NavFiles),
            Self::Mount => t(locale, TextKey::NavMount),
            Self::Drop => t(locale, TextKey::NavDrop),
            Self::Audio => t(locale, TextKey::NavAudio),
            Self::CameraController => t(locale, TextKey::NavCameraController),
            Self::Terminal => t(locale, TextKey::NavTerminal),
            Self::Debug => t(locale, TextKey::NavDebug),
            Self::MultiDevice => t(locale, TextKey::NavMultiDevice),
            Self::Deck => t(locale, TextKey::NavDeck),
            Self::ReZume => t(locale, TextKey::NavReZume),
            Self::LoginAdmin => t(locale, TextKey::NavLoginAdmin),
            Self::PhoneUnlock => t(locale, TextKey::NavPhoneUnlock),
            Self::AirPlaySmb => t(locale, TextKey::NavAirPlaySmb),
            Self::KonnextIphone => t(locale, TextKey::NavKonnextIphone),
            Self::General => t(locale, TextKey::NavGeneral),
            Self::About => t(locale, TextKey::NavAbout),
        }
    }

    #[must_use]
    pub const fn module(self) -> Option<ToggleableModule> {
        match self {
            Self::Mouse => Some(ToggleableModule::Mouse),
            Self::Keyboard => Some(ToggleableModule::Keyboard),
            Self::Remote => Some(ToggleableModule::Remote),
            Self::Mirroring => Some(ToggleableModule::Mirroring),
            Self::ShareScreen => Some(ToggleableModule::ShareScreen),
            Self::Apps => Some(ToggleableModule::Apps),
            Self::Messages => Some(ToggleableModule::Messages),
            Self::Calls => Some(ToggleableModule::Calls),
            Self::Photos => Some(ToggleableModule::Photos),
            Self::PhoneFiles => Some(ToggleableModule::PhoneFiles),
            Self::PhoneScreen => Some(ToggleableModule::PhoneScreen),
            Self::PhoneApps => Some(ToggleableModule::PhoneApps),
            Self::Activity => Some(ToggleableModule::Activity),
            Self::Clipboard => Some(ToggleableModule::Clipboard),
            Self::Notifications => Some(ToggleableModule::Notifications),
            Self::Files => Some(ToggleableModule::Files),
            Self::Mount => Some(ToggleableModule::Mount),
            Self::Drop => Some(ToggleableModule::Drop),
            Self::Audio => Some(ToggleableModule::Audio),
            Self::CameraController => Some(ToggleableModule::CameraController),
            Self::Terminal => Some(ToggleableModule::Terminal),
            Self::Debug => Some(ToggleableModule::Debug),
            Self::MultiDevice => Some(ToggleableModule::MultiDevice),
            Self::Deck => Some(ToggleableModule::Deck),
            Self::ReZume => Some(ToggleableModule::ReZume),
            Self::LoginAdmin => Some(ToggleableModule::LoginAdmin),
            Self::PhoneUnlock => Some(ToggleableModule::PhoneUnlock),
            Self::AirPlaySmb => Some(ToggleableModule::AirPlaySmb),
            Self::KonnextIphone => Some(ToggleableModule::KonnextIphone),
            Self::Overview | Self::Connection | Self::General | Self::About => None,
        }
    }

    #[must_use]
    pub const fn scope(self) -> PageScope {
        match self {
            Self::Overview
            | Self::Connection
            | Self::MultiDevice
            | Self::Activity
            | Self::Clipboard
            | Self::Notifications
            | Self::Drop
            | Self::Debug
            | Self::General
            | Self::About => PageScope::Global,
            Self::Mouse
            | Self::Keyboard
            | Self::Remote
            | Self::Mirroring
            | Self::ShareScreen
            | Self::Apps
            | Self::Files
            | Self::Mount
            | Self::Audio
            | Self::CameraController
            | Self::Terminal
            | Self::Deck
            | Self::ReZume
            | Self::LoginAdmin
            | Self::PhoneUnlock
            | Self::AirPlaySmb
            | Self::KonnextIphone => PageScope::Computer,
            Self::Messages
            | Self::Calls
            | Self::Photos
            | Self::PhoneFiles
            | Self::PhoneScreen
            | Self::PhoneApps => PageScope::Phone,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModSlot {
    Ctrl,
    Super,
    Alt,
    Shift,
}

#[derive(Debug, Clone)]
pub enum Message {
    WindowOpened(window::Id),
    WindowCloseRequested(window::Id),
    Navigate(Page),
    SelectPeer(CertFingerprint),

    // Engine & background streams
    EngineTick,
    ClipboardPollTick,
    GamepadPollTick,
    AutoUpdateTick,
    TrayEvent(konnext_platform::tray_notify::TrayCommand),
    FileDropped(PathBuf),
    KeyShortcut(iced::keyboard::Event),

    // Pairing, Connection & Troubleshooter
    StartPairingHost,
    CancelPairingHost,
    JoinAddrChanged(String),
    JoinSasChanged(String),
    ToggleJoinCap(Capability, bool),
    PairWithPeerSubmitted,
    UseDiscoveredPeer(DiscoveredPeer),
    ConnectPeer(CertFingerprint),
    DisconnectPeer(CertFingerprint),
    TogglePeerCap(CertFingerprint, Capability, bool),
    TogglePeerAutoAccept(CertFingerprint, bool),
    ToggleAllowIncomingTerminal(bool),
    ForgetPeer(CertFingerprint),
    ToggleTroubleshooter,
    RefreshDiagnostics,

    // Mouse & KVM
    DockPeerEdge(CertFingerprint, ScreenEdge),
    PortalMinChanged(String),
    PortalMaxChanged(String),
    ToggleKvmPaused(bool),
    EdgeGateChanged(EdgeGateModifier),
    WheelScaleChanged(u16),
    ToggleLockCursor(bool),

    // Keyboard & Modifier Remapping
    ToggleSwapCtrlSuper(bool),
    ModSlotChanged(ModSlot, LogicalMod),
    ToggleShortcutsFollow(bool),
    JumpHotkeyChanged(String),
    ReleaseStuckModifiers,

    // Remote Control
    RemotePointerDelta(i64, i64),
    RemoteMouseClick(konnext_proto::message::MouseButton),
    RemoteKeyPress(u32),
    RemoteTextDraftChanged(String),
    SendRemoteTextKeys,

    // Activity
    ActivityFilterChanged(ActivityCategory),
    ClearActivity,
    CopyTextSilent(String),

    // Clipboard
    ToggleClipSend(bool),
    ToggleClipRecv(bool),
    ClipDraftChanged(String),
    SendClipDraft,
    CopyHistoryItem(String),

    // Notifications & OTP
    ToggleQuietHours(bool),
    NotifRuleAppDraftChanged(String),
    NotifRuleModeDraftChanged(AppRuleMode),
    SaveNotifRule,
    SetAppNotifRule(String, AppRuleMode),
    RemoveNotifRule(String),
    TaskAlertTitleChanged(String),
    TaskAlertBodyChanged(String),
    SendTaskAlert,
    CopyOtpSecret(String),

    // Files, Shelf & Konnext Drive
    PickFilesRequested,
    FilesPicked(Vec<PathBuf>),
    RemoveShelfItem(PathBuf),
    ClearShelf,
    SendShelfToPeer,
    ToggleOfferAutoAccept(bool),
    RespondFileOffer(Uuid, bool),
    PickReceiveFolderRequested,
    ReceiveFolderPicked(Option<PathBuf>),
    Drive(DriveMsg),
    DriveFolderPicked(Option<PathBuf>),
    DriveSyncNow,

    // Phase 2 Modules
    Mount(MountMsg),
    MountCommandFinished(Result<String, String>),
    UnmountCommandFinished(Result<(), String>),
    Mirroring(MirroringMsg),
    ShareScreen(ShareScreenMsg),
    Apps(AppsMsg),
    Audio(AudioViewMsg),
    AudioNowPlayingLoaded(Result<Vec<MprisNowPlaying>, String>),
    AudioControlFinished(Result<(), String>),
    Camera(CameraViewMsg),
    Terminal(TerminalMsg),

    // Drop
    DropDraftChanged(String),
    ToggleDropTargetOnlyActive(bool),
    PostDropNote,
    PickDropFileRequested,
    DropFilesPicked(Vec<PathBuf>),
    DeleteDropEntry(Uuid),

    // General & Modules
    ThemePrefChanged(ThemePreference),
    ColorModeChanged(ColorModePreference),
    ToggleSubtleGlass(bool),
    ToggleHideToTray(bool),
    DeviceNameChanged(String),
    SaveSettings,
    ToggleModule(ToggleableModule, bool),

    // About & Updates
    CheckUpdatesNow,
    UpdateCheckFinished(Result<ReleaseCheckResult, String>),
    ToggleAutoCheckUpdates(bool),
    OpenKonnextUrl(String),
    OpenLogFolder,

    // Quick search & Banner
    OpenSearch,
    CloseSearch,
    SearchQueryChanged(String),
    DismissBanner,

    // Phase 2.5 Multi-window, Language, Deep KVM, Clipboard, Notifications & Debug
    WindowClosed(window::Id),
    OpenMirrorPopOut,
    OpenAppPopOut(u64),
    OpenFloatingFileShelf,
    CloseFloatingWindow(window::Id),
    LanguageChanged(LanguagePreference),
    TriggerOverviewAction(OverviewQuickAction),
    PortalReturnModeChanged(PortalReturnMode),
    ToggleReturnThroughAnyPortal(bool),
    ToggleShakeFindPointer(bool),
    TriggerShakeFindPointerTest,
    ToggleShakeFileShelf(bool),
    ToggleEdgeDragFiles(bool),
    ToggleEdgeDragWindows(bool),
    EdgeDragKeyChanged(EdgeDragKey),
    ToggleTrackpadGestures(bool),
    SendTrackpadGestureTest(TrackpadGesture),
    EmergencyReturnDraftChanged(String),
    SaveEmergencyReturn,
    StartJumpRecord(String),
    StopJumpRecord,
    ClearJumpChord(String),
    ToggleMediaKeys(bool),
    SendMediaKeyTest(MediaKeyAction),
    ToggleSendContextHook(bool),
    CopySelectedFilesShortcut,
    PasteSelectedFilesShortcut,
    TogglePersistentClipboard(bool),
    ClipboardTtlChanged(ClipboardHistoryTtl),
    ClearPersistentClipboard,
    SendClipboardSamplePng,
    NotifReplyDraftChanged(Uuid, String),
    SendNotifReply(Uuid),
    InvokeNotifAction(Uuid, String),
    Debug(DebugMsg),
    Phone(PhoneMsg),
    Phase4(Phase4Msg),
}

#[derive(Debug, Clone)]
pub enum PhoneMsg {
    SelectSmsThread(String),
    SmsRecipientChanged(String),
    SmsBodyChanged(String),
    SendSms,
    MsgReplyPkgChanged(String),
    MsgReplyKeyChanged(String),
    MsgReplyBodyChanged(String),
    SendMessagingReply,
    DialNumberChanged(String),
    DialCall,
    AnswerCall {
        peer_fp: CertFingerprint,
        call_id: String,
    },
    DeclineCall {
        peer_fp: CertFingerprint,
        call_id: String,
    },
    HangupCall {
        peer_fp: CertFingerprint,
        call_id: String,
    },
    ToggleBluetoothHfp(bool),
    SelectPhotoAlbum(Option<String>),
    BackupAlbumChanged(String),
    PickPhotoBackupDir,
    PhotoBackupDirPicked(Option<PathBuf>),
    StartPhotoBackup,
    ToggleQuietAutoMount(bool),
    ZoomIn,
    ZoomOut,
    ResetZoom,
    TouchTap {
        x_norm: f32,
        y_norm: f32,
    },
    TouchPan {
        dx_norm: f32,
        dy_norm: f32,
    },
    TouchLongPress {
        x_norm: f32,
        y_norm: f32,
    },
    ToggleScreenStream(bool),
    LaunchApp {
        package_name: String,
        display_name: String,
        pop_out: bool,
    },
    PickApkFile,
    ApkFilesPicked(Vec<PathBuf>),
    ApkPathChanged(String),
    ApkPkgChanged(String),
    ApkVerChanged(String),
    PushApk,
    AdbHostChanged(String),
    AdbPairPortChanged(String),
    AdbConnectPortChanged(String),
    AdbPairCodeChanged(String),
    PairWirelessDebug,
    ConnectWirelessDebug,
    TogglePhoneNet(bool),
    SelectUsbIsoLayout(String),
}

#[derive(Debug, Clone)]
pub struct PhoneDesktopState {
    pub sessions: HashMap<CertFingerprint, PhoneSessionState>,
    pub photo_backup_dir: Option<PathBuf>,
    pub photo_backup_synced: usize,
    pub photo_backup_pending: usize,
    pub photo_backup_album: String,
    pub selected_sms_thread: Option<String>,
    pub sms_recipient_draft: String,
    pub sms_body_draft: String,
    pub msg_reply_pkg_draft: String,
    pub msg_reply_key_draft: String,
    pub msg_reply_body_draft: String,
    pub dial_number_draft: String,
    pub selected_photo_album: Option<String>,
    pub apk_path_draft: String,
    pub apk_pkg_draft: String,
    pub apk_ver_draft: String,
    pub adb_host_draft: String,
    pub adb_pair_port_draft: String,
    pub adb_connect_port_draft: String,
    pub adb_pair_code_draft: String,
    pub screen_stream_id: Option<Uuid>,
}

impl PhoneDesktopState {
    #[must_use]
    pub fn from_snapshot(snap: &EngineSnapshot) -> Self {
        Self {
            sessions: HashMap::new(),
            photo_backup_dir: snap.photo_backup_dir.clone(),
            photo_backup_synced: snap.photo_backup_synced,
            photo_backup_pending: 0,
            photo_backup_album: "Camera".to_string(),
            selected_sms_thread: None,
            sms_recipient_draft: String::new(),
            sms_body_draft: String::new(),
            msg_reply_pkg_draft: "com.whatsapp".to_string(),
            msg_reply_key_draft: String::new(),
            msg_reply_body_draft: String::new(),
            dial_number_draft: String::new(),
            selected_photo_album: None,
            apk_path_draft: String::new(),
            apk_pkg_draft: String::new(),
            apk_ver_draft: "1.0.0".to_string(),
            adb_host_draft: String::new(),
            adb_pair_port_draft: "37111".to_string(),
            adb_connect_port_draft: "5555".to_string(),
            adb_pair_code_draft: String::new(),
            screen_stream_id: None,
        }
    }

    #[must_use]
    pub fn session(&self, peer_fp: CertFingerprint) -> Option<&PhoneSessionState> {
        self.sessions.get(&peer_fp)
    }

    pub fn session_mut(&mut self, peer_fp: CertFingerprint) -> &mut PhoneSessionState {
        self.sessions.entry(peer_fp).or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmActivity {
    Active,
    Paused,
}

impl KvmActivity {
    #[must_use]
    pub const fn is_paused(self) -> bool {
        matches!(self, Self::Paused)
    }

    #[must_use]
    pub const fn from_paused(paused: bool) -> Self {
        if paused { Self::Paused } else { Self::Active }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    Available,
    Unavailable,
}

impl TrayStatus {
    #[must_use]
    pub const fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipSyncPolicy {
    pub send: bool,
    pub recv: bool,
}

impl Default for ClipSyncPolicy {
    fn default() -> Self {
        Self {
            send: true,
            recv: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropTargetScope {
    AllPeers,
    ActivePeerOnly,
}

impl DropTargetScope {
    #[must_use]
    pub const fn is_active_only(self) -> bool {
        matches!(self, Self::ActivePeerOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TroubleshooterView {
    Collapsed,
    Expanded,
}

impl TroubleshooterView {
    #[must_use]
    pub const fn is_expanded(self) -> bool {
        matches!(self, Self::Expanded)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheckState {
    Idle,
    Checking,
}

impl UpdateCheckState {
    #[must_use]
    pub const fn is_checking(self) -> bool {
        matches!(self, Self::Checking)
    }
}

pub struct Phase2DesktopState {
    pub drive: DriveViewModel,
    pub mount: MountViewModel,
    pub peer_mount_offers: HashMap<CertFingerprint, konnext_proto::drive::MountEndpointInfo>,
    pub active_unmount_cmd: Option<MountCommand>,
    pub mirroring: MirroringState,
    pub share_screen: SharePageState,
    pub shared_monitor_peer: Option<CertFingerprint>,
    pub apps: AppsState,
    pub audio: AudioViewState,
    pub camera: CameraControllerViewState,
    pub active_camera_streams: HashMap<String, Uuid>,
    pub vcam_writer: Option<VirtualCameraWriter>,
    pub gamepad_reader: Option<GamepadReader>,
    pub shared_gamepads: HashSet<u8>,
    pub terminal: TerminalViewState,
    pub debug: DebugViewState,
}

impl Phase2DesktopState {
    #[must_use]
    pub fn from_snapshot(snap: &EngineSnapshot) -> Self {
        let folders: Vec<FolderRow> = snap
            .drive_folders
            .iter()
            .map(|f| FolderRow {
                folder_id: f.folder_id,
                name: f.name.clone(),
                path: f.path.display().to_string(),
                read_only: f.read_only,
                status: FolderStatus::Idle,
            })
            .collect();
        let conflicts = snap
            .drive_conflicts
            .iter()
            .cloned()
            .map(ConflictRow::from)
            .collect();
        let shares: Vec<ShareChoice> = snap
            .drive_folders
            .iter()
            .map(|f| ShareChoice {
                folder_id: f.folder_id,
                name: f.name.clone(),
            })
            .collect();
        let selected_share = shares.first().map(|s| s.folder_id);
        let peer_choices: Vec<PeerChoice> = snap
            .peers
            .iter()
            .map(|p| PeerChoice {
                id: p.device_id.clone(),
                name: p.device_name.clone(),
                online: false,
            })
            .collect();
        let selected_peer_id = peer_choices.first().map(|p| p.id.clone());

        let mut mount = MountViewModel {
            protocols: supported_mount_protocols(),
            ..MountViewModel::default()
        };
        mount.host.shares = shares;
        mount.host.selected = selected_share;
        mount.connect.peers = peer_choices;
        mount.connect.selected_peer = selected_peer_id;

        let mut terminal = TerminalViewState {
            allow_incoming_terminal: snap.allow_incoming_terminal,
            ..TerminalViewState::default()
        };
        if let Some(first) = snap.peers.first() {
            terminal.peer_status = crate::views::terminal::PeerTerminalStatus::PeerOffline {
                peer_name: first.device_name.clone(),
            };
        }

        let (camera, gamepad_reader) = probe_initial_camera_state();
        let debug = DebugViewState {
            engines: snap.engines_status.clone(),
            peer_telemetry: Vec::new(),
            redacted_logs: konnext_core::debug_diag::read_redacted_log_tail(&snap.config_dir, 80),
            last_copied_notice: None,
            consent_verbose_export: false,
            last_exported_bundle: None,
            last_opened_issue_url: None,
        };
        Self {
            drive: DriveViewModel {
                folders,
                conflicts,
                loading: false,
                error: None,
            },
            mount,
            peer_mount_offers: HashMap::new(),
            active_unmount_cmd: None,
            mirroring: MirroringState::new(),
            share_screen: SharePageState::with_os_defaults(snap.local_monitors.clone()),
            shared_monitor_peer: None,
            apps: AppsState {
                monitors: snap.local_monitors.clone(),
                ..AppsState::default()
            },
            audio: probe_initial_audio_state(),
            camera,
            active_camera_streams: HashMap::new(),
            vcam_writer: None,
            gamepad_reader,
            shared_gamepads: HashSet::new(),
            terminal,
            debug,
        }
    }
}

fn supported_mount_protocols() -> Vec<MountProtocol> {
    #[cfg(target_os = "linux")]
    {
        vec![
            MountProtocol::WebDav,
            MountProtocol::Sftp,
            MountProtocol::Fuse,
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![MountProtocol::WebDav, MountProtocol::Sftp]
    }
}

pub(crate) fn probe_initial_audio_state() -> AudioViewState {
    let mut state = AudioViewState::default();
    if let Ok(devs) = konnext_platform::audio_media::list_devices() {
        state.outputs = devs
            .outputs
            .into_iter()
            .map(AudioDeviceChoice::from)
            .collect();
        state.selected_output = state
            .outputs
            .iter()
            .find(|d| d.is_default)
            .or_else(|| state.outputs.first())
            .cloned();
        state.inputs = devs
            .inputs
            .into_iter()
            .map(AudioDeviceChoice::from)
            .collect();
        state.selected_input = state
            .inputs
            .iter()
            .find(|d| d.is_default)
            .or_else(|| state.inputs.first())
            .cloned();
    }
    match konnext_platform::audio_media::list_mixer_apps() {
        Ok(apps) => state.mixer_apps = apps,
        Err(konnext_platform::audio_media::AudioError::Unsupported(reason)) => {
            state.mixer_unsupported_reason = Some(reason.to_owned());
        }
        Err(_) => {}
    }
    #[cfg(not(target_os = "linux"))]
    {
        state.now_playing_unsupported_reason =
            Some("MPRIS D-Bus media session discovery is available on Linux desktops.".to_owned());
    }
    state
}

pub(crate) fn probe_initial_camera_state() -> (CameraControllerViewState, Option<GamepadReader>) {
    let mut state = CameraControllerViewState {
        status: PageLoadState::Ready,
        ..CameraControllerViewState::default()
    };
    match konnext_platform::win_mac_drivers::enumerate_system_cameras() {
        Ok(devs) => {
            state.cameras = devs
                .into_iter()
                .map(|d| CameraCardItem::from_info(d.info, false))
                .collect();
        }
        Err(konnext_platform::camera_gamepad::CameraError::Unsupported { what }) => {
            state.status = PageLoadState::UnsupportedOs {
                reason: what.to_owned(),
            };
        }
        Err(err) => {
            state.status = PageLoadState::Error(err.to_string());
        }
    }
    state.virtual_camera = probe_initial_virtual_camera();

    let reader = GamepadReader::new().ok();
    if let Some(r) = &reader {
        state.gamepads = r
            .pads()
            .into_iter()
            .map(|p| GamepadCardItem::from_info(p, false))
            .collect();
    }
    state.injector = match probe_gamepad_injector_state() {
        PlatformGamepadInjectorState::Ready => {
            crate::views::camera_controller::GamepadInjectorState::Ready
        }
        PlatformGamepadInjectorState::Unavailable { reason } => {
            crate::views::camera_controller::GamepadInjectorState::Unavailable { reason }
        }
        PlatformGamepadInjectorState::SendOnlyMacOs { reason } => {
            crate::views::camera_controller::GamepadInjectorState::SendOnlyMacOs { reason }
        }
        PlatformGamepadInjectorState::UnsupportedOs { reason } => {
            crate::views::camera_controller::GamepadInjectorState::UnsupportedOs { reason }
        }
    };
    (state, reader)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn virtual_cam_state_from_driver(
    status: konnext_platform::win_mac_drivers::DriverProbeStatus,
    format_label: &str,
) -> VirtualCameraState {
    if status.installed {
        VirtualCameraState::Ready {
            device_path: status.driver_name.to_owned(),
            card_name: status.detail,
            format_label: format_label.to_owned(),
        }
    } else {
        let install_hint = match status.setup_hint {
            Some(hint) => format!("{} {hint}", status.detail),
            None => status.detail,
        };
        VirtualCameraState::DriverMissing { install_hint }
    }
}

fn probe_initial_virtual_camera() -> VirtualCameraState {
    #[cfg(target_os = "linux")]
    {
        match konnext_platform::camera_gamepad::find_virtual_cameras() {
            Ok(list) => list.into_iter().next().map_or_else(
                || VirtualCameraState::DriverMissing {
                    install_hint: crate::views::camera_controller::V4L2LOOPBACK_INSTALL_HINT
                        .to_owned(),
                },
                |dev| VirtualCameraState::Ready {
                    device_path: dev.path.display().to_string(),
                    card_name: dev.card,
                    format_label: "YUYV 4:2:2".to_owned(),
                },
            ),
            Err(konnext_platform::camera_gamepad::CameraError::Unsupported { what }) => {
                VirtualCameraState::UnsupportedOs {
                    reason: what.to_owned(),
                }
            }
            Err(err) => VirtualCameraState::Error {
                message: err.to_string(),
            },
        }
    }
    #[cfg(target_os = "windows")]
    {
        virtual_cam_state_from_driver(
            konnext_platform::win_mac_drivers::probe_windows_virtual_camera(),
            "MediaFoundation",
        )
    }
    #[cfg(target_os = "macos")]
    {
        virtual_cam_state_from_driver(
            konnext_platform::win_mac_drivers::probe_macos_cmio_camera(),
            "CMIOExtension",
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        VirtualCameraState::UnsupportedOs {
            reason: "Virtual camera output is unavailable on this OS.".to_owned(),
        }
    }
}

#[cfg(target_os = "linux")]
#[must_use]
pub fn probe_linux_uinput_path(
    path: &std::path::Path,
) -> crate::views::camera_controller::GamepadInjectorState {
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => crate::views::camera_controller::GamepadInjectorState::Ready,
        Err(err) => crate::views::camera_controller::GamepadInjectorState::Unavailable {
            reason: format!(
                "{} is unavailable ({err}); load uinput with write access to inject remote controllers.",
                path.display()
            ),
        },
    }
}

pub struct KonnextApp {
    pub main_window: Option<window::Id>,
    pub main_window_id: Option<window::Id>,
    pub windows: HashMap<window::Id, WindowKind>,
    pub send_ipc: Option<SendIpcServer>,
    pub page: Page,
    pub engine: EngineHandle,
    pub ev_rx: Option<tokio::sync::mpsc::UnboundedReceiver<konnext_core::engine::EngineEvent>>,
    pub tray_rx:
        Option<tokio::sync::mpsc::UnboundedReceiver<konnext_platform::tray_notify::TrayCommand>>,
    pub single_instance_guard: Option<konnext_platform::single_instance::SingleInstanceGuard>,
    pub tray_status: TrayStatus,
    pub detected_theme: DetectedTheme,
    pub config_dir: PathBuf,
    pub config: AppConfig,
    pub identity_fp: CertFingerprint,
    pub device_id: String,
    pub quic_addr: std::net::SocketAddr,
    pub lan_ips: Vec<IpAddr>,
    pub peers: Vec<PairedPeer>,
    pub connected: HashSet<CertFingerprint>,
    pub selected_peer: Option<CertFingerprint>,
    pub discovered: Vec<DiscoveredPeer>,
    pub local_monitors: Vec<MonitorInfo>,
    pub placements: Vec<PeerDockPlacement>,
    pub peer_batteries: HashMap<CertFingerprint, PeerBatteryStatus>,
    pub local_battery: Option<PeerBatteryStatus>,
    pub battery_poll_ticks: u8,
    pub peer_portal_modes: HashMap<CertFingerprint, PortalReturnMode>,

    // Pairing form & Troubleshooter
    pub host_sas: Option<String>,
    pub host_qr: Option<qr_code::Data>,
    pub join_addr: String,
    pub join_sas: String,
    pub join_caps: CapabilitySet,
    pub join_error: Option<String>,
    pub troubleshooter: TroubleshooterView,

    // Mouse / Keyboard KVM
    pub kvm_activity: KvmActivity,
    pub portal_min: String,
    pub portal_max: String,
    pub jump_hotkey: String,
    pub emergency_return_draft: String,
    pub jump_recorder: JumpChordRecorder,
    pub jump_device_target: String,
    pub shake_pointer_detector: ShakeDetector,
    pub shake_shelf_detector: ShakeToOpenShelfDetector,
    pub pointer_highlight_until_ms: Option<u64>,
    pub gamepad_watchdog: GamepadIdleWatchdog,

    // Remote
    pub remote_text_draft: String,
    pub remote_pointer_seq: u64,
    pub remote_total_dx: i64,
    pub remote_total_dy: i64,

    // Activity & Notifications
    pub activity: ActivityTimeline,
    pub activity_filter: ActivityCategory,
    pub notifications: VecDeque<MirroredNotification>,
    pub notif_app_draft: String,
    pub notif_rule_draft: AppRuleMode,
    pub notif_reply_drafts: HashMap<Uuid, String>,
    pub task_alert_title: String,
    pub task_alert_body: String,

    // Clipboard
    pub clip_sync: ClipSyncPolicy,
    pub clip_draft: String,
    pub clip_history: VecDeque<ClipboardEntry>,
    pub last_local_clip_hash: Option<[u8; 32]>,

    // Files & Shelf & Drop
    pub shelf: FileShelfState,
    pub selected_file_candidates: Vec<PathBuf>,
    pub shell_hook_driver: Arc<dyn ShellHookDriver>,
    pub shell_hook_status: ShellHookStatus,
    pub ssh_config_driver: Arc<dyn SshConfigDriver>,
    pub transfers: Vec<TransferRecord>,
    pub offer_always_auto_accept: bool,
    pub drop_items: Vec<DropItem>,
    pub drop_draft: String,
    pub drop_scope: DropTargetScope,

    // Phase 2 Modules
    pub phase2: Phase2DesktopState,
    pub phone: PhoneDesktopState,
    pub phase4: Phase4DesktopState,

    // General, About & Search
    pub device_name_draft: String,
    pub update_state: UpdateCheckState,
    pub update_status: String,
    pub latest_release_url: Option<String>,
    pub search_open: bool,
    pub search_query: String,
    pub banner: Option<(bool, String)>,
}

fn init_phase2_and_phone(snap: &EngineSnapshot) -> (Phase2DesktopState, PhoneDesktopState) {
    (
        init_phase2_for_bootstrap(snap),
        PhoneDesktopState::from_snapshot(snap),
    )
}

fn init_phase2_for_bootstrap(snap: &EngineSnapshot) -> Phase2DesktopState {
    let mut phase2 = Phase2DesktopState::from_snapshot(snap);
    let resolved_locale = snap.config.language.resolve();
    phase2.mirroring.locale = resolved_locale;
    phase2.mirroring.codec = snap.engines_status.video_codec;
    phase2.share_screen.locale = resolved_locale;
    phase2.apps.locale = resolved_locale;
    phase2.mount.locale = resolved_locale;
    phase2.audio.locale = resolved_locale;
    phase2.camera.locale = resolved_locale;
    phase2.terminal.locale = resolved_locale;
    phase2
}

fn format_milli(milli: u16) -> String {
    format!("{:.2}", f32::from(milli) / 1000.0)
}

fn build_host_drivers(
    config_dir: &std::path::Path,
) -> (
    Arc<dyn ShellHookDriver>,
    ShellHookStatus,
    Arc<dyn SshConfigDriver>,
) {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("konnext"));
    let shell_hook_driver: Arc<dyn ShellHookDriver> = Arc::new(PlatformShellHookDriver::sandboxed(
        config_dir.join("shell-hooks"),
        exe_path,
    ));
    let shell_hook_status = shell_hook_driver.status();
    let ssh_config_driver: Arc<dyn SshConfigDriver> =
        Arc::new(PlatformSshConfigDriver::new(config_dir.join("ssh_config")));
    (shell_hook_driver, shell_hook_status, ssh_config_driver)
}

impl KonnextApp {
    #[must_use]
    pub fn from_bootstrap(
        engine: EngineHandle,
        ev_rx: tokio::sync::mpsc::UnboundedReceiver<konnext_core::engine::EngineEvent>,
        tray_rx: Option<
            tokio::sync::mpsc::UnboundedReceiver<konnext_platform::tray_notify::TrayCommand>,
        >,
        single_instance_guard: Option<konnext_platform::single_instance::SingleInstanceGuard>,
        tray_available: bool,
        detected_theme: DetectedTheme,
        snap: EngineSnapshot,
    ) -> Self {
        let (mut phase2, phone) = init_phase2_and_phone(&snap);
        let phase4 = Phase4DesktopState::from_snapshot(&snap);
        let main_id = window::Id::unique();
        let jump_device_target = snap
            .peers
            .first()
            .map_or_else(|| "default".to_string(), |p| p.device_id.clone());
        let (shell_hook_driver, shell_hook_status, ssh_config_driver) =
            build_host_drivers(&snap.config_dir);
        phase2.terminal.ssh_installed = ssh_config_driver.status().installed;

        Self {
            main_window: Some(main_id),
            main_window_id: Some(main_id),
            windows: HashMap::from([(main_id, WindowKind::Main)]),
            send_ipc: None,
            page: Page::Overview,
            engine,
            ev_rx: Some(ev_rx),
            tray_rx,
            single_instance_guard,
            tray_status: if tray_available {
                TrayStatus::Available
            } else {
                TrayStatus::Unavailable
            },
            detected_theme,
            selected_peer: snap.peers.first().map(|p| p.fingerprint),
            portal_min: format_milli(snap.config.mouse.portal_min_milli),
            portal_max: format_milli(snap.config.mouse.portal_max_milli),
            jump_hotkey: snap.config.keyboard.jump_hotkey.clone(),
            emergency_return_draft: snap.config.keyboard.emergency_return_hotkey.clone(),
            device_name_draft: snap.config.device_name.clone(),
            shell_hook_driver,
            shell_hook_status,
            ssh_config_driver,
            clip_history: snap.clipboard_history.into_iter().collect(),
            config_dir: snap.config_dir,
            config: snap.config,
            identity_fp: snap.identity_fp,
            device_id: snap.device_id,
            quic_addr: snap.quic_addr,
            lan_ips: konnext_net::discovery::local_lan_ips(),
            peers: snap.peers,
            connected: HashSet::new(),
            discovered: Vec::new(),
            local_monitors: snap.local_monitors,
            placements: Vec::new(),
            peer_batteries: HashMap::new(),
            local_battery: snap.local_battery,
            battery_poll_ticks: 0,
            peer_portal_modes: HashMap::new(),
            host_sas: None,
            host_qr: None,
            join_addr: String::new(),
            join_sas: String::new(),
            join_caps: CapabilitySet::default_desk(),
            join_error: None,
            troubleshooter: TroubleshooterView::Collapsed,
            kvm_activity: KvmActivity::Active,
            jump_recorder: JumpChordRecorder::default(),
            jump_device_target,
            shake_pointer_detector: ShakeDetector::default(),
            shake_shelf_detector: ShakeToOpenShelfDetector::default(),
            pointer_highlight_until_ms: None,
            gamepad_watchdog: GamepadIdleWatchdog::new(true),
            remote_text_draft: String::new(),
            remote_pointer_seq: 0,
            remote_total_dx: 0,
            remote_total_dy: 0,
            activity: ActivityTimeline::default(),
            activity_filter: ActivityCategory::All,
            notifications: VecDeque::new(),
            notif_app_draft: String::new(),
            notif_rule_draft: AppRuleMode::Show,
            notif_reply_drafts: HashMap::new(),
            task_alert_title: String::new(),
            task_alert_body: String::new(),
            clip_sync: ClipSyncPolicy::default(),
            clip_draft: String::new(),
            last_local_clip_hash: None,
            shelf: FileShelfState::default(),
            selected_file_candidates: Vec::new(),
            transfers: Vec::new(),
            offer_always_auto_accept: false,
            drop_items: snap.drop_items,
            drop_draft: String::new(),
            drop_scope: DropTargetScope::AllPeers,
            phase2,
            phone,
            phase4,
            update_state: UpdateCheckState::Idle,
            update_status: "Not checked yet".to_string(),
            latest_release_url: None,
            search_open: false,
            search_query: String::new(),
            banner: None,
        }
    }

    pub fn use_platform_user_drivers(&mut self) {
        let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("konnext"));
        let hook_driver: Arc<dyn ShellHookDriver> =
            Arc::new(PlatformShellHookDriver::current_user(exe_path));
        self.shell_hook_status = hook_driver.status();
        self.shell_hook_driver = hook_driver;
        let ssh_driver: Arc<dyn SshConfigDriver> =
            Arc::new(PlatformSshConfigDriver::default_user_config());
        self.phase2.terminal.ssh_installed = ssh_driver.status().installed;
        self.ssh_config_driver = ssh_driver;
    }

    #[must_use]
    pub fn locale(&self) -> Locale {
        self.config.language.resolve()
    }

    #[must_use]
    pub fn tokens(&self) -> ThemeTokens {
        let style = match self.config.theme_preference {
            ThemePreference::Auto => self.detected_theme.style,
            ThemePreference::GnomeAdwaita => konnext_platform::theme::DesktopStyle::GnomeAdwaita,
            ThemePreference::KdeBreeze => konnext_platform::theme::DesktopStyle::KdeBreeze,
            ThemePreference::WindowsFluent => konnext_platform::theme::DesktopStyle::WindowsFluent,
            ThemePreference::MacOsHig => konnext_platform::theme::DesktopStyle::MacOsHig,
        };
        let mode = match self.config.color_mode {
            ColorModePreference::System => self.detected_theme.mode,
            ColorModePreference::Light => konnext_platform::theme::ColorMode::Light,
            ColorModePreference::Dark => konnext_platform::theme::ColorMode::Dark,
        };
        let os_accent = if self.config.theme_preference == ThemePreference::Auto {
            self.detected_theme.accent
        } else {
            None
        };
        ThemeTokens::for_profile(style, mode, os_accent, self.config.subtle_glass)
    }

    #[must_use]
    pub fn active_peer(&self) -> Option<&PairedPeer> {
        self.selected_peer
            .and_then(|fp| self.peers.iter().find(|p| p.fingerprint == fp))
            .or_else(|| self.peers.first())
    }

    pub fn prepare_github_issue_url(
        &mut self,
        kind: konnext_core::debug_diag::IssueReportKind,
    ) -> String {
        let os_platform = konnext_core::debug_diag::default_os_platform();
        let url = self.phase2.debug.build_issue_url(
            kind,
            os_platform,
            env!("CARGO_PKG_VERSION"),
            &self.config_dir,
        );
        self.phase2.debug.last_opened_issue_url = Some(url.clone());
        url
    }

    #[must_use]
    pub fn is_page_enabled(&self, page: Page) -> bool {
        let module_ok = page
            .module()
            .is_none_or(|m| !self.config.disabled_modules.contains(&m));
        let scope_ok = match page.scope() {
            PageScope::Global => true,
            PageScope::Computer => self.active_peer().is_none_or(|p| is_computer_os(p.os)),
            PageScope::Phone => self
                .active_peer()
                .is_some_and(|p| konnext_core::phone_modules::is_phone_os(p.os)),
        };
        module_ok && scope_ok
    }
}
