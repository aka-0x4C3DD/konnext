use iced::widget::{checkbox, column, pick_list, row, text, text_input};
use iced::{Alignment, Element, Fill};
use konnext_core::store::{ColorModePreference, ThemePreference};
use konnext_proto::APP_ID;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, primary_btn};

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

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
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

    let header = column![
        text("General & Appearance").size(24),
        text("Preview native desktop themes, manage tray behavior, and configure your desk.")
            .size(14)
            .color(tokens.text_muted),
    ]
    .spacing(4);

    let appearance_card = card(
        tokens,
        column![
            row![
                text("Desktop Style:").size(14).width(140),
                pick_list(
                    theme_choices,
                    Some(ThemeChoice(app.config.theme_preference)),
                    |c| Message::ThemePrefChanged(c.0)
                ),
            ]
            .align_y(Alignment::Center),
            row![
                text("Color Mode:").size(14).width(140),
                pick_list(mode_choices, Some(ModeChoice(app.config.color_mode)), |c| {
                    Message::ColorModeChanged(c.0)
                }),
            ]
            .align_y(Alignment::Center),
            checkbox(app.config.subtle_glass)
                .label("Subtle Glass surfaces")
                .on_toggle(Message::ToggleSubtleGlass),
            row![
                checkbox(app.config.hide_to_tray)
                    .label("Hide to system tray on window close")
                    .on_toggle(Message::ToggleHideToTray),
                iced::widget::Space::new().width(Fill),
                if app.tray_status.is_available() {
                    badge(tokens, "Tray Host Active", tokens.success)
                } else {
                    badge(tokens, "No Tray Host (Quit on Close)", tokens.text_muted)
                },
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(12),
    );

    let device_card = card(
        tokens,
        column![
            row![
                text("Device Name:").size(14).width(140),
                text_input("Konnext-Desk", &app.device_name_draft)
                    .on_input(Message::DeviceNameChanged)
                    .width(Fill),
                primary_btn(tokens, "Save", Some(Message::SaveSettings)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!(
                "Identity: {}  •  App ID: {APP_ID}  •  License: GPL-3.0-or-later",
                app.device_id
            ))
            .size(12)
            .color(tokens.text_muted),
        ]
        .spacing(10),
    );

    column![header, appearance_card, device_card]
        .spacing(14)
        .into()
}
