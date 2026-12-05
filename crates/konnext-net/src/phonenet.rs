//! `PhoneNet` SOCKS5 / HTTP `CONNECT` proxy, SSRF-guarded exit forwarder, and TUN packet bridge.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use konnext_proto::Capability;
use konnext_proto::CapabilitySet;
use konnext_proto::message::Envelope;
use konnext_proto::mobile::{
    MAX_PHONENET_DATA_BYTES, MAX_PHONENET_HOST_BYTES, MAX_PHONENET_TUNNELS, PhoneNetClose,
    PhoneNetData, PhoneNetOpen, PhoneNetProtocol, PhoneNetStatus,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use crate::error::NetError;

const MAX_HTTP_CONNECT_HEADER_BYTES: usize = 8 * 1024;
const STREAM_CHANNEL_CAPACITY: usize = 64;
const UDP_RECV_BUFFER_BYTES: usize = 64 * 1024;

/// Validated `PhoneNet` frame subset of [`Envelope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneNetFrame {
    Open(PhoneNetOpen),
    Data(PhoneNetData),
    Close(PhoneNetClose),
    Status(PhoneNetStatus),
}

impl PhoneNetFrame {
    /// Convert an [`Envelope`] into a validated [`PhoneNetFrame`].
    pub fn from_envelope(env: Envelope) -> Result<Self, NetError> {
        env.validate()?;
        match env {
            Envelope::PhoneNetOpen(m) => Ok(Self::Open(m)),
            Envelope::PhoneNetData(m) => Ok(Self::Data(m)),
            Envelope::PhoneNetClose(m) => Ok(Self::Close(m)),
            Envelope::PhoneNetStatus(m) => Ok(Self::Status(m)),
            _ => Err(NetError::PhoneNet("non-PhoneNet envelope variant".into())),
        }
    }

    /// Convert back into an [`Envelope`].
    #[must_use]
    pub fn into_envelope(self) -> Envelope {
        match self {
            Self::Open(m) => Envelope::PhoneNetOpen(m),
            Self::Data(m) => Envelope::PhoneNetData(m),
            Self::Close(m) => Envelope::PhoneNetClose(m),
            Self::Status(m) => Envelope::PhoneNetStatus(m),
        }
    }

    /// Validate bounds and host invariants.
    pub fn validate(&self) -> Result<(), NetError> {
        match self {
            Self::Open(m) => Ok(m.validate()?),
            Self::Data(m) => Ok(m.validate()?),
            Self::Close(m) => Ok(m.validate()?),
            Self::Status(m) => Ok(m.validate()?),
        }
    }
}

/// SSRF defense policy applied by [`PhoneNetExitForwarder`] and [`PhoneNetPacketBridge`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PhoneNetSsrfPolicy {
    /// Permit `127.0.0.0/8` / `::1` / `localhost` (ONLY for real loopback integration tests).
    pub allow_loopback: bool,
    /// Permit RFC1918 / IPv6 ULA private LAN ranges.
    pub allow_private_lan: bool,
    /// Optional port allowlist when `allow_loopback` is enabled (empty permits any non-zero port).
    pub allowed_loopback_ports: Vec<u16>,
}

impl PhoneNetSsrfPolicy {
    /// Default strict exit policy rejecting loopback, link-local metadata, private LAN, and unspecified targets.
    #[must_use]
    pub fn strict() -> Self {
        Self::default()
    }

    /// Loopback-only test allowlist (still rejects link-local `169.254.0.0/16`, `fe80::/10`, private LAN, and `0.0.0.0`).
    #[must_use]
    pub fn loopback_for_tests(allowed_ports: &[u16]) -> Self {
        Self {
            allow_loopback: true,
            allow_private_lan: false,
            allowed_loopback_ports: allowed_ports.to_vec(),
        }
    }

    fn loopback_port_allowed(&self, port: u16) -> bool {
        self.allow_loopback
            && (self.allowed_loopback_ports.is_empty()
                || self.allowed_loopback_ports.contains(&port))
    }

    /// Validate a destination IP address and port against SSRF rules.
    pub fn check_ip(&self, ip: IpAddr, port: u16) -> Result<(), NetError> {
        if port == 0 {
            return Err(NetError::PhoneNet("destination port 0 blocked".into()));
        }

        match ip {
            IpAddr::V4(v4) => {
                if v4.is_unspecified()
                    || v4.octets()[0] == 0
                    || v4.is_multicast()
                    || v4.is_broadcast()
                    || v4.is_link_local()
                {
                    return Err(NetError::AddressBlocked(ip));
                }
                if v4.is_loopback() {
                    if self.loopback_port_allowed(port) {
                        return Ok(());
                    }
                    return Err(NetError::AddressBlocked(ip));
                }
                if v4.is_private() && !self.allow_private_lan {
                    return Err(NetError::AddressBlocked(ip));
                }
                Ok(())
            }
            IpAddr::V6(v6) => {
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    return self.check_ip(IpAddr::V4(mapped), port);
                }
                let octets = v6.octets();
                if octets[..12] == [0; 12] && !v6.is_loopback() && !v6.is_unspecified() {
                    let compat = Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]);
                    return self.check_ip(IpAddr::V4(compat), port);
                }
                let seg0 = v6.segments()[0];
                let is_ula = (seg0 & 0xfe00) == 0xfc00;
                let is_link_local = (seg0 & 0xffc0) == 0xfe80;
                let is_site_local = (seg0 & 0xffc0) == 0xfec0;
                if v6.is_unspecified() || v6.is_multicast() || is_link_local || is_site_local {
                    return Err(NetError::AddressBlocked(ip));
                }
                if v6.is_loopback() {
                    if self.loopback_port_allowed(port) {
                        return Ok(());
                    }
                    return Err(NetError::AddressBlocked(ip));
                }
                if is_ula && !self.allow_private_lan {
                    return Err(NetError::AddressBlocked(ip));
                }
                Ok(())
            }
        }
    }

    /// Validate a target host literal (IP or hostname) and port prior to DNS resolution.
    pub fn check_host_literal(&self, host: &str, port: u16) -> Result<(), NetError> {
        let trimmed = host.trim();
        if port == 0
            || trimmed.is_empty()
            || trimmed.len() > MAX_PHONENET_HOST_BYTES
            || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(NetError::PhoneNet(
                "invalid destination host or port".into(),
            ));
        }

        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(trimmed);
        if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            return self.check_ip(ip, port);
        }

        let lower = unbracketed.trim_end_matches('.').to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "localhost" | "localhost.localdomain" | "ip6-localhost" | "ip6-loopback"
        ) || lower.ends_with(".localhost")
            || lower.ends_with(".localhost.localdomain")
        {
            if self.loopback_port_allowed(port) {
                return Ok(());
            }
            return Err(NetError::PhoneNet(format!(
                "blocked by SSRF guard: localhost target {host}:{port}"
            )));
        }

        if unbracketed.starts_with('.')
            || unbracketed.ends_with('.')
            || unbracketed.contains("..")
            || !unbracketed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return Err(NetError::PhoneNet(format!(
                "invalid target hostname {host}"
            )));
        }

        Ok(())
    }

    /// Resolve a target host and verify every resolved IP address against the SSRF guard.
    pub async fn resolve_and_check(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Vec<SocketAddr>, NetError> {
        self.check_host_literal(host, port)?;
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }

        let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
        if resolved.is_empty() {
            return Err(NetError::PhoneNet(format!(
                "DNS returned no addresses for {host}:{port}"
            )));
        }
        for addr in &resolved {
            self.check_ip(addr.ip(), addr.port())?;
        }
        Ok(resolved)
    }
}

