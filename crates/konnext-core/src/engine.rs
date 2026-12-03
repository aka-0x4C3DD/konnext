use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_net::discovery::{
    DiscoveryAnnouncement, DiscoverySocket, MdnsAdvertiser, local_lan_ips,
};
use konnext_net::files::{ReceiveSandbox, receive_file_from_connection, send_file_over_connection};
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_platform::display_kvm::{MonitorInfo, enumerate_monitors};
use konnext_platform::keystore::IdentityKeystore;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{
    Envelope, FileEntryMeta, KvmDatagram, KvmReliableEvent, PeerOs, ScreenEdge,
};
use konnext_proto::pairing::{PairQrPayload, generate_sas_code};
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet, PROTOCOL_VERSION};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::clipboard::{ClipboardEntry, ClipboardTracker};
use crate::drop_room::{DropItem, DropRoom};
use crate::error::CoreError;
use crate::kvm::{
    DatagramSequenceFilter, LayoutMap, ModifierGuard, MonitorRect, PeerDockPlacement,
};
use crate::modmap::StatefulModifierMapper;
use crate::notifications::{
    MirroredNotification, NotifDelivery, current_minute_of_day, evaluate_notification,
};
use crate::otp::extract_otp;
use crate::shelf::{
    OfferDisposition, PendingFileOffer, TransferRecord, TransferStatus, evaluate_incoming_offer,
};
use crate::store::{AppConfig, CoreStore, PairedPeer};

#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub device_name: String,
    pub os: PeerOs,
    pub addr: SocketAddr,
    pub fingerprint: CertFingerprint,
}

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub identity_fp: CertFingerprint,
    pub device_id: String,
    pub quic_addr: SocketAddr,
    pub config_dir: PathBuf,
    pub config: AppConfig,
    pub peers: Vec<PairedPeer>,
    pub local_monitors: Vec<MonitorInfo>,
    pub drop_items: Vec<DropItem>,
}

#[derive(Debug, Clone)]
pub enum EngineCommand {
    StartPairingHost {
        granted_caps: CapabilitySet,
    },
    CancelPairingHost,
    PairWithPeer {
        addr: SocketAddr,
        sas_code: String,
        requested_caps: CapabilitySet,
    },
    ConnectPeer {
        peer_fp: CertFingerprint,
        addr: SocketAddr,
    },
    DisconnectPeer {
        peer_fp: CertFingerprint,
    },
    UpdatePeerCaps {
        peer_fp: CertFingerprint,
        caps: CapabilitySet,
    },
    SetPeerAutoAcceptFiles {
        peer_fp: CertFingerprint,
        auto_accept: bool,
    },
    ForgetPeer {
        peer_fp: CertFingerprint,
    },
    SendClipboardText {
        text: String,
    },
    SendFiles {
        peer_fp: CertFingerprint,
        paths: Vec<PathBuf>,
        shelf_only: bool,
    },
    RespondFileOffer {
        transfer_id: Uuid,
        accept: bool,
        always_auto_accept: bool,
    },
    DockPeerMonitor {
        placement: PeerDockPlacement,
    },
    SendKvmReliable {
        peer_fp: CertFingerprint,
        event: KvmReliableEvent,
    },
    SendKvmPointerDelta {
        peer_fp: CertFingerprint,
        session_epoch: u32,
        seq: u64,
        total_dx: i64,
        total_dy: i64,
    },
    SaveConfig(AppConfig),
    SendNotification {
        app_name: String,
        title: String,
        body: String,
    },
    SendDropText {
        target_peer: Option<CertFingerprint>,
        text: String,
    },
    DeleteDropItem {
        id: Uuid,
    },
    BroadcastDiscovery,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    PairingHostReady {
        sas_code: String,
        qr_uri: String,
    },
    PeerDiscovered(DiscoveredPeer),
    PeerPaired(PairedPeer),
    PeersUpdated(Vec<PairedPeer>),
    SessionConnected(CertFingerprint),
    SessionDisconnected(CertFingerprint),
    ClipboardUpdated(ClipboardEntry),
    NotificationReceived(MirroredNotification),
    DropUpdated(Vec<DropItem>),
    IncomingFileOffer(PendingFileOffer),
    TransferUpdated(TransferRecord),
    FileTransferCompleted {
        transfer_id: Uuid,
        peer_fp: CertFingerprint,
        dest_path: PathBuf,
    },
    KvmReceived {
        peer_fp: CertFingerprint,
        event: KvmReliableEvent,
    },
    KvmPointerReceived {
        peer_fp: CertFingerprint,
        dx: i32,
        dy: i32,
    },
    Notice(String),
    Error(String),
}

