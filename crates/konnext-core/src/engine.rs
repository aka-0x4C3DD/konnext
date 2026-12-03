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
use konnext_proto::drive::{DriveConflictNotice, MountEndpointInfo, MountProtocol};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::media::{
    CameraDeviceInfo, CameraFrameMeta, CameraStreamControl, MixerAppEntry, MixerUpdateCommand,
    MprisControlCommand, MprisNowPlaying,
};
use konnext_proto::message::{
    Envelope, FileEntryMeta, KvmDatagram, KvmReliableEvent, PeerOs, ScreenEdge,
};
use konnext_proto::pairing::{PairQrPayload, generate_sas_code};
use konnext_proto::screen::{
    AnnotationAction, AppWindowInfo, MoveWindowCommand, ScreenStreamStart, VirtualDisplayConfig,
};
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet, PROTOCOL_VERSION};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::av_pty::TerminalClient;
use crate::clipboard::{ClipboardEntry, ClipboardTracker};
use crate::drive::{DriveFolderSummary, DriveManager};
use crate::drop_room::{DropItem, DropRoom};
use crate::engine_phase2::{DriveOp, EnginePhase2, LocalDisplayOp};
use crate::error::CoreError;
use crate::kvm::{
    DatagramSequenceFilter, LayoutMap, ModifierGuard, MonitorRect, PeerDockPlacement,
};
use crate::modmap::StatefulModifierMapper;
use crate::notifications::{
    MirroredNotification, NotifDelivery, current_minute_of_day, evaluate_notification,
};
use crate::otp::extract_otp;
use crate::screen_apps::ReceivedFrame;
use crate::shelf::{
    OfferDisposition, PendingFileOffer, TransferRecord, TransferStatus, evaluate_incoming_offer,
};
use crate::store::{AllowIncomingTerminal, AppConfig, CoreStore, PairedPeer};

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
    pub allow_incoming_terminal: bool,
    pub peers: Vec<PairedPeer>,
    pub local_monitors: Vec<MonitorInfo>,
    pub drop_items: Vec<DropItem>,
    pub drive_folders: Vec<DriveFolderSummary>,
    pub drive_conflicts: Vec<DriveConflictNotice>,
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
    SetAllowIncomingTerminal(bool),
    TerminateHostedTerminals,
    TerminalOpen {
        peer_fp: CertFingerprint,
        cols: u16,
        rows: u16,
    },
    TerminalInput {
        session_id: Uuid,
        bytes: Vec<u8>,
    },
    TerminalResize {
        session_id: Uuid,
        cols: u16,
        rows: u16,
    },
    TerminalClose {
        session_id: Uuid,
    },
    DriveAddFolder {
        path: PathBuf,
        name: String,
        read_only: bool,
    },
    DriveMirrorFolder {
        meta: konnext_proto::drive::DriveFolderMeta,
        path: PathBuf,
    },
    DriveRemoveFolder {
        folder_id: Uuid,
    },
    DriveSetReadOnly {
        folder_id: Uuid,
        read_only: bool,
    },
    DriveDismissConflict {
        folder_id: Uuid,
        conflict_copy_path: String,
    },
    DriveRescan,
    DriveSyncPeer {
        peer_fp: CertFingerprint,
    },
    MountStartHost {
        folder_id: Uuid,
        protocol: MountProtocol,
        read_only: bool,
    },
    MountStopHost,
    MountExpectOffer {
        peer_fp: CertFingerprint,
    },
    ScreenStartMirror {
        peer_fp: CertFingerprint,
        start: ScreenStreamStart,
    },
    ScreenStopMirror {
        peer_fp: CertFingerprint,
        stream_id: Uuid,
    },
    ScreenAnnotate {
        peer_fp: CertFingerprint,
        stream_id: Uuid,
        action: AnnotationAction,
    },
    ShareApplyVirtualDisplay(VirtualDisplayConfig),
    ShareRemoveVirtualDisplay(u8),
    ShareSetExtended(bool),
    ShareStartMonitor {
        peer_fp: CertFingerprint,
        monitor_id: u32,
    },
    ShareStopMonitor {
        peer_fp: CertFingerprint,
    },
    AppsRequestWindows {
        peer_fp: CertFingerprint,
    },
    AppsMoveWindow {
        peer_fp: CertFingerprint,
        cmd: MoveWindowCommand,
    },
    AudioSetStream {
        peer_fp: CertFingerprint,
        is_output: bool,
        enabled: bool,
        device_id: Option<String>,
    },
    AudioRemoteMixer {
        peer_fp: CertFingerprint,
        cmd: MixerUpdateCommand,
    },
    AudioRemoteMpris {
        peer_fp: CertFingerprint,
        cmd: MprisControlCommand,
    },
    CameraRequestRemote {
        peer_fp: CertFingerprint,
        control: CameraStreamControl,
    },
    GamepadSendDatagram {
        peer_fp: CertFingerprint,
        dgram: KvmDatagram,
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
    DriveStateUpdated {
        folders: Vec<DriveFolderSummary>,
        conflicts: Vec<DriveConflictNotice>,
    },
    MountHostChanged {
        port: Option<u16>,
        token: Option<String>,
        error: Option<String>,
    },
    MountOfferReceived {
        peer_fp: CertFingerprint,
        endpoint: MountEndpointInfo,
    },
    MountOfferRevoked {
        peer_fp: CertFingerprint,
    },
    ScreenFrameReceived(ReceivedFrame),
    ScreenAnnotationReceived(AnnotationAction),
    AppWindowsReceived {
        peer_fp: CertFingerprint,
        windows: Vec<AppWindowInfo>,
    },
    AudioMixerReceived(Vec<MixerAppEntry>),
    NowPlayingReceived(MprisNowPlaying),
    CameraDevicesReceived(Vec<CameraDeviceInfo>),
    CameraFrameReceived {
        meta: CameraFrameMeta,
        payload: Vec<u8>,
    },
    TerminalUpdated {
        allow_incoming: bool,
        hosted_count: usize,
        client: TerminalClient,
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

pub(crate) enum InternalEvent {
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
    DriveSyncFinished {
        peer_fp: CertFingerprint,
        result: Result<(), String>,
    },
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
    phase2: EnginePhase2,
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
        let device_id = identity.device_id();
        let drive_mgr =
            DriveManager::load_or_init(&config_dir, &device_id, &store.config.device_name)
                .map_err(|e| CoreError::Io(std::io::Error::other(e.to_string())))?;
        let allow_term = store.config.allow_incoming_terminal.is_enabled();
        let phase2 = EnginePhase2::new(drive_mgr, allow_term);
        let (drive_folders, drive_conflicts) = phase2.drive_snapshot();
        let quic_addr = endpoint.local_addr()?;
        let local_monitors = enumerate_monitors();
        let primary_rect = primary_monitor_rect(&local_monitors);

        let snapshot = EngineSnapshot {
            identity_fp: identity.fingerprint(),
            device_id,
            quic_addr,
            config_dir,
            config: store.config.clone(),
            allow_incoming_terminal: phase2.terminal_host.allow_incoming(),
            peers: store.peers(),
            local_monitors,
            drop_items: drop_room.items().to_vec(),
            drive_folders,
            drive_conflicts,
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
            phase2,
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
                self.phase2.on_peer_disconnected(peer_fp).await;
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
            EngineCommand::ForgetPeer { peer_fp } => self.forget_peer(peer_fp).await,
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
                let allow_term = new_cfg.allow_incoming_terminal.is_enabled();
                self.store.config = new_cfg;
                let _ = self.store.save();
                self.phase2.terminal_host.set_allow_incoming(allow_term);
                self.phase2.emit_terminal_state(&self.ev_tx);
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
            other => self.handle_phase2_command(other).await,
        }
    }

    async fn handle_phase2_command(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::SetAllowIncomingTerminal(on) => {
                self.store.config.allow_incoming_terminal = AllowIncomingTerminal(on);
                let _ = self.store.save();
                self.phase2.terminal_host.set_allow_incoming(on);
                self.phase2.emit_terminal_state(&self.ev_tx);
            }
            EngineCommand::TerminateHostedTerminals => {
                self.phase2.terminal_host.close_all();
                self.phase2.emit_terminal_state(&self.ev_tx);
            }
            EngineCommand::TerminalOpen {
                peer_fp,
                cols,
                rows,
            } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .terminal_open(peer_fp, cols, rows, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::TerminalInput { session_id, bytes } => {
                self.phase2
                    .terminal_input(session_id, &bytes, &self.sessions, &self.ev_tx)
                    .await;
            }
            EngineCommand::TerminalResize {
                session_id,
                cols,
                rows,
            } => {
                self.phase2
                    .terminal_resize(session_id, cols, rows, &self.sessions, &self.ev_tx)
                    .await;
            }
            EngineCommand::TerminalClose { session_id } => {
                self.phase2
                    .terminal_close(session_id, &self.sessions, &self.ev_tx)
                    .await;
            }
            other => self.handle_phase2_storage_media(other).await,
        }
    }

    async fn handle_phase2_storage_media(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::DriveAddFolder {
                path,
                name,
                read_only,
            } => {
                self.phase2
                    .drive_mutate(
                        DriveOp::Add {
                            path,
                            name,
                            read_only,
                        },
                        &self.ev_tx,
                    )
                    .await;
            }
            EngineCommand::DriveMirrorFolder { meta, path } => {
                self.phase2
                    .drive_mutate(DriveOp::Mirror { meta, path }, &self.ev_tx)
                    .await;
            }
            EngineCommand::DriveRemoveFolder { folder_id } => {
                self.phase2
                    .drive_mutate(DriveOp::Remove(folder_id), &self.ev_tx)
                    .await;
            }
            EngineCommand::DriveSetReadOnly {
                folder_id,
                read_only,
            } => {
                self.phase2
                    .drive_mutate(DriveOp::SetReadOnly(folder_id, read_only), &self.ev_tx)
                    .await;
            }
            EngineCommand::DriveDismissConflict {
                folder_id,
                conflict_copy_path,
            } => {
                self.phase2
                    .drive_mutate(
                        DriveOp::DismissConflict(folder_id, conflict_copy_path),
                        &self.ev_tx,
                    )
                    .await;
            }
            EngineCommand::DriveRescan => {
                self.phase2.drive_mutate(DriveOp::Rescan, &self.ev_tx).await;
            }
            EngineCommand::DriveSyncPeer { peer_fp } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                let paired = self.store.pinned_fingerprint_set();
                let granted = self
                    .store
                    .peer(&peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
                self.phase2.drive_sync_peer(
                    peer_fp,
                    &paired,
                    granted,
                    sess,
                    &self.int_tx,
                    &self.ev_tx,
                );
            }
            other => self.handle_phase2_mount(other).await,
        }
    }

    async fn handle_phase2_mount(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::MountStartHost {
                folder_id,
                protocol,
                read_only,
            } => {
                let lo = self
                    .endpoint
                    .local_addr()
                    .is_ok_and(|a| a.ip().is_loopback());
                self.phase2
                    .mount_start_host(
                        folder_id,
                        protocol,
                        read_only,
                        lo,
                        &self.sessions,
                        &self.ev_tx,
                    )
                    .await;
            }
            EngineCommand::MountStopHost => {
                self.phase2
                    .mount_stop_host(&self.sessions, &self.ev_tx)
                    .await;
            }
            EngineCommand::MountExpectOffer { peer_fp } => {
                let paired = self.store.pinned_fingerprint_set();
                let _ = self.phase2.mount_registry.expect_offer_from(
                    &paired,
                    peer_fp,
                    std::time::Instant::now(),
                );
            }
            other => self.handle_phase2_av_screen(other).await,
        }
    }

    async fn handle_phase2_av_screen(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::ScreenStartMirror { peer_fp, start } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .screen_start_mirror(peer_fp, start, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::ScreenStopMirror { peer_fp, stream_id } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .screen_stop_mirror(peer_fp, stream_id, sess.as_ref())
                    .await;
            }
            EngineCommand::ScreenAnnotate {
                peer_fp,
                stream_id,
                action,
            } => {
                EnginePhase2::screen_annotate(peer_fp, stream_id, action, &self.sessions).await;
            }
            EngineCommand::ShareApplyVirtualDisplay(cfg) => {
                self.phase2
                    .apply_local_virtual_display(LocalDisplayOp::Apply(cfg), &self.ev_tx)
                    .await;
            }
            EngineCommand::ShareRemoveVirtualDisplay(id) => {
                self.phase2
                    .apply_local_virtual_display(LocalDisplayOp::Remove(id), &self.ev_tx)
                    .await;
            }
            EngineCommand::ShareSetExtended(on) => {
                self.phase2
                    .apply_local_virtual_display(LocalDisplayOp::SetExtended(on), &self.ev_tx)
                    .await;
            }
            EngineCommand::ShareStartMonitor {
                peer_fp,
                monitor_id,
            } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                let granted = self
                    .store
                    .peer(&peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
                self.phase2
                    .share_start_monitor(peer_fp, monitor_id, granted, sess, &self.ev_tx);
            }
            EngineCommand::ShareStopMonitor { peer_fp } => {
                self.phase2.share_stop_monitor(peer_fp);
            }
            EngineCommand::AppsRequestWindows { peer_fp } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .apps_request(peer_fp, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::AppsMoveWindow { peer_fp, cmd } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .apps_move(peer_fp, cmd, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            other => self.handle_phase2_media(other).await,
        }
    }

    async fn handle_phase2_media(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::AudioSetStream {
                peer_fp,
                is_output,
                enabled,
                device_id,
            } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .audio_set_stream(is_output, enabled, device_id, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::AudioRemoteMixer { peer_fp, cmd } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::MixerUpdate(cmd)).await;
                }
            }
            EngineCommand::AudioRemoteMpris { peer_fp, cmd } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_control(&Envelope::MprisControl(cmd)).await;
                }
            }
            EngineCommand::CameraRequestRemote { peer_fp, control } => {
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .camera_request_remote(peer_fp, control, sess.as_ref(), &self.ev_tx)
                    .await;
            }
            EngineCommand::GamepadSendDatagram { peer_fp, dgram } => {
                if let Some(sess) = self.sessions.get(&peer_fp) {
                    let _ = sess.send_datagram(&dgram);
                }
            }
            _ => {}
        }
    }

    async fn forget_peer(&mut self, peer_fp: CertFingerprint) {
        self.sessions.remove(&peer_fp);
        self.phase2.on_peer_disconnected(peer_fp).await;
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
        self.phase2
            .on_peer_caps_updated(peer_fp, caps, &self.ev_tx)
            .await;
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
                self.phase2.on_peer_disconnected(peer_fp).await;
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
                let granted = self
                    .store
                    .peer(&peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
                if granted.contains(Capability::Kvm) {
                    let filter = self.datagram_filter.entry(peer_fp).or_default();
                    if let Some((dx, dy)) = filter.apply(&dgram) {
                        let _ =
                            self.ev_tx
                                .send(EngineEvent::KvmPointerReceived { peer_fp, dx, dy });
                    }
                    self.phase2
                        .handle_gamepad_datagram(peer_fp, granted, &dgram);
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
            InternalEvent::DriveSyncFinished { peer_fp, result } => {
                self.phase2
                    .on_drive_sync_finished(peer_fp, result, &self.ev_tx);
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
            } => self.handle_file_decision(peer_fp, transfer_id, accepted),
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
            other => {
                let granted = self
                    .store
                    .peer(&peer_fp)
                    .map_or_else(CapabilitySet::empty, |p| p.granted_caps);
                let paired_set = self.store.pinned_fingerprint_set();
                let sess = self.sessions.get(&peer_fp).cloned();
                self.phase2
                    .dispatch_inbound(
                        peer_fp,
                        granted,
                        &paired_set,
                        other,
                        sess,
                        &self.int_tx,
                        &self.ev_tx,
                    )
                    .await;
            }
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

    fn handle_file_decision(
        &mut self,
        peer_fp: CertFingerprint,
        transfer_id: Uuid,
        accepted: bool,
    ) {
        let Some(pending) = self.pending_outgoing.remove(&transfer_id) else {
            if !accepted {
                self.phase2.forward_drive_refusal(peer_fp, transfer_id);
            }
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
