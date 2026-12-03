use std::io;

use konnext_net::error::NetError;
use konnext_platform::error::PlatformError;
use konnext_proto::AccessDenied;
use konnext_proto::error::ProtoError;
use konnext_proto::identity::CertFingerprint;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("platform error: {0}")]
    Platform(#[from] PlatformError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    AccessDenied(#[from] AccessDenied),
    #[error("unknown peer: {0:?}")]
    PeerNotFound(CertFingerprint),
    #[error("peer {0:?} is not currently connected")]
    NotConnected(CertFingerprint),
}
