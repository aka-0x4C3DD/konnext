//! Tier 2 (`tier-privileged`): real kernel facilities that need a privileged runner.
//! Every check fails loudly with `BLOCKED/NOT EXECUTED: ...` when the host lacks it.
#![cfg(all(target_os = "linux", feature = "tier-privileged"))]

mod common;

use std::{fs::OpenOptions, process::Command};

use common::{V4L2_CAP_VIDEO_OUTPUT, blocked, video_devices};

#[test]
fn dev_fuse_opens_read_write() {
    if let Err(err) = OpenOptions::new().read(true).write(true).open("/dev/fuse") {
        blocked(&format!(
            "/dev/fuse not openable read-write ({err}); needs the fuse module and device permissions"
        ));
    }
}

#[test]
fn dev_uinput_opens_for_write() {
    if let Err(err) = OpenOptions::new().write(true).open("/dev/uinput") {
        blocked(&format!(
            "/dev/uinput not writable ({err}); needs the uinput module and device permissions"
        ));
    }
}

#[test]
fn fusermount3_is_installed_and_runs() {
    match Command::new("fusermount3").arg("--version").output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                text.to_lowercase().contains("fusermount"),
                "unexpected fusermount3 --version output: {text}"
            );
        }
        Ok(out) => blocked(&format!("fusermount3 --version exited with {}", out.status)),
        Err(err) => blocked(&format!("fusermount3 not runnable ({err}); install fuse3")),
    }
}

#[test]
fn v4l2loopback_device_supports_video_output() {
    let devices = video_devices();
    let Some(loopback) = devices
        .iter()
        .find(|d| d.driver.to_lowercase().contains("v4l2 loopback"))
    else {
        blocked(&format!(
            "no v4l2loopback device answers VIDIOC_QUERYCAP (seen: {:?}); load the module with exclusive_caps=1",
            devices
                .iter()
                .map(|d| (&d.node, &d.driver))
                .collect::<Vec<_>>()
        ));
    };
    assert!(
        loopback.capabilities & V4L2_CAP_VIDEO_OUTPUT != 0,
        "{} ({}) lacks V4L2_CAP_VIDEO_OUTPUT: capabilities={:#x}",
        loopback.node.display(),
        loopback.card,
        loopback.capabilities
    );
}
