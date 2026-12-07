//! Sandboxed user-space `SMB 2.1` / `3.0` server over TCP backed by [`SharedRoot`] and `move_to_trash`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_platform::shared_root::{SandboxError, SharedRoot};
use konnext_proto::phase4::SmbShareOffer;
use konnext_proto::screen::MAX_NAME_BYTES;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use crate::error::NetError;
use crate::mount_servers::MountToken;
use crate::net_guard::is_private_or_tailscale_ip;

pub const DEFAULT_SMB_PORT: u16 = 4450;
pub const MAX_SMB_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_SMB_IO_BYTES: usize = 512 * 1024;
pub const SMB2_PROTOCOL_ID: [u8; 4] = [0xFE, b'S', b'M', b'B'];
pub const SMB2_HEADER_LEN: usize = 64;

const PART_SUFFIX: &str = ".konnext.part";

pub const SMB2_CMD_NEGOTIATE: u16 = 0x0000;
pub const SMB2_CMD_SESSION_SETUP: u16 = 0x0001;
pub const SMB2_CMD_LOGOFF: u16 = 0x0002;
pub const SMB2_CMD_TREE_CONNECT: u16 = 0x0003;
pub const SMB2_CMD_TREE_DISCONNECT: u16 = 0x0004;
pub const SMB2_CMD_CREATE: u16 = 0x0005;
pub const SMB2_CMD_CLOSE: u16 = 0x0006;
pub const SMB2_CMD_READ: u16 = 0x0008;
pub const SMB2_CMD_WRITE: u16 = 0x0009;
pub const SMB2_CMD_ECHO: u16 = 0x000D;
pub const SMB2_CMD_QUERY_DIRECTORY: u16 = 0x000E;
pub const SMB2_CMD_QUERY_INFO: u16 = 0x0010;
pub const SMB2_CMD_SET_INFO: u16 = 0x0011;

pub const STATUS_SUCCESS: u32 = 0x0000_0000;
pub const STATUS_NO_MORE_FILES: u32 = 0x8000_0006;
pub const STATUS_MORE_PROCESSING_REQUIRED: u32 = 0xC000_0016;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;
pub const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
pub const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
pub const STATUS_NO_SUCH_FILE: u32 = 0xC000_000F;
pub const STATUS_END_OF_FILE: u32 = 0xC000_0011;
pub const STATUS_ACCESS_DENIED: u32 = 0xC000_0022;
pub const STATUS_OBJECT_NAME_INVALID: u32 = 0xC000_0033;
pub const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
pub const STATUS_OBJECT_NAME_COLLISION: u32 = 0xC000_0035;
pub const STATUS_LOGON_FAILURE: u32 = 0xC000_006D;
pub const STATUS_FILE_IS_A_DIRECTORY: u32 = 0xC000_00BA;
pub const STATUS_NOT_SUPPORTED: u32 = 0xC000_00BB;
pub const STATUS_BAD_NETWORK_NAME: u32 = 0xC000_00CC;
pub const STATUS_NOT_A_DIRECTORY: u32 = 0xC000_0103;
pub const STATUS_USER_SESSION_DELETED: u32 = 0xC000_0203;

const SMB2_FLAGS_SERVER_TO_REDIR: u32 = 0x0000_0001;
const SMB2_FLAGS_RELATED_OPERATIONS: u32 = 0x0000_0004;

const SIMPLE_AUTH_PREFIX: &[u8] = b"KONNEXT-AUTH-V1\0";
const NTLMSSP_SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

/// `SMB2` `CREATE` disposition values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum CreateDisposition {
    Supersede = 0,
    Open = 1,
    Create = 2,
    OpenIf = 3,
    Overwrite = 4,
    OverwriteIf = 5,
}

impl CreateDisposition {
    const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Supersede),
            1 => Some(Self::Open),
            2 => Some(Self::Create),
            3 => Some(Self::OpenIf),
            4 => Some(Self::Overwrite),
            5 => Some(Self::OverwriteIf),
            _ => None,
        }
    }
}

/// `SMB2` `CREATE` option bitmasks.
pub struct CreateOptions;

impl CreateOptions {
    pub const DIRECTORY_FILE: u32 = 0x0000_0001;
    pub const NON_DIRECTORY_FILE: u32 = 0x0000_0040;
    pub const DELETE_ON_CLOSE: u32 = 0x0000_1000;
}

const WRITE_ACCESS_MASK: u32 = 0x0000_0002 // FILE_WRITE_DATA
    | 0x0000_0004 // FILE_APPEND_DATA
    | 0x0000_0010 // FILE_WRITE_EA
    | 0x0000_0080 // FILE_WRITE_ATTRIBUTES
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x4000_0000 // GENERIC_WRITE
    | 0x1000_0000; // GENERIC_ALL

/// Configuration for [`SmbServer`].
#[derive(Debug, Clone)]
pub struct SmbServerConfig {
    pub root: SharedRoot,
    pub share_name: String,
    pub username: String,
    pub token: MountToken,
    pub bind: IpAddr,
    pub port: u16,
}

impl SmbServerConfig {
    /// Construct configuration with ephemeral port `0`.
    #[must_use]
    pub fn new(
        root: SharedRoot,
        share_name: impl Into<String>,
        username: impl Into<String>,
        token: MountToken,
        bind: IpAddr,
    ) -> Self {
        Self {
            root,
            share_name: share_name.into(),
            username: username.into(),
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

    /// Validate bind IP, share name, and username.
    pub fn validate(&self) -> Result<(), NetError> {
        if !is_private_or_tailscale_ip(self.bind) {
            return Err(NetError::AddressBlocked(self.bind));
        }
        if self.share_name.is_empty()
            || self.share_name.len() > MAX_NAME_BYTES
            || self.share_name == "."
            || self.share_name == ".."
            || self.share_name.contains(['/', '\\', '\0', ':'])
            || self.share_name.chars().any(char::is_control)
        {
            return Err(NetError::UnsafePath(format!(
                "invalid SMB share name '{}'",
                self.share_name
            )));
        }
        if self.username.is_empty()
            || self.username.len() > MAX_NAME_BYTES
            || self.username.chars().any(char::is_control)
        {
            return Err(NetError::Authentication(
                "SMB username must be non-empty without control characters".into(),
            ));
        }
        Ok(())
    }
}

/// Encode an `SMB2` header + body into a `NetBIOS` session frame (`4-byte length + payload`).
pub fn encode_netbios_smb2_frame(
    header: &[u8; SMB2_HEADER_LEN],
    body: &[u8],
) -> Result<Vec<u8>, NetError> {
    let payload_len = SMB2_HEADER_LEN + body.len();
    if payload_len > MAX_SMB_FRAME_BYTES {
        return Err(NetError::Connection(
            "SMB2 frame exceeds 1 MiB maximum size".into(),
        ));
    }
    let len_u32 = u32::try_from(payload_len)
        .map_err(|_| NetError::Connection("SMB2 frame length overflow".into()))?;
    let be = len_u32.to_be_bytes();
    let mut out = Vec::with_capacity(4 + payload_len);
    out.push(0x00);
    out.extend_from_slice(&be[1..4]);
    out.extend_from_slice(header);
    out.extend_from_slice(body);
    Ok(out)
}

/// Write a pre-framed `NetBIOS` + `SMB2` buffer to an async writer.
pub async fn write_netbios_smb2_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    netbios_frame: &[u8],
) -> Result<(), NetError> {
    if netbios_frame.len() < 4 + SMB2_HEADER_LEN || netbios_frame.len() > 4 + MAX_SMB_FRAME_BYTES {
        return Err(NetError::Connection(
            "invalid SMB2 NetBIOS frame size".into(),
        ));
    }
    writer.write_all(netbios_frame).await?;
    writer.flush().await?;
    Ok(())
}

/// Read one `NetBIOS`-framed `SMB` packet (`<= 1 MiB`), skipping `NetBIOS` keepalives (`0x85`).
pub async fn read_netbios_smb2_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Vec<u8>, NetError> {
    loop {
        let mut nb = [0u8; 4];
        reader.read_exact(&mut nb).await?;
        if nb[0] == 0x85 {
            continue;
        }
        if nb[0] != 0x00 {
            return Err(NetError::Connection(format!(
                "unsupported NetBIOS session message type {:#04x}",
                nb[0]
            )));
        }
        let len = usize::try_from(u32::from_be_bytes([0, nb[1], nb[2], nb[3]]))
            .map_err(|_| NetError::Connection("invalid NetBIOS frame length".into()))?;
        if len < 35 {
            return Err(NetError::Connection("SMB NetBIOS frame too small".into()));
        }
        if len > MAX_SMB_FRAME_BYTES {
            return Err(NetError::Connection(
                "SMB NetBIOS frame exceeds 1 MiB bound".into(),
            ));
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await?;
        return Ok(buf);
    }
}

/// Build a simple authenticated `KONNEXT-AUTH-V1` security blob for `SESSION_SETUP`.
#[must_use]
pub fn build_simple_auth_blob(username: &str, secret: &str) -> Vec<u8> {
    let user_b = username.as_bytes();
    let sec_b = secret.as_bytes();
    let u_len = u16::try_from(user_b.len()).unwrap_or(u16::MAX);
    let s_len = u16::try_from(sec_b.len()).unwrap_or(u16::MAX);
    let mut out = Vec::with_capacity(SIMPLE_AUTH_PREFIX.len() + 4 + user_b.len() + sec_b.len());
    out.extend_from_slice(SIMPLE_AUTH_PREFIX);
    out.extend_from_slice(&u_len.to_le_bytes());
    out.extend_from_slice(&user_b[..usize::from(u_len)]);
    out.extend_from_slice(&s_len.to_le_bytes());
    out.extend_from_slice(&sec_b[..usize::from(s_len)]);
    out
}

/// Build a standard `NTLMSSP` Type 1 `NEGOTIATE_MESSAGE`.
#[must_use]
pub fn build_ntlmssp_negotiate() -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(NTLMSSP_SIGNATURE);
    out.extend_from_slice(&1u32.to_le_bytes()); // NEGOTIATE_MESSAGE
    out.extend_from_slice(&0x0002_8233u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // empty domain + workstation fields
    out
}

/// Build an `NTLMSSP` Type 3 `AUTHENTICATE_MESSAGE` carrying `username` (`UTF-16LE`) and `secret_bytes`.
#[must_use]
pub fn build_ntlmssp_authenticate(username: &str, secret_bytes: &[u8]) -> Vec<u8> {
    let user_u16 = encode_utf16le(username);
    let base_off = 64u32;
    let nt_off = base_off;
    let nt_len = u16::try_from(secret_bytes.len()).unwrap_or(u16::MAX);
    let user_off = nt_off + u32::from(nt_len);
    let user_len = u16::try_from(user_u16.len()).unwrap_or(u16::MAX);

    let mut out = Vec::with_capacity(64 + usize::from(nt_len) + usize::from(user_len));
    out.extend_from_slice(NTLMSSP_SIGNATURE);
    out.extend_from_slice(&3u32.to_le_bytes()); // AUTHENTICATE_MESSAGE
    // LmChallengeResponse (8 bytes)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&base_off.to_le_bytes());
    // NtChallengeResponse (8 bytes)
    out.extend_from_slice(&nt_len.to_le_bytes());
    out.extend_from_slice(&nt_len.to_le_bytes());
    out.extend_from_slice(&nt_off.to_le_bytes());
    // DomainName (8 bytes)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&base_off.to_le_bytes());
    // UserName (8 bytes)
    out.extend_from_slice(&user_len.to_le_bytes());
    out.extend_from_slice(&user_len.to_le_bytes());
    out.extend_from_slice(&user_off.to_le_bytes());
    // Workstation (8 bytes)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&base_off.to_le_bytes());
    // EncryptedRandomSessionKey (8 bytes)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&base_off.to_le_bytes());
    // NegotiateFlags (4 bytes)
    out.extend_from_slice(&0x0002_8233u32.to_le_bytes());

    out.extend_from_slice(&secret_bytes[..usize::from(nt_len)]);
    out.extend_from_slice(&user_u16[..usize::from(user_len)]);
    out
}

/// Async user-space `SMB 2.1` / `3.0` server.
pub struct SmbServer;

impl SmbServer {
    /// Start an `SMB 2.1`/`3.0` server bound to a private/loopback IP over [`SharedRoot`].
    pub async fn start(config: SmbServerConfig) -> Result<SmbServerHandle, NetError> {
        config.validate()?;
        let listener = TcpListener::bind(SocketAddr::new(config.bind, config.port)).await?;
        let local_addr = listener.local_addr()?;
        let offer_id = Uuid::new_v4();
        let read_only = config.root.read_only();
        let share_name = config.share_name;
        let username = config.username;
        let token = config.token;
        let token_hash = token.hash();
        let root = config.root;
        let server_guid = *Uuid::new_v4().as_bytes();

        let ctx = Arc::new(ServerContext {
            root,
            share_name: share_name.clone(),
            username: username.clone(),
            token,
            server_guid,
            start_filetime: current_filetime(),
        });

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
                        let c = Arc::clone(&ctx);
                        let rx = shutdown_rx.clone();
                        conns.spawn(handle_smb_connection(c, stream, rx));
                    }
                }
            }
            conns.abort_all();
            while conns.join_next().await.is_some() {}
        });

        Ok(SmbServerHandle {
            offer_id,
            local_addr,
            share_name,
            username,
            read_only,
            token_hash,
            shutdown_tx,
            task,
        })
    }
}

