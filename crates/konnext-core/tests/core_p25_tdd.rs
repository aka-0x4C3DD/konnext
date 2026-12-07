#![allow(clippy::similar_names)]

use std::sync::Arc;
use std::time::Duration;

use konnext_core::clipboard::{
    ClipboardHistoryTtl, ClipboardKeyProvider, ClipboardPrivacyHint, ClipboardTracker,
    LocalKeyFileProvider, PersistentClipboardStore, encode_rgba_to_png,
};
use konnext_core::debug_diag::{EngineAvailability, EnginesStatus, redact_diagnostics};
use konnext_core::engine::{EngineCommand, EngineEvent, KonnextEngine};
use konnext_core::i18n::{LanguagePreference, Locale, TextKey, detect_locale_from_env, t};
use konnext_core::kvm::{CursorPortal, LayoutMap, MonitorRect, PeerDockPlacement};
use konnext_core::kvm_deep::{
    EmergencyReturnShortcut, GamepadIdleWatchdog, IDLE_GAMEPAD_AUTO_RELEASE_MS, JumpChord,
    JumpChordRecorder, ShakeDetector, ShakeToOpenShelfDetector, ShakeTrigger, ShellHookDriver,
    SshConfigDriver, UserSpaceShellHookDriver, UserSshConfigDriver,
};
use konnext_core::modules::ToggleableModule;
use konnext_core::shelf::FileShelfState;
use konnext_core::store::{AppConfig, CoreStore};
use konnext_proto::desktop_deep::{
    MediaKeyAction, OverviewQuickAction, PortalReturnMode, TrackpadGesture,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::media::VideoCodec;
use konnext_proto::message::{KvmDatagram, ScreenEdge, StylusSample};
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

#[test]
fn i18n_covers_all_seven_locales_without_missing_keys_and_detects_os_locale() {
    assert_eq!(Locale::ALL.len(), 7);
    assert_eq!(LanguagePreference::ALL.len(), 8);

    for locale in Locale::ALL {
        assert_ne!(locale.code(), "");
        assert_ne!(locale.native_name(), "");
        for &key in TextKey::ALL {
            let val = t(locale, key);
            assert!(
                !val.trim().is_empty(),
                "missing translation for {locale:?}::{key:?}"
            );
            assert!(
                !val.contains("TODO"),
                "placeholder translation for {locale:?}::{key:?}"
            );
        }
        // Non-English locales must differ from English on primary navigation/headers.
        if locale != Locale::En {
            assert_ne!(
                t(locale, TextKey::NavOverview),
                t(Locale::En, TextKey::NavOverview)
            );
            assert_ne!(
                t(locale, TextKey::NavKeyboard),
                t(Locale::En, TextKey::NavKeyboard)
            );
            assert_ne!(
                t(locale, TextKey::NavNotifications),
                t(Locale::En, TextKey::NavNotifications)
            );
        }
    }

    assert_eq!(
        detect_locale_from_env(Some("de_DE.UTF-8"), None, Some("en_US.UTF-8"), None),
        Locale::De
    );
    assert_eq!(
        detect_locale_from_env(None, Some("pt_BR.UTF-8"), Some("en_US.UTF-8"), None),
        Locale::PtBr
    );
    assert_eq!(
        detect_locale_from_env(None, None, Some("zh_CN.UTF-8"), None),
        Locale::ZhCn
    );
    assert_eq!(
        detect_locale_from_env(None, None, Some("tr_TR.UTF-8"), None),
        Locale::Tr
    );
    assert_eq!(
        detect_locale_from_env(None, None, Some("ru_RU.UTF-8"), None),
        Locale::Ru
    );
    assert_eq!(
        detect_locale_from_env(None, None, Some("es_ES.UTF-8"), None),
        Locale::Es
    );
    assert_eq!(
        detect_locale_from_env(Some("C"), None, Some("POSIX"), None),
        Locale::En
    );
    assert_eq!(
        LanguagePreference::Auto.resolve_with(Locale::ZhCn),
        Locale::ZhCn
    );
    assert_eq!(
        LanguagePreference::De.resolve_with(Locale::ZhCn),
        Locale::De
    );
}

#[test]
fn modules_include_debug_29_total_and_persist_language_in_app_config() {
    assert_eq!(ToggleableModule::ALL.len(), 29);
    assert!(ToggleableModule::ALL.contains(&ToggleableModule::Debug));
    for module in [
        ToggleableModule::MultiDevice,
        ToggleableModule::Deck,
        ToggleableModule::ReZume,
        ToggleableModule::LoginAdmin,
        ToggleableModule::PhoneUnlock,
        ToggleableModule::AirPlaySmb,
        ToggleableModule::KonnextIphone,
    ] {
        assert!(ToggleableModule::ALL.contains(&module));
        assert!(!module.is_phone_scoped());
    }
    assert_eq!(
        ToggleableModule::Debug.localized_label(Locale::De),
        t(Locale::De, TextKey::NavDebug)
    );

    let dir = tempfile::tempdir().unwrap();
    let mut store = CoreStore::load_or_init(dir.path()).unwrap();
    store.config.language = LanguagePreference::PtBr;
    store
        .config
        .disabled_modules
        .insert(ToggleableModule::Debug);
    store.save().unwrap();

    let reloaded = CoreStore::load_or_init(dir.path()).unwrap();
    assert_eq!(reloaded.config.language, LanguagePreference::PtBr);
    assert!(
        reloaded
            .config
            .disabled_modules
            .contains(&ToggleableModule::Debug)
    );
    let _ = AppConfig::default_for(dir.path());
}

#[test]
fn portal_return_modes_and_return_through_any_portal_behave_accurately() {
    let fp_a = CertFingerprint([0x11; 32]);
    let fp_b = CertFingerprint([0x22; 32]);
    let mut map = LayoutMap::new(MonitorRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    });
    map.dock_peer(PeerDockPlacement {
        peer_fp: fp_a,
        edge: ScreenEdge::Right,
        remote_width: 1920,
        remote_height: 1080,
        portal: Some(CursorPortal {
            min_norm: 0.2,
            max_norm: 0.4,
        }),
    });
    map.dock_peer(PeerDockPlacement {
        peer_fp: fp_b,
        edge: ScreenEdge::Left,
        remote_width: 1920,
        remote_height: 1080,
        portal: Some(CursorPortal {
            min_norm: 0.7,
            max_norm: 0.9,
        }),
    });

    // GoingThere: outward checks portal (0.3 ok, 0.8 blocked), return bypasses portal.
    assert!(
        map.check_edge_crossing_with_policy(1920, 324, false, PortalReturnMode::GoingThere, false)
            .is_some()
    );
    assert!(
        map.check_edge_crossing_with_policy(1920, 864, false, PortalReturnMode::GoingThere, false)
            .is_none()
    );
    assert!(map.check_return_through_any_portal(
        fp_a,
        ScreenEdge::Left,
        0.85,
        PortalReturnMode::GoingThere,
        false
    ));

    // ComingBack: outward allowed anywhere along edge; return enforces portal unless any-portal allows it.
    assert!(
        map.check_edge_crossing_with_policy(1920, 864, false, PortalReturnMode::ComingBack, false)
            .is_some()
    );
    assert!(!map.check_return_through_any_portal(
        fp_a,
        ScreenEdge::Left,
        0.80,
        PortalReturnMode::ComingBack,
        false
    ));
    // Return through any portal permits returning via Peer B's [0.7..0.9] portal range.
    assert!(map.check_return_through_any_portal(
        fp_a,
        ScreenEdge::Left,
        0.80,
        PortalReturnMode::Both,
        true
    ));
    // Completely outside every portal still blocked when Both + return_through_any_portal=true.
    assert!(!map.check_return_through_any_portal(
        fp_a,
        ScreenEdge::Left,
        0.05,
        PortalReturnMode::Both,
        true
    ));
}

