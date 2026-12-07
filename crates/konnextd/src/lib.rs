//! Konnext system daemon (`konnextd`) for full-KVM login/UAC/greeter control
//! and biometric unlock orchestration over an authenticated local IPC channel.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use konnext_core::phone_unlock::{BiometricUnlockVerifier, PhoneUnlockError};
use konnext_core::store::CoreStore;
use konnext_platform::battery_power::execute_overview_action;
use konnext_platform::project_dirs;
use konnext_proto::desktop_deep::OverviewQuickAction;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::phase4::{BiometricUnlockChallenge, BiometricUnlockResponse, DaemonMode};
use konnext_proto::{APP_ID, Capability, CapabilitySet};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use thiserror::Error;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(5);
const IPC_MAC_CONTEXT: &str = "konnextd-ipc-auth-v1";

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("daemon store load failed: {0}")]
    Store(#[from] konnext_core::error::CoreError),
    #[error("daemon I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("daemon JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("daemon authentication failed: {0}")]
    Authentication(String),
    #[error("insecure IPC permissions on {0}")]
    InsecurePermissions(PathBuf),
    #[error("daemon unlock verification failed: {0}")]
    Unlock(#[from] PhoneUnlockError),
    #[error("daemon task error: {0}")]
    Task(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonIpcConfig {
    pub mode: DaemonMode,
    pub socket_path: PathBuf,
    pub auth_token_blake3: [u8; 32],
    pub allow_uac_elevation: bool,
    pub allow_greeter_kvm: bool,
}

impl Default for DaemonIpcConfig {
    fn default() -> Self {
        let socket_path = project_dirs().map_or_else(
            || PathBuf::from("/run/konnextd/ipc.sock"),
            |dirs| dirs.config_dir().join("konnextd.sock"),
        );
        Self {
            mode: DaemonMode::Off,
            socket_path,
            auth_token_blake3: [0u8; 32],
            allow_uac_elevation: false,
            allow_greeter_kvm: false,
        }
    }
}

impl DaemonIpcConfig {
    #[must_use]
    pub fn with_token(mode: DaemonMode, socket_path: PathBuf, secret: &Zeroizing<String>) -> Self {
        let auth_token_blake3 = *blake3::hash(secret.as_bytes()).as_bytes();
        Self {
            mode,
            socket_path,
            auth_token_blake3,
            allow_uac_elevation: mode == DaemonMode::SystemWide,
            allow_greeter_kvm: mode == DaemonMode::SystemWide,
        }
    }

    #[must_use]
    pub fn verify_token(&self, candidate: &[u8]) -> bool {
        let digest = *blake3::hash(candidate).as_bytes();
        bool::from(digest.ct_eq(&self.auth_token_blake3))
    }
}

pub fn load_mode_from_core_store(config_dir: &Path) -> Result<DaemonMode, DaemonError> {
    let store = CoreStore::load_or_init(config_dir)?;
    Ok(store.config.daemon_mode)
}

/// Load pinned peer fingerprints and their granted [`CapabilitySet`] from [`CoreStore`].
pub fn load_pinned_peers_from_core_store(
    config_dir: &Path,
) -> Result<HashMap<CertFingerprint, CapabilitySet>, DaemonError> {
    let store = CoreStore::load_or_init(config_dir)?;
    Ok(store
        .peers()
        .into_iter()
        .map(|p| (p.fingerprint, p.granted_caps))
        .collect())
}

pub async fn probe_ipc_socket_exists(socket_path: &Path) -> bool {
    let exists = tokio::fs::try_exists(socket_path).await.unwrap_or(false);
    tracing::debug!(path = %socket_path.display(), exists, "probed konnextd IPC socket");
    exists
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonIpcCommand {
    QueryStatus,
    SetMode(DaemonMode),
    InjectSecureDesktopKey { scancode: u32, pressed: bool },
    LockSession,
    UnlockSessionWithChallenge { challenge_id: Uuid },
}

/// Outcome classification returned by [`konnextd`](crate) for policy and OS execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonDispatchOutcome {
    Executed,
    AuthorizedHostUnavailable,
    RejectedMode,
    RejectedUntrustedPeer,
    RejectedCapability,
    RejectedChallenge,
}

/// Authenticated IPC request envelope sent from [`KonnextdClient`] to [`KonnextdServer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonIpcRequest {
    pub command: DaemonIpcCommand,
    pub peer_fp: Option<CertFingerprint>,
    pub biometric_response: Option<BiometricUnlockResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonIpcReply {
    pub ok: bool,
    pub authorized: bool,
    pub outcome: DaemonDispatchOutcome,
    pub mode: DaemonMode,
    pub detail: String,
}

/// Readiness summary of host OS `SystemWide` (`PAM`/`polkit`/`/dev/uinput`/greeter or `Winlogon`/`UAC`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct SystemWideBackendReadiness {
    pub os: &'static str,
    pub pam_available: bool,
    pub polkit_available: bool,
    pub uinput_available: bool,
    pub logind_available: bool,
    pub winlogon_uac_available: bool,
    pub detail: String,
}

/// CLI options parsed for `konnextd` daemon startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DaemonRunArgs {
    pub socket_path: Option<PathBuf>,
    pub mode: Option<DaemonMode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonCliAction {
    Run(DaemonRunArgs),
    PrintVersion,
    PrintHelp,
}

fn parse_daemon_mode_str(val: &str) -> Result<DaemonMode, String> {
    match val.trim().to_ascii_lowercase().as_str() {
        "off" => Ok(DaemonMode::Off),
        "simple" => Ok(DaemonMode::Simple),
        "system-wide" | "system_wide" | "systemwide" => Ok(DaemonMode::SystemWide),
        other => Err(format!(
            "invalid --mode value `{other}` (expected off, simple, or system-wide)"
        )),
    }
}

pub fn parse_daemon_args<I, S>(args: I) -> Result<DaemonCliAction, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut run = DaemonRunArgs::default();
    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--version" | "-V" => return Ok(DaemonCliAction::PrintVersion),
            "--help" | "-h" => return Ok(DaemonCliAction::PrintHelp),
            "--socket" => {
                let path = iter
                    .next()
                    .ok_or_else(|| "--socket requires a path argument".to_string())?;
                if path.is_empty() {
                    return Err("--socket path must not be empty".to_string());
                }
                run.socket_path = Some(PathBuf::from(path));
            }
            "--mode" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--mode requires off, simple, or system-wide".to_string())?;
                run.mode = Some(parse_daemon_mode_str(&raw)?);
            }
            other if other.starts_with("--socket=") => {
                let path = &other["--socket=".len()..];
                if path.is_empty() {
                    return Err("--socket path must not be empty".to_string());
                }
                run.socket_path = Some(PathBuf::from(path));
            }
            other if other.starts_with("--mode=") => {
                run.mode = Some(parse_daemon_mode_str(&other["--mode=".len()..])?);
            }
            other => return Err(format!("unrecognized konnextd option `{other}`")),
        }
    }
    Ok(DaemonCliAction::Run(run))
}

