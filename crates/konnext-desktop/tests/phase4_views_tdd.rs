use konnext_core::engine::{EngineCommand, KonnextEngine};
use konnext_core::i18n::{LanguagePreference, Locale};
use konnext_core::store::PairedPeer;
use konnext_desktop::app::{update_app, view_root};
use konnext_desktop::app_phase4::{
    BiometricChallengeStatus, MeshStreamKind, P4Key, Phase4Msg, PortableModeInfo, ProximityState,
    p4_t,
};
use konnext_desktop::cli_send::PortableSource;
use konnext_desktop::snapshot::render_desktop_snapshot_png;
use konnext_desktop::state::{KonnextApp, Message, Page};
use konnext_desktop::theme::{ThemeTokens, wcag_contrast};
use konnext_desktop::views::{
    airplay_smb, deck, konnext_iphone, login_admin, multi_device, phone_unlock, rezume,
    sidebar_view,
};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_platform::theme::{ColorMode, DesktopStyle, DetectedTheme};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::{PeerOs, ScreenEdge};
use konnext_proto::phase4::{
    BiometricModality, BiometricUnlockChallenge, DaemonMode, DeckPreset, IphoneUsbSessionOffer,
    ReZumeKind, ReZumeOffer,
};
use konnext_proto::screen::AppWindowInfo;
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use uuid::Uuid;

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

fn lang_pref(locale: Locale) -> LanguagePreference {
    match locale {
        Locale::En => LanguagePreference::En,
        Locale::De => LanguagePreference::De,
        Locale::Es => LanguagePreference::Es,
        Locale::PtBr => LanguagePreference::PtBr,
        Locale::Ru => LanguagePreference::Ru,
        Locale::Tr => LanguagePreference::Tr,
        Locale::ZhCn => LanguagePreference::ZhCn,
    }
}

async fn spawn_desktop_app(
    dir: &TempDir,
    style: DesktopStyle,
    mode: ColorMode,
) -> (konnext_core::engine::EngineHandle, KonnextApp) {
    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let app = KonnextApp::from_bootstrap(
        engine.clone(),
        ev_rx,
        None,
        None,
        false,
        DetectedTheme {
            style,
            mode,
            accent: None,
        },
        snap,
    );
    (engine, app)
}

fn seed_rich_phase4_state(app: &mut KonnextApp) {
    let (peer_a, peer_b) = seed_peers_and_mesh(app);
    seed_deck_and_rezume(app, peer_a);
    seed_admin_unlock_airplay_iphone(app);
    let _ = peer_b;
}

fn seed_peers_and_mesh(app: &mut KonnextApp) -> (CertFingerprint, CertFingerprint) {
    let peer_a = CertFingerprint([0x1A; 32]);
    let peer_b = CertFingerprint([0x2B; 32]);
    let mut desk_caps = CapabilitySet::default_desk();
    desk_caps.grant(Capability::Screen);
    desk_caps.grant(Capability::Audio);
    desk_caps.grant(Capability::Power);

    let mut laptop_caps = CapabilitySet::default_desk();
    laptop_caps.grant(Capability::Unlock);
    laptop_caps.grant(Capability::Camera);

    app.peers = vec![
        PairedPeer {
            fingerprint: peer_a,
            device_id: "studio-linux".into(),
            device_name: "Studio Linux".into(),
            os: PeerOs::Linux,
            last_addr: Some("192.168.1.24:47900".parse().expect("addr")),
            granted_caps: desk_caps,
            auto_accept_files: true,
        },
        PairedPeer {
            fingerprint: peer_b,
            device_id: "thinkpad-win".into(),
            device_name: "ThinkPad Win11".into(),
            os: PeerOs::Windows,
            last_addr: Some("192.168.1.35:47900".parse().expect("addr")),
            granted_caps: laptop_caps,
            auto_accept_files: false,
        },
    ];
    app.connected.insert(peer_a);
    app.connected.insert(peer_b);
    app.selected_peer = Some(peer_a);
    app.lan_ips = vec!["192.168.1.24".parse().expect("lan ip")];
    app.local_monitors = vec![MonitorInfo {
        id: "dp-1".into(),
        name: "Dell 4K".into(),
        x: 0,
        y: 0,
        width: 3840,
        height: 2160,
        scale_percent: 150,
        primary: true,
    }];

    for msg in [
        Phase4Msg::SetMeshPeerEdge {
            peer_fp: peer_a,
            edge: ScreenEdge::Right,
        },
        Phase4Msg::SetMeshPeerEdge {
            peer_fp: peer_b,
            edge: ScreenEdge::Left,
        },
        Phase4Msg::ToggleMeshShareStream {
            target_fp: peer_a,
            kind: MeshStreamKind::Screen,
        },
        Phase4Msg::ToggleMeshManager {
            peer_fp: peer_a,
            approved: true,
        },
        Phase4Msg::ToggleAcrossDevicesNotifs(true),
    ] {
        let _ = update_app(app, Message::Phase4(msg));
    }
    (peer_a, peer_b)
}

