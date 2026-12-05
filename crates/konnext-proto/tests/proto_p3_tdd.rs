use konnext_proto::message::{
    DEFAULT_AUTO_ACCEPT_CAP_BYTES, Envelope, MAX_CONTROL_FRAME_BYTES, decode_envelope,
    encode_envelope,
};
use konnext_proto::mobile::{
    ApkPushOffer, CallActionCommand, CallDirection, CallLogEntry, CallState, CallStateEvent,
    LaunchPhoneAppCommand, MAX_CALL_LOG_ENTRIES, MAX_ISO_LAYOUT_BYTES, MAX_NOTIF_KEY_BYTES,
    MAX_PHONE_ADDRESS_BYTES, MAX_PHONE_APPS, MAX_PHONENET_DATA_BYTES, MAX_PHONENET_TUNNELS,
    MAX_PHOTO_BACKUP_ITEMS, MAX_PHOTO_GALLERY_ITEMS, MAX_PHOTO_THUMBNAIL_BYTES, MAX_SMS_BODY_BYTES,
    MAX_SMS_MESSAGES_PER_PAGE, MAX_SMS_THREADS_PER_PAGE, MAX_THREAD_ID_BYTES, MessagingAppReply,
    MobileApkFlavor, MobilePeerProfile, PhoneAppInfo, PhoneNetClose, PhoneNetData, PhoneNetOpen,
    PhoneNetProtocol, PhoneNetStatus, PhoneStorageSummary, PhoneTouchEvent,
    PhotoBackupDeltaRequest, PhotoBackupManifest, PhotoGalleryPage, PhotoItemMeta,
    PhotoThumbnailChunk, SendSmsCommand, SmsMessageEntry, SmsThreadSummary, UsbKeyboardHidEvent,
    WirelessDebugPairSpec,
};
use konnext_proto::screen::{MAX_DISPLAY_DIMENSION, MAX_NAME_BYTES, MAX_TITLE_BYTES};
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
use uuid::Uuid;

const ID_A: Uuid = Uuid::from_u128(0x1122_3344_5566_7788_99aa_bbcc_ddee_ff00);

fn digest(label: &[u8]) -> [u8; 32] {
    *blake3::hash(label).as_bytes()
}

fn rejects_env(env: &Envelope) {
    assert!(encode_envelope(env).is_err(), "encode must reject {env:?}");
    let raw = postcard::to_allocvec(env).expect("raw serialize");
    assert!(
        decode_envelope(&raw).is_err(),
        "decode must reject hostile {env:?}"
    );
}

#[test]
fn phase3_capabilities_are_defined_and_excluded_from_default_desk() {
    assert_eq!(Capability::Telephony as u16, 1 << 9);
    assert_eq!(Capability::PhoneNet as u16, 1 << 10);

    let desk = CapabilitySet::default_desk();
    assert_eq!(
        desk.require(Capability::Telephony),
        Err(AccessDenied(Capability::Telephony))
    );
    assert_eq!(
        desk.require(Capability::PhoneNet),
        Err(AccessDenied(Capability::PhoneNet))
    );

    let mut granted = desk;
    granted.grant(Capability::Telephony);
    granted.grant(Capability::PhoneNet);
    assert!(granted.require(Capability::Telephony).is_ok());
    assert!(granted.require(Capability::PhoneNet).is_ok());

    let raw_all = CapabilitySet::from_bits_truncate(0xFFFF);
    assert!(raw_all.contains(Capability::Telephony));
    assert!(raw_all.contains(Capability::PhoneNet));
    assert_eq!(raw_all, CapabilitySet::from_bits_truncate(0x07FF));

    let json = serde_json::to_string(&granted).expect("serialize");
    let decoded: CapabilitySet = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, granted);
}

#[test]
fn mobile_profile_and_storage_roundtrip_and_validate_bounds() {
    for flavor in [
        MobileApkFlavor::Standard,
        MobileApkFlavor::Full,
        MobileApkFlavor::Tv,
    ] {
        let env = Envelope::MobileProfile(MobilePeerProfile {
            flavor,
            battery_percent: 87,
            charging: true,
            cellular_active: true,
            wifi_ssid_present: true,
            phone_to_phone_ready: true,
        });
        assert_eq!(env.required_capability(), None);
        assert!(!env.is_host_request());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }

    rejects_env(&Envelope::MobileProfile(MobilePeerProfile {
        flavor: MobileApkFlavor::Full,
        battery_percent: 101,
        charging: false,
        cellular_active: false,
        wifi_ssid_present: false,
        phone_to_phone_ready: false,
    }));

    let storage = Envelope::PhoneStorage(PhoneStorageSummary {
        total_bytes: 128_000_000_000,
        available_bytes: 42_000_000_000,
        quiet_auto_mount_ready: true,
    });
    assert_eq!(storage.required_capability(), Some(Capability::Files));
    assert!(!storage.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&storage).unwrap()).unwrap(),
        storage
    );

    rejects_env(&Envelope::PhoneStorage(PhoneStorageSummary {
        total_bytes: 100,
        available_bytes: 101,
        quiet_auto_mount_ready: false,
    }));
}

