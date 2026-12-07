//! `ReZume` desktop view: browser tab, `YouTube` timestamp, and Document Live
//! Edit handoff candidates, Preview card (`Accept / Decline`), masked
//! TLS-WebDAV Live Edit toggle/port/token badge, and Window Chooser picker.

use std::fmt;

use iced::widget::{Space, column, pick_list, row, scrollable, text, text_input, toggler};
use iced::{Alignment, Element, Fill};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_proto::phase4::{ReZumeKind, ReZumeOffer};

use crate::app_phase4::{
    P4Key, Phase4Msg, empty_state_card, p4_t, phase4_state_banners, short_fp_hex,
};
use crate::state::{KonnextApp, Message, Page};
use crate::theme::ThemeTokens;
use crate::views::{
    action_pair, badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct WindowChoice {
    id: u64,
    label: String,
}

impl fmt::Display for WindowChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

#[must_use]
pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavReZume),
        t(locale, TextKey::SubReZume),
    );
    let mut col = column![header].spacing(14);
    for banner in phase4_state_banners(app, tokens, Page::ReZume) {
        col = col.push(banner);
    }

    col = col
        .push(candidates_and_stage_card(app, tokens, locale))
        .push(preview_card(app, tokens, locale))
        .push(live_edit_and_window_chooser_card(app, tokens, locale));

    scrollable(col).height(Fill).into()
}

