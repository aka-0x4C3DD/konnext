use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ProtoError;
use crate::message::DEFAULT_AUTO_ACCEPT_CAP_BYTES;
use crate::screen::{MAX_DISPLAY_DIMENSION, MAX_NAME_BYTES, MAX_TITLE_BYTES, check, unit};

pub const MAX_SMS_THREADS_PER_PAGE: usize = 64;
pub const MAX_SMS_MESSAGES_PER_PAGE: usize = 32;
pub const MAX_SMS_BODY_BYTES: usize = 4_096;
pub const MAX_PHONE_ADDRESS_BYTES: usize = 64;
pub const MAX_THREAD_ID_BYTES: usize = 128;
pub const MAX_PACKAGE_NAME_BYTES: usize = 128;
pub const MAX_NOTIF_KEY_BYTES: usize = 256;
pub const MAX_CALL_LOG_ENTRIES: usize = 64;
pub const MAX_PHOTO_GALLERY_ITEMS: usize = 64;
pub const MAX_PHOTO_BACKUP_ITEMS: usize = 128;
pub const MAX_PHOTO_THUMBNAIL_BYTES: usize = 64 * 1024;
pub const MAX_PHONE_APPS: usize = 256;
pub const MAX_PHONENET_DATA_BYTES: usize = 64 * 1024;
pub const MAX_PHONENET_HOST_BYTES: usize = 253;
pub const MAX_PHONENET_TUNNELS: u16 = 1024;
pub const MAX_ISO_LAYOUT_BYTES: usize = 16;

fn bounded_no_nul(s: &str, max: usize, allow_empty: bool) -> bool {
    (allow_empty || !s.is_empty()) && s.len() <= max && !s.contains('\0')
}

fn bounded_no_ctrl(s: &str, max: usize, allow_empty: bool) -> bool {
    (allow_empty || !s.is_empty()) && s.len() <= max && !s.chars().any(char::is_control)
}

pub(crate) fn valid_package_name(pkg: &str) -> bool {
    !pkg.is_empty()
        && pkg.len() <= MAX_PACKAGE_NAME_BYTES
        && pkg.contains('.')
        && !pkg.starts_with('.')
        && !pkg.ends_with('.')
        && !pkg.contains("..")
        && pkg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
}

fn valid_safe_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0', ':'])
        && !name.chars().any(char::is_control)
}

fn valid_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > MAX_PHONENET_HOST_BYTES
        || host.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !ip.is_unspecified() && !ip.is_multicast();
    }
    !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MobileApkFlavor {
    #[default]
    Standard,
    Full,
    Tv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[expect(clippy::struct_excessive_bools)]
pub struct MobilePeerProfile {
    pub flavor: MobileApkFlavor,
    pub battery_percent: u8,
    pub charging: bool,
    pub cellular_active: bool,
    pub wifi_ssid_present: bool,
    pub phone_to_phone_ready: bool,
}

impl MobilePeerProfile {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.battery_percent <= 100,
            "mobile peer battery_percent exceeds 100",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsThreadSummary {
    pub thread_id: String,
    pub contact_name: String,
    pub address: String,
    pub snippet: String,
    pub timestamp_ms: u64,
    pub unread_count: u32,
}

impl SmsThreadSummary {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.thread_id, MAX_THREAD_ID_BYTES, false)
                && bounded_no_nul(&self.contact_name, MAX_NAME_BYTES, true)
                && bounded_no_ctrl(&self.address, MAX_PHONE_ADDRESS_BYTES, false)
                && bounded_no_nul(&self.snippet, MAX_TITLE_BYTES, true),
            "SMS thread summary invalid or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmsMessageEntry {
    pub message_id: String,
    pub thread_id: String,
    pub sender: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub outgoing: bool,
    pub is_mms: bool,
}

impl SmsMessageEntry {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.message_id, MAX_THREAD_ID_BYTES, false)
                && bounded_no_nul(&self.thread_id, MAX_THREAD_ID_BYTES, false)
                && bounded_no_ctrl(&self.sender, MAX_PHONE_ADDRESS_BYTES, false)
                && bounded_no_nul(&self.body, MAX_SMS_BODY_BYTES, true),
            "SMS message entry invalid or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendSmsCommand {
    pub request_id: Uuid,
    pub thread_id: Option<String>,
    pub recipient: String,
    pub body: String,
}

impl SendSmsCommand {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.thread_id
                .as_deref()
                .is_none_or(|t| bounded_no_nul(t, MAX_THREAD_ID_BYTES, false))
                && bounded_no_ctrl(&self.recipient, MAX_PHONE_ADDRESS_BYTES, false)
                && bounded_no_nul(&self.body, MAX_SMS_BODY_BYTES, false),
            "SendSmsCommand invalid or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagingAppReply {
    pub package_name: String,
    pub notification_key: String,
    pub reply_text: String,
}