fn seed_deck_and_rezume(app: &mut KonnextApp, peer_a: CertFingerprint) {
    for msg in [
        Phase4Msg::SelectDeckPreset(DeckPreset::Dev),
        Phase4Msg::ToggleObsConnect,
        Phase4Msg::SetDeckBrightness(82),
    ] {
        let _ = update_app(app, Message::Phase4(msg));
    }

    let tab_id = Uuid::new_v4();
    let yt_id = Uuid::new_v4();
    let doc_id = Uuid::new_v4();
    app.phase4.rezume_offers = vec![
        ReZumeOffer {
            offer_id: tab_id,
            kind: ReZumeKind::BrowserTab,
            app_name: "Firefox".into(),
            title: "Konnext Architecture Spec".into(),
            url: Some("https://github.com/aka-0x4C3DD/konnext".into()),
            doc_path: None,
            live_edit_port: None,
            live_edit_cert_fp: None,
            live_edit_token: None,
        },
        ReZumeOffer {
            offer_id: yt_id,
            kind: ReZumeKind::YouTubeVideo { position_secs: 425 },
            app_name: "Chromium".into(),
            title: "Rust QUIC Deep Dive".into(),
            url: Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=425s".into()),
            doc_path: None,
            live_edit_port: None,
            live_edit_cert_fp: None,
            live_edit_token: None,
        },
        ReZumeOffer {
            offer_id: doc_id,
            kind: ReZumeKind::DocumentLiveEdit,
            app_name: "LibreOffice Writer".into(),
            title: "Release Notes Draft.odt".into(),
            url: None,
            doc_path: Some("docs/release-notes.odt".into()),
            live_edit_port: Some(8443),
            live_edit_cert_fp: Some(peer_a),
            live_edit_token: Some("secret-bearer-token-never-shown".into()),
        },
    ];
    app.phase4.selected_rezume_offer = Some(doc_id);
    app.phase4.rezume_windows = vec![
        AppWindowInfo {
            window_id: 101,
            app_name: "Firefox".into(),
            title: "GitHub — aka-0x4C3DD/konnext".into(),
            monitor_id: 0,
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        },
        AppWindowInfo {
            window_id: 202,
            app_name: "Code".into(),
            title: "konnext — Workspace".into(),
            monitor_id: 0,
            x: 120,
            y: 40,
            width: 1600,
            height: 960,
        },
    ];
    app.phase4.selected_rezume_window_id = Some(101);
    let _ = update_app(app, Message::Phase4(Phase4Msg::ToggleReZumeLiveEdit(true)));
}

