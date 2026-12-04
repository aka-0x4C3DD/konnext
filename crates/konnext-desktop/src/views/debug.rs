//! `Debug` diagnostics view: live `Engines in use` matrix, peer telemetry,
//! and strict secret-redacted diagnostic report/log viewer.

use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Alignment, Background, Border, Element, Fill, Theme};
use konnext_core::debug_diag::{EngineAvailability, EnginesStatus, redact_diagnostics};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::desktop_deep::DebugTelemetrySnapshot;

use crate::state::Message;
use crate::theme::ThemeTokens;
use crate::views::{badge, card, page_header, primary_btn, secondary_btn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugMsg {
    RefreshDiagnostics,
    RequestPeerTelemetry,
    CopyRedactedReport,
}

#[derive(Debug, Clone, Default)]
pub struct DebugViewState {
    pub engines: EnginesStatus,
    pub peer_telemetry: Vec<(String, DebugTelemetrySnapshot)>,
    pub redacted_logs: String,
    pub last_copied_notice: Option<String>,
}

#[must_use]
pub fn view<'a>(
    tokens: ThemeTokens,
    state: &'a DebugViewState,
    locale: Locale,
    map: impl Fn(DebugMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let header = page_header(
        tokens,
        t(locale, TextKey::NavDebug),
        t(locale, TextKey::SubDebug),
    );
    let engines_card = view_engines_card(tokens, state, locale, map);
    let telemetry_card = view_telemetry_card(tokens, state, locale);
    let logs_card = view_logs_card(tokens, state, locale);

    scrollable(
        column![
            header,
            engines_card,
            telemetry_card,
            logs_card,
            Space::new().height(12)
        ]
        .spacing(14)
        .width(Fill),
    )
    .height(Fill)
    .into()
}

fn view_engines_card<'a>(
    tokens: ThemeTokens,
    state: &'a DebugViewState,
    locale: Locale,
    map: impl Fn(DebugMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let mut engines_col = column![
        text(t(locale, TextKey::DebugEnginesSection))
            .size(16)
            .color(tokens.text_primary),
    ]
    .spacing(8);

    for (avail, item) in state.engines.to_engine_entries() {
        let (status_label, tint) = match avail {
            EngineAvailability::Active => (t(locale, TextKey::Active), tokens.accent),
            EngineAvailability::Standby => ("Standby", tokens.text_muted),
            EngineAvailability::Unavailable(_) => ("Unavailable", tokens.warning),
        };
        engines_col = engines_col.push(
            row![
                badge(tokens, status_label, tint),
                text(item).size(13).color(tokens.text_primary).width(Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    card(
        tokens,
        column![
            engines_col,
            row![
                primary_btn(
                    tokens,
                    t(locale, TextKey::Refresh),
                    Some(map(DebugMsg::RefreshDiagnostics)),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::DebugRefreshTelemetry),
                    Some(map(DebugMsg::RequestPeerTelemetry)),
                ),
                secondary_btn(
                    tokens,
                    t(locale, TextKey::DebugCopyReport),
                    Some(map(DebugMsg::CopyRedactedReport)),
                ),
            ]
            .spacing(8),
        ]
        .spacing(12),
    )
}

fn view_telemetry_card(
    tokens: ThemeTokens,
    state: &DebugViewState,
    locale: Locale,
) -> Element<'_, Message> {
    let mut peer_col = column![
        text(t(locale, TextKey::DebugTelemetrySection))
            .size(16)
            .color(tokens.text_primary),
    ]
    .spacing(6);
    if state.peer_telemetry.is_empty() {
        peer_col = peer_col.push(
            text("No peer telemetry snapshots captured yet.")
                .size(12)
                .color(tokens.text_muted),
        );
    } else {
        for (peer_name, snap) in &state.peer_telemetry {
            peer_col = peer_col.push(
                text(format!(
                    "{peer_name} • {:?} • RTT {} ms • dropped {}",
                    snap.transport, snap.rtt_ms, snap.dropped_datagrams
                ))
                .size(13)
                .color(tokens.text_primary),
            );
            for line in &snap.lines {
                peer_col = peer_col.push(
                    text(format!(
                        "[{:?}][{}] {}",
                        line.severity,
                        line.subsystem,
                        redact_diagnostics(&line.message)
                    ))
                    .size(12)
                    .color(tokens.text_muted),
                );
            }
        }
    }
    card(tokens, peer_col)
}

fn view_logs_card(
    tokens: ThemeTokens,
    state: &DebugViewState,
    locale: Locale,
) -> Element<'_, Message> {
    let scrubbed = if state.redacted_logs.trim().is_empty() {
        "No diagnostic log lines recorded yet.".to_string()
    } else {
        redact_diagnostics(&state.redacted_logs)
    };

    let logs_box = container(
        scrollable(text(scrubbed).size(12).color(tokens.text_primary))
            .height(iced::Length::Fixed(200.0)),
    )
    .padding(10)
    .width(Fill)
    .style(move |_: &Theme| container::Style {
        background: Some(Background::Color(tokens.window_bg)),
        border: Border {
            color: tokens.border_color,
            width: tokens.metrics.border_width,
            radius: tokens.metrics.control_radius.into(),
        },
        ..Default::default()
    });

    card(
        tokens,
        column![
            row![
                text(t(locale, TextKey::DebugRedactedLogsSection))
                    .size(16)
                    .color(tokens.text_primary)
                    .width(Fill),
                badge(
                    tokens,
                    t(locale, TextKey::DebugRedactionActive),
                    tokens.success
                ),
            ]
            .align_y(Alignment::Center),
            logs_box,
        ]
        .spacing(10),
    )
}
