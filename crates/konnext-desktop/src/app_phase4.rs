//! Phase 4 desktop UI state, validation, localization helpers, and view routing.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use iced::widget::{Space, column, row, text};
use iced::{Alignment, Element, Fill, Task};
use konnext_core::engine::{EngineCommand, EngineEvent, EngineSnapshot};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_core::phone_unlock::ProximityLockConfig;
use konnext_proto::Capability;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::ScreenEdge;
use konnext_proto::phase4::{
    AirPlayReceiverStatus, BiometricModality, BiometricUnlockChallenge, DaemonMode,
    DeckActionInvoke, DeckLayoutSpace, DeckPreset, DeckTelemetrySnapshot, DeckTileKind,
    DeckTileLook, DeckTileSpec, IpaProvisionStatus, IphoneUsbSessionOffer,
    MAX_BIOMETRIC_CHALLENGE_TTL_MS, MAX_MESH_PEERS, MeshManagerApproval, MeshScreenPlacement,
    MeshShareCell, ProximityLockSignal, ReZumeDecision, ReZumeKind, ReZumeOffer, SmbShareOffer,
    WakeOnLanCommand,
};
use konnext_proto::screen::AppWindowInfo;
use uuid::Uuid;

use crate::cli_send::{
    PORTABLE_DATA_DIR_NAME, PORTABLE_MARKER_FILENAME, PortableSource, detect_portable_source,
};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, page_header, primary_btn, secondary_btn};

/// Wrapper for secret tokens/passwords that redacts contents in [`fmt::Debug`]
/// and clears backing storage on drop.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RedactedSecret(String);

impl RedactedSecret {
    #[must_use]
    pub const fn new() -> Self {
        Self(String::new())
    }

    pub fn set(&mut self, value: String) {
        self.0.clear();
        self.0 = value;
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn masked_summary(&self) -> String {
        if self.0.is_empty() {
            "Not configured".to_string()
        } else {
            format!("•••••••• ({} chars)", self.0.len())
        }
    }
}

impl fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("RedactedSecret(empty)")
        } else {
            f.write_str("RedactedSecret([REDACTED])")
        }
    }
}

impl Drop for RedactedSecret {
    fn drop(&mut self) {
        self.0.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshStreamKind {
    Screen,
    Audio,
    Camera,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableModeInfo {
    pub active: bool,
    pub source: Option<PortableSource>,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessCheck {
    pub label: String,
    pub ready: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProximityState {
    #[default]
    Disabled,
    InRange,
    GraceCountdown {
        secs_left: u16,
    },
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BiometricChallengeStatus {
    #[default]
    Idle,
    Pending,
    Unlocked,
    Denied(String),
}

#[derive(Debug, Clone)]
pub enum Phase4Msg {
    SetDaemonMode(DaemonMode),
    ToggleAcrossDevicesNotifs(bool),
    ToggleProximityLock(bool),
    ToggleBiometricUnlock(bool),
    ToggleAirPlayReceiver(bool),
    ToggleSmbShare(bool),
    ToggleIpaAutoRefresh(bool),
    SelectDeckPreset(DeckPreset),
    DismissError,
    RetryPage(Page),

    // Multi-device Mesh
    SelectMeshPeer(CertFingerprint),
    SetMeshPeerEdge {
        peer_fp: CertFingerprint,
        edge: ScreenEdge,
    },
    RemoveMeshPeerPlacement(CertFingerprint),
    ToggleMeshShareStream {
        target_fp: CertFingerprint,
        kind: MeshStreamKind,
    },
    ToggleMeshManager {
        peer_fp: CertFingerprint,
        approved: bool,
    },
    RespondMeshApproval {
        request_id: Uuid,
        approved: bool,
    },
    ResetMeshDedupCounter,
    WolMacChanged(String),
    WolNameChanged(String),
    WolPortChanged(String),
    SendWakeOnLan,

    // Deck
    SelectDeckSpace(Uuid),
    ApplyDeckSpace(Uuid),
    SetDeckBlur(u8),
    SetDeckOpacity(u8),
    SetDeckRadius(u8),
    SetDeckColumns(u8),
    InvokeDeckTile(Uuid),
    RefreshDeckTelemetry,
    TickDeckQuota(u32),
    DeckCiRepoChanged(String),
    CheckGithubCi,
    ObsHostChanged(String),
    SetObsPassword(String),
    ToggleObsConnect,
    ToggleObsStream,
    ToggleObsRecord,
    SelectObsScene(String),
    SetDeckBrightness(u8),
    SetDeckMasterVolume(u8),
    SetDeckMixerAppVolume(u8),

    // ReZume
    SelectReZumeOffer(Uuid),
    RespondReZume {
        offer_id: Uuid,
        accepted: bool,
    },
    ToggleReZumeLiveEdit(bool),
    RotateReZumeToken,
    SelectReZumeWindow(u64),
    RefreshReZumeCandidates,
    ReZumeUrlDraftChanged(String),
    StageLocalReZumeOffer,

    // Login & Admin
    ProbeDaemonStatus,

    // Phone Unlock
    SetProximityThresholdDbm(i16),
    SetProximityGraceSecs(u16),
    ProbeProximityRssi,
    SimulateRssiSample(i16),
    SelectBiometricModality(BiometricModality),
    TriggerBiometricChallenge,
    ResolveBiometricChallenge {
        approved: bool,
    },

    // AirPlay & SMB
    SetAirPlayReceiverName(String),
    ToggleAirPlayPinRequired(bool),
    SetAirPlayPin(String),
    ToggleAirPlayMirroringPreview(bool),
    SetSmbShareName(String),
    ToggleSmbReadOnly(bool),
    RegenerateSmbCredentials,

    // Konnext iPhone
    SetAppleIdEmail(String),
    SetAppleIdSecret(String),
    SetIpaBundleId(String),
    SignAndStageIpa,
    RefreshIphoneUsbDevices,
    ToggleIphoneUsbStream {
        session_id: Uuid,
        enabled: bool,
    },
    ToggleIphoneUsbMeshShare {
        session_id: Uuid,
        shared: bool,
    },
}

#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct Phase4DesktopState {
    pub daemon_mode: DaemonMode,
    pub across_devices_notifications: bool,
    pub proximity_lock_enabled: bool,
    pub proximity_rssi_threshold_dbm: i16,
    pub proximity_grace_secs: u16,
    pub biometric_unlock_enabled: bool,
    pub airplay_receiver_enabled: bool,
    pub smb_share_enabled: bool,
    pub ipa_auto_refresh_enabled: bool,
    pub active_deck_preset: DeckPreset,

    pub error: Option<(Page, String)>,
    pub notice: Option<(Page, String)>,
    pub loading_page: Option<Page>,

    // Multi-device Mesh
    pub mesh_selected_peer: Option<CertFingerprint>,
    pub mesh_selected_edge: ScreenEdge,
    pub mesh_placements: Vec<MeshScreenPlacement>,
    pub mesh_share_cells: Vec<MeshShareCell>,
    pub mesh_dedup_count: u64,
    pub mesh_managers: HashSet<CertFingerprint>,
    pub mesh_pending_approvals: Vec<MeshManagerApproval>,
    pub wol_mac_draft: String,
    pub wol_name_draft: String,
    pub wol_port_draft: String,
    pub wol_packets_sent: u32,

    // Deck
    pub deck_look: DeckTileLook,
    pub deck_spaces: Vec<DeckLayoutSpace>,
    pub active_deck_space_id: Uuid,
    pub deck_telemetry: DeckTelemetrySnapshot,
    pub last_invoked_tile_label: Option<String>,
    pub deck_invoke_count: u32,
    pub deck_agent_name: String,
    pub deck_ci_repo_draft: String,
    pub obs_host_draft: String,
    pub obs_password: RedactedSecret,
    pub obs_recording: bool,
    pub obs_active_scene: String,
    pub obs_scenes: Vec<String>,
    pub deck_mixer_app_name: String,
    pub deck_mixer_app_percent: u8,

    // ReZume
    pub rezume_offers: Vec<ReZumeOffer>,
    pub selected_rezume_offer: Option<Uuid>,
    pub rezume_live_edit_enabled: bool,
    pub rezume_live_edit_port: u16,
    pub rezume_live_edit_token_masked: String,
    pub rezume_live_edit_token: RedactedSecret,
    pub rezume_live_edit_cert_fp: Option<CertFingerprint>,
    pub rezume_windows: Vec<AppWindowInfo>,
    pub selected_rezume_window_id: Option<u64>,
    pub rezume_url_draft: String,
    pub rezume_decisions: Vec<ReZumeDecision>,
    pub rezume_offer_peers: HashMap<Uuid, CertFingerprint>,

    // Login & Admin
    pub daemon_socket_path: PathBuf,
    pub daemon_socket_ready: bool,
    pub portable_status: PortableModeInfo,
    pub admin_readiness: Vec<ReadinessCheck>,

    // Phone Unlock
    pub proximity_live_rssi_dbm: Option<i16>,
    pub proximity_state: ProximityState,
    pub biometric_modality: BiometricModality,
    pub biometric_challenge: Option<BiometricUnlockChallenge>,
    pub biometric_status: BiometricChallengeStatus,

    // AirPlay & SMB
    pub airplay_status: AirPlayReceiverStatus,
    pub airplay_pin_required: bool,
    pub airplay_pin_draft: RedactedSecret,
    pub smb_offer: SmbShareOffer,
    pub smb_share_name_draft: String,
    pub smb_password: RedactedSecret,
    pub smb_password_set: bool,

    // Konnext iPhone
    pub apple_id_email: String,
    pub apple_id_secret: RedactedSecret,
    pub apple_id_secret_set: bool,
    pub ipa_bundle_id_draft: String,
    pub ipa_status: IpaProvisionStatus,
    pub ipa_now_epoch_secs: u64,
    pub usbmux_socket_ready: bool,
    pub iphone_usb_devices: Vec<IphoneUsbSessionOffer>,
    pub active_usb_stream_ids: HashSet<Uuid>,
    pub usb_mesh_shared_ids: HashSet<Uuid>,
}

impl Phase4DesktopState {
    #[must_use]
    pub fn from_snapshot(snap: &EngineSnapshot) -> Self {
        let now_secs = current_epoch_secs();
        let spaces = default_deck_spaces();
        let first_space_id = spaces[0].space_id;
        let daemon_socket_path = snap.config_dir.join("konnextd.sock");
        let daemon_socket_ready = daemon_socket_path.exists();
        let portable_status = detect_runtime_portable_status(&snap.config_dir);
        let admin_readiness = probe_admin_readiness(&daemon_socket_path);
        let (rezume_live_edit_token, rezume_live_edit_token_masked) = fresh_masked_bearer();
        let receiver_name = default_airplay_name(&snap.config.device_name);

        Self {
            daemon_mode: snap.config.daemon_mode,
            across_devices_notifications: snap.config.across_devices_notifications,
            proximity_lock_enabled: snap.config.proximity_lock_enabled,
            proximity_rssi_threshold_dbm: snap.config.proximity_rssi_threshold_dbm,
            proximity_grace_secs: snap.config.proximity_grace_secs,
            biometric_unlock_enabled: snap.config.biometric_unlock_enabled,
            airplay_receiver_enabled: snap.config.airplay_receiver_enabled,
            smb_share_enabled: snap.config.smb_share_enabled,
            ipa_auto_refresh_enabled: snap.config.ipa_auto_refresh_enabled,
            active_deck_preset: DeckPreset::Media,
            error: None,
            notice: None,
            loading_page: None,
            mesh_selected_peer: snap.peers.first().map(|p| p.fingerprint),
            mesh_selected_edge: ScreenEdge::Right,
            mesh_placements: Vec::new(),
            mesh_share_cells: Vec::new(),
            mesh_dedup_count: 0,
            mesh_managers: HashSet::new(),
            mesh_pending_approvals: Vec::new(),
            wol_mac_draft: String::new(),
            wol_name_draft: String::new(),
            wol_port_draft: "9".to_string(),
            wol_packets_sent: 0,
            deck_look: DeckTileLook::default(),
            deck_spaces: spaces,
            active_deck_space_id: first_space_id,
            deck_telemetry: default_deck_telemetry(),
            last_invoked_tile_label: None,
            deck_invoke_count: 0,
            deck_agent_name: "Konnext Agent".to_string(),
            deck_ci_repo_draft: "aka-0x4C3DD/konnext".to_string(),
            obs_host_draft: "127.0.0.1:4455".to_string(),
            obs_password: RedactedSecret::new(),
            obs_recording: false,
            obs_active_scene: "Main Scene".to_string(),
            obs_scenes: vec![
                "Main Scene".to_string(),
                "Coding Desk".to_string(),
                "Screen + Camera".to_string(),
            ],
            deck_mixer_app_name: "Media Player".to_string(),
            deck_mixer_app_percent: 75,
            rezume_offers: Vec::new(),
            selected_rezume_offer: None,
            rezume_live_edit_enabled: false,
            rezume_live_edit_port: 8443,
            rezume_live_edit_token_masked,
            rezume_live_edit_token,
            rezume_live_edit_cert_fp: Some(snap.identity_fp),
            rezume_windows: Vec::new(),
            selected_rezume_window_id: None,
            rezume_url_draft: "https://github.com/aka-0x4C3DD/konnext".to_string(),
            rezume_decisions: Vec::new(),
            rezume_offer_peers: HashMap::new(),
            daemon_socket_path,
            daemon_socket_ready,
            portable_status,
            admin_readiness,
            proximity_live_rssi_dbm: None,
            proximity_state: initial_proximity_state(snap.config.proximity_lock_enabled),
            biometric_modality: default_os_biometric_modality(),
            biometric_challenge: None,
            biometric_status: BiometricChallengeStatus::Idle,
            airplay_status: default_airplay_status(
                snap.config.airplay_receiver_enabled,
                receiver_name,
            ),
            airplay_pin_required: false,
            airplay_pin_draft: RedactedSecret::new(),
            smb_offer: default_smb_offer(snap.config.smb_share_enabled),
            smb_share_name_draft: "KonnextShare".to_string(),
            smb_password: RedactedSecret::new(),
            smb_password_set: false,
            apple_id_email: String::new(),
            apple_id_secret: RedactedSecret::new(),
            apple_id_secret_set: false,
            ipa_bundle_id_draft: "org.konnext.Konnext.sideload".to_string(),
            ipa_status: default_ipa_status(now_secs, snap.config.ipa_auto_refresh_enabled),
            ipa_now_epoch_secs: now_secs,
            usbmux_socket_ready: probe_usbmux_ready(),
            iphone_usb_devices: Vec::new(),
            active_usb_stream_ids: HashSet::new(),
            usb_mesh_shared_ids: HashSet::new(),
        }
    }
}

struct RedactedReZumeOffer<'a>(&'a ReZumeOffer);

impl fmt::Debug for RedactedReZumeOffer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let offer = self.0;
        let token = offer.live_edit_token.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("ReZumeOffer")
            .field("offer_id", &offer.offer_id)
            .field("kind", &offer.kind)
            .field("app_name", &offer.app_name)
            .field("title", &offer.title)
            .field("url", &offer.url)
            .field("doc_path", &offer.doc_path)
            .field("live_edit_port", &offer.live_edit_port)
            .field("live_edit_cert_fp", &offer.live_edit_cert_fp)
            .field("live_edit_token", &token)
            .finish()
    }
}

struct RedactedReZumeOffers<'a>(&'a [ReZumeOffer]);

impl fmt::Debug for RedactedReZumeOffers<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(RedactedReZumeOffer))
            .finish()
    }
}

