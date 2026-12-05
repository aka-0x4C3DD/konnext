//! iOS / iPadOS Swift `UniFFI` 0.33 object, records, and error exports.

use std::collections::HashSet;
use std::sync::Arc;

use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

use crate::bridge_core::{
    BridgeError, KONNEXT_BLE_SERVICE_UUID_STR, MAX_REPLAYKIT_CHUNK_BYTES, MobileRuntime,
    decode_64_hex, resolve_sandbox_dest, validate_non_empty_no_ctrl,
    verify_sas_token_constant_time,
};
pub use crate::bridge_core::{
    MobileFlavorKind, PairingQrBundle, PhoneNetTunnelStats, PhotoBackupDecision,
};

const KEYCHAIN_ENVELOPE_MAGIC: &[u8; 6] = b"KNXKC1";
const KEYCHAIN_NONCE_BYTES: usize = 12;
const BLE_WAKE_MAGIC: &[u8; 4] = b"KNXW";
const BLE_WAKE_VERSION: u8 = 1;
const BLE_WAKE_HEADER_BYTES: usize = 4 + 1 + 32 + 1 + 8 + 2;
const BLE_WAKE_TAG_BYTES: usize = 16;
const MAX_BLE_WAKE_PAYLOAD_BYTES: usize = 256;

#[derive(Debug, Error, uniffi::Error)]
pub enum IosBridgeError {
    #[error("invalid input: {message}")]
    InvalidInput { message: String },
    #[error("SSRF destination blocked: {message}")]
    SsrfBlocked { message: String },
    #[error("unsafe path rejected: {message}")]
    UnsafePath { message: String },
    #[error("cryptographic failure: {message}")]
    Crypto { message: String },
    #[error("I/O error: {message}")]
    Io { message: String },
}

