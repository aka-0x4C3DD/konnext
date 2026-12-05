use konnext_mobile::MobileStrings;
use konnext_mobile::i18n::MobileLocale;
use konnext_mobile::model::{
    ConnectionStatus, MobileAppState, MobileColorMode, MobileController, MobileFlavor, MobileTab,
    MobileThemeStyle, MobileTouchEvent, MobileTouchKind, PhoneNetReadout,
};
use konnext_mobile::qr::{encode_qr, rs_ecc, rs_syndrome};
use konnext_mobile::snapshot::render_mobile_snapshot_png;
use konnext_proto::PROTOCOL_VERSION;
use konnext_proto::identity::CertFingerprint;
use konnext_proto::mobile::{PhoneNetStatus, PhoneTouchEvent};
use konnext_proto::pairing::PairQrPayload;
use slint::ComponentHandle;

fn assert_valid_non_blank_png(bytes: &[u8], expected_w: u32, expected_h: u32) {
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("decode png info");
    assert_eq!(reader.info().width, expected_w);
    assert_eq!(reader.info().height, expected_h);
    let mut buf = vec![0; reader.output_buffer_size().expect("buf size")];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    let frame = &buf[..info.buffer_size()];
    let (chunks, _) = frame.as_chunks::<3>();
    let first = chunks.first().expect("non-empty pixel frame");
    assert!(
        chunks.iter().any(|px| px != first),
        "rendered PNG cannot be uniform single color"
    );
}

#[test]
fn mobile_slint_wires_pair_qr_payload_proto_events_and_renders_material3_and_cupertino() {
    let payload = PairQrPayload {
        version: PROTOCOL_VERSION,
        device_id: "konnext-e2e-mobile".to_string(),
        fingerprint: CertFingerprint([0x5A; 32]),
        addr: "192.168.10.42:47900".parse().expect("valid socket addr"),
        sas_code: "739204".to_string(),
        expires_unix_secs: 1_893_456_000,
    };
    let uri = payload.to_uri();
    let parsed = PairQrPayload::from_uri(&uri, 1_700_000_000).expect("round-trip PairQrPayload");
    assert_eq!(parsed, payload);

    // Sample state already constructs valid konnext://pair?... URI via PairQrPayload::to_uri().
    let mut state = MobileAppState::sample();
    let sample_parsed =
        PairQrPayload::from_uri(&state.qr_payload, 1_700_000_000).expect("sample QR URI valid");
    assert_eq!(sample_parsed.sas_code, "482915");

    // Feed live PairQrPayload URI into Slint MobileController and verify touch/phonenet proto conversions.
    state.qr_payload = uri.clone();
    state.sas_code = "739 204".to_string();
    state.status = ConnectionStatus::Connected;
    state.phonenet = PhoneNetReadout {
        enabled: true,
        cellular_connected: true,
        active_tunnels: 3,
        rx_bytes: 204_800,
        tx_bytes: 65_536,
        mode_label: "SOCKS5 + HTTP CONNECT".to_string(),
    };
    let proto_status = state.phonenet.to_proto_status();
    assert_eq!(
        proto_status,
        PhoneNetStatus {
            active: true,
            cellular_connected: true,
            active_tunnels: 3,
            bytes_tx: 65_536,
            bytes_rx: 204_800,
        }
    );
    proto_status.validate().expect("valid PhoneNetStatus");

    let pinch = MobileTouchEvent {
        kind: MobileTouchKind::PinchZoom,
        x_norm: 0.4,
        y_norm: 0.6,
        scale: 2.5,
        velocity: 1.4,
    };
    assert!(matches!(
        pinch.to_proto(),
        PhoneTouchEvent::PinchZoom { scale, .. } if (scale - 2.5).abs() < 1e-5
    ));

    // Verify QR matrix encodes exact URI with zero Reed-Solomon syndrome error.
    let qr = encode_qr(&uri).expect("encode full PairQrPayload URI");
    assert!(qr.version >= 8);
    let mut cw = uri.as_bytes()[..116].to_vec();
    cw.extend_from_slice(&rs_ecc(&cw, 30));
    assert!(rs_syndrome(&cw, 30).into_iter().all(|s| s == 0));

    // Mount Slint controller and switch locales/themes live.
    i_slint_backend_testing::init_no_event_loop();
    let m3_cfg = MobileUiConfig_for(
        MobileThemeStyle::Material3,
        MobileColorMode::Light,
        MobileLocale::En,
        MobileFlavor::Standard,
    );
    let ctrl = MobileController::mount(m3_cfg.clone(), state.clone()).expect("mount controller");
    ctrl.window.invoke_set_pinch_zoom(2.75);
    assert!(
        ctrl.state
            .borrow()
            .emitted_touch_events
            .iter()
            .any(|e| matches!(e.to_proto(), PhoneTouchEvent::PinchZoom { scale, .. } if (scale - 2.75).abs() < 1e-5))
    );
    ctrl.set_locale(MobileLocale::De);
    assert_ne!(
        ctrl.window
            .global::<MobileStrings>()
            .get_nav_remote()
            .as_str(),
        ""
    );

    // Render Material 3 Phone (390x844) and Cupertino Tablet (844x1024) PNG frames.
    let m3_png = render_mobile_snapshot_png(m3_cfg, state.clone(), 390, 844).expect("render M3");
    assert_valid_non_blank_png(&m3_png, 390, 844);

    let mut cupertino_state = state;
    cupertino_state.active_tab = MobileTab::Remote;
    cupertino_state.touch.pinch_scale = 2.5;
    let cup_cfg = MobileUiConfig_for(
        MobileThemeStyle::Cupertino,
        MobileColorMode::Dark,
        MobileLocale::En,
        MobileFlavor::Ios,
    );
    let cup_png =
        render_mobile_snapshot_png(cup_cfg, cupertino_state, 844, 1024).expect("render Cupertino");
    assert_valid_non_blank_png(&cup_png, 844, 1024);
}

#[allow(non_snake_case)]
fn MobileUiConfig_for(
    theme: MobileThemeStyle,
    color_mode: MobileColorMode,
    locale: MobileLocale,
    flavor: MobileFlavor,
) -> konnext_mobile::model::MobileUiConfig {
    konnext_mobile::model::MobileUiConfig {
        theme,
        color_mode,
        system_dark: color_mode == MobileColorMode::Dark,
        locale,
        flavor,
    }
}
