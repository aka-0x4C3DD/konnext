use std::cell::Cell;
use std::collections::HashSet;
use std::io::Cursor;

use i_slint_backend_testing::ElementHandle;
use konnext_mobile::i18n::{MobileLocale, MobileTextKey, t};
use konnext_mobile::model::{
    ConnectionStatus, GamepadMode, MobileAppState, MobileColorMode, MobileController, MobileFlavor,
    MobileTab, MobileThemeStyle, MobileUiConfig, UsbKeyboardLayout, blake3_digest_hex,
    redact_mobile_diagnostics,
};
use konnext_mobile::qr::{encode_qr, rs_ecc, rs_syndrome};
use konnext_mobile::snapshot::render_mobile_snapshot_png;
use konnext_mobile::theme::{MobileThemeTokens, wcag_contrast};
use konnext_mobile::{MobileStrings, MobileTheme};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::mobile::PhoneTouchEvent;
use konnext_proto::pairing::PairQrPayload;
use slint::ComponentHandle;

use std::time::Duration;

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

fn decode_png_rgb_stats(bytes: &[u8]) -> (u32, u32, usize) {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("valid PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("PNG buffer size")];
    let info = reader.next_frame(&mut buf).expect("decode PNG frame");
    let stride = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => panic!("unexpected PNG color type: {other:?}"),
    };
    let mut unique_colors = HashSet::new();
    for px in buf[..info.buffer_size()].chunks_exact(stride) {
        unique_colors.insert([px[0], px[1], px[2]]);
    }
    (info.width, info.height, unique_colors.len())
}

#[test]
fn adaptive_phone_bottom_nav_vs_tablet_split_rail_layout() {
    init_testing_backend();
    let ctrl = MobileController::mount(MobileUiConfig::default(), MobileAppState::sample())
        .expect("mount controller");
    ctrl.window.show().expect("show mobile window");

    // Phone portrait (< 600dp): bottom navigation bar visible, tablet rail & detail pane hidden.
    ctrl.window
        .window()
        .set_size(slint::PhysicalSize::new(390, 844));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));

    assert!(
        !ctrl.window.get_tablet_layout(),
        "390px width must activate compact phone layout"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ctrl.window, "KonnextMobileWindow::bottom-nav").count(),
        1,
        "phone layout must mount bottom navigation bar"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ctrl.window, "KonnextMobileWindow::tablet-rail").count(),
        0,
        "phone layout must hide tablet navigation rail"
    );

    // Tablet / foldable (>= 600dp): navigation rail + two-column detail pane active, bottom bar hidden.
    ctrl.window
        .window()
        .set_size(slint::PhysicalSize::new(820, 1024));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));

    assert!(
        ctrl.window.get_tablet_layout(),
        "820px width must activate tablet/foldable split layout"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ctrl.window, "KonnextMobileWindow::tablet-rail").count(),
        1,
        "tablet layout must mount navigation rail"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ctrl.window, "KonnextMobileWindow::bottom-nav").count(),
        0,
        "tablet layout must hide bottom navigation bar"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ctrl.window, "KonnextMobileWindow::tablet-two-col")
            .count(),
        1,
        "tablet layout must mount two-column detail pane"
    );
}

