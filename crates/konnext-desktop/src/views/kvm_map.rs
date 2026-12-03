use iced::mouse;
use iced::widget::canvas::{self, Canvas, Geometry, Path, Stroke};
use iced::widget::{checkbox, column, row, text, text_input};
use iced::{Element, Fill, Point, Rectangle, Renderer, Size, Theme};
use konnext_proto::message::ScreenEdge;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, secondary_btn};

struct MonitorCanvas<'a> {
    app: &'a KonnextApp,
    tokens: ThemeTokens,
}

impl canvas::Program<Message> for MonitorCanvas<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let center = frame.center();
        let local_size = Size::new(140.0, 84.0);
        let local_tl = Point::new(
            center.x - local_size.width / 2.0,
            center.y - local_size.height / 2.0,
        );
        let local_rect = Path::rectangle(local_tl, local_size);
        frame.fill(&local_rect, self.tokens.accent);
        frame.fill_text(canvas::Text {
            content: "This Desk".to_string(),
            position: Point::new(center.x - 32.0, center.y - 7.0),
            color: self.tokens.primary_btn_text,
            size: 13.0.into(),
            ..canvas::Text::default()
        });

        for placement in &self.app.placements {
            let offset = match placement.edge {
                ScreenEdge::Left => Point::new(local_tl.x - 130.0, local_tl.y + 6.0),
                ScreenEdge::Right => {
                    Point::new(local_tl.x + local_size.width + 10.0, local_tl.y + 6.0)
                }
                ScreenEdge::Top => Point::new(local_tl.x + 10.0, local_tl.y - 82.0),
                ScreenEdge::Bottom => {
                    Point::new(local_tl.x + 10.0, local_tl.y + local_size.height + 10.0)
                }
            };
            let r_size = Size::new(120.0, 72.0);
            let r_path = Path::rectangle(offset, r_size);
            frame.fill(&r_path, self.tokens.card_bg);
            frame.stroke(
                &r_path,
                Stroke::default()
                    .with_width(2.0)
                    .with_color(self.tokens.accent),
            );
            frame.fill_text(canvas::Text {
                content: "Remote Peer".to_string(),
                position: Point::new(offset.x + 16.0, offset.y + 28.0),
                color: self.tokens.text_primary,
                size: 12.0.into(),
                ..canvas::Text::default()
            });
        }

        vec![frame.into_geometry()]
    }
}

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = column![
        text("Monitor Map & KVM").size(24),
        text(
            "Dock paired displays to any screen edge, define Cursor Portals, and assign jump keys."
        )
        .size(14)
        .color(tokens.text_muted),
    ]
    .spacing(4);

    let map_card = card(
        tokens,
        column![
            Canvas::new(MonitorCanvas { app, tokens })
                .width(Fill)
                .height(220),
            if let Some(peer) = app.active_peer() {
                let fp = peer.fingerprint;
                row![
                    text(format!("Dock {}:", peer.device_name)).size(13),
                    secondary_btn(
                        tokens,
                        "Left",
                        Some(Message::DockPeerEdge(fp, ScreenEdge::Left))
                    ),
                    secondary_btn(
                        tokens,
                        "Right",
                        Some(Message::DockPeerEdge(fp, ScreenEdge::Right))
                    ),
                    secondary_btn(
                        tokens,
                        "Top",
                        Some(Message::DockPeerEdge(fp, ScreenEdge::Top))
                    ),
                    secondary_btn(
                        tokens,
                        "Bottom",
                        Some(Message::DockPeerEdge(fp, ScreenEdge::Bottom))
                    ),
                ]
                .spacing(8)
            } else {
                row![
                    text("Pair a computer first to dock its display on the map.")
                        .size(13)
                        .color(tokens.text_muted)
                ]
            }
        ]
        .spacing(10),
    );

    let controls_card = card(
        tokens,
        column![
            row![
                checkbox(app.kvm_activity.is_paused())
                    .label("Pause KVM edge crossing")
                    .on_toggle(Message::ToggleKvmPaused),
                iced::widget::Space::new().width(Fill),
                badge(
                    tokens,
                    "Wayland XDG InputCapture + X11 XTest",
                    tokens.accent
                ),
            ],
            row![
                text("Portal Range (0.0..1.0):").size(13),
                text_input("0.0", &app.portal_min)
                    .on_input(Message::PortalMinChanged)
                    .width(70),
                text_input("1.0", &app.portal_max)
                    .on_input(Message::PortalMaxChanged)
                    .width(70),
                text("Jump Shortcut:").size(13),
                text_input("Ctrl+Alt+1", &app.jump_hotkey)
                    .on_input(Message::JumpHotkeyChanged)
                    .width(140),
            ]
            .spacing(8),
        ]
        .spacing(10),
    );

    column![header, map_card, controls_card].spacing(14).into()
}
