//! Real `cpal` capture/playback producing and consuming [`AudioPcmPacket`]s.
//!
//! `cpal` streams are not `Send` on every backend, so each stream lives on its
//! own thread; the handles here are `Send` and stop the stream on drop.
//! No resampling is done: the device must support the requested rate and
//! channel count exactly, otherwise `start` fails with [`AudioError::Device`].

use super::AudioError;

/// Packet duration used by [`AudioCapture`].
pub const CAPTURE_PACKET_MS: u32 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    /// Stable id usable with [`AudioCapture::start`] / [`AudioPlayback::start`].
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioDevices {
    pub outputs: Vec<AudioDeviceInfo>,
    pub inputs: Vec<AudioDeviceInfo>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackStats {
    pub jitter: super::JitterStats,
    pub frames_played: u64,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod desktop_audio {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread::{self, JoinHandle};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{
        Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig,
    };
    use konnext_proto::media::{AudioPcmPacket, AudioSampleFormat, AudioStreamConfig};
    use tokio::sync::mpsc as tokio_mpsc;
    use uuid::Uuid;

    use super::{AudioDeviceInfo, AudioDevices, AudioError, CAPTURE_PACKET_MS, PlaybackStats};
    use crate::audio_media::{JitterBuffer, Packetizer, decode_pcm, encode_pcm};

    const CAPTURE_QUEUE_PACKETS: usize = 64;

    fn dev_err(e: impl std::fmt::Display) -> AudioError {
        AudioError::Device(e.to_string())
    }

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn describe(device: &Device, default_id: Option<&str>) -> Option<AudioDeviceInfo> {
        let id = device.id().ok()?.to_string();
        let name = device
            .description()
            .map_or_else(|_| id.clone(), |d| d.name().to_owned());
        Some(AudioDeviceInfo {
            is_default: default_id == Some(id.as_str()),
            id,
            name,
        })
    }

    fn id_of(device: Option<Device>) -> Option<String> {
        device?.id().ok().map(|i| i.to_string())
    }

    /// Enumerate input and output devices of the default host.
    pub fn list_devices() -> Result<AudioDevices, AudioError> {
        let host = cpal::default_host();
        let out_default = id_of(host.default_output_device());
        let in_default = id_of(host.default_input_device());
        let outputs = host
            .output_devices()
            .map_err(dev_err)?
            .filter_map(|d| describe(&d, out_default.as_deref()))
            .collect();
        let inputs = host
            .input_devices()
            .map_err(dev_err)?
            .filter_map(|d| describe(&d, in_default.as_deref()))
            .collect();
        Ok(AudioDevices { outputs, inputs })
    }

    fn find_device(device_id: Option<&str>, input: bool) -> Result<Device, AudioError> {
        let host = cpal::default_host();
        let kind = if input { "input" } else { "output" };
        match device_id {
            Some(id) => {
                let id = id.parse().map_err(dev_err)?;
                host.device_by_id(&id).ok_or(AudioError::NoDevice(kind))
            }
            None if input => host
                .default_input_device()
                .ok_or(AudioError::NoDevice(kind)),
            None => host
                .default_output_device()
                .ok_or(AudioError::NoDevice(kind)),
        }
    }

    fn to_wire_config(
        stream_id: Uuid,
        sup: &SupportedStreamConfig,
    ) -> Result<AudioStreamConfig, AudioError> {
        let channels = u8::try_from(sup.channels().min(8)).unwrap_or(2).max(1);
        let format = match sup.sample_format() {
            SampleFormat::I16 => AudioSampleFormat::S16Le,
            _ => AudioSampleFormat::F32Le,
        };
        let cfg = AudioStreamConfig {
            stream_id,
            sample_rate: sup.sample_rate(),
            channels,
            format,
            enabled: true,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    /// Query the native stream configuration of an input device (default when `None`).
    pub fn default_input_stream_config(
        stream_id: Uuid,
        device_id: Option<&str>,
    ) -> Result<AudioStreamConfig, AudioError> {
        let device = find_device(device_id, true)?;
        let sup = device.default_input_config().map_err(dev_err)?;
        to_wire_config(stream_id, &sup)
    }

    /// Query the native stream configuration of an output device (default when `None`).
    pub fn default_output_stream_config(
        stream_id: Uuid,
        device_id: Option<&str>,
    ) -> Result<AudioStreamConfig, AudioError> {
        let device = find_device(device_id, false)?;
        let sup = device.default_output_config().map_err(dev_err)?;
        to_wire_config(stream_id, &sup)
    }

    /// Pick `F32` over `I16` among the formats supporting the exact rate/channels.
    fn pick_format(
        ranges: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
        fallback: Option<SupportedStreamConfig>,
        config: &AudioStreamConfig,
    ) -> Result<SampleFormat, AudioError> {
        let mut found = None;
        for r in ranges {
            let fits = r.channels() == u16::from(config.channels)
                && (r.min_sample_rate()..=r.max_sample_rate()).contains(&config.sample_rate);
            match (fits, r.sample_format()) {
                (true, SampleFormat::F32) => return Ok(SampleFormat::F32),
                (true, SampleFormat::I16) => found = Some(SampleFormat::I16),
                _ => {}
            }
        }
        if found.is_none()
            && let Some(def) = fallback
            && def.channels() == u16::from(config.channels)
            && def.sample_rate() == config.sample_rate
            && matches!(def.sample_format(), SampleFormat::F32 | SampleFormat::I16)
        {
            found = Some(def.sample_format());
        }
        found.ok_or_else(|| {
            AudioError::Device(format!(
                "device does not support {} Hz / {} ch",
                config.sample_rate, config.channels
            ))
        })
    }

    fn stream_config(config: &AudioStreamConfig) -> StreamConfig {
        StreamConfig {
            channels: u16::from(config.channels),
            sample_rate: config.sample_rate,
            buffer_size: cpal::BufferSize::Default,
        }
    }

    /// Owns a stream thread; dropping it stops the stream.
    struct StreamThread {
        stop: Option<mpsc::Sender<()>>,
        join: Option<JoinHandle<()>>,
    }

    impl StreamThread {
        fn spawn<F>(build: F) -> Result<Self, AudioError>
        where
            F: FnOnce() -> Result<Stream, AudioError> + Send + 'static,
        {
            let (ready_tx, ready_rx) = mpsc::channel();
            let (stop_tx, stop_rx) = mpsc::channel::<()>();
            let join = thread::Builder::new()
                .name("konnext-audio".into())
                .spawn(move || {
                    let res = build().and_then(|s| s.play().map(|()| s).map_err(dev_err));
                    match res {
                        Ok(stream) => {
                            let _ = ready_tx.send(Ok(()));
                            let _ = stop_rx.recv();
                            drop(stream);
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                })?;
            let ready = ready_rx
                .recv()
                .map_err(|_| dev_err("audio thread exited early"));
            let this = Self {
                stop: Some(stop_tx),
                join: Some(join),
            };
            ready.and_then(|r| r).map(|()| this)
        }
    }

    impl Drop for StreamThread {
        fn drop(&mut self) {
            drop(self.stop.take());
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    /// Live capture from an input device; packets arrive on the receiver.
    pub struct AudioCapture {
        dropped: Arc<AtomicU64>,
        _thread: StreamThread,
    }

    impl AudioCapture {
        /// Start capturing `config` from `device_id` (default input when `None`).
        pub fn start(
            config: &AudioStreamConfig,
            device_id: Option<&str>,
        ) -> Result<(Self, tokio_mpsc::Receiver<AudioPcmPacket>), AudioError> {
            let packetizer = Packetizer::new(config, CAPTURE_PACKET_MS)?;
            let (tx, rx) = tokio_mpsc::channel(CAPTURE_QUEUE_PACKETS);
            let dropped = Arc::new(AtomicU64::new(0));
            let (cfg, id, drops) = (
                config.clone(),
                device_id.map(str::to_owned),
                dropped.clone(),
            );
            let thread = StreamThread::spawn(move || {
                let device = find_device(id.as_deref(), true)?;
                let def = device.default_input_config().ok();
                let format = match device.supported_input_configs() {
                    Ok(ranges) => pick_format(ranges, def, &cfg)?,
                    Err(_) => pick_format(std::iter::empty(), def, &cfg)?,
                };
                let sink = CaptureSink {
                    tx,
                    packetizer,
                    format: cfg.format,
                    dropped: drops,
                };
                let sc = stream_config(&cfg);
                match format {
                    SampleFormat::F32 => build_capture::<f32>(&device, sc, sink),
                    _ => build_capture::<i16>(&device, sc, sink),
                }
            })?;
            Ok((
                Self {
                    dropped,
                    _thread: thread,
                },
                rx,
            ))
        }

        /// Packets discarded because the consumer fell behind.
        #[must_use]
        pub fn dropped_packets(&self) -> u64 {
            self.dropped.load(Ordering::Relaxed)
        }
    }

    struct CaptureSink {
        tx: tokio_mpsc::Sender<AudioPcmPacket>,
        packetizer: Packetizer,
        format: AudioSampleFormat,
        dropped: Arc<AtomicU64>,
    }

    fn build_capture<T>(
        device: &Device,
        sc: StreamConfig,
        mut sink: CaptureSink,
    ) -> Result<Stream, AudioError>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let (mut floats, mut bytes) = (Vec::<f32>::new(), Vec::<u8>::new());
        device
            .build_input_stream(
                sc,
                move |data: &[T], _| {
                    floats.clear();
                    floats.extend(data.iter().map(|&s| f32::from_sample_(s)));
                    bytes.clear();
                    encode_pcm(&floats, sink.format, &mut bytes);
                    for packet in sink.packetizer.push(&bytes) {
                        if sink.tx.try_send(packet).is_err() {
                            sink.dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                },
                |err| tracing::warn!("audio capture stream error: {err}"),
                None,
            )
            .map_err(dev_err)
    }

    struct PlaybackShared {
        jitter: JitterBuffer,
        samples: VecDeque<f32>,
        format: AudioSampleFormat,
        channels: usize,
        started: bool,
        frames_played: u64,
    }

    impl PlaybackShared {
        fn fill<T: FromSample<f32>>(&mut self, out: &mut [T]) {
            while self.started && self.samples.len() < out.len() {
                let Some(packet) = self.jitter.pop() else {
                    break;
                };
                self.samples.extend(decode_pcm(&packet.data, self.format));
            }
            let take = self.samples.len().min(out.len());
            for (slot, s) in out.iter_mut().zip(self.samples.drain(..take)) {
                *slot = T::from_sample_(s);
            }
            self.frames_played += (take / self.channels) as u64;
        }
    }

    /// Plays pushed packets through an output device via a jitter buffer.
    pub struct AudioPlayback {
        shared: Arc<Mutex<PlaybackShared>>,
        stream_id: Uuid,
        _thread: StreamThread,
    }

    impl AudioPlayback {
        /// Start playback of `config` on `device_id` (default output when `None`).
        pub fn start(
            config: &AudioStreamConfig,
            device_id: Option<&str>,
            jitter_depth: usize,
        ) -> Result<Self, AudioError> {
            config.validate()?;
            let shared = Arc::new(Mutex::new(PlaybackShared {
                jitter: JitterBuffer::new(jitter_depth),
                samples: VecDeque::new(),
                format: config.format,
                channels: usize::from(config.channels),
                started: false,
                frames_played: 0,
            }));
            let (cfg, id, cb_shared) =
                (config.clone(), device_id.map(str::to_owned), shared.clone());
            let thread = StreamThread::spawn(move || {
                let device = find_device(id.as_deref(), false)?;
                let def = device.default_output_config().ok();
                let format = match device.supported_output_configs() {
                    Ok(ranges) => pick_format(ranges, def, &cfg)?,
                    Err(_) => pick_format(std::iter::empty(), def, &cfg)?,
                };
                let sc = stream_config(&cfg);
                match format {
                    SampleFormat::F32 => build_playback::<f32>(&device, sc, cb_shared),
                    _ => build_playback::<i16>(&device, sc, cb_shared),
                }
            })?;
            Ok(Self {
                shared,
                stream_id: config.stream_id,
                _thread: thread,
            })
        }

        /// Queue a packet; it is validated and must belong to this stream.
        pub fn push(&self, packet: AudioPcmPacket) -> Result<(), AudioError> {
            packet.validate()?;
            if packet.stream_id != self.stream_id {
                return Err(AudioError::InvalidConfig(
                    "packet for another stream".into(),
                ));
            }
            let mut shared = lock(&self.shared);
            shared.started = true;
            shared.jitter.push(packet);
            Ok(())
        }

        #[must_use]
        pub fn stats(&self) -> PlaybackStats {
            let shared = lock(&self.shared);
            PlaybackStats {
                jitter: shared.jitter.stats(),
                frames_played: shared.frames_played,
            }
        }
    }

    fn build_playback<T>(
        device: &Device,
        sc: StreamConfig,
        shared: Arc<Mutex<PlaybackShared>>,
    ) -> Result<Stream, AudioError>
    where
        T: SizedSample + FromSample<f32>,
    {
        device
            .build_output_stream(
                sc,
                move |out: &mut [T], _| lock(&shared).fill(out),
                |err| tracing::warn!("audio playback stream error: {err}"),
                None,
            )
            .map_err(dev_err)
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use desktop_audio::{
    AudioCapture, AudioPlayback, default_input_stream_config, default_output_stream_config,
    list_devices,
};

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod mobile_audio {
    use konnext_proto::media::{AudioPcmPacket, AudioStreamConfig};
    use tokio::sync::mpsc as tokio_mpsc;
    use uuid::Uuid;

    use super::{AudioDevices, AudioError, PlaybackStats};

    /// Enumerate input and output devices (requires Android/iOS native audio bridge).
    pub fn list_devices() -> Result<AudioDevices, AudioError> {
        Err(AudioError::Device(
            "audio device enumeration requires Android/iOS native bridge".into(),
        ))
    }

    /// Query the native stream configuration of an input device.
    pub fn default_input_stream_config(
        _stream_id: Uuid,
        _device_id: Option<&str>,
    ) -> Result<AudioStreamConfig, AudioError> {
        Err(AudioError::Device(
            "audio input config requires Android/iOS native bridge".into(),
        ))
    }

    /// Query the native stream configuration of an output device.
    pub fn default_output_stream_config(
        _stream_id: Uuid,
        _device_id: Option<&str>,
    ) -> Result<AudioStreamConfig, AudioError> {
        Err(AudioError::Device(
            "audio output config requires Android/iOS native bridge".into(),
        ))
    }

    /// Live capture from an input device (desktop `cpal` host; mobile uses native audio bridge).
    pub struct AudioCapture(std::convert::Infallible);

    impl AudioCapture {
        pub fn start(
            _config: &AudioStreamConfig,
            _device_id: Option<&str>,
        ) -> Result<(Self, tokio_mpsc::Receiver<AudioPcmPacket>), AudioError> {
            Err(AudioError::Device(
                "audio capture requires Android/iOS native bridge".into(),
            ))
        }

        #[must_use]
        pub const fn dropped_packets(&self) -> u64 {
            match self.0 {}
        }
    }

    /// Audio playback handle (desktop `cpal` host; mobile uses native audio bridge).
    pub struct AudioPlayback(std::convert::Infallible);

    impl AudioPlayback {
        pub fn start(
            _config: &AudioStreamConfig,
            _device_id: Option<&str>,
            _jitter_depth: usize,
        ) -> Result<Self, AudioError> {
            Err(AudioError::Device(
                "audio playback requires Android/iOS native bridge".into(),
            ))
        }

        pub fn push(&self, _packet: AudioPcmPacket) -> Result<(), AudioError> {
            match self.0 {}
        }

        #[must_use]
        pub const fn stats(&self) -> PlaybackStats {
            match self.0 {}
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub use mobile_audio::{
    AudioCapture, AudioPlayback, default_input_stream_config, default_output_stream_config,
    list_devices,
};
