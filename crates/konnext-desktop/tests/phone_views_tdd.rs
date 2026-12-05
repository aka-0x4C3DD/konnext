use konnext_core::engine::KonnextEngine;
use konnext_core::i18n::Locale;
use konnext_core::modules::ToggleableModule;
use konnext_core::store::PairedPeer;
use konnext_desktop::app::{update_app, view_root, view_window, window_title};
use konnext_desktop::state::{KonnextApp, Message, Page, PageScope, PhoneMsg, WindowKind};
use konnext_desktop::theme::{ThemeTokens, wcag_contrast};
use konnext_desktop::views::search::matching_entries;
use konnext_desktop::views::sidebar_view;
use konnext_platform::theme::{ColorMode, DesktopStyle, DetectedTheme};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::PeerOs;
use konnext_proto::mobile::{
    CallDirection, CallLogEntry, CallState, CallStateEvent, MobileApkFlavor, MobilePeerProfile,
    PhoneAppInfo, PhoneStorageSummary, PhotoItemMeta, SmsMessageEntry, SmsThreadSummary,
};
use konnext_proto::{Capability, CapabilitySet};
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

fn populate_sample_phone_session(app: &mut KonnextApp, android_fp: CertFingerprint) {
    let phone = app.phone.session_mut(android_fp);
    phone.profile = Some(MobilePeerProfile {
        flavor: MobileApkFlavor::Standard,
        battery_percent: 76,
        charging: false,
        cellular_active: true,
        wifi_ssid_present: true,
        phone_to_phone_ready: true,
    });
    phone.sms_threads.push(SmsThreadSummary {
        thread_id: "t-1".into(),
        contact_name: "Alice".into(),
        address: "+15550101".into(),
        snippet: "See you at 5!".into(),
        timestamp_ms: 1000,
        unread_count: 2,
    });
    phone.sms_messages.push(SmsMessageEntry {
        message_id: "m-1".into(),
        thread_id: "t-1".into(),
        sender: "+15550101".into(),
        body: "See you at 5!".into(),
        timestamp_ms: 1000,
        outgoing: false,
        is_mms: false,
    });
    phone.call_logs.push(CallLogEntry {
        call_id: "c-1".into(),
        number: "+15550101".into(),
        display_name: "Alice".into(),
        direction: CallDirection::Incoming,
        timestamp_ms: 2000,
        duration_secs: 45,
    });
    phone.active_call = Some(CallStateEvent {
        call_id: "c-live".into(),
        state: CallState::Ringing,
        number: "+15550199".into(),
        display_name: "Bob".into(),
        bluetooth_hfp_active: true,
        auto_pause_media: true,
        timestamp_ms: 3000,
    });
    phone.media_auto_paused = true;
    phone.photos.push(PhotoItemMeta {
        id: "p-1".into(),
        album: "Camera".into(),
        filename: "IMG_1001.jpg".into(),
        width: 4032,
        height: 3024,
        timestamp_ms: 4000,
        size: 2048,
        blake3_hash: [0x11; 32],
    });
    phone.storage = Some(PhoneStorageSummary {
        total_bytes: 128 * 1024 * 1024 * 1024,
        available_bytes: 64 * 1024 * 1024 * 1024,
        quiet_auto_mount_ready: true,
    });
    phone.apps.push(PhoneAppInfo {
        package_name: "org.signal.securesms".into(),
        display_name: "Signal".into(),
        version_name: "7.0".into(),
        launchable: true,
    });
}

