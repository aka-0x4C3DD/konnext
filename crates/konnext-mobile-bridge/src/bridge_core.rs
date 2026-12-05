//! Shared pure-Rust mobile runtime logic for Android JNI and iOS `UniFFI` bridges.

#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
use std::collections::VecDeque;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;
use zeroize::Zeroize;

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
use konnext_net::{
    error::NetError,
    phonenet::{PhoneNetPacketBridge, PhoneNetSsrfPolicy},
    usb_adb::{AdbClient, UsbKeyboardPassthrough},
};
#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
use konnext_proto::{identity::CertFingerprint, pairing::PairQrPayload};

pub const BRIDGE_APP_ID: &str = "org.konnext.Konnext";
pub const BRIDGE_PROTOCOL_VERSION: u16 = 1;
pub const MAX_PHONENET_DATA_BYTES: usize = 64 * 1024;
pub const MAX_PHONENET_HOST_BYTES: usize = 253;
pub const MAX_PHONENET_TUNNELS: u16 = 1024;
pub const MAX_ISO_LAYOUT_BYTES: usize = 16;
pub const MAX_REPLAYKIT_CHUNK_BYTES: usize = 8 * 1024 * 1024;
pub const KONNEXT_BLE_SERVICE_UUID_STR: &str = "4b4e5854-0001-4000-8000-6b6f6e6e6578";
const PAIRING_CONTEXT: &[u8] = b"org.konnext.Konnext.pair.v1";

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
fn map_net_error(err: NetError) -> BridgeError {
    match err {
        NetError::AddressBlocked(ip) => {
            BridgeError::SsrfBlocked(format!("destination {ip} blocked by SSRF guard"))
        }
        NetError::UnsafePath(msg) => BridgeError::UnsafePath(msg),
        NetError::IntegrityMismatch => BridgeError::Crypto("integrity mismatch".into()),
        NetError::Io(e) => BridgeError::Io(e),
        other => BridgeError::InvalidInput(other.to_string()),
    }
}

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("invalid argument: {0}")]
    InvalidInput(String),
    #[error("flavor access denied: {0}")]
    FlavorDenied(String),
    #[error("ssrf destination blocked: {0}")]
    SsrfBlocked(String),
    #[error("unsafe path rejected: {0}")]
    UnsafePath(String),
    #[error("cryptographic failure: {0}")]
    Crypto(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum MobileFlavorKind {
    Standard,
    Full,
    Tv,
    Ios,
}

impl MobileFlavorKind {
    pub fn parse_tag(raw: &str) -> Result<Self, BridgeError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "standard" => Ok(Self::Standard),
            "full" => Ok(Self::Full),
            "tv" => Ok(Self::Tv),
            "ios" => Ok(Self::Ios),
            _ => Err(BridgeError::InvalidInput(format!(
                "unknown mobile flavor '{raw}'"
            ))),
        }
    }

    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Full => "full",
            Self::Tv => "tv",
            Self::Ios => "ios",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_excessive_bools)]
pub struct FlavorCapabilities {
    pub flavor: &'static str,
    pub application_id: &'static str,
    pub telephony_allowed: bool,
    pub apk_install_allowed: bool,
    pub accessibility_allowed: bool,
    pub leanback_tv: bool,
}

