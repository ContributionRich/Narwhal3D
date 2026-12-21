//! Exact PDF/AI/SVG codecs. The original encode-into exports remain stable.
//! Required vector ownership ABI v1 validates complete requests, serializes once
//! into a Rust-owned result, then permits transactional copy and explicit free.
//! Python retains host encoding/marshalling and filesystem publication only.
//! Formatting/order/escaping/xrefs are pinned by independently captured original
//! CPython bytes in tests/vector23_golden.rs; no Python codec replay exists.

use crate::detmath::DetMath;
const MM_TO_PT: f64 = 72.0 / 25.4;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;

/// Format a value (already in the correct unit -- points for coordinates,
/// 0..1 for colour) with exactly four decimals, matching Python `f"{v:.4f}"`
/// including ties-to-even rounding.
fn f4(v: f64) -> String {
    format!("{:.4}", v)
}

/// Escape a PDF literal string (the content of ``(...)``): backslash and both
/// parentheses. Mirrors `vector_export._pdf_escape` exactly.
fn pdf_escape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for &b in text {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            _ => out.push(b),
        }
    }
    out
}

/// Append a fixed-4 decimal float (already in the right unit) to *out*,
/// matching Python `f"{v:.4f}"` (ties-to-even) via `write!` + `Display`.
/// Writing straight into the single content buffer (no per-line `String`)
/// is what keeps the one-pass serializer fast at 50k+ strokes.
fn f4_into(out: &mut String, v: f64) {
    use std::fmt::Write as _;
    let _ = write!(out, "{:.*}", 4, v);
}

/// Append one operator line (no trailing newline -- the caller inserts `\n`
/// between lines, exactly as Python's `"\n".join(ops)` does).
fn line_rg(out: &mut String, r: f64, g: f64, b: f64) {
    f4_into(out, r);
    out.push(' ');
    f4_into(out, g);
    out.push(' ');
    f4_into(out, b);
    out.push_str(" RG");
}

fn line_w(out: &mut String, width_mm: f64) {
    f4_into(out, width_mm * MM_TO_PT);
    out.push_str(" w");
}

/// One stroke's operator lines (no layer markers), mirroring
/// `vector_export._stroke_ops`, appended to the shared content buffer.
fn line_stroke(
    out: &mut String,
    rgb: &[f64],
    width_mm: f64,
    beziers: &[f64],
    nseg: usize,
    seg_base: usize,
    flags: (bool, bool),
) {
    let (closed, full_precision) = flags;
    let f4_into = |out: &mut String, v: f64| {
        if full_precision {
            out.push_str(&v.to_string());
        } else {
            f4_into(out, v);
        }
    };
    line_rg(out, rgb[0], rgb[1], rgb[2]);
    out.push('\n');
    line_w(out, width_mm);
    if nseg == 0 {
        // Python `_stroke_ops` returns [RG, w] with NO `S` for an empty stroke.
        return;
    }
    let o0 = seg_base * 8;
    out.push('\n');
    f4_into(out, beziers[o0] * MM_TO_PT);
    out.push(' ');
    f4_into(out, beziers[o0 + 1] * MM_TO_PT);
    out.push_str(" m");
    for k in 0..nseg {
        let o = (seg_base + k) * 8;
        out.push('\n');
        f4_into(out, beziers[o + 2] * MM_TO_PT);
        out.push(' ');
        f4_into(out, beziers[o + 3] * MM_TO_PT);
        out.push(' ');
        f4_into(out, beziers[o + 4] * MM_TO_PT);
        out.push(' ');
        f4_into(out, beziers[o + 5] * MM_TO_PT);
        out.push(' ');
        f4_into(out, beziers[o + 6] * MM_TO_PT);
        out.push(' ');
        f4_into(out, beziers[o + 7] * MM_TO_PT);
        out.push_str(" c");
    }
    if closed {
        out.push_str("\nh");
    }
    out.push_str("\nS");
}

/// The content stream for every stroke, mirroring
/// `vector_export._content_ops` (layered or not) then `"\n".join(ops)`. This
/// is the single format pass -- the dominant cost of the serializer -- and it
/// writes into ONE buffer (no per-line allocation, no intermediate `join`).
fn build_content(
    count_precision: (usize, bool),
    seg_counts: &[i64],
    closed: &[i32],
    rgb: &[f64],
    widths: &[f64],
    beziers: &[f64],
    layer_idx: &[Option<usize>],
) -> Vec<u8> {
    let (stroke_count, full_precision) = count_precision;
    let mut out = String::new();
    let mut first = true;
    let mut seg_off = 0usize;
    for s in 0..stroke_count {
        let nseg = seg_counts[s] as usize;
        if !first {
            out.push('\n');
        } else {
            first = false;
        }
        match layer_idx[s] {
            None => line_stroke(
                &mut out,
                &rgb[3 * s..3 * s + 3],
                widths[s],
                beziers,
                nseg,
                seg_off,
                (closed[s] != 0, full_precision),
            ),
            Some(k) => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("/OC /L{} BDC\n", k));
                line_stroke(
                    &mut out,
                    &rgb[3 * s..3 * s + 3],
                    widths[s],
                    beziers,
                    nseg,
                    seg_off,
                    (closed[s] != 0, full_precision),
                );
                out.push_str("\nEMC");
            }
        }
        seg_off += nseg;
    }
    out.into_bytes()
}

/// A validated PDF serialization input (caller-owned slices).
struct PdfInput<'a> {
    beziers: &'a [f64],     // 8 per cubic segment
    seg_counts: &'a [i64],  // per stroke
    closed: &'a [i32],      // per stroke, 0/1
    rgb: &'a [f64],         // 3 per stroke
    widths: &'a [f64],      // 1 per stroke
    layer_concat: &'a [u8], // concatenated layer names
    layer_lens: &'a [i64],  // per stroke, 0 when empty
    title: &'a [u8],
    page_w_mm: f64,
    page_h_mm: f64,
    stroke_count: usize,
    full_precision: bool,
}

/// The unit an SVG document's lengths are written in. Mirrors the Python
/// `vector_export.write_svg(unit=(suffix, mm_per_unit, digits))`: every length
/// (width/height, viewBox, coordinates, stroke width) is `mm / mm_per_unit`
/// printed with `digits` decimals, and `suffix` is declared on width/height.
/// The legacy document is `SVG_LEGACY` -- no suffix, millimetres, 4 decimals --
/// and dividing by exactly 1.0 leaves every value bit-identical.
#[derive(Clone, Copy)]
struct SvgUnit<'a> {
    suffix: &'a str,
    mm_per_unit: f64,
    digits: usize,
    unclamped_rgb: bool,
    full_precision: bool,
}

const SVG_LEGACY: SvgUnit<'static> = SvgUnit {
    suffix: "",
    mm_per_unit: 1.0,
    digits: 4,
    unclamped_rgb: false,
    full_precision: false,
};

/// Longest accepted unit suffix (CSS absolute units are two letters).
const SVG_UNIT_MAX_LEN: usize = 4;
/// Most decimals accepted for a unit (the Python writer uses at most 6).
const SVG_UNIT_MAX_DIGITS: i32 = 12;

impl SvgUnit<'_> {
    /// A millimetre value in this unit with `digits` decimals. Matches Python
    /// `"%.Nf" % (mm / k)`: the same IEEE-754 division, and both formatters
    /// print the exact decimal expansion rounded half-to-even.
    fn num(&self, mm: f64) -> String {
        if self.full_precision {
            (mm / self.mm_per_unit).to_string()
        } else {
            format!("{:.*}", self.digits, mm / self.mm_per_unit)
        }
    }
}

/// Escape a value for use inside an XML attribute value. Mirrors
/// `vector_export._xml_escape` exactly: `&` first, then `<`, `>`, `"`. The
/// order matters: replacing `&` first ensures the `&` of `&lt;` is not
/// double-escaped.
fn xml_escape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 8);
    for &b in text {
        match b {
            b'&' => out.extend_from_slice(b"&amp;"),
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            b'"' => out.extend_from_slice(b"&quot;"),
            _ => out.push(b),
        }
    }
    out
}

/// Round a 0.0–1.0 float to 0–255, matching Python `int(round(x * 255))`
/// (banker's rounding). The result is always an integer in [0, 255].
fn rgb_255(c: f64) -> u32 {
    // Python `round()` is round-half-to-even. Rust's plain `round()` is
    // half-away-from-zero, so use the explicit ties-even operation.
    let v = (c * 255.0).round_ties_even().clamp(0.0, 255.0);
    v as u32
}

/// Build an SVG path `d` for one stroke. Mirrors
/// `vector_export._svg_path`: `M x0 y0 C x1 y1 x2 y2 x3 y3 ... [Z]` with the
/// y-flip `y_svg = H - y` applied to every point, 4-decimal formatting.
/// `seg_base` is the per-stroke offset into the flat `beziers` array (each
/// stroke occupies `seg_count * 8` floats, in the same layout the PDF
/// serializer uses: p0, p1, p2, p3 per segment).
#[allow(clippy::too_many_arguments)]
fn svg_path_into(
    out: &mut String,
    beziers: &[f64],
    seg_base: usize,
    seg_count: usize,
    closed: bool,
    page_h_mm: f64,
    unit: &SvgUnit,
    exact: Option<&[PageSegment]>,
) {
    use std::fmt::Write;
    if let Some(segments) = exact {
        svg_exact_path_into(out, segments, closed, page_h_mm, unit);
        return;
    }
    if seg_count == 0 {
        return;
    }
    let xy = |out: &mut String, x: f64, y: f64| {
        if unit.full_precision {
            out.push_str(&unit.num(x));
            out.push(' ');
            out.push_str(&unit.num(page_h_mm - y));
            return;
        }
        let _ = write!(
            out,
            "{:.*} {:.*}",
            unit.digits,
            x / unit.mm_per_unit,
            unit.digits,
            (page_h_mm - y) / unit.mm_per_unit
        );
    };
    out.push_str("M ");
    xy(out, beziers[seg_base * 8], beziers[seg_base * 8 + 1]);
    for s in 0..seg_count {
        let o = (seg_base + s) * 8;
        out.push_str(" C ");
        xy(out, beziers[o + 2], beziers[o + 3]);
        out.push(' ');
        xy(out, beziers[o + 4], beziers[o + 5]);
        out.push(' ');
        xy(out, beziers[o + 6], beziers[o + 7]);
    }
    if closed {
        out.push_str(" Z");
    }
}

/// One exact piece of a page path (page millimetres, origin bottom-left, y up),
/// for [`encode_svg_page_exact`]. Every piece starts where the previous one ended;
/// a path's first piece supplies its start point.
#[derive(Clone, Debug, PartialEq)]
pub enum PageSegment {
    /// A polynomial cubic Bezier `p0 p1 p2 p3`.
    Cubic([[f64; 2]; 4]),
    /// An elliptical arc from `start` to `end` in SVG endpoint form (SVG 1.1
    /// F.6.2): radii, x-axis rotation in degrees counter-clockwise (page y up),
    /// the large-arc flag, and `ccw` true when the arc runs counter-clockwise on
    /// the page. EXACT: SVG draws the true ellipse.
    Arc {
        start: [f64; 2],
        end: [f64; 2],
        rx: f64,
        ry: f64,
        rotation_deg: f64,
        large: bool,
        ccw: bool,
    },
}

