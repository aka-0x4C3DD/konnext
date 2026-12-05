use iced::widget::{Space, column, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_core::phone_modules::{PhoneSessionState, is_phone_os};
use konnext_proto::Capability;
use konnext_proto::mobile::{CallDirection, CallState};

use crate::state::{KonnextApp, Message, Page, PhoneMsg};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavCalls),
        t(locale, TextKey::SubCalls),
    );

    let Some(peer) = app.active_peer().filter(|p| is_phone_os(p.os)) else {
        return scrollable(
            column![
                header,
                card(
                    tokens,
                    column![
                        text(t(locale, TextKey::PhoneNoPeerBanner))
                            .size(14)
                            .color(tokens.text_muted),
                        secondary_btn(
                            tokens,
                            t(locale, TextKey::NavConnection),
                            Some(Message::Navigate(Page::Connection)),
                        ),
                    ]
                    .spacing(10),
                ),
            ]
            .spacing(14),
        )
        .height(Fill)
        .into();
    };

    let has_cap = peer.granted_caps.contains(Capability::Telephony);
    let session = app.phone.session(peer.fingerprint);
    let mut content = column![header, flavor_banner(tokens, locale, session)].spacing(14);
    if !has_cap {
        content = content.push(card(
            tokens,
            row![
                badge(
                    tokens,
                    t(locale, TextKey::CapabilityTelephony),
                    tokens.danger,
                ),
                Space::new().width(8),
                text(t(locale, TextKey::MsgPermissionMissing))
                    .size(13)
                    .color(tokens.danger)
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

    if let Some(st) = session
        && let Some(call) = &st.active_call
    {
        content = content.push(active_call_card(
            tokens,
            locale,
            peer.fingerprint,
            st,
            call,
            has_cap,
        ));
    }

    content = content
        .push(dialer_section(app, tokens, session, has_cap))
        .push(call_logs_section(tokens, locale, session));

    scrollable(content).height(Fill).into()
}

fn flavor_banner(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&PhoneSessionState>,
) -> Element<'static, Message> {
    let is_standard = session.is_some_and(PhoneSessionState::is_standard_flavor);
    let (label, tint, desc) = if is_standard {
        (
            "Standard / F-Droid",
            tokens.warning,
            t(locale, TextKey::MsgStandardFlavorBanner),
        )
    } else {
        (
            "Full APK / Mobile",
            tokens.success,
            t(locale, TextKey::MsgFullFlavorBanner),
        )
    };
    card(
        tokens,
        row![
            badge(tokens, label, tint),
            Space::new().width(8),
            text(desc).size(12).color(tokens.text_muted).width(Fill),
        ]
        .align_y(Alignment::Center),
    )
}

fn active_call_card<'a>(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    peer_fp: konnext_proto::identity::CertFingerprint,
    st: &'a PhoneSessionState,
    call: &'a konnext_proto::mobile::CallStateEvent,
    has_cap: bool,
) -> Element<'a, Message> {
    let (state_text, state_tint) = match call.state {
        CallState::Ringing => (t(locale, TextKey::CallRinging), tokens.warning),
        CallState::Active => (t(locale, TextKey::CallActive), tokens.success),
        CallState::Ended => (t(locale, TextKey::CallEnded), tokens.text_muted),
        CallState::Idle => (t(locale, TextKey::CallIdle), tokens.text_muted),
    };
    let caller = if call.display_name.is_empty() {
        call.number.as_str()
    } else {
        call.display_name.as_str()
    };

    let mut badges = row![badge(tokens, state_text, state_tint)].spacing(6);
    if st.bluetooth_hfp_active {
        badges = badges.push(badge(
            tokens,
            t(locale, TextKey::CallBluetoothHfp),
            tokens.accent,
        ));
    }
    if st.media_auto_paused {
        badges = badges.push(badge(
            tokens,
            t(locale, TextKey::CallMediaAutoPaused),
            tokens.success,
        ));
    }

    let mut buttons = row![].spacing(8);
    if call.state == CallState::Ringing {
        buttons = buttons
            .push(primary_btn(
                tokens,
                t(locale, TextKey::CallAnswer),
                has_cap.then_some(Message::Phone(PhoneMsg::AnswerCall {
                    peer_fp,
                    call_id: call.call_id.clone(),
                })),
            ))
            .push(secondary_btn(
                tokens,
                t(locale, TextKey::CallDecline),
                has_cap.then_some(Message::Phone(PhoneMsg::DeclineCall {
                    peer_fp,
                    call_id: call.call_id.clone(),
                })),
            ));
    } else if call.state == CallState::Active {
        buttons = buttons.push(secondary_btn(
            tokens,
            t(locale, TextKey::CallHangup),
            has_cap.then_some(Message::Phone(PhoneMsg::HangupCall {
                peer_fp,
                call_id: call.call_id.clone(),
            })),
        ));
    }

    card(
        tokens,
        column![
            badges,
            row![
                column![
                    text(caller).size(16).color(tokens.text_primary),
                    text(&call.number).size(12).color(tokens.text_muted),
                ]
                .spacing(2)
                .width(Fill),
                buttons,
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(8),
    )
}

fn dialer_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
    has_cap: bool,
) -> Element<'a, Message> {
    let locale = app.locale();
    let hfp_on = session.is_some_and(|s| s.bluetooth_hfp_active);
    let can_dial = has_cap && !app.phone.dial_number_draft.trim().is_empty();

    section_card(
        tokens,
        Some(t(locale, TextKey::CallDialerSection)),
        vec![
            row![
                text_input("+15550199", &app.phone.dial_number_draft)
                    .on_input(|s| Message::Phone(PhoneMsg::DialNumberChanged(s)))
                    .width(Fill),
                primary_btn(
                    tokens,
                    t(locale, TextKey::CallDial),
                    can_dial.then_some(Message::Phone(PhoneMsg::DialCall)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
            settings_row(
                tokens,
                t(locale, TextKey::CallBluetoothHfp),
                t(locale, TextKey::CallMediaAutoPaused),
                toggler(hfp_on).on_toggle_maybe(
                    has_cap.then_some(|v| Message::Phone(PhoneMsg::ToggleBluetoothHfp(v))),
                ),
            ),
        ],
    )
}

fn call_logs_section<'a>(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&'a PhoneSessionState>,
) -> Element<'a, Message> {
    let logs = session.map_or(&[][..], |s| s.call_logs.as_slice());
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    if logs.is_empty() {
        rows.push(
            text("No call logs received from phone yet.")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        );
    } else {
        for entry in logs {
            let (dir_label, tint) = match entry.direction {
                CallDirection::Incoming => ("IN", tokens.success),
                CallDirection::Outgoing => ("OUT", tokens.accent),
                CallDirection::Missed => ("MISSED", tokens.danger),
                CallDirection::Rejected => ("DECLINED", tokens.warning),
            };
            let title = if entry.display_name.is_empty() {
                entry.number.as_str()
            } else {
                entry.display_name.as_str()
            };
            rows.push(settings_row(
                tokens,
                title,
                format!("{} • {}s", entry.number, entry.duration_secs),
                badge(tokens, dir_label, tint),
            ));
        }
    }
    section_card(tokens, Some(t(locale, TextKey::CallLogSection)), rows)
}
