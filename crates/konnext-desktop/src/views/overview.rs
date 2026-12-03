use iced::widget::{column, row, text};
use iced::{Alignment, Element, Fill};
use konnext_proto::Capability;

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, primary_btn, secondary_btn};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = column![
        text("Overview").size(24),
        text("Your active desk status, quick clipboard handoff, and file drop zone.")
            .size(14)
            .color(tokens.text_muted),
    ]
    .spacing(4);

    let peer_card = peer_card_view(app, tokens);

    let drop_card = card(
        tokens,
        column![
            text("Quick Drop & Clipboard").size(16),
            text(format!(
                "Drag and drop files anywhere on this window to stage onto the File Shelf ({} staged). Latest clipboard items: {}.",
                app.shelf.staged.len(),
                app.clip_history.len()
            ))
            .size(13)
            .color(tokens.text_muted),
            row![
                secondary_btn(tokens, "Open File Shelf", Some(Message::Navigate(Page::Files))),
                secondary_btn(tokens, "Open Clipboard", Some(Message::Navigate(Page::Clipboard))),
            ]
            .spacing(8),
        ]
        .spacing(8),
    );

    column![header, peer_card, drop_card].spacing(16).into()
}

fn peer_card_view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let Some(peer) = app.active_peer() else {
        return card(
            tokens,
            column![
                text("No devices paired yet").size(18),
                text("Pair another computer on your LAN or Tailscale using a 6-digit code or QR.")
                    .size(14)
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
                    text(peer.device_name.as_str()).size(18),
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
            ]
            .spacing(8),
        ]
        .spacing(12),
    )
}
