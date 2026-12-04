use iced::mouse;
use iced::widget::canvas::{self, Canvas, Geometry, Path, Stroke};
use iced::widget::{column, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill, Point, Rectangle, Renderer, Theme};
use konnext_core::i18n::{TextKey, t};
use konnext_proto::message::MouseButton;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{
    badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

#[derive(Default)]
struct TrackpadState {
    dragging: bool,
    last_pos: Option<Point>,
}

struct VirtualTrackpad {
    tokens: ThemeTokens,
    connected_name: Option<String>,
}

impl canvas::Program<Message> for VirtualTrackpad {
    type State = TrackpadState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    state.last_pos = Some(pos);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging = false;
                state.last_pos = None;
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.dragging
                    && let Some(pos) = cursor.position_in(bounds)
                {
                    if let Some(prev) = state.last_pos {
                        #[expect(clippy::cast_possible_truncation)]
                        let dx = (pos.x - prev.x).clamp(-5000.0, 5000.0).round() as i64 * 2;
                        #[expect(clippy::cast_possible_truncation)]
                        let dy = (pos.y - prev.y).clamp(-5000.0, 5000.0).round() as i64 * 2;
                        state.last_pos = Some(pos);
                        if dx != 0 || dy != 0 {
                            return Some(canvas::Action::publish(Message::RemotePointerDelta(
                                dx, dy,
                            )));
                        }
                    }
                    state.last_pos = Some(pos);
                }
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let rect = Path::rectangle(Point::ORIGIN, bounds.size());
        frame.fill(&rect, self.tokens.window_bg);
        frame.stroke(
            &rect,
            Stroke::default()
                .with_width(1.0)
                .with_color(self.tokens.border_color),
        );
        let label = match &self.connected_name {
            Some(name) => format!("Drag here to steer pointer on {name}"),
            None => "Connect a peer to activate the virtual trackpad".to_string(),
        };
        frame.fill_text(canvas::Text {
            content: label,
            position: Point::new(bounds.width / 2.0 - 150.0, bounds.height / 2.0 - 8.0),
            color: self.tokens.text_muted,
            size: 13.0.into(),
            ..canvas::Text::default()
        });
        vec![frame.into_geometry()]
    }
}

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavRemote),
        t(locale, TextKey::SubRemote),
    );

    scrollable(
        column![
            header,
            view_trackpad_card(app, tokens),
            view_dpad_card(app, tokens)
        ]
        .spacing(14),
    )
    .height(Fill)
    .into()
}

fn view_trackpad_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let active_connected = app
        .active_peer()
        .filter(|p| app.connected.contains(&p.fingerprint));

    card(
        tokens,
        column![
            row![
                text("Virtual Trackpad").size(15),
                iced::widget::Space::new().width(Fill),
                match active_connected {
                    Some(p) => badge(
                        tokens,
                        format!("Controlling {}", p.device_name),
                        tokens.success
                    ),
                    None => badge(tokens, "No Connected Peer", tokens.text_muted),
                }
            ]
            .align_y(Alignment::Center),
            Canvas::new(VirtualTrackpad {
                tokens,
                connected_name: active_connected.map(|p| p.device_name.clone()),
            })
            .width(Fill)
            .height(190),
            row![
                secondary_btn(
                    tokens,
                    "Left Click",
                    active_connected.map(|_| Message::RemoteMouseClick(MouseButton::Left))
                ),
                secondary_btn(
                    tokens,
                    "Middle Click",
                    active_connected.map(|_| Message::RemoteMouseClick(MouseButton::Middle))
                ),
                secondary_btn(
                    tokens,
                    "Right Click",
                    active_connected.map(|_| Message::RemoteMouseClick(MouseButton::Right))
                ),
            ]
            .spacing(8),
        ]
        .spacing(10),
    )
}

fn view_dpad_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let enabled = app
        .active_peer()
        .is_some_and(|p| app.connected.contains(&p.fingerprint));
    section_card(
        tokens,
        Some("Navigation & Presentation Keys"),
        vec![
            settings_row(
                tokens,
                "Arrow & Slide D-pad",
                "Step through slides, menus, or remote media players.",
                row![
                    secondary_btn(
                        tokens,
                        "Left",
                        enabled.then_some(Message::RemoteKeyPress(105))
                    ),
                    secondary_btn(
                        tokens,
                        "Up",
                        enabled.then_some(Message::RemoteKeyPress(103))
                    ),
                    secondary_btn(
                        tokens,
                        "Down",
                        enabled.then_some(Message::RemoteKeyPress(108))
                    ),
                    secondary_btn(
                        tokens,
                        "Right",
                        enabled.then_some(Message::RemoteKeyPress(106))
                    ),
                ]
                .spacing(6),
            ),
            settings_row(
                tokens,
                "Playback & Confirm",
                "Send Return, Play/Pause Space, or Escape to the active remote peer.",
                row![
                    secondary_btn(
                        tokens,
                        "Enter",
                        enabled.then_some(Message::RemoteKeyPress(28))
                    ),
                    secondary_btn(
                        tokens,
                        "Space",
                        enabled.then_some(Message::RemoteKeyPress(57))
                    ),
                    secondary_btn(tokens, "Esc", enabled.then_some(Message::RemoteKeyPress(1))),
                ]
                .spacing(6),
            ),
            settings_row(
                tokens,
                "Quick Remote Paste",
                "Push a line directly into the connected peer's clipboard ready to paste.",
                row![
                    text_input("Type text to send…", &app.remote_text_draft)
                        .on_input(Message::RemoteTextDraftChanged)
                        .on_submit(Message::SendRemoteTextKeys)
                        .width(220),
                    primary_btn(
                        tokens,
                        "Send",
                        (enabled && !app.remote_text_draft.trim().is_empty())
                            .then_some(Message::SendRemoteTextKeys),
                    ),
                ]
                .spacing(8),
            ),
        ],
    )
}
