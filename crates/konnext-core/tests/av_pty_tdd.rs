//! Real-system tests for `konnext_core::av_pty`: real PTYs, real loopback QUIC, real BLAKE3.

use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use konnext_core::av_pty::vt::{ATTR_BOLD, TermColor, TermGrid};
use konnext_core::av_pty::{
    AudioInbound, AvPtyError, CameraHost, CameraInbound, GamepadHost, MAX_STREAMS_PER_PEER,
    MAX_TERMINAL_SESSIONS_PER_PEER, SessionState, TerminalClient, TerminalHost, authorize_request,
    build_camera_frame_meta, recv_camera_frame, send_camera_frame,
};
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::media::{
    AudioPcmPacket, AudioSampleFormat, AudioStreamConfig, CameraFrameMeta, CameraStreamControl,
    MAX_AUDIO_PACKET_BYTES, MixerUpdateCommand, MprisAction, MprisControlCommand,
};
use konnext_proto::message::{Envelope, KvmDatagram, PeerOs};
use konnext_proto::screen::FrameFormat;
use konnext_proto::terminal::{PtyInput, PtyOpenRequest, PtyOutput};
use konnext_proto::transport::PeerTransport;
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
use tokio::sync::mpsc;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(30);

fn peer(n: u8) -> CertFingerprint {
    CertFingerprint([n; 32])
}

fn caps(list: &[Capability]) -> CapabilitySet {
    let mut set = CapabilitySet::empty();
    for &c in list {
        set.grant(c);
    }
    set
}

fn enter() -> &'static str {
    if cfg!(windows) { "\r\n" } else { "\r" }
}

fn echo_line() -> String {
    // The tty echoes typed text, so the marker is assembled by the shell itself.
    let body = if cfg!(windows) {
        "echo KONNEXT_PTY_O^K"
    } else {
        "echo KONNEXT_PTY_O''K"
    };
    format!("{body}{}", enter())
}

// ---------------------------------------------------------------- VT parser

fn grid_with(input: &str) -> TermGrid {
    let mut g = TermGrid::new(20, 5);
    g.feed(input.as_bytes());
    g
}

#[test]
fn vt_prints_text_wraps_and_handles_cr_lf_backspace() {
    let g = grid_with("hello\r\nworld\x08!");
    let lines = g.text_lines();
    assert_eq!(lines[0], "hello");
    assert_eq!(lines[1], "worl!");
    let wrapped = grid_with("12345678901234567890X");
    assert_eq!(wrapped.text_lines()[0], "12345678901234567890");
    assert_eq!(wrapped.text_lines()[1], "X");
}

#[test]
fn vt_cursor_moves_erases_and_decodes_utf8() {
    let g = grid_with("abc\x1b[1D\x1b[KZ\x1b[2;3Hq\x1b[1;1H\u{e9}\u{4e2d}");
    let lines = g.text_lines();
    assert_eq!(lines[0], "\u{e9}\u{4e2d}Z");
    assert_eq!(lines[1], "  q");
    let cleared = grid_with("junk\x1b[2J\x1b[Hok");
    assert_eq!(cleared.text_lines()[0], "ok");
    assert_eq!(cleared.cursor(), (2, 0));
}

#[test]
fn vt_sgr_sets_bold_and_256_and_truecolor() {
    let g = grid_with("\x1b[1;31mA\x1b[38;5;200mB\x1b[48;2;1;2;3mC\x1b[0mD");
    let row = &g.screen()[0];
    assert_eq!(row[0].fg, TermColor::Indexed(1));
    assert_eq!(row[0].attrs & ATTR_BOLD, ATTR_BOLD);
    assert_eq!(row[1].fg, TermColor::Indexed(200));
    assert_eq!(row[2].bg, TermColor::Rgb(1, 2, 3));
    assert_eq!(row[3].fg, TermColor::Default);
    assert_eq!(row[3].attrs, 0);
}

#[test]
fn vt_scrolls_into_scrollback_and_honours_alt_screen_and_osc() {
    let mut g = TermGrid::new(10, 3);
    for i in 0..6 {
        g.feed(format!("line{i}\r\n").as_bytes());
    }
    assert!(g.scrollback().len() >= 4);
    assert_eq!(g.text_lines()[0], "line0");

    g.feed(b"\x1b]0;title\x07\x1b[?1049hALT\x1b[?1049l");
    let text = g.text_lines().join("|");
    assert!(!text.contains("ALT") && !text.contains("title"), "{text}");
    g.feed(b"\x1b[?25l");
    assert!(!g.cursor_visible());

    g.resize(6, 2);
    assert_eq!((g.cols(), g.rows()), (6, 2));
}