#[derive(Clone)]
pub struct EngineHandle {
    cmd_tx: mpsc::UnboundedSender<EngineCommand>,
}

impl EngineHandle {
    pub fn send(&self, cmd: EngineCommand) -> Result<(), CoreError> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| CoreError::Io(std::io::Error::other("engine task stopped")))
    }
}

enum InternalEvent {
    SessionInbound {
        peer_fp: CertFingerprint,
        envelope: Envelope,
    },
    DatagramInbound {
        peer_fp: CertFingerprint,
        dgram: KvmDatagram,
    },
    SessionClosed {
        peer_fp: CertFingerprint,
    },
    AcceptedPinned(Result<QuicPeerSession, konnext_net::error::NetError>),
    FileReceived(Result<(Uuid, CertFingerprint, PathBuf), String>),
}

struct PendingOutgoing {
    peer_fp: CertFingerprint,
    paths: Vec<PathBuf>,
    files: Vec<FileEntryMeta>,
}

struct ActivePairing {
    sas_code: String,
    granted_caps: CapabilitySet,
}

struct EngineRuntime {
    store: CoreStore,
    drop_room: DropRoom,
    identity: Arc<DeviceIdentity>,
    pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
    endpoint: KonnextEndpoint,
    discovery: Option<DiscoverySocket>,
    _mdns: Option<MdnsAdvertiser>,
    sessions: HashMap<CertFingerprint, Arc<QuicPeerSession>>,
    clipboard: ClipboardTracker,
    layout: LayoutMap,
    datagram_filter: HashMap<CertFingerprint, DatagramSequenceFilter>,
    modifier_guard: ModifierGuard,
    mod_mapper: StatefulModifierMapper,
    pending_outgoing: HashMap<Uuid, PendingOutgoing>,
    pending_incoming: HashMap<Uuid, PendingFileOffer>,
    ev_tx: mpsc::UnboundedSender<EngineEvent>,
    int_tx: mpsc::UnboundedSender<InternalEvent>,
}

pub struct KonnextEngine;

impl KonnextEngine {
    pub async fn spawn(
        config_dir: PathBuf,
        quic_port_override: Option<u16>,
    ) -> Result<
        (
            EngineHandle,
            mpsc::UnboundedReceiver<EngineEvent>,
            EngineSnapshot,
        ),
        CoreError,
    > {
        let (store, identity, pinned_peers, endpoint, discovery, mdns) =
            init_network(&config_dir, quic_port_override).await?;
        let drop_room = DropRoom::load_or_init(&config_dir)?;
        let quic_addr = endpoint.local_addr()?;
        let local_monitors = enumerate_monitors();
        let primary_rect = primary_monitor_rect(&local_monitors);

        let snapshot = EngineSnapshot {
            identity_fp: identity.fingerprint(),
            device_id: identity.device_id(),
            quic_addr,
            config_dir,
            config: store.config.clone(),
            peers: store.peers(),
            local_monitors,
            drop_items: drop_room.items().to_vec(),
        };

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (int_tx, int_rx) = mpsc::unbounded_channel();

        let runtime = EngineRuntime {
            store,
            drop_room,
            identity,
            pinned_peers,
            endpoint,
            discovery,
            _mdns: mdns,
            sessions: HashMap::new(),
            clipboard: ClipboardTracker::default(),
            layout: LayoutMap::new(primary_rect),
            datagram_filter: HashMap::new(),
            modifier_guard: ModifierGuard::default(),
            mod_mapper: StatefulModifierMapper::default(),
            pending_outgoing: HashMap::new(),
            pending_incoming: HashMap::new(),
            ev_tx,
            int_tx,
        };

        tokio::spawn(runtime.run(cmd_rx, int_rx));
        Ok((EngineHandle { cmd_tx }, ev_rx, snapshot))
    }
}

async fn init_network(
    config_dir: &Path,
    quic_port_override: Option<u16>,
) -> Result<
    (
        CoreStore,
        Arc<DeviceIdentity>,
        Arc<RwLock<HashSet<CertFingerprint>>>,
        KonnextEndpoint,
        Option<DiscoverySocket>,
        Option<MdnsAdvertiser>,
    ),
    CoreError,
