//! Remote Terminal (`Page::Terminal`) view: host opt-in policy, multi-tab sessions,
//! resize controls, keyboard input bar, and scrollable VT scrollback + screen grid.
//!
//! Self-contained over `TerminalViewState` and `TerminalMsg` (no `crate::state` dependency)
//! so the desktop integrator can embed `terminal::view(tokens, &self.terminal).map(Message::Terminal)`.

use iced::widget::{Space, button, column, container, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Background, Border, Color, Element, Fill, Font, Length, Theme};
use konnext_core::av_pty::{
    ClientSession, MAX_TERMINAL_SESSIONS_PER_PEER, SessionState, TerminalClient,
};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::terminal::MAX_PTY_DIMENSION;
use uuid::Uuid;

use crate::theme::ThemeTokens;

pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;
const PRESET_SIZES: [(u16, u16); 4] = [(80, 24), (100, 30), (120, 36), (132, 43)];

/// High-level availability of the active peer's terminal endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PeerTerminalStatus {
    #[default]
    NoPeer,
    PeerOffline {
        peer_name: String,
    },
    CapabilityMissing {
        peer_name: String,
    },
    HostDisabled {
        peer_name: String,
        reason: String,
    },
    Discovering {
        peer_name: String,
    },
    Error {
        peer_name: String,
        message: String,
    },
    Ready {
        peer_name: String,
    },
}

/// Snapshot of a single client-owned terminal tab ready for rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalTab {
    pub session_id: Uuid,
    pub title: String,
    pub state: SessionState,
    pub cols: u16,
    pub rows: u16,
    pub scrollback_lines: Vec<String>,
    pub screen_lines: Vec<String>,
    pub cursor: (usize, usize),
    pub cursor_visible: bool,
}

impl TerminalTab {
    #[must_use]
    pub fn from_client_session(session_id: Uuid, index: usize, session: &ClientSession) -> Self {
        let cols = u16::try_from(session.grid.cols()).unwrap_or(DEFAULT_COLS);
        let rows = u16::try_from(session.grid.rows()).unwrap_or(DEFAULT_ROWS);
        let scrollback_lines = session
            .grid
            .scrollback()
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect();
        let (cx, cy) = session.grid.cursor();
        let show_cursor = session.state == SessionState::Open && session.grid.cursor_visible();
        let screen_lines = session
            .grid
            .screen()
            .iter()
            .enumerate()
            .map(|(row_idx, cells)| render_screen_row(cells, row_idx == cy && show_cursor, cx))
            .collect();

        Self {
            session_id,
            title: format!("Shell {}", index + 1),
            state: session.state.clone(),
            cols,
            rows,
            scrollback_lines,
            screen_lines,
            cursor: (cx, cy),
            cursor_visible: session.grid.cursor_visible(),
        }
    }

    #[must_use]
    pub fn status_label(&self) -> String {
        match &self.state {
            SessionState::Pending => "Opening…".to_owned(),
            SessionState::Open => format!("Live {}×{}", self.cols, self.rows),
            SessionState::Denied(_) => "Denied by Host".to_owned(),
            SessionState::Closed(Some(code)) => format!("Exited ({code})"),
            SessionState::Closed(None) => "Closed".to_owned(),
        }
    }
}

fn render_screen_row(
    cells: &[konnext_core::av_pty::vt::Cell],
    with_cursor: bool,
    cursor_col: usize,
) -> String {
    if !with_cursor {
        return cells
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_owned();
    }
    let mut out = String::with_capacity(cells.len() + 4);
    for (idx, cell) in cells.iter().enumerate() {
        if idx == cursor_col {
            if cell.ch == ' ' {
                out.push('\u{2588}');
            } else {
                out.push('[');
                out.push(cell.ch);
                out.push(']');
            }
        } else {
            out.push(cell.ch);
        }
    }
    out.trim_end().to_owned()
}

/// Complete UI model for the Terminal screen.
#[derive(Debug, Clone)]
pub struct TerminalViewState {
    pub allow_incoming_terminal: bool,
    pub hosted_session_count: usize,
    pub peer_status: PeerTerminalStatus,
    pub tabs: Vec<TerminalTab>,
    pub active_tab: Option<Uuid>,
    pub input_draft: String,
    pub cols_draft: String,
    pub rows_draft: String,
    pub resize_error: Option<String>,
    pub ssh_bind_addr: String,
    pub ssh_port_draft: String,
    pub ssh_installed: bool,
    pub ssh_status_note: Option<String>,
    pub locale: Locale,
}

