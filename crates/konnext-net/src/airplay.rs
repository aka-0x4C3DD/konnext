//! Native `AirPlay` (`HTTP`/`RTSP/1.0`) and `RAOP` screen + audio receiver with `mDNS` TXT builders.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use konnext_proto::phase4::AirPlayReceiverStatus;
use konnext_proto::screen::MAX_NAME_BYTES;
use mdns_sd::{ServiceDaemon, ServiceInfo};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::NetError;
use crate::net_guard::is_private_or_tailscale_ip;

pub const AIRPLAY_MDNS_SERVICE_TYPE: &str = "_airplay._tcp.local.";
pub const RAOP_MDNS_SERVICE_TYPE: &str = "_raop._tcp.local.";
pub const DEFAULT_AIRPLAY_PORT: u16 = 7000;
pub const DEFAULT_RAOP_PORT: u16 = 5000;
pub const RTP_PAYLOAD_TYPE_H264: u8 = 96;
pub const RTP_PAYLOAD_TYPE_PCM: u8 = 97;

const MAX_RTSP_HEADER_BYTES: usize = 16 * 1024;
const MAX_RTSP_BODY_BYTES: usize = 256 * 1024;
const MAX_RTP_PACKET_BYTES: usize = 65_536;
const FRAME_CHANNEL_CAPACITY: usize = 128;
const MAX_FAILED_PIN_ATTEMPTS: u32 = 5;
const PIN_LOCKOUT_DURATION: Duration = Duration::from_secs(30);
const MAX_TRACKED_PIN_IPS: usize = 1024;

/// Configuration for [`AirPlayReceiver`].
#[derive(Clone)]
pub struct AirPlayReceiverConfig {
    pub enabled: bool,
    pub receiver_name: String,
    pub bind: IpAddr,
    pub airplay_port: u16,
    pub raop_port: u16,
    pub audio_enabled: bool,
    pub pairing_pin: Option<Zeroizing<String>>,
    pub device_id_mac: [u8; 6],
    pub advertise_mdns: bool,
}

impl fmt::Debug for AirPlayReceiverConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AirPlayReceiverConfig")
            .field("enabled", &self.enabled)
            .field("receiver_name", &self.receiver_name)
            .field("bind", &self.bind)
            .field("airplay_port", &self.airplay_port)
            .field("raop_port", &self.raop_port)
            .field("audio_enabled", &self.audio_enabled)
            .field(
                "pairing_pin",
                &self.pairing_pin.as_ref().map(|_| "[REDACTED]"),
            )
            .field("device_id_mac", &format_mac(self.device_id_mac))
            .field("advertise_mdns", &self.advertise_mdns)
            .finish()
    }
}

impl AirPlayReceiverConfig {
    /// Create a default enabled configuration binding to `bind` on ephemeral ports.
    #[must_use]
    pub fn new(receiver_name: impl Into<String>, bind: IpAddr) -> Self {
        Self {
            enabled: true,
            receiver_name: receiver_name.into(),
            bind,
            airplay_port: 0,
            raop_port: 0,
            audio_enabled: true,
            pairing_pin: None,
            device_id_mac: [0x02, 0x4B, 0x4E, 0x58, 0x00, 0x01],
            advertise_mdns: false,
        }
    }

    #[must_use]
    pub const fn with_ports(mut self, airplay_port: u16, raop_port: u16) -> Self {
        self.airplay_port = airplay_port;
        self.raop_port = raop_port;
        self
    }

    #[must_use]
    pub fn with_pin(mut self, pin: impl Into<String>) -> Self {
        self.pairing_pin = Some(Zeroizing::new(pin.into()));
        self
    }

    #[must_use]
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub const fn with_audio_enabled(mut self, audio_enabled: bool) -> Self {
        self.audio_enabled = audio_enabled;
        self
    }

    #[must_use]
    pub const fn with_device_mac(mut self, mac: [u8; 6]) -> Self {
        self.device_id_mac = mac;
        self
    }

    #[must_use]
    pub const fn with_mdns(mut self, advertise_mdns: bool) -> Self {
        self.advertise_mdns = advertise_mdns;
        self
    }

    /// Validate bind IP, receiver name, and optional 4-digit pairing PIN.
    pub fn validate(&self) -> Result<(), NetError> {
        if !is_private_or_tailscale_ip(self.bind) {
            return Err(NetError::AddressBlocked(self.bind));
        }
        if self.receiver_name.is_empty()
            || self.receiver_name.len() > MAX_NAME_BYTES
            || self.receiver_name.chars().any(char::is_control)
        {
            return Err(NetError::Pairing(
                "AirPlay receiver_name empty, oversized, or contains control characters".into(),
            ));
        }
        if let Some(pin) = &self.pairing_pin
            && (pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(NetError::Pairing(
                "AirPlay pairing PIN must be exactly 4 ASCII digits".into(),
            ));
        }
        Ok(())
    }
}