fn seed_admin_unlock_airplay_iphone(app: &mut KonnextApp) {
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetDaemonMode(DaemonMode::SystemWide)),
    );
    app.phase4.portable_status = PortableModeInfo {
        active: true,
        source: Some(PortableSource::MarkerFile),
        data_dir: app.config_dir.join("konnext-portable-data"),
    };

    for msg in [
        Phase4Msg::ToggleProximityLock(true),
        Phase4Msg::ToggleBiometricUnlock(true),
        Phase4Msg::SimulateRssiSample(-62),
        Phase4Msg::ToggleAirPlayReceiver(true),
        Phase4Msg::ToggleSmbShare(true),
        Phase4Msg::RegenerateSmbCredentials,
        Phase4Msg::SetAppleIdEmail("dev@example.org".into()),
        Phase4Msg::SetAppleIdSecret("abcd-efgh-ijkl-mnop".into()),
        Phase4Msg::ToggleIpaAutoRefresh(true),
        Phase4Msg::SignAndStageIpa,
    ] {
        let _ = update_app(app, Message::Phase4(msg));
    }
    app.phase4.iphone_usb_devices = vec![IphoneUsbSessionOffer {
        session_id: Uuid::new_v4(),
        udid_hash: [0x7C; 32],
        device_name: "iPhone 16 Pro".into(),
        ios_version: "18.3".into(),
        tunnel_port: 49200,
        touch_enabled: true,
    }];
}

#[tokio::test(flavor = "multi_thread")]
async fn phase4_seven_views_render_across_all_palettes_locales_and_states() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, mut app) =
        spawn_desktop_app(&dir, DesktopStyle::GnomeAdwaita, ColorMode::Dark).await;

    let phase4_pages = [
        Page::MultiDevice,
        Page::Deck,
        Page::ReZume,
        Page::LoginAdmin,
        Page::PhoneUnlock,
        Page::AirPlaySmb,
        Page::KonnextIphone,
    ];

    // 1. Empty / disconnected state across all 8 palettes and 7 locales
    for tokens in all_profiles() {
        assert!(wcag_contrast(tokens.text_primary, tokens.window_bg) >= 4.5);
        assert!(wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5);
        assert!(wcag_contrast(tokens.text_muted, tokens.card_bg) >= 4.5);
        assert!(wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5);
        assert!(wcag_contrast(tokens.danger, tokens.window_bg) >= 4.5);
        let _ = sidebar_view(&app, tokens);
        for page in phase4_pages {
            app.page = page;
            let _ = match page {
                Page::MultiDevice => multi_device::view(&app, tokens),
                Page::Deck => deck::view(&app, tokens),
                Page::ReZume => rezume::view(&app, tokens),
                Page::LoginAdmin => login_admin::view(&app, tokens),
                Page::PhoneUnlock => phone_unlock::view(&app, tokens),
                Page::AirPlaySmb => airplay_smb::view(&app, tokens),
                Page::KonnextIphone => konnext_iphone::view(&app, tokens),
                _ => unreachable!(),
            };
        }
    }

    // 2. Active / populated state + error & loading states across all 7 locales
    seed_rich_phase4_state(&mut app);
    for locale in Locale::ALL {
        app.config.language = lang_pref(locale);
        for page in phase4_pages {
            app.page = page;
            app.phase4.error = None;
            app.phase4.loading_page = None;
            let _ = view_root(&app);

            app.phase4.loading_page = Some(page);
            let _ = view_root(&app);

            app.phase4.loading_page = None;
            app.phase4.error = Some((page, "Validation test error".to_string()));
            let _ = view_root(&app);
        }
    }

    let _ = engine.send(EngineCommand::Shutdown);
}

