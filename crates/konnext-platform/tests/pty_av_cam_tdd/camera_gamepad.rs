use konnext_platform::camera_gamepad::{
    CameraCapture, CameraError, CaptureRequest, GamepadReader, GamepadState, PixelFormat, RawFrame,
    UinputGamepad, VirtualCameraWriter, build_frame_meta, button, enumerate_cameras, rgba_to_yuyv,
    scale_axis, scale_trigger, verify_frame, yuyv_to_rgba,
};
use konnext_proto::message::KvmDatagram;
use konnext_proto::screen::FrameFormat;
use uuid::Uuid;

// ---- Tier 1: frame metadata & colour conversion -------------------------------------------

#[test]
fn frame_meta_carries_length_and_blake3_and_detects_tampering() {
    let payload: Vec<u8> = (0..=250u8).cycle().take(4096).collect();
    let id = Uuid::from_u128(0xC0FF_EE00);
    let meta = build_frame_meta(id, 9, FrameFormat::Jpeg, 64, 32, &payload).expect("meta");
    assert_eq!(meta.stream_id, id);
    assert_eq!(meta.seq, 9);
    assert_eq!(meta.payload_len, 4096);
    assert_eq!(meta.blake3_hash, *blake3::hash(&payload).as_bytes());
    assert!(verify_frame(&meta, &payload));

    let mut flipped = payload.clone();
    flipped[100] ^= 1;
    assert!(
        !verify_frame(&meta, &flipped),
        "bit flip must fail the hash"
    );
    assert!(
        !verify_frame(&meta, &payload[..4095]),
        "truncation must fail"
    );
}

#[test]
fn frame_meta_rejects_out_of_range_frames() {
    let id = Uuid::from_u128(1);
    assert!(matches!(
        build_frame_meta(id, 0, FrameFormat::Jpeg, 64, 32, &[]),
        Err(CameraError::Proto(_))
    ));
    assert!(matches!(
        build_frame_meta(id, 0, FrameFormat::Jpeg, 0, 32, &[1]),
        Err(CameraError::Proto(_))
    ));
}

#[test]
fn mjpeg_frames_go_to_the_wire_unchanged_as_jpeg() {
    let data = vec![0xFF, 0xD8, 1, 2, 3, 0xFF, 0xD9];
    let frame = RawFrame {
        pixel: PixelFormat::Mjpeg,
        width: 16,
        height: 16,
        stride: 0,
        sequence: 3,
        data: data.clone(),
    };
    let (meta, payload) = frame.into_wire(Uuid::from_u128(2), 5).expect("wire");
    assert_eq!(meta.format, FrameFormat::Jpeg);
    assert_eq!(payload, data);
    assert!(verify_frame(&meta, &payload));
}

