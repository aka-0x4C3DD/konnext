use konnext_proto::desktop_deep::{
    ClipboardPngChunk, DebugTelemetrySnapshot, DiagnosticSeverity, EdgeDragModifier,
    EdgeDragPayload, EdgeDragTransfer, MAX_CLIPBOARD_CHUNK_BYTES, MAX_DIAGNOSTIC_ENGINES,
    MAX_DIAGNOSTIC_LINES, MAX_DIAGNOSTIC_TEXT_BYTES, MAX_EDGE_DRAG_FILES,
    MAX_NOTIFICATION_ACTION_BYTES, MAX_NOTIFICATION_TEXT_BYTES, MediaKeyAction,
    NotificationActionInvoke, NotificationInlineReply, NotificationProgressUpdate,
    OverviewQuickAction, PeerBatteryStatus, PeerDiagnosticLine, PortalReturnMode, TrackpadGesture,
    chunk_clipboard_png, reassemble_clipboard_png,
};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::media::{
    MAX_VIDEO_HEIGHT, MAX_VIDEO_WIDTH, StreamPlaybackMode, VideoCodec, VideoFrameMeta,
    VideoKeyframeRequest, VideoStreamConfig, negotiate_video_codec,
};
use konnext_proto::message::{
    Envelope, FileEntryMeta, KvmDatagram, MAX_CLIPBOARD_IMAGE_BYTES, ScreenEdge, StylusSample,
    decode_datagram, decode_envelope, encode_datagram, encode_envelope,
};
use konnext_proto::offnet::{
    OffNetRole, OffNetSpakeHello, OffNetSpakeSession, ReplayWindow64, TransportKind,
    derive_offnet_session_keys, offnet_frame_aad, open_offnet_frame, seal_offnet_frame,
};
use konnext_proto::screen::{
    FrameFormat, MAX_FRAME_PAYLOAD_BYTES, MAX_NAME_BYTES, MAX_TITLE_BYTES, ScreenSource,
    ScreenStreamStart,
};
use konnext_proto::transport::PeerSessionInfo;
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

const SID: Uuid = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);

fn digest(label: &[u8]) -> [u8; 32] {
    *blake3::hash(label).as_bytes()
}

fn rejects_env(env: &Envelope) {
    assert!(encode_envelope(env).is_err(), "encode must reject {env:?}");
    let raw = postcard::to_allocvec(env).expect("raw serialize");
    assert!(
        decode_envelope(&raw).is_err(),
        "decode must reject hostile {env:?}"
    );
}