#[tokio::test(flavor = "multi_thread")]
async fn phase4_interactive_validation_transitions_and_secret_masking() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, mut app) =
        spawn_desktop_app(&dir, DesktopStyle::WindowsFluent, ColorMode::Light).await;

    let peer = CertFingerprint([0x55; 32]);
    let mut caps = CapabilitySet::default_desk();
    caps.grant(Capability::Power);
    caps.grant(Capability::Unlock);
    app.peers.push(PairedPeer {
        fingerprint: peer,
        device_id: "peer-1".into(),
        device_name: "Desk Peer".into(),
        os: PeerOs::Windows,
        last_addr: None,
        granted_caps: caps,
        auto_accept_files: false,
    });
    app.connected.insert(peer);
    app.selected_peer = Some(peer);

    assert_mesh_and_deck_transitions(&mut app, peer);
    assert_rezume_and_unlock_transitions(&mut app);
    assert_airplay_smb_and_iphone_transitions(&mut app);

    let _ = engine.send(EngineCommand::Shutdown);
}

fn assert_mesh_and_deck_transitions(app: &mut KonnextApp, peer: CertFingerprint) {
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::WolMacChanged("FF:FF:FF:FF:FF:FF".into())),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::SendWakeOnLan));
    assert!(app.phase4.error.is_some());
    assert_eq!(app.phase4.wol_packets_sent, 0);

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::WolMacChanged("00:11:22:33:44:55".into())),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::SendWakeOnLan));
    assert_eq!(app.phase4.error, None);
    assert_eq!(app.phase4.wol_packets_sent, 1);

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetMeshPeerEdge {
            peer_fp: peer,
            edge: ScreenEdge::Top,
        }),
    );
    assert_eq!(app.phase4.mesh_placements.len(), 1);
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::ToggleMeshManager {
            peer_fp: peer,
            approved: true,
        }),
    );
    assert!(app.phase4.mesh_managers.contains(&peer));

    let _ = update_app(app, Message::Phase4(Phase4Msg::SetDeckBlur(200)));
    assert_eq!(app.phase4.deck_look.blur_radius, 64);
    let _ = update_app(app, Message::Phase4(Phase4Msg::SetDeckOpacity(2)));
    assert_eq!(app.phase4.deck_look.opacity_percent, 10);
    let _ = update_app(app, Message::Phase4(Phase4Msg::SetDeckColumns(12)));
    assert_eq!(app.phase4.deck_look.columns, 8);
    let _ = update_app(app, Message::Phase4(Phase4Msg::TickDeckQuota(999_999)));
    assert_eq!(app.phase4.deck_telemetry.quota_remaining_secs, Some(0));
    let first_tile = app.phase4.deck_spaces[0].tiles[0].tile_id;
    let _ = update_app(app, Message::Phase4(Phase4Msg::InvokeDeckTile(first_tile)));
    assert_eq!(app.phase4.deck_invoke_count, 1);

    for bad_slug in [
        "owner/repo?q=1",
        "owner/repo#frag",
        "owner/a..b",
        "../escape",
    ] {
        let _ = update_app(
            app,
            Message::Phase4(Phase4Msg::DeckCiRepoChanged(bad_slug.into())),
        );
        let _ = update_app(app, Message::Phase4(Phase4Msg::CheckGithubCi));
        assert!(
            app.phase4.error.is_some(),
            "expected CI repo slug `{bad_slug}` to be rejected"
        );
    }
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::DeckCiRepoChanged("aka-0x4C3DD/konnext".into())),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::CheckGithubCi));
    assert_eq!(app.phase4.error, None);
}

