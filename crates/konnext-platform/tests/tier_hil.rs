//! Tier 4 (`tier-hil`): physical hardware & live signed virtual driver gate.
//! A cloud VM has none of it, so every missing device or driver fails loudly
//! with `BLOCKED/NOT EXECUTED: ...` and NEVER silently passes.
#![cfg(feature = "tier-hil")]

#[cfg(not(target_os = "linux"))]
fn hil_blocked(what: &str) -> ! {
    panic!("BLOCKED/NOT EXECUTED: {what}");
}

#[cfg(target_os = "linux")]
mod common;

#[cfg(target_os = "linux")]
mod linux_hil {
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use super::common::{V4L2_CAP_VIDEO_CAPTURE, blocked, video_devices};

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
        "hci_vhci",
        "vhci",
        "mac80211_hwsim",
    ];

    fn canonical(link: &Path) -> Option<PathBuf> {
        fs::canonicalize(link).ok()
    }

    fn is_physical_bus(device: &Path) -> bool {
        let path = device.to_string_lossy();
        !path.contains("/devices/virtual/")
            && (path.contains("/usb")
                || path.contains("/pci")
                || path.contains("/sdio")
                || path.contains("/mmc"))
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
        assert_ne!(
            cam.card,
            "",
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

    #[test]
    fn physical_bluetooth_radio_present() {
        let hcis = fs::read_dir("/sys/class/bluetooth")
            .map_or_default(|d| d.flatten().collect::<Vec<_>>());
        let real = hcis.iter().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("hci") {
                return false;
            }
            let device = entry.path().join("device");
            let driver = driver_of(&device);
            canonical(&device).is_some_and(|d| is_physical_bus(&d))
                && !VIRTUAL_DRIVERS.iter().any(|v| driver.contains(v))
        });
        if !real {
            blocked("physical Bluetooth radio missing (no hardware HCI controller)");
        }
    }

    #[test]
    fn physical_wifi_direct_radio_present() {
        let phys = fs::read_dir("/sys/class/ieee80211")
            .map_or_default(|d| d.flatten().collect::<Vec<_>>());
        let real = phys.iter().any(|entry| {
            let device = entry.path().join("device");
            let driver = driver_of(&device);
            canonical(&device).is_some_and(|d| is_physical_bus(&d))
                && !VIRTUAL_DRIVERS.iter().any(|v| driver.contains(v))
        });
        if !real {
            blocked(
                "physical Wi-Fi / Wi-Fi Direct radio missing (no real PCI/USB/SDIO ieee80211 device)",
            );
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_hil {
    use std::mem;
    use std::ptr;

    use konnext_platform::win_mac_drivers::{
        enumerate_system_cameras, probe_vigembus, probe_windows_idd, probe_windows_virtual_camera,
    };
    use windows::Win32::Devices::Bluetooth::{
        BLUETOOTH_FIND_RADIO_PARAMS, BluetoothFindFirstRadio, BluetoothFindRadioClose,
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::NetworkManagement::WiFi::{
        WLAN_INTERFACE_INFO_LIST, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
        WlanOpenHandle,
    };

    use super::hil_blocked;

    #[test]
    fn windows_vigembus_driver_live_probe() {
        let probe = probe_vigembus();
        if !probe.installed {
            hil_blocked(&format!(
                "signed Windows ViGEmBus driver missing: {}",
                probe.detail
            ));
        }
    }

    #[test]
    fn windows_idd_virtual_display_driver_live_probe() {
        let probe = probe_windows_idd();
        if !probe.installed {
            hil_blocked(&format!(
                "signed Windows IDD virtual display driver missing: {}",
                probe.detail
            ));
        }
    }

    #[test]
    fn windows_virtual_camera_and_physical_camera_live_probe() {
        let vcam = probe_windows_virtual_camera();
        if !vcam.installed {
            hil_blocked(&format!(
                "Windows MediaFoundation virtual camera unavailable: {}",
                vcam.detail
            ));
        }
        match enumerate_system_cameras() {
            Ok(cams) if !cams.is_empty() => {}
            Ok(_) => {
                hil_blocked(
                    "no physical/MediaFoundation camera device present on Windows HIL runner",
                );
            }
            Err(err) => {
                hil_blocked(&format!(
                    "Windows MediaFoundation camera enumeration failed: {err}"
                ));
            }
        }
    }

    #[test]
    fn windows_physical_bluetooth_radio_present() {
        let params = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: u32::try_from(mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>()).unwrap_or(4),
        };
        let mut radio = HANDLE::default();
        // SAFETY: `params.dwSize` is initialized and `radio` is a valid out HANDLE.
        let found = unsafe { BluetoothFindFirstRadio(&raw const params, &raw mut radio) };
        match found {
            Ok(find_handle) => {
                if !radio.is_invalid() {
                    // SAFETY: Valid HANDLE returned by `BluetoothFindFirstRadio`.
                    let _ = unsafe { CloseHandle(radio) };
                }
                // SAFETY: Valid HBLUETOOTH_RADIO_FIND returned by `BluetoothFindFirstRadio`.
                let _ = unsafe { BluetoothFindRadioClose(find_handle) };
            }
            Err(_) => {
                hil_blocked("physical Bluetooth radio missing on Windows HIL runner");
            }
        }
    }

    #[test]
    fn windows_physical_wifi_direct_radio_present() {
        let mut negotiated_version = 0_u32;
        let mut client_handle = HANDLE::default();
        // SAFETY: Standard WlanOpenHandle parameters (`dwClientVersion = 2`).
        let status =
            unsafe { WlanOpenHandle(2, None, &raw mut negotiated_version, &raw mut client_handle) };
        if status != 0 || client_handle.is_invalid() {
            hil_blocked(
                "physical Wi-Fi / Wi-Fi Direct radio missing (WLAN AutoConfig unavailable)",
            );
        }

        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = ptr::null_mut();
        // SAFETY: `client_handle` was opened by `WlanOpenHandle` above.
        let enum_status = unsafe { WlanEnumInterfaces(client_handle, None, &raw mut list_ptr) };
        let count = if enum_status == 0 && !list_ptr.is_null() {
            // SAFETY: `WlanEnumInterfaces` guarantees `list_ptr` points to a valid header.
            unsafe { (*list_ptr).dwNumberOfItems }
        } else {
            0
        };
        if !list_ptr.is_null() {
            // SAFETY: Allocated by `WlanEnumInterfaces`.
            unsafe { WlanFreeMemory(list_ptr.cast()) };
        }
        // SAFETY: Valid handle opened by `WlanOpenHandle`.
        let _ = unsafe { WlanCloseHandle(client_handle, None) };

        if count == 0 {
            hil_blocked("physical Wi-Fi / Wi-Fi Direct radio missing (zero WLAN interfaces)");
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_hil {
    use std::process::Command;

    use konnext_platform::win_mac_drivers::{
        enumerate_system_cameras, probe_macos_cg_virtual_display, probe_macos_cmio_camera,
    };

    use super::hil_blocked;

    #[test]
    fn macos_cg_virtual_display_live_probe() {
        let probe = probe_macos_cg_virtual_display();
        if !probe.installed {
            hil_blocked(&format!(
                "macOS CGVirtualDisplay runtime unavailable: {}",
                probe.detail
            ));
        }
    }

    #[test]
    fn macos_cmio_virtual_camera_and_physical_camera_live_probe() {
        let probe = probe_macos_cmio_camera();
        if !probe.installed {
            hil_blocked(&format!(
                "macOS CMIOExtension / AVFoundation camera extension missing: {}",
                probe.detail
            ));
        }
        match enumerate_system_cameras() {
            Ok(cams) if !cams.is_empty() => {}
            Ok(_) => {
                hil_blocked("physical camera missing on macOS HIL runner");
            }
            Err(err) => {
                hil_blocked(&format!(
                    "macOS AVFoundation camera enumeration failed: {err}"
                ));
            }
        }
    }

    #[test]
    fn macos_physical_bluetooth_and_wifi_radios_present() {
        let bt = Command::new("system_profiler")
            .args(["SPBluetoothDataType"])
            .output();
        let bt_ok = bt
            .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("Address:"))
            .unwrap_or(false);
        if !bt_ok {
            hil_blocked("physical Bluetooth radio missing on macOS HIL runner");
        }

        let wifi = Command::new("system_profiler")
            .args(["SPAirPortDataType"])
            .output();
        let wifi_ok = wifi
            .map(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                o.status.success() && text.contains("Interfaces:") && text.contains("PHY Mode")
            })
            .unwrap_or(false);
        if !wifi_ok {
            hil_blocked("physical Wi-Fi / AWDL radio missing on macOS HIL runner");
        }
    }
}
