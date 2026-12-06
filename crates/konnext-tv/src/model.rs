use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::diagnostics::write_consented_redacted_bundle;
pub use crate::diagnostics::{
    DiagnosticExportError, ISSUE_BUG_TEMPLATE_SHORT_URL, ISSUE_FEEDBACK_TEMPLATE_SHORT_URL,
    ISSUE_NEW_PREFIX, IssueReportInput, IssueReportKind, IssueUrlError, MAX_ISSUE_URL_BYTES,
    REDACTED_BUNDLE_FILENAME, REPO_BASE_URL, build_tv_issue_url, redact_tv_diagnostics,
    validate_github_issue_url,
};
use crate::i18n::{TvLocale, TvTextKey, apply_tv_strings_to_window, t};
use crate::qr::{render_tv_qr_image, render_tv_qr_png};
use crate::snapshot::TvUiError;
use crate::{KonnextTvWindow, TvFileEntry};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TvSurface {
    #[default]
    ScreenViewer,
    FileShelf,
    RemoteCursor,
    Pairing,
    Settings,
}

impl TvSurface {
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::ScreenViewer => 0,
            Self::FileShelf => 1,
            Self::RemoteCursor => 2,
            Self::Pairing => 3,
            Self::Settings => 4,
        }
    }

    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::FileShelf,
            2 => Self::RemoteCursor,
            3 => Self::Pairing,
            4 => Self::Settings,
            _ => Self::ScreenViewer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvUiConfig {
    pub locale: TvLocale,
    pub overscan_safe: bool,
}

