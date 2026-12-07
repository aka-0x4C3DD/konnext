use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, RwLock};

use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ED25519, SigningKey as _};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::error::ProtoError;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CertFingerprint(pub [u8; 32]);

impl CertFingerprint {
    #[must_use]
    pub fn from_der(cert_der: &[u8]) -> Self {
        Self(*blake3::hash(cert_der).as_bytes())
    }

    #[must_use]
    pub fn to_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    pub fn from_hex(hex: &str) -> Result<Self, ProtoError> {
        let s = hex.trim();
        if s.len() != 64 {
            return Err(ProtoError::InvalidFingerprint);
        }
        let mut bytes = [0u8; 32];
        for (i, slot) in bytes.iter_mut().enumerate() {
            let chunk = &s[i * 2..i * 2 + 2];
            *slot = u8::from_str_radix(chunk, 16).map_err(|_| ProtoError::InvalidFingerprint)?;
        }
        Ok(Self(bytes))
    }

    #[must_use]
    pub fn ct_eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }

    #[must_use]
    pub fn device_id(&self) -> String {
        format!("knx-{}", &self.to_hex()[..16])
    }
}

impl fmt::Debug for CertFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CertFingerprint({})", &self.to_hex()[..16])
    }
}

pub struct IdentityPemBundle {
    pub cert_pem: String,
    pub key_pem: Zeroizing<String>,
}

pub struct DeviceIdentity {
    cert_der: Vec<u8>,
    key_pkcs8_der: Zeroizing<Vec<u8>>,
    cert_pem: String,
    key_pem: Zeroizing<String>,
    fingerprint: CertFingerprint,
}

impl DeviceIdentity {
    pub fn generate(common_name: &str) -> Result<Self, ProtoError> {
        let key_pair = KeyPair::generate_for(&PKCS_ED25519)
            .map_err(|e| ProtoError::Identity(e.to_string()))?;
        let mut params = CertificateParams::new(vec!["konnext.internal".to_string()])
            .map_err(|e| ProtoError::Identity(e.to_string()))?;
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| ProtoError::Identity(e.to_string()))?;

        let cert_der = cert.der().to_vec();
        let cert_pem = cert.pem();
        let key_pkcs8_der = Zeroizing::new(key_pair.serialize_der());
        let key_pem = Zeroizing::new(key_pair.serialize_pem());
        let fingerprint = CertFingerprint::from_der(&cert_der);

        Ok(Self {
            cert_der,
            key_pkcs8_der,
            cert_pem,
            key_pem,
            fingerprint,
        })
    }

    pub fn from_pem_bundle(cert_pem: &str, key_pem: &str) -> Result<Self, ProtoError> {
        let key_pair =
            KeyPair::from_pem(key_pem).map_err(|e| ProtoError::Identity(e.to_string()))?;
        let cert_der = pem_to_der(cert_pem)?;
        let key_pkcs8_der = Zeroizing::new(key_pair.serialize_der());
        let fingerprint = CertFingerprint::from_der(&cert_der);

        Ok(Self {
            cert_der,
            key_pkcs8_der,
            cert_pem: cert_pem.to_string(),
            key_pem: Zeroizing::new(key_pem.to_string()),
            fingerprint,
        })
    }

    #[must_use]
    pub fn to_pem_bundle(&self) -> IdentityPemBundle {
        IdentityPemBundle {
            cert_pem: self.cert_pem.clone(),
            key_pem: self.key_pem.clone(),
        }
    }

    #[must_use]
    pub const fn fingerprint(&self) -> CertFingerprint {
        self.fingerprint
    }

    #[must_use]
    pub fn device_id(&self) -> String {
        self.fingerprint.device_id()
    }

    #[must_use]
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    #[must_use]
    pub fn rustls_cert_chain(&self) -> Vec<CertificateDer<'static>> {
        vec![CertificateDer::from(self.cert_der.clone())]
    }

    #[must_use]
    pub fn rustls_private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_pkcs8_der.to_vec()))
    }

    pub fn sign_message(&self, message: &[u8]) -> Result<[u8; 64], ProtoError> {
        let pkcs8 = PrivatePkcs8KeyDer::from(self.key_pkcs8_der.as_slice());
        let key_pair = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, &PKCS_ED25519)
            .map_err(|e| ProtoError::Identity(e.to_string()))?;
        let sig = key_pair
            .sign(message)
            .map_err(|e| ProtoError::Identity(e.to_string()))?;
        sig.try_into()
            .map_err(|_| ProtoError::Identity("invalid Ed25519 signature length".to_string()))
    }
}

