//! Pure-Rust `.ipa` ZIP reader/writer, `Mach-O` `LC_CODE_SIGNATURE` signer/verifier,
//! `Apple ID` / anisette keystore metadata store, and 7-day auto-refresh scheduler.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::bufread::DeflateDecoder;
use flate2::write::DeflateEncoder;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use konnext_proto::APP_ID;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity, verify_cert_ed25519_signature};
use konnext_proto::phase4::IpaProvisionStatus;
use konnext_proto::screen::MAX_NAME_BYTES;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::PlatformError;

pub const IPA_PROVISION_LIFETIME_SECS: u64 = 7 * 24 * 60 * 60;
pub const IPA_REFRESH_LEAD_SECS: u64 = 48 * 60 * 60;

pub const CS_MAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
pub const CS_MAGIC_CODEDIRECTORY: u32 = 0xfade_0c02;
pub const CS_MAGIC_BLOBWRAPPER: u32 = 0xfade_0b01;

const CSSLOT_CODEDIRECTORY: u32 = 0x0000_0000;
const CSSLOT_SIGNATURESLOT: u32 = 0x0001_0000;

const MH_MAGIC_64: u32 = 0xFEED_FACF;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const CPU_SUBTYPE_ARM64_ALL: u32 = 0;
const MH_EXECUTE: u32 = 2;
const LC_SEGMENT_64: u32 = 0x19;
const LC_CODE_SIGNATURE: u32 = 0x1D;
const CODE_PAGE_SHIFT: u8 = 12;
const CODE_PAGE_SIZE: usize = 1 << CODE_PAGE_SHIFT;

const MAX_ZIP_ENTRIES: usize = 8_192;
const MAX_ZIP_ENTRY_BYTES: usize = 128 * 1024 * 1024;
const MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES: usize = 512 * 1024 * 1024;
const MAX_MOBILEPROVISION_BYTES: usize = 8 * 1024 * 1024;

const ZIP_LFH_SIG: u32 = 0x0403_4b50;
const ZIP_CDH_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_METHOD_STORED: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;

fn invalid_input(msg: impl Into<String>) -> PlatformError {
    PlatformError::Io(io::Error::new(io::ErrorKind::InvalidData, msg.into()))
}

// ============================================================================
// Pure-Rust ZIP reader/writer (STORED + DEFLATE via flate2)
// ============================================================================

/// A single archive entry inside a `.ipa` ZIP container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    pub name: String,
    pub data: Vec<u8>,
    pub unix_mode: u32,
    pub compress: bool,
}

fn validate_zip_entry_path(name: &str) -> Result<(), PlatformError> {
    if name.is_empty()
        || name.len() > 1024
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains(['\\', '\0', ':'])
        || name.chars().any(char::is_control)
    {
        return Err(invalid_input(format!("unsafe ZIP entry path {name:?}")));
    }
    let clean = name.strip_suffix('/').unwrap_or(name);
    if clean.is_empty() {
        return Err(invalid_input("empty ZIP directory entry path"));
    }
    for seg in clean.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(invalid_input(format!(
                "ZIP path traversal rejected: {name:?}"
            )));
        }
    }
    Ok(())
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn le_u16(b: &[u8], off: usize) -> Result<u16, PlatformError> {
    b.get(off..off + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| invalid_input("truncated ZIP u16"))
}

fn le_u32(b: &[u8], off: usize) -> Result<u32, PlatformError> {
    b.get(off..off + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| invalid_input("truncated ZIP u32"))
}

fn find_eocd(bytes: &[u8]) -> Result<usize, PlatformError> {
    if bytes.len() < 22 {
        return Err(invalid_input("ZIP buffer too short for EOCD"));
    }
    let min_pos = bytes.len().saturating_sub(22 + usize::from(u16::MAX));
    for pos in (min_pos..=bytes.len() - 22).rev() {
        if bytes[pos..pos + 4] == ZIP_EOCD_SIG.to_le_bytes() {
            let comment_len = usize::from(le_u16(bytes, pos + 20)?);
            if pos + 22 + comment_len == bytes.len() {
                return Ok(pos);
            }
        }
    }
    Err(invalid_input("ZIP End of Central Directory not found"))
}

/// Read and verify a `.ipa` ZIP archive, enforcing entry bounds and rejecting traversal,
/// absolute paths, symlinks (`0o120000`), and corrupted CRC/lengths.
pub fn read_zip_archive(bytes: &[u8]) -> Result<Vec<ZipEntry>, PlatformError> {
    let eocd_off = find_eocd(bytes)?;
    let entry_count = usize::from(le_u16(bytes, eocd_off + 10)?);
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(invalid_input("ZIP entry count exceeds cap"));
    }
    let cd_size = usize::try_from(le_u32(bytes, eocd_off + 12)?)
        .map_err(|_| invalid_input("ZIP CD size overflow"))?;
    let cd_off = usize::try_from(le_u32(bytes, eocd_off + 16)?)
        .map_err(|_| invalid_input("ZIP CD offset overflow"))?;
    if cd_off.saturating_add(cd_size) > eocd_off {
        return Err(invalid_input("ZIP central directory out of bounds"));
    }

    let mut entries = Vec::with_capacity(entry_count);
    let mut seen_names = HashSet::with_capacity(entry_count);
    let mut total_uncompressed = 0usize;
    let mut cursor = cd_off;

    for _ in 0..entry_count {
        let (maybe_entry, next_cursor, uncomp_size) =
            read_single_zip_entry(bytes, cursor, cd_off, cd_size, &mut seen_names)?;
        cursor = next_cursor;
        total_uncompressed = total_uncompressed
            .checked_add(uncomp_size)
            .filter(|&t| t <= MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES)
            .ok_or_else(|| invalid_input("ZIP total uncompressed size exceeds cap"))?;
        if let Some(entry) = maybe_entry {
            entries.push(entry);
        }
    }

    Ok(entries)
}

fn read_single_zip_entry(
    bytes: &[u8],
    cursor: usize,
    cd_off: usize,
    cd_size: usize,
    seen_names: &mut HashSet<String>,
) -> Result<(Option<ZipEntry>, usize, usize), PlatformError> {
    if cursor + 46 > cd_off + cd_size || le_u32(bytes, cursor)? != ZIP_CDH_SIG {
        return Err(invalid_input("invalid ZIP central directory entry"));
    }
    let version_made_by = le_u16(bytes, cursor + 4)?;
    let flags = le_u16(bytes, cursor + 8)?;
    if (flags & 0x0001) != 0 {
        return Err(invalid_input("encrypted ZIP entries are unsupported"));
    }
    let method = le_u16(bytes, cursor + 10)?;
    let expected_crc = le_u32(bytes, cursor + 16)?;
    let comp_size = usize::try_from(le_u32(bytes, cursor + 20)?)
        .map_err(|_| invalid_input("ZIP compressed size overflow"))?;
    let uncomp_size = usize::try_from(le_u32(bytes, cursor + 24)?)
        .map_err(|_| invalid_input("ZIP uncompressed size overflow"))?;
    let name_len = usize::from(le_u16(bytes, cursor + 28)?);
    let extra_len = usize::from(le_u16(bytes, cursor + 30)?);
    let comment_len = usize::from(le_u16(bytes, cursor + 32)?);
    let ext_attr = le_u32(bytes, cursor + 38)?;
    let lfh_off = usize::try_from(le_u32(bytes, cursor + 42)?)
        .map_err(|_| invalid_input("ZIP local header offset overflow"))?;

    let name_end = cursor + 46 + name_len;
    let next_cursor = name_end + extra_len + comment_len;
    if next_cursor > cd_off + cd_size {
        return Err(invalid_input("truncated ZIP central directory record"));
    }
    let name = std::str::from_utf8(&bytes[cursor + 46..name_end])
        .map_err(|_| invalid_input("non-UTF8 ZIP entry name"))?
        .to_string();

    validate_zip_entry_path(&name)?;
    if !seen_names.insert(name.clone()) {
        return Err(invalid_input(format!("duplicate ZIP entry {name:?}")));
    }

    let unix_mode = ext_attr >> 16;
    if ((version_made_by >> 8) == 3 || unix_mode != 0) && (unix_mode & 0o170_000) == 0o120_000 {
        return Err(invalid_input(format!(
            "ZIP symlink entry rejected: {name:?}"
        )));
    }
    if uncomp_size > MAX_ZIP_ENTRY_BYTES || comp_size > MAX_ZIP_ENTRY_BYTES {
        return Err(invalid_input("ZIP entry exceeds size cap"));
    }

    let data = read_zip_entry_payload(bytes, lfh_off, cd_off, method, comp_size, uncomp_size)?;
    if crc32(&data) != expected_crc {
        return Err(invalid_input(format!(
            "CRC-32 mismatch on ZIP entry {name:?}"
        )));
    }
    if name.ends_with('/') {
        return Ok((None, next_cursor, uncomp_size));
    }
    let entry = ZipEntry {
        name,
        data,
        unix_mode: if unix_mode == 0 { 0o100_644 } else { unix_mode },
        compress: method == ZIP_METHOD_DEFLATE,
    };
    Ok((Some(entry), next_cursor, uncomp_size))
}

