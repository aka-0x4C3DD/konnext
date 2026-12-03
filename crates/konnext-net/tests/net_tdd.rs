#![allow(clippy::similar_names)]

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use konnext_net::discovery::{DiscoveryAnnouncement, DiscoverySocket};
use konnext_net::files::{ReceiveSandbox, receive_file_from_connection, send_file_over_connection};
use konnext_net::net_guard::{PairingRateLimiter, is_private_or_tailscale_ip};
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta};
use konnext_net::quiet::QuietLinkState;
use konnext_proto::CapabilitySet;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{Envelope, KvmDatagram, PeerOs};
use konnext_proto::pairing::generate_sas_code;
use konnext_proto::transport::PeerTransport;
use uuid::Uuid;

fn test_endpoint(
    name: &str,
) -> (
    Arc<DeviceIdentity>,
    Arc<RwLock<HashSet<CertFingerprint>>>,
    KonnextEndpoint,
) {
    let id = Arc::new(DeviceIdentity::generate(name).unwrap());
    let pins = Arc::new(RwLock::new(HashSet::new()));
    let ep = KonnextEndpoint::bind(
        Arc::clone(&id),
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&pins),
        LocalDeviceMeta {
            device_name: name.to_string(),
            os: PeerOs::Linux,
        },
        false,
    )
    .unwrap();
    (id, pins, ep)
}

