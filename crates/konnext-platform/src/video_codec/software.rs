//! BSD-2-Clause `openh264` 0.9.10 software H.264 encoder and decoder up to 4K (`3840x2160`).

use konnext_proto::media::{StreamPlaybackMode, VideoCodec};
use openh264::Timestamp;
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Level,
    QpRange, RateControlMode, SpsPpsStrategy, UsageType, VuiConfig,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};

use super::{
    DecodedVideoFrame, EncodedVideoPacket, PlaybackTuning, VideoCodecBackendKind,
    annexb_contains_idr, codec_err, validate_even_dimensions,
};
use crate::error::PlatformError;

const BACKEND_NAME: &str = "openh264-0.9.10";
const MAX_OPENH264_LONG_EDGE: u32 = 3840;
const MAX_OPENH264_SHORT_EDGE: u32 = 2160;

fn validate_openh264_dimensions(width: u32, height: u32) -> Result<(usize, usize), PlatformError> {
    let (w, h) = validate_even_dimensions(width, height)?;
    let long = width.max(height);
    let short = width.min(height);
    if long > MAX_OPENH264_LONG_EDGE || short > MAX_OPENH264_SHORT_EDGE {
        return Err(codec_err(format!(
            "openh264 max resolution is 3840x2160 (or 2160x3840), got {width}x{height}"
        )));
    }
    Ok((w, h))
}

fn level_for_resolution(width: u32, height: u32) -> Level {
    let long = width.max(height);
    if long > 1920 {
        Level::Level_5_1
    } else if long > 1280 {
        Level::Level_4_1
    } else {
        Level::Level_3_1
    }
}

fn build_encoder(
    mode: StreamPlaybackMode,
    width: u32,
    height: u32,
    max_fps: u8,
) -> Result<Encoder, PlatformError> {
    let tuning = PlaybackTuning::for_mode(mode, width, height, max_fps);
    let complexity = match tuning.complexity_level {
        0 => Complexity::Low,
        1 => Complexity::Medium,
        _ => Complexity::High,
    };
    let qp = match mode {
        StreamPlaybackMode::Fastest => QpRange::new(18, 46),
        StreamPlaybackMode::Smooth => QpRange::new(14, 42),
        StreamPlaybackMode::Steady => QpRange::new(10, 36),
    };
    let cfg = EncoderConfig::new()
        .bitrate(BitRate::from_bps(tuning.target_bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(f32::from(tuning.max_fps)))
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .complexity(complexity)
        .intra_frame_period(IntraFramePeriod::from_num_frames(
            tuning.keyframe_interval_frames,
        ))
        .skip_frames(true)
        .adaptive_quantization(false)
        .background_detection(false)
        .level(level_for_resolution(width, height))
        .qp(qp)
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .vui(VuiConfig::bt601())
        .debug(false);

    Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg)
        .map_err(|e| codec_err(format!("openh264 encoder init failed: {e}")))
}

/// Real `openh264` 0.9.10 software H.264 encoder.
pub struct OpenH264Encoder {
    mode: StreamPlaybackMode,
    max_fps: u8,
    encoder: Option<Encoder>,
    configured_dims: Option<(u32, u32)>,
    force_next_idr: bool,
}

impl OpenH264Encoder {
    pub fn new(mode: StreamPlaybackMode, max_fps: u8) -> Result<Self, PlatformError> {
        let _probe =
            Encoder::new().map_err(|e| codec_err(format!("openh264 encoder unavailable: {e}")))?;
        Ok(Self {
            mode,
            max_fps: max_fps.clamp(1, 240),
            encoder: None,
            configured_dims: None,
            force_next_idr: true,
        })
    }

    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        BACKEND_NAME
    }

    pub fn set_playback_mode(&mut self, mode: StreamPlaybackMode) {
        if self.mode != mode {
            self.mode = mode;
            self.encoder = None;
            self.configured_dims = None;
            self.force_next_idr = true;
        }
    }

    pub fn force_keyframe(&mut self) {
        self.force_next_idr = true;
        if let Some(enc) = self.encoder.as_mut() {
            enc.force_intra_frame();
        }
    }

    pub fn encode_rgba8(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        timestamp_ms: u64,
    ) -> Result<EncodedVideoPacket, PlatformError> {
        let (w, h) = validate_openh264_dimensions(width, height)?;
        let expected = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| codec_err("RGBA8 frame buffer overflow"))?;
        if rgba.len() != expected {
            return Err(codec_err(format!(
                "RGBA8 buffer length {} does not match {expected} for {width}x{height}",
                rgba.len()
            )));
        }

        if self.configured_dims != Some((width, height)) || self.encoder.is_none() {
            self.encoder = Some(build_encoder(self.mode, width, height, self.max_fps)?);
            self.configured_dims = Some((width, height));
            self.force_next_idr = false;
        } else if self.force_next_idr {
            if let Some(enc) = self.encoder.as_mut() {
                enc.force_intra_frame();
            }
            self.force_next_idr = false;
        }

        let yuv = YUVBuffer::from_rgba8_source(RgbaSliceU8::new(rgba, (w, h)));
        let enc = self
            .encoder
            .as_mut()
            .ok_or_else(|| codec_err("openh264 encoder missing after init"))?;
        let bs = enc
            .encode_at(&yuv, Timestamp::from_millis(timestamp_ms))
            .map_err(|e| codec_err(format!("openh264 encode failed: {e}")))?;
        let payload = bs.to_vec();
        if payload.is_empty() {
            return Err(codec_err("openh264 emitted empty bitstream"));
        }
        let keyframe = matches!(bs.frame_type(), FrameType::IDR | FrameType::I)
            || annexb_contains_idr(VideoCodec::H264, &payload);

        Ok(EncodedVideoPacket {
            codec: VideoCodec::H264,
            backend: VideoCodecBackendKind::OpenH264Software,
            backend_name: BACKEND_NAME.to_string(),
            keyframe,
            width,
            height,
            payload,
        })
    }
}

/// Real `openh264` 0.9.10 software H.264 decoder.
pub struct OpenH264Decoder {
    decoder: Decoder,
}

impl OpenH264Decoder {
    pub fn new() -> Result<Self, PlatformError> {
        let cfg = DecoderConfig::new().debug(false);
        let decoder = Decoder::with_api_config(openh264::OpenH264API::from_source(), cfg)
            .map_err(|e| codec_err(format!("openh264 decoder init failed: {e}")))?;
        Ok(Self { decoder })
    }

    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        BACKEND_NAME
    }

    pub fn decode(&mut self, payload: &[u8]) -> Result<Option<DecodedVideoFrame>, PlatformError> {
        let Some(yuv) = self
            .decoder
            .decode(payload)
            .map_err(|e| codec_err(format!("openh264 decode failed: {e}")))?
        else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 {
            return Err(codec_err("openh264 decoded zero-dimension frame"));
        }
        let mut rgba = vec![0u8; yuv.rgba8_len()];
        yuv.write_rgba8(&mut rgba);
        Ok(Some(DecodedVideoFrame {
            width: u32::try_from(w).map_err(|_| codec_err("decoded width overflows u32"))?,
            height: u32::try_from(h).map_err(|_| codec_err("decoded height overflows u32"))?,
            rgba,
            backend: VideoCodecBackendKind::OpenH264Software,
            backend_name: BACKEND_NAME.to_string(),
        }))
    }
}
