//! `Login & admin` desktop view: `konnextd` Daemon Mode selector (`Off`,
//! `Simple`, `System-wide`), live socket/IPC status badge, Winlogon/UAC &
//! Linux PAM/polkit/`uinput`/greeter readiness, and Windows Portable `.exe` card.

use iced::widget::{column, row, scrollable};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::phase4::DaemonMode;

use crate::app_phase4::{P4Key, Phase4Msg, p4_t, phase4_state_banners};
use crate::cli_send::PortableSource;
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{badge, page_header, primary_btn, secondary_btn, section_card, settings_row};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavLoginAdmin),
        t(locale, TextKey::SubLoginAdmin),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::LoginAdmin) {
        col = col.push(banner);
    }

    col = col
        .push(daemon_mode_card(app, tokens, locale))
        .push(readiness_card(app, tokens, locale))
        .push(portable_status_card(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn daemon_mode_card(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let modes_row = row![
        daemon_mode_button(
            app,
            tokens,
            DaemonMode::Off,
            t(locale, TextKey::LoginAdminDaemonOff),
        ),
        daemon_mode_button(
            app,
            tokens,
            DaemonMode::Simple,
            t(locale, TextKey::LoginAdminDaemonSimple),
        ),
        daemon_mode_button(
            app,
            tokens,
            DaemonMode::SystemWide,
            t(locale, TextKey::LoginAdminDaemonSystemWide),
        ),
    ]
    .spacing(8)
    .wrap();

    let sock_badge = if app.phase4.daemon_socket_ready {
        badge(tokens, t(locale, TextKey::Connected), tokens.success)
    } else if app.phase4.daemon_mode == DaemonMode::Off {
        badge(
            tokens,
            t(locale, TextKey::LoginAdminDaemonOff),
            tokens.text_muted,
        )
    } else {
        badge(tokens, "Socket Not Running", tokens.warning)
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::LoginAdminDaemonModeSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::LoginAdminDaemonModeSection),
                t(locale, TextKey::ModDescLoginAdmin),
                modes_row,
            ),
            settings_row(
                tokens,
                "konnextd Local IPC Socket",
                app.phase4.daemon_socket_path.display().to_string(),
                row![
                    sock_badge,
                    secondary_btn(
                        tokens,
                        p4_t(locale, P4Key::LoginAdminProbeBtn),
                        Some(Message::Phase4(Phase4Msg::ProbeDaemonStatus)),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
        ],
    )
}

fn daemon_mode_button(
    app: &KonnextApp,
    tokens: ThemeTokens,
    mode: DaemonMode,
    label: &str,
) -> Element<'static, Message> {
    let msg = Some(Message::Phase4(Phase4Msg::SetDaemonMode(mode)));
    if app.phase4.daemon_mode == mode {
        primary_btn(tokens, label, msg)
    } else {
        secondary_btn(tokens, label, msg)
    }
}

fn readiness_card<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'a, Message> {
    let rows: Vec<Element<'a, Message>> = app
        .phase4
        .admin_readiness
        .iter()
        .map(|check| {
            let status_badge = if check.ready {
                badge(tokens, t(locale, TextKey::Ready), tokens.success)
            } else {
                badge(tokens, "Needs Setup", tokens.warning)
            };
            settings_row(
                tokens,
                check.label.as_str(),
                check.detail.as_str(),
                status_badge,
            )
        })
        .collect();

    section_card(
        tokens,
        Some(p4_t(locale, P4Key::LoginAdminReadinessSection)),
        rows,
    )
}

fn portable_status_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let info = &app.phase4.portable_status;
    let source_desc = match info.source {
        Some(PortableSource::CliFlag) => "Triggered by --portable flag",
        Some(PortableSource::ExecutableStem) => "Triggered by *-portable(.exe) binary stem",
        Some(PortableSource::MarkerFile) => "Triggered by sibling konnext-portable.marker file",
        None => "Using standard OS user configuration directory",
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::LoginAdminPortableSection)),
        vec![
            settings_row(
                tokens,
                "Windows Portable .exe Mode",
                source_desc,
                badge(
                    tokens,
                    if info.active {
                        p4_t(locale, P4Key::LoginAdminPortableActive)
                    } else {
                        p4_t(locale, P4Key::LoginAdminPortableStandard)
                    },
                    if info.active {
                        tokens.success
                    } else {
                        tokens.text_muted
                    },
                ),
            ),
            settings_row(
                tokens,
                "Resolved Data Directory",
                info.data_dir.display().to_string(),
                badge(
                    tokens,
                    if info.active {
                        "Zero Registry / ProgramFiles Writes"
                    } else {
                        konnext_proto::APP_ID
                    },
                    tokens.accent,
                ),
            ),
        ],
    )
}
