use std::time::Duration;

use konnext_core::av_pty::SessionState;
use konnext_core::engine::{
    EngineCommand, EngineEvent, EngineHandle, EngineSnapshot, KonnextEngine,
};
use konnext_core::store::CoreStore;
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use tokio::sync::mpsc;

async fn recv_until<T>(
    rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    mut pred: impl FnMut(&EngineEvent) -> Option<T>,
) -> T {
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = rx.recv().await {
            if let Some(val) = pred(&ev) {
                return val;
            }
        }
        panic!("engine event channel closed unexpectedly");
    })
    .await
    .expect("timed out waiting for expected EngineEvent")
}

async fn pair_and_connect_engines(
    host: &EngineHandle,
    host_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    host_snap: &EngineSnapshot,
    client: &EngineHandle,
    client_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    client_snap: &EngineSnapshot,
    caps: CapabilitySet,
) {
    host.send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start host pairing");
    let sas = recv_until(host_rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;

    client
        .send(EngineCommand::PairWithPeer {
            addr: host_snap.quic_addr,
            sas_code: sas,
            requested_caps: caps,
        })
        .expect("pair with host");

    let paired_host = recv_until(client_rx, |ev| match ev {
        EngineEvent::PeerPaired(p) => Some(p.clone()),
        _ => None,
    })
    .await;
    let _ = recv_until(host_rx, |ev| match ev {
        EngineEvent::PeerPaired(p) => Some(p.fingerprint),
        _ => None,
    })
    .await;

    client
        .send(EngineCommand::ConnectPeer {
            peer_fp: paired_host.fingerprint,
            addr: host_snap.quic_addr,
        })
        .expect("connect to host");
    let () = recv_until(client_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == host_snap.identity_fp => Some(()),
        _ => None,
    })
    .await;
    let () = recv_until(host_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == client_snap.identity_fp => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn app_config_and_snapshot_default_incoming_terminal_off_and_persist_toggle() {
    let dir = TempDir::new().expect("temp dir");
    let (handle, mut rx, snap) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");

    assert!(!snap.allow_incoming_terminal);
    assert!(!snap.config.allow_incoming_terminal.is_enabled());
    assert_eq!(snap.drive_folders.len(), 0);
    assert_eq!(snap.drive_conflicts.len(), 0);

    handle
        .send(EngineCommand::SetAllowIncomingTerminal(true))
        .expect("set allow incoming terminal");

    let allowed = recv_until(&mut rx, |ev| match ev {
        EngineEvent::TerminalUpdated { allow_incoming, .. } => Some(*allow_incoming),
        _ => None,
    })
    .await;
    assert!(allowed);

    let reloaded = CoreStore::load_or_init(dir.path()).expect("reload store");
    assert!(reloaded.config.allow_incoming_terminal.is_enabled());

    let _ = handle.send(EngineCommand::Shutdown);
}

#[tokio::test]
async fn engine_terminal_enforces_acls_and_executes_real_pty_over_loopback_quic() {
    let host_dir = TempDir::new().expect("host temp dir");
    let client_dir = TempDir::new().expect("client temp dir");
    let (host, mut host_rx, host_snap) =
        KonnextEngine::spawn(host_dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn host");
    let (client, mut client_rx, client_snap) =
        KonnextEngine::spawn(client_dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn client");

    let default_caps = CapabilitySet::default_desk();
    assert!(!default_caps.contains(Capability::Terminal));
    pair_and_connect_engines(
        &host,
        &mut host_rx,
        &host_snap,
        &client,
        &mut client_rx,
        &client_snap,
        default_caps,
    )
    .await;

    // 1. Denied without Capability::Terminal.
    client
        .send(EngineCommand::TerminalOpen {
            peer_fp: host_snap.identity_fp,
            cols: 80,
            rows: 24,
        })
        .expect("open without cap");
    let () = recv_until(&mut client_rx, |ev| match ev {
        EngineEvent::TerminalUpdated { client: tc, .. } => tc
            .sessions()
            .find_map(|(_, s)| matches!(s.state, SessionState::Denied(_)).then_some(())),
        _ => None,
    })
    .await;

    // 2. Grant Capability::Terminal while host allow_incoming_terminal stays false -> still denied!
    let mut caps_with_term = default_caps;
    caps_with_term.grant(Capability::Terminal);
    host.send(EngineCommand::UpdatePeerCaps {
        peer_fp: client_snap.identity_fp,
        caps: caps_with_term,
    })
    .expect("grant terminal cap");
    let () = recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::PeersUpdated(_) => Some(()),
        _ => None,
    })
    .await;

    client
        .send(EngineCommand::TerminalOpen {
            peer_fp: host_snap.identity_fp,
            cols: 80,
            rows: 24,
        })
        .expect("open while host toggle off");
    let denied_count = recv_until(&mut client_rx, |ev| match ev {
        EngineEvent::TerminalUpdated { client: tc, .. } => {
            let count = tc
                .sessions()
                .filter(|(_, s)| matches!(s.state, SessionState::Denied(_)))
                .count();
            (count >= 2).then_some(count)
        }
        _ => None,
    })
    .await;
    assert_eq!(denied_count, 2);

    // 3. Enable host allow_incoming_terminal -> real login shell runs and echoes output!
    verify_allowed_pty_echo(&host, &mut host_rx, &host_snap, &client, &mut client_rx).await;

    let _ = client.send(EngineCommand::Shutdown);
    let _ = host.send(EngineCommand::Shutdown);
}

async fn verify_allowed_pty_echo(
    host: &EngineHandle,
    host_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    host_snap: &EngineSnapshot,
    client: &EngineHandle,
    client_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
) {
    host.send(EngineCommand::SetAllowIncomingTerminal(true))
        .expect("enable incoming terminal");
    let () = recv_until(host_rx, |ev| match ev {
        EngineEvent::TerminalUpdated {
            allow_incoming: true,
            ..
        } => Some(()),
        _ => None,
    })
    .await;

    client
        .send(EngineCommand::TerminalOpen {
            peer_fp: host_snap.identity_fp,
            cols: 80,
            rows: 24,
        })
        .expect("open terminal when allowed");
    let session_id = recv_until(client_rx, |ev| match ev {
        EngineEvent::TerminalUpdated { client: tc, .. } => tc
            .sessions()
            .find_map(|(id, s)| (s.state == SessionState::Open).then_some(id)),
        _ => None,
    })
    .await;

    client
        .send(EngineCommand::TerminalInput {
            session_id,
            bytes: b"echo ENGINE_PTY_REAL_OK\r".to_vec(),
        })
        .expect("send pty command");
    let () = recv_until(client_rx, |ev| match ev {
        EngineEvent::TerminalUpdated { client: tc, .. } => {
            let s = tc.session(session_id)?;
            let rendered: String = s
                .grid
                .screen()
                .iter()
                .map(|row| row.iter().map(|c| c.ch).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            rendered.contains("ENGINE_PTY_REAL_OK").then_some(())
        }
        _ => None,
    })
    .await;
    client
        .send(EngineCommand::TerminalClose { session_id })
        .expect("close pty");
}

#[tokio::test]
async fn engine_drive_crud_updates_shared_folders_and_read_only_state() {
    let dir = TempDir::new().expect("temp dir");
    let (engine, mut rx, _) = KonnextEngine::spawn(dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");

    let shared_dir = dir.path().join("shared_docs");
    std::fs::create_dir_all(&shared_dir).expect("mkdir shared_docs");
    std::fs::write(shared_dir.join("hello.txt"), b"konnext drive").expect("write hello.txt");

    engine
        .send(EngineCommand::DriveAddFolder {
            path: shared_dir,
            name: "Docs".to_string(),
            read_only: false,
        })
        .expect("add drive folder");
    let folder_id = recv_until(&mut rx, |ev| match ev {
        EngineEvent::DriveStateUpdated { folders, .. } if folders.len() == 1 => {
            Some(folders[0].folder_id)
        }
        _ => None,
    })
    .await;

    engine
        .send(EngineCommand::DriveSetReadOnly {
            folder_id,
            read_only: true,
        })
        .expect("set drive read_only");
    let is_ro = recv_until(&mut rx, |ev| match ev {
        EngineEvent::DriveStateUpdated { folders, .. }
            if folders.first().is_some_and(|f| f.read_only) =>
        {
            Some(true)
        }
        _ => None,
    })
    .await;
    assert!(is_ro);

    engine
        .send(EngineCommand::DriveRemoveFolder { folder_id })
        .expect("remove drive folder");
    let empty = recv_until(&mut rx, |ev| match ev {
        EngineEvent::DriveStateUpdated { folders, .. } if folders.is_empty() => Some(true),
        _ => None,
    })
    .await;
    assert!(empty);

    let _ = engine.send(EngineCommand::Shutdown);
}
