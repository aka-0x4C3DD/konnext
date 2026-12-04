use std::collections::HashMap;

use konnext_proto::desktop_deep::{EdgeDragModifier, PortalReturnMode};
use serde::{Deserialize, Serialize};

// Standard Linux evdev scancodes shared across wire protocol KvmReliableEvent::Key.
pub const KEY_LEFTCTRL: u32 = 29;
pub const KEY_LEFTSHIFT: u32 = 42;
pub const KEY_RIGHTSHIFT: u32 = 54;
pub const KEY_LEFTALT: u32 = 56;
pub const KEY_RIGHTCTRL: u32 = 97;
pub const KEY_RIGHTALT: u32 = 100;
pub const KEY_LEFTMETA: u32 = 125;
pub const KEY_RIGHTMETA: u32 = 126;

const fn default_true() -> bool {
    true
}

fn default_emergency_return_hotkey() -> String {
    "Ctrl+Alt+Cmd+Esc".to_string()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeDragKey {
    #[default]
    RightCtrl,
    RightCmd,
    Disabled,
}

impl EdgeDragKey {
    pub const ALL: [Self; 3] = [Self::RightCtrl, Self::RightCmd, Self::Disabled];

    #[must_use]
    pub const fn to_proto(self) -> Option<EdgeDragModifier> {
        match self {
            Self::RightCtrl => Some(EdgeDragModifier::RightCtrl),
            Self::RightCmd => Some(EdgeDragModifier::RightCmd),
            Self::Disabled => None,
        }
    }
}

impl std::fmt::Display for EdgeDragKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RightCtrl => "Right Ctrl",
            Self::RightCmd => "Right Cmd / Super",
            Self::Disabled => "Disabled",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogicalMod {
    Ctrl,
    Super,
    Alt,
    Shift,
}

impl LogicalMod {
    pub const ALL: [Self; 4] = [Self::Ctrl, Self::Super, Self::Alt, Self::Shift];

    #[must_use]
    pub const fn to_scancode(self, right_side: bool) -> u32 {
        match (self, right_side) {
            (Self::Ctrl, false) => KEY_LEFTCTRL,
            (Self::Ctrl, true) => KEY_RIGHTCTRL,
            (Self::Super, false) => KEY_LEFTMETA,
            (Self::Super, true) => KEY_RIGHTMETA,
            (Self::Alt, false) => KEY_LEFTALT,
            (Self::Alt, true) => KEY_RIGHTALT,
            (Self::Shift, false) => KEY_LEFTSHIFT,
            (Self::Shift, true) => KEY_RIGHTSHIFT,
        }
    }
}

impl std::fmt::Display for LogicalMod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ctrl => "Control",
            Self::Super => "Super / Command",
            Self::Alt => "Alt / Option",
            Self::Shift => "Shift",
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeGateModifier {
    #[default]
    None,
    Ctrl,
    Alt,
    Shift,
    Super,
}

impl EdgeGateModifier {
    pub const ALL: [Self; 5] = [Self::None, Self::Ctrl, Self::Alt, Self::Shift, Self::Super];
}

impl std::fmt::Display for EdgeGateModifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "No modifier needed",
            Self::Ctrl => "Hold Ctrl",
            Self::Alt => "Hold Alt",
            Self::Shift => "Hold Shift",
            Self::Super => "Hold Super / Command",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct MouseConfig {
    pub edge_gate: EdgeGateModifier,
    pub wheel_scale_percent: u16,
    pub lock_cursor: bool,
    pub portal_min_milli: u16,
    pub portal_max_milli: u16,
    #[serde(default)]
    pub portal_return_mode: PortalReturnMode,
    #[serde(default = "default_true")]
    pub return_through_any_portal: bool,
    #[serde(default = "default_true")]
    pub shake_to_find_pointer: bool,
    #[serde(default = "default_true")]
    pub shake_to_open_shelf: bool,
    #[serde(default)]
    pub edge_drag_key: EdgeDragKey,
    #[serde(default = "default_true")]
    pub edge_drag_files: bool,
    #[serde(default = "default_true")]
    pub edge_drag_windows: bool,
    #[serde(default = "default_true")]
    pub trackpad_gestures_enabled: bool,
}

impl Default for MouseConfig {
    fn default() -> Self {
        Self {
            edge_gate: EdgeGateModifier::None,
            wheel_scale_percent: 100,
            lock_cursor: false,
            portal_min_milli: 0,
            portal_max_milli: 1000,
            portal_return_mode: PortalReturnMode::Both,
            return_through_any_portal: true,
            shake_to_find_pointer: true,
            shake_to_open_shelf: true,
            edge_drag_key: EdgeDragKey::RightCtrl,
            edge_drag_files: true,
            edge_drag_windows: true,
            trackpad_gestures_enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardConfig {
    pub swap_ctrl_super: bool,
    pub ctrl_to: LogicalMod,
    pub super_to: LogicalMod,
    pub alt_to: LogicalMod,
    pub shift_to: LogicalMod,
    pub shortcuts_follow_pointer: bool,
    pub jump_hotkey: String,
    #[serde(default = "default_emergency_return_hotkey")]
    pub emergency_return_hotkey: String,
    #[serde(default)]
    pub jump_chords: HashMap<String, Vec<String>>,
    #[serde(default = "default_true")]
    pub forward_media_keys: bool,
}

impl Default for KeyboardConfig {
    fn default() -> Self {
        Self {
            swap_ctrl_super: false,
            ctrl_to: LogicalMod::Ctrl,
            super_to: LogicalMod::Super,
            alt_to: LogicalMod::Alt,
            shift_to: LogicalMod::Shift,
            shortcuts_follow_pointer: true,
            jump_hotkey: "Ctrl+Alt+1".to_string(),
            emergency_return_hotkey: default_emergency_return_hotkey(),
            jump_chords: HashMap::new(),
            forward_media_keys: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct StatefulModifierMapper {
    down_mapped: HashMap<u32, u32>,
}

impl StatefulModifierMapper {
    pub fn map_key(&mut self, scancode: u32, pressed: bool, cfg: &KeyboardConfig) -> u32 {
        if !pressed {
            return self.down_mapped.remove(&scancode).unwrap_or(scancode);
        }
        let target = resolve_modifier_target(scancode, cfg);
        if target != scancode || is_modifier_scancode(scancode) {
            self.down_mapped.insert(scancode, target);
        }
        target
    }

    pub fn clear(&mut self) {
        self.down_mapped.clear();
    }
}

const fn is_modifier_scancode(scancode: u32) -> bool {
    matches!(
        scancode,
        KEY_LEFTCTRL
            | KEY_RIGHTCTRL
            | KEY_LEFTMETA
            | KEY_RIGHTMETA
            | KEY_LEFTALT
            | KEY_RIGHTALT
            | KEY_LEFTSHIFT
            | KEY_RIGHTSHIFT
    )
}

const fn resolve_modifier_target(scancode: u32, cfg: &KeyboardConfig) -> u32 {
    let (ctrl_target, super_target) = if cfg.swap_ctrl_super {
        (LogicalMod::Super, LogicalMod::Ctrl)
    } else {
        (cfg.ctrl_to, cfg.super_to)
    };
    match scancode {
        KEY_LEFTCTRL => ctrl_target.to_scancode(false),
        KEY_RIGHTCTRL => ctrl_target.to_scancode(true),
        KEY_LEFTMETA => super_target.to_scancode(false),
        KEY_RIGHTMETA => super_target.to_scancode(true),
        KEY_LEFTALT => cfg.alt_to.to_scancode(false),
        KEY_RIGHTALT => cfg.alt_to.to_scancode(true),
        KEY_LEFTSHIFT => cfg.shift_to.to_scancode(false),
        KEY_RIGHTSHIFT => cfg.shift_to.to_scancode(true),
        other => other,
    }
}
