//! Stream-copy Motion-JPEG writer that produces an AVI 1.0 file.
//!
//! The writer never decodes or re-encodes frames: each [`Frame`] payload is
//! written verbatim as one `00dc` chunk inside the `movi` LIST, which is how
//! UVC MJPEG streams are archived with near-zero CPU cost
//! (`docs/implementation-plan.md` §7).
//!
//! # File layout
//!
//! ```text
//! RIFF 'AVI '
//!   LIST 'hdrl'
//!     'avih'  MainAVIHeader      (microsec/frame, max bytes/sec, AVIF_HASINDEX, ...)
//!     LIST 'strl'
//!       'strh'  AVIStreamHeader  (vids / MJPG, scale 1, rate = round(fps), ...)
//!       'strf'  BITMAPINFOHEADER (biCompression 'MJPG', 24 bpp)
//!   LIST 'movi'
//!     '00dc' <size> <JPEG bytes> [pad]   (one per frame, appended as it arrives)
//!     ...
//!   'idx1'  AVIINDEXENTRY[]              (AVIIF_KEYFRAME, offset relative to 'movi' FOURCC)
//! ```
//!
//! Only the header is written up front; the size/count fields that are not
//! known yet are written as zero placeholders and patched in
//! [`MjpegAviWriter::finish`]. Frame chunks are appended (and buffered) as they
//! arrive, so memory use is constant regardless of clip length. If the writer
//! is dropped without calling `finish`, finalisation is still attempted and
//! errors are only logged.
//!
//! # Limits and caveats
//!
//! * AVI 1.0 stores RIFF sizes as `u32`, so a clip must stay below 4 GiB; a
//!   frame that would push the finished file past that limit is rejected with
//!   [`RecordError::Unsupported`]. Many legacy AVI readers only handle up to
//!   2 GiB, so split clips before that.
//! * The stream rate is an integer (`scale = 1`, `rate = round(fps).max(1)`), so
//!   fractional rates such as 29.97 or 15.5 are rounded for container timing.
//!   `dwMicroSecPerFrame` is derived from the exact `fps` value.
//! * Video only, no audio stream.
//! * `strf` uses a positive `biHeight` (bottom-up DIB convention); MJPEG
//!   decoders ignore it, and `ffmpeg`/`ffprobe` handle it fine.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use om_core::{Frame, PixelFormat};

use crate::error::RecordError;

/// `AVIF_HASINDEX` — `avih.dwFlags`: an `idx1` index is present.
const AVIF_HASINDEX: u32 = 0x0000_0010;
/// `AVIIF_KEYFRAME` — `idx1` flags: every MJPEG frame decodes independently.
const AVIIF_KEYFRAME: u32 = 0x0000_0010;
/// Chunk id of the single video stream's frames.
const CHUNK_ID: &[u8; 4] = b"00dc";
/// Size of the `avih` MainAVIHeader payload.
const AVIH_SIZE: u32 = 56;
/// Size of the `strh` AVIStreamHeader payload.
const STRH_SIZE: u32 = 56;
/// Size of the `strf` BITMAPINFOHEADER payload.
const STRF_SIZE: u32 = 40;
/// Bytes of chunk framing around a chunk payload ('id' + 4-byte size).
const CHUNK_OVERHEAD: u32 = 8;
/// Size of an `idx1` entry (ckid, flags, offset, length).
const INDEX_ENTRY_SIZE: u32 = 16;
/// `LIST 'strl'` payload size: 'strl' + strh chunk + strf chunk.
const STRL_SIZE: u32 = 4 + (CHUNK_OVERHEAD + STRH_SIZE) + (CHUNK_OVERHEAD + STRF_SIZE);
/// `LIST 'hdrl'` payload size: 'hdrl' + avih chunk + strl LIST.
const HDRL_SIZE: u32 = 4 + (CHUNK_OVERHEAD + AVIH_SIZE) + CHUNK_OVERHEAD + STRL_SIZE;
/// Highest fps accepted at construction (sanity bound, not a format limit).
const MAX_FPS: f32 = 1_000_000.0;

/// File offsets of the header fields that must be patched when finishing.
#[derive(Debug, Clone, Copy)]
struct PatchOffsets {
    riff_size: u64,
    avih_max_bytes_per_sec: u64,
    avih_total_frames: u64,
    avih_suggested_buffer: u64,
    strh_length: u64,
    strh_suggested_buffer: u64,
    movi_size: u64,
}

/// One `idx1` entry: the chunk position/size of a single frame.
#[derive(Debug, Clone, Copy)]
struct IndexEntry {
    /// Offset of the `00dc` chunk header relative to the `movi` FOURCC.
    offset: u32,
    /// Payload length in bytes (excluding pad and chunk header).
    size: u32,
}

/// Streams Motion-JPEG [`Frame`]s into an AVI 1.0 file without re-encoding.
///
/// Usage: [`MjpegAviWriter::create`], then [`write_frame`](Self::write_frame)
/// for each frame, then [`finish`](Self::finish) to write the index and patch
/// the header sizes. Dropping the writer without `finish` still attempts to
/// finalise the file (errors are logged and ignored).
///
/// # Example
///
/// ```no_run
/// use om_core::{Frame, PixelFormat};
/// use om_record::MjpegAviWriter;
///
/// # fn main() -> Result<(), om_record::RecordError> {
/// let mut writer = MjpegAviWriter::create("clip.avi", 1920, 1080, 30.0)?;
/// let jpeg = Frame::new("cam", 0, 0, 1920, 1080, PixelFormat::Mjpeg, vec![0xFF, 0xD8, 0xFF, 0xD9]);
/// writer.write_frame(&jpeg)?;
/// writer.finish()?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct MjpegAviWriter {
    /// `None` once finalisation has taken ownership of the stream.
    out: Option<BufWriter<File>>,
    /// Output path, used only for diagnostics when `Drop` finalisation fails.
    path: PathBuf,
    width: u32,
    height: u32,
    fps: f32,
    /// Integer `strh.dwRate` (`scale` is always 1).
    rate: u32,
    frames_written: u64,
    /// Sum of JPEG payload sizes of all accepted frames.
    payload_bytes: u64,
    /// Largest single chunk payload so far (used as suggested buffer size).
    max_chunk_size: u32,
    /// Bytes inside the `movi` LIST after its FOURCC: starts at 4 and grows by
    /// `8 + payload + pad` per chunk. Equals the final `movi` LIST size.
    movi_bytes: u64,
    /// File position right after the `'movi'` FOURCC (start of the first chunk).
    movi_data_start: u64,
    index: Vec<IndexEntry>,
    patch: PatchOffsets,
    finished: bool,
}

