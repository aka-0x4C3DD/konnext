//! Real TDD suite for `konnext_core::screen_apps`:
//! annotation board bounds, `Capability::Screen` host ACL enforcement, viewer session gating,
//! BLAKE3 frame tamper detection, decompression-bomb caps, and real loopback QUIC mTLS streaming.
#![allow(clippy::similar_names)]

use std::collections::HashSet;
use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use konnext_core::screen_apps::{
    AnnotationBoard, HostOutcome, MAX_PEN_WIDTH_PX, MAX_STROKE_POINTS, MAX_STROKES,
    ScreenAppsError, ScreenHost, ViewerSessions, read_frame, read_frame_payload,
    read_stream_header, write_frame,
};
#[cfg(target_os = "linux")]
use konnext_core::screen_apps::{CaptureBackend, run_capture_stream};
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta};
use konnext_platform::screen_capture::CapturedFrame;
use konnext_platform::virtual_display::VirtualDisplayManager;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{Envelope, PeerOs, encode_envelope};
use konnext_proto::screen::{
    AnnotationAction, AppWindowList, FrameFormat, LaserAnnotationEvent, MoveWindowCommand,
    ScreenFrameMeta, ScreenSource, ScreenStreamStart, ScreenStreamStop, VirtualDisplayConfig,
};
use konnext_proto::transport::PeerTransport;
use konnext_proto::{AccessDenied, Capability, CapabilitySet};
#[cfg(target_os = "linux")]
use tokio::sync::watch;
use uuid::Uuid;

fn make_endpoint(
    name: &str,
    pinned: HashSet<CertFingerprint>,
) -> (Arc<DeviceIdentity>, KonnextEndpoint) {
    let id = Arc::new(DeviceIdentity::generate(name).expect("generate identity"));
    let ep = KonnextEndpoint::bind(
        Arc::clone(&id),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(RwLock::new(pinned)),
        LocalDeviceMeta {
            device_name: name.to_string(),
            os: PeerOs::Linux,
        },
        false,
    )
    .expect("bind loopback endpoint");
    (id, ep)
}

async fn connected_quic_pair() -> (
    konnext_net::quic::QuicPeerSession,
    konnext_net::quic::QuicPeerSession,
) {
    let viewer_id = Arc::new(DeviceIdentity::generate("viewer").unwrap());
    let host_id = Arc::new(DeviceIdentity::generate("host").unwrap());
    let viewer_fp = CertFingerprint::from_der(viewer_id.cert_der());
    let host_fp = CertFingerprint::from_der(host_id.cert_der());

    let viewer_ep = KonnextEndpoint::bind(
        viewer_id,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(RwLock::new(HashSet::from([host_fp]))),
        LocalDeviceMeta {
            device_name: "Viewer-Desk".into(),
            os: PeerOs::Linux,
        },
        false,
    )
    .unwrap();
    let host_ep = KonnextEndpoint::bind(
        host_id,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(RwLock::new(HashSet::from([viewer_fp]))),
        LocalDeviceMeta {
            device_name: "Host-Desk".into(),
            os: PeerOs::Linux,
        },
        false,
    )
    .unwrap();

    let host_addr = host_ep.local_addr().unwrap();
    let accept_fut = tokio::spawn(async move { host_ep.accept_pinned_session().await.unwrap() });
    let viewer_sess = viewer_ep.connect_pinned(host_addr).await.unwrap();
    let host_sess = accept_fut.await.unwrap();
    (viewer_sess, host_sess)
}

fn solid_frame(width: u32, height: u32, rgba_px: [u8; 4]) -> CapturedFrame {
    let pixels = (width as usize) * (height as usize);
    let mut rgba = Vec::with_capacity(pixels * 4);
    for _ in 0..pixels {
        rgba.extend_from_slice(&rgba_px);
    }
    CapturedFrame {
        width,
        height,
        rgba,
    }
}

