//! Sandboxed loopback/LAN `WebDAV` and `SFTP` mount servers backed by [`SharedRoot`].

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::io::{self, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::{Buf, Bytes};
use dav_server::DavHandler;
use dav_server::body::Body as DavBody;
use dav_server::davpath::DavPath;
use dav_server::fakels::FakeLs;
use dav_server::fs::{
    DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsResult, FsStream,
    OpenOptions as DavOpenOptions, ReadDirMeta,
};
use futures_util::stream;
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_LENGTH, WWW_AUTHENTICATE};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode as HttpStatus};
use hyper_util::rt::TokioIo;
use konnext_platform::shared_root::{SandboxError, SharedRoot};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::public::PublicKey as SshPublicKey;
use russh::keys::{HashAlg, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session as SshSessionHandle};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet};
use russh_sftp::protocol::{
    Attrs, Data, File as SftpFile, FileAttributes, Handle as SftpHandlePacket, Name, OpenFlags,
    SftpHandle, SftpString, Status, StatusCode as SftpStatus, Version,
};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use crate::error::NetError;
use crate::net_guard::is_private_or_tailscale_ip;

const PART_SUFFIX: &str = ".konnext.part";
const MAX_SFTP_READ_CHUNK: usize = 256 * 1024;

/// Bearer / password authentication token for ephemeral `WebDAV` and `SFTP` mount endpoints.
#[derive(Clone)]
pub struct MountToken {
    secret: String,
}

impl fmt::Debug for MountToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MountToken").field(&"[REDACTED]").finish()
    }
}

impl MountToken {
    /// Generate a fresh 32-byte (64-hex-char) random mount token.
    #[must_use]
    pub fn generate() -> Self {
        let mut raw = [0u8; 32];
        raw[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        raw[16..].copy_from_slice(Uuid::new_v4().as_bytes());
        let mut hex = String::with_capacity(64);
        for b in raw {
            let _ = write!(hex, "{b:02x}");
        }
        Self { secret: hex }
    }

    /// Construct a token from an existing non-empty secret without control characters.
    pub fn from_secret(secret: impl Into<String>) -> Result<Self, NetError> {
        let secret = secret.into();
        if secret.is_empty() || secret.chars().any(char::is_control) {
            return Err(NetError::Pairing(
                "mount token must be non-empty without control characters".into(),
            ));
        }
        Ok(Self { secret })
    }

    /// Borrow the raw token secret for client/mount authentication.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.secret
    }

    /// `BLAKE3` digest matching `konnext_proto::drive::MountEndpointInfo::auth_token_hash`.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        *blake3::hash(self.secret.as_bytes()).as_bytes()
    }

    /// Constant-time verification against a candidate token string (length-independent via `BLAKE3`).
    #[must_use]
    pub fn verify(&self, candidate: &str) -> bool {
        let expected_digest = self.hash();
        let candidate_digest = *blake3::hash(candidate.as_bytes()).as_bytes();
        let digest_eq = expected_digest.ct_eq(&candidate_digest);
        let len_eq = self
            .secret
            .len()
            .to_le_bytes()
            .ct_eq(&candidate.len().to_le_bytes());
        bool::from(digest_eq & len_eq)
    }
}

/// Configuration shared by [`WebDavServer`] and [`SftpServer`].
#[derive(Debug, Clone)]
pub struct MountServerConfig {
    pub root: SharedRoot,
    pub token: MountToken,
    pub bind: IpAddr,
    pub port: u16,
}

impl MountServerConfig {
    #[must_use]
    pub const fn new(root: SharedRoot, token: MountToken, bind: IpAddr) -> Self {
        Self {
            root,
            token,
            bind,
            port: 0,
        }
    }

    #[must_use]
    pub const fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    #[must_use]
    pub const fn read_only(&self) -> bool {
        self.root.read_only()
    }
}

fn ensure_private_bind(ip: IpAddr) -> Result<(), NetError> {
    if is_private_or_tailscale_ip(ip) {
        Ok(())
    } else {
        Err(NetError::AddressBlocked(ip))
    }
}

async fn trash_relative(root: SharedRoot, rel: String) -> Result<(), SandboxError> {
    tokio::task::spawn_blocking(move || root.trash(&rel))
        .await
        .map_err(|e| SandboxError::Io(io::Error::other(e.to_string())))?
}

fn map_io_to_dav(err: &io::Error) -> FsError {
    match err.kind() {
        io::ErrorKind::NotFound => FsError::NotFound,
        io::ErrorKind::PermissionDenied => FsError::Forbidden,
        io::ErrorKind::AlreadyExists => FsError::Exists,
        _ => FsError::GeneralFailure,
    }
}

fn map_sandbox_to_dav(err: &SandboxError) -> FsError {
    match err {
        SandboxError::Unsafe(_) | SandboxError::ReadOnly => FsError::Forbidden,
        SandboxError::Io(e) => map_io_to_dav(e),
        SandboxError::Trash(_) => FsError::GeneralFailure,
    }
}

