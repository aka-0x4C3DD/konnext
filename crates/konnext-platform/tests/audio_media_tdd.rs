//! Real Tier-1 and Tier-3 (`tier-desktop-session`) tests for `audio_media`.

use konnext_platform::audio_media::mixer::{merge_entries, parse_sink_inputs, resolve_targets};
use konnext_platform::audio_media::{AudioError, JitterBuffer, Packetizer, decode_pcm, encode_pcm};
use konnext_proto::media::{
    AudioPcmPacket, AudioSampleFormat, AudioStreamConfig, MAX_AUDIO_PACKET_BYTES,
    MixerUpdateCommand,
};
use uuid::Uuid;

/// Captured verbatim from `pactl 17.0` (`PipeWire` 1.6) on Linux, extended with
/// multi-stream, stereo, over-100% amplification, and missing-binary cases.
const PACTL_SINK_INPUTS_FIXTURE: &str = r#"[
  {
    "index": 1522,
    "driver": "PipeWire",
    "owner_module": null,
    "client": "1521",
    "sink": 64,
    "sample_specification": "s16le 1ch 8000Hz",
    "channel_map": "mono",
    "corked": false,
    "mute": true,
    "volume": {
      "mono": {
        "value": 65536,
        "value_percent": "100%",
        "db": "0.00 dB"
      }
    },
    "balance": 0.0,
    "properties": {
      "client.api": "pipewire-pulse",
      "application.name": "konnext-fixture",
      "media.name": "/dev/zero",
      "application.process.id": "2078380",
      "application.process.binary": "pacat"
    }
  },
  {
    "index": 1523,
    "driver": "PipeWire",
    "mute": false,
    "volume": {
      "mono": { "value": 32768, "value_percent": "50%", "db": "-18.06 dB" }
    },
    "properties": {
      "application.name": "konnext-fixture-2",
      "application.process.binary": "pacat"
    }
  },
  {
    "index": 1801,
    "driver": "PipeWire",
    "mute": false,
    "volume": {
      "front-left": { "value": 88473, "value_percent": "135%", "db": "7.81 dB" },
      "front-right": { "value": 88473, "value_percent": "135%", "db": "7.81 dB" }
    },
    "properties": {
      "application.name": "Firefox",
      "application.process.binary": "firefox"
    }
  },
  {
    "index": 2048,
    "driver": "PipeWire",
    "mute": false,
    "volume": {
      "mono": { "value": 117964, "value_percent": "180%", "db": "15.30 dB" }
    },
    "properties": {
      "media.name": "Notification Bell"
    }
  }
]"#;

fn sample_config(format: AudioSampleFormat) -> AudioStreamConfig {
    AudioStreamConfig {
        stream_id: Uuid::new_v4(),
        sample_rate: 48_000,
        channels: 2,
        format,
        enabled: true,
    }
}

fn dummy_packet(stream_id: Uuid, seq: u64) -> AudioPcmPacket {
    AudioPcmPacket {
        stream_id,
        seq,
        timestamp_ms: seq * 20,
        data: vec![u8::try_from(seq & 0xFF).unwrap_or(0); 16],
    }
}

