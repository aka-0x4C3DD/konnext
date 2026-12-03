#![allow(clippy::similar_names)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use konnext_core::clipboard::ClipboardTracker;
use konnext_core::engine::{EngineCommand, EngineEvent, KonnextEngine};
use konnext_core::kvm::{
    CursorPortal, DatagramSequenceFilter, LayoutMap, ModifierGuard, MonitorRect, PeerDockPlacement,
};
use konnext_core::shelf::{OfferDisposition, evaluate_incoming_offer};
use konnext_core::store::{AppConfig, ColorModePreference, CoreStore, PairedPeer, ThemePreference};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::{
    DEFAULT_AUTO_ACCEPT_CAP_BYTES, FileEntryMeta, KvmDatagram, KvmReliableEvent, PeerOs, ScreenEdge,
};
use konnext_proto::{AccessDenied, Capability, CapabilitySet};

#[test]
fn store_persists_config_and_paired_peers_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let fp = CertFingerprint::from_der(b"peer-cert-1");
    let mut store = CoreStore::load_or_init(dir.path()).unwrap();
    store.config = AppConfig {
        device_name: "Studio-Linux".to_string(),
        theme_preference: ThemePreference::KdeBreeze,
        color_mode: ColorModePreference::Dark,
        subtle_glass: true,
        hide_to_tray: false,
        quic_port: 47910,
        discovery_port: 47911,
        receive_dir: dir.path().join("Downloads"),
        auto_accept_cap_bytes: DEFAULT_AUTO_ACCEPT_CAP_BYTES,
        ..AppConfig::default_for(dir.path())
    };
    store.upsert_peer(PairedPeer {
        fingerprint: fp,
        device_id: fp.device_id(),
        device_name: "MacBook".to_string(),
        os: PeerOs::MacOs,
        last_addr: Some(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
            47900,
        )),
        granted_caps: CapabilitySet::default_desk(),
        auto_accept_files: true,
    });
    store.save().unwrap();

    let reloaded = CoreStore::load_or_init(dir.path()).unwrap();
    assert_eq!(reloaded.config.device_name, "Studio-Linux");
    assert_eq!(reloaded.config.theme_preference, ThemePreference::KdeBreeze);
    assert_eq!(reloaded.config.color_mode, ColorModePreference::Dark);
    assert!(reloaded.config.subtle_glass);
    assert!(!reloaded.config.hide_to_tray);
    assert!(reloaded.pinned_fingerprint_set().contains(&fp));
    assert_eq!(reloaded.peer(&fp).unwrap().device_name, "MacBook");
    assert!(reloaded.peer(&fp).unwrap().auto_accept_files);
}

#[test]
fn layout_map_crossings_portals_datagram_filter_and_modifier_guard() {
    let fp = CertFingerprint::from_der(b"remote-kvm");
    let mut map = LayoutMap::new(MonitorRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    });
    map.dock_peer(PeerDockPlacement {
        peer_fp: fp,
        edge: ScreenEdge::Right,
        remote_width: 2560,
        remote_height: 1440,
        portal: Some(CursorPortal {
            min_norm: 0.25,
            max_norm: 0.75,
        }),
    });

    // Outside portal range [0.25, 0.75]: y=100 (~0.09) must not cross
    assert!(map.check_edge_crossing(1920, 100).is_none());

    // Inside portal range: y=540 (0.5) crosses to remote's Left edge
    let cross = map.check_edge_crossing(1920, 540).expect("should cross");
    assert_eq!(cross.peer_fp, fp);
    assert_eq!(cross.remote_edge, ScreenEdge::Left);
    assert!((cross.offset_norm - 0.5).abs() < 0.01);

    // Datagram running-total sequence filter self-heals dropped packets and ignores stale seq
    let mut filter = DatagramSequenceFilter::default();
    assert_eq!(
        filter.apply(&KvmDatagram::PointerRunningTotal {
            session_epoch: 1,
            seq: 1,
            total_dx: 10,
            total_dy: -5,
        }),
        Some((10, -5))
    );
    assert_eq!(
        filter.apply(&KvmDatagram::PointerRunningTotal {
            session_epoch: 1,
            seq: 4,
            total_dx: 35,
            total_dy: -20,
        }),
        Some((25, -15))
    );
    assert_eq!(
        filter.apply(&KvmDatagram::PointerRunningTotal {
            session_epoch: 1,
            seq: 3,
            total_dx: 20,
            total_dy: -10,
        }),
        None
    );

    // ModifierGuard tracks pressed modifiers and yields ReleaseAllModifiers when cleared
    let mut mods = ModifierGuard::default();
    mods.observe_key(0x01, true);
    assert!(mods.has_held_keys());
    assert_eq!(
        mods.release_all_event(),
        Some(KvmReliableEvent::ReleaseAllModifiers)
    );
    assert!(!mods.has_held_keys());
}

