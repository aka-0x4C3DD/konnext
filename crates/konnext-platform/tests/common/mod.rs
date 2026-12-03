//! Helpers shared by the tier test binaries (real kernel / sysfs queries only).
#![cfg(target_os = "linux")]
#![allow(dead_code)]

use std::{
    fs::OpenOptions,
    os::fd::AsRawFd as _,
    path::{Path, PathBuf},
};

pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
pub const V4L2_CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
const VIDIOC_QUERYCAP: libc::Ioctl = 0x8068_5600;

/// Fails the running test loudly: a tier test never skips a missing capability.
pub fn blocked(what: &str) -> ! {
    panic!("BLOCKED/NOT EXECUTED: {what}");
}

/// Mirror of the kernel's `struct v4l2_capability` (104 bytes).
#[repr(C)]
#[derive(Default)]
struct V4l2Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

pub struct VideoCaps {
    pub node: PathBuf,
    pub driver: String,
    pub card: String,
    pub capabilities: u32,
    pub device_caps: u32,
}

fn c_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Real `VIDIOC_QUERYCAP` against a V4L2 device node.
pub fn query_caps(node: &Path) -> std::io::Result<VideoCaps> {
    let file = OpenOptions::new().read(true).write(true).open(node)?;
    let mut cap = V4l2Capability::default();
    // SAFETY: `cap` is a live, correctly sized `v4l2_capability` and the fd is open
    // for the duration of the call.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QUERYCAP, &raw mut cap) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(VideoCaps {
        node: node.to_path_buf(),
        driver: c_str(&cap.driver),
        card: c_str(&cap.card),
        capabilities: cap.capabilities,
        device_caps: cap.device_caps,
    })
}

/// Every `/dev/video*` node that answers `VIDIOC_QUERYCAP`.
pub fn video_devices() -> Vec<VideoCaps> {
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return Vec::new();
    };
    let mut nodes: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("video"))
        })
        .collect();
    nodes.sort();
    nodes.iter().filter_map(|n| query_caps(n).ok()).collect()
}
