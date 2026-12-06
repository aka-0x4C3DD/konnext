use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use konnext_mobile::i18n::{MobileLocale, MobileTextKey, t};
use konnext_mobile::model::{
    DiagnosticExportError, IssueReportInput, IssueReportKind, MobileAppState, MobileController,
    MobileFlavor, MobileTab, MobileUiConfig, build_mobile_issue_url,
    export_mobile_diagnostic_bundle, redact_mobile_diagnostics,
};
use slint::ComponentHandle;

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
        static INIT_TEST_BACKEND: Cell<bool> = const { Cell::new(false) };
    }
    INIT_TEST_BACKEND.with(|done| {
        if !done.get() {
            i_slint_backend_testing::init_no_event_loop();
            done.set(true);
        }
    });
}

#[test]
fn sample_state_replaces_dead_konnext_org_url_with_github_repo() {
    let sample = MobileAppState::sample();
    assert!(
        sample
            .drop_notes
            .iter()
            .all(|(text, _)| !text.contains("konnext.org")),
        "dead konnext.org URL must not appear in MobileAppState::sample()"
    );
    assert!(
        sample
            .drop_notes
            .iter()
            .any(|(text, _)| text == "https://github.com/aka-0x4C3DD/konnext"),
        "sample drop note must point to https://github.com/aka-0x4C3DD/konnext"
    );
}

#[test]
fn mobile_redaction_strips_all_pems_secrets_uris_paths_macs_emails_and_otps() {
    let raw = concat!(
        "-----BEGIN PRIVATE KEY-----\n",
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCsecretkeybody\n",
        "-----END PRIVATE KEY-----\n",
        "-----BEGIN CERTIFICATE-----\n",
        "MIIDcertbodyline1\n",
        "-----END CERTIFICATE-----\n",
        "url=https://github.com/aka-0x4C3DD/konnext&token=tok_secret_1&next=ok\n",
        "auth_token=\"at_secret_2\" password='pw with spaces' secret=sec_3 shared_secret=ss_4\n",
        "api_key=ak_5 passphrase=\"phrase 6\" private_key=pk_7 psk=psk_8 spake2=sp_9\n",
        "cookie=ck_10 session_key=sk_11 Authorization: Bearer bearer_tok_12\n",
        "sas=482915 sas_code=\"619 304\" SAS: 112233 otp=904218 OTP: 778899\n",
        "pairing check 654321 verification 2fa code 44556677\n",
        "clipboard_text=\"copy secret data\" drop_text='drop secret' clip_draft=cd1 drop_draft=dd2\n",
        "sms_body=\"Your secret bank alert\" message_body=\"Private msg\" phone_number=+15550100 caller_id=\"Alice Smith\"\n",
        "qr=konnext://pair?v=1&id=pixel9&fp=7ac4&addr=192.168.1.42:47900&sas=482915&exp=1796512000 ok=1\n",
        "linux=/home/alice/.config/konnext/id.key macos=/Users/bob/Library/Konnext win=C:\\Users\\carol\\AppData\\Konnext\n",
        "ble=AA:BB:CC:DD:EE:FF eth=11-22-33-44-55-66 mail=alice.user+tag@example.org\n",
        "safe_line=quic mTLS ready on :47900 Ed25519 7a:c4:e1:09\n",
    );

    let scrubbed = redact_mobile_diagnostics(raw);

    for leaked in [
        "secretkeybody",
        "MIIDcertbodyline1",
        "tok_secret_1",
        "at_secret_2",
        "pw with spaces",
        "sec_3",
        "ss_4",
        "ak_5",
        "phrase 6",
        "pk_7",
        "psk_8",
        "sp_9",
        "ck_10",
        "sk_11",
        "bearer_tok_12",
        "482915",
        "619 304",
        "112233",
        "904218",
        "778899",
        "654321",
        "44556677",
        "copy secret data",
        "drop secret",
        "cd1",
        "dd2",
        "Your secret bank alert",
        "Private msg",
        "+15550100",
        "Alice Smith",
        "192.168.1.42:47900",
        "alice/.config",
        "/home/alice",
        "/Users/bob",
        "C:\\Users\\carol",
        "AA:BB:CC:DD:EE:FF",
        "11-22-33-44-55-66",
        "alice.user+tag@example.org",
    ] {
        assert!(
            !scrubbed.contains(leaked),
            "secret/PII '{leaked}' leaked in redacted output:\n{scrubbed}"
        );
    }

    for tag in [
        "[REDACTED_KEY]",
        "[REDACTED_PEM]",
        "[REDACTED_TOKEN]",
        "[REDACTED_SECRET]",
        "[REDACTED_SAS]",
        "[REDACTED_OTP]",
        "[REDACTED_CONTENT]",
        "[REDACTED_PHONE]",
        "konnext://pair?[REDACTED_PAIR_URI]",
        "[REDACTED_USER]",
        "[REDACTED_MAC]",
        "[REDACTED_EMAIL]",
    ] {
        assert!(
            scrubbed.contains(tag),
            "expected tag '{tag}' missing in redacted output:\n{scrubbed}"
        );
    }

    assert!(scrubbed.contains("https://github.com/aka-0x4C3DD/konnext"));
    assert!(scrubbed.contains("next=ok"));
    assert!(scrubbed.contains("ok=1"));
    assert!(scrubbed.contains("quic mTLS ready on :47900"));
    assert!(scrubbed.contains("7a:c4:e1:09"));
    assert_eq!(redact_mobile_diagnostics(&scrubbed), scrubbed);
}

