//! Hardware and software H.264/H.265 video codec pipelines and capability probes.
//!
//! * **Software fallback (`openh264` 0.9.10, BSD-2-Clause):** cross-platform H.264 encode/decode up
//!   to 4K (`3840x2160`), RGBA8 <-> YUV I420 conversion, `Fastest` / `Smooth` / `Steady` tuning,
//!   and explicit IDR keyframe forcing (`force_keyframe`).
//! * **Linux (`linux`):** VA-API device/capability probing (`/dev/dri/renderD*` + `vainfo` /
//!   `ffmpeg -hwaccels`) and `ffmpeg` VA-API H.264/HEVC pipe encoder/decoder.
//! * **Windows (`windows`):** `MediaFoundation` hardware MFT enumeration (`MFTEnumEx` for H.264 /
//!   HEVC) and `IMFTransform` encode/decode pipeline.
//! * **macOS (`macos`):** `VideoToolbox` hardware encoder/decoder enumeration and
//!   `VTCompressionSession` / `VTDecompressionSession` pipeline.

use konnext_proto::media::{
    MAX_VIDEO_HEIGHT, MAX_VIDEO_WIDTH, StreamPlaybackMode, VideoCodec, VideoFrameMeta,
    VideoKeyframeRequest, VideoStreamConfig, negotiate_video_codec,
};
use konnext_proto::screen::MAX_FRAME_PAYLOAD_BYTES;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};
use uuid::Uuid;

use crate::error::PlatformError;
use crate::screen_capture::CapturedFrame;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub mod software;
#[cfg(target_os = "windows")]
pub mod windows;

pub(crate) fn codec_err(msg: impl Into<String>) -> PlatformError {
    PlatformError::DisplayKvm(format!("video codec: {}", msg.into()))
}

/// Active backend kind reported in telemetry and `Debug` diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodecBackendKind {
    OpenH264Software,
    VaApi,
    MediaFoundation,
    VideoToolbox,
    RawPassthrough,
}

/// Hardware encode/decode availability pair for a single codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodecDirections {
    pub encode: bool,
    pub decode: bool,
}

impl VideoCodecBackendKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenH264Software => "openh264",
            Self::VaApi => "vaapi",
            Self::MediaFoundation => "mediafoundation",
            Self::VideoToolbox => "videotoolbox",
            Self::RawPassthrough => "raw-rgba8",
        }
    }

    #[must_use]
    pub const fn is_hardware(self) -> bool {
        matches!(
            self,
            Self::VaApi | Self::MediaFoundation | Self::VideoToolbox
        )
    }
}

/// Probed codec and hardware acceleration capabilities for the current host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecCapabilities {
    pub backend: VideoCodecBackendKind,
    pub backend_name: String,
    pub hardware_accelerated: bool,
    pub supported_codecs: Vec<VideoCodec>,
    pub max_width: u32,
    pub max_height: u32,
    pub active_encoders: Vec<String>,
}

/// Bitrate, GOP interval, and encoder complexity derived from [`StreamPlaybackMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybackTuning {
    pub mode: StreamPlaybackMode,
    pub target_bitrate_bps: u32,
    pub keyframe_interval_frames: u32,
    pub max_fps: u8,
    pub low_latency: bool,
    pub complexity_level: u8,
}

impl PlaybackTuning {
    /// Compute bitrate, keyframe cadence, and encoder complexity for `mode` at `width`x`height`.
    #[must_use]
    pub fn for_mode(mode: StreamPlaybackMode, width: u32, height: u32, max_fps: u8) -> Self {
        let fps = u32::from(max_fps.clamp(1, 240));
        let pixels = u64::from(width.max(1)).saturating_mul(u64::from(height.max(1)));
        let ref_1080p = 1_920u64 * 1_080u64;
        let (base_bps, floor_bps, ceiling_bps, gop_secs, low_latency, complexity_level) = match mode
        {
            StreamPlaybackMode::Fastest => {
                (4_000_000u64, 600_000u64, 14_000_000u64, 1u32, true, 0u8)
            }
            StreamPlaybackMode::Smooth => {
                (8_000_000u64, 1_200_000u64, 22_000_000u64, 2u32, true, 1u8)
            }
            StreamPlaybackMode::Steady => {
                (14_000_000u64, 2_000_000u64, 32_000_000u64, 3u32, false, 2u8)
            }
        };
        let scaled = base_bps
            .saturating_mul(pixels)
            .checked_div(ref_1080p)
            .unwrap_or(base_bps)
            .clamp(floor_bps, ceiling_bps);
        let target_bitrate_bps = u32::try_from(scaled).unwrap_or(14_000_000);
        Self {
            mode,
            target_bitrate_bps,
            keyframe_interval_frames: fps.saturating_mul(gop_secs).clamp(15, 600),
            max_fps: max_fps.clamp(1, 240),
            low_latency,
            complexity_level,
        }
    }
}

/// Planar YUV 4:2:0 (`I420`) frame buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct I420Frame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

pub(crate) fn validate_even_dimensions(
    width: u32,
    height: u32,
) -> Result<(usize, usize), PlatformError> {
    if width == 0 || height == 0 {
        return Err(codec_err("video dimensions must be positive"));
    }
    if width > MAX_VIDEO_WIDTH || height > MAX_VIDEO_HEIGHT {
        return Err(codec_err(format!(
            "video dimensions {width}x{height} exceed {MAX_VIDEO_WIDTH}x{MAX_VIDEO_HEIGHT}"
        )));
    }
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(codec_err(format!(
            "I420/H.264 requires even dimensions, got {width}x{height}"
        )));
    }
    Ok((width as usize, height as usize))
}