#[test]
fn shake_pointer_and_shake_file_shelf_detect_rapid_reversals_without_false_positives() {
    let mut detector = ShakeDetector::default();
    // Steady linear drag must not trigger shake.
    for i in 0..10u16 {
        assert_eq!(
            detector.observe(f32::from(i * 40), 200.0, u64::from(i) * 25),
            None
        );
    }

    // Rapid left-right shake triggers FindPointer once and cools down.
    let xs = [100.0, 220.0, 90.0, 230.0, 85.0, 240.0];
    let mut triggered = 0;
    for (idx, x) in xs.into_iter().enumerate() {
        if detector.observe(x, 200.0, 1000 + (idx as u64) * 35) == Some(ShakeTrigger::FindPointer) {
            triggered += 1;
        }
    }
    assert_eq!(triggered, 1);

    // Shake-to-open File Shelf only fires when dragging files.
    let mut shelf_det = ShakeToOpenShelfDetector::default();
    for (idx, x) in [100.0, 220.0, 90.0, 230.0, 85.0, 240.0]
        .into_iter()
        .enumerate()
    {
        assert!(!shelf_det.observe(x, 200.0, 100 + (idx as u64) * 35, false));
    }
    let opened = [100.0, 220.0, 90.0, 230.0, 85.0, 240.0]
        .into_iter()
        .enumerate()
        .any(|(idx, x)| shelf_det.observe(x, 200.0, 2000 + (idx as u64) * 35, true));
    assert!(opened);
}

