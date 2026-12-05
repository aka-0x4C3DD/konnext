use std::time::Duration;

use konnext_core::clipboard::encode_rgba_to_png;
use konnext_core::debug_diag::EngineAvailability;
use konnext_core::engine::{
    EngineCommand, EngineEvent, EngineHandle, EngineSnapshot, KonnextEngine,
};
use konnext_desktop::app::{update_app, view_root};
use konnext_desktop::cli_send::{SendIpcRequest, SendIpcServer, send_over_ipc};
use konnext_desktop::state::{KonnextApp, Message, Page};
use konnext_desktop::views::debug::DebugMsg;
use konnext_desktop::views::mirroring::MirroringMsg;
use konnext_desktop::views::terminal::TerminalMsg;
use konnext_platform::theme::{ColorMode, DesktopStyle, DetectedTheme};
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

fn dark_gnome() -> DetectedTheme {
    DetectedTheme {
        style: DesktopStyle::GnomeAdwaita,
        mode: ColorMode::Dark,
        accent: None,
    }
}

fn build_app(
    engine: EngineHandle,
    ev_rx: UnboundedReceiver<EngineEvent>,
    snap: EngineSnapshot,
) -> KonnextApp {
    KonnextApp::from_bootstrap(engine, ev_rx, None, None, false, dark_gnome(), snap)
}

async fn pump_until<T>(
    app: &mut KonnextApp,
    stage: &str,
    mut pred: impl FnMut(&KonnextApp) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        let _ = update_app(app, Message::EngineTick);
        if let Some(val) = pred(app) {
            return val;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "timed out pumping KonnextApp at '{stage}' (peers={}, connected={}, staged={}, transfers={}, banner={:?})",
        app.peers.len(),
        app.connected.len(),
        app.shelf.staged.len(),
        app.transfers.len(),
        app.banner
    );
}