fn dav_rel_path(path: &DavPath) -> FsResult<String> {
    let raw = std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::Forbidden)?;
    let trimmed = raw.trim_matches('/');
    if trimmed.ends_with(PART_SUFFIX) {
        return Err(FsError::Forbidden);
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone)]
struct SandboxDavMeta {
    len: u64,
    is_dir: bool,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    accessed: Option<SystemTime>,
}

impl SandboxDavMeta {
    fn from_std(meta: &std::fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            is_dir: meta.is_dir(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            accessed: meta.accessed().ok(),
        }
    }
}

impl DavMetaData for SandboxDavMeta {
    fn len(&self) -> u64 {
        self.len
    }

    fn modified(&self) -> FsResult<SystemTime> {
        self.modified.ok_or(FsError::NotImplemented)
    }

    fn is_dir(&self) -> bool {
        self.is_dir
    }

    fn is_symlink(&self) -> bool {
        false
    }

    fn created(&self) -> FsResult<SystemTime> {
        self.created.ok_or(FsError::NotImplemented)
    }

    fn accessed(&self) -> FsResult<SystemTime> {
        self.accessed.ok_or(FsError::NotImplemented)
    }
}

#[derive(Debug)]
struct SandboxDavEntry {
    name: Vec<u8>,
    meta: SandboxDavMeta,
}

impl DavDirEntry for SandboxDavEntry {
    fn name(&self) -> Vec<u8> {
        self.name.clone()
    }

    fn metadata(&'_ self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        let meta: Box<dyn DavMetaData> = Box::new(self.meta.clone());
        Box::pin(std::future::ready(Ok(meta)))
    }
}

#[derive(Debug)]
struct StagingCommit {
    root: SharedRoot,
    part_rel: String,
    part_path: PathBuf,
    dest_path: PathBuf,
}

#[derive(Debug)]
struct SandboxDavFile {
    file: Option<tokio::fs::File>,
    staging: Option<StagingCommit>,
    committed_path: Option<PathBuf>,
}

impl Drop for SandboxDavFile {
    fn drop(&mut self) {
        if let Some(staging) = self.staging.take() {
            drop(self.file.take());
            let _ = staging.root.trash(&staging.part_rel);
        }
    }
}

