use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};

use konnext_proto::desktop_deep::{
    ClipboardPngChunk, DebugTelemetrySnapshot, DiagnosticSeverity, EdgeDragModifier,
    EdgeDragPayload, EdgeDragTransfer, MediaKeyAction, NotificationActionInvoke,
    NotificationInlineReply, NotificationProgressUpdate, OverviewQuickAction, PeerBatteryStatus,
    PeerDiagnosticLine, PortalReturnMode, TrackpadGesture,
};
use konnext_proto::drive::{
    DriveConflictNotice, DriveFileRecord, DriveFolderMeta, DriveRequestFile, DriveSyncManifest,
    MAX_DRIVE_MANIFEST_RECORDS, MAX_DRIVE_PATH_BYTES, MAX_SHARED_FOLDERS,
    MAX_VERSION_VECTOR_ENTRIES, MountEndpointInfo, MountOffer, MountProtocol,
};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity, PinnedPeerVerifier, VerifyMode};
use konnext_proto::media::{
    AudioPcmPacket, AudioSampleFormat, AudioStreamConfig, CameraDeviceInfo, CameraFrameMeta,
    CameraStreamControl, MAX_AUDIO_PACKET_BYTES, MixerAppEntry, MixerUpdateCommand, MprisAction,
    MprisControlCommand, MprisNowPlaying, StreamPlaybackMode, VideoCodec, VideoFrameMeta,
    VideoKeyframeRequest, VideoStreamConfig,
};
use konnext_proto::message::{
    Envelope, FileEntryMeta, KvmDatagram, KvmReliableEvent, MAX_CONTROL_FRAME_BYTES,
    MAX_DROP_FILE_BYTES, MAX_DROP_TEXT_BYTES, PeerOs, ScreenEdge, StylusSample, decode_datagram,
    decode_envelope, encode_datagram, encode_envelope,
};
use konnext_proto::mobile::{
    ApkPushOffer, CallActionCommand, CallDirection, CallLogEntry, CallState, CallStateEvent,
    LaunchPhoneAppCommand, MessagingAppReply, MobileApkFlavor, MobilePeerProfile, PhoneAppInfo,
    PhoneNetClose, PhoneNetData, PhoneNetOpen, PhoneNetProtocol, PhoneNetStatus,
    PhoneStorageSummary, PhoneTouchEvent, PhotoBackupDeltaRequest, PhotoBackupManifest,
    PhotoGalleryPage, PhotoItemMeta, PhotoThumbnailChunk, SendSmsCommand, SmsMessageEntry,
    SmsThreadSummary, UsbKeyboardHidEvent, WirelessDebugPairSpec,
};
use konnext_proto::offnet::{OffNetAuthConfirm, OffNetSpakeHello, TransportKind};
use konnext_proto::pairing::{PairQrPayload, SpakePairing, generate_sas_code};
use konnext_proto::phase4::{
    AirPlayReceiverStatus, BiometricModality, BiometricUnlockChallenge, BiometricUnlockResponse,
    DeckActionInvoke, DeckPreset, DeckTelemetrySnapshot, DeckTileKind, IpaProvisionStatus,
    IphoneUsbSessionOffer, MeshClipboardRelay, MeshManagerApproval, MeshNotificationRelay,
    MeshOriginTag, MeshScreenPlacement, MeshShareCell, MeshTopologyUpdate, ProximityLockSignal,
    ReZumeDecision, ReZumeKind, ReZumeOffer, SmbShareOffer, WakeOnLanCommand,
};
use konnext_proto::screen::{
    AnnotationAction, AppWindowInfo, AppWindowList, FrameFormat, LaserAnnotationEvent,
    MAX_APP_WINDOWS, MAX_FRAME_PAYLOAD_BYTES, MAX_NAME_BYTES, MAX_TITLE_BYTES,
    MAX_VIRTUAL_DISPLAYS, MoveWindowCommand, ScreenFrameMeta, ScreenSource, ScreenStreamStart,
    ScreenStreamStop, VirtualDisplayConfig,
};
use konnext_proto::terminal::{
    MAX_PTY_CHUNK_BYTES, PtyClosed, PtyInput, PtyOpenDecision, PtyOpenRequest, PtyOutput, PtyResize,
};
use konnext_proto::{Capability, CapabilitySet};
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::ClientCertVerifier;
use std::collections::BTreeMap;
use uuid::Uuid;

#[test]
fn identity_pem_bundle_preserves_exact_fingerprint_and_pinned_verifier_rejects_stranger() {
    let alice = DeviceIdentity::generate("alice-desk").expect("generate alice identity");
    let bundle = alice.to_pem_bundle();
    let reloaded =
        DeviceIdentity::from_pem_bundle(&bundle.cert_pem, &bundle.key_pem).expect("reload bundle");

    assert_eq!(alice.fingerprint(), reloaded.fingerprint());
    assert_eq!(alice.cert_der(), reloaded.cert_der());
    assert!(alice.device_id().starts_with("knx-"));

    let bob = DeviceIdentity::generate("bob-desk").expect("generate bob identity");
    let pinned = Arc::new(RwLock::new(HashSet::from([alice.fingerprint()])));
    let verifier = PinnedPeerVerifier::new(VerifyMode::Pinned(pinned));

    let alice_der = CertificateDer::from(alice.cert_der().to_vec());
    let bob_der = CertificateDer::from(bob.cert_der().to_vec());
    let server_name = ServerName::try_from("konnext.internal").expect("valid server name");

    assert!(
        ServerCertVerifier::verify_server_cert(
            &verifier,
            &alice_der,
            &[],
            &server_name,
            &[],
            UnixTime::now(),
        )
        .is_ok()
    );
    assert!(
        ServerCertVerifier::verify_server_cert(
            &verifier,
            &bob_der,
            &[],
            &server_name,
            &[],
            UnixTime::now(),
        )
        .is_err()
    );
    assert!(
        ClientCertVerifier::verify_client_cert(&verifier, &bob_der, &[], UnixTime::now()).is_err()
    );
}

