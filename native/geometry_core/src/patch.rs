//! Patch (#1587): an OCCT plate surface (`GeomPlate_BuildPlateSurface`) fitted through
//! curves, points and the naked edges of surfaces, approximated to ONE exact NURBS face
//! with exactly `spans_u x spans_v` cubic spans and optionally trimmed to the outermost
//! closed loop the input curves/edges form.
//!
//! A plate fit is APPROXIMATE by nature (the surface passes NEAR its inputs): every call
//! measures and returns the deviation to every input curve, point and naked edge, so the
//! caller can report it honestly. The result itself is exact NURBS -- never facets.

use crate::recipe::{refuse, Refusal, Replay};
use serde_json::Value;
use std::ffi::c_void;

extern "C" {
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_replay_patch(
        context: *mut c_void,
        curve_count: usize,
        surface_count: usize,
        has_start: u32,
        points: *const f64,
        point_count: usize,
        spans_u: u32,
        spans_v: u32,
        flags: u32,
        tolerance: f64,
        stiffness: f64,
        sample_spacing: f64,
        report: *mut f64,
    ) -> i32;
}

/// `report` entries returned by [`patch`].
pub const REPORT_LEN: usize = 9;

/// The patch face (BinTools) and its report: curve deviation, point deviation, max angle
/// (degrees) to the surfaces along naked edges, spans u, spans v, trimmed (0/1), the plate's
/// own G0 error, the number of constraints, and the total curve/edge sample points.
///
/// Options: `sample_spacing` (> 0: one plate sample every that distance along each curve or
/// edge, at least 8 per curve, MEASURED help; absent: OURS default), `preserve` (the
/// starting surface's outer boundary edges are held as G0 constraints; needs `start`).
pub fn patch(json: &[u8]) -> Result<(Vec<u8>, [f64; REPORT_LEN]), Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the patch input is not JSON: {e}")))?;
    let input = value
        .as_object()
        .ok_or_else(|| refuse("the patch input must be a dict"))?;
    let list = |k: &str| -> Result<Vec<Value>, Refusal> {
        match input.get(k) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(a)) => Ok(a.clone()),
            Some(_) => Err(refuse(format!("patch '{k}' must be a list"))),
        }
    };
    let (curves, surfaces) = (list("curves")?, list("surfaces")?);
    let mut points = Vec::new();
    for p in list("points")? {
        let xyz = p
            .as_array()
            .filter(|a| a.len() == 3)
            .and_then(|a| a.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())
            .filter(|a| a.iter().all(|x| x.is_finite()))
            .ok_or_else(|| refuse("a patch point must be [x, y, z]"))?;
        points.extend(xyz);
    }
    let int = |k: &str, d: u64| -> Result<u32, Refusal> {
        match input.get(k) {
            None => Ok(d as u32),
            Some(v) => v
                .as_u64()
                .filter(|n| *n <= 100)
                .map(|n| n as u32)
                .ok_or_else(|| {
                    refuse(format!(
                        "patch '{k}' must be an integer 0..100 (0 = auto spans)"
                    ))
                }),
        }
    };
    let (su, sv) = (int("spans_u", 10)?, int("spans_v", 10)?);
    let flag = |k: &str| input.get(k).and_then(Value::as_bool).unwrap_or(false);
    let flags = u32::from(flag("tangency"))
        | (u32::from(flag("trim")) << 1)
        | (u32::from(flag("preserve")) << 2);
    let spacing = match input.get("sample_spacing") {
        None | Some(Value::Null) => 0.0,
        Some(v) => v
            .as_f64()
            .filter(|x| x.is_finite() && *x > 0.0)
            .ok_or_else(|| refuse("the patch sample point spacing must be a positive number"))?,
    };
    let tol = input.get("tol").and_then(Value::as_f64).unwrap_or(1e-3);
    if !(tol > 0.0 && tol.is_finite()) {
        return Err(refuse("the patch tolerance must be positive"));
    }
    let stiffness = input
        .get("stiffness")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    if !(stiffness >= 1.0 && stiffness.is_finite()) {
        return Err(refuse("the patch stiffness must be a number of at least 1"));
    }
    if curves.is_empty() && surfaces.is_empty() && points.len() < 9 {
        return Err(refuse(
            "a patch needs at least one curve or surface edge, or three points",
        ));
    }
    let replay = Replay::new(false)?;
    for c in &curves {
        crate::recipe_profiles::push_curve(&replay, c)?;
    }
    for s in &surfaces {
        crate::recipe::eval(&replay, s, 0)?;
    }
    let start = input.get("start").filter(|v| !v.is_null());
    if flag("preserve") && start.is_none() {
        return Err(refuse("PreserveEdges needs a starting surface"));
    }
    if let Some(s) = start {
        crate::recipe::eval(&replay, s, 0)?;
    }
    let mut report = [f64::NAN; REPORT_LEN];
    let status = unsafe {
        narwhal_occt_adapter_replay_patch(
            replay.context(),
            curves.len(),
            surfaces.len(),
            u32::from(start.is_some()),
            points.as_ptr(),
            points.len() / 3,
            su,
            sv,
            flags,
            tol,
            stiffness,
            spacing,
            report.as_mut_ptr(),
        )
    };
    replay.check(status, "patch")?;
    Ok((crate::recipe::serialize_top(&replay)?, report))
}

extern "C" {
    fn narwhal_occt_adapter_replay_loopfill_sample(
        context: *mut std::ffi::c_void,
        curve_count: usize,
        surface_count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
        edge_count: usize,
        edge_indices: *const i32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_loopfill_build_untrimmed(
        context: *mut std::ffi::c_void,
        curve_count: usize,
        surface_count: usize,
        degree_u: i32,
        degree_v: i32,
        nu: i32,
        nv: i32,
        poles: *const f64,
        knots_u: *const f64,
        knots_u_len: usize,
        knots_v: *const f64,
        knots_v_len: usize,
        edge_count: usize,
        edge_indices: *const i32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_loopfill_build(
        context: *mut std::ffi::c_void,
        curve_count: usize,
        surface_count: usize,
        degree: i32,
        nu: i32,
        nv: i32,
        poles: *const f64,
        knots_u: *const f64,
        knots_u_len: usize,
        knots_v: *const f64,
        knots_v_len: usize,
        side_uv: *const f64,
        side_counts: *const i32,
        side_count: usize,
        tolerance: f64,
        edge_count: usize,
        edge_indices: *const i32,
    ) -> i32;
}

/// Parse an optional positive bulge factor ("bulge_a"/"bulge_b").
fn parse_bulge(input: &serde_json::Map<String, Value>, key: &str) -> Result<Option<f64>, Refusal> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|x| *x > 0.0 && x.is_finite())
            .map(Some)
            .ok_or_else(|| refuse(format!("the patch '{key}' must be a number greater than 0"))),
    }
}

/// Parse the `edges` list: picked surface edges as {"surface": <recipe>,
/// "edge": <index>} (the host's exact edge ids, TopExp::MapShapes order).
fn parse_edge_specs(input: &serde_json::Map<String, Value>) -> Result<Vec<(Value, i32)>, Refusal> {
    let mut out = Vec::new();
    match input.get("edges") {
        None | Some(Value::Null) => {}
        Some(Value::Array(arr)) => {
            for e in arr {
                let obj = e
                    .as_object()
                    .ok_or_else(|| refuse("a picked edge must be an object {surface, edge}"))?;
                let surf = obj
                    .get("surface")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .ok_or_else(|| refuse("a picked edge needs its surface recipe"))?;
                let idx = obj
                    .get("edge")
                    .and_then(Value::as_i64)
                    .filter(|n| *n >= 0 && *n <= i32::MAX as i64)
                    .ok_or_else(|| refuse("a picked edge needs a valid edge index"))?;
                out.push((surf, idx as i32));
            }
        }
        Some(_) => return Err(refuse("patch 'edges' must be a list")),
    }
    Ok(out)
}

/// Push one straight line curve (a connector side) onto the replay wires.
fn push_line_curve(replay: &Replay, a: [f64; 3], b: [f64; 3]) -> Result<(), Refusal> {
    crate::recipe_profiles::push_curve(
        replay,
        &serde_json::json!({"ctype": "line", "a": a, "b": b}),
    )
}

/// Chaining order of the sides, the internal gaps between consecutive
/// oriented sides, and the closing gap (last end back to the first start).
fn chain_gaps(sides: &[patch_core::loopfill::Side]) -> (Vec<(usize, bool)>, Vec<f64>, f64) {
    let (order, closing) = patch_core::loopfill::chain(sides);
    let oriented: Vec<patch_core::loopfill::Side> = order
        .iter()
        .map(|&(i, rev)| {
            if rev {
                sides[i].reversed()
            } else {
                sides[i].clone()
            }
        })
        .collect();
    let internal: Vec<f64> = oriented
        .windows(2)
        .map(|w| w[0].points.last().unwrap().distance(w[1].points[0]))
        .collect();
    (order, internal, closing)
}