#[test]
fn jump_chord_recorder_emergency_return_ctrl_alt_cv_and_30s_gamepad_watchdog() {
    // 1-key chord rejected; 2-4 key chord accepted; >4 capped/rejected.
    let mut rec = JumpChordRecorder::default();
    rec.start("desk-b");
    rec.record_key("Ctrl");
    assert!(rec.finish().is_err());

    rec.start("desk-b");
    rec.record_key("Ctrl");
    rec.record_key("Alt");
    rec.record_key("2");
    let chord = rec.finish().expect("valid 3-key chord");
    assert_eq!(chord.keys(), &["Ctrl", "Alt", "2"]);
    assert!(chord.matches(&["Alt", "2", "Ctrl"]));
    assert!(!chord.matches(&["Ctrl", "Alt", "1"]));
    assert!(JumpChord::new(vec!["A".into()]).is_err());
    assert!(
        JumpChord::new(vec![
            "Ctrl".into(),
            "Alt".into(),
            "Shift".into(),
            "Super".into(),
            "1".into()
        ])
        .is_err()
    );

    // Emergency Return global shortcut matching.
    let emergency = EmergencyReturnShortcut::parse("Ctrl+Alt+Cmd+Esc").unwrap();
    assert!(emergency.matches(&["Control", "Alt", "Cmd", "Escape"]));
    assert!(!emergency.matches(&["Ctrl", "Esc"]));

    // Ctrl+Alt+C / Ctrl+Alt+V selected-file copy/paste staging with real files.
    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("report.pdf");
    std::fs::write(&f1, b"pdf-bytes").unwrap();
    let mut shelf = FileShelfState::default();
    assert_eq!(shelf.copy_selection(std::slice::from_ref(&f1)), 1);
    assert_eq!(shelf.copied_selection.len(), 1);
    assert!(matches!(shelf.staged.as_slice(), []));
    let pasted = shelf.paste_selection_to_shelf();
    assert_eq!(pasted.len(), 1);
    assert_eq!(shelf.staged.len(), 1);

    // 30s idle gamepad auto-release watchdog.
    let mut watchdog = GamepadIdleWatchdog::new(true);
    let active_dgram = KvmDatagram::GamepadInput {
        controller_id: 0,
        seq: 1,
        buttons_mask: 0x01,
        lx: 12_000,
        ly: 0,
        rx: 0,
        ry: 0,
        lt: 0,
        rt: 0,
    };
    watchdog.observe_datagram(&active_dgram, 1_000);
    assert_eq!(watchdog.remaining_secs(0, 11_000), Some(20));
    assert!(matches!(watchdog.poll_expired(30_999).as_slice(), []));
    assert_eq!(
        watchdog.poll_expired(1_000 + IDLE_GAMEPAD_AUTO_RELEASE_MS),
        vec![0]
    );
    assert_eq!(watchdog.remaining_secs(0, 35_000), None);
}

