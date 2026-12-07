#![allow(clippy::similar_names)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use konnext_core::engine::{
    EngineCommand, EngineEvent, EngineHandle, EngineSnapshot, KonnextEngine,
};
use konnext_core::rezume::ReZumeCoordinator;
use konnext_net::smb_server::{
    SMB2_CMD_NEGOTIATE, STATUS_SUCCESS, encode_netbios_smb2_frame, read_netbios_smb2_frame,
    write_netbios_smb2_frame,
};
use konnext_proto::identity::CertFingerprint;
use konnext_proto::message::ScreenEdge;
use konnext_proto::phase4::{BiometricModality, MeshScreenPlacement, ReZumeKind};
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

async fn recv_until<T>(
    rx: &mut UnboundedReceiver<EngineEvent>,
    mut pred: impl FnMut(&EngineEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Some(val) = pred(&ev) {
            return val;
        }
    }
    panic!("timed out waiting for expected EngineEvent");
}

async fn pair_and_connect_pair(
    a_handle: &EngineHandle,
    a_rx: &mut UnboundedReceiver<EngineEvent>,
    a_snap: &EngineSnapshot,
    b_handle: &EngineHandle,
    b_rx: &mut UnboundedReceiver<EngineEvent>,
    b_snap: &EngineSnapshot,
    caps: CapabilitySet,
) {
    b_handle
        .send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start pairing host");
    let sas = recv_until(b_rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    a_handle
        .send(EngineCommand::PairWithPeer {
            addr: b_snap.quic_addr,
            sas_code: sas,
            requested_caps: caps,
        })
        .expect("pair with peer");
    recv_until(a_rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(peer) if peer.fingerprint == b_snap.identity_fp)
            .then_some(())
    })
    .await;
    recv_until(b_rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(peer) if peer.fingerprint == a_snap.identity_fp)
            .then_some(())
    })
    .await;

    a_handle
        .send(EngineCommand::ConnectPeer {
            peer_fp: b_snap.identity_fp,
            addr: b_snap.quic_addr,
        })
        .expect("connect peer");
    recv_until(a_rx, |ev| {
        matches!(ev, EngineEvent::SessionConnected(fp) if *fp == b_snap.identity_fp).then_some(())
    })
    .await;
    recv_until(b_rx, |ev| {
        matches!(ev, EngineEvent::SessionConnected(fp) if *fp == a_snap.identity_fp).then_some(())
    })
    .await;
}

async fn assert_tcp_eventually_refused(addr: SocketAddr) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match TcpStream::connect(addr).await {
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
                ) =>
            {
                return;
            }
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "TCP listener on {addr} did not finish closing after shutdown/revocation"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok(stream) => {
                drop(stream);
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "TCP listener on {addr} remained open after shutdown/revocation"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(err) => panic!("unexpected TCP connect error probing {addr}: {err}"),
        }
    }
}

fn build_smb2_negotiate_frame() -> Vec<u8> {
    let mut hdr = [0u8; 64];
    hdr[0..4].copy_from_slice(b"\xFESMB");
    hdr[4..6].copy_from_slice(&64u16.to_le_bytes());
    hdr[12..14].copy_from_slice(&SMB2_CMD_NEGOTIATE.to_le_bytes());
    hdr[14..16].copy_from_slice(&1u16.to_le_bytes());
    hdr[24..32].copy_from_slice(&1u64.to_le_bytes());

    let mut body = Vec::new();
    body.extend_from_slice(&36u16.to_le_bytes());
    body.extend_from_slice(&2u16.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&[0x11u8; 16]);
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&0x0210u16.to_le_bytes());
    body.extend_from_slice(&0x0300u16.to_le_bytes());

    encode_netbios_smb2_frame(&hdr, &body).expect("encode smb2 negotiate")
}

