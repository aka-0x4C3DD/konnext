use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use konnext_net::error::NetError;
use konnext_net::phonenet::{
    PhoneNetExitForwarder, PhoneNetFrame, PhoneNetLocalProxy, PhoneNetPacketBridge,
    PhoneNetSsrfPolicy, build_ipv4_udp_packet, parse_ipv4_packet,
};
use konnext_net::usb_adb::{AdbClient, AdbDeviceEntry, UsbKeyboardPassthrough};
use konnext_proto::message::Envelope;
use konnext_proto::mobile::{
    MAX_PHONENET_DATA_BYTES, PhoneNetOpen, PhoneNetProtocol, UsbKeyboardHidEvent,
};
use konnext_proto::{Capability, CapabilitySet};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;
use uuid::Uuid;

async fn spawn_tcp_echo_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    addr
}

async fn spawn_udp_echo_server() -> SocketAddr {
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else {
                break;
            };
            let _ = sock.send_to(&buf[..n], from).await;
        }
    });
    addr
}

#[tokio::test]
async fn phonenet_socks5_connect_and_http_connect_echo_including_large_chunks() {
    let tcp_echo_addr = spawn_tcp_echo_server().await;

    let mut granted = CapabilitySet::default_desk();
    granted.grant(Capability::PhoneNet);
    let caps = Arc::new(RwLock::new(granted));

    let (desktop_to_phone_tx, desktop_to_phone_rx) = mpsc::channel::<Envelope>(128);
    let (phone_to_desktop_tx, phone_to_desktop_rx) = mpsc::channel::<Envelope>(128);

    let policy = PhoneNetSsrfPolicy::loopback_for_tests(&[tcp_echo_addr.port()]);
    let exit = PhoneNetExitForwarder::spawn(
        Arc::clone(&caps),
        policy,
        true,
        desktop_to_phone_rx,
        phone_to_desktop_tx,
    );

    let proxy = PhoneNetLocalProxy::spawn(
        "127.0.0.1:0".parse().unwrap(),
        desktop_to_phone_tx,
        phone_to_desktop_rx,
    )
    .await
    .unwrap();
    let proxy_addr = proxy.local_addr();

    // 1. SOCKS5 CONNECT with payload > MAX_PHONENET_DATA_BYTES (chunked across multiple frames)
    let mut socks = tokio::net::TcpStream::connect(proxy_addr).await.unwrap();
    socks.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut method_rep = [0u8; 2];
    socks.read_exact(&mut method_rep).await.unwrap();
    assert_eq!(method_rep, [0x05, 0x00]);

    let SocketAddr::V4(v4) = tcp_echo_addr else {
        panic!("expected v4");
    };
    let mut req = vec![0x05, 0x01, 0x00, 0x01];
    req.extend_from_slice(&v4.ip().octets());
    req.extend_from_slice(&v4.port().to_be_bytes());
    socks.write_all(&req).await.unwrap();

    let mut rep = [0u8; 10];
    socks.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[0], 0x05);
    assert_eq!(rep[1], 0x00);

    let large_payload: Vec<u8> = (0..(MAX_PHONENET_DATA_BYTES + 4096))
        .map(|i| u8::try_from((i * 17) % 251).unwrap())
        .collect();
    socks.write_all(&large_payload).await.unwrap();
    let mut echoed = vec![0u8; large_payload.len()];
    tokio::time::timeout(Duration::from_secs(5), socks.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(echoed, large_payload);
    drop(socks);

    // 2. HTTP CONNECT with pipelined payload
    let mut http = tokio::net::TcpStream::connect(proxy_addr).await.unwrap();
    let connect_req = format!(
        "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        tcp_echo_addr.port(),
        tcp_echo_addr.port()
    );
    http.write_all(connect_req.as_bytes()).await.unwrap();

    let mut header_buf = [0u8; 64];
    let mut total_hdr = 0usize;
    loop {
        let n = http.read(&mut header_buf[total_hdr..]).await.unwrap();
        assert!(n > 0);
        total_hdr += n;
        if header_buf[..total_hdr].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let header_str = std::str::from_utf8(&header_buf[..total_hdr]).unwrap();
    assert!(header_str.starts_with("HTTP/1.1 200"));

    let msg = b"hello-over-http-connect-phonenet";
    http.write_all(msg).await.unwrap();
    let mut http_echo = vec![0u8; msg.len()];
    tokio::time::timeout(Duration::from_secs(5), http.read_exact(&mut http_echo))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&http_echo, msg);

    drop(http);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let exit_stat = exit.snapshot_status();
    assert!(exit_stat.bytes_tx >= large_payload.len() as u64);
    assert!(exit_stat.bytes_rx >= large_payload.len() as u64);
    let proxy_stat = proxy.latest_status();
    assert!(proxy_stat.bytes_tx >= large_payload.len() as u64);
    assert!(proxy_stat.bytes_rx >= large_payload.len() as u64);

    proxy.shutdown().await;
    exit.shutdown().await;
}