#[test]
fn persistent_clipboard_store_aead_encrypts_enforces_ttl_and_skips_concealed_and_otp() {
    let dir = tempfile::tempdir().unwrap();
    let now = konnext_core::clipboard::now_secs();
    let key_provider: Arc<dyn ClipboardKeyProvider> =
        Arc::new(LocalKeyFileProvider::new(dir.path().join("clip.key")));
    let mut store = PersistentClipboardStore::open_or_init(
        dir.path(),
        key_provider,
        ClipboardHistoryTtl::OneDay,
    )
    .unwrap();

    // Concealed and OTP items must NEVER persist.
    assert!(
        !store
            .record_text(
                "hunter2-password",
                false,
                ClipboardPrivacyHint::ConcealedPasswordManager,
                now,
            )
            .unwrap()
    );
    assert!(
        !store
            .record_text(
                "Your verification code is 849201",
                true,
                ClipboardPrivacyHint::Normal,
                now + 1,
            )
            .unwrap()
    );
    assert!(
        !store
            .record_text("992817", false, ClipboardPrivacyHint::OtpExtracted, now + 2)
            .unwrap()
    );

    let secret_marker = "CONFIDENTIAL_PLAIN_CHECK_98765";
    assert!(
        store
            .record_text(secret_marker, false, ClipboardPrivacyHint::Normal, now + 5)
            .unwrap()
    );
    assert_eq!(store.entries().len(), 1);

    // Encrypted on disk (plaintext absent) and 0600 permissions on Unix.
    let enc_path = dir.path().join("clipboard_history.enc");
    let raw_bytes = std::fs::read(&enc_path).unwrap();
    assert!(
        !raw_bytes
            .windows(secret_marker.len())
            .any(|w| w == secret_marker.as_bytes()),
        "clipboard plaintext must never appear unencrypted on disk"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&enc_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Reopening before TTL keeps item; after 1d TTL purges automatically.
    let key_provider2: Arc<dyn ClipboardKeyProvider> =
        Arc::new(LocalKeyFileProvider::new(dir.path().join("clip.key")));
    let mut reloaded = PersistentClipboardStore::open_or_init(
        dir.path(),
        key_provider2,
        ClipboardHistoryTtl::OneDay,
    )
    .unwrap();
    assert_eq!(reloaded.entries().len(), 1);
    assert_eq!(reloaded.purge_expired(now + 5 + 86_400).unwrap(), 1);
    assert!(matches!(reloaded.entries(), []));
}

#[test]
fn clipboard_png_encoding_chunking_and_reassembly_work_end_to_end() {
    let mut rgba = Vec::with_capacity(4 * 4 * 4);
    for i in 0..16u8 {
        rgba.extend_from_slice(&[i * 15, 255 - i * 10, 42, 255]);
    }
    let png_bytes = encode_rgba_to_png(4, 4, &rgba).expect("encode png");
    let mut tx_tracker = ClipboardTracker::default();
    let (seq, width, height, hash, chunks) = tx_tracker
        .prepare_outbound_png(png_bytes.clone())
        .expect("prepare png")
        .expect("non-duplicate png");
    assert_eq!((width, height), (4, 4));

    let peer = CertFingerprint([0x55; 32]);
    let mut rx_tracker = ClipboardTracker::default();
    rx_tracker.accept_inbound_png_meta(
        peer,
        seq,
        width,
        height,
        u32::try_from(png_bytes.len()).unwrap(),
        hash,
    );
    let mut assembled = None;
    for chunk in chunks.into_iter().rev() {
        if let Some(entry) = rx_tracker.accept_inbound_png_chunk(peer, chunk).unwrap() {
            assembled = Some(entry);
        }
    }
    let entry = assembled.expect("reassembled image entry");
    assert_eq!(entry.blake3_hash, hash);
    assert_eq!(
        entry.image_png.as_ref().map(|i| &i.png_bytes),
        Some(&png_bytes)
    );
}

#[test]
fn debug_diagnostics_redacts_keys_tokens_otps_sas_and_clipboard_contents() {
    let engines = EnginesStatus {
        quic_active: true,
        quic_port: 47900,
        mdns_active: true,
        ble_gatt: EngineAvailability::Standby,
        wifi_direct: EngineAvailability::Unavailable("No P2P radio".into()),
        video_codec: VideoCodec::H264,
        video_backend: "OpenH264".into(),
        kvm_backend: "Wayland XDG InputCapture + X11 XTest".into(),
        clipboard_guard: "Active",
    };
    let list = engines.to_engines_in_use();
    assert!(list.iter().any(|s| s.contains("QUIC")));
    assert!(list.iter().any(|s| s.contains("mDNS")));
    assert!(list.iter().any(|s| s.contains("BLE GATT")));
    assert!(list.iter().any(|s| s.contains("Wi-Fi Direct")));
    assert!(list.iter().any(|s| s.contains("H264")));

    let raw_log = "\
2026-12-04 INFO SAS: 492817 paired peer\n\
2026-12-04 INFO mount token=tok_super_secret_xyz99\n\
2026-12-04 INFO verification code 731904 extracted\n\
2026-12-04 INFO -----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQ==\n-----END PRIVATE KEY-----\n\
2026-12-04 DEBUG clipboard_text=\"my-bank-password-123\" drop_text=\"secret-drop-note\"\n";

    let scrubbed = redact_diagnostics(raw_log);
    for secret in [
        "492817",
        "tok_super_secret_xyz99",
        "731904",
        "MIIEvQIBADANBgkqhkiG9w0BAQ==",
        "my-bank-password-123",
        "secret-drop-note",
    ] {
        assert!(
            !scrubbed.contains(secret),
            "secret `{secret}` leaked in redacted diagnostics:\n{scrubbed}"
        );
    }
}

#[test]
fn ssh_config_and_shell_hook_drivers_validate_inputs_and_manage_files_safely() {
    let dir = tempfile::tempdir().unwrap();
    let ssh_path = dir.path().join("ssh_config");
    let key_path = dir.path().join("id_ed25519");
    std::fs::write(&key_path, b"dummy-key").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let ssh = UserSshConfigDriver::new(ssh_path.clone());
    assert!(!ssh.status().installed);
    // Rejects newline / option injection and public WAN IP.
    assert!(
        ssh.install("192.168.1.50\nProxyCommand calc", 22, None)
            .is_err()
    );
    assert!(ssh.install("8.8.8.8", 22, None).is_err());
    assert!(ssh.install("127.0.0.1", 0, None).is_err());

    let st = ssh.install("127.0.0.1", 2222, Some(&key_path)).unwrap();
    assert!(st.installed);
    let content = std::fs::read_to_string(&ssh_path).unwrap();
    assert!(content.contains("Host konnext"));
    assert!(content.contains("Port 2222"));

    let removed = ssh.remove().unwrap();
    assert!(!removed.installed);
    assert!(
        !std::fs::read_to_string(&ssh_path)
            .unwrap()
            .contains("Host konnext")
    );

    let hook_dir = dir.path().join("hooks");
    let hook = UserSpaceShellHookDriver::new(hook_dir.clone());
    assert!(!hook.status().enabled);
    assert!(hook.set_enabled(true).unwrap().enabled);
    assert!(!hook.set_enabled(false).unwrap().enabled);
}

async fn wait_for<T>(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    mut pred: impl FnMut(EngineEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(6), rx.recv()).await
            && let Some(val) = pred(ev)
        {
            return val;
        }
    }
    panic!("timed out waiting for EngineEvent");
}

