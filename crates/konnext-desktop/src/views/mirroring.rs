//! Remote screen `Mirroring` view with letterboxed `RGBA` stream display and a live
//! laser-pointer & pen `canvas` overlay (`iced 0.14`).

use iced::mouse;
use iced::widget::canvas::{self, Geometry, LineCap, LineJoin, Path, Stroke as CanvasStroke};
use iced::widget::{
    Space, button, canvas as canvas_widget, column, container, image, row, scrollable, stack, text,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Fill, Length, Point, Rectangle,
    Renderer, Size, Theme,
};
use konnext_core::i18n::{Locale, TextKey, t};
use konnext_core::screen_apps::{AnnotationBoard, MAX_PEN_WIDTH_PX, ReceivedFrame};
pub use konnext_proto::media::StreamPlaybackMode;
use konnext_proto::media::VideoCodec;
use konnext_proto::message::StylusSample;
use konnext_proto::screen::AnnotationAction;
use uuid::Uuid;

use crate::theme::ThemeTokens;

/// Named pen ink presets (`0xRRGGBBAA` + accessible text label so colour is never conveyed alone).
pub const PEN_COLORS: &[(u32, &str)] = &[
    (0xEF44_44FF, "Red"),
    (0xF59E_0BFF, "Amber"),
    (0x10B9_81FF, "Green"),
    (0x38BD_F8FF, "Sky"),
];

/// Selectable pen stroke widths in pixels (`1..=MAX_PEN_WIDTH_PX`).
pub const PEN_WIDTHS: &[u8] = &[2, 4, 8, 14];

const STAGE_HEIGHT: f32 = 380.0;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MirroringStatus {
    #[default]
    Empty,
    Connecting,
    Streaming,
    PermissionNeeded,
    Error(String),
}

impl MirroringStatus {
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Empty => "Idle",
            Self::Connecting => "Connecting…",
            Self::Streaming => "Live Stream",
            Self::PermissionNeeded => "Permission Required",
            Self::Error(_) => "Stream Error",
        }
    }

    const fn tint(&self, tokens: ThemeTokens) -> Color {
        match self {
            Self::Empty => tokens.text_muted,
            Self::Connecting => tokens.accent,
            Self::Streaming => tokens.success,
            Self::PermissionNeeded => tokens.warning,
            Self::Error(_) => tokens.danger,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotationTool {
    #[default]
    Pointer,
    Laser,
    Pen,
}

impl AnnotationTool {
    pub const ALL: &[Self] = &[Self::Pointer, Self::Laser, Self::Pen];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pointer => "Pointer",
            Self::Laser => "Laser",
            Self::Pen => "Pen",
        }
    }
}

/// Decoded remote frame converted to an `iced::widget::image::Handle`.
#[derive(Debug, Clone)]
pub struct FrameSlot {
    pub handle: image::Handle,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
}

const PLAYBACK_MODES: [StreamPlaybackMode; 3] = [
    StreamPlaybackMode::Fastest,
    StreamPlaybackMode::Smooth,
    StreamPlaybackMode::Steady,
];

#[must_use]
pub const fn playback_mode_fps(mode: StreamPlaybackMode) -> u8 {
    match mode {
        StreamPlaybackMode::Fastest => 60,
        StreamPlaybackMode::Smooth => 30,
        StreamPlaybackMode::Steady => 15,
    }
}

