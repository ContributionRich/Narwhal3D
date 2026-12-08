// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal bounded PNG reader/writer for preview images (8-bit, non-interlaced).
//!
//! Reading accepts the forms a viewport capture produces (grey, grey+alpha, RGB, RGBA,
//! 8 bits per channel); anything else is refused by name rather than guessed at.

use crate::zlib::{self, crc32, crc32_update};

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
/// OURS: a preview source larger than this is refused, not resampled.
pub const MAX_SIDE: u32 = 8192;
const MAX_CHUNK: usize = 64 * 1024 * 1024;

/// Straight (non-premultiplied) 8-bit RGBA pixels, rows top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Rgba {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or("image dimensions overflow")?;
        if width == 0 || height == 0 || pixels.len() != expected {
            return Err("image pixel buffer does not match its dimensions".into());
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

fn chunk(output: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    output.extend_from_slice(&(data.len() as u32).to_be_bytes());
    output.extend_from_slice(kind);
    output.extend_from_slice(data);
    output.extend_from_slice(&crc32_update(crc32(kind), data).to_be_bytes());
}

/// Encode RGBA pixels as a PNG (Sub filter on every row, one IDAT).
pub fn encode(image: &Rgba) -> Vec<u8> {
    let stride = image.width as usize * 4;
    let mut filtered = Vec::with_capacity((stride + 1) * image.height as usize);
    for row in image.pixels.chunks_exact(stride) {
        filtered.push(1);
        for (index, byte) in row.iter().enumerate() {
            let left = if index >= 4 { row[index - 4] } else { 0 };
            filtered.push(byte.wrapping_sub(left));
        }
    }
    let mut output = SIGNATURE.to_vec();
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&image.width.to_be_bytes());
    header.extend_from_slice(&image.height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut output, b"IHDR", &header);
    chunk(&mut output, b"IDAT", &zlib::compress(&filtered));
    chunk(&mut output, b"IEND", &[]);
    output
}

fn paeth(left: u8, up: u8, upper_left: u8) -> u8 {
    let estimate = i16::from(left) + i16::from(up) - i16::from(upper_left);
    let (a, b, c) = (
        (estimate - i16::from(left)).abs(),
        (estimate - i16::from(up)).abs(),
        (estimate - i16::from(upper_left)).abs(),
    );
    if a <= b && a <= c {
        left
    } else if b <= c {
        up
    } else {
        upper_left
    }
}

