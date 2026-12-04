//! macOS `VideoToolbox` hardware H.264/HEVC encoder/decoder probe and sessions.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use konnext_proto::media::{StreamPlaybackMode, VideoCodec};
use objc2_core_foundation::{
    CFAllocator, CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
    kCFAllocatorNull,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime,
    CMVideoCodecType, CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMTimeInvalid, kCMVideoCodecType_H264,
    kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetPlaneCount,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};

use super::{
    CodecDirections, DecodedVideoFrame, EncodedVideoPacket, PlaybackTuning, VideoCodecBackendKind,
    annexb_contains_idr, avcc_to_annexb, codec_err, nv12_to_rgba8, rgba8_to_nv12,
    split_annexb_for_mp4, validate_even_dimensions,
};
use crate::error::PlatformError;

type OSStatus = i32;
type VTCompressionOutputCallback = Option<
    unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut CMSampleBuffer),
>;
type VTDecompressionOutputCallback = Option<
    unsafe extern "C-unwind" fn(
        *mut c_void,
        *mut c_void,
        OSStatus,
        u32,
        *mut CVImageBuffer,
        CMTime,
        CMTime,
    ),
>;

#[repr(C)]
struct VTCompressionSessionOpaque {
    _private: [u8; 0],
}

#[repr(C)]
struct VTDecompressionSessionOpaque {
    _private: [u8; 0],
}

#[repr(C)]
struct VTDecompressionOutputCallbackRecord {
    callback: VTDecompressionOutputCallback,
    refcon: *mut c_void,
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    static kVTVideoEncoderList_CodecType: &'static CFString;
    static kVTVideoEncoderList_DisplayName: &'static CFString;
    static kVTVideoEncoderList_IsHardwareAccelerated: &'static CFString;

    static kVTCompressionPropertyKey_RealTime: &'static CFString;
    static kVTCompressionPropertyKey_AllowFrameReordering: &'static CFString;
    static kVTCompressionPropertyKey_AverageBitRate: &'static CFString;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: &'static CFString;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: &'static CFString;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C-unwind" {
    fn VTCopyVideoEncoderList(
        options: Option<&CFDictionary>,
        list_of_video_encoders_out: NonNull<*const CFArray>,
    ) -> OSStatus;

    fn VTIsHardwareDecodeSupported(codec_type: CMVideoCodecType) -> u8;

    fn VTCompressionSessionCreate(
        allocator: Option<&CFAllocator>,
        width: i32,
        height: i32,
        codec_type: CMVideoCodecType,
        encoder_specification: Option<&CFDictionary>,
        source_image_buffer_attributes: Option<&CFDictionary>,
        compressed_data_allocator: Option<&CFAllocator>,
        output_callback: VTCompressionOutputCallback,
        output_callback_ref_con: *mut c_void,
        compression_session_out: NonNull<*mut VTCompressionSessionOpaque>,
    ) -> OSStatus;

    fn VTCompressionSessionPrepareToEncodeFrames(
        session: *mut VTCompressionSessionOpaque,
    ) -> OSStatus;