impl I420Frame {
    /// Allocate a zeroed planar I420 buffer for even `width` x `height`.
    pub fn new(width: u32, height: u32) -> Result<Self, PlatformError> {
        let (w, h) = validate_even_dimensions(width, height)?;
        let y_len = w.saturating_mul(h);
        let uv_len = y_len / 4;
        Ok(Self {
            width,
            height,
            y: vec![0; y_len],
            u: vec![128; uv_len],
            v: vec![128; uv_len],
        })
    }

    /// Split tightly packed planar `Y || U || V` bytes (`3 * w * h / 2`) into an [`I420Frame`].
    pub fn from_planar_bytes(width: u32, height: u32, data: &[u8]) -> Result<Self, PlatformError> {
        let (w, h) = validate_even_dimensions(width, height)?;
        let y_len = w.saturating_mul(h);
        let uv_len = y_len / 4;
        let expected = y_len + uv_len * 2;
        if data.len() != expected {
            return Err(codec_err(format!(
                "I420 buffer length {} does not match {expected} for {width}x{height}",
                data.len()
            )));
        }
        Ok(Self {
            width,
            height,
            y: data[..y_len].to_vec(),
            u: data[y_len..y_len + uv_len].to_vec(),
            v: data[y_len + uv_len..].to_vec(),
        })
    }

    /// Pack `Y || U || V` into a single contiguous planar buffer.
    #[must_use]
    pub fn to_planar_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.y.len() + self.u.len() + self.v.len());
        out.extend_from_slice(&self.y);
        out.extend_from_slice(&self.u);
        out.extend_from_slice(&self.v);
        out
    }
}