fn candidates_and_stage_card<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'a, Message> {
    let stage_bar = row![
        text_input("https://...", &app.phase4.rezume_url_draft)
            .on_input(|s| Message::Phase4(Phase4Msg::ReZumeUrlDraftChanged(s)))
            .width(Fill),
        primary_btn(
            tokens,
            p4_t(locale, P4Key::ReZumeStageLocal),
            Some(Message::Phase4(Phase4Msg::StageLocalReZumeOffer)),
        ),
        secondary_btn(
            tokens,
            t(locale, TextKey::Refresh),
            Some(Message::Phase4(Phase4Msg::RefreshReZumeCandidates)),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if app.phase4.rezume_offers.is_empty() {
        return column![
            card(tokens, stage_bar),
            empty_state_card(
                tokens,
                t(locale, TextKey::Ready),
                p4_t(locale, P4Key::ReZumeNoCandidates),
                t(locale, TextKey::Refresh),
                Message::Phase4(Phase4Msg::RefreshReZumeCandidates),
            ),
        ]
        .spacing(12)
        .into();
    }

    let selected_id = app
        .phase4
        .selected_rezume_offer
        .or_else(|| app.phase4.rezume_offers.first().map(|o| o.offer_id));

    let mut rows: Vec<Element<'a, Message>> = vec![stage_bar.into()];
    for offer in &app.phase4.rezume_offers {
        let is_sel = selected_id == Some(offer.offer_id);
        let kind_label = kind_badge_label(offer.kind);
        let select_btn = if is_sel {
            primary_btn(
                tokens,
                "Previewing",
                Some(Message::Phase4(Phase4Msg::SelectReZumeOffer(
                    offer.offer_id,
                ))),
            )
        } else {
            secondary_btn(
                tokens,
                t(locale, TextKey::Open),
                Some(Message::Phase4(Phase4Msg::SelectReZumeOffer(
                    offer.offer_id,
                ))),
            )
        };
        rows.push(settings_row(
            tokens,
            format!("{} • {}", offer.app_name, offer.title),
            offer_target_summary(offer),
            row![badge(tokens, kind_label, tokens.accent), select_btn,]
                .spacing(8)
                .align_y(Alignment::Center),
        ));
    }

    section_card(
        tokens,
        Some(t(locale, TextKey::ReZumeActiveHandoffsSection)),
        rows,
    )
}

fn preview_card(app: &KonnextApp, tokens: ThemeTokens, locale: Locale) -> Element<'_, Message> {
    let offer = app
        .phase4
        .selected_rezume_offer
        .and_then(|id| app.phase4.rezume_offers.iter().find(|o| o.offer_id == id))
        .or_else(|| app.phase4.rezume_offers.first());

    let Some(offer) = offer else {
        return card(
            tokens,
            row![
                badge(tokens, "Preview", tokens.text_muted),
                Space::new().width(8),
                text(p4_t(locale, P4Key::ReZumeNoCandidates))
                    .size(13)
                    .color(tokens.text_muted)
                    .width(Fill),
            ]
            .align_y(Alignment::Center),
        );
    };

    let pin_line = offer.live_edit_cert_fp.map_or_else(
        || "Verified peer handoff".to_string(),
        |fp| {
            format!(
                "Pinned TLS cert: {} • Bearer token masked",
                short_fp_hex(fp)
            )
        },
    );
    let offer_id = offer.offer_id;
    let accept = primary_btn(
        tokens,
        p4_t(locale, P4Key::ReZumeAccept),
        Some(Message::Phase4(Phase4Msg::RespondReZume {
            offer_id,
            accepted: true,
        })),
    );
    let decline = secondary_btn(
        tokens,
        p4_t(locale, P4Key::ReZumeDecline),
        Some(Message::Phase4(Phase4Msg::RespondReZume {
            offer_id,
            accepted: false,
        })),
    );

    card(
        tokens,
        column![
            row![
                badge(tokens, kind_badge_label(offer.kind), tokens.accent),
                text(offer.title.as_str()).size(16).width(Fill),
                action_pair(tokens, accept, decline),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(offer_target_summary(offer))
                .size(13)
                .color(tokens.text_primary),
            text(pin_line).size(12).color(tokens.text_muted),
        ]
        .spacing(8),
    )
}

fn live_edit_and_window_chooser_card<'a>(
    app: &'a KonnextApp,
    tokens: ThemeTokens,
    locale: Locale,
) -> Element<'a, Message> {
    let fp_summary = app
        .phase4
        .rezume_live_edit_cert_fp
        .map_or_else(|| "Unpinned".to_string(), short_fp_hex);

    let window_choices: Vec<WindowChoice> = app
        .phase4
        .rezume_windows
        .iter()
        .map(|w| WindowChoice {
            id: w.window_id,
            label: format!("{} — {}", w.app_name, w.title),
        })
        .collect();
    let selected_choice = window_choices
        .iter()
        .find(|c| Some(c.id) == app.phase4.selected_rezume_window_id)
        .cloned();

    let chooser_trailing: Element<'a, Message> = if window_choices.is_empty() {
        row![
            badge(tokens, "No windows", tokens.text_muted),
            secondary_btn(
                tokens,
                t(locale, TextKey::Refresh),
                Some(Message::Phase4(Phase4Msg::RefreshReZumeCandidates)),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    } else {
        pick_list(window_choices, selected_choice, |choice| {
            Message::Phase4(Phase4Msg::SelectReZumeWindow(choice.id))
        })
        .text_size(13)
        .into()
    };

    section_card(
        tokens,
        Some(t(locale, TextKey::ReZumeLiveEditSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::ReZumeLiveEditSection),
                format!(
                    "TLS port :{} • Cert {} • {}",
                    app.phase4.rezume_live_edit_port,
                    fp_summary,
                    app.phase4.rezume_live_edit_token_masked
                ),
                row![
                    badge(
                        tokens,
                        if app.phase4.rezume_live_edit_enabled {
                            t(locale, TextKey::Active)
                        } else {
                            "Stopped"
                        },
                        if app.phase4.rezume_live_edit_enabled {
                            tokens.success
                        } else {
                            tokens.text_muted
                        },
                    ),
                    secondary_btn(
                        tokens,
                        p4_t(locale, P4Key::ReZumeRotateToken),
                        Some(Message::Phase4(Phase4Msg::RotateReZumeToken)),
                    ),
                    toggler(app.phase4.rezume_live_edit_enabled)
                        .on_toggle(|v| Message::Phase4(Phase4Msg::ToggleReZumeLiveEdit(v))),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .wrap(),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::ReZumeWindowChooserSection),
                t(locale, TextKey::ModDescReZume),
                chooser_trailing,
            ),
        ],
    )
}

fn kind_badge_label(kind: ReZumeKind) -> String {
    match kind {
        ReZumeKind::BrowserTab => "Browser Tab".to_string(),
        ReZumeKind::YouTubeVideo { position_secs } => {
            format!("YouTube @{}:{:02}", position_secs / 60, position_secs % 60)
        }
        ReZumeKind::DocumentLiveEdit => "Document Live Edit".to_string(),
    }
}

fn offer_target_summary(offer: &ReZumeOffer) -> String {
    if let Some(url) = &offer.url {
        url.clone()
    } else if let Some(path) = &offer.doc_path {
        format!("WebDAV Document: {path}")
    } else {
        offer.app_name.clone()
    }
}