/// Running handle for [`SmbServer`].
pub struct SmbServerHandle {
    offer_id: Uuid,
    local_addr: SocketAddr,
    share_name: String,
    username: String,
    read_only: bool,
    token_hash: [u8; 32],
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl fmt::Debug for SmbServerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmbServerHandle")
            .field("offer_id", &self.offer_id)
            .field("local_addr", &self.local_addr)
            .field("share_name", &self.share_name)
            .field("username", &self.username)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

impl SmbServerHandle {
    #[must_use]
    pub const fn offer_id(&self) -> Uuid {
        self.offer_id
    }

    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[must_use]
    pub fn share_name(&self) -> &str {
        &self.share_name
    }

    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    #[must_use]
    pub const fn read_only(&self) -> bool {
        self.read_only
    }

    /// Build a protocol [`SmbShareOffer`] carrying only `auth_token_hash` (never raw secret).
    #[must_use]
    pub fn offer(&self) -> SmbShareOffer {
        SmbShareOffer {
            offer_id: self.offer_id,
            share_name: self.share_name.clone(),
            port: self.local_addr.port(),
            username: self.username.clone(),
            read_only: self.read_only,
            active: true,
            auth_token_hash: self.token_hash,
        }
    }

    pub async fn shutdown(self) -> Result<(), NetError> {
        let _ = self.shutdown_tx.send(true);
        self.task
            .await
            .map_err(|e| NetError::Connection(format!("SMB server task join error: {e}")))
    }
}

struct ServerContext {
    root: SharedRoot,
    share_name: String,
    username: String,
    token: MountToken,
    server_guid: [u8; 16],
    start_filetime: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FileId {
    persistent: u64,
    volatile: u64,
}

impl FileId {
    fn from_slice(bytes: &[u8]) -> Self {
        let persistent = u64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]));
        let volatile = u64::from_le_bytes(bytes[8..16].try_into().unwrap_or([0; 8]));
        Self {
            persistent,
            volatile,
        }
    }

    fn to_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..8].copy_from_slice(&self.persistent.to_le_bytes());
        out[8..16].copy_from_slice(&self.volatile.to_le_bytes());
        out
    }

    const fn is_wildcard(self) -> bool {
        self.persistent == u64::MAX && self.volatile == u64::MAX
    }
}

enum OpenTarget {
    File(tokio::fs::File),
    Dir {
        exhausted: bool,
        pending: Vec<(String, OpenHandleMeta)>,
    },
}

impl OpenTarget {
    const fn empty_dir() -> Self {
        Self::Dir {
            exhausted: false,
            pending: Vec::new(),
        }
    }

    const fn is_dir(&self) -> bool {
        matches!(self, Self::Dir { .. })
    }
}

struct OpenHandle {
    session_id: u64,
    tree_id: u32,
    rel_path: String,
    abs_path: PathBuf,
    target: OpenTarget,
    writable: bool,
    delete_on_close: bool,
}

struct SessionState {
    authenticated: bool,
    ntlm_challenge: Option<[u8; 8]>,
    trees: HashMap<u32, String>,
}

struct ConnectionState {
    ctx: Arc<ServerContext>,
    next_session_id: u64,
    next_tree_id: u32,
    next_file_id: u64,
    sessions: HashMap<u64, SessionState>,
    handles: HashMap<FileId, OpenHandle>,
}

impl ConnectionState {
    fn new(ctx: Arc<ServerContext>) -> Self {
        Self {
            ctx,
            next_session_id: 1,
            next_tree_id: 1,
            next_file_id: 1,
            sessions: HashMap::new(),
            handles: HashMap::new(),
        }
    }

    fn alloc_session_id(&mut self) -> u64 {
        let id = self.next_session_id;
        self.next_session_id = self.next_session_id.wrapping_add(1).max(1);
        id
    }

    fn alloc_tree_id(&mut self) -> u32 {
        let id = self.next_tree_id;
        self.next_tree_id = self.next_tree_id.wrapping_add(1).max(1);
        id
    }

    fn alloc_file_id(&mut self) -> FileId {
        let id = self.next_file_id;
        self.next_file_id = self.next_file_id.wrapping_add(1).max(1);
        FileId {
            persistent: id,
            volatile: id ^ 0x4B4E_5854_534D_4232,
        }
    }

    async fn close_handle(&mut self, file_id: FileId) -> Result<(OpenHandleMeta, u32), u32> {
        let Some(handle) = self.handles.remove(&file_id) else {
            return Err(STATUS_INVALID_HANDLE);
        };
        let is_dir = handle.target.is_dir();
        if let OpenTarget::File(mut f) = handle.target {
            let _ = f.flush().await;
            drop(f);
        }
        let meta = tokio::fs::symlink_metadata(&handle.abs_path)
            .await
            .map_or_else(
                |_| OpenHandleMeta::empty(is_dir),
                |m| OpenHandleMeta::from_std(&m),
            );
        if handle.delete_on_close && !handle.rel_path.is_empty() {
            if self.ctx.root.ensure_writable().is_err() {
                return Err(STATUS_ACCESS_DENIED);
            }
            if trash_relative(self.ctx.root.clone(), handle.rel_path)
                .await
                .is_err()
            {
                return Err(STATUS_ACCESS_DENIED);
            }
        }
        Ok((meta, STATUS_SUCCESS))
    }

    async fn close_handles_for_tree(&mut self, session_id: u64, tree_id: u32) {
        let ids: Vec<FileId> = self
            .handles
            .iter()
            .filter_map(|(&fid, h)| {
                (h.session_id == session_id && h.tree_id == tree_id).then_some(fid)
            })
            .collect();
        for fid in ids {
            let _ = self.close_handle(fid).await;
        }
    }

    async fn close_handles_for_session(&mut self, session_id: u64) {
        let ids: Vec<FileId> = self
            .handles
            .iter()
            .filter_map(|(&fid, h)| (h.session_id == session_id).then_some(fid))
            .collect();
        for fid in ids {
            let _ = self.close_handle(fid).await;
        }
    }

    async fn cleanup_all(&mut self) {
        let ids: Vec<FileId> = self.handles.keys().copied().collect();
        for fid in ids {
            let _ = self.close_handle(fid).await;
        }
        self.sessions.clear();
    }
}

async fn handle_smb_connection(
    ctx: Arc<ServerContext>,
    mut stream: TcpStream,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut state = ConnectionState::new(ctx);

    loop {
        let frame = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = read_netbios_smb2_frame(&mut stream) => {
                match res {
                    Ok(frame) => frame,
                    Err(_) => break,
                }
            }
        };

        let response = process_smb_packet(&mut state, &frame).await;
        if let Some(payload) = response
            && write_smb_netbios_payload(&mut stream, &payload)
                .await
                .is_err()
        {
            break;
        }
    }

    state.cleanup_all().await;
}

async fn write_smb_netbios_payload(stream: &mut TcpStream, payload: &[u8]) -> Result<(), NetError> {
    if payload.len() > MAX_SMB_FRAME_BYTES {
        return Err(NetError::Connection("SMB2 response exceeds 1 MiB".into()));
    }
    let len_u32 = u32::try_from(payload.len())
        .map_err(|_| NetError::Connection("SMB2 response length overflow".into()))?;
    let be = len_u32.to_be_bytes();
    let nb = [0x00, be[1], be[2], be[3]];
    stream.write_all(&nb).await?;
    stream.write_all(payload).await?;
    stream.flush().await?;
    Ok(())
}

async fn process_smb_packet(state: &mut ConnectionState, packet: &[u8]) -> Option<Vec<u8>> {
    if packet.len() >= 36 && &packet[0..4] == b"\xFFSMB" {
        if packet[4] == 0x72 && packet.windows(5).any(|w| w == b"SMB 2") {
            let body = build_negotiate_response_body(&state.ctx, 0x02FF);
            let mut hdr = [0u8; SMB2_HEADER_LEN];
            hdr[0..4].copy_from_slice(&SMB2_PROTOCOL_ID);
            hdr[4..6].copy_from_slice(&64u16.to_le_bytes());
            hdr[12..14].copy_from_slice(&SMB2_CMD_NEGOTIATE.to_le_bytes());
            hdr[14..16].copy_from_slice(&1u16.to_le_bytes());
            hdr[16..20].copy_from_slice(&SMB2_FLAGS_SERVER_TO_REDIR.to_le_bytes());
            let mut out = hdr.to_vec();
            out.extend_from_slice(&body);
            return Some(out);
        }
        return None;
    }

    let mut combined = Vec::new();
    let mut offset = 0usize;
    let mut compound = CompoundChain::default();

    while offset + SMB2_HEADER_LEN <= packet.len() {
        let cmd_slice = &packet[offset..];
        if cmd_slice[0..4] != SMB2_PROTOCOL_ID {
            break;
        }
        let next_command = usize::try_from(u32::from_le_bytes(
            cmd_slice[20..24].try_into().unwrap_or([0; 4]),
        ))
        .unwrap_or(0);
        let end = if next_command == 0 {
            packet.len()
        } else {
            let next_abs = offset.saturating_add(next_command);
            if next_command < SMB2_HEADER_LEN || next_abs > packet.len() {
                break;
            }
            next_abs
        };

        let single_slice = &packet[offset..end];
        let (mut resp, next_compound) = dispatch_single_smb2(state, single_slice, compound).await;
        compound = next_compound;

        if next_command != 0 {
            let padded_len = (resp.len() + 7) & !7;
            resp.resize(padded_len, 0);
            let next_u32 = u32::try_from(padded_len).unwrap_or(0);
            resp[20..24].copy_from_slice(&next_u32.to_le_bytes());
        }
        combined.extend_from_slice(&resp);

        if next_command == 0 {
            break;
        }
        offset += next_command;
    }

    (!combined.is_empty()).then_some(combined)
}