impl MjpegAviWriter {
    /// Create `path` and write the AVI header for a single MJPEG stream of the
    /// given dimensions and nominal frame rate.
    ///
    /// Fails with [`RecordError::InvalidFrame`] for zero dimensions or a
    /// non-positive / non-finite fps, and with [`RecordError::Unsupported`] for
    /// dimensions that exceed the 16-bit `rcFrame` fields. Any existing file at
    /// `path` is truncated.
    pub fn create(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        fps: f32,
    ) -> Result<Self, RecordError> {
        let path = path.as_ref();
        validate_dimensions(width, height)?;
        if !fps.is_finite() || fps <= 0.0 || fps > MAX_FPS {
            return Err(RecordError::InvalidFrame(format!(
                "fps must be finite and in (0, {MAX_FPS}] (got {fps})"
            )));
        }

        let file = File::create(path)?;
        let mut out = BufWriter::new(file);
        let patch = write_headers(&mut out, width, height, fps)?;
        // `write_headers` leaves the stream right after the 'movi' FOURCC.
        let movi_data_start = out.stream_position()?;
        let rate = fps.round().max(1.0) as u32; // fps validated in (0, MAX_FPS]

        Ok(Self {
            out: Some(out),
            path: path.to_path_buf(),
            width,
            height,
            fps,
            rate,
            frames_written: 0,
            payload_bytes: 0,
            max_chunk_size: 0,
            movi_bytes: 4,
            movi_data_start,
            index: Vec::new(),
            patch,
            finished: false,
        })
    }

    /// Configured frame width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Configured frame height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Nominal frame rate used for container timing.
    pub fn fps(&self) -> f32 {
        self.fps
    }