#[test]
fn yuyv_and_rgba_convert_cleanly_with_known_colours() {
    // White (Y=235), black (Y=16), mid-red pair and mid-blue pair.
    let data = [
        235, 128, 235, 128, // white, white
        16, 128, 16, 128, // black, black
        81, 90, 81, 240, // red-ish
        41, 240, 41, 110, // blue-ish
    ];
    let rgba = yuyv_to_rgba(4, 2, 8, &data).expect("convert");
    assert_eq!(rgba.len(), 4 * 2 * 4);
    assert_eq!(&rgba[0..4], &[255, 255, 255, 255]);
    assert_eq!(&rgba[8..12], &[0, 0, 0, 255]);
    let (red_r, red_g, red_b) = (rgba[16], rgba[17], rgba[18]);
    assert!(
        red_r > 200 && red_g < 60 && red_b < 60,
        "red-ish pixel was {red_r},{red_g},{red_b}"
    );
    let (blue_r, blue_g, blue_b) = (rgba[24], rgba[25], rgba[26]);
    assert!(
        blue_b > 200 && blue_r < 60 && blue_g < 80,
        "blue-ish pixel was {blue_r},{blue_g},{blue_b}"
    );
    assert!(rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

    let back = rgba_to_yuyv(4, 2, &rgba).expect("rgba to yuyv");
    assert_eq!(back.len(), data.len());
    let roundtrip = yuyv_to_rgba(4, 2, 8, &back).expect("roundtrip");
    assert_eq!(&roundtrip[0..4], &[255, 255, 255, 255]);
    assert_eq!(&roundtrip[8..12], &[0, 0, 0, 255]);

    let frame = RawFrame {
        pixel: PixelFormat::Yuyv,
        width: 4,
        height: 2,
        stride: 8,
        sequence: 0,
        data: data.to_vec(),
    };
    let (meta, payload) = frame.into_wire(Uuid::from_u128(3), 0).expect("wire");
    assert_eq!(meta.format, FrameFormat::Rgba8);
    assert_eq!(payload, rgba);
    assert!(verify_frame(&meta, &payload));
}

#[test]
fn yuyv_and_rgba_conversions_reject_short_or_odd_buffers() {
    assert!(yuyv_to_rgba(4, 2, 8, &[0; 15]).is_err());
    assert!(yuyv_to_rgba(3, 2, 6, &[0; 12]).is_err(), "odd width");
    assert!(
        yuyv_to_rgba(4, 2, 6, &[0; 16]).is_err(),
        "stride < row bytes"
    );
    assert!(yuyv_to_rgba(0, 2, 0, &[]).is_err());
    assert!(rgba_to_yuyv(3, 2, &[0; 24]).is_err(), "odd width");
    assert!(rgba_to_yuyv(4, 2, &[0; 31]).is_err(), "short rgba");
}

#[test]
fn fourcc_codes_match_v4l2() {
    assert_eq!(PixelFormat::Yuyv.fourcc(), 0x5659_5559);
    assert_eq!(PixelFormat::Mjpeg.fourcc(), 0x4750_4A4D);
    assert_eq!(
        PixelFormat::from_fourcc(0x5659_5559),
        Some(PixelFormat::Yuyv)
    );
    assert_eq!(
        PixelFormat::from_fourcc(0x4750_4A4D),
        Some(PixelFormat::Mjpeg)
    );
    assert_eq!(PixelFormat::from_fourcc(0), None);
}

// ---- Tier 1: gamepad mapping --------------------------------------------------------------

#[test]
fn axis_and_trigger_scaling_hits_the_wire_extremes() {
    assert_eq!(scale_axis(0.0), 0);
    assert_eq!(scale_axis(1.0), i16::MAX);
    assert_eq!(scale_axis(-1.0), -i16::MAX);
    assert_eq!(scale_axis(2.5), i16::MAX, "clamped");
    assert_eq!(scale_axis(-9.0), -i16::MAX, "clamped");
    assert_eq!(scale_axis(0.5), 16_384);
    assert_eq!(scale_axis(f32::NAN), 0);
    assert_eq!(scale_trigger(0.0), 0);
    assert_eq!(scale_trigger(1.0), 255);
    assert_eq!(scale_trigger(0.5), 128);
    assert_eq!(scale_trigger(-3.0), 0);
    assert_eq!(scale_trigger(7.0), 255);
    assert_eq!(scale_trigger(f32::NAN), 0);
}

#[test]
fn button_bits_are_stable_unique_and_cover_all() {
    let bits = [
        button::SOUTH,
        button::EAST,
        button::WEST,
        button::NORTH,
        button::LEFT_SHOULDER,
        button::RIGHT_SHOULDER,
        button::SELECT,
        button::START,
        button::MODE,
        button::LEFT_THUMB,
        button::RIGHT_THUMB,
        button::DPAD_UP,
        button::DPAD_DOWN,
        button::DPAD_LEFT,
        button::DPAD_RIGHT,
        button::C,
        button::Z,
        button::LEFT_TRIGGER,
        button::RIGHT_TRIGGER,
    ];
    for (idx, bit) in bits.iter().enumerate() {
        assert_eq!(*bit, 1_u32 << idx, "bit {idx} is part of the wire contract");
    }
    assert_eq!(bits.iter().fold(0, |mask, bit| mask | bit), button::ALL);
}

#[test]
fn gamepad_state_round_trips_through_the_datagram() {
    let state = GamepadState {
        buttons_mask: button::SOUTH | button::DPAD_UP,
        lx: -32_767,
        ly: 12,
        rx: 32_767,
        ry: -1,
        lt: 3,
        rt: 255,
    };
    let dgram = state.to_datagram(2, 77);
    assert_eq!(GamepadState::from_datagram(&dgram), Some(state));
    assert!(matches!(
        dgram,
        KvmDatagram::GamepadInput {
            controller_id: 2,
            seq: 77,
            ..
        }
    ));
    let pointer = KvmDatagram::PointerRunningTotal {
        session_epoch: 1,
        seq: 1,
        total_dx: 1,
        total_dy: 2,
    };
    assert_eq!(GamepadState::from_datagram(&pointer), None);
}

#[test]
fn gamepad_reader_lists_real_pads_and_emits_sequenced_datagrams() {
    let mut reader = GamepadReader::new().expect("gilrs initialises");
    for pad in reader.pads() {
        assert_ne!(pad.name, "");
        assert!(pad.name.len() <= 128);
    }
    let mut last = std::collections::HashMap::new();
    for _ in 0..3 {
        for dgram in reader.poll() {
            let KvmDatagram::GamepadInput {
                controller_id,
                seq,
                buttons_mask,
                ..
            } = dgram
            else {
                panic!("poll must only yield GamepadInput");
            };
            assert_eq!(buttons_mask & !button::ALL, 0);
            let prev = last.insert(controller_id, seq).unwrap_or(0);
            assert!(seq > prev, "seq must increase per controller");
        }
    }
}

// ---- Tier 1: V4L2 / uinput ABI and device probing ----------------------------------------

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod linux_abi {
    use std::mem::{align_of, size_of};

    use konnext_platform::camera_gamepad::button;
    use konnext_platform::camera_gamepad::linux::{
        EVDEV_BUTTONS, IOCTL_NUMBERS, V4l2Buffer, V4l2Capability, V4l2FmtDesc, V4l2Format,
        V4l2FrmIvalEnum, V4l2FrmSizeEnum, V4l2PixFormat, V4l2RequestBuffers, V4l2StreamParm,
    };

    #[test]
    fn v4l2_struct_sizes_match_the_64_bit_kernel_abi() {
        assert_eq!(size_of::<V4l2Capability>(), 104);
        assert_eq!(size_of::<V4l2FmtDesc>(), 64);
        assert_eq!(size_of::<V4l2PixFormat>(), 48);
        assert_eq!(size_of::<V4l2Format>(), 208);
        assert_eq!(align_of::<V4l2Format>(), 8);
        assert_eq!(size_of::<V4l2RequestBuffers>(), 20);
        assert_eq!(size_of::<V4l2Buffer>(), 88);
        assert_eq!(size_of::<V4l2StreamParm>(), 204);
        assert_eq!(size_of::<V4l2FrmSizeEnum>(), 44);
        assert_eq!(size_of::<V4l2FrmIvalEnum>(), 52);
        assert_eq!(size_of::<libc::input_event>(), 24);
        assert_eq!(size_of::<libc::uinput_setup>(), 92);
        assert_eq!(size_of::<libc::uinput_abs_setup>(), 28);
    }

    #[test]
    fn v4l2_field_offsets_match_the_kernel_abi() {
        let buf = V4l2Buffer {
            index: 0,
            type_: 0,
            bytesused: 0,
            flags: 0,
            field: 0,
            timestamp: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            timecode: [0; 4],
            sequence: 0,
            memory: 0,
            m: 0,
            length: 0,
            reserved2: 0,
            request_fd: 0,
        };
        let base = std::ptr::from_ref(&buf) as usize;
        let off = |ptr: *const u8| ptr as usize - base;
        assert_eq!(off(std::ptr::from_ref(&buf.timestamp).cast()), 24);
        assert_eq!(off(std::ptr::from_ref(&buf.sequence).cast()), 56);
        assert_eq!(off(std::ptr::from_ref(&buf.m).cast()), 64);
        assert_eq!(off(std::ptr::from_ref(&buf.length).cast()), 72);
        assert_eq!(off(std::ptr::from_ref(&buf.request_fd).cast()), 80);
    }

    #[test]
    fn ioctl_numbers_equal_the_published_videodev2_values() {
        let expected: [(&str, u32); 13] = [
            ("VIDIOC_QUERYCAP", 0x8068_5600),
            ("VIDIOC_ENUM_FMT", 0xc040_5602),
            ("VIDIOC_G_FMT", 0xc0d0_5604),
            ("VIDIOC_S_FMT", 0xc0d0_5605),
            ("VIDIOC_REQBUFS", 0xc014_5608),
            ("VIDIOC_QUERYBUF", 0xc058_5609),
            ("VIDIOC_QBUF", 0xc058_560f),
            ("VIDIOC_DQBUF", 0xc058_5611),
            ("VIDIOC_STREAMON", 0x4004_5612),
            ("VIDIOC_STREAMOFF", 0x4004_5613),
            ("VIDIOC_S_PARM", 0xc0cc_5616),
            ("VIDIOC_ENUM_FRAMESIZES", 0xc02c_564a),
            ("VIDIOC_ENUM_FRAMEINTERVALS", 0xc034_564b),
        ];
        for ((name, got), (exp_name, exp)) in IOCTL_NUMBERS.iter().zip(expected) {
            assert_eq!(*name, exp_name);
            assert_eq!(&got.to_le_bytes()[..4], &exp.to_le_bytes(), "{name}");
        }
    }

    #[test]
    fn every_wire_button_maps_to_exactly_one_distinct_evdev_code() {
        assert_eq!(
            EVDEV_BUTTONS.iter().fold(0, |mask, (bit, _)| mask | bit),
            button::ALL
        );
        let mut codes: Vec<u16> = EVDEV_BUTTONS.iter().map(|(_, code)| *code).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), EVDEV_BUTTONS.len());
        assert!(EVDEV_BUTTONS.iter().all(|(bit, _)| bit.is_power_of_two()));
    }
}

