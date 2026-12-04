//! Windows `MediaFoundation` H.264/HEVC hardware MFT discovery and encode/decode pipeline.

use std::mem::ManuallyDrop;
use std::sync::Mutex;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::{self, JoinHandle};

use konnext_proto::media::{StreamPlaybackMode, VideoCodec};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, VARIANT_BOOL, VARIANT_TRUE};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, ICodecAPI, IMFActivate, IMFMediaType, IMFSample,
    IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4,
};
use windows::core::{GUID, Interface, PWSTR};

use super::{
    CodecDirections, DecodedVideoFrame, EncodedVideoPacket, PlaybackTuning, VideoCodecBackendKind,
    annexb_contains_idr, codec_err, nv12_to_rgba8, rgba8_to_nv12, validate_even_dimensions,
};
use crate::error::PlatformError;

// `MF_TRANSFORM_ASYNC` (`{F81A699A-649A-497D-8C73-29F0FED6AD7A}`) from <mftransform.h>.
const MF_TRANSFORM_ASYNC: GUID = GUID::from_u128(0xf81a699a_649a_497d_8c73_29f0fed6ad7a);

/// Discovered `MediaFoundation` hardware MFT video encoders and decoders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFoundationProbe {
    pub h264: CodecDirections,
    pub hevc: CodecDirections,
    pub encoder_names: Vec<String>,
}

struct ComMfSession {
    uninit_com: bool,
    mf_started: bool,
}

impl ComMfSession {
    fn acquire() -> Result<Self, PlatformError> {
        // SAFETY: Initializing COM on the calling thread with `COINIT_MULTITHREADED`; if the
        // thread already joined an STA (`RPC_E_CHANGED_MODE`), we do not own COM teardown.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let uninit_com = if hr.is_ok() {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(codec_err(format!("CoInitializeEx failed: {hr:?}")));
        };
        // SAFETY: `MFStartup` initializes MediaFoundation and balances with `MFShutdown` in `Drop`.
        unsafe { MFStartup(MF_VERSION, 0) }
            .map_err(|e| codec_err(format!("MFStartup failed: {e}")))?;
        Ok(Self {
            uninit_com,
            mf_started: true,
        })
    }
}

impl Drop for ComMfSession {
    fn drop(&mut self) {
        if self.mf_started {
            // SAFETY: Paired with `MFStartup` above.
            unsafe {
                let _ = MFShutdown();
            }
        }
        if self.uninit_com {
            // SAFETY: Paired with successful `CoInitializeEx` on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct MftList {
    ptr: *mut Option<IMFActivate>,
    count: u32,
}

impl MftList {
    fn enumerate(
        category: GUID,
        flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
        input: Option<&MFT_REGISTER_TYPE_INFO>,
        output: Option<&MFT_REGISTER_TYPE_INFO>,
    ) -> Result<Self, PlatformError> {
        let mut ptr: *mut Option<IMFActivate> = core::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: Output pointers are valid and freed cleanly via `Drop` (`CoTaskMemFree`).
        unsafe {
            MFTEnumEx(
                category,
                flags,
                input.map(core::ptr::from_ref),
                output.map(core::ptr::from_ref),
                &raw mut ptr,
                &raw mut count,
            )
        }
        .map_err(|e| codec_err(format!("MFTEnumEx failed: {e}")))?;
        Ok(Self { ptr, count })
    }

    fn slice(&self) -> &[Option<IMFActivate>] {
        if self.ptr.is_null() || self.count == 0 {
            return &[];
        }
        // SAFETY: `MFTEnumEx` allocated `count` contiguous `Option<IMFActivate>` slots.
        unsafe { core::slice::from_raw_parts(self.ptr, self.count as usize) }
    }
}

impl Drop for MftList {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            for idx in 0..self.count as usize {
                // SAFETY: Each slot was initialized by `MFTEnumEx` and is dropped exactly once.
                unsafe {
                    core::ptr::drop_in_place(self.ptr.add(idx));
                }
            }
            // SAFETY: `self.ptr` was allocated by `MFTEnumEx` using `CoTaskMemAlloc`.
            unsafe {
                CoTaskMemFree(Some(self.ptr.cast()));
            }
        }
    }
}