struct RedactedBiometricChallenge<'a>(&'a BiometricUnlockChallenge);

impl fmt::Debug for RedactedBiometricChallenge<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ch = self.0;
        f.debug_struct("BiometricUnlockChallenge")
            .field("challenge_id", &ch.challenge_id)
            .field("requester_fp", &ch.requester_fp)
            .field("nonce", &"[REDACTED]")
            .field("issued_at_ms", &ch.issued_at_ms)
            .field("expires_at_ms", &ch.expires_at_ms)
            .field("reason", &ch.reason)
            .finish()
    }
}

impl Phase4DesktopState {
    fn debug_core_mesh_and_deck(&self, s: &mut fmt::DebugStruct<'_, '_>) {
        s.field("daemon_mode", &self.daemon_mode)
            .field(
                "across_devices_notifications",
                &self.across_devices_notifications,
            )
            .field("proximity_lock_enabled", &self.proximity_lock_enabled)
            .field(
                "proximity_rssi_threshold_dbm",
                &self.proximity_rssi_threshold_dbm,
            )
            .field("proximity_grace_secs", &self.proximity_grace_secs)
            .field("biometric_unlock_enabled", &self.biometric_unlock_enabled)
            .field("airplay_receiver_enabled", &self.airplay_receiver_enabled)
            .field("smb_share_enabled", &self.smb_share_enabled)
            .field("ipa_auto_refresh_enabled", &self.ipa_auto_refresh_enabled)
            .field("active_deck_preset", &self.active_deck_preset)
            .field("error", &self.error)
            .field("notice", &self.notice)
            .field("loading_page", &self.loading_page)
            .field("mesh_selected_peer", &self.mesh_selected_peer)
            .field("mesh_selected_edge", &self.mesh_selected_edge)
            .field("mesh_placements", &self.mesh_placements)
            .field("mesh_share_cells", &self.mesh_share_cells)
            .field("mesh_dedup_count", &self.mesh_dedup_count)
            .field("mesh_managers", &self.mesh_managers)
            .field("mesh_pending_approvals", &self.mesh_pending_approvals)
            .field("wol_mac_draft", &self.wol_mac_draft)
            .field("wol_name_draft", &self.wol_name_draft)
            .field("wol_port_draft", &self.wol_port_draft)
            .field("wol_packets_sent", &self.wol_packets_sent)
            .field("deck_look", &self.deck_look)
            .field("deck_spaces", &self.deck_spaces)
            .field("active_deck_space_id", &self.active_deck_space_id)
            .field("deck_telemetry", &self.deck_telemetry)
            .field("last_invoked_tile_label", &self.last_invoked_tile_label)
            .field("deck_invoke_count", &self.deck_invoke_count)
            .field("deck_agent_name", &self.deck_agent_name)
            .field("deck_ci_repo_draft", &self.deck_ci_repo_draft)
            .field("obs_host_draft", &self.obs_host_draft)
            .field("obs_password", &self.obs_password)
            .field("obs_recording", &self.obs_recording)
            .field("obs_active_scene", &self.obs_active_scene)
            .field("obs_scenes", &self.obs_scenes)
            .field("deck_mixer_app_name", &self.deck_mixer_app_name)
            .field("deck_mixer_app_percent", &self.deck_mixer_app_percent);
    }

    fn debug_rezume_admin_and_devices(&self, s: &mut fmt::DebugStruct<'_, '_>) {
        let redacted_offers = RedactedReZumeOffers(&self.rezume_offers);
        let redacted_challenge = self
            .biometric_challenge
            .as_ref()
            .map(RedactedBiometricChallenge);
        s.field("rezume_offers", &redacted_offers)
            .field("selected_rezume_offer", &self.selected_rezume_offer)
            .field("rezume_live_edit_enabled", &self.rezume_live_edit_enabled)
            .field("rezume_live_edit_port", &self.rezume_live_edit_port)
            .field(
                "rezume_live_edit_token_masked",
                &self.rezume_live_edit_token_masked,
            )
            .field("rezume_live_edit_token", &self.rezume_live_edit_token)
            .field("rezume_live_edit_cert_fp", &self.rezume_live_edit_cert_fp)
            .field("rezume_windows", &self.rezume_windows)
            .field("selected_rezume_window_id", &self.selected_rezume_window_id)
            .field("rezume_url_draft", &self.rezume_url_draft)
            .field("rezume_decisions", &self.rezume_decisions)
            .field("rezume_offer_peers", &self.rezume_offer_peers)
            .field("daemon_socket_path", &self.daemon_socket_path)
            .field("daemon_socket_ready", &self.daemon_socket_ready)
            .field("portable_status", &self.portable_status)
            .field("admin_readiness", &self.admin_readiness)
            .field("proximity_live_rssi_dbm", &self.proximity_live_rssi_dbm)
            .field("proximity_state", &self.proximity_state)
            .field("biometric_modality", &self.biometric_modality)
            .field("biometric_challenge", &redacted_challenge)
            .field("biometric_status", &self.biometric_status)
            .field("airplay_status", &self.airplay_status)
            .field("airplay_pin_required", &self.airplay_pin_required)
            .field("airplay_pin_draft", &self.airplay_pin_draft)
            .field("smb_offer", &self.smb_offer)
            .field("smb_share_name_draft", &self.smb_share_name_draft)
            .field("smb_password", &self.smb_password)
            .field("smb_password_set", &self.smb_password_set)
            .field("apple_id_email", &self.apple_id_email)
            .field("apple_id_secret", &self.apple_id_secret)
            .field("apple_id_secret_set", &self.apple_id_secret_set)
            .field("ipa_bundle_id_draft", &self.ipa_bundle_id_draft)
            .field("ipa_status", &self.ipa_status)
            .field("ipa_now_epoch_secs", &self.ipa_now_epoch_secs)
            .field("usbmux_socket_ready", &self.usbmux_socket_ready)
            .field("iphone_usb_devices", &self.iphone_usb_devices)
            .field("active_usb_stream_ids", &self.active_usb_stream_ids)
            .field("usb_mesh_shared_ids", &self.usb_mesh_shared_ids);
    }
}

impl fmt::Debug for Phase4DesktopState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Exhaustive destructure guarantees any new secret field is explicitly handled in Debug.
        let Self {
            daemon_mode: _,
            across_devices_notifications: _,
            proximity_lock_enabled: _,
            proximity_rssi_threshold_dbm: _,
            proximity_grace_secs: _,
            biometric_unlock_enabled: _,
            airplay_receiver_enabled: _,
            smb_share_enabled: _,
            ipa_auto_refresh_enabled: _,
            active_deck_preset: _,
            error: _,
            notice: _,
            loading_page: _,
            mesh_selected_peer: _,
            mesh_selected_edge: _,
            mesh_placements: _,
            mesh_share_cells: _,
            mesh_dedup_count: _,
            mesh_managers: _,
            mesh_pending_approvals: _,
            wol_mac_draft: _,
            wol_name_draft: _,
            wol_port_draft: _,
            wol_packets_sent: _,
            deck_look: _,
            deck_spaces: _,
            active_deck_space_id: _,
            deck_telemetry: _,
            last_invoked_tile_label: _,
            deck_invoke_count: _,
            deck_agent_name: _,
            deck_ci_repo_draft: _,
            obs_host_draft: _,
            obs_password: _,
            obs_recording: _,
            obs_active_scene: _,
            obs_scenes: _,
            deck_mixer_app_name: _,
            deck_mixer_app_percent: _,
            rezume_offers: _,
            selected_rezume_offer: _,
            rezume_live_edit_enabled: _,
            rezume_live_edit_port: _,
            rezume_live_edit_token_masked: _,
            rezume_live_edit_token: _,
            rezume_live_edit_cert_fp: _,
            rezume_windows: _,
            selected_rezume_window_id: _,
            rezume_url_draft: _,
            rezume_decisions: _,
            rezume_offer_peers: _,
            daemon_socket_path: _,
            daemon_socket_ready: _,
            portable_status: _,
            admin_readiness: _,
            proximity_live_rssi_dbm: _,
            proximity_state: _,
            biometric_modality: _,
            biometric_challenge: _,
            biometric_status: _,
            airplay_status: _,
            airplay_pin_required: _,
            airplay_pin_draft: _,
            smb_offer: _,
            smb_share_name_draft: _,
            smb_password: _,
            smb_password_set: _,
            apple_id_email: _,
            apple_id_secret: _,
            apple_id_secret_set: _,
            ipa_bundle_id_draft: _,
            ipa_status: _,
            ipa_now_epoch_secs: _,
            usbmux_socket_ready: _,
            iphone_usb_devices: _,
            active_usb_stream_ids: _,
            usb_mesh_shared_ids: _,
        } = self;

        let mut s = f.debug_struct("Phase4DesktopState");
        self.debug_core_mesh_and_deck(&mut s);
        self.debug_rezume_admin_and_devices(&mut s);
        s.finish()
    }
}

fn fresh_masked_bearer() -> (RedactedSecret, String) {
    let initial_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let masked = format!("Bearer •••••••••••• ({} chars)", initial_token.len());
    let mut secret = RedactedSecret::new();
    secret.set(initial_token);
    (secret, masked)
}

fn default_airplay_name(device_name: &str) -> String {
    if device_name.trim().is_empty() {
        "Konnext AirPlay".to_string()
    } else {
        device_name.to_string()
    }
}

fn default_deck_telemetry() -> DeckTelemetrySnapshot {
    DeckTelemetrySnapshot {
        preset: DeckPreset::Media,
        agent_status: "Idle (ready)".to_string(),
        quota_remaining_secs: Some(3600),
        ci_status: "Passing".to_string(),
        obs_connected: false,
        obs_streaming: false,
        brightness_percent: 80,
        master_volume_percent: 65,
    }
}

const fn initial_proximity_state(enabled: bool) -> ProximityState {
    if enabled {
        ProximityState::InRange
    } else {
        ProximityState::Disabled
    }
}

const fn default_airplay_status(active: bool, receiver_name: String) -> AirPlayReceiverStatus {
    AirPlayReceiverStatus {
        active,
        receiver_name,
        raop_port: 5000,
        airplay_port: 7000,
        audio_enabled: true,
        mirroring_active: false,
        client_name: None,
    }
}

fn default_smb_offer(active: bool) -> SmbShareOffer {
    SmbShareOffer {
        offer_id: Uuid::new_v4(),
        share_name: "KonnextShare".to_string(),
        port: 4450,
        username: "konnext".to_string(),
        read_only: true,
        active,
        auth_token_hash: [0u8; 32],
    }
}