/// Should side `b` be flipped to match side `a`'s direction (the connectors
/// between matching ends shorter than the crossed ones)?
fn connector_reversed(a: &patch_core::loopfill::Side, b: &patch_core::loopfill::Side) -> bool {
    let (a0, a1) = (a.points[0], *a.points.last().unwrap());
    let (b0, b1) = (b.points[0], *b.points.last().unwrap());
    let direct = a0.distance(b0) + a1.distance(b1);
    let crossed = a0.distance(b1) + a1.distance(b0);
    crossed < direct
}

fn loop_size(sides: &[patch_core::loopfill::Side]) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for sd in sides {
        for pt in &sd.points {
            for d in 0..3 {
                lo[d] = lo[d].min(pt.component(d));
                hi[d] = hi[d].max(pt.component(d));
            }
        }
    }
    ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2))
        .sqrt()
        .max(1e-300)
}

/// Build an untrimmed face from a solved net and serialize it; the report
/// uses the untrimmed slots (CV counts in [3]/[4], 0 trimmed in [5]).
#[allow(clippy::too_many_arguments)]
fn finish_untrimmed(
    replay: &Replay,
    curve_count: usize,
    surface_count: usize,
    edge_indices: &[i32],
    cvs: &[Vec<patch_core::math::Vec3>],
    knots_u: &[f64],
    knots_v: &[f64],
    degree_u: usize,
    degree_v: usize,
    lead: [f64; 3],
    side_count: usize,
) -> Result<(PatchSolveOut, [f64; 9]), Refusal> {
    let poles: Vec<f64> = cvs.iter().flatten().flat_map(|p| [p.x, p.y, p.z]).collect();
    let status = unsafe {
        narwhal_occt_adapter_replay_loopfill_build_untrimmed(
            replay.context(),
            curve_count,
            surface_count,
            degree_u as i32,
            degree_v as i32,
            cvs.len() as i32,
            cvs[0].len() as i32,
            poles.as_ptr(),
            knots_u.as_ptr(),
            knots_u.len(),
            knots_v.as_ptr(),
            knots_v.len(),
            edge_indices.len(),
            edge_indices.as_ptr(),
        )
    };
    replay.check(status, "untrimmed patch")?;
    let report = [
        lead[0],
        lead[1],
        lead[2],
        cvs.len() as f64,
        cvs[0].len() as f64,
        0.0,
        degree_u as f64,
        degree_v as f64,
        side_count as f64,
    ];
    Ok((
        PatchSolveOut::Face(crate::recipe::serialize_top(replay)?),
        report,
    ))
}

fn sides_only_point(sd: &patch_core::loopfill::Side, at_end: bool) -> patch_core::math::Vec3 {
    if at_end {
        sd.points[0]
    } else {
        *sd.points.last().unwrap()
    }
}

/// Sample the loop sides on the replay stack (curves, then surfaces' naked
/// edges) into solver sides, with each side's has-surface flag. Buffer
/// format: [input_count, total_samples], per input [count, has_surface],
/// then count records of 11 doubles (point, normal, cross, curvature, t).
fn sample_loop_sides(
    replay: &Replay,
    curve_count: usize,
    surface_count: usize,
    edge_indices: &[i32],
) -> Result<Vec<(patch_core::loopfill::Side, bool)>, Refusal> {
    use patch_core::math::Vec3 as Xyz;
    let mut capacity = 1usize << 15;
    let sampled: Vec<f64> = loop {
        let mut out = vec![0.0f64; capacity];
        let mut required = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_replay_loopfill_sample(
                replay.context(),
                curve_count,
                surface_count,
                out.as_mut_ptr(),
                capacity,
                &mut required,
                edge_indices.len(),
                edge_indices.as_ptr(),
            )
        };
        if status == 1 {
            if required <= capacity {
                return Err(refuse("the loop-fill patch sampling failed"));
            }
            capacity = required;
            continue;
        }
        replay.check(status, "loopfill patch sampling")?;
        out.truncate(required);
        break out;
    };
    let mut pos = 0usize;
    let take = |sampled: &[f64], pos: &mut usize| -> Result<f64, Refusal> {
        let v = sampled
            .get(*pos)
            .copied()
            .ok_or_else(|| refuse("the loop-fill patch sampling is truncated"))?;
        *pos += 1;
        Ok(v)
    };
    let input_count = take(&sampled, &mut pos)? as usize;
    let _total_samples = take(&sampled, &mut pos)? as usize;
    let mut sides: Vec<(patch_core::loopfill::Side, bool)> = Vec::with_capacity(input_count);
    for _ in 0..input_count {
        let count = take(&sampled, &mut pos)? as usize;
        let has_surface = take(&sampled, &mut pos)? != 0.0;
        let (mut points, mut normals, mut cross, mut curv, mut param) = (
            Vec::with_capacity(count),
            Vec::with_capacity(count),
            Vec::with_capacity(count),
            Vec::with_capacity(count),
            Vec::with_capacity(count),
        );
        for _ in 0..count {
            let mut rec = [0.0f64; 11];
            for r in &mut rec {
                *r = take(&sampled, &mut pos)?;
            }
            points.push(Xyz::new(rec[0], rec[1], rec[2]));
            normals.push(Xyz::new(rec[3], rec[4], rec[5]));
            cross.push(Xyz::new(rec[6], rec[7], rec[8]));
            curv.push(rec[9]);
            param.push(rec[10]);
        }
        let mut side = if has_surface {
            patch_core::loopfill::Side::surface(points, normals, cross, curv)
        } else {
            patch_core::loopfill::Side::curve(points)
        }
        .map_err(|e| refuse(format!("the loop-fill patch failed: {e}")))?;
        side.param = param;
        sides.push((side, has_surface));
    }
    Ok(sides)
}

/// Trimmed loop-fill Patch: one trimmed B-spline face filling the closed
/// loop the input curves / naked surface edges form, solved by
/// `patch_core::loopfill` (Rust port of blender-nurbs' Patch solver) from
/// OCCT-sampled sides and built back by `loopfill_adapter.inc`. Unlike the
/// plate [`patch`], the loop itself is the trim boundary; `continuity`
/// ("G0"/"G1"/"G2", default G1) applies to surface sides. `guides` are interior curves the
/// surface passes through. Report: loop deviation (world), guide deviation,
/// max tangency angle (deg), spans u, spans v, trimmed (1), degree, side
/// count, total loop samples.
/// Continuity tolerances the solvers themselves score against (tangent
/// angle 0.1 degrees, relative curvature mismatch 0.10 -- see the Square
/// side score in patch_core::square). A requested G1/G2 that the solved
/// patch does not hold within these is refused by name and nothing is
/// created, instead of being reported as held. The two-edge blend is
/// exempt: its G2 is the defined 0.25-factor construction, whose
/// mismatch is reported as-is.
const G1_TOL_DEG: f64 = 0.1;
const G2_TOL_REL: f64 = 0.10;

fn refuse_unmet_continuity(
    method: &str,
    side: usize,
    requested_g1: bool,
    requested_g2: bool,
    angle_deg: f64,
    curv_rel: f64,
) -> Result<(), Refusal> {
    if requested_g1 && angle_deg > G1_TOL_DEG {
        return Err(refuse(format!(
            "the {method} patch cannot hold the requested G1 tangency on side {side} ({angle_deg:.4} degrees exceeds {G1_TOL_DEG}); nothing was created - retry with Continuity=G0"
        )));
    }
    if requested_g2 && curv_rel > G2_TOL_REL {
        return Err(refuse(format!(
            "the {method} patch cannot hold the requested G2 curvature continuity on side {side} (relative mismatch {curv_rel:.4} exceeds {G2_TOL_REL}); nothing was created - retry with Continuity=G1"
        )));
    }
    Ok(())
}

/// How an inner patch solve ends: a built face (BinTools bytes) for the
/// build path, or the solved CV grid for preview (flattened as
/// [nu, nv, degree_u, degree_v, knots_u_len, knots_v_len, knots_u...,
/// knots_v..., cvs xyz row-major]).
enum PatchSolveOut {
    Face(Vec<u8>),
    Preview(Vec<f64>),
}

fn preview_vec(
    cvs: &[Vec<patch_core::math::Vec3>],
    knots_u: &[f64],
    knots_v: &[f64],
    degree_u: usize,
    degree_v: usize,
) -> Vec<f64> {
    let mut out = vec![
        cvs.len() as f64,
        cvs[0].len() as f64,
        degree_u as f64,
        degree_v as f64,
        knots_u.len() as f64,
        knots_v.len() as f64,
    ];
    out.extend(knots_u.iter());
    out.extend(knots_v.iter());
    for row in cvs {
        for pt in row {
            out.extend([pt.x, pt.y, pt.z]);
        }
    }
    out
}

fn preview_report(
    lead: [f64; 3],
    cvs: &[Vec<patch_core::math::Vec3>],
    degree_u: usize,
    degree_v: usize,
    side_count: usize,
) -> [f64; 9] {
    [
        lead[0],
        lead[1],
        lead[2],
        cvs.len() as f64,
        cvs[0].len() as f64,
        0.0,
        degree_u as f64,
        degree_v as f64,
        side_count as f64,
    ]
}