#[must_use]
pub const fn playback_mode_label(mode: StreamPlaybackMode, locale: Locale) -> &'static str {
    match mode {
        StreamPlaybackMode::Fastest => t(locale, TextKey::ModeFastest),
        StreamPlaybackMode::Smooth => t(locale, TextKey::ModeSmooth),
        StreamPlaybackMode::Steady => t(locale, TextKey::ModeSteady),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MirroringMsg {
    StartRequested,
    StopRequested,
    SelectTool(AnnotationTool),
    SelectColor(u32),
    SelectWidth(u8),
    ClearAnnotations,
    CanvasPress(f32, f32),
    CanvasMove {
        norm: Option<(f32, f32)>,
        clamped: Option<(f32, f32)>,
    },
    CanvasRelease,
    RemoteAnnotation(AnnotationAction),
    SelectCodec(VideoCodec),
    SelectPlaybackMode(StreamPlaybackMode),
    PopOutWindow,
    DockBackInWindow,
    ToggleStylusEraser(bool),
    ToggleStylusBarrel(bool),
    StylusInput(StylusSample),
}

#[derive(Debug, Clone, PartialEq)]
pub enum MirroringAction {
    StartStream,
    StopStream,
    SendAnnotation(AnnotationAction),
    ChangeQuality {
        codec: VideoCodec,
        playback_mode: StreamPlaybackMode,
    },
    OpenPopOutWindow,
    ClosePopOutWindow,
    SendStylus(StylusSample),
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone)]
pub struct MirroringState {
    pub status: MirroringStatus,
    pub stream_id: Option<Uuid>,
    pub peer_name: Option<String>,
    pub frame: Option<FrameSlot>,
    pub board: AnnotationBoard,
    pub tool: AnnotationTool,
    pub pen_color_rgba: u32,
    pub pen_width_px: u8,
    pub codec: VideoCodec,
    pub playback_mode: StreamPlaybackMode,
    pub popped_out: bool,
    pub stylus_enabled: bool,
    pub stylus_eraser: bool,
    pub stylus_barrel: bool,
    pub last_stylus: Option<StylusSample>,
    pub locale: Locale,
    next_stroke_id: u32,
    active_stroke_id: Option<u32>,
}

impl Default for MirroringState {
    fn default() -> Self {
        Self {
            status: MirroringStatus::Empty,
            stream_id: None,
            peer_name: None,
            frame: None,
            board: AnnotationBoard::new(),
            tool: AnnotationTool::Pointer,
            pen_color_rgba: PEN_COLORS[0].0,
            pen_width_px: PEN_WIDTHS[1],
            codec: VideoCodec::RawRgba8,
            playback_mode: StreamPlaybackMode::Smooth,
            popped_out: false,
            stylus_enabled: true,
            stylus_eraser: false,
            stylus_barrel: false,
            last_stylus: None,
            locale: Locale::En,
            next_stroke_id: 1,
            active_stroke_id: None,
        }
    }
}

