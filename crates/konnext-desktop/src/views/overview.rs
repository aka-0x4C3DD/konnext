use iced::widget::{column, row, scrollable, text};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_proto::Capability;
use konnext_proto::desktop_deep::OverviewQuickAction;

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavOverview),
        t(locale, TextKey::SubOverview),
    );

    let peer_card = peer_card_view(app, tokens);
    let phone_controls = crate::views::phone_screen::phone_quick_controls_section(app, tokens);
    let quick_power_card = quick_power_view(app, tokens);
    let summary_section = section_card(
        tokens,
        Some(t(locale, TextKey::WorkspaceGlance)),
        vec![
            settings_row(
                tokens,
                "This Device Battery",
                "Host battery telemetry shared with paired peers",
                battery_badge(tokens, locale, app.local_battery.as_ref()),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::NavDrop),
                format!(
                    "{} persistent notes & snippets synced across desks",
                    app.drop_items.len()
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::OpenDrop),
                    Some(Message::Navigate(Page::Drop)),
                ),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::NavFiles),
                format!(
                    "{} staged on shelf • {} recent transfers",
                    app.shelf.staged.len(),
                    app.transfers.len()
                ),
                row![
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::OpenFloatingShelf),
                        Some(Message::OpenFloatingFileShelf),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::OpenFiles),
                        Some(Message::Navigate(Page::Files)),
                    ),
                ]
                .spacing(6),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::NavClipboard),
                format!(
                    "{} clipboard items • {} recent events",
                    app.clip_history.len(),
                    app.activity.len()
                ),
                row![
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::NavClipboard),
                        Some(Message::Navigate(Page::Clipboard)),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::NavActivity),
                        Some(Message::Navigate(Page::Activity)),
                    ),
                ]
                .spacing(6),
            ),
        ],
    );

    let mut page_col = column![header, peer_card].spacing(14);
    if let Some(phone_card) = phone_controls {
        page_col = page_col.push(phone_card);
    }
    scrollable(page_col.push(quick_power_card).push(summary_section))
        .height(Fill)
        .into()
}

fn quick_power_view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let has_connected = app
        .active_peer()
        .is_some_and(|p| app.connected.contains(&p.fingerprint));
    let can_power = has_connected
        && app
            .active_peer()
            .is_some_and(|p| p.granted_caps.contains(Capability::Power));
    let can_audio = has_connected
        && app
            .active_peer()
            .is_some_and(|p| p.granted_caps.contains(Capability::Audio));

    section_card(
        tokens,
        Some(t(locale, TextKey::QuickPowerActions)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::RingDevice),
                t(locale, TextKey::RequiresPowerCap),
                row![
                    primary_btn(
                        tokens,
                        t(locale, TextKey::RingDevice),
                        can_audio
                            .then_some(Message::TriggerOverviewAction(OverviewQuickAction::Ring)),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::LockScreen),
                        can_power.then_some(Message::TriggerOverviewAction(
                            OverviewQuickAction::LockScreen
                        )),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::SleepDevice),
                        can_power
                            .then_some(Message::TriggerOverviewAction(OverviewQuickAction::Sleep)),
                    ),
                ]
                .spacing(6),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::DoNotDisturb),
                t(locale, TextKey::MasterVolume),
                row![
                    secondary_btn(
                        tokens,
                        "DND On",
                        can_power.then_some(Message::TriggerOverviewAction(
                            OverviewQuickAction::SetDoNotDisturb(true)
                        )),
                    ),
                    secondary_btn(
                        tokens,
                        "DND Off",
                        can_power.then_some(Message::TriggerOverviewAction(
                            OverviewQuickAction::SetDoNotDisturb(false)
                        )),
                    ),
                    secondary_btn(
                        tokens,
                        "Vol 50%",
                        can_audio.then_some(Message::TriggerOverviewAction(
                            OverviewQuickAction::SetMasterVolume(50)
                        )),
                    ),
                    secondary_btn(
                        tokens,
                        "Vol 100%",
                        can_audio.then_some(Message::TriggerOverviewAction(
                            OverviewQuickAction::SetMasterVolume(100)
                        )),
                    ),
                ]
                .spacing(6),
            ),
        ],
    )
}

fn peer_card_view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let Some(peer) = app.active_peer() else {
        return card(
            tokens,
            column![
                text(t(locale, TextKey::NoPeers)).size(17),
                text(t(locale, TextKey::SubConnection))
                    .size(13)
                    .color(tokens.text_muted),
                primary_btn(
                    tokens,
                    t(locale, TextKey::PairADevice),
                    Some(Message::Navigate(Page::Connection)),
                ),
            ]
            .spacing(10),
        );
    };

    let is_online = app.connected.contains(&peer.fingerprint);
    let status = if is_online {
        badge(tokens, t(locale, TextKey::Connected), tokens.success)
    } else {
        badge(tokens, t(locale, TextKey::Offline), tokens.text_muted)
    };
    let battery_badge = peer_battery_badge(app, tokens, peer.fingerprint);

    let mut caps_row = row![battery_badge].spacing(6);
    for (cap, name) in [
        (Capability::Kvm, "KVM"),
        (Capability::Clipboard, "Clipboard"),
        (Capability::Files, "Files"),
        (Capability::Screen, "Screen"),
        (Capability::Audio, "Audio"),
        (Capability::Camera, "Camera"),
        (Capability::Power, "Power"),
        (Capability::Telephony, "Telephony"),
        (Capability::PhoneNet, "PhoneNet"),
    ] {
        if peer.granted_caps.contains(cap) {
            caps_row = caps_row.push(badge(tokens, name, tokens.accent));
        }
    }
    let connect_btn = if is_online {
        secondary_btn(
            tokens,
            t(locale, TextKey::Disconnect),
            Some(Message::DisconnectPeer(peer.fingerprint)),
        )
    } else {
        primary_btn(
            tokens,
            t(locale, TextKey::Connect),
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
                secondary_btn(
                    tokens,
                    t(locale, TextKey::SendFilesEllipsis),
                    Some(Message::PickFilesRequested),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::RemoteControl),
                    Some(Message::Navigate(Page::Remote)),
                ),
            ]
            .spacing(8),
        ]
        .spacing(12),
    )
}

fn peer_battery_badge(
    app: &KonnextApp,
    tokens: ThemeTokens,
    peer_fp: konnext_proto::identity::CertFingerprint,
) -> Element<'_, Message> {
    battery_badge(tokens, app.locale(), app.peer_batteries.get(&peer_fp))
}

fn battery_badge<'a>(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    bat: Option<&konnext_proto::desktop_deep::PeerBatteryStatus>,
) -> Element<'a, Message> {
    let Some(bat) = bat else {
        return badge(
            tokens,
            t(locale, TextKey::BatteryAcPower),
            tokens.text_muted,
        );
    };
    if !bat.present {
        return badge(
            tokens,
            t(locale, TextKey::BatteryAcPower),
            tokens.text_muted,
        );
    }
    let state = if bat.charging {
        t(locale, TextKey::BatteryCharging)
    } else {
        t(locale, TextKey::BatteryOnBattery)
    };
    let tint = if bat.charging || bat.percent > 20 {
        tokens.accent
    } else {
        tokens.danger
    };
    badge(tokens, format!("{}% • {state}", bat.percent), tint)
}