async fn recv_engine_until<T>(
    rx: &mut UnboundedReceiver<EngineEvent>,
    stage: &str,
    mut pred: impl FnMut(&EngineEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Some(val) = pred(&ev) {
            return val;
        }
    }
    panic!("timed out waiting for peer EngineEvent at '{stage}'");
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_send_ipc_delivers_file_offer_when_connected_and_stages_when_offline() {
    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let (alice_engine, alice_rx, alice_snap) =
        KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
            .await
            .expect("spawn alice");
    let (bob_engine, mut bob_rx, bob_snap) =
        KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
            .await
            .expect("spawn bob");

    let send_ipc = SendIpcServer::bind(dir_a.path()).expect("bind send ipc");
    let mut alice_app = build_app(alice_engine.clone(), alice_rx, alice_snap);
    alice_app.send_ipc = Some(send_ipc);

    // 1. Offline --send stages on File Shelf.
    let offline_file = dir_a.path().join("offline.txt");
    std::fs::write(&offline_file, b"offline payload").expect("write offline");
    send_over_ipc(
        dir_a.path(),
        &SendIpcRequest::new(None, vec![offline_file.clone()]),
    )
    .await
    .expect("send offline ipc");
    pump_until(&mut alice_app, "offline --send shelf staging", |app| {
        (!app.shelf.staged.is_empty()).then_some(())
    })
    .await;
    assert_eq!(alice_app.page, Page::Files);
    assert_eq!(alice_app.shelf.staged.len(), 1);

    // 2. Pair and connect Alice <-> Bob, then --send triggers real FileOffer over QUIC.
    bob_engine
        .send(EngineCommand::StartPairingHost {
            granted_caps: CapabilitySet::default_desk(),
        })
        .expect("bob host pairing");
    let sas = recv_engine_until(&mut bob_rx, "cli_send pairing host ready", |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    alice_engine
        .send(EngineCommand::PairWithPeer {
            addr: bob_snap.quic_addr,
            sas_code: sas,
            requested_caps: CapabilitySet::default_desk(),
        })
        .expect("alice pair");
    pump_until(&mut alice_app, "cli_send alice paired", |app| {
        (!app.peers.is_empty()).then_some(())
    })
    .await;
    recv_engine_until(&mut bob_rx, "cli_send bob paired", |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    alice_engine
        .send(EngineCommand::ConnectPeer {
            peer_fp: bob_snap.identity_fp,
            addr: bob_snap.quic_addr,
        })
        .expect("alice connect");
    pump_until(&mut alice_app, "cli_send alice connected", |app| {
        app.connected.contains(&bob_snap.identity_fp).then_some(())
    })
    .await;
    recv_engine_until(&mut bob_rx, "cli_send bob connected", |ev| {
        matches!(ev, EngineEvent::SessionConnected(_)).then_some(())
    })
    .await;

    let live_file = dir_a.path().join("live_offer.bin");
    std::fs::write(&live_file, b"live file offer bytes").expect("write live");
    send_over_ipc(
        dir_a.path(),
        &SendIpcRequest::new(Some(bob_snap.identity_fp), vec![live_file]),
    )
    .await
    .expect("send live ipc");
    pump_until(&mut alice_app, "live --send outgoing transfer", |app| {
        (!app.transfers.is_empty()).then_some(())
    })
    .await;

    let offer = recv_engine_until(&mut bob_rx, "bob incoming file offer", |ev| match ev {
        EngineEvent::IncomingFileOffer(o) => Some(o.clone()),
        _ => None,
    })
    .await;
    assert_eq!(offer.files.len(), 1);
    assert_eq!(offer.files[0].relative_path, "live_offer.bin");

    let _ = alice_engine.send(EngineCommand::Shutdown);
    let _ = bob_engine.send(EngineCommand::Shutdown);
}

async fn verify_local_hooks_ssh_mirroring_and_debug(alice_app: &mut KonnextApp) {
    assert!(alice_app.local_battery.is_some());

    let _ = update_app(alice_app, Message::ToggleSendContextHook(true));
    assert!(alice_app.shell_hook_status.enabled);
    assert!(alice_app.config.send_context_hook_enabled);
    let _ = update_app(alice_app, Message::ToggleSendContextHook(false));
    assert!(!alice_app.shell_hook_status.enabled);

    let _ = update_app(
        alice_app,
        Message::Terminal(TerminalMsg::SshBindAddressChanged("127.0.0.1".into())),
    );
    let _ = update_app(
        alice_app,
        Message::Terminal(TerminalMsg::SshPortChanged("2222".into())),
    );
    let _ = update_app(alice_app, Message::Terminal(TerminalMsg::InstallSshConfig));
    assert!(alice_app.phase2.terminal.ssh_installed);
    let _ = update_app(alice_app, Message::Terminal(TerminalMsg::RemoveSshConfig));
    assert!(!alice_app.phase2.terminal.ssh_installed);

    let _ = update_app(
        alice_app,
        Message::Mirroring(MirroringMsg::ToggleStylusEraser(true)),
    );
    let _ = update_app(
        alice_app,
        Message::Mirroring(MirroringMsg::ToggleStylusBarrel(true)),
    );
    assert!(alice_app.phase2.mirroring.stylus_eraser);
    assert!(alice_app.phase2.mirroring.stylus_barrel);

    alice_app.phase2.debug.engines.ble_gatt = EngineAvailability::Standby;
    alice_app.phase2.debug.engines.wifi_direct =
        EngineAvailability::Unavailable("no P2P iface".into());
    for page in [
        Page::Overview,
        Page::Connection,
        Page::Debug,
        Page::Mirroring,
        Page::CameraController,
    ] {
        alice_app.page = page;
        let _ = view_root(alice_app);
    }
    let _ = update_app(alice_app, Message::Debug(DebugMsg::RefreshDiagnostics));
    pump_until(alice_app, "debug refresh diagnostics", |app| {
        matches!(
            app.phase2.debug.engines.ble_gatt,
            EngineAvailability::Active
                | EngineAvailability::Standby
                | EngineAvailability::Unavailable(_)
        )
        .then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_shell_hooks_ssh_power_battery_stylus_and_debug_integrate() {
    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let (alice_engine, alice_rx, alice_snap) =
        KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
            .await
            .expect("spawn alice");
    let (bob_engine, mut bob_rx, bob_snap) =
        KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
            .await
            .expect("spawn bob");

    let mut alice_app = build_app(alice_engine.clone(), alice_rx, alice_snap);
    verify_local_hooks_ssh_mirroring_and_debug(&mut alice_app).await;

    bob_engine
        .send(EngineCommand::StartPairingHost {
            granted_caps: CapabilitySet::default_desk(),
        })
        .expect("bob host");
    let sas = recv_engine_until(&mut bob_rx, "hooks pairing host ready", |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    alice_engine
        .send(EngineCommand::PairWithPeer {
            addr: bob_snap.quic_addr,
            sas_code: sas,
            requested_caps: CapabilitySet::default_desk(),
        })
        .expect("pair");
    pump_until(&mut alice_app, "hooks alice paired", |app| {
        (!app.peers.is_empty()).then_some(())
    })
    .await;
    recv_engine_until(&mut bob_rx, "hooks bob paired", |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    let _ = update_app(
        &mut alice_app,
        Message::TogglePeerCap(bob_snap.identity_fp, Capability::Power, true),
    );
    assert!(alice_app.peers.iter().any(
        |p| p.fingerprint == bob_snap.identity_fp && p.granted_caps.contains(Capability::Power)
    ));

    alice_engine
        .send(EngineCommand::ConnectPeer {
            peer_fp: bob_snap.identity_fp,
            addr: bob_snap.quic_addr,
        })
        .expect("connect");
    pump_until(&mut alice_app, "hooks alice connected", |app| {
        app.connected.contains(&bob_snap.identity_fp).then_some(())
    })
    .await;
    recv_engine_until(&mut bob_rx, "hooks bob battery updated", |ev| match ev {
        EngineEvent::PeerBatteryUpdated { peer_fp, .. } if *peer_fp == alice_app.identity_fp => {
            Some(())
        }
        _ => None,
    })
    .await;

    let png = encode_rgba_to_png(4, 4, &[180u8; 64]).expect("encode png");
    alice_engine
        .send(EngineCommand::SendClipboardPng { png_bytes: png })
        .expect("send clip png");
    recv_engine_until(&mut bob_rx, "hooks bob clipboard png", |ev| match ev {
        EngineEvent::ClipboardUpdated(entry) if entry.image_png.is_some() => Some(()),
        _ => None,
    })
    .await;

    let _ = alice_engine.send(EngineCommand::Shutdown);
    let _ = bob_engine.send(EngineCommand::Shutdown);
}