#[must_use]
pub fn version_text() -> String {
    format!("konnextd {} ({APP_ID})", env!("CARGO_PKG_VERSION"))
}

#[must_use]
pub fn help_text() -> String {
    format!(
        "konnextd {} ({APP_ID})\nUsage: konnextd [--version | --help | --socket <path> --mode <off|simple|system-wide>]\n",
        env!("CARGO_PKG_VERSION")
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum IpcAuthWire {
    Challenge {
        server_nonce: [u8; 32],
    },
    Response {
        client_nonce: [u8; 32],
        client_mac: [u8; 32],
    },
    Ack {
        ok: bool,
        server_mac: [u8; 32],
    },
}

fn derive_ipc_mac_key(secret: &Zeroizing<String>) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(blake3::derive_key(IPC_MAC_CONTEXT, secret.as_bytes()))
}

fn compute_client_mac(
    key: &[u8; 32],
    server_nonce: &[u8; 32],
    client_nonce: &[u8; 32],
) -> [u8; 32] {
    let mut msg = Vec::with_capacity(24 + 64);
    msg.extend_from_slice(b"konnextd-ipc-client-v1");
    msg.extend_from_slice(server_nonce);
    msg.extend_from_slice(client_nonce);
    *blake3::keyed_hash(key, &msg).as_bytes()
}

fn compute_server_mac(
    key: &[u8; 32],
    client_nonce: &[u8; 32],
    server_nonce: &[u8; 32],
) -> [u8; 32] {
    let mut msg = Vec::with_capacity(24 + 64);
    msg.extend_from_slice(b"konnextd-ipc-server-v1");
    msg.extend_from_slice(client_nonce);
    msg.extend_from_slice(server_nonce);
    *blake3::keyed_hash(key, &msg).as_bytes()
}

fn random_32_bytes() -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    out[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    out
}

fn random_hex_secret() -> Zeroizing<String> {
    let raw = random_32_bytes();
    let mut hex = String::with_capacity(64);
    for b in raw {
        let _ = write!(hex, "{b:02x}");
    }
    Zeroizing::new(hex)
}

#[cfg(unix)]
fn current_process_uid() -> Result<u32, DaemonError> {
    use std::os::unix::fs::MetadataExt as _;

    // On Linux `/proc/self` is owned by the process UID; elsewhere, create/stat a
    // private owner-checked temp file or fall back to checking the target's owner.
    if let Ok(meta) = std::fs::metadata("/proc/self") {
        return Ok(meta.uid());
    }
    let probe_path = std::env::temp_dir().join(format!(".konnextd-uid-{}", Uuid::new_v4()));
    write_owner_only_file(&probe_path, b"")?;
    let uid_res = std::fs::symlink_metadata(&probe_path).map(|m| m.uid());
    let _ = std::fs::remove_file(&probe_path);
    Ok(uid_res?)
}

#[cfg(unix)]
fn create_secure_parent_dir(dir: &Path) -> Result<(), DaemonError> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(DaemonError::InsecurePermissions(dir.to_path_buf()));
        }
        let my_uid = current_process_uid()?;
        if meta.uid() != my_uid {
            return Err(DaemonError::InsecurePermissions(dir.to_path_buf()));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn create_secure_parent_dir(dir: &Path) -> Result<(), DaemonError> {
    if !dir.as_os_str().is_empty() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

#[cfg(unix)]
fn verify_owner_only_file(path: &Path) -> Result<(), DaemonError> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(DaemonError::InsecurePermissions(path.to_path_buf()));
    }
    let my_uid = current_process_uid()?;
    if meta.uid() != my_uid || (meta.permissions().mode() & 0o077 != 0) {
        return Err(DaemonError::InsecurePermissions(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_owner_only_file(path: &Path) -> Result<(), DaemonError> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(DaemonError::InsecurePermissions(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(unix)]
fn write_owner_only_file(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn write_owner_only_file(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    use std::io::Write as _;

    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Load or create a `0700`/`0600` local IPC secret token at `secret_path`.
pub fn load_or_create_ipc_secret(secret_path: &Path) -> Result<Zeroizing<String>, DaemonError> {
    if let Some(parent) = secret_path.parent() {
        create_secure_parent_dir(parent)?;
    }
    if secret_path.exists() {
        verify_owner_only_file(secret_path)?;
        let raw = Zeroizing::new(std::fs::read_to_string(secret_path)?);
        let trimmed = Zeroizing::new(raw.trim().to_string());
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(DaemonError::Authentication(
                "IPC secret file is empty or contains control characters".into(),
            ));
        }
        return Ok(trimmed);
    }

    let secret = random_hex_secret();
    write_owner_only_file(secret_path, secret.as_bytes())?;
    Ok(secret)
}

async fn write_ipc_json<S, T>(stream: &mut S, msg: &T) -> Result<(), DaemonError>
where
    S: tokio::io::AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = serde_json::to_vec(msg)?;
    let len = u32::try_from(payload.len())
        .map_err(|_| DaemonError::Authentication("IPC frame exceeds u32 length".into()))?;
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(DaemonError::Authentication(
            "IPC frame exceeds maximum allowed size".into(),
        ));
    }
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.write_all(&len.to_be_bytes()))
        .await
        .map_err(|_| {
            DaemonError::Io(io::Error::new(io::ErrorKind::TimedOut, "IPC write timeout"))
        })??;
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.write_all(&payload))
        .await
        .map_err(|_| {
            DaemonError::Io(io::Error::new(io::ErrorKind::TimedOut, "IPC write timeout"))
        })??;
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.flush())
        .await
        .map_err(|_| {
            DaemonError::Io(io::Error::new(io::ErrorKind::TimedOut, "IPC flush timeout"))
        })??;
    Ok(())
}

async fn read_ipc_json<S, T>(stream: &mut S) -> Result<T, DaemonError>
where
    S: tokio::io::AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.read_exact(&mut len_buf))
        .await
        .map_err(|_| {
            DaemonError::Io(io::Error::new(io::ErrorKind::TimedOut, "IPC read timeout"))
        })??;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_IPC_FRAME_BYTES {
        return Err(DaemonError::Authentication(format!(
            "invalid IPC frame length {len}"
        )));
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(IPC_IO_TIMEOUT, stream.read_exact(&mut buf))
        .await
        .map_err(|_| {
            DaemonError::Io(io::Error::new(io::ErrorKind::TimedOut, "IPC read timeout"))
        })??;
    Ok(serde_json::from_slice(&buf)?)
}