fn assert_rezume_and_unlock_transitions(app: &mut KonnextApp) {
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::ReZumeUrlDraftChanged(
            "javascript:alert(1)".into(),
        )),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::StageLocalReZumeOffer));
    assert!(app.phase4.error.is_some());

    let _ = update_app(app, Message::Phase4(Phase4Msg::DismissError));
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::ReZumeUrlDraftChanged(
            "https://konnext.org/docs".into(),
        )),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::StageLocalReZumeOffer));
    assert_eq!(app.phase4.error, None);
    assert_eq!(app.phase4.rezume_offers.len(), 1);

    let offer_id = app.phase4.rezume_offers[0].offer_id;
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::RespondReZume {
            offer_id,
            accepted: true,
        }),
    );
    assert_eq!(app.phase4.rezume_decisions.len(), 1);
    assert!(app.phase4.rezume_decisions[0].accepted);

    let _ = update_app(app, Message::Phase4(Phase4Msg::RotateReZumeToken));
    assert!(app.phase4.rezume_live_edit_token_masked.contains("••••"));

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetProximityThresholdDbm(-70)),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::ToggleProximityLock(true)));
    let _ = update_app(app, Message::Phase4(Phase4Msg::SimulateRssiSample(-58)));
    assert_eq!(app.phase4.proximity_state, ProximityState::InRange);
    let _ = update_app(app, Message::Phase4(Phase4Msg::SimulateRssiSample(-85)));
    assert!(matches!(
        app.phase4.proximity_state,
        ProximityState::GraceCountdown { .. }
    ));

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SelectBiometricModality(
            BiometricModality::TouchId,
        )),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::ToggleBiometricUnlock(true)));
    let _ = update_app(app, Message::Phase4(Phase4Msg::TriggerBiometricChallenge));
    assert_eq!(
        app.phase4.biometric_status,
        BiometricChallengeStatus::Pending
    );
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::ResolveBiometricChallenge { approved: true }),
    );
    assert_eq!(
        app.phase4.biometric_status,
        BiometricChallengeStatus::Unlocked
    );
}

