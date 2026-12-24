//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The closest point on a line, arc or circle, and whether a search may use it.
//!
//! A curve the host recognises as a line, an arc or a circle has a closed-form
//! nearest point. That point is a *target*: the search in `nearest.rs` still finds
//! its parameter on the original curve, because a curve that is straight or round
//! in shape can have an uneven parameterisation. `accept` then checks that the
//! search really reached the target. If it did not (a "line" that doubles back past
//! its chord), the caller searches for the original point instead.

use crate::detmath::DetMath;
use crate::offset::on_unitize;
use crate::{checked_slice, checked_slice_mut};

const TWO_PI: f64 = 2.0 * std::f64::consts::PI;

/// Exact data of a recognised curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Primitive {
    /// The chord from the curve's start to its end.
    Line { start: [f64; 3], end: [f64; 3] },
    /// `angles` is `(start, end)` in radians, or `None` for a full circle.
    Round {
        center: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        radius: f64,
        angles: Option<(f64, f64)>,
    },
}

/// What the closed form says about one query point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Search the curve for this point.
    At([f64; 3]),
    /// The query is on the axis: every point of the arc or circle is equally near.
    Ambiguous,
    /// No closed form (a chord of zero length): search for the query point itself.
    None,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The angle on the arc `(start, end)` nearest to the angle `t`. An angle in the gap
/// goes to the nearer end; exactly halfway, it goes to the end angle.
fn clamp_to_arc(t: f64, (start, end): (f64, f64)) -> f64 {
    let length = end - start;
    let t = if t < 0.0 { t + TWO_PI } else { t };
    let mut s = (t - start) % TWO_PI;
    if s < 0.0 {
        s += TWO_PI;
    }
    if s > length {
        s = if s > 0.5 * length + std::f64::consts::PI {
            0.0
        } else {
            length
        };
    }
    start + s
}