> {
    let state_existed = config_dir.join("state.json").exists();
    let mut store = CoreStore::load_or_init(config_dir)?;
    if quic_port_override.is_some() && !state_existed {
        store.config.receive_dir = config_dir.join("received");
        store.save()?;
    }

    let identity = if quic_port_override.is_some() {
        IdentityKeystore::load_or_create_file_only(
            "primary",
            &store.config.device_name,
            config_dir,
        )?
    } else {
        IdentityKeystore::load_or_create("primary", &store.config.device_name, config_dir)?
    };
    let identity = Arc::new(identity);
    let pinned_peers = Arc::new(RwLock::new(store.pinned_fingerprint_set()));

    let bind_port = quic_port_override.unwrap_or(store.config.quic_port);
    let bind_ip = if quic_port_override.is_some() {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let endpoint = KonnextEndpoint::bind(
        Arc::clone(&identity),
        SocketAddr::new(IpAddr::V4(bind_ip), bind_port),
        Arc::clone(&pinned_peers),
        LocalDeviceMeta {
            device_name: store.config.device_name.clone(),
            os: current_peer_os(),
        },
        false,
    )?;

    let discovery = if quic_port_override.is_some() {
        None
    } else {
        DiscoverySocket::bind(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            store.config.discovery_port,
        ))
        .await
        .ok()
    };

    let mdns = if quic_port_override.is_none() {
        let ips = local_lan_ips();
        let qport = endpoint.local_addr()?.port();
        if ips.is_empty() {
            None
        } else {
            MdnsAdvertiser::register(
                &DiscoveryAnnouncement {
                    device_id: identity.device_id(),
                    device_name: store.config.device_name.clone(),
                    os: current_peer_os(),
                    quic_port: qport,
                    fingerprint: identity.fingerprint(),
                },
                &ips,
            )
            .ok()
        }
    } else {
        None
    };

    Ok((store, identity, pinned_peers, endpoint, discovery, mdns))
}

fn primary_monitor_rect(monitors: &[MonitorInfo]) -> MonitorRect {
    monitors.first().map_or(
        MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        |m| MonitorRect {
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
        },
    )
}