    fn VTCompressionSessionEncodeFrame(
        session: *mut VTCompressionSessionOpaque,
        image_buffer: &CVImageBuffer,
        presentation_time_stamp: CMTime,
        duration: CMTime,
        frame_properties: Option<&CFDictionary>,
        source_frame_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;

    fn VTCompressionSessionCompleteFrames(
        session: *mut VTCompressionSessionOpaque,
        complete_until_presentation_time_stamp: CMTime,
    ) -> OSStatus;

    fn VTCompressionSessionInvalidate(session: *mut VTCompressionSessionOpaque);

    fn VTSessionSetProperty(
        session: *const c_void,
        property_key: &CFString,
        property_value: Option<&CFType>,
    ) -> OSStatus;

    fn VTDecompressionSessionCreate(
        allocator: Option<&CFAllocator>,
        video_format_description: &CMFormatDescription,
        video_decoder_specification: Option<&CFDictionary>,
        destination_image_buffer_attributes: Option<&CFDictionary>,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        decompression_session_out: NonNull<*mut VTDecompressionSessionOpaque>,
    ) -> OSStatus;

    fn VTDecompressionSessionDecodeFrame(
        session: *mut VTDecompressionSessionOpaque,
        sample_buffer: &CMSampleBuffer,
        decode_flags: u32,
        source_frame_refcon: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;

    fn VTDecompressionSessionWaitForAsynchronousFrames(
        session: *mut VTDecompressionSessionOpaque,
    ) -> OSStatus;

    fn VTDecompressionSessionInvalidate(session: *mut VTDecompressionSessionOpaque);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C-unwind" {
    fn CFRelease(cf: *const c_void);
}

/// Discovered `VideoToolbox` hardware capabilities on macOS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoToolboxProbe {
    pub h264: CodecDirections,
    pub hevc: CodecDirections,
    pub encoder_names: Vec<String>,
}

/// Enumerate macOS `VideoToolbox` hardware encoders and decoders.
#[must_use]
pub fn probe_video_toolbox() -> VideoToolboxProbe {
    let mut raw_list: *const CFArray = core::ptr::null();
    // SAFETY: `raw_list` receives a +1 retained `CFArray` from `VTCopyVideoEncoderList`.
    let status = unsafe { VTCopyVideoEncoderList(None, NonNull::from(&mut raw_list)) };
    let mut h264_hw_encode = false;
    let mut hevc_hw_encode = false;
    let mut encoder_names = Vec::new();

    if status == 0
        && let Some(ptr) = NonNull::new(raw_list.cast_mut())
    {
        // SAFETY: `VTCopyVideoEncoderList` succeeded and returned a `CFArray` of `CFDictionary`.
        let arr = unsafe { CFRetained::from_raw(ptr) };
        // SAFETY: Elements are `CFDictionary<CFString, CFType>`.
        let dicts =
            unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(arr) };
        // SAFETY: VideoToolbox keys are immutable framework `CFString` statics.
        let (codec_key, name_key, hw_key) = unsafe {
            (
                kVTVideoEncoderList_CodecType,
                kVTVideoEncoderList_DisplayName,
                kVTVideoEncoderList_IsHardwareAccelerated,
            )
        };
        for idx in 0..dicts.len() {
            let Some(dict) = dicts.get(idx) else {
                continue;
            };
            let is_hw = dict
                .get(hw_key)
                .and_then(|v| v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
                .unwrap_or(false);
            let codec_i32 = dict
                .get(codec_key)
                .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i32));
            let name = dict
                .get(name_key)
                .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string))
                .unwrap_or_else(|| "VideoToolbox".to_string());
            if is_hw {
                if codec_i32 == Some(i32::try_from(kCMVideoCodecType_H264).unwrap_or(0)) {
                    h264_hw_encode = true;
                    encoder_names.push(name);
                } else if codec_i32 == Some(i32::try_from(kCMVideoCodecType_HEVC).unwrap_or(0)) {
                    hevc_hw_encode = true;
                    encoder_names.push(name);
                }
            }
        }
    }

    // SAFETY: Queries VideoToolbox hardware decode availability for H.264 / HEVC FourCCs.
    let (h264_hw_decode, hevc_hw_decode) = unsafe {
        (
            VTIsHardwareDecodeSupported(kCMVideoCodecType_H264) != 0,
            VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) != 0,
        )
    };
    VideoToolboxProbe {
        h264: CodecDirections {
            encode: h264_hw_encode,
            decode: h264_hw_decode,
        },
        hevc: CodecDirections {
            encode: hevc_hw_encode,
            decode: hevc_hw_decode,
        },
        encoder_names,
    }
}

fn cm_codec_type(codec: VideoCodec) -> Result<CMVideoCodecType, PlatformError> {
    match codec {
        VideoCodec::H264 => Ok(kCMVideoCodecType_H264),
        VideoCodec::Hevc => Ok(kCMVideoCodecType_HEVC),
        VideoCodec::RawRgba8 => Err(codec_err("RawRgba8 is not a VideoToolbox codec")),
    }
}

