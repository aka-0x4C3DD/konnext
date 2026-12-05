//! Keyring-AEAD (`ChaCha20Poly1305`) encrypted persistent clipboard history (`Text` & `Png`)
//! with configurable `1 day – 1 year` TTL, automatic purge, `0600` Unix storage permissions,
//! strict concealed / 2FA OTP exclusion, and PNG chunk/header verification.

use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::aead::array::Array;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use konnext_proto::APP_ID;
use konnext_proto::message::MAX_CLIPBOARD_IMAGE_BYTES;
use konnext_proto::screen::MAX_DISPLAY_DIMENSION;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::clipboard::is_concealed_mime_list;
use crate::error::PlatformError;

pub const MIN_HISTORY_TTL_SECS: u64 = 86_400; // 1 day
pub const MAX_HISTORY_TTL_SECS: u64 = 365 * 86_400; // 1 year
pub const DEFAULT_HISTORY_TTL_SECS: u64 = 7 * 86_400;
pub const MAX_CLIPBOARD_HISTORY_ENTRIES: usize = 1000;

const STORE_MAGIC: &[u8; 9] = b"KNXTCLIP1";
const NONCE_BYTES: usize = 12;
const KEY_BYTES: usize = 32;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_DECODED_RGBA_BYTES: usize = 64 * 1024 * 1024;

/// Configuration for [`PersistentClipboardStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardHistoryConfig {
    pub ttl_secs: u64,
    pub max_entries: usize,
}

impl Default for ClipboardHistoryConfig {
    fn default() -> Self {
        Self {
            ttl_secs: DEFAULT_HISTORY_TTL_SECS,
            max_entries: 100,
        }
    }
}

impl ClipboardHistoryConfig {
    /// Validate `ttl_secs` in `1 day..=1 year` and `max_entries` in `1..=1000`.
    pub fn new(ttl_secs: u64, max_entries: usize) -> Result<Self, PlatformError> {
        if !(MIN_HISTORY_TTL_SECS..=MAX_HISTORY_TTL_SECS).contains(&ttl_secs) {
            return Err(PlatformError::Clipboard(format!(
                "clipboard history TTL {ttl_secs}s must be within {MIN_HISTORY_TTL_SECS}..={MAX_HISTORY_TTL_SECS}"
            )));
        }
        if max_entries == 0 || max_entries > MAX_CLIPBOARD_HISTORY_ENTRIES {
            return Err(PlatformError::Clipboard(format!(
                "clipboard history max_entries {max_entries} must be within 1..={MAX_CLIPBOARD_HISTORY_ENTRIES}"
            )));
        }
        Ok(Self {
            ttl_secs,
            max_entries,
        })
    }
}

/// Sensitivity markers evaluated before any clipboard item may touch persistent storage.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClipboardItemSensitivity<'a> {
    pub concealed: bool,
    pub mime_types: &'a [&'a str],
    pub otp_extracted: bool,
}

