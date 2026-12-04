//! Mount page: serve a shared folder as a drive (host) and mount a peer's share (connect).
//!
//! Pure view over a plain data model: no `crate::state` dependency, the integrator maps
//! [`MountMsg`] into the app message type.

use std::fmt;

use iced::widget::{
    Space, button, column, container, pick_list, row, scrollable, text, text_input, toggler,
};
use iced::{Alignment, Background, Color, Element, Fill, Font, Theme};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::drive::MountProtocol;
use uuid::Uuid;

use crate::theme::ThemeTokens;

/// Display name of a mount protocol.
#[must_use]
pub const fn protocol_label(p: MountProtocol) -> &'static str {
    match p {
        MountProtocol::WebDav => "WebDAV",
        MountProtocol::Sftp => "SFTP",
        MountProtocol::Fuse => "FUSE",
    }
}

/// One-line explanation of what the protocol exposes.
#[must_use]
pub const fn protocol_hint(p: MountProtocol) -> &'static str {
    match p {
        MountProtocol::WebDav | MountProtocol::Sftp => {
            "Opens a TCP port on this device; every request needs the access token."
        }
        MountProtocol::Fuse => "Served over the encrypted Konnext session; no TCP port is opened.",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareChoice {
    pub folder_id: Uuid,
    pub name: String,
}

impl fmt::Display for ShareChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerChoice {
    /// Stable peer identifier (certificate fingerprint).
    pub id: String,
    pub name: String,
    pub online: bool,
}

impl fmt::Display for PeerChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.online {
            f.write_str(&self.name)
        } else {
            write!(f, "{} (offline)", self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostState {
    Stopped,
    Starting,
    Running { port: u16, token: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostModel {
    pub shares: Vec<ShareChoice>,
    pub selected: Option<Uuid>,
    pub protocol: MountProtocol,
    pub read_only: bool,
    pub state: HostState,
}

impl Default for HostModel {
    fn default() -> Self {
        Self {
            shares: Vec::new(),
            selected: None,
            protocol: MountProtocol::WebDav,
            read_only: true,
            state: HostState::Stopped,
        }
    }
}

impl HostModel {
    #[must_use]
    pub fn can_start(&self) -> bool {
        self.selected_share().is_some()
            && matches!(self.state, HostState::Stopped | HostState::Error(_))
    }

    #[must_use]
    pub fn is_locked(&self) -> bool {
        matches!(self.state, HostState::Starting | HostState::Running { .. })
    }

    #[must_use]
    pub fn selected_share(&self) -> Option<&ShareChoice> {
        let id = self.selected?;
        self.shares.iter().find(|s| s.folder_id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectState {
    Disconnected,
    Connecting,
    Mounted { mount_point: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectModel {
    pub peers: Vec<PeerChoice>,
    /// Selected [`PeerChoice::id`].
    pub selected_peer: Option<String>,
    pub protocol: MountProtocol,
    pub token: String,
    /// OS command that will run on Connect, rendered verbatim (built by the caller).
    pub command: Option<String>,
    pub state: ConnectState,
}

impl Default for ConnectModel {
    fn default() -> Self {
        Self {
            peers: Vec::new(),
            selected_peer: None,
            protocol: MountProtocol::WebDav,
            token: String::new(),
            command: None,
            state: ConnectState::Disconnected,
        }
    }
}

impl ConnectModel {
    #[must_use]
    pub fn selected_peer(&self) -> Option<&PeerChoice> {
        let id = self.selected_peer.as_deref()?;
        self.peers.iter().find(|p| p.id == id)
    }

    /// Why Connect is unavailable right now, or `None` when it can run.
    #[must_use]
    pub fn blocked_reason(&self) -> Option<&'static str> {
        match self.selected_peer() {
            None => Some("Choose a peer to mount from."),
            Some(p) if !p.online => Some("The selected peer is offline."),
            Some(_) if self.token.trim().is_empty() => {
                Some("Enter the access token shown on the host.")
            }
            Some(_) => None,
        }
    }

    #[must_use]
    pub fn can_connect(&self) -> bool {
        self.blocked_reason().is_none()
            && matches!(
                self.state,
                ConnectState::Disconnected | ConnectState::Error(_)
            )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountViewModel {
    /// Protocols this device can offer (e.g. FUSE is absent when unsupported).
    pub protocols: Vec<MountProtocol>,
    pub host: HostModel,
    pub connect: ConnectModel,
    pub loading: bool,
    /// Failure to load shares/peers; sections stay usable.
    pub error: Option<String>,
    pub locale: Locale,
}

impl Default for MountViewModel {
    fn default() -> Self {
        Self {
            protocols: vec![
                MountProtocol::WebDav,
                MountProtocol::Sftp,
                MountProtocol::Fuse,
            ],
            host: HostModel::default(),
            connect: ConnectModel::default(),
            loading: false,
            error: None,
            locale: Locale::En,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountMsg {
    SelectShare(Uuid),
    SetHostProtocol(MountProtocol),
    SetHostReadOnly(bool),
    StartHost,
    StopHost,
    RetryHost,
    CopyToken,
    /// Jump to Drive & Shared Folders to add a folder.
    OpenDrive,
    SelectPeer(String),
    SetConnectProtocol(MountProtocol),
    TokenChanged(String),
    Connect,
    Unmount,
    RetryConnect,
    /// Reload shares and peers after a load error.
    Reload,
}

#[must_use]
pub fn view(tokens: ThemeTokens, model: &MountViewModel) -> Element<'_, MountMsg> {
    let mut body = column![header(tokens, model.locale)].spacing(14);
    if let Some(err) = &model.error {
        body = body.push(error_card(
            tokens,
            "Shares and peers could not be loaded",
            err,
            "Retry",
            MountMsg::Reload,
        ));
    }
    if model.loading {
        body = body.push(card(
            tokens,
            placeholder(
                tokens,
                "Loading…",
                "Reading shared folders and paired peers.",
            ),
        ));
    } else {
        body = body
            .push(host_section(tokens, model))
            .push(connect_section(tokens, model));
    }
    scrollable(body).height(Fill).into()
}

fn header<'a>(tokens: ThemeTokens, locale: Locale) -> Element<'a, MountMsg> {
    column![
        text(t(locale, TextKey::NavMount)).size(24),
        text(t(locale, TextKey::SubMount))
            .size(13)
            .color(tokens.text_muted),
    ]
    .spacing(4)
    .into()
}

// ---- host ----

fn host_section(tokens: ThemeTokens, model: &MountViewModel) -> Element<'_, MountMsg> {
    let host = &model.host;
    if host.shares.is_empty() {
        return section(
            tokens,
            "Share a folder as a drive",
            vec![
                row![
                    placeholder(
                        tokens,
                        "No shared folders yet",
                        "Add a shared folder first, then serve it here for other devices to mount.",
                    ),
                    action_button(
                        tokens,
                        "Open Drive & Shared Folders",
                        false,
                        Some(MountMsg::OpenDrive)
                    ),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
                .into(),
            ],
        );
    }
    let mut rows = vec![
        host_share_row(tokens, host),
        labeled(
            tokens,
            "Protocol",
            protocol_hint(host.protocol),
            segmented(
                tokens,
                &model.protocols,
                host.protocol,
                !host.is_locked(),
                MountMsg::SetHostProtocol,
            ),
        ),
        labeled(
            tokens,
            "Read-only",
            "Peers can browse and copy files but not change them.",
            toggler(host.read_only)
                .on_toggle_maybe((!host.is_locked()).then_some(MountMsg::SetHostReadOnly))
                .size(18),
        ),
        host_state_row(tokens, host),
    ];
    if let HostState::Running { port, token } = &host.state {
        rows.push(token_row(tokens, host.protocol, *port, token));
    }
    section(tokens, "Share a folder as a drive", rows)
}

fn host_share_row(tokens: ThemeTokens, host: &HostModel) -> Element<'_, MountMsg> {
    let control: Element<'_, MountMsg> = if host.is_locked() {
        text(host.selected_share().map_or("", |s| s.name.as_str()))
            .size(13)
            .into()
    } else {
        pick_list(
            host.shares.as_slice(),
            host.selected_share(),
            |s: ShareChoice| MountMsg::SelectShare(s.folder_id),
        )
        .placeholder("Choose a shared folder")
        .into()
    };
    labeled(
        tokens,
        "Shared folder",
        "The folder other devices will see as a drive.",
        control,
    )
}

fn host_state_row(tokens: ThemeTokens, host: &HostModel) -> Element<'_, MountMsg> {
    match &host.state {
        HostState::Stopped => state_row(
            tokens,
            pill(tokens, "Not sharing", tokens.text_muted),
            host.selected
                .is_none()
                .then_some("Choose a shared folder to start."),
            action_button(
                tokens,
                "Start sharing",
                true,
                host.can_start().then_some(MountMsg::StartHost),
            ),
        ),
        HostState::Starting => state_row(
            tokens,
            pill(tokens, "Starting…", tokens.accent),
            Some("Opening the share and generating an access token."),
            action_button(tokens, "Start sharing", true, None),
        ),
        HostState::Running { .. } => state_row(
            tokens,
            pill(tokens, "Sharing", tokens.success),
            None,
            action_button(tokens, "Stop sharing", false, Some(MountMsg::StopHost)),
        ),
        HostState::Error(msg) => error_card(
            tokens,
            "The share could not be started",
            msg,
            "Retry",
            MountMsg::RetryHost,
        ),
    }
}

fn token_row(
    tokens: ThemeTokens,
    protocol: MountProtocol,
    port: u16,
    token: &str,
) -> Element<'_, MountMsg> {
    let port_text = if port == 0 {
        format!("{} · no TCP port", protocol_label(protocol))
    } else {
        format!("{} · port {port}", protocol_label(protocol))
    };
    row![
        column![
            text("Access token").size(14),
            text(token).size(13).font(Font::MONOSPACE),
            text(port_text).size(12).color(tokens.text_muted),
            text("Share this token only with the device you want to mount from.")
                .size(12)
                .color(tokens.text_muted),
        ]
        .spacing(4)
        .width(Fill),
        action_button(tokens, "Copy token", false, Some(MountMsg::CopyToken)),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

// ---- connect ----

fn connect_section(tokens: ThemeTokens, model: &MountViewModel) -> Element<'_, MountMsg> {
    let c = &model.connect;
    if c.peers.is_empty() {
        return section(
            tokens,
            "Mount a peer's share",
            vec![placeholder(
                tokens,
                "No paired peers",
                "Pair a device in Connection first, then mount the folders it shares.",
            )],
        );
    }
    let locked = !matches!(c.state, ConnectState::Disconnected | ConnectState::Error(_));
    let peer_control: Element<'_, MountMsg> =
        pick_list(c.peers.as_slice(), c.selected_peer(), |p: PeerChoice| {
            MountMsg::SelectPeer(p.id)
        })
        .placeholder("Choose a peer")
        .into();
    let mut token_input = text_input("Access token from the host", &c.token).secure(true);
    if !locked {
        token_input = token_input
            .on_input(MountMsg::TokenChanged)
            .on_submit_maybe(c.can_connect().then_some(MountMsg::Connect));
    }
    let rows = vec![
        labeled(
            tokens,
            "Peer",
            "The device whose share you want to mount.",
            peer_control,
        ),
        labeled(
            tokens,
            "Protocol",
            protocol_hint(c.protocol),
            segmented(
                tokens,
                &model.protocols,
                c.protocol,
                !locked,
                MountMsg::SetConnectProtocol,
            ),
        ),
        labeled(
            tokens,
            "Access token",
            "Shown on the host after it starts sharing.",
            token_input,
        ),
        command_row(tokens, c),
        connect_state_row(tokens, c),
    ];
    section(tokens, "Mount a peer's share", rows)
}

fn command_row(tokens: ThemeTokens, c: &ConnectModel) -> Element<'_, MountMsg> {
    let shown: Element<'_, MountMsg> = match &c.command {
        Some(cmd) => text(cmd.as_str()).size(12).font(Font::MONOSPACE).into(),
        None => text("Choose a peer and protocol to preview the command.")
            .size(12)
            .color(tokens.text_muted)
            .into(),
    };
    column![
        text("Command that will run").size(14),
        text("Konnext runs this on your device to mount the share.")
            .size(12)
            .color(tokens.text_muted),
        shown,
    ]
    .spacing(4)
    .into()
}

fn connect_state_row(tokens: ThemeTokens, c: &ConnectModel) -> Element<'_, MountMsg> {
    match &c.state {
        ConnectState::Disconnected => state_row(
            tokens,
            pill(tokens, "Not mounted", tokens.text_muted),
            c.blocked_reason(),
            action_button(
                tokens,
                "Connect",
                true,
                c.can_connect().then_some(MountMsg::Connect),
            ),
        ),
        ConnectState::Connecting => state_row(
            tokens,
            pill(tokens, "Connecting…", tokens.accent),
            Some("Asking the peer for the share and mounting it."),
            action_button(tokens, "Connect", true, None),
        ),
        ConnectState::Mounted { mount_point } => state_row(
            tokens,
            pill(tokens, "Mounted", tokens.success),
            Some(mount_point.as_str()),
            action_button(tokens, "Unmount", false, Some(MountMsg::Unmount)),
        ),
        ConnectState::Error(msg) => error_card(
            tokens,
            "The share could not be mounted",
            msg,
            "Retry",
            MountMsg::RetryConnect,
        ),
    }
}

// ---- local primitives ----

fn state_row<'a>(
    tokens: ThemeTokens,
    status: Element<'a, MountMsg>,
    hint: Option<&'a str>,
    action: Element<'a, MountMsg>,
) -> Element<'a, MountMsg> {
    let mut left = column![status].spacing(4);
    if let Some(h) = hint {
        left = left.push(text(h).size(12).color(tokens.text_muted));
    }
    row![left.width(Fill), action]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
}

fn labeled<'a>(
    tokens: ThemeTokens,
    title: &'a str,
    description: &'a str,
    control: impl Into<Element<'a, MountMsg>>,
) -> Element<'a, MountMsg> {
    column![
        column![
            text(title).size(14),
            text(description).size(12).color(tokens.text_muted)
        ]
        .spacing(2),
        control.into(),
    ]
    .spacing(8)
    .into()
}

fn segmented<'a>(
    tokens: ThemeTokens,
    protocols: &[MountProtocol],
    selected: MountProtocol,
    enabled: bool,
    on_select: fn(MountProtocol) -> MountMsg,
) -> Element<'a, MountMsg> {
    let buttons = protocols.iter().map(|&p| {
        let active = p == selected;
        let b = button(text(protocol_label(p)).size(13))
            .padding([6, 14])
            .style(move |_, status| {
                if active {
                    tokens.primary_button_style(status)
                } else {
                    tokens.secondary_button_style(status)
                }
            });
        Element::from(if enabled { b.on_press(on_select(p)) } else { b })
    });
    row(buttons).spacing(6).into()
}

fn error_card<'a>(
    tokens: ThemeTokens,
    title: &'a str,
    message: &'a str,
    retry_label: &'a str,
    retry: MountMsg,
) -> Element<'a, MountMsg> {
    card(
        tokens,
        row![
            column![
                row![pill(tokens, "Error", tokens.danger), text(title).size(14)]
                    .spacing(8)
                    .align_y(Alignment::Center),
                text(message).size(12).color(tokens.danger),
            ]
            .spacing(6)
            .width(Fill),
            action_button(tokens, retry_label, true, Some(retry)),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
}

fn placeholder<'a>(tokens: ThemeTokens, title: &'a str, detail: &'a str) -> Element<'a, MountMsg> {
    column![
        text(title).size(14),
        text(detail).size(12).color(tokens.text_muted)
    ]
    .spacing(4)
    .width(Fill)
    .into()
}

fn card<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, MountMsg>>,
) -> Element<'a, MountMsg> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

