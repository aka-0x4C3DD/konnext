use iced::widget::{column, pick_list, row, scrollable, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{TextKey, t};
use konnext_core::modmap::LogicalMod;
use konnext_proto::desktop_deep::MediaKeyAction;

use crate::state::{KonnextApp, Message, ModSlot};
use crate::theme::ThemeTokens;
use crate::views::{badge, page_header, primary_btn, secondary_btn, section_card, settings_row};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavKeyboard),
        t(locale, TextKey::SubKeyboard),
    );

    let kb = &app.config.keyboard;
    let remap_section = section_card(
        tokens,
        Some("Modifier Remapping"),
        vec![
            settings_row(
                tokens,
                "Swap Control <-> Super / Command",
                "One-click preset for moving between Windows/Linux and macOS shortcut habits.",
                toggler(kb.swap_ctrl_super).on_toggle(Message::ToggleSwapCtrlSuper),
            ),
            settings_row(
                tokens,
                "Control sends",
                "Physical Left/Right Control mapped on remote press & released safely on key-up.",
                pick_list(LogicalMod::ALL.as_slice(), Some(kb.ctrl_to), |m| {
                    Message::ModSlotChanged(ModSlot::Ctrl, m)
                }),
            ),
            settings_row(
                tokens,
                "Super / Command sends",
                "Target modifier sent for Windows / Super / Command keystrokes.",
                pick_list(LogicalMod::ALL.as_slice(), Some(kb.super_to), |m| {
                    Message::ModSlotChanged(ModSlot::Super, m)
                }),
            ),
            settings_row(
                tokens,
                "Alt / Option sends",
                "Target modifier sent for Alt or Option.",
                pick_list(LogicalMod::ALL.as_slice(), Some(kb.alt_to), |m| {
                    Message::ModSlotChanged(ModSlot::Alt, m)
                }),
            ),
            settings_row(
                tokens,
                "Shift sends",
                "Target modifier sent for Shift.",
                pick_list(LogicalMod::ALL.as_slice(), Some(kb.shift_to), |m| {
                    Message::ModSlotChanged(ModSlot::Shift, m)
                }),
            ),
        ],
    );

    let safety_section = view_safety_section(app, tokens);
    let media_section = view_media_section(app, tokens);

    scrollable(column![header, remap_section, safety_section, media_section].spacing(14))
        .height(Fill)
        .into()
}

fn view_safety_section(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let kb = &app.config.keyboard;
    let mut jump_rows = vec![
        settings_row(
            tokens,
            "Shortcuts follow pointer",
            "Dispatch global hotkeys on whichever desk currently holds focus.",
            toggler(kb.shortcuts_follow_pointer).on_toggle(Message::ToggleShortcutsFollow),
        ),
        settings_row(
            tokens,
            "Jump to active peer hotkey",
            "Keyboard shortcut to warp focus immediately between desks.",
            text_input("Ctrl+Alt+1", &app.jump_hotkey)
                .on_input(Message::JumpHotkeyChanged)
                .width(150),
        ),
        settings_row(
            tokens,
            t(locale, TextKey::EmergencyReturnLabel),
            "Global kill-switch chord returning pointer & keyboard immediately to this desk.",
            row![
                text_input("Ctrl+Alt+Cmd+Esc", &app.emergency_return_draft)
                    .on_input(Message::EmergencyReturnDraftChanged)
                    .width(170),
                primary_btn(
                    tokens,
                    t(locale, TextKey::Save),
                    Some(Message::SaveEmergencyReturn),
                ),
            ]
            .spacing(6),
        ),
        settings_row(
            tokens,
            t(locale, TextKey::JumpRecorderSection),
            if app.jump_recorder.is_recording() {
                format!(
                    "{}: {}",
                    t(locale, TextKey::RecordingKeysHint),
                    if app.jump_recorder.current_keys().is_empty() {
                        "…".to_string()
                    } else {
                        app.jump_recorder.current_keys().join("+")
                    }
                )
            } else {
                format!("Target: {}", app.jump_device_target)
            },
            row![
                if app.jump_recorder.is_recording() {
                    primary_btn(
                        tokens,
                        t(locale, TextKey::StopRecording),
                        Some(Message::StopJumpRecord),
                    )
                } else {
                    primary_btn(
                        tokens,
                        t(locale, TextKey::RecordChord),
                        Some(Message::StartJumpRecord(app.jump_device_target.clone())),
                    )
                },
                secondary_btn(
                    tokens,
                    t(locale, TextKey::ClearChord),
                    Some(Message::ClearJumpChord(app.jump_device_target.clone())),
                ),
            ]
            .spacing(6),
        ),
        settings_row(
            tokens,
            "Release stuck modifiers",
            "Immediately release any held Ctrl, Super, Alt, or Shift key on remote peers.",
            secondary_btn(
                tokens,
                "Release All Keys",
                Some(Message::ReleaseStuckModifiers),
            ),
        ),
    ];

    for (dev_id, keys) in &kb.jump_chords {
        jump_rows.push(settings_row(
            tokens,
            format!("Device {dev_id}"),
            keys.join("+"),
            badge(tokens, keys.join("+"), tokens.accent),
        ));
    }

    section_card(tokens, Some("Shortcuts & Stuck-Key Safety"), jump_rows)
}

fn view_media_section(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let kb = &app.config.keyboard;
    let has_connected = app
        .active_peer()
        .is_some_and(|p| app.connected.contains(&p.fingerprint));
    section_card(
        tokens,
        Some(t(locale, TextKey::MediaBrightnessSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::MediaBrightnessSection),
                "Forward media playback, volume, and brightness keys cleanly over KVM.",
                toggler(kb.forward_media_keys).on_toggle(Message::ToggleMediaKeys),
            ),
            settings_row(
                tokens,
                "Quick Test",
                "Send media or brightness action to active peer",
                row![
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::MediaBrightnessDown),
                        has_connected
                            .then_some(Message::SendMediaKeyTest(MediaKeyAction::BrightnessDown)),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::MediaBrightnessUp),
                        has_connected
                            .then_some(Message::SendMediaKeyTest(MediaKeyAction::BrightnessUp)),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::MediaMute),
                        has_connected.then_some(Message::SendMediaKeyTest(MediaKeyAction::Mute)),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::MediaPlayPause),
                        has_connected
                            .then_some(Message::SendMediaKeyTest(MediaKeyAction::PlayPause)),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ),
        ],
    )
}
