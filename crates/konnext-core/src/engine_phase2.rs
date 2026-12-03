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
    CameraCapture, CaptureRequest, PixelFormat, UinputGamepad, enumerate_cameras,
};
use konnext_platform::shared_root::SharedRoot;
use konnext_platform::virtual_display::VirtualDisplayManager;
use konnext_proto::drive::{
    DriveConflictNotice, DriveFolderMeta, MountEndpointInfo, MountOffer, MountProtocol,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::{AudioStreamConfig, CameraStreamControl};
use konnext_proto::message::{Envelope, KvmDatagram};
use konnext_proto::screen::{
    AnnotationAction, FrameFormat, LaserAnnotationEvent, MoveWindowCommand, ScreenStreamStart,
    ScreenStreamStop, VirtualDisplayConfig,
};
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::av_pty::{
    AudioInbound, CameraHost, CameraInbound, GamepadHost, TerminalClient, TerminalHost,
    authorize_request, build_camera_frame_meta, recv_camera_frame, send_camera_frame,
};
use crate::drive::{DriveFolderSummary, DriveManager};
use crate::drive_sync::{MountRegistry, SharedDrive, filter_peer_folders};
use crate::engine::{EngineEvent, now_millis};
use crate::screen_apps::{
    CaptureBackend, HostOutcome, ScreenHost, ViewerSessions, read_frame, run_capture_stream,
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

pub(crate) struct EnginePhase2 {
    pub(crate) drive: SharedDrive,
    pub(crate) mount_registry: MountRegistry,
    hosted_mount: Option<HostedMount>,
    pub(crate) terminal_host: TerminalHost,
    pub(crate) terminal_client: TerminalClient,
    screen_hosts: HashMap<CertFingerprint, ScreenHost>,
    stream_stops: HashMap<Uuid, watch::Sender<bool>>,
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
    uinput_pad: Option<UinputGamepad>,
}

impl EnginePhase2 {
    pub(crate) fn new(drive: DriveManager, allow_incoming_terminal: bool) -> Self {
        let terminal_host = TerminalHost::new();
        terminal_host.set_allow_incoming(allow_incoming_terminal);
        Self {
            drive: Arc::new(Mutex::new(drive)),
            mount_registry: MountRegistry::default(),
            hosted_mount: None,
            terminal_host,
            terminal_client: TerminalClient::new(),
            screen_hosts: HashMap::new(),
            stream_stops: HashMap::new(),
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
            uinput_pad: None,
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

    pub(crate) async fn on_peer_disconnected(&mut self, peer_fp: CertFingerprint) {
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
        if let Some(mut sh) = self.screen_hosts.remove(&peer_fp) {
            for id in sh.revoke_or_disconnect().await {
                if let Some(tx) = self.stream_stops.remove(&id) {
                    let _ = tx.send(true);
                }
            }
        }
    }

    pub(crate) fn handle_gamepad_datagram(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        dgram: &KvmDatagram,
    ) {
        if let Ok(Some(valid)) = self.gamepad_host.accept(peer_fp, granted, dgram) {
            if self.uinput_pad.is_none() {
                self.uinput_pad = UinputGamepad::create("Konnext Virtual Pad").ok();
            }
            if let Some(pad) = &mut self.uinput_pad {
                let _ = pad.inject(&valid);
            }
        }
    }

    pub(crate) async fn terminal_open(
        &mut self,
        peer_fp: CertFingerprint,
        cols: u16,
        rows: u16,
        sess: Option<&Arc<QuicPeerSession>>,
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
        sessions: &HashMap<CertFingerprint, Arc<QuicPeerSession>>,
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
        sessions: &HashMap<CertFingerprint, Arc<QuicPeerSession>>,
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
        sessions: &HashMap<CertFingerprint, Arc<QuicPeerSession>>,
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

    pub(crate) async fn drive_announce_to_peer(
        &self,
        sess: Option<&Arc<QuicPeerSession>>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        self.drive_mutate(DriveOp::Rescan, ev_tx).await;
        let Some(sess) = sess else {
            return;
        };
        let metas: Vec<DriveFolderMeta> = self
            .drive
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .metas();
        let _ = sess.send_control(&Envelope::DriveFolders(metas)).await;
    }

    pub(crate) async fn mount_start_host(
        &mut self,
        folder_id: Uuid,
        protocol: MountProtocol,
        read_only: bool,
        sessions: &HashMap<CertFingerprint, Arc<QuicPeerSession>>,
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
        let bind_ip = local_lan_ips()
            .into_iter()
            .next()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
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
        sessions: &HashMap<CertFingerprint, Arc<QuicPeerSession>>,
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
        sess: Option<&Arc<QuicPeerSession>>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            let _ = ev_tx.send(EngineEvent::Error(
                "Connect a paired computer before starting screen mirroring.".into(),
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
        self.spawn_viewer_uni_reader(start.stream_id, sess, vs, ev_tx);
        if let Err(err) = sess.send_control(&Envelope::ScreenStreamStart(start)).await {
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
        let tx = ev_tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => break,
                    accepted = conn.accept_uni() => {
                        let Ok(mut uni) = accepted else { break };
                        let mut tmp = ViewerSessions::new();
                        std::mem::swap(&mut tmp, &mut *vs.lock().unwrap_or_else(PoisonError::into_inner));
                        let res = read_frame(&mut uni, &mut tmp).await;
                        *vs.lock().unwrap_or_else(PoisonError::into_inner) = tmp;
                        if let Ok(frame) = res {
                            let _ = tx.send(EngineEvent::ScreenFrameReceived(frame));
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
        sess: Option<&Arc<QuicPeerSession>>,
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
        sessions: &HashMap<CertFingerprint, Arc<QuicPeerSession>>,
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

    pub(crate) async fn apps_request(
        &mut self,
        peer_fp: CertFingerprint,
        sess: Option<&Arc<QuicPeerSession>>,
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
        sess: Option<&Arc<QuicPeerSession>>,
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
        if cmd.stream_to_peer {
            self.spawn_viewer_uni_reader(Uuid::new_v4(), sess, vs, ev_tx);
        }
        let _ = sess.send_control(&Envelope::MoveWindow(cmd)).await;
    }

    pub(crate) async fn audio_set_stream(
        &mut self,
        is_output: bool,
        enabled: bool,
        device_id: Option<String>,
        sess: Option<&Arc<QuicPeerSession>>,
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

    pub(crate) async fn dispatch_inbound(
        &mut self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        paired_peers: &HashSet<CertFingerprint>,
        env: Envelope,
        sess: Option<Arc<QuicPeerSession>>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        match env {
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
            | Envelope::MoveWindow(_) => {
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
            Envelope::DriveFolders(theirs) => {
                let mine = self
                    .drive
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .metas();
                if filter_peer_folders(&mine, paired_peers, &peer_fp, theirs).is_ok() {
                    self.emit_drive_state(ev_tx);
                }
            }
            Envelope::DriveConflict(notice) => {
                if granted.contains(Capability::Files) {
                    let mut m = self.drive.lock().unwrap_or_else(PoisonError::into_inner);
                    if m.folder(notice.folder_id).is_ok() {
                        m.record_conflict(notice);
                        let _ = m.save();
                    }
                    drop(m);
                    self.emit_drive_state(ev_tx);
                }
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
                    let _ = ev_tx.send(EngineEvent::Notice("Peer revoked mount offer.".into()));
                }
            }
            other => {
                self.dispatch_media_inbound(peer_fp, granted, other, sess, ev_tx)
                    .await;
            }
        }
    }

    async fn dispatch_pty_host(
        &self,
        peer_fp: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
        sess: Option<Arc<QuicPeerSession>>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let Some(sess) = sess else {
            return;
        };
        let (tx, mut rx) = mpsc::channel::<Envelope>(32);
        let out_sess = Arc::clone(&sess);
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
        sess: Option<Arc<QuicPeerSession>>,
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
                if let Some(s) = sess {
                    let (stop_tx, stop_rx) = watch::channel(false);
                    self.stream_stops.insert(start.stream_id, stop_tx);
                    let conn = s.connection().clone();
                    tokio::spawn(async move {
                        let _ = run_capture_stream(&conn, start, stop_rx, CaptureBackend::Session)
                            .await;
                    });
                }
            }
            Ok(HostOutcome::StopStream(id)) => {
                if let Some(tx) = self.stream_stops.remove(&id) {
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
        sess: Option<Arc<QuicPeerSession>>,
        ev_tx: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if authorize_request(granted, &env).is_err() {
            return;
        }
        match env {
            Envelope::AudioConfig(ref cfg) => self.handle_inbound_audio_cfg(peer_fp, granted, cfg),
            Envelope::AudioPcm(pkt) => {
                if let Ok((_, valid)) = self.audio_inbound.on_packet(peer_fp, pkt)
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
                if let Some(s) = sess {
                    let inbound = Arc::clone(&self.camera_inbound);
                    let tx = ev_tx.clone();
                    tokio::spawn(async move {
                        let mut tmp = CameraInbound::new();
                        std::mem::swap(
                            &mut tmp,
                            &mut *inbound.lock().unwrap_or_else(PoisonError::into_inner),
                        );
                        let res = recv_camera_frame(&s, &mut tmp, &meta).await;
                        *inbound.lock().unwrap_or_else(PoisonError::into_inner) = tmp;
                        if let Ok(payload) = res {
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
        sess: Option<Arc<QuicPeerSession>>,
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
        let Some(sess) = sess else {
            return;
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        self.camera_stops.insert((peer_fp, stream_id), stop_tx);
        spawn_camera_sender(sess, ctrl, stop_rx);
    }
}

fn spawn_camera_sender(
    sess: Arc<QuicPeerSession>,
    ctrl: CameraStreamControl,
    stop_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let (frame_tx, mut frame_rx) = mpsc::channel::<(u64, u32, u32, Vec<u8>)>(2);
        let worker_ctrl = ctrl.clone();
        let worker_stop = stop_rx.clone();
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
            let req = CaptureRequest {
                width: worker_ctrl.width,
                height: worker_ctrl.height,
                fps: worker_ctrl.fps,
                prefer: PixelFormat::Yuyv,
            };
            let Ok(mut cap) = CameraCapture::open(&dev.path, &req) else {
                return;
            };
            let mut seq = 0u64;
            while !*worker_stop.borrow() {
                if let Ok(raw) = cap.next_frame(std::time::Duration::from_millis(250)) {
                    seq += 1;
                    if frame_tx
                        .blocking_send((seq, raw.width, raw.height, raw.data))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        while let Some((seq, w, h, data)) = frame_rx.recv().await {
            if let Ok(meta) =
                build_camera_frame_meta(ctrl.stream_id, seq, FrameFormat::Rgba8, w, h, &data)
                && send_camera_frame(&sess, &meta, &data).await.is_err()
            {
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