fn assert_airplay_smb_and_iphone_transitions(app: &mut KonnextApp) {
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::ToggleAirPlayPinRequired(true)),
    );
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetAirPlayPin("airplay-pin-secret".into())),
    );
    assert!(app.phase4.error.is_some());
    assert!(
        !format!("{:?}", app.phase4).contains("airplay-pin-secret"),
        "airplay_pin_draft leaked plaintext into Debug output"
    );
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetAirPlayPin("4829".into())),
    );
    assert_eq!(app.phase4.error, None);

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetSmbShareName("../escape".into())),
    );
    assert!(app.phase4.error.is_some());
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetSmbShareName("KonnextShare".into())),
    );
    assert_eq!(app.phase4.error, None);
    let _ = update_app(app, Message::Phase4(Phase4Msg::RegenerateSmbCredentials));
    assert!(app.phase4.smb_password_set);
    let smb_secret = app.phase4.smb_password.as_str().to_string();
    assert_ne!(smb_secret.len(), 0);

    let live_edit_secret = app.phase4.rezume_live_edit_token.as_str().to_string();
    assert_ne!(live_edit_secret.len(), 0);
    app.phase4.rezume_offers.push(ReZumeOffer {
        offer_id: Uuid::new_v4(),
        kind: ReZumeKind::DocumentLiveEdit,
        app_name: "LibreOffice Writer".into(),
        title: "Confidential.odt".into(),
        url: None,
        doc_path: Some("docs/confidential.odt".into()),
        live_edit_port: Some(8443),
        live_edit_cert_fp: Some(CertFingerprint([0x33; 32])),
        live_edit_token: Some("rezume-offer-secret-token".into()),
    });
    app.phase4.biometric_challenge = Some(BiometricUnlockChallenge {
        challenge_id: Uuid::new_v4(),
        requester_fp: CertFingerprint([0x11; 32]),
        nonce: [0xAB; 32],
        issued_at_ms: 1_700_000_000_000,
        expires_at_ms: 1_700_000_060_000,
        reason: "Unlock test".into(),
    });

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetAppleIdEmail("bad-email".into())),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::SignAndStageIpa));
    assert!(app.phase4.error.is_some());

    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetAppleIdEmail("ios@example.org".into())),
    );
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetAppleIdSecret(
            "super-secret-apple-token".into(),
        )),
    );
    let _ = update_app(
        app,
        Message::Phase4(Phase4Msg::SetObsPassword("super-secret-obs-pw".into())),
    );
    let _ = update_app(app, Message::Phase4(Phase4Msg::SignAndStageIpa));
    assert_eq!(app.phase4.error, None);
    assert!(app.phase4.ipa_status.signed_ready);

    let debug_dump = format!("{:?}", app.phase4);
    for secret in [
        "super-secret-apple-token",
        "super-secret-obs-pw",
        smb_secret.as_str(),
        live_edit_secret.as_str(),
        "rezume-offer-secret-token",
        "secret-bearer-token-never-shown",
    ] {
        assert!(
            !debug_dump.contains(secret),
            "secret `{secret}` leaked into Phase4DesktopState Debug output"
        );
    }
    assert!(!debug_dump.contains("4829"));
    assert!(!debug_dump.contains("171, 171, 171"));
    assert!(debug_dump.contains("[REDACTED]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn phase4_seven_views_render_to_distinct_1080x740_png_snapshots() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, mut app) =
        spawn_desktop_app(&dir, DesktopStyle::GnomeAdwaita, ColorMode::Dark).await;
    seed_rich_phase4_state(&mut app);

    let out_dir = std::env::var_os("KONNEXT_PHASE4_SNAPSHOT_DIR").map(std::path::PathBuf::from);
    let mut rendered: Vec<(Page, Vec<u8>)> = Vec::new();
    for (page, slug) in [
        (Page::MultiDevice, "multi_device"),
        (Page::Deck, "deck"),
        (Page::ReZume, "rezume"),
        (Page::LoginAdmin, "login_admin"),
        (Page::PhoneUnlock, "phone_unlock"),
        (Page::AirPlaySmb, "airplay_smb"),
        (Page::KonnextIphone, "konnext_iphone"),
    ] {
        let _ = update_app(&mut app, Message::Navigate(page));
        let png = render_desktop_snapshot_png(&app, 1080, 740)
            .unwrap_or_else(|e| panic!("render snapshot for {page:?}: {e}"));
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.len() > 2_000, "{page:?} PNG unexpectedly tiny");
        if let Some(ref dir_path) = out_dir {
            std::fs::create_dir_all(dir_path).expect("create snapshot output dir");
            let file_path = dir_path.join(format!("phase4_{slug}.png"));
            std::fs::write(&file_path, &png).expect("write phase4 snapshot png");
        }
        rendered.push((page, png));
    }

    for i in 0..rendered.len() {
        for j in (i + 1)..rendered.len() {
            assert_ne!(
                rendered[i].1, rendered[j].1,
                "{:?} and {:?} rendered identical pixels",
                rendered[i].0, rendered[j].0
            );
        }
    }

    if let Some(ref dir_path) = out_dir {
        app.config.theme_preference = konnext_core::store::ThemePreference::WindowsFluent;
        app.config.color_mode = konnext_core::store::ColorModePreference::Light;
        let _ = update_app(&mut app, Message::Navigate(Page::Deck));
        let light_png =
            render_desktop_snapshot_png(&app, 1080, 740).expect("render light Deck snapshot");
        std::fs::write(dir_path.join("phase4_deck_light.png"), &light_png)
            .expect("write light Deck snapshot");
    }

    let _ = engine.send(EngineCommand::Shutdown);
}

