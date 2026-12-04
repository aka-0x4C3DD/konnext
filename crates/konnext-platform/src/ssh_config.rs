//! Managed `~/.ssh/config` `Host konnext` block writer and remover.
//!
//! Enforces strict STRIDE guardrails:
//! - Only loopback, RFC1918/ULA/link-local, or explicitly enabled Tailscale CGNAT IPs.
//! - Explicit non-zero TCP port (`1..=65535`).
//! - `0600` Unix permissions on any referenced `IdentityFile` and on `~/.ssh/config`.
//! - Zero SSH option-injection characters (`\n`, `\r`, `\0`, `;`, quotes, directive tokens).

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use crate::error::PlatformError;

const BLOCK_BEGIN: &str = "# >>> konnext managed ssh block";
const BLOCK_END: &str = "# <<< konnext managed ssh block";

/// Parameters for a managed SSH host block in `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshHostConfig {
    pub host_alias: String,
    pub host_ip: IpAddr,
    pub port: u16,
    pub user: String,
    pub identity_file: Option<PathBuf>,
    pub allow_tailscale_cgnat: bool,
}

fn invalid_input(msg: impl Into<String>) -> PlatformError {
    PlatformError::Io(io::Error::new(io::ErrorKind::InvalidInput, msg.into()))
}

/// Returns the user's default `~/.ssh/config` path.
pub fn default_ssh_config_path() -> Result<PathBuf, PlatformError> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            PlatformError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "HOME/USERPROFILE environment variable is not set",
            ))
        })?;
    Ok(home.join(".ssh").join("config"))
}

fn is_cgnat_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (b & 0b1100_0000) == 64
}

fn is_allowed_v4(ip: Ipv4Addr, allow_tailscale_cgnat: bool) -> bool {
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() || ip.is_documentation() {
        return false;
    }
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (allow_tailscale_cgnat && is_cgnat_v4(ip))
}

fn is_allowed_v6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let first_seg = ip.segments()[0];
    let is_ula = (first_seg & 0xfe00) == 0xfc00;
    let is_link_local = (first_seg & 0xffc0) == 0xfe80;
    ip.is_loopback() || is_ula || is_link_local
}

fn is_ssh_directive_keyword(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "proxycommand"
            | "localcommand"
            | "permitlocalcommand"
            | "remotecommand"
            | "match"
            | "include"
            | "host"
            | "hostname"
            | "identityfile"
            | "knownhostscommand"
    )
}

fn validate_ssh_token(value: &str, label: &str, allow_at: bool) -> Result<(), PlatformError> {
    if value.is_empty() || value.len() > 64 {
        return Err(invalid_input(format!(
            "{label} must be 1..=64 ASCII characters"
        )));
    }
    if is_ssh_directive_keyword(value) {
        return Err(invalid_input(format!(
            "{label} `{value}` cannot match an OpenSSH directive keyword"
        )));
    }
    let valid = value.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') || (allow_at && c == '@')
    });
    if !valid {
        return Err(invalid_input(format!(
            "{label} `{value}` contains forbidden characters"
        )));
    }
    Ok(())
}

fn validate_identity_file(path: &Path) -> Result<String, PlatformError> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw
        .iter()
        .any(|&b| b == 0 || b == b'\n' || b == b'\r' || b == b'"')
    {
        return Err(invalid_input(
            "identity_file path contains forbidden control or quote characters",
        ));
    }
    let canon = fs::canonicalize(path)?;
    let meta = fs::metadata(&canon)?;
    if !meta.is_file() {
        return Err(invalid_input(format!(
            "identity_file {} is not a regular file",
            canon.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if (meta.permissions().mode() & 0o077) != 0 {
            return Err(PlatformError::InsecurePermissions(path.to_path_buf()));
        }
    }
    canon
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid_input("identity_file path must be valid UTF-8"))
}

/// Validates `cfg` and renders the delimited OpenSSH `Host` stanza.
pub fn render_managed_ssh_block(cfg: &SshHostConfig) -> Result<String, PlatformError> {
    validate_ssh_token(&cfg.host_alias, "host_alias", false)?;
    validate_ssh_token(&cfg.user, "user", true)?;

    if cfg.port == 0 {
        return Err(invalid_input("SSH port must be >= 1"));
    }

    let ip_ok = match cfg.host_ip {
        IpAddr::V4(v4) => is_allowed_v4(v4, cfg.allow_tailscale_cgnat),
        IpAddr::V6(v6) => is_allowed_v6(v6),
    };
    if !ip_ok {
        return Err(invalid_input(format!(
            "refusing non-private/WAN/unspecified SSH target IP {}",
            cfg.host_ip
        )));
    }

    let mut block = format!(
        "{BLOCK_BEGIN}\n\
         Host {alias}\n\
         \x20   HostName {ip}\n\
         \x20   Port {port}\n\
         \x20   User {user}\n\
         \x20   IdentitiesOnly yes\n\
         \x20   StrictHostKeyChecking accept-new\n\
         \x20   ServerAliveInterval 15\n\
         \x20   ServerAliveCountMax 3\n",
        alias = cfg.host_alias,
        ip = cfg.host_ip,
        port = cfg.port,
        user = cfg.user,
    );

    if let Some(ref key_path) = cfg.identity_file {
        let canon = validate_identity_file(key_path)?;
        let _ = writeln!(block, "    IdentityFile \"{canon}\"");
    }

    block.push_str(BLOCK_END);
    block.push('\n');
    Ok(block)
}

fn strip_managed_block(existing: &str) -> (String, bool) {
    let mut kept = Vec::new();
    let mut inside = false;
    let mut found = false;

    for line in existing.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed == BLOCK_BEGIN {
            inside = true;
            found = true;
            continue;
        }
        if inside {
            if trimmed == BLOCK_END {
                inside = false;
            }
            continue;
        }
        kept.push(trimmed);
    }

    let mut out = kept.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    (out, found)
}

fn write_ssh_config_atomic(config_path: &Path, content: &str) -> Result<(), PlatformError> {
    let parent = config_path.parent().ok_or_else(|| {
        invalid_input(format!(
            "ssh config path {} has no parent directory",
            config_path.display()
        ))
    })?;

    if !parent.exists() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
    }

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }

    let tmp_name = format!(
        ".{}.konnext.tmp.{}",
        config_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);
    {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }

    fs::rename(&tmp_path, config_path)?;
    Ok(())
}

/// Inserts or updates the managed Konnext block in `config_path` atomically (`0600`).
pub fn upsert_ssh_config(config_path: &Path, cfg: &SshHostConfig) -> Result<(), PlatformError> {
    let block = render_managed_ssh_block(cfg)?;
    let existing = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(PlatformError::Io(err)),
    };

    let (mut next, _) = strip_managed_block(&existing);
    if !next.trim().is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(&block);

    write_ssh_config_atomic(config_path, &next)
}

/// Removes the managed Konnext block from `config_path`, returning `true` if one was removed.
pub fn remove_ssh_config(config_path: &Path) -> Result<bool, PlatformError> {
    let existing = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(PlatformError::Io(err)),
    };

    let (remaining, found) = strip_managed_block(&existing);
    if !found {
        return Ok(false);
    }
    write_ssh_config_atomic(config_path, &remaining)?;
    Ok(true)
}