impl FlavorCapabilities {
    #[must_use]
    pub const fn for_flavor(flavor: MobileFlavorKind) -> Self {
        match flavor {
            MobileFlavorKind::Standard => Self {
                flavor: "standard",
                application_id: "org.konnext.Konnext",
                telephony_allowed: false,
                apk_install_allowed: false,
                accessibility_allowed: false,
                leanback_tv: false,
            },
            MobileFlavorKind::Full => Self {
                flavor: "full",
                application_id: "org.konnext.Konnext.full",
                telephony_allowed: true,
                apk_install_allowed: true,
                accessibility_allowed: true,
                leanback_tv: false,
            },
            MobileFlavorKind::Tv => Self {
                flavor: "tv",
                application_id: "org.konnext.Konnext.tv",
                telephony_allowed: false,
                apk_install_allowed: false,
                accessibility_allowed: false,
                leanback_tv: true,
            },
            MobileFlavorKind::Ios => Self {
                flavor: "ios",
                application_id: "org.konnext.Konnext",
                telephony_allowed: false,
                apk_install_allowed: false,
                accessibility_allowed: false,
                leanback_tv: false,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoManifestEntry {
    pub id: String,
    pub album: String,
    pub filename: String,
    pub size: u64,
    pub blake3_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoBackupDeltaSummary {
    pub missing_ids: Vec<String>,
    pub skipped_ids: Vec<String>,
    pub total_bytes_to_transfer: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhoneNetTunnelStats {
    pub active: bool,
    pub cellular_connected: bool,
    pub active_tunnels: u16,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub queued_outbound: u32,
    pub queued_inbound: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingQrBundle {
    pub uri: String,
    pub device_id: String,
    pub fingerprint_hex: String,
    pub sas_code: String,
    pub expires_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhotoBackupDecision {
    pub photo_id: String,
    pub should_upload: bool,
    pub blake3_hex: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbKeyMappingJson {
    pub hid_usage: u16,
    pub modifiers: u8,
    pub pressed: bool,
    pub iso_layout: String,
    pub label: &'static str,
}

pub struct SpakeChallengeState {
    spake: Spake2<Ed25519Group>,
    local_fp: [u8; 32],
    peer_fp: [u8; 32],
}

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
pub struct MobileRuntime {
    device_id: String,
    device_name: String,
    flavor: MobileFlavorKind,
    packet_bridge: PhoneNetPacketBridge,
    spake_challenges: Mutex<HashMap<String, SpakeChallengeState>>,
}

#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
pub struct MobileRuntime {
    device_id: String,
    device_name: String,
    flavor: MobileFlavorKind,
    max_queue_len: usize,
    phonenet_active: AtomicBool,
    cellular_connected: AtomicBool,
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
    outbound_packets: Mutex<VecDeque<Vec<u8>>>,
    inbound_packets: Mutex<VecDeque<Vec<u8>>>,
    spake_challenges: Mutex<HashMap<String, SpakeChallengeState>>,
}

impl MobileRuntime {
    pub fn new(
        device_id: &str,
        device_name: &str,
        flavor: MobileFlavorKind,
    ) -> Result<Self, BridgeError> {
        Self::with_queue_limit(device_id, device_name, flavor, 256)
    }

    pub fn with_queue_limit(
        device_id: &str,
        device_name: &str,
        flavor: MobileFlavorKind,
        max_queue_len: usize,
    ) -> Result<Self, BridgeError> {
        validate_non_empty_no_ctrl(device_id, 128, "device_id")?;
        validate_non_empty_no_ctrl(device_name, 128, "device_name")?;
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            Ok(Self {
                device_id: device_id.to_string(),
                device_name: device_name.to_string(),
                flavor,
                packet_bridge: PhoneNetPacketBridge::new(
                    PhoneNetSsrfPolicy::strict(),
                    max_queue_len.max(1),
                ),
                spake_challenges: Mutex::new(HashMap::new()),
            })
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            Ok(Self {
                device_id: device_id.to_string(),
                device_name: device_name.to_string(),
                flavor,
                max_queue_len: max_queue_len.max(1),
                phonenet_active: AtomicBool::new(false),
                cellular_connected: AtomicBool::new(false),
                bytes_tx: AtomicU64::new(0),
                bytes_rx: AtomicU64::new(0),
                outbound_packets: Mutex::new(VecDeque::new()),
                inbound_packets: Mutex::new(VecDeque::new()),
                spake_challenges: Mutex::new(HashMap::new()),
            })
        }
    }

    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    #[must_use]
    pub const fn flavor(&self) -> MobileFlavorKind {
        self.flavor
    }

    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    #[must_use]
    pub const fn packet_bridge(&self) -> &PhoneNetPacketBridge {
        &self.packet_bridge
    }

    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    #[must_use]
    pub fn adb_client() -> AdbClient {
        AdbClient::default()
    }

    pub fn set_phonenet_state(&self, active: bool, cellular_connected: bool) {
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            self.packet_bridge.set_active(active, cellular_connected);
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            self.phonenet_active.store(active, Ordering::Relaxed);
            self.cellular_connected
                .store(cellular_connected, Ordering::Relaxed);
            if !active {
                if let Ok(mut g) = self.outbound_packets.lock() {
                    g.clear();
                }
                if let Ok(mut g) = self.inbound_packets.lock() {
                    g.clear();
                }
            }
        }
    }

    pub fn enqueue_phonenet_outbound(&self, packet: &[u8]) -> Result<(), BridgeError> {
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            self.packet_bridge
                .push_outbound_tun_packet(packet)
                .map(|_| ())
                .map_err(map_net_error)
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            if !self.phonenet_active.load(Ordering::Relaxed) {
                return Err(BridgeError::InvalidInput(
                    "PhoneNet tunnel is inactive".into(),
                ));
            }
            let (dst_ip, dst_port) = validate_ipv4_tcp_udp_packet(packet)?;
            check_ssrf_ip(IpAddr::V4(dst_ip), dst_port)?;

            let mut guard = self
                .outbound_packets
                .lock()
                .map_err(|_| BridgeError::InvalidInput("outbound queue lock poisoned".into()))?;
            if guard.len() >= self.max_queue_len {
                return Err(BridgeError::InvalidInput(
                    "PhoneNet outbound queue full".into(),
                ));
            }
            guard.push_back(packet.to_vec());
            self.bytes_tx
                .fetch_add(u64::try_from(packet.len()).unwrap_or(0), Ordering::Relaxed);
            Ok(())
        }
    }

    #[must_use]
    pub fn poll_phonenet_outbound(&self) -> Option<Vec<u8>> {
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            self.packet_bridge.poll_outbound_tun_packet()
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            self.outbound_packets.lock().ok()?.pop_front()
        }
    }

    pub fn push_phonenet_inbound(&self, packet: &[u8]) -> Result<(), BridgeError> {
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            self.packet_bridge
                .push_inbound_tun_packet(packet)
                .map_err(map_net_error)
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            if !self.phonenet_active.load(Ordering::Relaxed) {
                return Err(BridgeError::InvalidInput(
                    "PhoneNet tunnel is inactive".into(),
                ));
            }
            let _ = validate_ipv4_tcp_udp_packet(packet)?;
            let mut guard = self
                .inbound_packets
                .lock()
                .map_err(|_| BridgeError::InvalidInput("inbound queue lock poisoned".into()))?;
            if guard.len() >= self.max_queue_len {
                return Err(BridgeError::InvalidInput(
                    "PhoneNet inbound queue full".into(),
                ));
            }
            guard.push_back(packet.to_vec());
            self.bytes_rx
                .fetch_add(u64::try_from(packet.len()).unwrap_or(0), Ordering::Relaxed);
            Ok(())
        }
    }

    #[must_use]
    pub fn poll_phonenet_inbound(&self) -> Option<Vec<u8>> {
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            self.packet_bridge.poll_inbound_tun_packet()
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            self.inbound_packets.lock().ok()?.pop_front()
        }
    }

    #[must_use]
    pub fn phonenet_stats(&self) -> PhoneNetTunnelStats {
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        {
            let st = self.packet_bridge.status();
            PhoneNetTunnelStats {
                active: st.active,
                cellular_connected: st.cellular_connected,
                active_tunnels: st.active_tunnels,
                bytes_tx: st.bytes_tx,
                bytes_rx: st.bytes_rx,
                queued_outbound: u32::from(st.active_tunnels),
                queued_inbound: 0,
            }
        }
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        {
            let active = self.phonenet_active.load(Ordering::Relaxed);
            let q_out = self
                .outbound_packets
                .lock()
                .map_or(0, |g| u32::try_from(g.len()).unwrap_or(u32::MAX));
            let q_in = self
                .inbound_packets
                .lock()
                .map_or(0, |g| u32::try_from(g.len()).unwrap_or(u32::MAX));
            PhoneNetTunnelStats {
                active,
                cellular_connected: self.cellular_connected.load(Ordering::Relaxed),
                active_tunnels: if active {
                    u16::try_from(q_out.min(u32::from(MAX_PHONENET_TUNNELS)))
                        .unwrap_or(MAX_PHONENET_TUNNELS)
                } else {
                    0
                },
                bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
                queued_outbound: q_out,
                queued_inbound: q_in,
            }
        }
    }

    pub fn build_pair_qr(
        &self,
        fingerprint_hex: &str,
        host: &str,
        port: u16,
        sas_code: &str,
        expires_unix_secs: u64,
    ) -> Result<PairingQrBundle, BridgeError> {
        let fp_bytes = decode_64_hex(fingerprint_hex, "fingerprint_hex")?;
        validate_sas_digits(sas_code)?;
        if port == 0 || host.is_empty() || host.len() > MAX_PHONENET_HOST_BYTES {
            return Err(BridgeError::InvalidInput("invalid QR host or port".into()));
        }
        let ip: IpAddr = host
            .parse()
            .map_err(|_| BridgeError::InvalidInput("QR host must be a valid IP".into()))?;
        if ip.is_unspecified() || ip.is_multicast() {
            return Err(BridgeError::SsrfBlocked(format!(
                "QR address {ip} is disallowed"
            )));
        }
        let sock = SocketAddr::new(ip, port);
        let fp_lower = fingerprint_hex.trim().to_ascii_lowercase();
        #[cfg(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        ))]
        let uri = PairQrPayload {
            version: BRIDGE_PROTOCOL_VERSION,
            device_id: self.device_id.clone(),
            fingerprint: CertFingerprint(fp_bytes),
            addr: sock,
            sas_code: sas_code.to_string(),
            expires_unix_secs,
        }
        .to_uri();
        #[cfg(not(any(
            not(any(target_os = "android", target_os = "ios")),
            feature = "proto-wire"
        )))]
        let uri = {
            let _ = fp_bytes;
            format!(
                "konnext://pair?v={BRIDGE_PROTOCOL_VERSION}&id={}&fp={fp_lower}&addr={sock}&sas={sas_code}&exp={expires_unix_secs}",
                self.device_id
            )
        };
        Ok(PairingQrBundle {
            uri,
            device_id: self.device_id.clone(),
            fingerprint_hex: fp_lower,
            sas_code: sas_code.to_string(),
            expires_unix_secs,
        })
    }

    pub fn begin_spake_session(
        &self,
        local_fp_hex: &str,
        peer_fp_hex: &str,
        sas_code: &str,
    ) -> Result<(String, Vec<u8>), BridgeError> {
        let local_fp = decode_64_hex(local_fp_hex, "local_fingerprint_hex")?;
        let peer_fp = decode_64_hex(peer_fp_hex, "peer_fingerprint_hex")?;
        validate_sas_digits(sas_code)?;

        let (spake, outbound) = Spake2::<Ed25519Group>::start_symmetric(
            &Password::new(sas_code.as_bytes()),
            &Identity::new(PAIRING_CONTEXT),
        );
        let challenge_id = Uuid::new_v4().to_string();
        let mut guard = self
            .spake_challenges
            .lock()
            .map_err(|_| BridgeError::Crypto("spake map lock poisoned".into()))?;
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(
            challenge_id.clone(),
            SpakeChallengeState {
                spake,
                local_fp,
                peer_fp,
            },
        );
        Ok((challenge_id, outbound))
    }

    pub fn complete_spake_session(
        &self,
        challenge_id: &str,
        peer_spake_msg: &[u8],
        peer_confirm_mac: Option<&[u8]>,
    ) -> Result<(String, Vec<u8>), BridgeError> {
        let entry = {
            let mut guard = self
                .spake_challenges
                .lock()
                .map_err(|_| BridgeError::Crypto("spake map lock poisoned".into()))?;
            guard
                .remove(challenge_id)
                .ok_or_else(|| BridgeError::Crypto("unknown or expired SPAKE challenge".into()))?
        };
        let mut shared = entry
            .spake
            .finish(peer_spake_msg)
            .map_err(|e| BridgeError::Crypto(format!("SPAKE2 finish failed: {e:?}")))?;
        let mac_key = blake3::derive_key("org.konnext.Konnext.pair.confirm.v1", &shared);
        let session_key = blake3::derive_key("org.konnext.Konnext.p2p.session.v1", &shared);
        shared.zeroize();

        let local_mac = compute_confirm_mac(&mac_key, entry.local_fp, entry.peer_fp);
        let expected_peer_mac = compute_confirm_mac(&mac_key, entry.peer_fp, entry.local_fp);

        if let Some(peer_mac) = peer_confirm_mac
            && (peer_mac.len() != 32 || !bool::from(expected_peer_mac.ct_eq(peer_mac)))
        {
            return Err(BridgeError::Crypto(
                "peer SAS confirmation MAC mismatch".into(),
            ));
        }
        Ok((
            blake3::Hash::from_bytes(session_key).to_hex().to_string(),
            local_mac.to_vec(),
        ))
    }
}