fn section<'a>(
    tokens: ThemeTokens,
    heading: &'a str,
    rows: Vec<Element<'a, MountMsg>>,
) -> Element<'a, MountMsg> {
    let color = tokens.border_color;
    let mut stacked: Vec<Element<'a, MountMsg>> = Vec::with_capacity(rows.len() * 2);
    for (idx, item) in rows.into_iter().enumerate() {
        if idx > 0 {
            stacked.push(
                container(Space::new().height(1))
                    .width(Fill)
                    .height(1)
                    .style(move |_: &Theme| container::Style {
                        background: Some(Background::Color(color)),
                        ..container::Style::default()
                    })
                    .into(),
            );
        }
        stacked.push(container(item).padding([12, 16]).width(Fill).into());
    }
    let body = container(column(stacked))
        .width(Fill)
        .style(move |_| tokens.card_style());
    column![text(heading).size(13).color(tokens.text_muted), body]
        .spacing(6)
        .width(Fill)
        .into()
}

fn pill(tokens: ThemeTokens, label: &str, tint: Color) -> Element<'_, MountMsg> {
    container(text(label).size(11).color(tint))
        .padding([2, 8])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

fn action_button(
    tokens: ThemeTokens,
    label: &str,
    primary: bool,
    on_press: Option<MountMsg>,
) -> Element<'_, MountMsg> {
    let b = button(text(label).size(13))
        .padding([7, 13])
        .style(move |_, status| {
            if primary {
                tokens.primary_button_style(status)
            } else {
                tokens.secondary_button_style(status)
            }
        });
    match on_press {
        Some(msg) => b.on_press(msg).into(),
        None => b.into(),
    }
}

