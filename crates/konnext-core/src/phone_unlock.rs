//! `Phone unlock` state machines: [`ProximityLockTracker`] (`RSSI` `EWMA` + hysteresis +
//! configurable grace period + heartbeat timeout) and [`BiometricUnlockVerifier`]
//! (32-byte single-use `CSPRNG` challenge, replay prevention, `Capability::Unlock`,
//! pinned `CertFingerprint`, and `Ed25519` signature verification).

use std::collections::{HashMap, HashSet, VecDeque};

use konnext_proto::error::ProtoError;
use konnext_proto::identity::{CertFingerprint, verify_cert_ed25519_signature};
use konnext_proto::phase4::{
    BiometricModality, BiometricUnlockChallenge, BiometricUnlockResponse,
    MAX_BIOMETRIC_CHALLENGE_TTL_MS, ProximityLockSignal, biometric_unlock_signing_bytes,
};
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
use subtle::ConstantTimeEq as _;
use thiserror::Error;
use uuid::Uuid;

/// Default biometric unlock challenge TTL (`30` seconds).
pub const DEFAULT_BIOMETRIC_CHALLENGE_TTL_MS: u64 = 30_000;
const MAX_PENDING_CHALLENGES: usize = 256;
const MAX_USED_CHALLENGE_IDS: usize = 4096;

#[derive(Debug, Error)]
pub enum PhoneUnlockError {
    #[error("protocol validation error: {0}")]
    Proto(#[from] ProtoError),
    #[error(transparent)]
    AccessDenied(#[from] AccessDenied),
    #[error("invalid proximity configuration: {0}")]
    InvalidConfig(String),
    #[error("RSSI reading {0} dBm out of valid range (-127..=20)")]
    InvalidRssi(i16),
    #[error("unknown biometric unlock challenge: {0}")]
    UnknownChallenge(Uuid),
    #[error("biometric unlock challenge replay rejected: {0}")]
    ReplayRejected(Uuid),
    #[error("biometric unlock challenge expired")]
    ChallengeExpired,
    #[error("biometric unlock peer fingerprint mismatch")]
    PeerMismatch,
    #[error("biometric unlock signer certificate does not match pinned peer")]
    SignerCertMismatch,
    #[error("biometric unlock was denied by user")]
    UnlockDenied,
    #[error("biometric unlock challenge nonce mismatch")]
    InvalidNonce,
    #[error("biometric unlock Ed25519 signature invalid: {0}")]
    SignatureInvalid(String),
}

/// Current proximity lock state for a paired phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProximityState {
    Unlocked,
    GraceCountdown { below_since_ms: u64 },
    Locked,
}

/// Configuration for [`ProximityLockTracker`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProximityLockConfig {
    pub enabled: bool,
    pub threshold_dbm: i16,
    pub hysteresis_db: u16,
    pub grace_secs: u16,
    pub heartbeat_timeout_ms: u64,
    pub ewma_alpha: f32,
}

impl Default for ProximityLockConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_dbm: -75,
            hysteresis_db: 4,
            grace_secs: 15,
            heartbeat_timeout_ms: 30_000,
            ewma_alpha: 0.35,
        }
    }
}

impl ProximityLockConfig {
    pub fn validate(&self) -> Result<(), PhoneUnlockError> {
        if !(-127..=0).contains(&self.threshold_dbm) {
            return Err(PhoneUnlockError::InvalidConfig(format!(
                "threshold_dbm {} out of range -127..=0",
                self.threshold_dbm
            )));
        }
        if self.hysteresis_db > 30 {
            return Err(PhoneUnlockError::InvalidConfig(format!(
                "hysteresis_db {} exceeds 30",
                self.hysteresis_db
            )));
        }
        if !(1..=300).contains(&self.grace_secs) {
            return Err(PhoneUnlockError::InvalidConfig(format!(
                "grace_secs {} out of range 1..=300",
                self.grace_secs
            )));
        }
        if self.heartbeat_timeout_ms < 100 {
            return Err(PhoneUnlockError::InvalidConfig(
                "heartbeat_timeout_ms must be >= 100".into(),
            ));
        }
        if !self.ewma_alpha.is_finite() || !(0.05..=1.0).contains(&self.ewma_alpha) {
            return Err(PhoneUnlockError::InvalidConfig(
                "ewma_alpha must be finite within 0.05..=1.0".into(),
            ));
        }
        Ok(())
    }
}