fn compute_confirm_mac(mac_key: &[u8; 32], sender_fp: [u8; 32], receiver_fp: [u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(mac_key);
    hasher.update(b"confirm");
    hasher.update(&sender_fp);
    hasher.update(&receiver_fp);
    *hasher.finalize().as_bytes()
}

pub fn push_sms_summary_checked(
    flavor: MobileFlavorKind,
    thread_id: &str,
    contact_name: &str,
    address: &str,
    snippet: &str,
    timestamp_ms: u64,
    unread_count: u32,
) -> Result<String, BridgeError> {
    if !FlavorCapabilities::for_flavor(flavor).telephony_allowed {
        return Err(BridgeError::FlavorDenied(format!(
            "SMS bridge disabled on '{}' flavor (requires 'full')",
            flavor.tag()
        )));
    }
    validate_non_empty_no_ctrl(thread_id, 128, "thread_id")?;
    validate_non_empty_no_ctrl(address, 64, "address")?;
    if contact_name.contains('\0') || contact_name.len() > 128 {
        return Err(BridgeError::InvalidInput("invalid contact_name".into()));
    }
    if snippet.contains('\0') || snippet.len() > 256 {
        return Err(BridgeError::InvalidInput("invalid snippet".into()));
    }
    let val = serde_json::json!({
        "threadId": thread_id,
        "contactName": contact_name,
        "address": address,
        "snippet": snippet,
        "timestampMs": timestamp_ms,
        "unreadCount": unread_count,
    });
    Ok(val.to_string())
}

#[expect(clippy::too_many_arguments)]
pub fn push_call_event_checked(
    flavor: MobileFlavorKind,
    call_id: &str,
    state: &str,
    number: &str,
    display_name: &str,
    bluetooth_hfp_active: bool,
    auto_pause_media: bool,
    timestamp_ms: u64,
) -> Result<String, BridgeError> {
    if !FlavorCapabilities::for_flavor(flavor).telephony_allowed {
        return Err(BridgeError::FlavorDenied(format!(
            "Call bridge disabled on '{}' flavor (requires 'full')",
            flavor.tag()
        )));
    }
    validate_non_empty_no_ctrl(call_id, 128, "call_id")?;
    if !matches!(state, "Idle" | "Ringing" | "Active" | "Ended") {
        return Err(BridgeError::InvalidInput(format!(
            "invalid call state '{state}'"
        )));
    }
    if number.len() > 64 || number.chars().any(char::is_control) {
        return Err(BridgeError::InvalidInput("invalid call number".into()));
    }
    if display_name.len() > 128 || display_name.contains('\0') {
        return Err(BridgeError::InvalidInput("invalid display_name".into()));
    }
    let val = serde_json::json!({
        "callId": call_id,
        "state": state,
        "number": number,
        "displayName": display_name,
        "bluetoothHfpActive": bluetooth_hfp_active,
        "autoPauseMedia": auto_pause_media,
        "timestampMs": timestamp_ms,
    });
    Ok(val.to_string())
}

pub fn compute_file_blake3_hex(path_str: &str) -> Result<String, BridgeError> {
    if path_str.is_empty() || path_str.contains('\0') {
        return Err(BridgeError::UnsafePath("empty or NUL file path".into()));
    }
    let canonical = std::fs::canonicalize(Path::new(path_str))?;
    let meta = std::fs::metadata(&canonical)?;
    if !meta.is_file() {
        return Err(BridgeError::UnsafePath("path is not a regular file".into()));
    }
    let mut file = std::fs::File::open(&canonical)?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

pub fn compute_photo_backup_delta_json(
    manifest_json: &str,
    existing_hashes_json: &str,
) -> Result<String, BridgeError> {
    let manifest: Vec<PhotoManifestEntry> = serde_json::from_str(manifest_json)
        .map_err(|e| BridgeError::InvalidInput(format!("invalid manifest JSON: {e}")))?;
    let existing: Vec<String> = serde_json::from_str(existing_hashes_json)
        .map_err(|e| BridgeError::InvalidInput(format!("invalid hashes JSON: {e}")))?;
    let existing_set: HashSet<String> = existing
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let mut missing_ids = Vec::new();
    let mut skipped_ids = Vec::new();
    let mut total_bytes_to_transfer = 0u64;
    for entry in manifest {
        let _ = decode_64_hex(&entry.blake3_hex, "manifest blake3_hex")?;
        let norm = entry.blake3_hex.trim().to_ascii_lowercase();
        if existing_set.contains(&norm) {
            skipped_ids.push(entry.id);
        } else {
            total_bytes_to_transfer = total_bytes_to_transfer.saturating_add(entry.size);
            missing_ids.push(entry.id);
        }
    }

    serde_json::to_string(&PhotoBackupDeltaSummary {
        missing_ids,
        skipped_ids,
        total_bytes_to_transfer,
    })
    .map_err(|e| BridgeError::InvalidInput(e.to_string()))
}

pub fn map_usb_key_json(
    scancode: u32,
    modifiers: u8,
    pressed: bool,
    iso_layout: &str,
) -> Result<String, BridgeError> {
    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    {
        let ev = UsbKeyboardPassthrough::encode_event(scancode, modifiers, pressed, iso_layout)
            .map_err(map_net_error)?;
        let decoded = UsbKeyboardPassthrough::decode_event(&ev).map_err(map_net_error)?;
        let payload = UsbKeyMappingJson {
            hid_usage: ev.hid_usage,
            modifiers: ev.modifiers,
            pressed: ev.pressed,
            iso_layout: ev.iso_layout,
            label: decoded.key_label,
        };
        serde_json::to_string(&payload).map_err(|e| BridgeError::InvalidInput(e.to_string()))
    }
    #[cfg(not(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    )))]
    {
        if iso_layout.is_empty()
            || iso_layout.len() > MAX_ISO_LAYOUT_BYTES
            || !iso_layout
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(BridgeError::InvalidInput(format!(
                "invalid ISO layout '{iso_layout}'"
            )));
        }
        let upper = iso_layout.to_ascii_uppercase();
        let canonical = if upper.starts_with("DE") {
            "DE"
        } else if upper.starts_with("FR") {
            "FR"
        } else if upper.starts_with("UK") || upper.starts_with("GB") {
            "UK"
        } else if upper.starts_with("JP") {
            "JP"
        } else {
            "US"
        };

        let effective_scancode = if canonical == "DE" {
            match scancode {
                21 => 44,
                44 => 21,
                _ => scancode,
            }
        } else if canonical == "FR" {
            match scancode {
                16 => 30,
                30 => 16,
                17 => 44,
                44 => 17,
                _ => scancode,
            }
        } else {
            scancode
        };

        let (hid_usage, label) = EVDEV_HID_TABLE
            .iter()
            .find_map(|&(sc, hid, lbl)| (sc == effective_scancode).then_some((hid, lbl)))
            .ok_or_else(|| BridgeError::InvalidInput(format!("unmapped scancode {scancode}")))?;

        let payload = UsbKeyMappingJson {
            hid_usage,
            modifiers,
            pressed,
            iso_layout: iso_layout.to_string(),
            label,
        };
        serde_json::to_string(&payload).map_err(|e| BridgeError::InvalidInput(e.to_string()))
    }
}

pub fn verify_sas_token_constant_time(
    sas_code: &str,
    expected_sas_code: &str,
) -> Result<bool, BridgeError> {
    validate_sas_digits(sas_code)?;
    validate_sas_digits(expected_sas_code)?;
    Ok(bool::from(
        sas_code.as_bytes().ct_eq(expected_sas_code.as_bytes()),
    ))
}

pub fn resolve_sandbox_dest(
    sandbox_root: &str,
    relative_path: &str,
) -> Result<(PathBuf, PathBuf), BridgeError> {
    if sandbox_root.is_empty() || sandbox_root.contains('\0') {
        return Err(BridgeError::UnsafePath("invalid sandbox root".into()));
    }
    if relative_path.is_empty()
        || relative_path.contains('\0')
        || relative_path.starts_with(['/', '\\'])
    {
        return Err(BridgeError::UnsafePath(relative_path.to_string()));
    }

    let root = Path::new(sandbox_root);
    std::fs::create_dir_all(root)?;
    let canonical_root = std::fs::canonicalize(root)?;

    let mut clean = PathBuf::new();
    for comp in Path::new(relative_path).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(BridgeError::UnsafePath(relative_path.to_string()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(BridgeError::UnsafePath(relative_path.to_string()));
    }

    let mut cursor = canonical_root.clone();
    for comp in clean.components() {
        cursor.push(comp);
        if let Ok(meta) = std::fs::symlink_metadata(&cursor)
            && meta.file_type().is_symlink()
        {
            return Err(BridgeError::UnsafePath(format!(
                "symlink escape rejected: {relative_path}"
            )));
        }
    }

    let dest = canonical_root.join(clean);
    let part = PathBuf::from(format!("{}.konnext.part", dest.display()));
    Ok((dest, part))
}

pub fn decode_64_hex(hex: &str, field: &str) -> Result<[u8; 32], BridgeError> {
    let s = hex.trim();
    if s.len() != 64 {
        return Err(BridgeError::InvalidInput(format!(
            "{field} must be 64 hex chars"
        )));
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let pair = &s[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| BridgeError::InvalidInput(format!("invalid hex in {field}")))?;
    }
    Ok(out)
}

pub fn validate_sas_digits(sas: &str) -> Result<(), BridgeError> {
    if sas.len() == 6 && sas.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(BridgeError::InvalidInput(
            "SAS code must be exactly 6 ASCII digits".into(),
        ))
    }
}

pub fn validate_non_empty_no_ctrl(
    value: &str,
    max_len: usize,
    field: &str,
) -> Result<(), BridgeError> {
    if value.is_empty() || value.len() > max_len || value.chars().any(char::is_control) {
        return Err(BridgeError::InvalidInput(format!(
            "{field} empty, oversized, or contains control chars"
        )));
    }
    Ok(())
}

#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
fn validate_ipv4_tcp_udp_packet(raw: &[u8]) -> Result<(std::net::Ipv4Addr, u16), BridgeError> {
    if raw.len() < 20 || raw.len() > MAX_PHONENET_DATA_BYTES {
        return Err(BridgeError::InvalidInput(
            "IPv4 packet size out of bounds".into(),
        ));
    }
    if (raw[0] >> 4) != 4 {
        return Err(BridgeError::InvalidInput("expected IPv4 packet".into()));
    }
    let ihl = usize::from(raw[0] & 0x0F) * 4;
    let total_len = usize::from(u16::from_be_bytes([raw[2], raw[3]]));
    if ihl < 20 || total_len < ihl || total_len > raw.len() {
        return Err(BridgeError::InvalidInput("invalid IPv4 header".into()));
    }
    let proto = raw[9];
    let min_l4 = match proto {
        6 => 20,
        17 => 8,
        _ => {
            return Err(BridgeError::InvalidInput(format!(
                "unsupported IPv4 protocol {proto}"
            )));
        }
    };
    if total_len - ihl < min_l4 {
        return Err(BridgeError::InvalidInput("truncated L4 header".into()));
    }
    let dst_ip = std::net::Ipv4Addr::new(raw[16], raw[17], raw[18], raw[19]);
    let dst_port = u16::from_be_bytes([raw[ihl + 2], raw[ihl + 3]]);
    Ok((dst_ip, dst_port))
}

#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
fn check_ssrf_ip(ip: IpAddr, port: u16) -> Result<(), BridgeError> {
    if port == 0 {
        return Err(BridgeError::SsrfBlocked("destination port 0".into()));
    }
    let blocked = match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified()
                || v4.octets()[0] == 0
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_private()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return check_ssrf_ip(IpAddr::V4(v4), port);
            }
            let seg0 = v6.segments()[0];
            v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00
                || (seg0 & 0xffc0) == 0xfe80
        }
    };
    if blocked {
        return Err(BridgeError::SsrfBlocked(format!(
            "destination {ip}:{port} blocked by SSRF guard"
        )));
    }
    Ok(())
}

