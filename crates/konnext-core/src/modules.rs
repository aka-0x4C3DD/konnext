use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ToggleableModule {
    Mouse,
    Keyboard,
    Remote,
    Activity,
    Clipboard,
    Notifications,
    Files,
    Drop,
    Mirroring,
    ShareScreen,
    Apps,
    Mount,
    Audio,
    CameraController,
    Terminal,
}

impl ToggleableModule {
    pub const ALL: [Self; 15] = [
        Self::Mouse,
        Self::Keyboard,
        Self::Remote,
        Self::Activity,
        Self::Clipboard,
        Self::Notifications,
        Self::Files,
        Self::Drop,
        Self::Mirroring,
        Self::ShareScreen,
        Self::Apps,
        Self::Mount,
        Self::Audio,
        Self::CameraController,
        Self::Terminal,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mouse => "Mouse",
            Self::Keyboard => "Keyboard",
            Self::Remote => "Remote",
            Self::Activity => "Activity",
            Self::Clipboard => "Clipboard",
            Self::Notifications => "Notifications",
            Self::Files => "File Sharing",
            Self::Drop => "Drop",
            Self::Mirroring => "Mirroring",
            Self::ShareScreen => "Share screen",
            Self::Apps => "Apps",
            Self::Mount => "Mount",
            Self::Audio => "Audio",
            Self::CameraController => "Camera & Controller",
            Self::Terminal => "Terminal",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Mouse => "2D monitor map, screen-edge crossing, and cursor portals.",
            Self::Keyboard => "Cross-OS modifier remapping, hotkeys, and stuck-key guard.",
            Self::Remote => "Virtual trackpad, click buttons, and presentation D-pad.",
            Self::Activity => "Unified chronological timeline of cross-device events.",
            Self::Clipboard => "Automatic clipboard sync with password-manager guard.",
            Self::Notifications => "Mirrored notifications, quiet hours, and 2FA OTP extraction.",
            Self::Files => "File Shelf staging and BLAKE3-verified parallel transfers.",
            Self::Drop => "Persistent multi-device scratchpad for notes and quick files.",
            Self::Mirroring => "View a peer's screen with laser pointer and pen annotations.",
            Self::ShareScreen => "Share a monitor or window and add virtual displays.",
            Self::Apps => "Browse peer windows and move them across monitors.",
            Self::Mount => "Mount a peer's shared folder over WebDAV, SFTP, or FUSE.",
            Self::Audio => "Stream system audio, per-app mixer, and media controls.",
            Self::CameraController => "Use a peer's camera as a webcam and forward gamepads.",
            Self::Terminal => "Opt-in remote shell with host approval and resource limits.",
        }
    }
}