#[derive(Clone, Copy)]
struct ParsedSmb2Header {
    command: u16,
    credits: u16,
    flags: u32,
    message_id: u64,
    process_id: u32,
    tree_id: u32,
    session_id: u64,
}

impl ParsedSmb2Header {
    fn parse(pkt: &[u8]) -> Option<Self> {
        if pkt.len() < SMB2_HEADER_LEN || pkt[0..4] != SMB2_PROTOCOL_ID {
            return None;
        }
        Some(Self {
            command: u16::from_le_bytes([pkt[12], pkt[13]]),
            credits: u16::from_le_bytes([pkt[14], pkt[15]]).max(1),
            flags: u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]),
            message_id: u64::from_le_bytes(pkt[24..32].try_into().ok()?),
            process_id: u32::from_le_bytes([pkt[32], pkt[33], pkt[34], pkt[35]]),
            tree_id: u32::from_le_bytes([pkt[36], pkt[37], pkt[38], pkt[39]]),
            session_id: u64::from_le_bytes(pkt[40..48].try_into().ok()?),
        })
    }

    fn build_response(&self, status: u32, session_id: u64, tree_id: u32, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; SMB2_HEADER_LEN + body.len()];
        out[0..4].copy_from_slice(&SMB2_PROTOCOL_ID);
        out[4..6].copy_from_slice(&64u16.to_le_bytes());
        out[8..12].copy_from_slice(&status.to_le_bytes());
        out[12..14].copy_from_slice(&self.command.to_le_bytes());
        out[14..16].copy_from_slice(&self.credits.max(1).to_le_bytes());
        out[16..20].copy_from_slice(&SMB2_FLAGS_SERVER_TO_REDIR.to_le_bytes());
        out[24..32].copy_from_slice(&self.message_id.to_le_bytes());
        out[32..36].copy_from_slice(&self.process_id.to_le_bytes());
        out[36..40].copy_from_slice(&tree_id.to_le_bytes());
        out[40..48].copy_from_slice(&session_id.to_le_bytes());
        out[SMB2_HEADER_LEN..].copy_from_slice(body);
        out
    }

    fn build_error(&self, status: u32, session_id: u64, tree_id: u32) -> Vec<u8> {
        let body = [9u8, 0, 0, 0, 0, 0, 0, 0, 0];
        self.build_response(status, session_id, tree_id, &body)
    }
}

#[derive(Clone, Copy, Default)]
struct CompoundChain {
    session: u64,
    tree: u32,
    file: Option<FileId>,
}

async fn dispatch_single_smb2(
    state: &mut ConnectionState,
    pkt: &[u8],
    chain: CompoundChain,
) -> (Vec<u8>, CompoundChain) {
    let Some(hdr) = ParsedSmb2Header::parse(pkt) else {
        return (Vec::new(), chain);
    };
    let related = (hdr.flags & SMB2_FLAGS_RELATED_OPERATIONS) != 0;
    let sid = if related && hdr.session_id == 0 {
        chain.session
    } else {
        hdr.session_id
    };
    let tid = if related && hdr.tree_id == 0 {
        chain.tree
    } else {
        hdr.tree_id
    };
    let body = &pkt[SMB2_HEADER_LEN..];

    let mut next_chain = CompoundChain {
        session: sid,
        tree: tid,
        file: chain.file,
    };

    let resp = match hdr.command {
        SMB2_CMD_NEGOTIATE => handle_negotiate(&state.ctx, &hdr, body),
        SMB2_CMD_SESSION_SETUP => {
            let (resp, out_sid) = handle_session_setup(state, &hdr, pkt, sid);
            next_chain.session = out_sid;
            resp
        }
        SMB2_CMD_ECHO => hdr.build_response(STATUS_SUCCESS, sid, tid, &[4, 0, 0, 0]),
        SMB2_CMD_LOGOFF => {
            next_chain = CompoundChain::default();
            handle_logoff(state, &hdr, sid).await
        }
        SMB2_CMD_TREE_CONNECT => {
            let (resp, out_tid) = handle_tree_connect(state, &hdr, pkt, sid);
            next_chain.tree = out_tid;
            resp
        }
        SMB2_CMD_TREE_DISCONNECT => {
            next_chain.tree = 0;
            next_chain.file = None;
            handle_tree_disconnect(state, &hdr, sid, tid).await
        }
        SMB2_CMD_CREATE => {
            let (resp, out_fid) = handle_create(state, &hdr, pkt, sid, tid).await;
            next_chain.file = out_fid.or(chain.file);
            resp
        }
        SMB2_CMD_CLOSE => handle_close(state, &hdr, body, sid, tid, chain.file).await,
        SMB2_CMD_READ => handle_read(state, &hdr, body, sid, tid, chain.file).await,
        SMB2_CMD_WRITE => handle_write(state, &hdr, pkt, sid, tid, chain.file).await,
        SMB2_CMD_QUERY_DIRECTORY => {
            handle_query_directory(state, &hdr, pkt, sid, tid, chain.file).await
        }
        SMB2_CMD_QUERY_INFO => handle_query_info(state, &hdr, body, sid, tid, chain.file).await,
        SMB2_CMD_SET_INFO => handle_set_info(state, &hdr, pkt, sid, tid, chain.file).await,
        _ => hdr.build_error(STATUS_NOT_SUPPORTED, sid, tid),
    };
    (resp, next_chain)
}

fn require_auth_session(state: &ConnectionState, sid: u64) -> Result<&SessionState, u32> {
    match state.sessions.get(&sid) {
        Some(sess) if sess.authenticated => Ok(sess),
        Some(_) => Err(STATUS_ACCESS_DENIED),
        None => Err(STATUS_USER_SESSION_DELETED),
    }
}

fn require_tree(state: &ConnectionState, sid: u64, tid: u32) -> Result<(), u32> {
    let sess = require_auth_session(state, sid)?;
    if sess.trees.contains_key(&tid) {
        Ok(())
    } else {
        Err(STATUS_BAD_NETWORK_NAME)
    }
}

fn resolve_file_id(raw: &[u8], prev_fid: Option<FileId>) -> Result<FileId, u32> {
    if raw.len() < 16 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let fid = FileId::from_slice(&raw[..16]);
    if fid.is_wildcard() {
        prev_fid.ok_or(STATUS_INVALID_HANDLE)
    } else {
        Ok(fid)
    }
}

fn handle_negotiate(ctx: &ServerContext, hdr: &ParsedSmb2Header, body: &[u8]) -> Vec<u8> {
    if body.len() < 36 {
        return hdr.build_error(STATUS_INVALID_PARAMETER, hdr.session_id, hdr.tree_id);
    }
    let dialect_count = usize::from(u16::from_le_bytes([body[2], body[3]]));
    if dialect_count == 0 || 36 + dialect_count * 2 > body.len() {
        return hdr.build_error(STATUS_INVALID_PARAMETER, hdr.session_id, hdr.tree_id);
    }
    let mut dialects = Vec::with_capacity(dialect_count);
    for i in 0..dialect_count {
        let off = 36 + i * 2;
        dialects.push(u16::from_le_bytes([body[off], body[off + 1]]));
    }
    let chosen = [0x0300u16, 0x0210, 0x0202, 0x02FF]
        .into_iter()
        .find(|d| dialects.contains(d));
    let Some(dialect) = chosen else {
        return hdr.build_error(STATUS_NOT_SUPPORTED, hdr.session_id, hdr.tree_id);
    };
    let resp_body = build_negotiate_response_body(ctx, dialect);
    hdr.build_response(STATUS_SUCCESS, hdr.session_id, hdr.tree_id, &resp_body)
}

fn build_negotiate_response_body(ctx: &ServerContext, dialect: u16) -> Vec<u8> {
    // Minimal SPNEGO NegTokenInit advertising NTLMSSP OID (1.3.6.1.4.1.311.2.2.10).
    const SPNEGO_NTLMSSP: &[u8] = &[
        0x60, 0x26, 0x06, 0x06, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x02, 0xa0, 0x1c, 0x30, 0x1a, 0xa0,
        0x0e, 0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a,
        0xa3, 0x08, 0x30, 0x06, 0x06, 0x04, 0x2b, 0x06, 0x01, 0x02,
    ];
    let max_io = u32::try_from(MAX_SMB_IO_BYTES).unwrap_or(512 * 1024);
    let sec_len = u16::try_from(SPNEGO_NTLMSSP.len()).unwrap_or(0);

    let mut b = Vec::with_capacity(64 + SPNEGO_NTLMSSP.len());
    b.extend_from_slice(&65u16.to_le_bytes()); // StructureSize
    b.extend_from_slice(&0x0001u16.to_le_bytes()); // SecurityMode (signing enabled, not required)
    b.extend_from_slice(&dialect.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes()); // NegotiateContextCount/Reserved
    b.extend_from_slice(&ctx.server_guid);
    b.extend_from_slice(&0u32.to_le_bytes()); // Capabilities
    b.extend_from_slice(&max_io.to_le_bytes()); // MaxTransactSize
    b.extend_from_slice(&max_io.to_le_bytes()); // MaxReadSize
    b.extend_from_slice(&max_io.to_le_bytes()); // MaxWriteSize
    b.extend_from_slice(&current_filetime().to_le_bytes());
    b.extend_from_slice(&ctx.start_filetime.to_le_bytes());
    b.extend_from_slice(&128u16.to_le_bytes()); // SecurityBufferOffset (64 + 64)
    b.extend_from_slice(&sec_len.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes()); // Reserved2
    b.extend_from_slice(SPNEGO_NTLMSSP);
    b
}

fn ct_eq_username(expected: &str, candidate: &str) -> bool {
    let eh = *blake3::hash(expected.as_bytes()).as_bytes();
    let ch = *blake3::hash(candidate.as_bytes()).as_bytes();
    let hash_ok = eh.ct_eq(&ch);
    let len_ok = expected
        .len()
        .to_le_bytes()
        .ct_eq(&candidate.len().to_le_bytes());
    bool::from(hash_ok & len_ok)
}

fn handle_session_setup(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    pkt: &[u8],
    sid: u64,
) -> (Vec<u8>, u64) {
    let body = &pkt[SMB2_HEADER_LEN..];
    if body.len() < 24 {
        return (
            hdr.build_error(STATUS_INVALID_PARAMETER, sid, hdr.tree_id),
            sid,
        );
    }
    let sec_offset = usize::from(u16::from_le_bytes([body[12], body[13]]));
    let sec_len = usize::from(u16::from_le_bytes([body[14], body[15]]));
    if sec_len == 0 || sec_offset < SMB2_HEADER_LEN || sec_offset + sec_len > pkt.len() {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    }
    let sec_blob = &pkt[sec_offset..sec_offset + sec_len];

    if let Some(rest) = sec_blob.strip_prefix(SIMPLE_AUTH_PREFIX) {
        return handle_simple_session_setup(state, hdr, rest, sid);
    }
    handle_ntlmssp_session_setup(state, hdr, sec_blob, sid)
}

fn handle_simple_session_setup(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    rest: &[u8],
    sid: u64,
) -> (Vec<u8>, u64) {
    if rest.len() < 4 {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    }
    let ulen = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
    if 2 + ulen + 2 > rest.len() {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    }
    let Ok(user) = std::str::from_utf8(&rest[2..2 + ulen]) else {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    };
    let slen = usize::from(u16::from_le_bytes([rest[2 + ulen], rest[3 + ulen]]));
    if 4 + ulen + slen > rest.len() {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    }
    let Ok(secret) = std::str::from_utf8(&rest[4 + ulen..4 + ulen + slen]) else {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    };
    if !ct_eq_username(&state.ctx.username, user) || !state.ctx.token.verify(secret) {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    }
    let new_sid = state.alloc_session_id();
    state.sessions.insert(
        new_sid,
        SessionState {
            authenticated: true,
            ntlm_challenge: None,
            trees: HashMap::new(),
        },
    );
    (
        hdr.build_response(
            STATUS_SUCCESS,
            new_sid,
            hdr.tree_id,
            &session_setup_ok_body(&[]),
        ),
        new_sid,
    )
}

