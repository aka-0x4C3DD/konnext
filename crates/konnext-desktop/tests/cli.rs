use std::process::Command;

#[test]
fn binary_prints_version_and_app_id() {
    let out = Command::new(env!("CARGO_BIN_EXE_konnext"))
        .arg("--version")
        .output()
        .expect("run konnext binary");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("konnext"));
    assert!(stdout.contains("org.konnext.Konnext"));

    let id_out = Command::new(env!("CARGO_BIN_EXE_konnext"))
        .arg("--app-id")
        .output()
        .expect("run konnext --app-id");
    assert!(id_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&id_out.stdout).trim(),
        "org.konnext.Konnext"
    );
}

#[tokio::test]
async fn notify_flag_delivers_task_alert_to_running_instance_socket() {
    use konnext_platform::single_instance::{AcquireOutcome, InstanceSignal, SingleInstanceGuard};

    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("konnext.sock");
    let AcquireOutcome::Primary(mut primary) =
        SingleInstanceGuard::acquire(&sock_path).await.unwrap()
    else {
        panic!("expected primary lock");
    };

    let dir_path = dir.path().to_path_buf();
    let res = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_konnext"))
            .arg("--config-dir")
            .arg(dir_path)
            .args(["--notify", "Cargo Build", "Finished in 3.2s"])
            .output()
            .expect("run konnext --notify")
    })
    .await
    .unwrap();
    assert!(
        res.status.success(),
        "konnext --notify stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );

    let sig = tokio::time::timeout(std::time::Duration::from_secs(2), primary.recv_wakeup())
        .await
        .expect("IPC alert received")
        .expect("alert signal");
    assert_eq!(
        sig,
        InstanceSignal::Notify {
            title: "Cargo Build".to_string(),
            body: "Finished in 3.2s".to_string(),
        }
    );
}

#[test]
fn cli_send_strict_argv_rejects_flags_bad_paths_and_allows_dash_filenames_after_double_dash() {
    use konnext_desktop::cli_send::{CliCommand, parse_cli_args};

    let dir = tempfile::tempdir().unwrap();
    let normal = dir.path().join("photo.png");
    let dash_name = dir.path().join("-lead-dash.txt");
    std::fs::write(&normal, b"png").unwrap();
    std::fs::write(&dash_name, b"dash").unwrap();

    let fp_hex = "11".repeat(32);
    let parsed = parse_cli_args([
        "--config-dir",
        dir.path().to_str().unwrap(),
        "--send",
        "--peer",
        &fp_hex,
        "--",
        normal.to_str().unwrap(),
        dash_name.to_str().unwrap(),
    ])
    .expect("strict --send parse");
    match parsed {
        CliCommand::Send { peer_fp, paths, .. } => {
            assert!(peer_fp.is_some());
            assert_eq!(paths.len(), 2);
            assert!(paths.iter().all(|p| p.is_absolute()));
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // Missing paths after --send is rejected.
    assert!(parse_cli_args(["--send"]).is_err());
    // Unknown flag before -- is rejected.
    assert!(parse_cli_args(["--send", "--bogus-flag", normal.to_str().unwrap()]).is_err());
    // Non-existent path is rejected cleanly.
    assert!(parse_cli_args(["--send", "--", "/definitely/missing/konnext/file"]).is_err());
    // Invalid peer fingerprint is rejected cleanly.
    assert!(
        parse_cli_args([
            "--send",
            "--peer",
            "not-hex",
            "--",
            normal.to_str().unwrap()
        ])
        .is_err()
    );
}

#[tokio::test]
async fn cli_send_delivers_canonical_paths_over_ipc_socket_without_shell() {
    use konnext_desktop::cli_send::SendIpcServer;

    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("archive.tar.gz");
    std::fs::write(&f1, b"archive-bytes").unwrap();
    let expected_canon = std::fs::canonicalize(&f1).unwrap();

    let mut server = SendIpcServer::bind(dir.path()).expect("bind send ipc");
    let dir_path = dir.path().to_path_buf();
    let f1_arg = f1.clone();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_konnext"))
            .arg("--config-dir")
            .arg(dir_path)
            .arg("--send")
            .arg("--")
            .arg(f1_arg)
            .output()
            .expect("run konnext --send")
    })
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "konnext --send stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let req = tokio::time::timeout(std::time::Duration::from_secs(2), server.recv())
        .await
        .expect("IPC send request timeout")
        .expect("valid send request");
    assert_eq!(req.peer_fp, None);
    assert_eq!(req.paths, vec![expected_canon]);
}
