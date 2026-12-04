use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::Duration;

use bytes::Bytes;
use konnext_proto::error::ProtoError;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{
    Envelope, KvmDatagram, decode_datagram, decode_envelope, encode_datagram, encode_envelope,
};
use konnext_proto::offnet::{
    MAX_OFFNET_FRAME_BYTES, OffNetDirectionKey, OffNetRole, OffNetSessionKeys, OffNetSpakeHello,
    OffNetSpakeSession, ReplayWindow64, TransportKind, offnet_frame_aad, open_offnet_frame,
    seal_offnet_frame,
};
use konnext_proto::transport::{PeerSessionInfo, PeerTransport};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{Mutex, mpsc};
use tokio::task::AbortHandle;
use zeroize::{ZeroizeOnDrop, Zeroizing};

use crate::error::NetError;

pub const MAX_OFFNET_BULK_CHUNK_BYTES: usize = 192 * 1024;
pub const MAX_OFFNET_BULK_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OFFNET_WIRE_FRAME_BYTES: usize = MAX_OFFNET_FRAME_BYTES + 64;
const OFFNET_QUEUE_CAPACITY: usize = 256;
const MAX_CONCURRENT_BULK_ASSEMBLIES: usize = 8;
const BULK_CHUNK_HEADER_BYTES: usize = 20;
const SEQ_COUNTER_MASK: u64 = (1u64 << 62) - 1;
const OFFNET_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OffNetLane {
    Control = 1,
    Datagram = 2,
    Bulk = 3,
    Meta = 4,
}

impl OffNetLane {
    fn from_tag(tag: u8) -> Result<Self, ProtoError> {
        match tag {
            1 => Ok(Self::Control),
            2 => Ok(Self::Datagram),
            3 => Ok(Self::Bulk),
            4 => Ok(Self::Meta),
            _ => Err(ProtoError::Invalid("unknown off-net frame lane".into())),
        }
    }

    const fn seq_prefix(self) -> u64 {
        match self {
            Self::Control => 0u64 << 62,
            Self::Datagram => 1u64 << 62,
            Self::Bulk => 2u64 << 62,
            Self::Meta => 3u64 << 62,
        }
    }
}

#[derive(Clone)]
pub enum OffNetTrustPolicy {
    Pinned(Arc<RwLock<HashSet<CertFingerprint>>>),
    ExactPeer(CertFingerprint),
    PairAndPin(Arc<RwLock<HashSet<CertFingerprint>>>),
}

impl fmt::Debug for OffNetTrustPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pinned(_) => f.write_str("OffNetTrustPolicy::Pinned(..)"),
            Self::ExactPeer(fp) => f
                .debug_tuple("OffNetTrustPolicy::ExactPeer")
                .field(fp)
                .finish(),
            Self::PairAndPin(_) => f.write_str("OffNetTrustPolicy::PairAndPin(..)"),
        }
    }
}

#[derive(Clone)]
pub struct OffNetSessionConfig {
    pub transport: TransportKind,
    pub role: OffNetRole,
    pub local_fingerprint: CertFingerprint,
    pub shared_credential: Zeroizing<Vec<u8>>,
    pub trust_policy: OffNetTrustPolicy,
    pub remote_addr: SocketAddr,
}

impl fmt::Debug for OffNetSessionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OffNetSessionConfig")
            .field("transport", &self.transport)
            .field("role", &self.role)
            .field("local_fingerprint", &self.local_fingerprint)
            .field("shared_credential", &"[REDACTED]")
            .field("trust_policy", &self.trust_policy)
            .field("remote_addr", &self.remote_addr)
            .finish()
    }
}

impl OffNetSessionConfig {
    #[must_use]
    pub fn pinned(
        transport: TransportKind,
        role: OffNetRole,
        identity: &DeviceIdentity,
        shared_credential: Vec<u8>,
        pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
        remote_addr: SocketAddr,
    ) -> Self {
        Self {
            transport,
            role,
            local_fingerprint: identity.fingerprint(),
            shared_credential: Zeroizing::new(shared_credential),
            trust_policy: OffNetTrustPolicy::Pinned(pinned_peers),
            remote_addr,
        }
    }

    #[must_use]
    pub fn exact_peer(
        transport: TransportKind,
        role: OffNetRole,
        identity: &DeviceIdentity,
        shared_credential: Vec<u8>,
        expected_peer: CertFingerprint,
        remote_addr: SocketAddr,
    ) -> Self {
        Self {
            transport,
            role,
            local_fingerprint: identity.fingerprint(),
            shared_credential: Zeroizing::new(shared_credential),
            trust_policy: OffNetTrustPolicy::ExactPeer(expected_peer),
            remote_addr,
        }
    }