#[test]
fn video_codecs_playback_modes_and_8k_bounds_validate_and_negotiate() {
    assert_eq!(MAX_VIDEO_WIDTH, 7_680);
    assert_eq!(MAX_VIDEO_HEIGHT, 4_320);

    assert_eq!(
        negotiate_video_codec(
            &[VideoCodec::Hevc, VideoCodec::H264, VideoCodec::RawRgba8],
            &[VideoCodec::H264, VideoCodec::RawRgba8],
        ),
        VideoCodec::H264
    );
    assert_eq!(
        negotiate_video_codec(&[VideoCodec::Hevc], &[VideoCodec::H264]),
        VideoCodec::RawRgba8
    );

    let legacy = ScreenStreamStart {
        stream_id: SID,
        source: ScreenSource::Monitor { monitor_id: 0 },
        format: FrameFormat::Rgba8,
        max_fps: 60,
        max_width: 3_840,
        max_height: 2_160,
    };
    let cfg = VideoStreamConfig::from_screen_start(
        &legacy,
        vec![VideoCodec::H264, VideoCodec::RawRgba8],
        StreamPlaybackMode::Fastest,
    );
    assert_eq!(cfg.playback_mode, StreamPlaybackMode::Fastest);

    let env_cfg = Envelope::VideoStreamStart(cfg.clone());
    assert_eq!(env_cfg.required_capability(), Some(Capability::Screen));
    assert!(env_cfg.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&env_cfg).unwrap()).unwrap(),
        env_cfg
    );

    let mut cfg_8k = cfg.clone();
    cfg_8k.max_width = MAX_VIDEO_WIDTH;
    cfg_8k.max_height = MAX_VIDEO_HEIGHT;
    cfg_8k.playback_mode = StreamPlaybackMode::Steady;
    assert!(encode_envelope(&Envelope::VideoStreamStart(cfg_8k.clone())).is_ok());

    let mut bad_w = cfg_8k.clone();
    bad_w.max_width = MAX_VIDEO_WIDTH + 1;
    rejects_env(&Envelope::VideoStreamStart(bad_w));

    let mut bad_h = cfg_8k.clone();
    bad_h.max_height = MAX_VIDEO_HEIGHT + 1;
    rejects_env(&Envelope::VideoStreamStart(bad_h));

    let mut bad_codecs = cfg_8k;
    bad_codecs.preferred_codecs.clear();
    rejects_env(&Envelope::VideoStreamStart(bad_codecs));

    let frame = VideoFrameMeta {
        stream_id: SID,
        seq: 42,
        codec: VideoCodec::Hevc,
        keyframe: true,
        width: MAX_VIDEO_WIDTH,
        height: MAX_VIDEO_HEIGHT,
        timestamp_ms: 12_345,
        payload_len: MAX_FRAME_PAYLOAD_BYTES,
        blake3_hash: digest(b"hevc-idr"),
    };
    let env_frame = Envelope::VideoFrame(frame.clone());
    assert_eq!(env_frame.required_capability(), Some(Capability::Screen));
    assert!(!env_frame.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&env_frame).unwrap()).unwrap(),
        env_frame
    );

    rejects_env(&Envelope::VideoFrame(VideoFrameMeta {
        width: 0,
        ..frame.clone()
    }));
    rejects_env(&Envelope::VideoFrame(VideoFrameMeta {
        payload_len: MAX_FRAME_PAYLOAD_BYTES + 1,
        ..frame
    }));

    let key_req = Envelope::VideoKeyframeRequest(VideoKeyframeRequest {
        stream_id: SID,
        reason_seq: 41,
    });
    assert_eq!(key_req.required_capability(), Some(Capability::Screen));
    assert!(key_req.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&key_req).unwrap()).unwrap(),
        key_req
    );
}

#[test]
fn stylus_sample_validates_finite_and_unit_ranges_in_datagram_and_envelope() {
    let sample = StylusSample {
        x_norm: 0.25,
        y_norm: 0.75,
        pressure: 0.85,
        tilt_x: -0.5,
        tilt_y: 1.0,
        barrel_button: true,
        eraser: false,
        tip_down: true,
    };

    let dgram = KvmDatagram::StylusInput { seq: 17, sample };
    assert_eq!(dgram.required_capability(), Capability::Kvm);
    let raw_dgram = encode_datagram(&dgram).expect("encode stylus datagram");
    assert!(
        raw_dgram.len() <= 40,
        "stylus datagram too large: {}",
        raw_dgram.len()
    );
    assert_eq!(decode_datagram(&raw_dgram).unwrap(), dgram);

    let env = Envelope::StylusInput(sample);
    assert_eq!(env.required_capability(), Some(Capability::Kvm));
    assert!(env.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
        env
    );

    let bad_samples = [
        StylusSample {
            x_norm: 1.01,
            ..sample
        },
        StylusSample {
            x_norm: f32::NAN,
            ..sample
        },
        StylusSample {
            y_norm: -0.01,
            ..sample
        },
        StylusSample {
            y_norm: f32::INFINITY,
            ..sample
        },
        StylusSample {
            pressure: 1.5,
            ..sample
        },
        StylusSample {
            pressure: f32::NEG_INFINITY,
            ..sample
        },
        StylusSample {
            tilt_x: -1.01,
            ..sample
        },
        StylusSample {
            tilt_y: 1.01,
            ..sample
        },
        StylusSample {
            tilt_y: f32::NAN,
            ..sample
        },
    ];

    for bad in bad_samples {
        let bad_dgram = KvmDatagram::StylusInput {
            seq: 1,
            sample: bad,
        };
        assert!(encode_datagram(&bad_dgram).is_err());
        let hostile_bytes = postcard::to_allocvec(&bad_dgram).unwrap();
        assert!(decode_datagram(&hostile_bytes).is_err());

        rejects_env(&Envelope::StylusInput(bad));
    }
}