#[test]
fn camera_enumeration_returns_real_capture_devices_or_unsupported() {
    let result = enumerate_cameras();
    if cfg!(all(target_os = "linux", target_pointer_width = "64")) {
        // An empty list is valid on a machine without cameras; every entry must be coherent.
        for cam in result.expect("enumeration succeeds on linux") {
            assert!(cam.path.to_string_lossy().starts_with("/dev/video"));
            assert_eq!(cam.info.device_id, cam.path.to_string_lossy());
            cam.info.validate().expect("info is protocol-valid");
            assert_ne!(cam.modes.len(), 0);
            assert!(
                cam.modes
                    .iter()
                    .all(|m| m.width > 0 && m.height > 0 && (1..=120).contains(&m.fps))
            );
            assert!(cam.modes.iter().any(|m| m.width == cam.info.max_width
                && m.height == cam.info.max_height
                && m.fps == cam.info.max_fps));
        }
    } else {
        assert!(matches!(result, Err(CameraError::Unsupported { .. })));
    }
}

#[test]
fn opening_missing_devices_reports_real_errors() {
    let missing = std::path::Path::new("/dev/konnext-no-such-video-node");
    let req = CaptureRequest {
        width: 640,
        height: 480,
        fps: 30,
        prefer: PixelFormat::Mjpeg,
    };
    let expect_err = |err: CameraError| {
        if cfg!(all(target_os = "linux", target_pointer_width = "64")) {
            assert!(
                matches!(&err, CameraError::Unavailable { path, .. } if path.contains("no-such")),
                "got {err:?}"
            );
        } else {
            assert!(
                matches!(err, CameraError::Unsupported { .. }),
                "got {err:?}"
            );
        }
    };
    expect_err(
        CameraCapture::open(missing, &req)
            .err()
            .expect("capture must fail"),
    );
    expect_err(
        VirtualCameraWriter::open(missing, 320, 240)
            .err()
            .expect("writer must fail"),
    );
}