async fn server_mutual_auth<S>(stream: &mut S, mac_key: &[u8; 32]) -> Result<(), DaemonError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let server_nonce = random_32_bytes();
    write_ipc_json(stream, &IpcAuthWire::Challenge { server_nonce }).await?;

    let IpcAuthWire::Response {
        client_nonce,
        client_mac,
    } = read_ipc_json(stream).await?
    else {
        return Err(DaemonError::Authentication(
            "expected client auth response".into(),
        ));
    };

    let expected_client_mac = compute_client_mac(mac_key, &server_nonce, &client_nonce);
    if !bool::from(client_mac.ct_eq(&expected_client_mac)) {
        let _ = write_ipc_json(
            stream,
            &IpcAuthWire::Ack {
                ok: false,
                server_mac: [0u8; 32],
            },
        )
        .await;
        return Err(DaemonError::Authentication(
            "client IPC challenge-response MAC mismatch".into(),
        ));
    }

    let server_mac = compute_server_mac(mac_key, &client_nonce, &server_nonce);
    write_ipc_json(
        stream,
        &IpcAuthWire::Ack {
            ok: true,
            server_mac,
        },
    )
    .await?;
    Ok(())
}

async fn client_mutual_auth<S>(stream: &mut S, mac_key: &[u8; 32]) -> Result<(), DaemonError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let IpcAuthWire::Challenge { server_nonce } = read_ipc_json(stream).await? else {
        return Err(DaemonError::Authentication(
            "expected server auth challenge".into(),
        ));
    };
    let client_nonce = random_32_bytes();
    let client_mac = compute_client_mac(mac_key, &server_nonce, &client_nonce);
    write_ipc_json(
        stream,
        &IpcAuthWire::Response {
            client_nonce,
            client_mac,
        },
    )
    .await?;

    let IpcAuthWire::Ack { ok, server_mac } = read_ipc_json(stream).await? else {
        return Err(DaemonError::Authentication(
            "expected server auth ack".into(),
        ));
    };
    if !ok {
        return Err(DaemonError::Authentication(
            "daemon rejected IPC client authentication".into(),
        ));
    }
    let expected_server_mac = compute_server_mac(mac_key, &client_nonce, &server_nonce);
    if !bool::from(server_mac.ct_eq(&expected_server_mac)) {
        return Err(DaemonError::Authentication(
            "daemon server authentication MAC mismatch".into(),
        ));
    }
    Ok(())
}