#[cfg(test)]
mod tests {
    use konnext_platform::theme::{ColorMode, DesktopStyle};

    use super::*;

    fn share(name: &str) -> ShareChoice {
        ShareChoice {
            folder_id: Uuid::new_v4(),
            name: name.to_owned(),
        }
    }

    fn peer(online: bool) -> PeerChoice {
        PeerChoice {
            id: "fp-1".to_owned(),
            name: "Desktop".to_owned(),
            online,
        }
    }

    fn build_all_styles(model: &MountViewModel) {
        for style in [
            DesktopStyle::GnomeAdwaita,
            DesktopStyle::KdeBreeze,
            DesktopStyle::WindowsFluent,
            DesktopStyle::MacOsHig,
        ] {
            for mode in [ColorMode::Light, ColorMode::Dark] {
                let tokens = ThemeTokens::for_profile(style, mode, None, false);
                let _element: Element<'_, MountMsg> = view(tokens, model);
            }
        }
    }

    fn ready_model() -> MountViewModel {
        let docs = share("Docs");
        let mut m = MountViewModel::default();
        m.host.selected = Some(docs.folder_id);
        m.host.shares = vec![docs, share("Photos")];
        m.connect.peers = vec![peer(true)];
        m.connect.selected_peer = Some("fp-1".to_owned());
        m.connect.token = "abc-def".to_owned();
        m.connect.command = Some("gio mount dav://192.168.1.2:8080/".to_owned());
        m
    }