#[tokio::test]
async fn phone_pages_stay_hidden_for_desktop_peers_and_appear_for_android_ios() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let mut app = KonnextApp::from_bootstrap(
        engine.clone(),
        ev_rx,
        None,
        None,
        false,
        DetectedTheme {
            style: DesktopStyle::GnomeAdwaita,
            mode: ColorMode::Dark,
            accent: None,
        },
        snap,
    );

    assert_eq!(Page::ALL.len(), 26);
    assert_eq!(ToggleableModule::ALL.len(), 22);

    let phone_pages = [
        Page::Messages,
        Page::Calls,
        Page::Photos,
        Page::PhoneFiles,
        Page::PhoneScreen,
        Page::PhoneApps,
    ];
    for p in phone_pages {
        assert_eq!(p.scope(), PageScope::Phone);
        assert!(!app.is_page_enabled(p));
    }
    assert_eq!(matching_entries(&app, "messages"), Vec::new());
    assert_eq!(matching_entries(&app, "calls"), Vec::new());
    assert_eq!(matching_entries(&app, "photos"), Vec::new());

    let linux_fp = CertFingerprint([0x10; 32]);
    app.peers.push(PairedPeer {
        fingerprint: linux_fp,
        device_id: "desk-1".into(),
        device_name: "Workstation".into(),
        os: PeerOs::Linux,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    app.selected_peer = Some(linux_fp);
    for p in phone_pages {
        assert!(!app.is_page_enabled(p));
    }
    assert!(app.is_page_enabled(Page::Mirroring));
    assert_eq!(matching_entries(&app, "phone screen"), Vec::new());

    let android_fp = CertFingerprint([0x20; 32]);
    app.peers.push(PairedPeer {
        fingerprint: android_fp,
        device_id: "pixel-9".into(),
        device_name: "Pixel 9".into(),
        os: PeerOs::Android,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    let _ = update_app(&mut app, Message::SelectPeer(android_fp));
    for p in phone_pages {
        assert!(app.is_page_enabled(p));
    }
    assert!(!app.is_page_enabled(Page::Mirroring));
    assert!(!app.is_page_enabled(Page::Terminal));
    for q in [
        "messages",
        "calls",
        "photos",
        "phone files",
        "phone screen",
        "phone apps",
    ] {
        assert_ne!(matching_entries(&app, q), Vec::new());
    }

    let ios_fp = CertFingerprint([0x30; 32]);
    app.peers.push(PairedPeer {
        fingerprint: ios_fp,
        device_id: "iphone-16".into(),
        device_name: "iPhone 16".into(),
        os: PeerOs::Ios,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    let _ = update_app(&mut app, Message::SelectPeer(ios_fp));
    for p in phone_pages {
        assert!(app.is_page_enabled(p));
    }

    let _ = engine.send(konnext_core::engine::EngineCommand::Shutdown);
}

#[tokio::test(flavor = "multi_thread")]
async fn all_six_phone_views_incoming_call_banner_and_popout_render_across_locales_and_palettes() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let mut app = KonnextApp::from_bootstrap(
        engine.clone(),
        ev_rx,
        None,
        None,
        false,
        DetectedTheme {
            style: DesktopStyle::GnomeAdwaita,
            mode: ColorMode::Light,
            accent: None,
        },
        snap,
    );

    let android_fp = CertFingerprint([0x44; 32]);
    app.peers.push(PairedPeer {
        fingerprint: android_fp,
        device_id: "pixel-pro".into(),
        device_name: "Pixel Pro".into(),
        os: PeerOs::Android,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    app.connected.insert(android_fp);
    app.selected_peer = Some(android_fp);
    populate_sample_phone_session(&mut app, android_fp);

    let win_id = iced::window::Id::unique();
    app.windows.insert(
        win_id,
        WindowKind::PhoneApp {
            app_id: "org.signal.securesms".into(),
            title: "Signal".into(),
        },
    );
    assert!(window_title(&app, win_id).contains("Signal"));
    let _ = view_window(&app, win_id);

    for tokens in all_profiles() {
        assert!(wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5);
        assert!(wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5);
        let _ = sidebar_view(&app, tokens);
    }

    for locale in Locale::ALL {
        app.config.language = match locale {
            Locale::En => konnext_core::i18n::LanguagePreference::En,
            Locale::De => konnext_core::i18n::LanguagePreference::De,
            Locale::Es => konnext_core::i18n::LanguagePreference::Es,
            Locale::PtBr => konnext_core::i18n::LanguagePreference::PtBr,
            Locale::Ru => konnext_core::i18n::LanguagePreference::Ru,
            Locale::Tr => konnext_core::i18n::LanguagePreference::Tr,
            Locale::ZhCn => konnext_core::i18n::LanguagePreference::ZhCn,
        };
        for page in [
            Page::Overview,
            Page::Connection,
            Page::Messages,
            Page::Calls,
            Page::Photos,
            Page::PhoneFiles,
            Page::PhoneScreen,
            Page::PhoneApps,
        ] {
            app.page = page;
            let _ = view_root(&app);
        }
    }

    assert_pinch_zoom_and_call_clear_interactions(&mut app, android_fp).await;
    assert_seven_locale_phone_nav_headroom();

    let _ = engine.send(konnext_core::engine::EngineCommand::Shutdown);
}

async fn assert_pinch_zoom_and_call_clear_interactions(
    app: &mut KonnextApp,
    android_fp: CertFingerprint,
) {
    assert!(!app.join_caps.contains(Capability::Telephony));
    assert!(!app.join_caps.contains(Capability::PhoneNet));
    let _ = update_app(app, Message::ToggleJoinCap(Capability::Telephony, true));
    assert!(app.join_caps.contains(Capability::Telephony));

    for _ in 0..12 {
        let _ = update_app(app, Message::Phone(PhoneMsg::ZoomIn));
    }
    let zoomed = app
        .phone
        .session(android_fp)
        .expect("phone session")
        .pinch_zoom
        .zoom;
    assert!((zoomed - 5.0).abs() < f32::EPSILON);
    let _ = update_app(app, Message::Phone(PhoneMsg::ZoomOut));
    let zoomed_out = app
        .phone
        .session(android_fp)
        .expect("phone session")
        .pinch_zoom
        .zoom;
    assert!((1.0..5.0).contains(&zoomed_out));
    let _ = update_app(app, Message::Phone(PhoneMsg::ResetZoom));
    let reset_zoom = app
        .phone
        .session(android_fp)
        .expect("phone session")
        .pinch_zoom
        .zoom;
    assert!((reset_zoom - 1.0).abs() < f32::EPSILON);

    let _ = update_app(app, Message::Phone(PhoneMsg::TogglePhoneNet(false)));
    assert!(konnext_desktop::app_phone::active_ringing_call(app).is_some());
    assert_desktop_selected_call_and_quiet_mount(app, android_fp).await;

    app.phone
        .session_mut(android_fp)
        .active_call
        .as_mut()
        .expect("call")
        .state = CallState::Ended;
    assert!(konnext_desktop::app_phone::active_ringing_call(app).is_none());
}

async fn assert_desktop_selected_call_and_quiet_mount(
    app: &mut KonnextApp,
    android_fp: CertFingerprint,
) {
    // Even when a desktop peer (PeerOs::Linux) is selected, the global incoming-call banner
    // renders and routes AnswerCall / DeclineCall directly to the ringing phone peer_fp!
    let linux_fp = CertFingerprint([0x99; 32]);
    app.peers.push(PairedPeer {
        fingerprint: linux_fp,
        device_id: "linux-box".into(),
        device_name: "Desktop".into(),
        os: PeerOs::Linux,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    app.selected_peer = Some(linux_fp);
    assert!(konnext_desktop::app_phone::incoming_call_banner(app, app.tokens()).is_some());
    app.banner = None;
    let _ = update_app(
        app,
        Message::Phone(PhoneMsg::AnswerCall {
            peer_fp: android_fp,
            call_id: "c-live".into(),
        }),
    );
    assert_eq!(app.banner, None);
    let _ = update_app(
        app,
        Message::Phone(PhoneMsg::DeclineCall {
            peer_fp: android_fp,
            call_id: "c-live".into(),
        }),
    );
    assert_eq!(app.banner, None);
    let call_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < call_deadline {
        let _ = update_app(app, Message::EngineTick);
        if app
            .banner
            .as_ref()
            .is_some_and(|(_, m)| m.to_lowercase().contains("telephony"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        app.banner
            .as_ref()
            .is_some_and(|(is_err, msg)| *is_err && msg.to_lowercase().contains("telephony")),
        "AnswerCall from global banner with desktop selected should route to ringing phone peer"
    );

    // Switch back to android_fp and test ToggleQuietAutoMount dispatch -> EngineCommand::SetPhoneQuietAutoMount.
    app.selected_peer = Some(android_fp);
    app.banner = None;
    let _ = update_app(app, Message::Phone(PhoneMsg::ToggleQuietAutoMount(true)));
    assert!(
        app.phone
            .session(android_fp)
            .is_some_and(|s| s.quiet_auto_mount)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let _ = update_app(app, Message::EngineTick);
        if app
            .banner
            .as_ref()
            .is_some_and(|(_, m)| m.to_lowercase().contains("files"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        app.banner
            .as_ref()
            .is_some_and(|(is_err, msg)| *is_err && msg.to_lowercase().contains("files")),
        "EngineCommand::SetPhoneQuietAutoMount should enforce Files capability in engine"
    );

    // Disabling quiet auto-mount emits PhoneQuietAutoMountUpdated { enabled: false }.
    let _ = update_app(app, Message::Phone(PhoneMsg::ToggleQuietAutoMount(false)));
    app.phone.session_mut(android_fp).quiet_auto_mount = true;
    let deadline_off = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline_off {
        let _ = update_app(app, Message::EngineTick);
        if app
            .phone
            .session(android_fp)
            .is_some_and(|s| !s.quiet_auto_mount)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        app.phone
            .session(android_fp)
            .is_some_and(|s| !s.quiet_auto_mount)
    );
}

fn assert_seven_locale_phone_nav_headroom() {
    for page in [
        Page::Messages,
        Page::Calls,
        Page::Photos,
        Page::PhoneFiles,
        Page::PhoneScreen,
        Page::PhoneApps,
    ] {
        let en_chars = page.localized_label(Locale::En).chars().count();
        for locale in Locale::ALL {
            let localized = page.localized_label(locale);
            assert_ne!(localized, "");
            let loc_chars = localized.chars().count();
            assert!(
                loc_chars <= (en_chars * 2).max(28),
                "locale {locale:?} nav title '{localized}' too long for sidebar headroom"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_phone_views_render_to_valid_png() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, ev_rx, snap) =
        konnext_core::engine::KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn engine");
    let android_fp = CertFingerprint([0xA1; 32]);
    let mut app = KonnextApp::from_bootstrap(
        engine,
        ev_rx,
        None,
        None,
        false,
        konnext_platform::theme::DetectedTheme {
            style: konnext_platform::theme::DesktopStyle::GnomeAdwaita,
            mode: konnext_platform::theme::ColorMode::Dark,
            accent: None,
        },
        snap,
    );
    let mut phone_caps = CapabilitySet::default_desk();
    phone_caps.grant(konnext_proto::Capability::Telephony);
    phone_caps.grant(konnext_proto::Capability::PhoneNet);
    phone_caps.grant(konnext_proto::Capability::Screen);
    phone_caps.grant(konnext_proto::Capability::Kvm);
    phone_caps.grant(konnext_proto::Capability::Files);
    app.peers.push(PairedPeer {
        fingerprint: android_fp,
        device_id: "pixel-9-pro".to_string(),
        device_name: "Pixel 9 Pro".to_string(),
        os: PeerOs::Android,
        last_addr: Some("192.168.1.44:47900".parse().expect("addr")),
        granted_caps: phone_caps,
        auto_accept_files: false,
    });
    app.connected.insert(android_fp);
    app.selected_peer = Some(android_fp);

    {
        let sess = app.phone.session_mut(android_fp);
        sess.active_call = Some(konnext_proto::mobile::CallStateEvent {
            call_id: "call-live-1".to_string(),
            state: CallState::Ringing,
            number: "+1-555-0148".to_string(),
            display_name: "Maya Lin".to_string(),
            bluetooth_hfp_active: true,
            auto_pause_media: true,
            timestamp_ms: 1_796_512_000_000,
        });
        sess.sms_threads
            .push(konnext_proto::mobile::SmsThreadSummary {
                thread_id: "t-maya".to_string(),
                contact_name: "Maya Lin".to_string(),
                address: "+1-555-0148".to_string(),
                snippet: "On my way with the test phone!".to_string(),
                timestamp_ms: 1_796_511_980_000,
                unread_count: 1,
            });
        sess.call_logs.push(konnext_proto::mobile::CallLogEntry {
            call_id: "call-prev-1".to_string(),
            number: "+1-555-0192".to_string(),
            display_name: "Alex Rivera".to_string(),
            direction: konnext_proto::mobile::CallDirection::Outgoing,
            timestamp_ms: 1_796_510_000_000,
            duration_secs: 184,
        });
        sess.bluetooth_hfp_active = true;
        sess.media_auto_paused = true;
        sess.screen_streaming = true;
        sess.phonenet_proxy_addr = Some("127.0.0.1:41080".parse().expect("proxy addr"));
        sess.phonenet_status = konnext_proto::mobile::PhoneNetStatus {
            active: true,
            cellular_connected: true,
            active_tunnels: 2,
            bytes_tx: 48_120,
            bytes_rx: 294_912,
        };
        sess.apps.push(konnext_proto::mobile::PhoneAppInfo {
            package_name: "org.konnext.Konnext".to_string(),
            display_name: "Konnext Mobile".to_string(),
            version_name: "0.1.0".to_string(),
            launchable: true,
        });
    }

    let _ = update_app(&mut app, Message::Navigate(Page::Calls));
    let calls_png = konnext_desktop::snapshot::render_desktop_snapshot_png(&app, 1080, 740)
        .expect("render desktop Calls view");
    assert!(calls_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let _ = update_app(&mut app, Message::Navigate(Page::PhoneScreen));
    let screen_png = konnext_desktop::snapshot::render_desktop_snapshot_png(&app, 1080, 740)
        .expect("render desktop PhoneScreen view");
    assert!(screen_png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_ne!(calls_png, screen_png);

    let _ = update_app(&mut app, Message::Navigate(Page::PhoneApps));
    let apps_png = konnext_desktop::snapshot::render_desktop_snapshot_png(&app, 1080, 740)
        .expect("render desktop PhoneApps view");
    assert!(apps_png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_ne!(screen_png, apps_png);
}
