use serde::{Deserialize, Serialize};

use crate::i18n::{Locale, TextKey, t};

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
    Debug,
    Messages,
    Calls,
    Photos,
    PhoneFiles,
    PhoneScreen,
    PhoneApps,
}

impl ToggleableModule {
    pub const ALL: [Self; 22] = [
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
        Self::Debug,
        Self::Messages,
        Self::Calls,
        Self::Photos,
        Self::PhoneFiles,
        Self::PhoneScreen,
        Self::PhoneApps,
    ];

    #[must_use]
    pub const fn is_phone_scoped(self) -> bool {
        matches!(
            self,
            Self::Messages
                | Self::Calls
                | Self::Photos
                | Self::PhoneFiles
                | Self::PhoneScreen
                | Self::PhoneApps
        )
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        self.localized_label(Locale::En)
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        self.localized_description(Locale::En)
    }

    #[must_use]
    pub const fn localized_label(self, locale: Locale) -> &'static str {
        t(
            locale,
            match self {
                Self::Mouse => TextKey::NavMouse,
                Self::Keyboard => TextKey::NavKeyboard,
                Self::Remote => TextKey::NavRemote,
                Self::Activity => TextKey::NavActivity,
                Self::Clipboard => TextKey::NavClipboard,
                Self::Notifications => TextKey::NavNotifications,
                Self::Files => TextKey::NavFiles,
                Self::Drop => TextKey::NavDrop,
                Self::Mirroring => TextKey::NavMirroring,
                Self::ShareScreen => TextKey::NavShareScreen,
                Self::Apps => TextKey::NavApps,
                Self::Mount => TextKey::NavMount,
                Self::Audio => TextKey::NavAudio,
                Self::CameraController => TextKey::NavCameraController,
                Self::Terminal => TextKey::NavTerminal,
                Self::Debug => TextKey::NavDebug,
                Self::Messages => TextKey::NavMessages,
                Self::Calls => TextKey::NavCalls,
                Self::Photos => TextKey::NavPhotos,
                Self::PhoneFiles => TextKey::NavPhoneFiles,
                Self::PhoneScreen => TextKey::NavPhoneScreen,
                Self::PhoneApps => TextKey::NavPhoneApps,
            },
        )
    }

    #[must_use]
    pub const fn localized_description(self, locale: Locale) -> &'static str {
        t(
            locale,
            match self {
                Self::Mouse => TextKey::ModDescMouse,
                Self::Keyboard => TextKey::ModDescKeyboard,
                Self::Remote => TextKey::ModDescRemote,
                Self::Activity => TextKey::ModDescActivity,
                Self::Clipboard => TextKey::ModDescClipboard,
                Self::Notifications => TextKey::ModDescNotifications,
                Self::Files => TextKey::ModDescFiles,
                Self::Drop => TextKey::ModDescDrop,
                Self::Mirroring => TextKey::ModDescMirroring,
                Self::ShareScreen => TextKey::ModDescShareScreen,
                Self::Apps => TextKey::ModDescApps,
                Self::Mount => TextKey::ModDescMount,
                Self::Audio => TextKey::ModDescAudio,
                Self::CameraController => TextKey::ModDescCameraController,
                Self::Terminal => TextKey::ModDescTerminal,
                Self::Debug => TextKey::ModDescDebug,
                Self::Messages => TextKey::ModDescMessages,
                Self::Calls => TextKey::ModDescCalls,
                Self::Photos => TextKey::ModDescPhotos,
                Self::PhoneFiles => TextKey::ModDescPhoneFiles,
                Self::PhoneScreen => TextKey::ModDescPhoneScreen,
                Self::PhoneApps => TextKey::ModDescPhoneApps,
            },
        )
    }
}
