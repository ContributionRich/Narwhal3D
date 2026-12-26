//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The pieces of a curve after the part between two of its parameters is replaced by a
//! straight line (`InsertLineIntoCrv`, #1368).
//!
//! The kept pieces are exact cuts of the source ([`crate::subcrv::extract`]); nothing is
//! fitted or sampled. An open curve keeps what lies before and after the part, in either
//! order of the two parameters. A closed curve loses the part that runs in its own
//! direction from `from` to `to`.
//!
//! Knots are openNURBS's (`order + cv_count - 2` values) and control points are homogeneous
//! `(x*w, y*w, z*w, w)`.

use crate::nearest::Nurbs;
use crate::subcrv::{extract, CurveData, SubCrvError};

/// The result, in the direction of the source: `before`, the line, `after`.
#[derive(Clone, Debug, PartialEq)]
pub struct Inserted {
    /// The kept piece that ends where the line starts. None when the line starts the curve.
    pub before: Option<CurveData>,
    /// The two ends of the line.
    pub line: [[f64; 3]; 2],
    /// The kept piece that starts where the line ends. None when the line ends the curve,
    /// and always for a closed curve (`before` is the whole kept piece there).
    pub after: Option<CurveData>,
}

/// The control point at `at` (an index of the first of four values), dehomogenized.
fn point(cvs: &[f64], at: usize) -> [f64; 3] {
    let w = cvs[at + 3];
    [cvs[at] / w, cvs[at + 1] / w, cvs[at + 2] / w]
}

/// Replace the part of a curve between `from` and `to` with a line. Ends of the line that
/// are no farther apart than `tolerance` are refused as `Coincident`; `Domain` covers curve
/// data that cannot be cut.
#[allow(clippy::too_many_arguments)]
pub fn insert_line(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
    closed: bool,
    from: f64,
    to: f64,
    tolerance: f64,
) -> Result<Inserted, SubCrvError> {
    let count = cvs.len() / 4;
    if order < 2
        || count < order
        || !cvs.len().is_multiple_of(4)
        || knots.len() != order + count - 2
    {
        return Err(SubCrvError::Domain);
    }
    let source = Nurbs::new(order, knots, cvs, rational).ok_or(SubCrvError::Domain)?;
    let (t0, t1) = source.domain();
    if !(t0..=t1).contains(&from) || !(t0..=t1).contains(&to) {
        return Err(SubCrvError::OutOfDomain);
    }
    if from == to {
        return Err(SubCrvError::Coincident);
    }
    let cut = |a, b| extract(order, rational, knots, cvs, closed, a, b);
    let (before, start, end, after) = if closed {
        let kept = cut(to, from)?;
        let (start, end) = (point(&kept.1, kept.1.len() - 4), point(&kept.1, 0));
        (Some(kept), start, end, None)
    } else {
        let (lo, hi) = (from.min(to), from.max(to));
        let before = (lo > t0).then(|| cut(t0, lo)).transpose()?;
        let after = (hi < t1).then(|| cut(hi, t1)).transpose()?;
        let start = before
            .as_ref()
            .map_or_else(|| source.point(lo), |c| point(&c.1, c.1.len() - 4));
        let end = after
            .as_ref()
            .map_or_else(|| source.point(hi), |c| point(&c.1, 0));
        (before, start, end, after)
    };
    let length = (0..3)
        .map(|k| (end[k] - start[k]) * (end[k] - start[k]))
        .sum::<f64>()
        .sqrt();
    if length <= tolerance {
        return Err(SubCrvError::Coincident);
    }
    Ok(Inserted {
        before,
        line: [start, end],
        after,
    })
}
