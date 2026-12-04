use iced::widget::{column, image, pick_list, row, scrollable, text, text_input, toggler};
use iced::{Alignment, ContentFit, Element, Fill, Length};
use konnext_core::clipboard::{ClipboardHistoryTtl, decode_and_verify_png};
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
        t(locale, TextKey::NavClipboard),
        t(locale, TextKey::SubClipboard),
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
                badge(tokens, t(locale, TextKey::Active), tokens.success),
            ),
        ],
    );

    let persistent_section = view_persistent_section(app, tokens);

    let send_box = card(
        tokens,
        row![
            text_input("Send text directly to connected peers…", &app.clip_draft)
                .on_input(Message::ClipDraftChanged)
                .on_submit(Message::SendClipDraft)
                .width(Fill),
            primary_btn(
                tokens,
                t(locale, TextKey::Send),
                Some(Message::SendClipDraft),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );

    let history_section = view_history_section(app, tokens);

    scrollable(
        column![
            header,
            policy_section,
            persistent_section,
            send_box,
            history_section
        ]
        .spacing(14),
    )
    .height(Fill)
    .into()
}

fn view_persistent_section(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    section_card(
        tokens,
        Some(t(locale, TextKey::ClipboardPersistentSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::ClipboardPersistentToggle),
                "Encrypted at rest with ChaCha20Poly1305; automatically skips concealed & 2FA OTP items.",
                row![
                    badge(
                        tokens,
                        t(locale, TextKey::ClipboardEncryptedBadge),
                        tokens.success
                    ),
                    toggler(app.config.persistent_clipboard_enabled)
                        .on_toggle(Message::TogglePersistentClipboard),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::ClipboardTtlLabel),
                "Automatically expires older persisted items.",
                row![
                    pick_list(
                        ClipboardHistoryTtl::ALL.as_slice(),
                        Some(app.config.clipboard_ttl),
                        Message::ClipboardTtlChanged,
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::ClipboardClearHistory),
                        Some(Message::ClearPersistentClipboard),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::ClipboardPngSection),
                "Chunked BLAKE3-verified RGBA/PNG sync up to 16 MiB.",
                primary_btn(
                    tokens,
                    t(locale, TextKey::ClipboardSendSamplePng),
                    Some(Message::SendClipboardSamplePng),
                ),
            ),
        ],
    )
}

fn view_history_section(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    if app.clip_history.is_empty() {
        return card(
            tokens,
            text("No clipboard items synced yet in this session.")
                .size(13)
                .color(tokens.text_muted),
        );
    }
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
            let thumb: Element<'_, Message> = if let Some(img) = &entry.image_png
                && let Ok((w, h, rgba)) = decode_and_verify_png(&img.png_bytes)
            {
                let handle = image::Handle::from_rgba(w, h, rgba);
                image(handle)
                    .content_fit(ContentFit::Contain)
                    .width(Length::Fixed(36.0))
                    .height(Length::Fixed(36.0))
                    .into()
            } else {
                iced::widget::Space::new().width(0).into()
            };
            row![
                origin,
                thumb,
                text(preview).size(13).width(Fill),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::Copy),
                    Some(Message::CopyHistoryItem(txt)),
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
        })
        .collect();
    section_card(tokens, Some("Recent Clipboard History"), rows)
}