/// Constructed `mDNS` advertisement metadata (`_airplay._tcp` or `_raop._tcp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirPlayMdnsRecord {
    pub service_type: &'static str,
    pub instance_name: String,
    pub port: u16,
    pub txt: Vec<(String, String)>,
}

fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

fn format_mac_compact(mac: [u8; 6]) -> String {
    let mut out = String::with_capacity(12);
    for b in mac {
        let _ = write!(out, "{b:02X}");
    }
    out
}

/// Build `_airplay._tcp.local.` service instance and TXT properties.
pub fn build_airplay_mdns_record(
    config: &AirPlayReceiverConfig,
    actual_airplay_port: u16,
) -> Result<AirPlayMdnsRecord, NetError> {
    config.validate()?;
    if actual_airplay_port == 0 {
        return Err(NetError::Discovery("AirPlay port must be non-zero".into()));
    }
    let pin_required = config.pairing_pin.is_some();
    let device_id = format_mac(config.device_id_mac);
    let mut pi_bytes = [0u8; 16];
    let pi_hash = blake3::hash(config.receiver_name.as_bytes());
    pi_bytes.copy_from_slice(&pi_hash.as_bytes()[..16]);
    pi_bytes[6] = (pi_bytes[6] & 0x0F) | 0x40;
    pi_bytes[8] = (pi_bytes[8] & 0x3F) | 0x80;
    let pi = Uuid::from_bytes(pi_bytes).to_string();
    let flags = if pin_required { "0x44" } else { "0x4" };
    let pw = if pin_required { "true" } else { "false" };
    let txt = vec![
        ("deviceid".into(), device_id),
        ("features".into(), "0x5A7FFFF7,0x1E".into()),
        ("flags".into(), flags.into()),
        ("model".into(), "KonnextReceiver1,1".into()),
        ("protovers".into(), "1.1".into()),
        ("srcvers".into(), "220.68".into()),
        ("vv".into(), "2".into()),
        ("pi".into(), pi),
        ("pw".into(), pw.into()),
    ];
    Ok(AirPlayMdnsRecord {
        service_type: AIRPLAY_MDNS_SERVICE_TYPE,
        instance_name: config.receiver_name.clone(),
        port: actual_airplay_port,
        txt,
    })
}

/// Build `_raop._tcp.local.` service instance (`<HEXMAC>@<Name>`) and TXT properties.
pub fn build_raop_mdns_record(
    config: &AirPlayReceiverConfig,
    actual_raop_port: u16,
) -> Result<AirPlayMdnsRecord, NetError> {
    config.validate()?;
    if actual_raop_port == 0 {
        return Err(NetError::Discovery("RAOP port must be non-zero".into()));
    }
    let pin_required = config.pairing_pin.is_some();
    let pw = if pin_required { "true" } else { "false" };
    let instance_name = format!(
        "{}@{}",
        format_mac_compact(config.device_id_mac),
        config.receiver_name
    );
    let txt = vec![
        ("txtvers".into(), "1".into()),
        ("ch".into(), "2".into()),
        ("cn".into(), "0,1,2,3".into()),
        ("da".into(), "true".into()),
        ("et".into(), "0,3,5".into()),
        ("md".into(), "0,1,2".into()),
        ("pw".into(), pw.into()),
        ("sr".into(), "44100".into()),
        ("ss".into(), "16".into()),
        ("tp".into(), "UDP".into()),
        ("vn".into(), "65537".into()),
        ("vs".into(), "220.68".into()),
    ];
    Ok(AirPlayMdnsRecord {
        service_type: RAOP_MDNS_SERVICE_TYPE,
        instance_name,
        port: actual_raop_port,
        txt,
    })
}

struct AirPlayMdnsGuard {
    daemon: ServiceDaemon,
    fullnames: Vec<String>,
}

impl AirPlayMdnsGuard {
    fn register(
        airplay_rec: &AirPlayMdnsRecord,
        raop_rec: &AirPlayMdnsRecord,
        ips: &[IpAddr],
    ) -> Result<Self, NetError> {
        let daemon = ServiceDaemon::new().map_err(|e| NetError::Discovery(e.to_string()))?;
        let mut fullnames = Vec::with_capacity(2);
        let host_label = format!(
            "konnext-{}.local.",
            airplay_rec
                .txt
                .first()
                .map_or("receiver", |(_, v)| v.as_str())
                .replace(':', "")
        );
        for rec in [airplay_rec, raop_rec] {
            let props: Vec<(&str, &str)> = rec
                .txt
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let info = ServiceInfo::new(
                rec.service_type,
                &rec.instance_name,
                &host_label,
                ips,
                rec.port,
                &props[..],
            )
            .map_err(|e| NetError::Discovery(e.to_string()))?;
            let fullname = info.get_fullname().to_string();
            daemon
                .register(info)
                .map_err(|e| NetError::Discovery(e.to_string()))?;
            fullnames.push(fullname);
        }
        Ok(Self { daemon, fullnames })
    }
}

