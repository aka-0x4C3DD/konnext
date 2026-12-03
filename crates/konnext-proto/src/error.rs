use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("identity error: {0}")]
    Identity(String),
    #[error("invalid hex fingerprint")]
    InvalidFingerprint,
    #[error("pairing failed: {0}")]
    Pairing(String),
    #[error("invalid or expired QR payload: {0}")]
    InvalidQr(String),
    #[error("wire frame exceeds maximum size ({size} > {max})")]
    FrameTooLarge { size: usize, max: usize },
    #[error("invalid wire message: {0}")]
    Invalid(String),
    #[error("wire serialization failed: {0}")]
    Wire(#[from] postcard::Error),
    #[error("transport closed: {0}")]
    Transport(String),
}
