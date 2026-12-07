#![allow(clippy::similar_names)]

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use konnext_core::engine::{EngineCommand, EngineEvent, KonnextEngine};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_core::modules::ToggleableModule;
use konnext_core::phone_modules::{
    DefaultPhoneNetDriver, PHONE_SCREEN_MAX_ZOOM, PHONE_SCREEN_MIN_ZOOM, PhoneNetDriver as _,
    PhotoBackupEngine, PinchZoomState, SUPPORTED_USB_ISO_LAYOUTS, is_phone_os,
};
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_proto::identity::DeviceIdentity;
use konnext_proto::message::{Envelope, PeerOs};
use konnext_proto::mobile::{
    CallActionCommand, CallLogEntry, LaunchPhoneAppCommand, MessagingAppReply, MobileApkFlavor,
    MobilePeerProfile, PhoneAppInfo, PhoneNetOpen, PhoneNetProtocol, PhoneNetStatus,
    PhoneStorageSummary, PhoneTouchEvent, PhotoBackupManifest, PhotoGalleryPage, PhotoItemMeta,
    SendSmsCommand, SmsMessageEntry, SmsThreadSummary, UsbKeyboardHidEvent, WirelessDebugPairSpec,
};
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

async fn recv_until<T>(
    rx: &mut UnboundedReceiver<EngineEvent>,
    mut pred: impl FnMut(&EngineEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Some(val) = pred(&ev) {
            return val;
        }
    }
    panic!("timed out waiting for expected EngineEvent");
}