#[test]
fn theme_style_and_color_mode_switch_meet_wcag_aa_contrast() {
    init_testing_backend();
    let ctrl = MobileController::mount(MobileUiConfig::default(), MobileAppState::sample())
        .expect("mount controller");

    assert!(!ctrl.window.global::<MobileTheme>().get_is_cupertino());
    ctrl.set_theme_style(MobileThemeStyle::Cupertino);
    assert!(ctrl.window.global::<MobileTheme>().get_is_cupertino());

    ctrl.set_color_mode(MobileColorMode::Dark);
    assert!(ctrl.window.global::<MobileTheme>().get_dark());

    ctrl.set_color_mode(MobileColorMode::Light);
    assert!(!ctrl.window.global::<MobileTheme>().get_dark());

    for style in [MobileThemeStyle::Material3, MobileThemeStyle::Cupertino] {
        for dark in [false, true] {
            let tokens = MobileThemeTokens::for_profile(style, dark);
            assert!(
                wcag_contrast(tokens.text_primary, tokens.window_bg) >= 4.5,
                "{style:?} dark={dark} primary text on window"
            );
            assert!(
                wcag_contrast(tokens.text_primary, tokens.card_bg_effective()) >= 4.5,
                "{style:?} dark={dark} primary text on card"
            );
            assert!(
                wcag_contrast(tokens.text_muted, tokens.window_bg) >= 4.5,
                "{style:?} dark={dark} muted text on window"
            );
            assert!(
                wcag_contrast(tokens.text_muted, tokens.card_bg_effective()) >= 4.5,
                "{style:?} dark={dark} muted text on card"
            );
            assert!(
                wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5,
                "{style:?} dark={dark} primary button"
            );
            assert!(
                wcag_contrast(tokens.danger, tokens.window_bg) >= 4.5,
                "{style:?} dark={dark} danger"
            );
            assert!(
                wcag_contrast(tokens.success, tokens.window_bg) >= 4.5,
                "{style:?} dark={dark} success"
            );
            assert!(
                wcag_contrast(tokens.warning, tokens.window_bg) >= 4.5,
                "{style:?} dark={dark} warning"
            );
            assert!(
                wcag_contrast([0x11, 0x11, 0x11], [0xFF, 0xFF, 0xFF]) >= 15.0,
                "QR paper-and-ink invariant"
            );
        }
    }
}

#[test]
fn seven_locales_update_live_slint_strings_without_empties() {
    init_testing_backend();
    let ctrl = MobileController::mount(MobileUiConfig::default(), MobileAppState::sample())
        .expect("mount controller");

    let mut seen_nav_overview = HashSet::new();
    for locale in MobileLocale::ALL {
        for &key in MobileTextKey::ALL {
            let text = t(locale, key);
            assert!(
                !text.trim().is_empty(),
                "empty translation {locale:?}::{key:?}"
            );
        }

        ctrl.set_locale(locale);
        let strings = ctrl.window.global::<MobileStrings>();
        assert_eq!(
            strings.get_nav_overview().as_str(),
            t(locale, MobileTextKey::NavOverview)
        );
        assert_eq!(
            strings.get_nav_remote().as_str(),
            t(locale, MobileTextKey::NavRemote)
        );
        assert_eq!(
            strings.get_nav_files().as_str(),
            t(locale, MobileTextKey::NavFiles)
        );
        assert_eq!(
            strings.get_nav_settings().as_str(),
            t(locale, MobileTextKey::NavSettings)
        );
        assert!(!strings.get_empty_peers_hint().is_empty());
        assert!(!strings.get_error_retry_hint().is_empty());
        assert!(!strings.get_permission_hint().is_empty());
        seen_nav_overview.insert(strings.get_nav_overview().to_string());
    }
    assert_eq!(
        seen_nav_overview.len(),
        7,
        "all 7 locales should produce distinct Overview titles"
    );
}