struct PairedEngineRig {
    _dir_a: tempfile::TempDir,
    _dir_b: tempfile::TempDir,
    alice: konnext_core::engine::EngineHandle,
    _alice_rx: tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    alice_snap: konnext_core::engine::EngineSnapshot,
    bob: konnext_core::engine::EngineHandle,
    bob_rx: tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    bob_snap: konnext_core::engine::EngineSnapshot,
}

async fn spawn_paired_connected_engines() -> PairedEngineRig {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let (alice, mut alice_rx, alice_snap) =
        KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
            .await
            .unwrap();
    let (bob, mut bob_rx, bob_snap) = KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
        .await
        .unwrap();

    bob.send(EngineCommand::StartPairingHost {
        granted_caps: CapabilitySet::default_desk(),
    })
    .unwrap();
    let sas = wait_for(&mut bob_rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code),
        _ => None,
    })
    .await;
    alice
        .send(EngineCommand::PairWithPeer {
            addr: bob_snap.quic_addr,
            sas_code: sas,
            requested_caps: CapabilitySet::default_desk(),
        })
        .unwrap();
    wait_for(&mut alice_rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;
    wait_for(&mut bob_rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    alice
        .send(EngineCommand::ConnectPeer {
            peer_fp: bob_snap.identity_fp,
            addr: bob_snap.quic_addr,
        })
        .unwrap();
    wait_for(&mut alice_rx, |ev| {
        matches!(ev, EngineEvent::SessionConnected(_)).then_some(())
    })
    .await;
    wait_for(&mut bob_rx, |ev| {
        matches!(ev, EngineEvent::SessionConnected(_)).then_some(())
    })
    .await;

    PairedEngineRig {
        _dir_a: dir_a,
        _dir_b: dir_b,
        alice,
        _alice_rx: alice_rx,
        alice_snap,
        bob,
        bob_rx,
        bob_snap,
    }
}

async fn verify_png_and_power_acl(rig: &mut PairedEngineRig) {
    let rgba = vec![200u8; 4 * 4 * 4];
    let png_bytes = encode_rgba_to_png(4, 4, &rgba).unwrap();
    rig.alice
        .send(EngineCommand::SendClipboardPng {
            png_bytes: png_bytes.clone(),
        })
        .unwrap();
    let got_png = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::ClipboardUpdated(entry) => entry.image_png.map(|i| i.png_bytes),
        _ => None,
    })
    .await;
    assert_eq!(got_png, png_bytes);

    rig.alice
        .send(EngineCommand::SendOverviewAction {
            peer_fp: rig.bob_snap.identity_fp,
            action: OverviewQuickAction::SetDoNotDisturb(true),
        })
        .unwrap();
    let rejected = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::Error(msg) if msg.contains("Power") => Some(msg),
        _ => None,
    })
    .await;
    assert!(rejected.contains("rejected overview action"));

    let mut host_caps = CapabilitySet::default_desk();
    host_caps.grant(Capability::Power);
    host_caps.grant(Capability::Audio);
    rig.bob
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: rig.alice_snap.identity_fp,
            caps: host_caps,
        })
        .unwrap();
    wait_for(&mut rig.bob_rx, |ev| {
        matches!(ev, EngineEvent::PeersUpdated(_)).then_some(())
    })
    .await;

    rig.alice
        .send(EngineCommand::SendOverviewAction {
            peer_fp: rig.bob_snap.identity_fp,
            action: OverviewQuickAction::SetDoNotDisturb(true),
        })
        .unwrap();
    let applied = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::OverviewActionApplied { action, .. } => Some(action),
        _ => None,
    })
    .await;
    assert_eq!(applied, OverviewQuickAction::SetDoNotDisturb(true));
}

