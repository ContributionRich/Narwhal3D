// SPDX-License-Identifier: GPL-3.0-or-later
//! The assistant's exact geometry reads (MEASURED narwhal3d/ai_modeling.py): every value
//! comes from the document's exact geometry -- OCCT on the object's exact shape (its
//! master or exact brep form, a curve's exact wire) or openNURBS curve evaluation
//! (pure_core's line-for-line `ON_NurbsCurve::Evaluate` port). Display meshes are never
//! read. The workflow session owns every policy (pagination, summaries, admission,
//! reports); these functions only gather the exact facts it asks for.

use super::rpc;
use hd::display::{DisplayGeometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::{curvature, nearest::Nurbs};
use serde_json::{json, Value};
use std::sync::Arc;

/// The document facts a read reports with (`model.unit_system()`, tolerance, and the
/// modeling context's session + fingerprint).
pub(super) struct Facts {
    pub units: String,
    pub tolerance: f64,
    pub session: Value,
    pub fingerprint: Value,
}

impl Facts {
    pub fn of(context: &Value, doc: &hd::Document) -> Self {
        Facts {
            units: context["units"].as_str().unwrap_or("").to_string(),
            tolerance: doc.units().1,
            session: context["document_session"].clone(),
            fingerprint: context["fingerprint"].clone(),
        }
    }
    fn pin(&self) -> Value {
        json!({"document_session":self.session,"fingerprint":self.fingerprint})
    }
}

fn object(doc: &hd::Document, text: &str) -> Option<hd::Id> {
    hd::Id::parse_uuid(text).filter(|id| doc.object(*id).is_some())
}

/// `bridge._occt_operand`: an exact solid/surface shape. Curves, meshes and points are not
/// operands (they have no master or recipe in the Blender host); a mesh never is.
fn exact_operand(doc: &hd::Document, id: hd::Id) -> Option<Arc<[u8]>> {
    let class = &doc.object(id)?.geometry.class;
    if [
        "Curve",
        "Mesh",
        "Point",
        "Annotation",
        "Text",
        "Dimension",
        "Leader",
    ]
    .iter()
    .any(|k| class.contains(k))
    {
        return None;
    }
    doc.exact_shape_of(id).ok()
}

/// OCCT `BRepExtrema_DistShapeShape` between two exact shapes.
#[cfg(feature = "exact")]
fn min_distance(a: &[u8], b: &[u8]) -> Option<f64> {
    extern "C" {
        fn narwhal_geometry_core_minimum_distance_v1(
            a: *const u8,
            a_len: usize,
            b: *const u8,
            b_len: usize,
            out: *mut f64,
        ) -> i64;
    }
    let mut d = f64::NAN;
    let status = unsafe {
        narwhal_geometry_core_minimum_distance_v1(a.as_ptr(), a.len(), b.as_ptr(), b.len(), &mut d)
    };
    (status == 0).then_some(d)
}
#[cfg(not(feature = "exact"))]
fn min_distance(_: &[u8], _: &[u8]) -> Option<f64> {
    None
}

/// OCCT exact distance from each point to a shape (a curve's wire).
#[cfg(feature = "exact")]
pub(crate) fn distances(shape: &[u8], points: &[[f64; 3]]) -> Option<Vec<f64>> {
    extern "C" {
        fn narwhal_geometry_core_distances_v1(
            data: *const u8,
            len: usize,
            points: *const f64,
            count: usize,
            out: *mut f64,
        ) -> i64;
    }
    let flat: Vec<f64> = points.iter().flatten().copied().collect();
    let mut out = vec![f64::NAN; points.len()];
    let status = unsafe {
        narwhal_geometry_core_distances_v1(
            shape.as_ptr(),
            shape.len(),
            flat.as_ptr(),
            points.len(),
            out.as_mut_ptr(),
        )
    };
    (status == 0).then_some(out)
}
#[cfg(not(feature = "exact"))]
pub(crate) fn distances(_: &[u8], _: &[[f64; 3]]) -> Option<Vec<f64>> {
    None
}

/// MEASURED ai_modeling.py `measure_objects`: OCCT's exact shape-to-shape distance;
/// never a tessellated proxy.
pub(super) fn measure_objects(doc: &hd::Document, f: &Facts, left: &str, right: &str) -> Value {
    let (Some(a), Some(b)) = (object(doc, left), object(doc, right)) else {
        return json!({"available":false,"code":"object_not_found"});
    };
    let (Some(sa), Some(sb)) = (exact_operand(doc, a), exact_operand(doc, b)) else {
        return json!({"available":false,"code":"exact_shape_required",
            "supported":"analytic solids/surfaces with registered masters or rebuildable recipes"});
    };
    match min_distance(&sa, &sb) {
        Some(d) if d.is_finite() && d >= 0.0 => json!({"available":true,"left":left,
            "right":right,"distance":d,"units":f.units,"within_tolerance":d <= f.tolerance,
            "method":"occt_exact_shape_distance","unified_solid_verified":false}),
        _ => json!({"available":false,"code":"exact_distance_failed"}),
    }
}

/// MEASURED ai_modeling.py `clearance_report`: the session admits the pairs, the exact
/// distances are measured as `measure_objects` does, and the session builds the report
/// pinned to the document before and after.
pub(super) fn clearance_report(
    handle: u64,
    doc: &hd::Document,
    before: &Facts,
    after: impl Fn() -> Facts,
    args: &Value,
) -> Value {
    let fail = |code: &str| {
        json!({"available":false,"complete":false,"incomplete":false,"code":code,
            "geometry_changed":false})
    };
    let pairs = args["pairs"].as_array().cloned().unwrap_or_default();
    let mut seen = std::collections::BTreeSet::new();
    let mut admissions = Vec::new();
    for pair in &pairs {
        for oid in [&pair["left"], &pair["right"]] {
            let oid = oid.as_str().unwrap_or("");
            if !seen.insert(oid.to_lowercase()) {
                continue;
            }
            let id = object(doc, oid);
            let is_mesh = id.is_some_and(|id| {
                doc.object(id)
                    .is_some_and(|o| o.geometry.class.contains("Mesh"))
            });
            let has_exact = id.is_some_and(|id| !is_mesh && exact_operand(doc, id).is_some());
            admissions.push(
                json!({"object_id":oid,"exists":id.is_some(),"is_mesh":is_mesh,
                "has_exact_shape":has_exact}),
            );
        }
    }
    if let Err(code) = rpc(
        handle,
        &json!({"op":"clearance_report_admit","pairs":pairs,"threshold":args["threshold"],
            "admissions":admissions}),
    ) {
        return fail(&code);
    }
    let measurements: Vec<Value> = pairs
        .iter()
        .map(|p| {
            let (l, r) = (
                p["left"].as_str().unwrap_or(""),
                p["right"].as_str().unwrap_or(""),
            );
            let row = measure_objects(doc, before, l, r);
            if row["available"] == true {
                json!({"left":l,"right":r,"available":true,"distance":row["distance"],
                    "within_tolerance":row["within_tolerance"],"code":null})
            } else {
                json!({"left":l,"right":r,"available":false,"distance":null,
                    "within_tolerance":null,
                    "code":row["code"].as_str().unwrap_or("exact_distance_failed")})
            }
        })
        .collect();
    let after = after();
    match rpc(
        handle,
        &json!({"op":"clearance_report","pairs":pairs,"threshold":args["threshold"],
            "units":before.units,"admissions":admissions,"measurements":measurements,
            "before_context":before.pin(),"after_context":after.pin(),"cancelled":false}),
    ) {
        Ok(v) => v,
        Err(code) => fail(&code),
    }
}

/// `_inspection_curve`: the object's exact NURBS curve (openNURBS form).
fn curve(doc: &hd::Document, text: &str) -> Result<NurbsCurve, &'static str> {
    let id = object(doc, text).ok_or("object_not_found")?;
    if !doc
        .object(id)
        .is_some_and(|o| o.geometry.class.contains("Curve"))
    {
        return Err("curve_required");
    }
    match doc.display(id) {
        Ok(DisplayGeometry::Curve(c)) if c.dim == 3 => Ok(c),
        _ => Err("curve_nurbs_unavailable"),
    }
}

