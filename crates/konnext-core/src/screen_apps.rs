//! Screen mirroring, laser/pen annotation, virtual displays and "Apps" window sharing.
//!
//! * Host side ([`ScreenHost`]): every peer request is gated by `Capability::Screen` (only when
//!   [`Envelope::is_host_request`]) before any OS API is touched.
//! * Viewer side ([`ViewerSessions`]): frames and window lists are accepted only for a
//!   Mirroring/Apps session this device asked for.
//! * Wire: each frame is one QUIC uni stream: `u32` length + `Envelope::ScreenFrame` header, then
//!   the raw/PNG payload, verified with BLAKE3.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::time::Duration;

use konnext_net::error::NetError;
use konnext_platform::app_windows;
use konnext_platform::error::PlatformError;
use konnext_platform::screen_capture::{self, CapturedFrame};
use konnext_platform::video_codec::{VideoDecoder, VideoEncoder};
use konnext_platform::virtual_display::VirtualDisplayManager;
use konnext_proto::error::ProtoError;
use konnext_proto::media::{
    StreamPlaybackMode, VideoFrameMeta, VideoKeyframeRequest, VideoStreamConfig,
};
use konnext_proto::message::{Envelope, MAX_CONTROL_FRAME_BYTES, decode_envelope, encode_envelope};
use konnext_proto::screen::{
    AnnotationAction, AppWindowList, FrameFormat, MAX_FRAME_PAYLOAD_BYTES, MoveWindowCommand,
    ScreenFrameMeta, ScreenSource, ScreenStreamStart,
};
use konnext_proto::{AccessDenied, CapabilitySet};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