#[test]
fn spake2_pairing_confirms_matching_sas_and_rejects_wrong_sas_or_mitm_cert() {
    let alice = DeviceIdentity::generate("alice").expect("alice");
    let bob = DeviceIdentity::generate("bob").expect("bob");
    let mallory = DeviceIdentity::generate("mallory").expect("mallory");

    let sas = generate_sas_code().expect("sas");
    assert_eq!(sas.len(), 6);
    assert!(sas.bytes().all(|b| b.is_ascii_digit()));

    let (p_a, msg_a) = SpakePairing::start(&sas);
    let (p_b, msg_b) = SpakePairing::start(&sas);

    let keys_a = p_a
        .finish(&msg_b, alice.fingerprint(), bob.fingerprint())
        .expect("alice finish");
    let keys_b = p_b
        .finish(&msg_a, bob.fingerprint(), alice.fingerprint())
        .expect("bob finish");

    assert!(keys_a.verify_peer_mac(&keys_b.local_confirm_mac));
    assert!(keys_b.verify_peer_mac(&keys_a.local_confirm_mac));

    // Wrong SAS fails MAC verification
    let (p_a2, msg_a2) = SpakePairing::start(&sas);
    let wrong_sas = if sas == "000000" { "111111" } else { "000000" };
    let (p_bad, msg_bad) = SpakePairing::start(wrong_sas);
    let ka = p_a2
        .finish(&msg_bad, alice.fingerprint(), bob.fingerprint())
        .expect("ka");
    let kb = p_bad
        .finish(&msg_a2, bob.fingerprint(), alice.fingerprint())
        .expect("kb");
    assert!(!ka.verify_peer_mac(&kb.local_confirm_mac));

    // MITM cert fingerprint mismatch fails MAC verification even with same SAS
    let (alice_mitm, alice_msg) = SpakePairing::start(&sas);
    let (bob_mitm, bob_msg) = SpakePairing::start(&sas);
    let ka_mitm = alice_mitm
        .finish(&bob_msg, alice.fingerprint(), mallory.fingerprint())
        .expect("ka mitm");
    let kb_real = bob_mitm
        .finish(&alice_msg, bob.fingerprint(), alice.fingerprint())
        .expect("kb real");
    assert!(!ka_mitm.verify_peer_mac(&kb_real.local_confirm_mac));
}

#[test]
fn qr_payload_roundtrips_and_rejects_expired_or_invalid() {
    let id = DeviceIdentity::generate("desk").expect("desk");
    let payload = PairQrPayload {
        version: 1,
        device_id: id.device_id(),
        fingerprint: id.fingerprint(),
        addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42)), 47900),
        sas_code: "482910".to_string(),
        expires_unix_secs: 2_000_000_000,
    };

    let uri = payload.to_uri();
    let parsed = PairQrPayload::from_uri(&uri, 1_999_999_900).expect("valid QR");
    assert_eq!(parsed, payload);
    assert!(PairQrPayload::from_uri(&uri, 2_000_000_001).is_err());
    assert!(PairQrPayload::from_uri("https://example.com", 100).is_err());
}

#[test]
fn wire_messages_roundtrip_and_enforce_frame_limit() {
    let env = Envelope::Hello {
        protocol_version: 1,
        device_id: "knx-0123456789abcdef".to_string(),
        device_name: "Workstation".to_string(),
        os: PeerOs::Linux,
    };
    let bytes = encode_envelope(&env).expect("encode hello");
    let decoded = decode_envelope(&bytes).expect("decode hello");
    assert_eq!(decoded, env);

    let kvm_env = Envelope::Kvm(KvmReliableEvent::EdgeCross {
        edge: ScreenEdge::Right,
        offset_norm: 0.42,
    });
    assert_eq!(
        decode_envelope(&encode_envelope(&kvm_env).unwrap()).unwrap(),
        kvm_env
    );

    let dgram = KvmDatagram::PointerRunningTotal {
        session_epoch: 3,
        seq: 99,
        total_dx: -120,
        total_dy: 45,
    };
    assert_eq!(
        decode_datagram(&encode_datagram(&dgram).unwrap()).unwrap(),
        dgram
    );

    let oversized = vec![0u8; MAX_CONTROL_FRAME_BYTES + 1];
    assert!(decode_envelope(&oversized).is_err());

    // Ensure CertFingerprint hex round-trip
    let fp = CertFingerprint::from_der(b"test-der");
    let hex = fp.to_hex();
    assert_eq!(CertFingerprint::from_hex(&hex).unwrap(), fp);
}

#[test]
fn notification_and_drop_envelopes_roundtrip_and_enforce_bounds() {
    assert_eq!(MAX_DROP_FILE_BYTES, 5 * 1024 * 1024);
    assert_eq!(MAX_DROP_TEXT_BYTES, 32 * 1024);

    let id = uuid::Uuid::new_v4();
    let notif = Envelope::Notification {
        id,
        app_name: "GitHub".to_string(),
        title: "2FA Verification".to_string(),
        body: "Your verification code is 849201.".to_string(),
        timestamp_ms: 1_700_000_000_000,
    };
    let decoded_notif = decode_envelope(&encode_envelope(&notif).unwrap()).unwrap();
    assert_eq!(decoded_notif, notif);

    let drop_entry = Envelope::DropEntry {
        id,
        from_name: "Workstation".to_string(),
        text: "cargo test --workspace".to_string(),
        timestamp_ms: 1_700_000_000_500,
    };
    assert_eq!(
        decode_envelope(&encode_envelope(&drop_entry).unwrap()).unwrap(),
        drop_entry
    );

    let drop_del = Envelope::DropDelete { id };
    assert_eq!(
        decode_envelope(&encode_envelope(&drop_del).unwrap()).unwrap(),
        drop_del
    );
}

const SID: Uuid = Uuid::from_u128(0x1234_5678_9abc_def0);

/// One sample per `Envelope` variant, in declaration order, with its expected
/// `(required_capability, is_host_request)`.
type Sample = (Envelope, Option<Capability>, bool);

fn hash() -> [u8; 32] {
    *blake3::hash(b"phase2").as_bytes()
}

fn core_samples() -> Vec<Sample> {
    let caps = CapabilitySet::default_desk();
    let fp = CertFingerprint::from_der(b"peer");
    let (id, name, os) = (
        "knx-0123456789abcdef".to_string(),
        "Desk".to_string(),
        PeerOs::Linux,
    );
    vec![
        (
            Envelope::Hello {
                protocol_version: 1,
                device_id: id.clone(),
                device_name: name.clone(),
                os,
            },
            None,
            false,
        ),
        (
            Envelope::Welcome {
                protocol_version: 1,
                device_id: id.clone(),
                device_name: name.clone(),
                os,
                granted_to_peer: caps,
            },
            None,
            false,
        ),
        (
            Envelope::PairInit {
                device_id: id.clone(),
                device_name: name.clone(),
                os,
                spake_msg: vec![1],
            },
            None,
            false,
        ),
        (
            Envelope::PairReply {
                device_id: id,
                device_name: name,
                os,
                spake_msg: vec![2],
                confirm_mac: hash(),
            },
            None,
            false,
        ),
        (
            Envelope::PairFinalize {
                confirm_mac: hash(),
                requested_caps: caps,
            },
            None,
            false,
        ),
        (
            Envelope::PairOutcome {
                accepted: true,
                granted_to_peer: caps,
                peer_fingerprint: fp,
                reason: None,
            },
            None,
            false,
        ),
        (Envelope::Idle { on: true }, None, false),
        (Envelope::Ping { seq: 1 }, None, false),
        (Envelope::Pong { seq: 1 }, None, false),
        (
            Envelope::CapabilityUpdate {
                granted_to_peer: caps,
            },
            None,
            false,
        ),
    ]
}

