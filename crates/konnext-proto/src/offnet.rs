use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::aead::array::Array;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::PROTOCOL_VERSION;
use crate::error::ProtoError;
use crate::identity::CertFingerprint;
use crate::message::MAX_CONTROL_FRAME_BYTES;
use crate::screen::check;

pub const MAX_SPAKE_MSG_BYTES: usize = 128;
pub const MAX_OFFNET_FRAME_BYTES: usize = MAX_CONTROL_FRAME_BYTES;
const AEAD_TAG_BYTES: usize = 16;
const SEQ_PREFIX_BYTES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TransportKind {
    #[default]
    QuicLan,
    Tailscale,
    BleGatt,
    WifiDirect,
}

impl TransportKind {
    #[must_use]
    pub const fn is_offnet(self) -> bool {
        matches!(self, Self::BleGatt | Self::WifiDirect)
    }

    #[must_use]
    pub const fn max_datagram_bytes(self) -> usize {
        match self {
            Self::BleGatt => 512,
            Self::QuicLan => 1_200,
            Self::Tailscale => 1_280,
            Self::WifiDirect => 1_400,
        }
    }

    #[must_use]
    const fn tag_byte(self) -> u8 {
        match self {
            Self::QuicLan => 1,
            Self::Tailscale => 2,
            Self::BleGatt => 3,
            Self::WifiDirect => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffNetRole {
    Initiator,
    Responder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffNetSpakeHello {
    pub protocol_version: u16,
    pub transport: TransportKind,
    pub sender_fingerprint: CertFingerprint,
    pub session_nonce: [u8; 32],
    pub spake_msg: Vec<u8>,
}

impl OffNetSpakeHello {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.protocol_version == PROTOCOL_VERSION
                && !self.spake_msg.is_empty()
                && self.spake_msg.len() <= MAX_SPAKE_MSG_BYTES,
            "off-net SPAKE hello invalid or out of bounds",
        )
    }

    /// Encode an unambiguous, length-prefixed handshake transcript context binding both peers.
    pub fn transcript_context(initiator: &Self, responder: &Self) -> Result<Vec<u8>, ProtoError> {
        initiator.validate()?;
        responder.validate()?;
        let i_len = u16::try_from(initiator.spake_msg.len())
            .map_err(|_| ProtoError::Invalid("initiator spake_msg too large".into()))?;
        let r_len = u16::try_from(responder.spake_msg.len())
            .map_err(|_| ProtoError::Invalid("responder spake_msg too large".into()))?;

        let mut out = Vec::with_capacity(
            32 + 2 + 2 + 64 + 64 + initiator.spake_msg.len() + responder.spake_msg.len() + 4,
        );
        out.extend_from_slice(b"org.konnext.Konnext.offnet.xscript.v1");
        out.extend_from_slice(&initiator.protocol_version.to_be_bytes());
        out.push(initiator.transport.tag_byte());
        out.extend_from_slice(&initiator.sender_fingerprint.0);
        out.extend_from_slice(&initiator.session_nonce);
        out.extend_from_slice(&i_len.to_be_bytes());
        out.extend_from_slice(&initiator.spake_msg);

        out.extend_from_slice(&responder.protocol_version.to_be_bytes());
        out.push(responder.transport.tag_byte());
        out.extend_from_slice(&responder.sender_fingerprint.0);
        out.extend_from_slice(&responder.session_nonce);
        out.extend_from_slice(&r_len.to_be_bytes());
        out.extend_from_slice(&responder.spake_msg);
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffNetAuthConfirm {
    pub sender_fingerprint: CertFingerprint,
    pub confirm_mac: [u8; 32],
}

const OFFNET_SPAKE_CONTEXT: &[u8] = b"org.konnext.Konnext.offnet.spake.v1";

pub struct OffNetSpakeSession {
    state: Spake2<Ed25519Group>,
}

impl OffNetSpakeSession {
    pub fn start(
        transport: TransportKind,
        local_fp: CertFingerprint,
        shared_credential: &[u8],
    ) -> Result<(Self, OffNetSpakeHello), ProtoError> {
        if shared_credential.is_empty() {
            return Err(ProtoError::Pairing(
                "off-net SPAKE2 credential must not be empty".into(),
            ));
        }
        let mut session_nonce = [0u8; 32];
        rustls::crypto::ring::default_provider()
            .secure_random
            .fill(&mut session_nonce)
            .map_err(|_| ProtoError::Pairing("CSPRNG failure".into()))?;
        let (state, spake_msg) = Spake2::<Ed25519Group>::start_symmetric(
            &Password::new(shared_credential),
            &Identity::new(OFFNET_SPAKE_CONTEXT),
        );
        let hello = OffNetSpakeHello {
            protocol_version: PROTOCOL_VERSION,
            transport,
            sender_fingerprint: local_fp,
            session_nonce,
            spake_msg,
        };
        Ok((Self { state }, hello))
    }

    pub fn finish(
        self,
        local_role: OffNetRole,
        initiator_hello: &OffNetSpakeHello,
        responder_hello: &OffNetSpakeHello,
    ) -> Result<OffNetSessionKeys, ProtoError> {
        let transcript = OffNetSpakeHello::transcript_context(initiator_hello, responder_hello)?;
        let peer_hello = match local_role {
            OffNetRole::Initiator => responder_hello,
            OffNetRole::Responder => initiator_hello,
        };
        let mut shared = self
            .state
            .finish(&peer_hello.spake_msg)
            .map_err(|e| ProtoError::Pairing(format!("off-net SPAKE2 finish failed: {e:?}")))?;
        let res = derive_offnet_session_keys(
            &shared,
            initiator_hello.sender_fingerprint,
            responder_hello.sender_fingerprint,
            &transcript,
        );
        shared.zeroize();
        res
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct OffNetDirectionKey {
    key: Zeroizing<[u8; 32]>,
    nonce_salt: Zeroizing<[u8; 12]>,
}

impl OffNetDirectionKey {
    #[must_use]
    pub fn nonce_for_seq(&self, seq: u64) -> [u8; 12] {
        let mut nonce = *self.nonce_salt;
        let seq_be = seq.to_be_bytes();
        for (dst, src) in nonce[4..12].iter_mut().zip(seq_be.iter()) {
            *dst ^= *src;
        }
        nonce
    }
}

pub struct OffNetSessionKeys {
    pub initiator_to_responder: OffNetDirectionKey,
    pub responder_to_initiator: OffNetDirectionKey,
    pub initiator_confirm_mac: [u8; 32],
    pub responder_confirm_mac: [u8; 32],
}

impl OffNetSessionKeys {
    #[must_use]
    pub const fn directional(&self, role: OffNetRole, outbound: bool) -> &OffNetDirectionKey {
        match (role, outbound) {
            (OffNetRole::Initiator, true) | (OffNetRole::Responder, false) => {
                &self.initiator_to_responder
            }
            (OffNetRole::Responder, true) | (OffNetRole::Initiator, false) => {
                &self.responder_to_initiator
            }
        }
    }

    #[must_use]
    pub const fn local_confirm(
        &self,
        role: OffNetRole,
        local_fp: CertFingerprint,
    ) -> OffNetAuthConfirm {
        let confirm_mac = match role {
            OffNetRole::Initiator => self.initiator_confirm_mac,
            OffNetRole::Responder => self.responder_confirm_mac,
        };
        OffNetAuthConfirm {
            sender_fingerprint: local_fp,
            confirm_mac,
        }
    }

    #[must_use]
    pub fn verify_peer_confirm(
        &self,
        local_role: OffNetRole,
        confirm: &OffNetAuthConfirm,
        expected_peer_fp: CertFingerprint,
    ) -> bool {
        let expected_mac = match local_role {
            OffNetRole::Initiator => &self.responder_confirm_mac,
            OffNetRole::Responder => &self.initiator_confirm_mac,
        };
        let fp_ok: bool = confirm.sender_fingerprint.ct_eq(&expected_peer_fp);
        let mac_ok: bool = expected_mac.ct_eq(&confirm.confirm_mac).into();
        fp_ok && mac_ok
    }
}

/// Derive directional `ChaCha20Poly1305` keys, nonce salts, and mutual confirmation MACs via
/// `HKDF-SHA256`, binding the SPAKE2 secret, both pinned `CertFingerprint`s, and transcript.
pub fn derive_offnet_session_keys(
    spake_shared_secret: &[u8],
    initiator_fp: CertFingerprint,
    responder_fp: CertFingerprint,
    transcript_context: &[u8],
) -> Result<OffNetSessionKeys, ProtoError> {
    if spake_shared_secret.is_empty() {
        return Err(ProtoError::Pairing(
            "SPAKE2 shared secret must not be empty".into(),
        ));
    }
    if transcript_context.is_empty() {
        return Err(ProtoError::Pairing(
            "off-net transcript context must not be empty".into(),
        ));
    }

    let mut salt_hasher = Sha256::new();
    salt_hasher.update(b"org.konnext.Konnext.offnet.salt.v1");
    salt_hasher.update(initiator_fp.0);
    salt_hasher.update(responder_fp.0);
    salt_hasher.update((transcript_context.len() as u64).to_be_bytes());
    salt_hasher.update(transcript_context);
    let salt = salt_hasher.finalize();

    let hk = Hkdf::<Sha256>::new(Some(salt.as_slice()), spake_shared_secret);

    let mut xscript_hasher = Sha256::new();
    xscript_hasher.update(transcript_context);
    let xscript_digest = xscript_hasher.finalize();

    let expand_into = |label: &[u8], out: &mut [u8]| -> Result<(), ProtoError> {
        hk.expand_multi_info(
            &[
                label,
                &initiator_fp.0,
                &responder_fp.0,
                xscript_digest.as_slice(),
            ],
            out,
        )
        .map_err(|_| ProtoError::Pairing("HKDF-SHA256 expand failed".into()))
    };

    let mut i2r_key = Zeroizing::new([0u8; 32]);
    let mut i2r_salt = Zeroizing::new([0u8; 12]);
    let mut r2i_key = Zeroizing::new([0u8; 32]);
    let mut r2i_salt = Zeroizing::new([0u8; 12]);
    let mut initiator_confirm_mac = [0u8; 32];
    let mut responder_confirm_mac = [0u8; 32];

    expand_into(b"konnext.offnet.v1.i2r.key", i2r_key.as_mut())?;
    expand_into(b"konnext.offnet.v1.i2r.salt", i2r_salt.as_mut())?;
    expand_into(b"konnext.offnet.v1.r2i.key", r2i_key.as_mut())?;
    expand_into(b"konnext.offnet.v1.r2i.salt", r2i_salt.as_mut())?;
    expand_into(b"konnext.offnet.v1.i2r.confirm", &mut initiator_confirm_mac)?;
    expand_into(b"konnext.offnet.v1.r2i.confirm", &mut responder_confirm_mac)?;

    Ok(OffNetSessionKeys {
        initiator_to_responder: OffNetDirectionKey {
            key: i2r_key,
            nonce_salt: i2r_salt,
        },
        responder_to_initiator: OffNetDirectionKey {
            key: r2i_key,
            nonce_salt: r2i_salt,
        },
        initiator_confirm_mac,
        responder_confirm_mac,
    })
}

/// Construct deterministic AAD binding transport kind and sender/receiver pinned fingerprints.
#[must_use]
pub fn offnet_frame_aad(
    transport: TransportKind,
    sender_fp: CertFingerprint,
    receiver_fp: CertFingerprint,
) -> [u8; 65] {
    let mut aad = [0u8; 65];
    aad[0] = transport.tag_byte();
    aad[1..33].copy_from_slice(&sender_fp.0);
    aad[33..65].copy_from_slice(&receiver_fp.0);
    aad
}

/// 64-packet sliding anti-replay window tracking the highest authenticated sequence number.
#[derive(Debug, Clone, Default)]
pub struct ReplayWindow64 {
    max_seq: Option<u64>,
    bitmap: u64,
}

impl ReplayWindow64 {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_seq: None,
            bitmap: 0,
        }
    }

    #[must_use]
    pub const fn max_seq(&self) -> Option<u64> {
        self.max_seq
    }

    /// Read-only check performed before AEAD tag verification so forged frames cannot poison state.
    pub fn would_accept(&self, seq: u64) -> Result<(), ProtoError> {
        let Some(max) = self.max_seq else {
            return Ok(());
        };
        if seq > max {
            return Ok(());
        }
        let delta = max - seq;
        if delta >= 64 {
            return Err(ProtoError::Invalid(
                "off-net packet sequence outside 64-packet replay window".into(),
            ));
        }
        if (self.bitmap >> delta) & 1 != 0 {
            return Err(ProtoError::Invalid(
                "duplicate off-net packet sequence".into(),
            ));
        }
        Ok(())
    }

    /// Commit an authenticated packet sequence into the sliding window.
    pub fn accept(&mut self, seq: u64) -> Result<(), ProtoError> {
        self.would_accept(seq)?;
        match self.max_seq {
            None => {
                self.max_seq = Some(seq);
                self.bitmap = 1;
            }
            Some(max) if seq > max => {
                let shift = seq - max;
                self.bitmap = if shift >= 64 {
                    1
                } else {
                    (self.bitmap << shift) | 1
                };
                self.max_seq = Some(seq);
            }
            Some(max) => {
                let delta = max - seq;
                self.bitmap |= 1u64 << delta;
            }
        }
        Ok(())
    }
}

fn build_frame_aad(seq: u64, caller_aad: &[u8]) -> Vec<u8> {
    const DOMAIN: &[u8] = b"konnext.offnet.frame.v1";
    let mut full = Vec::with_capacity(DOMAIN.len() + SEQ_PREFIX_BYTES + caller_aad.len());
    full.extend_from_slice(DOMAIN);
    full.extend_from_slice(&seq.to_be_bytes());
    full.extend_from_slice(caller_aad);
    full
}

pub fn seal_offnet_frame(
    dir_key: &OffNetDirectionKey,
    seq: u64,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, ProtoError> {
    if plaintext.len() > MAX_OFFNET_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: plaintext.len(),
            max: MAX_OFFNET_FRAME_BYTES,
        });
    }
    let key = Array(*dir_key.key);
    let nonce = Array(dir_key.nonce_for_seq(seq));
    let full_aad = build_frame_aad(seq, aad);
    let cipher = ChaCha20Poly1305::new(&key);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &full_aad,
            },
        )
        .map_err(|_| ProtoError::Invalid("off-net AEAD seal failed".into()))?;

