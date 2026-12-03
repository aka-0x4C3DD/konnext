use iced::widget::{column, row, text, text_input};
use iced::{Alignment, Element, Fill};

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{card, primary_btn, secondary_btn};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let q = app.search_query.trim().to_ascii_lowercase();
    let mut results: Vec<Element<'_, Message>> = Vec::new();

    for page in Page::ALL {
        if !app.is_page_enabled(page) {
            continue;
        }
        if q.is_empty() || page.label().to_ascii_lowercase().contains(&q) {
            results.push(
                row![
                    text(format!("Go to {}", page.label())).size(14).width(Fill),
                    primary_btn(tokens, "Open", Some(Message::Navigate(page))),
                ]
                .align_y(Alignment::Center)
                .into(),
            );
        }
    }

    for peer in &app.peers {
        if q.is_empty() || peer.device_name.to_ascii_lowercase().contains(&q) {
            let fp = peer.fingerprint;
            results.push(
                row![
                    text(format!("Select peer {}", peer.device_name))
                        .size(14)
                        .width(Fill),
                    secondary_btn(tokens, "Focus", Some(Message::SelectPeer(fp))),
                ]
                .align_y(Alignment::Center)
                .into(),
            );
        }
    }

    card(
        tokens,
        column![
            row![
                text("Quick Search").size(18),
                iced::widget::Space::new().width(Fill),
                secondary_btn(tokens, "Esc", Some(Message::CloseSearch)),
            ]
            .align_y(Alignment::Center),
            text_input(
                "Type a module page or paired device name…",
                &app.search_query
            )
            .on_input(Message::SearchQueryChanged)
            .width(Fill),
            column(results).spacing(8),
        ]
        .spacing(10),
    )
}
