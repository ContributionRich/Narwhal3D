//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The image of a NURBS curve or surface under a map of space that is not affine (`Bend`,
//! #1437), as a NURBS of its own: an approximation, since the exact image seldom is one.
//!
//! The image is interpolated at the averages of the knots (Greville) in a spline space that
//! has the breaks of the source and at least degree 3. Spans where the result is farther
//! than the tolerance from the image at the same parameters are halved until none is. The
//! distance is measured at points inside each span, which are not those interpolated.
//!
//! Where the exact image is a NURBS (`Taper`, #94), `image_of_degree` gives it.

type P3 = [f64; 3];

/// A curve (`order[1]` 1, `count[1]` 1, no knots there) or a surface: openNURBS knots,
/// homogeneous control points `(w*x, w*y, w*z, w)`, the second index the faster one.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub cvs: Vec<f64>,
}

/// An approximation and the largest distance found from what it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Mapped {
    pub net: Net,
    pub deviation: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The counts or numbers do not make a curve or surface.
    Invalid,
    /// The tolerance would take too many control points.
    TooFine,
}

/// The most control points of a result.
pub const MOST: usize = 40_000;
/// The most control points in one direction.
pub(crate) const MOST_ALONG: usize = 2_000;

/// One direction: a degree and knots with one more at either end than openNURBS has.
#[derive(Clone)]
pub(crate) struct Axis {
    pub(crate) degree: usize,
    pub(crate) knots: Vec<f64>,
}

impl Axis {
    pub(crate) fn of(net: &Net, d: usize) -> Option<Self> {
        let (order, count, k) = (net.order[d], net.count[d], &net.knots[d]);
        if order == 1 {
            // A curve has one row.
            return (d == 1 && count == 1 && k.is_empty()).then(|| Self {
                degree: 0,
                knots: vec![0.0, 1.0],
            });
        }
        let ok = order >= 2
            && count >= order
            && k.len() == order + count - 2
            && k.iter().all(|x| x.is_finite())
            && k.windows(2).all(|w| w[0] <= w[1])
            && k[order - 2] < k[count - 1];
        ok.then(|| {
            let mut knots = vec![k[0]];
            knots.extend(k);
            knots.push(k[k.len() - 1]);
            Self {
                degree: order - 1,
                knots,
            }
        })
    }

    pub(crate) fn count(&self) -> usize {
        self.knots.len() - self.degree - 1
    }

    pub(crate) fn spans(&self) -> Vec<usize> {
        (self.degree..self.count())
            .filter(|&j| self.knots[j] < self.knots[j + 1])
            .collect()
    }

    /// The span of `t` in the domain, the one before a knot only at the end.
    pub(crate) fn span(&self, t: f64) -> usize {
        let last = self.count() - 1;
        let mut j = self.knots[..=last].partition_point(|k| *k <= t);
        j = j.max(self.degree + 1) - 1;
        while self.knots[j] == self.knots[j + 1] {
            j -= 1;
        }
        j
    }

    /// The basis functions `span - degree ..= span` at `t`.
    pub(crate) fn basis(&self, span: usize, t: f64) -> Vec<f64> {
        let u = &self.knots;
        let mut c = vec![1.0];
        for d in 1..=self.degree {
            let mut next = vec![0.0; d + 1];
            for (i, b) in c.iter().enumerate() {
                let (lo, hi) = (u[span + 1 + i - d], u[span + 1 + i]);
                let s = b / (hi - lo);
                next[i] += s * (hi - t);
                next[i + 1] += s * (t - lo);
            }
            c = next;
        }
        c
    }

    /// The basis functions of `basis`, their first and their second derivatives.
    pub(crate) fn jet(&self, span: usize, t: f64) -> [Vec<f64>; 3] {
        let u = &self.knots;
        let mut c = [vec![1.0], vec![0.0], vec![0.0]];
        for d in 1..=self.degree {
            let mut next = [0; 3].map(|_| vec![0.0; d + 1]);
            for i in 0..d {
                let (lo, hi) = (u[span + 1 + i - d], u[span + 1 + i]);
                let s = c[0][i] / (hi - lo);
                next[0][i] += s * (hi - t);
                next[0][i + 1] += s * (t - lo);
                for k in 1..3 {
                    let s = d as f64 * c[k - 1][i] / (hi - lo);
                    next[k][i] -= s;
                    next[k][i + 1] += s;
                }
            }
            c = next;
        }
        c
    }

    /// Of degree `q`, clamped, with the breaks and the smoothness at them this has.
    pub(crate) fn raised(&self, q: usize) -> Self {
        if self.degree == 0 {
            return self.clone();
        }
        let p = self.degree;
        let spans = self.spans();
        let (a, b) = (self.knots[p], self.knots[self.count()]);
        let mut knots = vec![a; q + 1];
        for w in spans.windows(2) {
            let times = (w[1] - w[0] + q - p).min(q);
            knots.extend(vec![self.knots[w[1]]; times]);
        }
        knots.extend(vec![b; q + 1]);
        Self { degree: q, knots }
    }

