// SPDX-License-Identifier: GPL-3.0-or-later
//! 2-D point-object and control-point marker geometry, dashed polylines, dash
//! phases, control-polygon draw-run splitting, and bulk GPU buffer packing.
//!
//! Display-only computation: never owns or mutates document geometry.
use crate::detmath::DetMath;

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::mem::size_of;
use std::ptr::{self, copy_nonoverlapping};

use crate::{checked_slice, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_LAYOUT: i32 = -1;
pub const ERR_INPUT: i32 = -2;

pub const CIRCLE_SEGMENTS: usize = 12;
pub const CROSSHAIR_SCALE: f64 = 2.0;
pub const WHITE_RGBA: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// Point marker display styles matching the reference CAD application's
/// `Display.PointStyle` enum.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Simple = 0,
    ControlPoint = 1,
    ActivePoint = 2,
    RoundSimple = 3,
    RoundControlPoint = 4,
    RoundActivePoint = 5,
    X = 6,
}

impl Style {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Simple),
            1 => Some(Self::ControlPoint),
            2 => Some(Self::ActivePoint),
            3 => Some(Self::RoundSimple),
            4 => Some(Self::RoundControlPoint),
            5 => Some(Self::RoundActivePoint),
            6 => Some(Self::X),
            _ => None,
        }
    }

    pub fn is_round(self) -> bool {
        matches!(
            self,
            Self::RoundSimple | Self::RoundControlPoint | Self::RoundActivePoint
        )
    }

    pub fn has_white_center(self) -> bool {
        matches!(
            self,
            Self::ControlPoint
                | Self::ActivePoint
                | Self::RoundControlPoint
                | Self::RoundActivePoint
        )
    }

    pub fn has_crosshair(self) -> bool {
        matches!(self, Self::ActivePoint | Self::RoundActivePoint)
    }

    pub fn fill_is_white(self) -> bool {
        self.has_white_center()
    }
}

#[inline]
fn norm_zero(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn square_ring(x: f64, y: f64, h: f64) -> Vec<[f64; 2]> {
    vec![
        [x - h, y - h],
        [x + h, y - h],
        [x + h, y + h],
        [x - h, y + h],
    ]
}

fn circle_ring(x: f64, y: f64, h: f64, segments: usize) -> Vec<[f64; 2]> {
    let mut pts = Vec::with_capacity(segments);
    for i in 0..segments {
        let a = 2.0 * PI * (i as f64) / (segments as f64);
        pts.push([x + a.dcos() * h, y + a.dsin() * h]);
    }
    pts
}

fn loop_segments(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        out.push(pts[i]);
        out.push(pts[(i + 1) % n]);
    }
    out
}

fn triangle_fan(x: f64, y: f64, pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n * 3);
    for i in 0..n {
        out.push([x, y]);
        out.push(pts[i]);
        out.push(pts[(i + 1) % n]);
    }
    out
}

pub type MarkerGeometry = (Vec<[f64; 2]>, Vec<[f64; 2]>);
pub type MarkerTemplate = (Vec<[f64; 2]>, Vec<[u32; 3]>, Vec<[u32; 2]>);
pub type DashPhases = (Vec<u64>, Vec<f64>, Vec<f64>);

/// 2-D pixel geometry `(fill_triangles, outline_segments)` for one marker.
pub fn marker(style: Style, x: f64, y: f64, size_px: f64) -> Result<MarkerGeometry, i32> {
    if !x.is_finite() || !y.is_finite() || !size_px.is_finite() {
        return Err(ERR_INPUT);
    }
    if size_px <= 0.0 {
        return Ok((Vec::new(), Vec::new()));
    }
    let h = size_px / 2.0;
    if style == Style::X {
        let outline = vec![
            [x - h, y - h],
            [x + h, y + h],
            [x - h, y + h],
            [x + h, y - h],
        ];
        return Ok((Vec::new(), outline));
    }
    let ring = if style.is_round() {
        circle_ring(x, y, h, CIRCLE_SEGMENTS)
    } else {
        square_ring(x, y, h)
    };
    let mut outline = loop_segments(&ring);
    let fill = triangle_fan(x, y, &ring);
    if style.has_crosshair() {
        let reach = h * CROSSHAIR_SCALE;
        outline.push([x - reach, y]);
        outline.push([x + reach, y]);
        outline.push([x, y - reach]);
        outline.push([x, y + reach]);
    }
    Ok((fill, outline))
}

/// Shared origin offsets and index lists `(offsets, fill_tris, outline_lines)`.
pub fn marker_template(style: Style, size_px: f64) -> Result<MarkerTemplate, i32> {
    let (fill, outline) = marker(style, 0.0, 0.0, size_px)?;
    let mut offsets: Vec<[f64; 2]> = Vec::new();
    let mut where_map: HashMap<(u64, u64), u32> = HashMap::new();

    let mut intern = |p: [f64; 2]| -> u32 {
        let key = (norm_zero(p[0]).to_bits(), norm_zero(p[1]).to_bits());
        if let Some(&idx) = where_map.get(&key) {
            idx
        } else {
            let idx = offsets.len() as u32;
            where_map.insert(key, idx);
            offsets.push(p);
            idx
        }
    };

    let mut tris = Vec::with_capacity(fill.len() / 3);
    for tri in fill.chunks_exact(3) {
        tris.push([intern(tri[0]), intern(tri[1]), intern(tri[2])]);
    }
    let mut lines = Vec::with_capacity(outline.len() / 2);
    for seg in outline.chunks_exact(2) {
        lines.push([intern(seg[0]), intern(seg[1])]);
    }
    Ok((offsets, tris, lines))
}

/// 2-D polyline dashed into flat `LINES` vertex pairs.
///
/// `valid[i] == 0` breaks the run (matching `None` in the original Python).
/// Dash phase is carried continuously across segments and breaks via an
/// explicit `(drawing, left)` state machine so non-binary-exact scales
/// (e.g. 5.2 px at 1.3x UI scale) always terminate.
pub fn dashed_polyline(
    xy: &[f64],
    valid: &[u8],
    dash_px: f64,
    gap_px: f64,
) -> Result<Vec<[f64; 2]>, i32> {
    if !dash_px.is_finite() || !gap_px.is_finite() {
        return Err(ERR_INPUT);
    }
    let n = valid.len();
    if xy.len() != n * 2 {
        return Err(ERR_LAYOUT);
    }
    if dash_px <= 0.0 || gap_px <= 0.0 || n < 2 {
        return Ok(Vec::new());
    }

    let mut runs: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut cur: Vec<[f64; 2]> = Vec::new();
    for i in 0..n {
        if valid[i] == 0 {
            if cur.len() >= 2 {
                runs.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        } else {
            let px = xy[2 * i];
            let py = xy[2 * i + 1];
            if !px.is_finite() || !py.is_finite() {
                return Err(ERR_INPUT);
            }
            cur.push([px, py]);
        }
    }
    if cur.len() >= 2 {
        runs.push(cur);
    }

    let mut out: Vec<[f64; 2]> = Vec::new();
    let mut drawing = true;
    let mut left = dash_px;

    for run in &runs {
        for pair in run.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let seg = dx.dhypot(dy);
            if !seg.is_finite() {
                return Err(ERR_INPUT);
            }
            if seg <= 0.0 {
                continue;
            }
            let ux = dx / seg;
            let uy = dy / seg;
            let mut walked = 0.0_f64;
            loop {
                let rest = seg - walked;
                if left >= rest - 1e-9 {
                    if drawing && rest > 0.0 {
                        out.push([a[0] + ux * walked, a[1] + uy * walked]);
                        out.push([b[0], b[1]]);
                    }
                    left -= rest;
                    if left <= 1e-9 {
                        drawing = !drawing;
                        left = if drawing { dash_px } else { gap_px };
                    }
                    break;
                }
                if drawing && left > 0.0 {
                    out.push([a[0] + ux * walked, a[1] + uy * walked]);
                    out.push([a[0] + ux * (walked + left), a[1] + uy * (walked + left)]);
                }
                walked += left;
                drawing = !drawing;
                left = if drawing { dash_px } else { gap_px };
            }
        }
    }
    Ok(out)
}