/// Strokes kept on a board; the oldest finished stroke is evicted beyond this.
pub const MAX_STROKES: usize = 256;
/// Points per stroke.
pub const MAX_STROKE_POINTS: usize = 4096;
/// Widest pen accepted, in pixels.
pub const MAX_PEN_WIDTH_PX: u8 = 64;
/// Concurrent screen streams per peer.
pub const MAX_STREAMS_PER_PEER: usize = 8;
/// Decoded RGBA buffer ceiling (64 MiB: fits 5K RGBA8 while blocking PNG decompression bombs).
pub const MAX_DECODED_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ScreenAppsError {
    #[error("protocol error: {0}")]
    Proto(#[from] ProtoError),
    #[error(transparent)]
    AccessDenied(#[from] AccessDenied),
    #[error("platform error: {0}")]
    Platform(#[from] PlatformError),
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("annotation rejected: {0}")]
    Annotation(&'static str),
    #[error("unsolicited screen message: {0}")]
    Unsolicited(&'static str),
    #[error("frame BLAKE3 mismatch")]
    HashMismatch,
    #[error("invalid frame: {0}")]
    Frame(String),
}

fn unit(v: f32) -> bool {
    v.is_finite() && (0.0..=1.0).contains(&v)
}

/// One pen stroke in normalised (0..=1) image coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub id: u32,
    pub color_rgba: u32,
    pub width_px: u8,
    pub points: Vec<(f32, f32)>,
    pub finished: bool,
}

/// Laser + pen state machine fed by [`AnnotationAction`]s (local input or remote events).
#[derive(Debug, Default, Clone)]
pub struct AnnotationBoard {
    strokes: VecDeque<Stroke>,
    laser: Option<(f32, f32)>,
}

impl AnnotationBoard {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn strokes(&self) -> &VecDeque<Stroke> {
        &self.strokes
    }

    /// Laser position while the laser is on.
    #[must_use]
    pub const fn laser(&self) -> Option<(f32, f32)> {
        self.laser
    }

    fn stroke_mut(&mut self, id: u32) -> Result<&mut Stroke, ScreenAppsError> {
        self.strokes
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(ScreenAppsError::Annotation("unknown stroke id"))
    }

    pub fn apply(&mut self, action: &AnnotationAction) -> Result<(), ScreenAppsError> {
        match *action {
            AnnotationAction::Laser {
                x_norm,
                y_norm,
                active,
            } => {
                if !(unit(x_norm) && unit(y_norm)) {
                    return Err(ScreenAppsError::Annotation("laser outside 0..=1"));
                }
                self.laser = active.then_some((x_norm, y_norm));
            }
            AnnotationAction::StrokeStart {
                stroke_id,
                x_norm,
                y_norm,
                color_rgba,
                width_px,
            } => self.start_stroke(stroke_id, (x_norm, y_norm), color_rgba, width_px)?,
            AnnotationAction::StrokePoint {
                stroke_id,
                x_norm,
                y_norm,
            } => {
                if !(unit(x_norm) && unit(y_norm)) {
                    return Err(ScreenAppsError::Annotation("point outside 0..=1"));
                }
                let stroke = self.stroke_mut(stroke_id)?;
                if stroke.finished {
                    return Err(ScreenAppsError::Annotation("stroke already ended"));
                }
                if stroke.points.len() >= MAX_STROKE_POINTS {
                    return Err(ScreenAppsError::Annotation("stroke has too many points"));
                }
                stroke.points.push((x_norm, y_norm));
            }
            AnnotationAction::StrokeEnd { stroke_id } => {
                self.stroke_mut(stroke_id)?.finished = true;
            }
            AnnotationAction::Clear => self.strokes.clear(),
        }
        Ok(())
    }

    fn start_stroke(
        &mut self,
        id: u32,
        at: (f32, f32),
        color_rgba: u32,
        width_px: u8,
    ) -> Result<(), ScreenAppsError> {
        if !(unit(at.0) && unit(at.1)) {
            return Err(ScreenAppsError::Annotation("stroke start outside 0..=1"));
        }
        if !(1..=MAX_PEN_WIDTH_PX).contains(&width_px) {
            return Err(ScreenAppsError::Annotation("pen width out of range"));
        }
        if self.strokes.iter().any(|s| s.id == id) {
            return Err(ScreenAppsError::Annotation("duplicate stroke id"));
        }
        if self.strokes.len() >= MAX_STROKES {
            let oldest_done = self
                .strokes
                .iter()
                .position(|s| s.finished)
                .ok_or(ScreenAppsError::Annotation("too many open strokes"))?;
            self.strokes.remove(oldest_done);
        }
        self.strokes.push_back(Stroke {
            id,
            color_rgba,
            width_px,
            points: vec![at],
            finished: false,
        });
        Ok(())
    }
}

/// Viewer-side registry of the Mirroring/Apps sessions this device requested from one peer.
#[derive(Debug, Default)]
pub struct ViewerSessions {
    mirroring: HashMap<Uuid, ScreenSource>,
    video_streams: HashMap<Uuid, VideoStreamConfig>,
    requested_windows: HashSet<u64>,
    apps_open: bool,
}

impl ViewerSessions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a Mirroring session before the `ScreenStreamStart` is sent.
    pub fn request_mirroring(&mut self, start: &ScreenStreamStart) -> Result<(), ScreenAppsError> {
        start.validate()?;
        if !self.mirroring.contains_key(&start.stream_id)
            && self.mirroring.len() >= MAX_STREAMS_PER_PEER
        {
            return Err(ScreenAppsError::Unsolicited("too many concurrent streams"));
        }
        self.mirroring.insert(start.stream_id, start.source);
        Ok(())
    }

    /// Record a codec-negotiated video mirroring stream before `VideoStreamStart` is sent.
    pub fn request_video_stream(&mut self, cfg: &VideoStreamConfig) -> Result<(), ScreenAppsError> {
        cfg.validate()?;
        if !self.mirroring.contains_key(&cfg.stream_id)
            && self.mirroring.len() >= MAX_STREAMS_PER_PEER
        {
            return Err(ScreenAppsError::Unsolicited("too many concurrent streams"));
        }
        self.mirroring.insert(cfg.stream_id, cfg.source);
        self.video_streams.insert(cfg.stream_id, cfg.clone());
        Ok(())
    }

    /// Record an Apps session before `AppWindowListRequest` is sent.
    pub const fn request_apps(&mut self) {
        self.apps_open = true;
    }

    /// Record a `MoveWindowCommand` before sending it; when `stream_to_peer` is set inside an
    /// active Apps session, this authorises one incoming stream for `cmd.window_id`.
    pub fn request_move_window(&mut self, cmd: &MoveWindowCommand) -> Result<(), ScreenAppsError> {
        if !self.apps_open {
            return Err(ScreenAppsError::Unsolicited(
                "move window requires an open Apps session",
            ));
        }
        if cmd.stream_to_peer {
            self.requested_windows.insert(cmd.window_id);
        }
        Ok(())
    }

    pub fn end_mirroring(&mut self, stream_id: Uuid) {
        self.mirroring.remove(&stream_id);
        self.video_streams.remove(&stream_id);
    }

    #[must_use]
    pub fn stream_ids(&self) -> Vec<Uuid> {
        self.mirroring.keys().copied().collect()
    }

    pub fn end_apps(&mut self) {
        self.apps_open = false;
        self.requested_windows.clear();
        self.mirroring
            .retain(|_, s| matches!(s, ScreenSource::Monitor { .. }));
        self.video_streams
            .retain(|_, c| matches!(c.source, ScreenSource::Monitor { .. }));
    }

    /// Accept a codec-encoded video frame header only for a requested `VideoStreamStart`.
    pub fn accept_video_frame_meta(
        &self,
        meta: &VideoFrameMeta,
    ) -> Result<ScreenSource, ScreenAppsError> {
        meta.validate()?;
        self.video_streams
            .get(&meta.stream_id)
            .map(|cfg| cfg.source)
            .ok_or(ScreenAppsError::Unsolicited(
                "video frame for a stream we never requested",
            ))
    }

    /// Accept a frame header only for a requested stream (or a requested window stream inside an
    /// active Apps session).
    pub fn accept_frame_meta(&mut self, meta: &ScreenFrameMeta) -> Result<(), ScreenAppsError> {
        meta.validate()?;
        match self.mirroring.get(&meta.stream_id) {
            Some(source) if *source == meta.source => Ok(()),
            Some(_) => Err(ScreenAppsError::Unsolicited(
                "frame source differs from request",
            )),
            None => {
                if let ScreenSource::Window { window_id } = meta.source
                    && self.apps_open
                    && self.mirroring.len() < MAX_STREAMS_PER_PEER
                    && self.requested_windows.remove(&window_id)
                {
                    self.mirroring.insert(meta.stream_id, meta.source);
                    return Ok(());
                }
                Err(ScreenAppsError::Unsolicited(
                    "frame for a stream we never requested",
                ))
            }
        }
    }

    /// Accept an `AppWindowList` only while an Apps session is open.
    pub fn accept_app_windows(&self, list: &AppWindowList) -> Result<(), ScreenAppsError> {
        list.validate()?;
        if self.apps_open {
            Ok(())
        } else {
            Err(ScreenAppsError::Unsolicited(
                "window list without an Apps session",
            ))
        }
    }

    /// Gate a control-channel response (`ScreenFrame` or `AppWindows`) on the viewer side.
    pub fn accept_control_envelope(&mut self, env: &Envelope) -> Result<(), ScreenAppsError> {
        if env.is_host_request() {
            return Err(ScreenAppsError::Unsolicited("host request sent to viewer"));
        }
        match env {
            Envelope::ScreenFrame(meta) => self.accept_frame_meta(meta),
            Envelope::AppWindows(list) => self.accept_app_windows(list),
            _ => Err(ScreenAppsError::Unsolicited("not a viewer screen response")),
        }
    }
}

/// What the caller must do after [`ScreenHost::handle`].
#[derive(Debug, Clone, PartialEq)]
pub enum HostOutcome {
    /// Send this envelope back on the control stream.
    Reply(Envelope),
    /// Begin streaming raw/PNG frames with [`run_capture_stream`].
    StartStream(ScreenStreamStart),
    /// Begin or reconfigure an H.264/H.265/Raw video stream with [`run_video_capture_stream`].
    StartVideoStream(VideoStreamConfig),
    /// Force an immediate IDR keyframe on an active video stream.
    RequestKeyframe(VideoKeyframeRequest),
    /// Stop the stream with this id.
    StopStream(Uuid),
    /// Request fully handled, nothing to send.
    Handled,
}

/// Host-side dispatcher for one connected peer.
pub struct ScreenHost {
    streams: HashSet<Uuid>,
    board: AnnotationBoard,
    displays: VirtualDisplayManager,
}

impl ScreenHost {
    #[must_use]
    pub fn new(displays: VirtualDisplayManager) -> Self {
        Self {
            streams: HashSet::new(),
            board: AnnotationBoard::new(),
            displays,
        }
    }

    /// Overlay of the annotations this peer drew on our screen.
    #[must_use]
    pub const fn board(&self) -> &AnnotationBoard {
        &self.board
    }

    #[must_use]
    pub const fn displays(&self) -> &VirtualDisplayManager {
        &self.displays
    }

    #[must_use]
    pub const fn displays_mut(&mut self) -> &mut VirtualDisplayManager {
        &mut self.displays
    }

    #[must_use]
    pub const fn active_streams(&self) -> &HashSet<Uuid> {
        &self.streams
    }

    /// Tear down all active streams, annotations, and virtual displays on capability revocation or
    /// peer disconnect, returning the stopped stream IDs.
    pub async fn revoke_or_disconnect(&mut self) -> Vec<Uuid> {
        let stopped: Vec<Uuid> = self.streams.drain().collect();
        self.board = AnnotationBoard::new();
        if let Err(err) = self.displays.clear_all().await {
            tracing::warn!(error = %err, "failed to clean up virtual displays on screen teardown");
        }
        tracing::info!(stopped_streams = stopped.len(), "screen host torn down");
        stopped
    }

    /// Dispatch one peer envelope. `granted` is what *we* granted that peer.
    pub async fn handle(
        &mut self,
        env: &Envelope,
        granted: CapabilitySet,
    ) -> Result<HostOutcome, ScreenAppsError> {
        let is_screen_req = matches!(
            env,
            Envelope::ScreenStreamStart(_)
                | Envelope::ScreenStreamStop(_)
                | Envelope::ScreenAnnotation(_)
                | Envelope::VirtualDisplay(_)
                | Envelope::AppWindowListRequest
                | Envelope::MoveWindow(_)
                | Envelope::VideoStreamStart(_)
                | Envelope::VideoKeyframeRequest(_)
        );
        if !is_screen_req || !env.is_host_request() {
            return Err(ScreenAppsError::Unsolicited("not a screen host request"));
        }
        if let Some(cap) = env.required_capability()
            && let Err(denied) = granted.require(cap)
        {
            tracing::warn!(?cap, "rejected screen host request lacking capability");
            return Err(denied.into());
        }
        self.dispatch_authorized(env).await
    }

    async fn dispatch_authorized(
        &mut self,
        env: &Envelope,
    ) -> Result<HostOutcome, ScreenAppsError> {
        match env {
            Envelope::ScreenStreamStart(start) => {
                start.validate()?;
                if !self.streams.contains(&start.stream_id)
                    && self.streams.len() >= MAX_STREAMS_PER_PEER
                {
                    return Err(ScreenAppsError::Unsolicited("too many concurrent streams"));
                }
                self.streams.insert(start.stream_id);
                tracing::info!(
                    stream_id = %start.stream_id,
                    source = ?start.source,
                    fps = start.max_fps,
                    "screen stream started"
                );
                Ok(HostOutcome::StartStream(start.clone()))
            }
            Envelope::VideoStreamStart(cfg) => {
                cfg.validate()?;
                if !self.streams.contains(&cfg.stream_id)
                    && self.streams.len() >= MAX_STREAMS_PER_PEER
                {
                    return Err(ScreenAppsError::Unsolicited("too many concurrent streams"));
                }
                self.streams.insert(cfg.stream_id);
                tracing::info!(
                    stream_id = %cfg.stream_id,
                    source = ?cfg.source,
                    mode = ?cfg.playback_mode,
                    fps = cfg.max_fps,
                    "video stream configured"
                );
                Ok(HostOutcome::StartVideoStream(cfg.clone()))
            }
            Envelope::VideoKeyframeRequest(req) => {
                if !self.streams.contains(&req.stream_id) {
                    return Err(ScreenAppsError::Unsolicited(
                        "keyframe request for unknown stream",
                    ));
                }
                Ok(HostOutcome::RequestKeyframe(*req))
            }
            Envelope::ScreenStreamStop(stop) => {
                self.streams.remove(&stop.stream_id);
                tracing::info!(stream_id = %stop.stream_id, "screen stream stopped");
                Ok(HostOutcome::StopStream(stop.stream_id))
            }
            Envelope::ScreenAnnotation(ev) => {
                ev.validate()?;
                if !self.streams.contains(&ev.stream_id) {
                    return Err(ScreenAppsError::Unsolicited(
                        "annotation for unknown stream",
                    ));
                }
                self.board.apply(&ev.action)?;
                Ok(HostOutcome::Handled)
            }
            Envelope::VirtualDisplay(cfg) => {
                self.displays.apply(cfg.clone()).await?;
                tracing::info!(
                    display_id = cfg.id,
                    enabled = cfg.enabled,
                    width = cfg.width,
                    height = cfg.height,
                    "virtual display updated"
                );
                Ok(HostOutcome::Handled)
            }
            Envelope::AppWindowListRequest => {
                let windows = blocking(app_windows::list_windows).await?;
                let list = AppWindowList { windows };
                list.validate()?;
                Ok(HostOutcome::Reply(Envelope::AppWindows(list)))
            }
            Envelope::MoveWindow(cmd) => self.handle_move_window(*cmd).await,
            _ => Err(ScreenAppsError::Unsolicited("not a screen host request")),
        }
    }

    async fn handle_move_window(
        &mut self,
        cmd: MoveWindowCommand,
    ) -> Result<HostOutcome, ScreenAppsError> {
        if cmd.stream_to_peer && self.streams.len() >= MAX_STREAMS_PER_PEER {
            return Err(ScreenAppsError::Unsolicited("too many concurrent streams"));
        }
        blocking(move || app_windows::move_window(&cmd)).await?;
        tracing::info!(
            window_id = cmd.window_id,
            target_monitor_id = cmd.target_monitor_id,
            stream_to_peer = cmd.stream_to_peer,
            "moved host window"
        );
        if !cmd.stream_to_peer {
            return Ok(HostOutcome::Handled);
        }
        let start = ScreenStreamStart {
            stream_id: Uuid::new_v4(),
            source: ScreenSource::Window {
                window_id: cmd.window_id,
            },
            format: FrameFormat::Png,
            max_fps: 10,
            max_width: 1920,
            max_height: 1080,
        };
        self.streams.insert(start.stream_id);
        Ok(HostOutcome::StartStream(start))
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, PlatformError> + Send + 'static,
) -> Result<T, ScreenAppsError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| io::Error::other(e.to_string()))?
        .map_err(ScreenAppsError::from)
}

/// A decoded, hash-verified frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFrame {
    pub stream_id: Uuid,
    pub seq: u64,
    pub source: ScreenSource,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn encode_png(frame: &CapturedFrame) -> Result<Vec<u8>, ScreenAppsError> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, frame.width, frame.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut writer = enc
        .write_header()
        .map_err(|e| ScreenAppsError::Frame(e.to_string()))?;
    writer
        .write_image_data(&frame.rgba)
        .map_err(|e| ScreenAppsError::Frame(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| ScreenAppsError::Frame(e.to_string()))?;
    Ok(out)
}

fn encode_payload(format: FrameFormat, frame: &CapturedFrame) -> Result<Vec<u8>, ScreenAppsError> {
    match format {
        FrameFormat::Rgba8 => Ok(frame.rgba.clone()),
        FrameFormat::Bgra8 => {
            let mut v = frame.rgba.clone();
            for px in v.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            Ok(v)
        }
        FrameFormat::Png => encode_png(frame),
        FrameFormat::Jpeg => Err(ScreenAppsError::Frame(
            "JPEG is not offered (no license-clean encoder is bundled); use Png or Rgba8".into(),
        )),
    }
}

/// Shrink `frame` (halving) until its payload and decoded RGBA size fit protocol caps.
fn fit_payload(
    start: &ScreenStreamStart,
    frame: &CapturedFrame,
) -> Result<(CapturedFrame, Vec<u8>), ScreenAppsError> {
    let mut cur = frame.downscale_to_fit(start.max_width, start.max_height);
    loop {
        let decoded_bytes = u64::from(cur.width) * u64::from(cur.height) * 4;
        if usize::try_from(decoded_bytes).is_ok_and(|n| n <= MAX_DECODED_FRAME_BYTES) {
            let payload = encode_payload(start.format, &cur)?;
            if u32::try_from(payload.len()).is_ok_and(|n| n <= MAX_FRAME_PAYLOAD_BYTES) {
                return Ok((cur, payload));
            }
        }
        if cur.width <= 1 || cur.height <= 1 {
            return Err(ScreenAppsError::Frame(
                "frame cannot fit the payload cap".into(),
            ));
        }
        cur = cur.downscale_to_fit((cur.width / 2).max(1), (cur.height / 2).max(1));
    }
}

async fn write_header<W: AsyncWrite + Unpin>(
    w: &mut W,
    env: &Envelope,
) -> Result<(), ScreenAppsError> {
    let bytes = encode_envelope(env)?;
    let len = u32::try_from(bytes.len())
        .map_err(|_| ScreenAppsError::Frame("header too large".into()))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(&bytes).await?;
    Ok(())
}

/// Write one frame (header envelope then payload) to a fresh uni stream.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    start: &ScreenStreamStart,
    seq: u64,
    frame: &CapturedFrame,
) -> Result<(), ScreenAppsError> {
    let (fitted, payload) = fit_payload(start, frame)?;
    let meta = ScreenFrameMeta {
        stream_id: start.stream_id,
        seq,
        source: start.source,
        format: start.format,
        width: fitted.width,
        height: fitted.height,
        payload_len: u32::try_from(payload.len())
            .map_err(|_| ScreenAppsError::Frame("payload too large".into()))?,
        blake3_hash: *blake3::hash(&payload).as_bytes(),
    };
    write_header(w, &Envelope::ScreenFrame(meta)).await?;
    w.write_all(&payload).await?;
    Ok(())
}