impl DavFile for SandboxDavFile {
    fn metadata(&'_ mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(async move {
            if let Some(f) = self.file.as_ref() {
                let meta = f.metadata().await.map_err(|e| map_io_to_dav(&e))?;
                let boxed: Box<dyn DavMetaData> = Box::new(SandboxDavMeta::from_std(&meta));
                return Ok(boxed);
            }
            let Some(path) = self.committed_path.as_ref() else {
                return Err(FsError::GeneralFailure);
            };
            let meta = tokio::fs::symlink_metadata(path)
                .await
                .map_err(|e| map_io_to_dav(&e))?;
            let boxed: Box<dyn DavMetaData> = Box::new(SandboxDavMeta::from_std(&meta));
            Ok(boxed)
        })
    }

    fn write_buf(&'_ mut self, mut buf: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        Box::pin(async move {
            let Some(file) = self.file.as_mut() else {
                return Err(FsError::GeneralFailure);
            };
            while buf.has_remaining() {
                let chunk = buf.chunk();
                let len = chunk.len();
                file.write_all(chunk).await.map_err(|e| map_io_to_dav(&e))?;
                buf.advance(len);
            }
            Ok(())
        })
    }

    fn write_bytes(&'_ mut self, buf: Bytes) -> FsFuture<'_, ()> {
        Box::pin(async move {
            let Some(file) = self.file.as_mut() else {
                return Err(FsError::GeneralFailure);
            };
            file.write_all(&buf).await.map_err(|e| map_io_to_dav(&e))
        })
    }

    fn read_bytes(&'_ mut self, count: usize) -> FsFuture<'_, Bytes> {
        Box::pin(async move {
            let Some(file) = self.file.as_mut() else {
                return Err(FsError::GeneralFailure);
            };
            let mut buf = vec![0u8; count];
            let n = file.read(&mut buf).await.map_err(|e| map_io_to_dav(&e))?;
            buf.truncate(n);
            Ok(Bytes::from(buf))
        })
    }

    fn seek(&'_ mut self, pos: SeekFrom) -> FsFuture<'_, u64> {
        Box::pin(async move {
            let Some(file) = self.file.as_mut() else {
                return Err(FsError::GeneralFailure);
            };
            file.seek(pos).await.map_err(|e| map_io_to_dav(&e))
        })
    }

    fn flush(&'_ mut self) -> FsFuture<'_, ()> {
        Box::pin(async move {
            if let Some(file) = self.file.as_mut() {
                file.flush().await.map_err(|e| map_io_to_dav(&e))?;
            }
            if let Some(staging) = self.staging.take() {
                drop(self.file.take());
                if let Err(err) = tokio::fs::rename(&staging.part_path, &staging.dest_path).await {
                    let _ = trash_relative(staging.root, staging.part_rel).await;
                    return Err(map_io_to_dav(&err));
                }
                self.committed_path = Some(staging.dest_path);
            }
            Ok(())
        })
    }
}

/// [`DavFileSystem`] backed strictly by [`SharedRoot`].
#[derive(Debug, Clone)]
pub struct SandboxDavFs {
    root: SharedRoot,
}

impl SandboxDavFs {
    #[must_use]
    pub const fn new(root: SharedRoot) -> Self {
        Self { root }
    }

    #[must_use]
    pub const fn root(&self) -> &SharedRoot {
        &self.root
    }

    async fn open_read_only(&self, rel: &str) -> FsResult<Box<dyn DavFile>> {
        if rel.is_empty() {
            return Err(FsError::Forbidden);
        }
        let path = self.root.resolve(rel).map_err(|e| map_sandbox_to_dav(&e))?;
        let meta = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|e| map_io_to_dav(&e))?;
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(FsError::Forbidden);
        }
        let file = tokio::fs::File::open(&path)
            .await
            .map_err(|e| map_io_to_dav(&e))?;
        Ok(Box::new(SandboxDavFile {
            file: Some(file),
            staging: None,
            committed_path: None,
        }))
    }

    async fn open_staged_write(
        &self,
        rel: String,
        options: DavOpenOptions,
    ) -> FsResult<Box<dyn DavFile>> {
        self.root
            .ensure_writable()
            .map_err(|e| map_sandbox_to_dav(&e))?;
        if rel.is_empty() {
            return Err(FsError::Forbidden);
        }
        let dest_path = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_dav(&e))?;
        let dest_exists = match tokio::fs::symlink_metadata(&dest_path).await {
            Ok(meta) if meta.file_type().is_symlink() || meta.is_dir() => {
                return Err(FsError::Forbidden);
            }
            Ok(_) if options.create_new => return Err(FsError::Exists),
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !options.create && !options.create_new {
                    return Err(FsError::NotFound);
                }
                false
            }
            Err(e) => return Err(map_io_to_dav(&e)),
        };

        let part_rel = format!("{rel}{PART_SUFFIX}");
        let part_path = self
            .root
            .resolve(&part_rel)
            .map_err(|e| map_sandbox_to_dav(&e))?;
        if dest_exists && !options.truncate {
            tokio::fs::copy(&dest_path, &part_path)
                .await
                .map_err(|e| map_io_to_dav(&e))?;
        }
        let mut oo = tokio::fs::OpenOptions::new();
        oo.read(true).write(true).create(true);
        if options.truncate || !dest_exists {
            oo.truncate(true);
        } else if options.append {
            oo.append(true);
        }
        let file = oo.open(&part_path).await.map_err(|e| map_io_to_dav(&e))?;
        Ok(Box::new(SandboxDavFile {
            file: Some(file),
            staging: Some(StagingCommit {
                root: self.root.clone(),
                part_rel,
                part_path,
                dest_path,
            }),
            committed_path: None,
        }))
    }

    async fn list_dir_entries(&self, rel: &str) -> FsResult<Vec<FsResult<Box<dyn DavDirEntry>>>> {
        let dir_path = self.root.resolve(rel).map_err(|e| map_sandbox_to_dav(&e))?;
        let mut rd = tokio::fs::read_dir(&dir_path)
            .await
            .map_err(|e| map_io_to_dav(&e))?;
        let mut items: Vec<FsResult<Box<dyn DavDirEntry>>> = Vec::new();
        while let Some(entry) = rd.next_entry().await.map_err(|e| map_io_to_dav(&e))? {
            let ft = entry.file_type().await.map_err(|e| map_io_to_dav(&e))?;
            if ft.is_symlink() {
                continue;
            }
            let os_name = entry.file_name();
            let Some(name_str) = os_name.to_str() else {
                continue;
            };
            if name_str.ends_with(PART_SUFFIX) {
                continue;
            }
            let child_rel = if rel.is_empty() {
                name_str.to_string()
            } else {
                format!("{rel}/{name_str}")
            };
            let Ok(resolved) = self.root.resolve(&child_rel) else {
                continue;
            };
            let meta = tokio::fs::symlink_metadata(&resolved)
                .await
                .map_err(|e| map_io_to_dav(&e))?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let boxed: Box<dyn DavDirEntry> = Box::new(SandboxDavEntry {
                name: name_str.as_bytes().to_vec(),
                meta: SandboxDavMeta::from_std(&meta),
            });
            items.push(Ok(boxed));
        }
        Ok(items)
    }

    async fn stat_node(&self, path: &DavPath) -> FsResult<Box<dyn DavMetaData>> {
        let rel = dav_rel_path(path)?;
        let resolved = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_dav(&e))?;
        let meta = tokio::fs::symlink_metadata(&resolved)
            .await
            .map_err(|e| map_io_to_dav(&e))?;
        if meta.file_type().is_symlink() {
            return Err(FsError::Forbidden);
        }
        Ok(Box::new(SandboxDavMeta::from_std(&meta)))
    }
}

