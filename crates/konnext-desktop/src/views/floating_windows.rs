//! Standalone secondary OS windows managed by `iced::daemon`:
//! `MirrorViewerWindow`, per-app `RemoteAppWindow`, and `FloatingFileShelfWindow`.

use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Alignment, Background, Element, Fill, Theme, window};
use konnext_core::i18n::{TextKey, t};

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, primary_btn, secondary_btn};

#[must_use]
pub fn view_mirror_popout(
    app: &KonnextApp,
    tokens: ThemeTokens,
    win_id: window::Id,
) -> Element<'_, Message> {
    let locale = app.locale();
    let top_bar = row![
        text(t(locale, TextKey::NavMirroring))
            .size(18)
            .color(tokens.text_primary)
            .width(Fill),
        secondary_btn(
            tokens,
            t(locale, TextKey::DockBackWindow),
            Some(Message::CloseFloatingWindow(win_id)),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let body = app.phase2.mirroring.view(tokens).map(Message::Mirroring);
    wrap_window(tokens, column![top_bar, body].spacing(12))
}

#[must_use]
pub fn view_remote_app_window<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    win_id: window::Id,
    app_window_id: u64,
    title: &'a str,
) -> Element<'a, Message> {
    let locale = app.locale();
    let app_info = app
        .phase2
        .apps
        .windows
        .iter()
        .find(|w| w.window_id == app_window_id);

    let top_bar = row![
        text(title).size(18).color(tokens.text_primary).width(Fill),
        badge(tokens, t(locale, TextKey::NavApps), tokens.accent),
        secondary_btn(
            tokens,
            t(locale, TextKey::DockBackWindow),
            Some(Message::CloseFloatingWindow(win_id)),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let info_card = if let Some(info) = app_info {
        card(
            tokens,
            column![
                text(format!("{} — {}", info.app_name, info.title))
                    .size(15)
                    .color(tokens.text_primary),
                text(format!(
                    "Window #{app_window_id} • {}×{} on Monitor {}",
                    info.width,
                    info.height,
                    info.monitor_id + 1
                ))
                .size(12)
                .color(tokens.text_muted),
            ]
            .spacing(6),
        )
    } else {
        card(
            tokens,
            text(format!(
                "Remote application window #{app_window_id} closed or inactive."
            ))
            .size(13)
            .color(tokens.text_muted),
        )
    };

    let mirror_surface = app.phase2.mirroring.view(tokens).map(Message::Mirroring);
    wrap_window(
        tokens,
        column![top_bar, info_card, mirror_surface].spacing(12),
    )
}

#[must_use]
pub fn view_phone_app_window<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    win_id: window::Id,
    app_id: &'a str,
    title: &'a str,
) -> Element<'a, Message> {
    let locale = app.locale();
    let phone_peer = app
        .active_peer()
        .filter(|p| konnext_core::phone_modules::is_phone_os(p.os));
    let version = phone_peer
        .and_then(|p| app.phone.session(p.fingerprint))
        .and_then(|s| s.apps.iter().find(|a| a.package_name == app_id))
        .map_or("1.0", |a| a.version_name.as_str());

    let top_bar = row![
        text(title).size(18).color(tokens.text_primary).width(Fill),
        badge(tokens, t(locale, TextKey::NavPhoneApps), tokens.accent),
        secondary_btn(
            tokens,
            t(locale, TextKey::DockBackWindow),
            Some(Message::CloseFloatingWindow(win_id)),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let info_card = card(
        tokens,
        column![
            text(format!("{title} ({app_id})"))
                .size(15)
                .color(tokens.text_primary),
            text(format!("v{version}"))
                .size(12)
                .color(tokens.text_muted),
        ]
        .spacing(6),
    );

    let phone_surface = views_phone_screen_embed(app, tokens);
    wrap_window(
        tokens,
        column![top_bar, info_card, phone_surface].spacing(12),
    )
}

fn views_phone_screen_embed(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    crate::views::phone_screen::view(app, tokens)
}

#[must_use]
pub fn view_floating_file_shelf(
    app: &KonnextApp,
    tokens: ThemeTokens,
    win_id: window::Id,
) -> Element<'_, Message> {
    let locale = app.locale();
    let header = row![
        text(t(locale, TextKey::FloatingShelfTitle))
            .size(18)
            .color(tokens.text_primary)
            .width(Fill),
        badge(
            tokens,
            format!("{} staged", app.shelf.staged.len()),
            tokens.accent,
        ),
        secondary_btn(tokens, "Close", Some(Message::CloseFloatingWindow(win_id)),),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut list = column![].spacing(6);
    if app.shelf.staged.is_empty() {
        list = list.push(
            text("Drop files here, press Ctrl+Alt+C/V, or stage files from File Sharing.")
                .size(13)
                .color(tokens.text_muted),
        );
    } else {
        for item in &app.shelf.staged {
            list = list.push(
                row![
                    text(item.file_name.as_str())
                        .size(13)
                        .color(tokens.text_primary)
                        .width(Fill),
                    text(format!("{} B", item.size))
                        .size(12)
                        .color(tokens.text_muted),
                    secondary_btn(
                        tokens,
                        "Remove",
                        Some(Message::RemoveShelfItem(item.path.clone())),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
    }

    let actions = row![
        primary_btn(tokens, "Add Files…", Some(Message::PickFilesRequested),),
        primary_btn(
            tokens,
            "Send Staged",
            (!app.shelf.staged.is_empty() && app.active_peer().is_some())
                .then_some(Message::SendShelfToPeer),
        ),
        secondary_btn(
            tokens,
            "Paste Ctrl+Alt+V",
            (!app.shelf.copied_selection.is_empty()).then_some(Message::PasteSelectedFilesShortcut),
        ),
        secondary_btn(
            tokens,
            "Clear",
            (!app.shelf.staged.is_empty()).then_some(Message::ClearShelf),
        ),
    ]
    .spacing(8);

    let body = card(
        tokens,
        column![
            actions,
            scrollable(list).height(Fill),
            Space::new().height(4),
        ]
        .spacing(12),
    );
    wrap_window(tokens, column![header, body].spacing(12))
}

fn wrap_window<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let bg = tokens.window_bg;
    let fg = tokens.text_primary;
    container(content)
        .padding(16)
        .width(Fill)
        .height(Fill)
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            ..Default::default()
        })
        .into()
}
