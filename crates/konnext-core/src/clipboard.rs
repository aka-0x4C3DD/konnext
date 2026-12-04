use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::aead::array::Array;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use konnext_proto::desktop_deep::{
    ClipboardPngChunk, chunk_clipboard_png, reassemble_clipboard_png,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::MAX_CLIPBOARD_IMAGE_BYTES;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::CoreError;
use crate::otp::extract_otp;

const MAX_HISTORY: usize = 20;
const MAX_DECODED_CLIPBOARD_RGBA: usize = 64 * 1024 * 1024;
const MAX_PERSISTED_ENTRIES: usize = 100;
const MAX_INFLIGHT_IMAGES: usize = 4;
const CLIP_STORE_MAGIC: &[u8; 8] = b"KNXCLP01";
const CLIP_STORE_AAD: &[u8] = b"org.konnext.Konnext.clipboard_history.v1";

pub type OutboundPngBundle = (u64, u32, u32, [u8; 32], Vec<ClipboardPngChunk>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub png_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub seq: u64,
    pub blake3_hash: [u8; 32],
    pub text: String,
    pub from_remote: bool,
    pub image_png: Option<ClipboardImage>,
}

#[derive(Debug)]
struct PendingInboundImage {
    width: u32,
    height: u32,
    png_len: u32,
    blake3_hash: [u8; 32],
    chunks: Vec<ClipboardPngChunk>,
}

#[derive(Debug, Default)]
pub struct ClipboardTracker {
    next_seq: u64,
    last_hash: Option<[u8; 32]>,
    history: VecDeque<ClipboardEntry>,
    inbound_images: HashMap<(CertFingerprint, u64), PendingInboundImage>,
}

impl ClipboardTracker {
    pub fn prepare_outbound_text(&mut self, text: &str) -> Option<(u64, [u8; 32], String)> {
        if text.is_empty() {
            return None;
        }
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        if self.last_hash == Some(hash) {
            return None;
        }
        self.next_seq += 1;
        self.last_hash = Some(hash);
        let entry = ClipboardEntry {
            seq: self.next_seq,
            blake3_hash: hash,
            text: text.to_string(),
            from_remote: false,
            image_png: None,
        };
        self.push_history(entry);
        Some((self.next_seq, hash, text.to_string()))
    }

    pub fn accept_inbound_text(&mut self, hash: [u8; 32], text: &str) -> bool {
        if self.last_hash == Some(hash) {
            return false;
        }
        self.next_seq += 1;
        self.last_hash = Some(hash);
        self.push_history(ClipboardEntry {
            seq: self.next_seq,
            blake3_hash: hash,
            text: text.to_string(),
            from_remote: true,
            image_png: None,
        });
        true
    }

    pub fn prepare_outbound_png(
        &mut self,
        png_bytes: Vec<u8>,
    ) -> Result<Option<OutboundPngBundle>, CoreError> {
        let (width, height, _) = decode_and_verify_png(&png_bytes)?;
        let hash = *blake3::hash(&png_bytes).as_bytes();
        if self.last_hash == Some(hash) {
            return Ok(None);
        }
        self.next_seq += 1;
        let seq = self.next_seq;
        let chunks = chunk_clipboard_png(seq, &png_bytes)?;
        self.last_hash = Some(hash);
        self.push_history(ClipboardEntry {
            seq,
            blake3_hash: hash,
            text: format!("[PNG {width}×{height} • {} B]", png_bytes.len()),
            from_remote: false,
            image_png: Some(ClipboardImage {
                width,
                height,
                png_bytes,
            }),
        });
        Ok(Some((seq, width, height, hash, chunks)))
    }

    pub fn accept_inbound_png_meta(
        &mut self,
        peer_fp: CertFingerprint,
        seq: u64,
        width: u32,
        height: u32,
        png_len: u32,
        blake3_hash: [u8; 32],
    ) {
        if png_len == 0
            || !matches!(usize::try_from(png_len), Ok(n) if n <= MAX_CLIPBOARD_IMAGE_BYTES)
            || width == 0
            || height == 0
        {
            return;
        }
        if self.last_hash == Some(blake3_hash) {
            return;
        }
        if self.inbound_images.len() >= MAX_INFLIGHT_IMAGES
            && let Some(oldest_key) = self.inbound_images.keys().next().copied()
        {
            self.inbound_images.remove(&oldest_key);
        }
        self.inbound_images.insert(
            (peer_fp, seq),
            PendingInboundImage {
                width,
                height,
                png_len,
                blake3_hash,
                chunks: Vec::new(),
            },
        );
    }

    pub fn accept_inbound_png_chunk(
        &mut self,
        peer_fp: CertFingerprint,
        chunk: ClipboardPngChunk,
    ) -> Result<Option<ClipboardEntry>, CoreError> {
        chunk.validate()?;
        let key = (peer_fp, chunk.seq);
        let Some(pending) = self.inbound_images.get_mut(&key) else {
            return Ok(None);
        };
        if chunk.total_len != pending.png_len || chunk.image_blake3 != pending.blake3_hash {
            self.inbound_images.remove(&key);
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "clipboard PNG chunk header mismatch",
            )));
        }
        if !pending
            .chunks
            .iter()
            .any(|existing| existing.chunk_index == chunk.chunk_index)
        {
            pending.chunks.push(chunk);
        }
        if pending.chunks.len() < pending.chunks[0].total_chunks as usize {
            return Ok(None);
        }

        let completed = self
            .inbound_images
            .remove(&key)
            .ok_or_else(|| CoreError::Io(io::Error::other("missing pending clipboard image")))?;
        let png_bytes =
            reassemble_clipboard_png(&completed.chunks, completed.png_len, completed.blake3_hash)?;
        let (dec_w, dec_h, _) = decode_and_verify_png(&png_bytes)?;
        if (dec_w, dec_h) != (completed.width, completed.height) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "decoded PNG dimensions disagree with ClipImageMeta",
            )));
        }
        if self.last_hash == Some(completed.blake3_hash) {
            return Ok(None);
        }
        self.next_seq += 1;
        self.last_hash = Some(completed.blake3_hash);
        let entry = ClipboardEntry {
            seq: self.next_seq,
            blake3_hash: completed.blake3_hash,
            text: format!("[PNG {dec_w}×{dec_h} • {} B]", png_bytes.len()),
            from_remote: true,
            image_png: Some(ClipboardImage {
                width: dec_w,
                height: dec_h,
                png_bytes,
            }),
        };
        self.push_history(entry.clone());
        Ok(Some(entry))
    }

    pub fn replace_history(&mut self, entries: Vec<ClipboardEntry>) {
        self.history.clear();
        for entry in entries.into_iter().take(MAX_HISTORY) {
            self.history.push_back(entry);
        }
    }

    #[must_use]
    pub const fn history(&self) -> &VecDeque<ClipboardEntry> {
        &self.history
    }

    fn push_history(&mut self, entry: ClipboardEntry) {
        self.history.push_front(entry);
        while self.history.len() > MAX_HISTORY {
            self.history.pop_back();
        }
    }
}

pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, CoreError> {
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(usize::try_from(height).ok()?))
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| {
            CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "bad image size",
            ))
        })?;
    if width == 0 || height == 0 || rgba.len() != expected || expected > MAX_DECODED_CLIPBOARD_RGBA
    {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid RGBA buffer for PNG encoding",
        )));
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc
            .write_header()
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
        writer
            .finish()
            .map_err(|e| CoreError::Io(io::Error::other(e.to_string())))?;
    }
    if out.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "encoded PNG exceeds 16 MiB clipboard limit",
        )));
    }
    Ok(out)
}

pub fn decode_and_verify_png(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), CoreError> {
    if png_bytes.is_empty() || png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard PNG payload empty or exceeds 16 MiB",
        )));
    }
    let mut dec = png::Decoder::new(Cursor::new(png_bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = dec
        .read_info()
        .map_err(|e| CoreError::Io(io::Error::new(io::ErrorKind::InvalidData, e.to_string())))?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if width == 0 || height == 0 {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "clipboard PNG has zero dimensions",
        )));
    }
    let buf_len = reader.output_buffer_size().ok_or_else(|| {
        CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "PNG size overflow",
        ))
    })?;
    if buf_len > MAX_DECODED_CLIPBOARD_RGBA {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "clipboard PNG exceeds decoded pixel cap",
        )));
    }
    let mut buf = vec![0u8; buf_len];
    let out = reader
        .next_frame(&mut buf)
        .map_err(|e| CoreError::Io(io::Error::new(io::ErrorKind::InvalidData, e.to_string())))?;
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(usize::try_from(height).ok()?))
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| {
            CoreError::Io(io::Error::new(io::ErrorKind::InvalidData, "size overflow"))
        })?;
    if out.color_type != png::ColorType::Rgba || out.buffer_size() != expected {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "clipboard PNG is not 8-bit RGBA",
        )));
    }
    buf.truncate(expected);
    Ok((width, height, buf))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardHistoryTtl {
    OneDay,
    SevenDays,
    #[default]
    ThirtyDays,
    NinetyDays,
    OneYear,
}