/// A rational quadratic Bezier `p` (page coordinates) with positive weights `w` as
/// the EXACT elliptical arc it is, or None when it is not part of an ellipse
/// (a parabola or hyperbola, w >= 1 in standard form, or degenerate).
///
/// In standard form (end weights 1, middle `k = w1 / sqrt(w0 w2)` < 1) the span is
/// the image of the unit-circle arc from -t to t, cos t = k, under an affine map
/// `C + U cos s + V sin s`: centre `C = (M - k^2 p1) / (1 - k^2)` with `M` the
/// chord midpoint, `U = (M - C) / k`, `V = (p2 - p0) / (2 sin t)`. The radii and
/// rotation are the singular values / axis of `[U V]`; `det [U V] > 0` runs
/// counter-clockwise. The arc spans 2t < 180 degrees, so `large` is false.
pub fn rational_quadratic_arc(p: [[f64; 2]; 3], w: [f64; 3]) -> Option<PageSegment> {
    if w.iter().any(|v| !v.is_finite() || *v <= 0.0) || p.iter().flatten().any(|v| !v.is_finite()) {
        return None;
    }
    let k = w[1] / (w[0] * w[2]).sqrt();
    if !(1e-9..1.0 - 1e-12).contains(&k) {
        return None;
    }
    let k2 = k * k;
    let m = [(p[0][0] + p[2][0]) / 2.0, (p[0][1] + p[2][1]) / 2.0];
    let c = [
        (m[0] - k2 * p[1][0]) / (1.0 - k2),
        (m[1] - k2 * p[1][1]) / (1.0 - k2),
    ];
    let sin_t = (1.0 - k2).sqrt();
    let u = [(m[0] - c[0]) / k, (m[1] - c[1]) / k];
    let v = [
        (p[2][0] - p[0][0]) / (2.0 * sin_t),
        (p[2][1] - p[0][1]) / (2.0 * sin_t),
    ];
    let det = u[0] * v[1] - u[1] * v[0];
    let size = u.iter().chain(&v).fold(0.0f64, |a, b| a.max(b.abs()));
    // NaN also fails: a degenerate (or nonfinite) map is no ellipse.
    if det.abs().partial_cmp(&(1e-12 * size * size)) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    // A = [U V][U V]^T, symmetric: its eigenvalues are the squared radii.
    let a = u[0] * u[0] + v[0] * v[0];
    let b = u[0] * u[1] + v[0] * v[1];
    let d = u[1] * u[1] + v[1] * v[1];
    let mean = (a + d) / 2.0;
    let r = (((a - d) / 2.0).dpowi(2) + b * b).sqrt();
    let (l1, l2) = (mean + r, (mean - r).max(0.0));
    let rotation = 0.5 * (2.0 * b).datan2(a - d);
    let (rx, ry) = (l1.sqrt(), l2.sqrt());
    if !(rx > 0.0 && ry > 0.0 && rx.is_finite()) {
        return None;
    }
    Some(PageSegment::Arc {
        start: p[0],
        end: p[2],
        rx,
        ry,
        rotation_deg: rotation.to_degrees(),
        large: false,
        ccw: det > 0.0,
    })
}

/// An exact SVG path `d`: `M`, then `C` per cubic and `A` per arc, every number
/// at round-trip precision (OURS: fixed decimals would round an exact radius).
fn svg_exact_path_into(
    out: &mut String,
    segments: &[PageSegment],
    closed: bool,
    page_h_mm: f64,
    unit: &SvgUnit,
) {
    let n = |out: &mut String, v: f64| out.push_str(&(v / unit.mm_per_unit).to_string());
    let xy = |out: &mut String, p: [f64; 2]| {
        n(out, p[0]);
        out.push(' ');
        n(out, page_h_mm - p[1]);
    };
    let Some(first) = segments.first() else {
        return;
    };
    out.push_str("M ");
    match first {
        PageSegment::Cubic(c) => xy(out, c[0]),
        PageSegment::Arc { start, .. } => xy(out, *start),
    }
    for seg in segments {
        match seg {
            PageSegment::Cubic(c) => {
                out.push_str(" C ");
                xy(out, c[1]);
                out.push(' ');
                xy(out, c[2]);
                out.push(' ');
                xy(out, c[3]);
            }
            PageSegment::Arc {
                end,
                rx,
                ry,
                rotation_deg,
                large,
                ccw,
                ..
            } => {
                out.push_str(" A ");
                n(out, *rx);
                out.push(' ');
                n(out, *ry);
                // SVG's y points down, so its positive angles turn clockwise as
                // drawn: the page's counter-clockwise rotation is negative there
                // and a counter-clockwise arc is sweep-flag 0.
                out.push(' ');
                out.push_str(&(-rotation_deg + 0.0).to_string());
                out.push_str(if *large { " 1" } else { " 0" });
                out.push_str(if *ccw { " 0 " } else { " 1 " });
                xy(out, *end);
            }
        }
    }
    if closed {
        out.push_str(" Z");
    }
}

// New ownership ABI preserves Python int(round(c*255)) even outside [0,1].
// Keep old ABI clamping semantics isolated behind SvgUnit's compatibility flag.
fn rgb_exact(c: f64) -> String {
    let rounded = (c * 255.0).round_ties_even();
    if rounded == 0.0 {
        "0".to_string()
    } else {
        format!("{:.0}", rounded)
    }
}

#[allow(clippy::too_many_arguments)]
fn svg_path_element_into(
    out: &mut String,
    beziers: &[f64],
    seg_base: usize,
    seg_count: usize,
    closed: bool,
    rgb: &[f64],
    width_mm: f64,
    page_h_mm: f64,
    unit: &SvgUnit,
    exact: Option<&[PageSegment]>,
) {
    use std::fmt::Write;
    out.push_str("  <path d=\"");
    svg_path_into(
        out, beziers, seg_base, seg_count, closed, page_h_mm, unit, exact,
    );
    let color = |v| {
        if unit.unclamped_rgb {
            rgb_exact(v)
        } else {
            rgb_255(v).to_string()
        }
    };
    let _ = writeln!(
        out,
        "\" stroke=\"rgb({},{},{})\" stroke-width=\"{}\" fill=\"none\"/>",
        color(rgb[0]),
        color(rgb[1]),
        color(rgb[2]),
        unit.num(width_mm)
    );
}

/// Serialize the complete SVG document byte-for-byte, mirroring
/// `vector_export.write_svg`'s body (the bytes it writes to disk). The
/// first-seen layer bucket is computed once (not per-layer scans), and the
/// whole document is built in a single `String` allocation. `seg_base` is
/// tracked as a running offset (the same pattern `build_content` uses) so
/// each stroke's per-segment control points are read from the correct slice
/// of the flat `beziers` array.
#[cfg(test)]
fn build_svg(input: &PdfInput) -> Vec<u8> {
    build_svg_in(input, &SVG_LEGACY)
}

/// `build_svg` with every length in `unit` (Python `write_svg(unit=...)`).
fn build_svg_in(input: &PdfInput, unit: &SvgUnit) -> Vec<u8> {
    build_svg_exact(input, unit, &[])
}

/// [`build_svg_in`] where stroke `s` with `exact[s]` Some is written from those
/// exact segments (elliptical arcs as SVG `A`) instead of its cubics. An empty
/// `exact` is byte-identical to [`build_svg_in`].
fn build_svg_exact(
    input: &PdfInput,
    unit: &SvgUnit,
    exact: &[Option<Vec<PageSegment>>],
) -> Vec<u8> {
    let exact_of = |s: usize| exact.get(s).and_then(|e| e.as_deref());
    let page_h_mm = input.page_h_mm;
    let page_w_mm = input.page_w_mm;
    let stroke_count = input.stroke_count;
    let (layer_names, layer_idx) =
        discover_layers(stroke_count, input.layer_concat, input.layer_lens);
    let n_layers = layer_names.len();
    let mut buckets = vec![Vec::new(); n_layers + 1];
    for (s, layer) in layer_idx.iter().enumerate() {
        buckets[layer.unwrap_or(n_layers)].push(s);
    }

    // Per-stroke (seg_base, seg_count) so the per-layer scans don't re-derive
    // the offset.
    let mut seg_bases = vec![0usize; stroke_count];
    let mut acc = 0usize;
    for (s, base) in seg_bases.iter_mut().enumerate() {
        *base = acc;
        acc += input.seg_counts[s] as usize;
    }

    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if n_layers > 0 {
        out.push_str(&format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:inkscape=\"http://www.inkscape.org/namespaces/inkscape\" width=\"{}{}\" height=\"{}{}\" viewBox=\"0 0 {} {}\">\n",
            unit.num(page_w_mm), unit.suffix, unit.num(page_h_mm), unit.suffix,
            unit.num(page_w_mm), unit.num(page_h_mm),
        ));
        for (i, name) in layer_names.iter().enumerate() {
            let name_escaped = xml_escape(name);
            out.push_str(&format!(
                "  <g id=\"layer-{}\" inkscape:groupmode=\"layer\" inkscape:label=\"{}\">\n",
                i,
                String::from_utf8_lossy(&name_escaped),
            ));
            for &s in &buckets[i] {
                {
                    let seg_count = input.seg_counts[s] as usize;
                    svg_path_element_into(
                        &mut out,
                        input.beziers,
                        seg_bases[s],
                        seg_count,
                        input.closed[s] != 0,
                        &input.rgb[s * 3..s * 3 + 3],
                        input.widths[s],
                        page_h_mm,
                        unit,
                        exact_of(s),
                    );
                }
            }
            out.push_str("  </g>\n");
        }
        // Strokes with an empty layer stay outside any group (after all <g>s).
        for &s in &buckets[n_layers] {
            {
                let seg_count = input.seg_counts[s] as usize;
                svg_path_element_into(
                    &mut out,
                    input.beziers,
                    seg_bases[s],
                    seg_count,
                    input.closed[s] != 0,
                    &input.rgb[s * 3..s * 3 + 3],
                    input.widths[s],
                    page_h_mm,
                    unit,
                    exact_of(s),
                );
            }
        }
    } else {
        out.push_str(&format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}{}\" height=\"{}{}\" viewBox=\"0 0 {} {}\">\n",
            unit.num(page_w_mm), unit.suffix, unit.num(page_h_mm), unit.suffix,
            unit.num(page_w_mm), unit.num(page_h_mm),
        ));
        for (s, &seg_base) in seg_bases.iter().enumerate() {
            let seg_count = input.seg_counts[s] as usize;
            svg_path_element_into(
                &mut out,
                input.beziers,
                seg_base,
                seg_count,
                input.closed[s] != 0,
                &input.rgb[s * 3..s * 3 + 3],
                input.widths[s],
                page_h_mm,
                unit,
                exact_of(s),
            );
        }
    }
    out.push_str("</svg>\n");
    out.into_bytes()
}

/// Conservative arithmetic-only bound for the SVG serializer. Native SVG
/// declines malformed UTF-8 layer names; XML escaping can expand one byte to
/// at most six (`&quot;`). Thirty-two bytes safely bounds fixed-4 formatting for
/// the practical coordinate range; if an extreme value exceeds the bound, the
/// export returns ERR_SIZE and Python remains the complete fallback.
#[cfg(test)]
fn svg_capacity_bound(input: &PdfInput) -> usize {
    svg_capacity_bound_in(input, SVG_LEGACY.digits)
}

/// `svg_capacity_bound` for `digits` decimals: 28 + digits bytes per float (32
/// at the legacy 4 decimals). Mirrored by `native_pure._svg_unit_capacity_bound`.
fn svg_capacity_bound_in(input: &PdfInput, digits: usize) -> usize {
    let float_max: usize = 28 + digits;
    let total_seg = input
        .seg_counts
        .iter()
        .fold(0usize, |a, n| a.saturating_add(*n as usize));
    2048usize
        .saturating_add(input.stroke_count.saturating_mul(256))
        .saturating_add(total_seg.saturating_mul(8 * float_max + 32))
        .saturating_add(input.layer_concat.len().saturating_mul(6))
}

/// First-seen (non-empty) layer names + the per-stroke index into that list,
/// mirroring `vector_export._build_pdf`'s layer discovery.
fn discover_layers(
    stroke_count: usize,
    layer_concat: &[u8],
    layer_lens: &[i64],
) -> (Vec<Vec<u8>>, Vec<Option<usize>>) {
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut seen = std::collections::HashMap::<&[u8], usize>::new();
    let mut idx: Vec<Option<usize>> = Vec::with_capacity(stroke_count);
    let mut off = 0usize;
    for &l in layer_lens.iter() {
        let l = l as usize;
        if l == 0 {
            idx.push(None);
        } else {
            let name_bytes = &layer_concat[off..off + l];
            let k = *seen.entry(name_bytes).or_insert_with(|| {
                let k = names.len();
                names.push(name_bytes.to_vec());
                k
            });
            idx.push(Some(k));
        }
        off += l;
    }
    (names, idx)
}

