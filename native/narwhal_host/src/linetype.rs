// SPDX-License-Identifier: GPL-3.0-or-later
//! Wire display styles: dashed linetypes and print widths (LinetypeDisplay,
//! PrintDisplay).
//!
//! A linetype's pattern (ON_Linetype segments, in millimetres) is drawn in SCREEN
//! space: a dash is `length * scale` screen millimetres long whatever the zoom, and the
//! pattern starts at the curve's start, so a pan or zoom never makes dashes crawl. The
//! renderer's line shader mirrors [`dash_on`] per fragment: the arc length of a wire
//! point (world units, from the polyline's start) times the view's pixels per unit is its
//! screen arc length. OURS: one screen mm is [`PX_PER_MM`] pixels (96 dpi).
//!
//! A print width (mm) is drawn `width * thickness` screen millimetres wide with
//! PrintDisplay on; 0 (the default width) and "no print" draw the normal width.

/// Screen pixels per millimetre (OURS: 96 dpi).
pub const PX_PER_MM: f64 = 96.0 / 25.4;
/// Distinct dash patterns one upload can carry (the shader's table).
pub const MAX_PATTERNS: usize = 16;
/// Segments (dash and gap lengths) one pattern can carry.
pub const MAX_SEGMENTS: usize = 16;

/// How one object's wires draw.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OwnerStyle {
    /// 0: continuous; else 1 + the index into [`WireStyles::patterns`].
    pub pattern: u16,
    /// Half the line width in pixels (0: the normal width).
    pub half_width_px: f32,
    /// PrintDisplay Color=Print: the object's print colour replaces its display colour.
    pub print_color: Option<[u8; 3]>,
}

/// Per object (draw owner) style, and the dash patterns they name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireStyles {
    pub per_owner: Vec<OwnerStyle>,
    /// Each: alternating dash, gap lengths in pixels, starting with a dash.
    pub patterns: Vec<Vec<f32>>,
}

impl WireStyles {
    pub fn of(&self, owner: u32) -> OwnerStyle {
        self.per_owner
            .get(owner as usize)
            .copied()
            .unwrap_or_default()
    }

    /// The pattern index for `px` (added once; None when the table is full).
    pub fn intern(&mut self, px: Vec<f32>) -> Option<u16> {
        if let Some(k) = self.patterns.iter().position(|p| *p == px) {
            return Some(k as u16 + 1);
        }
        if self.patterns.len() >= MAX_PATTERNS {
            return None;
        }
        self.patterns.push(px);
        Some(self.patterns.len() as u16)
    }

    /// The shader's dash table: pattern k at vec4s 4k..4k+4 (16 lengths, zero padded).
    pub fn table(&self) -> [[f32; 4]; 64] {
        let mut t = [[0f32; 4]; 64];
        for (k, p) in self.patterns.iter().enumerate().take(MAX_PATTERNS) {
            for (i, &len) in p.iter().enumerate().take(MAX_SEGMENTS) {
                t[4 * k + i / 4][i % 4] = len;
            }
        }
        t
    }
}

/// A linetype's segments `(length mm, is a dash)` as alternating dash/gap screen pixel
/// lengths starting with a dash, times `scale`. None: continuous (no gap, or nothing to
/// draw a pattern from), or more segments than the shader holds.
pub fn pattern_px(segments: &[(f64, bool)], scale: f64) -> Option<Vec<f32>> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let mut out: Vec<f64> = Vec::new();
    for &(len, on) in segments {
        let len = len.abs() * scale * PX_PER_MM;
        if !len.is_finite() {
            return None;
        }
        // Index parity is the kind: even a dash, odd a gap.
        let want_on = out.len().is_multiple_of(2);
        if out.is_empty() && !on {
            out.push(0.0);
        } else if on != want_on {
            *out.last_mut().unwrap() += len;
            continue;
        }
        out.push(len);
    }
    if out.len() % 2 == 1 {
        out.push(0.0);
    }
    let gaps: f64 = out.iter().skip(1).step_by(2).sum();
    let total: f64 = out.iter().sum();
    if gaps <= 0.0 || total <= 1e-3 || out.len() > MAX_SEGMENTS {
        return None;
    }
    Some(out.into_iter().map(|v| v as f32).collect())
}

/// Whether screen arc length `s` (px from the curve start) falls on a dash.
/// The line shader's `dash_on` is this, line for line.
pub fn dash_on(pattern: &[f32], s: f64) -> bool {
    let total: f64 = pattern.iter().map(|&v| v as f64).sum();
    if total <= 0.0 {
        return true;
    }
    let mut m = s.rem_euclid(total);
    for (i, &len) in pattern.iter().enumerate() {
        let len = len as f64;
        if m < len {
            return i % 2 == 0;
        }
        m -= len;
    }
    true
}

/// The dash intervals `[start, end)` of a curve `length` px long.
pub fn dash_intervals(pattern: &[f32], length: f64) -> Vec<(f64, f64)> {
    let total: f64 = pattern.iter().map(|&v| v as f64).sum();
    if total <= 0.0 {
        return vec![(0.0, length)];
    }
    let mut out = Vec::new();
    let mut s = 0.0;
    'outer: loop {
        for (i, &len) in pattern.iter().enumerate() {
            let e = (s + len as f64).min(length);
            if i % 2 == 0 && e > s {
                out.push((s, e));
            }
            s += len as f64;
            if s >= length {
                break 'outer;
            }
        }
    }
    out
}