    #[test]
    fn empty_and_loading_states_build() {
        build_all_styles(&MountViewModel::default());
        build_all_styles(&MountViewModel {
            loading: true,
            ..MountViewModel::default()
        });
    }

    #[test]
    fn load_error_state_builds() {
        build_all_styles(&MountViewModel {
            error: Some("daemon unreachable".to_owned()),
            ..ready_model()
        });
    }

    #[test]
    fn host_states_build_for_every_protocol() {
        for protocol in [
            MountProtocol::WebDav,
            MountProtocol::Sftp,
            MountProtocol::Fuse,
        ] {
            for state in [
                HostState::Stopped,
                HostState::Starting,
                HostState::Running {
                    port: if protocol == MountProtocol::Fuse {
                        0
                    } else {
                        8080
                    },
                    token: "tok-123".to_owned(),
                },
                HostState::Error("port in use".to_owned()),
            ] {
                let mut m = ready_model();
                m.host.protocol = protocol;
                m.host.state = state;
                build_all_styles(&m);
            }
        }
    }

    #[test]
    fn connect_states_build() {
        for state in [
            ConnectState::Disconnected,
            ConnectState::Connecting,
            ConnectState::Mounted {
                mount_point: "/run/user/1000/gvfs/dav".to_owned(),
            },
            ConnectState::Error("401 unauthorized".to_owned()),
        ] {
            let mut m = ready_model();
            m.connect.state = state;
            build_all_styles(&m);
        }
        let mut no_command = ready_model();
        no_command.connect.command = None;
        build_all_styles(&no_command);
    }