fn clip_file_samples() -> Vec<Sample> {
    vec![
        (
            Envelope::Kvm(KvmReliableEvent::JumpHere),
            Some(Capability::Kvm),
            false,
        ),
        (
            Envelope::ClipText {
                seq: 1,
                blake3_hash: hash(),
                text: "x".into(),
            },
            Some(Capability::Clipboard),
            false,
        ),
        (
            Envelope::ClipImageMeta {
                seq: 1,
                width: 1,
                height: 1,
                png_len: 1,
                blake3_hash: hash(),
            },
            Some(Capability::Clipboard),
            false,
        ),
        (
            Envelope::FileOffer {
                transfer_id: SID,
                files: vec![],
                shelf_only: false,
            },
            Some(Capability::Files),
            false,
        ),
        (
            Envelope::FileDecision {
                transfer_id: SID,
                accepted: true,
            },
            Some(Capability::Files),
            false,
        ),
        (
            Envelope::FileRangeHeader {
                transfer_id: SID,
                file_index: 0,
                offset: 0,
                len: 1,
            },
            Some(Capability::Files),
            false,
        ),
        (
            Envelope::FileComplete {
                transfer_id: SID,
                file_index: 0,
                blake3_hash: hash(),
            },
            Some(Capability::Files),
            false,
        ),
        (
            Envelope::Notification {
                id: SID,
                app_name: "a".into(),
                title: "t".into(),
                body: "b".into(),
                timestamp_ms: 1,
            },
            None,
            false,
        ),
        (
            Envelope::DropEntry {
                id: SID,
                from_name: "n".into(),
                text: "t".into(),
                timestamp_ms: 1,
            },
            None,
            false,
        ),
        (Envelope::DropDelete { id: SID }, None, false),
    ]
}

fn screen_samples() -> Vec<Sample> {
    let s = Some(Capability::Screen);
    let source = ScreenSource::Monitor { monitor_id: 1 };
    vec![
        (
            Envelope::ScreenStreamStart(ScreenStreamStart {
                stream_id: SID,
                source,
                format: FrameFormat::Jpeg,
                max_fps: 30,
                max_width: 1920,
                max_height: 1080,
            }),
            s,
            true,
        ),
        (
            Envelope::ScreenStreamStop(ScreenStreamStop { stream_id: SID }),
            s,
            true,
        ),
        (
            Envelope::ScreenFrame(ScreenFrameMeta {
                stream_id: SID,
                seq: 1,
                source,
                format: FrameFormat::Jpeg,
                width: 1920,
                height: 1080,
                payload_len: 4096,
                blake3_hash: hash(),
            }),
            s,
            false,
        ),
        (
            Envelope::ScreenAnnotation(LaserAnnotationEvent {
                stream_id: SID,
                action: AnnotationAction::Laser {
                    x_norm: 0.5,
                    y_norm: 0.25,
                    active: true,
                },
            }),
            s,
            true,
        ),
        (Envelope::VirtualDisplay(vdisplay(0)), s, true),
        (Envelope::AppWindowListRequest, s, true),
        (
            Envelope::AppWindows(AppWindowList {
                windows: vec![window(1)],
            }),
            s,
            false,
        ),
        (
            Envelope::MoveWindow(MoveWindowCommand {
                window_id: 7,
                target_monitor_id: 2,
                x: -10,
                y: 20,
                stream_to_peer: true,
            }),
            s,
            true,
        ),
    ]
}

fn vdisplay(id: u8) -> VirtualDisplayConfig {
    VirtualDisplayConfig {
        id,
        name: "Virtual 1".into(),
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        scale_percent: 100,
        enabled: true,
    }
}

fn window(window_id: u64) -> AppWindowInfo {
    AppWindowInfo {
        window_id,
        app_name: "Firefox".into(),
        title: "Konnext".into(),
        monitor_id: 0,
        x: 0,
        y: 0,
        width: 800,
        height: 600,
    }
}

fn record(path: &str) -> DriveFileRecord {
    DriveFileRecord {
        relative_path: path.into(),
        size: 42,
        modified_ms: 1_700_000_000_000,
        blake3_hash: hash(),
        version_vector: BTreeMap::from([("knx-aaaa".to_string(), 3), ("knx-bbbb".to_string(), 1)]),
        deleted: false,
        origin_device_name: "Laptop".into(),
    }
}

fn webdav_offer() -> MountOffer {
    MountOffer {
        offer_id: SID,
        endpoint: MountEndpointInfo {
            protocol: MountProtocol::WebDav,
            port: 47_950,
            auth_token_hash: hash(),
            share_name: "Docs".into(),
            read_only: true,
        },
    }
}

fn drive_mount_samples() -> Vec<Sample> {
    let f = Some(Capability::Files);
    vec![
        (
            Envelope::DriveFolders(vec![DriveFolderMeta {
                folder_id: SID,
                name: "Docs".into(),
                read_only: false,
            }]),
            f,
            false,
        ),
        (
            Envelope::DriveManifest(DriveSyncManifest {
                folder_id: SID,
                part: 0,
                last: true,
                records: vec![record("a/b.txt")],
            }),
            f,
            true,
        ),
        (
            Envelope::DriveRequest(DriveRequestFile {
                folder_id: SID,
                relative_path: "a/b.txt".into(),
                transfer_id: SID,
            }),
            f,
            true,
        ),
        (
            Envelope::DriveConflict(DriveConflictNotice {
                folder_id: SID,
                relative_path: "a/b.txt".into(),
                conflict_copy_path: "a/b (conflict Laptop).txt".into(),
                remote_device_name: "Laptop".into(),
            }),
            f,
            true,
        ),
        (Envelope::MountOffer(webdav_offer()), f, false),
        (Envelope::MountRevoke { offer_id: SID }, f, true),
    ]
}

