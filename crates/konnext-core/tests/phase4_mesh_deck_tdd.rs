#![allow(clippy::similar_names)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use konnext_core::deck::{
    CodingAgentStatus, DeckError, DeckManager, GithubActionsCiStatus, MonotonicQuotaTimer,
    UsageQuotaTimer, build_obs_request_from_deck_action, check_github_api_ip,
    fetch_github_actions_status, parse_coding_agent_status_json, parse_github_actions_runs_json,
    validate_github_repo_slug,
};
use konnext_core::mesh::{
    MeshCoordinator, MeshDedupFilter, MeshError, MeshManagerAcl, MeshPeerState,
    mesh_manager_approval_signing_bytes, resolve_screen_map_layout, snap_to_nearest_edge,
};
use konnext_net::error::NetError;
use konnext_net::wol_obs::{
    ObsRequest, ObsWsClient, WOL_MAGIC_PACKET_BYTES, base64_decode, base64_encode,
    build_wol_magic_packet, compute_obs_ws_auth, compute_ws_accept_key, parse_mac_address,
    read_ws_frame, send_wol_magic_packet, sha1_digest, write_ws_frame,
};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::ScreenEdge;
use konnext_proto::phase4::{
    DeckLayoutSpace, DeckPreset, DeckTileKind, DeckTileLook, DeckTileSpec, MAX_DECK_SPACES,
    MAX_MESH_HOPS, MAX_MESH_PEERS, MeshClipboardRelay, MeshManagerApproval, MeshNotificationRelay,
    MeshOriginTag, MeshScreenPlacement, MeshShareCell, WakeOnLanCommand,
};
use konnext_proto::{Capability, CapabilitySet};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, UdpSocket};
use uuid::Uuid;

const fn fp(b: u8) -> CertFingerprint {
    CertFingerprint([b; 32])
}

#[test]
fn mesh_coordinator_enforces_ten_peer_cap_and_rejects_eleventh_and_self() {
    let local = fp(0x01);
    let mut mesh = MeshCoordinator::new(local, "Local-Desk");

    assert!(matches!(
        mesh.upsert_peer(MeshPeerState {
            fingerprint: local,
            device_name: "Self".into(),
            granted_caps: CapabilitySet::default_desk(),
            sharing_screen: false,
            sharing_audio: false,
            sharing_camera: false,
        }),
        Err(MeshError::SelfPeerRejected)
    ));

    for i in 1..=u8::try_from(MAX_MESH_PEERS).unwrap() {
        let peer_fp = fp(0x10 + i);
        mesh.upsert_peer(MeshPeerState {
            fingerprint: peer_fp,
            device_name: format!("Peer-{i}"),
            granted_caps: CapabilitySet::default_desk(),
            sharing_screen: i % 2 == 0,
            sharing_audio: false,
            sharing_camera: false,
        })
        .expect("up to 10 peers must fit");
    }
    assert_eq!(mesh.peer_count(), 10);
    let rev_before = mesh.revision();

    // Updating an existing peer succeeds cleanly even at the 10-peer limit.
    mesh.upsert_peer(MeshPeerState {
        fingerprint: fp(0x11),
        device_name: "Peer-1-Renamed".into(),
        granted_caps: CapabilitySet::default_desk(),
        sharing_screen: true,
        sharing_audio: true,
        sharing_camera: false,
    })
    .expect("updating existing peer at cap must succeed");
    assert_eq!(mesh.peer_count(), 10);
    assert!(mesh.revision() > rev_before);

    // 11th distinct peer must be rejected cleanly.
    let err = mesh
        .upsert_peer(MeshPeerState {
            fingerprint: fp(0x99),
            device_name: "Peer-11".into(),
            granted_caps: CapabilitySet::default_desk(),
            sharing_screen: false,
            sharing_audio: false,
            sharing_camera: false,
        })
        .expect_err("11th peer must be denied");
    assert!(matches!(
        err,
        MeshError::PeerLimitReached {
            max: MAX_MESH_PEERS
        }
    ));
    assert_eq!(mesh.peer_count(), 10);

    // Removing one peer frees a slot for Peer-11.
    assert!(mesh.remove_peer(&fp(0x12)).is_some());
    assert_eq!(mesh.peer_count(), 9);
    mesh.upsert_peer(MeshPeerState {
        fingerprint: fp(0x99),
        device_name: "Peer-11".into(),
        granted_caps: CapabilitySet::default_desk(),
        sharing_screen: false,
        sharing_audio: false,
        sharing_camera: false,
    })
    .expect("slot freed after removal");
    assert_eq!(mesh.peer_count(), 10);

    // Wire topology update remains strictly bounded even at 10 paired peers.
    let full_update = mesh.to_topology_update();
    full_update
        .validate()
        .expect("10-peer topology update must satisfy wire bounds");
}