fn eval(c: &NurbsCurve) -> Result<Nurbs<'_>, &'static str> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).ok_or("curve_nurbs_unavailable")
}

fn euclid(c: &NurbsCurve) -> Vec<[f64; 3]> {
    c.cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

/// `ON_Curve::IsClosed`: the ends meet.
fn is_closed(n: &Nurbs) -> bool {
    let (t0, t1) = n.domain();
    let (a, b) = (n.point(t0), n.point(t1));
    let d = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
    d <= 1e-12 * (1.0 + a.iter().map(|v| v.abs()).fold(0.0, f64::max))
}

/// OURS (`ON_Curve::IsPlanar(tolerance)`): every control point lies within `tol` of one
/// plane, which bounds the whole curve (convex hull); a linear curve is planar.
fn is_planar(c: &NurbsCurve, tol: f64) -> bool {
    let p = euclid(c);
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let len = |a: [f64; 3]| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let Some(&o) = p.first() else {
        return false;
    };
    let Some(far) = p
        .iter()
        .copied()
        .max_by(|a, b| len(sub(*a, o)).total_cmp(&len(sub(*b, o))))
    else {
        return false;
    };
    let axis = sub(far, o);
    if len(axis) <= tol {
        return true;
    }
    let Some(n) = p
        .iter()
        .map(|q| cross(axis, sub(*q, o)))
        .max_by(|a, b| len(*a).total_cmp(&len(*b)))
    else {
        return true;
    };
    let nl = len(n);
    if nl / len(axis) <= tol {
        return true;
    }
    let n = n.map(|v| v / nl);
    p.iter().all(|q| {
        let d = sub(*q, o);
        (d[0] * n[0] + d[1] * n[1] + d[2] * n[2]).abs() <= tol
    })
}

/// The parameter at a fraction of the curve's domain.
fn at(n: &Nurbs, fraction: f64) -> f64 {
    let (t0, t1) = n.domain();
    t0 + (t1 - t0) * fraction
}

/// MEASURED ai_modeling.py `sample_curve`: exact evaluations at fractions of the curve
/// domain (point, unit tangent, curvature magnitude), not a refit.
pub(super) fn sample_curve(doc: &hd::Document, f: &Facts, args: &Value) -> Result<Value, String> {
    let oid = args["object_id"].as_str().ok_or("invalid_arguments")?;
    let count = args["sample_count"].as_u64().ok_or("invalid_arguments")? as usize;
    let from = args["from_fraction"].as_f64().ok_or("invalid_arguments")?;
    let to = args["to_fraction"].as_f64().ok_or("invalid_arguments")?;
    if count < 2 {
        return Err("invalid_arguments".into());
    }
    let c = curve(doc, oid)?;
    let n = eval(&c)?;
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let fraction = from + (to - from) * i as f64 / (count - 1) as f64;
        let k = curvature::curve_curvature_at(&n, at(&n, fraction))
            .map_err(|_| "curve_evaluation_failed")?;
        let kappa = k.curvature.is_finite().then_some(k.curvature);
        rows.push(json!([fraction, k.point, k.tangent, kappa]));
    }
    Ok(
        json!({"object_id":oid,"available":true,"degree":c.order - 1,
        "closed":is_closed(&n),"planar":is_planar(&c, f.tolerance),
        "control_point_count":c.cv_count(),"sample_count":count,
        "parameterization":"normalized_curve_domain_not_arc_length",
        "sample_layout":"[fraction, point_xyz, unit_tangent_xyz, curvature_magnitude]",
        "samples":rows,"units":f.units,"geometry_changed":false}),
    )
}

