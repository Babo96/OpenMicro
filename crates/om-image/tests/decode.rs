use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use om_core::{Frame, PixelFormat};
use om_image::{decode_frame, yuv_to_rgb, DecodedImage, ImageError};

fn frame(w: u32, h: u32, format: PixelFormat, data: Vec<u8>) -> Frame {
    Frame::new("cam0", 1, 0, w, h, format, data)
}

fn encode_jpeg(w: u32, h: u32, rgb: &[u8], quality: u8) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode(rgb, w, h, ExtendedColorType::Rgb8)
        .expect("jpeg encode");
    buf
}

#[test]
fn rgba8_is_copied_verbatim() {
    let data = vec![10, 20, 30, 255, 40, 50, 60, 128];
    let img = decode_frame(&frame(2, 1, PixelFormat::Rgba8, data.clone())).unwrap();
    assert_eq!((img.width, img.height), (2, 1));
    assert_eq!(img.rgba, data);
    assert_eq!(img.pixel(0, 0), Some([10, 20, 30, 255]));
    assert_eq!(img.pixel(1, 0), Some([40, 50, 60, 128]));
    assert_eq!(img.pixel(2, 0), None);
    assert_eq!(img.pixel(0, 1), None);
}

#[test]
fn bgr24_is_swapped_to_rgba() {
    let data = vec![30, 20, 10, 60, 50, 40];
    let img = decode_frame(&frame(2, 1, PixelFormat::Bgr24, data)).unwrap();
    assert_eq!(img.rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);
}

#[test]
fn invalid_buffer_sizes_are_reported() {
    // RGBA8: one byte short.
    let err = decode_frame(&frame(2, 1, PixelFormat::Rgba8, vec![0; 7])).unwrap_err();
    assert_eq!(
        err,
        ImageError::InvalidBuffer {
            expected: 8,
            actual: 7
        }
    );
    // BGR24: too long.
    let err = decode_frame(&frame(1, 1, PixelFormat::Bgr24, vec![0; 4])).unwrap_err();
    assert_eq!(
        err,
        ImageError::InvalidBuffer {
            expected: 3,
            actual: 4
        }
    );
    // NV12: 2x2 needs 4 + 2 = 6 bytes.
    let err = decode_frame(&frame(2, 2, PixelFormat::Nv12, vec![0; 5])).unwrap_err();
    assert_eq!(
        err,
        ImageError::InvalidBuffer {
            expected: 6,
            actual: 5
        }
    );
    // YUY2: 2x1 needs 4 bytes.
    let err = decode_frame(&frame(2, 1, PixelFormat::Yuy2, vec![0; 3])).unwrap_err();
    assert_eq!(
        err,
        ImageError::InvalidBuffer {
            expected: 4,
            actual: 3
        }
    );
}

#[test]
fn zero_dimensions_are_rejected() {
    let err = decode_frame(&frame(0, 4, PixelFormat::Rgba8, Vec::new())).unwrap_err();
    assert!(matches!(err, ImageError::InvalidDimensions { .. }));
    let err = decode_frame(&frame(4, 0, PixelFormat::Bgr24, Vec::new())).unwrap_err();
    assert!(matches!(err, ImageError::InvalidDimensions { .. }));
}

#[test]
fn decoded_image_helpers_validate_and_bound_check() {
    assert!(DecodedImage::new(2, 2, vec![0; 16]).is_ok());
    assert_eq!(
        DecodedImage::new(2, 2, vec![0; 15]).unwrap_err(),
        ImageError::InvalidBuffer {
            expected: 16,
            actual: 15
        }
    );
    let mut img = DecodedImage::filled(2, 2, [1, 2, 3, 4]).unwrap();
    assert_eq!(img.rgba.len(), 16);
    assert_eq!(img.pixel_count(), 4);
    assert_eq!(img.pixel(1, 1), Some([1, 2, 3, 4]));
    assert!(img.set_pixel(1, 1, [9, 8, 7, 6]));
    assert_eq!(img.pixel(1, 1), Some([9, 8, 7, 6]));
    assert!(!img.set_pixel(2, 0, [0; 4]));
    assert_eq!(img.row(0).unwrap().len(), 8);
    assert!(img.row(2).is_none());
}

#[test]
fn yuv_to_rgb_known_limited_range_values() {
    assert_eq!(yuv_to_rgb(16, 128, 128), [0, 0, 0]);
    assert_eq!(yuv_to_rgb(235, 128, 128), [255, 255, 255]);
    let red = yuv_to_rgb(81, 90, 240);
    assert!(red[0] >= 250, "red={red:?}");
    assert!(red[1] <= 3, "red={red:?}");
    assert!(red[2] <= 3, "red={red:?}");
    // Below-range Y clamps to black rather than wrapping.
    assert_eq!(yuv_to_rgb(0, 128, 128), [0, 0, 0]);
}

#[test]
fn nv12_decodes_black_and_white_2x2() {
    // Y plane: all black, then chroma U=128 V=128.
    let black = vec![16, 16, 16, 16, 128, 128];
    let img = decode_frame(&frame(2, 2, PixelFormat::Nv12, black)).unwrap();
    assert_eq!(img.rgba, vec![0, 0, 0, 255].repeat(4));

    let white = vec![235, 235, 235, 235, 128, 128];
    let img = decode_frame(&frame(2, 2, PixelFormat::Nv12, white)).unwrap();
    assert_eq!(img.rgba, vec![255, 255, 255, 255].repeat(4));
}

