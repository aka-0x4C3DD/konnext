use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;

use konnext_mobile_bridge::bridge_core::{
    BridgeError, FlavorCapabilities, MobileRuntime, PhotoManifestEntry, compute_file_blake3_hex,
    compute_photo_backup_delta_json, map_usb_key_json, push_call_event_checked,
    push_sms_summary_checked, verify_sas_token_constant_time,
};
use konnext_mobile_bridge::uniffi_bridge::{
    BleWakeFrame, IosBridgeConfig, IosBridgeError, KeychainRecordRequest, KonnextIosBridge,
    MobileFlavorKind, PhotoIndexCandidate,
};
use konnext_net::ble_transport::KONNEXT_BLE_SERVICE_UUID;
use konnext_net::phonenet::build_ipv4_udp_packet;
use konnext_proto::identity::DeviceIdentity;
use konnext_proto::mobile::UsbKeyboardHidEvent;
use konnext_proto::pairing::{PairQrPayload, generate_sas_code};

#[test]
fn runtime_flavor_permission_separation_blocks_telephony_on_standard_and_tv() {
    let std_caps = FlavorCapabilities::for_flavor(MobileFlavorKind::Standard);
    assert_eq!(std_caps.application_id, "org.konnext.Konnext");
    assert!(!std_caps.telephony_allowed);
    assert!(!std_caps.apk_install_allowed);
    assert!(!std_caps.accessibility_allowed);
    assert!(!std_caps.leanback_tv);

    let full_caps = FlavorCapabilities::for_flavor(MobileFlavorKind::Full);
    assert_eq!(full_caps.application_id, "org.konnext.Konnext.full");
    assert!(full_caps.telephony_allowed);
    assert!(full_caps.apk_install_allowed);
    assert!(full_caps.accessibility_allowed);
    assert!(!full_caps.leanback_tv);

    let tv_caps = FlavorCapabilities::for_flavor(MobileFlavorKind::Tv);
    assert_eq!(tv_caps.application_id, "org.konnext.Konnext.tv");
    assert!(!tv_caps.telephony_allowed);
    assert!(tv_caps.leanback_tv);

    // Telephony bridge helpers must reject Standard and Tv flavors
    assert!(matches!(
        push_sms_summary_checked(
            MobileFlavorKind::Standard,
            "t1",
            "Alice",
            "+15550100",
            "hello",
            1_700_000_000_000,
            1,
        ),
        Err(BridgeError::FlavorDenied(_))
    ));
    assert!(matches!(
        push_call_event_checked(
            MobileFlavorKind::Tv,
            "c1",
            "Ringing",
            "+15550100",
            "Alice",
            false,
            true,
            1_700_000_000_000,
        ),
        Err(BridgeError::FlavorDenied(_))
    ));

    // Full flavor succeeds with valid normalized payloads
    let sms_json = push_sms_summary_checked(
        MobileFlavorKind::Full,
        "thread-42",
        "Alice",
        "+15550100",
        "Your code is 123456",
        1_700_000_000_000,
        2,
    )
    .unwrap();
    assert!(sms_json.contains("thread-42"));

    let call_json = push_call_event_checked(
        MobileFlavorKind::Full,
        "call-7",
        "Ringing",
        "+15550100",
        "Alice",
        true,
        true,
        1_700_000_000_000,
    )
    .unwrap();
    assert!(call_json.contains("Ringing"));
}

