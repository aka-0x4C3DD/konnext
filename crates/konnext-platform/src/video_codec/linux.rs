//! Linux VA-API (`/dev/dri/renderD*` + `vainfo` / `ffmpeg -hwaccels`) probe and pipeline.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use konnext_proto::media::{StreamPlaybackMode, VideoCodec};

use super::{
    CodecDirections, DecodedVideoFrame, EncodedVideoPacket, PlaybackTuning, VideoCodecBackendKind,
    annexb_contains_idr, codec_err, validate_even_dimensions,
};
use crate::error::PlatformError;

/// Discovered Linux VA-API render nodes and H.264/HEVC capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaApiProbe {
    pub render_nodes: Vec<PathBuf>,
    pub vainfo_available: bool,
    pub ffmpeg_vaapi_hwaccel: bool,
    pub h264: CodecDirections,
    pub hevc: CodecDirections,
    pub encoder_names: Vec<String>,
}

fn find_render_nodes() -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes: Vec<(u32, PathBuf)> = dir
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let n: u32 = name.strip_prefix("renderD")?.parse().ok()?;
            let path = entry.path();
            OpenOptions::new().read(true).write(true).open(&path).ok()?;
            Some((n, path))
        })
        .collect();
    nodes.sort_by_key(|(n, _)| *n);
    nodes.into_iter().map(|(_, p)| p).collect()
}

fn probe_vainfo(node: &PathBuf) -> (bool, bool, bool, bool, bool) {
    let Ok(out) = Command::new("vainfo")
        .arg("--display")
        .arg("drm")
        .arg("--device")
        .arg(node)
        .output()
    else {
        return (false, false, false, false, false);
    };
    if !out.status.success() {
        return (true, false, false, false, false);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let h264_enc = text.contains("VAProfileH264") && text.contains("VAEntrypointEncSlice");
    let hevc_enc = text.contains("VAProfileHEVC") && text.contains("VAEntrypointEncSlice");
    let h264_dec = text.contains("VAProfileH264") && text.contains("VAEntrypointVLD");
    let hevc_dec = text.contains("VAProfileHEVC") && text.contains("VAEntrypointVLD");
    (true, h264_enc, hevc_enc, h264_dec, hevc_dec)
}

fn ffmpeg_supports_vaapi() -> (bool, bool, bool) {
    let Ok(hw) = Command::new("ffmpeg")
        .args(["-hide_banner", "-hwaccels"])
        .output()
    else {
        return (false, false, false);
    };
    let hw_text = String::from_utf8_lossy(&hw.stdout);
    let has_vaapi = hw.status.success() && hw_text.lines().any(|l| l.trim() == "vaapi");
    if !has_vaapi {
        return (false, false, false);
    }
    let Ok(enc) = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return (true, false, false);
    };
    let enc_text = String::from_utf8_lossy(&enc.stdout);
    let h264 = enc_text.contains("h264_vaapi");
    let hevc = enc_text.contains("hevc_vaapi");
    (true, h264, hevc)
}

fn verify_vaapi_encoder(node: &PathBuf, encoder_name: &str) -> bool {
    let format_name = if encoder_name.starts_with("hevc") {
        "hevc"
    } else {
        "h264"
    };
    let Ok(out) = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:d=0.04",
            "-vaapi_device",
        ])
        .arg(node)
        .args([
            "-vf",
            "format=nv12,hwupload",
            "-c:v",
            encoder_name,
            "-frames:v",
            "1",
            "-f",
            format_name,
            "-",
        ])
        .output()
    else {
        return false;
    };
    out.status.success() && !out.stdout.is_empty()
}

/// Probe Linux VA-API render devices, `vainfo` profiles, and `ffmpeg` VA-API encoders.
#[must_use]
pub fn probe_vaapi() -> VaApiProbe {
    let render_nodes = find_render_nodes();
    let (ffmpeg_vaapi_hwaccel, ff_h264, ff_hevc) = ffmpeg_supports_vaapi();
    let mut vainfo_available = false;
    let mut h264_encode = false;
    let mut hevc_encode = false;
    let mut h264_decode = false;
    let mut hevc_decode = false;
    let mut encoder_names = Vec::new();

    if let Some(first_node) = render_nodes.first() {
        let (has_vi, vi_h264_e, vi_hevc_e, vi_h264_d, vi_hevc_d) = probe_vainfo(first_node);
        vainfo_available = has_vi;
        if ffmpeg_vaapi_hwaccel && ff_h264 && verify_vaapi_encoder(first_node, "h264_vaapi") {
            h264_encode = true;
            h264_decode = !has_vi || vi_h264_d;
            encoder_names.push("h264_vaapi".to_string());
        } else if vi_h264_e {
            h264_decode = vi_h264_d;
        }
        if ffmpeg_vaapi_hwaccel && ff_hevc && verify_vaapi_encoder(first_node, "hevc_vaapi") {
            hevc_encode = true;
            hevc_decode = !has_vi || vi_hevc_d;
            encoder_names.push("hevc_vaapi".to_string());
        } else if vi_hevc_e {
            hevc_decode = vi_hevc_d;
        }
    }

    VaApiProbe {
        render_nodes,
        vainfo_available,
        ffmpeg_vaapi_hwaccel,
        h264: CodecDirections {
            encode: h264_encode,
            decode: h264_decode,
        },
        hevc: CodecDirections {
            encode: hevc_encode,
            decode: hevc_decode,
        },
        encoder_names,
    }
}