fn read_zip_entry_payload(
    bytes: &[u8],
    lfh_off: usize,
    cd_off: usize,
    method: u16,
    comp_size: usize,
    uncomp_size: usize,
) -> Result<Vec<u8>, PlatformError> {
    if lfh_off + 30 > cd_off || le_u32(bytes, lfh_off)? != ZIP_LFH_SIG {
        return Err(invalid_input("invalid ZIP local file header"));
    }
    let lfh_name_len = usize::from(le_u16(bytes, lfh_off + 26)?);
    let lfh_extra_len = usize::from(le_u16(bytes, lfh_off + 28)?);
    let data_start = lfh_off + 30 + lfh_name_len + lfh_extra_len;
    let data_end = data_start
        .checked_add(comp_size)
        .filter(|&end| end <= cd_off)
        .ok_or_else(|| invalid_input("ZIP entry payload out of bounds"))?;
    let compressed = &bytes[data_start..data_end];

    match method {
        ZIP_METHOD_STORED => {
            if comp_size != uncomp_size {
                return Err(invalid_input("STORED ZIP entry size mismatch"));
            }
            Ok(compressed.to_vec())
        }
        ZIP_METHOD_DEFLATE => {
            let mut reader = DeflateDecoder::new(compressed).take((uncomp_size as u64) + 1);
            let mut plain_bytes = Vec::with_capacity(uncomp_size.min(1024 * 1024));
            reader.read_to_end(&mut plain_bytes)?;
            if plain_bytes.len() != uncomp_size {
                return Err(invalid_input("DEFLATE ZIP entry size mismatch"));
            }
            Ok(plain_bytes)
        }
        other => Err(invalid_input(format!(
            "unsupported ZIP compression method {other}"
        ))),
    }
}

struct ZipCdRecord<'a> {
    lfh_offset: u32,
    method: u16,
    crc: u32,
    comp_len: u32,
    uncomp_len: u32,
    name_b: &'a [u8],
    name_len: u16,
    unix_mode: u32,
}

/// Write a bounded `.ipa` ZIP archive (`STORED` + `DEFLATE` via `flate2`), rejecting unsafe paths or symlinks.
pub fn write_zip_archive(entries: &[ZipEntry]) -> Result<Vec<u8>, PlatformError> {
    if entries.len() > MAX_ZIP_ENTRIES {
        return Err(invalid_input("ZIP entry count exceeds cap"));
    }
    let mut seen = HashSet::with_capacity(entries.len());
    let mut total_uncompressed = 0usize;
    let mut out = Vec::new();
    let mut cd_records = Vec::with_capacity(entries.len());

    for entry in entries {
        total_uncompressed = write_zip_entry(
            entry,
            &mut seen,
            total_uncompressed,
            &mut out,
            &mut cd_records,
        )?;
    }

    let cd_offset = u32::try_from(out.len())
        .map_err(|_| invalid_input("ZIP central directory offset exceeds 4 GiB"))?;
    for rec in cd_records {
        write_zip_cd_record(&mut out, &rec);
    }
    let cd_size = u32::try_from(out.len())
        .map_err(|_| invalid_input("ZIP archive size overflow"))?
        .saturating_sub(cd_offset);
    let count_u16 =
        u16::try_from(entries.len()).map_err(|_| invalid_input("ZIP entry count exceeds u16"))?;

    out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count_u16.to_le_bytes());
    out.extend_from_slice(&count_u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

fn write_zip_entry<'a>(
    entry: &'a ZipEntry,
    seen: &mut HashSet<&'a str>,
    total_uncompressed: usize,
    out: &mut Vec<u8>,
    cd_records: &mut Vec<ZipCdRecord<'a>>,
) -> Result<usize, PlatformError> {
    validate_zip_entry_path(&entry.name)?;
    if entry.name.ends_with('/') {
        return Err(invalid_input("ZipEntry name must represent a file"));
    }
    if !seen.insert(entry.name.as_str()) {
        return Err(invalid_input(format!(
            "duplicate ZIP entry {:?}",
            entry.name
        )));
    }
    if (entry.unix_mode & 0o170_000) == 0o120_000 {
        return Err(invalid_input("cannot write ZIP symlink entry"));
    }
    if entry.data.len() > MAX_ZIP_ENTRY_BYTES {
        return Err(invalid_input("ZIP entry exceeds size cap"));
    }
    let new_total = total_uncompressed
        .checked_add(entry.data.len())
        .filter(|&t| t <= MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES)
        .ok_or_else(|| invalid_input("ZIP archive exceeds total uncompressed cap"))?;

    let crc = crc32(&entry.data);
    let (method, payload) = if entry.compress && !entry.data.is_empty() {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&entry.data)?;
        let deflated = enc.finish()?;
        if deflated.len() < entry.data.len() {
            (ZIP_METHOD_DEFLATE, deflated)
        } else {
            (ZIP_METHOD_STORED, entry.data.clone())
        }
    } else {
        (ZIP_METHOD_STORED, entry.data.clone())
    };

    let lfh_offset = u32::try_from(out.len())
        .map_err(|_| invalid_input("ZIP archive exceeds 4 GiB offset limit"))?;
    let name_b = entry.name.as_bytes();
    let name_len =
        u16::try_from(name_b.len()).map_err(|_| invalid_input("ZIP entry name too long"))?;
    let comp_len = u32::try_from(payload.len())
        .map_err(|_| invalid_input("ZIP compressed payload overflow"))?;
    let uncomp_len = u32::try_from(entry.data.len())
        .map_err(|_| invalid_input("ZIP uncompressed payload overflow"))?;

    out.extend_from_slice(&ZIP_LFH_SIG.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0x0800u16.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_b);
    out.extend_from_slice(&payload);

    cd_records.push(ZipCdRecord {
        lfh_offset,
        method,
        crc,
        comp_len,
        uncomp_len,
        name_b,
        name_len,
        unix_mode: entry.unix_mode,
    });
    Ok(new_total)
}

fn write_zip_cd_record(out: &mut Vec<u8>, rec: &ZipCdRecord<'_>) {
    out.extend_from_slice(&ZIP_CDH_SIG.to_le_bytes());
    out.extend_from_slice(&0x031Eu16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0x0800u16.to_le_bytes());
    out.extend_from_slice(&rec.method.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&rec.crc.to_le_bytes());
    out.extend_from_slice(&rec.comp_len.to_le_bytes());
    out.extend_from_slice(&rec.uncomp_len.to_le_bytes());
    out.extend_from_slice(&rec.name_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(rec.unix_mode << 16).to_le_bytes());
    out.extend_from_slice(&rec.lfh_offset.to_le_bytes());
    out.extend_from_slice(rec.name_b);
}

// ============================================================================
// XML Plist helper (Info.plist & _CodeSignature/CodeResources)
// ============================================================================

fn escape_xml(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

fn unescape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';') {
            match &after[1..semi] {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => out.push_str(&after[..=semi]),
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = &rest[amp + 1..];
        }
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlistNode {
    Dict(Vec<(String, PlistNode)>),
    Array(Vec<PlistNode>),
    Str(String),
    Int(String),
    Bool(bool),
    DataBase64(String),
}

impl PlistNode {
    fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Dict(pairs) => pairs.iter().find_map(|(k, v)| (k == key).then_some(v)),
            _ => None,
        }
    }

    fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Self::Str(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    fn set_str(&mut self, key: &str, val: &str) {
        if let Self::Dict(pairs) = self {
            for (k, v) in pairs.iter_mut() {
                if k == key {
                    *v = Self::Str(val.to_string());
                    return;
                }
            }
            pairs.push((key.to_string(), Self::Str(val.to_string())));
        }
    }

    fn to_xml_bytes(&self) -> Vec<u8> {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n",
        );
        self.write_xml(&mut out, 0);
        out.push_str("</plist>\n");
        out.into_bytes()
    }

    fn write_xml(&self, out: &mut String, indent: usize) {
        let pad = "  ".repeat(indent);
        match self {
            Self::Dict(pairs) => {
                let _ = writeln!(out, "{pad}<dict>");
                for (k, v) in pairs {
                    out.push_str(&"  ".repeat(indent + 1));
                    out.push_str("<key>");
                    escape_xml(out, k);
                    out.push_str("</key>\n");
                    v.write_xml(out, indent + 1);
                }
                let _ = writeln!(out, "{pad}</dict>");
            }
            Self::Array(items) => {
                let _ = writeln!(out, "{pad}<array>");
                for item in items {
                    item.write_xml(out, indent + 1);
                }
                let _ = writeln!(out, "{pad}</array>");
            }
            Self::Str(s) => {
                out.push_str(&pad);
                out.push_str("<string>");
                escape_xml(out, s);
                out.push_str("</string>\n");
            }
            Self::Int(n) => {
                let _ = writeln!(out, "{pad}<integer>{n}</integer>");
            }
            Self::Bool(b) => {
                let _ = writeln!(out, "{pad}{}", if *b { "<true/>" } else { "<false/>" });
            }
            Self::DataBase64(b64) => {
                let _ = writeln!(out, "{pad}<data>{b64}</data>");
            }
        }
    }

    fn parse_xml(bytes: &[u8]) -> Result<Self, PlatformError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| invalid_input("non-UTF8 XML plist (binary plist unsupported)"))?;
        let start = text
            .find("<plist")
            .and_then(|idx| text[idx..].find('>').map(|end| idx + end + 1))
            .unwrap_or(0);
        let mut parser = PlistXmlParser {
            src: text,
            pos: start,
        };
        parser.parse_node()
    }
}

