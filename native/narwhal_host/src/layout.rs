// SPDX-License-Identifier: GPL-3.0-or-later
//! The viewport layout: each view's rectangle as fractions `[u0, v0, u1, v1]` of the
//! viewport area (u right, v down). Pure; [`crate::Scene`] turns it into pixels.
//!
//! MEASURED (help: viewport_arrangement / new_viewport_arrangements): SplitViewportHorizontal
//! divides a viewport horizontally into two (one above the other), SplitViewportVertical
//! side by side; CloseViewport closes the active viewport. OURS: a closed view's space goes
//! to the neighbours that exactly share one of its sides; a divider moves every edge on
//! its line; no view gets narrower than [`MIN_FRACTION`].

pub type Rect = [f64; 4];

/// OURS: the smallest view, as a fraction of the area.
pub const MIN_FRACTION: f64 = 0.05;
const EPS: f64 = 1e-9;

/// The default 2x2 arrangement (Top, Perspective / Front, Right).
pub fn four() -> Vec<Rect> {
    vec![
        [0.0, 0.0, 0.5, 0.5],
        [0.5, 0.0, 1.0, 0.5],
        [0.0, 0.5, 0.5, 1.0],
        [0.5, 0.5, 1.0, 1.0],
    ]
}

/// The 3View arrangement (NEW, MEASURED help: "parallel world top and world front
/// views and a world perspective view"; OURS: Top over Front on the left half,
/// Perspective filling the right half).
pub fn three() -> Vec<Rect> {
    vec![
        [0.0, 0.0, 0.5, 0.5],
        [0.5, 0.0, 1.0, 1.0],
        [0.0, 0.5, 0.5, 1.0],
    ]
}

/// Splits view `k` in half: `horizontal` stacks the halves (the original keeps the top),
/// else side by side (it keeps the left). The new view's rect is pushed last.
pub fn split(rects: &mut Vec<Rect>, k: usize, horizontal: bool) -> Result<usize, String> {
    let r = *rects.get(k).ok_or("no such viewport")?;
    let (a, b) = if horizontal { (1, 3) } else { (0, 2) };
    let mid = (r[a] + r[b]) / 2.0;
    if mid - r[a] < MIN_FRACTION - EPS {
        return Err("the viewport is too small to split".into());
    }
    let mut first = r;
    let mut second = r;
    first[b] = mid;
    second[a] = mid;
    rects[k] = first;
    rects.push(second);
    Ok(rects.len() - 1)
}

/// Closes view `k`: the views that exactly cover one of its sides grow over it.
/// Returns the removed index. The last view cannot be closed.
pub fn close(rects: &mut Vec<Rect>, k: usize) -> Result<(), String> {
    if rects.len() <= 1 {
        return Err("the last viewport cannot be closed".into());
    }
    let r = *rects.get(k).ok_or("no such viewport")?;
    // side: (edge index of r, opposite edge of the neighbour, span axis lo/hi indices)
    for (edge, opp, lo, hi) in [(0, 2, 1, 3), (2, 0, 1, 3), (1, 3, 0, 2), (3, 1, 0, 2)] {
        let touching: Vec<usize> = (0..rects.len())
            .filter(|&j| j != k)
            .filter(|&j| {
                let n = rects[j];
                (n[opp] - r[edge]).abs() < EPS && n[lo] >= r[lo] - EPS && n[hi] <= r[hi] + EPS
            })
            .collect();
        let covered: f64 = touching.iter().map(|&j| rects[j][hi] - rects[j][lo]).sum();
        if touching.is_empty() || (covered - (r[hi] - r[lo])).abs() > EPS {
            continue;
        }
        for j in touching {
            rects[j][opp] = r[opp];
        }
        rects.remove(k);
        return Ok(());
    }
    Err("no neighbouring viewports exactly share a side of this one".into())
}

/// The internal divider within `tol` (fractions) of `(u, v)`: `(vertical line?, its
/// coordinate)`.
pub fn divider_at(rects: &[Rect], u: f64, v: f64, tol: [f64; 2]) -> Option<(bool, f64)> {
    for r in rects {
        for (vertical, c) in [(true, r[0]), (true, r[2]), (false, r[1]), (false, r[3])] {
            if !(EPS..=1.0 - EPS).contains(&c) {
                continue;
            }
            let (d, along, lo, hi, t) = if vertical {
                (u - c, v, r[1], r[3], tol[0])
            } else {
                (v - c, u, r[0], r[2], tol[1])
            };
            if d.abs() <= t && along >= lo && along <= hi {
                return Some((vertical, c));
            }
        }
    }
    None
}

