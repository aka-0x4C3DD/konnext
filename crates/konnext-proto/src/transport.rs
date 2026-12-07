use std::future::Future;
use std::net::SocketAddr;

use bytes::Bytes;

use crate::error::ProtoError;
use crate::identity::CertFingerprint;
use crate::message::{Envelope, KvmDatagram};
pub use crate::offnet::TransportKind;

#[derive(Debug, Clone)]
pub struct PeerSessionInfo {
    pub peer_fingerprint: CertFingerprint,
    pub remote_addr: SocketAddr,
}

impl PeerSessionInfo {
    #[must_use]
    pub const fn new(peer_fingerprint: CertFingerprint, remote_addr: SocketAddr) -> Self {
        Self {
            peer_fingerprint,
            remote_addr,
        }
    }
}

/// Transport abstraction allowing `konnext-core` to run over QUIC (`konnext-net`),
/// Tailscale, BLE GATT (`blepipe`), or Wi-Fi Direct (`netlink`).
pub trait PeerTransport: Send + Sync {
    fn info(&self) -> &PeerSessionInfo;

    fn peer_cert_der(&self) -> Option<&[u8]> {
        None
    }

    fn transport_kind(&self) -> TransportKind {
        TransportKind::QuicLan
    }

    fn send_control(
        &self,
        envelope: &Envelope,
    ) -> impl Future<Output = Result<(), ProtoError>> + Send;

    fn recv_control(&self) -> impl Future<Output = Result<Envelope, ProtoError>> + Send;

    fn send_datagram(&self, datagram: &KvmDatagram) -> Result<(), ProtoError>;

    fn recv_datagram(&self) -> impl Future<Output = Result<KvmDatagram, ProtoError>> + Send;

    fn send_bulk(&self, payload: Bytes) -> impl Future<Output = Result<(), ProtoError>> + Send;
}
