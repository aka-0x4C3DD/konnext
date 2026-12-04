use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use konnext_core::clipboard::{
    ClipboardHistoryTtl, ClipboardPrivacyHint, KeyringClipboardKeyProvider,
    PersistentClipboardStore, encode_rgba_to_png, now_secs,
};
use konnext_core::debug_diag::EngineAvailability;
use konnext_core::engine::{
    EngineCommand, EngineEvent, EngineHandle, EngineSnapshot, KonnextEngine, PeerSession,
};
use konnext_core::kvm_deep::{
    PlatformShellHookDriver, PlatformSshConfigDriver, ShellHookDriver as _, SshConfigDriver as _,
};
use konnext_core::screen_apps::write_video_frame;
use konnext_net::ble_transport::{AttChunkedStreamLink, AttMtu, BlePipeTransport};
use konnext_net::offnet_session::OffNetSessionConfig;
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_net::wifi_direct::{WifiDirectEndpointConfig, WifiDirectListener, WifiDirectTransport};
use konnext_platform::camera_gamepad::VirtualGamepadSession;
use konnext_platform::keystore::IdentityKeystore;
use konnext_platform::screen_capture::CapturedFrame;
use konnext_platform::video_codec::{VideoEncoder, probe_supported_codecs};
use konnext_proto::desktop_deep::OverviewQuickAction;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::media::{StreamPlaybackMode, VideoCodec, VideoStreamConfig};
use konnext_proto::message::{Envelope, KvmDatagram, PeerOs, StylusSample};
use konnext_proto::offnet::{OffNetRole, TransportKind};
use konnext_proto::screen::ScreenSource;
use konnext_proto::transport::PeerTransport as _;
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

async fn recv_until<T>(
    rx: &mut UnboundedReceiver<EngineEvent>,
    mut pred: impl FnMut(&EngineEvent) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if let Some(val) = pred(&ev) {
            return val;
        }
    }
    panic!("timed out waiting for EngineEvent");
}

async fn pair_engine_with_identity(
    host_dir: &TempDir,
    caps: CapabilitySet,
) -> (
    EngineHandle,
    UnboundedReceiver<EngineEvent>,
    EngineSnapshot,
    Arc<DeviceIdentity>,
    Arc<DeviceIdentity>,
    KonnextEndpoint,
) {
    let (engine, mut rx, snap) = KonnextEngine::spawn(host_dir.path().to_path_buf(), Some(0))
        .await
        .expect("spawn host engine");
    let host_id = Arc::new(
        IdentityKeystore::load_or_create_file_only(
            "primary",
            &snap.config.device_name,
            host_dir.path(),
        )
        .expect("load host identity"),
    );
    assert_eq!(host_id.fingerprint(), snap.identity_fp);

    let peer_id = Arc::new(DeviceIdentity::generate("OffNetPeer").expect("peer id"));
    let peer_pins = Arc::new(RwLock::new(HashSet::new()));
    let peer_ep = KonnextEndpoint::bind(
        Arc::clone(&peer_id),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        peer_pins,
        LocalDeviceMeta {
            device_name: "OffNetPeer".to_string(),
            os: PeerOs::Linux,
        },
        false,
    )
    .expect("bind peer endpoint");

    engine
        .send(EngineCommand::StartPairingHost { granted_caps: caps })
        .expect("start pairing");
    let sas = recv_until(&mut rx, |ev| match ev {
        EngineEvent::PairingHostReady { sas_code, .. } => Some(sas_code.clone()),
        _ => None,
    })
    .await;

    let paired_fp = peer_ep
        .pair_with(snap.quic_addr, sas, caps)
        .await
        .expect("pair with host");
    assert_eq!(paired_fp, snap.identity_fp);
    recv_until(&mut rx, |ev| {
        matches!(ev, EngineEvent::PeerPaired(_)).then_some(())
    })
    .await;

    (engine, rx, snap, host_id, peer_id, peer_ep)
}