#[test]
fn mobile_redaction_preserves_alphanumeric_hex_ids_while_scrubbing_sas_and_otp() {
    let hash_line = "pairing sha256=ab123456cd otp_ref=cd9876ef and sas: 619 304";
    let hash_scrubbed = redact_mobile_diagnostics(hash_line);
    assert!(
        hash_scrubbed.contains("sha256=ab123456cd"),
        "hex digest corrupted: {hash_scrubbed}"
    );
    assert!(
        hash_scrubbed.contains("otp_ref=cd9876ef"),
        "alphanumeric ref corrupted: {hash_scrubbed}"
    );
    assert!(hash_scrubbed.contains("[REDACTED_SAS]"));
    assert!(!hash_scrubbed.contains("619 304"));
}

#[test]
fn build_mobile_issue_url_encodes_rfc3986_bounds_length_and_scrubs_secrets() {
    let bug_url = build_mobile_issue_url(&IssueReportInput {
        kind: IssueReportKind::BugReport,
        title: "Sync stall & token=secret123",
        os_platform: "Android",
        konnext_version: "0.1.0",
        diagnostics: &"peer=Pixel9 auth_token=tok_abc /home/alice/log.txt ".repeat(300),
    })
    .expect("build bounded bug report URL");

    assert!(
        bug_url.starts_with(
            "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug&"
        ),
        "unexpected bug URL prefix: {bug_url}"
    );
    assert!(bug_url.len() <= 6144, "URL length {} > 6144", bug_url.len());
    assert!(bug_url.contains("&summary=Sync%20stall"));
    assert!(bug_url.contains("os_platform=Android"));
    assert!(bug_url.contains("konnext_version=0.1.0"));
    assert!(!bug_url.contains("secret123"));
    assert!(!bug_url.contains("tok_abc"));
    assert!(!bug_url.contains("/home/alice"));
    assert!(!bug_url.contains(' '));

    let bytes = bug_url.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'%' {
            assert!(
                idx + 2 < bytes.len()
                    && bytes[idx + 1].is_ascii_hexdigit()
                    && bytes[idx + 2].is_ascii_hexdigit(),
                "invalid percent-triplet in {bug_url}"
            );
        }
    }

    let fb_url = build_mobile_issue_url(&IssueReportInput {
        kind: IssueReportKind::Feedback,
        title: "Add battery indicator",
        os_platform: "iOS",
        konnext_version: "0.1.0",
        diagnostics: "mail=user@example.com",
    })
    .expect("build feedback URL");
    assert!(fb_url.starts_with(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?template=feature_request.yml&labels=enhancement&"
    ));
    assert!(fb_url.contains("&summary=Add%20battery%20indicator&"));
    assert!(!fb_url.contains("user@example.com"));
}