impl Default for TerminalViewState {
    fn default() -> Self {
        Self {
            allow_incoming_terminal: false,
            hosted_session_count: 0,
            peer_status: PeerTerminalStatus::NoPeer,
            tabs: Vec::new(),
            active_tab: None,
            input_draft: String::new(),
            cols_draft: DEFAULT_COLS.to_string(),
            rows_draft: DEFAULT_ROWS.to_string(),
            resize_error: None,
            ssh_bind_addr: "127.0.0.1".to_string(),
            ssh_port_draft: "22".to_string(),
            ssh_installed: false,
            ssh_status_note: None,
            locale: Locale::En,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlKey {
    CtrlC,
    CtrlD,
    Tab,
    Escape,
}

impl ControlKey {
    #[must_use]
    pub const fn as_bytes(&self) -> &'static [u8] {
        match self {
            Self::CtrlC => b"\x03",
            Self::CtrlD => b"\x04",
            Self::Tab => b"\t",
            Self::Escape => b"\x1b",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalMsg {
    OpenSearch,
    ToggleAllowIncoming(bool),
    TerminateHostedSessions,
    OpenSession,
    SelectTab(Uuid),
    CloseTab(Uuid),
    InputChanged(String),
    SendInputLine,
    SendControl(ControlKey),
    ColsDraftChanged(String),
    RowsDraftChanged(String),
    ApplyResize,
    SelectPresetSize(u16, u16),
    Retry,
    DismissError,
    SshBindAddressChanged(String),
    SshPortChanged(String),
    InstallSshConfig,
    RemoveSshConfig,
    CopySshCommand,
}

/// Side-effect requested from `konnext-core` / transport by `TerminalViewState::update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalAction {
    OpenSearch,
    SetAllowIncoming(bool),
    TerminateHostedSessions,
    OpenSession {
        cols: u16,
        rows: u16,
    },
    CloseSession(Uuid),
    SendInput {
        session_id: Uuid,
        bytes: Vec<u8>,
    },
    ResizeSession {
        session_id: Uuid,
        cols: u16,
        rows: u16,
    },
    RetryConnection,
    InstallSshConfig {
        bind_addr: String,
        port: u16,
    },
    RemoveSshConfig,
    CopySshCommand(String),
}

impl TerminalViewState {
    /// Refresh tab list from `TerminalClient`, preserving the selected tab when still present.
    pub fn sync_from_client(&mut self, client: &TerminalClient) {
        self.tabs = client
            .sessions()
            .enumerate()
            .map(|(idx, (id, sess))| TerminalTab::from_client_session(id, idx, sess))
            .collect();
        if self
            .active_tab
            .is_none_or(|id| !self.tabs.iter().any(|t| t.session_id == id))
        {
            self.active_tab = self.tabs.first().map(|t| t.session_id);
        }
        if let Some((cols, rows)) = self.selected_tab().map(|t| (t.cols, t.rows)) {
            self.cols_draft = cols.to_string();
            self.rows_draft = rows.to_string();
        }
    }

    #[must_use]
    pub fn selected_tab(&self) -> Option<&TerminalTab> {
        let id = self.active_tab?;
        self.tabs.iter().find(|t| t.session_id == id)
    }

    #[must_use]
    pub fn at_session_limit(&self) -> bool {
        let active_count = self
            .tabs
            .iter()
            .filter(|t| matches!(t.state, SessionState::Pending | SessionState::Open))
            .count();
        active_count >= MAX_TERMINAL_SESSIONS_PER_PEER
    }

    #[must_use]
    pub fn can_open_session(&self) -> bool {
        matches!(
            self.peer_status,
            PeerTerminalStatus::Ready { .. } | PeerTerminalStatus::HostDisabled { .. }
        ) && !self.at_session_limit()
    }

    pub fn update(&mut self, msg: TerminalMsg) -> Option<TerminalAction> {
        match msg {
            TerminalMsg::OpenSearch => Some(TerminalAction::OpenSearch),
            TerminalMsg::ToggleAllowIncoming(on) => {
                self.allow_incoming_terminal = on;
                if !on {
                    self.hosted_session_count = 0;
                }
                Some(TerminalAction::SetAllowIncoming(on))
            }
            TerminalMsg::TerminateHostedSessions => {
                self.hosted_session_count = 0;
                Some(TerminalAction::TerminateHostedSessions)
            }
            TerminalMsg::OpenSession => self.open_requested_session(),
            TerminalMsg::SelectTab(id) => {
                if let Some((cols, rows)) = self
                    .tabs
                    .iter()
                    .find(|t| t.session_id == id)
                    .map(|t| (t.cols, t.rows))
                {
                    self.active_tab = Some(id);
                    self.cols_draft = cols.to_string();
                    self.rows_draft = rows.to_string();
                    self.resize_error = None;
                }
                None
            }
            TerminalMsg::CloseTab(id) => {
                self.tabs.retain(|t| t.session_id != id);
                if self.active_tab == Some(id) {
                    self.active_tab = self.tabs.first().map(|t| t.session_id);
                }
                Some(TerminalAction::CloseSession(id))
            }
            TerminalMsg::InputChanged(val) => {
                self.input_draft = val;
                None
            }
            TerminalMsg::SendInputLine => self.submit_input_line(),
            TerminalMsg::SendControl(ctrl) => {
                let tab = self.selected_tab()?;
                if tab.state != SessionState::Open {
                    return None;
                }
                Some(TerminalAction::SendInput {
                    session_id: tab.session_id,
                    bytes: ctrl.as_bytes().to_vec(),
                })
            }
            TerminalMsg::ColsDraftChanged(v) => {
                self.cols_draft = v;
                self.resize_error = None;
                None
            }
            TerminalMsg::RowsDraftChanged(v) => {
                self.rows_draft = v;
                self.resize_error = None;
                None
            }
            TerminalMsg::ApplyResize => self.apply_custom_resize(),
            TerminalMsg::SelectPresetSize(cols, rows) => self.apply_dimensions(cols, rows),
            TerminalMsg::Retry => Some(TerminalAction::RetryConnection),
            TerminalMsg::DismissError => {
                if let PeerTerminalStatus::Error { peer_name, .. } = &self.peer_status {
                    self.peer_status = PeerTerminalStatus::Ready {
                        peer_name: peer_name.clone(),
                    };
                }
                None
            }
            TerminalMsg::SshBindAddressChanged(addr) => {
                self.ssh_bind_addr = addr;
                None
            }
            TerminalMsg::SshPortChanged(port) => {
                self.ssh_port_draft = port;
                None
            }
            TerminalMsg::InstallSshConfig => {
                let port = self.ssh_port_draft.trim().parse::<u16>().unwrap_or(22);
                Some(TerminalAction::InstallSshConfig {
                    bind_addr: self.ssh_bind_addr.clone(),
                    port,
                })
            }
            TerminalMsg::RemoveSshConfig => Some(TerminalAction::RemoveSshConfig),
            TerminalMsg::CopySshCommand => {
                Some(TerminalAction::CopySshCommand("ssh konnext".to_string()))
            }
        }
    }

    fn open_requested_session(&self) -> Option<TerminalAction> {
        if !self.can_open_session() {
            return None;
        }
        let cols = parse_dim(&self.cols_draft).unwrap_or(DEFAULT_COLS);
        let rows = parse_dim(&self.rows_draft).unwrap_or(DEFAULT_ROWS);
        Some(TerminalAction::OpenSession { cols, rows })
    }

    fn submit_input_line(&mut self) -> Option<TerminalAction> {
        let tab = self.selected_tab()?;
        if tab.state != SessionState::Open {
            return None;
        }
        let session_id = tab.session_id;
        let mut bytes = std::mem::take(&mut self.input_draft).into_bytes();
        bytes.push(b'\r');
        Some(TerminalAction::SendInput { session_id, bytes })
    }

    fn apply_custom_resize(&mut self) -> Option<TerminalAction> {
        let Some(cols) = parse_dim(&self.cols_draft) else {
            self.resize_error = Some(format!("Columns must be 1..={MAX_PTY_DIMENSION}."));
            return None;
        };
        let Some(rows) = parse_dim(&self.rows_draft) else {
            self.resize_error = Some(format!("Rows must be 1..={MAX_PTY_DIMENSION}."));
            return None;
        };
        self.apply_dimensions(cols, rows)
    }

    fn apply_dimensions(&mut self, cols: u16, rows: u16) -> Option<TerminalAction> {
        let id = self.active_tab?;
        let tab = self.tabs.iter_mut().find(|t| t.session_id == id)?;
        if tab.state != SessionState::Open {
            return None;
        }
        tab.cols = cols;
        tab.rows = rows;
        self.cols_draft = cols.to_string();
        self.rows_draft = rows.to_string();
        self.resize_error = None;
        Some(TerminalAction::ResizeSession {
            session_id: id,
            cols,
            rows,
        })
    }
}

fn parse_dim(raw: &str) -> Option<u16> {
    let val: u16 = raw.trim().parse().ok()?;
    (1..=MAX_PTY_DIMENSION).contains(&val).then_some(val)
}

#[must_use]
pub fn view(tokens: ThemeTokens, model: &TerminalViewState) -> Element<'_, TerminalMsg> {
    let locale = model.locale;
    let header = page_header(
        tokens,
        t(locale, TextKey::NavTerminal),
        t(locale, TextKey::SubTerminal),
    );
    let host_policy = view_host_policy(tokens, model);
    let ssh_helper = view_ssh_helper(tokens, model);
    let remote_section = view_remote_section(tokens, model);

    scrollable(column![header, host_policy, ssh_helper, remote_section].spacing(14))
        .height(Fill)
        .into()
}

fn view_ssh_helper(tokens: ThemeTokens, model: &TerminalViewState) -> Element<'_, TerminalMsg> {
    let locale = model.locale;
    let status_badge = if model.ssh_installed {
        badge(
            tokens,
            t(locale, TextKey::SshInstalledBadge),
            tokens.success,
        )
    } else {
        badge(
            tokens,
            t(locale, TextKey::SshNotInstalledBadge),
            tokens.text_muted,
        )
    };
    section_card(
        tokens,
        Some(t(locale, TextKey::SshHelperSection)),
        vec![settings_row(
            tokens,
            "Host konnext (~/.ssh/config)",
            model.ssh_status_note.as_deref().unwrap_or(
                "Manage managed `Host konnext` block validated against private/loopback endpoints.",
            ),
            row![
                status_badge,
                text_input("127.0.0.1", &model.ssh_bind_addr)
                    .on_input(TerminalMsg::SshBindAddressChanged)
                    .width(120),
                text_input("22", &model.ssh_port_draft)
                    .on_input(TerminalMsg::SshPortChanged)
                    .width(64),
                primary_btn(
                    tokens,
                    t(locale, TextKey::SshInstallAction),
                    Some(TerminalMsg::InstallSshConfig),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::SshRemoveAction),
                    Some(TerminalMsg::RemoveSshConfig),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::Copy),
                    Some(TerminalMsg::CopySshCommand),
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )],
    )
}

fn view_host_policy(tokens: ThemeTokens, model: &TerminalViewState) -> Element<'_, TerminalMsg> {
    let toggle_badge = if model.allow_incoming_terminal {
        badge(tokens, "Incoming Allowed", tokens.warning)
    } else {
        badge(tokens, "Off by Default", tokens.success)
    };
    let hosted_trailing: Element<'_, TerminalMsg> = if model.hosted_session_count > 0 {
        row![
            badge(
                tokens,
                format!("{} live", model.hosted_session_count),
                tokens.warning
            ),
            secondary_btn(
                tokens,
                "Terminate All",
                Some(TerminalMsg::TerminateHostedSessions)
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    } else {
        badge(tokens, "0 active", tokens.text_muted)
    };

    section_card(
        tokens,
        Some("This Device (Host Policy)"),
        vec![
            settings_row(
                tokens,
                "Allow incoming terminal sessions",
                "Requires both this toggle and an explicit Terminal capability grant for the peer.",
                row![
                    toggle_badge,
                    toggler(model.allow_incoming_terminal)
                        .on_toggle(TerminalMsg::ToggleAllowIncoming),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                "Hosted login shells",
                format!(
                    "Host spawns the local login shell (max {MAX_TERMINAL_SESSIONS_PER_PEER} per peer, 32 KiB chunks)."
                ),
                hosted_trailing,
            ),
        ],
    )
}

fn view_remote_section(tokens: ThemeTokens, model: &TerminalViewState) -> Element<'_, TerminalMsg> {
    match &model.peer_status {
        PeerTerminalStatus::NoPeer => state_banner_card(
            tokens,
            badge(tokens, "No Connected Peer", tokens.text_muted),
            "Pair and connect a desk to open a remote shell",
            "Select a paired peer on Connection. Remote shells stay off until both sides opt in.",
            None,
        ),
        PeerTerminalStatus::PeerOffline { peer_name } => state_banner_card(
            tokens,
            badge(tokens, "Paired (Offline)", tokens.text_muted),
            format!("{peer_name} is currently offline"),
            "Reconnect the peer on Connection to request a terminal session.",
            Some(secondary_btn(tokens, "Retry", Some(TerminalMsg::Retry))),
        ),
        PeerTerminalStatus::Discovering { peer_name } => state_banner_card(
            tokens,
            badge(tokens, "Connecting…", tokens.accent),
            format!("Checking terminal access on {peer_name}…"),
            "Verifying pinned mutual-TLS session and peer capability grants.",
            None,
        ),
        PeerTerminalStatus::CapabilityMissing { peer_name } => state_banner_card(
            tokens,
            badge(tokens, "Permission Required", tokens.warning),
            format!("{peer_name} has not granted the Terminal capability"),
            "Terminal is excluded from default desk permissions. Grant Terminal on the remote peer and enable incoming sessions.",
            Some(secondary_btn(
                tokens,
                "Check Again",
                Some(TerminalMsg::Retry),
            )),
        ),
        PeerTerminalStatus::HostDisabled { peer_name, reason } => state_banner_card(
            tokens,
            badge(tokens, "Disabled by Host", tokens.warning),
            format!("Incoming terminal is disabled on {peer_name}"),
            format!(
                "Host response: {reason}. Enable 'Allow incoming terminal sessions' on {peer_name} and try again."
            ),
            Some(primary_btn(
                tokens,
                "Request Session Again",
                model.can_open_session().then_some(TerminalMsg::OpenSession),
            )),
        ),
        PeerTerminalStatus::Error { peer_name, message } => state_banner_card(
            tokens,
            badge(tokens, "Connection Error", tokens.danger),
            format!("Terminal session error with {peer_name}"),
            message.as_str(),
            Some(action_pair(
                tokens,
                primary_btn(tokens, "Retry", Some(TerminalMsg::Retry)),
                secondary_btn(tokens, "Dismiss", Some(TerminalMsg::DismissError)),
            )),
        ),
        PeerTerminalStatus::Ready { peer_name } => view_ready_workspace(tokens, model, peer_name),
    }
}

fn state_banner_card<'a>(
    tokens: ThemeTokens,
    status_pill: Element<'a, TerminalMsg>,
    title: impl Into<String>,
    detail: impl Into<String>,
    actions: Option<Element<'a, TerminalMsg>>,
) -> Element<'a, TerminalMsg> {
    let mut body = column![
        row![
            text(title.into()).size(15),
            Space::new().width(Fill),
            status_pill,
        ]
        .align_y(Alignment::Center),
        text(detail.into()).size(13).color(tokens.text_muted),
    ]
    .spacing(8);
    if let Some(act) = actions {
        body = body.push(act);
    }
    card(tokens, body)
}

