use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::diagnostics::write_consented_redacted_bundle;
pub use crate::diagnostics::{
    DiagnosticExportError, ISSUE_NEW_PREFIX, IssueReportInput, IssueReportKind, IssueUrlError,
    MAX_ISSUE_URL_BYTES, REDACTED_BUNDLE_FILENAME, REPO_BASE_URL, build_mobile_issue_url,
    redact_mobile_diagnostics, validate_github_issue_url,
};
use crate::i18n::{MobileLocale, MobileTextKey, apply_strings_to_window, t};
use crate::qr::render_qr_slint_image;
use crate::snapshot::MobileUiError;
use crate::{
    KonnextMobileWindow, MobileAlbumItem, MobileDiagItem, MobileDropNoteItem, MobileFileItem,
    MobilePeerItem, MobileTheme,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MobileThemeStyle {
    #[default]
    Material3,
    Cupertino,
}

impl MobileThemeStyle {
    #[must_use]
    pub const fn index(self) -> i32 {
        match self {
            Self::Material3 => 0,
            Self::Cupertino => 1,
        }
    }

    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Cupertino,
            _ => Self::Material3,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MobileColorMode {
    #[default]
    System,
    Light,
    Dark,
}

impl MobileColorMode {
    #[must_use]
    pub const fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MobileTab {
    #[default]
    Overview,
    Remote,
    Files,
    Settings,
}

impl MobileTab {
    #[must_use]
    pub const fn index(self) -> i32 {
        match self {
            Self::Overview => 0,
            Self::Remote => 1,
            Self::Files => 2,
            Self::Settings => 3,
        }
    }

    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Remote,
            2 => Self::Files,
            3 => Self::Settings,
            _ => Self::Overview,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MobileFlavor {
    #[default]
    Standard,
    Full,
    Ios,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConnectionStatus {
    #[default]
    Ready,
    Discovering,
    Connected,
    Offline,
    Error,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GamepadMode {
    #[default]
    Quic,
    BluetoothHid,
}

impl GamepadMode {
    #[must_use]
    pub const fn index(self) -> i32 {
        match self {
            Self::Quic => 0,
            Self::BluetoothHid => 1,
        }
    }

    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::BluetoothHid,
            _ => Self::Quic,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UsbKeyboardLayout {
    #[default]
    Iso,
    Us,
    De,
    Uk,
    Fr,
    Jp,
}

impl UsbKeyboardLayout {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Iso => "ISO",
            Self::Us => "US",
            Self::De => "DE",
            Self::Uk => "UK",
            Self::Fr => "FR",
            Self::Jp => "JP",
        }
    }

    #[must_use]
    pub const fn index(self) -> i32 {
        match self {
            Self::Iso => 0,
            Self::Us => 1,
            Self::De => 2,
            Self::Uk => 3,
            Self::Fr => 4,
            Self::Jp => 5,
        }
    }

    #[must_use]
    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Us,
            2 => Self::De,
            3 => Self::Uk,
            4 => Self::Fr,
            5 => Self::Jp,
            _ => Self::Iso,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileTouchKind {
    Tap,
    Move,
    Up,
    LongPress,
    PinchZoom,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobileTouchEvent {
    pub kind: MobileTouchKind,
    pub x_norm: f32,
    pub y_norm: f32,
    pub scale: f32,
    pub velocity: f32,
}

impl MobileTouchEvent {
    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    #[must_use]
    pub fn to_proto(&self) -> konnext_proto::mobile::PhoneTouchEvent {
        use konnext_proto::mobile::PhoneTouchEvent;
        let x = self.x_norm.clamp(0.0, 1.0);
        let y = self.y_norm.clamp(0.0, 1.0);
        match self.kind {
            MobileTouchKind::Tap => PhoneTouchEvent::Tap {
                x_norm: x,
                y_norm: y,
            },
            MobileTouchKind::Move => PhoneTouchEvent::Move {
                x_norm: x,
                y_norm: y,
            },
            MobileTouchKind::Up => PhoneTouchEvent::Up {
                x_norm: x,
                y_norm: y,
            },
            MobileTouchKind::LongPress => PhoneTouchEvent::LongPress {
                x_norm: x,
                y_norm: y,
            },
            MobileTouchKind::PinchZoom => PhoneTouchEvent::PinchZoom {
                center_x_norm: x,
                center_y_norm: y,
                scale: self.scale.clamp(1.0, 5.0),
                velocity: self.velocity.clamp(-100.0, 100.0),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileUiConfig {
    pub theme: MobileThemeStyle,
    pub color_mode: MobileColorMode,
    pub system_dark: bool,
    pub locale: MobileLocale,
    pub flavor: MobileFlavor,
}

impl Default for MobileUiConfig {
    fn default() -> Self {
        Self {
            theme: MobileThemeStyle::Material3,
            color_mode: MobileColorMode::System,
            system_dark: false,
            locale: MobileLocale::En,
            flavor: MobileFlavor::Standard,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobilePeerSummary {
    pub id: String,
    pub name: String,
    pub os_label: String,
    pub battery_percent: u8,
    pub charging: bool,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneNetReadout {
    pub enabled: bool,
    pub cellular_connected: bool,
    pub active_tunnels: u16,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub mode_label: String,
}

impl Default for PhoneNetReadout {
    fn default() -> Self {
        Self {
            enabled: false,
            cellular_connected: true,
            active_tunnels: 0,
            rx_bytes: 0,
            tx_bytes: 0,
            mode_label: "SOCKS5 + HTTP CONNECT • Standby".to_string(),
        }
    }
}

impl PhoneNetReadout {
    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    #[must_use]
    pub fn to_proto_status(&self) -> konnext_proto::mobile::PhoneNetStatus {
        konnext_proto::mobile::PhoneNetStatus {
            active: self.enabled,
            cellular_connected: self.cellular_connected,
            active_tunnels: if self.enabled { self.active_tunnels } else { 0 },
            bytes_tx: self.tx_bytes,
            bytes_rx: self.rx_bytes,
        }
    }
}

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
#[must_use]
pub fn blake3_digest_hex(payload: &[u8]) -> String {
    format!("{}", blake3::hash(payload))
}

#[derive(Debug, Clone, PartialEq)]
pub struct TouchControlState {
    pub last_x_norm: f32,
    pub last_y_norm: f32,
    pub pinch_scale: f32,
    pub last_pinch_velocity: f32,
    pub usb_layout: UsbKeyboardLayout,
    pub gamepad_mode: GamepadMode,
    pub last_dpad_action: String,
    pub last_key_input: String,
}

impl Default for TouchControlState {
    fn default() -> Self {
        Self {
            last_x_norm: 0.5,
            last_y_norm: 0.5,
            pinch_scale: 1.0,
            last_pinch_velocity: 0.0,
            usb_layout: UsbKeyboardLayout::Iso,
            gamepad_mode: GamepadMode::Quic,
            last_dpad_action: String::new(),
            last_key_input: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTransferRow {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    pub outgoing: bool,
    pub progress_percent: u8,
    pub verified_blake3: bool,
    pub status_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumBackupState {
    pub albums: Vec<(String, u32)>,
    pub selected_albums: Vec<String>,
    pub synced_count: u32,
    pub pending_count: u32,
    pub running: bool,
}

impl Default for AlbumBackupState {
    fn default() -> Self {
        Self {
            albums: vec![("Camera".into(), 124), ("Screenshots".into(), 38)],
            selected_albums: vec!["Camera".into()],
            synced_count: 86,
            pending_count: 38,
            running: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsState {
    pub security_backend: String,
    pub biometric_locked: bool,
    pub fingerprint_short: String,
    pub raw_logs: Vec<String>,
}

impl Default for DiagnosticsState {
    fn default() -> Self {
        Self {
            security_backend: "AndroidKeyStore + BiometricPrompt".to_string(),
            biometric_locked: true,
            fingerprint_short: "Ed25519 • 7a:c4:e1:09".to_string(),
            raw_logs: vec![
                "quic mTLS ready on :47900".to_string(),
                "phonenet loopback bind 127.0.0.1:0 standby".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaShareToggles {
    pub screen: bool,
    pub camera: bool,
    pub audio: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MobileAppState {
    pub active_tab: MobileTab,
    pub status: ConnectionStatus,
    pub error_message: String,
    pub device_name: String,
    pub device_os: String,
    pub sas_code: String,
    pub qr_payload: String,
    pub phone_to_phone_enabled: bool,
    pub peers: Vec<MobilePeerSummary>,
    pub active_peer_index: usize,
    pub quick_action_feedback: String,
    pub phonenet: PhoneNetReadout,
    pub touch: TouchControlState,
    pub files: Vec<FileTransferRow>,
    pub photo_backup: AlbumBackupState,
    pub media_share: MediaShareToggles,
    pub clipboard_draft: String,
    pub drop_notes: Vec<(String, String)>,
    pub diagnostics: DiagnosticsState,
    pub diagnostics_copied_text: String,
    pub diagnostics_notice_warning: bool,
    pub diagnostics_consent_checked: bool,
    pub diagnostics_export_dir: PathBuf,
    pub diagnostics_export_path: String,
    pub last_issue_url: String,
    pub opened_issue_urls: Vec<String>,
    pub share_sheet_triggers: u32,
    pub emitted_touch_events: Vec<MobileTouchEvent>,
    pub sent_key_inputs: Vec<String>,
}

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
fn build_pair_qr_uri(
    device_id: &str,
    fp_bytes: [u8; 32],
    addr: std::net::SocketAddr,
    sas_code: &str,
    expires_unix_secs: u64,
) -> String {
    konnext_proto::pairing::PairQrPayload {
        version: konnext_proto::PROTOCOL_VERSION,
        device_id: device_id.to_string(),
        fingerprint: konnext_proto::identity::CertFingerprint(fp_bytes),
        addr,
        sas_code: sas_code.to_string(),
        expires_unix_secs,
    }
    .to_uri()
}

#[cfg(not(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
)))]
fn build_pair_qr_uri(
    device_id: &str,
    fp_bytes: [u8; 32],
    addr: std::net::SocketAddr,
    sas_code: &str,
    expires_unix_secs: u64,
) -> String {
    use std::fmt::Write as _;
    let mut fp_hex = String::with_capacity(64);
    for b in fp_bytes {
        let _ = write!(fp_hex, "{b:02x}");
    }
    format!(
        "konnext://pair?v=1&id={device_id}&fp={fp_hex}&addr={addr}&sas={sas_code}&exp={expires_unix_secs}"
    )
}

const SAMPLE_MOBILE_FP: [u8; 32] = [
    0x7a, 0xc4, 0xe1, 0x09, 0x82, 0xb1, 0x44, 0xc3, 0xa5, 0x01, 0x9e, 0xf2, 0x81, 0xc3, 0x09, 0xb4,
    0xd1, 0x2e, 0x88, 0xa1, 0xf0, 0x3b, 0x77, 0x12, 0x99, 0xa4, 0xc5, 0xe6, 0x10, 0x29, 0x38, 0x47,
];

impl MobileAppState {
    #[must_use]
    pub fn sample() -> Self {
        let addr: std::net::SocketAddr = ([192, 168, 1, 42], 47900).into();
        let qr_payload = build_pair_qr_uri(
            "pixel-9-pro-mobile",
            SAMPLE_MOBILE_FP,
            addr,
            "482915",
            1_796_512_000,
        );
        Self {
            active_tab: MobileTab::Overview,
            status: ConnectionStatus::Connected,
            error_message: String::new(),
            device_name: "Pixel 9 Pro".to_string(),
            device_os: "Android 15".to_string(),
            sas_code: "482 915".to_string(),
            qr_payload,
            phone_to_phone_enabled: false,
            peers: vec![
                MobilePeerSummary {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "Workstation-KDE".to_string(),
                    os_label: "Linux".to_string(),
                    battery_percent: 100,
                    charging: true,
                    connected: true,
                },
                MobilePeerSummary {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "iPad Pro M4".to_string(),
                    os_label: "iPadOS 18".to_string(),
                    battery_percent: 78,
                    charging: false,
                    connected: false,
                },
            ],
            active_peer_index: 0,
            quick_action_feedback: String::new(),
            phonenet: PhoneNetReadout {
                enabled: true,
                cellular_connected: true,
                active_tunnels: 2,
                rx_bytes: 1_548_288,
                tx_bytes: 412_672,
                mode_label: "SOCKS5 + HTTP CONNECT • Cellular 5G".to_string(),
            },
            touch: TouchControlState::default(),
            files: vec![
                FileTransferRow {
                    id: "f1".to_string(),
                    name: "field-notes.pdf".to_string(),
                    size_bytes: 2_450_120,
                    outgoing: true,
                    progress_percent: 100,
                    verified_blake3: true,
                    status_text: "Sent".to_string(),
                },
                FileTransferRow {
                    id: "f2".to_string(),
                    name: "IMG_20261205.jpg".to_string(),
                    size_bytes: 4_120_000,
                    outgoing: false,
                    progress_percent: 68,
                    verified_blake3: false,
                    status_text: "Receiving".to_string(),
                },
            ],
            photo_backup: AlbumBackupState::default(),
            media_share: MediaShareToggles {
                screen: false,
                camera: false,
                audio: true,
            },
            clipboard_draft: String::new(),
            drop_notes: vec![(
                REPO_BASE_URL.to_string(),
                "Pinned • Workstation-KDE".to_string(),
            )],
            diagnostics: DiagnosticsState::default(),
            diagnostics_copied_text: String::new(),
            diagnostics_notice_warning: false,
            diagnostics_consent_checked: false,
            diagnostics_export_dir: std::env::temp_dir().join("konnext-mobile-exports"),
            diagnostics_export_path: String::new(),
            last_issue_url: String::new(),
            opened_issue_urls: Vec::new(),
            share_sheet_triggers: 0,
            emitted_touch_events: Vec::new(),
            sent_key_inputs: Vec::new(),
        }
    }
}

fn build_mobile_diagnostic_report_text_scoped(
    state: &MobileAppState,
    include_logs: bool,
) -> String {
    let logs_section = if include_logs {
        state.diagnostics.raw_logs.join("\n")
    } else {
        "(omitted — user consent not granted)".to_string()
    };
    let raw = format!(
        "Konnext Mobile Diagnostics\nDevice: {} ({})\nSecurity: {} (biometric_locked={})\nFingerprint: {}\nPhoneNet: enabled={} tunnels={} rx={} tx={}\nLogs:\n{logs_section}",
        state.device_name,
        state.device_os,
        state.diagnostics.security_backend,
        state.diagnostics.biometric_locked,
        state.diagnostics.fingerprint_short,
        state.phonenet.enabled,
        state.phonenet.active_tunnels,
        state.phonenet.rx_bytes,
        state.phonenet.tx_bytes,
    );
    redact_mobile_diagnostics(&raw)
}

#[must_use]
pub fn build_mobile_diagnostic_report_text(state: &MobileAppState) -> String {
    build_mobile_diagnostic_report_text_scoped(state, true)
}

pub fn export_mobile_diagnostic_bundle_for_state(
    state: &MobileAppState,
    dest_dir: &Path,
    user_consented: bool,
) -> Result<PathBuf, DiagnosticExportError> {
    let report = build_mobile_diagnostic_report_text(state);
    write_consented_redacted_bundle(dest_dir, user_consented, &report)
}

pub fn export_mobile_diagnostic_bundle(
    dest_dir: &Path,
    user_consented: bool,
) -> Result<PathBuf, DiagnosticExportError> {
    export_mobile_diagnostic_bundle_for_state(&MobileAppState::sample(), dest_dir, user_consented)
}

fn mobile_os_platform_label(flavor: MobileFlavor) -> &'static str {
    match flavor {
        MobileFlavor::Ios => "iOS",
        MobileFlavor::Standard | MobileFlavor::Full => "Android",
    }
}

pub fn build_mobile_issue_report_url(
    state: &MobileAppState,
    config: &MobileUiConfig,
    kind: IssueReportKind,
) -> Result<String, IssueUrlError> {
    let title = match kind {
        IssueReportKind::BugReport => format!("Mobile bug report ({})", state.device_os),
        IssueReportKind::Feedback => format!("Mobile feedback ({})", state.device_os),
    };
    let diag = build_mobile_diagnostic_report_text_scoped(state, state.diagnostics_consent_checked);
    build_mobile_issue_url(&IssueReportInput {
        kind,
        title: &title,
        os_platform: mobile_os_platform_label(config.flavor),
        konnext_version: env!("CARGO_PKG_VERSION"),
        diagnostics: &diag,
    })
}

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let tenths = (bytes * 10) / 1024;
        format!("{}.{} KiB", tenths / 10, tenths % 10)
    } else {
        let hundredths = (bytes * 100) / (1024 * 1024);
        format!("{}.{:02} MiB", hundredths / 100, hundredths % 100)
    }
}

pub struct MobileController {
    pub window: KonnextMobileWindow,
    pub state: Rc<RefCell<MobileAppState>>,
    pub config: Rc<RefCell<MobileUiConfig>>,
}

impl MobileController {
    pub fn mount(config: MobileUiConfig, state: MobileAppState) -> Result<Self, MobileUiError> {
        let window = KonnextMobileWindow::new().map_err(|e| MobileUiError::Slint(e.to_string()))?;
        let state = Rc::new(RefCell::new(state));
        let config = Rc::new(RefCell::new(config));

        let controller = Self {
            window,
            state,
            config,
        };
        controller.bind_callbacks();
        controller.sync_to_ui();
        Ok(controller)
    }

    pub fn set_locale(&self, locale: MobileLocale) {
        self.config.borrow_mut().locale = locale;
        self.sync_to_ui();
    }

    pub fn set_theme_style(&self, theme: MobileThemeStyle) {
        self.config.borrow_mut().theme = theme;
        self.sync_to_ui();
    }

    pub fn set_color_mode(&self, mode: MobileColorMode) {
        self.config.borrow_mut().color_mode = mode;
        self.sync_to_ui();
    }

    pub fn set_flavor(&self, flavor: MobileFlavor) {
        self.config.borrow_mut().flavor = flavor;
        self.sync_to_ui();
    }

    pub fn sync_to_ui(&self) {
        let cfg = self.config.borrow().clone();
        let st = self.state.borrow().clone();
        sync_state_to_window(&self.window, &cfg, &st);
    }

    fn bind_callbacks(&self) {
        self.bind_overview_callbacks();
        self.bind_phonenet_and_touch_callbacks();
        self.bind_input_and_dpad_callbacks();
        self.bind_files_callbacks();
        self.bind_drop_and_theme_callbacks();
        self.bind_security_and_diag_callbacks();
        self.bind_issue_reporting_callbacks();
    }

    fn bind_overview_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_tab(move |tab_idx| {
                state.borrow_mut().active_tab = MobileTab::from_index(tab_idx);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &state.borrow());
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_retry_connection(move || {
                let mut st = state.borrow_mut();
                st.status = ConnectionStatus::Discovering;
                st.error_message.clear();
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_refresh_pairing(move || {
                let mut st = state.borrow_mut();
                let next_num = st
                    .sas_code
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<u32>()
                    .unwrap_or(482_915)
                    .wrapping_add(13_579)
                    % 900_000
                    + 100_000;
                st.sas_code = format!("{:03} {:03}", next_num / 1000, next_num % 1000);
                let addr: std::net::SocketAddr = ([192, 168, 1, 42], 47900).into();
                st.qr_payload = build_pair_qr_uri(
                    "pixel-9-pro-mobile",
                    SAMPLE_MOBILE_FP,
                    addr,
                    &format!("{next_num:06}"),
                    1_796_512_000,
                );
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_phone_to_phone(move |enabled| {
                let mut st = state.borrow_mut();
                st.phone_to_phone_enabled = enabled;
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_peer(move |idx| {
                let mut st = state.borrow_mut();
                if let Ok(u) = usize::try_from(idx)
                    && u < st.peers.len()
                {
                    st.active_peer_index = u;
                }
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_trigger_quick_action(move |action| {
                let mut st = state.borrow_mut();
                st.quick_action_feedback = format!("Dispatched quick action: {action}");
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }
    }

    fn bind_phonenet_and_touch_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_phonenet(move |enabled| {
                let mut st = state.borrow_mut();
                st.phonenet.enabled = enabled;
                st.phonenet.active_tunnels = if enabled {
                    st.phonenet.active_tunnels.max(1)
                } else {
                    0
                };
                st.phonenet.mode_label = if enabled {
                    "SOCKS5 + HTTP CONNECT • Active".to_string()
                } else {
                    "SOCKS5 + HTTP CONNECT • Standby".to_string()
                };
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_touch_surface_event(move |kind, x, y| {
                let mut st = state.borrow_mut();
                let x = x.clamp(0.0, 1.0);
                let y = y.clamp(0.0, 1.0);
                st.touch.last_x_norm = x;
                st.touch.last_y_norm = y;
                let touch_kind = match kind.as_str() {
                    "move" => MobileTouchKind::Move,
                    "up" => MobileTouchKind::Up,
                    "long-press" => MobileTouchKind::LongPress,
                    _ => MobileTouchKind::Tap,
                };
                let scale = st.touch.pinch_scale;
                st.emitted_touch_events.push(MobileTouchEvent {
                    kind: touch_kind,
                    x_norm: x,
                    y_norm: y,
                    scale,
                    velocity: 0.0,
                });
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_set_pinch_zoom(move |scale| {
                let mut st = state.borrow_mut();
                let clamped = scale.clamp(1.0, 5.0);
                let vel = (clamped - st.touch.pinch_scale).clamp(-100.0, 100.0);
                st.touch.pinch_scale = clamped;
                st.touch.last_pinch_velocity = vel;
                let x = st.touch.last_x_norm;
                let y = st.touch.last_y_norm;
                st.emitted_touch_events.push(MobileTouchEvent {
                    kind: MobileTouchKind::PinchZoom,
                    x_norm: x,
                    y_norm: y,
                    scale: clamped,
                    velocity: vel,
                });
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }
    }

    fn bind_input_and_dpad_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_send_key_input(move |key_text| {
                let text = key_text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                let mut st = state.borrow_mut();
                st.touch.last_key_input.clone_from(&text);
                st.sent_key_inputs.push(text);
                if let Some(win) = weak.upgrade() {
                    win.set_key_draft("".into());
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_usb_layout(move |idx| {
                let mut st = state.borrow_mut();
                st.touch.usb_layout = UsbKeyboardLayout::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_gamepad_mode(move |idx| {
                let mut st = state.borrow_mut();
                st.touch.gamepad_mode = GamepadMode::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_action(move |action| {
                let mut st = state.borrow_mut();
                st.touch.last_dpad_action = format!("D-pad {action} ({:?})", st.touch.gamepad_mode);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }
    }

    fn bind_files_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_trigger_share_sheet(move || {
                let mut st = state.borrow_mut();
                st.share_sheet_triggers += 1;
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_photo_backup(move || {
                let mut st = state.borrow_mut();
                st.photo_backup.running = !st.photo_backup.running;
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_album(move |idx| {
                let mut st = state.borrow_mut();
                if let Ok(u) = usize::try_from(idx)
                    && let Some((album_name, _)) = st.photo_backup.albums.get(u).cloned()
                {
                    if let Some(pos) = st
                        .photo_backup
                        .selected_albums
                        .iter()
                        .position(|a| a == &album_name)
                    {
                        st.photo_backup.selected_albums.remove(pos);
                    } else {
                        st.photo_backup.selected_albums.push(album_name);
                    }
                }
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_capability(move |cap, enabled| {
                let mut st = state.borrow_mut();
                match cap.as_str() {
                    "screen" => st.media_share.screen = enabled,
                    "camera" => st.media_share.camera = enabled,
                    "audio" => st.media_share.audio = enabled,
                    _ => {}
                }
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }
    }

    fn bind_drop_and_theme_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_post_drop_note(move |note| {
                let trimmed = note.trim().to_string();
                if trimmed.is_empty() {
                    return;
                }
                let mut st = state.borrow_mut();
                st.drop_notes.insert(0, (trimmed, "Drop • Now".to_string()));
                st.clipboard_draft.clear();
                if let Some(win) = weak.upgrade() {
                    win.set_clipboard_draft("".into());
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_sync_clipboard(move || {
                let mut st = state.borrow_mut();
                st.quick_action_feedback = "Clipboard synced".to_string();
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_locale(move |idx| {
                config.borrow_mut().locale = MobileLocale::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &state.borrow());
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_theme(move |idx| {
                config.borrow_mut().theme = MobileThemeStyle::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &state.borrow());
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_color_mode(move |idx| {
                config.borrow_mut().color_mode = MobileColorMode::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &state.borrow());
                }
            });
        }
    }

    fn bind_security_and_diag_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_biometric_lock(move |locked| {
                state.borrow_mut().diagnostics.biometric_locked = locked;
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &state.borrow());
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_refresh_diagnostics(move || {
                let mut st = state.borrow_mut();
                st.diagnostics
                    .raw_logs
                    .push("diagnostics refreshed".to_string());
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_copy_diagnostics(move || {
                let mut st = state.borrow_mut();
                let scrubbed = build_mobile_diagnostic_report_text(&st);
                st.diagnostics_copied_text =
                    format!("Redacted report ready ({} bytes)", scrubbed.len());
                st.diagnostics_notice_warning = false;
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_diagnostics_consent(move |consented| {
                let mut st = state.borrow_mut();
                st.diagnostics_consent_checked = consented;
                if !consented {
                    st.diagnostics_export_path.clear();
                }
                st.diagnostics_copied_text.clear();
                st.diagnostics_notice_warning = false;
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &config.borrow(), &st);
                }
            });
        }
    }

    fn bind_issue_reporting_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_export_diagnostics(move || {
                let mut st = state.borrow_mut();
                let cfg = config.borrow();
                let export_dir = st.diagnostics_export_dir.clone();
                let consented = st.diagnostics_consent_checked;
                match export_mobile_diagnostic_bundle_for_state(&st, &export_dir, consented) {
                    Ok(path) => {
                        let display = path.display().to_string();
                        st.diagnostics_export_path.clone_from(&display);
                        st.diagnostics_copied_text = format!(
                            "{}: {display}",
                            t(cfg.locale, MobileTextKey::ExportedBundleLabel)
                        );
                        st.diagnostics_notice_warning = false;
                    }
                    Err(DiagnosticExportError::ConsentRequired) => {
                        st.diagnostics_export_path.clear();
                        st.diagnostics_copied_text =
                            t(cfg.locale, MobileTextKey::ConsentRequiredHint).to_string();
                        st.diagnostics_notice_warning = true;
                    }
                    Err(err) => {
                        st.diagnostics_export_path.clear();
                        st.diagnostics_copied_text = format!("Export failed: {err}");
                        st.diagnostics_notice_warning = true;
                    }
                }
                if let Some(win) = weak.upgrade() {
                    sync_state_to_window(&win, &cfg, &st);
                }
            });
        }

        {
            let state = Rc::clone(&self.state);
            w.on_open_issue_url(move |url| {
                let clean = url.to_string();
                if validate_github_issue_url(&clean).is_ok() {
                    state.borrow_mut().opened_issue_urls.push(clean);
                }
            });
        }

        for (is_feedback, bind) in [(false, true), (true, false)] {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            let kind = if is_feedback {
                IssueReportKind::Feedback
            } else {
                IssueReportKind::BugReport
            };
            let handler = move || {
                let url_res = {
                    let mut st = state.borrow_mut();
                    let cfg = config.borrow();
                    let built = build_mobile_issue_report_url(&st, &cfg, kind);
                    match &built {
                        Ok(url) => {
                            st.last_issue_url.clone_from(url);
                            st.diagnostics_copied_text =
                                t(cfg.locale, MobileTextKey::IssueUrlReadyLabel).to_string();
                            st.diagnostics_notice_warning = false;
                        }
                        Err(err) => {
                            st.diagnostics_copied_text = format!("Issue URL failed: {err}");
                            st.diagnostics_notice_warning = true;
                        }
                    }
                    if let Some(win) = weak.upgrade() {
                        sync_state_to_window(&win, &cfg, &st);
                    }
                    built
                };
                if let Ok(url) = url_res
                    && let Some(win) = weak.upgrade()
                {
                    win.invoke_open_issue_url(url.into());
                }
            };
            if bind {
                w.on_report_issue(handler);
            } else {
                w.on_send_feedback(handler);
            }
        }
    }
}

pub(crate) fn sync_state_to_window(
    win: &KonnextMobileWindow,
    config: &MobileUiConfig,
    state: &MobileAppState,
) {
    let theme = win.global::<MobileTheme>();
    theme.set_is_cupertino(config.theme == MobileThemeStyle::Cupertino);
    theme.set_color_mode(config.color_mode.index());
    theme.set_system_dark(config.system_dark);

    apply_strings_to_window(
        win,
        config.locale,
        config.theme,
        config.flavor,
        state.status,
    );

    sync_overview_props(win, config, state);
    sync_remote_and_files_props(win, state);
    sync_settings_props(win, config, state);
}

fn sync_overview_props(win: &KonnextMobileWindow, config: &MobileUiConfig, state: &MobileAppState) {
    win.set_active_tab(state.active_tab.index());
    win.set_has_error(state.status == ConnectionStatus::Error);
    win.set_error_message(state.error_message.as_str().into());
    win.set_empty_peers(state.peers.is_empty());
    win.set_device_name(state.device_name.as_str().into());
    let flavor_tag = match config.flavor {
        MobileFlavor::Standard => "Standard FOSS",
        MobileFlavor::Full => "Full APK",
        MobileFlavor::Ios => "iOS / iPadOS",
    };
    win.set_device_os(format!("{} • {flavor_tag}", state.device_os).into());
    win.set_status_text(format!("{} • {flavor_tag}", state.device_name).into());
    win.set_sas_code(state.sas_code.as_str().into());
    win.set_qr_image(render_qr_slint_image(&state.qr_payload, 3));
    win.set_phone_to_phone_enabled(state.phone_to_phone_enabled);

    let peers_model: Vec<MobilePeerItem> = state
        .peers
        .iter()
        .enumerate()
        .map(|(idx, p)| MobilePeerItem {
            id: p.id.as_str().into(),
            name: p.name.as_str().into(),
            os_label: p.os_label.as_str().into(),
            battery_text: format!(
                "{}%{}",
                p.battery_percent,
                if p.charging { " ⚡" } else { "" }
            )
            .into(),
            connected: p.connected,
            selected: idx == state.active_peer_index,
        })
        .collect();
    win.set_peers(ModelRc::new(VecModel::from(peers_model)));

    win.set_quick_action_feedback(state.quick_action_feedback.as_str().into());
    win.set_phonenet_enabled(state.phonenet.enabled);
    win.set_phonenet_rx_text(format_bytes(state.phonenet.rx_bytes).into());
    win.set_phonenet_tx_text(format_bytes(state.phonenet.tx_bytes).into());
    win.set_phonenet_tunnels(i32::from(state.phonenet.active_tunnels));
    win.set_phonenet_mode_text(state.phonenet.mode_label.as_str().into());
}

fn sync_remote_and_files_props(win: &KonnextMobileWindow, state: &MobileAppState) {
    win.set_touch_x(state.touch.last_x_norm);
    win.set_touch_y(state.touch.last_y_norm);
    win.set_pinch_scale(state.touch.pinch_scale);
    win.set_usb_layout_index(state.touch.usb_layout.index());
    win.set_gamepad_mode_index(state.touch.gamepad_mode.index());
    win.set_last_dpad_text(state.touch.last_dpad_action.as_str().into());

    let files_model: Vec<MobileFileItem> = state
        .files
        .iter()
        .map(|f| MobileFileItem {
            id: f.id.as_str().into(),
            name: f.name.as_str().into(),
            meta: format!(
                "{} • {}",
                if f.outgoing { "↑" } else { "↓" },
                format_bytes(f.size_bytes)
            )
            .into(),
            outgoing: f.outgoing,
            progress: i32::from(f.progress_percent),
            verified: f.verified_blake3,
            status: f.status_text.as_str().into(),
        })
        .collect();
    win.set_files(ModelRc::new(VecModel::from(files_model)));

    let albums_model: Vec<MobileAlbumItem> = state
        .photo_backup
        .albums
        .iter()
        .map(|(name, count)| MobileAlbumItem {
            name: name.as_str().into(),
            selected: state.photo_backup.selected_albums.contains(name),
            count_label: count.to_string().into(),
        })
        .collect();
    win.set_albums(ModelRc::new(VecModel::from(albums_model)));

    win.set_backup_running(state.photo_backup.running);
    let synced = i32::try_from(state.photo_backup.synced_count).unwrap_or(i32::MAX);
    let pending = i32::try_from(state.photo_backup.pending_count).unwrap_or(i32::MAX);
    win.set_backup_synced(synced);
    win.set_backup_pending(pending);
    let total = state.photo_backup.synced_count + state.photo_backup.pending_count;
    let progress = if total == 0 {
        0.0
    } else {
        let permille = (u64::from(state.photo_backup.synced_count) * 1000) / u64::from(total);
        f32::from(u16::try_from(permille).unwrap_or(1000)) / 1000.0
    };
    win.set_backup_progress(progress);

    win.set_share_screen(state.media_share.screen);
    win.set_share_camera(state.media_share.camera);
    win.set_share_audio(state.media_share.audio);

    let notes_model: Vec<MobileDropNoteItem> = state
        .drop_notes
        .iter()
        .enumerate()
        .map(|(idx, (text, meta))| MobileDropNoteItem {
            id: format!("drop-{idx}").into(),
            text: text.as_str().into(),
            meta: meta.as_str().into(),
        })
        .collect();
    win.set_drop_notes(ModelRc::new(VecModel::from(notes_model)));
}

fn sync_settings_props(win: &KonnextMobileWindow, config: &MobileUiConfig, state: &MobileAppState) {
    win.set_locale_index(config.locale.index());
    win.set_theme_style_index(config.theme.index());
    win.set_color_mode_index(config.color_mode.index());
    win.set_biometric_locked(state.diagnostics.biometric_locked);
    win.set_security_backend_text(state.diagnostics.security_backend.as_str().into());
    win.set_fingerprint_text(state.diagnostics.fingerprint_short.as_str().into());

    let diag_model: Vec<MobileDiagItem> = state
        .diagnostics
        .raw_logs
        .iter()
        .map(|line| MobileDiagItem {
            level: "INFO".into(),
            text: redact_mobile_diagnostics(line).into(),
        })
        .collect();
    win.set_diag_items(ModelRc::new(VecModel::from(diag_model)));
    win.set_diagnostics_copied_text(state.diagnostics_copied_text.as_str().into());
    win.set_diagnostics_notice_warning(state.diagnostics_notice_warning);
    win.set_diagnostics_consent_checked(state.diagnostics_consent_checked);
    win.set_diagnostics_export_path(state.diagnostics_export_path.as_str().into());
    win.set_last_issue_url(state.last_issue_url.as_str().into());
}
