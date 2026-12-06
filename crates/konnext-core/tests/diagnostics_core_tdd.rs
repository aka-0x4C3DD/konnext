use konnext_core::debug_diag::{
    DiagnosticExportError, EngineAvailability, EnginesStatus, IssueReportInput, IssueReportKind,
    REDACTED_BUNDLE_FILENAME, build_github_issue_url, build_redacted_report,
    export_redacted_diagnostic_bundle, read_redacted_log_tail, redact_diagnostics,
};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::media::VideoCodec;
use tempfile::TempDir;

#[test]
fn read_redacted_log_tail_reads_rotated_and_current_logs_in_order_and_scrubs_secrets() {
    let dir = TempDir::new().expect("tempdir");
    let logs_dir = dir.path().join("logs");
    std::fs::create_dir_all(&logs_dir).expect("create logs dir");

    std::fs::write(
        logs_dir.join("konnext.log.1"),
        "2026-12-06 INFO rotated-1 token=rot_secret_1\n\
         2026-12-06 INFO rotated-2 /home/alice/.ssh/id_ed25519\n\
         2026-12-06 INFO rotated-3 SAS: 492817\n",
    )
    .expect("write rotated log");
    std::fs::write(
        logs_dir.join("konnext.log"),
        "2026-12-06 INFO current-1 Authorization: Bearer cur_jwt_secret\n\
         2026-12-06 INFO current-2 peer=knx-0123456789abcdef\n",
    )
    .expect("write current log");

    // Tail of 4 lines should span rotated-2, rotated-3, current-1, current-2 in chronological order.
    let tail = read_redacted_log_tail(dir.path(), 4);
    let lines: Vec<&str> = tail.lines().collect();
    assert_eq!(lines.len(), 4, "tail:\n{tail}");
    assert!(lines[0].contains("rotated-2"), "{tail}");
    assert!(lines[1].contains("rotated-3"), "{tail}");
    assert!(lines[2].contains("current-1"), "{tail}");
    assert!(lines[3].contains("current-2"), "{tail}");
    assert!(tail.contains("[REDACTED_USER]"), "{tail}");
    assert!(tail.contains("[REDACTED_SAS]"), "{tail}");
    assert!(tail.contains("[REDACTED_TOKEN]"), "{tail}");
    for secret in ["rot_secret_1", "alice", "492817", "cur_jwt_secret"] {
        assert!(!tail.contains(secret), "leaked `{secret}`:\n{tail}");
    }
}

#[test]
fn core_reexports_issue_url_and_consented_bundle_export_cleanly() {
    let dir = TempDir::new().expect("tempdir");
    let exports_dir = dir.path().join("exports");

    let engines = EnginesStatus {
        quic_active: true,
        quic_port: 47900,
        mdns_active: true,
        ble_gatt: EngineAvailability::Standby,
        wifi_direct: EngineAvailability::Active,
        video_codec: VideoCodec::H264,
        video_backend: "OpenH264".into(),
        kvm_backend: "Wayland EIS".into(),
        clipboard_guard: "Active",
    };
    let report = build_redacted_report(&engines, &[], "otp=654321");
    assert!(report.contains("QUIC mTLS"));
    assert!(!report.contains("654321"));

    let url = build_github_issue_url(
        IssueReportKind::BugReport,
        &IssueReportInput {
            title: "Test issue".into(),
            summary: "Summary".into(),
            os_platform: "Linux".into(),
            konnext_version: "0.1.0".into(),
            diagnostics: report.clone(),
        },
    );
    assert!(url.starts_with("https://github.com/aka-0x4C3DD/konnext/issues/new?"));

    let denied = export_redacted_diagnostic_bundle(
        &exports_dir,
        REDACTED_BUNDLE_FILENAME,
        false,
        &report,
        Some("email=bob@example.com"),
    );
    assert!(matches!(
        denied,
        Err(DiagnosticExportError::ConsentRequired)
    ));

    let ok_path = export_redacted_diagnostic_bundle(
        &exports_dir,
        REDACTED_BUNDLE_FILENAME,
        true,
        &report,
        Some("email=bob@example.com"),
    )
    .expect("consented export");
    let content = std::fs::read_to_string(ok_path).expect("read exported bundle");
    assert!(content.contains("[REDACTED_EMAIL]"));
    assert!(!content.contains("bob@example.com"));
    assert_eq!(
        redact_diagnostics("token=abc&next=1"),
        "token=[REDACTED_TOKEN]&next=1"
    );
}

#[test]
fn diagnostic_and_about_i18n_keys_exist_for_all_seven_locales() {
    let keys = [
        TextKey::DebugIssueReportingSection,
        TextKey::DebugIncludeVerboseConsent,
        TextKey::DebugExportBundle,
        TextKey::DebugReportIssue,
        TextKey::DebugSendFeedback,
        TextKey::DebugConsentRequiredNotice,
        TextKey::AboutReportRowTitle,
        TextKey::AboutReportRowDesc,
        TextKey::AboutRedactedDiagnostics,
        TextKey::AboutRawLogWarning,
    ];
    for locale in Locale::ALL {
        for key in keys {
            assert!(TextKey::ALL.contains(&key));
            let val = t(locale, key);
            assert!(!val.trim().is_empty(), "empty {locale:?}::{key:?}");
            assert!(!val.contains("TODO"), "TODO in {locale:?}::{key:?}");
        }
    }
}