/// Merge one chain of sides (in chain order, with flips) into a single
/// side: joint points shared within tolerance are kept once, per-point
/// normals/cross/curvature follow their segment (missing entries filled
/// from the nearest present one; all-missing stays None), and the
/// parameter is rebuilt as cumulative chord fraction. This is how a
/// blend end made of several picked edges becomes one boundary side.
fn merge_chain(
    sides: &[patch_core::loopfill::Side],
    chain: &[(usize, bool)],
) -> patch_core::loopfill::Side {
    use patch_core::math::Vec3 as Xyz;
    let mut points: Vec<Xyz> = Vec::new();
    let mut normals: Vec<Option<Xyz>> = Vec::new();
    let mut cross: Vec<Option<Xyz>> = Vec::new();
    let mut curv: Vec<Option<f64>> = Vec::new();
    for &(i, rev) in chain {
        let sd = if rev {
            sides[i].reversed()
        } else {
            sides[i].clone()
        };
        let skip = usize::from(
            points
                .last()
                .is_some_and(|p| p.distance(sd.points[0]) < 1e-9),
        );
        for k in skip..sd.points.len() {
            points.push(sd.points[k]);
            normals.push(sd.normals.as_ref().map(|v| v[k]));
            cross.push(sd.cross.as_ref().map(|v| v[k]));
            curv.push(sd.curvature.as_ref().map(|v| v[k]));
        }
    }
    fn fill<T: Copy>(vals: &[Option<T>]) -> Option<Vec<T>> {
        let first = vals.iter().position(|v| v.is_some())?;
        let mut out: Vec<T> = vals.iter().map(|v| v.unwrap_or(vals[first].unwrap())).collect();
        let mut last = out[first];
        for (k, v) in vals.iter().enumerate().skip(first) {
            if let Some(x) = v {
                last = *x;
            }
            out[k] = last;
        }
        Some(out)
    }
    let mut param: Vec<f64> = vec![0.0; points.len()];
    let mut acc = 0.0f64;
    for k in 1..points.len() {
        acc += points[k - 1].distance(points[k]);
        param[k] = acc;
    }
    if acc > 0.0 {
        for v in &mut param {
            *v /= acc;
        }
    }
    patch_core::loopfill::Side {
        points,
        normals: fill(&normals),
        cross: fill(&cross),
        curvature: fill(&curv).map(|v| {
            v.into_iter()
                .zip(normals.iter())
                .map(|(c, n)| if n.is_none() { 0.0 } else { c })
                .collect()
        }),
        outward: None,
        param,
    }
}

/// Split the greedy side chain into runs joined within `tol_loop`.
fn chain_runs(
    order: &[(usize, bool)],
    internal: &[f64],
    tol_loop: f64,
) -> Vec<Vec<(usize, bool)>> {
    let mut chains: Vec<Vec<(usize, bool)>> = vec![Vec::new()];
    for (k, &(i, rev)) in order.iter().enumerate() {
        if k > 0 && internal[k - 1] > tol_loop {
            chains.push(Vec::new());
        }
        chains.last_mut().unwrap().push((i, rev));
    }
    chains
}

pub fn patch_loopfill(json: &[u8]) -> Result<(Vec<u8>, [f64; 9]), Refusal> {
    match patch_loopfill_inner(json, false)? {
        (PatchSolveOut::Face(bytes), report) => Ok((bytes, report)),
        (PatchSolveOut::Preview(_), _) => Err(refuse("internal: preview result on the build path")),
    }
}