fn view_ready_workspace<'a>(
    tokens: ThemeTokens,
    model: &'a TerminalViewState,
    peer_name: &'a str,
) -> Element<'a, TerminalMsg> {
    if model.tabs.is_empty() {
        return state_banner_card(
            tokens,
            badge(tokens, format!("Connected to {peer_name}"), tokens.success),
            "No open terminal sessions",
            format!(
                "Open a login shell on {peer_name}. Up to {MAX_TERMINAL_SESSIONS_PER_PEER} concurrent tabs are supported."
            ),
            Some(primary_btn(
                tokens,
                "Open Terminal",
                Some(TerminalMsg::OpenSession),
            )),
        );
    }

    let tab_bar = view_tab_bar(tokens, model, peer_name);
    let Some(active) = model.selected_tab() else {
        return tab_bar;
    };
    let resize_bar = view_resize_bar(tokens, model, active);
    let viewport = view_terminal_viewport(tokens, active);
    let input_bar = view_input_bar(tokens, model, active);

    column![tab_bar, resize_bar, viewport, input_bar]
        .spacing(10)
        .into()
}

fn view_tab_bar<'a>(
    tokens: ThemeTokens,
    model: &'a TerminalViewState,
    peer_name: &'a str,
) -> Element<'a, TerminalMsg> {
    let mut tabs_row = row![].spacing(6).align_y(Alignment::Center);
    for tab in &model.tabs {
        let is_selected = model.active_tab == Some(tab.session_id);
        let id = tab.session_id;
        let select_btn = button(
            row![
                text(&tab.title).size(13),
                text(tab.status_label()).size(11).color(tokens.text_muted),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([6, 10])
        .style(move |_, status| tokens.nav_button_style(is_selected, status))
        .on_press(TerminalMsg::SelectTab(id));

        let close_btn = secondary_btn(tokens, "Close", Some(TerminalMsg::CloseTab(id)));
        tabs_row = tabs_row.push(
            row![select_btn, close_btn]
                .spacing(3)
                .align_y(Alignment::Center),
        );
    }

    let trailing: Element<'_, TerminalMsg> = if model.at_session_limit() {
        row![
            badge(
                tokens,
                format!("Limit {MAX_TERMINAL_SESSIONS_PER_PEER}/{MAX_TERMINAL_SESSIONS_PER_PEER}"),
                tokens.warning
            ),
            primary_btn(tokens, "New Tab", None),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    } else {
        row![
            badge(tokens, peer_name.to_owned(), tokens.success),
            primary_btn(tokens, "New Tab", Some(TerminalMsg::OpenSession)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    };

    card(
        tokens,
        row![tabs_row, Space::new().width(Fill), trailing]
            .spacing(10)
            .align_y(Alignment::Center),
    )
}

fn view_resize_bar<'a>(
    tokens: ThemeTokens,
    model: &'a TerminalViewState,
    active: &'a TerminalTab,
) -> Element<'a, TerminalMsg> {
    let is_open = active.state == SessionState::Open;
    let mut presets = row![text("Size").size(12).color(tokens.text_muted)]
        .spacing(6)
        .align_y(Alignment::Center);
    for (cols, rows) in PRESET_SIZES {
        let label = format!("{cols}×{rows}");
        let msg = is_open.then_some(TerminalMsg::SelectPresetSize(cols, rows));
        presets = presets.push(secondary_btn(tokens, label, msg));
    }

    let custom = row![
        text_input("Cols", &model.cols_draft)
            .on_input(TerminalMsg::ColsDraftChanged)
            .width(68),
        text("×").size(13).color(tokens.text_muted),
        text_input("Rows", &model.rows_draft)
            .on_input(TerminalMsg::RowsDraftChanged)
            .width(68),
        secondary_btn(
            tokens,
            "Resize",
            is_open.then_some(TerminalMsg::ApplyResize)
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let mut content = column![
        row![presets, Space::new().width(Fill), custom]
            .spacing(10)
            .align_y(Alignment::Center)
    ]
    .spacing(6);
    if let Some(err) = &model.resize_error {
        content = content.push(text(err.as_str()).size(12).color(tokens.danger));
    }
    card(tokens, content)
}

fn view_session_banner(
    tokens: ThemeTokens,
    state: &SessionState,
) -> Option<Element<'_, TerminalMsg>> {
    match state {
        SessionState::Pending => Some(
            row![
                badge(tokens, "Opening…", tokens.accent),
                text("Waiting for host approval and login shell startup…")
                    .size(12)
                    .color(tokens.text_muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ),
        SessionState::Denied(reason) => Some(
            row![
                badge(tokens, "Denied by Host", tokens.danger),
                text(format!("Session refused: {reason}"))
                    .size(12)
                    .color(tokens.text_primary)
                    .width(Fill),
                secondary_btn(tokens, "New Session", Some(TerminalMsg::OpenSession)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        ),
        SessionState::Closed(code) => {
            let detail = match code {
                Some(c) => format!("Shell exited with status {c}. Scrollback remains readable."),
                None => "Shell terminated. Scrollback remains readable.".to_owned(),
            };
            Some(
                row![
                    badge(tokens, "Ended", tokens.text_muted),
                    text(detail).size(12).color(tokens.text_muted).width(Fill),
                    secondary_btn(tokens, "Reopen", Some(TerminalMsg::OpenSession)),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
            )
        }
        SessionState::Open => None,
    }
}

fn view_terminal_viewport(tokens: ThemeTokens, active: &TerminalTab) -> Element<'_, TerminalMsg> {
    let state_banner = view_session_banner(tokens, &active.state);

    let meta = format!(
        "{} scrollback lines • {}×{} grid • cursor ({}, {})",
        active.scrollback_lines.len(),
        active.cols,
        active.rows,
        active.cursor.0,
        active.cursor.1,
    );

    let mut lines_col = column![].spacing(2).width(Fill);
    for line in &active.scrollback_lines {
        lines_col = lines_col.push(
            text(line.as_str())
                .font(Font::MONOSPACE)
                .size(12)
                .color(tokens.text_muted),
        );
    }
    for line in &active.screen_lines {
        let display = if line.is_empty() { " " } else { line.as_str() };
        lines_col = lines_col.push(
            text(display)
                .font(Font::MONOSPACE)
                .size(13)
                .color(tokens.text_primary),
        );
    }

    let surface = container(scrollable(lines_col).height(Length::Fixed(280.0)))
        .padding(12)
        .width(Fill)
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(tokens.window_bg)),
            text_color: Some(tokens.text_primary),
            border: Border {
                color: tokens.border_color,
                width: 1.0,
                radius: tokens.metrics.control_radius.into(),
            },
            ..Default::default()
        });

    let mut outer = column![text(meta).size(11).color(tokens.text_muted)].spacing(8);
    if let Some(banner) = state_banner {
        outer = outer.push(banner);
    }
    outer = outer.push(surface);
    card(tokens, outer)
}

fn view_input_bar<'a>(
    tokens: ThemeTokens,
    model: &'a TerminalViewState,
    active: &'a TerminalTab,
) -> Element<'a, TerminalMsg> {
    let is_open = active.state == SessionState::Open;
    let mut input = text_input("Type shell command and press Enter…", &model.input_draft)
        .font(Font::MONOSPACE)
        .width(Fill);
    if is_open {
        input = input
            .on_input(TerminalMsg::InputChanged)
            .on_submit(TerminalMsg::SendInputLine);
    }

    let send_btn = primary_btn(
        tokens,
        "Send",
        is_open.then_some(TerminalMsg::SendInputLine),
    );
    let quick_keys = row![
        secondary_btn(
            tokens,
            "Ctrl+C",
            is_open.then_some(TerminalMsg::SendControl(ControlKey::CtrlC)),
        ),
        secondary_btn(
            tokens,
            "Ctrl+D",
            is_open.then_some(TerminalMsg::SendControl(ControlKey::CtrlD)),
        ),
        secondary_btn(
            tokens,
            "Tab",
            is_open.then_some(TerminalMsg::SendControl(ControlKey::Tab)),
        ),
        secondary_btn(
            tokens,
            "Esc",
            is_open.then_some(TerminalMsg::SendControl(ControlKey::Escape)),
        ),
    ]
    .spacing(6);

    card(
        tokens,
        row![input, send_btn, quick_keys]
            .spacing(8)
            .align_y(Alignment::Center),
    )
}

// --- Kit-identical local primitives typed over `TerminalMsg` ---

fn card<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, TerminalMsg>>,
) -> Element<'a, TerminalMsg> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

