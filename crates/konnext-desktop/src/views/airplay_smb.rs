//! `AirPlay & SMB` desktop view: `AirPlay` screen+audio receiver with optional
//! 4-digit pairing PIN, and user-space SMB share server (`smb://...`) with
//! read-only mode and CSPRNG masked credentials for iOS Files.

use iced::widget::{column, row, scrollable, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{Locale, TextKey, t};

use crate::app_phase4::{P4Key, Phase4Msg, p4_t, phase4_state_banners};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{badge, page_header, primary_btn, secondary_btn, section_card, settings_row};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavAirPlaySmb),
        t(locale, TextKey::SubAirPlaySmb),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::AirPlaySmb) {
        col = col.push(banner);
    }

    col = col
        .push(airplay_receiver_card(app, tokens, locale))
        .push(smb_share_card(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn airplay_receiver_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let ap = &app.phase4.airplay_status;
    let status_badge = if ap.active {
        badge(tokens, t(locale, TextKey::Active), tokens.success)
    } else {
        badge(tokens, "Stopped", tokens.text_muted)
    };
    let stream_badge = if ap.mirroring_active {
        badge(tokens, "Mirroring Live", tokens.accent)
    } else if ap.active && ap.audio_enabled {
        badge(tokens, "Audio Ready", tokens.accent)
    } else {
        badge(tokens, "Idle", tokens.text_muted)
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::AirPlayReceiverSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::AirPlayReceiverSection),
                format!(
                    "mDNS _airplay._tcp :{} • _raop._tcp :{}",
                    ap.airplay_port, ap.raop_port
                ),
                row![
                    status_badge,
                    toggler(app.phase4.airplay_receiver_enabled)
                        .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleAirPlayReceiver(v))),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                "Receiver Name",
                "Visible name advertised to iPhone, iPad, and Mac Control Center.",
                text_input("Konnext AirPlay", &ap.receiver_name)
                    .on_input(|s| Message::Phase4(Phase4Msg::SetAirPlayReceiverName(s)))
                    .width(210),
            ),
            settings_row(
                tokens,
                p4_t(locale, P4Key::AirPlayPinLabel),
                "Require a constant-time 4-digit PIN before starting AirPlay mirror or audio.",
                row![
                    toggler(app.phase4.airplay_pin_required)
                        .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleAirPlayPinRequired(v))),
                    text_input("4-digit PIN", app.phase4.airplay_pin_draft.as_str())
                        .secure(true)
                        .on_input(|s| Message::Phase4(Phase4Msg::SetAirPlayPin(s)))
                        .width(110),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                "Mirroring & Audio Indicator",
                ap.client_name
                    .as_deref()
                    .map_or("Waiting for Apple client connection", |c| c),
                row![
                    stream_badge,
                    secondary_btn(
                        tokens,
                        if ap.mirroring_active {
                            "Stop Mirror"
                        } else {
                            "Test Mirror"
                        },
                        ap.active.then_some(Message::Phase4(
                            Phase4Msg::ToggleAirPlayMirroringPreview(!ap.mirroring_active),
                        )),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
        ],
    )
}

fn smb_share_card(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let smb = &app.phase4.smb_offer;
    let host_ip = app
        .lan_ips
        .first()
        .map_or_else(|| "127.0.0.1".to_string(), ToString::to_string);
    let smb_uri = format!("smb://{host_ip}:{}/{}", smb.port, smb.share_name);
    let pw_badge = if app.phase4.smb_password_set {
        badge(
            tokens,
            format!("Password: {}", app.phase4.smb_password.masked_summary()),
            tokens.success,
        )
    } else {
        badge(tokens, "Password not generated", tokens.warning)
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::SmbShareSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::SmbShareSection),
                format!("Connect from iOS Files -> {smb_uri}"),
                row![
                    badge(
                        tokens,
                        if smb.active {
                            t(locale, TextKey::Active)
                        } else {
                            "Stopped"
                        },
                        if smb.active {
                            tokens.success
                        } else {
                            tokens.text_muted
                        },
                    ),
                    toggler(app.phase4.smb_share_enabled)
                        .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleSmbShare(v))),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                "Share Name",
                "User-space SMB 2.1/3.0 export inside your sandboxed shared folder (deletes via OS Trash).",
                text_input("KonnextShare", &app.phase4.smb_share_name_draft)
                    .on_input(|s| Message::Phase4(Phase4Msg::SetSmbShareName(s)))
                    .width(200),
            ),
            settings_row(
                tokens,
                p4_t(locale, P4Key::SmbReadOnlyLabel),
                "Prevent iOS Files clients from writing or deleting files in this share.",
                toggler(smb.read_only)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleSmbReadOnly(v))),
            ),
            settings_row(
                tokens,
                format!("Credentials (user: {})", smb.username),
                "Randomly generated credential token verified in constant time (never exposed in URI or logs).",
                row![
                    pw_badge,
                    primary_btn(
                        tokens,
                        p4_t(locale, P4Key::SmbRegenCreds),
                        Some(Message::Phase4(Phase4Msg::RegenerateSmbCredentials)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .wrap(),
            ),
        ],
    )
}