/// Serialize the complete PDF byte-for-byte, mirroring
/// `_base_objects` + `_finalize`. Returns the exact file bytes.
fn build_pdf(input: &PdfInput) -> Vec<u8> {
    build_pdf_title(input, None)
}

fn build_pdf_title(input: &PdfInput, escaped_title: Option<&[u8]>) -> Vec<u8> {
    let stroke_count = input.stroke_count;
    let (layer_names, layer_idx) =
        discover_layers(stroke_count, input.layer_concat, input.layer_lens);
    let n_layers = layer_names.len();
    let content = build_content(
        (stroke_count, input.full_precision),
        input.seg_counts,
        input.closed,
        input.rgb,
        input.widths,
        input.beziers,
        &layer_idx,
    );

    let f4 = |v: f64| {
        if input.full_precision {
            v.to_string()
        } else {
            f4(v)
        }
    };
    let w = input.page_w_mm * MM_TO_PT;
    let h = input.page_h_mm * MM_TO_PT;

    let (catalog, page_res): (Vec<u8>, Vec<u8>) = if n_layers == 0 {
        (
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"/Resources << /ProcSet [/PDF] >>".to_vec(),
        )
    } else {
        let refs: Vec<String> = (0..n_layers).map(|i| format!("{} 0 R", 6 + i)).collect();
        let refs = refs.join(" ");
        let props: Vec<String> = (0..n_layers)
            .map(|i| format!("/L{} {} 0 R", i, 6 + i))
            .collect();
        let props = props.join(" ");
        (
            format!(
                "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{}] /D << /Order [{}] >> >> >>",
                refs, refs
            )
            .into_bytes(),
            format!(
                "/Resources << /ProcSet [/PDF] /Properties << {} >> >>",
                props
            )
            .into_bytes(),
        )
    };

    let obj1: Vec<u8> = {
        let mut v = Vec::with_capacity(catalog.len() + 24);
        v.extend_from_slice(b"1 0 obj\n");
        v.extend_from_slice(&catalog);
        v.extend_from_slice(b"\nendobj\n");
        v
    };
    let obj2: Vec<u8> = b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_vec();
    let obj3: Vec<u8> = {
        let mut v = Vec::with_capacity(96 + page_res.len());
        v.extend_from_slice(
            format!(
                "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents 4 0 R ",
                f4(w),
                f4(h)
            )
            .as_bytes(),
        );
        v.extend_from_slice(&page_res);
        v.extend_from_slice(b" >>\nendobj\n");
        v
    };
    let obj4: Vec<u8> = {
        let mut v = Vec::with_capacity(40 + content.len());
        v.extend_from_slice(
            format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes(),
        );
        v.extend_from_slice(&content);
        v.extend_from_slice(b"\nendstream\nendobj\n");
        v
    };
    let title_escaped = escaped_title
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|| std::borrow::Cow::Owned(pdf_escape(input.title)));
    let obj5: Vec<u8> = {
        let mut v = Vec::with_capacity(32 + title_escaped.len());
        v.extend_from_slice(b"5 0 obj\n<< /Title (");
        v.extend_from_slice(&title_escaped);
        v.extend_from_slice(b") /Producer (Narwhal 3D) >>\nendobj\n");
        v
    };
    let mut objects: Vec<Vec<u8>> = Vec::with_capacity(5 + n_layers);
    objects.push(obj1);
    objects.push(obj2);
    objects.push(obj3);
    objects.push(obj4);
    objects.push(obj5);
    for (i, name) in layer_names.iter().enumerate() {
        let name_escaped = pdf_escape(name);
        let mut v = Vec::with_capacity(32 + name_escaped.len());
        v.extend_from_slice(format!("{} 0 obj\n<< /Type /OCG /Name (", 6 + i).as_bytes());
        v.extend_from_slice(&name_escaped);
        v.extend_from_slice(b") >>\nendobj\n");
        objects.push(v);
    }

    let header: Vec<u8> = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let n = 6 + n_layers; // object numbers 1..(5 + n_layers), so n = 6 + n_layers entries
    let mut offsets = vec![0usize; n];
    let mut pos = header.len();
    for (i, body) in objects.iter().enumerate() {
        offsets[i + 1] = pos;
        pos += body.len();
    }
    let xref_pos = pos;
    let mut xref = String::with_capacity(64 + n * 20);
    xref.push_str("xref\n");
    xref.push_str(&format!("0 {}\n", n));
    xref.push_str("0000000000 65535 f \n");
    for off in &offsets[1..n] {
        xref.push_str(&format!("{:010} 00000 n \n", off));
    }
    xref.push_str("trailer\n");
    xref.push_str(&format!("<< /Size {} /Root 1 0 R /Info 5 0 R >>\n", n));
    xref.push_str("startxref\n");
    xref.push_str(&format!("{}\n", xref_pos));
    xref.push_str("%%EOF\n");
    let xref_bytes = xref.into_bytes();

    let total = header.len() + objects.iter().map(|o| o.len()).sum::<usize>() + xref_bytes.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&header);
    for o in &objects {
        out.extend_from_slice(o);
    }
    out.extend_from_slice(&xref_bytes);
    out
}

/// A conservative upper bound on `build_pdf`'s byte length, computable from the
/// input counts alone (no per-coordinate formatting). Guaranteed >= the actual
/// length, so a caller-owned buffer of this size is always large enough. The
/// Python adapter mirrors this bound when it allocates the output buffer.
fn capacity_bound(input: &PdfInput) -> usize {
    const FLOAT_MAX: usize = 24; // sign + 18 integer digits + '.' + 4 decimals + margin
    let total_seg: usize = input.seg_counts.iter().map(|c| *c as usize).sum();
    let content = input.stroke_count
        * (3 * FLOAT_MAX + 8 // colour
            + FLOAT_MAX + 2 // width
            + 2 * FLOAT_MAX + 2 // move
            + 2 // h, S
            + 40) // layer markers + newlines margin
        + total_seg * (6 * FLOAT_MAX + 2 + 1);
    let n_layers_upper = input.stroke_count + 1;
    let objects = 2048 + n_layers_upper * 128 + (6 + n_layers_upper) * 32;
    let strings = input.title.len() * 2 + input.layer_concat.len() * 2;
    content + objects + strings
}

/// The raw ABI input (caller-owned pointers + scalars), mirroring `obj::RawInput`.
struct RawInput {
    beziers: *const f64,
    total_segments: i64,
    seg_counts: *const i64,
    closed: *const i32,
    rgb: *const f64,
    widths: *const f64,
    layer_concat: *const u8,
    layer_lens: *const i64,
    title: *const u8,
    title_len: i64,
    page_w_mm: f64,
    page_h_mm: f64,
    stroke_count: i64,
}

/// Prepare + validate the raw ABI input into a `PdfInput`. The slices borrow
/// for the lifetime of the `&RawInput` (the data lives as long as the caller
/// guarantees, exactly as in `obj::prepare`).
fn prepare(raw: &RawInput) -> Result<PdfInput<'_>, i32> {
    if raw.total_segments < 0
        || raw.title_len < 0
        || raw.stroke_count < 0
        || raw.page_w_mm.is_nan()
        || raw.page_h_mm.is_nan()
    {
        return Err(ERR_INPUT);
    }
    let strokes = raw.stroke_count as usize;
    let segs = raw.total_segments as usize;
    let title_bytes = raw.title_len as usize;
    let beziers_len = segs.checked_mul(8).ok_or(ERR_INPUT)?;
    let beziers = unsafe { crate::checked_slice(raw.beziers, beziers_len) }.ok_or(ERR_NULL)?;
    let seg_counts = unsafe { crate::checked_slice(raw.seg_counts, strokes) }.ok_or(ERR_NULL)?;
    let closed = unsafe { crate::checked_slice(raw.closed, strokes) }.ok_or(ERR_NULL)?;
    let rgb = unsafe { crate::checked_slice(raw.rgb, strokes * 3) }.ok_or(ERR_NULL)?;
    let widths = unsafe { crate::checked_slice(raw.widths, strokes) }.ok_or(ERR_NULL)?;
    let layer_lens = unsafe { crate::checked_slice(raw.layer_lens, strokes) }.ok_or(ERR_NULL)?;
    let title = unsafe { crate::checked_slice(raw.title, title_bytes) }.ok_or(ERR_NULL)?;
    // layer_concat length must equal the sum of layer_lens (validated below).
    let mut concat_len = 0usize;
    let mut seg_sum = 0usize;
    for (sc, ll) in seg_counts.iter().zip(layer_lens.iter()) {
        if *sc < 0 || *ll < 0 {
            return Err(ERR_INPUT);
        }
        concat_len = concat_len.checked_add(*ll as usize).ok_or(ERR_INPUT)?;
        seg_sum = seg_sum.checked_add(*sc as usize).ok_or(ERR_INPUT)?;
    }
    if seg_sum != segs {
        return Err(ERR_INPUT);
    }
    let layer_concat =
        unsafe { crate::checked_slice(raw.layer_concat, concat_len) }.ok_or(ERR_NULL)?;
    Ok(PdfInput {
        beziers,
        seg_counts,
        closed,
        rgb,
        widths,
        layer_concat,
        layer_lens,
        title,
        page_w_mm: raw.page_w_mm,
        page_h_mm: raw.page_h_mm,
        stroke_count: strokes,
        full_precision: false,
    })
}

/// One-pass PDF encode into a caller-owned buffer (Q117-07).
///
/// Serializes the complete file EXACTLY ONCE (the content stream -- the
/// dominant cost -- is formatted a single time) and writes it into the
/// caller buffer, publishing `*out_written` (the exact byte count) only on
/// complete success. The caller allocates `out_capacity` from a conservative
/// arithmetic bound (mirrored by the Python adapter) that is guaranteed >= the
/// actual length. `*out_written` is left untouched on any failure (the caller
/// falls back to Python). No partial output is produced.
///
/// Returns `0` on success, otherwise a negative stable error code.
///
/// # Safety
///
/// All pointer arguments satisfy the crate's slice invariants (null allowed
/// only for a zero count), `out` is writable for `out_capacity` bytes, and
/// `out_written` is a valid initialized `i64` slot.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pdf_encode_into(
    beziers: *const f64,
    total_segments: i64,
    seg_counts: *const i64,
    closed: *const i32,
    rgb: *const f64,
    widths: *const f64,
    layer_concat: *const u8,
    layer_lens: *const i64,
    title: *const u8,
    title_len: i64,
    page_w_mm: f64,
    page_h_mm: f64,
    stroke_count: i64,
    out: *mut u8,
    out_capacity: usize,
    out_written: *mut i64,
) -> i32 {
    if out_written.is_null() {
        return ERR_NULL;
    }
    let raw = RawInput {
        beziers,
        total_segments,
        seg_counts,
        closed,
        rgb,
        widths,
        layer_concat,
        layer_lens,
        title,
        title_len,
        page_w_mm,
        page_h_mm,
        stroke_count,
    };
    let input = match prepare(&raw) {
        Ok(input) => input,
        Err(code) => return code,
    };
    // The capacity bound must hold (the caller guarantees it); it also bounds
    // the allocation below so a malformed/oversized input fails closed.
    let bound = capacity_bound(&input);
    if out_capacity < bound {
        return ERR_SIZE;
    }
    let bytes = build_pdf(&input);
    if bytes.len() > out_capacity {
        return ERR_SIZE;
    }
    if out.is_null() {
        return ERR_NULL;
    }
    let out_slice = match unsafe { crate::checked_slice_mut(out, bytes.len()) } {
        Some(o) => o,
        None => return ERR_SIZE,
    };
    out_slice.copy_from_slice(&bytes);
    *out_written = bytes.len() as i64;
    0
}