/// Read the length-prefixed envelope that opens a screen uni stream.
pub async fn read_stream_header<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Envelope, ScreenAppsError> {
    let mut len_bytes = [0u8; 4];
    r.read_exact(&mut len_bytes).await?;
    let len =
        usize::try_from(u32::from_be_bytes(len_bytes)).map_err(|_| ProtoError::FrameTooLarge {
            size: usize::MAX,
            max: MAX_CONTROL_FRAME_BYTES,
        })?;
    if len > MAX_CONTROL_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            size: len,
            max: MAX_CONTROL_FRAME_BYTES,
        }
        .into());
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(decode_envelope(&buf)?)
}

fn checked_rgba_len(width: u32, height: u32) -> Result<usize, ScreenAppsError> {
    let bytes = u64::from(width) * u64::from(height) * 4;
    let len = usize::try_from(bytes)
        .map_err(|_| ScreenAppsError::Frame("decoded frame size overflows".into()))?;
    if len == 0 || len > MAX_DECODED_FRAME_BYTES {
        return Err(ScreenAppsError::Frame(format!(
            "decoded frame size {len} exceeds {MAX_DECODED_FRAME_BYTES} byte limit"
        )));
    }
    Ok(len)
}

fn decode_payload(meta: &ScreenFrameMeta, payload: Vec<u8>) -> Result<Vec<u8>, ScreenAppsError> {
    let expected = checked_rgba_len(meta.width, meta.height)?;
    match meta.format {
        FrameFormat::Rgba8 | FrameFormat::Bgra8 => {
            if payload.len() != expected {
                return Err(ScreenAppsError::Frame(
                    "raw payload size != width*height*4".into(),
                ));
            }
            let mut rgba = payload;
            if meta.format == FrameFormat::Bgra8 {
                for px in rgba.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
            }
            Ok(rgba)
        }
        FrameFormat::Png => {
            let mut dec = png::Decoder::new(io::Cursor::new(payload));
            dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
            let mut reader = dec
                .read_info()
                .map_err(|e| ScreenAppsError::Frame(e.to_string()))?;
            let info = reader.info();
            if (info.width, info.height) != (meta.width, meta.height) {
                return Err(ScreenAppsError::Frame(
                    "PNG size differs from header".into(),
                ));
            }
            let buf_len = reader
                .output_buffer_size()
                .ok_or_else(|| ScreenAppsError::Frame("PNG output size overflows".into()))?;
            if buf_len > MAX_DECODED_FRAME_BYTES {
                return Err(ScreenAppsError::Frame("PNG exceeds decoded cap".into()));
            }
            let mut buf = vec![0u8; buf_len];
            let out = reader
                .next_frame(&mut buf)
                .map_err(|e| ScreenAppsError::Frame(e.to_string()))?;
            if out.color_type != png::ColorType::Rgba || out.buffer_size() != expected {
                return Err(ScreenAppsError::Frame("PNG is not 8-bit RGBA".into()));
            }
            buf.truncate(expected);
            Ok(buf)
        }
        FrameFormat::Jpeg => Err(ScreenAppsError::Frame(
            "JPEG frames are not accepted".into(),
        )),
    }
}

