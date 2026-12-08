// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded zlib (RFC 1950/1951) codec and CRC-32 for file previews.
//!
//! This crate is deliberately dependency-free (it already carries its own SHA-256), so
//! the small amount of compression the preview images need lives here. Inflate decodes
//! every block type with a hard output limit; deflate emits one fixed-Huffman block with
//! greedy LZ77 matching. Both are only used for preview images, never for geometry.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZlibError(&'static str);

impl fmt::Display for ZlibError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for ZlibError {}

type Result<T> = std::result::Result<T, ZlibError>;

const CRC_TABLE: [u32; 256] = crc_table();

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

/// Continue an IEEE CRC-32 (zlib `crc32`, openNURBS `ON_CRC32`) over `bytes`.
pub fn crc32_update(crc: u32, bytes: &[u8]) -> u32 {
    let mut value = !crc;
    for byte in bytes {
        value = CRC_TABLE[((value ^ u32::from(*byte)) & 0xFF) as usize] ^ (value >> 8);
    }
    !value
}

pub fn crc32(bytes: &[u8]) -> u32 {
    crc32_update(0, bytes)
}

pub fn adler32(bytes: &[u8]) -> u32 {
    const MODULUS: u32 = 65_521;
    let (mut low, mut high) = (1u32, 0u32);
    for block in bytes.chunks(5552) {
        for byte in block {
            low += u32::from(*byte);
            high += low;
        }
        low %= MODULUS;
        high %= MODULUS;
    }
    (high << 16) | low
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];
const MAX_BITS: usize = 15;

struct BitReader<'a> {
    input: &'a [u8],
    position: usize,
    bit_buffer: u32,
    bit_count: u32,
}

impl<'a> BitReader<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            position: 0,
            bit_buffer: 0,
            bit_count: 0,
        }
    }

    fn bits(&mut self, count: u32) -> Result<u32> {
        while self.bit_count < count {
            let byte = *self
                .input
                .get(self.position)
                .ok_or(ZlibError("compressed stream is truncated"))?;
            self.position += 1;
            self.bit_buffer |= u32::from(byte) << self.bit_count;
            self.bit_count += 8;
        }
        let value = if count == 0 {
            0
        } else {
            self.bit_buffer & ((1u32 << count) - 1)
        };
        self.bit_buffer = if count >= 32 {
            0
        } else {
            self.bit_buffer >> count
        };
        self.bit_count -= count;
        Ok(value)
    }

    fn align_to_byte(&mut self) {
        self.bit_buffer = 0;
        self.bit_count = 0;
    }

    fn take_bytes(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(count)
            .filter(|end| *end <= self.input.len())
            .ok_or(ZlibError("stored block is truncated"))?;
        let bytes = &self.input[self.position..end];
        self.position = end;
        Ok(bytes)
    }
}