#[test]
fn mesh_share_screen_map_docks_edges_snaps_and_resolves_overlaps() {
    let local = fp(0x01);
    let peer_a = fp(0x02);
    let peer_b = fp(0x03);
    let peer_c = fp(0x04);

    let mut placements = vec![
        MeshScreenPlacement {
            peer_fp: local,
            monitor_id: 0,
            label: "Primary".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            docked_to_peer_fp: None,
            docked_edge: None,
        },
        // Overlapping coordinates initially; should dock flush to Right of Primary (x=1920, y=0).
        MeshScreenPlacement {
            peer_fp: peer_a,
            monitor_id: 0,
            label: "Display-A".into(),
            x: 200,
            y: 100,
            width: 2560,
            height: 1440,
            docked_to_peer_fp: Some(local),
            docked_edge: Some(ScreenEdge::Right),
        },
        // Also docked to Right of Primary; must not overlap Display-A after resolution!
        MeshScreenPlacement {
            peer_fp: peer_b,
            monitor_id: 0,
            label: "Display-B".into(),
            x: 1950,
            y: 20,
            width: 1280,
            height: 720,
            docked_to_peer_fp: Some(local),
            docked_edge: Some(ScreenEdge::Right),
        },
        // Docked to Left of Primary.
        MeshScreenPlacement {
            peer_fp: peer_c,
            monitor_id: 0,
            label: "Display-C".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1200,
            docked_to_peer_fp: Some(local),
            docked_edge: Some(ScreenEdge::Left),
        },
    ];

    resolve_screen_map_layout(&mut placements);

    assert_eq!((placements[0].x, placements[0].y), (0, 0));
    assert_eq!((placements[1].x, placements[1].y), (1920, 0));
    assert_eq!((placements[3].x, placements[3].y), (-1920, 0));

    for i in 0..placements.len() {
        for j in (i + 1)..placements.len() {
            assert!(
                !konnext_core::mesh::rects_overlap(&placements[i], &placements[j]),
                "monitors {i} and {j} still overlap: {:?} vs {:?}",
                placements[i],
                placements[j]
            );
        }
    }

    // Nearest-edge drag snap test.
    let mut dragged = MeshScreenPlacement {
        peer_fp: peer_b,
        monitor_id: 1,
        label: "Dragged".into(),
        x: 12,
        y: -1070,
        width: 1920,
        height: 1080,
        docked_to_peer_fp: None,
        docked_edge: None,
    };
    assert!(snap_to_nearest_edge(&mut dragged, &placements[..1], 32));
    assert_eq!(dragged.docked_to_peer_fp, Some(local));
    assert_eq!(dragged.docked_edge, Some(ScreenEdge::Top));
    assert_eq!((dragged.x, dragged.y), (0, -1080));
}

#[test]
fn mesh_who_shares_what_matrix_and_topology_updates_work() {
    let local = fp(0x01);
    let peer_a = fp(0x02);
    let peer_b = fp(0x03);
    let mut mesh = MeshCoordinator::new(local, "Desk");

    let mut caps_a = CapabilitySet::default_desk();
    caps_a.grant(Capability::Screen);
    let mut caps_b = CapabilitySet::default_desk();
    caps_b.grant(Capability::Audio);

    mesh.upsert_peer(MeshPeerState {
        fingerprint: peer_a,
        device_name: "Laptop-A".into(),
        granted_caps: caps_a,
        sharing_screen: true,
        sharing_audio: false,
        sharing_camera: false,
    })
    .unwrap();
    mesh.upsert_peer(MeshPeerState {
        fingerprint: peer_b,
        device_name: "Studio-B".into(),
        granted_caps: caps_b,
        sharing_screen: false,
        sharing_audio: true,
        sharing_camera: false,
    })
    .unwrap();
    mesh.set_local_streams(false, false, true);
    mesh.set_share_cell(MeshShareCell {
        source_fp: peer_a,
        target_fp: peer_b,
        shared_caps: caps_a,
        sharing_screen: true,
        sharing_audio: true,
        sharing_camera: false,
    })
    .unwrap();

    let matrix = mesh.share_matrix();
    // 3 participants (local, A, B) => 3 * 2 = 6 off-diagonal cells.
    assert_eq!(matrix.len(), 6);
    assert!(matrix.iter().all(|c| c.source_fp != c.target_fp));

    let a_to_b = matrix
        .iter()
        .find(|c| c.source_fp == peer_a && c.target_fp == peer_b)
        .expect("A -> B cell");
    assert!(a_to_b.sharing_screen);
    assert!(a_to_b.sharing_audio);

    let a_to_local = matrix
        .iter()
        .find(|c| c.source_fp == peer_a && c.target_fp == local)
        .expect("A -> local cell");
    assert!(a_to_local.sharing_screen);
    assert!(a_to_local.shared_caps.contains(Capability::Screen));

    let local_to_b = matrix
        .iter()
        .find(|c| c.source_fp == local && c.target_fp == peer_b)
        .expect("local -> B cell");
    assert!(local_to_b.sharing_camera);

    let update = mesh.to_topology_update();
    update.validate().expect("valid wire topology update");
    assert_eq!(update.origin_fp, local);
    assert_eq!(update.peer_fps.len(), 2);

    // Remote coordinator accepts update and rejects stale revision.
    let mut remote = MeshCoordinator::new(peer_a, "Laptop-A");
    remote
        .apply_topology_update(&update)
        .expect("fresh topology update applies");
    assert!(matches!(
        remote.apply_topology_update(&update),
        Err(MeshError::StaleTopologyRevision { .. })
    ));
}