/// Probe real host `SystemWide` privilege / greeter / UAC capabilities without panicking in CI.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
    allow(clippy::unused_async)
)]
pub async fn probe_system_wide_readiness() -> SystemWideBackendReadiness {
    #[cfg(target_os = "linux")]
    {
        tokio::task::spawn_blocking(probe_linux_system_wide)
            .await
            .unwrap_or_else(|e| SystemWideBackendReadiness {
                os: "linux",
                pam_available: false,
                polkit_available: false,
                uinput_available: false,
                logind_available: false,
                winlogon_uac_available: false,
                detail: format!("linux system-wide probe failed: {e}"),
            })
    }
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(probe_windows_system_wide)
            .await
            .unwrap_or_else(|e| SystemWideBackendReadiness {
                os: "windows",
                pam_available: false,
                polkit_available: false,
                uinput_available: false,
                logind_available: false,
                winlogon_uac_available: false,
                detail: format!("windows system-wide probe failed: {e}"),
            })
    }
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(probe_macos_system_wide)
            .await
            .unwrap_or_else(|e| SystemWideBackendReadiness {
                os: "macos",
                pam_available: false,
                polkit_available: false,
                uinput_available: false,
                logind_available: false,
                winlogon_uac_available: false,
                detail: format!("macOS system-wide probe failed: {e}"),
            })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        SystemWideBackendReadiness {
            os: std::env::consts::OS,
            pam_available: false,
            polkit_available: false,
            uinput_available: false,
            logind_available: false,
            winlogon_uac_available: false,
            detail: "konnextd system-wide service is desktop-only".to_string(),
        }
    }
}

#[cfg(target_os = "macos")]
fn probe_macos_system_wide() -> SystemWideBackendReadiness {
    SystemWideBackendReadiness {
        os: "macos",
        pam_available: Path::new("/etc/pam.d/authorization").exists(),
        polkit_available: false,
        uinput_available: false,
        logind_available: false,
        winlogon_uac_available: false,
        detail: "macOS Authorization Services / PAM probe".to_string(),
    }
}

#[cfg(target_os = "linux")]
fn probe_linux_system_wide() -> SystemWideBackendReadiness {
    let pam_available = Path::new("/etc/pam.d/common-auth").exists()
        || Path::new("/etc/pam.d/system-auth").exists();
    let uinput_available = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_ok();
    let polkit_available =
        Path::new("/usr/bin/pkcheck").exists() || Path::new("/usr/share/polkit-1").exists();
    let logind_available = Path::new("/run/systemd/seats").exists()
        || Path::new("/usr/bin/loginctl").exists()
        || Path::new("/bin/loginctl").exists();
    let detail = format!(
        "pam={pam_available}, polkit={polkit_available}, uinput_writable={uinput_available}, logind={logind_available}"
    );
    SystemWideBackendReadiness {
        os: "linux",
        pam_available,
        polkit_available,
        uinput_available,
        logind_available,
        winlogon_uac_available: false,
        detail,
    }
}

#[cfg(target_os = "windows")]
fn probe_windows_system_wide() -> SystemWideBackendReadiness {
    let (winlogon_uac_available, detail) =
        konnext_platform::biometric_os::probe_winlogon_uac_readiness();
    SystemWideBackendReadiness {
        os: "windows",
        pam_available: false,
        polkit_available: false,
        uinput_available: false,
        logind_available: false,
        winlogon_uac_available,
        detail,
    }
}

#[derive(Debug)]
struct DaemonRuntimeState {
    mode: DaemonMode,
    pinned_peers: HashMap<CertFingerprint, CapabilitySet>,
    verifier: BiometricUnlockVerifier,
    requester_fp: CertFingerprint,
}

fn now_millis() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

fn dispatch_secure_desktop_key(scancode: u32, pressed: bool) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .map_err(|e| format!("/dev/uinput unavailable: {e}"))?;
        // Write standard Linux `struct input_event` (`timeval` + `EV_KEY=1` + `code` + `value`).
        let mut ev = [0u8; 24];
        ev[16..18].copy_from_slice(&1u16.to_ne_bytes());
        let key_code = u16::try_from(scancode).unwrap_or(0);
        ev[18..20].copy_from_slice(&key_code.to_ne_bytes());
        let val: i32 = i32::from(pressed);
        ev[20..24].copy_from_slice(&val.to_ne_bytes());
        file.write_all(&ev)
            .map_err(|e| format!("/dev/uinput write failed: {e}"))?;
        Ok(format!(
            "injected uinput scancode {scancode} pressed={pressed}"
        ))
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (scancode, pressed);
        Err("Windows Winlogon/UAC SAS injection requires SYSTEM service elevation".into())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (scancode, pressed);
        Err(
            "secure desktop key injection requires Linux /dev/uinput or Windows konnextd service"
                .into(),
        )
    }
}