#[test]
fn packetizer_enforces_max_packet_bytes_and_monotonic_sequence() {
    let mut bad = sample_config(AudioSampleFormat::S16Le);
    bad.channels = 0;
    assert!(matches!(
        Packetizer::new(&bad, 20),
        Err(AudioError::Proto(_))
    ));
    bad.channels = 2;
    bad.sample_rate = 4_000;
    assert!(matches!(
        Packetizer::new(&bad, 20),
        Err(AudioError::Proto(_))
    ));

    let f32_cfg = sample_config(AudioSampleFormat::F32Le);
    let capped = Packetizer::new(&f32_cfg, 10_000).expect("clamp huge duration");
    assert!(capped.packet_bytes() <= MAX_AUDIO_PACKET_BYTES);
    assert_eq!(capped.packet_bytes() % 8, 0);

    let cfg = sample_config(AudioSampleFormat::S16Le);
    let mut pkt = Packetizer::new(&cfg, 20).expect("20 ms packetizer");
    assert_eq!(pkt.packet_bytes(), 3_840);

    let mut raw = vec![0x2A_u8; 10_000];
    raw.extend_from_slice(&[1, 2, 3]);
    let mut emitted = pkt.push(&raw);
    assert_eq!(emitted.len(), 2);
    assert_eq!(emitted[0].seq, 0);
    assert_eq!(emitted[0].timestamp_ms, 0);
    assert_eq!(emitted[1].seq, 1);
    assert_eq!(emitted[1].timestamp_ms, 20);

    let tail = pkt.flush().expect("remaining whole frames");
    assert_eq!(tail.seq, 2);
    assert_eq!(tail.timestamp_ms, 40);
    assert_eq!(tail.data.len(), 2_320);
    assert!(pkt.flush().is_none());

    emitted.push(tail);
    for p in &emitted {
        assert_eq!(p.stream_id, cfg.stream_id);
        p.validate().expect("packet satisfies wire bounds");
    }
}

#[test]
fn pcm_encode_decode_roundtrips_s16le_and_f32le() {
    let input = [-1.5_f32, -0.5, 0.0, 0.25, 1.5];

    let mut f32_bytes = Vec::new();
    encode_pcm(&input, AudioSampleFormat::F32Le, &mut f32_bytes);
    f32_bytes.push(0xFF);
    let f32_out = decode_pcm(&f32_bytes, AudioSampleFormat::F32Le);
    assert_eq!(f32_out, input);

    let mut s16_bytes = Vec::new();
    encode_pcm(&input, AudioSampleFormat::S16Le, &mut s16_bytes);
    s16_bytes.push(0xFF);
    let s16_out = decode_pcm(&s16_bytes, AudioSampleFormat::S16Le);
    let expected = [-1.0_f32, -0.5, 0.0, 0.25, 1.0];
    assert_eq!(s16_out.len(), expected.len());
    for (got, want) in s16_out.iter().zip(expected) {
        assert!((got - want).abs() < 1e-4, "got {got}, want {want}");
    }
}

#[test]
fn jitter_buffer_reorders_drops_duplicates_and_late_packets() {
    let id = Uuid::new_v4();
    let mut jb = JitterBuffer::new(4);
    assert!(jb.pop().is_none());
    assert_eq!(jb.stats().underruns, 1);

    jb.push(dummy_packet(id, 2));
    jb.push(dummy_packet(id, 2));
    jb.push(dummy_packet(id, 0));
    jb.push(dummy_packet(id, 1));
    assert_eq!(jb.stats().duplicates_dropped, 1);
    assert_eq!(jb.len(), 3);

    assert_eq!(jb.pop().map(|p| p.seq), Some(0));
    assert_eq!(jb.pop().map(|p| p.seq), Some(1));
    assert_eq!(jb.pop().map(|p| p.seq), Some(2));
    assert!(jb.is_empty());
    assert_eq!(jb.stats().lost, 0);

    jb.push(dummy_packet(id, 0));
    jb.push(dummy_packet(id, 2));
    assert_eq!(jb.stats().late_dropped, 2);
    assert!(jb.is_empty());
}

