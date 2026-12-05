use std::io;

use konnext_proto::error::ProtoError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("tls configuration error: {0}")]
    Tls(String),
    #[error("quic connect error: {0}")]
    Connect(String),
    #[error("quic connection error: {0}")]
    Connection(String),
    #[error("remote address {0} blocked by LAN/Tailscale policy")]
    AddressBlocked(std::net::IpAddr),
    #[error("pairing rejected or rate limited: {0}")]
    Pairing(String),
    #[error("unsafe destination path rejected: {0}")]
    UnsafePath(String),
    #[error("file integrity mismatch (BLAKE3 verification failed)")]
    IntegrityMismatch,
    #[error("discovery error: {0}")]
    Discovery(String),
    #[error("bluetooth error: {0}")]
    Bluetooth(String),
    #[error("wi-fi direct error: {0}")]
    WifiDirect(String),
    #[error("off-net authentication failed: {0}")]
    Authentication(String),
    #[error("off-net transport unavailable: {0}")]
    Unavailable(String),
    #[error("phonenet error: {0}")]
    PhoneNet(String),
    #[error("usb/adb error: {0}")]
    UsbAdb(String),
}