    #[must_use]
    pub fn pair_and_pin(
        transport: TransportKind,
        role: OffNetRole,
        identity: &DeviceIdentity,
        sas_or_secret: Vec<u8>,
        pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
        remote_addr: SocketAddr,
    ) -> Self {
        Self {
            transport,
            role,
            local_fingerprint: identity.fingerprint(),
            shared_credential: Zeroizing::new(sas_or_secret),
            trust_policy: OffNetTrustPolicy::PairAndPin(pinned_peers),
            remote_addr,
        }
    }
}

pub trait OffNetPacketLink: Send + Sync {
    fn send_packet(&self, packet: Vec<u8>) -> impl Future<Output = Result<(), NetError>> + Send;

    fn recv_packet(&self) -> impl Future<Output = Result<Vec<u8>, NetError>> + Send;
}

pub struct FramedAsyncStreamLink<S> {
    reader: Mutex<ReadHalf<S>>,
    writer: Mutex<WriteHalf<S>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> FramedAsyncStreamLink<S> {
    #[must_use]
    pub fn new(stream: S) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self {
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> OffNetPacketLink
    for FramedAsyncStreamLink<S>
{
    async fn send_packet(&self, packet: Vec<u8>) -> Result<(), NetError> {
        if packet.len() > MAX_OFFNET_WIRE_FRAME_BYTES {
            return Err(ProtoError::FrameTooLarge {
                size: packet.len(),
                max: MAX_OFFNET_WIRE_FRAME_BYTES,
            }
            .into());
        }
        let len = u32::try_from(packet.len()).map_err(|_| ProtoError::FrameTooLarge {
            size: packet.len(),
            max: MAX_OFFNET_WIRE_FRAME_BYTES,
        })?;
        let mut guard = self.writer.lock().await;
        guard.write_all(&len.to_be_bytes()).await?;
        guard.write_all(&packet).await?;
        guard.flush().await?;
        Ok(())
    }

    async fn recv_packet(&self) -> Result<Vec<u8>, NetError> {
        let mut guard = self.reader.lock().await;
        let mut len_buf = [0u8; 4];
        guard.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > MAX_OFFNET_WIRE_FRAME_BYTES {
            return Err(ProtoError::FrameTooLarge {
                size: len,
                max: MAX_OFFNET_WIRE_FRAME_BYTES,
            }
            .into());
        }
        let mut buf = vec![0u8; len];
        guard.read_exact(&mut buf).await?;
        Ok(buf)
    }
}

#[derive(ZeroizeOnDrop)]
pub struct AuthenticatedOffNetPeer {
    #[zeroize(skip)]
    pub transport: TransportKind,
    #[zeroize(skip)]
    pub role: OffNetRole,
    #[zeroize(skip)]
    pub local_fingerprint: CertFingerprint,
    #[zeroize(skip)]
    pub peer_fingerprint: CertFingerprint,
    #[zeroize(skip)]
    pub remote_addr: SocketAddr,
    tx_key: OffNetDirectionKey,
    rx_key: OffNetDirectionKey,
}

impl fmt::Debug for AuthenticatedOffNetPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthenticatedOffNetPeer")
            .field("transport", &self.transport)
            .field("role", &self.role)
            .field("local_fingerprint", &self.local_fingerprint)
            .field("peer_fingerprint", &self.peer_fingerprint)
            .field("remote_addr", &self.remote_addr)
            .finish_non_exhaustive()
    }
}

impl AuthenticatedOffNetPeer {
    fn clone_keys(&self) -> Self {
        Self {
            transport: self.transport,
            role: self.role,
            local_fingerprint: self.local_fingerprint,
            peer_fingerprint: self.peer_fingerprint,
            remote_addr: self.remote_addr,
            tx_key: self.tx_key.clone(),
            rx_key: self.rx_key.clone(),
        }
    }