impl Drop for AirPlayMdnsGuard {
    fn drop(&mut self) {
        for name in &self.fullnames {
            let _ = self.daemon.unregister(name);
        }
        let _ = self.daemon.shutdown();
    }
}

/// Decoded RTP frame delivered from the `AirPlay` video or audio UDP receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirPlayMediaFrame {
    VideoH264 {
        ssrc: u32,
        seq: u16,
        timestamp: u32,
        marker: bool,
        payload: Vec<u8>,
    },
    AudioPcm {
        ssrc: u32,
        seq: u16,
        timestamp: u32,
        sample_rate: u32,
        channels: u8,
        payload: Vec<u8>,
    },
}

/// Parsed RFC 3550 RTP packet slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtpPacket<'a> {
    pub payload_type: u8,
    pub marker: bool,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: &'a [u8],
}

/// Construct an RFC 3550 RTP packet (12-byte header + payload).
#[must_use]
pub fn build_rtp_packet(
    payload_type: u8,
    marker: bool,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.push(0x80); // V=2, P=0, X=0, CC=0
    out.push((u8::from(marker) << 7) | (payload_type & 0x7F));
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp.to_be_bytes());
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Parse and validate an RFC 3550 RTP packet (version 2, CSRC/extension/padding bounds checked).
pub fn parse_rtp_packet(packet: &[u8]) -> Result<RtpPacket<'_>, NetError> {
    if packet.len() < 12 || packet.len() > MAX_RTP_PACKET_BYTES {
        return Err(NetError::Connection(
            "RTP packet length out of bounds".into(),
        ));
    }
    let version = packet[0] >> 6;
    if version != 2 {
        return Err(NetError::Connection("unsupported RTP version".into()));
    }
    let padding = (packet[0] & 0x20) != 0;
    let extension = (packet[0] & 0x10) != 0;
    let csrc_count = usize::from(packet[0] & 0x0F);
    let marker = (packet[1] & 0x80) != 0;
    let payload_type = packet[1] & 0x7F;
    let seq = u16::from_be_bytes([packet[2], packet[3]]);
    let timestamp = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    let ssrc = u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]);

    let mut offset = 12 + csrc_count * 4;
    if offset > packet.len() {
        return Err(NetError::Connection("RTP CSRC list truncated".into()));
    }
    if extension {
        if offset + 4 > packet.len() {
            return Err(NetError::Connection(
                "RTP extension header truncated".into(),
            ));
        }
        let ext_words = usize::from(u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]));
        offset += 4 + ext_words * 4;
        if offset > packet.len() {
            return Err(NetError::Connection("RTP extension body truncated".into()));
        }
    }
    let mut end = packet.len();
    if padding {
        let pad_len = usize::from(packet[end - 1]);
        if pad_len == 0 || pad_len > end - offset {
            return Err(NetError::Connection("invalid RTP padding length".into()));
        }
        end -= pad_len;
    }
    Ok(RtpPacket {
        payload_type,
        marker,
        seq,
        timestamp,
        ssrc,
        payload: &packet[offset..end],
    })
}

/// Live receiver statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AirPlayStats {
    pub video_frames_rx: u64,
    pub audio_frames_rx: u64,
    pub bytes_rx: u64,
    pub sessions_accepted: u64,
    pub pin_failures: u64,
}

struct ActiveSession {
    client_name: String,
    recording: bool,
}

struct PinRateEntry {
    failures: u32,
    blocked_until: Option<Instant>,
}

struct SharedAirPlayState {
    enabled: AtomicBool,
    audio_enabled: bool,
    receiver_name: String,
    airplay_addr: SocketAddr,
    raop_addr: SocketAddr,
    video_rtp_addr: SocketAddr,
    audio_rtp_addr: SocketAddr,
    pin_digest: Option<[u8; 32]>,
    pin_len: usize,
    sessions: Mutex<HashMap<String, ActiveSession>>,
    pin_attempts: Mutex<HashMap<IpAddr, PinRateEntry>>,
    client_name: RwLock<Option<String>>,
    mirroring_active: AtomicBool,
    video_frames_rx: AtomicU64,
    audio_frames_rx: AtomicU64,
    bytes_rx: AtomicU64,
    sessions_accepted: AtomicU64,
    pin_failures: AtomicU64,
}

impl SharedAirPlayState {
    fn snapshot_status(&self) -> AirPlayReceiverStatus {
        let active = self.enabled.load(Ordering::Relaxed);
        let client_name = if active {
            self.client_name.read().ok().and_then(|guard| guard.clone())
        } else {
            None
        };
        AirPlayReceiverStatus {
            active,
            receiver_name: self.receiver_name.clone(),
            raop_port: self.raop_addr.port(),
            airplay_port: self.airplay_addr.port(),
            audio_enabled: self.audio_enabled,
            mirroring_active: active && self.mirroring_active.load(Ordering::Relaxed),
            client_name,
        }
    }

