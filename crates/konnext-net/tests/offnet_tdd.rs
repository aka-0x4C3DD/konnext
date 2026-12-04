#![allow(clippy::similar_names)]

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use bytes::Bytes;
use konnext_net::ble_transport::{
    AttChunkedStreamLink, AttMtu, AttReassembler, BlePipeTransport, KONNEXT_BLE_BULK_CHAR_UUID,
    KONNEXT_BLE_CONTROL_CHAR_UUID, KONNEXT_BLE_DATAGRAM_CHAR_UUID, KONNEXT_BLE_SERVICE_UUID,
    probe_ble_adapters, segment_att_pdu,
};
use konnext_net::error::NetError;
use konnext_net::offnet_session::{OffNetSession, OffNetSessionConfig};
use konnext_net::wifi_direct::{
    WifiDirectEndpointConfig, WifiDirectLinkDescriptor, WifiDirectListener, WifiDirectTransport,
    probe_wifi_direct,
};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{Envelope, KvmDatagram, PeerOs, decode_envelope, encode_envelope};
use konnext_proto::offnet::{OffNetRole, OffNetSpakeHello, TransportKind};
use konnext_proto::pairing::generate_sas_code;
use konnext_proto::transport::PeerTransport;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::UdpSocket;

async fn read_len_prefixed(stream: &mut DuplexStream) -> std::io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn write_len_prefixed(stream: &mut DuplexStream, payload: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(payload.len()).expect("frame fits u32");
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(payload).await?;
    stream.flush().await
}

#[tokio::test]
async fn offnet_session_duplex_pair_then_pinned_bidirectional_peer_transport() {
    let alice = DeviceIdentity::generate("Alice").unwrap();
    let bob = DeviceIdentity::generate("Bob").unwrap();
    let alice_pins = Arc::new(RwLock::new(HashSet::new()));
    let bob_pins = Arc::new(RwLock::new(HashSet::new()));
    let sas = generate_sas_code().unwrap();
    let dummy_addr: SocketAddr = "127.0.0.1:0".parse().unwrap();

    // 1. Pair and pin via SPAKE2 + OffNetAuthConfirm
    let (a_stream, b_stream) = tokio::io::duplex(8192);
    let a_cfg = OffNetSessionConfig::pair_and_pin(
        TransportKind::WifiDirect,
        OffNetRole::Initiator,
        &alice,
        sas.as_bytes().to_vec(),
        Arc::clone(&alice_pins),
        dummy_addr,
    );
    let b_cfg = OffNetSessionConfig::pair_and_pin(
        TransportKind::WifiDirect,
        OffNetRole::Responder,
        &bob,
        sas.as_bytes().to_vec(),
        Arc::clone(&bob_pins),
        dummy_addr,
    );
    let (a_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(a_stream, a_cfg),
        OffNetSession::handshake_stream(b_stream, b_cfg)
    );
    let _a_pair_sess = a_res.expect("alice pair handshake");
    let _b_pair_sess = b_res.expect("bob pair handshake");

    assert!(alice_pins.read().unwrap().contains(&bob.fingerprint()));
    assert!(bob_pins.read().unwrap().contains(&alice.fingerprint()));

    // 2. Reconnect in Pinned mode and verify full bidirectional PeerTransport
    let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
    let session_secret = b"pinned-offnet-session-token".to_vec();
    let a_pinned = OffNetSessionConfig::pinned(
        TransportKind::WifiDirect,
        OffNetRole::Initiator,
        &alice,
        session_secret.clone(),
        Arc::clone(&alice_pins),
        dummy_addr,
    );
    let b_pinned = OffNetSessionConfig::pinned(
        TransportKind::WifiDirect,
        OffNetRole::Responder,
        &bob,
        session_secret,
        Arc::clone(&bob_pins),
        dummy_addr,
    );
    let (a_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(a_stream, a_pinned),
        OffNetSession::handshake_stream(b_stream, b_pinned)
    );
    let alice_sess = a_res.expect("alice pinned handshake");
    let bob_sess = b_res.expect("bob pinned handshake");

    assert_eq!(alice_sess.info().peer_fingerprint, bob.fingerprint());
    assert_eq!(bob_sess.info().peer_fingerprint, alice.fingerprint());
    assert_eq!(alice_sess.transport_kind(), TransportKind::WifiDirect);

    alice_sess
        .send_control(&Envelope::Ping { seq: 101 })
        .await
        .unwrap();
    bob_sess
        .send_control(&Envelope::Pong { seq: 101 })
        .await
        .unwrap();
    assert_eq!(
        bob_sess.recv_control().await.unwrap(),
        Envelope::Ping { seq: 101 }
    );
    assert_eq!(
        alice_sess.recv_control().await.unwrap(),
        Envelope::Pong { seq: 101 }
    );

    let dgram = KvmDatagram::PointerRunningTotal {
        session_epoch: 3,
        seq: 19,
        total_dx: -42,
        total_dy: 84,
    };
    alice_sess.send_datagram(&dgram).unwrap();
    assert_eq!(bob_sess.recv_datagram().await.unwrap(), dgram);

    // Multi-chunk bulk (> 256 KiB MAX_OFFNET_FRAME_BYTES) + empty bulk
    let big_bulk = Bytes::from(vec![0xA5u8; 300 * 1024]);
    let big_clone = big_bulk.clone();
    let send_task = tokio::spawn(async move {
        alice_sess.send_bulk(big_clone).await.unwrap();
        alice_sess.send_bulk(Bytes::new()).await.unwrap();
        alice_sess
    });
    assert_eq!(bob_sess.recv_bulk().await.unwrap(), big_bulk);
    assert_eq!(bob_sess.recv_bulk().await.unwrap(), Bytes::new());
    let _alice_sess = send_task.await.unwrap();
}