#[test]
fn mesh_dedup_filter_suppresses_echo_loops_enforces_hops_and_evicts_lru() {
    let local = fp(0x01);
    let peer_a = fp(0x02);
    let peer_b = fp(0x03);
    let mut dedup = MeshDedupFilter::with_capacity(local, 3);

    let clip = MeshClipboardRelay {
        origin: MeshOriginTag {
            origin_fp: peer_a,
            seq: 1,
            hop_count: 1,
        },
        blake3_hash: *blake3::hash(b"hello mesh").as_bytes(),
        text: "hello mesh".into(),
    };
    let first = dedup
        .accept_clipboard_relay(&clip)
        .expect("first relay valid");
    assert!(first.accepted);
    let fwd = first.forward.expect("should forward when hop_count < max");
    assert_eq!(fwd.origin.hop_count, 2);

    // Re-arriving via another mesh path with same (origin_fp, seq) is dropped.
    let dup = dedup
        .accept_clipboard_relay(&fwd)
        .expect("duplicate check returns ok");
    assert!(!dup.accepted);
    assert!(dup.forward.is_none());
    assert_eq!(dedup.suppressed_count(), 1);

    // Self-origin echo returning from a peer is dropped cleanly.
    let self_echo = MeshNotificationRelay {
        origin: MeshOriginTag {
            origin_fp: local,
            seq: 99,
            hop_count: 2,
        },
        id: Uuid::new_v4(),
        origin_name: "Local".into(),
        app_name: "Konnext".into(),
        title: "Echo".into(),
        body: "Loop".into(),
        timestamp_ms: 100,
    };
    let echo_res = dedup
        .accept_notification_relay(&self_echo)
        .expect("self echo suppressed");
    assert!(!echo_res.accepted);
    assert!(echo_res.forward.is_none());

    // Tampered clipboard hash rejected.
    let bad_hash = MeshClipboardRelay {
        origin: MeshOriginTag {
            origin_fp: peer_b,
            seq: 1,
            hop_count: 0,
        },
        blake3_hash: [0xEE; 32],
        text: "tampered".into(),
    };
    assert!(matches!(
        dedup.accept_clipboard_relay(&bad_hash),
        Err(MeshError::HashMismatch)
    ));

    // Hop limit exceeded rejected; exact MAX_MESH_HOPS accepted locally without forwarding.
    let too_many_hops = MeshNotificationRelay {
        origin: MeshOriginTag {
            origin_fp: peer_b,
            seq: 2,
            hop_count: MAX_MESH_HOPS + 1,
        },
        id: Uuid::new_v4(),
        origin_name: "Peer-B".into(),
        app_name: "Mail".into(),
        title: "Notice".into(),
        body: "Hi".into(),
        timestamp_ms: 200,
    };
    assert!(dedup.accept_notification_relay(&too_many_hops).is_err());

    let at_max_hop = MeshNotificationRelay {
        origin: MeshOriginTag {
            origin_fp: peer_b,
            seq: 3,
            hop_count: MAX_MESH_HOPS,
        },
        ..too_many_hops
    };
    let edge = dedup
        .accept_notification_relay(&at_max_hop)
        .expect("at MAX_MESH_HOPS is accepted locally");
    assert!(edge.accepted);
    assert!(
        edge.forward.is_none(),
        "must not forward past MAX_MESH_HOPS"
    );
}

#[test]
fn mesh_dedup_filter_evicts_oldest_entries_at_ring_capacity() {
    let local = fp(0x01);
    let peer_b = fp(0x03);
    let mut dedup = MeshDedupFilter::with_capacity(local, 3);

    for seq in 1..=5 {
        let notif = MeshNotificationRelay {
            origin: MeshOriginTag {
                origin_fp: peer_b,
                seq,
                hop_count: 0,
            },
            id: Uuid::new_v4(),
            origin_name: "Peer-B".into(),
            app_name: "Mail".into(),
            title: "N".into(),
            body: "B".into(),
            timestamp_ms: 300,
        };
        assert!(dedup.accept_notification_relay(&notif).unwrap().accepted);
    }
    assert_eq!(dedup.len(), 3);
    assert_eq!(dedup.accepted_count(), 5);
}

