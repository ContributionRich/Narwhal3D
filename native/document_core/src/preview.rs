// SPDX-License-Identifier: GPL-3.0-or-later

//! File preview images for `.3dm` archives and `.narwhal` projects.
//!
//! MEASURED (openNURBS 8 `ON_3dmProperties::Write`, `ON_WindowsBitmap::WriteCompressed`):
//! a 3dm archive stores its file-explorer preview as an optional
//! `TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE` record in the properties table -- a
//! 40-byte BITMAPINFOHEADER followed by the palette+pixels as an openNURBS "compressed
//! buffer" (size, CRC-32, method, zlib stream in an anonymous CRC chunk). Version 1-5
//! archives may instead hold the obsolete uncompressed `TCODE_PROPERTIES_PREVIEWIMAGE`.
//! The reference CAD application's API names it "Preview image used for file explorer"
//! (`File3dm.SetPreviewImage` / `GetPreviewImage`; its document class can extract one).
//!
//! A `.narwhal` project stores the same record inside its `document.3dm` member, so one
//! reader serves both formats and the container format is unchanged (older readers,
//! which accept exactly manifest + document + masters, still open new projects).
//!
//! Every read is bounded: chunks are walked by seeking, only the properties table is
//! read, and image sizes are capped before any allocation. Previews are display-only;
//! nothing here touches geometry.

use crate::container;
use crate::png::{self, Rgba};
use crate::zlib::{self, crc32};

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// OURS: the longest side of a preview this application stores at save time.
pub const PREVIEW_SIDE: u32 = 256;
/// OURS: the largest thumbnail the `thumbnail` command writes.
pub const MAX_THUMBNAIL_SIDE: u32 = 1024;
const MAX_DIB_SIDE: u32 = 8192;
const MAX_DIB_BYTES: usize = 64 * 1024 * 1024;
const MAX_COMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TOP_LEVEL_CHUNKS: usize = 64;
const MAX_PROPERTY_RECORDS: usize = 256;

const SIGNATURE: &[u8; 24] = b"3D Geometry File Format ";
const TCODE_SHORT: u32 = 0x8000_0000;
pub(crate) const TCODE_ENDOFFILE: u32 = 0x0000_7FFF;
pub(crate) const TCODE_ENDOFTABLE: u32 = 0xFFFF_FFFF;
const TCODE_PROPERTIES_TABLE: u32 = 0x1000_0014;
const TCODE_PROPERTIES_PREVIEWIMAGE: u32 = 0x2000_8023;
const TCODE_PROPERTIES_APPLICATION: u32 = 0x2000_8024;
const TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE: u32 = 0x2000_8025;
const TCODE_ANONYMOUS_CHUNK: u32 = 0x4000_8000;
const BITMAPINFOHEADER_SIZE: usize = 40;

type Result<T> = std::result::Result<T, String>;

/// A byte range of an open file: the whole `.3dm`, or a `.narwhal` member.
pub(crate) struct Window<'a> {
    pub(crate) file: &'a mut File,
    pub(crate) base: u64,
    pub(crate) length: u64,
}