fn extract_parameter_sets(codec: VideoCodec, desc: &CMFormatDescription) -> Vec<Vec<u8>> {
    let mut sets = Vec::new();
    let mut count = 0usize;
    // SAFETY: Query parameter set count at index 0.
    let st = unsafe {
        match codec {
            VideoCodec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                desc,
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                &raw mut count,
                core::ptr::null_mut(),
            ),
            VideoCodec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                desc,
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                &raw mut count,
                core::ptr::null_mut(),
            ),
            VideoCodec::RawRgba8 => -1,
        }
    };
    if st != 0 {
        return sets;
    }
    for idx in 0..count {
        let mut ptr: *const u8 = core::ptr::null();
        let mut len = 0usize;
        // SAFETY: `ptr` borrows internal bytes valid while `desc` is retained.
        let r = unsafe {
            match codec {
                VideoCodec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    desc,
                    idx,
                    &raw mut ptr,
                    &raw mut len,
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                ),
                VideoCodec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    desc,
                    idx,
                    &raw mut ptr,
                    &raw mut len,
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                ),
                VideoCodec::RawRgba8 => -1,
            }
        };
        if r == 0 && !ptr.is_null() && len > 0 {
            // SAFETY: `ptr..ptr+len` is valid for the duration of this call.
            sets.push(unsafe { core::slice::from_raw_parts(ptr, len) }.to_vec());
        }
    }
    sets
}

struct EncodeSinkState {
    codec: VideoCodec,
    packets: Mutex<VecDeque<Result<Vec<u8>, PlatformError>>>,
}

unsafe extern "C-unwind" fn compression_callback(
    refcon: *mut c_void,
    _source_refcon: *mut c_void,
    status: OSStatus,
    _info_flags: u32,
    sample_buffer: *mut CMSampleBuffer,
) {
    if refcon.is_null() {
        return;
    }
    // SAFETY: `refcon` points to an `Arc<EncodeSinkState>` pinned for the session lifetime.
    let state = unsafe { &*(refcon.cast::<EncodeSinkState>()) };
    let res = if status != 0 {
        Err(codec_err(format!("VideoToolbox encode status {status}")))
    } else if let Some(sbuf_ptr) = NonNull::new(sample_buffer) {
        // SAFETY: `sbuf_ptr` is valid for the duration of the VideoToolbox callback.
        let sbuf = unsafe { sbuf_ptr.as_ref() };
        extract_sample_annexb(state.codec, sbuf)
    } else {
        Err(codec_err("VideoToolbox emitted null CMSampleBuffer"))
    };
    if let Ok(mut queue) = state.packets.lock() {
        queue.push_back(res);
    }
}

fn extract_sample_annexb(
    codec: VideoCodec,
    sbuf: &CMSampleBuffer,
) -> Result<Vec<u8>, PlatformError> {
    // SAFETY: `sbuf` is a valid compressed `CMSampleBuffer`.
    let block = unsafe { CMSampleBuffer::data_buffer(sbuf) }
        .ok_or_else(|| codec_err("CMSampleBuffer missing CMBlockBuffer"))?;
    // SAFETY: Reads total block buffer length.
    let len = unsafe { CMBlockBuffer::data_length(&block) };
    let mut avcc = vec![0u8; len];
    if len > 0 {
        // SAFETY: Copies `len` bytes from `block` into `avcc`.
        let st = unsafe {
            CMBlockBuffer::copy_data_bytes(
                &block,
                0,
                len,
                NonNull::new_unchecked(avcc.as_mut_ptr().cast()),
            )
        };
        if st != 0 {
            return Err(codec_err(format!(
                "CMBlockBufferCopyDataBytes failed: {st}"
            )));
        }
    }
    // SAFETY: Retrieves `CMFormatDescription` to extract SPS/PPS/VPS if present.
    let param_sets = unsafe { CMSampleBuffer::format_description(sbuf) }
        .map_or_default(|desc| extract_parameter_sets(codec, &desc));
    let refs: Vec<&[u8]> = param_sets.iter().map(Vec::as_slice).collect();
    avcc_to_annexb(&avcc, &refs)
}

/// macOS `VideoToolbox` H.264/HEVC encoder session.
pub struct VideoToolboxEncoder {
    codec: VideoCodec,
    mode: StreamPlaybackMode,
    max_fps: u8,
    session: *mut VTCompressionSessionOpaque,
    sink: Arc<EncodeSinkState>,
    dims: Option<(u32, u32)>,
    force_next_idr: bool,
    pts_counter: i64,
}

// SAFETY: Session pointer and `Arc<EncodeSinkState>` are synchronized via `&mut self`.
unsafe impl Send for VideoToolboxEncoder {}

