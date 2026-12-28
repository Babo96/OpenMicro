//! macOS hardware recorder: `AVAssetWriter` + `AVAssetWriterInputPixelBufferAdaptor`.
//!
//! Frames are converted to NV12 (`420v`, limited range) `CVPixelBuffer`s taken
//! from the adaptor's buffer pool and appended with fixed-rate presentation
//! timestamps. `AVAssetWriter` owns the VideoToolbox compression session and
//! the MP4 muxer, so H.264 (`avc1`) and HEVC (`hvc1`) both produce a valid
//! MP4 with no hand-written container code.
//!
//! # Why AVAssetWriter instead of `VTCompressionSession` + `mp4` crate
//!
//! The `mp4` crate (0.14) can only write an empty `hvcC` box for HEVC (its
//! `HevcConfig` carries just width/height, no VPS/SPS/PPS), which produces
//! files that decoders reject. `AVAssetWriter` handles the HEVC sample entry,
//! parameter sets, keyframe index and `moov` finalisation for both codecs.
//! The trade-off is that encoded packets are not exposed for a future
//! replay-ring path; that can be added later with a direct
//! `VTCompressionSession` backend.
//!
//! Hardware use is enforced with the VideoToolbox encoder specification
//! `RequireHardwareAcceleratedVideoEncoder`, so [`RecorderInfo::hardware`] is
//! truthful and creation fails cleanly (letting [`crate::Acceleration::Auto`]
//! fall back to `openh264`) when no hardware encoder exists.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus,
    AVFileTypeMPEG4, AVMediaTypeVideo, AVVideoAllowFrameReorderingKey, AVVideoAverageBitRateKey,
    AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC, AVVideoColorPrimariesKey,
    AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPropertiesKey, AVVideoCompressionPropertiesKey,
    AVVideoEncoderSpecificationKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
    AVVideoMaxKeyFrameIntervalKey, AVVideoProfileLevelH264HighAutoLevel, AVVideoProfileLevelKey,
    AVVideoTransferFunctionKey, AVVideoTransferFunction_ITU_R_709_2, AVVideoWidthKey,
    AVVideoYCbCrMatrixKey, AVVideoYCbCrMatrix_ITU_R_709_2,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::{
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetPlaneCount, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{ns_string, NSDictionary, NSNumber, NSString, NSURL};
use om_core::{Frame, PixelFormat};

use crate::color::{rgba_to_nv12_into, ColorMatrix};
use crate::config::{
    check_frame, RecordConfig, RecorderInfo, RecordingSummary, VideoCodec, VideoRecorder,
};
use crate::error::EncodeError;

/// Value reported as [`RecorderInfo::backend`].
pub const BACKEND_NAME: &str = "AVAssetWriter/VideoToolbox";

/// Presentation timestamp timescale: 90 kHz.
const TIMESCALE: i32 = 90_000;
/// How long `push_frame` waits for `isReadyForMoreMediaData` before giving up.
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `finish` waits for `finishWritingWithCompletionHandler`.
const FINISH_TIMEOUT: Duration = Duration::from_secs(30);

fn missing_key(name: &str) -> EncodeError {
    EncodeError::Encoder(format!("AVFoundation constant {name} is unavailable"))
}

fn number_u32(v: u32) -> Retained<AnyObject> {
    // SAFETY: NSNumber is an NSObject subclass.
    unsafe { Retained::cast_unchecked(NSNumber::new_u32(v)) }
}

fn number_f32(v: f32) -> Retained<AnyObject> {
    // SAFETY: NSNumber is an NSObject subclass.
    unsafe { Retained::cast_unchecked(NSNumber::new_f32(v)) }
}

fn number_bool(v: bool) -> Retained<AnyObject> {
    // SAFETY: NSNumber is an NSObject subclass.
    unsafe { Retained::cast_unchecked(NSNumber::new_bool(v)) }
}

fn string_value(s: &NSString) -> Retained<AnyObject> {
    // SAFETY: NSString is an NSObject subclass.
    unsafe { Retained::cast_unchecked(NSString::from_str(&s.to_string())) }
}

fn hw_error(writer: &AVAssetWriter, context: &str) -> EncodeError {
    let detail = unsafe { writer.error() }
        .map(|e| e.localizedDescription().to_string())
        .unwrap_or_else(|| "no error description".to_string());
    let status = unsafe { writer.status() };
    EncodeError::HardwareUnavailable(format!(
        "{context} (AVAssetWriter status {:?}): {detail}",
        status.0
    ))
}

/// Hardware H.264/HEVC recorder writing an MP4 through `AVAssetWriter`.
pub struct AvAssetWriterRecorder {
    config: RecordConfig,
    info: RecorderInfo,
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    pool: CFRetained<CVPixelBufferPool>,
    frame_duration: i32,
    frame_index: u64,
    frames_written: u64,
    bytes_written: u64,
    /// Reusable NV12 scratch buffer for RGBA input.
    nv12_scratch: Vec<u8>,
}

impl AvAssetWriterRecorder {
    /// Create and start an `AVAssetWriter` recording to `path`.
    ///
    /// Any existing file at `path` is removed first (`AVAssetWriter` refuses
    /// to overwrite). Fails with [`EncodeError::HardwareUnavailable`] if the
    /// hardware encoder cannot be configured or started, and with
    /// [`EncodeError::Unsupported`] if the platform rejects the codec.
    pub fn new(path: &Path, config: &RecordConfig) -> Result<Self, EncodeError> {
        let path_str = path.to_str().ok_or_else(|| {
            EncodeError::InvalidConfig(format!(
                "output path '{}' is not valid UTF-8",
                path.display()
            ))
        })?;
        if path.file_name().is_none() {
            return Err(EncodeError::InvalidConfig(format!(
                "output path '{path_str}' has no file name"
            )));
        }
        // AVAssetWriter refuses to start if the destination already exists.
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(EncodeError::Io(err)),
        }

        unsafe {
            let file_type = AVFileTypeMPEG4.ok_or_else(|| missing_key("AVFileTypeMPEG4"))?;
            let media_type = AVMediaTypeVideo.ok_or_else(|| missing_key("AVMediaTypeVideo"))?;
            let codec_type = match config.codec {
                VideoCodec::H264 => {
                    AVVideoCodecTypeH264.ok_or_else(|| missing_key("AVVideoCodecTypeH264"))?
                }
                VideoCodec::Hevc => {
                    AVVideoCodecTypeHEVC.ok_or_else(|| missing_key("AVVideoCodecTypeHEVC"))?
                }
            };

            let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, file_type)
                .map_err(|e| {
                    EncodeError::HardwareUnavailable(format!(
                        "AVAssetWriter init failed: {}",
                        e.localizedDescription()
                    ))
                })?;

            // --- output settings -------------------------------------------
            let gop = config.keyframe_interval_frames();

            let mut comp_keys: Vec<&NSString> = Vec::with_capacity(5);
            let mut comp_values: Vec<Retained<AnyObject>> = Vec::with_capacity(5);
            comp_keys.push(
                AVVideoAverageBitRateKey.ok_or_else(|| missing_key("AVVideoAverageBitRateKey"))?,
            );
            comp_values.push(number_u32(config.bitrate_bps));
            comp_keys.push(
                AVVideoMaxKeyFrameIntervalKey
                    .ok_or_else(|| missing_key("AVVideoMaxKeyFrameIntervalKey"))?,
            );
            comp_values.push(number_u32(gop));
            comp_keys.push(
                AVVideoExpectedSourceFrameRateKey
                    .ok_or_else(|| missing_key("AVVideoExpectedSourceFrameRateKey"))?,
            );
            comp_values.push(number_f32(config.fps));
            // No B-frames: keeps decode order == presentation order, which is
            // what a fixed-cadence microscope recording wants.
            comp_keys.push(
                AVVideoAllowFrameReorderingKey
                    .ok_or_else(|| missing_key("AVVideoAllowFrameReorderingKey"))?,
            );
            comp_values.push(number_bool(false));
            if config.codec == VideoCodec::H264 {
                if let Some(level) = AVVideoProfileLevelH264HighAutoLevel {
                    comp_keys.push(
                        AVVideoProfileLevelKey
                            .ok_or_else(|| missing_key("AVVideoProfileLevelKey"))?,
                    );
                    comp_values.push(string_value(level));
                }
            }
            let comp_value_refs: Vec<&AnyObject> = comp_values.iter().map(|v| &**v).collect();
            let compression: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&comp_keys, &comp_value_refs);
            // SAFETY: NSDictionary is an NSObject subclass.
            let compression_obj: Retained<AnyObject> = Retained::cast_unchecked(compression);

            // --- VideoToolbox encoder specification: require hardware ------
            let hw_spec: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
                &[
                    ns_string!("EnableHardwareAcceleratedVideoEncoder"),
                    ns_string!("RequireHardwareAcceleratedVideoEncoder"),
                ],
                &[&*number_bool(true), &*number_bool(true)],
            );
            // SAFETY: NSDictionary is an NSObject subclass.
            let hw_spec_obj: Retained<AnyObject> = Retained::cast_unchecked(hw_spec);

            // --- colour tags: BT.709 limited range, matching 420v + our
            // RGBA conversion so players do not guess the matrix -----------
            let color_keys = [
                AVVideoColorPrimariesKey.ok_or_else(|| missing_key("AVVideoColorPrimariesKey"))?,
                AVVideoTransferFunctionKey
                    .ok_or_else(|| missing_key("AVVideoTransferFunctionKey"))?,
                AVVideoYCbCrMatrixKey.ok_or_else(|| missing_key("AVVideoYCbCrMatrixKey"))?,
            ];
            let color_values = [
                string_value(
                    AVVideoColorPrimaries_ITU_R_709_2
                        .ok_or_else(|| missing_key("AVVideoColorPrimaries_ITU_R_709_2"))?,
                ),
                string_value(
                    AVVideoTransferFunction_ITU_R_709_2
                        .ok_or_else(|| missing_key("AVVideoTransferFunction_ITU_R_709_2"))?,
                ),
                string_value(
                    AVVideoYCbCrMatrix_ITU_R_709_2
                        .ok_or_else(|| missing_key("AVVideoYCbCrMatrix_ITU_R_709_2"))?,
                ),
            ];
            let color_value_refs: Vec<&AnyObject> = color_values.iter().map(|v| &**v).collect();
            let color_props: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&color_keys, &color_value_refs);
            // SAFETY: NSDictionary is an NSObject subclass.
            let color_props_obj: Retained<AnyObject> = Retained::cast_unchecked(color_props);

            let top_keys = [
                AVVideoCodecKey.ok_or_else(|| missing_key("AVVideoCodecKey"))?,
                AVVideoWidthKey.ok_or_else(|| missing_key("AVVideoWidthKey"))?,
                AVVideoHeightKey.ok_or_else(|| missing_key("AVVideoHeightKey"))?,
                AVVideoCompressionPropertiesKey
                    .ok_or_else(|| missing_key("AVVideoCompressionPropertiesKey"))?,
                AVVideoEncoderSpecificationKey
                    .ok_or_else(|| missing_key("AVVideoEncoderSpecificationKey"))?,
                AVVideoColorPropertiesKey
                    .ok_or_else(|| missing_key("AVVideoColorPropertiesKey"))?,
            ];
            let top_values = [
                string_value(codec_type),
                number_u32(config.width),
                number_u32(config.height),
                compression_obj,
                hw_spec_obj,
                color_props_obj,
            ];
            let top_refs: Vec<&AnyObject> = top_values.iter().map(|v| &**v).collect();
            let settings: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&top_keys, &top_refs);

            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                media_type,
                Some(&settings),
            );
            input.setExpectsMediaDataInRealTime(true);
            if !writer.canAddInput(&input) {
                return Err(EncodeError::HardwareUnavailable(
                    "AVAssetWriter rejected the video input settings (codec/bitrate not supported?)".into(),
                ));
            }
            writer.addInput(&input);

            // --- pixel buffer adaptor: NV12 video-range (420v) --------------
            let attrs: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
                &[
                    ns_string!("PixelFormatType"),
                    ns_string!("Width"),
                    ns_string!("Height"),
                ],
                &[
                    &*number_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
                    &*number_u32(config.width),
                    &*number_u32(config.height),
                ],
            );
            let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                &input,
                Some(&attrs),
            );

            if !writer.startWriting() {
                return Err(hw_error(&writer, "AVAssetWriter failed to start writing"));
            }
            writer.startSessionAtSourceTime(CMTime::new(0, TIMESCALE));
            if writer.status() != AVAssetWriterStatus::Writing {
                return Err(hw_error(
                    &writer,
                    "AVAssetWriter did not enter the writing state",
                ));
            }
            let pool = adaptor.pixelBufferPool().ok_or_else(|| {
                EncodeError::HardwareUnavailable(
                    "AVAssetWriter did not provide a pixel buffer pool".into(),
                )
            })?;

            let frame_duration = (f64::from(TIMESCALE) / f64::from(config.fps))
                .round()
                .max(1.0) as i32;

            Ok(Self {
                config: config.clone(),
                info: RecorderInfo {
                    backend: BACKEND_NAME.to_string(),
                    hardware: true,
                    codec: config.codec,
                    container: "mp4",
                    path: PathBuf::from(path),
                },
                writer,
                input,
                adaptor,
                pool: pool.into(),
                frame_duration,
                frame_index: 0,
                frames_written: 0,
                bytes_written: 0,
                nv12_scratch: Vec::new(),
            })
        }
    }

    /// Copy a tightly packed NV12 frame into the pixel buffer's two planes.
    fn fill_pixel_buffer(&self, pb: &CVPixelBuffer, nv12: &[u8]) -> Result<(), EncodeError> {
        let width = self.config.width as usize;
        let height = self.config.height as usize;
        // SAFETY: `pb` came from our pool and is not shared with anyone else
        // until it is appended; all pointers are checked and the buffer is
        // always unlocked before returning.
        unsafe {
            if CVPixelBufferGetPlaneCount(pb) < 2 {
                return Err(EncodeError::Encoder(
                    "pixel buffer from the adaptor pool is not planar".into(),
                ));
            }
            if CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::empty()) != 0 {
                return Err(EncodeError::Encoder(
                    "CVPixelBufferLockBaseAddress failed".into(),
                ));
            }
            let result = (|| {
                let y_ptr = CVPixelBufferGetBaseAddressOfPlane(pb, 0).cast::<u8>();
                let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(pb, 1).cast::<u8>();
                let y_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
                let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
                if y_ptr.is_null() || uv_ptr.is_null() {
                    return Err(EncodeError::Encoder(
                        "CVPixelBuffer plane base address is null".into(),
                    ));
                }
                if y_stride < width || uv_stride < width {
                    return Err(EncodeError::Encoder(format!(
                        "CVPixelBuffer row stride too small (Y {y_stride}, UV {uv_stride}, need {width})"
                    )));
                }
                let y_src = nv12.as_ptr();
                let uv_src = nv12.as_ptr().add(width * height);
                for row in 0..height {
                    std::ptr::copy_nonoverlapping(
                        y_src.add(row * width),
                        y_ptr.add(row * y_stride),
                        width,
                    );
                }
                // Interleaved UV: `width` bytes per chroma row (width/2 pairs).
                for row in 0..height / 2 {
                    std::ptr::copy_nonoverlapping(
                        uv_src.add(row * width),
                        uv_ptr.add(row * uv_stride),
                        width,
                    );
                }
                Ok(())
            })();
            CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::empty());
            result
        }
    }
}

