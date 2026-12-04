//! `Share screen` view: physical monitor sharing, extended desktop mode, and up to
//! [`MAX_VIRTUAL_DISPLAYS`] (`10`) virtual displays (`iced 0.14`).

use std::fmt;

use iced::widget::{Space, button, column, container, pick_list, row, scrollable, text, toggler};
use iced::{Alignment, Background, Color, Element, Fill, Theme};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_proto::screen::{MAX_VIRTUAL_DISPLAYS, VirtualDisplayConfig};

use crate::theme::ThemeTokens;

/// Explicit user-facing explanation shown on platforms without a user-space virtual display API.
pub const NO_USERSPACE_VIRTUAL_DISPLAY_NOTE: &str = "This platform provides no user-space virtual display API (Windows requires a signed Indirect Display Driver; macOS CGVirtualDisplay is private). Physical monitor sharing remains available.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayPreset {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u16,
    pub label: &'static str,
}

impl DisplayPreset {
    pub const PRESETS: &[Self] = &[
        Self {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            label: "1920 × 1080 @ 60 Hz",
        },
        Self {
            width: 2560,
            height: 1440,
            refresh_hz: 60,
            label: "2560 × 1440 @ 60 Hz",
        },
        Self {
            width: 2560,
            height: 1440,
            refresh_hz: 120,
            label: "2560 × 1440 @ 120 Hz",
        },
        Self {
            width: 3840,
            height: 2160,
            refresh_hz: 60,
            label: "3840 × 2160 @ 60 Hz",
        },
        Self {
            width: 1920,
            height: 1200,
            refresh_hz: 60,
            label: "1920 × 1200 @ 60 Hz",
        },
    ];

    #[must_use]
    pub fn matching(cfg: &VirtualDisplayConfig) -> Option<Self> {
        Self::PRESETS.iter().copied().find(|p| {
            p.width == cfg.width && p.height == cfg.height && p.refresh_hz == cfg.refresh_hz
        })
    }
}

impl fmt::Display for DisplayPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareScreenMsg {
    RefreshMonitors,
    ShareMonitor(u32),
    StopMonitorShare,
    SetExtendedDisplay(bool),
    SelectNewPreset(DisplayPreset),
    AddVirtualDisplay,
    ToggleVirtualDisplay(u8, bool),
    SetVirtualPreset(u8, DisplayPreset),
    RemoveVirtualDisplay(u8),
    DismissError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareScreenAction {
    RefreshMonitors,
    StartMonitorStream { monitor_id: u32 },
    StopMonitorStream,
    SetExtendedDisplay(bool),
    ApplyVirtualDisplay(VirtualDisplayConfig),
    RemoveVirtualDisplay(u8),
}

#[derive(Debug, Clone)]
pub struct SharePageState {
    pub monitors: Vec<MonitorInfo>,
    pub virtual_displays: Vec<VirtualDisplayConfig>,
    pub extended_display: bool,
    pub loading: bool,
    pub active_shared_monitor: Option<u32>,
    pub selected_preset: DisplayPreset,
    pub error: Option<String>,
    pub platform_note: Option<String>,
    pub locale: Locale,
}

impl Default for SharePageState {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
            virtual_displays: Vec::new(),
            extended_display: false,
            loading: false,
            active_shared_monitor: None,
            selected_preset: DisplayPreset::PRESETS[0],
            error: None,
            platform_note: None,
            locale: Locale::En,
        }
    }
}

impl SharePageState {
    #[must_use]
    pub fn with_os_defaults(monitors: Vec<MonitorInfo>) -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let platform_note = Some(NO_USERSPACE_VIRTUAL_DISPLAY_NOTE.to_owned());
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let platform_note = None;

        Self {
            monitors,
            platform_note,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn at_virtual_limit(&self) -> bool {
        self.virtual_displays.len() >= MAX_VIRTUAL_DISPLAYS
    }

    #[must_use]
    pub fn can_add_virtual_display(&self) -> bool {
        !self.loading && !self.at_virtual_limit() && self.platform_note.is_none()
    }

    #[must_use]
    pub fn limit_reason(&self) -> Option<&'static str> {
        self.at_virtual_limit().then_some(
            "Maximum of 10 virtual displays reached. Remove an existing virtual display to add another.",
        )
    }

    #[must_use]
    pub fn next_virtual_id(&self) -> Option<u8> {
        let cap = u8::try_from(MAX_VIRTUAL_DISPLAYS).ok()?;
        (0..cap).find(|candidate| !self.virtual_displays.iter().any(|d| d.id == *candidate))
    }

