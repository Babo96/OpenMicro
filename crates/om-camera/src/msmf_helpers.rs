//! Pure helpers for the Windows Media Foundation backend.
//!
//! Everything in this module is platform-independent so the logic can be unit
//! tested on any host (see the tests at the bottom); only [`crate::windows`] talks
//! to COM / Media Foundation / DirectShow.

#![allow(dead_code)]

/// Frame rate assumed when a media type does not report a usable one.
pub const DEFAULT_FPS: f32 = 30.0;

/// Media Foundation packs two 32-bit values into a `UINT64` media-type attribute:
/// the high 32 bits hold the first value, the low 32 bits the second.
///
/// * `MF_MT_FRAME_SIZE`: high = width, low = height.
/// * `MF_MT_FRAME_RATE` / `MF_MT_PIXEL_ASPECT_RATIO`: high = numerator, low = denominator.
pub fn unpack_pair(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
}

/// Inverse of [`unpack_pair`].
pub fn pack_pair(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

/// Decode `MF_MT_FRAME_SIZE` into `(width, height)`.
pub fn frame_size_from_packed(packed: u64) -> (u32, u32) {
    unpack_pair(packed)
}

/// Encode `(width, height)` for `MF_MT_FRAME_SIZE`.
pub fn frame_size_to_packed(width: u32, height: u32) -> u64 {
    pack_pair(width, height)
}

/// Decode `MF_MT_FRAME_RATE` into frames per second. Returns `None` when the
/// numerator or denominator is zero or the value is not a finite positive rate.
pub fn fps_from_packed(packed: u64) -> Option<f32> {
    let (numerator, denominator) = unpack_pair(packed);
    if numerator == 0 || denominator == 0 {
        return None;
    }
    let fps = f64::from(numerator) / f64::from(denominator);
    if fps.is_finite() && fps > 0.0 && fps <= f64::from(f32::MAX) {
        Some(fps as f32)
    } else {
        None
    }
}

/// Convert a requested frame rate to the `(numerator, denominator)` pair stored
/// in `MF_MT_FRAME_RATE`. Non-finite or non-positive rates fall back to
/// [`DEFAULT_FPS`]. Integral rates become `n/1`; fractional rates are scaled by
/// 1000 and reduced (e.g. `29.97` → `2997/100`).
pub fn frame_rate_from_fps(fps: f32) -> (u32, u32) {
    let fps = if fps.is_finite() && fps > 0.0 {
        fps.clamp(1.0, 1000.0)
    } else {
        DEFAULT_FPS
    };
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.01 {
        return (rounded as u32, 1);
    }
    let numerator = (fps * 1000.0).round() as u32;
    let denominator = 1000u32;
    let divisor = gcd(numerator, denominator).max(1);
    (numerator / divisor, denominator / divisor)
}

/// Encode a frame rate for `MF_MT_FRAME_RATE`.
pub fn frame_rate_to_packed(fps: f32) -> u64 {
    let (numerator, denominator) = frame_rate_from_fps(fps);
    pack_pair(numerator, denominator)
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Tightly packed NV12 size in bytes for even `width`/`height`.
pub fn nv12_size(width: u32, height: u32) -> usize {
    let w = width as usize;
    let h = height as usize;
    w.saturating_mul(h).saturating_mul(3) / 2
}

/// Row pitch (in bytes) to use for an NV12 buffer described by
/// `MF_MT_DEFAULT_STRIDE`. Positive strides are top-down, negative strides are
/// bottom-up; anything unusable falls back to the tightly packed width.
pub fn nv12_pitch(width: u32, stride_attr: i32) -> usize {
    let w = width as usize;
    let stride = (stride_attr as i64).unsigned_abs() as usize;
    if w > 0 && stride >= w {
        stride
    } else {
        w
    }
}

/// Re-pack NV12 from a buffer with row stride `pitch` (bytes) into tightly
/// packed NV12. Expects `height + height / 2` rows of `width` useful bytes each,
/// where the chroma plane directly follows the luma plane in memory (the normal
/// layout of Media Foundation NV12 buffers).
///
/// Returns `None` for zero/odd dimensions, `pitch < width`, or when `src` is too
/// small to hold the described rows.
pub fn pack_nv12(src: &[u8], width: u32, height: u32, pitch: usize) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || h % 2 != 0 || pitch < w {
        return None;
    }
    let total_rows = h + h / 2;
    let end = (total_rows - 1)
        .checked_mul(pitch)?
        .checked_add(w)?;
    if end > src.len() {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 3 / 2);
    for row in 0..total_rows {
        let start = row * pitch;
        out.extend_from_slice(&src[start..start + w]);
    }
    Some(out)
}

/// Reduce a Media Foundation video-capture symbolic link or a DirectShow device
/// moniker display name to the device-instance portion so that the two can be
/// compared even though they carry different trailing interface-class GUIDs.
///
/// ```text
/// @device:pnp:\\?\usb#vid_0ac8&pid_3420&mi_00#6&1a2b#{65e8773d-...}\global
/// \\?\usb#vid_0ac8&pid_3420&mi_00#6&1a2b#{e5323777-...}\global
///   -> \\?\usb#vid_0ac8&pid_3420&mi_00#6&1a2b
/// ```
pub fn device_instance_key(raw: &str) -> String {
    let lowered = raw.trim().to_ascii_lowercase();
    let without_prefix = lowered.strip_prefix("@device:pnp:").unwrap_or(&lowered);
    let without_guid = match without_prefix.find('{') {
        Some(index) => &without_prefix[..index],
        None => without_prefix,
    };
    without_guid
        .trim_end_matches(['#', '\\'])
        .to_string()
}

/// True when a Media Foundation symbolic link and a DirectShow moniker display
/// name refer to the same device instance path.
pub fn device_paths_match(symbolic_link: &str, display_name: &str) -> bool {
    let a = device_instance_key(symbolic_link);
    let b = device_instance_key(display_name);
    !a.is_empty() && a == b
}

/// Lenient friendly-name comparison used as a fallback when device paths do
/// not line up (trimmed, case-insensitive).
pub fn friendly_names_match(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    !a.is_empty() && a.to_lowercase() == b.to_lowercase()
}

/// Convert a UTF-16 buffer (as filled by `IMFAttributes::GetString`) to a
/// `String`, stopping at the first NUL code unit.
pub fn utf16_to_string(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_roundtrip_and_known_layout() {
        // 1920x1080: high 32 bits = width, low 32 bits = height.
        let packed = frame_size_to_packed(1920, 1080);
        assert_eq!(packed, (1920u64 << 32) | 1080);
        assert_eq!(frame_size_from_packed(packed), (1920, 1080));
        assert_eq!(unpack_pair(pack_pair(0xDEAD_BEEF, 0x0BAD_F00D)), (0xDEAD_BEEF, 0x0BAD_F00D));
    }

    #[test]
    fn fps_decoding() {
        // 30000/1001 (29.97) and 30/1.
        let ntsc = pack_pair(30_000, 1001);
        let fps = fps_from_packed(ntsc).unwrap();
        assert!((fps - 29.970).abs() < 0.01, "fps = {fps}");
        assert_eq!(fps_from_packed(pack_pair(30, 1)), Some(30.0));
        assert_eq!(fps_from_packed(pack_pair(15, 1)), Some(15.0));
        // Invalid ratios are rejected rather than producing inf/NaN.
        assert_eq!(fps_from_packed(pack_pair(0, 1)), None);
        assert_eq!(fps_from_packed(pack_pair(30, 0)), None);
        assert_eq!(fps_from_packed(pack_pair(0, 0)), None);
    }

    #[test]
    fn fps_encoding() {
        assert_eq!(frame_rate_from_fps(30.0), (30, 1));
        assert_eq!(frame_rate_from_fps(15.0), (15, 1));
        assert_eq!(frame_rate_from_fps(29.97), (2997, 100));
        // Garbage input falls back to the default rate.
        assert_eq!(frame_rate_from_fps(0.0), (30, 1));
        assert_eq!(frame_rate_from_fps(-5.0), (30, 1));
        assert_eq!(frame_rate_from_fps(f32::NAN), (30, 1));
        assert_eq!(frame_rate_from_fps(f32::INFINITY), (30, 1));
        // Round-trips through the packed attribute representation.
        let packed = frame_rate_to_packed(30.0);
        assert_eq!(packed, pack_pair(30, 1));
        assert_eq!(fps_from_packed(packed), Some(30.0));
    }

    #[test]
    fn nv12_sizes() {
        assert_eq!(nv12_size(640, 480), 640 * 480 * 3 / 2);
        assert_eq!(nv12_size(1920, 1080), 1920 * 1080 + 1920 * 540);
        assert_eq!(nv12_size(0, 0), 0);
        assert_eq!(nv12_size(3840, 2160), 3840 * 2160 * 3 / 2);
    }

    #[test]
    fn nv12_pitch_selection() {
        assert_eq!(nv12_pitch(1920, 1920), 1920);
        assert_eq!(nv12_pitch(1920, 2048), 2048);
        assert_eq!(nv12_pitch(1920, -2048), 2048);
        // Too-small or missing stride falls back to tightly packed rows.
        assert_eq!(nv12_pitch(1920, 1024), 1920);
        assert_eq!(nv12_pitch(1920, 0), 1920);
    }

    #[test]
    fn pack_nv12_tight_is_identity() {
        let (w, h) = (4u32, 2u32);
        // Y row 0 = [1,2,3,4], Y row 1 = [5,6,7,8], UV row = [9,10,11,12].
        let src = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let out = pack_nv12(&src, w, h, w as usize).unwrap();
        assert_eq!(out, src);
        assert_eq!(out.len(), nv12_size(w, h));
    }

    #[test]
    fn pack_nv12_strips_row_padding() {
        let (w, h, pitch) = (4u32, 4u32, 8usize);
        // 6 rows (4 luma + 2 chroma) each padded from 4 to 8 bytes.
        let mut src = Vec::new();
        for row in 0..6u8 {
            let base = row * 10;
            src.extend_from_slice(&[base, base + 1, base + 2, base + 3, 0xAA, 0xAA, 0xAA, 0xAA]);
        }
        // The final row need not carry padding.
        src.truncate(5 * pitch + w as usize);
        let out = pack_nv12(&src, w, h, pitch).unwrap();
        assert_eq!(out.len(), nv12_size(w, h));
        assert_eq!(
            out,
            vec![
                0, 1, 2, 3, // Y row 0
                10, 11, 12, 13, // Y row 1
                20, 21, 22, 23, // Y row 2
                30, 31, 32, 33, // Y row 3
                40, 41, 42, 43, // UV row 0
                50, 51, 52, 53, // UV row 1
            ]
        );
    }

    #[test]
    fn pack_nv12_rejects_bad_inputs() {
        let data = vec![0u8; 64];
        // Odd height is not valid NV12.
        assert!(pack_nv12(&data, 4, 3, 4).is_none());
        // Zero dimensions.
        assert!(pack_nv12(&data, 0, 2, 0).is_none());
        assert!(pack_nv12(&data, 4, 0, 4).is_none());
        // Pitch smaller than the row width.
        assert!(pack_nv12(&data, 8, 2, 4).is_none());
        // Buffer too small for the described rows: pitch 8 means the last of the
        // 3 rows starts at byte 16 and needs 4 more bytes, so 20 bytes are required.
        assert!(pack_nv12(&data[..19], 4, 2, 8).is_none());
        // Exactly large enough succeeds.
        let ok = pack_nv12(&data[..20], 4, 2, 8).unwrap();
        assert_eq!(ok.len(), nv12_size(4, 2));
    }

    #[test]
    fn device_path_matching() {
        let mf = r"\\?\usb#vid_0ac8&pid_3420&mi_00#6&1a2b3c4d&0&0000#{e5323777-f976-4f5b-9b55-b94699c46e44}\global";
        let dshow = r"@device:pnp:\\?\usb#vid_0ac8&pid_3420&mi_00#6&1a2b3c4d&0&0000#{65e8773d-8f56-11d0-a3b9-00a0c9223196}\global";
        assert_eq!(
            device_instance_key(mf),
            r"\\?\usb#vid_0ac8&pid_3420&mi_00#6&1a2b3c4d&0&0000"
        );
        assert!(device_paths_match(mf, dshow));
        // Case-insensitive.
        assert!(device_paths_match(&mf.to_ascii_uppercase(), dshow));

        let other_instance =
            r"@device:pnp:\\?\usb#vid_0ac8&pid_3420&mi_00#7&ffff&0&0000#{65e8773d-8f56-11d0-a3b9-00a0c9223196}\global";
        assert!(!device_paths_match(mf, other_instance));
        let other_device = r"\\?\usb#vid_046d&pid_0825&mi_00#6&1a2b3c4d&0&0000#{e5323777-f976-4f5b-9b55-b94699c46e44}\global";
        assert!(!device_paths_match(mf, other_device));
        // Nothing in common / empty input never matches.
        assert!(!device_paths_match("", ""));
        assert!(!device_paths_match(mf, ""));
        assert!(!device_paths_match("@device:pnp:", "@device:pnp:"));
    }

    #[test]
    fn friendly_name_matching() {
        assert!(friendly_names_match("USB Camera", " usb camera "));
        assert!(!friendly_names_match("USB Camera", "USB Camera 2"));
        assert!(!friendly_names_match("", ""));
        assert!(!friendly_names_match("  ", ""));
    }

    #[test]
    fn utf16_decoding() {
        let units: Vec<u16> = "Caméra 1\0garbage".encode_utf16().collect();
        assert_eq!(utf16_to_string(&units), "Caméra 1");
        assert_eq!(utf16_to_string(&[0, 65, 66]), "");
        assert_eq!(utf16_to_string(&[0x43, 0x61, 0x6D]), "Cam");
    }
}
