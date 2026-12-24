//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Multi-span NURBS curves split into their exact single-span Bezier pieces
//! (`ConvertToSingleSpans`, #1287).
//!
//! A NURBS curve with interior knots is a chain of Bezier spans joined with some
//! continuity. This module inserts each interior knot until its multiplicity equals the
//! degree (Boehm knot insertion on the homogeneous control points) -- the same curve,
//! exactly -- and then reports each positive span as its own clamped Bezier curve:
//!
//! * Nothing is fitted or approximated: every output piece is the source restricted to
//!   one span, with the same degree and the same weights. Rational curves stay rational
//!   (each insertion is a convex combination of homogeneous control points).
//! * A curve that already has one span is returned unchanged and flagged
//!   ([`SingleSpanCurve::unchanged`]).
//! * The output knots of a piece are openNURBS form: `degree` copies of the span start
//!   then `degree` copies of the span end.
//!
//! OURS: the piece layout (one curve per positive span, in domain order) and the
//! unchanged flag.

/// Highest accepted degree (openNURBS order 32), matching `curve_input::MAX_DEGREE`.
pub const MAX_DEGREE: usize = 31;

/// One converted curve: the exact NURBS data of one Bezier span.
#[derive(Clone, Debug, PartialEq)]
pub struct SingleSpanCurve {
    /// The source degree, unchanged.
    pub degree: usize,
    /// True when any output weight differs from 1.
    pub rational: bool,
    /// openNURBS knots: `degree` copies of the span start then `degree` of the span end.
    pub knots: Vec<f64>,
    /// Homogeneous `x*w, y*w, z*w, w`, four doubles per control point.
    pub cvs: Vec<f64>,
    /// The source already had one span: `knots`/`cvs` are the source's own.
    pub unchanged: bool,
}

impl SingleSpanCurve {
    /// Control point count (degree + 1 for a split Bezier).
    pub fn control_point_count(&self) -> usize {
        self.cvs.len() / 4
    }

    /// True when the output is in Bezier form: one span, clamped ends.
    pub fn is_single_span(&self) -> bool {
        let p = self.degree;
        self.cvs.len() / 4 == p + 1
            && self.knots.len() == 2 * p
            && self.knots[..p].iter().all(|&k| k == self.knots[0])
            && self.knots[p..].iter().all(|&k| k == self.knots[p])
    }
}

/// Why a conversion was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum SingleSpanError {
    /// Degree, knots or control points are not valid NURBS data.
    InvalidInput,
}

/// A validated curve view over the caller's openNURBS arrays.
struct Curve<'a> {
    degree: usize,
    order: usize,
    knots: &'a [f64],
    cvs: &'a [f64],
    count: usize,
}

impl<'a> Curve<'a> {
    /// Validates degree, array lengths, monotone finite knots, a positive domain and
    /// finite control points with positive weights.
    fn new(degree: usize, knots: &'a [f64], cvs: &'a [f64]) -> Option<Self> {
        if !(1..=MAX_DEGREE).contains(&degree) || !cvs.len().is_multiple_of(4) {
            return None;
        }
        let order = degree + 1;
        let count = cvs.len() / 4;
        if count < order || knots.len() != count + order - 2 {
            return None;
        }
        if knots.iter().any(|k| !k.is_finite())
            || knots.windows(2).any(|w| w[1] < w[0])
            || cvs.iter().any(|v| !v.is_finite())
            || cvs.chunks_exact(4).any(|cv| cv[3] <= 0.0)
        {
            return None;
        }
        let curve = Self {
            degree,
            order,
            knots,
            cvs,
            count,
        };
        let (t0, t1) = curve.domain();
        (t1 > t0).then_some(curve)
    }

    fn domain(&self) -> (f64, f64) {
        (self.knots[self.order - 2], self.knots[self.count - 1])
    }

    /// Number of positive-length knot spans in the domain.
    fn span_count(&self) -> usize {
        (0..=self.count - self.order)
            .filter(|&s| self.knots[s + self.order - 1] > self.knots[s + self.order - 2])
            .count()
    }

