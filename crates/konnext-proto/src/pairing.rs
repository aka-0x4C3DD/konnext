use std::net::SocketAddr;

use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use crate::error::ProtoError;
use crate::identity::CertFingerprint;

const PAIRING_CONTEXT: &[u8] = b"org.konnext.Konnext.pair.v1";

pub fn generate_sas_code() -> Result<String, ProtoError> {
    let rng = rustls::crypto::ring::default_provider().secure_random;
    loop {
        let mut buf = [0u8; 4];
        rng.fill(&mut buf)
            .map_err(|_| ProtoError::Pairing("CSPRNG failure".to_string()))?;
        let raw = u32::from_le_bytes(buf);
        // Rejection sample below 4_294_000_000 to avoid modulo bias on 10^6.
        if raw < 4_294_000_000 {
            return Ok(format!("{:06}", raw % 1_000_000));
        }
    }
}

pub struct PairingKeys {
    pub local_confirm_mac: [u8; 32],
    expected_peer_mac: [u8; 32],
}

impl PairingKeys {
    #[must_use]
    pub fn verify_peer_mac(&self, peer_mac: &[u8; 32]) -> bool {
        self.expected_peer_mac.ct_eq(peer_mac).into()
    }
}

pub struct SpakePairing {
    state: Spake2<Ed25519Group>,
}

impl SpakePairing {
    #[must_use]
    pub fn start(sas_code: &str) -> (Self, Vec<u8>) {
        let (state, outbound) = Spake2::<Ed25519Group>::start_symmetric(
            &Password::new(sas_code.as_bytes()),
            &Identity::new(PAIRING_CONTEXT),
        );
        (Self { state }, outbound)
    }

    pub fn finish(
        self,
        peer_outbound_msg: &[u8],
        local_fp: CertFingerprint,
        peer_fp: CertFingerprint,
    ) -> Result<PairingKeys, ProtoError> {
        let mut shared = self
            .state
            .finish(peer_outbound_msg)
            .map_err(|e| ProtoError::Pairing(format!("SPAKE2 finish failed: {e:?}")))?;
        let mac_key = blake3::derive_key("org.konnext.Konnext.pair.confirm.v1", &shared);
        shared.zeroize();

        let local_confirm_mac = compute_confirm_mac(&mac_key, local_fp, peer_fp);
        let expected_peer_mac = compute_confirm_mac(&mac_key, peer_fp, local_fp);

        Ok(PairingKeys {
            local_confirm_mac,
            expected_peer_mac,
        })
    }
}

fn compute_confirm_mac(
    mac_key: &[u8; 32],
    sender_fp: CertFingerprint,
    receiver_fp: CertFingerprint,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(mac_key);
    hasher.update(b"confirm");
    hasher.update(&sender_fp.0);
    hasher.update(&receiver_fp.0);
    *hasher.finalize().as_bytes()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairQrPayload {
    pub version: u16,
    pub device_id: String,
    pub fingerprint: CertFingerprint,
    pub addr: SocketAddr,
    pub sas_code: String,
    pub expires_unix_secs: u64,
}

impl PairQrPayload {
    #[must_use]
    pub fn to_uri(&self) -> String {
        format!(
            "konnext://pair?v={}&id={}&fp={}&addr={}&sas={}&exp={}",
            self.version,
            self.device_id,
            self.fingerprint.to_hex(),
            self.addr,
            self.sas_code,
            self.expires_unix_secs
        )
    }

    pub fn from_uri(uri: &str, now_unix_secs: u64) -> Result<Self, ProtoError> {
        let rest = uri
            .strip_prefix("konnext://pair?")
            .ok_or_else(|| ProtoError::InvalidQr("unexpected scheme".to_string()))?;

        let mut version = None;
        let mut device_id = None;
        let mut fingerprint = None;
        let mut addr = None;
        let mut sas_code = None;
        let mut expires_unix_secs = None;

        for pair in rest.split('&') {
            let (k, v) = pair
                .split_once('=')
                .ok_or_else(|| ProtoError::InvalidQr("malformed query pair".to_string()))?;
            match k {
                "v" => {
                    version = Some(
                        v.parse::<u16>()
                            .map_err(|_| ProtoError::InvalidQr("bad version".to_string()))?,
                    );
                }
                "id" => device_id = Some(v.to_string()),
                "fp" => fingerprint = Some(CertFingerprint::from_hex(v)?),
                "addr" => {
                    addr = Some(
                        v.parse::<SocketAddr>()
                            .map_err(|_| ProtoError::InvalidQr("bad socket addr".to_string()))?,
                    );
                }
                "sas" => sas_code = Some(v.to_string()),
                "exp" => {
                    expires_unix_secs = Some(
                        v.parse::<u64>()
                            .map_err(|_| ProtoError::InvalidQr("bad expiry".to_string()))?,
                    );
                }
                _ => {}
            }
        }

        let version = version.ok_or_else(|| ProtoError::InvalidQr("missing v".to_string()))?;
        if version != crate::PROTOCOL_VERSION {
            return Err(ProtoError::InvalidQr(format!(
                "unsupported version {version}"
            )));
        }
        let expires =
            expires_unix_secs.ok_or_else(|| ProtoError::InvalidQr("missing exp".to_string()))?;
        if now_unix_secs > expires {
            return Err(ProtoError::InvalidQr(
                "QR pairing token expired".to_string(),
            ));
        }

        let sas = sas_code.ok_or_else(|| ProtoError::InvalidQr("missing sas".to_string()))?;
        if sas.len() != 6 || !sas.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ProtoError::InvalidQr("invalid sas".to_string()));
        }

        Ok(Self {
            version,
            device_id: device_id
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ProtoError::InvalidQr("missing id".to_string()))?,
            fingerprint: fingerprint
                .ok_or_else(|| ProtoError::InvalidQr("missing fp".to_string()))?,
            addr: addr.ok_or_else(|| ProtoError::InvalidQr("missing addr".to_string()))?,
            sas_code: sas,
            expires_unix_secs: expires,
        })
    }
}