#[tokio::test]
async fn offnet_session_rejects_wrong_sas_and_unpinned_fingerprint() {
    let alice = DeviceIdentity::generate("Alice").unwrap();
    let bob = DeviceIdentity::generate("Bob").unwrap();
    let rogue = DeviceIdentity::generate("Rogue").unwrap();
    let dummy_addr: SocketAddr = "127.0.0.1:0".parse().unwrap();

    // 1. Wrong SAS fails and leaves pins empty
    let alice_pins = Arc::new(RwLock::new(HashSet::new()));
    let bob_pins = Arc::new(RwLock::new(HashSet::new()));
    let (a_stream, b_stream) = tokio::io::duplex(8192);
    let (a_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(
            a_stream,
            OffNetSessionConfig::pair_and_pin(
                TransportKind::BleGatt,
                OffNetRole::Initiator,
                &alice,
                b"123456".to_vec(),
                Arc::clone(&alice_pins),
                dummy_addr,
            ),
        ),
        OffNetSession::handshake_stream(
            b_stream,
            OffNetSessionConfig::pair_and_pin(
                TransportKind::BleGatt,
                OffNetRole::Responder,
                &bob,
                b"654321".to_vec(),
                Arc::clone(&bob_pins),
                dummy_addr,
            ),
        )
    );
    assert!(a_res.is_err());
    assert!(b_res.is_err());
    assert!(alice_pins.read().unwrap().is_empty());
    assert!(bob_pins.read().unwrap().is_empty());

    // 2. Unpinned rogue peer is rejected even if it knows the shared credential
    let bob_only_alice = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));
    let rogue_pins = Arc::new(RwLock::new(HashSet::from([bob.fingerprint()])));
    let (r_stream, b_stream) = tokio::io::duplex(8192);
    let (r_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(
            r_stream,
            OffNetSessionConfig::pinned(
                TransportKind::WifiDirect,
                OffNetRole::Initiator,
                &rogue,
                b"shared-secret".to_vec(),
                rogue_pins,
                dummy_addr,
            ),
        ),
        OffNetSession::handshake_stream(
            b_stream,
            OffNetSessionConfig::pinned(
                TransportKind::WifiDirect,
                OffNetRole::Responder,
                &bob,
                b"shared-secret".to_vec(),
                bob_only_alice,
                dummy_addr,
            ),
        )
    );
    assert!(r_res.is_err());
    assert!(b_res.is_err());
}