fn dispatch_greeter_unlock() -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let session_id = std::env::var("XDG_SESSION_ID").unwrap_or_default();
        if session_id.trim().is_empty() {
            return Err(
                "no active XDG_SESSION_ID / PAM greeter session in current environment".into(),
            );
        }
        let out = std::process::Command::new("loginctl")
            .args(["unlock-session", session_id.trim()])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("loginctl spawn failed: {e}"))?;
        if out.status.success() {
            Ok(format!("unlocked logind session {}", session_id.trim()))
        } else {
            Err(format!(
                "loginctl unlock-session failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
    #[cfg(target_os = "windows")]
    {
        Err("Windows Credential Provider unlock requires active Winlogon service session".into())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Err("system-wide greeter unlock unavailable on this OS".into())
    }
}

fn check_pinned_capability(
    state: &DaemonRuntimeState,
    peer_fp: Option<CertFingerprint>,
    required_cap: Capability,
) -> Result<(CertFingerprint, CapabilitySet), DaemonIpcReply> {
    let Some(fp) = peer_fp else {
        return Err(DaemonIpcReply {
            ok: false,
            authorized: false,
            outcome: DaemonDispatchOutcome::RejectedUntrustedPeer,
            mode: state.mode,
            detail: "peer fingerprint is required for privileged daemon operation".into(),
        });
    };
    let Some(&caps) = state.pinned_peers.get(&fp) else {
        return Err(DaemonIpcReply {
            ok: false,
            authorized: false,
            outcome: DaemonDispatchOutcome::RejectedUntrustedPeer,
            mode: state.mode,
            detail: format!("peer {fp:?} is not in pinned allowlist"),
        });
    };
    if let Err(err) = caps.require(required_cap) {
        return Err(DaemonIpcReply {
            ok: false,
            authorized: false,
            outcome: DaemonDispatchOutcome::RejectedCapability,
            mode: state.mode,
            detail: err.to_string(),
        });
    }
    Ok((fp, caps))
}

fn poisoned_reply() -> DaemonIpcReply {
    DaemonIpcReply {
        ok: false,
        authorized: false,
        outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
        mode: DaemonMode::Off,
        detail: "daemon state lock poisoned".into(),
    }
}

async fn handle_lock_session(
    state: Arc<RwLock<DaemonRuntimeState>>,
    peer_fp: Option<CertFingerprint>,
) -> DaemonIpcReply {
    let mode = {
        let Ok(guard) = state.read() else {
            return poisoned_reply();
        };
        if guard.mode == DaemonMode::Off {
            return DaemonIpcReply {
                ok: false,
                authorized: false,
                outcome: DaemonDispatchOutcome::RejectedMode,
                mode: guard.mode,
                detail: "LockSession rejected: daemon mode is Off".into(),
            };
        }
        if let Some(fp) = peer_fp {
            let Some(&caps) = guard.pinned_peers.get(&fp) else {
                return DaemonIpcReply {
                    ok: false,
                    authorized: false,
                    outcome: DaemonDispatchOutcome::RejectedUntrustedPeer,
                    mode: guard.mode,
                    detail: format!("peer {fp:?} not in pinned allowlist"),
                };
            };
            if !caps.contains(Capability::Power) && !caps.contains(Capability::Unlock) {
                return DaemonIpcReply {
                    ok: false,
                    authorized: false,
                    outcome: DaemonDispatchOutcome::RejectedCapability,
                    mode: guard.mode,
                    detail: "peer lacks Power or Unlock capability for LockSession".into(),
                };
            }
        }
        guard.mode
    };
    let exec =
        tokio::task::spawn_blocking(|| execute_overview_action(OverviewQuickAction::LockScreen))
            .await;
    match exec {
        Ok(Ok(())) => DaemonIpcReply {
            ok: true,
            authorized: true,
            outcome: DaemonDispatchOutcome::Executed,
            mode,
            detail: "session locked".into(),
        },
        Ok(Err(err)) => DaemonIpcReply {
            ok: false,
            authorized: true,
            outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
            mode,
            detail: format!("session lock authorized; host unavailable: {err}"),
        },
        Err(err) => DaemonIpcReply {
            ok: false,
            authorized: true,
            outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
            mode,
            detail: format!("session lock task failed: {err}"),
        },
    }
}

async fn handle_inject_key(
    state: Arc<RwLock<DaemonRuntimeState>>,
    peer_fp: Option<CertFingerprint>,
    scancode: u32,
    pressed: bool,
) -> DaemonIpcReply {
    let mode = {
        let Ok(guard) = state.read() else {
            return poisoned_reply();
        };
        if guard.mode != DaemonMode::SystemWide {
            return DaemonIpcReply {
                ok: false,
                authorized: false,
                outcome: DaemonDispatchOutcome::RejectedMode,
                mode: guard.mode,
                detail: "InjectSecureDesktopKey requires SystemWide mode".into(),
            };
        }
        if let Err(reply) = check_pinned_capability(&guard, peer_fp, Capability::Kvm) {
            return reply;
        }
        guard.mode
    };
    let exec =
        tokio::task::spawn_blocking(move || dispatch_secure_desktop_key(scancode, pressed)).await;
    match exec {
        Ok(Ok(detail)) => DaemonIpcReply {
            ok: true,
            authorized: true,
            outcome: DaemonDispatchOutcome::Executed,
            mode,
            detail,
        },
        Ok(Err(detail)) => DaemonIpcReply {
            ok: false,
            authorized: true,
            outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
            mode,
            detail,
        },
        Err(err) => DaemonIpcReply {
            ok: false,
            authorized: true,
            outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
            mode,
            detail: err.to_string(),
        },
    }
}

async fn handle_unlock_session(
    state: Arc<RwLock<DaemonRuntimeState>>,
    peer_fp: Option<CertFingerprint>,
    challenge_id: Uuid,
    biometric_response: Option<&BiometricUnlockResponse>,
) -> DaemonIpcReply {
    let mode = {
        let Ok(mut guard) = state.write() else {
            return poisoned_reply();
        };
        if guard.mode != DaemonMode::SystemWide {
            return DaemonIpcReply {
                ok: false,
                authorized: false,
                outcome: DaemonDispatchOutcome::RejectedMode,
                mode: guard.mode,
                detail: "UnlockSessionWithChallenge requires SystemWide mode".into(),
            };
        }
        let (fp, caps) = match check_pinned_capability(&guard, peer_fp, Capability::Unlock) {
            Ok(v) => v,
            Err(reply) => return reply,
        };
        let Some(resp) = biometric_response else {
            return DaemonIpcReply {
                ok: false,
                authorized: false,
                outcome: DaemonDispatchOutcome::RejectedChallenge,
                mode: guard.mode,
                detail: "missing BiometricUnlockResponse".into(),
            };
        };
        if resp.challenge_id != challenge_id {
            return DaemonIpcReply {
                ok: false,
                authorized: false,
                outcome: DaemonDispatchOutcome::RejectedChallenge,
                mode: guard.mode,
                detail: "challenge_id mismatch between command and signed response".into(),
            };
        }
        if let Err(err) = guard.verifier.verify_response(resp, fp, caps, now_millis()) {
            return DaemonIpcReply {
                ok: false,
                authorized: false,
                outcome: DaemonDispatchOutcome::RejectedChallenge,
                mode: guard.mode,
                detail: err.to_string(),
            };
        }
        guard.mode
    };
    let exec = tokio::task::spawn_blocking(dispatch_greeter_unlock).await;
    match exec {
        Ok(Ok(detail)) => DaemonIpcReply {
            ok: true,
            authorized: true,
            outcome: DaemonDispatchOutcome::Executed,
            mode,
            detail,
        },
        Ok(Err(detail)) => DaemonIpcReply {
            ok: false,
            authorized: true,
            outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
            mode,
            detail,
        },
        Err(err) => DaemonIpcReply {
            ok: false,
            authorized: true,
            outcome: DaemonDispatchOutcome::AuthorizedHostUnavailable,
            mode,
            detail: err.to_string(),
        },
    }
}

async fn handle_ipc_request(
    state: Arc<RwLock<DaemonRuntimeState>>,
    req: DaemonIpcRequest,
) -> DaemonIpcReply {
    match req.command {
        DaemonIpcCommand::QueryStatus => {
            let mode = state.read().map_or(DaemonMode::Off, |g| g.mode);
            let readiness = probe_system_wide_readiness().await;
            DaemonIpcReply {
                ok: true,
                authorized: true,
                outcome: DaemonDispatchOutcome::Executed,
                mode,
                detail: format!("mode={mode:?}; {}", readiness.detail),
            }
        }
        DaemonIpcCommand::SetMode(new_mode) => {
            if let Ok(mut guard) = state.write() {
                guard.mode = new_mode;
                DaemonIpcReply {
                    ok: true,
                    authorized: true,
                    outcome: DaemonDispatchOutcome::Executed,
                    mode: new_mode,
                    detail: format!("daemon mode updated to {new_mode:?}"),
                }
            } else {
                poisoned_reply()
            }
        }
        DaemonIpcCommand::LockSession => handle_lock_session(state, req.peer_fp).await,
        DaemonIpcCommand::InjectSecureDesktopKey { scancode, pressed } => {
            handle_inject_key(state, req.peer_fp, scancode, pressed).await
        }
        DaemonIpcCommand::UnlockSessionWithChallenge { challenge_id } => {
            handle_unlock_session(
                state,
                req.peer_fp,
                challenge_id,
                req.biometric_response.as_ref(),
            )
            .await
        }
    }
}

async fn serve_authenticated_client<S>(
    mut stream: S,
    mac_key: Arc<Zeroizing<[u8; 32]>>,
    state: Arc<RwLock<DaemonRuntimeState>>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    if let Err(err) = server_mutual_auth(&mut stream, &mac_key).await {
        tracing::warn!("konnextd rejected IPC client auth: {err}");
        return;
    }

    while let Ok(req) = read_ipc_json::<S, DaemonIpcRequest>(&mut stream).await {
        let reply = handle_ipc_request(Arc::clone(&state), req).await;
        if write_ipc_json(&mut stream, &reply).await.is_err() {
            break;
        }
    }
}

#[cfg(unix)]
async fn prepare_unix_socket_path(socket_path: &Path) -> Result<(), DaemonError> {
    use std::os::unix::fs::FileTypeExt as _;

    if let Some(parent) = socket_path.parent() {
        create_secure_parent_dir(parent)?;
    }
    match tokio::fs::symlink_metadata(socket_path).await {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
                return Err(DaemonError::InsecurePermissions(socket_path.to_path_buf()));
            }
            match tokio::net::UnixStream::connect(socket_path).await {
                Ok(_) => {
                    return Err(DaemonError::Io(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("konnextd socket {} already active", socket_path.display()),
                    )));
                }
                Err(_) => {
                    tokio::fs::remove_file(socket_path).await?;
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

#[cfg(unix)]
async fn start_unix_ipc_server(
    socket_path: &Path,
    mac_key: Arc<Zeroizing<[u8; 32]>>,
    state: Arc<RwLock<DaemonRuntimeState>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(String, JoinHandle<()>), DaemonError> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use tokio::net::UnixListener;

    prepare_unix_socket_path(socket_path).await?;
    let listener = UnixListener::bind(socket_path)?;
    tokio::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600)).await?;
    let my_uid = tokio::fs::symlink_metadata(socket_path).await?.uid();
    let endpoint_display = socket_path.display().to_string();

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
                    let Ok((stream, _)) = accepted else {
                        continue;
                    };
                    let Ok(cred) = stream.peer_cred() else {
                        continue;
                    };
                    if cred.uid() != my_uid {
                        tracing::warn!(peer_uid = cred.uid(), my_uid, "rejected IPC client with mismatched UID");
                        continue;
                    }
                    let key = Arc::clone(&mac_key);
                    let st = Arc::clone(&state);
                    conns.spawn(async move {
                        serve_authenticated_client(stream, key, st).await;
                    });
                }
            }
        }
        conns.abort_all();
        while conns.join_next().await.is_some() {}
    });

    Ok((endpoint_display, task))
}