fn handle_ntlmssp_session_setup(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    sec_blob: &[u8],
    sid: u64,
) -> (Vec<u8>, u64) {
    let Some(ntlm_pos) = sec_blob.windows(8).position(|w| w == NTLMSSP_SIGNATURE) else {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    };
    let ntlm = &sec_blob[ntlm_pos..];
    if ntlm.len() < 12 {
        return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
    }
    let msg_type = u32::from_le_bytes([ntlm[8], ntlm[9], ntlm[10], ntlm[11]]);

    match msg_type {
        1 => {
            let uuid_bytes = *Uuid::new_v4().as_bytes();
            let mut challenge = [0u8; 8];
            challenge.copy_from_slice(&uuid_bytes[..8]);
            let pending_sid = state.alloc_session_id();
            state.sessions.insert(
                pending_sid,
                SessionState {
                    authenticated: false,
                    ntlm_challenge: Some(challenge),
                    trees: HashMap::new(),
                },
            );
            let challenge_blob = build_ntlmssp_challenge(challenge);
            let body_bytes = session_setup_ok_body(&challenge_blob);
            (
                hdr.build_response(
                    STATUS_MORE_PROCESSING_REQUIRED,
                    pending_sid,
                    hdr.tree_id,
                    &body_bytes,
                ),
                pending_sid,
            )
        }
        3 => {
            let Some(pending) = state.sessions.get_mut(&sid) else {
                return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
            };
            let Some(challenge) = pending.ntlm_challenge.take() else {
                return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
            };
            if !verify_ntlmssp_type3(ntlm, &state.ctx.username, &state.ctx.token, challenge) {
                state.sessions.remove(&sid);
                return (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid);
            }
            pending.authenticated = true;
            (
                hdr.build_response(
                    STATUS_SUCCESS,
                    sid,
                    hdr.tree_id,
                    &session_setup_ok_body(&[]),
                ),
                sid,
            )
        }
        _ => (hdr.build_error(STATUS_LOGON_FAILURE, sid, hdr.tree_id), sid),
    }
}

fn session_setup_ok_body(sec_blob: &[u8]) -> Vec<u8> {
    let sec_len = u16::try_from(sec_blob.len()).unwrap_or(0);
    let mut b = Vec::with_capacity(8 + sec_blob.len());
    b.extend_from_slice(&9u16.to_le_bytes()); // StructureSize
    b.extend_from_slice(&0u16.to_le_bytes()); // SessionFlags
    b.extend_from_slice(&72u16.to_le_bytes()); // SecurityBufferOffset (64 + 8)
    b.extend_from_slice(&sec_len.to_le_bytes());
    b.extend_from_slice(sec_blob);
    b
}

fn build_ntlmssp_challenge(challenge: [u8; 8]) -> Vec<u8> {
    let target = encode_utf16le("KONNEXT");
    let target_len = u16::try_from(target.len()).unwrap_or(0);
    let target_off = 56u32;
    let mut out = Vec::with_capacity(56 + target.len());
    out.extend_from_slice(NTLMSSP_SIGNATURE);
    out.extend_from_slice(&2u32.to_le_bytes()); // CHALLENGE_MESSAGE
    out.extend_from_slice(&target_len.to_le_bytes());
    out.extend_from_slice(&target_len.to_le_bytes());
    out.extend_from_slice(&target_off.to_le_bytes());
    out.extend_from_slice(&0x0002_8233u32.to_le_bytes());
    out.extend_from_slice(&challenge);
    out.extend_from_slice(&[0u8; 8]); // Reserved
    out.extend_from_slice(&0u16.to_le_bytes()); // TargetInfoLen
    out.extend_from_slice(&0u16.to_le_bytes()); // TargetInfoMaxLen
    out.extend_from_slice(&target_off.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes()); // Version
    out.extend_from_slice(&target);
    out
}

fn read_ntlm_sec_buf(ntlm: &[u8], field_offset: usize) -> Option<&[u8]> {
    if field_offset + 8 > ntlm.len() {
        return None;
    }
    let len = usize::from(u16::from_le_bytes([
        ntlm[field_offset],
        ntlm[field_offset + 1],
    ]));
    let off = usize::try_from(u32::from_le_bytes(
        ntlm[field_offset + 4..field_offset + 8].try_into().ok()?,
    ))
    .ok()?;
    if len == 0 {
        return Some(&[]);
    }
    if off.saturating_add(len) > ntlm.len() {
        return None;
    }
    Some(&ntlm[off..off + len])
}

fn verify_ntlmssp_type3(
    ntlm: &[u8],
    expected_user: &str,
    token: &MountToken,
    challenge: [u8; 8],
) -> bool {
    if ntlm.len() < 64 {
        return false;
    }
    let Some(nt_resp) = read_ntlm_sec_buf(ntlm, 20) else {
        return false;
    };
    let Some(domain_raw) = read_ntlm_sec_buf(ntlm, 28) else {
        return false;
    };
    let Some(user_raw) = read_ntlm_sec_buf(ntlm, 36) else {
        return false;
    };
    let Some(sess_key_raw) = read_ntlm_sec_buf(ntlm, 52) else {
        return false;
    };
    if user_raw.is_empty() {
        return false;
    }
    let Ok(user) = decode_utf16le(user_raw) else {
        return false;
    };
    if user.is_empty() || !ct_eq_username(expected_user, &user) {
        return false;
    }
    if !nt_resp.is_empty()
        && let Ok(cand) = std::str::from_utf8(nt_resp)
        && token.verify(cand)
    {
        return true;
    }
    if !sess_key_raw.is_empty()
        && let Ok(cand) = std::str::from_utf8(sess_key_raw)
        && token.verify(cand)
    {
        return true;
    }
    // Standard NTLMv2 proof verification (NTProofStr[16] + ClientBlob[>=28])
    if nt_resp.len() >= 44 {
        let domain = decode_utf16le(domain_raw).unwrap_or_default();
        return verify_ntlmv2_proof(token.as_str(), &user, &domain, challenge, nt_resp);
    }
    false
}

fn verify_ntlmv2_proof(
    password: &str,
    user: &str,
    domain: &str,
    challenge: [u8; 8],
    nt_resp: &[u8],
) -> bool {
    let nt_hash = md4_digest(&encode_utf16le(password));
    let identity = encode_utf16le(&format!("{}{}", user.to_ascii_uppercase(), domain));
    let response_key_nt = hmac_md5(&nt_hash, &identity);
    let mut proof_input = Vec::with_capacity(8 + nt_resp.len() - 16);
    proof_input.extend_from_slice(&challenge);
    proof_input.extend_from_slice(&nt_resp[16..]);
    let expected_proof = hmac_md5(&response_key_nt, &proof_input);
    bool::from(expected_proof.ct_eq(&nt_resp[..16]))
}

async fn handle_logoff(state: &mut ConnectionState, hdr: &ParsedSmb2Header, sid: u64) -> Vec<u8> {
    if state.sessions.remove(&sid).is_none() {
        return hdr.build_error(STATUS_USER_SESSION_DELETED, sid, hdr.tree_id);
    }
    state.close_handles_for_session(sid).await;
    hdr.build_response(STATUS_SUCCESS, sid, hdr.tree_id, &[4, 0, 0, 0])
}

fn handle_tree_connect(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    pkt: &[u8],
    sid: u64,
) -> (Vec<u8>, u32) {
    if let Err(status) = require_auth_session(state, sid) {
        return (hdr.build_error(status, sid, hdr.tree_id), hdr.tree_id);
    }
    let body = &pkt[SMB2_HEADER_LEN..];
    if body.len() < 8 {
        return (
            hdr.build_error(STATUS_INVALID_PARAMETER, sid, hdr.tree_id),
            hdr.tree_id,
        );
    }
    let path_off = usize::from(u16::from_le_bytes([body[4], body[5]]));
    let path_len = usize::from(u16::from_le_bytes([body[6], body[7]]));
    if path_off < SMB2_HEADER_LEN || path_off + path_len > pkt.len() {
        return (
            hdr.build_error(STATUS_BAD_NETWORK_NAME, sid, hdr.tree_id),
            hdr.tree_id,
        );
    }
    let Ok(unc_path) = decode_utf16le(&pkt[path_off..path_off + path_len]) else {
        return (
            hdr.build_error(STATUS_BAD_NETWORK_NAME, sid, hdr.tree_id),
            hdr.tree_id,
        );
    };
    let share_part = unc_path
        .trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or("");
    if !share_part.eq_ignore_ascii_case(&state.ctx.share_name) {
        return (
            hdr.build_error(STATUS_BAD_NETWORK_NAME, sid, hdr.tree_id),
            hdr.tree_id,
        );
    }
    let tid = state.alloc_tree_id();
    if let Some(sess) = state.sessions.get_mut(&sid) {
        sess.trees.insert(tid, share_part.to_string());
    }
    let max_access: u32 = if state.ctx.root.read_only() {
        0x0012_00A9
    } else {
        0x001F_01FF
    };
    let mut b = Vec::with_capacity(16);
    b.extend_from_slice(&16u16.to_le_bytes()); // StructureSize
    b.push(0x01); // SMB2_SHARE_TYPE_DISK
    b.push(0);
    b.extend_from_slice(&0x0000_0030u32.to_le_bytes()); // ShareFlags
    b.extend_from_slice(&0u32.to_le_bytes()); // Capabilities
    b.extend_from_slice(&max_access.to_le_bytes());
    (hdr.build_response(STATUS_SUCCESS, sid, tid, &b), tid)
}

async fn handle_tree_disconnect(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    sid: u64,
    tid: u32,
) -> Vec<u8> {
    if let Err(status) = require_tree(state, sid, tid) {
        return hdr.build_error(status, sid, tid);
    }
    state.close_handles_for_tree(sid, tid).await;
    if let Some(sess) = state.sessions.get_mut(&sid) {
        sess.trees.remove(&tid);
    }
    hdr.build_response(STATUS_SUCCESS, sid, tid, &[4, 0, 0, 0])
}

