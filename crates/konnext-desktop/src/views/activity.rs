use iced::widget::{column, row, scrollable, text};
use iced::{Alignment, Element, Fill};
use konnext_core::activity::ActivityCategory;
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
        t(locale, TextKey::NavActivity),
        t(locale, TextKey::SubActivity),
    );

    let mut filter_row = row![].spacing(6).align_y(Alignment::Center);
    for cat in ActivityCategory::ALL {
        let active = app.activity_filter == cat;
        let btn = if active {
            primary_btn(
                tokens,
                cat.label(),
                Some(Message::ActivityFilterChanged(cat)),
            )
        } else {
            secondary_btn(
                tokens,
                cat.label(),
                Some(Message::ActivityFilterChanged(cat)),
            )
        };
        filter_row = filter_row.push(btn);
    }
    filter_row = filter_row.push(iced::widget::Space::new().width(Fill));
    filter_row = filter_row.push(secondary_btn(tokens, "Clear", Some(Message::ClearActivity)));

    let filtered = app.activity.items(app.activity_filter);
    let feed: Element<'_, Message> = if filtered.is_empty() {
        card(
            tokens,
            column![
                text("No activity recorded yet in this category").size(15),
                text("Pair a device, sync clipboard text, mirror a notification, or drop a file to see live timeline entries here.")
                    .size(13)
                    .color(tokens.text_muted),
            ]
            .spacing(6),
        )
    } else {
        let rows: Vec<Element<'_, Message>> = filtered
            .into_iter()
            .take(50)
            .map(|item| {
                let trailing: Element<'_, Message> = match item.copy_payload {
                    Some(payload) => row![
                        badge(tokens, item.category.label(), tokens.accent),
                        secondary_btn(tokens, "Copy", Some(Message::CopyTextSilent(payload))),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into(),
                    None => badge(tokens, item.category.label(), tokens.text_muted),
                };
                settings_row(tokens, item.title, item.detail, trailing)
            })
            .collect();
        section_card(tokens, Some("Recent Timeline"), rows)
    };

    scrollable(column![header, card(tokens, filter_row), feed].spacing(14))
        .height(Fill)
        .into()
}