    fn verify_pin(&self, candidate: &str) -> bool {
        let Some(expected_digest) = self.pin_digest else {
            return true;
        };
        let cand_digest = *blake3::hash(candidate.as_bytes()).as_bytes();
        let digest_eq = expected_digest.ct_eq(&cand_digest);
        let len_eq = self
            .pin_len
            .to_le_bytes()
            .ct_eq(&candidate.len().to_le_bytes());
        bool::from(digest_eq & len_eq)
    }

    fn is_pin_rate_limited(&self, peer_ip: IpAddr, now: Instant) -> bool {
        let Ok(mut guard) = self.pin_attempts.lock() else {
            return false;
        };
        guard.retain(|_, entry| entry.blocked_until.is_none_or(|until| now < until));
        guard
            .get(&peer_ip)
            .is_some_and(|entry| entry.failures >= MAX_FAILED_PIN_ATTEMPTS)
    }

    fn record_pin_failure(&self, peer_ip: IpAddr, now: Instant) {
        self.pin_failures.fetch_add(1, Ordering::Relaxed);
        let Ok(mut guard) = self.pin_attempts.lock() else {
            return;
        };
        guard.retain(|_, entry| entry.blocked_until.is_none_or(|until| now < until));
        if guard.len() >= MAX_TRACKED_PIN_IPS
            && !guard.contains_key(&peer_ip)
            && let Some(evict_ip) = guard.keys().next().copied()
        {
            guard.remove(&evict_ip);
        }
        let entry = guard.entry(peer_ip).or_insert(PinRateEntry {
            failures: 0,
            blocked_until: None,
        });
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= MAX_FAILED_PIN_ATTEMPTS {
            entry.blocked_until = Some(now + PIN_LOCKOUT_DURATION);
        }
    }

    fn clear_pin_failures(&self, peer_ip: IpAddr) {
        if let Ok(mut guard) = self.pin_attempts.lock() {
            guard.remove(&peer_ip);
        }
    }

    fn has_recording_session(&self) -> bool {
        self.sessions
            .lock()
            .is_ok_and(|guard| guard.values().any(|s| s.recording))
    }

    fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            self.mirroring_active.store(false, Ordering::Relaxed);
            if let Ok(mut guard) = self.client_name.write() {
                *guard = None;
            }
            if let Ok(mut sessions) = self.sessions.lock() {
                sessions.clear();
            }
        }
    }
}

/// Async `AirPlay` + `RAOP` receiver (`HTTP`/`RTSP/1.0` + dual `UDP/RTP`).
pub struct AirPlayReceiver;

impl AirPlayReceiver {
    /// Bind `AirPlay` control (`TCP`), `RAOP` control (`TCP`), video `RTP` (`UDP`), and audio `RTP` (`UDP`) listeners.
    pub async fn start(
        config: AirPlayReceiverConfig,
    ) -> Result<(AirPlayReceiverHandle, mpsc::Receiver<AirPlayMediaFrame>), NetError> {
        config.validate()?;

        let airplay_listener =
            TcpListener::bind(SocketAddr::new(config.bind, config.airplay_port)).await?;
        let airplay_addr = airplay_listener.local_addr()?;

        let raop_listener =
            TcpListener::bind(SocketAddr::new(config.bind, config.raop_port)).await?;
        let raop_addr = raop_listener.local_addr()?;

        let video_udp = UdpSocket::bind(SocketAddr::new(config.bind, 0)).await?;
        let video_rtp_addr = video_udp.local_addr()?;

        let audio_udp = UdpSocket::bind(SocketAddr::new(config.bind, 0)).await?;
        let audio_rtp_addr = audio_udp.local_addr()?;

        let airplay_mdns = build_airplay_mdns_record(&config, airplay_addr.port())?;
        let raop_mdns = build_raop_mdns_record(&config, raop_addr.port())?;
        let mdns_guard = if config.advertise_mdns {
            let ips = if config.bind.is_loopback() {
                vec![config.bind]
            } else {
                let discovered = crate::discovery::local_lan_ips();
                if discovered.is_empty() {
                    vec![config.bind]
                } else {
                    discovered
                }
            };
            Some(AirPlayMdnsGuard::register(&airplay_mdns, &raop_mdns, &ips)?)
        } else {
            None
        };

        let pin_digest = config
            .pairing_pin
            .as_ref()
            .map(|p| *blake3::hash(p.as_bytes()).as_bytes());
        let pin_len = config.pairing_pin.as_ref().map_or(0, |p| p.len());

        let state = Arc::new(SharedAirPlayState {
            enabled: AtomicBool::new(config.enabled),
            audio_enabled: config.audio_enabled,
            receiver_name: config.receiver_name,
            airplay_addr,
            raop_addr,
            video_rtp_addr,
            audio_rtp_addr,
            pin_digest,
            pin_len,
            sessions: Mutex::new(HashMap::new()),
            pin_attempts: Mutex::new(HashMap::new()),
            client_name: RwLock::new(None),
            mirroring_active: AtomicBool::new(false),
            video_frames_rx: AtomicU64::new(0),
            audio_frames_rx: AtomicU64::new(0),
            bytes_rx: AtomicU64::new(0),
            sessions_accepted: AtomicU64::new(0),
            pin_failures: AtomicU64::new(0),
        });

        let (frames_tx, frames_rx) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(run_receiver_loops(
            Arc::clone(&state),
            airplay_listener,
            raop_listener,
            video_udp,
            audio_udp,
            frames_tx,
            shutdown_rx,
        ));

        Ok((
            AirPlayReceiverHandle {
                state,
                airplay_mdns,
                raop_mdns,
                _mdns_guard: mdns_guard,
                shutdown_tx,
                task,
            },
            frames_rx,
        ))
    }
}