    pub fn update(&mut self, msg: ShareScreenMsg) -> Option<ShareScreenAction> {
        match msg {
            ShareScreenMsg::RefreshMonitors => {
                self.loading = true;
                self.error = None;
                Some(ShareScreenAction::RefreshMonitors)
            }
            ShareScreenMsg::ShareMonitor(monitor_id) => {
                let idx = usize::try_from(monitor_id).ok()?;
                if idx >= self.monitors.len() {
                    return None;
                }
                self.active_shared_monitor = Some(monitor_id);
                Some(ShareScreenAction::StartMonitorStream { monitor_id })
            }
            ShareScreenMsg::StopMonitorShare => {
                self.active_shared_monitor = None;
                Some(ShareScreenAction::StopMonitorStream)
            }
            ShareScreenMsg::SetExtendedDisplay(enabled) => {
                if enabled && let Some(note) = &self.platform_note {
                    self.error = Some(format!("Extended display unavailable: {note}"));
                    return None;
                }
                self.extended_display = enabled;
                Some(ShareScreenAction::SetExtendedDisplay(enabled))
            }
            ShareScreenMsg::SelectNewPreset(preset) => {
                self.selected_preset = preset;
                None
            }
            ShareScreenMsg::AddVirtualDisplay => self.add_virtual_display(),
            ShareScreenMsg::ToggleVirtualDisplay(id, enabled) => {
                let d = self.virtual_displays.iter_mut().find(|d| d.id == id)?;
                d.enabled = enabled;
                let cfg = d.clone();
                cfg.validate().ok()?;
                Some(ShareScreenAction::ApplyVirtualDisplay(cfg))
            }
            ShareScreenMsg::SetVirtualPreset(id, preset) => {
                let d = self.virtual_displays.iter_mut().find(|d| d.id == id)?;
                d.width = preset.width;
                d.height = preset.height;
                d.refresh_hz = preset.refresh_hz;
                let cfg = d.clone();
                cfg.validate().ok()?;
                Some(ShareScreenAction::ApplyVirtualDisplay(cfg))
            }
            ShareScreenMsg::RemoveVirtualDisplay(id) => {
                let before = self.virtual_displays.len();
                self.virtual_displays.retain(|d| d.id != id);
                (self.virtual_displays.len() != before)
                    .then_some(ShareScreenAction::RemoveVirtualDisplay(id))
            }
            ShareScreenMsg::DismissError => {
                self.error = None;
                None
            }
        }
    }

    fn add_virtual_display(&mut self) -> Option<ShareScreenAction> {
        if let Some(note) = &self.platform_note {
            self.error = Some(format!("Cannot add virtual display: {note}"));
            return None;
        }
        let id = self.next_virtual_id()?;
        let cfg = VirtualDisplayConfig {
            id,
            name: format!("Konnext Virtual {}", u16::from(id) + 1),
            width: self.selected_preset.width,
            height: self.selected_preset.height,
            refresh_hz: self.selected_preset.refresh_hz,
            scale_percent: 100,
            enabled: true,
        };
        cfg.validate().ok()?;
        self.virtual_displays.push(cfg.clone());
        Some(ShareScreenAction::ApplyVirtualDisplay(cfg))
    }

    #[must_use]
    pub fn view(&self, tokens: ThemeTokens) -> Element<'_, ShareScreenMsg> {
        let mut col = column![view_header(self, tokens)].spacing(14);
        if let Some(err) = &self.error {
            col = col.push(view_error_card(err, tokens));
        }
        if let Some(note) = &self.platform_note {
            col = col.push(view_platform_note_card(note, tokens));
        }
        if self.loading {
            col = col.push(view_loading_card(tokens));
        }
        col = col.push(view_monitors_card(self, tokens));
        col = col.push(view_virtual_displays_card(self, tokens));

        scrollable(col.padding([0, 12])).height(Fill).into()
    }
}