#[test]
fn mesh_manager_acl_verifies_ed25519_signatures_and_gates_power_and_wol() {
    let manager = DeviceIdentity::generate("Admin-Desk").expect("manager id");
    let rogue = DeviceIdentity::generate("Rogue-Node").expect("rogue id");
    let target = fp(0x42);

    let mut acl = MeshManagerAcl::new();
    let approved_fp = acl
        .approve_manager(manager.cert_der())
        .expect("approve manager");
    assert_eq!(approved_fp, manager.fingerprint());
    assert!(acl.is_approved_manager(&approved_fp));

    let req_id = Uuid::new_v4();
    let signing_bytes = mesh_manager_approval_signing_bytes(
        req_id,
        manager.fingerprint(),
        target,
        CapabilitySet::default_desk(),
        true,
        1_700_000_000_000,
    );
    let sig = manager.sign_message(&signing_bytes).expect("sign approval");
    let approval = MeshManagerApproval {
        request_id: req_id,
        manager_fp: manager.fingerprint(),
        target_fp: target,
        approved_caps: CapabilitySet::default_desk(),
        approved: true,
        timestamp_ms: 1_700_000_000_000,
        signature: sig,
    };

    // Wrong cert rejected.
    assert!(
        acl.verify_approval(&approval, rogue.cert_der()).is_err(),
        "wrong cert must fail verification"
    );

    // Tampered approval rejected.
    let tampered = MeshManagerApproval {
        approved: false,
        ..approval.clone()
    };
    assert!(
        acl.verify_approval(&tampered, manager.cert_der()).is_err(),
        "tampered approval must fail verification"
    );

    // Valid signature passes once, and replay of same request_id is rejected.
    acl.verify_approval(&approval, manager.cert_der())
        .expect("valid signed approval verifies");
    assert!(matches!(
        acl.verify_approval(&approval, manager.cert_der()),
        Err(MeshError::ReplayDetected(_))
    ));

    // Unapproved manager fails even with Capability::Power.
    let mut power_caps = CapabilitySet::default_desk();
    power_caps.grant(Capability::Power);
    let wol = WakeOnLanCommand {
        target_mac: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
        target_name: "Workstation".into(),
        port: 9,
    };
    assert!(matches!(
        acl.authorize_wol(&rogue.fingerprint(), power_caps, &wol),
        Err(MeshError::UnapprovedManager(_))
    ));

    // Approved manager WITHOUT Capability::Power is denied AccessDenied(Power).
    assert!(matches!(
        acl.authorize_wol(&manager.fingerprint(), CapabilitySet::default_desk(), &wol),
        Err(MeshError::AccessDenied(_))
    ));

    // Approved manager WITH Capability::Power succeeds.
    acl.authorize_power_action(&manager.fingerprint(), power_caps)
        .expect("approved manager with Power allowed");
    acl.authorize_wol(&manager.fingerprint(), power_caps, &wol)
        .expect("approved manager with Power WoL allowed");
}

#[tokio::test]
async fn wol_sends_exact_102_byte_magic_packet_over_real_loopback_udp() {
    let mac = parse_mac_address("02:11:22:33:44:55").expect("valid mac");
    assert_eq!(mac, [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    assert!(parse_mac_address("invalid-mac").is_err());

    let rx_sock = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind udp listener");
    let rx_addr = rx_sock.local_addr().expect("local addr");

    let cmd = WakeOnLanCommand {
        target_mac: mac,
        target_name: "Build-Rig".into(),
        port: rx_addr.port(),
    };
    let expected = build_wol_magic_packet(&cmd).expect("build magic packet");
    assert_eq!(expected.len(), WOL_MAGIC_PACKET_BYTES);
    assert_eq!(&expected[..6], &[0xFF; 6]);
    for chunk in expected[6..].as_chunks::<6>().0 {
        assert_eq!(*chunk, mac);
    }

    let sent = send_wol_magic_packet(&cmd, rx_addr)
        .await
        .expect("send loopback wol packet");
    assert_eq!(sent, WOL_MAGIC_PACKET_BYTES);

    let mut buf = [0u8; 256];
    let (n, _from) = tokio::time::timeout(Duration::from_secs(2), rx_sock.recv_from(&mut buf))
        .await
        .expect("receive wol within timeout")
        .expect("recv_from ok");
    assert_eq!(n, WOL_MAGIC_PACKET_BYTES);
    assert_eq!(&buf[..n], &expected[..]);

    // Invalid MAC (multicast / broadcast) and public WAN targets rejected cleanly.
    let bad_cmd = WakeOnLanCommand {
        target_mac: [0xFF; 6],
        target_name: "Bad".into(),
        port: 9,
    };
    assert!(send_wol_magic_packet(&bad_cmd, rx_addr).await.is_err());
    let wan_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 9);
    assert!(matches!(
        send_wol_magic_packet(&cmd, wan_addr).await,
        Err(NetError::AddressBlocked(_))
    ));
    let wan_bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 255)), 9);
    assert!(matches!(
        send_wol_magic_packet(&cmd, wan_bcast).await,
        Err(NetError::AddressBlocked(_))
    ));
}