fn hairline<'a>(tokens: ThemeTokens) -> Element<'a, TerminalMsg> {
    let color = tokens.border_color;
    container(Space::new().height(1))
        .width(Fill)
        .height(1)
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(color)),
            ..Default::default()
        })
        .into()
}

fn page_header<'a>(
    tokens: ThemeTokens,
    title: &'a str,
    subtitle: &'a str,
) -> Element<'a, TerminalMsg> {
    let left = column![
        text(title).size(24),
        text(subtitle).size(13).color(tokens.text_muted),
    ]
    .spacing(4);

    let search_pill = button(
        row![
            text("Search").size(13).color(tokens.text_muted),
            keycap_pill(tokens, "Ctrl"),
            keycap_pill(tokens, "K"),
        ]
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([6, 10])
    .style(move |_, status| tokens.secondary_button_style(status))
    .on_press(TerminalMsg::OpenSearch);

    row![left.width(Fill), search_pill]
        .align_y(Alignment::Center)
        .spacing(12)
        .into()
}

fn keycap_pill<'a>(tokens: ThemeTokens, label: &'static str) -> Element<'a, TerminalMsg> {
    container(text(label).size(11).color(tokens.text_muted))
        .padding([2, 6])
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(tokens.window_bg)),
            border: Border {
                color: tokens.border_color,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn section_card<'a>(
    tokens: ThemeTokens,
    heading: Option<&'a str>,
    rows: Vec<Element<'a, TerminalMsg>>,
) -> Element<'a, TerminalMsg> {
    let mut stacked: Vec<Element<'a, TerminalMsg>> = Vec::with_capacity(rows.len() * 2);
    for (idx, item) in rows.into_iter().enumerate() {
        if idx > 0 {
            stacked.push(hairline(tokens));
        }
        stacked.push(container(item).padding([12, 16]).width(Fill).into());
    }
    let body = container(column(stacked))
        .width(Fill)
        .style(move |_| tokens.card_style());

    if let Some(title) = heading {
        column![text(title).size(13).color(tokens.text_muted), body]
            .spacing(6)
            .width(Fill)
            .into()
    } else {
        body.into()
    }
}

