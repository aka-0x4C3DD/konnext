use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use konnext_tv::i18n::{TvLocale, TvTextKey, t};
use konnext_tv::model::{
    DiagnosticExportError, IssueReportInput, IssueReportKind, TvAppState, TvController, TvSurface,
    TvUiConfig, build_tv_issue_url, export_tv_diagnostic_bundle, redact_tv_diagnostics,
};
use slint::ComponentHandle;
use slint::platform::{Key, WindowEvent};

struct TestTempDir(PathBuf);

impl TestTempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn init_testing_backend() {
    thread_local! {
        static INIT_TV_TEST_BACKEND: Cell<bool> = const { Cell::new(false) };
    }
    INIT_TV_TEST_BACKEND.with(|done| {
        if !done.get() {
            i_slint_backend_testing::init_no_event_loop();
            done.set(true);
        }
    });
}

fn send_key(win: &impl ComponentHandle, key: Key) {
    let text: slint::SharedString = key.into();
    win.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
}

#[test]
fn tv_redaction_strips_all_secrets_pems_paths_macs_emails_and_pair_uris() {
    let raw = concat!(
        "-----BEGIN PRIVATE KEY-----\nTVPRIVATEKEYBYTES\n-----END PRIVATE KEY-----\n",
        "-----BEGIN CERTIFICATE-----\nTVCERTBYTES\n-----END CERTIFICATE-----\n",
        "token=tv_tok&keep=yes auth_token=at1 password=pw1 secret=s1 shared_secret=ss1 ",
        "api_key=ak1 passphrase=pp1 private_key=pk1 psk=psk1 spake2=sp1 cookie=ck1 ",
        "session_key=sk1 authorization: Bearer bearer1 sas=619304 sas_code=\"619 304\" ",
        "SAS: 482915 otp=123456 OTP: 654321 clipboard_text=\"tv clip\" drop_text=\"tv drop\" ",
        "clip_draft=cd drop_draft=dd sms_body=\"sms\" message_body=\"msg\" ",
        "phone_number=+15550199 caller_id=\"TV Caller\"\n",
        "konnext://pair?v=1&id=tv&fp=01&addr=192.168.1.99:47900&sas=619304&exp=1796512000\n",
        "/home/tvuser/cfg /Users/macuser/cfg C:\\Users\\winuser\\cfg AA:BB:CC:DD:EE:FF bob@example.net\n",
    );
    let scrubbed = redact_tv_diagnostics(raw);

    for leaked in [
        "TVPRIVATEKEYBYTES",
        "TVCERTBYTES",
        "tv_tok",
        "at1",
        "pw1",
        "ss1",
        "ak1",
        "pp1",
        "pk1",
        "psk1",
        "sp1",
        "ck1",
        "sk1",
        "bearer1",
        "619304",
        "619 304",
        "482915",
        "123456",
        "654321",
        "tv clip",
        "tv drop",
        "TV Caller",
        "+15550199",
        "192.168.1.99:47900",
        "/home/tvuser",
        "/Users/macuser",
        "C:\\Users\\winuser",
        "AA:BB:CC:DD:EE:FF",
        "bob@example.net",
    ] {
        assert!(
            !scrubbed.contains(leaked),
            "leaked '{leaked}' in {scrubbed}"
        );
    }
    assert!(scrubbed.contains("keep=yes"));
    assert!(scrubbed.contains("[REDACTED_KEY]"));
    assert!(scrubbed.contains("[REDACTED_PEM]"));
    assert!(scrubbed.contains("konnext://pair?[REDACTED_PAIR_URI]"));
    assert!(scrubbed.contains("[REDACTED_USER]"));
    assert!(scrubbed.contains("[REDACTED_MAC]"));
    assert!(scrubbed.contains("[REDACTED_EMAIL]"));

    let hash_line = "pairing sha256=ab123456cd otp_ref=cd9876ef sas: 619 304";
    let hash_scrubbed = redact_tv_diagnostics(hash_line);
    assert!(hash_scrubbed.contains("sha256=ab123456cd"));
    assert!(hash_scrubbed.contains("otp_ref=cd9876ef"));
    assert!(hash_scrubbed.contains("[REDACTED_SAS]"));
}

#[test]
fn tv_issue_url_and_consented_bundle_export_enforce_bounds_and_safety() {
    let url = build_tv_issue_url(&IssueReportInput {
        kind: IssueReportKind::BugReport,
        title: "TV D-pad focus issue",
        os_platform: "Android TV",
        konnext_version: "0.1.0",
        diagnostics: &"token=secret_tv /home/alice/x ".repeat(250),
    })
    .expect("build TV issue URL");

    assert!(url.starts_with(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug&"
    ));
    assert!(url.len() <= 6144);
    assert!(url.contains("&summary=TV%20D-pad%20focus%20issue&"));
    assert!(url.contains("os_platform=Android%20TV"));
    assert!(!url.contains("secret_tv"));
    assert!(!url.contains("/home/alice"));

    let tmp = TestTempDir::new("konnext-tv-export-tdd");
    let blocked_dir = tmp.path().join("blocked");
    assert!(matches!(
        export_tv_diagnostic_bundle(&blocked_dir, false),
        Err(DiagnosticExportError::ConsentRequired)
    ));
    assert!(!blocked_dir.exists());

    let out_dir = tmp.path().join("tv_exports");
    let exported = export_tv_diagnostic_bundle(&out_dir, true).expect("export TV bundle");
    assert_eq!(
        exported.file_name().and_then(|n| n.to_str()),
        Some("konnext-diagnostics-redacted.txt")
    );
    let body = std::fs::read_to_string(&exported).expect("read bundle");
    assert!(!body.contains("619304"));
    assert!(!body.contains("192.168.1.99:47900"));
}