/// `RSSI` `EWMA` + hysteresis + grace-period proximity auto-lock state machine.
#[derive(Debug, Clone)]
pub struct ProximityLockTracker {
    peer_fp: CertFingerprint,
    config: ProximityLockConfig,
    state: ProximityState,
    ewma_rssi_dbm: Option<f32>,
    last_sample_ms: Option<u64>,
}

impl ProximityLockTracker {
    pub fn new(
        peer_fp: CertFingerprint,
        config: ProximityLockConfig,
    ) -> Result<Self, PhoneUnlockError> {
        config.validate()?;
        Ok(Self {
            peer_fp,
            config,
            state: ProximityState::Unlocked,
            ewma_rssi_dbm: None,
            last_sample_ms: None,
        })
    }

    #[must_use]
    pub const fn state(&self) -> ProximityState {
        self.state
    }

    #[must_use]
    pub const fn ewma_rssi_dbm(&self) -> Option<f32> {
        self.ewma_rssi_dbm
    }

    #[must_use]
    pub const fn config(&self) -> ProximityLockConfig {
        self.config
    }

    pub fn set_config(&mut self, config: ProximityLockConfig) -> Result<(), PhoneUnlockError> {
        config.validate()?;
        self.config = config;
        if !self.config.enabled {
            self.state = ProximityState::Unlocked;
        }
        Ok(())
    }

    pub fn reset_unlocked(&mut self) {
        self.state = ProximityState::Unlocked;
    }

    /// Feed a new `RSSI` measurement (`-127..=20` dBm) at timestamp `now_ms`.
    pub fn record_rssi(
        &mut self,
        rssi_dbm: i16,
        now_ms: u64,
    ) -> Result<ProximityLockSignal, PhoneUnlockError> {
        if !(-127..=20).contains(&rssi_dbm) {
            return Err(PhoneUnlockError::InvalidRssi(rssi_dbm));
        }
        let sample = f32::from(rssi_dbm);
        let ewma = match self.ewma_rssi_dbm {
            Some(prev) => self
                .config
                .ewma_alpha
                .mul_add(sample, (1.0 - self.config.ewma_alpha) * prev),
            None => sample,
        };
        self.ewma_rssi_dbm = Some(ewma);
        self.last_sample_ms = Some(now_ms);

        if !self.config.enabled {
            self.state = ProximityState::Unlocked;
            return Ok(self.build_signal(ewma, false, now_ms));
        }

        let lock_thresh = f32::from(self.config.threshold_dbm);
        let recovery_thresh = f32::from(
            self.config
                .threshold_dbm
                .saturating_add_unsigned(self.config.hysteresis_db),
        );
        let grace_ms = u64::from(self.config.grace_secs) * 1000;

        if ewma >= recovery_thresh {
            self.state = ProximityState::Unlocked;
        } else if ewma < lock_thresh {
            match self.state {
                ProximityState::Unlocked => {
                    self.state = ProximityState::GraceCountdown {
                        below_since_ms: now_ms,
                    };
                }
                ProximityState::GraceCountdown { below_since_ms } => {
                    if now_ms.saturating_sub(below_since_ms) >= grace_ms {
                        self.state = ProximityState::Locked;
                    }
                }
                ProximityState::Locked => {}
            }
        } else if let ProximityState::GraceCountdown { below_since_ms } = self.state
            && now_ms.saturating_sub(below_since_ms) >= grace_ms
        {
            // Inside the hysteresis deadband `[threshold, threshold + hysteresis)`:
            // do not cancel an active grace countdown until signal clears recovery_thresh.
            self.state = ProximityState::Locked;
        }

        let should_lock = self.state == ProximityState::Locked;
        Ok(self.build_signal(ewma, should_lock, now_ms))
    }

    /// Advance timer checks at `now_ms`; returns `Some(signal)` upon transitioning to `Locked`
    /// from either an expired grace countdown or peer heartbeat timeout.
    pub fn tick(&mut self, now_ms: u64) -> Option<ProximityLockSignal> {
        if !self.config.enabled || self.state == ProximityState::Locked {
            return None;
        }

        let grace_ms = u64::from(self.config.grace_secs) * 1000;
        let grace_expired = matches!(
            self.state,
            ProximityState::GraceCountdown { below_since_ms }
                if now_ms.saturating_sub(below_since_ms) >= grace_ms
        );
        let heartbeat_expired = self
            .last_sample_ms
            .is_some_and(|last| now_ms.saturating_sub(last) >= self.config.heartbeat_timeout_ms);

        if grace_expired || heartbeat_expired {
            self.state = ProximityState::Locked;
            let rssi = self
                .ewma_rssi_dbm
                .unwrap_or(f32::from(self.config.threshold_dbm));
            return Some(self.build_signal(rssi, true, now_ms));
        }

        None
    }