    #[test]
    fn host_start_requires_a_selected_share_and_idle_state() {
        let mut host = HostModel::default();
        assert!(!host.can_start());
        host = ready_model().host;
        assert!(host.can_start());
        assert!(!host.is_locked());
        host.state = HostState::Starting;
        assert!(!host.can_start() && host.is_locked());
        host.state = HostState::Running {
            port: 1,
            token: "t".to_owned(),
        };
        assert!(!host.can_start() && host.is_locked());
        host.state = HostState::Error("x".to_owned());
        assert!(host.can_start() && !host.is_locked());
        host.selected = Some(Uuid::new_v4());
        assert!(!host.can_start(), "dangling selection is not a share");
    }

    #[test]
    fn connect_is_blocked_with_a_specific_reason() {
        let mut c = ConnectModel::default();
        assert_eq!(c.blocked_reason(), Some("Choose a peer to mount from."));
        c.peers = vec![peer(false)];
        c.selected_peer = Some("fp-1".to_owned());
        assert_eq!(c.blocked_reason(), Some("The selected peer is offline."));
        c.peers = vec![peer(true)];
        assert_eq!(
            c.blocked_reason(),
            Some("Enter the access token shown on the host.")
        );
        c.token = "   ".to_owned();
        assert!(!c.can_connect(), "whitespace token is empty");
        c.token = "secret".to_owned();
        assert_eq!(c.blocked_reason(), None);
        assert!(c.can_connect());
        c.state = ConnectState::Connecting;
        assert!(!c.can_connect());
        c.state = ConnectState::Error("x".to_owned());
        assert!(c.can_connect());
    }

    #[test]
    fn labels_and_display_are_plain_text() {
        assert_eq!(protocol_label(MountProtocol::WebDav), "WebDAV");
        assert_eq!(protocol_label(MountProtocol::Sftp), "SFTP");
        assert_eq!(protocol_label(MountProtocol::Fuse), "FUSE");
        assert!(protocol_hint(MountProtocol::Fuse).contains("no TCP port"));
        assert!(protocol_hint(MountProtocol::Sftp).contains("access token"));
        assert_eq!(peer(true).to_string(), "Desktop");
        assert_eq!(peer(false).to_string(), "Desktop (offline)");
        assert_eq!(share("Docs").to_string(), "Docs");
    }
}
