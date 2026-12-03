//! Wayland screen and window capture via `org.freedesktop.portal.ScreenCast` and `PipeWire`.
//!
//! # Build Requirements (Linux CI / dev hosts)
//! Compiling the `pipewire` / `libspa` bindings requires the system `PipeWire` headers and
//! `libclang` for `bindgen`:
//! - Debian / Ubuntu (`apt`): `libpipewire-0.3-dev libclang-dev pkg-config`

use std::cell::RefCell;
use std::io::Cursor;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::{Mutex, Once};
use std::time::Duration;

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::Session;
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions, Stream as PortalStream,
};
use konnext_proto::screen::{MAX_DISPLAY_DIMENSION, ScreenSource};
use pipewire as pw;
use pw::spa::buffer::ChunkFlags;
use pw::spa::buffer::meta::{MetaHeader, MetaHeaderFlags, MetaVideoCrop};
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::format_utils;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{Pod, Property, Value};
use pw::spa::utils::{Direction, Fraction, Id, Rectangle, SpaTypes};

use super::{CapturedFrame, capture_err};
use crate::error::PlatformError;

const DEFAULT_CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn ensure_pipewire_init() {
    static INIT: Once = Once::new();
    INIT.call_once(pw::init);
}

/// Returns `true` when the current process runs inside a Wayland desktop session.
#[must_use]
pub fn is_wayland_session() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland")
}

/// Sub-rectangle reported via `SPA_META_VideoCrop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Metadata advertised by the `ScreenCast` portal for one `PipeWire` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaylandStreamInfo {
    pub node_id: u32,
    pub position: Option<(i32, i32)>,
    pub size: Option<(u32, u32)>,
    pub source_type: Option<u32>,
}

impl WaylandStreamInfo {
    fn from_portal(stream: &PortalStream) -> Self {
        let size = stream.size().and_then(|(w, h)| {
            let w = u32::try_from(w).ok()?;
            let h = u32::try_from(h).ok()?;
            (w > 0 && h > 0).then_some((w, h))
        });
        Self {
            node_id: stream.pipe_wire_node_id(),
            position: stream.position(),
            size,
            source_type: stream.source_type().map(|s| s.bits()),
        }
    }
}

/// Active `org.freedesktop.portal.ScreenCast` session backed by `PipeWire` streams.
pub struct WaylandScreenCast {
    portal: Screencast,
    session: Session<Screencast>,
    initial_fd: Mutex<Option<OwnedFd>>,
    streams: Vec<WaylandStreamInfo>,
    restore_token: Option<String>,
}

impl WaylandScreenCast {
    /// Open a portal `ScreenCast` session for a monitor or application window.
    pub async fn open(source: ScreenSource) -> Result<Self, PlatformError> {
        let source_type = match source {
            ScreenSource::Monitor { .. } => SourceType::MONITOR,
            ScreenSource::Window { .. } => SourceType::WINDOW,
        };
        Self::open_with_types(source_type).await
    }

    /// Open a portal `ScreenCast` session requesting a `SourceType::VIRTUAL` stream.
    pub async fn open_virtual() -> Result<Self, PlatformError> {
        Self::open_with_types(SourceType::VIRTUAL).await
    }

    /// Open a portal `ScreenCast` session for the specified portal [`SourceType`] mask.
    pub async fn open_with_types(types: SourceType) -> Result<Self, PlatformError> {
        if !is_wayland_session() {
            return Err(capture_err("XDG_SESSION_TYPE is not 'wayland'"));
        }
        let portal = Screencast::new()
            .await
            .map_err(|e| capture_err(format!("ScreenCast portal unavailable: {e}")))?;
        let session = portal
            .create_session(CreateSessionOptions::default())
            .await
            .map_err(|e| capture_err(format!("ScreenCast CreateSession failed: {e}")))?;

        match Self::configure_and_start(&portal, &session, types).await {
            Ok((streams, restore_token, fd)) => Ok(Self {
                portal,
                session,
                initial_fd: Mutex::new(Some(fd)),
                streams,
                restore_token,
            }),
            Err(err) => {
                let _ = session.close().await;
                Err(err)
            }
        }
    }