fn audio_camera_samples() -> Vec<Sample> {
    let a = Some(Capability::Audio);
    vec![
        (
            Envelope::AudioConfig(AudioStreamConfig {
                stream_id: SID,
                sample_rate: 48_000,
                channels: 2,
                format: AudioSampleFormat::S16Le,
                enabled: true,
            }),
            a,
            true,
        ),
        (
            Envelope::AudioPcm(AudioPcmPacket {
                stream_id: SID,
                seq: 1,
                timestamp_ms: 20,
                data: vec![0; 3840],
            }),
            a,
            false,
        ),
        (
            Envelope::MixerState(vec![MixerAppEntry {
                app_id: "firefox".into(),
                name: "Firefox".into(),
                volume_percent: 80,
                muted: false,
            }]),
            a,
            false,
        ),
        (
            Envelope::MixerUpdate(MixerUpdateCommand {
                app_id: "firefox".into(),
                volume_percent: 100,
                muted: true,
            }),
            a,
            true,
        ),
        (
            Envelope::NowPlaying(MprisNowPlaying {
                player_id: "spotify".into(),
                title: "T".into(),
                artist: "A".into(),
                album: "B".into(),
                playing: true,
                position_ms: 1,
                length_ms: 2,
            }),
            a,
            false,
        ),
        (
            Envelope::MprisControl(MprisControlCommand {
                player_id: "spotify".into(),
                action: MprisAction::SeekTo { position_ms: 5 },
            }),
            a,
            true,
        ),
    ]
}

fn camera_samples() -> Vec<Sample> {
    let c = Some(Capability::Camera);
    vec![
        (
            Envelope::CameraDevices(vec![CameraDeviceInfo {
                device_id: "/dev/video0".into(),
                name: "Cam".into(),
                max_width: 1920,
                max_height: 1080,
                max_fps: 30,
            }]),
            c,
            false,
        ),
        (
            Envelope::CameraControl(CameraStreamControl {
                stream_id: SID,
                device_id: "/dev/video0".into(),
                enabled: true,
                format: FrameFormat::Jpeg,
                width: 1280,
                height: 720,
                fps: 30,
            }),
            c,
            true,
        ),
        (
            Envelope::CameraFrame(CameraFrameMeta {
                stream_id: SID,
                seq: 1,
                format: FrameFormat::Jpeg,
                width: 1280,
                height: 720,
                payload_len: 2048,
                blake3_hash: hash(),
            }),
            c,
            false,
        ),
    ]
}

fn pty_samples() -> Vec<Sample> {
    let t = Some(Capability::Terminal);
    vec![
        (
            Envelope::PtyOpen(PtyOpenRequest {
                session_id: SID,
                cols: 80,
                rows: 24,
            }),
            t,
            true,
        ),
        (
            Envelope::PtyDecision(PtyOpenDecision {
                session_id: SID,
                accepted: false,
                reason: Some("host declined".into()),
            }),
            t,
            false,
        ),
        (
            Envelope::PtyOutput(PtyOutput {
                session_id: SID,
                seq: 1,
                data: b"$ ".to_vec(),
            }),
            t,
            false,
        ),
        (
            Envelope::PtyInput(PtyInput {
                session_id: SID,
                data: b"ls\n".to_vec(),
            }),
            t,
            true,
        ),
        (
            Envelope::PtyResize(PtyResize {
                session_id: SID,
                cols: 120,
                rows: 40,
            }),
            t,
            true,
        ),
        (
            Envelope::PtyClosed(PtyClosed {
                session_id: SID,
                exit_code: Some(0),
            }),
            t,
            false,
        ),
    ]
}

fn p25_media_offnet_samples() -> Vec<Sample> {
    let fp = CertFingerprint::from_der(b"peer");
    vec![
        (
            Envelope::VideoStreamStart(VideoStreamConfig {
                stream_id: SID,
                source: ScreenSource::Monitor { monitor_id: 0 },
                preferred_codecs: vec![VideoCodec::H264, VideoCodec::RawRgba8],
                playback_mode: StreamPlaybackMode::Fastest,
                max_width: 3840,
                max_height: 2160,
                max_fps: 60,
            }),
            Some(Capability::Screen),
            true,
        ),
        (
            Envelope::VideoFrame(VideoFrameMeta {
                stream_id: SID,
                seq: 1,
                codec: VideoCodec::H264,
                keyframe: true,
                width: 1920,
                height: 1080,
                timestamp_ms: 100,
                payload_len: 4096,
                blake3_hash: hash(),
            }),
            Some(Capability::Screen),
            false,
        ),
        (
            Envelope::VideoKeyframeRequest(VideoKeyframeRequest {
                stream_id: SID,
                reason_seq: 1,
            }),
            Some(Capability::Screen),
            true,
        ),
        (
            Envelope::StylusInput(StylusSample {
                x_norm: 0.5,
                y_norm: 0.5,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                barrel_button: false,
                eraser: false,
                tip_down: true,
            }),
            Some(Capability::Kvm),
            true,
        ),
        (
            Envelope::OffNetSpakeHello(OffNetSpakeHello {
                protocol_version: 1,
                transport: TransportKind::BleGatt,
                sender_fingerprint: fp,
                session_nonce: [7; 32],
                spake_msg: vec![1, 2, 3],
            }),
            None,
            false,
        ),
        (
            Envelope::OffNetAuthConfirm(OffNetAuthConfirm {
                sender_fingerprint: fp,
                confirm_mac: hash(),
            }),
            None,
            false,
        ),
    ]
}

fn p25_desktop_deep_samples() -> Vec<Sample> {
    vec![
        (
            Envelope::OverviewAction(OverviewQuickAction::LockScreen),
            Some(Capability::Power),
            true,
        ),
        (
            Envelope::PeerBattery(PeerBatteryStatus {
                present: true,
                percent: 90,
                charging: false,
            }),
            None,
            false,
        ),
        (
            Envelope::PortalReturnPolicy(PortalReturnMode::Both),
            Some(Capability::Kvm),
            true,
        ),
        (
            Envelope::TrackpadGesture(TrackpadGesture::ShowDesktop),
            Some(Capability::Kvm),
            true,
        ),
        (
            Envelope::MediaKey(MediaKeyAction::PlayPause),
            Some(Capability::Kvm),
            true,
        ),
        (
            Envelope::EdgeDragTransfer(EdgeDragTransfer {
                edge: ScreenEdge::Right,
                offset_norm: 0.5,
                modifier: EdgeDragModifier::RightCtrl,
                payload: EdgeDragPayload::Files {
                    transfer_id: SID,
                    files: vec![FileEntryMeta {
                        relative_path: "a.txt".into(),
                        size: 1,
                        blake3_hash: hash(),
                    }],
                },
            }),
            Some(Capability::Files),
            true,
        ),
        (
            Envelope::ClipboardPngChunk(ClipboardPngChunk {
                seq: 1,
                chunk_index: 0,
                total_chunks: 1,
                total_len: 4,
                image_blake3: hash(),
                data: vec![1, 2, 3, 4],
            }),
            Some(Capability::Clipboard),
            false,
        ),
    ]
}