impl DavFileSystem for SandboxDavFs {
    fn open<'a>(
        &'a self,
        path: &'a DavPath,
        options: DavOpenOptions,
    ) -> FsFuture<'a, Box<dyn DavFile>> {
        Box::pin(async move {
            let rel = dav_rel_path(path)?;
            let wants_write = options.write
                || options.append
                || options.create
                || options.create_new
                || options.truncate;
            if wants_write {
                self.open_staged_write(rel, options).await
            } else {
                self.open_read_only(&rel).await
            }
        })
    }

    fn read_dir<'a>(
        &'a self,
        path: &'a DavPath,
        _meta: ReadDirMeta,
    ) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        Box::pin(async move {
            let rel = dav_rel_path(path)?;
            let items = self.list_dir_entries(&rel).await?;
            let st: FsStream<Box<dyn DavDirEntry>> = Box::pin(stream::iter(items));
            Ok(st)
        })
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        Box::pin(async move { self.stat_node(path).await })
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        Box::pin(async move { self.stat_node(path).await })
    }

    fn create_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            self.root
                .ensure_writable()
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let rel = dav_rel_path(path)?;
            if rel.is_empty() {
                return Err(FsError::Exists);
            }
            let resolved = self
                .root
                .resolve(&rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            tokio::fs::create_dir(&resolved)
                .await
                .map_err(|e| map_io_to_dav(&e))
        })
    }

    fn remove_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            self.root
                .ensure_writable()
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let rel = dav_rel_path(path)?;
            if rel.is_empty() {
                return Err(FsError::Forbidden);
            }
            let resolved = self
                .root
                .resolve(&rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let meta = tokio::fs::symlink_metadata(&resolved)
                .await
                .map_err(|e| map_io_to_dav(&e))?;
            if !meta.is_dir() {
                return Err(FsError::Forbidden);
            }
            trash_relative(self.root.clone(), rel)
                .await
                .map_err(|e| map_sandbox_to_dav(&e))
        })
    }

    fn remove_file<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            self.root
                .ensure_writable()
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let rel = dav_rel_path(path)?;
            if rel.is_empty() {
                return Err(FsError::Forbidden);
            }
            let resolved = self
                .root
                .resolve(&rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let meta = tokio::fs::symlink_metadata(&resolved)
                .await
                .map_err(|e| map_io_to_dav(&e))?;
            if meta.is_dir() {
                return Err(FsError::Forbidden);
            }
            trash_relative(self.root.clone(), rel)
                .await
                .map_err(|e| map_sandbox_to_dav(&e))
        })
    }

    fn rename<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            self.root
                .ensure_writable()
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let from_rel = dav_rel_path(from)?;
            let to_rel = dav_rel_path(to)?;
            if from_rel.is_empty() || to_rel.is_empty() {
                return Err(FsError::Forbidden);
            }
            let from_path = self
                .root
                .resolve(&from_rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let to_path = self
                .root
                .resolve(&to_rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            if tokio::fs::symlink_metadata(&to_path).await.is_ok() {
                trash_relative(self.root.clone(), to_rel)
                    .await
                    .map_err(|e| map_sandbox_to_dav(&e))?;
            }
            tokio::fs::rename(&from_path, &to_path)
                .await
                .map_err(|e| map_io_to_dav(&e))
        })
    }

    fn copy<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            self.root
                .ensure_writable()
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let from_rel = dav_rel_path(from)?;
            let to_rel = dav_rel_path(to)?;
            if from_rel.is_empty() || to_rel.is_empty() {
                return Err(FsError::Forbidden);
            }
            let from_path = self
                .root
                .resolve(&from_rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let to_path = self
                .root
                .resolve(&to_rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            let part_rel = format!("{to_rel}{PART_SUFFIX}");
            let part_path = self
                .root
                .resolve(&part_rel)
                .map_err(|e| map_sandbox_to_dav(&e))?;
            tokio::fs::copy(&from_path, &part_path)
                .await
                .map_err(|e| map_io_to_dav(&e))?;
            if tokio::fs::symlink_metadata(&to_path).await.is_ok() {
                let _ = trash_relative(self.root.clone(), to_rel).await;
            }
            if let Err(err) = tokio::fs::rename(&part_path, &to_path).await {
                let _ = trash_relative(self.root.clone(), part_rel).await;
                return Err(map_io_to_dav(&err));
            }
            Ok(())
        })
    }
}

fn decode_base64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.trim().as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let v0 = decode_base64_val(chunk[0])?;
        let v1 = decode_base64_val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));
        if chunk[2] == b'=' {
            if chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let v2 = decode_base64_val(chunk[2])?;
        out.push((v1 << 4) | (v2 >> 2));
        if chunk[3] == b'=' {
            break;
        }
        let v3 = decode_base64_val(chunk[3])?;
        out.push((v2 << 6) | v3);
    }
    Some(out)
}

fn check_http_auth(headers: &hyper::HeaderMap, token: &MountToken) -> bool {
    let Some(raw) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some((scheme, rest)) = raw.trim().split_once(' ') else {
        return false;
    };
    let credential = rest.trim();
    if scheme.eq_ignore_ascii_case("Bearer") {
        return token.verify(credential);
    }
    if scheme.eq_ignore_ascii_case("Basic") {
        let Some(decoded) = decode_base64(credential) else {
            return false;
        };
        let Ok(text) = std::str::from_utf8(&decoded) else {
            return false;
        };
        let Some((_user, password)) = text.split_once(':') else {
            return false;
        };
        return token.verify(password);
    }
    false
}