    pub fn seal_with_seq(
        &self,
        lane: OffNetLane,
        counter: u64,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, ProtoError> {
        if counter > SEQ_COUNTER_MASK {
            return Err(ProtoError::Invalid(
                "off-net packet sequence counter exhausted".into(),
            ));
        }
        let seq = lane.seq_prefix() | counter;
        let aad = build_lane_aad(
            self.transport,
            self.local_fingerprint,
            self.peer_fingerprint,
            lane,
        );
        let sealed = seal_offnet_frame(&self.tx_key, seq, &aad, plaintext)?;
        let mut wire = Vec::with_capacity(1 + sealed.len());
        wire.push(lane as u8);
        wire.extend_from_slice(&sealed);
        Ok(wire)
    }

    pub fn open_with_replay(
        &self,
        expected_lane: Option<OffNetLane>,
        replay: &mut ReplayWindow64,
        wire: &[u8],
    ) -> Result<(OffNetLane, u64, Vec<u8>), ProtoError> {
        let (&tag, sealed) = wire
            .split_first()
            .ok_or_else(|| ProtoError::Invalid("empty off-net frame".into()))?;
        let lane = OffNetLane::from_tag(tag)?;
        if let Some(expected) = expected_lane
            && lane != expected
        {
            return Err(ProtoError::Invalid(
                "off-net packet arrived on unexpected lane".into(),
            ));
        }
        if sealed.len() < 8 {
            return Err(ProtoError::Invalid("off-net frame missing sequence".into()));
        }
        let seq = u64::from_be_bytes(
            sealed[..8]
                .try_into()
                .map_err(|_| ProtoError::Invalid("bad off-net sequence".into()))?,
        );
        if (seq & !SEQ_COUNTER_MASK) != lane.seq_prefix() {
            return Err(ProtoError::Invalid(
                "off-net frame sequence prefix mismatches lane".into(),
            ));
        }
        let aad = build_lane_aad(
            self.transport,
            self.peer_fingerprint,
            self.local_fingerprint,
            lane,
        );
        let (accepted_seq, plaintext) = open_offnet_frame(&self.rx_key, replay, &aad, sealed)?;
        Ok((lane, accepted_seq, plaintext))
    }
}

pub async fn perform_offnet_handshake<L: OffNetPacketLink + ?Sized>(
    link: &L,
    config: &OffNetSessionConfig,
) -> Result<AuthenticatedOffNetPeer, NetError> {
    tokio::time::timeout(
        OFFNET_HANDSHAKE_TIMEOUT,
        perform_offnet_handshake_inner(link, config),
    )
    .await
    .map_err(|_| NetError::Authentication("off-net handshake timed out".into()))?
}

async fn perform_offnet_handshake_inner<L: OffNetPacketLink + ?Sized>(
    link: &L,
    config: &OffNetSessionConfig,
) -> Result<AuthenticatedOffNetPeer, NetError> {
    if config.shared_credential.is_empty() {
        return Err(NetError::Pairing(
            "off-net SPAKE2 credential must not be empty".into(),
        ));
    }

    let (spake, local_hello) = OffNetSpakeSession::start(
        config.transport,
        config.local_fingerprint,
        &config.shared_credential,
    )?;

    let local_hello_env = Envelope::OffNetSpakeHello(local_hello.clone());
    let ((), peer_hello) = tokio::try_join!(
        send_handshake_envelope(link, &local_hello_env),
        recv_spake_hello(link)
    )?;

    if peer_hello.transport != config.transport {
        return Err(NetError::Authentication(format!(
            "off-net transport mismatch: expected {:?}, got {:?}",
            config.transport, peer_hello.transport
        )));
    }

    // Security invariant: enforce pinned fingerprint policy BEFORE finishing session or opening frames.
    verify_trust_policy_pre_auth(&config.trust_policy, peer_hello.sender_fingerprint)?;

    let (init_hello, resp_hello) = match config.role {
        OffNetRole::Initiator => (&local_hello, &peer_hello),
        OffNetRole::Responder => (&peer_hello, &local_hello),
    };
    let keys: OffNetSessionKeys = spake.finish(config.role, init_hello, resp_hello)?;

    let local_confirm =
        Envelope::OffNetAuthConfirm(keys.local_confirm(config.role, config.local_fingerprint));
    let ((), peer_confirm) = tokio::try_join!(
        send_handshake_envelope(link, &local_confirm),
        recv_auth_confirm(link)
    )?;

    if !keys.verify_peer_confirm(config.role, &peer_confirm, peer_hello.sender_fingerprint) {
        return Err(NetError::Authentication(
            "off-net AuthConfirm MAC or fingerprint mismatch".into(),
        ));
    }

    commit_trust_policy_post_auth(&config.trust_policy, peer_hello.sender_fingerprint)?;

    let tx_key = keys.directional(config.role, true).clone();
    let rx_key = keys.directional(config.role, false).clone();
    drop(keys);

    Ok(AuthenticatedOffNetPeer {
        transport: config.transport,
        role: config.role,
        local_fingerprint: config.local_fingerprint,
        peer_fingerprint: peer_hello.sender_fingerprint,
        remote_addr: config.remote_addr,
        tx_key,
        rx_key,
    })
}

pub type DatagramOutboundSink = Arc<dyn Fn(Vec<u8>) -> Result<(), ProtoError> + Send + Sync>;

pub struct OffNetDatagramBridge {
    pub outbound_sink: DatagramOutboundSink,
    pub inbound_rx: mpsc::Receiver<Vec<u8>>,
}

struct OutboundCrypto {
    auth: AuthenticatedOffNetPeer,
    control_seq: u64,
    datagram_seq: u64,
    bulk_seq: u64,
    bulk_transfer_id: u64,
}

impl OutboundCrypto {
    fn next_seq(counter: &mut u64) -> Result<u64, ProtoError> {
        let current = *counter;
        if current > SEQ_COUNTER_MASK {
            return Err(ProtoError::Invalid(
                "off-net lane sequence space exhausted".into(),
            ));
        }
        *counter += 1;
        Ok(current)
    }

