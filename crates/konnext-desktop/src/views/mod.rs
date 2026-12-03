pub mod clipboard;
pub mod connection;
pub mod files;
pub mod general;
pub mod kvm_map;
pub mod overview;
pub mod search;

use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Fill, Length};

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
pub fn primary_btn(
    tokens: ThemeTokens,
    label: &str,
    on_press: Option<Message>,
) -> Element<'_, Message> {
    let mut b = button(text(label).size(14))
        .padding([8, 14])
        .style(move |_, status| tokens.primary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

#[must_use]
pub fn secondary_btn(
    tokens: ThemeTokens,
    label: &str,
    on_press: Option<Message>,
) -> Element<'_, Message> {
    let mut b = button(text(label).size(14))
        .padding([8, 14])
        .style(move |_, status| tokens.secondary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

#[must_use]
pub fn badge(tokens: ThemeTokens, label: &str, tint: iced::Color) -> Element<'_, Message> {
    container(text(label).size(12).color(tint))
        .padding([3, 10])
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
    let nav_items = Page::ALL.into_iter().map(|page| {
        let active = app.page == page;
        button(text(page.label()).size(14))
            .width(Fill)
            .padding([9, 12])
            .style(move |_, status| tokens.nav_button_style(active, status))
            .on_press(Message::Navigate(page))
            .into()
    });

    let peer_summary = match app.active_peer() {
        Some(peer) if app.connected.contains(&peer.fingerprint) => {
            badge(tokens, "Connected", tokens.success)
        }
        Some(_) => badge(tokens, "Paired (Offline)", tokens.text_muted),
        None => badge(tokens, "No Peers", tokens.text_muted),
    };

    let mac_inset = if tokens.style == konnext_platform::theme::DesktopStyle::MacOsHig {
        12
    } else {
        0
    };

    container(
        column![
            iced::widget::Space::new().height(mac_inset),
            row![
                text("Konnext").size(20),
                iced::widget::Space::new().width(Fill),
                secondary_btn(tokens, "Ctrl+K", Some(Message::OpenSearch)),
            ]
            .align_y(Alignment::Center),
            text(app.config.device_name.as_str())
                .size(12)
                .color(tokens.text_muted),
            peer_summary,
            iced::widget::Space::new().height(8),
            column(nav_items).spacing(4),
            iced::widget::Space::new().height(Fill),
            text(format!("Port {}", app.quic_addr.port()))
                .size(12)
                .color(tokens.text_muted),
        ]
        .spacing(8)
        .padding(14),
    )
    .width(Length::Fixed(tokens.metrics.sidebar_width))
    .height(Fill)
    .style(move |_| tokens.sidebar_style())
    .into()
}