fn p25_notification_debug_samples() -> Vec<Sample> {
    vec![
        (
            Envelope::NotificationActionInvoke(NotificationActionInvoke {
                notification_id: SID,
                action_id: "open".into(),
            }),
            Some(Capability::Kvm),
            true,
        ),
        (
            Envelope::NotificationInlineReply(NotificationInlineReply {
                notification_id: SID,
                action_id: "reply".into(),
                reply_text: "ok".into(),
            }),
            Some(Capability::Kvm),
            true,
        ),
        (
            Envelope::NotificationProgressUpdate(NotificationProgressUpdate {
                notification_id: SID,
                title: "Transfer".into(),
                progress_percent: Some(50),
                completed: false,
            }),
            None,
            false,
        ),
        (
            Envelope::DebugTelemetry(DebugTelemetrySnapshot {
                transport: TransportKind::QuicLan,
                engines_in_use: vec!["quic".into()],
                rtt_ms: 2,
                dropped_datagrams: 0,
                lines: vec![PeerDiagnosticLine {
                    timestamp_ms: 1,
                    severity: DiagnosticSeverity::Info,
                    subsystem: "net".into(),
                    message: "ok".into(),
                }],
            }),
            None,
            false,
        ),
    ]
}

fn p3_mobile_samples() -> Vec<Sample> {
    [
        p3_telephony_profile_samples(),
        p3_photo_apps_samples(),
        p3_net_hid_samples(),
    ]
    .concat()
}

fn p3_telephony_profile_samples() -> Vec<Sample> {
    let tel = Some(Capability::Telephony);
    vec![
        (
            Envelope::MobileProfile(MobilePeerProfile {
                flavor: MobileApkFlavor::Standard,
                battery_percent: 80,
                charging: false,
                cellular_active: true,
                wifi_ssid_present: true,
                phone_to_phone_ready: true,
            }),
            None,
            false,
        ),
        (
            Envelope::SmsThreads(vec![SmsThreadSummary {
                thread_id: "t1".into(),
                contact_name: "Alice".into(),
                address: "+1555".into(),
                snippet: "hi".into(),
                timestamp_ms: 1,
                unread_count: 1,
            }]),
            tel,
            false,
        ),
        (
            Envelope::SmsMessages(vec![SmsMessageEntry {
                message_id: "m1".into(),
                thread_id: "t1".into(),
                sender: "+1555".into(),
                body: "hi".into(),
                timestamp_ms: 1,
                outgoing: false,
                is_mms: false,
            }]),
            tel,
            false,
        ),
        (
            Envelope::SendSms(SendSmsCommand {
                request_id: SID,
                thread_id: Some("t1".into()),
                recipient: "+1555".into(),
                body: "ok".into(),
            }),
            tel,
            true,
        ),
        (
            Envelope::MessagingAppReply(MessagingAppReply {
                package_name: "com.whatsapp".into(),
                notification_key: "k1".into(),
                reply_text: "ok".into(),
            }),
            tel,
            true,
        ),
        (
            Envelope::CallLogs(vec![CallLogEntry {
                call_id: "c1".into(),
                number: "+1555".into(),
                display_name: "Alice".into(),
                direction: CallDirection::Incoming,
                timestamp_ms: 1,
                duration_secs: 5,
            }]),
            tel,
            false,
        ),
        (
            Envelope::CallState(CallStateEvent {
                call_id: "c1".into(),
                state: CallState::Ringing,
                number: "+1555".into(),
                display_name: "Alice".into(),
                bluetooth_hfp_active: false,
                auto_pause_media: true,
                timestamp_ms: 1,
            }),
            tel,
            false,
        ),
        (
            Envelope::CallAction(CallActionCommand::Answer {
                call_id: "c1".into(),
            }),
            tel,
            true,
        ),
    ]
}

fn p3_photo_apps_samples() -> Vec<Sample> {
    let files = Some(Capability::Files);
    let kvm = Some(Capability::Kvm);
    let screen = Some(Capability::Screen);
    let photo = PhotoItemMeta {
        id: "p1".into(),
        album: "Camera".into(),
        filename: "p1.jpg".into(),
        width: 100,
        height: 100,
        timestamp_ms: 1,
        size: 1024,
        blake3_hash: hash(),
    };
    vec![
        (
            Envelope::PhotoGalleryPage(PhotoGalleryPage {
                album: Some("Camera".into()),
                page: 0,
                has_more: false,
                items: vec![photo.clone()],
            }),
            files,
            false,
        ),
        (
            Envelope::PhotoThumbnail(PhotoThumbnailChunk {
                photo_id: "p1".into(),
                width: 64,
                height: 64,
                chunk_index: 0,
                total_chunks: 1,
                data: vec![1, 2, 3],
                blake3_hash: hash(),
            }),
            files,
            false,
        ),
        (
            Envelope::PhotoBackupManifest(PhotoBackupManifest {
                album: "Camera".into(),
                part: 0,
                last: true,
                items: vec![photo],
            }),
            files,
            false,
        ),
        (
            Envelope::PhotoBackupDelta(PhotoBackupDeltaRequest {
                album: "Camera".into(),
                missing_photo_ids: vec!["p1".into()],
                transfer_id: SID,
            }),
            files,
            true,
        ),
        (
            Envelope::PhoneStorage(PhoneStorageSummary {
                total_bytes: 1000,
                available_bytes: 500,
                quiet_auto_mount_ready: true,
            }),
            files,
            false,
        ),
        (
            Envelope::PhoneTouch(PhoneTouchEvent::Tap {
                x_norm: 0.5,
                y_norm: 0.5,
            }),
            kvm,
            true,
        ),
        (
            Envelope::PhoneApps(vec![PhoneAppInfo {
                package_name: "org.konnext.Konnext".into(),
                display_name: "Konnext".into(),
                version_name: "0.1.0".into(),
                launchable: true,
            }]),
            screen,
            false,
        ),
    ]
}