#[test]
fn offnet_spake2_handshake_and_key_binding() {
    let alice = DeviceIdentity::generate("alice-laptop").expect("alice");
    let bob = DeviceIdentity::generate("bob-desktop").expect("bob");
    let mallory = DeviceIdentity::generate("mallory").expect("mallory");

    // Real SPAKE2 exchange over BLE GATT using a shared rendezvous secret.
    let (spake_a, hello_a) =
        OffNetSpakeSession::start(TransportKind::BleGatt, alice.fingerprint(), b"739204")
            .expect("alice spake start");
    let (spake_b, hello_b) =
        OffNetSpakeSession::start(TransportKind::BleGatt, bob.fingerprint(), b"739204")
            .expect("bob spake start");

    let env_hello_a = Envelope::OffNetSpakeHello(hello_a.clone());
    assert_eq!(env_hello_a.required_capability(), None);
    assert!(!env_hello_a.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&env_hello_a).unwrap()).unwrap(),
        env_hello_a
    );

    let sess_a = spake_a
        .finish(OffNetRole::Initiator, &hello_a, &hello_b)
        .expect("alice offnet keys");
    let sess_b = spake_b
        .finish(OffNetRole::Responder, &hello_a, &hello_b)
        .expect("bob offnet keys");

    // Wrong SPAKE2 credential produces mismatched confirmation MACs.
    let (bad_spake_a, bad_hello_a) =
        OffNetSpakeSession::start(TransportKind::WifiDirect, alice.fingerprint(), b"111111")
            .unwrap();
    let (bad_spake_b, bad_hello_b) =
        OffNetSpakeSession::start(TransportKind::WifiDirect, bob.fingerprint(), b"999999").unwrap();
    let bad_sess_a = bad_spake_a
        .finish(OffNetRole::Initiator, &bad_hello_a, &bad_hello_b)
        .unwrap();
    let bad_sess_b = bad_spake_b
        .finish(OffNetRole::Responder, &bad_hello_a, &bad_hello_b)
        .unwrap();
    assert!(!bad_sess_b.verify_peer_confirm(
        OffNetRole::Responder,
        &bad_sess_a.local_confirm(OffNetRole::Initiator, alice.fingerprint()),
        alice.fingerprint(),
    ));

    let transcript = OffNetSpakeHello::transcript_context(&hello_a, &hello_b).expect("transcript");
    let shared_secret = *blake3::hash(b"direct-kdf-check").as_bytes();

    let confirm_a = sess_a.local_confirm(OffNetRole::Initiator, alice.fingerprint());
    let confirm_b = sess_b.local_confirm(OffNetRole::Responder, bob.fingerprint());
    assert!(sess_b.verify_peer_confirm(OffNetRole::Responder, &confirm_a, alice.fingerprint()));
    assert!(sess_a.verify_peer_confirm(OffNetRole::Initiator, &confirm_b, bob.fingerprint()));

    // Wrong fingerprint or MAC must be rejected.
    assert!(!sess_b.verify_peer_confirm(OffNetRole::Responder, &confirm_a, mallory.fingerprint()));
    let mut bad_confirm = confirm_a.clone();
    bad_confirm.confirm_mac[0] ^= 0xFF;
    assert!(!sess_b.verify_peer_confirm(OffNetRole::Responder, &bad_confirm, alice.fingerprint()));

    let env_confirm_a = Envelope::OffNetAuthConfirm(confirm_a);
    assert_eq!(env_confirm_a.required_capability(), None);
    assert!(!env_confirm_a.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&env_confirm_a).unwrap()).unwrap(),
        env_confirm_a
    );

    // Binding check: changing responder fingerprint or transcript changes derived keys.
    let derived_ab = derive_offnet_session_keys(
        &shared_secret,
        alice.fingerprint(),
        bob.fingerprint(),
        &transcript,
    )
    .expect("ab keys");
    let derived_mallory = derive_offnet_session_keys(
        &shared_secret,
        alice.fingerprint(),
        mallory.fingerprint(),
        &transcript,
    )
    .expect("mallory keys");
    assert_ne!(
        derived_mallory.initiator_confirm_mac,
        derived_ab.initiator_confirm_mac
    );
    let derived_diff_ctx = derive_offnet_session_keys(
        &shared_secret,
        alice.fingerprint(),
        bob.fingerprint(),
        b"different-transcript",
    )
    .expect("diff ctx keys");
    assert_ne!(
        derived_diff_ctx.initiator_confirm_mac,
        derived_ab.initiator_confirm_mac
    );
    assert!(
        derive_offnet_session_keys(&[], alice.fingerprint(), bob.fingerprint(), &transcript)
            .is_err()
    );
}