/// MEASURED ai_modeling.py `compare_curves_approx`: points on each curve, at equal
/// fractions of its domain, measured by OCCT to the OTHER curve's exact wire; the session
/// summarizes (a sampled maximum, not a global bound).
pub(super) fn compare_curves(
    handle: u64,
    doc: &hd::Document,
    f: &Facts,
    args: &Value,
) -> Result<Value, String> {
    let left = args["left"].as_str().ok_or("invalid_arguments")?;
    let right = args["right"].as_str().ok_or("invalid_arguments")?;
    let count = args["sample_count"].as_u64().ok_or("invalid_arguments")? as usize;
    if count < 2 {
        return Err("invalid_arguments".into());
    }
    let curves = [curve(doc, left)?, curve(doc, right)?];
    let wires = [left, right].map(|o| object(doc, o).and_then(|id| doc.exact_shape_of(id).ok()));
    let [Some(wl), Some(wr)] = wires else {
        return Err("exact_curve_conversion_unavailable".into());
    };
    let mut rows = Vec::new();
    for (c, target) in curves.iter().zip([&wr, &wl]) {
        let n = eval(c)?;
        let pts: Vec<[f64; 3]> = (0..count)
            .map(|i| n.point(at(&n, i as f64 / (count - 1) as f64)))
            .collect();
        let d = distances(target, &pts).ok_or("exact_curve_distance_failed")?;
        if d.iter().any(|v| !(0.0..f64::INFINITY).contains(v)) {
            return Err("exact_curve_distance_failed".into());
        }
        rows.push(d);
    }
    let mut out = rpc(
        handle,
        &json!({"op":"curve_comparison_summary","forward":rows[0],"reverse":rows[1]}),
    )?;
    for (k, v) in [
        ("available", json!(true)),
        ("left", json!(left)),
        ("right", json!(right)),
        ("units", json!(f.units)),
        (
            "control_point_counts",
            json!([curves[0].cv_count(), curves[1].cv_count()]),
        ),
        ("geometry_changed", json!(false)),
    ] {
        out[k] = v;
    }
    Ok(out)
}