    /// With a corner allowed at each of these places inside the domain.
    fn broken(mut self, at: &[f64]) -> Self {
        for t in at {
            let from = self.knots.partition_point(|k| k < t);
            let there = self.knots[from..].partition_point(|k| k <= t);
            let more = self.degree.saturating_sub(there);
            self.knots.splice(from..from, vec![*t; more]);
        }
        self
    }

    /// The averages of the knots, one for each control point.
    pub(crate) fn sites(&self) -> Vec<f64> {
        if self.degree == 0 {
            return vec![0.5];
        }
        let q = self.degree;
        (0..self.count())
            .map(|i| self.knots[i + 1..=i + q].iter().sum::<f64>() / q as f64)
            .map(|t| t.clamp(self.knots[0], self.knots[self.knots.len() - 1]))
            .collect()
    }

    /// Parameters inside each span, with the number of the span.
    pub(crate) fn inside(&self, each: usize) -> Vec<(usize, f64)> {
        if self.degree == 0 {
            return vec![(0, 0.5)];
        }
        let at = |j: usize, i: usize| {
            let part = (i as f64 + 0.5) / each as f64;
            self.knots[j] + part * (self.knots[j + 1] - self.knots[j])
        };
        self.spans()
            .into_iter()
            .flat_map(|j| (0..each).map(move |i| (j, at(j, i))))
            .collect()
    }

    /// Control points that take the lines of `values`, one for each site, at the sites. The
    /// matrix has positive minors, so its banded elimination needs no exchange of rows.
    pub(crate) fn through<const N: usize>(
        &self,
        mut values: Vec<Vec<[f64; N]>>,
    ) -> Option<Vec<Vec<[f64; N]>>> {
        let (n, q) = (self.count(), self.degree);
        let wide = 2 * q + 1;
        // Row i holds columns i - q ..= i + q.
        let mut m = vec![0.0; n * wide];
        for (i, t) in self.sites().into_iter().enumerate() {
            let span = self.span(t);
            for (k, b) in self.basis(span, t).into_iter().enumerate() {
                let column = span - q + k;
                if b != 0.0 {
                    *m.get_mut(i * wide + (column + q).checked_sub(i)?)? = b;
                }
            }
        }
        for i in 0..n {
            let pivot = m[i * wide + q];
            if pivot.is_nan() || pivot <= 0.0 {
                return None;
            }
            for r in i + 1..n.min(i + q + 1) {
                let f = m[r * wide + q + i - r] / pivot;
                if f == 0.0 {
                    continue;
                }
                for c in i..n.min(i + q + 1) {
                    m[r * wide + q + c - r] -= f * m[i * wide + q + c - i];
                }
                let (above, below) = values.split_at_mut(r);
                for (x, y) in below[0].iter_mut().zip(&above[i]) {
                    (0..N).for_each(|k| x[k] -= f * y[k]);
                }
            }
        }
        for i in (0..n).rev() {
            let (above, below) = values.split_at_mut(i + 1);
            let row = &mut above[i];
            for c in i + 1..n.min(i + q + 1) {
                let f = m[i * wide + q + c - i];
                for (x, y) in row.iter_mut().zip(&below[c - i - 1]) {
                    (0..N).for_each(|k| x[k] -= f * y[k]);
                }
            }
            for x in row {
                *x = x.map(|v| v / m[i * wide + q]);
            }
        }
        Some(values)
    }

    /// Halves spans until the lines are met within the tolerance inside each span.
    fn refined(mut self, line: impl Fn(f64) -> Vec<P3>, tolerance: f64) -> Result<Self, Refusal> {
        if self.degree == 0 {
            return Ok(self);
        }
        loop {
            let c = self
                .through(self.sites().into_iter().map(&line).collect())
                .ok_or(Refusal::Invalid)?;
            let mut bad: Vec<usize> = Vec::new();
            for (span, t) in self.inside(6) {
                if bad.last() == Some(&span) {
                    continue;
                }
                let b = self.basis(span, t);
                let far = line(t).iter().enumerate().any(|(l, want)| {
                    let on = &c[span - self.degree..=span];
                    let is: P3 =
                        std::array::from_fn(|k| b.iter().zip(on).map(|(b, r)| b * r[l][k]).sum());
                    let away = apart(is, *want);
                    away.is_nan() || away > tolerance
                });
                if far {
                    bad.push(span);
                }
            }
            if bad.is_empty() {
                return Ok(self);
            }
            for j in bad.into_iter().rev() {
                let middle = 0.5 * (self.knots[j] + self.knots[j + 1]);
                if middle <= self.knots[j] || middle >= self.knots[j + 1] {
                    return Err(Refusal::TooFine);
                }
                self.knots.insert(j + 1, middle);
            }
            if self.count() > MOST_ALONG {
                return Err(Refusal::TooFine);
            }
        }
    }
}