#[test]
fn sms_threads_and_messages_enforce_telephony_acl_and_bounds() {
    let thread = SmsThreadSummary {
        thread_id: "thread-42".into(),
        contact_name: "Alice".into(),
        address: "+15550100".into(),
        snippet: "Running 5 mins late".into(),
        timestamp_ms: 1_700_000_000_000,
        unread_count: 2,
    };
    let threads_env = Envelope::SmsThreads(vec![thread.clone()]);
    assert_eq!(
        threads_env.required_capability(),
        Some(Capability::Telephony)
    );
    assert!(!threads_env.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&threads_env).unwrap()).unwrap(),
        threads_env
    );

    let worst_thread = SmsThreadSummary {
        thread_id: "t".repeat(MAX_THREAD_ID_BYTES),
        contact_name: "c".repeat(MAX_NAME_BYTES),
        address: "1".repeat(MAX_PHONE_ADDRESS_BYTES),
        snippet: "s".repeat(MAX_TITLE_BYTES),
        timestamp_ms: u64::MAX,
        unread_count: u32::MAX,
    };
    let max_threads_bytes = encode_envelope(&Envelope::SmsThreads(vec![
        worst_thread.clone();
        MAX_SMS_THREADS_PER_PAGE
    ]))
    .expect("worst-case sms thread page fits");
    assert!(max_threads_bytes.len() <= MAX_CONTROL_FRAME_BYTES);
    rejects_env(&Envelope::SmsThreads(vec![
        worst_thread;
        MAX_SMS_THREADS_PER_PAGE + 1
    ]));
    rejects_env(&Envelope::SmsThreads(vec![SmsThreadSummary {
        thread_id: String::new(),
        ..thread.clone()
    }]));
    rejects_env(&Envelope::SmsThreads(vec![SmsThreadSummary {
        address: "bad\naddr".into(),
        ..thread
    }]));

    let msg = SmsMessageEntry {
        message_id: "msg-1".into(),
        thread_id: "thread-42".into(),
        sender: "+15550100".into(),
        body: "See you soon!".into(),
        timestamp_ms: 1_700_000_000_123,
        outgoing: false,
        is_mms: false,
    };
    let msgs_env = Envelope::SmsMessages(vec![msg.clone()]);
    assert_eq!(msgs_env.required_capability(), Some(Capability::Telephony));
    assert!(!msgs_env.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&msgs_env).unwrap()).unwrap(),
        msgs_env
    );

    let worst_msg = SmsMessageEntry {
        message_id: "m".repeat(MAX_THREAD_ID_BYTES),
        thread_id: "t".repeat(MAX_THREAD_ID_BYTES),
        sender: "1".repeat(MAX_PHONE_ADDRESS_BYTES),
        body: "b".repeat(MAX_SMS_BODY_BYTES),
        timestamp_ms: u64::MAX,
        outgoing: true,
        is_mms: true,
    };
    let max_msgs_bytes = encode_envelope(&Envelope::SmsMessages(vec![
        worst_msg.clone();
        MAX_SMS_MESSAGES_PER_PAGE
    ]))
    .expect("worst-case sms message page fits");
    assert!(max_msgs_bytes.len() <= MAX_CONTROL_FRAME_BYTES);
    rejects_env(&Envelope::SmsMessages(vec![
        worst_msg;
        MAX_SMS_MESSAGES_PER_PAGE + 1
    ]));
    rejects_env(&Envelope::SmsMessages(vec![SmsMessageEntry {
        body: "x".repeat(MAX_SMS_BODY_BYTES + 1),
        ..msg
    }]));
}