impl MessagingAppReply {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_package_name(&self.package_name)
                && bounded_no_nul(&self.notification_key, MAX_NOTIF_KEY_BYTES, false)
                && bounded_no_nul(&self.reply_text, MAX_SMS_BODY_BYTES, false),
            "MessagingAppReply invalid package, key, or reply text",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallDirection {
    Incoming,
    Outgoing,
    Missed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLogEntry {
    pub call_id: String,
    pub number: String,
    pub display_name: String,
    pub direction: CallDirection,
    pub timestamp_ms: u64,
    pub duration_secs: u32,
}

impl CallLogEntry {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.call_id, MAX_THREAD_ID_BYTES, false)
                && bounded_no_ctrl(&self.number, MAX_PHONE_ADDRESS_BYTES, false)
                && bounded_no_nul(&self.display_name, MAX_NAME_BYTES, true),
            "CallLogEntry invalid or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CallState {
    #[default]
    Idle,
    Ringing,
    Active,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallStateEvent {
    pub call_id: String,
    pub state: CallState,
    pub number: String,
    pub display_name: String,
    pub bluetooth_hfp_active: bool,
    pub auto_pause_media: bool,
    pub timestamp_ms: u64,
}

impl CallStateEvent {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.call_id, MAX_THREAD_ID_BYTES, false)
                && bounded_no_ctrl(&self.number, MAX_PHONE_ADDRESS_BYTES, true)
                && bounded_no_nul(&self.display_name, MAX_NAME_BYTES, true),
            "CallStateEvent invalid or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallActionCommand {
    Dial { number: String },
    Answer { call_id: String },
    Hangup { call_id: String },
    Reject { call_id: String },
    SetBluetoothHfp(bool),
}

impl CallActionCommand {
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Dial { number } => check(
                !number.is_empty()
                    && number.len() <= MAX_PHONE_ADDRESS_BYTES
                    && number.chars().all(|c| {
                        c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')' | '*' | '#')
                    }),
                "CallActionCommand::Dial number contains disallowed characters or exceeds bounds",
            ),
            Self::Answer { call_id } | Self::Hangup { call_id } | Self::Reject { call_id } => {
                check(
                    bounded_no_nul(call_id, MAX_THREAD_ID_BYTES, false),
                    "CallActionCommand call_id invalid or exceeds bounds",
                )
            }
            Self::SetBluetoothHfp(_) => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoItemMeta {
    pub id: String,
    pub album: String,
    pub filename: String,
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: u64,
    pub size: u64,
    pub blake3_hash: [u8; 32],
}

impl PhotoItemMeta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.id, MAX_NAME_BYTES, false)
                && bounded_no_nul(&self.album, MAX_NAME_BYTES, false)
                && valid_safe_filename(&self.filename)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.width)
                && (1..=MAX_DISPLAY_DIMENSION).contains(&self.height),
            "PhotoItemMeta filename unsafe or dimensions/metadata out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoGalleryPage {
    pub album: Option<String>,
    pub page: u32,
    pub has_more: bool,
    pub items: Vec<PhotoItemMeta>,
}

impl PhotoGalleryPage {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.album
                .as_deref()
                .is_none_or(|a| bounded_no_nul(a, MAX_NAME_BYTES, false))
                && self.items.len() <= MAX_PHOTO_GALLERY_ITEMS,
            "PhotoGalleryPage album invalid or too many items",
        )?;
        self.items.iter().try_for_each(PhotoItemMeta::validate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoThumbnailChunk {
    pub photo_id: String,
    pub width: u32,
    pub height: u32,
    pub chunk_index: u16,
    pub total_chunks: u16,
    pub data: Vec<u8>,
    pub blake3_hash: [u8; 32],
}

impl PhotoThumbnailChunk {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.photo_id, MAX_NAME_BYTES, false)
                && (1..=4_096).contains(&self.width)
                && (1..=4_096).contains(&self.height)
                && self.total_chunks > 0
                && self.chunk_index < self.total_chunks
                && !self.data.is_empty()
                && self.data.len() <= MAX_PHOTO_THUMBNAIL_BYTES,
            "PhotoThumbnailChunk out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoBackupManifest {
    pub album: String,
    pub part: u32,
    pub last: bool,
    pub items: Vec<PhotoItemMeta>,
}