#[test]
fn callbacks_update_phonenet_photo_backup_pinch_zoom_and_phone_to_phone() {
    init_testing_backend();
    let mut state = MobileAppState::sample();
    state.phonenet.enabled = false;
    state.photo_backup.running = false;
    state.phone_to_phone_enabled = false;

    let ctrl = MobileController::mount(MobileUiConfig::default(), state).expect("mount controller");

    // PhoneNet toggle + proto wire readout + BLAKE3 helper
    ctrl.window.invoke_toggle_phonenet(true);
    assert!(ctrl.state.borrow().phonenet.enabled);
    assert!(ctrl.window.get_phonenet_enabled());
    let pn_proto = ctrl.state.borrow().phonenet.to_proto_status();
    assert!(pn_proto.active);
    assert_eq!(
        pn_proto.active_tunnels,
        ctrl.state.borrow().phonenet.active_tunnels
    );
    assert_eq!(pn_proto.bytes_rx, ctrl.state.borrow().phonenet.rx_bytes);
    assert_eq!(pn_proto.bytes_tx, ctrl.state.borrow().phonenet.tx_bytes);
    assert_eq!(blake3_digest_hex(b"konnext-test").len(), 64);
    assert_ne!(blake3_digest_hex(b"a"), blake3_digest_hex(b"b"));

    // Phone-to-Phone mode toggle + peer switch
    ctrl.window.invoke_toggle_phone_to_phone(true);
    assert!(ctrl.state.borrow().phone_to_phone_enabled);
    ctrl.window.invoke_select_peer(1);
    assert_eq!(ctrl.state.borrow().active_peer_index, 1);

    // v3.3 Album Photo Backup start/pause & album toggle
    ctrl.window.invoke_toggle_photo_backup();
    assert!(ctrl.state.borrow().photo_backup.running);
    ctrl.window.invoke_toggle_album(0);

    // v3.3.2 Pinch-Zoom emits bounded PhoneTouchEvent::PinchZoom (1.0x..=5.0x)
    ctrl.window.invoke_select_tab(MobileTab::Remote.index());
    ctrl.window.invoke_set_pinch_zoom(2.75);
    assert!((ctrl.state.borrow().touch.pinch_scale - 2.75).abs() < 0.01);
    ctrl.window.invoke_set_pinch_zoom(9.0);
    assert!(
        (ctrl.state.borrow().touch.pinch_scale - 5.0).abs() < 0.01,
        "pinch zoom must clamp at 5.0x"
    );
    let last_proto = ctrl
        .state
        .borrow()
        .emitted_touch_events
        .last()
        .expect("PinchZoom event recorded")
        .to_proto();
    last_proto
        .validate()
        .expect("proto PhoneTouchEvent validates");
    match last_proto {
        PhoneTouchEvent::PinchZoom { scale, .. } => {
            assert!((scale - 5.0).abs() < 0.01);
        }
        other => panic!("expected PinchZoom, got {other:?}"),
    }

    // Virtual key input, USB layout, and Gamepad transport switch
    ctrl.window.invoke_send_key_input("Return".into());
    assert_eq!(
        ctrl.state
            .borrow()
            .sent_key_inputs
            .last()
            .map(String::as_str),
        Some("Return")
    );
    ctrl.window.invoke_select_usb_layout(2); // DE
    assert_eq!(ctrl.state.borrow().touch.usb_layout, UsbKeyboardLayout::De);
    ctrl.window
        .invoke_select_gamepad_mode(GamepadMode::BluetoothHid.index());
    assert_eq!(
        ctrl.state.borrow().touch.gamepad_mode,
        GamepadMode::BluetoothHid
    );
}