fn settings_row<'a>(
    tokens: ThemeTokens,
    title: impl Into<String>,
    description: impl Into<String>,
    trailing: impl Into<Element<'a, TerminalMsg>>,
) -> Element<'a, TerminalMsg> {
    let left = column![
        text(title.into()).size(14),
        text(description.into()).size(12).color(tokens.text_muted),
    ]
    .spacing(2);
    row![left.width(Fill), trailing.into()]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
}

fn primary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<TerminalMsg>,
) -> Element<'static, TerminalMsg> {
    let mut b = button(text(label.into()).size(13))
        .padding([7, 13])
        .style(move |_, status| tokens.primary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

fn secondary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<TerminalMsg>,
) -> Element<'static, TerminalMsg> {
    let mut b = button(text(label.into()).size(13))
        .padding([7, 13])
        .style(move |_, status| tokens.secondary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

fn badge(
    tokens: ThemeTokens,
    label: impl Into<String>,
    tint: Color,
) -> Element<'static, TerminalMsg> {
    container(text(label.into()).size(11).color(tint))
        .padding([2, 8])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

fn action_pair<'a>(
    tokens: ThemeTokens,
    primary: Element<'a, TerminalMsg>,
    secondary: Element<'a, TerminalMsg>,
) -> Element<'a, TerminalMsg> {
    if tokens.metrics.primary_action_leading {
        row![primary, secondary].spacing(8).into()
    } else {
        row![secondary, primary].spacing(8).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::wcag_contrast;
    use konnext_platform::theme::{ColorMode, DesktopStyle};
    use konnext_proto::identity::CertFingerprint;
    use konnext_proto::message::Envelope;
    use konnext_proto::terminal::{PtyOpenDecision, PtyOutput};

    fn all_profiles() -> Vec<ThemeTokens> {
        let styles = [
            DesktopStyle::GnomeAdwaita,
            DesktopStyle::KdeBreeze,
            DesktopStyle::WindowsFluent,
            DesktopStyle::MacOsHig,
        ];
        let modes = [ColorMode::Light, ColorMode::Dark];
        let mut out = Vec::with_capacity(8);
        for s in styles {
            for m in modes {
                out.push(ThemeTokens::for_profile(s, m, None, false));
            }
        }
        out
    }

    #[test]
    fn terminal_surface_meets_wcag_aa_across_all_native_palettes() {
        for tokens in all_profiles() {
            assert!(wcag_contrast(tokens.text_primary, tokens.window_bg) >= 4.5);
            assert!(wcag_contrast(tokens.text_muted, tokens.window_bg) >= 4.5);
            assert!(wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5);
            assert!(wcag_contrast(tokens.text_muted, tokens.card_bg) >= 4.5);
        }
    }

    #[test]
    fn builds_every_page_and_tab_state_across_all_eight_palettes() {
        let statuses = [
            PeerTerminalStatus::NoPeer,
            PeerTerminalStatus::PeerOffline {
                peer_name: "Desk-B".into(),
            },
            PeerTerminalStatus::Discovering {
                peer_name: "Desk-B".into(),
            },
            PeerTerminalStatus::CapabilityMissing {
                peer_name: "Desk-B".into(),
            },
            PeerTerminalStatus::HostDisabled {
                peer_name: "Desk-B".into(),
                reason: "terminal sharing is disabled on this device".into(),
            },
            PeerTerminalStatus::Error {
                peer_name: "Desk-B".into(),
                message: "QUIC stream reset".into(),
            },
            PeerTerminalStatus::Ready {
                peer_name: "Desk-B".into(),
            },
        ];

        for tokens in all_profiles() {
            for status in &statuses {
                let model = TerminalViewState {
                    peer_status: status.clone(),
                    ..TerminalViewState::default()
                };
                let _ = view(tokens, &model);
            }

            // Populate all 4 concurrent tabs across Pending / Open / Denied / Closed states.
            let mut rich = TerminalViewState {
                allow_incoming_terminal: true,
                hosted_session_count: 2,
                peer_status: PeerTerminalStatus::Ready {
                    peer_name: "Workstation".into(),
                },
                ..TerminalViewState::default()
            };
            let tab_states = [
                SessionState::Open,
                SessionState::Pending,
                SessionState::Denied("disabled on host".into()),
                SessionState::Closed(Some(0)),
            ];
            for (idx, st) in tab_states.into_iter().enumerate() {
                let id = Uuid::new_v4();
                if idx == 0 {
                    rich.active_tab = Some(id);
                }
                rich.tabs.push(TerminalTab {
                    session_id: id,
                    title: format!("Shell {}", idx + 1),
                    state: st,
                    cols: 80,
                    rows: 24,
                    scrollback_lines: vec!["$ uname -a".into()],
                    screen_lines: vec!["Linux konnext 6.12".into()],
                    cursor: (5, 0),
                    cursor_visible: true,
                });
            }
            let _ = view(tokens, &rich);
        }
    }

    #[test]
    fn syncs_scrollback_and_handles_input_resize_and_session_caps() {
        let peer = CertFingerprint([0xAB; 32]);
        let mut client = TerminalClient::new();
        let (id, _) = client.open(peer, 20, 3);
        client
            .handle(
                peer,
                &Envelope::PtyDecision(PtyOpenDecision {
                    session_id: id,
                    accepted: true,
                    reason: None,
                }),
            )
            .unwrap();
        client
            .handle(
                peer,
                &Envelope::PtyOutput(PtyOutput {
                    session_id: id,
                    seq: 1,
                    data: b"l0\r\nl1\r\nl2\r\nl3\r\nprompt$ ".to_vec(),
                }),
            )
            .unwrap();

        let mut ui = TerminalViewState {
            peer_status: PeerTerminalStatus::Ready {
                peer_name: "Host".into(),
            },
            ..TerminalViewState::default()
        };
        ui.sync_from_client(&client);
        assert_eq!(ui.active_tab, Some(id));
        let tab = ui.selected_tab().unwrap();
        assert_eq!(tab.scrollback_lines, vec!["l0", "l1"]);
        assert!(tab.screen_lines[2].contains("prompt$"));

        let _ = ui.update(TerminalMsg::InputChanged("echo ok".into()));
        assert_eq!(
            ui.update(TerminalMsg::SendInputLine),
            Some(TerminalAction::SendInput {
                session_id: id,
                bytes: b"echo ok\r".to_vec(),
            })
        );
        assert_eq!(ui.input_draft, "");
        assert_eq!(
            ui.update(TerminalMsg::SendControl(ControlKey::CtrlC)),
            Some(TerminalAction::SendInput {
                session_id: id,
                bytes: b"\x03".to_vec(),
            })
        );

        // Out-of-range custom resize is rejected with an inline error; valid preset succeeds.
        let _ = ui.update(TerminalMsg::ColsDraftChanged("0".into()));
        assert!(ui.update(TerminalMsg::ApplyResize).is_none());
        assert!(ui.resize_error.is_some());
        assert_eq!(
            ui.update(TerminalMsg::SelectPresetSize(120, 36)),
            Some(TerminalAction::ResizeSession {
                session_id: id,
                cols: 120,
                rows: 36,
            })
        );
        assert!(ui.resize_error.is_none());

        // Host toggle off zeroes hosted_session_count; session cap blocks 5th open.
        let _ = ui.update(TerminalMsg::ToggleAllowIncoming(true));
        ui.hosted_session_count = 2;
        assert_eq!(
            ui.update(TerminalMsg::ToggleAllowIncoming(false)),
            Some(TerminalAction::SetAllowIncoming(false))
        );
        assert_eq!(ui.hosted_session_count, 0);

        while ui.tabs.len() < MAX_TERMINAL_SESSIONS_PER_PEER {
            ui.tabs.push(tab_stub(SessionState::Open));
        }
        assert!(ui.at_session_limit());
        assert!(ui.update(TerminalMsg::OpenSession).is_none());
    }

    fn tab_stub(state: SessionState) -> TerminalTab {
        TerminalTab {
            session_id: Uuid::new_v4(),
            title: "Shell".into(),
            state,
            cols: 80,
            rows: 24,
            scrollback_lines: Vec::new(),
            screen_lines: vec![String::new(); 24],
            cursor: (0, 0),
            cursor_visible: true,
        }
    }
}
