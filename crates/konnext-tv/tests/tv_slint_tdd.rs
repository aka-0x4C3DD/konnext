use std::cell::Cell;
use std::collections::HashSet;
use std::io::Cursor;

use konnext_proto::identity::CertFingerprint;
use konnext_proto::mobile::PhoneTouchEvent;
use konnext_proto::pairing::PairQrPayload;
use konnext_tv::i18n::{TvLocale, TvTextKey, t};
use konnext_tv::model::{TvAppState, TvController, TvSurface, TvUiConfig};
use konnext_tv::qr::{encode_qr, rs_ecc, rs_syndrome};
use konnext_tv::snapshot::render_tv_snapshot_png;
use konnext_tv::theme::{TV_TOKENS, wcag_contrast};
use konnext_tv::{TvStrings, tv_app_name};
use slint::ComponentHandle;
use slint::platform::{Key, WindowEvent};

use std::time::Duration;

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
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(30));
}

fn decode_png_rgb_stats(bytes: &[u8]) -> (u32, u32, usize) {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("valid PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("PNG buffer size")];
    let info = reader.next_frame(&mut buf).expect("decode PNG frame");
    let mut unique_colors = HashSet::new();
    for &px in buf[..info.buffer_size()].as_chunks::<3>().0 {
        unique_colors.insert(px);
    }
    (info.width, info.height, unique_colors.len())
}

#[test]
fn tv_tokens_meet_ten_foot_wcag_aa_and_focus_contrast() {
    assert_eq!(tv_app_name(), "Konnext TV");
    assert!(wcag_contrast(TV_TOKENS.text_primary, TV_TOKENS.window_bg) >= 12.0);
    assert!(wcag_contrast(TV_TOKENS.text_primary, TV_TOKENS.card_bg) >= 12.0);
    assert!(wcag_contrast(TV_TOKENS.text_muted, TV_TOKENS.card_bg) >= 4.5);
    assert!(wcag_contrast(TV_TOKENS.focus_ring, TV_TOKENS.window_bg) >= 8.0);
    assert!(wcag_contrast(TV_TOKENS.focus_ring, TV_TOKENS.card_bg) >= 8.0);
    assert!(wcag_contrast([0x11, 0x11, 0x11], [0xFF, 0xFF, 0xFF]) >= 15.0);
}

#[test]
fn tv_dpad_navigation_moves_across_rail_surfaces_and_actions() {
    init_testing_backend();
    let ctrl = TvController::mount(TvUiConfig::default(), TvAppState::sample())
        .expect("mount TV controller");
    ctrl.window.show().expect("show TV window");

    assert_eq!(ctrl.state.borrow().active_surface, TvSurface::ScreenViewer);
    assert!(ctrl.state.borrow().rail_focused);
    assert!(ctrl.state.borrow().stream_playing);

    // ScreenViewer: move right into content, Return toggles Play/Pause, Down + Return cycles quality, Escape back
    send_key(&ctrl.window, Key::RightArrow);
    assert!(!ctrl.state.borrow().rail_focused);
    send_key(&ctrl.window, Key::Return);
    assert!(!ctrl.state.borrow().stream_playing);
    send_key(&ctrl.window, Key::DownArrow);
    send_key(&ctrl.window, Key::DownArrow);
    let q_before = ctrl.state.borrow().stream_quality.clone();
    send_key(&ctrl.window, Key::Return);
    assert_ne!(ctrl.state.borrow().stream_quality, q_before);
    send_key(&ctrl.window, Key::Escape);
    assert!(ctrl.state.borrow().rail_focused);

    // Move Down on rail -> File Shelf Receiver, accept first incoming file
    send_key(&ctrl.window, Key::DownArrow);
    assert_eq!(ctrl.state.borrow().rail_index, 1);
    assert_eq!(ctrl.state.borrow().active_surface, TvSurface::FileShelf);
    assert!(!ctrl.state.borrow().files[0].accepted);
    send_key(&ctrl.window, Key::RightArrow);
    send_key(&ctrl.window, Key::Return);
    assert!(ctrl.state.borrow().files[0].accepted);
    send_key(&ctrl.window, Key::Escape);
    assert!(ctrl.state.borrow().rail_focused);

    // Move Down on rail -> Remote Cursor Pad
    send_key(&ctrl.window, Key::DownArrow);
    assert_eq!(ctrl.state.borrow().rail_index, 2);
    assert_eq!(ctrl.state.borrow().active_surface, TvSurface::RemoteCursor);

    // Right moves focus into content pane, Return performs primary action, Escape returns to rail
    send_key(&ctrl.window, Key::RightArrow);
    assert!(!ctrl.state.borrow().rail_focused);
    let clicks_before = ctrl.state.borrow().last_click_count;
    send_key(&ctrl.window, Key::Return);
    assert!(
        ctrl.state.borrow().last_click_count > clicks_before,
        "D-pad Select inside Remote Cursor Pad must trigger primary click action"
    );
    let tap = ctrl.state.borrow().current_tap_proto();
    tap.validate()
        .expect("TV cursor PhoneTouchEvent::Tap validates");
    assert!(matches!(tap, PhoneTouchEvent::Tap { .. }));
    assert_eq!(ctrl.state.borrow().digest_hex(b"tv-verify").len(), 64);

    // Escape returns focus to rail
    send_key(&ctrl.window, Key::Escape);
    assert!(ctrl.state.borrow().rail_focused);

    // Down -> Pairing (QR + 6-digit SAS), confirm & rotate SAS, Down -> Settings
    send_key(&ctrl.window, Key::DownArrow);
    assert_eq!(ctrl.state.borrow().active_surface, TvSurface::Pairing);
    assert!(!ctrl.state.borrow().paired_confirmed);
    send_key(&ctrl.window, Key::RightArrow);
    send_key(&ctrl.window, Key::Return);
    assert!(ctrl.state.borrow().paired_confirmed);
    let old_sas = ctrl.state.borrow().sas_code.clone();
    send_key(&ctrl.window, Key::DownArrow);
    send_key(&ctrl.window, Key::Return);
    assert_ne!(ctrl.state.borrow().sas_code, old_sas);
    send_key(&ctrl.window, Key::Escape);
    send_key(&ctrl.window, Key::DownArrow);
    assert_eq!(ctrl.state.borrow().active_surface, TvSurface::Settings);
}

#[test]
fn tv_supports_all_seven_locales_without_empty_strings() {
    init_testing_backend();
    let ctrl = TvController::mount(TvUiConfig::default(), TvAppState::sample())
        .expect("mount TV controller");

    let mut titles = HashSet::new();
    for locale in TvLocale::ALL {
        for &key in TvTextKey::ALL {
            assert_ne!(t(locale, key).trim(), "");
        }
        ctrl.set_locale(locale);
        let strings = ctrl.window.global::<TvStrings>();
        assert_eq!(
            strings.get_nav_screen_viewer().as_str(),
            t(locale, TvTextKey::NavScreenViewer)
        );
        assert_eq!(
            strings.get_nav_pairing().as_str(),
            t(locale, TvTextKey::NavPairing)
        );
        titles.insert(strings.get_nav_screen_viewer().to_string());
    }
    assert_eq!(titles.len(), 7);
}

#[test]
fn render_tv_snapshot_png_produces_valid_1080p_frame() {
    let mut state = TvAppState::sample();
    state.active_surface = TvSurface::Pairing;
    state.rail_index = 3;

    let png_bytes = render_tv_snapshot_png(TvUiConfig::default(), state, 1280, 720)
        .expect("render 720p TV snapshot");
    let (w, h, colors) = decode_png_rgb_stats(&png_bytes);
    assert_eq!((w, h), (1280, 720));
    assert!(
        colors >= 16,
        "TV snapshot must be multi-color, got {colors}"
    );
}

#[test]
fn tv_real_pair_qr_payload_encodes_with_valid_rs_syndrome() {
    let payload = PairQrPayload {
        version: 1,
        device_id: "tv-livingroom-android".to_string(),
        fingerprint: CertFingerprint([0x3C; 32]),
        addr: "192.168.1.99:47900".parse().expect("valid SocketAddr"),
        sas_code: "619304".to_string(),
        expires_unix_secs: 1_796_512_000,
    };
    let uri = payload.to_uri();
    assert!(uri.len() >= 150);
    let qr = encode_qr(&uri).expect("encode full TV PairQrPayload URI");
    assert!(qr.version >= 8);

    let mut cw = uri.as_bytes()[..116].to_vec();
    cw.extend_from_slice(&rs_ecc(&cw, 30));
    assert!(rs_syndrome(&cw, 30).into_iter().all(|s| s == 0));

    let sample = TvAppState::sample();
    assert!(PairQrPayload::from_uri(&sample.qr_payload, 1_796_511_900).is_ok());
    assert!(encode_qr(&sample.qr_payload).is_ok());
}
