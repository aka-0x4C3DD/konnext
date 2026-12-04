use iced::{Point, Rectangle, Size};
use konnext_core::screen_apps::ReceivedFrame;
use konnext_desktop::theme::{ThemeTokens, wcag_contrast};
use konnext_desktop::views::apps::{AppsAction, AppsMsg, AppsState};
use konnext_desktop::views::mirroring::{
    AnnotationTool, MirroringAction, MirroringMsg, MirroringState, MirroringStatus, PEN_COLORS,
    PEN_WIDTHS, canvas_to_norm, canvas_to_norm_clamped, letterbox_rect, norm_to_canvas,
};
use konnext_desktop::views::share_screen::{
    DisplayPreset, NO_USERSPACE_VIRTUAL_DISPLAY_NOTE, SharePageState, ShareScreenAction,
    ShareScreenMsg,
};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_platform::theme::{ColorMode, DesktopStyle};
use konnext_proto::screen::{
    AnnotationAction, AppWindowInfo, MAX_VIRTUAL_DISPLAYS, MoveWindowCommand, ScreenSource,
};
use uuid::Uuid;

fn sample_monitors() -> Vec<MonitorInfo> {
    vec![
        MonitorInfo {
            id: "x11-0".to_owned(),
            name: "eDP-1".to_owned(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_percent: 100,
            primary: true,
        },
        MonitorInfo {
            id: "x11-1".to_owned(),
            name: "DP-2".to_owned(),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            scale_percent: 125,
            primary: false,
        },
    ]
}

fn all_profiles() -> Vec<ThemeTokens> {
    let styles = [
        DesktopStyle::GnomeAdwaita,
        DesktopStyle::KdeBreeze,
        DesktopStyle::WindowsFluent,
        DesktopStyle::MacOsHig,
    ];
    let modes = [ColorMode::Light, ColorMode::Dark];
    let mut out = Vec::with_capacity(8);
    for style in styles {
        for mode in modes {
            out.push(ThemeTokens::for_profile(style, mode, None, false));
        }
    }
    out
}

#[test]
fn letterbox_mapping_preserves_aspect_and_rejects_outer_bars() {
    // 16:9 image (1920x1080) inside a 4:3 stage (800x600) -> top & bottom letterbox bars.
    let rect = letterbox_rect(Size::new(800.0, 600.0), 1920, 1080).expect("valid letterbox");
    assert!((rect.width - 800.0).abs() < 1e-3);
    assert!((rect.height - 450.0).abs() < 1e-3);
    assert!((rect.x - 0.0).abs() < 1e-3);
    assert!((rect.y - 75.0).abs() < 1e-3);

    // Click inside top black bar is rejected by strict mapping, clamped by drag mapping.
    assert_eq!(canvas_to_norm(Point::new(400.0, 20.0), rect), None);
    let clamped = canvas_to_norm_clamped(Point::new(400.0, 20.0), rect).expect("clamped");
    assert!((clamped.0 - 0.5).abs() < 1e-4);
    assert!((clamped.1 - 0.0).abs() < 1e-4);

    // Center of displayed image maps to (0.5, 0.5) and round-trips cleanly.
    let center_norm = canvas_to_norm(Point::new(400.0, 300.0), rect).expect("center inside");
    assert!((center_norm.0 - 0.5).abs() < 1e-4);
    assert!((center_norm.1 - 0.5).abs() < 1e-4);
    let back = norm_to_canvas(center_norm.0, center_norm.1, rect);
    assert!((back.x - 400.0).abs() < 1e-3);
    assert!((back.y - 300.0).abs() < 1e-3);

    // 4:3 image (1600x1200) inside ultrawide stage (1000x500) -> left & right pillarbox bars.
    let pillar = letterbox_rect(Size::new(1000.0, 500.0), 1600, 1200).expect("valid pillarbox");
    assert!((pillar.height - 500.0).abs() < 1e-3);
    assert!((pillar.width - (500.0 * 4.0 / 3.0)).abs() < 1e-2);
    assert!(pillar.x > 160.0);
    assert_eq!(canvas_to_norm(Point::new(50.0, 250.0), pillar), None);

    // Degenerate dimensions return None instead of NaN/Inf.
    assert_eq!(letterbox_rect(Size::new(0.0, 500.0), 1920, 1080), None);
    assert_eq!(letterbox_rect(Size::new(800.0, 600.0), 0, 1080), None);
    assert_eq!(
        canvas_to_norm(Point::ORIGIN, Rectangle::new(Point::ORIGIN, Size::ZERO)),
        None
    );
}

#[test]
fn mirroring_update_drives_stream_laser_and_pen_strokes() {
    let mut state = MirroringState::new();
    assert_eq!(state.status, MirroringStatus::Empty);

    assert_eq!(
        state.update(MirroringMsg::StartRequested),
        Some(MirroringAction::StartStream)
    );
    assert_eq!(state.status, MirroringStatus::Connecting);

    let frame = ReceivedFrame {
        stream_id: Uuid::new_v4(),
        seq: 1,
        source: ScreenSource::Monitor { monitor_id: 0 },
        width: 4,
        height: 2,
        rgba: vec![0xAA; 4 * 2 * 4],
    };
    state.set_frame(&frame);
    assert_eq!(state.status, MirroringStatus::Streaming);
    assert!(state.frame.is_some());

    // Laser tool emits Laser active on move inside image and active=false on leaving image.
    assert_eq!(
        state.update(MirroringMsg::SelectTool(AnnotationTool::Laser)),
        None
    );
    assert_eq!(
        state.update(MirroringMsg::CanvasMove {
            norm: Some((0.25, 0.75)),
            clamped: Some((0.25, 0.75)),
        }),
        Some(MirroringAction::SendAnnotation(AnnotationAction::Laser {
            x_norm: 0.25,
            y_norm: 0.75,
            active: true,
        }))
    );
    assert_eq!(state.board.laser(), Some((0.25, 0.75)));

    assert_eq!(
        state.update(MirroringMsg::CanvasMove {
            norm: None,
            clamped: Some((0.0, 0.75)),
        }),
        Some(MirroringAction::SendAnnotation(AnnotationAction::Laser {
            x_norm: 0.0,
            y_norm: 0.0,
            active: false,
        }))
    );
    assert_eq!(state.board.laser(), None);

    // Pen tool records StrokeStart -> StrokePoint -> StrokeEnd locally and emits actions.
    let chosen_color = PEN_COLORS[2].0;
    let chosen_width = PEN_WIDTHS[2];
    let _ = state.update(MirroringMsg::SelectColor(chosen_color));
    let _ = state.update(MirroringMsg::SelectWidth(chosen_width));
    let _ = state.update(MirroringMsg::SelectTool(AnnotationTool::Pen));

    let start = state
        .update(MirroringMsg::CanvasPress(0.1, 0.2))
        .expect("stroke start");
    let stroke_id = match start {
        MirroringAction::SendAnnotation(AnnotationAction::StrokeStart {
            stroke_id,
            color_rgba,
            width_px,
            ..
        }) => {
            assert_eq!(color_rgba, chosen_color);
            assert_eq!(width_px, chosen_width);
            stroke_id
        }
        other => panic!("unexpected action: {other:?}"),
    };

    assert_eq!(
        state.update(MirroringMsg::CanvasMove {
            norm: None,
            clamped: Some((1.0, 0.8)),
        }),
        Some(MirroringAction::SendAnnotation(
            AnnotationAction::StrokePoint {
                stroke_id,
                x_norm: 1.0,
                y_norm: 0.8,
            }
        ))
    );
    assert_eq!(
        state.update(MirroringMsg::CanvasRelease),
        Some(MirroringAction::SendAnnotation(
            AnnotationAction::StrokeEnd { stroke_id }
        ))
    );
    assert_eq!(state.board.strokes().len(), 1);
    assert!(state.board.strokes()[0].finished);
    assert_eq!(state.board.strokes()[0].points.len(), 2);

    // Clear removes strokes and emits Clear.
    assert_eq!(
        state.update(MirroringMsg::ClearAnnotations),
        Some(MirroringAction::SendAnnotation(AnnotationAction::Clear))
    );
    assert!(state.board.strokes().is_empty());

    // Stop resets state to Empty.
    assert_eq!(
        state.update(MirroringMsg::StopRequested),
        Some(MirroringAction::StopStream)
    );
    assert_eq!(state.status, MirroringStatus::Empty);
    assert!(state.frame.is_none());
}

#[test]
fn share_screen_enforces_max_ten_virtual_displays_and_os_note() {
    let mut state = SharePageState {
        monitors: sample_monitors(),
        ..SharePageState::default()
    };

    assert_eq!(
        state.update(ShareScreenMsg::SetExtendedDisplay(true)),
        Some(ShareScreenAction::SetExtendedDisplay(true))
    );
    assert!(state.extended_display);

    // Fill up to MAX_VIRTUAL_DISPLAYS = 10; every generated config must pass proto validation.
    for expected_id in 0..u8::try_from(MAX_VIRTUAL_DISPLAYS).expect("fits u8") {
        assert!(state.can_add_virtual_display());
        let act = state
            .update(ShareScreenMsg::AddVirtualDisplay)
            .expect("virtual display added");
        match act {
            ShareScreenAction::ApplyVirtualDisplay(cfg) => {
                assert_eq!(cfg.id, expected_id);
                cfg.validate().expect("generated config valid");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
    assert!(state.at_virtual_limit());
    assert!(!state.can_add_virtual_display());
    assert!(state.limit_reason().is_some());
    assert_eq!(state.update(ShareScreenMsg::AddVirtualDisplay), None);

    // Removing id 4 frees slot 4 and the next add reuses id 4 (staying < 10).
    assert_eq!(
        state.update(ShareScreenMsg::RemoveVirtualDisplay(4)),
        Some(ShareScreenAction::RemoveVirtualDisplay(4))
    );
    assert_eq!(state.virtual_displays.len(), 9);
    match state.update(ShareScreenMsg::AddVirtualDisplay) {
        Some(ShareScreenAction::ApplyVirtualDisplay(cfg)) => assert_eq!(cfg.id, 4),
        other => panic!("expected reuse of id 4, got {other:?}"),
    }

    // Preset and enable toggles emit ApplyVirtualDisplay.
    let qhd = DisplayPreset::PRESETS[1];
    match state.update(ShareScreenMsg::SetVirtualPreset(0, qhd)) {
        Some(ShareScreenAction::ApplyVirtualDisplay(cfg)) => {
            assert_eq!(cfg.width, qhd.width);
            assert_eq!(cfg.height, qhd.height);
            assert_eq!(cfg.refresh_hz, qhd.refresh_hz);
        }
        other => panic!("expected preset apply, got {other:?}"),
    }
    match state.update(ShareScreenMsg::ToggleVirtualDisplay(0, false)) {
        Some(ShareScreenAction::ApplyVirtualDisplay(cfg)) => assert!(!cfg.enabled),
        other => panic!("expected disable apply, got {other:?}"),
    }

    // Windows/macOS explicit 'no user-space virtual display API' note blocks virtual add cleanly.
    let mut unsupported = SharePageState {
        monitors: sample_monitors(),
        platform_note: Some(NO_USERSPACE_VIRTUAL_DISPLAY_NOTE.to_owned()),
        ..SharePageState::default()
    };
    assert!(
        NO_USERSPACE_VIRTUAL_DISPLAY_NOTE.contains("no user-space virtual display API"),
        "explicit platform limitation text must be present"
    );
    assert!(!unsupported.can_add_virtual_display());
    assert_eq!(unsupported.update(ShareScreenMsg::AddVirtualDisplay), None);
    assert!(
        unsupported
            .error
            .as_deref()
            .is_some_and(|e| e.contains("no user-space virtual display API"))
    );
}

#[test]
fn apps_update_emits_move_and_stream_window_commands() {
    let mut state = AppsState {
        monitors: sample_monitors(),
        ..AppsState::default()
    };
    assert_eq!(
        state.update(AppsMsg::Refresh),
        Some(AppsAction::RequestWindows)
    );
    assert!(state.loading);

    state.set_windows(vec![
        AppWindowInfo {
            window_id: 101,
            app_name: "Firefox".to_owned(),
            title: "Konnext Architecture Docs".to_owned(),
            monitor_id: 0,
            x: 40,
            y: 40,
            width: 1440,
            height: 900,
        },
        AppWindowInfo {
            window_id: 202,
            app_name: "Alacritty".to_owned(),
            title: "cargo test --workspace".to_owned(),
            monitor_id: 0,
            x: 100,
            y: 80,
            width: 1100,
            height: 720,
        },
    ]);
    assert!(!state.loading);

    assert_eq!(
        state.update(AppsMsg::MoveToMonitor {
            window_id: 101,
            target_monitor_id: 1,
        }),
        Some(AppsAction::MoveWindow(MoveWindowCommand {
            window_id: 101,
            target_monitor_id: 1,
            x: 0,
            y: 0,
            stream_to_peer: false,
        }))
    );
    assert_eq!(state.windows[0].monitor_id, 1);

    assert_eq!(
        state.update(AppsMsg::StreamWindow(202)),
        Some(AppsAction::MoveWindow(MoveWindowCommand {
            window_id: 202,
            target_monitor_id: 0,
            x: 0,
            y: 0,
            stream_to_peer: true,
        }))
    );
    assert_eq!(state.selected, Some(202));

    // Out-of-range monitor index is rejected safely.
    assert_eq!(
        state.update(AppsMsg::MoveToMonitor {
            window_id: 202,
            target_monitor_id: 99,
        }),
        None
    );
}

#[test]
fn all_three_views_construct_across_all_states_and_eight_wcag_palettes() {
    for tokens in all_profiles() {
        // Active toggle button / primary CTA contrast >= 4.5:1 on every palette.
        assert!(wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5);
        assert!(wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5);

        // 1. Mirroring states: Empty, Connecting, PermissionNeeded, Error, Streaming.
        let mut mirror = MirroringState::new();
        let _ = mirror.view(tokens);
        mirror.status = MirroringStatus::Connecting;
        let _ = mirror.view(tokens);
        mirror.status = MirroringStatus::PermissionNeeded;
        let _ = mirror.view(tokens);
        mirror.status = MirroringStatus::Error("Peer closed stream".to_owned());
        let _ = mirror.view(tokens);
        mirror.set_rgba_frame(16, 9, 42, vec![0x33; 16 * 9 * 4]);
        assert_eq!(mirror.status, MirroringStatus::Streaming);
        let _ = mirror.update(MirroringMsg::SelectTool(AnnotationTool::Laser));
        let _ = mirror.update(MirroringMsg::CanvasMove {
            norm: Some((0.5, 0.5)),
            clamped: Some((0.5, 0.5)),
        });
        let _ = mirror.view(tokens);

        // 2. Share screen states: Empty, Loading, Error + Platform Note, At-limit 10/10.
        let mut share = SharePageState::default();
        let _ = share.view(tokens);
        share.loading = true;
        let _ = share.view(tokens);
        share.loading = false;
        share.monitors = sample_monitors();
        share.platform_note = Some(NO_USERSPACE_VIRTUAL_DISPLAY_NOTE.to_owned());
        share.error = Some(NO_USERSPACE_VIRTUAL_DISPLAY_NOTE.to_owned());
        let _ = share.view(tokens);
        share.platform_note = None;
        share.error = None;
        for _ in 0..MAX_VIRTUAL_DISPLAYS {
            let _ = share.update(ShareScreenMsg::AddVirtualDisplay);
        }
        let _ = share.view(tokens);

        // 3. Apps states: Empty, Loading, PermissionNeeded, Error, Populated.
        let mut apps = AppsState::default();
        let _ = apps.view(tokens);
        apps.loading = true;
        let _ = apps.view(tokens);
        apps.loading = false;
        apps.permission_needed = true;
        let _ = apps.view(tokens);
        apps.permission_needed = false;
        apps.error = Some("Timed out requesting window list".to_owned());
        let _ = apps.view(tokens);
        apps.error = None;
        apps.monitors = sample_monitors();
        apps.set_windows(vec![AppWindowInfo {
            window_id: 7,
            app_name: "Files".to_owned(),
            title: "Downloads".to_owned(),
            monitor_id: 0,
            x: 0,
            y: 0,
            width: 960,
            height: 640,
        }]);
        let _ = apps.view(tokens);
    }
}

#[test]
fn phase25_mirroring_and_apps_popout_state_work() {
    use konnext_core::i18n::Locale;
    use konnext_desktop::views::mirroring::StreamPlaybackMode;
    use konnext_proto::media::VideoCodec;
    use konnext_proto::message::StylusSample;

    let mut mirror = MirroringState::new();
    mirror.locale = Locale::De;
    assert_eq!(
        mirror.update(MirroringMsg::SelectCodec(VideoCodec::H264)),
        Some(MirroringAction::ChangeQuality {
            codec: VideoCodec::H264,
            playback_mode: StreamPlaybackMode::Smooth,
        })
    );
    assert_eq!(
        mirror.update(MirroringMsg::SelectPlaybackMode(
            StreamPlaybackMode::Fastest
        )),
        Some(MirroringAction::ChangeQuality {
            codec: VideoCodec::H264,
            playback_mode: StreamPlaybackMode::Fastest,
        })
    );
    assert_eq!(
        mirror.update(MirroringMsg::PopOutWindow),
        Some(MirroringAction::OpenPopOutWindow)
    );
    assert!(mirror.popped_out);
    let sample = StylusSample {
        x_norm: 0.4,
        y_norm: 0.6,
        pressure: 0.8,
        tilt_x: 0.2,
        tilt_y: -0.1,
        barrel_button: false,
        eraser: true,
        tip_down: true,
    };
    assert_eq!(
        mirror.update(MirroringMsg::StylusInput(sample)),
        Some(MirroringAction::SendStylus(sample))
    );

    let mut apps = AppsState::default();
    apps.set_windows(vec![AppWindowInfo {
        window_id: 99,
        app_name: "Terminal".to_owned(),
        title: "konnext".to_owned(),
        monitor_id: 0,
        x: 0,
        y: 0,
        width: 800,
        height: 600,
    }]);
    assert!(matches!(
        apps.update(AppsMsg::PopOutWindow(99)),
        Some(AppsAction::OpenPopOutWindow(w)) if w.window_id == 99
    ));
    assert!(apps.popped_windows.contains(&99));
    for tokens in all_profiles() {
        let _ = mirror.view(tokens);
        let _ = apps.view(tokens);
    }
}

#[test]
fn phase25_camera_tabs_terminal_ssh_and_debug_views_render_across_palettes() {
    use konnext_core::debug_diag::{EngineAvailability, EnginesStatus, redact_diagnostics};
    use konnext_core::i18n::Locale;
    use konnext_desktop::views::camera_controller::{
        self, CameraControllerViewState, CameraTab, CameraViewMsg, ControllerPlatformPolicy,
    };
    use konnext_desktop::views::debug::{DebugMsg, DebugViewState, view as debug_view};
    use konnext_desktop::views::terminal::{TerminalAction, TerminalMsg, TerminalViewState};
    use konnext_proto::desktop_deep::{DiagnosticSeverity, PeerDiagnosticLine};
    use konnext_proto::media::VideoCodec;

    let cam = CameraControllerViewState {
        active_tab: CameraTab::Controller,
        controller_policy: ControllerPlatformPolicy::macos_send_only(),
        idle_auto_release_enabled: true,
        idle_countdown_secs: Some(24),
        locale: Locale::ZhCn,
        ..Default::default()
    };

    let mut term = TerminalViewState::default();
    let _ = term.update(TerminalMsg::SshBindAddressChanged("127.0.0.1".into()));
    let _ = term.update(TerminalMsg::SshPortChanged("2222".into()));
    assert_eq!(
        term.update(TerminalMsg::InstallSshConfig),
        Some(TerminalAction::InstallSshConfig {
            bind_addr: "127.0.0.1".into(),
            port: 2222,
        })
    );

    let dbg = DebugViewState {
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
        redacted_logs: redact_diagnostics(
            "SAS: 123456\ntoken=super_secret_abc\nclipboard_text=\"secret\"",
        ),
        ..Default::default()
    };
    assert!(!dbg.redacted_logs.contains("123456"));
    assert!(!dbg.redacted_logs.contains("super_secret_abc"));
    assert!(!dbg.redacted_logs.contains("secret"));
    let _ = PeerDiagnosticLine {
        timestamp_ms: 1,
        severity: DiagnosticSeverity::Info,
        subsystem: "quic".into(),
        message: "ok".into(),
    };

    for tokens in all_profiles() {
        let _ = camera_controller::view(&cam, tokens, |m| {
            let _ = m == CameraViewMsg::SelectTab(CameraTab::Camera);
            konnext_desktop::state::Message::RefreshDiagnostics
        });
        let _ = konnext_desktop::views::terminal::view(tokens, &term);
        let _ = debug_view(tokens, &dbg, Locale::Ru, |m| {
            let _ = m == DebugMsg::RefreshDiagnostics;
            konnext_desktop::state::Message::RefreshDiagnostics
        });
    }
}
