use core::fmt;

use serde::de::{Error as DeError, SeqAccess, Visitor};
use serde::ser::SerializeTuple;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::drive::valid_path;
use crate::error::ProtoError;
use crate::identity::CertFingerprint;
use crate::message::ScreenEdge;
use crate::screen::{MAX_DISPLAY_DIMENSION, MAX_NAME_BYTES, MAX_TITLE_BYTES, check};
use crate::{CapabilitySet, mobile::valid_package_name};

pub const MAX_MESH_PEERS: usize = 10;
pub const MAX_MESH_HOPS: u8 = 10;
pub const MAX_MESH_CLIP_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_MESH_NOTIF_BODY_BYTES: usize = 4_096;
pub const MAX_MESH_PLACEMENTS: usize = MAX_MESH_PEERS * 4;
pub const MAX_MESH_SHARE_CELLS: usize = MAX_MESH_PEERS * MAX_MESH_PEERS;
pub const MAX_DECK_TILES: usize = 32;
pub const MAX_DECK_SPACES: usize = 16;
pub const MAX_REZUME_URL_BYTES: usize = 2_048;
pub const MAX_REZUME_TOKEN_BYTES: usize = 256;
pub const MAX_CERT_DER_BYTES: usize = 8 * 1024;
pub const MAX_BIOMETRIC_CHALLENGE_TTL_MS: u64 = 120_000;
pub const BIOMETRIC_UNLOCK_SIGNING_DOMAIN: &[u8] = b"konnext-phase4-biometric-unlock-v1\0";

mod serde_sig64 {
    use super::{DeError, Deserializer, SeqAccess, SerializeTuple, Serializer, Visitor, fmt};

    pub fn serialize<S: Serializer>(bytes: &[u8; 64], serializer: S) -> Result<S::Ok, S::Error> {
        let mut tup = serializer.serialize_tuple(64)?;
        for b in bytes {
            tup.serialize_element(b)?;
        }
        tup.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[u8; 64], D::Error> {
        struct SigVisitor;

        impl<'de> Visitor<'de> for SigVisitor {
            type Value = [u8; 64];

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a 64-byte Ed25519 signature")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = [0u8; 64];
                for (idx, slot) in out.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| DeError::invalid_length(idx, &self))?;
                }
                Ok(out)
            }
        }

        deserializer.deserialize_tuple(64, SigVisitor)
    }
}

fn bounded_no_ctrl(s: &str, max: usize, allow_empty: bool) -> bool {
    (allow_empty || !s.is_empty()) && s.len() <= max && !s.chars().any(char::is_control)
}

fn bounded_no_nul(s: &str, max: usize, allow_empty: bool) -> bool {
    (allow_empty || !s.is_empty()) && s.len() <= max && !s.contains('\0')
}

fn valid_http_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > MAX_REZUME_URL_BYTES
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

fn valid_safe_share_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0', ':'])
        && !name.chars().any(char::is_control)
}