impl MirroringState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_frame(&mut self, frame: &ReceivedFrame) {
        self.stream_id = Some(frame.stream_id);
        self.set_rgba_frame(frame.width, frame.height, frame.seq, frame.rgba.clone());
    }

    pub fn set_rgba_frame(&mut self, width: u32, height: u32, seq: u64, rgba: Vec<u8>) {
        let expected = usize::try_from(width)
            .ok()
            .and_then(|w| w.checked_mul(usize::try_from(height).ok()?))
            .and_then(|px| px.checked_mul(4));
        if width == 0 || height == 0 || expected != Some(rgba.len()) {
            self.status =
                MirroringStatus::Error("Received malformed RGBA frame buffer.".to_owned());
            return;
        }
        self.frame = Some(FrameSlot {
            handle: image::Handle::from_rgba(width, height, rgba),
            width,
            height,
            seq,
        });
        self.status = MirroringStatus::Streaming;
    }

    fn alloc_stroke_id(&mut self) -> u32 {
        let id = self.next_stroke_id;
        self.next_stroke_id = self.next_stroke_id.wrapping_add(1).max(1);
        id
    }

    pub fn update(&mut self, msg: MirroringMsg) -> Option<MirroringAction> {
        match msg {
            MirroringMsg::StartRequested => {
                self.status = MirroringStatus::Connecting;
                Some(MirroringAction::StartStream)
            }
            MirroringMsg::StopRequested => {
                self.status = MirroringStatus::Empty;
                self.frame = None;
                self.active_stroke_id = None;
                let _ = self.board.apply(&AnnotationAction::Clear);
                let _ = self.board.apply(&AnnotationAction::Laser {
                    x_norm: 0.0,
                    y_norm: 0.0,
                    active: false,
                });
                Some(MirroringAction::StopStream)
            }
            MirroringMsg::SelectTool(next) => self.switch_tool(next),
            MirroringMsg::SelectColor(rgba) => {
                self.pen_color_rgba = rgba;
                None
            }
            MirroringMsg::SelectWidth(w) => {
                self.pen_width_px = w.clamp(1, MAX_PEN_WIDTH_PX);
                None
            }
            MirroringMsg::ClearAnnotations => {
                self.active_stroke_id = None;
                let act = AnnotationAction::Clear;
                let _ = self.board.apply(&act);
                Some(MirroringAction::SendAnnotation(act))
            }
            MirroringMsg::CanvasPress(x_norm, y_norm) => self.on_canvas_press(x_norm, y_norm),
            MirroringMsg::CanvasMove { norm, clamped } => self.on_canvas_move(norm, clamped),
            MirroringMsg::CanvasRelease => {
                let stroke_id = self.active_stroke_id.take()?;
                let act = AnnotationAction::StrokeEnd { stroke_id };
                self.board.apply(&act).ok()?;
                Some(MirroringAction::SendAnnotation(act))
            }
            MirroringMsg::RemoteAnnotation(act) => {
                let _ = self.board.apply(&act);
                None
            }
            MirroringMsg::SelectCodec(codec) => {
                self.codec = codec;
                Some(MirroringAction::ChangeQuality {
                    codec: self.codec,
                    playback_mode: self.playback_mode,
                })
            }
            MirroringMsg::SelectPlaybackMode(mode) => {
                self.playback_mode = mode;
                Some(MirroringAction::ChangeQuality {
                    codec: self.codec,
                    playback_mode: self.playback_mode,
                })
            }
            MirroringMsg::PopOutWindow => {
                self.popped_out = true;
                Some(MirroringAction::OpenPopOutWindow)
            }
            MirroringMsg::DockBackInWindow => {
                self.popped_out = false;
                Some(MirroringAction::ClosePopOutWindow)
            }
            MirroringMsg::ToggleStylusEraser(on) => {
                self.stylus_eraser = on;
                None
            }
            MirroringMsg::ToggleStylusBarrel(on) => {
                self.stylus_barrel = on;
                None
            }
            MirroringMsg::StylusInput(sample) => {
                self.last_stylus = Some(sample);
                self.stylus_eraser = sample.eraser;
                self.stylus_barrel = sample.barrel_button;
                Some(MirroringAction::SendStylus(sample))
            }
        }
    }

    fn switch_tool(&mut self, next: AnnotationTool) -> Option<MirroringAction> {
        if let Some(stroke_id) = self.active_stroke_id.take() {
            self.tool = next;
            let end = AnnotationAction::StrokeEnd { stroke_id };
            let _ = self.board.apply(&end);
            return Some(MirroringAction::SendAnnotation(end));
        }
        if self.tool == AnnotationTool::Laser
            && next != AnnotationTool::Laser
            && self.board.laser().is_some()
        {
            self.tool = next;
            let off = AnnotationAction::Laser {
                x_norm: 0.0,
                y_norm: 0.0,
                active: false,
            };
            let _ = self.board.apply(&off);
            return Some(MirroringAction::SendAnnotation(off));
        }
        self.tool = next;
        None
    }

    fn on_canvas_press(&mut self, x_norm: f32, y_norm: f32) -> Option<MirroringAction> {
        if self.status != MirroringStatus::Streaming || self.frame.is_none() {
            return None;
        }
        match self.tool {
            AnnotationTool::Pointer => None,
            AnnotationTool::Laser => {
                let act = AnnotationAction::Laser {
                    x_norm,
                    y_norm,
                    active: true,
                };
                self.board.apply(&act).ok()?;
                Some(MirroringAction::SendAnnotation(act))
            }
            AnnotationTool::Pen => {
                let stroke_id = self.alloc_stroke_id();
                let act = AnnotationAction::StrokeStart {
                    stroke_id,
                    x_norm,
                    y_norm,
                    color_rgba: self.pen_color_rgba,
                    width_px: self.pen_width_px,
                };
                self.board.apply(&act).ok()?;
                self.active_stroke_id = Some(stroke_id);
                Some(MirroringAction::SendAnnotation(act))
            }
        }
    }

    fn on_canvas_move(
        &mut self,
        norm: Option<(f32, f32)>,
        clamped: Option<(f32, f32)>,
    ) -> Option<MirroringAction> {
        if self.status != MirroringStatus::Streaming || self.frame.is_none() {
            return None;
        }
        match self.tool {
            AnnotationTool::Pointer => None,
            AnnotationTool::Laser => {
                if let Some((x_norm, y_norm)) = norm {
                    let act = AnnotationAction::Laser {
                        x_norm,
                        y_norm,
                        active: true,
                    };
                    self.board.apply(&act).ok()?;
                    Some(MirroringAction::SendAnnotation(act))
                } else if self.board.laser().is_some() {
                    let off = AnnotationAction::Laser {
                        x_norm: 0.0,
                        y_norm: 0.0,
                        active: false,
                    };
                    self.board.apply(&off).ok()?;
                    Some(MirroringAction::SendAnnotation(off))
                } else {
                    None
                }
            }
            AnnotationTool::Pen => {
                let stroke_id = self.active_stroke_id?;
                let (x_norm, y_norm) = norm.or(clamped)?;
                let act = AnnotationAction::StrokePoint {
                    stroke_id,
                    x_norm,
                    y_norm,
                };
                self.board.apply(&act).ok()?;
                Some(MirroringAction::SendAnnotation(act))
            }
        }
    }

    #[must_use]
    pub fn view(&self, tokens: ThemeTokens) -> Element<'_, MirroringMsg> {
        let header = view_header(self, tokens);
        let banner = view_status_banner(self, tokens);
        let stage = view_stage(self, tokens);
        let toolbar = view_toolbar(self, tokens);

        scrollable(
            column![header, banner, stage, toolbar]
                .spacing(14)
                .padding([0, 12]),
        )
        .height(Fill)
        .into()
    }
}