enum ProxyStreamSink {
    Tcp(mpsc::Sender<Vec<u8>>),
    Udp(ProxyUdpSink),
}

struct ProxyUdpSink {
    udp_sock: Arc<UdpSocket>,
    client_addr: Arc<StdMutex<Option<SocketAddr>>>,
    target_host: String,
    target_port: u16,
}

type ProxyMuxMap = Arc<Mutex<HashMap<Uuid, ProxyStreamSink>>>;

/// Local loopback SOCKS5 (`CONNECT` + `UDP ASSOCIATE`) + HTTP `CONNECT` proxy translating into `PhoneNet*` frames.
pub struct PhoneNetLocalProxy {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    accept_task: JoinHandle<()>,
    demux_task: JoinHandle<()>,
    status: Arc<RwLock<PhoneNetStatus>>,
}

impl PhoneNetLocalProxy {
    /// Bind strictly on loopback (`127.0.0.1` or `::1`) and start forwarding local TCP/UDP traffic.
    pub async fn spawn(
        bind_addr: SocketAddr,
        outbound_tx: mpsc::Sender<Envelope>,
        mut inbound_rx: mpsc::Receiver<Envelope>,
    ) -> Result<Self, NetError> {
        if !bind_addr.ip().is_loopback() {
            return Err(NetError::AddressBlocked(bind_addr.ip()));
        }

        let listener = TcpListener::bind(bind_addr).await?;
        let local_addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let mux: ProxyMuxMap = Arc::new(Mutex::new(HashMap::new()));
        let status = Arc::new(RwLock::new(PhoneNetStatus {
            active: true,
            cellular_connected: false,
            active_tunnels: 0,
            bytes_tx: 0,
            bytes_rx: 0,
        }));

        let mux_demux = Arc::clone(&mux);
        let status_demux = Arc::clone(&status);
        let mut demux_shutdown = shutdown_rx.clone();
        let demux_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = demux_shutdown.changed() => {
                        if *demux_shutdown.borrow() {
                            break;
                        }
                    }
                    maybe_env = inbound_rx.recv() => {
                        let Some(env) = maybe_env else {
                            break;
                        };
                        handle_proxy_inbound(&mux_demux, &status_demux, env).await;
                    }
                }
            }
        });

        let mux_accept = Arc::clone(&mux);
        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _peer)) = accepted else {
                            break;
                        };
                        let mux = Arc::clone(&mux_accept);
                        let tx = outbound_tx.clone();
                        tokio::spawn(async move {
                            let _ = handle_client_connection(stream, local_addr, mux, tx).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shutdown_tx,
            accept_task,
            demux_task,
            status,
        })
    }

    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[must_use]
    pub fn latest_status(&self) -> PhoneNetStatus {
        self.status.read().map_or(
            PhoneNetStatus {
                active: false,
                cellular_connected: false,
                active_tunnels: 0,
                bytes_tx: 0,
                bytes_rx: 0,
            },
            |g| *g,
        )
    }

    /// Gracefully stop the loopback listener and demux task.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.accept_task.abort();
        self.demux_task.abort();
        let _ = self.accept_task.await;
        let _ = self.demux_task.await;
    }
}

async fn handle_proxy_inbound(
    mux: &ProxyMuxMap,
    status: &Arc<RwLock<PhoneNetStatus>>,
    env: Envelope,
) {
    if env.validate().is_err() {
        return;
    }
    match env {
        Envelope::PhoneNetData(data) => {
            enum ResolvedSink {
                Tcp(mpsc::Sender<Vec<u8>>),
                Udp(
                    Arc<UdpSocket>,
                    Arc<StdMutex<Option<SocketAddr>>>,
                    String,
                    u16,
                ),
            }

            let sink = {
                let guard = mux.lock().await;
                match guard.get(&data.stream_id) {
                    Some(ProxyStreamSink::Tcp(tx)) => Some(ResolvedSink::Tcp(tx.clone())),
                    Some(ProxyStreamSink::Udp(udp)) => Some(ResolvedSink::Udp(
                        Arc::clone(&udp.udp_sock),
                        Arc::clone(&udp.client_addr),
                        udp.target_host.clone(),
                        udp.target_port,
                    )),
                    None => None,
                }
            };

            match sink {
                Some(ResolvedSink::Tcp(tx)) => {
                    if tx.send(data.data).await.is_err() {
                        mux.lock().await.remove(&data.stream_id);
                    }
                }
                Some(ResolvedSink::Udp(udp_sock, client_addr_lock, host, port)) => {
                    let target_client = client_addr_lock.lock().ok().and_then(|g| *g);
                    if let Some(client_addr) = target_client
                        && let Ok(dgram) = build_socks5_udp_packet(&host, port, &data.data)
                    {
                        let _ = udp_sock.send_to(&dgram, client_addr).await;
                    }
                }
                None => {}
            }
        }
        Envelope::PhoneNetClose(close) => {
            mux.lock().await.remove(&close.stream_id);
        }
        Envelope::PhoneNetStatus(st) => {
            if let Ok(mut guard) = status.write() {
                *guard = st;
            }
        }
        _ => {}
    }
}

async fn handle_client_connection(
    mut stream: TcpStream,
    proxy_local_addr: SocketAddr,
    mux: ProxyMuxMap,
    outbound_tx: mpsc::Sender<Envelope>,
) -> Result<(), NetError> {
    let mut first = [0u8; 1];
    stream.read_exact(&mut first).await?;
    if first[0] == 0x05 {
        handle_socks5_connection(stream, proxy_local_addr, mux, outbound_tx).await
    } else {
        handle_http_connect_connection(stream, first[0], mux, outbound_tx).await
    }
}

