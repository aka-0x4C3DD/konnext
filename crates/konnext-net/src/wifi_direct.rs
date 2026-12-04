use std::collections::HashSet;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use bytes::Bytes;
use konnext_proto::error::ProtoError;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{Envelope, KvmDatagram};
use konnext_proto::offnet::{OffNetRole, ReplayWindow64, TransportKind};
use konnext_proto::transport::{PeerSessionInfo, PeerTransport};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::error::NetError;
use crate::net_guard::is_private_or_tailscale_ip;
use crate::offnet_session::{
    FramedAsyncStreamLink, OffNetDatagramBridge, OffNetLane, OffNetPacketLink, OffNetSession,
    OffNetSessionConfig, perform_offnet_handshake,
};

const WIFI_DIRECT_UDP_QUEUE_CAP: usize = 256;
const MAX_UDP_PACKET_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiDirectCapabilities {
    pub backend: &'static str,
    pub p2p_supported: bool,
    pub softap_supported: bool,
    pub interface_names: Vec<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiDirectLinkDescriptor {
    /// Informational Wi-Fi Direct SSID / interface metadata ONLY — NEVER grants trust or capabilities.
    pub ssid: Option<String>,
    pub interface: String,
    pub bind_ip: IpAddr,
}

#[derive(Clone)]
pub struct WifiDirectEndpointConfig {
    pub identity: Arc<DeviceIdentity>,
    pub pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
}

impl WifiDirectEndpointConfig {
    #[must_use]
    pub const fn new(
        identity: Arc<DeviceIdentity>,
        pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
    ) -> Self {
        Self {
            identity,
            pinned_peers,
        }
    }
}

struct TaskAbortGuard(Vec<AbortHandle>);

impl Drop for TaskAbortGuard {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

pub struct WifiDirectListener {
    tcp_listener: TcpListener,
    endpoint: WifiDirectEndpointConfig,
    link_metadata: Option<WifiDirectLinkDescriptor>,
}

impl WifiDirectListener {
    pub async fn bind(
        bind_ip: IpAddr,
        endpoint: WifiDirectEndpointConfig,
        link_metadata: Option<WifiDirectLinkDescriptor>,
    ) -> Result<Self, NetError> {
        ensure_private_or_p2p_ip(bind_ip)?;
        let tcp_listener = TcpListener::bind(SocketAddr::new(bind_ip, 0)).await?;
        Ok(Self {
            tcp_listener,
            endpoint,
            link_metadata,
        })
    }

    pub fn local_tcp_addr(&self) -> Result<SocketAddr, NetError> {
        Ok(self.tcp_listener.local_addr()?)
    }

    pub async fn accept_pairing(&self, sas_code: String) -> Result<WifiDirectTransport, NetError> {
        let (stream, peer_addr) = self.tcp_listener.accept().await?;
        ensure_private_or_p2p_ip(peer_addr.ip())?;
        let cfg = OffNetSessionConfig::pair_and_pin(
            TransportKind::WifiDirect,
            OffNetRole::Responder,
            &self.endpoint.identity,
            sas_code.into_bytes(),
            Arc::clone(&self.endpoint.pinned_peers),
            peer_addr,
        );
        establish_wifi_direct(stream, peer_addr, cfg, self.link_metadata.clone()).await
    }

    pub async fn accept_pinned(
        &self,
        shared_credential: Vec<u8>,
    ) -> Result<WifiDirectTransport, NetError> {
        let (stream, peer_addr) = self.tcp_listener.accept().await?;
        ensure_private_or_p2p_ip(peer_addr.ip())?;
        let cfg = OffNetSessionConfig::pinned(
            TransportKind::WifiDirect,
            OffNetRole::Responder,
            &self.endpoint.identity,
            shared_credential,
            Arc::clone(&self.endpoint.pinned_peers),
            peer_addr,
        );
        establish_wifi_direct(stream, peer_addr, cfg, self.link_metadata.clone()).await
    }
}

pub struct WifiDirectTransport {
    session: OffNetSession,
    local_udp_addr: SocketAddr,
    peer_udp_addr: Arc<StdMutex<SocketAddr>>,
    udp_source_rejected: Arc<AtomicU64>,
    link_metadata: Option<WifiDirectLinkDescriptor>,
    _udp_tasks: TaskAbortGuard,
}

impl WifiDirectTransport {
    pub async fn pair_with(
        peer_tcp_addr: SocketAddr,
        endpoint: WifiDirectEndpointConfig,
        sas_code: String,
        link_metadata: Option<WifiDirectLinkDescriptor>,
    ) -> Result<Self, NetError> {
        ensure_private_or_p2p_ip(peer_tcp_addr.ip())?;
        let stream = TcpStream::connect(peer_tcp_addr).await?;
        let cfg = OffNetSessionConfig::pair_and_pin(
            TransportKind::WifiDirect,
            OffNetRole::Initiator,
            &endpoint.identity,
            sas_code.into_bytes(),
            endpoint.pinned_peers,
            peer_tcp_addr,
        );
        establish_wifi_direct(stream, peer_tcp_addr, cfg, link_metadata).await
    }

    pub async fn connect_pinned(
        peer_tcp_addr: SocketAddr,
        endpoint: WifiDirectEndpointConfig,
        shared_credential: Vec<u8>,
        link_metadata: Option<WifiDirectLinkDescriptor>,
    ) -> Result<Self, NetError> {
        ensure_private_or_p2p_ip(peer_tcp_addr.ip())?;
        let stream = TcpStream::connect(peer_tcp_addr).await?;
        let cfg = OffNetSessionConfig::pinned(
            TransportKind::WifiDirect,
            OffNetRole::Initiator,
            &endpoint.identity,
            shared_credential,
            endpoint.pinned_peers,
            peer_tcp_addr,
        );
        establish_wifi_direct(stream, peer_tcp_addr, cfg, link_metadata).await
    }

    #[must_use]
    pub const fn local_udp_addr(&self) -> SocketAddr {
        self.local_udp_addr
    }

    #[must_use]
    pub fn peer_udp_addr(&self) -> SocketAddr {
        *self
            .peer_udp_addr
            .lock()
            .expect("peer UDP addr lock poisoned")
    }

    pub fn set_peer_udp_addr(&self, addr: SocketAddr) -> Result<(), NetError> {
        ensure_private_or_p2p_ip(addr.ip())?;
        *self
            .peer_udp_addr
            .lock()
            .map_err(|_| NetError::WifiDirect("peer UDP addr lock poisoned".into()))? = addr;
        Ok(())
    }

    #[must_use]
    pub fn link_metadata(&self) -> Option<&WifiDirectLinkDescriptor> {
        self.link_metadata.as_ref()
    }

    #[must_use]
    pub fn rejected_frames_count(&self) -> u64 {
        self.session.rejected_frames_count() + self.udp_source_rejected.load(Ordering::Relaxed)
    }

    pub async fn recv_bulk(&self) -> Result<Bytes, ProtoError> {
        self.session.recv_bulk().await
    }
}

impl PeerTransport for WifiDirectTransport {
    fn info(&self) -> &PeerSessionInfo {
        self.session.info()
    }

    fn transport_kind(&self) -> TransportKind {
        TransportKind::WifiDirect
    }

    fn send_control(
        &self,
        envelope: &Envelope,
    ) -> impl Future<Output = Result<(), ProtoError>> + Send {
        self.session.send_control(envelope)
    }

    fn recv_control(&self) -> impl Future<Output = Result<Envelope, ProtoError>> + Send {
        self.session.recv_control()
    }

    fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError> {
        self.session.send_datagram(datagram)
    }

    fn recv_datagram(&self) -> impl Future<Output = Result<KvmDatagram, ProtoError>> + Send {
        self.session.recv_datagram()
    }

    fn send_bulk(&self, payload: Bytes) -> impl Future<Output = Result<(), ProtoError>> + Send {
        self.session.send_bulk(payload)
    }
}

async fn establish_wifi_direct(
    stream: TcpStream,
    peer_tcp_addr: SocketAddr,
    config: OffNetSessionConfig,
    link_metadata: Option<WifiDirectLinkDescriptor>,
) -> Result<WifiDirectTransport, NetError> {
    let _ = stream.set_nodelay(true);
    let local_ip = stream.local_addr()?.ip();
    ensure_private_or_p2p_ip(local_ip)?;

    let tcp_link = Arc::new(FramedAsyncStreamLink::new(stream));

    // Security invariant: authenticate SPAKE2 + OffNetAuthConfirm + pinned Ed25519
    // fingerprint BEFORE creating or exchanging UDP datagram endpoints.
    let auth = perform_offnet_handshake(tcp_link.as_ref(), &config).await?;

    let udp_socket = Arc::new(UdpSocket::bind(SocketAddr::new(local_ip, 0)).await?);
    let local_udp_addr = udp_socket.local_addr()?;
    let peer_udp_port =
        exchange_encrypted_udp_port(tcp_link.as_ref(), &auth, local_udp_addr.port()).await?;

    let peer_udp_addr = Arc::new(StdMutex::new(SocketAddr::new(
        peer_tcp_addr.ip(),
        peer_udp_port,
    )));
    let udp_source_rejected = Arc::new(AtomicU64::new(0));
    let (bridge, udp_tasks) = spawn_wifi_direct_udp_bridge(
        &udp_socket,
        &peer_udp_addr,
        peer_tcp_addr.ip(),
        &udp_source_rejected,
    );

    let session = OffNetSession::start_with_authenticated(auth, &tcp_link, Some(bridge));

    Ok(WifiDirectTransport {
        session,
        local_udp_addr,
        peer_udp_addr,
        udp_source_rejected,
        link_metadata,
        _udp_tasks: TaskAbortGuard(udp_tasks),
    })
}

async fn exchange_encrypted_udp_port<L: OffNetPacketLink + ?Sized>(
    tcp_link: &L,
    auth: &crate::offnet_session::AuthenticatedOffNetPeer,
    local_udp_port: u16,
) -> Result<u16, NetError> {
    let local_meta = auth.seal_with_seq(OffNetLane::Meta, 0, &local_udp_port.to_be_bytes())?;
    let ((), peer_meta_wire) =
        tokio::try_join!(tcp_link.send_packet(local_meta), tcp_link.recv_packet())?;
    let mut meta_replay = ReplayWindow64::new();
    let (_, _, peer_meta_plain) =
        auth.open_with_replay(Some(OffNetLane::Meta), &mut meta_replay, &peer_meta_wire)?;
    if peer_meta_plain.len() != 2 {
        return Err(NetError::WifiDirect(
            "invalid encrypted UDP port advertisement".into(),
        ));
    }
    let peer_udp_port = u16::from_be_bytes([peer_meta_plain[0], peer_meta_plain[1]]);
    if peer_udp_port == 0 {
        return Err(NetError::WifiDirect("peer advertised UDP port 0".into()));
    }
    Ok(peer_udp_port)
}

fn spawn_wifi_direct_udp_bridge(
    udp_socket: &Arc<UdpSocket>,
    peer_udp_addr: &Arc<StdMutex<SocketAddr>>,
    expected_peer_ip: IpAddr,
    udp_source_rejected: &Arc<AtomicU64>,
) -> (OffNetDatagramBridge, Vec<AbortHandle>) {
    let (dgram_in_tx, dgram_in_rx) = mpsc::channel::<Vec<u8>>(WIFI_DIRECT_UDP_QUEUE_CAP);
    let (dgram_out_tx, mut dgram_out_rx) = mpsc::channel::<Vec<u8>>(WIFI_DIRECT_UDP_QUEUE_CAP);

    let recv_sock = Arc::clone(udp_socket);
    let source_rej = Arc::clone(udp_source_rejected);
    let recv_task = tokio::spawn(async move {
        let mut buf = vec![0u8; MAX_UDP_PACKET_BYTES];
        loop {
            let Ok((len, from)) = recv_sock.recv_from(&mut buf).await else {
                break;
            };
            if from.ip() != expected_peer_ip {
                source_rej.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let _ = dgram_in_tx.try_send(buf[..len].to_vec());
        }
    })
    .abort_handle();

    let send_sock = Arc::clone(udp_socket);
    let target_ref = Arc::clone(peer_udp_addr);
    let send_task = tokio::spawn(async move {
        while let Some(pkt) = dgram_out_rx.recv().await {
            let target = {
                let Ok(guard) = target_ref.lock() else {
                    break;
                };
                *guard
            };
            if send_sock.send_to(&pkt, target).await.is_err() {
                break;
            }
        }
    })
    .abort_handle();

    let direct_sock = Arc::clone(udp_socket);
    let direct_target = Arc::clone(peer_udp_addr);
    let outbound_sink: crate::offnet_session::DatagramOutboundSink =
        Arc::new(move |pkt: Vec<u8>| {
            let target = *direct_target
                .lock()
                .map_err(|_| ProtoError::Transport("peer UDP addr lock poisoned".into()))?;
            match direct_sock.try_send_to(&pkt, target) {
                Ok(_) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => dgram_out_tx
                    .try_send(pkt)
                    .map_err(|_| ProtoError::Transport("Wi-Fi Direct UDP queue full".into())),
                Err(err) => Err(ProtoError::Transport(format!(
                    "Wi-Fi Direct UDP send failed: {err}"
                ))),
            }
        });

    (
        OffNetDatagramBridge {
            outbound_sink,
            inbound_rx: dgram_in_rx,
        },
        vec![recv_task, send_task],
    )
}

fn ensure_private_or_p2p_ip(ip: IpAddr) -> Result<(), NetError> {
    if !is_private_or_tailscale_ip(ip) {
        return Err(NetError::AddressBlocked(ip));
    }
    Ok(())
}

pub async fn probe_wifi_direct() -> Result<WifiDirectCapabilities, NetError> {
    #[cfg(target_os = "linux")]
    {
        linux::probe_wifi_direct_linux().await
    }
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(windows_wfd::probe_wifi_direct_windows)
            .await
            .map_err(|e| {
                NetError::WifiDirect(format!("Windows Wi-Fi Direct probe panicked: {e}"))
            })?
    }
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(macos::probe_wifi_direct_macos)
            .await
            .map_err(|e| NetError::WifiDirect(format!("macOS Wi-Fi Direct probe panicked: {e}")))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        std::future::ready(Err(NetError::Unavailable(
            "Wi-Fi Direct probe not implemented for this OS".into(),
        )))
        .await
    }
}

#[cfg(target_os = "linux")]
pub mod linux {
    use std::collections::HashMap;

    use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
    use zbus::{Connection, ObjectPath, OwnedObjectPath, Proxy, Variant};

    use super::WifiDirectCapabilities;
    use crate::error::NetError;

    const NM_DEST: &str = "org.freedesktop.NetworkManager";
    const NM_PATH: &str = "/org/freedesktop/NetworkManager";
    const NM_IFACE: &str = "org.freedesktop.NetworkManager";
    const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
    const NM_WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
    const NM_WIFIP2P_IFACE: &str = "org.freedesktop.NetworkManager.Device.WifiP2P";
    const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

    const NM_DEVICE_TYPE_WIFI: u32 = 2;
    const NM_DEVICE_TYPE_WIFI_P2P: u32 = 30;
    const NM_WIFI_DEVICE_CAP_AP: u32 = 0x0000_0020;

    pub struct LinuxSoftApGuard {
        conn: Connection,
        settings_path: OwnedObjectPath,
        active_conn_path: OwnedObjectPath,
    }

    impl LinuxSoftApGuard {
        pub async fn teardown(self) -> Result<(), NetError> {
            let nm = nm_proxy(&self.conn, NM_PATH, NM_IFACE).await?;
            let _ = nm
                .call::<_, _, ()>("DeactivateConnection", &(&self.active_conn_path,))
                .await;
            let settings =
                nm_proxy(&self.conn, self.settings_path.as_str(), NM_SETTINGS_IFACE).await?;
            settings
                .call::<_, _, ()>("Delete", &())
                .await
                .map_err(|e| NetError::WifiDirect(format!("SoftAP settings delete failed: {e}")))
        }
    }

    async fn nm_proxy<'a>(
        conn: &Connection,
        path: &'a str,
        iface: &'a str,
    ) -> Result<Proxy<'a>, NetError> {
        ProxyBuilder::new(conn)
            .cache_properties(CacheProperties::No)
            .destination(NM_DEST)
            .path(path)
            .interface(iface)
            .build()
            .await
            .map_err(|e| NetError::WifiDirect(format!("NetworkManager D-Bus error: {e}")))
    }

    pub async fn probe_wifi_direct_linux() -> Result<WifiDirectCapabilities, NetError> {
        let conn = Connection::system().await.map_err(|e| {
            NetError::WifiDirect(format!("system D-Bus unavailable for NetworkManager: {e}"))
        })?;
        probe_networkmanager_on_connection(&conn).await
    }

    pub async fn probe_networkmanager_on_connection(
        conn: &Connection,
    ) -> Result<WifiDirectCapabilities, NetError> {
        let nm = nm_proxy(conn, NM_PATH, NM_IFACE).await?;
        let devices: Vec<OwnedObjectPath> = nm
            .call("GetDevices", &())
            .await
            .map_err(|e| NetError::WifiDirect(format!("NetworkManager GetDevices failed: {e}")))?;

        let mut p2p_supported = false;
        let mut softap_supported = false;
        let mut interface_names = Vec::new();

        for dev_path in devices {
            let dev_proxy = nm_proxy(conn, dev_path.as_str(), NM_DEVICE_IFACE).await?;
            let dev_type: u32 = dev_proxy.get_property("DeviceType").await.unwrap_or(0);
            let iface_name: String = dev_proxy
                .get_property("Interface")
                .await
                .unwrap_or_default();

            if dev_type == NM_DEVICE_TYPE_WIFI_P2P {
                p2p_supported = true;
                if !iface_name.is_empty() {
                    interface_names.push(iface_name);
                }
            } else if dev_type == NM_DEVICE_TYPE_WIFI {
                if !iface_name.is_empty() {
                    interface_names.push(iface_name);
                }
                if let Ok(wifi_proxy) = nm_proxy(conn, dev_path.as_str(), NM_WIRELESS_IFACE).await {
                    let caps: u32 = wifi_proxy
                        .get_property("WirelessCapabilities")
                        .await
                        .unwrap_or(0);
                    if (caps & NM_WIFI_DEVICE_CAP_AP) != 0 {
                        softap_supported = true;
                    }
                }
            }
        }

        interface_names.sort();
        interface_names.dedup();

        Ok(WifiDirectCapabilities {
            backend: "networkmanager-dbus",
            p2p_supported,
            softap_supported,
            detail: format!(
                "NetworkManager probed ({} wireless/P2P device(s))",
                interface_names.len()
            ),
            interface_names,
        })
    }

    pub async fn start_p2p_find(conn: &Connection, device_path: &str) -> Result<(), NetError> {
        let proxy = nm_proxy(conn, device_path, NM_WIFIP2P_IFACE).await?;
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        proxy
            .call::<_, _, ()>("StartFind", &(options,))
            .await
            .map_err(|e| NetError::WifiDirect(format!("WifiP2P.StartFind failed: {e}")))
    }

    pub async fn stop_p2p_find(conn: &Connection, device_path: &str) -> Result<(), NetError> {
        let proxy = nm_proxy(conn, device_path, NM_WIFIP2P_IFACE).await?;
        proxy
            .call::<_, _, ()>("StopFind", &())
            .await
            .map_err(|e| NetError::WifiDirect(format!("WifiP2P.StopFind failed: {e}")))
    }

    pub async fn activate_softap(
        conn: &Connection,
        wireless_device_path: &str,
        ssid: &str,
        passphrase: &str,
    ) -> Result<LinuxSoftApGuard, NetError> {
        if ssid.is_empty() || ssid.len() > 32 {
            return Err(NetError::WifiDirect(
                "SoftAP SSID must be 1..=32 bytes".into(),
            ));
        }
        if !(8..=63).contains(&passphrase.len()) {
            return Err(NetError::WifiDirect(
                "SoftAP WPA passphrase must be 8..=63 characters".into(),
            ));
        }

        let nm = nm_proxy(conn, NM_PATH, NM_IFACE).await?;
        let dev = ObjectPath::try_from(wireless_device_path)
            .map_err(|e| NetError::WifiDirect(e.to_string()))?;
        let root = ObjectPath::try_from("/").map_err(|e| NetError::WifiDirect(e.to_string()))?;

        let conn_uuid = uuid::Uuid::new_v4().to_string();
        let mut s_conn: HashMap<&str, Variant<'_>> = HashMap::new();
        s_conn.insert("id", Variant::from(format!("konnext-ap-{ssid}")));
        s_conn.insert("type", Variant::from("802-11-wireless"));
        s_conn.insert("uuid", Variant::from(conn_uuid));
        s_conn.insert("autoconnect", Variant::from(false));

        let mut s_wifi: HashMap<&str, Variant<'_>> = HashMap::new();
        s_wifi.insert("ssid", Variant::from(ssid.as_bytes().to_vec()));
        s_wifi.insert("mode", Variant::from("ap"));
        s_wifi.insert("band", Variant::from("bg"));

        let mut s_sec: HashMap<&str, Variant<'_>> = HashMap::new();
        s_sec.insert("key-mgmt", Variant::from("wpa-psk"));
        s_sec.insert("psk", Variant::from(passphrase.to_string()));

        let mut s_ipv4: HashMap<&str, Variant<'_>> = HashMap::new();
        s_ipv4.insert("method", Variant::from("shared"));

        let mut settings: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::new();
        settings.insert("connection", s_conn);
        settings.insert("802-11-wireless", s_wifi);
        settings.insert("802-11-wireless-security", s_sec);
        settings.insert("ipv4", s_ipv4);

        let (settings_path, active_conn_path): (OwnedObjectPath, OwnedObjectPath) = nm
            .call("AddAndActivateConnection", &(settings, dev, root))
            .await
            .map_err(|e| {
                NetError::WifiDirect(format!("NetworkManager SoftAP start failed: {e}"))
            })?;

        Ok(LinuxSoftApGuard {
            conn: conn.clone(),
            settings_path,
            active_conn_path,
        })
    }
}

