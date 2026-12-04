//! Audio streaming, per-app mixer, and Now Playing desktop view.
//!
//! Decoupled from `state.rs` via [`AudioViewState`] and [`AudioViewMsg`] + a
//! caller-provided `map` closure so the integrator can wire it without merge
//! conflicts.

use std::fmt;

use iced::widget::{column, pick_list, progress_bar, row, scrollable, slider, text, toggler};
use iced::{Alignment, Element, Fill, Length};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_platform::audio_media::AudioDeviceInfo;
use konnext_proto::media::{MixerAppEntry, MprisAction, MprisNowPlaying};

use crate::state::Message;
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

/// Selectable input or output audio device entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceChoice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

impl From<AudioDeviceInfo> for AudioDeviceChoice {
    fn from(info: AudioDeviceInfo) -> Self {
        Self {
            id: info.id,
            name: info.name,
            is_default: info.is_default,
        }
    }
}

impl fmt::Display for AudioDeviceChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_default {
            write!(f, "{} (Default)", self.name)
        } else {
            f.write_str(&self.name)
        }
    }
}

/// Top-level availability state of the Audio page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AudioPageStatus {
    #[default]
    Ready,
    Loading,
    PermissionOff,
    DisabledByPeer {
        peer_name: String,
    },
    Unsupported {
        reason: String,
    },
    Error {
        message: String,
    },
}

/// Live state of an output or input PCM stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamDirectionState {
    #[default]
    Stopped,
    Streaming,
}

/// Full view model for the Audio page (zero boolean soup).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioViewState {
    pub status: AudioPageStatus,
    pub output_stream: StreamDirectionState,
    pub input_stream: StreamDirectionState,
    pub outputs: Vec<AudioDeviceChoice>,
    pub selected_output: Option<AudioDeviceChoice>,
    pub inputs: Vec<AudioDeviceChoice>,
    pub selected_input: Option<AudioDeviceChoice>,
    pub mixer_apps: Vec<MixerAppEntry>,
    pub mixer_unsupported_reason: Option<String>,
    pub now_playing: Vec<MprisNowPlaying>,
    pub now_playing_unsupported_reason: Option<String>,
    pub locale: Locale,
}

/// Local interactions emitted by [`view`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioViewMsg {
    Refresh,
    GrantPermission,
    ToggleOutputStream(bool),
    ToggleInputStream(bool),
    SelectOutputDevice(String),
    SelectInputDevice(String),
    SetAppVolume {
        app_id: String,
        volume_percent: u16,
    },
    ToggleAppMute {
        app_id: String,
        muted: bool,
    },
    PlayerControl {
        player_id: String,
        action: MprisAction,
    },
}

#[must_use]
pub fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

/// Render the Audio page with native OS theme tokens and keyboard-accessible controls.
pub fn view<'a>(
    tokens: ThemeTokens,
    state: &'a AudioViewState,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let header = page_header(
        tokens,
        t(state.locale, TextKey::NavAudio),
        t(state.locale, TextKey::SubAudio),
    );

    let body: Element<'a, Message> = match &state.status {
        AudioPageStatus::Loading => status_banner(
            tokens,
            "Scanning audio devices, mixer streams, and media sessions…",
            badge(tokens, "Loading", tokens.accent),
            None,
        ),
        AudioPageStatus::PermissionOff => status_banner(
            tokens,
            "Audio capability is turned off. Grant Audio permission to stream or control media.",
            badge(tokens, "Permission Off", tokens.warning),
            Some(primary_btn(
                tokens,
                "Enable Audio Permission",
                Some(map(AudioViewMsg::GrantPermission)),
            )),
        ),
        AudioPageStatus::DisabledByPeer { peer_name } => status_banner(
            tokens,
            format!("{peer_name} has disabled remote audio and media control for this session."),
            badge(tokens, "Disabled by Peer", tokens.warning),
            Some(secondary_btn(
                tokens,
                "Check Again",
                Some(map(AudioViewMsg::Refresh)),
            )),
        ),
        AudioPageStatus::Unsupported { reason } => status_banner(
            tokens,
            format!("Audio bridge is not supported on this platform: {reason}"),
            badge(tokens, "Unsupported", tokens.text_muted),
            None,
        ),
        AudioPageStatus::Error { message } => status_banner(
            tokens,
            format!("Audio error: {message}"),
            badge(tokens, "Error", tokens.danger),
            Some(primary_btn(
                tokens,
                "Retry",
                Some(map(AudioViewMsg::Refresh)),
            )),
        ),
        AudioPageStatus::Ready => ready_sections(tokens, state, map),
    };

    scrollable(column![header, body].spacing(14))
        .height(Fill)
        .into()
}

