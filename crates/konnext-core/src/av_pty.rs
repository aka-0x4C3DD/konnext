//! Peer-facing policy for Terminal (real PTY), Audio, Camera and Gamepad traffic.
//!
//! Two rules from the threat model are enforced here, at the dispatch boundary:
//! 1. *Host requests* (`Envelope::is_host_request`) need the matching `Capability` that this
//!    device granted the peer (`authorize_request`); the Terminal additionally needs the
//!    device-wide `allow_incoming` toggle (off by default).
//! 2. *Unsolicited data* (`PtyOutput`, `AudioPcm`, `CameraFrame`) is only accepted for
//!    sessions/streams this device opened, accepted or requested from that very peer.

pub mod vt;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use konnext_net::quic::QuicPeerSession;
use konnext_platform::pty_terminal::{PtyError, PtyEvent, PtyProgram, PtySession};
use konnext_proto::error::ProtoError;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::{
    AudioPcmPacket, AudioStreamConfig, CameraFrameMeta, CameraStreamControl,
};
use konnext_proto::message::{Envelope, KvmDatagram};
use konnext_proto::screen::{FrameFormat, MAX_FRAME_PAYLOAD_BYTES};
use konnext_proto::terminal::{
    MAX_PTY_CHUNK_BYTES, PtyClosed, PtyInput, PtyOpenDecision, PtyOpenRequest, PtyOutput, PtyResize,
};
use konnext_proto::transport::PeerTransport;
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;

use vt::TermGrid;

/// Concurrent terminal sessions a single peer may hold on this host.
pub const MAX_TERMINAL_SESSIONS_PER_PEER: usize = 4;
/// Concurrent audio/camera streams per peer and direction.
pub const MAX_STREAMS_PER_PEER: usize = 4;
/// Gamepad slots a peer may drive (`controller_id < MAX_GAMEPADS`).
pub const MAX_GAMEPADS: u8 = 8;