struct PlistXmlParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> PlistXmlParser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws(&mut self) {
        loop {
            let trimmed = self.rest().trim_start().len();
            self.pos = self.src.len() - trimmed;
            if self.rest().starts_with("<!--")
                && let Some(end) = self.rest().find("-->")
            {
                self.pos += end + 3;
                continue;
            }
            break;
        }
    }

    fn read_open_tag(&mut self) -> Result<&'a str, PlatformError> {
        self.skip_ws();
        let rest = self.rest();
        if !rest.starts_with('<') {
            return Err(invalid_input("expected XML tag in plist"));
        }
        let close = rest
            .find('>')
            .ok_or_else(|| invalid_input("unterminated XML tag in plist"))?;
        let inner = rest[1..close].trim();
        self.pos += close + 1;
        Ok(inner)
    }

    fn read_until_close(&mut self, close_tag: &str) -> Result<String, PlatformError> {
        let end = self
            .rest()
            .find(close_tag)
            .ok_or_else(|| invalid_input(format!("missing {close_tag} in plist")))?;
        let raw = &self.rest()[..end];
        self.pos += end + close_tag.len();
        Ok(unescape_xml(raw))
    }

    fn parse_node(&mut self) -> Result<PlistNode, PlatformError> {
        self.parse_node_with_depth(0)
    }

    fn parse_node_with_depth(&mut self, depth: usize) -> Result<PlistNode, PlatformError> {
        const MAX_PLIST_NESTING_DEPTH: usize = 64;
        if depth > MAX_PLIST_NESTING_DEPTH {
            return Err(invalid_input("XML plist exceeds maximum nesting depth"));
        }
        let tag = self.read_open_tag()?;
        match tag {
            "dict" => {
                let mut pairs = Vec::new();
                loop {
                    self.skip_ws();
                    if self.rest().starts_with("</dict>") {
                        self.pos += "</dict>".len();
                        break;
                    }
                    let ktag = self.read_open_tag()?;
                    if ktag != "key" {
                        return Err(invalid_input("expected <key> in plist <dict>"));
                    }
                    let key = self.read_until_close("</key>")?;
                    let val = self.parse_node_with_depth(depth + 1)?;
                    pairs.push((key, val));
                }
                Ok(PlistNode::Dict(pairs))
            }
            "dict/" => Ok(PlistNode::Dict(Vec::new())),
            "array" => {
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.rest().starts_with("</array>") {
                        self.pos += "</array>".len();
                        break;
                    }
                    items.push(self.parse_node_with_depth(depth + 1)?);
                }
                Ok(PlistNode::Array(items))
            }
            "array/" => Ok(PlistNode::Array(Vec::new())),
            "string" => Ok(PlistNode::Str(self.read_until_close("</string>")?)),
            "string/" => Ok(PlistNode::Str(String::new())),
            "integer" => Ok(PlistNode::Int(
                self.read_until_close("</integer>")?.trim().to_string(),
            )),
            "true/" | "true /" => Ok(PlistNode::Bool(true)),
            "false/" | "false /" => Ok(PlistNode::Bool(false)),
            "data" => {
                let b64: String = self
                    .read_until_close("</data>")?
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                Ok(PlistNode::DataBase64(b64))
            }
            other => Err(invalid_input(format!(
                "unsupported plist element <{other}>"
            ))),
        }
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(char::from(TABLE[usize::from(b0 >> 2)]));
        out.push(char::from(
            TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                TABLE[usize::from(((b1 & 0x0F) << 2) | (b2 >> 6))],
            ));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[usize::from(b2 & 0x3F)]));
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Result<Vec<u8>, PlatformError> {
    let clean: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err(invalid_input("invalid base64 length"));
    }
    let bytes = clean.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (idx, &b) in chunk.iter().enumerate() {
            vals[idx] = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' if idx >= 2 => {
                    pad += 1;
                    0
                }
                _ => return Err(invalid_input("invalid base64 byte")),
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

// ============================================================================
// Minimal Mach-O 64-bit builder + LC_CODE_SIGNATURE + DER/CMS Ed25519 signing
// ============================================================================

/// Build a valid minimal 64-bit ARM64 `Mach-O` executable (`__PAGEZERO`, `__TEXT`, `__LINKEDIT`)
/// with header space reserved for `LC_CODE_SIGNATURE`.
#[must_use]
pub fn build_minimal_macho64(machine_code: &[u8]) -> Vec<u8> {
    // 32 (header) + 72 (__PAGEZERO) + 152 (__TEXT + __text) + 72 (__LINKEDIT) = 328 bytes;
    // __TEXT starts at file offset 0 with __text section at offset 4096.
    const TEXT_FILE_START: usize = 4096;
    let code_padded_len = machine_code.len().max(16).div_ceil(16) * 16;
    let linkedit_off = TEXT_FILE_START + code_padded_len;
    let sizeofcmds: u32 = 72 + 152 + 72;

    let mut out = vec![0u8; linkedit_off];
    // mach_header_64
    out[0..4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
    out[4..8].copy_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
    out[8..12].copy_from_slice(&CPU_SUBTYPE_ARM64_ALL.to_le_bytes());
    out[12..16].copy_from_slice(&MH_EXECUTE.to_le_bytes());
    out[16..20].copy_from_slice(&3u32.to_le_bytes()); // ncmds
    out[20..24].copy_from_slice(&sizeofcmds.to_le_bytes());
    out[24..28].copy_from_slice(&0x0020_0085u32.to_le_bytes());

    let mut pos = 32usize;
    // LC_SEGMENT_64 __PAGEZERO
    write_segment_cmd64(
        &mut out[pos..pos + 72],
        "__PAGEZERO",
        0,
        0x0001_0000_0000,
        0,
        0,
        0,
        0,
        0,
    );
    pos += 72;

    // LC_SEGMENT_64 __TEXT + section_64 __text
    let text_vmsize = u64::try_from(linkedit_off.div_ceil(4096) * 4096).unwrap_or(4096);
    let text_filesize = u64::try_from(linkedit_off).unwrap_or(4096);
    write_segment_cmd64(
        &mut out[pos..pos + 72],
        "__TEXT",
        0x0001_0000_0000,
        text_vmsize,
        0,
        text_filesize,
        5,
        5,
        1,
    );
    out[pos + 4..pos + 8].copy_from_slice(&152u32.to_le_bytes());
    pos += 72;
    // section_64 (80 bytes)
    out[pos..pos + 6].copy_from_slice(b"__text");
    out[pos + 16..pos + 22].copy_from_slice(b"__TEXT");
    let text_addr = 0x0001_0000_0000u64 + (TEXT_FILE_START as u64);
    out[pos + 32..pos + 40].copy_from_slice(&text_addr.to_le_bytes());
    out[pos + 40..pos + 48].copy_from_slice(&(machine_code.len() as u64).to_le_bytes());
    out[pos + 48..pos + 52]
        .copy_from_slice(&u32::try_from(TEXT_FILE_START).unwrap_or(0).to_le_bytes());
    out[pos + 52..pos + 56].copy_from_slice(&4u32.to_le_bytes()); // align 2^4
    out[pos + 64..pos + 68].copy_from_slice(&0x8000_0400u32.to_le_bytes());
    pos += 80;

    // LC_SEGMENT_64 __LINKEDIT
    write_segment_cmd64(
        &mut out[pos..pos + 72],
        "__LINKEDIT",
        0x0001_0000_0000 + text_vmsize,
        4096,
        text_filesize,
        0,
        1,
        1,
        0,
    );

    out[TEXT_FILE_START..TEXT_FILE_START + machine_code.len()].copy_from_slice(machine_code);
    out
}

#[allow(clippy::too_many_arguments)]
fn write_segment_cmd64(
    dst: &mut [u8],
    segname: &str,
    vmaddr: u64,
    vmsize: u64,
    fileoff: u64,
    filesize: u64,
    maxprot: u32,
    initprot: u32,
    nsects: u32,
) {
    dst.fill(0);
    dst[0..4].copy_from_slice(&LC_SEGMENT_64.to_le_bytes());
    dst[4..8].copy_from_slice(&72u32.to_le_bytes());
    let name_b = segname.as_bytes();
    let copy_len = name_b.len().min(16);
    dst[8..8 + copy_len].copy_from_slice(&name_b[..copy_len]);
    dst[24..32].copy_from_slice(&vmaddr.to_le_bytes());
    dst[32..40].copy_from_slice(&vmsize.to_le_bytes());
    dst[40..48].copy_from_slice(&fileoff.to_le_bytes());
    dst[48..56].copy_from_slice(&filesize.to_le_bytes());
    dst[56..60].copy_from_slice(&maxprot.to_le_bytes());
    dst[60..64].copy_from_slice(&initprot.to_le_bytes());
    dst[64..68].copy_from_slice(&nsects.to_le_bytes());
}

struct MachoLayout {
    ncmds: u32,
    sizeofcmds: u32,
    linkedit_cmd_off: usize,
    linkedit_fileoff: u64,
    code_sig_cmd_off: Option<usize>,
    existing_sig_off: Option<u32>,
    existing_sig_size: Option<u32>,
    earliest_section_off: usize,
}

fn inspect_macho64(bytes: &[u8]) -> Result<MachoLayout, PlatformError> {
    if bytes.len() < 32 {
        return Err(invalid_input("Mach-O binary shorter than 32-byte header"));
    }
    if le_u32(bytes, 0)? != MH_MAGIC_64 {
        return Err(invalid_input(
            "unsupported Mach-O magic (expected 64-bit LE MH_MAGIC_64)",
        ));
    }
    let ncmds = le_u32(bytes, 16)?;
    let sizeofcmds = le_u32(bytes, 20)?;
    let cmds_end = 32usize.saturating_add(usize::try_from(sizeofcmds).unwrap_or(usize::MAX));
    if cmds_end > bytes.len() {
        return Err(invalid_input("Mach-O load commands exceed file size"));
    }

    let mut pos = 32usize;
    let mut linkedit_cmd_off = None;
    let mut linkedit_fileoff = 0u64;
    let mut code_sig_cmd_off = None;
    let mut existing_sig_off = None;
    let mut existing_sig_size = None;
    let mut earliest_section_off = bytes.len();

    for _ in 0..ncmds {
        if pos + 8 > cmds_end {
            return Err(invalid_input("truncated Mach-O load command"));
        }
        let cmd = le_u32(bytes, pos)?;
        let cmdsize = usize::try_from(le_u32(bytes, pos + 4)?)
            .map_err(|_| invalid_input("Mach-O cmdsize overflow"))?;
        if cmdsize < 8 || pos + cmdsize > cmds_end {
            return Err(invalid_input("invalid Mach-O load command size"));
        }
        if cmd == LC_SEGMENT_64 && cmdsize >= 72 {
            let segname = &bytes[pos + 8..pos + 24];
            let fileoff =
                u64::from_le_bytes(bytes[pos + 40..pos + 48].try_into().unwrap_or([0; 8]));
            let nsects = usize::try_from(le_u32(bytes, pos + 64)?).unwrap_or(0);
            if segname.starts_with(b"__LINKEDIT\0") {
                linkedit_cmd_off = Some(pos);
                linkedit_fileoff = fileoff;
            }
            for s in 0..nsects {
                let sect_off = pos + 72 + s * 80;
                if sect_off + 80 <= pos + cmdsize {
                    let sec_size = u64::from_le_bytes(
                        bytes[sect_off + 40..sect_off + 48]
                            .try_into()
                            .unwrap_or([0; 8]),
                    );
                    let sec_fileoff = usize::try_from(le_u32(bytes, sect_off + 48)?).unwrap_or(0);
                    if sec_size > 0 && sec_fileoff > 0 {
                        earliest_section_off = earliest_section_off.min(sec_fileoff);
                    }
                }
            }
        } else if cmd == LC_CODE_SIGNATURE && cmdsize == 16 {
            code_sig_cmd_off = Some(pos);
            existing_sig_off = Some(le_u32(bytes, pos + 8)?);
            existing_sig_size = Some(le_u32(bytes, pos + 12)?);
        }
        pos += cmdsize;
    }

    let linkedit_cmd_off =
        linkedit_cmd_off.ok_or_else(|| invalid_input("Mach-O missing __LINKEDIT segment"))?;
    Ok(MachoLayout {
        ncmds,
        sizeofcmds,
        linkedit_cmd_off,
        linkedit_fileoff,
        code_sig_cmd_off,
        existing_sig_off,
        existing_sig_size,
        earliest_section_off,
    })
}

// ============================================================================
// DER/CMS SignedData wrapper for Ed25519 CodeSignature BlobWrapper
// ============================================================================

fn der_len_bytes(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![u8::try_from(len).unwrap_or(0)]
    } else if len <= 0xFF {
        vec![0x81, u8::try_from(len).unwrap_or(0)]
    } else if len <= 0xFFFF {
        let b = u16::try_from(len).unwrap_or(0).to_be_bytes();
        vec![0x82, b[0], b[1]]
    } else {
        let b = u32::try_from(len).unwrap_or(0).to_be_bytes();
        vec![0x84, b[0], b[1], b[2], b[3]]
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let lb = der_len_bytes(content.len());
    let mut out = Vec::with_capacity(1 + lb.len() + content.len());
    out.push(tag);
    out.extend_from_slice(&lb);
    out.extend_from_slice(content);
    out
}

fn build_cms_ed25519_signed_data(
    cert_der: &[u8],
    code_directory_sha256: &[u8; 32],
    signature: &[u8; 64],
) -> Vec<u8> {
    // OID 1.2.840.113549.1.7.1 (id-data)
    let oid_data = der_tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01],
    );
    // OID 1.2.840.113549.1.7.2 (id-signedData)
    let oid_signed_data = der_tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02],
    );
    // OID 2.16.840.1.101.3.4.2.1 (id-sha256)
    let oid_sha256 = der_tlv(
        0x06,
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
    );
    // OID 1.3.101.112 (id-Ed25519)
    let oid_ed25519 = der_tlv(0x06, &[0x2B, 0x65, 0x70]);

    let sha256_alg = der_tlv(0x30, &oid_sha256);
    let digest_algs = der_tlv(0x31, &sha256_alg);
    let ed25519_alg = der_tlv(0x30, &oid_ed25519);

    let encap_octet = der_tlv(0x04, code_directory_sha256);
    let encap_explicit = der_tlv(0xA0, &encap_octet);
    let mut encap_seq = oid_data;
    encap_seq.extend_from_slice(&encap_explicit);
    let encap_content_info = der_tlv(0x30, &encap_seq);

    // [0] IMPLICIT CertificateSet (already a SEQUENCE cert_der)
    let certs_choice = der_tlv(0xA0, cert_der);

    // SignerInfo { version: 3, sid: [0] subjectKeyIdentifier(cert_fp), digestAlg, sigAlg, sig }
    let fp = CertFingerprint::from_der(cert_der);
    let sid = der_tlv(0x80, &fp.0[..20]);
    let version_3 = der_tlv(0x02, &[3]);
    let sig_octet = der_tlv(0x04, signature);
    let mut signer_info_inner = version_3;
    signer_info_inner.extend_from_slice(&sid);
    signer_info_inner.extend_from_slice(&sha256_alg);
    signer_info_inner.extend_from_slice(&ed25519_alg);
    signer_info_inner.extend_from_slice(&sig_octet);
    let signer_info = der_tlv(0x30, &signer_info_inner);
    let signer_infos = der_tlv(0x31, &signer_info);

    let version_1 = der_tlv(0x02, &[1]);
    let mut signed_data_inner = version_1;
    signed_data_inner.extend_from_slice(&digest_algs);
    signed_data_inner.extend_from_slice(&encap_content_info);
    signed_data_inner.extend_from_slice(&certs_choice);
    signed_data_inner.extend_from_slice(&signer_infos);
    let signed_data = der_tlv(0x30, &signed_data_inner);

    let content_explicit = der_tlv(0xA0, &signed_data);
    let mut content_info_inner = oid_signed_data;
    content_info_inner.extend_from_slice(&content_explicit);
    der_tlv(0x30, &content_info_inner)
}