#[test]
fn send_sms_and_messaging_app_reply_enforce_telephony_acl_and_bounds() {
    let desk = CapabilitySet::default_desk();

    let send_sms = Envelope::SendSms(SendSmsCommand {
        request_id: ID_A,
        thread_id: Some("thread-42".into()),
        recipient: "+15550100".into(),
        body: "Got it".into(),
    });
    assert_eq!(send_sms.required_capability(), Some(Capability::Telephony));
    assert!(send_sms.is_host_request());
    assert!(
        desk.require(send_sms.required_capability().unwrap())
            .is_err()
    );
    assert_eq!(
        decode_envelope(&encode_envelope(&send_sms).unwrap()).unwrap(),
        send_sms
    );
    rejects_env(&Envelope::SendSms(SendSmsCommand {
        request_id: ID_A,
        thread_id: None,
        recipient: "+15550100".into(),
        body: String::new(),
    }));
    rejects_env(&Envelope::SendSms(SendSmsCommand {
        request_id: ID_A,
        thread_id: Some(String::new()),
        recipient: "+15550100".into(),
        body: "hi".into(),
    }));

    for pkg in [
        "com.whatsapp",
        "com.instagram.android",
        "org.telegram.messenger",
    ] {
        let reply = Envelope::MessagingAppReply(MessagingAppReply {
            package_name: pkg.into(),
            notification_key: "0|com.whatsapp|12|tag|1001".into(),
            reply_text: "On my way".into(),
        });
        assert_eq!(reply.required_capability(), Some(Capability::Telephony));
        assert!(reply.is_host_request());
        assert!(desk.require(reply.required_capability().unwrap()).is_err());
        assert_eq!(
            decode_envelope(&encode_envelope(&reply).unwrap()).unwrap(),
            reply
        );
    }

    rejects_env(&Envelope::MessagingAppReply(MessagingAppReply {
        package_name: "invalidpkg".into(),
        notification_key: "key".into(),
        reply_text: "hi".into(),
    }));
    rejects_env(&Envelope::MessagingAppReply(MessagingAppReply {
        package_name: "com.whatsapp".into(),
        notification_key: "k".repeat(MAX_NOTIF_KEY_BYTES + 1),
        reply_text: "hi".into(),
    }));
    rejects_env(&Envelope::MessagingAppReply(MessagingAppReply {
        package_name: "com.whatsapp".into(),
        notification_key: "key".into(),
        reply_text: "bad\0text".into(),
    }));
}

#[test]
fn calls_and_bluetooth_hfp_validate_telephony_and_states() {
    let desk = CapabilitySet::default_desk();

    let call_log = CallLogEntry {
        call_id: "call-1".into(),
        number: "+15550199".into(),
        display_name: "Bob".into(),
        direction: CallDirection::Incoming,
        timestamp_ms: 1_700_000_000_500,
        duration_secs: 92,
    };
    let logs_env = Envelope::CallLogs(vec![call_log.clone()]);
    assert_eq!(logs_env.required_capability(), Some(Capability::Telephony));
    assert!(!logs_env.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&logs_env).unwrap()).unwrap(),
        logs_env
    );
    rejects_env(&Envelope::CallLogs(vec![
        call_log;
        MAX_CALL_LOG_ENTRIES + 1
    ]));

    for state in [
        CallState::Idle,
        CallState::Ringing,
        CallState::Active,
        CallState::Ended,
    ] {
        let ev = Envelope::CallState(CallStateEvent {
            call_id: "call-1".into(),
            state,
            number: "+15550199".into(),
            display_name: "Bob".into(),
            bluetooth_hfp_active: state == CallState::Active,
            auto_pause_media: matches!(state, CallState::Ringing | CallState::Active),
            timestamp_ms: 1_700_000_001_000,
        });
        assert_eq!(ev.required_capability(), Some(Capability::Telephony));
        assert!(!ev.is_host_request());
        assert_eq!(decode_envelope(&encode_envelope(&ev).unwrap()).unwrap(), ev);
    }

    for cmd in [
        CallActionCommand::Dial {
            number: "+1 (555) 019-9900".into(),
        },
        CallActionCommand::Answer {
            call_id: "call-1".into(),
        },
        CallActionCommand::Hangup {
            call_id: "call-1".into(),
        },
        CallActionCommand::Reject {
            call_id: "call-1".into(),
        },
        CallActionCommand::SetBluetoothHfp(true),
    ] {
        let env = Envelope::CallAction(cmd);
        assert_eq!(env.required_capability(), Some(Capability::Telephony));
        assert!(env.is_host_request());
        assert!(desk.require(env.required_capability().unwrap()).is_err());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }

    rejects_env(&Envelope::CallAction(CallActionCommand::Dial {
        number: "123;rm -rf /".into(),
    }));
    rejects_env(&Envelope::CallAction(CallActionCommand::Answer {
        call_id: String::new(),
    }));
}