impl EngineRuntime {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::UnboundedReceiver<EngineCommand>,
        mut int_rx: mpsc::UnboundedReceiver<InternalEvent>,
    ) {
        let mut active_pairing: Option<ActivePairing> = None;

        loop {
            if let Some(pair) = active_pairing.take() {
                let ep = self.endpoint.clone();
                let sas = pair.sas_code.clone();
                let caps = pair.granted_caps;
                tokio::select! {
                    res = ep.accept_pairing_once(sas, caps) => match res {
                        Ok(fp) => self.record_paired_peer(fp, None, caps),
                        Err(err) => {
                            let _ = self.ev_tx.send(EngineEvent::Error(format!("Pairing failed: {err}")));
                        }
                    },
                    Some(cmd) = cmd_rx.recv() => {
                        if matches!(cmd, EngineCommand::Shutdown) {
                            break;
                        }
                        if !matches!(cmd, EngineCommand::CancelPairingHost) {
                            self.handle_command(cmd, &mut active_pairing).await;
                        }
                    }
                    Some(int) = int_rx.recv() => self.handle_internal(int).await,
                }
                continue;
            }

            let ep = self.endpoint.clone();
            tokio::select! {
                res = ep.accept_pinned_session() => {
                    self.handle_internal(InternalEvent::AcceptedPinned(res)).await;
                }
                Some(cmd) = cmd_rx.recv() => {
                    if matches!(cmd, EngineCommand::Shutdown) {
                        break;
                    }
                    self.handle_command(cmd, &mut active_pairing).await;
                }
                Some(int) = int_rx.recv() => self.handle_internal(int).await,
                Ok((ann, from)) = recv_discovery(self.discovery.as_ref()) => {
                    if ann.fingerprint != self.identity.fingerprint() {
                        let _ = self.ev_tx.send(EngineEvent::PeerDiscovered(DiscoveredPeer {
                            device_id: ann.device_id,
                            device_name: ann.device_name,
                            os: ann.os,
                            addr: SocketAddr::new(from.ip(), ann.quic_port),
                            fingerprint: ann.fingerprint,
                        }));
                    }
                }
            }
        }
    }

    async fn handle_command(
        &mut self,
        cmd: EngineCommand,
        active_pairing: &mut Option<ActivePairing>,
    ) {
        match cmd {
            EngineCommand::StartPairingHost { granted_caps } => {
                if let Ok(sas_code) = generate_sas_code() {
                    let qr_uri = build_pair_qr(&self.identity, &self.endpoint, &sas_code);
                    let _ = self.ev_tx.send(EngineEvent::PairingHostReady {
                        sas_code: sas_code.clone(),
                        qr_uri,
                    });
                    *active_pairing = Some(ActivePairing {
                        sas_code,
                        granted_caps,
                    });
                }
            }
            EngineCommand::CancelPairingHost | EngineCommand::Shutdown => {}
            EngineCommand::PairWithPeer {
                addr,
                sas_code,
                requested_caps,
            } => self.run_pair_with(addr, sas_code, requested_caps).await,
            EngineCommand::ConnectPeer { peer_fp, addr } => {
                self.run_connect_peer(peer_fp, addr).await;
            }
            EngineCommand::DisconnectPeer { peer_fp } => {
                self.sessions.remove(&peer_fp);
                let _ = self.ev_tx.send(EngineEvent::SessionDisconnected(peer_fp));
            }
            EngineCommand::UpdatePeerCaps { peer_fp, caps } => {
                self.update_peer_caps(peer_fp, caps).await;
            }
            EngineCommand::SetPeerAutoAcceptFiles {
                peer_fp,
                auto_accept,
            } => {
                if let Some(peer) = self.store.peer_mut(&peer_fp) {
                    peer.auto_accept_files = auto_accept;
                    let _ = self.store.save();
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::PeersUpdated(self.store.peers()));
                }
            }
            EngineCommand::ForgetPeer { peer_fp } => self.forget_peer(peer_fp),
            EngineCommand::SendClipboardText { text } => self.send_clipboard_text(&text).await,
            EngineCommand::SendFiles {
                peer_fp,
                paths,
                shelf_only,
            } => self.start_send_files(peer_fp, paths, shelf_only).await,
            EngineCommand::RespondFileOffer {
                transfer_id,
                accept,
                always_auto_accept,
            } => {
                self.respond_file_offer(transfer_id, accept, always_auto_accept)
                    .await;
            }
            EngineCommand::DockPeerMonitor { placement } => self.layout.dock_peer(placement),
            EngineCommand::SendKvmReliable { peer_fp, event } => {
                self.send_kvm_reliable(peer_fp, event).await;
            }
            EngineCommand::SendKvmPointerDelta {
                peer_fp,
                session_epoch,
                seq,
                total_dx,
                total_dy,
            } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_datagram(&KvmDatagram::PointerRunningTotal {
                        session_epoch,
                        seq,
                        total_dx,
                        total_dy,
                    });
                }
            }
            EngineCommand::SaveConfig(new_cfg) => {
                self.store.config = new_cfg;
                let _ = self.store.save();
            }
            EngineCommand::SendNotification {
                app_name,
                title,
                body,
            } => self.send_notification_envelope(app_name, title, body).await,
            EngineCommand::SendDropText { target_peer, text } => {
                self.send_drop_text(target_peer, text).await;
            }
            EngineCommand::DeleteDropItem { id } => self.delete_drop_item(id).await,
            EngineCommand::BroadcastDiscovery => self.broadcast_discovery().await,
        }
    }

    fn forget_peer(&mut self, peer_fp: CertFingerprint) {
        self.sessions.remove(&peer_fp);
        self.store.remove_peer(&peer_fp);
        if let Ok(mut pins) = self.pinned_peers.write() {
            pins.remove(&peer_fp);
        }
        let _ = self.store.save();
        let _ = self
            .ev_tx
            .send(EngineEvent::PeersUpdated(self.store.peers()));
    }

    async fn run_pair_with(
        &mut self,
        addr: SocketAddr,
        sas_code: String,
        requested_caps: CapabilitySet,
    ) {
        match self
            .endpoint
            .pair_with(addr, sas_code, requested_caps)
            .await
        {
            Ok(fp) => self.record_paired_peer(fp, Some(addr), requested_caps),
            Err(err) => {
                let _ = self
                    .ev_tx
                    .send(EngineEvent::Error(format!("Pairing failed: {err}")));
            }
        }
    }

    async fn run_connect_peer(&mut self, peer_fp: CertFingerprint, addr: SocketAddr) {
        match self.endpoint.connect_pinned(addr).await {
            Ok(session) => self.attach_session(session, Some(peer_fp)),
            Err(err) => {
                let _ = self
                    .ev_tx
                    .send(EngineEvent::Error(format!("Connect failed: {err}")));
            }
        }
    }

    async fn update_peer_caps(&mut self, peer_fp: CertFingerprint, caps: CapabilitySet) {
        if let Some(peer) = self.store.peer_mut(&peer_fp) {
            peer.granted_caps = caps;
            let _ = self.store.save();
            let _ = self
                .ev_tx
                .send(EngineEvent::PeersUpdated(self.store.peers()));
        }
        if let Some(sess) = self.sessions.get(&peer_fp) {
            let _ = sess
                .send_control(&Envelope::CapabilityUpdate {
                    granted_to_peer: caps,
                })
                .await;
        }
    }

    async fn send_clipboard_text(&mut self, text: &str) {
        if let Some((seq, hash, payload)) = self.clipboard.prepare_outbound_text(text) {
            let env = Envelope::ClipText {
                seq,
                blake3_hash: hash,
                text: payload,
            };
            for (fp, sess) in &self.sessions {
                let allowed = self
                    .store
                    .peer(fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed {
                    let _ = sess.send_control(&env).await;
                }
            }
        }
    }

    async fn send_kvm_reliable(&mut self, peer_fp: CertFingerprint, mut event: KvmReliableEvent) {
        if let Some(sess) = self.sessions.get(&peer_fp) {
            if let KvmReliableEvent::Key {
                scancode, pressed, ..
            } = &mut event
            {
                let mapped =
                    self.mod_mapper
                        .map_key(*scancode, *pressed, &self.store.config.keyboard);
                *scancode = mapped;
                self.modifier_guard.observe_key(mapped, *pressed);
            }
            let _ = sess.send_control(&Envelope::Kvm(event)).await;
        }
    }

    async fn send_notification_envelope(&self, app_name: String, title: String, body: String) {
        let env = Envelope::Notification {
            id: Uuid::new_v4(),
            app_name,
            title,
            body,
            timestamp_ms: now_millis(),
        };
        for (fp, sess) in &self.sessions {
            let allowed = self
                .store
                .peer(fp)
                .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
            if allowed {
                let _ = sess.send_control(&env).await;
            }
        }
    }

    async fn send_drop_text(&mut self, target_peer: Option<CertFingerprint>, text: String) {
        let id = Uuid::new_v4();
        let timestamp_ms = now_millis();
        let item = DropItem {
            id,
            from_name: self.store.config.device_name.clone(),
            text: text.clone(),
            timestamp_ms,
            from_local: true,
        };
        if let Err(err) = self.drop_room.insert(item) {
            let _ = self.ev_tx.send(EngineEvent::Error(err.to_string()));
            return;
        }
        let _ = self
            .ev_tx
            .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));

        let env = Envelope::DropEntry {
            id,
            from_name: self.store.config.device_name.clone(),
            text,
            timestamp_ms,
        };
        for (fp, sess) in &self.sessions {
            if let Some(only) = target_peer
                && *fp != only
            {
                continue;
            }
            let allowed = self
                .store
                .peer(fp)
                .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
            if allowed {
                let _ = sess.send_control(&env).await;
            }
        }
    }

    async fn delete_drop_item(&mut self, id: Uuid) {
        if let Ok(true) = self.drop_room.delete(id) {
            let _ = self
                .ev_tx
                .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));
            let env = Envelope::DropDelete { id };
            for (fp, sess) in &self.sessions {
                let allowed = self
                    .store
                    .peer(fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed {
                    let _ = sess.send_control(&env).await;
                }
            }
        }
    }

    async fn broadcast_discovery(&self) {
        if let Some(sock) = &self.discovery
            && let Ok(qaddr) = self.endpoint.local_addr()
        {
            let ann = DiscoveryAnnouncement {
                device_id: self.identity.device_id(),
                device_name: self.store.config.device_name.clone(),
                os: current_peer_os(),
                quic_port: qaddr.port(),
                fingerprint: self.identity.fingerprint(),
            };
            let target = SocketAddr::new(
                IpAddr::V4(Ipv4Addr::BROADCAST),
                self.store.config.discovery_port,
            );
            let _ = sock.send_to(&ann, target).await;
        }
    }

    async fn handle_internal(&mut self, event: InternalEvent) {
        match event {
            InternalEvent::AcceptedPinned(Ok(sess)) => self.attach_session(sess, None),
            InternalEvent::AcceptedPinned(Err(err)) => {
                tracing::debug!("pinned accept error: {err}");
            }
            InternalEvent::SessionClosed { peer_fp } => {
                self.sessions.remove(&peer_fp);
                self.mod_mapper.clear();
                if let Some(release) = self.modifier_guard.release_all_event() {
                    let _ = self.ev_tx.send(EngineEvent::KvmReceived {
                        peer_fp,
                        event: release,
                    });
                }
                let _ = self.ev_tx.send(EngineEvent::SessionDisconnected(peer_fp));
            }
            InternalEvent::DatagramInbound { peer_fp, dgram } => {
                if self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Kvm))
                {
                    let filter = self.datagram_filter.entry(peer_fp).or_default();
                    if let Some((dx, dy)) = filter.apply(&dgram) {
                        let _ =
                            self.ev_tx
                                .send(EngineEvent::KvmPointerReceived { peer_fp, dx, dy });
                    }
                }
            }
            InternalEvent::SessionInbound { peer_fp, envelope } => {
                self.dispatch_inbound_envelope(peer_fp, envelope).await;
            }
            InternalEvent::FileReceived(Ok((transfer_id, peer_fp, dest_path))) => {
                let _ = self.ev_tx.send(EngineEvent::FileTransferCompleted {
                    transfer_id,
                    peer_fp,
                    dest_path,
                });
            }
            InternalEvent::FileReceived(Err(err)) => {
                let _ = self.ev_tx.send(EngineEvent::Error(err));
            }
        }
    }

    async fn dispatch_inbound_envelope(&mut self, peer_fp: CertFingerprint, env: Envelope) {
        match env {
            Envelope::ClipText {
                blake3_hash, text, ..
            } => {
                let allowed = self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed
                    && self.clipboard.accept_inbound_text(blake3_hash, &text)
                    && let Some(entry) = self.clipboard.history().front().cloned()
                {
                    let _ = self.ev_tx.send(EngineEvent::ClipboardUpdated(entry));
                }
            }
            Envelope::Kvm(event) => {
                let allowed = self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Kvm));
                if allowed {
                    let _ = self.ev_tx.send(EngineEvent::KvmReceived { peer_fp, event });
                }
            }
            Envelope::FileOffer {
                transfer_id, files, ..
            } => {
                self.handle_incoming_file_offer(peer_fp, transfer_id, files)
                    .await;
            }
            Envelope::FileDecision {
                transfer_id,
                accepted,
            } => self.handle_file_decision(transfer_id, accepted),
            Envelope::Notification {
                id,
                app_name,
                title,
                body,
                timestamp_ms,
            } => {
                self.handle_inbound_notification(peer_fp, id, app_name, title, body, timestamp_ms);
            }
            Envelope::DropEntry {
                id,
                from_name,
                text,
                timestamp_ms,
            } => {
                self.handle_inbound_drop(peer_fp, id, from_name, text, timestamp_ms);
            }
            Envelope::DropDelete { id } => {
                let allowed = self
                    .store
                    .peer(&peer_fp)
                    .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
                if allowed && self.drop_room.delete(id).unwrap_or(false) {
                    let _ = self
                        .ev_tx
                        .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));
                }
            }
            _ => {}
        }
    }

    fn handle_inbound_notification(
        &self,
        peer_fp: CertFingerprint,
        id: Uuid,
        app_name: String,
        title: String,
        body: String,
        timestamp_ms: u64,
    ) {
        let Some(peer) = self.store.peer(&peer_fp).cloned() else {
            return;
        };
        if !peer.granted_caps.contains(Capability::Clipboard) {
            return;
        }
        let delivery = evaluate_notification(
            &app_name,
            &self.store.config.notif_rules,
            self.store.config.quiet_hours,
            current_minute_of_day(),
        );
        if delivery == NotifDelivery::DropHidden {
            return;
        }
        let otp = extract_otp(&format!("{title} {body}"));
        let _ = self
            .ev_tx
            .send(EngineEvent::NotificationReceived(MirroredNotification {
                id,
                from_peer: peer_fp,
                from_device: peer.device_name,
                app_name,
                title,
                body,
                otp,
                timestamp_ms,
                quiet: delivery == NotifDelivery::QuietFeedOnly,
            }));
    }

    fn handle_inbound_drop(
        &mut self,
        peer_fp: CertFingerprint,
        id: Uuid,
        from_name: String,
        text: String,
        timestamp_ms: u64,
    ) {
        let allowed = self
            .store
            .peer(&peer_fp)
            .is_some_and(|p| p.granted_caps.contains(Capability::Clipboard));
        if allowed
            && self
                .drop_room
                .insert(DropItem {
                    id,
                    from_name,
                    text,
                    timestamp_ms,
                    from_local: false,
                })
                .unwrap_or(false)
        {
            let _ = self
                .ev_tx
                .send(EngineEvent::DropUpdated(self.drop_room.items().to_vec()));
        }
    }

    async fn handle_incoming_file_offer(
        &mut self,
        peer_fp: CertFingerprint,
        transfer_id: Uuid,
        files: Vec<FileEntryMeta>,
    ) {
        let Some(peer) = self.store.peer(&peer_fp).cloned() else {
            return;
        };
        let decision = evaluate_incoming_offer(
            peer.granted_caps,
            peer.auto_accept_files,
            self.store.config.auto_accept_cap_bytes,
            &files,
        );
        match decision {
            Err(_) => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess
                        .send_control(&Envelope::FileDecision {
                            transfer_id,
                            accepted: false,
                        })
                        .await;
                }
            }
            Ok(OfferDisposition::AutoAccept) => {
                self.accept_and_spawn_receives(peer_fp, transfer_id, files)
                    .await;
            }
            Ok(OfferDisposition::PromptUser) => {
                let total_bytes = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.size));
                let offer = PendingFileOffer {
                    transfer_id,
                    from_peer: peer_fp,
                    from_name: peer.device_name,
                    files,
                    total_bytes,
                };
                self.pending_incoming.insert(transfer_id, offer.clone());
                let _ = self.ev_tx.send(EngineEvent::IncomingFileOffer(offer));
            }
        }
    }

    async fn respond_file_offer(
        &mut self,
        transfer_id: Uuid,
        accept: bool,
        always_auto_accept: bool,
    ) {
        let Some(offer) = self.pending_incoming.remove(&transfer_id) else {
            return;
        };
        if accept
            && always_auto_accept
            && let Some(peer) = self.store.peer_mut(&offer.from_peer)
        {
            peer.auto_accept_files = true;
            let _ = self.store.save();
            let _ = self
                .ev_tx
                .send(EngineEvent::PeersUpdated(self.store.peers()));
        }
        if accept {
            self.accept_and_spawn_receives(offer.from_peer, transfer_id, offer.files)
                .await;
        } else if let Some(sess) = self.sessions.get(&offer.from_peer) {
            let _ = sess
                .send_control(&Envelope::FileDecision {
                    transfer_id,
                    accepted: false,
                })
                .await;
        }
    }

    async fn accept_and_spawn_receives(
        &mut self,
        peer_fp: CertFingerprint,
        transfer_id: Uuid,
        files: Vec<FileEntryMeta>,
    ) {
        let Some(sess) = self.sessions.get(&peer_fp).cloned() else {
            return;
        };
        let Ok(sandbox) = ReceiveSandbox::new(&self.store.config.receive_dir) else {
            let _ = self
                .ev_tx
                .send(EngineEvent::Error("Cannot access receive folder".into()));
            return;
        };

        let conn = sess.connection().clone();
        let int_tx = self.int_tx.clone();
        tokio::spawn(async move {
            for meta in files {
                let res = receive_file_from_connection(
                    &conn,
                    &sandbox,
                    transfer_id,
                    &meta.relative_path,
                    meta.size,
                    meta.blake3_hash,
                )
                .await
                .map(|dest| (transfer_id, peer_fp, dest))
                .map_err(|e| format!("File receive failed: {e}"));
                let _ = int_tx.send(InternalEvent::FileReceived(res));
            }
        });

        let _ = sess
            .send_control(&Envelope::FileDecision {
                transfer_id,
                accepted: true,
            })
            .await;
    }

    async fn start_send_files(
        &mut self,
        peer_fp: CertFingerprint,
        paths: Vec<PathBuf>,
        shelf_only: bool,
    ) {
        let Some(sess) = self.sessions.get(&peer_fp).cloned() else {
            let _ = self
                .ev_tx
                .send(EngineEvent::Error("Peer is not connected".into()));
            return;
        };
        let mut files = Vec::new();
        let mut valid_paths = Vec::new();
        for path in paths {
            if let Ok(bytes) = tokio::fs::read(&path).await {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                files.push(FileEntryMeta {
                    relative_path: file_name,
                    size: bytes.len() as u64,
                    blake3_hash: *blake3::hash(&bytes).as_bytes(),
                });
                valid_paths.push(path);
            }
        }
        if files.is_empty() {
            return;
        }
        let transfer_id = Uuid::new_v4();
        let total_bytes = files.iter().fold(0u64, |acc, f| acc.saturating_add(f.size));
        let first_name = files[0].relative_path.clone();
        self.pending_outgoing.insert(
            transfer_id,
            PendingOutgoing {
                peer_fp,
                paths: valid_paths,
                files: files.clone(),
            },
        );
        let _ = self
            .ev_tx
            .send(EngineEvent::TransferUpdated(TransferRecord {
                transfer_id,
                peer_fp,
                file_name: first_name,
                total_bytes,
                outgoing: true,
                status: TransferStatus::PendingApproval,
            }));
        let _ = sess
            .send_control(&Envelope::FileOffer {
                transfer_id,
                files,
                shelf_only,
            })
            .await;
    }

    fn handle_file_decision(&mut self, transfer_id: Uuid, accepted: bool) {
        let Some(pending) = self.pending_outgoing.remove(&transfer_id) else {
            return;
        };
        let first_name = pending
            .files
            .first()
            .map_or_else(|| "file".to_string(), |f| f.relative_path.clone());
        let total_bytes = pending
            .files
            .iter()
            .fold(0u64, |acc, f| acc.saturating_add(f.size));
        if !accepted {
            let _ = self
                .ev_tx
                .send(EngineEvent::TransferUpdated(TransferRecord {
                    transfer_id,
                    peer_fp: pending.peer_fp,
                    file_name: first_name,
                    total_bytes,
                    outgoing: true,
                    status: TransferStatus::Declined,
                }));
            return;
        }
        let Some(sess) = self.sessions.get(&pending.peer_fp).cloned() else {
            return;
        };
        let conn = sess.connection().clone();
        let ev_tx = self.ev_tx.clone();
        tokio::spawn(async move {
            for path in pending.paths {
                if let Err(err) = send_file_over_connection(&conn, transfer_id, &path, 4).await {
                    let _ = ev_tx.send(EngineEvent::TransferUpdated(TransferRecord {
                        transfer_id,
                        peer_fp: pending.peer_fp,
                        file_name: first_name.clone(),
                        total_bytes,
                        outgoing: true,
                        status: TransferStatus::Failed(err.to_string()),
                    }));
                    return;
                }
            }
            let _ = ev_tx.send(EngineEvent::TransferUpdated(TransferRecord {
                transfer_id,
                peer_fp: pending.peer_fp,
                file_name: first_name,
                total_bytes,
                outgoing: true,
                status: TransferStatus::Completed(PathBuf::new()),
            }));
        });
    }

    fn record_paired_peer(
        &mut self,
        fp: CertFingerprint,
        addr: Option<SocketAddr>,
        granted_caps: CapabilitySet,
    ) {
        let existing = self.store.peer(&fp).cloned();
        let peer = PairedPeer {
            fingerprint: fp,
            device_id: fp.device_id(),
            device_name: existing
                .as_ref()
                .map_or_else(|| fp.device_id(), |p| p.device_name.clone()),
            os: existing.as_ref().map_or(PeerOs::Linux, |p| p.os),
            last_addr: addr.or_else(|| existing.and_then(|p| p.last_addr)),
            granted_caps,
            auto_accept_files: false,
        };
        self.store.upsert_peer(peer.clone());
        let _ = self.store.save();
        let _ = self.ev_tx.send(EngineEvent::PeerPaired(peer));
        let _ = self
            .ev_tx
            .send(EngineEvent::PeersUpdated(self.store.peers()));
    }

    fn attach_session(&mut self, session: QuicPeerSession, expected_fp: Option<CertFingerprint>) {
        let fp = expected_fp.unwrap_or(session.info().peer_fingerprint);
        let sess = Arc::new(session);
        self.sessions.insert(fp, Arc::clone(&sess));
        let _ = self.ev_tx.send(EngineEvent::SessionConnected(fp));

        let ctrl_sess = Arc::clone(&sess);
        let ctrl_tx = self.int_tx.clone();
        tokio::spawn(async move {
            loop {
                if let Ok(envelope) = ctrl_sess.recv_control().await {
                    let _ = ctrl_tx.send(InternalEvent::SessionInbound {
                        peer_fp: fp,
                        envelope,
                    });
                } else {
                    let _ = ctrl_tx.send(InternalEvent::SessionClosed { peer_fp: fp });
                    break;
                }
            }
        });

        let dg_sess = Arc::clone(&sess);
        let dg_tx = self.int_tx.clone();
        tokio::spawn(async move {
            while let Ok(dgram) = dg_sess.recv_datagram().await {
                let _ = dg_tx.send(InternalEvent::DatagramInbound { peer_fp: fp, dgram });
            }
        });
    }
}