#[test]
fn offnet_chacha20poly1305_framing_and_replay_window64() {
    let alice = DeviceIdentity::generate("alice-frame").expect("alice");
    let bob = DeviceIdentity::generate("bob-frame").expect("bob");
    let (spake_a, hello_a) =
        OffNetSpakeSession::start(TransportKind::BleGatt, alice.fingerprint(), b"739204").unwrap();
    let (spake_b, hello_b) =
        OffNetSpakeSession::start(TransportKind::BleGatt, bob.fingerprint(), b"739204").unwrap();
    let sess_a = spake_a
        .finish(OffNetRole::Initiator, &hello_a, &hello_b)
        .unwrap();
    let sess_b = spake_b
        .finish(OffNetRole::Responder, &hello_a, &hello_b)
        .unwrap();

    let aad_a2b = offnet_frame_aad(
        TransportKind::BleGatt,
        alice.fingerprint(),
        bob.fingerprint(),
    );
    let aad_b2a = offnet_frame_aad(
        TransportKind::BleGatt,
        bob.fingerprint(),
        alice.fingerprint(),
    );
    let (mut rx_b, mut rx_a) = (ReplayWindow64::new(), ReplayWindow64::new());
    let tx_a = sess_a.directional(OffNetRole::Initiator, true);
    let rx_key_b = sess_b.directional(OffNetRole::Responder, false);

    let ping = |seq| encode_envelope(&Envelope::Ping { seq }).unwrap();
    let frame = |seq| seal_offnet_frame(tx_a, seq, &aad_a2b, &ping(seq)).unwrap();
    let (f1, f2, f6, f7, f10, f70, f71) = (
        frame(1),
        frame(2),
        frame(6),
        frame(7),
        frame(10),
        frame(70),
        frame(71),
    );

    // Receive seq 10, then out-of-order seq 2 and seq 1, then reject duplicates.
    assert_eq!(
        open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f10).unwrap(),
        (10, ping(10))
    );
    assert_eq!(
        open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f2).unwrap(),
        (2, ping(2))
    );
    assert_eq!(
        open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f1).unwrap(),
        (1, ping(1))
    );
    assert!(open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f2).is_err());

    // Advance window to 70: seq 7 (delta = 63) succeeds, seq 6 (delta = 64) fails.
    assert_eq!(
        open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f70).unwrap(),
        (70, ping(70))
    );
    assert_eq!(
        open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f7).unwrap(),
        (7, ping(7))
    );
    assert!(open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f6).is_err());

    // Tampered ciphertext or wrong AAD fails AND must NOT poison ReplayWindow64 even with huge seq.
    let mut forged = seal_offnet_frame(tx_a, 999_999, &aad_a2b, b"forged").unwrap();
    let last = forged.len() - 1;
    forged[last] ^= 0x01;
    assert!(open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &forged).is_err());
    assert_eq!(rx_b.max_seq(), Some(70));

    let wrong_aad = offnet_frame_aad(
        TransportKind::WifiDirect,
        alice.fingerprint(),
        bob.fingerprint(),
    );
    assert!(open_offnet_frame(rx_key_b, &mut rx_b, &wrong_aad, &f71).is_err());
    assert_eq!(
        open_offnet_frame(rx_key_b, &mut rx_b, &aad_a2b, &f71).unwrap(),
        (71, ping(71))
    );

    // Reverse direction uses distinct keys.
    let tx_b = sess_b.directional(OffNetRole::Responder, true);
    let rx_key_a = sess_a.directional(OffNetRole::Initiator, false);
    let pong_payload = encode_envelope(&Envelope::Pong { seq: 1 }).unwrap();
    let b2a_frame = seal_offnet_frame(tx_b, 1, &aad_b2a, &pong_payload).unwrap();
    assert!(open_offnet_frame(rx_key_b, &mut ReplayWindow64::new(), &aad_b2a, &b2a_frame).is_err());
    assert_eq!(
        open_offnet_frame(rx_key_a, &mut rx_a, &aad_b2a, &b2a_frame).unwrap(),
        (1, pong_payload)
    );
}