fn decode_percent_segment(seg: &str) -> Option<String> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[idx + 1] as char).to_digit(16)?;
            let lo = (bytes[idx + 2] as char).to_digit(16)?;
            let val = u8::try_from((hi << 4) | lo).ok()?;
            out.push(val);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn uri_path_is_safe(raw_path: &str) -> bool {
    if raw_path == "*" || raw_path == "/" {
        return true;
    }
    if !raw_path.starts_with('/') {
        return false;
    }
    for seg in raw_path.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return false;
        }
        let Some(decoded) = decode_percent_segment(seg) else {
            return false;
        };
        if decoded.is_empty()
            || decoded == "."
            || decoded == ".."
            || decoded.contains(['/', '\\', '\0', ':'])
        {
            return false;
        }
    }
    true
}

fn is_mutating_dav_method(method: &str) -> bool {
    matches!(
        method,
        "PUT" | "MKCOL" | "DELETE" | "MOVE" | "COPY" | "PROPPATCH" | "PATCH" | "LOCK" | "UNLOCK"
    )
}

fn empty_dav_response(status: HttpStatus, with_www_auth: bool) -> Response<DavBody> {
    let mut resp = Response::new(DavBody::empty());
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_LENGTH, hyper::header::HeaderValue::from_static("0"));
    if with_www_auth {
        resp.headers_mut().insert(
            WWW_AUTHENTICATE,
            hyper::header::HeaderValue::from_static(
                "Basic realm=\"konnext\", Bearer realm=\"konnext\"",
            ),
        );
    }
    resp
}

async fn handle_dav_http_request(
    req: Request<Incoming>,
    dav: DavHandler,
    token: MountToken,
    read_only: bool,
) -> Result<Response<DavBody>, std::convert::Infallible> {
    if !check_http_auth(req.headers(), &token) {
        return Ok(empty_dav_response(HttpStatus::UNAUTHORIZED, true));
    }
    if read_only && is_mutating_dav_method(req.method().as_str()) {
        return Ok(empty_dav_response(HttpStatus::FORBIDDEN, false));
    }
    if !uri_path_is_safe(req.uri().path()) {
        return Ok(empty_dav_response(HttpStatus::FORBIDDEN, false));
    }
    if let Some(dest) = req
        .headers()
        .get("Destination")
        .and_then(|v| v.to_str().ok())
        && let Ok(dest_uri) = dest.parse::<hyper::Uri>()
        && !uri_path_is_safe(dest_uri.path())
    {
        return Ok(empty_dav_response(HttpStatus::FORBIDDEN, false));
    }
    Ok(dav.handle(req).await)
}

/// Loopback/LAN HTTP/1.1 `WebDAV` server.
pub struct WebDavServer;

impl WebDavServer {
    pub async fn start(config: MountServerConfig) -> Result<WebDavServerHandle, NetError> {
        ensure_private_bind(config.bind)?;
        let listener = TcpListener::bind(SocketAddr::new(config.bind, config.port)).await?;
        let local_addr = listener.local_addr()?;
        let read_only = config.read_only();
        let token = config.token;
        let dav = DavHandler::builder()
            .filesystem(Box::new(SandboxDavFs::new(config.root)))
            .locksystem(FakeLs::new())
            .hide_symlinks(true)
            .build_handler();

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut conns = JoinSet::new();
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, peer_addr)) = accepted else {
                            continue;
                        };
                        if !is_private_or_tailscale_ip(peer_addr.ip()) {
                            continue;
                        }
                        let dav_cl = dav.clone();
                        let tok_cl = token.clone();
                        conns.spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req| {
                                handle_dav_http_request(req, dav_cl.clone(), tok_cl.clone(), read_only)
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, svc)
                                .await;
                        });
                    }
                }
            }
            conns.abort_all();
            while conns.join_next().await.is_some() {}
        });

        Ok(WebDavServerHandle {
            local_addr,
            shutdown_tx,
            task,
        })
    }
}

