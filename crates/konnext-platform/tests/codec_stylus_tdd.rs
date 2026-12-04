//! Real TDD tests for H.264/H.265 codecs (`openh264` + OS probes) and cross-OS stylus support.

use konnext_platform::stylus::{
    RawStylusReading, STYLUS_TILT_MAX_DEGREES, StylusToolKind, TabletBounds, UINPUT_AXIS_MAX,
    UINPUT_PRESSURE_MAX, WINDOWS_PEN_PRESSURE_MAX, clamp_stylus_sample, map_sample_to_tablet,
    normalize_raw_stylus_axes, probe_stylus_support,
};
use konnext_platform::video_codec::{
    I420Frame, PlaybackTuning, VideoCodecBackendKind, VideoDecoder, VideoEncoder,
    annexb_contains_idr, annexb_nal_types, i420_to_rgba8, negotiate_stream_codec,
    probe_codec_capabilities, probe_supported_codecs, rgba8_to_i420, verify_video_frame,
};
use konnext_proto::media::{
    StreamPlaybackMode, VideoCodec, VideoKeyframeRequest, VideoStreamConfig, negotiate_video_codec,
};
use konnext_proto::message::{
    Envelope, KvmDatagram, decode_datagram, decode_envelope, encode_datagram, encode_envelope,
};
use konnext_proto::screen::{MAX_FRAME_PAYLOAD_BYTES, ScreenSource};
use uuid::Uuid;