/// The closed-form nearest point of `curve` to `query`.
///
/// Within `tolerance` of an arc's or circle's axis no point is nearest, and that is
/// reported rather than returning an arbitrary one. The arithmetic is openNURBS', step by
/// step: at the seam of a closed curve the target's last bit decides which end is found.
pub fn target(curve: &Primitive, query: [f64; 3], tolerance: f64) -> Target {
    match *curve {
        Primitive::Line { start, end } => {
            let d = sub(end, start);
            let dd = dot(d, d);
            if dd <= 0.0 {
                return Target::None;
            }
            let s = (dot(sub(query, start), d) / dd).clamp(0.0, 1.0);
            Target::At([0, 1, 2].map(|i| start[i] + d[i] * s))
        }
        Primitive::Round {
            center,
            x_axis,
            y_axis,
            radius,
            angles,
        } => {
            let d = sub(query, center);
            let (u, v) = (dot(d, x_axis), dot(d, y_axis));
            if u.dhypot(v) <= tolerance {
                return Target::Ambiguous;
            }
            let on_plane =
                |x: f64, y: f64| [0, 1, 2].map(|i| center[i] + x * x_axis[i] + y * y_axis[i]);
            Target::At(match angles {
                Some(angles) => {
                    let t = clamp_to_arc(v.datan2(u), angles);
                    on_plane(radius * t.dcos(), radius * t.dsin())
                }
                // Normalised twice, as openNURBS does.
                None => match on_unitize(sub(on_plane(u, v), center)).and_then(on_unitize) {
                    Some(w) => [0, 1, 2].map(|i| center[i] + radius * w[i]),
                    None => on_plane(radius, 0.0),
                },
            })
        }
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// Whether the search result `found` reached `target`, and its distance to `query`.
/// `None` when a distance overflows.
pub fn accept(
    found: [f64; 3],
    target: [f64; 3],
    query: [f64; 3],
    tolerance: f64,
) -> Option<(bool, f64)> {
    let (miss, distance) = (distance(found, target), distance(found, query));
    (miss.is_finite() && distance.is_finite()).then_some((miss <= tolerance, distance))
}

fn three(v: &[f64]) -> [f64; 3] {
    [v[0], v[1], v[2]]
}

/// `target` for the host. `data` is a line's start and end (6 values), a circle's
/// centre, x axis, y axis and radius (10), or an arc's, with its start and end angle
/// (12). Returns 0 with the target in `out` (3 values), 1 when every point is equally
/// near, 2 when there is no closed form, -1 for a null pointer and -2 for data that
/// is not finite or has another length.
///
/// # Safety
/// `data` must be readable for `len` values, `query` for 3, and `out` writable for 3.
#[no_mangle]
pub unsafe extern "C" fn narwhal_pure_core_nearest_primitive_target_v1(
    data: *const f64,
    len: usize,
    query: *const f64,
    tolerance: f64,
    out: *mut f64,
) -> i32 {
    if !matches!(len, 6 | 10 | 12) {
        return -2;
    }
    let (Some(d), Some(q), Some(out)) = (
        checked_slice(data, len),
        checked_slice(query, 3),
        checked_slice_mut(out, 3),
    ) else {
        return -1;
    };
    if !d.iter().chain(q).all(|v| v.is_finite()) {
        return -2;
    }
    let curve = if len == 6 {
        Primitive::Line {
            start: three(d),
            end: three(&d[3..]),
        }
    } else {
        Primitive::Round {
            center: three(d),
            x_axis: three(&d[3..]),
            y_axis: three(&d[6..]),
            radius: d[9],
            angles: (len == 12).then(|| (d[10], d[11])),
        }
    };
    match target(&curve, three(q), tolerance) {
        Target::At(p) if p.iter().all(|v| v.is_finite()) => {
            out.copy_from_slice(&p);
            0
        }
        Target::At(_) => -2,
        Target::Ambiguous => 1,
        Target::None => 2,
    }
}

/// `accept` for the host. `points` is the found point, the target and the query (9
/// values). Returns 1 when the search reached the target and 0 when it did not, with
/// the distance to the query in `out`; -1 for a null pointer, -2 when a distance is
/// not finite.
///
/// # Safety
/// `points` must be readable for 9 values and `out` writable for 1.
#[no_mangle]
pub unsafe extern "C" fn narwhal_pure_core_nearest_accept_v1(
    points: *const f64,
    tolerance: f64,
    out: *mut f64,
) -> i32 {
    let (Some(p), Some(out)) = (checked_slice(points, 9), checked_slice_mut(out, 1)) else {
        return -1;
    };
    match accept(three(p), three(&p[3..]), three(&p[6..]), tolerance) {
        Some((reached, distance)) => {
            out[0] = distance;
            i32::from(reached)
        }
        None => -2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::{search, Nurbs};
    use std::f64::consts::{FRAC_PI_2, PI};

    const TOL: f64 = 0.01;
    /// Centre (1, 2, 3), radius 5, in the plane x = 1: x axis is world Y, y axis world Z.
    fn round(angles: Option<(f64, f64)>) -> Primitive {
        Primitive::Round {
            center: [1.0, 2.0, 3.0],
            x_axis: [0.0, 1.0, 0.0],
            y_axis: [0.0, 0.0, 1.0],
            radius: 5.0,
            angles,
        }
    }

    fn near(curve: &Primitive, query: [f64; 3], want: [f64; 3]) {
        let Target::At(got) = target(curve, query, TOL) else {
            panic!("no target for {query:?}");
        };
        assert!(
            distance(got, want) < 1e-12,
            "{query:?}: {got:?} != {want:?}"
        );
    }

    #[test]
    fn a_line_target_is_the_foot_on_the_chord_and_stops_at_its_ends() {
        // Chord (1,1,0)-(5,4,0), length 5. From the start, (4,3)/5 along and (-3,4)/5 across.
        let line = Primitive::Line {
            start: [1.0, 1.0, 0.0],
            end: [5.0, 4.0, 0.0],
        };
        // 2 along and 5 across: foot (1+1.6, 1+1.2).
        near(&line, [2.6 - 3.0, 2.2 + 4.0, 0.0], [2.6, 2.2, 0.0]);
        near(&line, [2.6, 2.2, 7.0], [2.6, 2.2, 0.0]);
        // 10 before the start and 10 past the end.
        near(&line, [-7.0, -5.0, 0.0], [1.0, 1.0, 0.0]);
        near(&line, [13.0, 10.0, 0.0], [5.0, 4.0, 0.0]);
        let point = Primitive::Line {
            start: [1.0; 3],
            end: [1.0; 3],
        };
        assert_eq!(target(&point, [2.0, 0.0, 0.0], TOL), Target::None);
    }

    #[test]
    fn a_circle_target_is_radial_and_ignores_height_above_the_plane() {
        let circle = round(None);
        // In-plane offset (3,4) scaled to length 5, then (-6,-8) and (0,-1).
        near(&circle, [9.0, 5.0, 7.0], [1.0, 5.0, 7.0]);
        near(&circle, [1.0, -4.0, -5.0], [1.0, -1.0, -1.0]);
        near(&circle, [1.0, 2.0, 2.0], [1.0, 2.0, -2.0]);
    }

    #[test]
    fn a_query_on_the_axis_is_ambiguous_up_to_the_tolerance() {
        for curve in [round(None), round(Some((0.0, 1.0)))] {
            assert_eq!(target(&curve, [1.0, 2.0, 3.0], TOL), Target::Ambiguous);
            assert_eq!(target(&curve, [90.0, 2.0, 3.0], TOL), Target::Ambiguous);
            assert_eq!(
                target(&curve, [1.0, 2.0, 3.0 + 0.0078125], TOL),
                Target::Ambiguous
            );
            assert!(matches!(
                target(&curve, [1.0, 2.0, 3.015625], TOL),
                Target::At(_)
            ));
        }
        // Exactly the tolerance away still counts (0.5 is exact in binary).
        assert_eq!(
            target(&round(None), [1.0, 2.5, 3.0], 0.5),
            Target::Ambiguous
        );
    }

    #[test]
    fn an_arc_target_stops_at_the_nearer_end() {
        // A quarter arc from world Y (1,7,3) to world Z (1,2,8).
        let quarter = round(Some((0.0, FRAC_PI_2)));
        near(&quarter, [1.0, 5.0, 7.0], [1.0, 5.0, 7.0]);
        near(&quarter, [1.0, 2.0 + 8.0, 3.0 - 1.0], [1.0, 7.0, 3.0]);
        near(&quarter, [1.0, 2.0 - 1.0, 3.0 + 8.0], [1.0, 2.0, 8.0]);
        // The gap's middle is at 225 degrees; either side of it goes to its own end.
        near(&quarter, [1.0, 2.0 - 4.0, 3.0 - 3.0], [1.0, 2.0, 8.0]);
        near(&quarter, [1.0, 2.0 - 3.0, 3.0 - 4.0], [1.0, 7.0, 3.0]);
    }

    #[test]
    fn an_arc_may_cross_the_zero_angle_or_start_beyond_a_full_turn() {
        // From -90 to +90 degrees: through world Y, not through its opposite.
        for turn in [-1.0, 0.0, 1.0, 2.0] {
            let half = round(Some((
                turn * 2.0 * PI - FRAC_PI_2,
                turn * 2.0 * PI + FRAC_PI_2,
            )));
            near(&half, [1.0, 5.0, 7.0], [1.0, 5.0, 7.0]);
            near(&half, [1.0, 5.0, -1.0], [1.0, 5.0, -1.0]);
            near(&half, [1.0, 2.0 - 4.0, 3.0 + 3.0], [1.0, 2.0, 8.0]);
            near(&half, [1.0, 2.0 - 4.0, 3.0 - 3.0], [1.0, 2.0, -2.0]);
        }
        // Halfway round the gap of a half circle from 0 to 180 degrees: the end.
        near(&round(Some((0.0, PI))), [1.0, 2.0, -4.0], [1.0, -3.0, 3.0]);
    }

    #[test]
    fn a_spline_and_an_uneven_line_are_solved_for_their_own_parameter() {
        // y = x^2 as a quadratic, x = 2t - 1. The normal at (1/2, 1/4) is (1,-1).
        let cvs = [-1.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0];
        let knots = [0.0, 0.0, 1.0, 1.0];
        let curve = Nurbs::new(3, &knots, &cvs, false).unwrap();
        let got = search(&curve, [2.5, -1.75, 0.0], false);
        assert!((got.t - 0.75).abs() < 1e-9 && distance(got.point, [0.5, 0.25, 0.0]) < 1e-9);
        assert!((got.distance - 8.0f64.sqrt()).abs() < 1e-12 && !got.at_end);
        // Straight, but x = 8t^2: the foot x = 2 of (2,5) is a quarter along, at t = 1/2.
        let cvs = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 8.0, 0.0, 0.0, 1.0];
        let curve = Nurbs::new(3, &knots, &cvs, false).unwrap();
        let (line, query) = (
            Primitive::Line {
                start: [0.0; 3],
                end: [8.0, 0.0, 0.0],
            },
            [2.0, 5.0, 0.0],
        );
        assert_eq!(target(&line, query, TOL), Target::At([2.0, 0.0, 0.0]));
        let got = search(&curve, [2.0, 0.0, 0.0], false);
        assert!((got.t - 0.5).abs() < 1e-9);
        let (reached, d) = accept(got.point, [2.0, 0.0, 0.0], query, TOL).unwrap();
        assert!(reached && (d - 5.0).abs() < 1e-9);
    }

    #[test]
    fn a_search_is_accepted_only_when_it_reached_the_target() {
        let query = [0.0, 0.0, 12.0];
        // 3-4-5 from the target; 5-12-13 from the query.
        let (found, target) = ([3.0, 4.0, 0.0], [0.0; 3]);
        assert_eq!(accept(found, found, query, TOL), Some((true, 13.0)));
        assert_eq!(accept(found, target, query, 5.0), Some((true, 13.0)));
        assert_eq!(accept(found, target, query, 4.9), Some((false, 13.0)));
        assert_eq!(accept(found, target, query, f64::NAN), Some((false, 13.0)));
        assert_eq!(
            accept([1e300, 0.0, 0.0], [1e300, 0.0, 0.0], query, TOL),
            None
        );
    }

    #[test]
    fn the_host_interface_reads_each_shape_and_refuses_bad_input() {
        let call = |data: &[f64], query: [f64; 3]| {
            let mut out = [f64::NAN; 3];
            let code = unsafe {
                narwhal_pure_core_nearest_primitive_target_v1(
                    data.as_ptr(),
                    data.len(),
                    query.as_ptr(),
                    TOL,
                    out.as_mut_ptr(),
                )
            };
            (code, out)
        };
        let circle = [1.0, 2.0, 3.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 5.0];
        let mut arc = circle.to_vec();
        arc.extend([0.0, FRAC_PI_2]);
        let below = [1.0, 2.0, -9.0];
        let (code, p) = call(&circle, below);
        assert!(code == 0 && distance(p, [1.0, 2.0, -2.0]) < 1e-12);
        let (code, p) = call(&arc, below);
        assert!(code == 0 && distance(p, [1.0, 7.0, 3.0]) < 1e-12);
        assert_eq!(
            call(&[0.0, 0.0, 0.0, 8.0, 0.0, 0.0], [2.0, 5.0, 0.0]),
            (0, [2.0, 0.0, 0.0])
        );
        assert_eq!(call(&circle, [7.0, 2.0, 3.0]).0, 1);
        assert_eq!(call(&[1.0; 6], below).0, 2);
        assert_eq!(call(&circle[..9], below).0, -2);
        assert_eq!(call(&circle, [f64::NAN, 0.0, 0.0]).0, -2);
        assert_eq!(call(&[0.0, 0.0, 0.0, f64::INFINITY, 0.0, 0.0], below).0, -2);

        let mut d = 0.0;
        let mut accept = |points: *const f64, tol| unsafe {
            let code = narwhal_pure_core_nearest_accept_v1(points, tol, &mut d);
            (code, d)
        };
        let points = [3.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 12.0];
        assert_eq!(accept(points.as_ptr(), 5.0), (1, 13.0));
        assert_eq!(accept(points.as_ptr(), 4.9), (0, 13.0));
        assert_eq!(accept([f64::NAN; 9].as_ptr(), 5.0).0, -2);
        assert_eq!(accept(std::ptr::null(), 5.0).0, -1);
        let null = unsafe {
            narwhal_pure_core_nearest_primitive_target_v1(
                circle.as_ptr(),
                10,
                std::ptr::null(),
                TOL,
                &mut d,
            )
        };
        assert_eq!(null, -1);
    }
}
