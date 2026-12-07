//! `Phone unlock` desktop view: Proximity Lock (RSSI threshold + grace-period
//! + live RSSI indicator) and Touch ID / Windows Hello / Biometric Unlock
//!   challenge status & trigger.

use iced::widget::{Space, column, progress_bar, row, scrollable, slider, text, toggler};
use iced::{Alignment, Element, Fill, Length};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::Capability;
use konnext_proto::phase4::BiometricModality;

use crate::app_phase4::{
    BiometricChallengeStatus, P4Key, Phase4Msg, ProximityState, p4_t, phase4_state_banners,
};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavPhoneUnlock),
        t(locale, TextKey::SubPhoneUnlock),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::PhoneUnlock) {
        col = col.push(banner);
    }
    if let Some(peer) = app.active_peer()
        && !peer.granted_caps.contains(Capability::Unlock)
    {
        col = col.push(card(
            tokens,
            row![
                badge(tokens, "Unlock ACL", tokens.warning),
                Space::new().width(8),
                text(format!(
                    "{} lacks Unlock capability. Grant Unlock in Connection to accept biometric/proximity unlock.",
                    peer.device_name
                ))
                .size(12)
                .color(tokens.warning)
                .width(Fill),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::NavConnection),
                    Some(Message::Navigate(Page::Connection)),
                ),
            ]
            .align_y(Alignment::Center),
        ));
    }

    col = col
        .push(proximity_section(app, tokens, locale))
        .push(biometric_section(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn proximity_section(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let threshold = app.phase4.proximity_rssi_threshold_dbm;
    let grace = app.phase4.proximity_grace_secs;
    let (state_lbl, state_tint) = match app.phase4.proximity_state {
        ProximityState::Disabled => ("Disabled", tokens.text_muted),
        ProximityState::InRange => ("In Range (Unlocked)", tokens.success),
        ProximityState::GraceCountdown { secs_left } => {
            let _ = secs_left;
            ("Grace Countdown", tokens.warning)
        }
        ProximityState::Locked => ("Locked (Out of Range)", tokens.danger),
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneUnlockProximitySection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::PhoneUnlockProximitySection),
                t(locale, TextKey::ModDescPhoneUnlock),
                row![
                    badge(tokens, state_lbl, state_tint),
                    toggler(app.phase4.proximity_lock_enabled)
                        .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleProximityLock(v))),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                format!("RSSI Lock Threshold ({threshold} dBm)"),
                "Lock desktop automatically if paired phone signal remains below threshold.",
                row![
                    slider(-110_i16..=-35, threshold.clamp(-110, -35), |v| {
                        Message::Phase4(Phase4Msg::SetProximityThresholdDbm(v))
                    })
                    .width(150),
                    secondary_btn(
                        tokens,
                        "-5 dBm",
                        Some(Message::Phase4(Phase4Msg::SetProximityThresholdDbm(
                            threshold.saturating_sub(5),
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        "+5 dBm",
                        Some(Message::Phase4(Phase4Msg::SetProximityThresholdDbm(
                            threshold.saturating_add(5).min(0),
                        ))),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                format!("Grace Period ({grace} s)"),
                "Delay before locking after signal drops below threshold (1–300 s).",
                row![
                    slider(1_u16..=120, grace.clamp(1, 120), |v| {
                        Message::Phase4(Phase4Msg::SetProximityGraceSecs(v))
                    })
                    .width(150),
                    secondary_btn(
                        tokens,
                        "-5s",
                        Some(Message::Phase4(Phase4Msg::SetProximityGraceSecs(
                            grace.saturating_sub(5).max(1),
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        "+5s",
                        Some(Message::Phase4(Phase4Msg::SetProximityGraceSecs(
                            grace.saturating_add(5).min(300),
                        ))),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
            proximity_live_rssi_row(app, tokens, locale),
        ],
    )
}

fn proximity_live_rssi_row(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let rssi_frac = app.phase4.proximity_live_rssi_dbm.map_or(0.0, |dbm| {
        (f32::from(dbm.clamp(-100, -30) + 100) / 70.0).clamp(0.0, 1.0)
    });
    let rssi_label = app
        .phase4
        .proximity_live_rssi_dbm
        .map_or_else(|| "No signal".to_string(), |dbm| format!("{dbm} dBm"));

    settings_row(
        tokens,
        p4_t(locale, P4Key::PhoneUnlockLiveRssi),
        format!("Current sample: {rssi_label}"),
        column![
            row![
                badge(tokens, rssi_label, tokens.accent),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::Refresh),
                    Some(Message::Phase4(Phase4Msg::ProbeProximityRssi)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            progress_bar(0.0..=1.0, rssi_frac)
                .girth(Length::Fixed(6.0))
                .length(Length::Fixed(200.0)),
        ]
        .spacing(6),
    )
}

fn biometric_section(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let modalities = [
        (BiometricModality::TouchId, "Touch ID"),
        (BiometricModality::WindowsHello, "Windows Hello"),
        (BiometricModality::Fingerprint, "Fingerprint"),
        (BiometricModality::FaceId, "Face ID"),
    ];
    let mod_buttons = modalities.into_iter().map(|(m, lbl)| {
        let msg = Some(Message::Phase4(Phase4Msg::SelectBiometricModality(m)));
        if app.phase4.biometric_modality == m {
            primary_btn(tokens, lbl, msg)
        } else {
            secondary_btn(tokens, lbl, msg)
        }
    });

    let (status_lbl, status_tint) = match &app.phase4.biometric_status {
        BiometricChallengeStatus::Idle => ("Idle", tokens.text_muted),
        BiometricChallengeStatus::Pending => ("Awaiting Phone Biometric", tokens.warning),
        BiometricChallengeStatus::Unlocked => ("Verified & Unlocked", tokens.success),
        BiometricChallengeStatus::Denied(_) => ("Denied", tokens.danger),
    };

    let mut action_row = row![
        badge(tokens, status_lbl, status_tint),
        primary_btn(
            tokens,
            p4_t(locale, P4Key::PhoneUnlockTrigger),
            Some(Message::Phase4(Phase4Msg::TriggerBiometricChallenge)),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if app.phase4.biometric_challenge.is_some() {
        action_row = action_row
            .push(secondary_btn(
                tokens,
                p4_t(locale, P4Key::PhoneUnlockApproveSim),
                Some(Message::Phase4(Phase4Msg::ResolveBiometricChallenge {
                    approved: true,
                })),
            ))
            .push(secondary_btn(
                tokens,
                p4_t(locale, P4Key::PhoneUnlockDeclineSim),
                Some(Message::Phase4(Phase4Msg::ResolveBiometricChallenge {
                    approved: false,
                })),
            ));
    }

    let action_wrap = action_row.wrap();

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneUnlockBiometricSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::PhoneUnlockBiometricSection),
                "Approve OS lock/UAC prompts from Touch ID, Face ID, or Android BiometricPrompt using domain-separated Ed25519 signatures.",
                toggler(app.phase4.biometric_unlock_enabled)
                    .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleBiometricUnlock(v))),
            ),
            settings_row(
                tokens,
                "Preferred Authenticator Modality",
                "Target biometric sensor displayed in unlock prompts.",
                row(mod_buttons).spacing(6).wrap(),
            ),
            settings_row(
                tokens,
                "Challenge Dispatch",
                "Issues a single-use 32-byte nonce challenge with 30s TTL.",
                action_wrap,
            ),
        ],
    )
}