/// Where a curve of numbers over weights takes the value `at`, to the last digits: the
/// parameters inside the domain where it goes through that value, and some where it only
/// touches it. `coefficients` are pairs `(w * x, w)`.
fn crossings(axis: &Axis, coefficients: &[[f64; 2]], at: f64, small: f64) -> Vec<f64> {
    let (p, u) = (axis.degree, &axis.knots);
    let (first, last) = (u[p], u[axis.count()]);
    let near = 1e-10 * (last - first);
    let c: Vec<f64> = coefficients.iter().map(|[x, w]| x - at * w).collect();
    let mut found: Vec<f64> = Vec::new();
    for j in axis.spans() {
        // The control point of [a, b] with `k` of its arguments at b.
        let control = |a: f64, b: f64, k: usize| {
            let mut d: Vec<f64> = c[j - p..=j].to_vec();
            for r in 1..=p {
                let t = if r <= k { b } else { a };
                for i in (r..=p).rev() {
                    let (lo, hi) = (u[j - p + i], u[j + 1 + i - r]);
                    let s = (t - lo) / (hi - lo);
                    d[i] = (1.0 - s) * d[i - 1] + s * d[i];
                }
            }
            d[p]
        };
        let mut parts = vec![(u[j], u[j + 1])];
        while let Some((a, b)) = parts.pop() {
            let on: Vec<f64> = (0..=p).map(|k| control(a, b, k)).collect();
            if on.iter().all(|x| *x >= -small) || on.iter().all(|x| *x <= small) {
                continue;
            }
            // What is no distance apart at both ends of a part was found where it was cut.
            let middle = 0.5 * (a + b);
            if control(a, middle, p).abs() <= small {
                found.push(middle);
            } else if b - a <= near {
                // So short a part is straight.
                let part = on[0] / (on[0] - on[p]);
                let part = Some(part).filter(|x| (0.0..=1.0).contains(x));
                found.push(a + (b - a) * part.unwrap_or(0.5));
                continue;
            }
            if b - a > near {
                parts.extend([(a, middle), (middle, b)]);
            }
        }
        if control(u[j], u[j + 1], 0).abs() <= small {
            found.push(u[j]);
        }
    }
    // A place at a knot is that knot, and one place is found once.
    for t in &mut found {
        if let Some(k) = u.iter().find(|k| (**k - *t).abs() <= near) {
            *t = *k;
        }
    }
    found.sort_by(f64::total_cmp);
    found.dedup_by(|a, b| *a - *b <= near);
    found.retain(|t| *t > first && *t < last);
    found
}

/// The parameters of each direction where a net goes through the planes `normal . p = at`,
/// or `None` where those are no lines of constant parameter. `small` is no distance.
pub fn plane_breaks(net: &Net, normal: P3, at: &[f64], small: f64) -> Option<[Vec<f64>; 2]> {
    let shape = Shape::new(net)?;
    let [m, n] = net.count;
    let h = |i: usize, j: usize| -> [f64; 2] {
        let h = &net.cvs[4 * (i * n + j)..];
        let x = normal[0] * h[0] + normal[1] * h[1] + normal[2] * h[2];
        [x, h[3]]
    };
    let mut out = [Vec::new(), Vec::new()];
    let along = |d: usize, k: usize, l: usize| if d == 0 { h(k, l) } else { h(l, k) };
    let sizes = [(m, n), (n, m)];
    let same = |d: usize| {
        let (long, across) = sizes[d];
        (0..long).all(|k| {
            (0..across).all(|l| {
                let ([x, w], [y, v]) = (along(d, k, 0), along(d, k, l));
                // The weights are a product of one for each direction.
                let share = v * along(d, 0, 0)[1] - w * along(d, 0, l)[1];
                (x / w - y / v).abs() <= small && share.abs() <= 1e-12 * v * along(d, 0, 0)[1]
            })
        })
    };
    let d = (0..2).find(|d| shape.axes[*d].degree > 0 && same(*d))?;
    let c: Vec<[f64; 2]> = (0..sizes[d].0).map(|k| along(d, k, 0)).collect();
    for a in at {
        out[d].extend(crossings(&shape.axes[d], &c, *a, small));
    }
    out[d].sort_by(f64::total_cmp);
    out[d].dedup();
    Some(out)
}

