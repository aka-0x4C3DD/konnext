use konnext_platform::clipboard::is_concealed_mime_list;
use konnext_platform::keystore::IdentityKeystore;
use konnext_platform::single_instance::{AcquireOutcome, InstanceSignal, SingleInstanceGuard};
use konnext_platform::theme::{
    ColorMode, DesktopStyle, Rgb, detect_desktop_theme, parse_kdeglobals,
};

#[test]
fn kdeglobals_parser_extracts_light_dark_and_accent() {
    let breeze_light = "\
[Colors:Window]
BackgroundNormal=239,240,241
[Colors:Selection]
BackgroundNormal=61,174,233
";
    let (mode, accent) = parse_kdeglobals(breeze_light).expect("parse breeze light");
    assert_eq!(mode, ColorMode::Light);
    assert_eq!(
        accent,
        Some(Rgb {
            r: 61,
            g: 174,
            b: 233
        })
    );

    let breeze_dark = "\
[General]
AccentColor=120,174,237
[Colors:Window]
BackgroundNormal=27,30,32
[Colors:Selection]
BackgroundNormal=61,174,233
";
    let (mode_d, accent_d) = parse_kdeglobals(breeze_dark).expect("parse breeze dark");
    assert_eq!(mode_d, ColorMode::Dark);
    assert_eq!(
        accent_d,
        Some(Rgb {
            r: 120,
            g: 174,
            b: 237
        })
    );
}

#[tokio::test]
async fn live_desktop_theme_detection_succeeds() {
    let detected = detect_desktop_theme().await;
    assert!(matches!(
        detected.style,
        DesktopStyle::GnomeAdwaita
            | DesktopStyle::KdeBreeze
            | DesktopStyle::WindowsFluent
            | DesktopStyle::MacOsHig
    ));
}

#[test]
fn keystore_fallback_persists_exact_fingerprint_and_enforces_0600() {
    let dir = tempfile::tempdir().unwrap();
    let first = IdentityKeystore::load_or_create_file_only("unit-test", "TestDesk", dir.path())
        .expect("create initial identity");
    let second = IdentityKeystore::load_or_create_file_only("unit-test", "TestDesk", dir.path())
        .expect("reload identity");
    assert_eq!(first.fingerprint(), second.fingerprint());
    assert_eq!(first.cert_der(), second.cert_der());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let key_path = dir.path().join("unit-test.identity.pem");
        let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // Relaxing permissions to 0o644 must fail verification on reload
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = IdentityKeystore::load_or_create_file_only("unit-test", "TestDesk", dir.path())
            .err()
            .expect("must reject insecure file permissions");
        assert!(matches!(
            err,
            konnext_platform::error::PlatformError::InsecurePermissions(_)
        ));
    }
}

#[test]
fn sensitive_clipboard_mime_guard_blocks_password_managers() {
    assert!(is_concealed_mime_list(&[
        "text/plain;charset=utf-8",
        "x-kde-passwordManagerHint"
    ]));
    assert!(is_concealed_mime_list(&["org.nspasteboard.ConcealedType"]));
    assert!(is_concealed_mime_list(&[
        "ExcludeClipboardContentFromMonitorProcessing"
    ]));
    assert!(!is_concealed_mime_list(&[
        "text/plain;charset=utf-8",
        "image/png"
    ]));
}