/// Running handle for [`AirPlayReceiver`].
pub struct AirPlayReceiverHandle {
    state: Arc<SharedAirPlayState>,
    airplay_mdns: AirPlayMdnsRecord,
    raop_mdns: AirPlayMdnsRecord,
    _mdns_guard: Option<AirPlayMdnsGuard>,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl fmt::Debug for AirPlayReceiverHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AirPlayReceiverHandle")
            .field("status", &self.status())
            .field("airplay_addr", &self.state.airplay_addr)
            .field("raop_addr", &self.state.raop_addr)
            .finish_non_exhaustive()
    }
}

impl AirPlayReceiverHandle {
    #[must_use]
    pub fn airplay_addr(&self) -> SocketAddr {
        self.state.airplay_addr
    }

    #[must_use]
    pub fn raop_addr(&self) -> SocketAddr {
        self.state.raop_addr
    }

    #[must_use]
    pub fn video_rtp_addr(&self) -> SocketAddr {
        self.state.video_rtp_addr
    }

    #[must_use]
    pub fn audio_rtp_addr(&self) -> SocketAddr {
        self.state.audio_rtp_addr
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.state.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.state.set_enabled(enabled);
    }

    #[must_use]
    pub fn status(&self) -> AirPlayReceiverStatus {
        self.state.snapshot_status()
    }

    #[must_use]
    pub fn stats(&self) -> AirPlayStats {
        AirPlayStats {
            video_frames_rx: self.state.video_frames_rx.load(Ordering::Relaxed),
            audio_frames_rx: self.state.audio_frames_rx.load(Ordering::Relaxed),
            bytes_rx: self.state.bytes_rx.load(Ordering::Relaxed),
            sessions_accepted: self.state.sessions_accepted.load(Ordering::Relaxed),
            pin_failures: self.state.pin_failures.load(Ordering::Relaxed),
        }
    }

    #[must_use]
    pub fn mdns_records(&self) -> (AirPlayMdnsRecord, AirPlayMdnsRecord) {
        (self.airplay_mdns.clone(), self.raop_mdns.clone())
    }

    pub async fn shutdown(self) -> Result<(), NetError> {
        let _ = self.shutdown_tx.send(true);
        self.task
            .await
            .map_err(|e| NetError::Connection(format!("AirPlay receiver task join error: {e}")))
    }
}

async fn run_receiver_loops(
    state: Arc<SharedAirPlayState>,
    airplay_listener: TcpListener,
    raop_listener: TcpListener,
    video_udp: UdpSocket,
    audio_udp: UdpSocket,
    frames_tx: mpsc::Sender<AirPlayMediaFrame>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut workers = JoinSet::new();

    let v_state = Arc::clone(&state);
    let v_tx = frames_tx.clone();
    let v_rx = shutdown_rx.clone();
    workers.spawn(run_udp_rtp_loop(v_state, video_udp, false, v_tx, v_rx));

    let a_state = Arc::clone(&state);
    let a_tx = frames_tx;
    let a_rx = shutdown_rx.clone();
    workers.spawn(run_udp_rtp_loop(a_state, audio_udp, true, a_tx, a_rx));

    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = airplay_listener.accept() => {
                if let Ok((stream, peer)) = accepted && is_private_or_tailscale_ip(peer.ip()) {
                    let s = Arc::clone(&state);
                    let rx = shutdown_rx.clone();
                    workers.spawn(handle_control_connection(s, stream, peer.ip(), false, rx));
                }
            }
            accepted = raop_listener.accept() => {
                if let Ok((stream, peer)) = accepted && is_private_or_tailscale_ip(peer.ip()) {
                    let s = Arc::clone(&state);
                    let rx = shutdown_rx.clone();
                    workers.spawn(handle_control_connection(s, stream, peer.ip(), true, rx));
                }
            }
        }
    }

    workers.abort_all();
    while workers.join_next().await.is_some() {}
}