impl VideoToolboxEncoder {
    pub fn new(
        codec: VideoCodec,
        mode: StreamPlaybackMode,
        max_fps: u8,
    ) -> Result<Self, PlatformError> {
        let _ = cm_codec_type(codec)?;
        let probe = probe_video_toolbox();
        let supported = match codec {
            VideoCodec::H264 => probe.h264.encode,
            VideoCodec::Hevc => probe.hevc.encode,
            VideoCodec::RawRgba8 => false,
        };
        if !supported {
            return Err(codec_err(format!(
                "VideoToolbox hardware {codec:?} encoder unavailable"
            )));
        }
        Ok(Self {
            codec,
            mode,
            max_fps: max_fps.clamp(1, 240),
            session: core::ptr::null_mut(),
            sink: Arc::new(EncodeSinkState {
                codec,
                packets: Mutex::new(VecDeque::new()),
            }),
            dims: None,
            force_next_idr: true,
            pts_counter: 0,
        })
    }

    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        match self.codec {
            VideoCodec::H264 => "videotoolbox-h264",
            VideoCodec::Hevc => "videotoolbox-hevc",
            VideoCodec::RawRgba8 => "raw-rgba8",
        }
    }

    pub const fn set_playback_mode(&mut self, mode: StreamPlaybackMode) {
        self.mode = mode;
    }

    pub const fn force_keyframe(&mut self) {
        self.force_next_idr = true;
    }

    fn teardown_session(&mut self) {
        if !self.session.is_null() {
            // SAFETY: Invalidates and releases our retained `VTCompressionSessionRef`.
            unsafe {
                VTCompressionSessionInvalidate(self.session);
                CFRelease(self.session.cast());
            }
            self.session = core::ptr::null_mut();
        }
    }

    fn configure(&mut self, width: u32, height: u32) -> Result<(), PlatformError> {
        self.teardown_session();
        let w = i32::try_from(width).map_err(|_| codec_err("width overflows i32"))?;
        let h = i32::try_from(height).map_err(|_| codec_err("height overflows i32"))?;
        let codec_type = cm_codec_type(self.codec)?;
        let mut raw_session: *mut VTCompressionSessionOpaque = core::ptr::null_mut();
        let refcon = Arc::as_ptr(&self.sink).cast_mut().cast();
        // SAFETY: `self.sink` outlives `self.session` (torn down in `Drop` before `sink` drops).
        let st = unsafe {
            VTCompressionSessionCreate(
                None,
                w,
                h,
                codec_type,
                None,
                None,
                None,
                Some(compression_callback),
                refcon,
                NonNull::from(&mut raw_session),
            )
        };
        if st != 0 || raw_session.is_null() {
            return Err(codec_err(format!(
                "VTCompressionSessionCreate failed: {st}"
            )));
        }
        self.session = raw_session;
        let tuning = PlaybackTuning::for_mode(self.mode, width, height, self.max_fps);
        let bitrate_num =
            CFNumber::new_i32(i32::try_from(tuning.target_bitrate_bps).unwrap_or(8_000_000));
        let gop_num =
            CFNumber::new_i32(i32::try_from(tuning.keyframe_interval_frames).unwrap_or(60));
        let bitrate_cf: &CFType = &bitrate_num;
        let gop_cf: &CFType = &gop_num;
        let true_cf: &CFType = CFBoolean::new(true);
        let false_cf: &CFType = CFBoolean::new(false);
        // SAFETY: Sets standard compression properties on our active `VTCompressionSession`.
        unsafe {
            let _ = VTSessionSetProperty(
                self.session.cast(),
                kVTCompressionPropertyKey_RealTime,
                Some(true_cf),
            );
            let _ = VTSessionSetProperty(
                self.session.cast(),
                kVTCompressionPropertyKey_AllowFrameReordering,
                Some(false_cf),
            );
            let _ = VTSessionSetProperty(
                self.session.cast(),
                kVTCompressionPropertyKey_AverageBitRate,
                Some(bitrate_cf),
            );
            let _ = VTSessionSetProperty(
                self.session.cast(),
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                Some(gop_cf),
            );
            let _ = VTCompressionSessionPrepareToEncodeFrames(self.session);
        }
        self.dims = Some((width, height));
        Ok(())
    }

    pub fn encode_rgba8(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        _timestamp_ms: u64,
    ) -> Result<EncodedVideoPacket, PlatformError> {
        let (w, h) = validate_even_dimensions(width, height)?;
        if self.dims != Some((width, height)) || self.session.is_null() {
            self.configure(width, height)?;
        }
        let nv12 = rgba8_to_nv12(width, height, rgba)?;
        let mut raw_pb: *mut CVPixelBuffer = core::ptr::null_mut();
        // SAFETY: Allocates an NV12 `CVPixelBuffer` for `w x h`.
        let cv_ret = unsafe {
            CVPixelBufferCreate(
                None,
                w,
                h,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::from(&mut raw_pb),
            )
        };
        let pb_ptr = NonNull::new(raw_pb)
            .filter(|_| cv_ret == 0)
            .ok_or_else(|| codec_err(format!("CVPixelBufferCreate failed: {cv_ret}")))?;
        // SAFETY: `CVPixelBufferCreate` returned +1 owned `CVPixelBuffer`.
        let pb = unsafe { CFRetained::from_raw(pb_ptr) };
        copy_nv12_into_pixel_buffer(&pb, w, h, &nv12)?;

        let frame_props = if self.force_next_idr {
            self.force_next_idr = false;
            // SAFETY: `kVTEncodeFrameOptionKey_ForceKeyFrame` is an immutable framework key.
            let key = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
            let val: &CFType = CFBoolean::new(true);
            Some(CFDictionary::<CFString, CFType>::from_slices(
                &[key],
                &[val],
            ))
        } else {
            None
        };
        let pts = CMTime {
            value: self.pts_counter,
            timescale: 1000,
            flags: objc2_core_media::CMTimeFlags(1),
            epoch: 0,
        };
        self.pts_counter += 1;
        // SAFETY: `pb` is a `CVPixelBuffer` (`CVImageBuffer` alias); `CompleteFrames` ensures synchronous delivery.
        let img_buf: &CVImageBuffer = &pb;
        // SAFETY: `self.session` is valid and `kCMTimeInvalid` marks unspecified frame duration.
        let st = unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                img_buf,
                pts,
                kCMTimeInvalid,
                frame_props.as_deref().map(AsRef::as_ref),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        if st != 0 {
            return Err(codec_err(format!(
                "VTCompressionSessionEncodeFrame failed: {st}"
            )));
        }
        // SAFETY: Flushes encoded frame into `compression_callback` before returning.
        let flush_st = unsafe { VTCompressionSessionCompleteFrames(self.session, pts) };
        if flush_st != 0 {
            return Err(codec_err(format!(
                "VTCompressionSessionCompleteFrames failed: {flush_st}"
            )));
        }
        let payload = self
            .sink
            .packets
            .lock()
            .map_err(|_| codec_err("VideoToolbox sink lock poisoned"))?
            .pop_front()
            .ok_or_else(|| codec_err("VideoToolbox produced no output sample"))??;
        let keyframe = annexb_contains_idr(self.codec, &payload);
        Ok(EncodedVideoPacket {
            codec: self.codec,
            backend: VideoCodecBackendKind::VideoToolbox,
            backend_name: self.backend_name().to_string(),
            keyframe,
            width,
            height,
            payload,
        })
    }
}

