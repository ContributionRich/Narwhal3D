// SPDX-License-Identifier: GPL-3.0-or-later
//! PointCloudContour (#1930): polylines where parallel planes pass through points.
//!
//! MEASURED (help, PointCloudContour): the contour planes are perpendicular to the picked
//! direction and `distance` apart from the base point; "Maximum distance to plane" is the
//! thickness of the slab around each plane from which sample points are taken; the samples
//! are projected to the plane and a polyline is found that connects them; "Minimum distance
//! between points": samples closer than that are not all used; Range limits the planes to
//! the ones from the base point to the end point.
//!
//! OURS (flagged, the help gives no rule):
//! * a sample is in a plane's slab when its distance to the plane is at most
//!   `max_to_plane`; a sample closer than `min_between` to one already kept is dropped;
//! * the samples of one plane are chained by growing a chain from its first sample at
//!   whichever end has the nearer free sample, a link longer than [`BREAK`] times the
//!   median nearest-neighbour spacing of the plane starting a new chain;
//! * a chain closes when the gap between its two ends is at most [`BREAK`] times that
//!   spacing as well; chains of fewer than two samples make no curve;
//! * without Range the planes cover every point on both sides of the base point.
//!
//! Every output point is exactly in its plane (projected along the plane's normal). The
//! result is a polyline through the samples, not a smoothed curve: smoothing is not
//! implemented.

pub type P3 = [f64; 3];

/// OURS: how many median spacings a link may be before the chain breaks (and how wide a
/// gap between the ends still closes it).
pub const BREAK: f64 = 3.0;
/// OURS: the most planes one run makes.
pub const MAX_PLANES: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    pub base: P3,
    /// The unit normal of the planes.
    pub normal: P3,
    /// Between the planes, above 0.
    pub distance: f64,
    /// Range: the signed distance from the base point of the last plane.
    pub range: Option<f64>,
    pub max_to_plane: f64,
    pub min_between: f64,
}

/// One contour: its points in order, whether it closes, and the plane it lies in (the
/// signed distance of the plane from the base point).
#[derive(Clone, Debug, PartialEq)]
pub struct Contour {
    pub points: Vec<P3>,
    pub closed: bool,
    pub station: f64,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// The contours of `points`. An empty plane makes nothing and the others still come.
pub fn contours(points: &[P3], r: &Request) -> Result<Vec<Contour>, String> {
    let n = r.normal;
    let len = dot(n, n).sqrt();
    if len.is_nan() || (len - 1.0).abs() >= 1e-9 {
        return Err("the direction has no length".into());
    }
    if !(r.distance > 0.0 && r.distance.is_finite()) {
        return Err("the distance between contours must be above 0".into());
    }
    if !(r.max_to_plane > 0.0 && r.max_to_plane.is_finite()) {
        return Err("MaxDistanceToPlane must be above 0".into());
    }
    if !(r.min_between >= 0.0 && r.min_between.is_finite()) {
        return Err("MinDistanceBetweenPoints must be 0 or more".into());
    }
    if points.is_empty() {
        return Err("there are no points".into());
    }
    let s: Vec<f64> = points.iter().map(|p| dot(sub(*p, r.base), n)).collect();
    let (lo, hi) = match r.range {
        Some(end) => (end.min(0.0), end.max(0.0)),
        None => {
            let (a, b) = s
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| {
                    (a.min(x), b.max(x))
                });
            // A plane just outside the points still takes the ones in its slab.
            (a - r.max_to_plane, b + r.max_to_plane)
        }
    };
    let eps = 1e-9 * (hi - lo).abs().max(1.0);
    let (k0, k1) = (
        ((lo - eps) / r.distance).ceil(),
        ((hi + eps) / r.distance).floor(),
    );
    if !(k0.is_finite() && k1.is_finite()) || k1 - k0 + 1.0 > MAX_PLANES as f64 {
        return Err(format!(
            "more than {MAX_PLANES} contour planes; use a larger distance"
        ));
    }
    let mut out = Vec::new();
    let mut k = k0;
    while k <= k1 {
        let station = k * r.distance;
        let mut kept: Vec<P3> = Vec::new();
        for (p, &d) in points.iter().zip(&s) {
            if (d - station).abs() > r.max_to_plane {
                continue;
            }
            let mut q = [
                p[0] - n[0] * (d - station),
                p[1] - n[1] * (d - station),
                p[2] - n[2] * (d - station),
            ];
            // Along a world axis the plane coordinate is set, so the point is in the plane
            // with no rounding at all.
            if let Some(i) = (0..3).find(|&i| n[i].abs() == 1.0) {
                q[i] = r.base[i] + n[i] * station;
            }
            if r.min_between > 0.0 && kept.iter().any(|&o| dist(o, q) < r.min_between) {
                continue;
            }
            kept.push(q);
        }
        out.extend(chains(kept).into_iter().map(|(points, closed)| Contour {
            points,
            closed,
            station,
        }));
        k += 1.0;
    }
    Ok(out)
}

