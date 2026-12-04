use iced::mouse;
use iced::widget::canvas::{self, Canvas, Geometry, Path, Stroke};
use iced::widget::{column, pick_list, row, scrollable, text, text_input, toggler};
use iced::{Element, Fill, Point, Rectangle, Renderer, Size, Theme};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_core::modmap::{EdgeDragKey, EdgeGateModifier};
use konnext_proto::desktop_deep::{PortalReturnMode, TrackpadGesture};
use konnext_proto::message::ScreenEdge;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{badge, card, page_header, secondary_btn, section_card, settings_row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PortalModeChoice(PortalReturnMode, Locale);

impl std::fmt::Display for PortalModeChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = match self.0 {
            PortalReturnMode::GoingThere => TextKey::PortalGoingThere,
            PortalReturnMode::ComingBack => TextKey::PortalComingBack,
            PortalReturnMode::Both => TextKey::PortalBoth,
        };
        f.write_str(t(self.1, key))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WheelScaleOption(u16);

impl std::fmt::Display for WheelScaleOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}%", self.0)
    }
}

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
        let local_size = Size::new(150.0, 90.0);
        let local_tl = Point::new(
            center.x - local_size.width / 2.0,
            center.y - local_size.height / 2.0,
        );
        let local_rect = Path::rectangle(local_tl, local_size);
        frame.fill(&local_rect, self.tokens.accent);
        let res_label = self.app.local_monitors.first().map_or_else(
            || "1920x1080".to_string(),
            |m| format!("{}x{}", m.width, m.height),
        );
        frame.fill_text(canvas::Text {
            content: format!("This Desk\n{res_label}"),
            position: Point::new(center.x - 36.0, center.y - 16.0),
            color: self.tokens.primary_btn_text,
            size: 12.0.into(),
            ..canvas::Text::default()
        });

        for placement in &self.app.placements {
            let offset = match placement.edge {
                ScreenEdge::Left => Point::new(local_tl.x - 134.0, local_tl.y + 8.0),
                ScreenEdge::Right => {
                    Point::new(local_tl.x + local_size.width + 12.0, local_tl.y + 8.0)
                }
                ScreenEdge::Top => Point::new(local_tl.x + 15.0, local_tl.y - 84.0),
                ScreenEdge::Bottom => {
                    Point::new(local_tl.x + 15.0, local_tl.y + local_size.height + 12.0)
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
    let locale = app.locale();
    let header = page_header(
        tokens,
        t(locale, TextKey::NavMouse),
        t(locale, TextKey::SubMouse),
    );

    scrollable(
        column![
            header,
            view_map_card(app, tokens),
            view_settings_card(app, tokens),
            view_deep_pointer_card(app, tokens),
        ]
        .spacing(14),
    )
    .height(Fill)
    .into()
}

fn view_map_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    card(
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
                    iced::widget::Space::new().width(Fill),
                    badge(
                        tokens,
                        "Wayland XDG InputCapture + X11 XTest",
                        tokens.accent
                    ),
                ]
                .spacing(8)
            } else {
                row![
                    text("Pair a computer first to dock its display on the monitor map.")
                        .size(13)
                        .color(tokens.text_muted)
                ]
            }
        ]
        .spacing(10),
    )
}