    async fn configure_and_start(
        portal: &Screencast,
        session: &Session<Screencast>,
        types: SourceType,
    ) -> Result<(Vec<WaylandStreamInfo>, Option<String>, OwnedFd), PlatformError> {
        let cursor_mode = preferred_cursor_mode(portal).await;
        let mut select_opts = SelectSourcesOptions::default()
            .set_sources(types)
            .set_multiple(false);
        if let Some(mode) = cursor_mode {
            select_opts = select_opts.set_cursor_mode(mode);
        }
        portal
            .select_sources(session, select_opts)
            .await
            .map_err(|e| capture_err(format!("ScreenCast SelectSources call failed: {e}")))?
            .response()
            .map_err(|e| capture_err(format!("ScreenCast SelectSources rejected: {e}")))?;

        let started = portal
            .start(session, None, StartCastOptions::default())
            .await
            .map_err(|e| capture_err(format!("ScreenCast Start call failed: {e}")))?
            .response()
            .map_err(|e| capture_err(format!("ScreenCast Start cancelled or denied: {e}")))?;

        let streams: Vec<WaylandStreamInfo> = started
            .streams()
            .iter()
            .map(WaylandStreamInfo::from_portal)
            .collect();
        if streams.is_empty() {
            return Err(capture_err("ScreenCast Start returned zero streams"));
        }
        let restore_token = started.restore_token().map(str::to_owned);
        let fd = portal
            .open_pipe_wire_remote(session, OpenPipeWireRemoteOptions::default())
            .await
            .map_err(|e| capture_err(format!("OpenPipeWireRemote failed: {e}")))?;
        Ok((streams, restore_token, fd))
    }

    /// Streams negotiated in this `ScreenCast` session.
    #[must_use]
    pub fn streams(&self) -> &[WaylandStreamInfo] {
        &self.streams
    }

    /// Portal restore token, when issued by the compositor.
    #[must_use]
    pub fn restore_token(&self) -> Option<&str> {
        self.restore_token.as_deref()
    }

    /// Capture one RGBA8 frame from `self.streams()[stream_index]` within `timeout`.
    pub async fn capture_frame(
        &self,
        stream_index: usize,
        timeout: Duration,
    ) -> Result<CapturedFrame, PlatformError> {
        let info = self
            .streams
            .get(stream_index)
            .ok_or_else(|| capture_err(format!("stream index {stream_index} out of bounds")))?;
        let node_id = info.node_id;
        let cached_fd = self
            .initial_fd
            .lock()
            .map_err(|_| capture_err("PipeWire fd lock poisoned"))?
            .take();
        let fd = match cached_fd {
            Some(fd) => fd,
            None => self
                .portal
                .open_pipe_wire_remote(&self.session, OpenPipeWireRemoteOptions::default())
                .await
                .map_err(|e| capture_err(format!("OpenPipeWireRemote failed: {e}")))?,
        };
        tokio::task::spawn_blocking(move || read_pipewire_frame(fd, node_id, timeout))
            .await
            .map_err(|e| capture_err(format!("PipeWire capture worker panicked: {e}")))?
    }

    /// Close the underlying portal session.
    pub async fn close(self) -> Result<(), PlatformError> {
        self.session
            .close()
            .await
            .map_err(|e| capture_err(format!("failed to close ScreenCast session: {e}")))
    }
}

async fn preferred_cursor_mode(portal: &Screencast) -> Option<CursorMode> {
    let modes = portal.available_cursor_modes().await.ok()?;
    if modes.contains(CursorMode::EMBEDDED) {
        Some(CursorMode::EMBEDDED)
    } else if modes.contains(CursorMode::HIDDEN) {
        Some(CursorMode::HIDDEN)
    } else if modes.contains(CursorMode::METADATA) {
        Some(CursorMode::METADATA)
    } else {
        None
    }
}

/// Open a one-shot `ScreenCast` portal session, read one real frame via `PipeWire`, and close it.
pub async fn capture_once(source: ScreenSource) -> Result<CapturedFrame, PlatformError> {
    let cast = WaylandScreenCast::open(source).await?;
    let stream_index = match source {
        ScreenSource::Monitor { monitor_id } => usize::try_from(monitor_id)
            .ok()
            .filter(|&idx| idx < cast.streams().len())
            .unwrap_or(0),
        ScreenSource::Window { .. } => 0,
    };
    let result = cast
        .capture_frame(stream_index, DEFAULT_CAPTURE_TIMEOUT)
        .await;
    let _ = cast.close().await;
    result
}