async fn handle_socks5_connection(
    mut stream: TcpStream,
    proxy_local_addr: SocketAddr,
    mux: ProxyMuxMap,
    outbound_tx: mpsc::Sender<Envelope>,
) -> Result<(), NetError> {
    let mut nmethods_buf = [0u8; 1];
    stream.read_exact(&mut nmethods_buf).await?;
    let nmethods = usize::from(nmethods_buf[0]);
    if nmethods == 0 {
        stream.write_all(&[0x05, 0xFF]).await?;
        return Err(NetError::PhoneNet("SOCKS5 empty auth methods".into()));
    }
    let mut methods = vec![0u8; nmethods];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        stream.write_all(&[0x05, 0xFF]).await?;
        return Err(NetError::PhoneNet(
            "SOCKS5 client lacks NO AUTHENTICATION method".into(),
        ));
    }
    stream.write_all(&[0x05, 0x00]).await?;

    let mut req_hdr = [0u8; 4];
    stream.read_exact(&mut req_hdr).await?;
    if req_hdr[0] != 0x05 {
        return Err(NetError::PhoneNet("invalid SOCKS5 request version".into()));
    }
    let cmd = req_hdr[1];
    let atyp = req_hdr[3];
    let (target_host, target_port) = read_socks5_addr(&mut stream, atyp).await?;

    match cmd {
        0x01 => {
            // CONNECT
            let open = PhoneNetOpen {
                stream_id: Uuid::new_v4(),
                protocol: PhoneNetProtocol::Tcp,
                target_host,
                target_port,
            };
            if let Err(err) = open.validate() {
                write_socks5_reply(&mut stream, 0x02, proxy_local_addr).await?;
                return Err(err.into());
            }
            let Some(rx) = try_register_tcp_stream(&mux, open.stream_id).await else {
                write_socks5_reply(&mut stream, 0x01, proxy_local_addr).await?;
                return Err(NetError::PhoneNet(
                    "PhoneNet tunnel limit reached (1024)".into(),
                ));
            };
            if outbound_tx
                .send(Envelope::PhoneNetOpen(open.clone()))
                .await
                .is_err()
            {
                mux.lock().await.remove(&open.stream_id);
                write_socks5_reply(&mut stream, 0x01, proxy_local_addr).await?;
                return Err(NetError::PhoneNet(
                    "PhoneNet outbound channel closed".into(),
                ));
            }
            write_socks5_reply(&mut stream, 0x00, proxy_local_addr).await?;
            pump_tcp_stream(stream, open.stream_id, rx, mux, outbound_tx, Vec::new()).await
        }
        0x03 => {
            // UDP ASSOCIATE
            handle_socks5_udp_associate(stream, proxy_local_addr, mux, outbound_tx).await
        }
        _ => {
            write_socks5_reply(&mut stream, 0x07, proxy_local_addr).await?;
            Err(NetError::PhoneNet(format!(
                "unsupported SOCKS5 command {cmd:#04x}"
            )))
        }
    }
}

