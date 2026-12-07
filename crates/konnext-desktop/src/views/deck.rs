//! `Deck` desktop view: preset switcher (`Media`, `Dev`, `Gaming`, `Streaming`),
//! tile look & layout spaces, interactive tile grid, coding-agent/quota/CI
//! telemetry, OBS WebSocket v5 controls, and brightness/mixer sliders.

use iced::widget::{
    Space, button, column, container, pick_list, progress_bar, row, scrollable, slider, text,
    text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Fill, Length, Theme};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::phase4::{DeckLayoutSpace, DeckPreset, DeckTileKind, DeckTileSpec};

use crate::app_phase4::{P4Key, Phase4Msg, p4_t, phase4_state_banners};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavDeck),
        t(locale, TextKey::SubDeck),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::Deck) {
        col = col.push(banner);
    }
    col = col
        .push(preset_and_spaces_card(app, tokens, locale))
        .push(tile_grid_card(app, tokens, locale))
        .push(tile_look_card(app, tokens, locale))
        .push(telemetry_and_obs_card(app, tokens, locale))
        .push(brightness_and_mixer_card(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn preset_and_spaces_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let preset_row = row![
        preset_btn(
            app,
            tokens,
            DeckPreset::Media,
            t(locale, TextKey::DeckPresetMedia)
        ),
        preset_btn(
            app,
            tokens,
            DeckPreset::Dev,
            t(locale, TextKey::DeckPresetDev)
        ),
        preset_btn(
            app,
            tokens,
            DeckPreset::Gaming,
            t(locale, TextKey::DeckPresetGaming),
        ),
        preset_btn(
            app,
            tokens,
            DeckPreset::Streaming,
            t(locale, TextKey::DeckPresetStreaming),
        ),
    ]
    .spacing(8)
    .wrap();

    let space_pills = app.phase4.deck_spaces.iter().map(|space| {
        let active = app.phase4.active_deck_space_id == space.space_id;
        let msg = Some(Message::Phase4(Phase4Msg::SelectDeckSpace(space.space_id)));
        if active {
            primary_btn(tokens, space.name.as_str(), msg)
        } else {
            secondary_btn(tokens, space.name.as_str(), msg)
        }
    });

    section_card(
        tokens,
        Some(t(locale, TextKey::DeckPresetsSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::DeckPresetsSection),
                t(locale, TextKey::ModDescDeck),
                preset_row,
            ),
            settings_row(
                tokens,
                t(locale, TextKey::DeckLayoutSpacesSection),
                "Switch saved window arrangements and trigger preset actions.",
                row![
                    row(space_pills).spacing(6).wrap(),
                    primary_btn(
                        tokens,
                        p4_t(locale, P4Key::DeckApplySpace),
                        Some(Message::Phase4(Phase4Msg::ApplyDeckSpace(
                            app.phase4.active_deck_space_id,
                        ))),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .wrap(),
            ),
        ],
    )
}

fn preset_btn(
    app: &KonnextApp,
    tokens: ThemeTokens,
    preset: DeckPreset,
    label: &str,
) -> Element<'static, Message> {
    let msg = Some(Message::Phase4(Phase4Msg::SelectDeckPreset(preset)));
    if app.phase4.active_deck_preset == preset {
        primary_btn(tokens, label, msg)
    } else {
        secondary_btn(tokens, label, msg)
    }
}

fn tile_grid_card(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let active_space: Option<&DeckLayoutSpace> = app
        .phase4
        .deck_spaces
        .iter()
        .find(|s| s.space_id == app.phase4.active_deck_space_id)
        .or_else(|| app.phase4.deck_spaces.first());

    let Some(space) = active_space else {
        return card(
            tokens,
            text(t(locale, TextKey::Ready))
                .size(13)
                .color(tokens.text_muted),
        );
    };

    let cols = usize::from(app.phase4.deck_look.columns.clamp(2, 4));
    let mut rows_col = column![
        row![
            text(space.name.as_str()).size(15).width(Fill),
            badge(
                tokens,
                format!("{} invoked", app.phase4.deck_invoke_count),
                tokens.accent,
            ),
        ]
        .align_y(Alignment::Center)
    ]
    .spacing(10);

    for chunk in space.tiles.chunks(cols) {
        let mut tile_row = row![].spacing(10);
        for tile in chunk {
            tile_row = tile_row.push(deck_tile_widget(app, tokens, tile));
        }
        rows_col = rows_col.push(tile_row);
    }

    card(tokens, rows_col)
}

fn deck_tile_widget<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    tile: &'a DeckTileSpec,
) -> Element<'a, Message> {
    let look = &app.phase4.deck_look;
    let alpha = f32::from(look.opacity_percent.clamp(10, 100)) / 100.0;
    let radius = f32::from(look.corner_radius.min(32));
    let is_last = app
        .phase4
        .last_invoked_tile_label
        .as_deref()
        .is_some_and(|lbl| lbl == tile.label);
    let border_col = if is_last {
        tokens.accent
    } else {
        tokens.border_color
    };
    let kind_tag = match &tile.kind {
        DeckTileKind::MediaControl { .. } => "Media",
        DeckTileKind::LaunchApp { .. } => "Launch",
        DeckTileKind::WindowLayoutSpace { .. } => "Space",
        DeckTileKind::CodingAgentStatus { .. } => "Agent",
        DeckTileKind::UsageQuotaTimer { .. } => "Quota",
        DeckTileKind::GithubActionsStatus { .. } => "CI",
        DeckTileKind::ObsControl { .. } => "OBS",
        DeckTileKind::BrightnessPercent { .. } => "Display",
        DeckTileKind::MixerVolume { .. } => "Mixer",
    };

    button(
        container(
            column![
                badge(tokens, kind_tag, tokens.accent),
                text(tile.label.as_str())
                    .size(13)
                    .color(tokens.text_primary),
            ]
            .spacing(8),
        )
        .padding(12)
        .width(Fill)
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(Color {
                a: alpha,
                ..tokens.window_bg
            })),
            border: Border {
                color: border_col,
                width: if is_last { 2.0 } else { 1.0 },
                radius: radius.into(),
            },
            ..Default::default()
        }),
    )
    .padding(0)
    .width(Fill)
    .style(|_, _| button::Style {
        background: None,
        ..Default::default()
    })
    .on_press(Message::Phase4(Phase4Msg::InvokeDeckTile(tile.tile_id)))
    .into()
}