struct FrameReaderState {
    video_info: VideoInfoRaw,
    format_ready: bool,
    outcome: Rc<RefCell<Option<Result<CapturedFrame, PlatformError>>>>,
    mainloop: pw::main_loop::MainLoopWeak,
}

impl FrameReaderState {
    fn finish(&self, res: Result<CapturedFrame, PlatformError>) {
        let mut slot = self.outcome.borrow_mut();
        if slot.is_none() {
            *slot = Some(res);
            if let Some(lp) = self.mainloop.upgrade() {
                lp.quit();
            }
        }
    }
}

fn read_pipewire_frame(
    fd: OwnedFd,
    node_id: u32,
    timeout: Duration,
) -> Result<CapturedFrame, PlatformError> {
    if timeout.is_zero() {
        return Err(capture_err(
            "PipeWire frame timeout must be greater than zero",
        ));
    }
    ensure_pipewire_init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|e| capture_err(format!("PipeWire MainLoop init failed: {e}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|e| capture_err(format!("PipeWire Context init failed: {e}")))?;
    let core = context
        .connect_fd_rc(fd, None)
        .map_err(|e| capture_err(format!("PipeWire connect_fd failed: {e}")))?;

    let outcome: Rc<RefCell<Option<Result<CapturedFrame, PlatformError>>>> =
        Rc::new(RefCell::new(None));
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
    };
    let stream = pw::stream::StreamBox::new(&core, "konnext-screencast-capture", props)
        .map_err(|e| capture_err(format!("PipeWire Stream creation failed: {e}")))?;

    let state = FrameReaderState {
        video_info: VideoInfoRaw::default(),
        format_ready: false,
        outcome: Rc::clone(&outcome),
        mainloop: mainloop.downgrade(),
    };
    let _listener = register_capture_listener(&stream, state)?;
    let _core_listener = register_core_error_listener(&core, Rc::clone(&outcome), &mainloop);
    let _timer = arm_capture_timeout(&mainloop, Rc::clone(&outcome), node_id, timeout)?;

    let format_bytes = serialize_video_format_pod((1920, 1080), 30)?;
    let format_pod = Pod::from_bytes(&format_bytes)
        .ok_or_else(|| capture_err("failed to construct PipeWire EnumFormat pod"))?;
    let mut params = [format_pod];
    stream
        .connect(
            Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|e| {
            capture_err(format!(
                "PipeWire stream connect to node {node_id} failed: {e}"
            ))
        })?;

    mainloop.run();
    let _ = stream.disconnect();

    let result = outcome.borrow_mut().take();
    result.unwrap_or_else(|| {
        Err(capture_err(
            "PipeWire loop exited without delivering a video frame",
        ))
    })
}

fn register_core_error_listener(
    core: &pw::core::CoreRc,
    outcome: Rc<RefCell<Option<Result<CapturedFrame, PlatformError>>>>,
    mainloop: &pw::main_loop::MainLoopRc,
) -> pw::core::Listener {
    let weak = mainloop.downgrade();
    core.add_listener_local()
        .error(move |id, _seq, res, message| {
            let mut slot = outcome.borrow_mut();
            if slot.is_none() {
                *slot = Some(Err(capture_err(format!(
                    "PipeWire core error on object {id} ({res}): {message}"
                ))));
                if let Some(lp) = weak.upgrade() {
                    lp.quit();
                }
            }
        })
        .register()
}

fn arm_capture_timeout(
    mainloop: &pw::main_loop::MainLoopRc,
    outcome: Rc<RefCell<Option<Result<CapturedFrame, PlatformError>>>>,
    node_id: u32,
    timeout: Duration,
) -> Result<pw::loop_::TimerSource<'_>, PlatformError> {
    let weak = mainloop.downgrade();
    let timer = mainloop.loop_().add_timer(move |_expirations| {
        let mut slot = outcome.borrow_mut();
        if slot.is_none() {
            *slot = Some(Err(capture_err(format!(
                "timed out after {timeout:?} waiting for PipeWire frame on node {node_id}"
            ))));
            if let Some(lp) = weak.upgrade() {
                lp.quit();
            }
        }
    });
    timer
        .update_timer(Some(timeout), None)
        .into_result()
        .map_err(|e| capture_err(format!("failed to arm PipeWire capture timer: {e}")))?;
    Ok(timer)
}