#[cfg(not(unix))]
async fn start_tcp_ipc_server(
    socket_path: &Path,
    mac_key: Arc<Zeroizing<[u8; 32]>>,
    state: Arc<RwLock<DaemonRuntimeState>>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(String, JoinHandle<()>), DaemonError> {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use tokio::net::TcpListener;

    if let Some(parent) = socket_path.parent() {
        create_secure_parent_dir(parent)?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(socket_path)
        && meta.file_type().is_symlink()
    {
        return Err(DaemonError::InsecurePermissions(socket_path.to_path_buf()));
    }
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    std::fs::write(socket_path, local_addr.to_string())?;
    let endpoint_display = local_addr.to_string();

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
                    if !peer_addr.ip().is_loopback() {
                        continue;
                    }
                    let key = Arc::clone(&mac_key);
                    let st = Arc::clone(&state);
                    conns.spawn(async move {
                        serve_authenticated_client(stream, key, st).await;
                    });
                }
            }
        }
        conns.abort_all();
        while conns.join_next().await.is_some() {}
    });

    Ok((endpoint_display, task))
}

/// Authenticated local IPC daemon server (`UnixListener` on Unix, `127.0.0.1:0` on Windows).
pub struct KonnextdServer;

impl KonnextdServer {
    pub async fn start(
        config: DaemonIpcConfig,
        secret: Zeroizing<String>,
        pinned_peers: HashMap<CertFingerprint, CapabilitySet>,
    ) -> Result<KonnextdServerHandle, DaemonError> {
        if secret.is_empty() || secret.chars().any(char::is_control) {
            return Err(DaemonError::Authentication(
                "daemon IPC secret must be non-empty without control chars".into(),
            ));
        }

        let mac_key = Arc::new(derive_ipc_mac_key(&secret));
        let state = Arc::new(RwLock::new(DaemonRuntimeState {
            mode: config.mode,
            pinned_peers,
            verifier: BiometricUnlockVerifier::new(),
            requester_fp: CertFingerprint(*blake3::hash(APP_ID.as_bytes()).as_bytes()),
        }));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        #[cfg(unix)]
        let (endpoint_display, task) =
            start_unix_ipc_server(&config.socket_path, mac_key, state.clone(), shutdown_rx).await?;
        #[cfg(not(unix))]
        let (endpoint_display, task) =
            start_tcp_ipc_server(&config.socket_path, mac_key, state.clone(), shutdown_rx).await?;

        Ok(KonnextdServerHandle {
            endpoint_display,
            cleanup_path: config.socket_path,
            state,
            shutdown_tx,
            task,
        })
    }
}

