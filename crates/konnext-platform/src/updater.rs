use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use serde::Deserialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::error::PlatformError;
use crate::os_open::{OpenTarget, validate_open_target};

const GITHUB_API_HOST: &str = "api.github.com";
const GITHUB_RELEASES_PATH: &str = "/repos/aka-0x4C3DD/konnext/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub html_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleasePayload {
    tag_name: String,
    html_url: String,
}

#[must_use]
pub fn is_newer_semver(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub async fn check_github_latest_release(
    current_version: &str,
) -> Result<ReleaseCheckResult, PlatformError> {
    let mut roots = rustls::RootCertStore::empty();
    let cert_res = rustls_native_certs::load_native_certs();
    for cert in cert_res.certs {
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err(PlatformError::SingleInstance(
            "no native TLS root certificates available".into(),
        ));
    }

    let addr = tokio::time::timeout(
        Duration::from_secs(6),
        tokio::net::lookup_host((GITHUB_API_HOST, 443)),
    )
    .await
    .map_err(|_| PlatformError::SingleInstance("DNS lookup timed out".into()))??
    .next()
    .ok_or_else(|| PlatformError::SingleInstance("could not resolve api.github.com".into()))?;

    check_release_against_endpoint(GITHUB_API_HOST, addr, roots, current_version).await
}

pub async fn check_release_against_endpoint(
    host: &str,
    addr: SocketAddr,
    roots: rustls::RootCertStore,
    current_version: &str,
) -> Result<ReleaseCheckResult, PlatformError> {
    let client_cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(client_cfg));
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| PlatformError::SingleInstance("invalid TLS server name".into()))?;

    let tcp = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(addr))
        .await
        .map_err(|_| PlatformError::SingleInstance("TCP connect timed out".into()))??;
    let mut tls = tokio::time::timeout(Duration::from_secs(8), connector.connect(server_name, tcp))
        .await
        .map_err(|_| PlatformError::SingleInstance("TLS handshake timed out".into()))??;

    let req = format!(
        "GET {GITHUB_RELEASES_PATH} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Konnext/{current_version}\r\nAccept: application/vnd.github+json\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(req.as_bytes()).await?;

    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut raw))
        .await
        .map_err(|_| PlatformError::SingleInstance("HTTP response timed out".into()))??;

    let text = String::from_utf8_lossy(&raw);
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| PlatformError::SingleInstance("malformed HTTP response".into()))?;
    let status_line = headers.lines().next().unwrap_or_default();
    if !status_line.contains(" 200 ") {
        return Err(PlatformError::SingleInstance(format!(
            "release check returned {status_line}"
        )));
    }

    let json_body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked_body(body)?
    } else {
        body.to_string()
    };

    let parsed: GithubReleasePayload = serde_json::from_str(&json_body)
        .map_err(|e| PlatformError::SingleInstance(format!("invalid release JSON: {e}")))?;

    validate_open_target(OpenTarget::Url(&parsed.html_url))?;
    let latest_version = parsed
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    let update_available = is_newer_semver(current_version, &latest_version);

    Ok(ReleaseCheckResult {
        current_version: current_version.to_string(),
        latest_version,
        update_available,
        html_url: parsed.html_url,
    })
}

fn decode_chunked_body(mut s: &str) -> Result<String, PlatformError> {
    let mut out = String::new();
    loop {
        let (size_hex, rest) = s
            .split_once("\r\n")
            .ok_or_else(|| PlatformError::SingleInstance("malformed chunked response".into()))?;
        let size = usize::from_str_radix(size_hex.split(';').next().unwrap_or("0").trim(), 16)
            .map_err(|_| PlatformError::SingleInstance("invalid chunk length".into()))?;
        if size == 0 {
            break;
        }
        if rest.len() < size + 2 {
            return Err(PlatformError::SingleInstance("truncated HTTP chunk".into()));
        }
        out.push_str(&rest[..size]);
        s = &rest[size + 2..];
    }
    Ok(out)
}