/// One-pass SVG encode into a caller-owned buffer (Q117-08). Uses the same
/// packed stroke layout as PDF, buckets first-seen layers once, and publishes
/// the exact byte count only after a complete successful serialization.
///
/// # Safety
///
/// Input pointers satisfy the crate slice invariants, `out` is writable for
/// `out_capacity` bytes, output regions do not overlap input regions, and
/// `out_written` is a valid initialized `i64` slot.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_svg_encode_into(
    beziers: *const f64,
    total_segments: i64,
    seg_counts: *const i64,
    closed: *const i32,
    rgb: *const f64,
    widths: *const f64,
    layer_concat: *const u8,
    layer_lens: *const i64,
    page_w_mm: f64,
    page_h_mm: f64,
    stroke_count: i64,
    out: *mut u8,
    out_capacity: usize,
    out_written: *mut i64,
) -> i32 {
    let raw = RawInput {
        beziers,
        total_segments,
        seg_counts,
        closed,
        rgb,
        widths,
        layer_concat,
        layer_lens,
        title: std::ptr::null(),
        title_len: 0,
        page_w_mm,
        page_h_mm,
        stroke_count,
    };
    unsafe { svg_encode(&raw, &SVG_LEGACY, out, out_capacity, out_written) }
}

/// One-pass SVG encode with every length in a paper UNIT (additive export; the
/// legacy `narwhal_pure_core_svg_encode_into` and ABI 1 are unchanged). Mirrors
/// Python `vector_export.write_svg(unit=(suffix, mm_per_unit, digits))` byte for
/// byte: `suffix` (at most 4 ASCII lowercase letters, e.g. `in`) is declared on
/// width/height, and width/height, viewBox, coordinates and stroke widths are
/// `mm / mm_per_unit` with `digits` (0..=12) decimals. A non-finite or
/// non-positive `mm_per_unit`, or an invalid suffix or digit count, is
/// `ERR_INPUT`; `*out_written` is published only on complete success.
///
/// # Safety
///
/// As `narwhal_pure_core_svg_encode_into`; `unit` is readable for `unit_len`
/// bytes (null allowed only when `unit_len` is 0).
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_svg_encode_unit_into(
    beziers: *const f64,
    total_segments: i64,
    seg_counts: *const i64,
    closed: *const i32,
    rgb: *const f64,
    widths: *const f64,
    layer_concat: *const u8,
    layer_lens: *const i64,
    page_w_mm: f64,
    page_h_mm: f64,
    stroke_count: i64,
    unit: *const u8,
    unit_len: i64,
    mm_per_unit: f64,
    digits: i32,
    out: *mut u8,
    out_capacity: usize,
    out_written: *mut i64,
) -> i32 {
    if !(0..=SVG_UNIT_MAX_LEN as i64).contains(&unit_len)
        || !(0..=SVG_UNIT_MAX_DIGITS).contains(&digits)
        || !mm_per_unit.is_finite()
        || mm_per_unit <= 0.0
    {
        return ERR_INPUT;
    }
    let suffix = match unsafe { crate::checked_slice(unit, unit_len as usize) } {
        Some(s) => s,
        None => return ERR_NULL,
    };
    if !suffix.iter().all(u8::is_ascii_lowercase) {
        return ERR_INPUT;
    }
    let suffix = match std::str::from_utf8(suffix) {
        Ok(s) => s,
        Err(_) => return ERR_INPUT,
    };
    let raw = RawInput {
        beziers,
        total_segments,
        seg_counts,
        closed,
        rgb,
        widths,
        layer_concat,
        layer_lens,
        title: std::ptr::null(),
        title_len: 0,
        page_w_mm,
        page_h_mm,
        stroke_count,
    };
    let unit = SvgUnit {
        suffix,
        mm_per_unit,
        digits: digits as usize,
        unclamped_rgb: false,
        full_precision: false,
    };
    unsafe { svg_encode(&raw, &unit, out, out_capacity, out_written) }
}