#[tokio::test]
async fn offnet_session_rejects_mitm_fingerprint_tamper_and_transport_mismatch() {
    let alice = DeviceIdentity::generate("Alice").unwrap();
    let bob = DeviceIdentity::generate("Bob").unwrap();
    let dummy_addr: SocketAddr = "127.0.0.1:0".parse().unwrap();

    // 1. MITM tampers with sender_fingerprint in OffNetSpakeHello during pairing
    let (a_stream, mut mitm_a) = tokio::io::duplex(8192);
    let (mut mitm_b, b_stream) = tokio::io::duplex(8192);
    let mitm_task = tokio::spawn(async move {
        let raw_a = read_len_prefixed(&mut mitm_a).await.unwrap();
        let raw_b = read_len_prefixed(&mut mitm_b).await.unwrap();
        let mut env_a = decode_envelope(&raw_a).unwrap();
        if let Envelope::OffNetSpakeHello(ref mut hello) = env_a {
            hello.sender_fingerprint = CertFingerprint([0xFF; 32]);
        }
        let forged_a = encode_envelope(&env_a).unwrap();
        write_len_prefixed(&mut mitm_b, &forged_a).await.unwrap();
        write_len_prefixed(&mut mitm_a, &raw_b).await.unwrap();

        let _ = tokio::io::copy_bidirectional(&mut mitm_a, &mut mitm_b).await;
    });

    let alice_pins = Arc::new(RwLock::new(HashSet::new()));
    let bob_pins = Arc::new(RwLock::new(HashSet::new()));
    let (a_res, b_res) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            OffNetSession::handshake_stream(
                a_stream,
                OffNetSessionConfig::pair_and_pin(
                    TransportKind::WifiDirect,
                    OffNetRole::Initiator,
                    &alice,
                    b"998877".to_vec(),
                    Arc::clone(&alice_pins),
                    dummy_addr,
                ),
            ),
            OffNetSession::handshake_stream(
                b_stream,
                OffNetSessionConfig::pair_and_pin(
                    TransportKind::WifiDirect,
                    OffNetRole::Responder,
                    &bob,
                    b"998877".to_vec(),
                    Arc::clone(&bob_pins),
                    dummy_addr,
                ),
            )
        )
    })
    .await
    .expect("mitm handshake test timed out");
    assert!(a_res.is_err());
    assert!(b_res.is_err());
    assert!(alice_pins.read().unwrap().is_empty());
    assert!(bob_pins.read().unwrap().is_empty());
    mitm_task.abort();

    // 2. TransportKind mismatch rejected
    let pins_a = Arc::new(RwLock::new(HashSet::from([bob.fingerprint()])));
    let pins_b = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));
    let (a_stream, b_stream) = tokio::io::duplex(8192);
    let (a_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(
            a_stream,
            OffNetSessionConfig::pinned(
                TransportKind::BleGatt,
                OffNetRole::Initiator,
                &alice,
                b"secret".to_vec(),
                pins_a,
                dummy_addr,
            ),
        ),
        OffNetSession::handshake_stream(
            b_stream,
            OffNetSessionConfig::pinned(
                TransportKind::WifiDirect,
                OffNetRole::Responder,
                &bob,
                b"secret".to_vec(),
                pins_b,
                dummy_addr,
            ),
        )
    );
    assert!(a_res.is_err());
    assert!(b_res.is_err());
    let _ = OffNetSpakeHello {
        protocol_version: 1,
        transport: TransportKind::BleGatt,
        sender_fingerprint: alice.fingerprint(),
        session_nonce: [0; 32],
        spake_msg: vec![1],
    };
}

