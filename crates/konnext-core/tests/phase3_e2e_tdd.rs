#![allow(clippy::similar_names)]

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use konnext_core::engine::{
    EngineCommand, EngineDrivers, EngineEvent, EngineHandle, EngineSnapshot, KonnextEngine,
};
use konnext_core::phone_modules::{DefaultPhoneNetDriver, PhotoBackupEngine};
use konnext_net::phonenet::PhoneNetSsrfPolicy;
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_net::usb_adb::UsbKeyboardPassthrough;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{Envelope, PeerOs};
use konnext_proto::mobile::{
    CallState, CallStateEvent, PhoneNetOpen, PhoneNetProtocol, PhotoBackupManifest, PhotoItemMeta,
    UsbKeyboardHidEvent,
};
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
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

async fn spawn_tcp_echo_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind echo server");
    let addr = listener.local_addr().expect("echo local_addr");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 || sock.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (addr, handle)
}

async fn socks5_connect(proxy_addr: SocketAddr, target: SocketAddr) -> TcpStream {
    let mut sock = TcpStream::connect(proxy_addr).await.expect("connect proxy");
    sock.write_all(&[0x05, 0x01, 0x00])
        .await
        .expect("socks5 greeting");
    let mut auth_rep = [0u8; 2];
    sock.read_exact(&mut auth_rep).await.expect("socks5 auth");
    assert_eq!(auth_rep, [0x05, 0x00]);

    let IpAddr::V4(v4) = target.ip() else {
        panic!("expected IPv4 loopback target");
    };
    let mut req = vec![0x05, 0x01, 0x00, 0x01];
    req.extend_from_slice(&v4.octets());
    req.extend_from_slice(&target.port().to_be_bytes());
    sock.write_all(&req).await.expect("socks5 connect req");

    let mut rep = [0u8; 10];
    sock.read_exact(&mut rep).await.expect("socks5 connect rep");
    assert_eq!(rep[0], 0x05);
    assert_eq!(rep[1], 0x00);
    sock
}

async fn pair_and_connect_dual_engines(
    desktop_dir: &std::path::Path,
    phone_dir: &std::path::Path,
    echo_port: u16,
    caps: CapabilitySet,
) -> (
    EngineHandle,
    UnboundedReceiver<EngineEvent>,
    EngineSnapshot,
    EngineHandle,
    UnboundedReceiver<EngineEvent>,
    EngineSnapshot,
) {
    let (desktop_engine, mut desktop_rx, desktop_snap) =
        KonnextEngine::spawn(desktop_dir.to_path_buf(), Some(0))
            .await
            .expect("spawn desktop engine");
    let phone_drivers = EngineDrivers {
        phonenet: Arc::new(DefaultPhoneNetDriver::with_ssrf_policy(
            PhoneNetSsrfPolicy::loopback_for_tests(&[echo_port]),
        )),
        ..EngineDrivers::default()
    };
    let (phone_engine, mut phone_rx, phone_snap) =
        KonnextEngine::spawn_with_drivers(phone_dir.to_path_buf(), Some(0), phone_drivers)
            .await
            .expect("spawn phone engine");

    phone_engine
        .send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start pairing");
    let sas = recv_until(&mut phone_rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    desktop_engine
        .send(EngineCommand::PairWithPeer {
            addr: phone_snap.quic_addr,
            sas_code: sas,
            requested_caps: caps,
        })
        .expect("pair with phone");
    recv_until(&mut desktop_rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;
    recv_until(&mut phone_rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    let phone_fp = phone_snap.identity_fp;
    let desktop_fp = desktop_snap.identity_fp;
    desktop_engine
        .send(EngineCommand::ConnectPeer {
            peer_fp: phone_fp,
            addr: phone_snap.quic_addr,
        })
        .expect("connect to phone");
    recv_until(&mut desktop_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == phone_fp => Some(()),
        _ => None,
    })
    .await;
    recv_until(&mut phone_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == desktop_fp => Some(()),
        _ => None,
    })
    .await;

    (
        desktop_engine,
        desktop_rx,
        desktop_snap,
        phone_engine,
        phone_rx,
        phone_snap,
    )
}

async fn verify_socks5_http_and_ssrf(proxy_addr: SocketAddr, echo_addr: SocketAddr) {
    let mut s5 = socks5_connect(proxy_addr, echo_addr).await;
    let payload = b"konnext-phase3-phonenet-socks5-e2e";
    s5.write_all(payload).await.expect("write socks5 payload");
    let mut echoed = vec![0u8; payload.len()];
    s5.read_exact(&mut echoed).await.expect("read socks5 echo");
    assert_eq!(echoed, payload);
    drop(s5);

    let mut http_conn = TcpStream::connect(proxy_addr).await.expect("http connect");
    let req = format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: {echo_addr}\r\n\r\n");
    http_conn
        .write_all(req.as_bytes())
        .await
        .expect("send connect");
    let mut hdr_buf = [0u8; 64];
    let n = http_conn.read(&mut hdr_buf).await.expect("read 200");
    assert!(
        std::str::from_utf8(&hdr_buf[..n])
            .unwrap_or("")
            .contains("200 Connection Established")
    );
    let http_msg = b"http-tunnel-ok";
    http_conn
        .write_all(http_msg)
        .await
        .expect("send http tunnel");
    let mut http_echo = vec![0u8; http_msg.len()];
    http_conn
        .read_exact(&mut http_echo)
        .await
        .expect("read http tunnel echo");
    assert_eq!(http_echo, http_msg);
    drop(http_conn);

    let mut ssrf_sock = socks5_connect(
        proxy_addr,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), 80),
    )
    .await;
    let _ = ssrf_sock
        .write_all(b"GET /latest/meta-data/ HTTP/1.1\r\n\r\n")
        .await;
    let mut ssrf_buf = [0u8; 32];
    let ssrf_read = tokio::time::timeout(Duration::from_secs(3), ssrf_sock.read(&mut ssrf_buf))
        .await
        .expect("ssrf close timeout");
    assert!(matches!(ssrf_read, Ok(0) | Err(_)));
}