/// Convert packed `RGBA8` (`width * height * 4` bytes) to planar `I420` (`BT.601` limited range).
pub fn rgba8_to_i420(width: u32, height: u32, rgba: &[u8]) -> Result<I420Frame, PlatformError> {
    let (w, h) = validate_even_dimensions(width, height)?;
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| codec_err("RGBA8 buffer size overflow"))?;
    if rgba.len() != expected {
        return Err(codec_err(format!(
            "RGBA8 buffer length {} does not match {expected} for {width}x{height}",
            rgba.len()
        )));
    }
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        let slice = RgbaSliceU8::new(rgba, (w, h));
        let yuv = YUVBuffer::from_rgba8_source(slice);
        Ok(I420Frame {
            width,
            height,
            y: yuv.y().to_vec(),
            u: yuv.u().to_vec(),
            v: yuv.v().to_vec(),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let mut y = Vec::with_capacity(w * h);
        let mut u = Vec::with_capacity((w * h) / 4);
        let mut v = Vec::with_capacity((w * h) / 4);
        for row in 0..h {
            let row_slice = &rgba[row * w * 4..(row + 1) * w * 4];
            for px in row_slice.chunks_exact(4) {
                let (r, g, b) = (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
                let y_val = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                y.push(u8::try_from(y_val.clamp(0, 255)).unwrap_or(u8::MAX));
            }
        }
        for row in (0..h).step_by(2) {
            let row0 = &rgba[row * w * 4..(row + 1) * w * 4];
            let row1 = &rgba[(row + 1) * w * 4..(row + 2) * w * 4];
            for col in (0..w).step_by(2) {
                let mut sum_r = 0i32;
                let mut sum_g = 0i32;
                let mut sum_b = 0i32;
                for src in [&row0[col * 4..col * 4 + 8], &row1[col * 4..col * 4 + 8]] {
                    for px in src.chunks_exact(4) {
                        sum_r += i32::from(px[0]);
                        sum_g += i32::from(px[1]);
                        sum_b += i32::from(px[2]);
                    }
                }
                let (r, g, b) = ((sum_r + 2) / 4, (sum_g + 2) / 4, (sum_b + 2) / 4);
                let cb = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let cr = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                u.push(u8::try_from(cb.clamp(0, 255)).unwrap_or(u8::MAX));
                v.push(u8::try_from(cr.clamp(0, 255)).unwrap_or(u8::MAX));
            }
        }
        Ok(I420Frame {
            width,
            height,
            y,
            u,
            v,
        })
    }
}

/// Convert planar `I420` (`BT.601` limited range) to tightly packed `RGBA8` with opaque alpha.
pub fn i420_to_rgba8(frame: &I420Frame) -> Result<Vec<u8>, PlatformError> {
    let (width_px, height_px) = validate_even_dimensions(frame.width, frame.height)?;
    let y_len = width_px.saturating_mul(height_px);
    let uv_len = y_len / 4;
    if frame.y.len() != y_len || frame.u.len() != uv_len || frame.v.len() != uv_len {
        return Err(codec_err("I420 plane sizes do not match frame dimensions"));
    }
    let mut out = vec![0u8; y_len * 4];
    let half_w = width_px / 2;
    for row in 0..height_px {
        let y_row = &frame.y[row * width_px..(row + 1) * width_px];
        let chroma_offset = (row / 2) * half_w;
        let blue_diff_row = &frame.u[chroma_offset..chroma_offset + half_w];
        let red_diff_row = &frame.v[chroma_offset..chroma_offset + half_w];
        let dst_row = &mut out[row * width_px * 4..(row + 1) * width_px * 4];
        for col in 0..width_px {
            let y_val = i32::from(y_row[col]) - 16;
            let blue_diff = i32::from(blue_diff_row[col / 2]) - 128;
            let red_diff = i32::from(red_diff_row[col / 2]) - 128;
            let luma_scaled = 298 * y_val + 128;
            let red = ((luma_scaled + 409 * red_diff) >> 8).clamp(0, 255);
            let green = ((luma_scaled - 100 * blue_diff - 208 * red_diff) >> 8).clamp(0, 255);
            let blue = ((luma_scaled + 516 * blue_diff) >> 8).clamp(0, 255);
            let at = col * 4;
            dst_row[at] = u8::try_from(red).unwrap_or(u8::MAX);
            dst_row[at + 1] = u8::try_from(green).unwrap_or(u8::MAX);
            dst_row[at + 2] = u8::try_from(blue).unwrap_or(u8::MAX);
            dst_row[at + 3] = 0xFF;
        }
    }
    Ok(out)
}

/// Convert packed `RGBA8` to `NV12` (`Y` plane followed by interleaved `UV` plane).
#[cfg(any(test, target_os = "windows", target_os = "macos"))]
pub(crate) fn rgba8_to_nv12(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, PlatformError> {
    let i420 = rgba8_to_i420(width, height, rgba)?;
    let mut nv12 = Vec::with_capacity(i420.y.len() + i420.u.len() * 2);
    nv12.extend_from_slice(&i420.y);
    for (&u, &v) in i420.u.iter().zip(&i420.v) {
        nv12.push(u);
        nv12.push(v);
    }
    Ok(nv12)
}

/// Convert `NV12` (`Y` plane + interleaved `UV` plane) to tightly packed `RGBA8`.
#[cfg(any(test, target_os = "windows", target_os = "macos"))]
pub(crate) fn nv12_to_rgba8(
    width: u32,
    height: u32,
    y_plane: &[u8],
    y_stride: usize,
    uv_plane: &[u8],
    uv_stride: usize,
) -> Result<Vec<u8>, PlatformError> {
    let (width_px, height_px) = validate_even_dimensions(width, height)?;
    if y_stride < width_px || uv_stride < width_px {
        return Err(codec_err("NV12 stride smaller than width"));
    }
    let req_y = (height_px - 1)
        .saturating_mul(y_stride)
        .saturating_add(width_px);
    let req_uv = (height_px / 2 - 1)
        .saturating_mul(uv_stride)
        .saturating_add(width_px);
    if y_plane.len() < req_y || uv_plane.len() < req_uv {
        return Err(codec_err("NV12 buffer smaller than dimensions"));
    }
    let mut luma = Vec::with_capacity(width_px * height_px);
    for row in 0..height_px {
        luma.extend_from_slice(&y_plane[row * y_stride..row * y_stride + width_px]);
    }
    let uv_len = (width_px * height_px) / 4;
    let mut blue_diff = Vec::with_capacity(uv_len);
    let mut red_diff = Vec::with_capacity(uv_len);
    for row in 0..height_px / 2 {
        let pair_row = &uv_plane[row * uv_stride..row * uv_stride + width_px];
        for &[cb, cr] in pair_row.as_chunks::<2>().0 {
            blue_diff.push(cb);
            red_diff.push(cr);
        }
    }
    i420_to_rgba8(&I420Frame {
        width,
        height,
        y: luma,
        u: blue_diff,
        v: red_diff,
    })
}

/// Split an Annex B byte stream into NAL unit slices (excluding 3/4-byte start codes).
#[must_use]
pub fn annexb_nal_units(bitstream: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let mut i = 0;
    let mut nal_start: Option<usize> = None;

    while i < bitstream.len() {
        let sc_len = if i + 3 <= bitstream.len() && bitstream[i..i + 3] == [0, 0, 1] {
            3
        } else if i + 4 <= bitstream.len() && bitstream[i..i + 4] == [0, 0, 0, 1] {
            4
        } else {
            0
        };
        if sc_len > 0 {
            if let Some(start) = nal_start
                && start < i
            {
                nals.push(&bitstream[start..i]);
            }
            i += sc_len;
            nal_start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(start) = nal_start
        && start < bitstream.len()
    {
        nals.push(&bitstream[start..]);
    }
    nals
}

/// Extract H.264 NAL unit types (`nal[0] & 0x1F`) from an Annex B stream.
#[must_use]
pub fn annexb_nal_types(bitstream: &[u8]) -> Vec<u8> {
    annexb_nal_units(bitstream)
        .into_iter()
        .filter_map(|nal| nal.first().map(|b| b & 0x1F))
        .collect()
}

/// Return `true` when `bitstream` contains an IDR/random-access frame for `codec`.
#[must_use]
pub fn annexb_contains_idr(codec: VideoCodec, bitstream: &[u8]) -> bool {
    match codec {
        VideoCodec::RawRgba8 => !bitstream.is_empty(),
        VideoCodec::H264 => annexb_nal_types(bitstream).contains(&5),
        VideoCodec::Hevc => annexb_nal_units(bitstream).into_iter().any(|nal| {
            nal.first()
                .is_some_and(|b| matches!((b >> 1) & 0x3F, 19..=21))
        }),
    }
}

/// Convert 4-byte length-prefixed AVCC/HVCC NAL payload plus parameter sets into Annex B.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn avcc_to_annexb(data: &[u8], param_sets: &[&[u8]]) -> Result<Vec<u8>, PlatformError> {
    let mut out = Vec::with_capacity(data.len() + param_sets.len() * 32);
    for ps in param_sets {
        if !ps.is_empty() {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(ps);
        }
    }
    let mut offset = 0usize;
    while offset < data.len() {
        let len_bytes: [u8; 4] = data
            .get(offset..offset + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| codec_err("truncated AVCC/HVCC NAL length prefix"))?;
        offset += 4;
        let nal_len = u32::from_be_bytes(len_bytes) as usize;
        let nal = data
            .get(offset..offset + nal_len)
            .ok_or_else(|| codec_err("AVCC/HVCC NAL length exceeds packet buffer"))?;
        offset += nal_len;
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    Ok(out)
}

/// Convert Annex B NAL units into `(parameter_sets, length_prefixed_payload)` for AVCC/HVCC.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn split_annexb_for_mp4(codec: VideoCodec, bitstream: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut params = Vec::new();
    let mut frame_nals = Vec::new();
    for nal in annexb_nal_units(bitstream) {
        let Some(&first) = nal.first() else {
            continue;
        };
        let is_param = match codec {
            VideoCodec::H264 => matches!(first & 0x1F, 7 | 8),
            VideoCodec::Hevc => matches!((first >> 1) & 0x3F, 32..=34),
            VideoCodec::RawRgba8 => false,
        };
        if is_param {
            params.push(nal.to_vec());
        } else if let Ok(len) = u32::try_from(nal.len()) {
            frame_nals.extend_from_slice(&len.to_be_bytes());
            frame_nals.extend_from_slice(nal);
        }
    }
    (params, frame_nals)
}

/// Probe hardware and software video codec capabilities on the running OS.
#[must_use]
pub fn probe_codec_capabilities() -> CodecCapabilities {
    #[cfg(target_os = "linux")]
    {
        let va = linux::probe_vaapi();
        if va.h264.encode || va.hevc.encode {
            let mut supported = Vec::new();
            if va.hevc.encode && va.hevc.decode {
                supported.push(VideoCodec::Hevc);
            }
            supported.push(VideoCodec::H264);
            supported.push(VideoCodec::RawRgba8);
            let mut encoders = va.encoder_names;
            encoders.push("openh264-0.9.10".to_string());
            return CodecCapabilities {
                backend: VideoCodecBackendKind::VaApi,
                backend_name: format!("vaapi+openh264 ({})", encoders.join(", ")),
                hardware_accelerated: true,
                supported_codecs: supported,
                max_width: MAX_VIDEO_WIDTH,
                max_height: MAX_VIDEO_HEIGHT,
                active_encoders: encoders,
            };
        }
    }

    #[cfg(target_os = "windows")]
    {
        let mf = windows::probe_media_foundation();
        if mf.h264.encode || mf.hevc.encode {
            let mut supported = Vec::new();
            if mf.hevc.encode && mf.hevc.decode {
                supported.push(VideoCodec::Hevc);
            }
            supported.push(VideoCodec::H264);
            supported.push(VideoCodec::RawRgba8);
            let mut encoders = mf.encoder_names;
            encoders.push("openh264-0.9.10".to_string());
            return CodecCapabilities {
                backend: VideoCodecBackendKind::MediaFoundation,
                backend_name: format!("mediafoundation ({})", encoders.join(", ")),
                hardware_accelerated: true,
                supported_codecs: supported,
                max_width: MAX_VIDEO_WIDTH,
                max_height: MAX_VIDEO_HEIGHT,
                active_encoders: encoders,
            };
        }
    }

    #[cfg(target_os = "macos")]
    {
        let vt = macos::probe_video_toolbox();
        if vt.h264.encode || vt.hevc.encode {
            let mut supported = Vec::new();
            if vt.hevc.encode && vt.hevc.decode {
                supported.push(VideoCodec::Hevc);
            }
            supported.push(VideoCodec::H264);
            supported.push(VideoCodec::RawRgba8);
            let mut encoders = vt.encoder_names;
            encoders.push("openh264-0.9.10".to_string());
            return CodecCapabilities {
                backend: VideoCodecBackendKind::VideoToolbox,
                backend_name: format!("videotoolbox ({})", encoders.join(", ")),
                hardware_accelerated: true,
                supported_codecs: supported,
                max_width: 4096,
                max_height: 2160,
                active_encoders: encoders,
            };
        }
    }

    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        CodecCapabilities {
            backend: VideoCodecBackendKind::OpenH264Software,
            backend_name: "openh264-0.9.10".to_string(),
            hardware_accelerated: false,
            supported_codecs: vec![VideoCodec::H264, VideoCodec::RawRgba8],
            max_width: 3840,
            max_height: 2160,
            active_encoders: vec!["openh264-0.9.10".to_string()],
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        CodecCapabilities {
            backend: VideoCodecBackendKind::RawPassthrough,
            backend_name: "raw-rgba8".to_string(),
            hardware_accelerated: false,
            supported_codecs: vec![VideoCodec::RawRgba8],
            max_width: 3840,
            max_height: 2160,
            active_encoders: vec!["raw-rgba8".to_string()],
        }
    }
}

/// Ordered list of codecs supported by this host.
#[must_use]
pub fn probe_supported_codecs() -> Vec<VideoCodec> {
    probe_codec_capabilities().supported_codecs
}

/// Validate `config` and pick the highest-priority supported codec.
pub fn negotiate_stream_codec(config: &VideoStreamConfig) -> Result<VideoCodec, PlatformError> {
    config.validate()?;
    let supported = probe_supported_codecs();
    Ok(negotiate_video_codec(&config.preferred_codecs, &supported))
}

/// Output of encoding one video frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedVideoPacket {
    pub codec: VideoCodec,
    pub backend: VideoCodecBackendKind,
    pub backend_name: String,
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    pub payload: Vec<u8>,
}

impl EncodedVideoPacket {
    /// Package this encoded packet with its validated [`VideoFrameMeta`] and `BLAKE3` digest.
    pub fn into_meta(
        self,
        stream_id: Uuid,
        seq: u64,
        timestamp_ms: u64,
    ) -> Result<(VideoFrameMeta, Vec<u8>), PlatformError> {
        let payload_len = u32::try_from(self.payload.len())
            .map_err(|_| codec_err("encoded frame payload exceeds u32"))?;
        if payload_len > MAX_FRAME_PAYLOAD_BYTES {
            return Err(codec_err(format!(
                "encoded frame payload ({payload_len} bytes) exceeds MAX_FRAME_PAYLOAD_BYTES ({MAX_FRAME_PAYLOAD_BYTES})"
            )));
        }
        let meta = VideoFrameMeta {
            stream_id,
            seq,
            codec: self.codec,
            keyframe: self.keyframe,
            width: self.width,
            height: self.height,
            timestamp_ms,
            payload_len,
            blake3_hash: *blake3::hash(&self.payload).as_bytes(),
        };
        meta.validate()?;
        Ok((meta, self.payload))
    }
}

/// Decoded `RGBA8` frame plus backend telemetry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub backend: VideoCodecBackendKind,
    pub backend_name: String,
}

impl DecodedVideoFrame {
    #[must_use]
    pub fn into_captured_frame(self) -> CapturedFrame {
        CapturedFrame {
            width: self.width,
            height: self.height,
            rgba: self.rgba,
        }
    }
}

/// Constant-time `BLAKE3` and bounds verification for a received [`VideoFrameMeta`] + payload.
#[must_use]
pub fn verify_video_frame(meta: &VideoFrameMeta, payload: &[u8]) -> bool {
    meta.validate().is_ok()
        && u32::try_from(payload.len()).is_ok_and(|len| len == meta.payload_len)
        && blake3::hash(payload) == blake3::Hash::from_bytes(meta.blake3_hash)
}

enum EncoderInner {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    OpenH264(Box<software::OpenH264Encoder>),
    Raw,
    #[cfg(target_os = "linux")]
    VaApi(linux::VaApiEncoder),
    #[cfg(target_os = "windows")]
    MediaFoundation(windows::MediaFoundationEncoder),
    #[cfg(target_os = "macos")]
    VideoToolbox(macos::VideoToolboxEncoder),
}

/// Cross-platform H.264/H.265 video encoder with hardware acceleration and `openh264` fallback.
pub struct VideoEncoder {
    codec: VideoCodec,
    mode: StreamPlaybackMode,
    inner: EncoderInner,
}

impl VideoEncoder {
    /// Construct an encoder for `codec`, preferring in-process OS hardware where available and
    /// falling back to BSD `openh264` for H.264.
    pub fn new(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
    ) -> Result<Self, PlatformError> {
        Self::with_backend_preference(codec, mode, max_fps, true)
    }

    /// Construct an explicit `openh264` software encoder (or `RawRgba8` passthrough).
    pub fn software(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
    ) -> Result<Self, PlatformError> {
        Self::with_backend_preference(codec, mode, max_fps, false)
    }

    /// Construct an encoder choosing hardware (`prefer_hardware = true`) or software fallback.
    pub fn with_backend_preference(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
        prefer_hardware: bool,
    ) -> Result<Self, PlatformError> {
        let inner = match codec {
            VideoCodec::RawRgba8 => EncoderInner::Raw,
            VideoCodec::H264 => Self::open_h264(mode, max_fps, prefer_hardware)?,
            VideoCodec::Hevc => {
                if !prefer_hardware {
                    return Err(codec_err(
                        "software-only HEVC encoder is not bundled; use hardware backend or H264",
                    ));
                }
                Self::open_hevc(mode, max_fps)?
            }
        };
        Ok(Self { codec, mode, inner })
    }

    /// Negotiate codec and tuning directly from a validated [`VideoStreamConfig`].
    pub fn from_config(config: &VideoStreamConfig) -> Result<Self, PlatformError> {
        let codec = negotiate_stream_codec(config)?;
        Self::new(codec, config.playback_mode, config.max_fps)
    }

    fn open_h264(
        mode: StreamPlaybackMode,
        max_fps: u8,
        prefer_hardware: bool,
    ) -> Result<EncoderInner, PlatformError> {
        let _ = (mode, max_fps, prefer_hardware);
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            if prefer_hardware {
                #[cfg(target_os = "macos")]
                if let Ok(vt) = macos::VideoToolboxEncoder::new(VideoCodec::H264, mode, max_fps) {
                    return Ok(EncoderInner::VideoToolbox(vt));
                }
                #[cfg(target_os = "windows")]
                if let Ok(mf) =
                    windows::MediaFoundationEncoder::new(VideoCodec::H264, mode, max_fps)
                {
                    return Ok(EncoderInner::MediaFoundation(mf));
                }
                // Note: Linux VA-API CLI `ffmpeg` buffers one frame in streaming pipes, so default
                // synchronous H.264 uses in-process `openh264` while `linux::VaApiEncoder` remains
                // directly available for VA-API H.264/HEVC pipelines.
            }
            Ok(EncoderInner::OpenH264(Box::new(
                software::OpenH264Encoder::new(mode, max_fps)?,
            )))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Err(codec_err(
                "H.264 software encoding requires desktop openh264 or mobile MediaCodec/VideoToolbox bridge",
            ))
        }
    }

    fn open_hevc(mode: StreamPlaybackMode, max_fps: u8) -> Result<EncoderInner, PlatformError> {
        let _ = (mode, max_fps);
        #[cfg(target_os = "linux")]
        {
            Ok(EncoderInner::VaApi(linux::VaApiEncoder::new(
                VideoCodec::Hevc,
                mode,
                max_fps,
            )?))
        }
        #[cfg(target_os = "windows")]
        {
            Ok(EncoderInner::MediaFoundation(
                windows::MediaFoundationEncoder::new(VideoCodec::Hevc, mode, max_fps)?,
            ))
        }
        #[cfg(target_os = "macos")]
        {
            Ok(EncoderInner::VideoToolbox(macos::VideoToolboxEncoder::new(
                VideoCodec::Hevc,
                mode,
                max_fps,
            )?))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Err(codec_err(
                "HEVC encoding requires desktop VA-API/MediaFoundation/VideoToolbox or mobile native bridge",
            ))
        }
    }

    #[must_use]
    pub const fn codec(&self) -> VideoCodec {
        self.codec
    }

    #[must_use]
    pub const fn playback_mode(&self) -> StreamPlaybackMode {
        self.mode
    }

    #[must_use]
    pub const fn backend_kind(&self) -> VideoCodecBackendKind {
        match &self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            EncoderInner::OpenH264(_) => VideoCodecBackendKind::OpenH264Software,
            EncoderInner::Raw => VideoCodecBackendKind::RawPassthrough,
            #[cfg(target_os = "linux")]
            EncoderInner::VaApi(_) => VideoCodecBackendKind::VaApi,
            #[cfg(target_os = "windows")]
            EncoderInner::MediaFoundation(_) => VideoCodecBackendKind::MediaFoundation,
            #[cfg(target_os = "macos")]
            EncoderInner::VideoToolbox(_) => VideoCodecBackendKind::VideoToolbox,
        }
    }

    #[must_use]
    pub fn active_backend_name(&self) -> &str {
        match &self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            EncoderInner::OpenH264(enc) => enc.backend_name(),
            EncoderInner::Raw => "raw-rgba8",
            #[cfg(target_os = "linux")]
            EncoderInner::VaApi(enc) => enc.backend_name(),
            #[cfg(target_os = "windows")]
            EncoderInner::MediaFoundation(enc) => enc.backend_name(),
            #[cfg(target_os = "macos")]
            EncoderInner::VideoToolbox(enc) => enc.backend_name(),
        }
    }

    /// Update quality/latency tuning (`Fastest`, `Smooth`, `Steady`) dynamically.
    pub fn set_playback_mode(&mut self, mode: StreamPlaybackMode) {
        self.mode = mode;
        match &mut self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            EncoderInner::OpenH264(enc) => enc.set_playback_mode(mode),
            EncoderInner::Raw => {}
            #[cfg(target_os = "linux")]
            EncoderInner::VaApi(enc) => enc.set_playback_mode(mode),
            #[cfg(target_os = "windows")]
            EncoderInner::MediaFoundation(enc) => enc.set_playback_mode(mode),
            #[cfg(target_os = "macos")]
            EncoderInner::VideoToolbox(enc) => enc.set_playback_mode(mode),
        }
    }

    /// Request an immediate IDR keyframe on the next encoded frame.
    pub fn force_keyframe(&mut self) {
        match &mut self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            EncoderInner::OpenH264(enc) => enc.force_keyframe(),
            EncoderInner::Raw => {}
            #[cfg(target_os = "linux")]
            EncoderInner::VaApi(enc) => enc.force_keyframe(),
            #[cfg(target_os = "windows")]
            EncoderInner::MediaFoundation(enc) => enc.force_keyframe(),
            #[cfg(target_os = "macos")]
            EncoderInner::VideoToolbox(enc) => enc.force_keyframe(),
        }
    }

    /// Handle a [`VideoKeyframeRequest`] control message by forcing an IDR frame.
    pub fn request_keyframe(&mut self, _req: &VideoKeyframeRequest) -> bool {
        self.force_keyframe();
        true
    }

    /// Encode one tightly packed `RGBA8` frame (`width * height * 4` bytes).
    pub fn encode_rgba8(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        timestamp_ms: u64,
    ) -> Result<EncodedVideoPacket, PlatformError> {
        let _ = timestamp_ms;
        match &mut self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            EncoderInner::OpenH264(enc) => enc.encode_rgba8(width, height, rgba, timestamp_ms),
            EncoderInner::Raw => {
                let (w, h) = validate_even_dimensions(width, height)?;
                let expected = w * h * 4;
                if rgba.len() != expected {
                    return Err(codec_err("raw RGBA8 buffer size mismatch"));
                }
                Ok(EncodedVideoPacket {
                    codec: VideoCodec::RawRgba8,
                    backend: VideoCodecBackendKind::RawPassthrough,
                    backend_name: "raw-rgba8".to_string(),
                    keyframe: true,
                    width,
                    height,
                    payload: rgba.to_vec(),
                })
            }
            #[cfg(target_os = "linux")]
            EncoderInner::VaApi(enc) => enc.encode_single_frame(width, height, rgba),
            #[cfg(target_os = "windows")]
            EncoderInner::MediaFoundation(enc) => {
                enc.encode_rgba8(width, height, rgba, timestamp_ms)
            }
            #[cfg(target_os = "macos")]
            EncoderInner::VideoToolbox(enc) => enc.encode_rgba8(width, height, rgba, timestamp_ms),
        }
    }

    /// Encode one `RGBA8` frame and wrap it in a validated [`VideoFrameMeta`] + payload.
    pub fn encode_frame_meta(
        &mut self,
        stream_id: Uuid,
        seq: u64,
        width: u32,
        height: u32,
        rgba: &[u8],
        timestamp_ms: u64,
    ) -> Result<(VideoFrameMeta, Vec<u8>), PlatformError> {
        let pkt = self.encode_rgba8(width, height, rgba, timestamp_ms)?;
        pkt.into_meta(stream_id, seq, timestamp_ms)
    }
}