#[tokio::test]
async fn mesh_loopback_relay_dedup_topology_manager_approval_and_wol_power_gate() {
    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");
    let dir_c = TempDir::new().expect("dir_c");

    let (a_eng, mut a_rx, a_snap) = KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine A");
    let (b_eng, mut b_rx, b_snap) = KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine B");
    let (c_eng, mut c_rx, c_snap) = KonnextEngine::spawn(dir_c.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine C");

    let base_caps = CapabilitySet::default_desk();
    pair_and_connect_pair(
        &a_eng, &mut a_rx, &a_snap, &b_eng, &mut b_rx, &b_snap, base_caps,
    )
    .await;
    pair_and_connect_pair(
        &a_eng, &mut a_rx, &a_snap, &c_eng, &mut c_rx, &c_snap, base_caps,
    )
    .await;
    pair_and_connect_pair(
        &b_eng, &mut b_rx, &b_snap, &c_eng, &mut c_rx, &c_snap, base_caps,
    )
    .await;

    verify_mesh_clipboard_relay_and_dedup(&a_eng, &a_snap, &mut b_rx, &mut c_rx).await;
    verify_mesh_notification_relay_and_dedup(&a_eng, &a_snap, &mut b_rx, &mut c_rx).await;
    let screen_caps =
        verify_mesh_topology_screen_gate(&a_eng, &a_snap, &b_eng, &mut b_rx, &b_snap, base_caps)
            .await;
    verify_mesh_manager_approval_and_wol_power_gate(
        &a_eng,
        &a_snap,
        &b_eng,
        &mut b_rx,
        &b_snap,
        screen_caps,
    )
    .await;

    let _ = a_eng.send(EngineCommand::Shutdown);
    let _ = b_eng.send(EngineCommand::Shutdown);
    let _ = c_eng.send(EngineCommand::Shutdown);
}

async fn verify_mesh_clipboard_relay_and_dedup(
    a_eng: &konnext_core::engine::EngineHandle,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    c_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
) {
    a_eng
        .send(EngineCommand::SendMeshClipboardRelay {
            text: "mesh-pooled-clipboard-v4".into(),
        })
        .expect("send mesh clipboard relay");

    let b_clip = recv_until(b_rx, |ev| match ev {
        EngineEvent::MeshClipboardRelayed { from_peer, relay } => Some((*from_peer, relay.clone())),
        _ => None,
    })
    .await;
    assert_eq!(b_clip.1.origin.origin_fp, a_snap.identity_fp);
    assert_eq!(b_clip.1.text, "mesh-pooled-clipboard-v4");

    let c_clip = recv_until(c_rx, |ev| match ev {
        EngineEvent::MeshClipboardRelayed { from_peer, relay } => Some((*from_peer, relay.clone())),
        _ => None,
    })
    .await;
    assert_eq!(c_clip.1.origin.origin_fp, a_snap.identity_fp);
    assert_eq!(c_clip.1.text, "mesh-pooled-clipboard-v4");

    wait_mesh_dedup_counts(b_rx, c_rx, 1, 1, "clipboard").await;
}

async fn verify_mesh_notification_relay_and_dedup(
    a_eng: &konnext_core::engine::EngineHandle,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    c_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
) {
    let notif_id = Uuid::new_v4();
    a_eng
        .send(EngineCommand::SendMeshNotificationRelay {
            id: notif_id,
            app_name: "KonnextMail".into(),
            title: "Build Ready".into(),
            body: "Artifact verified".into(),
        })
        .expect("send mesh notification relay");

    let b_notif = recv_until(b_rx, |ev| match ev {
        EngineEvent::MeshNotificationRelayed { relay, .. } => Some(relay.clone()),
        _ => None,
    })
    .await;
    assert_eq!(b_notif.id, notif_id);
    assert_eq!(b_notif.origin.origin_fp, a_snap.identity_fp);

    let c_notif = recv_until(c_rx, |ev| match ev {
        EngineEvent::MeshNotificationRelayed { relay, .. } => Some(relay.clone()),
        _ => None,
    })
    .await;
    assert_eq!(c_notif.id, notif_id);

    wait_mesh_dedup_counts(b_rx, c_rx, 2, 2, "notification").await;
}

async fn wait_mesh_dedup_counts(
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    c_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    min_accepted: u64,
    min_suppressed: u64,
    label: &str,
) {
    let mut b_ok = false;
    let mut c_ok = false;
    let mut suppressed_ok = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(b_ok && c_ok && suppressed_ok) {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                panic!(
                    "timed out waiting for mesh {label} dedup (b={b_ok}, c={c_ok}, sup={suppressed_ok})"
                );
            }
            Some(ev) = b_rx.recv() => {
                if let EngineEvent::MeshDedupStatsUpdated { accepted, suppressed } = ev {
                    b_ok |= accepted >= min_accepted;
                    suppressed_ok |= suppressed >= min_suppressed;
                }
            }
            Some(ev) = c_rx.recv() => {
                if let EngineEvent::MeshDedupStatsUpdated { accepted, suppressed } = ev {
                    c_ok |= accepted >= min_accepted;
                    suppressed_ok |= suppressed >= min_suppressed;
                }
            }
        }
    }
}

