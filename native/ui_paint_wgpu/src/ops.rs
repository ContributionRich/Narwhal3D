//! The painter's input: decoded Draw-list ABI 4 records plus the proposed v5 operations.
//!
//! Coordinates follow the draw-list convention: pixels with the origin at the BOTTOM-left
//! of the target, y up. A list carries a `scale` (DPI factor): every coordinate, size and
//! line width is multiplied by it at paint time, so a v5 producer authors in logical
//! pixels. A decoded ABI 4 list is already in physical pixels (`scale` 1).

use narwhal_ui_core::draw_list::{
    self, DrawListError, HEADER_BYTES, OP_BLEND, OP_CLIP_POP, OP_CLIP_PUSH, OP_IMAGE, OP_LINES,
    OP_LINE_SMOOTH, OP_LINE_WIDTH, OP_PROJECTED, OP_RECT, OP_TEXT, OP_TEXT_CLIP, OP_TEXT_RAW,
    OP_TRIS, PROJECTED_STRIDE, RECORD_BYTES,
};

/// One paint operation. ABI 4 ops map 1:1; `RoundedRect`, `TextRun` and `Icon` are the
/// proposed v5 additions (OURS) that only this painter understands so far.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintOp {
    /// Integral x, y, w, h (bottom-up); intersects the parent clip (a scissor).
    ClipPush([f32; 4]),
    ClipPop,
    /// x0, y0, x1, y1 and RGBA.
    Rect {
        rect: [f32; 4],
        color: [f32; 4],
    },
    /// v5: rectangle with corner `radius`, filled with `fill`, and an inner border of
    /// `border_width` pixels in `border` (width 0 = no border). Anti-aliased 1 px edge.
    RoundedRect {
        rect: [f32; 4],
        radius: f32,
        fill: [f32; 4],
        border_width: f32,
        border: [f32; 4],
    },
    /// Vertex pairs, a multiple of 3 vertices.
    Tris {
        xy: Vec<f32>,
        color: [f32; 4],
    },
    /// Vertex pairs, an even number of vertices (segments).
    Lines {
        xy: Vec<f32>,
        color: [f32; 4],
    },
    /// Text at a baseline. `rounded` records whether the producer rounded the pen
    /// (ABI TEXT) or kept a fractional pen (ABI TEXT_RAW); the painter draws both at
    /// the given position.
    Text {
        font: u32,
        x: f32,
        y: f32,
        size: f32,
        color: [f32; 4],
        text: String,
        rounded: bool,
    },
    /// v5: a run shaped once with `Painter::shape_run`, drawn at a baseline.
    TextRun {
        run: u32,
        x: f32,
        y: f32,
        color: [f32; 4],
    },
    /// Glyph clipping for one font: `Some(xmin, ymin, xmax, ymax)` enables, `None` disables.
    TextClip {
        font: u32,
        rect: Option<[f32; 4]>,
    },
    /// A registered image drawn on x0, y0, x1, y1 with uv u0, v0, u1, v1.
    Image {
        image: u32,
        flags: u32,
        rect: [f32; 4],
        uv: [f32; 4],
    },
    /// v5: an icon from a registered atlas image, multiplied by `tint`.
    Icon {
        atlas: u32,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: [f32; 4],
    },
    Blend(bool),
    LineWidth(f32),
    /// Anti-aliased LINES and TRIS from here on (`true`), as today's ui.py line shader.
    LineSmooth(bool),
    /// World-space geometry projected with `persmat` (column-major), vertices of
    /// `PROJECTED_STRIDE` floats; `lines` false = triangles. `dash`/`gap` 0 = solid.
    Projected {
        persmat: [f32; 16],
        vertices: Vec<f32>,
        lines: bool,
        color: [f32; 4],
        dash: f32,
        gap: f32,
    },
}

/// A complete list for one target.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintList {
    /// Target size in physical pixels.
    pub width: u32,
    pub height: u32,
    /// List units -> physical pixels.
    pub scale: f32,
    pub ops: Vec<PaintOp>,
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn floats(bytes: &[u8], at: usize, n: usize) -> Vec<f32> {
    (0..n)
        .map(|k| f32::from_bits(word(bytes, at + 4 * k)))
        .collect()
}

fn four(v: &[f32]) -> [f32; 4] {
    [v[0], v[1], v[2], v[3]]
}

/// Decode an encoded ABI 4 list. The bytes are fully validated by ui_core first, so
/// every reference below is in bounds.
pub fn decode_v4(bytes: &[u8]) -> Result<PaintList, DrawListError> {
    let summary = draw_list::validate(bytes)?;
    let arena_at = HEADER_BYTES + summary.records * RECORD_BYTES;
    let mut ops = Vec::with_capacity(summary.records);
    for index in 0..summary.records {
        let at = HEADER_BYTES + index * RECORD_BYTES;
        let (op, font, offset, count) = (
            word(bytes, at),
            word(bytes, at + 4),
            word(bytes, at + 8) as usize,
            word(bytes, at + 12) as usize,
        );
        let f = floats(bytes, at + 16, 8);
        let arena_floats = |n: usize| floats(bytes, arena_at + offset, n);
        ops.push(match op {
            OP_CLIP_PUSH => PaintOp::ClipPush(four(&f)),
            OP_CLIP_POP => PaintOp::ClipPop,
            OP_RECT => PaintOp::Rect {
                rect: four(&f),
                color: four(&f[4..]),
            },
            OP_TRIS => PaintOp::Tris {
                xy: arena_floats(count * 2),
                color: four(&f[4..]),
            },
            OP_LINES => PaintOp::Lines {
                xy: arena_floats(count * 2),
                color: four(&f[4..]),
            },
            OP_TEXT | OP_TEXT_RAW => {
                let start = arena_at + offset;
                let text = std::str::from_utf8(&bytes[start..start + count])
                    .map_err(|_| DrawListError::Malformed)?
                    .to_owned();
                PaintOp::Text {
                    font,
                    x: f[0],
                    y: f[1],
                    size: f[2],
                    color: four(&f[4..]),
                    text,
                    rounded: op == OP_TEXT,
                }
            }
            OP_TEXT_CLIP => PaintOp::TextClip {
                font,
                rect: (count == 1).then(|| four(&f)),
            },
            OP_IMAGE => PaintOp::Image {
                image: count as u32,
                flags: font,
                rect: four(&f),
                uv: four(&f[4..]),
            },
            OP_BLEND => PaintOp::Blend(font == 1),
            OP_LINE_WIDTH => PaintOp::LineWidth(f[0]),
            OP_LINE_SMOOTH => PaintOp::LineSmooth(font == 1),
            OP_PROJECTED => {
                let all = arena_floats(16 + count * PROJECTED_STRIDE);
                let mut persmat = [0.0; 16];
                persmat.copy_from_slice(&all[..16]);
                PaintOp::Projected {
                    persmat,
                    vertices: all[16..].to_vec(),
                    lines: font == 1,
                    color: four(&f),
                    dash: f[4],
                    gap: f[5],
                }
            }
            _ => return Err(DrawListError::Malformed),
        });
    }
    Ok(PaintList {
        width: summary.width,
        height: summary.height,
        scale: 1.0,
        ops,
    })
}
