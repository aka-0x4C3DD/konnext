use std::collections::HashMap;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_proto::identity::DeviceIdentity;
use konnext_proto::phase4::{
    BiometricModality, BiometricUnlockResponse, DaemonMode, biometric_unlock_signing_bytes,
};
use konnext_proto::{Capability, CapabilitySet};
use konnextd::{
    DaemonDispatchOutcome, DaemonError, DaemonIpcConfig, KonnextdClient, KonnextdServer,
    load_or_create_ipc_secret, parse_daemon_args, probe_system_wide_readiness,
};
use tempfile::TempDir;
use zeroize::Zeroizing;

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

fn sign_unlock(
    id: &DeviceIdentity,
    challenge: &konnext_proto::phase4::BiometricUnlockChallenge,
) -> BiometricUnlockResponse {
    let bytes = biometric_unlock_signing_bytes(
        challenge.challenge_id,
        challenge.requester_fp,
        id.fingerprint(),
        &challenge.nonce,
        BiometricModality::Fingerprint,
        true,
    );
    BiometricUnlockResponse {
        challenge_id: challenge.challenge_id,
        signer_fp: id.fingerprint(),
        modality: BiometricModality::Fingerprint,
        approved: true,
        nonce: challenge.nonce,
        signer_cert_der: id.cert_der().to_vec(),
        signature: id.sign_message(&bytes).expect("sign"),
    }
}

#[tokio::test]
async fn konnextd_ipc_auth_and_mode_policy_e2e() {
    let readiness = probe_system_wide_readiness().await;
    assert_ne!(readiness.os, "");
    assert_ne!(readiness.detail, "");

    let tmp = TempDir::new().expect("tempdir");
    let secure_dir = tmp.path().join("daemon-run");
    let sock_path = secure_dir.join("konnextd.sock");
    let secret_path = secure_dir.join("konnextd.secret");
    let secret = load_or_create_ipc_secret(&secret_path).expect("create 0600 secret");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = std::fs::metadata(&secure_dir)
            .expect("dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        let file_mode = std::fs::metadata(&secret_path)
            .expect("sec")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
    }

    let phone = DeviceIdentity::generate("Pixel-Unlock").expect("phone id");
    let unpinned = DeviceIdentity::generate("Rogue-Phone").expect("rogue id");
    let mut allowlist = HashMap::new();
    allowlist.insert(phone.fingerprint(), CapabilitySet::default_desk());

    let cfg = DaemonIpcConfig::with_token(DaemonMode::Off, sock_path.clone(), &secret);
    let handle = KonnextdServer::start(cfg, secret.clone(), allowlist)
        .await
        .expect("start konnextd");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let sock_mode = std::fs::metadata(&sock_path)
            .expect("sock")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(sock_mode, 0o600);
    }

    let bad_secret = Zeroizing::new("wrong-ipc-secret".to_string());
    let auth_err = KonnextdClient::connect(&sock_path, &bad_secret)
        .await
        .expect_err("wrong secret must fail mutual auth");
    assert!(matches!(auth_err, DaemonError::Authentication(_)));

    let mut client = KonnextdClient::connect(&sock_path, &secret)
        .await
        .expect("connect authenticated client");

    let status = client.query_status().await.expect("QueryStatus");
    assert!(status.ok);
    assert_eq!(status.mode, DaemonMode::Off);

    assert_eq!(
        client
            .inject_secure_desktop_key(phone.fingerprint(), 30, true)
            .await
            .expect("KVM Off")
            .outcome,
        DaemonDispatchOutcome::RejectedMode
    );
    assert_eq!(
        client.lock_session(None).await.expect("Lock Off").outcome,
        DaemonDispatchOutcome::RejectedMode
    );

    assert_eq!(
        client
            .set_mode(DaemonMode::Simple)
            .await
            .expect("Simple")
            .mode,
        DaemonMode::Simple
    );
    assert!(
        client
            .lock_session(None)
            .await
            .expect("Lock Simple")
            .authorized
    );
    assert_eq!(
        client
            .lock_session(Some(unpinned.fingerprint()))
            .await
            .expect("Lock unpinned")
            .outcome,
        DaemonDispatchOutcome::RejectedUntrustedPeer
    );
    assert_eq!(
        client
            .inject_secure_desktop_key(phone.fingerprint(), 30, true)
            .await
            .expect("KVM Simple")
            .outcome,
        DaemonDispatchOutcome::RejectedMode
    );

    drop(client);
    handle.shutdown().await.expect("clean daemon shutdown");
}