#[test]
fn blake3_file_hashing_and_photo_backup_delta_match_real_files() {
    let tmp = tempfile::tempdir().unwrap();
    let img_a = tmp.path().join("photo_a.jpg");
    let img_b = tmp.path().join("photo_b.jpg");
    std::fs::write(&img_a, b"JPEG-A-PAYLOAD").unwrap();
    std::fs::write(&img_b, b"JPEG-B-PAYLOAD").unwrap();

    let hash_a = compute_file_blake3_hex(img_a.to_str().unwrap()).unwrap();
    let hash_b = compute_file_blake3_hex(img_b.to_str().unwrap()).unwrap();
    assert_eq!(hash_a, blake3::hash(b"JPEG-A-PAYLOAD").to_hex().as_str());
    assert_ne!(hash_a, hash_b);

    // Reject missing / directory paths cleanly at FFI boundary
    assert!(compute_file_blake3_hex("").is_err());
    assert!(compute_file_blake3_hex(tmp.path().to_str().unwrap()).is_err());

    let manifest = vec![
        PhotoManifestEntry {
            id: "p1".to_string(),
            album: "Camera".to_string(),
            filename: "photo_a.jpg".to_string(),
            size: 14,
            blake3_hex: hash_a.clone(),
        },
        PhotoManifestEntry {
            id: "p2".to_string(),
            album: "Camera".to_string(),
            filename: "photo_b.jpg".to_string(),
            size: 14,
            blake3_hex: hash_b.clone(),
        },
    ];
    let delta_json = compute_photo_backup_delta_json(
        &serde_json::to_string(&manifest).unwrap(),
        &serde_json::to_string(&vec![hash_a.clone()]).unwrap(),
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&delta_json).unwrap();
    assert_eq!(parsed["missingIds"], serde_json::json!(["p2"]));
    assert_eq!(parsed["skippedIds"], serde_json::json!(["p1"]));
    assert_eq!(parsed["totalBytesToTransfer"], serde_json::json!(14));

    let bridge = KonnextIosBridge::new(IosBridgeConfig {
        device_id: "knx-ios-1".to_string(),
        device_name: "iPhone".to_string(),
        flavor: MobileFlavorKind::Ios,
        max_phonenet_queue: 32,
    })
    .unwrap();
    let decisions = bridge
        .compute_photo_backup_delta(
            vec![
                PhotoIndexCandidate {
                    photo_id: "p1".to_string(),
                    blake3_hex: hash_a,
                    size_bytes: 14,
                },
                PhotoIndexCandidate {
                    photo_id: "p2".to_string(),
                    blake3_hex: hash_b,
                    size_bytes: 14,
                },
            ],
            vec![blake3::hash(b"JPEG-A-PAYLOAD").to_hex().to_string()],
        )
        .unwrap();
    assert!(!decisions[0].should_upload);
    assert!(decisions[1].should_upload);
}

#[test]
fn pairing_qr_sas_usb_hid_and_phonenet_queues_interoperate_with_proto_and_net() {
    let runtime = MobileRuntime::new("knx-and-1", "Pixel 8", MobileFlavorKind::Standard).unwrap();
    let id = DeviceIdentity::generate("Pixel 8").unwrap();
    let sas = generate_sas_code().unwrap();
    let bundle = runtime
        .build_pair_qr(
            &id.fingerprint().to_hex(),
            "192.168.1.25",
            47900,
            &sas,
            1_893_456_000,
        )
        .unwrap();
    let parsed = PairQrPayload::from_uri(&bundle.uri, 1_893_455_000).unwrap();
    assert_eq!(parsed.fingerprint, id.fingerprint());
    assert_eq!(parsed.sas_code, sas);

    assert!(verify_sas_token_constant_time(&sas, &sas).unwrap());
    let wrong = if sas == "000000" { "111111" } else { "000000" };
    assert!(!verify_sas_token_constant_time(&sas, wrong).unwrap());
    assert!(verify_sas_token_constant_time("12ab56", &sas).is_err());

    // USB HID mapping matches konnext-proto validation
    let mapped_json = map_usb_key_json(21, 0x02, true, "DE").unwrap();
    let mapped: serde_json::Value = serde_json::from_str(&mapped_json).unwrap();
    let hid = UsbKeyboardHidEvent {
        hid_usage: u16::try_from(mapped["hidUsage"].as_u64().unwrap()).unwrap(),
        modifiers: u8::try_from(mapped["modifiers"].as_u64().unwrap()).unwrap(),
        pressed: mapped["pressed"].as_bool().unwrap(),
        iso_layout: mapped["isoLayout"].as_str().unwrap().to_string(),
    };
    hid.validate().unwrap();
    assert_eq!(hid.hid_usage, 0x1D); // DE QWERTZ swaps Y(21) -> Z(0x1D)

    // PhoneNet IPv4 queue enforces SSRF + bounds cleanly
    runtime.set_phonenet_state(true, true);
    let valid_pkt = build_ipv4_udp_packet(
        SocketAddrV4::new(Ipv4Addr::new(10, 8, 0, 2), 51000),
        SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 53),
        b"\x01\x02",
    )
    .unwrap();
    runtime.enqueue_phonenet_outbound(&valid_pkt).unwrap();
    assert_eq!(runtime.poll_phonenet_outbound().unwrap(), valid_pkt);

    let ssrf_pkt = build_ipv4_udp_packet(
        SocketAddrV4::new(Ipv4Addr::new(10, 8, 0, 2), 51000),
        SocketAddrV4::new(Ipv4Addr::new(169, 254, 169, 254), 80),
        b"GET",
    )
    .unwrap();
    assert!(runtime.enqueue_phonenet_outbound(&ssrf_pkt).is_err());

    runtime.push_phonenet_inbound(&valid_pkt).unwrap();
    assert_eq!(runtime.poll_phonenet_inbound().unwrap(), valid_pkt);
}