fn register_capture_listener<'a>(
    stream: &'a pw::stream::StreamBox<'a>,
    state: FrameReaderState,
) -> Result<pw::stream::StreamListener<FrameReaderState>, PlatformError> {
    stream
        .add_local_listener_with_user_data(state)
        .state_changed(|_stream, user_data, _old, new| {
            if let pw::stream::StreamState::Error(err) = new {
                user_data.finish(Err(capture_err(format!("PipeWire stream error: {err}"))));
            }
        })
        .param_changed(|stream, user_data, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            if let Err(err) = user_data.video_info.parse(param) {
                user_data.finish(Err(capture_err(format!(
                    "failed to parse PipeWire VideoInfoRaw: {err}"
                ))));
                return;
            }
            user_data.format_ready = true;
            let _ = advertise_buffer_meta_params(stream);
        })
        .process(handle_process_buffer)
        .register()
        .map_err(|e| capture_err(format!("failed to register PipeWire stream listener: {e}")))
}

fn advertise_buffer_meta_params(stream: &pw::stream::Stream) -> Result<(), PlatformError> {
    let header_bytes = serialize_meta_pod(
        pw::spa::sys::SPA_META_Header,
        std::mem::size_of::<pw::spa::sys::spa_meta_header>(),
    )?;
    let crop_bytes = serialize_meta_pod(
        pw::spa::sys::SPA_META_VideoCrop,
        std::mem::size_of::<pw::spa::sys::spa_meta_region>(),
    )?;
    let header_pod =
        Pod::from_bytes(&header_bytes).ok_or_else(|| capture_err("invalid Header meta pod"))?;
    let crop_pod =
        Pod::from_bytes(&crop_bytes).ok_or_else(|| capture_err("invalid VideoCrop meta pod"))?;
    let mut params = [header_pod, crop_pod];
    stream
        .update_params(&mut params)
        .map_err(|e| capture_err(format!("PipeWire update_params failed: {e}")))
}

fn serialize_meta_pod(meta_type: u32, size: usize) -> Result<Vec<u8>, PlatformError> {
    let size_i32 = i32::try_from(size).map_err(|_| capture_err("meta struct size overflow"))?;
    let obj = pw::spa::pod::Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(pw::spa::sys::SPA_PARAM_META_type, Value::Id(Id(meta_type))),
            Property::new(pw::spa::sys::SPA_PARAM_META_size, Value::Int(size_i32)),
        ],
    };
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(obj))
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|e| capture_err(format!("failed to serialize SPA meta pod: {e}")))
}

pub(crate) fn serialize_video_format_pod(
    default_size: (u32, u32),
    default_fps: u32,
) -> Result<Vec<u8>, PlatformError> {
    let obj = pw::spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pw::spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pw::spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pw::spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: default_size.0,
                height: default_size.1,
            },
            Rectangle {
                width: 1,
                height: 1,
            },
            Rectangle {
                width: MAX_DISPLAY_DIMENSION,
                height: MAX_DISPLAY_DIMENSION,
            }
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction {
                num: default_fps,
                denom: 1,
            },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 240, denom: 1 }
        ),
    );
    PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(obj))
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|e| capture_err(format!("failed to serialize SPA EnumFormat pod: {e}")))
}

fn handle_process_buffer(stream: &pw::stream::Stream, user_data: &mut FrameReaderState) {
    if user_data.outcome.borrow().is_some() {
        while stream.dequeue_buffer().is_some() {}
        return;
    }
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    if !user_data.format_ready {
        return;
    }
    if let Some(header) = buffer.find_meta::<MetaHeader>()
        && header
            .flags()
            .intersects(MetaHeaderFlags::CORRUPTED | MetaHeaderFlags::GAP)
    {
        return;
    }
    let crop = buffer.find_meta::<MetaVideoCrop>().and_then(|meta| {
        let region = meta.meta_region();
        let pos = region.position();
        let sz = region.size();
        (region.is_valid() && sz.width > 0 && sz.height > 0).then_some(CropRect {
            x: pos.x,
            y: pos.y,
            width: sz.width,
            height: sz.height,
        })
    });

    let datas = buffer.datas_mut();
    let Some(data) = datas.first_mut() else {
        return;
    };
    let offset = data.chunk().offset() as usize;
    let size = data.chunk().size() as usize;
    let stride = data.chunk().stride();
    let flags = data.chunk().flags();
    if size == 0 || flags.contains(ChunkFlags::CORRUPTED) {
        return;
    }
    let Some(mapped) = data.data() else {
        user_data.finish(Err(capture_err(
            "PipeWire video buffer has no CPU-mapped memory plane",
        )));
        return;
    };
    let Some(end) = offset.checked_add(size).filter(|&end| end <= mapped.len()) else {
        user_data.finish(Err(capture_err(format!(
            "PipeWire chunk ({offset}..+{size}) exceeds mapped buffer ({})",
            mapped.len()
        ))));
        return;
    };

    let size_rect = user_data.video_info.size();
    let res = convert_spa_frame_to_rgba(
        user_data.video_info.format(),
        size_rect.width,
        size_rect.height,
        stride,
        crop,
        &mapped[offset..end],
    );
    user_data.finish(res);
}

