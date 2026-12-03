use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

use iced::widget::qr_code;
use iced::window;
use konnext_core::clipboard::ClipboardEntry;
use konnext_core::engine::{DiscoveredPeer, EngineHandle, EngineSnapshot};
use konnext_core::kvm::PeerDockPlacement;
use konnext_core::shelf::{FileShelfState, TransferRecord};
use konnext_core::store::{AppConfig, ColorModePreference, PairedPeer, ThemePreference};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_platform::theme::DetectedTheme;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::ScreenEdge;
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

use crate::theme::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Connection,
    KvmMap,
    Clipboard,
    Files,
    General,
}

impl Page {
    pub const ALL: [Self; 6] = [
        Self::Overview,
        Self::Connection,
        Self::KvmMap,
        Self::Clipboard,
        Self::Files,
        Self::General,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Connection => "Connection",
            Self::KvmMap => "Monitor Map & KVM",
            Self::Clipboard => "Clipboard",
            Self::Files => "Files & Shelf",
            Self::General => "General",
        }
    }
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
    TrayEvent(konnext_platform::tray_notify::TrayCommand),
    SingleInstanceRaise,
    FileDropped(PathBuf),
    KeyShortcut(iced::keyboard::Event),

    // Pairing & connection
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

    // KVM
    DockPeerEdge(CertFingerprint, ScreenEdge),
    PortalMinChanged(String),
    PortalMaxChanged(String),
    JumpHotkeyChanged(String),
    ToggleKvmPaused(bool),

    // Clipboard
    ToggleClipSend(bool),
    ToggleClipRecv(bool),
    ClipDraftChanged(String),
    SendClipDraft,
    CopyHistoryItem(String),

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

    // Appearance & Settings
    ThemePrefChanged(ThemePreference),
    ColorModeChanged(ColorModePreference),
    ToggleSubtleGlass(bool),
    ToggleHideToTray(bool),
    DeviceNameChanged(String),
    SaveSettings,

    // Quick search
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
    pub config: AppConfig,
    pub identity_fp: CertFingerprint,
    pub device_id: String,
    pub quic_addr: std::net::SocketAddr,
    pub peers: Vec<PairedPeer>,
    pub connected: HashSet<CertFingerprint>,
    pub selected_peer: Option<CertFingerprint>,
    pub discovered: Vec<DiscoveredPeer>,
    pub local_monitors: Vec<MonitorInfo>,
    pub placements: Vec<PeerDockPlacement>,

    // Pairing form
    pub host_sas: Option<String>,
    pub host_qr: Option<qr_code::Data>,
    pub join_addr: String,
    pub join_sas: String,
    pub join_caps: CapabilitySet,
    pub join_error: Option<String>,

    // KVM form
    pub kvm_activity: KvmActivity,
    pub portal_min: String,
    pub portal_max: String,
    pub jump_hotkey: String,

    // Clipboard
    pub clip_sync: ClipSyncPolicy,
    pub clip_draft: String,
    pub clip_history: VecDeque<ClipboardEntry>,
    pub last_local_clip_hash: Option<[u8; 32]>,

    // Files & Shelf
    pub shelf: FileShelfState,
    pub transfers: Vec<TransferRecord>,
    pub offer_always_auto_accept: bool,

    // General & Search
    pub device_name_draft: String,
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
            config: snap.config,
            identity_fp: snap.identity_fp,
            device_id: snap.device_id,
            quic_addr: snap.quic_addr,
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
            kvm_activity: KvmActivity::Active,
            portal_min: "0.0".to_string(),
            portal_max: "1.0".to_string(),
            jump_hotkey: "Ctrl+Alt+1".to_string(),
            clip_sync: ClipSyncPolicy::default(),
            clip_draft: String::new(),
            clip_history: VecDeque::new(),
            last_local_clip_hash: None,
            shelf: FileShelfState::default(),
            transfers: Vec::new(),
            offer_always_auto_accept: false,
            device_name_draft,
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
}