fn tile_look_card(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let look = &app.phase4.deck_look;
    section_card(
        tokens,
        Some(p4_t(locale, P4Key::DeckTileLookSection)),
        vec![
            settings_row(
                tokens,
                format!("Blur radius ({} px)", look.blur_radius),
                "Surface backdrop blur intensity (0–64 px).",
                row![
                    slider(0_u8..=64, look.blur_radius, |v| {
                        Message::Phase4(Phase4Msg::SetDeckBlur(v))
                    })
                    .width(150),
                    secondary_btn(
                        tokens,
                        "-4",
                        Some(Message::Phase4(Phase4Msg::SetDeckBlur(
                            look.blur_radius.saturating_sub(4),
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        "+4",
                        Some(Message::Phase4(Phase4Msg::SetDeckBlur(
                            look.blur_radius.saturating_add(4).min(64),
                        ))),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                format!("Tile opacity ({}%)", look.opacity_percent),
                "Tile translucency (10–100%).",
                slider(10_u8..=100, look.opacity_percent, |v| {
                    Message::Phase4(Phase4Msg::SetDeckOpacity(v))
                })
                .width(180),
            ),
            settings_row(
                tokens,
                format!(
                    "Corner radius ({} px) • {} cols",
                    look.corner_radius, look.columns
                ),
                "Adjust tile rounding (0–32 px) and column count (1–8).",
                row![
                    slider(0_u8..=32, look.corner_radius, |v| {
                        Message::Phase4(Phase4Msg::SetDeckRadius(v))
                    })
                    .width(120),
                    secondary_btn(
                        tokens,
                        "-Col",
                        Some(Message::Phase4(Phase4Msg::SetDeckColumns(
                            look.columns.saturating_sub(1).max(1),
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        "+Col",
                        Some(Message::Phase4(Phase4Msg::SetDeckColumns(
                            look.columns.saturating_add(1).min(8),
                        ))),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
        ],
    )
}

fn telemetry_and_obs_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let tel = &app.phase4.deck_telemetry;
    let quota_secs = tel.quota_remaining_secs.unwrap_or(0);
    let quota_fmt = format!(
        "{:02}:{:02}:{:02}",
        quota_secs / 3600,
        (quota_secs % 3600) / 60,
        quota_secs % 60
    );

    section_card(
        tokens,
        Some(t(locale, TextKey::DeckTelemetrySection)),
        vec![
            settings_row(
                tokens,
                app.phase4.deck_agent_name.as_str(),
                format!(
                    "Agent status: {} • Usage quota timer: {quota_fmt}",
                    tel.agent_status
                ),
                row![
                    badge(tokens, quota_fmt, tokens.accent),
                    secondary_btn(
                        tokens,
                        "-60s",
                        Some(Message::Phase4(Phase4Msg::TickDeckQuota(60))),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::Refresh),
                        Some(Message::Phase4(Phase4Msg::RefreshDeckTelemetry)),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                "GitHub Actions CI",
                format!("Status: {}", tel.ci_status),
                row![
                    text_input("owner/repo", &app.phase4.deck_ci_repo_draft)
                        .on_input(|s| Message::Phase4(Phase4Msg::DeckCiRepoChanged(s)))
                        .width(180),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::Refresh),
                        Some(Message::Phase4(Phase4Msg::CheckGithubCi)),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
            obs_control_row(app, tokens, locale),
        ],
    )
}

fn obs_control_row(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let tel = &app.phase4.deck_telemetry;
    column![
        row![
            text(p4_t(locale, P4Key::DeckObsSection))
                .size(14)
                .width(Fill),
            badge(
                tokens,
                if tel.obs_connected {
                    "Connected"
                } else {
                    "Offline"
                },
                if tel.obs_connected {
                    tokens.success
                } else {
                    tokens.text_muted
                },
            ),
            if app.phase4.obs_recording {
                badge(tokens, "REC", tokens.danger)
            } else {
                Space::new().width(0).into()
            },
            if tel.obs_streaming {
                badge(tokens, "LIVE", tokens.warning)
            } else {
                Space::new().width(0).into()
            },
        ]
        .spacing(6)
        .align_y(Alignment::Center),
        row![
            text_input("127.0.0.1:4455", &app.phase4.obs_host_draft)
                .on_input(|s| Message::Phase4(Phase4Msg::ObsHostChanged(s)))
                .width(145),
            text_input("OBS password", app.phase4.obs_password.as_str())
                .secure(true)
                .on_input(|s| Message::Phase4(Phase4Msg::SetObsPassword(s)))
                .width(130),
            primary_btn(
                tokens,
                if tel.obs_connected {
                    p4_t(locale, P4Key::DeckDisconnectObs)
                } else {
                    p4_t(locale, P4Key::DeckConnectObs)
                },
                Some(Message::Phase4(Phase4Msg::ToggleObsConnect)),
            ),
            secondary_btn(
                tokens,
                p4_t(locale, P4Key::DeckRecord),
                Some(Message::Phase4(Phase4Msg::ToggleObsRecord)),
            ),
            secondary_btn(
                tokens,
                p4_t(locale, P4Key::DeckStream),
                Some(Message::Phase4(Phase4Msg::ToggleObsStream)),
            ),
            pick_list(
                app.phase4.obs_scenes.as_slice(),
                Some(app.phase4.obs_active_scene.clone()),
                |s| Message::Phase4(Phase4Msg::SelectObsScene(s)),
            )
            .text_size(12),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .wrap(),
    ]
    .spacing(8)
    .into()
}

fn brightness_and_mixer_card(
    app: &KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'_, Message> {
    let tel = &app.phase4.deck_telemetry;
    section_card(
        tokens,
        Some(p4_t(locale, P4Key::DeckMasterVolume)),
        vec![
            settings_row(
                tokens,
                format!(
                    "{} ({}%)",
                    p4_t(locale, P4Key::DeckBrightness),
                    tel.brightness_percent
                ),
                "Hardware DDC/CI or OS backlight brightness level.",
                row![
                    slider(0_u8..=100, tel.brightness_percent, |v| {
                        Message::Phase4(Phase4Msg::SetDeckBrightness(v))
                    })
                    .width(160),
                    secondary_btn(
                        tokens,
                        "-10%",
                        Some(Message::Phase4(Phase4Msg::SetDeckBrightness(
                            tel.brightness_percent.saturating_sub(10),
                        ))),
                    ),
                    secondary_btn(
                        tokens,
                        "+10%",
                        Some(Message::Phase4(Phase4Msg::SetDeckBrightness(
                            tel.brightness_percent.saturating_add(10).min(100),
                        ))),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
            settings_row(
                tokens,
                format!(
                    "Master ({}%) • {} ({}%)",
                    tel.master_volume_percent,
                    app.phase4.deck_mixer_app_name,
                    app.phase4.deck_mixer_app_percent
                ),
                "Quick master output and active app mixer sliders.",
                column![
                    row![
                        slider(0_u8..=100, tel.master_volume_percent, |v| {
                            Message::Phase4(Phase4Msg::SetDeckMasterVolume(v))
                        })
                        .width(140),
                        slider(0_u8..=100, app.phase4.deck_mixer_app_percent, |v| {
                            Message::Phase4(Phase4Msg::SetDeckMixerAppVolume(v))
                        })
                        .width(140),
                    ]
                    .spacing(8),
                    progress_bar(0.0..=1.0, f32::from(tel.master_volume_percent) / 100.0)
                        .girth(Length::Fixed(5.0)),
                ]
                .spacing(6),
            ),
        ],
    )
}