/// Hardware VA-API encoder backed by `/dev/dri/renderD*` and an `ffmpeg` VA-API pipe.
pub struct VaApiEncoder {
    codec: VideoCodec,
    mode: StreamPlaybackMode,
    max_fps: u8,
    render_node: PathBuf,
    encoder_name: &'static str,
    mux_format: &'static str,
    force_next_idr: bool,
}

impl VaApiEncoder {
    pub fn new(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
    ) -> Result<Self, PlatformError> {
        let probe = probe_vaapi();
        let Some(render_node) = probe.render_nodes.into_iter().next() else {
            return Err(codec_err("no writable /dev/dri/renderD* node for VA-API"));
        };
        if !probe.ffmpeg_vaapi_hwaccel {
            return Err(codec_err("ffmpeg with VA-API support is unavailable"));
        }
        let (supported, encoder_name, mux_format) = match codec {
            VideoCodec::H264 => (probe.h264.encode, "h264_vaapi", "h264"),
            VideoCodec::Hevc => (probe.hevc.encode, "hevc_vaapi", "hevc"),
            VideoCodec::RawRgba8 => {
                return Err(codec_err("RawRgba8 is not a VA-API compressed codec"));
            }
        };
        if !supported {
            return Err(codec_err(format!(
                "VA-API {encoder_name} is not supported on {}",
                render_node.display()
            )));
        }
        Ok(Self {
            codec,
            mode,
            max_fps: max_fps.clamp(1, 240),
            render_node,
            encoder_name,
            mux_format,
            force_next_idr: true,
        })
    }

    #[must_use]
    pub const fn backend_kind(&self) -> VideoCodecBackendKind {
        VideoCodecBackendKind::VaApi
    }

    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        self.encoder_name
    }

    pub const fn set_playback_mode(&mut self, mode: StreamPlaybackMode) {
        self.mode = mode;
    }

    pub const fn force_keyframe(&mut self) {
        self.force_next_idr = true;
    }

    fn run_ffmpeg_pipe(
        &self,
        width: u32,
        height: u32,
        raw_frames: &[u8],
        frame_count: usize,
    ) -> Result<Vec<u8>, PlatformError> {
        let tuning = PlaybackTuning::for_mode(self.mode, width, height, self.max_fps);
        let size_arg = format!("{width}x{height}");
        let fps_arg = format!("{}", tuning.max_fps);
        let gop_arg = if frame_count <= 1 || self.force_next_idr {
            "1".to_string()
        } else {
            tuning.keyframe_interval_frames.to_string()
        };
        let bitrate_arg = format!("{}", tuning.target_bitrate_bps);

        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &size_arg,
                "-r",
                &fps_arg,
                "-i",
                "pipe:0",
                "-vaapi_device",
            ])
            .arg(&self.render_node)
            .args([
                "-vf",
                "format=nv12,hwupload",
                "-c:v",
                self.encoder_name,
                "-bf",
                "0",
                "-g",
                &gop_arg,
                "-b:v",
                &bitrate_arg,
                "-aud",
                "1",
                "-f",
                self.mux_format,
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| codec_err(format!("spawn ffmpeg VA-API encoder: {e}")))?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| codec_err("ffmpeg VA-API stdin pipe missing"))?;
        stdin
            .write_all(raw_frames)
            .map_err(|e| codec_err(format!("write RGBA frame to ffmpeg VA-API: {e}")))?;
        drop(stdin);

        let out = child
            .wait_with_output()
            .map_err(|e| codec_err(format!("wait ffmpeg VA-API encoder: {e}")))?;
        if !out.status.success() || out.stdout.is_empty() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(codec_err(format!(
                "ffmpeg {} exited with {}: {}",
                self.encoder_name,
                out.status,
                stderr.trim()
            )));
        }
        Ok(out.stdout)
    }

    /// Encode a single `RGBA8` frame through VA-API into an Annex B IDR packet.
    pub fn encode_single_frame(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<EncodedVideoPacket, PlatformError> {
        let (w, h) = validate_even_dimensions(width, height)?;
        let expected = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| codec_err("RGBA8 buffer overflow"))?;
        if rgba.len() != expected {
            return Err(codec_err("RGBA8 buffer length mismatch"));
        }
        let payload = self.run_ffmpeg_pipe(width, height, rgba, 1)?;
        self.force_next_idr = false;
        let keyframe = annexb_contains_idr(self.codec, &payload);
        Ok(EncodedVideoPacket {
            codec: self.codec,
            backend: VideoCodecBackendKind::VaApi,
            backend_name: self.encoder_name.to_string(),
            keyframe,
            width,
            height,
            payload,
        })
    }

    /// Encode a contiguous batch of `RGBA8` frames over one `ffmpeg` VA-API pipe.
    pub fn encode_batch(
        &mut self,
        width: u32,
        height: u32,
        frames: &[&[u8]],
    ) -> Result<Vec<u8>, PlatformError> {
        let (w, h) = validate_even_dimensions(width, height)?;
        let frame_bytes = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| codec_err("RGBA8 batch overflow"))?;
        if frames.is_empty() {
            return Err(codec_err("cannot encode empty frame batch"));
        }
        let mut raw = Vec::with_capacity(frame_bytes * frames.len());
        for frame in frames {
            if frame.len() != frame_bytes {
                return Err(codec_err("batch frame buffer length mismatch"));
            }
            raw.extend_from_slice(frame);
        }
        let out = self.run_ffmpeg_pipe(width, height, &raw, frames.len())?;
        self.force_next_idr = false;
        Ok(out)
    }
}

