use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::i18n::{TvLocale, apply_tv_strings_to_window};
use crate::qr::render_tv_qr_image;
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
                let mut st = state.borrow_mut();
                let mut cfg = config.borrow_mut();
                st.dpad_history.push("select".to_string());
                if st.rail_focused {
                    st.rail_focused = false;
                    st.content_focus_index = 0;
                } else {
                    activate_content_item(&mut st, &mut cfg);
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
                let mut st = state.borrow_mut();
                let mut cfg = config.borrow_mut();
                if let Ok(u) = usize::try_from(idx) {
                    st.rail_focused = false;
                    st.content_focus_index = u;
                    activate_content_item(&mut st, &mut cfg);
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
            w.on_select_locale(move |idx| {
                config.borrow_mut().locale = TvLocale::from_index(idx);
                if let Some(win) = weak.upgrade() {
                    sync_tv_state(&win, &config.borrow(), &state.borrow());
                }
            });
        }
    }
}

fn content_item_count(state: &TvAppState) -> usize {
    match state.active_surface {
        TvSurface::ScreenViewer => 3,
        TvSurface::FileShelf => state.files.len().max(1),
        TvSurface::RemoteCursor | TvSurface::Pairing | TvSurface::Settings => 2,
    }
}

fn activate_content_item(state: &mut TvAppState, config: &mut TvUiConfig) {
    match state.active_surface {
        TvSurface::ScreenViewer => match state.content_focus_index {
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
        },
        TvSurface::FileShelf => {
            if let Some(file) = state.files.get_mut(state.content_focus_index) {
                file.accepted = true;
            }
        }
        TvSurface::RemoteCursor => {
            if state.content_focus_index == 0 {
                state.last_click_count += 1;
            } else {
                state.cursor_speed = (state.cursor_speed % 3) + 1;
            }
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
        }
        TvSurface::Settings => {
            if state.content_focus_index == 0 {
                let next = (config.locale.index() + 1) % 7;
                config.locale = TvLocale::from_index(next);
            } else {
                config.overscan_safe = !config.overscan_safe;
            }
        }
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
}