async fn verify_deep_kvm_channels(rig: &mut PairedEngineRig) {
    let nid = Uuid::new_v4();
    rig.alice
        .send(EngineCommand::SendNotificationInlineReply {
            peer_fp: rig.bob_snap.identity_fp,
            notification_id: nid,
            action_id: "reply".into(),
            reply_text: "Be right there".into(),
        })
        .unwrap();
    let reply = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::NotificationReplyReceived { reply, .. } => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.notification_id, nid);
    assert_eq!(reply.reply_text, "Be right there");

    rig.alice
        .send(EngineCommand::SendTrackpadGesture {
            peer_fp: rig.bob_snap.identity_fp,
            gesture: TrackpadGesture::ShowDesktop,
        })
        .unwrap();
    let got_gesture = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::TrackpadGestureReceived { gesture, .. } => Some(gesture),
        _ => None,
    })
    .await;
    assert_eq!(got_gesture, TrackpadGesture::ShowDesktop);

    rig.alice
        .send(EngineCommand::SendMediaKey {
            peer_fp: rig.bob_snap.identity_fp,
            action: MediaKeyAction::BrightnessUp,
        })
        .unwrap();
    let got_mk = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::MediaKeyReceived { action, .. } => Some(action),
        _ => None,
    })
    .await;
    assert_eq!(got_mk, MediaKeyAction::BrightnessUp);

    let sample = StylusSample {
        x_norm: 0.5,
        y_norm: 0.5,
        pressure: 0.75,
        tilt_x: 0.1,
        tilt_y: -0.1,
        barrel_button: true,
        eraser: false,
        tip_down: true,
    };
    rig.alice
        .send(EngineCommand::SendStylusInput {
            peer_fp: rig.bob_snap.identity_fp,
            sample,
            use_datagram: true,
        })
        .unwrap();
    let got_stylus = wait_for(&mut rig.bob_rx, |ev| match ev {
        EngineEvent::StylusReceived { sample: s, .. } => Some(s),
        _ => None,
    })
    .await;
    assert!((got_stylus.pressure - 0.75).abs() < 1e-5);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_engines_exchange_png_clipboard_power_gated_overview_actions_and_interactive_notifications()
 {
    let mut rig = spawn_paired_connected_engines().await;
    verify_png_and_power_acl(&mut rig).await;
    verify_deep_kvm_channels(&mut rig).await;
    let _ = rig.alice.send(EngineCommand::Shutdown);
    let _ = rig.bob.send(EngineCommand::Shutdown);
}