#[test]
fn gamepad_injector_validates_names_and_is_explicit_about_support() {
    let long = "x".repeat(200);
    let err = UinputGamepad::create(&long).err().expect("must fail");
    if cfg!(all(target_os = "linux", target_pointer_width = "64")) {
        assert!(matches!(err, CameraError::Invalid(_)), "got {err:?}");
        assert!(matches!(
            UinputGamepad::create("").err().expect("empty name"),
            CameraError::Invalid(_)
        ));
    } else {
        assert!(
            matches!(err, CameraError::Unsupported { .. }),
            "got {err:?}"
        );
    }
}

// ---- Tier 2: privileged (v4l2loopback, uinput) --------------------------------------------

#[cfg(all(target_os = "linux", feature = "tier-privileged"))]
mod tier_privileged {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use konnext_platform::camera_gamepad::linux::{
        ABS_RX, ABS_RY, ABS_RZ, ABS_X, ABS_Y, ABS_Z, EVDEV_BUTTONS,
    };
    use konnext_platform::camera_gamepad::{
        CameraCapture, CaptureRequest, GamepadState, PixelFormat, UinputGamepad,
        VirtualCameraWriter, button, find_virtual_cameras, verify_frame,
    };
    use uuid::Uuid;

    fn pattern(width: u32, height: u32) -> Vec<u8> {
        (0..width * height * 2)
            .map(|idx| {
                u8::try_from(((idx % width) * 3 + (idx / width) * 5 + idx % 7) % 256).unwrap_or(0)
            })
            .collect()
    }