fn codec_guid(codec: VideoCodec) -> Result<GUID, PlatformError> {
    match codec {
        VideoCodec::H264 => Ok(MFVideoFormat_H264),
        VideoCodec::Hevc => Ok(MFVideoFormat_HEVC),
        VideoCodec::RawRgba8 => Err(codec_err("RawRgba8 has no MediaFoundation GUID")),
    }
}

fn friendly_name(activate: &IMFActivate) -> Option<String> {
    let mut pwstr = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: `activate` is valid and `pwstr` is freed via `CoTaskMemFree`.
    unsafe {
        activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &raw mut pwstr, &raw mut len)
            .ok()?;
    }
    if pwstr.is_null() {
        return None;
    }
    // SAFETY: `GetAllocatedString` returned a null-terminated UTF-16 buffer owned by caller.
    let s = unsafe { pwstr.to_string() }.ok();
    // SAFETY: `pwstr` was allocated by `IMFAttributes::GetAllocatedString` (`CoTaskMemAlloc`).
    unsafe {
        CoTaskMemFree(Some(pwstr.0.cast()));
    }
    s
}

fn enum_names(
    category: GUID,
    input: Option<MFT_REGISTER_TYPE_INFO>,
    output: Option<MFT_REGISTER_TYPE_INFO>,
) -> Vec<String> {
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    let Ok(list) = MftList::enumerate(category, flags, input.as_ref(), output.as_ref()) else {
        return Vec::new();
    };
    list.slice()
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, act)| friendly_name(act).unwrap_or_else(|| format!("MF-MFT-{i}")))
        .collect()
}

/// Probe hardware-accelerated `MediaFoundation` H.264/HEVC encoder and decoder transforms.
#[must_use]
pub fn probe_media_foundation() -> MediaFoundationProbe {
    let Ok(_session) = ComMfSession::acquire() else {
        return MediaFoundationProbe {
            h264: CodecDirections::default(),
            hevc: CodecDirections::default(),
            encoder_names: Vec::new(),
        };
    };
    let h264_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let hevc_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_HEVC,
    };
    let h264_enc = enum_names(MFT_CATEGORY_VIDEO_ENCODER, None, Some(h264_info));
    let hevc_enc = enum_names(MFT_CATEGORY_VIDEO_ENCODER, None, Some(hevc_info));
    let h264_dec = enum_names(MFT_CATEGORY_VIDEO_DECODER, Some(h264_info), None);
    let hevc_dec = enum_names(MFT_CATEGORY_VIDEO_DECODER, Some(hevc_info), None);

    let mut encoder_names = Vec::new();
    encoder_names.extend(h264_enc.iter().cloned());
    encoder_names.extend(hevc_enc.iter().cloned());

    MediaFoundationProbe {
        h264: CodecDirections {
            encode: !h264_enc.is_empty(),
            decode: !h264_dec.is_empty(),
        },
        hevc: CodecDirections {
            encode: !hevc_enc.is_empty(),
            decode: !hevc_dec.is_empty(),
        },
        encoder_names,
    }
}

fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

fn make_video_media_type(
    subtype: GUID,
    width: u32,
    height: u32,
    fps: u8,
    bitrate_bps: Option<u32>,
) -> Result<IMFMediaType, PlatformError> {
    // SAFETY: `MFCreateMediaType` returns an owned `IMFMediaType` COM object.
    let mt = unsafe { MFCreateMediaType() }
        .map_err(|e| codec_err(format!("MFCreateMediaType failed: {e}")))?;
    let interlace = u32::try_from(MFVideoInterlace_Progressive.0).unwrap_or(2);
    // SAFETY: Setting standard MediaFoundation attributes on our owned `IMFMediaType`.
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| codec_err(format!("MF_MT_MAJOR_TYPE failed: {e}")))?;
        mt.SetGUID(&MF_MT_SUBTYPE, &raw const subtype)
            .map_err(|e| codec_err(format!("MF_MT_SUBTYPE failed: {e}")))?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
            .map_err(|e| codec_err(format!("MF_MT_FRAME_SIZE failed: {e}")))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(u32::from(fps.max(1)), 1))
            .map_err(|e| codec_err(format!("MF_MT_FRAME_RATE failed: {e}")))?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, interlace)
            .map_err(|e| codec_err(format!("MF_MT_INTERLACE_MODE failed: {e}")))?;
        if let Some(bps) = bitrate_bps {
            mt.SetUINT32(&MF_MT_AVG_BITRATE, bps)
                .map_err(|e| codec_err(format!("MF_MT_AVG_BITRATE failed: {e}")))?;
        }
    }
    Ok(mt)
}

