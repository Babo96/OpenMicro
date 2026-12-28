//! Portable software H.264 recorder: `openh264` encoder + `mp4` muxer.
//!
//! Available on every platform and used for [`crate::Acceleration::SoftwareOnly`]
//! as well as the automatic fallback when no hardware encoder can be created.
//! Output is a plain MP4 (`isom`) with a single `avc1` video track, `avcC`
//! parameter sets taken from the encoder's first IDR access unit and
//! length-prefixed (AVCC) samples.

use std::fs::File;
use std::path::Path;

use bytes::Bytes;
use mp4::{
    AvcConfig, FourCC, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig, TrackType,
};
use om_core::{Frame, PixelFormat};
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile,
    RateControlMode, UsageType, VuiConfig,
};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;

use crate::color::{nv12_to_i420, rgba_to_nv12_into, ColorMatrix};
use crate::config::{
    check_frame, RecordConfig, RecorderInfo, RecordingSummary, VideoCodec, VideoRecorder,
};
use crate::error::EncodeError;

/// Value reported as [`RecorderInfo::backend`].
pub const BACKEND_NAME: &str = "openh264";

/// Media timescale of the video track: 90 kHz makes 30, 60, 50, 25 and 24 fps
/// integer sample durations, and gives sub-millisecond timing resolution.
const TIMESCALE: u32 = 90_000;

/// Software H.264 recorder backed by `openh264` and the `mp4` crate.
pub struct OpenH264Recorder {
    config: RecordConfig,
    info: RecorderInfo,
    encoder: Encoder,
    writer: Option<Mp4Writer<File>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    frame_duration: u32,
    frame_index: u64,
    frames_written: u64,
    bytes_written: u64,
    /// End of the last written sample in track timescale units.
    end_time: u64,
    /// Reusable NV12 scratch buffer for RGBA input.
    nv12_scratch: Vec<u8>,
    /// Reusable planar I420 buffers handed to `openh264`.
    y_plane: Vec<u8>,
    u_plane: Vec<u8>,
    v_plane: Vec<u8>,
}

impl OpenH264Recorder {
    /// Create (but do not yet open the file for) a software H.264 recorder.
    ///
    /// Fails with [`EncodeError::Unsupported`] for HEVC (openh264 is
    /// H.264-only) and for resolutions above openh264's 3840×2160 limit.
    pub fn new(path: &Path, config: &RecordConfig) -> Result<Self, EncodeError> {
        if config.codec != VideoCodec::H264 {
            return Err(EncodeError::Unsupported(format!(
                "the openh264 software encoder only supports H.264 (requested {})",
                config.codec
            )));
        }
        let greater = config.width.max(config.height);
        let smaller = config.width.min(config.height);
        if greater > 3840 || smaller > 2160 {
            return Err(EncodeError::Unsupported(format!(
                "openh264 supports at most 3840x2160, requested {}x{}",
                config.width, config.height
            )));
        }
        if path.file_name().is_none() {
            return Err(EncodeError::InvalidConfig(format!(
                "output path '{}' has no file name",
                path.display()
            )));
        }

        let encoder_config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(config.bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(config.fps))
            .rate_control_mode(RateControlMode::Bitrate)
            // Frame skipping stays enabled because openh264's bitrate control
            // requires it; a skipped frame simply leaves a PTS gap (below) and
            // is not counted in `frames_written`.
            .skip_frames(true)
            .usage_type(UsageType::CameraVideoRealTime)
            .intra_frame_period(IntraFramePeriod::from_num_frames(
                config.keyframe_interval_frames(),
            ))
            .profile(Profile::High)
            .complexity(Complexity::Medium)
            // Signal BT.709 limited range in the SPS; this matches the
            // RGBA→NV12 conversion and VideoToolbox' 420v buffers.
            .vui(VuiConfig::bt709());
        let encoder = Encoder::with_api_config(OpenH264API::from_source(), encoder_config)
            .map_err(|e| EncodeError::Encoder(format!("failed to create openh264 encoder: {e}")))?;

        let width = config.width as usize;
        let height = config.height as usize;
        let chroma_len = (width / 2) * (height / 2);
        let frame_duration = (f64::from(TIMESCALE) / f64::from(config.fps))
            .round()
            .max(1.0) as u32;

        Ok(Self {
            config: config.clone(),
            info: RecorderInfo {
                backend: BACKEND_NAME.to_string(),
                hardware: false,
                codec: VideoCodec::H264,
                container: "mp4",
                path: path.to_path_buf(),
            },
            encoder,
            writer: None,
            sps: None,
            pps: None,
            frame_duration,
            frame_index: 0,
            frames_written: 0,
            bytes_written: 0,
            end_time: 0,
            nv12_scratch: Vec::new(),
            y_plane: vec![0u8; width * height],
            u_plane: vec![0u8; chroma_len],
            v_plane: vec![0u8; chroma_len],
        })
    }