    /// Number of frames accepted by [`Self::write_frame`] so far.
    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Nominal duration of the written frames (`frames_written / fps`).
    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.frames_written as f64 / self.f64_fps())
    }

    /// Sum of JPEG payload bytes of all accepted frames.
    pub fn payload_bytes(&self) -> u64 {
        self.payload_bytes
    }

    fn f64_fps(&self) -> f64 {
        // Validated at construction: finite and > 0.
        f64::from(self.fps)
    }

    /// Append one MJPEG frame as a `00dc` chunk.
    ///
    /// The frame is rejected (without writing anything) when:
    /// * its format is not [`PixelFormat::Mjpeg`],
    /// * its dimensions differ from the writer's configured dimensions,
    /// * its payload is empty, not a JPEG bitstream (missing the `FF D8` SOI
    ///   marker) or too large, or
    /// * adding it would push the finished file past the 4 GiB RIFF limit
    ///   ([`RecordError::Unsupported`]).
    ///
    /// The payload is written verbatim (stream copy) and padded with one zero
    /// byte when its length is odd.
    pub fn write_frame(&mut self, frame: &Frame) -> Result<(), RecordError> {
        if self.finished {
            return Err(RecordError::InvalidFrame(
                "AVI writer already finished".into(),
            ));
        }
        if frame.format != PixelFormat::Mjpeg {
            return Err(RecordError::InvalidFrame(format!(
                "expected an MJPEG frame, got pixel format '{}'",
                frame.format
            )));
        }
        if frame.width != self.width || frame.height != self.height {
            return Err(RecordError::InvalidFrame(format!(
                "frame is {}x{} but the AVI stream is {}x{}",
                frame.width, frame.height, self.width, self.height
            )));
        }
        let payload = &frame.data;
        if payload.len() < 2 || payload[0] != 0xFF || payload[1] != 0xD8 {
            return Err(RecordError::InvalidFrame(format!(
                "MJPEG payload is not a JPEG bitstream ({} bytes, missing SOI marker FF D8)",
                payload.len()
            )));
        }
        let len = u32::try_from(payload.len()).map_err(|_| {
            RecordError::InvalidFrame(format!(
                "frame payload of {} bytes exceeds u32",
                payload.len()
            ))
        })?;

        let pad = u64::from(len & 1);
        let chunk_total = u64::from(CHUNK_OVERHEAD) + u64::from(len) + pad;

        // Size check before writing anything: final file = current position +
        // this chunk + idx1 (including the new entry) and the RIFF size is
        // file length - 8.
        let pos_now = self.movi_data_start + (self.movi_bytes - 4);
        let idx1_total =
            u64::from(CHUNK_OVERHEAD) + u64::from(INDEX_ENTRY_SIZE) * (self.frames_written + 1);
        let riff_size_after = pos_now + chunk_total + idx1_total - 8;
        if riff_size_after > u64::from(u32::MAX) {
            return Err(RecordError::Unsupported(format!(
                "AVI file would exceed the 4 GiB RIFF size limit ({riff_size_after} bytes); split the recording"
            )));
        }

        let offset = u32::try_from(self.movi_bytes).map_err(|_| {
            RecordError::Unsupported("movi chunk offset exceeds the 32-bit AVI index limit".into())
        })?;

        let out = self
            .out
            .as_mut()
            .ok_or_else(|| RecordError::InvalidFrame("AVI writer already finished".into()))?;
        out.write_all(CHUNK_ID)?;
        write_u32(out, len)?;
        out.write_all(payload)?;
        if pad == 1 {
            out.write_all(&[0u8])?;
        }

        self.index.push(IndexEntry { offset, size: len });
        self.movi_bytes += chunk_total;
        self.frames_written += 1;
        self.payload_bytes += u64::from(len);
        self.max_chunk_size = self.max_chunk_size.max(len);
        Ok(())
    }

    /// Finalise the AVI: append the `idx1` index, patch all size/count fields
    /// in the header, and flush the file.
    ///
    /// After this returns (successfully or not) the writer is finished; `Drop`
    /// will not touch the file again. On error the file should be treated as
    /// incomplete.
    pub fn finish(mut self) -> Result<(), RecordError> {
        self.finalize()
    }

    /// Shared implementation of [`Self::finish`] and `Drop`. Idempotent.
    fn finalize(&mut self) -> Result<(), RecordError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let Some(mut out) = self.out.take() else {
            return Ok(());
        };

        // 1. Append 'idx1'. Index entries point at the chunk headers inside the
        //    movi LIST; offsets are relative to the 'movi' FOURCC (so the first
        //    chunk is at offset 4), matching the common AVI convention.
        let idx1_size = self
            .index
            .len()
            .checked_mul(INDEX_ENTRY_SIZE as usize)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| RecordError::Unsupported("AVI index exceeds 4 GiB".into()))?;
        out.write_all(b"idx1")?;
        write_u32(&mut out, idx1_size)?;
        for entry in &self.index {
            out.write_all(CHUNK_ID)?;
            write_u32(&mut out, AVIIF_KEYFRAME)?;
            write_u32(&mut out, entry.offset)?;
            write_u32(&mut out, entry.size)?;
        }

        // 2. Compute the final sizes from the end position.
        let end = out.stream_position()?;
        let riff_size = end
            .checked_sub(8)
            .filter(|s| *s <= u64::from(u32::MAX))
            .ok_or_else(|| {
                RecordError::Unsupported(format!(
                    "AVI file of {end} bytes exceeds the 4 GiB RIFF size limit"
                ))
            })?;
        let movi_size = u32::try_from(self.movi_bytes).map_err(|_| {
            RecordError::Unsupported("movi LIST exceeds the 4 GiB RIFF size limit".into())
        })?;
        let total = u32::try_from(self.frames_written).unwrap_or(u32::MAX);
        let suggested = self.max_chunk_size;
        let max_bytes_per_sec = if self.frames_written == 0 {
            0
        } else {
            // Average payload bytes per second at the container's integer rate,
            // rounded up so the value is an upper bound for the stream.
            let n = u128::from(self.frames_written);
            let per_sec = (u128::from(self.payload_bytes) * u128::from(self.rate)).div_ceil(n);
            per_sec.min(u128::from(u32::MAX)) as u32
        };

        // 3. Patch the placeholder fields.
        let patches = [
            (self.patch.riff_size, riff_size as u32),
            (self.patch.avih_max_bytes_per_sec, max_bytes_per_sec),
            (self.patch.avih_total_frames, total),
            (self.patch.avih_suggested_buffer, suggested),
            (self.patch.strh_length, total),
            (self.patch.strh_suggested_buffer, suggested),
            (self.patch.movi_size, movi_size),
        ];
        for (pos, value) in patches {
            out.seek(SeekFrom::Start(pos))?;
            write_u32(&mut out, value)?;
        }

        // 4. Flush everything to the OS.
        out.flush()?;
        Ok(())
    }
}

impl Drop for MjpegAviWriter {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if let Err(err) = self.finalize() {
            tracing::warn!(
                path = %self.path.display(),
                frames = self.frames_written,
                %err,
                "failed to finalise MJPEG AVI while dropping the writer; the file is likely incomplete"
            );
        }
    }
}

/// Reject zero dimensions and sizes the AVI `rcFrame` fields cannot express.
fn validate_dimensions(width: u32, height: u32) -> Result<(), RecordError> {
    if width == 0 || height == 0 {
        return Err(RecordError::InvalidFrame(format!(
            "frame dimensions must be non-zero (got {width}x{height})"
        )));
    }
    if width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
        return Err(RecordError::Unsupported(format!(
            "dimensions {width}x{height} exceed the 16-bit AVI rcFrame limit (65535)"
        )));
    }
    Ok(())
}