#[test]
fn uniffi_ios_bridge_keychain_replaykit_ancs_and_fileprovider() {
    let bridge = Arc::new(
        KonnextIosBridge::new(IosBridgeConfig {
            device_id: "knx-ios-test".to_string(),
            device_name: "iPhone 16".to_string(),
            flavor: MobileFlavorKind::Ios,
            max_phonenet_queue: 16,
        })
        .unwrap(),
    );

    // 1. Keychain AEAD envelope sealing + tamper detection
    let key = vec![0x42u8; 32];
    let sealed = bridge
        .seal_keychain_record(KeychainRecordRequest {
            account: "identity-ed25519".to_string(),
            key_bytes: key.clone(),
            secret_bytes: b"pem-private-secret".to_vec(),
        })
        .unwrap();
    let opened = bridge
        .open_keychain_record("identity-ed25519".to_string(), key.clone(), sealed.clone())
        .unwrap();
    assert_eq!(opened, b"pem-private-secret");

    let mut tampered = sealed;
    let last = tampered.len() - 1;
    tampered[last] ^= 0x55;
    assert!(matches!(
        bridge.open_keychain_record("identity-ed25519".to_string(), key, tampered),
        Err(IosBridgeError::Crypto { .. })
    ));

    // 2. ReplayKit H.264 chunk validation (Annex-B IDR)
    let idr_nal = vec![
        0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
    ];
    let rk = bridge
        .validate_replaykit_h264_chunk(1280, 720, 42_000, idr_nal)
        .unwrap();
    assert!(rk.is_keyframe);
    assert_eq!(rk.nal_count, 2);
    assert!(
        bridge
            .validate_replaykit_h264_chunk(1280, 720, 42_000, vec![1, 2, 3])
            .is_err()
    );

    // 3. ANCS normalization + 2FA OTP flagging
    let ancs = bridge
        .normalize_ancs_notification(
            "com.apple.MobileSMS".to_string(),
            "Bank".to_string(),
            String::new(),
            "Your login verification code is 904218.".to_string(),
            1,
        )
        .unwrap();
    assert!(ancs.contains_otp);
    assert_eq!(ancs.otp_code.as_deref(), Some("904218"));

    // 4. FileProvider sandbox
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap().to_string();
    let target = bridge
        .resolve_file_provider_dest(root.clone(), "Shared/report.pdf".to_string())
        .unwrap();
    assert!(std::path::Path::new(&target.canonical_dest).ends_with("Shared/report.pdf"));
    assert!(
        std::path::Path::new(&target.temp_part_path).ends_with("Shared/report.pdf.konnext.part")
    );
    assert!(matches!(
        bridge.resolve_file_provider_dest(root, "../etc/passwd".to_string()),
        Err(IosBridgeError::UnsafePath { .. })
    ));
}

#[test]
fn uniffi_ios_bridge_shortcuts_ble_phonenet_and_p2p() {
    let bridge = Arc::new(
        KonnextIosBridge::new(IosBridgeConfig {
            device_id: "knx-ios-test".to_string(),
            device_name: "iPhone 16".to_string(),
            flavor: MobileFlavorKind::Ios,
            max_phonenet_queue: 16,
        })
        .unwrap(),
    );

    // 5. Shortcuts / Back Tap
    let sc = bridge
        .dispatch_shortcut_action("toggle_phonenet".to_string(), Some("on".to_string()))
        .unwrap();
    assert!(sc.accepted);
    assert!(
        bridge
            .dispatch_shortcut_action("rm -rf /".to_string(), None)
            .is_err()
    );

    // 6. BLE background wake frame aligned with KONNEXT_BLE_SERVICE_UUID
    assert_eq!(
        bridge.ble_service_uuid(),
        KONNEXT_BLE_SERVICE_UUID.to_string()
    );
    let peer_fp = DeviceIdentity::generate("Desk")
        .unwrap()
        .fingerprint()
        .to_hex();
    let wake = BleWakeFrame {
        peer_fingerprint_hex: peer_fp,
        wake_flags: 0x05,
        counter: 99,
        payload: b"wake-quic".to_vec(),
    };
    let encoded_wake = bridge.encode_ble_wake_frame(wake.clone()).unwrap();
    let decoded_wake = bridge.decode_ble_wake_frame(encoded_wake.clone()).unwrap();
    assert_eq!(decoded_wake, wake);

    let mut bad_wake = encoded_wake;
    bad_wake[10] ^= 0xFF;
    assert!(bridge.decode_ble_wake_frame(bad_wake).is_err());

    // 7. PhoneNet tunnel stats
    bridge.set_phonenet_state(true, true);
    let pkt = build_ipv4_udp_packet(
        SocketAddrV4::new(Ipv4Addr::new(10, 8, 0, 2), 51000),
        SocketAddrV4::new(Ipv4Addr::new(8, 8, 8, 8), 53),
        b"hi",
    )
    .unwrap();
    bridge.enqueue_phonenet_outbound(pkt.clone()).unwrap();
    let stats = bridge.phonenet_stats();
    assert!(stats.active);
    assert!(stats.cellular_connected);
    assert_eq!(stats.queued_outbound, 1);
    assert_eq!(bridge.poll_phonenet_outbound().unwrap(), pkt);

    // 8. Phone-to-Phone SPAKE2 session negotiation between two phones
    let phone_b = KonnextIosBridge::new(IosBridgeConfig {
        device_id: "knx-and-b".to_string(),
        device_name: "Pixel".to_string(),
        flavor: MobileFlavorKind::Standard,
        max_phonenet_queue: 16,
    })
    .unwrap();
    let fp_a = DeviceIdentity::generate("iPhone A")
        .unwrap()
        .fingerprint()
        .to_hex();
    let fp_b = DeviceIdentity::generate("Phone B")
        .unwrap()
        .fingerprint()
        .to_hex();
    let sas = "482910".to_string();

    let chal_a = bridge
        .begin_phone_to_phone_session(fp_a.clone(), fp_b.clone(), sas.clone())
        .unwrap();
    let chal_b = phone_b
        .begin_phone_to_phone_session(fp_b, fp_a, sas)
        .unwrap();

    let res_a = bridge
        .complete_phone_to_phone_session(chal_a.challenge_id, chal_b.spake_msg.clone(), None)
        .unwrap();
    let res_b = phone_b
        .complete_phone_to_phone_session(
            chal_b.challenge_id,
            chal_a.spake_msg,
            Some(res_a.local_confirm_mac),
        )
        .unwrap();
    assert!(res_a.established);
    assert!(res_b.established);
    assert_eq!(res_a.session_key_blake3_hex, res_b.session_key_blake3_hex);
}

