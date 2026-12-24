//! Versioned native draw lists (Draw-list ABI 3, #214) and their C builder ABI.
//!
//! GPL-3.0-or-later.
//!
//! A draw list is a self-contained little-endian byte buffer that a thin native
//! painter in the patched runtime paints without calling back into Python. Rust
//! authors and validates the whole list; the C++ painter only re-checks memory
//! safety and clip balance before it touches the GPU. See
//! `docs/NATIVE_PAINTER.md` for the painter, publication and measurement contract.
//!
//! Layout (all fields little-endian, 4-byte aligned):
//!
//! ```text
//! header  32 bytes  "NWDL" | version u32 | record_count u32 | arena_bytes u32 |
//!                   width u32 | height u32 | stage u32 | reserved u32 (0)
//! records 48 bytes  op u32 | font u32 | offset u32 | count u32 | f32[8]
//! arena             text UTF-8 bytes and f32 vertex pairs, zero-padded to 4
//! ```
//!
//! `width`/`height` are the native pixel size of the window the list was authored
//! for; a painter never paints a list into a window of another size (fail closed).
//! `stage` 0 paints before host overlay callbacks, 1 after them.
//!
//! Ops (`f` = the record's f32 array):
//! * 1 CLIP_PUSH  `f[0..4]` = integral x, y, w, h (w, h >= 0); intersects the parent.
//! * 2 CLIP_POP   pops one clip; every push must be popped by the end of the list.
//! * 3 RECT       `f[0..4]` = x0, y0, x1, y1; `f[4..8]` = RGBA.
//! * 4 TRIS       arena `offset`/`count` vertices (multiple of 3); `f[4..8]` = RGBA.
//! * 5 LINES      arena `offset`/`count` vertices (even); `f[4..8]` = RGBA.
//! * 6 TEXT       arena `offset`/`count` UTF-8 bytes, `font` = BLF font id,
//!   `f[0..2]` = integral baseline x, y (rounded half-to-even like the host's
//!   `round`), `f[2]` = size, `f[4..8]` = RGBA.
//! * 7 IMAGE      (ABI 2) `count` = image id (nonzero, registered with the painter),
//!   `font` = image flags (`IMAGE_*`), `f[0..4]` = x0, y0, x1, y1 of a textured quad,
//!   `f[4..8]` = u0, v0, u1, v1. Drawn as a triangle fan (x0,y0) (x1,y0) (x1,y1) (x0,y1).
//! * 8 BLEND      (ABI 2) `font` = 0 no blending, 1 alpha blending. Lists start with
//!   alpha blending; text drawing leaves blending off, exactly like the host painter,
//!   so a producer records every blend change the immediate painter made.
//! * 9 TEXT_RAW   (ABI 3) as TEXT, but the baseline is NOT rounded: the producer
//!   positioned BLF directly with a fractional pen, which BLF keeps.
//! * 10 TEXT_CLIP (ABI 3) `font` = BLF font id, `count` = 1 enable / 0 disable BLF's
//!   glyph clipping for that font, `f[0..4]` = the clip rectangle xmin, ymin, xmax, ymax
//!   (BLF truncates them to integers). Mirrors `blf.enable(CLIPPING)` + `blf.clipping`;
//!   a painter disables clipping again on every font it enabled once the list ends.
//! * 11 PROJECTED (ABI 4) world-space geometry projected by the painter exactly as the
//!   host's control-point shader does: the arena holds the 4x4 `persmat` (16 `f32`,
//!   column-major as the host uniform receives it) followed by `count` vertices of
//!   `PROJECTED_STRIDE` `f32` (x, y, z, pixel offset x, y, dash phase). `font` = 0
//!   triangles (`count` a multiple of 3) or 1 line segments (even `count`);
//!   `f[0..4]` = RGBA, `f[4]` = dash, `f[5]` = gap (pixels; 0 = solid), `f[6..8]` = 0.
//!   The target size is the shader's `viewport`.
//! * 12 LINE_WIDTH (ABI 4) `f[0]` = line width in pixels for later LINES/PROJECTED
//!   lines (0 < w <= `MAX_LINE_WIDTH`); the painter restores the host's width after.
//!   IMAGE flag `IMAGE_SCENE_LINEAR` (ABI 3, alone) draws a scene-linear image through
//!   the host's `IMAGE_SCENE_LINEAR_TO_REC709_SRGB` shader instead of `IMAGE`.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

pub const MAGIC: [u8; 4] = *b"NWDL";
pub const VERSION: u32 = 4;
pub const HEADER_BYTES: usize = 32;
pub const RECORD_BYTES: usize = 48;
pub const MAX_RECORDS: usize = 65_536;
pub const MAX_ARENA_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_CLIP_DEPTH: usize = 16;
pub const MAX_FONT_ID: u32 = 63;
pub const MAX_FONT_SIZE: f32 = 1000.0;
pub const MAX_EXTENT: u32 = 65_536;
const MAX_HANDLES: usize = 1024;

pub const OP_CLIP_PUSH: u32 = 1;
pub const OP_CLIP_POP: u32 = 2;
pub const OP_RECT: u32 = 3;
pub const OP_TRIS: u32 = 4;
pub const OP_LINES: u32 = 5;
pub const OP_TEXT: u32 = 6;
pub const OP_IMAGE: u32 = 7;
pub const OP_BLEND: u32 = 8;
pub const OP_TEXT_RAW: u32 = 9;
pub const OP_TEXT_CLIP: u32 = 10;
pub const OP_PROJECTED: u32 = 11;
pub const OP_LINE_WIDTH: u32 = 12;
/// OURS (native host only): `font` 1 draws the following LINES and TRIS anti-aliased
/// (today's ui.py `SMOOTH_LINES` line shader), 0 back to the pixel raster rule.
pub const OP_LINE_SMOOTH: u32 = 13;
/// Floats per PROJECTED vertex: world x, y, z, pixel offset x, y, dash phase.
pub const PROJECTED_STRIDE: usize = 6;
/// Upper bound of a LINE_WIDTH record (pixels).
pub const MAX_LINE_WIDTH: f32 = 64.0;
pub const MAX_IMAGE_ID: u32 = 65_535;
/// IMAGE flags: the icon tone shader instead of the stock image shader ...
pub const IMAGE_TONE: u32 = 1;
/// ... with its dark-theme contrast ...
pub const IMAGE_DARK: u32 = 2;
/// ... and its unavailable (grey, translucent) treatment. Only valid with TONE.
pub const IMAGE_UNAVAILABLE: u32 = 4;
/// A scene-linear image drawn through the colour-managed image shader (ABI 3).
pub const IMAGE_SCENE_LINEAR: u32 = 8;
const IMAGE_FLAGS: u32 = IMAGE_TONE | IMAGE_DARK | IMAGE_UNAVAILABLE;

/// Status codes shared by the builder ABI and `validate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawListError {
    /// Bad argument: non-finite value, bad size/count, invalid UTF-8, bad pointer.
    BadArg = 1,
    /// Unknown or already consumed builder handle.
    Handle = 2,
    /// A record, arena, depth or handle bound was exceeded.
    Bound = 3,
    /// Poisoned internal registry.
    Internal = 4,
    /// The caller's output buffer is too small; the builder is retained.
    Small = 5,
    /// Unbalanced clip stack (pop of an empty stack or pushes left open).
    Unbalanced = 6,
    /// Malformed buffer: header, record or arena reference is inconsistent.
    Malformed = 7,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Record {
    op: u32,
    font: u32,
    offset: u32,
    count: u32,
    f: [f32; 8],
}

/// A draw-list under construction. Any invalid operation latches an error;
/// `finish` then fails with it, so a partly valid list is never published.
#[derive(Debug)]
pub struct DrawList {
    width: u32,
    height: u32,
    stage: u32,
    records: Vec<Record>,
    arena: Vec<u8>,
    depth: usize,
    error: Option<DrawListError>,
    /// OURS (native host chrome): drop an item with a bad argument instead of latching.
    skip_bad: bool,
    skipped: u32,
}