fn read_der_tlv(bytes: &[u8], offset: usize) -> Result<(u8, &[u8], usize), PlatformError> {
    if offset >= bytes.len() {
        return Err(invalid_input("truncated DER TLV"));
    }
    let tag = bytes[offset];
    let len_byte = *bytes
        .get(offset + 1)
        .ok_or_else(|| invalid_input("truncated DER length"))?;
    let (len, hdr_len) = if len_byte < 0x80 {
        (usize::from(len_byte), 2usize)
    } else {
        let count = usize::from(len_byte & 0x7F);
        if count == 0 || count > 4 || offset + 2 + count > bytes.len() {
            return Err(invalid_input("invalid DER long length"));
        }
        let mut len = 0usize;
        for &b in &bytes[offset + 2..offset + 2 + count] {
            len = (len << 8) | usize::from(b);
        }
        (len, 2 + count)
    };
    let val_start = offset + hdr_len;
    let val_end = val_start
        .checked_add(len)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| invalid_input("DER value exceeds buffer"))?;
    Ok((tag, &bytes[val_start..val_end], val_end))
}

struct ParsedCmsSignedData {
    cert_der: Vec<u8>,
    embedded_cd_sha256: [u8; 32],
    sig64: [u8; 64],
}

fn parse_cms_ed25519_signed_data(cms_der: &[u8]) -> Result<ParsedCmsSignedData, PlatformError> {
    let (tag, content_info, _) = read_der_tlv(cms_der, 0)?;
    if tag != 0x30 {
        return Err(invalid_input("CMS ContentInfo must be SEQUENCE"));
    }
    let (_, oid, next) = read_der_tlv(content_info, 0)?;
    if oid != [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02] {
        return Err(invalid_input("CMS ContentInfo OID is not SignedData"));
    }
    let (tag_a0, sd_wrap, _) = read_der_tlv(content_info, next)?;
    if tag_a0 != 0xA0 {
        return Err(invalid_input("CMS SignedData missing [0] wrapper"));
    }
    let (_, sd, _) = read_der_tlv(sd_wrap, 0)?;
    let (_, _ver, p1) = read_der_tlv(sd, 0)?;
    let (_, _algs, p2) = read_der_tlv(sd, p1)?;
    let (_, encap, p3) = read_der_tlv(sd, p2)?;
    let (_, _encap_oid, e1) = read_der_tlv(encap, 0)?;
    let (_, encap_a0, _) = read_der_tlv(encap, e1)?;
    let (_, digest_slice, _) = read_der_tlv(encap_a0, 0)?;
    let embedded_digest: [u8; 32] = digest_slice
        .try_into()
        .map_err(|_| invalid_input("CMS encapsulated CodeDirectory SHA-256 length invalid"))?;

    let (cert_tag, cert_set, p4) = read_der_tlv(sd, p3)?;
    if cert_tag != 0xA0 {
        return Err(invalid_input("CMS SignedData missing certificates [0]"));
    }
    let cert_der = cert_set.to_vec();

    let (si_set_tag, si_set, _) = read_der_tlv(sd, p4)?;
    if si_set_tag != 0x31 {
        return Err(invalid_input("CMS missing signerInfos SET"));
    }
    let (_, si, _) = read_der_tlv(si_set, 0)?;
    let (_, _si_ver, s1) = read_der_tlv(si, 0)?;
    let (_, _sid, s2) = read_der_tlv(si, s1)?;
    let (_, _dig_alg, s3) = read_der_tlv(si, s2)?;
    let (_, _sig_alg, s4) = read_der_tlv(si, s3)?;
    let (sig_tag, sig_slice, _) = read_der_tlv(si, s4)?;
    if sig_tag != 0x04 {
        return Err(invalid_input(
            "CMS SignerInfo signature must be OCTET STRING",
        ));
    }
    let sig64: [u8; 64] = sig_slice
        .try_into()
        .map_err(|_| invalid_input("CMS Ed25519 signature must be 64 bytes"))?;

    Ok(ParsedCmsSignedData {
        cert_der,
        embedded_cd_sha256: embedded_digest,
        sig64,
    })
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn build_code_directory_bytes(
    bundle_id: &str,
    code_limit: usize,
    info_plist_hash: &[u8; 32],
    code_resources_hash: &[u8; 32],
    code_hashes: &[[u8; 32]],
) -> Result<Vec<u8>, PlatformError> {
    let header_len = 88usize; // version 0x20400 CodeDirectory header size
    let ident_bytes = bundle_id.as_bytes();
    let ident_offset = header_len;
    let n_special = 3usize;
    let hash_offset = ident_offset + ident_bytes.len() + 1 + n_special * 32;
    let total_len = hash_offset + code_hashes.len() * 32;

    let mut out = vec![0u8; total_len];
    out[0..4].copy_from_slice(&CS_MAGIC_CODEDIRECTORY.to_be_bytes());
    out[4..8].copy_from_slice(
        &u32::try_from(total_len)
            .map_err(|_| invalid_input("CodeDirectory overflow"))?
            .to_be_bytes(),
    );
    out[8..12].copy_from_slice(&0x0002_0400u32.to_be_bytes()); // version
    out[12..16].copy_from_slice(&0u32.to_be_bytes()); // flags
    out[16..20].copy_from_slice(
        &u32::try_from(hash_offset)
            .map_err(|_| invalid_input("hashOffset overflow"))?
            .to_be_bytes(),
    );
    out[20..24].copy_from_slice(
        &u32::try_from(ident_offset)
            .map_err(|_| invalid_input("identOffset overflow"))?
            .to_be_bytes(),
    );
    out[24..28].copy_from_slice(&u32::try_from(n_special).unwrap_or(3).to_be_bytes());
    out[28..32].copy_from_slice(
        &u32::try_from(code_hashes.len())
            .map_err(|_| invalid_input("nCodeSlots overflow"))?
            .to_be_bytes(),
    );
    out[32..36].copy_from_slice(
        &u32::try_from(code_limit)
            .map_err(|_| invalid_input("codeLimit overflow"))?
            .to_be_bytes(),
    );
    out[36] = 32; // hashSize = SHA-256
    out[37] = 2; // hashType = SHA-256
    out[38] = 0; // platform
    out[39] = CODE_PAGE_SHIFT;
    // execSegLimit / codeLimit64 zeroed cleanly for standalone codeLimit <= 4 GiB

    out[ident_offset..ident_offset + ident_bytes.len()].copy_from_slice(ident_bytes);
    out[ident_offset + ident_bytes.len()] = 0;

    // Special slot -3 (CodeResources), -2 (Requirements zero), -1 (Info.plist)
    out[hash_offset - 96..hash_offset - 64].copy_from_slice(code_resources_hash);
    out[hash_offset - 32..hash_offset].copy_from_slice(info_plist_hash);
    for (idx, h) in code_hashes.iter().enumerate() {
        let start = hash_offset + idx * 32;
        out[start..start + 32].copy_from_slice(h);
    }
    Ok(out)
}

fn build_super_blob(code_directory: &[u8], cms_der: &[u8]) -> Result<Vec<u8>, PlatformError> {
    let cd_len = 8 + code_directory.len(); // Wait: CodeDirectory IS the blob itself (already has magic+len!)
    let _ = cd_len;
    let bw_len = 8 + cms_der.len();
    let header_and_index = 12 + 2 * 8; // SuperBlob header (12) + 2 BlobIndex entries (16)
    let cd_off = header_and_index;
    let bw_off = cd_off + code_directory.len();
    let total_len = bw_off + bw_len;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&CS_MAGIC_EMBEDDED_SIGNATURE.to_be_bytes());
    out.extend_from_slice(
        &u32::try_from(total_len)
            .map_err(|_| invalid_input("SuperBlob overflow"))?
            .to_be_bytes(),
    );
    out.extend_from_slice(&2u32.to_be_bytes());

    out.extend_from_slice(&CSSLOT_CODEDIRECTORY.to_be_bytes());
    out.extend_from_slice(
        &u32::try_from(cd_off)
            .map_err(|_| invalid_input("CD offset overflow"))?
            .to_be_bytes(),
    );

    out.extend_from_slice(&CSSLOT_SIGNATURESLOT.to_be_bytes());
    out.extend_from_slice(
        &u32::try_from(bw_off)
            .map_err(|_| invalid_input("BW offset overflow"))?
            .to_be_bytes(),
    );

    out.extend_from_slice(code_directory);
    out.extend_from_slice(&CS_MAGIC_BLOBWRAPPER.to_be_bytes());
    out.extend_from_slice(
        &u32::try_from(bw_len)
            .map_err(|_| invalid_input("BW length overflow"))?
            .to_be_bytes(),
    );
    out.extend_from_slice(cms_der);
    Ok(out)
}

