use iced::widget::{column, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavDrop),
        t(locale, TextKey::SubDrop),
    );

    let target_label = if app.drop_scope.is_active_only() {
        app.active_peer().map_or_else(
            || "Selected Peer".to_string(),
            |p| format!("Only {}", p.device_name),
        )
    } else {
        "All connected peers".to_string()
    };

    let composer = card(
        tokens,
        column![
            row![
                text_input(
                    "Drop a note, link, or command snippet (max 8,000 chars)…",
                    &app.drop_draft
                )
                .on_input(Message::DropDraftChanged)
                .on_submit(Message::PostDropNote)
                .width(Fill),
                primary_btn(
                    tokens,
                    "Post Drop",
                    (!app.drop_draft.trim().is_empty()).then_some(Message::PostDropNote),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            row![
                toggler(app.drop_scope.is_active_only())
                    .label(format!("Target: {target_label}"))
                    .on_toggle(Message::ToggleDropTargetOnlyActive),
                iced::widget::Space::new().width(Fill),
                secondary_btn(
                    tokens,
                    "Drop Quick File (<= 5 MiB)…",
                    Some(Message::PickDropFileRequested),
                ),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(10),
    );

    let room_feed: Element<'_, Message> = if app.drop_items.is_empty() {
        card(
            tokens,
            column![
                text("Drop room is empty").size(15),
                text("Post a snippet or drop a quick file to keep it ready across every connected desk.")
                    .size(13)
                    .color(tokens.text_muted),
            ]
            .spacing(6),
        )
    } else {
        let rows: Vec<Element<'_, Message>> = app
            .drop_items
            .iter()
            .map(|item| {
                let origin = if item.from_local {
                    badge(tokens, "You", tokens.accent)
                } else {
                    badge(tokens, item.from_name.as_str(), tokens.success)
                };
                settings_row(
                    tokens,
                    item.from_name.clone(),
                    item.text.clone(),
                    row![
                        origin,
                        secondary_btn(
                            tokens,
                            "Copy",
                            Some(Message::CopyTextSilent(item.text.clone()))
                        ),
                        secondary_btn(tokens, "Delete", Some(Message::DeleteDropEntry(item.id))),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
            })
            .collect();
        section_card(tokens, Some("Drop Room"), rows)
    };

    scrollable(column![header, composer, room_feed].spacing(14))
        .height(Fill)
        .into()
}
