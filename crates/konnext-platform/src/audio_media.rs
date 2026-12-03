//! Audio streaming, per-app mixer and now-playing control.
//!
//! * [`Packetizer`] / [`JitterBuffer`] / PCM helpers: pure logic, no OS access.
//! * [`AudioCapture`] / [`AudioPlayback`]: real `cpal` streams ([`stream`]).
//! * [`mixer`]: per-application volume (`pactl`, WASAPI sessions, `CoreAudio`).
//! * [`now_playing`]: MPRIS over D-Bus (Linux) or the OS media-session API.

use std::collections::BTreeMap;
use std::io;

use konnext_proto::media::{
    AudioPcmPacket, AudioSampleFormat, AudioStreamConfig, MAX_AUDIO_PACKET_BYTES,
};
use thiserror::Error;
use uuid::Uuid;

pub mod mixer;
pub mod now_playing;
pub mod stream;

pub use mixer::{apply_update as apply_mixer_update, list_apps as list_mixer_apps};
pub use now_playing::{control as control_now_playing, list_now_playing};
pub use stream::{
    AudioCapture, AudioDeviceInfo, AudioDevices, AudioPlayback, CAPTURE_PACKET_MS, PlaybackStats,
    default_input_stream_config, default_output_stream_config, list_devices,
};

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio device error: {0}")]
    Device(String),
    #[error("no default {0} audio device")]
    NoDevice(&'static str),
    #[error("not supported on this OS: {0}")]
    Unsupported(&'static str),
    #[error("invalid audio configuration: {0}")]
    InvalidConfig(String),
    #[error("unknown or invalid mixer app id")]
    InvalidAppId,
    #[error("mixer error: {0}")]
    Mixer(String),
    #[error("media player error: {0}")]
    Player(String),
    #[error("unknown or invalid media player id")]
    InvalidPlayerId,
    #[error("protocol error: {0}")]
    Proto(#[from] konnext_proto::error::ProtoError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Bytes per sample for a wire sample format.
#[must_use]
pub const fn sample_bytes(format: AudioSampleFormat) -> usize {
    match format {
        AudioSampleFormat::S16Le => 2,
        AudioSampleFormat::F32Le => 4,
    }
}

/// Append `samples` to `out` encoded as little-endian `format`.
pub fn encode_pcm(samples: &[f32], format: AudioSampleFormat, out: &mut Vec<u8>) {
    out.reserve(samples.len() * sample_bytes(format));
    for &s in samples {
        match format {
            AudioSampleFormat::F32Le => out.extend_from_slice(&s.to_le_bytes()),
            AudioSampleFormat::S16Le => {
                // Clamped to the i16 range first, so the cast cannot overflow.
                #[allow(clippy::cast_possible_truncation)]
                let v = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
}

/// Decode little-endian `format` bytes into `f32` samples; a trailing partial
/// sample is ignored.
#[must_use]
pub fn decode_pcm(bytes: &[u8], format: AudioSampleFormat) -> Vec<f32> {
    match format {
        AudioSampleFormat::F32Le => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect(),
        AudioSampleFormat::S16Le => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(|c| f32::from(i16::from_le_bytes(c)) / f32::from(i16::MAX))
            .collect(),
    }
}

/// Slices an interleaved PCM byte stream into [`AudioPcmPacket`]s of a fixed
/// duration with monotonically increasing `seq` and a sample-clock
/// `timestamp_ms`.
#[derive(Debug)]
pub struct Packetizer {
    stream_id: Uuid,
    sample_rate: u32,
    packet_bytes: usize,
    bytes_per_frame: usize,
    pending: Vec<u8>,
    next_seq: u64,
    frames_emitted: u64,
}

impl Packetizer {
    /// `packet_ms` is clamped so a packet never exceeds `MAX_AUDIO_PACKET_BYTES`.
    pub fn new(config: &AudioStreamConfig, packet_ms: u32) -> Result<Self, AudioError> {
        config.validate()?;
        let bytes_per_frame = usize::from(config.channels) * sample_bytes(config.format);
        let wanted = u64::from(config.sample_rate) * u64::from(packet_ms.max(1)) / 1000;
        let cap = (MAX_AUDIO_PACKET_BYTES / bytes_per_frame) as u64;
        let frames = usize::try_from(wanted.clamp(1, cap)).unwrap_or(1);
        Ok(Self {
            stream_id: config.stream_id,
            sample_rate: config.sample_rate,
            packet_bytes: frames * bytes_per_frame,
            bytes_per_frame,
            pending: Vec::new(),
            next_seq: 0,
            frames_emitted: 0,
        })
    }

    #[must_use]
    pub fn packet_bytes(&self) -> usize {
        self.packet_bytes
    }

    fn emit(&mut self, data: Vec<u8>) -> AudioPcmPacket {
        let packet = AudioPcmPacket {
            stream_id: self.stream_id,
            seq: self.next_seq,
            timestamp_ms: self.frames_emitted * 1000 / u64::from(self.sample_rate),
            data,
        };
        self.next_seq += 1;
        self.frames_emitted += (packet.data.len() / self.bytes_per_frame) as u64;
        packet
    }

    /// Feed PCM bytes; returns every full packet now available.
    pub fn push(&mut self, pcm: &[u8]) -> Vec<AudioPcmPacket> {
        self.pending.extend_from_slice(pcm);
        let mut out = Vec::new();
        while self.pending.len() >= self.packet_bytes {
            let rest = self.pending.split_off(self.packet_bytes);
            let data = std::mem::replace(&mut self.pending, rest);
            out.push(self.emit(data));
        }
        out
    }

    /// Emit the remaining whole frames as a short final packet.
    pub fn flush(&mut self) -> Option<AudioPcmPacket> {
        let whole = self.pending.len() - self.pending.len() % self.bytes_per_frame;
        let mut data = std::mem::take(&mut self.pending);
        data.truncate(whole);
        (whole > 0).then(|| self.emit(data))
    }
}

/// Counters reported by a [`JitterBuffer`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JitterStats {
    /// `pop` found nothing deliverable.
    pub underruns: u64,
    /// Oldest packet evicted because the buffer was full.
    pub overruns: u64,
    /// Packets that arrived after their slot was already played/skipped.
    pub late_dropped: u64,
    pub duplicates_dropped: u64,
    /// Sequence numbers skipped because the packet never arrived.
    pub lost: u64,
}

/// Reorders packets by `seq`; bounded to `max_depth` packets.
///
/// A gap in the sequence is waited out until the buffer holds `max_depth`
/// packets, then skipped (counted in `lost`).
#[derive(Debug)]
pub struct JitterBuffer {
    max_depth: usize,
    next_seq: Option<u64>,
    pending: BTreeMap<u64, AudioPcmPacket>,
    stats: JitterStats,
}

impl JitterBuffer {
    #[must_use]
    pub fn new(max_depth: usize) -> Self {
        Self {
            max_depth: max_depth.max(1),
            next_seq: None,
            pending: BTreeMap::new(),
            stats: JitterStats::default(),
        }
    }

    #[must_use]
    pub fn stats(&self) -> JitterStats {
        self.stats
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn push(&mut self, packet: AudioPcmPacket) {
        if self.next_seq.is_some_and(|n| packet.seq < n) {
            self.stats.late_dropped += 1;
            return;
        }
        if self.pending.contains_key(&packet.seq) {
            self.stats.duplicates_dropped += 1;
            return;
        }
        if self.pending.len() >= self.max_depth
            && let Some((oldest, _)) = self.pending.pop_first()
        {
            self.stats.overruns += 1;
            self.next_seq = Some(oldest + 1);
            if packet.seq <= oldest {
                self.stats.late_dropped += 1;
                return;
            }
        }
        self.pending.insert(packet.seq, packet);
    }

    /// Next in-order packet, if deliverable.
    pub fn pop(&mut self) -> Option<AudioPcmPacket> {
        let Some(&lowest) = self.pending.keys().next() else {
            self.stats.underruns += 1;
            return None;
        };
        let want = self.next_seq.unwrap_or(lowest);
        if lowest != want {
            if self.pending.len() < self.max_depth {
                self.stats.underruns += 1;
                return None;
            }
            self.stats.lost += lowest - want;
        }
        self.next_seq = Some(lowest + 1);
        self.pending.remove(&lowest)
    }
}