// ============================================================================
// IPA Signer & Verifier
// ============================================================================

/// Inputs required to re-sign a `.ipa` bundle.
pub struct IpaSigningRequest<'a> {
    pub ipa_bytes: &'a [u8],
    pub bundle_id: &'a str,
    pub display_name: &'a str,
    pub mobileprovision: &'a [u8],
    pub identity: &'a DeviceIdentity,
}

impl fmt::Debug for IpaSigningRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpaSigningRequest")
            .field("ipa_bytes_len", &self.ipa_bytes.len())
            .field("bundle_id", &self.bundle_id)
            .field("display_name", &self.display_name)
            .field("mobileprovision_len", &self.mobileprovision.len())
            .field("signer_fp", &self.identity.fingerprint())
            .finish()
    }
}

/// Signed `.ipa` artifact and summary metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIpaOutput {
    pub ipa_bytes: Vec<u8>,
    pub bundle_id: String,
    pub display_name: String,
    pub executable_name: String,
    pub signer_fingerprint: CertFingerprint,
    pub code_directory_sha256: [u8; 32],
    pub resource_count: usize,
}

/// Verified metadata returned by [`verify_ipa_signature`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpaSignatureVerification {
    pub bundle_id: String,
    pub display_name: String,
    pub executable_name: String,
    pub signer_fingerprint: CertFingerprint,
    pub code_directory_sha256: [u8; 32],
    pub verified_resources: usize,
    pub code_pages: usize,
}

fn validate_bundle_id(bundle_id: &str) -> Result<(), PlatformError> {
    let ok = !bundle_id.is_empty()
        && bundle_id.len() <= MAX_NAME_BYTES
        && bundle_id.contains('.')
        && !bundle_id.starts_with('.')
        && !bundle_id.ends_with('.')
        && !bundle_id.contains("..")
        && bundle_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if ok {
        Ok(())
    } else {
        Err(invalid_input(format!(
            "invalid CFBundleIdentifier {bundle_id:?}"
        )))
    }
}

fn validate_display_name(name: &str) -> Result<(), PlatformError> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) {
        Err(invalid_input("invalid CFBundleDisplayName"))
    } else {
        Ok(())
    }
}

fn locate_app_dir(entries: &[ZipEntry]) -> Result<String, PlatformError> {
    let mut app_dirs = HashSet::new();
    for entry in entries {
        if let Some(rest) = entry.name.strip_prefix("Payload/")
            && let Some((app_seg, _)) = rest.split_once('/')
            && Path::new(app_seg)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            && app_seg.len() > 4
        {
            app_dirs.insert(format!("Payload/{app_seg}"));
        }
    }
    if app_dirs.len() != 1 {
        return Err(invalid_input(format!(
            "expected exactly 1 Payload/*.app bundle, found {}",
            app_dirs.len()
        )));
    }
    Ok(app_dirs.into_iter().next().unwrap_or_default())
}

fn build_code_resources_plist(resources: &BTreeMap<String, [u8; 32]>) -> Vec<u8> {
    let mut files2_pairs = Vec::with_capacity(resources.len());
    for (rel_path, digest) in resources {
        let b64 = base64_encode(digest);
        files2_pairs.push((
            rel_path.clone(),
            PlistNode::Dict(vec![("hash2".to_string(), PlistNode::DataBase64(b64))]),
        ));
    }
    let root = PlistNode::Dict(vec![
        ("files2".to_string(), PlistNode::Dict(files2_pairs)),
        (
            "rules2".to_string(),
            PlistNode::Dict(vec![(
                "^.*".to_string(),
                PlistNode::Dict(vec![
                    ("omit".to_string(), PlistNode::Bool(true)),
                    ("weight".to_string(), PlistNode::Int("20".to_string())),
                ]),
            )]),
        ),
    ]);
    root.to_xml_bytes()
}