fn image_args_ok(image: u32, flags: u32) -> bool {
    (1..=MAX_IMAGE_ID).contains(&image)
        && (flags == IMAGE_SCENE_LINEAR
            || (flags & !IMAGE_FLAGS == 0 && (flags & IMAGE_TONE != 0 || flags == 0)))
}

fn finite(values: &[f64]) -> bool {
    values
        .iter()
        .all(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
}

fn rgba(color: [f64; 4]) -> [f32; 4] {
    color.map(|c| c as f32)
}

impl DrawList {
    pub fn new(width: u32, height: u32, stage: u32) -> Result<Self, DrawListError> {
        if width == 0 || height == 0 || width > MAX_EXTENT || height > MAX_EXTENT || stage > 1 {
            return Err(DrawListError::BadArg);
        }
        Ok(Self {
            width,
            height,
            stage,
            records: Vec::new(),
            arena: Vec::new(),
            depth: 0,
            error: None,
            skip_bad: false,
            skipped: 0,
        })
    }

    /// Lenient mode (OURS, native host chrome): an item whose arguments are invalid
    /// (`BadArg`) is left out and counted instead of failing the whole list, so one bad
    /// element never blanks every panel. Bounds and clip balance still fail closed;
    /// a bad clip rectangle is clamped so its pop stays balanced.
    pub fn skip_invalid_items(&mut self, on: bool) {
        self.skip_bad = on;
    }

    /// Items dropped by lenient mode so far.
    pub fn skipped(&self) -> u32 {
        self.skipped
    }

    fn fail(&mut self, error: DrawListError) -> Result<(), DrawListError> {
        if self.skip_bad && error == DrawListError::BadArg && self.error.is_none() {
            self.skipped = self.skipped.saturating_add(1);
            return Ok(());
        }
        self.error.get_or_insert(error);
        Err(error)
    }

    fn push(&mut self, record: Record, payload: &[u8]) -> Result<(), DrawListError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.records.len() >= MAX_RECORDS
            || self.arena.len() + payload.len().next_multiple_of(4) > MAX_ARENA_BYTES
        {
            return self.fail(DrawListError::Bound);
        }
        let mut record = record;
        if !payload.is_empty() {
            record.offset = self.arena.len() as u32;
            self.arena.extend_from_slice(payload);
            self.arena.resize(self.arena.len().next_multiple_of(4), 0);
        }
        self.records.push(record);
        Ok(())
    }

    pub fn clip_push(&mut self, x: i32, y: i32, w: i32, h: i32) -> Result<(), DrawListError> {
        let lim = (MAX_EXTENT * 4) as i32;
        let bad = w < 0
            || [x, y, w, h]
                .iter()
                .any(|v| v.unsigned_abs() > MAX_EXTENT * 4);
        let (x, y, w, h) = if bad && self.skip_bad && self.error.is_none() {
            self.skipped = self.skipped.saturating_add(1);
            (
                x.clamp(-lim, lim),
                y.clamp(-lim, lim),
                w.clamp(0, lim),
                h.clamp(0, lim),
            )
        } else {
            (x, y, w, h)
        };
        if w < 0
            || h < 0
            || [x, y, w, h]
                .iter()
                .any(|v| v.unsigned_abs() > MAX_EXTENT * 4)
        {
            return self.fail(DrawListError::BadArg);
        }
        if self.depth >= MAX_CLIP_DEPTH {
            return self.fail(DrawListError::Bound);
        }
        let f = [x as f32, y as f32, w as f32, h as f32, 0.0, 0.0, 0.0, 0.0];
        self.push(
            Record {
                op: OP_CLIP_PUSH,
                f,
                ..Record::default()
            },
            &[],
        )?;
        self.depth += 1;
        Ok(())
    }

    pub fn clip_pop(&mut self) -> Result<(), DrawListError> {
        if self.depth == 0 {
            return self.fail(DrawListError::Unbalanced);
        }
        self.push(
            Record {
                op: OP_CLIP_POP,
                ..Record::default()
            },
            &[],
        )?;
        self.depth -= 1;
        Ok(())
    }

    pub fn rect(&mut self, rect: [f64; 4], color: [f64; 4]) -> Result<(), DrawListError> {
        if !finite(&rect) || !finite(&color) {
            return self.fail(DrawListError::BadArg);
        }
        let c = rgba(color);
        let f = [
            rect[0] as f32,
            rect[1] as f32,
            rect[2] as f32,
            rect[3] as f32,
            c[0],
            c[1],
            c[2],
            c[3],
        ];
        self.push(
            Record {
                op: OP_RECT,
                f,
                ..Record::default()
            },
            &[],
        )
    }

    fn vertices(&mut self, op: u32, xy: &[f32], color: [f64; 4]) -> Result<(), DrawListError> {
        let count = xy.len() / 2;
        let group = if op == OP_TRIS { 3 } else { 2 };
        if !xy.len().is_multiple_of(2)
            || count == 0
            || !count.is_multiple_of(group)
            || !xy.iter().all(|v| v.is_finite())
            || !finite(&color)
        {
            return self.fail(DrawListError::BadArg);
        }
        let c = rgba(color);
        let mut payload = Vec::with_capacity(xy.len() * 4);
        for v in xy {
            payload.extend_from_slice(&v.to_le_bytes());
        }
        let f = [0.0, 0.0, 0.0, 0.0, c[0], c[1], c[2], c[3]];
        self.push(
            Record {
                op,
                count: count as u32,
                f,
                ..Record::default()
            },
            &payload,
        )
    }

    pub fn tris(&mut self, xy: &[f32], color: [f64; 4]) -> Result<(), DrawListError> {
        self.vertices(OP_TRIS, xy, color)
    }

    pub fn lines(&mut self, xy: &[f32], color: [f64; 4]) -> Result<(), DrawListError> {
        self.vertices(OP_LINES, xy, color)
    }

    /// Text at a baseline. `x`/`y` are rounded half-to-even, exactly like the host
    /// language's `round()` that the immediate-mode painter applied.
    pub fn text(
        &mut self,
        x: f64,
        y: f64,
        size: f64,
        font: u32,
        color: [f64; 4],
        utf8: &[u8],
    ) -> Result<(), DrawListError> {
        self.text_at(x, y, size, font, color, utf8, true)
    }

    /// Text at an unrounded baseline (TEXT_RAW): a direct BLF pen position.
    pub fn text_raw(
        &mut self,
        x: f64,
        y: f64,
        size: f64,
        font: u32,
        color: [f64; 4],
        utf8: &[u8],
    ) -> Result<(), DrawListError> {
        self.text_at(x, y, size, font, color, utf8, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn text_at(
        &mut self,
        x: f64,
        y: f64,
        size: f64,
        font: u32,
        color: [f64; 4],
        utf8: &[u8],
        rounded: bool,
    ) -> Result<(), DrawListError> {
        if !finite(&[x, y, size])
            || !finite(&color)
            || size <= 0.0
            || size as f32 > MAX_FONT_SIZE
            || font > MAX_FONT_ID
            || utf8.len() > MAX_TEXT_BYTES
            || std::str::from_utf8(utf8).is_err()
            || utf8.contains(&0)
        {
            return self.fail(DrawListError::BadArg);
        }
        if utf8.is_empty() {
            // Drawing an empty string paints nothing; record nothing either.
            return match self.error {
                Some(error) => Err(error),
                None => Ok(()),
            };
        }
        let (rx, ry) = if rounded {
            (x.round_ties_even(), y.round_ties_even())
        } else {
            (x, y)
        };
        if rx.abs() > 16_777_216.0 || ry.abs() > 16_777_216.0 {
            return self.fail(DrawListError::BadArg);
        }
        let c = rgba(color);
        let f = [
            rx as f32,
            ry as f32,
            size as f32,
            0.0,
            c[0],
            c[1],
            c[2],
            c[3],
        ];
        let record = Record {
            op: if rounded { OP_TEXT } else { OP_TEXT_RAW },
            font,
            count: utf8.len() as u32,
            f,
            ..Record::default()
        };
        self.push(record, utf8)
    }

    /// A textured quad of a registered image (`image` nonzero) with uv rectangle `uv`.
    pub fn image(
        &mut self,
        rect: [f64; 4],
        uv: [f64; 4],
        image: u32,
        flags: u32,
    ) -> Result<(), DrawListError> {
        if !finite(&rect) || !finite(&uv) || !image_args_ok(image, flags) {
            return self.fail(DrawListError::BadArg);
        }
        let f = [
            rect[0], rect[1], rect[2], rect[3], uv[0], uv[1], uv[2], uv[3],
        ]
        .map(|v| v as f32);
        self.push(
            Record {
                op: OP_IMAGE,
                font: flags,
                count: image,
                f,
                ..Record::default()
            },
            &[],
        )
    }

    /// Record a blend-state change (`alpha` false = blending off).
    pub fn blend(&mut self, alpha: bool) -> Result<(), DrawListError> {
        self.push(
            Record {
                op: OP_BLEND,
                font: u32::from(alpha),
                ..Record::default()
            },
            &[],
        )
    }

    /// Enable (with rectangle `rect`) or disable BLF glyph clipping for `font`.
    pub fn text_clip(
        &mut self,
        font: u32,
        enabled: bool,
        rect: [f64; 4],
    ) -> Result<(), DrawListError> {
        if font > MAX_FONT_ID || !finite(&rect) {
            return self.fail(DrawListError::BadArg);
        }
        let f = [rect[0], rect[1], rect[2], rect[3], 0.0, 0.0, 0.0, 0.0].map(|v| v as f32);
        self.push(
            Record {
                op: OP_TEXT_CLIP,
                font,
                count: u32::from(enabled),
                f,
                ..Record::default()
            },
            &[],
        )
    }

    /// World-space TRIS (`lines` false) or LINES projected with `persmat` (column-major),
    /// `vertices` = `PROJECTED_STRIDE` floats each; `dash`/`gap` 0 draws solid.
    pub fn projected(
        &mut self,
        lines: bool,
        persmat: &[f32; 16],
        vertices: &[f32],
        color: [f64; 4],
        dash: f64,
        gap: f64,
    ) -> Result<(), DrawListError> {
        let count = vertices.len() / PROJECTED_STRIDE;
        let group = if lines { 2 } else { 3 };
        if !vertices.len().is_multiple_of(PROJECTED_STRIDE)
            || count == 0
            || !count.is_multiple_of(group)
            || !vertices.iter().chain(persmat.iter()).all(|v| v.is_finite())
            || !finite(&color)
            || !finite(&[dash, gap])
            || dash < 0.0
            || gap < 0.0
        {
            return self.fail(DrawListError::BadArg);
        }
        let c = rgba(color);
        let mut payload = Vec::with_capacity((16 + vertices.len()) * 4);
        for v in persmat.iter().chain(vertices.iter()) {
            payload.extend_from_slice(&v.to_le_bytes());
        }
        let f = [c[0], c[1], c[2], c[3], dash as f32, gap as f32, 0.0, 0.0];
        self.push(
            Record {
                op: OP_PROJECTED,
                font: u32::from(lines),
                count: count as u32,
                f,
                ..Record::default()
            },
            &payload,
        )
    }

    /// Anti-aliased (`true`) or pixel-raster lines and triangles for what follows.
    pub fn line_smooth(&mut self, on: bool) -> Result<(), DrawListError> {
        self.push(
            Record {
                op: OP_LINE_SMOOTH,
                font: u32::from(on),
                ..Record::default()
            },
            &[],
        )
    }

    /// Line width (pixels) for the lines that follow.
    pub fn line_width(&mut self, width: f64) -> Result<(), DrawListError> {
        if !(width.is_finite() && width > 0.0 && width as f32 <= MAX_LINE_WIDTH) {
            return self.fail(DrawListError::BadArg);
        }
        self.push(
            Record {
                op: OP_LINE_WIDTH,
                f: [width as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..Record::default()
            },
            &[],
        )
    }

    /// Exact encoded size of `finish`.
    pub fn encoded_len(&self) -> usize {
        HEADER_BYTES + self.records.len() * RECORD_BYTES + self.arena.len()
    }

    pub fn finish(&self) -> Result<Vec<u8>, DrawListError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.depth != 0 {
            return Err(DrawListError::Unbalanced);
        }
        let mut out = Vec::with_capacity(self.encoded_len());
        out.extend_from_slice(&MAGIC);
        for word in [
            VERSION,
            self.records.len() as u32,
            self.arena.len() as u32,
            self.width,
            self.height,
            self.stage,
            0,
        ] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for r in &self.records {
            for word in [r.op, r.font, r.offset, r.count] {
                out.extend_from_slice(&word.to_le_bytes());
            }
            for v in r.f {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.arena);
        debug_assert_eq!(validate(&out).map(|s| s.records), Ok(self.records.len()));
        Ok(out)
    }
}

/// Facts about a valid list, for tests and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub records: usize,
    pub width: u32,
    pub height: u32,
    pub stage: u32,
    pub max_depth: usize,
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn float(bytes: &[u8], at: usize) -> f32 {
    f32::from_bits(word(bytes, at))
}

/// Full semantic validation of an encoded list: the contract the C++ painter's
/// thinner memory-safety check relies on the producer having enforced.
pub fn validate(bytes: &[u8]) -> Result<Summary, DrawListError> {
    use DrawListError::{BadArg, Malformed, Unbalanced};
    if bytes.len() < HEADER_BYTES || bytes[0..4] != MAGIC || word(bytes, 4) != VERSION {
        return Err(Malformed);
    }
    let records = word(bytes, 8) as usize;
    let arena_bytes = word(bytes, 12) as usize;
    let (width, height, stage) = (word(bytes, 16), word(bytes, 20), word(bytes, 24));
    if records > MAX_RECORDS
        || arena_bytes > MAX_ARENA_BYTES
        || !arena_bytes.is_multiple_of(4)
        || word(bytes, 28) != 0
        || width == 0
        || height == 0
        || width > MAX_EXTENT
        || height > MAX_EXTENT
        || stage > 1
        || bytes.len() != HEADER_BYTES + records * RECORD_BYTES + arena_bytes
    {
        return Err(Malformed);
    }
    let arena = &bytes[HEADER_BYTES + records * RECORD_BYTES..];
    let (mut depth, mut max_depth) = (0usize, 0usize);
    for index in 0..records {
        let at = HEADER_BYTES + index * RECORD_BYTES;
        let (op, font, offset, count) = (
            word(bytes, at),
            word(bytes, at + 4),
            word(bytes, at + 8) as usize,
            word(bytes, at + 12) as usize,
        );
        let f: Vec<f32> = (0..8).map(|k| float(bytes, at + 16 + 4 * k)).collect();
        if !f.iter().all(|v| v.is_finite()) {
            return Err(BadArg);
        }
        let reference = |len: usize| -> Result<&[u8], DrawListError> {
            let end = offset.checked_add(len).ok_or(Malformed)?;
            if offset % 4 != 0 || end > arena.len() {
                return Err(Malformed);
            }
            Ok(&arena[offset..end])
        };
        match op {
            OP_CLIP_PUSH => {
                if font != 0 || offset != 0 || count != 0 {
                    return Err(Malformed);
                }
                if f[..4].iter().any(|v| v.fract() != 0.0) || f[2] < 0.0 || f[3] < 0.0 {
                    return Err(BadArg);
                }
                depth += 1;
                if depth > MAX_CLIP_DEPTH {
                    return Err(DrawListError::Bound);
                }
                max_depth = max_depth.max(depth);
            }
            OP_CLIP_POP => {
                if font != 0 || offset != 0 || count != 0 {
                    return Err(Malformed);
                }
                depth = depth.checked_sub(1).ok_or(Unbalanced)?;
            }
            OP_RECT => {
                if font != 0 || offset != 0 || count != 0 {
                    return Err(Malformed);
                }
            }
            OP_TRIS | OP_LINES => {
                let group = if op == OP_TRIS { 3 } else { 2 };
                if font != 0 || count == 0 || count % group != 0 {
                    return Err(Malformed);
                }
                let data = reference(count.checked_mul(8).ok_or(Malformed)?)?;
                if !data
                    .chunks_exact(4)
                    .all(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]).is_finite())
                {
                    return Err(BadArg);
                }
            }
            OP_TEXT | OP_TEXT_RAW => {
                if font > MAX_FONT_ID || count == 0 || count > MAX_TEXT_BYTES {
                    return Err(Malformed);
                }
                let text = reference(count)?;
                if std::str::from_utf8(text).is_err()
                    || text.contains(&0)
                    || (op == OP_TEXT && (f[0].fract() != 0.0 || f[1].fract() != 0.0))
                    || f[2] <= 0.0
                    || f[2] > MAX_FONT_SIZE
                {
                    return Err(BadArg);
                }
            }
            OP_IMAGE => {
                if offset != 0 {
                    return Err(Malformed);
                }
                if !image_args_ok(count as u32, font) {
                    return Err(BadArg);
                }
            }
            OP_BLEND => {
                if offset != 0 || count != 0 || font > 1 || f.iter().any(|v| *v != 0.0) {
                    return Err(Malformed);
                }
            }
            OP_PROJECTED => {
                let group = if font == 1 { 2 } else { 3 };
                if font > 1
                    || count == 0
                    || !count.is_multiple_of(group)
                    || f[6] != 0.0
                    || f[7] != 0.0
                {
                    return Err(Malformed);
                }
                if f[4] < 0.0 || f[5] < 0.0 {
                    return Err(BadArg);
                }
                let floats = count
                    .checked_mul(PROJECTED_STRIDE)
                    .and_then(|n| n.checked_add(16))
                    .ok_or(Malformed)?;
                let data = reference(floats.checked_mul(4).ok_or(Malformed)?)?;
                if !data
                    .chunks_exact(4)
                    .all(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_finite())
                {
                    return Err(BadArg);
                }
            }
            OP_LINE_SMOOTH => {
                if offset != 0 || count != 0 || font > 1 || f.iter().any(|v| *v != 0.0) {
                    return Err(Malformed);
                }
            }
            OP_LINE_WIDTH => {
                if offset != 0 || count != 0 || font != 0 || f[1..].iter().any(|v| *v != 0.0) {
                    return Err(Malformed);
                }
                if !(f[0] > 0.0 && f[0] <= MAX_LINE_WIDTH) {
                    return Err(BadArg);
                }
            }
            OP_TEXT_CLIP => {
                if offset != 0 || count > 1 || f[4..].iter().any(|v| *v != 0.0) {
                    return Err(Malformed);
                }
                if font > MAX_FONT_ID || f[..4].iter().any(|v| !v.is_finite()) {
                    return Err(BadArg);
                }
            }
            _ => return Err(Malformed),
        }
    }
    if depth != 0 {
        return Err(Unbalanced);
    }
    Ok(Summary {
        records,
        width,
        height,
        stage,
        max_depth,
    })
}

// ---------------------------------------------------------------------------
// C builder ABI (Draw-list ABI 2). Status 0 = OK, otherwise `DrawListError`.
// ---------------------------------------------------------------------------

struct Registry {
    next: u64,
    lists: BTreeMap<u64, DrawList>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        Mutex::new(Registry {
            next: 0,
            lists: BTreeMap::new(),
        })
    })
}