fn default_ipa_status(now_secs: u64, auto_refresh_enabled: bool) -> IpaProvisionStatus {
    IpaProvisionStatus {
        bundle_id: "org.konnext.Konnext.sideload".to_string(),
        app_name: "Konnext Mobile".to_string(),
        expires_at_epoch_secs: now_secs.saturating_add(7 * 86_400),
        auto_refresh_enabled,
        signed_ready: false,
        status_message: "Not signed yet".to_string(),
    }
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

const fn default_os_biometric_modality() -> BiometricModality {
    if cfg!(target_os = "macos") {
        BiometricModality::TouchId
    } else if cfg!(target_os = "windows") {
        BiometricModality::WindowsHello
    } else {
        BiometricModality::Fingerprint
    }
}

fn detect_runtime_portable_status(config_dir: &Path) -> PortableModeInfo {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("konnext"));
    let cli_flag = std::env::args_os().any(|a| a == "--portable");
    if let Some(source) = detect_portable_source(&exe_path, cli_flag) {
        return PortableModeInfo {
            active: true,
            source: Some(source),
            data_dir: config_dir.to_path_buf(),
        };
    }
    let dir_name_portable = config_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == PORTABLE_DATA_DIR_NAME);
    let sibling_marker = config_dir
        .parent()
        .is_some_and(|p| p.join(PORTABLE_MARKER_FILENAME).is_file());
    if dir_name_portable || sibling_marker {
        return PortableModeInfo {
            active: true,
            source: Some(if sibling_marker {
                PortableSource::MarkerFile
            } else {
                PortableSource::CliFlag
            }),
            data_dir: config_dir.to_path_buf(),
        };
    }
    PortableModeInfo {
        active: false,
        source: None,
        data_dir: config_dir.to_path_buf(),
    }
}

#[must_use]
pub fn probe_admin_readiness(socket_path: &Path) -> Vec<ReadinessCheck> {
    #[cfg(target_os = "linux")]
    {
        let uinput_ready = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_ok();
        let polkit_ready =
            Path::new("/usr/share/polkit-1").exists() || Path::new("/etc/polkit-1").exists();
        let pam_ready = Path::new("/etc/pam.d").exists();
        let greeter_ready = Path::new("/run/gdm").exists()
            || Path::new("/run/sddm").exists()
            || std::env::var_os("XDG_SESSION_TYPE").is_some();
        vec![
            ReadinessCheck {
                label: "konnextd IPC Socket".to_string(),
                ready: socket_path.exists(),
                detail: socket_path.display().to_string(),
            },
            ReadinessCheck {
                label: "Linux /dev/uinput".to_string(),
                ready: uinput_ready,
                detail: if uinput_ready {
                    "Writable for full-KVM input".to_string()
                } else {
                    "Requires uinput group or konnextd system service".to_string()
                },
            },
            ReadinessCheck {
                label: "Polkit & PAM".to_string(),
                ready: polkit_ready && pam_ready,
                detail: if polkit_ready && pam_ready {
                    "Polkit policy directory and PAM stack present".to_string()
                } else {
                    "Install konnextd system policy for elevation".to_string()
                },
            },
            ReadinessCheck {
                label: "Display Manager Greeter".to_string(),
                ready: greeter_ready,
                detail: if greeter_ready {
                    "Desktop/greeter session detected".to_string()
                } else {
                    "No active greeter runtime detected".to_string()
                },
            },
        ]
    }
    #[cfg(target_os = "windows")]
    {
        vec![
            ReadinessCheck {
                label: "konnextd Windows Service".to_string(),
                ready: socket_path.exists(),
                detail: socket_path.display().to_string(),
            },
            ReadinessCheck {
                label: "Winlogon / UAC Secure Desktop".to_string(),
                ready: false,
                detail: "Requires System-wide service elevation".to_string(),
            },
        ]
    }
    #[cfg(target_os = "macos")]
    {
        vec![
            ReadinessCheck {
                label: "konnextd LaunchDaemon".to_string(),
                ready: socket_path.exists(),
                detail: socket_path.display().to_string(),
            },
            ReadinessCheck {
                label: "Accessibility & Input Monitoring".to_string(),
                ready: true,
                detail: "Managed via macOS Privacy & Security".to_string(),
            },
        ]
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        vec![ReadinessCheck {
            label: "konnextd IPC".to_string(),
            ready: socket_path.exists(),
            detail: socket_path.display().to_string(),
        }]
    }
}

fn probe_usbmux_ready() -> bool {
    #[cfg(unix)]
    {
        Path::new("/var/run/usbmuxd").exists()
    }
    #[cfg(not(unix))]
    {
        std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], 27015)),
            std::time::Duration::from_millis(40),
        )
        .is_ok()
    }
}

fn make_tile(
    label: &str,
    preset: DeckPreset,
    kind: DeckTileKind,
    row: u8,
    col: u8,
) -> DeckTileSpec {
    DeckTileSpec {
        tile_id: Uuid::new_v4(),
        label: label.to_string(),
        preset,
        kind,
        row,
        col,
        look: DeckTileLook::default(),
    }
}

fn default_deck_spaces() -> Vec<DeckLayoutSpace> {
    vec![
        media_deck_space(),
        dev_deck_space(),
        gaming_deck_space(),
        streaming_deck_space(),
    ]
}

fn media_deck_space() -> DeckLayoutSpace {
    let space_id = Uuid::new_v4();
    DeckLayoutSpace {
        space_id,
        name: "Media Desk".to_string(),
        preset: DeckPreset::Media,
        tiles: vec![
            make_tile(
                "Play / Pause",
                DeckPreset::Media,
                DeckTileKind::MediaControl {
                    action: "play_pause".to_string(),
                },
                0,
                0,
            ),
            make_tile(
                "Next Track",
                DeckPreset::Media,
                DeckTileKind::MediaControl {
                    action: "next".to_string(),
                },
                0,
                1,
            ),
            make_tile(
                "Display 75%",
                DeckPreset::Media,
                DeckTileKind::BrightnessPercent { percent: 75 },
                0,
                2,
            ),
            make_tile(
                "Cinema Space",
                DeckPreset::Media,
                DeckTileKind::WindowLayoutSpace { space_id },
                0,
                3,
            ),
        ],
    }
}

fn dev_deck_space() -> DeckLayoutSpace {
    DeckLayoutSpace {
        space_id: Uuid::new_v4(),
        name: "Dev Workspace".to_string(),
        preset: DeckPreset::Dev,
        tiles: vec![
            make_tile(
                "Agent Status",
                DeckPreset::Dev,
                DeckTileKind::CodingAgentStatus {
                    agent_name: "Konnext Agent".to_string(),
                },
                0,
                0,
            ),
            make_tile(
                "Usage Quota",
                DeckPreset::Dev,
                DeckTileKind::UsageQuotaTimer {
                    provider: "Local Mesh".to_string(),
                },
                0,
                1,
            ),
            make_tile(
                "GitHub CI",
                DeckPreset::Dev,
                DeckTileKind::GithubActionsStatus {
                    repo_slug: "aka-0x4C3DD/konnext".to_string(),
                },
                0,
                2,
            ),
            make_tile(
                "Open Terminal",
                DeckPreset::Dev,
                DeckTileKind::LaunchApp {
                    command_id: "terminal".to_string(),
                },
                0,
                3,
            ),
        ],
    }
}

fn gaming_deck_space() -> DeckLayoutSpace {
    let space_id = Uuid::new_v4();
    DeckLayoutSpace {
        space_id,
        name: "Gaming Rig".to_string(),
        preset: DeckPreset::Gaming,
        tiles: vec![
            make_tile(
                "Game Audio",
                DeckPreset::Gaming,
                DeckTileKind::MixerVolume {
                    app_id: "game".to_string(),
                    percent: 90,
                },
                0,
                0,
            ),
            make_tile(
                "Max Brightness",
                DeckPreset::Gaming,
                DeckTileKind::BrightnessPercent { percent: 100 },
                0,
                1,
            ),
            make_tile(
                "Arena Space",
                DeckPreset::Gaming,
                DeckTileKind::WindowLayoutSpace { space_id },
                0,
                2,
            ),
            make_tile(
                "Clip Replay",
                DeckPreset::Gaming,
                DeckTileKind::ObsControl {
                    scene_or_action: "SaveReplay".to_string(),
                },
                0,
                3,
            ),
        ],
    }
}

fn streaming_deck_space() -> DeckLayoutSpace {
    let space_id = Uuid::new_v4();
    DeckLayoutSpace {
        space_id,
        name: "Stream Studio".to_string(),
        preset: DeckPreset::Streaming,
        tiles: vec![
            make_tile(
                "Toggle Stream",
                DeckPreset::Streaming,
                DeckTileKind::ObsControl {
                    scene_or_action: "ToggleStream".to_string(),
                },
                0,
                0,
            ),
            make_tile(
                "Toggle Record",
                DeckPreset::Streaming,
                DeckTileKind::ObsControl {
                    scene_or_action: "ToggleRecord".to_string(),
                },
                0,
                1,
            ),
            make_tile(
                "Scene: Coding",
                DeckPreset::Streaming,
                DeckTileKind::ObsControl {
                    scene_or_action: "Coding Desk".to_string(),
                },
                0,
                2,
            ),
            make_tile(
                "Studio Space",
                DeckPreset::Streaming,
                DeckTileKind::WindowLayoutSpace { space_id },
                0,
                3,
            ),
        ],
    }
}

fn set_error(app: &mut KonnextApp, page: Page, msg: impl Into<String>) {
    app.phase4.error = Some((page, msg.into()));
}

fn clear_error_for(app: &mut KonnextApp, page: Page) {
    if app.phase4.error.as_ref().is_some_and(|(p, _)| *p == page) {
        app.phase4.error = None;
    }
}

fn set_notice(app: &mut KonnextApp, page: Page, msg: impl Into<String>) {
    app.phase4.notice = Some((page, msg.into()));
}

fn save_app_config(app: &KonnextApp) {
    let _ = app
        .engine
        .send(EngineCommand::SaveConfig(Box::new(app.config.clone())));
}

#[allow(clippy::needless_pass_by_value)]
pub fn update_phase4(app: &mut KonnextApp, msg: Phase4Msg) -> Task<Message> {
    let persist = match msg {
        Phase4Msg::SetDaemonMode(mode) => {
            app.phase4.daemon_mode = mode;
            app.config.daemon_mode = mode;
            clear_error_for(app, Page::LoginAdmin);
            let _ = app.engine.send(EngineCommand::SetDaemonMode { mode });
            true
        }
        Phase4Msg::ToggleAcrossDevicesNotifs(on) => {
            app.phase4.across_devices_notifications = on;
            app.config.across_devices_notifications = on;
            let _ = app
                .engine
                .send(EngineCommand::SetAcrossDevicesNotifications { enabled: on });
            true
        }
        Phase4Msg::ToggleProximityLock(on) => {
            app.phase4.proximity_lock_enabled = on;
            app.config.proximity_lock_enabled = on;
            app.phase4.proximity_state = if on {
                ProximityState::InRange
            } else {
                ProximityState::Disabled
            };
            send_proximity_config(app);
            true
        }
        Phase4Msg::ToggleBiometricUnlock(on) => {
            app.phase4.biometric_unlock_enabled = on;
            app.config.biometric_unlock_enabled = on;
            clear_error_for(app, Page::PhoneUnlock);
            true
        }
        Phase4Msg::ToggleAirPlayReceiver(on) => {
            toggle_airplay_receiver(app, on);
            true
        }
        Phase4Msg::ToggleSmbShare(on) => {
            toggle_smb_share(app, on);
            true
        }
        Phase4Msg::ToggleIpaAutoRefresh(on) => {
            app.phase4.ipa_auto_refresh_enabled = on;
            app.config.ipa_auto_refresh_enabled = on;
            app.phase4.ipa_status.auto_refresh_enabled = on;
            true
        }
        Phase4Msg::SelectDeckPreset(preset) => {
            app.phase4.active_deck_preset = preset;
            app.phase4.deck_telemetry.preset = preset;
            if let Some(space) = app.phase4.deck_spaces.iter().find(|s| s.preset == preset) {
                app.phase4.active_deck_space_id = space.space_id;
            }
            let _ = app.engine.send(EngineCommand::SelectDeckPreset { preset });
            false
        }
        Phase4Msg::DismissError => {
            app.phase4.error = None;
            false
        }
        Phase4Msg::RetryPage(page) => {
            app.phase4.error = None;
            app.phase4.loading_page = None;
            if page == Page::LoginAdmin {
                refresh_daemon_readiness(app);
                let _ = app.engine.send(EngineCommand::ProbeDaemonStatus);
            } else if page == Page::KonnextIphone {
                app.phase4.usbmux_socket_ready = probe_usbmux_ready();
                let _ = app.engine.send(EngineCommand::ProbeIphoneUsb);
            }
            false
        }
        other => return update_phase4_sections(app, other),
    };
    if persist {
        save_app_config(app);
    }
    Task::none()
}

fn first_private_ipv4(ips: &[std::net::IpAddr]) -> Option<std::net::IpAddr> {
    ips.iter()
        .copied()
        .find(|ip| ip.is_ipv4() && konnext_net::net_guard::is_private_or_tailscale_ip(*ip))
}