/// Sign or re-sign a `.ipa` archive with `bundle_id`, `display_name`, `embedded.mobileprovision`,
/// `_CodeSignature/CodeResources` SHA-256 manifest, and `Mach-O` `LC_CODE_SIGNATURE`.
pub fn sign_ipa(req: &IpaSigningRequest<'_>) -> Result<SignedIpaOutput, PlatformError> {
    validate_bundle_id(req.bundle_id)?;
    validate_display_name(req.display_name)?;
    if req.mobileprovision.is_empty() || req.mobileprovision.len() > MAX_MOBILEPROVISION_BYTES {
        return Err(invalid_input("embedded.mobileprovision empty or oversized"));
    }

    let entries = read_zip_archive(req.ipa_bytes)?;
    let app_dir = locate_app_dir(&entries)?;
    let app_prefix = format!("{app_dir}/");
    let info_path = format!("{app_prefix}Info.plist");
    let mobileprov_path = format!("{app_prefix}embedded.mobileprovision");
    let code_res_path = format!("{app_prefix}_CodeSignature/CodeResources");

    let mut map: BTreeMap<String, ZipEntry> = BTreeMap::new();
    for entry in entries {
        if entry
            .name
            .starts_with(&format!("{app_prefix}_CodeSignature/"))
            || entry.name == mobileprov_path
        {
            continue;
        }
        map.insert(entry.name.clone(), entry);
    }

    let info_entry = map
        .get(&info_path)
        .ok_or_else(|| invalid_input("IPA missing Payload/*.app/Info.plist"))?;
    let mut info_plist = PlistNode::parse_xml(&info_entry.data)?;
    info_plist.set_str("CFBundleIdentifier", req.bundle_id);
    info_plist.set_str("CFBundleDisplayName", req.display_name);
    let exe_name = info_plist.get_str("CFBundleExecutable").map_or_else(
        || {
            app_dir
                .strip_prefix("Payload/")
                .unwrap_or("App")
                .strip_suffix(".app")
                .unwrap_or("App")
                .to_string()
        },
        str::to_string,
    );
    if exe_name.is_empty() || exe_name.contains(['/', '\\', '\0', '.']) {
        return Err(invalid_input("invalid CFBundleExecutable"));
    }

    let updated_info_bytes = info_plist.to_xml_bytes();
    map.insert(
        info_path.clone(),
        ZipEntry {
            name: info_path,
            data: updated_info_bytes.clone(),
            unix_mode: 0o100_644,
            compress: true,
        },
    );
    map.insert(
        mobileprov_path,
        ZipEntry {
            name: format!("{app_prefix}embedded.mobileprovision"),
            data: req.mobileprovision.to_vec(),
            unix_mode: 0o100_644,
            compress: true,
        },
    );

    let exe_path = format!("{app_prefix}{exe_name}");
    let mut exe_entry = map
        .remove(&exe_path)
        .ok_or_else(|| invalid_input(format!("IPA missing Mach-O executable {exe_path:?}")))?;

    // Compute SHA-256 resource hashes for every file under Payload/*.app/ except main executable
    let mut resource_hashes = BTreeMap::new();
    for (name, entry) in &map {
        if let Some(rel) = name.strip_prefix(&app_prefix) {
            resource_hashes.insert(rel.to_string(), sha256_bytes(&entry.data));
        }
    }
    let resource_count = resource_hashes.len();
    let code_resources_bytes = build_code_resources_plist(&resource_hashes);
    map.insert(
        code_res_path.clone(),
        ZipEntry {
            name: code_res_path,
            data: code_resources_bytes.clone(),
            unix_mode: 0o100_644,
            compress: true,
        },
    );

    let info_hash = sha256_bytes(&updated_info_bytes);
    let code_res_hash = sha256_bytes(&code_resources_bytes);

    let signed_macho = sign_macho64(
        &exe_entry.data,
        req.bundle_id,
        &info_hash,
        &code_res_hash,
        req.identity,
    )?;
    exe_entry.data = signed_macho.0;
    exe_entry.unix_mode = 0o100_755;
    map.insert(exe_path, exe_entry);

    let final_entries: Vec<ZipEntry> = map.into_values().collect();
    let signed_ipa = write_zip_archive(&final_entries)?;
    Ok(SignedIpaOutput {
        ipa_bytes: signed_ipa,
        bundle_id: req.bundle_id.to_string(),
        display_name: req.display_name.to_string(),
        executable_name: exe_name,
        signer_fingerprint: req.identity.fingerprint(),
        code_directory_sha256: signed_macho.1,
        resource_count,
    })
}

fn sign_macho64(
    orig_bytes: &[u8],
    bundle_id: &str,
    info_hash: &[u8; 32],
    code_res_hash: &[u8; 32],
    identity: &DeviceIdentity,
) -> Result<(Vec<u8>, [u8; 32]), PlatformError> {
    let layout = inspect_macho64(orig_bytes)?;
    let pre_sig_end = match (layout.existing_sig_off, layout.existing_sig_size) {
        (Some(off), Some(sz))
            if usize::try_from(off).unwrap_or(0) + usize::try_from(sz).unwrap_or(0)
                == orig_bytes.len() =>
        {
            usize::try_from(off).unwrap_or(orig_bytes.len())
        }
        _ => orig_bytes.len(),
    };
    let code_limit = pre_sig_end.div_ceil(16) * 16;
    let mut macho = orig_bytes[..pre_sig_end].to_vec();
    macho.resize(code_limit, 0);

    let n_pages = code_limit.div_ceil(CODE_PAGE_SIZE);
    let dummy_hashes = vec![[0u8; 32]; n_pages];
    let dummy_cd = build_code_directory_bytes(
        bundle_id,
        code_limit,
        info_hash,
        code_res_hash,
        &dummy_hashes,
    )?;
    let dummy_cms = build_cms_ed25519_signed_data(identity.cert_der(), &[0u8; 32], &[0u8; 64]);
    let dummy_super = build_super_blob(&dummy_cd, &dummy_cms)?;
    let sig_blob_len = dummy_super.len();

    let sig_cmd_off = if let Some(off) = layout.code_sig_cmd_off {
        off
    } else {
        let new_cmd_off = 32usize + usize::try_from(layout.sizeofcmds).unwrap_or(0);
        if new_cmd_off + 16 > layout.earliest_section_off {
            return Err(invalid_input(
                "insufficient Mach-O header padding to inject LC_CODE_SIGNATURE",
            ));
        }
        macho[16..20].copy_from_slice(&(layout.ncmds + 1).to_le_bytes());
        macho[20..24].copy_from_slice(&(layout.sizeofcmds + 16).to_le_bytes());
        new_cmd_off
    };

    macho[sig_cmd_off..sig_cmd_off + 4].copy_from_slice(&LC_CODE_SIGNATURE.to_le_bytes());
    macho[sig_cmd_off + 4..sig_cmd_off + 8].copy_from_slice(&16u32.to_le_bytes());
    macho[sig_cmd_off + 8..sig_cmd_off + 12].copy_from_slice(
        &u32::try_from(code_limit)
            .map_err(|_| invalid_input("Mach-O codeLimit overflow"))?
            .to_le_bytes(),
    );
    macho[sig_cmd_off + 12..sig_cmd_off + 16].copy_from_slice(
        &u32::try_from(sig_blob_len)
            .map_err(|_| invalid_input("Mach-O datasize overflow"))?
            .to_le_bytes(),
    );

    let new_linkedit_filesize = u64::try_from(code_limit + sig_blob_len)
        .map_err(|_| invalid_input("Mach-O size overflow"))?
        .saturating_sub(layout.linkedit_fileoff);
    let new_linkedit_vmsize = new_linkedit_filesize.div_ceil(4096) * 4096;
    macho[layout.linkedit_cmd_off + 32..layout.linkedit_cmd_off + 40]
        .copy_from_slice(&new_linkedit_vmsize.to_le_bytes());
    macho[layout.linkedit_cmd_off + 48..layout.linkedit_cmd_off + 56]
        .copy_from_slice(&new_linkedit_filesize.to_le_bytes());

    let code_hashes: Vec<[u8; 32]> = (0..n_pages)
        .map(|i| {
            let start = i * CODE_PAGE_SIZE;
            let end = ((i + 1) * CODE_PAGE_SIZE).min(code_limit);
            sha256_bytes(&macho[start..end])
        })
        .collect();
    let code_directory = build_code_directory_bytes(
        bundle_id,
        code_limit,
        info_hash,
        code_res_hash,
        &code_hashes,
    )?;
    let cd_sha256 = sha256_bytes(&code_directory);
    let sig64 = identity.sign_message(&code_directory)?;
    let cms_der = build_cms_ed25519_signed_data(identity.cert_der(), &cd_sha256, &sig64);
    let super_blob = build_super_blob(&code_directory, &cms_der)?;
    if super_blob.len() != sig_blob_len {
        return Err(invalid_input("CodeSignature SuperBlob length mismatch"));
    }
    macho.extend_from_slice(&super_blob);
    Ok((macho, cd_sha256))
}

