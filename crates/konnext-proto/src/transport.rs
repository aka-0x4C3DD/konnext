use std::future::Future;
use std::net::SocketAddr;

use bytes::Bytes;

use crate::error::ProtoError;
use crate::identity::CertFingerprint;
use crate::message::{Envelope, KvmDatagram};

#[derive(Debug, Clone)]
pub struct PeerSessionInfo {
    pub peer_fingerprint: CertFingerprint,
    pub remote_addr: SocketAddr,
}

/// Transport abstraction allowing `konnext-core` to run over QUIC (`konnext-net`)
/// or an optional protocol adapter (`konnext-compat-twindesk` in Phase 4).
pub trait PeerTransport: Send + Sync {
    fn info(&self) -> &PeerSessionInfo;

    fn send_control(
        &self,
        envelope: &Envelope,
    ) -> impl Future<Output = Result<(), ProtoError>> + Send;

    fn recv_control(&self) -> impl Future<Output = Result<Envelope, ProtoError>> + Send;

    fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError>;

    fn recv_datagram(&self) -> impl Future<Output = Result<KvmDatagram, ProtoError>> + Send;

    fn send_bulk(&self, payload: Bytes) -> impl Future<Output = Result<(), ProtoError>> + Send;
}