#[test]
fn desktop_deep_overview_and_battery_enforce_bounds_and_acls() {
    let desk = CapabilitySet::default_desk();
    for (action, expected_cap) in [
        (OverviewQuickAction::Ring, Capability::Audio),
        (OverviewQuickAction::LockScreen, Capability::Power),
        (OverviewQuickAction::Sleep, Capability::Power),
        (
            OverviewQuickAction::SetDoNotDisturb(true),
            Capability::Power,
        ),
        (OverviewQuickAction::SetMasterVolume(75), Capability::Audio),
    ] {
        let env = Envelope::OverviewAction(action);
        assert_eq!(env.required_capability(), Some(expected_cap));
        assert!(env.is_host_request());
        assert!(desk.require(expected_cap).is_err());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }
    rejects_env(&Envelope::OverviewAction(
        OverviewQuickAction::SetMasterVolume(101),
    ));

    let bat = Envelope::PeerBattery(PeerBatteryStatus {
        present: true,
        percent: 84,
        charging: true,
    });
    assert_eq!(bat.required_capability(), None);
    assert!(!bat.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&bat).unwrap()).unwrap(),
        bat
    );
    assert!(
        encode_envelope(&Envelope::PeerBattery(PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: false,
        }))
        .is_ok()
    );
    for bad in [
        PeerBatteryStatus {
            present: true,
            percent: 101,
            charging: false,
        },
        PeerBatteryStatus {
            present: false,
            percent: 10,
            charging: false,
        },
        PeerBatteryStatus {
            present: false,
            percent: 0,
            charging: true,
        },
    ] {
        rejects_env(&Envelope::PeerBattery(bad));
    }
}

