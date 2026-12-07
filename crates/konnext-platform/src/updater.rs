use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

pub use rustls::RootCertStore;
use rustls::pki_types::ServerName;
use serde::Deserialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::error::PlatformError;
use crate::os_open::{OpenTarget, validate_open_target};

const GITHUB_API_HOST: &str = "api.github.com";
const GITHUB_RELEASES_PATH: &str = "/repos/aka-0x4C3DD/konnext/releases/latest";
const MAX_GITHUB_API_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_GITHUB_API_PATH_BYTES: usize = 512;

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

/// Validate a resolved IP address for `api.github.com` against SSRF targets.
pub fn validate_public_https_ip(ip: IpAddr) -> Result<(), PlatformError> {
    let blocked = match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            v4.is_unspecified()
                || octets[0] == 0
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || is_cgnat
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return validate_public_https_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            let is_ula = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            let is_site_local = (seg0 & 0xffc0) == 0xfec0;
            v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || is_ula
                || is_link_local
                || is_site_local
        }
    };
    if blocked {
        return Err(PlatformError::SingleInstance(format!(
            "blocked non-public IP address for api.github.com: {ip}"
        )));
    }
    Ok(())
}

fn validate_github_api_path(path: &str) -> Result<(), PlatformError> {
    if !path.starts_with('/')
        || path.len() > MAX_GITHUB_API_PATH_BYTES
        || path.contains('\\')
        || path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '#')
        || path
            .split('?')
            .next()
            .unwrap_or("")
            .split('/')
            .any(|seg| seg == ".." || seg == ".")
    {
        return Err(PlatformError::SingleInstance(
            "invalid GitHub API path".into(),
        ));
    }
    Ok(())
}

/// Load the OS native TLS root certificates into a `rustls::RootCertStore`.
pub fn load_native_root_cert_store() -> Result<RootCertStore, PlatformError> {
    let mut roots = RootCertStore::empty();
    let cert_res = rustls_native_certs::load_native_certs();
    for cert in cert_res.certs {
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err(PlatformError::SingleInstance(
            "no native TLS root certificates available".into(),
        ));
    }
    Ok(roots)
}

/// Fetch a GitHub REST API JSON document from `https://api.github.com{path}` over TLS 1.3
/// using native OS root certificates and SSRF resolution guards.
pub async fn fetch_github_api_json(path: &str) -> Result<String, PlatformError> {
    validate_github_api_path(path)?;
    let roots = load_native_root_cert_store()?;

    let addrs = tokio::time::timeout(
        Duration::from_secs(6),
        tokio::net::lookup_host((GITHUB_API_HOST, 443)),
    )
    .await
    .map_err(|_| PlatformError::SingleInstance("DNS lookup timed out".into()))??;

    let mut chosen = None;
    for candidate in addrs {
        validate_public_https_ip(candidate.ip())?;
        if chosen.is_none() {
            chosen = Some(candidate);
        }
    }
    let addr = chosen
        .ok_or_else(|| PlatformError::SingleInstance("could not resolve api.github.com".into()))?;

    fetch_github_api_json_against_endpoint(GITHUB_API_HOST, addr, roots, path).await
}

/// Fetch a GitHub REST API JSON document from an explicit TLS 1.3 endpoint (for live or
/// loopback TLS integration tests).
pub async fn fetch_github_api_json_against_endpoint(
    host: &str,
    addr: SocketAddr,
    roots: RootCertStore,
    path: &str,
) -> Result<String, PlatformError> {
    validate_github_api_path(path)?;
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/')
    {
        return Err(PlatformError::SingleInstance(
            "invalid TLS server host".into(),
        ));
    }

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| PlatformError::SingleInstance(format!("TLS 1.3 config failed: {e}")))?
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
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Konnext/{}\r\nAccept: application/vnd.github+json\r\nConnection: close\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    );
    tls.write_all(req.as_bytes()).await?;
    tls.flush().await?;

    let raw = tokio::time::timeout(Duration::from_secs(8), async {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = tls.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len().saturating_add(n) > MAX_GITHUB_API_RESPONSE_BYTES {
                return Err(PlatformError::SingleInstance(
                    "GitHub API response exceeded bounded size".into(),
                ));
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok::<Vec<u8>, PlatformError>(buf)
    })
    .await
    .map_err(|_| PlatformError::SingleInstance("HTTP response timed out".into()))??;

    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| PlatformError::SingleInstance("malformed HTTP response".into()))?;
    let headers = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| PlatformError::SingleInstance("non-UTF-8 HTTP response headers".into()))?;
    let body_bytes = &raw[header_end + 4..];
    let status_line = headers.lines().next().unwrap_or_default();
    if !status_line.contains(" 200 ") {
        return Err(PlatformError::SingleInstance(format!(
            "GitHub API request returned {status_line}"
        )));
    }

    if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked_body_bytes(body_bytes)
    } else {
        Ok(String::from_utf8_lossy(body_bytes).into_owned())
    }
}