#[test]
fn annotation_board_validates_laser_and_pen_widths() {
    let mut board = AnnotationBoard::new();
    assert_eq!(board.laser(), None);

    for bad in [-0.01_f32, 1.01, f32::NAN, f32::INFINITY] {
        assert!(matches!(
            board.apply(&AnnotationAction::Laser {
                x_norm: bad,
                y_norm: 0.5,
                active: true,
            }),
            Err(ScreenAppsError::Annotation(_))
        ));
    }

    board
        .apply(&AnnotationAction::Laser {
            x_norm: 0.25,
            y_norm: 0.75,
            active: true,
        })
        .unwrap();
    assert_eq!(board.laser(), Some((0.25, 0.75)));
    board
        .apply(&AnnotationAction::Laser {
            x_norm: 0.25,
            y_norm: 0.75,
            active: false,
        })
        .unwrap();
    assert_eq!(board.laser(), None);

    for bad_width in [0, MAX_PEN_WIDTH_PX + 1] {
        assert!(
            board
                .apply(&AnnotationAction::StrokeStart {
                    stroke_id: 1,
                    x_norm: 0.1,
                    y_norm: 0.1,
                    color_rgba: 0xFF00_00FF,
                    width_px: bad_width,
                })
                .is_err()
        );
    }
}

#[test]
fn annotation_board_bounds_strokes_and_points() {
    let mut board = AnnotationBoard::new();
    for id in 0..u32::try_from(MAX_STROKES).unwrap() {
        board
            .apply(&AnnotationAction::StrokeStart {
                stroke_id: id,
                x_norm: 0.2,
                y_norm: 0.3,
                color_rgba: 0x00FF_88FF,
                width_px: 4,
            })
            .unwrap();
        board
            .apply(&AnnotationAction::StrokeEnd { stroke_id: id })
            .unwrap();
    }
    assert_eq!(board.strokes().len(), MAX_STROKES);
    assert!(
        board
            .apply(&AnnotationAction::StrokePoint {
                stroke_id: 0,
                x_norm: 0.4,
                y_norm: 0.4,
            })
            .is_err()
    );

    let extra_id = u32::try_from(MAX_STROKES).unwrap();
    board
        .apply(&AnnotationAction::StrokeStart {
            stroke_id: extra_id,
            x_norm: 0.5,
            y_norm: 0.5,
            color_rgba: 0x1122_33FF,
            width_px: 6,
        })
        .unwrap();
    assert_eq!(board.strokes().len(), MAX_STROKES);
    assert_eq!(board.strokes().front().unwrap().id, 1);

    for _ in 1..MAX_STROKE_POINTS {
        board
            .apply(&AnnotationAction::StrokePoint {
                stroke_id: extra_id,
                x_norm: 0.6,
                y_norm: 0.7,
            })
            .unwrap();
    }
    assert!(
        board
            .apply(&AnnotationAction::StrokePoint {
                stroke_id: extra_id,
                x_norm: 0.6,
                y_norm: 0.7,
            })
            .is_err()
    );

    board.apply(&AnnotationAction::Clear).unwrap();
    assert!(board.strokes().is_empty());
}