async fn verify_phonenet_revocation(
    desktop_engine: &EngineHandle,
    desktop_rx: &mut UnboundedReceiver<EngineEvent>,
    phone_engine: &EngineHandle,
    desktop_fp: CertFingerprint,
    phone_fp: CertFingerprint,
    proxy_addr: SocketAddr,
) {
    let mut reduced = CapabilitySet::default_desk();
    reduced.grant(Capability::Telephony);
    desktop_engine
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: phone_fp,
            caps: reduced,
        })
        .expect("revoke phonenet desktop");
    phone_engine
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: desktop_fp,
            caps: reduced,
        })
        .expect("revoke phonenet phone");

    recv_until(desktop_rx, |ev| match ev {
        EngineEvent::PhoneNetProxyUpdated {
            peer_fp,
            local_addr: None,
        } if *peer_fp == phone_fp => Some(()),
        _ => None,
    })
    .await;
    recv_until(desktop_rx, |ev| match ev {
        EngineEvent::PhonePeerTeardown {
            peer_fp,
            revoked_caps,
        } if *peer_fp == phone_fp && revoked_caps.contains(Capability::PhoneNet) => Some(()),
        _ => None,
    })
    .await;

    assert!(TcpStream::connect(proxy_addr).await.is_err());

    let rogue_open = PhoneNetOpen {
        stream_id: Uuid::new_v4(),
        protocol: PhoneNetProtocol::Tcp,
        target_host: "93.184.216.34".into(),
        target_port: 443,
    };
    assert!(
        DefaultPhoneNetDriver::default()
            .authorize_open_check_or_deny(desktop_fp, reduced, &rogue_open)
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dual_engine_phonenet_socks5_http_connect_ssrf_and_revocation_teardown() {
    let (echo_addr, echo_task) = spawn_tcp_echo_server().await;
    let desktop_dir = TempDir::new().expect("desktop dir");
    let phone_dir = TempDir::new().expect("phone dir");

    let mut caps = CapabilitySet::default_desk();
    caps.grant(Capability::PhoneNet);
    caps.grant(Capability::Telephony);

    let (desktop_engine, mut desktop_rx, desktop_snap, phone_engine, _phone_rx, phone_snap) =
        pair_and_connect_dual_engines(desktop_dir.path(), phone_dir.path(), echo_addr.port(), caps)
            .await;

    let phone_fp = phone_snap.identity_fp;
    let desktop_fp = desktop_snap.identity_fp;

    desktop_engine
        .send(EngineCommand::SetPhoneNetEnabled {
            peer_fp: phone_fp,
            enabled: true,
        })
        .expect("enable phonenet");
    let proxy_addr = recv_until(&mut desktop_rx, |ev| match ev {
        EngineEvent::PhoneNetProxyUpdated {
            peer_fp,
            local_addr: Some(addr),
        } if *peer_fp == phone_fp => Some(*addr),
        _ => None,
    })
    .await;
    assert!(proxy_addr.ip().is_loopback());

    verify_socks5_http_and_ssrf(proxy_addr, echo_addr).await;
    verify_phonenet_revocation(
        &desktop_engine,
        &mut desktop_rx,
        &phone_engine,
        desktop_fp,
        phone_fp,
        proxy_addr,
    )
    .await;

    let _ = desktop_engine.send(EngineCommand::Shutdown);
    let _ = phone_engine.send(EngineCommand::Shutdown);
    echo_task.abort();
}

trait PhoneNetAuthHelper {
    fn authorize_open_check_or_deny(
        &self,
        peer_fp: konnext_proto::identity::CertFingerprint,
        caps: CapabilitySet,
        open: &PhoneNetOpen,
    ) -> Result<(), konnext_core::error::CoreError>;
}

impl PhoneNetAuthHelper for DefaultPhoneNetDriver {
    fn authorize_open_check_or_deny(
        &self,
        peer_fp: konnext_proto::identity::CertFingerprint,
        caps: CapabilitySet,
        open: &PhoneNetOpen,
    ) -> Result<(), konnext_core::error::CoreError> {
        use konnext_core::phone_modules::PhoneNetDriver as _;
        self.authorize_open(peer_fp, caps, open)
    }
}

#[cfg(target_os = "linux")]
mod mpris_e2e_helper {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use zbus::{ObjectPath, OwnedVariant, Str, Variant};

    #[derive(Default)]
    pub struct PlayerState {
        pub status: String,
    }

    pub struct E2eMprisPlayer {
        pub state: Arc<Mutex<PlayerState>>,
    }

    #[allow(clippy::unused_self, clippy::needless_pass_by_value)]
    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl E2eMprisPlayer {
        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, OwnedVariant> {
            let mut m = HashMap::new();
            m.insert(
                "mpris:trackid".into(),
                OwnedVariant::from(ObjectPath::from_static_str_unchecked("/org/konnext/e2e/1")),
            );
            m.insert(
                "xesam:title".into(),
                OwnedVariant::from(Str::from_static("E2E Call Coordination Track")),
            );
            m.insert(
                "xesam:artist".into(),
                OwnedVariant::try_from(Variant::from(vec![Str::from_static("Konnext")]))
                    .expect("artist"),
            );
            m.insert("mpris:length".into(), OwnedVariant::from(60_000_000_i64));
            m
        }

        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.state.lock().expect("lock").status.clone()
        }

        fn play(&mut self) {
            self.state.lock().expect("lock").status = "Playing".into();
        }

        fn pause(&mut self) {
            self.state.lock().expect("lock").status = "Paused".into();
        }

        fn play_pause(&mut self) {
            let mut s = self.state.lock().expect("lock");
            s.status = if s.status == "Playing" {
                "Paused".into()
            } else {
                "Playing".into()
            };
        }
    }

    pub async fn spawn_player() -> (Arc<Mutex<PlayerState>>, zbus::Connection) {
        let state = Arc::new(Mutex::new(PlayerState {
            status: "Playing".into(),
        }));
        let bus_name = format!(
            "org.mpris.MediaPlayer2.konnext_p3_e2e_{}",
            std::process::id()
        );
        let conn = zbus::connection::Builder::session()
            .name(bus_name.as_str())
            .serve_at(
                "/org/mpris/MediaPlayer2",
                E2eMprisPlayer {
                    state: Arc::clone(&state),
                },
            )
            .build()
            .await
            .expect("build e2e mpris server");
        (state, conn)
    }
}

