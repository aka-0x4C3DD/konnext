use iced::widget::{checkbox, column, qr_code, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill};
use konnext_proto::Capability;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{action_pair, badge, card, primary_btn, secondary_btn};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = column![
        text("Connection & Pairing").size(24),
        text("SPAKE2 + 6-digit SAS mutual TLS pairing with revocable per-peer capabilities.")
            .size(14)
            .color(tokens.text_muted),
    ]
    .spacing(4);

    let host_card = view_host_card(app, tokens);
    let join_card = view_join_card(app, tokens);
    let peers_card = view_paired_peers(app, tokens);

    scrollable(column![header, host_card, join_card, peers_card].spacing(14))
        .height(Fill)
        .into()
}

fn view_host_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let body = if let Some(sas) = &app.host_sas {
        let qr_widget: Element<'_, Message> = if let Some(data) = &app.host_qr {
            qr_code(data).cell_size(3.0).into()
        } else {
            text("").into()
        };
        column![
            row![
                column![
                    text("Share this 6-digit pairing code:").size(14),
                    text(sas.as_str()).size(28).color(tokens.accent),
                    text(format!("Listening on port {}", app.quic_addr.port()))
                        .size(12)
                        .color(tokens.text_muted),
                    secondary_btn(tokens, "Cancel Pairing", Some(Message::CancelPairingHost)),
                ]
                .spacing(6),
                iced::widget::Space::new().width(Fill),
                qr_widget,
            ]
            .align_y(Alignment::Center),
        ]
    } else {
        column![
            text("Host a Pairing Session").size(16),
            text("Generate a single-use 6-digit SAS code and QR payload for a nearby device.")
                .size(13)
                .color(tokens.text_muted),
            primary_btn(
                tokens,
                "Listen for Pairing",
                Some(Message::StartPairingHost)
            ),
        ]
        .spacing(8)
    };
    card(tokens, body)
}

fn view_join_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let discovered_rows: Vec<Element<'_, Message>> = app
        .discovered
        .iter()
        .map(|d| {
            let d_clone = d.clone();
            row![
                text(format!("{} ({})", d.device_name, d.addr)).size(13),
                iced::widget::Space::new().width(Fill),
                secondary_btn(tokens, "Select", Some(Message::UseDiscoveredPeer(d_clone))),
            ]
            .align_y(Alignment::Center)
            .into()
        })
        .collect();

    let caps_row = row![
        cap_box(
            "KVM",
            Capability::Kvm,
            app.join_caps.contains(Capability::Kvm)
        ),
        cap_box(
            "Clipboard",
            Capability::Clipboard,
            app.join_caps.contains(Capability::Clipboard)
        ),
        cap_box(
            "Files",
            Capability::Files,
            app.join_caps.contains(Capability::Files)
        ),
        cap_box(
            "Screen",
            Capability::Screen,
            app.join_caps.contains(Capability::Screen)
        ),
        cap_box(
            "Power",
            Capability::Power,
            app.join_caps.contains(Capability::Power)
        ),
    ]
    .spacing(12);

    let err_line: Element<'_, Message> = match &app.join_error {
        Some(err) => text(err.as_str()).size(12).color(tokens.danger).into(),
        None => text("").size(12).into(),
    };

    card(
        tokens,
        column![
            text("Pair with Another Computer").size(16),
            column(discovered_rows).spacing(4),
            row![
                text_input("Peer address (e.g. 192.168.1.42:47900)", &app.join_addr)
                    .on_input(Message::JoinAddrChanged)
                    .width(Fill),
                text_input("6-digit SAS", &app.join_sas)
                    .on_input(Message::JoinSasChanged)
                    .width(140),
            ]
            .spacing(8),
            caps_row,
            err_line,
            primary_btn(
                tokens,
                "Verify & Pair",
                Some(Message::PairWithPeerSubmitted)
            ),
        ]
        .spacing(10),
    )
}

fn cap_box(label: &str, cap: Capability, checked: bool) -> Element<'_, Message> {
    checkbox(checked)
        .label(label)
        .on_toggle(move |v| Message::ToggleJoinCap(cap, v))
        .into()
}

fn view_paired_peers(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    if app.peers.is_empty() {
        return card(
            tokens,
            text("No paired devices saved yet.")
                .size(13)
                .color(tokens.text_muted),
        );
    }

    let items: Vec<Element<'_, Message>> = app
        .peers
        .iter()
        .map(|peer| {
            let fp = peer.fingerprint;
            let is_conn = app.connected.contains(&fp);
            let status = if is_conn {
                badge(tokens, "Connected", tokens.success)
            } else {
                badge(tokens, "Offline", tokens.text_muted)
            };
            let actions = action_pair(
                tokens,
                if is_conn {
                    secondary_btn(tokens, "Disconnect", Some(Message::DisconnectPeer(fp)))
                } else {
                    primary_btn(tokens, "Connect", Some(Message::ConnectPeer(fp)))
                },
                secondary_btn(tokens, "Forget", Some(Message::ForgetPeer(fp))),
            );
            card(
                tokens,
                column![
                    row![
                        text(peer.device_name.as_str()).size(16),
                        iced::widget::Space::new().width(Fill),
                        status,
                    ]
                    .align_y(Alignment::Center),
                    row![
                        checkbox(peer.granted_caps.contains(Capability::Kvm))
                            .label("KVM")
                            .on_toggle(move |v| Message::TogglePeerCap(fp, Capability::Kvm, v)),
                        checkbox(peer.granted_caps.contains(Capability::Clipboard))
                            .label("Clipboard")
                            .on_toggle(move |v| {
                                Message::TogglePeerCap(fp, Capability::Clipboard, v)
                            }),
                        checkbox(peer.granted_caps.contains(Capability::Files))
                            .label("Files")
                            .on_toggle(move |v| Message::TogglePeerCap(fp, Capability::Files, v)),
                        checkbox(peer.auto_accept_files)
                            .label("Auto-accept files (<= 2 GiB)")
                            .on_toggle(move |v| Message::TogglePeerAutoAccept(fp, v)),
                    ]
                    .spacing(12),
                    actions,
                ]
                .spacing(8),
            )
        })
        .collect();

    column(items).spacing(10).into()
}
