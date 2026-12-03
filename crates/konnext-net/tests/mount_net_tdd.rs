#![allow(clippy::similar_names)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{AUTHORIZATION, CONTENT_RANGE, RANGE, WWW_AUTHENTICATE};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use konnext_net::error::NetError;
use konnext_net::mount_servers::{MountServerConfig, MountToken, SftpServer, WebDavServer};
use konnext_platform::shared_root::SharedRoot;
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use tempfile::TempDir;
use tokio::net::TcpStream;
use uuid::Uuid;

fn basic_auth_header(user: &str, pass: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let raw = format!("{user}:{pass}");
    let input = raw.as_bytes();
    let mut out = String::from("Basic ");
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(char::from(TABLE[usize::from(b0 >> 2)]));
        out.push(char::from(
            TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))],
            ));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[usize::from(b2 & 0x3f)]));
        } else {
            out.push('=');
        }
    }
    out
}

async fn send_dav(
    addr: SocketAddr,
    method: &str,
    uri: &str,
    auth: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> (StatusCode, hyper::HeaderMap, Bytes) {
    let stream = TcpStream::connect(addr).await.expect("connect webdav");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).expect("valid method"))
        .uri(uri)
        .header("Host", addr.to_string());
    if let Some(auth_val) = auth {
        builder = builder.header(AUTHORIZATION, auth_val);
    }
    for &(k, v) in extra_headers {
        builder = builder.header(k, v);
    }
    let req = builder
        .body(Full::new(Bytes::copy_from_slice(body)))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let headers = resp.headers().clone();
    let collected = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    (status, headers, collected)
}

#[cfg(target_os = "linux")]
fn linux_trash_contains(unique_name: &str) -> bool {
    let mut roots = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        roots.push(std::path::PathBuf::from(xdg).join("Trash").join("files"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(
            std::path::PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("Trash")
                .join("files"),
        );
    }
    if let Ok(entries) = std::fs::read_dir("/tmp") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(".Trash") {
                roots.push(entry.path().join("files"));
            }
        }
    }
    roots.into_iter().any(|dir| {
        std::fs::read_dir(dir).is_ok_and(|iter| {
            iter.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(unique_name))
        })
    })
}

fn no_part_files_under(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".konnext.part") {
            return false;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) && !no_part_files_under(&entry.path()) {
            return false;
        }
    }
    true
}

#[test]
fn mount_token_generates_64_hex_verifies_constant_time_and_matches_blake3() {
    let t1 = MountToken::generate();
    let t2 = MountToken::generate();
    assert_eq!(t1.as_str().len(), 64);
    assert!(t1.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(t1.as_str(), t2.as_str());
    assert_eq!(t1.hash(), *blake3::hash(t1.as_str().as_bytes()).as_bytes());
    assert!(t1.verify(t1.as_str()));
    assert!(!t1.verify(t2.as_str()));
    assert!(!t1.verify(""));
    assert!(!t1.verify("short"));
}

#[tokio::test]
async fn webdav_and_sftp_refuse_public_bind_ip() {
    let tmp = TempDir::new().unwrap();
    let root = SharedRoot::open(tmp.path(), false).unwrap();
    let token = MountToken::generate();
    let public_ip = IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8));

    let dav_err = WebDavServer::start(MountServerConfig::new(
        root.clone(),
        token.clone(),
        public_ip,
    ))
    .await
    .expect_err("public IP must be rejected for WebDAV");
    assert!(matches!(dav_err, NetError::AddressBlocked(ip) if ip == public_ip));

    let sftp_err = SftpServer::start(MountServerConfig::new(root, token, public_ip))
        .await
        .expect_err("public IP must be rejected for SFTP");
    assert!(matches!(sftp_err, NetError::AddressBlocked(ip) if ip == public_ip));
}