fn smb_path_to_rel(raw_smb_path: &str) -> Result<String, u32> {
    if raw_smb_path.contains(['\0', '/', ':']) {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let trimmed = raw_smb_path.strip_prefix('\\').unwrap_or(raw_smb_path);
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('\\') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.chars().any(char::is_control) {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        parts.push(seg);
    }
    let joined = parts.join("/");
    if joined.ends_with(PART_SUFFIX) {
        return Err(STATUS_ACCESS_DENIED);
    }
    Ok(joined)
}

fn map_sandbox_to_ntstatus(err: &SandboxError) -> u32 {
    match err {
        SandboxError::Io(e) => map_io_to_ntstatus(e),
        SandboxError::ReadOnly | SandboxError::Unsafe(_) | SandboxError::Trash(_) => {
            STATUS_ACCESS_DENIED
        }
    }
}

fn map_io_to_ntstatus(err: &io::Error) -> u32 {
    match err.kind() {
        io::ErrorKind::NotFound => STATUS_OBJECT_NAME_NOT_FOUND,
        io::ErrorKind::AlreadyExists => STATUS_OBJECT_NAME_COLLISION,
        io::ErrorKind::PermissionDenied => STATUS_ACCESS_DENIED,
        _ => STATUS_INVALID_PARAMETER,
    }
}

async fn trash_relative(root: SharedRoot, rel: String) -> Result<(), SandboxError> {
    tokio::task::spawn_blocking(move || root.trash(&rel))
        .await
        .map_err(|e| SandboxError::Io(io::Error::other(e.to_string())))?
}

struct CreateSpec {
    desired_access: u32,
    disposition: CreateDisposition,
    create_options: u32,
}

async fn handle_create(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    pkt: &[u8],
    sid: u64,
    tid: u32,
) -> (Vec<u8>, Option<FileId>) {
    if let Err(status) = require_tree(state, sid, tid) {
        return (hdr.build_error(status, sid, tid), None);
    }
    let body = &pkt[SMB2_HEADER_LEN..];
    if body.len() < 56 {
        return (hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid), None);
    }
    let Some(disposition) = CreateDisposition::from_u32(u32::from_le_bytes(
        body[36..40].try_into().unwrap_or([0; 4]),
    )) else {
        return (hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid), None);
    };
    let spec = CreateSpec {
        desired_access: u32::from_le_bytes(body[24..28].try_into().unwrap_or([0; 4])),
        disposition,
        create_options: u32::from_le_bytes(body[40..44].try_into().unwrap_or([0; 4])),
    };

    let (rel, resolved) = match parse_and_resolve_create_path(&state.ctx.root, pkt, body) {
        Ok(pair) => pair,
        Err(st) => return (hdr.build_error(st, sid, tid), None),
    };

    let delete_on_close = (spec.create_options & CreateOptions::DELETE_ON_CLOSE) != 0;
    let wants_write_access = (spec.desired_access & WRITE_ACCESS_MASK) != 0;
    let mutating_disp = matches!(
        spec.disposition,
        CreateDisposition::Supersede
            | CreateDisposition::Create
            | CreateDisposition::Overwrite
            | CreateDisposition::OverwriteIf
    );
    if (delete_on_close || wants_write_access || mutating_disp)
        && state.ctx.root.ensure_writable().is_err()
    {
        return (hdr.build_error(STATUS_ACCESS_DENIED, sid, tid), None);
    }
    if delete_on_close && rel.is_empty() {
        return (hdr.build_error(STATUS_ACCESS_DENIED, sid, tid), None);
    }

    let existing_meta = match tokio::fs::symlink_metadata(&resolved).await {
        Ok(m) if m.file_type().is_symlink() => {
            return (hdr.build_error(STATUS_ACCESS_DENIED, sid, tid), None);
        }
        Ok(m) => Some(m),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return (hdr.build_error(map_io_to_ntstatus(&e), sid, tid), None),
    };

    let opened = if let Some(meta) = existing_meta {
        open_existing_smb_target(&state.ctx.root, &resolved, &meta, &spec).await
    } else {
        create_new_smb_target(&state.ctx.root, &resolved, &spec).await
    };
    let (target, create_action, meta) = match opened {
        Ok(ok) => ok,
        Err(st) => return (hdr.build_error(st, sid, tid), None),
    };

    let file_id = state.alloc_file_id();
    let writable = !state.ctx.root.read_only() && (wants_write_access || mutating_disp);
    state.handles.insert(
        file_id,
        OpenHandle {
            session_id: sid,
            tree_id: tid,
            rel_path: rel,
            abs_path: resolved,
            target,
            writable,
            delete_on_close,
        },
    );

    let b = build_create_response_body(create_action, &meta, state.ctx.root.read_only(), file_id);
    (
        hdr.build_response(STATUS_SUCCESS, sid, tid, &b),
        Some(file_id),
    )
}

