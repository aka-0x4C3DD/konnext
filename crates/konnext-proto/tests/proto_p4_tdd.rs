use konnext_proto::identity::{CertFingerprint, DeviceIdentity, verify_cert_ed25519_signature};
use konnext_proto::message::{
    Envelope, MAX_CONTROL_FRAME_BYTES, ScreenEdge, decode_envelope, encode_envelope,
};
use konnext_proto::phase4::{
    AirPlayReceiverStatus, BIOMETRIC_UNLOCK_SIGNING_DOMAIN, BiometricModality,
    BiometricUnlockChallenge, BiometricUnlockResponse, DaemonMode, DeckActionInvoke,
    DeckLayoutSpace, DeckPreset, DeckTelemetrySnapshot, DeckTileKind, DeckTileLook, DeckTileSpec,
    IpaProvisionStatus, IphoneUsbSessionOffer, MAX_MESH_PEERS, MeshClipboardRelay,
    MeshManagerApproval, MeshNotificationRelay, MeshOriginTag, MeshScreenPlacement, MeshShareCell,
    MeshTopologyUpdate, ProximityLockSignal, ReZumeDecision, ReZumeKind, ReZumeOffer,
    SmbShareOffer, WakeOnLanCommand, biometric_unlock_signing_bytes,
};
use konnext_proto::{Capability, CapabilitySet};
use uuid::Uuid;

const ID_1: Uuid = Uuid::from_u128(0xAAAA_BBBB_CCCC_DDDD_1111_2222_3333_4444);

