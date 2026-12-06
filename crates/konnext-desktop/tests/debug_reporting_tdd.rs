use konnext_core::debug_diag::{
    EngineAvailability, EnginesStatus, IssueReportKind, REDACTED_BUNDLE_FILENAME,
};
use konnext_core::engine::{EngineCommand, KonnextEngine};
use konnext_core::i18n::Locale;
use konnext_desktop::app::{update_app, view_root};
use konnext_desktop::state::{KonnextApp, Message, Page};
use konnext_desktop::theme::ThemeTokens;
use konnext_desktop::views::about::view as about_view;
use konnext_desktop::views::debug::{DebugMsg, DebugViewState, view as debug_view};
use konnext_desktop::views::search::matching_entries;
use konnext_platform::os_open::{OpenTarget, validate_open_target};
use konnext_platform::theme::{ColorMode, DesktopStyle, DetectedTheme};
use konnext_proto::desktop_deep::{DiagnosticSeverity, PeerDiagnosticLine};
use konnext_proto::media::VideoCodec;
use tempfile::TempDir;

fn all_profiles() -> Vec<ThemeTokens> {
    let mut out = Vec::with_capacity(8);
    for style in [
        DesktopStyle::GnomeAdwaita,
        DesktopStyle::KdeBreeze,
        DesktopStyle::WindowsFluent,
        DesktopStyle::MacOsHig,
    ] {
        for mode in [ColorMode::Light, ColorMode::Dark] {
            out.push(ThemeTokens::for_profile(style, mode, None, false));
        }
    }
    out
}

fn dark_gnome() -> DetectedTheme {
    DetectedTheme {
        style: DesktopStyle::GnomeAdwaita,
        mode: ColorMode::Dark,
        accent: None,
    }
}

#[test]
fn debug_view_state_defaults_render_all_locales_and_palettes() {
    let state = DebugViewState::default();
    assert!(!state.consent_verbose_export);
    assert!(state.last_exported_bundle.is_none());
    assert!(state.last_opened_issue_url.is_none());

    let populated = DebugViewState {
        engines: EnginesStatus {
            quic_active: true,
            quic_port: 47900,
            mdns_active: true,
            ble_gatt: EngineAvailability::Active,
            wifi_direct: EngineAvailability::Standby,
            video_codec: VideoCodec::H264,
            video_backend: "OpenH264".into(),
            kvm_backend: "Wayland EIS".into(),
            clipboard_guard: "Active",
        },
        peer_telemetry: vec![],
        redacted_logs: "2026-12-06 INFO ready".into(),
        last_copied_notice: Some("Copied".into()),
        consent_verbose_export: true,
        last_exported_bundle: Some(std::path::PathBuf::from(
            "/tmp/konnext-diagnostics-redacted.txt",
        )),
        last_opened_issue_url: Some(
            "https://github.com/aka-0x4C3DD/konnext/issues/new?template=bug_report.yml&labels=bug"
                .into(),
        ),
    };

    for tokens in all_profiles() {
        for locale in Locale::ALL {
            let _ = debug_view(tokens, &populated, locale, Message::Debug);
        }
    }

    assert_ne!(
        DebugMsg::ToggleVerboseConsent(true),
        DebugMsg::ExportRedactedBundle
    );
    assert_ne!(
        DebugMsg::ReportGitHubIssue(IssueReportKind::BugReport),
        DebugMsg::ReportGitHubIssue(IssueReportKind::Feedback)
    );
}