#[test]
fn portal_gestures_and_media_keys_enforce_bounds_and_acls() {
    for mode in [
        PortalReturnMode::GoingThere,
        PortalReturnMode::ComingBack,
        PortalReturnMode::Both,
    ] {
        let env = Envelope::PortalReturnPolicy(mode);
        assert_eq!(env.required_capability(), Some(Capability::Kvm));
        assert!(env.is_host_request());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }
    for gesture in [
        TrackpadGesture::SwipeLeft,
        TrackpadGesture::SwipeRight,
        TrackpadGesture::SwipeUp,
        TrackpadGesture::SwipeDown,
        TrackpadGesture::PinchZoom {
            scale_delta_milli: -250,
        },
        TrackpadGesture::ShowDesktop,
    ] {
        let env = Envelope::TrackpadGesture(gesture);
        assert_eq!(env.required_capability(), Some(Capability::Kvm));
        assert!(env.is_host_request());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }
    rejects_env(&Envelope::TrackpadGesture(TrackpadGesture::PinchZoom {
        scale_delta_milli: 0,
    }));
    rejects_env(&Envelope::TrackpadGesture(TrackpadGesture::PinchZoom {
        scale_delta_milli: 10_001,
    }));

    for key in [
        MediaKeyAction::BrightnessUp,
        MediaKeyAction::BrightnessDown,
        MediaKeyAction::Mute,
        MediaKeyAction::VolumeUp,
        MediaKeyAction::VolumeDown,
        MediaKeyAction::PlayPause,
    ] {
        let env = Envelope::MediaKey(key);
        assert_eq!(env.required_capability(), Some(Capability::Kvm));
        assert!(env.is_host_request());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }
}

#[test]
fn edge_drag_transfer_enforces_paths_modifiers_and_acls() {
    let desk = CapabilitySet::default_desk();

    let drag_files = Envelope::EdgeDragTransfer(EdgeDragTransfer {
        edge: ScreenEdge::Right,
        offset_norm: 0.5,
        modifier: EdgeDragModifier::RightCtrl,
        payload: EdgeDragPayload::Files {
            transfer_id: SID,
            files: vec![FileEntryMeta {
                relative_path: "docs/notes.txt".into(),
                size: 128,
                blake3_hash: digest(b"notes"),
            }],
        },
    });
    assert_eq!(drag_files.required_capability(), Some(Capability::Files));
    assert!(drag_files.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&drag_files).unwrap()).unwrap(),
        drag_files
    );

    let drag_window = Envelope::EdgeDragTransfer(EdgeDragTransfer {
        edge: ScreenEdge::Left,
        offset_norm: 0.3,
        modifier: EdgeDragModifier::RightCmd,
        payload: EdgeDragPayload::Window {
            window_id: 99,
            target_monitor_id: 1,
        },
    });
    assert_eq!(drag_window.required_capability(), Some(Capability::Screen));
    assert!(drag_window.is_host_request());
    assert!(desk.require(Capability::Screen).is_err());

    rejects_env(&Envelope::EdgeDragTransfer(EdgeDragTransfer {
        edge: ScreenEdge::Top,
        offset_norm: 1.2,
        modifier: EdgeDragModifier::RightCtrl,
        payload: EdgeDragPayload::Window {
            window_id: 1,
            target_monitor_id: 0,
        },
    }));
    rejects_env(&Envelope::EdgeDragTransfer(EdgeDragTransfer {
        edge: ScreenEdge::Bottom,
        offset_norm: 0.4,
        modifier: EdgeDragModifier::RightCtrl,
        payload: EdgeDragPayload::Files {
            transfer_id: SID,
            files: vec![FileEntryMeta {
                relative_path: "../escape.txt".into(),
                size: 10,
                blake3_hash: digest(b"bad"),
            }],
        },
    }));
    rejects_env(&Envelope::EdgeDragTransfer(EdgeDragTransfer {
        edge: ScreenEdge::Bottom,
        offset_norm: 0.4,
        modifier: EdgeDragModifier::RightCtrl,
        payload: EdgeDragPayload::Files {
            transfer_id: SID,
            files: vec![
                FileEntryMeta {
                    relative_path: "ok.txt".into(),
                    size: 1,
                    blake3_hash: digest(b"ok"),
                };
                MAX_EDGE_DRAG_FILES + 1
            ],
        },
    }));
}