/// Running `WebDAV` server handle.
#[derive(Debug)]
pub struct WebDavServerHandle {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl WebDavServerHandle {
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub async fn shutdown(self) -> Result<(), NetError> {
        let _ = self.shutdown_tx.send(true);
        self.task
            .await
            .map_err(|e| NetError::Connection(format!("webdav server task join error: {e}")))
    }
}

// ============================================================================
// SFTP server (russh 0.65 + russh-sftp 4.0)
// ============================================================================

fn generate_ed25519_host_key() -> PrivateKey {
    let mut seed = [0u8; 32];
    seed[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    seed[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    let kp = Ed25519Keypair::from_seed(&seed);
    PrivateKey::from(kp)
}

fn map_io_to_sftp(err: &io::Error) -> SftpStatus {
    match err.kind() {
        io::ErrorKind::NotFound => SftpStatus::NoSuchFile,
        io::ErrorKind::PermissionDenied => SftpStatus::PermissionDenied,
        _ => SftpStatus::Failure,
    }
}

fn map_sandbox_to_sftp(err: &SandboxError) -> SftpStatus {
    match err {
        SandboxError::Unsafe(_) | SandboxError::ReadOnly => SftpStatus::PermissionDenied,
        SandboxError::Io(e) => map_io_to_sftp(e),
        SandboxError::Trash(_) => SftpStatus::Failure,
    }
}

fn sftp_rel_path(raw: &str) -> Result<String, SftpStatus> {
    let text = raw;
    if matches!(text, "" | "/" | "." | "/.") {
        return Ok(String::new());
    }
    if text.contains(['\0', '\\', ':']) {
        return Err(SftpStatus::PermissionDenied);
    }
    let trimmed = text.strip_prefix('/').unwrap_or(text);
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if trimmed.is_empty() || trimmed.ends_with(PART_SUFFIX) {
        return Err(SftpStatus::PermissionDenied);
    }
    Ok(trimmed.to_string())
}

fn sftp_status_ok(id: u32) -> Status {
    Status {
        id,
        status_code: SftpStatus::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

struct OpenSftpFile {
    file: tokio::fs::File,
    writable: bool,
    append: bool,
}

struct SandboxSftpSession {
    root: SharedRoot,
    next_handle: u64,
    files: HashMap<Vec<u8>, OpenSftpFile>,
    dirs: HashMap<Vec<u8>, VecDeque<SftpFile>>,
}

impl SandboxSftpSession {
    fn new(root: SharedRoot) -> Self {
        Self {
            root,
            next_handle: 1,
            files: HashMap::new(),
            dirs: HashMap::new(),
        }
    }

    fn alloc_handle(&mut self) -> Vec<u8> {
        let id = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        id.to_be_bytes().to_vec()
    }

    async fn open_file_entry(
        &self,
        filename: &SftpString,
        pflags: OpenFlags,
    ) -> Result<OpenSftpFile, SftpStatus> {
        let rel = sftp_rel_path(filename)?;
        if rel.is_empty() {
            return Err(SftpStatus::PermissionDenied);
        }
        let mutating = pflags.intersects(
            OpenFlags::WRITE
                | OpenFlags::APPEND
                | OpenFlags::CREATE
                | OpenFlags::TRUNCATE
                | OpenFlags::EXCLUDE,
        );
        if mutating {
            self.root
                .ensure_writable()
                .map_err(|e| map_sandbox_to_sftp(&e))?;
        }
        let path = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        if let Ok(meta) = tokio::fs::symlink_metadata(&path).await
            && (meta.file_type().is_symlink() || meta.is_dir())
        {
            return Err(SftpStatus::PermissionDenied);
        }

        let append = pflags.contains(OpenFlags::APPEND);
        let writable = mutating;
        let mut oo = tokio::fs::OpenOptions::new();
        oo.read(pflags.contains(OpenFlags::READ) || !writable);
        if writable && !append {
            oo.write(true);
        }
        if append {
            oo.append(true);
        }
        if pflags.contains(OpenFlags::CREATE) {
            if pflags.contains(OpenFlags::EXCLUDE) {
                oo.create_new(true);
            } else {
                oo.create(true);
            }
        }
        if pflags.contains(OpenFlags::TRUNCATE) {
            oo.truncate(true);
        }
        let file = oo.open(&path).await.map_err(|e| map_io_to_sftp(&e))?;
        Ok(OpenSftpFile {
            file,
            writable,
            append,
        })
    }

    async fn collect_dir(&self, path: &SftpString) -> Result<VecDeque<SftpFile>, SftpStatus> {
        let rel = sftp_rel_path(path)?;
        let dir_path = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let dir_meta = tokio::fs::symlink_metadata(&dir_path)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() {
            return Err(SftpStatus::PermissionDenied);
        }
        let mut rd = tokio::fs::read_dir(&dir_path)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        let mut entries = VecDeque::new();
        while let Some(entry) = rd.next_entry().await.map_err(|e| map_io_to_sftp(&e))? {
            let ft = entry.file_type().await.map_err(|e| map_io_to_sftp(&e))?;
            if ft.is_symlink() {
                continue;
            }
            let os_name = entry.file_name();
            let Some(name_str) = os_name.to_str() else {
                continue;
            };
            if name_str.ends_with(PART_SUFFIX) {
                continue;
            }
            let child_rel = if rel.is_empty() {
                name_str.to_string()
            } else {
                format!("{rel}/{name_str}")
            };
            let Ok(resolved) = self.root.resolve(&child_rel) else {
                continue;
            };
            let meta = tokio::fs::symlink_metadata(&resolved)
                .await
                .map_err(|e| map_io_to_sftp(&e))?;
            if meta.file_type().is_symlink() {
                continue;
            }
            entries.push_back(SftpFile::new(name_str, FileAttributes::from(&meta)));
        }
        Ok(entries)
    }

    async fn stat_sftp(&self, path: &SftpString) -> Result<FileAttributes, SftpStatus> {
        let rel = sftp_rel_path(path)?;
        let resolved = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let meta = tokio::fs::symlink_metadata(&resolved)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        if meta.file_type().is_symlink() {
            return Err(SftpStatus::PermissionDenied);
        }
        Ok(FileAttributes::from(&meta))
    }

    async fn trash_sftp_entry(
        &self,
        path: &SftpString,
        expect_dir: bool,
    ) -> Result<(), SftpStatus> {
        self.root
            .ensure_writable()
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let rel = sftp_rel_path(path)?;
        if rel.is_empty() {
            return Err(SftpStatus::PermissionDenied);
        }
        let resolved = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let meta = tokio::fs::symlink_metadata(&resolved)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        if meta.is_dir() != expect_dir {
            return Err(SftpStatus::PermissionDenied);
        }
        trash_relative(self.root.clone(), rel)
            .await
            .map_err(|e| map_sandbox_to_sftp(&e))
    }
}

impl russh_sftp::server::Handler for SandboxSftpSession {
    type Error = SftpStatus;

    fn unimplemented(&self) -> Self::Error {
        SftpStatus::OpUnsupported
    }

    fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> impl std::future::Future<Output = Result<Version, Self::Error>> + Send {
        std::future::ready(Ok(Version::new()))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<SftpHandlePacket, Self::Error> {
        let entry = self.open_file_entry(&filename, pflags).await?;
        let handle = self.alloc_handle();
        self.files.insert(handle.clone(), entry);
        Ok(SftpHandlePacket {
            id,
            handle: SftpHandle::from(handle),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        if let Some(mut open_file) = self.files.remove(handle.as_bytes()) {
            let _ = open_file.file.flush().await;
            return Ok(sftp_status_ok(id));
        }
        if self.dirs.remove(handle.as_bytes()).is_some() {
            return Ok(sftp_status_ok(id));
        }
        Err(SftpStatus::Failure)
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let Some(entry) = self.files.get_mut(handle.as_bytes()) else {
            return Err(SftpStatus::Failure);
        };
        entry
            .file
            .seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        let cap = usize::try_from(len)
            .unwrap_or(MAX_SFTP_READ_CHUNK)
            .min(MAX_SFTP_READ_CHUNK);
        let mut buf = vec![0u8; cap];
        let n = entry
            .file
            .read(&mut buf)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        if n == 0 && cap > 0 {
            return Err(SftpStatus::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        self.root
            .ensure_writable()
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let Some(entry) = self.files.get_mut(handle.as_bytes()) else {
            return Err(SftpStatus::Failure);
        };
        if !entry.writable {
            return Err(SftpStatus::PermissionDenied);
        }
        if !entry.append {
            entry
                .file
                .seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| map_io_to_sftp(&e))?;
        }
        entry
            .file
            .write_all(&data)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        entry.file.flush().await.map_err(|e| map_io_to_sftp(&e))?;
        Ok(sftp_status_ok(id))
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let attrs = self.stat_sftp(&path).await?;
        Ok(Attrs { id, attrs })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let attrs = self.stat_sftp(&path).await?;
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let Some(entry) = self.files.get(handle.as_bytes()) else {
            return Err(SftpStatus::Failure);
        };
        let meta = entry
            .file
            .metadata()
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }

    async fn opendir(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> Result<SftpHandlePacket, Self::Error> {
        let entries = self.collect_dir(&path).await?;
        let handle = self.alloc_handle();
        self.dirs.insert(handle.clone(), entries);
        Ok(SftpHandlePacket {
            id,
            handle: SftpHandle::from(handle),
        })
    }

    fn readdir(
        &mut self,
        id: u32,
        handle: SftpHandle,
    ) -> impl std::future::Future<Output = Result<Name, Self::Error>> + Send {
        let res = match self.dirs.get_mut(handle.as_bytes()) {
            None => Err(SftpStatus::Failure),
            Some(queue) if queue.is_empty() => Err(SftpStatus::Eof),
            Some(queue) => Ok(Name {
                id,
                files: queue.drain(..).collect(),
            }),
        };
        std::future::ready(res)
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        self.trash_sftp_entry(&filename, false).await?;
        Ok(sftp_status_ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        self.trash_sftp_entry(&path, true).await?;
        Ok(sftp_status_ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.root
            .ensure_writable()
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let rel = sftp_rel_path(&path)?;
        if rel.is_empty() {
            return Err(SftpStatus::Failure);
        }
        let resolved = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        tokio::fs::create_dir(&resolved)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        Ok(sftp_status_ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        self.root
            .ensure_writable()
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let old_rel = sftp_rel_path(&oldpath)?;
        let new_rel = sftp_rel_path(&newpath)?;
        if old_rel.is_empty() || new_rel.is_empty() {
            return Err(SftpStatus::PermissionDenied);
        }
        let old_resolved = self
            .root
            .resolve(&old_rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let new_resolved = self
            .root
            .resolve(&new_rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        tokio::fs::symlink_metadata(&old_resolved)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        if tokio::fs::symlink_metadata(&new_resolved).await.is_ok() {
            trash_relative(self.root.clone(), new_rel)
                .await
                .map_err(|e| map_sandbox_to_sftp(&e))?;
        }
        tokio::fs::rename(&old_resolved, &new_resolved)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        Ok(sftp_status_ok(id))
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let rel = sftp_rel_path(&path)?;
        let resolved = self
            .root
            .resolve(&rel)
            .map_err(|e| map_sandbox_to_sftp(&e))?;
        let meta = tokio::fs::symlink_metadata(&resolved)
            .await
            .map_err(|e| map_io_to_sftp(&e))?;
        let canonical = if rel.is_empty() {
            "/".to_string()
        } else {
            format!("/{rel}")
        };
        Ok(Name {
            id,
            files: vec![SftpFile::new(canonical, FileAttributes::from(&meta))],
        })
    }
}

struct SshClientHandler {
    root: SharedRoot,
    token: MountToken,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl russh::server::Handler for SshClientHandler {
    type Error = russh::Error;

    fn auth_none(
        &mut self,
        _user: &str,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> + Send {
        std::future::ready(Ok(Auth::reject()))
    }

    fn auth_password(
        &mut self,
        _user: &str,
        password: &str,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> + Send {
        let res = if self.token.verify(password) {
            Auth::Accept
        } else {
            Auth::reject()
        };
        std::future::ready(Ok(res))
    }

    fn auth_publickey_offered(
        &mut self,
        _user: &str,
        _offer: russh::server::PublicKeyOffer<'_>,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> + Send {
        std::future::ready(Ok(Auth::reject()))
    }

    fn auth_publickey(
        &mut self,
        _user: &str,
        _key: russh::server::VerifiedPublicKey<'_>,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> + Send {
        std::future::ready(Ok(Auth::reject()))
    }

    fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _user: &str,
        _submethods: &str,
        _response: Option<russh::server::Response<'a>>,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> + Send {
        std::future::ready(Ok(Auth::reject()))
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut SshSessionHandle,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut SshSessionHandle,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send {
        let _ = session.close(channel);
        std::future::ready(Ok(()))
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut SshSessionHandle,
    ) -> Result<(), Self::Error> {
        if name == "sftp"
            && let Some(channel) = self.channels.remove(&channel_id)
        {
            session.channel_success(channel_id)?;
            russh_sftp::server::run(
                channel.into_stream(),
                SandboxSftpSession::new(self.root.clone()),
            )
            .await;
            return Ok(());
        }
        session.channel_failure(channel_id)?;
        Ok(())
    }
}

/// Loopback/LAN SSH `SFTP` v3 server.
pub struct SftpServer;

impl SftpServer {
    pub async fn start(config: MountServerConfig) -> Result<SftpServerHandle, NetError> {
        ensure_private_bind(config.bind)?;
        let listener = TcpListener::bind(SocketAddr::new(config.bind, config.port)).await?;
        let local_addr = listener.local_addr()?;

        let host_key = generate_ed25519_host_key();
        let host_key_public: SshPublicKey = host_key.public_key().clone();
        let host_key_fingerprint = host_key_public.fingerprint(HashAlg::Sha256).to_string();

        let ssh_cfg = Arc::new(russh::server::Config {
            methods: MethodSet::from(&[MethodKind::Password][..]),
            auth_rejection_time: Duration::from_millis(50),
            auth_rejection_time_initial: Some(Duration::from_millis(0)),
            keys: vec![host_key],
            ..russh::server::Config::default()
        });

        let root = config.root;
        let token = config.token;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut sessions = JoinSet::new();
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, peer_addr)) = accepted else {
                            continue;
                        };
                        if !is_private_or_tailscale_ip(peer_addr.ip()) {
                            continue;
                        }
                        let cfg_cl = Arc::clone(&ssh_cfg);
                        let handler = SshClientHandler {
                            root: root.clone(),
                            token: token.clone(),
                            channels: HashMap::new(),
                        };
                        let mut sess_rx = shutdown_rx.clone();
                        sessions.spawn(async move {
                            let Ok(running) = russh::server::run_stream(cfg_cl, stream, handler).await else {
                                return;
                            };
                            let handle = running.handle();
                            tokio::select! {
                                _ = running => {}
                                _ = sess_rx.changed() => {
                                    let _ = handle
                                        .disconnect(Disconnect::ByApplication, String::new(), String::new())
                                        .await;
                                }
                            }
                        });
                    }
                }
            }
            sessions.abort_all();
            while sessions.join_next().await.is_some() {}
        });

        Ok(SftpServerHandle {
            local_addr,
            host_key_fingerprint,
            host_key_public,
            shutdown_tx,
            task,
        })
    }
}

/// Running `SFTP` server handle.
#[derive(Debug)]
pub struct SftpServerHandle {
    local_addr: SocketAddr,
    host_key_fingerprint: String,
    host_key_public: PublicKey,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl SftpServerHandle {
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[must_use]
    pub fn host_key_fingerprint(&self) -> &str {
        &self.host_key_fingerprint
    }

    #[must_use]
    pub const fn host_key_public(&self) -> &PublicKey {
        &self.host_key_public
    }

    pub async fn shutdown(self) -> Result<(), NetError> {
        let _ = self.shutdown_tx.send(true);
        self.task
            .await
            .map_err(|e| NetError::Connection(format!("sftp server task join error: {e}")))
    }
}