// ----------------------------------------------------- capability / policy

#[test]
fn host_requests_need_their_capability_but_answers_do_not() {
    let desk = CapabilitySet::default_desk();
    let open = Envelope::PtyOpen(PtyOpenRequest {
        session_id: Uuid::new_v4(),
        cols: 80,
        rows: 24,
    });
    assert_eq!(
        authorize_request(desk, &open),
        Err(AccessDenied(Capability::Terminal))
    );
    assert!(authorize_request(caps(&[Capability::Terminal]), &open).is_ok());

    let mixer = Envelope::MixerUpdate(MixerUpdateCommand {
        app_id: "1".into(),
        volume_percent: 50,
        muted: false,
    });
    assert_eq!(
        authorize_request(desk, &mixer),
        Err(AccessDenied(Capability::Audio))
    );
    let mpris = Envelope::MprisControl(MprisControlCommand {
        player_id: "p".into(),
        action: MprisAction::PlayPause,
    });
    assert!(authorize_request(caps(&[Capability::Audio]), &mpris).is_ok());

    let output = Envelope::PtyOutput(PtyOutput {
        session_id: Uuid::new_v4(),
        seq: 1,
        data: vec![b'x'],
    });
    assert!(authorize_request(CapabilitySet::empty(), &output).is_ok());
}

#[test]
fn terminal_client_only_accepts_output_for_its_own_open_sessions() {
    let host_peer = peer(1);
    let mut client = TerminalClient::new();
    let (id, open) = client.open(host_peer, 80, 24);
    assert!(matches!(open, Envelope::PtyOpen(r) if r.session_id == id));
    let out = |session_id, seq| {
        Envelope::PtyOutput(PtyOutput {
            session_id,
            seq,
            data: b"hi".to_vec(),
        })
    };

    // Unknown session, and a known session before the host accepted it.
    assert!(matches!(
        client.handle(host_peer, &out(Uuid::new_v4(), 1)),
        Err(AvPtyError::Unsolicited(_))
    ));
    assert!(matches!(
        client.handle(host_peer, &out(id, 1)),
        Err(AvPtyError::Unsolicited(_))
    ));
    let decision = Envelope::PtyDecision(konnext_proto::terminal::PtyOpenDecision {
        session_id: id,
        accepted: true,
        reason: None,
    });
    // A different peer cannot answer for our session.
    assert!(client.handle(peer(2), &decision).is_err());
    client.handle(host_peer, &decision).unwrap();
    assert!(client.handle(peer(2), &out(id, 1)).is_err());

    client.handle(host_peer, &out(id, 1)).unwrap();
    assert!(matches!(
        client.handle(host_peer, &out(id, 1)),
        Err(AvPtyError::Rejected(_))
    ));
    assert_eq!(client.session(id).unwrap().grid.text_lines()[0], "hi");

    let big = vec![b'a'; 70_000];
    assert_eq!(client.input(id, &big).unwrap().len(), 3);
}

#[test]
fn audio_packets_are_accepted_only_for_streams_this_device_accepted() {
    let (a, b) = (peer(1), peer(2));
    let stream_id = Uuid::new_v4();
    let cfg = AudioStreamConfig {
        stream_id,
        sample_rate: 48_000,
        channels: 2,
        format: AudioSampleFormat::S16Le,
        enabled: true,
    };
    let pkt = |len| AudioPcmPacket {
        stream_id,
        seq: 1,
        timestamp_ms: 0,
        data: vec![0; len],
    };
    let mut inbound = AudioInbound::new();
    assert!(matches!(
        inbound.on_packet(a, pkt(960)),
        Err(AvPtyError::Unsolicited(_))
    ));
    assert!(matches!(
        inbound.on_config(a, CapabilitySet::default_desk(), cfg.clone()),
        Err(AvPtyError::AccessDenied(_))
    ));
    inbound
        .on_config(a, caps(&[Capability::Audio]), cfg.clone())
        .unwrap();
    assert!(inbound.on_packet(a, pkt(960)).is_ok());
    assert!(inbound.on_packet(b, pkt(960)).is_err(), "other peer");
    assert!(
        inbound
            .on_packet(a, pkt(MAX_AUDIO_PACKET_BYTES + 1))
            .is_err()
    );

    inbound
        .on_config(
            a,
            caps(&[Capability::Audio]),
            AudioStreamConfig {
                enabled: false,
                ..cfg
            },
        )
        .unwrap();
    assert!(inbound.on_packet(a, pkt(960)).is_err(), "stopped stream");

    for _ in 0..MAX_STREAMS_PER_PEER {
        let cfg = AudioStreamConfig {
            stream_id: Uuid::new_v4(),
            sample_rate: 44_100,
            channels: 1,
            format: AudioSampleFormat::F32Le,
            enabled: true,
        };
        inbound
            .on_config(a, caps(&[Capability::Audio]), cfg)
            .unwrap();
    }
    let extra = AudioStreamConfig {
        stream_id: Uuid::new_v4(),
        sample_rate: 44_100,
        channels: 1,
        format: AudioSampleFormat::F32Le,
        enabled: true,
    };
    assert!(
        inbound
            .on_config(a, caps(&[Capability::Audio]), extra)
            .is_err()
    );
}