async fn spawn_test_app_with_logs() -> (TempDir, konnext_core::engine::EngineHandle, KonnextApp) {
    let dir = TempDir::new().expect("tempdir");
    let logs_dir = dir.path().join("logs");
    std::fs::create_dir_all(&logs_dir).expect("create logs dir");
    std::fs::write(
        logs_dir.join("konnext.log.1"),
        "2026-12-06 INFO rotated-entry SAS: 492817 /home/alice/secret\n",
    )
    .expect("write konnext.log.1");
    std::fs::write(
        logs_dir.join("konnext.log"),
        "2026-12-06 INFO current-entry token=tok_secret_99 Authorization: Bearer jwt_xyz\n",
    )
    .expect("write konnext.log");

    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let app =
        KonnextApp::from_bootstrap(engine.clone(), ev_rx, None, None, false, dark_gnome(), snap);
    (dir, engine, app)
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_consent_gate_and_rotated_bundle_export() {
    let (dir, engine, mut app) = spawn_test_app_with_logs().await;

    // Bootstrap must read rotated + current logs directly from <config_dir>/logs/ and redact secrets.
    assert!(!app.phase2.debug.consent_verbose_export);
    assert!(app.phase2.debug.redacted_logs.contains("rotated-entry"));
    assert!(app.phase2.debug.redacted_logs.contains("current-entry"));
    for secret in ["492817", "alice", "tok_secret_99", "jwt_xyz"] {
        assert!(
            !app.phase2.debug.redacted_logs.contains(secret),
            "bootstrap logs leaked `{secret}`: {}",
            app.phase2.debug.redacted_logs
        );
    }

    // Export without consent must fail cleanly without creating exports/ or bundle file.
    let exports_dir = dir.path().join("exports");
    let _ = update_app(&mut app, Message::Debug(DebugMsg::ExportRedactedBundle));
    assert!(!exports_dir.exists());
    assert!(app.phase2.debug.last_exported_bundle.is_none());
    assert!(matches!(app.banner, Some((true, _))));

    // Enable consent and export bundle -> writes <config_dir>/exports/konnext-diagnostics-redacted.txt.
    let _ = update_app(
        &mut app,
        Message::Debug(DebugMsg::ToggleVerboseConsent(true)),
    );
    assert!(app.phase2.debug.consent_verbose_export);
    let _ = update_app(&mut app, Message::Debug(DebugMsg::ExportRedactedBundle));

    let expected_path = exports_dir.join(REDACTED_BUNDLE_FILENAME);
    assert_eq!(
        app.phase2.debug.last_exported_bundle.as_ref(),
        Some(&expected_path)
    );
    assert!(matches!(app.banner, Some((false, _))));

    let bundle_text = std::fs::read_to_string(&expected_path).expect("read exported bundle");
    assert!(bundle_text.contains("rotated-entry"));
    assert!(bundle_text.contains("current-entry"));
    for secret in ["492817", "alice", "tok_secret_99", "jwt_xyz"] {
        assert!(
            !bundle_text.contains(secret),
            "exported bundle leaked `{secret}`:\n{bundle_text}"
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&expected_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let _ = engine.send(EngineCommand::Shutdown);
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_issue_urls_about_view_and_quick_search() {
    let (_dir, engine, mut app) = spawn_test_app_with_logs().await;

    // Prepare pre-filled GitHub Bug Report & Feedback URLs without spawning xdg-open.
    app.phase2.debug.peer_telemetry.push((
        "PeerA".into(),
        konnext_proto::desktop_deep::DebugTelemetrySnapshot {
            transport: konnext_proto::offnet::TransportKind::QuicLan,
            engines_in_use: vec!["QUIC".into()],
            rtt_ms: 4,
            dropped_datagrams: 0,
            lines: vec![PeerDiagnosticLine {
                timestamp_ms: 1,
                severity: DiagnosticSeverity::Warn,
                subsystem: "auth".into(),
                message: "email=peer@example.com psk=super_psk".into(),
            }],
        },
    ));
    let unconsented_url = app.prepare_github_issue_url(IssueReportKind::BugReport);
    assert!(!unconsented_url.contains("rotated-entry"));
    assert!(validate_open_target(OpenTarget::Url(&unconsented_url)).is_ok());

    let _ = update_app(
        &mut app,
        Message::Debug(DebugMsg::ToggleVerboseConsent(true)),
    );
    let bug_url = app.prepare_github_issue_url(IssueReportKind::BugReport);
    assert_eq!(
        app.phase2.debug.last_opened_issue_url.as_deref(),
        Some(bug_url.as_str())
    );
    assert!(bug_url.contains("template=bug_report.yml"));
    assert!(bug_url.contains("labels=bug"));
    assert!(bug_url.contains("rotated-entry"));
    assert!(bug_url.len() <= 6144);
    assert!(validate_open_target(OpenTarget::Url(&bug_url)).is_ok());
    assert!(!bug_url.contains("peer@example.com"));
    assert!(!bug_url.contains("super_psk"));
    assert!(!bug_url.contains("tok_secret_99"));

    let fb_url = app.prepare_github_issue_url(IssueReportKind::Feedback);
    assert!(fb_url.contains("template=feature_request.yml"));
    assert!(fb_url.contains("labels=enhancement"));
    assert!(validate_open_target(OpenTarget::Url(&fb_url)).is_ok());

    for tokens in all_profiles() {
        let _ = about_view(&app, tokens);
    }
    app.page = Page::About;
    let _ = view_root(&app);
    app.page = Page::Debug;
    let _ = view_root(&app);

    for query in ["bug", "report", "feedback", "export", "bundle"] {
        assert!(
            !matching_entries(&app, query).is_empty(),
            "Quick Search did not match `{query}`"
        );
    }

    let _ = engine.send(EngineCommand::Shutdown);
}