fn variant_u32(val: u32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_UI4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { ulVal: val },
            }),
        },
    }
}

fn variant_bool(val: bool) -> VARIANT {
    let b = if val { VARIANT_TRUE } else { VARIANT_BOOL(0) };
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BOOL,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { boolVal: b },
            }),
        },
    }
}

fn activate_sync_mft(
    category: GUID,
    input: Option<MFT_REGISTER_TYPE_INFO>,
    output: Option<MFT_REGISTER_TYPE_INFO>,
) -> Result<(IMFTransform, String), PlatformError> {
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    let list = MftList::enumerate(category, flags, input.as_ref(), output.as_ref())?;
    for (idx, maybe_act) in list.slice().iter().enumerate() {
        let Some(act) = maybe_act.as_ref() else {
            continue;
        };
        // Skip asynchronous-only MFTs that require `IMFMediaEventGenerator` loops.
        // SAFETY: `act` is a live `IMFActivate`.
        if let Ok(is_async) = unsafe { act.GetUINT32(&MF_TRANSFORM_ASYNC) }
            && is_async != 0
        {
            continue;
        }
        // SAFETY: `act` is a valid synchronous MFT activator.
        if let Ok(transform) = unsafe { act.ActivateObject::<IMFTransform>() } {
            let name = friendly_name(act).unwrap_or_else(|| format!("MF-MFT-{idx}"));
            return Ok((transform, name));
        }
    }
    Err(codec_err(
        "no synchronous hardware MediaFoundation MFT available",
    ))
}

fn build_sample(bytes: &[u8], timestamp_ms: u64) -> Result<IMFSample, PlatformError> {
    let len = u32::try_from(bytes.len()).map_err(|_| codec_err("MFT sample exceeds u32"))?;
    // SAFETY: Creates an empty MediaFoundation memory buffer and sample.
    let buf = unsafe { MFCreateMemoryBuffer(len) }
        .map_err(|e| codec_err(format!("MFCreateMemoryBuffer failed: {e}")))?;
    let mut dst: *mut u8 = core::ptr::null_mut();
    // SAFETY: Locks `buf` for `len` writable bytes, copies `bytes`, and unlocks.
    unsafe {
        buf.Lock(&raw mut dst, None, None)
            .map_err(|e| codec_err(format!("IMFMediaBuffer::Lock failed: {e}")))?;
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        buf.Unlock()
            .map_err(|e| codec_err(format!("IMFMediaBuffer::Unlock failed: {e}")))?;
        buf.SetCurrentLength(len)
            .map_err(|e| codec_err(format!("IMFMediaBuffer::SetCurrentLength failed: {e}")))?;
    }
    // SAFETY: Creates sample and attaches initialized `buf`.
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| codec_err(format!("MFCreateSample failed: {e}")))?;
    let hns_time = i64::try_from(timestamp_ms.saturating_mul(10_000)).unwrap_or(0);
    // SAFETY: `sample` and `buf` are valid MediaFoundation COM objects.
    unsafe {
        sample
            .AddBuffer(&buf)
            .map_err(|e| codec_err(format!("IMFSample::AddBuffer failed: {e}")))?;
        let _ = sample.SetSampleTime(hns_time);
        let _ = sample.SetSampleDuration(333_333);
    }
    Ok(sample)
}

