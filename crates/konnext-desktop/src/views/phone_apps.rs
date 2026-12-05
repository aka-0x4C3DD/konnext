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
        t(locale, TextKey::NavPhoneApps),
        t(locale, TextKey::SubPhoneApps),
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

    let has_screen = peer.granted_caps.contains(Capability::Screen);
    let has_files = peer.granted_caps.contains(Capability::Files);
    let session = app.phone.session(peer.fingerprint);
    let mut content = column![header, flavor_banner(tokens, locale, session)].spacing(14);
    if !has_screen {
        content = content.push(card(
            tokens,
            row![
                badge(tokens, "Screen", tokens.danger),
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
        .push(installed_apps_section(tokens, locale, session, has_screen))
        .push(apk_push_section(app, tokens, session, has_files))
        .push(wireless_adb_wizard_section(app, tokens, session));

    scrollable(content).height(Fill).into()
}

fn flavor_banner(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&PhoneSessionState>,
) -> Element<'static, Message> {
    let is_standard = session.is_some_and(PhoneSessionState::is_standard_flavor);
    let (badge_label, tint, desc) = if is_standard {
        (
            "Standard / F-Droid",
            tokens.warning,
            t(locale, TextKey::MsgStandardFlavorBanner),
        )
    } else {
        (
            "Full APK / Mobile",
            tokens.success,
            t(locale, TextKey::MsgFullFlavorBanner),
        )
    };
    card(
        tokens,
        row![
            badge(tokens, badge_label, tint),
            Space::new().width(8),
            text(desc).size(12).color(tokens.text_muted).width(Fill),
        ]
        .align_y(Alignment::Center),
    )
}

fn installed_apps_section<'a>(
    tokens: ThemeTokens,
    locale: konnext_core::i18n::Locale,
    session: Option<&'a PhoneSessionState>,
    has_screen: bool,
) -> Element<'a, Message> {
    let apps = session.map_or(&[][..], |s| s.apps.as_slice());
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    if apps.is_empty() {
        rows.push(
            text("No installed phone apps reported yet.")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        );
    } else {
        for app_info in apps {
            let launch_msg = (has_screen && app_info.launchable).then(|| {
                Message::Phone(PhoneMsg::LaunchApp {
                    package_name: app_info.package_name.clone(),
                    display_name: app_info.display_name.clone(),
                    pop_out: false,
                })
            });
            let popout_msg = (has_screen && app_info.launchable).then(|| {
                Message::Phone(PhoneMsg::LaunchApp {
                    package_name: app_info.package_name.clone(),
                    display_name: app_info.display_name.clone(),
                    pop_out: true,
                })
            });
            rows.push(settings_row(
                tokens,
                &app_info.display_name,
                format!("{} • v{}", app_info.package_name, app_info.version_name),
                row![
                    secondary_btn(tokens, t(locale, TextKey::PhoneAppsLaunch), launch_msg),
                    primary_btn(
                        tokens,
                        t(locale, TextKey::PhoneAppsPopOutWindow),
                        popout_msg
                    ),
                ]
                .spacing(6),
            ));
        }
    }

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneAppsInstalledSection)),
        rows,
    )
}

