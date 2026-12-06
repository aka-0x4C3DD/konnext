//! `Debug` diagnostics view: live `Engines in use` matrix, peer telemetry,
//! consented diagnostic export, tokenless GitHub issue reporting, and redacted logs.

use std::path::{Path, PathBuf};

use iced::widget::{Space, column, container, row, scrollable, text, toggler};
use iced::{Alignment, Background, Border, Element, Fill, Theme};
use konnext_core::debug_diag::{
    DiagnosticExportError, EngineAvailability, EnginesStatus, IssueReportInput, IssueReportKind,
    REDACTED_BUNDLE_FILENAME, build_github_issue_url, build_redacted_report,
    export_redacted_diagnostic_bundle, read_redacted_log_tail, redact_diagnostics,
};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::desktop_deep::{DebugTelemetrySnapshot, PeerDiagnosticLine};

use crate::state::Message;
use crate::theme::ThemeTokens;
use crate::views::{badge, card, page_header, primary_btn, secondary_btn, settings_row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugMsg {
    RefreshDiagnostics,
    RequestPeerTelemetry,
    CopyRedactedReport,
    ToggleVerboseConsent(bool),
    ExportRedactedBundle,
    ReportGitHubIssue(IssueReportKind),
}

#[derive(Debug, Clone, Default)]
pub struct DebugViewState {
    pub engines: EnginesStatus,
    pub peer_telemetry: Vec<(String, DebugTelemetrySnapshot)>,
    pub redacted_logs: String,
    pub last_copied_notice: Option<String>,
    pub consent_verbose_export: bool,
    pub last_exported_bundle: Option<PathBuf>,
    pub last_opened_issue_url: Option<String>,
}

impl DebugViewState {
    #[must_use]
    pub fn redacted_report(&self, include_logs: bool) -> String {
        let lines: Vec<PeerDiagnosticLine> = self
            .peer_telemetry
            .iter()
            .flat_map(|(_, snap)| snap.lines.iter().cloned())
            .collect();
        let log_tail = if include_logs {
            self.redacted_logs.as_str()
        } else {
            ""
        };
        build_redacted_report(&self.engines, &lines, log_tail)
    }

    #[must_use]
    pub fn build_issue_url(
        &self,
        kind: IssueReportKind,
        os_platform: &str,
        version: &str,
        config_dir: &Path,
    ) -> String {
        let lines: Vec<PeerDiagnosticLine> = self
            .peer_telemetry
            .iter()
            .flat_map(|(_, snap)| snap.lines.iter().cloned())
            .collect();
        let log_tail = if self.consent_verbose_export {
            let fresh = read_redacted_log_tail(config_dir, 80);
            if fresh.is_empty() {
                self.redacted_logs.clone()
            } else {
                fresh
            }
        } else {
            String::new()
        };
        let diagnostics = build_redacted_report(&self.engines, &lines, &log_tail);
        let (title, summary) = match kind {
            IssueReportKind::BugReport => (
                format!("Bug report ({os_platform})"),
                "Unexpected behavior encountered in Konnext desktop.".to_string(),
            ),
            IssueReportKind::Feedback => (
                "Feature request / feedback".to_string(),
                "Feedback or enhancement suggestion for Konnext desktop.".to_string(),
            ),
        };
        build_github_issue_url(
            kind,
            &IssueReportInput {
                title,
                summary,
                os_platform: os_platform.to_string(),
                konnext_version: version.to_string(),
                diagnostics,
            },
        )
    }

    pub fn export_bundle(&mut self, config_dir: &Path) -> Result<PathBuf, DiagnosticExportError> {
        if !self.consent_verbose_export {
            return Err(DiagnosticExportError::ConsentRequired);
        }
        let fresh_tail = read_redacted_log_tail(config_dir, 200);
        if !fresh_tail.is_empty() {
            self.redacted_logs.clone_from(&fresh_tail);
        }
        let report_body = self.redacted_report(false);
        let logs_for_bundle = if fresh_tail.is_empty() {
            self.redacted_logs.as_str()
        } else {
            fresh_tail.as_str()
        };
        let path = export_redacted_diagnostic_bundle(
            &config_dir.join("exports"),
            REDACTED_BUNDLE_FILENAME,
            self.consent_verbose_export,
            &report_body,
            Some(logs_for_bundle),
        )?;
        self.last_exported_bundle = Some(path.clone());
        Ok(path)
    }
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
    let reporting_card = view_reporting_card(tokens, state, locale, map);
    let telemetry_card = view_telemetry_card(tokens, state, locale);
    let logs_card = view_logs_card(tokens, state, locale);

    scrollable(
        column![
            header,
            engines_card,
            reporting_card,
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
            .spacing(8)
            .wrap(),
        ]
        .spacing(12),
    )
}

fn view_reporting_card<'a>(
    tokens: ThemeTokens,
    state: &'a DebugViewState,
    locale: Locale,
    map: impl Fn(DebugMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let mut col = column![
        text(t(locale, TextKey::DebugIssueReportingSection))
            .size(16)
            .color(tokens.text_primary),
        settings_row(
            tokens,
            t(locale, TextKey::DebugIncludeVerboseConsent),
            t(locale, TextKey::AboutRawLogWarning),
            toggler(state.consent_verbose_export)
                .on_toggle(move |on| map(DebugMsg::ToggleVerboseConsent(on))),
        ),
        row![
            primary_btn(
                tokens,
                t(locale, TextKey::DebugReportIssue),
                Some(map(DebugMsg::ReportGitHubIssue(IssueReportKind::BugReport))),
            ),
            secondary_btn(
                tokens,
                t(locale, TextKey::DebugSendFeedback),
                Some(map(DebugMsg::ReportGitHubIssue(IssueReportKind::Feedback))),
            ),
            secondary_btn(
                tokens,
                t(locale, TextKey::DebugExportBundle),
                Some(map(DebugMsg::ExportRedactedBundle)),
            ),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(10);

    if let Some(bundle_path) = &state.last_exported_bundle {
        col = col.push(
            text(format!("Exported: {}", bundle_path.display()))
                .size(12)
                .color(tokens.success),
        );
    }
    if let Some(issue_url) = &state.last_opened_issue_url {
        col = col.push(
            text(format!(
                "Prepared GitHub report URL ({} bytes; no API token or auto-upload)",
                issue_url.len()
            ))
            .size(12)
            .color(tokens.text_muted),
        );
    }
    if let Some(notice) = &state.last_copied_notice {
        col = col.push(text(notice).size(12).color(tokens.text_muted));
    }

    card(tokens, col)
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