#[tokio::test]
async fn phonenet_socks5_udp_associate_echoes_real_datagrams() {
    let udp_echo_addr = spawn_udp_echo_server().await;

    let mut granted = CapabilitySet::default_desk();
    granted.grant(Capability::PhoneNet);
    let caps = Arc::new(RwLock::new(granted));

    let (desktop_to_phone_tx, desktop_to_phone_rx) = mpsc::channel::<Envelope>(128);
    let (phone_to_desktop_tx, phone_to_desktop_rx) = mpsc::channel::<Envelope>(128);

    let policy = PhoneNetSsrfPolicy::loopback_for_tests(&[udp_echo_addr.port()]);
    let exit =
        PhoneNetExitForwarder::spawn(caps, policy, true, desktop_to_phone_rx, phone_to_desktop_tx);
    let proxy = PhoneNetLocalProxy::spawn(
        "127.0.0.1:0".parse().unwrap(),
        desktop_to_phone_tx,
        phone_to_desktop_rx,
    )
    .await
    .unwrap();

    let mut ctrl = tokio::net::TcpStream::connect(proxy.local_addr())
        .await
        .unwrap();
    ctrl.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut method_rep = [0u8; 2];
    ctrl.read_exact(&mut method_rep).await.unwrap();
    assert_eq!(method_rep, [0x05, 0x00]);

    // UDP ASSOCIATE with 0.0.0.0:0
    ctrl.write_all(&[0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let mut rep = [0u8; 10];
    ctrl.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[0], 0x05);
    assert_eq!(rep[1], 0x00);
    assert_eq!(rep[3], 0x01);
    let relay_ip = Ipv4Addr::new(rep[4], rep[5], rep[6], rep[7]);
    let relay_port = u16::from_be_bytes([rep[8], rep[9]]);
    let relay_addr = SocketAddr::new(IpAddr::V4(relay_ip), relay_port);

    let client_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let SocketAddr::V4(target_v4) = udp_echo_addr else {
        panic!("expected v4");
    };
    let mut pkt = vec![0x00, 0x00, 0x00, 0x01];
    pkt.extend_from_slice(&target_v4.ip().octets());
    pkt.extend_from_slice(&target_v4.port().to_be_bytes());
    pkt.extend_from_slice(b"udp-phonenet-ping");

    client_udp.send_to(&pkt, relay_addr).await.unwrap();
    let mut recv_buf = [0u8; 2048];
    let (n, _) = tokio::time::timeout(Duration::from_secs(5), client_udp.recv_from(&mut recv_buf))
        .await
        .unwrap()
        .unwrap();
    assert!(n > 10);
    assert_eq!(&recv_buf[..4], &[0x00, 0x00, 0x00, 0x01]);
    assert_eq!(&recv_buf[10..n], b"udp-phonenet-ping");

    drop(ctrl);
    proxy.shutdown().await;
    exit.shutdown().await;
}

#[tokio::test]
async fn phonenet_ssrf_guard_and_capability_enforcement_block_unauthorized_and_metadata() {
    let strict = PhoneNetSsrfPolicy::strict();
    for (host, port) in [
        ("127.0.0.1", 80),
        ("::1", 80),
        ("169.254.169.254", 80),
        ("fe80::1", 80),
        ("0.0.0.0", 80),
        ("10.0.0.1", 443),
        ("192.168.1.1", 443),
        ("::ffff:169.254.169.254", 80),
        ("::ffff:127.0.0.1", 80),
        ("localhost", 8080),
    ] {
        assert!(
            matches!(
                strict.check_host_literal(host, port),
                Err(NetError::AddressBlocked(_) | NetError::PhoneNet(_))
            ),
            "expected SSRF rejection for {host}:{port}"
        );
    }

    // Even with loopback test allowlist on port 9000, metadata IP 169.254.169.254:80 MUST be blocked
    let loopback_only = PhoneNetSsrfPolicy::loopback_for_tests(&[9000]);
    assert!(
        loopback_only
            .check_host_literal("169.254.169.254", 80)
            .is_err()
    );

    // Capability::PhoneNet enforcement over real multiplexed channel
    let caps = Arc::new(RwLock::new(CapabilitySet::default_desk())); // NO PhoneNet!
    let (to_phone_tx, to_phone_rx) = mpsc::channel::<Envelope>(32);
    let (to_desktop_tx, mut to_desktop_rx) = mpsc::channel::<Envelope>(32);

    let exit = PhoneNetExitForwarder::spawn(
        Arc::clone(&caps),
        loopback_only.clone(),
        true,
        to_phone_rx,
        to_desktop_tx,
    );

    let denied_id = Uuid::new_v4();
    to_phone_tx
        .send(Envelope::PhoneNetOpen(PhoneNetOpen {
            stream_id: denied_id,
            protocol: PhoneNetProtocol::Tcp,
            target_host: "127.0.0.1".to_string(),
            target_port: 9000,
        }))
        .await
        .unwrap();

    let reply = tokio::time::timeout(Duration::from_secs(2), to_desktop_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match reply {
        Envelope::PhoneNetClose(c) => {
            assert_eq!(c.stream_id, denied_id);
            assert!(c.reason.as_deref().is_some_and(|r| r.contains("PhoneNet")));
        }
        other => panic!("expected PhoneNetClose for missing capability, got {other:?}"),
    }

    // Now grant PhoneNet, but send 169.254.169.254:80 -> SSRF close!
    caps.write().unwrap().grant(Capability::PhoneNet);
    let ssrf_id = Uuid::new_v4();
    to_phone_tx
        .send(Envelope::PhoneNetOpen(PhoneNetOpen {
            stream_id: ssrf_id,
            protocol: PhoneNetProtocol::Tcp,
            target_host: "169.254.169.254".to_string(),
            target_port: 80,
        }))
        .await
        .unwrap();

    let ssrf_reply = tokio::time::timeout(Duration::from_secs(2), to_desktop_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match ssrf_reply {
        Envelope::PhoneNetClose(c) => {
            assert_eq!(c.stream_id, ssrf_id);
            assert!(c.reason.as_deref().is_some_and(|r| r.contains("SSRF")));
        }
        other => panic!("expected PhoneNetClose for SSRF target, got {other:?}"),
    }
    exit.shutdown().await;
}

#[tokio::test]
async fn phonenet_proxy_rejects_ssrf_revocation_nonloopback_and_packet_bridge() {
    let mut granted = CapabilitySet::default_desk();
    granted.grant(Capability::PhoneNet);
    let caps = Arc::new(RwLock::new(granted));
    let loopback_only = PhoneNetSsrfPolicy::loopback_for_tests(&[9000]);

    let (p_out_tx, p_out_rx) = mpsc::channel::<Envelope>(32);
    let (p_in_tx, p_in_rx) = mpsc::channel::<Envelope>(32);
    let exit_e2e = PhoneNetExitForwarder::spawn(
        Arc::clone(&caps),
        loopback_only,
        true,
        p_out_rx,
        p_in_tx.clone(),
    );
    let proxy_e2e = PhoneNetLocalProxy::spawn("127.0.0.1:0".parse().unwrap(), p_out_tx, p_in_rx)
        .await
        .unwrap();

    let mut ssrf_http = tokio::net::TcpStream::connect(proxy_e2e.local_addr())
        .await
        .unwrap();
    ssrf_http
        .write_all(b"CONNECT 169.254.169.254:80 HTTP/1.1\r\nHost: 169.254.169.254:80\r\n\r\n")
        .await
        .unwrap();
    let mut http_buf = [0u8; 128];
    let n_hdr = ssrf_http.read(&mut http_buf).await.unwrap();
    assert!(
        std::str::from_utf8(&http_buf[..n_hdr])
            .unwrap()
            .starts_with("HTTP/1.1 200")
    );
    let _ = ssrf_http
        .write_all(b"GET /latest/meta-data/ HTTP/1.1\r\n\r\n")
        .await;
    let mut eof_buf = [0u8; 32];
    let read_res = tokio::time::timeout(Duration::from_secs(2), ssrf_http.read(&mut eof_buf))
        .await
        .unwrap();
    assert!(matches!(read_res, Ok(0) | Err(_)));

    // Revoke PhoneNet capability mid-session and ensure enforce_capabilities closes active state
    caps.write().unwrap().revoke(Capability::PhoneNet);
    exit_e2e.enforce_capabilities(&p_in_tx).await;
    assert!(!exit_e2e.snapshot_status().active);
    proxy_e2e.shutdown().await;
    exit_e2e.shutdown().await;

    // Non-loopback bind rejection on PhoneNetLocalProxy
    let (dummy_tx, _) = mpsc::channel(4);
    let (_, dummy_rx) = mpsc::channel(4);
    assert!(matches!(
        PhoneNetLocalProxy::spawn("0.0.0.0:0".parse().unwrap(), dummy_tx, dummy_rx).await,
        Err(NetError::AddressBlocked(_))
    ));

    // Packet bridge IPv4/UDP build + parse + SSRF guard
    let bridge = PhoneNetPacketBridge::new(PhoneNetSsrfPolicy::strict(), 64);
    let valid_pkt = build_ipv4_udp_packet(
        SocketAddrV4::new(Ipv4Addr::new(10, 8, 0, 2), 51000),
        SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 53),
        b"\x12\x34dns",
    )
    .unwrap();
    let parsed = parse_ipv4_packet(&valid_pkt).unwrap();
    assert_eq!(parsed.dst_ip, Ipv4Addr::new(1, 1, 1, 1));
    assert_eq!(parsed.dst_port, 53);
    assert_eq!(parsed.payload, b"\x12\x34dns");

    bridge.set_active(true, true);
    bridge.push_outbound_tun_packet(&valid_pkt).unwrap();
    assert_eq!(bridge.poll_outbound_tun_packet().unwrap(), valid_pkt);
    assert_eq!(bridge.status().bytes_tx, valid_pkt.len() as u64);

    let ssrf_pkt = build_ipv4_udp_packet(
        SocketAddrV4::new(Ipv4Addr::new(10, 8, 0, 2), 51000),
        SocketAddrV4::new(Ipv4Addr::new(169, 254, 169, 254), 80),
        b"GET",
    )
    .unwrap();
    assert!(bridge.push_outbound_tun_packet(&ssrf_pkt).is_err());

    let _ = PhoneNetFrame::from_envelope(Envelope::PhoneNetStatus(bridge.status())).unwrap();
}

#[tokio::test]
async fn adb_wire_protocol_loopback_framing() {
    let adb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let adb_addr = adb_listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        for expected in ["host:devices-l", "host:version"] {
            let (mut sock, _) = adb_listener.accept().await.unwrap();
            let mut len_hdr = [0u8; 4];
            sock.read_exact(&mut len_hdr).await.unwrap();
            let req_len =
                usize::from_str_radix(std::str::from_utf8(&len_hdr).unwrap(), 16).unwrap();
            let mut cmd_buf = vec![0u8; req_len];
            sock.read_exact(&mut cmd_buf).await.unwrap();
            let cmd = std::str::from_utf8(&cmd_buf).unwrap();
            assert_eq!(cmd, expected);

            if cmd == "host:devices-l" {
                let body = b"192.168.1.42:5555      device product:husky model:Pixel_8 device:husky transport_id:4\nemulator-5554          offline transport_id:1\n";
                let frame = format!(
                    "OKAY{:04x}{}",
                    body.len(),
                    std::str::from_utf8(body).unwrap()
                );
                sock.write_all(frame.as_bytes()).await.unwrap();
            } else {
                let err_msg = b"mock-fail-protocol-check";
                let frame = format!(
                    "FAIL{:04x}{}",
                    err_msg.len(),
                    std::str::from_utf8(err_msg).unwrap()
                );
                sock.write_all(frame.as_bytes()).await.unwrap();
            }
        }
    });

    let client = AdbClient::with_server_addr(adb_addr).unwrap();
    let devices = client.devices_l().await.unwrap();
    assert_eq!(
        devices,
        vec![
            AdbDeviceEntry {
                serial: "192.168.1.42:5555".to_string(),
                state: "device".to_string(),
                model: Some("Pixel_8".to_string()),
                product: Some("husky".to_string()),
                device: Some("husky".to_string()),
                transport_id: Some("4".to_string()),
            },
            AdbDeviceEntry {
                serial: "emulator-5554".to_string(),
                state: "offline".to_string(),
                model: None,
                product: None,
                device: None,
                transport_id: Some("1".to_string()),
            },
        ]
    );
    assert!(matches!(
        client.send_command_with_payload("host:version").await,
        Err(NetError::UsbAdb(_))
    ));
    server_task.await.unwrap();

    // Non-loopback ADB server address must be rejected
    assert!(AdbClient::with_server_addr("192.168.1.10:5037".parse().unwrap()).is_err());
}

