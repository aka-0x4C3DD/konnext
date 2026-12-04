//! `Apps` view: browse open peer application windows, move them across monitors, or
//! stream an individual window (`stream_to_peer = true`, `iced 0.14`).

use std::collections::BTreeSet;
use std::fmt;

use iced::widget::{Space, button, column, container, pick_list, row, scrollable, text};
use iced::{Alignment, Background, Color, Element, Fill, Theme};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_platform::display_kvm::MonitorInfo;
use konnext_proto::screen::{AppWindowInfo, MAX_APP_WINDOWS, MoveWindowCommand};

use crate::theme::ThemeTokens;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorChoice {
    pub monitor_id: u32,
    pub label: String,
}

impl fmt::Display for MonitorChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppsMsg {
    Refresh,
    SelectWindow(u64),
    MoveToMonitor {
        window_id: u64,
        target_monitor_id: u32,
    },
    StreamWindow(u64),
    PopOutWindow(u64),
    ClosePopOutWindow(u64),
    DismissError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppsAction {
    RequestWindows,
    MoveWindow(MoveWindowCommand),
    OpenPopOutWindow(AppWindowInfo),
    ClosePopOutWindow(u64),
}

#[derive(Debug, Clone, Default)]
pub struct AppsState {
    pub windows: Vec<AppWindowInfo>,
    pub monitors: Vec<MonitorInfo>,
    pub loading: bool,
    pub permission_needed: bool,
    pub error: Option<String>,
    pub selected: Option<u64>,
    pub streaming_window: Option<u64>,
    pub popped_windows: BTreeSet<u64>,
    pub locale: Locale,
}

impl AppsState {
    pub fn set_windows(&mut self, mut list: Vec<AppWindowInfo>) {
        list.truncate(MAX_APP_WINDOWS);
        self.loading = false;
        self.error = None;
        self.permission_needed = false;
        if let Some(sel) = self.selected
            && !list.iter().any(|w| w.window_id == sel)
        {
            self.selected = None;
        }
        self.windows = list;
    }

    #[must_use]
    pub fn monitor_choices(&self) -> Vec<MonitorChoice> {
        self.monitors
            .iter()
            .enumerate()
            .map(|(idx, mon)| {
                let monitor_id = u32::try_from(idx).unwrap_or(u32::MAX);
                MonitorChoice {
                    monitor_id,
                    label: format!(
                        "Monitor {}: {} ({}×{})",
                        idx + 1,
                        mon.name,
                        mon.width,
                        mon.height
                    ),
                }
            })
            .collect()
    }

    pub fn update(&mut self, msg: AppsMsg) -> Option<AppsAction> {
        match msg {
            AppsMsg::Refresh => {
                self.loading = true;
                self.error = None;
                self.permission_needed = false;
                Some(AppsAction::RequestWindows)
            }
            AppsMsg::SelectWindow(window_id) => {
                if self.windows.iter().any(|w| w.window_id == window_id) {
                    self.selected = Some(window_id);
                }
                None
            }
            AppsMsg::MoveToMonitor {
                window_id,
                target_monitor_id,
            } => {
                if !self.monitors.is_empty() {
                    let idx = usize::try_from(target_monitor_id).ok()?;
                    if idx >= self.monitors.len() {
                        return None;
                    }
                }
                let win = self.windows.iter_mut().find(|w| w.window_id == window_id)?;
                win.monitor_id = target_monitor_id;
                win.x = 0;
                win.y = 0;
                self.selected = Some(window_id);
                Some(AppsAction::MoveWindow(MoveWindowCommand {
                    window_id,
                    target_monitor_id,
                    x: 0,
                    y: 0,
                    stream_to_peer: false,
                }))
            }
            AppsMsg::StreamWindow(window_id) => {
                let win = self.windows.iter().find(|w| w.window_id == window_id)?;
                self.selected = Some(window_id);
                self.streaming_window = Some(window_id);
                Some(AppsAction::MoveWindow(MoveWindowCommand {
                    window_id,
                    target_monitor_id: win.monitor_id,
                    x: 0,
                    y: 0,
                    stream_to_peer: true,
                }))
            }
            AppsMsg::PopOutWindow(window_id) => {
                let win = self
                    .windows
                    .iter()
                    .find(|w| w.window_id == window_id)?
                    .clone();
                self.selected = Some(window_id);
                self.popped_windows.insert(window_id);
                Some(AppsAction::OpenPopOutWindow(win))
            }
            AppsMsg::ClosePopOutWindow(window_id) => {
                self.popped_windows.remove(&window_id);
                Some(AppsAction::ClosePopOutWindow(window_id))
            }
            AppsMsg::DismissError => {
                self.error = None;
                None
            }
        }
    }