impl Window<'_> {
    fn read(&mut self, position: u64, output: &mut [u8]) -> Result<()> {
        position
            .checked_add(output.len() as u64)
            .filter(|end| *end <= self.length)
            .ok_or("3dm archive is truncated")?;
        self.file
            .seek(SeekFrom::Start(self.base + position))
            .and_then(|_| self.file.read_exact(output))
            .map_err(|error| format!("read 3dm archive: {error}"))
    }

    pub(crate) fn bytes(&mut self, position: u64, count: u64) -> Result<Vec<u8>> {
        if count > MAX_COMPRESSED_BYTES.max(MAX_DIB_BYTES as u64) {
            return Err("3dm record exceeds the preview size limit".into());
        }
        let mut output = vec![0u8; count as usize];
        self.read(position, &mut output)?;
        Ok(output)
    }

    fn u32_at(&mut self, position: u64) -> Result<u32> {
        let mut bytes = [0u8; 4];
        self.read(position, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Archive {
    /// 4 for archive versions below 50, else 8 (openNURBS `SizeofChunkLength`).
    pub(crate) length_size: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Chunk {
    pub(crate) tcode: u32,
    /// Offset of the typecode.
    pub(crate) start: u64,
    /// Offset of the first data byte.
    pub(crate) data: u64,
    /// One past the last byte (data end for long chunks, header end for short ones).
    pub(crate) end: u64,
}

pub(crate) fn read_archive(window: &mut Window<'_>) -> Result<Option<Archive>> {
    let mut header = [0u8; 32];
    if window.length < 32 {
        return Ok(None);
    }
    window.read(0, &mut header)?;
    if &header[..24] != SIGNATURE {
        return Ok(None);
    }
    let digits = std::str::from_utf8(&header[24..])
        .map_err(|_| "3dm archive version is not text")?
        .trim_start_matches(' ');
    let version: u32 = digits
        .parse()
        .map_err(|_| format!("3dm archive version {digits:?} is invalid"))?;
    if version < 2 {
        // Version 1 archives predate the chunked properties table.
        return Ok(None);
    }
    Ok(Some(Archive {
        length_size: if version < 50 { 4 } else { 8 },
    }))
}

fn read_chunk(window: &mut Window<'_>, archive: Archive, start: u64, limit: u64) -> Result<Chunk> {
    let header_size = 4 + archive.length_size;
    if start + header_size > limit {
        return Err("3dm chunk header crosses its parent".into());
    }
    let tcode = window.u32_at(start)?;
    let value = if archive.length_size == 8 {
        let mut bytes = [0u8; 8];
        window.read(start + 4, &mut bytes)?;
        i64::from_le_bytes(bytes)
    } else {
        let raw = window.u32_at(start + 4)?;
        if tcode & TCODE_SHORT != 0 {
            i64::from(raw as i32)
        } else {
            i64::from(raw)
        }
    };
    let data = start + header_size;
    let long = tcode & TCODE_SHORT == 0 && value >= 0;
    let end = if long {
        data.checked_add(value as u64)
            .filter(|end| *end <= limit)
            .ok_or("3dm chunk crosses its parent")?
    } else {
        data
    };
    Ok(Chunk {
        tcode,
        start,
        data,
        end,
    })
}

fn find_properties(window: &mut Window<'_>, archive: Archive) -> Result<Option<Chunk>> {
    find_table(window, archive, TCODE_PROPERTIES_TABLE)
}

/// The first top-level chunk with typecode `wanted`.
pub(crate) fn find_table(
    window: &mut Window<'_>,
    archive: Archive,
    wanted: u32,
) -> Result<Option<Chunk>> {
    let mut position = 32;
    for _ in 0..MAX_TOP_LEVEL_CHUNKS {
        if position >= window.length {
            break;
        }
        let chunk = read_chunk(window, archive, position, window.length)?;
        match chunk.tcode {
            tcode if tcode == wanted => return Ok(Some(chunk)),
            TCODE_ENDOFFILE => break,
            _ => position = chunk.end,
        }
    }
    Ok(None)
}

/// A table's records, and whether it ends with its end-of-table record.
pub(crate) fn table_records(
    window: &mut Window<'_>,
    archive: Archive,
    table: Chunk,
) -> Result<(Vec<Chunk>, bool)> {
    let mut records = Vec::new();
    let mut position = table.data;
    while position < table.end {
        if records.len() >= MAX_PROPERTY_RECORDS {
            return Err("3dm table has too many records".into());
        }
        let record = read_chunk(window, archive, position, table.end)?;
        records.push(record);
        if record.tcode == TCODE_ENDOFTABLE {
            return Ok((records, true));
        }
        position = record.end;
    }
    Ok((records, false))
}

#[derive(Clone, Copy, Debug)]
struct BitmapHeader {
    width: u32,
    height: i32,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    colors_used: u32,
}

impl BitmapHeader {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let int = |at: usize| {
            i32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let short = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let width = int(4);
        let header = Self {
            width: u32::try_from(width).map_err(|_| "preview width is negative")?,
            height: int(8),
            bit_count: short(14),
            compression: int(16) as u32,
            size_image: int(20) as u32,
            colors_used: int(32) as u32,
        };
        let rows = header.height.unsigned_abs();
        if header.width == 0 || rows == 0 || header.width > MAX_DIB_SIDE || rows > MAX_DIB_SIDE {
            return Err(format!(
                "preview size {}x{} is outside 1..={MAX_DIB_SIDE}",
                header.width, rows
            ));
        }
        if !matches!(header.bit_count, 1 | 4 | 8 | 24 | 32) {
            return Err(format!(
                "preview bit depth {} is not supported",
                header.bit_count
            ));
        }
        // BI_RGB, or BI_BITFIELDS at 32 bits (stored as BGRA without masks by openNURBS).
        if header.compression != 0 && !(header.compression == 3 && header.bit_count == 32) {
            return Err(format!(
                "preview compression {} is not supported",
                header.compression
            ));
        }
        if header.colors_used > 256 {
            return Err("preview palette is too large".into());
        }
        if header.size_image as usize > MAX_DIB_BYTES {
            return Err("preview image data exceeds its limit".into());
        }
        if (header.size_image as usize) < header.stride() * rows as usize {
            return Err("preview image data is shorter than its rows".into());
        }
        Ok(header)
    }

    fn stride(&self) -> usize {
        (self.width as usize * usize::from(self.bit_count)).div_ceil(32) * 4
    }

    /// openNURBS `ON_WindowsBitmapHelper_PaletteColorCount`.
    fn palette_count(&self) -> usize {
        if self.colors_used != 0 {
            self.colors_used as usize
        } else {
            match self.bit_count {
                1 => 2,
                4 => 16,
                8 => 256,
                _ => 0,
            }
        }
    }

    fn decode(&self, palette: &[u8], bits: &[u8]) -> Result<Rgba> {
        let (width, rows) = (self.width as usize, self.height.unsigned_abs() as usize);
        let stride = self.stride();
        let mut pixels = Vec::with_capacity(width * rows * 4);
        let mut any_alpha = false;
        for output_row in 0..rows {
            let source_row = if self.height > 0 {
                rows - 1 - output_row
            } else {
                output_row
            };
            let row = &bits[source_row * stride..source_row * stride + stride];
            for x in 0..width {
                let bgra = match self.bit_count {
                    24 => [row[3 * x], row[3 * x + 1], row[3 * x + 2], 255],
                    32 => {
                        any_alpha |= row[4 * x + 3] != 0;
                        [row[4 * x], row[4 * x + 1], row[4 * x + 2], row[4 * x + 3]]
                    }
                    depth => {
                        let per_byte = 8 / usize::from(depth);
                        let byte = row[x / per_byte];
                        let shift = 8 - usize::from(depth) * (x % per_byte + 1);
                        let index = usize::from(byte >> shift) & ((1 << depth) - 1);
                        match palette.get(4 * index..4 * index + 3) {
                            Some(color) => [color[0], color[1], color[2], 255],
                            None => [0, 0, 0, 255],
                        }
                    }
                };
                pixels.extend_from_slice(&[bgra[2], bgra[1], bgra[0], bgra[3]]);
            }
        }
        if self.bit_count == 32 && !any_alpha {
            // A 32-bit preview whose reserved bytes are all zero is opaque, not invisible.
            for pixel in pixels.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
        Rgba::new(self.width, rows as u32, pixels)
    }
}

/// One openNURBS compressed buffer (`ON_BinaryArchive::ReadCompressedBuffer`).
/// Returns the data and the bytes that belong to the enclosing chunk's own CRC.
fn read_compressed_buffer(
    window: &mut Window<'_>,
    archive: Archive,
    position: &mut u64,
    limit: u64,
    direct: &mut Vec<u8>,
) -> Result<Vec<u8>> {
    let mut fixed = [0u8; 4];
    window.read(*position, &mut fixed)?;
    direct.extend_from_slice(&fixed);
    *position += 4;
    let size = u32::from_le_bytes(fixed) as usize;
    if size == 0 {
        return Ok(Vec::new());
    }
    if size > MAX_DIB_BYTES {
        return Err("preview buffer exceeds its limit".into());
    }
    let mut check = [0u8; 5];
    window.read(*position, &mut check)?;
    direct.extend_from_slice(&check);
    *position += 5;
    let expected_crc = u32::from_le_bytes([check[0], check[1], check[2], check[3]]);
    let data = match check[4] {
        0 => {
            let data = window.bytes(*position, size as u64)?;
            direct.extend_from_slice(&data);
            *position += size as u64;
            data
        }
        1 => {
            let nested = read_chunk(window, archive, *position, limit)?;
            if nested.tcode != TCODE_ANONYMOUS_CHUNK || nested.end - nested.data <= 4 {
                return Err("preview compressed buffer has no zlib chunk".into());
            }
            let stream = window.bytes(nested.data, nested.end - nested.data - 4)?;
            if crc32(&stream) != window.u32_at(nested.end - 4)? {
                return Err("preview zlib chunk CRC mismatch".into());
            }
            *position = nested.end;
            zlib::decompress(&stream, size).map_err(|error| error.to_string())?
        }
        method => return Err(format!("preview compression method {method} is unknown")),
    };
    if data.len() != size || crc32(&data) != expected_crc {
        return Err("preview buffer CRC mismatch".into());
    }
    Ok(data)
}

fn decode_record(window: &mut Window<'_>, archive: Archive, record: Chunk) -> Result<Rgba> {
    if record.end - record.data < BITMAPINFOHEADER_SIZE as u64 + 4 {
        return Err("preview record is too short".into());
    }
    let crc_at = record.end - 4;
    let header_bytes = window.bytes(record.data, BITMAPINFOHEADER_SIZE as u64)?;
    let header = BitmapHeader::parse(&header_bytes)?;
    let palette_size = header.palette_count() * 4;
    let image_size = header.size_image as usize;
    let mut direct = header_bytes;
    let mut position = record.data + BITMAPINFOHEADER_SIZE as u64;
    let combined = if record.tcode == TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE {
        let first = read_compressed_buffer(window, archive, &mut position, crc_at, &mut direct)?;
        if first.len() == palette_size + image_size {
            first
        } else if first.len() == palette_size && image_size > 0 {
            // openNURBS writes non-contiguous bitmaps as two buffers (2003 format).
            let bits = read_compressed_buffer(window, archive, &mut position, crc_at, &mut direct)?;
            if bits.len() != image_size {
                return Err("preview image buffer size mismatch".into());
            }
            [first, bits].concat()
        } else {
            return Err("preview buffer size mismatch".into());
        }
    } else {
        let data = window.bytes(position, (palette_size + image_size) as u64)?;
        position += data.len() as u64;
        direct.extend_from_slice(&data);
        data
    };
    if position > crc_at {
        return Err("preview record overruns its chunk".into());
    }
    // openNURBS checks the record's CRC only when the record was read to its end.
    if position == crc_at && crc32(&direct) != window.u32_at(crc_at)? {
        return Err("preview record CRC mismatch".into());
    }
    header.decode(&combined[..palette_size], &combined[palette_size..])
}

fn read_from_window(window: &mut Window<'_>) -> Result<Option<Rgba>> {
    let Some(archive) = read_archive(window)? else {
        return Err("not a 3dm archive".into());
    };
    let Some(table) = find_properties(window, archive)? else {
        return Ok(None);
    };
    let (records, _) = table_records(window, archive, table)?;
    // A current compressed preview wins over an obsolete uncompressed one.
    for tcode in [
        TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE,
        TCODE_PROPERTIES_PREVIEWIMAGE,
    ] {
        if let Some(record) = records.iter().find(|record| record.tcode == tcode) {
            return decode_record(window, archive, *record).map(Some);
        }
    }
    Ok(None)
}

/// The preview stored in a `.3dm` archive or `.narwhal` project, if it has one.
/// `Ok(None)` means a valid file without a preview; `Err` means it could not be read.
pub fn read_preview(path: &Path) -> Result<Option<Rgba>> {
    let mut file = File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    let length = file
        .metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?
        .len();
    let mut magic = [0u8; 8];
    let is_container =
        length >= 8 && file.read_exact(&mut magic).is_ok() && magic == container::MAGIC;
    let (base, length) = if is_container {
        match container::locate_member(&mut file, "document.3dm")
            .map_err(|error| error.to_string())?
        {
            Some(range) => range,
            None => return Err("project has no document.3dm member".into()),
        }
    } else {
        (0, length)
    };
    read_from_window(&mut Window {
        file: &mut file,
        base,
        length,
    })
}

/// Scale `image` to fit within `side` x `side` by area averaging. Never enlarges.
pub fn fit(image: &Rgba, side: u32) -> Rgba {
    let side = side.max(1);
    let longest = image.width.max(image.height);
    if longest <= side {
        return image.clone();
    }
    let scale = |value: u32| {
        ((u64::from(value) * u64::from(side)).div_ceil(u64::from(longest)) as u32).max(1)
    };
    let (width, height) = (scale(image.width), scale(image.height));
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        let y0 = (u64::from(y) * u64::from(image.height) / u64::from(height)) as usize;
        let y1 = ((u64::from(y + 1) * u64::from(image.height)).div_ceil(u64::from(height))
            as usize)
            .max(y0 + 1);
        for x in 0..width {
            let x0 = (u64::from(x) * u64::from(image.width) / u64::from(width)) as usize;
            let x1 = ((u64::from(x + 1) * u64::from(image.width)).div_ceil(u64::from(width))
                as usize)
                .max(x0 + 1);
            let mut sums = [0u64; 4];
            for row in y0..y1 {
                for column in x0..x1 {
                    let at = (row * image.width as usize + column) * 4;
                    let alpha = u64::from(image.pixels[at + 3]);
                    for (sum, value) in sums.iter_mut().zip(&image.pixels[at..at + 3]) {
                        *sum += u64::from(*value) * alpha;
                    }
                    sums[3] += alpha;
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u64;
            let weight = sums[3];
            for sum in &sums[..3] {
                // A fully transparent area has no colour to average.
                let value = (sum + weight / 2).checked_div(weight).unwrap_or(0);
                pixels.push(value as u8);
            }
            pixels.push(((weight + count / 2) / count) as u8);
        }
    }
    Rgba {
        width,
        height,
        pixels,
    }
}

/// A 24-bit bottom-up DIB (header + pixels), composited over white like a saved preview.
fn encode_dib(image: &Rgba) -> (Vec<u8>, Vec<u8>) {
    let header_info = BitmapHeader {
        width: image.width,
        height: image.height as i32,
        bit_count: 24,
        compression: 0,
        size_image: 0,
        colors_used: 0,
    };
    let stride = header_info.stride();
    let mut bits = vec![0u8; stride * image.height as usize];
    for y in 0..image.height as usize {
        let row = &mut bits[(image.height as usize - 1 - y) * stride..][..stride];
        for x in 0..image.width as usize {
            let at = (y * image.width as usize + x) * 4;
            let alpha = u32::from(image.pixels[at + 3]);
            let over_white =
                |value: u8| ((u32::from(value) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
            row[3 * x] = over_white(image.pixels[at + 2]);
            row[3 * x + 1] = over_white(image.pixels[at + 1]);
            row[3 * x + 2] = over_white(image.pixels[at]);
        }
    }
    let mut header = Vec::with_capacity(BITMAPINFOHEADER_SIZE);
    header.extend_from_slice(&(BITMAPINFOHEADER_SIZE as i32).to_le_bytes());
    header.extend_from_slice(&(image.width as i32).to_le_bytes());
    header.extend_from_slice(&(image.height as i32).to_le_bytes());
    header.extend_from_slice(&1i16.to_le_bytes());
    header.extend_from_slice(&24i16.to_le_bytes());
    header.extend_from_slice(&0i32.to_le_bytes()); // BI_RGB
    header.extend_from_slice(&(bits.len() as i32).to_le_bytes());
    header.extend_from_slice(&[0u8; 16]); // resolution and palette counts
    (header, bits)
}

pub(crate) fn chunk_header(tcode: u32, length: u64, archive: Archive) -> Vec<u8> {
    let mut bytes = tcode.to_le_bytes().to_vec();
    if archive.length_size == 8 {
        bytes.extend_from_slice(&length.to_le_bytes());
    } else {
        bytes.extend_from_slice(&(length as u32).to_le_bytes());
    }
    bytes
}

/// The complete `TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE` record, byte-for-byte as
/// `ON_3dmProperties::Write` + `ON_WindowsBitmap::WriteCompressed` lay it out.
fn preview_record(image: &Rgba, archive: Archive) -> Result<Vec<u8>> {
    let (header, bits) = encode_dib(image);
    if archive.length_size == 4 && bits.len() > u32::MAX as usize / 2 {
        return Err("preview is too large for this archive version".into());
    }
    let mut direct = header;
    direct.extend_from_slice(&(bits.len() as u32).to_le_bytes());
    direct.extend_from_slice(&crc32(&bits).to_le_bytes());
    let stream = zlib::compress(&bits);
    let mut nested = Vec::new();
    if stream.len() < bits.len() {
        direct.push(1); // zlib stream in an anonymous CRC chunk
        nested = chunk_header(TCODE_ANONYMOUS_CHUNK, stream.len() as u64 + 4, archive);
        nested.extend_from_slice(&stream);
        nested.extend_from_slice(&crc32(&stream).to_le_bytes());
    } else {
        // Incompressible pixels are stored as-is (method 0), which openNURBS also reads.
        direct.push(0);
        direct.extend_from_slice(&bits);
    }
    // The record's own CRC covers only its direct bytes, never a nested chunk.
    let record_crc = crc32(&direct);
    let length = (direct.len() + nested.len() + 4) as u64;
    let mut record = chunk_header(TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE, length, archive);
    record.extend_from_slice(&direct);
    record.extend_from_slice(&nested);
    record.extend_from_slice(&record_crc.to_le_bytes());
    Ok(record)
}

fn copy_range(source: &mut File, start: u64, end: u64, output: &mut impl Write) -> Result<()> {
    source
        .seek(SeekFrom::Start(start))
        .map_err(|error| format!("seek 3dm archive: {error}"))?;
    let copied = io::copy(&mut source.take(end - start), output)
        .map_err(|error| format!("copy 3dm archive: {error}"))?;
    if copied != end - start {
        return Err("3dm archive changed while it was being copied".into());
    }
    Ok(())
}

fn temporary_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    path.with_file_name(format!(
        ".{}.preview-{}.tmp",
        name.unwrap_or_default(),
        std::process::id()
    ))
}

/// Copy the 3dm archive occupying `length` bytes at `base` of `file` to `output` with
/// `image` (scaled to `PREVIEW_SIDE`) as its only preview; returns the new length.
/// Refused if the archive's structure is not exactly the one openNURBS writes.
fn rewrite_with_preview(
    file: &mut File,
    base: u64,
    length: u64,
    image: &Rgba,
    output: &mut impl Write,
) -> Result<u64> {
    let image = fit(image, PREVIEW_SIDE);
    let mut window = Window { file, base, length };
    let archive = read_archive(&mut window)?.ok_or("not a version 2+ 3dm archive")?;
    let table =
        find_properties(&mut window, archive)?.ok_or("3dm archive has no properties table")?;
    let (records, terminated) = table_records(&mut window, archive, table)?;
    if !terminated || records.last().map(|record| record.end) != Some(table.end) {
        return Err("3dm properties table does not end with its end-of-table record".into());
    }
    let eof_start = end_mark_start(&mut window, archive, table)?;

    let new_record = preview_record(&image, archive)?;
    let mut content = Vec::new();
    let mut inserted = false;
    for record in &records {
        if matches!(
            record.tcode,
            TCODE_PROPERTIES_COMPRESSED_PREVIEWIMAGE | TCODE_PROPERTIES_PREVIEWIMAGE
        ) {
            continue;
        }
        if !inserted
            && matches!(
                record.tcode,
                TCODE_PROPERTIES_APPLICATION | TCODE_ENDOFTABLE
            )
        {
            content.extend_from_slice(&new_record);
            inserted = true;
        }
        content.extend_from_slice(&window.bytes(record.start, record.end - record.start)?);
    }
    replace_table(&mut window, archive, table, eof_start, &content, output)
}

/// Offset of the end mark: the archive's last chunk, after `table`, recording the length.
pub(crate) fn end_mark_start(
    window: &mut Window<'_>,
    archive: Archive,
    table: Chunk,
) -> Result<u64> {
    let length = window.length;
    let eof_size = 4 + 2 * archive.length_size;
    let eof_start = length
        .checked_sub(eof_size)
        .ok_or("3dm archive has no end mark")?;
    let eof = read_chunk(window, archive, eof_start, length)?;
    let mut recorded = [0u8; 8];
    window.read(eof.data, &mut recorded[..archive.length_size as usize])?;
    if eof.tcode != TCODE_ENDOFFILE
        || eof.end != length
        || u64::from_le_bytes(recorded) != length
        || eof_start < table.end
    {
        return Err("3dm archive end mark does not match its length".into());
    }
    Ok(eof_start)
}

/// Write the archive in `window` to `output` with `table`'s bytes replaced by `content` and
/// the end mark updated; every other byte is kept. Returns the new archive length.
pub(crate) fn replace_table(
    window: &mut Window<'_>,
    archive: Archive,
    table: Chunk,
    eof_start: u64,
    content: &[u8],
    output: &mut impl Write,
) -> Result<u64> {
    if archive.length_size == 4 && content.len() > i32::MAX as usize {
        return Err("3dm table is too large for this archive version".into());
    }
    let header = chunk_header(table.tcode, content.len() as u64, archive);
    let new_length =
        window.length - (table.end - table.start) + header.len() as u64 + content.len() as u64;

    let base = window.base;
    let mut writer = io::BufWriter::new(output);
    copy_range(window.file, base, base + table.start, &mut writer)?;
    writer
        .write_all(&header)
        .and_then(|_| writer.write_all(content))
        .map_err(|error| format!("write 3dm archive: {error}"))?;
    copy_range(window.file, base + table.end, base + eof_start, &mut writer)?;
    let mut end_mark = chunk_header(TCODE_ENDOFFILE, archive.length_size, archive);
    end_mark.extend_from_slice(&new_length.to_le_bytes()[..archive.length_size as usize]);
    writer
        .write_all(&end_mark)
        .and_then(|_| writer.flush())
        .map_err(|error| format!("write 3dm archive: {error}"))?;
    Ok(new_length)
}

fn create_output(path: &Path, permissions: fs::Permissions) -> Result<File> {
    let output = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    let _ = output.set_permissions(permissions);
    Ok(output)
}

fn finish_output(output: &File, path: &Path, expected: u64) -> Result<()> {
    let written = output
        .metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?
        .len();
    if written != expected {
        return Err("rewritten document has an unexpected length".into());
    }
    output
        .sync_all()
        .map_err(|error| format!("sync {}: {error}", path.display()))
}

/// Refuse when the file at `path` is no longer the one `opened` described.
fn unchanged(path: &Path, opened: &fs::Metadata) -> Result<()> {
    let current =
        fs::metadata(path).map_err(|error| format!("inspect {}: {error}", path.display()))?;
    if current.len() != opened.len() || current.modified().ok() != opened.modified().ok() {
        return Err("3dm archive changed while it was being rewritten".into());
    }
    Ok(())
}

/// Store `image` (scaled to `PREVIEW_SIDE`) as the preview of the 3dm archive at `path`,
/// replacing any existing preview. The file is rewritten atomically; it is left
/// untouched if its structure is not exactly the one openNURBS writes.
pub fn embed_preview(path: &Path, image: &Rgba) -> Result<()> {
    rewrite_atomically(path, |file, length, output| {
        rewrite_with_preview(file, 0, length, image, output)
    })
}

/// Replace the file at `path` with what `rewrite(source, source length, output)` writes; it
/// returns the length written. On any error the file is untouched and nothing is left over.
pub(crate) fn rewrite_atomically(
    path: &Path,
    rewrite: impl FnOnce(&mut File, u64, &mut File) -> Result<u64>,
) -> Result<()> {
    let mut file = File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    let temporary = temporary_sibling(path);
    let mut output = create_output(&temporary, metadata.permissions())?;
    let result = rewrite(&mut file, metadata.len(), &mut output)
        .and_then(|length| finish_output(&output, &temporary, length))
        .and_then(|()| unchanged(path, &metadata));
    // Windows cannot replace a file this process still holds open.
    drop((file, output));
    let result = result.and_then(|()| {
        fs::rename(&temporary, path).map_err(|error| format!("replace {}: {error}", path.display()))
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// OURS: a prepared file this old belongs to a process that died before using it.
const ABANDONED: std::time::Duration = std::time::Duration::from_secs(3600);

/// Remove prepared files of `document` that a crashed process left beside it.
fn sweep_abandoned(document: &Path) {
    let (Some(parent), Some(name)) = (document.parent(), document.file_name()) else {
        return;
    };
    let prefix = format!(".{}.preview-", name.to_string_lossy());
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > ABANDONED));
        if old && name.starts_with(&prefix) && name.ends_with(".tmp") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Write the document (`.3dm` archive or `.narwhal` project) with `image` as its preview
/// to the new file `output`, complete and synchronized, for the caller to swap in.
/// `document` is only read; every other byte of it is carried over, and a project's
/// members are verified against their checksums.
pub fn prepare_preview(document: &Path, image: &Rgba, output: &Path) -> Result<()> {
    sweep_abandoned(document);
    let mut file =
        File::open(document).map_err(|error| format!("open {}: {error}", document.display()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("inspect {}: {error}", document.display()))?;
    let mut magic = [0u8; 8];
    let project = file.read_exact(&mut magic).is_ok() && magic == container::MAGIC;
    let mut written = create_output(output, metadata.permissions())?;
    let result = if project {
        container::copy_with_member(
            document,
            &mut written,
            "document.3dm",
            |file, base, size, out| rewrite_with_preview(file, base, size, image, out),
        )
        .map_err(|error| error.to_string())
    } else {
        rewrite_with_preview(&mut file, 0, metadata.len(), image, &mut written)
    }
    .and_then(|length| finish_output(&written, output, length))
    .and_then(|()| unchanged(document, &metadata));
    drop(written);
    if result.is_err() {
        let _ = fs::remove_file(output);
    }
    result
}

/// OURS: the Recent-tile preview background. The fill is the app's light-theme viewport
/// background (`narwhal3d/design.py` `VIEWPORT_BG` = #AAB5C1), slightly greyer than the
/// Library tiles; the grid lines are the Library tile's (`library_panel.py`): (90, 116, 151)
/// at 5.5 % opacity, spaced for a preview shown at roughly half size.
pub const TILE_FILL: [u8; 3] = [170, 181, 193];
pub const TILE_GRID: [u8; 3] = [90, 116, 151];
pub const TILE_GRID_ALPHA: f32 = 0.055;
pub const TILE_GRID_STEP: u32 = 32;

/// The tile background colour at pixel (x, y): fill, or fill under a grid line.
pub fn tile_background(x: u32, y: u32) -> [u8; 3] {
    let line =
        (x > 0 && x.is_multiple_of(TILE_GRID_STEP)) || (y > 0 && y.is_multiple_of(TILE_GRID_STEP));
    if !line {
        return TILE_FILL;
    }
    let mut out = [0u8; 3];
    for (channel, value) in out.iter_mut().enumerate() {
        let fill = f32::from(TILE_FILL[channel]);
        let grid = f32::from(TILE_GRID[channel]);
        *value = (fill + (grid - fill) * TILE_GRID_ALPHA).round() as u8;
    }
    out
}

/// Composite a (partly transparent) render over the Library tile background, opaque.
pub fn over_tile_background(image: &Rgba) -> Rgba {
    let mut pixels = Vec::with_capacity(image.pixels.len());
    for y in 0..image.height {
        for x in 0..image.width {
            let at = ((y * image.width + x) * 4) as usize;
            let alpha = u32::from(image.pixels[at + 3]);
            let back = tile_background(x, y);
            for (channel, value) in back.iter().enumerate() {
                let source = u32::from(image.pixels[at + channel]);
                pixels
                    .push(((source * alpha + u32::from(*value) * (255 - alpha) + 127) / 255) as u8);
            }
            pixels.push(255);
        }
    }
    Rgba {
        width: image.width,
        height: image.height,
        pixels,
    }
}

fn read_png(path: &Path) -> Result<Rgba> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("inspect {}: {error}", path.display()))?;
    if metadata.len() > MAX_COMPRESSED_BYTES {
        return Err("preview image is too large".into());
    }
    let bytes = fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    png::decode(&bytes)
}

/// Store a transparent render over the Library tile background (`embed-tile-preview`).
pub fn embed_tile_preview_from_png(document: &Path, render: &Path) -> Result<()> {
    embed_preview(document, &over_tile_background(&read_png(render)?))
}

/// Read a PNG capture and store it as the archive's preview (`embed-preview`).
pub fn embed_preview_from_png(document: &Path, capture: &Path) -> Result<()> {
    embed_preview(document, &read_png(capture)?)
}

/// `prepare-preview <document> <image.png> tile|capture <output>`.
pub fn prepare_preview_from_png(
    document: &Path,
    image: &Path,
    kind: &str,
    output: &Path,
) -> Result<()> {
    let image = read_png(image)?;
    match kind {
        "tile" => prepare_preview(document, &over_tile_background(&image), output),
        "capture" => prepare_preview(document, &image, output),
        _ => Err("the preview kind is not tile or capture".into()),
    }
}

/// Write a PNG thumbnail no larger than `side` (freedesktop thumbnailer `%i %o %s`).
pub fn write_thumbnail(input: &Path, output: &Path, side: u32) -> Result<()> {
    if side == 0 || side > MAX_THUMBNAIL_SIDE {
        return Err(format!("thumbnail size must be 1..={MAX_THUMBNAIL_SIDE}"));
    }
    let image = read_preview(input)?.ok_or("the file has no embedded preview image")?;
    fs::write(output, png::encode(&fit(&image, side)))
        .map_err(|error| format!("write {}: {error}", output.display()))
}