async fn establish_ble_pair(
    host_id: &DeviceIdentity,
    peer_id: &DeviceIdentity,
    secret: Vec<u8>,
) -> (BlePipeTransport, BlePipeTransport) {
    let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
    let mtu = AttMtu::from_att_mtu(185).expect("valid att mtu");
    let link_a = Arc::new(AttChunkedStreamLink::new(a_stream, mtu));
    let link_b = Arc::new(AttChunkedStreamLink::new(b_stream, mtu));
    let dummy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 47901);

    let cfg_a = OffNetSessionConfig::exact_peer(
        TransportKind::BleGatt,
        OffNetRole::Initiator,
        host_id,
        secret.clone(),
        peer_id.fingerprint(),
        dummy_addr,
    );
    let cfg_b = OffNetSessionConfig::exact_peer(
        TransportKind::BleGatt,
        OffNetRole::Responder,
        peer_id,
        secret,
        host_id.fingerprint(),
        dummy_addr,
    );

    let (res_a, res_b) = tokio::join!(
        BlePipeTransport::handshake_link(link_a, cfg_a, mtu, Some("AA:BB:CC:DD:EE:01".into())),
        BlePipeTransport::handshake_link(link_b, cfg_b, mtu, Some("AA:BB:CC:DD:EE:02".into())),
    );
    (res_a.expect("ble init"), res_b.expect("ble resp"))
}

async fn establish_wifi_direct_pair(
    host_id: Arc<DeviceIdentity>,
    peer_id: Arc<DeviceIdentity>,
    secret: Vec<u8>,
) -> (WifiDirectTransport, WifiDirectTransport) {
    let host_pins = Arc::new(RwLock::new(HashSet::from([peer_id.fingerprint()])));
    let peer_pins = Arc::new(RwLock::new(HashSet::from([host_id.fingerprint()])));
    let listener = WifiDirectListener::bind(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        WifiDirectEndpointConfig::new(host_id, host_pins),
        None,
    )
    .await
    .expect("bind wifi direct");
    let addr = listener.local_tcp_addr().expect("local addr");

    let (res_a, res_b) = tokio::join!(
        listener.accept_pinned(secret.clone()),
        WifiDirectTransport::connect_pinned(
            addr,
            WifiDirectEndpointConfig::new(peer_id, peer_pins),
            secret,
            None,
        ),
    );
    (res_a.expect("wfd accept"), res_b.expect("wfd connect"))
}

#[tokio::test(flavor = "multi_thread")]
async fn offnet_ble_and_wifi_direct_attach_drive_engines_status_and_debug_telemetry() {
    let host_dir = TempDir::new().expect("temp dir");
    let (engine, mut rx, _snap, host_id, peer_id, _ep) =
        pair_engine_with_identity(&host_dir, CapabilitySet::default_desk()).await;
    let peer_fp = peer_id.fingerprint();

    // Unpinned peer must be rejected before attaching.
    let rogue_id = DeviceIdentity::generate("RoguePeer").expect("rogue id");
    let (rogue_local, _rogue_remote) =
        establish_ble_pair(&host_id, &rogue_id, b"rogue-secret-999".to_vec()).await;
    engine
        .send(EngineCommand::AttachOffNetTransport(PeerSession::Ble(
            Arc::new(rogue_local),
        )))
        .expect("send unpinned ble");
    let err = recv_until(&mut rx, |ev| match ev {
        EngineEvent::Error(e) => Some(e.clone()),
        _ => None,
    })
    .await;
    assert!(err.contains("unpinned"));

    // Paired BLE GATT session flips `ble_gatt` Active and emits DebugTelemetry with TransportKind::BleGatt.
    let (ble_host, ble_remote) =
        establish_ble_pair(&host_id, &peer_id, b"ble-pair-secret-25".to_vec()).await;
    engine
        .send(EngineCommand::AttachOffNetTransport(PeerSession::Ble(
            Arc::new(ble_host),
        )))
        .expect("attach ble");
    recv_until(&mut rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == peer_fp => Some(()),
        _ => None,
    })
    .await;
    let status = recv_until(&mut rx, |ev| match ev {
        EngineEvent::EnginesStatusUpdated(s) if s.ble_gatt == EngineAvailability::Active => {
            Some(s.clone())
        }
        _ => None,
    })
    .await;
    assert!(
        status
            .to_engines_in_use()
            .iter()
            .any(|line| line == "BLE GATT (Active)")
    );
    verify_ble_debug_and_wifi_direct(&engine, &mut rx, &ble_remote, host_id, peer_id).await;
    let _ = engine.send(EngineCommand::Shutdown);
}