fn sample_photo_item() -> PhotoItemMeta {
    PhotoItemMeta {
        id: "img-1001".into(),
        album: "Camera".into(),
        filename: "IMG_20261204_120000.jpg".into(),
        width: 4032,
        height: 3024,
        timestamp_ms: 1_700_000_000_000,
        size: 3_145_728,
        blake3_hash: digest(b"photo-bytes"),
    }
}

fn worst_photo_item() -> PhotoItemMeta {
    PhotoItemMeta {
        id: "i".repeat(MAX_NAME_BYTES),
        album: "a".repeat(MAX_NAME_BYTES),
        filename: "f".repeat(MAX_NAME_BYTES),
        width: MAX_DISPLAY_DIMENSION,
        height: MAX_DISPLAY_DIMENSION,
        timestamp_ms: u64::MAX,
        size: u64::MAX,
        blake3_hash: digest(b"worst"),
    }
}

#[test]
fn photos_gallery_enforces_paths_and_bounds() {
    let item = sample_photo_item();
    let page = Envelope::PhotoGalleryPage(PhotoGalleryPage {
        album: Some("Camera".into()),
        page: 0,
        has_more: true,
        items: vec![item.clone()],
    });
    assert_eq!(page.required_capability(), Some(Capability::Files));
    assert!(!page.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&page).unwrap()).unwrap(),
        page
    );

    let worst_item = worst_photo_item();
    let page_bytes = encode_envelope(&Envelope::PhotoGalleryPage(PhotoGalleryPage {
        album: Some("a".repeat(MAX_NAME_BYTES)),
        page: 0,
        has_more: false,
        items: vec![worst_item.clone(); MAX_PHOTO_GALLERY_ITEMS],
    }))
    .expect("worst-case gallery page fits");
    assert!(page_bytes.len() <= MAX_CONTROL_FRAME_BYTES);
    rejects_env(&Envelope::PhotoGalleryPage(PhotoGalleryPage {
        album: None,
        page: 0,
        has_more: false,
        items: vec![worst_item; MAX_PHOTO_GALLERY_ITEMS + 1],
    }));

    for bad_name in [
        "",
        ".",
        "..",
        "../escape.jpg",
        "sub/file.jpg",
        "a:stream.jpg",
    ] {
        rejects_env(&Envelope::PhotoGalleryPage(PhotoGalleryPage {
            album: None,
            page: 0,
            has_more: false,
            items: vec![PhotoItemMeta {
                filename: bad_name.into(),
                ..item.clone()
            }],
        }));
    }
}

#[test]
fn photos_thumbnails_and_backup_enforce_bounds() {
    let worst_item = worst_photo_item();
    let thumb = Envelope::PhotoThumbnail(PhotoThumbnailChunk {
        photo_id: "img-1001".into(),
        width: 256,
        height: 192,
        chunk_index: 0,
        total_chunks: 1,
        data: vec![0xFF; 512],
        blake3_hash: digest(b"thumb"),
    });
    assert_eq!(thumb.required_capability(), Some(Capability::Files));
    assert!(!thumb.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&thumb).unwrap()).unwrap(),
        thumb
    );
    rejects_env(&Envelope::PhotoThumbnail(PhotoThumbnailChunk {
        photo_id: "img-1001".into(),
        width: 256,
        height: 192,
        chunk_index: 1,
        total_chunks: 1,
        data: vec![1; MAX_PHOTO_THUMBNAIL_BYTES + 1],
        blake3_hash: digest(b"bad"),
    }));

    let manifest_bytes = encode_envelope(&Envelope::PhotoBackupManifest(PhotoBackupManifest {
        album: "Camera".into(),
        part: 0,
        last: true,
        items: vec![worst_item.clone(); MAX_PHOTO_BACKUP_ITEMS],
    }))
    .expect("worst-case photo backup manifest fits");
    assert!(manifest_bytes.len() <= MAX_CONTROL_FRAME_BYTES);
    rejects_env(&Envelope::PhotoBackupManifest(PhotoBackupManifest {
        album: "Camera".into(),
        part: 0,
        last: true,
        items: vec![worst_item; MAX_PHOTO_BACKUP_ITEMS + 1],
    }));

    let delta = Envelope::PhotoBackupDelta(PhotoBackupDeltaRequest {
        album: "Camera".into(),
        missing_photo_ids: vec!["img-1001".into()],
        transfer_id: ID_A,
    });
    assert_eq!(delta.required_capability(), Some(Capability::Files));
    assert!(delta.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&delta).unwrap()).unwrap(),
        delta
    );
    rejects_env(&Envelope::PhotoBackupDelta(PhotoBackupDeltaRequest {
        album: "Camera".into(),
        missing_photo_ids: vec![],
        transfer_id: ID_A,
    }));
}