    fn ensure_writer(&mut self) -> Result<&mut Mp4Writer<File>, EncodeError> {
        if self.writer.is_none() {
            let (Some(sps), Some(pps)) = (self.sps.clone(), self.pps.clone()) else {
                return Err(EncodeError::Encoder(
                    "openh264 did not emit SPS/PPS parameter sets".into(),
                ));
            };
            let file = File::create(&self.info.path)?;
            let mp4_config = Mp4Config {
                major_brand: FourCC::from(*b"isom"),
                minor_version: 512,
                compatible_brands: vec![
                    FourCC::from(*b"isom"),
                    FourCC::from(*b"iso2"),
                    FourCC::from(*b"avc1"),
                    FourCC::from(*b"mp41"),
                ],
                timescale: 1000,
            };
            let mut writer = Mp4Writer::write_start(file, &mp4_config)
                .map_err(|e| EncodeError::Muxer(e.to_string()))?;
            let track = TrackConfig {
                track_type: TrackType::Video,
                timescale: TIMESCALE,
                language: "und".to_string(),
                media_conf: MediaConfig::AvcConfig(AvcConfig {
                    width: self.config.width as u16,
                    height: self.config.height as u16,
                    seq_param_set: sps,
                    pic_param_set: pps,
                }),
            };
            writer
                .add_track(&track)
                .map_err(|e| EncodeError::Muxer(e.to_string()))?;
            self.writer = Some(writer);
        }
        Ok(self.writer.as_mut().expect("writer was just created"))
    }

    /// Finalise the MP4 without consuming `self`; shared by `finish` and `Drop`.
    fn finalize(&mut self) -> Result<(), EncodeError> {
        if let Some(mut writer) = self.writer.take() {
            writer
                .write_end()
                .map_err(|e| EncodeError::Muxer(e.to_string()))?;
            drop(writer);
        }
        Ok(())
    }
}

#[cfg(test)]
impl OpenH264Recorder {
    /// Test hook used by the factory-policy unit tests in `lib.rs` to make a
    /// software recorder masquerade as a hardware backend.
    pub(crate) fn force_hardware_for_test(&mut self) {
        self.info.backend = "fake-hw".to_string();
        self.info.hardware = true;
    }
}

impl VideoRecorder for OpenH264Recorder {
    fn info(&self) -> &RecorderInfo {
        &self.info
    }