struct Huffman {
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; MAX_BITS + 1];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        let mut left = 1i32;
        for count in counts.iter().skip(1) {
            left <<= 1;
            left -= i32::from(*count);
            if left < 0 {
                return Err(ZlibError("over-subscribed Huffman code"));
            }
        }
        let mut offsets = [0u16; MAX_BITS + 2];
        for length in 1..=MAX_BITS {
            offsets[length + 1] = offsets[length] + counts[length];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, length) in lengths.iter().enumerate() {
            if *length != 0 {
                let slot = &mut offsets[usize::from(*length)];
                symbols[usize::from(*slot)] = symbol as u16;
                *slot += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for length in 1..=MAX_BITS {
            code |= reader.bits(1)? as i32;
            let count = i32::from(self.counts[length]);
            if code - count < first {
                return self
                    .symbols
                    .get((index + code - first) as usize)
                    .copied()
                    .ok_or(ZlibError("invalid Huffman code"));
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(ZlibError("invalid Huffman code"))
    }
}

fn fixed_tables() -> Result<(Huffman, Huffman)> {
    let mut lengths = [0u8; 288];
    for (symbol, length) in lengths.iter_mut().enumerate() {
        *length = match symbol {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Ok((Huffman::new(&lengths)?, Huffman::new(&[5u8; 30])?))
}

fn dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman)> {
    let literal_count = reader.bits(5)? as usize + 257;
    let distance_count = reader.bits(5)? as usize + 1;
    let code_length_count = reader.bits(4)? as usize + 4;
    if literal_count > 286 || distance_count > 30 {
        return Err(ZlibError("dynamic block has too many codes"));
    }
    let mut code_lengths = [0u8; 19];
    for slot in CODE_LENGTH_ORDER.iter().take(code_length_count) {
        code_lengths[*slot] = reader.bits(3)? as u8;
    }
    let code_length_table = Huffman::new(&code_lengths)?;
    let mut lengths = vec![0u8; literal_count + distance_count];
    let mut index = 0;
    while index < lengths.len() {
        let symbol = code_length_table.decode(reader)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => {
                let previous = *index
                    .checked_sub(1)
                    .and_then(|last| lengths.get(last))
                    .ok_or(ZlibError("length repeat has no previous length"))?;
                (previous, 3 + reader.bits(2)? as usize)
            }
            17 => (0, 3 + reader.bits(3)? as usize),
            18 => (0, 11 + reader.bits(7)? as usize),
            _ => return Err(ZlibError("invalid code-length symbol")),
        };
        if index + repeat > lengths.len() {
            return Err(ZlibError("code lengths overflow the table"));
        }
        lengths[index..index + repeat].fill(value);
        index += repeat;
    }
    if lengths[256] == 0 {
        return Err(ZlibError("dynamic block has no end-of-block code"));
    }
    Ok((
        Huffman::new(&lengths[..literal_count])?,
        Huffman::new(&lengths[literal_count..])?,
    ))
}

fn inflate_codes(
    reader: &mut BitReader<'_>,
    output: &mut Vec<u8>,
    limit: usize,
    literals: &Huffman,
    distances: &Huffman,
) -> Result<()> {
    loop {
        let symbol = usize::from(literals.decode(reader)?);
        if symbol < 256 {
            if output.len() >= limit {
                return Err(ZlibError("decompressed data exceeds its limit"));
            }
            output.push(symbol as u8);
            continue;
        }
        if symbol == 256 {
            return Ok(());
        }
        let length_index = symbol - 257;
        if length_index >= LENGTH_BASE.len() {
            return Err(ZlibError("invalid length symbol"));
        }
        let length = usize::from(LENGTH_BASE[length_index])
            + reader.bits(u32::from(LENGTH_EXTRA[length_index]))? as usize;
        let distance_index = usize::from(distances.decode(reader)?);
        if distance_index >= DISTANCE_BASE.len() {
            return Err(ZlibError("invalid distance symbol"));
        }
        let distance = usize::from(DISTANCE_BASE[distance_index])
            + reader.bits(u32::from(DISTANCE_EXTRA[distance_index]))? as usize;
        if distance > output.len() {
            return Err(ZlibError("distance reaches before the stream start"));
        }
        if output.len() + length > limit {
            return Err(ZlibError("decompressed data exceeds its limit"));
        }
        let start = output.len() - distance;
        for offset in 0..length {
            let byte = output[start + offset];
            output.push(byte);
        }
    }
}

/// Inflate one raw DEFLATE stream, refusing output larger than `limit` bytes.
/// Returns the output and the number of input bytes consumed.
pub fn inflate_raw(input: &[u8], limit: usize) -> Result<(Vec<u8>, usize)> {
    let mut reader = BitReader::new(input);
    let mut output = Vec::new();
    loop {
        let last = reader.bits(1)? == 1;
        match reader.bits(2)? {
            0 => {
                reader.align_to_byte();
                let header = reader.take_bytes(4)?;
                let length = u16::from_le_bytes([header[0], header[1]]);
                let complement = u16::from_le_bytes([header[2], header[3]]);
                if length != !complement {
                    return Err(ZlibError("stored block length check failed"));
                }
                if output.len() + usize::from(length) > limit {
                    return Err(ZlibError("decompressed data exceeds its limit"));
                }
                output.extend_from_slice(reader.take_bytes(usize::from(length))?);
            }
            1 => {
                let (literals, distances) = fixed_tables()?;
                inflate_codes(&mut reader, &mut output, limit, &literals, &distances)?;
            }
            2 => {
                let (literals, distances) = dynamic_tables(&mut reader)?;
                inflate_codes(&mut reader, &mut output, limit, &literals, &distances)?;
            }
            _ => return Err(ZlibError("invalid block type")),
        }
        if last {
            return Ok((output, reader.position));
        }
    }
}

/// Inflate a complete zlib stream (header, DEFLATE data, Adler-32), at most `limit` bytes.
pub fn decompress(input: &[u8], limit: usize) -> Result<Vec<u8>> {
    if input.len() < 6 {
        return Err(ZlibError("zlib stream is too short"));
    }
    let (method, flags) = (input[0], input[1]);
    if method & 0x0F != 8
        || method >> 4 > 7
        || (u16::from(method) * 256 + u16::from(flags)) % 31 != 0
    {
        return Err(ZlibError("invalid zlib header"));
    }
    if flags & 0x20 != 0 {
        return Err(ZlibError("zlib preset dictionaries are not supported"));
    }
    let (output, consumed) = inflate_raw(&input[2..], limit)?;
    let trailer = input
        .get(2 + consumed..2 + consumed + 4)
        .ok_or(ZlibError("zlib stream has no Adler-32 trailer"))?;
    let expected = u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    if adler32(&output) != expected {
        return Err(ZlibError("zlib Adler-32 check failed"));
    }
    Ok(output)
}

struct BitWriter {
    output: Vec<u8>,
    bit_buffer: u64,
    bit_count: u32,
}

impl BitWriter {
    fn write(&mut self, value: u32, count: u32) {
        self.bit_buffer |= u64::from(value) << self.bit_count;
        self.bit_count += count;
        while self.bit_count >= 8 {
            self.output.push(self.bit_buffer as u8);
            self.bit_buffer >>= 8;
            self.bit_count -= 8;
        }
    }

    /// Huffman codes are defined most-significant bit first.
    fn write_code(&mut self, code: u32, length: u32) {
        let mut reversed = 0u32;
        for bit in 0..length {
            reversed |= ((code >> bit) & 1) << (length - 1 - bit);
        }
        self.write(reversed, length);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            self.output.push(self.bit_buffer as u8);
        }
        self.output
    }
}

fn write_fixed_literal(writer: &mut BitWriter, symbol: u32) {
    match symbol {
        0..=143 => writer.write_code(0x30 + symbol, 8),
        144..=255 => writer.write_code(0x190 + symbol - 144, 9),
        256..=279 => writer.write_code(symbol - 256, 7),
        _ => writer.write_code(0xC0 + symbol - 280, 8),
    }
}

fn write_match(writer: &mut BitWriter, length: usize, distance: usize) {
    let length_index = LENGTH_BASE
        .iter()
        .rposition(|base| usize::from(*base) <= length)
        .unwrap_or(0);
    write_fixed_literal(writer, 257 + length_index as u32);
    writer.write(
        (length - usize::from(LENGTH_BASE[length_index])) as u32,
        u32::from(LENGTH_EXTRA[length_index]),
    );
    let distance_index = DISTANCE_BASE
        .iter()
        .rposition(|base| usize::from(*base) <= distance)
        .unwrap_or(0);
    writer.write_code(distance_index as u32, 5);
    writer.write(
        (distance - usize::from(DISTANCE_BASE[distance_index])) as u32,
        u32::from(DISTANCE_EXTRA[distance_index]),
    );
}

const WINDOW: usize = 32 * 1024;
const HASH_SIZE: usize = 1 << 15;
const MAX_CHAIN: usize = 64;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;

fn hash3(bytes: &[u8]) -> usize {
    let value = u32::from(bytes[0]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[2]);
    (value.wrapping_mul(0x9E37_79B1) >> 17) as usize & (HASH_SIZE - 1)
}

/// Compress `input` as one zlib stream (a single fixed-Huffman DEFLATE block).
pub fn compress(input: &[u8]) -> Vec<u8> {
    let mut writer = BitWriter {
        output: vec![0x78, 0x01],
        bit_buffer: 0,
        bit_count: 0,
    };
    writer.write(1, 1); // final block
    writer.write(1, 2); // fixed Huffman codes
    let mut head = vec![usize::MAX; HASH_SIZE];
    let mut previous = vec![usize::MAX; WINDOW];
    let mut position = 0;
    let insert = |head: &mut Vec<usize>, previous: &mut Vec<usize>, at: usize| {
        if at + MIN_MATCH <= input.len() {
            let hash = hash3(&input[at..]);
            previous[at % WINDOW] = head[hash];
            head[hash] = at;
        }
    };
    while position < input.len() {
        let (mut best_length, mut best_distance) = (0, 0);
        if position + MIN_MATCH <= input.len() {
            let mut candidate = head[hash3(&input[position..])];
            let limit = (input.len() - position).min(MAX_MATCH);
            let mut chain = 0;
            while candidate != usize::MAX && position - candidate <= WINDOW && chain < MAX_CHAIN {
                let length = input[candidate..]
                    .iter()
                    .zip(&input[position..position + limit])
                    .take_while(|(left, right)| left == right)
                    .count();
                if length > best_length {
                    best_length = length;
                    best_distance = position - candidate;
                    if length == limit {
                        break;
                    }
                }
                let next = previous[candidate % WINDOW];
                if next == usize::MAX || next >= candidate {
                    break;
                }
                candidate = next;
                chain += 1;
            }
        }
        if best_length >= MIN_MATCH {
            write_match(&mut writer, best_length, best_distance);
            for at in position..position + best_length {
                insert(&mut head, &mut previous, at);
            }
            position += best_length;
        } else {
            write_fixed_literal(&mut writer, u32::from(input[position]));
            insert(&mut head, &mut previous, position);
            position += 1;
        }
    }
    write_fixed_literal(&mut writer, 256);
    let mut output = writer.finish();
    output.extend_from_slice(&adler32(input).to_be_bytes());
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_and_adler32_match_published_check_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert_eq!(crc32_update(crc32(b"1234"), b"56789"), 0xCBF4_3926);
    }

    #[test]
    fn round_trips_repetitive_and_incompressible_data() {
        let mut noise = Vec::new();
        let mut state = 0x1234_5678u32;
        for _ in 0..70_000 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            noise.push((state >> 16) as u8);
        }
        let flat = vec![200u8; 200_000];
        let mixed: Vec<u8> = (0..100_000u32).map(|i| ((i / 7) % 251) as u8).collect();
        for sample in [&noise, &flat, &mixed, &Vec::new(), &vec![1u8]] {
            let packed = compress(sample);
            assert_eq!(&decompress(&packed, sample.len()).unwrap(), sample);
        }
        assert!(compress(&flat).len() < 2_000, "long runs must compress");
    }

    #[test]
    fn decodes_streams_from_the_reference_zlib_library() {
        // Python `zlib.compress(b"The quick brown fox jumps over the lazy dog. The five
        // boxing wizards jump quickly. " * 2, 9)`: a dynamic-Huffman block.
        let dynamic = [
            0x78, 0xda, 0xad, 0x8c, 0xd9, 0x11, 0x80, 0x20, 0x14, 0xc4, 0x5a, 0xd9, 0x0a, 0xac,
            0x86, 0x06, 0x40, 0x0e, 0x51, 0xe4, 0x29, 0xc8, 0x59, 0xbd, 0x8c, 0xb4, 0xe0, 0x67,
            0x66, 0xb3, 0x61, 0x9b, 0xc2, 0x9d, 0xec, 0x7a, 0x40, 0x04, 0x2a, 0x1e, 0x9a, 0x2a,
            0xf6, 0x74, 0x5e, 0x11, 0x94, 0x55, 0xc0, 0x33, 0x66, 0xc7, 0x7b, 0x83, 0x24, 0xb3,
            0x80, 0x0d, 0xd2, 0x36, 0x2b, 0x08, 0xaa, 0xd6, 0x1b, 0x14, 0xdb, 0x79, 0x90, 0xf1,
            0x3b, 0xcc, 0x8a, 0x6b, 0xd3, 0xfa, 0x39, 0xf9, 0x02, 0xb1, 0x1c, 0x3c, 0x53,
        ];
        let text =
            b"The quick brown fox jumps over the lazy dog. The five boxing wizards jump quickly. ";
        assert_eq!(decompress(&dynamic, 1 << 20).unwrap(), text.repeat(2));
        // Python `zlib.compress(b"aaa...g" * 2, 9)` with skewed runs: a fixed-Huffman block.
        let fixed = [
            0x78, 0xda, 0x4b, 0x4c, 0xc4, 0x07, 0x92, 0x70, 0x82, 0x64, 0x74, 0x90, 0x82, 0x00,
            0xa9, 0x10, 0x90, 0x96, 0x96, 0x96, 0x9e, 0x48, 0x5b, 0xe3, 0x01, 0x2b, 0xb4, 0x49,
            0x1b,
        ];
        let mut runs = Vec::new();
        for (byte, count) in [
            (b'a', 30),
            (b'b', 26),
            (b'c', 17),
            (b'd', 11),
            (b'e', 7),
            (b'f', 3),
            (b'g', 1),
        ] {
            runs.extend(std::iter::repeat_n(byte, count));
        }
        assert_eq!(decompress(&fixed, 1 << 20).unwrap(), runs.repeat(2));
        // Python `zlib.compress(b"abc", 0)` (stored block).
        let stored = [
            0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, 0x61, 0x62, 0x63, 0x02, 0x4d, 0x01, 0x27,
        ];
        assert_eq!(decompress(&stored, 3).unwrap(), b"abc");
    }

    #[test]
    fn decodes_a_dynamic_block_with_a_full_code_length_alphabet() {
        // Python `zlib.compress(text, 9)` for the text below: its code-length code uses
        // distinct lengths for symbols 0, 7 and 8, so a wrong permutation cannot pass.
        let stream = [
            0x78, 0xda, 0x3d, 0xd1, 0xc1, 0x11, 0x85, 0x30, 0x08, 0x04, 0xd0, 0x96, 0x16, 0x08,
            0x04, 0xc6, 0x93, 0x0d, 0x58, 0xcf, 0x3f, 0x58, 0xfc, 0x0f, 0x24, 0x78, 0x92, 0xc9,
            0x90, 0xe7, 0xba, 0x02, 0xc0, 0x7b, 0x5f, 0x00, 0xc9, 0xfb, 0xfc, 0xd6, 0x53, 0xf9,
            0xbd, 0x7f, 0x6b, 0x20, 0x9a, 0xeb, 0x20, 0x27, 0x86, 0xe7, 0x51, 0x8e, 0xc2, 0xfa,
            0x3e, 0x17, 0x86, 0xe5, 0xc9, 0x05, 0x93, 0xda, 0xb9, 0xe0, 0x52, 0xb7, 0xea, 0xbe,
            0xd5, 0xb5, 0x5c, 0x86, 0xa4, 0xac, 0xd3, 0x4a, 0xf6, 0xa9, 0x5b, 0x66, 0xc8, 0x91,
            0x55, 0x47, 0xcb, 0x21, 0x94, 0xb2, 0x2c, 0x31, 0xe5, 0x69, 0xb6, 0x65, 0xe6, 0x71,
            0xe4, 0x09, 0x6d, 0x99, 0x49, 0x53, 0x9e, 0xc3, 0x4b, 0x16, 0xc2, 0x96, 0x3d, 0xb4,
            0x65, 0x44, 0xcb, 0x34, 0x22, 0x65, 0x27, 0x2e, 0x59, 0x31, 0x5a, 0xee, 0xcc, 0x61,
            0xd2, 0xf2, 0x94, 0x9d, 0x99, 0x63, 0xcb, 0x4a, 0xa7, 0x8d, 0x88, 0x23, 0xaf, 0x95,
            0x2f, 0xf3, 0x44, 0xc9, 0x61, 0x25, 0x7b, 0xc5, 0xc9, 0x81, 0xed, 0xc8, 0x2e, 0x68,
            0xd9, 0xad, 0x7a, 0x0e, 0xda, 0x6d, 0xac, 0xc2, 0x8f, 0x8c, 0x96, 0x79, 0x7c, 0xf2,
            0xc8, 0x8a, 0x56, 0x0c, 0x8f, 0x2d, 0xaf, 0xe5, 0x92, 0x31, 0x3a, 0xb3, 0xe0, 0xeb,
            0x59, 0xf3, 0xfd, 0x29, 0x73, 0xc9, 0xac, 0x73, 0xcb, 0xc6, 0xdd, 0x06, 0xce, 0xa7,
            0xa6, 0xbc, 0x84, 0xcc, 0xec, 0xfb, 0x0f, 0xca, 0xfe, 0xf4, 0x8c, 0x47, 0x2d, 0xbb,
            0x1f, 0xf9, 0x0f, 0xeb, 0xb1, 0xa3, 0xd5,
        ];
        let text: String = (0..60u32)
            .map(|i| {
                let letter = char::from(b'A' + ((i * 13) % 26) as u8);
                format!(
                    "{:04}|{letter}{};",
                    (i * i * 13) % 997,
                    "x".repeat((i % 5) as usize)
                )
            })
            .collect();
        assert_eq!(decompress(&stream, 1 << 20).unwrap(), text.as_bytes());
    }

    #[test]
    fn refuses_corrupt_truncated_and_oversized_streams() {
        let packed = compress(&[7u8; 5_000]);
        assert!(decompress(&packed, 4_999).is_err(), "limit must hold");
        assert!(decompress(&packed[..packed.len() - 1], 5_000).is_err());
        let mut bad_adler = packed.clone();
        let last = bad_adler.len() - 1;
        bad_adler[last] ^= 1;
        assert!(decompress(&bad_adler, 5_000).is_err());
        assert!(decompress(&[0x78, 0x9c, 0xff, 0xff, 0xff, 0xff], 10).is_err());
        assert!(decompress(&[0x79, 0x9c, 0, 0, 0, 0], 10).is_err());
    }
}