/// Verify an Ed25519 signature over `message` against an X.509 certificate DER
/// and return the certificate's `BLAKE3` [`CertFingerprint`].
pub fn verify_cert_ed25519_signature(
    cert_der: &[u8],
    message: &[u8],
    signature: &[u8; 64],
) -> Result<CertFingerprint, ProtoError> {
    let mut encoded_dss = Vec::with_capacity(4 + signature.len());
    <SignatureScheme as rustls::internal::msgs::codec::Codec<'_>>::encode(
        &SignatureScheme::ED25519,
        &mut encoded_dss,
    );
    encoded_dss.extend_from_slice(&64u16.to_be_bytes());
    encoded_dss.extend_from_slice(signature);
    let mut reader = rustls::internal::msgs::codec::Reader::init(&encoded_dss);
    let dss =
        <DigitallySignedStruct as rustls::internal::msgs::codec::Codec<'_>>::read(&mut reader)
            .map_err(|e| ProtoError::Identity(format!("invalid signature encoding: {e:?}")))?;
    let cert = CertificateDer::from(cert_der);
    let provider = rustls::crypto::ring::default_provider();
    verify_tls13_signature(
        message,
        &cert,
        &dss,
        &provider.signature_verification_algorithms,
    )
    .map_err(|e| ProtoError::Identity(e.to_string()))?;
    Ok(CertFingerprint::from_der(cert_der))
}

fn pem_to_der(cert_pem: &str) -> Result<Vec<u8>, ProtoError> {
    let mut reader = std::io::Cursor::new(cert_pem.as_bytes());
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile_certs(&mut reader)?;
    certs
        .into_iter()
        .next()
        .map(|c| c.to_vec())
        .ok_or_else(|| ProtoError::Identity("no CERTIFICATE block in PEM".to_string()))
}

fn rustls_pemfile_certs(
    reader: &mut dyn std::io::BufRead,
) -> Result<Vec<CertificateDer<'static>>, ProtoError> {
    // Decode standard PEM base64 block without pulling an extra pem/rustls-pemfile crate.
    let mut text = String::new();
    reader
        .read_to_string(&mut text)
        .map_err(|e| ProtoError::Identity(e.to_string()))?;
    let begin = "-----BEGIN CERTIFICATE-----";
    let end = "-----END CERTIFICATE-----";
    let Some(start_idx) = text.find(begin) else {
        return Ok(Vec::new());
    };
    let rest = &text[start_idx + begin.len()..];
    let Some(end_idx) = rest.find(end) else {
        return Err(ProtoError::Identity(
            "unterminated CERTIFICATE PEM".to_string(),
        ));
    };
    let b64: String = rest[..end_idx]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let der = base64_decode(&b64)?;
    Ok(vec![CertificateDer::from(der)])
}

fn base64_decode(input: &str) -> Result<Vec<u8>, ProtoError> {
    if !input.len().is_multiple_of(4) {
        return Err(ProtoError::Identity(
            "invalid base64 length in PEM".to_string(),
        ));
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            vals[i] = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' if i >= 2 => {
                    pad += 1;
                    0
                }
                _ => {
                    return Err(ProtoError::Identity(
                        "invalid base64 char in PEM".to_string(),
                    ));
                }
            };
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub enum VerifyMode {
    Pinned(Arc<RwLock<HashSet<CertFingerprint>>>),
    PairingUnpinned,
}

#[derive(Debug)]
pub struct PinnedPeerVerifier {
    mode: VerifyMode,
    provider: Arc<CryptoProvider>,
    subjects: [DistinguishedName; 0],
}

impl PinnedPeerVerifier {
    #[must_use]
    pub fn new(mode: VerifyMode) -> Self {
        Self {
            mode,
            provider: Arc::new(rustls::crypto::ring::default_provider()),
            subjects: [],
        }
    }

    fn check_cert_pinned(&self, end_entity: &CertificateDer<'_>) -> Result<(), TlsError> {
        let fp = CertFingerprint::from_der(end_entity.as_ref());
        match &self.mode {
            VerifyMode::PairingUnpinned => Ok(()),
            VerifyMode::Pinned(set) => {
                let guard = set
                    .read()
                    .map_err(|_| TlsError::General("pinned peer lock poisoned".into()))?;
                if guard.contains(&fp) {
                    Ok(())
                } else {
                    Err(TlsError::General(format!("untrusted peer cert {fp:?}")))
                }
            }
        }
    }
}

impl ServerCertVerifier for PinnedPeerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        self.check_cert_pinned(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General(
            "TLS 1.2 is disabled; TLS 1.3 required".into(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for PinnedPeerVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &self.subjects
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        self.check_cert_pinned(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General(
            "TLS 1.2 is disabled; TLS 1.3 required".into(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_sign_message_and_verify_cert_signature_unit_cases() {
        let id = DeviceIdentity::generate("Unit-A").expect("generate identity");
        let other = DeviceIdentity::generate("Unit-B").expect("generate other identity");
        let payload = b"konnext-identity-unit-message";

        let sig = id.sign_message(payload).expect("sign payload");
        let fp = verify_cert_ed25519_signature(id.cert_der(), payload, &sig)
            .expect("valid signature must verify");
        assert_eq!(fp, id.fingerprint());

        assert!(
            verify_cert_ed25519_signature(id.cert_der(), b"tampered", &sig).is_err(),
            "tampered payload must be rejected"
        );
        assert!(
            verify_cert_ed25519_signature(other.cert_der(), payload, &sig).is_err(),
            "wrong certificate must be rejected"
        );
    }
}
