use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use konnext_net::discovery::local_lan_ips;
use konnext_net::mount_servers::{
    MountServerConfig, MountToken, SftpServer, SftpServerHandle, WebDavServer, WebDavServerHandle,
};
use konnext_net::quic::QuicPeerSession;
use konnext_platform::audio_media::{
    AudioCapture, AudioPlayback, apply_mixer_update, control_now_playing,
    default_input_stream_config, list_mixer_apps,
};
use konnext_platform::camera_gamepad::{
    CameraCapture, CaptureRequest, GAMEPAD_IDLE_RELEASE_TIMEOUT, PixelFormat,
    VirtualGamepadSession, enumerate_cameras,
};
use konnext_platform::shared_root::SharedRoot;
use konnext_platform::video_codec::{VideoDecoder, negotiate_stream_codec};
use konnext_platform::virtual_display::VirtualDisplayManager;
use konnext_proto::drive::{
    DriveConflictNotice, DriveFolderMeta, MountEndpointInfo, MountOffer, MountProtocol,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::{
    AudioStreamConfig, CameraFrameMeta, CameraStreamControl, StreamPlaybackMode, VideoCodec,
    VideoKeyframeRequest, VideoStreamConfig,
};
use konnext_proto::message::{Envelope, KvmDatagram};
use konnext_proto::screen::{
    AnnotationAction, FrameFormat, LaserAnnotationEvent, MoveWindowCommand, ScreenSource,
    ScreenStreamStart, ScreenStreamStop, VirtualDisplayConfig,
};
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::av_pty::{
    AudioInbound, CameraHost, CameraInbound, GamepadHost, TerminalClient, TerminalHost,
    authorize_request, read_camera_uni_payload, send_camera_frame,
};
use crate::drive::{DriveFolderSummary, DriveManager};
use crate::drive_sync::{
    MountRegistry, SharedDrive, authorize as authorize_drive, serve_single_request, sync_with_peer,
};
use crate::engine::{EngineEvent, InternalEvent, PeerSession, now_millis};
use crate::screen_apps::{
    CaptureBackend, HostOutcome, ScreenHost, ViewerSessions, read_frame_payload,
    read_stream_header, read_video_frame_payload, run_capture_stream, run_video_capture_stream,
};

enum HostedMount {
    WebDav {
        offer_id: Uuid,
        handle: WebDavServerHandle,
    },
    Sftp {
        offer_id: Uuid,
        handle: SftpServerHandle,
    },
    #[cfg(target_os = "linux")]
    Fuse {
        offer_id: Uuid,
        guard: konnext_platform::mount_fs::MountGuard,
    },
}

type VideoHostEntry = (
    CertFingerprint,
    VideoCodec,
    watch::Sender<bool>,
    watch::Sender<StreamPlaybackMode>,
    mpsc::UnboundedSender<VideoKeyframeRequest>,
);

pub(crate) struct EnginePhase2 {
    pub(crate) drive: SharedDrive,
    drive_sync_inboxes: HashMap<CertFingerprint, mpsc::Sender<Envelope>>,
    pending_drive_resync: HashSet<CertFingerprint>,
    peer_granted_to_us: HashMap<CertFingerprint, CapabilitySet>,
    pub(crate) mount_registry: MountRegistry,
    hosted_mount: Option<HostedMount>,
    pub(crate) terminal_host: TerminalHost,
    pub(crate) terminal_client: TerminalClient,
    screen_hosts: HashMap<CertFingerprint, ScreenHost>,
    stream_stops: HashMap<Uuid, watch::Sender<bool>>,
    video_hosts: HashMap<Uuid, VideoHostEntry>,
    shared_monitor_stops: HashMap<CertFingerprint, (Uuid, watch::Sender<bool>)>,
    viewer_sessions: HashMap<CertFingerprint, Arc<Mutex<ViewerSessions>>>,
    viewer_readers: HashMap<Uuid, watch::Sender<bool>>,
    local_displays: Option<VirtualDisplayManager>,
    audio_inbound: AudioInbound,
    audio_playbacks: HashMap<(CertFingerprint, Uuid), AudioPlayback>,
    audio_captures: HashMap<bool, (Uuid, AudioCapture, watch::Sender<bool>)>,
    camera_host: CameraHost,
    camera_stops: HashMap<(CertFingerprint, Uuid), watch::Sender<bool>>,
    camera_inbound: Arc<Mutex<CameraInbound>>,
    gamepad_host: GamepadHost,
    gamepad_session: VirtualGamepadSession,
}

impl EnginePhase2 {
    pub(crate) fn new(drive: DriveManager, allow_incoming_terminal: bool) -> Self {
        let terminal_host = TerminalHost::new();
        terminal_host.set_allow_incoming(allow_incoming_terminal);
        Self {
            drive: Arc::new(Mutex::new(drive)),
            drive_sync_inboxes: HashMap::new(),
            pending_drive_resync: HashSet::new(),
            peer_granted_to_us: HashMap::new(),
            mount_registry: MountRegistry::default(),
            hosted_mount: None,
            terminal_host,
            terminal_client: TerminalClient::new(),
            screen_hosts: HashMap::new(),
            stream_stops: HashMap::new(),
            video_hosts: HashMap::new(),
            shared_monitor_stops: HashMap::new(),
            viewer_sessions: HashMap::new(),
            viewer_readers: HashMap::new(),
            local_displays: None,
            audio_inbound: AudioInbound::new(),
            audio_playbacks: HashMap::new(),
            audio_captures: HashMap::new(),
            camera_host: CameraHost::new(),
            camera_stops: HashMap::new(),
            camera_inbound: Arc::new(Mutex::new(CameraInbound::new())),
            gamepad_host: GamepadHost::new(),
            gamepad_session: VirtualGamepadSession::new(GAMEPAD_IDLE_RELEASE_TIMEOUT),
        }
    }

    pub(crate) fn drive_snapshot(&self) -> (Vec<DriveFolderSummary>, Vec<DriveConflictNotice>) {
        let guard = self.drive.lock().unwrap_or_else(PoisonError::into_inner);
        (guard.summaries(), guard.conflicts().to_vec())
    }

    pub(crate) fn emit_terminal_state(&self, ev_tx: &mpsc::UnboundedSender<EngineEvent>) {
        let _ = ev_tx.send(EngineEvent::TerminalUpdated {
            allow_incoming: self.terminal_host.allow_incoming(),
            hosted_count: self.terminal_host.total_session_count(),
            client: self.terminal_client.clone(),
        });
    }

    pub(crate) fn emit_drive_state(&self, ev_tx: &mpsc::UnboundedSender<EngineEvent>) {
        let (folders, conflicts) = self.drive_snapshot();
        let _ = ev_tx.send(EngineEvent::DriveStateUpdated { folders, conflicts });
    }

    pub(crate) async fn on_peer_caps_updated(
        &mut self,
        peer_fp: CertFingerprint,
        caps: CapabilitySet,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if !caps.contains(Capability::Terminal) {
            self.terminal_host.close_peer(&peer_fp);
            self.emit_terminal_state(ev_tx);
        }
        if !caps.contains(Capability::Screen) {
            self.share_stop_monitor(peer_fp);
            self.stop_video_hosts_for_peer(&peer_fp);
            if let Some(vs) = self.viewer_sessions.remove(&peer_fp) {
                let ids: Vec<Uuid> = vs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .stream_ids();
                for id in ids {
                    if let Some(tx) = self.viewer_readers.remove(&id) {
                        let _ = tx.send(true);
                    }
                }
            }
            if let Some(mut sh) = self.screen_hosts.remove(&peer_fp) {
                for id in sh.revoke_or_disconnect().await {
                    if let Some(tx) = self.stream_stops.remove(&id) {
                        let _ = tx.send(true);
                    }
                }
            }
        }
        if !caps.contains(Capability::Camera) {
            self.camera_host.close_peer(&peer_fp);
            self.camera_stops.retain(|(p, _), tx| {
                let keep = *p != peer_fp;
                if !keep {
                    let _ = tx.send(true);
                }
                keep
            });
        }
        if !caps.contains(Capability::Audio) {
            self.audio_inbound.close_peer(&peer_fp);
            self.audio_playbacks.retain(|(p, _), _| *p != peer_fp);
        }
        if !caps.contains(Capability::Kvm) {
            self.gamepad_host.close_peer(&peer_fp);
            self.gamepad_session.revoke_or_disconnect_peer(&peer_fp);
        }
        if !caps.contains(Capability::Files) {
            self.drive_sync_inboxes.remove(&peer_fp);
        }
    }

    pub(crate) async fn on_peer_disconnected(&mut self, peer_fp: CertFingerprint) {
        self.drive_sync_inboxes.remove(&peer_fp);
        self.pending_drive_resync.remove(&peer_fp);
        self.peer_granted_to_us.remove(&peer_fp);
        self.share_stop_monitor(peer_fp);
        self.stop_video_hosts_for_peer(&peer_fp);
        self.viewer_sessions.remove(&peer_fp);
        self.terminal_host.close_peer(&peer_fp);
        self.audio_inbound.close_peer(&peer_fp);
        self.audio_playbacks.retain(|(p, _), _| *p != peer_fp);
        self.camera_host.close_peer(&peer_fp);
        self.camera_stops.retain(|(p, _), tx| {
            let keep = *p != peer_fp;
            if !keep {
                let _ = tx.send(true);
            }
            keep
        });
        self.camera_inbound
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .close_peer(&peer_fp);
        self.gamepad_host.close_peer(&peer_fp);
        self.gamepad_session.revoke_or_disconnect_peer(&peer_fp);
        if let Some(mut sh) = self.screen_hosts.remove(&peer_fp) {
            for id in sh.revoke_or_disconnect().await {
                if let Some(tx) = self.stream_stops.remove(&id) {
                    let _ = tx.send(true);
                }
            }
        }
    }

    fn stop_video_hosts_for_peer(&mut self, peer_fp: &CertFingerprint) {
        self.video_hosts.retain(|_, (owner, _, stop_tx, _, _)| {
            let keep = owner != peer_fp;
            if !keep {
                let _ = stop_tx.send(true);
            }
            keep
        });
    }

    pub(crate) fn sweep_idle_gamepads(&mut self) -> usize {
        self.gamepad_session.sweep_idle().len()
    }

    pub(crate) fn handle_gamepad_datagram(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        dgram: &KvmDatagram,
    ) {
        if let Ok(Some(valid)) = self.gamepad_host.accept(peer_fp, granted, dgram) {
            let _ = self.gamepad_session.inject(peer_fp, &valid);
        }
    }

    pub(crate) async fn terminal_open(
        &mut self,
        peer_fp: CertFingerprint,
        cols: u16,
        rows: u16,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect to the selected peer before opening a remote terminal.".into(),
            ));
            return;
        };
        let (_, env) = self.terminal_client.open(peer_fp, cols, rows);
        if let Err(err) = sess.send_control(&env).await {
            let _ = ev_tx.send(EngineEvent::Error(format!("Terminal open failed: {err}")));
        }
        self.emit_terminal_state(ev_tx);
    }

    pub(crate) async fn terminal_input(
        &self,
        session_id: Uuid,
        bytes: &[u8],
        sessions: &HashMap<CertFingerprint, PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(peer_fp) = self.terminal_client.session(session_id).map(|s| s.peer) else {
            return;
        };
        let Some(sess) = sessions.get(&peer_fp) else {
            let _ = ev_tx.send(EngineEvent::Error("Terminal peer disconnected.".into()));
            return;
        };
        match self.terminal_client.input(session_id, bytes) {
            Ok(chunks) => {
                for env in chunks {
                    let _ = sess.send_control(&env).await;
                }
            }
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
            }
        }
    }

    pub(crate) async fn terminal_resize(
        &mut self,
        session_id: Uuid,
        cols: u16,
        rows: u16,
        sessions: &HashMap<CertFingerprint, PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(peer_fp) = self.terminal_client.session(session_id).map(|s| s.peer) else {
            return;
        };
        match self.terminal_client.resize(session_id, cols, rows) {
            Ok(env) => {
                if let Some(sess) = sessions.get(&peer_fp) {
                    let _ = sess.send_control(&env).await;
                }
                self.emit_terminal_state(ev_tx);
            }
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
            }
        }
    }

    pub(crate) async fn terminal_close(
        &mut self,
        session_id: Uuid,
        sessions: &HashMap<CertFingerprint, PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let peer_fp = self.terminal_client.session(session_id).map(|s| s.peer);
        if let Ok(env) = self.terminal_client.close(session_id)
            && let Some(fp) = peer_fp
            && let Some(sess) = sessions.get(&fp)
        {
            let _ = sess.send_control(&env).await;
        }
        self.terminal_client.forget(session_id);
        self.emit_terminal_state(ev_tx);
    }

    pub(crate) async fn drive_mutate(
        &self,
        op: DriveOp,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let drive = Arc::clone(&self.drive);
        let res = tokio::task::spawn_blocking(move || {
            let mut m = drive.lock().unwrap_or_else(PoisonError::into_inner);
            match op {
                DriveOp::Add {
                    path,
                    name,
                    read_only,
                } => m.add_folder(&path, &name, read_only).map(|_| ()),
                DriveOp::Mirror { meta, path } => m.mirror_folder(&meta, &path),
                DriveOp::Remove(id) => m.remove_folder(id),
                DriveOp::SetReadOnly(id, ro) => m.set_read_only(id, ro).map(|_| ()),
                DriveOp::DismissConflict(id, rel) => m.dismiss_conflict(id, &rel).map(|_| ()),
                DriveOp::Rescan => m.rescan_all(now_millis()).map(|_| ()),
            }
        })
        .await;

        match res {
            Ok(Ok(())) => self.emit_drive_state(ev_tx),
            Ok(Err(err)) => {
                let _ = ev_tx.send(EngineEvent::Error(format!("Drive error: {err}")));
            }
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::Error(format!("Drive task failed: {err}")));
            }
        }
    }

    pub(crate) fn drive_sync_peer(
        &mut self,
        peer_fp: CertFingerprint,
        paired_peers: &HashSet<CertFingerprint>,
        granted: CapabilitySet,
        sess: Option<PeerSession>,
        int_tx: &mpsc::UnboundedSender<InternalEvent>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if !paired_peers.contains(&peer_fp) {
            let _ = ev_tx.send(EngineEvent::Error("Peer is not paired.".into()));
            return;
        }
        let Some(sess) = sess.and_then(|s| s.quic().cloned()) else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Drive sync requires an active QUIC stream connection.".into(),
            ));
            return;
        };
        let peer_allows_files = self
            .peer_granted_to_us
            .get(&peer_fp)
            .is_none_or(|c| c.contains(Capability::Files));
        if !granted.contains(Capability::Files) || !peer_allows_files {
            let _ = ev_tx.send(EngineEvent::Error(
                "Files capability is revoked for this peer.".into(),
            ));
            return;
        }
        if let Some(tx) = self.drive_sync_inboxes.get(&peer_fp) {
            if !tx.is_closed() {
                self.pending_drive_resync.insert(peer_fp);
                return;
            }
            self.drive_sync_inboxes.remove(&peer_fp);
        }
        self.spawn_drive_sync_task(peer_fp, paired_peers.clone(), granted, sess, None, int_tx);
    }

    fn spawn_drive_sync_task(
        &mut self,
        peer_fp: CertFingerprint,
        paired: HashSet<CertFingerprint>,
        granted: CapabilitySet,
        sess: Arc<QuicPeerSession>,
        initial_msg: Option<Envelope>,
        int_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        let (tx, mut rx) = mpsc::channel::<Envelope>(64);
        if let Some(first) = initial_msg {
            let _ = tx.try_send(first);
        }
        self.drive_sync_inboxes.insert(peer_fp, tx);
        let drive = Arc::clone(&self.drive);
        let done_tx = int_tx.clone();
        tokio::spawn(async move {
            let res = sync_with_peer(&drive, &sess, &mut rx, &paired, granted)
                .await
                .map(|_| ())
                .map_err(|e| format!("Drive sync failed: {e}"));
            let _ = done_tx.send(InternalEvent::DriveSyncFinished {
                peer_fp,
                result: res,
            });
        });
    }

    pub(crate) fn on_drive_sync_finished(
        &mut self,
        peer_fp: CertFingerprint,
        result: Result<(), String>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) -> bool {
        self.drive_sync_inboxes.remove(&peer_fp);
        self.emit_drive_state(ev_tx);
        let resync = self.pending_drive_resync.remove(&peer_fp);
        let ok = result.is_ok();
        if let Err(err) = result {
            let _ = ev_tx.send(EngineEvent::Error(err));
        }
        resync && ok
    }

    pub(crate) fn forward_drive_refusal(&mut self, peer_fp: CertFingerprint, transfer_id: Uuid) {
        if let Some(tx) = self.drive_sync_inboxes.get(&peer_fp)
            && tx
                .try_send(Envelope::FileDecision {
                    transfer_id,
                    accepted: false,
                })
                .is_err()
        {
            self.drive_sync_inboxes.remove(&peer_fp);
        }
    }

    pub(crate) async fn mount_start_host(
        &mut self,
        folder_id: Uuid,
        protocol: MountProtocol,
        read_only: bool,
        loopback_only: bool,
        sessions: &HashMap<CertFingerprint, PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        self.mount_stop_host(sessions, ev_tx).await;
        let folder_info = {
            let m = self.drive.lock().unwrap_or_else(PoisonError::into_inner);
            m.folder(folder_id)
                .map(|f| (f.path().to_path_buf(), f.meta().name.clone()))
        };
        let (path, share_name) = match folder_info {
            Ok(v) => v,
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::MountHostChanged {
                    port: None,
                    token: None,
                    error: Some(err.to_string()),
                });
                return;
            }
        };
        let root = match SharedRoot::open(&path, read_only) {
            Ok(r) => r,
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::MountHostChanged {
                    port: None,
                    token: None,
                    error: Some(err.to_string()),
                });
                return;
            }
        };

        let token = MountToken::generate();
        let token_str = token.as_str().to_owned();
        let token_hash = token.hash();
        let bind_ip = if loopback_only {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            local_lan_ips()
                .into_iter()
                .next()
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
        };
        let offer_id = Uuid::new_v4();

        let port = match self
            .spawn_mount_backend(offer_id, protocol, root, token, bind_ip)
            .await
        {
            Ok(p) => p,
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::MountHostChanged {
                    port: None,
                    token: None,
                    error: Some(err),
                });
                return;
            }
        };

        let offer = Envelope::MountOffer(MountOffer {
            offer_id,
            endpoint: MountEndpointInfo {
                protocol,
                port,
                share_name,
                read_only,
                auth_token_hash: token_hash,
            },
        });
        for sess in sessions.values() {
            let _ = sess.send_control(&offer).await;
        }
        let _ = ev_tx.send(EngineEvent::MountHostChanged {
            port: Some(port),
            token: Some(token_str),
            error: None,
        });
    }

    async fn spawn_mount_backend(
        &mut self,
        offer_id: Uuid,
        protocol: MountProtocol,
        root: SharedRoot,
        token: MountToken,
        bind_ip: IpAddr,
    ) -> Result<u16, String> {
        match protocol {
            MountProtocol::WebDav => {
                let handle = WebDavServer::start(MountServerConfig::new(root, token, bind_ip))
                    .await
                    .map_err(|e| e.to_string())?;
                let port = handle.local_addr().port();
                self.hosted_mount = Some(HostedMount::WebDav { offer_id, handle });
                Ok(port)
            }
            MountProtocol::Sftp => {
                let handle = SftpServer::start(MountServerConfig::new(root, token, bind_ip))
                    .await
                    .map_err(|e| e.to_string())?;
                let port = handle.local_addr().port();
                self.hosted_mount = Some(HostedMount::Sftp { offer_id, handle });
                Ok(port)
            }
            MountProtocol::Fuse => {
                #[cfg(target_os = "linux")]
                {
                    let mp = std::env::temp_dir().join(format!("konnext-fuse-{offer_id}"));
                    std::fs::create_dir_all(&mp).map_err(|e| e.to_string())?;
                    let guard = tokio::task::spawn_blocking(move || {
                        konnext_platform::mount_fs::mount(root, &mp)
                    })
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                    self.hosted_mount = Some(HostedMount::Fuse { offer_id, guard });
                    Ok(1)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = (offer_id, root, token, bind_ip);
                    Err(
                        "FUSE kernel mounts are unsupported on this OS; select WebDAV or SFTP."
                            .into(),
                    )
                }
            }
        }
    }

    pub(crate) async fn mount_stop_host(
        &mut self,
        sessions: &HashMap<CertFingerprint, PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(hosted) = self.hosted_mount.take() else {
            return;
        };
        let offer_id = match hosted {
            HostedMount::WebDav { offer_id, handle } => {
                let _ = handle.shutdown().await;
                offer_id
            }
            HostedMount::Sftp { offer_id, handle } => {
                let _ = handle.shutdown().await;
                offer_id
            }
            #[cfg(target_os = "linux")]
            HostedMount::Fuse { offer_id, guard } => {
                let _ = tokio::task::spawn_blocking(move || guard.unmount()).await;
                offer_id
            }
        };
        for sess in sessions.values() {
            let _ = sess.send_control(&Envelope::MountRevoke { offer_id }).await;
        }
        let _ = ev_tx.send(EngineEvent::MountHostChanged {
            port: None,
            token: None,
            error: None,
        });
    }

    pub(crate) async fn screen_start_mirror(
        &mut self,
        peer_fp: CertFingerprint,
        start: ScreenStreamStart,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect a paired computer before starting screen mirroring.".into(),
            ));
            return;
        };
        let Some(quic) = sess.quic() else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Screen mirroring requires a QUIC stream connection.".into(),
            ));
            return;
        };
        let vs = Arc::clone(self.viewer_sessions.entry(peer_fp).or_default());
        if let Err(err) = vs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .request_mirroring(&start)
        {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
            return;
        }
        self.spawn_viewer_uni_reader(start.stream_id, quic, vs, ev_tx);
        if let Err(err) = sess.send_control(&Envelope::ScreenStreamStart(start)).await {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
        }
    }

    pub(crate) async fn screen_set_video_quality(
        &mut self,
        peer_fp: CertFingerprint,
        config: VideoStreamConfig,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if let Err(err) = config.validate() {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
            return;
        }
        let Some(sess) = sess else {
            return;
        };
        let vs = Arc::clone(self.viewer_sessions.entry(peer_fp).or_default());
        if let Err(err) = vs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .request_video_stream(&config)
        {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
            return;
        }
        if !self.viewer_readers.contains_key(&config.stream_id) {
            let Some(quic) = sess.quic() else {
                let _ = ev_tx.send(EngineEvent::Error(
                    "Video screen mirroring requires a QUIC stream connection.".into(),
                ));
                return;
            };
            self.spawn_viewer_uni_reader(config.stream_id, quic, vs, ev_tx);
        }
        if let Err(err) = sess.send_control(&Envelope::VideoStreamStart(config)).await {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
        }
    }

    fn spawn_viewer_uni_reader(
        &mut self,
        stream_id: Uuid,
        sess: &Arc<QuicPeerSession>,
        vs: Arc<Mutex<ViewerSessions>>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let (stop_tx, mut stop_rx) = watch::channel(false);
        self.viewer_readers.insert(stream_id, stop_tx);
        let conn = sess.connection().clone();
        let ctrl_sess = Arc::clone(sess);
        let tx = ev_tx.clone();
        tokio::spawn(async move {
            let mut decoders: HashMap<(Uuid, VideoCodec), VideoDecoder> = HashMap::new();
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => break,
                    accepted = conn.accept_uni() => {
                        let Ok(mut uni) = accepted else { break };
                        let Ok(header) = read_stream_header(&mut uni).await else {
                            continue;
                        };
                        match header {
                            Envelope::ScreenFrame(meta) => {
                                let allowed = vs
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .accept_frame_meta(&meta)
                                    .is_ok();
                                if !allowed {
                                    continue;
                                }
                                if let Ok(frame) = read_frame_payload(&mut uni, &meta).await {
                                    let _ = tx.send(EngineEvent::ScreenFrameReceived(frame));
                                }
                            }
                            Envelope::VideoFrame(meta) => {
                                let accepted = vs
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .accept_video_frame_meta(&meta);
                                let Ok(source) = accepted else {
                                    continue;
                                };
                                let key = (meta.stream_id, meta.codec);
                                let decoder = match decoders.entry(key) {
                                    Entry::Occupied(e) => e.into_mut(),
                                    Entry::Vacant(e) => {
                                        if let Ok(d) = VideoDecoder::new(meta.codec) {
                                            e.insert(d)
                                        } else {
                                            let _ = ctrl_sess
                                                .send_control(&Envelope::VideoKeyframeRequest(
                                                    VideoKeyframeRequest {
                                                        stream_id: meta.stream_id,
                                                        reason_seq: meta.seq,
                                                    },
                                                ))
                                                .await;
                                            continue;
                                        }
                                    }
                                };
                                match read_video_frame_payload(&mut uni, decoder, source, &meta)
                                    .await
                                {
                                    Ok(Some(frame)) => {
                                        let _ = tx.send(EngineEvent::ScreenFrameReceived(frame));
                                    }
                                    Ok(None) => {}
                                    Err(_) => {
                                        let _ = ctrl_sess
                                            .send_control(&Envelope::VideoKeyframeRequest(
                                                VideoKeyframeRequest {
                                                    stream_id: meta.stream_id,
                                                    reason_seq: meta.seq,
                                                },
                                            ))
                                            .await;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
    }

    pub(crate) async fn screen_stop_mirror(
        &mut self,
        peer_fp: CertFingerprint,
        stream_id: Uuid,
        sess: Option<&PeerSession>,
    ) {
        if let Some(tx) = self.viewer_readers.remove(&stream_id) {
            let _ = tx.send(true);
        }
        if let Some(vs) = self.viewer_sessions.get(&peer_fp) {
            vs.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .end_mirroring(stream_id);
        }
        if let Some(sess) = sess {
            let _ = sess
                .send_control(&Envelope::ScreenStreamStop(ScreenStreamStop { stream_id }))
                .await;
        }
    }

    pub(crate) async fn screen_annotate(
        peer_fp: CertFingerprint,
        stream_id: Uuid,
        action: AnnotationAction,
        sessions: &HashMap<CertFingerprint, PeerSession>,
    ) {
        if let Some(sess) = sessions.get(&peer_fp) {
            let _ = sess
                .send_control(&Envelope::ScreenAnnotation(LaserAnnotationEvent {
                    stream_id,
                    action,
                }))
                .await;
        }
    }

    pub(crate) async fn apply_local_virtual_display(
        &mut self,
        op: LocalDisplayOp,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if self.local_displays.is_none() {
            match VirtualDisplayManager::detect().await {
                Ok(mgr) => self.local_displays = Some(mgr),
                Err(err) => {
                    let _ = ev_tx.send(EngineEvent::Error(format!("Virtual display: {err}")));
                    return;
                }
            }
        }
        let Some(mgr) = &mut self.local_displays else {
            return;
        };
        let res = match op {
            LocalDisplayOp::Apply(cfg) => mgr.apply(cfg).await,
            LocalDisplayOp::Remove(id) => mgr.remove(id).await,
            LocalDisplayOp::SetExtended(on) => mgr.set_extended(on).await,
        };
        if let Err(err) = res {
            let _ = ev_tx.send(EngineEvent::Error(format!("Virtual display: {err}")));
        }
    }

    pub(crate) fn share_start_monitor(
        &mut self,
        peer_fp: CertFingerprint,
        monitor_id: u32,
        granted: CapabilitySet,
        sess: Option<PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        self.share_stop_monitor(peer_fp);
        let Some(sess) = sess.and_then(|s| s.quic().cloned()) else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect a paired computer over QUIC before sharing a monitor.".into(),
            ));
            return;
        };
        if !granted.contains(Capability::Screen) {
            let _ = ev_tx.send(EngineEvent::Error(
                "Grant Screen capability to this peer before sharing a monitor.".into(),
            ));
            return;
        }
        let start = ScreenStreamStart {
            stream_id: Uuid::new_v4(),
            source: ScreenSource::Monitor { monitor_id },
            format: FrameFormat::Png,
            max_fps: 15,
            max_width: 1920,
            max_height: 1080,
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        self.shared_monitor_stops
            .insert(peer_fp, (start.stream_id, stop_tx));
        let conn = sess.connection().clone();
        let tx = ev_tx.clone();
        tokio::spawn(async move {
            if let Err(err) =
                run_capture_stream(&conn, start, stop_rx.clone(), CaptureBackend::Session).await
                && !*stop_rx.borrow()
            {
                let _ = tx.send(EngineEvent::Error(format!("Monitor share stopped: {err}")));
            }
        });
    }

    pub(crate) fn share_stop_monitor(&mut self, peer_fp: CertFingerprint) {
        if let Some((_, stop_tx)) = self.shared_monitor_stops.remove(&peer_fp) {
            let _ = stop_tx.send(true);
        }
    }

    pub(crate) async fn camera_request_remote(
        &mut self,
        peer_fp: CertFingerprint,
        control: CameraStreamControl,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect a paired peer before requesting a camera stream.".into(),
            ));
            return;
        };
        let env = {
            let mut inbound = self
                .camera_inbound
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match inbound.request(peer_fp, control) {
                Ok(env) => env,
                Err(err) => {
                    let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
                    return;
                }
            }
        };
        if let Err(err) = sess.send_control(&env).await {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
        }
    }

    pub(crate) async fn apps_request(
        &mut self,
        peer_fp: CertFingerprint,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect a paired computer before listing remote windows.".into(),
            ));
            return;
        };
        self.viewer_sessions
            .entry(peer_fp)
            .or_default()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .request_apps();
        if let Err(err) = sess.send_control(&Envelope::AppWindowListRequest).await {
            let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
        }
    }

    pub(crate) async fn apps_move(
        &mut self,
        peer_fp: CertFingerprint,
        cmd: MoveWindowCommand,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            let _ = ev_tx.send(EngineEvent::Error("Peer is not connected.".into()));
            return;
        };
        let vs = Arc::clone(self.viewer_sessions.entry(peer_fp).or_default());
        {
            let mut g = vs.lock().unwrap_or_else(PoisonError::into_inner);
            g.request_apps();
            if let Err(err) = g.request_move_window(&cmd) {
                let _ = ev_tx.send(EngineEvent::Error(err.to_string()));
                return;
            }
        }
        if cmd.stream_to_peer
            && let Some(quic) = sess.quic()
        {
            self.spawn_viewer_uni_reader(Uuid::new_v4(), quic, vs, ev_tx);
        }
        let _ = sess.send_control(&Envelope::MoveWindow(cmd)).await;
    }

    pub(crate) async fn audio_set_stream(
        &mut self,
        is_output: bool,
        enabled: bool,
        device_id: Option<String>,
        sess: Option<&PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if let Some((stream_id, _cap, stop_tx)) = self.audio_captures.remove(&is_output) {
            let _ = stop_tx.send(true);
            if let Some(s) = sess
                && let Ok(mut cfg) = default_input_stream_config(stream_id, None)
            {
                cfg.enabled = false;
                let _ = s.send_control(&Envelope::AudioConfig(cfg)).await;
            }
        }
        if !enabled {
            return;
        }
        let Some(sess) = sess.cloned() else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect a paired peer before starting live audio streaming.".into(),
            ));
            return;
        };
        let stream_id = Uuid::new_v4();
        let cfg = match default_input_stream_config(stream_id, device_id.as_deref()) {
            Ok(c) => c,
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::Error(format!("Audio config error: {err}")));
                return;
            }
        };
        let (cap, mut pkt_rx) = match AudioCapture::start(&cfg, device_id.as_deref()) {
            Ok(pair) => pair,
            Err(err) => {
                let _ = ev_tx.send(EngineEvent::Error(format!("Audio capture error: {err}")));
                return;
            }
        };
        let _ = sess.send_control(&Envelope::AudioConfig(cfg)).await;
        let (stop_tx, mut stop_rx) = watch::channel(false);
        self.audio_captures
            .insert(is_output, (stream_id, cap, stop_tx));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => break,
                    pkt = pkt_rx.recv() => {
                        let Some(pkt) = pkt else { break };
                        if sess.send_control(&Envelope::AudioPcm(pkt)).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn dispatch_inbound(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        paired_peers: &HashSet<CertFingerprint>,
        env: Envelope,
        sess: Option<PeerSession>,
        int_tx: &mpsc::UnboundedSender<InternalEvent>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        match env {
            Envelope::CapabilityUpdate { granted_to_peer } => {
                if !granted_to_peer.contains(Capability::Files) {
                    self.drive_sync_inboxes.remove(&peer_fp);
                }
                self.peer_granted_to_us.insert(peer_fp, granted_to_peer);
            }
            Envelope::PtyOpen(_) | Envelope::PtyInput(_) | Envelope::PtyResize(_) => {
                self.dispatch_pty_host(peer_fp, granted, env, sess, ev_tx)
                    .await;
            }
            Envelope::PtyClosed(ref c) if self.terminal_client.session(c.session_id).is_none() => {
                self.dispatch_pty_host(peer_fp, granted, env, sess, ev_tx)
                    .await;
            }
            Envelope::PtyDecision(_) | Envelope::PtyOutput(_) | Envelope::PtyClosed(_) => {
                if self.terminal_client.handle(peer_fp, &env).is_ok() {
                    self.emit_terminal_state(ev_tx);
                }
            }
            Envelope::ScreenStreamStart(_)
            | Envelope::ScreenStreamStop(_)
            | Envelope::ScreenAnnotation(_)
            | Envelope::VirtualDisplay(_)
            | Envelope::AppWindowListRequest
            | Envelope::MoveWindow(_)
            | Envelope::VideoStreamStart(_)
            | Envelope::VideoKeyframeRequest(_) => {
                self.dispatch_screen_host(peer_fp, granted, env, sess, ev_tx)
                    .await;
            }
            Envelope::AppWindows(list) => {
                let accepted = self.viewer_sessions.get(&peer_fp).is_some_and(|vs| {
                    vs.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .accept_app_windows(&list)
                        .is_ok()
                });
                if accepted {
                    let _ = ev_tx.send(EngineEvent::AppWindowsReceived {
                        peer_fp,
                        windows: list.windows,
                    });
                }
            }
            Envelope::DriveFolders(_)
            | Envelope::DriveManifest(_)
            | Envelope::DriveRequest(_)
            | Envelope::DriveConflict(_) => {
                self.dispatch_drive_inbound(
                    peer_fp,
                    granted,
                    paired_peers,
                    env,
                    sess,
                    int_tx,
                    ev_tx,
                )
                .await;
            }
            Envelope::MountOffer(offer) => {
                if let Ok(endpoint) = self.mount_registry.accept_offer(
                    paired_peers,
                    &peer_fp,
                    offer,
                    std::time::Instant::now(),
                ) {
                    let _ = ev_tx.send(EngineEvent::MountOfferReceived { peer_fp, endpoint });
                }
            }
            Envelope::MountRevoke { offer_id } => {
                if self.mount_registry.revoke(&peer_fp, offer_id).is_ok() {
                    let _ = ev_tx.send(EngineEvent::MountOfferRevoked { peer_fp });
                    let _ = ev_tx.send(EngineEvent::Notice("Peer revoked mount offer.".into()));
                }
            }
            other => {
                self.dispatch_media_inbound(peer_fp, granted, other, sess, ev_tx)
                    .await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_drive_inbound(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        paired_peers: &HashSet<CertFingerprint>,
        env: Envelope,
        sess: Option<PeerSession>,
        int_tx: &mpsc::UnboundedSender<InternalEvent>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if let Some(tx) = self.drive_sync_inboxes.get(&peer_fp) {
            if tx.send(env).await.is_ok() {
                return;
            }
            self.drive_sync_inboxes.remove(&peer_fp);
            return;
        }
        match env {
            Envelope::DriveFolders(theirs) => {
                if !paired_peers.contains(&peer_fp) {
                    return;
                }
                if !granted.contains(Capability::Files) {
                    if let Some(s) = sess {
                        let _ = s
                            .send_control(&Envelope::CapabilityUpdate {
                                granted_to_peer: granted,
                            })
                            .await;
                    }
                    return;
                }
                if let Some(quic) = sess.and_then(|s| s.quic().cloned()) {
                    self.spawn_drive_sync_task(
                        peer_fp,
                        paired_peers.clone(),
                        granted,
                        quic,
                        Some(Envelope::DriveFolders(theirs)),
                        int_tx,
                    );
                }
            }
            Envelope::DriveRequest(req) => {
                let auth_env = Envelope::DriveRequest(req.clone());
                if authorize_drive(&auth_env, paired_peers, &peer_fp, granted).is_ok()
                    && let Some(quic) = sess.and_then(|s| s.quic().cloned())
                {
                    let drive = Arc::clone(&self.drive);
                    tokio::spawn(async move {
                        let _ = serve_single_request(&drive, &quic, &req).await;
                    });
                }
            }
            Envelope::DriveConflict(notice)
                if paired_peers.contains(&peer_fp) && granted.contains(Capability::Files) =>
            {
                let mut m = self.drive.lock().unwrap_or_else(PoisonError::into_inner);
                if m.folder(notice.folder_id).is_ok() {
                    m.record_conflict(notice);
                    let _ = m.save();
                }
                drop(m);
                self.emit_drive_state(ev_tx);
            }
            _ => {}
        }
    }

    async fn dispatch_pty_host(
        &self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
        sess: Option<PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            return;
        };
        let (tx, mut rx) = mpsc::channel::<Envelope>(32);
        let out_sess = sess;
        tokio::spawn(async move {
            while let Some(reply) = rx.recv().await {
                if out_sess.send_control(&reply).await.is_err() {
                    break;
                }
            }
        });
        let _ = self.terminal_host.handle(peer_fp, granted, env, &tx).await;
        self.emit_terminal_state(ev_tx);
    }

    async fn dispatch_screen_host(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
        sess: Option<PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if let std::collections::hash_map::Entry::Vacant(e) = self.screen_hosts.entry(peer_fp) {
            let Ok(mgr) = VirtualDisplayManager::detect().await else {
                return;
            };
            e.insert(ScreenHost::new(mgr));
        }
        let Some(host) = self.screen_hosts.get_mut(&peer_fp) else {
            return;
        };
        let annot = match &env {
            Envelope::ScreenAnnotation(a) => Some(a.action),
            _ => None,
        };
        match host.handle(&env, granted).await {
            Ok(HostOutcome::Reply(reply)) => {
                if let Some(s) = sess {
                    let _ = s.send_control(&reply).await;
                }
            }
            Ok(HostOutcome::StartStream(start)) => {
                if let Some(s) = sess.and_then(|s| s.quic().cloned()) {
                    let (stop_tx, stop_rx) = watch::channel(false);
                    self.stream_stops.insert(start.stream_id, stop_tx);
                    let conn = s.connection().clone();
                    tokio::spawn(async move {
                        let _ = run_capture_stream(&conn, start, stop_rx, CaptureBackend::Session)
                            .await;
                    });
                }
            }
            Ok(HostOutcome::StartVideoStream(mut cfg)) => {
                let negotiated = negotiate_stream_codec(&cfg).unwrap_or(VideoCodec::RawRgba8);
                if let Some((owner, codec, _, mode_tx, kf_tx)) =
                    self.video_hosts.get_mut(&cfg.stream_id)
                    && *owner == peer_fp
                    && *codec == negotiated
                {
                    let _ = mode_tx.send(cfg.playback_mode);
                    let _ = kf_tx.send(VideoKeyframeRequest {
                        stream_id: cfg.stream_id,
                        reason_seq: 0,
                    });
                } else if let Some(s) = sess.and_then(|s| s.quic().cloned()) {
                    if let Some((_, _, old_stop, _, _)) = self.video_hosts.remove(&cfg.stream_id) {
                        let _ = old_stop.send(true);
                    }
                    cfg.preferred_codecs = vec![negotiated];
                    let (stop_tx, stop_rx) = watch::channel(false);
                    let (mode_tx, mode_rx) = watch::channel(cfg.playback_mode);
                    let (kf_tx, kf_rx) = mpsc::unbounded_channel();
                    self.video_hosts.insert(
                        cfg.stream_id,
                        (peer_fp, negotiated, stop_tx, mode_tx, kf_tx),
                    );
                    let conn = s.connection().clone();
                    tokio::spawn(async move {
                        let _ = run_video_capture_stream(
                            &conn,
                            cfg,
                            stop_rx,
                            mode_rx,
                            kf_rx,
                            CaptureBackend::Session,
                        )
                        .await;
                    });
                }
            }
            Ok(HostOutcome::RequestKeyframe(req)) => {
                if let Some((_, _, _, _, kf_tx)) = self.video_hosts.get(&req.stream_id) {
                    let _ = kf_tx.send(req);
                }
            }
            Ok(HostOutcome::StopStream(id)) => {
                if let Some(tx) = self.stream_stops.remove(&id) {
                    let _ = tx.send(true);
                }
                if let Some((_, _, tx, _, _)) = self.video_hosts.remove(&id) {
                    let _ = tx.send(true);
                }
            }
            Ok(HostOutcome::Handled) => {
                if let Some(act) = annot {
                    let _ = ev_tx.send(EngineEvent::ScreenAnnotationReceived(act));
                }
            }
            Err(_) => {}
        }
    }

    async fn dispatch_media_inbound(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
        sess: Option<PeerSession>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if authorize_request(granted, &env).is_err() {
            return;
        }
        match env {
            Envelope::AudioConfig(ref cfg) => self.handle_inbound_audio_cfg(peer_fp, granted, cfg),
            Envelope::AudioPcm(pkt) => {
                if granted.contains(Capability::Audio)
                    && let Ok((_, valid)) = self.audio_inbound.on_packet(peer_fp, pkt)
                    && let Some(pb) = self.audio_playbacks.get(&(peer_fp, valid.stream_id))
                {
                    let _ = pb.push(valid);
                }
            }
            Envelope::MixerUpdate(cmd) => {
                let _ = apply_mixer_update(&cmd);
                if let Some(s) = sess
                    && let Ok(apps) = list_mixer_apps()
                {
                    let _ = s.send_control(&Envelope::MixerState(apps)).await;
                }
            }
            Envelope::MprisControl(cmd) => {
                let _ = control_now_playing(&cmd).await;
            }
            Envelope::MixerState(apps) => {
                let _ = ev_tx.send(EngineEvent::AudioMixerReceived(apps));
            }
            Envelope::NowPlaying(np) => {
                let _ = ev_tx.send(EngineEvent::NowPlayingReceived(np));
            }
            Envelope::CameraDevices(devs) => {
                let _ = ev_tx.send(EngineEvent::CameraDevicesReceived(devs));
            }
            Envelope::CameraControl(ctrl) => {
                self.handle_inbound_camera_ctrl(peer_fp, granted, ctrl, sess);
            }
            Envelope::CameraFrame(meta) => {
                if let Some(quic) = sess.and_then(|s| s.quic().cloned()) {
                    let requested = self
                        .camera_inbound
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .has_requested(peer_fp, meta.stream_id);
                    if !requested {
                        return;
                    }
                    let inbound = Arc::clone(&self.camera_inbound);
                    let tx = ev_tx.clone();
                    tokio::spawn(async move {
                        let Ok(payload) = read_camera_uni_payload(&quic, &meta).await else {
                            return;
                        };
                        let accepted = inbound
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .on_frame(peer_fp, &meta, &payload)
                            .is_ok();
                        if accepted {
                            let _ = tx.send(EngineEvent::CameraFrameReceived { meta, payload });
                        }
                    });
                }
            }
            _ => {}
        }
    }

    fn handle_inbound_audio_cfg(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        cfg: &AudioStreamConfig,
    ) {
        let stream_id = cfg.stream_id;
        let enabled = cfg.enabled;
        if self
            .audio_inbound
            .on_config(peer_fp, granted, cfg.clone())
            .is_ok()
        {
            if enabled {
                if let Ok(pb) = AudioPlayback::start(cfg, None, 16) {
                    self.audio_playbacks.insert((peer_fp, stream_id), pb);
                }
            } else {
                self.audio_playbacks.remove(&(peer_fp, stream_id));
            }
        }
    }

    fn handle_inbound_camera_ctrl(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        ctrl: CameraStreamControl,
        sess: Option<PeerSession>,
    ) {
        let stream_id = ctrl.stream_id;
        let Ok(should_run) = self.camera_host.on_control(peer_fp, granted, ctrl.clone()) else {
            return;
        };
        if let Some(tx) = self.camera_stops.remove(&(peer_fp, stream_id)) {
            let _ = tx.send(true);
        }
        if !should_run {
            return;
        }
        let Some(quic) = sess.and_then(|s| s.quic().cloned()) else {
            return;
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        self.camera_stops.insert((peer_fp, stream_id), stop_tx);
        spawn_camera_sender(quic, ctrl, stop_rx);
    }
}

fn spawn_camera_sender(
    sess: Arc<QuicPeerSession>,
    ctrl: CameraStreamControl,
    stop_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let (frame_tx, mut frame_rx) = mpsc::channel::<(CameraFrameMeta, Vec<u8>)>(2);
        let worker_ctrl = ctrl;
        let worker_stop = stop_rx;
        tokio::task::spawn_blocking(move || {
            let Ok(devs) = enumerate_cameras() else {
                return;
            };
            let Some(dev) = devs
                .iter()
                .find(|d| d.info.device_id == worker_ctrl.device_id)
                .or_else(|| devs.first())
            else {
                return;
            };
            let prefer = if worker_ctrl.format == FrameFormat::Jpeg {
                PixelFormat::Mjpeg
            } else {
                PixelFormat::Yuyv
            };
            let req = CaptureRequest {
                width: worker_ctrl.width,
                height: worker_ctrl.height,
                fps: worker_ctrl.fps,
                prefer,
            };
            let Ok(mut cap) = CameraCapture::open(&dev.path, &req) else {
                return;
            };
            let mut seq = 0u64;
            while !*worker_stop.borrow() {
                if let Ok(raw) = cap.next_frame(std::time::Duration::from_millis(250)) {
                    seq += 1;
                    let Ok(wire) = raw.into_wire(worker_ctrl.stream_id, seq) else {
                        continue;
                    };
                    if frame_tx.blocking_send(wire).is_err() {
                        break;
                    }
                }
            }
        });
        while let Some((meta, payload)) = frame_rx.recv().await {
            if send_camera_frame(&sess, &meta, &payload).await.is_err() {
                break;
            }
        }
    });
}

pub(crate) enum DriveOp {
    Add {
        path: PathBuf,
        name: String,
        read_only: bool,
    },
    Mirror {
        meta: DriveFolderMeta,
        path: PathBuf,
    },
    Remove(Uuid),
    SetReadOnly(Uuid, bool),
    DismissConflict(Uuid, String),
    Rescan,
}

pub(crate) enum LocalDisplayOp {
    Apply(VirtualDisplayConfig),
    Remove(u8),
    SetExtended(bool),
}

#[cfg(test)]
mod tests {
    use konnext_proto::media::{AudioPcmPacket, AudioSampleFormat};

    use super::*;

    #[tokio::test]
    async fn revoking_capabilities_immediately_tears_down_all_phase2_streams() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let drive = DriveManager::load_or_init(&dir.path().join("drive.json"), "dev-1", "Host")
            .expect("drive init");
        let mut p2 = EnginePhase2::new(drive, true);
        let peer_fp = CertFingerprint([0x77; 32]);
        let mut full = CapabilitySet::default_desk();
        full.grant(Capability::Screen);
        full.grant(Capability::Camera);
        full.grant(Capability::Audio);
        full.grant(Capability::Terminal);

        // Seed active Audio, Camera, Gamepad, Screen monitor share, and Drive sync state for peer.
        let audio_id = Uuid::new_v4();
        p2.audio_inbound
            .on_config(
                peer_fp,
                full,
                AudioStreamConfig {
                    stream_id: audio_id,
                    sample_rate: 48_000,
                    channels: 2,
                    format: AudioSampleFormat::S16Le,
                    enabled: true,
                },
            )
            .expect("accept audio cfg");
        assert_eq!(p2.audio_inbound.stream_count(&peer_fp), 1);

        let cam_id = Uuid::new_v4();
        assert!(
            p2.camera_host
                .on_control(
                    peer_fp,
                    full,
                    CameraStreamControl {
                        stream_id: cam_id,
                        device_id: "cam0".to_string(),
                        enabled: true,
                        width: 640,
                        height: 480,
                        fps: 15,
                        format: FrameFormat::Rgba8,
                    },
                )
                .expect("accept camera ctrl")
        );
        let (cam_stop_tx, cam_stop_rx) = watch::channel(false);
        p2.camera_stops.insert((peer_fp, cam_id), cam_stop_tx);

        let (scr_stop_tx, scr_stop_rx) = watch::channel(false);
        p2.shared_monitor_stops
            .insert(peer_fp, (Uuid::new_v4(), scr_stop_tx));

        let dgram = KvmDatagram::GamepadInput {
            controller_id: 0,
            seq: 5,
            buttons_mask: 1,
            lx: 0,
            ly: 0,
            rx: 0,
            ry: 0,
            lt: 0,
            rt: 0,
        };
        assert!(
            p2.gamepad_host
                .accept(peer_fp, full, &dgram)
                .unwrap()
                .is_some()
        );
        assert!(!p2.gamepad_host.is_empty());

        let (sync_tx, _sync_rx) = mpsc::channel(4);
        p2.drive_sync_inboxes.insert(peer_fp, sync_tx);

        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        p2.on_peer_caps_updated(peer_fp, CapabilitySet::empty(), &ev_tx)
            .await;

        assert_eq!(p2.audio_inbound.stream_count(&peer_fp), 0);
        assert!(
            p2.audio_inbound
                .on_packet(
                    peer_fp,
                    AudioPcmPacket {
                        stream_id: audio_id,
                        seq: 1,
                        timestamp_ms: 10,
                        data: vec![0; 1920],
                    },
                )
                .is_err()
        );
        assert_eq!(p2.camera_host.stream_count(&peer_fp), 0);
        assert!(*cam_stop_rx.borrow());
        assert!(*scr_stop_rx.borrow());
        assert!(!p2.shared_monitor_stops.contains_key(&peer_fp));
        assert!(p2.gamepad_host.is_empty());
        assert!(!p2.drive_sync_inboxes.contains_key(&peer_fp));
    }
}