async fn verify_ble_debug_and_wifi_direct(
    engine: &EngineHandle,
    rx: &mut UnboundedReceiver<EngineEvent>,
    ble_remote: &BlePipeTransport,
    host_id: Arc<DeviceIdentity>,
    peer_id: Arc<DeviceIdentity>,
) {
    let remote_fp = peer_id.fingerprint();
    engine
        .send(EngineCommand::RequestDebugTelemetry { peer_fp: remote_fp })
        .expect("req ble diag");
    let ble_env = tokio::time::timeout(Duration::from_secs(4), ble_remote.recv_control())
        .await
        .expect("ble telemetry timeout")
        .expect("ble telemetry");
    match ble_env {
        Envelope::DebugTelemetry(snap) => {
            assert_eq!(snap.transport, TransportKind::BleGatt);
            assert!(snap.engines_in_use.iter().any(|l| l == "BLE GATT (Active)"));
        }
        other => panic!("unexpected envelope over BLE: {other:?}"),
    }

    engine
        .send(EngineCommand::DisconnectPeer { peer_fp: remote_fp })
        .expect("disconnect ble");
    recv_until(rx, |ev| match ev {
        EngineEvent::SessionDisconnected(fp) if *fp == remote_fp => Some(()),
        _ => None,
    })
    .await;

    // Paired Wi-Fi Direct session activates `wifi_direct` and carries DebugTelemetry with TransportKind::WifiDirect.
    let (wfd_host, wfd_remote) =
        establish_wifi_direct_pair(host_id, peer_id, b"wfd-pair-secret-25".to_vec()).await;
    engine
        .send(EngineCommand::AttachOffNetTransport(
            PeerSession::WifiDirect(Arc::new(wfd_host)),
        ))
        .expect("attach wfd");
    recv_until(rx, |ev| match ev {
        EngineEvent::EnginesStatusUpdated(s) if s.wifi_direct == EngineAvailability::Active => {
            Some(())
        }
        _ => None,
    })
    .await;
    engine
        .send(EngineCommand::RequestDebugTelemetry { peer_fp: remote_fp })
        .expect("req wfd diag");
    let wfd_env = tokio::time::timeout(Duration::from_secs(4), wfd_remote.recv_control())
        .await
        .expect("wfd telemetry timeout")
        .expect("wfd telemetry");
    match wfd_env {
        Envelope::DebugTelemetry(snap) => assert_eq!(snap.transport, TransportKind::WifiDirect),
        other => panic!("unexpected envelope over Wi-Fi Direct: {other:?}"),
    }
}

async fn send_encoded_video_frame(
    host_sess: &QuicPeerSession,
    encoder: &mut VideoEncoder,
    cfg: &VideoStreamConfig,
    seq: u64,
    fill_r: u8,
) {
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for _ in 0..(64 * 64) {
        rgba.extend_from_slice(&[fill_r, 120, 210, 255]);
    }
    let frame = CapturedFrame {
        width: 64,
        height: 64,
        rgba,
    };
    let mut uni = host_sess.connection().open_uni().await.expect("open uni");
    write_video_frame(&mut uni, encoder, cfg, seq, &frame, seq * 16)
        .await
        .expect("write video frame");
    uni.finish().expect("finish uni");
}

