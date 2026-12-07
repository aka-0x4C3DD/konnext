//! `Konnext iPhone` desktop view: free Apple ID `.ipa` signer with 7-day
//! expiry countdown & Auto-Refresh, plus iPhone over USB (`usbmuxd`) attached
//! device list and screen + touch stream sharing across the mesh.

use iced::widget::{column, progress_bar, row, scrollable, text_input, toggler};
use iced::{Alignment, Element, Fill, Length};
use konnext_core::i18n::{Locale, TextKey, t};

use crate::app_phase4::{P4Key, Phase4Msg, empty_state_card, p4_t, phase4_state_banners};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{badge, page_header, primary_btn, secondary_btn, section_card, settings_row};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavKonnextIphone),
        t(locale, TextKey::SubKonnextIphone),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::KonnextIphone) {
        col = col.push(banner);
    }

    col = col
        .push(ipa_signer_card(app, tokens, locale))
        .push(usbmux_devices_card(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn ipa_signer_card(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let status = &app.phase4.ipa_status;
    let secret_badge = if app.phase4.apple_id_secret_set {
        badge(
            tokens,
            format!("Token: {}", app.phase4.apple_id_secret.masked_summary()),
            tokens.success,
        )
    } else {
        badge(tokens, "Token not set", tokens.warning)
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::KonnextIphoneIpaSection)),
        vec![
            settings_row(
                tokens,
                "Apple ID Email",
                "Free Apple Developer personal team signing account (stored in OS Keyring).",
                text_input("apple-id@example.org", &app.phase4.apple_id_email)
                    .on_input(|s| Message::Phase4(Phase4Msg::SetAppleIdEmail(s)))
                    .width(220),
            ),
            settings_row(
                tokens,
                "App Password / Anisette Session",
                "Masked secret input; never stored in logs or diagnostic exports.",
                row![
                    secret_badge,
                    text_input("App password / token", app.phase4.apple_id_secret.as_str())
                        .secure(true)
                        .on_input(|s| Message::Phase4(Phase4Msg::SetAppleIdSecret(s)))
                        .width(170),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .wrap(),
            ),
            settings_row(
                tokens,
                "Custom Bundle ID",
                format!("Status: {}", status.status_message),
                row![
                    text_input(
                        "org.konnext.Konnext.sideload",
                        &app.phase4.ipa_bundle_id_draft
                    )
                    .on_input(|s| Message::Phase4(Phase4Msg::SetIpaBundleId(s)))
                    .width(210),
                    primary_btn(
                        tokens,
                        p4_t(locale, P4Key::IphoneSignStageBtn),
                        Some(Message::Phase4(Phase4Msg::SignAndStageIpa)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .wrap(),
            ),
            ipa_auto_refresh_row(app, tokens, locale),
        ],
    )
}

fn ipa_auto_refresh_row(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let status = &app.phase4.ipa_status;
    let remaining_secs = status
        .expires_at_epoch_secs
        .saturating_sub(app.phase4.ipa_now_epoch_secs);
    let total_window = 7_u64 * 86_400;
    let permille =
        u16::try_from(remaining_secs.min(total_window) * 1000 / total_window).unwrap_or(0);
    let remaining_frac = if status.signed_ready {
        (f32::from(permille) / 1000.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let days = remaining_secs / 86_400;
    let hours = (remaining_secs % 86_400) / 3600;
    let countdown_label = if !status.signed_ready {
        "Not signed yet".to_string()
    } else if remaining_secs == 0 {
        "Expired — renew now".to_string()
    } else {
        format!("{days}d {hours}h left (7-day cert)")
    };

    settings_row(
        tokens,
        t(locale, TextKey::KonnextIphoneAutoRefresh),
        "Automatically re-sign and refresh over USB or Wi-Fi when < 48h remain.",
        column![
            row![
                badge(
                    tokens,
                    countdown_label,
                    if status.signed_ready {
                        tokens.accent
                    } else {
                        tokens.text_muted
                    },
                ),
                toggler(app.phase4.ipa_auto_refresh_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleIpaAutoRefresh(v))),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            progress_bar(0.0..=1.0, remaining_frac)
                .girth(Length::Fixed(5.0))
                .length(Length::Fixed(210.0)),
        ]
        .spacing(6),
    )
}

fn usbmux_devices_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let daemon_badge = if app.phase4.usbmux_socket_ready {
        badge(tokens, "usbmuxd Ready", tokens.success)
    } else {
        badge(tokens, "usbmuxd Standby", tokens.text_muted)
    };

    let header_row = settings_row(
        tokens,
        t(locale, TextKey::KonnextIphoneUsbSection),
        t(locale, TextKey::ModDescKonnextIphone),
        row![
            daemon_badge,
            secondary_btn(
                tokens,
                p4_t(locale, P4Key::IphoneScanUsbBtn),
                Some(Message::Phase4(Phase4Msg::RefreshIphoneUsbDevices)),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );

    if app.phase4.iphone_usb_devices.is_empty() {
        return column![
            section_card(tokens, Some(t(locale, TextKey::KonnextIphoneUsbSection)), vec![header_row]),
            empty_state_card(
                tokens,
                "No USB iPhone",
                "Connect an iPhone via Lightning/USB-C, tap \"Trust This Computer\", and ensure usbmuxd is running.",
                p4_t(locale, P4Key::IphoneScanUsbBtn),
                Message::Phase4(Phase4Msg::RefreshIphoneUsbDevices),
            ),
        ]
        .spacing(12)
        .into();
    }

    let mut rows = vec![header_row];
    for dev in &app.phase4.iphone_usb_devices {
        let streaming = app.phase4.active_usb_stream_ids.contains(&dev.session_id);
        let mesh_shared = app.phase4.usb_mesh_shared_ids.contains(&dev.session_id);
        let sid = dev.session_id;
        let udid_hash_short = short_hash_prefix(&dev.udid_hash);
        rows.push(settings_row(
            tokens,
            format!("{} (iOS {})", dev.device_name, dev.ios_version),
            format!(
                "Hashed ID: {udid_hash_short} • Tunnel :{} • Touch {}",
                dev.tunnel_port,
                if dev.touch_enabled {
                    "Enabled"
                } else {
                    "View-only"
                }
            ),
            row![
                badge(
                    tokens,
                    if streaming { "Streaming" } else { "Idle" },
                    if streaming {
                        tokens.success
                    } else {
                        tokens.text_muted
                    },
                ),
                secondary_btn(
                    tokens,
                    p4_t(locale, P4Key::IphoneUsbStreamToggle),
                    Some(Message::Phase4(Phase4Msg::ToggleIphoneUsbStream {
                        session_id: sid,
                        enabled: !streaming,
                    })),
                ),
                if mesh_shared {
                    primary_btn(
                        tokens,
                        p4_t(locale, P4Key::IphoneUsbMeshToggle),
                        Some(Message::Phase4(Phase4Msg::ToggleIphoneUsbMeshShare {
                            session_id: sid,
                            shared: false,
                        })),
                    )
                } else {
                    secondary_btn(
                        tokens,
                        p4_t(locale, P4Key::IphoneUsbMeshToggle),
                        Some(Message::Phase4(Phase4Msg::ToggleIphoneUsbMeshShare {
                            session_id: sid,
                            shared: true,
                        })),
                    )
                },
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .wrap(),
        ));
    }

    section_card(
        tokens,
        Some(t(locale, TextKey::KonnextIphoneUsbSection)),
        rows,
    )
}

fn short_hash_prefix(hash: &[u8; 32]) -> String {
    let mut out = String::with_capacity(12);
    for b in &hash[..6] {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}
