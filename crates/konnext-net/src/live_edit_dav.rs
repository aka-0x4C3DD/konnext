//! TLS 1.3 `WebDAV` server and pinned client for `ReZume` Live Edit sessions.
//!
//! Wraps [`SandboxDavFs`] (`SharedRoot` + `.konnext.part` atomic save + OS Trash on
//! `DELETE`) inside `tokio-rustls` using an ephemeral `rcgen` Ed25519 certificate
//! pinned via [`CertFingerprint`] and constant-time `Authorization: Bearer` tokens.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use dav_server::DavHandler;
use dav_server::body::Body as DavBody;
use dav_server::fakels::FakeLs;
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_LENGTH, WWW_AUTHENTICATE};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode as HttpStatus};
use hyper_util::rt::TokioIo;
use konnext_platform::shared_root::SharedRoot;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity, PinnedPeerVerifier, VerifyMode};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::error::NetError;
use crate::mount_servers::{MountToken, SandboxDavFs};
use crate::net_guard::is_private_or_tailscale_ip;

const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 64 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Configuration for [`LiveEditDavServer`].
#[derive(Debug, Clone)]
pub struct LiveEditDavConfig {
    pub root: SharedRoot,
    pub token: MountToken,
    pub bind: IpAddr,
    pub port: u16,
}

impl LiveEditDavConfig {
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

fn ensure_private_ip(ip: IpAddr) -> Result<(), NetError> {
    if is_private_or_tailscale_ip(ip) {
        Ok(())
    } else {
        Err(NetError::AddressBlocked(ip))
    }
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

fn verify_bearer_auth(headers: &hyper::HeaderMap, token: &MountToken) -> bool {
    let Some(raw) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some((scheme, rest)) = raw.trim().split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return false;
    }
    token.verify(rest.trim())
}

fn empty_dav_response(status: HttpStatus, with_www_auth: bool) -> Response<DavBody> {
    let mut resp = Response::new(DavBody::empty());
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_LENGTH, hyper::header::HeaderValue::from_static("0"));
    if with_www_auth {
        resp.headers_mut().insert(
            WWW_AUTHENTICATE,
            hyper::header::HeaderValue::from_static("Bearer realm=\"konnext-rezume\""),
        );
    }
    resp
}