/// Computes the aspect-preserved (`ContentFit::Contain`) rectangle inside `bounds_size`.
#[must_use]
pub fn letterbox_rect(bounds_size: Size, image_width: u32, image_height: u32) -> Option<Rectangle> {
    if image_width == 0
        || image_height == 0
        || !bounds_size.width.is_finite()
        || !bounds_size.height.is_finite()
        || bounds_size.width <= 0.0
        || bounds_size.height <= 0.0
    {
        return None;
    }
    let iw = u32_to_f32(image_width);
    let ih = u32_to_f32(image_height);
    let scale = (bounds_size.width / iw).min(bounds_size.height / ih);
    let width = iw * scale;
    let height = ih * scale;
    let x = (bounds_size.width - width) * 0.5;
    let y = (bounds_size.height - height) * 0.5;
    Some(Rectangle::new(Point::new(x, y), Size::new(width, height)))
}

/// Maps a canvas-local point inside `displayed` to normalised `(0..=1, 0..=1)` coordinates,
/// returning `None` when the point lies in the letterbox/pillarbox bars outside `displayed`.
#[must_use]
pub fn canvas_to_norm(local_pos: Point, displayed: Rectangle) -> Option<(f32, f32)> {
    if displayed.width <= 0.0 || displayed.height <= 0.0 || !displayed.contains(local_pos) {
        return None;
    }
    let x_norm = ((local_pos.x - displayed.x) / displayed.width).clamp(0.0, 1.0);
    let y_norm = ((local_pos.y - displayed.y) / displayed.height).clamp(0.0, 1.0);
    (x_norm.is_finite() && y_norm.is_finite()).then_some((x_norm, y_norm))
}

/// Clamps a canvas-local drag point to the displayed image rectangle so ongoing pen strokes stay smooth.
#[must_use]
pub fn canvas_to_norm_clamped(local_pos: Point, displayed: Rectangle) -> Option<(f32, f32)> {
    if displayed.width <= 0.0
        || displayed.height <= 0.0
        || !local_pos.x.is_finite()
        || !local_pos.y.is_finite()
    {
        return None;
    }
    let x_norm = ((local_pos.x - displayed.x) / displayed.width).clamp(0.0, 1.0);
    let y_norm = ((local_pos.y - displayed.y) / displayed.height).clamp(0.0, 1.0);
    Some((x_norm, y_norm))
}

/// Maps normalised `(0..=1, 0..=1)` image coordinates into canvas-local coordinates.
#[must_use]
pub fn norm_to_canvas(x_norm: f32, y_norm: f32, displayed: Rectangle) -> Point {
    Point::new(
        displayed.x + x_norm.clamp(0.0, 1.0) * displayed.width,
        displayed.y + y_norm.clamp(0.0, 1.0) * displayed.height,
    )
}