/// The shared body of both SVG exports: validate, bound, serialize once, copy.
///
/// # Safety
///
/// `raw` satisfies the crate slice invariants, `out` is writable for
/// `out_capacity` bytes, and `out_written` is null or a valid `i64` slot.
unsafe fn svg_encode(
    raw: &RawInput,
    unit: &SvgUnit,
    out: *mut u8,
    out_capacity: usize,
    out_written: *mut i64,
) -> i32 {
    if out_written.is_null() {
        return ERR_NULL;
    }
    let input = match prepare(raw) {
        Ok(input) => input,
        Err(code) => return code,
    };
    if std::str::from_utf8(input.layer_concat).is_err() {
        return ERR_INPUT;
    }
    let bound = svg_capacity_bound_in(&input, unit.digits);
    if out_capacity < bound {
        return ERR_SIZE;
    }
    let bytes = build_svg_in(&input, unit);
    if bytes.len() > out_capacity {
        return ERR_SIZE;
    }
    if out.is_null() {
        return ERR_NULL;
    }
    let out_slice = match unsafe { crate::checked_slice_mut(out, bytes.len()) } {
        Some(o) => o,
        None => return ERR_SIZE,
    };
    out_slice.copy_from_slice(&bytes);
    *out_written = bytes.len() as i64;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    // A small helper to build a PdfInput from a stroke list of
    // (nseg, closed, rgb, width_mm, layer) plus per-segment control points.
    struct StrokeSpec {
        segs: Vec<[f64; 8]>,
        closed: bool,
        rgb: [f64; 3],
        width_mm: f64,
        layer: &'static str,
    }

    fn input(strokes: &[StrokeSpec], title: &[u8], w: f64, h: f64) -> PdfInput<'static> {
        let stroke_count = strokes.len();
        let total_seg: usize = strokes.iter().map(|s| s.segs.len()).sum();
        let mut beziers = Vec::with_capacity(total_seg * 8);
        let mut seg_counts = Vec::with_capacity(stroke_count);
        let mut closed = Vec::with_capacity(stroke_count);
        let mut rgb = Vec::with_capacity(stroke_count * 3);
        let mut widths = Vec::with_capacity(stroke_count);
        let mut layer_concat = Vec::new();
        let mut layer_lens = Vec::with_capacity(stroke_count);
        for s in strokes {
            for seg in &s.segs {
                beziers.extend_from_slice(&seg[..]);
            }
            seg_counts.push(s.segs.len() as i64);
            closed.push(if s.closed { 1 } else { 0 });
            rgb.extend_from_slice(&s.rgb);
            widths.push(s.width_mm);
            layer_concat.extend_from_slice(s.layer.as_bytes());
            layer_lens.push(s.layer.len() as i64);
        }
        let beziers = Box::leak(beziers.into_boxed_slice());
        let seg_counts = Box::leak(seg_counts.into_boxed_slice());
        let closed = Box::leak(closed.into_boxed_slice());
        let rgb = Box::leak(rgb.into_boxed_slice());
        let widths = Box::leak(widths.into_boxed_slice());
        let layer_concat = Box::leak(layer_concat.into_boxed_slice());
        let layer_lens = Box::leak(layer_lens.into_boxed_slice());
        let title = Box::leak(title.to_vec().into_boxed_slice());
        PdfInput {
            beziers,
            seg_counts,
            closed,
            rgb,
            widths,
            layer_concat,
            layer_lens,
            title,
            page_w_mm: w,
            page_h_mm: h,
            stroke_count,
            full_precision: false,
        }
    }

    // The fixed no-layer two-stroke reference, pinned to the Python
    // `vector_export` output (REF_PDF_SHA256, 817 bytes).
    fn ref_strokes() -> Vec<StrokeSpec> {
        vec![
            StrokeSpec {
                segs: vec![[10., 20., 30., 40., 50., 60., 70., 80.]],
                closed: false,
                rgb: [1., 0., 0.],
                width_mm: 0.5,
                layer: "",
            },
            StrokeSpec {
                segs: vec![
                    [0., 0., 20., 10., 40., 10., 60., 0.],
                    [60., 0., 80., 10., 100., 10., 120., 0.],
                ],
                closed: true,
                rgb: [0., 0.5, 1.],
                width_mm: 1.0,
                layer: "",
            },
        ]
    }

    #[test]
    fn no_layer_pdf_matches_the_python_reference_byte_for_byte() {
        let got = build_pdf(&input(&ref_strokes(), b"ref", 210.0, 297.0));
        let want: &[u8] = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595.2756 841.8898] /Contents 4 0 R /Resources << /ProcSet [/PDF] >> >>\nendobj\n4 0 obj\n<< /Length 263 >>\nstream\n1.0000 0.0000 0.0000 RG\n1.4173 w\n28.3465 56.6929 m\n85.0394 113.3858 141.7323 170.0787 198.4252 226.7717 c\nS\n0.0000 0.5000 1.0000 RG\n2.8346 w\n0.0000 0.0000 m\n56.6929 28.3465 113.3858 28.3465 170.0787 0.0000 c\n226.7717 28.3465 283.4646 28.3465 340.1575 0.0000 c\nh\nS\nendstream\nendobj\n5 0 obj\n<< /Title (ref) /Producer (Narwhal 3D) >>\nendobj\nxref\n0 6\n0000000000 65535 f \n0000000015 00000 n \n0000000064 00000 n \n0000000121 00000 n \n0000000251 00000 n \n0000000565 00000 n \ntrailer\n<< /Size 6 /Root 1 0 R /Info 5 0 R >>\nstartxref\n622\n%%EOF\n";
        assert_eq!(
            got.len(),
            want.len(),
            "length {} vs {}",
            got.len(),
            want.len()
        );
        assert_eq!(&got, want, "byte-for-byte mismatch");
    }

    #[test]
    fn layered_pdf_matches_the_python_reference_byte_for_byte() {
        let strokes = vec![
            StrokeSpec {
                segs: vec![[10., 20., 30., 40., 50., 60., 70., 80.]],
                closed: false,
                rgb: [1., 0., 0.],
                width_mm: 0.5,
                layer: "Top",
            },
            StrokeSpec {
                segs: vec![[0., 0., 20., 10., 40., 10., 60., 0.]],
                closed: true,
                rgb: [0., 1., 0.],
                width_mm: 1.0,
                layer: "Walls (x2)",
            },
            StrokeSpec {
                segs: vec![[5., 5., 15., 15., 25., 15., 35., 5.]],
                closed: false,
                rgb: [0., 0., 1.],
                width_mm: 0.5,
                layer: "Top",
            },
        ];
        let got = build_pdf(&input(&strokes, b"layers", 210.0, 297.0));
        let want: &[u8] = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R 7 0 R] /D << /Order [6 0 R 7 0 R] >> >> >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595.2756 841.8898] /Contents 4 0 R /Resources << /ProcSet [/PDF] /Properties << /L0 6 0 R /L1 7 0 R >> >> >>\nendobj\n4 0 obj\n<< /Length 362 >>\nstream\n/OC /L0 BDC\n1.0000 0.0000 0.0000 RG\n1.4173 w\n28.3465 56.6929 m\n85.0394 113.3858 141.7323 170.0787 198.4252 226.7717 c\nS\nEMC\n/OC /L1 BDC\n0.0000 1.0000 0.0000 RG\n2.8346 w\n0.0000 0.0000 m\n56.6929 28.3465 113.3858 28.3465 170.0787 0.0000 c\nh\nS\nEMC\n/OC /L0 BDC\n0.0000 0.0000 1.0000 RG\n1.4173 w\n14.1732 14.1732 m\n42.5197 42.5197 70.8661 42.5197 99.2126 14.1732 c\nS\nEMC\nendstream\nendobj\n5 0 obj\n<< /Title (layers) /Producer (Narwhal 3D) >>\nendobj\n6 0 obj\n<< /Type /OCG /Name (Top) >>\nendobj\n7 0 obj\n<< /Type /OCG /Name (Walls \\(x2\\)) >>\nendobj\nxref\n0 8\n0000000000 65535 f \n0000000015 00000 n \n0000000134 00000 n \n0000000191 00000 n \n0000000359 00000 n \n0000000772 00000 n \n0000000832 00000 n \n0000000876 00000 n \ntrailer\n<< /Size 8 /Root 1 0 R /Info 5 0 R >>\nstartxref\n929\n%%EOF\n";
        assert_eq!(
            got.len(),
            want.len(),
            "length {} vs {}",
            got.len(),
            want.len()
        );
        assert_eq!(&got, want, "byte-for-byte mismatch");
    }

    #[test]
    fn empty_strokes_produce_a_blank_page() {
        let got = build_pdf(&input(&[], b"", 210.0, 297.0));
        // 549 bytes, matching the Python empty case; the content stream is
        // empty (/Length 0) but the object layout and xref are intact. (The
        // header carries the Latin-1 binary marker bytes 0xe2 0xe3 0xcf 0xd3,
        // so the whole file is not valid UTF-8 -- check the ASCII parts as
        // bytes, not via a str.)
        assert_eq!(got.len(), 549, "empty PDF length");
        fn has(haystack: &[u8], needle: &[u8]) -> bool {
            haystack.windows(needle.len()).any(|w| w == needle)
        }
        assert!(
            has(&got, b"<< /Length 0 >>"),
            "content stream must be empty"
        );
        assert!(has(&got, b"startxref"), "xref present");
        assert!(got.ends_with(b"%%EOF\n"), "ends with %%EOF");
    }

    /// Q117-07 named-invariant mutation target: "offset one xref entry; reader/xref
    /// checks must go RED." This test reproduces the Python reader's xref check
    /// (``spike/test_vector_export.py::_xref_offsets`` + "every xref offset points
    /// at the bytes `N 0 obj`") inside Rust so a mutation of the xref offset
    /// table is caught here without a full PDF reader.
    #[test]
    fn xref_offsets_point_at_the_correct_object_marker() {
        // Two strokes, two layers: 7 objects total (5 base + 2 OCGs).
        let got = build_pdf(&input(
            &[
                StrokeSpec {
                    segs: vec![[2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0]],
                    closed: false,
                    rgb: [1.0, 0.0, 0.0],
                    width_mm: 0.5,
                    layer: "cut",
                },
                StrokeSpec {
                    segs: vec![[1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0]],
                    closed: true,
                    rgb: [0.0, 1.0, 0.0],
                    width_mm: 0.3,
                    layer: "drill",
                },
            ],
            b"T",
            210.0,
            297.0,
        ));
        // Find the xref table (after the last \\nxref\\n).
        let xref_idx = got
            .windows(6)
            .position(|w| w == b"\nxref\n")
            .expect("no xref table");
        let xref = &got[xref_idx + 1..];
        // Parse "N M" header and collect the N object offsets (in order).
        let header_end = xref.windows(1).position(|w| w == b"\n").unwrap() + 1;
        let count_line_end = xref[header_end..]
            .windows(1)
            .position(|w| w == b"\n")
            .unwrap()
            + 1;
        let count_line =
            std::str::from_utf8(&xref[header_end..header_end + count_line_end - 1]).unwrap();
        let count: usize = count_line
            .split_once(' ')
            .unwrap()
            .1
            .parse()
            .expect("xref count line");
        // Walk the entries: each is exactly 20 bytes, "0000000000 65535 f \n" or
        // "0000000000 00000 n \n". The first entry is the free-object entry
        // (object 0). The rest are object 1..count.
        let mut entries = Vec::new();
        let mut i = header_end + count_line_end;
        for _ in 0..count {
            let entry = &xref[i..i + 20];
            let off: usize = std::str::from_utf8(&entry[..10])
                .unwrap()
                .parse()
                .expect("offset");
            entries.push(off);
            i += 20;
        }
        assert_eq!(entries.len(), count, "entry count");
        // entries[0] is object 0 (free, offset 0).
        assert_eq!(entries[0], 0, "object 0 must be the free entry at offset 0");
        // For each object number 1..count, the xref entry's offset must point
        // at the bytes "<N> 0 obj" — this is exactly the invariant the Python
        // reader (``spike/test_vector_export.py``) asserts.
        for (obj_num, off) in entries[1..].iter().enumerate() {
            let expected = format!("{} 0 obj", obj_num + 1);
            let at = &got[*off..*off + expected.len()];
            assert_eq!(
                at,
                expected.as_bytes(),
                "xref entry for object {} points at {:?}, expected {:?}",
                obj_num + 1,
                std::str::from_utf8(at).unwrap_or("<non-utf8>"),
                expected
            );
        }
    }

    #[test]
    fn pdf_escape_matches_python() {
        assert_eq!(pdf_escape(b"abc"), b"abc");
        assert_eq!(pdf_escape(b"a(b)c"), b"a\\(b\\)c");
        assert_eq!(pdf_escape(b"\\\\"), b"\\\\\\\\");
        assert_eq!(pdf_escape(b"\\("), b"\\\\\\(");
        assert_eq!(pdf_escape(b"Walls (x2)"), b"Walls \\(x2\\)");
    }

    #[test]
    fn f4_matches_python_ties_to_even() {
        assert_eq!(f4(0.00005), "0.0001");
        assert_eq!(f4(9999.99995), "9999.9999");
        assert_eq!(f4(-1.00005), "-1.0001");
        assert_eq!(f4(2.5), "2.5000");
        assert_eq!(f4(0.0), "0.0000");
    }

    #[test]
    fn capacity_bound_is_at_least_the_actual_length() {
        for strokes in [
            ref_strokes(),
            vec![],
            (0..200)
                .map(|i| StrokeSpec {
                    segs: vec![[
                        i as f64,
                        0.,
                        (i + 1) as f64,
                        1.,
                        (i + 2) as f64,
                        2.,
                        (i + 3) as f64,
                        3.,
                    ]],
                    closed: i % 3 == 0,
                    rgb: [
                        (i % 7) as f64 / 7.,
                        (i % 5) as f64 / 5.,
                        (i % 11) as f64 / 11.,
                    ],
                    width_mm: 0.25 + (i % 4) as f64 * 0.5,
                    layer: if i % 2 == 0 { "L" } else { "" },
                })
                .collect::<Vec<_>>(),
        ] {
            let inp = input(&strokes, b"title (with \\ parens)", 210.0, 297.0);
            let actual = build_pdf(&inp).len();
            let bound = capacity_bound(&inp);
            assert!(
                bound >= actual,
                "capacity_bound {} < actual {} (n_strokes={})",
                bound,
                actual,
                strokes.len()
            );
        }
    }

    #[test]
    fn one_pass_encode_publishes_exact_count_and_byte_matches() {
        let strokes = ref_strokes();
        let inp = input(&strokes, b"ref", 210.0, 297.0);
        let bound = capacity_bound(&inp);
        let mut buf = vec![0u8; bound];
        let mut written = 0i64;
        let rc = unsafe {
            narwhal_pure_core_pdf_encode_into(
                inp.beziers.as_ptr(),
                inp.seg_counts.iter().sum::<i64>(),
                inp.seg_counts.as_ptr(),
                inp.closed.as_ptr(),
                inp.rgb.as_ptr(),
                inp.widths.as_ptr(),
                inp.layer_concat.as_ptr(),
                inp.layer_lens.as_ptr(),
                inp.title.as_ptr(),
                inp.title.len() as i64,
                210.0,
                297.0,
                inp.stroke_count as i64,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(written as usize, 817);
        let want = build_pdf(&inp);
        assert_eq!(&buf[..written as usize], want.as_slice());
    }

    #[test]
    fn insufficient_capacity_rejects_and_leaves_written_untouched() {
        let strokes = ref_strokes();
        let inp = input(&strokes, b"ref", 210.0, 297.0);
        let mut buf = vec![0u8; 10];
        let mut written = 12345i64;
        let rc = unsafe {
            narwhal_pure_core_pdf_encode_into(
                inp.beziers.as_ptr(),
                inp.seg_counts.iter().sum::<i64>(),
                inp.seg_counts.as_ptr(),
                inp.closed.as_ptr(),
                inp.rgb.as_ptr(),
                inp.widths.as_ptr(),
                inp.layer_concat.as_ptr(),
                inp.layer_lens.as_ptr(),
                inp.title.as_ptr(),
                inp.title.len() as i64,
                210.0,
                297.0,
                inp.stroke_count as i64,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(written, 12345, "written must be untouched on failure");
    }

    #[test]
    fn mismatched_segment_sum_rejects() {
        // seg_counts sum (4) != total_segments (3) -> ERR_INPUT from prepare.
        // Call `prepare` directly so the export's null-buffer guard (which
        // would return ERR_NULL first) is not in the way. Every array is bound
        // to a local so its backing store outlives the `prepare` call.
        let beziers = [0f64; 32];
        let seg_counts = [2i64, 2];
        let closed = [0i32, 0];
        let rgb = [0f64; 6];
        let widths = [0.25f64, 0.25];
        let layer_lens = [0i64, 0];
        let raw = RawInput {
            beziers: beziers.as_ptr(),
            total_segments: 3,
            seg_counts: seg_counts.as_ptr(),
            closed: closed.as_ptr(),
            rgb: rgb.as_ptr(),
            widths: widths.as_ptr(),
            layer_concat: std::ptr::null(),
            layer_lens: layer_lens.as_ptr(),
            title: std::ptr::null(),
            title_len: 0,
            page_w_mm: 210.0,
            page_h_mm: 297.0,
            stroke_count: 2,
        };
        assert!(matches!(prepare(&raw), Err(ERR_INPUT)));
    }

    #[test]
    fn svg_escapes_ampersands_and_matches_document_contract() {
        let strokes = vec![StrokeSpec {
            segs: vec![[0., 0., 1., 2., 3., 4., 5., 6.]],
            closed: true,
            rgb: [0.5, 0.0, 1.0],
            width_mm: 0.25,
            layer: "cut & etch",
        }];
        let got = build_svg(&input(&strokes, b"", 210.0, 297.0));
        let text = std::str::from_utf8(&got).unwrap();
        assert!(text.contains("inkscape:label=\"cut &amp; etch\""));
        assert!(
            text.contains("M 0.0000 297.0000 C 1.0000 295.0000 3.0000 293.0000 5.0000 291.0000 Z")
        );
        assert!(text.ends_with("</svg>\n"));
    }

    #[test]
    fn svg_encode_into_publishes_exact_count() {
        let strokes = ref_strokes();
        let inp = input(&strokes, b"", 210.0, 297.0);
        let mut buf = vec![0u8; svg_capacity_bound(&inp)];
        let mut written = -1i64;
        let rc = unsafe {
            narwhal_pure_core_svg_encode_into(
                inp.beziers.as_ptr(),
                inp.seg_counts.iter().sum(),
                inp.seg_counts.as_ptr(),
                inp.closed.as_ptr(),
                inp.rgb.as_ptr(),
                inp.widths.as_ptr(),
                inp.layer_concat.as_ptr(),
                inp.layer_lens.as_ptr(),
                210.0,
                297.0,
                inp.stroke_count as i64,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(&buf[..written as usize], build_svg(&inp));
    }

    const INCH: SvgUnit<'static> = SvgUnit {
        suffix: "in",
        mm_per_unit: 25.4,
        digits: 6,
        unclamped_rgb: false,
        full_precision: false,
    };

    #[test]
    fn svg_in_inches_declares_the_unit_and_converts_every_length() {
        let strokes = vec![StrokeSpec {
            segs: vec![[0., 0., 25.4, 50.8, 50.8, 50.8, 76.2, 0.]],
            closed: false,
            rgb: [0.0, 0.0, 0.0],
            width_mm: 0.254,
            layer: "",
        }];
        let got = build_svg_in(&input(&strokes, b"", 279.4, 215.9), &INCH);
        let text = std::str::from_utf8(&got).unwrap();
        assert!(
            text.contains(
                "width=\"11.000000in\" height=\"8.500000in\" viewBox=\"0 0 11.000000 8.500000\""
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "d=\"M 0.000000 8.500000 C 1.000000 6.500000 2.000000 6.500000 3.000000 8.500000\""
            ),
            "{text}"
        );
        assert!(text.contains("stroke-width=\"0.010000\""), "{text}");
        // the legacy unit is the old document, byte for byte
        let inp = input(&ref_strokes(), b"", 210.0, 297.0);
        assert_eq!(build_svg_in(&inp, &SVG_LEGACY), build_svg(&inp));
    }

    fn encode_unit(
        inp: &PdfInput,
        unit: &[u8],
        mm: f64,
        digits: i32,
        buf: &mut [u8],
    ) -> (i32, i64) {
        let mut written = -1i64;
        let rc = unsafe {
            narwhal_pure_core_svg_encode_unit_into(
                inp.beziers.as_ptr(),
                inp.seg_counts.iter().sum(),
                inp.seg_counts.as_ptr(),
                inp.closed.as_ptr(),
                inp.rgb.as_ptr(),
                inp.widths.as_ptr(),
                inp.layer_concat.as_ptr(),
                inp.layer_lens.as_ptr(),
                inp.page_w_mm,
                inp.page_h_mm,
                inp.stroke_count as i64,
                unit.as_ptr(),
                unit.len() as i64,
                mm,
                digits,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        };
        (rc, written)
    }

    #[test]
    fn svg_encode_unit_into_publishes_or_refuses_without_writing() {
        let strokes = ref_strokes();
        let inp = input(&strokes, b"", 279.4, 215.9);
        let mut buf = vec![0u8; svg_capacity_bound_in(&inp, 6)];
        let (rc, written) = encode_unit(&inp, b"in", 25.4, 6, &mut buf);
        assert_eq!(rc, 0);
        assert_eq!(&buf[..written as usize], build_svg_in(&inp, &INCH));
        for (unit, mm, digits) in [
            (&b"IN"[..], 25.4, 6),
            (&b"in\""[..], 25.4, 6),
            (&b"inchs"[..], 25.4, 6),
            (&b"in"[..], 0.0, 6),
            (&b"in"[..], f64::NAN, 6),
            (&b"in"[..], f64::INFINITY, 6),
            (&b"in"[..], 25.4, 13),
            (&b"in"[..], 25.4, -1),
        ] {
            let (rc, written) = encode_unit(&inp, unit, mm, digits, &mut buf);
            assert_eq!((rc, written), (ERR_INPUT, -1), "{unit:?} {mm} {digits}");
        }
        let mut small = vec![0u8; 16];
        assert_eq!(
            encode_unit(&inp, b"in", 25.4, 6, &mut small),
            (ERR_SIZE, -1)
        );
    }
}

// Additive required ownership ABI. The original encode-into ABIs above retain
// their signatures and legacy unit/RGB admission rules.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VectorDoublesV1 {
    pub data: *const f64,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VectorIntsV1 {
    pub data: *const i64,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VectorFlagsV1 {
    pub data: *const i32,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VectorBytesV1 {
    pub data: *const u8,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VectorRequestV1 {
    pub size: usize,
    pub format: u32, // 0 PDF, 1 SVG; AI deliberately uses PDF
    pub digits: i32,
    pub page_w_mm: f64,
    pub page_h_mm: f64,
    pub unit_mm: f64,
    pub segments: usize,
    pub beziers: VectorDoublesV1,
    pub counts: VectorIntsV1,
    pub closed: VectorFlagsV1,
    pub rgb: VectorDoublesV1,
    pub widths: VectorDoublesV1,
    pub layers: VectorBytesV1,
    pub layer_lengths: VectorIntsV1,
    pub title: VectorBytesV1,
    pub unit: VectorBytesV1,
    pub title_parts: VectorIntsV1, // empty for str; original iterable atom lengths
}
pub struct VectorEncodedV1 {
    bytes: Vec<u8>,
}
const VECTOR_MAX_BYTES: usize = 512 * 1024 * 1024;
const VECTOR_MAX_NAMES: usize = 64 * 1024 * 1024;
const VECTOR_MAX_DIGITS: i32 = 4096;
const VECTOR_NONFINITE: i32 = -4;
const VECTOR_UNIT: i32 = -5;

fn vector_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let size = len.checked_mul(std::mem::size_of::<T>())?;
    if size > isize::MAX as usize {
        return None;
    }
    Some((ptr as usize, (ptr as usize).checked_add(size)?))
}
fn vector_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn vector_prepare(r: &VectorRequestV1) -> Result<PdfInput<'_>, i32> {
    let n = r.counts.len;
    if n > 1_000_000
        || r.segments > 2_000_000
        || r.layers.len > VECTOR_MAX_NAMES
        || r.title.len > VECTOR_MAX_NAMES
        || r.unit.len > 1_048_576
        || r.title_parts.len > 1_000_000
        || !(0..=VECTOR_MAX_DIGITS).contains(&r.digits)
    {
        return Err(ERR_SIZE);
    }
    if r.format > 1
        || r.beziers.len != r.segments * 8
        || r.closed.len != n
        || r.rgb.len != n * 3
        || r.widths.len != n
        || r.layer_lengths.len != n
    {
        return Err(ERR_INPUT);
    }
    if r.format == 1 && (!r.unit_mm.is_finite() || r.unit_mm <= 0.0) {
        return Err(VECTOR_UNIT);
    }
    // Budget formatting before allocation, including the full finite f64 integer
    // range, precision, escaping and per-layer objects. Bounds are intentional,
    // named resource limits, not a practical-coordinate approximation.
    let floats = (320usize + r.digits as usize)
        .checked_mul(8)
        .ok_or(ERR_SIZE)?;
    // Every stroke emits its width even when it contains no cubic segments.
    let estimate = n
        .checked_mul(2400 + r.digits as usize)
        .and_then(|v| v.checked_add(r.segments.checked_mul(floats)?))
        .and_then(|v| v.checked_add(r.layers.len.checked_mul(6)?))
        .and_then(|v| v.checked_add(r.title.len.checked_mul(2)?))
        .and_then(|v| v.checked_add(r.unit.len.checked_mul(2)?))
        .and_then(|v| v.checked_add((320 + r.digits as usize) * 4 + 4096))
        .ok_or(ERR_SIZE)?;
    if estimate > VECTOR_MAX_BYTES {
        return Err(ERR_SIZE);
    }
    let counts = unsafe { crate::checked_slice(r.counts.data, n) }.ok_or(ERR_NULL)?;
    let lengths = unsafe { crate::checked_slice(r.layer_lengths.data, n) }.ok_or(ERR_NULL)?;
    let mut seg_sum = 0usize;
    let mut layer_sum = 0usize;
    for (&count, &length) in counts.iter().zip(lengths) {
        if count < 0 || length < 0 {
            return Err(ERR_INPUT);
        }
        seg_sum = seg_sum.checked_add(count as usize).ok_or(ERR_SIZE)?;
        layer_sum = layer_sum.checked_add(length as usize).ok_or(ERR_SIZE)?;
    }
    if seg_sum != r.segments || layer_sum != r.layers.len {
        return Err(ERR_INPUT);
    }
    let bz = unsafe { crate::checked_slice(r.beziers.data, r.beziers.len) }.ok_or(ERR_NULL)?;
    let rgb = unsafe { crate::checked_slice(r.rgb.data, r.rgb.len) }.ok_or(ERR_NULL)?;
    let widths = unsafe { crate::checked_slice(r.widths.data, n) }.ok_or(ERR_NULL)?;
    let closed = unsafe { crate::checked_slice(r.closed.data, n) }.ok_or(ERR_NULL)?;
    let layers = unsafe { crate::checked_slice(r.layers.data, r.layers.len) }.ok_or(ERR_NULL)?;
    let title = unsafe { crate::checked_slice(r.title.data, r.title.len) }.ok_or(ERR_NULL)?;
    let unit = unsafe { crate::checked_slice(r.unit.data, r.unit.len) }.ok_or(ERR_NULL)?;
    let title_parts =
        unsafe { crate::checked_slice(r.title_parts.data, r.title_parts.len) }.ok_or(ERR_NULL)?;
    if !title_parts.is_empty() {
        let mut total = 0usize;
        for &length in title_parts {
            if length < 0 {
                return Err(ERR_INPUT);
            }
            total = total.checked_add(length as usize).ok_or(ERR_SIZE)?;
        }
        if r.format != 0 || total != r.title.len {
            return Err(ERR_INPUT);
        }
    }

    if !r.page_w_mm.is_finite()
        || !r.page_h_mm.is_finite()
        || bz.iter().chain(rgb).chain(widths).any(|v| !v.is_finite())
    {
        return Err(VECTOR_NONFINITE);
    }
    if closed.iter().any(|v| *v != 0 && *v != 1) {
        return Err(ERR_INPUT);
    }
    if r.format == 0 {
        if [r.page_w_mm, r.page_h_mm]
            .iter()
            .chain(bz)
            .chain(widths)
            .any(|v| !(v * MM_TO_PT).is_finite())
        {
            return Err(VECTOR_NONFINITE);
        }
    } else {
        if std::str::from_utf8(unit).is_err() {
            return Err(ERR_INPUT);
        }
        let mut off = 0;
        for &length in lengths {
            let end = off + length as usize;
            if std::str::from_utf8(&layers[off..end]).is_err() {
                return Err(ERR_INPUT);
            }
            off = end;
        }
        if [r.page_w_mm, r.page_h_mm]
            .iter()
            .chain(widths)
            .any(|v| !(v / r.unit_mm).is_finite())
            || bz.chunks_exact(2).any(|p| {
                !(p[0] / r.unit_mm).is_finite() || !((r.page_h_mm - p[1]) / r.unit_mm).is_finite()
            })
            || rgb.iter().any(|v| !(v * 255.0).is_finite())
        {
            return Err(VECTOR_NONFINITE);
        }
    }
    Ok(PdfInput {
        beziers: bz,
        seg_counts: counts,
        closed,
        rgb,
        widths,
        layer_concat: layers,
        layer_lens: lengths,
        title,
        page_w_mm: r.page_w_mm,
        page_h_mm: r.page_h_mm,
        stroke_count: n,
        full_precision: false,
    })
}

/// Encode once into a Rust-owned result. On refusal no handle is published.
/// # Safety
/// All nonempty spans name live allocations of their declared lengths. Request
/// and handle slot are aligned, live and nonoverlapping; inputs cannot overlap
/// the handle slot. Invalid address/alignment/alias metadata is left untouched.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_vector_encode_v1(
    request: *const VectorRequestV1,
    result: *mut *mut VectorEncodedV1,
) -> i32 {
    let Some(rr) = vector_range(request, 1) else {
        return ERR_NULL;
    };
    let Some(or) = vector_range(result, 1) else {
        return ERR_NULL;
    };
    if vector_overlap(rr, or) {
        return ERR_INPUT;
    }
    let r = &*request;
    if r.size != std::mem::size_of::<VectorRequestV1>() {
        return ERR_INPUT;
    }
    macro_rules! span {
        ($s:expr) => {{
            let Some(range) = vector_range($s.data, $s.len) else {
                return ERR_NULL;
            };
            if vector_overlap(range, or) {
                return ERR_INPUT;
            }
        }};
    }
    span!(r.beziers);
    span!(r.counts);
    span!(r.closed);
    span!(r.rgb);
    span!(r.widths);
    span!(r.layers);
    span!(r.layer_lengths);
    span!(r.title);
    span!(r.unit);
    span!(r.title_parts);
    *result = std::ptr::null_mut();
    let input = match vector_prepare(r) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let bytes = if r.format == 0 {
        if r.title_parts.len == 0 {
            build_pdf(&input)
        } else {
            let lengths = crate::checked_slice(r.title_parts.data, r.title_parts.len).unwrap();
            let mut escaped = Vec::new();
            let mut offset = 0;
            for &length in lengths {
                let atom = &input.title[offset..offset + length as usize];
                // Original _pdf_escape iterated title atoms, not their characters.
                // Preserve accepted non-string iterables without a Python engine.
                if atom.len() == 1 {
                    escaped.extend_from_slice(&pdf_escape(atom));
                } else {
                    escaped.extend_from_slice(atom);
                }
                offset += length as usize;
            }
            build_pdf_title(&input, Some(&escaped))
        }
    } else {
        let unit = match crate::checked_slice(r.unit.data, r.unit.len)
            .and_then(|b| std::str::from_utf8(b).ok())
        {
            Some(v) => v,
            None => return ERR_INPUT,
        };
        build_svg_in(
            &input,
            &SvgUnit {
                suffix: unit,
                mm_per_unit: r.unit_mm,
                digits: r.digits as usize,
                unclamped_rgb: true,
                full_precision: false,
            },
        )
    };
    if bytes.len() > VECTOR_MAX_BYTES {
        return ERR_SIZE;
    }
    if !vector_valid_document(r.format, &bytes) {
        return -6;
    }
    *result = Box::into_raw(Box::new(VectorEncodedV1 { bytes }));
    0
}

/// One stroked path of a page, for [`encode_page`] (`vector_export.Stroke`): cubic
/// Beziers in page millimetres (origin bottom-left, y up), stroke colour 0..1, width.
#[derive(Clone, Debug, PartialEq)]
pub struct PageStroke {
    pub beziers: Vec<[[f64; 2]; 4]>,
    pub closed: bool,
    pub rgb: [f64; 3],
    pub width_mm: f64,
    pub layer: String,
}

/// The Rust caller's form of `vector_export.write_pdf` / `write_svg`: the complete,
/// validated document. `svg_unit` None writes PDF (also the .ai file); Some((suffix,
/// mm per unit, digits)) writes SVG in that unit. PDF text is Latin-1, as the Python
/// writer encodes it: a title or layer name outside it is refused (`ERR_INPUT`).
pub fn encode_page(
    strokes: &[PageStroke],
    page_w_mm: f64,
    page_h_mm: f64,
    title: &str,
    svg_unit: Option<(&str, f64, i32)>,
) -> Result<Vec<u8>, i32> {
    let pdf = svg_unit.is_none();
    let latin1 = |t: &str| -> Result<Vec<u8>, i32> {
        t.chars()
            .map(|c| u8::try_from(u32::from(c)).map_err(|_| ERR_INPUT))
            .collect()
    };
    let mut bz = Vec::new();
    let (mut counts, mut flags, mut rgb, mut widths) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut layers, mut lens) = (Vec::new(), Vec::new());
    for s in strokes {
        counts.push(s.beziers.len() as i64);
        bz.extend(s.beziers.iter().flatten().flatten().copied());
        rgb.extend(s.rgb);
        widths.push(s.width_mm);
        flags.push(i32::from(s.closed));
        let name = if pdf {
            latin1(&s.layer)?
        } else {
            s.layer.as_bytes().to_vec()
        };
        lens.push(name.len() as i64);
        layers.extend(name);
    }
    let title = if pdf { latin1(title)? } else { Vec::new() };
    let (suffix, unit_mm, digits) = svg_unit.unwrap_or(("", 1.0, 4));
    let d = |v: &[f64]| VectorDoublesV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let b = |v: &[u8]| VectorBytesV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let i = |v: &[i64]| VectorIntsV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let request = VectorRequestV1 {
        size: std::mem::size_of::<VectorRequestV1>(),
        format: u32::from(!pdf),
        digits,
        page_w_mm,
        page_h_mm,
        unit_mm,
        segments: bz.len() / 8,
        beziers: d(&bz),
        counts: i(&counts),
        closed: VectorFlagsV1 {
            data: flags.as_ptr(),
            len: flags.len(),
        },
        rgb: d(&rgb),
        widths: d(&widths),
        layers: b(&layers),
        layer_lengths: i(&lens),
        title: b(&title),
        unit: b(suffix.as_bytes()),
        title_parts: i(&[]),
    };
    let mut out: *mut VectorEncodedV1 = std::ptr::null_mut();
    // SAFETY: every span borrows a live local Vec/slice for this call; `out` is a
    // separate local slot.
    let code = unsafe { narwhal_pure_core_vector_encode_v1(&request, &mut out) };
    if code != 0 || out.is_null() {
        return Err(if code != 0 { code } else { ERR_INPUT });
    }
    // SAFETY: a non-null handle was boxed by vector_encode_v1 and is owned here.
    Ok(unsafe { Box::from_raw(out) }.bytes)
}

/// [`encode_page`] for SVG, except that a stroke with `exact[i]` Some is written from
/// those segments -- circles, arcs and ellipses as EXACT SVG `A` arcs -- instead of
/// its cubic Beziers (which still decide nothing but validation). Strokes with
/// None, and a document with no exact stroke, are byte-identical to
/// [`encode_page`].
pub fn encode_svg_page_exact(
    strokes: &[PageStroke],
    exact: &[Option<Vec<PageSegment>>],
    page_w_mm: f64,
    page_h_mm: f64,
    svg_unit: (&str, f64, i32),
) -> Result<Vec<u8>, i32> {
    if exact.iter().all(Option::is_none) {
        return encode_page(strokes, page_w_mm, page_h_mm, "", Some(svg_unit));
    }
    if exact.len() != strokes.len() {
        return Err(ERR_INPUT);
    }
    for seg in exact.iter().flatten().flatten() {
        let finite = match seg {
            PageSegment::Cubic(c) => c.iter().flatten().all(|v| v.is_finite()),
            PageSegment::Arc {
                start,
                end,
                rx,
                ry,
                rotation_deg,
                ..
            } => {
                start.iter().chain(end).all(|v| v.is_finite())
                    && rx.is_finite()
                    && ry.is_finite()
                    && rotation_deg.is_finite()
                    && *rx > 0.0
                    && *ry > 0.0
            }
        };
        if !finite {
            return Err(ERR_INPUT);
        }
    }
    let (suffix, unit_mm, digits) = svg_unit;
    let mut bz = Vec::new();
    let (mut counts, mut flags, mut rgb, mut widths) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut layers, mut lens) = (Vec::new(), Vec::new());
    for s in strokes {
        counts.push(s.beziers.len() as i64);
        bz.extend(s.beziers.iter().flatten().flatten().copied());
        rgb.extend(s.rgb);
        widths.push(s.width_mm);
        flags.push(i32::from(s.closed));
        lens.push(s.layer.len() as i64);
        layers.extend(s.layer.as_bytes());
    }
    let d = |v: &[f64]| VectorDoublesV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let b = |v: &[u8]| VectorBytesV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let i = |v: &[i64]| VectorIntsV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let request = VectorRequestV1 {
        size: std::mem::size_of::<VectorRequestV1>(),
        format: 1,
        digits,
        page_w_mm,
        page_h_mm,
        unit_mm,
        segments: bz.len() / 8,
        beziers: d(&bz),
        counts: i(&counts),
        closed: VectorFlagsV1 {
            data: flags.as_ptr(),
            len: flags.len(),
        },
        rgb: d(&rgb),
        widths: d(&widths),
        layers: b(&layers),
        layer_lengths: i(&lens),
        title: b(&[]),
        unit: b(suffix.as_bytes()),
        title_parts: i(&[]),
    };
    let input = vector_prepare(&request)?;
    let bytes = build_svg_exact(
        &input,
        &SvgUnit {
            suffix,
            mm_per_unit: unit_mm,
            digits: usize::try_from(digits).map_err(|_| ERR_INPUT)?,
            unclamped_rgb: true,
            full_precision: false,
        },
        exact,
    );
    if bytes.len() > VECTOR_MAX_BYTES || !vector_valid_document(1, &bytes) {
        return Err(ERR_SIZE);
    }
    Ok(bytes)
}

/// # Safety
/// Handle is live and was returned by vector_encode_v1; null has length zero.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_vector_len_v1(result: *const VectorEncodedV1) -> usize {
    if result.is_null() {
        0
    } else {
        (*result).bytes.len()
    }
}

/// Transactional copy; a short/null/aliased output never changes payload/count.
/// # Safety
/// Handle is live, output spans live for the declared capacity; written is live.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_vector_copy_v1(
    result: *const VectorEncodedV1,
    out: *mut u8,
    capacity: usize,
    written: *mut usize,
) -> i32 {
    let Some(hr) = vector_range(result, 1) else {
        return ERR_NULL;
    };
    let Some(wr) = vector_range(written, 1) else {
        return ERR_NULL;
    };
    let Some(or) = vector_range(out, capacity) else {
        return ERR_NULL;
    };
    let bytes = &(*result).bytes;
    let br = vector_range(bytes.as_ptr(), bytes.len()).unwrap();
    if [hr, br, wr].iter().any(|&r| vector_overlap(r, or))
        || vector_overlap(wr, hr)
        || vector_overlap(wr, br)
    {
        return ERR_INPUT;
    }
    if capacity < bytes.len() {
        return ERR_SIZE;
    }
    let Some(output) = crate::checked_slice_mut(out, capacity) else {
        return ERR_NULL;
    };
    output[..bytes.len()].copy_from_slice(bytes);
    *written = bytes.len();
    0
}
/// # Safety
/// Free exactly once the handle returned by vector_encode_v1; null is allowed.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_vector_free_v1(result: *mut VectorEncodedV1) {
    if !result.is_null() {
        drop(Box::from_raw(result));
    }
}