/// Dash phase `(seg_indices, a0, a1)` for concatenated projected polylines.
pub fn dash_phases(xy: &[f64], valid: &[u8], first: &[u8], period: f64) -> Result<DashPhases, i32> {
    if !period.is_finite() {
        return Err(ERR_INPUT);
    }
    let n = valid.len();
    if first.len() != n || xy.len() != n * 2 {
        return Err(ERR_LAYOUT);
    }
    if n < 2 || period <= 0.0 {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }

    let mut segs = Vec::new();
    let mut a0_out = Vec::new();
    let mut a1_out = Vec::new();
    let mut phase = 0.0_f64;

    for i in 0..(n - 1) {
        if first[i] != 0 {
            phase = 0.0;
        }
        let joined = valid[i] != 0 && valid[i + 1] != 0 && first[i + 1] == 0;
        if joined {
            let x0 = xy[2 * i];
            let y0 = xy[2 * i + 1];
            let x1 = xy[2 * (i + 1)];
            let y1 = xy[2 * (i + 1) + 1];
            if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
                return Err(ERR_INPUT);
            }
            let d = (x1 - x0).dhypot(y1 - y0);
            if !d.is_finite() {
                return Err(ERR_INPUT);
            }
            if d > 0.0 {
                let a0 = phase % period;
                segs.push(i as u64);
                a0_out.push(a0);
                a1_out.push(a0 + d);
                phase += d;
            }
        }
    }
    Ok((segs, a0_out, a1_out))
}

/// Split a control polygon of `point_count` vertices into drawn `[start, len]`
/// runs by omitting grip-index spans listed in `flat_edges` (`[a, b]` pairs).
pub fn split_polygon_runs(
    point_count: usize,
    closed_duplicate: bool,
    flat_edges: &[u32],
) -> Result<Vec<[u32; 2]>, i32> {
    if !flat_edges.len().is_multiple_of(2) {
        return Err(ERR_LAYOUT);
    }
    if point_count > u32::MAX as usize {
        return Err(ERR_INPUT);
    }
    if point_count < 2 {
        return Ok(Vec::new());
    }
    if flat_edges.is_empty() {
        return Ok(vec![[0, point_count as u32]]);
    }
    let mut flat: HashSet<(u32, u32)> = HashSet::with_capacity(flat_edges.len() / 2);
    for pair in flat_edges.chunks_exact(2) {
        let a = pair[0];
        let b = pair[1];
        flat.insert((a.min(b), a.max(b)));
    }
    let n = if closed_duplicate && point_count > 2 {
        point_count - 1
    } else {
        point_count
    };
    let mut runs: Vec<[u32; 2]> = Vec::new();
    let mut cur_start: usize = 0;
    let mut cur_len: usize = 1;
    for i in 0..(point_count - 1) {
        let a = (i % n) as u32;
        let b = ((i + 1) % n) as u32;
        let key = (a.min(b), a.max(b));
        if flat.contains(&key) {
            if cur_len >= 2 {
                runs.push([cur_start as u32, cur_len as u32]);
            }
            cur_start = i + 1;
            cur_len = 1;
        } else {
            cur_len += 1;
        }
    }
    if cur_len >= 2 {
        runs.push([cur_start as u32, cur_len as u32]);
    }
    Ok(runs)
}