#[test]
fn adb_strict_argv_apk_blake3_and_usb_hid_roundtrip() {
    // Strict argv construction & injection/path rejection
    assert_eq!(
        AdbClient::pair_argv("192.168.1.42", 37123, "482910").unwrap(),
        vec!["pair", "192.168.1.42:37123", "482910"]
    );
    assert_eq!(
        AdbClient::connect_argv("192.168.1.42", 5555).unwrap(),
        vec!["connect", "192.168.1.42:5555"]
    );
    assert_eq!(
        AdbClient::reverse_argv("192.168.1.42:5555", "tcp:47900", "tcp:47900").unwrap(),
        vec![
            "-s",
            "192.168.1.42:5555",
            "reverse",
            "tcp:47900",
            "tcp:47900"
        ]
    );
    assert_eq!(
        AdbClient::forward_argv("emulator-5554", "tcp:5038", "tcp:47900").unwrap(),
        vec!["-s", "emulator-5554", "forward", "tcp:5038", "tcp:47900"]
    );

    assert!(AdbClient::pair_argv("127.0.0.1;id", 5555, "123456").is_err());
    assert!(AdbClient::pair_argv("127.0.0.1", 0, "123456").is_err());
    assert!(AdbClient::pair_argv("127.0.0.1", 5555, "12ab56").is_err());
    assert!(AdbClient::reverse_argv("-malicious", "tcp:1", "tcp:2").is_err());
    assert!(AdbClient::forward_argv("dev1", "tcp:1;id", "tcp:2").is_err());

    // Canonical .apk + BLAKE3 verify
    let tmp = tempfile::tempdir().unwrap();
    let apk_path = tmp.path().join("konnext-standard.apk");
    let apk_bytes = b"PK\x03\x04konnext-test-apk-payload";
    std::fs::write(&apk_path, apk_bytes).unwrap();
    let expected_hash = *blake3::hash(apk_bytes).as_bytes();
    let (argv, digest) =
        AdbClient::install_argv("192.168.1.42:5555", &apk_path, Some(expected_hash)).unwrap();
    assert_eq!(digest, expected_hash);
    assert_eq!(argv[0], "-s");
    assert_eq!(argv[2], "install");
    assert_eq!(argv[3], "-r");

    let mut wrong_hash = expected_hash;
    wrong_hash[0] ^= 0xFF;
    assert!(matches!(
        AdbClient::install_argv("192.168.1.42:5555", &apk_path, Some(wrong_hash)),
        Err(NetError::IntegrityMismatch)
    ));
    let txt_path = tmp.path().join("not_an_apk.txt");
    std::fs::write(&txt_path, b"nope").unwrap();
    assert!(AdbClient::install_argv("192.168.1.42:5555", &txt_path, None).is_err());

    // USB Keyboard ISO layout passthrough round-trip
    for (scancode, layout, expected_usage) in [
        (21u32, "US", 0x1Cu16),  // Linux KEY_Y (21) -> US HID Y (0x1C)
        (21u32, "DE", 0x1Du16),  // Linux KEY_Y (21) -> DE QWERTZ swaps Y/Z -> HID Z (0x1D)
        (16u32, "FR", 0x04u16),  // Linux KEY_Q (16) -> FR AZERTY -> HID A (0x04)
        (86u32, "UK", 0x64u16),  // Linux KEY_102ND (86) -> HID Non-US Backslash (0x64)
        (124u32, "JP", 0x89u16), // Linux KEY_YEN (124) -> HID International3 (0x89)
    ] {
        let ev = UsbKeyboardPassthrough::encode_event(scancode, 0x02, true, layout).unwrap();
        ev.validate().unwrap();
        assert_eq!(ev.hid_usage, expected_usage);
        assert_eq!(ev.modifiers, 0x02);
        assert!(ev.pressed);
        let decoded = UsbKeyboardPassthrough::decode_event(&ev).unwrap();
        assert_eq!(decoded.scancode, scancode);
        assert_eq!(decoded.modifiers, 0x02);
        assert!(decoded.pressed);
        assert_eq!(decoded.iso_layout, layout);
    }

    assert!(UsbKeyboardPassthrough::encode_event(30, 0, true, "INVALID;LAYOUT").is_err());
    assert!(
        UsbKeyboardPassthrough::decode_event(&UsbKeyboardHidEvent {
            hid_usage: 0xFFFF,
            modifiers: 0,
            pressed: true,
            iso_layout: "US".to_string(),
        })
        .is_err()
    );
}