#[test]
fn nv12_decodes_coloured_chroma_plane() {
    // 2x2, Y=81, U=90, V=240 -> near pure red.
    let data = vec![81, 81, 81, 81, 90, 240];
    let img = decode_frame(&frame(2, 2, PixelFormat::Nv12, data)).unwrap();
    for px in img.rgba.chunks_exact(4) {
        assert_eq!(px[3], 255);
        assert!(px[0] >= 250, "px={px:?}");
        assert!(px[1] <= 3, "px={px:?}");
        assert!(px[2] <= 3, "px={px:?}");
    }
}

#[test]
fn nv12_odd_dimensions_use_ceil_chroma_plane() {
    // 3x3: Y 9 bytes, chroma 2x2 * 2 = 8 bytes -> 17 bytes required.
    let mut data = vec![16u8; 9];
    data.extend_from_slice(&[128, 128, 128, 128, 128, 128, 128, 128]);
    let img = decode_frame(&frame(3, 3, PixelFormat::Nv12, data)).unwrap();
    assert_eq!((img.width, img.height), (3, 3));
    assert_eq!(img.rgba.len(), 9 * 4);
    assert_eq!(&img.rgba[..4], &[0, 0, 0, 255]);
}

#[test]
fn yuy2_decodes_packed_pairs() {
    // Row 0: black pair, row 1: white pair (Y=235, U=V=128).
    let data = vec![
        16, 128, 16, 128, // black, black
        235, 128, 235, 128, // white, white
    ];
    let img = decode_frame(&frame(2, 2, PixelFormat::Yuy2, data)).unwrap();
    assert_eq!(
        img.rgba,
        vec![
            0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255
        ]
    );
}

#[test]
fn yuy2_odd_width_skips_padding_pixel() {
    // width=3, height=1: 2 pairs per row = 8 bytes; second Y of pair 2 is padding.
    let data = vec![16, 128, 16, 128, 235, 128, 0, 128];
    let img = decode_frame(&frame(3, 1, PixelFormat::Yuy2, data)).unwrap();
    assert_eq!(img.rgba.len(), 3 * 4);
    assert_eq!(&img.rgba[0..4], &[0, 0, 0, 255]);
    assert_eq!(&img.rgba[4..8], &[0, 0, 0, 255]);
    assert_eq!(&img.rgba[8..12], &[255, 255, 255, 255]);
}

#[test]
fn mjpeg_roundtrip_within_jpeg_tolerance() {
    let (w, h) = (32u32, 32u32);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let color = match (x < w / 2, y < h / 2) {
                (true, true) => [200u8, 30, 40],
                (false, true) => [30, 180, 60],
                (true, false) => [40, 60, 220],
                (false, false) => [230, 220, 200],
            };
            rgb.extend_from_slice(&color);
        }
    }
    let jpeg = encode_jpeg(w, h, &rgb, 95);
    let img = decode_frame(&frame(w, h, PixelFormat::Mjpeg, jpeg)).unwrap();
    assert_eq!((img.width, img.height), (32, 32));
    assert_eq!(img.rgba.len(), 32 * 32 * 4);

    // Compare against the source RGB with tolerance for JPEG artefacts.
    let mut abs_sum = 0u64;
    let mut max_diff = 0u64;
    for (i, px) in img.rgba.chunks_exact(4).enumerate() {
        assert_eq!(px[3], 255);
        for c in 0..3 {
            let d = (i32::from(px[c]) - i32::from(rgb[i * 3 + c])).unsigned_abs() as u64;
            abs_sum += d;
            max_diff = max_diff.max(d);
        }
    }
    let samples = (32 * 32 * 3) as u64;
    assert!(abs_sum / samples < 10, "mean abs diff {}", abs_sum / samples);
    assert!(max_diff <= 48, "max diff {max_diff}");

    // Quadrant centre pixels should be close to the source colours.
    let center = img.pixel(8, 8).unwrap();
    assert!((i32::from(center[0]) - 200).abs() < 25, "{center:?}");
    assert!((i32::from(center[1]) - 30).abs() < 25, "{center:?}");
    assert!((i32::from(center[2]) - 40).abs() < 25, "{center:?}");
}

#[test]
fn mjpeg_uses_decoder_dimensions_when_frame_dims_are_zero() {
    let rgb = vec![128u8; 16 * 16 * 3];
    let jpeg = encode_jpeg(16, 16, &rgb, 90);
    let img = decode_frame(&frame(0, 0, PixelFormat::Mjpeg, jpeg)).unwrap();
    assert_eq!((img.width, img.height), (16, 16));
    assert_eq!(img.rgba.len(), 16 * 16 * 4);
}

#[test]
fn mjpeg_dimension_mismatch_is_rejected() {
    let rgb = vec![128u8; 16 * 16 * 3];
    let jpeg = encode_jpeg(16, 16, &rgb, 90);
    let err = decode_frame(&frame(32, 32, PixelFormat::Mjpeg, jpeg)).unwrap_err();
    assert_eq!(
        err,
        ImageError::DimensionMismatch {
            frame_w: 32,
            frame_h: 32,
            decoded_w: 16,
            decoded_h: 16
        }
    );
}

#[test]
fn mjpeg_garbage_is_a_jpeg_error() {
    let err = decode_frame(&frame(4, 4, PixelFormat::Mjpeg, vec![0xFF; 32])).unwrap_err();
    assert!(matches!(err, ImageError::Jpeg(_)), "{err:?}");
}