#[test]
fn clipboard_sync_prevents_echo_loop_and_caps_20_history_items() {
    let mut tracker = ClipboardTracker::default();
    let (_seq, hash, text) = tracker
        .prepare_outbound_text("secret-free note")
        .expect("outbound");
    // Immediate echo back from peer must be suppressed
    assert!(!tracker.accept_inbound_text(hash, &text));

    for i in 0..25 {
        let _ = tracker.prepare_outbound_text(&format!("clip-{i}"));
    }
    assert_eq!(tracker.history().len(), 20);
    assert_eq!(tracker.history().front().unwrap().text, "clip-24");
}

#[test]
fn file_shelf_enforces_acl_hybrid_auto_accept_and_2gib_cap() {
    let no_files = CapabilitySet::empty();
    let small_files = vec![FileEntryMeta {
        relative_path: "hello.txt".to_string(),
        size: 10 * 1024 * 1024,
        blake3_hash: [0u8; 32],
    }];
    assert_eq!(
        evaluate_incoming_offer(no_files, true, DEFAULT_AUTO_ACCEPT_CAP_BYTES, &small_files),
        Err(AccessDenied(Capability::Files))
    );

    let with_files = CapabilitySet::default_desk();
    assert_eq!(
        evaluate_incoming_offer(
            with_files,
            false,
            DEFAULT_AUTO_ACCEPT_CAP_BYTES,
            &small_files
        )
        .unwrap(),
        OfferDisposition::PromptUser
    );
    assert_eq!(
        evaluate_incoming_offer(
            with_files,
            true,
            DEFAULT_AUTO_ACCEPT_CAP_BYTES,
            &small_files
        )
        .unwrap(),
        OfferDisposition::AutoAccept
    );

    let huge_files = vec![FileEntryMeta {
        relative_path: "iso.img".to_string(),
        size: 3 * 1024 * 1024 * 1024,
        blake3_hash: [0u8; 32],
    }];
    assert_eq!(
        evaluate_incoming_offer(with_files, true, DEFAULT_AUTO_ACCEPT_CAP_BYTES, &huge_files)
            .unwrap(),
        OfferDisposition::PromptUser
    );
}

async fn wait_for<T>(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    mut pred: impl FnMut(EngineEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await
            && let Some(val) = pred(ev)
        {
            return val;
        }
    }
    panic!("timed out waiting for EngineEvent");
}

#[tokio::test]
async fn two_real_engines_pair_sync_clipboard_and_transfer_file_end_to_end() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();

    let (alice, mut alice_rx, alice_snap) =
        KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
            .await
            .unwrap();
    let (bob, mut bob_rx, bob_snap) = KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
        .await
        .unwrap();
    assert_ne!(alice_snap.identity_fp, bob_snap.identity_fp);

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

    bob.send(EngineCommand::SetPeerAutoAcceptFiles {
        peer_fp: alice_snap.identity_fp,
        auto_accept: true,
    })
    .unwrap();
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

    alice
        .send(EngineCommand::SendClipboardText {
            text: "hello from alice".to_string(),
        })
        .unwrap();
    let got_clip = wait_for(&mut bob_rx, |ev| match ev {
        EngineEvent::ClipboardUpdated(entry) => Some(entry.text),
        _ => None,
    })
    .await;
    assert_eq!(got_clip, "hello from alice");

    let src_file = dir_a.path().join("payload.bin");
    let data: Vec<u8> = (0..(512 * 1024))
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    std::fs::write(&src_file, &data).unwrap();

    alice
        .send(EngineCommand::SendFiles {
            peer_fp: bob_snap.identity_fp,
            paths: vec![src_file],
            shelf_only: false,
        })
        .unwrap();
    let dest = wait_for(&mut bob_rx, |ev| match ev {
        EngineEvent::FileTransferCompleted { dest_path, .. } => Some(dest_path),
        _ => None,
    })
    .await;
    assert_eq!(std::fs::read(dest).unwrap(), data);

    let _ = alice.send(EngineCommand::Shutdown);
    let _ = bob.send(EngineCommand::Shutdown);
}