fn status_banner<'a>(
    tokens: ThemeTokens,
    description: impl Into<String>,
    status_badge: Element<'a, Message>,
    action: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut row_items = row![
        status_badge,
        text(description.into())
            .size(13)
            .color(tokens.text_primary)
            .width(Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if let Some(btn) = action {
        row_items = row_items.push(btn);
    }
    card(tokens, row_items)
}

fn ready_sections<'a>(
    tokens: ThemeTokens,
    state: &'a AudioViewState,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let toolbar = row![
        text("Live host audio & media session state")
            .size(12)
            .color(tokens.text_muted)
            .width(Fill),
        secondary_btn(tokens, "Refresh", Some(map(AudioViewMsg::Refresh))),
    ]
    .align_y(Alignment::Center);

    column![
        toolbar,
        output_device_card(tokens, state, map),
        input_device_card(tokens, state, map),
        mixer_section(tokens, state, map),
        now_playing_section(tokens, state, map),
    ]
    .spacing(14)
    .into()
}

fn output_device_card<'a>(
    tokens: ThemeTokens,
    state: &'a AudioViewState,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let active = state.output_stream == StreamDirectionState::Streaming;
    let picker: Element<'a, Message> = if state.outputs.is_empty() {
        badge(tokens, "No output device", tokens.warning)
    } else {
        pick_list(
            state.outputs.as_slice(),
            state.selected_output.clone(),
            move |choice| map(AudioViewMsg::SelectOutputDevice(choice.id)),
        )
        .text_size(13)
        .into()
    };
    let status_pill = if active {
        badge(tokens, "Streaming", tokens.success)
    } else {
        badge(tokens, "Idle", tokens.text_muted)
    };
    section_card(
        tokens,
        Some("Output Device"),
        vec![
            settings_row(
                tokens,
                "Playback target",
                "Play incoming peer PCM audio through this local speaker or headset.",
                picker,
            ),
            settings_row(
                tokens,
                "Receive remote audio",
                "Jitter-buffered PCM playback on the selected output device.",
                row![
                    status_pill,
                    toggler(active).on_toggle(move |v| map(AudioViewMsg::ToggleOutputStream(v))),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
        ],
    )
}

fn input_device_card<'a>(
    tokens: ThemeTokens,
    state: &'a AudioViewState,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let active = state.input_stream == StreamDirectionState::Streaming;
    let picker: Element<'a, Message> = if state.inputs.is_empty() {
        badge(tokens, "No input device", tokens.warning)
    } else {
        pick_list(
            state.inputs.as_slice(),
            state.selected_input.clone(),
            move |choice| map(AudioViewMsg::SelectInputDevice(choice.id)),
        )
        .text_size(13)
        .into()
    };
    let status_pill = if active {
        badge(tokens, "Live Mic", tokens.success)
    } else {
        badge(tokens, "Muted", tokens.text_muted)
    };
    section_card(
        tokens,
        Some("Input Device"),
        vec![
            settings_row(
                tokens,
                "Capture source",
                "Capture 20 ms PCM frames from this microphone or loopback source.",
                picker,
            ),
            settings_row(
                tokens,
                "Stream microphone to peer",
                "Requires Audio capability granted to the connected peer.",
                row![
                    status_pill,
                    toggler(active).on_toggle(move |v| map(AudioViewMsg::ToggleInputStream(v))),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ),
        ],
    )
}

