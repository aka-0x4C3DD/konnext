use std::collections::{HashSet, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;

use iced::widget::qr_code;
use iced::window;
use konnext_core::activity::{ActivityCategory, ActivityTimeline};
use konnext_core::clipboard::ClipboardEntry;
use konnext_core::drop_room::DropItem;
use konnext_core::engine::{DiscoveredPeer, EngineHandle, EngineSnapshot};
use konnext_core::kvm::PeerDockPlacement;
use konnext_core::modmap::{EdgeGateModifier, LogicalMod};
use konnext_core::modules::ToggleableModule;
use konnext_core::notifications::{AppRuleMode, MirroredNotification};
use konnext_core::shelf::{FileShelfState, TransferRecord};
use konnext_core::store::{AppConfig, ColorModePreference, PairedPeer, ThemePreference};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_platform::theme::DetectedTheme;
use konnext_platform::updater::ReleaseCheckResult;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::ScreenEdge;
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

use crate::theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Connection,
    Mouse,
    Keyboard,
    Remote,
    Activity,
    Clipboard,
    Notifications,
    Files,
    Drop,
    General,
    About,
}

impl Page {
    pub const ALL: [Self; 12] = [
        Self::Overview,
        Self::Connection,
        Self::Mouse,
        Self::Keyboard,
        Self::Remote,
        Self::Activity,
        Self::Clipboard,
        Self::Notifications,
        Self::Files,
        Self::Drop,
        Self::General,
        Self::About,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Connection => "Connection",
            Self::Mouse => "Mouse",
            Self::Keyboard => "Keyboard",
            Self::Remote => "Remote",
            Self::Activity => "Activity",
            Self::Clipboard => "Clipboard",
            Self::Notifications => "Notifications",
            Self::Files => "File Sharing",
            Self::Drop => "Drop",
            Self::General => "General",
            Self::About => "About",
        }
    }

    #[must_use]
    pub const fn module(self) -> Option<ToggleableModule> {
        match self {
            Self::Mouse => Some(ToggleableModule::Mouse),
            Self::Keyboard => Some(ToggleableModule::Keyboard),
            Self::Remote => Some(ToggleableModule::Remote),
            Self::Activity => Some(ToggleableModule::Activity),
            Self::Clipboard => Some(ToggleableModule::Clipboard),
            Self::Notifications => Some(ToggleableModule::Notifications),
            Self::Files => Some(ToggleableModule::Files),
            Self::Drop => Some(ToggleableModule::Drop),
            Self::Overview | Self::Connection | Self::General | Self::About => None,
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

    // Files & Shelf
    PickFilesRequested,
    FilesPicked(Vec<PathBuf>),
    RemoveShelfItem(PathBuf),
    ClearShelf,
    SendShelfToPeer,
    ToggleOfferAutoAccept(bool),
    RespondFileOffer(Uuid, bool),
    PickReceiveFolderRequested,
    ReceiveFolderPicked(Option<PathBuf>),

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

pub struct KonnextApp {
    pub main_window: Option<window::Id>,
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
    pub task_alert_title: String,
    pub task_alert_body: String,

    // Clipboard
    pub clip_sync: ClipSyncPolicy,
    pub clip_draft: String,
    pub clip_history: VecDeque<ClipboardEntry>,
    pub last_local_clip_hash: Option<[u8; 32]>,

    // Files & Shelf & Drop
    pub shelf: FileShelfState,
    pub transfers: Vec<TransferRecord>,
    pub offer_always_auto_accept: bool,
    pub drop_items: Vec<DropItem>,
    pub drop_draft: String,
    pub drop_scope: DropTargetScope,

    // General, About & Search
    pub device_name_draft: String,
    pub update_state: UpdateCheckState,
    pub update_status: String,
    pub latest_release_url: Option<String>,
    pub search_open: bool,
    pub search_query: String,
    pub banner: Option<(bool, String)>,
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
        let selected_peer = snap.peers.first().map(|p| p.fingerprint);
        let device_name_draft = snap.config.device_name.clone();
        let jump_hotkey = snap.config.keyboard.jump_hotkey.clone();
        let portal_min = format!(
            "{:.2}",
            f32::from(snap.config.mouse.portal_min_milli) / 1000.0
        );
        let portal_max = format!(
            "{:.2}",
            f32::from(snap.config.mouse.portal_max_milli) / 1000.0
        );
        let tray_status = if tray_available {
            TrayStatus::Available
        } else {
            TrayStatus::Unavailable
        };
        Self {
            main_window: None,
            page: Page::Overview,
            engine,
            ev_rx: Some(ev_rx),
            tray_rx,
            single_instance_guard,
            tray_status,
            detected_theme,
            config_dir: snap.config_dir,
            config: snap.config,
            identity_fp: snap.identity_fp,
            device_id: snap.device_id,
            quic_addr: snap.quic_addr,
            lan_ips: konnext_net::discovery::local_lan_ips(),
            peers: snap.peers,
            connected: HashSet::new(),
            selected_peer,
            discovered: Vec::new(),
            local_monitors: snap.local_monitors,
            placements: Vec::new(),
            host_sas: None,
            host_qr: None,
            join_addr: String::new(),
            join_sas: String::new(),
            join_caps: CapabilitySet::default_desk(),
            join_error: None,
            troubleshooter: TroubleshooterView::Collapsed,
            kvm_activity: KvmActivity::Active,
            portal_min,
            portal_max,
            jump_hotkey,
            remote_text_draft: String::new(),
            remote_pointer_seq: 0,
            remote_total_dx: 0,
            remote_total_dy: 0,
            activity: ActivityTimeline::default(),
            activity_filter: ActivityCategory::All,
            notifications: VecDeque::new(),
            notif_app_draft: String::new(),
            notif_rule_draft: AppRuleMode::Show,
            task_alert_title: String::new(),
            task_alert_body: String::new(),
            clip_sync: ClipSyncPolicy::default(),
            clip_draft: String::new(),
            clip_history: VecDeque::new(),
            last_local_clip_hash: None,
            shelf: FileShelfState::default(),
            transfers: Vec::new(),
            offer_always_auto_accept: false,
            drop_items: snap.drop_items,
            drop_draft: String::new(),
            drop_scope: DropTargetScope::AllPeers,
            device_name_draft,
            update_state: UpdateCheckState::Idle,
            update_status: "Not checked yet".to_string(),
            latest_release_url: None,
            search_open: false,
            search_query: String::new(),
            banner: None,
        }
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

    #[must_use]
    pub fn is_page_enabled(&self, page: Page) -> bool {
        page.module()
            .is_none_or(|m| !self.config.disabled_modules.contains(&m))
    }
}