#[tokio::test]
async fn offnet_session_rejects_tampered_ciphertext_and_replayed_stream_frame() {
    let alice = DeviceIdentity::generate("Alice").unwrap();
    let bob = DeviceIdentity::generate("Bob").unwrap();
    let dummy_addr: SocketAddr = "127.0.0.1:0".parse().unwrap();

    // 1. Tampered ciphertext frame fails AEAD on receive
    let (a_stream, mut mitm_a) = tokio::io::duplex(16 * 1024);
    let (mut mitm_b, b_stream) = tokio::io::duplex(16 * 1024);
    let tamper_proxy = tokio::spawn(async move {
        // Relay 2 handshake frames each way (Hello + AuthConfirm)
        for _ in 0..2 {
            let a_to_b = read_len_prefixed(&mut mitm_a).await.unwrap();
            let b_to_a = read_len_prefixed(&mut mitm_b).await.unwrap();
            write_len_prefixed(&mut mitm_b, &a_to_b).await.unwrap();
            write_len_prefixed(&mut mitm_a, &b_to_a).await.unwrap();
        }
        // Intercept first post-handshake encrypted frame and flip a ciphertext byte
        let mut frame = read_len_prefixed(&mut mitm_a).await.unwrap();
        let last = frame.len() - 1;
        frame[last] ^= 0x5A;
        write_len_prefixed(&mut mitm_b, &frame).await.unwrap();
    });

    let (a_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(
            a_stream,
            OffNetSessionConfig::exact_peer(
                TransportKind::WifiDirect,
                OffNetRole::Initiator,
                &alice,
                b"secret".to_vec(),
                bob.fingerprint(),
                dummy_addr,
            ),
        ),
        OffNetSession::handshake_stream(
            b_stream,
            OffNetSessionConfig::exact_peer(
                TransportKind::WifiDirect,
                OffNetRole::Responder,
                &bob,
                b"secret".to_vec(),
                alice.fingerprint(),
                dummy_addr,
            ),
        )
    );
    let alice_sess = a_res.unwrap();
    let bob_sess = b_res.unwrap();
    alice_sess
        .send_control(&Envelope::Ping { seq: 7 })
        .await
        .unwrap();
    assert!(bob_sess.recv_control().await.is_err());
    tamper_proxy.await.unwrap();

    // 2. Replayed stream frame fails ReplayWindow64
    let (a_stream, mut mitm_a) = tokio::io::duplex(16 * 1024);
    let (mut mitm_b, b_stream) = tokio::io::duplex(16 * 1024);
    let replay_proxy = tokio::spawn(async move {
        for _ in 0..2 {
            let a_to_b = read_len_prefixed(&mut mitm_a).await.unwrap();
            let b_to_a = read_len_prefixed(&mut mitm_b).await.unwrap();
            write_len_prefixed(&mut mitm_b, &a_to_b).await.unwrap();
            write_len_prefixed(&mut mitm_a, &b_to_a).await.unwrap();
        }
        let frame = read_len_prefixed(&mut mitm_a).await.unwrap();
        write_len_prefixed(&mut mitm_b, &frame).await.unwrap();
        write_len_prefixed(&mut mitm_b, &frame).await.unwrap();
    });

    let (a_res, b_res) = tokio::join!(
        OffNetSession::handshake_stream(
            a_stream,
            OffNetSessionConfig::exact_peer(
                TransportKind::WifiDirect,
                OffNetRole::Initiator,
                &alice,
                b"secret".to_vec(),
                bob.fingerprint(),
                dummy_addr,
            ),
        ),
        OffNetSession::handshake_stream(
            b_stream,
            OffNetSessionConfig::exact_peer(
                TransportKind::WifiDirect,
                OffNetRole::Responder,
                &bob,
                b"secret".to_vec(),
                alice.fingerprint(),
                dummy_addr,
            ),
        )
    );
    let alice_sess = a_res.unwrap();
    let bob_sess = b_res.unwrap();
    alice_sess
        .send_control(&Envelope::Ping { seq: 8 })
        .await
        .unwrap();
    assert_eq!(
        bob_sess.recv_control().await.unwrap(),
        Envelope::Ping { seq: 8 }
    );
    assert!(bob_sess.recv_control().await.is_err());
    replay_proxy.await.unwrap();
}