/// Handle to a running [`KonnextdServer`].
#[derive(Debug)]
pub struct KonnextdServerHandle {
    endpoint_display: String,
    cleanup_path: PathBuf,
    state: Arc<RwLock<DaemonRuntimeState>>,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl KonnextdServerHandle {
    #[must_use]
    pub fn endpoint_display(&self) -> &str {
        &self.endpoint_display
    }

    pub fn set_peer_caps(&self, fp: CertFingerprint, caps: CapabilitySet) {
        if let Ok(mut guard) = self.state.write() {
            guard.pinned_peers.insert(fp, caps);
        }
    }

    pub fn issue_unlock_challenge(
        &self,
        expected_signer_fp: CertFingerprint,
        ttl_ms: u64,
        reason: impl Into<String>,
        now_ms: u64,
    ) -> Result<BiometricUnlockChallenge, DaemonError> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| DaemonError::Task("daemon state lock poisoned".into()))?;
        let requester_fp = guard.requester_fp;
        Ok(guard.verifier.issue_challenge(
            requester_fp,
            expected_signer_fp,
            ttl_ms,
            reason,
            now_ms,
        )?)
    }

    pub async fn shutdown(self) -> Result<(), DaemonError> {
        let _ = self.shutdown_tx.send(true);
        let res = self
            .task
            .await
            .map_err(|e| DaemonError::Task(format!("konnextd accept loop join error: {e}")));
        let _ = std::fs::remove_file(&self.cleanup_path);
        res
    }
}

#[derive(Debug)]
enum ClientStream {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(not(unix))]
    Tcp(tokio::net::TcpStream),
}

/// Authenticated IPC client communicating with [`KonnextdServer`].
#[derive(Debug)]
pub struct KonnextdClient {
    stream: ClientStream,
}

