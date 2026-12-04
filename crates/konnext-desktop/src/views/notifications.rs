use iced::widget::{column, pick_list, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_core::notifications::AppRuleMode;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavNotifications),
        t(locale, TextKey::SubNotifications),
    );

    let quiet_section = section_card(
        tokens,
        Some("Mirroring & Quiet Hours"),
        vec![
            settings_row(
                tokens,
                "Quiet Hours (22:00 – 07:00)",
                "Silence OS popups during night hours while keeping alerts searchable in Activity.",
                toggler(app.config.quiet_hours.enabled).on_toggle(Message::ToggleQuietHours),
            ),
            settings_row(
                tokens,
                "CLI Task Completion Alerts",
                "Run `konnext --notify \"Build done\" \"Tests passed\"` from any terminal script.",
                badge(tokens, "--notify ready", tokens.accent),
            ),
        ],
    );

    let alert_composer = card(
        tokens,
        column![
            text("Send Notification to Connected Peers").size(15),
            row![
                text_input("Title (e.g. Deploy finished)", &app.task_alert_title)
                    .on_input(Message::TaskAlertTitleChanged)
                    .width(200),
                text_input("Optional message or 2FA code test…", &app.task_alert_body)
                    .on_input(Message::TaskAlertBodyChanged)
                    .on_submit(Message::SendTaskAlert)
                    .width(Fill),
                primary_btn(
                    tokens,
                    "Send Alert",
                    (!app.task_alert_title.trim().is_empty()).then_some(Message::SendTaskAlert),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(8),
    );

    let rules_section = view_rules_section(app, tokens);
    let feed_section = view_recent_notifications(app, tokens);

    scrollable(
        column![
            header,
            quiet_section,
            alert_composer,
            rules_section,
            feed_section
        ]
        .spacing(14),
    )
    .height(Fill)
    .into()
}

fn view_rules_section(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let add_row = row![
        text_input(
            "App name (e.g. Slack, Signal, Discord)",
            &app.notif_app_draft
        )
        .on_input(Message::NotifRuleAppDraftChanged)
        .width(Fill),
        pick_list(
            AppRuleMode::ALL.as_slice(),
            Some(app.notif_rule_draft),
            Message::NotifRuleModeDraftChanged,
        ),
        secondary_btn(
            tokens,
            "Add Rule",
            (!app.notif_app_draft.trim().is_empty()).then_some(Message::SaveNotifRule),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut rows: Vec<Element<'_, Message>> = vec![add_row.into()];
    let mut sorted_rules: Vec<(&String, &AppRuleMode)> = app.config.notif_rules.iter().collect();
    sorted_rules.sort_by(|a, b| a.0.cmp(b.0));

    for (app_name, mode) in sorted_rules {
        let name_pick = app_name.clone();
        let name_del = app_name.clone();
        rows.push(settings_row(
            tokens,
            app_name.clone(),
            "Custom per-app notification rule",
            row![
                pick_list(AppRuleMode::ALL.as_slice(), Some(*mode), move |m| {
                    Message::SetAppNotifRule(name_pick.clone(), m)
                }),
                secondary_btn(tokens, "Remove", Some(Message::RemoveNotifRule(name_del))),
            ]
            .spacing(6),
        ));
    }

    section_card(tokens, Some("Per-App Rules"), rows)
}

fn view_recent_notifications(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    if app.notifications.is_empty() {
        return card(
            tokens,
            column![
                text("No mirrored notifications yet").size(15),
                text("Incoming notifications from paired peers and `konnext --notify` task alerts appear here with one-click 2FA OTP copy, interactive actions, and inline replies.")
                    .size(13)
                    .color(tokens.text_muted),
            ]
            .spacing(6),
        );
    }

    let rows: Vec<Element<'_, Message>> = app
        .notifications
        .iter()
        .take(40)
        .map(|n| {
            let mut trailing = row![].spacing(6).align_y(Alignment::Center);
            if n.quiet {
                trailing = trailing.push(badge(tokens, "Quiet", tokens.text_muted));
            }
            if let Some(prog) = &n.progress {
                let p_label = if prog.completed {
                    t(locale, TextKey::NotifCompleted).to_string()
                } else if let Some(pct) = prog.percent {
                    format!("{pct}%")
                } else {
                    t(locale, TextKey::NotifProgressLabel).to_string()
                };
                trailing = trailing.push(badge(tokens, p_label, tokens.accent));
            }
            if let Some(otp) = &n.otp {
                trailing = trailing.push(primary_btn(
                    tokens,
                    format!("Copy OTP {otp}"),
                    Some(Message::CopyOtpSecret(otp.clone())),
                ));
            }
            for action in &n.actions {
                trailing = trailing.push(secondary_btn(
                    tokens,
                    action.label.clone(),
                    Some(Message::InvokeNotifAction(n.id, action.id.clone())),
                ));
            }
            if let Some(replied) = &n.last_reply {
                trailing =
                    trailing.push(badge(tokens, format!("Replied: {replied}"), tokens.success));
            }

            let draft = app.notif_reply_drafts.get(&n.id).map_or("", String::as_str);
            let nid = n.id;
            let reply_row: Element<'_, Message> = if n.supports_inline_reply {
                row![
                    text_input(t(locale, TextKey::NotifReplyPlaceholder), draft)
                        .on_input(move |s| Message::NotifReplyDraftChanged(nid, s))
                        .on_submit(Message::SendNotifReply(nid))
                        .width(Fill),
                    primary_btn(
                        tokens,
                        t(locale, TextKey::NotifSendReply),
                        (!draft.trim().is_empty()).then_some(Message::SendNotifReply(nid)),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
            } else {
                iced::widget::Space::new().height(0).into()
            };

            column![
                settings_row(
                    tokens,
                    format!("{} — {} ({})", n.app_name, n.title, n.from_device),
                    n.body.clone(),
                    trailing,
                ),
                reply_row,
            ]
            .spacing(6)
            .into()
        })
        .collect();

    section_card(tokens, Some("Recent Notifications"), rows)
}