enum DecoderInner {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    OpenH264(Box<software::OpenH264Decoder>),
    Raw,
    #[cfg(target_os = "linux")]
    VaApi(linux::VaApiDecoder),
    #[cfg(target_os = "windows")]
    MediaFoundation(windows::MediaFoundationDecoder),
    #[cfg(target_os = "macos")]
    VideoToolbox(macos::VideoToolboxDecoder),
}

/// Cross-platform H.264/H.265 video decoder with hardware acceleration and `openh264` fallback.
pub struct VideoDecoder {
    codec: VideoCodec,
    inner: DecoderInner,
}

impl VideoDecoder {
    /// Construct a decoder for `codec`, preferring hardware where available and falling back to
    /// `openh264` for H.264.
    pub fn new(codec: VideoCodec) -> Result<Self, PlatformError> {
        Self::with_backend_preference(codec, true)
    }

    /// Construct an explicit `openh264` software decoder (or `RawRgba8` passthrough).
    pub fn software(codec: VideoCodec) -> Result<Self, PlatformError> {
        Self::with_backend_preference(codec, false)
    }

    /// Construct a decoder choosing hardware (`prefer_hardware = true`) or software fallback.
    pub fn with_backend_preference(
        codec: VideoCodec,
        prefer_hardware: bool,
    ) -> Result<Self, PlatformError> {
        let inner = match codec {
            VideoCodec::RawRgba8 => DecoderInner::Raw,
            VideoCodec::H264 => Self::open_h264(prefer_hardware)?,
            VideoCodec::Hevc => {
                if !prefer_hardware {
                    return Err(codec_err(
                        "software-only HEVC decoder is not bundled; use hardware backend or H264",
                    ));
                }
                Self::open_hevc()?
            }
        };
        Ok(Self { codec, inner })
    }

