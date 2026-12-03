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