fn mixer_section<'a>(
    tokens: ThemeTokens,
    state: &'a AudioViewState,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    if let Some(reason) = &state.mixer_unsupported_reason {
        return section_card(
            tokens,
            Some("Per-App Mixer"),
            vec![
                row![
                    badge(tokens, "Unsupported on this OS", tokens.text_muted),
                    text(reason.as_str()).size(13).color(tokens.text_muted),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
            ],
        );
    }
    if state.mixer_apps.is_empty() {
        return section_card(
            tokens,
            Some("Per-App Mixer"),
            vec![
                text("No apps playing audio right now.")
                    .size(13)
                    .color(tokens.text_muted)
                    .into(),
            ],
        );
    }
    let rows = state
        .mixer_apps
        .iter()
        .map(|entry| mixer_row(tokens, entry, map))
        .collect();
    section_card(tokens, Some("Per-App Mixer (0–150%)"), rows)
}

fn mixer_row<'a>(
    tokens: ThemeTokens,
    entry: &'a MixerAppEntry,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let id_slider = entry.app_id.clone();
    let id_down = entry.app_id.clone();
    let id_up = entry.app_id.clone();
    let id_mute = entry.app_id.clone();
    let vol = entry.volume_percent.min(150);
    let muted = entry.muted;
    let down_vol = vol.saturating_sub(5);
    let up_vol = (vol + 5).min(150);
    let state_badge = if muted {
        badge(tokens, "Muted", tokens.warning)
    } else {
        badge(tokens, format!("{vol}%"), tokens.accent)
    };
    let mute_label = if muted { "Unmute" } else { "Mute" };

    column![
        row![
            text(&entry.name)
                .size(14)
                .color(tokens.text_primary)
                .width(Fill),
            state_badge,
            secondary_btn(
                tokens,
                "-5%",
                Some(map(AudioViewMsg::SetAppVolume {
                    app_id: id_down,
                    volume_percent: down_vol,
                })),
            ),
            secondary_btn(
                tokens,
                "+5%",
                Some(map(AudioViewMsg::SetAppVolume {
                    app_id: id_up,
                    volume_percent: up_vol,
                })),
            ),
            secondary_btn(
                tokens,
                mute_label,
                Some(map(AudioViewMsg::ToggleAppMute {
                    app_id: id_mute,
                    muted: !muted,
                })),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        slider(0_u16..=150, vol, move |next| {
            map(AudioViewMsg::SetAppVolume {
                app_id: id_slider.clone(),
                volume_percent: next,
            })
        })
        .step(1_u16)
        .width(Fill),
    ]
    .spacing(8)
    .into()
}

fn now_playing_section<'a>(
    tokens: ThemeTokens,
    state: &'a AudioViewState,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    if let Some(reason) = &state.now_playing_unsupported_reason {
        return section_card(
            tokens,
            Some("Now Playing"),
            vec![
                row![
                    badge(tokens, "Unsupported on this OS", tokens.text_muted),
                    text(reason.as_str()).size(13).color(tokens.text_muted),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
            ],
        );
    }
    if state.now_playing.is_empty() {
        return section_card(
            tokens,
            Some("Now Playing"),
            vec![
                text("No apps playing media on the session bus.")
                    .size(13)
                    .color(tokens.text_muted)
                    .into(),
            ],
        );
    }
    let rows = state
        .now_playing
        .iter()
        .map(|np| player_row(tokens, np, map))
        .collect();
    section_card(tokens, Some("Now Playing"), rows)
}

fn player_row<'a>(
    tokens: ThemeTokens,
    np: &'a MprisNowPlaying,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let title = if np.title.is_empty() {
        "Untitled Track"
    } else {
        np.title.as_str()
    };
    let subtitle = match (np.artist.is_empty(), np.album.is_empty()) {
        (false, false) => format!("{} — {}", np.artist, np.album),
        (false, true) => np.artist.clone(),
        (true, false) => np.album.clone(),
        (true, true) => np.player_id.clone(),
    };
    let status_badge = if np.playing {
        badge(tokens, "Playing", tokens.success)
    } else {
        badge(tokens, "Paused", tokens.text_muted)
    };
    #[allow(clippy::cast_precision_loss)]
    let max_f = (np.length_ms.max(1)) as f32;
    #[allow(clippy::cast_precision_loss)]
    let pos_f = (np.position_ms.min(np.length_ms.max(1))) as f32;
    let time_label = format!(
        "{} / {}",
        format_duration_ms(np.position_ms),
        format_duration_ms(np.length_ms)
    );
    let play_pause_label = if np.playing { "Pause" } else { "Play" };

    column![
        row![
            column![
                text(title).size(15).color(tokens.text_primary),
                text(subtitle).size(12).color(tokens.text_muted),
            ]
            .spacing(2)
            .width(Fill),
            status_badge,
        ]
        .spacing(10)
        .align_y(Alignment::Center),
        row![
            progress_bar(0.0..=max_f, pos_f).girth(Length::Fixed(6.0)),
            text(time_label).size(11).color(tokens.text_muted),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
        transport_buttons(tokens, &np.player_id, play_pause_label, map),
    ]
    .spacing(10)
    .into()
}