#[test]
fn otp_extractor_finds_2fa_codes_and_ignores_years_prices_and_noise() {
    use konnext_core::otp::extract_otp;

    assert_eq!(
        extract_otp("Your GitHub verification code is 849201."),
        Some("849201".to_string())
    );
    assert_eq!(
        extract_otp("4829 is your login OTP"),
        Some("4829".to_string())
    );
    assert_eq!(
        extract_otp("Security PIN: 2026 expires in 5 min"),
        Some("2026".to_string())
    );

    assert_eq!(extract_otp("Copyright 2026 Konnext"), None);
    assert_eq!(extract_otp("Order #492819 shipped for $1299"), None);
    assert_eq!(extract_otp("Meeting at 1430 in room 504"), None);
}

#[test]
fn notification_rules_enforce_per_app_modes_and_midnight_quiet_hours() {
    use std::collections::HashMap;

    use konnext_core::notifications::{
        AppRuleMode, NotifDelivery, QuietHours, evaluate_notification,
    };

    let mut rules = HashMap::new();
    rules.insert("slack".to_string(), AppRuleMode::Quiet);
    rules.insert("promoapp".to_string(), AppRuleMode::Hide);

    let quiet_hours = QuietHours {
        enabled: true,
        start_minute: 22 * 60,
        end_minute: 7 * 60,
    };

    assert_eq!(
        evaluate_notification("PromoApp", &rules, quiet_hours, 13 * 60),
        NotifDelivery::DropHidden
    );
    assert_eq!(
        evaluate_notification("Slack", &rules, quiet_hours, 13 * 60),
        NotifDelivery::QuietFeedOnly
    );
    assert_eq!(
        evaluate_notification("Signal", &rules, quiet_hours, 13 * 60),
        NotifDelivery::ShowPopup
    );
    // Across-midnight quiet hours convert Show -> Quiet at 23:30 and 06:15
    assert_eq!(
        evaluate_notification("Signal", &rules, quiet_hours, 23 * 60 + 30),
        NotifDelivery::QuietFeedOnly
    );
    assert_eq!(
        evaluate_notification("Signal", &rules, quiet_hours, 6 * 60 + 15),
        NotifDelivery::QuietFeedOnly
    );
}

#[test]
fn stateful_modifier_mapper_releases_exact_key_mapped_on_press() {
    use konnext_core::modmap::{
        KEY_LEFTCTRL, KEY_LEFTMETA, KeyboardConfig, StatefulModifierMapper,
    };

    let mut cfg = KeyboardConfig {
        swap_ctrl_super: true,
        ..KeyboardConfig::default()
    };
    let mut mapper = StatefulModifierMapper::default();

    // Pressing physical LeftCtrl while swap_ctrl_super=true maps to LeftMeta
    assert_eq!(mapper.map_key(KEY_LEFTCTRL, true, &cfg), KEY_LEFTMETA);

    // Flip setting mid-press
    cfg.swap_ctrl_super = false;

    // Releasing physical LeftCtrl MUST release LeftMeta (never leave it stuck!)
    assert_eq!(mapper.map_key(KEY_LEFTCTRL, false, &cfg), KEY_LEFTMETA);
    // Subsequent press reflects updated setting
    assert_eq!(mapper.map_key(KEY_LEFTCTRL, true, &cfg), KEY_LEFTCTRL);
}