/// The samples of one plane joined into chains.
fn chains(mut free: Vec<P3>) -> Vec<(Vec<P3>, bool)> {
    if free.len() < 2 {
        return Vec::new();
    }
    // The median distance from each sample to its nearest neighbour.
    let mut near: Vec<f64> = free
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            free.iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, &q)| dist(p, q))
                .fold(f64::INFINITY, f64::min)
        })
        .collect();
    near.sort_by(f64::total_cmp);
    let limit = BREAK * near[near.len() / 2];
    let mut out = Vec::new();
    while !free.is_empty() {
        let mut chain = std::collections::VecDeque::from([free.remove(0)]);
        loop {
            let (head, tail) = (chain[0], chain[chain.len() - 1]);
            let best = free
                .iter()
                .enumerate()
                .flat_map(|(i, &q)| [(dist(head, q), i, true), (dist(tail, q), i, false)])
                .min_by(|a, b| a.0.total_cmp(&b.0));
            match best {
                Some((d, i, at_head)) if d <= limit => {
                    let q = free.remove(i);
                    if at_head {
                        chain.push_front(q);
                    } else {
                        chain.push_back(q);
                    }
                }
                _ => break,
            }
        }
        if chain.len() >= 2 {
            let closed = chain.len() >= 3 && dist(chain[0], chain[chain.len() - 1]) <= limit;
            out.push((chain.into_iter().collect(), closed));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;

    /// `rings` rings of `around` points on the cylinder of radius 5 about Z, at z = 0.5,
    /// 1.5, ... (between the planes) each jittered up and down by 0.1.
    fn cylinder(rings: usize, around: usize) -> Vec<P3> {
        let mut out = Vec::new();
        for k in 0..rings * 4 {
            let z = k as f64 * 0.25 + if k % 2 == 0 { 0.03 } else { -0.03 };
            for i in 0..around {
                let a = (i as f64 + 0.37 * k as f64) * std::f64::consts::TAU / around as f64;
                out.push([5.0 * a.dcos(), 5.0 * a.dsin(), z]);
            }
        }
        out
    }

    fn along_z(range: Option<f64>) -> Request {
        Request {
            base: [0.0; 3],
            normal: [0.0, 0.0, 1.0],
            distance: 1.0,
            range,
            max_to_plane: 0.05,
            min_between: 0.0,
        }
    }

    /// Acceptance: points on a cylinder of radius 5 contoured along Z at spacing 1 give one
    /// closed curve per plane, every point exactly in its plane and at radius 5.
    #[test]
    fn a_cylinder_gives_one_closed_ring_per_plane() {
        let c = contours(&cylinder(3, 60), &along_z(None)).unwrap();
        let stations: Vec<f64> = c.iter().map(|c| c.station).collect();
        assert_eq!(stations, vec![0.0, 1.0, 2.0]);
        for ring in &c {
            assert!(ring.closed, "{ring:?}");
            assert_eq!(ring.points.len(), 60);
            for p in &ring.points {
                assert_eq!(p[2], ring.station, "exactly in its plane");
                let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
                assert!((r - 5.0).abs() < 1e-12);
            }
            // In order round the circle: every link is one step of 6 degrees.
            let step = 2.0 * 5.0 * (std::f64::consts::PI / 60.0).dsin();
            for w in ring.points.windows(2) {
                assert!((dist(w[0], w[1]) - step).abs() < 1e-9);
            }
        }
    }

    /// A plane with no samples in its slab gives no curve; the rest still come. An arc of
    /// points stays open. Range stops at the end point.
    #[test]
    fn empty_planes_open_arcs_and_range() {
        let mut p = cylinder(3, 60);
        p.retain(|q| (q[2] - 1.0).abs() > 0.2);
        let c = contours(&p, &along_z(None)).unwrap();
        assert_eq!(
            c.iter().map(|c| c.station).collect::<Vec<_>>(),
            vec![0.0, 2.0]
        );
        let half: Vec<P3> = cylinder(1, 60).into_iter().filter(|q| q[1] > 0.5).collect();
        let c = contours(&half, &along_z(None)).unwrap();
        assert_eq!(c.len(), 1);
        assert!(!c[0].closed);
        let c = contours(&cylinder(3, 60), &along_z(Some(1.5))).unwrap();
        assert_eq!(
            c.iter().map(|c| c.station).collect::<Vec<_>>(),
            vec![0.0, 1.0]
        );
    }

    #[test]
    fn min_distance_drops_close_samples_and_bad_input_is_refused() {
        let mut p = cylinder(1, 60);
        let extra: Vec<P3> = p.iter().map(|q| [q[0] + 1e-4, q[1], q[2]]).collect();
        p.extend(extra);
        let r = Request {
            min_between: 0.01,
            ..along_z(None)
        };
        assert_eq!(contours(&p, &r).unwrap()[0].points.len(), 60);
        let bad = Request {
            distance: 0.0,
            ..along_z(None)
        };
        assert!(contours(&p, &bad).unwrap_err().contains("above 0"));
        let bad = Request {
            max_to_plane: -1.0,
            ..along_z(None)
        };
        assert!(contours(&p, &bad).is_err());
    }
}