/// MEASURED ai_modeling.py `curve_detail_page`: the curve's exact NURBS data, homogeneous
/// control points and openNURBS knots; the session pages, budgets and pins the revision
/// (the document fingerprint is the modeling context's).
pub(super) fn curve_detail_page(
    handle: u64,
    doc: &hd::Document,
    f: &Facts,
    args: &Value,
) -> Result<Value, String> {
    let oid = args["object_id"].as_str().ok_or("object_not_found")?;
    let c = curve(doc, oid)?;
    let n = eval(&c)?;
    let mut payload = json!({"op":"curve_detail_page","object_id":oid,"degree":c.order - 1,
        "closed":is_closed(&n),
        "control_points":c.cvs.chunks_exact(4).collect::<Vec<_>>(),
        "knots":c.knots,"page_kind":args["page_kind"],"start":args["start"],
        "limit":args["limit"],"document_fingerprint":f.fingerprint});
    if let Some(t) = args.get("revision_token").filter(|t| !t.is_null()) {
        payload["revision_token"] = t.clone();
    }
    rpc(handle, &payload)
}

/// MEASURED ai_modeling.py `_CURVE_DETAIL_PAGE_CODES`: the codes a page refusal may
/// name; any other is `curve_detail_page_unavailable`.
pub(super) const CURVE_DETAIL_PAGE_CODES: [&str; 17] = [
    "object_not_found",
    "curve_required",
    "curve_nurbs_unavailable",
    "invalid_curve_detail_page_arguments",
    "revision_token_required",
    "stale_revision_token",
    "start_out_of_range",
    "page_byte_budget_exceeded",
    "invalid_object_id",
    "invalid_curve_degree",
    "invalid_control_point_count",
    "invalid_knot_count",
    "invalid_control_point",
    "invalid_control_point_weight",
    "invalid_knot_value",
    "non_monotonic_knots",
    "invalid_document_fingerprint",
];

/// MEASURED ai_modeling.py `read_recipe_lineage`: the object's recipe and master facts;
/// the session redacts and bounds the summary.
pub(super) fn recipe_lineage(handle: u64, doc: &hd::Document, oid: &str) -> Result<Value, String> {
    let Some(id) = object(doc, oid) else {
        return rpc(
            handle,
            &json!({"op":"summarize_recipe_lineage","object_id":oid,"object_found":false}),
        );
    };
    let o = doc.object(id).ok_or("object_not_found")?;
    let valid = doc.display(id).is_ok();
    let recipe = if valid {
        o.geometry
            .recipe()
            .and_then(|r| serde_json::from_str::<Value>(r).ok())
    } else {
        None
    };
    // DERIVED (host_document audit, the native `kernel.honesty_problem`): a declared
    // analytic master that is missing, or a master the geometry does not declare.
    let declared = o.geometry.user_string(hd::REPRESENTATION_KEY);
    let honesty = valid && (o.master.is_some() != (declared == Some(hd::ANALYTIC_MASTER)));
    rpc(
        handle,
        &json!({"op":"summarize_recipe_lineage","object_id":oid,"object_found":true,
            "geometry_valid":valid,"has_exact_master":valid && o.master.is_some(),
            "honesty_problem_present":honesty,"recipe":recipe}),
    )
}