fn view_settings_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let wheel_options = vec![
        WheelScaleOption(50),
        WheelScaleOption(75),
        WheelScaleOption(100),
        WheelScaleOption(125),
        WheelScaleOption(150),
        WheelScaleOption(200),
    ];

    section_card(
        tokens,
        Some("Edge Crossing & Pointer"),
        vec![
            settings_row(
                tokens,
                "Pause edge crossing",
                "Temporarily stop pointer handoff at screen edges without disconnecting peers.",
                toggler(app.kvm_activity.is_paused()).on_toggle(Message::ToggleKvmPaused),
            ),
            settings_row(
                tokens,
                "Held-modifier edge gate",
                "Require holding a modifier key while pushing an edge to prevent accidental crosses.",
                pick_list(
                    EdgeGateModifier::ALL.as_slice(),
                    Some(app.config.mouse.edge_gate),
                    Message::EdgeGateChanged,
                ),
            ),
            settings_row(
                tokens,
                "Lock cursor to current display",
                "Keep mouse focus pinned to the current computer for games or fullscreen work.",
                toggler(app.config.mouse.lock_cursor).on_toggle(Message::ToggleLockCursor),
            ),
            settings_row(
                tokens,
                "Scroll wheel speed",
                "Scale scroll deltas sent to remote desks.",
                pick_list(
                    wheel_options,
                    Some(WheelScaleOption(app.config.mouse.wheel_scale_percent)),
                    |opt| Message::WheelScaleChanged(opt.0),
                ),
            ),
            settings_row(
                tokens,
                "Cursor portal range (0.0 – 1.0)",
                "Restrict crossing to a vertical or horizontal fraction along the docked bezel.",
                row![
                    text_input("0.00", &app.portal_min)
                        .on_input(Message::PortalMinChanged)
                        .width(72),
                    text_input("1.00", &app.portal_max)
                        .on_input(Message::PortalMaxChanged)
                        .width(72),
                ]
                .spacing(8),
            ),
            settings_row(
                tokens,
                t(app.locale(), TextKey::PortalReturnModeLabel),
                "Control whether cursor portals restrict outgoing crossings, returns, or both.",
                pick_list(
                    vec![
                        PortalModeChoice(PortalReturnMode::GoingThere, app.locale()),
                        PortalModeChoice(PortalReturnMode::ComingBack, app.locale()),
                        PortalModeChoice(PortalReturnMode::Both, app.locale()),
                    ],
                    Some(PortalModeChoice(
                        app.config.mouse.portal_return_mode,
                        app.locale(),
                    )),
                    |choice| Message::PortalReturnModeChanged(choice.0),
                ),
            ),
            settings_row(
                tokens,
                t(app.locale(), TextKey::ReturnThroughAnyPortal),
                "Allow returning to this computer through any configured peer portal.",
                toggler(app.config.mouse.return_through_any_portal)
                    .on_toggle(Message::ToggleReturnThroughAnyPortal),
            ),
        ],
    )
}

fn view_deep_pointer_card(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let locale = app.locale();
    let has_connected = app
        .active_peer()
        .is_some_and(|p| app.connected.contains(&p.fingerprint));

    section_card(
        tokens,
        Some(t(locale, TextKey::EdgeDragSection)),
        vec![
            settings_row(
                tokens,
                t(locale, TextKey::ShakeToFindPointer),
                "Shake mouse rapidly to briefly spotlight the active cursor location.",
                row![
                    toggler(app.config.mouse.shake_to_find_pointer)
                        .on_toggle(Message::ToggleShakeFindPointer),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::TriggerFindPointer),
                        Some(Message::TriggerShakeFindPointerTest),
                    ),
                ]
                .spacing(8),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::EdgeDragModifierLabel),
                "Hold RightCtrl or RightCmd while dragging across a screen edge.",
                pick_list(
                    EdgeDragKey::ALL.as_slice(),
                    Some(app.config.mouse.edge_drag_key),
                    Message::EdgeDragKeyChanged,
                ),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::EdgeDragFilesLabel),
                "Transfer dragged files immediately across screen edges.",
                toggler(app.config.mouse.edge_drag_files).on_toggle(Message::ToggleEdgeDragFiles),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::EdgeDragWindowsLabel),
                "Carry dragged windows across edges onto adjacent monitors.",
                toggler(app.config.mouse.edge_drag_windows)
                    .on_toggle(Message::ToggleEdgeDragWindows),
            ),
            settings_row(
                tokens,
                t(locale, TextKey::TrackpadGesturesToggle),
                t(locale, TextKey::TrackpadGesturesSection),
                row![
                    toggler(app.config.mouse.trackpad_gestures_enabled)
                        .on_toggle(Message::ToggleTrackpadGestures),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::GestureSwipeLeft),
                        has_connected.then_some(Message::SendTrackpadGestureTest(
                            TrackpadGesture::SwipeLeft
                        )),
                    ),
                    secondary_btn(
                        tokens,
                        t(locale, TextKey::GestureShowDesktop),
                        has_connected.then_some(Message::SendTrackpadGestureTest(
                            TrackpadGesture::ShowDesktop
                        )),
                    ),
                ]
                .spacing(6),
            ),
        ],
    )
}
