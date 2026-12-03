use iced::widget::{checkbox, column, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill};

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, primary_btn, secondary_btn};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = column![
        text("Shared Clipboard").size(24),
        text("Automatic loop-free clipboard sync with password-manager concealment guard.")
            .size(14)
            .color(tokens.text_muted),
    ]
    .spacing(4);

    let controls = card(
        tokens,
        column![
            row![
                checkbox(app.clip_sync.send)
                    .label("Send my copies to connected peers")
                    .on_toggle(Message::ToggleClipSend),
                checkbox(app.clip_sync.recv)
                    .label("Accept copies from connected peers")
                    .on_toggle(Message::ToggleClipRecv),
                iced::widget::Space::new().width(Fill),
                badge(tokens, "Concealed Secrets Guarded", tokens.success),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            row![
                text_input("Send text directly to connected peers…", &app.clip_draft)
                    .on_input(Message::ClipDraftChanged)
                    .on_submit(Message::SendClipDraft)
                    .width(Fill),
                primary_btn(tokens, "Send", Some(Message::SendClipDraft)),
            ]
            .spacing(8),
        ]
        .spacing(10),
    );

    let history_body: Element<'_, Message> = if app.clip_history.is_empty() {
        text("No clipboard items synced yet in this session.")
            .size(13)
            .color(tokens.text_muted)
            .into()
    } else {
        let rows: Vec<Element<'_, Message>> = app
            .clip_history
            .iter()
            .map(|entry| {
                let txt = entry.text.clone();
                let preview: String = entry.text.chars().take(90).collect();
                let origin = if entry.from_remote {
                    badge(tokens, "Remote", tokens.accent)
                } else {
                    badge(tokens, "Local", tokens.text_muted)
                };
                row![
                    origin,
                    text(preview).size(13).width(Fill),
                    secondary_btn(tokens, "Copy", Some(Message::CopyHistoryItem(txt))),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
            })
            .collect();
        scrollable(column(rows).spacing(8)).height(240).into()
    };

    column![header, controls, card(tokens, history_body)]
        .spacing(14)
        .into()
}