impl VideoRecorder for AvAssetWriterRecorder {
    fn info(&self) -> &RecorderInfo {
        &self.info
    }

    fn push_frame(&mut self, frame: &Frame) -> Result<(), EncodeError> {
        check_frame(frame, self.config.width, self.config.height)?;
        let width = self.config.width as usize;
        let height = self.config.height as usize;

        // 1. Get NV12 bytes: zero-copy for NV12 input, convert RGBA otherwise.
        let nv12: &[u8] = match frame.format {
            PixelFormat::Nv12 => &frame.data,
            PixelFormat::Rgba8 => {
                let len = crate::color::nv12_len(width, height);
                if self.nv12_scratch.len() != len {
                    self.nv12_scratch.resize(len, 0);
                }
                rgba_to_nv12_into(
                    &frame.data,
                    width,
                    height,
                    ColorMatrix::default(),
                    &mut self.nv12_scratch,
                )?;
                &self.nv12_scratch
            }
            other => {
                return Err(EncodeError::InvalidFrame(format!(
                    "unsupported pixel format '{other}'"
                )));
            }
        };

        // 2. Take a pixel buffer from the adaptor's pool and fill it.
        let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
        let rc = unsafe {
            CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut raw))
        };
        if rc != 0 || raw.is_null() {
            return Err(EncodeError::Encoder(format!(
                "CVPixelBufferPoolCreatePixelBuffer failed (CVReturn {rc})"
            )));
        }
        // SAFETY: the pool returned a +1 retained buffer.
        let pb = unsafe { CFRetained::from_raw(NonNull::new_unchecked(raw)) };
        self.fill_pixel_buffer(&pb, nv12)?;

        // 3. Wait for the writer to accept more data, then append.
        let deadline = Instant::now() + READY_TIMEOUT;
        while !unsafe { self.input.isReadyForMoreMediaData() } {
            let status = unsafe { self.writer.status() };
            if status == AVAssetWriterStatus::Failed || status == AVAssetWriterStatus::Cancelled {
                return Err(hw_error(
                    &self.writer,
                    "AVAssetWriter failed while waiting for input",
                ));
            }
            if Instant::now() >= deadline {
                return Err(EncodeError::Encoder(format!(
                    "timed out after {READY_TIMEOUT:?} waiting for AVAssetWriterInput"
                )));
            }
            std::thread::sleep(Duration::from_micros(500));
        }

        let pts = unsafe {
            CMTime::new(
                (self.frame_index * self.frame_duration as u64) as i64,
                TIMESCALE,
            )
        };
        let appended = unsafe {
            self.adaptor
                .appendPixelBuffer_withPresentationTime(&pb, pts)
        };
        if !appended {
            return Err(hw_error(&self.writer, "AVAssetWriter rejected a frame"));
        }
        self.frame_index += 1;
        self.frames_written += 1;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<RecordingSummary, EncodeError> {
        if self.frames_written == 0 {
            unsafe { self.writer.cancelWriting() };
            let _ = std::fs::remove_file(&self.info.path);
            return Err(EncodeError::Encoder(
                "cannot finish recording: no frames were pushed".into(),
            ));
        }

        unsafe { self.input.markAsFinished() };
        let end = unsafe {
            CMTime::new(
                (self.frame_index * self.frame_duration as u64) as i64,
                TIMESCALE,
            )
        };
        unsafe { self.writer.endSessionAtSourceTime(end) };

        // `finishWriting` (blocking) is deprecated and must not run on the
        // main thread; the completion-handler variant works from any thread.
        let (tx, rx) = mpsc::channel::<()>();
        let handler = RcBlock::new(move || {
            let _ = tx.send(());
        });
        unsafe {
            self.writer.finishWritingWithCompletionHandler(&handler);
        }
        rx.recv_timeout(FINISH_TIMEOUT).map_err(|_| {
            EncodeError::Encoder(format!(
                "timed out after {FINISH_TIMEOUT:?} waiting for AVAssetWriter to finish"
            ))
        })?;

        let status = unsafe { self.writer.status() };
        if status != AVAssetWriterStatus::Completed {
            let detail = unsafe { self.writer.error() }
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_else(|| "no error description".to_string());
            return Err(EncodeError::Encoder(format!(
                "AVAssetWriter finished with status {}: {detail}",
                status.0
            )));
        }

        let bytes_written = std::fs::metadata(&self.info.path)
            .map(|m| m.len())
            .unwrap_or(self.bytes_written);
        Ok(RecordingSummary {
            frames_written: self.frames_written,
            bytes_written,
            duration_s: self.frames_written as f64 / f64::from(self.config.fps),
            info: self.info.clone(),
        })
    }
}
