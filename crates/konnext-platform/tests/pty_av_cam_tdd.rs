//! Real PTY, Audio/MPRIS, and Camera/Gamepad platform tests (Tiers 1, 2, 3, and 4).

#[path = "pty_av_cam_tdd/audio_media.rs"]
mod audio_media;
#[path = "pty_av_cam_tdd/camera_gamepad.rs"]
mod camera_gamepad;

use std::time::{Duration, Instant};

use konnext_platform::pty_terminal::{PtyEvent, PtyProgram, PtySession};
#[cfg(unix)]
use konnext_proto::terminal::MAX_PTY_CHUNK_BYTES;
use tokio::sync::mpsc::Receiver;

const WAIT: Duration = Duration::from_secs(30);

/// Collect output until `pred` matches; panics with the transcript on timeout.
async fn read_until_pred(
    rx: &mut Receiver<PtyEvent>,
    desc: &str,
    mut pred: impl FnMut(&str) -> bool,
) -> String {
    let deadline = Instant::now() + WAIT;
    let mut seen = String::new();
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            Ok(Some(PtyEvent::Output(bytes))) => {
                seen.push_str(&String::from_utf8_lossy(&bytes));
                if pred(&seen) {
                    return seen;
                }
            }
            Ok(Some(PtyEvent::Exited(code))) => panic!("shell exited {code:?} early: {seen:?}"),
            Ok(None) => panic!("event stream closed: {seen:?}"),
            Err(_) => {}
        }
    }
    panic!("timed out waiting for {desc:?}; saw {seen:?}");
}

async fn read_until(rx: &mut Receiver<PtyEvent>, needle: &str) -> String {
    read_until_pred(rx, needle, |s| s.contains(needle)).await
}

/// Drain trailing prompt output until the child is briefly idle.
async fn settle_prompt(rx: &mut Receiver<PtyEvent>) {
    let cap = Instant::now() + Duration::from_secs(2);
    while Instant::now() < cap {
        match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            Ok(Some(PtyEvent::Output(_))) => {}
            Ok(Some(PtyEvent::Exited(code))) => panic!("shell exited {code:?} early"),
            Ok(None) => panic!("event stream closed early"),
            Err(_) => break,
        }
    }
}

async fn wait_exit(rx: &mut Receiver<PtyEvent>) -> (Option<i32>, usize, usize) {
    let (mut total, mut biggest) = (0, 0);
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            Ok(Some(PtyEvent::Output(b))) => {
                total += b.len();
                biggest = biggest.max(b.len());
            }
            Ok(Some(PtyEvent::Exited(code))) => return (code, total, biggest),
            Ok(None) => panic!("stream closed before Exited"),
            Err(_) => {}
        }
    }
    panic!("child did not exit in time");
}

/// The typed command line is echoed by the tty, so the marker is assembled by the shell
/// (`O''K` / `O^K` is only `OK` once the shell has really executed the command).
fn echo_command() -> &'static str {
    if cfg!(windows) {
        "echo KONNEXT_PTY_O^K\r\n"
    } else {
        "echo KONNEXT_PTY_O''K\n"
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_login_shell_runs_echo_and_exits_with_status() {
    let (session, mut rx) = PtySession::spawn(&PtyProgram::LoginShell, 80, 24).unwrap();
    assert!(session.process_id().is_some());
    session.write_input(echo_command().as_bytes()).unwrap();
    // `KONNEXT_PTY_OK` can only come from execution, not from the echoed input.
    let seen = read_until(&mut rx, "KONNEXT_PTY_OK").await;
    assert!(seen.contains("KONNEXT_PTY_OK"));

    let exit = if cfg!(windows) {
        "exit 7\r\n"
    } else {
        "exit 7\n"
    };
    session.write_input(exit.as_bytes()).unwrap();
    let (code, _, _) = wait_exit(&mut rx).await;
    assert_eq!(code, Some(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn real_pty_resize_is_visible_to_the_child() {
    let (session, mut rx) = PtySession::spawn(&PtyProgram::LoginShell, 80, 24).unwrap();
    session.write_input(echo_command().as_bytes()).unwrap();
    read_until(&mut rx, "KONNEXT_PTY_OK").await;
    settle_prompt(&mut rx).await;

    session.resize(101, 33).unwrap();
    let query = if cfg!(windows) {
        "mode con\r\n"
    } else {
        "stty size\n"
    };
    session.write_input(query.as_bytes()).unwrap();
    let seen = read_until_pred(&mut rx, "resized PTY 101x33", |s| {
        if cfg!(windows) {
            let has_rows = s.split("Lines:").nth(1).is_some_and(|r| r.contains("33"));
            let has_cols = s
                .split("Columns:")
                .nth(1)
                .is_some_and(|c| c.contains("101"));
            has_rows && has_cols
        } else {
            s.contains("33 101")
        }
    })
    .await;
    assert!(seen.contains("33") && seen.contains("101"), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn out_of_range_sizes_are_rejected_before_spawning() {
    assert!(PtySession::spawn(&PtyProgram::LoginShell, 0, 24).is_err());
    assert!(PtySession::spawn(&PtyProgram::LoginShell, 80, 1001).is_err());
    assert!(PtySession::spawn(&PtyProgram::Exec(vec![]), 80, 24).is_err());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn output_is_chunked_to_the_protocol_maximum() {
    let program = PtyProgram::Exec(vec![
        "head".into(),
        "-c".into(),
        "300000".into(),
        "/dev/zero".into(),
    ]);
    let (_session, mut rx) = PtySession::spawn(&program, 80, 24).unwrap();
    let (code, total, biggest) = wait_exit(&mut rx).await;
    assert_eq!(code, Some(0));
    assert_eq!(total, 300_000);
    assert!(biggest <= MAX_PTY_CHUNK_BYTES, "chunk of {biggest} bytes");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_session_kills_and_reaps_the_child() {
    let program = PtyProgram::Exec(vec!["sleep".into(), "1000".into()]);
    let (session, mut rx) = PtySession::spawn(&program, 80, 24).unwrap();
    let pid = session.process_id().expect("child pid");
    assert!(pid > 0);
    #[cfg(target_os = "linux")]
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
    drop(session);

    let (code, _, _) = wait_exit(&mut rx).await;
    assert_eq!(code, None, "killed by signal, not a normal exit status");
    #[cfg(target_os = "linux")]
    {
        let proc_dir = std::path::PathBuf::from(format!("/proc/{pid}"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while proc_dir.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!proc_dir.exists(), "child {pid} still present (zombie?)");
    }
}