#[test]
fn jitter_buffer_bounds_depth_and_skips_missing_after_window() {
    let id = Uuid::new_v4();
    let mut jb = JitterBuffer::new(3);
    for seq in 0..4 {
        jb.push(dummy_packet(id, seq));
    }
    assert_eq!(jb.len(), 3);
    assert_eq!(jb.stats().overruns, 1);

    jb.push(dummy_packet(id, 0));
    assert_eq!(jb.stats().late_dropped, 1);

    assert_eq!(jb.pop().map(|p| p.seq), Some(1));
    assert_eq!(jb.pop().map(|p| p.seq), Some(2));
    assert_eq!(jb.pop().map(|p| p.seq), Some(3));

    // Seq 4 is lost; buffer waits until full (`max_depth == 3`) before skipping.
    jb.push(dummy_packet(id, 5));
    assert!(jb.pop().is_none());
    assert_eq!(jb.stats().underruns, 1);

    jb.push(dummy_packet(id, 6));
    jb.push(dummy_packet(id, 7));
    assert_eq!(jb.pop().map(|p| p.seq), Some(5));
    assert_eq!(jb.stats().lost, 1);
    assert_eq!(jb.pop().map(|p| p.seq), Some(6));
    assert_eq!(jb.pop().map(|p| p.seq), Some(7));
}

#[test]
fn pactl_fixture_and_live_server_parse_and_validate_app_ids() {
    let parsed = parse_sink_inputs(PACTL_SINK_INPUTS_FIXTURE).expect("parse real pactl json");
    assert_eq!(parsed.len(), 4);
    assert_eq!(
        resolve_targets(&parsed, "pacat").expect("pacat indices"),
        vec![1522, 1523]
    );
    assert_eq!(
        resolve_targets(&parsed, "2048").expect("fallback numeric index"),
        vec![2048]
    );
    assert!(matches!(
        resolve_targets(&parsed, "; rm -rf /"),
        Err(AudioError::InvalidAppId)
    ));
    assert!(matches!(
        resolve_targets(&parsed, "$(id)"),
        Err(AudioError::InvalidAppId)
    ));

    let merged = merge_entries(&parsed);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].app_id, "pacat");
    assert_eq!(merged[0].name, "konnext-fixture");
    assert_eq!(merged[0].volume_percent, 100);
    assert!(!merged[0].muted, "unmuted stream keeps merged app unmuted");
    assert_eq!(merged[1].app_id, "firefox");
    assert_eq!(merged[1].volume_percent, 135);
    assert_eq!(merged[2].app_id, "2048");
    assert_eq!(merged[2].name, "Notification Bell");
    assert_eq!(merged[2].volume_percent, 150, "clamped to protocol max 150");
    for entry in &merged {
        entry
            .validate()
            .expect("merged entry satisfies wire bounds");
    }

    #[cfg(target_os = "linux")]
    if let Ok(live) = konnext_platform::audio_media::list_mixer_apps() {
        for entry in &live {
            entry.validate().expect("live pactl entry valid");
        }
        let missing = MixerUpdateCommand {
            app_id: "__konnext_nonexistent_sink_input__".to_owned(),
            volume_percent: 50,
            muted: false,
        };
        assert!(matches!(
            konnext_platform::audio_media::apply_mixer_update(&missing),
            Err(AudioError::InvalidAppId)
        ));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = MixerUpdateCommand {
        app_id: "pacat".to_owned(),
        volume_percent: 50,
        muted: false,
    };
}

#[cfg(target_os = "linux")]
mod linux_mpris {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use konnext_platform::audio_media::AudioError;
    use konnext_platform::audio_media::now_playing::{control_on, list_now_playing_on};
    use konnext_proto::media::{MprisAction, MprisControlCommand};
    use zbus::{ObjectPath, OwnedVariant, Str, Variant};

    #[derive(Default)]
    struct PlayerState {
        status: String,
        position_us: i64,
        last_track: String,
        calls: Vec<&'static str>,
    }

    struct RealTestMprisPlayer {
        state: Arc<Mutex<PlayerState>>,
    }