fn patch_loopfill_inner(json: &[u8], preview: bool) -> Result<(PatchSolveOut, [f64; 9]), Refusal> {
    use patch_core::math::Vec3 as Xyz;
    use patch_core::spec::Continuity;
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the loop-fill patch input is not JSON: {e}")))?;
    let input = value
        .as_object()
        .ok_or_else(|| refuse("the loop-fill patch input must be a dict"))?;
    let list = |k: &str| -> Result<Vec<Value>, Refusal> {
        match input.get(k) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(a)) => Ok(a.clone()),
            Some(_) => Err(refuse(format!("patch_loopfill '{k}' must be a list"))),
        }
    };
    let (curves, surfaces) = (list("curves")?, list("surfaces")?);
    let edge_specs = parse_edge_specs(input)?;
    if curves.is_empty() && surfaces.is_empty() && edge_specs.is_empty() {
        return Err(refuse(
            "a loop-fill patch needs the loop's curves or surfaces",
        ));
    }
    let int_opt = |k: &str, default: i64, lo: i64, hi: i64| -> Result<i64, Refusal> {
        match input.get(k) {
            None | Some(Value::Null) => Ok(default),
            Some(v) => v
                .as_i64()
                .filter(|n| (lo..=hi).contains(n))
                .ok_or_else(|| refuse(format!("the patch '{k}' must be an integer {lo}..{hi}"))),
        }
    };
    // CV counts: absent or 0 = auto (fewest CVs whose net holds every
    // side within tolerance, searched over a candidate ladder below).
    let cvs_opt = |k: &str| -> Result<Option<usize>, Refusal> {
        match input.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => match v.as_i64() {
                Some(0) => Ok(None),
                Some(n) if (6..=40).contains(&n) => Ok(Some(n as usize)),
                _ => Err(refuse(format!(
                    "the patch '{k}' must be an integer 6..40 or 0 (auto)"
                ))),
            },
        }
    };
    let nu_fixed = cvs_opt("cvs_u")?;
    let nv_fixed = cvs_opt("cvs_v")?;
    let degree = int_opt("degree", 5, 2, 5)? as usize;
    if nu_fixed.is_some_and(|n| n <= degree) || nv_fixed.is_some_and(|n| n <= degree) {
        return Err(refuse("the patch CV counts must exceed the degree"));
    }
    let fair = input.get("fair").and_then(Value::as_f64).unwrap_or(1.0);
    if !(fair.is_finite() && fair >= 0.0) {
        return Err(refuse("the patch fairness must be a finite number >= 0"));
    }
    let tol = input.get("tol").and_then(Value::as_f64).unwrap_or(1e-3);
    if !(tol > 0.0 && tol.is_finite()) {
        return Err(refuse("the patch tolerance must be positive"));
    }
    let continuity = match input.get("continuity") {
        None | Some(Value::Null) => Continuity::G1,
        Some(Value::String(s)) => match s.to_ascii_lowercase().as_str() {
            "g0" => Continuity::G0,
            "g1" => Continuity::G1,
            "g2" => Continuity::G2,
            _ => {
                return Err(refuse(format!(
                    "the patch continuity {s:?} is not implemented (G0, G1 or G2)"
                )))
            }
        },
        Some(_) => return Err(refuse("the patch continuity must be G0, G1 or G2")),
    };
    let cont_override = |key: &str| -> Result<Option<Continuity>, Refusal> {
        match input.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(v)) => match v.to_ascii_lowercase().as_str() {
                "g0" => Ok(Some(Continuity::G0)),
                "g1" => Ok(Some(Continuity::G1)),
                "g2" => Ok(Some(Continuity::G2)),
                _ => Err(refuse(format!("the patch '{key}' must be G0, G1 or G2"))),
            },
            Some(_) => Err(refuse(format!("the patch '{key}' must be G0, G1 or G2"))),
        }
    };
    let continuity_a = cont_override("continuity_a")?;
    let continuity_b = cont_override("continuity_b")?;
    let bulge_a = parse_bulge(input, "bulge_a")?.unwrap_or(1.0);
    let bulge_b = parse_bulge(input, "bulge_b")?.unwrap_or(1.0);
    let reverse_pairing = input
        .get("reverse_pairing")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut guides: Vec<Vec<Xyz>> = Vec::new();
    for g in list("guides")? {
        let arr = g
            .as_array()
            .ok_or_else(|| refuse("a patch guide must be a list of points"))?;
        if arr.len() < 2 {
            return Err(refuse("a patch guide needs at least 2 points"));
        }
        let mut pts = Vec::with_capacity(arr.len());
        for p in arr {
            let xyz = p
                .as_array()
                .filter(|a| a.len() == 3)
                .and_then(|a| a.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())
                .filter(|v| v.iter().all(|x| x.is_finite()))
                .ok_or_else(|| refuse("a patch guide point must be [x, y, z]"))?;
            pts.push(Xyz::new(xyz[0], xyz[1], xyz[2]));
        }
        guides.push(pts);
    }

    let replay = Replay::new(false)?;
    for c in &curves {
        crate::recipe_profiles::push_curve(&replay, c)?;
    }
    for s in &surfaces {
        crate::recipe::eval(&replay, s, 0)?;
    }
    for (surf, _) in &edge_specs {
        crate::recipe::eval(&replay, surf, 0)?;
    }
    let edge_indices: Vec<i32> = edge_specs.iter().map(|(_, i)| *i).collect();

    let sampled_sides = sample_loop_sides(&replay, curves.len(), surfaces.len(), &edge_indices)?;
    let mut sampled_sides = sampled_sides;
    let mut curve_count_eff = curves.len();
    // Route by loop shape: 2 disjoint edges loft between them (Square with
    // straight connectors, per-edge continuity); a loop with only its
    // closing gap open gets one straight connector and fills; 3+ disjoint
    // sections loft through the sections.
    if sampled_sides.len() >= 2 {
        let only: Vec<patch_core::loopfill::Side> =
            sampled_sides.iter().map(|(side, _)| side.clone()).collect();
        let tol_loop = 1e-3 * loop_size(&only);
        let (order, internal, closing) = chain_gaps(&only);
        let chains = chain_runs(&order, &internal, tol_loop);
        if chains.len() == 2 {
            // Two disjoint chains (each may be several picked edges):
            // loft between them, per-edge continuity from the option.
            // Pairing meets the nearer corners unless reverse_pairing
            // asks for the other corners.
            let merged_a = merge_chain(&only, &chains[0]);
            let mut merged_b = merge_chain(&only, &chains[1]);
            let (a0, a1) = (merged_a.points[0], *merged_a.points.last().unwrap());
            let (b0, b1) = (merged_b.points[0], *merged_b.points.last().unwrap());
            let direct = a0.distance(b0) + a1.distance(b1);
            let crossed = a0.distance(b1) + a1.distance(b0);
            if (crossed < direct) != reverse_pairing {
                merged_b = merged_b.reversed();
            }
            let has_a = chains[0].iter().any(|(i, _)| sampled_sides[*i].1);
            let has_b = chains[1].iter().any(|(i, _)| sampled_sides[*i].1);
            let ord = |has: bool, ov: Option<Continuity>| {
                if !has {
                    0
                } else {
                    match ov.unwrap_or(continuity) {
                        Continuity::G0 => 0,
                        Continuity::G2 | Continuity::G3 => 2,
                        _ => 1,
                    }
                }
            };
            let sol2 = patch_core::square::blend_loft_bulge(
                &merged_a,
                &merged_b,
                ord(has_a, continuity_a),
                ord(has_b, continuity_b),
                bulge_a,
                bulge_b,
            )
            .map_err(|e| refuse(format!("the loop-fill patch failed: {e}")))?;
            if preview {
                return Ok((
                    PatchSolveOut::Preview(preview_vec(
                        &sol2.cvs,
                        &sol2.knots_u,
                        &sol2.knots_v,
                        sol2.degree_u,
                        sol2.degree_v,
                    )),
                    preview_report(
                        [sol2.gap, sol2.angle_deg, sol2.curv_rel],
                        &sol2.cvs,
                        sol2.degree_u,
                        sol2.degree_v,
                        only.len(),
                    ),
                ));
            }
            return finish_untrimmed(
                &replay,
                curves.len(),
                surfaces.len(),
                &edge_indices,
                &sol2.cvs,
                &sol2.knots_u,
                &sol2.knots_v,
                sol2.degree_u,
                sol2.degree_v,
                [sol2.gap, sol2.angle_deg, sol2.curv_rel],
                only.len(),
            );
        } else if closing > tol_loop && internal.iter().all(|g| *g <= tol_loop) {
            let (first_i, first_rev) = order[0];
            let (last_i, last_rev) = *order.last().unwrap();
            let first_start = if first_rev {
                sides_only_point(&only[first_i], true)
            } else {
                only[first_i].points[0]
            };
            let last_end = if last_rev {
                only[last_i].points[0]
            } else {
                *only[last_i].points.last().unwrap()
            };
            push_line_curve(
                &replay,
                [last_end.x, last_end.y, last_end.z],
                [first_start.x, first_start.y, first_start.z],
            )?;
            curve_count_eff += 1;
            sampled_sides =
                sample_loop_sides(&replay, curve_count_eff, surfaces.len(), &edge_indices)?;
        } else if closing > tol_loop {
            let sol3 = patch_core::square::loft_sections(&only)
                .map_err(|e| refuse(format!("the loop-fill patch failed: {e}")))?;
            if preview {
                return Ok((
                    PatchSolveOut::Preview(preview_vec(
                        &sol3.cvs,
                        &sol3.knots_u,
                        &sol3.knots_v,
                        sol3.degree_u,
                        sol3.degree_v,
                    )),
                    preview_report(
                        [sol3.max_section_dev, 0.0, 0.0],
                        &sol3.cvs,
                        sol3.degree_u,
                        sol3.degree_v,
                        only.len(),
                    ),
                ));
            }
            return finish_untrimmed(
                &replay,
                curves.len(),
                surfaces.len(),
                &edge_indices,
                &sol3.cvs,
                &sol3.knots_u,
                &sol3.knots_v,
                sol3.degree_u,
                sol3.degree_v,
                [sol3.max_section_dev, 0.0, 0.0],
                only.len(),
            );
        }
    }
    let conts: Vec<Continuity> = sampled_sides
        .iter()
        .map(|(_, has)| if *has { continuity } else { Continuity::G0 })
        .collect();
    let sides_in: Vec<patch_core::loopfill::Side> =
        sampled_sides.into_iter().map(|(side, _)| side).collect();

    // Auto CV counts: fewest whose net holds every side within the
    // continuity tolerances (the same scoring as Square), else the best.
    let auto_us: Vec<usize> = nu_fixed.map_or_else(|| vec![10, 14, 20, 28, 38], |n| vec![n]);
    let auto_vs: Vec<usize> = nv_fixed.map_or_else(|| vec![10, 14, 20, 28, 38], |n| vec![n]);
    let size = loop_size(&sides_in).max(1e-300);
    let gap_rel = if conts.iter().any(|c| *c != Continuity::G0) {
        1e-3
    } else {
        1e-4
    };
    let mut best: Option<(patch_core::loopfill::QuadSolution, f64, usize, usize)> = None;
    'candidates: for &cu in &auto_us {
        for &cv in &auto_vs {
            if cu <= degree || cv <= degree {
                continue;
            }
            let opts = patch_core::loopfill::SolveQuadOptions {
                nu: cu,
                nv: cv,
                degree,
                fair,
                guides: guides.clone(),
                ..Default::default()
            };
            let cand = patch_core::loopfill::solve_quad(&sides_in, &conts, &opts)
                .map_err(|e| refuse(format!("the loop-fill patch failed: {e}")))?;
            let mut worst = 0.0f64;
            for (i, c) in conts.iter().enumerate() {
                let f = &cand.side_fits[i];
                worst = worst.max(f.gap / (gap_rel * size));
                if matches!(c, Continuity::G1 | Continuity::G2) {
                    worst = worst.max(f.angle_eased_deg / G1_TOL_DEG);
                }
                if matches!(c, Continuity::G2) {
                    worst = worst.max(f.curv_eased_rel / G2_TOL_REL);
                }
            }
            if best.as_ref().is_none_or(|(_, bw, _, _)| worst < *bw) {
                best = Some((cand, worst, cu, cv));
            }
            if worst <= 1.0 {
                break 'candidates;
            }
        }
    }
    let (sol, _worst, nu, nv) = best.expect("at least one candidate CV count");
    for (i, c) in conts.iter().enumerate() {
        refuse_unmet_continuity(
            "loop-fill",
            i,
            matches!(c, Continuity::G1 | Continuity::G2),
            matches!(c, Continuity::G2),
            sol.side_fits[i].angle_deg,
            sol.side_fits[i].curv_rel,
        )?;
    }

    if preview {
        let max_gap = sol.side_fits.iter().map(|f| f.gap).fold(0.0f64, f64::max);
        let max_ang = sol
            .side_fits
            .iter()
            .map(|f| f.angle_deg)
            .fold(0.0f64, f64::max);
        let report = [
            max_gap,
            sol.guide_dev,
            max_ang,
            (nu - degree) as f64,
            (nv - degree) as f64,
            1.0,
            degree as f64,
            sol.order.len() as f64,
            sol.sample_uv.iter().map(|v| v.len()).sum::<usize>() as f64,
        ];
        return Ok((
            PatchSolveOut::Preview(preview_vec(
                &sol.cvs,
                &sol.knots_u,
                &sol.knots_v,
                degree,
                degree,
            )),
            report,
        ));
    }

    // Loop-ordered (u, v) samples for the trim edges.
    let mut uv_flat: Vec<f64> = Vec::new();
    let mut counts: Vec<i32> = Vec::with_capacity(sol.order.len());
    for &(inp, rev) in &sol.order {
        let mut uvs = sol.sample_uv[inp].clone();
        if rev {
            uvs.reverse();
        }
        counts.push(uvs.len() as i32);
        for uv in uvs {
            uv_flat.push(uv[0]);
            uv_flat.push(uv[1]);
        }
    }
    let poles: Vec<f64> = sol
        .cvs
        .iter()
        .flatten()
        .flat_map(|p| [p.x, p.y, p.z])
        .collect();
    let max_gap = sol.side_fits.iter().map(|f| f.gap).fold(0.0f64, f64::max);
    let status = unsafe {
        narwhal_occt_adapter_replay_loopfill_build(
            replay.context(),
            curve_count_eff,
            surfaces.len(),
            degree as i32,
            nu as i32,
            nv as i32,
            poles.as_ptr(),
            sol.knots_u.as_ptr(),
            sol.knots_u.len(),
            sol.knots_v.as_ptr(),
            sol.knots_v.len(),
            uv_flat.as_ptr(),
            counts.as_ptr(),
            counts.len(),
            tol.max(2.0 * max_gap),
            edge_indices.len(),
            edge_indices.as_ptr(),
        )
    };
    replay.check(status, "loopfill patch")?;
    let max_ang = sol
        .side_fits
        .iter()
        .map(|f| f.angle_deg)
        .fold(0.0f64, f64::max);
    let report = [
        max_gap,
        sol.guide_dev,
        max_ang,
        (nu - degree) as f64,
        (nv - degree) as f64,
        1.0,
        degree as f64,
        sol.order.len() as f64,
        counts.iter().sum::<i32>() as f64,
    ];
    Ok((
        PatchSolveOut::Face(crate::recipe::serialize_top(&replay)?),
        report,
    ))
}