pub(crate) fn apart(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// A net that can be evaluated.
pub(crate) struct Shape<'a> {
    pub(crate) axes: [Axis; 2],
    cvs: &'a [f64],
}

impl<'a> Shape<'a> {
    pub(crate) fn new(net: &'a Net) -> Option<Self> {
        let ok = net.count[0].checked_mul(net.count[1])?.checked_mul(4)? == net.cvs.len()
            && net
                .cvs
                .chunks_exact(4)
                .all(|h| h[3] > 0.0 && h.iter().all(|x| x.is_finite()));
        ok.then_some(())?;
        Some(Self {
            axes: [Axis::of(net, 0)?, Axis::of(net, 1)?],
            cvs: &net.cvs,
        })
    }

    pub(crate) fn point(&self, at: [f64; 2]) -> P3 {
        let h = self.homogeneous(at);
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    /// The domain of each direction.
    pub(crate) fn domain(&self) -> [[f64; 2]; 2] {
        self.axes
            .each_ref()
            .map(|a| [a.knots[a.degree], a.knots[a.count()]])
    }

    /// The knots of each direction where one span ends and the next begins, and the ends.
    pub(crate) fn breaks(&self) -> [Vec<f64>; 2] {
        self.axes.each_ref().map(|a| {
            let mut at: Vec<f64> = a.spans().into_iter().map(|j| a.knots[j]).collect();
            at.push(a.knots[a.count()]);
            at
        })
    }

    /// The averages of the knots of each direction, one for each control point.
    pub(crate) fn sites(&self) -> [Vec<f64>; 2] {
        self.axes.each_ref().map(Axis::sites)
    }

    /// The point and its derivatives by u, v, uu, uv and vv.
    pub(crate) fn jet(&self, at: [f64; 2]) -> [P3; 6] {
        let [u, v] = &self.axes;
        let (i, j) = (u.span(at[0]), v.span(at[1]));
        let (bu, bv) = (u.jet(i, at[0]), v.jet(j, at[1]));
        let h = [(0, 0), (1, 0), (0, 1), (2, 0), (1, 1), (0, 2)].map(|(du, dv)| {
            let mut h = [0.0; 4];
            for (a, x) in bu[du].iter().enumerate() {
                for (b, y) in bv[dv].iter().enumerate() {
                    let k = 4 * ((i - u.degree + a) * v.count() + j - v.degree + b);
                    (0..4).for_each(|c| h[c] += x * y * self.cvs[k + c]);
                }
            }
            h
        });
        // The derivatives of h / w.
        let w = h[0][3];
        let p: P3 = std::array::from_fn(|c| h[0][c] / w);
        let one = |k: usize| -> P3 { std::array::from_fn(|c| (h[k][c] - h[k][3] * p[c]) / w) };
        let (pu, pv) = (one(1), one(2));
        let two = |k: usize, (a, wa): (P3, f64), (b, wb): (P3, f64)| -> P3 {
            std::array::from_fn(|c| (h[k][c] - wa * b[c] - wb * a[c] - h[k][3] * p[c]) / w)
        };
        let (a, b) = ((pu, h[1][3]), (pv, h[2][3]));
        [p, pu, pv, two(3, a, a), two(4, a, b), two(5, b, b)]
    }

    pub(crate) fn homogeneous(&self, at: [f64; 2]) -> [f64; 4] {
        let [u, v] = &self.axes;
        let (i, j) = (u.span(at[0]), v.span(at[1]));
        let (bu, bv) = (u.basis(i, at[0]), v.basis(j, at[1]));
        let mut h = [0.0; 4];
        for (a, x) in bu.iter().enumerate() {
            for (b, y) in bv.iter().enumerate() {
                let k = 4 * ((i - u.degree + a) * v.count() + j - v.degree + b);
                (0..4).for_each(|c| h[c] += x * y * self.cvs[k + c]);
            }
        }
        h
    }
}

/// The control points, the second index the faster one, that take the values at the sites.
fn tensor<const N: usize>(
    u: &Axis,
    v: &Axis,
    image: impl Fn(f64, f64) -> [f64; N],
) -> Option<Vec<[f64; N]>> {
    let (su, sv) = (u.sites(), v.sites());
    let rows = su
        .iter()
        .map(|a| sv.iter().map(|b| image(*a, *b)).collect())
        .collect();
    let rows = u.through(rows)?;
    let columns = (0..sv.len())
        .map(|j| rows.iter().map(|r| r[j]).collect())
        .collect();
    let columns = v.through(columns)?;
    let net = (0..su.len()).flat_map(|i| columns.iter().map(move |c| c[i]));
    Some(net.collect())
}

/// The net of control points over two directions.
fn net_over(u: &Axis, v: &Axis, cvs: Vec<f64>) -> Net {
    let inner = |a: &Axis| match a.degree {
        0 => Vec::new(),
        _ => a.knots[1..a.knots.len() - 1].to_vec(),
    };
    Net {
        order: [u.degree + 1, v.degree + 1],
        count: [u.count(), v.count()],
        knots: [inner(u), inner(v)],
        cvs,
    }
}

/// The largest distance between `made` and the image at the same parameters, at points
/// inside the spans of `made`.
fn deviation(made: &Net, image: &impl Fn([f64; 2]) -> P3) -> Option<f64> {
    let to = Shape::new(made)?;
    let mut most = 0.0f64;
    for (_, u) in to.axes[0].inside(7) {
        for (_, v) in to.axes[1].inside(7) {
            let d = apart(image([u, v]), to.point([u, v]));
            if d.is_nan() {
                return None;
            }
            most = most.max(d);
        }
    }
    Some(most)
}

/// The point of a net at a parameter of each direction.
pub fn point(net: &Net, at: [f64; 2]) -> Option<P3> {
    Some(Shape::new(net)?.point(at))
}

/// The control points moved by the map: degree, knots, weights and number stay. How far
/// that is from the image depends on how dense they are.
pub fn move_points(net: &Net, map: impl Fn(P3) -> P3) -> Result<Mapped, Refusal> {
    let from = Shape::new(net).ok_or(Refusal::Invalid)?;
    let to: Vec<P3> = net
        .cvs
        .chunks_exact(4)
        .map(|h| map([h[0] / h[3], h[1] / h[3], h[2] / h[3]]))
        .collect();
    with_points(net, &to, |at| map(from.point(at)))
}

/// The net with its control points at these places, and how far it is from the image that
/// is given at each parameter.
pub(crate) fn with_points(
    net: &Net,
    to: &[P3],
    image: impl Fn([f64; 2]) -> P3,
) -> Result<Mapped, Refusal> {
    let mut made = net.clone();
    for (h, q) in made.cvs.chunks_exact_mut(4).zip(to) {
        (0..3).for_each(|c| h[c] = q[c] * h[3]);
    }
    let deviation = deviation(&made, &image).ok_or(Refusal::Invalid)?;
    Ok(Mapped {
        net: made,
        deviation,
    })
}

/// The image under a map of homogeneous points that is a polynomial of degree `times` in
/// them, but for corners at the `breaks` of each direction: the exact image, of `times` the
/// degree. The deviation is what the rounding of the numbers leaves.
pub fn image_of_degree(
    net: &Net,
    times: usize,
    breaks: &[Vec<f64>; 2],
    map: impl Fn([f64; 4]) -> [f64; 4],
) -> Result<Mapped, Refusal> {
    let from = Shape::new(net).ok_or(Refusal::Invalid)?;
    let [u, v] = [0, 1].map(|d| {
        let a = &from.axes[d];
        a.raised(times * a.degree).broken(&breaks[d])
    });
    let count = [u.count(), v.count()];
    if count[0].max(count[1]) > MOST_ALONG || count[0] * count[1] > MOST {
        return Err(Refusal::TooFine);
    }
    let made = tensor(&u, &v, |s, t| map(from.homogeneous([s, t]))).ok_or(Refusal::Invalid)?;
    let made = net_over(&u, &v, made.concat());
    let place = |p: P3| {
        let h = map([p[0], p[1], p[2], 1.0]);
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    let deviation = deviation(&made, &|at| place(from.point(at))).ok_or(Refusal::Invalid)?;
    Ok(Mapped {
        net: made,
        deviation,
    })
}

/// The image within the tolerance, without weights.
pub fn fit(net: &Net, map: impl Fn(P3) -> P3, tolerance: f64) -> Result<Mapped, Refusal> {
    let from = Shape::new(net).ok_or(Refusal::Invalid)?;
    fit_image(net, |at| map(from.point(at)), tolerance)
}

/// `fit` for an image that is given at each parameter of the net.
pub(crate) fn fit_image(
    net: &Net,
    at: impl Fn([f64; 2]) -> P3,
    tolerance: f64,
) -> Result<Mapped, Refusal> {
    let from = Shape::new(net).ok_or(Refusal::Invalid)?;
    if !(tolerance > 0.0 && tolerance.is_finite()) {
        return Err(Refusal::Invalid);
    }
    let image = |u: f64, v: f64| at([u, v]);
    let mut part = 0.5;
    for _ in 0..5 {
        // Each direction along lines of the other, then both.
        let [u, v] = [0, 1].map(|d| from.axes[d].raised(from.axes[d].degree.max(3)));
        let across: Vec<f64> = v.inside(4).into_iter().map(|x| x.1).collect();
        let along: Vec<f64> = u.inside(4).into_iter().map(|x| x.1).collect();
        let u = u.refined(
            |t| across.iter().map(|s| image(t, *s)).collect(),
            part * tolerance,
        )?;
        let v = v.refined(
            |t| along.iter().map(|s| image(*s, t)).collect(),
            part * tolerance,
        )?;
        let count = [u.count(), v.count()];
        if count[0] * count[1] > MOST {
            return Err(Refusal::TooFine);
        }
        let cvs = tensor(&u, &v, image).ok_or(Refusal::Invalid)?;
        let cvs = cvs
            .into_iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect();
        let made = net_over(&u, &v, cvs);
        let deviation = deviation(&made, &at).ok_or(Refusal::Invalid)?;
        if deviation <= tolerance {
            return Ok(Mapped {
                net: made,
                deviation,
            });
        }
        part *= 0.25;
    }
    Err(Refusal::TooFine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(order: usize, knots: &[f64], points: &[[f64; 4]]) -> Net {
        Net {
            order: [order, 1],
            count: [points.len(), 1],
            knots: [knots.to_vec(), Vec::new()],
            cvs: points
                .iter()
                .flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
                .collect(),
        }
    }

    /// `(x, y, z)` to `(x, y + x^2 / 10, z + x y / 10)`: polynomial, so a spline of enough
    /// degree is the image itself.
    fn warp(p: P3) -> P3 {
        [p[0], p[1] + 0.1 * p[0] * p[0], p[2] + 0.1 * p[0] * p[1]]
    }

    /// Not polynomial.
    fn wave(p: P3) -> P3 {
        let r = (1.0 + p[0] * p[0] + p[1] * p[1]).sqrt();
        [p[0] / r, p[1] + r, p[2] * r]
    }

    fn worst(net: &Net, made: &Net, map: impl Fn(P3) -> P3) -> f64 {
        let (a, b) = (Shape::new(net).unwrap(), Shape::new(made).unwrap());
        let range = |s: &Axis| (s.knots[s.degree], s.knots[s.count()]);
        let (u, v) = (range(&a.axes[0]), range(&a.axes[1]));
        let mut most = 0.0f64;
        for i in 0..=200 {
            for j in 0..=20 {
                let at = [
                    u.0 + (u.1 - u.0) * f64::from(i) / 200.0,
                    v.0 + (v.1 - v.0) * f64::from(j) / 20.0,
                ];
                most = most.max(apart(map(a.point(at)), b.point(at)));
            }
        }
        most
    }

    #[test]
    fn what_a_cubic_can_be_is_met_without_refining() {
        let line = curve(2, &[0., 1.], &[[0., 0., 0., 1.], [4., 2., 1., 1.]]);
        let f = fit(&line, warp, 1e-9).unwrap();
        assert_eq!((f.net.order, f.net.count), ([4, 1], [4, 1]));
        assert_eq!(f.net.knots, [vec![0., 0., 0., 1., 1., 1.], vec![]]);
        assert!(f.deviation < 1e-13 && worst(&line, &f.net, warp) < 1e-13);
    }

    /// Kinks of a polyline stay kinks, at their knots.
    #[test]
    fn a_polyline_keeps_its_corners() {
        let p = [
            [0., 0., 0., 1.],
            [2., 0., 0., 1.],
            [2., 3., 1., 1.],
            [5., 3., 1., 1.],
        ];
        let net = curve(2, &[0., 1., 3., 4.], &p);
        for tolerance in [1e-2, 1e-6] {
            let f = fit(&net, wave, tolerance).unwrap();
            assert!(f.deviation <= tolerance && worst(&net, &f.net, wave) <= tolerance);
            for knot in [1., 3.] {
                assert_eq!(f.net.knots[0].iter().filter(|k| **k == knot).count(), 3);
            }
            let made = Shape::new(&f.net).unwrap();
            for (t, q) in [0., 1., 3., 4.].iter().zip(p) {
                let far = apart(made.point([*t, 0.0]), wave([q[0], q[1], q[2]]));
                assert!(far < 1e-12, "{far}");
            }
        }
    }

    #[test]
    fn weights_unclamped_ends_and_higher_degrees() {
        let h = 0.5f64.sqrt();
        let arc = curve(
            3,
            &[0., 0., 1., 1.],
            &[[3., 0., 1., 1.], [3., 3., 1., h], [0., 3., 1., 1.]],
        );
        let ring: Vec<[f64; 4]> = (0..7)
            .map(|i| [[2., 0.], [0., 2.], [-2., 0.], [0., -2.]][i % 4])
            .map(|p| [p[0], p[1], 0., 1.])
            .collect();
        let ring = curve(4, &(0..9).map(f64::from).collect::<Vec<_>>(), &ring);
        let six = curve(
            6,
            &[0., 0., 0., 0., 0., 1., 2., 2., 2., 2., 2.],
            &[
                [0.; 3],
                [1., 2., 0.],
                [2., 0., 1.],
                [3., 1., 0.],
                [4., 0., 2.],
                [5., 5., 0.],
                [6., 0., 0.],
            ]
            .map(|p| [p[0], p[1], p[2], 1.]),
        );
        for (net, order) in [(&arc, 4), (&ring, 4), (&six, 6)] {
            let f = fit(net, wave, 1e-4).unwrap();
            assert_eq!(f.net.order, [order, 1]);
            assert!(f.deviation <= 1e-4 && worst(net, &f.net, wave) <= 1.1e-4);
            // Not finer than it has to be.
            assert!(f.net.count[0] < 60, "{:?}", f.net.count);
        }
        // Closed stays closed.
        let made = fit(&ring, wave, 1e-4).unwrap().net.cvs;
        let ends = |k: usize| [made[k], made[k + 1], made[k + 2]];
        assert!(apart(ends(0), ends(made.len() - 4)) < 1e-12);
    }

    fn patch() -> Net {
        let cvs = (0..12)
            .flat_map(|k| {
                let (i, j) = ((k / 3) as f64, (k % 3) as f64);
                let w = if k == 4 { 2.0 } else { 1.0 };
                [i * w, 2.0 * j * w, 0.3 * i * j * w, w]
            })
            .collect();
        Net {
            order: [3, 2],
            count: [4, 3],
            knots: [vec![0., 0., 1., 2., 2.], vec![0., 1., 5.]],
            cvs,
        }
    }

    #[test]
    fn surfaces_in_both_directions() {
        let net = patch();
        for tolerance in [1e-2, 1e-4] {
            let f = fit(&net, wave, tolerance).unwrap();
            assert_eq!(f.net.order, [4, 4]);
            let far = worst(&net, &f.net, wave);
            assert!(f.deviation <= tolerance && far <= 1.1 * tolerance, "{far}");
            // The kink across the second direction.
            assert_eq!(f.net.knots[1].iter().filter(|k| **k == 1.0).count(), 3);
        }
    }

    #[test]
    fn moved_points_keep_the_structure_and_say_how_far_off_they_are() {
        for net in [
            patch(),
            curve(2, &[0., 1.], &[[0., 0., 0., 1.], [4., 2., 1., 1.]]),
        ] {
            let m = move_points(&net, warp).unwrap();
            assert_eq!((m.net.order, m.net.count), (net.order, net.count));
            assert_eq!(m.net.knots, net.knots);
            for (h, was) in m.net.cvs.chunks(4).zip(net.cvs.chunks(4)) {
                assert_eq!(h[3], was[3]);
                let q = warp([was[0] / was[3], was[1] / was[3], was[2] / was[3]]);
                assert!(apart([h[0] / h[3], h[1] / h[3], h[2] / h[3]], q) < 1e-12);
            }
            let far = worst(&net, &m.net, warp);
            assert!(
                m.deviation > 0.9 * far && m.deviation <= far + 1e-9,
                "{far} {m:?}"
            );
        }
    }

    /// A quarter circle with weights comes back without them, on the same circle.
    #[test]
    fn the_weights_of_the_source_count() {
        let s = 0.5f64.sqrt();
        let arc = curve(
            3,
            &[0., 0., 1., 1.],
            &[[1., 0., 0., 1.], [1., 1., 0., s], [0., 1., 0., 1.]],
        );
        let made = fit(&arc, |p| p, 1e-4).unwrap().net;
        assert!(made.cvs.chunks(4).all(|h| h[3] == 1.0));
        let shape = Shape::new(&made).unwrap();
        for i in 0..=100 {
            let p = shape.point([f64::from(i) / 100.0, 0.5]);
            assert!((apart(p, [0.0; 3]) - 1.0).abs() <= 1e-4, "{p:?}");
        }
    }

    /// A spike that only the last check meets is not passed over.
    #[test]
    fn a_result_outside_the_tolerance_is_not_given() {
        let line = curve(2, &[0., 1.], &[[0., 0., 0., 1.], [1., 0., 0., 1.]]);
        let spike = |p: P3| match (p[0] - 0.5).abs() < 1e-3 {
            true => [p[0], 1.0, 0.0],
            false => p,
        };
        assert_eq!(fit(&line, spike, 0.1), Err(Refusal::TooFine));
    }

    #[test]
    fn what_is_no_net_or_too_fine_is_refused() {
        let good = patch();
        assert_eq!(fit(&good, wave, 1e-15), Err(Refusal::TooFine));
        for t in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(fit(&good, wave, t), Err(Refusal::Invalid));
        }
        assert_eq!(fit(&good, |_| [f64::NAN; 3], 0.1), Err(Refusal::TooFine));
        let bad = |change: fn(&mut Net)| {
            let mut n = patch();
            change(&mut n);
            assert_eq!(fit(&n, wave, 0.1), Err(Refusal::Invalid));
            assert_eq!(move_points(&n, wave), Err(Refusal::Invalid));
        };
        bad(|n| n.cvs[7] = 0.0);
        bad(|n| (4..8).for_each(|k| n.cvs[k] *= -1.0));
        bad(|n| n.cvs[6] = f64::NAN);
        bad(|n| n.cvs.truncate(44));
        bad(|n| n.count = [3, 4]);
        bad(|n| n.knots[0][2] = 3.0);
        bad(|n| n.knots[0][2] = f64::NAN);
        bad(|n| n.knots[0] = vec![1.0; 5]);
        bad(|n| n.order = [1, 2]);
        bad(|n| n.order = [6, 2]);
    }

    /// The product of two coordinates has twice the degree: exact, with weights, on a curve
    /// and a surface, and with a corner where the map has one.
    #[test]
    fn images_of_twice_the_degree_are_exact() {
        let h = 0.5f64.sqrt();
        let arc = curve(
            3,
            &[0., 0., 1., 1.],
            &[[2., 0., 0., 1.], [2., 2., 1., h], [0., 2., 0., 1.]],
        );
        let twice = |h: [f64; 4]| {
            [
                h[0] * h[3],
                h[1] * h[3] + h[0] * h[1],
                h[2] * h[3],
                h[3] * h[3],
            ]
        };
        let place = |p: P3| [p[0], p[1] + p[0] * p[1], p[2]];
        let none = [Vec::new(), Vec::new()];
        let m = image_of_degree(&arc, 2, &none, twice).unwrap();
        assert_eq!((m.net.order, m.net.count), ([5, 1], [5, 1]));
        assert!(m.deviation < 1e-13 && worst(&arc, &m.net, place) < 1e-13);
        // A corner at x = 1.
        let bent = |h: [f64; 4]| {
            [
                h[0] * h[3],
                h[1] * h[3],
                h[2] * h[3] + h[1] * (h[0] - h[3]).max(0.0),
                h[3] * h[3],
            ]
        };
        let place = |p: P3| [p[0], p[1], p[2] + p[1] * (p[0] - 1.0).max(0.0)];
        let at = plane_breaks(&arc, [1., 0., 0.], &[1.0], 1e-12).unwrap();
        assert_eq!((at[0].len(), at[1].len()), (1, 0));
        let m = image_of_degree(&arc, 2, &at, bent).unwrap();
        assert_eq!(m.net.count, [9, 1]);
        assert!(worst(&arc, &m.net, place) < 1e-13);
        assert!(
            worst(
                &arc,
                &image_of_degree(&arc, 2, &none, bent).unwrap().net,
                place
            ) > 1e-3
        );
    }

    #[test]
    fn planes_are_crossed_at_these_parameters() {
        let x = [1., 0., 0.];
        // x: 0 to 4 and back to 2, with a knot at 4.
        let line = curve(
            2,
            &[0., 1., 3.],
            &[[0., 0., 0., 1.], [4., 1., 0., 1.], [2., 0., 0., 1.]],
        );
        let at = |v: f64| plane_breaks(&line, x, &[v], 1e-12).unwrap()[0].clone();
        let near = |a: Vec<f64>, b: &[f64]| {
            assert!(
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-12),
                "{a:?}"
            );
        };
        near(at(1.0), &[0.25]);
        near(at(3.0), &[0.75, 2.0]);
        near(at(4.0), &[1.0]);
        // The end of the curve is no place inside it, and what is beside it is not met.
        near(at(2.0), &[0.5]);
        near(at(5.0), &[]);
        // Where a curve only touches the plane, a place does no harm.
        let bow = curve(
            3,
            &[0., 0., 1., 1.],
            &[[0., 0., 0., 1.], [2., 1., 0., 1.], [0., 2., 0., 1.]],
        );
        let of = |v: f64| plane_breaks(&bow, x, &[v], 1e-12).unwrap()[0].clone();
        near(of(1.0), &[0.5]);
        near(of(1.001), &[]);
        near(of(0.75), &[0.25, 0.75]);
        // A surface: only where the plane meets it in a line of its own.
        let net = |far: f64| Net {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: vec![
                0., 0., 0., 1., 4., 0., 0., 1., 0., 3., 0., 1., far, 3., 0., 1.,
            ],
        };
        let both = plane_breaks(&net(4.0), x, &[1.0, 3.0], 1e-12).unwrap();
        assert!(both[0].is_empty());
        near(both[1].clone(), &[0.25, 0.75]);
        assert!(plane_breaks(&net(5.0), x, &[1.0], 1e-12).is_none());
    }
}