fn vector_valid_document(format: u32, bytes: &[u8]) -> bool {
    if format == 1 {
        return std::str::from_utf8(bytes).is_ok()
            && bytes.starts_with(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg ")
            && bytes.ends_with(b"</svg>\n");
    }
    if format != 0 || !bytes.starts_with(b"%PDF-1.4\n") || !bytes.ends_with(b"%%EOF\n") {
        return false;
    }
    let marker = b"startxref\n";
    let Some(position) = bytes.windows(marker.len()).rposition(|w| w == marker) else {
        return false;
    };
    let tail = &bytes[position + marker.len()..];
    let Some(end) = tail.iter().position(|b| *b == b'\n') else {
        return false;
    };
    let number = |b: &[u8]| {
        std::str::from_utf8(b)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
    };
    let Some(xref) = number(&tail[..end]) else {
        return false;
    };
    let Some(data) = bytes.get(xref..) else {
        return false;
    };
    let mut lines = data.split(|b| *b == b'\n');
    if lines.next() != Some(b"xref".as_slice()) {
        return false;
    }
    let Some(counts) = lines.next() else {
        return false;
    };
    let fields: Vec<_> = counts.split(|b| *b == b' ').collect();
    if fields.len() != 2 || fields[0] != b"0" {
        return false;
    }
    let Some(count) = number(fields[1]) else {
        return false;
    };
    if count == 0 || count > 1_000_006 {
        return false;
    }
    for object in 0..count {
        let Some(entry) = lines.next() else {
            return false;
        };
        if entry.len() != 19 {
            return false;
        }
        if object == 0 {
            if entry != b"0000000000 65535 f " {
                return false;
            }
            continue;
        }
        if entry[17] != b'n' {
            return false;
        }
        let Some(offset) = number(&entry[..10]) else {
            return false;
        };
        let expected = format!("{} 0 obj", object);
        if !bytes
            .get(offset..)
            .is_some_and(|v| v.starts_with(expected.as_bytes()))
        {
            return false;
        }
    }
    true
}

/// Validate copied output before host publication; computation stays in Rust.
/// # Safety
/// Data names a live immutable byte span of the declared length (NULL iff zero).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_vector_validate_v1(
    format: u32,
    data: *const u8,
    len: usize,
) -> i32 {
    if len > VECTOR_MAX_BYTES {
        return ERR_SIZE;
    }
    let Some(bytes) = crate::checked_slice(data, len) else {
        return ERR_NULL;
    };
    if vector_valid_document(format, bytes) {
        0
    } else {
        -6
    }
}