impl Drop for VideoToolboxEncoder {
    fn drop(&mut self) {
        self.teardown_session();
    }
}

fn copy_nv12_into_pixel_buffer(
    pb: &CVPixelBuffer,
    w: usize,
    h: usize,
    nv12: &[u8],
) -> Result<(), PlatformError> {
    // SAFETY: `pb` is a valid `CVPixelBuffer` reference; unlocked unconditionally before returning.
    let lock_ret = unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::empty()) };
    if lock_ret != 0 {
        return Err(codec_err(format!(
            "CVPixelBufferLockBaseAddress failed: {lock_ret}"
        )));
    }
    let y_base = CVPixelBufferGetBaseAddressOfPlane(pb, 0).cast::<u8>();
    let y_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
    let uv_base = CVPixelBufferGetBaseAddressOfPlane(pb, 1).cast::<u8>();
    let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
    let y_len = w * h;
    let res = if y_base.is_null() || uv_base.is_null() || y_stride < w || uv_stride < w {
        Err(codec_err("invalid CVPixelBuffer plane geometry"))
    } else {
        for row in 0..h {
            // SAFETY: Destination row lies inside locked plane 0 (`y_stride >= w`).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    nv12[row * w..].as_ptr(),
                    y_base.add(row * y_stride),
                    w,
                );
            }
        }
        for row in 0..h / 2 {
            // SAFETY: Destination row lies inside locked plane 1 (`uv_stride >= w`).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    nv12[y_len + row * w..].as_ptr(),
                    uv_base.add(row * uv_stride),
                    w,
                );
            }
        }
        Ok(())
    };
    // SAFETY: Paired with `CVPixelBufferLockBaseAddress` above using identical flags.
    let _ = unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::empty()) };
    res
}