    /// True when every weight is exactly 1 (a polynomial curve).
    fn is_polynomial(&self) -> bool {
        self.cvs.chunks_exact(4).all(|cv| cv[3] == 1.0)
    }

    /// The textbook knot vector: openNURBS omits the first and last knot.
    fn full_knots(&self) -> Vec<f64> {
        let mut full = Vec::with_capacity(self.count + self.order);
        full.push(self.knots[0]);
        full.extend_from_slice(self.knots);
        full.push(self.knots[self.knots.len() - 1]);
        full
    }
}

/// How many times `u` appears in the textbook knot vector.
pub(crate) fn multiplicity(full: &[f64], u: f64) -> usize {
    full.iter().filter(|&&k| k == u).count()
}

/// Inserts `u` once (Boehm): `full` is the textbook knot vector and `cvs` the homogeneous
/// control points; both grow by one and the curve is unchanged.
pub(crate) fn insert_knot_once(p: usize, full: &mut Vec<f64>, cvs: &mut Vec<[f64; 4]>, u: f64) {
    let m = cvs.len() - 1;
    // Largest k with full[k] <= u: the insertion point after any equal knot.
    let mut k = p;
    while k < m && full[k + 1] <= u {
        k += 1;
    }
    let mut q = Vec::with_capacity(cvs.len() + 1);
    q.extend_from_slice(&cvs[..=k - p]);
    for i in k - p + 1..=k {
        let den = full[i + p] - full[i];
        let alpha = if den == 0.0 { 0.0 } else { (u - full[i]) / den };
        let (a, b) = (cvs[i], cvs[i - 1]);
        let mut h = [0.0; 4];
        for (c, hc) in h.iter_mut().enumerate() {
            *hc = alpha * a[c] + (1.0 - alpha) * b[c];
        }
        q.push(h);
    }
    q.extend_from_slice(&cvs[k..]);
    full.insert(k + 1, u);
    *cvs = q;
}