async fn pair_phone_peer_over_quic(
    host_dir: &TempDir,
    caps: CapabilitySet,
    phone_os: PeerOs,
) -> (
    konnext_core::engine::EngineHandle,
    UnboundedReceiver<EngineEvent>,
    konnext_core::engine::EngineSnapshot,
    Arc<DeviceIdentity>,
    KonnextEndpoint,
    QuicPeerSession,
) {
    let (engine, mut rx, snap) = KonnextEngine::spawn(host_dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn desktop engine");

    let phone_id = Arc::new(DeviceIdentity::generate("Pixel-9").expect("phone id"));
    let phone_pins = Arc::new(RwLock::new(HashSet::new()));
    let phone_ep = KonnextEndpoint::bind(
        Arc::clone(&phone_id),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        phone_pins,
        LocalDeviceMeta {
            device_name: "Pixel 9".to_string(),
            os: phone_os,
        },
        false,
    )
    .expect("bind phone endpoint");

    engine
        .send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start pairing");
    let sas = recv_until(&mut rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;

    let paired_fp = phone_ep
        .pair_with(snap.quic_addr, sas, caps)
        .await
        .expect("pair phone");
    assert_eq!(paired_fp, snap.identity_fp);

    recv_until(&mut rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    let phone_sess = phone_ep
        .connect_pinned(snap.quic_addr)
        .await
        .expect("connect phone");
    let phone_fp = phone_id.fingerprint();
    recv_until(&mut rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == phone_fp => Some(()),
        _ => None,
    })
    .await;

    (engine, rx, snap, phone_id, phone_ep, phone_sess)
}

#[test]
fn phone_modules_and_seven_language_translations_are_complete() {
    assert_eq!(ToggleableModule::ALL.len(), 29);
    for module in [
        ToggleableModule::Messages,
        ToggleableModule::Calls,
        ToggleableModule::Photos,
        ToggleableModule::PhoneFiles,
        ToggleableModule::PhoneScreen,
        ToggleableModule::PhoneApps,
    ] {
        assert!(ToggleableModule::ALL.contains(&module));
        assert!(module.is_phone_scoped());
    }
    assert!(!ToggleableModule::Mouse.is_phone_scoped());
    assert!(!ToggleableModule::Debug.is_phone_scoped());

    for locale in Locale::ALL {
        for &key in TextKey::ALL {
            let txt = t(locale, key);
            assert!(!txt.trim().is_empty(), "empty {locale:?}::{key:?}");
            assert!(!txt.contains("TODO"), "TODO in {locale:?}::{key:?}");
        }
        if locale != Locale::En {
            assert_ne!(
                t(locale, TextKey::NavMessages),
                t(Locale::En, TextKey::NavMessages)
            );
            assert_ne!(
                t(locale, TextKey::NavCalls),
                t(Locale::En, TextKey::NavCalls)
            );
            assert_ne!(
                t(locale, TextKey::NavPhotos),
                t(Locale::En, TextKey::NavPhotos)
            );
        }
    }

    assert!(is_phone_os(PeerOs::Android));
    assert!(is_phone_os(PeerOs::Ios));
    assert!(!is_phone_os(PeerOs::AndroidTv));
    assert!(!is_phone_os(PeerOs::Linux));
    assert!(!is_phone_os(PeerOs::Windows));
    assert!(!is_phone_os(PeerOs::MacOs));
    assert!(SUPPORTED_USB_ISO_LAYOUTS.contains(&"US"));
    assert!(SUPPORTED_USB_ISO_LAYOUTS.contains(&"DE"));
}

#[test]
fn pinch_zoom_clamps_zoom_one_to_five_and_clamps_pan_bounds() {
    let mut pz = PinchZoomState::default();
    assert!((pz.zoom - PHONE_SCREEN_MIN_ZOOM).abs() < f32::EPSILON);
    assert_eq!(pz.map_touch_norm(0.25, 0.75), (0.25, 0.75));

    // Clamp below 1.0x and above 5.0x.
    pz.set_zoom(0.2);
    assert!((pz.zoom - 1.0).abs() < f32::EPSILON);
    pz.pan_by(0.4, -0.4);
    assert!((pz.pan_x - 0.0).abs() < f32::EPSILON);
    assert!((pz.pan_y - 0.0).abs() < f32::EPSILON);

    pz.set_zoom(99.0);
    assert!((pz.zoom - PHONE_SCREEN_MAX_ZOOM).abs() < f32::EPSILON);

    // At 2.0x, max pan from center is 0.25 so corners stay inside [0.0, 1.0].
    pz.set_zoom(2.0);
    pz.pan_by(5.0, -5.0);
    assert!((pz.pan_x - 0.25).abs() < 1e-5);
    assert!((pz.pan_y + 0.25).abs() < 1e-5);

    let (rx, ry) = pz.map_touch_norm(1.0, 0.0);
    assert!((rx - 1.0).abs() < 1e-5);
    assert!((ry - 0.0).abs() < 1e-5);

    let ev = pz.to_pinch_event(0.5, 0.5, 1.2);
    ev.validate().expect("valid pinch event");
    assert!(matches!(ev, PhoneTouchEvent::PinchZoom { scale, .. } if (scale - 2.0).abs() < 1e-5));

    pz.reset();
    assert!((pz.zoom - 1.0).abs() < f32::EPSILON);
    assert!((pz.pan_x - 0.0).abs() < f32::EPSILON);
    assert!((pz.pan_y - 0.0).abs() < f32::EPSILON);
}

#[test]
fn photo_backup_incremental_blake3_atomic_part_traversal_and_trash() {
    let state_dir = TempDir::new().expect("state dir");
    let backup_dir = TempDir::new().expect("backup dir");
    let mut engine = PhotoBackupEngine::load_or_init(state_dir.path()).expect("init backup");
    engine
        .set_backup_root(backup_dir.path())
        .expect("set backup root");

    // Pre-existing backed-up photo with matching BLAKE3 hash must be skipped.
    let existing_bytes = b"jpeg-already-backed-up-123";
    let existing_hash = *blake3::hash(existing_bytes).as_bytes();
    let existing_meta = PhotoItemMeta {
        id: "img-1".into(),
        album: "Camera".into(),
        filename: "IMG_0001.jpg".into(),
        width: 1920,
        height: 1080,
        timestamp_ms: 10_000,
        size: existing_bytes.len() as u64,
        blake3_hash: existing_hash,
    };
    let written = engine
        .write_verified_photo(&existing_meta, existing_bytes)
        .expect("write first photo");
    assert!(written.exists());
    assert!(!written.with_extension("jpg.konnext.part").exists());

    // Reload persisted backup config/root from disk and confirm root survived.
    let mut reloaded = PhotoBackupEngine::load_or_init(state_dir.path()).expect("reload backup");
    assert_eq!(
        reloaded.backup_root().map(|p| p.canonicalize().ok()),
        Some(backup_dir.path().canonicalize().ok())
    );

    // Second photo is missing; third has mismatched BLAKE3 on disk -> both requested in delta.
    let new_bytes = b"png-new-photo-456";
    let new_meta = PhotoItemMeta {
        id: "img-2".into(),
        album: "Camera".into(),
        filename: "IMG_0002.jpg".into(),
        width: 1280,
        height: 720,
        timestamp_ms: 20_000,
        size: new_bytes.len() as u64,
        blake3_hash: *blake3::hash(new_bytes).as_bytes(),
    };
    let manifest = PhotoBackupManifest {
        album: "Camera".into(),
        part: 0,
        last: true,
        items: vec![existing_meta.clone(), new_meta.clone()],
    };
    let plan = reloaded.plan_manifest(&manifest).expect("plan delta");
    assert_eq!(plan.skipped_count, 1);
    assert_eq!(plan.pending_count, 1);
    let delta = plan.delta_request.expect("missing delta");
    assert_eq!(delta.missing_photo_ids, vec!["img-2".to_string()]);

    // Hash mismatch during write must fail and leave no corrupt destination or lingering .part.
    let mut corrupt_meta = new_meta.clone();
    corrupt_meta.blake3_hash = [0xFF; 32];
    assert!(
        reloaded
            .write_verified_photo(&corrupt_meta, new_bytes)
            .is_err()
    );
    assert!(
        !backup_dir
            .path()
            .join("Camera")
            .join("IMG_0002.jpg")
            .exists()
    );

    // Path traversal (../ or \) must be rejected before touching disk.
    let bad_album = PhotoItemMeta {
        album: "../escape".into(),
        ..new_meta.clone()
    };
    assert!(
        reloaded
            .write_verified_photo(&bad_album, new_bytes)
            .is_err()
    );
    let bad_file = PhotoItemMeta {
        filename: "..\\evil.jpg".into(),
        ..new_meta.clone()
    };
    assert!(reloaded.write_verified_photo(&bad_file, new_bytes).is_err());

    // Write valid second photo, then remove img-1 via trash_removed_photos -> moved to OS Trash, never unlinked.
    let second_path = reloaded
        .write_verified_photo(&new_meta, new_bytes)
        .expect("write second photo");
    assert!(second_path.exists());
    let trashed = reloaded
        .trash_removed_photos("Camera", &["IMG_0002.jpg".to_string()])
        .expect("trash removed photos");
    assert_eq!(trashed.len(), 1);
    assert!(
        !backup_dir
            .path()
            .join("Camera")
            .join("IMG_0001.jpg")
            .exists()
    );
    assert!(second_path.exists());
}

#[cfg(target_os = "linux")]
mod mpris_test_helper {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use zbus::{ObjectPath, OwnedVariant, Str, Variant};

    #[derive(Default)]
    pub struct MprisState {
        pub status: String,
        pub calls: Vec<&'static str>,
    }

    pub struct TestPlayer {
        pub state: Arc<Mutex<MprisState>>,
    }

    #[allow(clippy::unused_self, clippy::needless_pass_by_value)]
    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl TestPlayer {
        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, OwnedVariant> {
            let mut m = HashMap::new();
            m.insert(
                "mpris:trackid".into(),
                OwnedVariant::from(ObjectPath::from_static_str_unchecked("/org/konnext/p3/1")),
            );
            m.insert(
                "xesam:title".into(),
                OwnedVariant::from(Str::from_static("Phone Call Pause Test")),
            );
            m.insert(
                "xesam:artist".into(),
                OwnedVariant::try_from(Variant::from(vec![Str::from_static("Konnext")]))
                    .expect("artist"),
            );
            m.insert("mpris:length".into(), OwnedVariant::from(60_000_000_i64));
            m
        }

        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.state.lock().expect("lock").status.clone()
        }

        fn play(&mut self) {
            let mut s = self.state.lock().expect("lock");
            s.status = "Playing".into();
            s.calls.push("Play");
        }

        fn pause(&mut self) {
            let mut s = self.state.lock().expect("lock");
            s.status = "Paused".into();
            s.calls.push("Pause");
        }

        fn play_pause(&mut self) {
            let mut s = self.state.lock().expect("lock");
            s.status = if s.status == "Playing" {
                "Paused".into()
            } else {
                "Playing".into()
            };
            s.calls.push("PlayPause");
        }
    }

    pub async fn spawn_player() -> (Arc<Mutex<MprisState>>, zbus::Connection) {
        let player_state = Arc::new(Mutex::new(MprisState {
            status: "Playing".into(),
            calls: Vec::new(),
        }));
        let bus_name = format!(
            "org.mpris.MediaPlayer2.konnext_p3_tdd_{}",
            std::process::id()
        );
        let server = zbus::connection::Builder::session()
            .name(bus_name.as_str())
            .serve_at(
                "/org/mpris/MediaPlayer2",
                TestPlayer {
                    state: Arc::clone(&player_state),
                },
            )
            .build()
            .await
            .expect("build mpris server");
        (player_state, server)
    }
}

#[cfg(target_os = "linux")]
use konnext_proto::mobile::{CallState, CallStateEvent};

#[cfg(target_os = "linux")]
async fn send_call_state(
    sess: &QuicPeerSession,
    call_id: &str,
    state: CallState,
    number: &str,
    name: &str,
    hfp: bool,
) {
    sess.send_control(&Envelope::CallState(CallStateEvent {
        call_id: call_id.into(),
        state,
        number: number.into(),
        display_name: name.into(),
        bluetooth_hfp_active: hfp,
        auto_pause_media: true,
        timestamp_ms: 1_700_000_000_000,
    }))
    .await
    .expect("send call state");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn incoming_call_ringing_pauses_active_mpris_media_and_call_ended_resumes() {
    let has_bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
    assert!(has_bus, "BLOCKED/NOT EXECUTED: no D-Bus session bus");

    let (player_state, _server) = mpris_test_helper::spawn_player().await;
    let host_dir = TempDir::new().expect("host dir");
    let mut caps = CapabilitySet::default_desk();
    caps.grant(Capability::Telephony);
    let (engine, mut rx, _snap, phone_id, _phone_ep, phone_sess) =
        pair_phone_peer_over_quic(&host_dir, caps, PeerOs::Android).await;
    let phone_fp = phone_id.fingerprint();

    // 1. Incoming CallState::Ringing with auto_pause_media=true pauses playing MPRIS media.
    send_call_state(
        &phone_sess,
        "call-42",
        CallState::Ringing,
        "+15550199",
        "Ada Lovelace",
        false,
    )
    .await;
    let paused_flag = recv_until(&mut rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated {
            peer_fp,
            event,
            media_auto_paused,
        } if *peer_fp == phone_fp && event.state == CallState::Ringing => Some(*media_auto_paused),
        _ => None,
    })
    .await;
    assert!(paused_flag);
    assert_eq!(player_state.lock().expect("lock").status, "Paused");

    // 2. Call answered -> Active should NOT re-toggle media.
    send_call_state(
        &phone_sess,
        "call-42",
        CallState::Active,
        "+15550199",
        "Ada Lovelace",
        true,
    )
    .await;
    recv_until(&mut rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated { event, .. } if event.state == CallState::Active => {
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(player_state.lock().expect("lock").status, "Paused");

    // 3. Call Ended -> resumes the player that was paused when the call started.
    send_call_state(
        &phone_sess,
        "call-42",
        CallState::Ended,
        "+15550199",
        "Ada Lovelace",
        false,
    )
    .await;
    let resumed_flag = recv_until(&mut rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated {
            event,
            media_auto_paused,
            ..
        } if event.state == CallState::Ended => Some(*media_auto_paused),
        _ => None,
    })
    .await;
    assert!(!resumed_flag);
    assert_eq!(player_state.lock().expect("lock").status, "Playing");

    // 4. If media was ALREADY paused before a call, Ringing -> Ended must NOT start playback.
    player_state.lock().expect("lock").status = "Paused".into();
    assert_paused_media_stays_paused(&phone_sess, &mut rx, &player_state).await;

    let _ = engine.send(EngineCommand::Shutdown);
}

#[cfg(target_os = "linux")]
async fn assert_paused_media_stays_paused(
    phone_sess: &QuicPeerSession,
    rx: &mut UnboundedReceiver<EngineEvent>,
    player_state: &Arc<std::sync::Mutex<mpris_test_helper::MprisState>>,
) {
    send_call_state(
        phone_sess,
        "call-43",
        CallState::Ringing,
        "+15550100",
        "Grace Hopper",
        false,
    )
    .await;
    let paused_2 = recv_until(rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated {
            event,
            media_auto_paused,
            ..
        } if event.call_id == "call-43" && event.state == CallState::Ringing => {
            Some(*media_auto_paused)
        }
        _ => None,
    })
    .await;
    assert!(!paused_2);
    send_call_state(
        phone_sess,
        "call-43",
        CallState::Ended,
        "+15550100",
        "Grace Hopper",
        false,
    )
    .await;
    recv_until(rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated { event, .. }
            if event.call_id == "call-43" && event.state == CallState::Ended =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(player_state.lock().expect("lock").status, "Paused");
}

async fn assert_blocked_without_phone_caps(
    engine: &konnext_core::engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    phone_sess: &QuicPeerSession,
    phone_fp: konnext_proto::identity::CertFingerprint,
) {
    phone_sess
        .send_control(&Envelope::MobileProfile(MobilePeerProfile {
            flavor: MobileApkFlavor::Full,
            battery_percent: 82,
            charging: true,
            cellular_active: true,
            wifi_ssid_present: true,
            phone_to_phone_ready: true,
        }))
        .await
        .expect("send mobile profile");
    recv_until(rx, |ev| match ev {
        EngineEvent::MobileProfileUpdated { peer_fp, profile }
            if *peer_fp == phone_fp && profile.flavor == MobileApkFlavor::Full =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    engine
        .send(EngineCommand::SendSms {
            peer_fp: phone_fp,
            cmd: SendSmsCommand {
                request_id: Uuid::new_v4(),
                thread_id: None,
                recipient: "+15550123".into(),
                body: "Blocked SMS".into(),
            },
        })
        .expect("send sms cmd");
    let err = recv_until(rx, |ev| match ev {
        EngineEvent::Error(msg) => Some(msg.clone()),
        _ => None,
    })
    .await;
    assert!(err.to_lowercase().contains("telephony"));

    phone_sess
        .send_control(&Envelope::PhoneNetOpen(PhoneNetOpen {
            stream_id: Uuid::new_v4(),
            protocol: PhoneNetProtocol::Tcp,
            target_host: "example.com".into(),
            target_port: 443,
        }))
        .await
        .expect("send blocked phonenet");
    let err_pn = recv_until(rx, |ev| match ev {
        EngineEvent::Error(msg) => Some(msg.clone()),
        _ => None,
    })
    .await;
    assert!(err_pn.to_lowercase().contains("phonenet"));
}

async fn verify_authorized_phone_flows_and_revoke(
    engine: &konnext_core::engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    phone_sess: &QuicPeerSession,
    phone_fp: konnext_proto::identity::CertFingerprint,
) {
    engine
        .send(EngineCommand::SetPhoneNetEnabled {
            peer_fp: phone_fp,
            enabled: true,
        })
        .expect("enable phonenet");
    recv_until(rx, |ev| match ev {
        EngineEvent::PhoneNetStatusUpdated { peer_fp, status }
            if *peer_fp == phone_fp && status.active =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    phone_sess
        .send_control(&Envelope::PhoneApps(vec![PhoneAppInfo {
            package_name: "org.example.notes".into(),
            display_name: "Notes".into(),
            version_name: "1.0".into(),
            launchable: true,
        }]))
        .await
        .expect("send phone apps");
    recv_until(rx, |ev| match ev {
        EngineEvent::PhoneAppsUpdated { peer_fp, apps }
            if *peer_fp == phone_fp && apps.len() == 1 =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    engine
        .send(EngineCommand::SendSms {
            peer_fp: phone_fp,
            cmd: SendSmsCommand {
                request_id: Uuid::new_v4(),
                thread_id: Some("t-1".into()),
                recipient: "+15550123".into(),
                body: "Hello phone".into(),
            },
        })
        .expect("send allowed sms");
    let got_sms = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let env = phone_sess.recv_control().await.expect("recv control");
            if matches!(env, Envelope::SendSms(_)) {
                return env;
            }
        }
    })
    .await
    .expect("sms timeout");
    assert!(matches!(got_sms, Envelope::SendSms(_)));

    // Revoke Telephony, PhoneNet, and Screen -> immediate teardown!
    engine
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: phone_fp,
            caps: CapabilitySet::default_desk(),
        })
        .expect("revoke phone caps");

    recv_until(rx, |ev| match ev {
        EngineEvent::PhoneNetStatusUpdated { peer_fp, status }
            if *peer_fp == phone_fp && !status.active && status.active_tunnels == 0 =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    recv_until(rx, |ev| match ev {
        EngineEvent::PhonePeerTeardown { peer_fp, .. } if *peer_fp == phone_fp => Some(()),
        _ => None,
    })
    .await;
}

fn exercise_phase3_proto_types() {
    let _ = (
        SmsThreadSummary {
            thread_id: "t-1".into(),
            contact_name: "Ada".into(),
            address: "+1555".into(),
            snippet: "Hi".into(),
            timestamp_ms: 1,
            unread_count: 1,
        },
        SmsMessageEntry {
            message_id: "m-1".into(),
            thread_id: "t-1".into(),
            sender: "+1555".into(),
            body: "Hi".into(),
            timestamp_ms: 1,
            outgoing: false,
            is_mms: false,
        },
        MessagingAppReply {
            package_name: "com.whatsapp".into(),
            notification_key: "k1".into(),
            reply_text: "On my way".into(),
        },
        CallLogEntry {
            call_id: "c1".into(),
            number: "+1555".into(),
            display_name: "Ada".into(),
            direction: konnext_proto::mobile::CallDirection::Incoming,
            timestamp_ms: 1,
            duration_secs: 10,
        },
        CallActionCommand::SetBluetoothHfp(true),
        PhotoGalleryPage {
            album: None,
            page: 0,
            has_more: false,
            items: Vec::new(),
        },
        PhoneStorageSummary {
            total_bytes: 100,
            available_bytes: 50,
            quiet_auto_mount_ready: true,
        },
        LaunchPhoneAppCommand {
            package_name: "org.example.notes".into(),
            target_display_id: None,
        },
        WirelessDebugPairSpec {
            host: "192.168.1.50".into(),
            port: 38881,
            pairing_port: Some(37111),
            service_name: "adb-tls".into(),
        },
        PhoneNetStatus {
            active: false,
            cellular_connected: false,
            active_tunnels: 0,
            bytes_tx: 0,
            bytes_rx: 0,
        },
        UsbKeyboardHidEvent {
            hid_usage: 0x04,
            modifiers: 0,
            pressed: true,
            iso_layout: "US".into(),
        },
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_capabilities_enforce_acls_and_teardown_on_revoke() {
    let host_dir = TempDir::new().expect("host dir");
    let mut caps = CapabilitySet::default_desk();
    assert!(!caps.contains(Capability::Telephony));
    assert!(!caps.contains(Capability::PhoneNet));

    let (engine, mut rx, _snap, phone_id, _phone_ep, phone_sess) =
        pair_phone_peer_over_quic(&host_dir, caps, PeerOs::Android).await;
    let phone_fp = phone_id.fingerprint();

    assert_blocked_without_phone_caps(&engine, &mut rx, &phone_sess, phone_fp).await;

    caps.grant(Capability::Telephony);
    caps.grant(Capability::PhoneNet);
    caps.grant(Capability::Screen);
    engine
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: phone_fp,
            caps,
        })
        .expect("grant phone caps");
    recv_until(&mut rx, |ev| match ev {
        EngineEvent::PeersUpdated(list)
            if list.iter().any(|p| {
                p.fingerprint == phone_fp
                    && p.granted_caps.contains(Capability::Telephony)
                    && p.granted_caps.contains(Capability::PhoneNet)
                    && p.granted_caps.contains(Capability::Screen)
            }) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    verify_authorized_phone_flows_and_revoke(&engine, &mut rx, &phone_sess, phone_fp).await;
    verify_quiet_auto_mount_roundtrip(&engine, &mut rx, phone_fp).await;
    exercise_phase3_proto_types();

    let _ = engine.send(EngineCommand::Shutdown);
}

async fn verify_quiet_auto_mount_roundtrip(
    engine: &konnext_core::engine::EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    phone_fp: konnext_proto::identity::CertFingerprint,
) {
    engine
        .send(EngineCommand::SetPhoneQuietAutoMount {
            peer_fp: phone_fp,
            enabled: true,
        })
        .expect("enable quiet auto mount");
    recv_until(rx, |ev| match ev {
        EngineEvent::PhoneQuietAutoMountUpdated { peer_fp, enabled }
            if *peer_fp == phone_fp && *enabled =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    engine
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: phone_fp,
            caps: CapabilitySet::empty(),
        })
        .expect("revoke files cap");
    recv_until(rx, |ev| match ev {
        EngineEvent::PeersUpdated(list)
            if list.iter().any(|p| {
                p.fingerprint == phone_fp && !p.granted_caps.contains(Capability::Files)
            }) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    engine
        .send(EngineCommand::SetPhoneQuietAutoMount {
            peer_fp: phone_fp,
            enabled: true,
        })
        .expect("send blocked quiet auto mount");
    let err = recv_until(rx, |ev| match ev {
        EngineEvent::Error(msg) => Some(msg.clone()),
        _ => None,
    })
    .await;
    assert!(err.to_lowercase().contains("files"));
}

#[test]
fn phonenet_ssrf_guard_blocks_private_mapped_unspecified_and_localhost() {
    let driver = DefaultPhoneNetDriver::default();
    let peer_fp = konnext_proto::identity::CertFingerprint([0x77; 32]);
    let mut caps = CapabilitySet::empty();
    caps.grant(Capability::PhoneNet);

    let forbidden_hosts = [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "0.0.0.0",
        "0.1.2.3",
        "255.255.255.255",
        "224.0.0.1",
        "::1",
        "[::1]",
        "::",
        "fc00::1",
        "fd12:3456::1",
        "fec0::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "::ffff:10.0.0.1",
        "::ffff:0.0.0.0",
        "[::ffff:127.0.0.1]",
        "localhost",
        "LOCALHOST.",
        "api.localhost",
        "localhost.localdomain",
    ];
    for host in forbidden_hosts {
        let open = PhoneNetOpen {
            stream_id: Uuid::new_v4(),
            protocol: PhoneNetProtocol::Tcp,
            target_host: host.into(),
            target_port: 443,
        };
        assert!(
            driver.authorize_open(peer_fp, caps, &open).is_err(),
            "SSRF guard should reject forbidden target host '{host}'"
        );
    }

    for public_host in ["93.184.216.34", "example.com", "2606:4700:4700::1111"] {
        let open = PhoneNetOpen {
            stream_id: Uuid::new_v4(),
            protocol: PhoneNetProtocol::Tcp,
            target_host: public_host.into(),
            target_port: 443,
        };
        assert!(
            driver.authorize_open(peer_fp, caps, &open).is_ok(),
            "SSRF guard should allow public host '{public_host}'"
        );
    }
}