struct DecodeSinkState {
    frame: Mutex<Option<Result<DecodedVideoFrame, PlatformError>>>,
    backend_name: String,
}

unsafe extern "C-unwind" fn decompression_callback(
    refcon: *mut c_void,
    _source_refcon: *mut c_void,
    status: OSStatus,
    _info_flags: u32,
    image_buffer: *mut CVImageBuffer,
    _pts: CMTime,
    _duration: CMTime,
) {
    if refcon.is_null() {
        return;
    }
    // SAFETY: `refcon` points to `Arc<DecodeSinkState>` alive until `VTDecompressionSessionInvalidate`.
    let state = unsafe { &*(refcon.cast::<DecodeSinkState>()) };
    let out = if status != 0 {
        Err(codec_err(format!("VideoToolbox decode status {status}")))
    } else if let Some(ptr) = NonNull::new(image_buffer) {
        // SAFETY: `CVImageBuffer` is a `CVPixelBuffer` (`CVBuffer` subtype) valid for callback.
        let pb = unsafe { ptr.cast::<CVPixelBuffer>().as_ref() };
        pixel_buffer_to_rgba8(pb, &state.backend_name)
    } else {
        Err(codec_err("VideoToolbox decode produced null image buffer"))
    };
    if let Ok(mut slot) = state.frame.lock() {
        *slot = Some(out);
    }
}

fn pixel_buffer_to_rgba8(
    pb: &CVPixelBuffer,
    backend_name: &str,
) -> Result<DecodedVideoFrame, PlatformError> {
    let width = u32::try_from(CVPixelBufferGetWidth(pb))
        .map_err(|_| codec_err("decoded width overflows u32"))?;
    let height = u32::try_from(CVPixelBufferGetHeight(pb))
        .map_err(|_| codec_err("decoded height overflows u32"))?;
    // SAFETY: `pb` is a valid `CVPixelBuffer` reference; unlocked unconditionally below.
    let lock_ret = unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    if lock_ret != 0 {
        return Err(codec_err(format!(
            "CVPixelBufferLockBaseAddress failed: {lock_ret}"
        )));
    }

    let rgba_res = if CVPixelBufferIsPlanar(pb) && CVPixelBufferGetPlaneCount(pb) >= 2 {
        let y_ptr = CVPixelBufferGetBaseAddressOfPlane(pb, 0).cast::<u8>();
        let y_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
        let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(pb, 1).cast::<u8>();
        let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
        if y_ptr.is_null() || uv_ptr.is_null() {
            Err(codec_err("null NV12 plane in decoded CVPixelBuffer"))
        } else {
            let h_usize = height as usize;
            // SAFETY: Plane slices stay strictly inside locked `CVPixelBuffer` bounds.
            let (y_slice, uv_slice) = unsafe {
                (
                    core::slice::from_raw_parts(y_ptr, h_usize * y_stride),
                    core::slice::from_raw_parts(uv_ptr, (h_usize / 2) * uv_stride),
                )
            };
            nv12_to_rgba8(width, height, y_slice, y_stride, uv_slice, uv_stride)
        }
    } else {
        let base = CVPixelBufferGetBaseAddress(pb).cast::<u8>();
        let bpr = CVPixelBufferGetBytesPerRow(pb);
        let w = width as usize;
        let h = height as usize;
        if base.is_null() || bpr < w * 4 {
            Err(codec_err("invalid packed CVPixelBuffer stride"))
        } else {
            let mut out = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                // SAFETY: Row slice lies inside locked BGRA buffer.
                let src = unsafe { core::slice::from_raw_parts(base.add(row * bpr), w * 4) };
                for &[blue, green, red, _alpha] in src.as_chunks::<4>().0 {
                    out.extend_from_slice(&[red, green, blue, 0xFF]);
                }
            }
            Ok(out)
        }
    };
    // SAFETY: Paired with `CVPixelBufferLockBaseAddress` above using identical `ReadOnly` flags.
    let _ = unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    let rgba = rgba_res?;
    Ok(DecodedVideoFrame {
        width,
        height,
        rgba,
        backend: VideoCodecBackendKind::VideoToolbox,
        backend_name: backend_name.to_string(),
    })
}

