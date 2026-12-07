pub mod app_windows;
pub mod audio_media;
pub mod battery_power;
pub mod biometric_os;
pub mod camera_gamepad;
pub mod clipboard;
pub mod display_kvm;
pub mod error;
pub mod ipa_signer;
pub mod keystore;
pub mod logging;
pub mod mount_fs;
pub mod os_open;
pub mod persistent_clipboard;
pub mod pty_terminal;
pub mod rezume_os;
pub mod screen_capture;
pub mod shared_root;
pub mod shell_hooks;
pub mod single_instance;
pub mod ssh_config;
pub mod stylus;
pub mod theme;
pub mod trash_ops;
pub mod tray_notify;
pub mod updater;
pub mod video_codec;
pub mod virtual_display;
pub mod win_mac_drivers;

use std::path::PathBuf;

#[must_use]
pub fn project_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("org", "konnext", "Konnext")
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub async fn pick_files() -> Vec<PathBuf> {
    rfd::AsyncFileDialog::new()
        .pick_files()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.path().to_path_buf())
        .collect()
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
#[allow(clippy::unused_async)]
pub async fn pick_files() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub async fn pick_folder() -> Option<PathBuf> {
    rfd::AsyncFileDialog::new()
        .pick_folder()
        .await
        .map(|h| h.path().to_path_buf())
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
#[allow(clippy::unused_async)]
pub async fn pick_folder() -> Option<PathBuf> {
    None
}