/// Hardware VA-API decoder backed by `/dev/dri/renderD*` and `ffmpeg -hwaccel vaapi`.
pub struct VaApiDecoder {
    codec: VideoCodec,
    render_node: PathBuf,
    input_format: &'static str,
    backend_name: &'static str,
}

impl VaApiDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, PlatformError> {
        let probe = probe_vaapi();
        let Some(render_node) = probe.render_nodes.into_iter().next() else {
            return Err(codec_err("no writable /dev/dri/renderD* node for VA-API"));
        };
        if !probe.ffmpeg_vaapi_hwaccel {
            return Err(codec_err("ffmpeg with VA-API support is unavailable"));
        }
        let (supported, input_format, backend_name) = match codec {
            VideoCodec::H264 => (probe.h264.decode, "h264", "vaapi-h264-dec"),
            VideoCodec::Hevc => (probe.hevc.decode, "hevc", "vaapi-hevc-dec"),
            VideoCodec::RawRgba8 => {
                return Err(codec_err("RawRgba8 is not a VA-API compressed codec"));
            }
        };
        if !supported {
            return Err(codec_err(format!(
                "VA-API {:?} decoding unsupported on {}",
                codec,
                render_node.display()
            )));
        }
        Ok(Self {
            codec,
            render_node,
            input_format,
            backend_name,
        })
    }

    #[must_use]
    pub const fn codec(&self) -> VideoCodec {
        self.codec
    }

    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    /// Decode an Annex B H.264/HEVC packet through VA-API into `RGBA8`.
    pub fn decode_frame(
        &self,
        expected_width: u32,
        expected_height: u32,
        payload: &[u8],
    ) -> Result<DecodedVideoFrame, PlatformError> {
        let (w, h) = validate_even_dimensions(expected_width, expected_height)?;
        if payload.is_empty() {
            return Err(codec_err("empty VA-API decode payload"));
        }
        let expected_len = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| codec_err("decoded RGBA8 buffer overflow"))?;

        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-hwaccel",
                "vaapi",
                "-hwaccel_device",
            ])
            .arg(&self.render_node)
            .args([
                "-f",
                self.input_format,
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| codec_err(format!("spawn ffmpeg VA-API decoder: {e}")))?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| codec_err("ffmpeg VA-API decoder stdin missing"))?;
        stdin
            .write_all(payload)
            .map_err(|e| codec_err(format!("write bitstream to ffmpeg VA-API decoder: {e}")))?;
        drop(stdin);

        let out = child
            .wait_with_output()
            .map_err(|e| codec_err(format!("wait ffmpeg VA-API decoder: {e}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(codec_err(format!(
                "ffmpeg VA-API decoder exited with {}: {}",
                out.status,
                stderr.trim()
            )));
        }
        if out.stdout.len() != expected_len {
            return Err(codec_err(format!(
                "VA-API decoded {} bytes, expected {expected_len} for {expected_width}x{expected_height}",
                out.stdout.len()
            )));
        }

        Ok(DecodedVideoFrame {
            width: expected_width,
            height: expected_height,
            rgba: out.stdout,
            backend: VideoCodecBackendKind::VaApi,
            backend_name: self.backend_name.to_string(),
        })
    }
}