/// macOS `VideoToolbox` H.264/HEVC decoder session.
pub struct VideoToolboxDecoder {
    codec: VideoCodec,
    session: *mut VTDecompressionSessionOpaque,
    format_desc: Option<CFRetained<CMFormatDescription>>,
    sink: Arc<DecodeSinkState>,
}

// SAFETY: Access is serialized through `&mut self`.
unsafe impl Send for VideoToolboxDecoder {}

impl VideoToolboxDecoder {
    pub fn new(codec: VideoCodec) -> Result<Self, PlatformError> {
        let codec_type = cm_codec_type(codec)?;
        // SAFETY: Queries VideoToolbox hardware decode capability.
        if unsafe { VTIsHardwareDecodeSupported(codec_type) } == 0 {
            return Err(codec_err(format!(
                "VideoToolbox hardware {codec:?} decode unsupported"
            )));
        }
        let backend_name = match codec {
            VideoCodec::H264 => "videotoolbox-h264-dec",
            VideoCodec::Hevc => "videotoolbox-hevc-dec",
            VideoCodec::RawRgba8 => "raw-rgba8",
        };
        Ok(Self {
            codec,
            session: core::ptr::null_mut(),
            format_desc: None,
            sink: Arc::new(DecodeSinkState {
                frame: Mutex::new(None),
                backend_name: backend_name.to_string(),
            }),
        })
    }

    #[must_use]
    pub fn backend_name(&self) -> &str {
        &self.sink.backend_name
    }