#[test]
fn flavor_banners_redaction_and_error_retry_cover_all_states() {
    init_testing_backend();
    let ctrl = MobileController::mount(MobileUiConfig::default(), MobileAppState::sample())
        .expect("mount controller");

    // Flavor hint banner adapts cleanly between Standard, Full, and iOS
    ctrl.set_flavor(MobileFlavor::Standard);
    let std_hint = ctrl
        .window
        .global::<MobileStrings>()
        .get_flavor_hint()
        .to_string();
    ctrl.set_flavor(MobileFlavor::Full);
    let full_hint = ctrl
        .window
        .global::<MobileStrings>()
        .get_flavor_hint()
        .to_string();
    ctrl.set_flavor(MobileFlavor::Ios);
    let ios_hint = ctrl
        .window
        .global::<MobileStrings>()
        .get_flavor_hint()
        .to_string();
    assert_ne!(std_hint, full_hint);
    assert_ne!(full_hint, ios_hint);

    // Diagnostics redaction removes tokens, SAS, and private keys
    let scrubbed = redact_mobile_diagnostics(
        "peer=Pixel9 token=secret_abc123 sas=948271 otp=654321 -----BEGIN PRIVATE KEY-----",
    );
    assert!(!scrubbed.contains("secret_abc123"));
    assert!(!scrubbed.contains("948271"));
    assert!(!scrubbed.contains("654321"));
    assert!(!scrubbed.contains("BEGIN PRIVATE KEY"));

    // Error state retry recovers cleanly, and empty peer list activates empty hint
    let mut err_state = MobileAppState::sample();
    err_state.status = ConnectionStatus::Error;
    err_state.error_message = "QUIC handshake timed out".into();
    err_state.peers.clear();
    let err_ctrl = MobileController::mount(MobileUiConfig::default(), err_state).expect("mount");
    assert!(err_ctrl.window.get_has_error());
    assert!(err_ctrl.window.get_empty_peers());
    err_ctrl.window.invoke_retry_connection();
    assert_eq!(
        err_ctrl.state.borrow().status,
        ConnectionStatus::Discovering
    );
}

#[test]
fn render_mobile_snapshot_png_produces_distinct_valid_multicorlor_frames() {
    let m3_light = render_mobile_snapshot_png(
        MobileUiConfig {
            theme: MobileThemeStyle::Material3,
            color_mode: MobileColorMode::Light,
            system_dark: false,
            locale: MobileLocale::En,
            flavor: MobileFlavor::Standard,
        },
        MobileAppState::sample(),
        390,
        844,
    )
    .expect("render Material 3 Light phone snapshot");
    let (w1, h1, colors1) = decode_png_rgb_stats(&m3_light);
    assert_eq!((w1, h1), (390, 844));
    assert!(
        colors1 >= 16,
        "Material 3 snapshot must be multi-color, got {colors1}"
    );

    let cupertino_dark_tablet = render_mobile_snapshot_png(
        MobileUiConfig {
            theme: MobileThemeStyle::Cupertino,
            color_mode: MobileColorMode::Dark,
            system_dark: true,
            locale: MobileLocale::ZhCn,
            flavor: MobileFlavor::Ios,
        },
        MobileAppState::sample(),
        844,
        1024,
    )
    .expect("render Cupertino Dark tablet snapshot");
    let (w2, h2, colors2) = decode_png_rgb_stats(&cupertino_dark_tablet);
    assert_eq!((w2, h2), (844, 1024));
    assert!(
        colors2 >= 16,
        "Cupertino tablet snapshot must be multi-color, got {colors2}"
    );
    assert_ne!(m3_light, cupertino_dark_tablet);
}

#[test]
fn real_pair_qr_payload_encodes_without_truncation_and_zero_rs_syndrome() {
    let payload = PairQrPayload {
        version: 1,
        device_id: "pixel-9-pro-mobile".to_string(),
        fingerprint: CertFingerprint([0x7A; 32]),
        addr: "192.168.1.42:47900".parse().expect("valid SocketAddr"),
        sas_code: "482915".to_string(),
        expires_unix_secs: 1_796_512_000,
    };
    let uri = payload.to_uri();
    assert!(uri.len() >= 150);
    assert_eq!(
        PairQrPayload::from_uri(&uri, 1_796_511_900).expect("valid PairQrPayload URI"),
        payload
    );

    let qr = encode_qr(&uri).expect("encode full PairQrPayload URI");
    assert!(qr.version >= 8);
    let mut cw = uri.as_bytes()[..116].to_vec();
    cw.extend_from_slice(&rs_ecc(&cw, 30));
    assert!(rs_syndrome(&cw, 30).into_iter().all(|s| s == 0));

    let sample = MobileAppState::sample();
    assert!(PairQrPayload::from_uri(&sample.qr_payload, 1_796_511_900).is_ok());
    assert!(encode_qr(&sample.qr_payload).is_ok());
}
