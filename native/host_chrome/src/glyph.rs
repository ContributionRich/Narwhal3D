//! The Layers panel's vector glyphs (eye, lock, tick, ellipsis) from ui_core's glyph
//! owner (`glyphs.rs`, glyph ABI 1) -- the same triangles the current app draws.

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GlyphSpec {
    kind: u32,
    flags: u32,
    segments: u32,
    point_start: u32,
    point_count: u32,
    reserved: u32,
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GlyphSpan {
    vertex_start: u32,
    vertex_count: u32,
}

extern "C" {
    fn narwhal_ui_glyph_abi() -> u32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_ui_glyph_batch(
        specs: *const GlyphSpec,
        spec_count: usize,
        points: *const Point,
        point_count: usize,
        spans: *mut GlyphSpan,
        span_capacity: usize,
        vertices: *mut Point,
        vertex_capacity: usize,
        vertex_needed: *mut usize,
    ) -> u32;
}

/// ui_core glyph kinds (`glyphs::KIND_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    /// Open (visible) or struck-through (hidden).
    Eye(bool),
    /// Closed (locked) or open shackle (unlocked).
    Lock(bool),
    Tick,
    Ellipsis,
    Plus,
    Magnifier,
}

const KIND_EYE: u32 = 5;
const KIND_LOCK: u32 = 6;
const KIND_ELLIPSIS: u32 = 8;
const KIND_TICK: u32 = 9;
const KIND_PLUS: u32 = 7;
const KIND_MAGNIFIER: u32 = 10;
const FLAG_PRIMARY: u32 = 1;

/// Triangle vertices (x, y pairs) for one glyph centred at `(cx, cy)`, `size` wide.
pub fn triangles(glyph: Glyph, cx: f64, cy: f64, size: f64) -> Vec<f32> {
    let (kind, flags) = match glyph {
        Glyph::Eye(open) => (KIND_EYE, if open { FLAG_PRIMARY } else { 0 }),
        Glyph::Lock(locked) => (KIND_LOCK, if locked { FLAG_PRIMARY } else { 0 }),
        Glyph::Tick => (KIND_TICK, 0),
        Glyph::Ellipsis => (KIND_ELLIPSIS, 0),
        Glyph::Plus => (KIND_PLUS, 0),
        Glyph::Magnifier => (KIND_MAGNIFIER, 0),
    };
    let spec = GlyphSpec {
        kind,
        flags,
        a: cx,
        b: cy,
        c: size,
        ..Default::default()
    };
    // SAFETY: ui_core's entry point; one spec, no points, outputs sized from the
    // measuring pass and never aliasing the inputs.
    unsafe {
        if narwhal_ui_glyph_abi() != 1 {
            return Vec::new();
        }
        let mut needed = 0usize;
        if narwhal_ui_glyph_batch(
            &spec,
            1,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut needed,
        ) != 0
        {
            return Vec::new();
        }
        let mut span = [GlyphSpan::default()];
        let mut verts = vec![Point::default(); needed];
        if narwhal_ui_glyph_batch(
            &spec,
            1,
            std::ptr::null(),
            0,
            span.as_mut_ptr(),
            1,
            verts.as_mut_ptr(),
            verts.len(),
            &mut needed,
        ) != 0
        {
            return Vec::new();
        }
        let _ = (span[0].vertex_start, span[0].vertex_count);
        verts
            .iter()
            .flat_map(|p| [p.x as f32, p.y as f32])
            .collect()
    }
}