/// Read and verify the payload that follows an already-read `ScreenFrame` header.
pub async fn read_frame_payload<R: AsyncRead + Unpin>(
    r: &mut R,
    meta: &ScreenFrameMeta,
) -> Result<ReceivedFrame, ScreenAppsError> {
    meta.validate()?;
    checked_rgba_len(meta.width, meta.height)?;
    let len = usize::try_from(meta.payload_len)
        .map_err(|_| ScreenAppsError::Frame("payload length overflows".into()))?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    if blake3::hash(&payload).as_bytes() != &meta.blake3_hash {
        return Err(ScreenAppsError::HashMismatch);
    }
    Ok(ReceivedFrame {
        stream_id: meta.stream_id,
        seq: meta.seq,
        source: meta.source,
        width: meta.width,
        height: meta.height,
        rgba: decode_payload(meta, payload)?,
    })
}

/// Read one whole frame stream, enforcing that this device requested it.
pub async fn read_frame<R: AsyncRead + Unpin>(
    r: &mut R,
    sessions: &mut ViewerSessions,
) -> Result<ReceivedFrame, ScreenAppsError> {
    let Envelope::ScreenFrame(meta) = read_stream_header(r).await? else {
        return Err(ScreenAppsError::Unsolicited(
            "stream does not start with a ScreenFrame",
        ));
    };
    sessions.accept_frame_meta(&meta)?;
    read_frame_payload(r, &meta).await
}