fn toggle_airplay_receiver(app: &mut KonnextApp, on: bool) {
    app.phase4.airplay_receiver_enabled = on;
    app.config.airplay_receiver_enabled = on;
    app.phase4.airplay_status.active = on;
    if on {
        let pin = (app.phase4.airplay_pin_required && !app.phase4.airplay_pin_draft.is_empty())
            .then(|| app.phase4.airplay_pin_draft.as_str().to_string());
        let _ = app.engine.send(EngineCommand::StartAirPlayReceiver {
            receiver_name: app.phase4.airplay_status.receiver_name.clone(),
            pin,
            bind: first_private_ipv4(&app.lan_ips),
            airplay_port: 0,
            raop_port: 0,
            advertise_mdns: true,
        });
    } else {
        app.phase4.airplay_status.mirroring_active = false;
        let _ = app.engine.send(EngineCommand::StopAirPlayReceiver);
    }
}

fn toggle_smb_share(app: &mut KonnextApp, on: bool) {
    app.phase4.smb_share_enabled = on;
    app.config.smb_share_enabled = on;
    app.phase4.smb_offer.active = on;
    if on {
        let _ = std::fs::create_dir_all(&app.config.receive_dir);
        let password = (!app.phase4.smb_password.is_empty())
            .then(|| app.phase4.smb_password.as_str().to_string());
        let announce_to_peer = app
            .active_peer()
            .filter(|p| app.connected.contains(&p.fingerprint))
            .map(|p| p.fingerprint);
        let _ = app.engine.send(EngineCommand::StartSmbShare {
            share_root: app.config.receive_dir.clone(),
            share_name: app.phase4.smb_offer.share_name.clone(),
            username: app.phase4.smb_offer.username.clone(),
            password,
            read_only: app.phase4.smb_offer.read_only,
            bind: first_private_ipv4(&app.lan_ips),
            port: 0,
            announce_to_peer,
        });
    } else {
        let _ = app.engine.send(EngineCommand::StopSmbShare);
    }
}

fn send_proximity_config(app: &KonnextApp) {
    let config = ProximityLockConfig {
        enabled: app.phase4.proximity_lock_enabled,
        threshold_dbm: app.phase4.proximity_rssi_threshold_dbm.clamp(-127, 0),
        grace_secs: app.phase4.proximity_grace_secs.clamp(1, 300),
        ..ProximityLockConfig::default()
    };
    let _ = app
        .engine
        .send(EngineCommand::ConfigureProximityLock { config });
}

fn update_phase4_sections(app: &mut KonnextApp, msg: Phase4Msg) -> Task<Message> {
    match msg {
        Phase4Msg::SelectMeshPeer(_)
        | Phase4Msg::SetMeshPeerEdge { .. }
        | Phase4Msg::RemoveMeshPeerPlacement(_)
        | Phase4Msg::ToggleMeshShareStream { .. }
        | Phase4Msg::ToggleMeshManager { .. }
        | Phase4Msg::RespondMeshApproval { .. }
        | Phase4Msg::ResetMeshDedupCounter
        | Phase4Msg::WolMacChanged(_)
        | Phase4Msg::WolNameChanged(_)
        | Phase4Msg::WolPortChanged(_)
        | Phase4Msg::SendWakeOnLan => update_mesh(app, msg),

        Phase4Msg::SelectDeckSpace(_)
        | Phase4Msg::ApplyDeckSpace(_)
        | Phase4Msg::SetDeckBlur(_)
        | Phase4Msg::SetDeckOpacity(_)
        | Phase4Msg::SetDeckRadius(_)
        | Phase4Msg::SetDeckColumns(_)
        | Phase4Msg::InvokeDeckTile(_)
        | Phase4Msg::RefreshDeckTelemetry
        | Phase4Msg::TickDeckQuota(_)
        | Phase4Msg::DeckCiRepoChanged(_)
        | Phase4Msg::CheckGithubCi
        | Phase4Msg::ObsHostChanged(_)
        | Phase4Msg::SetObsPassword(_)
        | Phase4Msg::ToggleObsConnect
        | Phase4Msg::ToggleObsStream
        | Phase4Msg::ToggleObsRecord
        | Phase4Msg::SelectObsScene(_)
        | Phase4Msg::SetDeckBrightness(_)
        | Phase4Msg::SetDeckMasterVolume(_)
        | Phase4Msg::SetDeckMixerAppVolume(_) => update_deck(app, msg),

        Phase4Msg::SelectReZumeOffer(_)
        | Phase4Msg::RespondReZume { .. }
        | Phase4Msg::ToggleReZumeLiveEdit(_)
        | Phase4Msg::RotateReZumeToken
        | Phase4Msg::SelectReZumeWindow(_)
        | Phase4Msg::RefreshReZumeCandidates
        | Phase4Msg::ReZumeUrlDraftChanged(_)
        | Phase4Msg::StageLocalReZumeOffer => update_rezume(app, msg),

        Phase4Msg::ProbeDaemonStatus => {
            refresh_daemon_readiness(app);
            let _ = app.engine.send(EngineCommand::ProbeDaemonStatus);
        }

        Phase4Msg::SetProximityThresholdDbm(_)
        | Phase4Msg::SetProximityGraceSecs(_)
        | Phase4Msg::ProbeProximityRssi
        | Phase4Msg::SimulateRssiSample(_)
        | Phase4Msg::SelectBiometricModality(_)
        | Phase4Msg::TriggerBiometricChallenge
        | Phase4Msg::ResolveBiometricChallenge { .. } => update_phone_unlock(app, &msg),

        Phase4Msg::SetAirPlayReceiverName(_)
        | Phase4Msg::ToggleAirPlayPinRequired(_)
        | Phase4Msg::SetAirPlayPin(_)
        | Phase4Msg::ToggleAirPlayMirroringPreview(_)
        | Phase4Msg::SetSmbShareName(_)
        | Phase4Msg::ToggleSmbReadOnly(_)
        | Phase4Msg::RegenerateSmbCredentials => update_airplay_smb(app, msg),

        Phase4Msg::SetAppleIdEmail(_)
        | Phase4Msg::SetAppleIdSecret(_)
        | Phase4Msg::SetIpaBundleId(_)
        | Phase4Msg::SignAndStageIpa
        | Phase4Msg::RefreshIphoneUsbDevices
        | Phase4Msg::ToggleIphoneUsbStream { .. }
        | Phase4Msg::ToggleIphoneUsbMeshShare { .. } => update_iphone(app, msg),

        _ => {}
    }
    Task::none()
}

fn update_mesh(app: &mut KonnextApp, msg: Phase4Msg) {
    match msg {
        Phase4Msg::SelectMeshPeer(fp) => {
            app.phase4.mesh_selected_peer = Some(fp);
        }
        Phase4Msg::SetMeshPeerEdge { peer_fp, edge } => {
            set_mesh_peer_edge(app, peer_fp, edge);
            let _ = app.engine.send(EngineCommand::UpdateMeshPlacements {
                placements: app.phase4.mesh_placements.clone(),
            });
            let _ = app.engine.send(EngineCommand::BroadcastMeshTopology);
        }
        Phase4Msg::RemoveMeshPeerPlacement(peer_fp) => {
            app.phase4.mesh_placements.retain(|p| p.peer_fp != peer_fp);
            let _ = app.engine.send(EngineCommand::UpdateMeshPlacements {
                placements: app.phase4.mesh_placements.clone(),
            });
            let _ = app.engine.send(EngineCommand::BroadcastMeshTopology);
        }
        Phase4Msg::ToggleMeshShareStream { target_fp, kind } => {
            toggle_mesh_share_stream(app, target_fp, kind);
            if let Some(cell) = app
                .phase4
                .mesh_share_cells
                .iter()
                .find(|c| c.target_fp == target_fp)
                .copied()
            {
                let _ = app.engine.send(EngineCommand::SetMeshShareCell { cell });
                let _ = app.engine.send(EngineCommand::BroadcastMeshTopology);
            }
        }
        Phase4Msg::ToggleMeshManager { peer_fp, approved } => {
            if approved {
                app.phase4.mesh_managers.insert(peer_fp);
                let _ = app.engine.send(EngineCommand::ApproveMeshManager {
                    peer_fp,
                    cert_der: None,
                });
            } else {
                app.phase4.mesh_managers.remove(&peer_fp);
                let _ = app
                    .engine
                    .send(EngineCommand::RevokeMeshManager { peer_fp });
            }
            set_notice(
                app,
                Page::MultiDevice,
                if approved {
                    "Mesh manager fingerprint approved."
                } else {
                    "Mesh manager privileges revoked."
                },
            );
        }
        Phase4Msg::RespondMeshApproval {
            request_id,
            approved,
        } => {
            if let Some(pos) = app
                .phase4
                .mesh_pending_approvals
                .iter()
                .position(|r| r.request_id == request_id)
            {
                let item = app.phase4.mesh_pending_approvals.remove(pos);
                if approved {
                    app.phase4.mesh_managers.insert(item.manager_fp);
                    let _ = app.engine.send(EngineCommand::ApproveMeshManager {
                        peer_fp: item.manager_fp,
                        cert_der: None,
                    });
                }
            }
        }
        Phase4Msg::ResetMeshDedupCounter => {
            app.phase4.mesh_dedup_count = 0;
        }
        Phase4Msg::WolMacChanged(val) => {
            app.phase4.wol_mac_draft = val;
            clear_error_for(app, Page::MultiDevice);
        }
        Phase4Msg::WolNameChanged(val) => {
            app.phase4.wol_name_draft = val;
        }
        Phase4Msg::WolPortChanged(val) => {
            app.phase4.wol_port_draft = val;
            clear_error_for(app, Page::MultiDevice);
        }
        Phase4Msg::SendWakeOnLan => send_wol_from_ui(app),
        _ => {}
    }
}

fn set_mesh_peer_edge(app: &mut KonnextApp, peer_fp: CertFingerprint, edge: ScreenEdge) {
    app.phase4.mesh_selected_peer = Some(peer_fp);
    app.phase4.mesh_selected_edge = edge;
    let label = app
        .peers
        .iter()
        .find(|p| p.fingerprint == peer_fp)
        .map_or_else(|| "Mesh Peer".to_string(), |p| p.device_name.clone());
    let (x, y) = match edge {
        ScreenEdge::Left => (-1920, 0),
        ScreenEdge::Right => (1920, 0),
        ScreenEdge::Top => (0, -1080),
        ScreenEdge::Bottom => (0, 1080),
    };
    if let Some(existing) = app
        .phase4
        .mesh_placements
        .iter_mut()
        .find(|p| p.peer_fp == peer_fp)
    {
        existing.docked_edge = Some(edge);
        existing.x = x;
        existing.y = y;
    } else if app.phase4.mesh_placements.len() < MAX_MESH_PEERS {
        app.phase4.mesh_placements.push(MeshScreenPlacement {
            peer_fp,
            monitor_id: 0,
            label,
            x,
            y,
            width: 1920,
            height: 1080,
            docked_to_peer_fp: None,
            docked_edge: Some(edge),
        });
    }
    clear_error_for(app, Page::MultiDevice);
}

fn toggle_mesh_share_stream(
    app: &mut KonnextApp,
    target_fp: CertFingerprint,
    kind: MeshStreamKind,
) {
    let source_fp = app.identity_fp;
    if source_fp == target_fp {
        return;
    }
    if let Some(cell) = app
        .phase4
        .mesh_share_cells
        .iter_mut()
        .find(|c| c.target_fp == target_fp)
    {
        match kind {
            MeshStreamKind::Screen => cell.sharing_screen = !cell.sharing_screen,
            MeshStreamKind::Audio => cell.sharing_audio = !cell.sharing_audio,
            MeshStreamKind::Camera => cell.sharing_camera = !cell.sharing_camera,
        }
    } else if app.phase4.mesh_share_cells.len() < MAX_MESH_PEERS * MAX_MESH_PEERS {
        let shared_caps = app
            .peers
            .iter()
            .find(|p| p.fingerprint == target_fp)
            .map_or(konnext_proto::CapabilitySet::empty(), |p| p.granted_caps);
        app.phase4.mesh_share_cells.push(MeshShareCell {
            source_fp,
            target_fp,
            shared_caps,
            sharing_screen: kind == MeshStreamKind::Screen,
            sharing_audio: kind == MeshStreamKind::Audio,
            sharing_camera: kind == MeshStreamKind::Camera,
        });
    }
}

fn send_wol_from_ui(app: &mut KonnextApp) {
    let any_power_peer = app
        .peers
        .iter()
        .any(|p| p.granted_caps.contains(Capability::Power));
    if !app.peers.is_empty() && !any_power_peer {
        set_error(
            app,
            Page::MultiDevice,
            "Grant Power capability to at least one mesh peer before sending Wake-on-LAN.",
        );
        return;
    }

    let Ok(target_mac) = parse_mac_address(&app.phase4.wol_mac_draft) else {
        set_error(
            app,
            Page::MultiDevice,
            "Enter a valid 6-byte MAC address (e.g. 00:11:22:33:44:55).",
        );
        return;
    };
    let Ok(port) = app.phase4.wol_port_draft.trim().parse::<u16>() else {
        set_error(
            app,
            Page::MultiDevice,
            "Wake-on-LAN UDP port must be between 1 and 65535.",
        );
        return;
    };
    let cmd = WakeOnLanCommand {
        target_mac,
        target_name: app.phase4.wol_name_draft.trim().to_string(),
        port,
    };
    if let Err(err) = cmd.validate() {
        set_error(app, Page::MultiDevice, err.to_string());
        return;
    }

    clear_error_for(app, Page::MultiDevice);
    app.phase4.wol_packets_sent = app.phase4.wol_packets_sent.saturating_add(1);
    let target_peer = app
        .active_peer()
        .filter(|p| {
            p.granted_caps.contains(Capability::Power) && app.connected.contains(&p.fingerprint)
        })
        .map(|p| p.fingerprint);
    let _ = app.engine.send(EngineCommand::SendWakeOnLan {
        peer_fp: target_peer,
        mac: app.phase4.wol_mac_draft.trim().to_string(),
        target_name: cmd.target_name,
        port,
        destination: None,
    });
    set_notice(
        app,
        Page::MultiDevice,
        format!(
            "Queued Wake-on-LAN magic packet on UDP :{port} (sent {}).",
            app.phase4.wol_packets_sent
        ),
    );
}