#[test]
fn export_mobile_diagnostic_bundle_requires_consent_rejects_symlinks_and_writes_0600() {
    let tmp = TestTempDir::new("konnext-mobile-export-tdd");
    let non_existent_dir = tmp.path().join("never_created");

    let err = export_mobile_diagnostic_bundle(&non_existent_dir, false)
        .expect_err("must fail without consent");
    assert!(matches!(err, DiagnosticExportError::ConsentRequired));
    assert!(
        !non_existent_dir.exists(),
        "export without consent must not touch disk"
    );

    #[cfg(unix)]
    {
        let real_dir = tmp.path().join("real");
        std::fs::create_dir_all(&real_dir).expect("mkdir");
        let symlink_dir = tmp.path().join("sym_dir");
        std::os::unix::fs::symlink(&real_dir, &symlink_dir).expect("symlink dir");
        assert!(matches!(
            export_mobile_diagnostic_bundle(&symlink_dir, true),
            Err(DiagnosticExportError::UnsafePath(_))
        ));

        let target_dir = tmp.path().join("target_with_symlink_file");
        std::fs::create_dir_all(&target_dir).expect("mkdir");
        let decoy = tmp.path().join("decoy.txt");
        std::fs::write(&decoy, b"orig").expect("write decoy");
        std::os::unix::fs::symlink(&decoy, target_dir.join("konnext-diagnostics-redacted.txt"))
            .expect("symlink file");
        assert!(matches!(
            export_mobile_diagnostic_bundle(&target_dir, true),
            Err(DiagnosticExportError::UnsafePath(_))
        ));
        assert_eq!(std::fs::read(&decoy).expect("decoy untouched"), b"orig");
    }

    let ok_dir = tmp.path().join("exports");
    let bundle_path =
        export_mobile_diagnostic_bundle(&ok_dir, true).expect("export consented bundle");
    assert_eq!(
        bundle_path.file_name().and_then(|n| n.to_str()),
        Some("konnext-diagnostics-redacted.txt")
    );
    let content = std::fs::read_to_string(&bundle_path).expect("read exported bundle");
    assert_ne!(content.trim(), "");
    assert!(!content.contains("482915"));
    assert!(!content.contains("konnext://pair?v=1"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&bundle_path)
            .expect("stat bundle")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "exported diagnostic bundle must have 0600 mode"
        );
    }
}

