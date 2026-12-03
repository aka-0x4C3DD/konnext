use std::io;
use std::path::PathBuf;

use konnext_proto::error::ProtoError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error("keyring error: {0}")]
    Keyring(String),
    #[error("insecure identity file permissions on {0} (expected 0600)")]
    InsecurePermissions(PathBuf),
    #[error("clipboard error: {0}")]
    Clipboard(String),
    #[error("clipboard item marked concealed by password manager")]
    ConcealedClipboard,
    #[error("display/KVM error: {0}")]
    DisplayKvm(String),
    #[error("tray error: {0}")]
    Tray(String),
    #[error("single-instance error: {0}")]
    SingleInstance(String),
}