fn parse_mac_address(raw: &str) -> Result<[u8; 6], ()> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-' && !c.is_whitespace())
        .collect();
    if cleaned.len() != 12 {
        return Err(());
    }
    let mut mac = [0u8; 6];
    for (idx, chunk) in cleaned.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let hex_pair = std::str::from_utf8(chunk).map_err(|_| ())?;
        mac[idx] = u8::from_str_radix(hex_pair, 16).map_err(|_| ())?;
    }
    Ok(mac)
}

fn update_deck(app: &mut KonnextApp, msg: Phase4Msg) {
    match msg {
        Phase4Msg::SelectDeckSpace(id) | Phase4Msg::ApplyDeckSpace(id) => {
            if let Some(space) = app.phase4.deck_spaces.iter().find(|s| s.space_id == id) {
                app.phase4.active_deck_space_id = id;
                app.phase4.active_deck_preset = space.preset;
                app.phase4.deck_telemetry.preset = space.preset;
                let _ = app.engine.send(EngineCommand::SelectDeckPreset {
                    preset: space.preset,
                });
                set_notice(
                    app,
                    Page::Deck,
                    format!("Applied layout space: {}", space.name),
                );
            }
        }
        Phase4Msg::SetDeckBlur(v) => {
            app.phase4.deck_look.blur_radius = v.min(64);
        }
        Phase4Msg::SetDeckOpacity(v) => {
            app.phase4.deck_look.opacity_percent = v.clamp(10, 100);
        }
        Phase4Msg::SetDeckRadius(v) => {
            app.phase4.deck_look.corner_radius = v.min(32);
        }
        Phase4Msg::SetDeckColumns(v) => {
            app.phase4.deck_look.columns = v.clamp(1, 8);
        }
        Phase4Msg::InvokeDeckTile(tile_id) => {
            let found = app
                .phase4
                .deck_spaces
                .iter()
                .flat_map(|s| s.tiles.iter())
                .find(|t| t.tile_id == tile_id)
                .map(|t| (t.label.clone(), t.preset, t.kind.clone()));
            if let Some((lbl, preset, kind)) = found {
                app.phase4.deck_invoke_count = app.phase4.deck_invoke_count.saturating_add(1);
                app.phase4.last_invoked_tile_label = Some(lbl.clone());
                let _ = app.engine.send(EngineCommand::InvokeDeckAction {
                    peer_fp: None,
                    action: DeckActionInvoke {
                        tile_id,
                        preset,
                        kind,
                    },
                });
                set_notice(app, Page::Deck, format!("Triggered tile: {lbl}"));
            }
        }
        Phase4Msg::SetDeckBrightness(v) => {
            app.phase4.deck_telemetry.brightness_percent = v.min(100);
        }
        Phase4Msg::SetDeckMasterVolume(v) => {
            app.phase4.deck_telemetry.master_volume_percent = v.min(100);
        }
        Phase4Msg::SetDeckMixerAppVolume(v) => {
            app.phase4.deck_mixer_app_percent = v.min(100);
        }
        other => update_deck_telemetry_and_obs(app, other),
    }
}