    #[allow(clippy::unused_self, clippy::needless_pass_by_value)]
    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl RealTestMprisPlayer {
        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, OwnedVariant> {
            let mut m = HashMap::new();
            let track = ObjectPath::from_static_str_unchecked("/org/konnext/track/42");
            m.insert("mpris:trackid".into(), OwnedVariant::from(track));
            m.insert(
                "xesam:title".into(),
                OwnedVariant::from(Str::from_static("Midnight Signal")),
            );
            let artists = vec![Str::from_static("Konnext Ensemble")];
            m.insert(
                "xesam:artist".into(),
                OwnedVariant::try_from(Variant::from(artists)).expect("artist array"),
            );
            m.insert(
                "xesam:album".into(),
                OwnedVariant::from(Str::from_static("Phase Two")),
            );
            m.insert("mpris:length".into(), OwnedVariant::from(245_000_000_i64));
            m
        }

        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.state.lock().expect("player lock").status.clone()
        }

        #[zbus(property)]
        fn position(&self) -> i64 {
            self.state.lock().expect("player lock").position_us
        }

        fn play(&mut self) {
            let mut s = self.state.lock().expect("player lock");
            s.status = "Playing".into();
            s.calls.push("Play");
        }

        fn pause(&mut self) {
            let mut s = self.state.lock().expect("player lock");
            s.status = "Paused".into();
            s.calls.push("Pause");
        }

        fn play_pause(&mut self) {
            let mut s = self.state.lock().expect("player lock");
            s.status = if s.status == "Playing" {
                "Paused".into()
            } else {
                "Playing".into()
            };
            s.calls.push("PlayPause");
        }

        fn stop(&mut self) {
            let mut s = self.state.lock().expect("player lock");
            s.status = "Stopped".into();
            s.calls.push("Stop");
        }

        fn next(&mut self) {
            self.state.lock().expect("player lock").calls.push("Next");
        }

        fn previous(&mut self) {
            self.state
                .lock()
                .expect("player lock")
                .calls
                .push("Previous");
        }

        fn set_position(&mut self, track_id: ObjectPath<'_>, position: i64) {
            let mut s = self.state.lock().expect("player lock");
            s.last_track = track_id.to_string();
            s.position_us = position;
            s.calls.push("SetPosition");
        }
    }

    async fn dispatch_all_controls(client: &zbus::Connection, bus_name: &str) {
        for action in [
            MprisAction::PlayPause,
            MprisAction::Play,
            MprisAction::Pause,
            MprisAction::Next,
            MprisAction::Previous,
            MprisAction::SeekTo {
                position_ms: 98_765,
            },
            MprisAction::Stop,
        ] {
            control_on(
                client,
                &MprisControlCommand {
                    player_id: bus_name.to_owned(),
                    action,
                },
            )
            .await
            .expect("MPRIS control succeeds");
        }
    }

    #[tokio::test]
    async fn mpris_client_reads_metadata_and_dispatches_controls_over_real_dbus() {
        let has_bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
        assert!(has_bus, "BLOCKED/NOT EXECUTED: no D-Bus session bus");

        let state = Arc::new(Mutex::new(PlayerState {
            status: "Playing".into(),
            position_us: 12_500_000,
            last_track: String::new(),
            calls: Vec::new(),
        }));
        let bus_name = format!("org.mpris.MediaPlayer2.konnext_tdd_{}", std::process::id());
        let _server = zbus::connection::Builder::session()
            .name(bus_name.as_str())
            .serve_at(
                "/org/mpris/MediaPlayer2",
                RealTestMprisPlayer {
                    state: state.clone(),
                },
            )
            .build()
            .await
            .expect("serve real MPRIS player on session bus");

        let client = zbus::connection::Builder::session()
            .build()
            .await
            .expect("open independent client D-Bus connection");

        let players = list_now_playing_on(&client)
            .await
            .expect("list MPRIS players");
        let np = players
            .iter()
            .find(|p| p.player_id == bus_name)
            .expect("our MPRIS player discovered");
        np.validate()
            .expect("MprisNowPlaying satisfies wire bounds");
        assert_eq!(np.title, "Midnight Signal");
        assert_eq!(np.artist, "Konnext Ensemble");
        assert_eq!(np.album, "Phase Two");
        assert!(np.playing);
        assert_eq!(np.position_ms, 12_500);
        assert_eq!(np.length_ms, 245_000);

        dispatch_all_controls(&client, &bus_name).await;

        let updated = list_now_playing_on(&client)
            .await
            .expect("re-read MPRIS")
            .into_iter()
            .find(|p| p.player_id == bus_name)
            .expect("player still present");
        assert!(!updated.playing);
        assert_eq!(updated.position_ms, 98_765);

        {
            let guard = state.lock().expect("player lock");
            assert_eq!(guard.last_track, "/org/konnext/track/42");
            assert_eq!(
                guard.calls,
                vec![
                    "PlayPause",
                    "Play",
                    "Pause",
                    "Next",
                    "Previous",
                    "SetPosition",
                    "Stop",
                ]
            );
        }

        let bad = MprisControlCommand {
            player_id: "org.mpris.MediaPlayer2.nonexistent_konnext".into(),
            action: MprisAction::Play,
        };
        assert!(matches!(
            control_on(&client, &bad).await,
            Err(AudioError::InvalidPlayerId)
        ));
    }
}

