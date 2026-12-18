//! Parity with the retired Python Split on curves: every piece of
//! `intersect.split_curve_by` (cutting curves) and of the `Point` route
//! (`nearest.closest_point_on_curve` + `split_curve_at_params`) on lines, an open arc, a
//! circle, a polyline, a free-form cubic and a polycurve -- crossings, a tangent touch, a
//! cutter end on the curve, a collinear overlap, a seam cut, no cut (`oracle_data.rs`,
//! MEASURED). Rust's cut parameters on the fed NURBS form, split with the same seam rule, must
//! give the same pieces, end points within 1e-12.

use super::*;
use crate::curve_input::CURVE_CLOSED;
use narwhal_pure_core::nearest::Nurbs;

#[allow(clippy::approx_constant, clippy::type_complexity)] // generated MEASURED data
#[path = "oracle_data.rs"]
mod oracle_data;
use oracle_data::{CUTS, FED, POINTS};

pub struct C {
    pub degree: u32,
    pub rational: bool,
    pub closed: bool,
    pub knots: &'static [f64],
    pub cvs: &'static [f64],
}

pub struct R {
    pub count: usize,
    pub starts: &'static [[f64; 3]],
    pub ends: &'static [[f64; 3]],
}

fn fed(name: &str) -> CurveData {
    let (_, c) = FED.iter().find(|(n, _)| *n == name).unwrap();
    let flags = if c.closed { CURVE_CLOSED } else { 0 };
    CurveData::new(name, flags, c.degree, u32::from(c.rational), c.knots, c.cvs).unwrap()
}

/// The pieces the host makes from `params` (`split_curve_at_params`): `(start, end)` points.
fn pieces(curve: &CurveData, params: Option<Vec<f64>>) -> Vec<([f64; 3], [f64; 3])> {
    let n: Nurbs = curve.nurbs().unwrap();
    let (t0, t1) = n.domain();
    let Some(params) = params else {
        return vec![(n.point(t0), n.point(t1))];
    };
    let plan = plan_splits(t0, t1, curve.closed(), true, &params).unwrap();
    let mut bounds = vec![t0];
    bounds.extend(&plan.interior_cuts);
    bounds.push(t1);
    let mut out: Vec<([f64; 3], [f64; 3])> = bounds
        .windows(2)
        .map(|w| (n.point(w[0]), n.point(w[1])))
        .collect();
    if plan.rejoin_seam && out.len() >= 2 {
        let last = out.pop().unwrap();
        out[0] = (last.0, out[0].1);
    }
    out
}

fn check(label: &str, got: &[([f64; 3], [f64; 3])], want: &R) -> Result<(), String> {
    let close = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-12);
    if got.len() != want.count
        || !got
            .iter()
            .zip(want.starts.iter().zip(want.ends))
            .all(|(g, (s, e))| close(g.0, *s) && close(g.1, *e))
    {
        return Err(format!(
            "{label}: got {got:?}, want {:?} / {:?}",
            want.starts, want.ends
        ));
    }
    Ok(())
}

#[test]
fn cutting_curves_match_the_retired_python() {
    let mut failures = Vec::new();
    for (target, cutters, want) in CUTS {
        let curve = fed(target);
        let cut: Vec<CurveData> = cutters.iter().map(|c| fed(c)).collect();
        let refs: Vec<&CurveData> = cut.iter().collect();
        let params = cut_params(&curve, &refs, CUT_TOL).unwrap();
        if let Err(e) = check(
            &format!("{target} by {cutters:?}"),
            &pieces(&curve, params),
            want,
        ) {
            failures.push(e);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(CUTS.len(), 17);
}

#[test]
fn points_match_the_retired_python() {
    let mut failures = Vec::new();
    for (target, points, want) in POINTS {
        let curve = fed(target);
        let params = point_params(&curve, points).unwrap();
        if let Err(e) = check(
            &format!("{target} at {points:?}"),
            &pieces(&curve, params),
            want,
        ) {
            failures.push(e);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(POINTS.len(), 9);
}