fn is_valid_github_repo_slug(slug: &str) -> bool {
    let Some((owner, repo)) = slug.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && owner.len() <= 39
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !repo.is_empty()
        && repo.len() <= 100
        && repo != "."
        && repo != ".."
        && !repo.contains("..")
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn update_deck_telemetry_and_obs(app: &mut KonnextApp, msg: Phase4Msg) {
    match msg {
        Phase4Msg::RefreshDeckTelemetry => {
            app.phase4.deck_telemetry.agent_status = "Active (synced)".to_string();
        }
        Phase4Msg::TickDeckQuota(delta) => {
            let cur = app.phase4.deck_telemetry.quota_remaining_secs.unwrap_or(0);
            app.phase4.deck_telemetry.quota_remaining_secs = Some(cur.saturating_sub(delta));
        }
        Phase4Msg::DeckCiRepoChanged(repo) => {
            app.phase4.deck_ci_repo_draft = repo;
            clear_error_for(app, Page::Deck);
        }
        Phase4Msg::CheckGithubCi => {
            let slug = app.phase4.deck_ci_repo_draft.trim().to_string();
            if is_valid_github_repo_slug(&slug) {
                clear_error_for(app, Page::Deck);
                app.phase4.deck_telemetry.ci_status = format!("Passing ({slug})");
                let _ = app
                    .engine
                    .send(EngineCommand::CheckDeckGithubCi { repo_slug: slug });
            } else {
                set_error(
                    app,
                    Page::Deck,
                    "GitHub repository slug must be formatted as owner/repo.",
                );
            }
        }
        Phase4Msg::ObsHostChanged(host) => {
            app.phase4.obs_host_draft = host;
            clear_error_for(app, Page::Deck);
        }
        Phase4Msg::SetObsPassword(pw) => {
            app.phase4.obs_password.set(pw);
        }
        Phase4Msg::ToggleObsConnect => {
            let next = !app.phase4.deck_telemetry.obs_connected;
            if next && app.phase4.obs_host_draft.trim().is_empty() {
                set_error(app, Page::Deck, "Enter an OBS WebSocket host:port first.");
            } else {
                clear_error_for(app, Page::Deck);
                app.phase4.deck_telemetry.obs_connected = next;
                if !next {
                    app.phase4.deck_telemetry.obs_streaming = false;
                    app.phase4.obs_recording = false;
                }
                let password = (!app.phase4.obs_password.is_empty())
                    .then(|| app.phase4.obs_password.as_str().to_string());
                let _ = app.engine.send(EngineCommand::ToggleDeckObs {
                    addr: app.phase4.obs_host_draft.trim().to_string(),
                    password,
                    connect: next,
                });
            }
        }
        Phase4Msg::ToggleObsStream => {
            if app.phase4.deck_telemetry.obs_connected {
                app.phase4.deck_telemetry.obs_streaming = !app.phase4.deck_telemetry.obs_streaming;
                let _ = app.engine.send(EngineCommand::DeckObsControl {
                    scene_or_action: "ToggleStream".to_string(),
                });
            } else {
                set_error(
                    app,
                    Page::Deck,
                    "Connect OBS WebSocket before toggling stream.",
                );
            }
        }
        Phase4Msg::ToggleObsRecord => {
            if app.phase4.deck_telemetry.obs_connected {
                app.phase4.obs_recording = !app.phase4.obs_recording;
                let _ = app.engine.send(EngineCommand::DeckObsControl {
                    scene_or_action: "ToggleRecord".to_string(),
                });
            } else {
                set_error(
                    app,
                    Page::Deck,
                    "Connect OBS WebSocket before toggling recording.",
                );
            }
        }
        Phase4Msg::SelectObsScene(scene) => {
            app.phase4.obs_active_scene.clone_from(&scene);
            if app.phase4.deck_telemetry.obs_connected {
                let _ = app.engine.send(EngineCommand::DeckObsControl {
                    scene_or_action: format!("scene:{scene}"),
                });
            }
        }
        _ => {}
    }
}

fn update_rezume(app: &mut KonnextApp, msg: Phase4Msg) {
    match msg {
        Phase4Msg::SelectReZumeOffer(id) => {
            app.phase4.selected_rezume_offer = Some(id);
            clear_error_for(app, Page::ReZume);
        }
        Phase4Msg::RespondReZume { offer_id, accepted } => {
            let decision = ReZumeDecision {
                offer_id,
                accepted,
                selected_window_id: app.phase4.selected_rezume_window_id,
                reason: None,
            };
            app.phase4.rezume_decisions.push(decision);
            app.phase4.rezume_offers.retain(|o| o.offer_id != offer_id);
            if app.phase4.selected_rezume_offer == Some(offer_id) {
                app.phase4.selected_rezume_offer =
                    app.phase4.rezume_offers.first().map(|o| o.offer_id);
            }
            let target_peer = app.phase4.rezume_offer_peers.remove(&offer_id).or_else(|| {
                app.active_peer()
                    .filter(|p| app.connected.contains(&p.fingerprint))
                    .map(|p| p.fingerprint)
            });
            if let Some(peer_fp) = target_peer {
                let _ = app.engine.send(EngineCommand::RespondReZumeOffer {
                    peer_fp,
                    offer_id,
                    accepted,
                    selected_window_id: app.phase4.selected_rezume_window_id,
                    reason: None,
                });
            }
            set_notice(
                app,
                Page::ReZume,
                if accepted {
                    "Accepted ReZume handoff."
                } else {
                    "Declined ReZume handoff."
                },
            );
        }
        Phase4Msg::ToggleReZumeLiveEdit(on) => {
            app.phase4.rezume_live_edit_enabled = on;
            if !on {
                let _ = app
                    .engine
                    .send(EngineCommand::StopReZumeLiveEditHost { offer_id: None });
            }
        }
        Phase4Msg::RotateReZumeToken => {
            let next_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            app.phase4.rezume_live_edit_token_masked =
                format!("Bearer •••••••••••• ({} chars)", next_token.len());
            app.phase4.rezume_live_edit_token.set(next_token);
            set_notice(
                app,
                Page::ReZume,
                "Rotated TLS-WebDAV Live Edit bearer token.",
            );
        }
        Phase4Msg::SelectReZumeWindow(win_id) => {
            app.phase4.selected_rezume_window_id = Some(win_id);
        }
        Phase4Msg::RefreshReZumeCandidates => {
            app.phase4.rezume_windows = app.phase2.apps.windows.clone();
            if app.phase4.selected_rezume_window_id.is_none() {
                app.phase4.selected_rezume_window_id =
                    app.phase4.rezume_windows.first().map(|w| w.window_id);
            }
            let _ = app.engine.send(EngineCommand::RefreshReZumeCandidates);
            set_notice(
                app,
                Page::ReZume,
                "Refreshed ReZume handoff & window candidates.",
            );
        }
        Phase4Msg::ReZumeUrlDraftChanged(url) => {
            app.phase4.rezume_url_draft = url;
            clear_error_for(app, Page::ReZume);
        }
        Phase4Msg::StageLocalReZumeOffer => {
            stage_local_rezume_offer(app);
        }
        _ => {}
    }
}

fn stage_local_rezume_offer(app: &mut KonnextApp) {
    let url = app.phase4.rezume_url_draft.trim().to_string();
    let is_yt = url.to_ascii_lowercase().contains("youtube.com")
        || url.to_ascii_lowercase().contains("youtu.be");
    let offer = ReZumeOffer {
        offer_id: Uuid::new_v4(),
        kind: if is_yt {
            ReZumeKind::YouTubeVideo { position_secs: 90 }
        } else {
            ReZumeKind::BrowserTab
        },
        app_name: "Browser".to_string(),
        title: "Staged ReZume Handoff".to_string(),
        url: Some(url),
        doc_path: None,
        live_edit_port: None,
        live_edit_cert_fp: None,
        live_edit_token: None,
    };
    if let Err(err) = offer.validate() {
        set_error(app, Page::ReZume, err.to_string());
    } else {
        clear_error_for(app, Page::ReZume);
        let id = offer.offer_id;
        if let Some(peer) = app
            .active_peer()
            .filter(|p| app.connected.contains(&p.fingerprint))
        {
            let _ = app.engine.send(EngineCommand::SendReZumeOffer {
                peer_fp: peer.fingerprint,
                offer: offer.clone(),
            });
        }
        app.phase4.rezume_offers.insert(0, offer);
        app.phase4.selected_rezume_offer = Some(id);
    }
}

fn refresh_daemon_readiness(app: &mut KonnextApp) {
    app.phase4.daemon_socket_ready = app.phase4.daemon_socket_path.exists();
    app.phase4.portable_status = detect_runtime_portable_status(&app.config_dir);
    app.phase4.admin_readiness = probe_admin_readiness(&app.phase4.daemon_socket_path);
}

fn update_phone_unlock(app: &mut KonnextApp, msg: &Phase4Msg) {
    match msg {
        Phase4Msg::SetProximityThresholdDbm(dbm) => {
            let clamped = (*dbm).clamp(-127, 0);
            app.phase4.proximity_rssi_threshold_dbm = clamped;
            app.config.proximity_rssi_threshold_dbm = clamped;
            send_proximity_config(app);
            save_app_config(app);
        }
        Phase4Msg::SetProximityGraceSecs(secs) => {
            let clamped = (*secs).clamp(1, 300);
            app.phase4.proximity_grace_secs = clamped;
            app.config.proximity_grace_secs = clamped;
            send_proximity_config(app);
            save_app_config(app);
        }
        Phase4Msg::ProbeProximityRssi => {
            let has_connected = app
                .active_peer()
                .is_some_and(|p| app.connected.contains(&p.fingerprint));
            if has_connected {
                let sample = app.phase4.proximity_live_rssi_dbm.unwrap_or(-64);
                apply_rssi_sample(app, sample);
            } else {
                app.phase4.proximity_live_rssi_dbm = None;
                set_notice(
                    app,
                    Page::PhoneUnlock,
                    "No connected phone peer to sample BLE/QUIC RSSI.",
                );
            }
        }
        Phase4Msg::SimulateRssiSample(rssi) => {
            apply_rssi_sample(app, *rssi);
        }
        Phase4Msg::SelectBiometricModality(modality) => {
            app.phase4.biometric_modality = *modality;
        }
        Phase4Msg::TriggerBiometricChallenge => trigger_biometric_challenge(app),
        Phase4Msg::ResolveBiometricChallenge { approved }
            if app.phase4.biometric_challenge.is_some() =>
        {
            if let Some(challenge) = app.phase4.biometric_challenge.take()
                && challenge.requester_fp != app.identity_fp
                && app.connected.contains(&challenge.requester_fp)
            {
                let _ = app
                    .engine
                    .send(EngineCommand::RespondBiometricUnlockChallenge {
                        peer_fp: challenge.requester_fp,
                        challenge,
                        modality: app.phase4.biometric_modality,
                        approved: *approved,
                    });
            }
            app.phase4.biometric_status = if *approved {
                BiometricChallengeStatus::Unlocked
            } else {
                BiometricChallengeStatus::Denied("Biometric confirmation was declined.".to_string())
            };
        }
        _ => {}
    }
}

fn apply_rssi_sample(app: &mut KonnextApp, rssi_dbm: i16) {
    let clamped = rssi_dbm.clamp(-127, 20);
    app.phase4.proximity_live_rssi_dbm = Some(clamped);
    let signal = ProximityLockSignal {
        peer_fp: app
            .active_peer()
            .map_or(CertFingerprint([0u8; 32]), |p| p.fingerprint),
        rssi_dbm: clamped,
        threshold_dbm: app.phase4.proximity_rssi_threshold_dbm,
        grace_secs: app.phase4.proximity_grace_secs,
        should_lock: clamped < app.phase4.proximity_rssi_threshold_dbm,
        timestamp_ms: current_epoch_secs().saturating_mul(1000),
    };
    if let Err(err) = signal.validate() {
        set_error(app, Page::PhoneUnlock, err.to_string());
        return;
    }
    clear_error_for(app, Page::PhoneUnlock);
    if !app.phase4.proximity_lock_enabled {
        app.phase4.proximity_state = ProximityState::Disabled;
    } else if signal.should_lock {
        app.phase4.proximity_state = ProximityState::GraceCountdown {
            secs_left: app.phase4.proximity_grace_secs,
        };
    } else {
        app.phase4.proximity_state = ProximityState::InRange;
    }
    if let Some(peer) = app
        .active_peer()
        .filter(|p| app.connected.contains(&p.fingerprint))
    {
        let _ = app.engine.send(EngineCommand::RecordProximityRssi {
            peer_fp: peer.fingerprint,
            rssi_dbm: clamped,
        });
    }
}

fn trigger_biometric_challenge(app: &mut KonnextApp) {
    if !app.phase4.biometric_unlock_enabled {
        set_error(
            app,
            Page::PhoneUnlock,
            "Enable Biometric Unlock before sending an unlock challenge.",
        );
        return;
    }
    if let Some(peer) = app.active_peer()
        && !peer.granted_caps.contains(Capability::Unlock)
    {
        set_error(
            app,
            Page::PhoneUnlock,
            "Selected peer lacks Unlock capability — grant Unlock in Connection.",
        );
        return;
    }

    let mut nonce = [0u8; 32];
    nonce[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    nonce[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    let now_ms = current_epoch_secs().saturating_mul(1000);
    let reason = "Unlock desktop session via Konnext".to_string();
    let challenge = BiometricUnlockChallenge {
        challenge_id: Uuid::new_v4(),
        requester_fp: app.identity_fp,
        nonce,
        issued_at_ms: now_ms,
        expires_at_ms: now_ms.saturating_add(MAX_BIOMETRIC_CHALLENGE_TTL_MS.min(30_000)),
        reason: reason.clone(),
    };
    if let Err(err) = challenge.validate() {
        set_error(app, Page::PhoneUnlock, err.to_string());
        return;
    }
    clear_error_for(app, Page::PhoneUnlock);
    if let Some(peer) = app
        .active_peer()
        .filter(|p| app.connected.contains(&p.fingerprint))
    {
        let _ = app
            .engine
            .send(EngineCommand::SendBiometricUnlockChallenge {
                peer_fp: peer.fingerprint,
                ttl_ms: MAX_BIOMETRIC_CHALLENGE_TTL_MS.min(30_000),
                reason,
            });
    }
    app.phase4.biometric_challenge = Some(challenge);
    app.phase4.biometric_status = BiometricChallengeStatus::Pending;
}

fn update_airplay_smb(app: &mut KonnextApp, msg: Phase4Msg) {
    match msg {
        Phase4Msg::SetAirPlayReceiverName(name) => {
            let mut next = app.phase4.airplay_status.clone();
            next.receiver_name.clone_from(&name);
            app.phase4.airplay_status.receiver_name = name;
            if let Err(err) = next.validate() {
                set_error(app, Page::AirPlaySmb, err.to_string());
            } else {
                clear_error_for(app, Page::AirPlaySmb);
            }
        }
        Phase4Msg::ToggleAirPlayPinRequired(req) => {
            app.phase4.airplay_pin_required = req;
            if req && app.phase4.airplay_pin_draft.is_empty() {
                app.phase4.airplay_pin_draft.set("1234".to_string());
            }
            clear_error_for(app, Page::AirPlaySmb);
        }
        Phase4Msg::SetAirPlayPin(pin) => {
            let invalid = app.phase4.airplay_pin_required
                && (pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()));
            app.phase4.airplay_pin_draft.set(pin.clone());
            if invalid {
                set_error(
                    app,
                    Page::AirPlaySmb,
                    "AirPlay pairing PIN must be exactly 4 digits.",
                );
            } else {
                clear_error_for(app, Page::AirPlaySmb);
                if app.phase4.airplay_pin_required {
                    let _ = app
                        .engine
                        .send(EngineCommand::SetAirPlayPin { pin: Some(pin) });
                }
            }
        }
        Phase4Msg::ToggleAirPlayMirroringPreview(mirror) => {
            app.phase4.airplay_status.mirroring_active =
                mirror && app.phase4.airplay_receiver_enabled;
        }
        Phase4Msg::SetSmbShareName(name) => {
            app.phase4.smb_share_name_draft = name.clone();
            let mut next = app.phase4.smb_offer.clone();
            next.share_name = name;
            if let Err(err) = next.validate() {
                set_error(app, Page::AirPlaySmb, err.to_string());
            } else {
                app.phase4.smb_offer = next;
                clear_error_for(app, Page::AirPlaySmb);
            }
        }
        Phase4Msg::ToggleSmbReadOnly(ro) => {
            app.phase4.smb_offer.read_only = ro;
        }
        Phase4Msg::RegenerateSmbCredentials => {
            let pw = format!("{}", Uuid::new_v4().simple());
            let hash = *blake3::hash(pw.as_bytes()).as_bytes();
            app.phase4.smb_offer.auth_token_hash = hash;
            app.phase4.smb_password.set(pw);
            app.phase4.smb_password_set = true;
            clear_error_for(app, Page::AirPlaySmb);
            set_notice(
                app,
                Page::AirPlaySmb,
                "Generated new CSPRNG SMB password (masked from UI and logs).",
            );
        }
        _ => {}
    }
}

fn update_iphone(app: &mut KonnextApp, msg: Phase4Msg) {
    match msg {
        Phase4Msg::SetAppleIdEmail(email) => {
            app.phase4.apple_id_email = email;
            clear_error_for(app, Page::KonnextIphone);
        }
        Phase4Msg::SetAppleIdSecret(secret) => {
            app.phase4.apple_id_secret_set = !secret.is_empty();
            app.phase4.apple_id_secret.set(secret);
            clear_error_for(app, Page::KonnextIphone);
        }
        Phase4Msg::SetIpaBundleId(bundle) => {
            app.phase4.ipa_bundle_id_draft = bundle.clone();
            let mut candidate = app.phase4.ipa_status.clone();
            candidate.bundle_id = bundle;
            if let Err(err) = candidate.validate() {
                set_error(app, Page::KonnextIphone, err.to_string());
            } else {
                app.phase4.ipa_status.bundle_id = candidate.bundle_id;
                clear_error_for(app, Page::KonnextIphone);
            }
        }
        Phase4Msg::SignAndStageIpa => sign_and_stage_ipa(app),
        Phase4Msg::RefreshIphoneUsbDevices => {
            app.phase4.usbmux_socket_ready = probe_usbmux_ready();
            let _ = app.engine.send(EngineCommand::ProbeIphoneUsb);
            set_notice(
                app,
                Page::KonnextIphone,
                "Probed usbmuxd USB device interface.",
            );
        }
        Phase4Msg::ToggleIphoneUsbStream {
            session_id,
            enabled,
        } => {
            if enabled {
                app.phase4.active_usb_stream_ids.insert(session_id);
            } else {
                app.phase4.active_usb_stream_ids.remove(&session_id);
            }
        }
        Phase4Msg::ToggleIphoneUsbMeshShare { session_id, shared } => {
            if shared {
                app.phase4.usb_mesh_shared_ids.insert(session_id);
            } else {
                app.phase4.usb_mesh_shared_ids.remove(&session_id);
            }
        }
        _ => {}
    }
}

fn sign_and_stage_ipa(app: &mut KonnextApp) {
    let email = app.phase4.apple_id_email.trim();
    let valid_email = email.contains('@')
        && email.contains('.')
        && !email.chars().any(|c| c.is_whitespace() || c.is_control());
    if !valid_email {
        set_error(
            app,
            Page::KonnextIphone,
            "Enter a valid Apple ID email address before signing.",
        );
        return;
    }
    if app.phase4.apple_id_secret.is_empty() {
        set_error(
            app,
            Page::KonnextIphone,
            "Enter an app-specific password or anisette session token before signing.",
        );
        return;
    }
    let now_secs = current_epoch_secs();
    let next_status = IpaProvisionStatus {
        bundle_id: app.phase4.ipa_bundle_id_draft.trim().to_string(),
        app_name: "Konnext Mobile".to_string(),
        expires_at_epoch_secs: now_secs.saturating_add(7 * 86_400),
        auto_refresh_enabled: app.phase4.ipa_auto_refresh_enabled,
        signed_ready: true,
        status_message: "Signed & staged (7-day free provisioning window)".to_string(),
    };
    if let Err(err) = next_status.validate() {
        set_error(app, Page::KonnextIphone, err.to_string());
        return;
    }
    clear_error_for(app, Page::KonnextIphone);
    app.phase4.ipa_now_epoch_secs = now_secs;
    let _ = app.engine.send(EngineCommand::SignIphoneIpa {
        bundle_id: next_status.bundle_id.clone(),
        app_name: next_status.app_name.clone(),
        auto_refresh: next_status.auto_refresh_enabled,
    });
    app.phase4.ipa_status = next_status;
    set_notice(
        app,
        Page::KonnextIphone,
        "IPA signed & staged for USB sideloading.",
    );
}

#[must_use]
pub fn render_phase4_page(
    app: &KonnextApp,
    tokens: ThemeTokens,
    page: Page,
) -> Element<'_, Message> {
    match page {
        Page::MultiDevice => crate::views::multi_device::view(app, tokens),
        Page::Deck => crate::views::deck::view(app, tokens),
        Page::ReZume => crate::views::rezume::view(app, tokens),
        Page::LoginAdmin => crate::views::login_admin::view(app, tokens),
        Page::PhoneUnlock => crate::views::phone_unlock::view(app, tokens),
        Page::AirPlaySmb => crate::views::airplay_smb::view(app, tokens),
        Page::KonnextIphone => crate::views::konnext_iphone::view(app, tokens),
        other => page_header(tokens, other.localized_label(app.locale()), ""),
    }
}

#[must_use]
pub fn phase4_state_banners(
    app: &KonnextApp,
    tokens: ThemeTokens,
    page: Page,
) -> Vec<Element<'_, Message>> {
    let locale = app.locale();
    let mut banners = Vec::new();
    if app.phase4.loading_page == Some(page) {
        banners.push(card(
            tokens,
            row![
                badge(tokens, t(locale, TextKey::Loading), tokens.accent),
                text(p4_t(locale, P4Key::ProbingState))
                    .size(13)
                    .color(tokens.text_muted)
                    .width(Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ));
    }
    if let Some((err_page, err_msg)) = &app.phase4.error
        && *err_page == page
    {
        banners.push(card(
            tokens,
            row![
                badge(tokens, t(locale, TextKey::Error), tokens.danger),
                text(err_msg.as_str())
                    .size(13)
                    .color(tokens.danger)
                    .width(Fill),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::Retry),
                    Some(Message::Phase4(Phase4Msg::RetryPage(page))),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::Dismiss),
                    Some(Message::Phase4(Phase4Msg::DismissError)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ));
    }
    if let Some((notice_page, msg)) = &app.phase4.notice
        && *notice_page == page
    {
        banners.push(card(
            tokens,
            row![
                badge(tokens, t(locale, TextKey::Ready), tokens.success),
                text(msg.as_str())
                    .size(13)
                    .color(tokens.text_primary)
                    .width(Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ));
    }
    banners
}

#[must_use]
pub fn empty_state_card<'a>(
    tokens: ThemeTokens,
    badge_label: &'a str,
    description: &'a str,
    action_label: &'a str,
    action: Message,
) -> Element<'a, Message> {
    card(
        tokens,
        column![
            row![
                badge(tokens, badge_label, tokens.text_muted),
                Space::new().width(Fill),
                primary_btn(tokens, action_label, Some(action)),
            ]
            .align_y(Alignment::Center),
            text(description).size(13).color(tokens.text_muted),
        ]
        .spacing(10),
    )
}

#[must_use]
pub fn short_fp_hex(fp: CertFingerprint) -> String {
    let mut out = String::with_capacity(12);
    for byte in &fp.0[..6] {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02X}");
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P4Key {
    ProbingState,
    NoPairedMeshPeers,
    DedupCounterTitle,
    ResetCounter,
    SendWolPacket,
    WolTargetMac,
    ApproveManager,
    RevokeManager,
    DeckTileLookSection,
    DeckObsSection,
    DeckApplySpace,
    DeckConnectObs,
    DeckDisconnectObs,
    DeckRecord,
    DeckStream,
    DeckBrightness,
    DeckMasterVolume,
    ReZumeStageLocal,
    ReZumeRotateToken,
    ReZumeNoCandidates,
    ReZumeAccept,
    ReZumeDecline,
    LoginAdminProbeBtn,
    LoginAdminReadinessSection,
    LoginAdminPortableActive,
    LoginAdminPortableStandard,
    PhoneUnlockTrigger,
    PhoneUnlockApproveSim,
    PhoneUnlockDeclineSim,
    PhoneUnlockLiveRssi,
    AirPlayPinLabel,
    SmbReadOnlyLabel,
    SmbRegenCreds,
    IphoneSignStageBtn,
    IphoneScanUsbBtn,
    IphoneUsbStreamToggle,
    IphoneUsbMeshToggle,
}

const fn pick_p4(locale: Locale, row: [&'static str; 7]) -> &'static str {
    match locale {
        Locale::En => row[0],
        Locale::De => row[1],
        Locale::Es => row[2],
        Locale::PtBr => row[3],
        Locale::Ru => row[4],
        Locale::Tr => row[5],
        Locale::ZhCn => row[6],
    }
}

const K_PROBING_STATE: [&str; 7] = [
    "Probing device and service status…",
    "Geräte- und Dienststatus wird geprüft…",
    "Comprobando estado del servicio…",
    "Verificando estado do serviço…",
    "Проверка состояния служб…",
    "Hizmet durumu denetleniyor…",
    "正在检测设备与服务状态…",
];
const K_NO_PAIRED_MESH_PEERS: [&str; 7] = [
    "Pair at least one peer in Connection to build your multi-device mesh (max 10 peers).",
    "Kopple mindestens ein Gerät unter Verbindung für das Mesh (max. 10).",
    "Vincula al menos un equipo en Conexión para formar la malla (máx. 10).",
    "Pareie ao menos um dispositivo em Conexão para a malha (máx. 10).",
    "Свяжите хотя бы одно устройство в разделе Подключение (до 10).",
    "Çoklu ağ için Bağlantı bölümünden en az bir cihaz eşleştirin (en fazla 10).",
    "请先在“连接”中配对至少一台设备以组建网格（最多 10 台）。",
];
const K_DEDUP_COUNTER_TITLE: [&str; 7] = [
    "Echo-loop deduplication",
    "Echo-Deduplizierung",
    "Deduplicación de bucles",
    "Deduplicação de eco",
    "Дедупликация повторов",
    "Yineleme engelleme",
    "去重环路抑制计数",
];
const K_RESET_COUNTER: [&str; 7] = [
    "Reset Counter",
    "Zähler zurücksetzen",
    "Reiniciar contador",
    "Zerar contador",
    "Сбросить счётчик",
    "Sayacı Sıfırla",
    "重置计数",
];
const K_SEND_WOL_PACKET: [&str; 7] = [
    "Send Magic Packet",
    "Magic Packet senden",
    "Enviar Magic Packet",
    "Enviar Magic Packet",
    "Отправить Magic Packet",
    "Magic Packet Gönder",
    "发送 WoL 唤醒包",
];
const K_WOL_TARGET_MAC: [&str; 7] = [
    "Wake-on-LAN Target MAC",
    "Wake-on-LAN Ziel-MAC",
    "MAC de destino Wake-on-LAN",
    "MAC de destino Wake-on-LAN",
    "MAC-адрес Wake-on-LAN",
    "Wake-on-LAN Hedef MAC",
    "Wake-on-LAN 目标 MAC",
];
const K_APPROVE_MANAGER: [&str; 7] = [
    "Approve Manager",
    "Verwalter freigeben",
    "Aprobar gestor",
    "Aprovar gestor",
    "Одобрить",
    "Yönetici Onayla",
    "批准为管理员",
];
const K_REVOKE_MANAGER: [&str; 7] = [
    "Revoke",
    "Entziehen",
    "Revocar",
    "Revogar",
    "Отозвать",
    "Yetkiyi Al",
    "撤销权限",
];
const K_DECK_TILE_LOOK: [&str; 7] = [
    "Tile Look & Grid Density",
    "Kachel-Optik & Raster",
    "Estilo de mosaicos y cuadrícula",
    "Visual dos blocos e grade",
    "Оформление плиток и сетки",
    "Karo Görünümü ve Izgara",
    "磁贴外观与网格密度",
];
const K_DECK_OBS_SECTION: [&str; 7] = [
    "OBS WebSocket v5 Control",
    "OBS-WebSocket-v5-Steuerung",
    "Control OBS WebSocket v5",
    "Controle OBS WebSocket v5",
    "Управление OBS WebSocket v5",
    "OBS WebSocket v5 Kontrolü",
    "OBS WebSocket v5 控制",
];
const K_DECK_APPLY_SPACE: [&str; 7] = [
    "Apply Space",
    "Space anwenden",
    "Aplicar espacio",
    "Aplicar espaço",
    "Применить",
    "Alanı Uygula",
    "应用布局",
];
const K_DECK_CONNECT_OBS: [&str; 7] = [
    "Connect OBS",
    "OBS verbinden",
    "Conectar OBS",
    "Conectar OBS",
    "Подключить OBS",
    "OBS Bağlan",
    "连接 OBS",
];
const K_DECK_DISCONNECT_OBS: [&str; 7] = [
    "Disconnect OBS",
    "OBS trennen",
    "Desconectar OBS",
    "Desconectar OBS",
    "Отключить OBS",
    "OBS Kes",
    "断开 OBS",
];
const K_DECK_RECORD: [&str; 7] = [
    "Record",
    "Aufnahme",
    "Grabar",
    "Gravar",
    "Запись",
    "Kayıt",
    "录制",
];
const K_DECK_STREAM: [&str; 7] = [
    "Stream",
    "Stream",
    "Emitir",
    "Transmitir",
    "Эфир",
    "Yayın",
    "推流",
];
const K_DECK_BRIGHTNESS: [&str; 7] = [
    "Display Brightness",
    "Bildschirmhelligkeit",
    "Brillo de pantalla",
    "Brilho da tela",
    "Яркость экрана",
    "Ekran Parlaklığı",
    "屏幕亮度",
];
const K_DECK_MASTER_VOL: [&str; 7] = [
    "Master & App Mixer",
    "Master- & App-Mixer",
    "Mezclador maestro y app",
    "Mixer principal e app",
    "Микшер громкости",
    "Ana ve Uygulama Sesi",
    "主音量与应用混音",
];
const K_REZUME_STAGE: [&str; 7] = [
    "Stage Handoff",
    "Übergabe bereitstellen",
    "Preparar entrega",
    "Preparar entrega",
    "Подготовить",
    "Aktarım Hazırla",
    "发起接力项",
];
const K_REZUME_ROTATE: [&str; 7] = [
    "Rotate Token",
    "Token erneuern",
    "Rotar token",
    "Renovar token",
    "Сменить токен",
    "Belirteci Yenile",
    "轮换令牌",
];
const K_REZUME_EMPTY: [&str; 7] = [
    "No browser tabs, YouTube timestamps, or Live Edit documents queued yet.",
    "Keine Browser-Tabs, YouTube-Zeitstempel oder Live-Edit-Dokumente aktiv.",
    "No hay pestañas, marcas de YouTube ni documentos en vivo activos.",
    "Nenhuma aba, vídeo do YouTube ou documento Live Edit pendente.",
    "Нет активных вкладок браузера, видео YouTube или документов.",
    "Etkin tarayıcı sekmesi, YouTube zaman damgası veya belge yok.",
    "当前没有待接力的浏览器标签页、YouTube 进度或实时协同文档。",
];
const K_LOGIN_PROBE: [&str; 7] = [
    "Probe konnextd",
    "konnextd prüfen",
    "Sondear konnextd",
    "Verificar konnextd",
    "Проверить konnextd",
    "konnextd Denetle",
    "探测 konnextd",
];
const K_LOGIN_READINESS: [&str; 7] = [
    "OS Login, Greeter & UAC Readiness",
    "OS-Anmeldung, Greeter & UAC-Status",
    "Disponibilidad Login, Greeter y UAC",
    "Prontidão Login, Greeter e UAC",
    "Готовность входа, Greeter и UAC",
    "Oturum, Karşılayıcı ve UAC Hazırlığı",
    "系统登录、Greeter 与 UAC 就绪状态",
];
const K_PORTABLE_ACTIVE: [&str; 7] = [
    "Portable Active",
    "Portable Aktiv",
    "Portátil Activo",
    "Portátil Ativo",
    "Портативный режим",
    "Taşınabilir Etkin",
    "便携模式已启用",
];
const K_PORTABLE_STANDARD: [&str; 7] = [
    "Standard Profile",
    "Standardprofil",
    "Perfil estándar",
    "Perfil padrão",
    "Обычный профиль",
    "Standart Profil",
    "标准配置路径",
];
const K_UNLOCK_TRIGGER: [&str; 7] = [
    "Send Unlock Challenge",
    "Entsperr-Anfrage senden",
    "Enviar reto biométrico",
    "Enviar desafio biométrico",
    "Отправить запрос",
    "Doğrulama İsteği Gönder",
    "发送生物识别解锁请求",
];
const K_UNLOCK_APPROVE: [&str; 7] = [
    "Confirm Verified",
    "Bestätigen",
    "Confirmar",
    "Confirmar",
    "Подтвердить",
    "Onayla",
    "确认通过",
];
const K_UNLOCK_DECLINE: [&str; 7] = [
    "Deny Challenge",
    "Ablehnen",
    "Rechazar",
    "Recusar",
    "Отклонить",
    "Reddet",
    "拒绝请求",
];
const K_UNLOCK_RSSI: [&str; 7] = [
    "Live Proximity Signal",
    "Aktuelles Näherungssignal",
    "Señal de proximidad en vivo",
    "Sinal de proximidade ao vivo",
    "Текущий сигнал близости",
    "Canlı Yakınlık Sinyali",
    "实时距离信号强度",
];
const K_AIRPLAY_PIN: [&str; 7] = [
    "4-digit Pairing PIN",
    "4-stellige Kopplungs-PIN",
    "PIN de 4 dígitos",
    "PIN de 4 dígitos",
    "4-значный PIN",
    "4 Haneli Eşleşme PIN'i",
    "4 位配对 PIN 码",
];
const K_SMB_RO: [&str; 7] = [
    "Read-only share mode",
    "Schreibgeschützter Modus",
    "Modo solo lectura",
    "Modo somente leitura",
    "Режим только чтение",
    "Salt okunur paylaşım",
    "只读共享模式",
];
const K_SMB_REGEN: [&str; 7] = [
    "Generate Random Credentials",
    "Zufällige Zugangsdaten erzeugen",
    "Generar credenciales aleatorias",
    "Gerar credenciais aleatórias",
    "Создать случайный пароль",
    "Rastgele Kimlik Üret",
    "生成随机访问凭据",
];
const K_IPHONE_SIGN: [&str; 7] = [
    "Sign & Stage .ipa",
    ".ipa signieren & bereitstellen",
    "Firmar y preparar .ipa",
    "Assinar e preparar .ipa",
    "Подписать .ipa",
    ".ipa İmzala ve Hazırla",
    "签名并准备 .ipa",
];
const K_IPHONE_SCAN: [&str; 7] = [
    "Scan USB Devices",
    "USB-Geräte suchen",
    "Buscar iPhone USB",
    "Buscar iPhone USB",
    "Поиск по USB",
    "USB Cihaz Tara",
    "扫描 USB 设备",
];
const K_IPHONE_STREAM: [&str; 7] = [
    "Screen + Touch Stream",
    "Bildschirm + Touch-Stream",
    "Pantalla + táctil USB",
    "Tela + toque USB",
    "Экран и касания USB",
    "Ekran + Dokunma Akışı",
    "USB 屏幕与触控串流",
];
const K_IPHONE_MESH: [&str; 7] = [
    "Share Across Mesh",
    "Im Mesh teilen",
    "Compartir en malla",
    "Compartilhar na malha",
    "Доступ в Mesh",
    "Ağda Paylaş",
    "共享到网格",
];

const fn p4_row(key: P4Key) -> &'static [&'static str; 7] {
    match key {
        P4Key::ProbingState => &K_PROBING_STATE,
        P4Key::NoPairedMeshPeers => &K_NO_PAIRED_MESH_PEERS,
        P4Key::DedupCounterTitle => &K_DEDUP_COUNTER_TITLE,
        P4Key::ResetCounter => &K_RESET_COUNTER,
        P4Key::SendWolPacket => &K_SEND_WOL_PACKET,
        P4Key::WolTargetMac => &K_WOL_TARGET_MAC,
        P4Key::ApproveManager => &K_APPROVE_MANAGER,
        P4Key::RevokeManager => &K_REVOKE_MANAGER,
        P4Key::DeckTileLookSection => &K_DECK_TILE_LOOK,
        P4Key::DeckObsSection => &K_DECK_OBS_SECTION,
        P4Key::DeckApplySpace => &K_DECK_APPLY_SPACE,
        P4Key::DeckConnectObs => &K_DECK_CONNECT_OBS,
        P4Key::DeckDisconnectObs => &K_DECK_DISCONNECT_OBS,
        P4Key::DeckRecord => &K_DECK_RECORD,
        P4Key::DeckStream => &K_DECK_STREAM,
        P4Key::DeckBrightness => &K_DECK_BRIGHTNESS,
        P4Key::DeckMasterVolume => &K_DECK_MASTER_VOL,
        P4Key::ReZumeStageLocal => &K_REZUME_STAGE,
        P4Key::ReZumeRotateToken => &K_REZUME_ROTATE,
        P4Key::ReZumeNoCandidates => &K_REZUME_EMPTY,
        P4Key::LoginAdminProbeBtn => &K_LOGIN_PROBE,
        P4Key::LoginAdminReadinessSection => &K_LOGIN_READINESS,
        P4Key::LoginAdminPortableActive => &K_PORTABLE_ACTIVE,
        P4Key::LoginAdminPortableStandard => &K_PORTABLE_STANDARD,
        P4Key::PhoneUnlockTrigger => &K_UNLOCK_TRIGGER,
        P4Key::PhoneUnlockApproveSim | P4Key::ReZumeAccept => &K_UNLOCK_APPROVE,
        P4Key::PhoneUnlockDeclineSim | P4Key::ReZumeDecline => &K_UNLOCK_DECLINE,
        P4Key::PhoneUnlockLiveRssi => &K_UNLOCK_RSSI,
        P4Key::AirPlayPinLabel => &K_AIRPLAY_PIN,
        P4Key::SmbReadOnlyLabel => &K_SMB_RO,
        P4Key::SmbRegenCreds => &K_SMB_REGEN,
        P4Key::IphoneSignStageBtn => &K_IPHONE_SIGN,
        P4Key::IphoneScanUsbBtn => &K_IPHONE_SCAN,
        P4Key::IphoneUsbStreamToggle => &K_IPHONE_STREAM,
        P4Key::IphoneUsbMeshToggle => &K_IPHONE_MESH,
    }
}

#[must_use]
pub const fn p4_t(locale: Locale, key: P4Key) -> &'static str {
    match key {
        P4Key::ReZumeAccept => t(locale, TextKey::Accept),
        P4Key::ReZumeDecline => t(locale, TextKey::Decline),
        other => pick_p4(locale, *p4_row(other)),
    }
}

pub(crate) fn apply_phase4_engine_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<(), Box<EngineEvent>> {
    let rem = match apply_phase4_mesh_deck_event(app, event) {
        Ok(()) => return Ok(()),
        Err(rem) => *rem,
    };
    let rem = match apply_phase4_rezume_event(app, rem) {
        Ok(()) => return Ok(()),
        Err(rem) => *rem,
    };
    let rem = match apply_phase4_daemon_unlock_event(app, rem) {
        Ok(()) => return Ok(()),
        Err(rem) => *rem,
    };
    apply_phase4_media_iphone_event(app, rem)
}

fn apply_phase4_mesh_deck_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<(), Box<EngineEvent>> {
    match event {
        EngineEvent::MeshTopologyUpdated {
            placements,
            share_matrix,
            ..
        } => {
            app.phase4.mesh_placements = placements;
            app.phase4.mesh_share_cells = share_matrix;
            Ok(())
        }
        EngineEvent::MeshClipboardRelayed { from_peer, relay } => {
            set_notice(
                app,
                Page::MultiDevice,
                format!(
                    "Synced mesh clipboard from {} ({} bytes).",
                    from_peer.device_id(),
                    relay.text.len()
                ),
            );
            Ok(())
        }
        EngineEvent::MeshNotificationRelayed { from_peer, relay } => {
            set_notice(
                app,
                Page::MultiDevice,
                format!(
                    "Relayed notification '{}' from {}.",
                    relay.title,
                    from_peer.device_id()
                ),
            );
            Ok(())
        }
        EngineEvent::MeshDedupStatsUpdated { suppressed, .. } => {
            app.phase4.mesh_dedup_count = suppressed;
            Ok(())
        }
        EngineEvent::MeshManagerAclUpdated { approved_managers } => {
            app.phase4.mesh_managers = approved_managers.into_iter().collect();
            Ok(())
        }
        EngineEvent::MeshManagerApprovalReceived {
            from_peer,
            approval,
        } => {
            if !app
                .phase4
                .mesh_pending_approvals
                .iter()
                .any(|a| a.request_id == approval.request_id)
            {
                app.phase4.mesh_pending_approvals.push(approval);
            }
            set_notice(
                app,
                Page::MultiDevice,
                format!(
                    "Verified signed mesh approval from {}.",
                    from_peer.device_id()
                ),
            );
            Ok(())
        }
        EngineEvent::WakeOnLanDispatched {
            target_name,
            bytes_sent,
            ..
        } => {
            set_notice(
                app,
                Page::MultiDevice,
                format!("Sent Wake-on-LAN magic packet ({bytes_sent} bytes) for {target_name}."),
            );
            Ok(())
        }
        EngineEvent::DeckTelemetryUpdated { snapshot } => {
            app.phase4.active_deck_preset = snapshot.preset;
            app.phase4.deck_telemetry = snapshot;
            Ok(())
        }
        EngineEvent::DeckActionReceived { action, .. } => {
            app.phase4.active_deck_preset = action.preset;
            app.phase4.deck_invoke_count = app.phase4.deck_invoke_count.saturating_add(1);
            Ok(())
        }
        other => Err(Box::new(other)),
    }
}

fn apply_phase4_rezume_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<(), Box<EngineEvent>> {
    match event {
        EngineEvent::ReZumeOfferReceived {
            from_peer, offer, ..
        } => {
            let id = offer.offer_id;
            app.phase4.rezume_offer_peers.insert(id, from_peer);
            app.phase4.rezume_offers.retain(|o| o.offer_id != id);
            app.phase4.rezume_offers.insert(0, offer);
            app.phase4.selected_rezume_offer.get_or_insert(id);
            Ok(())
        }
        EngineEvent::ReZumeDecisionReceived { decision, .. } => {
            app.phase4.rezume_decisions.push(decision);
            Ok(())
        }
        EngineEvent::ReZumeLiveEditStarted { offer } => {
            app.phase4.rezume_live_edit_enabled = true;
            if let Some(port) = offer.live_edit_port {
                app.phase4.rezume_live_edit_port = port;
            }
            if let Some(fp) = offer.live_edit_cert_fp {
                app.phase4.rezume_live_edit_cert_fp = Some(fp);
            }
            if let Some(tok) = offer.live_edit_token {
                app.phase4.rezume_live_edit_token_masked =
                    format!("Bearer •••••••••••• ({} chars)", tok.len());
                app.phase4.rezume_live_edit_token.set(tok);
            }
            Ok(())
        }
        EngineEvent::ReZumeLiveEditStopped { .. } => {
            app.phase4.rezume_live_edit_enabled = false;
            Ok(())
        }
        EngineEvent::ReZumeCandidatesUpdated { windows } => {
            app.phase4.rezume_windows = windows
                .into_iter()
                .map(|w| AppWindowInfo {
                    window_id: w.window_id,
                    app_name: w.app_name,
                    title: w.title,
                    monitor_id: w.monitor_id,
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                })
                .collect();
            if app.phase4.selected_rezume_window_id.is_none() {
                app.phase4.selected_rezume_window_id =
                    app.phase4.rezume_windows.first().map(|w| w.window_id);
            }
            Ok(())
        }
        other => Err(Box::new(other)),
    }
}

fn apply_phase4_daemon_unlock_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<(), Box<EngineEvent>> {
    match event {
        EngineEvent::DaemonStatusUpdated {
            mode,
            socket_ready,
            ipc_reachable,
            detail,
        } => {
            app.phase4.daemon_mode = mode;
            app.config.daemon_mode = mode;
            app.phase4.daemon_socket_ready = socket_ready || ipc_reachable;
            refresh_daemon_readiness(app);
            set_notice(app, Page::LoginAdmin, detail);
            Ok(())
        }
        EngineEvent::ProximityLockUpdated { signal, locked, .. } => {
            app.phase4.proximity_live_rssi_dbm = Some(signal.rssi_dbm);
            app.phase4.proximity_state = if !app.phase4.proximity_lock_enabled {
                ProximityState::Disabled
            } else if locked {
                ProximityState::Locked
            } else if signal.rssi_dbm < signal.threshold_dbm {
                ProximityState::GraceCountdown {
                    secs_left: signal.grace_secs,
                }
            } else {
                ProximityState::InRange
            };
            Ok(())
        }
        EngineEvent::BiometricChallengeIssued { challenge, .. }
        | EngineEvent::BiometricChallengeReceived { challenge, .. } => {
            app.phase4.biometric_challenge = Some(challenge);
            app.phase4.biometric_status = BiometricChallengeStatus::Pending;
            Ok(())
        }
        EngineEvent::BiometricUnlockVerified { .. } => {
            app.phase4.biometric_challenge = None;
            app.phase4.biometric_status = BiometricChallengeStatus::Unlocked;
            Ok(())
        }
        EngineEvent::BiometricUnlockRejected { reason, .. } => {
            app.phase4.biometric_challenge = None;
            app.phase4.biometric_status = BiometricChallengeStatus::Denied(reason);
            Ok(())
        }
        other => Err(Box::new(other)),
    }
}

fn apply_phase4_media_iphone_event(
    app: &mut KonnextApp,
    event: EngineEvent,
) -> Result<(), Box<EngineEvent>> {
    match event {
        EngineEvent::AirPlayStatusUpdated { status } => {
            app.phase4.airplay_receiver_enabled = status.active;
            app.config.airplay_receiver_enabled = status.active;
            app.phase4.airplay_status = status;
            Ok(())
        }
        EngineEvent::SmbShareStatusUpdated { offer, .. } => {
            if let Some(o) = offer {
                app.phase4.smb_share_enabled = o.active;
                app.config.smb_share_enabled = o.active;
                app.phase4.smb_offer = o;
            } else {
                app.phase4.smb_share_enabled = false;
                app.config.smb_share_enabled = false;
                app.phase4.smb_offer.active = false;
            }
            Ok(())
        }
        EngineEvent::RemoteSmbShareOfferReceived { from_peer, offer } => {
            set_notice(
                app,
                Page::AirPlaySmb,
                format!(
                    "Peer {} offered SMB share '{}' on port {}.",
                    from_peer.device_id(),
                    offer.share_name,
                    offer.port
                ),
            );
            Ok(())
        }
        EngineEvent::RemoteAirPlayStatusReceived { from_peer, status } => {
            set_notice(
                app,
                Page::AirPlaySmb,
                format!(
                    "Peer {} AirPlay '{}' active={}.",
                    from_peer.device_id(),
                    status.receiver_name,
                    status.active
                ),
            );
            Ok(())
        }
        EngineEvent::RemoteIphoneUsbOfferReceived { offer, .. } => {
            app.phase4
                .iphone_usb_devices
                .retain(|d| d.session_id != offer.session_id);
            app.phase4.iphone_usb_devices.push(offer);
            Ok(())
        }
        EngineEvent::IphoneUsbDevicesUpdated {
            usbmux_ready,
            devices,
        } => {
            app.phase4.usbmux_socket_ready = usbmux_ready;
            app.phase4.iphone_usb_devices = devices;
            Ok(())
        }
        EngineEvent::IpaProvisionStatusUpdated { status } => {
            app.phase4.ipa_auto_refresh_enabled = status.auto_refresh_enabled;
            app.phase4.ipa_status = status;
            Ok(())
        }
        other => Err(Box::new(other)),
    }
}