    #[must_use]
    pub fn view(&self, tokens: ThemeTokens) -> Element<'_, AppsMsg> {
        let mut col = column![view_header(self, tokens)].spacing(14);
        if self.permission_needed {
            col = col.push(view_permission_card(tokens));
        }
        if let Some(err) = &self.error {
            col = col.push(view_error_card(err, tokens));
        }
        if self.loading && self.windows.is_empty() {
            col = col.push(view_loading_card(tokens));
        } else if self.windows.is_empty() {
            col = col.push(view_empty_card(self.loading, tokens));
        } else {
            col = col.push(view_windows_section(self, tokens));
        }

        scrollable(col.padding([0, 12])).height(Fill).into()
    }
}

fn view_header(state: &AppsState, tokens: ThemeTokens) -> Element<'static, AppsMsg> {
    let refresh_label = if state.loading {
        "Refreshing…"
    } else {
        "Refresh Windows"
    };
    let count_badge = badge(
        tokens,
        format!("{} open", state.windows.len()),
        if state.windows.is_empty() {
            tokens.text_muted
        } else {
            tokens.accent
        },
    );

    row![
        column![
            text(t(state.locale, TextKey::NavApps)).size(24),
            text(t(state.locale, TextKey::SubApps))
                .size(13)
                .color(tokens.text_muted),
        ]
        .spacing(4)
        .width(Fill),
        count_badge,
        secondary_btn(
            tokens,
            refresh_label,
            (!state.loading).then_some(AppsMsg::Refresh),
        ),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn view_permission_card(tokens: ThemeTokens) -> Element<'static, AppsMsg> {
    card(
        tokens,
        row![
            badge(tokens, "Permission Required", tokens.warning),
            text("Window enumeration & placement needs Accessibility / window-management permission on the remote desk. Grant access in system settings and retry.")
                .size(13)
                .width(Fill),
            primary_btn(tokens, "Retry", Some(AppsMsg::Refresh)),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_error_card(err: &str, tokens: ThemeTokens) -> Element<'static, AppsMsg> {
    card(
        tokens,
        row![
            badge(tokens, "Window Error", tokens.danger),
            text(err.to_owned()).size(13).width(Fill),
            primary_btn(tokens, "Retry", Some(AppsMsg::Refresh)),
            secondary_btn(tokens, "Dismiss", Some(AppsMsg::DismissError)),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_loading_card(tokens: ThemeTokens) -> Element<'static, AppsMsg> {
    card(
        tokens,
        row![
            badge(tokens, "Loading", tokens.accent),
            text("Requesting open application windows from peer…")
                .size(13)
                .color(tokens.text_muted),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_empty_card(loading: bool, tokens: ThemeTokens) -> Element<'static, AppsMsg> {
    card(
        tokens,
        row![
            column![
                text("No remote application windows to show").size(15),
                text("Connect to an active peer with Screen capability enabled and refresh the window list.")
                    .size(13)
                    .color(tokens.text_muted),
            ]
            .spacing(4)
            .width(Fill),
            primary_btn(
                tokens,
                "Refresh Windows",
                (!loading).then_some(AppsMsg::Refresh),
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
}

fn view_windows_section(state: &AppsState, tokens: ThemeTokens) -> Element<'static, AppsMsg> {
    let choices = state.monitor_choices();
    let rows: Vec<Element<'static, AppsMsg>> = state
        .windows
        .iter()
        .map(|win| view_window_row(state, win, &choices, tokens))
        .collect();
    section_card(tokens, "Peer Application Windows", rows)
}

fn view_window_row(
    state: &AppsState,
    win: &AppWindowInfo,
    choices: &[MonitorChoice],
    tokens: ThemeTokens,
) -> Element<'static, AppsMsg> {
    let wid = win.window_id;
    let app_label = if win.app_name.trim().is_empty() {
        "Application".to_owned()
    } else {
        truncate_chars(&win.app_name, 36)
    };
    let win_title = if win.title.trim().is_empty() {
        "Untitled window".to_owned()
    } else {
        truncate_chars(&win.title, 68)
    };
    let mon_badge_text = state
        .monitors
        .get(usize::try_from(win.monitor_id).unwrap_or(usize::MAX))
        .map_or_else(
            || format!("M{}", win.monitor_id + 1),
            |m| format!("M{} · {}", win.monitor_id + 1, truncate_chars(&m.name, 16)),
        );

    let mut badges_row = row![
        text(app_label).size(14),
        badge(tokens, mon_badge_text, tokens.accent),
        badge(
            tokens,
            format!("{} × {}", win.width, win.height),
            tokens.text_muted
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if state.selected == Some(wid) {
        badges_row = badges_row.push(badge(tokens, "Selected", tokens.accent));
    }
    if state.streaming_window == Some(wid) {
        badges_row = badges_row.push(badge(tokens, "Streaming", tokens.success));
    }
    let badges_line: Element<'static, AppsMsg> = badges_row.wrap().into();

    let selected_choice = choices
        .iter()
        .find(|c| c.monitor_id == win.monitor_id)
        .cloned();
    let move_picker: Element<'static, AppsMsg> = if choices.is_empty() {
        badge(tokens, "No target monitors", tokens.text_muted)
    } else {
        pick_list(choices.to_vec(), selected_choice, move |choice| {
            AppsMsg::MoveToMonitor {
                window_id: wid,
                target_monitor_id: choice.monitor_id,
            }
        })
        .placeholder("Move to monitor…")
        .into()
    };

    let select_label = if state.selected == Some(wid) {
        "Selected ✓"
    } else {
        "Select"
    };

    let popout_btn = if state.popped_windows.contains(&wid) {
        secondary_btn(
            tokens,
            t(state.locale, TextKey::DockBackWindow),
            Some(AppsMsg::ClosePopOutWindow(wid)),
        )
    } else {
        secondary_btn(
            tokens,
            t(state.locale, TextKey::PopOutWindow),
            Some(AppsMsg::PopOutWindow(wid)),
        )
    };

    row![
        column![
            badges_line,
            text(win_title).size(12).color(tokens.text_muted)
        ]
        .spacing(3)
        .width(Fill),
        secondary_btn(tokens, select_label, Some(AppsMsg::SelectWindow(wid))),
        move_picker,
        popout_btn,
        primary_btn(tokens, "Stream Window", Some(AppsMsg::StreamWindow(wid))),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn card<'a>(tokens: ThemeTokens, content: impl Into<Element<'a, AppsMsg>>) -> Element<'a, AppsMsg> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

fn hairline<'a>(tokens: ThemeTokens) -> Element<'a, AppsMsg> {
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
    rows: Vec<Element<'a, AppsMsg>>,
) -> Element<'a, AppsMsg> {
    let mut stacked: Vec<Element<'a, AppsMsg>> = Vec::with_capacity(rows.len() * 2);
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

fn badge(tokens: ThemeTokens, label: impl Into<String>, tint: Color) -> Element<'static, AppsMsg> {
    container(text(label.into()).size(11).color(tint))
        .padding([3, 9])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

fn primary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<AppsMsg>,
) -> Element<'static, AppsMsg> {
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
    on_press: Option<AppsMsg>,
) -> Element<'static, AppsMsg> {
    let mut b = button(text(label.into()).size(13))
        .padding([8, 14])
        .style(move |_, status| tokens.secondary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}
