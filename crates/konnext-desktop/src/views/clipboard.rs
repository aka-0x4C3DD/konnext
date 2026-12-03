use iced::widget::{column, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Element, Fill};

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        "Clipboard",
        "Automatic loop-free clipboard sync with password-manager concealment guard.",
    );

    let policy_section = section_card(
        tokens,
        Some("Sync Policy"),
        vec![
            settings_row(
                tokens,
                "Send my copies to connected peers",
                "Broadcast new local clipboard text automatically unless marked concealed.",
                toggler(app.clip_sync.send).on_toggle(Message::ToggleClipSend),
            ),
            settings_row(
                tokens,
                "Accept copies from connected peers",
                "Write verified remote clipboard updates onto this machine.",
                toggler(app.clip_sync.recv).on_toggle(Message::ToggleClipRecv),
            ),
            settings_row(
                tokens,
                "Password-manager concealment guard",
                "Ignores KeePassXC, Bitwarden, macOS ConcealedType, and Windows history-excluded items.",
                badge(tokens, "Active", tokens.success),
            ),
        ],
    );

    let send_box = card(
        tokens,
        row![
            text_input("Send text directly to connected peers…", &app.clip_draft)
                .on_input(Message::ClipDraftChanged)
                .on_submit(Message::SendClipDraft)
                .width(Fill),
            primary_btn(tokens, "Send", Some(Message::SendClipDraft)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );

    let history_section: Element<'_, Message> = if app.clip_history.is_empty() {
        card(
            tokens,
            text("No clipboard items synced yet in this session.")
                .size(13)
                .color(tokens.text_muted),
        )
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
        section_card(tokens, Some("Recent Clipboard History"), rows)
    };

    scrollable(column![header, policy_section, send_box, history_section].spacing(14))
        .height(Fill)
        .into()
}