#[test]
fn ble_att_mtu_segmentation_reassembly_bounds_and_interleaving() {
    assert!(AttMtu::from_att_mtu(22).is_err());
    assert!(AttMtu::from_payload_bytes(19).is_err());
    assert!(AttMtu::from_payload_bytes(513).is_err());

    let mtu23 = AttMtu::from_att_mtu(23).unwrap();
    assert_eq!(mtu23.max_chunk_bytes(), 20);
    let mtu185 = AttMtu::from_att_mtu(185).unwrap();
    assert_eq!(mtu185.max_chunk_bytes(), 182);
    let mtu515 = AttMtu::from_att_mtu(515).unwrap();
    assert_eq!(mtu515.max_chunk_bytes(), 512);

    // Confirm all Konnext BLE UUIDs are distinct
    let uuids = [
        KONNEXT_BLE_SERVICE_UUID,
        KONNEXT_BLE_CONTROL_CHAR_UUID,
        KONNEXT_BLE_DATAGRAM_CHAR_UUID,
        KONNEXT_BLE_BULK_CHAR_UUID,
    ];
    let unique: HashSet<_> = uuids.into_iter().collect();
    assert_eq!(unique.len(), 4);

    // Segment + reassemble across 20B and 182B chunks with interleaved msg_ids
    let pdu_a: Vec<u8> = (0..311).map(|i| u8::try_from(i % 251).unwrap()).collect();
    let pdu_b: Vec<u8> = (0..417)
        .map(|i| u8::try_from((i * 7) % 251).unwrap())
        .collect();
    let segs_a = segment_att_pdu(1, mtu23.max_chunk_bytes(), &pdu_a).unwrap();
    let segs_b = segment_att_pdu(2, mtu185.max_chunk_bytes(), &pdu_b).unwrap();
    assert!(segs_a.iter().all(|s| s.len() <= 20));
    assert!(segs_b.iter().all(|s| s.len() <= 182));

    let mut reassembler = AttReassembler::default();
    let mut out_a = None;
    let mut out_b = None;
    let max_len = segs_a.len().max(segs_b.len());
    for idx in 0..max_len {
        if let Some(s) = segs_a.get(idx)
            && let Some(done) = reassembler.push_chunk(s).unwrap()
        {
            out_a = Some(done);
        }
        if let Some(s) = segs_b.get(idx)
            && let Some(done) = reassembler.push_chunk(s).unwrap()
        {
            out_b = Some(done);
        }
    }
    assert_eq!(out_a.as_deref(), Some(pdu_a.as_slice()));
    assert_eq!(out_b.as_deref(), Some(pdu_b.as_slice()));

    // Out-of-order segment rejected
    let mut bad_reassembler = AttReassembler::default();
    assert!(bad_reassembler.push_chunk(&segs_a[0]).unwrap().is_none());
    assert!(bad_reassembler.push_chunk(&segs_a[2]).is_err());

    // Oversized length / empty / bad flags rejected
    assert!(bad_reassembler.push_chunk(&[0x03, 0, 9]).is_err());
    assert!(
        bad_reassembler
            .push_chunk(&[0xFF, 0, 9, 0, 0, 0, 0, 0, 1, 42])
            .is_err()
    );
}

async fn assert_ble_duplex_roundtrip(alice: &DeviceIdentity, bob: &DeviceIdentity, att_mtu: u16) {
    let mtu = AttMtu::from_att_mtu(att_mtu).unwrap();
    let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
    let a_link = Arc::new(AttChunkedStreamLink::new(a_stream, mtu));
    let b_link = Arc::new(AttChunkedStreamLink::new(b_stream, mtu));

    let pins_a = Arc::new(RwLock::new(HashSet::from([bob.fingerprint()])));
    let pins_b = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();

    let cfg_a = OffNetSessionConfig::pinned(
        TransportKind::BleGatt,
        OffNetRole::Initiator,
        alice,
        b"ble-pair-secret".to_vec(),
        pins_a,
        addr,
    );
    let cfg_b = OffNetSessionConfig::pinned(
        TransportKind::BleGatt,
        OffNetRole::Responder,
        bob,
        b"ble-pair-secret".to_vec(),
        pins_b,
        addr,
    );

    let (a_res, b_res) = tokio::join!(
        BlePipeTransport::handshake_link(a_link, cfg_a, mtu, Some("AA:BB:CC:DD:EE:01".to_string())),
        BlePipeTransport::handshake_link(b_link, cfg_b, mtu, Some("AA:BB:CC:DD:EE:02".to_string()))
    );
    let alice_ble = a_res.expect("alice BLE handshake");
    let bob_ble = b_res.expect("bob BLE handshake");

    assert_eq!(alice_ble.transport_kind(), TransportKind::BleGatt);
    assert_eq!(alice_ble.att_mtu(), att_mtu);
    assert_eq!(alice_ble.info().peer_fingerprint, bob.fingerprint());

    let ctrl_msg = Envelope::Hello {
        protocol_version: 1,
        device_id: alice.device_id(),
        device_name: format!("BLE-{att_mtu}"),
        os: PeerOs::Linux,
    };
    alice_ble.send_control(&ctrl_msg).await.unwrap();
    assert_eq!(bob_ble.recv_control().await.unwrap(), ctrl_msg);

    let dgram = KvmDatagram::PointerRunningTotal {
        session_epoch: 9,
        seq: 3,
        total_dx: 12,
        total_dy: -8,
    };
    alice_ble.send_datagram(&dgram).unwrap();
    assert_eq!(bob_ble.recv_datagram().await.unwrap(), dgram);

    let payload = Bytes::from(vec![0x4Cu8; 4_096]);
    alice_ble.send_bulk(payload.clone()).await.unwrap();
    assert_eq!(bob_ble.recv_bulk().await.unwrap(), payload);
}