/// Decode a PNG into RGBA, refusing malformed, unsupported or oversized input.
pub fn decode(bytes: &[u8]) -> Result<Rgba, String> {
    if bytes.len() < SIGNATURE.len() || bytes[..8] != SIGNATURE {
        return Err("not a PNG image".into());
    }
    let mut position = 8;
    let mut header: Option<(u32, u32, u8)> = None;
    let mut compressed = Vec::new();
    loop {
        let fixed = bytes
            .get(position..position + 8)
            .ok_or("PNG ends before IEND")?;
        let length = u32::from_be_bytes([fixed[0], fixed[1], fixed[2], fixed[3]]) as usize;
        let kind: [u8; 4] = [fixed[4], fixed[5], fixed[6], fixed[7]];
        if length > MAX_CHUNK {
            return Err("PNG chunk is too large".into());
        }
        let data = bytes
            .get(position + 8..position + 8 + length)
            .ok_or("PNG chunk is truncated")?;
        let stored = bytes
            .get(position + 8 + length..position + 12 + length)
            .ok_or("PNG chunk has no CRC")?;
        if crc32_update(crc32(&kind), data).to_be_bytes() != stored {
            return Err("PNG chunk CRC mismatch".into());
        }
        position += 12 + length;
        match &kind {
            b"IHDR" => {
                if header.is_some() || data.len() != 13 {
                    return Err("PNG has an invalid IHDR".into());
                }
                let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let (depth, color, compression, filter, interlace) =
                    (data[8], data[9], data[10], data[11], data[12]);
                if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
                    return Err(format!(
                        "PNG size {width}x{height} is outside 1..={MAX_SIDE}"
                    ));
                }
                if depth != 8 || !matches!(color, 0 | 2 | 4 | 6) {
                    return Err(format!(
                        "PNG bit depth {depth} / colour type {color} is not supported"
                    ));
                }
                if compression != 0 || filter != 0 || interlace != 0 {
                    return Err("interlaced or non-standard PNG is not supported".into());
                }
                header = Some((width, height, color));
            }
            b"IDAT" => {
                if header.is_none() {
                    return Err("PNG IDAT precedes IHDR".into());
                }
                if compressed.len() + data.len() > MAX_CHUNK {
                    return Err("PNG image data is too large".into());
                }
                compressed.extend_from_slice(data);
            }
            b"IEND" => break,
            _ => {
                if kind[0] & 0x20 == 0 {
                    return Err("PNG has an unknown critical chunk".into());
                }
            }
        }
    }
    let (width, height, color) = header.ok_or("PNG has no IHDR")?;
    let channels = match color {
        0 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let stride = width as usize * channels;
    let expected = (stride + 1) * height as usize;
    let raw = zlib::decompress(&compressed, expected).map_err(|error| error.to_string())?;
    if raw.len() != expected {
        return Err("PNG image data has the wrong length".into());
    }
    let mut previous = vec![0u8; stride];
    let mut current = vec![0u8; stride];
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for row in raw.chunks_exact(stride + 1) {
        let filter = row[0];
        for index in 0..stride {
            let left = if index >= channels {
                current[index - channels]
            } else {
                0
            };
            let up = previous[index];
            let upper_left = if index >= channels {
                previous[index - channels]
            } else {
                0
            };
            let predictor = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => paeth(left, up, upper_left),
                _ => return Err(format!("PNG row filter {filter} is invalid")),
            };
            current[index] = row[1 + index].wrapping_add(predictor);
        }
        for sample in current.chunks_exact(channels) {
            match channels {
                1 => pixels.extend_from_slice(&[sample[0], sample[0], sample[0], 255]),
                2 => pixels.extend_from_slice(&[sample[0], sample[0], sample[0], sample[1]]),
                3 => pixels.extend_from_slice(&[sample[0], sample[1], sample[2], 255]),
                _ => pixels.extend_from_slice(sample),
            }
        }
        std::mem::swap(&mut previous, &mut current);
    }
    Rgba::new(width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip_is_exact() {
        let mut pixels = Vec::new();
        for y in 0..37u32 {
            for x in 0..53u32 {
                pixels.extend_from_slice(&[(x * 4) as u8, (y * 6) as u8, (x ^ y) as u8, 200]);
            }
        }
        let image = Rgba::new(53, 37, pixels).unwrap();
        assert_eq!(decode(&encode(&image)).unwrap(), image);
    }

    #[test]
    fn decodes_a_reference_rgb_png_with_every_filter() {
        // Python: a 3x5 RGB PNG whose rows use filters 0..4, compressed by zlib level 9.
        let reference = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x05, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x0f, 0x13, 0xc1, 0xf5, 0x00, 0x00, 0x00, 0x2e, 0x49, 0x44, 0x41, 0x54, 0x78,
            0xda, 0x15, 0x8a, 0xb1, 0x0d, 0x00, 0x30, 0x0c, 0xc2, 0x0c, 0xa9, 0x32, 0x64, 0xce,
            0x11, 0xfd, 0xff, 0xc2, 0x52, 0xc9, 0x83, 0x8d, 0x00, 0x18, 0x58, 0x90, 0x36, 0xa6,
            0xe0, 0x98, 0x36, 0xed, 0xf2, 0xa5, 0xc7, 0x3d, 0x75, 0xfe, 0x96, 0x0f, 0x7e, 0x18,
            0x47, 0x00, 0xff, 0x3e, 0x34, 0xaa, 0x06, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
            0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let image = decode(&reference).unwrap();
        assert_eq!((image.width, image.height), (3, 5));
        for y in 0..5u32 {
            for x in 0..3u32 {
                let at = ((y * 3 + x) * 4) as usize;
                assert_eq!(
                    &image.pixels[at..at + 4],
                    &[(10 * x + y) as u8, (20 * y) as u8, (x * y) as u8, 255],
                    "pixel {x},{y}"
                );
            }
        }
    }

    #[test]
    fn refuses_corrupt_unsupported_and_oversized_images() {
        let image = Rgba::new(2, 2, vec![9; 16]).unwrap();
        let good = encode(&image);
        let mut bad_crc = good.clone();
        bad_crc[29] ^= 1;
        assert!(decode(&bad_crc).is_err());
        assert!(decode(&good[..good.len() - 13]).is_err());
        let mut sixteen_bit = good.clone();
        sixteen_bit[24] = 16;
        let crc = crc32(&sixteen_bit[12..29]).to_be_bytes();
        sixteen_bit[29..33].copy_from_slice(&crc);
        assert!(decode(&sixteen_bit).unwrap_err().contains("bit depth 16"));
        let mut huge = good.clone();
        huge[16..20].copy_from_slice(&(MAX_SIDE + 1).to_be_bytes());
        let crc = crc32(&huge[12..29]).to_be_bytes();
        huge[29..33].copy_from_slice(&crc);
        assert!(decode(&huge).unwrap_err().contains("outside"));
    }
}
