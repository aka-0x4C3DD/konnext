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