/// The dividers near `(u, v)`: the nearest internal vertical line within `tol[0]` and
/// the nearest horizontal line within `tol[1]` (fractions), each only where the line
/// actually runs. OURS: both found = a junction, which drags both lines.
pub fn dividers_near(rects: &[Rect], u: f64, v: f64, tol: [f64; 2]) -> [Option<f64>; 2] {
    let mut best: [Option<(f64, f64)>; 2] = [None, None];
    for r in rects {
        for (axis, c) in [(0usize, r[0]), (0, r[2]), (1, r[1]), (1, r[3])] {
            if !(EPS..=1.0 - EPS).contains(&c) {
                continue;
            }
            let (d, along, lo, hi, t) = if axis == 0 {
                ((u - c).abs(), v, r[1], r[3], tol[0])
            } else {
                ((v - c).abs(), u, r[0], r[2], tol[1])
            };
            if d <= t + EPS && along >= lo && along <= hi && best[axis].is_none_or(|b| d < b.1) {
                best[axis] = Some((c, d));
            }
        }
    }
    [best[0].map(|b| b.0), best[1].map(|b| b.0)]
}

/// [`move_divider`] with a caller-chosen smallest view (fraction, at least
/// [`MIN_FRACTION`]).
pub fn move_divider_min(rects: &mut [Rect], vertical: bool, from: f64, to: f64, min: f64) -> f64 {
    let min = min.max(MIN_FRACTION);
    let (a, b) = if vertical { (0, 2) } else { (1, 3) };
    let mut lo = 0.0f64;
    let mut hi = 1.0f64;
    for r in rects.iter() {
        if (r[b] - from).abs() < EPS {
            lo = lo.max(r[a] + min);
        }
        if (r[a] - from).abs() < EPS {
            hi = hi.min(r[b] - min);
        }
    }
    if lo > hi {
        // Already tighter than `min`: never move it.
        return from;
    }
    let to = to.clamp(lo, hi);
    for r in rects.iter_mut() {
        for e in [a, b] {
            if (r[e] - from).abs() < EPS {
                r[e] = to;
            }
        }
    }
    to
}

/// Moves the divider at `from` (a vertical line: u; else v) to `to`, clamped so every
/// view stays at least [`MIN_FRACTION`]. Returns the coordinate it reached.
pub fn move_divider(rects: &mut [Rect], vertical: bool, from: f64, to: f64) -> f64 {
    let (a, b) = if vertical { (0, 2) } else { (1, 3) };
    let mut lo = 0.0f64;
    let mut hi = 1.0f64;
    for r in rects.iter() {
        if (r[b] - from).abs() < EPS {
            lo = lo.max(r[a] + MIN_FRACTION);
        }
        if (r[a] - from).abs() < EPS {
            hi = hi.min(r[b] - MIN_FRACTION);
        }
    }
    let to = to.clamp(lo, hi.max(lo));
    for r in rects.iter_mut() {
        for e in [a, b] {
            if (r[e] - from).abs() < EPS {
                r[e] = to;
            }
        }
    }
    to
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(rects: &[Rect]) -> f64 {
        rects.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum()
    }

    #[test]
    fn split_then_close_restores_the_layout() {
        let mut r = four();
        let k = split(&mut r, 1, true).unwrap();
        assert_eq!(k, 4);
        assert_eq!(r[1], [0.5, 0.0, 1.0, 0.25]);
        assert_eq!(r[4], [0.5, 0.25, 1.0, 0.5]);
        let k = split(&mut r, 0, false).unwrap();
        assert_eq!(r[k], [0.25, 0.0, 0.5, 0.5]);
        assert!((area(&r) - 1.0).abs() < 1e-12);
        close(&mut r, 5).unwrap();
        close(&mut r, 4).unwrap();
        assert_eq!(r, four());
        // Closing Top: Perspective (exactly sharing its right side) grows left.
        close(&mut r, 0).unwrap();
        assert_eq!(r[0], [0.0, 0.0, 1.0, 0.5]);
        assert_eq!(r[1], [0.0, 0.5, 0.5, 1.0]);
        assert!((area(&r) - 1.0).abs() < 1e-12);
        let mut one = vec![[0.0, 0.0, 1.0, 1.0]];
        assert!(close(&mut one, 0).is_err());
    }

    #[test]
    fn dividers_move_whole_lines_and_clamp() {
        let mut r = four();
        assert_eq!(divider_at(&r, 0.501, 0.2, [0.01, 0.01]), Some((true, 0.5)));
        assert_eq!(divider_at(&r, 0.3, 0.2, [0.01, 0.01]), None);
        assert_eq!(move_divider(&mut r, true, 0.5, 0.7), 0.7);
        assert_eq!(r[0][2], 0.7);
        assert_eq!(r[3][0], 0.7);
        assert_eq!(move_divider(&mut r, true, 0.7, 2.0), 1.0 - MIN_FRACTION);
        assert!((area(&r) - 1.0).abs() < 1e-12);
    }
}
