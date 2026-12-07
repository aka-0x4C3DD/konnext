use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use konnext_proto::error::ProtoError;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity, PinnedPeerVerifier, VerifyMode};
use konnext_proto::message::{
    Envelope, KvmDatagram, MAX_CONTROL_FRAME_BYTES, PeerOs, decode_datagram, decode_envelope,
    encode_datagram, encode_envelope,
};
use konnext_proto::pairing::SpakePairing;
use konnext_proto::transport::{PeerSessionInfo, PeerTransport};
use konnext_proto::{CapabilitySet, PROTOCOL_VERSION};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{
    ClientConfig, Connection, Endpoint, RecvStream, SendStream, ServerConfig, TransportConfig,
};
use rustls::pki_types::CertificateDer;
use tokio::sync::Mutex;

use crate::error::NetError;
use crate::net_guard::{PairingRateLimiter, is_private_or_tailscale_ip};

const ALPN_KONNEXT: &[u8] = b"konnext/1";
const ALPN_PAIRING: &[u8] = b"konnext-pair/1";

#[derive(Debug, Clone)]
pub struct LocalDeviceMeta {
    pub device_name: String,
    pub os: PeerOs,
}

#[derive(Clone)]
pub struct KonnextEndpoint {
    endpoint: Endpoint,
    identity: Arc<DeviceIdentity>,
    pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
    local_meta: LocalDeviceMeta,
    allow_wan: bool,
    rate_limiter: Arc<StdMutex<PairingRateLimiter>>,
}