fn status(result: Result<(), DrawListError>) -> u32 {
    match result {
        Ok(()) => 0,
        Err(error) => error as u32,
    }
}

fn with_list(handle: u64, op: impl FnOnce(&mut DrawList) -> Result<(), DrawListError>) -> u32 {
    let Ok(mut reg) = registry().lock() else {
        return DrawListError::Internal as u32;
    };
    match reg.lists.get_mut(&handle) {
        Some(list) => status(op(list)),
        None => DrawListError::Handle as u32,
    }
}

#[no_mangle]
pub extern "C" fn narwhal_ui_draw_list_abi() -> u32 {
    VERSION
}

/// Begin a list for a window of `width` x `height` native pixels.
///
/// # Safety
/// `out_handle` must be a valid, aligned pointer for one `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_draw_list_begin(
    width: u32,
    height: u32,
    stage: u32,
    out_handle: *mut u64,
) -> u32 {
    if out_handle.is_null() || !(out_handle as usize).is_multiple_of(8) {
        return DrawListError::BadArg as u32;
    }
    let list = match DrawList::new(width, height, stage) {
        Ok(list) => list,
        Err(error) => return error as u32,
    };
    let Ok(mut reg) = registry().lock() else {
        return DrawListError::Internal as u32;
    };
    if reg.lists.len() >= MAX_HANDLES {
        return DrawListError::Bound as u32;
    }
    reg.next += 1;
    let handle = reg.next;
    reg.lists.insert(handle, list);
    *out_handle = handle;
    0
}