#[test]
fn rfc4648_base64_and_rfc6455_sha1_accept_vectors_match_spec() {
    assert_eq!(base64_encode(b"hello world"), "aGVsbG8gd29ybGQ=");
    assert_eq!(base64_decode("aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
    assert_eq!(
        sha1_digest(b"abc"),
        [
            0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
            0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d
        ]
    );
    // RFC 6455 Section 1.3 handshake vector.
    assert_eq!(
        compute_ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

fn build_obs_test_reply(
    msg: &serde_json::Value,
    streaming: &mut bool,
    recording: &mut bool,
    current_scene: &mut String,
) -> serde_json::Value {
    let req_type = msg["d"]["requestType"].as_str().unwrap();
    let req_id = msg["d"]["requestId"].as_str().unwrap();
    let (ok, code, comment, data) = match req_type {
        "SetCurrentProgramScene" => {
            let scene = msg["d"]["requestData"]["sceneName"].as_str().unwrap_or("");
            if scene == "Missing" {
                (
                    false,
                    600,
                    Some("Resource not found"),
                    serde_json::json!({}),
                )
            } else {
                *current_scene = scene.to_string();
                (true, 100, None, serde_json::json!({}))
            }
        }
        "ToggleStream" => {
            *streaming = !*streaming;
            (
                true,
                100,
                None,
                serde_json::json!({ "outputActive": *streaming }),
            )
        }
        "ToggleRecord" => {
            *recording = !*recording;
            (
                true,
                100,
                None,
                serde_json::json!({ "outputActive": *recording }),
            )
        }
        "GetStreamStatus" => (
            true,
            100,
            None,
            serde_json::json!({
                "outputActive": *streaming,
                "outputReconnecting": false,
                "outputTimecode": "00:01:23.000",
                "outputDuration": 83_000,
                "outputBytes": 1_048_576
            }),
        ),
        _ => (
            false,
            204,
            Some("Unknown requestType"),
            serde_json::json!({}),
        ),
    };
    let mut status_obj = serde_json::json!({ "result": ok, "code": code });
    if let Some(c) = comment {
        status_obj["comment"] = serde_json::json!(c);
    }
    serde_json::json!({
        "op": 7,
        "d": {
            "requestType": req_type,
            "requestId": req_id,
            "requestStatus": status_obj,
            "responseData": data,
        }
    })
}

async fn spawn_obs_v5_test_server(
    expected_password: &'static str,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind obs test server");
    let addr = listener.local_addr().expect("obs addr");

    let handle = tokio::spawn(async move {
        let salt = "konnext-obs-salt-123";
        let challenge = "konnext-obs-challenge-xyz";
        let mut streaming = false;
        let mut recording = false;
        let mut current_scene = "Intro".to_string();

        for _ in 0..2 {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let mut reader = BufReader::new(tcp);
            let mut sec_key = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("sec-websocket-key")
                {
                    sec_key = v.trim().to_string();
                }
            }
            let accept = compute_ws_accept_key(&sec_key);
            let mut stream = reader.into_inner();
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await.unwrap();

            let hello = serde_json::json!({
                "op": 0,
                "d": {
                    "obsWebSocketVersion": "5.4.2",
                    "rpcVersion": 1,
                    "authentication": { "challenge": challenge, "salt": salt }
                }
            });
            write_ws_frame(&mut stream, 0x1, hello.to_string().as_bytes(), false)
                .await
                .unwrap();

            let mut read_buf = Vec::new();
            let frame = read_ws_frame(&mut stream, &mut read_buf, true)
                .await
                .unwrap();
            let identify: serde_json::Value = serde_json::from_slice(&frame.payload).unwrap();
            assert_eq!(identify["op"], 1);
            let got_auth = identify["d"]["authentication"].as_str().unwrap_or("");
            if got_auth != compute_obs_ws_auth(expected_password, salt, challenge) {
                write_ws_frame(&mut stream, 0x8, &4009u16.to_be_bytes(), false)
                    .await
                    .unwrap();
                continue;
            }

            let identified = serde_json::json!({ "op": 2, "d": { "negotiatedRpcVersion": 1 } });
            write_ws_frame(&mut stream, 0x1, identified.to_string().as_bytes(), false)
                .await
                .unwrap();

            while let Ok(req_frame) = read_ws_frame(&mut stream, &mut read_buf, true).await {
                if req_frame.opcode == 0x8 {
                    let _ = write_ws_frame(&mut stream, 0x8, &1000u16.to_be_bytes(), false).await;
                    break;
                }
                if req_frame.opcode != 0x1 {
                    continue;
                }
                let msg: serde_json::Value = serde_json::from_slice(&req_frame.payload).unwrap();
                assert_eq!(msg["op"], 6);
                let reply =
                    build_obs_test_reply(&msg, &mut streaming, &mut recording, &mut current_scene);
                write_ws_frame(&mut stream, 0x1, reply.to_string().as_bytes(), false)
                    .await
                    .unwrap();
            }
            assert_eq!(current_scene, "Main Scene");
        }
    });

    (addr, handle)
}

#[tokio::test]
async fn obs_ws_v5_loopback_authenticates_controls_scenes_and_rejects_bad_password() {
    let (addr, server) = spawn_obs_v5_test_server("super-secret-obs").await;

    // Wrong password must fail authentication cleanly.
    let bad = ObsWsClient::connect(addr, Some("wrong-password")).await;
    assert!(bad.is_err(), "wrong OBS password must fail Identify");

    // Valid password negotiates RFC 6455 + Identify op 1 -> Identified op 2.
    let mut client = ObsWsClient::connect(addr, Some("super-secret-obs"))
        .await
        .expect("valid OBS WebSocket v5 auth connects");

    client
        .set_current_program_scene("Main Scene")
        .await
        .expect("set scene");
    assert!(client.toggle_stream().await.expect("toggle stream on"));
    assert!(client.toggle_record().await.expect("toggle record on"));

    let status = client.get_stream_status().await.expect("get stream status");
    assert!(status.output_active);
    assert!(!status.output_reconnecting);
    assert_eq!(status.output_timecode, "00:01:23.000");
    assert_eq!(status.output_duration_ms, 83_000);
    assert_eq!(status.output_bytes, 1_048_576);

    // RequestStatus result=false maps to error.
    assert!(client.set_current_program_scene("Missing").await.is_err());

    client.close().await.expect("clean close frame");
    server.await.expect("server exits cleanly");

    // Public WAN IP blocked by host guard.
    let wan = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 4455);
    assert!(ObsWsClient::connect(wan, None).await.is_err());
}

#[test]
fn deck_manager_presets_look_and_spaces_enforce_bounds() {
    let mut deck = DeckManager::new();
    for preset in [
        DeckPreset::Media,
        DeckPreset::Dev,
        DeckPreset::Gaming,
        DeckPreset::Streaming,
    ] {
        deck.select_preset(preset);
        let space = deck.active_space().expect("built-in space for preset");
        assert_eq!(space.preset, preset);
        assert_ne!(space.tiles.len(), 0);
        space.validate().expect("built-in space validates");
    }

    // Look customization validates via proto bounds.
    let custom_look = DeckTileLook {
        blur_radius: 24,
        opacity_percent: 75,
        corner_radius: 16,
        accent_hex: "#3584E4".into(),
        columns: 3,
    };
    deck.set_look(custom_look.clone()).expect("valid look");
    assert_eq!(deck.look(), &custom_look);
    assert!(
        deck.set_look(DeckTileLook {
            opacity_percent: 5,
            ..custom_look
        })
        .is_err()
    );

    // Space cap (MAX_DECK_SPACES = 16) enforced and removal frees slot.
    let mut custom_ids = Vec::new();
    while deck.spaces().len() < MAX_DECK_SPACES {
        let id = Uuid::new_v4();
        custom_ids.push(id);
        let n = deck.spaces().len();
        deck.add_space(DeckLayoutSpace {
            space_id: id,
            name: format!("Custom-{n}"),
            preset: DeckPreset::Dev,
            tiles: vec![DeckTileSpec {
                tile_id: Uuid::new_v4(),
                label: "Play".into(),
                preset: DeckPreset::Dev,
                kind: DeckTileKind::MediaControl {
                    action: "play_pause".into(),
                },
                row: 0,
                col: 0,
                look: DeckTileLook::default(),
            }],
        })
        .expect("space below max");
    }
    assert!(matches!(
        deck.add_space(DeckLayoutSpace {
            space_id: Uuid::new_v4(),
            name: "Overflow".into(),
            preset: DeckPreset::Dev,
            tiles: Vec::new(),
        }),
        Err(DeckError::SpaceLimitReached {
            max: MAX_DECK_SPACES
        })
    ));
    assert!(deck.remove_space(custom_ids[0]));
    assert_eq!(deck.spaces().len(), MAX_DECK_SPACES - 1);
}

#[test]
fn deck_agent_status_and_quota_timers_tick_without_underflow() {
    let mut deck = DeckManager::new();

    // Coding agent JSON parser (primary + alias fields).
    let parsed_agent: CodingAgentStatus = parse_coding_agent_status_json(
        r#"{"agent":"Claude Code","state":"running","task":"Writing Phase 4 mesh.rs","active_tools":3}"#,
    )
    .expect("valid agent JSON");
    assert_eq!(parsed_agent.agent, "Claude Code");
    assert_eq!(parsed_agent.state, "running");
    assert!(parsed_agent.summary().contains("Claude Code"));
    deck.set_agent_status(parsed_agent);
    let alias_agent = parse_coding_agent_status_json(
        r#"{"agent_name":"Codex","status":"idle","current_task":"Done"}"#,
    )
    .expect("alias agent JSON");
    assert_eq!(alias_agent.agent, "Codex");
    assert!(parse_coding_agent_status_json(r#"{"agent":"Bad\u0000Name","state":"idle"}"#).is_err());

    // Usage quota countdown timers tick without negative underflow.
    let timer = UsageQuotaTimer::from_remaining("Anthropic", 125, 1_000).expect("timer");
    assert_eq!(timer.remaining_secs_at(1_000), 125);
    assert_eq!(timer.remaining_secs_at(1_100), 25);
    assert_eq!(timer.remaining_secs_at(1_500), 0);
    assert!(timer.is_expired_at(1_500));
    assert_eq!(timer.format_remaining_at(1_000), "00:02:05");
    assert_eq!(timer.format_remaining_at(1_500), "00:00:00");
    deck.upsert_quota_timer(timer);

    let mono_start = Instant::now();
    let mono = MonotonicQuotaTimer::start("OpenAI", Duration::from_secs(60), mono_start).unwrap();
    assert_eq!(mono.remaining_secs_at(mono_start), 60);
    assert_eq!(
        mono.remaining_secs_at(mono_start + Duration::from_secs(75)),
        0
    );

    let snap = deck.telemetry_snapshot(1_050);
    snap.validate().expect("snapshot validates");
    assert_eq!(snap.quota_remaining_secs, Some(75));
}

#[test]
fn deck_github_actions_ci_parser_obs_and_mixer_work() {
    let mut deck = DeckManager::new();

    // GitHub Actions repo slug validation (injection resistance) & SSRF IP check.
    assert_eq!(
        validate_github_repo_slug("aka-0x4C3DD/konnext").unwrap(),
        ("aka-0x4C3DD", "konnext")
    );
    for bad_slug in [
        "",
        "no-slash",
        "a/b/c",
        "../secret/repo",
        "owner/repo?foo=1",
        "owner/repo#frag",
        "-bad/repo",
        "owner/..",
        "owner/repo\n",
    ] {
        assert!(
            validate_github_repo_slug(bad_slug).is_err(),
            "slug `{bad_slug}` must be rejected"
        );
    }
    assert!(check_github_api_ip(IpAddr::V4(Ipv4Addr::new(140, 82, 112, 6))).is_ok());
    assert!(check_github_api_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)).is_err());
    assert!(check_github_api_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))).is_err());
    assert!(check_github_api_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))).is_err());

    let empty_ci = parse_github_actions_runs_json(r#"{"workflow_runs":[]}"#).unwrap();
    assert_eq!(empty_ci.compact_label(), "none");
    let ci: GithubActionsCiStatus = parse_github_actions_runs_json(
        r#"{
            "workflow_runs": [{
                "name": "CI",
                "status": "completed",
                "conclusion": "success",
                "head_branch": "feat/phase-4-mesh-pro-extras",
                "run_number": 42,
                "html_url": "https://github.com/aka-0x4C3DD/konnext/actions/runs/123"
            }]
        }"#,
    )
    .expect("valid actions JSON");
    assert_eq!(ci.compact_label(), "success");
    deck.set_ci_status(ci);

    // OBS command builder & Brightness / Mixer dispatch state.
    assert_eq!(
        build_obs_request_from_deck_action("ToggleStream").unwrap(),
        ObsRequest::ToggleStream
    );
    assert_eq!(
        build_obs_request_from_deck_action("scene:Coding View").unwrap(),
        ObsRequest::SetCurrentProgramScene {
            scene_name: "Coding View".into()
        }
    );
    assert!(build_obs_request_from_deck_action("bad\nscene").is_err());

    deck.set_brightness(72).expect("valid brightness");
    assert!(deck.set_brightness(101).is_err());
    deck.set_mixer_channel("firefox", 65)
        .expect("mixer channel");
    deck.set_mixer_channel("master", 80)
        .expect("master channel");
    assert!(deck.set_mixer_channel("bad\0id", 50).is_err());

    deck.select_preset(DeckPreset::Gaming);
    let gaming_bright_tile = deck
        .active_space()
        .unwrap()
        .tiles
        .iter()
        .find(|t| matches!(t.kind, DeckTileKind::BrightnessPercent { .. }))
        .unwrap()
        .tile_id;
    let invoked = deck.invoke_tile(gaming_bright_tile).expect("invoke tile");
    assert_eq!(invoked.preset, DeckPreset::Gaming);
    assert_eq!(deck.brightness_percent(), 100);

    let snap = deck.telemetry_snapshot(1_050);
    snap.validate().expect("snapshot validates");
    assert_eq!(snap.ci_status, "success");
    assert_eq!(snap.brightness_percent, 100);
    assert_eq!(snap.master_volume_percent, 80);
    assert_eq!(deck.mixer_channel("firefox"), Some(65));
}

