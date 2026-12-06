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
    tokio::time::timeout(Duration::from_secs(25), async {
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

    let cmd = if cfg!(windows) {
        b"echo ENGINE_PTY_REAL_O^K\r\n".to_vec()
    } else {
        b"echo ENGINE_PTY_REAL_O''K\r".to_vec()
    };
    client
        .send(EngineCommand::TerminalInput {
            session_id,
            bytes: cmd,
        })
        .expect("send pty command");
    let () = recv_until(client_rx, |ev| match ev {
        EngineEvent::TerminalUpdated { client: tc, .. } => {
            let s = tc.session(session_id)?;
            s.grid
                .text_lines()
                .iter()
                .any(|line| line.contains("ENGINE_PTY_REAL_OK"))
                .then_some(())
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

#[tokio::test(flavor = "multi_thread")]
async fn engine_drive_sync_peer_transfers_edits_conflicts_and_enforces_files_acl() {
    let alice_dir = TempDir::new().expect("alice dir");
    let bob_dir = TempDir::new().expect("bob dir");
    let (alice, mut alice_rx, alice_snap) =
        KonnextEngine::spawn(alice_dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn alice");
    let (bob, mut bob_rx, bob_snap) = KonnextEngine::spawn(bob_dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn bob");

    pair_and_connect_engines(
        &bob,
        &mut bob_rx,
        &bob_snap,
        &alice,
        &mut alice_rx,
        &alice_snap,
        CapabilitySet::default_desk(),
    )
    .await;

    let alice_shared = alice_dir.path().join("shared");
    let bob_shared = bob_dir.path().join("shared");
    std::fs::create_dir_all(&alice_shared).expect("mkdir alice shared");
    std::fs::create_dir_all(&bob_shared).expect("mkdir bob shared");
    std::fs::write(alice_shared.join("alice_only.txt"), b"from alice").expect("write alice_only");
    std::fs::write(alice_shared.join("conflict.txt"), b"alice-version").expect("write conflict a");
    std::fs::write(bob_shared.join("bob_only.txt"), b"from bob").expect("write bob_only");
    std::fs::write(bob_shared.join("conflict.txt"), b"bob-version-longer")
        .expect("write conflict b");

    alice
        .send(EngineCommand::DriveAddFolder {
            path: alice_shared.clone(),
            name: "Shared".to_string(),
            read_only: false,
        })
        .expect("alice add folder");
    let folder_id = recv_until(&mut alice_rx, |ev| match ev {
        EngineEvent::DriveStateUpdated { folders, .. } if folders.len() == 1 => {
            Some(folders[0].folder_id)
        }
        _ => None,
    })
    .await;

    bob.send(EngineCommand::DriveMirrorFolder {
        meta: konnext_proto::drive::DriveFolderMeta {
            folder_id,
            name: "Shared".to_string(),
            read_only: false,
        },
        path: bob_shared.clone(),
    })
    .expect("bob mirror folder");
    let () = recv_until(&mut bob_rx, |ev| match ev {
        EngineEvent::DriveStateUpdated { folders, .. } if folders.len() == 1 => Some(()),
        _ => None,
    })
    .await;

    verify_drive_sync_and_acl(
        &alice,
        &mut alice_rx,
        &alice_snap,
        &bob,
        &mut bob_rx,
        &bob_snap,
        &alice_shared,
        &bob_shared,
    )
    .await;

    let _ = alice.send(EngineCommand::Shutdown);
    let _ = bob.send(EngineCommand::Shutdown);
}

#[allow(clippy::too_many_arguments)]
async fn verify_drive_sync_and_acl(
    alice: &EngineHandle,
    alice_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    alice_snap: &EngineSnapshot,
    bob: &EngineHandle,
    bob_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    bob_snap: &EngineSnapshot,
    alice_shared: &std::path::Path,
    bob_shared: &std::path::Path,
) {
    alice
        .send(EngineCommand::DriveSyncPeer {
            peer_fp: bob_snap.identity_fp,
        })
        .expect("trigger drive sync");

    let () = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if alice_shared.join("bob_only.txt").exists()
                && bob_shared.join("alice_only.txt").exists()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("two-way DriveSyncPeer must exchange files on disk");

    assert_eq!(
        std::fs::read(alice_shared.join("bob_only.txt")).expect("read bob_only"),
        b"from bob"
    );
    assert_eq!(
        std::fs::read(bob_shared.join("alice_only.txt")).expect("read alice_only"),
        b"from alice"
    );
    let has_conflict_copy = std::fs::read_dir(alice_shared)
        .expect("readdir alice")
        .chain(std::fs::read_dir(bob_shared).expect("readdir bob"))
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains("(conflict from "));
    assert!(has_conflict_copy, "conflict copy must be preserved");

    // Revoking Capability::Files must block DriveSyncPeer.
    bob.send(EngineCommand::UpdatePeerCaps {
        peer_fp: alice_snap.identity_fp,
        caps: CapabilitySet::empty(),
    })
    .expect("revoke files on bob");
    let () = recv_until(bob_rx, |ev| match ev {
        EngineEvent::PeersUpdated(_) => Some(()),
        _ => None,
    })
    .await;
    std::fs::write(alice_shared.join("blocked.txt"), b"no-files-cap").expect("write blocked");
    alice
        .send(EngineCommand::DriveSyncPeer {
            peer_fp: bob_snap.identity_fp,
        })
        .expect("sync after files revoked");
    let _ = recv_until(alice_rx, |ev| match ev {
        EngineEvent::Error(e) => Some(e.clone()),
        _ => None,
    })
    .await;
    assert!(!bob_shared.join("blocked.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn camera_request_remote_registers_inbound_and_delivers_verified_frame_over_quic() {
    let viewer_dir = TempDir::new().expect("viewer dir");
    let (viewer, mut viewer_rx, viewer_snap) =
        KonnextEngine::spawn(viewer_dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn viewer");

    let remote_id = std::sync::Arc::new(
        konnext_proto::identity::DeviceIdentity::generate("RawHost").expect("host id"),
    );
    let remote_fp = remote_id.fingerprint();
    let remote_pins = std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashSet::new()));
    let remote_endpoint = konnext_net::quic::KonnextEndpoint::bind(
        std::sync::Arc::clone(&remote_id),
        "127.0.0.1:0".parse().expect("addr"),
        std::sync::Arc::clone(&remote_pins),
        konnext_net::quic::LocalDeviceMeta {
            device_name: "RawHost".to_string(),
            os: konnext_proto::message::PeerOs::Linux,
        },
        false,
    )
    .expect("bind host ep");

    let mut caps = CapabilitySet::default_desk();
    caps.grant(Capability::Camera);
    viewer
        .send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start pairing");
    let sas = recv_until(&mut viewer_rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    let paired_fp = remote_endpoint
        .pair_with(viewer_snap.quic_addr, sas, caps)
        .await
        .expect("pair raw host");
    assert_eq!(paired_fp, viewer_snap.identity_fp);
    let () = recv_until(&mut viewer_rx, |ev| match ev {
        EngineEvent::PeerPaired(_) => Some(()),
        _ => None,
    })
    .await;

    let remote_sess = remote_endpoint
        .connect_pinned(viewer_snap.quic_addr)
        .await
        .expect("connect raw host");
    let () = recv_until(&mut viewer_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == remote_fp => Some(()),
        _ => None,
    })
    .await;

    verify_camera_frame_and_revocation(&viewer, &mut viewer_rx, remote_fp, &remote_sess).await;

    let _ = viewer.send(EngineCommand::Shutdown);
}

async fn verify_camera_frame_and_revocation(
    viewer: &EngineHandle,
    viewer_rx: &mut mpsc::UnboundedReceiver<EngineEvent>,
    remote_fp: konnext_proto::identity::CertFingerprint,
    remote_sess: &konnext_net::quic::QuicPeerSession,
) {
    use konnext_proto::transport::PeerTransport as _;

    let stream_id = uuid::Uuid::new_v4();
    let control = konnext_proto::media::CameraStreamControl {
        stream_id,
        device_id: "cam0".to_string(),
        enabled: true,
        width: 4,
        height: 2,
        fps: 15,
        format: konnext_proto::screen::FrameFormat::Rgba8,
    };
    viewer
        .send(EngineCommand::CameraRequestRemote {
            peer_fp: remote_fp,
            control,
        })
        .expect("request remote camera");

    let received_ctrl = remote_sess.recv_control().await.expect("recv camera ctrl");
    assert!(matches!(
        received_ctrl,
        konnext_proto::message::Envelope::CameraControl(c) if c.stream_id == stream_id
    ));

    let raw = konnext_platform::camera_gamepad::RawFrame {
        pixel: konnext_platform::camera_gamepad::PixelFormat::Yuyv,
        width: 4,
        height: 2,
        stride: 8,
        sequence: 1,
        data: vec![128; 16],
    };
    let (meta, payload) = raw.into_wire(stream_id, 1).expect("into_wire");
    assert_eq!(meta.format, konnext_proto::screen::FrameFormat::Rgba8);
    assert_eq!(payload.len(), 32);
    konnext_core::av_pty::send_camera_frame(remote_sess, &meta, &payload)
        .await
        .expect("send camera frame");

    let got_len = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(ev) = viewer_rx.recv().await {
            if let EngineEvent::CameraFrameReceived {
                meta: m,
                payload: p,
            } = ev
                && m.stream_id == stream_id
            {
                return p.len();
            }
        }
        panic!("viewer channel closed");
    })
    .await
    .expect("CameraRequestRemote must register inbound stream so CameraFrameReceived fires");
    assert_eq!(got_len, 32);

    viewer
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: remote_fp,
            caps: CapabilitySet::empty(),
        })
        .expect("revoke caps");
    let revoked_env = remote_sess.recv_control().await.expect("recv cap update");
    assert!(matches!(
        revoked_env,
        konnext_proto::message::Envelope::CapabilityUpdate { granted_to_peer }
            if !granted_to_peer.contains(Capability::Camera)
                && !granted_to_peer.contains(Capability::Screen)
                && !granted_to_peer.contains(Capability::Audio)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn pinned_accept_survives_concurrent_commands_without_cancellation() {
    let host_dir = TempDir::new().expect("host dir");
    let client_dir = TempDir::new().expect("client dir");
    let (host, mut host_rx, host_snap) =
        KonnextEngine::spawn(host_dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn host");
    let (client, mut client_rx, client_snap) =
        KonnextEngine::spawn(client_dir.path().to_path_buf(), Some(0))
            .await
            .expect("spawn client");

    host.send(EngineCommand::StartPairingHost {
        granted_caps: CapabilitySet::default_desk(),
    })
    .expect("start host pairing");
    let sas = recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    client
        .send(EngineCommand::PairWithPeer {
            addr: host_snap.quic_addr,
            sas_code: sas,
            requested_caps: CapabilitySet::default_desk(),
        })
        .expect("pair with host");
    let () = recv_until(&mut client_rx, |ev| match ev {
        EngineEvent::PeerPaired(_) => Some(()),
        _ => None,
    })
    .await;
    let () = recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::PeerPaired(_) => Some(()),
        _ => None,
    })
    .await;

    // Hammer the host command channel while connecting so an unpinned
    // `accept_pinned_session()` inside `tokio::select!` would be cancelled mid-TLS.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = std::sync::Arc::clone(&stop);
    let host_spam = host.clone();
    let spammer = tokio::spawn(async move {
        let mut toggle = false;
        while !stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
            toggle = !toggle;
            if host_spam
                .send(EngineCommand::SetAllowIncomingTerminal(toggle))
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
    });

    for _ in 0..5 {
        client
            .send(EngineCommand::ConnectPeer {
                peer_fp: host_snap.identity_fp,
                addr: host_snap.quic_addr,
            })
            .expect("connect peer");
        let () = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match client_rx.recv().await {
                    Some(EngineEvent::SessionConnected(fp)) if fp == host_snap.identity_fp => {
                        break;
                    }
                    Some(EngineEvent::Error(err)) => {
                        panic!("connect failed under concurrent host commands: {err}");
                    }
                    Some(_) => {}
                    None => panic!("client channel closed"),
                }
            }
        })
        .await
        .expect("client SessionConnected must not stall or cancel");
        let () = recv_until(&mut host_rx, |ev| match ev {
            EngineEvent::SessionConnected(fp) if *fp == client_snap.identity_fp => Some(()),
            _ => None,
        })
        .await;
        client
            .send(EngineCommand::DisconnectPeer {
                peer_fp: host_snap.identity_fp,
            })
            .expect("disconnect peer");
        let () = recv_until(&mut client_rx, |ev| match ev {
            EngineEvent::SessionDisconnected(fp) if *fp == host_snap.identity_fp => Some(()),
            _ => None,
        })
        .await;
    }

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = spammer.await;
    let _ = client.send(EngineCommand::Shutdown);
    let _ = host.send(EngineCommand::Shutdown);
}