    fn open_h264(prefer_hardware: bool) -> Result<DecoderInner, PlatformError> {
        let _ = prefer_hardware;
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            if prefer_hardware {
                #[cfg(target_os = "macos")]
                if let Ok(vt) = macos::VideoToolboxDecoder::new(VideoCodec::H264) {
                    return Ok(DecoderInner::VideoToolbox(vt));
                }
                #[cfg(target_os = "windows")]
                if let Ok(mf) = windows::MediaFoundationDecoder::new(VideoCodec::H264) {
                    return Ok(DecoderInner::MediaFoundation(mf));
                }
            }
            Ok(DecoderInner::OpenH264(Box::new(
                software::OpenH264Decoder::new()?,
            )))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Err(codec_err(
                "H.264 software decoding requires desktop openh264 or mobile MediaCodec/VideoToolbox bridge",
            ))
        }
    }

    fn open_hevc() -> Result<DecoderInner, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            Ok(DecoderInner::VaApi(linux::VaApiDecoder::new(
                VideoCodec::Hevc,
            )?))
        }
        #[cfg(target_os = "windows")]
        {
            Ok(DecoderInner::MediaFoundation(
                windows::MediaFoundationDecoder::new(VideoCodec::Hevc)?,
            ))
        }
        #[cfg(target_os = "macos")]
        {
            Ok(DecoderInner::VideoToolbox(macos::VideoToolboxDecoder::new(
                VideoCodec::Hevc,
            )?))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Err(codec_err(
                "HEVC decoding requires desktop VA-API/MediaFoundation/VideoToolbox or mobile native bridge",
            ))
        }
    }

    #[must_use]
    pub const fn codec(&self) -> VideoCodec {
        self.codec
    }

    #[must_use]
    pub const fn backend_kind(&self) -> VideoCodecBackendKind {
        match &self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            DecoderInner::OpenH264(_) => VideoCodecBackendKind::OpenH264Software,
            DecoderInner::Raw => VideoCodecBackendKind::RawPassthrough,
            #[cfg(target_os = "linux")]
            DecoderInner::VaApi(_) => VideoCodecBackendKind::VaApi,
            #[cfg(target_os = "windows")]
            DecoderInner::MediaFoundation(_) => VideoCodecBackendKind::MediaFoundation,
            #[cfg(target_os = "macos")]
            DecoderInner::VideoToolbox(_) => VideoCodecBackendKind::VideoToolbox,
        }
    }

    #[must_use]
    pub fn active_backend_name(&self) -> &str {
        match &self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            DecoderInner::OpenH264(dec) => dec.backend_name(),
            DecoderInner::Raw => "raw-rgba8",
            #[cfg(target_os = "linux")]
            DecoderInner::VaApi(dec) => dec.backend_name(),
            #[cfg(target_os = "windows")]
            DecoderInner::MediaFoundation(dec) => dec.backend_name(),
            #[cfg(target_os = "macos")]
            DecoderInner::VideoToolbox(dec) => dec.backend_name(),
        }
    }

    /// Decode one compressed Annex B packet (or raw frame) into `RGBA8`.
    pub fn decode(
        &mut self,
        payload: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Option<DecodedVideoFrame>, PlatformError> {
        if payload.is_empty() {
            return Err(codec_err("empty video payload"));
        }
        match &mut self.inner {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            DecoderInner::OpenH264(dec) => dec.decode(payload),
            DecoderInner::Raw => {
                let (w, h) = validate_even_dimensions(width, height)?;
                if payload.len() != w * h * 4 {
                    return Err(codec_err("raw RGBA8 payload length mismatch"));
                }
                Ok(Some(DecodedVideoFrame {
                    width,
                    height,
                    rgba: payload.to_vec(),
                    backend: VideoCodecBackendKind::RawPassthrough,
                    backend_name: "raw-rgba8".to_string(),
                }))
            }
            #[cfg(target_os = "linux")]
            DecoderInner::VaApi(dec) => dec.decode_frame(width, height, payload).map(Some),
            #[cfg(target_os = "windows")]
            DecoderInner::MediaFoundation(dec) => dec.decode(payload, width, height),
            #[cfg(target_os = "macos")]
            DecoderInner::VideoToolbox(dec) => dec.decode(payload, width, height),
        }
    }

    /// Verify [`VideoFrameMeta`] bounds and constant-time `BLAKE3` hash before decoding.
    pub fn decode_meta(
        &mut self,
        meta: &VideoFrameMeta,
        payload: &[u8],
    ) -> Result<Option<DecodedVideoFrame>, PlatformError> {
        meta.validate()?;
        if meta.codec != self.codec {
            return Err(codec_err(format!(
                "codec mismatch: decoder expects {:?}, packet is {:?}",
                self.codec, meta.codec
            )));
        }
        if !verify_video_frame(meta, payload) {
            return Err(codec_err(
                "video frame payload failed length or BLAKE3 integrity check",
            ));
        }
        self.decode(payload, meta.width, meta.height)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        VideoCodec, annexb_contains_idr, annexb_nal_types, avcc_to_annexb, nv12_to_rgba8,
        rgba8_to_nv12, split_annexb_for_mp4,
    };

    #[test]
    fn nv12_and_annexb_avcc_helpers_round_trip_cleanly() {
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 {
            rgba.extend_from_slice(&[220, 40, 30, 0xFF]);
        }
        let nv12 = rgba8_to_nv12(16, 16, &rgba).expect("rgba8_to_nv12");
        assert_eq!(nv12.len(), 16 * 16 * 3 / 2);
        let back =
            nv12_to_rgba8(16, 16, &nv12[..256], 16, &nv12[256..], 16).expect("nv12_to_rgba8");
        assert_eq!(back.len(), rgba.len());
        assert!(back[0] > 170 && back[1] < 80 && back[2] < 80 && back[3] == 0xFF);

        // Annex B <-> AVCC round-trip for H.264 SPS + PPS + IDR.
        let sps = [0x67u8, 0x42, 0x00, 0x1E];
        let pps = [0x68u8, 0xCE, 0x3C, 0x80];
        let idr = [0x65u8, 0x88, 0x84, 0x21];
        let mut avcc = Vec::new();
        avcc.extend_from_slice(&(u32::try_from(idr.len()).unwrap()).to_be_bytes());
        avcc.extend_from_slice(&idr);
        let annexb = avcc_to_annexb(&avcc, &[&sps, &pps]).expect("avcc_to_annexb");
        assert!(annexb_contains_idr(VideoCodec::H264, &annexb));
        assert_eq!(annexb_nal_types(&annexb), vec![7, 8, 5]);

        let (params, mp4_payload) = split_annexb_for_mp4(VideoCodec::H264, &annexb);
        assert_eq!(params, vec![sps.to_vec(), pps.to_vec()]);
        assert_eq!(mp4_payload, avcc);

        // HEVC VPS/SPS/PPS/IDR detection.
        let hevc_vps = [0x40u8, 0x01, 0x0C]; // NAL type 32
        let hevc_idr = [0x26u8, 0x01, 0xAF]; // NAL type 19 (IDR_W_RADL)
        let mut hevc_stream = Vec::new();
        hevc_stream.extend_from_slice(&[0, 0, 0, 1]);
        hevc_stream.extend_from_slice(&hevc_vps);
        hevc_stream.extend_from_slice(&[0, 0, 0, 1]);
        hevc_stream.extend_from_slice(&hevc_idr);
        assert!(annexb_contains_idr(VideoCodec::Hevc, &hevc_stream));
        let (hevc_params, _) = split_annexb_for_mp4(VideoCodec::Hevc, &hevc_stream);
        assert_eq!(hevc_params, vec![hevc_vps.to_vec()]);
    }
}