#[derive(Debug, Error)]
pub enum AvPtyError {
    #[error(transparent)]
    AccessDenied(#[from] AccessDenied),
    #[error("terminal sharing is disabled on this device")]
    TerminalDisabled,
    #[error("unknown terminal session {0}")]
    UnknownSession(Uuid),
    #[error("unsolicited {0}: no matching session/stream with this peer")]
    Unsolicited(&'static str),
    #[error("rejected {0}")]
    Rejected(&'static str),
    #[error("not a message handled by this module")]
    NotHandled,
    #[error("pty: {0}")]
    Pty(#[from] PtyError),
    #[error("protocol: {0}")]
    Proto(#[from] ProtoError),
    #[error("peer channel closed")]
    PeerGone,
}

/// Capability gate for messages that ask *this* device to act (no-op for data/answers).
pub fn authorize_request(granted: CapabilitySet, env: &Envelope) -> Result<(), AccessDenied> {
    match (env.is_host_request(), env.required_capability()) {
        (true, Some(cap)) => granted.require(cap),
        _ => Ok(()),
    }
}

/// Capability gate for unreliable datagrams (`GamepadInput` needs `Capability::Kvm`).
pub fn authorize_datagram(granted: CapabilitySet, dgram: &KvmDatagram) -> Result<(), AccessDenied> {
    granted.require(dgram.required_capability())
}

type SessionKey = (CertFingerprint, Uuid);

struct HostInner {
    allow_incoming: AtomicBool,
    sessions: Mutex<HashMap<SessionKey, Arc<PtySession>>>,
}

impl HostInner {
    fn lock(&self) -> MutexGuard<'_, HashMap<SessionKey, Arc<PtySession>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Host side of the remote terminal. Cheap to clone; all clones share the session table.
#[derive(Clone)]
pub struct TerminalHost {
    inner: Arc<HostInner>,
}

impl Default for TerminalHost {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalHost {
    /// Incoming terminals start **disabled**; the user must opt in.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HostInner {
                allow_incoming: AtomicBool::new(false),
                sessions: Mutex::new(HashMap::new()),
            }),
        }
    }

    #[must_use]
    pub fn allow_incoming(&self) -> bool {
        self.inner.allow_incoming.load(Ordering::Acquire)
    }

    /// Core-state toggle `allow_incoming_terminal`; turning it off kills every live session.
    pub fn set_allow_incoming(&self, on: bool) {
        self.inner.allow_incoming.store(on, Ordering::Release);
        info!(allow_incoming = on, "terminal host allow_incoming updated");
        if !on {
            for (_, s) in self.inner.lock().drain() {
                s.close();
            }
        }
    }

    #[must_use]
    pub fn session_count(&self, peer: &CertFingerprint) -> usize {
        self.inner.lock().keys().filter(|(p, _)| p == peer).count()
    }

    #[must_use]
    pub fn total_session_count(&self) -> usize {
        self.inner.lock().len()
    }

    pub fn close_all(&self) {
        for (_, s) in self.inner.lock().drain() {
            s.close();
        }
    }

    /// Close every session of `peer` (disconnect or capability revocation).
    pub fn close_peer(&self, peer: &CertFingerprint) {
        self.inner.lock().retain(|(p, _), s| {
            let keep = p != peer;
            if !keep {
                s.close();
            }
            keep
        });
    }

    fn check_allowed(&self, granted: CapabilitySet) -> Result<(), AvPtyError> {
        granted.require(Capability::Terminal)?;
        if self.allow_incoming() {
            Ok(())
        } else {
            Err(AvPtyError::TerminalDisabled)
        }
    }

    fn session_for(&self, peer: CertFingerprint, id: Uuid) -> Result<Arc<PtySession>, AvPtyError> {
        self.inner
            .lock()
            .get(&(peer, id))
            .cloned()
            .ok_or(AvPtyError::UnknownSession(id))
    }

    /// Dispatch one terminal envelope from `peer`; replies/output go to `out`.
    pub async fn handle(
        &self,
        peer: CertFingerprint,
        granted: CapabilitySet,
        env: Envelope,
        out: &mpsc::Sender<Envelope>,
    ) -> Result<(), AvPtyError> {
        match env {
            Envelope::PtyOpen(req) => self.open(peer, granted, req, out).await,
            Envelope::PtyInput(PtyInput { session_id, data }) => {
                self.check_allowed(granted)?;
                let session = self.session_for(peer, session_id)?;
                tokio::task::spawn_blocking(move || session.write_input(&data))
                    .await
                    .map_err(|_| AvPtyError::PeerGone)??;
                Ok(())
            }
            Envelope::PtyResize(PtyResize {
                session_id,
                cols,
                rows,
            }) => {
                self.check_allowed(granted)?;
                Ok(self.session_for(peer, session_id)?.resize(cols, rows)?)
            }
            Envelope::PtyClosed(PtyClosed { session_id, .. }) => {
                // Closing your own session never needs a capability.
                let session = self.inner.lock().remove(&(peer, session_id));
                if let Some(s) = session {
                    s.close();
                    info!(?peer, %session_id, "terminal session closed by peer");
                    Ok(())
                } else {
                    Err(AvPtyError::UnknownSession(session_id))
                }
            }
            _ => Err(AvPtyError::NotHandled),
        }
    }

    async fn open(
        &self,
        peer: CertFingerprint,
        granted: CapabilitySet,
        req: PtyOpenRequest,
        out: &mpsc::Sender<Envelope>,
    ) -> Result<(), AvPtyError> {
        let decision = |accepted, reason: Option<String>| {
            Envelope::PtyDecision(PtyOpenDecision {
                session_id: req.session_id,
                accepted,
                reason,
            })
        };
        let (session, events) = match self.try_spawn(peer, granted, req) {
            Ok(pair) => pair,
            Err(e) => {
                warn!(?peer, session_id = %req.session_id, reason = %e, "terminal session denied");
                out.send(decision(false, Some(e.to_string())))
                    .await
                    .map_err(|_| AvPtyError::PeerGone)?;
                return Ok(());
            }
        };
        if out.send(decision(true, None)).await.is_err() {
            session.close();
            self.inner.lock().remove(&(peer, req.session_id));
            return Err(AvPtyError::PeerGone);
        }
        info!(
            ?peer,
            session_id = %req.session_id,
            cols = req.cols,
            rows = req.rows,
            "terminal session opened"
        );
        tokio::spawn(pump_events(
            Arc::clone(&self.inner),
            (peer, req.session_id),
            events,
            out.clone(),
        ));
        Ok(())
    }

    fn try_spawn(
        &self,
        peer: CertFingerprint,
        granted: CapabilitySet,
        req: PtyOpenRequest,
    ) -> Result<(Arc<PtySession>, mpsc::Receiver<PtyEvent>), AvPtyError> {
        self.check_allowed(granted)?;
        req.validate()?;
        let mut sessions = self.inner.lock();
        if sessions.contains_key(&(peer, req.session_id)) {
            return Err(AvPtyError::Rejected("duplicate terminal session id"));
        }
        if sessions.keys().filter(|(p, _)| *p == peer).count() >= MAX_TERMINAL_SESSIONS_PER_PEER {
            return Err(AvPtyError::Rejected(
                "too many terminal sessions for this peer",
            ));
        }
        let (session, events) = PtySession::spawn(&PtyProgram::LoginShell, req.cols, req.rows)?;
        let session = Arc::new(session);
        sessions.insert((peer, req.session_id), Arc::clone(&session));
        Ok((session, events))
    }
}

/// PTY events -> `PtyOutput` (<= `MAX_PTY_CHUNK_BYTES`) and a final `PtyClosed`.
async fn pump_events(
    inner: Arc<HostInner>,
    key: SessionKey,
    mut events: mpsc::Receiver<PtyEvent>,
    out: mpsc::Sender<Envelope>,
) {
    let session_id = key.1;
    let mut seq = 0u64;
    let mut exit_code = None;
    while let Some(event) = events.recv().await {
        match event {
            PtyEvent::Output(bytes) => {
                for chunk in bytes.chunks(MAX_PTY_CHUNK_BYTES) {
                    seq += 1;
                    let msg = Envelope::PtyOutput(PtyOutput {
                        session_id,
                        seq,
                        data: chunk.to_vec(),
                    });
                    if out.send(msg).await.is_err() {
                        let gone = inner.lock().remove(&key);
                        if let Some(s) = gone {
                            s.close();
                        }
                        return;
                    }
                }
            }
            PtyEvent::Exited(code) => {
                exit_code = code;
                break;
            }
        }
    }
    inner.lock().remove(&key);
    let _ = out
        .send(Envelope::PtyClosed(PtyClosed {
            session_id,
            exit_code,
        }))
        .await;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Pending,
    Open,
    Denied(String),
    Closed(Option<i32>),
}

/// One terminal tab owned by this device.
#[derive(Debug, Clone)]
pub struct ClientSession {
    pub peer: CertFingerprint,
    pub state: SessionState,
    pub grid: TermGrid,
    last_seq: u64,
}

/// Viewer side: tracks sessions this device opened and renders their output.
#[derive(Debug, Default, Clone)]
pub struct TerminalClient {
    sessions: HashMap<Uuid, ClientSession>,
    order: Vec<Uuid>,
}

impl TerminalClient {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a session with `peer`; returns the id and the `PtyOpen` to send.
    pub fn open(&mut self, peer: CertFingerprint, cols: u16, rows: u16) -> (Uuid, Envelope) {
        let session_id = Uuid::new_v4();
        self.sessions.insert(
            session_id,
            ClientSession {
                peer,
                state: SessionState::Pending,
                grid: TermGrid::new(cols, rows),
                last_seq: 0,
            },
        );
        self.order.push(session_id);
        (
            session_id,
            Envelope::PtyOpen(PtyOpenRequest {
                session_id,
                cols,
                rows,
            }),
        )
    }

    #[must_use]
    pub fn session(&self, id: Uuid) -> Option<&ClientSession> {
        self.sessions.get(&id)
    }

    /// Tabs in opening order.
    pub fn sessions(&self) -> impl Iterator<Item = (Uuid, &ClientSession)> {
        self.order
            .iter()
            .filter_map(|id| self.sessions.get(id).map(|s| (*id, s)))
    }

    /// Remove a finished tab.
    pub fn forget(&mut self, id: Uuid) {
        self.sessions.remove(&id);
        self.order.retain(|x| *x != id);
    }

    fn owned_mut(&mut self, peer: CertFingerprint, id: Uuid) -> Option<&mut ClientSession> {
        self.sessions.get_mut(&id).filter(|s| s.peer == peer)
    }

    /// Apply an envelope from `peer`; returns the session it affected.
    pub fn handle(&mut self, peer: CertFingerprint, env: &Envelope) -> Result<Uuid, AvPtyError> {
        match env {
            Envelope::PtyDecision(d) => {
                let s = self
                    .owned_mut(peer, d.session_id)
                    .filter(|s| s.state == SessionState::Pending)
                    .ok_or(AvPtyError::Unsolicited("PtyDecision"))?;
                s.state = if d.accepted {
                    SessionState::Open
                } else {
                    SessionState::Denied(d.reason.clone().unwrap_or_else(|| "denied".into()))
                };
                Ok(d.session_id)
            }
            Envelope::PtyOutput(o) => {
                let s = self
                    .owned_mut(peer, o.session_id)
                    .filter(|s| s.state == SessionState::Open)
                    .ok_or(AvPtyError::Unsolicited("PtyOutput"))?;
                if o.seq <= s.last_seq {
                    return Err(AvPtyError::Rejected("stale or replayed PtyOutput seq"));
                }
                s.last_seq = o.seq;
                s.grid.feed(&o.data);
                Ok(o.session_id)
            }
            Envelope::PtyClosed(c) => {
                let s = self
                    .owned_mut(peer, c.session_id)
                    .ok_or(AvPtyError::Unsolicited("PtyClosed"))?;
                s.state = SessionState::Closed(c.exit_code);
                Ok(c.session_id)
            }
            _ => Err(AvPtyError::NotHandled),
        }
    }

    /// Keyboard bytes for an open session, split into protocol-sized messages.
    pub fn input(&self, id: Uuid, data: &[u8]) -> Result<Vec<Envelope>, AvPtyError> {
        let s = self.session(id).ok_or(AvPtyError::UnknownSession(id))?;
        if s.state != SessionState::Open {
            return Err(AvPtyError::Rejected("terminal session is not open"));
        }
        Ok(data
            .chunks(MAX_PTY_CHUNK_BYTES)
            .map(|c| {
                Envelope::PtyInput(PtyInput {
                    session_id: id,
                    data: c.to_vec(),
                })
            })
            .collect())
    }

    pub fn resize(&mut self, id: Uuid, cols: u16, rows: u16) -> Result<Envelope, AvPtyError> {
        let msg = PtyResize {
            session_id: id,
            cols,
            rows,
        };
        msg.validate()?;
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(AvPtyError::UnknownSession(id))?;
        s.grid.resize(cols, rows);
        Ok(Envelope::PtyResize(msg))
    }

    /// Mark the tab closed and return the `PtyClosed` that tells the host to kill the shell.
    pub fn close(&mut self, id: Uuid) -> Result<Envelope, AvPtyError> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(AvPtyError::UnknownSession(id))?;
        s.state = SessionState::Closed(None);
        Ok(Envelope::PtyClosed(PtyClosed {
            session_id: id,
            exit_code: None,
        }))
    }
}

/// Audio streams this device agreed to receive (`Capability::Audio` granted + enabled config).
#[derive(Debug, Default)]
pub struct AudioInbound {
    accepted: HashMap<SessionKey, AudioStreamConfig>,
}

impl AudioInbound {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register (`enabled`) or drop a stream announced by `peer`.
    pub fn on_config(
        &mut self,
        peer: CertFingerprint,
        granted: CapabilitySet,
        cfg: AudioStreamConfig,
    ) -> Result<(), AvPtyError> {
        granted.require(Capability::Audio)?;
        cfg.validate()?;
        let key = (peer, cfg.stream_id);
        if !cfg.enabled {
            self.accepted.remove(&key);
            info!(?peer, stream_id = %cfg.stream_id, "audio inbound stream stopped");
            return Ok(());
        }
        let live = self.accepted.keys().filter(|(p, _)| *p == peer).count();
        if !self.accepted.contains_key(&key) && live >= MAX_STREAMS_PER_PEER {
            return Err(AvPtyError::Rejected("too many audio streams for this peer"));
        }
        info!(
            ?peer,
            stream_id = %cfg.stream_id,
            sample_rate = cfg.sample_rate,
            channels = cfg.channels,
            "audio inbound stream accepted"
        );
        self.accepted.insert(key, cfg);
        Ok(())
    }

    /// Accept a PCM packet only for a stream this device accepted from `peer`.
    pub fn on_packet(
        &self,
        peer: CertFingerprint,
        packet: AudioPcmPacket,
    ) -> Result<(AudioStreamConfig, AudioPcmPacket), AvPtyError> {
        let cfg = self
            .accepted
            .get(&(peer, packet.stream_id))
            .ok_or(AvPtyError::Unsolicited("AudioPcm"))?;
        packet.validate()?;
        Ok((cfg.clone(), packet))
    }

    pub fn close_peer(&mut self, peer: &CertFingerprint) {
        self.accepted.retain(|(p, _), _| p != peer);
    }

    #[must_use]
    pub fn stream_count(&self, peer: &CertFingerprint) -> usize {
        self.accepted.keys().filter(|(p, _)| p == peer).count()
    }
}

/// Camera streams this device requested from peers; verifies every frame.
#[derive(Debug, Default)]
pub struct CameraInbound {
    requested: HashMap<SessionKey, (CameraStreamControl, u64)>,
}

impl CameraInbound {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a request and return the `CameraControl` to send to `peer`.
    pub fn request(
        &mut self,
        peer: CertFingerprint,
        control: CameraStreamControl,
    ) -> Result<Envelope, AvPtyError> {
        control.validate()?;
        let key = (peer, control.stream_id);
        if control.enabled {
            let live = self.requested.keys().filter(|(p, _)| *p == peer).count();
            if !self.requested.contains_key(&key) && live >= MAX_STREAMS_PER_PEER {
                return Err(AvPtyError::Rejected(
                    "too many camera streams for this peer",
                ));
            }
            self.requested.insert(key, (control.clone(), 0));
        } else {
            self.requested.remove(&key);
        }
        Ok(Envelope::CameraControl(control))
    }

    /// Accept one frame: stream requested from `peer`, geometry matches, BLAKE3 verifies.
    pub fn on_frame(
        &mut self,
        peer: CertFingerprint,
        meta: &CameraFrameMeta,
        payload: &[u8],
    ) -> Result<(), AvPtyError> {
        let (control, last_seq) = self
            .requested
            .get_mut(&(peer, meta.stream_id))
            .ok_or(AvPtyError::Unsolicited("CameraFrame"))?;
        if usize::try_from(meta.payload_len).ok() != Some(payload.len()) {
            return Err(AvPtyError::Rejected("camera payload length mismatch"));
        }
        if meta.width != control.width
            || meta.height != control.height
            || meta.format != control.format
        {
            return Err(AvPtyError::Rejected(
                "camera frame differs from requested format",
            ));
        }
        if blake3::Hash::from_bytes(meta.blake3_hash) != blake3::hash(payload) {
            return Err(AvPtyError::Rejected("camera frame BLAKE3 mismatch"));
        }
        if meta.seq <= *last_seq {
            return Err(AvPtyError::Rejected("stale or replayed camera frame"));
        }
        *last_seq = meta.seq;
        Ok(())
    }

    #[must_use]
    pub fn has_requested(&self, peer: CertFingerprint, stream_id: Uuid) -> bool {
        self.requested.contains_key(&(peer, stream_id))
    }

    pub fn close_peer(&mut self, peer: &CertFingerprint) {
        self.requested.retain(|(p, _), _| p != peer);
    }
}

/// Camera streams this device serves to peers (`Capability::Camera` granted).
#[derive(Debug, Default)]
pub struct CameraHost {
    streams: HashMap<SessionKey, CameraStreamControl>,
}

impl CameraHost {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a `CameraControl`; `Ok(true)` when the stream should now run, `Ok(false)` when stopped.
    pub fn on_control(
        &mut self,
        peer: CertFingerprint,
        granted: CapabilitySet,
        control: CameraStreamControl,
    ) -> Result<bool, AvPtyError> {
        granted.require(Capability::Camera)?;
        control.validate()?;
        let key = (peer, control.stream_id);
        if !control.enabled {
            self.streams.remove(&key);
            info!(?peer, stream_id = %control.stream_id, "camera host stream stopped");
            return Ok(false);
        }
        let live = self.streams.keys().filter(|(p, _)| *p == peer).count();
        if !self.streams.contains_key(&key) && live >= MAX_STREAMS_PER_PEER {
            return Err(AvPtyError::Rejected(
                "too many camera streams for this peer",
            ));
        }
        info!(
            ?peer,
            stream_id = %control.stream_id,
            width = control.width,
            height = control.height,
            fps = control.fps,
            "camera host stream started"
        );
        self.streams.insert(key, control);
        Ok(true)
    }

    #[must_use]
    pub fn stream(&self, peer: CertFingerprint, id: Uuid) -> Option<&CameraStreamControl> {
        self.streams.get(&(peer, id))
    }

    pub fn close_peer(&mut self, peer: &CertFingerprint) {
        self.streams.retain(|(p, _), _| p != peer);
    }

    #[must_use]
    pub fn stream_count(&self, peer: &CertFingerprint) -> usize {
        self.streams.keys().filter(|(p, _)| p == peer).count()
    }
}

const CAMERA_UNI_HEADER_BYTES: usize = 24;

/// Build and validate a `CameraFrameMeta` with its BLAKE3 digest over `payload`.
pub fn build_camera_frame_meta(
    stream_id: Uuid,
    seq: u64,
    format: FrameFormat,
    width: u32,
    height: u32,
    payload: &[u8],
) -> Result<CameraFrameMeta, AvPtyError> {
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| AvPtyError::Rejected("camera frame too large"))?;
    let meta = CameraFrameMeta {
        stream_id,
        seq,
        format,
        width,
        height,
        payload_len,
        blake3_hash: *blake3::hash(payload).as_bytes(),
    };
    meta.validate()?;
    Ok(meta)
}

/// Send `CameraFrame(meta)` on the control stream and `payload` on a QUIC uni-stream.
pub async fn send_camera_frame(
    sess: &QuicPeerSession,
    meta: &CameraFrameMeta,
    payload: &[u8],
) -> Result<(), AvPtyError> {
    meta.validate()?;
    if usize::try_from(meta.payload_len).ok() != Some(payload.len()) {
        return Err(AvPtyError::Rejected("camera payload length mismatch"));
    }
    if blake3::Hash::from_bytes(meta.blake3_hash) != blake3::hash(payload) {
        return Err(AvPtyError::Rejected("camera frame BLAKE3 mismatch"));
    }
    sess.send_control(&Envelope::CameraFrame(meta.clone()))
        .await?;
    let mut uni = sess
        .connection()
        .open_uni()
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    uni.write_all(meta.stream_id.as_bytes())
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    uni.write_all(&meta.seq.to_be_bytes())
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    uni.write_all(payload)
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    uni.finish()
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    Ok(())
}

/// Read the raw payload of one camera uni-stream matching `meta` without holding any lock across `.await`.
pub async fn read_camera_uni_payload(
    sess: &QuicPeerSession,
    meta: &CameraFrameMeta,
) -> Result<Vec<u8>, AvPtyError> {
    meta.validate()?;
    let mut uni = sess
        .connection()
        .accept_uni()
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    let mut hdr = [0u8; CAMERA_UNI_HEADER_BYTES];
    uni.read_exact(&mut hdr)
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()))?;
    let mut id_bytes = [0u8; 16];
    id_bytes.copy_from_slice(&hdr[..16]);
    let mut seq_bytes = [0u8; 8];
    seq_bytes.copy_from_slice(&hdr[16..24]);
    if Uuid::from_bytes(id_bytes) != meta.stream_id || u64::from_be_bytes(seq_bytes) != meta.seq {
        return Err(AvPtyError::Rejected("camera uni-stream header mismatch"));
    }
    uni.read_to_end(MAX_FRAME_PAYLOAD_BYTES as usize)
        .await
        .map_err(|e| ProtoError::Transport(e.to_string()).into())
}

