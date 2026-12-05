//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Bounded PNG (`IHDR`/`pHYs`) and JPEG (`JFIF`/`SOF`) metadata parsing.
//!
//! Replaces the Python header parser in `narwhal3d/picture.py`. Only headers
//! and metadata chunks/segments within `MAX_INPUT` bytes are inspected; pixel
//! payloads are never decoded.

use crate::{checked_slice, checked_slice_mut};

/// Maximum header bytes inspected (1 MiB, matching `narwhal3d/picture.py`).
pub const MAX_INPUT: usize = 1 << 20;

/// Default density assumed when no valid physical density is declared.
pub const DEFAULT_DPI: f64 = 72.0;

pub const FORMAT_UNKNOWN: u32 = 0;
pub const FORMAT_PNG: u32 = 1;
pub const FORMAT_JPEG: u32 = 2;
pub const FORMAT_GIF: u32 = 3;
pub const FORMAT_BMP: u32 = 4;
pub const FORMAT_TIFF: u32 = 5;
pub const FORMAT_WEBP: u32 = 6;

pub const STATUS_OK: i32 = 0;
pub const STATUS_ERR_ABI: i32 = -1;
pub const STATUS_ERR_INVALID_PNG: i32 = 1;
pub const STATUS_ERR_INVALID_JPEG: i32 = 2;
pub const STATUS_UNSUPPORTED_UNKNOWN: i32 = 10;
pub const STATUS_UNSUPPORTED_GIF: i32 = 11;
pub const STATUS_UNSUPPORTED_BMP: i32 = 12;
pub const STATUS_UNSUPPORTED_TIFF: i32 = 13;
pub const STATUS_UNSUPPORTED_WEBP: i32 = 14;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SOI: &[u8; 2] = b"\xff\xd8";
const METERS_TO_INCHES: f64 = 0.0254;
const CM_TO_INCHES: f64 = 2.54;

/// C ABI output record for parsed PNG/JPEG header metadata.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PictureInfo {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub dpi_declared: u8,
    pub pad: [u8; 3],
    pub dpi_x: f64,
    pub dpi_y: f64,
}

impl PictureInfo {
    fn new(format: u32, width: u32, height: u32, dpi: Option<(f64, f64)>) -> Self {
        match dpi {
            Some((dpi_x, dpi_y)) => Self {
                format,
                width,
                height,
                dpi_declared: 1,
                pad: [0; 3],
                dpi_x,
                dpi_y,
            },
            None => Self {
                format,
                width,
                height,
                dpi_declared: 0,
                pad: [0; 3],
                dpi_x: DEFAULT_DPI,
                dpi_y: DEFAULT_DPI,
            },
        }
    }
}

/// Sniff image format from leading magic bytes.
pub fn sniff(head: &[u8]) -> u32 {
    if head.starts_with(PNG_MAGIC) {
        FORMAT_PNG
    } else if head.starts_with(JPEG_SOI) {
        FORMAT_JPEG
    } else if head.starts_with(b"GIF8") {
        FORMAT_GIF
    } else if head.starts_with(b"BM") {
        FORMAT_BMP
    } else if head.starts_with(b"II*\x00") || head.starts_with(b"MM\x00*") {
        FORMAT_TIFF
    } else if head.starts_with(b"RIFF") {
        FORMAT_WEBP
    } else {
        FORMAT_UNKNOWN
    }
}

fn parse_png(data: &[u8]) -> Result<PictureInfo, i32> {
    if data.len() < 33 || !data.starts_with(PNG_MAGIC) || &data[12..16] != b"IHDR" {
        return Err(STATUS_ERR_INVALID_PNG);
    }
    let ihdr_len = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
    if ihdr_len != 13 {
        return Err(STATUS_ERR_INVALID_PNG);
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    if width == 0 || height == 0 {
        return Err(STATUS_ERR_INVALID_PNG);
    }

    let mut dpi = None;
    let mut pos: usize = 8;
    while pos
        .checked_add(8)
        .is_some_and(|hdr_end| hdr_end <= data.len())
    {
        let raw_len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        if raw_len > i32::MAX as u32 {
            return Err(STATUS_ERR_INVALID_PNG);
        }
        let length = raw_len as usize;
        let ctype = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        if &ctype == b"IDAT" || &ctype == b"IEND" {
            break;
        }
        let Some(payload_end) = pos.checked_add(8).and_then(|n| n.checked_add(length)) else {
            return Err(STATUS_ERR_INVALID_PNG);
        };
        let Some(next_pos) = payload_end.checked_add(4) else {
            return Err(STATUS_ERR_INVALID_PNG);
        };
        if &ctype == b"pHYs" && length >= 9 {
            if payload_end > data.len() {
                break;
            }
            let ppx =
                u32::from_be_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]);
            let ppy = u32::from_be_bytes([
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
                data[pos + 15],
            ]);
            let unit = data[pos + 16];
            if unit == 1 && ppx > 0 && ppy > 0 {
                let dx = f64::from(ppx) * METERS_TO_INCHES;
                let dy = f64::from(ppy) * METERS_TO_INCHES;
                if dx.is_finite() && dy.is_finite() && dx > 0.0 && dy > 0.0 {
                    dpi = Some((dx, dy));
                }
            }
            break;
        }
        if next_pos > data.len() {
            break;
        }
        pos = next_pos;
    }

    Ok(PictureInfo::new(FORMAT_PNG, width, height, dpi))
}