#[test]
fn drop_room_deduplicates_persists_and_honors_tombstones() {
    use konnext_core::drop_room::{DropItem, DropRoom, MAX_DROP_CHARS};

    let dir = tempfile::tempdir().unwrap();
    let mut room = DropRoom::load_or_init(dir.path()).unwrap();

    let id = uuid::Uuid::new_v4();
    let item = DropItem {
        id,
        from_name: "Desk-A".to_string(),
        text: "cargo test --workspace".to_string(),
        timestamp_ms: 1_700_000_000_000,
        from_local: true,
    };
    assert!(room.insert(item.clone()).unwrap());
    // Duplicate Uuid ignored
    assert!(!room.insert(item.clone()).unwrap());

    // Oversized text rejected
    let too_long = "x".repeat(MAX_DROP_CHARS + 1);
    assert!(
        room.insert(DropItem {
            id: uuid::Uuid::new_v4(),
            from_name: "Desk-A".to_string(),
            text: too_long,
            timestamp_ms: 1_700_000_000_001,
            from_local: true,
        })
        .is_err()
    );

    assert!(room.delete(id).unwrap());
    assert_eq!(room.items(), []);
    // Tombstoned Uuid cannot be re-inserted
    assert!(!room.insert(item).unwrap());

    let reloaded = DropRoom::load_or_init(dir.path()).unwrap();
    assert_eq!(reloaded.items(), []);
}

#[test]
fn activity_timeline_filters_categories_and_caps_len() {
    use konnext_core::activity::{ActivityCategory, ActivityItem, ActivityTimeline};

    let mut timeline = ActivityTimeline::default();
    for i in 0..260 {
        let cat = if i % 2 == 0 {
            ActivityCategory::Clipboard
        } else {
            ActivityCategory::Notifications
        };
        timeline.push(ActivityItem {
            id: uuid::Uuid::new_v4(),
            category: cat,
            title: format!("Event {i}"),
            detail: "detail".to_string(),
            copy_payload: None,
            timestamp_ms: i,
        });
    }
    assert_eq!(timeline.items(ActivityCategory::All).len(), 250);
    assert_eq!(timeline.items(ActivityCategory::Clipboard).len(), 125);
}

#[test]
fn module_registry_persists_backward_compatibly_in_store() {
    use konnext_core::modules::ToggleableModule;

    let dir = tempfile::tempdir().unwrap();
    let legacy_json = serde_json::json!({
        "config": {
            "device_name": "LegacyDesk",
            "theme_preference": "Auto",
            "color_mode": "System",
            "subtle_glass": false,
            "hide_to_tray": true,
            "quic_port": 47900,
            "discovery_port": 47901,
            "receive_dir": dir.path().join("Downloads"),
            "auto_accept_cap_bytes": 2_147_483_648u64
        },
        "peers": []
    });
    std::fs::write(
        dir.path().join("state.json"),
        serde_json::to_vec_pretty(&legacy_json).unwrap(),
    )
    .unwrap();

    let mut store = CoreStore::load_or_init(dir.path()).unwrap();
    assert!(store.config.auto_check_updates);
    assert!(store.config.disabled_modules.is_empty());

    store.config.disabled_modules.insert(ToggleableModule::Drop);
    store.save().unwrap();

    let reloaded = CoreStore::load_or_init(dir.path()).unwrap();
    assert!(
        reloaded
            .config
            .disabled_modules
            .contains(&ToggleableModule::Drop)
    );
}

#[tokio::test]
async fn two_engines_sync_notifications_and_drop_entries_over_real_loopback_quic() {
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

    alice
        .send(EngineCommand::SendNotification {
            app_name: "GitHub".to_string(),
            title: "Login verification".to_string(),
            body: "Your verification code is 918273.".to_string(),
        })
        .unwrap();
    let notif = wait_for(&mut bob_rx, |ev| match ev {
        EngineEvent::NotificationReceived(n) => Some(n),
        _ => None,
    })
    .await;
    assert_eq!(notif.from_peer, alice_snap.identity_fp);
    assert_eq!(notif.otp.as_deref(), Some("918273"));

    alice
        .send(EngineCommand::SendDropText {
            target_peer: Some(bob_snap.identity_fp),
            text: "Shared note from Alice".to_string(),
        })
        .unwrap();
    let items = wait_for(&mut bob_rx, |ev| match ev {
        EngineEvent::DropUpdated(list) if !list.is_empty() => Some(list),
        _ => None,
    })
    .await;
    assert_eq!(items[0].text, "Shared note from Alice");

    let _ = alice.send(EngineCommand::Shutdown);
    let _ = bob.send(EngineCommand::Shutdown);
}