fn parse_and_resolve_create_path(
    root: &SharedRoot,
    pkt: &[u8],
    body: &[u8],
) -> Result<(String, PathBuf), u32> {
    let name_off = usize::from(u16::from_le_bytes([body[44], body[45]]));
    let name_len = usize::from(u16::from_le_bytes([body[46], body[47]]));
    let raw_name = if name_len == 0 {
        String::new()
    } else {
        if name_off < SMB2_HEADER_LEN || name_off + name_len > pkt.len() {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        decode_utf16le(&pkt[name_off..name_off + name_len])
            .map_err(|_| STATUS_OBJECT_NAME_INVALID)?
    };
    let rel = smb_path_to_rel(&raw_name)?;
    let resolved = root
        .resolve(&rel)
        .map_err(|e| map_sandbox_to_ntstatus(&e))?;
    Ok((rel, resolved))
}

async fn open_existing_smb_target(
    root: &SharedRoot,
    resolved: &PathBuf,
    meta: &std::fs::Metadata,
    spec: &CreateSpec,
) -> Result<(OpenTarget, u32, OpenHandleMeta), u32> {
    let want_dir = (spec.create_options & CreateOptions::DIRECTORY_FILE) != 0;
    let want_non_dir = (spec.create_options & CreateOptions::NON_DIRECTORY_FILE) != 0;
    if meta.is_dir() && want_non_dir {
        return Err(STATUS_FILE_IS_A_DIRECTORY);
    }
    if !meta.is_dir() && want_dir {
        return Err(STATUS_NOT_A_DIRECTORY);
    }
    if spec.disposition == CreateDisposition::Create {
        return Err(STATUS_OBJECT_NAME_COLLISION);
    }
    if meta.is_dir() {
        return Ok((OpenTarget::empty_dir(), 1, OpenHandleMeta::from_std(meta)));
    }
    let mut oo = tokio::fs::OpenOptions::new();
    oo.read(true);
    let overwrite = matches!(
        spec.disposition,
        CreateDisposition::Supersede
            | CreateDisposition::Overwrite
            | CreateDisposition::OverwriteIf
    );
    if (spec.desired_access & WRITE_ACCESS_MASK) != 0 || overwrite {
        root.ensure_writable().map_err(|_| STATUS_ACCESS_DENIED)?;
        oo.write(true);
    }
    let action = if overwrite {
        oo.truncate(true);
        if spec.disposition == CreateDisposition::Supersede {
            0
        } else {
            3
        }
    } else {
        1
    };
    let f = oo
        .open(resolved)
        .await
        .map_err(|e| map_io_to_ntstatus(&e))?;
    let fmeta = f.metadata().await.map_or_else(
        |_| OpenHandleMeta::from_std(meta),
        |m| OpenHandleMeta::from_std(&m),
    );
    Ok((OpenTarget::File(f), action, fmeta))
}

async fn create_new_smb_target(
    root: &SharedRoot,
    resolved: &PathBuf,
    spec: &CreateSpec,
) -> Result<(OpenTarget, u32, OpenHandleMeta), u32> {
    if matches!(
        spec.disposition,
        CreateDisposition::Open | CreateDisposition::Overwrite
    ) {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    root.ensure_writable().map_err(|_| STATUS_ACCESS_DENIED)?;
    if (spec.create_options & CreateOptions::DIRECTORY_FILE) != 0 {
        tokio::fs::create_dir(resolved)
            .await
            .map_err(|e| map_io_to_ntstatus(&e))?;
        let meta = tokio::fs::symlink_metadata(resolved).await.map_or_else(
            |_| OpenHandleMeta::empty(true),
            |m| OpenHandleMeta::from_std(&m),
        );
        return Ok((OpenTarget::empty_dir(), 2, meta));
    }
    let mut oo = tokio::fs::OpenOptions::new();
    oo.read(true).write(true);
    if spec.disposition == CreateDisposition::Create {
        oo.create_new(true);
    } else {
        oo.create(true).truncate(true);
    }
    let f = oo
        .open(resolved)
        .await
        .map_err(|e| map_io_to_ntstatus(&e))?;
    let meta = f.metadata().await.map_or_else(
        |_| OpenHandleMeta::empty(false),
        |m| OpenHandleMeta::from_std(&m),
    );
    Ok((OpenTarget::File(f), 2, meta))
}

fn build_create_response_body(
    create_action: u32,
    meta: &OpenHandleMeta,
    read_only: bool,
    file_id: FileId,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(88);
    b.extend_from_slice(&89u16.to_le_bytes());
    b.push(0);
    b.push(0);
    b.extend_from_slice(&create_action.to_le_bytes());
    b.extend_from_slice(&meta.created.to_le_bytes());
    b.extend_from_slice(&meta.accessed.to_le_bytes());
    b.extend_from_slice(&meta.modified.to_le_bytes());
    b.extend_from_slice(&meta.modified.to_le_bytes());
    b.extend_from_slice(&meta.alloc_size.to_le_bytes());
    b.extend_from_slice(&meta.size.to_le_bytes());
    b.extend_from_slice(&meta.attrs(read_only).to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&file_id.to_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b
}

async fn handle_close(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    body: &[u8],
    sid: u64,
    tid: u32,
    prev_fid: Option<FileId>,
) -> Vec<u8> {
    if let Err(st) = require_tree(state, sid, tid) {
        return hdr.build_error(st, sid, tid);
    }
    if body.len() < 24 {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    let fid = match resolve_file_id(&body[8..24], prev_fid) {
        Ok(f) => f,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    let flags = u16::from_le_bytes([body[2], body[3]]);
    match state.close_handle(fid).await {
        Ok((meta, _)) => {
            let mut b = Vec::with_capacity(60);
            b.extend_from_slice(&60u16.to_le_bytes());
            b.extend_from_slice(&flags.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&meta.created.to_le_bytes());
            b.extend_from_slice(&meta.accessed.to_le_bytes());
            b.extend_from_slice(&meta.modified.to_le_bytes());
            b.extend_from_slice(&meta.modified.to_le_bytes());
            b.extend_from_slice(&meta.alloc_size.to_le_bytes());
            b.extend_from_slice(&meta.size.to_le_bytes());
            b.extend_from_slice(&meta.attrs(state.ctx.root.read_only()).to_le_bytes());
            hdr.build_response(STATUS_SUCCESS, sid, tid, &b)
        }
        Err(st) => hdr.build_error(st, sid, tid),
    }
}

async fn handle_read(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    body: &[u8],
    sid: u64,
    tid: u32,
    prev_fid: Option<FileId>,
) -> Vec<u8> {
    if let Err(st) = require_tree(state, sid, tid) {
        return hdr.build_error(st, sid, tid);
    }
    if body.len() < 48 {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    let req_len = usize::try_from(u32::from_le_bytes(body[4..8].try_into().unwrap_or([0; 4])))
        .unwrap_or(MAX_SMB_IO_BYTES)
        .min(MAX_SMB_IO_BYTES);
    let offset = u64::from_le_bytes(body[8..16].try_into().unwrap_or([0; 8]));
    let fid = match resolve_file_id(&body[16..32], prev_fid) {
        Ok(f) => f,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    let Some(handle) = state.handles.get_mut(&fid) else {
        return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
    };
    if handle.session_id != sid || handle.tree_id != tid {
        return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
    }
    let OpenTarget::File(file) = &mut handle.target else {
        return hdr.build_error(STATUS_FILE_IS_A_DIRECTORY, sid, tid);
    };
    if let Err(e) = file.seek(SeekFrom::Start(offset)).await {
        return hdr.build_error(map_io_to_ntstatus(&e), sid, tid);
    }
    let mut buf = vec![0u8; req_len];
    let n = match file.read(&mut buf).await {
        Ok(n) => n,
        Err(e) => return hdr.build_error(map_io_to_ntstatus(&e), sid, tid),
    };
    if n == 0 && req_len > 0 {
        return hdr.build_error(STATUS_END_OF_FILE, sid, tid);
    }
    buf.truncate(n);
    let data_len_u32 = u32::try_from(n).unwrap_or(0);
    let mut b = Vec::with_capacity(16 + n);
    b.extend_from_slice(&17u16.to_le_bytes()); // StructureSize
    b.push(80); // DataOffset (64 + 16)
    b.push(0); // Reserved
    b.extend_from_slice(&data_len_u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes()); // DataRemaining
    b.extend_from_slice(&0u32.to_le_bytes()); // Reserved2
    b.extend_from_slice(&buf);
    hdr.build_response(STATUS_SUCCESS, sid, tid, &b)
}

async fn handle_write(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    pkt: &[u8],
    sid: u64,
    tid: u32,
    prev_fid: Option<FileId>,
) -> Vec<u8> {
    if let Err(st) = require_tree(state, sid, tid) {
        return hdr.build_error(st, sid, tid);
    }
    if state.ctx.root.ensure_writable().is_err() {
        return hdr.build_error(STATUS_ACCESS_DENIED, sid, tid);
    }
    let body = &pkt[SMB2_HEADER_LEN..];
    if body.len() < 48 {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    let data_off = usize::from(u16::from_le_bytes([body[2], body[3]]));
    let write_len = usize::try_from(u32::from_le_bytes(body[4..8].try_into().unwrap_or([0; 4])))
        .unwrap_or(usize::MAX);
    let offset = u64::from_le_bytes(body[8..16].try_into().unwrap_or([0; 8]));
    let fid = match resolve_file_id(&body[16..32], prev_fid) {
        Ok(f) => f,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    if write_len > MAX_SMB_IO_BYTES
        || data_off < SMB2_HEADER_LEN
        || data_off.saturating_add(write_len) > pkt.len()
    {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    let Some(handle) = state.handles.get_mut(&fid) else {
        return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
    };
    if handle.session_id != sid || handle.tree_id != tid {
        return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
    }
    if !handle.writable {
        return hdr.build_error(STATUS_ACCESS_DENIED, sid, tid);
    }
    let OpenTarget::File(file) = &mut handle.target else {
        return hdr.build_error(STATUS_FILE_IS_A_DIRECTORY, sid, tid);
    };
    if let Err(e) = file.seek(SeekFrom::Start(offset)).await {
        return hdr.build_error(map_io_to_ntstatus(&e), sid, tid);
    }
    if let Err(e) = file.write_all(&pkt[data_off..data_off + write_len]).await {
        return hdr.build_error(map_io_to_ntstatus(&e), sid, tid);
    }
    if let Err(e) = file.flush().await {
        return hdr.build_error(map_io_to_ntstatus(&e), sid, tid);
    }

    let count = u32::try_from(write_len).unwrap_or(0);
    let mut b = Vec::with_capacity(16);
    b.extend_from_slice(&17u16.to_le_bytes()); // StructureSize
    b.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    b.extend_from_slice(&count.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes()); // Remaining
    b.extend_from_slice(&0u16.to_le_bytes()); // WriteChannelInfoOffset
    b.extend_from_slice(&0u16.to_le_bytes()); // WriteChannelInfoLength
    hdr.build_response(STATUS_SUCCESS, sid, tid, &b)
}

struct QueryDirReq {
    info_class: u8,
    flags: u8,
    fid: FileId,
    pattern: String,
    max_out: usize,
}

fn parse_query_dir_req(pkt: &[u8], prev_fid: Option<FileId>) -> Result<QueryDirReq, u32> {
    let body = &pkt[SMB2_HEADER_LEN..];
    if body.len() < 32 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let fid = resolve_file_id(&body[8..24], prev_fid)?;
    let name_off = usize::from(u16::from_le_bytes([body[24], body[25]]));
    let name_len = usize::from(u16::from_le_bytes([body[26], body[27]]));
    let pattern = if name_len == 0 {
        "*".to_string()
    } else {
        if name_off < SMB2_HEADER_LEN || name_off + name_len > pkt.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        decode_utf16le(&pkt[name_off..name_off + name_len]).unwrap_or_else(|_| "*".to_string())
    };
    let max_out = usize::try_from(u32::from_le_bytes(
        body[28..32].try_into().unwrap_or([0; 4]),
    ))
    .unwrap_or(MAX_SMB_IO_BYTES)
    .min(MAX_SMB_IO_BYTES);
    Ok(QueryDirReq {
        info_class: body[2],
        flags: body[3],
        fid,
        pattern,
        max_out,
    })
}

async fn handle_query_directory(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    pkt: &[u8],
    sid: u64,
    tid: u32,
    prev_fid: Option<FileId>,
) -> Vec<u8> {
    if let Err(st) = require_tree(state, sid, tid) {
        return hdr.build_error(st, sid, tid);
    }
    let req = match parse_query_dir_req(pkt, prev_fid) {
        Ok(r) => r,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    let restart_or_reopen = (req.flags & 0x11) != 0;
    let return_single = (req.flags & 0x02) != 0;
    let (dir_rel, dir_abs, need_scan) = {
        let Some(handle) = state.handles.get_mut(&req.fid) else {
            return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
        };
        if handle.session_id != sid || handle.tree_id != tid {
            return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
        }
        let OpenTarget::Dir { exhausted, pending } = &mut handle.target else {
            return hdr.build_error(STATUS_NOT_A_DIRECTORY, sid, tid);
        };
        if restart_or_reopen {
            *exhausted = false;
            pending.clear();
        }
        if *exhausted {
            return hdr.build_error(STATUS_NO_MORE_FILES, sid, tid);
        }
        (
            handle.rel_path.clone(),
            handle.abs_path.clone(),
            pending.is_empty(),
        )
    };

    let fresh_entries = if need_scan {
        let Ok(entries) =
            collect_smb_dir_entries(&state.ctx.root, &dir_rel, &dir_abs, &req.pattern).await
        else {
            return hdr.build_error(STATUS_ACCESS_DENIED, sid, tid);
        };
        Some(entries)
    } else {
        None
    };

    let packed_res = {
        let Some(handle) = state.handles.get_mut(&req.fid) else {
            return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
        };
        let OpenTarget::Dir { exhausted, pending } = &mut handle.target else {
            return hdr.build_error(STATUS_NOT_A_DIRECTORY, sid, tid);
        };
        if let Some(entries) = fresh_entries {
            *pending = entries;
        }
        if pending.is_empty() {
            *exhausted = true;
            Err(STATUS_NO_MORE_FILES)
        } else {
            match pack_dir_entries(
                req.info_class,
                pending,
                state.ctx.root.read_only(),
                req.max_out,
                return_single,
            ) {
                Ok((buf, consumed)) => {
                    pending.drain(..consumed);
                    if pending.is_empty() {
                        *exhausted = true;
                    }
                    Ok(buf)
                }
                Err(st) => Err(st),
            }
        }
    };

    let packed = match packed_res {
        Ok(buf) => buf,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    let out_len = u32::try_from(packed.len()).unwrap_or(0);
    let mut b = Vec::with_capacity(8 + packed.len());
    b.extend_from_slice(&9u16.to_le_bytes());
    b.extend_from_slice(&72u16.to_le_bytes());
    b.extend_from_slice(&out_len.to_le_bytes());
    b.extend_from_slice(&packed);
    hdr.build_response(STATUS_SUCCESS, sid, tid, &b)
}

async fn collect_smb_dir_entries(
    root: &SharedRoot,
    dir_rel: &str,
    dir_abs: &PathBuf,
    pattern: &str,
) -> Result<Vec<(String, OpenHandleMeta)>, io::Error> {
    let mut rd = tokio::fs::read_dir(dir_abs).await?;
    let mut entries = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        let Ok(ft) = entry.file_type().await else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        if name.ends_with(PART_SUFFIX) || !wildcard_match(pattern, name) {
            continue;
        }
        let child_rel = if dir_rel.is_empty() {
            name.to_string()
        } else {
            format!("{dir_rel}/{name}")
        };
        let Ok(resolved) = root.resolve(&child_rel) else {
            continue;
        };
        let Ok(std_meta) = tokio::fs::symlink_metadata(&resolved).await else {
            continue;
        };
        if std_meta.file_type().is_symlink() {
            continue;
        }
        entries.push((name.to_string(), OpenHandleMeta::from_std(&std_meta)));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn encode_dir_entry_record(
    info_class: u8,
    name: &str,
    meta: &OpenHandleMeta,
    read_only: bool,
) -> Result<Vec<u8>, u32> {
    let name_u16 = encode_utf16le(name);
    let name_len = u32::try_from(name_u16.len()).unwrap_or(0);
    let attrs = meta.attrs(read_only);
    match info_class {
        1 => {
            // FileDirectoryInformation
            let mut r = vec![0u8; 64];
            write_file_times_and_sizes(&mut r, 8, meta, attrs);
            r[60..64].copy_from_slice(&name_len.to_le_bytes());
            r.extend_from_slice(&name_u16);
            Ok(r)
        }
        2 => {
            // FileFullDirectoryInformation
            let mut r = vec![0u8; 68];
            write_file_times_and_sizes(&mut r, 8, meta, attrs);
            r[60..64].copy_from_slice(&name_len.to_le_bytes());
            r.extend_from_slice(&name_u16);
            Ok(r)
        }
        3 => {
            // FileBothDirectoryInformation
            let mut r = vec![0u8; 94];
            write_file_times_and_sizes(&mut r, 8, meta, attrs);
            r[60..64].copy_from_slice(&name_len.to_le_bytes());
            r.extend_from_slice(&name_u16);
            Ok(r)
        }
        12 => {
            // FileNamesInformation
            let mut r = vec![0u8; 12];
            r[8..12].copy_from_slice(&name_len.to_le_bytes());
            r.extend_from_slice(&name_u16);
            Ok(r)
        }
        37 => {
            // FileIdBothDirectoryInformation
            let mut r = vec![0u8; 104];
            write_file_times_and_sizes(&mut r, 8, meta, attrs);
            r[60..64].copy_from_slice(&name_len.to_le_bytes());
            r.extend_from_slice(&name_u16);
            Ok(r)
        }
        38 => {
            // FileIdFullDirectoryInformation
            let mut r = vec![0u8; 80];
            write_file_times_and_sizes(&mut r, 8, meta, attrs);
            r[60..64].copy_from_slice(&name_len.to_le_bytes());
            r.extend_from_slice(&name_u16);
            Ok(r)
        }
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

fn pack_dir_entries(
    info_class: u8,
    entries: &[(String, OpenHandleMeta)],
    read_only: bool,
    max_out: usize,
    return_single: bool,
) -> Result<(Vec<u8>, usize), u32> {
    let mut out = Vec::new();
    let mut prev_start: Option<usize> = None;
    let mut consumed = 0usize;
    for (name, meta) in entries {
        if return_single && consumed > 0 {
            break;
        }
        let rec = encode_dir_entry_record(info_class, name, meta, read_only)?;
        let pad_len = (8 - (out.len() % 8)) % 8;
        if let Some(prev) = prev_start {
            if out.len() + pad_len + rec.len() > max_out {
                break;
            }
            out.resize(out.len() + pad_len, 0);
            let next_off = u32::try_from(out.len() - prev).unwrap_or(0);
            out[prev..prev + 4].copy_from_slice(&next_off.to_le_bytes());
        } else if rec.len() > max_out {
            return Err(STATUS_INFO_LENGTH_MISMATCH);
        }
        let start = out.len();
        out.extend_from_slice(&rec);
        prev_start = Some(start);
        consumed += 1;
    }
    Ok((out, consumed))
}

fn write_file_times_and_sizes(buf: &mut [u8], off: usize, meta: &OpenHandleMeta, attrs: u32) {
    buf[off..off + 8].copy_from_slice(&meta.created.to_le_bytes());
    buf[off + 8..off + 16].copy_from_slice(&meta.accessed.to_le_bytes());
    buf[off + 16..off + 24].copy_from_slice(&meta.modified.to_le_bytes());
    buf[off + 24..off + 32].copy_from_slice(&meta.modified.to_le_bytes());
    buf[off + 32..off + 40].copy_from_slice(&meta.size.to_le_bytes());
    buf[off + 40..off + 48].copy_from_slice(&meta.alloc_size.to_le_bytes());
    buf[off + 48..off + 52].copy_from_slice(&attrs.to_le_bytes());
}

async fn handle_query_info(
    state: &ConnectionState,
    hdr: &ParsedSmb2Header,
    body: &[u8],
    sid: u64,
    tid: u32,
    prev_fid: Option<FileId>,
) -> Vec<u8> {
    if let Err(st) = require_tree(state, sid, tid) {
        return hdr.build_error(st, sid, tid);
    }
    if body.len() < 40 {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    let info_type = body[2];
    let info_class = body[3];
    let fid = match resolve_file_id(&body[24..40], prev_fid) {
        Ok(f) => f,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    let Some(handle) = state.handles.get(&fid) else {
        return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
    };
    if handle.session_id != sid || handle.tree_id != tid {
        return hdr.build_error(STATUS_INVALID_HANDLE, sid, tid);
    }
    let read_only = state.ctx.root.read_only();
    let meta = tokio::fs::symlink_metadata(&handle.abs_path)
        .await
        .map_or_else(
            |_| OpenHandleMeta::empty(handle.target.is_dir()),
            |m| OpenHandleMeta::from_std(&m),
        );

    let payload = match info_type {
        1 => build_file_info_payload(handle, &meta, read_only, info_class),
        2 => build_fs_info_payload(&state.ctx, read_only, info_class),
        _ => Err(STATUS_NOT_SUPPORTED),
    };
    let payload = match payload {
        Ok(p) => p,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    let out_len = u32::try_from(payload.len()).unwrap_or(0);
    let mut b = Vec::with_capacity(8 + payload.len());
    b.extend_from_slice(&9u16.to_le_bytes());
    b.extend_from_slice(&72u16.to_le_bytes());
    b.extend_from_slice(&out_len.to_le_bytes());
    b.extend_from_slice(&payload);
    hdr.build_response(STATUS_SUCCESS, sid, tid, &b)
}

fn build_file_info_payload(
    handle: &OpenHandle,
    meta: &OpenHandleMeta,
    read_only: bool,
    info_class: u8,
) -> Result<Vec<u8>, u32> {
    let attrs = meta.attrs(read_only);
    let is_dir = handle.target.is_dir();
    match info_class {
        4 => {
            let mut p = Vec::with_capacity(40);
            p.extend_from_slice(&meta.created.to_le_bytes());
            p.extend_from_slice(&meta.accessed.to_le_bytes());
            p.extend_from_slice(&meta.modified.to_le_bytes());
            p.extend_from_slice(&meta.modified.to_le_bytes());
            p.extend_from_slice(&attrs.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            Ok(p)
        }
        5 => {
            let mut p = Vec::with_capacity(24);
            p.extend_from_slice(&meta.alloc_size.to_le_bytes());
            p.extend_from_slice(&meta.size.to_le_bytes());
            p.extend_from_slice(&1u32.to_le_bytes());
            p.push(u8::from(handle.delete_on_close));
            p.push(u8::from(is_dir));
            p.extend_from_slice(&0u16.to_le_bytes());
            Ok(p)
        }
        6 | 14 | 35 => Ok(vec![0u8; 8]),
        7 | 16 => Ok(vec![0u8; 4]),
        18 => {
            let name_u16 = encode_utf16le(&format!("\\{}", handle.rel_path.replace('/', "\\")));
            let name_len = u32::try_from(name_u16.len()).unwrap_or(0);
            let mut p = vec![0u8; 100];
            p[0..8].copy_from_slice(&meta.created.to_le_bytes());
            p[8..16].copy_from_slice(&meta.accessed.to_le_bytes());
            p[16..24].copy_from_slice(&meta.modified.to_le_bytes());
            p[24..32].copy_from_slice(&meta.modified.to_le_bytes());
            p[32..36].copy_from_slice(&attrs.to_le_bytes());
            p[40..48].copy_from_slice(&meta.alloc_size.to_le_bytes());
            p[48..56].copy_from_slice(&meta.size.to_le_bytes());
            p[56..60].copy_from_slice(&1u32.to_le_bytes());
            p[60] = u8::from(handle.delete_on_close);
            p[61] = u8::from(is_dir);
            p[96..100].copy_from_slice(&name_len.to_le_bytes());
            p.extend_from_slice(&name_u16);
            Ok(p)
        }
        21 => {
            let name_u16 = encode_utf16le(&format!("\\{}", handle.rel_path.replace('/', "\\")));
            let name_len = u32::try_from(name_u16.len()).unwrap_or(0);
            let mut p = Vec::with_capacity(4 + name_u16.len());
            p.extend_from_slice(&name_len.to_le_bytes());
            p.extend_from_slice(&name_u16);
            Ok(p)
        }
        34 => {
            let mut p = Vec::with_capacity(56);
            p.extend_from_slice(&meta.created.to_le_bytes());
            p.extend_from_slice(&meta.accessed.to_le_bytes());
            p.extend_from_slice(&meta.modified.to_le_bytes());
            p.extend_from_slice(&meta.modified.to_le_bytes());
            p.extend_from_slice(&meta.alloc_size.to_le_bytes());
            p.extend_from_slice(&meta.size.to_le_bytes());
            p.extend_from_slice(&attrs.to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            Ok(p)
        }
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

fn build_fs_info_payload(
    ctx: &ServerContext,
    read_only: bool,
    info_class: u8,
) -> Result<Vec<u8>, u32> {
    match info_class {
        1 => {
            let label = encode_utf16le(&ctx.share_name);
            let label_len = u32::try_from(label.len()).unwrap_or(0);
            let mut p = Vec::with_capacity(18 + label.len());
            p.extend_from_slice(&ctx.start_filetime.to_le_bytes());
            p.extend_from_slice(&0x4B4E_5831u32.to_le_bytes());
            p.extend_from_slice(&label_len.to_le_bytes());
            p.push(0);
            p.push(0);
            p.extend_from_slice(&label);
            Ok(p)
        }
        3 => {
            let mut p = Vec::with_capacity(24);
            p.extend_from_slice(&1_048_576u64.to_le_bytes());
            p.extend_from_slice(&524_288u64.to_le_bytes());
            p.extend_from_slice(&8u32.to_le_bytes());
            p.extend_from_slice(&512u32.to_le_bytes());
            Ok(p)
        }
        4 => {
            let mut p = Vec::with_capacity(8);
            p.extend_from_slice(&0x0000_0007u32.to_le_bytes());
            p.extend_from_slice(&0x0000_0020u32.to_le_bytes());
            Ok(p)
        }
        5 => {
            let fs_name = encode_utf16le("NTFS");
            let fs_len = u32::try_from(fs_name.len()).unwrap_or(0);
            let flags: u32 = if read_only { 0x0008_0007 } else { 0x0000_000F };
            let mut p = Vec::with_capacity(12 + fs_name.len());
            p.extend_from_slice(&flags.to_le_bytes());
            p.extend_from_slice(&255i32.to_le_bytes());
            p.extend_from_slice(&fs_len.to_le_bytes());
            p.extend_from_slice(&fs_name);
            Ok(p)
        }
        7 => {
            let mut p = Vec::with_capacity(32);
            p.extend_from_slice(&1_048_576u64.to_le_bytes());
            p.extend_from_slice(&524_288u64.to_le_bytes());
            p.extend_from_slice(&524_288u64.to_le_bytes());
            p.extend_from_slice(&8u32.to_le_bytes());
            p.extend_from_slice(&512u32.to_le_bytes());
            Ok(p)
        }
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

async fn handle_set_info(
    state: &mut ConnectionState,
    hdr: &ParsedSmb2Header,
    pkt: &[u8],
    sid: u64,
    tid: u32,
    prev_fid: Option<FileId>,
) -> Vec<u8> {
    if let Err(st) = require_tree(state, sid, tid) {
        return hdr.build_error(st, sid, tid);
    }
    if state.ctx.root.ensure_writable().is_err() {
        return hdr.build_error(STATUS_ACCESS_DENIED, sid, tid);
    }
    let body = &pkt[SMB2_HEADER_LEN..];
    if body.len() < 32 {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    let info_type = body[2];
    let info_class = body[3];
    let buf_len = usize::try_from(u32::from_le_bytes(body[4..8].try_into().unwrap_or([0; 4])))
        .unwrap_or(usize::MAX);
    let buf_off = usize::from(u16::from_le_bytes([body[8], body[9]]));
    let fid = match resolve_file_id(&body[16..32], prev_fid) {
        Ok(f) => f,
        Err(st) => return hdr.build_error(st, sid, tid),
    };
    if buf_off < SMB2_HEADER_LEN || buf_off.saturating_add(buf_len) > pkt.len() {
        return hdr.build_error(STATUS_INVALID_PARAMETER, sid, tid);
    }
    if info_type != 1 {
        return hdr.build_error(STATUS_NOT_SUPPORTED, sid, tid);
    }
    let info_data = &pkt[buf_off..buf_off + buf_len];

    let res = match info_class {
        13 => apply_set_disposition(state, fid, sid, tid, info_data),
        20 => apply_set_eof(state, fid, sid, tid, info_data).await,
        10 => apply_set_rename(state, fid, sid, tid, info_data).await,
        4 => Ok(()),
        _ => Err(STATUS_NOT_SUPPORTED),
    };
    match res {
        Ok(()) => hdr.build_response(STATUS_SUCCESS, sid, tid, &2u16.to_le_bytes()),
        Err(st) => hdr.build_error(st, sid, tid),
    }
}

fn apply_set_disposition(
    state: &mut ConnectionState,
    fid: FileId,
    sid: u64,
    tid: u32,
    info_data: &[u8],
) -> Result<(), u32> {
    let &del_byte = info_data.first().ok_or(STATUS_INVALID_PARAMETER)?;
    let handle = state.handles.get_mut(&fid).ok_or(STATUS_INVALID_HANDLE)?;
    if handle.session_id != sid || handle.tree_id != tid {
        return Err(STATUS_INVALID_HANDLE);
    }
    if handle.rel_path.is_empty() {
        return Err(STATUS_ACCESS_DENIED);
    }
    handle.delete_on_close = del_byte != 0;
    Ok(())
}

async fn apply_set_eof(
    state: &mut ConnectionState,
    fid: FileId,
    sid: u64,
    tid: u32,
    info_data: &[u8],
) -> Result<(), u32> {
    if info_data.len() < 8 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let new_len = u64::from_le_bytes(info_data[0..8].try_into().unwrap_or([0; 8]));
    let handle = state.handles.get_mut(&fid).ok_or(STATUS_INVALID_HANDLE)?;
    if handle.session_id != sid || handle.tree_id != tid {
        return Err(STATUS_INVALID_HANDLE);
    }
    let OpenTarget::File(file) = &mut handle.target else {
        return Err(STATUS_FILE_IS_A_DIRECTORY);
    };
    file.set_len(new_len)
        .await
        .map_err(|e| map_io_to_ntstatus(&e))
}

async fn apply_set_rename(
    state: &mut ConnectionState,
    fid: FileId,
    sid: u64,
    tid: u32,
    info_data: &[u8],
) -> Result<(), u32> {
    if info_data.len() < 20 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let replace_if_exists = info_data[0] != 0;
    let name_len = usize::try_from(u32::from_le_bytes(
        info_data[16..20].try_into().unwrap_or([0; 4]),
    ))
    .unwrap_or(usize::MAX);
    if 20usize.saturating_add(name_len) > info_data.len() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let target_raw =
        decode_utf16le(&info_data[20..20 + name_len]).map_err(|_| STATUS_OBJECT_NAME_INVALID)?;
    let target_rel = smb_path_to_rel(&target_raw)?;
    if target_rel.is_empty() {
        return Err(STATUS_ACCESS_DENIED);
    }
    let target_abs = state
        .ctx
        .root
        .resolve(&target_rel)
        .map_err(|e| map_sandbox_to_ntstatus(&e))?;
    let handle = state.handles.get_mut(&fid).ok_or(STATUS_INVALID_HANDLE)?;
    if handle.session_id != sid || handle.tree_id != tid || handle.rel_path.is_empty() {
        return Err(STATUS_ACCESS_DENIED);
    }
    if tokio::fs::symlink_metadata(&target_abs).await.is_ok() {
        if !replace_if_exists {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        trash_relative(state.ctx.root.clone(), target_rel.clone())
            .await
            .map_err(|_| STATUS_ACCESS_DENIED)?;
    }
    tokio::fs::rename(&handle.abs_path, &target_abs)
        .await
        .map_err(|e| map_io_to_ntstatus(&e))?;
    handle.rel_path = target_rel;
    handle.abs_path = target_abs;
    Ok(())
}

struct OpenHandleMeta {
    size: u64,
    alloc_size: u64,
    is_dir: bool,
    created: u64,
    accessed: u64,
    modified: u64,
}

impl OpenHandleMeta {
    fn empty(is_dir: bool) -> Self {
        let now = current_filetime();
        Self {
            size: 0,
            alloc_size: 0,
            is_dir,
            created: now,
            accessed: now,
            modified: now,
        }
    }

    fn from_std(m: &std::fs::Metadata) -> Self {
        let is_dir = m.is_dir();
        let size = if is_dir { 0 } else { m.len() };
        let alloc_size = size.div_ceil(4096) * 4096;
        Self {
            size,
            alloc_size,
            is_dir,
            created: m
                .created()
                .map_or_else(|_| current_filetime(), systemtime_to_filetime),
            accessed: m
                .accessed()
                .map_or_else(|_| current_filetime(), systemtime_to_filetime),
            modified: m
                .modified()
                .map_or_else(|_| current_filetime(), systemtime_to_filetime),
        }
    }

    const fn attrs(&self, read_only: bool) -> u32 {
        let base = if self.is_dir {
            0x0000_0010
        } else {
            0x0000_0080
        };
        if read_only { base | 0x0000_0001 } else { base }
    }
}

fn current_filetime() -> u64 {
    systemtime_to_filetime(SystemTime::now())
}

fn systemtime_to_filetime(t: SystemTime) -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let ns = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos() / 100).unwrap_or(u64::MAX));
    EPOCH_DIFF_100NS.saturating_add(ns)
}

fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn decode_utf16le(bytes: &[u8]) -> Result<String, NetError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(NetError::Connection("odd-length UTF-16LE string".into()));
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16(&units).map_err(|_| NetError::Connection("invalid UTF-16LE string".into()))
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern == "*" || pattern == "*.*" {
        return true;
    }
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    wildcard_match_chars(&p, &t)
}

fn wildcard_match_chars(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_idx) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// Pure-Rust RFC 1320 MD4 & RFC 1321 MD5 / HMAC-MD5 for NTLMv2 client interop.
fn md4_digest(input: &[u8]) -> [u8; 16] {
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut state = [
        0x6745_2301u32,
        0xEFCD_AB89u32,
        0x98BA_DCFEu32,
        0x1032_5476u32,
    ];
    for chunk in msg.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (idx, word) in words.iter_mut().enumerate() {
            *word = u32::from_le_bytes(chunk[idx * 4..idx * 4 + 4].try_into().unwrap_or([0; 4]));
        }
        md4_round_block(&mut state, &words);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&state[0].to_le_bytes());
    out[4..8].copy_from_slice(&state[1].to_le_bytes());
    out[8..12].copy_from_slice(&state[2].to_le_bytes());
    out[12..16].copy_from_slice(&state[3].to_le_bytes());
    out
}

fn md4_round_block(state: &mut [u32; 4], words: &[u32; 16]) {
    let [mut lane0, mut lane1, mut lane2, mut lane3] = *state;
    for &idx in &[0, 4, 8, 12] {
        lane0 = lane0
            .wrapping_add((lane1 & lane2) | ((!lane1) & lane3))
            .wrapping_add(words[idx])
            .rotate_left(3);
        lane3 = lane3
            .wrapping_add((lane0 & lane1) | ((!lane0) & lane2))
            .wrapping_add(words[idx + 1])
            .rotate_left(7);
        lane2 = lane2
            .wrapping_add((lane3 & lane0) | ((!lane3) & lane1))
            .wrapping_add(words[idx + 2])
            .rotate_left(11);
        lane1 = lane1
            .wrapping_add((lane2 & lane3) | ((!lane2) & lane0))
            .wrapping_add(words[idx + 3])
            .rotate_left(19);
    }
    for idx in 0..4 {
        lane0 = lane0
            .wrapping_add((lane1 & lane2) | (lane1 & lane3) | (lane2 & lane3))
            .wrapping_add(words[idx])
            .wrapping_add(0x5A82_7999)
            .rotate_left(3);
        lane3 = lane3
            .wrapping_add((lane0 & lane1) | (lane0 & lane2) | (lane1 & lane2))
            .wrapping_add(words[idx + 4])
            .wrapping_add(0x5A82_7999)
            .rotate_left(5);
        lane2 = lane2
            .wrapping_add((lane3 & lane0) | (lane3 & lane1) | (lane0 & lane1))
            .wrapping_add(words[idx + 8])
            .wrapping_add(0x5A82_7999)
            .rotate_left(9);
        lane1 = lane1
            .wrapping_add((lane2 & lane3) | (lane2 & lane0) | (lane3 & lane0))
            .wrapping_add(words[idx + 12])
            .wrapping_add(0x5A82_7999)
            .rotate_left(13);
    }
    for &idx in &[0, 2, 1, 3] {
        lane0 = lane0
            .wrapping_add(lane1 ^ lane2 ^ lane3)
            .wrapping_add(words[idx])
            .wrapping_add(0x6ED9_EBA1)
            .rotate_left(3);
        lane3 = lane3
            .wrapping_add(lane0 ^ lane1 ^ lane2)
            .wrapping_add(words[idx + 8])
            .wrapping_add(0x6ED9_EBA1)
            .rotate_left(9);
        lane2 = lane2
            .wrapping_add(lane3 ^ lane0 ^ lane1)
            .wrapping_add(words[idx + 4])
            .wrapping_add(0x6ED9_EBA1)
            .rotate_left(11);
        lane1 = lane1
            .wrapping_add(lane2 ^ lane3 ^ lane0)
            .wrapping_add(words[idx + 12])
            .wrapping_add(0x6ED9_EBA1)
            .rotate_left(15);
    }
    state[0] = state[0].wrapping_add(lane0);
    state[1] = state[1].wrapping_add(lane1);
    state[2] = state[2].wrapping_add(lane2);
    state[3] = state[3].wrapping_add(lane3);
}

fn md5_digest(input: &[u8]) -> [u8; 16] {
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut state = [
        0x6745_2301u32,
        0xEFCD_AB89u32,
        0x98BA_DCFEu32,
        0x1032_5476u32,
    ];
    for chunk in msg.as_chunks::<64>().0 {
        let mut words = [0u32; 16];
        for (idx, word) in words.iter_mut().enumerate() {
            *word = u32::from_le_bytes(chunk[idx * 4..idx * 4 + 4].try_into().unwrap_or([0; 4]));
        }
        md5_round_block(&mut state, &words);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&state[0].to_le_bytes());
    out[4..8].copy_from_slice(&state[1].to_le_bytes());
    out[8..12].copy_from_slice(&state[2].to_le_bytes());
    out[12..16].copy_from_slice(&state[3].to_le_bytes());
    out
}

fn md5_round_block(state: &mut [u32; 4], words: &[u32; 16]) {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const ROUND_K: [u32; 64] = [
        0xd76a_a478,
        0xe8c7_b756,
        0x2420_70db,
        0xc1bd_ceee,
        0xf57c_0faf,
        0x4787_c62a,
        0xa830_4613,
        0xfd46_9501,
        0x6980_98d8,
        0x8b44_f7af,
        0xffff_5bb1,
        0x895c_d7be,
        0x6b90_1122,
        0xfd98_7193,
        0xa679_438e,
        0x49b4_0821,
        0xf61e_2562,
        0xc040_b340,
        0x265e_5a51,
        0xe9b6_c7aa,
        0xd62f_105d,
        0x0244_1453,
        0xd8a1_e681,
        0xe7d3_fbc8,
        0x21e1_cde6,
        0xc337_07d6,
        0xf4d5_0d87,
        0x455a_14ed,
        0xa9e3_e905,
        0xfcef_a3f8,
        0x676f_02d9,
        0x8d2a_4c8a,
        0xfffa_3942,
        0x8771_f681,
        0x6d9d_6122,
        0xfde5_380c,
        0xa4be_ea44,
        0x4bde_cfa9,
        0xf6bb_4b60,
        0xbebf_bc70,
        0x289b_7ec6,
        0xeaa1_27fa,
        0xd4ef_3085,
        0x0488_1d05,
        0xd9d4_d039,
        0xe6db_99e5,
        0x1fa2_7cf8,
        0xc4ac_5665,
        0xf429_2244,
        0x432a_ff97,
        0xab94_23a7,
        0xfc93_a039,
        0x655b_59c3,
        0x8f0c_cc92,
        0xffef_f47d,
        0x8584_5dd1,
        0x6fa8_7e4f,
        0xfe2c_e6e0,
        0xa301_4314,
        0x4e08_11a1,
        0xf753_7e82,
        0xbd3a_f235,
        0x2ad7_d2bb,
        0xeb86_d391,
    ];
    let [mut lane0, mut lane1, mut lane2, mut lane3] = *state;
    for step in 0..64 {
        let (func_val, word_idx) = match step {
            0..=15 => ((lane1 & lane2) | ((!lane1) & lane3), step),
            16..=31 => ((lane3 & lane1) | ((!lane3) & lane2), (5 * step + 1) % 16),
            32..=47 => (lane1 ^ lane2 ^ lane3, (3 * step + 5) % 16),
            _ => (lane2 ^ (lane1 | (!lane3)), (7 * step) % 16),
        };
        let next_lane3 = lane3;
        lane3 = lane2;
        lane2 = lane1;
        lane1 = lane1.wrapping_add(
            lane0
                .wrapping_add(func_val)
                .wrapping_add(ROUND_K[step])
                .wrapping_add(words[word_idx])
                .rotate_left(SHIFTS[step]),
        );
        lane0 = next_lane3;
    }
    state[0] = state[0].wrapping_add(lane0);
    state[1] = state[1].wrapping_add(lane1);
    state[2] = state[2].wrapping_add(lane2);
    state[3] = state[3].wrapping_add(lane3);
}

fn hmac_md5(key: &[u8], data: &[u8]) -> [u8; 16] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let digest = md5_digest(key);
        k_block[..16].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    for b in k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_hash = md5_digest(&inner);

    let mut outer = Vec::with_capacity(64 + 16);
    for b in k_block {
        outer.push(b ^ 0x5C);
    }
    outer.extend_from_slice(&inner_hash);
    md5_digest(&outer)
}