fn valid_hex_color(hex: &str) -> bool {
    if hex.is_empty() {
        return true;
    }
    hex.len() == 7 && hex.starts_with('#') && hex.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MeshOriginTag {
    pub origin_fp: CertFingerprint,
    pub seq: u64,
    pub hop_count: u8,
}

impl MeshOriginTag {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.hop_count <= MAX_MESH_HOPS,
            "mesh hop_count exceeds maximum mesh diameter",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshClipboardRelay {
    pub origin: MeshOriginTag,
    pub blake3_hash: [u8; 32],
    pub text: String,
}

impl MeshClipboardRelay {
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.origin.validate()?;
        check(
            !self.text.is_empty() && self.text.len() <= MAX_MESH_CLIP_TEXT_BYTES,
            "mesh clipboard relay text empty or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshNotificationRelay {
    pub origin: MeshOriginTag,
    pub id: Uuid,
    pub origin_name: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
}

impl MeshNotificationRelay {
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.origin.validate()?;
        check(
            bounded_no_ctrl(&self.origin_name, MAX_NAME_BYTES, false)
                && bounded_no_ctrl(&self.app_name, MAX_NAME_BYTES, false)
                && bounded_no_nul(&self.title, MAX_TITLE_BYTES, true)
                && bounded_no_nul(&self.body, MAX_MESH_NOTIF_BODY_BYTES, true),
            "mesh notification relay fields invalid or exceed bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshScreenPlacement {
    pub peer_fp: CertFingerprint,
    pub monitor_id: u32,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub docked_to_peer_fp: Option<CertFingerprint>,
    pub docked_edge: Option<ScreenEdge>,
}

impl MeshScreenPlacement {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_ctrl(&self.label, MAX_NAME_BYTES, false)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.height),
            "mesh screen placement label or dimensions out of range",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshShareCell {
    pub source_fp: CertFingerprint,
    pub target_fp: CertFingerprint,
    pub shared_caps: CapabilitySet,
    pub sharing_screen: bool,
    pub sharing_audio: bool,
    pub sharing_camera: bool,
}

impl MeshShareCell {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.source_fp != self.target_fp,
            "mesh share matrix cell source and target must differ",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshTopologyUpdate {
    pub origin_fp: CertFingerprint,
    pub revision: u64,
    pub peer_fps: Vec<CertFingerprint>,
    pub placements: Vec<MeshScreenPlacement>,
    pub share_matrix: Vec<MeshShareCell>,
}

impl MeshTopologyUpdate {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.peer_fps.len() <= MAX_MESH_PEERS
                && self.placements.len() <= MAX_MESH_PLACEMENTS
                && self.share_matrix.len() <= MAX_MESH_SHARE_CELLS,
            "mesh topology update exceeds peer, placement, or matrix bounds",
        )?;
        self.placements
            .iter()
            .try_for_each(MeshScreenPlacement::validate)?;
        self.share_matrix
            .iter()
            .try_for_each(MeshShareCell::validate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshManagerApproval {
    pub request_id: Uuid,
    pub manager_fp: CertFingerprint,
    pub target_fp: CertFingerprint,
    pub approved_caps: CapabilitySet,
    pub approved: bool,
    pub timestamp_ms: u64,
    #[serde(with = "serde_sig64")]
    pub signature: [u8; 64],
}

impl MeshManagerApproval {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.manager_fp != self.target_fp,
            "mesh manager approval manager and target fingerprints must differ",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeOnLanCommand {
    pub target_mac: [u8; 6],
    pub target_name: String,
    pub port: u16,
}

impl WakeOnLanCommand {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let non_zero = self.target_mac != [0u8; 6];
        let non_broadcast = self.target_mac != [0xFFu8; 6];
        let unicast = (self.target_mac[0] & 0x01) == 0;
        check(
            non_zero
                && non_broadcast
                && unicast
                && self.port > 0
                && bounded_no_ctrl(&self.target_name, MAX_NAME_BYTES, true),
            "Wake-on-LAN target MAC must be a valid unicast non-zero address with port > 0",
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeckPreset {
    #[default]
    Media,
    Dev,
    Gaming,
    Streaming,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckTileLook {
    pub blur_radius: u8,
    pub opacity_percent: u8,
    pub corner_radius: u8,
    pub accent_hex: String,
    pub columns: u8,
}

impl Default for DeckTileLook {
    fn default() -> Self {
        Self {
            blur_radius: 16,
            opacity_percent: 88,
            corner_radius: 12,
            accent_hex: String::new(),
            columns: 4,
        }
    }
}

impl DeckTileLook {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.blur_radius <= 64
                && (10..=100).contains(&self.opacity_percent)
                && self.corner_radius <= 32
                && valid_hex_color(&self.accent_hex)
                && (1..=8).contains(&self.columns),
            "deck tile visual look settings out of range",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeckTileKind {
    MediaControl { action: String },
    LaunchApp { command_id: String },
    WindowLayoutSpace { space_id: Uuid },
    CodingAgentStatus { agent_name: String },
    UsageQuotaTimer { provider: String },
    GithubActionsStatus { repo_slug: String },
    ObsControl { scene_or_action: String },
    BrightnessPercent { percent: u8 },
    MixerVolume { app_id: String, percent: u8 },
}

impl DeckTileKind {
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::MediaControl { action } => check(
                bounded_no_ctrl(action, MAX_NAME_BYTES, false),
                "invalid media action",
            ),
            Self::LaunchApp { command_id } => check(
                bounded_no_ctrl(command_id, MAX_NAME_BYTES, false),
                "invalid launch command",
            ),
            Self::WindowLayoutSpace { .. } => Ok(()),
            Self::CodingAgentStatus { agent_name } => check(
                bounded_no_ctrl(agent_name, MAX_NAME_BYTES, false),
                "invalid agent name",
            ),
            Self::UsageQuotaTimer { provider } => check(
                bounded_no_ctrl(provider, MAX_NAME_BYTES, false),
                "invalid quota provider",
            ),
            Self::GithubActionsStatus { repo_slug } => check(
                bounded_no_ctrl(repo_slug, MAX_NAME_BYTES, false) && repo_slug.contains('/'),
                "GitHub Actions repo_slug must be owner/repo",
            ),
            Self::ObsControl { scene_or_action } => check(
                bounded_no_ctrl(scene_or_action, MAX_NAME_BYTES, false),
                "invalid OBS scene or action",
            ),
            Self::BrightnessPercent { percent } => {
                check(*percent <= 100, "deck brightness percentage exceeds 100")
            }
            Self::MixerVolume { app_id, percent } => check(
                bounded_no_ctrl(app_id, MAX_NAME_BYTES, false) && *percent <= 100,
                "deck mixer volume target or percent out of bounds",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckTileSpec {
    pub tile_id: Uuid,
    pub label: String,
    pub preset: DeckPreset,
    pub kind: DeckTileKind,
    pub row: u8,
    pub col: u8,
    pub look: DeckTileLook,
}

impl DeckTileSpec {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_ctrl(&self.label, MAX_NAME_BYTES, false) && self.row < 16 && self.col < 16,
            "deck tile label or grid position out of bounds",
        )?;
        self.kind.validate()?;
        self.look.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckLayoutSpace {
    pub space_id: Uuid,
    pub name: String,
    pub preset: DeckPreset,
    pub tiles: Vec<DeckTileSpec>,
}

impl DeckLayoutSpace {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_ctrl(&self.name, MAX_NAME_BYTES, false)
                && self.tiles.len() <= MAX_DECK_TILES,
            "deck layout space name or tile count out of bounds",
        )?;
        self.tiles.iter().try_for_each(DeckTileSpec::validate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckActionInvoke {
    pub tile_id: Uuid,
    pub preset: DeckPreset,
    pub kind: DeckTileKind,
}

impl DeckActionInvoke {
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.kind.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckTelemetrySnapshot {
    pub preset: DeckPreset,
    pub agent_status: String,
    pub quota_remaining_secs: Option<u32>,
    pub ci_status: String,
    pub obs_connected: bool,
    pub obs_streaming: bool,
    pub brightness_percent: u8,
    pub master_volume_percent: u8,
}

impl DeckTelemetrySnapshot {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.agent_status, MAX_TITLE_BYTES, true)
                && bounded_no_ctrl(&self.ci_status, MAX_NAME_BYTES, true)
                && self.brightness_percent <= 100
                && self.master_volume_percent <= 100,
            "deck telemetry snapshot fields or percentages out of bounds",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReZumeKind {
    BrowserTab,
    YouTubeVideo { position_secs: u32 },
    DocumentLiveEdit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReZumeOffer {
    pub offer_id: Uuid,
    pub kind: ReZumeKind,
    pub app_name: String,
    pub title: String,
    pub url: Option<String>,
    pub doc_path: Option<String>,
    pub live_edit_port: Option<u16>,
    pub live_edit_cert_fp: Option<CertFingerprint>,
    pub live_edit_token: Option<String>,
}

impl ReZumeOffer {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_ctrl(&self.app_name, MAX_NAME_BYTES, false)
                && bounded_no_nul(&self.title, MAX_TITLE_BYTES, false),
            "ReZume offer app_name or title invalid",
        )?;
        if let Some(url) = &self.url {
            check(
                valid_http_url(url),
                "ReZume URL must be bounded http/https URL",
            )?;
        }
        if let Some(doc_path) = &self.doc_path {
            check(
                valid_path(doc_path),
                "ReZume doc_path must be a safe relative path",
            )?;
        }
        if let Some(port) = self.live_edit_port {
            check(
                port > 0 && self.live_edit_cert_fp.is_some() && self.live_edit_token.is_some(),
                "ReZume live edit port requires pinned cert fingerprint and bearer token",
            )?;
        }
        if let Some(token) = &self.live_edit_token {
            check(
                bounded_no_ctrl(token, MAX_REZUME_TOKEN_BYTES, false),
                "ReZume live_edit_token invalid",
            )?;
        }
        match self.kind {
            ReZumeKind::BrowserTab | ReZumeKind::YouTubeVideo { .. } => check(
                self.url.is_some(),
                "browser/video ReZume offer requires url",
            ),
            ReZumeKind::DocumentLiveEdit => check(
                self.doc_path.is_some(),
                "document ReZume offer requires doc_path",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReZumeDecision {
    pub offer_id: Uuid,
    pub accepted: bool,
    pub selected_window_id: Option<u64>,
    pub reason: Option<String>,
}

impl ReZumeDecision {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.reason
                .as_deref()
                .is_none_or(|r| bounded_no_nul(r, MAX_TITLE_BYTES, true)),
            "ReZume decision reason exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonMode {
    #[default]
    Off,
    Simple,
    SystemWide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BiometricModality {
    TouchId,
    WindowsHello,
    Fingerprint,
    FaceId,
    DeviceCredential,
}

impl BiometricModality {
    const fn domain_tag(self) -> u8 {
        match self {
            Self::TouchId => 1,
            Self::WindowsHello => 2,
            Self::Fingerprint => 3,
            Self::FaceId => 4,
            Self::DeviceCredential => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiometricUnlockChallenge {
    pub challenge_id: Uuid,
    pub requester_fp: CertFingerprint,
    pub nonce: [u8; 32],
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub reason: String,
}

impl BiometricUnlockChallenge {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let ttl = self.expires_at_ms.saturating_sub(self.issued_at_ms);
        check(
            self.expires_at_ms > self.issued_at_ms
                && ttl <= MAX_BIOMETRIC_CHALLENGE_TTL_MS
                && bounded_no_ctrl(&self.reason, MAX_TITLE_BYTES, false),
            "biometric unlock challenge TTL or reason invalid",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiometricUnlockResponse {
    pub challenge_id: Uuid,
    pub signer_fp: CertFingerprint,
    pub modality: BiometricModality,
    pub approved: bool,
    pub nonce: [u8; 32],
    pub signer_cert_der: Vec<u8>,
    #[serde(with = "serde_sig64")]
    pub signature: [u8; 64],
}

impl BiometricUnlockResponse {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.signer_cert_der.is_empty() && self.signer_cert_der.len() <= MAX_CERT_DER_BYTES,
            "biometric unlock signer certificate DER missing or oversized",
        )
    }
}

/// Build the domain-separated canonical byte sequence signed by a phone/peer for
/// [`BiometricUnlockResponse`].
#[must_use]
pub fn biometric_unlock_signing_bytes(
    challenge_id: Uuid,
    requester_fp: CertFingerprint,
    signer_fp: CertFingerprint,
    nonce: &[u8; 32],
    modality: BiometricModality,
    approved: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(BIOMETRIC_UNLOCK_SIGNING_DOMAIN.len() + 16 + 32 + 32 + 32 + 2);
    out.extend_from_slice(BIOMETRIC_UNLOCK_SIGNING_DOMAIN);
    out.extend_from_slice(challenge_id.as_bytes());
    out.extend_from_slice(&requester_fp.0);
    out.extend_from_slice(&signer_fp.0);
    out.extend_from_slice(nonce);
    out.push(modality.domain_tag());
    out.push(u8::from(approved));
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProximityLockSignal {
    pub peer_fp: CertFingerprint,
    pub rssi_dbm: i16,
    pub threshold_dbm: i16,
    pub grace_secs: u16,
    pub should_lock: bool,
    pub timestamp_ms: u64,
}

impl ProximityLockSignal {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (-127..=20).contains(&self.rssi_dbm)
                && (-127..=0).contains(&self.threshold_dbm)
                && (1..=300).contains(&self.grace_secs),
            "proximity lock signal RSSI, threshold, or grace seconds out of range",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbShareOffer {
    pub offer_id: Uuid,
    pub share_name: String,
    pub port: u16,
    pub username: String,
    pub read_only: bool,
    pub active: bool,
    pub auth_token_hash: [u8; 32],
}

impl SmbShareOffer {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_safe_share_name(&self.share_name)
                && (!self.active || self.port > 0)
                && bounded_no_ctrl(&self.username, MAX_NAME_BYTES, false),
            "SMB share offer name, port, or username out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirPlayReceiverStatus {
    pub active: bool,
    pub receiver_name: String,
    pub raop_port: u16,
    pub airplay_port: u16,
    pub audio_enabled: bool,
    pub mirroring_active: bool,
    pub client_name: Option<String>,
}

impl AirPlayReceiverStatus {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_ctrl(&self.receiver_name, MAX_NAME_BYTES, false)
                && (!self.active || (self.raop_port > 0 && self.airplay_port > 0))
                && self
                    .client_name
                    .as_deref()
                    .is_none_or(|c| bounded_no_ctrl(c, MAX_NAME_BYTES, false)),
            "AirPlay receiver status fields or ports out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IphoneUsbSessionOffer {
    pub session_id: Uuid,
    pub udid_hash: [u8; 32],
    pub device_name: String,
    pub ios_version: String,
    pub tunnel_port: u16,
    pub touch_enabled: bool,
}

impl IphoneUsbSessionOffer {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_ctrl(&self.device_name, MAX_NAME_BYTES, false)
                && bounded_no_ctrl(&self.ios_version, 32, false)
                && self.tunnel_port > 0,
            "iPhone USB session offer invalid device name, iOS version, or tunnel port",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpaProvisionStatus {
    pub bundle_id: String,
    pub app_name: String,
    pub expires_at_epoch_secs: u64,
    pub auto_refresh_enabled: bool,
    pub signed_ready: bool,
    pub status_message: String,
}

impl IpaProvisionStatus {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_package_name(&self.bundle_id)
                && bounded_no_ctrl(&self.app_name, MAX_NAME_BYTES, false)
                && bounded_no_nul(&self.status_message, MAX_TITLE_BYTES, true),
            "IPA provisioning status bundle_id, app_name, or status_message invalid",
        )
    }
}