fn view_header(state: &SharePageState, tokens: ThemeTokens) -> Element<'static, ShareScreenMsg> {
    let refresh_label = if state.loading {
        "Refreshing…"
    } else {
        "Refresh Displays"
    };
    row![
        column![
            text(t(state.locale, TextKey::NavShareScreen)).size(24),
            text(t(state.locale, TextKey::SubShareScreen))
                .size(13)
                .color(tokens.text_muted),
        ]
        .spacing(4)
        .width(Fill),
        secondary_btn(
            tokens,
            refresh_label,
            (!state.loading).then_some(ShareScreenMsg::RefreshMonitors),
        ),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn view_error_card(err: &str, tokens: ThemeTokens) -> Element<'static, ShareScreenMsg> {
    card(
        tokens,
        row![
            badge(tokens, "Display Error", tokens.danger),
            text(err.to_owned()).size(13).width(Fill),
            primary_btn(tokens, "Retry", Some(ShareScreenMsg::RefreshMonitors)),
            secondary_btn(tokens, "Dismiss", Some(ShareScreenMsg::DismissError)),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_platform_note_card(note: &str, tokens: ThemeTokens) -> Element<'static, ShareScreenMsg> {
    card(
        tokens,
        row![
            badge(tokens, "OS Capability", tokens.warning),
            text(note.to_owned()).size(13).width(Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_loading_card(tokens: ThemeTokens) -> Element<'static, ShareScreenMsg> {
    card(
        tokens,
        row![
            badge(tokens, "Loading", tokens.accent),
            text("Detecting connected physical and virtual displays…")
                .size(13)
                .color(tokens.text_muted),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_monitors_card(
    state: &SharePageState,
    tokens: ThemeTokens,
) -> Element<'static, ShareScreenMsg> {
    let mut rows: Vec<Element<'static, ShareScreenMsg>> = Vec::new();
    if state.monitors.is_empty() {
        rows.push(
            row![
                column![
                    text("No physical monitors detected").size(14),
                    text("Connect or wake a display, then click Refresh Displays.")
                        .size(12)
                        .color(tokens.text_muted),
                ]
                .spacing(2)
                .width(Fill),
                primary_btn(
                    tokens,
                    "Refresh Displays",
                    (!state.loading).then_some(ShareScreenMsg::RefreshMonitors),
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into(),
        );
    } else {
        for (idx, mon) in state.monitors.iter().enumerate() {
            let mon_id = u32::try_from(idx).unwrap_or(u32::MAX);
            let sharing = state.active_shared_monitor == Some(mon_id);
            rows.push(view_monitor_row(mon, mon_id, sharing, tokens));
        }
    }
    section_card(tokens, "Physical Displays", rows)
}

fn view_monitor_row(
    mon: &MonitorInfo,
    mon_id: u32,
    sharing: bool,
    tokens: ThemeTokens,
) -> Element<'static, ShareScreenMsg> {
    let mut title_row = row![text(mon.name.clone()).size(14)]
        .spacing(8)
        .align_y(Alignment::Center);
    if mon.primary {
        title_row = title_row.push(badge(tokens, "Primary", tokens.accent));
    }
    if sharing {
        title_row = title_row.push(badge(tokens, "Sharing Live", tokens.success));
    }
    let meta = format!(
        "{} × {} · {}% scale · origin ({}, {})",
        mon.width, mon.height, mon.scale_percent, mon.x, mon.y
    );
    let cta = if sharing {
        secondary_btn(
            tokens,
            "Stop Sharing",
            Some(ShareScreenMsg::StopMonitorShare),
        )
    } else {
        primary_btn(
            tokens,
            "Share Display",
            Some(ShareScreenMsg::ShareMonitor(mon_id)),
        )
    };

    row![
        column![title_row, text(meta).size(12).color(tokens.text_muted)]
            .spacing(3)
            .width(Fill),
        cta,
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn view_virtual_displays_card<'a>(
    state: &'a SharePageState,
    tokens: ThemeTokens,
) -> Element<'a, ShareScreenMsg> {
    let count_badge = badge(
        tokens,
        format!(
            "{} / {MAX_VIRTUAL_DISPLAYS} virtual",
            state.virtual_displays.len()
        ),
        if state.at_virtual_limit() {
            tokens.warning
        } else {
            tokens.accent
        },
    );

    let ext_toggle = if state.platform_note.is_none() {
        toggler(state.extended_display).on_toggle(ShareScreenMsg::SetExtendedDisplay)
    } else {
        toggler(false)
    };
    let ext_row: Element<'a, ShareScreenMsg> = row![
        column![
            text("Extended Display Mode").size(14),
            text(
                "Extend your desktop onto virtual outputs instead of mirroring a physical monitor."
            )
            .size(12)
            .color(tokens.text_muted),
        ]
        .spacing(2)
        .width(Fill),
        ext_toggle,
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into();

    let add_controls: Element<'a, ShareScreenMsg> = row![
        text("New Display Preset").size(13).color(tokens.text_muted),
        pick_list(
            DisplayPreset::PRESETS,
            Some(state.selected_preset),
            ShareScreenMsg::SelectNewPreset,
        ),
        Space::new().width(Fill),
        count_badge,
        primary_btn(
            tokens,
            "Add Virtual Display",
            state
                .can_add_virtual_display()
                .then_some(ShareScreenMsg::AddVirtualDisplay),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into();

    let mut rows: Vec<Element<'a, ShareScreenMsg>> = vec![ext_row, add_controls];
    if let Some(reason) = state.limit_reason() {
        rows.push(
            row![
                badge(tokens, "Limit Reached", tokens.warning),
                text(reason).size(12).color(tokens.text_muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        );
    }
    if state.virtual_displays.is_empty() {
        let empty_copy = if state.platform_note.is_some() {
            "Virtual display creation is unavailable on this OS (no user-space virtual display API)."
        } else {
            "No virtual displays created yet. Pick a resolution & refresh preset above and click Add Virtual Display."
        };
        rows.push(text(empty_copy).size(13).color(tokens.text_muted).into());
    } else {
        for vd in &state.virtual_displays {
            rows.push(view_virtual_row(vd, tokens));
        }
    }

    section_card(tokens, "Virtual Displays", rows)
}

fn view_virtual_row(
    vd: &VirtualDisplayConfig,
    tokens: ThemeTokens,
) -> Element<'static, ShareScreenMsg> {
    let id = vd.id;
    let status_pill = if vd.enabled {
        badge(tokens, "Enabled", tokens.success)
    } else {
        badge(tokens, "Disabled", tokens.text_muted)
    };
    let current_preset = DisplayPreset::matching(vd);
    let specs = format!(
        "{} × {} @ {} Hz · {}% scale",
        vd.width, vd.height, vd.refresh_hz, vd.scale_percent
    );

    row![
        column![
            row![
                text(vd.name.clone()).size(14),
                badge(tokens, format!("#{}", u16::from(id) + 1), tokens.accent),
                status_pill,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(specs).size(12).color(tokens.text_muted),
        ]
        .spacing(3)
        .width(Fill),
        pick_list(DisplayPreset::PRESETS, current_preset, move |preset| {
            ShareScreenMsg::SetVirtualPreset(id, preset)
        }),
        toggler(vd.enabled).on_toggle(move |en| ShareScreenMsg::ToggleVirtualDisplay(id, en)),
        secondary_btn(
            tokens,
            "Remove",
            Some(ShareScreenMsg::RemoveVirtualDisplay(id)),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

fn card<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, ShareScreenMsg>>,
) -> Element<'a, ShareScreenMsg> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

fn hairline<'a>(tokens: ThemeTokens) -> Element<'a, ShareScreenMsg> {
    let color = tokens.border_color;
    container(Space::new().height(1))
        .width(Fill)
        .height(1)
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(color)),
            ..Default::default()
        })
        .into()
}

fn section_card<'a>(
    tokens: ThemeTokens,
    heading: &'static str,
    rows: Vec<Element<'a, ShareScreenMsg>>,
) -> Element<'a, ShareScreenMsg> {
    let mut stacked: Vec<Element<'a, ShareScreenMsg>> = Vec::with_capacity(rows.len() * 2);
    for (idx, item) in rows.into_iter().enumerate() {
        if idx > 0 {
            stacked.push(hairline(tokens));
        }
        stacked.push(container(item).padding([12, 16]).width(Fill).into());
    }
    column![
        text(heading).size(13).color(tokens.text_muted),
        container(column(stacked))
            .width(Fill)
            .style(move |_| tokens.card_style()),
    ]
    .spacing(6)
    .width(Fill)
    .into()
}

fn badge(
    tokens: ThemeTokens,
    label: impl Into<String>,
    tint: Color,
) -> Element<'static, ShareScreenMsg> {
    container(text(label.into()).size(11).color(tint))
        .padding([3, 9])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

fn primary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<ShareScreenMsg>,
) -> Element<'static, ShareScreenMsg> {
    let mut b = button(text(label.into()).size(13))
        .padding([8, 14])
        .style(move |_, status| tokens.primary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

fn secondary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<ShareScreenMsg>,
) -> Element<'static, ShareScreenMsg> {
    let mut b = button(text(label.into()).size(13))
        .padding([8, 14])
        .style(move |_, status| tokens.secondary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}
