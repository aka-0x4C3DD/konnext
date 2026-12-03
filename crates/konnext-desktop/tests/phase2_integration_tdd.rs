use konnext_core::engine::KonnextEngine;
use konnext_core::modules::ToggleableModule;
use konnext_core::store::{ColorModePreference, PairedPeer, ThemePreference};
use konnext_desktop::app::{update_app, view_root};
use konnext_desktop::state::{KonnextApp, Message, Page, PageScope};
use konnext_desktop::views::apps::AppsMsg;
use konnext_desktop::views::audio::AudioViewMsg;
use konnext_desktop::views::camera_controller::{CameraCardItem, CameraViewMsg};
use konnext_desktop::views::mirroring::MirroringMsg;
use konnext_desktop::views::mount::{ConnectState, MountMsg};
use konnext_desktop::views::share_screen::ShareScreenMsg;
use konnext_desktop::views::sidebar_view;
use konnext_platform::display_kvm::MonitorInfo;
use konnext_platform::theme::{ColorMode, DesktopStyle, DetectedTheme};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::CameraDeviceInfo;
use konnext_proto::message::PeerOs;
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;

#[test]
fn page_enum_covers_all_15_modules_and_labels() {
    assert_eq!(Page::ALL.len(), 19);
    for module in ToggleableModule::ALL {
        let matched = Page::ALL
            .iter()
            .copied()
            .find(|p| p.module() == Some(module));
        assert!(
            matched.is_some(),
            "missing Page mapping for ToggleableModule::{module:?}"
        );
    }

    assert_eq!(Page::Mirroring.label(), "Mirroring");
    assert_eq!(Page::ShareScreen.label(), "Share screen");
    assert_eq!(Page::Apps.label(), "Apps");
    assert_eq!(Page::Files.label(), "File Sharing");
    assert_eq!(Page::Mount.label(), "Mount");
    assert_eq!(Page::Audio.label(), "Audio");
    assert_eq!(Page::CameraController.label(), "Camera & Controller");
    assert_eq!(Page::Terminal.label(), "Terminal");

    assert_eq!(Page::CameraController.scope(), PageScope::Computer);
    assert_eq!(Page::Mirroring.scope(), PageScope::Computer);
    assert_eq!(Page::ShareScreen.scope(), PageScope::Computer);
    assert_eq!(Page::Apps.scope(), PageScope::Computer);
    assert_eq!(Page::Files.scope(), PageScope::Computer);
    assert_eq!(Page::Mount.scope(), PageScope::Computer);
    assert_eq!(Page::Audio.scope(), PageScope::Computer);
    assert_eq!(Page::Terminal.scope(), PageScope::Computer);
    assert_eq!(Page::Activity.scope(), PageScope::Global);
    assert_eq!(Page::Overview.scope(), PageScope::Global);
}

