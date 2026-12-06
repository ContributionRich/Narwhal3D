//! Bounded batch-native panel glyph triangle geometry.

use std::f64::consts::{PI, SQRT_2};

pub const MAX_SPECS: usize = 4096;
pub const MAX_POINTS: usize = 65_536;
pub const MAX_SEGMENTS: u32 = 1024;
pub const MAX_VERTICES: usize = 262_144;
pub const MAX_COORD: f64 = 1e12;

pub const KIND_DISC: u32 = 0;
pub const KIND_SEGMENT: u32 = 1;
pub const KIND_POLYLINE: u32 = 2;
pub const KIND_ARC: u32 = 3;
pub const KIND_RECT: u32 = 4;
pub const KIND_EYE: u32 = 5;
pub const KIND_LOCK: u32 = 6;
pub const KIND_PLUS: u32 = 7;
pub const KIND_ELLIPSIS: u32 = 8;
pub const KIND_TICK: u32 = 9;
pub const KIND_MAGNIFIER: u32 = 10;

pub const FLAG_PRIMARY: u32 = 1;
pub const FLAG_HAS_WIDTH: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlyphSpec {
    pub kind: u32,
    pub flags: u32,
    pub segments: u32,
    pub point_start: u32,
    pub point_count: u32,
    pub reserved: u32,
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphSpan {
    pub vertex_start: u32,
    pub vertex_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphError {
    BadArg,
    Bound,
}

#[inline]
fn valid_coord(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORD
}

trait VertexSink {
    fn push(&mut self, x: f64, y: f64) -> Result<(), GlyphError>;
    fn count(&self) -> usize;
}

struct CountSink(usize);

impl VertexSink for CountSink {
    #[inline]
    fn push(&mut self, _x: f64, _y: f64) -> Result<(), GlyphError> {
        let next = self.0.checked_add(1).ok_or(GlyphError::Bound)?;
        if next > MAX_VERTICES {
            return Err(GlyphError::Bound);
        }
        self.0 = next;
        Ok(())
    }

    #[inline]
    fn count(&self) -> usize {
        self.0
    }
}

struct SliceSink<'a> {
    out: &'a mut [Point],
    pos: usize,
}

impl<'a> VertexSink for SliceSink<'a> {
    #[inline]
    fn push(&mut self, x: f64, y: f64) -> Result<(), GlyphError> {
        let slot = self.out.get_mut(self.pos).ok_or(GlyphError::Bound)?;
        *slot = Point { x, y };
        self.pos += 1;
        Ok(())
    }

    #[inline]
    fn count(&self) -> usize {
        self.pos
    }
}

fn validate_spec(spec: &GlyphSpec, total_points: usize) -> Result<(), GlyphError> {
    if spec.reserved != 0 {
        return Err(GlyphError::BadArg);
    }
    for v in [spec.a, spec.b, spec.c, spec.d, spec.e, spec.f] {
        if !valid_coord(v) {
            return Err(GlyphError::BadArg);
        }
    }
    match spec.kind {
        KIND_DISC => {
            if spec.flags != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.d != 0.0
                || spec.e != 0.0
                || spec.f != 0.0
                || spec.c < 0.0
            {
                return Err(GlyphError::BadArg);
            }
            if spec.segments > MAX_SEGMENTS {
                return Err(GlyphError::Bound);
            }
        }
        KIND_SEGMENT => {
            if spec.flags != 0
                || spec.segments != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.f != 0.0
                || spec.e < 0.0
            {
                return Err(GlyphError::BadArg);
            }
        }
        KIND_POLYLINE => {
            if (spec.flags & !FLAG_PRIMARY) != 0
                || spec.segments != 0
                || spec.a != 0.0
                || spec.b != 0.0
                || spec.c != 0.0
                || spec.d != 0.0
                || spec.f != 0.0
                || spec.e < 0.0
            {
                return Err(GlyphError::BadArg);
            }
            let end = (spec.point_start as usize)
                .checked_add(spec.point_count as usize)
                .ok_or(GlyphError::BadArg)?;
            if end > total_points {
                return Err(GlyphError::BadArg);
            }
        }
        KIND_ARC => {
            if spec.segments == 0
                || spec.flags != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.c < 0.0
                || spec.f < 0.0
            {
                return Err(GlyphError::BadArg);
            }
            if spec.segments > MAX_SEGMENTS {
                return Err(GlyphError::Bound);
            }
        }
        KIND_RECT => {
            if spec.flags != 0
                || spec.segments != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.e != 0.0
                || spec.f != 0.0
            {
                return Err(GlyphError::BadArg);
            }
        }
        KIND_EYE | KIND_LOCK => {
            if (spec.flags & !(FLAG_PRIMARY | FLAG_HAS_WIDTH)) != 0
                || spec.segments != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.d != 0.0
                || spec.f != 0.0
                || spec.c < 0.0
            {
                return Err(GlyphError::BadArg);
            }
            if (spec.flags & FLAG_HAS_WIDTH) != 0 {
                if spec.e < 0.0 {
                    return Err(GlyphError::BadArg);
                }
            } else if spec.e != 0.0 {
                return Err(GlyphError::BadArg);
            }
        }
        KIND_PLUS | KIND_TICK | KIND_MAGNIFIER => {
            if (spec.flags & !FLAG_HAS_WIDTH) != 0
                || spec.segments != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.d != 0.0
                || spec.f != 0.0
                || spec.c < 0.0
            {
                return Err(GlyphError::BadArg);
            }
            if (spec.flags & FLAG_HAS_WIDTH) != 0 {
                if spec.e < 0.0 {
                    return Err(GlyphError::BadArg);
                }
            } else if spec.e != 0.0 {
                return Err(GlyphError::BadArg);
            }
        }
        KIND_ELLIPSIS => {
            if spec.flags != 0
                || spec.segments != 0
                || spec.point_start != 0
                || spec.point_count != 0
                || spec.d != 0.0
                || spec.e != 0.0
                || spec.f != 0.0
                || spec.c < 0.0
            {
                return Err(GlyphError::BadArg);
            }
        }
        _ => return Err(GlyphError::BadArg),
    }
    Ok(())
}

fn emit_disc<S: VertexSink>(
    cx: f64,
    cy: f64,
    r: f64,
    segments: u32,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let seg_f = f64::from(segments);
    for k in 0..segments {
        let a0 = 2.0 * PI * f64::from(k) / seg_f;
        let a1 = 2.0 * PI * f64::from(k + 1) / seg_f;
        sink.push(cx, cy)?;
        sink.push(cx + r * a0.cos(), cy + r * a0.sin())?;
        sink.push(cx + r * a1.cos(), cy + r * a1.sin())?;
    }
    Ok(())
}

fn emit_segment<S: VertexSink>(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    width: f64,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let length = dx.hypot(dy);
    if length <= 0.0 {
        return Ok(());
    }
    let nx = -dy / length * width / 2.0;
    let ny = dx / length * width / 2.0;
    let (ax, ay) = (x0 + nx, y0 + ny);
    let (bx, by) = (x1 + nx, y1 + ny);
    let (cx, cy) = (x1 - nx, y1 - ny);
    let (dxp, dyp) = (x0 - nx, y0 - ny);
    sink.push(ax, ay)?;
    sink.push(bx, by)?;
    sink.push(cx, cy)?;
    sink.push(ax, ay)?;
    sink.push(cx, cy)?;
    sink.push(dxp, dyp)?;
    Ok(())
}

fn emit_polyline<S: VertexSink>(
    pts: &[Point],
    width: f64,
    closed: bool,
    sink: &mut S,
) -> Result<(), GlyphError> {
    if pts.is_empty() {
        return Ok(());
    }
    for pair in pts.windows(2) {
        emit_segment(pair[0].x, pair[0].y, pair[1].x, pair[1].y, width, sink)?;
    }
    if closed {
        let last = pts[pts.len() - 1];
        let first = pts[0];
        emit_segment(last.x, last.y, first.x, first.y, width, sink)?;
    }
    let r = width / 2.0;
    for p in pts {
        emit_disc(p.x, p.y, r, 8, sink)?;
    }
    if closed {
        emit_disc(pts[0].x, pts[0].y, r, 8, sink)?;
    }
    Ok(())
}

fn emit_arc<S: VertexSink>(
    center: Point,
    r: f64,
    a0: f64,
    a1: f64,
    width: f64,
    segments: u32,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let seg_f = f64::from(segments);
    let point = |k: u32| -> Point {
        if segments == 0 {
            return Point {
                x: center.x + r * a0.cos(),
                y: center.y + r * a0.sin(),
            };
        }
        let ang = a0 + (a1 - a0) * f64::from(k) / seg_f;
        Point {
            x: center.x + r * ang.cos(),
            y: center.y + r * ang.sin(),
        }
    };
    if segments > 0 {
        let mut prev = point(0);
        for k in 1..=segments {
            let curr = point(k);
            emit_segment(prev.x, prev.y, curr.x, curr.y, width, sink)?;
            prev = curr;
        }
    }
    let joint_r = width / 2.0;
    for k in 0..=segments {
        let p = point(k);
        emit_disc(p.x, p.y, joint_r, 8, sink)?;
    }
    Ok(())
}

fn emit_rect<S: VertexSink>(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    sink: &mut S,
) -> Result<(), GlyphError> {
    sink.push(x0, y0)?;
    sink.push(x1, y0)?;
    sink.push(x1, y1)?;
    sink.push(x0, y0)?;
    sink.push(x1, y1)?;
    sink.push(x0, y1)?;
    Ok(())
}

fn emit_eye<S: VertexSink>(
    cx: f64,
    cy: f64,
    size: f64,
    open: bool,
    width_opt: Option<f64>,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let w = size / 2.0;
    let h = size * 0.30;
    let width = width_opt.unwrap_or_else(|| (size / 11.0).max(1.0));
    let mut pts = [Point::default(); 21];
    for (k, slot) in pts[..11].iter_mut().enumerate() {
        let kf = k as f64;
        *slot = Point {
            x: cx - w + 2.0 * w * kf / 10.0,
            y: cy + h * (PI * kf / 10.0).sin(),
        };
    }
    for (k, slot) in pts[11..].iter_mut().enumerate() {
        let kf = (k + 1) as f64;
        *slot = Point {
            x: cx + w - 2.0 * w * kf / 10.0,
            y: cy - h * (PI * kf / 10.0).sin(),
        };
    }
    emit_polyline(&pts, width, false, sink)?;
    if open {
        emit_disc(cx, cy, h * 0.62, 16, sink)?;
    } else {
        emit_segment(
            cx - w * 0.85,
            cy - h * 1.35,
            cx + w * 0.85,
            cy + h * 1.35,
            width,
            sink,
        )?;
    }
    Ok(())
}

fn emit_lock<S: VertexSink>(
    cx: f64,
    cy: f64,
    size: f64,
    locked: bool,
    width_opt: Option<f64>,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let width = width_opt.unwrap_or_else(|| (size / 9.0).max(1.0));
    let bw = size * 0.72;
    let bh = size * 0.48;
    let bx0 = cx - bw / 2.0;
    let by0 = cy - size / 2.0;
    emit_rect(bx0, by0, bx0 + bw, by0 + bh, sink)?;
    let r = bw * 0.30;
    let top = by0 + bh;
    if locked {
        let sx = cx;
        emit_segment(sx - r, top, sx - r, top + size * 0.18, width, sink)?;
        emit_segment(sx + r, top, sx + r, top + size * 0.18, width, sink)?;
        emit_arc(
            Point {
                x: sx,
                y: top + size * 0.18,
            },
            r,
            0.0,
            PI,
            width,
            12,
            sink,
        )?;
    } else {
        let sx = cx + r * 0.9;
        emit_segment(sx + r, top, sx + r, top + size * 0.18, width, sink)?;
        emit_arc(
            Point {
                x: sx,
                y: top + size * 0.18,
            },
            r,
            0.0,
            PI,
            width,
            12,
            sink,
        )?;
        emit_segment(
            sx - r,
            top + size * 0.18,
            sx - r,
            top + size * 0.10,
            width,
            sink,
        )?;
    }
    Ok(())
}

fn emit_plus<S: VertexSink>(
    cx: f64,
    cy: f64,
    size: f64,
    width_opt: Option<f64>,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let width = width_opt.unwrap_or_else(|| (size / 7.0).max(1.0));
    let h = size / 2.0;
    emit_segment(cx - h, cy, cx + h, cy, width, sink)?;
    emit_segment(cx, cy - h, cx, cy + h, width, sink)?;
    Ok(())
}

fn emit_ellipsis<S: VertexSink>(
    cx: f64,
    cy: f64,
    size: f64,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let r = size / 9.0;
    let step = size / 3.0;
    emit_disc(cx - step, cy, r, 16, sink)?;
    emit_disc(cx, cy, r, 16, sink)?;
    emit_disc(cx + step, cy, r, 16, sink)?;
    Ok(())
}

fn emit_tick<S: VertexSink>(
    cx: f64,
    cy: f64,
    size: f64,
    width_opt: Option<f64>,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let width = width_opt.unwrap_or_else(|| (size / 7.0).max(1.0));
    let h = size / 2.0;
    let pts = [
        Point { x: cx - h, y: cy },
        Point {
            x: cx - h * 0.25,
            y: cy - h * 0.7,
        },
        Point {
            x: cx + h,
            y: cy + h * 0.7,
        },
    ];
    emit_polyline(&pts, width, false, sink)
}

fn emit_magnifier<S: VertexSink>(
    cx: f64,
    cy: f64,
    size: f64,
    width_opt: Option<f64>,
    sink: &mut S,
) -> Result<(), GlyphError> {
    let width = width_opt.unwrap_or_else(|| (size / 8.0).max(1.0));
    let r = size * 0.32;
    let ox = cx - size * 0.1;
    let oy = cy + size * 0.1;
    emit_arc(Point { x: ox, y: oy }, r, 0.0, 2.0 * PI, width, 20, sink)?;
    let d = r / SQRT_2;
    emit_segment(
        ox + d,
        oy - d,
        cx + size / 2.0,
        cy - size / 2.0,
        width * 1.2,
        sink,
    )?;
    Ok(())
}

fn emit_spec<S: VertexSink>(
    spec: &GlyphSpec,
    points: &[Point],
    sink: &mut S,
) -> Result<(), GlyphError> {
    let width_opt = if (spec.flags & FLAG_HAS_WIDTH) != 0 {
        Some(spec.e)
    } else {
        None
    };
    match spec.kind {
        KIND_DISC => emit_disc(spec.a, spec.b, spec.c, spec.segments, sink),
        KIND_SEGMENT => emit_segment(spec.a, spec.b, spec.c, spec.d, spec.e, sink),
        KIND_POLYLINE => {
            let start = spec.point_start as usize;
            let end = start + spec.point_count as usize;
            emit_polyline(
                &points[start..end],
                spec.e,
                (spec.flags & FLAG_PRIMARY) != 0,
                sink,
            )
        }
        KIND_ARC => emit_arc(
            Point {
                x: spec.a,
                y: spec.b,
            },
            spec.c,
            spec.d,
            spec.e,
            spec.f,
            spec.segments,
            sink,
        ),
        KIND_RECT => emit_rect(spec.a, spec.b, spec.c, spec.d, sink),
        KIND_EYE => emit_eye(
            spec.a,
            spec.b,
            spec.c,
            (spec.flags & FLAG_PRIMARY) != 0,
            width_opt,
            sink,
        ),
        KIND_LOCK => emit_lock(
            spec.a,
            spec.b,
            spec.c,
            (spec.flags & FLAG_PRIMARY) != 0,
            width_opt,
            sink,
        ),
        KIND_PLUS => emit_plus(spec.a, spec.b, spec.c, width_opt, sink),
        KIND_ELLIPSIS => emit_ellipsis(spec.a, spec.b, spec.c, sink),
        KIND_TICK => emit_tick(spec.a, spec.b, spec.c, width_opt, sink),
        KIND_MAGNIFIER => emit_magnifier(spec.a, spec.b, spec.c, width_opt, sink),
        _ => Err(GlyphError::BadArg),
    }
}

pub fn validate_and_measure_batch(
    specs: &[GlyphSpec],
    points: &[Point],
) -> Result<usize, GlyphError> {
    if specs.len() > MAX_SPECS || points.len() > MAX_POINTS {
        return Err(GlyphError::Bound);
    }
    for p in points {
        if !valid_coord(p.x) || !valid_coord(p.y) {
            return Err(GlyphError::BadArg);
        }
    }
    let mut counter = CountSink(0);
    for spec in specs {
        validate_spec(spec, points.len())?;
        emit_spec(spec, points, &mut counter)?;
    }
    Ok(counter.count())
}

pub fn write_batch(
    specs: &[GlyphSpec],
    points: &[Point],
    spans: &mut [GlyphSpan],
    vertices: &mut [Point],
) -> Result<usize, GlyphError> {
    if spans.len() < specs.len() {
        return Err(GlyphError::Bound);
    }
    let mut sink = SliceSink {
        out: vertices,
        pos: 0,
    };
    for (idx, spec) in specs.iter().enumerate() {
        let start = sink.count();
        emit_spec(spec, points, &mut sink)?;
        let end = sink.count();
        let start_u32 = u32::try_from(start).map_err(|_| GlyphError::Bound)?;
        let count_u32 = u32::try_from(end - start).map_err(|_| GlyphError::Bound)?;
        spans[idx] = GlyphSpan {
            vertex_start: start_u32,
            vertex_count: count_u32,
        };
    }
    Ok(sink.count())
}

pub fn compute_bounds(vertices: &[Point]) -> Result<Option<[f64; 4]>, GlyphError> {
    if vertices.len() > MAX_VERTICES {
        return Err(GlyphError::Bound);
    }
    for p in vertices {
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(GlyphError::BadArg);
        }
    }
    let Some((first, rest)) = vertices.split_first() else {
        return Ok(None);
    };
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x, first.y);
    for p in rest {
        if p.x < x0 {
            x0 = p.x;
        }
        if p.x > x1 {
            x1 = p.x;
        }
        if p.y < y0 {
            y0 = p.y;
        }
        if p.y > y1 {
            y1 = p.y;
        }
    }
    Ok(Some([x0, y0, x1, y1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: u32) -> GlyphSpec {
        GlyphSpec {
            kind,
            ..Default::default()
        }
    }

    fn run_one(s: GlyphSpec, pts: &[Point]) -> Vec<Point> {
        let needed = validate_and_measure_batch(&[s], pts).unwrap();
        let mut spans = [GlyphSpan::default()];
        let mut verts = vec![Point::default(); needed];
        let written = write_batch(&[s], pts, &mut spans, &mut verts).unwrap();
        assert_eq!(written, needed);
        assert_eq!(spans[0].vertex_start, 0);
        assert_eq!(spans[0].vertex_count as usize, needed);
        verts
    }

    #[test]
    fn zero_segment_arc_is_refused_without_emitting_a_joint_disc() {
        let arc = GlyphSpec {
            kind: KIND_ARC,
            c: 5.0,
            e: PI,
            f: 2.0,
            ..Default::default()
        };
        assert_eq!(
            validate_and_measure_batch(&[arc], &[]),
            Err(GlyphError::BadArg)
        );
        assert!(!run_one(GlyphSpec { segments: 1, ..arc }, &[]).is_empty());
    }

    #[test]
    fn all_glyph_shapes_counts_and_bounds_match_contract() {
        let size = 12.0;
        let (cx, cy) = (100.0, 50.0);
        let cases = [
            (
                "eye open",
                GlyphSpec {
                    kind: KIND_EYE,
                    flags: FLAG_PRIMARY,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                672usize,
            ),
            (
                "eye closed",
                GlyphSpec {
                    kind: KIND_EYE,
                    flags: 0,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                630,
            ),
            (
                "lock locked",
                GlyphSpec {
                    kind: KIND_LOCK,
                    flags: FLAG_PRIMARY,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                402,
            ),
            (
                "lock open",
                GlyphSpec {
                    kind: KIND_LOCK,
                    flags: 0,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                402,
            ),
            (
                "plus",
                GlyphSpec {
                    kind: KIND_PLUS,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                12,
            ),
            (
                "ellipsis",
                GlyphSpec {
                    kind: KIND_ELLIPSIS,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                144,
            ),
            (
                "tick",
                GlyphSpec {
                    kind: KIND_TICK,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                84,
            ),
            (
                "magnifier",
                GlyphSpec {
                    kind: KIND_MAGNIFIER,
                    a: cx,
                    b: cy,
                    c: size,
                    ..Default::default()
                },
                630,
            ),
        ];
        let mut results = Vec::new();
        for (name, s, expected_verts) in cases {
            let verts = run_one(s, &[]);
            assert_eq!(verts.len(), expected_verts, "{name}");
            assert_eq!(verts.len() % 3, 0, "{name}");
            let b = compute_bounds(&verts).unwrap().unwrap();
            let slack = size * 0.2;
            assert!(
                b[0] >= cx - size / 2.0 - slack
                    && b[2] <= cx + size / 2.0 + slack
                    && b[1] >= cy - size / 2.0 - slack
                    && b[3] <= cy + size / 2.0 + slack,
                "{name} out of box: {b:?}"
            );
            results.push((name, verts, b));
        }
        // eye open != eye closed and closed eye taller
        assert_ne!(results[0].1, results[1].1);
        assert!(results[1].2[3] - results[1].2[1] > results[0].2[3] - results[0].2[1]);
        // lock locked != lock open and unlocked shackle extends right
        assert_ne!(results[2].1, results[3].1);
        assert!(results[3].2[2] > results[2].2[2]);
    }

    #[test]
    fn primitives_edge_cases_and_exact_math() {
        // Zero-length segment draws nothing.
        let z = run_one(
            GlyphSpec {
                kind: KIND_SEGMENT,
                a: 10.0,
                b: 20.0,
                c: 10.0,
                d: 20.0,
                e: 2.0,
                ..Default::default()
            },
            &[],
        );
        assert!(z.is_empty());
        assert_eq!(compute_bounds(&z).unwrap(), None);

        // Rect produces exact 2 triangles.
        let r = run_one(
            GlyphSpec {
                kind: KIND_RECT,
                a: 1.0,
                b: 2.0,
                c: 11.0,
                d: 22.0,
                ..Default::default()
            },
            &[],
        );
        assert_eq!(
            r,
            vec![
                Point { x: 1.0, y: 2.0 },
                Point { x: 11.0, y: 2.0 },
                Point { x: 11.0, y: 22.0 },
                Point { x: 1.0, y: 2.0 },
                Point { x: 11.0, y: 22.0 },
                Point { x: 1.0, y: 22.0 },
            ]
        );
        assert_eq!(compute_bounds(&r).unwrap(), Some([1.0, 2.0, 11.0, 22.0]));

        // Closed polyline with 3 points = 3 segments (18 verts) + 4 joint discs (96 verts) = 114 verts.
        let pts = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 10.0, y: 5.0 },
            Point { x: 15.0, y: -3.0 },
        ];
        let poly = run_one(
            GlyphSpec {
                kind: KIND_POLYLINE,
                flags: FLAG_PRIMARY,
                point_start: 0,
                point_count: 3,
                e: 1.5,
                ..Default::default()
            },
            &pts,
        );
        assert_eq!(poly.len(), 114);

        // Empty polyline emits 0 vertices.
        let empty_poly = run_one(
            GlyphSpec {
                kind: KIND_POLYLINE,
                flags: FLAG_PRIMARY,
                point_start: 0,
                point_count: 0,
                e: 1.5,
                ..Default::default()
            },
            &[],
        );
        assert!(empty_poly.is_empty());

        // Disc 0 segments emits 0 vertices.
        let disc0 = run_one(
            GlyphSpec {
                kind: KIND_DISC,
                segments: 0,
                a: 1.0,
                b: 2.0,
                c: 3.0,
                ..Default::default()
            },
            &[],
        );
        assert!(disc0.is_empty());

        // Arc 12 segments emits 384 vertices.
        let arc12 = run_one(
            GlyphSpec {
                kind: KIND_ARC,
                segments: 12,
                a: 100.0,
                b: 50.0,
                c: 8.0,
                d: 0.2,
                e: 2.5,
                f: 1.5,
                ..Default::default()
            },
            &[],
        );
        assert_eq!(arc12.len(), 384);

        // The original Python divides by zero here; it does not emit a joint disc.
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_ARC,
                    c: 5.0,
                    e: 1.0,
                    f: 2.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
    }

    #[test]
    fn batch_concatenates_multiple_glyphs_accurately() {
        let specs = [
            GlyphSpec {
                kind: KIND_PLUS,
                a: 10.0,
                b: 20.0,
                c: 12.0,
                ..Default::default()
            },
            GlyphSpec {
                kind: KIND_EYE,
                flags: FLAG_PRIMARY,
                a: 50.0,
                b: 20.0,
                c: 12.0,
                ..Default::default()
            },
            GlyphSpec {
                kind: KIND_LOCK,
                flags: 0,
                a: 80.0,
                b: 20.0,
                c: 10.8,
                ..Default::default()
            },
        ];
        let needed = validate_and_measure_batch(&specs, &[]).unwrap();
        assert_eq!(needed, 12 + 672 + 402);
        let mut spans = [GlyphSpan::default(); 3];
        let mut verts = vec![Point::default(); needed];
        let written = write_batch(&specs, &[], &mut spans, &mut verts).unwrap();
        assert_eq!(written, needed);
        assert_eq!(
            spans,
            [
                GlyphSpan {
                    vertex_start: 0,
                    vertex_count: 12
                },
                GlyphSpan {
                    vertex_start: 12,
                    vertex_count: 672
                },
                GlyphSpan {
                    vertex_start: 684,
                    vertex_count: 402
                },
            ]
        );
        assert_eq!(&verts[0..12], run_one(specs[0], &[]).as_slice());
        assert_eq!(&verts[12..684], run_one(specs[1], &[]).as_slice());
        assert_eq!(&verts[684..1086], run_one(specs[2], &[]).as_slice());
    }

    #[test]
    fn rejects_invalid_inputs_and_bounds() {
        // Unknown kind
        assert_eq!(
            validate_and_measure_batch(&[spec(99)], &[]),
            Err(GlyphError::BadArg)
        );
        // Nonzero reserved
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_PLUS,
                    reserved: 1,
                    c: 10.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
        // Negative size / width / radius
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_PLUS,
                    c: -1.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_DISC,
                    segments: 8,
                    c: -0.1,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_SEGMENT,
                    e: -1.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
        // NaN / Inf / oversized coordinate
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e13] {
            assert_eq!(
                validate_and_measure_batch(
                    &[GlyphSpec {
                        kind: KIND_PLUS,
                        a: bad,
                        c: 10.0,
                        ..Default::default()
                    }],
                    &[]
                ),
                Err(GlyphError::BadArg)
            );
            assert_eq!(
                validate_and_measure_batch(&[], &[Point { x: bad, y: 0.0 }]),
                Err(GlyphError::BadArg)
            );
        }
        // Invalid flags / unexpected unused fields
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_PLUS,
                    flags: FLAG_PRIMARY,
                    c: 10.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_PLUS,
                    e: 2.0,
                    c: 10.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::BadArg)
        );
        // Out-of-bounds polyline slice
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_POLYLINE,
                    point_start: u32::MAX,
                    point_count: 2,
                    e: 1.0,
                    ..Default::default()
                }],
                &[Point::default(); 2]
            ),
            Err(GlyphError::BadArg)
        );
        // Segments > MAX_SEGMENTS
        assert_eq!(
            validate_and_measure_batch(
                &[GlyphSpec {
                    kind: KIND_DISC,
                    segments: MAX_SEGMENTS + 1,
                    c: 5.0,
                    ..Default::default()
                }],
                &[]
            ),
            Err(GlyphError::Bound)
        );
        // Total vertices > MAX_VERTICES (672 * 400 = 268_800 > 262_144)
        let many = vec![
            GlyphSpec {
                kind: KIND_EYE,
                flags: FLAG_PRIMARY,
                c: 12.0,
                ..Default::default()
            };
            400
        ];
        assert_eq!(
            validate_and_measure_batch(&many, &[]),
            Err(GlyphError::Bound)
        );
        // Bounds rejects non-finite vertices
        assert_eq!(
            compute_bounds(&[Point {
                x: f64::NAN,
                y: 0.0
            }]),
            Err(GlyphError::BadArg)
        );
    }
}
