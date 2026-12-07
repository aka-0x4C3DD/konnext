pub mod about;
pub mod activity;
pub mod airplay_smb;
pub mod apps;
pub mod audio;
pub mod calls;
pub mod camera_controller;
pub mod clipboard;
pub mod connection;
pub mod debug;
pub mod deck;
pub mod drive_panel;
pub mod drop;
pub mod files;
pub mod floating_windows;
pub mod general;
pub mod keyboard;
pub mod konnext_iphone;
pub mod login_admin;
pub mod messages;
pub mod mirroring;
pub mod mount;
pub mod mouse;
pub mod multi_device;
pub mod notifications;
pub mod overview;
pub mod phone_apps;
pub mod phone_files;
pub mod phone_screen;
pub mod phone_unlock;
pub mod photos;
pub mod remote;
pub mod rezume;
pub mod search;
pub mod share_screen;
pub mod terminal;

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Background, Border, Color, Element, Fill, Length, Theme};
use konnext_core::i18n::{Locale, TextKey, t};

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;

#[must_use]
pub fn card<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

#[must_use]
pub fn hairline<'a>(tokens: ThemeTokens) -> Element<'a, Message> {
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

#[must_use]
pub fn page_header<'a>(
    tokens: ThemeTokens,
    title: impl Into<String>,
    subtitle: impl Into<String>,
) -> Element<'a, Message> {
    let sub = subtitle.into();
    let mut left = column![text(title.into()).size(24)].spacing(4);
    if !sub.is_empty() {
        left = left.push(text(sub).size(13).color(tokens.text_muted));
    }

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
    .on_press(Message::OpenSearch);

    row![left.width(Fill), search_pill]
        .align_y(Alignment::Center)
        .spacing(12)
        .into()
}

fn keycap_pill<'a>(tokens: ThemeTokens, label: &'static str) -> Element<'a, Message> {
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

#[must_use]
pub fn section_card<'a>(
    tokens: ThemeTokens,
    heading: Option<&'a str>,
    rows: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut stacked: Vec<Element<'a, Message>> = Vec::with_capacity(rows.len() * 2);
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

#[must_use]
pub fn settings_row<'a>(
    tokens: ThemeTokens,
    title: impl Into<String>,
    description: impl Into<String>,
    trailing: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let desc = description.into();
    let mut left = column![text(title.into()).size(14)].spacing(2);
    if !desc.is_empty() {
        left = left.push(text(desc).size(12).color(tokens.text_muted));
    }
    row![left.width(Fill), trailing.into()]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
}

#[must_use]
pub fn primary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    let mut b = button(text(label.into()).size(13))
        .padding([7, 13])
        .style(move |_, status| tokens.primary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

#[must_use]
pub fn secondary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<Message>,
) -> Element<'static, Message> {
    let mut b = button(text(label.into()).size(13))
        .padding([7, 13])
        .style(move |_, status| tokens.secondary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

#[must_use]
pub fn badge(
    tokens: ThemeTokens,
    label: impl Into<String>,
    tint: Color,
) -> Element<'static, Message> {
    container(text(label.into()).size(11).color(tint))
        .padding([2, 8])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

#[must_use]
pub fn action_pair<'a>(
    tokens: ThemeTokens,
    primary: Element<'a, Message>,
    secondary: Element<'a, Message>,
) -> Element<'a, Message> {
    if tokens.metrics.primary_action_leading {
        row![primary, secondary].spacing(8).into()
    } else {
        row![secondary, primary].spacing(8).into()
    }
}