#[test]
fn clipboard_png_chunk_sync_matches_clip_image_meta_and_rejects_tampering() {
    let png_bytes: Vec<u8> = (0..(150 * 1024))
        .map(|i| u8::try_from((i * 17 + 3) % 251).unwrap())
        .collect();
    let expected_hash = digest(&png_bytes);
    let expected_len = u32::try_from(png_bytes.len()).unwrap();

    let meta = Envelope::ClipImageMeta {
        seq: 7,
        width: 800,
        height: 600,
        png_len: expected_len,
        blake3_hash: expected_hash,
    };
    assert_eq!(meta.required_capability(), Some(Capability::Clipboard));

    let chunks = chunk_clipboard_png(7, &png_bytes).expect("chunk png");
    assert_eq!(chunks.len(), 3);
    for c in &chunks {
        let env = Envelope::ClipboardPngChunk(c.clone());
        assert_eq!(env.required_capability(), Some(Capability::Clipboard));
        assert!(!env.is_host_request());
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }

    // Out-of-order reassembly matches ClipImageMeta digest.
    let reordered = vec![chunks[2].clone(), chunks[0].clone(), chunks[1].clone()];
    let reassembled =
        reassemble_clipboard_png(&reordered, expected_len, expected_hash).expect("reassemble");
    assert_eq!(reassembled, png_bytes);

    // Tampered chunk fails BLAKE3 verification.
    let mut tampered = chunks.clone();
    tampered[1].data[0] ^= 0xFF;
    assert!(reassemble_clipboard_png(&tampered, expected_len, expected_hash).is_err());

    // Missing or duplicate chunk fails.
    assert!(reassemble_clipboard_png(&chunks[..2], expected_len, expected_hash).is_err());
    let dup = vec![chunks[0].clone(), chunks[0].clone(), chunks[2].clone()];
    assert!(reassemble_clipboard_png(&dup, expected_len, expected_hash).is_err());

    // Bounds validation on ClipboardPngChunk.
    rejects_env(&Envelope::ClipboardPngChunk(ClipboardPngChunk {
        seq: 1,
        chunk_index: 0,
        total_chunks: 1,
        total_len: u32::try_from(MAX_CLIPBOARD_IMAGE_BYTES + 1).unwrap(),
        image_blake3: expected_hash,
        data: vec![1],
    }));
    rejects_env(&Envelope::ClipboardPngChunk(ClipboardPngChunk {
        seq: 1,
        chunk_index: 0,
        total_chunks: 1,
        total_len: u32::try_from(MAX_CLIPBOARD_CHUNK_BYTES + 1).unwrap(),
        image_blake3: expected_hash,
        data: vec![1; MAX_CLIPBOARD_CHUNK_BYTES + 1],
    }));
    rejects_env(&Envelope::ClipboardPngChunk(ClipboardPngChunk {
        seq: 1,
        chunk_index: 1,
        total_chunks: 1,
        total_len: 10,
        image_blake3: expected_hash,
        data: vec![1; 10],
    }));
}

#[test]
fn interactive_notifications_roundtrip_and_enforce_bounds() {
    let act = Envelope::NotificationActionInvoke(NotificationActionInvoke {
        notification_id: SID,
        action_id: "approve".into(),
    });
    assert_eq!(act.required_capability(), Some(Capability::Kvm));
    assert!(act.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&act).unwrap()).unwrap(),
        act
    );
    rejects_env(&Envelope::NotificationActionInvoke(
        NotificationActionInvoke {
            notification_id: SID,
            action_id: "x".repeat(MAX_NOTIFICATION_ACTION_BYTES + 1),
        },
    ));

    let reply = Envelope::NotificationInlineReply(NotificationInlineReply {
        notification_id: SID,
        action_id: "reply".into(),
        reply_text: "On my way!".into(),
    });
    assert_eq!(reply.required_capability(), Some(Capability::Kvm));
    assert!(reply.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&reply).unwrap()).unwrap(),
        reply
    );
    rejects_env(&Envelope::NotificationInlineReply(
        NotificationInlineReply {
            notification_id: SID,
            action_id: "reply".into(),
            reply_text: "bad\0text".into(),
        },
    ));
    rejects_env(&Envelope::NotificationInlineReply(
        NotificationInlineReply {
            notification_id: SID,
            action_id: "reply".into(),
            reply_text: "r".repeat(MAX_NOTIFICATION_TEXT_BYTES + 1),
        },
    ));

    let prog = Envelope::NotificationProgressUpdate(NotificationProgressUpdate {
        notification_id: SID,
        title: "Uploading ISO".into(),
        progress_percent: Some(65),
        completed: false,
    });
    assert_eq!(prog.required_capability(), None);
    assert!(!prog.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&prog).unwrap()).unwrap(),
        prog
    );
    rejects_env(&Envelope::NotificationProgressUpdate(
        NotificationProgressUpdate {
            notification_id: SID,
            title: "t".repeat(MAX_TITLE_BYTES + 1),
            progress_percent: Some(101),
            completed: false,
        },
    ));
}

