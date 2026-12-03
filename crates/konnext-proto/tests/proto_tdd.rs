use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};

use konnext_proto::identity::{CertFingerprint, DeviceIdentity, PinnedPeerVerifier, VerifyMode};
use konnext_proto::message::{
    Envelope, KvmDatagram, KvmReliableEvent, MAX_CONTROL_FRAME_BYTES, MAX_DROP_FILE_BYTES,
    MAX_DROP_TEXT_BYTES, PeerOs, ScreenEdge, decode_datagram, decode_envelope, encode_datagram,
    encode_envelope,
};
use konnext_proto::pairing::{PairQrPayload, SpakePairing, generate_sas_code};
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::ClientCertVerifier;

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