/// Write `RIFF 'AVI '` with the `hdrl` LIST and the start of `LIST 'movi'`.
///
/// Returns the offsets of every placeholder that [`MjpegAviWriter::finalize`]
/// must patch. On return the stream is positioned right after the `'movi'`
/// FOURCC.
fn write_headers(
    out: &mut BufWriter<File>,
    width: u32,
    height: u32,
    fps: f32,
) -> io::Result<PatchOffsets> {
    // fps is validated as finite and in (0, MAX_FPS], so these stay >= 1.
    let micros_per_frame = (1_000_000.0 / f64::from(fps)).round().max(1.0) as u32;
    let rate = fps.round().max(1.0) as u32;

    // RIFF 'AVI '
    out.write_all(b"RIFF")?;
    let riff_size = out.stream_position()?;
    write_u32(out, 0)?;
    out.write_all(b"AVI ")?;

    // LIST 'hdrl'
    write_list_start(out, b"hdrl", HDRL_SIZE)?;

    // 'avih' MainAVIHeader
    write_chunk_header(out, b"avih", AVIH_SIZE)?;
    write_u32(out, micros_per_frame)?;
    let avih_max_bytes_per_sec = out.stream_position()?;
    write_u32(out, 0)?; // dwMaxBytesPerSec (patched on finish)
    write_u32(out, 0)?; // dwPaddingGranularity
    write_u32(out, AVIF_HASINDEX)?; // dwFlags
    let avih_total_frames = out.stream_position()?;
    write_u32(out, 0)?; // dwTotalFrames (patched on finish)
    write_u32(out, 0)?; // dwInitialFrames
    write_u32(out, 1)?; // dwStreams
    let avih_suggested_buffer = out.stream_position()?;
    write_u32(out, 0)?; // dwSuggestedBufferSize (patched on finish)
    write_u32(out, width)?; // dwWidth
    write_u32(out, height)?; // dwHeight
    for _ in 0..4 {
        write_u32(out, 0)?; // dwReserved[4]
    }

    // LIST 'strl'
    write_list_start(out, b"strl", STRL_SIZE)?;

    // 'strh' AVIStreamHeader
    write_chunk_header(out, b"strh", STRH_SIZE)?;
    out.write_all(b"vids")?; // fccType
    out.write_all(b"MJPG")?; // fccHandler
    write_u32(out, 0)?; // dwFlags
    write_u16(out, 0)?; // wPriority
    write_u16(out, 0)?; // wLanguage
    write_u32(out, 0)?; // dwInitialFrames
    write_u32(out, 1)?; // dwScale
    write_u32(out, rate)?; // dwRate
    write_u32(out, 0)?; // dwStart
    let strh_length = out.stream_position()?;
    write_u32(out, 0)?; // dwLength (patched on finish)
    let strh_suggested_buffer = out.stream_position()?;
    write_u32(out, 0)?; // dwSuggestedBufferSize (patched on finish)
    write_u32(out, u32::MAX)?; // dwQuality = -1 (use default)
    write_u32(out, 0)?; // dwSampleSize
    write_u16(out, 0)?; // rcFrame.left
    write_u16(out, 0)?; // rcFrame.top
    write_u16(out, width as u16)?; // rcFrame.right (validated <= u16::MAX)
    write_u16(out, height as u16)?; // rcFrame.bottom

    // 'strf' BITMAPINFOHEADER
    write_chunk_header(out, b"strf", STRF_SIZE)?;
    write_u32(out, 40)?; // biSize
    write_u32(out, width)?; // biWidth
    write_u32(out, height)?; // biHeight, positive (bottom-up DIB convention)
    write_u16(out, 1)?; // biPlanes
    write_u16(out, 24)?; // biBitCount
    out.write_all(b"MJPG")?; // biCompression
    write_u32(out, width.saturating_mul(height).saturating_mul(3))?; // biSizeImage
    write_u32(out, 0)?; // biXPelsPerMeter
    write_u32(out, 0)?; // biYPelsPerMeter
    write_u32(out, 0)?; // biClrUsed
    write_u32(out, 0)?; // biClrImportant

    // LIST 'movi' — size placeholder is patched on finish.
    out.write_all(b"LIST")?;
    let movi_size = out.stream_position()?;
    write_u32(out, 0)?;
    out.write_all(b"movi")?;

    Ok(PatchOffsets {
        riff_size,
        avih_max_bytes_per_sec,
        avih_total_frames,
        avih_suggested_buffer,
        strh_length,
        strh_suggested_buffer,
        movi_size,
    })
}

/// Write `'LIST' <size> <list_type>`.
fn write_list_start(out: &mut impl Write, list_type: &[u8; 4], size: u32) -> io::Result<()> {
    out.write_all(b"LIST")?;
    write_u32(out, size)?;
    out.write_all(list_type)
}

/// Write a plain chunk header `'<id>' <size>` (without payload or pad).
fn write_chunk_header(out: &mut impl Write, id: &[u8; 4], size: u32) -> io::Result<()> {
    out.write_all(id)?;
    write_u32(out, size)
}

fn write_u32(out: &mut impl Write, value: u32) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