impl From<BridgeError> for IosBridgeError {
    fn from(value: BridgeError) -> Self {
        match value {
            BridgeError::InvalidInput(message) | BridgeError::FlavorDenied(message) => {
                Self::InvalidInput { message }
            }
            BridgeError::SsrfBlocked(message) => Self::SsrfBlocked { message },
            BridgeError::UnsafePath(message) => Self::UnsafePath { message },
            BridgeError::Crypto(message) => Self::Crypto { message },
            BridgeError::Io(err) => Self::Io {
                message: err.to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IosBridgeConfig {
    pub device_id: String,
    pub device_name: String,
    pub flavor: MobileFlavorKind,
    pub max_phonenet_queue: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeychainRecordRequest {
    pub account: String,
    pub key_bytes: Vec<u8>,
    pub secret_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BleWakeFrame {
    pub peer_fingerprint_hex: String,
    pub wake_flags: u8,
    pub counter: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReplayKitChunkSummary {
    pub width: u32,
    pub height: u32,
    pub timestamp_us: u64,
    pub blake3_hex: String,
    pub is_keyframe: bool,
    pub nal_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AncsNotificationNormalized {
    pub app_bundle_id: String,
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub category_id: u8,
    pub contains_otp: bool,
    pub otp_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FileProviderSandboxTarget {
    pub canonical_dest: String,
    pub temp_part_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutDispatchResult {
    pub action: String,
    pub accepted: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhotoIndexCandidate {
    pub photo_id: String,
    pub blake3_hex: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhoneToPhoneChallenge {
    pub challenge_id: String,
    pub local_fingerprint_hex: String,
    pub spake_msg: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhoneToPhoneSessionResult {
    pub established: bool,
    pub session_key_blake3_hex: String,
    pub local_confirm_mac: Vec<u8>,
}

#[derive(uniffi::Object)]
pub struct KonnextIosBridge {
    runtime: MobileRuntime,
}

#[uniffi::export]
#[allow(clippy::needless_pass_by_value)]
impl KonnextIosBridge {
    #[uniffi::constructor]
    pub fn new(config: IosBridgeConfig) -> Result<Arc<Self>, IosBridgeError> {
        let runtime = MobileRuntime::with_queue_limit(
            &config.device_id,
            &config.device_name,
            config.flavor,
            config.max_phonenet_queue as usize,
        )?;
        Ok(Arc::new(Self { runtime }))
    }

    #[must_use]
    pub fn flavor(&self) -> MobileFlavorKind {
        self.runtime.flavor()
    }

    #[must_use]
    pub fn ble_service_uuid(&self) -> String {
        KONNEXT_BLE_SERVICE_UUID_STR.to_string()
    }

    /// Seal a Keychain secret using `ChaCha20Poly1305` bound to the account label.
    pub fn seal_keychain_record(
        &self,
        req: KeychainRecordRequest,
    ) -> Result<Vec<u8>, IosBridgeError> {
        validate_non_empty_no_ctrl(&req.account, 128, "account")?;
        if req.secret_bytes.is_empty() || req.secret_bytes.len() > 64 * 1024 {
            return Err(IosBridgeError::InvalidInput {
                message: "secret_bytes empty or exceeds 64 KiB".into(),
            });
        }
        let key: [u8; 32] = req
            .key_bytes
            .try_into()
            .map_err(|_| IosBridgeError::Crypto {
                message: "Keychain AEAD key must be 32 bytes".into(),
            })?;
        let cipher = ChaCha20Poly1305::new((&key).into());
        let uuid = Uuid::new_v4();
        let mut nonce = [0u8; KEYCHAIN_NONCE_BYTES];
        nonce.copy_from_slice(&uuid.as_bytes()[..KEYCHAIN_NONCE_BYTES]);

        let aad = format!("org.konnext.Konnext.ios.keychain.v1:{}", req.account);
        let ciphertext = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: &req.secret_bytes,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|e| IosBridgeError::Crypto {
                message: format!("Keychain AEAD seal failed: {e}"),
            })?;

        let mut out = Vec::with_capacity(
            KEYCHAIN_ENVELOPE_MAGIC.len() + KEYCHAIN_NONCE_BYTES + ciphertext.len(),
        );
        out.extend_from_slice(KEYCHAIN_ENVELOPE_MAGIC);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Verify and decrypt a Keychain AEAD envelope created by [`Self::seal_keychain_record`].
    pub fn open_keychain_record(
        &self,
        account: String,
        key_bytes: Vec<u8>,
        sealed_envelope: Vec<u8>,
    ) -> Result<Vec<u8>, IosBridgeError> {
        validate_non_empty_no_ctrl(&account, 128, "account")?;
        let min_len = KEYCHAIN_ENVELOPE_MAGIC.len() + KEYCHAIN_NONCE_BYTES + 16;
        if sealed_envelope.len() < min_len || !sealed_envelope.starts_with(KEYCHAIN_ENVELOPE_MAGIC)
        {
            return Err(IosBridgeError::Crypto {
                message: "malformed Keychain AEAD envelope".into(),
            });
        }
        let key: [u8; 32] = key_bytes.try_into().map_err(|_| IosBridgeError::Crypto {
            message: "Keychain AEAD key must be 32 bytes".into(),
        })?;
        let nonce_start = KEYCHAIN_ENVELOPE_MAGIC.len();
        let ct_start = nonce_start + KEYCHAIN_NONCE_BYTES;
        let nonce: [u8; KEYCHAIN_NONCE_BYTES] = sealed_envelope[nonce_start..ct_start]
            .try_into()
            .map_err(|_| IosBridgeError::Crypto {
            message: "invalid Keychain nonce length".into(),
        })?;
        let ciphertext = &sealed_envelope[ct_start..];

        let cipher = ChaCha20Poly1305::new((&key).into());
        let aad = format!("org.konnext.Konnext.ios.keychain.v1:{account}");
        cipher
            .decrypt(
                (&nonce).into(),
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| IosBridgeError::Crypto {
                message: "Keychain AEAD authentication failed".into(),
            })
    }

    /// Validate a `ReplayKit` H.264 Annex-B sample buffer chunk and detect IDR keyframes.
    pub fn validate_replaykit_h264_chunk(
        &self,
        width: u32,
        height: u32,
        timestamp_us: u64,
        h264_bytes: Vec<u8>,
    ) -> Result<ReplayKitChunkSummary, IosBridgeError> {
        if !(1..=4_096).contains(&width) || !(1..=4_096).contains(&height) {
            return Err(IosBridgeError::InvalidInput {
                message: "ReplayKit dimensions out of 1..=4096 bounds".into(),
            });
        }
        if h264_bytes.is_empty() || h264_bytes.len() > MAX_REPLAYKIT_CHUNK_BYTES {
            return Err(IosBridgeError::InvalidInput {
                message: "ReplayKit H.264 chunk empty or exceeds 8 MiB".into(),
            });
        }

        let (nal_count, is_keyframe) = scan_annex_b_nals(&h264_bytes);
        if nal_count == 0 {
            return Err(IosBridgeError::InvalidInput {
                message: "ReplayKit buffer lacks valid H.264 Annex-B NAL start codes".into(),
            });
        }
        let blake3_hex = blake3::hash(&h264_bytes).to_hex().to_string();
        Ok(ReplayKitChunkSummary {
            width,
            height,
            timestamp_us,
            blake3_hex,
            is_keyframe,
            nal_count,
        })
    }

    /// Normalize an Apple Notification Center Service payload and flag 6-digit 2FA OTP tokens.
    pub fn normalize_ancs_notification(
        &self,
        app_bundle_id: String,
        title: String,
        subtitle: String,
        body: String,
        category_id: u8,
    ) -> Result<AncsNotificationNormalized, IosBridgeError> {
        validate_non_empty_no_ctrl(&app_bundle_id, 128, "app_bundle_id")?;
        let clean_title = sanitize_notification_text(&title, 256);
        let clean_subtitle = sanitize_notification_text(&subtitle, 256);
        let clean_body = sanitize_notification_text(&body, 4_096);
        let otp_code = extract_otp_6(&clean_body).or_else(|| extract_otp_6(&clean_title));
        Ok(AncsNotificationNormalized {
            app_bundle_id,
            title: clean_title,
            subtitle: clean_subtitle,
            body: clean_body,
            category_id,
            contains_otp: otp_code.is_some(),
            otp_code,
        })
    }

    /// Canonicalize a `FileProvider` destination inside `sandbox_root` and derive `.konnext.part`.
    pub fn resolve_file_provider_dest(
        &self,
        sandbox_root: String,
        relative_path: String,
    ) -> Result<FileProviderSandboxTarget, IosBridgeError> {
        let (dest, part) = resolve_sandbox_dest(&sandbox_root, &relative_path)?;
        Ok(FileProviderSandboxTarget {
            canonical_dest: dest.to_string_lossy().into_owned(),
            temp_part_path: part.to_string_lossy().into_owned(),
        })
    }

    /// Validate and dispatch an iOS `AppIntents` Shortcut or Back Tap action.
    pub fn dispatch_shortcut_action(
        &self,
        action: String,
        argument: Option<String>,
    ) -> Result<ShortcutDispatchResult, IosBridgeError> {
        let clean_arg = argument
            .as_deref()
            .map_or_default(|a| sanitize_notification_text(a, 256));
        let detail = match action.as_str() {
            "toggle_phonenet" => {
                let enable = !matches!(
                    clean_arg.to_ascii_lowercase().as_str(),
                    "off" | "false" | "0"
                );
                self.runtime.set_phonenet_state(enable, enable);
                format!("phonenet={enable}")
            }
            "send_clipboard" | "find_desk" | "lock_desk" | "quick_drop" | "start_photo_backup" => {
                if clean_arg.is_empty() {
                    format!("dispatched:{action}")
                } else {
                    format!("dispatched:{action}:{clean_arg}")
                }
            }
            _ => {
                return Err(IosBridgeError::InvalidInput {
                    message: format!("unsupported shortcut action '{action}'"),
                });
            }
        };
        Ok(ShortcutDispatchResult {
            action,
            accepted: true,
            detail,
        })
    }

    /// Encode a BLAKE3-authenticated BLE background wake frame for `CoreBluetooth` peripheral/central wake.
    pub fn encode_ble_wake_frame(&self, frame: BleWakeFrame) -> Result<Vec<u8>, IosBridgeError> {
        let fp = decode_64_hex(&frame.peer_fingerprint_hex, "peer_fingerprint_hex")?;
        if frame.payload.len() > MAX_BLE_WAKE_PAYLOAD_BYTES {
            return Err(IosBridgeError::InvalidInput {
                message: "BLE wake payload exceeds 256 bytes".into(),
            });
        }
        let plen =
            u16::try_from(frame.payload.len()).map_err(|_| IosBridgeError::InvalidInput {
                message: "BLE wake payload length overflow".into(),
            })?;

        let mut out =
            Vec::with_capacity(BLE_WAKE_HEADER_BYTES + frame.payload.len() + BLE_WAKE_TAG_BYTES);
        out.extend_from_slice(BLE_WAKE_MAGIC);
        out.push(BLE_WAKE_VERSION);
        out.extend_from_slice(&fp);
        out.push(frame.wake_flags);
        out.extend_from_slice(&frame.counter.to_be_bytes());
        out.extend_from_slice(&plen.to_be_bytes());
        out.extend_from_slice(&frame.payload);

        let tag = blake3::keyed_hash(&fp, &out);
        out.extend_from_slice(&tag.as_bytes()[..BLE_WAKE_TAG_BYTES]);
        Ok(out)
    }

    /// Decode and authenticate a BLE background wake frame in constant time.
    pub fn decode_ble_wake_frame(&self, raw: Vec<u8>) -> Result<BleWakeFrame, IosBridgeError> {
        if raw.len() < BLE_WAKE_HEADER_BYTES + BLE_WAKE_TAG_BYTES
            || !raw.starts_with(BLE_WAKE_MAGIC)
            || raw[4] != BLE_WAKE_VERSION
        {
            return Err(IosBridgeError::InvalidInput {
                message: "malformed BLE wake frame header".into(),
            });
        }
        let mut fp = [0u8; 32];
        fp.copy_from_slice(&raw[5..37]);
        let wake_flags = raw[37];
        let mut ctr_bytes = [0u8; 8];
        ctr_bytes.copy_from_slice(&raw[38..46]);
        let counter = u64::from_be_bytes(ctr_bytes);
        let plen = usize::from(u16::from_be_bytes([raw[46], raw[47]]));

        let expected_total = BLE_WAKE_HEADER_BYTES + plen + BLE_WAKE_TAG_BYTES;
        if plen > MAX_BLE_WAKE_PAYLOAD_BYTES || raw.len() != expected_total {
            return Err(IosBridgeError::InvalidInput {
                message: "BLE wake payload length mismatch".into(),
            });
        }
        let body = &raw[..BLE_WAKE_HEADER_BYTES + plen];
        let tag = &raw[BLE_WAKE_HEADER_BYTES + plen..];
        let expected_tag = blake3::keyed_hash(&fp, body);
        if !bool::from(expected_tag.as_bytes()[..BLE_WAKE_TAG_BYTES].ct_eq(tag)) {
            return Err(IosBridgeError::Crypto {
                message: "BLE wake frame authentication failed".into(),
            });
        }

        Ok(BleWakeFrame {
            peer_fingerprint_hex: blake3::Hash::from_bytes(fp).to_hex().to_string(),
            wake_flags,
            counter,
            payload: raw[BLE_WAKE_HEADER_BYTES..BLE_WAKE_HEADER_BYTES + plen].to_vec(),
        })
    }

    pub fn set_phonenet_state(&self, active: bool, cellular_connected: bool) {
        self.runtime.set_phonenet_state(active, cellular_connected);
    }

    pub fn enqueue_phonenet_outbound(&self, ipv4_packet: Vec<u8>) -> Result<(), IosBridgeError> {
        Ok(self.runtime.enqueue_phonenet_outbound(&ipv4_packet)?)
    }

    #[must_use]
    pub fn poll_phonenet_outbound(&self) -> Option<Vec<u8>> {
        self.runtime.poll_phonenet_outbound()
    }

    pub fn push_phonenet_inbound(&self, ipv4_packet: Vec<u8>) -> Result<(), IosBridgeError> {
        Ok(self.runtime.push_phonenet_inbound(&ipv4_packet)?)
    }

    #[must_use]
    pub fn poll_phonenet_inbound(&self) -> Option<Vec<u8>> {
        self.runtime.poll_phonenet_inbound()
    }

    #[must_use]
    pub fn phonenet_stats(&self) -> PhoneNetTunnelStats {
        self.runtime.phonenet_stats()
    }

    pub fn build_pair_qr(
        &self,
        fingerprint_hex: String,
        host: String,
        port: u16,
        sas_code: String,
        expires_unix_secs: u64,
    ) -> Result<PairingQrBundle, IosBridgeError> {
        Ok(self.runtime.build_pair_qr(
            &fingerprint_hex,
            &host,
            port,
            &sas_code,
            expires_unix_secs,
        )?)
    }

    pub fn verify_sas_token(
        &self,
        sas_code: String,
        expected_sas_code: String,
    ) -> Result<bool, IosBridgeError> {
        Ok(verify_sas_token_constant_time(
            &sas_code,
            &expected_sas_code,
        )?)
    }

    pub fn compute_photo_backup_delta(
        &self,
        candidates: Vec<PhotoIndexCandidate>,
        backed_up_hashes_hex: Vec<String>,
    ) -> Result<Vec<PhotoBackupDecision>, IosBridgeError> {
        let existing: HashSet<String> = backed_up_hashes_hex
            .into_iter()
            .map(|h| h.trim().to_ascii_lowercase())
            .collect();
        let mut out = Vec::with_capacity(candidates.len());
        for item in candidates {
            let _ = decode_64_hex(&item.blake3_hex, "candidate blake3_hex")?;
            let norm = item.blake3_hex.trim().to_ascii_lowercase();
            let seen = existing.contains(&norm);
            out.push(PhotoBackupDecision {
                photo_id: item.photo_id,
                should_upload: !seen,
                blake3_hex: norm,
                reason: if seen {
                    "already backed up (BLAKE3 match)".into()
                } else {
                    format!("queued ({} bytes)", item.size_bytes)
                },
            });
        }
        Ok(out)
    }

    pub fn begin_phone_to_phone_session(
        &self,
        local_fingerprint_hex: String,
        peer_fingerprint_hex: String,
        sas_code: String,
    ) -> Result<PhoneToPhoneChallenge, IosBridgeError> {
        let (challenge_id, spake_msg) = self.runtime.begin_spake_session(
            &local_fingerprint_hex,
            &peer_fingerprint_hex,
            &sas_code,
        )?;
        Ok(PhoneToPhoneChallenge {
            challenge_id,
            local_fingerprint_hex: local_fingerprint_hex.trim().to_ascii_lowercase(),
            spake_msg,
        })
    }

    pub fn complete_phone_to_phone_session(
        &self,
        challenge_id: String,
        peer_spake_msg: Vec<u8>,
        peer_confirm_mac: Option<Vec<u8>>,
    ) -> Result<PhoneToPhoneSessionResult, IosBridgeError> {
        let (session_key_blake3_hex, local_confirm_mac) = self.runtime.complete_spake_session(
            &challenge_id,
            &peer_spake_msg,
            peer_confirm_mac.as_deref(),
        )?;
        Ok(PhoneToPhoneSessionResult {
            established: true,
            session_key_blake3_hex,
            local_confirm_mac,
        })
    }
}

fn scan_annex_b_nals(data: &[u8]) -> (u32, bool) {
    let mut nal_count = 0u32;
    let mut is_keyframe = false;
    let mut i = 0usize;
    while i + 3 < data.len() {
        let start_len = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        if let Some(&hdr) = data.get(i + start_len) {
            nal_count = nal_count.saturating_add(1);
            let nal_type = hdr & 0x1F;
            if matches!(nal_type, 5 | 7) {
                is_keyframe = true;
            }
        }
        i += start_len + 1;
    }
    (nal_count, is_keyframe)
}

fn sanitize_notification_text(raw: &str, max_bytes: usize) -> String {
    let filtered: String = raw
        .chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect();
    if filtered.len() <= max_bytes {
        return filtered;
    }
    let mut end = max_bytes;
    while !filtered.is_char_boundary(end) {
        end -= 1;
    }
    filtered[..end].to_string()
}

fn extract_otp_6(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|tok| tok.len() == 6 && tok.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
}
