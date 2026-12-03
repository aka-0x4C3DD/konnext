//! Tier 4 (`tier-hil`): physical hardware in the loop. A cloud VM has none of it, so
//! every check fails loudly with `BLOCKED/NOT EXECUTED: physical <x> missing`.
#![cfg(all(target_os = "linux", feature = "tier-hil"))]

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
};

use common::{V4L2_CAP_VIDEO_CAPTURE, blocked, video_devices};

const VIRTUAL_DRIVERS: &[&str] = &[
    "v4l2 loopback",
    "vivid",
    "vkms",
    "virtio_gpu",
    "hyperv_drm",
    "bochs-drm",
    "bochs",
    "qxl",
    "vmwgfx",
    "cirrus",
    "simpledrm",
    "snd_dummy",
    "snd_aloop",
];

fn canonical(link: &Path) -> Option<PathBuf> {
    fs::canonicalize(link).ok()
}

fn is_physical_bus(device: &Path) -> bool {
    let path = device.to_string_lossy();
    !path.contains("/devices/virtual/") && (path.contains("/usb") || path.contains("/pci"))
}

fn driver_of(device_link: &Path) -> String {
    canonical(&device_link.join("driver"))
        .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

#[test]
fn physical_camera_present() {
    let found = video_devices().into_iter().find(|cam| {
        let name = cam.node.file_name().unwrap_or_default().to_string_lossy();
        let sys = Path::new("/sys/class/video4linux")
            .join(&*name)
            .join("device");
        let real = canonical(&sys).is_some_and(|d| is_physical_bus(&d));
        let virtual_driver = VIRTUAL_DRIVERS
            .iter()
            .any(|v| cam.driver.to_lowercase().contains(v));
        real && !virtual_driver && cam.device_caps & V4L2_CAP_VIDEO_CAPTURE != 0
    });
    let Some(cam) = found else {
        blocked("physical camera missing (no USB/PCI-backed V4L2 capture node)");
    };
    assert!(
        !cam.card.is_empty(),
        "camera {} has no card name",
        cam.node.display()
    );
}

#[test]
fn physical_audio_device_present() {
    let cards =
        fs::read_dir("/sys/class/sound").map_or_default(|d| d.flatten().collect::<Vec<_>>());
    let real = cards.iter().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            return false;
        }
        let device = entry.path().join("device");
        let driver = driver_of(&device);
        let pcm = fs::read_dir(format!("/proc/asound/{name}")).is_ok_and(|d| {
            d.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("pcm"))
        });
        canonical(&device).is_some_and(|d| is_physical_bus(&d))
            && !VIRTUAL_DRIVERS.iter().any(|v| driver.contains(v))
            && pcm
    });
    if !real {
        blocked("physical audio device missing (no PCI/USB ALSA card with PCM streams)");
    }
}

#[test]
fn physical_monitor_connected() {
    const PHYSICAL: &[&str] = &["eDP", "DP", "HDMI", "DVI", "LVDS", "VGA", "DSI", "TV"];
    let connectors =
        fs::read_dir("/sys/class/drm").map_or_default(|d| d.flatten().collect::<Vec<_>>());
    let connected = connectors.iter().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((card, kind)) = name.split_once('-') else {
            return false;
        };
        if !card.starts_with("card") || !PHYSICAL.iter().any(|p| kind.starts_with(p)) {
            return false;
        }
        let status = fs::read_to_string(entry.path().join("status")).unwrap_or_default();
        let gpu = Path::new("/sys/class/drm").join(card).join("device");
        status.trim() == "connected"
            && canonical(&gpu).is_some_and(|d| is_physical_bus(&d))
            && !VIRTUAL_DRIVERS.iter().any(|v| driver_of(&gpu).contains(v))
    });
    if !connected {
        blocked(
            "physical monitor missing (no connected eDP/DP/HDMI/... DRM connector on a real GPU)",
        );
    }
}