fn write_u16(out: &mut impl Write, value: u16) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use image::ImageEncoder;

    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 48;
    const FPS: f32 = 30.0;
    const COLORS: [[u8; 3]; 5] = [
        [220, 32, 32],
        [32, 180, 64],
        [40, 72, 220],
        [230, 210, 40],
        [32, 200, 200],
    ];

    /// Temp file in the OS temp dir that removes itself on drop.
    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "om-record-test-{}-{n}-{nanos}-{name}",
                std::process::id()
            ));
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// Encode a solid-colour RGB image as a baseline JPEG using `image`.
    fn encode_jpeg(width: u32, height: u32, rgb: [u8; 3], quality: u8) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
        let mut buf = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
        encoder
            .write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgb8)
            .expect("encode test JPEG");
        assert_eq!(&buf[..2], &[0xFF, 0xD8], "encoder emits a JPEG SOI marker");
        buf
    }

    fn make_frame(seq: u64, width: u32, height: u32, rgb: [u8; 3]) -> Frame {
        Frame::new(
            "test-cam",
            seq,
            seq * 33_333_333,
            width,
            height,
            PixelFormat::Mjpeg,
            encode_jpeg(width, height, rgb, 80),
        )
    }

    /// Write the 5 standard test frames to `path`, returning the frames.
    fn write_five_frames(path: &Path) -> Vec<Frame> {
        let frames: Vec<Frame> = COLORS
            .iter()
            .enumerate()
            .map(|(i, rgb)| make_frame(i as u64, WIDTH, HEIGHT, *rgb))
            .collect();
        let mut writer = MjpegAviWriter::create(path, WIDTH, HEIGHT, FPS).expect("create AVI");
        for frame in &frames {
            writer.write_frame(frame).expect("write frame");
        }
        writer.finish().expect("finish AVI");
        frames
    }

    fn u32_at(bytes: &[u8], pos: usize) -> u32 {
        u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap())
    }

    fn u16_at(bytes: &[u8], pos: usize) -> u16 {
        u16::from_le_bytes(bytes[pos..pos + 2].try_into().unwrap())
    }

    /// Find the first occurrence of a 4-byte FOURCC.
    fn find(bytes: &[u8], fcc: &[u8; 4]) -> usize {
        bytes
            .windows(4)
            .position(|w| w == fcc)
            .unwrap_or_else(|| panic!("missing FOURCC {:?}", String::from_utf8_lossy(fcc)))
    }

    /// Run an external tool; `None` means it is not installed (spawn failed).
    fn run_tool(program: &str, args: &[&str]) -> Option<std::process::Output> {
        match Command::new(program).args(args).output() {
            Ok(output) => Some(output),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                eprintln!("skipping external-tool check: '{program}' not found on PATH ({err})");
                None
            }
            Err(err) => {
                eprintln!("skipping external-tool check: could not run '{program}' ({err})");
                None
            }
        }
    }

    #[test]
    fn writes_valid_avi_with_five_jpeg_frames() {
        let tmp = TempFile::new("five-frames.avi");
        let frames: Vec<Frame> = COLORS
            .iter()
            .enumerate()
            .map(|(i, rgb)| make_frame(i as u64, WIDTH, HEIGHT, *rgb))
            .collect();
        let payloads: Vec<&[u8]> = frames.iter().map(|f| &f.data[..]).collect();
        let max_payload = payloads.iter().map(|p| p.len()).max().unwrap() as u32;

        // --- write -------------------------------------------------------
        let mut writer =
            MjpegAviWriter::create(tmp.path(), WIDTH, HEIGHT, FPS).expect("create AVI");
        assert_eq!(writer.frames_written(), 0);
        assert_eq!(writer.duration(), Duration::ZERO);
        assert_eq!(
            (writer.width(), writer.height(), writer.fps()),
            (WIDTH, HEIGHT, FPS)
        );
        for frame in &frames {
            writer.write_frame(frame).expect("write frame");
        }
        assert_eq!(writer.frames_written(), 5);
        let expected_secs = 5.0 / f64::from(FPS);
        assert!((writer.duration().as_secs_f64() - expected_secs).abs() < 1e-9);
        writer.finish().expect("finish AVI");

        // --- parse the produced bytes ------------------------------------
        let bytes = std::fs::read(tmp.path()).expect("read back AVI");

        // RIFF container header.
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
        assert_eq!(
            u32_at(&bytes, 4) as usize,
            bytes.len() - 8,
            "RIFF size covers everything after the size field"
        );

        // LIST 'hdrl' at 12, size 192 (4 + 64 avih + 8 + 116 strl).
        assert_eq!(&bytes[12..16], b"LIST");
        assert_eq!(u32_at(&bytes, 16), 192);
        assert_eq!(&bytes[20..24], b"hdrl");

        // 'avih' chunk at 24.
        assert_eq!(&bytes[24..28], b"avih");
        assert_eq!(u32_at(&bytes, 28), 56);
        let avih = 32;
        assert_eq!(
            u32_at(&bytes, avih),
            33_333,
            "microsec/frame = round(1e6 / 30)"
        );
        assert!(
            u32_at(&bytes, avih + 4) > 0,
            "max bytes/sec is patched on finish"
        );
        assert_eq!(u32_at(&bytes, avih + 8), 0, "padding granularity");
        assert_eq!(u32_at(&bytes, avih + 12), 0x10, "AVIF_HASINDEX");
        assert_eq!(u32_at(&bytes, avih + 16), 5, "total frames");
        assert_eq!(u32_at(&bytes, avih + 20), 0, "initial frames");
        assert_eq!(u32_at(&bytes, avih + 24), 1, "one stream");
        assert_eq!(
            u32_at(&bytes, avih + 28),
            max_payload,
            "suggested buffer = largest chunk"
        );
        assert_eq!(u32_at(&bytes, avih + 32), WIDTH);
        assert_eq!(u32_at(&bytes, avih + 36), HEIGHT);
        assert!(
            bytes[avih + 40..avih + 56].iter().all(|&b| b == 0),
            "reserved dwords are zero"
        );

        // LIST 'strl' at 88, size 116.
        assert_eq!(&bytes[88..92], b"LIST");
        assert_eq!(u32_at(&bytes, 92), 116);
        assert_eq!(&bytes[96..100], b"strl");

        // 'strh' chunk at 100.
        assert_eq!(&bytes[100..104], b"strh");
        assert_eq!(u32_at(&bytes, 104), 56);
        let strh = 108;
        assert_eq!(&bytes[strh..strh + 4], b"vids");
        assert_eq!(&bytes[strh + 4..strh + 8], b"MJPG");
        assert_eq!(u32_at(&bytes, strh + 8), 0, "strh flags");
        assert_eq!(u16_at(&bytes, strh + 12), 0, "wPriority");
        assert_eq!(u16_at(&bytes, strh + 14), 0, "wLanguage");
        assert_eq!(u32_at(&bytes, strh + 16), 0, "dwInitialFrames");
        assert_eq!(u32_at(&bytes, strh + 20), 1, "dwScale");
        assert_eq!(u32_at(&bytes, strh + 24), 30, "dwRate = round(fps)");
        assert_eq!(u32_at(&bytes, strh + 28), 0, "dwStart");
        assert_eq!(u32_at(&bytes, strh + 32), 5, "dwLength = frame count");
        assert_eq!(
            u32_at(&bytes, strh + 36),
            max_payload,
            "dwSuggestedBufferSize"
        );
        assert_eq!(u32_at(&bytes, strh + 40), u32::MAX, "dwQuality = -1");
        assert_eq!(u32_at(&bytes, strh + 44), 0, "dwSampleSize");
        assert_eq!(u16_at(&bytes, strh + 48), 0, "rcFrame.left");
        assert_eq!(u16_at(&bytes, strh + 50), 0, "rcFrame.top");
        assert_eq!(u16_at(&bytes, strh + 52), WIDTH as u16, "rcFrame.right");
        assert_eq!(u16_at(&bytes, strh + 54), HEIGHT as u16, "rcFrame.bottom");

        // 'strf' chunk at 164.
        assert_eq!(&bytes[164..168], b"strf");
        assert_eq!(u32_at(&bytes, 168), 40);
        assert_eq!(u32_at(&bytes, 172), 40, "biSize");
        assert_eq!(u32_at(&bytes, 176), WIDTH, "biWidth");
        assert_eq!(u32_at(&bytes, 180), HEIGHT, "biHeight (positive)");
        assert_eq!(u16_at(&bytes, 184), 1, "biPlanes");
        assert_eq!(u16_at(&bytes, 186), 24, "biBitCount");
        assert_eq!(&bytes[188..192], b"MJPG", "biCompression");
        assert_eq!(u32_at(&bytes, 192), WIDTH * HEIGHT * 3, "biSizeImage");
        assert_eq!(u32_at(&bytes, 196), 0, "biXPelsPerMeter");
        assert_eq!(u32_at(&bytes, 200), 0, "biYPelsPerMeter");
        assert_eq!(u32_at(&bytes, 204), 0, "biClrUsed");
        assert_eq!(u32_at(&bytes, 208), 0, "biClrImportant");

        // LIST 'movi' at 212.
        let movi_list = 212;
        assert_eq!(&bytes[movi_list..movi_list + 4], b"LIST");
        let movi_size = u32_at(&bytes, movi_list + 4) as usize;
        assert_eq!(&bytes[movi_list + 8..movi_list + 12], b"movi");
        let movi_fourcc = movi_list + 8;

        // 'idx1' immediately follows the movi LIST and is the last chunk.
        let idx1 = movi_list + 8 + movi_size;
        assert_eq!(&bytes[idx1..idx1 + 4], b"idx1");
        let idx1_size = u32_at(&bytes, idx1 + 4) as usize;
        assert_eq!(idx1_size, 16 * 5);
        assert_eq!(
            idx1 + 8 + idx1_size,
            bytes.len(),
            "idx1 ends the file, no trailing garbage"
        );

        // Walk the movi chunks and cross-check every idx1 entry.
        let mut pos = movi_fourcc + 4;
        let mut chunk_bytes = 0usize;
        for (i, payload) in payloads.iter().enumerate() {
            assert_eq!(&bytes[pos..pos + 4], b"00dc", "chunk {i} id");
            let len = u32_at(&bytes, pos + 4) as usize;
            assert_eq!(len, payload.len(), "chunk {i} payload length");
            assert_eq!(
                &bytes[pos + 8..pos + 8 + len],
                *payload,
                "chunk {i} is a verbatim stream copy"
            );

            let idx = idx1 + 8 + i * 16;
            assert_eq!(&bytes[idx..idx + 4], b"00dc");
            assert_eq!(u32_at(&bytes, idx + 4), 0x10, "AVIIF_KEYFRAME");
            assert_eq!(
                u32_at(&bytes, idx + 8) as usize,
                pos - movi_fourcc,
                "index offset is relative to the 'movi' FOURCC"
            );
            assert_eq!(
                u32_at(&bytes, idx + 12) as usize,
                len,
                "index length excludes padding"
            );

            let pad = len & 1;
            if pad == 1 {
                assert_eq!(bytes[pos + 8 + len], 0, "word-alignment pad byte is zero");
            }
            chunk_bytes += 8 + len + pad;
            pos += 8 + len + pad;
        }
        assert_eq!(
            u32_at(&bytes, idx1 + 8 + 8),
            4,
            "first chunk is at offset 4 from 'movi'"
        );
        assert_eq!(
            movi_size,
            4 + chunk_bytes,
            "movi LIST size = 'movi' + chunks"
        );
        assert_eq!(pos, idx1, "chunks consume the movi LIST exactly");
    }

    #[test]
    fn odd_sized_payloads_are_padded_and_indexed_correctly() {
        let tmp = TempFile::new("odd-payloads.avi");
        // Minimal payloads that pass validation (SOI marker only); odd and even.
        let odd = [0xFFu8, 0xD8, 0x00];
        let even = [0xFFu8, 0xD8, 0x00, 0x01];

        let mut writer = MjpegAviWriter::create(tmp.path(), 16, 16, 10.0).expect("create AVI");
        writer
            .write_frame(&Frame::new(
                "cam",
                0,
                0,
                16,
                16,
                PixelFormat::Mjpeg,
                odd.to_vec(),
            ))
            .expect("odd frame");
        writer
            .write_frame(&Frame::new(
                "cam",
                1,
                0,
                16,
                16,
                PixelFormat::Mjpeg,
                even.to_vec(),
            ))
            .expect("even frame");
        assert_eq!(writer.frames_written(), 2);
        writer.finish().expect("finish AVI");

        let bytes = std::fs::read(tmp.path()).expect("read back AVI");
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);

        let movi_list = find(&bytes, b"movi") - 8;
        let movi_fourcc = movi_list + 8;
        let movi_size = u32_at(&bytes, movi_list + 4) as usize;
        // Stream: 4 ('movi') + 8+3+1 + 8+4+0 = 28.
        assert_eq!(movi_size, 4 + 12 + 12);

        let first = movi_fourcc + 4;
        assert_eq!(&bytes[first..first + 4], b"00dc");
        assert_eq!(u32_at(&bytes, first + 4), 3);
        assert_eq!(&bytes[first + 8..first + 11], &odd);
        assert_eq!(bytes[first + 11], 0, "pad byte after odd payload");
        let second = first + 12;
        assert_eq!(&bytes[second..second + 4], b"00dc");
        assert_eq!(u32_at(&bytes, second + 4), 4);
        assert_eq!(&bytes[second + 8..second + 12], &even);

        // LIST 'movi' starts 8 bytes before its FOURCC and spans 8 + movi_size,
        // so 'idx1' follows at movi_fourcc + movi_size.
        let idx1 = movi_fourcc + movi_size;
        assert_eq!(&bytes[idx1..idx1 + 4], b"idx1");
        assert_eq!(u32_at(&bytes, idx1 + 4), 32);
        assert_eq!(idx1 + 8 + 32, bytes.len());
        // Entry 0: offset 4, size 3. Entry 1: offset 4 + 8 + 3 + 1 = 16, size 4.
        assert_eq!(u32_at(&bytes, idx1 + 8 + 8), 4);
        assert_eq!(u32_at(&bytes, idx1 + 8 + 12), 3);
        assert_eq!(u32_at(&bytes, idx1 + 8 + 16 + 8), 16);
        assert_eq!(u32_at(&bytes, idx1 + 8 + 16 + 12), 4);
    }

    #[test]
    fn fps_rounding_is_reflected_in_headers() {
        let tmp = TempFile::new("fps.avi");
        let mut writer = MjpegAviWriter::create(tmp.path(), 16, 16, 29.97).expect("create AVI");
        writer
            .write_frame(&Frame::new(
                "cam",
                0,
                0,
                16,
                16,
                PixelFormat::Mjpeg,
                vec![0xFF, 0xD8, 0x00],
            ))
            .expect("frame");
        writer.finish().expect("finish AVI");
        let bytes = std::fs::read(tmp.path()).expect("read back AVI");

        // avih: microsec/frame from the exact value; strh: integer rate.
        assert_eq!(u32_at(&bytes, 32), 33_367, "round(1e6 / 29.97)");
        let strh = 108;
        assert_eq!(u32_at(&bytes, strh + 20), 1, "dwScale");
        assert_eq!(u32_at(&bytes, strh + 24), 30, "dwRate = round(29.97)");
    }

    #[test]
    fn empty_clip_finalises_cleanly() {
        let tmp = TempFile::new("empty.avi");
        let writer = MjpegAviWriter::create(tmp.path(), 32, 24, 15.0).expect("create AVI");
        writer.finish().expect("finish AVI");
        let bytes = std::fs::read(tmp.path()).expect("read back AVI");

        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);
        assert_eq!(u32_at(&bytes, 32 + 16), 0, "total frames");
        assert_eq!(u32_at(&bytes, 32 + 4), 0, "max bytes/sec");
        assert_eq!(u32_at(&bytes, 108 + 32), 0, "strh length");
        // movi holds only its FOURCC (LIST size 4), followed by an empty idx1.
        let movi = find(&bytes, b"movi");
        assert_eq!(
            u32_at(&bytes, movi - 4),
            4,
            "movi LIST size = 'movi' FOURCC only"
        );
        let idx1 = movi + 4;
        assert_eq!(&bytes[idx1..idx1 + 4], b"idx1");
        assert_eq!(u32_at(&bytes, idx1 + 4), 0, "empty index");
        assert_eq!(idx1 + 8, bytes.len(), "idx1 ends the file");
    }

    #[test]
    fn rejects_invalid_frames_without_writing() {
        let tmp = TempFile::new("invalid-frames.avi");
        let mut writer =
            MjpegAviWriter::create(tmp.path(), WIDTH, HEIGHT, FPS).expect("create AVI");
        let good_payload = encode_jpeg(WIDTH, HEIGHT, [10, 20, 30], 80);

        let cases: Vec<(&str, Frame)> = vec![
            (
                "non-MJPEG pixel format",
                Frame::new(
                    "cam",
                    0,
                    0,
                    WIDTH,
                    HEIGHT,
                    PixelFormat::Rgba8,
                    vec![0u8; 64],
                ),
            ),
            (
                "NV12 pixel format",
                Frame::new("cam", 0, 0, WIDTH, HEIGHT, PixelFormat::Nv12, vec![0u8; 64]),
            ),
            (
                "empty payload",
                Frame::new("cam", 0, 0, WIDTH, HEIGHT, PixelFormat::Mjpeg, Vec::new()),
            ),
            (
                "payload without JPEG SOI",
                Frame::new(
                    "cam",
                    0,
                    0,
                    WIDTH,
                    HEIGHT,
                    PixelFormat::Mjpeg,
                    vec![0x00, 0x01, 0x02],
                ),
            ),
            (
                "one-byte payload",
                Frame::new("cam", 0, 0, WIDTH, HEIGHT, PixelFormat::Mjpeg, vec![0xFF]),
            ),
            (
                "width mismatch",
                Frame::new(
                    "cam",
                    0,
                    0,
                    WIDTH * 2,
                    HEIGHT,
                    PixelFormat::Mjpeg,
                    good_payload.clone(),
                ),
            ),
            (
                "height mismatch",
                Frame::new(
                    "cam",
                    0,
                    0,
                    WIDTH,
                    HEIGHT + 1,
                    PixelFormat::Mjpeg,
                    good_payload.clone(),
                ),
            ),
            (
                "zero frame dimensions",
                Frame::new("cam", 0, 0, 0, 0, PixelFormat::Mjpeg, good_payload.clone()),
            ),
        ];

        for (name, frame) in &cases {
            match writer.write_frame(frame) {
                Err(RecordError::InvalidFrame(_)) => {}
                other => panic!("{name}: expected InvalidFrame, got {other:?}"),
            }
            assert_eq!(writer.frames_written(), 0, "{name}: nothing was written");
            assert_eq!(writer.payload_bytes(), 0, "{name}: payload bytes unchanged");
        }

        // Nothing was appended to the file: finish produces a valid empty clip.
        writer.finish().expect("finish AVI");
        let bytes = std::fs::read(tmp.path()).expect("read back AVI");
        assert_eq!(u32_at(&bytes, 32 + 16), 0, "total frames");
        assert_eq!(
            find(&bytes, b"idx1"),
            bytes.len() - 8,
            "only an empty idx1 follows movi"
        );
    }

    #[test]
    fn create_rejects_invalid_parameters() {
        let tmp = TempFile::new("bad-params.avi");

        for (w, h) in [(0, 48), (64, 0), (0, 0)] {
            match MjpegAviWriter::create(tmp.path(), w, h, 30.0) {
                Err(RecordError::InvalidFrame(_)) => {}
                other => panic!("{w}x{h}: expected InvalidFrame, got {other:?}"),
            }
        }

        for fps in [
            0.0f32,
            -30.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e9,
        ] {
            match MjpegAviWriter::create(tmp.path(), 64, 48, fps) {
                Err(RecordError::InvalidFrame(_)) => {}
                other => panic!("fps {fps}: expected InvalidFrame, got {other:?}"),
            }
        }

        match MjpegAviWriter::create(tmp.path(), 70_000, 48, 30.0) {
            Err(RecordError::Unsupported(_)) => {}
            other => panic!("70_000 px width: expected Unsupported, got {other:?}"),
        }
        match MjpegAviWriter::create(tmp.path(), 64, 70_000, 30.0) {
            Err(RecordError::Unsupported(_)) => {}
            other => panic!("70_000 px height: expected Unsupported, got {other:?}"),
        }

        // None of the rejected calls should have created a file.
        assert!(
            !tmp.path().exists(),
            "no file is created when parameters are rejected"
        );
    }

    #[test]
    fn create_reports_io_errors() {
        // A path inside a non-existent directory fails with Io.
        let tmp = TempFile::new("io-error");
        let bad_path = tmp.path().join("missing-dir").join("clip.avi");
        match MjpegAviWriter::create(&bad_path, 64, 48, 30.0) {
            Err(RecordError::Io(_)) => {}
            other => panic!("expected Io error, got {other:?}"),
        }
    }

    #[test]
    fn drop_without_finish_finalises_the_file() {
        let tmp = TempFile::new("dropped.avi");
        let frames: Vec<Frame> = COLORS
            .iter()
            .take(2)
            .enumerate()
            .map(|(i, rgb)| make_frame(i as u64, WIDTH, HEIGHT, *rgb))
            .collect();
        {
            let mut writer =
                MjpegAviWriter::create(tmp.path(), WIDTH, HEIGHT, FPS).expect("create AVI");
            for frame in &frames {
                writer.write_frame(frame).expect("write frame");
            }
            // No finish(): Drop must finalise (index + patched sizes).
        }

        let bytes = std::fs::read(tmp.path()).expect("read back AVI");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
        assert_eq!(
            u32_at(&bytes, 4) as usize,
            bytes.len() - 8,
            "RIFF size patched"
        );
        assert_eq!(u32_at(&bytes, 32 + 16), 2, "total frames patched on drop");
        assert_eq!(u32_at(&bytes, 108 + 32), 2, "strh length patched on drop");
        let idx1 = find(&bytes, b"idx1");
        assert_eq!(u32_at(&bytes, idx1 + 4), 32, "idx1 has both entries");
        assert_eq!(idx1 + 8 + 32, bytes.len());
        assert_eq!(find(&bytes, b"movi"), 220);
        assert_eq!(
            u32_at(&bytes, 216) as usize,
            idx1 - 220,
            "movi LIST size patched on drop"
        );
    }

    #[test]
    fn external_tools_accept_the_written_avi() {
        let tmp = TempFile::new("external-tools.avi");
        write_five_frames(tmp.path());
        let path_str = tmp.path().to_str().expect("temp path is UTF-8");

        // --- ffprobe: stream parameters --------------------------------
        let Some(probe) = run_tool(
            "ffprobe",
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name,width,height,nb_frames",
                "-of",
                "default=nw=1",
                path_str,
            ],
        ) else {
            return;
        };
        let stdout = String::from_utf8_lossy(&probe.stdout);
        let stderr = String::from_utf8_lossy(&probe.stderr);
        eprintln!(
            "--- ffprobe output for {} ---\n{stdout}---",
            tmp.path().display()
        );
        assert!(
            probe.status.success(),
            "ffprobe rejected the AVI: status={} stderr={stderr}",
            probe.status
        );
        assert!(
            stderr.trim().is_empty(),
            "ffprobe reported errors: {stderr}"
        );
        let fields: HashMap<&str, &str> = stdout
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        assert_eq!(
            fields.get("codec_name").copied(),
            Some("mjpeg"),
            "stdout: {stdout}"
        );
        assert_eq!(fields.get("width").copied(), Some("64"), "stdout: {stdout}");
        assert_eq!(
            fields.get("height").copied(),
            Some("48"),
            "stdout: {stdout}"
        );
        assert_eq!(
            fields.get("nb_frames").copied(),
            Some("5"),
            "stdout: {stdout}"
        );

        // --- ffprobe: decoded frame count (reads every chunk) ----------
        if let Some(count) = run_tool(
            "ffprobe",
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_frames",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "default=nw=1:nk=1",
                path_str,
            ],
        ) {
            assert!(
                count.status.success(),
                "ffprobe -count_frames failed: {}",
                String::from_utf8_lossy(&count.stderr)
            );
            let decoded = String::from_utf8_lossy(&count.stdout).trim().to_string();
            assert_eq!(
                decoded, "5",
                "all 5 frames are discoverable through the index/movi"
            );
        }

        // --- ffmpeg: full decode of every frame to the null muxer -------
        if let Some(decode) = run_tool(
            "ffmpeg",
            &["-v", "error", "-i", path_str, "-f", "null", "-"],
        ) {
            let stderr = String::from_utf8_lossy(&decode.stderr);
            assert!(
                decode.status.success() && stderr.trim().is_empty(),
                "ffmpeg failed to decode the AVI cleanly: status={} stderr={stderr}",
                decode.status
            );
        }
    }
}