fn camera_control(stream_id: Uuid) -> CameraStreamControl {
    CameraStreamControl {
        stream_id,
        device_id: "video0".into(),
        enabled: true,
        format: FrameFormat::Jpeg,
        width: 640,
        height: 480,
        fps: 30,
    }
}

fn frame(stream_id: Uuid, seq: u64, payload: &[u8]) -> CameraFrameMeta {
    CameraFrameMeta {
        stream_id,
        seq,
        format: FrameFormat::Jpeg,
        width: 640,
        height: 480,
        payload_len: u32::try_from(payload.len()).unwrap(),
        blake3_hash: *blake3::hash(payload).as_bytes(),
    }
}

#[test]
fn camera_frames_need_a_request_and_a_valid_blake3() {
    let host = peer(9);
    let id = Uuid::new_v4();
    let payload = vec![7u8; 4096];
    let mut inbound = CameraInbound::new();
    assert!(matches!(
        inbound.on_frame(host, &frame(id, 1, &payload), &payload),
        Err(AvPtyError::Unsolicited(_))
    ));
    let msg = inbound.request(host, camera_control(id)).unwrap();
    assert!(matches!(msg, Envelope::CameraControl(c) if c.stream_id == id));

    assert!(
        inbound
            .on_frame(peer(8), &frame(id, 1, &payload), &payload)
            .is_err()
    );
    let mut tampered = payload.clone();
    tampered[10] ^= 1;
    assert!(matches!(
        inbound.on_frame(host, &frame(id, 1, &payload), &tampered),
        Err(AvPtyError::Rejected(_))
    ));
    assert!(
        inbound
            .on_frame(host, &frame(id, 1, &payload), &payload[..100])
            .is_err()
    );
    let mut wrong_size = frame(id, 1, &payload);
    wrong_size.width = 1280;
    assert!(inbound.on_frame(host, &wrong_size, &payload).is_err());

    inbound
        .on_frame(host, &frame(id, 1, &payload), &payload)
        .unwrap();
    assert!(
        inbound
            .on_frame(host, &frame(id, 1, &payload), &payload)
            .is_err(),
        "replay"
    );
    inbound
        .on_frame(host, &frame(id, 2, &payload), &payload)
        .unwrap();

    let mut stop = camera_control(id);
    stop.enabled = false;
    inbound.request(host, stop).unwrap();
    assert!(
        inbound
            .on_frame(host, &frame(id, 3, &payload), &payload)
            .is_err()
    );
}