async fn run_udp_rtp_loop(
    state: Arc<SharedAirPlayState>,
    sock: UdpSocket,
    is_audio: bool,
    frames_tx: mpsc::Sender<AirPlayMediaFrame>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; MAX_RTP_PACKET_BYTES];
    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            res = sock.recv_from(&mut buf) => {
                let Ok((n, src)) = res else {
                    continue;
                };
                if !is_private_or_tailscale_ip(src.ip())
                    || !state.enabled.load(Ordering::Relaxed)
                    || (is_audio && !state.audio_enabled)
                    || !state.has_recording_session()
                {
                    continue;
                }
                let Ok(pkt) = parse_rtp_packet(&buf[..n]) else {
                    continue;
                };
                state.bytes_rx.fetch_add(u64::try_from(n).unwrap_or(0), Ordering::Relaxed);
                let frame = if is_audio {
                    state.audio_frames_rx.fetch_add(1, Ordering::Relaxed);
                    AirPlayMediaFrame::AudioPcm {
                        ssrc: pkt.ssrc,
                        seq: pkt.seq,
                        timestamp: pkt.timestamp,
                        sample_rate: 44_100,
                        channels: 2,
                        payload: pkt.payload.to_vec(),
                    }
                } else {
                    state.video_frames_rx.fetch_add(1, Ordering::Relaxed);
                    AirPlayMediaFrame::VideoH264 {
                        ssrc: pkt.ssrc,
                        seq: pkt.seq,
                        timestamp: pkt.timestamp,
                        marker: pkt.marker,
                        payload: pkt.payload.to_vec(),
                    }
                };
                let _ = frames_tx.try_send(frame);
            }
        }
    }
}

struct ControlRequest {
    method: String,
    target: String,
    version: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct ConnectionAuthState {
    peer_ip: IpAddr,
    pin_verified: bool,
    pin_started: bool,
    failed_pin_attempts: u32,
}

async fn read_control_request(stream: &mut TcpStream) -> Result<Option<ControlRequest>, NetError> {
    let mut raw = Vec::new();
    let mut byte_buf = [0u8; 1];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut byte_buf))
            .await
            .map_err(|_| NetError::Connection("RTSP/HTTP header read timed out".into()))??;
        if n == 0 {
            return if raw.is_empty() {
                Ok(None)
            } else {
                Err(NetError::Connection("truncated RTSP/HTTP request".into()))
            };
        }
        raw.push(byte_buf[0]);
        if raw.len() > MAX_RTSP_HEADER_BYTES {
            return Err(NetError::Connection(
                "RTSP/HTTP header exceeds 16 KiB cap".into(),
            ));
        }
        if raw.ends_with(b"\r\n\r\n") {
            break;
        }
    }

    let header_str = std::str::from_utf8(&raw)
        .map_err(|_| NetError::Connection("non-UTF8 RTSP/HTTP header".into()))?;
    let mut lines = header_str.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| NetError::Connection("missing request line".into()))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| NetError::Connection("missing method".into()))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| NetError::Connection("missing request target".into()))?
        .to_string();
    let version = parts.next().unwrap_or("RTSP/1.0").to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_RTSP_BODY_BYTES {
        return Err(NetError::Connection(
            "RTSP/HTTP body exceeds 256 KiB cap".into(),
        ));
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        stream.read_exact(&mut body).await?;
    }

    Ok(Some(ControlRequest {
        method,
        target,
        version,
        headers,
        body,
    }))
}

async fn write_control_response(
    stream: &mut TcpStream,
    proto: &str,
    code: u16,
    reason: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
) -> Result<(), NetError> {
    let mut out = format!("{proto} {code} {reason}\r\n");
    for (k, v) in extra_headers {
        let _ = write!(out, "{k}: {v}\r\n");
    }
    let _ = write!(out, "Content-Length: {}\r\n\r\n", body.len());
    stream.write_all(out.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    Ok(())
}

async fn handle_control_connection(
    state: Arc<SharedAirPlayState>,
    mut stream: TcpStream,
    peer_ip: IpAddr,
    default_audio: bool,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut auth = ConnectionAuthState {
        peer_ip,
        pin_verified: state.pin_digest.is_none(),
        pin_started: false,
        failed_pin_attempts: 0,
    };

    loop {
        let req = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = read_control_request(&mut stream) => {
                match res {
                    Ok(Some(req)) => req,
                    Ok(None) | Err(_) => break,
                }
            }
        };

        let proto = if req.version.starts_with("HTTP/") {
            "HTTP/1.1"
        } else {
            "RTSP/1.0"
        };
        let cseq = req
            .headers
            .get("cseq")
            .cloned()
            .unwrap_or_else(|| "0".into());

        if !state.enabled.load(Ordering::Relaxed) {
            let _ = write_control_response(
                &mut stream,
                proto,
                403,
                "Forbidden",
                &[("CSeq", cseq)],
                br#"{"error":"AirPlay receiver disabled"}"#,
            )
            .await;
            continue;
        }

        let close_after = dispatch_request(
            &state,
            &mut auth,
            &req,
            proto,
            &cseq,
            default_audio,
            &mut stream,
        )
        .await
        .unwrap_or(true);
        if close_after {
            break;
        }
    }
}

