use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::BuildHasher;
use std::time::{SystemTime, UNIX_EPOCH};

use konnext_proto::identity::CertFingerprint;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppRuleMode {
    #[default]
    Show,
    Quiet,
    Hide,
}

impl AppRuleMode {
    pub const ALL: [Self; 3] = [Self::Show, Self::Quiet, Self::Hide];
}

impl std::fmt::Display for AppRuleMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Show => "Show Popup",
            Self::Quiet => "Quiet (Feed Only)",
            Self::Hide => "Hide",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifDelivery {
    ShowPopup,
    QuietFeedOnly,
    DropHidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub enabled: bool,
    pub start_minute: u16,
    pub end_minute: u16,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start_minute: 22 * 60,
            end_minute: 7 * 60,
        }
    }
}

impl QuietHours {
    #[must_use]
    pub const fn is_quiet_at(self, minute_of_day: u16) -> bool {
        if !self.enabled {
            return false;
        }
        if self.start_minute <= self.end_minute {
            minute_of_day >= self.start_minute && minute_of_day < self.end_minute
        } else {
            minute_of_day >= self.start_minute || minute_of_day < self.end_minute
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationProgress {
    pub title: String,
    pub percent: Option<u8>,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirroredNotification {
    pub id: Uuid,
    pub from_peer: CertFingerprint,
    pub from_device: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub otp: Option<String>,
    pub timestamp_ms: u64,
    pub quiet: bool,
    pub actions: Vec<NotificationAction>,
    pub supports_inline_reply: bool,
    pub progress: Option<NotificationProgress>,
    pub last_reply: Option<String>,
}

#[must_use]
pub fn evaluate_notification<S: BuildHasher>(
    app_name: &str,
    rules: &HashMap<String, AppRuleMode, S>,
    quiet_hours: QuietHours,
    minute_of_day: u16,
) -> NotifDelivery {
    let key = app_name.trim().to_ascii_lowercase();
    let mode = rules
        .get(&key)
        .or_else(|| rules.get(app_name))
        .copied()
        .unwrap_or(AppRuleMode::Show);

    match mode {
        AppRuleMode::Hide => NotifDelivery::DropHidden,
        AppRuleMode::Quiet => NotifDelivery::QuietFeedOnly,
        AppRuleMode::Show => {
            if quiet_hours.is_quiet_at(minute_of_day) {
                NotifDelivery::QuietFeedOnly
            } else {
                NotifDelivery::ShowPopup
            }
        }
    }
}

#[must_use]
pub fn current_minute_of_day() -> u16 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    u16::try_from((secs / 60) % 1440).unwrap_or(0)
}

#[must_use]
pub fn normalize_app_key(app_name: &str) -> String {
    let _ = DefaultHasher::new();
    app_name.trim().to_ascii_lowercase()
}