fn read_sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, PlatformError> {
    // SAFETY: Converts sample buffers into a single contiguous `IMFMediaBuffer`.
    let buf = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| codec_err(format!("ConvertToContiguousBuffer failed: {e}")))?;
    let mut ptr: *mut u8 = core::ptr::null_mut();
    let mut cur_len = 0u32;
    // SAFETY: Locks buffer for reading `cur_len` bytes and unlocks immediately after copy.
    unsafe {
        buf.Lock(&raw mut ptr, None, Some(&raw mut cur_len))
            .map_err(|e| codec_err(format!("output buffer Lock failed: {e}")))?;
        let out = if ptr.is_null() || cur_len == 0 {
            Vec::new()
        } else {
            core::slice::from_raw_parts(ptr, cur_len as usize).to_vec()
        };
        let _ = buf.Unlock();
        Ok(out)
    }
}

fn pull_output_sample(transform: &IMFTransform) -> Result<Option<Vec<u8>>, PlatformError> {
    // SAFETY: Queries stream 0 output buffer requirements.
    let info = unsafe { transform.GetOutputStreamInfo(0) }
        .map_err(|e| codec_err(format!("GetOutputStreamInfo failed: {e}")))?;
    let provides_samples = (info.dwFlags
        & u32::try_from(
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0,
        )
        .unwrap_or(0))
        != 0;
    let allocated_sample = if provides_samples {
        None
    } else {
        // SAFETY: Allocates caller-owned output sample matching `info.cbSize`.
        let sample = unsafe { MFCreateSample() }
            .map_err(|e| codec_err(format!("MFCreateSample (out) failed: {e}")))?;
        let buf_len = info.cbSize.max(64 * 1024);
        // SAFETY: Allocates buffer of at least `info.cbSize` bytes.
        let buf = unsafe { MFCreateMemoryBuffer(buf_len) }
            .map_err(|e| codec_err(format!("MFCreateMemoryBuffer (out) failed: {e}")))?;
        // SAFETY: Attaches valid `buf` to `sample`.
        unsafe {
            sample
                .AddBuffer(&buf)
                .map_err(|e| codec_err(format!("AddBuffer (out) failed: {e}")))?;
        }
        Some(sample)
    };
    let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
        dwStreamID: 0,
        pSample: ManuallyDrop::new(allocated_sample),
        dwStatus: 0,
        pEvents: ManuallyDrop::new(None),
    }];
    let mut status = 0u32;
    // SAFETY: `out_buf` is valid for stream 0; `ManuallyDrop` slots are taken cleanly below.
    let res = unsafe { transform.ProcessOutput(0, &mut out_buf, &raw mut status) };
    // SAFETY: Reclaim COM pointers stored inside `ManuallyDrop` so they never leak.
    let sample_out = unsafe { ManuallyDrop::take(&mut out_buf[0].pSample) };
    // SAFETY: Reclaim optional events collection if MFT attached any.
    let _events = unsafe { ManuallyDrop::take(&mut out_buf[0].pEvents) };
    match res {
        Ok(()) => sample_out.as_ref().map(read_sample_bytes).transpose(),
        Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
        Err(err) => Err(codec_err(format!("ProcessOutput failed: {err}"))),
    }
}

type MfCmdPair<Req, Resp> = (Req, SyncSender<Resp>);

struct MfActor<Req: Send + 'static, Resp: Send + 'static> {
    tx: Mutex<Option<SyncSender<MfCmdPair<Req, Resp>>>>,
    join: Option<JoinHandle<()>>,
    backend_name: String,
}