fn transport_buttons<'a>(
    tokens: ThemeTokens,
    player_id: &str,
    play_pause_label: &'static str,
    map: impl Fn(AudioViewMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let send = |action: MprisAction| {
        Some(map(AudioViewMsg::PlayerControl {
            player_id: player_id.to_owned(),
            action,
        }))
    };
    row![
        secondary_btn(tokens, "Previous", send(MprisAction::Previous)),
        primary_btn(tokens, play_pause_label, send(MprisAction::PlayPause)),
        secondary_btn(tokens, "Next", send(MprisAction::Next)),
        secondary_btn(tokens, "Stop", send(MprisAction::Stop)),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::wcag_contrast;
    use konnext_platform::theme::{ColorMode, DesktopStyle};

    fn noop(_: AudioViewMsg) -> Message {
        Message::EngineTick
    }

    #[test]
    fn duration_formatter_renders_minutes_and_seconds() {
        assert_eq!(format_duration_ms(0), "00:00");
        assert_eq!(format_duration_ms(65_432), "01:05");
        assert_eq!(format_duration_ms(3_661_000), "61:01");
    }

    #[test]
    fn all_page_states_and_wcag_aa_contrasts_hold_across_os_themes() {
        for style in [
            DesktopStyle::GnomeAdwaita,
            DesktopStyle::KdeBreeze,
            DesktopStyle::WindowsFluent,
            DesktopStyle::MacOsHig,
        ] {
            for mode in [ColorMode::Light, ColorMode::Dark] {
                let tokens = ThemeTokens::for_profile(style, mode, None, false);
                assert!(wcag_contrast(tokens.text_primary, tokens.card_bg) >= 4.5);
                assert!(wcag_contrast(tokens.primary_btn_text, tokens.primary_btn_bg) >= 4.5);

                for status in [
                    AudioPageStatus::Loading,
                    AudioPageStatus::PermissionOff,
                    AudioPageStatus::DisabledByPeer {
                        peer_name: "Workstation".into(),
                    },
                    AudioPageStatus::Unsupported {
                        reason: "no backend".into(),
                    },
                    AudioPageStatus::Error {
                        message: "device busy".into(),
                    },
                    AudioPageStatus::Ready,
                ] {
                    let empty_state = AudioViewState {
                        status,
                        ..AudioViewState::default()
                    };
                    let _ = view(tokens, &empty_state, noop);
                }

                let populated = AudioViewState {
                    status: AudioPageStatus::Ready,
                    output_stream: StreamDirectionState::Streaming,
                    input_stream: StreamDirectionState::Stopped,
                    outputs: vec![AudioDeviceChoice {
                        id: "alsa:default".into(),
                        name: "PipeWire Output".into(),
                        is_default: true,
                    }],
                    selected_output: None,
                    inputs: vec![AudioDeviceChoice {
                        id: "alsa:input".into(),
                        name: "Studio Mic".into(),
                        is_default: true,
                    }],
                    selected_input: None,
                    mixer_apps: vec![MixerAppEntry {
                        app_id: "firefox".into(),
                        name: "Firefox".into(),
                        volume_percent: 115,
                        muted: false,
                    }],
                    mixer_unsupported_reason: None,
                    now_playing: vec![MprisNowPlaying {
                        player_id: "org.mpris.MediaPlayer2.firefox".into(),
                        title: "Track".into(),
                        artist: "Artist".into(),
                        album: "Album".into(),
                        playing: true,
                        position_ms: 30_000,
                        length_ms: 180_000,
                    }],
                    now_playing_unsupported_reason: None,
                    ..AudioViewState::default()
                };
                let _ = view(tokens, &populated, noop);
            }
        }
    }
}