fn parse_jpeg(data: &[u8]) -> Result<PictureInfo, i32> {
    if data.len() < 2 || !data.starts_with(JPEG_SOI) {
        return Err(STATUS_ERR_INVALID_JPEG);
    }
    let mut pos: usize = 2;
    let mut dpi = None;
    let mut size: Option<(u32, u32)> = None;

    while pos.checked_add(4).is_some_and(|n| n <= data.len()) {
        if data[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = data[pos + 1];
        if marker == 0xFF {
            pos += 1;
            continue;
        }
        if marker == 0x00 || marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            pos += 2;
            continue;
        }
        if marker == 0xD9 {
            break;
        }
        let length = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
        if length < 2 {
            return Err(STATUS_ERR_INVALID_JPEG);
        }
        let Some(seg_end) = pos.checked_add(2).and_then(|n| n.checked_add(length)) else {
            return Err(STATUS_ERR_INVALID_JPEG);
        };
        if seg_end > data.len() {
            break;
        }
        let seg = &data[pos + 4..seg_end];
        if marker == 0xE0 && seg.starts_with(b"JFIF\x00") && seg.len() >= 12 {
            let units = seg[7];
            let dx = u16::from_be_bytes([seg[8], seg[9]]);
            let dy = u16::from_be_bytes([seg[10], seg[11]]);
            if dx > 0 && dy > 0 {
                if units == 1 {
                    dpi = Some((f64::from(dx), f64::from(dy)));
                } else if units == 2 {
                    dpi = Some((f64::from(dx) * CM_TO_INCHES, f64::from(dy) * CM_TO_INCHES));
                }
            }
        } else if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            if seg.len() < 5 {
                return Err(STATUS_ERR_INVALID_JPEG);
            }
            let height = u32::from(u16::from_be_bytes([seg[1], seg[2]]));
            let width = u32::from(u16::from_be_bytes([seg[3], seg[4]]));
            if width == 0 || height == 0 {
                return Err(STATUS_ERR_INVALID_JPEG);
            }
            size = Some((width, height));
            break;
        } else if marker == 0xDA {
            break;
        }
        pos = seg_end;
    }

    let Some((width, height)) = size else {
        return Err(STATUS_ERR_INVALID_JPEG);
    };
    Ok(PictureInfo::new(FORMAT_JPEG, width, height, dpi))
}

/// Parse bounded PNG or JPEG header metadata from `data`.
pub fn parse_image_info(data: &[u8]) -> Result<PictureInfo, i32> {
    if data.len() > MAX_INPUT {
        return Err(STATUS_ERR_ABI);
    }
    match sniff(data) {
        FORMAT_PNG => parse_png(data),
        FORMAT_JPEG => parse_jpeg(data),
        FORMAT_GIF => Err(STATUS_UNSUPPORTED_GIF),
        FORMAT_BMP => Err(STATUS_UNSUPPORTED_BMP),
        FORMAT_TIFF => Err(STATUS_UNSUPPORTED_TIFF),
        FORMAT_WEBP => Err(STATUS_UNSUPPORTED_WEBP),
        _ => Err(STATUS_UNSUPPORTED_UNKNOWN),
    }
}