async fn dispatch_request(
    state: &SharedAirPlayState,
    auth: &mut ConnectionAuthState,
    req: &ControlRequest,
    proto: &str,
    cseq: &str,
    default_audio: bool,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    let path = req.target.split('?').next().unwrap_or(&req.target);
    match (req.method.as_str(), path) {
        ("OPTIONS", _) => {
            write_control_response(
                stream,
                proto,
                200,
                "OK",
                &[
                    ("CSeq", cseq.to_string()),
                    (
                        "Public",
                        "ANNOUNCE, SETUP, RECORD, PAUSE, FLUSH, TEARDOWN, OPTIONS, GET_PARAMETER, SET_PARAMETER".into(),
                    ),
                ],
                b"",
            )
            .await?;
            Ok(false)
        }
        ("GET", "/info") => handle_get_info(state, proto, cseq, stream).await,
        ("POST", "/pair-pin-start") => {
            handle_pair_pin_start(state, auth, proto, cseq, stream).await
        }
        ("POST", "/pair-pin-verify") => {
            handle_pair_pin_verify(state, auth, req, proto, cseq, stream).await
        }
        ("SETUP", _) => {
            handle_setup(
                state,
                auth,
                req,
                ReplyCtx {
                    path,
                    proto,
                    cseq,
                    default_audio,
                },
                stream,
            )
            .await
        }
        ("RECORD", _) => handle_record(state, auth, req, proto, cseq, stream).await,
        ("TEARDOWN", _) => handle_teardown(state, auth, req, proto, cseq, stream).await,
        _ => {
            write_control_response(
                stream,
                proto,
                501,
                "Not Implemented",
                &[("CSeq", cseq.to_string())],
                b"",
            )
            .await?;
            Ok(false)
        }
    }
}

async fn handle_get_info(
    state: &SharedAirPlayState,
    proto: &str,
    cseq: &str,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    let status = state.snapshot_status();
    let info = serde_json::json!({
        "name": status.receiver_name,
        "model": "KonnextReceiver1,1",
        "srcvers": "220.68",
        "pin_required": state.pin_digest.is_some(),
        "audio_enabled": status.audio_enabled,
        "mirroring_active": status.mirroring_active,
        "airplay_port": status.airplay_port,
        "raop_port": status.raop_port,
        "video_rtp_port": state.video_rtp_addr.port(),
        "audio_rtp_port": state.audio_rtp_addr.port(),
    });
    let body = serde_json::to_vec(&info).unwrap_or_default();
    write_control_response(
        stream,
        proto,
        200,
        "OK",
        &[
            ("CSeq", cseq.to_string()),
            ("Content-Type", "application/json".into()),
        ],
        &body,
    )
    .await?;
    Ok(false)
}