#[tokio::test]
async fn deck_github_actions_fetcher_rejects_injection_slug_before_network() {
    let err = fetch_github_actions_status("aka-0x4C3DD/../evil")
        .await
        .expect_err("injection slug must fail locally without network");
    assert!(matches!(err, DeckError::InvalidRepoSlug(_)));
}

#[test]
fn mesh_dock_screen_and_deck_tile_upsert_work() {
    let local = fp(0x01);
    let peer = fp(0x02);
    let mut mesh = MeshCoordinator::new(local, "Desk");
    mesh.set_placements(vec![
        MeshScreenPlacement {
            peer_fp: local,
            monitor_id: 0,
            label: "Main".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            docked_to_peer_fp: None,
            docked_edge: None,
        },
        MeshScreenPlacement {
            peer_fp: peer,
            monitor_id: 0,
            label: "Side".into(),
            x: 500,
            y: 500,
            width: 1280,
            height: 720,
            docked_to_peer_fp: None,
            docked_edge: None,
        },
    ])
    .expect("set initial placements");
    let docked = mesh
        .dock_screen(peer, 0, local, ScreenEdge::Bottom)
        .expect("dock to bottom");
    assert_eq!((docked[1].x, docked[1].y), (0, 1080));

    let mut deck = DeckManager::new();
    let space_id = deck.active_space().unwrap().space_id;
    let custom_tile_id = Uuid::new_v4();
    deck.upsert_tile(
        space_id,
        DeckTileSpec {
            tile_id: custom_tile_id,
            label: "App Audio".into(),
            preset: DeckPreset::Media,
            kind: DeckTileKind::MixerVolume {
                app_id: "spotify".into(),
                percent: 45,
            },
            row: 1,
            col: 0,
            look: DeckTileLook::default(),
        },
    )
    .expect("upsert custom tile");
    let invoked = deck
        .invoke_tile(custom_tile_id)
        .expect("invoke custom tile");
    assert_eq!(invoked.tile_id, custom_tile_id);
    assert_eq!(deck.mixer_channel("spotify"), Some(45));
    assert_eq!(
        build_obs_request_from_deck_action("toggle_record").unwrap(),
        ObsRequest::ToggleRecord
    );
    assert_eq!(
        build_obs_request_from_deck_action("status").unwrap(),
        ObsRequest::GetStreamStatus
    );
    assert!(build_obs_request_from_deck_action("scene:  ").is_err());
}