#[tokio::test]
async fn sidebar_module_toggles_and_computer_scoping_filter_pages() {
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

    for page in Page::ALL {
        assert!(app.is_page_enabled(page));
    }

    app.page = Page::CameraController;
    let _ = update_app(
        &mut app,
        Message::ToggleModule(ToggleableModule::CameraController, false),
    );
    assert!(!app.is_page_enabled(Page::CameraController));
    assert_eq!(app.page, Page::Overview);
    let _ = update_app(
        &mut app,
        Message::ToggleModule(ToggleableModule::CameraController, true),
    );
    assert!(app.is_page_enabled(Page::CameraController));

    let phone_fp = CertFingerprint([0xAA; 32]);
    app.peers.push(PairedPeer {
        fingerprint: phone_fp,
        device_id: "phone-1".to_string(),
        device_name: "Pixel 9".to_string(),
        os: PeerOs::Android,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    app.selected_peer = Some(phone_fp);
    assert!(!app.is_page_enabled(Page::Mirroring));
    assert!(!app.is_page_enabled(Page::CameraController));
    assert!(!app.is_page_enabled(Page::Terminal));
    assert!(app.is_page_enabled(Page::Overview));
    assert!(app.is_page_enabled(Page::Activity));

    let desk_fp = CertFingerprint([0xBB; 32]);
    app.peers.push(PairedPeer {
        fingerprint: desk_fp,
        device_id: "desk-2".to_string(),
        device_name: "Workstation".to_string(),
        os: PeerOs::Linux,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    app.selected_peer = Some(desk_fp);
    assert!(app.is_page_enabled(Page::Mirroring));
    assert!(app.is_page_enabled(Page::CameraController));
    assert!(app.is_page_enabled(Page::Terminal));

    let _ = engine.send(konnext_core::engine::EngineCommand::Shutdown);
}

#[tokio::test]
async fn connection_search_and_all_phase2_views_render_across_all_8_native_themes() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let mut app = KonnextApp::from_bootstrap(
        engine.clone(),
        ev_rx,
        None,
        None,
        true,
        DetectedTheme {
            style: DesktopStyle::KdeBreeze,
            mode: ColorMode::Dark,
            accent: None,
        },
        snap,
    );

    assert!(!app.join_caps.contains(Capability::Terminal));
    assert!(!app.config.allow_incoming_terminal.is_enabled());

    let peer_fp = CertFingerprint([0x42; 32]);
    app.peers.push(PairedPeer {
        fingerprint: peer_fp,
        device_id: "peer-desk".to_string(),
        device_name: "Studio-Mac".to_string(),
        os: PeerOs::MacOs,
        last_addr: None,
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: false,
    });
    app.selected_peer = Some(peer_fp);
    assert!(!app.peers[0].granted_caps.contains(Capability::Terminal));

    let _ = update_app(&mut app, Message::ToggleAllowIncomingTerminal(true));
    assert!(app.config.allow_incoming_terminal.is_enabled());
    let _ = update_app(&mut app, Message::ToggleAllowIncomingTerminal(false));
    assert!(!app.config.allow_incoming_terminal.is_enabled());

    for q in [
        "mirroring",
        "share screen",
        "apps",
        "drive",
        "mount",
        "audio",
        "camera",
        "terminal",
    ] {
        assert!(
            !konnext_desktop::views::search::matching_entries(&app, q).is_empty(),
            "Quick Search failed to match Phase 2 query '{q}'"
        );
    }

    for pref in [
        ThemePreference::GnomeAdwaita,
        ThemePreference::KdeBreeze,
        ThemePreference::WindowsFluent,
        ThemePreference::MacOsHig,
    ] {
        for mode in [ColorModePreference::Light, ColorModePreference::Dark] {
            app.config.theme_preference = pref;
            app.config.color_mode = mode;
            let _ = sidebar_view(&app, app.tokens());
            for page in Page::ALL {
                app.page = page;
                app.search_open = true;
                let _ = view_root(&app);
            }
        }
    }

    let _ = engine.send(konnext_core::engine::EngineCommand::Shutdown);
}

#[tokio::test]
async fn phase2_message_handlers_surface_explicit_errors_when_peer_not_connected() {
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
    app.phase2.share_screen.monitors = vec![MonitorInfo {
        id: "m0".to_string(),
        name: "Primary".to_string(),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        scale_percent: 100,
        primary: true,
    }];
    app.phase2.camera.cameras = vec![CameraCardItem::from_info(
        CameraDeviceInfo {
            device_id: "cam0".to_string(),
            name: "Integrated Camera".to_string(),
            max_width: 1280,
            max_height: 720,
            max_fps: 30,
        },
        false,
    )];

    for msg in [
        Message::Mirroring(MirroringMsg::StartRequested),
        Message::ShareScreen(ShareScreenMsg::ShareMonitor(0)),
        Message::Apps(AppsMsg::Refresh),
        Message::DriveSyncNow,
        Message::Audio(AudioViewMsg::ToggleOutputStream(true)),
        Message::Camera(CameraViewMsg::ToggleCameraShare {
            device_id: "cam0".to_string(),
            enabled: true,
        }),
    ] {
        app.banner = None;
        let _ = update_app(&mut app, msg);
        assert!(
            matches!(app.banner, Some((true, ref s)) if !s.is_empty()),
            "expected explicit error banner when no peer is connected"
        );
    }

    let _ = update_app(&mut app, Message::Mount(MountMsg::Connect));
    assert!(matches!(
        app.phase2.mount.connect.state,
        ConnectState::Error(_)
    ));

    let _ = engine.send(konnext_core::engine::EngineCommand::Shutdown);
}