/// Four-quadrant synthetic RGBA8 frame (top-left red, top-right green, bottom-left blue,
/// bottom-right white on even `variant` or dark gray on odd `variant`) with opaque alpha.
fn make_quadrant_rgba8(width: u32, height: u32, variant: u8) -> Vec<u8> {
    let width_px = width as usize;
    let height_px = height as usize;
    let mut out = vec![0u8; width_px * height_px * 4];
    for row in 0..height_px {
        let bottom = row >= height_px / 2;
        for col in 0..width_px {
            let right = col >= width_px / 2;
            let [red, green, blue] = match (bottom, right) {
                (false, false) => [230u8.saturating_sub(variant * 10), 24, 24],
                (false, true) => [24, 225u8.saturating_sub(variant * 10), 28],
                (true, false) => [28, 36, 230u8.saturating_sub(variant * 10)],
                (true, true) => {
                    if variant.is_multiple_of(2) {
                        [240, 240, 240]
                    } else {
                        [32, 32, 32]
                    }
                }
            };
            let idx = (row * width_px + col) * 4;
            out[idx] = red;
            out[idx + 1] = green;
            out[idx + 2] = blue;
            out[idx + 3] = 0xFF;
        }
    }
    out
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = (y as usize * width as usize + x as usize) * 4;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

fn assert_quadrant_fidelity(rgba: &[u8], width: u32, height: u32, variant: u8) {
    let qx1 = width / 4;
    let qx2 = (width * 3) / 4;
    let qy1 = height / 4;
    let qy2 = (height * 3) / 4;

    let tl = pixel_at(rgba, width, qx1, qy1);
    let tr = pixel_at(rgba, width, qx2, qy1);
    let bl = pixel_at(rgba, width, qx1, qy2);
    let br = pixel_at(rgba, width, qx2, qy2);

    assert_eq!(tl[3], 0xFF);
    assert_eq!(tr[3], 0xFF);
    assert_eq!(bl[3], 0xFF);
    assert_eq!(br[3], 0xFF);

    assert!(
        tl[0] > 165 && tl[1] < 85 && tl[2] < 85,
        "top-left red={tl:?}"
    );
    assert!(
        tr[1] > 165 && tr[0] < 85 && tr[2] < 85,
        "top-right green={tr:?}"
    );
    assert!(
        bl[2] > 165 && bl[0] < 90 && bl[1] < 95,
        "bottom-left blue={bl:?}"
    );

    if variant.is_multiple_of(2) {
        assert!(
            br[0] > 195 && br[1] > 195 && br[2] > 195,
            "bottom-right white={br:?}"
        );
    } else {
        assert!(
            br[0] < 75 && br[1] < 75 && br[2] < 75,
            "bottom-right dark={br:?}"
        );
    }
}

#[test]
fn rgba8_i420_conversion_round_trips_color_bars_and_validates_bounds() {
    let width = 320;
    let height = 240;
    let rgba = make_quadrant_rgba8(width, height, 0);
    let i420 = rgba8_to_i420(width, height, &rgba).expect("convert RGBA8 to I420");
    assert_eq!(i420.y.len(), (width * height) as usize);
    assert_eq!(i420.u.len(), (width * height / 4) as usize);
    assert_eq!(i420.v.len(), (width * height / 4) as usize);

    let planar = i420.to_planar_bytes();
    let parsed = I420Frame::from_planar_bytes(width, height, &planar).expect("parse planar I420");
    let back = i420_to_rgba8(&parsed).expect("convert I420 back to RGBA8");
    assert_eq!(back.len(), rgba.len());
    assert_quadrant_fidelity(&back, width, height, 0);

    // Reject odd dimensions, zero dimensions, and truncated buffers.
    assert!(rgba8_to_i420(321, 240, &rgba).is_err());
    assert!(rgba8_to_i420(0, 240, &[]).is_err());
    assert!(rgba8_to_i420(width, height, &rgba[..16]).is_err());
    assert!(I420Frame::from_planar_bytes(width, height, &planar[..10]).is_err());
}

#[test]
fn playback_mode_tuning_orders_latency_gop_and_bitrate() {
    let fastest = PlaybackTuning::for_mode(StreamPlaybackMode::Fastest, 1920, 1080, 60);
    let smooth = PlaybackTuning::for_mode(StreamPlaybackMode::Smooth, 1920, 1080, 60);
    let steady = PlaybackTuning::for_mode(StreamPlaybackMode::Steady, 1920, 1080, 60);

    assert!(fastest.low_latency);
    assert!(fastest.target_bitrate_bps <= smooth.target_bitrate_bps);
    assert!(smooth.target_bitrate_bps <= steady.target_bitrate_bps);
    assert!(fastest.keyframe_interval_frames <= smooth.keyframe_interval_frames);
    assert!(smooth.keyframe_interval_frames <= steady.keyframe_interval_frames);
    assert!(fastest.complexity_level <= smooth.complexity_level);
    assert!(smooth.complexity_level <= steady.complexity_level);
}

#[test]
fn openh264_round_trip_720p_across_all_playback_modes_with_keyframe_forcing() {
    for mode in [
        StreamPlaybackMode::Fastest,
        StreamPlaybackMode::Smooth,
        StreamPlaybackMode::Steady,
    ] {
        let mut encoder = VideoEncoder::software(VideoCodec::H264, mode, 60)
            .expect("create openh264 software encoder");
        let mut decoder =
            VideoDecoder::software(VideoCodec::H264).expect("create openh264 software decoder");
        assert_eq!(
            encoder.backend_kind(),
            VideoCodecBackendKind::OpenH264Software
        );
        assert_eq!(
            decoder.backend_kind(),
            VideoCodecBackendKind::OpenH264Software
        );
        assert!(encoder.active_backend_name().contains("openh264"));
        assert!(decoder.active_backend_name().contains("openh264"));

        let (w, h) = (1280, 720);
        let stream_id = Uuid::new_v4();

        // Frame 0: initial IDR with SPS(7) + PPS(8) + IDR(5).
        let src0 = make_quadrant_rgba8(w, h, 0);
        let (meta0, bytes0) = encoder
            .encode_frame_meta(stream_id, 1, w, h, &src0, 0)
            .expect("encode 720p frame 0");
        assert!(meta0.keyframe, "{mode:?} frame 0 must be IDR");
        assert!(verify_video_frame(&meta0, &bytes0));
        assert!(annexb_contains_idr(VideoCodec::H264, &bytes0));
        let nal_types0 = annexb_nal_types(&bytes0);
        assert!(nal_types0.contains(&7), "missing SPS in {nal_types0:?}");
        assert!(nal_types0.contains(&8), "missing PPS in {nal_types0:?}");
        assert!(nal_types0.contains(&5), "missing IDR in {nal_types0:?}");

        let dec0 = decoder
            .decode_meta(&meta0, &bytes0)
            .expect("decode 720p frame 0")
            .expect("decoded frame 0 present");
        assert_eq!((dec0.width, dec0.height), (w, h));
        assert_quadrant_fidelity(&dec0.rgba, w, h, 0);

        // Frame 1: delta P-frame.
        let src1 = make_quadrant_rgba8(w, h, 1);
        let (meta1, bytes1) = encoder
            .encode_frame_meta(stream_id, 2, w, h, &src1, 16)
            .expect("encode 720p frame 1");
        assert!(!meta1.keyframe, "{mode:?} frame 1 should be a P-frame");
        assert!(!annexb_contains_idr(VideoCodec::H264, &bytes1));

        let dec1 = decoder
            .decode_meta(&meta1, &bytes1)
            .expect("decode 720p frame 1")
            .expect("decoded frame 1 present");
        assert_quadrant_fidelity(&dec1.rgba, w, h, 1);

        // Frame 2: forced IDR via VideoKeyframeRequest.
        let req = VideoKeyframeRequest {
            stream_id,
            reason_seq: 2,
        };
        assert!(encoder.request_keyframe(&req));
        let src2 = make_quadrant_rgba8(w, h, 2);
        let (meta2, bytes2) = encoder
            .encode_frame_meta(stream_id, 3, w, h, &src2, 33)
            .expect("encode 720p forced keyframe");
        assert!(meta2.keyframe, "{mode:?} forced frame 2 must be IDR");
        assert!(annexb_contains_idr(VideoCodec::H264, &bytes2));

        let dec2 = decoder
            .decode_meta(&meta2, &bytes2)
            .expect("decode 720p frame 2")
            .expect("decoded frame 2 present");
        assert_quadrant_fidelity(&dec2.rgba, w, h, 2);
    }
}

#[test]
fn openh264_round_trip_1080p_and_4k_uhd_with_hash_tamper_rejection() {
    for (w, h) in [(1920u32, 1080u32), (3840u32, 2160u32)] {
        let mut encoder = VideoEncoder::software(VideoCodec::H264, StreamPlaybackMode::Smooth, 60)
            .expect("create openh264 encoder");
        let mut decoder =
            VideoDecoder::software(VideoCodec::H264).expect("create openh264 decoder");
        let stream_id = Uuid::new_v4();

        let src0 = make_quadrant_rgba8(w, h, 0);
        let (meta0, bytes0) = encoder
            .encode_frame_meta(stream_id, 1, w, h, &src0, 0)
            .expect("encode high-res IDR");
        assert!(meta0.keyframe);
        assert!(meta0.payload_len <= MAX_FRAME_PAYLOAD_BYTES);
        assert!(annexb_contains_idr(VideoCodec::H264, &bytes0));

        // Tampering with compressed payload must fail BLAKE3 verification before decoding.
        let mut tampered = bytes0.clone();
        if let Some(last) = tampered.last_mut() {
            *last ^= 0xFF;
        }
        assert!(!verify_video_frame(&meta0, &tampered));
        assert!(decoder.decode_meta(&meta0, &tampered).is_err());

        let dec0 = decoder
            .decode_meta(&meta0, &bytes0)
            .expect("decode high-res IDR")
            .expect("decoded high-res frame");
        assert_eq!((dec0.width, dec0.height), (w, h));
        assert_eq!(dec0.rgba.len(), (w as usize) * (h as usize) * 4);
        assert_quadrant_fidelity(&dec0.rgba, w, h, 0);

        // Delta frame followed by forced keyframe at 1080p/4K.
        let src1 = make_quadrant_rgba8(w, h, 1);
        let (meta1, bytes1) = encoder
            .encode_frame_meta(stream_id, 2, w, h, &src1, 16)
            .expect("encode high-res P-frame");
        assert!(!meta1.keyframe);
        let dec1 = decoder
            .decode_meta(&meta1, &bytes1)
            .expect("decode high-res P-frame")
            .expect("decoded P-frame");
        assert_quadrant_fidelity(&dec1.rgba, w, h, 1);

        encoder.force_keyframe();
        let src2 = make_quadrant_rgba8(w, h, 2);
        let (meta2, bytes2) = encoder
            .encode_frame_meta(stream_id, 3, w, h, &src2, 33)
            .expect("encode forced high-res IDR");
        assert!(meta2.keyframe);
        assert!(annexb_contains_idr(VideoCodec::H264, &bytes2));
        let dec2 = decoder
            .decode_meta(&meta2, &bytes2)
            .expect("decode forced high-res IDR")
            .expect("decoded forced IDR");
        assert_quadrant_fidelity(&dec2.rgba, w, h, 2);
    }

    // OpenH264 rejects resolutions above 3840x2160.
    let mut enc =
        VideoEncoder::software(VideoCodec::H264, StreamPlaybackMode::Fastest, 30).expect("encoder");
    assert!(enc.encode_rgba8(4096, 2304, &[], 0).is_err());
}

#[test]
fn codec_capabilities_negotiation_and_telemetry_are_consistent() {
    let caps = probe_codec_capabilities();
    assert_ne!(caps.backend_name, "");
    assert!(caps.max_width >= 3840);
    assert!(caps.max_height >= 2160);
    assert!(caps.supported_codecs.contains(&VideoCodec::H264));
    assert!(caps.supported_codecs.contains(&VideoCodec::RawRgba8));
    assert_eq!(probe_supported_codecs(), caps.supported_codecs);

    let cfg_h264 = VideoStreamConfig {
        stream_id: Uuid::new_v4(),
        source: ScreenSource::Monitor { monitor_id: 0 },
        preferred_codecs: vec![VideoCodec::H264, VideoCodec::RawRgba8],
        playback_mode: StreamPlaybackMode::Fastest,
        max_width: 3840,
        max_height: 2160,
        max_fps: 60,
    };
    assert_eq!(
        negotiate_stream_codec(&cfg_h264).expect("negotiate H264"),
        VideoCodec::H264
    );

    let negotiated_hevc = negotiate_video_codec(
        &[VideoCodec::Hevc, VideoCodec::H264, VideoCodec::RawRgba8],
        &caps.supported_codecs,
    );
    if caps.supported_codecs.contains(&VideoCodec::Hevc) {
        assert_eq!(negotiated_hevc, VideoCodec::Hevc);
    } else {
        assert_eq!(negotiated_hevc, VideoCodec::H264);
    }

    let raw_only = VideoStreamConfig {
        preferred_codecs: vec![VideoCodec::RawRgba8],
        ..cfg_h264.clone()
    };
    let raw_enc = VideoEncoder::from_config(&raw_only).expect("raw encoder from config");
    assert_eq!(raw_enc.codec(), VideoCodec::RawRgba8);
    assert_eq!(
        raw_enc.backend_kind(),
        VideoCodecBackendKind::RawPassthrough
    );

    let invalid = VideoStreamConfig {
        preferred_codecs: Vec::new(),
        ..cfg_h264
    };
    assert!(negotiate_stream_codec(&invalid).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_vaapi_probe_and_pipeline_match_real_host_hardware() {
    use konnext_platform::video_codec::linux::{VaApiDecoder, VaApiEncoder, probe_vaapi};

    let probe = probe_vaapi();
    if probe.h264.encode && probe.h264.decode && !probe.render_nodes.is_empty() {
        let mut enc = VaApiEncoder::new(VideoCodec::H264, StreamPlaybackMode::Smooth, 30)
            .expect("open VA-API H.264 encoder");
        assert_eq!(enc.backend_kind(), VideoCodecBackendKind::VaApi);
        let src = make_quadrant_rgba8(320, 240, 0);
        let pkt = enc
            .encode_single_frame(320, 240, &src)
            .expect("VA-API H.264 encode");
        assert!(pkt.keyframe);
        assert!(annexb_contains_idr(VideoCodec::H264, &pkt.payload));

        let dec = VaApiDecoder::new(VideoCodec::H264).expect("open VA-API H.264 decoder");
        let frame = dec
            .decode_frame(320, 240, &pkt.payload)
            .expect("VA-API H.264 decode");
        assert_eq!((frame.width, frame.height), (320, 240));
        assert_quadrant_fidelity(&frame.rgba, 320, 240, 0);

        let src1 = make_quadrant_rgba8(320, 240, 1);
        let batch = enc
            .encode_batch(320, 240, &[&src, &src1])
            .expect("VA-API H.264 batch encode");
        assert!(annexb_contains_idr(VideoCodec::H264, &batch));
        assert!(annexb_nal_types(&batch).len() >= 2);

        if probe.hevc.encode && probe.hevc.decode {
            let mut hevc_enc = VaApiEncoder::new(VideoCodec::Hevc, StreamPlaybackMode::Steady, 30)
                .expect("open VA-API HEVC encoder");
            let hevc_pkt = hevc_enc
                .encode_single_frame(320, 240, &src)
                .expect("VA-API HEVC encode");
            assert!(hevc_pkt.keyframe);
            assert!(annexb_contains_idr(VideoCodec::Hevc, &hevc_pkt.payload));

            let hevc_dec = VaApiDecoder::new(VideoCodec::Hevc).expect("open VA-API HEVC decoder");
            let hevc_frame = hevc_dec
                .decode_frame(320, 240, &hevc_pkt.payload)
                .expect("VA-API HEVC decode");
            assert_quadrant_fidelity(&hevc_frame.rgba, 320, 240, 0);
        }
    } else {
        // Without a writable render node / working VA-API FFmpeg pipeline, creation must fail
        // explicitly rather than faking hardware output.
        assert!(VaApiEncoder::new(VideoCodec::H264, StreamPlaybackMode::Fastest, 30).is_err());
    }
}

#[test]
fn stylus_sample_clamping_normalization_and_bounds_mapping() {
    let clamped = clamp_stylus_sample(-0.25, 1.75, 1.4, -2.5, 2.5, true, true, true)
        .expect("clamp finite out-of-range axes");
    assert_eq!(clamped.x_norm, 0.0);
    assert_eq!(clamped.y_norm, 1.0);
    assert_eq!(clamped.pressure, 1.0);
    assert_eq!(clamped.tilt_x, -1.0);
    assert_eq!(clamped.tilt_y, 1.0);
    assert!(clamped.barrel_button);
    assert!(clamped.eraser);
    assert!(clamped.tip_down);
    clamped.validate().expect("clamped sample validates");

    // Non-finite floats are rejected rather than silently converted.
    assert!(clamp_stylus_sample(f32::NAN, 0.5, 0.5, 0.0, 0.0, false, false, true).is_err());
    assert!(clamp_stylus_sample(0.5, f32::INFINITY, 0.5, 0.0, 0.0, false, false, true).is_err());

    let raw = RawStylusReading {
        x: 1500,
        y: 500,
        min_x: 1000,
        max_x: 2000,
        min_y: 0,
        max_y: 1000,
        pressure: 2048,
        max_pressure: 4096,
        tilt_x_deg: -135, // exceeds -90..=90 -> clamped to -90 -> -1.0
        tilt_y_deg: 45,   // 45 / 90 -> 0.5
        barrel_button: true,
        eraser: false,
        tip_down: true,
    };
    let normalized = normalize_raw_stylus_axes(raw).expect("normalize raw reading");
    assert!((normalized.x_norm - 0.5).abs() < 1e-5);
    assert!((normalized.y_norm - 0.5).abs() < 1e-5);
    assert!((normalized.pressure - 0.5).abs() < 1e-5);
    assert!((normalized.tilt_x + 1.0).abs() < 1e-5);
    assert!((normalized.tilt_y - 0.5).abs() < 1e-5);

    let bounds = TabletBounds {
        x: 1920,
        y: 100,
        width: 2560,
        height: 1440,
    };
    let mapped = map_sample_to_tablet(&normalized, bounds).expect("map sample to tablet");
    assert_eq!(mapped.pixel_x, 1920 + 1280);
    assert_eq!(mapped.pixel_y, 100 + 720);
    assert!((mapped.abs_x - UINPUT_AXIS_MAX / 2).abs() <= 1);
    assert!((mapped.abs_y - UINPUT_AXIS_MAX / 2).abs() <= 1);
    assert!((mapped.uinput_pressure - UINPUT_PRESSURE_MAX / 2).abs() <= 1);
    assert!(
        (i32::try_from(mapped.win_pressure).unwrap()
            - i32::try_from(WINDOWS_PEN_PRESSURE_MAX / 2).unwrap())
        .abs()
            <= 1
    );
    assert_eq!(mapped.tilt_x_deg, -STYLUS_TILT_MAX_DEGREES);
    assert_eq!(mapped.tilt_y_deg, 45);
    assert_eq!(mapped.tool, StylusToolKind::Pen);
    assert!(mapped.tip_down);
    assert!(mapped.barrel_button);

    // Wire round-trip via Envelope and KvmDatagram.
    let env = Envelope::StylusInput(normalized);
    let env_bytes = encode_envelope(&env).expect("encode Envelope::StylusInput");
    assert_eq!(decode_envelope(&env_bytes).expect("decode envelope"), env);

    let dgram = KvmDatagram::StylusInput {
        seq: 7,
        sample: normalized,
    };
    let dgram_bytes = encode_datagram(&dgram).expect("encode KvmDatagram::StylusInput");
    assert_eq!(
        decode_datagram(&dgram_bytes).expect("decode datagram"),
        dgram
    );

    let caps = probe_stylus_support();
    assert_ne!(caps.backend_name, "");
}

#[cfg(target_os = "linux")]
#[test]
fn linux_uinput_tablet_plan_events_and_live_device_smoke() {
    use konnext_platform::stylus::linux::{
        ABS_PRESSURE, ABS_TILT_X, ABS_TILT_Y, ABS_X, ABS_Y, BTN_STYLUS, BTN_TOOL_PEN,
        BTN_TOOL_RUBBER, BTN_TOUCH, EV_ABS, EV_KEY, EV_SYN, INPUT_PROP_DIRECT, UinputStylus,
        build_uinput_tablet_plan, encode_uinput_stylus_events,
    };
    use konnext_proto::message::StylusSample;
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt as _;

    // Empty or >=80 byte device names fail before issuing ioctls.
    assert!(build_uinput_tablet_plan("").is_err());
    assert!(build_uinput_tablet_plan(&"a".repeat(80)).is_err());

    let plan = build_uinput_tablet_plan("Konnext Virtual Stylus").expect("build tablet plan");
    assert_eq!(plan.ev_bits, [EV_KEY, EV_ABS]);
    assert_eq!(
        plan.key_bits,
        [BTN_TOOL_PEN, BTN_TOOL_RUBBER, BTN_TOUCH, BTN_STYLUS]
    );
    assert_eq!(plan.prop_bits, [INPUT_PROP_DIRECT]);
    assert_eq!(plan.abs_setups.len(), 5);
    assert_eq!(
        plan.abs_setups.map(|a| a.code),
        [ABS_X, ABS_Y, ABS_PRESSURE, ABS_TILT_X, ABS_TILT_Y]
    );
    assert_eq!(plan.abs_setups[0].absinfo.minimum, 0);
    assert_eq!(plan.abs_setups[0].absinfo.maximum, UINPUT_AXIS_MAX);
    assert_eq!(plan.abs_setups[2].absinfo.maximum, UINPUT_PRESSURE_MAX);
    assert_eq!(plan.abs_setups[3].absinfo.minimum, -STYLUS_TILT_MAX_DEGREES);
    assert_eq!(plan.abs_setups[3].absinfo.maximum, STYLUS_TILT_MAX_DEGREES);

    let pen_down = StylusSample {
        x_norm: 0.25,
        y_norm: 0.75,
        pressure: 0.5,
        tilt_x: -0.5,
        tilt_y: 0.25,
        barrel_button: true,
        eraser: false,
        tip_down: true,
    };
    let evs = encode_uinput_stylus_events(&pen_down).expect("encode pen events");
    let find_ev = |ty: u16, code: u16| -> i32 {
        evs.iter()
            .find(|e| e.type_ == ty && e.code == code)
            .expect("missing expected input_event")
            .value
    };
    assert_eq!(find_ev(EV_KEY, BTN_TOOL_PEN), 1);
    assert_eq!(find_ev(EV_KEY, BTN_TOOL_RUBBER), 0);
    assert_eq!(find_ev(EV_KEY, BTN_TOUCH), 1);
    assert_eq!(find_ev(EV_KEY, BTN_STYLUS), 1);
    assert_eq!(find_ev(EV_ABS, ABS_TILT_X), -45);
    assert_eq!(find_ev(EV_ABS, ABS_TILT_Y), 23);
    assert_eq!(evs.last().expect("SYN_REPORT").type_, EV_SYN);

    let eraser_hover = StylusSample {
        eraser: true,
        tip_down: false,
        barrel_button: false,
        pressure: 0.0,
        ..pen_down
    };
    let eraser_evs = encode_uinput_stylus_events(&eraser_hover).expect("encode eraser events");
    assert_eq!(
        eraser_evs
            .iter()
            .find(|e| e.type_ == EV_KEY && e.code == BTN_TOOL_RUBBER)
            .unwrap()
            .value,
        1
    );
    assert_eq!(
        eraser_evs
            .iter()
            .find(|e| e.type_ == EV_KEY && e.code == BTN_TOOL_PEN)
            .unwrap()
            .value,
        0
    );

    // Live /dev/uinput probe: runs real kernel device creation & injection when writable,
    // and asserts explicit error when unprivileged CI lacks /dev/uinput write permission.
    let can_write_uinput = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open("/dev/uinput")
        .is_ok();
    if can_write_uinput {
        let mut dev = UinputStylus::create("konnext-stylus-tdd").expect("create uinput tablet");
        dev.inject_sample(&pen_down).expect("inject pen sample");
        dev.inject_sample(&eraser_hover)
            .expect("inject eraser hover");
    } else {
        assert!(UinputStylus::create("konnext-stylus-tdd").is_err());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_evdev_stylus_state_normalization() {
    use konnext_platform::stylus::linux::{EvdevStylusState, stylus_sample_from_evdev_state};

    let from_evdev = stylus_sample_from_evdev_state(EvdevStylusState {
        abs_x: UINPUT_AXIS_MAX / 2,
        abs_y: UINPUT_AXIS_MAX / 2,
        pressure: UINPUT_PRESSURE_MAX,
        tilt_horizontal_deg: 45,
        tilt_vertical_deg: -45,
        barrel_button: true,
        eraser: false,
        tip_down: true,
    })
    .expect("normalize evdev stylus state");
    assert!((from_evdev.x_norm - 0.5).abs() < 1e-3);
    assert!((from_evdev.pressure - 1.0).abs() < 1e-5);
    assert!((from_evdev.tilt_x - 0.5).abs() < 1e-5);
    assert!((from_evdev.tilt_y + 0.5).abs() < 1e-5);
}