#[test]
fn tv_dpad_settings_consent_export_report_qr_and_seven_locales() {
    init_testing_backend();
    let tmp = TestTempDir::new("konnext-tv-export-tdd");
    let mut state = TvAppState::sample();
    state.diagnostics_export_dir = tmp.path().join("tv_ui_exports");
    state
        .diagnostic_logs
        .push("token=secret_tv_ui TV_UNCONSENTED_LOG mail=tv@example.com".to_string());

    let ctrl = TvController::mount(TvUiConfig::default(), state).expect("mount TV controller");
    ctrl.window.show().expect("show TV window");

    // Navigate rail to Settings (index 4)
    for _ in 0..4 {
        send_key(&ctrl.window, Key::DownArrow);
    }
    assert_eq!(ctrl.state.borrow().active_surface, TvSurface::Settings);
    assert!(ctrl.state.borrow().rail_focused);
    assert!(!ctrl.window.get_diagnostics_consent_checked());

    // Enter Settings pane -> index 0 (language), move Down twice -> index 2 (consent toggle)
    send_key(&ctrl.window, Key::RightArrow);
    assert!(!ctrl.state.borrow().rail_focused);
    send_key(&ctrl.window, Key::DownArrow); // 1: overscan
    send_key(&ctrl.window, Key::DownArrow); // 2: consent
    assert_eq!(ctrl.state.borrow().content_focus_index, 2);

    // Trigger Report Bug (index 4) BEFORE consent: verbose diagnostic_logs must NOT leak!
    send_key(&ctrl.window, Key::DownArrow); // 3: export
    send_key(&ctrl.window, Key::Return);
    assert!(!tmp.path().join("tv_ui_exports").exists());
    assert!(ctrl.window.get_diagnostics_export_path().is_empty());
    assert!(ctrl.window.get_diagnostics_notice_warning());

    send_key(&ctrl.window, Key::DownArrow); // 4: report bug without consent
    send_key(&ctrl.window, Key::Return);
    let unconsented_bug_url = ctrl.window.get_last_issue_url().to_string();
    assert!(unconsented_bug_url.contains("&summary="));
    assert!(!unconsented_bug_url.contains("TV_UNCONSENTED_LOG"));
    assert!(!ctrl.window.get_diagnostics_notice_warning());

    // Even with last_issue_url populated, unconsented Export (index 3) still sets warning=true!
    send_key(&ctrl.window, Key::UpArrow); // 3: export
    send_key(&ctrl.window, Key::Return);
    assert!(!tmp.path().join("tv_ui_exports").exists());
    assert!(ctrl.window.get_diagnostics_notice_warning());

    // Move Up to consent (index 2), toggle ON, then Down to Export (index 3) and Return -> exports!
    send_key(&ctrl.window, Key::UpArrow);
    send_key(&ctrl.window, Key::Return);
    assert!(ctrl.window.get_diagnostics_consent_checked());
    assert!(!ctrl.window.get_diagnostics_notice_warning());
    send_key(&ctrl.window, Key::DownArrow);
    send_key(&ctrl.window, Key::Return);
    let exported = tmp
        .path()
        .join("tv_ui_exports")
        .join("konnext-diagnostics-redacted.txt");
    assert!(exported.is_file());
    let exported_body = std::fs::read_to_string(&exported).expect("read exported bundle");
    assert!(!exported_body.contains("secret_tv_ui"));
    assert!(!exported_body.contains("tv@example.com"));
    assert!(!ctrl.window.get_diagnostics_notice_warning());

    // Down to index 4 (Report Bug) WITH consent -> includes redacted logs + scannable QR PNG
    send_key(&ctrl.window, Key::DownArrow);
    assert_eq!(ctrl.state.borrow().content_focus_index, 4);
    send_key(&ctrl.window, Key::Return);
    let bug_url = ctrl.window.get_last_issue_url().to_string();
    assert!(bug_url.starts_with(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug&"
    ));
    assert!(bug_url.contains("TV_UNCONSENTED_LOG"));
    assert!(bug_url.contains("&summary="));
    assert!(!bug_url.contains("secret_tv_ui"));
    let qr_png = ctrl.state.borrow().issue_qr_png.clone();
    assert!(qr_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    if let Ok(output) = Command::new("zbarimg").arg("--version").output()
        && output.status.success()
    {
        let qr_file = tmp.path().join("issue_qr.png");
        std::fs::write(&qr_file, &qr_png).expect("write qr png");
        let scan = Command::new("zbarimg")
            .args(["--raw", "--quiet"])
            .arg(&qr_file)
            .output()
            .expect("run zbarimg");
        assert!(scan.status.success(), "zbarimg must decode issue QR PNG");
        let decoded = String::from_utf8_lossy(&scan.stdout).trim().to_string();
        assert_eq!(decoded, ctrl.state.borrow().issue_qr_payload);
    }

    // Down to index 5 (Send Feedback) -> updates URL & feedback QR
    send_key(&ctrl.window, Key::DownArrow);
    assert_eq!(ctrl.state.borrow().content_focus_index, 5);
    send_key(&ctrl.window, Key::Return);
    let fb_url = ctrl.window.get_last_issue_url().to_string();
    assert!(fb_url.starts_with(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?template=feature_request.yml&labels=enhancement&"
    ));
    assert!(fb_url.contains("&summary="));
    assert_eq!(ctrl.state.borrow().opened_issue_urls.len(), 3);

    // 7-locale coverage for new TV strings
    let mut report_labels = HashSet::new();
    for locale in TvLocale::ALL {
        for &key in TvTextKey::ALL {
            assert_ne!(t(locale, key).trim(), "");
        }
        report_labels.insert(t(locale, TvTextKey::ReportBugLabel));
    }
    assert_eq!(report_labels.len(), 7);
}