async fn handle_socks5_udp_associate(
    mut ctrl_stream: TcpStream,
    proxy_local_addr: SocketAddr,
    mux: ProxyMuxMap,
    outbound_tx: mpsc::Sender<Envelope>,
) -> Result<(), NetError> {
    let bind_ip = match proxy_local_addr {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
    };
    let udp_sock = Arc::new(UdpSocket::bind(SocketAddr::new(bind_ip, 0)).await?);
    let relay_addr = udp_sock.local_addr()?;
    write_socks5_reply(&mut ctrl_stream, 0x00, relay_addr).await?;

    let client_addr: Arc<StdMutex<Option<SocketAddr>>> = Arc::new(StdMutex::new(None));
    let mut target_map: HashMap<(String, u16), (Uuid, u64)> = HashMap::new();
    let mut recv_buf = vec![0u8; UDP_RECV_BUFFER_BYTES];
    let mut ctrl_buf = [0u8; 64];

    loop {
        tokio::select! {
            ctrl_read = ctrl_stream.read(&mut ctrl_buf) => {
                match ctrl_read {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            udp_read = udp_sock.recv_from(&mut recv_buf) => {
                let Ok((n, src_addr)) = udp_read else {
                    break;
                };
                if let Ok(mut guard) = client_addr.lock() {
                    *guard = Some(src_addr);
                }
                let Ok((target_host, target_port, payload)) = parse_socks5_udp_packet(&recv_buf[..n]) else {
                    continue;
                };
                let key = (target_host.clone(), target_port);
                let entry = if let Some(existing) = target_map.get_mut(&key) {
                    existing
                } else {
                    let stream_id = Uuid::new_v4();
                    let open = PhoneNetOpen {
                        stream_id,
                        protocol: PhoneNetProtocol::Udp,
                        target_host: target_host.clone(),
                        target_port,
                    };
                    if open.validate().is_err() {
                        continue;
                    }
                    let registered = try_register_udp_stream(
                        &mux,
                        stream_id,
                        ProxyUdpSink {
                            udp_sock: Arc::clone(&udp_sock),
                            client_addr: Arc::clone(&client_addr),
                            target_host,
                            target_port,
                        },
                    )
                    .await;
                    if !registered {
                        continue;
                    }
                    if outbound_tx.send(Envelope::PhoneNetOpen(open)).await.is_err() {
                        mux.lock().await.remove(&stream_id);
                        break;
                    }
                    target_map.insert(key.clone(), (stream_id, 0));
                    target_map.get_mut(&key).expect("just inserted")
                };

                let stream_id = entry.0;
                for chunk in payload.chunks(MAX_PHONENET_DATA_BYTES) {
                    entry.1 = entry.1.wrapping_add(1);
                    let frame = Envelope::PhoneNetData(PhoneNetData {
                        stream_id,
                        seq: entry.1,
                        data: chunk.to_vec(),
                    });
                    if outbound_tx.send(frame).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    for (_, (stream_id, _)) in target_map {
        mux.lock().await.remove(&stream_id);
        let _ = outbound_tx
            .send(Envelope::PhoneNetClose(PhoneNetClose {
                stream_id,
                reason: Some("UDP association closed".into()),
            }))
            .await;
    }
    Ok(())
}

async fn handle_http_connect_connection(
    mut stream: TcpStream,
    first_byte: u8,
    mux: ProxyMuxMap,
    outbound_tx: mpsc::Sender<Envelope>,
) -> Result<(), NetError> {
    let mut buf = vec![first_byte];
    let mut tmp = [0u8; 1024];
    let header_end;
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() >= MAX_HTTP_CONNECT_HEADER_BYTES {
            let _ = stream
                .write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\n\r\n")
                .await;
            return Err(NetError::PhoneNet("HTTP CONNECT header too large".into()));
        }
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(NetError::PhoneNet(
                "unexpected EOF reading HTTP CONNECT header".into(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let head = std::str::from_utf8(&buf[..header_end])
        .map_err(|_| NetError::PhoneNet("non-UTF8 HTTP CONNECT header".into()))?;
    let first_line = head
        .lines()
        .next()
        .ok_or_else(|| NetError::PhoneNet("missing HTTP request line".into()))?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let authority = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");

    if !method.eq_ignore_ascii_case("CONNECT") || !(version == "HTTP/1.1" || version == "HTTP/1.0")
    {
        let _ = stream
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n")
            .await;
        return Err(NetError::PhoneNet("only HTTP CONNECT is supported".into()));
    }

    let (target_host, target_port) = parse_authority(authority)?;
    let open = PhoneNetOpen {
        stream_id: Uuid::new_v4(),
        protocol: PhoneNetProtocol::Tcp,
        target_host,
        target_port,
    };
    if let Err(err) = open.validate() {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        return Err(err.into());
    }

    let Some(rx) = try_register_tcp_stream(&mux, open.stream_id).await else {
        let _ = stream
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\n\r\n")
            .await;
        return Err(NetError::PhoneNet(
            "PhoneNet tunnel limit reached (1024)".into(),
        ));
    };

    if outbound_tx
        .send(Envelope::PhoneNetOpen(open.clone()))
        .await
        .is_err()
    {
        mux.lock().await.remove(&open.stream_id);
        let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
        return Err(NetError::PhoneNet(
            "PhoneNet outbound channel closed".into(),
        ));
    }

    stream
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;

    let leftover = buf[header_end..].to_vec();
    pump_tcp_stream(stream, open.stream_id, rx, mux, outbound_tx, leftover).await
}

async fn try_register_tcp_stream(
    mux: &ProxyMuxMap,
    stream_id: Uuid,
) -> Option<mpsc::Receiver<Vec<u8>>> {
    let mut guard = mux.lock().await;
    if guard.len() >= usize::from(MAX_PHONENET_TUNNELS) {
        return None;
    }
    let (tx, rx) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
    guard.insert(stream_id, ProxyStreamSink::Tcp(tx));
    Some(rx)
}

async fn try_register_udp_stream(mux: &ProxyMuxMap, stream_id: Uuid, sink: ProxyUdpSink) -> bool {
    let mut guard = mux.lock().await;
    if guard.len() >= usize::from(MAX_PHONENET_TUNNELS) {
        return false;
    }
    guard.insert(stream_id, ProxyStreamSink::Udp(sink));
    true
}

async fn pump_tcp_stream(
    stream: TcpStream,
    stream_id: Uuid,
    mut inbound_rx: mpsc::Receiver<Vec<u8>>,
    mux: ProxyMuxMap,
    outbound_tx: mpsc::Sender<Envelope>,
    initial_outbound: Vec<u8>,
) -> Result<(), NetError> {
    let (mut rd, mut wr) = stream.into_split();

    let writer = tokio::spawn(async move {
        while let Some(chunk) = inbound_rx.recv().await {
            if wr.write_all(&chunk).await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });

    let mut seq = 0u64;
    if !initial_outbound.is_empty() {
        for chunk in initial_outbound.chunks(MAX_PHONENET_DATA_BYTES) {
            seq = seq.wrapping_add(1);
            if outbound_tx
                .send(Envelope::PhoneNetData(PhoneNetData {
                    stream_id,
                    seq,
                    data: chunk.to_vec(),
                }))
                .await
                .is_err()
            {
                break;
            }
        }
    }

    let mut buf = vec![0u8; MAX_PHONENET_DATA_BYTES];
    loop {
        match rd.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                seq = seq.wrapping_add(1);
                if outbound_tx
                    .send(Envelope::PhoneNetData(PhoneNetData {
                        stream_id,
                        seq,
                        data: buf[..n].to_vec(),
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }

    mux.lock().await.remove(&stream_id);
    let _ = outbound_tx
        .send(Envelope::PhoneNetClose(PhoneNetClose {
            stream_id,
            reason: None,
        }))
        .await;
    let _ = writer.await;
    Ok(())
}

fn parse_authority(authority: &str) -> Result<(String, u16), NetError> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port_part) = rest
            .split_once("]:")
            .ok_or_else(|| NetError::PhoneNet("invalid IPv6 CONNECT authority".into()))?;
        let port = port_part
            .parse::<u16>()
            .map_err(|_| NetError::PhoneNet("invalid CONNECT port".into()))?;
        Ok((host.to_string(), port))
    } else {
        let (host, port_part) = authority
            .rsplit_once(':')
            .ok_or_else(|| NetError::PhoneNet("missing port in CONNECT authority".into()))?;
        let port = port_part
            .parse::<u16>()
            .map_err(|_| NetError::PhoneNet("invalid CONNECT port".into()))?;
        Ok((host.to_string(), port))
    }
}

async fn read_socks5_addr(stream: &mut TcpStream, atyp: u8) -> Result<(String, u16), NetError> {
    let host = match atyp {
        0x01 => {
            let mut ip = [0u8; 4];
            stream.read_exact(&mut ip).await?;
            Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let dlen = usize::from(len[0]);
            if dlen == 0 || dlen > MAX_PHONENET_HOST_BYTES {
                return Err(NetError::PhoneNet("invalid SOCKS5 domain length".into()));
            }
            let mut domain = vec![0u8; dlen];
            stream.read_exact(&mut domain).await?;
            String::from_utf8(domain)
                .map_err(|_| NetError::PhoneNet("non-UTF8 SOCKS5 domain".into()))?
        }
        0x04 => {
            let mut ip = [0u8; 16];
            stream.read_exact(&mut ip).await?;
            Ipv6Addr::from(ip).to_string()
        }
        _ => {
            return Err(NetError::PhoneNet(format!(
                "unsupported SOCKS5 ATYP {atyp:#04x}"
            )));
        }
    };
    let mut port_buf = [0u8; 2];
    stream.read_exact(&mut port_buf).await?;
    Ok((host, u16::from_be_bytes(port_buf)))
}

async fn write_socks5_reply(
    stream: &mut TcpStream,
    rep: u8,
    bind_addr: SocketAddr,
) -> Result<(), NetError> {
    let mut out = Vec::with_capacity(22);
    out.extend_from_slice(&[0x05, rep, 0x00]);
    match bind_addr {
        SocketAddr::V4(v4) => {
            out.push(0x01);
            out.extend_from_slice(&v4.ip().octets());
            out.extend_from_slice(&v4.port().to_be_bytes());
        }
        SocketAddr::V6(v6) => {
            out.push(0x04);
            out.extend_from_slice(&v6.ip().octets());
            out.extend_from_slice(&v6.port().to_be_bytes());
        }
    }
    stream.write_all(&out).await?;
    Ok(())
}

fn parse_socks5_udp_packet(pkt: &[u8]) -> Result<(String, u16, &[u8]), NetError> {
    if pkt.len() < 8 || pkt[0] != 0x00 || pkt[1] != 0x00 || pkt[2] != 0x00 {
        return Err(NetError::PhoneNet(
            "invalid or fragmented SOCKS5 UDP header".into(),
        ));
    }
    let atyp = pkt[3];
    let (host, offset) = match atyp {
        0x01 => {
            if pkt.len() < 10 {
                return Err(NetError::PhoneNet(
                    "truncated SOCKS5 IPv4 UDP packet".into(),
                ));
            }
            let ip = Ipv4Addr::new(pkt[4], pkt[5], pkt[6], pkt[7]);
            (ip.to_string(), 8usize)
        }
        0x03 => {
            let dlen =
                usize::from(*pkt.get(4).ok_or_else(|| {
                    NetError::PhoneNet("truncated SOCKS5 domain UDP header".into())
                })?);
            if dlen == 0 || dlen > MAX_PHONENET_HOST_BYTES || pkt.len() < 5 + dlen + 2 {
                return Err(NetError::PhoneNet(
                    "invalid SOCKS5 domain UDP length".into(),
                ));
            }
            let domain = std::str::from_utf8(&pkt[5..5 + dlen])
                .map_err(|_| NetError::PhoneNet("non-UTF8 SOCKS5 UDP domain".into()))?;
            (domain.to_string(), 5 + dlen)
        }
        0x04 => {
            if pkt.len() < 22 {
                return Err(NetError::PhoneNet(
                    "truncated SOCKS5 IPv6 UDP packet".into(),
                ));
            }
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&pkt[4..20]);
            (Ipv6Addr::from(octets).to_string(), 20usize)
        }
        _ => return Err(NetError::PhoneNet("unsupported SOCKS5 UDP ATYP".into())),
    };
    let port = u16::from_be_bytes([pkt[offset], pkt[offset + 1]]);
    Ok((host, port, &pkt[offset + 2..]))
}

fn build_socks5_udp_packet(host: &str, port: u16, payload: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::with_capacity(24 + payload.len());
    out.extend_from_slice(&[0x00, 0x00, 0x00]);
    if let Ok(ip) = host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                out.push(0x01);
                out.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                out.push(0x04);
                out.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let len = u8::try_from(host.len())
            .map_err(|_| NetError::PhoneNet("SOCKS5 UDP host exceeds 255 bytes".into()))?;
        out.push(0x03);
        out.push(len);
        out.extend_from_slice(host.as_bytes());
    }
    out.extend_from_slice(&port.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

struct ExitTunnelEntry {
    tx: mpsc::Sender<Vec<u8>>,
    abort: AbortHandle,
}

type ExitTunnelMap = Arc<Mutex<HashMap<Uuid, ExitTunnelEntry>>>;

/// Phone-side TCP/UDP exit forwarder gated by `Capability::PhoneNet` and [`PhoneNetSsrfPolicy`].
pub struct PhoneNetExitForwarder {
    caps: Arc<RwLock<CapabilitySet>>,
    tunnels: ExitTunnelMap,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    cellular_connected: Arc<AtomicBool>,
}

impl PhoneNetExitForwarder {
    /// Start the phone-side exit forwarder pumping `inbound_rx` <-> real TCP/UDP sockets -> `outbound_tx`.
    #[must_use]
    pub fn spawn(
        caps: Arc<RwLock<CapabilitySet>>,
        ssrf_policy: PhoneNetSsrfPolicy,
        cellular_connected: bool,
        mut inbound_rx: mpsc::Receiver<Envelope>,
        outbound_tx: mpsc::Sender<Envelope>,
    ) -> Self {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let tunnels: ExitTunnelMap = Arc::new(Mutex::new(HashMap::new()));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));
        let cellular = Arc::new(AtomicBool::new(cellular_connected));

        let caps_loop = Arc::clone(&caps);
        let tunnels_loop = Arc::clone(&tunnels);
        let tx_bytes_loop = Arc::clone(&bytes_tx);
        let rx_bytes_loop = Arc::clone(&bytes_rx);
        let cell_loop = Arc::clone(&cellular);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    maybe_env = inbound_rx.recv() => {
                        let Some(env) = maybe_env else {
                            break;
                        };
                        handle_exit_envelope(
                            &caps_loop,
                            &ssrf_policy,
                            &tunnels_loop,
                            &outbound_tx,
                            &tx_bytes_loop,
                            &rx_bytes_loop,
                            &cell_loop,
                            env,
                        )
                        .await;
                    }
                }
            }
            let mut guard = tunnels_loop.lock().await;
            for (_, entry) in guard.drain() {
                entry.abort.abort();
            }
        });

        Self {
            caps,
            tunnels,
            shutdown_tx,
            task,
            bytes_tx,
            bytes_rx,
            cellular_connected: cellular,
        }
    }

    /// Snapshot current `PhoneNetStatus` metrics.
    #[must_use]
    pub fn snapshot_status(&self) -> PhoneNetStatus {
        let active = self
            .caps
            .read()
            .is_ok_and(|c| c.contains(Capability::PhoneNet));
        let tunnel_count = self.tunnels.try_lock().map_or(0, |g| {
            u16::try_from(g.len()).unwrap_or(MAX_PHONENET_TUNNELS)
        });
        PhoneNetStatus {
            active,
            cellular_connected: self.cellular_connected.load(Ordering::Relaxed),
            active_tunnels: if active { tunnel_count } else { 0 },
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
        }
    }

    /// Immediately tear down all active exit tunnels if `Capability::PhoneNet` has been revoked.
    pub async fn enforce_capabilities(&self, outbound_tx: &mpsc::Sender<Envelope>) {
        let permitted = self
            .caps
            .read()
            .is_ok_and(|c| c.contains(Capability::PhoneNet));
        if permitted {
            return;
        }
        let mut guard = self.tunnels.lock().await;
        let ids: Vec<Uuid> = guard.keys().copied().collect();
        for id in ids {
            if let Some(entry) = guard.remove(&id) {
                entry.abort.abort();
                let _ = outbound_tx
                    .send(Envelope::PhoneNetClose(PhoneNetClose {
                        stream_id: id,
                        reason: Some("capability PhoneNet revoked".into()),
                    }))
                    .await;
            }
        }
        let _ = outbound_tx
            .send(Envelope::PhoneNetStatus(PhoneNetStatus {
                active: false,
                cellular_connected: self.cellular_connected.load(Ordering::Relaxed),
                active_tunnels: 0,
                bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            }))
            .await;
    }

    /// Shut down the exit forwarder and abort any active sockets.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
        let _ = self.task.await;
    }
}

#[expect(clippy::too_many_arguments)]
async fn handle_exit_envelope(
    caps: &Arc<RwLock<CapabilitySet>>,
    ssrf_policy: &PhoneNetSsrfPolicy,
    tunnels: &ExitTunnelMap,
    outbound_tx: &mpsc::Sender<Envelope>,
    bytes_tx: &Arc<AtomicU64>,
    bytes_rx: &Arc<AtomicU64>,
    cellular_connected: &Arc<AtomicBool>,
    env: Envelope,
) {
    if env.validate().is_err() {
        return;
    }
    let has_cap = caps
        .read()
        .is_ok_and(|c| c.require(Capability::PhoneNet).is_ok());

    match env {
        Envelope::PhoneNetOpen(open) => {
            open_exit_tunnel(
                caps,
                has_cap,
                ssrf_policy,
                tunnels,
                outbound_tx,
                bytes_tx,
                bytes_rx,
                cellular_connected,
                open,
            )
            .await;
        }
        Envelope::PhoneNetData(data) => {
            forward_exit_data(has_cap, tunnels, outbound_tx, bytes_tx, data).await;
        }
        Envelope::PhoneNetClose(close) => {
            if let Some(entry) = tunnels.lock().await.remove(&close.stream_id) {
                entry.abort.abort();
            }
        }
        _ => {}
    }
}

#[expect(clippy::too_many_arguments)]
async fn open_exit_tunnel(
    caps: &Arc<RwLock<CapabilitySet>>,
    has_cap: bool,
    ssrf_policy: &PhoneNetSsrfPolicy,
    tunnels: &ExitTunnelMap,
    outbound_tx: &mpsc::Sender<Envelope>,
    bytes_tx: &Arc<AtomicU64>,
    bytes_rx: &Arc<AtomicU64>,
    cellular_connected: &Arc<AtomicBool>,
    open: PhoneNetOpen,
) {
    if !has_cap {
        send_close_with_reason(outbound_tx, open.stream_id, "capability PhoneNet required").await;
        return;
    }
    if let Err(err) = ssrf_policy.check_host_literal(&open.target_host, open.target_port) {
        send_close_with_reason(
            outbound_tx,
            open.stream_id,
            &format!("blocked by SSRF guard: {err}"),
        )
        .await;
        return;
    }
    if tunnels.lock().await.len() >= usize::from(MAX_PHONENET_TUNNELS) {
        send_close_with_reason(outbound_tx, open.stream_id, "tunnel cap reached").await;
        return;
    }

    let (data_tx, data_rx) = mpsc::channel::<Vec<u8>>(STREAM_CHANNEL_CAPACITY);
    let caps_task = Arc::clone(caps);
    let tunnels_task = Arc::clone(tunnels);
    let tx_task = outbound_tx.clone();
    let tx_bytes_task = Arc::clone(bytes_tx);
    let rx_bytes_task = Arc::clone(bytes_rx);
    let rx_bytes_stat = Arc::clone(bytes_rx);
    let cell_task = Arc::clone(cellular_connected);
    let policy_task = ssrf_policy.clone();
    let stream_id = open.stream_id;

    let handle = tokio::spawn(async move {
        run_exit_tunnel(open, policy_task, data_rx, tx_task.clone(), rx_bytes_task).await;
        let remaining = {
            let mut guard = tunnels_task.lock().await;
            guard.remove(&stream_id);
            u16::try_from(guard.len()).unwrap_or(MAX_PHONENET_TUNNELS)
        };
        let active = caps_task
            .read()
            .is_ok_and(|c| c.contains(Capability::PhoneNet));
        let _ = tx_task
            .send(Envelope::PhoneNetStatus(PhoneNetStatus {
                active,
                cellular_connected: cell_task.load(Ordering::Relaxed),
                active_tunnels: if active { remaining } else { 0 },
                bytes_tx: tx_bytes_task.load(Ordering::Relaxed),
                bytes_rx: rx_bytes_stat.load(Ordering::Relaxed),
            }))
            .await;
    });

    let count = {
        let mut guard = tunnels.lock().await;
        guard.insert(
            stream_id,
            ExitTunnelEntry {
                tx: data_tx,
                abort: handle.abort_handle(),
            },
        );
        u16::try_from(guard.len()).unwrap_or(MAX_PHONENET_TUNNELS)
    };
    let _ = outbound_tx
        .send(Envelope::PhoneNetStatus(PhoneNetStatus {
            active: true,
            cellular_connected: cellular_connected.load(Ordering::Relaxed),
            active_tunnels: count,
            bytes_tx: bytes_tx.load(Ordering::Relaxed),
            bytes_rx: bytes_rx.load(Ordering::Relaxed),
        }))
        .await;
}

async fn forward_exit_data(
    has_cap: bool,
    tunnels: &ExitTunnelMap,
    outbound_tx: &mpsc::Sender<Envelope>,
    bytes_tx: &Arc<AtomicU64>,
    data: PhoneNetData,
) {
    if !has_cap {
        if let Some(entry) = tunnels.lock().await.remove(&data.stream_id) {
            entry.abort.abort();
        }
        send_close_with_reason(outbound_tx, data.stream_id, "capability PhoneNet revoked").await;
        return;
    }
    let tx_opt = tunnels
        .lock()
        .await
        .get(&data.stream_id)
        .map(|e| e.tx.clone());
    if let Some(tx) = tx_opt {
        let len = u64::try_from(data.data.len()).unwrap_or(0);
        if tx.send(data.data).await.is_ok() {
            bytes_tx.fetch_add(len, Ordering::Relaxed);
        } else {
            tunnels.lock().await.remove(&data.stream_id);
        }
    }
}

async fn run_exit_tunnel(
    open: PhoneNetOpen,
    ssrf_policy: PhoneNetSsrfPolicy,
    data_rx: mpsc::Receiver<Vec<u8>>,
    outbound_tx: mpsc::Sender<Envelope>,
    bytes_rx: Arc<AtomicU64>,
) {
    let addrs = match ssrf_policy
        .resolve_and_check(&open.target_host, open.target_port)
        .await
    {
        Ok(addrs) => addrs,
        Err(err) => {
            send_close_with_reason(
                &outbound_tx,
                open.stream_id,
                &format!("blocked by SSRF guard: {err}"),
            )
            .await;
            return;
        }
    };

    match open.protocol {
        PhoneNetProtocol::Tcp => {
            run_tcp_exit_tunnel(open.stream_id, &addrs, data_rx, outbound_tx, bytes_rx).await;
        }
        PhoneNetProtocol::Udp => {
            run_udp_exit_tunnel(open.stream_id, addrs[0], data_rx, outbound_tx, bytes_rx).await;
        }
    }
}

async fn run_tcp_exit_tunnel(
    stream_id: Uuid,
    addrs: &[SocketAddr],
    mut data_rx: mpsc::Receiver<Vec<u8>>,
    outbound_tx: mpsc::Sender<Envelope>,
    bytes_rx: Arc<AtomicU64>,
) {
    let stream = match TcpStream::connect(addrs).await {
        Ok(s) => s,
        Err(err) => {
            send_close_with_reason(&outbound_tx, stream_id, &err.to_string()).await;
            return;
        }
    };
    let (mut rd, mut wr) = stream.into_split();
    let writer = tokio::spawn(async move {
        while let Some(chunk) = data_rx.recv().await {
            if wr.write_all(&chunk).await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });

    let mut buf = vec![0u8; MAX_PHONENET_DATA_BYTES];
    let mut seq = 0u64;
    loop {
        match rd.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                seq = seq.wrapping_add(1);
                bytes_rx.fetch_add(u64::try_from(n).unwrap_or(0), Ordering::Relaxed);
                if outbound_tx
                    .send(Envelope::PhoneNetData(PhoneNetData {
                        stream_id,
                        seq,
                        data: buf[..n].to_vec(),
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }
    writer.abort();
    let _ = outbound_tx
        .send(Envelope::PhoneNetClose(PhoneNetClose {
            stream_id,
            reason: None,
        }))
        .await;
}

async fn run_udp_exit_tunnel(
    stream_id: Uuid,
    target: SocketAddr,
    mut data_rx: mpsc::Receiver<Vec<u8>>,
    outbound_tx: mpsc::Sender<Envelope>,
    bytes_rx: Arc<AtomicU64>,
) {
    let bind_ip = match target {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    let sock = match UdpSocket::bind(SocketAddr::new(bind_ip, 0)).await {
        Ok(s) => s,
        Err(err) => {
            send_close_with_reason(&outbound_tx, stream_id, &err.to_string()).await;
            return;
        }
    };
    if let Err(err) = sock.connect(target).await {
        send_close_with_reason(&outbound_tx, stream_id, &err.to_string()).await;
        return;
    }
    let mut buf = vec![0u8; UDP_RECV_BUFFER_BYTES];
    let mut seq = 0u64;
    loop {
        tokio::select! {
            maybe_out = data_rx.recv() => {
                let Some(payload) = maybe_out else {
                    break;
                };
                if sock.send(&payload).await.is_err() {
                    break;
                }
            }
            recv_res = sock.recv(&mut buf) => {
                let Ok(n) = recv_res else {
                    break;
                };
                bytes_rx.fetch_add(u64::try_from(n).unwrap_or(0), Ordering::Relaxed);
                for chunk in buf[..n].chunks(MAX_PHONENET_DATA_BYTES) {
                    seq = seq.wrapping_add(1);
                    if outbound_tx
                        .send(Envelope::PhoneNetData(PhoneNetData {
                            stream_id,
                            seq,
                            data: chunk.to_vec(),
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
    let _ = outbound_tx
        .send(Envelope::PhoneNetClose(PhoneNetClose {
            stream_id,
            reason: None,
        }))
        .await;
}

async fn send_close_with_reason(tx: &mpsc::Sender<Envelope>, stream_id: Uuid, reason: &str) {
    let _ = tx
        .send(Envelope::PhoneNetClose(PhoneNetClose {
            stream_id,
            reason: Some(reason.to_string()),
        }))
        .await;
}

/// Transport protocol inside an IPv4 packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpTransportProto {
    Tcp,
    Udp,
}

/// Parsed IPv4 TCP/UDP datagram from a mobile TUN interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedIpv4Packet {
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub proto: IpTransportProto,
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: Vec<u8>,
}

/// Parse and validate an IPv4 TCP or UDP packet.
pub fn parse_ipv4_packet(raw: &[u8]) -> Result<ParsedIpv4Packet, NetError> {
    if raw.len() < 20 || raw.len() > MAX_PHONENET_DATA_BYTES {
        return Err(NetError::PhoneNet(
            "IPv4 packet length out of bounds".into(),
        ));
    }
    let version = raw[0] >> 4;
    if version != 4 {
        return Err(NetError::PhoneNet(format!(
            "unsupported IP version {version} (expected IPv4)"
        )));
    }
    let ihl = usize::from(raw[0] & 0x0F) * 4;
    if ihl < 20 || raw.len() < ihl {
        return Err(NetError::PhoneNet("invalid IPv4 header length".into()));
    }
    let total_len = usize::from(u16::from_be_bytes([raw[2], raw[3]]));
    if total_len < ihl || total_len > raw.len() {
        return Err(NetError::PhoneNet("truncated IPv4 total_len".into()));
    }

    let proto = match raw[9] {
        6 => IpTransportProto::Tcp,
        17 => IpTransportProto::Udp,
        other => {
            return Err(NetError::PhoneNet(format!(
                "unsupported IPv4 protocol {other}"
            )));
        }
    };

    let src_ip = Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15]);
    let dst_ip = Ipv4Addr::new(raw[16], raw[17], raw[18], raw[19]);
    let l4 = &raw[ihl..total_len];

    let (src_port, dst_port, payload) = match proto {
        IpTransportProto::Udp => {
            if l4.len() < 8 {
                return Err(NetError::PhoneNet("truncated UDP header".into()));
            }
            let src_port = u16::from_be_bytes([l4[0], l4[1]]);
            let dst_port = u16::from_be_bytes([l4[2], l4[3]]);
            let udp_len = usize::from(u16::from_be_bytes([l4[4], l4[5]]));
            if udp_len < 8 || udp_len > l4.len() {
                return Err(NetError::PhoneNet("invalid UDP length".into()));
            }
            (src_port, dst_port, l4[8..udp_len].to_vec())
        }
        IpTransportProto::Tcp => {
            if l4.len() < 20 {
                return Err(NetError::PhoneNet("truncated TCP header".into()));
            }
            let src_port = u16::from_be_bytes([l4[0], l4[1]]);
            let dst_port = u16::from_be_bytes([l4[2], l4[3]]);
            let data_offset = usize::from(l4[12] >> 4) * 4;
            if data_offset < 20 || data_offset > l4.len() {
                return Err(NetError::PhoneNet("invalid TCP data offset".into()));
            }
            (src_port, dst_port, l4[data_offset..].to_vec())
        }
    };

    Ok(ParsedIpv4Packet {
        src_ip,
        dst_ip,
        proto,
        src_port,
        dst_port,
        payload,
    })
}

/// Construct a valid IPv4 + UDP packet with RFC 791 header checksum.
pub fn build_ipv4_udp_packet(
    src: SocketAddrV4,
    dst: SocketAddrV4,
    payload: &[u8],
) -> Result<Vec<u8>, NetError> {
    let total_len = 20usize + 8usize + payload.len();
    if total_len > MAX_PHONENET_DATA_BYTES {
        return Err(NetError::PhoneNet(
            "UDP packet exceeds MAX_PHONENET_DATA_BYTES".into(),
        ));
    }
    let total_u16 = u16::try_from(total_len)
        .map_err(|_| NetError::PhoneNet("IPv4 packet exceeds 64 KiB".into()))?;
    let udp_u16 = u16::try_from(8 + payload.len())
        .map_err(|_| NetError::PhoneNet("UDP payload exceeds 64 KiB".into()))?;

    let mut pkt = vec![0u8; total_len];
    pkt[0] = 0x45;
    pkt[2..4].copy_from_slice(&total_u16.to_be_bytes());
    pkt[8] = 64;
    pkt[9] = 17; // UDP
    pkt[12..16].copy_from_slice(&src.ip().octets());
    pkt[16..20].copy_from_slice(&dst.ip().octets());

    let csum = ipv4_header_checksum(&pkt[..20]);
    pkt[10..12].copy_from_slice(&csum.to_be_bytes());

    pkt[20..22].copy_from_slice(&src.port().to_be_bytes());
    pkt[22..24].copy_from_slice(&dst.port().to_be_bytes());
    pkt[24..26].copy_from_slice(&udp_u16.to_be_bytes());
    pkt[28..].copy_from_slice(payload);
    Ok(pkt)
}

fn ipv4_header_checksum(hdr: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in hdr.as_chunks::<2>().0 {
        sum += u32::from(u16::from_be_bytes(*chunk));
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !u16::try_from(sum).unwrap_or(0)
}

/// User-space IPv4/UDP/TCP packet queue interface for Android `VpnService` (`tun` fd) and iOS `NEPacketTunnelProvider`.
pub struct PhoneNetPacketBridge {
    ssrf_policy: PhoneNetSsrfPolicy,
    max_queue_len: usize,
    outbound: StdMutex<VecDeque<Vec<u8>>>,
    inbound: StdMutex<VecDeque<Vec<u8>>>,
    active: AtomicBool,
    cellular_connected: AtomicBool,
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
}

impl PhoneNetPacketBridge {
    /// Create a bounded TUN packet queue guarded by `ssrf_policy`.
    #[must_use]
    pub fn new(ssrf_policy: PhoneNetSsrfPolicy, max_queue_len: usize) -> Self {
        Self {
            ssrf_policy,
            max_queue_len: max_queue_len.max(1),
            outbound: StdMutex::new(VecDeque::new()),
            inbound: StdMutex::new(VecDeque::new()),
            active: AtomicBool::new(false),
            cellular_connected: AtomicBool::new(false),
            bytes_tx: AtomicU64::new(0),
            bytes_rx: AtomicU64::new(0),
        }
    }

    pub fn set_active(&self, active: bool, cellular_connected: bool) {
        self.active.store(active, Ordering::Relaxed);
        self.cellular_connected
            .store(cellular_connected, Ordering::Relaxed);
        if !active {
            if let Ok(mut g) = self.outbound.lock() {
                g.clear();
            }
            if let Ok(mut g) = self.inbound.lock() {
                g.clear();
            }
        }
    }

    /// Validate and enqueue an IPv4 packet read from the mobile TUN device.
    pub fn push_outbound_tun_packet(
        &self,
        raw_packet: &[u8],
    ) -> Result<ParsedIpv4Packet, NetError> {
        if !self.active.load(Ordering::Relaxed) {
            return Err(NetError::PhoneNet("PhoneNet packet bridge inactive".into()));
        }
        let parsed = parse_ipv4_packet(raw_packet)?;
        self.ssrf_policy
            .check_ip(IpAddr::V4(parsed.dst_ip), parsed.dst_port)?;

        let mut guard = self
            .outbound
            .lock()
            .map_err(|_| NetError::PhoneNet("outbound queue lock poisoned".into()))?;
        if guard.len() >= self.max_queue_len {
            return Err(NetError::PhoneNet("outbound TUN packet queue full".into()));
        }
        guard.push_back(raw_packet.to_vec());
        self.bytes_tx.fetch_add(
            u64::try_from(raw_packet.len()).unwrap_or(0),
            Ordering::Relaxed,
        );
        Ok(parsed)
    }

    /// Poll the next validated packet waiting to be transmitted from the TUN interface.
    #[must_use]
    pub fn poll_outbound_tun_packet(&self) -> Option<Vec<u8>> {
        self.outbound.lock().ok()?.pop_front()
    }

    /// Validate and enqueue a remote response packet destined for the local TUN device.
    pub fn push_inbound_tun_packet(&self, raw_packet: &[u8]) -> Result<(), NetError> {
        if !self.active.load(Ordering::Relaxed) {
            return Err(NetError::PhoneNet("PhoneNet packet bridge inactive".into()));
        }
        let _ = parse_ipv4_packet(raw_packet)?;
        let mut guard = self
            .inbound
            .lock()
            .map_err(|_| NetError::PhoneNet("inbound queue lock poisoned".into()))?;
        if guard.len() >= self.max_queue_len {
            return Err(NetError::PhoneNet("inbound TUN packet queue full".into()));
        }
        guard.push_back(raw_packet.to_vec());
        self.bytes_rx.fetch_add(
            u64::try_from(raw_packet.len()).unwrap_or(0),
            Ordering::Relaxed,
        );
        Ok(())
    }

    /// Poll the next inbound packet ready to write into the TUN fd / `NEPacketTunnelFlow`.
    #[must_use]
    pub fn poll_inbound_tun_packet(&self) -> Option<Vec<u8>> {
        self.inbound.lock().ok()?.pop_front()
    }

    /// Current status and byte counters.
    #[must_use]
    pub fn status(&self) -> PhoneNetStatus {
        let active = self.active.load(Ordering::Relaxed);
        let active_tunnels = if active {
            let out_len = self.outbound.lock().map_or(0, |g| g.len());
            u16::try_from(out_len.min(usize::from(MAX_PHONENET_TUNNELS)))
                .unwrap_or(MAX_PHONENET_TUNNELS)
        } else {
            0
        };
        PhoneNetStatus {
            active,
            cellular_connected: self.cellular_connected.load(Ordering::Relaxed),
            active_tunnels,
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
        }
    }
}
