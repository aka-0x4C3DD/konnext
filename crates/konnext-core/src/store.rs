use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::{DEFAULT_AUTO_ACCEPT_CAP_BYTES, PeerOs};
use konnext_proto::phase4::DaemonMode;
use konnext_proto::{CapabilitySet, DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT};
use serde::{Deserialize, Serialize};

use crate::clipboard::ClipboardHistoryTtl;
use crate::error::CoreError;
use crate::i18n::LanguagePreference;
use crate::modmap::{KeyboardConfig, MouseConfig};
use crate::modules::ToggleableModule;
use crate::notifications::{AppRuleMode, QuietHours};

const fn default_true() -> bool {
    true
}

fn default_usb_iso_layout() -> String {
    "US".to_string()
}

const fn default_proximity_rssi_threshold_dbm() -> i16 {
    -75
}

const fn default_proximity_grace_secs() -> u16 {
    15
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreference {
    #[default]
    Auto,
    GnomeAdwaita,
    KdeBreeze,
    WindowsFluent,
    MacOsHig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorModePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AllowIncomingTerminal(pub bool);

impl AllowIncomingTerminal {
    #[must_use]
    pub const fn is_enabled(self) -> bool {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppConfig {
    pub device_name: String,
    pub theme_preference: ThemePreference,
    pub color_mode: ColorModePreference,
    pub subtle_glass: bool,
    pub hide_to_tray: bool,
    pub quic_port: u16,
    pub discovery_port: u16,
    pub receive_dir: PathBuf,
    pub auto_accept_cap_bytes: u64,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub allow_incoming_terminal: AllowIncomingTerminal,
    #[serde(default)]
    pub disabled_modules: BTreeSet<ToggleableModule>,
    #[serde(default)]
    pub mouse: MouseConfig,
    #[serde(default)]
    pub keyboard: KeyboardConfig,
    #[serde(default)]
    pub notif_rules: HashMap<String, AppRuleMode>,
    #[serde(default)]
    pub quiet_hours: QuietHours,
    #[serde(default)]
    pub language: LanguagePreference,
    #[serde(default = "default_true")]
    pub persistent_clipboard_enabled: bool,
    #[serde(default)]
    pub clipboard_ttl: ClipboardHistoryTtl,
    #[serde(default)]
    pub send_context_hook_enabled: bool,
    #[serde(default)]
    pub photo_backup_dir: Option<PathBuf>,
    #[serde(default = "default_usb_iso_layout")]
    pub usb_keyboard_iso_layout: String,
    #[serde(default)]
    pub daemon_mode: DaemonMode,
    #[serde(default)]
    pub across_devices_notifications: bool,
    #[serde(default)]
    pub proximity_lock_enabled: bool,
    #[serde(default = "default_proximity_rssi_threshold_dbm")]
    pub proximity_rssi_threshold_dbm: i16,
    #[serde(default = "default_proximity_grace_secs")]
    pub proximity_grace_secs: u16,
    #[serde(default)]
    pub biometric_unlock_enabled: bool,
    #[serde(default)]
    pub airplay_receiver_enabled: bool,
    #[serde(default)]
    pub smb_share_enabled: bool,
    #[serde(default)]
    pub ipa_auto_refresh_enabled: bool,
}

impl AppConfig {
    #[must_use]
    pub fn default_for(base_dir: &Path) -> Self {
        let receive_dir = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map_or_else(
                || base_dir.join("received"),
                |h| PathBuf::from(h).join("Downloads").join("Konnext"),
            );
        let device_name = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "Konnext-Desk".to_string());
        Self {
            device_name,
            theme_preference: ThemePreference::Auto,
            color_mode: ColorModePreference::System,
            subtle_glass: false,
            hide_to_tray: true,
            quic_port: DEFAULT_QUIC_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            receive_dir,
            auto_accept_cap_bytes: DEFAULT_AUTO_ACCEPT_CAP_BYTES,
            auto_check_updates: true,
            allow_incoming_terminal: AllowIncomingTerminal(false),
            disabled_modules: BTreeSet::new(),
            mouse: MouseConfig::default(),
            keyboard: KeyboardConfig::default(),
            notif_rules: HashMap::new(),
            quiet_hours: QuietHours::default(),
            language: LanguagePreference::Auto,
            persistent_clipboard_enabled: true,
            clipboard_ttl: ClipboardHistoryTtl::ThirtyDays,
            send_context_hook_enabled: false,
            photo_backup_dir: None,
            usb_keyboard_iso_layout: default_usb_iso_layout(),
            daemon_mode: DaemonMode::Off,
            across_devices_notifications: false,
            proximity_lock_enabled: false,
            proximity_rssi_threshold_dbm: default_proximity_rssi_threshold_dbm(),
            proximity_grace_secs: default_proximity_grace_secs(),
            biometric_unlock_enabled: false,
            airplay_receiver_enabled: false,
            smb_share_enabled: false,
            ipa_auto_refresh_enabled: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPeer {
    pub fingerprint: CertFingerprint,
    pub device_id: String,
    pub device_name: String,
    pub os: PeerOs,
    pub last_addr: Option<SocketAddr>,
    pub granted_caps: CapabilitySet,
    pub auto_accept_files: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedState {
    config: AppConfig,
    peers: Vec<PairedPeer>,
}

#[derive(Debug, Clone)]
pub struct CoreStore {
    root_dir: PathBuf,
    pub config: AppConfig,
    peers: HashMap<CertFingerprint, PairedPeer>,
}

impl CoreStore {
    pub fn load_or_init(root_dir: &Path) -> Result<Self, CoreError> {
        fs::create_dir_all(root_dir)?;
        let path = root_dir.join("state.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let parsed: PersistedState = serde_json::from_str(&raw)?;
            let peers = parsed
                .peers
                .into_iter()
                .map(|p| (p.fingerprint, p))
                .collect();
            return Ok(Self {
                root_dir: root_dir.to_path_buf(),
                config: parsed.config,
                peers,
            });
        }

        let store = Self {
            root_dir: root_dir.to_path_buf(),
            config: AppConfig::default_for(root_dir),
            peers: HashMap::new(),
        };
        store.save()?;
        Ok(store)
    }

    pub fn save(&self) -> Result<(), CoreError> {
        fs::create_dir_all(&self.root_dir)?;
        let target = self.root_dir.join("state.json");
        let tmp = self.root_dir.join("state.json.tmp");
        let payload = PersistedState {
            config: self.config.clone(),
            peers: self.peers.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)?;
        fs::write(&tmp, bytes)?;
        fs::rename(tmp, target)?;
        Ok(())
    }

    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn upsert_peer(&mut self, peer: PairedPeer) {
        self.peers.insert(peer.fingerprint, peer);
    }

    pub fn remove_peer(&mut self, fp: &CertFingerprint) -> Option<PairedPeer> {
        self.peers.remove(fp)
    }

    #[must_use]
    pub fn peer(&self, fp: &CertFingerprint) -> Option<&PairedPeer> {
        self.peers.get(fp)
    }

    pub fn peer_mut(&mut self, fp: &CertFingerprint) -> Option<&mut PairedPeer> {
        self.peers.get_mut(fp)
    }

    #[must_use]
    pub fn peers(&self) -> Vec<PairedPeer> {
        let mut list: Vec<_> = self.peers.values().cloned().collect();
        list.sort_by(|a, b| a.device_name.cmp(&b.device_name));
        list
    }

    #[must_use]
    pub fn pinned_fingerprint_set(&self) -> HashSet<CertFingerprint> {
        self.peers.keys().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_config_serde_backward_compat_defaults_phase4_fields() {
        let minimal_json = r#"{
            "device_name": "Legacy-Desk",
            "theme_preference": "Auto",
            "color_mode": "System",
            "subtle_glass": false,
            "hide_to_tray": true,
            "quic_port": 47900,
            "discovery_port": 47901,
            "receive_dir": "/tmp/konnext-rx",
            "auto_accept_cap_bytes": 2147483648
        }"#;
        let parsed: AppConfig = serde_json::from_str(minimal_json)
            .expect("deserialize legacy AppConfig without Phase 4 fields");
        assert_eq!(parsed.daemon_mode, DaemonMode::Off);
        assert!(!parsed.across_devices_notifications);
        assert!(!parsed.proximity_lock_enabled);
        assert_eq!(parsed.proximity_rssi_threshold_dbm, -75);
        assert_eq!(parsed.proximity_grace_secs, 15);
        assert!(!parsed.biometric_unlock_enabled);
        assert!(!parsed.airplay_receiver_enabled);
        assert!(!parsed.smb_share_enabled);
        assert!(!parsed.ipa_auto_refresh_enabled);
    }
}
