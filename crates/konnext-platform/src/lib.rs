pub mod app_windows;
pub mod audio_media;
pub mod camera_gamepad;
pub mod clipboard;
pub mod display_kvm;
pub mod error;
pub mod keystore;
pub mod logging;
pub mod mount_fs;
pub mod os_open;
pub mod pty_terminal;
pub mod screen_capture;
pub mod shared_root;
pub mod single_instance;
pub mod stylus;
pub mod theme;
pub mod trash_ops;
pub mod tray_notify;
pub mod updater;
pub mod video_codec;
pub mod virtual_display;

use std::path::PathBuf;

#[must_use]
pub fn project_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("org", "konnext", "Konnext")
}

pub async fn pick_files() -> Vec<PathBuf> {
    rfd::AsyncFileDialog::new()
        .pick_files()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.path().to_path_buf())
        .collect()
}

pub async fn pick_folder() -> Option<PathBuf> {
    rfd::AsyncFileDialog::new()
        .pick_folder()
        .await
        .map(|h| h.path().to_path_buf())
}