#[test]
fn phone_touch_and_usb_hid_validate_bounds_and_acls() {
    for ev in [
        PhoneTouchEvent::Tap {
            x_norm: 0.5,
            y_norm: 0.5,
        },
        PhoneTouchEvent::Move {
            x_norm: 0.6,
            y_norm: 0.7,
        },
        PhoneTouchEvent::Up {
            x_norm: 0.6,
            y_norm: 0.7,
        },
        PhoneTouchEvent::LongPress {
            x_norm: 0.2,
            y_norm: 0.8,
        },
        PhoneTouchEvent::PinchZoom {
            center_x_norm: 0.5,
            center_y_norm: 0.5,
            scale: 1.75,
            velocity: 0.25,
        },
    ] {
        let env = Envelope::PhoneTouch(ev);
        assert_eq!(env.required_capability(), Some(Capability::Kvm));
        assert!(env.is_host_request());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }

    for bad_touch in [
        PhoneTouchEvent::Tap {
            x_norm: 1.1,
            y_norm: 0.5,
        },
        PhoneTouchEvent::Move {
            x_norm: f32::NAN,
            y_norm: 0.5,
        },
        PhoneTouchEvent::PinchZoom {
            center_x_norm: 0.5,
            center_y_norm: 0.5,
            scale: 0.0,
            velocity: 0.0,
        },
        PhoneTouchEvent::PinchZoom {
            center_x_norm: 0.5,
            center_y_norm: 0.5,
            scale: 1.5,
            velocity: f32::INFINITY,
        },
    ] {
        rejects_env(&Envelope::PhoneTouch(bad_touch));
    }

    let hid = Envelope::UsbKeyboardHid(UsbKeyboardHidEvent {
        hid_usage: 0x04,
        modifiers: 0x02,
        pressed: true,
        iso_layout: "de-DE".into(),
    });
    assert_eq!(hid.required_capability(), Some(Capability::Kvm));
    assert!(hid.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&hid).unwrap()).unwrap(),
        hid
    );
    rejects_env(&Envelope::UsbKeyboardHid(UsbKeyboardHidEvent {
        hid_usage: 0x04,
        modifiers: 0,
        pressed: true,
        iso_layout: "x".repeat(MAX_ISO_LAYOUT_BYTES + 1),
    }));
    rejects_env(&Envelope::UsbKeyboardHid(UsbKeyboardHidEvent {
        hid_usage: 0x04,
        modifiers: 0,
        pressed: true,
        iso_layout: "en;rm".into(),
    }));
}

#[test]
fn phone_apps_apk_and_wireless_debug_validate_bounds_and_acls() {
    let desk = CapabilitySet::default_desk();
    let app = PhoneAppInfo {
        package_name: "org.mozilla.firefox".into(),
        display_name: "Firefox".into(),
        version_name: "133.0".into(),
        launchable: true,
    };
    let apps_env = Envelope::PhoneApps(vec![app.clone()]);
    assert_eq!(apps_env.required_capability(), Some(Capability::Screen));
    assert!(!apps_env.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&apps_env).unwrap()).unwrap(),
        apps_env
    );
    rejects_env(&Envelope::PhoneApps(vec![app; MAX_PHONE_APPS + 1]));

    let launch = Envelope::LaunchPhoneApp(LaunchPhoneAppCommand {
        package_name: "org.mozilla.firefox".into(),
        target_display_id: Some(2),
    });
    assert_eq!(launch.required_capability(), Some(Capability::Screen));
    assert!(launch.is_host_request());
    assert!(desk.require(launch.required_capability().unwrap()).is_err());
    assert_eq!(
        decode_envelope(&encode_envelope(&launch).unwrap()).unwrap(),
        launch
    );
    rejects_env(&Envelope::LaunchPhoneApp(LaunchPhoneAppCommand {
        package_name: "../evil".into(),
        target_display_id: None,
    }));

    let apk = Envelope::ApkPushOffer(ApkPushOffer {
        package_name: "org.konnext.Konnext".into(),
        version_name: "0.1.0".into(),
        size: 18_500_000,
        blake3_hash: digest(b"konnext-apk"),
    });
    assert_eq!(apk.required_capability(), Some(Capability::Files));
    assert!(apk.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&apk).unwrap()).unwrap(),
        apk
    );
    rejects_env(&Envelope::ApkPushOffer(ApkPushOffer {
        package_name: "org.konnext.Konnext".into(),
        version_name: "0.1.0".into(),
        size: DEFAULT_AUTO_ACCEPT_CAP_BYTES + 1,
        blake3_hash: digest(b"too-big"),
    }));

    let adb = Envelope::WirelessDebugPair(WirelessDebugPairSpec {
        host: "192.168.1.55".into(),
        port: 41234,
        pairing_port: Some(37891),
        service_name: "adb-konnext-pixel".into(),
    });
    assert_eq!(adb.required_capability(), Some(Capability::Screen));
    assert!(adb.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&adb).unwrap()).unwrap(),
        adb
    );
    rejects_env(&Envelope::WirelessDebugPair(WirelessDebugPairSpec {
        host: "0.0.0.0".into(),
        port: 5555,
        pairing_port: None,
        service_name: "adb".into(),
    }));
    rejects_env(&Envelope::WirelessDebugPair(WirelessDebugPairSpec {
        host: "192.168.1.55".into(),
        port: 0,
        pairing_port: None,
        service_name: "adb".into(),
    }));
}