#[test]
fn mesh_overlap_resolution_handles_i32_extremes_without_spinning() {
    let local = fp(0x01);
    let peer_a = fp(0x02);
    let peer_b = fp(0x03);
    let peer_c = fp(0x04);

    let mut placements = vec![
        MeshScreenPlacement {
            peer_fp: local,
            monitor_id: 0,
            label: "Edge-Max".into(),
            x: i32::MAX,
            y: i32::MAX,
            width: 1920,
            height: 1080,
            docked_to_peer_fp: None,
            docked_edge: None,
        },
        MeshScreenPlacement {
            peer_fp: peer_a,
            monitor_id: 0,
            label: "Collide-Max".into(),
            x: i32::MAX - 10,
            y: i32::MAX - 10,
            width: 1920,
            height: 1080,
            docked_to_peer_fp: Some(local),
            docked_edge: Some(ScreenEdge::Right),
        },
        MeshScreenPlacement {
            peer_fp: peer_b,
            monitor_id: 0,
            label: "Edge-Min".into(),
            x: i32::MIN,
            y: i32::MIN,
            width: 1920,
            height: 1080,
            docked_to_peer_fp: None,
            docked_edge: None,
        },
        MeshScreenPlacement {
            peer_fp: peer_c,
            monitor_id: 0,
            label: "Collide-Min".into(),
            x: i32::MIN,
            y: i32::MIN,
            width: 1280,
            height: 720,
            docked_to_peer_fp: Some(peer_b),
            docked_edge: Some(ScreenEdge::Left),
        },
    ];

    resolve_screen_map_layout(&mut placements);

    for i in 0..placements.len() {
        for j in (i + 1)..placements.len() {
            assert!(
                !konnext_core::mesh::rects_overlap(&placements[i], &placements[j]),
                "extreme monitors {i} and {j} overlap: {:?} vs {:?}",
                placements[i],
                placements[j]
            );
        }
    }
}