async fn verify_mesh_topology_screen_gate(
    a_eng: &konnext_core::engine::EngineHandle,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_eng: &konnext_core::engine::EngineHandle,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    b_snap: &konnext_core::engine::EngineSnapshot,
    base_caps: CapabilitySet,
) -> CapabilitySet {
    a_eng
        .send(EngineCommand::UpdateMeshPlacements {
            placements: vec![MeshScreenPlacement {
                peer_fp: a_snap.identity_fp,
                monitor_id: 0,
                label: "NodeA-Primary".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                docked_to_peer_fp: Some(b_snap.identity_fp),
                docked_edge: Some(ScreenEdge::Left),
            }],
        })
        .expect("update placements on A");
    a_eng
        .send(EngineCommand::BroadcastMeshTopology)
        .expect("broadcast topology without Screen cap");

    let denied_topo = recv_until(b_rx, |ev| match ev {
        EngineEvent::Error(msg) if msg.contains("Screen") || msg.contains("capability") => {
            Some(msg.clone())
        }
        _ => None,
    })
    .await;
    assert!(
        denied_topo.contains("Screen") || denied_topo.contains("capability"),
        "expected Screen capability rejection, got: {denied_topo}"
    );

    let mut screen_caps = base_caps;
    screen_caps.grant(Capability::Screen);
    update_peer_caps_and_wait(
        b_eng,
        b_rx,
        a_snap.identity_fp,
        screen_caps,
        true,
        Capability::Screen,
    )
    .await;
    a_eng
        .send(EngineCommand::BroadcastMeshTopology)
        .expect("broadcast topology with Screen cap");

    let applied_topo = recv_until(b_rx, |ev| match ev {
        EngineEvent::MeshTopologyUpdated {
            update, placements, ..
        } => Some((update.clone(), placements.clone())),
        _ => None,
    })
    .await;
    assert_eq!(applied_topo.0.origin_fp, a_snap.identity_fp);
    assert!(
        applied_topo
            .1
            .iter()
            .any(|p| p.peer_fp == a_snap.identity_fp && p.label == "NodeA-Primary")
    );
    screen_caps
}