    fn seal_control(&mut self, env: &Envelope) -> Result<Vec<u8>, ProtoError> {
        let encoded = encode_envelope(env)?;
        let seq = Self::next_seq(&mut self.control_seq)?;
        self.auth.seal_with_seq(OffNetLane::Control, seq, &encoded)
    }

    fn seal_datagram(&mut self, dgram: &KvmDatagram) -> Result<Vec<u8>, ProtoError> {
        let encoded = encode_datagram(dgram)?;
        let seq = Self::next_seq(&mut self.datagram_seq)?;
        self.auth.seal_with_seq(OffNetLane::Datagram, seq, &encoded)
    }

    fn seal_bulk_chunks(&mut self, payload: &[u8]) -> Result<Vec<Vec<u8>>, ProtoError> {
        if payload.len() > MAX_OFFNET_BULK_PAYLOAD_BYTES {
            return Err(ProtoError::FrameTooLarge {
                size: payload.len(),
                max: MAX_OFFNET_BULK_PAYLOAD_BYTES,
            });
        }
        let transfer_id = self.bulk_transfer_id;
        self.bulk_transfer_id = self.bulk_transfer_id.wrapping_add(1);

        let total_len = u32::try_from(payload.len()).map_err(|_| ProtoError::FrameTooLarge {
            size: payload.len(),
            max: MAX_OFFNET_BULK_PAYLOAD_BYTES,
        })?;
        let chunk_slices: Vec<&[u8]> = if payload.is_empty() {
            vec![&[]]
        } else {
            payload.chunks(MAX_OFFNET_BULK_CHUNK_BYTES).collect()
        };
        let total_chunks = u32::try_from(chunk_slices.len())
            .map_err(|_| ProtoError::Invalid("bulk chunk count overflow".into()))?;

        let mut out = Vec::with_capacity(chunk_slices.len());
        for (idx, slice) in chunk_slices.into_iter().enumerate() {
            let chunk_index = u32::try_from(idx)
                .map_err(|_| ProtoError::Invalid("bulk chunk index overflow".into()))?;
            let mut plain = Vec::with_capacity(BULK_CHUNK_HEADER_BYTES + slice.len());
            plain.extend_from_slice(&transfer_id.to_be_bytes());
            plain.extend_from_slice(&chunk_index.to_be_bytes());
            plain.extend_from_slice(&total_chunks.to_be_bytes());
            plain.extend_from_slice(&total_len.to_be_bytes());
            plain.extend_from_slice(slice);

            let seq = Self::next_seq(&mut self.bulk_seq)?;
            out.push(self.auth.seal_with_seq(OffNetLane::Bulk, seq, &plain)?);
        }
        Ok(out)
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

pub struct OffNetSession {
    info: PeerSessionInfo,
    transport: TransportKind,
    outbound: Arc<StdMutex<OutboundCrypto>>,
    stream_tx: mpsc::Sender<Vec<u8>>,
    datagram_sink: Option<DatagramOutboundSink>,
    control_rx: Mutex<mpsc::Receiver<Envelope>>,
    datagram_rx: Mutex<mpsc::Receiver<KvmDatagram>>,
    bulk_rx: Mutex<mpsc::Receiver<Bytes>>,
    rejected_frames: Arc<AtomicU64>,
    last_error: Arc<StdMutex<Option<String>>>,
    _tasks: TaskAbortGuard,
}

impl OffNetSession {
    pub async fn handshake_stream<S>(
        stream: S,
        config: OffNetSessionConfig,
    ) -> Result<Self, NetError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let link = Arc::new(FramedAsyncStreamLink::new(stream));
        Self::handshake_packet_link(link, config).await
    }

    pub async fn handshake_packet_link<L>(
        link: Arc<L>,
        config: OffNetSessionConfig,
    ) -> Result<Self, NetError>
    where
        L: OffNetPacketLink + 'static,
    {
        let auth = perform_offnet_handshake(link.as_ref(), &config).await?;
        Ok(Self::start_with_authenticated(auth, &link, None))
    }

    #[must_use]
    pub fn start_with_authenticated<L>(
        auth: AuthenticatedOffNetPeer,
        link: &Arc<L>,
        datagram_bridge: Option<OffNetDatagramBridge>,
    ) -> Self
    where
        L: OffNetPacketLink + 'static,
    {
        let info = PeerSessionInfo::new(auth.peer_fingerprint, auth.remote_addr);
        let transport = auth.transport;
        let rx_auth = auth.clone_keys();
        let dgram_rx_auth = auth.clone_keys();

        let outbound = Arc::new(StdMutex::new(OutboundCrypto {
            auth,
            control_seq: 0,
            datagram_seq: 0,
            bulk_seq: 0,
            bulk_transfer_id: 0,
        }));

        let (stream_tx, stream_rx) = mpsc::channel::<Vec<u8>>(OFFNET_QUEUE_CAPACITY);
        let (control_tx, control_rx) = mpsc::channel::<Envelope>(OFFNET_QUEUE_CAPACITY);
        let (datagram_tx, datagram_rx) = mpsc::channel::<KvmDatagram>(OFFNET_QUEUE_CAPACITY);
        let (bulk_tx, bulk_rx) = mpsc::channel::<Bytes>(OFFNET_QUEUE_CAPACITY);
        let rejected_frames = Arc::new(AtomicU64::new(0));
        let last_error = Arc::new(StdMutex::new(None));

        let mut tasks = vec![
            spawn_stream_writer(Arc::clone(link), stream_rx, Arc::clone(&last_error)),
            spawn_stream_reader(
                Arc::clone(link),
                rx_auth,
                control_tx,
                datagram_tx.clone(),
                bulk_tx,
                Arc::clone(&rejected_frames),
                Arc::clone(&last_error),
            ),
        ];

        let datagram_sink = datagram_bridge.map(|bridge| {
            tasks.push(spawn_datagram_receiver(
                dgram_rx_auth,
                bridge.inbound_rx,
                datagram_tx,
                Arc::clone(&rejected_frames),
            ));
            bridge.outbound_sink
        });

        Self {
            info,
            transport,
            outbound,
            stream_tx,
            datagram_sink,
            control_rx: Mutex::new(control_rx),
            datagram_rx: Mutex::new(datagram_rx),
            bulk_rx: Mutex::new(bulk_rx),
            rejected_frames,
            last_error,
            _tasks: TaskAbortGuard(tasks),
        }
    }

    pub async fn recv_bulk(&self) -> Result<Bytes, ProtoError> {
        let mut guard = self.bulk_rx.lock().await;
        if let Some(bytes) = guard.recv().await {
            Ok(bytes)
        } else {
            Err(self.closed_error("bulk stream closed"))
        }
    }

    #[must_use]
    pub fn rejected_frames_count(&self) -> u64 {
        self.rejected_frames.load(Ordering::Relaxed)
    }

    fn closed_error(&self, default_msg: &str) -> ProtoError {
        let recorded = self.last_error.lock().ok().and_then(|guard| guard.clone());
        ProtoError::Transport(recorded.unwrap_or_else(|| default_msg.to_string()))
    }
}

impl PeerTransport for OffNetSession {
    fn info(&self) -> &PeerSessionInfo {
        &self.info
    }