/// Polynomial cubic strokes in millimetres, with one count/closed/color/width/layer
/// entry per path. No fitting, flattening or coordinate rounding is performed.
pub struct ExactCubicPaths {
    pub beziers: Vec<f64>,
    pub counts: Vec<i64>,
    pub closed: Vec<i32>,
    pub rgb: Vec<f64>,
    pub widths: Vec<f64>,
    pub layers: Vec<u8>,
    pub layer_lengths: Vec<i64>,
    pub page_mm: [f64; 2],
}

/// Reuse the established serializers with round-trip decimal coordinates. The
/// original C ABIs retain their pinned formatting. `svg=false` is PDF (also AI).
pub fn encode_exact_cubic_paths(paths: &ExactCubicPaths, svg: bool) -> Result<Vec<u8>, i32> {
    let ds = |v: &Vec<f64>| VectorDoublesV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let is = |v: &Vec<i64>| VectorIntsV1 {
        data: v.as_ptr(),
        len: v.len(),
    };
    let r = VectorRequestV1 {
        size: std::mem::size_of::<VectorRequestV1>(),
        format: u32::from(svg),
        digits: 17,
        page_w_mm: paths.page_mm[0],
        page_h_mm: paths.page_mm[1],
        unit_mm: 1.0,
        segments: paths.beziers.len() / 8,
        beziers: ds(&paths.beziers),
        counts: is(&paths.counts),
        closed: VectorFlagsV1 {
            data: paths.closed.as_ptr(),
            len: paths.closed.len(),
        },
        rgb: ds(&paths.rgb),
        widths: ds(&paths.widths),
        layers: VectorBytesV1 {
            data: paths.layers.as_ptr(),
            len: paths.layers.len(),
        },
        layer_lengths: is(&paths.layer_lengths),
        title: VectorBytesV1 {
            data: b"Exact curves".as_ptr(),
            len: 12,
        },
        unit: VectorBytesV1 {
            data: b"mm".as_ptr(),
            len: 2,
        },
        title_parts: VectorIntsV1 {
            data: std::ptr::null(),
            len: 0,
        },
    };
    let mut input = vector_prepare(&r)?;
    if !paths.beziers.len().is_multiple_of(8)
        || paths.counts.is_empty()
        || paths.page_mm.iter().any(|v| !v.is_finite() || *v <= 0.0)
    {
        return Err(ERR_INPUT);
    }
    input.full_precision = true;
    let bytes = if svg {
        build_svg_in(
            &input,
            &SvgUnit {
                suffix: "mm",
                mm_per_unit: 1.0,
                digits: 17,
                unclamped_rgb: true,
                full_precision: true,
            },
        )
    } else {
        build_pdf(&input)
    };
    if bytes.len() > VECTOR_MAX_BYTES || !vector_valid_document(u32::from(svg), &bytes) {
        return Err(ERR_SIZE);
    }
    Ok(bytes)
}