impl<Req: Send + 'static, Resp: Send + 'static> MfActor<Req, Resp> {
    fn spawn<State: 'static>(
        thread_name: &str,
        init: impl FnOnce() -> Result<(State, String), PlatformError> + Send + 'static,
        mut handle: impl FnMut(&mut State, Req) -> Resp + Send + 'static,
    ) -> Result<Self, PlatformError> {
        let (ready_tx, ready_rx) = sync_channel::<Result<String, PlatformError>>(1);
        let (cmd_tx, cmd_rx) = sync_channel::<MfCmdPair<Req, Resp>>(1);
        let join = thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let mut state = match init() {
                    Ok((state, name)) => {
                        let _ = ready_tx.send(Ok(name));
                        state
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                while let Ok((req, reply_tx)) = cmd_rx.recv() {
                    let resp = handle(&mut state, req);
                    let _ = reply_tx.send(resp);
                }
                drop(state);
            })
            .map_err(|e| codec_err(format!("spawn {thread_name} failed: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(backend_name)) => Ok(Self {
                tx: Mutex::new(Some(cmd_tx)),
                join: Some(join),
                backend_name,
            }),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(codec_err(format!("{thread_name} initialization aborted")))
            }
        }
    }

    fn call(&self, req: Req) -> Result<Resp, PlatformError> {
        let (reply_tx, reply_rx) = sync_channel(1);
        let tx = {
            let guard = self
                .tx
                .lock()
                .map_err(|_| codec_err("MF worker channel poisoned"))?;
            guard
                .as_ref()
                .ok_or_else(|| codec_err("MF worker already shut down"))?
                .clone()
        };
        tx.send((req, reply_tx))
            .map_err(|_| codec_err("MF worker thread exited"))?;
        reply_rx
            .recv()
            .map_err(|_| codec_err("MF worker dropped reply"))
    }
}

impl<Req: Send + 'static, Resp: Send + 'static> Drop for MfActor<Req, Resp> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            drop(guard.take());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

enum EncodeCmd {
    SetMode(StreamPlaybackMode),
    ForceKeyframe,
    EncodeRgba8 {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        timestamp_ms: u64,
    },
}

enum EncodeReply {
    Ack,
    Packet(Result<EncodedVideoPacket, PlatformError>),
}

struct MfEncoderState {
    _session: ComMfSession,
    codec: VideoCodec,
    mode: StreamPlaybackMode,
    max_fps: u8,
    transform: IMFTransform,
    backend_name: String,
    configured_dims: Option<(u32, u32)>,
    force_next_idr: bool,
}

impl MfEncoderState {
    fn new(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
    ) -> Result<Self, PlatformError> {
        let session = ComMfSession::acquire()?;
        let subtype = codec_guid(codec)?;
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let (transform, backend_name) =
            activate_sync_mft(MFT_CATEGORY_VIDEO_ENCODER, None, Some(out_info))?;
        Ok(Self {
            _session: session,
            codec,
            mode,
            max_fps: max_fps.clamp(1, 240),
            transform,
            backend_name,
            configured_dims: None,
            force_next_idr: true,
        })
    }

    fn configure(&mut self, width: u32, height: u32) -> Result<(), PlatformError> {
        let tuning = PlaybackTuning::for_mode(self.mode, width, height, self.max_fps);
        let subtype = codec_guid(self.codec)?;
        let out_mt = make_video_media_type(
            subtype,
            width,
            height,
            tuning.max_fps,
            Some(tuning.target_bitrate_bps),
        )?;
        let in_mt = make_video_media_type(MFVideoFormat_NV12, width, height, tuning.max_fps, None)?;
        // SAFETY: Setting output type before input type per MediaFoundation encoder rules.
        unsafe {
            self.transform
                .SetOutputType(0, &out_mt, 0)
                .map_err(|e| codec_err(format!("MFT SetOutputType failed: {e}")))?;
            self.transform
                .SetInputType(0, &in_mt, 0)
                .map_err(|e| codec_err(format!("MFT SetInputType failed: {e}")))?;
        }
        if let Ok(api) = self.transform.cast::<ICodecAPI>() {
            let low_lat = variant_bool(tuning.low_latency);
            let bitrate = variant_u32(tuning.target_bitrate_bps);
            let gop = variant_u32(tuning.keyframe_interval_frames);
            // SAFETY: Best-effort `ICodecAPI` rate-control tuning on valid MFT instance.
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVEncCommonLowLatency, &raw const low_lat);
                let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &raw const bitrate);
                let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &raw const gop);
            }
        }
        // SAFETY: Start stream notifications on configured `IMFTransform`.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        self.configured_dims = Some((width, height));
        Ok(())
    }

    fn encode_rgba8(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        timestamp_ms: u64,
    ) -> Result<EncodedVideoPacket, PlatformError> {
        let _ = validate_even_dimensions(width, height)?;
        if self.configured_dims != Some((width, height)) {
            self.configure(width, height)?;
        }
        if self.force_next_idr {
            if let Ok(api) = self.transform.cast::<ICodecAPI>() {
                let v = variant_u32(1);
                // SAFETY: `api` is a live `ICodecAPI` and `v` is a stack `VT_UI4` variant.
                unsafe {
                    let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &raw const v);
                }
            }
            self.force_next_idr = false;
        }
        let nv12 = rgba8_to_nv12(width, height, rgba)?;
        let sample = build_sample(&nv12, timestamp_ms)?;
        // SAFETY: Stream 0 input accepts `MFVideoFormat_NV12` sample configured above.
        unsafe { self.transform.ProcessInput(0, &sample, 0) }
            .map_err(|e| codec_err(format!("MFT encoder ProcessInput failed: {e}")))?;

        let payload = match pull_output_sample(&self.transform)? {
            Some(buf) => buf,
            None => {
                // SAFETY: Flush any buffered single-frame output from synchronous hardware MFT.
                unsafe {
                    let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
                }
                pull_output_sample(&self.transform)?
                    .ok_or_else(|| codec_err("MFT encoder did not produce an immediate frame"))?
            }
        };
        let keyframe = annexb_contains_idr(self.codec, &payload);
        Ok(EncodedVideoPacket {
            codec: self.codec,
            backend: VideoCodecBackendKind::MediaFoundation,
            backend_name: self.backend_name.clone(),
            keyframe,
            width,
            height,
            payload,
        })
    }
}

