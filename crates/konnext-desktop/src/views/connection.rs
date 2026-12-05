use iced::widget::{
    checkbox, column, container, qr_code, row, scrollable, text, text_input, toggler,
};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_proto::Capability;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{
    action_pair, badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavConnection),
        t(locale, TextKey::SubConnection),
    );

    let host_card = view_host_card(app, tokens);
    let join_card = view_join_card(app, tokens);
    let peers_card = view_paired_peers(app, tokens);
    let term_card = view_terminal_policy_card(app, tokens);
    let doctor_card = view_troubleshooter(app, tokens);

    let mut col = column![header, host_card, join_card, peers_card].spacing(14);
    if let Some(phone_card) = crate::views::phone_screen::phone_quick_controls_section(app, tokens)
    {
        col = col.push(phone_card);
    }
    scrollable(col.push(term_card).push(doctor_card))
        .height(Fill)
        .into()
}

fn view_terminal_policy_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let allowed = app.config.allow_incoming_terminal.is_enabled();
    let status_pill = if allowed {
        badge(tokens, "Incoming Allowed", tokens.warning)
    } else {
        badge(tokens, "Off by Default", tokens.success)
    };
    section_card(
        tokens,
        Some("Remote Terminal Host Policy"),
        vec![settings_row(
            tokens,
            "Allow incoming remote terminal sessions",
            "Require both per-peer Terminal permission and this host switch before spawning a login shell.",
            row![
                status_pill,
                toggler(allowed).on_toggle(Message::ToggleAllowIncomingTerminal),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )],
    )
}

fn view_host_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let body = if let Some(sas) = &app.host_sas {
        let qr_widget: Element<'_, Message> = if let Some(data) = &app.host_qr {
            container(qr_code(data).cell_size(3.0))
                .padding(10)
                .style(move |_| tokens.qr_frame_style())
                .into()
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
            text("Host a Pairing Session").size(15),
            text("Generate a single-use 6-digit SAS code and high-contrast QR payload for a nearby device.")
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

fn join_caps_checkboxes(app: &KonnextApp) -> Element<'_, Message> {
    column![
        row![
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
        ]
        .spacing(12),
        row![
            cap_box(
                "Audio",
                Capability::Audio,
                app.join_caps.contains(Capability::Audio)
            ),
            cap_box(
                "Camera",
                Capability::Camera,
                app.join_caps.contains(Capability::Camera)
            ),
            cap_box(
                "Terminal",
                Capability::Terminal,
                app.join_caps.contains(Capability::Terminal)
            ),
            cap_box(
                "Power",
                Capability::Power,
                app.join_caps.contains(Capability::Power)
            ),
            cap_box(
                "Telephony",
                Capability::Telephony,
                app.join_caps.contains(Capability::Telephony)
            ),
            cap_box(
                "PhoneNet",
                Capability::PhoneNet,
                app.join_caps.contains(Capability::PhoneNet)
            ),
        ]
        .spacing(12),
    ]
    .spacing(6)
    .into()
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

    let caps_row = join_caps_checkboxes(app);

    let err_line: Element<'_, Message> = match &app.join_error {
        Some(err) => text(err.as_str()).size(12).color(tokens.danger).into(),
        None => text("").size(12).into(),
    };

    card(
        tokens,
        column![
            text("Pair with Another Computer").size(15),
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
                        text(peer.device_name.as_str()).size(15),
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
                        checkbox(peer.granted_caps.contains(Capability::Screen))
                            .label("Screen")
                            .on_toggle(move |v| Message::TogglePeerCap(fp, Capability::Screen, v)),
                    ]
                    .spacing(12),
                    row![
                        checkbox(peer.granted_caps.contains(Capability::Audio))
                            .label("Audio")
                            .on_toggle(move |v| Message::TogglePeerCap(fp, Capability::Audio, v)),
                        checkbox(peer.granted_caps.contains(Capability::Camera))
                            .label("Camera")
                            .on_toggle(move |v| Message::TogglePeerCap(fp, Capability::Camera, v)),
                        checkbox(peer.granted_caps.contains(Capability::Terminal))
                            .label("Terminal")
                            .on_toggle(move |v| {
                                Message::TogglePeerCap(fp, Capability::Terminal, v)
                            }),
                        checkbox(peer.granted_caps.contains(Capability::Power))
                            .label("Power")
                            .on_toggle(move |v| Message::TogglePeerCap(fp, Capability::Power, v)),
                        checkbox(peer.granted_caps.contains(Capability::Telephony))
                            .label("Telephony")
                            .on_toggle(move |v| {
                                Message::TogglePeerCap(fp, Capability::Telephony, v)
                            }),
                        checkbox(peer.granted_caps.contains(Capability::PhoneNet))
                            .label("PhoneNet")
                            .on_toggle(move |v| {
                                Message::TogglePeerCap(fp, Capability::PhoneNet, v)
                            }),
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

fn view_troubleshooter(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let toggle_label = if app.troubleshooter.is_expanded() {
        "Hide Diagnostics"
    } else {
        "Run Diagnostics"
    };
    let mut rows = vec![settings_row(
        tokens,
        "Connection Troubleshooter",
        "Inspect active LAN/Tailscale addresses, QUIC/mDNS ports, KVM backend, and firewall rules.",
        row![
            secondary_btn(tokens, "Refresh", Some(Message::RefreshDiagnostics)),
            secondary_btn(tokens, toggle_label, Some(Message::ToggleTroubleshooter)),
        ]
        .spacing(8),
    )];

    if app.troubleshooter.is_expanded() {
        let ip_list = if app.lan_ips.is_empty() {
            "No private/Tailscale LAN address detected".to_string()
        } else {
            app.lan_ips
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let fw_rule = format!(
            "sudo ufw allow {}/udp && sudo ufw allow {}/udp",
            app.config.quic_port, app.config.discovery_port
        );
        rows.push(settings_row(
            tokens,
            "Reachable LAN / Tailscale IPs",
            ip_list,
            if app.lan_ips.is_empty() {
                badge(tokens, "No LAN IP", tokens.warning)
            } else {
                badge(tokens, "Ready", tokens.success)
            },
        ));
        rows.push(settings_row(
            tokens,
            "QUIC mTLS & Discovery Sockets",
            format!(
                "QUIC UDP :{} • mDNS/LAN UDP :{} • {} discovered nearby",
                app.quic_addr.port(),
                app.config.discovery_port,
                app.discovered.len()
            ),
            badge(tokens, "Listening", tokens.success),
        ));
        rows.push(settings_row(
            tokens,
            "Linux / Desktop Firewall Rule",
            fw_rule.clone(),
            secondary_btn(tokens, "Copy Rule", Some(Message::CopyTextSilent(fw_rule))),
        ));
    }

    section_card(tokens, Some("Connection Doctor"), rows)
}
