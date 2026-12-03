use iced::widget::{column, pick_list, scrollable, text_input, toggler};
use iced::{Element, Fill};
use konnext_core::modmap::LogicalMod;

use crate::state::{KonnextApp, Message, ModSlot};
use crate::theme::ThemeTokens;
use crate::views::{page_header, secondary_btn, section_card, settings_row};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        "Keyboard",
        "Stateful cross-OS modifier remapping, focus-following shortcuts, and stuck-key protection.",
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

    let safety_section = section_card(
        tokens,
        Some("Shortcuts & Stuck-Key Safety"),
        vec![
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
                "Release stuck modifiers",
                "Immediately release any held Ctrl, Super, Alt, or Shift key on remote peers.",
                secondary_btn(
                    tokens,
                    "Release All Keys",
                    Some(Message::ReleaseStuckModifiers),
                ),
            ),
        ],
    );

    scrollable(column![header, remap_section, safety_section].spacing(14))
        .height(Fill)
        .into()
}