    fn push_frame(&mut self, frame: &Frame) -> Result<(), EncodeError> {
        check_frame(frame, self.config.width, self.config.height)?;
        let width = self.config.width as usize;
        let height = self.config.height as usize;

        // 1. Bring the frame into planar I420 as expected by openh264.
        match frame.format {
            PixelFormat::Rgba8 => {
                if self.nv12_scratch.len() != crate::color::nv12_len(width, height) {
                    self.nv12_scratch
                        .resize(crate::color::nv12_len(width, height), 0);
                }
                rgba_to_nv12_into(
                    &frame.data,
                    width,
                    height,
                    ColorMatrix::default(),
                    &mut self.nv12_scratch,
                )?;
                nv12_to_i420(
                    &self.nv12_scratch,
                    width,
                    height,
                    &mut self.y_plane,
                    &mut self.u_plane,
                    &mut self.v_plane,
                )?;
            }
            PixelFormat::Nv12 => {
                nv12_to_i420(
                    &frame.data,
                    width,
                    height,
                    &mut self.y_plane,
                    &mut self.u_plane,
                    &mut self.v_plane,
                )?;
            }
            other => {
                // `check_frame` already rejects these; keep the match exhaustive.
                return Err(EncodeError::InvalidFrame(format!(
                    "unsupported pixel format '{other}'"
                )));
            }
        }

        // 2. Encode and split the Annex-B access unit into parameter sets and
        //    a length-prefixed (AVCC) MP4 sample.
        let yuv = YUVSlices::new(
            (&self.y_plane, &self.u_plane, &self.v_plane),
            (width, height),
            (width, width / 2, width / 2),
        );
        let bitstream = self
            .encoder
            .encode(&yuv)
            .map_err(|e| EncodeError::Encoder(format!("openh264 encode failed: {e}")))?;

        let mut sample: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut is_keyframe = false;
        for layer_index in 0..bitstream.num_layers() {
            let Some(layer) = bitstream.layer(layer_index) else {
                continue;
            };
            // Note: openh264 puts SPS/PPS in a non-video layer on the first
            // IDR, so every layer is scanned; non-video layers contain no
            // slice NALs.
            for nal_index in 0..layer.nal_count() {
                let Some(raw) = layer.nal_unit(nal_index) else {
                    continue;
                };
                let nal = strip_start_code(raw);
                let Some(&header) = nal.first() else {
                    continue;
                };
                match header & 0x1f {
                    // SPS / PPS belong in the avcC box. The first ones are
                    // stored for the track header; anything after that with a
                    // different payload is kept in-band (identical repeats are
                    // dropped).
                    7 => {
                        if self.sps.as_deref().is_none() {
                            self.sps = Some(nal.to_vec());
                        } else if self.sps.as_deref() != Some(nal) {
                            push_avcc(&mut sample, nal);
                        }
                    }
                    8 => {
                        if self.pps.as_deref().is_none() {
                            self.pps = Some(nal.to_vec());
                        } else if self.pps.as_deref() != Some(nal) {
                            push_avcc(&mut sample, nal);
                        }
                    }
                    _ => {
                        if header & 0x1f == 5 {
                            is_keyframe = true;
                        }
                        push_avcc(&mut sample, nal);
                    }
                }
            }
        }

        let start_time = self.frame_index * u64::from(self.frame_duration);
        self.frame_index += 1;

        // A frame skipped by openh264's rate control yields no NAL units;
        // skip the sample (leaving a PTS gap) rather than writing an empty one.
        if sample.is_empty() {
            tracing::debug!(
                frame_index = self.frame_index - 1,
                "openh264 produced no sample for this frame (skipped)"
            );
            return Ok(());
        }

        let mp4_sample = Mp4Sample {
            start_time,
            duration: self.frame_duration,
            rendering_offset: 0,
            is_sync: is_keyframe,
            bytes: Bytes::from(sample),
        };
        let sample_len = mp4_sample.bytes.len() as u64;
        let writer = self.ensure_writer()?;
        writer
            .write_sample(1, &mp4_sample)
            .map_err(|e| EncodeError::Muxer(e.to_string()))?;
        self.frames_written += 1;
        self.bytes_written += sample_len;
        self.end_time = start_time + u64::from(self.frame_duration);
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<RecordingSummary, EncodeError> {
        if self.writer.is_none() {
            return Err(EncodeError::Encoder(
                "cannot finish recording: no frames were pushed".into(),
            ));
        }
        self.finalize()?;
        let bytes_written = std::fs::metadata(&self.info.path)
            .map(|m| m.len())
            .unwrap_or(self.bytes_written);
        Ok(RecordingSummary {
            frames_written: self.frames_written,
            bytes_written,
            duration_s: self.end_time as f64 / f64::from(TIMESCALE),
            info: self.info.clone(),
        })
    }
}

impl Drop for OpenH264Recorder {
    fn drop(&mut self) {
        if self.writer.is_some() {
            tracing::warn!(
                path = %self.info.path.display(),
                "recorder dropped without finish(); finalising MP4 anyway"
            );
            if let Err(err) = self.finalize() {
                tracing::warn!(%err, "failed to finalise MP4 on drop");
            }
        }
    }
}

/// Strip a leading Annex-B start code (`00 00 01` or `00 00 00 01`).
fn strip_start_code(nal: &[u8]) -> &[u8] {
    if let Some(rest) = nal.strip_prefix(&[0, 0, 0, 1]) {
        rest
    } else if let Some(rest) = nal.strip_prefix(&[0, 0, 1]) {
        rest
    } else {
        nal
    }
}

/// Append one NAL unit to an AVCC sample (4-byte big-endian length prefix).
#[inline]
fn push_avcc(sample: &mut Vec<u8>, nal: &[u8]) {
    sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
    sample.extend_from_slice(nal);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_annex_b_start_codes() {
        assert_eq!(strip_start_code(&[0, 0, 0, 1, 0x67, 1]), &[0x67, 1]);
        assert_eq!(strip_start_code(&[0, 0, 1, 0x68]), &[0x68]);
        assert_eq!(strip_start_code(&[0x65, 1, 2]), &[0x65, 1, 2]);
    }

    #[test]
    fn avcc_samples_are_length_prefixed() {
        let mut sample = Vec::new();
        push_avcc(&mut sample, &[0x65, 0xaa, 0xbb]);
        assert_eq!(sample, [0, 0, 0, 3, 0x65, 0xaa, 0xbb]);
    }

    #[test]
    fn rejects_hevc_and_oversized_dimensions() {
        let tmp = std::env::temp_dir().join("om-encode-software-unit.mp4");
        let mut cfg = crate::default_config(640, 360, 30.0);
        cfg.codec = VideoCodec::Hevc;
        let err = OpenH264Recorder::new(&tmp, &cfg).err().unwrap();
        assert!(matches!(err, EncodeError::Unsupported(_)));

        let mut cfg = crate::default_config(4096, 2160, 30.0);
        cfg.codec = VideoCodec::H264;
        let err = OpenH264Recorder::new(&tmp, &cfg).err().unwrap();
        assert!(matches!(err, EncodeError::Unsupported(_)));
    }
}