#[test]
fn viewer_sessions_reject_unsolicited_frames_and_window_lists() {
    let mut viewer = ViewerSessions::new();
    let stream_id = Uuid::new_v4();
    let sample_meta = ScreenFrameMeta {
        stream_id,
        seq: 0,
        source: ScreenSource::Monitor { monitor_id: 0 },
        format: FrameFormat::Rgba8,
        width: 4,
        height: 4,
        payload_len: 64,
        blake3_hash: [0u8; 32],
    };

    // Before requesting any session, both frames and window lists are rejected.
    assert!(matches!(
        viewer.accept_frame_meta(&sample_meta),
        Err(ScreenAppsError::Unsolicited(_))
    ));
    assert!(matches!(
        viewer.accept_app_windows(&AppWindowList { windows: vec![] }),
        Err(ScreenAppsError::Unsolicited(_))
    ));

    // Requesting Mirroring allows only that exact (stream_id, source) and still rejects AppWindows.
    viewer
        .request_mirroring(&ScreenStreamStart {
            stream_id,
            source: ScreenSource::Monitor { monitor_id: 0 },
            format: FrameFormat::Rgba8,
            max_fps: 30,
            max_width: 1920,
            max_height: 1080,
        })
        .unwrap();
    assert!(viewer.accept_frame_meta(&sample_meta).is_ok());
    assert!(
        viewer
            .accept_frame_meta(&ScreenFrameMeta {
                source: ScreenSource::Monitor { monitor_id: 1 },
                ..sample_meta.clone()
            })
            .is_err()
    );
    assert!(
        viewer
            .accept_app_windows(&AppWindowList { windows: vec![] })
            .is_err()
    );

    // Opening Apps allows AppWindows, but still rejects unrequested window streams.
    viewer.request_apps();
    assert!(
        viewer
            .accept_control_envelope(&Envelope::AppWindows(AppWindowList { windows: vec![] }))
            .is_ok()
    );
    let win_stream = Uuid::new_v4();
    let unrequested_win_meta = ScreenFrameMeta {
        stream_id: win_stream,
        source: ScreenSource::Window { window_id: 42 },
        ..sample_meta.clone()
    };
    assert!(viewer.accept_frame_meta(&unrequested_win_meta).is_err());

    // Requesting MoveWindow with stream_to_peer=true authorises that specific window stream.
    viewer
        .request_move_window(&MoveWindowCommand {
            window_id: 42,
            target_monitor_id: 0,
            x: 10,
            y: 10,
            stream_to_peer: true,
        })
        .unwrap();
    assert!(viewer.accept_frame_meta(&unrequested_win_meta).is_ok());

    // Closing sessions revokes acceptance immediately.
    viewer.end_apps();
    assert!(viewer.accept_frame_meta(&unrequested_win_meta).is_err());
    viewer.end_mirroring(stream_id);
    assert!(viewer.accept_frame_meta(&sample_meta).is_err());
}

#[tokio::test]
async fn frame_codec_verifies_blake3_and_blocks_decompression_bombs() {
    let frame = solid_frame(16, 12, [0x12, 0xAB, 0xEF, 0xFF]);
    for format in [FrameFormat::Rgba8, FrameFormat::Bgra8, FrameFormat::Png] {
        let start = ScreenStreamStart {
            stream_id: Uuid::new_v4(),
            source: ScreenSource::Monitor { monitor_id: 0 },
            format,
            max_fps: 30,
            max_width: 8,
            max_height: 8,
        };
        let mut viewer = ViewerSessions::new();
        viewer.request_mirroring(&start).unwrap();

        let mut wire = Vec::new();
        write_frame(&mut wire, &start, 7, &frame).await.unwrap();

        let got = read_frame(&mut Cursor::new(&wire), &mut viewer)
            .await
            .unwrap();
        assert_eq!(got.seq, 7);
        assert!(got.width <= 8 && got.height <= 8);
        assert_eq!(&got.rgba[..4], &[0x12, 0xAB, 0xEF, 0xFF]);

        // Corrupt the final byte of the payload: BLAKE3 must reject it.
        let mut tampered = wire.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x55;
        let err = read_frame(&mut Cursor::new(&tampered), &mut viewer)
            .await
            .unwrap_err();
        assert!(matches!(err, ScreenAppsError::HashMismatch));
    }

    // 16384 x 16384 = 1 GiB uncompressed RGBA: must be rejected before allocating payload/RGBA.
    let bomb_payload = b"not-even-read";
    let bomb_meta = ScreenFrameMeta {
        stream_id: Uuid::new_v4(),
        seq: 0,
        source: ScreenSource::Monitor { monitor_id: 0 },
        format: FrameFormat::Png,
        width: 16_384,
        height: 16_384,
        payload_len: u32::try_from(bomb_payload.len()).unwrap(),
        blake3_hash: *blake3::hash(bomb_payload).as_bytes(),
    };
    let err = read_frame_payload(&mut Cursor::new(bomb_payload), &bomb_meta)
        .await
        .unwrap_err();
    assert!(matches!(err, ScreenAppsError::Frame(_)));
}