/// Cumulative arc length at each point of a polyline (0 at its first point).
pub fn arc_lengths<const N: usize>(points: &[[f64; N]]) -> Vec<f64> {
    let mut out = Vec::with_capacity(points.len());
    let mut s = 0.0;
    for (k, p) in points.iter().enumerate() {
        if k > 0 {
            let q = &points[k - 1];
            s += (0..N).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>().sqrt();
        }
        out.push(s);
    }
    out
}

/// Half the drawn line width in pixels for a print width of `width_mm` with
/// PrintDisplay's `thickness` (0: the normal width -- the default width, no print).
pub fn print_half_width_px(width_mm: f64, thickness: f64) -> f32 {
    if width_mm.is_nan()
        || width_mm <= 0.0
        || thickness.is_nan()
        || thickness <= 0.0
        || !width_mm.is_finite()
    {
        return 0.0;
    }
    (0.5 * width_mm * thickness * PX_PER_MM).clamp(0.5, 64.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const DASHED: &[(f64, bool)] = &[(2.0, true), (1.0, false)];

    #[test]
    fn a_pattern_is_screen_pixels_alternating_from_a_dash() {
        let p = pattern_px(DASHED, 1.0).unwrap();
        assert_eq!(p.len(), 2);
        assert!((p[0] as f64 - 2.0 * PX_PER_MM).abs() < 1e-4);
        assert!((p[1] as f64 - PX_PER_MM).abs() < 1e-4);
        // A scale multiplies every length.
        let p2 = pattern_px(DASHED, 2.0).unwrap();
        assert!((p2[0] - 2.0 * p[0]).abs() < 1e-3);
        // Starting with a gap: a zero dash first, so the phase is kept.
        let g = pattern_px(&[(1.0, false), (2.0, true)], 1.0).unwrap();
        assert_eq!(g[0], 0.0);
        assert!(!dash_on(&g, 0.5 * PX_PER_MM) && dash_on(&g, 1.5 * PX_PER_MM));
        // Continuous: no gap at all.
        assert_eq!(pattern_px(&[(5.0, true)], 1.0), None);
        assert_eq!(pattern_px(&[], 1.0), None);
    }

    #[test]
    fn dashes_along_a_known_line_have_the_pattern_lengths() {
        // A 10 px pattern (6 on, 4 off) along a 35 px line from its start.
        let pattern = [6.0f32, 4.0];
        let line = [[0.0, 0.0], [35.0, 0.0]];
        let len = *arc_lengths(&line).last().unwrap();
        assert_eq!(len, 35.0);
        let d = dash_intervals(&pattern, len);
        assert_eq!(
            d,
            vec![(0.0, 6.0), (10.0, 16.0), (20.0, 26.0), (30.0, 35.0)]
        );
        for (a, b) in &d {
            assert!(dash_on(&pattern, (a + b) / 2.0));
        }
        for gap in [8.0, 18.0, 28.0] {
            assert!(!dash_on(&pattern, gap), "{gap}");
        }
    }

    #[test]
    fn dashes_along_an_arc_follow_its_arc_length() {
        // A quarter circle r = 100 px, finely sampled: its length is 50 pi.
        let n = 2000;
        let arc: Vec<[f64; 2]> = (0..=n)
            .map(|k| {
                let t = std::f64::consts::FRAC_PI_2 * k as f64 / n as f64;
                [100.0 * t.cos(), 100.0 * t.sin()]
            })
            .collect();
        let s = arc_lengths(&arc);
        let len = *s.last().unwrap();
        assert!((len - 50.0 * std::f64::consts::PI).abs() < 1e-3, "{len}");
        let pattern = [12.0f32, 8.0];
        let d = dash_intervals(&pattern, len);
        // 157.08 px / 20 = 7 whole periods then a 17.08 px tail: 8 dashes.
        assert_eq!(d.len(), 8);
        for (k, (a, b)) in d.iter().enumerate() {
            assert!((a - 20.0 * k as f64).abs() < 1e-9);
            let want = if k < 7 { 12.0 } else { (len - 140.0).min(12.0) };
            assert!((b - a - want).abs() < 1e-9, "dash {k}: {}", b - a);
        }
        // The point at arc length 15 (a gap) is at angle 0.15 rad, not where a chord
        // parameter would put it.
        let at = s.iter().position(|&v| v >= 15.0).unwrap();
        assert!((at as f64 / n as f64 * std::f64::consts::FRAC_PI_2 - 0.15).abs() < 1e-3);
        assert!(!dash_on(&pattern, s[at]));
    }

    #[test]
    fn print_width_is_screen_millimetres_times_thickness() {
        assert_eq!(print_half_width_px(0.0, 1.0), 0.0);
        assert_eq!(print_half_width_px(-1.0, 1.0), 0.0);
        let one = print_half_width_px(1.0, 1.0) as f64;
        assert!((one - 0.5 * PX_PER_MM).abs() < 1e-4);
        assert!((print_half_width_px(1.0, 2.0) as f64 - 2.0 * one).abs() < 1e-4);
    }

    #[test]
    fn the_table_holds_each_pattern_once() {
        let mut s = WireStyles::default();
        assert_eq!(s.intern(vec![6.0, 4.0]), Some(1));
        assert_eq!(s.intern(vec![1.0, 1.0]), Some(2));
        assert_eq!(s.intern(vec![6.0, 4.0]), Some(1));
        let t = s.table();
        assert_eq!(t[0], [6.0, 4.0, 0.0, 0.0]);
        assert_eq!(t[4], [1.0, 1.0, 0.0, 0.0]);
    }
}
