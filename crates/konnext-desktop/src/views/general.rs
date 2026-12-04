use iced::widget::{column, pick_list, row, scrollable, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{LanguagePreference, TextKey, t};
use konnext_core::modules::ToggleableModule;
use konnext_core::store::{ColorModePreference, ThemePreference};
use konnext_proto::APP_ID;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{badge, page_header, primary_btn, section_card, settings_row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeChoice(pub ThemePreference);

impl std::fmt::Display for ThemeChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self.0 {
            ThemePreference::Auto => "Auto (Match System DE/OS)",
            ThemePreference::GnomeAdwaita => "GNOME Adwaita",
            ThemePreference::KdeBreeze => "KDE Breeze",
            ThemePreference::WindowsFluent => "Windows 11 Fluent",
            ThemePreference::MacOsHig => "macOS HIG",
        };
        f.write_str(label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeChoice(pub ColorModePreference);

impl std::fmt::Display for ModeChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self.0 {
            ColorModePreference::System => "System",
            ColorModePreference::Light => "Light",
            ColorModePreference::Dark => "Dark",
        };
        f.write_str(label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageChoice(pub LanguagePreference);

impl std::fmt::Display for LanguageChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let language_choices: Vec<LanguageChoice> = LanguagePreference::ALL
        .into_iter()
        .map(LanguageChoice)
        .collect();
    let theme_choices = vec![
        ThemeChoice(ThemePreference::Auto),
        ThemeChoice(ThemePreference::GnomeAdwaita),
        ThemeChoice(ThemePreference::KdeBreeze),
        ThemeChoice(ThemePreference::WindowsFluent),
        ThemeChoice(ThemePreference::MacOsHig),
    ];
    let mode_choices = vec![
        ModeChoice(ColorModePreference::System),
        ModeChoice(ColorModePreference::Light),
        ModeChoice(ColorModePreference::Dark),
    ];

    let header = page_header(
        tokens,
        t(locale, TextKey::NavGeneral),
        t(locale, TextKey::SubGeneral),
    );

    let tray_badge = if app.tray_status.is_available() {
        badge(tokens, "Tray Host Active", tokens.success)
    } else {
        badge(tokens, "No Tray (Quit on Close)", tokens.text_muted)
    };

    let appearance_card = section_card(
        tokens,
        Some(t(locale, TextKey::AppearanceSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::LanguageLabel),
                t(locale, TextKey::LanguageDesc),
                pick_list(
                    language_choices,
                    Some(LanguageChoice(app.config.language)),
                    |c| Message::LanguageChanged(c.0),
                ),
            ),
            settings_row(
                tokens,
                "Desktop Style",
                "Match your running OS/DE automatically or preview another native toolkit style.",
                pick_list(
                    theme_choices,
                    Some(ThemeChoice(app.config.theme_preference)),
                    |c| Message::ThemePrefChanged(c.0),
                ),
            ),
            settings_row(
                tokens,
                "Color Mode",
                "Follow system light/dark preference or override.",
                pick_list(mode_choices, Some(ModeChoice(app.config.color_mode)), |c| {
                    Message::ColorModeChanged(c.0)
                }),
            ),
            settings_row(
                tokens,
                "Subtle Glass surfaces",
                "Use gentle translucent surface washes over OS backdrop materials.",
                toggler(app.config.subtle_glass).on_toggle(Message::ToggleSubtleGlass),
            ),
            settings_row(
                tokens,
                "Hide to system tray on close",
                "Keep Konnext running in the background when the window closes.",
                row![
                    tray_badge,
                    toggler(app.config.hide_to_tray).on_toggle(Message::ToggleHideToTray),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
        ],
    );

    let device_card = view_device_card(app, tokens);
    let modules_card = view_modules_card(app, tokens);

    scrollable(column![header, appearance_card, device_card, modules_card].spacing(14))
        .height(Fill)
        .into()
}

fn view_device_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    section_card(
        tokens,
        Some(t(locale, TextKey::ThisDeviceSection)),
        vec![settings_row(
            tokens,
            "Computer name",
            format!("Device ID: {} • App ID: {APP_ID}", app.device_id),
            row![
                text_input("Konnext-Desk", &app.device_name_draft)
                    .on_input(Message::DeviceNameChanged)
                    .width(200),
                primary_btn(
                    tokens,
                    t(locale, TextKey::Save),
                    Some(Message::SaveSettings)
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )],
    )
}

fn view_modules_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let module_rows: Vec<Element<'_, Message>> = ToggleableModule::ALL
        .into_iter()
        .map(|module| {
            let enabled = !app.config.disabled_modules.contains(&module);
            settings_row(
                tokens,
                module.localized_label(locale),
                module.localized_description(locale),
                toggler(enabled).on_toggle(move |v| Message::ToggleModule(module, v)),
            )
        })
        .collect();
    section_card(
        tokens,
        Some(t(locale, TextKey::ModulesSection)),
        module_rows,
    )
}
