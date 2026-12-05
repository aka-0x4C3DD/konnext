use std::collections::BTreeSet;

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
        t(locale, TextKey::NavPhotos),
        t(locale, TextKey::SubPhotos),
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

    let has_files = peer.granted_caps.contains(Capability::Files);
    let session = app.phone.session(peer.fingerprint);
    let mut content = column![header].spacing(14);
    if !has_files {
        content = content.push(card(
            tokens,
            row![
                badge(tokens, "Files", tokens.danger),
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

    content = content
        .push(backup_section(app, tokens, session, has_files))
        .push(gallery_section(app, tokens, session));

    scrollable(content).height(Fill).into()
}

fn backup_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
    has_files: bool,
) -> Element<'a, Message> {
    let locale = app.locale();
    let dir_label = app
        .phone
        .photo_backup_dir
        .as_ref()
        .map_or_else(|| "Not selected".to_string(), |p| p.display().to_string());
    let synced = session.map_or(app.phone.photo_backup_synced, |s| {
        s.backup_synced_count.max(app.phone.photo_backup_synced)
    });
    let pending = session.map_or(app.phone.photo_backup_pending, |s| s.backup_pending_count);
    let can_start = has_files && app.phone.photo_backup_dir.is_some();

    section_card(
        tokens,
        Some(t(locale, TextKey::PhotosBackupSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::PhotosPickBackupFolder),
                dir_label,
                secondary_btn(
                    tokens,
                    t(locale, TextKey::PhotosPickBackupFolder),
                    Some(Message::Phone(PhoneMsg::PickPhotoBackupDir)),
                ),
            ),
            row![
                text(t(locale, TextKey::PhotosAlbumsLabel))
                    .size(13)
                    .color(tokens.text_muted),
                Space::new().width(8),
                text_input("Camera", &app.phone.photo_backup_album)
                    .on_input(|s| Message::Phone(PhoneMsg::BackupAlbumChanged(s)))
                    .width(Fill),
                badge(
                    tokens,
                    format!("{synced} {}", t(locale, TextKey::PhotosBackupSynced)),
                    tokens.success,
                ),
                badge(
                    tokens,
                    format!("{pending} {}", t(locale, TextKey::PhotosBackupPending)),
                    if pending > 0 {
                        tokens.warning
                    } else {
                        tokens.text_muted
                    },
                ),
                primary_btn(
                    tokens,
                    t(locale, TextKey::PhotosStartBackup),
                    can_start.then_some(Message::Phone(PhoneMsg::StartPhotoBackup)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
            text(t(locale, TextKey::PhotosTrashRemoved))
                .size(12)
                .color(tokens.text_muted)
                .into(),
        ],
    )
}

fn gallery_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
) -> Element<'a, Message> {
    let locale = app.locale();
    let items = session.map_or(&[][..], |s| s.photos.as_slice());
    let mut albums = BTreeSet::new();
    for item in items {
        albums.insert(item.album.as_str());
    }

    let mut album_bar = row![if app.phone.selected_photo_album.is_none() {
        primary_btn(tokens, "All", None)
    } else {
        secondary_btn(
            tokens,
            "All",
            Some(Message::Phone(PhoneMsg::SelectPhotoAlbum(None))),
        )
    }]
    .spacing(6);
    for album in albums {
        let active = app.phone.selected_photo_album.as_deref() == Some(album);
        album_bar = album_bar.push(if active {
            primary_btn(tokens, album, None)
        } else {
            secondary_btn(
                tokens,
                album,
                Some(Message::Phone(PhoneMsg::SelectPhotoAlbum(Some(
                    album.to_string(),
                )))),
            )
        });
    }

    let filtered: Vec<_> = items
        .iter()
        .filter(|p| {
            app.phone
                .selected_photo_album
                .as_deref()
                .is_none_or(|a| a == p.album)
        })
        .collect();

    let mut rows: Vec<Element<'a, Message>> = vec![album_bar.into()];
    if filtered.is_empty() {
        rows.push(
            text("No photos synced from phone gallery yet.")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        );
    } else {
        for item in filtered {
            let thumb_bytes = session
                .and_then(|s| s.photo_thumbnails.get(&item.id))
                .map(Vec::len);
            let thumb_badge = match thumb_bytes {
                Some(len) => badge(tokens, format!("Thumb {len} B"), tokens.success),
                None => badge(tokens, "Meta", tokens.text_muted),
            };
            rows.push(settings_row(
                tokens,
                &item.filename,
                format!(
                    "{} • {}×{} • {} KiB",
                    item.album,
                    item.width,
                    item.height,
                    item.size / 1024
                ),
                row![badge(tokens, "BLAKE3", tokens.accent), thumb_badge].spacing(6),
            ));
        }
    }

    section_card(tokens, Some(t(locale, TextKey::PhotosGallerySection)), rows)
}