#[cfg(target_os = "windows")]
pub mod windows_wfd {
    use core::ffi::c_void;

    use windows::Devices::WiFiDirect::{
        WiFiDirectAdvertisementListenStateDiscoverability, WiFiDirectAdvertisementPublisher,
        WiFiDirectAdvertisementPublisherStatus, WiFiDirectDevice,
    };
    use windows::Security::Credentials::PasswordCredential;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::WiFi::{
        WLAN_INTERFACE_INFO_LIST, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
        WlanOpenHandle,
    };
    use windows::core::HSTRING;

    use super::WifiDirectCapabilities;
    use crate::error::NetError;

    struct WlanHandle(HANDLE);

    impl Drop for WlanHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was returned by `WlanOpenHandle` and is closed once on drop.
                unsafe {
                    let _ = WlanCloseHandle(self.0, None);
                }
            }
        }
    }

    struct WlanMemGuard(*mut WLAN_INTERFACE_INFO_LIST);

    impl Drop for WlanMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `WlanEnumInterfaces` and freed via `WlanFreeMemory`.
                unsafe {
                    WlanFreeMemory(self.0.cast::<c_void>());
                }
            }
        }
    }

    pub struct WindowsWifiDirectAdvertiser {
        publisher: WiFiDirectAdvertisementPublisher,
    }

    impl WindowsWifiDirectAdvertiser {
        pub fn start(ssid: Option<&str>, passphrase: Option<&str>) -> Result<Self, NetError> {
            let publisher = WiFiDirectAdvertisementPublisher::new().map_err(|e| {
                NetError::WifiDirect(format!("WinRT WiFiDirectAdvertisementPublisher error: {e}"))
            })?;
            let adv = publisher
                .Advertisement()
                .map_err(|e| NetError::WifiDirect(e.to_string()))?;
            adv.SetListenStateDiscoverability(
                WiFiDirectAdvertisementListenStateDiscoverability::Normal,
            )
            .map_err(|e| NetError::WifiDirect(e.to_string()))?;
            adv.SetIsAutonomousGroupOwnerEnabled(true)
                .map_err(|e| NetError::WifiDirect(e.to_string()))?;

            if let (Some(ssid), Some(pass)) = (ssid, passphrase) {
                let legacy = adv
                    .LegacySettings()
                    .map_err(|e| NetError::WifiDirect(e.to_string()))?;
                legacy
                    .SetIsEnabled(true)
                    .map_err(|e| NetError::WifiDirect(e.to_string()))?;
                legacy
                    .SetSsid(&HSTRING::from(ssid))
                    .map_err(|e| NetError::WifiDirect(e.to_string()))?;
                let cred = PasswordCredential::CreatePasswordCredential(
                    &HSTRING::from("konnext-wifidirect"),
                    &HSTRING::from("konnext"),
                    &HSTRING::from(pass),
                )
                .map_err(|e| NetError::WifiDirect(e.to_string()))?;
                legacy
                    .SetPassphrase(&cred)
                    .map_err(|e| NetError::WifiDirect(e.to_string()))?;
            }

            publisher
                .Start()
                .map_err(|e| NetError::WifiDirect(format!("Wi-Fi Direct publisher Start: {e}")))?;
            Ok(Self { publisher })
        }

        pub fn status(&self) -> Result<WiFiDirectAdvertisementPublisherStatus, NetError> {
            self.publisher
                .Status()
                .map_err(|e| NetError::WifiDirect(e.to_string()))
        }
    }

    impl Drop for WindowsWifiDirectAdvertiser {
        fn drop(&mut self) {
            let _ = self.publisher.Stop();
        }
    }

    pub fn probe_wifi_direct_windows() -> Result<WifiDirectCapabilities, NetError> {
        let mut negotiated_version = 0u32;
        let mut raw_handle = HANDLE::default();
        // SAFETY: Valid mutable pointers for `WlanOpenHandle`.
        let open_rc =
            unsafe { WlanOpenHandle(2, None, &raw mut negotiated_version, &raw mut raw_handle) };
        let wlan_available = open_rc == 0;
        let _handle_guard = WlanHandle(if wlan_available {
            raw_handle
        } else {
            HANDLE::default()
        });

        let mut interface_names = Vec::new();
        if wlan_available {
            let mut raw_list: *mut WLAN_INTERFACE_INFO_LIST = core::ptr::null_mut();
            // SAFETY: Valid open WLAN handle and output list pointer.
            let enum_rc = unsafe { WlanEnumInterfaces(raw_handle, None, &raw mut raw_list) };
            let _mem_guard = WlanMemGuard(raw_list);
            if enum_rc == 0 && !raw_list.is_null() {
                // SAFETY: `raw_list` is non-null and holds `dwNumberOfItems` contiguous entries.
                let items = unsafe {
                    let count = (*raw_list).dwNumberOfItems as usize;
                    core::slice::from_raw_parts((*raw_list).InterfaceInfo.as_ptr(), count)
                };
                for info in items {
                    let end = info
                        .strInterfaceDescription
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(info.strInterfaceDescription.len());
                    let desc = String::from_utf16_lossy(&info.strInterfaceDescription[..end]);
                    if !desc.is_empty() {
                        interface_names.push(desc);
                    }
                }
            }
        }

        let selector = WiFiDirectDevice::GetDeviceSelector();
        let publisher_ok = WiFiDirectAdvertisementPublisher::new().is_ok();
        if !wlan_available && selector.is_err() && !publisher_ok {
            return Err(NetError::WifiDirect(format!(
                "Windows WLAN/Wi-Fi Direct unavailable (WlanOpenHandle code {open_rc})"
            )));
        }

        let has_wlan_iface = !interface_names.is_empty();
        Ok(WifiDirectCapabilities {
            backend: "winrt-wifidirect",
            p2p_supported: has_wlan_iface && publisher_ok && selector.is_ok(),
            softap_supported: has_wlan_iface && publisher_ok,
            detail: format!(
                "Windows Wi-Fi Direct probed (wlan_rc={open_rc}, interfaces={}, winrt_publisher={publisher_ok})",
                interface_names.len()
            ),
            interface_names,
        })
    }
}