fn be_u32(b: &[u8], off: usize) -> Result<u32, PlatformError> {
    b.get(off..off + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or_else(|| invalid_input("truncated CodeSignature big-endian u32"))
}

/// Verify `.ipa` ZIP integrity, `_CodeSignature/CodeResources` SHA-256 hashes, `Mach-O`
/// `LC_CODE_SIGNATURE` `CodeDirectory` page + special-slot hashes, and `DER/CMS` `Ed25519` signature.
pub fn verify_ipa_signature(
    ipa_bytes: &[u8],
    expected_signer_fp: Option<CertFingerprint>,
) -> Result<IpaSignatureVerification, PlatformError> {
    let entries = read_zip_archive(ipa_bytes)?;
    let app_dir = locate_app_dir(&entries)?;
    let app_prefix = format!("{app_dir}/");
    let map: BTreeMap<String, Vec<u8>> = entries.into_iter().map(|e| (e.name, e.data)).collect();

    let info_bytes = map
        .get(&format!("{app_prefix}Info.plist"))
        .ok_or_else(|| invalid_input("IPA missing Info.plist"))?;
    let info_plist = PlistNode::parse_xml(info_bytes)?;
    let bundle_id = info_plist
        .get_str("CFBundleIdentifier")
        .ok_or_else(|| invalid_input("Info.plist missing CFBundleIdentifier"))?
        .to_string();
    let display_name = info_plist
        .get_str("CFBundleDisplayName")
        .unwrap_or(&bundle_id)
        .to_string();
    let exe_name = info_plist
        .get_str("CFBundleExecutable")
        .ok_or_else(|| invalid_input("Info.plist missing CFBundleExecutable"))?
        .to_string();
    let exe_path = format!("{app_prefix}{exe_name}");

    let code_res_path = format!("{app_prefix}_CodeSignature/CodeResources");
    let code_res_bytes = map
        .get(&code_res_path)
        .ok_or_else(|| invalid_input("IPA missing _CodeSignature/CodeResources"))?;
    let verified_resources =
        verify_code_resources(&map, &app_prefix, &exe_path, &code_res_path, code_res_bytes)?;

    let macho = map
        .get(&exe_path)
        .ok_or_else(|| invalid_input("IPA missing main Mach-O executable"))?;
    let (signer_fp, code_directory_sha256, code_pages) = verify_macho_code_signature(
        macho,
        &bundle_id,
        info_bytes,
        code_res_bytes,
        expected_signer_fp,
    )?;

    Ok(IpaSignatureVerification {
        bundle_id,
        display_name,
        executable_name: exe_name,
        signer_fingerprint: signer_fp,
        code_directory_sha256,
        verified_resources,
        code_pages,
    })
}

fn verify_code_resources(
    map: &BTreeMap<String, Vec<u8>>,
    app_prefix: &str,
    exe_path: &str,
    code_res_path: &str,
    code_res_bytes: &[u8],
) -> Result<usize, PlatformError> {
    let code_res_plist = PlistNode::parse_xml(code_res_bytes)?;
    let Some(PlistNode::Dict(files2)) = code_res_plist.get("files2") else {
        return Err(invalid_input("CodeResources missing files2 dictionary"));
    };

    let mut expected_res = BTreeMap::new();
    for (rel, node) in files2 {
        let Some(PlistNode::DataBase64(b64)) = node.get("hash2") else {
            return Err(invalid_input(format!(
                "CodeResources missing hash2 for {rel}"
            )));
        };
        let decoded = base64_decode(b64)?;
        let digest: [u8; 32] = decoded
            .try_into()
            .map_err(|_| invalid_input("CodeResources hash2 must be 32 bytes"))?;
        expected_res.insert(rel.clone(), digest);
    }

    let mut actual_resource_count = 0usize;
    for (name, data) in map {
        if let Some(rel) = name.strip_prefix(app_prefix) {
            if name == exe_path || name == code_res_path {
                continue;
            }
            let expected_hash = expected_res
                .get(rel)
                .ok_or_else(|| invalid_input(format!("unsealed resource file {rel:?}")))?;
            if sha256_bytes(data) != *expected_hash {
                return Err(invalid_input(format!("resource hash mismatch for {rel:?}")));
            }
            actual_resource_count += 1;
        }
    }
    if actual_resource_count != expected_res.len() {
        return Err(invalid_input(
            "missing sealed resource listed in CodeResources",
        ));
    }
    Ok(actual_resource_count)
}

fn verify_macho_code_signature(
    macho: &[u8],
    bundle_id: &str,
    info_bytes: &[u8],
    code_res_bytes: &[u8],
    expected_signer_fp: Option<CertFingerprint>,
) -> Result<(CertFingerprint, [u8; 32], usize), PlatformError> {
    let layout = inspect_macho64(macho)?;
    let sig_off = usize::try_from(
        layout
            .existing_sig_off
            .ok_or_else(|| invalid_input("Mach-O missing LC_CODE_SIGNATURE"))?,
    )
    .map_err(|_| invalid_input("LC_CODE_SIGNATURE offset overflow"))?;
    let sig_size = usize::try_from(
        layout
            .existing_sig_size
            .ok_or_else(|| invalid_input("Mach-O missing LC_CODE_SIGNATURE size"))?,
    )
    .map_err(|_| invalid_input("LC_CODE_SIGNATURE size overflow"))?;
    if sig_off.saturating_add(sig_size) > macho.len() || sig_size < 12 {
        return Err(invalid_input("LC_CODE_SIGNATURE bounds invalid"));
    }

    let (cd, bw) = extract_superblob_parts(&macho[sig_off..sig_off + sig_size])?;
    let n_code =
        verify_code_directory_slots(macho, sig_off, cd, bundle_id, info_bytes, code_res_bytes)?;

    let cms = parse_cms_ed25519_signed_data(&bw[8..])?;
    let actual_cd_sha256 = sha256_bytes(cd);
    if cms.embedded_cd_sha256 != actual_cd_sha256 {
        return Err(invalid_input(
            "CMS encapsulated CodeDirectory SHA-256 mismatch",
        ));
    }
    let signer_fp = verify_cert_ed25519_signature(&cms.cert_der, cd, &cms.sig64)?;
    if let Some(expected_fp) = expected_signer_fp
        && !signer_fp.ct_eq(&expected_fp)
    {
        return Err(PlatformError::Keyring(
            "IPA signer certificate fingerprint mismatch".into(),
        ));
    }
    Ok((signer_fp, actual_cd_sha256, n_code))
}

fn extract_superblob_parts(sb: &[u8]) -> Result<(&[u8], &[u8]), PlatformError> {
    if be_u32(sb, 0)? != CS_MAGIC_EMBEDDED_SIGNATURE {
        return Err(invalid_input("invalid SuperBlob magic"));
    }
    let sb_len = usize::try_from(be_u32(sb, 4)?).unwrap_or(usize::MAX);
    let slot_count = usize::try_from(be_u32(sb, 8)?).unwrap_or(0);
    if sb_len > sb.len() || 12 + slot_count * 8 > sb_len {
        return Err(invalid_input("SuperBlob slot index out of bounds"));
    }
    let mut cd_slice = None;
    let mut bw_slice = None;
    for i in 0..slot_count {
        let idx_off = 12 + i * 8;
        let slot_type = be_u32(sb, idx_off)?;
        let blob_off = usize::try_from(be_u32(sb, idx_off + 4)?).unwrap_or(usize::MAX);
        if blob_off + 8 > sb_len {
            return Err(invalid_input("CodeSignature blob offset out of bounds"));
        }
        let blob_len = usize::try_from(be_u32(sb, blob_off + 4)?).unwrap_or(usize::MAX);
        if blob_off + blob_len > sb_len || blob_len < 8 {
            return Err(invalid_input("CodeSignature blob length out of bounds"));
        }
        if slot_type == CSSLOT_CODEDIRECTORY {
            cd_slice = Some(&sb[blob_off..blob_off + blob_len]);
        } else if slot_type == CSSLOT_SIGNATURESLOT {
            bw_slice = Some(&sb[blob_off..blob_off + blob_len]);
        }
    }
    let cd = cd_slice.ok_or_else(|| invalid_input("missing CSSLOT_CODEDIRECTORY"))?;
    let bw = bw_slice.ok_or_else(|| invalid_input("missing CSSLOT_SIGNATURESLOT"))?;
    if be_u32(cd, 0)? != CS_MAGIC_CODEDIRECTORY || be_u32(bw, 0)? != CS_MAGIC_BLOBWRAPPER {
        return Err(invalid_input("invalid CodeDirectory or BlobWrapper magic"));
    }
    Ok((cd, bw))
}

fn verify_code_directory_slots(
    macho: &[u8],
    sig_off: usize,
    cd: &[u8],
    bundle_id: &str,
    info_bytes: &[u8],
    code_res_bytes: &[u8],
) -> Result<usize, PlatformError> {
    let hash_offset = usize::try_from(be_u32(cd, 16)?).unwrap_or(0);
    let ident_offset = usize::try_from(be_u32(cd, 20)?).unwrap_or(0);
    let n_special = usize::try_from(be_u32(cd, 24)?).unwrap_or(0);
    let n_code = usize::try_from(be_u32(cd, 28)?).unwrap_or(0);
    let code_limit = usize::try_from(be_u32(cd, 32)?).unwrap_or(0);
    if cd.get(36) != Some(&32) || cd.get(37) != Some(&2) || cd.get(39) != Some(&CODE_PAGE_SHIFT) {
        return Err(invalid_input(
            "unsupported CodeDirectory hashSize/hashType/pageSize",
        ));
    }
    if code_limit != sig_off || n_special < 3 || hash_offset < n_special * 32 {
        return Err(invalid_input("CodeDirectory offsets/codeLimit mismatch"));
    }
    if hash_offset + n_code * 32 > cd.len() || ident_offset >= cd.len() {
        return Err(invalid_input("CodeDirectory slots truncated"));
    }
    let nul_pos = cd[ident_offset..]
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| invalid_input("unterminated CodeDirectory identifier"))?;
    let cd_ident = std::str::from_utf8(&cd[ident_offset..ident_offset + nul_pos])
        .map_err(|_| invalid_input("non-UTF8 CodeDirectory identifier"))?;
    if cd_ident != bundle_id {
        return Err(invalid_input(
            "CodeDirectory identifier does not match Info.plist",
        ));
    }
    if &cd[hash_offset - 32..hash_offset] != sha256_bytes(info_bytes).as_slice() {
        return Err(invalid_input(
            "CodeDirectory Info.plist slot -1 hash mismatch",
        ));
    }
    if &cd[hash_offset - 96..hash_offset - 64] != sha256_bytes(code_res_bytes).as_slice() {
        return Err(invalid_input(
            "CodeDirectory CodeResources slot -3 hash mismatch",
        ));
    }
    if n_code != code_limit.div_ceil(CODE_PAGE_SIZE) {
        return Err(invalid_input("CodeDirectory nCodeSlots mismatch"));
    }
    for i in 0..n_code {
        let p_start = i * CODE_PAGE_SIZE;
        let p_end = ((i + 1) * CODE_PAGE_SIZE).min(code_limit);
        let expected_slot = &cd[hash_offset + i * 32..hash_offset + (i + 1) * 32];
        if expected_slot != sha256_bytes(&macho[p_start..p_end]).as_slice() {
            return Err(invalid_input(format!("Mach-O code page {i} hash mismatch")));
        }
    }
    Ok(n_code)
}