async fn handle_live_edit_http_request(
    req: Request<Incoming>,
    dav: DavHandler,
    token: MountToken,
    read_only: bool,
) -> Result<Response<DavBody>, std::convert::Infallible> {
    if !verify_bearer_auth(req.headers(), &token) {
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

fn build_ephemeral_tls_acceptor() -> Result<(TlsAcceptor, CertFingerprint), NetError> {
    let identity = DeviceIdentity::generate("konnext-live-edit")?;
    let fp = identity.fingerprint();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(identity.rustls_cert_chain(), identity.rustls_private_key())
        .map_err(|e| NetError::Tls(e.to_string()))?;
    tls_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((TlsAcceptor::from(Arc::new(tls_cfg)), fp))
}

/// TLS 1.3 `WebDAV` Live Edit server backed by [`SandboxDavFs`].
pub struct LiveEditDavServer;

impl LiveEditDavServer {
    pub async fn start(config: LiveEditDavConfig) -> Result<LiveEditDavServerHandle, NetError> {
        ensure_private_ip(config.bind)?;
        let (acceptor, cert_fp) = build_ephemeral_tls_acceptor()?;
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
                        let Ok((tcp_stream, peer_addr)) = accepted else {
                            continue;
                        };
                        if !is_private_or_tailscale_ip(peer_addr.ip()) {
                            continue;
                        }
                        let acc = acceptor.clone();
                        let dav_cl = dav.clone();
                        let tok_cl = token.clone();
                        conns.spawn(async move {
                            let Ok(tls_stream) = acc.accept(tcp_stream).await else {
                                return;
                            };
                            let io = TokioIo::new(tls_stream);
                            let svc = service_fn(move |req| {
                                handle_live_edit_http_request(
                                    req,
                                    dav_cl.clone(),
                                    tok_cl.clone(),
                                    read_only,
                                )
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

        Ok(LiveEditDavServerHandle {
            local_addr,
            cert_fp,
            shutdown_tx,
            task,
        })
    }
}

/// Running TLS 1.3 `WebDAV` Live Edit server handle.
#[derive(Debug)]
pub struct LiveEditDavServerHandle {
    local_addr: SocketAddr,
    cert_fp: CertFingerprint,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl LiveEditDavServerHandle {
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[must_use]
    pub const fn cert_fingerprint(&self) -> CertFingerprint {
        self.cert_fp
    }

    pub async fn shutdown(self) -> Result<(), NetError> {
        let _ = self.shutdown_tx.send(true);
        self.task
            .await
            .map_err(|e| NetError::Connection(format!("live-edit dav task join error: {e}")))
    }
}

/// Decoded HTTP response from [`LiveEditDavClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveEditDavResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl LiveEditDavResponse {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Pinned TLS 1.3 HTTP/1.1 `WebDAV` client for Live Edit sync and verification.
#[derive(Debug, Clone)]
pub struct LiveEditDavClient {
    addr: SocketAddr,
    expected_cert_fp: CertFingerprint,
    token: MountToken,
}

impl LiveEditDavClient {
    pub fn new(
        addr: SocketAddr,
        expected_cert_fp: CertFingerprint,
        token: MountToken,
    ) -> Result<Self, NetError> {
        ensure_private_ip(addr.ip())?;
        Ok(Self {
            addr,
            expected_cert_fp,
            token,
        })
    }

    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[must_use]
    pub const fn expected_cert_fingerprint(&self) -> CertFingerprint {
        self.expected_cert_fp
    }

    pub async fn propfind(&self, path: &str, depth: &str) -> Result<LiveEditDavResponse, NetError> {
        self.request("PROPFIND", path, &[("Depth", depth)], b"")
            .await
    }

    pub async fn get(&self, path: &str) -> Result<LiveEditDavResponse, NetError> {
        self.request("GET", path, &[], b"").await
    }

    pub async fn put(&self, path: &str, body: &[u8]) -> Result<LiveEditDavResponse, NetError> {
        self.request("PUT", path, &[], body).await
    }

    pub async fn delete(&self, path: &str) -> Result<LiveEditDavResponse, NetError> {
        self.request("DELETE", path, &[], b"").await
    }

    pub async fn mkcol(&self, path: &str) -> Result<LiveEditDavResponse, NetError> {
        self.request("MKCOL", path, &[], b"").await
    }

    pub async fn request(
        &self,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<LiveEditDavResponse, NetError> {
        validate_http_token(method, "method")?;
        validate_http_path(path)?;
        for &(k, v) in extra_headers {
            validate_http_token(k, "header name")?;
            validate_http_header_val(v)?;
        }

        let connector = build_pinned_tls_connector(self.expected_cert_fp)?;
        let tcp = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect(self.addr))
            .await
            .map_err(|_| NetError::Connect("TLS-WebDAV TCP connect timed out".into()))??;
        let server_name = ServerName::try_from("konnext.internal".to_string())
            .map_err(|_| NetError::Tls("invalid pinned TLS server name".into()))?;
        let mut tls = tokio::time::timeout(IO_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| NetError::Tls("TLS-WebDAV handshake timed out".into()))?
            .map_err(|e| NetError::Tls(format!("TLS-WebDAV handshake failed: {e}")))?;

        let mut head = String::with_capacity(256);
        let _ = write!(
            head,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.addr,
            self.token.as_str(),
            body.len()
        );
        for &(k, v) in extra_headers {
            let _ = write!(head, "{k}: {v}\r\n");
        }
        head.push_str("\r\n");

        tls.write_all(head.as_bytes()).await?;
        if !body.is_empty() {
            tls.write_all(body).await?;
        }
        tls.flush().await?;

        read_http_response(&mut tls, method.eq_ignore_ascii_case("HEAD")).await
    }
}

fn validate_http_token(val: &str, label: &str) -> Result<(), NetError> {
    if val.is_empty()
        || val
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, ':' | '\r' | '\n' | '\0'))
    {
        return Err(NetError::Connection(format!("invalid HTTP {label}")));
    }
    Ok(())
}

fn validate_http_path(path: &str) -> Result<(), NetError> {
    if !path.starts_with('/')
        || path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\r' | '\n' | '\0'))
    {
        return Err(NetError::UnsafePath(path.to_string()));
    }
    Ok(())
}

fn validate_http_header_val(val: &str) -> Result<(), NetError> {
    if val.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(NetError::Connection(
            "HTTP header value contains forbidden newline or NUL".into(),
        ));
    }
    Ok(())
}

fn build_pinned_tls_connector(expected_fp: CertFingerprint) -> Result<TlsConnector, NetError> {
    let mut set = HashSet::with_capacity(1);
    set.insert(expected_fp);
    let verifier = Arc::new(PinnedPeerVerifier::new(VerifyMode::Pinned(Arc::new(
        RwLock::new(set),
    ))));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsConnector::from(Arc::new(cfg)))
}

async fn read_http_response<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
    no_body: bool,
) -> Result<LiveEditDavResponse, NetError> {
    let mut buf = Vec::with_capacity(4096);
    let header_end = loop {
        if let Some(pos) = find_double_crlf(&buf) {
            break pos;
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Err(NetError::Connection(
                "HTTP response headers exceed maximum size".into(),
            ));
        }
        let mut chunk = [0u8; 4096];
        let n = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| NetError::Connection("HTTP header read timed out".into()))??;
        if n == 0 {
            return Err(NetError::Connection(
                "EOF before complete HTTP response headers".into(),
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let header_bytes = &buf[..header_end];
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| NetError::Connection("non-UTF-8 HTTP response headers".into()))?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| NetError::Connection("missing HTTP status line".into()))?;
    let status = parse_status_code(status_line)?;

    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            headers.push((name.trim().to_string(), val.trim().to_string()));
        }
    }

    let mut body_buf = buf[header_end + 4..].to_vec();
    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let content_length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok());

    let body = if no_body || status == 204 || status == 304 {
        Vec::new()
    } else if is_chunked {
        read_chunked_body(stream, &mut body_buf).await?
    } else if let Some(len) = content_length {
        if len > MAX_HTTP_BODY_BYTES {
            return Err(NetError::Connection("HTTP body exceeds limit".into()));
        }
        while body_buf.len() < len {
            let mut chunk = [0u8; 8192];
            let n = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut chunk))
                .await
                .map_err(|_| NetError::Connection("HTTP body read timed out".into()))??;
            if n == 0 {
                return Err(NetError::Connection("truncated HTTP body".into()));
            }
            body_buf.extend_from_slice(&chunk[..n]);
        }
        body_buf.truncate(len);
        body_buf
    } else {
        loop {
            if body_buf.len() > MAX_HTTP_BODY_BYTES {
                return Err(NetError::Connection("HTTP body exceeds limit".into()));
            }
            let mut chunk = [0u8; 8192];
            match tokio::time::timeout(IO_TIMEOUT, stream.read(&mut chunk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => body_buf.extend_from_slice(&chunk[..n]),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => return Err(NetError::Connection("HTTP body read timed out".into())),
            }
        }
        body_buf
    };

    Ok(LiveEditDavResponse {
        status,
        headers,
        body,
    })
}

fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_status_code(status_line: &str) -> Result<u16, NetError> {
    let mut parts = status_line.split_whitespace();
    let _proto = parts
        .next()
        .ok_or_else(|| NetError::Connection("malformed HTTP status line".into()))?;
    let code_str = parts
        .next()
        .ok_or_else(|| NetError::Connection("missing HTTP status code".into()))?;
    code_str
        .parse::<u16>()
        .map_err(|_| NetError::Connection(format!("invalid HTTP status code: {code_str}")))
}

async fn read_chunked_body<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::new();
    let mut cursor = 0usize;

    loop {
        while !buf[cursor..].windows(2).any(|w| w == b"\r\n") {
            let mut tmp = [0u8; 4096];
            let n = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut tmp))
                .await
                .map_err(|_| NetError::Connection("HTTP chunk header read timed out".into()))??;
            if n == 0 {
                return Err(NetError::Connection("truncated chunked response".into()));
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > MAX_HTTP_BODY_BYTES {
                return Err(NetError::Connection(
                    "chunked HTTP body exceeds limit".into(),
                ));
            }
        }
        let line_rel_end = buf[cursor..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| NetError::Connection("missing chunk CRLF".into()))?;
        let size_line = std::str::from_utf8(&buf[cursor..cursor + line_rel_end])
            .map_err(|_| NetError::Connection("non-UTF-8 chunk size".into()))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| NetError::Connection("invalid HTTP chunk length".into()))?;
        cursor += line_rel_end + 2;

        if chunk_len == 0 {
            break;
        }
        if out.len().saturating_add(chunk_len) > MAX_HTTP_BODY_BYTES {
            return Err(NetError::Connection(
                "chunked HTTP body exceeds limit".into(),
            ));
        }

        let needed = cursor
            .checked_add(chunk_len)
            .and_then(|v| v.checked_add(2))
            .ok_or_else(|| NetError::Connection("chunked HTTP size overflow".into()))?;
        while buf.len() < needed {
            let mut tmp = [0u8; 8192];
            let n = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut tmp))
                .await
                .map_err(|_| NetError::Connection("HTTP chunk payload read timed out".into()))??;
            if n == 0 {
                return Err(NetError::Connection("truncated HTTP chunk payload".into()));
            }
            buf.extend_from_slice(&tmp[..n]);
        }

        out.extend_from_slice(&buf[cursor..cursor + chunk_len]);
        if &buf[cursor + chunk_len..cursor + chunk_len + 2] != b"\r\n" {
            return Err(NetError::Connection(
                "malformed HTTP chunk terminator".into(),
            ));
        }
        cursor += chunk_len + 2;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tempfile::TempDir;

    use super::*;

    #[tokio::test]
    async fn live_edit_rejects_public_ip_and_enforces_read_only_root() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join("readonly.md"), b"locked").expect("seed");
        let ro_root = SharedRoot::open(tmp.path(), true).expect("open ro root");
        let token = MountToken::generate();

        let public_ip = IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8));
        let err = LiveEditDavServer::start(LiveEditDavConfig::new(
            ro_root.clone(),
            token.clone(),
            public_ip,
        ))
        .await
        .expect_err("public IP bind must fail");
        assert!(matches!(err, NetError::AddressBlocked(ip) if ip == public_ip));

        let handle = LiveEditDavServer::start(LiveEditDavConfig::new(
            ro_root,
            token.clone(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .expect("start ro live edit");
        let client = LiveEditDavClient::new(handle.local_addr(), handle.cert_fingerprint(), token)
            .expect("client");

        assert_eq!(client.get("/readonly.md").await.expect("GET").status, 200);
        assert_eq!(
            client
                .put("/readonly.md", b"overwrite")
                .await
                .expect("PUT")
                .status,
            403
        );
        assert_eq!(
            client.delete("/readonly.md").await.expect("DELETE").status,
            403
        );
        handle.shutdown().await.expect("shutdown");
    }
}