#[no_mangle]
pub extern "C" fn narwhal_ui_draw_list_clip_push(
    handle: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> u32 {
    with_list(handle, |list| list.clip_push(x, y, w, h))
}

#[no_mangle]
pub extern "C" fn narwhal_ui_draw_list_clip_pop(handle: u64) -> u32 {
    with_list(handle, DrawList::clip_pop)
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn narwhal_ui_draw_list_rect(
    handle: u64,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    r: f64,
    g: f64,
    b: f64,
    a: f64,
) -> u32 {
    with_list(handle, |list| list.rect([x0, y0, x1, y1], [r, g, b, a]))
}

unsafe fn float_slice<'a>(data: *const f32, len: usize) -> Option<&'a [f32]> {
    if data.is_null() || !(data as usize).is_multiple_of(4) || len > MAX_ARENA_BYTES / 4 {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(data, len) })
}

unsafe fn floats<'a>(xy: *const f32, count: usize) -> Option<&'a [f32]> {
    let len = count.checked_mul(2)?;
    if xy.is_null() || !(xy as usize).is_multiple_of(4) || len > MAX_ARENA_BYTES / 4 {
        return None;
    }
    Some(std::slice::from_raw_parts(xy, len))
}

/// Triangles (`vertex_count` x/y pairs, a multiple of 3) in one flat color.
///
/// # Safety
/// `xy` must be valid and aligned for `2 * vertex_count` floats.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_draw_list_tris(
    handle: u64,
    xy: *const f32,
    vertex_count: usize,
    r: f64,
    g: f64,
    b: f64,
    a: f64,
) -> u32 {
    let Some(xy) = floats(xy, vertex_count) else {
        return with_list(handle, |list| list.fail(DrawListError::BadArg));
    };
    with_list(handle, |list| list.tris(xy, [r, g, b, a]))
}

/// Line segments (`vertex_count` x/y pairs, even) in one flat color.
///
/// # Safety
/// `xy` must be valid and aligned for `2 * vertex_count` floats.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_draw_list_lines(
    handle: u64,
    xy: *const f32,
    vertex_count: usize,
    r: f64,
    g: f64,
    b: f64,
    a: f64,
) -> u32 {
    let Some(xy) = floats(xy, vertex_count) else {
        return with_list(handle, |list| list.fail(DrawListError::BadArg));
    };
    with_list(handle, |list| list.lines(xy, [r, g, b, a]))
}

/// One text run at a baseline.
///
/// # Safety
/// `utf8` must be valid for `len` bytes (may be null when `len` is 0).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_draw_list_text(
    handle: u64,
    x: f64,
    y: f64,
    size: f64,
    font: u32,
    r: f64,
    g: f64,
    b: f64,
    a: f64,
    utf8: *const u8,
    len: usize,
) -> u32 {
    let bytes: &[u8] = if len == 0 {
        &[]
    } else if utf8.is_null() || len > MAX_TEXT_BYTES {
        return with_list(handle, |list| list.fail(DrawListError::BadArg));
    } else {
        std::slice::from_raw_parts(utf8, len)
    };
    with_list(handle, |list| {
        list.text(x, y, size, font, [r, g, b, a], bytes)
    })
}