    #[test]
    fn v4l2loopback_writer_to_capture_is_byte_identical() {
        let devices = find_virtual_cameras().expect("scan /dev/video*");
        let device = devices
            .iter()
            .find(|dev| dev.driver == "v4l2 loopback")
            .unwrap_or_else(|| panic!("BLOCKED/NOT EXECUTED: no v4l2loopback output device"));
        let (width, height) = (320, 240);
        let mut writer =
            VirtualCameraWriter::open(&device.path, width, height).expect("open loopback output");
        let status = writer.status().clone();
        assert_eq!(status.pixel, PixelFormat::Yuyv);
        assert_eq!((status.width, status.height), (width, height));
        assert_eq!(status.device.path, device.path);
        let frame = pattern(width, height);
        assert_eq!(writer.frame_len(), frame.len());
        writer
            .write_frame(&frame)
            .expect("prime first loopback frame");

        let stop = Arc::new(AtomicBool::new(false));
        let producer = {
            let (stop, frame) = (Arc::clone(&stop), frame.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    writer.write_frame(&frame).expect("write frame");
                    std::thread::sleep(Duration::from_millis(30));
                }
            })
        };
        let req = CaptureRequest {
            width,
            height,
            fps: 30,
            prefer: PixelFormat::Yuyv,
        };
        let mut capture = CameraCapture::open(&device.path, &req).expect("open loopback capture");
        assert_eq!(capture.format(), (PixelFormat::Yuyv, width, height));
        for seq in 0..3u64 {
            let raw = capture.next_frame(Duration::from_secs(5)).expect("frame");
            assert_eq!(raw.data, frame, "captured bytes equal written bytes");
            let (meta, payload) = raw
                .clone()
                .into_wire(Uuid::from_u128(9), seq)
                .expect("wire");
            assert_eq!(meta.blake3_hash, *blake3::hash(&payload).as_bytes());
            assert!(verify_frame(&meta, &payload));
            assert_eq!(blake3::hash(&raw.data), blake3::hash(&frame));
        }
        stop.store(true, Ordering::Relaxed);
        producer.join().expect("producer thread");
    }

    fn read_events(file: &mut std::fs::File, want: usize) -> Vec<(u16, u16, i32)> {
        const EVENT_SIZE: usize = std::mem::size_of::<libc::input_event>();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut events = Vec::new();
        let mut buf = vec![0u8; EVENT_SIZE * 64];
        while Instant::now() < deadline && events.len() < want {
            match file.read(&mut buf) {
                Ok(n) => {
                    for chunk in buf[..n].as_chunks::<EVENT_SIZE>().0 {
                        // SAFETY: chunk is `[u8; EVENT_SIZE]` of initialised bytes and
                        // input_event is plain integers; read_unaligned tolerates any alignment.
                        let ev: libc::input_event =
                            unsafe { std::ptr::read_unaligned(chunk.as_ptr().cast()) };
                        events.push((ev.type_, ev.code, ev.value));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("read evdev: {err}"),
            }
        }
        events
    }

    #[test]
    fn uinput_gamepad_emits_matching_evdev_events() {
        let mut pad = UinputGamepad::create("Konnext TDD Gamepad")
            .unwrap_or_else(|err| panic!("BLOCKED/NOT EXECUTED: /dev/uinput unavailable: {err}"));
        let path = pad
            .event_path()
            .unwrap_or_else(|| panic!("BLOCKED/NOT EXECUTED: /dev/uinput sysfs node missing"))
            .to_path_buf();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut node = loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
            {
                Ok(file) => break file,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(err) => {
                    panic!(
                        "BLOCKED/NOT EXECUTED: /dev/uinput event node {} unreadable: {err}",
                        path.display()
                    )
                }
            }
        };

        let state = GamepadState {
            buttons_mask: button::SOUTH
                | button::NORTH
                | button::DPAD_LEFT
                | button::RIGHT_TRIGGER
                | button::START,
            lx: 12_000,
            ly: -20_000,
            rx: -32_767,
            ry: 32_767,
            lt: 200,
            rt: 17,
        };
        pad.inject(&state.to_datagram(0, 1)).expect("inject");
        let mut expected: Vec<(u16, u16, i32)> = EVDEV_BUTTONS
            .iter()
            .filter(|(bit, _)| state.buttons_mask & bit != 0)
            .map(|(_, code)| (1, *code, 1))
            .collect();
        expected.extend([
            (3, ABS_X, 12_000),
            (3, ABS_Y, 20_000),
            (3, ABS_RX, -32_767),
            (3, ABS_RY, -32_767),
            (3, ABS_Z, 200),
            (3, ABS_RZ, 17),
        ]);
        let got = read_events(&mut node, expected.len() + 1);
        assert_eq!(
            got.last(),
            Some(&(0, 0, 0)),
            "SYN_REPORT terminates the frame: {got:?}"
        );
        let mut got_state: Vec<_> = got.iter().copied().filter(|ev| ev.0 != 0).collect();
        got_state.sort_unstable();
        expected.sort_unstable();
        assert_eq!(got_state, expected);

        // Release every button: only EV_KEY value 0 events follow (axes unchanged).
        pad.inject_state(&GamepadState {
            buttons_mask: 0,
            ..state
        })
        .expect("release");
        let released = read_events(&mut node, 6);
        let mut keys: Vec<_> = released.iter().copied().filter(|ev| ev.0 == 1).collect();
        keys.sort_unstable();
        let mut want: Vec<_> = EVDEV_BUTTONS
            .iter()
            .filter(|(bit, _)| state.buttons_mask & bit != 0)
            .map(|(_, code)| (1, *code, 0))
            .collect();
        want.sort_unstable();
        assert_eq!(keys, want);
    }
}