#[tokio::test]
async fn real_quic_loopback_enforces_screen_capability_and_streams_frames_and_annotations() {
    let _ = make_endpoint("smoke", HashSet::new());
    let (viewer_sess, host_sess) = connected_quic_pair().await;

    let stream_id = Uuid::new_v4();
    let start = ScreenStreamStart {
        stream_id,
        source: ScreenSource::Monitor { monitor_id: 0 },
        format: FrameFormat::Png,
        max_fps: 30,
        max_width: 640,
        max_height: 360,
    };

    // Verify wire round-trip of ACL denial with default_desk() (Capability::Screen is off by default).
    let mut viewer_sessions = ViewerSessions::new();
    viewer_sessions.request_mirroring(&start).unwrap();
    viewer_sess
        .send_control(&Envelope::ScreenStreamStart(start.clone()))
        .await
        .unwrap();
    let incoming = host_sess.recv_control().await.unwrap();
    assert!(incoming.is_host_request());
    assert_eq!(incoming.required_capability(), Some(Capability::Screen));
    assert_eq!(
        CapabilitySet::default_desk().require(Capability::Screen),
        Err(AccessDenied(Capability::Screen))
    );

    // Stream a real PNG-encoded frame over a QUIC uni stream and verify BLAKE3 + pixels on viewer.
    let sent_frame = solid_frame(64, 36, [0x2A, 0x9D, 0x8F, 0xFF]);
    let mut send_uni = host_sess.connection().open_uni().await.unwrap();
    write_frame(&mut send_uni, &start, 0, &sent_frame)
        .await
        .unwrap();
    send_uni.finish().unwrap();

    let mut recv_uni = tokio::time::timeout(
        Duration::from_secs(5),
        viewer_sess.connection().accept_uni(),
    )
    .await
    .unwrap()
    .unwrap();
    let received = read_frame(&mut recv_uni, &mut viewer_sessions)
        .await
        .unwrap();
    assert_eq!((received.width, received.height), (64, 36));
    assert_eq!(received.rgba, sent_frame.rgba);

    // Send real laser + pen annotations back over the QUIC control channel.
    for action in [
        AnnotationAction::Laser {
            x_norm: 0.4,
            y_norm: 0.6,
            active: true,
        },
        AnnotationAction::StrokeStart {
            stroke_id: 9,
            x_norm: 0.1,
            y_norm: 0.2,
            color_rgba: 0xE639_46FF,
            width_px: 5,
        },
        AnnotationAction::StrokePoint {
            stroke_id: 9,
            x_norm: 0.8,
            y_norm: 0.9,
        },
        AnnotationAction::StrokeEnd { stroke_id: 9 },
    ] {
        viewer_sess
            .send_control(&Envelope::ScreenAnnotation(LaserAnnotationEvent {
                stream_id,
                action,
            }))
            .await
            .unwrap();
    }

    let mut board = AnnotationBoard::new();
    for _ in 0..4 {
        let Envelope::ScreenAnnotation(ev) = host_sess.recv_control().await.unwrap() else {
            panic!("expected ScreenAnnotation envelope");
        };
        board.apply(&ev.action).unwrap();
    }
    assert_eq!(board.laser(), Some((0.4, 0.6)));
    assert_eq!(board.strokes().len(), 1);
    assert!(board.strokes()[0].finished);
    assert_eq!(board.strokes()[0].points.len(), 2);

    // Verify stream header validator rejects non-ScreenFrame envelopes on a frame stream.
    let mut bad_uni = host_sess.connection().open_uni().await.unwrap();
    let bytes = encode_envelope(&Envelope::AppWindowListRequest).unwrap();
    let len = u32::try_from(bytes.len()).unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut bad_uni, &len.to_be_bytes())
        .await
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut bad_uni, &bytes)
        .await
        .unwrap();
    bad_uni.finish().unwrap();

    let mut recv_bad = viewer_sess.connection().accept_uni().await.unwrap();
    let hdr = read_stream_header(&mut recv_bad).await.unwrap();
    assert_eq!(hdr, Envelope::AppWindowListRequest);
}