    fn teardown_session(&mut self) {
        if !self.session.is_null() {
            // SAFETY: Invalidates and releases retained `VTDecompressionSessionRef`.
            unsafe {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session.cast());
            }
            self.session = core::ptr::null_mut();
        }
    }

    fn ensure_session(&mut self, param_sets: &[Vec<u8>]) -> Result<(), PlatformError> {
        if param_sets.is_empty() && self.session.is_null() {
            return Err(codec_err(
                "cannot initialize VideoToolbox decoder without SPS/PPS/VPS",
            ));
        }
        if param_sets.is_empty() {
            return Ok(());
        }
        let ptrs: Vec<NonNull<u8>> = param_sets
            .iter()
            .filter_map(|p| NonNull::new(p.as_ptr().cast_mut()))
            .collect();
        let sizes: Vec<usize> = param_sets.iter().map(Vec::len).collect();
        let mut raw_desc: *const CMFormatDescription = core::ptr::null();
        // SAFETY: `ptrs` and `sizes` stay alive across the synchronous format-description creation.
        let st = unsafe {
            match self.codec {
                VideoCodec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    None,
                    ptrs.len(),
                    NonNull::new_unchecked(ptrs.as_ptr().cast_mut()),
                    NonNull::new_unchecked(sizes.as_ptr().cast_mut()),
                    4,
                    NonNull::from(&mut raw_desc),
                ),
                VideoCodec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    None,
                    ptrs.len(),
                    NonNull::new_unchecked(ptrs.as_ptr().cast_mut()),
                    NonNull::new_unchecked(sizes.as_ptr().cast_mut()),
                    4,
                    None,
                    NonNull::from(&mut raw_desc),
                ),
                VideoCodec::RawRgba8 => -1,
            }
        };
        let desc_ptr = NonNull::new(raw_desc.cast_mut())
            .filter(|_| st == 0)
            .ok_or_else(|| codec_err(format!("CMVideoFormatDescriptionCreate failed: {st}")))?;
        // SAFETY: Created with +1 retain count.
        let desc = unsafe { CFRetained::from_raw(desc_ptr) };

        self.teardown_session();
        let cb_rec = VTDecompressionOutputCallbackRecord {
            callback: Some(decompression_callback),
            refcon: Arc::as_ptr(&self.sink).cast_mut().cast(),
        };
        let mut raw_session: *mut VTDecompressionSessionOpaque = core::ptr::null_mut();
        // SAFETY: `desc` and `cb_rec` are valid; `self.sink` outlives `self.session`.
        let create_st = unsafe {
            VTDecompressionSessionCreate(
                None,
                &desc,
                None,
                None,
                &raw const cb_rec,
                NonNull::from(&mut raw_session),
            )
        };
        if create_st != 0 || raw_session.is_null() {
            return Err(codec_err(format!(
                "VTDecompressionSessionCreate failed: {create_st}"
            )));
        }
        self.session = raw_session;
        self.format_desc = Some(desc);
        Ok(())
    }

    pub fn decode(
        &mut self,
        payload: &[u8],
        _width: u32,
        _height: u32,
    ) -> Result<Option<DecodedVideoFrame>, PlatformError> {
        let (params, mut avcc) = split_annexb_for_mp4(self.codec, payload);
        self.ensure_session(&params)?;
        if avcc.is_empty() {
            return Ok(None);
        }
        let desc = self
            .format_desc
            .as_ref()
            .ok_or_else(|| codec_err("missing CMFormatDescription"))?;

        let mut raw_block: *mut CMBlockBuffer = core::ptr::null_mut();
        // SAFETY: `kCFAllocatorNull` prevents CoreMedia from freeing Rust's `avcc` Vec; `avcc`
        // outlives `block` and `sbuf` in this function scope.
        let null_alloc = unsafe { kCFAllocatorNull };
        // SAFETY: `avcc` is live and non-empty for the duration of synchronous decoding below.
        let blk_st = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                avcc.as_mut_ptr().cast(),
                avcc.len(),
                null_alloc,
                core::ptr::null(),
                0,
                avcc.len(),
                0,
                NonNull::from(&mut raw_block),
            )
        };
        let blk_ptr = NonNull::new(raw_block)
            .filter(|_| blk_st == 0)
            .ok_or_else(|| {
                codec_err(format!(
                    "CMBlockBufferCreateWithMemoryBlock failed: {blk_st}"
                ))
            })?;
        // SAFETY: `create_with_memory_block` returned +1 retained `CMBlockBuffer`.
        let block = unsafe { CFRetained::from_raw(blk_ptr) };

        let mut raw_sbuf: *mut CMSampleBuffer = core::ptr::null_mut();
        let timing = CMSampleTimingInfo {
            duration: unsafe { kCMTimeInvalid },
            presentationTimeStamp: unsafe { kCMTimeInvalid },
            decodeTimeStamp: unsafe { kCMTimeInvalid },
        };
        let sample_size = avcc.len();
        // SAFETY: `block` and `desc` are live and valid.
        let sb_st = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(desc),
                1,
                1,
                &raw const timing,
                1,
                &raw const sample_size,
                NonNull::from(&mut raw_sbuf),
            )
        };
        let sb_ptr = NonNull::new(raw_sbuf)
            .filter(|_| sb_st == 0)
            .ok_or_else(|| codec_err(format!("CMSampleBufferCreateReady failed: {sb_st}")))?;
        // SAFETY: `create_ready` returned +1 retained `CMSampleBuffer`.
        let sbuf = unsafe { CFRetained::from_raw(sb_ptr) };

        if let Ok(mut slot) = self.sink.frame.lock() {
            *slot = None;
        }
        // SAFETY: Synchronous decode (`decode_flags = 0`) + explicit wait before `sbuf`/`avcc` drop.
        let dec_st = unsafe {
            VTDecompressionSessionDecodeFrame(
                self.session,
                &sbuf,
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        // SAFETY: Ensure no async callback holds `block` / `avcc` after this scope ends.
        unsafe {
            let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
        }
        drop(sbuf);
        drop(block);
        drop(avcc);

        if dec_st != 0 {
            return Err(codec_err(format!(
                "VTDecompressionSessionDecodeFrame failed: {dec_st}"
            )));
        }
        let result = self
            .sink
            .frame
            .lock()
            .map_err(|_| codec_err("VideoToolbox decode sink poisoned"))?
            .take();
        result.transpose()
    }
}

impl Drop for VideoToolboxDecoder {
    fn drop(&mut self) {
        self.teardown_session();
    }
}
