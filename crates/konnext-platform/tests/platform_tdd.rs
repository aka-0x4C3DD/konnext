use konnext_platform::clipboard::is_concealed_mime_list;
use konnext_platform::error::PlatformError;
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
        assert!(matches!(err, PlatformError::InsecurePermissions(_)));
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