#[cfg(target_os = "macos")]
pub mod macos {
    use std::net::IpAddr;

    use super::WifiDirectCapabilities;
    use crate::error::NetError;
    use crate::net_guard::is_private_or_tailscale_ip;

    pub fn probe_wifi_direct_macos() -> Result<WifiDirectCapabilities, NetError> {
        let ifaces = if_addrs::get_if_addrs()
            .map_err(|e| NetError::WifiDirect(format!("macOS get_if_addrs failed: {e}")))?;

        let mut names = Vec::new();
        let mut p2p_iface_seen = false;
        let mut en_iface_seen = false;

        for iface in ifaces {
            let name = iface.name;
            let is_p2p = name == "awdl0"
                || name == "llw0"
                || name.starts_with("p2p")
                || name.starts_with("utun");
            let is_en = name.starts_with("en");
            if is_p2p {
                p2p_iface_seen = true;
                names.push(name);
            } else if is_en {
                en_iface_seen = true;
                names.push(name);
            }
        }

        names.sort();
        names.dedup();

        Ok(WifiDirectCapabilities {
            backend: "macos-awdl-utun",
            p2p_supported: p2p_iface_seen,
            softap_supported: en_iface_seen,
            detail: format!("macOS interfaces probed ({})", names.join(", ")),
            interface_names: names,
        })
    }

    pub fn select_direct_link_bind_ip() -> Result<IpAddr, NetError> {
        let ifaces = if_addrs::get_if_addrs()
            .map_err(|e| NetError::WifiDirect(format!("macOS get_if_addrs failed: {e}")))?;

        let mut fallback = None;
        for iface in ifaces {
            let ip = iface.ip();
            if ip.is_loopback() || !is_private_or_tailscale_ip(ip) {
                continue;
            }
            if iface.name == "awdl0"
                || iface.name == "llw0"
                || iface.name.starts_with("p2p")
                || iface.name.starts_with("utun")
            {
                if ip.is_ipv4() {
                    return Ok(ip);
                }
                fallback.get_or_insert(ip);
            } else if iface.name.starts_with("en") && ip.is_ipv4() {
                fallback.get_or_insert(ip);
            }
        }

        fallback.ok_or_else(|| {
            NetError::Unavailable(
                "no active macOS AWDL/utun/en private interface available for direct link".into(),
            )
        })
    }
}