async fn verify_mesh_manager_approval_and_wol_power_gate(
    a_eng: &konnext_core::engine::EngineHandle,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_eng: &konnext_core::engine::EngineHandle,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    b_snap: &konnext_core::engine::EngineSnapshot,
    screen_caps: CapabilitySet,
) {
    let wol_sink = UdpSocket::bind("127.0.0.1:0").await.expect("bind WoL sink");
    let wol_port = wol_sink.local_addr().expect("wol sink addr").port();
    b_eng
        .send(EngineCommand::SetWolDestinationIp {
            ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        })
        .expect("configure loopback WoL sink");

    a_eng
        .send(EngineCommand::SendWakeOnLan {
            peer_fp: Some(b_snap.identity_fp),
            mac: "02:11:22:33:44:55".into(),
            target_name: "LabBox".into(),
            port: wol_port,
            destination: None,
        })
        .expect("send unapproved WoL");
    recv_until(b_rx, |ev| match ev {
        EngineEvent::Error(msg)
            if msg.contains("Power") || msg.contains("manager") || msg.contains("WakeOnLan") =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    b_eng
        .send(EngineCommand::ApproveMeshManager {
            peer_fp: a_snap.identity_fp,
            cert_der: None,
        })
        .expect("approve A as manager on B");
    let acl_ev = recv_until(b_rx, |ev| match ev {
        EngineEvent::MeshManagerAclUpdated { approved_managers } => Some(approved_managers.clone()),
        _ => None,
    })
    .await;
    assert!(acl_ev.contains(&a_snap.identity_fp));

    a_eng
        .send(EngineCommand::SendMeshManagerApproval {
            to_peer: b_snap.identity_fp,
            target_fp: b_snap.identity_fp,
            approved_caps: CapabilitySet::default_desk(),
            approved: true,
        })
        .expect("send signed manager approval without Power cap");
    recv_until(b_rx, |ev| match ev {
        EngineEvent::Error(msg) if msg.contains("Power") || msg.contains("capability") => Some(()),
        _ => None,
    })
    .await;

    let mut power_caps = screen_caps;
    power_caps.grant(Capability::Power);
    update_peer_caps_and_wait(
        b_eng,
        b_rx,
        a_snap.identity_fp,
        power_caps,
        true,
        Capability::Power,
    )
    .await;

    a_eng
        .send(EngineCommand::SendMeshManagerApproval {
            to_peer: b_snap.identity_fp,
            target_fp: b_snap.identity_fp,
            approved_caps: power_caps,
            approved: true,
        })
        .expect("send signed manager approval with Power cap");
    let verified_approval = recv_until(b_rx, |ev| match ev {
        EngineEvent::MeshManagerApprovalReceived {
            from_peer,
            approval,
        } => Some((*from_peer, approval.clone())),
        _ => None,
    })
    .await;
    assert_eq!(verified_approval.0, a_snap.identity_fp);
    assert!(verified_approval.1.approved);

    dispatch_and_verify_wol_packet(a_eng, a_snap, b_rx, b_snap, &wol_sink, wol_port).await;
}

async fn dispatch_and_verify_wol_packet(
    a_eng: &konnext_core::engine::EngineHandle,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    b_snap: &konnext_core::engine::EngineSnapshot,
    wol_sink: &UdpSocket,
    wol_port: u16,
) {
    a_eng
        .send(EngineCommand::SendWakeOnLan {
            peer_fp: Some(b_snap.identity_fp),
            mac: "02:11:22:33:44:55".into(),
            target_name: "LabBox".into(),
            port: wol_port,
            destination: None,
        })
        .expect("send authorized WoL over QUIC");
    let dispatched = recv_until(b_rx, |ev| match ev {
        EngineEvent::WakeOnLanDispatched {
            from_peer,
            target_name,
            bytes_sent,
        } => Some((*from_peer, target_name.clone(), *bytes_sent)),
        _ => None,
    })
    .await;
    assert_eq!(dispatched.0, Some(a_snap.identity_fp));
    assert_eq!(dispatched.1, "LabBox");
    assert_eq!(dispatched.2, 102);

    let mut pkt = [0u8; 128];
    let (n, _) = tokio::time::timeout(Duration::from_secs(3), wol_sink.recv_from(&mut pkt))
        .await
        .expect("wol UDP timeout")
        .expect("wol UDP recv");
    assert_eq!(n, 102);
    assert_eq!(&pkt[..6], &[0xFF; 6]);
    for chunk in pkt[6..102].as_chunks::<6>().0 {
        assert_eq!(chunk, &[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    }
}

async fn update_peer_caps_and_wait(
    eng: &konnext_core::engine::EngineHandle,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    peer_fp: CertFingerprint,
    caps: CapabilitySet,
    expect_present: bool,
    cap: Capability,
) {
    eng.send(EngineCommand::UpdatePeerCaps { peer_fp, caps })
        .expect("update peer caps");
    recv_until(rx, |ev| match ev {
        EngineEvent::PeersUpdated(peers)
            if peers.iter().any(|p| {
                p.fingerprint == peer_fp && p.granted_caps.contains(cap) == expect_present
            }) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn rezume_live_edit_tls_webdav_handoff_and_capability_gate_e2e() {
    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");
    let share_root = TempDir::new().expect("share_root");
    let docs_dir = share_root.path().join("docs");
    std::fs::create_dir_all(&docs_dir).expect("create docs dir");
    std::fs::write(docs_dir.join("note.md"), b"hello-live-edit-v1").expect("write note.md");

    let (a_eng, mut a_rx, a_snap) = KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
        .await
        .expect("spawn A");
    let (b_eng, mut b_rx, b_snap) = KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
        .await
        .expect("spawn B");

    let caps = CapabilitySet::default_desk();
    pair_and_connect_pair(&a_eng, &mut a_rx, &a_snap, &b_eng, &mut b_rx, &b_snap, caps).await;

    a_eng
        .send(EngineCommand::StartReZumeLiveEditHost {
            peer_fp: Some(b_snap.identity_fp),
            root_dir: share_root.path().to_path_buf(),
            doc_path: "docs/note.md".into(),
            app_name: "Konnext Writer".into(),
            title: "Shared Design Note".into(),
        })
        .expect("start rezume live edit host");

    let started_offer = recv_until(&mut a_rx, |ev| match ev {
        EngineEvent::ReZumeLiveEditStarted { offer } => Some(offer.clone()),
        _ => None,
    })
    .await;
    assert_eq!(started_offer.kind, ReZumeKind::DocumentLiveEdit);
    let dav_port = started_offer
        .live_edit_port
        .expect("live edit TLS-WebDAV port");

    let (from_peer, rx_offer, https_warning) = recv_until(&mut b_rx, |ev| match ev {
        EngineEvent::ReZumeOfferReceived {
            from_peer,
            offer,
            https_warning,
        } => Some((*from_peer, offer.clone(), *https_warning)),
        _ => None,
    })
    .await;
    assert_eq!(from_peer, a_snap.identity_fp);
    assert_eq!(rx_offer.offer_id, started_offer.offer_id);
    assert!(!https_warning);

    let client =
        ReZumeCoordinator::connect_live_edit_client(&rx_offer, IpAddr::V4(Ipv4Addr::LOCALHOST))
            .expect("pinned TLS-WebDAV client");
    let get_res = client.get("/docs/note.md").await.expect("WebDAV GET");
    assert_eq!(get_res.status, 200);
    assert_eq!(get_res.body, b"hello-live-edit-v1");
    let put_res = client
        .put("/docs/note.md", b"edited-over-quic-tls-dav")
        .await
        .expect("WebDAV PUT");
    assert!(matches!(put_res.status, 200 | 201 | 204));
    assert_eq!(
        std::fs::read(docs_dir.join("note.md")).expect("read updated note"),
        b"edited-over-quic-tls-dav"
    );

    b_eng
        .send(EngineCommand::RespondReZumeOffer {
            peer_fp: a_snap.identity_fp,
            offer_id: rx_offer.offer_id,
            accepted: true,
            selected_window_id: None,
            reason: None,
        })
        .expect("accept rezume offer");
    let decision = recv_until(&mut a_rx, |ev| match ev {
        EngineEvent::ReZumeDecisionReceived {
            from_peer,
            decision,
        } => Some((*from_peer, decision.clone())),
        _ => None,
    })
    .await;
    assert_eq!(decision.0, b_snap.identity_fp);
    assert_eq!(decision.1.offer_id, rx_offer.offer_id);
    assert!(decision.1.accepted);

    verify_rezume_files_revocation_teardown(
        &a_eng, &mut a_rx, &a_snap, &b_eng, &b_snap, caps, dav_port,
    )
    .await;
    let _ = a_eng.send(EngineCommand::Shutdown);
    let _ = b_eng.send(EngineCommand::Shutdown);
}

async fn verify_rezume_files_revocation_teardown(
    a_eng: &konnext_core::engine::EngineHandle,
    a_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_eng: &konnext_core::engine::EngineHandle,
    b_snap: &konnext_core::engine::EngineSnapshot,
    caps: CapabilitySet,
    dav_port: u16,
) {
    let mut no_files = caps;
    no_files.revoke(Capability::Files);
    update_peer_caps_and_wait(
        a_eng,
        a_rx,
        b_snap.identity_fp,
        no_files,
        false,
        Capability::Files,
    )
    .await;

    assert_tcp_eventually_refused(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), dav_port)).await;

    b_eng
        .send(EngineCommand::RespondReZumeOffer {
            peer_fp: a_snap.identity_fp,
            offer_id: Uuid::new_v4(),
            accepted: false,
            selected_window_id: None,
            reason: Some("after revoke".into()),
        })
        .expect("send unauthorized ReZumeDecision");
    b_eng
        .send(EngineCommand::SendReZumeOffer {
            peer_fp: a_snap.identity_fp,
            offer: konnext_proto::phase4::ReZumeOffer {
                offer_id: Uuid::new_v4(),
                kind: ReZumeKind::BrowserTab,
                app_name: "Firefox".into(),
                title: "Docs".into(),
                url: Some("https://konnext.org/docs".into()),
                doc_path: None,
                live_edit_port: None,
                live_edit_cert_fp: None,
                live_edit_token: None,
            },
        })
        .expect("send unauthorized ReZumeOffer");
    recv_until(a_rx, |ev| match ev {
        EngineEvent::Error(msg) if msg.contains("Files") || msg.contains("capability") => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn biometric_unlock_challenge_ed25519_verification_replay_and_acl_e2e() {
    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");

    let (a_eng, mut a_rx, a_snap) = KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
        .await
        .expect("spawn A");
    let (b_eng, mut b_rx, b_snap) = KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
        .await
        .expect("spawn B");

    let base_caps = CapabilitySet::default_desk();
    pair_and_connect_pair(
        &a_eng, &mut a_rx, &a_snap, &b_eng, &mut b_rx, &b_snap, base_caps,
    )
    .await;

    verify_biometric_unauthorized_rejected(&a_eng, &mut a_rx, &a_snap, &b_eng, &mut b_rx, &b_snap)
        .await;

    let mut unlock_caps = base_caps;
    unlock_caps.grant(Capability::Unlock);
    update_peer_caps_and_wait(
        &a_eng,
        &mut a_rx,
        b_snap.identity_fp,
        unlock_caps,
        true,
        Capability::Unlock,
    )
    .await;
    update_peer_caps_and_wait(
        &b_eng,
        &mut b_rx,
        a_snap.identity_fp,
        unlock_caps,
        true,
        Capability::Unlock,
    )
    .await;

    a_eng
        .send(EngineCommand::SendBiometricUnlockChallenge {
            peer_fp: b_snap.identity_fp,
            ttl_ms: 30_000,
            reason: "Unlock Workstation".into(),
        })
        .expect("send authorized challenge");
    let issued = recv_until(&mut a_rx, |ev| match ev {
        EngineEvent::BiometricChallengeIssued { challenge, .. } => Some(challenge.clone()),
        _ => None,
    })
    .await;
    let rx_challenge = recv_until(&mut b_rx, |ev| match ev {
        EngineEvent::BiometricChallengeReceived {
            from_peer,
            challenge,
        } if *from_peer == a_snap.identity_fp => Some(challenge.clone()),
        _ => None,
    })
    .await;
    assert_eq!(rx_challenge.challenge_id, issued.challenge_id);

    b_eng
        .send(EngineCommand::RespondBiometricUnlockChallenge {
            peer_fp: a_snap.identity_fp,
            challenge: rx_challenge.clone(),
            modality: BiometricModality::TouchId,
            approved: true,
        })
        .expect("sign and send biometric unlock response");
    let verified = recv_until(&mut a_rx, |ev| match ev {
        EngineEvent::BiometricUnlockVerified {
            peer_fp,
            challenge_id,
            modality,
        } => Some((*peer_fp, *challenge_id, *modality)),
        _ => None,
    })
    .await;
    assert_eq!(verified.0, b_snap.identity_fp);
    assert_eq!(verified.1, issued.challenge_id);
    assert_eq!(verified.2, BiometricModality::TouchId);

    b_eng
        .send(EngineCommand::RespondBiometricUnlockChallenge {
            peer_fp: a_snap.identity_fp,
            challenge: rx_challenge,
            modality: BiometricModality::TouchId,
            approved: true,
        })
        .expect("replay biometric unlock response");
    let rejected_id = recv_until(&mut a_rx, |ev| match ev {
        EngineEvent::BiometricUnlockRejected {
            peer_fp,
            challenge_id,
            ..
        } if *peer_fp == b_snap.identity_fp => Some(*challenge_id),
        _ => None,
    })
    .await;
    assert_eq!(rejected_id, issued.challenge_id);

    let _ = a_eng.send(EngineCommand::Shutdown);
    let _ = b_eng.send(EngineCommand::Shutdown);
}

async fn verify_biometric_unauthorized_rejected(
    a_eng: &konnext_core::engine::EngineHandle,
    a_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_eng: &konnext_core::engine::EngineHandle,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    b_snap: &konnext_core::engine::EngineSnapshot,
) {
    a_eng
        .send(EngineCommand::SendBiometricUnlockChallenge {
            peer_fp: b_snap.identity_fp,
            ttl_ms: 30_000,
            reason: "Unlock Workstation".into(),
        })
        .expect("send challenge without Unlock cap");
    let issued_without_cap = recv_until(a_rx, |ev| match ev {
        EngineEvent::BiometricChallengeIssued { challenge, .. } => Some(challenge.clone()),
        _ => None,
    })
    .await;
    recv_until(b_rx, |ev| match ev {
        EngineEvent::Error(msg) if msg.contains("Unlock") || msg.contains("capability") => Some(()),
        _ => None,
    })
    .await;

    b_eng
        .send(EngineCommand::RespondBiometricUnlockChallenge {
            peer_fp: a_snap.identity_fp,
            challenge: issued_without_cap,
            modality: BiometricModality::Fingerprint,
            approved: true,
        })
        .expect("send response without Unlock cap");
    recv_until(a_rx, |ev| match ev {
        EngineEvent::Error(msg) if msg.contains("Unlock") || msg.contains("capability") => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn airplay_and_smb_live_lifecycle_and_immediate_shutdown_teardown_e2e() {
    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");
    let smb_root = TempDir::new().expect("smb_root");
    std::fs::write(smb_root.path().join("welcome.txt"), b"konnext-smb-live").expect("write file");

    let (a_eng, mut a_rx, a_snap) = KonnextEngine::spawn(dir_a.path().to_path_buf(), Some(0))
        .await
        .expect("spawn A");
    let (b_eng, mut b_rx, b_snap) = KonnextEngine::spawn(dir_b.path().to_path_buf(), Some(0))
        .await
        .expect("spawn B");

    let mut caps = CapabilitySet::default_desk();
    caps.grant(Capability::Screen);
    caps.grant(Capability::Audio);
    pair_and_connect_pair(&a_eng, &mut a_rx, &a_snap, &b_eng, &mut b_rx, &b_snap, caps).await;

    let ap_addr = start_loopback_airplay(&a_eng, &mut a_rx, "Konnext-AP-E2E", Some("4242")).await;
    verify_airplay_rtsp_options(ap_addr).await;

    a_eng
        .send(EngineCommand::StopAirPlayReceiver)
        .expect("stop AirPlay receiver");
    recv_until(&mut a_rx, |ev| match ev {
        EngineEvent::AirPlayStatusUpdated { status } if !status.active => Some(()),
        _ => None,
    })
    .await;
    assert_tcp_eventually_refused(ap_addr).await;

    let ap2_addr =
        start_loopback_airplay(&a_eng, &mut a_rx, "Konnext-AP-E2E-2", Some("1357")).await;
    let smb_addr = start_smb_and_verify_negotiate(
        &a_eng,
        &mut a_rx,
        &a_snap,
        &mut b_rx,
        &b_snap,
        smb_root.path(),
    )
    .await;

    a_eng.send(EngineCommand::Shutdown).expect("shutdown A");
    let _ = b_eng.send(EngineCommand::Shutdown);
    assert_tcp_eventually_refused(ap2_addr).await;
    assert_tcp_eventually_refused(smb_addr).await;

    verify_airplay_smb_capability_revocation_teardown(smb_root.path(), caps).await;
    let _ = CertFingerprint([0; 32]);
}

async fn start_loopback_airplay(
    eng: &konnext_core::engine::EngineHandle,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    name: &str,
    pin: Option<&str>,
) -> SocketAddr {
    eng.send(EngineCommand::StartAirPlayReceiver {
        receiver_name: name.into(),
        pin: pin.map(str::to_string),
        bind: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        airplay_port: 0,
        raop_port: 0,
        advertise_mdns: false,
    })
    .expect("start AirPlay receiver");
    let status = recv_until(rx, |ev| match ev {
        EngineEvent::AirPlayStatusUpdated { status } if status.active => Some(status.clone()),
        _ => None,
    })
    .await;
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), status.airplay_port)
}

async fn verify_airplay_rtsp_options(ap_addr: SocketAddr) {
    let mut ap_sock = TcpStream::connect(ap_addr).await.expect("connect AirPlay");
    ap_sock
        .write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\nUser-Agent: AirPlay/700.1\r\n\r\n")
        .await
        .expect("write RTSP OPTIONS");
    let mut ap_buf = [0u8; 512];
    let ap_n = tokio::time::timeout(Duration::from_secs(3), ap_sock.read(&mut ap_buf))
        .await
        .expect("AirPlay response timeout")
        .expect("AirPlay read");
    let ap_head = std::str::from_utf8(&ap_buf[..ap_n]).expect("utf8 rtsp head");
    assert!(
        ap_head.contains("200 OK"),
        "unexpected RTSP head: {ap_head}"
    );
}

async fn start_smb_and_verify_negotiate(
    a_eng: &konnext_core::engine::EngineHandle,
    a_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    a_snap: &konnext_core::engine::EngineSnapshot,
    b_rx: &mut tokio::sync::mpsc::UnboundedReceiver<EngineEvent>,
    b_snap: &konnext_core::engine::EngineSnapshot,
    share_root: &std::path::Path,
) -> SocketAddr {
    a_eng
        .send(EngineCommand::StartSmbShare {
            share_root: share_root.to_path_buf(),
            share_name: "DeskShare".into(),
            username: "konnext".into(),
            password: Some("smb-e2e-pass".into()),
            read_only: false,
            bind: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            port: 0,
            announce_to_peer: Some(b_snap.identity_fp),
        })
        .expect("start SMB share");
    let (smb_offer, smb_addr) = recv_until(a_rx, |ev| match ev {
        EngineEvent::SmbShareStatusUpdated {
            offer: Some(offer),
            addr: Some(addr),
        } => Some((offer.clone(), *addr)),
        _ => None,
    })
    .await;
    assert!(smb_offer.active);

    let remote_smb = recv_until(b_rx, |ev| match ev {
        EngineEvent::RemoteSmbShareOfferReceived { from_peer, offer }
            if *from_peer == a_snap.identity_fp =>
        {
            Some(offer.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(remote_smb.share_name, "DeskShare");

    let mut smb_sock = TcpStream::connect(smb_addr).await.expect("connect SMB");
    write_netbios_smb2_frame(&mut smb_sock, &build_smb2_negotiate_frame())
        .await
        .expect("send SMB2 NEGOTIATE");
    let smb_resp = read_netbios_smb2_frame(&mut smb_sock)
        .await
        .expect("read SMB2 NEGOTIATE resp");
    assert_eq!(&smb_resp[0..4], b"\xFESMB");
    assert_eq!(
        u32::from_le_bytes(smb_resp[8..12].try_into().unwrap()),
        STATUS_SUCCESS
    );
    smb_addr
}

async fn verify_airplay_smb_capability_revocation_teardown(
    share_root: &std::path::Path,
    caps: CapabilitySet,
) {
    let dir_c = TempDir::new().expect("dir_c");
    let dir_d = TempDir::new().expect("dir_d");
    let (c_eng, mut c_rx, c_snap) = KonnextEngine::spawn(dir_c.path().to_path_buf(), Some(0))
        .await
        .expect("spawn C");
    let (d_eng, mut d_rx, d_snap) = KonnextEngine::spawn(dir_d.path().to_path_buf(), Some(0))
        .await
        .expect("spawn D");
    pair_and_connect_pair(&c_eng, &mut c_rx, &c_snap, &d_eng, &mut d_rx, &d_snap, caps).await;

    let ap_rev_addr = start_loopback_airplay(&c_eng, &mut c_rx, "Konnext-AP-Revoke", None).await;
    c_eng
        .send(EngineCommand::StartSmbShare {
            share_root: share_root.to_path_buf(),
            share_name: "RevokeShare".into(),
            username: "konnext".into(),
            password: None,
            read_only: true,
            bind: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            port: 0,
            announce_to_peer: None,
        })
        .expect("start SMB on C");
    let smb_rev_addr = recv_until(&mut c_rx, |ev| match ev {
        EngineEvent::SmbShareStatusUpdated {
            offer: Some(_),
            addr: Some(addr),
        } => Some(*addr),
        _ => None,
    })
    .await;

    c_eng
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: d_snap.identity_fp,
            caps: CapabilitySet::from_bits_truncate(Capability::Kvm as u16),
        })
        .expect("revoke Files/Screen/Audio on C");

    assert_tcp_eventually_refused(ap_rev_addr).await;
    assert_tcp_eventually_refused(smb_rev_addr).await;

    let _ = c_eng.send(EngineCommand::Shutdown);
    let _ = d_eng.send(EngineCommand::Shutdown);
}