impl ClipboardHistoryTtl {
    pub const ALL: [Self; 5] = [
        Self::OneDay,
        Self::SevenDays,
        Self::ThirtyDays,
        Self::NinetyDays,
        Self::OneYear,
    ];

    #[must_use]
    pub const fn as_secs(self) -> u64 {
        match self {
            Self::OneDay => 86_400,
            Self::SevenDays => 7 * 86_400,
            Self::ThirtyDays => 30 * 86_400,
            Self::NinetyDays => 90 * 86_400,
            Self::OneYear => 365 * 86_400,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OneDay => "1 day",
            Self::SevenDays => "7 days",
            Self::ThirtyDays => "30 days",
            Self::NinetyDays => "90 days",
            Self::OneYear => "1 year",
        }
    }
}

impl fmt::Display for ClipboardHistoryTtl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardPrivacyHint {
    Normal,
    ConcealedPasswordManager,
    OtpExtracted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PersistedClipboardPayload {
    Text(String),
    Png(ClipboardImage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedClipboardEntry {
    pub id: Uuid,
    pub created_at_secs: u64,
    pub expires_at_secs: u64,
    pub from_remote: bool,
    pub blake3_hash: [u8; 32],
    pub payload: PersistedClipboardPayload,
}

pub trait ClipboardKeyProvider: Send + Sync {
    fn load_or_create_key(&self) -> Result<Zeroizing<[u8; 32]>, CoreError>;
}

/// Loads or creates the 32-byte clipboard AEAD key from the OS keyring (`keyring`), falling
/// back to a `0600` key file in `fallback_dir` only when no keyring service is available.
#[derive(Debug, Clone)]
pub struct KeyringClipboardKeyProvider {
    profile: String,
    fallback_dir: PathBuf,
}

impl KeyringClipboardKeyProvider {
    #[must_use]
    pub fn new(profile: impl Into<String>, fallback_dir: PathBuf) -> Self {
        Self {
            profile: profile.into(),
            fallback_dir,
        }
    }
}

impl ClipboardKeyProvider for KeyringClipboardKeyProvider {
    fn load_or_create_key(&self) -> Result<Zeroizing<[u8; 32]>, CoreError> {
        Ok(
            konnext_platform::persistent_clipboard::load_or_create_clipboard_key(
                &self.profile,
                &self.fallback_dir,
            )?,
        )
    }
}

#[derive(Debug, Clone)]
pub struct LocalKeyFileProvider {
    key_path: PathBuf,
}

impl LocalKeyFileProvider {
    #[must_use]
    pub fn new(key_path: PathBuf) -> Self {
        Self { key_path }
    }
}

impl ClipboardKeyProvider for LocalKeyFileProvider {
    fn load_or_create_key(&self) -> Result<Zeroizing<[u8; 32]>, CoreError> {
        if self.key_path.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = fs::metadata(&self.key_path)?.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    return Err(CoreError::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "clipboard AEAD key file permissions are too broad",
                    )));
                }
            }
            let bytes = Zeroizing::new(fs::read(&self.key_path)?);
            if bytes.len() == 32 {
                let mut key = Zeroizing::new([0u8; 32]);
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
        if let Some(parent) = self.key_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let key = random_32_bytes();
        write_private_file(&self.key_path, key.as_ref())?;
        Ok(key)
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedClipboardBlob {
    entries: Vec<PersistedClipboardEntry>,
}

pub struct PersistentClipboardStore {
    enc_path: PathBuf,
    key_provider: Arc<dyn ClipboardKeyProvider>,
    ttl: ClipboardHistoryTtl,
    entries: Vec<PersistedClipboardEntry>,
}

impl PersistentClipboardStore {
    pub fn open_or_init(
        dir: &Path,
        key_provider: Arc<dyn ClipboardKeyProvider>,
        ttl: ClipboardHistoryTtl,
    ) -> Result<Self, CoreError> {
        fs::create_dir_all(dir)?;
        let enc_path = dir.join("clipboard_history.enc");
        let mut entries = if enc_path.exists() {
            let key = key_provider.load_or_create_key()?;
            decrypt_blob(&enc_path, &key)?
        } else {
            Vec::new()
        };
        let now = now_secs();
        let before = entries.len();
        entries.retain(|e| e.expires_at_secs > now);
        let store = Self {
            enc_path,
            key_provider,
            ttl,
            entries,
        };
        if store.entries.len() != before {
            store.save()?;
        }
        Ok(store)
    }

    pub fn set_ttl(&mut self, ttl: ClipboardHistoryTtl) {
        self.ttl = ttl;
    }

    #[must_use]
    pub fn entries(&self) -> &[PersistedClipboardEntry] {
        &self.entries
    }

    #[must_use]
    pub fn to_clipboard_entries(&self) -> Vec<ClipboardEntry> {
        self.entries
            .iter()
            .enumerate()
            .map(|(idx, item)| match &item.payload {
                PersistedClipboardPayload::Text(text) => ClipboardEntry {
                    seq: (idx + 1) as u64,
                    blake3_hash: item.blake3_hash,
                    text: text.clone(),
                    from_remote: item.from_remote,
                    image_png: None,
                },
                PersistedClipboardPayload::Png(img) => ClipboardEntry {
                    seq: (idx + 1) as u64,
                    blake3_hash: item.blake3_hash,
                    text: format!(
                        "[PNG {}×{} • {} B]",
                        img.width,
                        img.height,
                        img.png_bytes.len()
                    ),
                    from_remote: item.from_remote,
                    image_png: Some(img.clone()),
                },
            })
            .collect()
    }

    pub fn record_text(
        &mut self,
        text: &str,
        from_remote: bool,
        hint: ClipboardPrivacyHint,
        now_secs_val: u64,
    ) -> Result<bool, CoreError> {
        if hint != ClipboardPrivacyHint::Normal
            || text.trim().is_empty()
            || extract_otp(text).is_some()
        {
            return Ok(false);
        }
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        self.insert_entry(
            PersistedClipboardEntry {
                id: Uuid::new_v4(),
                created_at_secs: now_secs_val,
                expires_at_secs: now_secs_val.saturating_add(self.ttl.as_secs()),
                from_remote,
                blake3_hash: hash,
                payload: PersistedClipboardPayload::Text(text.to_string()),
            },
            now_secs_val,
        )?;
        Ok(true)
    }

    pub fn record_png(
        &mut self,
        width: u32,
        height: u32,
        png_bytes: &[u8],
        from_remote: bool,
        hint: ClipboardPrivacyHint,
        now_secs_val: u64,
    ) -> Result<bool, CoreError> {
        if hint != ClipboardPrivacyHint::Normal {
            return Ok(false);
        }
        let (dec_w, dec_h, _) = decode_and_verify_png(png_bytes)?;
        if (dec_w, dec_h) != (width, height) {
            return Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PNG dimensions mismatch",
            )));
        }
        let hash = *blake3::hash(png_bytes).as_bytes();
        self.insert_entry(
            PersistedClipboardEntry {
                id: Uuid::new_v4(),
                created_at_secs: now_secs_val,
                expires_at_secs: now_secs_val.saturating_add(self.ttl.as_secs()),
                from_remote,
                blake3_hash: hash,
                payload: PersistedClipboardPayload::Png(ClipboardImage {
                    width,
                    height,
                    png_bytes: png_bytes.to_vec(),
                }),
            },
            now_secs_val,
        )?;
        Ok(true)
    }

    pub fn purge_expired(&mut self, now_secs_val: u64) -> Result<usize, CoreError> {
        let before = self.entries.len();
        self.entries.retain(|e| e.expires_at_secs > now_secs_val);
        let removed = before - self.entries.len();
        if removed > 0 {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn clear(&mut self) -> Result<(), CoreError> {
        self.entries.clear();
        self.save()
    }

    fn insert_entry(
        &mut self,
        entry: PersistedClipboardEntry,
        now_secs_val: u64,
    ) -> Result<(), CoreError> {
        self.entries
            .retain(|e| e.expires_at_secs > now_secs_val && e.blake3_hash != entry.blake3_hash);
        self.entries.insert(0, entry);
        if self.entries.len() > MAX_PERSISTED_ENTRIES {
            self.entries.truncate(MAX_PERSISTED_ENTRIES);
        }
        self.save()
    }

    fn save(&self) -> Result<(), CoreError> {
        let key = self.key_provider.load_or_create_key()?;
        let blob = Zeroizing::new(serde_json::to_vec(&PersistedClipboardBlob {
            entries: self.entries.clone(),
        })?);
        let nonce_bytes = random_12_bytes();
        let cipher = ChaCha20Poly1305::new(&Array(*key));
        let ciphertext = cipher
            .encrypt(
                &Array(nonce_bytes),
                Payload {
                    msg: blob.as_ref(),
                    aad: CLIP_STORE_AAD,
                },
            )
            .map_err(|_| CoreError::Io(io::Error::other("clipboard history encryption failed")))?;

        let mut out = Vec::with_capacity(CLIP_STORE_MAGIC.len() + 12 + ciphertext.len());
        out.extend_from_slice(CLIP_STORE_MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        write_private_file(&self.enc_path, &out)
    }
}

fn decrypt_blob(path: &Path, key: &[u8; 32]) -> Result<Vec<PersistedClipboardEntry>, CoreError> {
    let raw = fs::read(path)?;
    let header_len = CLIP_STORE_MAGIC.len() + 12;
    if raw.len() < header_len || &raw[..CLIP_STORE_MAGIC.len()] != CLIP_STORE_MAGIC {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "corrupted encrypted clipboard history header",
        )));
    }
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&raw[CLIP_STORE_MAGIC.len()..header_len]);
    let cipher = ChaCha20Poly1305::new(&Array(*key));
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                &Array(nonce),
                Payload {
                    msg: &raw[header_len..],
                    aad: CLIP_STORE_AAD,
                },
            )
            .map_err(|_| {
                CoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "clipboard history AEAD authentication failed",
                ))
            })?,
    );
    let parsed: PersistedClipboardBlob = serde_json::from_slice(plaintext.as_ref())?;
    Ok(parsed.entries)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}

fn random_32_bytes() -> Zeroizing<[u8; 32]> {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let c = *Uuid::new_v4().as_bytes();
    let mut out = Zeroizing::new([0u8; 32]);
    for i in 0..16 {
        out[i] = a[i] ^ b[i].rotate_left(3);
        out[i + 16] = b[i] ^ c[i].rotate_right(5);
    }
    out
}

fn random_12_bytes() -> [u8; 12] {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let mut out = [0u8; 12];
    for (dst, (x, y)) in out.iter_mut().zip(a.iter().zip(b.iter())) {
        *dst = *x ^ y.rotate_left(1);
    }
    out
}

#[must_use]
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