/// Windows `MediaFoundation` hardware H.264/HEVC encoder (runs on a dedicated COM MTA thread).
pub struct MediaFoundationEncoder {
    actor: MfActor<EncodeCmd, EncodeReply>,
}

impl MediaFoundationEncoder {
    pub fn new(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
    ) -> Result<Self, PlatformError> {
        let actor = MfActor::spawn(
            "konnext-mf-enc",
            move || {
                let state = MfEncoderState::new(codec, mode, max_fps)?;
                let name = state.backend_name.clone();
                Ok((state, name))
            },
            |state: &mut MfEncoderState, cmd: EncodeCmd| match cmd {
                EncodeCmd::SetMode(next) => {
                    state.mode = next;
                    EncodeReply::Ack
                }
                EncodeCmd::ForceKeyframe => {
                    state.force_next_idr = true;
                    EncodeReply::Ack
                }
                EncodeCmd::EncodeRgba8 {
                    width,
                    height,
                    rgba,
                    timestamp_ms,
                } => EncodeReply::Packet(state.encode_rgba8(width, height, &rgba, timestamp_ms)),
            },
        )?;
        Ok(Self { actor })
    }

    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.actor.backend_name
    }

    pub fn set_playback_mode(&mut self, mode: StreamPlaybackMode) {
        let _ = self.actor.call(EncodeCmd::SetMode(mode));
    }

    pub fn force_keyframe(&mut self) {
        let _ = self.actor.call(EncodeCmd::ForceKeyframe);
    }

    pub fn encode_rgba8(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        timestamp_ms: u64,
    ) -> Result<EncodedVideoPacket, PlatformError> {
        match self.actor.call(EncodeCmd::EncodeRgba8 {
            width,
            height,
            rgba: rgba.to_vec(),
            timestamp_ms,
        })? {
            EncodeReply::Packet(res) => res,
            EncodeReply::Ack => Err(codec_err("unexpected MF encoder reply")),
        }
    }
}

struct DecodeCmd {
    payload: Vec<u8>,
    width: u32,
    height: u32,
}

struct MfDecoderState {
    _session: ComMfSession,
    codec: VideoCodec,
    transform: IMFTransform,
    backend_name: String,
    configured_dims: Option<(u32, u32)>,
}

impl MfDecoderState {
    fn new(codec: VideoCodec) -> Result<Self, PlatformError> {
        let session = ComMfSession::acquire()?;
        let subtype = codec_guid(codec)?;
        let in_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let (transform, backend_name) =
            activate_sync_mft(MFT_CATEGORY_VIDEO_DECODER, Some(in_info), None)?;
        Ok(Self {
            _session: session,
            codec,
            transform,
            backend_name,
            configured_dims: None,
        })
    }