#[test]
fn debug_telemetry_snapshot_roundtrips_and_enforces_bounds() {
    let snap = DebugTelemetrySnapshot {
        transport: TransportKind::QuicLan,
        engines_in_use: vec!["quic".into(), "openh264".into()],
        rtt_ms: 4,
        dropped_datagrams: 0,
        lines: vec![PeerDiagnosticLine {
            timestamp_ms: 1_700_000_000_000,
            severity: DiagnosticSeverity::Info,
            subsystem: "video".into(),
            message: "switched to H.264 60fps".into(),
        }],
    };
    let env_snap = Envelope::DebugTelemetry(snap.clone());
    assert_eq!(env_snap.required_capability(), None);
    assert!(!env_snap.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&env_snap).unwrap()).unwrap(),
        env_snap
    );

    rejects_env(&Envelope::DebugTelemetry(DebugTelemetrySnapshot {
        engines_in_use: vec!["e".into(); MAX_DIAGNOSTIC_ENGINES + 1],
        ..snap.clone()
    }));
    rejects_env(&Envelope::DebugTelemetry(DebugTelemetrySnapshot {
        lines: vec![
            PeerDiagnosticLine {
                timestamp_ms: 1,
                severity: DiagnosticSeverity::Warn,
                subsystem: "s".repeat(MAX_NAME_BYTES + 1),
                message: "m".into(),
            };
            1
        ],
        ..snap.clone()
    }));
    rejects_env(&Envelope::DebugTelemetry(DebugTelemetrySnapshot {
        lines: vec![
            PeerDiagnosticLine {
                timestamp_ms: 1,
                severity: DiagnosticSeverity::Error,
                subsystem: "net".into(),
                message: "m".repeat(MAX_DIAGNOSTIC_TEXT_BYTES + 1),
            };
            1
        ],
        ..snap.clone()
    }));
    rejects_env(&Envelope::DebugTelemetry(DebugTelemetrySnapshot {
        lines: vec![
            PeerDiagnosticLine {
                timestamp_ms: 1,
                severity: DiagnosticSeverity::Info,
                subsystem: "net".into(),
                message: "ok".into(),
            };
            MAX_DIAGNOSTIC_LINES + 1
        ],
        ..snap
    }));
}

#[test]
fn transport_kind_and_session_info_defaults_are_well_defined() {
    assert_eq!(TransportKind::default(), TransportKind::QuicLan);
    assert!(!TransportKind::QuicLan.is_offnet());
    assert!(!TransportKind::Tailscale.is_offnet());
    assert!(TransportKind::BleGatt.is_offnet());
    assert!(TransportKind::WifiDirect.is_offnet());
    assert!(
        TransportKind::BleGatt.max_datagram_bytes() < TransportKind::QuicLan.max_datagram_bytes()
    );

    let info = PeerSessionInfo::new(
        CertFingerprint::from_der(b"peer"),
        "127.0.0.1:47900".parse().unwrap(),
    );
    assert_eq!(info.remote_addr.port(), 47900);
}