#[test]
fn camera_host_and_gamepad_host_enforce_capabilities() {
    let p = peer(3);
    let mut cam = CameraHost::new();
    let id = Uuid::new_v4();
    assert!(matches!(
        cam.on_control(p, CapabilitySet::default_desk(), camera_control(id)),
        Err(AvPtyError::AccessDenied(_))
    ));
    assert!(
        cam.on_control(p, caps(&[Capability::Camera]), camera_control(id))
            .unwrap()
    );
    assert!(cam.stream(p, id).is_some());
    let mut stop = camera_control(id);
    stop.enabled = false;
    assert!(
        !cam.on_control(p, caps(&[Capability::Camera]), stop)
            .unwrap()
    );
    assert!(cam.stream(p, id).is_none());

    let pad = |controller_id, seq| KvmDatagram::GamepadInput {
        controller_id,
        seq,
        buttons_mask: 1,
        lx: 0,
        ly: 0,
        rx: 0,
        ry: 0,
        lt: 0,
        rt: 0,
    };
    let mut pads = GamepadHost::new();
    assert!(pads.accept(p, CapabilitySet::empty(), &pad(0, 1)).is_err());
    let kvm = caps(&[Capability::Kvm]);
    assert!(pads.accept(p, kvm, &pad(0, 1)).unwrap().is_some());
    assert!(
        pads.accept(p, kvm, &pad(0, 1)).unwrap().is_none(),
        "duplicate seq"
    );
    assert!(
        pads.accept(p, kvm, &pad(1, 1)).unwrap().is_some(),
        "per-controller seq"
    );
    assert!(pads.accept(p, kvm, &pad(200, 1)).is_err());
}

// ------------------------------------------------------------ real terminal

async fn drain_until(
    rx: &mut mpsc::Receiver<Envelope>,
    mut done: impl FnMut(&Envelope) -> bool,
) -> Vec<Envelope> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        if let Ok(Some(env)) = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            let stop = done(&env);
            seen.push(env);
            if stop {
                return seen;
            }
        }
    }
    panic!("timed out; saw {seen:?}");
}