impl KonnextEndpoint {
    pub fn bind(
        identity: Arc<DeviceIdentity>,
        bind_addr: SocketAddr,
        pinned_peers: Arc<RwLock<HashSet<CertFingerprint>>>,
        local_meta: LocalDeviceMeta,
        allow_wan: bool,
    ) -> Result<Self, NetError> {
        let server_cfg = build_server_config(
            &identity,
            VerifyMode::Pinned(Arc::clone(&pinned_peers)),
            ALPN_KONNEXT,
        )?;
        let endpoint = Endpoint::server(server_cfg, bind_addr)?;
        Ok(Self {
            endpoint,
            identity,
            pinned_peers,
            local_meta,
            allow_wan,
            rate_limiter: Arc::new(StdMutex::new(PairingRateLimiter::new(
                5,
                Duration::from_secs(60),
                Duration::from_secs(60),
            ))),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        Ok(self.endpoint.local_addr()?)
    }

    pub async fn connect_pinned(&self, addr: SocketAddr) -> Result<QuicPeerSession, NetError> {
        self.check_addr(addr)?;
        let client_cfg = build_client_config(
            &self.identity,
            VerifyMode::Pinned(Arc::clone(&self.pinned_peers)),
            ALPN_KONNEXT,
        )?;
        let connecting = self
            .endpoint
            .connect_with(client_cfg, addr, "konnext.internal")
            .map_err(|e| NetError::Connect(e.to_string()))?;
        let conn = connecting
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        write_envelope(
            &mut send,
            &Envelope::Hello {
                protocol_version: PROTOCOL_VERSION,
                device_id: self.identity.device_id(),
                device_name: self.local_meta.device_name.clone(),
                os: self.local_meta.os,
            },
        )
        .await?;
        let Envelope::Welcome { .. } = read_envelope(&mut recv).await? else {
            return Err(NetError::Connection("expected Welcome frame".into()));
        };
        Ok(QuicPeerSession::new(conn, send, recv, peer_fp))
    }

    pub async fn accept_pinned_session(&self) -> Result<QuicPeerSession, NetError> {
        let incoming = self
            .endpoint
            .accept()
            .await
            .ok_or_else(|| NetError::Connection("endpoint closed".into()))?;
        let remote = incoming.remote_address();
        self.check_addr(remote)?;
        let conn = incoming
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        let (mut send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        let Envelope::Hello { .. } = read_envelope(&mut recv).await? else {
            return Err(NetError::Connection("expected Hello frame".into()));
        };
        write_envelope(
            &mut send,
            &Envelope::Welcome {
                protocol_version: PROTOCOL_VERSION,
                device_id: self.identity.device_id(),
                device_name: self.local_meta.device_name.clone(),
                os: self.local_meta.os,
                granted_to_peer: CapabilitySet::default_desk(),
            },
        )
        .await?;
        Ok(QuicPeerSession::new(conn, send, recv, peer_fp))
    }

    pub async fn pair_with(
        &self,
        addr: SocketAddr,
        sas_code: String,
        requested_caps: CapabilitySet,
    ) -> Result<CertFingerprint, NetError> {
        self.check_addr(addr)?;
        let client_cfg =
            build_client_config(&self.identity, VerifyMode::PairingUnpinned, ALPN_PAIRING)?;
        let connecting = self
            .endpoint
            .connect_with(client_cfg, addr, "konnext.internal")
            .map_err(|e| NetError::Connect(e.to_string()))?;
        let conn = connecting
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;

        let (spake, msg_a) = SpakePairing::start(&sas_code);
        write_envelope(
            &mut send,
            &Envelope::PairInit {
                device_id: self.identity.device_id(),
                device_name: self.local_meta.device_name.clone(),
                os: self.local_meta.os,
                spake_msg: msg_a,
            },
        )
        .await?;

        let Envelope::PairReply {
            spake_msg: msg_b,
            confirm_mac: peer_mac,
            ..
        } = read_envelope(&mut recv).await?
        else {
            return Err(NetError::Pairing("expected PairReply".into()));
        };

        let keys = spake.finish(&msg_b, self.identity.fingerprint(), peer_fp)?;
        let mac_ok = keys.verify_peer_mac(&peer_mac);

        write_envelope(
            &mut send,
            &Envelope::PairFinalize {
                confirm_mac: keys.local_confirm_mac,
                requested_caps,
            },
        )
        .await?;

        let outcome = read_envelope(&mut recv).await?;
        conn.close(0u32.into(), b"pair-done");

        if !mac_ok {
            return Err(NetError::Pairing("SAS confirmation MAC mismatch".into()));
        }
        match outcome {
            Envelope::PairOutcome {
                accepted: true,
                peer_fingerprint,
                ..
            } if peer_fingerprint == peer_fp => {
                self.pinned_peers
                    .write()
                    .map_err(|_| NetError::Pairing("pin lock poisoned".into()))?
                    .insert(peer_fp);
                Ok(peer_fp)
            }
            Envelope::PairOutcome { reason, .. } => Err(NetError::Pairing(
                reason.unwrap_or_else(|| "rejected".into()),
            )),
            _ => Err(NetError::Pairing("unexpected pairing outcome".into())),
        }
    }

    pub async fn accept_pairing_once(
        &self,
        sas_code: String,
        granted_caps: CapabilitySet,
    ) -> Result<CertFingerprint, NetError> {
        let incoming = self
            .endpoint
            .accept()
            .await
            .ok_or_else(|| NetError::Connection("endpoint closed".into()))?;
        let remote = incoming.remote_address();
        self.check_addr(remote)?;

        {
            let mut guard = self
                .rate_limiter
                .lock()
                .map_err(|_| NetError::Pairing("limiter poisoned".into()))?;
            if !guard.check_and_record(remote.ip(), Instant::now()) {
                incoming.refuse();
                return Err(NetError::Pairing("rate limit exceeded".into()));
            }
        }

        let pairing_cfg =
            build_server_config(&self.identity, VerifyMode::PairingUnpinned, ALPN_PAIRING)?;
        let conn = incoming
            .accept_with(Arc::new(pairing_cfg))
            .map_err(|e| NetError::Connection(e.to_string()))?
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        let peer_fp = peer_cert_fingerprint(&conn)?;
        let (mut send, mut recv) = conn
            .accept_bi()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;

        let Envelope::PairInit {
            spake_msg: msg_a, ..
        } = read_envelope(&mut recv).await?
        else {
            return Err(NetError::Pairing("expected PairInit".into()));
        };

        let (spake, msg_b) = SpakePairing::start(&sas_code);
        let keys = spake.finish(&msg_a, self.identity.fingerprint(), peer_fp)?;

        write_envelope(
            &mut send,
            &Envelope::PairReply {
                device_id: self.identity.device_id(),
                device_name: self.local_meta.device_name.clone(),
                os: self.local_meta.os,
                spake_msg: msg_b,
                confirm_mac: keys.local_confirm_mac,
            },
        )
        .await?;

        let Envelope::PairFinalize {
            confirm_mac: client_mac,
            ..
        } = read_envelope(&mut recv).await?
        else {
            return Err(NetError::Pairing("expected PairFinalize".into()));
        };

        let accepted = keys.verify_peer_mac(&client_mac);
        write_envelope(
            &mut send,
            &Envelope::PairOutcome {
                accepted,
                granted_to_peer: if accepted {
                    granted_caps
                } else {
                    CapabilitySet::empty()
                },
                peer_fingerprint: self.identity.fingerprint(),
                reason: (!accepted).then(|| "SAS mismatch".to_string()),
            },
        )
        .await?;
        let _ = send.finish();
        // Give the client a moment to read PairOutcome before tearing down the socket.
        tokio::time::sleep(Duration::from_millis(25)).await;

        if !accepted {
            return Err(NetError::Pairing("SAS confirmation MAC mismatch".into()));
        }

        self.pinned_peers
            .write()
            .map_err(|_| NetError::Pairing("pin lock poisoned".into()))?
            .insert(peer_fp);
        Ok(peer_fp)
    }

    fn check_addr(&self, addr: SocketAddr) -> Result<(), NetError> {
        if !self.allow_wan && !is_private_or_tailscale_ip(addr.ip()) {
            return Err(NetError::AddressBlocked(addr.ip()));
        }
        Ok(())
    }
}

pub struct QuicPeerSession {
    conn: Connection,
    send: Mutex<SendStream>,
    recv: Mutex<RecvStream>,
    info: PeerSessionInfo,
    peer_cert_der: Option<Vec<u8>>,
}

impl QuicPeerSession {
    #[must_use]
    pub fn new(
        conn: Connection,
        send: SendStream,
        recv: RecvStream,
        peer_fingerprint: CertFingerprint,
    ) -> Self {
        let peer_cert_der = extract_peer_cert_der(&conn).ok();
        let info = PeerSessionInfo {
            peer_fingerprint,
            remote_addr: conn.remote_address(),
        };
        Self {
            conn,
            send: Mutex::new(send),
            recv: Mutex::new(recv),
            info,
            peer_cert_der,
        }
    }

    #[must_use]
    pub const fn connection(&self) -> &Connection {
        &self.conn
    }

    #[must_use]
    pub fn protocol_version(&self) -> u16 {
        PROTOCOL_VERSION
    }
}

impl PeerTransport for QuicPeerSession {
    fn info(&self) -> &PeerSessionInfo {
        &self.info
    }

    fn peer_cert_der(&self) -> Option<&[u8]> {
        self.peer_cert_der.as_deref()
    }

    async fn send_control(&self, envelope: &Envelope) -> Result<(), ProtoError> {
        let mut guard = self.send.lock().await;
        write_envelope(&mut guard, envelope)
            .await
            .map_err(|e| ProtoError::Transport(e.to_string()))
    }

    async fn recv_control(&self) -> Result<Envelope, ProtoError> {
        let mut guard = self.recv.lock().await;
        read_envelope(&mut guard)
            .await
            .map_err(|e| ProtoError::Transport(e.to_string()))
    }

    fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError> {
        let bytes = encode_datagram(datagram)?;
        self.conn
            .send_datagram(Bytes::from(bytes))
            .map_err(|e| ProtoError::Transport(e.to_string()))
    }

    async fn recv_datagram(&self) -> Result<KvmDatagram, ProtoError> {
        let bytes = self
            .conn
            .read_datagram()
            .await
            .map_err(|e| ProtoError::Transport(e.to_string()))?;
        decode_datagram(&bytes)
    }

    async fn send_bulk(&self, payload: Bytes) -> Result<(), ProtoError> {
        let mut send = self
            .conn
            .open_uni()
            .await
            .map_err(|e| ProtoError::Transport(e.to_string()))?;
        send.write_all(&payload)
            .await
            .map_err(|e| ProtoError::Transport(e.to_string()))?;
        send.finish()
            .map_err(|e| ProtoError::Transport(e.to_string()))?;
        Ok(())
    }
}

fn build_server_config(
    identity: &DeviceIdentity,
    verify_mode: VerifyMode,
    alpn: &[u8],
) -> Result<ServerConfig, NetError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedPeerVerifier::new(verify_mode));
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(identity.rustls_cert_chain(), identity.rustls_private_key())
        .map_err(|e| NetError::Tls(e.to_string()))?;
    tls.alpn_protocols = vec![alpn.to_vec()];
    tls.max_early_data_size = 0;

    let quic_tls = QuicServerConfig::try_from(tls).map_err(|e| NetError::Tls(e.to_string()))?;
    let mut cfg = ServerConfig::with_crypto(Arc::new(quic_tls));
    cfg.transport_config(Arc::new(default_transport_config()));
    Ok(cfg)
}

fn build_client_config(
    identity: &DeviceIdentity,
    verify_mode: VerifyMode,
    alpn: &[u8],
) -> Result<ClientConfig, NetError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedPeerVerifier::new(verify_mode));
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(identity.rustls_cert_chain(), identity.rustls_private_key())
        .map_err(|e| NetError::Tls(e.to_string()))?;
    tls.alpn_protocols = vec![alpn.to_vec()];

    let quic_tls = QuicClientConfig::try_from(tls).map_err(|e| NetError::Tls(e.to_string()))?;
    let mut cfg = ClientConfig::new(Arc::new(quic_tls));
    cfg.transport_config(Arc::new(default_transport_config()));
    Ok(cfg)
}