#[tokio::test]
async fn ble_pipe_transport_over_att_chunked_duplex_23b_and_185b_mtu() {
    let alice = DeviceIdentity::generate("Alice-BLE").unwrap();
    let bob = DeviceIdentity::generate("Bob-BLE").unwrap();

    assert_ble_duplex_roundtrip(&alice, &bob, 23).await;
    assert_ble_duplex_roundtrip(&alice, &bob, 185).await;

    // Even if BLE MAC matches an expected peer string, unpinned fingerprint MUST fail
    let rogue = DeviceIdentity::generate("Rogue-BLE").unwrap();
    let mtu = AttMtu::from_att_mtu(185).unwrap();
    let (r_stream, b_stream) = tokio::io::duplex(8192);
    let r_link = Arc::new(AttChunkedStreamLink::new(r_stream, mtu));
    let b_link = Arc::new(AttChunkedStreamLink::new(b_stream, mtu));
    let bob_pins = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));
    let rogue_pins = Arc::new(RwLock::new(HashSet::from([bob.fingerprint()])));
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();

    let (r_res, b_res) = tokio::join!(
        BlePipeTransport::handshake_link(
            r_link,
            OffNetSessionConfig::pinned(
                TransportKind::BleGatt,
                OffNetRole::Initiator,
                &rogue,
                b"ble-pair-secret".to_vec(),
                rogue_pins,
                addr,
            ),
            mtu,
            Some("AA:BB:CC:DD:EE:01".to_string()),
        ),
        BlePipeTransport::handshake_link(
            b_link,
            OffNetSessionConfig::pinned(
                TransportKind::BleGatt,
                OffNetRole::Responder,
                &bob,
                b"ble-pair-secret".to_vec(),
                bob_pins,
                addr,
            ),
            mtu,
            Some("AA:BB:CC:DD:EE:01".to_string()),
        )
    );
    assert!(r_res.is_err());
    assert!(b_res.is_err());
}

#[tokio::test]
async fn wifi_direct_loopback_tcp_udp_transport_and_forged_udp_drop() {
    let alice = Arc::new(DeviceIdentity::generate("Alice-P2P").unwrap());
    let bob = Arc::new(DeviceIdentity::generate("Bob-P2P").unwrap());
    let alice_pins = Arc::new(RwLock::new(HashSet::new()));
    let bob_pins = Arc::new(RwLock::new(HashSet::new()));

    let sas = generate_sas_code().unwrap();
    let listener = WifiDirectListener::bind(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        WifiDirectEndpointConfig::new(Arc::clone(&bob), Arc::clone(&bob_pins)),
        Some(WifiDirectLinkDescriptor {
            ssid: Some("DIRECT-Konnext-Test".to_string()),
            interface: "lo".to_string(),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        }),
    )
    .await
    .unwrap();
    let listen_addr = listener.local_tcp_addr().unwrap();

    let (bob_res, alice_res) = tokio::join!(
        listener.accept_pairing(sas.clone()),
        WifiDirectTransport::pair_with(
            listen_addr,
            WifiDirectEndpointConfig::new(Arc::clone(&alice), Arc::clone(&alice_pins)),
            sas,
            Some(WifiDirectLinkDescriptor {
                ssid: Some("DIRECT-Konnext-Test".to_string()),
                interface: "lo".to_string(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            }),
        )
    );
    let alice_p2p = alice_res.unwrap();
    let bob_p2p = bob_res.unwrap();

    assert_eq!(alice_p2p.transport_kind(), TransportKind::WifiDirect);
    assert!(alice_pins.read().unwrap().contains(&bob.fingerprint()));
    assert!(bob_pins.read().unwrap().contains(&alice.fingerprint()));

    alice_p2p
        .send_control(&Envelope::Ping { seq: 55 })
        .await
        .unwrap();
    assert_eq!(
        bob_p2p.recv_control().await.unwrap(),
        Envelope::Ping { seq: 55 }
    );

    let dgram = KvmDatagram::PointerRunningTotal {
        session_epoch: 4,
        seq: 1,
        total_dx: 500,
        total_dy: -200,
    };
    alice_p2p.send_datagram(&dgram).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), bob_p2p.recv_datagram())
            .await
            .unwrap()
            .unwrap(),
        dgram
    );

    let rogue_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    rogue_udp
        .send_to(
            b"\x02\x40\x00\x00\x00\x00\x00\x00\x00forged-udp-packet",
            bob_p2p.local_udp_addr(),
        )
        .await
        .unwrap();

    let dgram2 = KvmDatagram::PointerRunningTotal {
        session_epoch: 4,
        seq: 2,
        total_dx: 10,
        total_dy: 20,
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    alice_p2p.send_datagram(&dgram2).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), bob_p2p.recv_datagram())
            .await
            .unwrap()
            .unwrap(),
        dgram2
    );
    assert!(bob_p2p.rejected_frames_count() >= 1);

    let bulk_data = Bytes::from(vec![0x7Eu8; 280 * 1024]);
    alice_p2p.send_bulk(bulk_data.clone()).await.unwrap();
    assert_eq!(bob_p2p.recv_bulk().await.unwrap(), bulk_data);
}