/// FFI of [`patch_loopfill`]: same contract as [`narwhal_geometry_core_patch_v1`].
///
/// # Safety
///
/// Same requirements as [`narwhal_geometry_core_patch_v1`].
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_patch_loopfill_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    report: *mut f64,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    crate::recipe::write_detail(detail, detail_capacity, "");
    if input_length == 0
        || report.is_null()
        || !crate::span_metadata_is_valid(input, input_length)
        || !crate::output_metadata_is_valid(output, capacity)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    if input_length > crate::MAX_BUFFER_BYTES || capacity > crate::MAX_BUFFER_BYTES {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match patch_loopfill(json) {
            Ok((bytes, r)) => {
                unsafe { std::ptr::copy_nonoverlapping(r.as_ptr(), report, REPORT_LEN) };
                if bytes.len() <= capacity && !bytes.is_empty() {
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// Square: one UNTRIMMED B-spline face through exactly 4 boundary sides
/// (or 3, one corner collapsing), solved by `patch_core::square` (Rust port
/// of blender-nurbs' Square) from OCCT-sampled sides. `continuity`
/// ("G0"/"G1"/"G2", default G1) applies to every surface side; curve sides
/// are G0. `degree_u`/`degree_v` (1..7) and `spans_u`/`spans_v` (0 = auto)
/// are optional. Report: max boundary gap (world), max tangency angle
/// (deg), max curvature mismatch (relative), spans u, spans v, folded net
/// quads, degree u, degree v, side count.
pub fn patch_square(json: &[u8]) -> Result<(Vec<u8>, [f64; 9]), Refusal> {
    match patch_square_inner(json, false)? {
        (PatchSolveOut::Face(bytes), report) => Ok((bytes, report)),
        (PatchSolveOut::Preview(_), _) => Err(refuse("internal: preview result on the build path")),
    }
}

fn patch_square_inner(json: &[u8], preview: bool) -> Result<(PatchSolveOut, [f64; 9]), Refusal> {
    use patch_core::square::SquareCont;
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the Square patch input is not JSON: {e}")))?;
    let input = value
        .as_object()
        .ok_or_else(|| refuse("the Square patch input must be a dict"))?;
    let list = |k: &str| -> Result<Vec<Value>, Refusal> {
        match input.get(k) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(a)) => Ok(a.clone()),
            Some(_) => Err(refuse(format!("patch_square '{k}' must be a list"))),
        }
    };
    let (curves, surfaces) = (list("curves")?, list("surfaces")?);
    let edge_specs = parse_edge_specs(input)?;
    if curves.is_empty() && surfaces.is_empty() && edge_specs.is_empty() {
        return Err(refuse("a Square needs its boundary curves or surfaces"));
    }
    let continuity = match input.get("continuity") {
        None | Some(Value::Null) => SquareCont::G1,
        Some(Value::String(s)) => match s.to_ascii_lowercase().as_str() {
            "free" => SquareCont::Free,
            "g0" => SquareCont::G0,
            "g1" => SquareCont::G1,
            "g2" => SquareCont::G2,
            _ => {
                return Err(refuse(format!(
                    "the Square continuity {s:?} is not implemented (Free, G0, G1 or G2)"
                )))
            }
        },
        Some(_) => return Err(refuse("the Square continuity must be Free, G0, G1 or G2")),
    };
    let opt_int = |k: &str, lo: i64, hi: i64| -> Result<Option<usize>, Refusal> {
        match input.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_i64()
                .filter(|n| (lo..=hi).contains(n))
                .map(|n| Some(n as usize))
                .ok_or_else(|| refuse(format!("the Square '{k}' must be an integer {lo}..{hi}"))),
        }
    };
    let cont_override_sq = |key: &str| -> Result<Option<SquareCont>, Refusal> {
        match input.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(v)) => match v.to_ascii_lowercase().as_str() {
                "free" => Ok(Some(SquareCont::Free)),
                "g0" => Ok(Some(SquareCont::G0)),
                "g1" => Ok(Some(SquareCont::G1)),
                "g2" => Ok(Some(SquareCont::G2)),
                _ => Err(refuse(format!(
                    "the Square '{key}' must be Free, G0, G1 or G2"
                ))),
            },
            Some(_) => Err(refuse(format!(
                "the Square '{key}' must be Free, G0, G1 or G2"
            ))),
        }
    };
    let continuity_a = cont_override_sq("continuity_a")?;
    let continuity_b = cont_override_sq("continuity_b")?;
    let bulge_a = parse_bulge(input, "bulge_a")?.unwrap_or(1.0);
    let bulge_b = parse_bulge(input, "bulge_b")?.unwrap_or(1.0);
    let reverse_pairing = input
        .get("reverse_pairing")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let degree_u = opt_int("degree_u", 1, 7)?;
    let degree_v = opt_int("degree_v", 1, 7)?;
    let spans_u = opt_int("spans_u", 0, 20)?.unwrap_or(0);
    let spans_v = opt_int("spans_v", 0, 20)?.unwrap_or(0);

    let replay = Replay::new(false)?;
    for c in &curves {
        crate::recipe_profiles::push_curve(&replay, c)?;
    }
    for s in &surfaces {
        crate::recipe::eval(&replay, s, 0)?;
    }
    for (surf, _) in &edge_specs {
        crate::recipe::eval(&replay, surf, 0)?;
    }
    let edge_indices: Vec<i32> = edge_specs.iter().map(|(_, i)| *i).collect();
    let sampled_sides = sample_loop_sides(&replay, curves.len(), surfaces.len(), &edge_indices)?;
    let mut sampled_sides = sampled_sides;
    // Two disjoint chains of edges: loft between them (blend_loft, as
    // in Patch), meeting the nearer corners unless reverse_pairing.
    if sampled_sides.len() >= 2 {
        let only: Vec<patch_core::loopfill::Side> =
            sampled_sides.iter().map(|(side, _)| side.clone()).collect();
        let tol_loop = 1e-3 * loop_size(&only);
        let (order, internal, _closing) = chain_gaps(&only);
        let chains = chain_runs(&order, &internal, tol_loop);
        if chains.len() == 2 {
            let merged_a = merge_chain(&only, &chains[0]);
            let mut merged_b = merge_chain(&only, &chains[1]);
            let (a0, a1) = (merged_a.points[0], *merged_a.points.last().unwrap());
            let (b0, b1) = (merged_b.points[0], *merged_b.points.last().unwrap());
            let direct = a0.distance(b0) + a1.distance(b1);
            let crossed = a0.distance(b1) + a1.distance(b0);
            if (crossed < direct) != reverse_pairing {
                merged_b = merged_b.reversed();
            }
            let has_a = chains[0].iter().any(|(i, _)| sampled_sides[*i].1);
            let has_b = chains[1].iter().any(|(i, _)| sampled_sides[*i].1);
            let ord = |has: bool, ov: Option<SquareCont>| {
                if !has {
                    0
                } else {
                    match ov.unwrap_or(continuity) {
                        SquareCont::G2 => 2,
                        SquareCont::G1 => 1,
                        _ => 0,
                    }
                }
            };
            let sol2 = patch_core::square::blend_loft_bulge(
                &merged_a,
                &merged_b,
                ord(has_a, continuity_a),
                ord(has_b, continuity_b),
                bulge_a,
                bulge_b,
            )
            .map_err(|e| refuse(format!("the Square patch failed: {e}")))?;
            if preview {
                let spans_v = sol2.cvs[0].len() - sol2.degree_v;
                return Ok((
                    PatchSolveOut::Preview(preview_vec(
                        &sol2.cvs,
                        &sol2.knots_u,
                        &sol2.knots_v,
                        sol2.degree_u,
                        sol2.degree_v,
                    )),
                    [
                        sol2.gap,
                        sol2.angle_deg,
                        sol2.curv_rel,
                        1.0,
                        spans_v as f64,
                        0.0,
                        sol2.degree_u as f64,
                        sol2.degree_v as f64,
                        2.0,
                    ],
                ));
            }
            let poles: Vec<f64> = sol2
                .cvs
                .iter()
                .flatten()
                .flat_map(|pt| [pt.x, pt.y, pt.z])
                .collect();
            let status = unsafe {
                narwhal_occt_adapter_replay_loopfill_build_untrimmed(
                    replay.context(),
                    curves.len(),
                    surfaces.len(),
                    sol2.degree_u as i32,
                    sol2.degree_v as i32,
                    sol2.cvs.len() as i32,
                    sol2.cvs[0].len() as i32,
                    poles.as_ptr(),
                    sol2.knots_u.as_ptr(),
                    sol2.knots_u.len(),
                    sol2.knots_v.as_ptr(),
                    sol2.knots_v.len(),
                    edge_indices.len(),
                    edge_indices.as_ptr(),
                )
            };
            replay.check(status, "square patch")?;
            let spans_v = sol2.cvs[0].len() - sol2.degree_v;
            let report = [
                sol2.gap,
                sol2.angle_deg,
                sol2.curv_rel,
                1.0,
                spans_v as f64,
                0.0,
                sol2.degree_u as f64,
                sol2.degree_v as f64,
                2.0,
            ];
            return Ok((
                PatchSolveOut::Face(crate::recipe::serialize_top(&replay)?),
                report,
            ));
        }
    }
    let conts: Vec<SquareCont> = sampled_sides
        .iter()
        .map(|(_, has)| if *has { continuity } else { SquareCont::G0 })
        .collect();
    let sides_in: Vec<patch_core::loopfill::Side> =
        sampled_sides.into_iter().map(|(side, _)| side).collect();
    let opts = patch_core::square::SquareOptions {
        degree_u,
        degree_v,
        spans_u,
        spans_v,
        weights: Vec::new(),
    };
    let sol = patch_core::square::square_surface(&sides_in, &conts, &opts)
        .map_err(|e| refuse(format!("the Square patch failed: {e}")))?;
    for (i, c) in conts.iter().enumerate() {
        if let Some(pos) = sol.order.iter().position(|&o| o == i) {
            refuse_unmet_continuity(
                "Square",
                i,
                matches!(c, SquareCont::G1 | SquareCont::G2),
                matches!(c, SquareCont::G2),
                sol.fits[pos].angle_deg,
                sol.fits[pos].curv_rel,
            )?;
        }
    }
    if preview {
        let max_gap = sol.fits.iter().map(|f| f.gap).fold(0.0f64, f64::max);
        let max_ang = sol.fits.iter().map(|f| f.angle_deg).fold(0.0f64, f64::max);
        let max_curv = sol.fits.iter().map(|f| f.curv_rel).fold(0.0f64, f64::max);
        let report = [
            max_gap,
            max_ang,
            max_curv,
            sol.spans.0 as f64,
            sol.spans.1 as f64,
            sol.folds as f64,
            sol.degree.0 as f64,
            sol.degree.1 as f64,
            sides_in.len() as f64,
        ];
        return Ok((
            PatchSolveOut::Preview(preview_vec(
                &sol.cvs,
                &sol.knots_u,
                &sol.knots_v,
                sol.degree.0,
                sol.degree.1,
            )),
            report,
        ));
    }
    let poles: Vec<f64> = sol
        .cvs
        .iter()
        .flatten()
        .flat_map(|p| [p.x, p.y, p.z])
        .collect();
    let status = unsafe {
        narwhal_occt_adapter_replay_loopfill_build_untrimmed(
            replay.context(),
            curves.len(),
            surfaces.len(),
            sol.degree.0 as i32,
            sol.degree.1 as i32,
            sol.cvs.len() as i32,
            sol.cvs[0].len() as i32,
            poles.as_ptr(),
            sol.knots_u.as_ptr(),
            sol.knots_u.len(),
            sol.knots_v.as_ptr(),
            sol.knots_v.len(),
            edge_indices.len(),
            edge_indices.as_ptr(),
        )
    };
    replay.check(status, "square patch")?;
    let max_gap = sol.fits.iter().map(|f| f.gap).fold(0.0f64, f64::max);
    let max_ang = sol.fits.iter().map(|f| f.angle_deg).fold(0.0f64, f64::max);
    let max_curv = sol.fits.iter().map(|f| f.curv_rel).fold(0.0f64, f64::max);
    let report = [
        max_gap,
        max_ang,
        max_curv,
        sol.spans.0 as f64,
        sol.spans.1 as f64,
        sol.folds as f64,
        sol.degree.0 as f64,
        sol.degree.1 as f64,
        sides_in.len() as f64,
    ];
    Ok((
        PatchSolveOut::Face(crate::recipe::serialize_top(&replay)?),
        report,
    ))
}