/// Apply a 4x4 row-major display transform to masked 3-D points.
pub fn apply_ride(xyz: &[f64], mask: &[u8], mat16: &[f64]) -> Result<Vec<f64>, i32> {
    let n = mask.len();
    if xyz.len() != n * 3 || mat16.len() != 16 {
        return Err(ERR_LAYOUT);
    }
    if !mat16.iter().all(|v| v.is_finite()) {
        return Err(ERR_INPUT);
    }
    let mut out = Vec::with_capacity(n * 3);
    for i in 0..n {
        let x = xyz[3 * i];
        let y = xyz[3 * i + 1];
        let z = xyz[3 * i + 2];
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return Err(ERR_INPUT);
        }
        if mask[i] != 0 {
            out.push(mat16[0] * x + mat16[1] * y + mat16[2] * z + mat16[3]);
            out.push(mat16[4] * x + mat16[5] * y + mat16[6] * z + mat16[7]);
            out.push(mat16[8] * x + mat16[9] * y + mat16[10] * z + mat16[11]);
        } else {
            out.push(x);
            out.push(y);
            out.push(z);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// FFI pointer/overlap validation helpers (never form &mut [T] over outputs)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ByteSpan {
    start: usize,
    end: usize,
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<ByteSpan> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some(ByteSpan { start: 0, end: 0 });
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some(ByteSpan { start, end })
}

#[inline]
fn spans_overlap(a: ByteSpan, b: ByteSpan) -> bool {
    a.start < a.end && b.start < b.end && a.start < b.end && b.start < a.end
}

fn check_disjoint(inputs: &[ByteSpan], outputs: &[ByteSpan]) -> bool {
    for &out in outputs {
        for &inp in inputs {
            if spans_overlap(inp, out) {
                return false;
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if spans_overlap(outputs[i], outputs[j]) {
                return false;
            }
        }
    }
    true
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Compute 2-D marker fill triangles and outline line segments.
///
/// Outputs flat `[x0, y0, ...]` arrays (`out_fill_len` and `out_outline_len`
/// report the required `f64` counts). Returns `0` on success, `1` if either
/// output buffer is too small (still writing required lengths), `-1` on invalid
/// layout/overlap, and `-2` on invalid style or non-finite inputs.
///
/// # Safety
/// All non-empty output pointers must be aligned, writable, disjoint from all
/// other outputs, and valid for their declared capacities.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_marker_v1(
    style: u32,
    x: f64,
    y: f64,
    size_px: f64,
    out_fill: *mut f64,
    fill_cap: usize,
    out_fill_len: *mut usize,
    out_outline: *mut f64,
    outline_cap: usize,
    out_outline_len: *mut usize,
) -> i32 {
    let Some(fill_span) = byte_range(out_fill.cast_const(), fill_cap) else {
        return ERR_LAYOUT;
    };
    let Some(outline_span) = byte_range(out_outline.cast_const(), outline_cap) else {
        return ERR_LAYOUT;
    };
    let Some(fill_len_span) = byte_range(out_fill_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(outline_len_span) = byte_range(out_outline_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(
        &[],
        &[fill_span, outline_span, fill_len_span, outline_len_span],
    ) {
        return ERR_LAYOUT;
    }

    let Some(st) = Style::from_u32(style) else {
        return ERR_INPUT;
    };
    let (fill, outline) = match marker(st, x, y, size_px) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let fill_needed = fill.len() * 2;
    let outline_needed = outline.len() * 2;
    unsafe {
        ptr::write(out_fill_len, fill_needed);
        ptr::write(out_outline_len, outline_needed);
    }
    if fill_cap < fill_needed || outline_cap < outline_needed {
        return ERR_SHORT;
    }
    for (i, p) in fill.iter().enumerate() {
        unsafe {
            ptr::write(out_fill.add(2 * i), p[0]);
            ptr::write(out_fill.add(2 * i + 1), p[1]);
        }
    }
    for (i, p) in outline.iter().enumerate() {
        unsafe {
            ptr::write(out_outline.add(2 * i), p[0]);
            ptr::write(out_outline.add(2 * i + 1), p[1]);
        }
    }
    OK
}

/// Compute shared origin offsets and index lists for one marker style.
///
/// # Safety
/// All output pointers must be aligned, writable, disjoint, and valid for
/// their declared capacities.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_marker_template_v1(
    style: u32,
    size_px: f64,
    out_offsets: *mut f64,
    offsets_cap: usize,
    out_offsets_len: *mut usize,
    out_tris: *mut u32,
    tris_cap: usize,
    out_tris_len: *mut usize,
    out_lines: *mut u32,
    lines_cap: usize,
    out_lines_len: *mut usize,
) -> i32 {
    let Some(s_off) = byte_range(out_offsets.cast_const(), offsets_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_off_len) = byte_range(out_offsets_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_tri) = byte_range(out_tris.cast_const(), tris_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_tri_len) = byte_range(out_tris_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_lin) = byte_range(out_lines.cast_const(), lines_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_lin_len) = byte_range(out_lines_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(&[], &[s_off, s_off_len, s_tri, s_tri_len, s_lin, s_lin_len]) {
        return ERR_LAYOUT;
    }

    let Some(st) = Style::from_u32(style) else {
        return ERR_INPUT;
    };
    let (offsets, tris, lines) = match marker_template(st, size_px) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let off_needed = offsets.len() * 2;
    let tri_needed = tris.len() * 3;
    let lin_needed = lines.len() * 2;
    unsafe {
        ptr::write(out_offsets_len, off_needed);
        ptr::write(out_tris_len, tri_needed);
        ptr::write(out_lines_len, lin_needed);
    }
    if offsets_cap < off_needed || tris_cap < tri_needed || lines_cap < lin_needed {
        return ERR_SHORT;
    }
    for (i, p) in offsets.iter().enumerate() {
        unsafe {
            ptr::write(out_offsets.add(2 * i), p[0]);
            ptr::write(out_offsets.add(2 * i + 1), p[1]);
        }
    }
    for (i, t) in tris.iter().enumerate() {
        unsafe {
            ptr::write(out_tris.add(3 * i), t[0]);
            ptr::write(out_tris.add(3 * i + 1), t[1]);
            ptr::write(out_tris.add(3 * i + 2), t[2]);
        }
    }
    for (i, l) in lines.iter().enumerate() {
        unsafe {
            ptr::write(out_lines.add(2 * i), l[0]);
            ptr::write(out_lines.add(2 * i + 1), l[1]);
        }
    }
    OK
}

/// Compute dashed polyline `LINES` vertices from 2-D points and validity mask.
///
/// # Safety
/// Input pointers must reference initialized memory and output pointers must
/// reference disjoint writable memory for their declared capacities.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_dashed_polyline_v1(
    xy: *const f64,
    valid: *const u8,
    point_count: usize,
    dash_px: f64,
    gap_px: f64,
    out_segs: *mut f64,
    segs_cap: usize,
    out_segs_len: *mut usize,
) -> i32 {
    let Some(xy_len) = point_count.checked_mul(2) else {
        return ERR_LAYOUT;
    };
    let Some(s_xy) = byte_range(xy, xy_len) else {
        return ERR_LAYOUT;
    };
    let Some(s_val) = byte_range(valid, point_count) else {
        return ERR_LAYOUT;
    };
    let Some(s_out) = byte_range(out_segs.cast_const(), segs_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_out_len) = byte_range(out_segs_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(&[s_xy, s_val], &[s_out, s_out_len]) {
        return ERR_LAYOUT;
    }

    let Some(xy_slice) = (unsafe { checked_slice(xy, xy_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(valid_slice) = (unsafe { checked_slice(valid, point_count) }) else {
        return ERR_LAYOUT;
    };
    let segs = match dashed_polyline(xy_slice, valid_slice, dash_px, gap_px) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let needed = segs.len() * 2;
    unsafe {
        ptr::write(out_segs_len, needed);
    }
    if segs_cap < needed {
        return ERR_SHORT;
    }
    for (i, p) in segs.iter().enumerate() {
        unsafe {
            ptr::write(out_segs.add(2 * i), p[0]);
            ptr::write(out_segs.add(2 * i + 1), p[1]);
        }
    }
    OK
}

/// Compute dash phases `(seg, a0, a1)` for concatenated projected polylines.
///
/// # Safety
/// Input pointers must reference initialized memory and output pointers must
/// reference disjoint writable memory for their declared capacities.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_dash_phases_v1(
    xy: *const f64,
    valid: *const u8,
    first: *const u8,
    point_count: usize,
    period: f64,
    out_seg: *mut u64,
    out_a0: *mut f64,
    out_a1: *mut f64,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    let Some(xy_len) = point_count.checked_mul(2) else {
        return ERR_LAYOUT;
    };
    let Some(s_xy) = byte_range(xy, xy_len) else {
        return ERR_LAYOUT;
    };
    let Some(s_val) = byte_range(valid, point_count) else {
        return ERR_LAYOUT;
    };
    let Some(s_first) = byte_range(first, point_count) else {
        return ERR_LAYOUT;
    };
    let Some(s_seg) = byte_range(out_seg.cast_const(), out_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_a0) = byte_range(out_a0.cast_const(), out_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_a1) = byte_range(out_a1.cast_const(), out_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_len) = byte_range(out_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(&[s_xy, s_val, s_first], &[s_seg, s_a0, s_a1, s_len]) {
        return ERR_LAYOUT;
    }

    let Some(xy_slice) = (unsafe { checked_slice(xy, xy_len) }) else {
        return ERR_LAYOUT;
    };
    let Some(valid_slice) = (unsafe { checked_slice(valid, point_count) }) else {
        return ERR_LAYOUT;
    };
    let Some(first_slice) = (unsafe { checked_slice(first, point_count) }) else {
        return ERR_LAYOUT;
    };
    let (segs, a0, a1) = match dash_phases(xy_slice, valid_slice, first_slice, period) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let needed = segs.len();
    unsafe {
        ptr::write(out_len, needed);
    }
    if out_cap < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe {
            copy_nonoverlapping(segs.as_ptr(), out_seg, needed);
            copy_nonoverlapping(a0.as_ptr(), out_a0, needed);
            copy_nonoverlapping(a1.as_ptr(), out_a1, needed);
        }
    }
    OK
}

/// Split a control polygon into `[start, len]` drawn runs excluding flat spans.
///
/// # Safety
/// `flat_edges` must reference `2 * flat_edge_count` initialized `u32` values
/// and outputs must be disjoint writable buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_split_polygon_runs_v1(
    point_count: usize,
    closed_duplicate: u8,
    flat_edges: *const u32,
    flat_edge_count: usize,
    out_runs: *mut u32,
    out_runs_cap: usize,
    out_runs_len: *mut usize,
) -> i32 {
    let Some(flat_len) = flat_edge_count.checked_mul(2) else {
        return ERR_LAYOUT;
    };
    let Some(s_flat) = byte_range(flat_edges, flat_len) else {
        return ERR_LAYOUT;
    };
    let Some(s_out) = byte_range(out_runs.cast_const(), out_runs_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_len) = byte_range(out_runs_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(&[s_flat], &[s_out, s_len]) {
        return ERR_LAYOUT;
    }

    let Some(flat_slice) = (unsafe { checked_slice(flat_edges, flat_len) }) else {
        return ERR_LAYOUT;
    };
    let runs = match split_polygon_runs(point_count, closed_duplicate != 0, flat_slice) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let needed = runs.len() * 2;
    unsafe {
        ptr::write(out_runs_len, needed);
    }
    if out_runs_cap < needed {
        return ERR_SHORT;
    }
    for (i, r) in runs.iter().enumerate() {
        unsafe {
            ptr::write(out_runs.add(2 * i), r[0]);
            ptr::write(out_runs.add(2 * i + 1), r[1]);
        }
    }
    OK
}

/// Apply a 4x4 row-major display transform to masked 3-D points.
///
/// # Safety
/// All input pointers must reference initialized memory and `out_xyz` must be
/// a disjoint writable buffer of at least `3 * point_count` `f64` values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_apply_ride_v1(
    xyz: *const f64,
    mask: *const u8,
    point_count: usize,
    mat16: *const f64,
    out_xyz: *mut f64,
    out_cap: usize,
) -> i32 {
    let Some(xyz_len) = point_count.checked_mul(3) else {
        return ERR_LAYOUT;
    };
    let Some(s_xyz) = byte_range(xyz, xyz_len) else {
        return ERR_LAYOUT;
    };
    let Some(s_mask) = byte_range(mask, point_count) else {
        return ERR_LAYOUT;
    };
    let Some(s_mat) = byte_range(mat16, 16) else {
        return ERR_LAYOUT;
    };
    let Some(s_out) = byte_range(out_xyz.cast_const(), out_cap) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(&[s_xyz, s_mask, s_mat], &[s_out]) {
        return ERR_LAYOUT;
    }
    if out_cap < xyz_len {
        return ERR_SHORT;
    }
    let Some(xyz_slice) = (unsafe { checked_slice(xyz, xyz_len) }) else {
        return ERR_LAYOUT;
    };
    if !xyz_slice.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let Some(mask_slice) = (unsafe { checked_slice(mask, point_count) }) else {
        return ERR_LAYOUT;
    };
    let Some(mat_slice) = (unsafe { checked_slice(mat16, 16) }) else {
        return ERR_LAYOUT;
    };
    let out = match apply_ride(xyz_slice, mask_slice, mat_slice) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !out.is_empty() {
        unsafe {
            copy_nonoverlapping(out.as_ptr(), out_xyz, out.len());
        }
    }
    OK
}

/// Pack a marker batch of `point_count` 3-D points into flat GPU vertex,
/// index, and RGBA colour buffers in a single call (zero per-point Python).
///
/// # Safety
/// All input pointers must reference initialized memory and all output pointers
/// must reference disjoint writable memory for their declared capacities.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_pack_marker_batch_v1(
    xyz: *const f64,
    point_count: usize,
    style: u32,
    size_px: f64,
    color_rgba: *const f32,
    out_pos: *mut f32,
    pos_cap: usize,
    out_pos_len: *mut usize,
    out_ofs: *mut f32,
    ofs_cap: usize,
    out_ofs_len: *mut usize,
    out_arc: *mut f32,
    arc_cap: usize,
    out_arc_len: *mut usize,
    out_tri_idx: *mut i32,
    tri_cap: usize,
    out_tri_len: *mut usize,
    out_line_idx: *mut i32,
    line_cap: usize,
    out_line_len: *mut usize,
    out_fill_rgba: *mut f32,
    out_line_rgba: *mut f32,
) -> i32 {
    let Some(xyz_len) = point_count.checked_mul(3) else {
        return ERR_LAYOUT;
    };
    let Some(s_xyz) = byte_range(xyz, xyz_len) else {
        return ERR_LAYOUT;
    };
    let Some(s_col) = byte_range(color_rgba, 4) else {
        return ERR_LAYOUT;
    };
    let Some(s_pos) = byte_range(out_pos.cast_const(), pos_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_pos_len) = byte_range(out_pos_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_ofs) = byte_range(out_ofs.cast_const(), ofs_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_ofs_len) = byte_range(out_ofs_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_arc) = byte_range(out_arc.cast_const(), arc_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_arc_len) = byte_range(out_arc_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_tri) = byte_range(out_tri_idx.cast_const(), tri_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_tri_len) = byte_range(out_tri_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_lin) = byte_range(out_line_idx.cast_const(), line_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_lin_len) = byte_range(out_line_len.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    let Some(s_fill_rgba) = byte_range(out_fill_rgba.cast_const(), 4) else {
        return ERR_LAYOUT;
    };
    let Some(s_line_rgba) = byte_range(out_line_rgba.cast_const(), 4) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(
        &[s_xyz, s_col],
        &[
            s_pos,
            s_pos_len,
            s_ofs,
            s_ofs_len,
            s_arc,
            s_arc_len,
            s_tri,
            s_tri_len,
            s_lin,
            s_lin_len,
            s_fill_rgba,
            s_line_rgba,
        ],
    ) {
        return ERR_LAYOUT;
    }

    let Some(st) = Style::from_u32(style) else {
        return ERR_INPUT;
    };
    let Some(col_slice) = (unsafe { checked_slice(color_rgba, 4) }) else {
        return ERR_LAYOUT;
    };
    if !col_slice.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let Some(xyz_slice) = (unsafe { checked_slice(xyz, xyz_len) }) else {
        return ERR_LAYOUT;
    };
    if !xyz_slice.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }

    let (offsets, tris, lines) = match marker_template(st, size_px) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let k = offsets.len();
    let Some(total_verts) = point_count.checked_mul(k) else {
        return ERR_INPUT;
    };
    if total_verts > i32::MAX as usize {
        return ERR_INPUT;
    }
    let Some(pos_needed) = total_verts.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(ofs_needed) = total_verts.checked_mul(2) else {
        return ERR_INPUT;
    };
    let arc_needed = total_verts;
    let Some(tri_needed) = point_count
        .checked_mul(tris.len())
        .and_then(|v| v.checked_mul(3))
    else {
        return ERR_INPUT;
    };
    let Some(lin_needed) = point_count
        .checked_mul(lines.len())
        .and_then(|v| v.checked_mul(2))
    else {
        return ERR_INPUT;
    };

    unsafe {
        ptr::write(out_pos_len, pos_needed);
        ptr::write(out_ofs_len, ofs_needed);
        ptr::write(out_arc_len, arc_needed);
        ptr::write(out_tri_len, tri_needed);
        ptr::write(out_line_len, lin_needed);
    }

    if pos_cap < pos_needed
        || ofs_cap < ofs_needed
        || arc_cap < arc_needed
        || tri_cap < tri_needed
        || line_cap < lin_needed
    {
        return ERR_SHORT;
    }

    let fill_color = if st.fill_is_white() {
        WHITE_RGBA
    } else {
        [col_slice[0], col_slice[1], col_slice[2], col_slice[3]]
    };
    let line_color = [col_slice[0], col_slice[1], col_slice[2], col_slice[3]];
    unsafe {
        copy_nonoverlapping(fill_color.as_ptr(), out_fill_rgba, 4);
        copy_nonoverlapping(line_color.as_ptr(), out_line_rgba, 4);
    }

    if total_verts == 0 {
        return OK;
    }

    let offs_f32: Vec<[f32; 2]> = offsets.iter().map(|p| [p[0] as f32, p[1] as f32]).collect();
    let tris_i32: Vec<[i32; 3]> = tris
        .iter()
        .map(|t| [t[0] as i32, t[1] as i32, t[2] as i32])
        .collect();
    let lines_i32: Vec<[i32; 2]> = lines.iter().map(|l| [l[0] as i32, l[1] as i32]).collect();

    for i in 0..point_count {
        let fx = xyz_slice[3 * i] as f32;
        let fy = xyz_slice[3 * i + 1] as f32;
        let fz = xyz_slice[3 * i + 2] as f32;
        let vbase = i * k;
        for (j, off) in offs_f32.iter().enumerate() {
            let vi = vbase + j;
            unsafe {
                ptr::write(out_pos.add(3 * vi), fx);
                ptr::write(out_pos.add(3 * vi + 1), fy);
                ptr::write(out_pos.add(3 * vi + 2), fz);
                ptr::write(out_ofs.add(2 * vi), off[0]);
                ptr::write(out_ofs.add(2 * vi + 1), off[1]);
                ptr::write(out_arc.add(vi), 0.0_f32);
            }
        }
        let ibase = vbase as i32;
        let tbase = i * tris_i32.len();
        for (j, t) in tris_i32.iter().enumerate() {
            let idx = 3 * (tbase + j);
            unsafe {
                ptr::write(out_tri_idx.add(idx), ibase + t[0]);
                ptr::write(out_tri_idx.add(idx + 1), ibase + t[1]);
                ptr::write(out_tri_idx.add(idx + 2), ibase + t[2]);
            }
        }
        let lbase = i * lines_i32.len();
        for (j, l) in lines_i32.iter().enumerate() {
            let idx = 2 * (lbase + j);
            unsafe {
                ptr::write(out_line_idx.add(idx), ibase + l[0]);
                ptr::write(out_line_idx.add(idx + 1), ibase + l[1]);
            }
        }
    }
    OK
}

/// Project concatenated 3-D control polygons, compute continuous dash phases,
/// and pack flat GPU `LINES` vertex buffers (`pos`, `ofs`, `arc`) in one call.
///
/// `out_vert_count` receives `2 * drawn_segment_count`. Required capacities are
/// `pos_cap >= 3 * vert_count`, `ofs_cap >= 2 * vert_count`,
/// `arc_cap >= vert_count`.
///
/// # Safety
/// Input pointers must reference initialized memory and output pointers must
/// reference disjoint writable memory for their declared capacities.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pointdisplay_pack_polygon_batch_v1(
    xyz: *const f64,
    first: *const u8,
    point_count: usize,
    persmat16: *const f64,
    width: f64,
    height: f64,
    period: f64,
    out_pos: *mut f32,
    pos_cap: usize,
    out_ofs: *mut f32,
    ofs_cap: usize,
    out_arc: *mut f32,
    arc_cap: usize,
    out_vert_count: *mut usize,
) -> i32 {
    let Some(xyz_len) = point_count.checked_mul(3) else {
        return ERR_LAYOUT;
    };
    let Some(s_xyz) = byte_range(xyz, xyz_len) else {
        return ERR_LAYOUT;
    };
    let Some(s_first) = byte_range(first, point_count) else {
        return ERR_LAYOUT;
    };
    let Some(s_mat) = byte_range(persmat16, 16) else {
        return ERR_LAYOUT;
    };
    let Some(s_pos) = byte_range(out_pos.cast_const(), pos_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_ofs) = byte_range(out_ofs.cast_const(), ofs_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_arc) = byte_range(out_arc.cast_const(), arc_cap) else {
        return ERR_LAYOUT;
    };
    let Some(s_vc) = byte_range(out_vert_count.cast_const(), 1) else {
        return ERR_LAYOUT;
    };
    if !check_disjoint(&[s_xyz, s_first, s_mat], &[s_pos, s_ofs, s_arc, s_vc]) {
        return ERR_LAYOUT;
    }

    if !width.is_finite()
        || !height.is_finite()
        || width < 0.0
        || height < 0.0
        || !period.is_finite()
    {
        return ERR_INPUT;
    }
    let Some(mat) = (unsafe { checked_slice(persmat16, 16) }) else {
        return ERR_LAYOUT;
    };
    if !mat.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let Some(xyz_slice) = (unsafe { checked_slice(xyz, xyz_len) }) else {
        return ERR_LAYOUT;
    };
    if !xyz_slice.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let Some(first_slice) = (unsafe { checked_slice(first, point_count) }) else {
        return ERR_LAYOUT;
    };

    if point_count < 2 || period <= 0.0 {
        unsafe {
            ptr::write(out_vert_count, 0);
        }
        return OK;
    }

    let half_w = width * 0.5;
    let half_h = height * 0.5;
    let mut px = Vec::with_capacity(point_count * 2);
    let mut valid = Vec::with_capacity(point_count);
    for i in 0..point_count {
        let x = xyz_slice[3 * i];
        let y = xyz_slice[3 * i + 1];
        let z = xyz_slice[3 * i + 2];
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return ERR_INPUT;
        }
        let cx = mat[0] * x + mat[1] * y + mat[2] * z + mat[3];
        let cy = mat[4] * x + mat[5] * y + mat[6] * z + mat[7];
        let cw = mat[12] * x + mat[13] * y + mat[14] * z + mat[15];
        if cw.is_finite() && cw > 0.0 && cx.is_finite() && cy.is_finite() {
            let sx = half_w + half_w * (cx / cw);
            let sy = half_h + half_h * (cy / cw);
            if sx.is_finite() && sy.is_finite() {
                px.push(sx);
                px.push(sy);
                valid.push(1_u8);
                continue;
            }
        }
        px.push(0.0);
        px.push(0.0);
        valid.push(0_u8);
    }

    let (segs, a0, a1) = match dash_phases(&px, &valid, first_slice, period) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(vert_count) = segs.len().checked_mul(2) else {
        return ERR_INPUT;
    };
    let Some(pos_needed) = vert_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(ofs_needed) = vert_count.checked_mul(2) else {
        return ERR_INPUT;
    };
    unsafe {
        ptr::write(out_vert_count, vert_count);
    }
    if pos_cap < pos_needed || ofs_cap < ofs_needed || arc_cap < vert_count {
        return ERR_SHORT;
    }

    for (k, &s_u64) in segs.iter().enumerate() {
        let s = s_u64 as usize;
        let v0 = 2 * k;
        let v1 = v0 + 1;
        unsafe {
            ptr::write(out_pos.add(3 * v0), xyz_slice[3 * s] as f32);
            ptr::write(out_pos.add(3 * v0 + 1), xyz_slice[3 * s + 1] as f32);
            ptr::write(out_pos.add(3 * v0 + 2), xyz_slice[3 * s + 2] as f32);
            ptr::write(out_pos.add(3 * v1), xyz_slice[3 * (s + 1)] as f32);
            ptr::write(out_pos.add(3 * v1 + 1), xyz_slice[3 * (s + 1) + 1] as f32);
            ptr::write(out_pos.add(3 * v1 + 2), xyz_slice[3 * (s + 1) + 2] as f32);
            ptr::write(out_ofs.add(2 * v0), 0.0_f32);
            ptr::write(out_ofs.add(2 * v0 + 1), 0.0_f32);
            ptr::write(out_ofs.add(2 * v1), 0.0_f32);
            ptr::write(out_ofs.add(2 * v1 + 1), 0.0_f32);
            ptr::write(out_arc.add(v0), a0[k] as f32);
            ptr::write(out_arc.add(v1), a1[k] as f32);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const EPS: f64 = 1e-12;

    fn assert_pts_close(actual: &[[f64; 2]], expected: &[[f64; 2]]) {
        assert_eq!(actual.len(), expected.len(), "vertex count mismatch");
        for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (a[0] - e[0]).abs() <= EPS && (a[1] - e[1]).abs() <= EPS,
                "vertex {i} mismatch: actual={a:?}, expected={e:?}"
            );
        }
    }

    #[test]
    fn hand_derived_square_and_circle_at_dpi_1_and_2() {
        // Hand-derived square at (10, 20), size 7.0 (DPI 1.0) => h = 3.5.
        let (fill, outline) = marker(Style::ControlPoint, 10.0, 20.0, 7.0).unwrap();
        assert_eq!(fill.len(), 12); // 4 triangles * 3 vertices
        assert_eq!(outline.len(), 8); // 4 edges * 2 vertices
        let corners = [[6.5, 16.5], [13.5, 16.5], [13.5, 23.5], [6.5, 23.5]];
        let expected_fill = vec![
            [10.0, 20.0],
            corners[0],
            corners[1],
            [10.0, 20.0],
            corners[1],
            corners[2],
            [10.0, 20.0],
            corners[2],
            corners[3],
            [10.0, 20.0],
            corners[3],
            corners[0],
        ];
        let expected_outline = vec![
            corners[0], corners[1], corners[1], corners[2], corners[2], corners[3], corners[3],
            corners[0],
        ];
        assert_pts_close(&fill, &expected_fill);
        assert_pts_close(&outline, &expected_outline);

        // Hand-derived circle at (0, 0), size 14.0 (DPI 2.0) => h = 7.0, 12 segments.
        let (cfill, coutline) = marker(Style::RoundControlPoint, 0.0, 0.0, 14.0).unwrap();
        assert_eq!(cfill.len(), 36); // 12 triangles * 3
        assert_eq!(coutline.len(), 24); // 12 edges * 2
                                        // i=0 => (7, 0), i=3 => (0, 7), i=6 => (-7, 0), i=9 => (0, -7)
        assert!((coutline[0][0] - 7.0).abs() <= EPS && coutline[0][1].abs() <= EPS);
        assert!(coutline[6][0].abs() <= EPS && (coutline[6][1] - 7.0).abs() <= EPS);
        assert!((coutline[12][0] + 7.0).abs() <= EPS && coutline[12][1].abs() <= EPS);
        assert!(coutline[18][0].abs() <= EPS && (coutline[18][1] + 7.0).abs() <= EPS);

        // ActivePoint adds 4 crosshair endpoints at reach = h * 2.0 = 14.0 (DPI 2.0).
        let (afill, aoutline) = marker(Style::ActivePoint, 5.0, -3.0, 14.0).unwrap();
        assert_eq!(afill.len(), 12);
        assert_eq!(aoutline.len(), 12); // 8 box + 4 crosshair
        assert_pts_close(
            &aoutline[8..12],
            &[[-9.0, -3.0], [19.0, -3.0], [5.0, -17.0], [5.0, 11.0]],
        );

        // X style: no fill, 4 outline vertices.
        let (xfill, xoutline) = marker(Style::X, 2.0, 4.0, 6.0).unwrap();
        assert!(xfill.is_empty());
        assert_pts_close(
            &xoutline,
            &[[-1.0, 1.0], [5.0, 7.0], [-1.0, 7.0], [5.0, 1.0]],
        );

        // Non-positive size => empty.
        assert_eq!(
            marker(Style::Simple, 0.0, 0.0, 0.0).unwrap(),
            (vec![], vec![])
        );
        assert_eq!(
            marker(Style::Simple, 0.0, 0.0, -2.0).unwrap(),
            (vec![], vec![])
        );
    }

    #[test]
    fn template_expands_identically_to_marker_for_all_styles() {
        let styles = [
            Style::Simple,
            Style::ControlPoint,
            Style::ActivePoint,
            Style::RoundSimple,
            Style::RoundControlPoint,
            Style::RoundActivePoint,
            Style::X,
        ];
        for size in [7.0, 14.0] {
            for st in styles {
                let (fill, outline) = marker(st, 100.5, 200.25, size).unwrap();
                let (offs, tris, lines) = marker_template(st, size).unwrap();
                let mut exp_fill = Vec::new();
                for t in tris {
                    for idx in t {
                        let o = offs[idx as usize];
                        exp_fill.push([100.5 + o[0], 200.25 + o[1]]);
                    }
                }
                let mut exp_out = Vec::new();
                for l in lines {
                    for idx in l {
                        let o = offs[idx as usize];
                        exp_out.push([100.5 + o[0], 200.25 + o[1]]);
                    }
                }
                assert_pts_close(&exp_fill, &fill);
                assert_pts_close(&exp_out, &outline);
            }
        }
    }

    #[test]
    fn hand_derived_dashed_polyline_and_dash_phases() {
        // Segment (0,0)->(10,0)->(10,10) with dash=4, gap=4:
        // [0..4] ink, [4..8] gap, [8..10] ink (2px left in dash),
        // turns corner to (10,10): [0..2] ink, [2..6] gap, [6..10] ink.
        let xy = [0.0, 0.0, 10.0, 0.0, 10.0, 10.0];
        let valid = [1_u8, 1, 1];
        let segs = dashed_polyline(&xy, &valid, 4.0, 4.0).unwrap();
        assert_pts_close(
            &segs,
            &[
                [0.0, 0.0],
                [4.0, 0.0],
                [8.0, 0.0],
                [10.0, 0.0],
                [10.0, 0.0],
                [10.0, 2.0],
                [10.0, 6.0],
                [10.0, 10.0],
            ],
        );

        // Scale 1.3 regression (5.2 px dash/gap) must terminate cleanly.
        let xy13 = [0.0, 0.0, 52.0, 0.0, 52.0, 26.0];
        let segs13 = dashed_polyline(&xy13, &valid, 5.2, 5.2).unwrap();
        assert_eq!(segs13.len(), 16); // 5 dashes on 52 + 3 dashes on 26 (2.6+2.6 split) -> 8 pairs

        // dash_phases on two polylines with a break in the first:
        // poly 0: (0,0)->(5,0) [len 5], invalid at idx 2, (10,0)->(13,4) [len 5]
        // poly 1: (0,0)->(0,10) [len 10]
        let pxy = [
            0.0, 0.0, 5.0, 0.0, 0.0, 0.0, 10.0, 0.0, 13.0, 4.0, 0.0, 0.0, 0.0, 10.0,
        ];
        let pval = [1_u8, 1, 0, 1, 1, 1, 1];
        let pfirst = [1_u8, 0, 0, 0, 0, 1, 0];
        let (seg, a0, a1) = dash_phases(&pxy, &pval, &pfirst, 8.0).unwrap();
        assert_eq!(seg, vec![0, 3, 5]);
        assert!((a0[0] - 0.0).abs() <= EPS && (a1[0] - 5.0).abs() <= EPS);
        // Phase carried over the invalid vertex break: 5.0 mod 8.0 = 5.0, a1 = 10.0
        assert!((a0[1] - 5.0).abs() <= EPS && (a1[1] - 10.0).abs() <= EPS);
        // Second polyline resets phase to 0.0
        assert!((a0[2] - 0.0).abs() <= EPS && (a1[2] - 10.0).abs() <= EPS);
    }

    #[test]
    fn split_polygon_runs_excludes_flat_spans() {
        // 5-vertex open polygon, edge (1,2) is flat => runs [0..2) and [2..5)
        let runs = split_polygon_runs(5, false, &[1, 2]).unwrap();
        assert_eq!(runs, vec![[0, 2], [2, 3]]);
        // Closed periodic polygon (5 vertices where v4 == v0, n=4 grips), flat edge (3,0)
        // skips last edge (3->4), keeping [0..4)
        let runs_closed = split_polygon_runs(5, true, &[3, 0]).unwrap();
        assert_eq!(runs_closed, vec![[0, 4]]);
    }

    #[test]
    fn ffi_maybe_uninit_err_short_ok_and_overlap_checks() {
        // 1. marker_v1: ERR_SHORT, OK, overlap
        let mut fill_len = MaybeUninit::<usize>::uninit();
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut fill_buf = [MaybeUninit::<f64>::uninit(); 24];
        let mut out_buf = [MaybeUninit::<f64>::uninit(); 16];

        let code = unsafe {
            narwhal_pure_core_pointdisplay_marker_v1(
                Style::ControlPoint as u32,
                10.0,
                20.0,
                7.0,
                fill_buf.as_mut_ptr().cast(),
                4,
                fill_len.as_mut_ptr(),
                out_buf.as_mut_ptr().cast(),
                16,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(code, ERR_SHORT);
        assert_eq!(unsafe { fill_len.assume_init() }, 24);
        assert_eq!(unsafe { out_len.assume_init() }, 16);

        let code_ok = unsafe {
            narwhal_pure_core_pointdisplay_marker_v1(
                Style::ControlPoint as u32,
                10.0,
                20.0,
                7.0,
                fill_buf.as_mut_ptr().cast(),
                24,
                fill_len.as_mut_ptr(),
                out_buf.as_mut_ptr().cast(),
                16,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(code_ok, OK);
        assert!((unsafe { fill_buf[0].assume_init() } - 10.0).abs() <= EPS);

        // Overlap between out_fill and out_outline rejected before writes
        let code_ov = unsafe {
            narwhal_pure_core_pointdisplay_marker_v1(
                Style::ControlPoint as u32,
                10.0,
                20.0,
                7.0,
                fill_buf.as_mut_ptr().cast(),
                24,
                fill_len.as_mut_ptr(),
                fill_buf.as_mut_ptr().cast(),
                16,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(code_ov, ERR_LAYOUT);

        // 2. apply_ride_v1: input/output overlap rejected
        let mut xyz = [1.0_f64, 2.0, 3.0];
        let mask = [1_u8];
        let mat = [
            1.0, 0.0, 0.0, 10.0, 0.0, 1.0, 0.0, 20.0, 0.0, 0.0, 1.0, 30.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let code_ride_ov = unsafe {
            narwhal_pure_core_pointdisplay_apply_ride_v1(
                xyz.as_ptr(),
                mask.as_ptr(),
                1,
                mat.as_ptr(),
                xyz.as_mut_ptr(),
                3,
            )
        };
        assert_eq!(code_ride_ov, ERR_LAYOUT);

        let mut ride_out = [MaybeUninit::<f64>::uninit(); 3];
        let code_ride_ok = unsafe {
            narwhal_pure_core_pointdisplay_apply_ride_v1(
                xyz.as_ptr(),
                mask.as_ptr(),
                1,
                mat.as_ptr(),
                ride_out.as_mut_ptr().cast(),
                3,
            )
        };
        assert_eq!(code_ride_ok, OK);
        assert!((unsafe { ride_out[0].assume_init() } - 11.0).abs() <= EPS);
        assert!((unsafe { ride_out[1].assume_init() } - 22.0).abs() <= EPS);
        assert!((unsafe { ride_out[2].assume_init() } - 33.0).abs() <= EPS);

        // 3. pack_marker_batch_v1: ERR_SHORT, OK, and white-center fill color
        let color = [0.2_f32, 0.3, 0.4, 1.0];
        let mut pos_len = MaybeUninit::<usize>::uninit();
        let mut ofs_len = MaybeUninit::<usize>::uninit();
        let mut arc_len = MaybeUninit::<usize>::uninit();
        let mut tri_len = MaybeUninit::<usize>::uninit();
        let mut lin_len = MaybeUninit::<usize>::uninit();
        let mut fill_rgba = [MaybeUninit::<f32>::uninit(); 4];
        let mut line_rgba = [MaybeUninit::<f32>::uninit(); 4];

        let code_short = unsafe {
            narwhal_pure_core_pointdisplay_pack_marker_batch_v1(
                xyz.as_ptr(),
                1,
                Style::ControlPoint as u32,
                7.0,
                color.as_ptr(),
                ptr::null_mut(),
                0,
                pos_len.as_mut_ptr(),
                ptr::null_mut(),
                0,
                ofs_len.as_mut_ptr(),
                ptr::null_mut(),
                0,
                arc_len.as_mut_ptr(),
                ptr::null_mut(),
                0,
                tri_len.as_mut_ptr(),
                ptr::null_mut(),
                0,
                lin_len.as_mut_ptr(),
                fill_rgba.as_mut_ptr().cast(),
                line_rgba.as_mut_ptr().cast(),
            )
        };
        assert_eq!(code_short, ERR_SHORT);
        let pn = unsafe { pos_len.assume_init() };
        let on = unsafe { ofs_len.assume_init() };
        let an = unsafe { arc_len.assume_init() };
        let tn = unsafe { tri_len.assume_init() };
        let ln = unsafe { lin_len.assume_init() };
        assert_eq!((pn, on, an, tn, ln), (15, 10, 5, 12, 8));

        let mut pos = vec![MaybeUninit::<f32>::uninit(); pn];
        let mut ofs = vec![MaybeUninit::<f32>::uninit(); on];
        let mut arc = vec![MaybeUninit::<f32>::uninit(); an];
        let mut tri = vec![MaybeUninit::<i32>::uninit(); tn];
        let mut lin = vec![MaybeUninit::<i32>::uninit(); ln];
        let code_pack = unsafe {
            narwhal_pure_core_pointdisplay_pack_marker_batch_v1(
                xyz.as_ptr(),
                1,
                Style::ControlPoint as u32,
                7.0,
                color.as_ptr(),
                pos.as_mut_ptr().cast(),
                pn,
                pos_len.as_mut_ptr(),
                ofs.as_mut_ptr().cast(),
                on,
                ofs_len.as_mut_ptr(),
                arc.as_mut_ptr().cast(),
                an,
                arc_len.as_mut_ptr(),
                tri.as_mut_ptr().cast(),
                tn,
                tri_len.as_mut_ptr(),
                lin.as_mut_ptr().cast(),
                ln,
                lin_len.as_mut_ptr(),
                fill_rgba.as_mut_ptr().cast(),
                line_rgba.as_mut_ptr().cast(),
            )
        };
        assert_eq!(code_pack, OK);
        assert_eq!(unsafe { fill_rgba[0].assume_init() }, 1.0_f32);
        assert_eq!(unsafe { line_rgba[0].assume_init() }, 0.2_f32);
        assert_eq!(unsafe { pos[0].assume_init() }, 1.0_f32);
    }

    #[test]
    fn pack_polygon_batch_projects_and_packs_dash_phases() {
        // Identity perspective matrix: clip = (x, y, z, 1), w = 1 > 0.
        // Viewport 200x100 => pixel = (100 + 100*x, 50 + 50*y).
        let mat = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        // (0,0,0) -> (100,50); (0.1,0,0) -> (110,50) [len 10]; (0.1,0.2,0) -> (110,60) [len 10]
        let xyz = [0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.1, 0.2, 0.0];
        let first = [1_u8, 0, 0];
        let mut vc = MaybeUninit::<usize>::uninit();
        let mut pos = [MaybeUninit::<f32>::uninit(); 12];
        let mut ofs = [MaybeUninit::<f32>::uninit(); 8];
        let mut arc = [MaybeUninit::<f32>::uninit(); 4];
        let code = unsafe {
            narwhal_pure_core_pointdisplay_pack_polygon_batch_v1(
                xyz.as_ptr(),
                first.as_ptr(),
                3,
                mat.as_ptr(),
                200.0,
                100.0,
                8.0,
                pos.as_mut_ptr().cast(),
                12,
                ofs.as_mut_ptr().cast(),
                8,
                arc.as_mut_ptr().cast(),
                4,
                vc.as_mut_ptr(),
            )
        };
        assert_eq!(code, OK);
        assert_eq!(unsafe { vc.assume_init() }, 4);
        // Seg 0: a0=0.0, a1=10.0; Seg 1: phase=10.0 % 8.0 = 2.0, a1=12.0
        assert!((unsafe { arc[0].assume_init() } - 0.0).abs() <= 1e-5);
        assert!((unsafe { arc[1].assume_init() } - 10.0).abs() <= 1e-5);
        assert!((unsafe { arc[2].assume_init() } - 2.0).abs() <= 1e-5);
        assert!((unsafe { arc[3].assume_init() } - 12.0).abs() <= 1e-5);
    }

    #[test]
    fn large_document_200k_control_points_pack_in_one_call() {
        let n = 200_000_usize;
        let mut xyz = Vec::with_capacity(n * 3);
        for i in 0..n {
            xyz.push((i as f64) * 0.1);
            xyz.push(((i % 1000) as f64) * 0.2);
            xyz.push(0.0);
        }
        let color = [0.0_f32, 0.1, 0.5, 1.0];
        let k = 5_usize; // ControlPoint square template: 1 centre + 4 corners
        let mut pos = vec![MaybeUninit::<f32>::uninit(); n * k * 3];
        let mut ofs = vec![MaybeUninit::<f32>::uninit(); n * k * 2];
        let mut arc = vec![MaybeUninit::<f32>::uninit(); n * k];
        let mut tri = vec![MaybeUninit::<i32>::uninit(); n * 12];
        let mut lin = vec![MaybeUninit::<i32>::uninit(); n * 8];
        let mut pos_len = MaybeUninit::<usize>::uninit();
        let mut ofs_len = MaybeUninit::<usize>::uninit();
        let mut arc_len = MaybeUninit::<usize>::uninit();
        let mut tri_len = MaybeUninit::<usize>::uninit();
        let mut lin_len = MaybeUninit::<usize>::uninit();
        let mut fill_rgba = [MaybeUninit::<f32>::uninit(); 4];
        let mut line_rgba = [MaybeUninit::<f32>::uninit(); 4];

        let code = unsafe {
            narwhal_pure_core_pointdisplay_pack_marker_batch_v1(
                xyz.as_ptr(),
                n,
                Style::ControlPoint as u32,
                7.0,
                color.as_ptr(),
                pos.as_mut_ptr().cast(),
                pos.len(),
                pos_len.as_mut_ptr(),
                ofs.as_mut_ptr().cast(),
                ofs.len(),
                ofs_len.as_mut_ptr(),
                arc.as_mut_ptr().cast(),
                arc.len(),
                arc_len.as_mut_ptr(),
                tri.as_mut_ptr().cast(),
                tri.len(),
                tri_len.as_mut_ptr(),
                lin.as_mut_ptr().cast(),
                lin.len(),
                lin_len.as_mut_ptr(),
                fill_rgba.as_mut_ptr().cast(),
                line_rgba.as_mut_ptr().cast(),
            )
        };
        assert_eq!(code, OK);
        assert_eq!(unsafe { pos_len.assume_init() }, n * k * 3);
        assert_eq!(unsafe { tri_len.assume_init() }, n * 12);
        assert_eq!(unsafe { lin_len.assume_init() }, n * 8);
        // Spot-check last point's base vertex index in tri buffer
        let last_tri_0 = unsafe { tri[(n - 1) * 12].assume_init() };
        assert_eq!(last_tri_0, ((n - 1) * k) as i32);
    }

    #[test]
    fn ffi_remaining_exports_maybe_uninit_err_short_ok_and_overlap() {
        // marker_template_v1: ERR_SHORT, OK, overlap
        let mut off_len = MaybeUninit::<usize>::uninit();
        let mut tri_len = MaybeUninit::<usize>::uninit();
        let mut lin_len = MaybeUninit::<usize>::uninit();
        let mut offs = [MaybeUninit::<f64>::uninit(); 10];
        let mut tris = [MaybeUninit::<u32>::uninit(); 12];
        let mut lins = [MaybeUninit::<u32>::uninit(); 8];
        let c_short = unsafe {
            narwhal_pure_core_pointdisplay_marker_template_v1(
                Style::ControlPoint as u32,
                7.0,
                offs.as_mut_ptr().cast(),
                2,
                off_len.as_mut_ptr(),
                tris.as_mut_ptr().cast(),
                12,
                tri_len.as_mut_ptr(),
                lins.as_mut_ptr().cast(),
                8,
                lin_len.as_mut_ptr(),
            )
        };
        assert_eq!(c_short, ERR_SHORT);
        assert_eq!(unsafe { off_len.assume_init() }, 10);
        let c_ok = unsafe {
            narwhal_pure_core_pointdisplay_marker_template_v1(
                Style::ControlPoint as u32,
                7.0,
                offs.as_mut_ptr().cast(),
                10,
                off_len.as_mut_ptr(),
                tris.as_mut_ptr().cast(),
                12,
                tri_len.as_mut_ptr(),
                lins.as_mut_ptr().cast(),
                8,
                lin_len.as_mut_ptr(),
            )
        };
        assert_eq!(c_ok, OK);
        let c_ov = unsafe {
            narwhal_pure_core_pointdisplay_marker_template_v1(
                Style::ControlPoint as u32,
                7.0,
                offs.as_mut_ptr().cast(),
                10,
                off_len.as_mut_ptr(),
                tris.as_mut_ptr().cast(),
                12,
                off_len.as_mut_ptr(),
                lins.as_mut_ptr().cast(),
                8,
                lin_len.as_mut_ptr(),
            )
        };
        assert_eq!(c_ov, ERR_LAYOUT);

        // dashed_polyline_v1: ERR_SHORT, OK, overlap
        let mut xy = [0.0_f64, 0.0, 10.0, 0.0];
        let valid = [1_u8, 1];
        let mut seg_len = MaybeUninit::<usize>::uninit();
        let mut segs = [MaybeUninit::<f64>::uninit(); 8];
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_dashed_polyline_v1(
                    xy.as_ptr(),
                    valid.as_ptr(),
                    2,
                    4.0,
                    4.0,
                    segs.as_mut_ptr().cast(),
                    2,
                    seg_len.as_mut_ptr(),
                )
            },
            ERR_SHORT
        );
        assert_eq!(unsafe { seg_len.assume_init() }, 8);
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_dashed_polyline_v1(
                    xy.as_ptr(),
                    valid.as_ptr(),
                    2,
                    4.0,
                    4.0,
                    segs.as_mut_ptr().cast(),
                    8,
                    seg_len.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_dashed_polyline_v1(
                    xy.as_ptr(),
                    valid.as_ptr(),
                    2,
                    4.0,
                    4.0,
                    xy.as_mut_ptr(),
                    4,
                    seg_len.as_mut_ptr(),
                )
            },
            ERR_LAYOUT
        );

        // dash_phases_v1: ERR_SHORT, OK, overlap
        let first = [1_u8, 0];
        let mut out_seg = [MaybeUninit::<u64>::uninit(); 1];
        let mut out_a0 = [MaybeUninit::<f64>::uninit(); 1];
        let mut out_a1 = [MaybeUninit::<f64>::uninit(); 1];
        let mut out_n = MaybeUninit::<usize>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_dash_phases_v1(
                    xy.as_ptr(),
                    valid.as_ptr(),
                    first.as_ptr(),
                    2,
                    8.0,
                    out_seg.as_mut_ptr().cast(),
                    out_a0.as_mut_ptr().cast(),
                    out_a1.as_mut_ptr().cast(),
                    0,
                    out_n.as_mut_ptr(),
                )
            },
            ERR_SHORT
        );
        assert_eq!(unsafe { out_n.assume_init() }, 1);
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_dash_phases_v1(
                    xy.as_ptr(),
                    valid.as_ptr(),
                    first.as_ptr(),
                    2,
                    8.0,
                    out_seg.as_mut_ptr().cast(),
                    out_a0.as_mut_ptr().cast(),
                    out_a0.as_mut_ptr().cast(),
                    1,
                    out_n.as_mut_ptr(),
                )
            },
            ERR_LAYOUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_dash_phases_v1(
                    xy.as_ptr(),
                    valid.as_ptr(),
                    first.as_ptr(),
                    2,
                    8.0,
                    out_seg.as_mut_ptr().cast(),
                    out_a0.as_mut_ptr().cast(),
                    out_a1.as_mut_ptr().cast(),
                    1,
                    out_n.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(unsafe { out_seg[0].assume_init() }, 0);
        assert!((unsafe { out_a1[0].assume_init() } - 10.0).abs() <= EPS);

        // split_polygon_runs_v1: ERR_SHORT, OK, overlap
        let mut flat = [1_u32, 2];
        let mut runs = [MaybeUninit::<u32>::uninit(); 4];
        let mut runs_len = MaybeUninit::<usize>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_split_polygon_runs_v1(
                    5,
                    0,
                    flat.as_ptr(),
                    1,
                    runs.as_mut_ptr().cast(),
                    2,
                    runs_len.as_mut_ptr(),
                )
            },
            ERR_SHORT
        );
        assert_eq!(unsafe { runs_len.assume_init() }, 4);
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_split_polygon_runs_v1(
                    5,
                    0,
                    flat.as_ptr(),
                    1,
                    flat.as_mut_ptr(),
                    2,
                    runs_len.as_mut_ptr(),
                )
            },
            ERR_LAYOUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_split_polygon_runs_v1(
                    5,
                    0,
                    flat.as_ptr(),
                    1,
                    runs.as_mut_ptr().cast(),
                    4,
                    runs_len.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(unsafe { runs[0].assume_init() }, 0);
        assert_eq!(unsafe { runs[1].assume_init() }, 2);
        assert_eq!(unsafe { runs[2].assume_init() }, 2);
        assert_eq!(unsafe { runs[3].assume_init() }, 3);

        // pack_polygon_batch_v1: ERR_SHORT and output-vs-output overlap
        let mat = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let xyz3 = [0.0, 0.0, 0.0, 0.1, 0.0, 0.0];
        let mut vc = MaybeUninit::<usize>::uninit();
        let mut pos = [MaybeUninit::<f32>::uninit(); 6];
        let mut ofs = [MaybeUninit::<f32>::uninit(); 4];
        let mut arc = [MaybeUninit::<f32>::uninit(); 2];
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_pack_polygon_batch_v1(
                    xyz3.as_ptr(),
                    first.as_ptr(),
                    2,
                    mat.as_ptr(),
                    200.0,
                    100.0,
                    8.0,
                    pos.as_mut_ptr().cast(),
                    2,
                    ofs.as_mut_ptr().cast(),
                    4,
                    arc.as_mut_ptr().cast(),
                    2,
                    vc.as_mut_ptr(),
                )
            },
            ERR_SHORT
        );
        assert_eq!(unsafe { vc.assume_init() }, 2);
        assert_eq!(
            unsafe {
                narwhal_pure_core_pointdisplay_pack_polygon_batch_v1(
                    xyz3.as_ptr(),
                    first.as_ptr(),
                    2,
                    mat.as_ptr(),
                    200.0,
                    100.0,
                    8.0,
                    pos.as_mut_ptr().cast(),
                    6,
                    pos.as_mut_ptr().cast(),
                    4,
                    arc.as_mut_ptr().cast(),
                    2,
                    vc.as_mut_ptr(),
                )
            },
            ERR_LAYOUT
        );
    }
}