#[tokio::test]
async fn wifi_direct_rejects_public_ip_and_unpinned_peer_despite_matching_ssid() {
    let alice = Arc::new(DeviceIdentity::generate("Alice-Pin").unwrap());
    let bob = Arc::new(DeviceIdentity::generate("Bob-Pin").unwrap());
    let rogue = Arc::new(DeviceIdentity::generate("Rogue-Pin").unwrap());

    let public_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 47950);
    let blocked = WifiDirectTransport::pair_with(
        public_addr,
        WifiDirectEndpointConfig::new(Arc::clone(&alice), Arc::new(RwLock::new(HashSet::new()))),
        "123456".to_string(),
        None,
    )
    .await;
    assert!(matches!(blocked, Err(NetError::AddressBlocked(_))));

    let bob_pins = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));
    let ssid_meta = Some(WifiDirectLinkDescriptor {
        ssid: Some("DIRECT-Konnext-Test".to_string()),
        interface: "lo".to_string(),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
    });
    let listener = WifiDirectListener::bind(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        WifiDirectEndpointConfig::new(Arc::clone(&bob), bob_pins),
        ssid_meta.clone(),
    )
    .await
    .unwrap();
    let listen_addr = listener.local_tcp_addr().unwrap();

    let (srv_res, rogue_err) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            listener.accept_pinned(b"wfd-cred".to_vec()),
            WifiDirectTransport::connect_pinned(
                listen_addr,
                WifiDirectEndpointConfig::new(
                    rogue,
                    Arc::new(RwLock::new(HashSet::from([bob.fingerprint()])))
                ),
                b"wfd-cred".to_vec(),
                ssid_meta,
            )
        )
    })
    .await
    .expect("pinned rejection timed out");
    assert!(rogue_err.is_err());
    assert!(srv_res.is_err());
}

async fn forward_one_udp_datagram(
    alice_p2p: &WifiDirectTransport,
    bob_p2p: &WifiDirectTransport,
    relay: &UdpSocket,
    bob_udp_addr: SocketAddr,
    seq: u64,
) {
    let d = KvmDatagram::PointerRunningTotal {
        session_epoch: 1,
        seq,
        total_dx: i64::try_from(seq).unwrap(),
        total_dy: 0,
    };
    alice_p2p.send_datagram(&d).unwrap();
    let mut buf = [0u8; 2048];
    let (len, _) = tokio::time::timeout(Duration::from_secs(2), relay.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    relay.send_to(&buf[..len], bob_udp_addr).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(2), bob_p2p.recv_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, d);
}

