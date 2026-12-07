use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_core::phone_unlock::{
    BiometricUnlockVerifier, DEFAULT_BIOMETRIC_CHALLENGE_TTL_MS, PhoneUnlockError,
    ProximityLockConfig, ProximityLockTracker, ProximityState,
};
use konnext_core::rezume::{ReZumeCoordinator, ReZumeError};
use konnext_net::live_edit_dav::{LiveEditDavClient, LiveEditDavConfig, LiveEditDavServer};
use konnext_net::mount_servers::MountToken;
use konnext_platform::biometric_os::probe_biometric_availability;
use konnext_platform::rezume_os::{
    HandoffCandidateKind, WindowChooserEntry, build_youtube_timestamp_url,
    extract_candidate_from_mpris_metadata, probe_handoff_candidates, validate_http_handoff_url,
};
use konnext_platform::shared_root::SharedRoot;
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::phase4::{
    BiometricModality, BiometricUnlockChallenge, BiometricUnlockResponse,
    MAX_BIOMETRIC_CHALLENGE_TTL_MS, ReZumeKind, ReZumeOffer, biometric_unlock_signing_bytes,
};
use konnext_proto::{Capability, CapabilitySet};
use tempfile::TempDir;
use uuid::Uuid;

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

fn no_part_files_under(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".konnext.part") {
            return false;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) && !no_part_files_under(&entry.path()) {
            return false;
        }
    }
    true
}

#[cfg(target_os = "linux")]
fn linux_trash_contains(unique_name: &str) -> bool {
    let mut roots = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        roots.push(std::path::PathBuf::from(xdg).join("Trash").join("files"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(
            std::path::PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("Trash")
                .join("files"),
        );
    }
    if let Ok(entries) = std::fs::read_dir("/tmp") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(".Trash") {
                roots.push(entry.path().join("files"));
            }
        }
    }
    roots.into_iter().any(|dir| {
        std::fs::read_dir(dir).is_ok_and(|iter| {
            iter.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(unique_name))
        })
    })
}

fn make_signed_biometric_resp(
    id: &DeviceIdentity,
    ch: &BiometricUnlockChallenge,
    modality: BiometricModality,
    approved: bool,
) -> BiometricUnlockResponse {
    let bytes = biometric_unlock_signing_bytes(
        ch.challenge_id,
        ch.requester_fp,
        id.fingerprint(),
        &ch.nonce,
        modality,
        approved,
    );
    let sig = id.sign_message(&bytes).expect("sign biometric payload");
    BiometricUnlockResponse {
        challenge_id: ch.challenge_id,
        signer_fp: id.fingerprint(),
        modality,
        approved,
        nonce: ch.nonce,
        signer_cert_der: id.cert_der().to_vec(),
        signature: sig,
    }
}

