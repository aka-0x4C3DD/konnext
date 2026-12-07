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
fn page_enum_covers_all_29_modules_and_labels() {
    assert_eq!(Page::ALL.len(), 33);
    assert_eq!(ToggleableModule::ALL.len(), 29);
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
    assert_eq!(Page::Debug.label(), "Debug");
    assert_eq!(Page::Debug.scope(), PageScope::Global);
    assert_eq!(Page::MultiDevice.label(), "Multi-device");
    assert_eq!(Page::MultiDevice.scope(), PageScope::Global);
    assert_eq!(Page::Deck.label(), "Deck");
    assert_eq!(Page::Deck.scope(), PageScope::Computer);
    assert_eq!(Page::ReZume.label(), "ReZume");
    assert_eq!(Page::ReZume.scope(), PageScope::Computer);
    assert_eq!(Page::LoginAdmin.label(), "Login & admin");
    assert_eq!(Page::LoginAdmin.scope(), PageScope::Computer);
    assert_eq!(Page::PhoneUnlock.label(), "Phone unlock");
    assert_eq!(Page::PhoneUnlock.scope(), PageScope::Computer);
    assert_eq!(Page::AirPlaySmb.label(), "AirPlay & SMB");
    assert_eq!(Page::AirPlaySmb.scope(), PageScope::Computer);
    assert_eq!(Page::KonnextIphone.label(), "Konnext iPhone");
    assert_eq!(Page::KonnextIphone.scope(), PageScope::Computer);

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
        if page.scope() == PageScope::Phone {
            assert!(!app.is_page_enabled(page));
        } else {
            assert!(app.is_page_enabled(page));
        }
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

#[tokio::test(flavor = "multi_thread")]
async fn mount_arms_expect_offer_and_uses_peer_offered_port_instead_of_local_or_default() {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let host_dir = TempDir::new().expect("host dir");
        let client_dir = TempDir::new().expect("client dir");
        let (host_engine, mut host_rx, host_snap) =
            KonnextEngine::spawn(host_dir.path().to_path_buf(), Some(0))
                .await
                .expect("spawn host");
        let (client_engine, client_rx, client_snap) =
            KonnextEngine::spawn(client_dir.path().to_path_buf(), Some(0))
                .await
                .expect("spawn client");

        let mut caps = CapabilitySet::default_desk();
        caps.grant(Capability::Screen);
        host_engine
            .send(konnext_core::engine::EngineCommand::StartPairingHost { granted_caps: caps })
            .expect("start host pairing");
        let sas = loop {
            match host_rx.recv().await.expect("host rx open") {
                konnext_core::engine::EngineEvent::PairingHostReady { sas_code, .. } => {
                    break sas_code;
                }
                konnext_core::engine::EngineEvent::Error(err) => {
                    panic!("unexpected host pairing error: {err}");
                }
                _ => {}
            }
        };

        let mut app = KonnextApp::from_bootstrap(
            client_engine.clone(),
            client_rx,
            None,
            None,
            false,
            DetectedTheme {
                style: DesktopStyle::GnomeAdwaita,
                mode: ColorMode::Dark,
                accent: None,
            },
            client_snap,
        );

        client_engine
            .send(konnext_core::engine::EngineCommand::PairWithPeer {
                addr: host_snap.quic_addr,
                sas_code: sas,
                requested_caps: caps,
            })
            .expect("pair client");
        while app.peers.is_empty() {
            let _ = update_app(&mut app, Message::EngineTick);
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        loop {
            if matches!(
                host_rx.recv().await.expect("host rx open"),
                konnext_core::engine::EngineEvent::PeerPaired(_)
            ) {
                break;
            }
        }

        let host_fp = app.peers[0].fingerprint;
        client_engine
            .send(konnext_core::engine::EngineCommand::ConnectPeer {
                peer_fp: host_fp,
                addr: host_snap.quic_addr,
            })
            .expect("connect peer");
        while !app.connected.contains(&host_fp) {
            let _ = update_app(&mut app, Message::EngineTick);
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        loop {
            if matches!(
                host_rx.recv().await.expect("host rx open"),
                konnext_core::engine::EngineEvent::SessionConnected(_)
            ) {
                break;
            }
        }

        verify_mount_and_share_screen(&mut app, &host_engine, &mut host_rx, host_dir.path()).await;

        let _ = client_engine.send(konnext_core::engine::EngineCommand::Shutdown);
        let _ = host_engine.send(konnext_core::engine::EngineCommand::Shutdown);
    })
    .await
    .expect("mount/share desktop integration test timed out");
}

async fn verify_mount_and_share_screen(
    app: &mut KonnextApp,
    host_engine: &konnext_core::engine::EngineHandle,
    host_rx: &mut tokio::sync::mpsc::UnboundedReceiver<konnext_core::engine::EngineEvent>,
    host_base: &std::path::Path,
) {
    let _ = update_app(app, Message::Navigate(Page::Mount));

    // Local host port 55555 must NEVER leak into client mount preview or connect command.
    app.phase2.mount.host.state = konnext_desktop::views::mount::HostState::Running {
        port: 55555,
        token: "local-tok".to_string(),
    };

    let share_dir = host_base.join("export");
    std::fs::create_dir_all(&share_dir).expect("mkdir export");
    host_engine
        .send(konnext_core::engine::EngineCommand::DriveAddFolder {
            path: share_dir,
            name: "Export".to_string(),
            read_only: true,
        })
        .expect("host add folder");
    let folder_id = loop {
        if let konnext_core::engine::EngineEvent::DriveStateUpdated { folders, .. } =
            host_rx.recv().await.expect("host rx open")
            && !folders.is_empty()
        {
            break folders[0].folder_id;
        }
    };
    host_engine
        .send(konnext_core::engine::EngineCommand::MountStartHost {
            folder_id,
            protocol: konnext_proto::drive::MountProtocol::WebDav,
            read_only: true,
        })
        .expect("host start webdav");
    let offered = loop {
        if let konnext_core::engine::EngineEvent::MountHostChanged { port, error, .. } =
            host_rx.recv().await.expect("host rx open")
        {
            assert!(error.is_none(), "MountStartHost failed: {error:?}");
            if let Some(port) = port {
                break port;
            }
        }
    };

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let _ = update_app(app, Message::EngineTick);
            if app
                .phase2
                .mount
                .connect
                .command
                .as_deref()
                .is_some_and(|c| c.contains(&offered.to_string()))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("MountExpectOffer must be armed so peer offered port populates preview");

    assert_ne!(offered, 47910);
    assert_ne!(offered, 55555);
    let preview = app
        .phase2
        .mount
        .connect
        .command
        .clone()
        .expect("mount preview command");
    assert!(!preview.contains("55555"));
    verify_share_screen_and_uinput_probe(app, host_base).await;
}

async fn verify_share_screen_and_uinput_probe(app: &mut KonnextApp, temp_base: &std::path::Path) {
    // Share screen monitor start when peer lacks Screen capability -> real engine command fires!
    app.phase2.share_screen.monitors = vec![MonitorInfo {
        id: "m0".to_string(),
        name: "Primary".to_string(),
        x: 0,
        y: 0,
        width: 640,
        height: 480,
        scale_percent: 100,
        primary: true,
    }];
    let host_fp = app.peers[0].fingerprint;
    let _ = update_app(
        app,
        Message::TogglePeerCap(host_fp, Capability::Screen, false),
    );
    app.banner = None;
    let _ = update_app(app, Message::ShareScreen(ShareScreenMsg::ShareMonitor(0)));
    let saw_engine_share_error = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let _ = update_app(app, Message::EngineTick);
            if matches!(&app.banner, Some((true, msg)) if msg.contains("Screen")) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        saw_engine_share_error,
        "ShareMonitor must dispatch real EngineCommand::ShareStartMonitor"
    );
    let _ = update_app(app, Message::ShareScreen(ShareScreenMsg::StopMonitorShare));

    #[cfg(target_os = "linux")]
    {
        use konnext_desktop::state::probe_linux_uinput_path;
        use konnext_desktop::views::camera_controller::GamepadInjectorState;

        let writable = temp_base.join("writable-uinput-probe");
        std::fs::write(&writable, b"").expect("create probe file");
        assert_eq!(
            probe_linux_uinput_path(&writable),
            GamepadInjectorState::Ready
        );
        assert!(matches!(
            probe_linux_uinput_path(&temp_base.join("missing-uinput-node")),
            GamepadInjectorState::Unavailable { .. }
        ));
        if std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_err()
        {
            assert!(matches!(
                app.phase2.camera.injector,
                GamepadInjectorState::Unavailable { .. }
            ));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = temp_base;
}

#[tokio::test]
async fn phase25_seven_locales_multi_window_daemon_and_deep_controls_integrate_cleanly() {
    use konnext_core::clipboard::ClipboardHistoryTtl;
    use konnext_core::i18n::{LanguagePreference, Locale};
    use konnext_core::modmap::EdgeDragKey;
    use konnext_desktop::app::{view_window, window_title};
    use konnext_desktop::state::WindowKind;
    use konnext_proto::desktop_deep::{OverviewQuickAction, PortalReturnMode};
    use konnext_proto::screen::AppWindowInfo;

    let dir = TempDir::new().expect("temp dir");
    let (engine, ev_rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let mut app = KonnextApp::from_bootstrap(
        engine,
        ev_rx,
        None,
        None,
        false,
        DetectedTheme {
            style: DesktopStyle::KdeBreeze,
            mode: ColorMode::Dark,
            accent: None,
        },
        snap,
    );

    // 1. All 7 locales switch cleanly and render main + Debug page without panics.
    let prefs = [
        (LanguagePreference::En, Locale::En),
        (LanguagePreference::De, Locale::De),
        (LanguagePreference::Es, Locale::Es),
        (LanguagePreference::PtBr, Locale::PtBr),
        (LanguagePreference::Ru, Locale::Ru),
        (LanguagePreference::Tr, Locale::Tr),
        (LanguagePreference::ZhCn, Locale::ZhCn),
    ];
    for (pref, expected_locale) in prefs {
        let _ = update_app(&mut app, Message::LanguageChanged(pref));
        assert_eq!(app.locale(), expected_locale);
        app.page = Page::Debug;
        let _ = view_root(&app);
        let _ = sidebar_view(&app, app.tokens());
    }

    // 2. Multi-window daemon WindowKind management (`Main`, `MirrorViewer`, `RemoteApp`, `FloatingFileShelf`).
    let main_id = app.main_window_id.expect("main window id registered");
    assert_eq!(app.windows.get(&main_id), Some(&WindowKind::Main));
    assert_ne!(window_title(&app, main_id), "");

    let _ = update_app(&mut app, Message::OpenMirrorPopOut);
    let _ = update_app(&mut app, Message::OpenFloatingFileShelf);
    app.phase2.apps.set_windows(vec![AppWindowInfo {
        window_id: 501,
        app_name: "Editor".into(),
        title: "notes.md".into(),
        monitor_id: 0,
        x: 0,
        y: 0,
        width: 800,
        height: 600,
    }]);
    let _ = update_app(&mut app, Message::OpenAppPopOut(501));
    assert!(app.windows.len() >= 4);
    let ids: Vec<_> = app.windows.keys().copied().collect();
    for wid in ids {
        let _ = window_title(&app, wid);
        let _ = view_window(&app, wid);
    }

    // 3. Deep KVM / Clipboard / Files / Overview controls update state & persist cleanly.
    let _ = update_app(
        &mut app,
        Message::PortalReturnModeChanged(PortalReturnMode::GoingThere),
    );
    assert_eq!(
        app.config.mouse.portal_return_mode,
        PortalReturnMode::GoingThere
    );
    let _ = update_app(&mut app, Message::ToggleReturnThroughAnyPortal(true));
    assert!(app.config.mouse.return_through_any_portal);
    let _ = update_app(&mut app, Message::EdgeDragKeyChanged(EdgeDragKey::RightCmd));
    assert_eq!(app.config.mouse.edge_drag_key, EdgeDragKey::RightCmd);

    let sample_file = dir.path().join("staged.txt");
    std::fs::write(&sample_file, b"hello").unwrap();
    app.selected_file_candidates = vec![sample_file];
    let _ = update_app(&mut app, Message::CopySelectedFilesShortcut);
    let _ = update_app(&mut app, Message::PasteSelectedFilesShortcut);
    assert_eq!(app.shelf.staged.len(), 1);

    let _ = update_app(&mut app, Message::TogglePersistentClipboard(true));
    let _ = update_app(
        &mut app,
        Message::ClipboardTtlChanged(ClipboardHistoryTtl::NinetyDays),
    );
    assert_eq!(app.config.clipboard_ttl, ClipboardHistoryTtl::NinetyDays);
    let _ = update_app(
        &mut app,
        Message::TriggerOverviewAction(OverviewQuickAction::Ring),
    );
}