#[test]
fn mobile_slint_settings_consent_export_report_and_seven_locales_work_end_to_end() {
    init_testing_backend();
    let tmp = TestTempDir::new("konnext-mobile-export-tdd");
    let mut state = MobileAppState::sample();
    state.diagnostics_export_dir = tmp.path().join("mobile_exports");
    state.diagnostics.raw_logs.push(
        "token=secret_ui_tok UNCONSENTED_MARKER /home/alice/secret.key mail=a@b.org".to_string(),
    );

    let ctrl = MobileController::mount(
        MobileUiConfig {
            flavor: MobileFlavor::Ios,
            ..MobileUiConfig::default()
        },
        state,
    )
    .expect("mount mobile controller");
    ctrl.window.show().expect("show window");
    ctrl.window.invoke_select_tab(MobileTab::Settings.index());

    // Default consent is false; export must not write any file and notice must mark warning=true.
    assert!(!ctrl.window.get_diagnostics_consent_checked());
    assert!(!ctrl.state.borrow().diagnostics_consent_checked);
    ctrl.window.invoke_export_diagnostics();
    assert!(!tmp.path().join("mobile_exports").exists());
    assert!(ctrl.window.get_diagnostics_export_path().is_empty());
    assert!(!ctrl.window.get_diagnostics_copied_text().is_empty());
    assert!(ctrl.window.get_diagnostics_notice_warning());

    // Reporting an issue BEFORE consent must omit verbose raw_logs!
    ctrl.window.invoke_report_issue();
    let unconsented_bug_url = ctrl.window.get_last_issue_url().to_string();
    assert!(unconsented_bug_url.contains("&summary="));
    assert!(
        !unconsented_bug_url.contains("UNCONSENTED_MARKER"),
        "verbose raw_logs leaked into issue URL before consent: {unconsented_bug_url}"
    );
    assert!(!ctrl.window.get_diagnostics_notice_warning());

    // Even after last_issue_url is populated, unconsented export must still show warning=true!
    ctrl.window.invoke_export_diagnostics();
    assert!(ctrl.window.get_diagnostics_notice_warning());

    // Toggle consent via real Slint switch element in phone layout, then click export button.
    let consent_label = t(MobileLocale::En, MobileTextKey::DiagnosticsConsentLabel);
    let consent_switch = ElementHandle::find_by_accessible_label(&ctrl.window, consent_label)
        .find(|el| el.accessible_role() == Some(AccessibleRole::Switch))
        .expect("consent switch present in Settings");
    consent_switch.invoke_accessible_default_action();
    assert!(ctrl.window.get_diagnostics_consent_checked());
    assert!(ctrl.state.borrow().diagnostics_consent_checked);
    assert!(!ctrl.window.get_diagnostics_notice_warning());

    let export_label = t(MobileLocale::En, MobileTextKey::ExportDiagLabel);
    let export_btn = ElementHandle::find_by_accessible_label(&ctrl.window, export_label)
        .find(|el| el.accessible_role() == Some(AccessibleRole::Button))
        .expect("export button present in Settings");
    export_btn.invoke_accessible_default_action();

    let exported = tmp
        .path()
        .join("mobile_exports")
        .join("konnext-diagnostics-redacted.txt");
    assert!(exported.is_file());
    let exported_text = std::fs::read_to_string(&exported).expect("read exported file");
    assert!(!exported_text.contains("secret_ui_tok"));
    assert!(!exported_text.contains("/home/alice"));
    assert!(!exported_text.contains("a@b.org"));
    assert!(!ctrl.window.get_diagnostics_notice_warning());
    assert_eq!(
        ctrl.window.get_diagnostics_export_path().as_str(),
        exported.display().to_string()
    );

    // Report issue + Send feedback WITH consent include redacted logs, summary, and invoke launcher.
    ctrl.window.invoke_report_issue();
    let bug_url = ctrl.window.get_last_issue_url().to_string();
    assert!(bug_url.starts_with(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug&"
    ));
    assert!(bug_url.contains("UNCONSENTED_MARKER"));
    assert!(bug_url.contains("&summary="));
    assert!(bug_url.contains("os_platform=iOS"));
    assert!(!bug_url.contains("secret_ui_tok"));

    ctrl.window.invoke_send_feedback();
    let fb_url = ctrl.window.get_last_issue_url().to_string();
    assert!(fb_url.starts_with(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?template=feature_request.yml&labels=enhancement&"
    ));
    assert!(fb_url.contains("&summary="));
    assert_eq!(ctrl.state.borrow().opened_issue_urls.len(), 3);

    // Tablet split layout (>= 600dp) also mounts Settings controls cleanly and updates 7 locales.
    ctrl.window
        .window()
        .set_size(slint::PhysicalSize::new(820, 1024));
    let mut consent_labels = HashSet::new();
    for locale in MobileLocale::ALL {
        ctrl.set_locale(locale);
        consent_labels.insert(t(locale, MobileTextKey::DiagnosticsConsentLabel));
    }
    assert_eq!(consent_labels.len(), 7);
}