fn u32_to_f32(v: u32) -> f32 {
    let [b3, b2, b1, b0] = v.to_be_bytes();
    f32::from(u16::from_be_bytes([b3, b2])) * 65_536.0 + f32::from(u16::from_be_bytes([b1, b0]))
}

fn rgba_to_color(rgba: u32) -> Color {
    let [r, g, b, a] = rgba.to_be_bytes();
    Color {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    }
}

#[derive(Default)]
struct OverlayCursorState {
    was_inside: bool,
}

struct AnnotationOverlay<'a> {
    board: &'a AnnotationBoard,
    tool: AnnotationTool,
    image_size: (u32, u32),
    tokens: ThemeTokens,
    drawing_stroke: bool,
}

impl canvas::Program<MirroringMsg> for AnnotationOverlay<'_> {
    type State = OverlayCursorState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<MirroringMsg>> {
        let displayed = letterbox_rect(bounds.size(), self.image_size.0, self.image_size.1)?;
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let pos = cursor.position_in(bounds)?;
                let (x_norm, y_norm) = canvas_to_norm(pos, displayed)?;
                state.was_inside = true;
                Some(canvas::Action::publish(MirroringMsg::CanvasPress(
                    x_norm, y_norm,
                )))
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if self.drawing_stroke =>
            {
                Some(canvas::Action::publish(MirroringMsg::CanvasRelease))
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    let norm = canvas_to_norm(pos, displayed);
                    let clamped = canvas_to_norm_clamped(pos, displayed);
                    let relevant = norm.is_some() || state.was_inside || self.drawing_stroke;
                    state.was_inside = norm.is_some();
                    relevant.then(|| {
                        canvas::Action::publish(MirroringMsg::CanvasMove { norm, clamped })
                    })
                } else if state.was_inside {
                    state.was_inside = false;
                    Some(canvas::Action::publish(MirroringMsg::CanvasMove {
                        norm: None,
                        clamped: None,
                    }))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let Some(displayed) = letterbox_rect(bounds.size(), self.image_size.0, self.image_size.1)
        else {
            return Vec::new();
        };
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let border_path = Path::rectangle(displayed.position(), displayed.size());
        frame.stroke(
            &border_path,
            CanvasStroke::default()
                .with_width(1.0)
                .with_color(self.tokens.border_color),
        );

        for stroke in self.board.strokes() {
            draw_pen_stroke(&mut frame, stroke, displayed);
        }
        if let Some((lx, ly)) = self.board.laser() {
            draw_laser_dot(&mut frame, norm_to_canvas(lx, ly, displayed));
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.tool == AnnotationTool::Pointer {
            return mouse::Interaction::default();
        }
        let inside = letterbox_rect(bounds.size(), self.image_size.0, self.image_size.1)
            .and_then(|rect| {
                cursor
                    .position_in(bounds)
                    .and_then(|p| canvas_to_norm(p, rect))
            })
            .is_some();
        if inside {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

fn draw_pen_stroke(
    frame: &mut canvas::Frame,
    stroke: &konnext_core::screen_apps::Stroke,
    displayed: Rectangle,
) {
    let color = rgba_to_color(stroke.color_rgba);
    let width = f32::from(stroke.width_px.max(1));
    match stroke.points.as_slice() {
        [] => {}
        [(x, y)] => {
            let p = norm_to_canvas(*x, *y, displayed);
            frame.fill(&Path::circle(p, (width * 0.5).max(1.5)), color);
        }
        [(x0, y0), rest @ ..] => {
            let path = Path::new(|builder| {
                builder.move_to(norm_to_canvas(*x0, *y0, displayed));
                for &(x, y) in rest {
                    builder.line_to(norm_to_canvas(x, y, displayed));
                }
            });
            frame.stroke(
                &path,
                CanvasStroke::default()
                    .with_width(width)
                    .with_color(color)
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round),
            );
        }
    }
}

fn draw_laser_dot(frame: &mut canvas::Frame, center: Point) {
    frame.fill(
        &Path::circle(center, 18.0),
        Color {
            r: 1.0,
            g: 0.18,
            b: 0.18,
            a: 0.22,
        },
    );
    frame.fill(
        &Path::circle(center, 10.0),
        Color {
            r: 1.0,
            g: 0.22,
            b: 0.22,
            a: 0.45,
        },
    );
    frame.fill(
        &Path::circle(center, 5.0),
        Color {
            r: 1.0,
            g: 0.12,
            b: 0.12,
            a: 0.98,
        },
    );
    frame.fill(&Path::circle(center, 2.0), Color::WHITE);
}

fn view_header(state: &MirroringState, tokens: ThemeTokens) -> Element<'static, MirroringMsg> {
    let locale = state.locale;
    let peer = state
        .peer_name
        .as_deref()
        .map_or_else(|| "Active Peer".to_owned(), str::to_owned);
    let popout_btn = if state.popped_out {
        secondary_btn(
            tokens,
            t(locale, TextKey::DockBackWindow),
            Some(MirroringMsg::DockBackInWindow),
        )
    } else {
        secondary_btn(
            tokens,
            t(locale, TextKey::PopOutWindow),
            Some(MirroringMsg::PopOutWindow),
        )
    };
    row![
        column![
            text(t(locale, TextKey::NavMirroring)).size(24),
            text(format!("{} ({peer})", t(locale, TextKey::SubMirroring)))
                .size(13)
                .color(tokens.text_muted),
        ]
        .spacing(4)
        .width(Fill),
        popout_btn,
        badge(tokens, state.status.label(), state.status.tint(tokens)),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn view_status_banner(
    state: &MirroringState,
    tokens: ThemeTokens,
) -> Element<'static, MirroringMsg> {
    let (summary, action_btn) = match &state.status {
        MirroringStatus::Empty => (
            "No live screen stream yet. Start mirroring to view your connected peer's display."
                .to_owned(),
            primary_btn(tokens, "Start Mirroring", Some(MirroringMsg::StartRequested)),
        ),
        MirroringStatus::Connecting => (
            "Negotiating encrypted QUIC screen stream with peer…".to_owned(),
            secondary_btn(tokens, "Cancel", Some(MirroringMsg::StopRequested)),
        ),
        MirroringStatus::Streaming => {
            let meta = state.frame.as_ref().map_or_else(
                || "Connected — awaiting first keyframe…".to_owned(),
                |f| format!("Receiving {} × {} · frame #{}", f.width, f.height, f.seq),
            );
            (
                meta,
                secondary_btn(tokens, "Stop Mirroring", Some(MirroringMsg::StopRequested)),
            )
        }
        MirroringStatus::PermissionNeeded => (
            "Screen capture permission is required on the remote device (grant XDG ScreenCast portal or OS Screen Recording access, then retry)."
                .to_owned(),
            primary_btn(tokens, "Retry Mirroring", Some(MirroringMsg::StartRequested)),
        ),
        MirroringStatus::Error(err) => (
            format!("Mirroring interrupted: {err}"),
            primary_btn(tokens, "Retry Mirroring", Some(MirroringMsg::StartRequested)),
        ),
    };

    card(
        tokens,
        row![
            badge(tokens, state.status.label(), state.status.tint(tokens)),
            text(summary).size(13).width(Fill),
            action_btn,
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
}

fn view_stage(state: &MirroringState, tokens: ThemeTokens) -> Element<'_, MirroringMsg> {
    if state.status == MirroringStatus::Streaming
        && let Some(frame) = &state.frame
    {
        let img_layer = image(frame.handle.clone())
            .width(Fill)
            .height(Fill)
            .content_fit(ContentFit::Contain);
        let overlay = canvas_widget(AnnotationOverlay {
            board: &state.board,
            tool: state.tool,
            image_size: (frame.width, frame.height),
            tokens,
            drawing_stroke: state.active_stroke_id.is_some(),
        })
        .width(Fill)
        .height(Fill);

        return container(stack![img_layer, overlay].width(Fill).height(Fill))
            .width(Fill)
            .height(Length::Fixed(STAGE_HEIGHT))
            .style(move |_| stage_box_style(tokens))
            .into();
    }

    let (heading, detail) = match &state.status {
        MirroringStatus::Empty => (
            "Ready to mirror a peer's screen",
            "Click Start Mirroring above to open a BLAKE3-verified live display feed.",
        ),
        MirroringStatus::Connecting => (
            "Connecting to remote display…",
            "Waiting for the remote peer to approve and start sending video frames.",
        ),
        MirroringStatus::Streaming => (
            "Stream open — waiting for first frame…",
            "The annotation canvas activates automatically once the first frame arrives.",
        ),
        MirroringStatus::PermissionNeeded => (
            "Screen capture consent needed",
            "Accept the system screen-sharing prompt on the remote desk, then click Retry Mirroring.",
        ),
        MirroringStatus::Error(_) => (
            "Stream unavailable",
            "Check that your peer is online and screen sharing is permitted, then retry.",
        ),
    };

    container(
        column![
            text(heading).size(16),
            text(detail).size(13).color(tokens.text_muted),
        ]
        .spacing(6)
        .align_x(Alignment::Center),
    )
    .width(Fill)
    .height(Length::Fixed(STAGE_HEIGHT))
    .center_x(Fill)
    .center_y(Fill)
    .style(move |_| tokens.card_style())
    .into()
}

fn view_toolbar(state: &MirroringState, tokens: ThemeTokens) -> Element<'static, MirroringMsg> {
    let streaming = state.status == MirroringStatus::Streaming && state.frame.is_some();

    let tool_buttons: Vec<Element<'static, MirroringMsg>> = AnnotationTool::ALL
        .iter()
        .copied()
        .map(|tool| {
            toggle_btn(
                tokens,
                tool.label(),
                state.tool == tool,
                streaming.then_some(MirroringMsg::SelectTool(tool)),
            )
        })
        .collect();

    let swatches: Vec<Element<'static, MirroringMsg>> = PEN_COLORS
        .iter()
        .map(|&(rgba, name)| {
            swatch_btn(
                tokens,
                rgba,
                name,
                state.pen_color_rgba == rgba,
                streaming.then_some(MirroringMsg::SelectColor(rgba)),
            )
        })
        .collect();

    let widths: Vec<Element<'static, MirroringMsg>> = PEN_WIDTHS
        .iter()
        .copied()
        .map(|w| {
            toggle_btn(
                tokens,
                format!("{w}px"),
                state.pen_width_px == w,
                streaming.then_some(MirroringMsg::SelectWidth(w)),
            )
        })
        .collect();

    let can_clear = streaming && !state.board.strokes().is_empty();
    let can_stop = matches!(
        state.status,
        MirroringStatus::Connecting | MirroringStatus::Streaming
    );

    card(
        tokens,
        column![
            row![
                text("Tool").size(13).color(tokens.text_muted),
                row(tool_buttons).spacing(6),
                Space::new().width(Fill),
                secondary_btn(
                    tokens,
                    "Clear Ink",
                    can_clear.then_some(MirroringMsg::ClearAnnotations),
                ),
                secondary_btn(
                    tokens,
                    "Stop",
                    can_stop.then_some(MirroringMsg::StopRequested),
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            row![
                text("Ink Colour").size(13).color(tokens.text_muted),
                row(swatches).spacing(6),
                Space::new().width(12),
                text("Width").size(13).color(tokens.text_muted),
                row(widths).spacing(6),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            view_quality_row(state, tokens),
            view_stylus_row(state, tokens),
        ]
        .spacing(10),
    )
}

fn view_quality_row(state: &MirroringState, tokens: ThemeTokens) -> Element<'static, MirroringMsg> {
    row![
        text(t(state.locale, TextKey::VideoCodecLabel))
            .size(13)
            .color(tokens.text_muted),
        row([
            (VideoCodec::RawRgba8, "Raw RGBA8"),
            (VideoCodec::H264, "H.264"),
            (VideoCodec::Hevc, "H.265"),
        ]
        .into_iter()
        .map(|(codec, lbl)| {
            toggle_btn(
                tokens,
                lbl,
                state.codec == codec,
                Some(MirroringMsg::SelectCodec(codec)),
            )
        })
        .collect::<Vec<_>>())
        .spacing(6),
        Space::new().width(12),
        text(t(state.locale, TextKey::PlaybackModeLabel))
            .size(13)
            .color(tokens.text_muted),
        row(PLAYBACK_MODES
            .into_iter()
            .map(|mode| {
                toggle_btn(
                    tokens,
                    playback_mode_label(mode, state.locale),
                    state.playback_mode == mode,
                    Some(MirroringMsg::SelectPlaybackMode(mode)),
                )
            })
            .collect::<Vec<_>>())
        .spacing(6),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn view_stylus_row(state: &MirroringState, tokens: ThemeTokens) -> Element<'static, MirroringMsg> {
    row![
        text(t(state.locale, TextKey::StylusSection))
            .size(13)
            .color(tokens.text_muted),
        badge(
            tokens,
            state.last_stylus.map_or_else(
                || "Pressure / Tilt ready".to_string(),
                |s| format!(
                    "p={:.2} tilt=({:.2},{:.2}) {}",
                    s.pressure,
                    s.tilt_x,
                    s.tilt_y,
                    if s.eraser { "Eraser" } else { "Tip" }
                )
            ),
            tokens.accent,
        ),
        toggle_btn(
            tokens,
            "Eraser",
            state.stylus_eraser,
            Some(MirroringMsg::ToggleStylusEraser(!state.stylus_eraser)),
        ),
        toggle_btn(
            tokens,
            "Barrel",
            state.stylus_barrel,
            Some(MirroringMsg::ToggleStylusBarrel(!state.stylus_barrel)),
        ),
        secondary_btn(
            tokens,
            t(state.locale, TextKey::StylusTestStroke),
            Some(MirroringMsg::StylusInput(StylusSample {
                x_norm: 0.5,
                y_norm: 0.5,
                pressure: 0.75,
                tilt_x: 0.15,
                tilt_y: -0.1,
                barrel_button: state.stylus_barrel,
                eraser: state.stylus_eraser,
                tip_down: true,
            })),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn stage_box_style(tokens: ThemeTokens) -> container::Style {
    container::Style {
        background: Some(Background::Color(tokens.window_bg)),
        border: Border {
            color: tokens.border_color,
            width: tokens.metrics.border_width,
            radius: tokens.metrics.card_radius.into(),
        },
        ..Default::default()
    }
}

fn card<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, MirroringMsg>>,
) -> Element<'a, MirroringMsg> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

fn badge(
    tokens: ThemeTokens,
    label: impl Into<String>,
    tint: Color,
) -> Element<'static, MirroringMsg> {
    container(text(label.into()).size(11).color(tint))
        .padding([3, 9])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

fn primary_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    on_press: Option<MirroringMsg>,
) -> Element<'static, MirroringMsg> {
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
    on_press: Option<MirroringMsg>,
) -> Element<'static, MirroringMsg> {
    let mut b = button(text(label.into()).size(13))
        .padding([8, 14])
        .style(move |_, status| tokens.secondary_button_style(status));
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}

fn toggle_btn(
    tokens: ThemeTokens,
    label: impl Into<String>,
    selected: bool,
    on_press: Option<MirroringMsg>,
) -> Element<'static, MirroringMsg> {
    if selected {
        primary_btn(tokens, label, on_press)
    } else {
        secondary_btn(tokens, label, on_press)
    }
}

fn swatch_btn(
    tokens: ThemeTokens,
    rgba: u32,
    name: &'static str,
    selected: bool,
    on_press: Option<MirroringMsg>,
) -> Element<'static, MirroringMsg> {
    let chip_color = rgba_to_color(rgba);
    let chip =
        container(Space::new().width(12).height(12)).style(move |_: &Theme| container::Style {
            background: Some(Background::Color(chip_color)),
            border: Border {
                color: tokens.border_color,
                width: 1.0,
                radius: 3.0.into(),
            },
            ..Default::default()
        });
    let label = if selected {
        format!("{name} ✓")
    } else {
        name.to_owned()
    };
    let mut b = button(
        row![chip, text(label).size(13)]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .style(move |_, status| {
        if selected {
            tokens.primary_button_style(status)
        } else {
            tokens.secondary_button_style(status)
        }
    });
    if let Some(msg) = on_press {
        b = b.on_press(msg);
    }
    b.into()
}