// ============================================================================
// Apple ID / Anisette Session Store + 7-Day Auto-Refresh Scheduler
// ============================================================================

mod serde_zeroizing_string {
    use super::{Deserialize, Deserializer, Serializer, Zeroizing};

    pub fn serialize<S: Serializer>(val: &Zeroizing<String>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(val.as_str())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
        String::deserialize(d).map(Zeroizing::new)
    }
}

/// Ephemeral `Apple ID` and anisette session metadata (`Zeroizing` tokens redacted from `Debug`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppleSigningSession {
    pub apple_id_email: String,
    pub team_id: String,
    #[serde(with = "serde_zeroizing_string")]
    pub anisette_machine_id: Zeroizing<String>,
    #[serde(with = "serde_zeroizing_string")]
    pub anisette_one_time_password: Zeroizing<String>,
    #[serde(with = "serde_zeroizing_string")]
    pub auth_token: Zeroizing<String>,
    pub created_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
}

impl fmt::Debug for AppleSigningSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppleSigningSession")
            .field("apple_id_email", &"[REDACTED_EMAIL]")
            .field("team_id", &self.team_id)
            .field("anisette_machine_id", &"[REDACTED]")
            .field("anisette_one_time_password", &"[REDACTED]")
            .field("auth_token", &"[REDACTED]")
            .field("created_at_epoch_secs", &self.created_at_epoch_secs)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .finish()
    }
}

/// Keystore-backed persistence for [`AppleSigningSession`] (`0600` file fallback when headless).
pub struct AppleSessionStore;

impl AppleSessionStore {
    pub fn save(
        profile: &str,
        fallback_dir: &Path,
        session: &AppleSigningSession,
    ) -> Result<(), PlatformError> {
        let serialized = Zeroizing::new(
            serde_json::to_string(session)
                .map_err(|e| PlatformError::Keyring(format!("serialize apple session: {e}")))?,
        );
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            let user = format!("apple-signing-{profile}");
            if crate::keystore::is_os_keyring_available()
                && let Ok(entry) = keyring::Entry::new(APP_ID, &user)
                && entry.set_password(&serialized).is_ok()
            {
                return Ok(());
            }
        }
        Self::save_serialized_file_only(profile, fallback_dir, &serialized)
    }

    pub fn load(profile: &str, fallback_dir: &Path) -> Result<AppleSigningSession, PlatformError> {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            let user = format!("apple-signing-{profile}");
            if crate::keystore::is_os_keyring_available()
                && let Ok(entry) = keyring::Entry::new(APP_ID, &user)
                && let Ok(raw) = entry.get_password()
            {
                let z = Zeroizing::new(raw);
                return serde_json::from_str(&z).map_err(|e| {
                    PlatformError::Keyring(format!("corrupted keyring apple session: {e}"))
                });
            }
        }
        Self::load_file_only(profile, fallback_dir)
    }

    pub fn delete(profile: &str, fallback_dir: &Path) -> Result<(), PlatformError> {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            let user = format!("apple-signing-{profile}");
            if crate::keystore::is_os_keyring_available()
                && let Ok(entry) = keyring::Entry::new(APP_ID, &user)
            {
                let _ = entry.delete_credential();
            }
        }
        Self::delete_file_only(profile, fallback_dir)
    }

    pub fn save_file_only(
        profile: &str,
        dir: &Path,
        session: &AppleSigningSession,
    ) -> Result<(), PlatformError> {
        let serialized = Zeroizing::new(
            serde_json::to_string(session)
                .map_err(|e| PlatformError::Keyring(format!("serialize apple session: {e}")))?,
        );
        Self::save_serialized_file_only(profile, dir, &serialized)
    }

    fn save_serialized_file_only(
        profile: &str,
        dir: &Path,
        serialized: &Zeroizing<String>,
    ) -> Result<(), PlatformError> {
        let path = session_file_path(profile, dir)?;
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        if matches!(fs::symlink_metadata(&path), Ok(m) if m.file_type().is_symlink()) {
            return Err(PlatformError::InsecurePermissions(path));
        }
        let tmp = dir.join(format!(".{profile}.apple-session.tmp"));
        let mut opts = OpenOptions::new();
        opts.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(serialized.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn load_file_only(profile: &str, dir: &Path) -> Result<AppleSigningSession, PlatformError> {
        let path = session_file_path(profile, dir)?;
        if matches!(fs::symlink_metadata(&path), Ok(m) if m.file_type().is_symlink()) {
            return Err(PlatformError::InsecurePermissions(path));
        }
        verify_0600(&path)?;
        let raw = Zeroizing::new(fs::read_to_string(&path)?);
        serde_json::from_str(&raw)
            .map_err(|e| PlatformError::Keyring(format!("invalid apple session json: {e}")))
    }

    pub fn delete_file_only(profile: &str, dir: &Path) -> Result<(), PlatformError> {
        let path = session_file_path(profile, dir)?;
        if matches!(fs::symlink_metadata(&path), Ok(m) if m.file_type().is_symlink()) {
            return Err(PlatformError::InsecurePermissions(path));
        }
        if let Ok(meta) = fs::metadata(&path) {
            if let Ok(mut f) = OpenOptions::new().write(true).open(&path) {
                let len = usize::try_from(meta.len()).unwrap_or(0).min(64 * 1024);
                if len > 0 {
                    let zeros = vec![0u8; len];
                    let _ = f.write_all(&zeros);
                    let _ = f.sync_all();
                }
            }
            fs::remove_file(&path)?;
        }
        Ok(())
    }
}

fn session_file_path(profile: &str, dir: &Path) -> Result<PathBuf, PlatformError> {
    if profile.is_empty()
        || profile.len() > 64
        || !profile
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(PlatformError::Keyring(
            "invalid Apple session profile name".into(),
        ));
    }
    let filename = format!("{profile}.apple-session.json");
    let mut comps = Path::new(&filename).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(dir.join(filename)),
        _ => Err(PlatformError::Keyring("invalid session filename".into())),
    }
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

/// Return `true` when `now_secs >= expires_at_epoch_secs - 48h`.
#[must_use]
pub const fn provision_needs_refresh(now_secs: u64, expires_at_epoch_secs: u64) -> bool {
    now_secs >= expires_at_epoch_secs.saturating_sub(IPA_REFRESH_LEAD_SECS)
}

/// Seconds remaining until 7-day provisioning expiry (`0` if expired).
#[must_use]
pub const fn remaining_secs_until_expiry(now_secs: u64, expires_at_epoch_secs: u64) -> u64 {
    expires_at_epoch_secs.saturating_sub(now_secs)
}

/// Build a validated [`IpaProvisionStatus`] reflecting remaining provisioning lifetime.
pub fn evaluate_ipa_provision_status(
    bundle_id: &str,
    app_name: &str,
    expires_at_epoch_secs: u64,
    auto_refresh_enabled: bool,
    signed_ready: bool,
    now_secs: u64,
) -> Result<IpaProvisionStatus, PlatformError> {
    let remaining = remaining_secs_until_expiry(now_secs, expires_at_epoch_secs);
    let status_message = if !signed_ready {
        "Not signed yet".to_string()
    } else if remaining == 0 {
        "Provisioning expired — re-sign required".to_string()
    } else if provision_needs_refresh(now_secs, expires_at_epoch_secs) {
        format!("Expiring in {}h — refresh due", remaining / 3600)
    } else {
        let days = remaining / (24 * 3600);
        let hours = (remaining % (24 * 3600)) / 3600;
        format!("Valid for {days}d {hours}h")
    };
    let status = IpaProvisionStatus {
        bundle_id: bundle_id.to_string(),
        app_name: app_name.to_string(),
        expires_at_epoch_secs,
        auto_refresh_enabled,
        signed_ready,
        status_message,
    };
    status.validate()?;
    Ok(status)
}

/// 7-day provisioning auto-refresh scheduler.
#[derive(Debug, Clone)]
pub struct IpaAutoRefreshScheduler {
    status: IpaProvisionStatus,
}

impl IpaAutoRefreshScheduler {
    #[must_use]
    pub const fn new(status: IpaProvisionStatus) -> Self {
        Self { status }
    }

    #[must_use]
    pub const fn status(&self) -> &IpaProvisionStatus {
        &self.status
    }

    /// Invoke `refresh_op` when `auto_refresh_enabled` and `now_secs >= expires_at - 48h`,
    /// advancing `expires_at_epoch_secs` by 7 days on success.
    pub fn check_and_refresh<F>(
        &mut self,
        now_secs: u64,
        mut refresh_op: F,
    ) -> Result<bool, PlatformError>
    where
        F: FnMut(&IpaProvisionStatus) -> Result<(), PlatformError>,
    {
        if !self.status.auto_refresh_enabled
            || !provision_needs_refresh(now_secs, self.status.expires_at_epoch_secs)
        {
            return Ok(false);
        }
        refresh_op(&self.status)?;
        let new_expires = now_secs.saturating_add(IPA_PROVISION_LIFETIME_SECS);
        self.status = evaluate_ipa_provision_status(
            &self.status.bundle_id,
            &self.status.app_name,
            new_expires,
            self.status.auto_refresh_enabled,
            true,
            now_secs,
        )?;
        Ok(true)
    }
}