#[test]
fn phase4_seven_locale_labels_and_sidebar_headroom() {
    for page in [
        Page::MultiDevice,
        Page::Deck,
        Page::ReZume,
        Page::LoginAdmin,
        Page::PhoneUnlock,
        Page::AirPlaySmb,
        Page::KonnextIphone,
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

    let p4_keys = [
        P4Key::ProbingState,
        P4Key::NoPairedMeshPeers,
        P4Key::DedupCounterTitle,
        P4Key::ResetCounter,
        P4Key::SendWolPacket,
        P4Key::WolTargetMac,
        P4Key::ApproveManager,
        P4Key::RevokeManager,
        P4Key::DeckTileLookSection,
        P4Key::DeckObsSection,
        P4Key::DeckApplySpace,
        P4Key::DeckConnectObs,
        P4Key::DeckDisconnectObs,
        P4Key::DeckRecord,
        P4Key::DeckStream,
        P4Key::DeckBrightness,
        P4Key::DeckMasterVolume,
        P4Key::ReZumeStageLocal,
        P4Key::ReZumeRotateToken,
        P4Key::ReZumeNoCandidates,
        P4Key::ReZumeAccept,
        P4Key::ReZumeDecline,
        P4Key::LoginAdminProbeBtn,
        P4Key::LoginAdminReadinessSection,
        P4Key::LoginAdminPortableActive,
        P4Key::LoginAdminPortableStandard,
        P4Key::PhoneUnlockTrigger,
        P4Key::PhoneUnlockApproveSim,
        P4Key::PhoneUnlockDeclineSim,
        P4Key::PhoneUnlockLiveRssi,
        P4Key::AirPlayPinLabel,
        P4Key::SmbReadOnlyLabel,
        P4Key::SmbRegenCreds,
        P4Key::IphoneSignStageBtn,
        P4Key::IphoneScanUsbBtn,
        P4Key::IphoneUsbStreamToggle,
        P4Key::IphoneUsbMeshToggle,
    ];
    for locale in Locale::ALL {
        for key in p4_keys {
            assert_ne!(p4_t(locale, key), "", "{locale:?}::{key:?} empty");
        }
    }
}

#[tokio::test]
async fn phase4_ui_actions_drive_live_engine_and_drain_background_events() {
    let dir = TempDir::new().expect("tempdir");
    let (engine, mut app) =
        spawn_desktop_app(&dir, DesktopStyle::GnomeAdwaita, ColorMode::Dark).await;
    app.config.receive_dir = dir.path().join("share");
    app.lan_ips = vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)];

    let _ = update_app(
        &mut app,
        Message::Phase4(Phase4Msg::SetDaemonMode(DaemonMode::Simple)),
    );
    let _ = update_app(
        &mut app,
        Message::Phase4(Phase4Msg::ToggleAirPlayReceiver(true)),
    );
    let _ = update_app(&mut app, Message::Phase4(Phase4Msg::ToggleSmbShare(true)));

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let _ = update_app(&mut app, Message::EngineTick);
        if app.phase4.airplay_status.active
            && app.phase4.airplay_status.airplay_port != 7000
            && app.phase4.smb_offer.active
            && app.phase4.smb_offer.port != 4450
            && app.phase4.notice.is_some()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out draining Phase 4 engine events into app.phase4: ap={:?}, smb={:?}",
            app.phase4.airplay_status,
            app.phase4.smb_offer
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    assert_eq!(app.phase4.daemon_mode, DaemonMode::Simple);
    let ap_port = app.phase4.airplay_status.airplay_port;
    let smb_port = app.phase4.smb_offer.port;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", ap_port))
            .await
            .is_ok(),
        "AirPlay UI toggle must bind real listening port {ap_port}"
    );
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", smb_port))
            .await
            .is_ok(),
        "SMB UI toggle must bind real listening port {smb_port}"
    );

    let _ = update_app(
        &mut app,
        Message::Phase4(Phase4Msg::ToggleAirPlayReceiver(false)),
    );
    let _ = update_app(&mut app, Message::Phase4(Phase4Msg::ToggleSmbShare(false)));

    let stop_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let _ = update_app(&mut app, Message::EngineTick);
        if !app.phase4.airplay_status.active && !app.phase4.smb_offer.active {
            break;
        }
        assert!(
            tokio::time::Instant::now() < stop_deadline,
            "timed out waiting for AirPlay/SMB stop events"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let _ = engine.send(EngineCommand::Shutdown);
}