fn default_transport_config() -> TransportConfig {
    let mut t = TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    t.max_idle_timeout(Some(
        Duration::from_secs(30)
            .try_into()
            .expect("valid idle timeout"),
    ));
    t.datagram_receive_buffer_size(Some(64 * 1024));
    t
}

fn extract_peer_cert_der(conn: &Connection) -> Result<Vec<u8>, NetError> {
    let identity = conn
        .peer_identity()
        .ok_or_else(|| NetError::Tls("peer presented no certificate".into()))?;
    let certs = identity
        .downcast::<Vec<CertificateDer<'static>>>()
        .map_err(|_| NetError::Tls("unexpected peer identity type".into()))?;
    let first = certs
        .first()
        .ok_or_else(|| NetError::Tls("empty peer certificate chain".into()))?;
    Ok(first.as_ref().to_vec())
}

fn peer_cert_fingerprint(conn: &Connection) -> Result<CertFingerprint, NetError> {
    Ok(CertFingerprint::from_der(&extract_peer_cert_der(conn)?))
}

async fn write_envelope(send: &mut SendStream, env: &Envelope) -> Result<(), NetError> {
    let payload = encode_envelope(env)?;
    let len = u32::try_from(payload.len()).map_err(|_| ProtoError::FrameTooLarge {
        size: payload.len(),
        max: MAX_CONTROL_FRAME_BYTES,
    })?;
    send.write_all(&len.to_be_bytes())
        .await
        .map_err(|e| NetError::Connection(e.to_string()))?;
    send.write_all(&payload)
        .await
        .map_err(|e| NetError::Connection(e.to_string()))?;
    Ok(())
}

async fn read_envelope(recv: &mut RecvStream) -> Result<Envelope, NetError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| NetError::Connection(e.to_string()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: len,
            max: MAX_CONTROL_FRAME_BYTES,
        }
        .into());
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| NetError::Connection(e.to_string()))?;
    Ok(decode_envelope(&buf)?)
}