/// One text run at an unrounded baseline (ABI 3 TEXT_RAW).
///
/// # Safety
/// `utf8` must be valid for `len` bytes (may be null when `len` is 0).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_draw_list_text_raw(
    handle: u64,
    x: f64,
    y: f64,
    size: f64,
    font: u32,
    r: f64,
    g: f64,
    b: f64,
    a: f64,
    utf8: *const u8,
    len: usize,
) -> u32 {
    let bytes: &[u8] = if len == 0 {
        &[]
    } else if utf8.is_null() || len > MAX_TEXT_BYTES {
        return with_list(handle, |list| list.fail(DrawListError::BadArg));
    } else {
        std::slice::from_raw_parts(utf8, len)
    };
    with_list(handle, |list| {
        list.text_raw(x, y, size, font, [r, g, b, a], bytes)
    })
}

/// A textured quad of a painter-registered image (ABI 2).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn narwhal_ui_draw_list_image(
    handle: u64,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    u0: f64,
    v0: f64,
    u1: f64,
    v1: f64,
    image: u32,
    flags: u32,
) -> u32 {
    with_list(handle, |list| {
        list.image([x0, y0, x1, y1], [u0, v0, u1, v1], image, flags)
    })
}

/// Record a blend-state change: `mode` 0 = off, 1 = alpha (ABI 2).
#[no_mangle]
pub extern "C" fn narwhal_ui_draw_list_blend(handle: u64, mode: u32) -> u32 {
    if mode > 1 {
        return with_list(handle, |list| list.fail(DrawListError::BadArg));
    }
    with_list(handle, |list| list.blend(mode == 1))
}

/// Enable (`enabled` 1) or disable (0) BLF glyph clipping for `font` (ABI 3).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn narwhal_ui_draw_list_text_clip(
    handle: u64,
    font: u32,
    enabled: u32,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
) -> u32 {
    if enabled > 1 {
        return with_list(handle, |list| list.fail(DrawListError::BadArg));
    }
    with_list(handle, |list| {
        list.text_clip(font, enabled == 1, [x0, y0, x1, y1])
    })
}

/// World-space geometry projected like the host control-point shader (ABI 4):
/// `persmat` 16 floats column-major, `vertices` `count` x `PROJECTED_STRIDE` floats.
///
/// # Safety
/// `persmat` valid for 16 floats; `vertices` valid for `count * PROJECTED_STRIDE`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_draw_list_projected(
    handle: u64,
    lines: u32,
    persmat: *const f32,
    vertices: *const f32,
    count: usize,
    r: f64,
    g: f64,
    b: f64,
    a: f64,
    dash: f64,
    gap: f64,
) -> u32 {
    let matrix = unsafe { float_slice(persmat, 16) };
    let data = count
        .checked_mul(PROJECTED_STRIDE)
        .and_then(|n| unsafe { float_slice(vertices, n) });
    match (matrix, data) {
        (Some(m), Some(v)) if lines <= 1 => {
            let mut persmat = [0f32; 16];
            persmat.copy_from_slice(m);
            with_list(handle, |list| {
                list.projected(lines == 1, &persmat, v, [r, g, b, a], dash, gap)
            })
        }
        _ => with_list(handle, |list| list.fail(DrawListError::BadArg)),
    }
}

/// Line width in pixels for the lines that follow (ABI 4).
#[no_mangle]
pub extern "C" fn narwhal_ui_draw_list_line_width(handle: u64, width: f64) -> u32 {
    with_list(handle, |list| list.line_width(width))
}

/// Encode and consume a list. With a too-small `out` (or `out == NULL`) it
/// returns 5, writes the required length to `out_len` and keeps the builder.
/// Any other failure discards the builder: nothing partial is ever returned.
///
/// # Safety
/// `out` must be valid for `capacity` bytes; `out_len` valid and aligned.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_draw_list_finish(
    handle: u64,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> u32 {
    if out_len.is_null() || !(out_len as usize).is_multiple_of(std::mem::align_of::<usize>()) {
        return DrawListError::BadArg as u32;
    }
    let Ok(mut reg) = registry().lock() else {
        return DrawListError::Internal as u32;
    };
    let Some(list) = reg.lists.get(&handle) else {
        return DrawListError::Handle as u32;
    };
    let needed = list.encoded_len();
    if list.error.is_none() && list.depth == 0 && (out.is_null() || capacity < needed) {
        *out_len = needed;
        return DrawListError::Small as u32;
    }
    let result = list.finish();
    reg.lists.remove(&handle);
    match result {
        Ok(bytes) => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            *out_len = bytes.len();
            0
        }
        Err(error) => error as u32,
    }
}

/// Drop an unfinished builder. Unknown handles return 2.
#[no_mangle]
pub extern "C" fn narwhal_ui_draw_list_discard(handle: u64) -> u32 {
    let Ok(mut reg) = registry().lock() else {
        return DrawListError::Internal as u32;
    };
    match reg.lists.remove(&handle) {
        Some(_) => 0,
        None => DrawListError::Handle as u32,
    }
}