const fn fp(byte: u8) -> CertFingerprint {
    CertFingerprint([byte; 32])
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
fn identity_ed25519_sign_and_verify_accepts_valid_and_rejects_tamper_or_wrong_cert() {
    let alice = DeviceIdentity::generate("Alice-Desk").expect("generate alice");
    let bob = DeviceIdentity::generate("Bob-Phone").expect("generate bob");

    let msg = b"konnext-phase4-signed-payload";
    let sig = alice.sign_message(msg).expect("sign message");

    let verified_fp =
        verify_cert_ed25519_signature(alice.cert_der(), msg, &sig).expect("verify alice signature");
    assert_eq!(verified_fp, alice.fingerprint());

    let pem = alice.to_pem_bundle();
    let reloaded = DeviceIdentity::from_pem_bundle(&pem.cert_pem, &pem.key_pem).expect("reload");
    let sig2 = reloaded.sign_message(msg).expect("sign reloaded");
    assert_eq!(
        verify_cert_ed25519_signature(reloaded.cert_der(), msg, &sig2).expect("verify reloaded"),
        alice.fingerprint()
    );

    assert!(
        verify_cert_ed25519_signature(alice.cert_der(), b"tampered-payload", &sig).is_err(),
        "tampered payload must fail verification"
    );
    assert!(
        verify_cert_ed25519_signature(bob.cert_der(), msg, &sig).is_err(),
        "wrong cert must fail verification"
    );
    assert!(
        verify_cert_ed25519_signature(b"not-valid-der", msg, &sig).is_err(),
        "malformed cert DER must fail verification"
    );
}

#[test]
fn mesh_topology_and_relays_enforce_bounds() {
    assert_eq!(MAX_MESH_PEERS, 10);

    let valid_topo = MeshTopologyUpdate {
        origin_fp: fp(1),
        revision: 4,
        peer_fps: (1..=u8::try_from(MAX_MESH_PEERS).unwrap())
            .map(fp)
            .collect(),
        placements: vec![MeshScreenPlacement {
            peer_fp: fp(2),
            monitor_id: 0,
            label: "Display-1".into(),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            docked_to_peer_fp: Some(fp(1)),
            docked_edge: Some(ScreenEdge::Right),
        }],
        share_matrix: vec![MeshShareCell {
            source_fp: fp(1),
            target_fp: fp(2),
            shared_caps: CapabilitySet::default_desk(),
            sharing_screen: true,
            sharing_audio: false,
            sharing_camera: false,
        }],
    };
    let bytes = encode_envelope(&Envelope::MeshTopologyUpdate(valid_topo.clone()))
        .expect("encode max mesh topology");
    assert!(bytes.len() <= MAX_CONTROL_FRAME_BYTES);
    assert_eq!(
        decode_envelope(&bytes).expect("decode topology"),
        Envelope::MeshTopologyUpdate(valid_topo.clone())
    );

    rejects_env(&Envelope::MeshTopologyUpdate(MeshTopologyUpdate {
        peer_fps: (0..=u8::try_from(MAX_MESH_PEERS).unwrap())
            .map(fp)
            .collect(),
        ..valid_topo.clone()
    }));
    rejects_env(&Envelope::MeshTopologyUpdate(MeshTopologyUpdate {
        share_matrix: vec![MeshShareCell {
            source_fp: fp(1),
            target_fp: fp(1),
            shared_caps: CapabilitySet::default_desk(),
            sharing_screen: false,
            sharing_audio: false,
            sharing_camera: false,
        }],
        ..valid_topo
    }));

    rejects_env(&Envelope::MeshClipboardRelay(MeshClipboardRelay {
        origin: MeshOriginTag {
            origin_fp: fp(1),
            seq: 1,
            hop_count: 25,
        },
        blake3_hash: [0x22; 32],
        text: "hello".into(),
    }));

    rejects_env(&Envelope::MeshNotificationRelay(MeshNotificationRelay {
        origin: MeshOriginTag {
            origin_fp: fp(1),
            seq: 1,
            hop_count: 1,
        },
        id: ID_1,
        origin_name: String::new(),
        app_name: "Konnext".into(),
        title: "Alert".into(),
        body: "Done".into(),
        timestamp_ms: 100,
    }));
}

#[test]
fn mesh_manager_approval_and_wol_mac_guards_work() {
    let alice = DeviceIdentity::generate("MeshManager").expect("manager id");
    let sig = alice.sign_message(b"approve-peer").expect("sign");
    let approval = Envelope::MeshManagerApproval(MeshManagerApproval {
        request_id: ID_1,
        manager_fp: alice.fingerprint(),
        target_fp: fp(2),
        approved_caps: CapabilitySet::default_desk(),
        approved: true,
        timestamp_ms: 999,
        signature: sig,
    });
    assert_eq!(approval.required_capability(), Some(Capability::Power));
    assert!(approval.is_host_request());
    assert_eq!(
        decode_envelope(&encode_envelope(&approval).unwrap()).unwrap(),
        approval
    );

    for bad_mac in [
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        [0x01, 0x00, 0x5E, 0x00, 0x00, 0x01],
        [0x33, 0x33, 0x00, 0x00, 0x00, 0x01],
    ] {
        rejects_env(&Envelope::WakeOnLanCommand(WakeOnLanCommand {
            target_mac: bad_mac,
            target_name: "Studio".into(),
            port: 9,
        }));
    }
    let valid_wol = Envelope::WakeOnLanCommand(WakeOnLanCommand {
        target_mac: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
        target_name: "Studio".into(),
        port: 9,
    });
    assert_eq!(valid_wol.required_capability(), Some(Capability::Power));
    assert_eq!(
        decode_envelope(&encode_envelope(&valid_wol).unwrap()).unwrap(),
        valid_wol
    );
}

#[test]
fn deck_and_rezume_enforce_bounds_and_safe_paths() {
    let space = DeckLayoutSpace {
        space_id: ID_1,
        name: "Work Space".into(),
        preset: DeckPreset::Dev,
        tiles: vec![DeckTileSpec {
            tile_id: ID_1,
            label: "CI Status".into(),
            preset: DeckPreset::Dev,
            kind: DeckTileKind::GithubActionsStatus {
                repo_slug: "aka-0x4C3DD/konnext".into(),
            },
            row: 0,
            col: 0,
            look: DeckTileLook::default(),
        }],
    };
    space.validate().expect("valid deck layout space");

    let deck_invoke = Envelope::DeckActionInvoke(DeckActionInvoke {
        tile_id: ID_1,
        preset: DeckPreset::Media,
        kind: DeckTileKind::BrightnessPercent { percent: 80 },
    });
    assert_eq!(deck_invoke.required_capability(), Some(Capability::Kvm));
    assert_eq!(
        decode_envelope(&encode_envelope(&deck_invoke).unwrap()).unwrap(),
        deck_invoke
    );
    rejects_env(&Envelope::DeckTelemetrySnapshot(DeckTelemetrySnapshot {
        preset: DeckPreset::Gaming,
        agent_status: "idle".into(),
        quota_remaining_secs: Some(3600),
        ci_status: "green".into(),
        obs_connected: false,
        obs_streaming: false,
        brightness_percent: 101,
        master_volume_percent: 50,
    }));

    let rezume = Envelope::ReZumeOffer(ReZumeOffer {
        offer_id: ID_1,
        kind: ReZumeKind::YouTubeVideo { position_secs: 142 },
        app_name: "Firefox".into(),
        title: "Konnext Architecture".into(),
        url: Some("https://youtube.example/watch?v=123".into()),
        doc_path: None,
        live_edit_port: None,
        live_edit_cert_fp: None,
        live_edit_token: None,
    });
    assert_eq!(rezume.required_capability(), Some(Capability::Files));
    assert_eq!(
        decode_envelope(&encode_envelope(&rezume).unwrap()).unwrap(),
        rezume
    );

    rejects_env(&Envelope::ReZumeOffer(ReZumeOffer {
        offer_id: ID_1,
        kind: ReZumeKind::BrowserTab,
        app_name: "Firefox".into(),
        title: "Bad".into(),
        url: Some("javascript:alert(1)".into()),
        doc_path: None,
        live_edit_port: None,
        live_edit_cert_fp: None,
        live_edit_token: None,
    }));
    rejects_env(&Envelope::ReZumeOffer(ReZumeOffer {
        offer_id: ID_1,
        kind: ReZumeKind::DocumentLiveEdit,
        app_name: "Editor".into(),
        title: "Doc".into(),
        url: None,
        doc_path: Some("../etc/passwd".into()),
        live_edit_port: Some(47990),
        live_edit_cert_fp: Some(fp(9)),
        live_edit_token: Some("tok-123".into()),
    }));

    let decision = Envelope::ReZumeDecision(ReZumeDecision {
        offer_id: ID_1,
        accepted: true,
        selected_window_id: Some(77),
        reason: None,
    });
    assert_eq!(decision.required_capability(), Some(Capability::Files));
}

#[test]
fn biometric_unlock_airplay_smb_and_iphone_validate_and_domain_separate() {
    let phone = DeviceIdentity::generate("iPhone-16").expect("phone id");
    let nonce = [0x5A; 32];
    let signing_bytes = biometric_unlock_signing_bytes(
        ID_1,
        fp(1),
        phone.fingerprint(),
        &nonce,
        BiometricModality::TouchId,
        true,
    );
    assert!(signing_bytes.starts_with(BIOMETRIC_UNLOCK_SIGNING_DOMAIN));
    let other_bytes = biometric_unlock_signing_bytes(
        ID_1,
        fp(1),
        phone.fingerprint(),
        &nonce,
        BiometricModality::TouchId,
        false,
    );
    assert_ne!(signing_bytes, other_bytes);
    let sig = phone.sign_message(&signing_bytes).expect("sign unlock");
    let bio_resp = Envelope::BiometricUnlockResponse(BiometricUnlockResponse {
        challenge_id: ID_1,
        signer_fp: phone.fingerprint(),
        modality: BiometricModality::TouchId,
        approved: true,
        nonce,
        signer_cert_der: phone.cert_der().to_vec(),
        signature: sig,
    });
    assert_eq!(bio_resp.required_capability(), Some(Capability::Unlock));
    assert_eq!(
        decode_envelope(&encode_envelope(&bio_resp).unwrap()).unwrap(),
        bio_resp
    );

    rejects_env(&Envelope::BiometricUnlockChallenge(
        BiometricUnlockChallenge {
            challenge_id: ID_1,
            requester_fp: fp(1),
            nonce,
            issued_at_ms: 2000,
            expires_at_ms: 1000,
            reason: "Unlock workstation".into(),
        },
    ));
    rejects_env(&Envelope::ProximityLockSignal(ProximityLockSignal {
        peer_fp: phone.fingerprint(),
        rssi_dbm: -80,
        threshold_dbm: -75,
        grace_secs: 0,
        should_lock: true,
        timestamp_ms: 5000,
    }));
}

#[test]
fn airplay_smb_and_iphone_statuses_validate_bounds() {
    assert_eq!(DaemonMode::default(), DaemonMode::Off);
    assert!(
        SmbShareOffer {
            offer_id: ID_1,
            share_name: "KonnextShare".into(),
            port: 4450,
            username: "konnext".into(),
            read_only: false,
            active: true,
            auth_token_hash: [0xAA; 32],
        }
        .validate()
        .is_ok()
    );
    assert!(
        AirPlayReceiverStatus {
            active: true,
            receiver_name: "Desk Receiver".into(),
            raop_port: 5000,
            airplay_port: 7000,
            audio_enabled: true,
            mirroring_active: false,
            client_name: Some("iPhone".into()),
        }
        .validate()
        .is_ok()
    );
    assert!(
        IphoneUsbSessionOffer {
            session_id: ID_1,
            udid_hash: [0xBB; 32],
            device_name: "iPhone 16".into(),
            ios_version: "18.2".into(),
            tunnel_port: 47960,
            touch_enabled: true,
        }
        .validate()
        .is_ok()
    );
    assert!(
        IpaProvisionStatus {
            bundle_id: "org.konnext.Konnext".into(),
            app_name: "Konnext".into(),
            expires_at_epoch_secs: 1_800_000_000,
            auto_refresh_enabled: true,
            signed_ready: true,
            status_message: "Valid for 6 days".into(),
        }
        .validate()
        .is_ok()
    );
}