impl ClipboardItemSensitivity<'_> {
    #[must_use]
    pub fn is_sensitive(self) -> bool {
        self.concealed || self.otp_extracted || is_concealed_mime_list(self.mime_types)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardPayload {
    Text(String),
    Png(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistentClipboardEntry {
    pub id: Uuid,
    pub created_at_secs: u64,
    pub expires_at_secs: u64,
    pub blake3_hash: [u8; 32],
    pub from_remote: bool,
    pub payload: ClipboardPayload,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredClipboardHistory {
    entries: Vec<PersistentClipboardEntry>,
}

/// Decoded and validated PNG image ready for clipboard sync or display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPng {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub blake3_hash: [u8; 32],
}

/// Validate a `<= 16 MiB` PNG byte stream (signature + chunks via `png 0.18.1`) and decode to
/// `RGBA8`, computing its `BLAKE3` digest.
pub fn validate_and_decode_png(png_bytes: &[u8]) -> Result<ValidatedPng, PlatformError> {
    if png_bytes.is_empty() || png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(PlatformError::Clipboard(format!(
            "clipboard PNG payload empty or exceeds {MAX_CLIPBOARD_IMAGE_BYTES} bytes"
        )));
    }
    if !png_bytes.starts_with(PNG_SIGNATURE) {
        return Err(PlatformError::Clipboard(
            "clipboard payload is missing PNG file signature".into(),
        ));
    }

    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(png_bytes),
        png::Limits {
            bytes: MAX_DECODED_RGBA_BYTES,
        },
    );
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| PlatformError::Clipboard(format!("invalid PNG header/chunks: {e}")))?;

    let info = reader.info();
    if info.width == 0
        || info.height == 0
        || info.width > MAX_DISPLAY_DIMENSION
        || info.height > MAX_DISPLAY_DIMENSION
    {
        return Err(PlatformError::Clipboard(format!(
            "PNG dimensions {}x{} out of bounds",
            info.width, info.height
        )));
    }

    let out_size = reader
        .output_buffer_size()
        .ok_or_else(|| PlatformError::Clipboard("PNG output buffer size overflow".into()))?;
    if out_size > MAX_DECODED_RGBA_BYTES {
        return Err(PlatformError::Clipboard(
            "decoded PNG exceeds 64 MiB memory ceiling".into(),
        ));
    }
    let mut buf = vec![0u8; out_size];
    let frame_info = reader
        .next_frame(&mut buf)
        .map_err(|e| PlatformError::Clipboard(format!("corrupt PNG image data: {e}")))?;
    buf.truncate(frame_info.buffer_size());

    let rgba = match frame_info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((buf.len() / 3) * 4);
            for rgb in buf.as_chunks::<3>().0 {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 0xFF]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((buf.len() / 2) * 4);
            for ga in buf.as_chunks::<2>().0 {
                out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(buf.len() * 4);
            for g in buf {
                out.extend_from_slice(&[g, g, g, 0xFF]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(PlatformError::Clipboard(
                "unexpected indexed PNG after normalization".into(),
            ));
        }
    };

    Ok(ValidatedPng {
        width: frame_info.width,
        height: frame_info.height,
        rgba,
        blake3_hash: *blake3::hash(png_bytes).as_bytes(),
    })
}

/// Encode `RGBA8` pixels into a validated `<= 16 MiB` PNG byte vector.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, PlatformError> {
    if width == 0 || height == 0 || width > MAX_DISPLAY_DIMENSION || height > MAX_DISPLAY_DIMENSION
    {
        return Err(PlatformError::Clipboard(format!(
            "PNG dimensions {width}x{height} out of bounds"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| PlatformError::Clipboard("PNG pixel buffer overflow".into()))?;
    if rgba.len() != expected {
        return Err(PlatformError::Clipboard(format!(
            "RGBA buffer length {} does not match {width}x{height} ({expected})",
            rgba.len()
        )));
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| PlatformError::Clipboard(format!("PNG header encode error: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| PlatformError::Clipboard(format!("PNG pixel encode error: {e}")))?;
    }
    if out.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(PlatformError::Clipboard(format!(
            "encoded PNG ({} bytes) exceeds 16 MiB ceiling",
            out.len()
        )));
    }
    Ok(out)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn fill_csprng(buf: &mut [u8]) -> Result<(), PlatformError> {
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(buf)
        .map_err(|_| PlatformError::Keyring("OS CSPRNG failure".into()))
}

#[cfg(unix)]
fn verify_0600(path: &Path) -> Result<(), PlatformError> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::metadata(path)?.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(PlatformError::InsecurePermissions(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn verify_0600(_path: &Path) -> Result<(), PlatformError> {
    Ok(())
}

fn write_atomic_0600(path: &Path, bytes: &[u8]) -> Result<(), PlatformError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("clip"),
        Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);
    {
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn encode_hex(bytes: &[u8; KEY_BYTES]) -> Zeroizing<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(KEY_BYTES * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    Zeroizing::new(s)
}

fn decode_hex_key(raw: &str) -> Result<Zeroizing<[u8; KEY_BYTES]>, PlatformError> {
    let trimmed = raw.trim();
    if trimmed.len() != KEY_BYTES * 2 {
        return Err(PlatformError::Keyring("invalid AEAD key length".into()));
    }
    let mut out = Zeroizing::new([0u8; KEY_BYTES]);
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk)
            .map_err(|_| PlatformError::Keyring("non-UTF8 key encoding".into()))?;
        out[idx] = u8::from_str_radix(pair, 16)
            .map_err(|_| PlatformError::Keyring("invalid hex in AEAD key".into()))?;
    }
    Ok(out)
}

fn load_or_create_file_key(
    profile: &str,
    dir: &Path,
) -> Result<Zeroizing<[u8; KEY_BYTES]>, PlatformError> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{profile}.clip.key"));
    if path.exists() {
        verify_0600(&path)?;
        let raw = Zeroizing::new(fs::read_to_string(&path)?);
        return decode_hex_key(&raw);
    }
    let mut key = Zeroizing::new([0u8; KEY_BYTES]);
    fill_csprng(key.as_mut())?;
    let hex = encode_hex(&key);
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(&path)?;
    file.write_all(hex.as_bytes())?;
    file.sync_all()?;
    Ok(key)
}

/// Load or create the 32-byte clipboard AEAD key from the OS keyring, falling back to a `0600`
/// key file in `fallback_dir` only when no OS keyring is available.
pub fn load_or_create_clipboard_key(
    profile: &str,
    fallback_dir: &Path,
) -> Result<Zeroizing<[u8; KEY_BYTES]>, PlatformError> {
    load_or_create_keyring_or_fallback(profile, fallback_dir)
}

/// Load or create the 32-byte clipboard AEAD key in a `0600` key file inside `dir` (for
/// isolated test sandboxes).
pub fn load_or_create_clipboard_key_file_only(
    profile: &str,
    dir: &Path,
) -> Result<Zeroizing<[u8; KEY_BYTES]>, PlatformError> {
    load_or_create_file_key(profile, dir)
}

fn load_or_create_keyring_or_fallback(
    profile: &str,
    fallback_dir: &Path,
) -> Result<Zeroizing<[u8; KEY_BYTES]>, PlatformError> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        let user = format!("clipboard-history-{profile}");
        if crate::keystore::is_os_keyring_available()
            && let Ok(entry) = keyring::Entry::new(APP_ID, &user)
        {
            match entry.get_password() {
                Ok(raw) => match decode_hex_key(&raw) {
                    Ok(key) => return Ok(key),
                    Err(err) => {
                        tracing::warn!("invalid keyring clipboard key, regenerating: {err}");
                    }
                },
                Err(keyring::Error::NoEntry) => {
                    let mut key = Zeroizing::new([0u8; KEY_BYTES]);
                    fill_csprng(key.as_mut())?;
                    let hex = encode_hex(&key);
                    if entry.set_password(&hex).is_ok() {
                        return Ok(key);
                    }
                    tracing::debug!("keyring unavailable on clipboard key write; using 0600 file");
                }
                Err(err) => {
                    tracing::debug!("keyring unavailable ({err}); using 0600 clipboard key file");
                }
            }
        }
    }
    load_or_create_file_key(profile, fallback_dir)
}

/// Encrypted at-rest clipboard history store (`ChaCha20Poly1305`, `0600` Unix permissions).
pub struct PersistentClipboardStore {
    store_path: PathBuf,
    key: Zeroizing<[u8; KEY_BYTES]>,
    config: ClipboardHistoryConfig,
    entries: Vec<PersistentClipboardEntry>,
}

impl PersistentClipboardStore {
    /// Open using OS Keyring (`keyring`) with automatic `0600` file fallback ONLY when headless
    /// keyring is unavailable.
    pub fn open(
        store_path: &Path,
        fallback_key_dir: &Path,
        profile: &str,
        config: ClipboardHistoryConfig,
    ) -> Result<Self, PlatformError> {
        let key = load_or_create_keyring_or_fallback(profile, fallback_key_dir)?;
        Self::open_with_key(store_path, key, config, Some(now_epoch_secs()))
    }

    /// Open using an explicit `0600` key file in `key_dir` (for isolated test sandboxes).
    pub fn open_file_key_only(
        store_path: &Path,
        key_dir: &Path,
        profile: &str,
        config: ClipboardHistoryConfig,
    ) -> Result<Self, PlatformError> {
        let key = load_or_create_file_key(profile, key_dir)?;
        Self::open_with_key(store_path, key, config, None)
    }

    fn open_with_key(
        store_path: &Path,
        key: Zeroizing<[u8; KEY_BYTES]>,
        config: ClipboardHistoryConfig,
        purge_at_secs: Option<u64>,
    ) -> Result<Self, PlatformError> {
        let mut store = Self {
            store_path: store_path.to_path_buf(),
            key,
            config,
            entries: Vec::new(),
        };
        if store_path.exists() {
            verify_0600(store_path)?;
            let raw = fs::read(store_path)?;
            store.entries = decrypt_history(&store.key, &raw)?.entries;
            if let Some(now_secs) = purge_at_secs {
                let purged = store.purge_expired_at(now_secs)?;
                if purged > 0 {
                    tracing::debug!(purged, "purged expired persistent clipboard entries");
                }
            }
        }
        Ok(store)
    }

    /// Persist a `Text` or `Png` clipboard item at `now_secs`.
    ///
    /// **STRIDE mandatory rule:** items flagged `concealed`, matching password-manager MIME types,
    /// or `otp_extracted` are ALWAYS rejected before touching disk.
    pub fn record_at(
        &mut self,
        payload: ClipboardPayload,
        sensitivity: ClipboardItemSensitivity<'_>,
        from_remote: bool,
        now_secs: u64,
    ) -> Result<&PersistentClipboardEntry, PlatformError> {
        if sensitivity.is_sensitive() {
            return Err(PlatformError::ConcealedClipboard);
        }
        let blake3_hash = match &payload {
            ClipboardPayload::Text(text) => {
                if text.is_empty() {
                    return Err(PlatformError::Clipboard(
                        "cannot persist empty clipboard text".into(),
                    ));
                }
                *blake3::hash(text.as_bytes()).as_bytes()
            }
            ClipboardPayload::Png(bytes) => validate_and_decode_png(bytes)?.blake3_hash,
        };

        self.retain_unexpired(now_secs);
        self.entries.retain(|e| e.blake3_hash != blake3_hash);
        let entry = PersistentClipboardEntry {
            id: Uuid::new_v4(),
            created_at_secs: now_secs,
            expires_at_secs: now_secs.saturating_add(self.config.ttl_secs),
            blake3_hash,
            from_remote,
            payload,
        };
        self.entries.insert(0, entry);
        self.entries.truncate(self.config.max_entries);
        self.flush()?;
        Ok(&self.entries[0])
    }

    /// Convenience wrapper recording at the current Unix epoch time.
    pub fn record(
        &mut self,
        payload: ClipboardPayload,
        sensitivity: ClipboardItemSensitivity<'_>,
        from_remote: bool,
    ) -> Result<&PersistentClipboardEntry, PlatformError> {
        self.record_at(payload, sensitivity, from_remote, now_epoch_secs())
    }

    /// Purge entries whose TTL elapsed at or before `now_secs`, re-encrypting the store if changed.
    pub fn purge_expired_at(&mut self, now_secs: u64) -> Result<usize, PlatformError> {
        let before = self.entries.len();
        self.retain_unexpired(now_secs);
        let removed = before - self.entries.len();
        if removed > 0 {
            self.flush()?;
        }
        Ok(removed)
    }

    /// Purge expired entries as of `now_secs` and return active entries newest-first.
    pub fn entries_at(
        &mut self,
        now_secs: u64,
    ) -> Result<&[PersistentClipboardEntry], PlatformError> {
        let _ = self.purge_expired_at(now_secs)?;
        Ok(&self.entries)
    }

    /// Purge expired entries using current wall clock and return active entries newest-first.
    pub fn entries(&mut self) -> Result<&[PersistentClipboardEntry], PlatformError> {
        self.entries_at(now_epoch_secs())
    }

    /// Wipe all persisted entries and persist the empty encrypted store.
    pub fn clear(&mut self) -> Result<(), PlatformError> {
        self.entries.clear();
        self.flush()
    }

    fn retain_unexpired(&mut self, now_secs: u64) {
        self.entries.retain(|e| now_secs < e.expires_at_secs);
    }

    fn flush(&self) -> Result<(), PlatformError> {
        let serialized = Zeroizing::new(
            serde_json::to_vec(&StoredClipboardHistory {
                entries: self.entries.clone(),
            })
            .map_err(|e| PlatformError::Clipboard(format!("clipboard serialize failed: {e}")))?,
        );
        let blob = encrypt_history(&self.key, &serialized)?;
        write_atomic_0600(&self.store_path, &blob)
    }
}

fn encrypt_history(key: &[u8; KEY_BYTES], plaintext: &[u8]) -> Result<Vec<u8>, PlatformError> {
    let mut nonce_bytes = [0u8; NONCE_BYTES];
    fill_csprng(&mut nonce_bytes)?;
    let mut header = Vec::with_capacity(STORE_MAGIC.len() + NONCE_BYTES);
    header.extend_from_slice(STORE_MAGIC);
    header.extend_from_slice(&nonce_bytes);

    let cipher = ChaCha20Poly1305::new(&Array(*key));
    let nonce = Array(nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &header,
            },
        )
        .map_err(|_| PlatformError::Clipboard("clipboard AEAD encryption failed".into()))?;

    let mut out = header;
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_history(
    key: &[u8; KEY_BYTES],
    raw: &[u8],
) -> Result<StoredClipboardHistory, PlatformError> {
    let hdr_len = STORE_MAGIC.len() + NONCE_BYTES;
    if raw.len() < hdr_len + 16 || !raw.starts_with(STORE_MAGIC) {
        return Err(PlatformError::Clipboard(
            "corrupted or truncated encrypted clipboard store".into(),
        ));
    }
    let (header, ciphertext) = raw.split_at(hdr_len);
    let mut nonce_bytes = [0u8; NONCE_BYTES];
    nonce_bytes.copy_from_slice(&header[STORE_MAGIC.len()..hdr_len]);

    let cipher = ChaCha20Poly1305::new(&Array(*key));
    let nonce = Array(nonce_bytes);
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: header,
                },
            )
            .map_err(|_| PlatformError::Clipboard("clipboard AEAD authentication failed".into()))?,
    );
    serde_json::from_slice(&plaintext)
        .map_err(|e| PlatformError::Clipboard(format!("clipboard history decode failed: {e}")))
}