fn p3_net_hid_samples() -> Vec<Sample> {
    let pnet = Some(Capability::PhoneNet);
    let files = Some(Capability::Files);
    let kvm = Some(Capability::Kvm);
    let screen = Some(Capability::Screen);
    vec![
        (
            Envelope::LaunchPhoneApp(LaunchPhoneAppCommand {
                package_name: "org.konnext.Konnext".into(),
                target_display_id: None,
            }),
            screen,
            true,
        ),
        (
            Envelope::ApkPushOffer(ApkPushOffer {
                package_name: "org.konnext.Konnext".into(),
                version_name: "0.1.0".into(),
                size: 1024,
                blake3_hash: hash(),
            }),
            files,
            true,
        ),
        (
            Envelope::WirelessDebugPair(WirelessDebugPairSpec {
                host: "192.168.1.50".into(),
                port: 5555,
                pairing_port: None,
                service_name: "adb-phone".into(),
            }),
            screen,
            true,
        ),
        (
            Envelope::PhoneNetOpen(PhoneNetOpen {
                stream_id: SID,
                protocol: PhoneNetProtocol::Tcp,
                target_host: "example.org".into(),
                target_port: 443,
            }),
            pnet,
            true,
        ),
        (
            Envelope::PhoneNetData(PhoneNetData {
                stream_id: SID,
                seq: 1,
                data: vec![1, 2],
            }),
            pnet,
            false,
        ),
        (
            Envelope::PhoneNetClose(PhoneNetClose {
                stream_id: SID,
                reason: None,
            }),
            pnet,
            false,
        ),
        (
            Envelope::PhoneNetStatus(PhoneNetStatus {
                active: true,
                cellular_connected: true,
                active_tunnels: 1,
                bytes_tx: 10,
                bytes_rx: 20,
            }),
            pnet,
            false,
        ),
        (
            Envelope::UsbKeyboardHid(UsbKeyboardHidEvent {
                hid_usage: 0x04,
                modifiers: 0,
                pressed: true,
                iso_layout: "en-US".into(),
            }),
            kvm,
            true,
        ),
    ]
}

fn p4_mesh_pro_extras_samples() -> Vec<Sample> {
    [
        p4_mesh_samples(),
        p4_deck_rezume_samples(),
        p4_unlock_apple_samples(),
    ]
    .concat()
}

fn p4_mesh_samples() -> Vec<Sample> {
    let fp_a = CertFingerprint::from_der(b"mesh-a");
    let fp_b = CertFingerprint::from_der(b"mesh-b");
    let origin = MeshOriginTag {
        origin_fp: fp_a,
        seq: 1,
        hop_count: 1,
    };
    let power = Some(Capability::Power);
    vec![
        (
            Envelope::MeshClipboardRelay(MeshClipboardRelay {
                origin,
                blake3_hash: hash(),
                text: "mesh clip".into(),
            }),
            Some(Capability::Clipboard),
            false,
        ),
        (
            Envelope::MeshNotificationRelay(MeshNotificationRelay {
                origin,
                id: SID,
                origin_name: "Desk-A".into(),
                app_name: "Konnext".into(),
                title: "Build".into(),
                body: "Passed".into(),
                timestamp_ms: 100,
            }),
            None,
            false,
        ),
        (
            Envelope::MeshTopologyUpdate(MeshTopologyUpdate {
                origin_fp: fp_a,
                revision: 1,
                peer_fps: vec![fp_a, fp_b],
                placements: vec![MeshScreenPlacement {
                    peer_fp: fp_b,
                    monitor_id: 0,
                    label: "Main".into(),
                    x: 1920,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    docked_to_peer_fp: Some(fp_a),
                    docked_edge: Some(ScreenEdge::Right),
                }],
                share_matrix: vec![MeshShareCell {
                    source_fp: fp_a,
                    target_fp: fp_b,
                    shared_caps: CapabilitySet::default_desk(),
                    sharing_screen: true,
                    sharing_audio: false,
                    sharing_camera: false,
                }],
            }),
            Some(Capability::Screen),
            false,
        ),
        (
            Envelope::MeshManagerApproval(MeshManagerApproval {
                request_id: SID,
                manager_fp: fp_a,
                target_fp: fp_b,
                approved_caps: CapabilitySet::default_desk(),
                approved: true,
                timestamp_ms: 100,
                signature: [0x11; 64],
            }),
            power,
            true,
        ),
        (
            Envelope::WakeOnLanCommand(WakeOnLanCommand {
                target_mac: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                target_name: "Desk-B".into(),
                port: 9,
            }),
            power,
            true,
        ),
    ]
}

fn p4_deck_rezume_samples() -> Vec<Sample> {
    let kvm = Some(Capability::Kvm);
    let files = Some(Capability::Files);
    vec![
        (
            Envelope::DeckActionInvoke(DeckActionInvoke {
                tile_id: SID,
                preset: DeckPreset::Dev,
                kind: DeckTileKind::MediaControl {
                    action: "play_pause".into(),
                },
            }),
            kvm,
            true,
        ),
        (
            Envelope::DeckTelemetrySnapshot(DeckTelemetrySnapshot {
                preset: DeckPreset::Dev,
                agent_status: "idle".into(),
                quota_remaining_secs: Some(600),
                ci_status: "green".into(),
                obs_connected: false,
                obs_streaming: false,
                brightness_percent: 80,
                master_volume_percent: 60,
            }),
            kvm,
            false,
        ),
        (
            Envelope::ReZumeOffer(ReZumeOffer {
                offer_id: SID,
                kind: ReZumeKind::BrowserTab,
                app_name: "Firefox".into(),
                title: "Konnext".into(),
                url: Some("https://konnext.example/docs".into()),
                doc_path: None,
                live_edit_port: None,
                live_edit_cert_fp: None,
                live_edit_token: None,
            }),
            files,
            false,
        ),
        (
            Envelope::ReZumeDecision(ReZumeDecision {
                offer_id: SID,
                accepted: true,
                selected_window_id: Some(1),
                reason: None,
            }),
            files,
            false,
        ),
    ]
}

fn p4_unlock_apple_samples() -> Vec<Sample> {
    let fp_a = CertFingerprint::from_der(b"mesh-a");
    let fp_b = CertFingerprint::from_der(b"mesh-b");
    let screen = Some(Capability::Screen);
    let files = Some(Capability::Files);
    let unlock = Some(Capability::Unlock);
    vec![
        (
            Envelope::BiometricUnlockChallenge(BiometricUnlockChallenge {
                challenge_id: SID,
                requester_fp: fp_a,
                nonce: [0x22; 32],
                issued_at_ms: 1000,
                expires_at_ms: 31_000,
                reason: "Unlock workstation".into(),
            }),
            unlock,
            true,
        ),
        (
            Envelope::BiometricUnlockResponse(BiometricUnlockResponse {
                challenge_id: SID,
                signer_fp: fp_b,
                modality: BiometricModality::TouchId,
                approved: true,
                nonce: [0x22; 32],
                signer_cert_der: vec![1, 2, 3],
                signature: [0x33; 64],
            }),
            unlock,
            false,
        ),
        (
            Envelope::ProximityLockSignal(ProximityLockSignal {
                peer_fp: fp_b,
                rssi_dbm: -80,
                threshold_dbm: -75,
                grace_secs: 15,
                should_lock: true,
                timestamp_ms: 2000,
            }),
            unlock,
            true,
        ),
        (
            Envelope::SmbShareOffer(SmbShareOffer {
                offer_id: SID,
                share_name: "KonnextShare".into(),
                port: 4450,
                username: "konnext".into(),
                read_only: false,
                active: true,
                auth_token_hash: hash(),
            }),
            files,
            false,
        ),
        (
            Envelope::AirPlayReceiverStatus(AirPlayReceiverStatus {
                active: true,
                receiver_name: "Konnext".into(),
                raop_port: 5000,
                airplay_port: 7000,
                audio_enabled: true,
                mirroring_active: false,
                client_name: Some("iPhone".into()),
            }),
            screen,
            false,
        ),
        (
            Envelope::IphoneUsbSessionOffer(IphoneUsbSessionOffer {
                session_id: SID,
                udid_hash: hash(),
                device_name: "iPhone 16".into(),
                ios_version: "18.2".into(),
                tunnel_port: 47960,
                touch_enabled: true,
            }),
            screen,
            false,
        ),
        (
            Envelope::IpaProvisionStatus(IpaProvisionStatus {
                bundle_id: "org.konnext.Konnext".into(),
                app_name: "Konnext".into(),
                expires_at_epoch_secs: 1_800_000_000,
                auto_refresh_enabled: true,
                signed_ready: true,
                status_message: "Signed".into(),
            }),
            files,
            false,
        ),
    ]
}