async fn pair_phone_session(
    engine: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    snap: &EngineSnapshot,
    caps: CapabilitySet,
) -> (CertFingerprint, QuicPeerSession) {
    let phone_id = Arc::new(DeviceIdentity::generate("Pixel-E2E").expect("phone id"));
    let phone_fp = phone_id.fingerprint();
    let phone_ep = KonnextEndpoint::bind(
        Arc::clone(&phone_id),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(RwLock::new(HashSet::new())),
        LocalDeviceMeta {
            device_name: "Pixel E2E".into(),
            os: PeerOs::Android,
        },
        false,
    )
    .expect("bind phone ep");

    engine
        .send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start pair");
    let sas = recv_until(rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;
    phone_ep
        .pair_with(snap.quic_addr, sas, caps)
        .await
        .expect("pair");
    recv_until(rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    let phone_sess = phone_ep
        .connect_pinned(snap.quic_addr)
        .await
        .expect("connect pinned");
    recv_until(rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == phone_fp => Some(()),
        _ => None,
    })
    .await;
    (phone_fp, phone_sess)
}

#[cfg(target_os = "linux")]
async fn verify_mpris_call_pause_and_resume(
    engine: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    phone_fp: CertFingerprint,
    phone_sess: &QuicPeerSession,
) -> (
    Arc<std::sync::Mutex<mpris_e2e_helper::PlayerState>>,
    zbus::Connection,
) {
    use konnext_proto::mobile::CallActionCommand;

    let has_bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
    assert!(has_bus, "BLOCKED/NOT EXECUTED: no D-Bus session bus");
    let (player_state, conn) = mpris_e2e_helper::spawn_player().await;
    phone_sess
        .send_control(&Envelope::CallState(CallStateEvent {
            call_id: "e2e-call-1".into(),
            state: CallState::Ringing,
            number: "+15550199".into(),
            display_name: "Ada Lovelace".into(),
            bluetooth_hfp_active: true,
            auto_pause_media: true,
            timestamp_ms: 1_700_000_000_000,
        }))
        .await
        .expect("send ringing");
    let paused = recv_until(rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated {
            peer_fp,
            event,
            media_auto_paused,
        } if *peer_fp == phone_fp && event.state == CallState::Ringing => Some(*media_auto_paused),
        _ => None,
    })
    .await;
    assert!(paused);
    assert_eq!(player_state.lock().expect("lock").status, "Paused");

    engine
        .send(EngineCommand::SendCallAction {
            peer_fp: phone_fp,
            action: CallActionCommand::Answer {
                call_id: "e2e-call-1".into(),
            },
        })
        .expect("answer call");
    let answered = tokio::time::timeout(Duration::from_secs(4), phone_sess.recv_control())
        .await
        .expect("answer recv timeout")
        .expect("answer recv");
    assert!(matches!(
        answered,
        Envelope::CallAction(CallActionCommand::Answer { .. })
    ));

    phone_sess
        .send_control(&Envelope::CallState(CallStateEvent {
            call_id: "e2e-call-1".into(),
            state: CallState::Ended,
            number: "+15550199".into(),
            display_name: "Ada Lovelace".into(),
            bluetooth_hfp_active: false,
            auto_pause_media: true,
            timestamp_ms: 1_700_000_005_000,
        }))
        .await
        .expect("send ended");
    let paused_after = recv_until(rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated {
            event,
            media_auto_paused,
            ..
        } if event.state == CallState::Ended => Some(*media_auto_paused),
        _ => None,
    })
    .await;
    assert!(!paused_after);
    assert_eq!(player_state.lock().expect("lock").status, "Playing");
    (player_state, conn)
}