impl PhotoBackupManifest {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.album, MAX_NAME_BYTES, false)
                && self.items.len() <= MAX_PHOTO_BACKUP_ITEMS,
            "PhotoBackupManifest album invalid or too many items",
        )?;
        self.items.iter().try_for_each(PhotoItemMeta::validate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoBackupDeltaRequest {
    pub album: String,
    pub missing_photo_ids: Vec<String>,
    pub transfer_id: Uuid,
}

impl PhotoBackupDeltaRequest {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            bounded_no_nul(&self.album, MAX_NAME_BYTES, false)
                && !self.missing_photo_ids.is_empty()
                && self.missing_photo_ids.len() <= MAX_PHOTO_BACKUP_ITEMS
                && self
                    .missing_photo_ids
                    .iter()
                    .all(|id| bounded_no_nul(id, MAX_NAME_BYTES, false)),
            "PhotoBackupDeltaRequest empty, oversized, or invalid ids",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneStorageSummary {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub quiet_auto_mount_ready: bool,
}

impl PhoneStorageSummary {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.available_bytes <= self.total_bytes,
            "PhoneStorageSummary available_bytes exceeds total_bytes",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PhoneTouchEvent {
    Tap {
        x_norm: f32,
        y_norm: f32,
    },
    Move {
        x_norm: f32,
        y_norm: f32,
    },
    Up {
        x_norm: f32,
        y_norm: f32,
    },
    LongPress {
        x_norm: f32,
        y_norm: f32,
    },
    PinchZoom {
        center_x_norm: f32,
        center_y_norm: f32,
        scale: f32,
        velocity: f32,
    },
}

impl PhoneTouchEvent {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let ok = match *self {
            Self::Tap { x_norm, y_norm }
            | Self::Move { x_norm, y_norm }
            | Self::Up { x_norm, y_norm }
            | Self::LongPress { x_norm, y_norm } => unit(x_norm) && unit(y_norm),
            Self::PinchZoom {
                center_x_norm,
                center_y_norm,
                scale,
                velocity,
            } => {
                unit(center_x_norm)
                    && unit(center_y_norm)
                    && scale.is_finite()
                    && (0.05..=20.0).contains(&scale)
                    && velocity.is_finite()
                    && (-100.0..=100.0).contains(&velocity)
            }
        };
        check(
            ok,
            "PhoneTouchEvent coordinates, scale, or velocity out of bounds",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneAppInfo {
    pub package_name: String,
    pub display_name: String,
    pub version_name: String,
    pub launchable: bool,
}

impl PhoneAppInfo {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_package_name(&self.package_name)
                && bounded_no_nul(&self.display_name, MAX_NAME_BYTES, false)
                && bounded_no_ctrl(&self.version_name, 64, false),
            "PhoneAppInfo package_name, display_name, or version_name invalid",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchPhoneAppCommand {
    pub package_name: String,
    pub target_display_id: Option<u32>,
}

impl LaunchPhoneAppCommand {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_package_name(&self.package_name),
            "LaunchPhoneAppCommand package_name invalid",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApkPushOffer {
    pub package_name: String,
    pub version_name: String,
    pub size: u64,
    pub blake3_hash: [u8; 32],
}

impl ApkPushOffer {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_package_name(&self.package_name)
                && bounded_no_ctrl(&self.version_name, 64, false)
                && self.size > 0
                && self.size <= DEFAULT_AUTO_ACCEPT_CAP_BYTES,
            "ApkPushOffer package_name, version_name, or size invalid",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessDebugPairSpec {
    pub host: String,
    pub port: u16,
    pub pairing_port: Option<u16>,
    pub service_name: String,
}

impl WirelessDebugPairSpec {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_host(&self.host)
                && self.port > 0
                && self.pairing_port.is_none_or(|p| p > 0)
                && bounded_no_ctrl(&self.service_name, MAX_NAME_BYTES, false),
            "WirelessDebugPairSpec host, ports, or service_name invalid",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PhoneNetProtocol {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneNetOpen {
    pub stream_id: Uuid,
    pub protocol: PhoneNetProtocol,
    pub target_host: String,
    pub target_port: u16,
}

impl PhoneNetOpen {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            valid_host(&self.target_host) && self.target_port > 0,
            "PhoneNetOpen target_host or target_port invalid",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneNetData {
    pub stream_id: Uuid,
    pub seq: u64,
    pub data: Vec<u8>,
}

impl PhoneNetData {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.data.is_empty() && self.data.len() <= MAX_PHONENET_DATA_BYTES,
            "PhoneNetData empty or exceeds MAX_PHONENET_DATA_BYTES",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneNetClose {
    pub stream_id: Uuid,
    pub reason: Option<String>,
}

impl PhoneNetClose {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            self.reason
                .as_deref()
                .is_none_or(|r| bounded_no_nul(r, MAX_TITLE_BYTES, true)),
            "PhoneNetClose reason invalid or exceeds bounds",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneNetStatus {
    pub active: bool,
    pub cellular_connected: bool,
    pub active_tunnels: u16,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
}

impl PhoneNetStatus {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            (self.active || self.active_tunnels == 0)
                && self.active_tunnels <= MAX_PHONENET_TUNNELS,
            "PhoneNetStatus active_tunnels invalid or exceeds cap",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbKeyboardHidEvent {
    pub hid_usage: u16,
    pub modifiers: u8,
    pub pressed: bool,
    pub iso_layout: String,
}

impl UsbKeyboardHidEvent {
    pub fn validate(&self) -> Result<(), ProtoError> {
        check(
            !self.iso_layout.is_empty()
                && self.iso_layout.len() <= MAX_ISO_LAYOUT_BYTES
                && self
                    .iso_layout
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')),
            "UsbKeyboardHidEvent iso_layout invalid or exceeds bounds",
        )
    }
}
