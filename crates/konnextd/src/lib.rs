//! Konnext system daemon (`konnextd`) for full-KVM login/UAC/greeter control
//! and biometric unlock orchestration.

use std::path::{Path, PathBuf};

use konnext_core::store::CoreStore;
use konnext_platform::project_dirs;
use konnext_proto::APP_ID;
use konnext_proto::phase4::DaemonMode;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use thiserror::Error;
use zeroize::Zeroizing;

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("daemon store load failed: {0}")]
    Store(#[from] konnext_core::error::CoreError),
    #[error("daemon I/O error: {0}")]
    Io(#[from] std::io::Error),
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
    UnlockSessionWithChallenge { challenge_id: uuid::Uuid },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonIpcReply {
    pub ok: bool,
    pub mode: DaemonMode,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonCliAction {
    Run,
    PrintVersion,
    PrintHelp,
}

pub fn parse_daemon_args<I, S>(args: I) -> Result<DaemonCliAction, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    if let Some(arg) = args.into_iter().next() {
        let s = arg.into();
        return match s.as_str() {
            "--version" | "-V" => Ok(DaemonCliAction::PrintVersion),
            "--help" | "-h" => Ok(DaemonCliAction::PrintHelp),
            other => Err(format!("unrecognized konnextd option `{other}`")),
        };
    }
    Ok(DaemonCliAction::Run)
}

#[must_use]
pub fn version_text() -> String {
    format!("konnextd {} ({APP_ID})", env!("CARGO_PKG_VERSION"))
}

#[must_use]
pub fn help_text() -> String {
    format!(
        "konnextd {} ({APP_ID})\nUsage: konnextd [--version | --help]\n",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn daemon_cli_ipc_token_and_core_store_roundtrip() {
        assert_eq!(
            parse_daemon_args::<[&str; 0], &str>([]),
            Ok(DaemonCliAction::Run)
        );
        assert_eq!(
            parse_daemon_args(["--version"]),
            Ok(DaemonCliAction::PrintVersion)
        );
        assert_eq!(
            parse_daemon_args(["--help"]),
            Ok(DaemonCliAction::PrintHelp)
        );
        assert!(parse_daemon_args(["--unknown"]).is_err());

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