fn apk_push_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
    has_files: bool,
) -> Element<'a, Message> {
    let locale = app.locale();
    let can_push = has_files
        && !app.phone.apk_path_draft.trim().is_empty()
        && !app.phone.apk_pkg_draft.trim().is_empty();
    let staged_line = session.and_then(|s| s.staged_apk.as_ref()).map_or_else(
        || "Choose a signed .apk file to hash (BLAKE3) and stage.".to_string(),
        |o| {
            format!(
                "Staged: {} v{} ({} B)",
                o.package_name, o.version_name, o.size
            )
        },
    );

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneAppsApkPushSection)),
        vec![
            column![
                row![
                    text_input("/path/to/app.apk", &app.phone.apk_path_draft)
                        .on_input(|s| Message::Phone(PhoneMsg::ApkPathChanged(s)))
                        .width(Fill),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::PhoneAppsPickApk),
                        Some(Message::Phone(PhoneMsg::PickApkFile)),
                    ),
                ]
                .spacing(8),
                row![
                    text_input("org.example.app", &app.phone.apk_pkg_draft)
                        .on_input(|s| Message::Phone(PhoneMsg::ApkPkgChanged(s)))
                        .width(Fill),
                    text_input("1.0.0", &app.phone.apk_ver_draft)
                        .on_input(|s| Message::Phone(PhoneMsg::ApkVerChanged(s)))
                        .width(120),
                    primary_btn(
                        tokens,
                        t(locale, TextKey::PhoneAppsPushApk),
                        can_push.then_some(Message::Phone(PhoneMsg::PushApk)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(staged_line).size(12).color(tokens.text_muted),
            ]
            .spacing(8)
            .into(),
        ],
    )
}

fn wireless_adb_wizard_section<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    session: Option<&'a PhoneSessionState>,
) -> Element<'a, Message> {
    let locale = app.locale();
    let wiz = session.map(|s| &s.wireless_debug);
    let paired = wiz.is_some_and(|w| w.paired);
    let connected = wiz.is_some_and(|w| w.connected);

    let status_badge = if connected {
        badge(tokens, "ADB Connected", tokens.success)
    } else if paired {
        badge(tokens, "ADB Paired", tokens.accent)
    } else {
        badge(tokens, "Unpaired", tokens.text_muted)
    };
    let note = wiz
        .and_then(|w| w.last_error.as_deref().or(w.status_message.as_deref()))
        .unwrap_or(t(locale, TextKey::PhoneAppsAdbWizardSteps));

    let can_pair = !app.phone.adb_host_draft.trim().is_empty()
        && !app.phone.adb_pair_port_draft.trim().is_empty()
        && app.phone.adb_pair_code_draft.trim().len() == 6;
    let can_connect = !app.phone.adb_host_draft.trim().is_empty()
        && !app.phone.adb_connect_port_draft.trim().is_empty();

    section_card(
        tokens,
        Some(t(locale, TextKey::PhoneAppsAdbSection)),
        vec![
            column![
                row![
                    text(t(locale, TextKey::PhoneAppsAdbWizardSteps))
                        .size(12)
                        .color(tokens.text_muted)
                        .width(Fill),
                    status_badge,
                ]
                .align_y(Alignment::Center),
                row![
                    text_input(
                        t(locale, TextKey::PhoneAppsAdbHostLabel),
                        &app.phone.adb_host_draft,
                    )
                    .on_input(|s| Message::Phone(PhoneMsg::AdbHostChanged(s)))
                    .width(Fill),
                    text_input("Pair port", &app.phone.adb_pair_port_draft)
                        .on_input(|s| Message::Phone(PhoneMsg::AdbPairPortChanged(s)))
                        .width(110),
                    text_input(
                        t(locale, TextKey::PhoneAppsAdbCodeLabel),
                        &app.phone.adb_pair_code_draft,
                    )
                    .on_input(|s| Message::Phone(PhoneMsg::AdbPairCodeChanged(s)))
                    .width(130),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::PhoneAppsAdbPair),
                        can_pair.then_some(Message::Phone(PhoneMsg::PairWirelessDebug)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text_input(
                        "Connect port (e.g. 38881)",
                        &app.phone.adb_connect_port_draft
                    )
                    .on_input(|s| Message::Phone(PhoneMsg::AdbConnectPortChanged(s)))
                    .width(Fill),
                    primary_btn(
                        tokens,
                        t(locale, TextKey::PhoneAppsAdbConnect),
                        can_connect.then_some(Message::Phone(PhoneMsg::ConnectWirelessDebug)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(note).size(12).color(tokens.text_muted),
            ]
            .spacing(8)
            .into(),
        ],
    )
}