/// Convert a raw SPA video plane (`BGRx`, `BGRA`, `RGBx`, or `RGBA`) into tightly-packed RGBA8,
/// applying row `stride` and an optional `SPA_META_VideoCrop` rectangle.
pub fn convert_spa_frame_to_rgba(
    format: VideoFormat,
    frame_width: u32,
    frame_height: u32,
    stride: i32,
    crop: Option<CropRect>,
    src: &[u8],
) -> Result<CapturedFrame, PlatformError> {
    if frame_width == 0
        || frame_height == 0
        || frame_width > MAX_DISPLAY_DIMENSION
        || frame_height > MAX_DISPLAY_DIMENSION
    {
        return Err(capture_err(format!(
            "invalid PipeWire frame dimensions {frame_width}x{frame_height}"
        )));
    }
    let swap_rb = match format {
        VideoFormat::BGRx | VideoFormat::BGRA => true,
        VideoFormat::RGBx | VideoFormat::RGBA => false,
        other => {
            return Err(capture_err(format!(
                "unsupported PipeWire SPA video format {other:?}"
            )));
        }
    };

    let min_row_bytes = (frame_width as usize)
        .checked_mul(4)
        .ok_or_else(|| capture_err("row byte width overflow"))?;
    let row_stride = if stride == 0 {
        min_row_bytes
    } else {
        let s = usize::try_from(stride)
            .map_err(|_| capture_err(format!("negative PipeWire stride {stride}")))?;
        if s < min_row_bytes {
            return Err(capture_err(format!(
                "PipeWire stride {s} smaller than minimum row bytes {min_row_bytes}"
            )));
        }
        s
    };

    let (cx, cy, out_w, out_h) = resolve_crop(frame_width, frame_height, crop)?;
    let last_row = (cy + out_h - 1) as usize;
    let needed_bytes = last_row
        .checked_mul(row_stride)
        .and_then(|r| r.checked_add((cx + out_w) as usize * 4))
        .ok_or_else(|| capture_err("PipeWire buffer offset overflow"))?;
    if src.len() < needed_bytes {
        return Err(capture_err(format!(
            "PipeWire frame buffer too short ({} < {needed_bytes} bytes)",
            src.len()
        )));
    }

    let row_bytes = out_w as usize * 4;
    let mut rgba = Vec::with_capacity(row_bytes * out_h as usize);
    for row in 0..out_h as usize {
        let start = (cy as usize + row) * row_stride + cx as usize * 4;
        for px in src[start..start + row_bytes].as_chunks::<4>().0 {
            if swap_rb {
                rgba.extend_from_slice(&[px[2], px[1], px[0], 0xFF]);
            } else {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 0xFF]);
            }
        }
    }
    Ok(CapturedFrame {
        width: out_w,
        height: out_h,
        rgba,
    })
}