pub async fn check_github_latest_release(
    current_version: &str,
) -> Result<ReleaseCheckResult, PlatformError> {
    let json_body = fetch_github_api_json(GITHUB_RELEASES_PATH).await?;
    parse_release_result(&json_body, current_version)
}

pub async fn check_release_against_endpoint(
    host: &str,
    addr: SocketAddr,
    roots: RootCertStore,
    current_version: &str,
) -> Result<ReleaseCheckResult, PlatformError> {
    let json_body =
        fetch_github_api_json_against_endpoint(host, addr, roots, GITHUB_RELEASES_PATH).await?;
    parse_release_result(&json_body, current_version)
}

fn parse_release_result(
    json_body: &str,
    current_version: &str,
) -> Result<ReleaseCheckResult, PlatformError> {
    let parsed: GithubReleasePayload = serde_json::from_str(json_body)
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

fn decode_chunked_body_bytes(mut bytes: &[u8]) -> Result<String, PlatformError> {
    let mut out = Vec::new();
    loop {
        let crlf_pos = bytes
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| PlatformError::SingleInstance("malformed chunked response".into()))?;
        let size_line = std::str::from_utf8(&bytes[..crlf_pos])
            .map_err(|_| PlatformError::SingleInstance("invalid chunk size encoding".into()))?;
        let rest = &bytes[crlf_pos + 2..];
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("0").trim(), 16)
            .map_err(|_| PlatformError::SingleInstance("invalid chunk length".into()))?;
        if size == 0 {
            break;
        }
        let next_offset = size
            .checked_add(2)
            .ok_or_else(|| PlatformError::SingleInstance("chunk length overflow".into()))?;
        if rest.len() < next_offset {
            return Err(PlatformError::SingleInstance("truncated HTTP chunk".into()));
        }
        if &rest[size..next_offset] != b"\r\n" {
            return Err(PlatformError::SingleInstance("missing chunk CRLF".into()));
        }
        if out.len().saturating_add(size) > MAX_GITHUB_API_RESPONSE_BYTES {
            return Err(PlatformError::SingleInstance(
                "chunked response exceeded bounded size".into(),
            ));
        }
        out.extend_from_slice(&rest[..size]);
        bytes = &rest[next_offset..];
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use rustls::pki_types::CertificateDer;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    #[tokio::test]
    async fn github_api_json_fetcher_uses_tls13_chunked_decoding_and_ssrf_guards() {
        assert!(validate_public_https_ip(IpAddr::V4(Ipv4Addr::new(140, 82, 112, 6))).is_ok());
        assert!(validate_public_https_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)).is_err());
        assert!(validate_public_https_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))).is_err());
        assert!(validate_public_https_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))).is_err());
        assert!(validate_github_api_path("/repos/aka-0x4C3DD/../secret").is_err());
        assert!(validate_github_api_path("https://evil.example/foo").is_err());

        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_der = cert.cert.der().clone();
        let key_der =
            rustls::pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());

        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(cert_der.to_vec())).unwrap();

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            assert_eq!(
                tls.get_ref().1.protocol_version(),
                Some(rustls::ProtocolVersion::TLSv1_3)
            );
            let mut req_buf = [0u8; 1024];
            let n = tls.read(&mut req_buf).await.unwrap();
            let req_str = std::str::from_utf8(&req_buf[..n]).unwrap();
            assert!(req_str.starts_with("GET /repos/aka-0x4C3DD/konnext/actions/runs?per_page=1 "));

            let body =
                r#"{"workflow_runs":[{"name":"CI","status":"completed","conclusion":"success"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                body.len()
            );
            tls.write_all(resp.as_bytes()).await.unwrap();
            tls.shutdown().await.unwrap();
        });

        let got = fetch_github_api_json_against_endpoint(
            "localhost",
            addr,
            roots,
            "/repos/aka-0x4C3DD/konnext/actions/runs?per_page=1",
        )
        .await
        .expect("fetch over loopback TLS 1.3");
        server.await.unwrap();
        assert!(got.contains(r#""conclusion":"success""#));
    }

    #[test]
    fn chunked_decoder_rejects_overflow_and_handles_split_utf8() {
        assert!(decode_chunked_body_bytes(b"ffffffffffffffff\r\nabc\r\n0\r\n\r\n").is_err());
        assert!(decode_chunked_body_bytes(b"3\r\nabcXX0\r\n\r\n").is_err());
        // Euro sign U+20AC is E2 82 AC; split across 2 chunks cleanly without UTF-8 panic.
        let split_utf8 = b"2\r\n\xE2\x82\r\n1\r\n\xAC\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body_bytes(split_utf8).unwrap(), "€");
    }
}