/// Parse bounded PNG (`IHDR`/`pHYs`) or JPEG (`JFIF`/`SOF`) header metadata.
///
/// Returns `0` (`STATUS_OK`) on success after writing `*out`. On any refusal or
/// ABI error (`-1`, `1`, `2`, `10..=14`), `*out` is left untouched.
///
/// # Safety
///
/// For non-empty spans, `input` must point to `length` readable bytes and `out`
/// must point to a writable, aligned `PictureInfo`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_picture_info(
    input: *const u8,
    length: usize,
    out: *mut PictureInfo,
) -> i32 {
    if length > MAX_INPUT {
        return STATUS_ERR_ABI;
    }
    let Some(bytes) = (unsafe { checked_slice(input, length) }) else {
        return STATUS_ERR_ABI;
    };
    let Some(out_slice) = (unsafe { checked_slice_mut(out, 1) }) else {
        return STATUS_ERR_ABI;
    };
    match parse_image_info(bytes) {
        Ok(info) => {
            out_slice[0] = info;
            STATUS_OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_chunk(ctype: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + payload.len());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(ctype);
        out.extend_from_slice(payload);
        out.extend_from_slice(&[0; 4]);
        out
    }

    fn make_png(width: u32, height: u32, phys: Option<(u32, u32, u8)>) -> Vec<u8> {
        let mut data = PNG_MAGIC.to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        data.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        if let Some((ppx, ppy, unit)) = phys {
            let mut p = Vec::with_capacity(9);
            p.extend_from_slice(&ppx.to_be_bytes());
            p.extend_from_slice(&ppy.to_be_bytes());
            p.push(unit);
            data.extend_from_slice(&png_chunk(b"pHYs", &p));
        }
        data.extend_from_slice(&png_chunk(b"IDAT", b"\x78\x9c\x03\x00\x00\x00\x00\x01"));
        data.extend_from_slice(&png_chunk(b"IEND", b""));
        data
    }

    fn jpeg_seg(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + payload.len());
        out.push(0xFF);
        out.push(marker);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn make_jpeg(width: u16, height: u16, sof_marker: u8, jfif: Option<(u8, u16, u16)>) -> Vec<u8> {
        let mut data = JPEG_SOI.to_vec();
        if let Some((units, dx, dy)) = jfif {
            let mut app0 = b"JFIF\x00\x01\x02".to_vec();
            app0.push(units);
            app0.extend_from_slice(&dx.to_be_bytes());
            app0.extend_from_slice(&dy.to_be_bytes());
            app0.extend_from_slice(&[0, 0]);
            data.extend_from_slice(&jpeg_seg(0xE0, &app0));
        }
        let mut sof = vec![8];
        sof.extend_from_slice(&height.to_be_bytes());
        sof.extend_from_slice(&width.to_be_bytes());
        sof.push(3);
        sof.extend_from_slice(&[1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        data.extend_from_slice(&jpeg_seg(sof_marker, &sof));
        data.extend_from_slice(&[0xFF, 0xD9]);
        data
    }

    #[test]
    fn png_ihdr_and_phys_parity() {
        let plain = make_png(400, 200, None);
        let info = parse_image_info(&plain).unwrap();
        assert_eq!(info.format, FORMAT_PNG);
        assert_eq!((info.width, info.height), (400, 200));
        assert_eq!(info.dpi_declared, 0);
        assert_eq!((info.dpi_x, info.dpi_y), (DEFAULT_DPI, DEFAULT_DPI));

        let dpi300 = make_png(600, 300, Some((11811, 11811, 1)));
        let info = parse_image_info(&dpi300).unwrap();
        assert_eq!(info.format, FORMAT_PNG);
        assert_eq!((info.width, info.height), (600, 300));
        assert_eq!(info.dpi_declared, 1);
        assert!((info.dpi_x - 11811.0 * 0.0254).abs() < 1e-12);
        assert!((info.dpi_y - 11811.0 * 0.0254).abs() < 1e-12);

        // unit == 0 (unspecified units) or zero ppx/ppy leaves dpi undeclared (72 dpi).
        for phys in [(11811, 11811, 0), (0, 11811, 1), (11811, 0, 1)] {
            let png = make_png(100, 50, Some(phys));
            let info = parse_image_info(&png).unwrap();
            assert_eq!(info.dpi_declared, 0);
            assert_eq!((info.dpi_x, info.dpi_y), (DEFAULT_DPI, DEFAULT_DPI));
        }

        // pHYs after IDAT is ignored (matching PNG spec ordering and Python reader).
        let mut after_idat = make_png(120, 80, None);
        let insert_at = after_idat.len() - 12;
        let phys = png_chunk(b"pHYs", &[0, 0, 0x2e, 0x23, 0, 0, 0x2e, 0x23, 1]);
        after_idat.splice(insert_at..insert_at, phys);
        let info = parse_image_info(&after_idat).unwrap();
        assert_eq!(info.dpi_declared, 0);
    }

    #[test]
    fn jpeg_jfif_and_sof_parity() {
        let plain = make_jpeg(600, 400, 0xC0, Some((0, 1, 1)));
        let info = parse_image_info(&plain).unwrap();
        assert_eq!(info.format, FORMAT_JPEG);
        assert_eq!((info.width, info.height), (600, 400));
        assert_eq!(info.dpi_declared, 0);
        assert_eq!((info.dpi_x, info.dpi_y), (DEFAULT_DPI, DEFAULT_DPI));

        let dpi300 = make_jpeg(600, 400, 0xC0, Some((1, 300, 300)));
        let info = parse_image_info(&dpi300).unwrap();
        assert_eq!(info.dpi_declared, 1);
        assert_eq!((info.dpi_x, info.dpi_y), (300.0, 300.0));

        // Progressive SOF2 + dots per cm (units == 2) + asymmetric density.
        let cm = make_jpeg(1920, 1080, 0xC2, Some((2, 100, 200)));
        let info = parse_image_info(&cm).unwrap();
        assert_eq!((info.width, info.height), (1920, 1080));
        assert_eq!(info.dpi_declared, 1);
        assert!((info.dpi_x - 254.0).abs() < 1e-12);
        assert!((info.dpi_y - 508.0).abs() < 1e-12);

        // Zero density in JFIF falls back to undeclared 72 dpi.
        let zero_dpi = make_jpeg(320, 240, 0xC0, Some((1, 0, 300)));
        let info = parse_image_info(&zero_dpi).unwrap();
        assert_eq!(info.dpi_declared, 0);
        assert_eq!((info.dpi_x, info.dpi_y), (DEFAULT_DPI, DEFAULT_DPI));

        // DHT (0xC4) before SOF0 must be skipped, not mistaken for frame header.
        let mut with_dht = JPEG_SOI.to_vec();
        with_dht.extend_from_slice(&jpeg_seg(0xC4, &[0, 0, 0, 0, 0, 0]));
        with_dht.extend_from_slice(&make_jpeg(64, 32, 0xC0, None)[2..]);
        let info = parse_image_info(&with_dht).unwrap();
        assert_eq!((info.width, info.height), (64, 32));
    }

    #[test]
    fn sniff_and_unsupported_formats() {
        assert_eq!(
            parse_image_info(b"GIF89a\x00\x00"),
            Err(STATUS_UNSUPPORTED_GIF)
        );
        assert_eq!(
            parse_image_info(b"BM\x00\x00\x00\x00"),
            Err(STATUS_UNSUPPORTED_BMP)
        );
        assert_eq!(
            parse_image_info(b"II*\x00\x08\x00\x00\x00"),
            Err(STATUS_UNSUPPORTED_TIFF)
        );
        assert_eq!(
            parse_image_info(b"MM\x00*\x00\x00\x00\x08"),
            Err(STATUS_UNSUPPORTED_TIFF)
        );
        assert_eq!(
            parse_image_info(b"RIFF\x00\x00\x00\x00WEBP"),
            Err(STATUS_UNSUPPORTED_WEBP)
        );
        assert_eq!(parse_image_info(b""), Err(STATUS_UNSUPPORTED_UNKNOWN));
        assert_eq!(
            parse_image_info(b"%PDF-1.7\n"),
            Err(STATUS_UNSUPPORTED_UNKNOWN)
        );
    }

    #[test]
    fn truncation_overflow_and_zero_dimension_cases() {
        // PNG truncations
        let full_png = make_png(400, 200, Some((11811, 11811, 1)));
        for cut in [8, 12, 16, 24, 32] {
            assert_eq!(
                parse_image_info(&full_png[..cut]),
                Err(STATUS_ERR_INVALID_PNG),
                "cut={cut}"
            );
        }
        // PNG invalid IHDR length
        let mut bad_ihdr_len = full_png.clone();
        bad_ihdr_len[11] = 12;
        assert_eq!(parse_image_info(&bad_ihdr_len), Err(STATUS_ERR_INVALID_PNG));

        // PNG zero dimensions
        for (w, h) in [(0, 200), (400, 0), (0, 0)] {
            assert_eq!(
                parse_image_info(&make_png(w, h, None)),
                Err(STATUS_ERR_INVALID_PNG)
            );
        }

        // PNG chunk length overflow (> i32::MAX / u32::MAX) must be rejected cleanly
        let mut overflow_png = make_png(100, 100, None);
        let mut bad_chunk = Vec::new();
        bad_chunk.extend_from_slice(&u32::MAX.to_be_bytes());
        bad_chunk.extend_from_slice(b"tEXt");
        bad_chunk.extend_from_slice(b"hello");
        overflow_png.splice(33..33, bad_chunk);
        assert_eq!(parse_image_info(&overflow_png), Err(STATUS_ERR_INVALID_PNG));

        // PNG truncated inside pHYs falls back safely to IHDR + default DPI without panic
        let truncated_phys = &full_png[..46];
        let info = parse_image_info(truncated_phys).unwrap();
        assert_eq!((info.width, info.height, info.dpi_declared), (400, 200, 0));

        // JPEG truncations
        let full_jpg = make_jpeg(600, 400, 0xC0, Some((1, 300, 300)));
        for cut in [2, 4, 18, 22, full_jpg.len() - 4] {
            assert_eq!(
                parse_image_info(&full_jpg[..cut]),
                Err(STATUS_ERR_INVALID_JPEG),
                "jpg cut={cut}"
            );
        }

        // JPEG segment length < 2 or overflow past buffer
        let bad_seg_len = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01, 0x00, 0x00];
        assert_eq!(parse_image_info(&bad_seg_len), Err(STATUS_ERR_INVALID_JPEG));
        let short_sof = [0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x04, 0x08, 0x01];
        assert_eq!(parse_image_info(&short_sof), Err(STATUS_ERR_INVALID_JPEG));

        // JPEG zero dimensions
        for (w, h) in [(0, 400), (600, 0), (0, 0)] {
            assert_eq!(
                parse_image_info(&make_jpeg(w, h, 0xC0, None)),
                Err(STATUS_ERR_INVALID_JPEG)
            );
        }

        // JPEG SOS before any SOF
        let sos_first = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x04, 0x00, 0x00];
        assert_eq!(parse_image_info(&sos_first), Err(STATUS_ERR_INVALID_JPEG));
    }

    #[test]
    fn ffi_contract_and_untouched_outputs_on_refusal() {
        let sentinel = PictureInfo {
            format: 99,
            width: 123,
            height: 456,
            dpi_declared: 7,
            pad: [1, 2, 3],
            dpi_x: -9.0,
            dpi_y: -9.0,
        };

        let png = make_png(800, 600, Some((3937, 3937, 1)));
        let mut out = sentinel;
        let rc = unsafe { narwhal_pure_core_picture_info(png.as_ptr(), png.len(), &mut out) };
        assert_eq!(rc, STATUS_OK);
        assert_eq!(out.format, FORMAT_PNG);
        assert_eq!((out.width, out.height), (800, 600));
        assert_eq!(out.dpi_declared, 1);
        assert_eq!(out.pad, [0, 0, 0]);
        assert!((out.dpi_x - 3937.0 * 0.0254).abs() < 1e-12);

        // Refusals and ABI errors never overwrite `out`.
        for (ptr, len, expected) in [
            (std::ptr::null(), 1usize, STATUS_ERR_ABI),
            (png.as_ptr(), MAX_INPUT + 1, STATUS_ERR_ABI),
            (std::ptr::null(), 0usize, STATUS_UNSUPPORTED_UNKNOWN),
            (b"GIF89a".as_ptr(), 6usize, STATUS_UNSUPPORTED_GIF),
            (PNG_MAGIC.as_ptr(), PNG_MAGIC.len(), STATUS_ERR_INVALID_PNG),
            (JPEG_SOI.as_ptr(), JPEG_SOI.len(), STATUS_ERR_INVALID_JPEG),
        ] {
            let mut untouched = sentinel;
            let rc = unsafe { narwhal_pure_core_picture_info(ptr, len, &mut untouched) };
            assert_eq!(rc, expected);
            assert_eq!(untouched, sentinel);
        }

        // Null output pointer refused cleanly.
        let rc = unsafe {
            narwhal_pure_core_picture_info(png.as_ptr(), png.len(), std::ptr::null_mut())
        };
        assert_eq!(rc, STATUS_ERR_ABI);
    }
}