/// Solve-only preview: runs the loop-fill or Square solve selected by
/// the input's `"method"` ("square" selects Square, anything else
/// loop-fill) and returns the CV grid (see [`PatchSolveOut`]) plus the
/// same report the build path would produce, without building any
/// OCCT face. Used by the host for the live tool-window preview.
pub fn patch_preview(json: &[u8]) -> Result<(Vec<f64>, [f64; 9]), Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the patch preview input is not JSON: {e}")))?;
    let square = value
        .get("method")
        .and_then(Value::as_str)
        .is_some_and(|m| m.eq_ignore_ascii_case("square"));
    let out = if square {
        patch_square_inner(json, true)?
    } else {
        patch_loopfill_inner(json, true)?
    };
    match out {
        (PatchSolveOut::Preview(vals), report) => Ok((vals, report)),
        (PatchSolveOut::Face(_), _) => Err(refuse("internal: face result on the preview path")),
    }
}

/// FFI of [`patch_preview`]: the output buffer holds f64 values
/// (`capacity` counts f64s); returns the value count, or a negative
/// error code with the refusal detail written like the other patch FFIs.
///
/// # Safety
///
/// Same requirements as [`narwhal_geometry_core_patch_v1`], with
/// `output` a writable f64 buffer of `capacity` elements.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_patch_preview_v1(
    input: *const u8,
    input_length: usize,
    output: *mut f64,
    capacity: usize,
    report: *mut f64,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    crate::recipe::write_detail(detail, detail_capacity, "");
    let cap_bytes = capacity.checked_mul(std::mem::size_of::<f64>());
    if input_length == 0
        || report.is_null()
        || (capacity > 0 && output.is_null())
        || !crate::span_metadata_is_valid(input, input_length)
        || input_length > crate::MAX_BUFFER_BYTES
        || cap_bytes.is_none_or(|b| b > crate::MAX_BUFFER_BYTES)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match patch_preview(json) {
            Ok((vals, r)) => {
                unsafe { std::ptr::copy_nonoverlapping(r.as_ptr(), report, REPORT_LEN) };
                if vals.len() <= capacity && !vals.is_empty() {
                    unsafe { std::ptr::copy_nonoverlapping(vals.as_ptr(), output, vals.len()) };
                }
                vals.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// FFI of [`patch_square`]: same contract as [`narwhal_geometry_core_patch_v1`].
///
/// # Safety
///
/// Same requirements as [`narwhal_geometry_core_patch_v1`].
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_patch_square_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    report: *mut f64,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    crate::recipe::write_detail(detail, detail_capacity, "");
    if input_length == 0
        || report.is_null()
        || !crate::span_metadata_is_valid(input, input_length)
        || !crate::output_metadata_is_valid(output, capacity)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    if input_length > crate::MAX_BUFFER_BYTES || capacity > crate::MAX_BUFFER_BYTES {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match patch_square(json) {
            Ok((bytes, r)) => {
                unsafe { std::ptr::copy_nonoverlapping(r.as_ptr(), report, REPORT_LEN) };
                if bytes.len() <= capacity && !bytes.is_empty() {
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// FFI of [`patch`]: writes the BinTools face to `output` and returns its length (a return
/// larger than `capacity` means nothing was written; retry with that capacity), and the
/// report to `report` (`REPORT_LEN` doubles). A refusal returns a negative code and a
/// NUL-terminated message in `detail`.
///
/// # Safety
///
/// `input` readable for `input_length` bytes; `output` writable for `capacity` bytes when
/// `capacity > 0`; `report` writable for `REPORT_LEN` doubles; `detail` writable for
/// `detail_capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_patch_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    report: *mut f64,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    crate::recipe::write_detail(detail, detail_capacity, "");
    if input_length == 0
        || report.is_null()
        || !crate::span_metadata_is_valid(input, input_length)
        || !crate::output_metadata_is_valid(output, capacity)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    if input_length > crate::MAX_BUFFER_BYTES || capacity > crate::MAX_BUFFER_BYTES {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match patch(json) {
            Ok((bytes, r)) => {
                unsafe { std::ptr::copy_nonoverlapping(r.as_ptr(), report, REPORT_LEN) };
                if bytes.len() <= capacity && !bytes.is_empty() {
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// One valid BSPLINE face, nothing else.
    fn faces(bytes: &[u8]) -> usize {
        let i = crate::movability_matrix_tests::inspect(bytes);
        assert_eq!(i.valid, 1, "invalid patch");
        assert_eq!(i.bspline_faces, i.face_count, "not all NURBS");
        i.face_count as usize
    }

    fn line(a: [f64; 3], b: [f64; 3]) -> Value {
        json!({"ctype": "line", "a": a, "b": b})
    }

    /// The saddle z = x*y/10 over [0,10]^2: its four straight boundary lines and the
    /// centre point z(5,5) = 2.5. A plane cannot meet them; the plate must bend.
    fn saddle() -> Value {
        let z = |x: f64, y: f64| x * y / 10.0;
        let p = |x: f64, y: f64| [x, y, z(x, y)];
        json!({
            "curves": [line(p(0.,0.), p(10.,0.)), line(p(10.,0.), p(10.,10.)),
                       line(p(10.,10.), p(0.,10.)), line(p(0.,10.), p(0.,0.))],
            "points": [p(5., 5.)],
            "trim": true, "tol": 1e-3
        })
    }

    /// Curves that lie on each other ended the program inside the plate solver. Each is
    /// one constraint now, in either direction, and an arc is not the line under it.
    #[test]
    fn an_input_picked_twice_counts_once() {
        let once = patch(saddle().to_string().as_bytes()).unwrap();
        let mut v = saddle();
        let mut curves = v["curves"].as_array().unwrap().clone();
        curves.push(curves[0].clone());
        curves.push(line([10., 10., 10.], [10., 0., 0.]));
        v["curves"] = json!(curves);
        let twice = patch(v.to_string().as_bytes()).unwrap();
        assert_eq!(twice, once);
        assert_eq!((twice.1[5], twice.1[7]), (1.0, 5.0), "{:?}", twice.1);

        let corner = [
            line([-9., 0., -7.], [-5., 0., -7.]),
            line([-9., 0., -9.], [-9., 0., -7.]),
        ];
        let [a, b] = &corner;
        let four = json!({"curves": [a, b, a, b], "trim": true, "tol": 1e-2});
        let (_, r) = patch(four.to_string().as_bytes()).unwrap();
        assert_eq!(r[7], 2.0, "{r:?}");
        let same = json!({"curves": [a, a], "tol": 1e-2});
        assert!(
            patch(same.to_string().as_bytes()).is_err(),
            "one line has no plane"
        );

        // An arc over the line, with the same ends.
        let bow = json!({"ctype": "arc", "center": [5., 0., 0.], "normal": [0., -1., 0.],
            "xaxis": [1., 0., 0.], "radius": 5.0, "start": 0.0, "end": std::f64::consts::PI});
        let two = json!({"curves": [line([0., 0., 0.], [10., 0., 0.]), bow], "tol": 1e-2});
        let (_, r) = patch(two.to_string().as_bytes()).unwrap();
        assert_eq!(r[7], 2.0, "{r:?}");
    }

    fn loopfill_saddle() -> Value {
        let z = |x: f64, y: f64| x * y / 10.0;
        let p = |x: f64, y: f64| [x, y, z(x, y)];
        json!({
            "curves": [line(p(0.,0.), p(10.,0.)), line(p(10.,0.), p(10.,10.)),
                       line(p(10.,10.), p(0.,10.)), line(p(0.,10.), p(0.,0.))],
            "cvs_u": 12, "cvs_v": 12, "degree": 3, "tol": 1e-3
        })
    }

    #[test]
    fn loopfill_curves_only_makes_one_trimmed_face() {
        let (bytes, r) = patch_loopfill(loopfill_saddle().to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[5], 1.0, "trimmed {r:?}");
        assert_eq!((r[3], r[4]), (9.0, 9.0), "spans {r:?}");
        assert!(r[0] < 2e-2, "loop deviation {}", r[0]);
    }

    #[test]
    fn loopfill_guide_curve_is_passed_through() {
        let mut v = loopfill_saddle();
        let guide: Vec<Value> = (0..=20)
            .map(|i| {
                let t = i as f64 / 20.0;
                json!([
                    10.0 * t,
                    10.0 * t,
                    t * 10.0 * t / 10.0 + 1.5 * (std::f64::consts::PI * t).sin()
                ])
            })
            .collect();
        v["guides"] = json!([guide]);
        let (bytes, r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert!(r[1] < 0.35, "guide deviation {}", r[1]);
    }

    #[test]
    fn unmet_requested_continuity_is_refused_by_name() {
        // G2 requested but curvature mismatch beyond tolerance.
        let e = refuse_unmet_continuity("loop-fill", 2, true, true, 0.01, 0.5).unwrap_err();
        assert!(e.detail.contains("G2"), "{}", e.detail);
        assert!(e.detail.contains("nothing was created"), "{}", e.detail);
        // G1 requested but tangency beyond tolerance.
        let e = refuse_unmet_continuity("Square", 0, true, false, 2.0, 0.0).unwrap_err();
        assert!(e.detail.contains("G1"), "{}", e.detail);
        // Held requests pass, and sides without a continuity request
        // are never refused for their measured numbers.
        assert!(refuse_unmet_continuity("loop-fill", 1, true, true, 0.05, 0.05).is_ok());
        assert!(refuse_unmet_continuity("loop-fill", 1, false, false, 90.0, 9.0).is_ok());
    }

    #[test]
    fn preview_loopfill_returns_cv_grid_without_building() {
        let mut v = loopfill_saddle();
        v["method"] = json!("loopfill");
        let (vals, r) = patch_preview(v.to_string().as_bytes()).unwrap();
        // Header: nu, nv, degree_u, degree_v (12x12 CVs at degree 3 here).
        assert_eq!(&vals[0..4], &[12.0, 12.0, 3.0, 3.0], "{r:?}");
        let nk = vals[4] as usize + vals[5] as usize;
        assert_eq!(vals.len(), 6 + nk + 12 * 12 * 3);
        assert!(vals[6..].iter().all(|x| x.is_finite()));
    }

    #[test]
    fn preview_square_returns_cv_grid_without_building() {
        let mut v = loopfill_saddle();
        v.as_object_mut().unwrap().remove("cvs_u");
        v.as_object_mut().unwrap().remove("cvs_v");
        v.as_object_mut().unwrap().remove("degree");
        v["method"] = json!("square");
        let (vals, _r) = patch_preview(v.to_string().as_bytes()).unwrap();
        let (nu, nv) = (vals[0] as usize, vals[1] as usize);
        assert!(nu >= 4 && nv >= 4, "dims {nu}x{nv}");
        let nk = vals[4] as usize + vals[5] as usize;
        assert_eq!(vals.len(), 6 + nk + nu * nv * 3);
    }

    #[test]
    fn auto_loopfill_cv_counts_still_build_one_face() {
        let mut v = loopfill_saddle();
        v.as_object_mut().unwrap().remove("cvs_u");
        v.as_object_mut().unwrap().remove("cvs_v");
        let (bytes, r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert!(r[3] >= 1.0 && r[4] >= 1.0, "auto spans chosen: {r:?}");
    }

    fn two_chains() -> Vec<Value> {
        vec![
            line([0., 0., 0.], [5., 0., 0.]),
            line([5., 0., 0.], [10., 0., 0.]),
            line([0., 10., 2.], [5., 10., 2.]),
            line([5., 10., 2.], [10., 10., 2.]),
        ]
    }

    #[test]
    fn blend_two_chains_builds_in_loopfill_and_square() {
        for reverse in [false, true] {
            let v = json!({"curves": two_chains(), "tol": 1e-3,
                           "reverse_pairing": reverse});
            let (bytes, _r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
            assert_eq!(faces(&bytes), 1, "loopfill reverse={reverse}");
            let (bytes, _r) = patch_square(v.to_string().as_bytes()).unwrap();
            assert_eq!(faces(&bytes), 1, "square reverse={reverse}");
        }
    }

    #[test]
    fn loopfill_refuses_bad_continuity_and_empty_input() {
        let mut v = loopfill_saddle();
        v["continuity"] = json!("G9");
        let e = patch_loopfill(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("continuity"), "{}", e.detail);
        let e = patch_loopfill(b"{}").unwrap_err();
        assert!(e.detail.contains("loop"), "{}", e.detail);
    }

    #[test]
    fn square_curves_only_makes_one_untrimmed_face() {
        let mut v = loopfill_saddle();
        v.as_object_mut().unwrap().remove("cvs_u");
        v.as_object_mut().unwrap().remove("cvs_v");
        v.as_object_mut().unwrap().remove("degree");
        let (bytes, r) = patch_square(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[5], 0.0, "untrimmed, clean net {r:?}");
        assert!(r[0] < 1e-2, "boundary gap {}", r[0]);
    }

    #[test]
    fn loopfill_picked_edges_of_one_face_fill_it() {
        // All four edges of one planar face, picked by index: the loop fill
        // is the plane itself, trimmed to those edges.
        let surf = quad([[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]]);
        let edges: Vec<Value> = (0..4)
            .map(|i| json!({"surface": surf, "edge": i}))
            .collect();
        let v = json!({"edges": edges, "cvs_u": 12, "cvs_v": 12, "degree": 3, "tol": 1e-3});
        let (bytes, r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[5], 1.0, "trimmed {r:?}");
        assert!(r[0] < 1e-2, "loop deviation {}", r[0]);
    }

    #[test]
    fn square_refuses_wrong_side_count() {
        let v = json!({"curves": [line([0.,0.,0.], [10.,0.,0.])]});
        let e = patch_square(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("Square needs"), "{}", e.detail);
    }

    #[test]
    fn loopfill_two_disjoint_edges_loft_between_them() {
        // Two opposite edges of a square opening: a loft between them
        // (Square with straight connectors), untrimmed.
        let v = json!({"curves": [line([0.,0.,0.], [10.,0.,0.]), line([0.,10.,0.], [10.,10.,0.])],
            "continuity": "G1", "tol": 1e-3});
        let (bytes, r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[5], 0.0, "untrimmed loft {r:?}");
        assert!(r[0] < 1e-2, "boundary gap {}", r[0]);
    }

    #[test]
    fn loopfill_three_edges_of_a_loop_close_with_one_connector() {
        // Three edges of the square opening: the closing connector fills
        // the fourth side; result is the trimmed plane.
        let v = json!({"curves": [line([0.,0.,0.], [10.,0.,0.]), line([10.,0.,0.], [10.,10.,0.]),
            line([10.,10.,0.], [0.,10.,0.])], "tol": 1e-3});
        let (bytes, r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[5], 1.0, "trimmed {r:?}");
        assert!(r[0] < 1e-2, "loop deviation {}", r[0]);
    }

    #[test]
    fn loopfill_three_disjoint_sections_loft_through_them() {
        let arc = |x: f64| {
            json!({"ctype": "arc", "center": [x, 0.0, 0.0], "normal": [1.0, 0.0, 0.0],
                "xaxis": [0.0, 1.0, 0.0], "radius": 5.0, "start": 0.0,
                "end": std::f64::consts::PI})
        };
        let v = json!({"curves": [arc(0.0), arc(5.0), arc(10.0)], "tol": 1e-3});
        let (bytes, r) = patch_loopfill(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[5], 0.0, "untrimmed loft {r:?}");
        assert!(r[0] < 0.05, "section deviation {}", r[0]);
    }

    #[test]
    fn a_saddle_patch_meets_its_boundary_and_point_and_is_trimmed() {
        let (bytes, r) = patch(saddle().to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        // MEASURED: the plate meets its constraint samples within 2e-7, and the 10 x 10
        // cubic NURBS of it within 1.2e-3 of the boundary lines (the plate's corner terms
        // are not polynomial) -- approximate, and reported as such.
        assert!(r[0] < 2e-3, "curve deviation {}", r[0]);
        assert!(r[6] < 1e-5, "plate G0 error {}", r[6]);
        assert!(r[1] < 1e-3, "point deviation {}", r[1]);
        // A plane through the boundary misses the centre point by 2.5: the patch bends.
        let (_, r20) = {
            let mut v = saddle();
            v["spans_u"] = json!(20);
            v["spans_v"] = json!(20);
            patch(v.to_string().as_bytes()).unwrap()
        };
        assert!(
            r20[0] < r[0] / 2.0,
            "more spans fit closer: {} vs {}",
            r20[0],
            r[0]
        );
        assert_eq!((r[3], r[4]), (10.0, 10.0), "spans {r:?}");
        assert_eq!(r[5], 1.0, "trimmed {r:?}");
        assert_eq!(r[7], 5.0);
    }

    /// Stiffness > 1 bends the fit less: with the centre point raised 1.5 off the saddle
    /// (the boundary's own bilinear surface has no bending), a stiffer patch stays nearer
    /// the saddle, so it passes FARTHER from the point -- measured, and reported.
    #[test]
    fn stiffness_bends_less_and_reports_the_deviation() {
        let at = |s: f64| {
            let mut v = saddle();
            v["points"] = json!([[5.0, 5.0, 4.0]]);
            v["stiffness"] = json!(s);
            let (bytes, r) = patch(v.to_string().as_bytes()).unwrap();
            assert_eq!(faces(&bytes), 1);
            r
        };
        let (soft, stiff, very) = (at(1.0), at(50.0), at(5000.0));
        assert!(soft[1] < 1e-2, "Stiffness=1 meets the point: {}", soft[1]);
        assert!(
            stiff[1] > 10.0 * soft[1].max(1e-4),
            "{} vs {}",
            stiff[1],
            soft[1]
        );
        assert!(very[1] > stiff[1], "{} vs {}", very[1], stiff[1]);
        assert!(very[1] < 1.5 + 1e-3, "never past the saddle: {}", very[1]);
        let mut v = saddle();
        v["stiffness"] = json!(0.5);
        let e = patch(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("stiffness"), "{}", e.detail);
    }

    #[test]
    fn auto_spans_plate_chooses_a_span_count() {
        let mut v = saddle();
        v["spans_u"] = json!(0);
        v["spans_v"] = json!(0);
        let (bytes, r) = patch(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert!(r[3] >= 4.0 && r[4] >= 4.0, "auto spans chosen: {r:?}");
    }

    #[test]
    fn span_counts_are_exact() {
        let mut v = saddle();
        v["spans_u"] = json!(4);
        v["spans_v"] = json!(7);
        let (_, r) = patch(v.to_string().as_bytes()).unwrap();
        assert_eq!((r[3], r[4]), (4.0, 7.0));
    }

    #[test]
    fn untrimmed_when_asked() {
        let mut v = saddle();
        v["trim"] = json!(false);
        let (_, r) = patch(v.to_string().as_bytes()).unwrap();
        assert_eq!(r[5], 0.0);
    }

    /// SamplePointSpacing reaches the plate: 10-long lines sampled every 0.5 are 21 points
    /// each, every 100 the 8-point minimum (MEASURED help), (the sloped sides, 14.1 long, 30), every 100 the minimum.
    #[test]
    fn sample_point_spacing_sets_the_samples_per_curve() {
        let at = |d: Value| {
            let mut v = saddle();
            v["sample_spacing"] = d;
            patch(v.to_string().as_bytes())
        };
        // Two lines 10 long (21 samples), two 10*sqrt(2) long (30).
        assert_eq!(at(json!(0.5)).unwrap().1[8], 102.0);
        assert_eq!(at(json!(100.0)).unwrap().1[8], 32.0);
        assert_eq!(at(Value::Null).unwrap().1[8], 4.0 * 40.0);
        let e = at(json!(-1.0)).unwrap_err();
        assert!(e.detail.contains("spacing"), "{}", e.detail);
    }

    /// PreserveEdges holds the starting surface's boundary: a flat 10x10 start, one raised
    /// point in the middle. Preserved, the boundary stays within tolerance; the 4 clamped
    /// edges count as constraints.
    #[test]
    fn preserve_edges_holds_the_starting_boundary() {
        let start = quad([[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]]);
        let run = |preserve: bool| {
            let v = json!({"points": [[5.,5.,3.],[2.,2.,0.],[8.,2.,0.],[5.,8.,0.]],
                "start": start, "preserve": preserve, "tol": 1e-3});
            patch(v.to_string().as_bytes())
        };
        let (bytes, r) = run(true).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert_eq!(r[7], 8.0, "4 points + 4 clamped edges: {r:?}");
        assert!(r[0] < 1e-2, "boundary held: {r:?}");
        assert_eq!(run(false).unwrap().1[7], 4.0);
        let v = json!({"points": [[0,0,0],[10,0,0],[0,10,0]], "preserve": true});
        let e = patch(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("starting surface"), "{}", e.detail);
    }

    fn quad(p: [[f64; 3]; 4]) -> Value {
        json!({"kind": "edge_surface", "curves": [line(p[0], p[1]), line(p[1], p[2]),
            line(p[2], p[3]), line(p[3], p[0])]})
    }

    /// Two sloped strips (rising 1 in 2 at y = 0..2, falling at y = 8..10): with
    /// AdjustTangency the patch leaves along each strip's slope.
    fn bridge(tangency: bool) -> [f64; REPORT_LEN] {
        let a = quad([[0., 0., 0.], [10., 0., 0.], [10., 2., 1.], [0., 2., 1.]]);
        let b = quad([[0., 8., 1.], [10., 8., 1.], [10., 10., 0.], [0., 10., 0.]]);
        let v = json!({"surfaces": [a, b], "tangency": tangency, "tol": 1e-3});
        let (bytes, r) = patch(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        r
    }

    #[test]
    fn adjust_tangency_matches_the_surfaces_along_naked_edges() {
        let (g1, g0) = (bridge(true), bridge(false));
        assert_eq!(g1[7], 8.0, "8 naked edges");
        assert!(g1[2] < 1.0, "tangent within 1 degree: {g1:?}");
        assert!(
            g1[2] < g0[2],
            "tangency improves the angle: {} vs {}",
            g1[2],
            g0[2]
        );
    }

    /// Two raised points pull the surface: the deviation to them is reported, not hidden.
    #[test]
    fn points_only_need_three() {
        let v = json!({"points": [[0,0,0],[1,0,0]]});
        let e = patch(v.to_string().as_bytes()).unwrap_err();
        assert!(e.detail.contains("three points"), "{}", e.detail);
        let v = json!({"points": [[0,0,0],[10,0,0],[0,10,0],[10,10,1],[5,5,3]], "tol": 1e-3});
        let (bytes, r) = patch(v.to_string().as_bytes()).unwrap();
        assert_eq!(faces(&bytes), 1);
        assert!(r[1] < 1e-2, "point deviation {}", r[1]);
    }
}