fn all_samples() -> Vec<Sample> {
    [
        core_samples(),
        clip_file_samples(),
        screen_samples(),
        drive_mount_samples(),
        audio_camera_samples(),
        camera_samples(),
        pty_samples(),
        p25_media_offnet_samples(),
        p25_desktop_deep_samples(),
        p25_notification_debug_samples(),
        p3_mobile_samples(),
        p4_mesh_pro_extras_samples(),
    ]
    .concat()
}

#[test]
fn every_envelope_variant_roundtrips_and_maps_to_its_capability() {
    let samples = all_samples();
    for (idx, (env, cap, host_request)) in samples.iter().enumerate() {
        let bytes = encode_envelope(env).expect("encode sample");
        assert_eq!(
            usize::from(bytes[0]),
            idx,
            "sample order must follow declaration order: {env:?}"
        );
        assert_eq!(&decode_envelope(&bytes).expect("decode sample"), env);
        assert_eq!(env.required_capability(), *cap, "{env:?}");
        assert_eq!(env.is_host_request(), *host_request, "{env:?}");
        if *host_request {
            assert!(
                cap.is_some(),
                "host requests must name a capability: {env:?}"
            );
        }
    }
    // The next variant tag does not exist, so the table above covers every variant.
    let past_end = u8::try_from(samples.len()).expect("fewer than 256 variants");
    assert!(
        decode_envelope(&[past_end]).is_err(),
        "sample table is missing a new Envelope variant"
    );
}

#[test]
fn host_requests_are_denied_without_grant_and_terminal_is_off_by_default() {
    let desk = CapabilitySet::default_desk();
    for (env, cap, host_request) in all_samples() {
        let Some(cap) = cap.filter(|_| host_request) else {
            continue;
        };
        let allowed = desk.require(cap).is_ok();
        let default_ok = matches!(
            cap,
            Capability::Kvm | Capability::Clipboard | Capability::Files
        );
        assert_eq!(allowed, default_ok, "{env:?}");
    }
    let mut granted = desk;
    granted.grant(Capability::Terminal);
    assert!(
        granted
            .require(
                Envelope::PtyOpen(PtyOpenRequest {
                    session_id: SID,
                    cols: 80,
                    rows: 24
                })
                .required_capability()
                .unwrap()
            )
            .is_ok()
    );
}

#[test]
fn gamepad_datagram_roundtrips_fits_a_datagram_and_requires_kvm() {
    let pad = KvmDatagram::GamepadInput {
        controller_id: 1,
        seq: u64::MAX,
        buttons_mask: 0xFFFF_FFFF,
        lx: i16::MIN,
        ly: i16::MAX,
        rx: -1,
        ry: 1,
        lt: 255,
        rt: 0,
    };
    let bytes = encode_datagram(&pad).expect("encode gamepad");
    assert!(
        bytes.len() <= 40,
        "gamepad datagram must fit a single QUIC datagram, got {}",
        bytes.len()
    );
    assert_eq!(decode_datagram(&bytes).expect("decode gamepad"), pad);
    assert_eq!(pad.required_capability(), Capability::Kvm);
    let ptr = KvmDatagram::PointerRunningTotal {
        session_epoch: 1,
        seq: 1,
        total_dx: 0,
        total_dy: 0,
    };
    assert_eq!(ptr.required_capability(), Capability::Kvm);
}

fn rejects(env: &Envelope) {
    assert!(encode_envelope(env).is_err(), "encode must reject {env:?}");
}

#[test]
fn screen_and_virtual_display_bounds_are_enforced_on_encode_and_decode() {
    assert_eq!(MAX_VIRTUAL_DISPLAYS, 10);
    let mut bad = vdisplay(u8::try_from(MAX_VIRTUAL_DISPLAYS).unwrap());
    rejects(&Envelope::VirtualDisplay(bad.clone()));
    bad = vdisplay(0);
    bad.scale_percent = 10;
    rejects(&Envelope::VirtualDisplay(bad.clone()));
    bad.scale_percent = 100;
    bad.width = 0;
    rejects(&Envelope::VirtualDisplay(bad));
    assert!(encode_envelope(&Envelope::VirtualDisplay(vdisplay(9))).is_ok());

    let meta = ScreenFrameMeta {
        stream_id: SID,
        seq: 1,
        source: ScreenSource::Window { window_id: 3 },
        format: FrameFormat::Png,
        width: 10,
        height: 10,
        payload_len: MAX_FRAME_PAYLOAD_BYTES,
        blake3_hash: hash(),
    };
    assert!(encode_envelope(&Envelope::ScreenFrame(meta.clone())).is_ok());
    rejects(&Envelope::ScreenFrame(ScreenFrameMeta {
        payload_len: MAX_FRAME_PAYLOAD_BYTES + 1,
        ..meta
    }));

    for action in [
        AnnotationAction::Laser {
            x_norm: 1.5,
            y_norm: 0.0,
            active: true,
        },
        AnnotationAction::StrokePoint {
            stroke_id: 1,
            x_norm: f32::NAN,
            y_norm: 0.0,
        },
    ] {
        rejects(&Envelope::ScreenAnnotation(LaserAnnotationEvent {
            stream_id: SID,
            action,
        }));
    }
    for action in [
        AnnotationAction::StrokeStart {
            stroke_id: 1,
            x_norm: 0.0,
            y_norm: 1.0,
            color_rgba: 0xFF00_00FF,
            width_px: 4,
        },
        AnnotationAction::StrokeEnd { stroke_id: 1 },
        AnnotationAction::Clear,
    ] {
        let env = Envelope::ScreenAnnotation(LaserAnnotationEvent {
            stream_id: SID,
            action,
        });
        assert_eq!(
            decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
            env
        );
    }
}