/// Splits a NURBS curve into its exact single-span Bezier pieces by knot insertion.
///
/// `cvs` holds homogeneous `x*w, y*w, z*w, w` per control point (openNURBS form). The
/// domain ends and every interior knot are inserted to multiplicity `degree`, then
/// each positive span is returned as one clamped Bezier curve of the same degree, in
/// domain order. Raising the domain ends matters for unclamped and periodic curves:
/// otherwise the first and last span's control points are de Boor points, not Bezier
/// points.
///
/// A curve with one span is returned unchanged with [`SingleSpanCurve::unchanged`] set.
pub fn convert_to_single_spans(
    degree: usize,
    knots: &[f64],
    cvs: &[f64],
) -> Result<Vec<SingleSpanCurve>, SingleSpanError> {
    let curve = Curve::new(degree, knots, cvs).ok_or(SingleSpanError::InvalidInput)?;
    let p = curve.degree;
    if curve.span_count() == 1 {
        return Ok(vec![SingleSpanCurve {
            degree: p,
            rational: !curve.is_polynomial(),
            knots: knots.to_vec(),
            cvs: cvs.to_vec(),
            unchanged: true,
        }]);
    }
    let mut full = curve.full_knots();
    let mut points: Vec<[f64; 4]> = curve
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], h[3]])
        .collect();
    let (t0, t1) = curve.domain();
    // Each distinct interior knot of the domain, up to multiplicity `degree`.
    let mut interior: Vec<f64> = full[p..=curve.count]
        .iter()
        .copied()
        .filter(|&u| t0 < u && u < t1)
        .collect();
    interior.dedup();
    for u in interior {
        while multiplicity(&full, u) < p {
            insert_knot_once(p, &mut full, &mut points, u);
        }
    }
    // Clamp the domain ends too: unclamped and periodic curves start/end at a knot of
    // multiplicity below `degree`, where the raw de Boor points of the first/last span
    // are not its Bezier control points (and outer knots would still shape the span).
    for u in [t0, t1] {
        while multiplicity(&full, u) < p {
            insert_knot_once(p, &mut full, &mut points, u);
        }
    }
    // With the domain ends and every interior knot at multiplicity `degree`, span `s`
    // is the clamped Bezier with control points `points[s..=s + p]`.
    let mut out = Vec::with_capacity(curve.span_count());
    for s in 0..=points.len() - p - 1 {
        let (a, b) = (full[s + p], full[s + p + 1]);
        if b <= a {
            continue;
        }
        let piece: Vec<f64> = points[s..=s + p].iter().flat_map(|h| *h).collect();
        let piece_knots: Vec<f64> = std::iter::repeat_n(a, p)
            .chain(std::iter::repeat_n(b, p))
            .collect();
        let validated = Curve::new(p, &piece_knots, &piece).ok_or(SingleSpanError::InvalidInput)?;
        debug_assert_eq!(validated.span_count(), 1);
        out.push(SingleSpanCurve {
            degree: p,
            rational: !validated.is_polynomial(),
            knots: piece_knots,
            cvs: piece,
            unchanged: false,
        });
    }
    if out.len() != curve.span_count() {
        return Err(SingleSpanError::InvalidInput);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use crate::nearest::Nurbs;

    fn w(p: [f64; 3]) -> [f64; 4] {
        [p[0], p[1], p[2], 1.0]
    }

    fn flat(points: &[[f64; 4]]) -> Vec<f64> {
        points.iter().flat_map(|p| *p).collect()
    }

    /// Boehm knot insertion once at `u` (openNURBS arrays in, out), independent of the
    /// module's own insertion: the textbook algorithm on the full knot vector.
    fn insert_knot(degree: usize, knots: &[f64], cvs: &[f64], u: f64) -> (Vec<f64>, Vec<f64>) {
        let p = degree;
        let count = cvs.len() / 4;
        let mut full = Vec::with_capacity(knots.len() + 2);
        full.push(knots[0]);
        full.extend_from_slice(knots);
        full.push(knots[knots.len() - 1]);
        assert_eq!(full.len(), count + p + 1);
        let mut k = p;
        while k < count - 1 && full[k + 1] <= u {
            k += 1;
        }
        let cv = |i: usize| -> [f64; 4] {
            let s = &cvs[i * 4..i * 4 + 4];
            [s[0], s[1], s[2], s[3]]
        };
        let mut q = Vec::with_capacity(count + 1);
        for i in 0..=k - p {
            q.push(cv(i));
        }
        for i in k - p + 1..=k {
            let alpha = (u - full[i]) / (full[i + p] - full[i]);
            let (a, b) = (cv(i), cv(i - 1));
            let mut h = [0.0; 4];
            for c in 0..4 {
                h[c] = alpha * a[c] + (1.0 - alpha) * b[c];
            }
            q.push(h);
        }
        for i in k + 1..=count {
            q.push(cv(i - 1));
        }
        let mut new_full = full[..=k].to_vec();
        new_full.push(u);
        new_full.extend_from_slice(&full[k + 1..]);
        (new_full[1..new_full.len() - 1].to_vec(), flat(&q))
    }

    /// The cubic Bezier with the given control points, split into four spans at
    /// 0.25, 0.5 and 0.75 by knot insertion.
    fn split_cubic(bezier: [[f64; 3]; 4]) -> (Vec<f64>, Vec<f64>) {
        let mut knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut cvs = flat(&bezier.map(w));
        for u in [0.25, 0.5, 0.75] {
            (knots, cvs) = insert_knot(3, &knots, &cvs, u);
        }
        (knots, cvs)
    }

    /// Splits a Bezier at `t`: the left and right control points.
    fn split_bezier(q: &[[f64; 3]], t: f64) -> (Vec<[f64; 3]>, Vec<[f64; 3]>) {
        let n = q.len();
        let mut work = q.to_vec();
        let mut left = vec![work[0]];
        let mut right = vec![work[n - 1]];
        for r in 1..n {
            for j in 0..n - r {
                let (a, b) = (work[j], work[j + 1]);
                for c in 0..3 {
                    work[j][c] = (1.0 - t) * a[c] + t * b[c];
                }
            }
            left.push(work[0]);
            right.push(work[n - r - 1]);
        }
        right.reverse();
        (left, right)
    }

    /// The `[t0, t1]` segment of a Bezier, as its own control points.
    fn bezier_segment(q: &[[f64; 3]], t0: f64, t1: f64) -> Vec<[f64; 3]> {
        let right = split_bezier(q, t0).1;
        split_bezier(&right, (t1 - t0) / (1.0 - t0)).0
    }

    #[test]
    fn four_span_cubic_splits_into_four_exact_bezier_segments() {
        let bezier = [
            [0.0, 0.0, 0.0],
            [1.0, 3.0, 0.0],
            [3.0, 3.0, 0.0],
            [4.0, 0.0, 0.0],
        ];
        let (knots, cvs) = split_cubic(bezier);
        assert_eq!(cvs.len() / 4, 7, "four spans of a cubic");
        let pieces = convert_to_single_spans(3, &knots, &cvs).unwrap();
        assert_eq!(pieces.len(), 4, "one piece per span");
        assert!(pieces.iter().all(|p| !p.unchanged));
        assert!(pieces.iter().all(SingleSpanCurve::is_single_span));
        // Each piece is the exact Bezier segment of the original, segment by segment.
        let source = Nurbs::new(4, &knots, &cvs, false).unwrap();
        for (i, piece) in pieces.iter().enumerate() {
            let (a, b) = (0.25 * i as f64, 0.25 * (i + 1) as f64);
            let want = bezier_segment(&bezier, a, b);
            let got: Vec<[f64; 3]> = piece
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect();
            assert_eq!(got.len(), 4, "cubic piece {i}");
            for (g, w) in got.iter().zip(&want) {
                let d = (0..3).map(|c| (g[c] - w[c]).dpowi(2)).sum::<f64>().sqrt();
                assert!(d < 1e-12, "piece {i}: {g:?} != {w:?}");
            }
            assert_eq!(piece.knots, vec![a, a, a, b, b, b]);
            // The piece evaluated locally equals the source at the same global parameter.
            let fit = Nurbs::new(4, &piece.knots, &piece.cvs, false).unwrap();
            for k in 0..=4 {
                let t = k as f64 / 4.0;
                let u = a + t * (b - a);
                let (ps, pf) = (source.point(u), fit.point(u));
                let d = (0..3).map(|c| (ps[c] - pf[c]).dpowi(2)).sum::<f64>().sqrt();
                assert!(d < 1e-12, "piece {i} at {t}: {pf:?} != {ps:?}");
            }
        }
    }

    /// Every piece of `pieces` is the source restricted to that piece's domain: at
    /// equally spaced parameters inside each piece, the two curves agree to 1e-12.
    fn assert_pieces_equal_source(
        source: &Nurbs<'_>,
        pieces: &[SingleSpanCurve],
        expected_spans: &[(f64, f64)],
    ) {
        assert_eq!(pieces.len(), expected_spans.len());
        for (i, (piece, &(a, b))) in pieces.iter().zip(expected_spans).enumerate() {
            let p = piece.degree;
            assert!(piece.is_single_span(), "piece {i} is not a clamped Bezier");
            assert_eq!(
                piece.knots,
                std::iter::repeat_n(a, p)
                    .chain(std::iter::repeat_n(b, p))
                    .collect::<Vec<_>>(),
                "piece {i} domain"
            );
            let fit = Nurbs::new(p + 1, &piece.knots, &piece.cvs, piece.rational).unwrap();
            for k in 0..=8 {
                let u = a + (b - a) * k as f64 / 8.0;
                let (ps, pf) = (source.point(u), fit.point(u));
                let d = (0..3).map(|c| (ps[c] - pf[c]).dpowi(2)).sum::<f64>().sqrt();
                assert!(d < 1e-12, "piece {i} at {u}: {pf:?} != {ps:?}");
            }
        }
    }

    #[test]
    fn unclamped_cubic_splits_exactly_at_every_span() {
        // openNURBS knots [0..7] with six control points: domain 2..5, three spans,
        // and the domain ends have multiplicity 1 (not clamped).
        let knots = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 3.0, 0.0]),
            w([3.0, -1.0, 0.0]),
            w([5.0, 4.0, 0.0]),
            w([6.0, -2.0, 0.0]),
            w([7.0, 1.0, 0.0]),
        ]);
        let source = Nurbs::new(4, &knots, &cvs, false).unwrap();
        assert_eq!(source.domain(), (2.0, 5.0));
        let pieces = convert_to_single_spans(3, &knots, &cvs).unwrap();
        assert_pieces_equal_source(&source, &pieces, &[(2.0, 3.0), (3.0, 4.0), (4.0, 5.0)]);
    }

    #[test]
    fn periodic_closed_cubic_splits_exactly_at_every_span() {
        // A closed periodic uniform cubic: eight cyclic control points on a circle,
        // wrapped by the first three at the end (eleven control points), openNURBS
        // knots 1..13, domain 3..11 -> eight spans with unclamped ends.
        let points: Vec<[f64; 3]> = (0..8)
            .map(|k| {
                let a = std::f64::consts::FRAC_PI_4 * k as f64;
                [2.0 * a.dcos(), 2.0 * a.dsin(), 0.0]
            })
            .collect();
        let wrapped: Vec<[f64; 4]> = (0..11).map(|k| w(points[k % 8])).collect();
        let knots: Vec<f64> = (1..=13).map(|k| k as f64).collect();
        let cvs = flat(&wrapped);
        let source = Nurbs::new(4, &knots, &cvs, false).unwrap();
        assert_eq!(source.domain(), (3.0, 11.0));
        let (p0, p1) = (source.point(3.0), source.point(11.0));
        let gap = (0..3).map(|c| (p0[c] - p1[c]).dpowi(2)).sum::<f64>().sqrt();
        assert!(gap < 1e-12, "the source is closed: {p0:?} != {p1:?}");
        let pieces = convert_to_single_spans(3, &knots, &cvs).unwrap();
        let expected: Vec<(f64, f64)> = (3..11).map(|k| (k as f64, k as f64 + 1.0)).collect();
        assert_pieces_equal_source(&source, &pieces, &expected);
        // The pieces form the closed loop: first piece starts where the last ends.
        let first = Nurbs::new(4, &pieces[0].knots, &pieces[0].cvs, false).unwrap();
        let last = Nurbs::new(4, &pieces[7].knots, &pieces[7].cvs, false).unwrap();
        let (s, e) = (first.point(3.0), last.point(11.0));
        let gap = (0..3).map(|c| (s[c] - e[c]).dpowi(2)).sum::<f64>().sqrt();
        assert!(gap < 1e-12, "the pieces close: {s:?} != {e:?}");
    }

    #[test]
    fn repeated_interior_knots_still_split_exactly() {
        // A cubic with a double interior knot at 1.5 (one more insertion than the plain chain).
        let knots = [0.0, 0.0, 0.0, 1.5, 1.5, 3.0, 3.0, 3.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 2.0, 0.0]),
            w([2.0, -1.0, 0.0]),
            w([3.0, 2.0, 0.0]),
            w([4.0, -2.0, 0.0]),
            w([5.0, 1.0, 0.0]),
        ]);
        let pieces = convert_to_single_spans(3, &knots, &cvs).unwrap();
        assert_eq!(pieces.len(), 2);
        let source = Nurbs::new(4, &knots, &cvs, false).unwrap();
        for piece in &pieces {
            let (a, b) = (piece.knots[0], piece.knots[3]);
            let fit = Nurbs::new(4, &piece.knots, &piece.cvs, false).unwrap();
            for k in 0..=5 {
                let u = a + (b - a) * k as f64 / 5.0;
                let (ps, pf) = (source.point(u), fit.point(u));
                let d = (0..3).map(|c| (ps[c] - pf[c]).dpowi(2)).sum::<f64>().sqrt();
                assert!(d < 1e-12, "{pf:?} != {ps:?}");
            }
        }
    }

    #[test]
    fn rational_circle_splits_into_exact_quarter_arcs() {
        // Full circle: four quarter-arc spans, each interior knot twice; the seam is
        // clamped with a repeated end control point (openNURBS omits the end knots).
        let wq = std::f64::consts::FRAC_1_SQRT_2;
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let mut cvs = Vec::new();
        for k in 0..9 {
            let angle = std::f64::consts::FRAC_PI_4 * k as f64;
            let weight = if k % 2 == 0 { 1.0 } else { wq };
            // Even points lie on the circle; odd ones are the tangent intersection.
            let radius = if k % 2 == 0 { 1.0 } else { 1.0 / wq };
            cvs.extend([
                radius * angle.dcos() * weight,
                radius * angle.dsin() * weight,
                0.0,
                weight,
            ]);
        }
        let pieces = convert_to_single_spans(2, &knots, &cvs).unwrap();
        assert_eq!(pieces.len(), 4);
        let source = Nurbs::new(3, &knots, &cvs, true).unwrap();
        for (i, piece) in pieces.iter().enumerate() {
            assert!(piece.rational);
            assert_eq!(piece.control_point_count(), 3);
            assert!(piece.is_single_span());
            let (a, b) = (piece.knots[0], piece.knots[2]);
            assert_eq!((a, b), (i as f64, i as f64 + 1.0));
            let fit = Nurbs::new(3, &piece.knots, &piece.cvs, true).unwrap();
            for k in 0..=8 {
                let u = a + (b - a) * k as f64 / 8.0;
                let (ps, pf) = (source.point(u), fit.point(u));
                let d = (0..3).map(|c| (ps[c] - pf[c]).dpowi(2)).sum::<f64>().sqrt();
                assert!(d < 1e-12, "piece {i} at {u}: {pf:?} != {ps:?}");
                let radius = (pf[0] * pf[0] + pf[1] * pf[1]).sqrt();
                assert!((radius - 1.0).abs() < 1e-12, "{pf:?} is not on the circle");
            }
        }
    }

    #[test]
    fn one_span_curve_is_unchanged_and_reported_as_such() {
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 2.0, 0.0]),
            w([2.0, 2.0, 0.0]),
            w([3.0, 0.0, 0.0]),
        ]);
        let out = convert_to_single_spans(3, &knots, &cvs).unwrap();
        assert_eq!(out.len(), 1);
        assert!(out[0].unchanged);
        assert_eq!(out[0].knots, knots);
        assert_eq!(out[0].cvs, cvs);
    }

    #[test]
    fn polyline_splits_into_its_segments() {
        let knots = [0.0, 1.0, 2.0];
        let cvs = flat(&[w([0.0, 0.0, 0.0]), w([1.0, 0.0, 0.0]), w([1.0, 2.0, 0.0])]);
        let pieces = convert_to_single_spans(1, &knots, &cvs).unwrap();
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].knots, [0.0, 1.0]);
        assert_eq!(pieces[1].knots, [1.0, 2.0]);
        assert_eq!(&pieces[0].cvs[..4], &cvs[..4]);
        assert_eq!(&pieces[0].cvs[4..], &cvs[4..8], "shared end point");
        assert_eq!(&pieces[1].cvs[..4], &cvs[4..8]);
        assert_eq!(&pieces[1].cvs[4..], &cvs[8..]);
    }

    #[test]
    fn malformed_inputs_are_refused() {
        let good_knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let good_cvs = flat(&[
            w([0.0, 0.0, 0.0]),
            w([1.0, 2.0, 0.0]),
            w([2.0, 2.0, 0.0]),
            w([3.0, 0.0, 0.0]),
        ]);
        // Degree 0.
        assert_eq!(
            convert_to_single_spans(0, &good_knots, &good_cvs),
            Err(SingleSpanError::InvalidInput)
        );
        // Decreasing knots.
        let mut bad = good_knots;
        bad[3] = -1.0;
        assert_eq!(
            convert_to_single_spans(3, &bad, &good_cvs),
            Err(SingleSpanError::InvalidInput)
        );
        // A zero weight.
        let mut bad_cvs = good_cvs.clone();
        bad_cvs[3] = 0.0;
        assert_eq!(
            convert_to_single_spans(3, &good_knots, &bad_cvs),
            Err(SingleSpanError::InvalidInput)
        );
        // Short knot vector.
        assert_eq!(
            convert_to_single_spans(3, &good_knots[..5], &good_cvs),
            Err(SingleSpanError::InvalidInput)
        );
    }
}