    fn transport_kind(&self) -> TransportKind {
        self.transport
    }

    async fn send_control(&self, envelope: &Envelope) -> Result<(), ProtoError> {
        let permit = self
            .stream_tx
            .reserve()
            .await
            .map_err(|_| self.closed_error("off-net control stream closed"))?;
        let sealed = {
            let mut guard = self
                .outbound
                .lock()
                .map_err(|_| ProtoError::Transport("outbound crypto lock poisoned".into()))?;
            guard.seal_control(envelope)?
        };
        permit.send(sealed);
        Ok(())
    }

    async fn recv_control(&self) -> Result<Envelope, ProtoError> {
        let mut guard = self.control_rx.lock().await;
        if let Some(env) = guard.recv().await {
            Ok(env)
        } else {
            Err(self.closed_error("control stream closed"))
        }
    }

    fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError> {
        if let Some(ref sink) = self.datagram_sink {
            let sealed = {
                let mut guard = self
                    .outbound
                    .lock()
                    .map_err(|_| ProtoError::Transport("outbound crypto lock poisoned".into()))?;
                guard.seal_datagram(datagram)?
            };
            return sink(sealed);
        }

        let permit = self
            .stream_tx
            .try_reserve()
            .map_err(|_| ProtoError::Transport("off-net datagram queue full or closed".into()))?;
        let sealed = {
            let mut guard = self
                .outbound
                .lock()
                .map_err(|_| ProtoError::Transport("outbound crypto lock poisoned".into()))?;
            guard.seal_datagram(datagram)?
        };
        permit.send(sealed);
        Ok(())
    }

