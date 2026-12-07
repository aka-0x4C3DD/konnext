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

#[test]
fn portable_mode_cli_flag_and_exe_stem_variants() {
    use konnext_desktop::cli_send::{
        CliCommand, PORTABLE_DATA_DIR_NAME, PortableSource, parse_cli_args,
        resolve_launch_config_dir, resolve_launch_config_resolution,
    };

    let gui_portable = parse_cli_args(["--portable", "--port", "47955"]).expect("parse --portable");
    assert_eq!(
        gui_portable,
        CliCommand::Gui {
            config_dir: None,
            port_override: Some(47955),
            portable: true,
        }
    );

    let notify_portable =
        parse_cli_args(["--portable", "--notify", "Build", "Green"]).expect("notify --portable");
    assert_eq!(
        notify_portable,
        CliCommand::Notify {
            config_dir: None,
            portable: true,
            title: "Build".to_string(),
            body: "Green".to_string(),
        }
    );

    let dir = tempfile::tempdir().unwrap();
    let standard_exe = dir.path().join("konnext");
    let portable_exe = dir.path().join("konnext-portable.exe");
    let portable_unix_exe = dir.path().join("konnext-portable");

    // 1) --portable CLI flag resolves to <exe_dir>/konnext-portable-data
    let by_flag = resolve_launch_config_resolution(
        &standard_exe,
        None,
        true,
        dir.path().join("fallback-default"),
    );
    assert!(by_flag.portable_active);
    assert_eq!(by_flag.portable_source, Some(PortableSource::CliFlag));
    assert_eq!(by_flag.config_dir, dir.path().join(PORTABLE_DATA_DIR_NAME));

    // 2) *-portable.exe and *-portable stem auto-detect portable mode without --portable flag
    assert_eq!(
        resolve_launch_config_dir(&portable_exe, None, false),
        dir.path().join(PORTABLE_DATA_DIR_NAME)
    );
    let by_stem = resolve_launch_config_resolution(
        &portable_unix_exe,
        None,
        false,
        dir.path().join("fallback-default"),
    );
    assert!(by_stem.portable_active);
    assert_eq!(
        by_stem.portable_source,
        Some(PortableSource::ExecutableStem)
    );
    assert_eq!(by_stem.config_dir, dir.path().join(PORTABLE_DATA_DIR_NAME));

    for stem_name in [
        "konnext-portable-windows-x86_64.exe",
        "konnext-portable (1).exe",
        "KONNEXT-PORTABLE-WINDOWS-ARM64.EXE",
    ] {
        let exe = dir.path().join(stem_name);
        let res = resolve_launch_config_resolution(
            &exe,
            None,
            false,
            dir.path().join("fallback-default"),
        );
        assert!(
            res.portable_active,
            "{stem_name} should activate portable mode"
        );
        assert_eq!(
            res.portable_source,
            Some(PortableSource::ExecutableStem),
            "{stem_name} should trigger ExecutableStem"
        );
        assert_eq!(res.config_dir, dir.path().join(PORTABLE_DATA_DIR_NAME));
    }

    for non_stem_name in [
        "konnext.exe",
        "konnext-portables.exe",
        "konnextportable.exe",
    ] {
        let exe = dir.path().join(non_stem_name);
        let res = resolve_launch_config_resolution(
            &exe,
            None,
            false,
            dir.path().join("fallback-default"),
        );
        assert!(
            !res.portable_active,
            "{non_stem_name} must not activate portable mode"
        );
        assert_eq!(res.portable_source, None);
    }
}

#[test]
fn portable_marker_and_config_dir_override() {
    use konnext_desktop::cli_send::{
        PORTABLE_DATA_DIR_NAME, PORTABLE_MARKER_FILENAME, PortableSource,
        resolve_launch_config_dir, resolve_launch_config_resolution,
    };

    let dir = tempfile::tempdir().unwrap();
    let standard_exe = dir.path().join("konnext.exe");
    let portable_exe = dir.path().join("konnext-portable.exe");

    // 3) Sibling konnext-portable.marker activates portable mode
    let marker_dir = tempfile::tempdir().unwrap();
    let marker_exe = marker_dir.path().join("konnext.exe");
    std::fs::write(
        marker_dir.path().join(PORTABLE_MARKER_FILENAME),
        b"portable=1\n",
    )
    .unwrap();
    let by_marker = resolve_launch_config_resolution(
        &marker_exe,
        None,
        false,
        marker_dir.path().join("fallback-default"),
    );
    assert!(by_marker.portable_active);
    assert_eq!(by_marker.portable_source, Some(PortableSource::MarkerFile));
    assert_eq!(
        by_marker.config_dir,
        marker_dir.path().join(PORTABLE_DATA_DIR_NAME)
    );

    // 4) Explicit --config-dir overrides portable data path
    let override_dir = dir.path().join("explicit-override");
    assert_eq!(
        resolve_launch_config_dir(&portable_exe, Some(override_dir.clone()), true),
        override_dir
    );

    // 5) Without any trigger, fallback profile directory is returned
    let non_portable = resolve_launch_config_resolution(
        &standard_exe,
        None,
        false,
        dir.path().join("fallback-default"),
    );
    assert!(!non_portable.portable_active);
    assert_eq!(non_portable.portable_source, None);
    assert_eq!(non_portable.config_dir, dir.path().join("fallback-default"));
}