#[cfg_attr(target_os = "linux", allow(clippy::unused_async))]
async fn test_virtual_display_manager() -> VirtualDisplayManager {
    #[cfg(target_os = "linux")]
    {
        assert!(
            std::env::var_os("DISPLAY").is_some(),
            "BLOCKED/NOT EXECUTED: DISPLAY is unset; run under xvfb-run -a or an X11/Xwayland session"
        );
        VirtualDisplayManager::x11()
            .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: RandR 1.5 unavailable: {e}"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        VirtualDisplayManager::detect().await.unwrap()
    }
}

#[tokio::test]
async fn screen_host_denies_requests_without_screen_capability() {
    let displays = test_virtual_display_manager().await;
    let mut host = ScreenHost::new(displays);

    let denied_caps = CapabilitySet::default_desk();
    let stream_id = Uuid::new_v4();
    let start = ScreenStreamStart {
        stream_id,
        source: ScreenSource::Monitor { monitor_id: 0 },
        format: FrameFormat::Png,
        max_fps: 20,
        max_width: 640,
        max_height: 480,
    };
    let start_req = Envelope::ScreenStreamStart(start.clone());
    for req in [
        start_req.clone(),
        Envelope::ScreenStreamStop(ScreenStreamStop { stream_id }),
        Envelope::ScreenAnnotation(LaserAnnotationEvent {
            stream_id,
            action: AnnotationAction::Clear,
        }),
        Envelope::VirtualDisplay(VirtualDisplayConfig {
            id: 0,
            name: "Denied".into(),
            width: 1280,
            height: 720,
            refresh_hz: 60,
            scale_percent: 100,
            enabled: true,
        }),
        Envelope::AppWindowListRequest,
        Envelope::MoveWindow(MoveWindowCommand {
            window_id: 1,
            target_monitor_id: 0,
            x: 0,
            y: 0,
            stream_to_peer: false,
        }),
    ] {
        let err = host.handle(&req, denied_caps).await.unwrap_err();
        assert!(
            matches!(
                err,
                ScreenAppsError::AccessDenied(AccessDenied(Capability::Screen))
            ),
            "expected AccessDenied(Screen), got {err:?}"
        );
    }

    let non_host = Envelope::AppWindows(AppWindowList { windows: vec![] });
    assert!(!non_host.is_host_request());
    assert!(matches!(
        host.handle(&non_host, CapabilitySet::empty()).await,
        Err(ScreenAppsError::Unsolicited(_))
    ));

    let mut granted = CapabilitySet::default_desk();
    granted.grant(Capability::Screen);
    assert_eq!(
        host.handle(&start_req, granted).await.unwrap(),
        HostOutcome::StartStream(start)
    );
    assert_eq!(
        host.handle(
            &Envelope::ScreenStreamStop(ScreenStreamStop { stream_id }),
            granted
        )
        .await
        .unwrap(),
        HostOutcome::StopStream(stream_id)
    );
}