#[tokio::test]
async fn webdav_auth_propfind_and_get_range() {
    let tmp = TempDir::new().unwrap();
    std::fs::write(tmp.path().join("hello.txt"), b"0123456789abcdef").unwrap();
    let root = SharedRoot::open(tmp.path(), false).unwrap();
    let token = MountToken::generate();
    let handle = WebDavServer::start(MountServerConfig::new(
        root,
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .expect("start webdav");
    let addr = handle.local_addr();

    let (status, headers, _) = send_dav(addr, "PROPFIND", "/", None, &[("Depth", "1")], b"").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key(WWW_AUTHENTICATE));

    let bad_basic = basic_auth_header("konnext", "wrong-token");
    let (status, headers, _) =
        send_dav(addr, "GET", "/hello.txt", Some(&bad_basic), &[], b"").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key(WWW_AUTHENTICATE));

    let (status, _, _) = send_dav(
        addr,
        "GET",
        "/hello.txt",
        Some("Bearer wrong-token"),
        &[],
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let good_basic = basic_auth_header("anyuser", token.as_str());
    let good_bearer = format!("Bearer {}", token.as_str());
    let (status, headers, _) = send_dav(addr, "OPTIONS", "/", Some(&good_basic), &[], b"").await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.contains_key("dav") || headers.contains_key("allow"));

    let (status, _, body) = send_dav(
        addr,
        "PROPFIND",
        "/",
        Some(&good_basic),
        &[("Depth", "1")],
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::MULTI_STATUS);
    let xml = std::str::from_utf8(&body).unwrap();
    assert!(xml.contains("hello.txt"), "PROPFIND body: {xml}");

    let (status, _, body) = send_dav(addr, "GET", "/hello.txt", Some(&good_bearer), &[], b"").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&body[..], b"0123456789abcdef");

    let (status, headers, body) = send_dav(
        addr,
        "GET",
        "/hello.txt",
        Some(&good_basic),
        &[(RANGE.as_str(), "bytes=4-9")],
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert!(headers.contains_key(CONTENT_RANGE));
    assert_eq!(&body[..], b"456789");

    handle.shutdown().await.expect("graceful webdav shutdown");
}