#[test]
fn phonenet_enforces_capability_and_bounds() {
    let desk = CapabilitySet::default_desk();

    for proto in [PhoneNetProtocol::Tcp, PhoneNetProtocol::Udp] {
        let open = Envelope::PhoneNetOpen(PhoneNetOpen {
            stream_id: ID_A,
            protocol: proto,
            target_host: "example.org".into(),
            target_port: 443,
        });
        assert_eq!(open.required_capability(), Some(Capability::PhoneNet));
        assert!(open.is_host_request());
        assert!(desk.require(open.required_capability().unwrap()).is_err());
        assert_eq!(
            decode_envelope(&encode_envelope(&open).unwrap()).unwrap(),
            open
        );
    }

    rejects_env(&Envelope::PhoneNetOpen(PhoneNetOpen {
        stream_id: ID_A,
        protocol: PhoneNetProtocol::Tcp,
        target_host: String::new(),
        target_port: 443,
    }));
    rejects_env(&Envelope::PhoneNetOpen(PhoneNetOpen {
        stream_id: ID_A,
        protocol: PhoneNetProtocol::Tcp,
        target_host: "example.org".into(),
        target_port: 0,
    }));

    let data = Envelope::PhoneNetData(PhoneNetData {
        stream_id: ID_A,
        seq: 1,
        data: vec![0xAA; MAX_PHONENET_DATA_BYTES],
    });
    assert_eq!(data.required_capability(), Some(Capability::PhoneNet));
    assert!(!data.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&data).unwrap()).unwrap(),
        data
    );
    rejects_env(&Envelope::PhoneNetData(PhoneNetData {
        stream_id: ID_A,
        seq: 1,
        data: vec![],
    }));
    rejects_env(&Envelope::PhoneNetData(PhoneNetData {
        stream_id: ID_A,
        seq: 1,
        data: vec![1; MAX_PHONENET_DATA_BYTES + 1],
    }));

    let close = Envelope::PhoneNetClose(PhoneNetClose {
        stream_id: ID_A,
        reason: Some("remote EOF".into()),
    });
    assert_eq!(close.required_capability(), Some(Capability::PhoneNet));
    assert!(!close.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&close).unwrap()).unwrap(),
        close
    );

    let status = Envelope::PhoneNetStatus(PhoneNetStatus {
        active: true,
        cellular_connected: true,
        active_tunnels: 3,
        bytes_tx: 4096,
        bytes_rx: 16384,
    });
    assert_eq!(status.required_capability(), Some(Capability::PhoneNet));
    assert!(!status.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&status).unwrap()).unwrap(),
        status
    );
    rejects_env(&Envelope::PhoneNetStatus(PhoneNetStatus {
        active: false,
        cellular_connected: false,
        active_tunnels: 1,
        bytes_tx: 0,
        bytes_rx: 0,
    }));
    rejects_env(&Envelope::PhoneNetStatus(PhoneNetStatus {
        active: true,
        cellular_connected: true,
        active_tunnels: MAX_PHONENET_TUNNELS + 1,
        bytes_tx: 0,
        bytes_rx: 0,
    }));
}