/// How a stream obtains its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBackend {
    /// Native session API; Wayland sessions go through the `ScreenCast` portal (user consent).
    Session,
    /// Directly through the X server / GDI / `CoreGraphics`, never the portal.
    Native,
}

impl CaptureBackend {
    async fn grab(self, source: ScreenSource) -> Result<CapturedFrame, PlatformError> {
        match self {
            Self::Session => screen_capture::capture(source).await,
            Self::Native => screen_capture::capture_native(source),
        }
    }
}

/// Capture `start.source` at `start.max_fps` and push each frame on its own uni stream until
/// `stop` flips to `true` or the connection fails.
pub async fn run_capture_stream(
    conn: &quinn::Connection,
    start: ScreenStreamStart,
    mut stop: tokio::sync::watch::Receiver<bool>,
    backend: CaptureBackend,
) -> Result<(), ScreenAppsError> {
    let period = Duration::from_millis(1000 / u64::from(start.max_fps.max(1)));
    let mut seq = 0u64;
    loop {
        if *stop.borrow() {
            return Ok(());
        }
        let frame = backend.grab(start.source).await?;
        let mut uni = conn
            .open_uni()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        write_frame(&mut uni, &start, seq, &frame).await?;
        uni.finish()
            .map_err(|e| NetError::Connection(e.to_string()))?;
        seq += 1;
        tokio::select! {
            () = tokio::time::sleep(period) => {}
            _ = stop.changed() => {}
        }
    }
}