#[tokio::test(flavor = "multi_thread")]
async fn real_openh264_video_stream_quality_and_keyframe_and_screen_revocation() {
    let viewer_dir = TempDir::new().expect("viewer dir");
    let mut full = CapabilitySet::default_desk();
    full.grant(Capability::Screen);
    let (viewer, mut viewer_rx, viewer_snap, _vid, remote_id, host_ep) =
        pair_engine_with_identity(&viewer_dir, full).await;
    let remote_fp = remote_id.fingerprint();

    let host_sess = host_ep
        .connect_pinned(viewer_snap.quic_addr)
        .await
        .expect("connect host");
    recv_until(&mut viewer_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == remote_fp => Some(()),
        _ => None,
    })
    .await;

    let stream_id = Uuid::new_v4();
    let cfg = VideoStreamConfig {
        stream_id,
        source: ScreenSource::Monitor { monitor_id: 0 },
        preferred_codecs: vec![VideoCodec::H264, VideoCodec::RawRgba8],
        playback_mode: StreamPlaybackMode::Fastest,
        max_width: 64,
        max_height: 64,
        max_fps: 60,
    };
    viewer
        .send(EngineCommand::SetScreenStreamQuality {
            peer_fp: remote_fp,
            config: cfg.clone(),
        })
        .expect("set quality");

    let expected_codec = if probe_supported_codecs().contains(&VideoCodec::H264) {
        VideoCodec::H264
    } else {
        VideoCodec::RawRgba8
    };
    let updated = recv_until(&mut viewer_rx, |ev| match ev {
        EngineEvent::EnginesStatusUpdated(s) if s.video_codec == expected_codec => Some(s.clone()),
        _ => None,
    })
    .await;
    assert_eq!(updated.video_codec, expected_codec);

    let negotiated_cfg =
        match tokio::time::timeout(Duration::from_secs(4), host_sess.recv_control())
            .await
            .expect("recv start timeout")
            .expect("recv start")
        {
            Envelope::VideoStreamStart(c) => c,
            other => panic!("expected VideoStreamStart, got {other:?}"),
        };
    let mut encoder = VideoEncoder::from_config(&VideoStreamConfig {
        preferred_codecs: vec![expected_codec],
        ..negotiated_cfg.clone()
    })
    .expect("create encoder");

    send_encoded_video_frame(&host_sess, &mut encoder, &negotiated_cfg, 1, 200).await;
    let decoded = recv_until(&mut viewer_rx, |ev| match ev {
        EngineEvent::ScreenFrameReceived(f) if f.stream_id == stream_id => Some(f.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        (decoded.width, decoded.height, decoded.rgba.len()),
        (64, 64, 64 * 64 * 4)
    );
    verify_video_keyframe_and_screen_revoke(
        &viewer,
        &mut viewer_rx,
        remote_fp,
        stream_id,
        &host_sess,
        &mut encoder,
        &negotiated_cfg,
    )
    .await;
    let _ = viewer.send(EngineCommand::Shutdown);
}

async fn verify_video_keyframe_and_screen_revoke(
    viewer: &EngineHandle,
    viewer_rx: &mut UnboundedReceiver<EngineEvent>,
    remote_fp: CertFingerprint,
    stream_id: Uuid,
    host_sess: &QuicPeerSession,
    encoder: &mut VideoEncoder,
    negotiated_cfg: &VideoStreamConfig,
) {
    viewer
        .send(EngineCommand::RequestVideoKeyframe {
            peer_fp: remote_fp,
            stream_id,
        })
        .expect("request keyframe");
    let Envelope::VideoKeyframeRequest(kf_req) =
        tokio::time::timeout(Duration::from_secs(4), host_sess.recv_control())
            .await
            .expect("kf timeout")
            .expect("kf ctrl")
    else {
        panic!("expected VideoKeyframeRequest");
    };
    assert!(encoder.request_keyframe(&kf_req));
    send_encoded_video_frame(host_sess, encoder, negotiated_cfg, 2, 50).await;
    let decoded_idr = recv_until(viewer_rx, |ev| match ev {
        EngineEvent::ScreenFrameReceived(f) if f.stream_id == stream_id && f.seq == 2 => {
            Some(f.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!((decoded_idr.width, decoded_idr.height), (64, 64));

    // Revoke Screen capability and ensure Capabilities update cleanly.
    viewer
        .send(EngineCommand::UpdatePeerCaps {
            peer_fp: remote_fp,
            caps: CapabilitySet::default_desk(),
        })
        .expect("revoke screen");
    recv_until(viewer_rx, |ev| match ev {
        EngineEvent::PeersUpdated(list)
            if list.iter().any(|p| {
                p.fingerprint == remote_fp && !p.granted_caps.contains(Capability::Screen)
            }) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
}

fn verify_keyring_clipboard_and_hooks() {
    let clip_dir = TempDir::new().expect("clip dir");
    let profile = format!("konnext-p25-test-{}", Uuid::new_v4());
    let key_provider = Arc::new(KeyringClipboardKeyProvider::new(
        profile.clone(),
        clip_dir.path().to_path_buf(),
    ));
    let mut store = PersistentClipboardStore::open_or_init(
        clip_dir.path(),
        key_provider,
        ClipboardHistoryTtl::SevenDays,
    )
    .expect("open persistent store");
    let now = now_secs();
    assert!(
        store
            .record_text(
                "synced workstation text",
                false,
                ClipboardPrivacyHint::Normal,
                now,
            )
            .expect("record normal text")
    );
    let png = encode_rgba_to_png(2, 2, &[255; 16]).expect("encode png");
    assert!(
        store
            .record_png(2, 2, &png, false, ClipboardPrivacyHint::Normal, now + 1)
            .expect("record normal png")
    );
    assert!(
        !store
            .record_text(
                "Your login code is 918273",
                false,
                ClipboardPrivacyHint::Normal,
                now + 2,
            )
            .expect("skip otp")
    );
    assert!(
        !store
            .record_text(
                "vault-secret",
                false,
                ClipboardPrivacyHint::ConcealedPasswordManager,
                now + 3,
            )
            .expect("skip concealed")
    );
    let raw_enc = std::fs::read(clip_dir.path().join("clipboard_history.enc")).expect("enc file");
    assert!(
        !raw_enc
            .windows(b"synced workstation text".len())
            .any(|w| w == b"synced workstation text")
    );

    let reloaded = PersistentClipboardStore::open_or_init(
        clip_dir.path(),
        Arc::new(KeyringClipboardKeyProvider::new(
            profile,
            clip_dir.path().to_path_buf(),
        )),
        ClipboardHistoryTtl::SevenDays,
    )
    .expect("reload persistent store");
    assert_eq!(reloaded.entries().len(), 2);

    let hook_dir = TempDir::new().expect("hook dir");
    let exe_path = std::env::current_exe().expect("current exe");
    let hook = PlatformShellHookDriver::sandboxed(hook_dir.path().to_path_buf(), exe_path);
    assert!(!hook.status().enabled);
    assert!(hook.set_enabled(true).expect("enable hooks").enabled);
    assert!(!hook.set_enabled(false).expect("disable hooks").enabled);

    let ssh_dir = TempDir::new().expect("ssh dir");
    let ssh = PlatformSshConfigDriver::new(ssh_dir.path().join("config"));
    assert!(
        ssh.install("192.168.10.25", 2222, None)
            .expect("ssh install")
            .installed
    );
    assert!(ssh.install("127.0.0.1\nEvil", 2222, None).is_err());
    assert!(!ssh.remove().expect("ssh remove").installed);
}

#[tokio::test(flavor = "multi_thread")]
async fn keyring_clipboard_aead_gamepad_idle_stylus_acl_and_platform_hooks() {
    verify_keyring_clipboard_and_hooks();

    let pad_peer = CertFingerprint([0x33; 32]);
    let pad_dgram = KvmDatagram::GamepadInput {
        controller_id: 0,
        seq: 1,
        buttons_mask: 0x0001,
        lx: 1200,
        ly: -400,
        rx: 0,
        ry: 0,
        lt: 255,
        rt: 0,
    };
    let mut gp_sess = VirtualGamepadSession::new(Duration::from_millis(60));
    let _ = gp_sess.inject(pad_peer, &pad_dgram);
    assert_eq!(gp_sess.active_count(), 1);
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(gp_sess.sweep_idle().len(), 1);
    assert_eq!(gp_sess.active_count(), 0);
    let _ = gp_sess.inject(pad_peer, &pad_dgram);
    assert_eq!(gp_sess.active_count(), 1);
    assert_eq!(gp_sess.revoke_or_disconnect_peer(&pad_peer).len(), 1);
    assert_eq!(gp_sess.active_count(), 0);

    let host_dir = TempDir::new().expect("host dir");
    let (host, mut host_rx, host_snap, _hid, remote_id, peer_ep) =
        pair_engine_with_identity(&host_dir, CapabilitySet::default_desk()).await;
    let remote_fp = remote_id.fingerprint();
    let peer_sess = peer_ep
        .connect_pinned(host_snap.quic_addr)
        .await
        .expect("connect peer");
    recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::SessionConnected(fp) if *fp == remote_fp => Some(()),
        _ => None,
    })
    .await;

    let sample = StylusSample {
        x_norm: 0.4,
        y_norm: 0.6,
        pressure: 0.5,
        tilt_x: 0.1,
        tilt_y: -0.2,
        barrel_button: true,
        eraser: false,
        tip_down: true,
    };
    peer_sess
        .send_datagram(&KvmDatagram::StylusInput { seq: 1, sample })
        .expect("send stylus");
    recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::StylusReceived { peer_fp: fp, .. } if *fp == remote_fp => Some(()),
        _ => None,
    })
    .await;

    peer_sess
        .send_control(&Envelope::OverviewAction(OverviewQuickAction::LockScreen))
        .await
        .expect("send power action");
    let err = recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::Error(e) => Some(e.clone()),
        _ => None,
    })
    .await;
    assert!(err.contains("Power"));

    host.send(EngineCommand::UpdatePeerCaps {
        peer_fp: remote_fp,
        caps: CapabilitySet::empty(),
    })
    .expect("revoke all");
    recv_until(&mut host_rx, |ev| match ev {
        EngineEvent::PeersUpdated(list)
            if list.iter().any(|p| {
                p.fingerprint == remote_fp && p.granted_caps == CapabilitySet::empty()
            }) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    peer_sess
        .send_datagram(&KvmDatagram::StylusInput { seq: 2, sample })
        .expect("send stylus after revoke");
    let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, host_rx.recv()).await {
        assert!(
            !matches!(ev, EngineEvent::StylusReceived { .. }),
            "stylus input after KVM revocation must not emit StylusReceived: {ev:?}"
        );
    }
    let _ = host.send(EngineCommand::Shutdown);
}