async fn verify_photo_backup_and_usb_hid(
    engine: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    host_dir: &std::path::Path,
    backup_dir: &std::path::Path,
    phone_fp: CertFingerprint,
    phone_sess: &QuicPeerSession,
) {
    engine
        .send(EngineCommand::SetPhotoBackupDir {
            path: backup_dir.to_path_buf(),
        })
        .expect("set backup dir");
    recv_until(rx, |ev| match ev {
        EngineEvent::PhotoBackupUpdated { root: Some(_), .. } => Some(()),
        _ => None,
    })
    .await;

    let photo_bytes = b"RAW-PHOTO-E2E-BYTES-001";
    let photo_item = PhotoItemMeta {
        id: "ph-e2e-1".into(),
        album: "Camera".into(),
        filename: "IMG_E2E_01.jpg".into(),
        width: 4000,
        height: 3000,
        timestamp_ms: 100_000,
        size: photo_bytes.len() as u64,
        blake3_hash: *blake3::hash(photo_bytes).as_bytes(),
    };
    let manifest = PhotoBackupManifest {
        album: "Camera".into(),
        part: 0,
        last: true,
        items: vec![photo_item.clone()],
    };
    phone_sess
        .send_control(&Envelope::PhotoBackupManifest(manifest.clone()))
        .await
        .expect("send backup manifest");

    let delta_env = tokio::time::timeout(Duration::from_secs(4), phone_sess.recv_control())
        .await
        .expect("delta recv timeout")
        .expect("delta recv");
    assert!(matches!(
        delta_env,
        Envelope::PhotoBackupDelta(delta) if delta.missing_photo_ids == vec!["ph-e2e-1".to_string()]
    ));

    let mut local_backup = PhotoBackupEngine::load_or_init(host_dir).expect("reload");
    local_backup
        .set_backup_root(backup_dir)
        .expect("backup root");
    let written = local_backup
        .write_verified_photo(&photo_item, photo_bytes)
        .expect("write verified photo");
    assert!(written.exists());
    let plan2 = local_backup.plan_manifest(&manifest).expect("replan");
    assert_eq!(plan2.skipped_count, 1);
    assert_eq!(plan2.pending_count, 0);
    assert!(plan2.delta_request.is_none());

    engine
        .send(EngineCommand::SendUsbKeyboardScancode {
            peer_fp: phone_fp,
            scancode: 21,
            modifiers: 0x02,
            pressed: true,
            iso_layout: "DE".into(),
        })
        .expect("send usb scancode");
    let hid_env = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let env = phone_sess.recv_control().await.expect("recv control");
            if matches!(env, Envelope::UsbKeyboardHid(_)) {
                return env;
            }
        }
    })
    .await
    .expect("usb hid timeout");
    let Envelope::UsbKeyboardHid(hid_ev) = hid_env else {
        unreachable!();
    };
    let expected_ev: UsbKeyboardHidEvent =
        UsbKeyboardPassthrough::encode_event(21, 0x02, true, "DE").expect("encode");
    assert_eq!(hid_ev, expected_ev);
    assert_eq!(hid_ev.hid_usage, 0x1D);
    let decoded = UsbKeyboardPassthrough::decode_event(&hid_ev).expect("decode");
    assert_eq!(decoded.scancode, 21);
    assert_eq!(decoded.iso_layout, "DE");
}

