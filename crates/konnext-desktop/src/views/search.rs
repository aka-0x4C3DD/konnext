use iced::widget::{column, row, text, text_input};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};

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
        Page::Overview => "overview home status desk battery ring lock sleep dnd volume",
        Page::Connection => "connection pair sas qr troubleshooter doctor capabilities",
        Page::Mouse => "mouse pointer edge portal monitor layout kvm shake trackpad gesture",
        Page::Keyboard => "keyboard modifiers hotkeys ctrl super swap jump emergency return media",
        Page::Remote => "remote trackpad dpad presentation",
        Page::Mirroring => "mirroring screen stream laser pointer pen annotate stylus codec popout",
        Page::ShareScreen => "share screen virtual display extended monitor",
        Page::Apps => "apps remote application windows move window stream popout",
        Page::Messages => "messages sms mms rcs whatsapp instagram telegram reply phone",
        Page::Calls => "calls phone call dial log bluetooth hfp media pause ring",
        Page::Photos => "photos gallery camera backup blake3 album incremental phone",
        Page::PhoneFiles => "phone files internal sd storage quiet auto mount",
        Page::PhoneScreen => "phone screen mirror extend pinch zoom touchpad tap phone",
        Page::PhoneApps => "phone apps apk push wireless debugging adb android popout",
        Page::Activity => "activity timeline history events",
        Page::Clipboard => "clipboard copy paste sync png image history",
        Page::Notifications => "notifications alerts quiet hours otp 2fa reply action",
        Page::Files => "file sharing shelf transfer blake3 edge drag context menu",
        Page::Mount => "mount webdav sftp fuse network drive",
        Page::Drop => "drop notes scratchpad links",
        Page::Audio => "audio sound microphone mixer volume mpris now playing media",
        Page::CameraController => "camera controller webcam virtual camera v4l2 gamepad idle",
        Page::Terminal => "terminal shell pty ssh console",
        Page::Debug => {
            "debug telemetry engines diagnostics logs redact export bundle issue bug report feedback"
        }
        Page::MultiDevice => "multi-device mesh screen map matrix manager wol wake-on-lan",
        Page::Deck => "deck presets media dev gaming streaming tiles layout obs ci quota",
        Page::ReZume => "rezume handoff browser tab youtube live edit webdav window chooser",
        Page::LoginAdmin => "login admin uac konnextd daemon greeter polkit portable",
        Page::PhoneUnlock => "phone unlock proximity rssi biometric touch id windows hello",
        Page::AirPlaySmb => "airplay smb receiver ios files share",
        Page::KonnextIphone => "konnext iphone usb ipa signer apple id refresh",
        Page::General => "general settings theme appearance language modules tray",
        Page::About => "about version updates logs editions report issue bug feedback",
    }
}

#[must_use]
pub fn matching_entries(app: &KonnextApp, query: &str) -> Vec<SearchEntry> {
    let locale = app.locale();
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for page in Page::ALL {
        if !app.is_page_enabled(page) {
            continue;
        }
        let localized = page.localized_label(locale);
        let label_lc = localized.to_ascii_lowercase();
        let en_lc = page.label().to_ascii_lowercase();
        if q.is_empty()
            || label_lc.contains(&q)
            || en_lc.contains(&q)
            || page_keywords(page).contains(&q)
        {
            out.push(SearchEntry {
                label: format!("{} {localized}", t(locale, TextKey::GoToPrefix)),
                page,
            });
        }
        if page == Page::Files
            && (q.is_empty() || "konnext drive & shared folders sync conflict trash".contains(&q))
        {
            out.push(SearchEntry {
                label: format!(
                    "{} Konnext Drive & Shared Folders",
                    t(locale, TextKey::GoToPrefix)
                ),
                page: Page::Files,
            });
        }
    }
    out
}

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let q = app.search_query.trim().to_ascii_lowercase();
    let mut results: Vec<Element<'_, Message>> = matching_entries(app, &app.search_query)
        .into_iter()
        .take(12)
        .map(|entry| {
            row![
                text(entry.label).size(14).width(Fill),
                primary_btn(
                    tokens,
                    t(locale, TextKey::Open),
                    Some(Message::Navigate(entry.page)),
                ),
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
                    text(format!(
                        "{} {}",
                        t(locale, TextKey::SelectPeerPrefix),
                        peer.device_name
                    ))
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
                text(t(locale, TextKey::QuickSearchTitle)).size(18),
                iced::widget::Space::new().width(Fill),
                secondary_btn(tokens, "Esc", Some(Message::CloseSearch)),
            ]
            .align_y(Alignment::Center),
            text_input(
                t(locale, TextKey::QuickSearchPlaceholder),
                &app.search_query
            )
            .on_input(Message::SearchQueryChanged)
            .width(Fill),
            column(results).spacing(8),
        ]
        .spacing(10),
    )
}
