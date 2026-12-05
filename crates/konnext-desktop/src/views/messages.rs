use iced::widget::{Space, column, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_core::phone_modules::{PhoneSessionState, is_phone_os};
use konnext_proto::Capability;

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
        t(locale, TextKey::NavMessages),
        t(locale, TextKey::SubMessages),
    );

    let Some(peer) = app.active_peer().filter(|p| is_phone_os(p.os)) else {
        return scrollable(column![header, no_phone_card(tokens, locale)].spacing(14))
            .height(Fill)
            .into();
    };
    let has_cap = peer.granted_caps.contains(Capability::Telephony);
    let session = app.phone.session(peer.fingerprint);

    let mut content = column![header, flavor_banner(tokens, locale, session)].spacing(14);
    if !has_cap {
        content = content.push(permission_banner(
            tokens,
            locale,
            t(locale, TextKey::CapabilityTelephony),
        ));
    }

    content = content
        .push(threads_and_history_section(app, tokens, session))
        .push(sms_compose_section(app, tokens, has_cap))
        .push(messaging_app_reply_section(app, tokens, session, has_cap));

    scrollable(content).height(Fill).into()
}

fn no_phone_card(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
) -> Element<'static, Message> {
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
    )
}

fn flavor_banner(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&PhoneSessionState>,
) -> Element<'static, Message> {
    let is_standard = session.is_some_and(PhoneSessionState::is_standard_flavor);
    let (badge_label, tint, desc) = if is_standard {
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
            badge(tokens, badge_label, tint),
            Space::new().width(8),
            text(desc).size(12).color(tokens.text_muted).width(Fill),
        ]
        .align_y(Alignment::Center),
    )
}

fn permission_banner(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    cap_name: &str,
) -> Element<'_, Message> {
    card(
        tokens,
        row![
            badge(tokens, cap_name, tokens.danger),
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
    )
}

fn threads_and_history_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
) -> Element<'a, Message> {
    let locale = app.locale();
    let threads = session.map_or(&[][..], |s| s.sms_threads.as_slice());
    let messages = session.map_or(&[][..], |s| s.sms_messages.as_slice());
    let selected_id = app
        .phone
        .selected_sms_thread
        .as_deref()
        .or_else(|| threads.first().map(|t| t.thread_id.as_str()));

    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    if threads.is_empty() {
        rows.push(
            text("No SMS / MMS / RCS threads synced yet.")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        );
    } else {
        for thread in threads {
            let active = selected_id == Some(thread.thread_id.as_str());
            let mut trailing = row![].spacing(6).align_y(Alignment::Center);
            if thread.unread_count > 0 {
                trailing = trailing.push(badge(
                    tokens,
                    thread.unread_count.to_string(),
                    tokens.accent,
                ));
            }
            trailing = trailing.push(if active {
                primary_btn(tokens, &thread.address, None)
            } else {
                secondary_btn(
                    tokens,
                    &thread.address,
                    Some(Message::Phone(PhoneMsg::SelectSmsThread(
                        thread.thread_id.clone(),
                    ))),
                )
            });
            rows.push(settings_row(
                tokens,
                &thread.contact_name,
                &thread.snippet,
                trailing,
            ));
        }
    }

    if let Some(tid) = selected_id {
        let mut msg_col = column![].spacing(6);
        let thread_msgs: Vec<_> = messages.iter().filter(|m| m.thread_id == tid).collect();
        if thread_msgs.is_empty() {
            msg_col = msg_col.push(
                text("No messages loaded in this thread yet.")
                    .size(12)
                    .color(tokens.text_muted),
            );
        } else {
            for m in thread_msgs {
                let dir_badge = if m.outgoing {
                    badge(tokens, "You", tokens.accent)
                } else {
                    badge(tokens, &m.sender, tokens.success)
                };
                let mut line = row![dir_badge, Space::new().width(6)].align_y(Alignment::Center);
                if m.is_mms {
                    line = line.push(badge(tokens, "MMS", tokens.warning));
                    line = line.push(Space::new().width(6));
                }
                line = line.push(
                    text(&m.body)
                        .size(13)
                        .color(tokens.text_primary)
                        .width(Fill),
                );
                msg_col = msg_col.push(line);
            }
        }
        rows.push(msg_col.into());
    }

    section_card(tokens, Some(t(locale, TextKey::MsgThreadsSection)), rows)
}

fn sms_compose_section(
    app: &KonnextApp,
    tokens: ThemeTokens,
    has_cap: bool,
) -> Element<'_, Message> {
    let locale = app.locale();
    let can_send = has_cap
        && !app.phone.sms_recipient_draft.trim().is_empty()
        && !app.phone.sms_body_draft.trim().is_empty();
    let form = column![
        text_input("+15550123", &app.phone.sms_recipient_draft)
            .on_input(|s| Message::Phone(PhoneMsg::SmsRecipientChanged(s)))
            .width(Fill),
        row![
            text_input(
                t(locale, TextKey::MsgReplyPlaceholder),
                &app.phone.sms_body_draft,
            )
            .on_input(|s| Message::Phone(PhoneMsg::SmsBodyChanged(s)))
            .width(Fill),
            primary_btn(
                tokens,
                t(locale, TextKey::MsgSendSms),
                can_send.then_some(Message::Phone(PhoneMsg::SendSms)),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(8);

    section_card(
        tokens,
        Some(t(locale, TextKey::MsgComposeSection)),
        vec![form.into()],
    )
}

fn messaging_app_reply_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
    has_cap: bool,
) -> Element<'a, Message> {
    let locale = app.locale();
    let can_send = has_cap
        && !app.phone.msg_reply_pkg_draft.trim().is_empty()
        && !app.phone.msg_reply_key_draft.trim().is_empty()
        && !app.phone.msg_reply_body_draft.trim().is_empty();

    let mut rows: Vec<Element<'a, Message>> = vec![
        column![
            row![
                text_input(
                    "com.whatsapp / org.telegram.messenger",
                    &app.phone.msg_reply_pkg_draft
                )
                .on_input(|s| Message::Phone(PhoneMsg::MsgReplyPkgChanged(s)))
                .width(Fill),
                text_input("Notification key", &app.phone.msg_reply_key_draft)
                    .on_input(|s| Message::Phone(PhoneMsg::MsgReplyKeyChanged(s)))
                    .width(200),
            ]
            .spacing(8),
            row![
                text_input(
                    t(locale, TextKey::MsgReplyPlaceholder),
                    &app.phone.msg_reply_body_draft,
                )
                .on_input(|s| Message::Phone(PhoneMsg::MsgReplyBodyChanged(s)))
                .width(Fill),
                primary_btn(
                    tokens,
                    t(locale, TextKey::MsgSendSms),
                    can_send.then_some(Message::Phone(PhoneMsg::SendMessagingReply)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8)
        .into(),
    ];

    if let Some(st) = session {
        for queued in &st.pending_messaging_replies {
            rows.push(settings_row(
                tokens,
                &queued.package_name,
                &queued.reply_text,
                badge(tokens, &queued.notification_key, tokens.success),
            ));
        }
    }

    section_card(tokens, Some(t(locale, TextKey::MsgAppQuickReplies)), rows)
}
