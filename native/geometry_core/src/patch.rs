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
                .filter(|n| (1..=100).contains(n))
                .map(|n| n as u32)
                .ok_or_else(|| refuse(format!("patch '{k}' must be an integer 1..100"))),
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