async fn verify_telephony_revocation_teardown(
    engine: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    phone_fp: CertFingerprint,
    phone_sess: &QuicPeerSession,
) {
    phone_sess
        .send_control(&Envelope::CallState(CallStateEvent {
            call_id: "e2e-call-2".into(),
            state: CallState::Ringing,
            number: "+15550200".into(),
            display_name: "Grace Hopper".into(),
            bluetooth_hfp_active: false,
            auto_pause_media: true,
            timestamp_ms: 1_700_000_010_000,
        }))
        .await
        .expect("send ringing 2");
    recv_until(rx, |ev| match ev {
        EngineEvent::PhoneCallStateUpdated { event, .. } if event.call_id == "e2e-call-2" => {
            Some(())
        }
        _ => None,
    })
    .await;

    engine
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: phone_fp,
            caps: CapabilitySet::default_desk(),
        })
        .expect("revoke telephony");
    recv_until(rx, |ev| match ev {
        EngineEvent::PhonePeerTeardown {
            peer_fp,
            revoked_caps,
        } if *peer_fp == phone_fp && revoked_caps.contains(Capability::Telephony) => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn engine_e2e_call_media_photo_backup_usb_iso_hid_and_telephony_revocation() {
    let host_dir = TempDir::new().expect("host dir");
    let backup_dir = TempDir::new().expect("backup dir");
    let mut caps = CapabilitySet::default_desk();
    caps.grant(Capability::Telephony);

    let (engine, mut rx, snap) = KonnextEngine::spawn(host_dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn engine");
    let (phone_fp, phone_sess) = pair_phone_session(&engine, &mut rx, &snap, caps).await;

    #[cfg(target_os = "linux")]
    let mpris_guard =
        verify_mpris_call_pause_and_resume(&engine, &mut rx, phone_fp, &phone_sess).await;

    verify_photo_backup_and_usb_hid(
        &engine,
        &mut rx,
        host_dir.path(),
        backup_dir.path(),
        phone_fp,
        &phone_sess,
    )
    .await;

    verify_telephony_revocation_teardown(&engine, &mut rx, phone_fp, &phone_sess).await;

    #[cfg(target_os = "linux")]
    {
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(mpris_guard.0.lock().expect("lock").status, "Playing");
        drop(mpris_guard.1);
    }

    let _ = engine.send(EngineCommand::Shutdown);
}