async fn handle_pair_pin_start(
    state: &SharedAirPlayState,
    auth: &mut ConnectionAuthState,
    proto: &str,
    cseq: &str,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    if state.pin_digest.is_some() && state.is_pin_rate_limited(auth.peer_ip, Instant::now()) {
        write_control_response(
            stream,
            proto,
            429,
            "Too Many Requests",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
        return Ok(true);
    }
    auth.pin_started = true;
    let body = serde_json::to_vec(&serde_json::json!({
        "salt": Uuid::new_v4().to_string(),
        "pk": "konnext-pair-pin-v1",
    }))
    .unwrap_or_default();
    write_control_response(
        stream,
        proto,
        200,
        "OK",
        &[
            ("CSeq", cseq.to_string()),
            ("Content-Type", "application/json".into()),
        ],
        &body,
    )
    .await?;
    Ok(false)
}

async fn handle_pair_pin_verify(
    state: &SharedAirPlayState,
    auth: &mut ConnectionAuthState,
    req: &ControlRequest,
    proto: &str,
    cseq: &str,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    let now = Instant::now();
    if auth.failed_pin_attempts >= MAX_FAILED_PIN_ATTEMPTS
        || state.is_pin_rate_limited(auth.peer_ip, now)
    {
        write_control_response(
            stream,
            proto,
            429,
            "Too Many Requests",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
        return Ok(true);
    }
    let pin_candidate = extract_pin_candidate(req);
    if pin_candidate.is_some_and(|p| state.verify_pin(&p)) {
        auth.pin_verified = true;
        auth.failed_pin_attempts = 0;
        state.clear_pin_failures(auth.peer_ip);
        write_control_response(
            stream,
            proto,
            200,
            "OK",
            &[
                ("CSeq", cseq.to_string()),
                ("Content-Type", "application/json".into()),
            ],
            br#"{"paired":true}"#,
        )
        .await?;
    } else {
        auth.failed_pin_attempts = auth.failed_pin_attempts.saturating_add(1);
        state.record_pin_failure(auth.peer_ip, now);
        write_control_response(
            stream,
            proto,
            401,
            "Unauthorized",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
    }
    Ok(false)
}

struct ReplyCtx<'a> {
    path: &'a str,
    proto: &'a str,
    cseq: &'a str,
    default_audio: bool,
}

async fn handle_setup(
    state: &SharedAirPlayState,
    auth: &ConnectionAuthState,
    req: &ControlRequest,
    ctx: ReplyCtx<'_>,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    let ReplyCtx {
        path,
        proto,
        cseq,
        default_audio,
    } = ctx;
    if !auth.pin_verified {
        write_control_response(
            stream,
            proto,
            401,
            "Unauthorized",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
        return Ok(false);
    }
    let transport_hdr = req.headers.get("transport").map_or("", String::as_str);
    let is_audio_stream = default_audio
        || path.contains("audio")
        || transport_hdr.contains("mode=record")
            && !path.contains("video")
            && !transport_hdr.contains("mode=screen");
    let server_port = if is_audio_stream {
        state.audio_rtp_addr.port()
    } else {
        state.video_rtp_addr.port()
    };
    let session_id = Uuid::new_v4().simple().to_string();
    let client_name = req
        .headers
        .get("x-apple-device-name")
        .or_else(|| req.headers.get("user-agent"))
        .cloned()
        .unwrap_or_else(|| "AirPlay Client".to_string());
    if let Ok(mut guard) = state.sessions.lock() {
        guard.insert(
            session_id.clone(),
            ActiveSession {
                client_name: client_name.clone(),
                recording: false,
            },
        );
    }
    if let Ok(mut name_guard) = state.client_name.write() {
        *name_guard = Some(client_name);
    }
    state.sessions_accepted.fetch_add(1, Ordering::Relaxed);
    let resp_transport = format!(
        "RTP/AVP/UDP;unicast;mode=record;server_port={server_port};control_port={server_port};timing_port={server_port}"
    );
    write_control_response(
        stream,
        proto,
        200,
        "OK",
        &[
            ("CSeq", cseq.to_string()),
            ("Session", session_id),
            ("Transport", resp_transport),
            (
                "X-Konnext-Video-Port",
                state.video_rtp_addr.port().to_string(),
            ),
            (
                "X-Konnext-Audio-Port",
                state.audio_rtp_addr.port().to_string(),
            ),
        ],
        b"",
    )
    .await?;
    Ok(false)
}

async fn handle_record(
    state: &SharedAirPlayState,
    auth: &ConnectionAuthState,
    req: &ControlRequest,
    proto: &str,
    cseq: &str,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    if !auth.pin_verified {
        write_control_response(
            stream,
            proto,
            401,
            "Unauthorized",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
        return Ok(false);
    }
    let session_id = req.headers.get("session").map_or("", String::as_str);
    let updated = state.sessions.lock().is_ok_and(|mut guard| {
        if let Some(sess) = guard.get_mut(session_id) {
            sess.recording = true;
            if let Ok(mut name_guard) = state.client_name.write() {
                *name_guard = Some(sess.client_name.clone());
            }
            true
        } else {
            false
        }
    });
    if !updated {
        write_control_response(
            stream,
            proto,
            454,
            "Session Not Found",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
        return Ok(false);
    }
    state.mirroring_active.store(true, Ordering::Relaxed);
    write_control_response(
        stream,
        proto,
        200,
        "OK",
        &[("CSeq", cseq.to_string()), ("Audio-Latency", "0".into())],
        b"",
    )
    .await?;
    Ok(false)
}

async fn handle_teardown(
    state: &SharedAirPlayState,
    auth: &ConnectionAuthState,
    req: &ControlRequest,
    proto: &str,
    cseq: &str,
    stream: &mut TcpStream,
) -> Result<bool, NetError> {
    if !auth.pin_verified {
        write_control_response(
            stream,
            proto,
            401,
            "Unauthorized",
            &[("CSeq", cseq.to_string())],
            b"",
        )
        .await?;
        return Ok(false);
    }
    let session_id = req.headers.get("session").map_or("", String::as_str);
    let any_recording = if let Ok(mut guard) = state.sessions.lock() {
        guard.remove(session_id);
        guard.values().any(|s| s.recording)
    } else {
        false
    };
    state
        .mirroring_active
        .store(any_recording, Ordering::Relaxed);
    if !any_recording && let Ok(mut name_guard) = state.client_name.write() {
        *name_guard = None;
    }
    write_control_response(
        stream,
        proto,
        200,
        "OK",
        &[("CSeq", cseq.to_string()), ("Connection", "close".into())],
        b"",
    )
    .await?;
    Ok(true)
}

fn extract_pin_candidate(req: &ControlRequest) -> Option<String> {
    if let Some(hdr) = req.headers.get("x-apple-pin") {
        return Some(hdr.trim().to_string());
    }
    let body_str = std::str::from_utf8(&req.body).ok()?.trim();
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(body_str)
        && let Some(pin) = json.get("pin").and_then(serde_json::Value::as_str)
    {
        return Some(pin.to_string());
    }
    if body_str.len() == 4 && body_str.bytes().all(|b| b.is_ascii_digit()) {
        return Some(body_str.to_string());
    }
    None
}