#[tokio::test]
async fn live_edit_tls_webdav_propfind_get_put_trash_delete_and_pin_mismatch() {
    let tmp = TempDir::new().expect("tempdir");
    let doc_path = tmp.path().join("notes.md");
    std::fs::write(&doc_path, b"# Initial Draft\n").expect("seed doc");

    let trash_target_name = format!("rezume-trash-{}.txt", Uuid::new_v4());
    let trash_target_path = tmp.path().join(&trash_target_name);
    std::fs::write(&trash_target_path, b"trash-me-safely").expect("seed trash doc");

    let root = SharedRoot::open(tmp.path(), false).expect("open shared root");
    let token = MountToken::generate();
    let cfg = LiveEditDavConfig::new(root, token.clone(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    let handle = LiveEditDavServer::start(cfg)
        .await
        .expect("start TLS-WebDAV");
    let addr = handle.local_addr();
    let cert_fp = handle.cert_fingerprint();

    // 1. Wrong bearer token -> 401 Unauthorized.
    let bad_token = MountToken::from_secret("wrong-live-edit-token").expect("token");
    let bad_client = LiveEditDavClient::new(addr, cert_fp, bad_token).expect("client");
    let unauth = bad_client.get("/notes.md").await.expect("HTTP response");
    assert_eq!(unauth.status, 401);

    // 2. Wrong TLS certificate fingerprint -> TLS handshake rejection.
    let wrong_fp = CertFingerprint([0xAA; 32]);
    let untrusted_client =
        LiveEditDavClient::new(addr, wrong_fp, token.clone()).expect("untrusted client");
    let tls_err = untrusted_client
        .get("/notes.md")
        .await
        .expect_err("wrong TLS cert fingerprint must fail");
    let err_str = tls_err.to_string().to_ascii_lowercase();
    assert!(
        err_str.contains("tls") || err_str.contains("untrusted") || err_str.contains("cert"),
        "unexpected TLS pin error: {err_str}"
    );

    // 3. Valid pinned client: PROPFIND -> GET -> PUT save-back -> GET -> DELETE (Trash).
    let client = LiveEditDavClient::new(addr, cert_fp, token).expect("valid client");
    let propfind = client.propfind("/", "1").await.expect("PROPFIND");
    assert_eq!(propfind.status, 207);
    let xml = std::str::from_utf8(&propfind.body).expect("utf8 xml");
    assert!(xml.contains("notes.md"), "PROPFIND listing: {xml}");

    let get_before = client.get("/notes.md").await.expect("GET before");
    assert_eq!(get_before.status, 200);
    assert_eq!(get_before.body, b"# Initial Draft\n");

    let updated = b"# Saved Back Over TLS 1.3 WebDAV\n";
    let put_resp = client
        .put("/notes.md", updated)
        .await
        .expect("PUT save-back");
    assert!(put_resp.status == 201 || put_resp.status == 204);
    assert!(no_part_files_under(tmp.path()));

    let get_after = client.get("/notes.md").await.expect("GET after");
    assert_eq!(get_after.status, 200);
    assert_eq!(get_after.body, updated);
    assert_eq!(std::fs::read(&doc_path).expect("disk read"), updated);

    assert_eq!(
        client.get("/../etc/passwd").await.expect("trav").status,
        403
    );

    let del = client
        .delete(&format!("/{trash_target_name}"))
        .await
        .expect("DELETE");
    assert!(del.status == 200 || del.status == 204);
    assert!(!trash_target_path.exists());
    #[cfg(target_os = "linux")]
    assert!(
        linux_trash_contains(&trash_target_name),
        "deleted file must land in OS Trash"
    );

    handle.shutdown().await.expect("clean WebDAV shutdown");
}

#[tokio::test]
async fn rezume_os_url_safety_mpris_youtube_and_headless_probe() {
    let ok_https = validate_http_handoff_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        .expect("valid https url");
    assert!(ok_https.is_https);

    let ok_http = validate_http_handoff_url("http://intranet.local/docs").expect("valid http url");
    assert!(!ok_http.is_https);

    for unsafe_url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,<script>alert(1)</script>",
        "https://user:secret@example.com/path",
        "https://example.com/has space",
        "",
    ] {
        assert!(
            validate_http_handoff_url(unsafe_url).is_err(),
            "unsafe URL must be rejected: {unsafe_url}"
        );
    }

    let yt = build_youtube_timestamp_url("https://www.youtube.com/watch?v=abc123&t=10#player", 245)
        .expect("youtube timestamp");
    assert!(yt.contains("v=abc123"));
    assert!(yt.contains("t=245"));
    assert!(!yt.contains("t=10"));
    assert!(yt.ends_with("#player"));

    let cand = extract_candidate_from_mpris_metadata(
        "org.mpris.MediaPlayer2.firefox.instance_1",
        "Mozilla Firefox",
        Some("https://youtu.be/xyz987"),
        "Demo Video",
        Some(92_500_000),
    )
    .expect("YouTube candidate from MPRIS2");
    assert!(matches!(
        cand.kind,
        HandoffCandidateKind::YouTubeVideo {
            position_secs: 92,
            ..
        }
    ));

    let os_probe = probe_handoff_candidates().await;
    assert_ne!(os_probe.backend, "");
}

#[tokio::test]
async fn rezume_coordinator_preview_window_chooser_and_live_edit_e2e() {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::write(tmp.path().join("report.txt"), b"hello-rezume").expect("seed doc");

    let mut coord = ReZumeCoordinator::new();
    coord.set_window_chooser(vec![
        WindowChooserEntry {
            window_id: 42,
            app_name: "Firefox".into(),
            title: "Docs".into(),
            monitor_id: 0,
            is_foreground: true,
        },
        WindowChooserEntry {
            window_id: 99,
            app_name: "LibreOffice".into(),
            title: "Report".into(),
            monitor_id: 1,
            is_foreground: false,
        },
    ]);

    assert!(matches!(
        coord
            .start_live_edit_host(
                tmp.path(),
                "../escape.txt",
                "LibreOffice",
                "escape",
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .await,
        Err(ReZumeError::UnsafeDocPath(_))
    ));

    let host_offer = coord
        .start_live_edit_host(
            tmp.path(),
            "report.txt",
            "LibreOffice",
            "report.txt",
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .await
        .expect("start live edit host");

    let peer_fp = CertFingerprint([0x11; 32]);
    let pending = coord
        .receive_preview_offer(peer_fp, host_offer.clone(), now_ms())
        .expect("receive valid offer");
    assert!(!pending.https_recommended_warning);

    let http_offer =
        ReZumeCoordinator::build_browser_offer("Firefox", "Local", "http://intranet.local/page")
            .expect("build http offer");
    let http_pending = coord
        .receive_preview_offer(peer_fp, http_offer.clone(), now_ms())
        .expect("receive http offer");
    assert!(http_pending.https_recommended_warning);
    let declined = coord
        .decide_preview_offer(http_offer.offer_id, false, None, Some("declined".into()))
        .expect("decline offer");
    assert!(!declined.decision.accepted);

    let bad_offer = ReZumeOffer {
        offer_id: Uuid::new_v4(),
        kind: ReZumeKind::BrowserTab,
        app_name: "Browser".into(),
        title: "XSS".into(),
        url: Some("javascript:alert(1)".into()),
        doc_path: None,
        live_edit_port: None,
        live_edit_cert_fp: None,
        live_edit_token: None,
    };
    assert!(matches!(
        coord.receive_preview_offer(peer_fp, bad_offer, now_ms()),
        Err(ReZumeError::Proto(_) | ReZumeError::UnsafeUrl(_))
    ));

    assert!(matches!(
        coord.decide_preview_offer(host_offer.offer_id, true, Some(777), None),
        Err(ReZumeError::WindowNotFound(777))
    ));

    let decision = coord
        .decide_preview_offer(host_offer.offer_id, true, Some(99), None)
        .expect("accept with window chooser id");
    assert!(decision.decision.accepted);
    assert_eq!(
        decision.selected_window.as_ref().map(|w| w.window_id),
        Some(99)
    );

    let dav_client =
        ReZumeCoordinator::connect_live_edit_client(&host_offer, IpAddr::V4(Ipv4Addr::LOCALHOST))
            .expect("connect pinned live edit client");
    let fetched = dav_client.get("/report.txt").await.expect("GET doc");
    assert_eq!(fetched.status, 200);
    assert_eq!(fetched.body, b"hello-rezume");

    coord
        .shutdown_all()
        .await
        .expect("shutdown live edit hosts");
}

#[tokio::test]
async fn phone_unlock_proximity_hysteresis_grace_and_heartbeat_e2e() {
    let bio_probe = probe_biometric_availability().await;
    assert_ne!(bio_probe.os_name, "");
    assert_ne!(bio_probe.backend, "");

    let peer_id = DeviceIdentity::generate("Phone-Pixel").expect("phone identity");
    let cfg = ProximityLockConfig {
        enabled: true,
        threshold_dbm: -75,
        hysteresis_db: 4,
        grace_secs: 5,
        heartbeat_timeout_ms: 10_000,
        ewma_alpha: 0.5,
    };
    let mut tracker = ProximityLockTracker::new(peer_id.fingerprint(), cfg).expect("tracker");

    assert!(
        !tracker
            .record_rssi(-60, 1_000)
            .expect("rssi -60")
            .should_lock
    );
    assert_eq!(tracker.state(), ProximityState::Unlocked);

    assert!(
        !tracker
            .record_rssi(-90, 2_000)
            .expect("rssi -90")
            .should_lock
    );
    let s3 = tracker.record_rssi(-90, 3_000).expect("rssi -90 again");
    assert!(!s3.should_lock);
    assert!(matches!(
        tracker.state(),
        ProximityState::GraceCountdown { .. }
    ));

    let _ = tracker.record_rssi(-73, 4_000).expect("deadband");
    assert!(tracker.tick(6_000).is_none());
    let locked = tracker.tick(8_500).expect("grace timeout lock signal");
    assert!(locked.should_lock);
    assert_eq!(tracker.state(), ProximityState::Locked);

    assert!(
        tracker
            .record_rssi(-73, 9_000)
            .expect("deadband")
            .should_lock
    );
    let _ = tracker.record_rssi(-50, 9_500).expect("strong recovery");
    assert!(
        !tracker
            .record_rssi(-50, 10_000)
            .expect("strong 2")
            .should_lock
    );
    assert_eq!(tracker.state(), ProximityState::Unlocked);

    assert!(tracker.tick(19_999).is_none());
    assert!(tracker.tick(20_500).expect("heartbeat timeout").should_lock);
    assert_eq!(tracker.state(), ProximityState::Locked);
}

#[test]
fn biometric_unlock_verifies_signed_challenge_and_rejects_replay_and_cap() {
    let peer_id = DeviceIdentity::generate("Phone-Pixel").expect("phone identity");
    let requester_id = DeviceIdentity::generate("Desktop-Host").expect("desktop identity");

    let mut verifier = BiometricUnlockVerifier::new();
    let base_ms = 1_700_000_000_000u64;

    assert!(
        verifier
            .issue_challenge(
                requester_id.fingerprint(),
                peer_id.fingerprint(),
                MAX_BIOMETRIC_CHALLENGE_TTL_MS + 1,
                "Unlock desk",
                base_ms,
            )
            .is_err()
    );

    let ch = verifier
        .issue_challenge(
            requester_id.fingerprint(),
            peer_id.fingerprint(),
            DEFAULT_BIOMETRIC_CHALLENGE_TTL_MS,
            "Unlock workstation",
            base_ms,
        )
        .expect("issue challenge");
    assert_ne!(ch.nonce, [0u8; 32]);

    let valid_resp =
        make_signed_biometric_resp(&peer_id, &ch, BiometricModality::Fingerprint, true);
    let no_cap = verifier.verify_response(
        &valid_resp,
        peer_id.fingerprint(),
        CapabilitySet::default_desk(),
        base_ms + 1_000,
    );
    assert!(matches!(no_cap, Err(PhoneUnlockError::AccessDenied(_))));

    let mut unlock_caps = CapabilitySet::default_desk();
    unlock_caps.grant(Capability::Unlock);

    let outcome = verifier
        .verify_response(
            &valid_resp,
            peer_id.fingerprint(),
            unlock_caps,
            base_ms + 1_500,
        )
        .expect("valid biometric response must unlock");
    assert_eq!(outcome.signer_fp, peer_id.fingerprint());
    assert_eq!(outcome.modality, BiometricModality::Fingerprint);

    let replay = verifier.verify_response(
        &valid_resp,
        peer_id.fingerprint(),
        unlock_caps,
        base_ms + 2_000,
    );
    assert!(matches!(replay, Err(PhoneUnlockError::ReplayRejected(_))));
}

#[test]
fn biometric_unlock_rejects_expired_ttl_wrong_cert_tamper_and_denial() {
    let peer_id = DeviceIdentity::generate("Phone-Pixel").expect("phone identity");
    let requester_id = DeviceIdentity::generate("Desktop-Host").expect("desktop identity");
    let rogue_id = DeviceIdentity::generate("Rogue-Phone").expect("rogue identity");

    let mut verifier = BiometricUnlockVerifier::new();
    let base_ms = 1_700_000_000_000u64;
    let mut unlock_caps = CapabilitySet::default_desk();
    unlock_caps.grant(Capability::Unlock);

    let ch_exp = verifier
        .issue_challenge(
            requester_id.fingerprint(),
            peer_id.fingerprint(),
            5_000,
            "Unlock",
            base_ms,
        )
        .expect("issue exp");
    let resp_exp = make_signed_biometric_resp(&peer_id, &ch_exp, BiometricModality::TouchId, true);
    assert!(matches!(
        verifier.verify_response(
            &resp_exp,
            peer_id.fingerprint(),
            unlock_caps,
            base_ms + 6_000
        ),
        Err(PhoneUnlockError::ChallengeExpired)
    ));

    let ch_wrong = verifier
        .issue_challenge(
            requester_id.fingerprint(),
            peer_id.fingerprint(),
            10_000,
            "Unlock",
            base_ms,
        )
        .expect("issue wrong cert");
    let resp_rogue =
        make_signed_biometric_resp(&rogue_id, &ch_wrong, BiometricModality::FaceId, true);
    assert!(matches!(
        verifier.verify_response(
            &resp_rogue,
            peer_id.fingerprint(),
            unlock_caps,
            base_ms + 1_000
        ),
        Err(PhoneUnlockError::PeerMismatch | PhoneUnlockError::SignerCertMismatch)
    ));

    let ch_tamper = verifier
        .issue_challenge(
            requester_id.fingerprint(),
            peer_id.fingerprint(),
            10_000,
            "Unlock",
            base_ms,
        )
        .expect("issue tamper");
    let mut resp_tamper =
        make_signed_biometric_resp(&peer_id, &ch_tamper, BiometricModality::TouchId, true);
    resp_tamper.modality = BiometricModality::WindowsHello;
    assert!(matches!(
        verifier.verify_response(
            &resp_tamper,
            peer_id.fingerprint(),
            unlock_caps,
            base_ms + 1_000
        ),
        Err(PhoneUnlockError::SignatureInvalid(_))
    ));

    let ch_denied = verifier
        .issue_challenge(
            requester_id.fingerprint(),
            peer_id.fingerprint(),
            10_000,
            "Unlock",
            base_ms,
        )
        .expect("issue denied");
    let resp_denied =
        make_signed_biometric_resp(&peer_id, &ch_denied, BiometricModality::TouchId, false);
    assert!(matches!(
        verifier.verify_response(
            &resp_denied,
            peer_id.fingerprint(),
            unlock_caps,
            base_ms + 1_000
        ),
        Err(PhoneUnlockError::UnlockDenied)
    ));
}