#[tokio::test]
async fn konnextd_system_wide_pinned_peer_capability_and_biometric_unlock_e2e() {
    let tmp = TempDir::new().expect("tempdir");
    let secure_dir = tmp.path().join("daemon-sys");
    let sock_path = secure_dir.join("konnextd.sock");
    let secret = load_or_create_ipc_secret(&secure_dir.join("konnextd.secret")).expect("secret");

    let phone = DeviceIdentity::generate("Pixel-Unlock").expect("phone id");
    let unpinned = DeviceIdentity::generate("Rogue-Phone").expect("rogue id");
    let kvm_only_caps = CapabilitySet::default_desk();
    let mut unlock_caps = CapabilitySet::default_desk();
    unlock_caps.grant(Capability::Unlock);

    let mut allowlist = HashMap::new();
    allowlist.insert(phone.fingerprint(), kvm_only_caps);

    let cfg = DaemonIpcConfig::with_token(DaemonMode::SystemWide, sock_path.clone(), &secret);
    let handle = KonnextdServer::start(cfg, secret.clone(), allowlist)
        .await
        .expect("start konnextd");
    let mut client = KonnextdClient::connect(&sock_path, &secret)
        .await
        .expect("connect");

    assert_eq!(
        client
            .inject_secure_desktop_key(unpinned.fingerprint(), 30, true)
            .await
            .expect("unpinned KVM")
            .outcome,
        DaemonDispatchOutcome::RejectedUntrustedPeer
    );
    assert!(
        client
            .inject_secure_desktop_key(phone.fingerprint(), 30, true)
            .await
            .expect("pinned KVM")
            .authorized
    );

    handle.set_peer_caps(phone.fingerprint(), CapabilitySet::empty());
    assert_eq!(
        client
            .inject_secure_desktop_key(phone.fingerprint(), 30, true)
            .await
            .expect("no KVM cap")
            .outcome,
        DaemonDispatchOutcome::RejectedCapability
    );

    handle.set_peer_caps(phone.fingerprint(), kvm_only_caps);
    let ch1 = handle
        .issue_unlock_challenge(phone.fingerprint(), 30_000, "Unlock", now_ms())
        .expect("ch1");
    let resp1 = sign_unlock(&phone, &ch1);
    assert_eq!(
        client
            .unlock_session(Some(phone.fingerprint()), ch1.challenge_id, Some(resp1))
            .await
            .expect("no Unlock cap")
            .outcome,
        DaemonDispatchOutcome::RejectedCapability
    );

    handle.set_peer_caps(phone.fingerprint(), unlock_caps);
    let ch2 = handle
        .issue_unlock_challenge(phone.fingerprint(), 30_000, "Unlock", now_ms())
        .expect("ch2");
    let resp2 = sign_unlock(&phone, &ch2);
    assert!(
        client
            .unlock_session(
                Some(phone.fingerprint()),
                ch2.challenge_id,
                Some(resp2.clone())
            )
            .await
            .expect("valid unlock")
            .authorized
    );
    assert_eq!(
        client
            .unlock_session(Some(phone.fingerprint()), ch2.challenge_id, Some(resp2))
            .await
            .expect("replay unlock")
            .outcome,
        DaemonDispatchOutcome::RejectedChallenge
    );

    drop(client);
    handle.shutdown().await.expect("clean shutdown");
}

#[tokio::test]
async fn konnextd_binary_cli_and_event_loop_lifecycle() {
    assert!(parse_daemon_args(["--socket", "/tmp/k.sock", "--mode", "system-wide"]).is_ok());
    assert!(parse_daemon_args(["--mode", "invalid"]).is_err());

    let ver_out = Command::new(env!("CARGO_BIN_EXE_konnextd"))
        .arg("--version")
        .output()
        .expect("run konnextd --version");
    assert!(ver_out.status.success());
    assert!(String::from_utf8_lossy(&ver_out.stdout).contains("konnextd"));

    let help_out = Command::new(env!("CARGO_BIN_EXE_konnextd"))
        .arg("--help")
        .output()
        .expect("run konnextd --help");
    assert!(help_out.status.success());
    assert!(String::from_utf8_lossy(&help_out.stdout).contains("--socket"));

    let tmp = TempDir::new().expect("tempdir");
    let run_dir = tmp.path().join("bin-run");
    let sock_path = run_dir.join("konnextd.sock");
    let secret_path = run_dir.join("konnextd.secret");

    let mut child = Command::new(env!("CARGO_BIN_EXE_konnextd"))
        .args(["--socket"])
        .arg(&sock_path)
        .args(["--mode", "simple"])
        .spawn()
        .expect("spawn konnextd daemon");

    let mut ready = false;
    for _ in 0..40 {
        if sock_path.exists() && secret_path.exists() {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        ready,
        "konnextd did not create socket and secret files in time"
    );

    let secret = load_or_create_ipc_secret(&secret_path).expect("load daemon secret");
    let mut client = KonnextdClient::connect(&sock_path, &secret)
        .await
        .expect("connect to live konnextd binary");
    let st = client.query_status().await.expect("query live konnextd");
    assert!(st.ok);
    assert_eq!(st.mode, DaemonMode::Simple);
    drop(client);

    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            tokio::task::spawn_blocking(move || child.wait()),
        )
        .await
        .expect("wait konnextd exit timeout")
        .expect("join wait")
        .expect("child exit status");
        assert!(
            status.success(),
            "expected clean SIGTERM exit, got {status}"
        );
        assert!(!sock_path.exists(), "socket must be cleaned up on shutdown");
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}