#[tokio::test]
async fn wifi_direct_udp_proxy_tests_out_of_order_replay_and_stale_window() {
    let alice = Arc::new(DeviceIdentity::generate("Alice-UDP").unwrap());
    let bob = Arc::new(DeviceIdentity::generate("Bob-UDP").unwrap());
    let alice_pins = Arc::new(RwLock::new(HashSet::from([bob.fingerprint()])));
    let bob_pins = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));

    let listener = WifiDirectListener::bind(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        WifiDirectEndpointConfig::new(Arc::clone(&bob), bob_pins),
        None,
    )
    .await
    .unwrap();
    let listen_addr = listener.local_tcp_addr().unwrap();

    let (alice_res, bob_res) = tokio::join!(
        WifiDirectTransport::connect_pinned(
            listen_addr,
            WifiDirectEndpointConfig::new(Arc::clone(&alice), alice_pins),
            b"udp-reorder-secret".to_vec(),
            None,
        ),
        listener.accept_pinned(b"udp-reorder-secret".to_vec())
    );
    let alice_p2p = alice_res.unwrap();
    let bob_p2p = bob_res.unwrap();

    let relay_from_alice = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let bob_udp_addr = bob_p2p.local_udp_addr();
    alice_p2p
        .set_peer_udp_addr(relay_from_alice.local_addr().unwrap())
        .unwrap();

    let dgrams: Vec<KvmDatagram> = (1..=4u64)
        .map(|seq| KvmDatagram::PointerRunningTotal {
            session_epoch: 1,
            seq,
            total_dx: i64::try_from(seq).unwrap() * 10,
            total_dy: 0,
        })
        .collect();
    for d in &dgrams {
        alice_p2p.send_datagram(d).unwrap();
    }

    let mut captured = Vec::with_capacity(4);
    let mut buf = [0u8; 2048];
    for _ in 0..4 {
        let (len, _) =
            tokio::time::timeout(Duration::from_secs(2), relay_from_alice.recv_from(&mut buf))
                .await
                .unwrap()
                .unwrap();
        captured.push(buf[..len].to_vec());
    }

    for idx in [3usize, 1, 0, 2] {
        relay_from_alice
            .send_to(&captured[idx], bob_udp_addr)
            .await
            .unwrap();
    }
    let mut received = Vec::with_capacity(4);
    for _ in 0..4 {
        received.push(
            tokio::time::timeout(Duration::from_secs(2), bob_p2p.recv_datagram())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    assert_eq!(received, vec![dgrams[3], dgrams[1], dgrams[0], dgrams[2]]);

    // Duplicate replay rejected
    let before_dup = bob_p2p.rejected_frames_count();
    relay_from_alice
        .send_to(&captured[1], bob_udp_addr)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(bob_p2p.rejected_frames_count(), before_dup + 1);

    // Advance window by 66 packets, then stale replay rejected
    for seq in 5..=70u64 {
        forward_one_udp_datagram(&alice_p2p, &bob_p2p, &relay_from_alice, bob_udp_addr, seq).await;
    }
    let before_stale = bob_p2p.rejected_frames_count();
    relay_from_alice
        .send_to(&captured[0], bob_udp_addr)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(bob_p2p.rejected_frames_count(), before_stale + 1);
}

#[tokio::test]
async fn os_offnet_adapter_and_dbus_probes_honest_on_headless_and_live_hosts() {
    match probe_ble_adapters().await {
        Ok(adapters) => {
            for adapter in adapters {
                assert_ne!(adapter.backend, "");
                assert_ne!(adapter.info, "");
            }
        }
        Err(err) => {
            assert!(
                matches!(
                    err,
                    NetError::Bluetooth(_) | NetError::Discovery(_) | NetError::Unavailable(_)
                ),
                "unexpected BLE probe error variant: {err}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    {
        match konnext_net::ble_transport::probe_bluez_dbus_adapters().await {
            Ok(adapters) => {
                for adapter in adapters {
                    assert_ne!(adapter.object_path, "");
                }
            }
            Err(err) => {
                assert!(
                    matches!(
                        err,
                        NetError::Bluetooth(_) | NetError::Discovery(_) | NetError::Unavailable(_)
                    ),
                    "unexpected BlueZ D-Bus probe error: {err}"
                );
            }
        }
    }

    match probe_wifi_direct().await {
        Ok(caps) => {
            assert_ne!(caps.backend, "");
        }
        Err(err) => {
            assert!(
                matches!(
                    err,
                    NetError::WifiDirect(_) | NetError::Discovery(_) | NetError::Unavailable(_)
                ),
                "unexpected Wi-Fi Direct probe error variant: {err}"
            );
        }
    }
}
