use iced::widget::{column, row, text, text_input};
use iced::{Alignment, Element, Fill};

use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{card, primary_btn, secondary_btn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchEntry {
    pub label: String,
    pub page: Page,
}

const fn page_keywords(page: Page) -> &'static str {
    match page {
        Page::Overview => "overview home status desk",
        Page::Connection => "connection pair sas qr troubleshooter doctor capabilities",
        Page::Mouse => "mouse pointer edge portal monitor layout kvm",
        Page::Keyboard => "keyboard modifiers hotkeys ctrl super swap",
        Page::Remote => "remote trackpad dpad presentation",
        Page::Mirroring => "mirroring screen stream laser pointer pen annotate",
        Page::ShareScreen => "share screen virtual display extended monitor",
        Page::Apps => "apps remote application windows move window stream",
        Page::Activity => "activity timeline history events",
        Page::Clipboard => "clipboard copy paste sync",
        Page::Notifications => "notifications alerts quiet hours otp 2fa",
        Page::Files => "file sharing shelf transfer blake3",
        Page::Mount => "mount webdav sftp fuse network drive",
        Page::Drop => "drop notes scratchpad links",
        Page::Audio => "audio sound microphone mixer volume mpris now playing media",
        Page::CameraController => "camera & controller webcam virtual camera v4l2 gamepad",
        Page::Terminal => "terminal shell pty ssh console",
        Page::General => "general settings theme appearance modules tray",
        Page::About => "about version updates logs editions",
    }
}

#[must_use]
pub fn matching_entries(app: &KonnextApp, query: &str) -> Vec<SearchEntry> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for page in Page::ALL {
        if !app.is_page_enabled(page) {
            continue;
        }
        let label_lc = page.label().to_ascii_lowercase();
        if q.is_empty() || label_lc.contains(&q) || page_keywords(page).contains(&q) {
            out.push(SearchEntry {
                label: format!("Go to {}", page.label()),
                page,
            });
        }
        if page == Page::Files
            && (q.is_empty() || "konnext drive & shared folders sync conflict trash".contains(&q))
        {
            out.push(SearchEntry {
                label: "Go to Konnext Drive & Shared Folders".to_string(),
                page: Page::Files,
            });
        }
    }
    out
}

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let q = app.search_query.trim().to_ascii_lowercase();
    let mut results: Vec<Element<'_, Message>> = matching_entries(app, &app.search_query)
        .into_iter()
        .take(12)
        .map(|entry| {
            row![
                text(entry.label).size(14).width(Fill),
                primary_btn(tokens, "Open", Some(Message::Navigate(entry.page))),
            ]
            .align_y(Alignment::Center)
            .into()
        })
        .collect();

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