    fn select_nv12_output(&self) -> Result<(), PlatformError> {
        for idx in 0..32u32 {
            // SAFETY: Enumerates available decoder output types at index `idx`.
            let Ok(mt) = (unsafe { self.transform.GetOutputAvailableType(0, idx) }) else {
                break;
            };
            // SAFETY: Reads `MF_MT_SUBTYPE` on enumerated `IMFMediaType`.
            if let Ok(sub) = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }
                && sub == MFVideoFormat_NV12
            {
                // SAFETY: Sets `NV12` as stream 0 output type.
                unsafe { self.transform.SetOutputType(0, &mt, 0) }
                    .map_err(|e| codec_err(format!("MFT decoder SetOutputType failed: {e}")))?;
                return Ok(());
            }
        }
        Err(codec_err("MFT decoder offers no NV12 output format"))
    }

    fn configure(&mut self, width: u32, height: u32) -> Result<(), PlatformError> {
        let subtype = codec_guid(self.codec)?;
        let in_mt = make_video_media_type(subtype, width, height, 60, None)?;
        // SAFETY: Sets compressed input type before enumerating decoder NV12 output types.
        unsafe {
            self.transform
                .SetInputType(0, &in_mt, 0)
                .map_err(|e| codec_err(format!("MFT decoder SetInputType failed: {e}")))?;
        }
        self.select_nv12_output()?;
        // SAFETY: Starts decoder streaming on stream 0.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        self.configured_dims = Some((width, height));
        Ok(())
    }

    fn decode(
        &mut self,
        payload: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Option<DecodedVideoFrame>, PlatformError> {
        let (w, h) = validate_even_dimensions(width, height)?;
        if self.configured_dims != Some((width, height)) {
            self.configure(width, height)?;
        }
        let sample = build_sample(payload, 0)?;
        // SAFETY: Feeds compressed frame sample into decoder stream 0.
        unsafe { self.transform.ProcessInput(0, &sample, 0) }
            .map_err(|e| codec_err(format!("MFT decoder ProcessInput failed: {e}")))?;

        let nv12 = match pull_output_sample(&self.transform) {
            Ok(Some(buf)) => buf,
            Ok(None) => return Ok(None),
            Err(err)
                if err
                    .to_string()
                    .contains(&format!("{MF_E_TRANSFORM_STREAM_CHANGE:?}")) =>
            {
                self.select_nv12_output()?;
                let Some(buf) = pull_output_sample(&self.transform)? else {
                    return Ok(None);
                };
                buf
            }
            Err(err) => return Err(err),
        };
        let y_len = w * h;
        let expected_uv = y_len / 2;
        if nv12.len() < y_len + expected_uv {
            return Err(codec_err("MFT NV12 decoded frame smaller than expected"));
        }
        let rgba = nv12_to_rgba8(width, height, &nv12[..y_len], w, &nv12[y_len..], w)?;
        Ok(Some(DecodedVideoFrame {
            width,
            height,
            rgba,
            backend: VideoCodecBackendKind::MediaFoundation,
            backend_name: self.backend_name.clone(),
        }))
    }
}

/// Windows `MediaFoundation` hardware H.264/HEVC decoder (runs on a dedicated COM MTA thread).
pub struct MediaFoundationDecoder {
    actor: MfActor<DecodeCmd, Result<Option<DecodedVideoFrame>, PlatformError>>,
}

impl MediaFoundationDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, PlatformError> {
        let actor = MfActor::spawn(
            "konnext-mf-dec",
            move || {
                let state = MfDecoderState::new(codec)?;
                let name = state.backend_name.clone();
                Ok((state, name))
            },
            |state: &mut MfDecoderState, cmd: DecodeCmd| {
                state.decode(&cmd.payload, cmd.width, cmd.height)
            },
        )?;
        Ok(Self { actor })
    }

    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.actor.backend_name
    }

    pub fn decode(
        &mut self,
        payload: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Option<DecodedVideoFrame>, PlatformError> {
        self.actor.call(DecodeCmd {
            payload: payload.to_vec(),
            width,
            height,
        })?
    }
}