    let mut frame = Vec::with_capacity(SEQ_PREFIX_BYTES + ciphertext.len());
    frame.extend_from_slice(&seq.to_be_bytes());
    frame.extend_from_slice(&ciphertext);
    Ok(frame)
}

pub fn open_offnet_frame(
    dir_key: &OffNetDirectionKey,
    replay: &mut ReplayWindow64,
    aad: &[u8],
    frame: &[u8],
) -> Result<(u64, Vec<u8>), ProtoError> {
    let min_len = SEQ_PREFIX_BYTES + AEAD_TAG_BYTES;
    let max_len = min_len + MAX_OFFNET_FRAME_BYTES;
    if frame.len() < min_len {
        return Err(ProtoError::Invalid("off-net frame truncated".into()));
    }
    if frame.len() > max_len {
        return Err(ProtoError::FrameTooLarge {
            size: frame.len(),
            max: max_len,
        });
    }

    let seq = u64::from_be_bytes(
        frame[..SEQ_PREFIX_BYTES]
            .try_into()
            .map_err(|_| ProtoError::Invalid("bad sequence prefix".into()))?,
    );
    replay.would_accept(seq)?;

    let key = Array(*dir_key.key);
    let nonce = Array(dir_key.nonce_for_seq(seq));
    let full_aad = build_frame_aad(seq, aad);
    let cipher = ChaCha20Poly1305::new(&key);
    let plaintext = cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &frame[SEQ_PREFIX_BYTES..],
                aad: &full_aad,
            },
        )
        .map_err(|_| ProtoError::Invalid("off-net AEAD authentication failed".into()))?;

    // Commit sequence only after tag verification succeeds.
    replay.accept(seq)?;
    Ok((seq, plaintext))
}