#[test]
fn net_guard_scopes_lan_tailscale_and_rate_limits_pairing() {
    assert!(is_private_or_tailscale_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(is_private_or_tailscale_ip(IpAddr::V4(Ipv4Addr::new(
        192, 168, 1, 10
    ))));
    assert!(is_private_or_tailscale_ip(IpAddr::V4(Ipv4Addr::new(
        10, 0, 0, 5
    ))));
    assert!(is_private_or_tailscale_ip(IpAddr::V4(Ipv4Addr::new(
        100, 101, 102, 103
    ))));
    assert!(is_private_or_tailscale_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(is_private_or_tailscale_ip(IpAddr::V6(
        "fd7a:115c:a1e0::1".parse().unwrap()
    )));
    assert!(!is_private_or_tailscale_ip(IpAddr::V4(Ipv4Addr::new(
        8, 8, 8, 8
    ))));
    assert!(!is_private_or_tailscale_ip(IpAddr::V6(
        "2606:4700:4700::1111".parse().unwrap()
    )));

    let mut limiter = PairingRateLimiter::new(5, Duration::from_secs(60), Duration::from_secs(60));
    let attacker: IpAddr = "192.168.1.99".parse().unwrap();
    let t0 = Instant::now();
    for _ in 0..5 {
        assert!(limiter.check_and_record(attacker, t0));
    }
    assert!(!limiter.check_and_record(attacker, t0 + Duration::from_secs(1)));
    assert!(limiter.check_and_record(attacker, t0 + Duration::from_secs(65)));
}

#[test]
fn quiet_link_enters_quiet_only_when_both_sides_idle() {
    let mut quiet = QuietLinkState::default();
    assert_eq!(quiet.ping_interval(), Duration::from_secs(1));

    quiet.set_local_idle(true);
    assert!(!quiet.is_quiet());
    assert_eq!(quiet.ping_interval(), Duration::from_secs(1));

    quiet.set_remote_idle(true);
    assert!(quiet.is_quiet());
    assert_eq!(quiet.ping_interval(), Duration::from_secs(300));
    assert_eq!(quiet.timeout_duration(), Duration::from_mins(11));

    quiet.set_local_idle(false);
    assert!(!quiet.is_quiet());
    assert_eq!(quiet.ping_interval(), Duration::from_secs(1));
}

#[tokio::test]
async fn real_quic_spake2_pairing_and_stranger_rejection() {
    let (alice_id, alice_pins, alice_ep) = test_endpoint("Alice");
    let (bob_id, bob_pins, bob_ep) = test_endpoint("Bob");
    let (_rogue_id, _rogue_pins, rogue_ep) = test_endpoint("Rogue");
    let bob_addr = bob_ep.local_addr().unwrap();
    let sas = generate_sas_code().unwrap();

    // 1. Wrong SAS must fail pairing and leave pins empty
    let wrong_sas = if sas == "000000" { "111111" } else { "000000" };
    let bad_srv = tokio::spawn({
        let ep = bob_ep.clone();
        let sas = sas.clone();
        async move {
            ep.accept_pairing_once(sas, CapabilitySet::default_desk())
                .await
        }
    });
    assert!(
        alice_ep
            .pair_with(
                bob_addr,
                wrong_sas.to_string(),
                CapabilitySet::default_desk()
            )
            .await
            .is_err()
    );
    assert!(bad_srv.await.unwrap().is_err());
    assert!(alice_pins.read().unwrap().is_empty());
    assert!(bob_pins.read().unwrap().is_empty());

    // 2. Correct SAS pins both certificates
    let ok_srv = tokio::spawn({
        let ep = bob_ep.clone();
        let sas = sas.clone();
        async move {
            ep.accept_pairing_once(sas, CapabilitySet::default_desk())
                .await
        }
    });
    let paired_bob_fp = alice_ep
        .pair_with(bob_addr, sas, CapabilitySet::default_desk())
        .await
        .expect("pairing succeeds");
    assert_eq!(paired_bob_fp, bob_id.fingerprint());
    assert_eq!(ok_srv.await.unwrap().unwrap(), alice_id.fingerprint());

    // 3. Unpinned rogue peer is rejected by mTLS
    let reject_srv = tokio::spawn({
        let ep = bob_ep.clone();
        async move { ep.accept_pinned_session().await }
    });
    assert!(rogue_ep.connect_pinned(bob_addr).await.is_err());
    assert!(reject_srv.await.unwrap().is_err());
}

#[tokio::test]
async fn real_quic_pinned_session_and_parallel_sandbox_file_transfer() {
    let (alice_id, alice_pins, alice_ep) = test_endpoint("Alice");
    let (bob_id, bob_pins, bob_ep) = test_endpoint("Bob");
    alice_pins.write().unwrap().insert(bob_id.fingerprint());
    bob_pins.write().unwrap().insert(alice_id.fingerprint());

    let bob_addr = bob_ep.local_addr().unwrap();
    let srv_accept = tokio::spawn({
        let ep = bob_ep.clone();
        async move { ep.accept_pinned_session().await }
    });
    let alice_sess = alice_ep.connect_pinned(bob_addr).await.unwrap();
    let bob_sess = srv_accept.await.unwrap().unwrap();

    alice_sess
        .send_control(&Envelope::Ping { seq: 42 })
        .await
        .unwrap();
    assert_eq!(
        bob_sess.recv_control().await.unwrap(),
        Envelope::Ping { seq: 42 }
    );

    let dgram = KvmDatagram::PointerRunningTotal {
        session_epoch: 1,
        seq: 7,
        total_dx: 320,
        total_dy: -140,
    };
    alice_sess.send_datagram(&dgram).unwrap();
    assert_eq!(bob_sess.recv_datagram().await.unwrap(), dgram);

    let tmp = tempfile::tempdir().unwrap();
    let src_path = tmp.path().join("source.bin");
    let recv_root = tmp.path().join("recv");
    let sandbox = ReceiveSandbox::new(&recv_root).unwrap();
    assert!(sandbox.resolve_safe_dest("../escape.txt").is_err());
    assert!(sandbox.resolve_safe_dest("/etc/passwd").is_err());

    let payload: Vec<u8> = (0..(3 * 1024 * 1024))
        .map(|i| u8::try_from((i * 31) % 251).unwrap())
        .collect();
    let payload_len = payload.len() as u64;
    let expected_hash = *blake3::hash(&payload).as_bytes();
    tokio::fs::write(&src_path, &payload).await.unwrap();

    let transfer_id = Uuid::new_v4();
    let conn_a = alice_sess.connection().clone();
    let conn_b = bob_sess.connection().clone();
    let recv_task = tokio::spawn(async move {
        receive_file_from_connection(
            &conn_b,
            &sandbox,
            transfer_id,
            "nested/received.bin",
            payload_len,
            expected_hash,
        )
        .await
    });
    send_file_over_connection(&conn_a, transfer_id, &src_path, 4)
        .await
        .unwrap();
    let dest_path = recv_task.await.unwrap().unwrap();
    assert_eq!(tokio::fs::read(&dest_path).await.unwrap(), payload);
}

#[tokio::test]
async fn localhost_discovery_beacon_discovers_peer() {
    let id = DeviceIdentity::generate("beacon-node").unwrap();
    let ann = DiscoveryAnnouncement {
        device_id: id.device_id(),
        device_name: "Desk-A".to_string(),
        os: PeerOs::Linux,
        quic_port: 47900,
        fingerprint: id.fingerprint(),
    };

    let rx_sock = DiscoverySocket::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let tx_sock = DiscoverySocket::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let target = rx_sock.local_addr().unwrap();

    tx_sock.send_to(&ann, target).await.unwrap();
    let (heard, from_addr) = tokio::time::timeout(Duration::from_secs(2), rx_sock.recv_from())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(heard, ann);
    assert_eq!(from_addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
}
