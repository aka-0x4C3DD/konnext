use iced::mouse;
use iced::widget::canvas::{self, Canvas, Geometry, Path, Stroke};
use iced::widget::{column, container, row, scrollable, text, toggler};
use iced::{
    Alignment, Background, Border, Color, Element, Fill, Point, Rectangle, Renderer, Size, Theme,
};
use konnext_core::debug_diag::IssueReportKind;
use konnext_core::i18n::{TextKey, t};
use konnext_proto::APP_ID;

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::debug::DebugMsg;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

const REPO_URL: &str = "https://github.com/aka-0x4C3DD/konnext";
const RELEASES_URL: &str = "https://github.com/aka-0x4C3DD/konnext/releases";

struct AppEmblem {
    tokens: ThemeTokens,
}

impl canvas::Program<Message> for AppEmblem {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let tile = Path::rounded_rectangle(Point::ORIGIN, bounds.size(), 14.0.into());
        frame.fill(&tile, Color::from_rgb8(0x28, 0x2c, 0x34));
        frame.stroke(
            &tile,
            Stroke::default()
                .with_width(1.0)
                .with_color(self.tokens.border_color),
        );

        let back =
            Path::rounded_rectangle(Point::new(12.0, 16.0), Size::new(26.0, 22.0), 4.0.into());
        frame.fill(&back, Color::from_rgba8(255, 255, 255, 0.78));
        let front =
            Path::rounded_rectangle(Point::new(26.0, 24.0), Size::new(26.0, 22.0), 4.0.into());
        frame.fill(&front, Color::from_rgba8(120, 174, 237, 0.85));
        frame.stroke(
            &front,
            Stroke::default().with_width(1.2).with_color(Color::WHITE),
        );
        vec![frame.into_geometry()]
    }
}

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(tokens, t(locale, TextKey::NavAbout), "");
    scrollable(
        column![
            header,
            view_hero(tokens),
            view_updates(app, tokens),
            view_project(app, tokens),
            view_editions(tokens),
            view_this_computer(app, tokens),
        ]
        .spacing(14),
    )
    .height(Fill)
    .into()
}

fn view_hero(tokens: ThemeTokens) -> Element<'static, Message> {
    let os_label = os_display_name();
    let version = env!("CARGO_PKG_VERSION");
    card(
        tokens,
        container(
            column![
                Canvas::new(AppEmblem { tokens }).width(64).height(64),
                text(format!("Konnext for {os_label}")).size(20),
                text(format!("Version {version}"))
                    .size(13)
                    .color(tokens.text_muted),
                text("All your computers and phones as one desk")
                    .size(12)
                    .color(tokens.text_muted),
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        )
        .width(Fill)
        .padding([12, 0])
        .align_x(Alignment::Center),
    )
}

fn view_updates(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let version = env!("CARGO_PKG_VERSION");
    let check_btn = if app.update_state.is_checking() {
        secondary_btn(tokens, "Checking…", None)
    } else {
        secondary_btn(tokens, "Check now", Some(Message::CheckUpdatesNow))
    };
    let mut updates_trailing = row![
        text(app.update_status.as_str())
            .size(12)
            .color(tokens.text_muted),
        check_btn,
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if let Some(url) = &app.latest_release_url {
        updates_trailing = updates_trailing.push(primary_btn(
            tokens,
            "Download",
            Some(Message::OpenKonnextUrl(url.clone())),
        ));
    }

    section_card(
        tokens,
        Some("Updates"),
        vec![
            settings_row(
                tokens,
                "Konnext",
                format!("Version {version}"),
                updates_trailing,
            ),
            settings_row(
                tokens,
                "Check automatically",
                "Checks GitHub for new releases every few hours over TLS.",
                toggler(app.config.auto_check_updates).on_toggle(Message::ToggleAutoCheckUpdates),
            ),
        ],
    )
}

fn view_project(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    section_card(
        tokens,
        Some("Project & Logs"),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::AboutReportRowTitle),
                t(locale, TextKey::AboutReportRowDesc),
                row![
                    primary_btn(
                        tokens,
                        t(locale, TextKey::DebugReportIssue),
                        Some(Message::Debug(DebugMsg::ReportGitHubIssue(
                            IssueReportKind::BugReport,
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::DebugSendFeedback),
                        Some(Message::Debug(DebugMsg::ReportGitHubIssue(
                            IssueReportKind::Feedback,
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::AboutRedactedDiagnostics),
                        Some(Message::Navigate(Page::Debug)),
                    ),
                ]
                .spacing(8)
                .wrap(),
            ),
            settings_row(
                tokens,
                "Source code",
                "github.com/aka-0x4C3DD/konnext",
                secondary_btn(
                    tokens,
                    "GitHub",
                    Some(Message::OpenKonnextUrl(REPO_URL.to_string())),
                ),
            ),
            settings_row(
                tokens,
                "All releases",
                "Downloads for Linux, Windows, macOS, and Android",
                secondary_btn(
                    tokens,
                    "Releases",
                    Some(Message::OpenKonnextUrl(RELEASES_URL.to_string())),
                ),
            ),
            settings_row(
                tokens,
                "Log files",
                format!(
                    "{}/logs/konnext.log — {}",
                    app.config_dir.display(),
                    t(locale, TextKey::AboutRawLogWarning)
                ),
                secondary_btn(tokens, "Open log folder", Some(Message::OpenLogFolder)),
            ),
        ],
    )
}

fn view_editions(tokens: ThemeTokens) -> Element<'static, Message> {
    section_card(
        tokens,
        Some("Editions"),
        vec![
            settings_row(
                tokens,
                "Every edition is free and open source",
                "GPL-3.0-or-later, no account and nothing to pay. Install another edition anytime; pairings and settings stay.",
                badge(tokens, "GPL-3.0-or-later", tokens.success),
            ),
            settings_row(
                tokens,
                "Konnext Standard",
                "Screens, mouse and keyboard, files, clipboard, notifications, and Drop between your devices.",
                container(text("This copy").size(12).color(tokens.primary_btn_text))
                    .padding([4, 10])
                    .style(move |_: &Theme| container::Style {
                        background: Some(Background::Color(tokens.primary_btn_bg)),
                        border: Border {
                            radius: tokens.metrics.control_radius.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            ),
            settings_row(
                tokens,
                "Konnext Professional (konnextd — Phase 4)",
                "Everything in Standard plus Login & admin (lock screen, polkit/UAC prompts, greeter), Biometric unlock, and Mesh managers.",
                secondary_btn(
                    tokens,
                    "Roadmap",
                    Some(Message::OpenKonnextUrl(RELEASES_URL.to_string())),
                ),
            ),
        ],
    )
}

fn view_this_computer(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let os_label = os_display_name();
    section_card(
        tokens,
        Some("This computer"),
        vec![
            settings_row(
                tokens,
                "Computer name",
                app.config.device_name.clone(),
                badge(tokens, os_label, tokens.text_muted),
            ),
            settings_row(
                tokens,
                "Device Identity & App ID",
                format!("{} • {APP_ID}", app.device_id),
                text(format!("Port {}", app.quic_addr.port()))
                    .size(12)
                    .color(tokens.text_muted),
            ),
            settings_row(
                tokens,
                "Theme & Config Directory",
                app.config_dir.display().to_string(),
                text(format!("{:?}", tokens.style))
                    .size(12)
                    .color(tokens.text_muted),
            ),
        ],
    )
}

const fn os_display_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}