/// Receive and BLAKE3-verify the payload for `meta`, rejecting unsolicited streams upfront.
pub async fn recv_camera_frame(
    sess: &QuicPeerSession,
    inbound: &mut CameraInbound,
    meta: &CameraFrameMeta,
) -> Result<Vec<u8>, AvPtyError> {
    meta.validate()?;
    let peer = sess.info().peer_fingerprint;
    if !inbound.has_requested(peer, meta.stream_id) {
        return Err(AvPtyError::Unsolicited("CameraFrame"));
    }
    let payload = read_camera_uni_payload(sess, meta).await?;
    inbound.on_frame(peer, meta, &payload)?;
    Ok(payload)
}

/// Gate + sequencer for `GamepadInput` datagrams from peers.
#[derive(Debug, Default)]
pub struct GamepadHost {
    last_seq: HashMap<(CertFingerprint, u8), u64>,
}

impl GamepadHost {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `Ok(Some(d))` for a fresh gamepad datagram; `Ok(None)` for stale/duplicate or other kinds.
    pub fn accept(
        &mut self,
        peer: CertFingerprint,
        granted: CapabilitySet,
        dgram: &KvmDatagram,
    ) -> Result<Option<KvmDatagram>, AvPtyError> {
        authorize_datagram(granted, dgram)?;
        let KvmDatagram::GamepadInput {
            controller_id, seq, ..
        } = *dgram
        else {
            return Ok(None);
        };
        if controller_id >= MAX_GAMEPADS {
            return Err(AvPtyError::Rejected("gamepad controller id out of range"));
        }
        let last = self.last_seq.entry((peer, controller_id)).or_insert(0);
        if seq <= *last {
            return Ok(None);
        }
        *last = seq;
        Ok(Some(*dgram))
    }

    pub fn close_peer(&mut self, peer: &CertFingerprint) {
        self.last_seq.retain(|(p, _), _| p != peer);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.last_seq.is_empty()
    }
}