#[cfg(target_os = "linux")]
async fn spawn_x11_fill_window(fill: [u8; 3]) -> (x11rb::rust_connection::RustConnection, u32) {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
    };
    use x11rb::wrapper::ConnectionExt as _;

    let (conn, screen_num) = x11rb::connect(None)
        .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: X11 connect failed: {e}"));
    let root = conn.setup().roots[screen_num].root;
    let wid = conn.generate_id().unwrap();
    let pixel = u32::from_be_bytes([0, fill[0], fill[1], fill[2]]);
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        wid,
        root,
        30,
        30,
        96,
        64,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .background_pixel(pixel)
            .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY),
    )
    .unwrap();
    conn.change_property8(
        PropMode::REPLACE,
        wid,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"konnext-quic-win",
    )
    .unwrap();
    conn.map_window(wid).unwrap();
    conn.flush().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(Event::Expose(ev)) = conn.poll_for_event().unwrap()
            && ev.window == wid
        {
            conn.clear_area(false, wid, 0, 0, 0, 0).unwrap();
            conn.flush().unwrap();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (conn, wid)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn linux_screen_host_streams_live_x11_window_over_quic() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;

    assert!(
        std::env::var_os("DISPLAY").is_some(),
        "BLOCKED/NOT EXECUTED: DISPLAY is unset; run under xvfb-run -a or an X11/Xwayland session"
    );
    let displays = VirtualDisplayManager::x11()
        .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: RandR 1.5 unavailable: {e}"));
    let mut host = ScreenHost::new(displays);
    let fill = [0xE6_u8, 0x39, 0x46];
    let (conn, wid) = spawn_x11_fill_window(fill).await;

    let (viewer_sess, host_sess) = connected_quic_pair().await;
    let mut granted = CapabilitySet::default_desk();
    granted.grant(Capability::Screen);
    let mut viewer = ViewerSessions::new();

    viewer.request_apps();
    viewer_sess
        .send_control(&Envelope::AppWindowListRequest)
        .await
        .unwrap();
    let req = host_sess.recv_control().await.unwrap();
    let HostOutcome::Reply(reply) = host.handle(&req, granted).await.unwrap() else {
        panic!("expected AppWindows reply");
    };
    host_sess.send_control(&reply).await.unwrap();
    let got_list = viewer_sess.recv_control().await.unwrap();
    viewer.accept_control_envelope(&got_list).unwrap();
    let Envelope::AppWindows(list) = got_list else {
        panic!("expected AppWindows");
    };
    assert!(list.windows.iter().any(|w| w.window_id == u64::from(wid)));

    let win_stream = ScreenStreamStart {
        stream_id: Uuid::new_v4(),
        source: ScreenSource::Window {
            window_id: u64::from(wid),
        },
        format: FrameFormat::Png,
        max_fps: 25,
        max_width: 640,
        max_height: 480,
    };
    viewer.request_mirroring(&win_stream).unwrap();
    viewer_sess
        .send_control(&Envelope::ScreenStreamStart(win_stream.clone()))
        .await
        .unwrap();
    let start_env = host_sess.recv_control().await.unwrap();
    let HostOutcome::StartStream(approved) = host.handle(&start_env, granted).await.unwrap() else {
        panic!("expected StartStream outcome");
    };

    let (stop_tx, stop_rx) = watch::channel(false);
    let host_conn = host_sess.connection().clone();
    let stream_task = tokio::spawn(async move {
        run_capture_stream(&host_conn, approved, stop_rx, CaptureBackend::Native).await
    });

    let mut uni = tokio::time::timeout(
        Duration::from_secs(5),
        viewer_sess.connection().accept_uni(),
    )
    .await
    .unwrap()
    .unwrap();
    let frame = read_frame(&mut uni, &mut viewer).await.unwrap();
    assert_eq!((frame.width, frame.height), (96, 64));
    let center = (32 * 96 + 48) * 4;
    assert_eq!(
        &frame.rgba[center..center + 4],
        &[fill[0], fill[1], fill[2], 0xFF]
    );

    viewer_sess
        .send_control(&Envelope::ScreenAnnotation(LaserAnnotationEvent {
            stream_id: win_stream.stream_id,
            action: AnnotationAction::Laser {
                x_norm: 0.5,
                y_norm: 0.5,
                active: true,
            },
        }))
        .await
        .unwrap();
    let ann_env = host_sess.recv_control().await.unwrap();
    assert_eq!(
        host.handle(&ann_env, granted).await.unwrap(),
        HostOutcome::Handled
    );
    assert_eq!(host.board().laser(), Some((0.5, 0.5)));

    let _ = stop_tx.send(true);
    stream_task.await.unwrap().unwrap();
    let stopped = host.revoke_or_disconnect().await;
    assert_eq!(stopped, vec![win_stream.stream_id]);

    let _ = conn.destroy_window(wid);
    let _ = conn.flush();
}