fn open_req(id: Uuid) -> Envelope {
    Envelope::PtyOpen(PtyOpenRequest {
        session_id: id,
        cols: 80,
        rows: 24,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_host_denies_without_capability_or_toggle_and_never_spawns() {
    let host = TerminalHost::new();
    assert!(!host.allow_incoming(), "incoming terminals default to off");
    let (tx, mut rx) = mpsc::channel(16);
    let p = peer(5);
    let terminal = caps(&[Capability::Terminal]);

    // Capability granted, host toggle off.
    let id = Uuid::new_v4();
    host.handle(p, terminal, open_req(id), &tx).await.unwrap();
    let Some(Envelope::PtyDecision(d)) = rx.recv().await else {
        panic!("expected decision");
    };
    assert!(!d.accepted);
    assert!(d.reason.unwrap().contains("disabled"));

    // Toggle on, capability missing (default_desk keeps Terminal off).
    host.set_allow_incoming(true);
    host.handle(p, CapabilitySet::default_desk(), open_req(id), &tx)
        .await
        .unwrap();
    let Some(Envelope::PtyDecision(d)) = rx.recv().await else {
        panic!("expected decision");
    };
    assert!(!d.accepted);
    assert!(d.reason.unwrap().contains("Terminal"));
    assert_eq!(host.session_count(&p), 0);

    // Input to a session that was never opened is refused, with or without rights.
    let input = Envelope::PtyInput(PtyInput {
        session_id: id,
        data: b"id\r".to_vec(),
    });
    assert!(host.handle(p, terminal, input.clone(), &tx).await.is_err());
    assert!(
        host.handle(p, CapabilitySet::empty(), input, &tx)
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_host_caps_sessions_per_peer_and_cleans_up_on_disconnect_or_toggle() {
    let host = TerminalHost::new();
    host.set_allow_incoming(true);
    let (tx, mut rx) = mpsc::channel(256);
    let (p, other) = (peer(6), peer(7));
    let terminal = caps(&[Capability::Terminal]);

    for _ in 0..MAX_TERMINAL_SESSIONS_PER_PEER {
        host.handle(p, terminal, open_req(Uuid::new_v4()), &tx)
            .await
            .unwrap();
    }
    assert_eq!(host.session_count(&p), MAX_TERMINAL_SESSIONS_PER_PEER);
    let extra = Uuid::new_v4();
    host.handle(p, terminal, open_req(extra), &tx)
        .await
        .unwrap();
    let decisions = drain_until(
        &mut rx,
        |e| matches!(e, Envelope::PtyDecision(d) if d.session_id == extra),
    )
    .await;
    let last = decisions.last().unwrap();
    assert!(matches!(last, Envelope::PtyDecision(d) if !d.accepted
        && d.reason.as_deref().is_some_and(|r| r.contains("too many"))));

    // Another peer is not affected by the first peer's cap.
    host.handle(other, terminal, open_req(Uuid::new_v4()), &tx)
        .await
        .unwrap();
    assert_eq!(host.session_count(&other), 1);

    host.close_peer(&p);
    assert_eq!(host.session_count(&p), 0);
    host.set_allow_incoming(false);
    assert_eq!(host.session_count(&other), 0);

    // Every killed shell is reaped and reported with PtyClosed.
    let mut closed = HashSet::new();
    drain_until(&mut rx, |e| {
        if let Envelope::PtyClosed(c) = e {
            closed.insert(c.session_id);
        }
        closed.len() > MAX_TERMINAL_SESSIONS_PER_PEER
    })
    .await;
}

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

/// Real pinned QUIC session between two loopback endpoints: (viewer side, host side).
async fn quic_pair() -> (Arc<QuicPeerSession>, Arc<QuicPeerSession>) {
    let (alice_id, alice_pins, alice_ep) = test_endpoint("Viewer");
    let (bob_id, bob_pins, bob_ep) = test_endpoint("Host");
    alice_pins.write().unwrap().insert(bob_id.fingerprint());
    bob_pins.write().unwrap().insert(alice_id.fingerprint());
    let bob_addr = bob_ep.local_addr().unwrap();
    let accept = tokio::spawn(async move { bob_ep.accept_pinned_session().await });
    let viewer = alice_ep.connect_pinned(bob_addr).await.unwrap();
    let host = accept.await.unwrap().unwrap();
    // Keep both endpoints alive for the whole test.
    std::mem::forget(alice_ep);
    (Arc::new(viewer), Arc::new(host))
}

/// Host loop: control stream -> `TerminalHost`, replies/output -> control stream.
fn serve_terminal(host: &TerminalHost, sess: &Arc<QuicPeerSession>, granted: CapabilitySet) {
    let fp = sess.info().peer_fingerprint;
    let (tx, mut rx) = mpsc::channel::<Envelope>(64);
    let writer = Arc::clone(sess);
    tokio::spawn(async move {
        while let Some(env) = rx.recv().await {
            if writer.send_control(&env).await.is_err() {
                break;
            }
        }
    });
    let (reader, host) = (Arc::clone(sess), host.clone());
    tokio::spawn(async move {
        while let Ok(env) = reader.recv_control().await {
            let _ = host.handle(fp, granted, env, &tx).await;
        }
    });
}

async fn pump_client(
    sess: &QuicPeerSession,
    client: &mut TerminalClient,
    mut done: impl FnMut(&TerminalClient) -> bool,
) {
    let fp = sess.info().peer_fingerprint;
    let deadline = Instant::now() + WAIT;
    while !done(client) {
        if Instant::now() >= deadline {
            let dump: Vec<_> = client
                .sessions()
                .map(|(id, s)| (id, s.state.clone(), s.grid.text_lines()))
                .collect();
            panic!("terminal e2e timed out; sessions={dump:?}");
        }
        if let Ok(Ok(env)) =
            tokio::time::timeout(Duration::from_millis(250), sess.recv_control()).await
        {
            let _ = client.handle(fp, &env);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_quic_terminal_session_runs_commands_resizes_and_reports_exit() {
    let (viewer, host_sess) = quic_pair().await;
    let host = TerminalHost::new();
    host.set_allow_incoming(true);
    serve_terminal(&host, &host_sess, caps(&[Capability::Terminal]));

    let host_fp = viewer.info().peer_fingerprint;
    let viewer_fp = host_sess.info().peer_fingerprint;
    let mut client = TerminalClient::new();
    let (id, open) = client.open(host_fp, 80, 24);
    viewer.send_control(&open).await.unwrap();
    pump_client(&viewer, &mut client, |c| {
        c.session(id).unwrap().state == SessionState::Open
    })
    .await;
    assert_eq!(host.session_count(&viewer_fp), 1);

    for msg in client.input(id, echo_line().as_bytes()).unwrap() {
        viewer.send_control(&msg).await.unwrap();
    }
    pump_client(&viewer, &mut client, |c| {
        c.session(id)
            .unwrap()
            .grid
            .text_lines()
            .iter()
            .any(|l| l.contains("KONNEXT_PTY_OK"))
    })
    .await;

    let resize = client.resize(id, 100, 30).unwrap();
    viewer.send_control(&resize).await.unwrap();
    let query = if cfg!(windows) {
        "mode con"
    } else {
        "stty size"
    };
    let line = format!("{query}{}", enter());
    for msg in client.input(id, line.as_bytes()).unwrap() {
        viewer.send_control(&msg).await.unwrap();
    }
    pump_client(&viewer, &mut client, |c| {
        let lines = c.session(id).unwrap().grid.text_lines();
        if cfg!(windows) {
            lines
                .iter()
                .any(|l| l.contains("Lines:") && l.contains("30"))
                && lines
                    .iter()
                    .any(|l| l.contains("Columns:") && l.contains("100"))
        } else {
            lines.iter().any(|l| l.contains("30 100"))
        }
    })
    .await;
    let grid_lines = client.session(id).unwrap().grid.text_lines();
    assert!(
        grid_lines.iter().any(|l| l.contains("30")) && grid_lines.iter().any(|l| l.contains("100")),
        "{grid_lines:?}"
    );

    for msg in client
        .input(id, format!("exit 3{}", enter()).as_bytes())
        .unwrap()
    {
        viewer.send_control(&msg).await.unwrap();
    }
    pump_client(&viewer, &mut client, |c| {
        matches!(c.session(id).unwrap().state, SessionState::Closed(_))
    })
    .await;
    assert_eq!(
        client.session(id).unwrap().state,
        SessionState::Closed(Some(3))
    );
    let deadline = Instant::now() + WAIT;
    while host.session_count(&viewer_fp) != 0 {
        assert!(Instant::now() < deadline, "host kept the finished session");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_quic_terminal_is_denied_without_capability_or_host_toggle() {
    for (grant_terminal, toggle, expect) in [(false, true, "Terminal"), (true, false, "disabled")] {
        let (viewer, host_sess) = quic_pair().await;
        let host = TerminalHost::new();
        host.set_allow_incoming(toggle);
        let granted = if grant_terminal {
            caps(&[Capability::Terminal])
        } else {
            CapabilitySet::default_desk()
        };
        serve_terminal(&host, &host_sess, granted);

        let mut client = TerminalClient::new();
        let (id, open) = client.open(viewer.info().peer_fingerprint, 80, 24);
        viewer.send_control(&open).await.unwrap();
        pump_client(&viewer, &mut client, |c| {
            c.session(id).unwrap().state != SessionState::Pending
        })
        .await;
        let SessionState::Denied(reason) = &client.session(id).unwrap().state else {
            panic!("expected denial");
        };
        assert!(reason.contains(expect), "{reason}");
        assert_eq!(host.session_count(&host_sess.info().peer_fingerprint), 0);
        assert!(client.input(id, b"id\r").is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_quic_camera_frame_streams_with_blake3_and_rejects_unsolicited_or_tampered() {
    let (viewer, host_sess) = quic_pair().await;
    let host_fp = viewer.info().peer_fingerprint;
    let viewer_fp = host_sess.info().peer_fingerprint;
    let stream_id = Uuid::new_v4();
    let payload: Vec<u8> = (0..16_384)
        .map(|i| u8::try_from((i * 17) % 251).unwrap())
        .collect();

    let mut inbound = CameraInbound::new();
    let mut cam_host = CameraHost::new();

    // Unsolicited CameraFrame meta is rejected before touching any uni-stream.
    let rogue_meta =
        build_camera_frame_meta(stream_id, 1, FrameFormat::Jpeg, 640, 480, &payload).unwrap();
    assert!(matches!(
        recv_camera_frame(&viewer, &mut inbound, &rogue_meta).await,
        Err(AvPtyError::Unsolicited(_))
    ));

    // Viewer sends CameraControl; host denies under default_desk (no Capability::Camera).
    let req_env = inbound.request(host_fp, camera_control(stream_id)).unwrap();
    viewer.send_control(&req_env).await.unwrap();
    let Envelope::CameraControl(ctrl) = host_sess.recv_control().await.unwrap() else {
        panic!("expected CameraControl");
    };
    assert!(
        cam_host
            .on_control(viewer_fp, CapabilitySet::default_desk(), ctrl.clone())
            .is_err()
    );
    assert!(
        cam_host
            .on_control(viewer_fp, caps(&[Capability::Camera]), ctrl)
            .unwrap()
    );

    // Valid frame travels over control + uni-stream and passes BLAKE3 verification.
    let meta1 =
        build_camera_frame_meta(stream_id, 1, FrameFormat::Jpeg, 640, 480, &payload).unwrap();
    send_camera_frame(&host_sess, &meta1, &payload)
        .await
        .unwrap();
    let Envelope::CameraFrame(wire_meta) = viewer.recv_control().await.unwrap() else {
        panic!("expected CameraFrame");
    };
    let received = recv_camera_frame(&viewer, &mut inbound, &wire_meta)
        .await
        .unwrap();
    assert_eq!(received, payload);

    // Tampered uni-stream bytes are rejected by BLAKE3 verification.
    let meta2 =
        build_camera_frame_meta(stream_id, 2, FrameFormat::Jpeg, 640, 480, &payload).unwrap();
    host_sess
        .send_control(&Envelope::CameraFrame(meta2.clone()))
        .await
        .unwrap();
    let mut bad = payload.clone();
    bad[0] ^= 0xFF;
    let mut uni = host_sess.connection().open_uni().await.unwrap();
    uni.write_all(stream_id.as_bytes()).await.unwrap();
    uni.write_all(&2u64.to_be_bytes()).await.unwrap();
    uni.write_all(&bad).await.unwrap();
    uni.finish().unwrap();

    let Envelope::CameraFrame(wire_meta2) = viewer.recv_control().await.unwrap() else {
        panic!("expected second CameraFrame");
    };
    assert!(matches!(
        recv_camera_frame(&viewer, &mut inbound, &wire_meta2).await,
        Err(AvPtyError::Rejected(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn real_quic_audio_and_gamepad_enforce_capabilities_and_stream_membership() {
    let (sender, receiver) = quic_pair().await;
    let sender_fp = receiver.info().peer_fingerprint;
    let stream_id = Uuid::new_v4();
    let mut audio_in = AudioInbound::new();

    // Unsolicited AudioPcm over QUIC is dropped before AudioConfig is accepted.
    let pcm = AudioPcmPacket {
        stream_id,
        seq: 1,
        timestamp_ms: 20,
        data: vec![0x2A; 1920],
    };
    sender
        .send_control(&Envelope::AudioPcm(pcm.clone()))
        .await
        .unwrap();
    let Envelope::AudioPcm(unsolicited) = receiver.recv_control().await.unwrap() else {
        panic!("expected AudioPcm");
    };
    assert!(matches!(
        audio_in.on_packet(sender_fp, unsolicited),
        Err(AvPtyError::Unsolicited(_))
    ));

    let cfg = AudioStreamConfig {
        stream_id,
        sample_rate: 48_000,
        channels: 2,
        format: AudioSampleFormat::S16Le,
        enabled: true,
    };
    sender
        .send_control(&Envelope::AudioConfig(cfg))
        .await
        .unwrap();
    let Envelope::AudioConfig(wire_cfg) = receiver.recv_control().await.unwrap() else {
        panic!("expected AudioConfig");
    };
    assert!(
        audio_in
            .on_config(sender_fp, CapabilitySet::default_desk(), wire_cfg.clone())
            .is_err()
    );
    audio_in
        .on_config(sender_fp, caps(&[Capability::Audio]), wire_cfg)
        .unwrap();

    sender
        .send_control(&Envelope::AudioPcm(pcm.clone()))
        .await
        .unwrap();
    let Envelope::AudioPcm(accepted_pcm) = receiver.recv_control().await.unwrap() else {
        panic!("expected AudioPcm");
    };
    let (_, verified_pcm) = audio_in.on_packet(sender_fp, accepted_pcm).unwrap();
    assert_eq!(verified_pcm, pcm);

    // GamepadInput over real QUIC datagrams enforces Capability::Kvm and monotonic seq.
    let mut pad_host = GamepadHost::new();
    let dgram = KvmDatagram::GamepadInput {
        controller_id: 0,
        seq: 1,
        buttons_mask: 0b1011,
        lx: -12_000,
        ly: 8_500,
        rx: 0,
        ry: 0,
        lt: 64,
        rt: 255,
    };
    sender.send_datagram(&dgram).unwrap();
    let wire_dgram = receiver.recv_datagram().await.unwrap();
    assert!(
        pad_host
            .accept(sender_fp, CapabilitySet::empty(), &wire_dgram)
            .is_err()
    );
    assert_eq!(
        pad_host
            .accept(sender_fp, CapabilitySet::default_desk(), &wire_dgram)
            .unwrap(),
        Some(dgram)
    );
    assert_eq!(
        pad_host
            .accept(sender_fp, CapabilitySet::default_desk(), &wire_dgram)
            .unwrap(),
        None
    );
}