fn crop_even_rgba(frame: &CapturedFrame, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let fitted = frame.downscale_to_fit(max_w.max(2), max_h.max(2));
    if fitted.width >= 2
        && fitted.height >= 2
        && fitted.width.is_multiple_of(2)
        && fitted.height.is_multiple_of(2)
    {
        return (fitted.width, fitted.height, fitted.rgba);
    }
    if fitted.width < 2 || fitted.height < 2 {
        return (2, 2, vec![0u8; 2 * 2 * 4]);
    }
    let w = (fitted.width & !1).max(2);
    let h = (fitted.height & !1).max(2);
    let src_stride = (fitted.width as usize) * 4;
    let dst_stride = (w as usize) * 4;
    let mut out = Vec::with_capacity(dst_stride * (h as usize));
    for row in 0..(h as usize) {
        let start = row * src_stride;
        out.extend_from_slice(&fitted.rgba[start..start + dst_stride]);
    }
    (w, h, out)
}

/// Encode `frame` via `encoder` (H.264/H.265/Raw) and write `Envelope::VideoFrame` + payload on
/// a fresh uni stream.
pub async fn write_video_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    encoder: &mut VideoEncoder,
    cfg: &VideoStreamConfig,
    seq: u64,
    frame: &CapturedFrame,
    timestamp_ms: u64,
) -> Result<(), ScreenAppsError> {
    let (even_w, even_h, rgba) = crop_even_rgba(frame, cfg.max_width, cfg.max_height);
    let (meta, payload) =
        encoder.encode_frame_meta(cfg.stream_id, seq, even_w, even_h, &rgba, timestamp_ms)?;
    write_header(w, &Envelope::VideoFrame(meta)).await?;
    w.write_all(&payload).await?;
    Ok(())
}