// ---- Tier 4: hardware-in-the-loop ---------------------------------------------------------

#[cfg(all(target_os = "linux", target_pointer_width = "64", feature = "tier-hil"))]
mod tier_hil {
    use std::time::Duration;

    use konnext_platform::camera_gamepad::{
        CameraCapture, CaptureRequest, PixelFormat, enumerate_cameras, verify_frame,
    };
    use uuid::Uuid;

    #[test]
    fn physical_camera_delivers_three_real_frames() {
        let cams = enumerate_cameras().expect("enumerate");
        let cam = cams
            .first()
            .unwrap_or_else(|| panic!("BLOCKED/NOT EXECUTED: no physical camera"));
        let smallest = cam
            .modes
            .iter()
            .min_by_key(|mode| u64::from(mode.width) * u64::from(mode.height))
            .expect("enumerated camera has at least one mode");
        let req = CaptureRequest {
            width: smallest.width,
            height: smallest.height,
            fps: smallest.fps,
            prefer: smallest.pixel,
        };
        let mut capture = CameraCapture::open(&cam.path, &req).expect("open camera");
        let (pixel, width, height) = capture.format();
        let id = Uuid::from_u128(0xCA11);
        let mut last_seq = None;
        for seq in 0..3u64 {
            let raw = capture.next_frame(Duration::from_secs(10)).expect("frame");
            assert_eq!((raw.width, raw.height, raw.pixel), (width, height, pixel));
            match pixel {
                PixelFormat::Mjpeg => assert_eq!(&raw.data[..2], &[0xFF, 0xD8], "JPEG SOI"),
                PixelFormat::Yuyv => assert!(raw.data.len() >= (width * height * 2) as usize),
            }
            if let Some(prev) = last_seq {
                assert!(raw.sequence >= prev, "sequence must not go backwards");
            }
            last_seq = Some(raw.sequence);
            let (meta, payload) = raw.into_wire(id, seq).expect("wire");
            assert!(verify_frame(&meta, &payload));
        }
    }
}