/// Validate an encoded list (for adapters and diagnostics).
///
/// # Safety
/// `bytes` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_draw_list_validate(bytes: *const u8, len: usize) -> u32 {
    if bytes.is_null() || len > HEADER_BYTES + MAX_RECORDS * RECORD_BYTES + MAX_ARENA_BYTES {
        return DrawListError::BadArg as u32;
    }
    match validate(std::slice::from_raw_parts(bytes, len)) {
        Ok(_) => 0,
        Err(error) => error as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: [f64; 4] = [0.1, 0.2, 0.3, 1.0];

    #[test]
    fn lenient_lists_leave_out_only_the_bad_item() {
        let mut strict = DrawList::new(800, 600, 1).unwrap();
        assert_eq!(
            strict.rect([0.0, 0.0, f64::INFINITY, 1.0], INK),
            Err(DrawListError::BadArg)
        );
        assert_eq!(strict.finish(), Err(DrawListError::BadArg));
        let mut l = DrawList::new(800, 600, 1).unwrap();
        l.skip_invalid_items(true);
        l.rect([0.0, 0.0, f64::INFINITY, 1.0], INK).unwrap();
        l.clip_push(0, 0, -5, i32::MAX).unwrap();
        l.rect([1.0, 2.0, 30.0, 40.0], INK).unwrap();
        l.clip_pop().unwrap();
        assert_eq!(l.skipped(), 2);
        let s = validate(&l.finish().unwrap()).unwrap();
        assert_eq!(s.records, 3, "clip push, good rect, clip pop");
        // Bounds still fail closed.
        assert_eq!(l.clip_pop(), Err(DrawListError::Unbalanced));
    }

    fn sample() -> DrawList {
        let mut list = DrawList::new(800, 600, 1).unwrap();
        list.rect([1.0, 2.0, 30.0, 40.0], INK).unwrap();
        list.clip_push(5, 6, 100, 50).unwrap();
        list.lines(&[0.0, 0.0, 10.0, 10.0], INK).unwrap();
        list.tris(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0], INK).unwrap();
        list.clip_pop().unwrap();
        list.text(10.5, 11.5, 13.0, 0, INK, "Print \u{2713}".as_bytes())
            .unwrap();
        list
    }

    #[test]
    fn round_trip_header_records_and_arena_are_exact() {
        let bytes = sample().finish().unwrap();
        assert_eq!(&bytes[0..4], b"NWDL");
        assert_eq!(word(&bytes, 4), 4);
        assert_eq!(word(&bytes, 8), 6);
        assert_eq!(
            (word(&bytes, 16), word(&bytes, 20), word(&bytes, 24)),
            (800, 600, 1)
        );
        let summary = validate(&bytes).unwrap();
        assert_eq!(
            summary,
            Summary {
                records: 6,
                width: 800,
                height: 600,
                stage: 1,
                max_depth: 1
            }
        );
        let rect = HEADER_BYTES;
        assert_eq!(word(&bytes, rect), OP_RECT);
        assert_eq!(float(&bytes, rect + 16 + 12), 40.0);
        assert_eq!(float(&bytes, rect + 16 + 16), 0.1f32);
        let text = HEADER_BYTES + 5 * RECORD_BYTES;
        assert_eq!(word(&bytes, text), OP_TEXT);
        // round() is half-to-even: 10.5 -> 10, 11.5 -> 12.
        assert_eq!(
            (float(&bytes, text + 16), float(&bytes, text + 20)),
            (10.0, 12.0)
        );
        let offset = word(&bytes, text + 8) as usize;
        let count = word(&bytes, text + 12) as usize;
        let arena = &bytes[HEADER_BYTES + 6 * RECORD_BYTES..];
        assert_eq!(&arena[offset..offset + count], "Print \u{2713}".as_bytes());
        assert_eq!(bytes.len(), sample().encoded_len());
    }

    #[test]
    fn invalid_operations_latch_and_never_publish() {
        let mut list = DrawList::new(10, 10, 0).unwrap();
        assert_eq!(
            list.rect([f64::NAN, 0.0, 1.0, 1.0], INK),
            Err(DrawListError::BadArg)
        );
        // A later valid op cannot clear the latch.
        assert_eq!(
            list.rect([0.0, 0.0, 1.0, 1.0], INK),
            Err(DrawListError::BadArg)
        );
        assert_eq!(list.finish(), Err(DrawListError::BadArg));
        for bad in [
            DrawList::new(10, 10, 0)
                .unwrap()
                .text(0.0, 0.0, 0.0, 0, INK, b"a"),
            DrawList::new(10, 10, 0)
                .unwrap()
                .text(0.0, 0.0, 12.0, 64, INK, b"a"),
            DrawList::new(10, 10, 0)
                .unwrap()
                .text(0.0, 0.0, 12.0, 0, INK, &[0xff]),
            DrawList::new(10, 10, 0)
                .unwrap()
                .text(0.0, 0.0, 12.0, 0, INK, b"a\0"),
            DrawList::new(10, 10, 0)
                .unwrap()
                .tris(&[0.0, 0.0, 1.0, 1.0], INK),
            DrawList::new(10, 10, 0)
                .unwrap()
                .lines(&[0.0, 0.0, 1.0], INK),
            DrawList::new(10, 10, 0)
                .unwrap()
                .lines(&[0.0, f32::INFINITY, 1.0, 1.0], INK),
            DrawList::new(10, 10, 0).unwrap().clip_push(0, 0, -1, 4),
        ] {
            assert_eq!(bad, Err(DrawListError::BadArg));
        }
        assert_eq!(DrawList::new(0, 10, 0).err(), Some(DrawListError::BadArg));
        assert_eq!(DrawList::new(10, 10, 2).err(), Some(DrawListError::BadArg));
    }

    #[test]
    fn clips_must_balance_and_are_bounded() {
        let mut list = DrawList::new(10, 10, 0).unwrap();
        assert_eq!(list.clip_pop(), Err(DrawListError::Unbalanced));
        let mut open = DrawList::new(10, 10, 0).unwrap();
        open.clip_push(0, 0, 1, 1).unwrap();
        assert_eq!(open.finish(), Err(DrawListError::Unbalanced));
        let mut deep = DrawList::new(10, 10, 0).unwrap();
        for _ in 0..MAX_CLIP_DEPTH {
            deep.clip_push(0, 0, 1, 1).unwrap();
        }
        assert_eq!(deep.clip_push(0, 0, 1, 1), Err(DrawListError::Bound));
    }

    #[test]
    fn images_and_blend_round_trip_and_reject_bad_arguments() {
        let mut list = DrawList::new(64, 64, 0).unwrap();
        list.blend(false).unwrap();
        list.image(
            [1.0, 2.0, 25.0, 26.0],
            [0.0, 0.0, 1.0, 1.0],
            7,
            IMAGE_TONE | IMAGE_DARK,
        )
        .unwrap();
        list.blend(true).unwrap();
        let bytes = list.finish().unwrap();
        assert_eq!(validate(&bytes).unwrap().records, 3);
        let image = HEADER_BYTES + RECORD_BYTES;
        assert_eq!(word(&bytes, image), OP_IMAGE);
        assert_eq!(word(&bytes, image + 4), IMAGE_TONE | IMAGE_DARK);
        assert_eq!(word(&bytes, image + 12), 7);
        assert_eq!(float(&bytes, image + 16 + 8), 25.0);
        assert_eq!(float(&bytes, image + 16 + 24), 1.0);
        assert_eq!(word(&bytes, HEADER_BYTES), OP_BLEND);
        assert_eq!(word(&bytes, HEADER_BYTES + 4), 0);
        assert_eq!(word(&bytes, HEADER_BYTES + 2 * RECORD_BYTES + 4), 1);
        let quad = [0.0, 0.0, 1.0, 1.0];
        for (image, flags) in [
            (0, 0),
            (MAX_IMAGE_ID + 1, 0),
            (1, IMAGE_DARK),
            (1, IMAGE_UNAVAILABLE),
            (1, 16),
            (1, IMAGE_TONE | 8),
        ] {
            assert_eq!(
                DrawList::new(8, 8, 0)
                    .unwrap()
                    .image(quad, quad, image, flags),
                Err(DrawListError::BadArg),
                "{image} {flags}"
            );
        }
        assert_eq!(
            DrawList::new(8, 8, 0)
                .unwrap()
                .image([0.0, f64::NAN, 1.0, 1.0], quad, 1, 0),
            Err(DrawListError::BadArg)
        );
        // Encoded corruptions of the new ops are refused by the validator.
        let corrupt = |at: usize, value: u32| {
            let mut copy = bytes.clone();
            copy[at..at + 4].copy_from_slice(&value.to_le_bytes());
            validate(&copy)
        };
        assert_eq!(corrupt(image + 12, 0), Err(DrawListError::BadArg));
        assert_eq!(
            corrupt(image + 4, IMAGE_UNAVAILABLE),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(image + 4, IMAGE_TONE | 8),
            Err(DrawListError::BadArg)
        );
        assert_eq!(corrupt(image + 8, 4), Err(DrawListError::Malformed));
        assert_eq!(corrupt(HEADER_BYTES + 4, 2), Err(DrawListError::Malformed));
        assert_eq!(corrupt(HEADER_BYTES + 12, 1), Err(DrawListError::Malformed));
        assert_eq!(
            corrupt(HEADER_BYTES + 16, 1.0f32.to_bits()),
            Err(DrawListError::Malformed)
        );
        // The C builder ABI produces the identical buffer.
        let mut handle = 0u64;
        assert_eq!(
            unsafe { narwhal_ui_draw_list_begin(64, 64, 0, &mut handle) },
            0
        );
        assert_eq!(narwhal_ui_draw_list_blend(handle, 0), 0);
        assert_eq!(
            narwhal_ui_draw_list_image(handle, 1.0, 2.0, 25.0, 26.0, 0.0, 0.0, 1.0, 1.0, 7, 3),
            0
        );
        assert_eq!(narwhal_ui_draw_list_blend(handle, 1), 0);
        let mut out = vec![0u8; bytes.len()];
        let mut len = 0usize;
        assert_eq!(
            unsafe { narwhal_ui_draw_list_finish(handle, out.as_mut_ptr(), out.len(), &mut len) },
            0
        );
        assert_eq!(out, bytes);
        let mut bad = 0u64;
        assert_eq!(unsafe { narwhal_ui_draw_list_begin(8, 8, 0, &mut bad) }, 0);
        assert_eq!(narwhal_ui_draw_list_blend(bad, 2), 1);
        assert_eq!(narwhal_ui_draw_list_blend(bad, 1), 1, "the error latches");
        assert_eq!(narwhal_ui_draw_list_discard(bad), 0);
    }

    #[test]
    fn projected_geometry_and_line_width_round_trip() {
        let mut m = [0f32; 16];
        for (i, v) in m.iter_mut().enumerate() {
            *v = i as f32 * 0.5 - 3.0;
        }
        let seg: Vec<f32> = vec![1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 4.0, 5.0, 6.0, -1.5, 2.5, 7.25];
        let mut list = DrawList::new(64, 32, 0).unwrap();
        list.line_width(2.0).unwrap();
        list.projected(true, &m, &seg, INK, 4.0, 3.0).unwrap();
        list.projected(
            false,
            &m,
            &[seg.clone(), seg[..6].to_vec()].concat(),
            INK,
            0.0,
            0.0,
        )
        .unwrap();
        let bytes = list.finish().unwrap();
        assert_eq!(validate(&bytes).unwrap().records, 3);
        let (width, lines, tris) = (
            HEADER_BYTES,
            HEADER_BYTES + RECORD_BYTES,
            HEADER_BYTES + 2 * RECORD_BYTES,
        );
        assert_eq!(
            (word(&bytes, width), float(&bytes, width + 16)),
            (OP_LINE_WIDTH, 2.0)
        );
        assert_eq!(
            (
                word(&bytes, lines),
                word(&bytes, lines + 4),
                word(&bytes, lines + 12)
            ),
            (OP_PROJECTED, 1, 2)
        );
        assert_eq!(
            (float(&bytes, lines + 32), float(&bytes, lines + 36)),
            (4.0, 3.0)
        );
        assert_eq!((word(&bytes, tris + 4), word(&bytes, tris + 12)), (0, 3));
        let arena = HEADER_BYTES + 3 * RECORD_BYTES;
        let at = arena + word(&bytes, lines + 8) as usize;
        assert_eq!(float(&bytes, at + 4), m[1]);
        assert_eq!(float(&bytes, at + 64 + 4 * 11), 7.25);
        let corrupt = |at: usize, value: u32| {
            let mut forged = bytes.clone();
            forged[at..at + 4].copy_from_slice(&value.to_le_bytes());
            validate(&forged)
        };
        assert_eq!(corrupt(lines + 4, 2), Err(DrawListError::Malformed));
        assert_eq!(corrupt(lines + 12, 3), Err(DrawListError::Malformed));
        assert_eq!(corrupt(tris + 12, 2), Err(DrawListError::Malformed));
        assert_eq!(corrupt(lines + 12, 4000), Err(DrawListError::Malformed));
        assert_eq!(
            corrupt(lines + 40, 1.0f32.to_bits()),
            Err(DrawListError::Malformed)
        );
        assert_eq!(
            corrupt(lines + 32, (-1.0f32).to_bits()),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(at + 8, f32::NAN.to_bits()),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(width + 16, 0f32.to_bits()),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(width + 16, 65f32.to_bits()),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(width + 20, 1f32.to_bits()),
            Err(DrawListError::Malformed)
        );
        let mut bad = DrawList::new(8, 8, 0).unwrap();
        assert_eq!(
            bad.projected(true, &m, &seg[..6], INK, 0.0, 0.0),
            Err(DrawListError::BadArg)
        );
        let mut bad = DrawList::new(8, 8, 0).unwrap();
        assert_eq!(
            bad.projected(false, &m, &seg, INK, 0.0, 0.0),
            Err(DrawListError::BadArg)
        );
        let mut bad = DrawList::new(8, 8, 0).unwrap();
        assert_eq!(
            bad.projected(true, &m, &seg[..7], INK, 0.0, 0.0),
            Err(DrawListError::BadArg)
        );
        let mut bad = DrawList::new(8, 8, 0).unwrap();
        assert_eq!(
            bad.projected(true, &m, &seg, INK, -1.0, 0.0),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(lines + 36, (-1.0f32).to_bits()),
            Err(DrawListError::BadArg)
        );
        let mut nan_matrix = m;
        nan_matrix[5] = f32::INFINITY;
        let mut bad = DrawList::new(8, 8, 0).unwrap();
        assert_eq!(
            bad.projected(true, &nan_matrix, &seg, INK, 0.0, 0.0),
            Err(DrawListError::BadArg)
        );
        for w in [0.0, -1.0, 65.0, f64::NAN] {
            let mut bad = DrawList::new(8, 8, 0).unwrap();
            assert_eq!(bad.line_width(w), Err(DrawListError::BadArg));
        }
        // Three vertices: a valid triangle, so only the `lines` flag check can refuse it.
        let tri = [seg.clone(), seg[..6].to_vec()].concat();
        let mut handle = 0u64;
        assert_eq!(
            unsafe { narwhal_ui_draw_list_begin(64, 32, 0, &mut handle) },
            0
        );
        assert_eq!(
            unsafe {
                narwhal_ui_draw_list_projected(
                    handle,
                    1,
                    m.as_ptr(),
                    seg.as_ptr(),
                    2,
                    0.1,
                    0.2,
                    0.3,
                    1.0,
                    4.0,
                    3.0,
                )
            },
            0
        );
        assert_ne!(
            unsafe {
                narwhal_ui_draw_list_projected(
                    handle,
                    2,
                    m.as_ptr(),
                    tri.as_ptr(),
                    3,
                    0.1,
                    0.2,
                    0.3,
                    1.0,
                    0.0,
                    0.0,
                )
            },
            0
        );
        narwhal_ui_draw_list_discard(handle);
    }

    #[test]
    fn text_clip_and_scene_linear_images_round_trip() {
        let mut list = DrawList::new(64, 64, 0).unwrap();
        list.text_clip(3, true, [1.5, 2.0, 40.75, 30.0]).unwrap();
        list.text_clip(3, false, [0.0; 4]).unwrap();
        list.image(
            [0.0, 0.0, 8.0, 8.0],
            [0.0, 0.0, 1.0, 1.0],
            7,
            IMAGE_SCENE_LINEAR,
        )
        .unwrap();
        let bytes = list.finish().unwrap();
        assert_eq!(validate(&bytes).unwrap().records, 3);
        let (on, off, image) = (
            HEADER_BYTES,
            HEADER_BYTES + RECORD_BYTES,
            HEADER_BYTES + 2 * RECORD_BYTES,
        );
        assert_eq!(
            (
                word(&bytes, on),
                word(&bytes, on + 4),
                word(&bytes, on + 12)
            ),
            (OP_TEXT_CLIP, 3, 1)
        );
        assert_eq!(
            (float(&bytes, on + 16), float(&bytes, on + 28)),
            (1.5, 30.0)
        );
        assert_eq!(
            (word(&bytes, off), word(&bytes, off + 12)),
            (OP_TEXT_CLIP, 0)
        );
        assert_eq!(word(&bytes, image + 4), IMAGE_SCENE_LINEAR);
        // The scene-linear shader is exclusive: it never combines with the tone flags.
        for flags in [
            IMAGE_SCENE_LINEAR | IMAGE_TONE,
            IMAGE_SCENE_LINEAR | IMAGE_DARK,
            16,
        ] {
            let mut bad = DrawList::new(64, 64, 0).unwrap();
            assert_eq!(
                bad.image([0.0; 4], [0.0; 4], 7, flags),
                Err(DrawListError::BadArg)
            );
        }
        let corrupt = |at: usize, value: u32| {
            let mut forged = bytes.clone();
            forged[at..at + 4].copy_from_slice(&value.to_le_bytes());
            validate(&forged)
        };
        assert_eq!(corrupt(on + 12, 2), Err(DrawListError::Malformed));
        assert_eq!(corrupt(on + 4, MAX_FONT_ID + 1), Err(DrawListError::BadArg));
        assert_eq!(
            corrupt(on + 32, 1.0f32.to_bits()),
            Err(DrawListError::Malformed)
        );
        assert_eq!(
            corrupt(on + 16, f32::NAN.to_bits()),
            Err(DrawListError::BadArg)
        );
        assert_eq!(
            corrupt(image + 4, IMAGE_SCENE_LINEAR | IMAGE_TONE),
            Err(DrawListError::BadArg)
        );
        let mut bad = DrawList::new(64, 64, 0).unwrap();
        assert_eq!(
            bad.text_clip(MAX_FONT_ID + 1, true, [0.0; 4]),
            Err(DrawListError::BadArg)
        );
        let mut handle = 0u64;
        assert_eq!(
            unsafe { narwhal_ui_draw_list_begin(64, 64, 0, &mut handle) },
            0
        );
        assert_ne!(
            narwhal_ui_draw_list_text_clip(handle, 0, 2, 0.0, 0.0, 1.0, 1.0),
            0
        );
        narwhal_ui_draw_list_discard(handle);
    }

    #[test]
    fn raw_text_keeps_its_fractional_baseline() {
        let mut list = DrawList::new(64, 64, 0).unwrap();
        list.text_raw(10.25, 11.75, 12.0, 0, INK, b"Details")
            .unwrap();
        list.text(10.25, 11.75, 12.0, 0, INK, b"Details").unwrap();
        let bytes = list.finish().unwrap();
        validate(&bytes).unwrap();
        let (raw, rounded) = (HEADER_BYTES, HEADER_BYTES + RECORD_BYTES);
        assert_eq!(word(&bytes, raw), OP_TEXT_RAW);
        assert_eq!(
            (float(&bytes, raw + 16), float(&bytes, raw + 20)),
            (10.25, 11.75)
        );
        assert_eq!(word(&bytes, rounded), OP_TEXT);
        assert_eq!(
            (float(&bytes, rounded + 16), float(&bytes, rounded + 20)),
            (10.0, 12.0)
        );
        // A fractional baseline is only legal on TEXT_RAW.
        let mut forged = bytes.clone();
        forged[rounded + 16..rounded + 20].copy_from_slice(&10.25f32.to_bits().to_le_bytes());
        assert_eq!(validate(&forged), Err(DrawListError::BadArg));
        let mut handle = 0u64;
        assert_eq!(
            unsafe { narwhal_ui_draw_list_begin(64, 64, 0, &mut handle) },
            0
        );
        let text = b"Details";
        assert_eq!(
            unsafe {
                narwhal_ui_draw_list_text_raw(
                    handle,
                    10.25,
                    11.75,
                    12.0,
                    0,
                    0.1,
                    0.2,
                    0.3,
                    1.0,
                    text.as_ptr(),
                    text.len(),
                )
            },
            0
        );
        assert_eq!(narwhal_ui_draw_list_discard(handle), 0);
    }

    #[test]
    fn empty_text_records_nothing() {
        let mut list = DrawList::new(10, 10, 0).unwrap();
        list.text(0.0, 0.0, 12.0, 0, INK, b"").unwrap();
        assert_eq!(validate(&list.finish().unwrap()).unwrap().records, 0);
    }

    #[test]
    fn validator_rejects_every_malformed_buffer() {
        let good = sample().finish().unwrap();
        let mut cases: Vec<(Vec<u8>, DrawListError)> = Vec::new();
        let patch = |at: usize, value: u32| {
            let mut b = good.clone();
            b[at..at + 4].copy_from_slice(&value.to_le_bytes());
            b
        };
        cases.push((good[..good.len() - 4].to_vec(), DrawListError::Malformed));
        cases.push((
            patch(0, u32::from_le_bytes(*b"NWDX")),
            DrawListError::Malformed,
        ));
        cases.push((patch(4, 3), DrawListError::Malformed));
        cases.push((patch(4, 5), DrawListError::Malformed));
        cases.push((patch(8, 7), DrawListError::Malformed));
        cases.push((patch(16, 0), DrawListError::Malformed));
        cases.push((patch(24, 2), DrawListError::Malformed));
        cases.push((patch(28, 1), DrawListError::Malformed));
        let lines = HEADER_BYTES + 2 * RECORD_BYTES;
        cases.push((patch(lines + 8, 1 << 20), DrawListError::Malformed));
        cases.push((patch(lines + 12, 3), DrawListError::Malformed));
        cases.push((patch(HEADER_BYTES, 99), DrawListError::Malformed));
        // Turn the pop into a rect: the push is left open.
        cases.push((
            patch(HEADER_BYTES + 4 * RECORD_BYTES, OP_RECT),
            DrawListError::Unbalanced,
        ));
        // Turn the push into a pop: pop of an empty stack.
        cases.push((
            patch(HEADER_BYTES + RECORD_BYTES, OP_CLIP_POP),
            DrawListError::Unbalanced,
        ));
        cases.push((
            patch(HEADER_BYTES + 16, f32::NAN.to_bits()),
            DrawListError::BadArg,
        ));
        let text = HEADER_BYTES + 5 * RECORD_BYTES;
        cases.push((patch(text + 16, 10.25f32.to_bits()), DrawListError::BadArg));
        cases.push((patch(text + 24, 0f32.to_bits()), DrawListError::BadArg));
        cases.push((patch(text + 4, MAX_FONT_ID + 1), DrawListError::Malformed));
        for (index, (bytes, expected)) in cases.into_iter().enumerate() {
            assert_eq!(validate(&bytes).err(), Some(expected), "case {index}");
        }
        validate(&good).unwrap();
    }

    #[test]
    fn ffi_builder_matches_rust_builder_and_fails_closed() {
        unsafe {
            let mut handle = 0u64;
            assert_eq!(narwhal_ui_draw_list_begin(800, 600, 1, &mut handle), 0);
            assert_eq!(
                narwhal_ui_draw_list_rect(handle, 1.0, 2.0, 30.0, 40.0, 0.1, 0.2, 0.3, 1.0),
                0
            );
            assert_eq!(narwhal_ui_draw_list_clip_push(handle, 5, 6, 100, 50), 0);
            let xy = [0.0f32, 0.0, 10.0, 10.0];
            assert_eq!(
                narwhal_ui_draw_list_lines(handle, xy.as_ptr(), 2, 0.1, 0.2, 0.3, 1.0),
                0
            );
            let tri = [0.0f32, 0.0, 1.0, 0.0, 0.0, 1.0];
            assert_eq!(
                narwhal_ui_draw_list_tris(handle, tri.as_ptr(), 3, 0.1, 0.2, 0.3, 1.0),
                0
            );
            assert_eq!(narwhal_ui_draw_list_clip_pop(handle), 0);
            let text = "Print \u{2713}";
            assert_eq!(
                narwhal_ui_draw_list_text(
                    handle,
                    10.5,
                    11.5,
                    13.0,
                    0,
                    0.1,
                    0.2,
                    0.3,
                    1.0,
                    text.as_ptr(),
                    text.len()
                ),
                0
            );
            let mut needed = 0usize;
            assert_eq!(
                narwhal_ui_draw_list_finish(handle, std::ptr::null_mut(), 0, &mut needed),
                5
            );
            let mut out = vec![0u8; needed];
            let mut len = 0usize;
            assert_eq!(
                narwhal_ui_draw_list_finish(handle, out.as_mut_ptr(), out.len(), &mut len),
                0
            );
            assert_eq!(len, needed);
            assert_eq!(out, sample().finish().unwrap());
            assert_eq!(narwhal_ui_draw_list_validate(out.as_ptr(), out.len()), 0);
            // Consumed: the handle is gone.
            assert_eq!(narwhal_ui_draw_list_discard(handle), 2);

            let mut bad = 0u64;
            assert_eq!(narwhal_ui_draw_list_begin(10, 10, 0, &mut bad), 0);
            assert_eq!(narwhal_ui_draw_list_clip_push(bad, 0, 0, 1, 1), 0);
            assert_eq!(
                narwhal_ui_draw_list_finish(bad, out.as_mut_ptr(), out.len(), &mut len),
                6
            );
            assert_eq!(
                narwhal_ui_draw_list_discard(bad),
                2,
                "a failed finish discards"
            );
            assert_eq!(
                narwhal_ui_draw_list_tris(bad, std::ptr::null(), 3, 0.0, 0.0, 0.0, 1.0),
                2
            );
        }
    }
}