impl Default for TvUiConfig {
    fn default() -> Self {
        Self {
            locale: TvLocale::En,
            overscan_safe: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvFileItem {
    pub id: String,
    pub name: String,
    pub sender: String,
    pub size_label: String,
    pub verified_blake3: bool,
    pub accepted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TvViewportMode {
    Embedded,
    Fullscreen,
}

#[derive(Debug, Clone, PartialEq)]
#[expect(clippy::struct_excessive_bools)]
pub struct TvAppState {
    pub active_surface: TvSurface,
    pub rail_focused: bool,
    pub rail_index: usize,
    pub content_focus_index: usize,
    pub peer_name: String,
    pub status_text: String,
    pub stream_resolution: String,
    pub stream_quality: String,
    pub stream_playing: bool,
    pub viewport_mode: TvViewportMode,
    pub files: Vec<TvFileItem>,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub cursor_speed: u8,
    pub last_click_count: u32,
    pub sas_code: String,
    pub qr_payload: String,
    pub paired_confirmed: bool,
    pub dpad_history: Vec<String>,
    pub diagnostic_engines: Vec<String>,
    pub diagnostic_logs: Vec<String>,
    pub diagnostics_consent_checked: bool,
    pub diagnostics_export_dir: PathBuf,
    pub diagnostics_export_path: String,
    pub diagnostics_feedback_text: String,
    pub diagnostics_notice_warning: bool,
    pub last_issue_url: String,
    pub opened_issue_urls: Vec<String>,
    pub issue_qr_payload: String,
    pub issue_qr_png: Vec<u8>,
}

#[cfg(any(
    not(any(target_os = "android", target_os = "ios")),
    feature = "proto-wire"
))]
fn build_tv_pair_qr_uri(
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
fn build_tv_pair_qr_uri(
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

const SAMPLE_TV_FP: [u8; 32] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
];

impl TvAppState {
    #[must_use]
    pub fn sample() -> Self {
        let addr: std::net::SocketAddr = ([192, 168, 1, 99], 47900).into();
        let qr_payload = build_tv_pair_qr_uri(
            "tv-livingroom-android",
            SAMPLE_TV_FP,
            addr,
            "619304",
            1_796_512_000,
        );
        Self {
            active_surface: TvSurface::ScreenViewer,
            rail_focused: true,
            rail_index: 0,
            content_focus_index: 0,
            peer_name: "Workstation-KDE".to_string(),
            status_text: "Konnext TV".to_string(),
            stream_resolution: "1920x1080 • H.264 60fps".to_string(),
            stream_quality: "Smooth".to_string(),
            stream_playing: true,
            viewport_mode: TvViewportMode::Embedded,
            files: vec![
                TvFileItem {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "presentation-deck.pdf".to_string(),
                    sender: "Workstation-KDE".to_string(),
                    size_label: "14.8 MiB".to_string(),
                    verified_blake3: true,
                    accepted: false,
                },
                TvFileItem {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "demo-capture.mp4".to_string(),
                    sender: "Pixel 9 Pro".to_string(),
                    size_label: "48.2 MiB".to_string(),
                    verified_blake3: true,
                    accepted: true,
                },
            ],
            cursor_x: 0.5,
            cursor_y: 0.5,
            cursor_speed: 2,
            last_click_count: 0,
            sas_code: "619 304".to_string(),
            qr_payload,
            paired_confirmed: false,
            dpad_history: Vec::new(),
            diagnostic_engines: vec![
                "VideoDecode: H.264 60fps".to_string(),
                "QUIC mTLS (:47900)".to_string(),
                "Input: Android TV D-Pad".to_string(),
            ],
            diagnostic_logs: vec![
                "tv-receiver ready on :47900".to_string(),
                "dpad focus-scope active".to_string(),
            ],
            diagnostics_consent_checked: false,
            diagnostics_export_dir: std::env::temp_dir().join("konnext-tv-exports"),
            diagnostics_export_path: String::new(),
            diagnostics_feedback_text: String::new(),
            diagnostics_notice_warning: false,
            last_issue_url: String::new(),
            opened_issue_urls: Vec::new(),
            issue_qr_payload: ISSUE_BUG_TEMPLATE_SHORT_URL.to_string(),
            issue_qr_png: render_tv_qr_png(ISSUE_BUG_TEMPLATE_SHORT_URL, 4).unwrap_or_default(),
        }
    }

    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    #[must_use]
    pub fn current_tap_proto(&self) -> konnext_proto::mobile::PhoneTouchEvent {
        konnext_proto::mobile::PhoneTouchEvent::Tap {
            x_norm: self.cursor_x.clamp(0.0, 1.0),
            y_norm: self.cursor_y.clamp(0.0, 1.0),
        }
    }

    #[cfg(any(
        not(any(target_os = "android", target_os = "ios")),
        feature = "proto-wire"
    ))]
    #[must_use]
    pub fn digest_hex(&self, payload: &[u8]) -> String {
        let hash = blake3::hash(payload);
        format!("{hash}")
    }
}