    async fn recv_datagram(&self) -> Result<KvmDatagram, ProtoError> {
        let mut guard = self.datagram_rx.lock().await;
        if let Some(dgram) = guard.recv().await {
            Ok(dgram)
        } else {
            Err(self.closed_error("datagram lane closed"))
        }
    }

    async fn send_bulk(&self, payload: Bytes) -> Result<(), ProtoError> {
        let chunks = {
            let mut guard = self
                .outbound
                .lock()
                .map_err(|_| ProtoError::Transport("outbound crypto lock poisoned".into()))?;
            guard.seal_bulk_chunks(&payload)?
        };
        for chunk in chunks {
            self.stream_tx
                .send(chunk)
                .await
                .map_err(|_| self.closed_error("bulk stream closed"))?;
        }
        Ok(())
    }
}

fn build_lane_aad(
    transport: TransportKind,
    sender_fp: CertFingerprint,
    receiver_fp: CertFingerprint,
    lane: OffNetLane,
) -> [u8; 66] {
    let base = offnet_frame_aad(transport, sender_fp, receiver_fp);
    let mut out = [0u8; 66];
    out[..65].copy_from_slice(&base);
    out[65] = lane as u8;
    out
}

fn verify_trust_policy_pre_auth(
    policy: &OffNetTrustPolicy,
    peer_fp: CertFingerprint,
) -> Result<(), NetError> {
    match policy {
        OffNetTrustPolicy::Pinned(pins) => {
            let guard = pins
                .read()
                .map_err(|_| NetError::Pairing("pinned peers lock poisoned".into()))?;
            if !guard.contains(&peer_fp) {
                return Err(NetError::Authentication(format!(
                    "unpinned off-net peer rejected: {peer_fp:?}"
                )));
            }
            Ok(())
        }
        OffNetTrustPolicy::ExactPeer(expected) => {
            if !peer_fp.ct_eq(expected) {
                return Err(NetError::Authentication(format!(
                    "unexpected off-net peer fingerprint: {peer_fp:?}"
                )));
            }
            Ok(())
        }
        OffNetTrustPolicy::PairAndPin(_) => Ok(()),
    }
}

fn commit_trust_policy_post_auth(
    policy: &OffNetTrustPolicy,
    peer_fp: CertFingerprint,
) -> Result<(), NetError> {
    match policy {
        OffNetTrustPolicy::Pinned(pins) => {
            let guard = pins
                .read()
                .map_err(|_| NetError::Pairing("pinned peers lock poisoned".into()))?;
            if !guard.contains(&peer_fp) {
                return Err(NetError::Authentication(
                    "peer fingerprint removed from pins during handshake".into(),
                ));
            }
            Ok(())
        }
        OffNetTrustPolicy::ExactPeer(expected) => {
            if !peer_fp.ct_eq(expected) {
                return Err(NetError::Authentication("peer fingerprint mismatch".into()));
            }
            Ok(())
        }
        OffNetTrustPolicy::PairAndPin(pins) => {
            pins.write()
                .map_err(|_| NetError::Pairing("pinned peers lock poisoned".into()))?
                .insert(peer_fp);
            Ok(())
        }
    }
}

async fn send_handshake_envelope<L: OffNetPacketLink + ?Sized>(
    link: &L,
    env: &Envelope,
) -> Result<(), NetError> {
    let encoded = encode_envelope(env)?;
    link.send_packet(encoded).await
}

async fn recv_spake_hello<L: OffNetPacketLink + ?Sized>(
    link: &L,
) -> Result<OffNetSpakeHello, NetError> {
    let bytes = link.recv_packet().await?;
    let env = decode_envelope(&bytes)?;
    match env {
        Envelope::OffNetSpakeHello(hello) => Ok(hello),
        _ => Err(NetError::Authentication(
            "expected OffNetSpakeHello during off-net handshake".into(),
        )),
    }
}

async fn recv_auth_confirm<L: OffNetPacketLink + ?Sized>(
    link: &L,
) -> Result<konnext_proto::offnet::OffNetAuthConfirm, NetError> {
    let bytes = link.recv_packet().await?;
    let env = decode_envelope(&bytes)?;
    match env {
        Envelope::OffNetAuthConfirm(confirm) => Ok(confirm),
        _ => Err(NetError::Authentication(
            "expected OffNetAuthConfirm during off-net handshake".into(),
        )),
    }
}

fn record_error(slot: &StdMutex<Option<String>>, msg: &str) {
    if let Ok(mut guard) = slot.lock()
        && guard.is_none()
    {
        *guard = Some(msg.to_string());
    }
}

fn spawn_stream_writer<L: OffNetPacketLink + 'static>(
    link: Arc<L>,
    mut stream_rx: mpsc::Receiver<Vec<u8>>,
    last_error: Arc<StdMutex<Option<String>>>,
) -> AbortHandle {
    tokio::spawn(async move {
        while let Some(packet) = stream_rx.recv().await {
            if let Err(err) = link.send_packet(packet).await {
                record_error(&last_error, &err.to_string());
                break;
            }
        }
    })
    .abort_handle()
}

fn spawn_stream_reader<L: OffNetPacketLink + 'static>(
    link: Arc<L>,
    rx_auth: AuthenticatedOffNetPeer,
    control_tx: mpsc::Sender<Envelope>,
    datagram_tx: mpsc::Sender<KvmDatagram>,
    bulk_tx: mpsc::Sender<Bytes>,
    rejected_frames: Arc<AtomicU64>,
    last_error: Arc<StdMutex<Option<String>>>,
) -> AbortHandle {
    tokio::spawn(async move {
        let mut ctrl_replay = ReplayWindow64::new();
        let mut dgram_replay = ReplayWindow64::new();
        let mut bulk_replay = ReplayWindow64::new();
        let mut bulk_reassembler = BulkReassembler::default();

        loop {
            let wire = match link.recv_packet().await {
                Ok(pkt) => pkt,
                Err(err) => {
                    record_error(&last_error, &err.to_string());
                    break;
                }
            };
            let Some(&tag) = wire.first() else {
                rejected_frames.fetch_add(1, Ordering::Relaxed);
                record_error(&last_error, "empty off-net frame");
                break;
            };
            let lane = match OffNetLane::from_tag(tag) {
                Ok(lane) => lane,
                Err(err) => {
                    rejected_frames.fetch_add(1, Ordering::Relaxed);
                    record_error(&last_error, &err.to_string());
                    break;
                }
            };
            let replay = match lane {
                OffNetLane::Control => &mut ctrl_replay,
                OffNetLane::Datagram => &mut dgram_replay,
                OffNetLane::Bulk => &mut bulk_replay,
                OffNetLane::Meta => {
                    rejected_frames.fetch_add(1, Ordering::Relaxed);
                    record_error(&last_error, "unexpected post-handshake meta frame");
                    break;
                }
            };
            let (_, _, plaintext) = match rx_auth.open_with_replay(Some(lane), replay, &wire) {
                Ok(res) => res,
                Err(err) => {
                    rejected_frames.fetch_add(1, Ordering::Relaxed);
                    record_error(&last_error, &err.to_string());
                    break;
                }
            };

            let delivered = match lane {
                OffNetLane::Control => match decode_envelope(&plaintext) {
                    Ok(env) => control_tx.send(env).await.is_ok(),
                    Err(err) => {
                        rejected_frames.fetch_add(1, Ordering::Relaxed);
                        record_error(&last_error, &err.to_string());
                        false
                    }
                },
                OffNetLane::Datagram => match decode_datagram(&plaintext) {
                    Ok(dgram) => datagram_tx.send(dgram).await.is_ok(),
                    Err(err) => {
                        rejected_frames.fetch_add(1, Ordering::Relaxed);
                        record_error(&last_error, &err.to_string());
                        false
                    }
                },
                OffNetLane::Bulk => match bulk_reassembler.push_chunk(&plaintext) {
                    Ok(Some(bytes)) => bulk_tx.send(bytes).await.is_ok(),
                    Ok(None) => true,
                    Err(err) => {
                        rejected_frames.fetch_add(1, Ordering::Relaxed);
                        record_error(&last_error, &err.to_string());
                        false
                    }
                },
                OffNetLane::Meta => unreachable!(),
            };
            if !delivered {
                break;
            }
        }
    })
    .abort_handle()
}

fn spawn_datagram_receiver(
    dgram_rx_auth: AuthenticatedOffNetPeer,
    mut inbound_rx: mpsc::Receiver<Vec<u8>>,
    datagram_tx: mpsc::Sender<KvmDatagram>,
    rejected_frames: Arc<AtomicU64>,
) -> AbortHandle {
    tokio::spawn(async move {
        let mut dgram_replay = ReplayWindow64::new();
        while let Some(wire) = inbound_rx.recv().await {
            match dgram_rx_auth.open_with_replay(
                Some(OffNetLane::Datagram),
                &mut dgram_replay,
                &wire,
            ) {
                Ok((_, _, plaintext)) => match decode_datagram(&plaintext) {
                    Ok(dgram) => {
                        if datagram_tx.send(dgram).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        rejected_frames.fetch_add(1, Ordering::Relaxed);
                        tracing::warn!(%err, "rejected malformed off-net datagram");
                    }
                },
                Err(err) => {
                    // Reject spoofed/replayed/stale datagrams without killing session or poisoning ReplayWindow64.
                    rejected_frames.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(%err, "rejected unauthenticated or replayed off-net datagram");
                }
            }
        }
    })
    .abort_handle()
}

#[derive(Default)]
struct BulkReassembler {
    order: VecDeque<u64>,
    inflight: HashMap<u64, BulkAssembly>,
}

struct BulkAssembly {
    total_len: usize,
    total_chunks: usize,
    received: usize,
    slots: Vec<Option<Vec<u8>>>,
}

impl BulkReassembler {
    fn push_chunk(&mut self, plaintext: &[u8]) -> Result<Option<Bytes>, ProtoError> {
        if plaintext.len() < BULK_CHUNK_HEADER_BYTES {
            return Err(ProtoError::Invalid("bulk chunk header truncated".into()));
        }
        let transfer_id = u64::from_be_bytes(
            plaintext[0..8]
                .try_into()
                .map_err(|_| ProtoError::Invalid("bad bulk transfer_id".into()))?,
        );
        let chunk_index = u32::from_be_bytes(
            plaintext[8..12]
                .try_into()
                .map_err(|_| ProtoError::Invalid("bad bulk chunk_index".into()))?,
        ) as usize;
        let total_chunks = u32::from_be_bytes(
            plaintext[12..16]
                .try_into()
                .map_err(|_| ProtoError::Invalid("bad bulk total_chunks".into()))?,
        ) as usize;
        let total_len = u32::from_be_bytes(
            plaintext[16..20]
                .try_into()
                .map_err(|_| ProtoError::Invalid("bad bulk total_len".into()))?,
        ) as usize;
        let data = &plaintext[BULK_CHUNK_HEADER_BYTES..];

        if total_len > MAX_OFFNET_BULK_PAYLOAD_BYTES
            || total_chunks == 0
            || chunk_index >= total_chunks
            || total_chunks > MAX_OFFNET_BULK_PAYLOAD_BYTES
            || data.len() > total_len
        {
            return Err(ProtoError::Invalid(
                "bulk chunk metadata out of bounds".into(),
            ));
        }

        if total_chunks == 1 {
            if data.len() != total_len {
                return Err(ProtoError::Invalid(
                    "single bulk chunk length mismatch".into(),
                ));
            }
            return Ok(Some(Bytes::copy_from_slice(data)));
        }

        if !self.inflight.contains_key(&transfer_id) {
            if self.inflight.len() >= MAX_CONCURRENT_BULK_ASSEMBLIES
                && let Some(oldest) = self.order.pop_front()
            {
                self.inflight.remove(&oldest);
            }
            self.order.push_back(transfer_id);
            self.inflight.insert(
                transfer_id,
                BulkAssembly {
                    total_len,
                    total_chunks,
                    received: 0,
                    slots: vec![None; total_chunks],
                },
            );
        }

        let assembly = self
            .inflight
            .get_mut(&transfer_id)
            .ok_or_else(|| ProtoError::Invalid("missing bulk assembly".into()))?;
        if assembly.total_len != total_len || assembly.total_chunks != total_chunks {
            self.inflight.remove(&transfer_id);
            return Err(ProtoError::Invalid(
                "inconsistent bulk chunk metadata".into(),
            ));
        }
        if assembly.slots[chunk_index].is_some() {
            return Err(ProtoError::Invalid("duplicate bulk chunk index".into()));
        }
        assembly.slots[chunk_index] = Some(data.to_vec());
        assembly.received += 1;

        if assembly.received < assembly.total_chunks {
            return Ok(None);
        }

        let completed = self
            .inflight
            .remove(&transfer_id)
            .ok_or_else(|| ProtoError::Invalid("missing completed bulk assembly".into()))?;
        self.order.retain(|&id| id != transfer_id);

        let mut merged = Vec::with_capacity(completed.total_len);
        for slot in completed.slots {
            let part = slot.ok_or_else(|| ProtoError::Invalid("missing bulk chunk".into()))?;
            if merged.len() + part.len() > completed.total_len {
                return Err(ProtoError::Invalid(
                    "bulk reassembly length overflow".into(),
                ));
            }
            merged.extend_from_slice(&part);
        }
        if merged.len() != completed.total_len {
            return Err(ProtoError::Invalid(
                "bulk reassembly length mismatch".into(),
            ));
        }
        Ok(Some(Bytes::from(merged)))
    }
}