#[tokio::test]
async fn single_instance_socket_detects_second_launch_and_delivers_raise() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("konnext.sock");

    let AcquireOutcome::Primary(mut primary) =
        SingleInstanceGuard::acquire(&sock_path).await.unwrap()
    else {
        panic!("expected primary lock");
    };

    let second = SingleInstanceGuard::acquire(&sock_path).await.unwrap();
    assert!(matches!(second, AcquireOutcome::SecondaryNotifiedPrimary));

    let signal = tokio::time::timeout(std::time::Duration::from_secs(2), primary.recv_wakeup())
        .await
        .expect("wakeup within 2s")
        .expect("signal delivered");
    assert_eq!(signal, InstanceSignal::RaiseWindow);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn wayland_portal_proxies_probe_live_dbus_session() {
    let _ = konnext_platform::display_kvm::probe_wayland_portals()
        .await
        .expect("probe XDG desktop portal proxies");
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires interactive desktop portal consent"]
async fn live_wayland_input_capture_portal_opens_eis() {
    let (remote, capture) = konnext_platform::display_kvm::probe_wayland_portals()
        .await
        .unwrap();
    assert!(remote && capture);
    let _stream = konnext_platform::display_kvm::open_wayland_eis_capture()
        .await
        .expect("connect to EIS");
}

#[test]
fn rolling_log_writer_rotates_and_sets_restrictive_permissions() {
    use std::io::Write as _;

    use konnext_platform::logging::RollingLogWriter;

    let dir = tempfile::tempdir().unwrap();
    let logs_dir = dir.path().join("logs");
    let mut writer = RollingLogWriter::new(&logs_dir, 256).expect("create rolling logger");

    for i in 0..10 {
        writeln!(writer, "event line {i}: loopback transport initialized ok").unwrap();
    }
    writer.flush().unwrap();

    let current = logs_dir.join("konnext.log");
    let rotated = logs_dir.join("konnext.log.1");
    assert!(current.exists());
    assert!(rotated.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&current).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn os_open_target_validation_rejects_untrusted_schemes_and_missing_paths() {
    use konnext_platform::os_open::{OpenTarget, validate_open_target};

    let dir = tempfile::tempdir().unwrap();
    assert!(validate_open_target(OpenTarget::LocalDir(dir.path())).is_ok());
    assert!(
        validate_open_target(OpenTarget::Url("https://github.com/aka-0x4C3DD/konnext")).is_ok()
    );
    assert!(
        validate_open_target(OpenTarget::Url(
            "https://github.com/aka-0x4C3DD/konnext/releases"
        ))
        .is_ok()
    );

    assert!(validate_open_target(OpenTarget::Url("http://evil.example")).is_err());
    assert!(validate_open_target(OpenTarget::Url("file:///etc/passwd")).is_err());
    assert!(
        validate_open_target(OpenTarget::Url(
            "https://github.com/aka-0x4C3DD/konnext; rm -rf /"
        ))
        .is_err()
    );
    let missing = dir.path().join("missing-subdir");
    assert!(validate_open_target(OpenTarget::LocalDir(&missing)).is_err());
}

#[tokio::test]
async fn release_checker_fetches_and_compares_semver_over_real_loopback_tls() {
    use std::sync::Arc;

    use konnext_platform::updater::{check_release_against_endpoint, is_newer_semver};
    use rustls::pki_types::CertificateDer;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    assert!(is_newer_semver("0.1.0", "0.2.0"));
    assert!(is_newer_semver("0.1.0", "v0.1.1"));
    assert!(!is_newer_semver("0.2.0", "0.2.0"));
    assert!(!is_newer_semver("0.2.0", "0.1.9"));

    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_der = cert.cert.der().clone();
    let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(cert_der.to_vec())).unwrap();

    let server_cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = tls.read(&mut buf).await.unwrap();
        let body = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/aka-0x4C3DD/konnext/releases/tag/v0.2.0"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        tls.write_all(resp.as_bytes()).await.unwrap();
        tls.shutdown().await.unwrap();
    });

    let res = check_release_against_endpoint("localhost", addr, roots, "0.1.0")
        .await
        .expect("check release over loopback TLS");
    server.await.unwrap();

    assert!(res.update_available);
    assert_eq!(res.latest_version, "0.2.0");
    assert_eq!(
        res.html_url,
        "https://github.com/aka-0x4C3DD/konnext/releases/tag/v0.2.0"
    );
}

#[tokio::test]
async fn single_instance_ipc_delivers_raise_and_task_alert_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("konnext.sock");

    let AcquireOutcome::Primary(mut primary) =
        SingleInstanceGuard::acquire(&sock_path).await.unwrap()
    else {
        panic!("expected primary lock");
    };

    SingleInstanceGuard::send_task_alert(&sock_path, "Build finished", "cargo test exited 0")
        .await
        .expect("send task alert over IPC socket");

    let signal = tokio::time::timeout(std::time::Duration::from_secs(2), primary.recv_wakeup())
        .await
        .expect("task alert within 2s")
        .expect("task alert delivered");
    assert_eq!(
        signal,
        InstanceSignal::Notify {
            title: "Build finished".to_string(),
            body: "cargo test exited 0".to_string(),
        }
    );
}

#[test]
fn evdev_to_macos_keycode_maps_keys_arrows_and_modifiers() {
    use konnext_platform::display_kvm::evdev_to_macos_keycode;

    assert_eq!(evdev_to_macos_keycode(30), Some(0));
    assert_eq!(evdev_to_macos_keycode(28), Some(36));
    assert_eq!(evdev_to_macos_keycode(57), Some(49));
    assert_eq!(evdev_to_macos_keycode(103), Some(126));
    assert_eq!(evdev_to_macos_keycode(125), Some(55));
    assert_eq!(evdev_to_macos_keycode(u32::MAX), None);
}
