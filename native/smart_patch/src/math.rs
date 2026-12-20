//! Small deterministic geometry and linear-algebra primitives.
//!
//! `patch_core` deliberately carries its own tiny dense helpers.  The hot
//! solve is a banded Cholesky with a dense Schur complement; the dense code
//! here is only used for small collocation/row systems (a few dozen rows), so
//! pulling in a general dense linear-algebra stack would add build weight
//! without improving the solve path.

use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// A point or vector in three dimensions (millimetres by convention).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub const fn zero() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }

    #[inline]
    pub const fn splat(v: f64) -> Self {
        Self::new(v, v, v)
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    #[inline]
    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    #[inline]
    pub fn norm_sq(self) -> f64 {
        self.dot(self)
    }

    #[inline]
    pub fn norm(self) -> f64 {
        self.norm_sq().sqrt()
    }

    /// Unit vector, or `None` for the zero / non-finite vector.
    #[inline]
    pub fn normalized(self) -> Option<Self> {
        let n = self.norm();
        if n > 1e-300 && n.is_finite() {
            Some(self / n)
        } else {
            None
        }
    }

    #[inline]
    pub fn distance(self, o: Self) -> f64 {
        (self - o).norm()
    }

    #[inline]
    pub fn lerp(self, o: Self, t: f64) -> Self {
        self * (1.0 - t) + o * t
    }

    #[inline]
    pub fn abs_max(self) -> f64 {
        self.x.abs().max(self.y.abs()).max(self.z.abs())
    }

    #[inline]
    pub fn component(self, axis: usize) -> f64 {
        match axis {
            0 => self.x,
            1 => self.y,
            _ => self.z,
        }
    }

    #[inline]
    pub fn with_component(self, axis: usize, v: f64) -> Self {
        match axis {
            0 => Self::new(v, self.y, self.z),
            1 => Self::new(self.x, v, self.z),
            _ => Self::new(self.x, self.y, v),
        }
    }

    /// Remove the component of `self` along `unit_dir` (which must be unit).
    #[inline]
    pub fn reject_from(self, unit_dir: Self) -> Self {
        self - unit_dir * self.dot(unit_dir)
    }

    #[inline]
    pub fn min(self, o: Self) -> Self {
        Self::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }

    #[inline]
    pub fn max(self, o: Self) -> Self {
        Self::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
}

impl Add for Vec3 {
    type Output = Self;
    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl AddAssign for Vec3 {
    #[inline]
    fn add_assign(&mut self, o: Self) {
        *self = *self + o;
    }
}
impl Sub for Vec3 {
    type Output = Self;
    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl SubAssign for Vec3 {
    #[inline]
    fn sub_assign(&mut self, o: Self) {
        *self = *self - o;
    }
}
impl Mul<f64> for Vec3 {
    type Output = Self;
    #[inline]
    fn mul(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
}
impl Mul<Vec3> for f64 {
    type Output = Vec3;
    #[inline]
    fn mul(self, v: Vec3) -> Vec3 {
        v * self
    }
}
impl Div<f64> for Vec3 {
    type Output = Self;
    #[inline]
    fn div(self, s: f64) -> Self {
        Self::new(self.x / s, self.y / s, self.z / s)
    }
}
impl Neg for Vec3 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

/// Angle between two vectors in degrees, clamped and NaN-safe.
pub fn angle_deg(a: Vec3, b: Vec3) -> f64 {
    let (Some(ua), Some(ub)) = (a.normalized(), b.normalized()) else {
        return 0.0;
    };
    safe_acos(ua.dot(ub).clamp(-1.0, 1.0)).to_degrees()
}

pub fn safe_acos(x: f64) -> f64 {
    if x.is_nan() {
        std::f64::consts::FRAC_PI_2
    } else {
        x.clamp(-1.0, 1.0).acos()
    }
}

/// Axis-aligned bounding box.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BBox {
    pub min: Vec3,
    pub max: Vec3,
}

impl BBox {
    pub fn empty() -> Self {
        Self {
            min: Vec3::splat(f64::INFINITY),
            max: Vec3::splat(f64::NEG_INFINITY),
        }
    }

    pub fn from_points(points: impl IntoIterator<Item = Vec3>) -> Self {
        let mut b = Self::empty();
        for p in points {
            b.expand(p);
        }
        b
    }

    pub fn expand(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    pub fn is_empty(&self) -> bool {
        !(self.min.x <= self.max.x && self.min.y <= self.max.y && self.min.z <= self.max.z)
    }

    pub fn center(&self) -> Vec3 {
        if self.is_empty() {
            Vec3::zero()
        } else {
            (self.min + self.max) * 0.5
        }
    }

    pub fn diagonal(&self) -> f64 {
        if self.is_empty() {
            0.0
        } else {
            (self.max - self.min).norm()
        }
    }

    pub fn is_finite(&self) -> bool {
        self.min.is_finite() && self.max.is_finite()
    }
}

/// Number of ways to choose `k` from `n` (exact for small n).
pub fn binomial(n: usize, k: usize) -> f64 {
    if k > n {
        return 0.0;
    }
    let k = k.min(n - k);
    let mut r = 1.0;
    for i in 0..k {
        r = r * (n - i) as f64 / (i + 1) as f64;
    }
    r
}

/// Gauss-Legendre nodes/weights on [-1, 1] for n = 1..=8.
pub fn gauss_legendre(n: usize) -> Vec<(f64, f64)> {
    const P8: [f64; 4] = [
        0.1834346424956498,
        0.5255324099163290,
        0.7966664774136267,
        0.9602898564975363,
    ];
    const W8: [f64; 4] = [
        0.3626837833783620,
        0.3137066458778873,
        0.2223810344533745,
        0.1012285362903763,
    ];
    const P6: [f64; 3] = [0.2386191860831969, 0.6612093864662645, 0.9324695142031521];
    const W6: [f64; 3] = [0.4679139345726910, 0.3607615730481386, 0.1713244923791704];
    const P5: [f64; 3] = [0.0, 0.5384693101056831, 0.9061798459386640];
    const W5: [f64; 3] = [0.5688888888888889, 0.4786286704993665, 0.2369268850561891];
    const P4: [f64; 2] = [0.3399810435848563, 0.8611363115940526];
    const W4: [f64; 2] = [0.6521451548625461, 0.3478548451374538];
    const P3: [f64; 2] = [0.0, 0.7745966692414834];
    const W3: [f64; 2] = [0.8888888888888888, 0.5555555555555556];
    const P2: [f64; 1] = [0.5773502691896257];
    const W2: [f64; 1] = [1.0];
    let (p, w): (&[f64], &[f64]) = match n {
        1 => (&[0.0], &[2.0]),
        2 => (&P2, &W2),
        3 => (&P3, &W3),
        4 => (&P4, &W4),
        5 => (&P5, &W5),
        6 => (&P6, &W6),
        8 => (&P8, &W8),
        _ => return gauss_legendre(8),
    };
    let mut out = Vec::with_capacity(2 * p.len());
    for (&x, &wt) in p.iter().zip(w.iter()) {
        if x == 0.0 {
            out.push((0.0, wt));
        } else {
            out.push((-x, wt));
            out.push((x, wt));
        }
    }
    out
}

/// Solve `A X = B` in place for a dense square `A` (n x n) and multiple RHS
/// `B` (n x m) using Gaussian elimination with partial pivoting.
/// Returns `None` when the matrix is numerically singular.
pub fn solve_dense_multi(a: &mut [Vec<f64>], b: &mut [Vec<f64>]) -> Option<()> {
    let n = a.len();
    if n == 0 {
        return Some(());
    }
    let scale = a
        .iter()
        .flat_map(|r| r.iter())
        .fold(0.0_f64, |m, v| m.max(v.abs()));
    if !(scale > 0.0) || !scale.is_finite() {
        return None;
    }
    let eps = 1e-13 * scale;
    for col in 0..n {
        let mut piv = col;
        let mut best = a[col][col].abs();
        for r in (col + 1)..n {
            let v = a[r][col].abs();
            if v > best {
                best = v;
                piv = r;
            }
        }
        if !(best > eps) {
            return None;
        }
        if piv != col {
            a.swap(col, piv);
            b.swap(col, piv);
        }
        let d = a[col][col];
        let piv_row = b[col].clone();
        let cols = piv_row.len();
        for r in (col + 1)..n {
            let f = a[r][col] / d;
            if f == 0.0 {
                continue;
            }
            a[r][col] = 0.0;
            for c in (col + 1)..n {
                a[r][c] -= f * a[col][c];
            }
            for k in 0..cols {
                b[r][k] -= f * piv_row[k];
            }
        }
    }
    for row in (0..n).rev() {
        let d = a[row][row];
        for rhs in 0..b[row].len() {
            let mut s = b[row][rhs];
            for c in (row + 1)..n {
                s -= a[row][c] * b[c][rhs];
            }
            b[row][rhs] = s / d;
            if !b[row][rhs].is_finite() {
                return None;
            }
        }
    }
    Some(())
}

/// Solve a dense symmetric positive definite system via Cholesky.
pub fn cholesky_dense(a: &mut [Vec<f64>]) -> Option<()> {
    let n = a.len();
    for i in 0..n {
        for j in 0..=i {
            let mut s = a[i][j];
            for k in 0..j {
                s -= a[i][k] * a[j][k];
            }
            if i == j {
                if !(s > 1e-18) || !s.is_finite() {
                    return None;
                }
                a[i][i] = s.sqrt();
            } else {
                a[i][j] = s / a[j][j];
            }
        }
    }
    Some(())
}

pub fn cholesky_solve_dense(l: &[Vec<f64>], b: &mut [f64]) -> Option<()> {
    let n = l.len();
    for i in 0..n {
        let mut s = b[i];
        for k in 0..i {
            s -= l[i][k] * b[k];
        }
        b[i] = s / l[i][i];
    }
    for i in (0..n).rev() {
        let mut s = b[i];
        for k in (i + 1)..n {
            s -= l[k][i] * b[k];
        }
        b[i] = s / l[i][i];
        if !b[i].is_finite() {
            return None;
        }
    }
    Some(())
}

/// Normalise a coordinate `t` to its knot span.
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Rational homogeneous 4-vector used by rational NURBS derivatives.
#[derive(Clone, Copy, Debug)]
pub struct Vec4 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

impl Vec4 {
    pub fn zero() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            w: 0.0,
        }
    }
    pub fn from_xyz_w(p: Vec3, w: f64) -> Self {
        Self {
            x: p.x * w,
            y: p.y * w,
            z: p.z * w,
            w,
        }
    }
    pub fn xyz(self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
    pub fn point(self) -> Vec3 {
        if self.w.abs() > 1e-300 {
            Vec3::new(self.x, self.y, self.z) / self.w
        } else {
            Vec3::new(self.x, self.y, self.z)
        }
    }
    pub fn add(self, o: Self) -> Self {
        Self {
            x: self.x + o.x,
            y: self.y + o.y,
            z: self.z + o.z,
            w: self.w + o.w,
        }
    }
    pub fn sub(self, o: Self) -> Self {
        Self {
            x: self.x - o.x,
            y: self.y - o.y,
            z: self.z - o.z,
            w: self.w - o.w,
        }
    }

    pub fn scale(self, s: f64) -> Self {
        Self {
            x: self.x * s,
            y: self.y * s,
            z: self.z * s,
            w: self.w * s,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_solve_simple() {
        let mut a = vec![vec![2.0, 1.0], vec![1.0, 3.0]];
        let mut b = vec![vec![3.0], vec![5.0]];
        solve_dense_multi(&mut a, &mut b).unwrap();
        assert!((b[0][0] - 0.8).abs() < 1e-12);
        assert!((b[1][0] - 1.4).abs() < 1e-12);
    }

    #[test]
    fn dense_solve_detects_singular() {
        let mut a = vec![vec![1.0, 2.0], vec![2.0, 4.0]];
        let mut b = vec![vec![1.0], vec![2.0]];
        assert!(solve_dense_multi(&mut a, &mut b).is_none());
    }

    #[test]
    fn gauss_legendre_integrates_polynomials() {
        for n in [1, 2, 3, 4, 5, 6, 8] {
            let q = gauss_legendre(n);
            let sum: f64 = q.iter().map(|(_, w)| w).sum();
            assert!((sum - 2.0).abs() < 1e-12);
            if n >= 3 {
                let x4: f64 = q.iter().map(|(x, w)| w * x.powi(4)).sum();
                assert!((x4 - 0.4).abs() < 1e-10, "n={n} x4={x4}");
            }
            if n >= 2 {
                let x2: f64 = q.iter().map(|(x, w)| w * x * x).sum();
                assert!((x2 - 2.0 / 3.0).abs() < 1e-10, "n={n} x2={x2}");
            }
        }
    }

    #[test]
    fn angle_is_nan_safe() {
        assert_eq!(angle_deg(Vec3::zero(), Vec3::new(1.0, 0.0, 0.0)), 0.0);
        assert!(
            (angle_deg(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)) - 90.0).abs() < 1e-9
        );
    }
}