impl KonnextdClient {
    /// Connect to `socket_path` and run mutual `blake3::keyed_hash` challenge-response auth.
    pub async fn connect(
        socket_path: &Path,
        secret: &Zeroizing<String>,
    ) -> Result<Self, DaemonError> {
        let mac_key = derive_ipc_mac_key(secret);

        #[cfg(unix)]
        let mut stream = {
            let mut s = tokio::net::UnixStream::connect(socket_path).await?;
            client_mutual_auth(&mut s, &mac_key).await?;
            ClientStream::Unix(s)
        };

        #[cfg(not(unix))]
        let mut stream = {
            let raw = std::fs::read_to_string(socket_path)?;
            let addr: std::net::SocketAddr = raw.trim().parse().map_err(|e| {
                DaemonError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid konnextd port file {}: {e}", socket_path.display()),
                ))
            })?;
            if !addr.ip().is_loopback() {
                return Err(DaemonError::Authentication(
                    "refusing non-loopback konnextd IPC endpoint".into(),
                ));
            }
            let mut s = tokio::net::TcpStream::connect(addr).await?;
            client_mutual_auth(&mut s, &mac_key).await?;
            ClientStream::Tcp(s)
        };

        let _ = &mut stream;
        Ok(Self { stream })
    }

    pub async fn send(&mut self, req: DaemonIpcRequest) -> Result<DaemonIpcReply, DaemonError> {
        match &mut self.stream {
            #[cfg(unix)]
            ClientStream::Unix(s) => {
                write_ipc_json(s, &req).await?;
                read_ipc_json(s).await
            }
            #[cfg(not(unix))]
            ClientStream::Tcp(s) => {
                write_ipc_json(s, &req).await?;
                read_ipc_json(s).await
            }
        }
    }

    pub async fn query_status(&mut self) -> Result<DaemonIpcReply, DaemonError> {
        self.send(DaemonIpcRequest {
            command: DaemonIpcCommand::QueryStatus,
            peer_fp: None,
            biometric_response: None,
        })
        .await
    }

    pub async fn set_mode(&mut self, mode: DaemonMode) -> Result<DaemonIpcReply, DaemonError> {
        self.send(DaemonIpcRequest {
            command: DaemonIpcCommand::SetMode(mode),
            peer_fp: None,
            biometric_response: None,
        })
        .await
    }

    pub async fn lock_session(
        &mut self,
        peer_fp: Option<CertFingerprint>,
    ) -> Result<DaemonIpcReply, DaemonError> {
        self.send(DaemonIpcRequest {
            command: DaemonIpcCommand::LockSession,
            peer_fp,
            biometric_response: None,
        })
        .await
    }

    pub async fn inject_secure_desktop_key(
        &mut self,
        peer_fp: CertFingerprint,
        scancode: u32,
        pressed: bool,
    ) -> Result<DaemonIpcReply, DaemonError> {
        self.send(DaemonIpcRequest {
            command: DaemonIpcCommand::InjectSecureDesktopKey { scancode, pressed },
            peer_fp: Some(peer_fp),
            biometric_response: None,
        })
        .await
    }

    pub async fn unlock_session(
        &mut self,
        peer_fp: Option<CertFingerprint>,
        challenge_id: Uuid,
        biometric_response: Option<BiometricUnlockResponse>,
    ) -> Result<DaemonIpcReply, DaemonError> {
        self.send(DaemonIpcRequest {
            command: DaemonIpcCommand::UnlockSessionWithChallenge { challenge_id },
            peer_fp,
            biometric_response,
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn daemon_cli_ipc_token_and_core_store_roundtrip() {
        assert_eq!(
            parse_daemon_args::<[&str; 0], &str>([]),
            Ok(DaemonCliAction::Run(DaemonRunArgs::default()))
        );
        assert_eq!(
            parse_daemon_args(["--version"]),
            Ok(DaemonCliAction::PrintVersion)
        );
        assert_eq!(
            parse_daemon_args(["--help"]),
            Ok(DaemonCliAction::PrintHelp)
        );
        assert_eq!(
            parse_daemon_args(["--socket", "/tmp/k.sock", "--mode", "system-wide"]),
            Ok(DaemonCliAction::Run(DaemonRunArgs {
                socket_path: Some(PathBuf::from("/tmp/k.sock")),
                mode: Some(DaemonMode::SystemWide),
            }))
        );
        assert!(parse_daemon_args(["--unknown"]).is_err());
        assert!(parse_daemon_args(["--mode", "bogus"]).is_err());

        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            load_mode_from_core_store(dir.path()).expect("load default mode"),
            DaemonMode::Off
        );

        let secret = Zeroizing::new("super-secret-ipc-token".to_string());
        let sock = dir.path().join("konnextd.sock");
        let cfg = DaemonIpcConfig::with_token(DaemonMode::SystemWide, sock.clone(), &secret);
        assert!(cfg.verify_token(b"super-secret-ipc-token"));
        assert!(!cfg.verify_token(b"wrong-token"));
        assert!(!probe_ipc_socket_exists(&sock).await);

        let json = serde_json::to_string(&cfg).expect("serialize daemon ipc config");
        let parsed: DaemonIpcConfig =
            serde_json::from_str(&json).expect("deserialize daemon ipc config");
        assert_eq!(parsed, cfg);
        assert_eq!(DaemonIpcConfig::default().mode, DaemonMode::Off);
    }
}