async fn recv_discovery(
    sock: Option<&DiscoverySocket>,
) -> std::io::Result<(DiscoveryAnnouncement, SocketAddr)> {
    match sock {
        Some(s) => s
            .recv_from()
            .await
            .map_err(|e| std::io::Error::other(e.to_string())),
        None => std::future::pending().await,
    }
}

fn build_pair_qr(identity: &DeviceIdentity, endpoint: &KonnextEndpoint, sas: &str) -> String {
    let addr = endpoint
        .local_addr()
        .unwrap_or_else(|_| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 47900));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    PairQrPayload {
        version: PROTOCOL_VERSION,
        device_id: identity.device_id(),
        fingerprint: identity.fingerprint(),
        addr,
        sas_code: sas.to_string(),
        expires_unix_secs: now + 300,
    }
    .to_uri()
}

const fn current_peer_os() -> PeerOs {
    #[cfg(target_os = "windows")]
    {
        PeerOs::Windows
    }
    #[cfg(target_os = "macos")]
    {
        PeerOs::MacOs
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PeerOs::Linux
    }
}

#[must_use]
pub fn now_millis() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    u64::try_from(millis).unwrap_or(u64::MAX)
}

#[must_use]
pub fn default_dock_edge_cycle(current: ScreenEdge) -> ScreenEdge {
    match current {
        ScreenEdge::Left => ScreenEdge::Right,
        ScreenEdge::Right => ScreenEdge::Top,
        ScreenEdge::Top => ScreenEdge::Bottom,
        ScreenEdge::Bottom => ScreenEdge::Left,
    }
}