#[must_use]
pub fn sidebar_view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let groups: &[&[Page]] = &[
        &[Page::Overview, Page::Connection, Page::MultiDevice],
        &[Page::Mouse, Page::Keyboard, Page::Remote, Page::Deck],
        &[Page::Mirroring, Page::ShareScreen, Page::Apps, Page::ReZume],
        &[
            Page::Messages,
            Page::Calls,
            Page::Photos,
            Page::PhoneFiles,
            Page::PhoneScreen,
            Page::PhoneApps,
        ],
        &[
            Page::Activity,
            Page::Clipboard,
            Page::Notifications,
            Page::Files,
            Page::Mount,
            Page::Drop,
        ],
        &[Page::Audio, Page::CameraController, Page::Terminal],
        &[
            Page::LoginAdmin,
            Page::PhoneUnlock,
            Page::AirPlaySmb,
            Page::KonnextIphone,
        ],
        &[Page::Debug, Page::General, Page::About],
    ];

    let mut nav_col = column![].spacing(4);
    let mut first_group = true;
    for group in groups {
        let visible: Vec<Page> = group
            .iter()
            .copied()
            .filter(|p| app.is_page_enabled(*p))
            .collect();
        if visible.is_empty() {
            continue;
        }
        if !first_group {
            nav_col = nav_col.push(container(hairline(tokens)).padding([6, 2]).width(Fill));
        }
        first_group = false;
        for page in visible {
            nav_col = nav_col.push(nav_button(app, tokens, page, locale));
        }
    }

    let peer_summary = match app.active_peer() {
        Some(peer) if app.connected.contains(&peer.fingerprint) => {
            badge(tokens, t(locale, TextKey::Connected), tokens.success)
        }
        Some(_) => badge(tokens, t(locale, TextKey::PairedOffline), tokens.text_muted),
        None => badge(tokens, t(locale, TextKey::NoPeers), tokens.text_muted),
    };

    let mac_inset = if tokens.style == konnext_platform::theme::DesktopStyle::MacOsHig {
        12
    } else {
        0
    };

    container(
        column![
            Space::new().height(mac_inset),
            row![text("Konnext").size(20), Space::new().width(Fill),].align_y(Alignment::Center),
            text(app.config.device_name.as_str())
                .size(12)
                .color(tokens.text_muted),
            peer_summary,
            Space::new().height(4),
            scrollable(nav_col).height(Fill),
            text(format!("QUIC :{}", app.quic_addr.port()))
                .size(11)
                .color(tokens.text_muted),
        ]
        .spacing(6)
        .padding(14),
    )
    .width(Length::Fixed(tokens.metrics.sidebar_width))
    .height(Fill)
    .style(move |_| tokens.sidebar_style())
    .into()
}

fn nav_button(
    app: &KonnextApp,
    tokens: ThemeTokens,
    page: Page,
    locale: Locale,
) -> Element<'_, Message> {
    let active = app.page == page;
    let bar_color = if active {
        tokens.accent
    } else {
        Color::TRANSPARENT
    };
    let indicator =
        container(Space::new().width(3).height(16)).style(move |_: &Theme| container::Style {
            background: Some(Background::Color(bar_color)),
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
            ..Default::default()
        });

    let mut content = row![
        indicator,
        text(page.localized_label(locale)).size(13).width(Fill)
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if matches!(page, Page::Debug | Page::CameraController) {
        content = content.push(badge(tokens, t(locale, TextKey::NewBadge), tokens.accent));
    } else if page == Page::Connection && !app.connected.is_empty() {
        content = content.push(badge(
            tokens,
            app.connected.len().to_string(),
            tokens.success,
        ));
    } else if page == Page::MultiDevice && !app.connected.is_empty() {
        content = content.push(badge(
            tokens,
            format!("{}/10", app.connected.len().min(10)),
            tokens.success,
        ));
    } else if page == Page::ReZume && !app.phase4.rezume_offers.is_empty() {
        content = content.push(badge(
            tokens,
            app.phase4.rezume_offers.len().to_string(),
            tokens.accent,
        ));
    } else if page == Page::Notifications && !app.notifications.is_empty() {
        content = content.push(badge(
            tokens,
            app.notifications.len().to_string(),
            tokens.accent,
        ));
    } else if page == Page::Messages
        && let Some(peer) = app.active_peer()
        && let Some(st) = app.phone.session(peer.fingerprint)
    {
        let unread: u32 = st.sms_threads.iter().map(|t| t.unread_count).sum();
        if unread > 0 {
            content = content.push(badge(tokens, unread.to_string(), tokens.accent));
        }
    } else if page == Page::Calls && crate::app_phone::active_ringing_call(app).is_some() {
        content = content.push(badge(
            tokens,
            t(locale, TextKey::CallRinging),
            tokens.warning,
        ));
    }

    button(content)
        .width(Fill)
        .padding([8, 10])
        .style(move |_, status| tokens.nav_button_style(active, status))
        .on_press(Message::Navigate(page))
        .into()
}