#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
const EVDEV_HID_TABLE: &[(u32, u16, &str)] = &[
    (1, 0x29, "Esc"),
    (2, 0x1E, "1"),
    (3, 0x1F, "2"),
    (4, 0x20, "3"),
    (5, 0x21, "4"),
    (6, 0x22, "5"),
    (7, 0x23, "6"),
    (8, 0x24, "7"),
    (9, 0x25, "8"),
    (10, 0x26, "9"),
    (11, 0x27, "0"),
    (14, 0x2A, "Backspace"),
    (15, 0x2B, "Tab"),
    (16, 0x14, "Q"),
    (17, 0x1A, "W"),
    (18, 0x08, "E"),
    (19, 0x15, "R"),
    (20, 0x17, "T"),
    (21, 0x1C, "Y"),
    (22, 0x18, "U"),
    (23, 0x0C, "I"),
    (24, 0x12, "O"),
    (25, 0x13, "P"),
    (28, 0x28, "Enter"),
    (29, 0xE0, "LeftCtrl"),
    (30, 0x04, "A"),
    (31, 0x16, "S"),
    (32, 0x07, "D"),
    (33, 0x09, "F"),
    (34, 0x0A, "G"),
    (35, 0x0B, "H"),
    (36, 0x0D, "J"),
    (37, 0x0E, "K"),
    (38, 0x0F, "L"),
    (42, 0xE1, "LeftShift"),
    (44, 0x1D, "Z"),
    (45, 0x1B, "X"),
    (46, 0x06, "C"),
    (47, 0x19, "V"),
    (48, 0x05, "B"),
    (49, 0x11, "N"),
    (50, 0x10, "M"),
    (57, 0x2C, "Space"),
    (86, 0x64, "NonUsBackslash"),
    (89, 0x87, "International1"),
    (124, 0x89, "International3"),
];