#[cfg(feature = "tier-desktop-session")]
mod desktop_session_audio {
    use std::time::Duration;

    use konnext_platform::audio_media::{
        AudioCapture, AudioError, AudioPlayback, Packetizer, default_input_stream_config,
        default_output_stream_config, encode_pcm, list_devices,
    };
    use uuid::Uuid;

    #[tokio::test]
    async fn live_cpal_capture_and_playback_stream_packets_end_to_end() {
        let devices = list_devices()
            .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: audio host unavailable: {e}"));
        assert!(
            !devices.inputs.is_empty() && !devices.outputs.is_empty(),
            "BLOCKED/NOT EXECUTED: no default audio device (inputs={}, outputs={})",
            devices.inputs.len(),
            devices.outputs.len()
        );

        let in_cfg = default_input_stream_config(Uuid::new_v4(), None)
            .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: no default input device: {e}"));
        let (capture, mut rx) = AudioCapture::start(&in_cfg, None)
            .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: capture start failed: {e}"));

        for expected_seq in 0..3_u64 {
            let pkt = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .expect("capture packet within 3s")
                .expect("capture channel open");
            pkt.validate().expect("captured packet valid");
            assert_eq!(pkt.stream_id, in_cfg.stream_id);
            assert_eq!(pkt.seq, expected_seq);
        }
        let _ = capture.dropped_packets();
        drop(capture);

        let out_cfg = default_output_stream_config(Uuid::new_v4(), None)
            .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: no default output device: {e}"));
        let playback = AudioPlayback::start(&out_cfg, None, 8)
            .unwrap_or_else(|e| panic!("BLOCKED/NOT EXECUTED: playback start failed: {e}"));

        let mut packetizer = Packetizer::new(&out_cfg, 20).expect("output packetizer");
        let silence_samples =
            vec![0.0_f32; (out_cfg.sample_rate as usize / 5) * usize::from(out_cfg.channels)];
        let mut silence_bytes = Vec::new();
        encode_pcm(&silence_samples, out_cfg.format, &mut silence_bytes);
        let packets = packetizer.push(&silence_bytes);
        assert!(packets.len() >= 4);
        for pkt in packets {
            playback.push(pkt).expect("push silent packet");
        }

        let mut wrong_stream = Packetizer::new(&in_cfg, 20)
            .expect("wrong packetizer")
            .push(&vec![0_u8; 8_000]);
        assert!(matches!(
            playback.push(wrong_stream.remove(0)),
            Err(AudioError::InvalidConfig(_))
        ));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while playback.stats().frames_played == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            playback.stats().frames_played > 0,
            "expected real cpal output callback to consume frames"
        );
    }
}