/// Read, BLAKE3-verify, and decode one `Envelope::VideoFrame` payload into a [`ReceivedFrame`].
pub async fn read_video_frame_payload<R: AsyncRead + Unpin>(
    r: &mut R,
    decoder: &mut VideoDecoder,
    source: ScreenSource,
    meta: &VideoFrameMeta,
) -> Result<Option<ReceivedFrame>, ScreenAppsError> {
    meta.validate()?;
    checked_rgba_len(meta.width, meta.height)?;
    let len = usize::try_from(meta.payload_len)
        .map_err(|_| ScreenAppsError::Frame("video payload length overflows".into()))?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    let out = decoder.decode_meta(meta, &payload)?;
    Ok(out.map(|d| ReceivedFrame {
        stream_id: meta.stream_id,
        seq: meta.seq,
        source,
        width: d.width,
        height: d.height,
        rgba: d.rgba,
    }))
}

/// Capture `config.source`, encode frames with hardware/OpenH264 codec negotiation, honor dynamic
/// `StreamPlaybackMode` changes and [`VideoKeyframeRequest`] IDR requests, and send uni streams.
pub async fn run_video_capture_stream(
    conn: &quinn::Connection,
    config: VideoStreamConfig,
    mut stop: tokio::sync::watch::Receiver<bool>,
    mut mode_rx: tokio::sync::watch::Receiver<StreamPlaybackMode>,
    mut keyframe_rx: tokio::sync::mpsc::UnboundedReceiver<VideoKeyframeRequest>,
    backend: CaptureBackend,
) -> Result<(), ScreenAppsError> {
    let mut encoder = VideoEncoder::from_config(&config)?;
    let period = Duration::from_millis(1000 / u64::from(config.max_fps.max(1)));
    let start_instant = std::time::Instant::now();
    let mut seq = 0u64;
    loop {
        if *stop.borrow() {
            return Ok(());
        }
        if mode_rx.has_changed().unwrap_or(false) {
            encoder.set_playback_mode(*mode_rx.borrow_and_update());
        }
        while let Ok(req) = keyframe_rx.try_recv() {
            let _ = encoder.request_keyframe(&req);
        }
        let frame = backend.grab(config.source).await?;
        let ts_ms = u64::try_from(start_instant.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut uni = conn
            .open_uni()
            .await
            .map_err(|e| NetError::Connection(e.to_string()))?;
        write_video_frame(&mut uni, &mut encoder, &config, seq, &frame, ts_ms).await?;
        uni.finish()
            .map_err(|e| NetError::Connection(e.to_string()))?;
        seq += 1;
        tokio::select! {
            () = tokio::time::sleep(period) => {}
            _ = stop.changed() => {}
        }
    }
}