#[cfg(test)]
mod encode_page_tests {
    use super::*;

    /// The Rust caller's encoder writes the same documents the C ABI does: a PDF with
    /// its stroke and title, an SVG in the asked unit; non-Latin-1 PDF text is refused.
    #[test]
    fn encode_page_writes_pdf_and_svg() {
        let s = PageStroke {
            beziers: vec![[[0.0, 0.0], [10.0, 0.0], [20.0, 0.0], [30.0, 0.0]]],
            closed: false,
            rgb: [1.0, 0.0, 0.0],
            width_mm: 0.35,
            layer: "Default".into(),
        };
        let pdf = encode_page(std::slice::from_ref(&s), 297.0, 210.0, "Plan", None).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.windows(4).any(|w| w == b"Plan"));
        let svg = encode_page(
            std::slice::from_ref(&s),
            297.0,
            210.0,
            "",
            Some(("mm", 1.0, 4)),
        )
        .unwrap();
        let text = String::from_utf8(svg).unwrap();
        assert!(text.contains("width=\"297.0000mm\""), "{text}");
        assert!(text.contains("<path"), "{text}");
        assert_eq!(
            encode_page(&[s], 297.0, 210.0, "\u{4e00}", None),
            Err(ERR_INPUT)
        );
    }

    /// Independent SVG 1.1 F.6.5 endpoint-to-centre conversion of one `A` command
    /// (SVG coordinates): the point at fraction `f` of the drawn arc.
    #[allow(clippy::too_many_arguments)]
    fn svg_arc_point(
        p1: [f64; 2],
        p2: [f64; 2],
        rx: f64,
        ry: f64,
        phi_deg: f64,
        fa: bool,
        fs: bool,
        f: f64,
    ) -> [f64; 2] {
        let (c, s) = (phi_deg.to_radians().dcos(), phi_deg.to_radians().dsin());
        let (dx, dy) = ((p1[0] - p2[0]) / 2.0, (p1[1] - p2[1]) / 2.0);
        let (x1, y1) = (c * dx + s * dy, -s * dx + c * dy);
        let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
        let mut co = (num / (rx * rx * y1 * y1 + ry * ry * x1 * x1)).sqrt();
        if fa == fs {
            co = -co;
        }
        let (cxp, cyp) = (co * rx * y1 / ry, -co * ry * x1 / rx);
        let cx = c * cxp - s * cyp + (p1[0] + p2[0]) / 2.0;
        let cy = s * cxp + c * cyp + (p1[1] + p2[1]) / 2.0;
        let ang = |ux: f64, uy: f64| uy.datan2(ux);
        let t1 = ang((x1 - cxp) / rx, (y1 - cyp) / ry);
        let mut dt = ang((-x1 - cxp) / rx, (-y1 - cyp) / ry) - t1;
        if !fs && dt > 0.0 {
            dt -= std::f64::consts::TAU;
        } else if fs && dt < 0.0 {
            dt += std::f64::consts::TAU;
        }
        let t = t1 + f * dt;
        let (ex, ey) = (rx * t.dcos(), ry * t.dsin());
        [c * ex - s * ey + cx, s * ex + c * ey + cy]
    }

    fn rq_at(p: &[[f64; 2]; 3], w: &[f64; 3], t: f64) -> [f64; 2] {
        let u = 1.0 - t;
        let b = [u * u * w[0], 2.0 * u * t * w[1], t * t * w[2]];
        let d = b[0] + b[1] + b[2];
        [
            (b[0] * p[0][0] + b[1] * p[1][0] + b[2] * p[2][0]) / d,
            (b[0] * p[0][1] + b[1] * p[1][1] + b[2] * p[2][1]) / d,
        ]
    }

    /// Circles, arcs and rotated ellipses export to SVG as EXACT `A` arcs: each
    /// written arc, re-read and drawn by the SVG spec's own construction, passes
    /// through the rational span's points at 9 fractions to 1e-9 mm (the cubic
    /// approximation is ~1e-4 mm off, the wrong sweep flag ~radius off). A stroke
    /// without exact segments stays byte-identical to `encode_page`.
    #[test]
    fn rational_conics_export_to_svg_as_exact_arcs() {
        let h = 100.0;
        let r = std::f64::consts::FRAC_1_SQRT_2;
        // A circle centre (40, 50) radius 10 (four quarter spans, both turning
        // senses), and a rotated, sheared ellipse span with unequal end weights.
        let quarter = |a: f64, ccw: bool| {
            let sg = if ccw { 1.0 } else { -1.0 };
            let (c0, s0) = (a.dcos(), a.dsin());
            let a1 = a + sg * std::f64::consts::FRAC_PI_2;
            let (c1, s1) = (a1.dcos(), a1.dsin());
            let am = a + sg * std::f64::consts::FRAC_PI_4;
            (
                [
                    [40.0 + 10.0 * c0, 50.0 + 10.0 * s0],
                    [40.0 + 10.0 * am.dcos() / r, 50.0 + 10.0 * am.dsin() / r],
                    [40.0 + 10.0 * c1, 50.0 + 10.0 * s1],
                ],
                [1.0, r, 1.0],
            )
        };
        let mut spans = vec![
            quarter(0.0, true),
            quarter(std::f64::consts::FRAC_PI_2, true),
            quarter(0.3, false),
        ];
        spans.push(([[70.0, 20.0], [95.0, 31.0], [80.0, 45.0]], [2.0, 0.9, 0.5]));
        for (p, w) in &spans {
            let Some(arc) = rational_quadratic_arc(*p, *w) else {
                panic!("not an arc: {p:?} {w:?}");
            };
            let stroke = PageStroke {
                beziers: vec![[p[0], p[1], p[1], p[2]]],
                closed: false,
                rgb: [0.0, 0.0, 0.0],
                width_mm: 0.25,
                layer: String::new(),
            };
            let svg = encode_svg_page_exact(
                std::slice::from_ref(&stroke),
                &[Some(vec![arc])],
                150.0,
                h,
                ("mm", 1.0, 4),
            )
            .unwrap();
            let text = String::from_utf8(svg).unwrap();
            let d = text
                .split("d=\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            let t: Vec<&str> = d.split_whitespace().collect();
            assert_eq!((t[0], t[3]), ("M", "A"), "{d}");
            let v: Vec<f64> = [1, 2, 4, 5, 6, 9, 10]
                .iter()
                .map(|&i| t[i].parse().unwrap())
                .collect();
            let (fa, fs) = (t[7] == "1", t[8] == "1");
            for k in 0..=8 {
                let f = f64::from(k) / 8.0;
                let q = svg_arc_point([v[0], v[1]], [v[5], v[6]], v[2], v[3], v[4], fa, fs, f);
                // The rational span's nearest sample (dense) to the SVG point.
                let best = (0..=4000)
                    .map(|j| {
                        let e = rq_at(p, w, f64::from(j) / 4000.0);
                        (e[0] - q[0]).dhypot((h - e[1]) - q[1])
                    })
                    .fold(f64::INFINITY, f64::min);
                assert!(
                    best < 5e-3,
                    "SVG arc leaves the curve at f={f}: {best} ({d})"
                );
            }
            // Exactness: the curve's own points lie on the SVG ellipse.
            let (c, s) = (v[4].to_radians().dcos(), v[4].to_radians().dsin());
            let centre = {
                let a = svg_arc_point([v[0], v[1]], [v[5], v[6]], v[2], v[3], v[4], fa, fs, 0.0);
                let b = svg_arc_point([v[0], v[1]], [v[5], v[6]], v[2], v[3], v[4], fa, fs, 0.5);
                let _ = (a, b);
                // F.6.5 centre again, directly.
                let (dx, dy) = ((v[0] - v[5]) / 2.0, (v[1] - v[6]) / 2.0);
                let (x1, y1) = (c * dx + s * dy, -s * dx + c * dy);
                let (rx, ry) = (v[2], v[3]);
                let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
                let mut co = (num / (rx * rx * y1 * y1 + ry * ry * x1 * x1)).sqrt();
                if fa == fs {
                    co = -co;
                }
                let (cxp, cyp) = (co * rx * y1 / ry, -co * ry * x1 / rx);
                [
                    c * cxp - s * cyp + (v[0] + v[5]) / 2.0,
                    s * cxp + c * cyp + (v[1] + v[6]) / 2.0,
                ]
            };
            for j in 0..=64 {
                let e = rq_at(p, w, f64::from(j) / 64.0);
                let (x, y) = (e[0] - centre[0], (h - e[1]) - centre[1]);
                let (uu, vv) = (c * x + s * y, -s * x + c * y);
                let off = (uu / v[2]).dpowi(2) + (vv / v[3]).dpowi(2) - 1.0;
                assert!(
                    off.abs() < 1e-9,
                    "point {j} off the SVG ellipse: {off} ({d})"
                );
            }
        }
        // A parabola (w = 1) and a hyperbola are not arcs.
        assert!(
            rational_quadratic_arc([[0.0, 0.0], [1.0, 1.0], [2.0, 0.0]], [1.0, 1.0, 1.0]).is_none()
        );
        assert!(
            rational_quadratic_arc([[0.0, 0.0], [1.0, 1.0], [2.0, 0.0]], [1.0, 2.0, 1.0]).is_none()
        );
        // No exact stroke: byte-identical to encode_page.
        let s = PageStroke {
            beziers: vec![[[0.0, 0.0], [1.0, 2.0], [3.0, 2.0], [4.0, 0.0]]],
            closed: false,
            rgb: [1.0, 0.0, 0.0],
            width_mm: 0.35,
            layer: "Cut".into(),
        };
        assert_eq!(
            encode_svg_page_exact(
                std::slice::from_ref(&s),
                &[None],
                50.0,
                40.0,
                ("mm", 1.0, 4)
            ),
            encode_page(
                std::slice::from_ref(&s),
                50.0,
                40.0,
                "",
                Some(("mm", 1.0, 4))
            )
        );
    }
}