#[test]
fn worst_case_app_window_list_fits_the_control_frame() {
    let full = AppWindowInfo {
        app_name: "a".repeat(MAX_NAME_BYTES),
        title: "t".repeat(MAX_TITLE_BYTES),
        ..window(u64::MAX)
    };
    let list = AppWindowList {
        windows: vec![full.clone(); MAX_APP_WINDOWS],
    };
    let bytes = encode_envelope(&Envelope::AppWindows(list)).expect("max window list fits");
    assert!(bytes.len() <= MAX_CONTROL_FRAME_BYTES);
    rejects(&Envelope::AppWindows(AppWindowList {
        windows: vec![full; MAX_APP_WINDOWS + 1],
    }));
}

#[test]
fn drive_paths_are_sandboxed_and_worst_case_manifest_fits_the_control_frame() {
    assert_eq!(MAX_SHARED_FOLDERS, 10);
    for bad in [
        "",
        "/etc/passwd",
        "../x",
        "a/../../x",
        "a//b",
        "./a",
        "a\\b",
        "a\0b",
    ] {
        rejects(&Envelope::DriveRequest(DriveRequestFile {
            folder_id: SID,
            relative_path: bad.into(),
            transfer_id: SID,
        }));
    }
    rejects(&Envelope::DriveRequest(DriveRequestFile {
        folder_id: SID,
        relative_path: "a".repeat(MAX_DRIVE_PATH_BYTES + 1),
        transfer_id: SID,
    }));

    let folders = |n: usize| {
        (0..n)
            .map(|i| DriveFolderMeta {
                folder_id: Uuid::from_u128(i as u128),
                name: format!("f{i}"),
                read_only: false,
            })
            .collect::<Vec<_>>()
    };
    assert!(encode_envelope(&Envelope::DriveFolders(folders(MAX_SHARED_FOLDERS))).is_ok());
    rejects(&Envelope::DriveFolders(folders(MAX_SHARED_FOLDERS + 1)));

    let mut worst = record(&"p".repeat(MAX_DRIVE_PATH_BYTES));
    worst.origin_device_name = "o".repeat(MAX_NAME_BYTES);
    worst.version_vector = (0..MAX_VERSION_VECTOR_ENTRIES)
        .map(|i| (format!("{i:0>MAX_NAME_BYTES$}"), u64::MAX))
        .collect();
    let manifest = |n| DriveSyncManifest {
        folder_id: SID,
        part: 0,
        last: false,
        records: vec![worst.clone(); n],
    };
    let bytes = encode_envelope(&Envelope::DriveManifest(manifest(
        MAX_DRIVE_MANIFEST_RECORDS,
    )))
    .expect("max manifest part fits");
    assert!(
        bytes.len() <= MAX_CONTROL_FRAME_BYTES,
        "{} bytes",
        bytes.len()
    );
    rejects(&Envelope::DriveManifest(manifest(
        MAX_DRIVE_MANIFEST_RECORDS + 1,
    )));
}

#[test]
fn mount_offer_validates_protocol_ports_and_share_name() {
    assert!(encode_envelope(&Envelope::MountOffer(webdav_offer())).is_ok());
    let mut zero_port = webdav_offer();
    zero_port.endpoint.port = 0;
    rejects(&Envelope::MountOffer(zero_port));
    let mut fuse = webdav_offer();
    fuse.endpoint.protocol = MountProtocol::Fuse;
    rejects(&Envelope::MountOffer(fuse.clone()));
    fuse.endpoint.port = 0;
    let env = Envelope::MountOffer(fuse);
    assert_eq!(
        decode_envelope(&encode_envelope(&env).unwrap()).unwrap(),
        env
    );
    let mut sftp = webdav_offer();
    sftp.endpoint.protocol = MountProtocol::Sftp;
    sftp.endpoint.share_name.clear();
    rejects(&Envelope::MountOffer(sftp));
}

#[test]
fn audio_and_pty_payload_caps_fit_the_control_frame() {
    const { assert!(MAX_AUDIO_PACKET_BYTES + 256 <= MAX_CONTROL_FRAME_BYTES) };
    const { assert!(MAX_PTY_CHUNK_BYTES + 256 <= MAX_CONTROL_FRAME_BYTES) };
    let pcm = |n| {
        Envelope::AudioPcm(AudioPcmPacket {
            stream_id: SID,
            seq: 1,
            timestamp_ms: 1,
            data: vec![7; n],
        })
    };
    assert!(
        encode_envelope(&pcm(MAX_AUDIO_PACKET_BYTES)).unwrap().len() <= MAX_CONTROL_FRAME_BYTES
    );
    rejects(&pcm(MAX_AUDIO_PACKET_BYTES + 1));
    rejects(&pcm(0));
    let out = |n| {
        Envelope::PtyOutput(PtyOutput {
            session_id: SID,
            seq: 1,
            data: vec![b'x'; n],
        })
    };
    assert!(encode_envelope(&out(MAX_PTY_CHUNK_BYTES)).is_ok());
    rejects(&out(MAX_PTY_CHUNK_BYTES + 1));
    rejects(&Envelope::PtyInput(PtyInput {
        session_id: SID,
        data: vec![0; MAX_PTY_CHUNK_BYTES + 1],
    }));
    rejects(&Envelope::PtyOpen(PtyOpenRequest {
        session_id: SID,
        cols: 0,
        rows: 24,
    }));
    rejects(&Envelope::PtyResize(PtyResize {
        session_id: SID,
        cols: 80,
        rows: 5000,
    }));
    rejects(&Envelope::AudioConfig(AudioStreamConfig {
        stream_id: SID,
        sample_rate: 1,
        channels: 2,
        format: AudioSampleFormat::F32Le,
        enabled: true,
    }));
    rejects(&Envelope::MixerUpdate(MixerUpdateCommand {
        app_id: String::new(),
        volume_percent: 100,
        muted: false,
    }));
    rejects(&Envelope::CameraControl(CameraStreamControl {
        stream_id: SID,
        device_id: "d".into(),
        enabled: true,
        format: FrameFormat::Rgba8,
        width: 640,
        height: 480,
        fps: 0,
    }));
}

#[test]
fn decode_rejects_out_of_bounds_payloads_from_a_hostile_peer() {
    // Bypass encode-side validation by serializing straight with postcard.
    let hostile = Envelope::PtyInput(PtyInput {
        session_id: SID,
        data: vec![0; MAX_PTY_CHUNK_BYTES + 1],
    });
    let raw = postcard::to_allocvec(&hostile).unwrap();
    assert!(raw.len() < MAX_CONTROL_FRAME_BYTES);
    assert!(decode_envelope(&raw).is_err());
}
