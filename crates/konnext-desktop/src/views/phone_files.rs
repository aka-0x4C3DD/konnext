use iced::widget::{Space, column, container, row, scrollable, text, toggler};
use iced::{Alignment, Background, Border, Element, Fill, Length, Theme};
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
        t(locale, TextKey::NavPhoneFiles),
        t(locale, TextKey::SubPhoneFiles),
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

    content =
        content
            .push(storage_section(tokens, locale, session))
            .push(mount_and_transfer_section(
                tokens, locale, session, has_files,
            ));

    scrollable(content).height(Fill).into()
}

fn storage_section<'a>(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&'a PhoneSessionState>,
) -> Element<'a, Message> {
    let summary = session.and_then(|s| s.storage);
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    if let Some(st) = summary {
        let used = st.total_bytes.saturating_sub(st.available_bytes);
        let used_mib = used / (1024 * 1024);
        let avail_mib = st.available_bytes / (1024 * 1024);
        let used_tenths = (used_mib.saturating_mul(10)) / 1024;
        let avail_tenths = (avail_mib.saturating_mul(10)) / 1024;
        let used_label = format!(
            "{}.{} GiB {}",
            used_tenths / 10,
            used_tenths % 10,
            t(locale, TextKey::PhoneFilesUsed)
        );
        let avail_label = format!(
            "{}.{} GiB {}",
            avail_tenths / 10,
            avail_tenths % 10,
            t(locale, TextKey::PhoneFilesAvailable),
        );
        let pct_u64 = used
            .saturating_mul(100)
            .checked_div(st.total_bytes)
            .map_or(0, |p| p.min(100));
        let pct = u16::try_from(pct_u64).unwrap_or(100);
        let fill_color = tokens.accent;
        let track_color = tokens.window_bg;
        let border_color = tokens.border_color;
        let fill_portion = u16::max(1, pct);
        let empty_portion = u16::max(1, 100u16.saturating_sub(pct));

        let bar = container(
            row![
                container(Space::new().height(10))
                    .width(Length::FillPortion(fill_portion))
                    .style(move |_: &Theme| container::Style {
                        background: Some(Background::Color(fill_color)),
                        ..Default::default()
                    }),
                container(Space::new().height(10))
                    .width(Length::FillPortion(empty_portion))
                    .style(move |_: &Theme| container::Style {
                        background: Some(Background::Color(track_color)),
                        ..Default::default()
                    }),
            ]
            .width(Fill),
        )
        .width(Fill)
        .style(move |_: &Theme| container::Style {
            border: Border {
                color: border_color,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        });

        rows.push(
            column![
                row![
                    badge(tokens, used_label, tokens.accent),
                    Space::new().width(8),
                    badge(tokens, avail_label, tokens.success),
                ]
                .align_y(Alignment::Center),
                bar,
            ]
            .spacing(8)
            .into(),
        );
    } else {
        rows.push(
            text("Waiting for PhoneStorage telemetry from phone peer.")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        );
    }
    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneFilesStorageSection)),
        rows,
    )
}

fn mount_and_transfer_section(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&PhoneSessionState>,
    has_files: bool,
) -> Element<'_, Message> {
    let quiet_on = session.is_some_and(|s| s.quiet_auto_mount);
    let ready = session
        .and_then(|s| s.storage)
        .is_some_and(|s| s.quiet_auto_mount_ready);

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneFilesQuietAutoMount)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::PhoneFilesQuietAutoMount),
                if ready {
                    "Phone storage ready for automatic WebDAV/SFTP mount"
                } else {
                    "Mounts automatically once phone connects with Files capability"
                },
                toggler(quiet_on).on_toggle_maybe(
                    has_files.then_some(|v| Message::Phone(PhoneMsg::ToggleQuietAutoMount(v))),
                ),
            ),
            row![
                primary_btn(
                    tokens,
                    t(locale, TextKey::SendFilesEllipsis),
                    has_files.then_some(Message::PickFilesRequested),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::OpenFloatingShelf),
                    Some(Message::OpenFloatingFileShelf),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::OpenFiles),
                    Some(Message::Navigate(Page::Files)),
                ),
            ]
            .spacing(8)
            .into(),
        ],
    )
}