    #[allow(clippy::cast_possible_truncation)]
    fn build_signal(&self, ewma: f32, should_lock: bool, now_ms: u64) -> ProximityLockSignal {
        let clamped = ewma.round().clamp(-127.0, 20.0) as i16;
        ProximityLockSignal {
            peer_fp: self.peer_fp,
            rssi_dbm: clamped,
            threshold_dbm: self.config.threshold_dbm,
            grace_secs: self.config.grace_secs,
            should_lock,
            timestamp_ms: now_ms,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingChallenge {
    challenge: BiometricUnlockChallenge,
    expected_signer_fp: CertFingerprint,
}

/// Verified biometric unlock outcome returned by [`BiometricUnlockVerifier::verify_response`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedBiometricUnlock {
    pub challenge_id: Uuid,
    pub signer_fp: CertFingerprint,
    pub modality: BiometricModality,
    pub verified_at_ms: u64,
}

/// Issues single-use 32-byte `CSPRNG` biometric unlock challenges and verifies signed peer
/// responses against `Capability::Unlock`, pinned [`CertFingerprint`], and `Ed25519` signatures.
#[derive(Debug, Default)]
pub struct BiometricUnlockVerifier {
    pending: HashMap<Uuid, PendingChallenge>,
    used_set: HashSet<Uuid>,
    used_order: VecDeque<Uuid>,
}

impl BiometricUnlockVerifier {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_challenge_used(&self, challenge_id: Uuid) -> bool {
        self.used_set.contains(&challenge_id)
    }

    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Issue a single-use 32-byte `CSPRNG` challenge with TTL `<= MAX_BIOMETRIC_CHALLENGE_TTL_MS`.
    pub fn issue_challenge(
        &mut self,
        requester_fp: CertFingerprint,
        expected_signer_fp: CertFingerprint,
        ttl_ms: u64,
        reason: impl Into<String>,
        now_ms: u64,
    ) -> Result<BiometricUnlockChallenge, PhoneUnlockError> {
        if ttl_ms == 0 || ttl_ms > MAX_BIOMETRIC_CHALLENGE_TTL_MS {
            return Err(ProtoError::Invalid(
                "biometric challenge TTL must be within 1..=MAX_BIOMETRIC_CHALLENGE_TTL_MS".into(),
            )
            .into());
        }

        // Purge expired pending entries only when approaching the cap so expired challenges
        // still return `ChallengeExpired` rather than `UnknownChallenge` under normal load.
        if self.pending.len() >= MAX_PENDING_CHALLENGES {
            self.pending
                .retain(|_, entry| entry.challenge.expires_at_ms > now_ms);
        }
        if self.pending.len() >= MAX_PENDING_CHALLENGES {
            return Err(PhoneUnlockError::InvalidConfig(
                "too many concurrent pending biometric challenges".into(),
            ));
        }

        let challenge_id = Uuid::new_v4();
        let mut nonce = [0u8; 32];
        nonce[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        nonce[16..].copy_from_slice(Uuid::new_v4().as_bytes());

        let challenge = BiometricUnlockChallenge {
            challenge_id,
            requester_fp,
            nonce,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
            reason: reason.into(),
        };
        challenge.validate()?;

        self.pending.insert(
            challenge_id,
            PendingChallenge {
                challenge: challenge.clone(),
                expected_signer_fp,
            },
        );
        Ok(challenge)
    }

    /// Verify a signed [`BiometricUnlockResponse`] strictly enforcing `Capability::Unlock`,
    /// single-use replay tracking, challenge TTL, pinned signer cert digest, and `Ed25519`
    /// signature over [`biometric_unlock_signing_bytes`].
    pub fn verify_response(
        &mut self,
        resp: &BiometricUnlockResponse,
        expected_peer_fp: CertFingerprint,
        granted_caps: CapabilitySet,
        now_ms: u64,
    ) -> Result<VerifiedBiometricUnlock, PhoneUnlockError> {
        granted_caps.require(Capability::Unlock)?;
        resp.validate()?;

        if self.used_set.contains(&resp.challenge_id) {
            return Err(PhoneUnlockError::ReplayRejected(resp.challenge_id));
        }

        let record = self
            .pending
            .remove(&resp.challenge_id)
            .ok_or(PhoneUnlockError::UnknownChallenge(resp.challenge_id))?;

        // Burn the challenge ID immediately once consumed to prevent replay or probing.
        self.mark_challenge_used(resp.challenge_id);

        if expected_peer_fp != record.expected_signer_fp {
            return Err(PhoneUnlockError::PeerMismatch);
        }
        if now_ms < record.challenge.issued_at_ms || now_ms > record.challenge.expires_at_ms {
            return Err(PhoneUnlockError::ChallengeExpired);
        }
        if !resp.approved {
            return Err(PhoneUnlockError::UnlockDenied);
        }
        if !bool::from(resp.nonce.ct_eq(&record.challenge.nonce)) {
            return Err(PhoneUnlockError::InvalidNonce);
        }
        let cert_fp = CertFingerprint::from_der(&resp.signer_cert_der);
        if !resp.signer_fp.ct_eq(&expected_peer_fp) || !cert_fp.ct_eq(&expected_peer_fp) {
            return Err(PhoneUnlockError::SignerCertMismatch);
        }

        let signing_bytes = biometric_unlock_signing_bytes(
            resp.challenge_id,
            record.challenge.requester_fp,
            resp.signer_fp,
            &resp.nonce,
            resp.modality,
            resp.approved,
        );
        let verified_fp =
            verify_cert_ed25519_signature(&resp.signer_cert_der, &signing_bytes, &resp.signature)
                .map_err(|e| PhoneUnlockError::SignatureInvalid(e.to_string()))?;
        if !verified_fp.ct_eq(&expected_peer_fp) {
            return Err(PhoneUnlockError::SignerCertMismatch);
        }

        Ok(VerifiedBiometricUnlock {
            challenge_id: resp.challenge_id,
            signer_fp: verified_fp,
            modality: resp.modality,
            verified_at_ms: now_ms,
        })
    }

    fn mark_challenge_used(&mut self, id: Uuid) {
        if self.used_set.insert(id) {
            self.used_order.push_back(id);
            while self.used_order.len() > MAX_USED_CHALLENGE_IDS {
                if let Some(oldest) = self.used_order.pop_front() {
                    self.used_set.remove(&oldest);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use konnext_proto::identity::DeviceIdentity;
    use konnext_proto::phase4::biometric_unlock_signing_bytes;

    use super::*;

    #[test]
    fn biometric_verifier_rejects_nonce_tamper_and_invalid_proximity_config() {
        let peer = DeviceIdentity::generate("Phone").expect("id");
        let bad_cfg = ProximityLockConfig {
            grace_secs: 0,
            ..ProximityLockConfig::default()
        };
        assert!(matches!(
            ProximityLockTracker::new(peer.fingerprint(), bad_cfg),
            Err(PhoneUnlockError::InvalidConfig(_))
        ));

        let mut verifier = BiometricUnlockVerifier::new();
        let req_fp = CertFingerprint([0x33; 32]);
        let ch = verifier
            .issue_challenge(req_fp, peer.fingerprint(), 30_000, "Unlock", 1_000)
            .expect("issue");
        let mut bad_nonce = ch.nonce;
        bad_nonce[0] ^= 0xFF;
        let bytes = biometric_unlock_signing_bytes(
            ch.challenge_id,
            req_fp,
            peer.fingerprint(),
            &bad_nonce,
            BiometricModality::TouchId,
            true,
        );
        let resp = BiometricUnlockResponse {
            challenge_id: ch.challenge_id,
            signer_fp: peer.fingerprint(),
            modality: BiometricModality::TouchId,
            approved: true,
            nonce: bad_nonce,
            signer_cert_der: peer.cert_der().to_vec(),
            signature: peer.sign_message(&bytes).expect("sign"),
        };
        let mut caps = CapabilitySet::default_desk();
        caps.grant(Capability::Unlock);
        let err = verifier
            .verify_response(&resp, peer.fingerprint(), caps, 1_500)
            .expect_err("nonce mismatch must fail");
        assert!(matches!(err, PhoneUnlockError::InvalidNonce));
        assert!(verifier.is_challenge_used(ch.challenge_id));
    }
}
