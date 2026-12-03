use iced::widget::{column, row, scrollable, text};
use iced::{Alignment, Element, Fill};
use konnext_proto::Capability;

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        "Overview",
        "Your active desk status, quick clipboard handoff, Drop room, and File Shelf.",
    );

    let peer_card = peer_card_view(app, tokens);
    let summary_section = section_card(
        tokens,
        Some("Workspace at a glance"),
        vec![
            settings_row(
                tokens,
                "Drop Scratchpad",
                format!(
                    "{} persistent notes & snippets synced across desks",
                    app.drop_items.len()
                ),
                secondary_btn(tokens, "Open Drop", Some(Message::Navigate(Page::Drop))),
            ),
            settings_row(
                tokens,
                "File Shelf & Transfers",
                format!(
                    "{} staged on shelf • {} recent transfers",
                    app.shelf.staged.len(),
                    app.transfers.len()
                ),
                secondary_btn(tokens, "Open Files", Some(Message::Navigate(Page::Files))),
            ),
            settings_row(
                tokens,
                "Shared Clipboard & Activity",
                format!(
                    "{} clipboard items • {} recent events",
                    app.clip_history.len(),
                    app.activity.len()
                ),
                row![
                    secondary_btn(
                        tokens,
                        "Clipboard",
                        Some(Message::Navigate(Page::Clipboard))
                    ),
                    secondary_btn(tokens, "Activity", Some(Message::Navigate(Page::Activity))),
                ]
                .spacing(6),
            ),
        ],
    );

    scrollable(column![header, peer_card, summary_section].spacing(14))
        .height(Fill)
        .into()
}

fn peer_card_view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let Some(peer) = app.active_peer() else {
        return card(
            tokens,
            column![
                text("No devices paired yet").size(17),
                text(
                    "Pair another computer on your LAN or Tailscale using a 6-digit SAS code or QR."
                )
                .size(13)
                .color(tokens.text_muted),
                primary_btn(
                    tokens,
                    "Pair a Device",
                    Some(Message::Navigate(Page::Connection)),
                ),
            ]
            .spacing(10),
        );
    };

    let is_online = app.connected.contains(&peer.fingerprint);
    let status = if is_online {
        badge(tokens, "Connected", tokens.success)
    } else {
        badge(tokens, "Offline", tokens.text_muted)
    };
    let mut caps_row = row![].spacing(6);
    for (cap, name) in [
        (Capability::Kvm, "KVM"),
        (Capability::Clipboard, "Clipboard"),
        (Capability::Files, "Files"),
        (Capability::Screen, "Screen"),
        (Capability::Audio, "Audio"),
        (Capability::Camera, "Camera"),
    ] {
        if peer.granted_caps.contains(cap) {
            caps_row = caps_row.push(badge(tokens, name, tokens.accent));
        }
    }
    let connect_btn = if is_online {
        secondary_btn(
            tokens,
            "Disconnect",
            Some(Message::DisconnectPeer(peer.fingerprint)),
        )
    } else {
        primary_btn(
            tokens,
            "Connect",
            Some(Message::ConnectPeer(peer.fingerprint)),
        )
    };

    card(
        tokens,
        column![
            row![
                column![
                    text(peer.device_name.as_str()).size(17),
                    text(format!("{:?} • {}", peer.os, peer.device_id))
                        .size(12)
                        .color(tokens.text_muted),
                ]
                .spacing(2),
                iced::widget::Space::new().width(Fill),
                status,
            ]
            .align_y(Alignment::Center),
            caps_row,
            row![
                connect_btn,
                secondary_btn(tokens, "Send Files…", Some(Message::PickFilesRequested)),
                secondary_btn(
                    tokens,
                    "Remote Control",
                    Some(Message::Navigate(Page::Remote))
                ),
            ]
            .spacing(8),
        ]
        .spacing(12),
    )
}
