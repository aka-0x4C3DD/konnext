use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::{Command, Stdio};

use crate::error::PlatformError;

pub const REPO_URL_PREFIX: &str = "https://github.com/aka-0x4C3DD/konnext";
pub const MAX_OPEN_URL_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy)]
pub enum OpenTarget<'a> {
    LocalDir(&'a Path),
    Url(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatedTarget {
    LocalDir(PathBuf),
    Url(String),
}

pub fn validate_open_target(target: OpenTarget<'_>) -> Result<ValidatedTarget, PlatformError> {
    match target {
        OpenTarget::LocalDir(path) => {
            if !path.exists() || !path.is_dir() {
                return Err(PlatformError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("directory does not exist: {}", path.display()),
                )));
            }
            let canon = std::fs::canonicalize(path)?;
            Ok(ValidatedTarget::LocalDir(canon))
        }
        OpenTarget::Url(url) => {
            if url.len() > MAX_OPEN_URL_BYTES {
                return Err(PlatformError::SingleInstance(
                    "URL exceeds maximum allowed length".into(),
                ));
            }
            let suffix = url.strip_prefix(REPO_URL_PREFIX).ok_or_else(|| {
                PlatformError::SingleInstance("URL is outside the Konnext repository".into())
            })?;
            if !suffix.is_empty() && !suffix.starts_with('/') {
                return Err(PlatformError::SingleInstance(
                    "invalid Konnext repository subpath".into(),
                ));
            }
            validate_url_chars_and_percent(url)?;
            let path_part = suffix.split(['?', '#']).next().unwrap_or("");
            if has_unsafe_repo_path(path_part) {
                return Err(PlatformError::SingleInstance(
                    "URL path contains disallowed traversal segment".into(),
                ));
            }
            Ok(ValidatedTarget::Url(url.to_string()))
        }
    }
}

fn validate_url_chars_and_percent(url: &str) -> Result<(), PlatformError> {
    let bytes = url.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err(PlatformError::SingleInstance(
                    "URL contains malformed percent-encoding".into(),
                ));
            }
            i += 3;
        } else if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'?' | b'=' | b'&' | b'+' | b'#'
            )
        {
            i += 1;
        } else {
            return Err(PlatformError::SingleInstance(
                "URL contains disallowed characters".into(),
            ));
        }
    }
    Ok(())
}

fn has_unsafe_repo_path(path_part: &str) -> bool {
    path_part.split('/').any(|seg| {
        let decoded = decode_ascii_percent(seg);
        decoded == "."
            || decoded == ".."
            || decoded.contains('/')
            || decoded.contains('\\')
            || decoded.contains('\0')
    })
}

fn decode_ascii_percent(seg: &str) -> String {
    let bytes = seg.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(char::from(val));
            i += 3;
            continue;
        }
        out.push(char::from(bytes[i]));
        i += 1;
    }
    out
}

pub fn open_dir_in_os(path: &Path) -> Result<(), PlatformError> {
    let ValidatedTarget::LocalDir(canon) = validate_open_target(OpenTarget::LocalDir(path))? else {
        unreachable!();
    };
    spawn_os_open(canon.as_os_str())
}

pub fn open_konnext_github_url(url: &str) -> Result<(), PlatformError> {
    let ValidatedTarget::Url(safe_url) = validate_open_target(OpenTarget::Url(url))? else {
        unreachable!();
    };
    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &safe_url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        spawn_os_open(std::ffi::OsStr::new(&safe_url))
    }
}

fn spawn_os_open(arg: &std::ffi::OsStr) -> Result<(), PlatformError> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        #[cfg(target_os = "linux")]
        let program = "xdg-open";
        #[cfg(target_os = "macos")]
        let program = "open";
        #[cfg(target_os = "windows")]
        let program = "explorer.exe";

        Command::new(program)
            .arg(arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = arg;
        Err(PlatformError::SingleInstance(
            "OS launcher requires Android/iOS platform bridge".into(),
        ))
    }
}