fn resolve_crop(
    frame_width: u32,
    frame_height: u32,
    crop: Option<CropRect>,
) -> Result<(u32, u32, u32, u32), PlatformError> {
    let Some(c) = crop else {
        return Ok((0, 0, frame_width, frame_height));
    };
    let cx = u32::try_from(c.x).map_err(|_| capture_err("negative VideoCrop x"))?;
    let cy = u32::try_from(c.y).map_err(|_| capture_err("negative VideoCrop y"))?;
    if c.width == 0 || c.height == 0 {
        return Err(capture_err("empty VideoCrop region"));
    }
    let end_x = cx
        .checked_add(c.width)
        .ok_or_else(|| capture_err("VideoCrop x overflow"))?;
    let end_y = cy
        .checked_add(c.height)
        .ok_or_else(|| capture_err("VideoCrop y overflow"))?;
    if end_x > frame_width || end_y > frame_height {
        return Err(capture_err(format!(
            "VideoCrop ({cx}+{},{cy}+{}) exceeds frame {frame_width}x{frame_height}",
            c.width, c.height
        )));
    }
    Ok((cx, cy, c.width, c.height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bgrx_and_bgra_with_row_stride_padding() {
        // 2x2 BGRx frame with stride = 12 bytes (8 pixel bytes + 4 bytes of 0xAA row padding).
        let raw = [
            10, 20, 30, 0x00, 40, 50, 60, 0x77, 0xAA, 0xAA, 0xAA, 0xAA, // row 0
            70, 80, 90, 0x12, 100, 110, 120, 0x34, 0xAA, 0xAA, 0xAA, 0xAA, // row 1
        ];
        let frame =
            convert_spa_frame_to_rgba(VideoFormat::BGRx, 2, 2, 12, None, &raw).expect("BGRx->RGBA");
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(frame.rgba.len(), 16);
        assert_eq!(frame.pixel(0, 0), Some([30, 20, 10, 0xFF]));
        assert_eq!(frame.pixel(1, 0), Some([60, 50, 40, 0xFF]));
        assert_eq!(frame.pixel(0, 1), Some([90, 80, 70, 0xFF]));
        assert_eq!(frame.pixel(1, 1), Some([120, 110, 100, 0xFF]));

        let bgra =
            convert_spa_frame_to_rgba(VideoFormat::BGRA, 2, 2, 12, None, &raw).expect("BGRA->RGBA");
        assert_eq!(bgra, frame);
    }

    #[test]
    fn converts_rgbx_and_rgba_with_video_crop_and_stride() {
        // 4x3 RGBx buffer with stride = 20 bytes (16 pixel bytes + 4 padding bytes).
        let mut raw = vec![0xEE_u8; 3 * 20];
        for y in 0_u8..3 {
            for x in 0_u8..4 {
                let off = usize::from(y) * 20 + usize::from(x) * 4;
                raw[off..off + 4].copy_from_slice(&[x * 10 + 1, y * 20 + 2, x + y, 0x05]);
            }
        }
        let crop = Some(CropRect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        });
        let frame = convert_spa_frame_to_rgba(VideoFormat::RGBx, 4, 3, 20, crop, &raw)
            .expect("cropped RGBx->RGBA");
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(frame.rgba.len(), 2 * 2 * 4);
        assert_eq!(frame.pixel(0, 0), Some([11, 22, 2, 0xFF]));
        assert_eq!(frame.pixel(1, 0), Some([21, 22, 3, 0xFF]));
        assert_eq!(frame.pixel(0, 1), Some([11, 42, 3, 0xFF]));
        assert_eq!(frame.pixel(1, 1), Some([21, 42, 4, 0xFF]));

        let rgba = convert_spa_frame_to_rgba(VideoFormat::RGBA, 4, 3, 20, crop, &raw)
            .expect("cropped RGBA->RGBA");
        assert_eq!(rgba, frame);
    }

    #[test]
    fn rejects_invalid_formats_strides_buffers_and_crops() {
        let buf = [0_u8; 16];
        assert!(convert_spa_frame_to_rgba(VideoFormat::I420, 2, 2, 8, None, &buf).is_err());
        assert!(convert_spa_frame_to_rgba(VideoFormat::BGRx, 0, 2, 8, None, &buf).is_err());
        assert!(convert_spa_frame_to_rgba(VideoFormat::BGRx, 2, 2, -8, None, &buf).is_err());
        assert!(convert_spa_frame_to_rgba(VideoFormat::BGRx, 2, 2, 4, None, &buf).is_err());
        assert!(convert_spa_frame_to_rgba(VideoFormat::BGRx, 2, 2, 8, None, &buf[..12]).is_err());
        let bad_crop = Some(CropRect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        });
        assert!(convert_spa_frame_to_rgba(VideoFormat::BGRx, 2, 2, 8, bad_crop, &buf).is_err());
    }
}