#[test]
fn issue_reporter_validates_github_urls_and_redacts_secrets_across_bridge_and_uniffi() {
    use konnext_mobile_bridge::{
        redact_diagnostic_text, validate_and_format_issue_url, validate_github_issue_url,
    };

    let raw = "-----BEGIN PRIVATE KEY-----\nSECRET\n-----END PRIVATE KEY-----\ntoken=abc&ok=1 /home/alice/x AA:BB:CC:DD:EE:FF a@b.com";
    let redacted = redact_diagnostic_text(raw.to_string());
    assert!(!redacted.contains("SECRET"));
    assert!(!redacted.contains("=abc"));
    assert!(!redacted.contains("/home/alice"));
    assert!(!redacted.contains("AA:BB:CC:DD:EE:FF"));
    assert!(!redacted.contains("a@b.com"));
    assert!(redacted.contains("ok=1"));

    let hash_redacted = redact_diagnostic_text(
        "pairing sha256=ab123456cd otp_ref=cd9876ef sas: 619 304".to_string(),
    );
    assert!(hash_redacted.contains("sha256=ab123456cd"));
    assert!(hash_redacted.contains("otp_ref=cd9876ef"));
    assert!(hash_redacted.contains("[REDACTED_SAS]"));

    let built = validate_and_format_issue_url(
        "bug",
        "Crash on pairing",
        "Android",
        "0.1.0",
        "token=mysecret /Users/bob/app",
    )
    .expect("valid pre-filled bug URL");
    assert!(built.starts_with("https://github.com/aka-0x4C3DD/konnext/issues/new?"));
    assert!(built.contains("&summary=Crash%20on%20pairing&"));
    assert!(!built.contains("mysecret"));
    assert!(!built.contains("/Users/bob"));
    assert_eq!(
        validate_github_issue_url(built.clone()).expect("validate built URL"),
        built
    );

    let feedback_built =
        validate_and_format_issue_url("feedback", "Idea title", "iOS", "0.1.0", "")
            .expect("valid pre-filled feedback URL");
    assert!(feedback_built.contains("&summary=Idea%20title&"));

    // Reject untrusted hosts, wrong subpaths, malformed %XX triplets, whitespace, and oversized URLs
    assert!(
        validate_github_issue_url("https://evil.example/aka-0x4C3DD/konnext/issues/new".into())
            .is_err()
    );
    assert!(
        validate_github_issue_url("https://github.com/aka-0x4C3DD/konnext/issues/new.evil".into())
            .is_err()
    );
    assert!(
        validate_github_issue_url(
            "https://github.com/aka-0x4C3DD/konnext/issues/new?title=%ZZ".into()
        )
        .is_err()
    );
    assert!(
        validate_github_issue_url(
            "https://github.com/aka-0x4C3DD/konnext/issues/new?title=a%2".into()
        )
        .is_err()
    );
    assert!(
        validate_github_issue_url(
            "https://github.com/aka-0x4C3DD/konnext/issues/new?title=bad space".into()
        )
        .is_err()
    );
    let oversized = format!(
        "https://github.com/aka-0x4C3DD/konnext/issues/new?title={}",
        "a".repeat(6200)
    );
    assert!(validate_github_issue_url(oversized).is_err());
}