#[tokio::test]
async fn webdav_atomic_put_mkcol_copy_move_and_trash_delete() {
    let tmp = TempDir::new().unwrap();
    let trash_target = format!("trash-dav-{}.txt", Uuid::new_v4());
    std::fs::write(tmp.path().join(&trash_target), b"keep-in-trash").unwrap();

    let root = SharedRoot::open(tmp.path(), false).unwrap();
    let token = MountToken::generate();
    let auth = basic_auth_header("konnext", token.as_str());
    let handle = WebDavServer::start(MountServerConfig::new(
        root,
        token,
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .expect("start webdav");
    let addr = handle.local_addr();

    let payload = b"atomic-put-payload-bytes";
    let (status, _, _) = send_dav(addr, "PUT", "/uploaded.bin", Some(&auth), &[], payload).await;
    assert!(status == StatusCode::CREATED || status == StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read(tmp.path().join("uploaded.bin")).unwrap(),
        payload
    );
    assert!(no_part_files_under(tmp.path()));

    let (status, _, _) = send_dav(addr, "MKCOL", "/subdir", Some(&auth), &[], b"").await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(tmp.path().join("subdir").is_dir());

    let copy_hdr = format!("http://{addr}/subdir/copied.bin");
    let (status, _, _) = send_dav(
        addr,
        "COPY",
        "/uploaded.bin",
        Some(&auth),
        &[("Destination", &copy_hdr)],
        b"",
    )
    .await;
    assert!(status == StatusCode::CREATED || status == StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read(tmp.path().join("subdir").join("copied.bin")).unwrap(),
        payload
    );
    assert!(no_part_files_under(tmp.path()));

    let dest_hdr = format!("http://{addr}/subdir/moved.bin");
    let (status, _, _) = send_dav(
        addr,
        "MOVE",
        "/uploaded.bin",
        Some(&auth),
        &[("Destination", &dest_hdr)],
        b"",
    )
    .await;
    assert!(status == StatusCode::CREATED || status == StatusCode::NO_CONTENT);
    assert!(!tmp.path().join("uploaded.bin").exists());
    assert_eq!(
        std::fs::read(tmp.path().join("subdir").join("moved.bin")).unwrap(),
        payload
    );

    let delete_uri = format!("/{trash_target}");
    let (status, _, _) = send_dav(addr, "DELETE", &delete_uri, Some(&auth), &[], b"").await;
    assert!(status == StatusCode::NO_CONTENT || status == StatusCode::OK);
    assert!(!tmp.path().join(&trash_target).exists());
    #[cfg(target_os = "linux")]
    assert!(
        linux_trash_contains(&trash_target),
        "expected {trash_target} in FreeDesktop Trash"
    );

    handle.shutdown().await.expect("graceful webdav shutdown");
}

#[tokio::test]
async fn webdav_blocks_traversal_and_symlink_escape() {
    let outside_dir = TempDir::new().unwrap();
    let outside_file = outside_dir.path().join("outside.txt");
    std::fs::write(&outside_file, b"outside-secret").unwrap();

    let shared_dir = TempDir::new().unwrap();
    std::fs::write(shared_dir.path().join("inside.txt"), b"inside-ok").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_file, shared_dir.path().join("escape_link")).unwrap();

    let rw_root = SharedRoot::open(shared_dir.path(), false).unwrap();
    let token = MountToken::generate();
    let auth = format!("Bearer {}", token.as_str());
    let rw_handle = WebDavServer::start(MountServerConfig::new(
        rw_root,
        token,
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .expect("start rw webdav");
    let rw_addr = rw_handle.local_addr();

    for evil_uri in [
        "/../outside.txt",
        "/%2e%2e/outside.txt",
        "/sub/%2e%2e/%2e%2e/outside.txt",
    ] {
        for verb in ["GET", "DELETE"] {
            let (st, _, _) = send_dav(rw_addr, verb, evil_uri, Some(&auth), &[], b"").await;
            assert!(
                matches!(
                    st,
                    StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
                ),
                "{verb} {evil_uri} got {st}"
            );
        }
    }

    #[cfg(unix)]
    for (verb, payload) in [
        ("GET", &b""[..]),
        ("PUT", &b"pwned"[..]),
        ("DELETE", &b""[..]),
    ] {
        let (st, _, _) = send_dav(rw_addr, verb, "/escape_link", Some(&auth), &[], payload).await;
        assert!(matches!(st, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND));
    }
    assert_eq!(std::fs::read(&outside_file).unwrap(), b"outside-secret");
    rw_handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn webdav_read_only_rejects_write_verbs_with_403() {
    let shared_dir = TempDir::new().unwrap();
    std::fs::write(shared_dir.path().join("inside.txt"), b"inside-ok").unwrap();

    let ro_root = SharedRoot::open(shared_dir.path(), true).unwrap();
    let token = MountToken::generate();
    let auth = format!("Bearer {}", token.as_str());
    let ro_handle = WebDavServer::start(MountServerConfig::new(
        ro_root,
        token,
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .expect("start ro webdav");
    let ro_addr = ro_handle.local_addr();

    let (st_get, _, body) = send_dav(ro_addr, "GET", "/inside.txt", Some(&auth), &[], b"").await;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(&body[..], b"inside-ok");

    let dest = format!("http://{ro_addr}/copied.txt");
    for (verb, uri, hdrs, payload) in [
        ("PUT", "/new.txt", &[][..], &b"nope"[..]),
        ("MKCOL", "/newdir", &[][..], &b""[..]),
        ("DELETE", "/inside.txt", &[][..], &b""[..]),
        (
            "MOVE",
            "/inside.txt",
            &[("Destination", dest.as_str())][..],
            &b""[..],
        ),
        (
            "COPY",
            "/inside.txt",
            &[("Destination", dest.as_str())][..],
            &b""[..],
        ),
        (
            "PROPPATCH",
            "/inside.txt",
            &[][..],
            b"<D:propertyupdate xmlns:D=\"DAV:\"/>",
        ),
    ] {
        let (st, _, _) = send_dav(ro_addr, verb, uri, Some(&auth), hdrs, payload).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "{verb} must return 403 on read-only"
        );
    }
    assert_eq!(
        std::fs::read(shared_dir.path().join("inside.txt")).unwrap(),
        b"inside-ok"
    );
    assert!(!shared_dir.path().join("new.txt").exists());
    assert!(!shared_dir.path().join("newdir").exists());
    assert!(!shared_dir.path().join("copied.txt").exists());

    ro_handle.shutdown().await.unwrap();
}

struct PinningSshClient {
    expected_fp: String,
}

impl russh::client::Handler for PinningSshClient {
    type Error = russh::Error;

    fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> + Send {
        let ok = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.fingerprint(HashAlg::Sha256).to_string() == self.expected_fp
            }
            PublicKeyOrCertificate::Certificate(_) => false,
        };
        std::future::ready(Ok(ok))
    }
}

async fn connect_sftp(
    addr: SocketAddr,
    expected_fp: &str,
    password: &str,
) -> Result<SftpSession, String> {
    let cfg = Arc::new(russh::client::Config::default());
    let mut ssh = russh::client::connect(
        cfg,
        addr,
        PinningSshClient {
            expected_fp: expected_fp.to_string(),
        },
    )
    .await
    .map_err(|e| format!("ssh connect: {e}"))?;

    let auth = ssh
        .authenticate_password("konnext", password)
        .await
        .map_err(|e| format!("ssh auth: {e}"))?;
    if !auth.success() {
        return Err("password authentication rejected".into());
    }
    let channel = ssh
        .channel_open_session()
        .await
        .map_err(|e| format!("open session: {e}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("sftp subsystem: {e}"))?;
    SftpSession::new(channel.into_stream())
        .await
        .map_err(|e| format!("sftp init: {e}"))
}

#[tokio::test]
async fn sftp_auth_crud_and_trash_delete() {
    let shared_dir = TempDir::new().unwrap();
    let trash_target = format!("trash-sftp-{}.txt", Uuid::new_v4());
    std::fs::write(shared_dir.path().join("seed.txt"), b"hello-sftp").unwrap();
    std::fs::write(shared_dir.path().join(&trash_target), b"trash-via-sftp").unwrap();

    let root = SharedRoot::open(shared_dir.path(), false).unwrap();
    let token = MountToken::generate();
    let handle = SftpServer::start(MountServerConfig::new(
        root,
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .expect("start sftp");
    let addr = handle.local_addr();
    let fp = handle.host_key_fingerprint().to_string();
    assert!(fp.starts_with("SHA256:"));

    assert!(connect_sftp(addr, &fp, "wrong-password").await.is_err());
    {
        let mut ssh_probe = russh::client::connect(
            Arc::new(russh::client::Config::default()),
            addr,
            PinningSshClient {
                expected_fp: fp.clone(),
            },
        )
        .await
        .expect("ssh handshake");
        assert!(
            !ssh_probe
                .authenticate_none("konnext")
                .await
                .unwrap()
                .success()
        );
        let kp = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7u8; 32]);
        let key = russh::keys::PrivateKeyWithHashAlg::new(
            Arc::new(russh::keys::PrivateKey::from(kp)),
            None,
        );
        assert!(
            !ssh_probe
                .authenticate_publickey("konnext", key)
                .await
                .unwrap()
                .success()
        );
    }

    let sftp = connect_sftp(addr, &fp, token.as_str())
        .await
        .expect("sftp auth");
    assert_eq!(sftp.canonicalize("/").await.expect("realpath /"), "/");

    let names: Vec<String> = sftp
        .read_dir("/")
        .await
        .unwrap()
        .map(|e| e.file_name())
        .collect();
    assert!(names.contains(&"seed.txt".to_string()));
    assert!(names.contains(&trash_target));

    assert_eq!(sftp.read("/seed.txt").await.unwrap(), b"hello-sftp");
    assert_eq!(sftp.metadata("/seed.txt").await.unwrap().len(), 10);
    assert_eq!(sftp.symlink_metadata("/seed.txt").await.unwrap().len(), 10);
    let open_f = sftp.open("/seed.txt").await.unwrap();
    assert_eq!(open_f.metadata().await.unwrap().len(), 10);
    open_f.close().await.unwrap();

    sftp.create_dir("/docs").await.expect("mkdir");
    sftp.write("/docs/note.txt", b"written-over-sftp")
        .await
        .expect("write");
    sftp.rename("/docs/note.txt", "/docs/renamed.txt")
        .await
        .expect("rename");
    assert_eq!(
        std::fs::read(shared_dir.path().join("docs").join("renamed.txt")).unwrap(),
        b"written-over-sftp"
    );

    let trash_dir_name = format!("trash-dir-{}", Uuid::new_v4());
    sftp.create_dir(format!("/{trash_dir_name}")).await.unwrap();
    sftp.remove_dir(format!("/{trash_dir_name}")).await.unwrap();
    assert!(!shared_dir.path().join(&trash_dir_name).exists());

    sftp.remove_file(format!("/{trash_target}"))
        .await
        .expect("remove -> trash");
    assert!(!shared_dir.path().join(&trash_target).exists());
    #[cfg(target_os = "linux")]
    assert!(linux_trash_contains(&trash_target));

    sftp.close().await.unwrap();
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn sftp_blocks_traversal_symlinks_and_enforces_read_only() {
    let outside_dir = TempDir::new().unwrap();
    let outside_file = outside_dir.path().join("outside_sftp.txt");
    std::fs::write(&outside_file, b"untouched-outside").unwrap();

    let shared_dir = TempDir::new().unwrap();
    std::fs::write(shared_dir.path().join("seed.txt"), b"hello-sftp").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_file, shared_dir.path().join("sftp_escape")).unwrap();

    let rw_root = SharedRoot::open(shared_dir.path(), false).unwrap();
    let token = MountToken::generate();
    let rw_handle = SftpServer::start(MountServerConfig::new(
        rw_root,
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .unwrap();
    let sftp = connect_sftp(
        rw_handle.local_addr(),
        rw_handle.host_key_fingerprint(),
        token.as_str(),
    )
    .await
    .unwrap();

    assert!(sftp.read("/../outside_sftp.txt").await.is_err());
    assert!(sftp.read("..").await.is_err());
    assert!(sftp.write("/../pwn.txt", b"no").await.is_err());
    #[cfg(unix)]
    {
        assert!(sftp.read("/sftp_escape").await.is_err());
        assert!(sftp.write("/sftp_escape", b"no").await.is_err());
        assert!(sftp.remove_file("/sftp_escape").await.is_err());
    }
    assert_eq!(std::fs::read(&outside_file).unwrap(), b"untouched-outside");
    sftp.close().await.unwrap();
    rw_handle.shutdown().await.unwrap();

    let ro_root = SharedRoot::open(shared_dir.path(), true).unwrap();
    let ro_handle = SftpServer::start(MountServerConfig::new(
        ro_root,
        token.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ))
    .await
    .unwrap();
    let ro_sftp = connect_sftp(
        ro_handle.local_addr(),
        ro_handle.host_key_fingerprint(),
        token.as_str(),
    )
    .await
    .unwrap();

    assert_eq!(ro_sftp.read("/seed.txt").await.unwrap(), b"hello-sftp");
    assert!(ro_sftp.write("/blocked.txt", b"nope").await.is_err());
    assert!(ro_sftp.create_dir("/blocked_dir").await.is_err());
    assert!(ro_sftp.remove_file("/seed.txt").await.is_err());
    assert!(ro_sftp.rename("/seed.txt", "/moved.txt").await.is_err());
    assert!(shared_dir.path().join("seed.txt").exists());
    assert!(!shared_dir.path().join("blocked.txt").exists());

    ro_sftp.close().await.unwrap();
    ro_handle.shutdown().await.unwrap();
}