fn build_tv_diagnostic_report_text_scoped(state: &TvAppState, include_logs: bool) -> String {
    let logs_section = if include_logs {
        state.diagnostic_logs.join("\n")
    } else {
        "(omitted — user consent not granted)".to_string()
    };
    let raw = format!(
        "Konnext TV Diagnostics\nPeer: {}\nStream: {} ({})\nEngines:\n{}\nLogs:\n{logs_section}",
        state.peer_name,
        state.stream_resolution,
        state.stream_quality,
        state
            .diagnostic_engines
            .iter()
            .map(|e| format!("  - {e}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    redact_tv_diagnostics(&raw)
}

#[must_use]
pub fn build_tv_diagnostic_report_text(state: &TvAppState) -> String {
    build_tv_diagnostic_report_text_scoped(state, true)
}

pub fn export_tv_diagnostic_bundle_for_state(
    state: &TvAppState,
    dest_dir: &Path,
    user_consented: bool,
) -> Result<PathBuf, DiagnosticExportError> {
    let report = build_tv_diagnostic_report_text(state);
    write_consented_redacted_bundle(dest_dir, user_consented, &report)
}

pub fn export_tv_diagnostic_bundle(
    dest_dir: &Path,
    user_consented: bool,
) -> Result<PathBuf, DiagnosticExportError> {
    export_tv_diagnostic_bundle_for_state(&TvAppState::sample(), dest_dir, user_consented)
}

pub fn build_tv_issue_report_url(
    state: &TvAppState,
    kind: IssueReportKind,
) -> Result<String, IssueUrlError> {
    let title = match kind {
        IssueReportKind::BugReport => format!("TV bug report ({})", state.stream_resolution),
        IssueReportKind::Feedback => "TV feature feedback".to_string(),
    };
    let diag = build_tv_diagnostic_report_text_scoped(state, state.diagnostics_consent_checked);
    build_tv_issue_url(&IssueReportInput {
        kind,
        title: &title,
        os_platform: "Android TV",
        konnext_version: env!("CARGO_PKG_VERSION"),
        diagnostics: &diag,
    })
}

pub struct TvController {
    pub window: KonnextTvWindow,
    pub state: Rc<RefCell<TvAppState>>,
    pub config: Rc<RefCell<TvUiConfig>>,
}

impl TvController {
    pub fn mount(config: TvUiConfig, state: TvAppState) -> Result<Self, TvUiError> {
        let window = KonnextTvWindow::new().map_err(|e| TvUiError::Slint(e.to_string()))?;
        let controller = Self {
            window,
            state: Rc::new(RefCell::new(state)),
            config: Rc::new(RefCell::new(config)),
        };
        controller.bind_callbacks();
        controller.sync_to_ui();
        Ok(controller)
    }

    pub fn set_locale(&self, locale: TvLocale) {
        self.config.borrow_mut().locale = locale;
        self.sync_to_ui();
    }

    pub fn sync_to_ui(&self) {
        sync_tv_state(&self.window, &self.config.borrow(), &self.state.borrow());
    }

    fn bind_callbacks(&self) {
        self.bind_dpad_axis_callbacks();
        self.bind_dpad_confirm_and_surface_callbacks();
        self.bind_diagnostics_callbacks();
    }

    fn bind_dpad_axis_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_up(move || {
                let mut st = state.borrow_mut();
                st.dpad_history.push("up".to_string());
                if st.rail_focused {
                    st.rail_index = st.rail_index.saturating_sub(1);
                    st.active_surface = TvSurface::from_index(st.rail_index);
                } else if st.active_surface == TvSurface::RemoteCursor
                    && st.content_focus_index == 0
                {
                    let step = 0.05 * f32::from(st.cursor_speed);
                    st.cursor_y = (st.cursor_y - step).clamp(0.0, 1.0);
                } else {
                    st.content_focus_index = st.content_focus_index.saturating_sub(1);
                }
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_down(move || {
                let mut st = state.borrow_mut();
                st.dpad_history.push("down".to_string());
                if st.rail_focused {
                    st.rail_index = (st.rail_index + 1).min(4);
                    st.active_surface = TvSurface::from_index(st.rail_index);
                } else {
                    let max_idx = content_item_count(&st).saturating_sub(1);
                    st.content_focus_index = (st.content_focus_index + 1).min(max_idx);
                }
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_left(move || {
                let mut st = state.borrow_mut();
                let mut cfg = config.borrow_mut();
                st.dpad_history.push("left".to_string());
                if !st.rail_focused {
                    match st.active_surface {
                        TvSurface::RemoteCursor if st.content_focus_index == 0 => {
                            let step = 0.05 * f32::from(st.cursor_speed);
                            if st.cursor_x <= 0.05 {
                                st.rail_focused = true;
                            } else {
                                st.cursor_x = (st.cursor_x - step).clamp(0.0, 1.0);
                            }
                        }
                        TvSurface::Settings if st.content_focus_index == 0 => {
                            let idx = cfg.locale.index().saturating_sub(1);
                            cfg.locale = TvLocale::from_index(idx);
                        }
                        _ => {
                            st.rail_focused = true;
                        }
                    }
                }
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &cfg, &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_right(move || {
                let mut st = state.borrow_mut();
                let mut cfg = config.borrow_mut();
                st.dpad_history.push("right".to_string());
                if st.rail_focused {
                    st.rail_focused = false;
                    st.content_focus_index = 0;
                } else if st.active_surface == TvSurface::RemoteCursor
                    && st.content_focus_index == 0
                {
                    let step = 0.05 * f32::from(st.cursor_speed);
                    st.cursor_x = (st.cursor_x + step).clamp(0.0, 1.0);
                } else if st.active_surface == TvSurface::Settings && st.content_focus_index == 0 {
                    let idx = (cfg.locale.index() + 1).min(6);
                    cfg.locale = TvLocale::from_index(idx);
                }
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &cfg, &st);
                }
            });
        }
    }

    fn bind_dpad_confirm_and_surface_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_select(move || {
                let pending_url = {
                    let mut st = state.borrow_mut();
                    let mut cfg = config.borrow_mut();
                    st.dpad_history.push("select".to_string());
                    let url = if st.rail_focused {
                        st.rail_focused = false;
                        st.content_focus_index = 0;
                        None
                    } else {
                        activate_content_item(&mut st, &mut cfg)
                    };
                    if let Some(win) = weak.upgrade() {
                        sync_tv_state(&win, &cfg, &st);
                    }
                    url
                };
                if let Some(url) = pending_url
                    && let Some(win) = weak.upgrade()
                {
                    win.invoke_open_issue_url(url.into());
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_dpad_back(move || {
                let mut st = state.borrow_mut();
                st.dpad_history.push("back".to_string());
                st.rail_focused = true;
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_surface(move |idx| {
                let mut st = state.borrow_mut();
                if let Ok(u) = usize::try_from(idx) {
                    st.rail_index = u.min(4);
                    st.active_surface = TvSurface::from_index(st.rail_index);
                    st.rail_focused = true;
                }
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_activate_action(move |idx| {
                let pending_url = {
                    let mut st = state.borrow_mut();
                    let mut cfg = config.borrow_mut();
                    let url = if let Ok(u) = usize::try_from(idx) {
                        st.rail_focused = false;
                        st.content_focus_index = u;
                        activate_content_item(&mut st, &mut cfg)
                    } else {
                        None
                    };
                    if let Some(win) = weak.upgrade() {
                        sync_tv_state(&win, &cfg, &st);
                    }
                    url
                };
                if let Some(url) = pending_url
                    && let Some(win) = weak.upgrade()
                {
                    win.invoke_open_issue_url(url.into());
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_select_locale(move |idx| {
                config.borrow_mut().locale = TvLocale::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &state.borrow());
                }
            });
        }
    }

    fn bind_diagnostics_callbacks(&self) {
        let w = &self.window;

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_toggle_diagnostics_consent(move |consented| {
                let mut st = state.borrow_mut();
                apply_tv_consent(&mut st, consented);
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &st);
                }
            });
        }

        {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            w.on_export_diagnostics(move || {
                let mut st = state.borrow_mut();
                let cfg = config.borrow();
                run_tv_export_diagnostics(&mut st, cfg.locale);
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &cfg, &st);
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

        for (is_feedback, bind_report) in [(false, true), (true, false)] {
            let weak = w.as_weak();
            let state = Rc::clone(&self.state);
            let config = Rc::clone(&self.config);
            let kind = if is_feedback {
                IssueReportKind::Feedback
            } else {
                IssueReportKind::BugReport
            };
            let handler = move || {
                let pending_url = {
                    let mut st = state.borrow_mut();
                    let cfg = config.borrow();
                    let url = run_tv_issue_report(&mut st, cfg.locale, kind);
                    if let Some(win) = weak.upgrade() {
                        sync_tv_state(&win, &cfg, &st);
                    }
                    url
                };
                if let Some(url) = pending_url
                    && let Some(win) = weak.upgrade()
                {
                    win.invoke_open_issue_url(url.into());
                }
            };
            if bind_report {
                w.on_report_issue(handler);
            } else {
                w.on_send_feedback(handler);
            }
        }
    }
}

fn apply_tv_consent(state: &mut TvAppState, consented: bool) {
    state.diagnostics_consent_checked = consented;
    if !consented {
        state.diagnostics_export_path.clear();
    }
    state.diagnostics_feedback_text.clear();
    state.diagnostics_notice_warning = false;
}

fn run_tv_export_diagnostics(state: &mut TvAppState, locale: TvLocale) {
    let dest = state.diagnostics_export_dir.clone();
    let consented = state.diagnostics_consent_checked;
    match export_tv_diagnostic_bundle_for_state(state, &dest, consented) {
        Ok(path) => {
            let display = path.display().to_string();
            state.diagnostics_export_path.clone_from(&display);
            state.diagnostics_feedback_text =
                format!("{}: {display}", t(locale, TvTextKey::ExportedBundleLabel));
            state.diagnostics_notice_warning = false;
        }
        Err(DiagnosticExportError::ConsentRequired) => {
            state.diagnostics_export_path.clear();
            state.diagnostics_feedback_text = t(locale, TvTextKey::ConsentRequiredHint).to_string();
            state.diagnostics_notice_warning = true;
        }
        Err(err) => {
            state.diagnostics_export_path.clear();
            state.diagnostics_feedback_text = format!("Export failed: {err}");
            state.diagnostics_notice_warning = true;
        }
    }
}

fn run_tv_issue_report(
    state: &mut TvAppState,
    locale: TvLocale,
    kind: IssueReportKind,
) -> Option<String> {
    match build_tv_issue_report_url(state, kind) {
        Ok(url) => {
            state.last_issue_url.clone_from(&url);
            state.diagnostics_feedback_text = t(locale, TvTextKey::IssueUrlReadyLabel).to_string();
            state.diagnostics_notice_warning = false;
            let short_fallback = match kind {
                IssueReportKind::BugReport => ISSUE_BUG_TEMPLATE_SHORT_URL,
                IssueReportKind::Feedback => ISSUE_FEEDBACK_TEMPLATE_SHORT_URL,
            };
            if let Ok(png) = render_tv_qr_png(&url, 4) {
                state.issue_qr_payload.clone_from(&url);
                state.issue_qr_png = png;
            } else {
                state.issue_qr_payload = short_fallback.to_string();
                state.issue_qr_png = render_tv_qr_png(short_fallback, 4).unwrap_or_default();
            }
            Some(url)
        }
        Err(err) => {
            state.diagnostics_feedback_text = format!("Issue URL failed: {err}");
            state.diagnostics_notice_warning = true;
            None
        }
    }
}

fn content_item_count(state: &TvAppState) -> usize {
    match state.active_surface {
        TvSurface::ScreenViewer => 3,
        TvSurface::FileShelf => state.files.len().max(1),
        TvSurface::RemoteCursor | TvSurface::Pairing => 2,
        TvSurface::Settings => 6,
    }
}

fn activate_content_item(state: &mut TvAppState, config: &mut TvUiConfig) -> Option<String> {
    match state.active_surface {
        TvSurface::ScreenViewer => {
            match state.content_focus_index {
                0 => state.stream_playing = !state.stream_playing,
                1 => {
                    state.viewport_mode = match state.viewport_mode {
                        TvViewportMode::Embedded => TvViewportMode::Fullscreen,
                        TvViewportMode::Fullscreen => TvViewportMode::Embedded,
                    };
                }
                _ => {
                    state.stream_quality = match state.stream_quality.as_str() {
                        "Fastest" => "Smooth".to_string(),
                        "Smooth" => "Steady".to_string(),
                        _ => "Fastest".to_string(),
                    };
                }
            }
            None
        }
        TvSurface::FileShelf => {
            if let Some(file) = state.files.get_mut(state.content_focus_index) {
                file.accepted = true;
            }
            None
        }
        TvSurface::RemoteCursor => {
            if state.content_focus_index == 0 {
                state.last_click_count += 1;
            } else {
                state.cursor_speed = (state.cursor_speed % 3) + 1;
            }
            None
        }
        TvSurface::Pairing => {
            if state.content_focus_index == 0 {
                state.paired_confirmed = true;
            } else {
                let next = state
                    .sas_code
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<u32>()
                    .unwrap_or(619_304)
                    .wrapping_add(11_117)
                    % 900_000
                    + 100_000;
                state.sas_code = format!("{:03} {:03}", next / 1000, next % 1000);
                let addr: std::net::SocketAddr = ([192, 168, 1, 99], 47900).into();
                state.qr_payload = build_tv_pair_qr_uri(
                    "tv-livingroom-android",
                    SAMPLE_TV_FP,
                    addr,
                    &format!("{next:06}"),
                    1_796_512_000,
                );
            }
            None
        }
        TvSurface::Settings => match state.content_focus_index {
            0 => {
                let next = (config.locale.index() + 1) % 7;
                config.locale = TvLocale::from_index(next);
                None
            }
            1 => {
                config.overscan_safe = !config.overscan_safe;
                None
            }
            2 => {
                apply_tv_consent(state, !state.diagnostics_consent_checked);
                None
            }
            3 => {
                run_tv_export_diagnostics(state, config.locale);
                None
            }
            4 => run_tv_issue_report(state, config.locale, IssueReportKind::BugReport),
            _ => run_tv_issue_report(state, config.locale, IssueReportKind::Feedback),
        },
    }
}

pub(crate) fn sync_tv_state(win: &KonnextTvWindow, config: &TvUiConfig, state: &TvAppState) {
    apply_tv_strings_to_window(win, config.locale);

    win.set_status_text(state.status_text.as_str().into());
    win.set_overscan_safe(config.overscan_safe);
    win.set_locale_index(config.locale.index());
    win.set_active_surface(i32::try_from(state.active_surface.index()).unwrap_or(0));
    win.set_rail_focused(state.rail_focused);
    win.set_rail_index(i32::try_from(state.rail_index).unwrap_or(0));
    win.set_content_focus_index(i32::try_from(state.content_focus_index).unwrap_or(0));
    win.set_peer_name(state.peer_name.as_str().into());

    win.set_stream_resolution(state.stream_resolution.as_str().into());
    win.set_stream_quality(state.stream_quality.as_str().into());
    win.set_stream_playing(state.stream_playing);
    win.set_stream_fullscreen(state.viewport_mode == TvViewportMode::Fullscreen);

    let files_model: Vec<TvFileEntry> = state
        .files
        .iter()
        .map(|f| TvFileEntry {
            name: f.name.as_str().into(),
            sender: f.sender.as_str().into(),
            size_label: f.size_label.as_str().into(),
            verified: f.verified_blake3,
            accepted: f.accepted,
        })
        .collect();
    win.set_files(ModelRc::new(VecModel::from(files_model)));

    win.set_cursor_x(state.cursor_x);
    win.set_cursor_y(state.cursor_y);
    win.set_cursor_speed(i32::from(state.cursor_speed));
    win.set_click_count(i32::try_from(state.last_click_count).unwrap_or(i32::MAX));

    win.set_sas_code(state.sas_code.as_str().into());
    win.set_qr_image(render_tv_qr_image(&state.qr_payload, 4));
    win.set_paired_confirmed(state.paired_confirmed);

    win.set_diagnostics_consent_checked(state.diagnostics_consent_checked);
    win.set_diagnostics_export_path(state.diagnostics_export_path.as_str().into());
    win.set_diagnostics_feedback_text(state.diagnostics_feedback_text.as_str().into());
    win.set_diagnostics_notice_warning(state.diagnostics_notice_warning);
    win.set_redacted_diag_summary(build_tv_diagnostic_report_text(state).into());
    win.set_last_issue_url(state.last_issue_url.as_str().into());
    win.set_issue_qr_url(state.issue_qr_payload.as_str().into());
    win.set_issue_qr_image(render_tv_qr_image(&state.issue_qr_payload, 4));
}
