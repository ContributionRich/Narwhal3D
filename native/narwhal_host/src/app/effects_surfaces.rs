// SPDX-License-Identifier: GPL-3.0-or-later
//! Document effects of command_core's surface commands (`surface_cmds`): PlanarSrf, EdgeSrf,
//! Cap, ExtrudeSrf, ExtrudeCrvToPoint, ExtrudeCrvTapered, Sweep1 and OffsetSrf. Every result
//! is an exact geometry_core recipe replayed through OCCT (never faceted) and published as
//! ONE Undo record; anything the recipe cannot carry is refused by name and changes nothing.
use super::{exact_solid, nurbs_profile, App};
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::engine::CommandId;
use narwhal_command_core::other_commands::planarsrf_plan as psp;
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};
use serde_json::{json, Value};

type P3 = [f64; 3];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn curve_named<'a>(
    doc: &'a Document,
    name: &str,
    picked: &'a std::collections::HashMap<String, NurbsCurve>,
) -> Result<&'a NurbsCurve, String> {
    if let Some(c) = picked.get(name) {
        return Ok(c);
    }
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Curve(c) => Ok(c),
            _ => Err(format!("{name}: not a curve")),
        },
        None => Err(format!("{name}: no longer in the document")),
    }
}

/// The exact recipe of a surface/polysurface/solid object (its operand `a`).
fn recipe_named(doc: &Document, name: &str) -> Result<Value, String> {
    match doc.objects.iter().find(|o| o.id_string() == name) {
        Some(o) => match &o.geometry {
            Geometry::Solid(crate::exact::Source::Recipe(j)) => {
                serde_json::from_str(j).map_err(|e| e.to_string())
            }
            Geometry::Solid(_) => Err(format!(
                "{name}: an exact object without a recipe is not supported in the native host yet"
            )),
            _ => Err(format!("{name}: not a surface or polysurface")),
        },
        None => Err(format!("{name}: no longer in the document")),
    }
}

fn closed(c: &NurbsCurve) -> bool {
    let p = crate::tess::sample_curve(c, 0.0);
    p.len() > 2 && {
        let d = sub(p[0], p[p.len() - 1]);
        dot(d, d).sqrt() <= 1e-9 * (1.0 + dot(p[0], p[0]).sqrt())
    }
}

/// The plane normal of a planar curve (Newell's method on exact samples), if it is planar.
pub(super) fn plane_normal(c: &NurbsCurve) -> Option<P3> {
    let p = crate::tess::sample_curve(c, 0.0);
    if p.len() < 3 {
        return None;
    }
    let mut n = [0.0; 3];
    let o = p[0];
    for w in p.windows(2) {
        let c = cross(sub(w[0], o), sub(w[1], o));
        n = [n[0] + c[0], n[1] + c[1], n[2] + c[2]];
    }
    let len = dot(n, n).sqrt();
    let size = p
        .iter()
        .map(|q| dot(sub(*q, o), sub(*q, o)).sqrt())
        .fold(0.0, f64::max);
    if len <= 1e-12 * size * size {
        // An open straight-ish curve: the chord and its bend give the plane.
        let a = sub(p[p.len() / 2], o);
        let b = sub(p[p.len() - 1], o);
        let n = cross(a, b);
        let l = dot(n, n).sqrt();
        return (l > 1e-12 * size * size).then(|| n.map(|v| v / l));
    }
    let n = n.map(|v| v / len);
    p.iter()
        .all(|q| dot(sub(*q, o), n).abs() <= 1e-7 * size.max(1.0))
        .then_some(n)
}

/// MEASURED `bridge.curve_recipe`: a profile travels BY TYPE, because the type decides
/// what OCCT builds -- a circle as `circle` (a disc extrudes to {CYLINDER:1, PLANE:2}; as a
/// B-spline it is a SURFACEOFEXTRUSION), a degree-1 curve as `polyline`, else `nurbs`.
pub(crate) fn typed_profile(c: &NurbsCurve) -> Value {
    if c.order == 2 {
        let pts: Vec<P3> = c
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        return json!({"ctype": "polyline", "points": pts});
    }
    let p = crate::tess::sample_curve(c, 0.0);
    if p.len() < 5 {
        return nurbs_profile(c);
    }
    let (a, b, q) = (p[0], p[p.len() / 3], p[2 * p.len() / 3]);
    // Circumcentre of three samples, then every sample at that radius in one plane.
    let (ab, aq) = (sub(b, a), sub(q, a));
    let w = cross(ab, aq);
    let ww = dot(w, w);
    if ww <= 0.0 {
        return nurbs_profile(c);
    }
    let t1 = cross(w, ab).map(|v| v * dot(aq, aq));
    let t2 = cross(aq, w).map(|v| v * dot(ab, ab));
    let o = [0, 1, 2].map(|k| a[k] + (t1[k] + t2[k]) / (2.0 * ww));
    let r = dot(sub(a, o), sub(a, o)).sqrt();
    let n = w.map(|v| v / ww.sqrt());
    let tol = 1e-9 * r.max(1.0);
    let round = r > 0.0
        && p.iter().all(|x| {
            (dot(sub(*x, o), sub(*x, o)).sqrt() - r).abs() <= tol && dot(sub(*x, o), n).abs() <= tol
        });
    if !round {
        return nurbs_profile(c);
    }
    if closed(c) {
        return json!({"ctype": "circle", "radius": r, "center": o, "normal": n});
    }
    // An arc (`IsArc and not IsCircle`): start angle 0 on its x axis, counter-clockwise
    // about `normal` (oriented by the samples' direction) to the end.
    let x = sub(a, o).map(|v| v / r);
    let n = if dot(cross(sub(p[1], o), sub(p[2], o)), n) < 0.0 {
        n.map(|v| -v)
    } else {
        n
    };
    let y = cross(n, x);
    let e = sub(p[p.len() - 1], o);
    let mut end = dot(e, y).atan2(dot(e, x));
    if end <= 1e-12 {
        end += std::f64::consts::TAU;
    }
    json!({"ctype": "arc", "radius": r, "center": o, "normal": n, "xaxis": x,
        "start": 0.0, "end": end})
}

/// Whether `pt` lies inside the closed polygon `poly`, both projected onto the plane `n`.
fn inside(poly: &[P3], pt: P3, n: P3) -> bool {
    let k = (0..3)
        .max_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs()))
        .unwrap_or(2);
    let (u, v) = ((k + 1) % 3, (k + 2) % 3);
    let mut c = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a[v] > pt[v]) != (b[v] > pt[v])
            && pt[u] < (b[u] - a[u]) * (pt[v] - a[v]) / (b[v] - a[v]) + a[u]
        {
            c = !c;
        }
    }
    c
}

/// PlanarSrf's exact planar faces of the curves `names` (closed, planar, in one plane;
/// inner curves are holes), as recipe solids, and the message about curves left out.
/// PlanarMesh meshes the same faces.
pub(super) fn planar_srf_faces(
    doc: &Document,
    names: &[String],
    picked: &std::collections::HashMap<String, NurbsCurve>,
) -> Result<(Vec<Geometry>, Option<String>), String> {
    let mut extra: Option<String> = None;
    let rows: Vec<u8> = names
        .iter()
        .map(|n| match curve_named(doc, n, picked) {
            Ok(c) => psp::PLANARSRF_CURVE | if closed(c) { psp::PLANARSRF_CLOSED } else { 0 },
            Err(_) => 0,
        })
        .collect();
    let build = match psp::decide(psp::PLANARSRF_PLAN, &rows, &[], 0)? {
        psp::PlanarSrfDecision::Build { rows } => rows,
        psp::PlanarSrfDecision::Done { message } => return Err(message),
    };
    let curves: Vec<&NurbsCurve> = names
        .iter()
        .zip(&build)
        .filter(|(_, b)| **b)
        .map(|(n, _)| curve_named(doc, n, picked))
        .collect::<Result<_, _>>()?;
    let n = curves
        .first()
        .and_then(|c| plane_normal(c))
        .ok_or("PlanarSrf: PlanarSrf needs PLANAR curves")?;
    let o = crate::tess::sample_curve(curves[0], 0.0)[0];
    for c in &curves {
        let cn = plane_normal(c).ok_or("PlanarSrf: PlanarSrf needs PLANAR curves")?;
        let off = crate::tess::sample_curve(c, 0.0)
            .iter()
            .map(|q| dot(sub(*q, o), n).abs())
            .fold(0.0, f64::max);
        if cross(cn, n).iter().any(|v| v.abs() > 1e-7) || off > 1e-7 {
            return Err("PlanarSrf: the curves are not all in the same plane".into());
        }
    }
    let faces = planar_regions(&curves, n);
    let made = faces
        .iter()
        .map(|f| {
            let loops: Vec<Value> = f
                .iter()
                .map(|i| json!([typed_profile(curves[*i])]))
                .collect();
            exact_solid("PlanarSrf", json!({"kind": "planar_face", "loops": loops}))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    if let psp::PlanarSrfDecision::Done { message } =
        psp::decide(psp::PLANARSRF_RESULT, &rows, &names, made.len())?
    {
        extra = (!message.is_empty()).then_some(message);
    }
    Ok((made, extra))
}

/// MEASURED `occt.planar_regions`: a curve wholly inside another is a hole; nesting
/// depth parity alternates outer boundary / hole. Returns each face's loops (indices).
fn planar_regions(curves: &[&NurbsCurve], n: P3) -> Vec<Vec<usize>> {
    let polys: Vec<Vec<P3>> = curves
        .iter()
        .map(|c| crate::tess::sample_curve(c, 0.0))
        .collect();
    let within = |i: usize, j: usize| i != j && polys[i].iter().all(|p| inside(&polys[j], *p, n));
    let depth: Vec<usize> = (0..curves.len())
        .map(|i| (0..curves.len()).filter(|j| within(i, *j)).count())
        .collect();
    let mut faces: Vec<Vec<usize>> = Vec::new();
    for i in (0..curves.len()).filter(|i| depth[*i].is_multiple_of(2)) {
        let mut loops = vec![i];
        loops.extend((0..curves.len()).filter(|h| depth[*h] == depth[i] + 1 && within(*h, i)));
        faces.push(loops);
    }
    faces
}

// ---------------------------------------------------------------------------
// Patch (`patch_core` solver): boundary/interior classification, neighbour
// matching and the exact surface the solver returns. The solver produces a
// polynomial tensor-product patch and refuses rational boundary edges, so a
// rational edge is refit as a polynomial B-spline here and the refit
// deviation is reported in the result line -- never silently approximated.

type Pv = patch_core::math::Vec3;

fn pv(p: P3) -> Pv {
    Pv::new(p[0], p[1], p[2])
}

/// One selected curve, carried by selection index so the dialog's
/// per-edge continuity settings keep their meaning.
struct PatchCand {
    sel: usize,
    name: String,
    /// The solver's curve (polynomial after any refit).
    curve: patch_core::nurbs::NurbsCurve,
    /// The document curve exactly as selected (the created face's boundary).
    doc: NurbsCurve,
    /// Max deviation of the refit from the exact curve (0 when already polynomial).
    refit_dev: f64,
}

/// A classified Patch problem: the solver spec plus what the commit needs.
pub struct PatchBuilt {
    pub spec: patch_core::spec::PatchSpec,
    pub boundary_docs: Vec<NurbsCurve>,
    pub refit_dev: f64,
    pub solid_selected: bool,
    pub color: [u8; 4],
}

/// The document stores knot vectors trimmed by one knot at each end
/// (`count + order - 2` values, see `document::Reader`); the solver wants
/// the full vector. A full-length vector passes through unchanged (the
/// host's own created geometries use the trimmed form, test seeds the full).
fn full_knots(stored: &[f64], count: usize, order: usize, what: &str) -> Result<Vec<f64>, String> {
    if stored.len() == count + order {
        return Ok(stored.to_vec());
    }
    if stored.len() + 2 == count + order && !stored.is_empty() {
        let mut v = Vec::with_capacity(stored.len() + 2);
        v.push(stored[0]);
        v.extend_from_slice(stored);
        v.push(*stored.last().expect("non-empty"));
        return Ok(v);
    }
    Err(format!("Patch: {what} has inconsistent knot data"))
}

/// The document form of a full knot vector: trimmed by one knot at each end.
fn stored_knots(full: &[f64]) -> Vec<f64> {
    if full.len() >= 2 {
        full[1..full.len() - 1].to_vec()
    } else {
        full.to_vec()
    }
}

fn doc_curve(c: &NurbsCurve, name: &str) -> Result<patch_core::nurbs::NurbsCurve, String> {
    if c.order < 2 {
        return Err(format!("Patch: {name} has no usable curve form"));
    }
    let degree = c.order - 1;
    let mut control = Vec::new();
    let mut weights = Vec::new();
    for h in c.cvs.chunks_exact(4) {
        if h[3] == 0.0 || !h.iter().all(|v| v.is_finite()) {
            return Err(format!("Patch: {name} has a degenerate control point"));
        }
        control.push(Pv::new(h[0] / h[3], h[1] / h[3], h[2] / h[3]));
        weights.push(h[3]);
    }
    let knots = full_knots(&c.knots, control.len(), c.order, name)?;
    Ok(patch_core::nurbs::NurbsCurve {
        degree,
        knots,
        control,
        weights,
    })
}

/// Converts a document surface to the solver's surface (also used by the
/// Patch screenshot example).
pub fn doc_surface(
    s: &crate::document::NurbsSurface,
) -> Result<patch_core::nurbs::NurbsSurface, String> {
    if s.order[0] < 2 || s.order[1] < 2 || s.count[0] == 0 || s.count[1] == 0 {
        return Err("Patch: a neighbouring face has no usable surface form".into());
    }
    let (nu, nv) = (s.count[0], s.count[1]);
    if s.cvs.len() < nu * nv * 4 {
        return Err("Patch: a neighbouring face has inconsistent surface data".into());
    }
    let mut control = Vec::with_capacity(nu);
    let mut weights = Vec::with_capacity(nu);
    for i in 0..nu {
        let mut row = Vec::with_capacity(nv);
        let mut wrow = Vec::with_capacity(nv);
        for j in 0..nv {
            let h = &s.cvs[(i * nv + j) * 4..(i * nv + j) * 4 + 4];
            if h[3] == 0.0 || !h.iter().all(|v| v.is_finite()) {
                return Err("Patch: a neighbouring face has a degenerate control point".into());
            }
            row.push(Pv::new(h[0] / h[3], h[1] / h[3], h[2] / h[3]));
            wrow.push(h[3]);
        }
        control.push(row);
        weights.push(wrow);
    }
    Ok(patch_core::nurbs::NurbsSurface {
        degree_u: s.order[0] - 1,
        degree_v: s.order[1] - 1,
        knots_u: full_knots(&s.knots[0], nu, s.order[0], "a neighbouring face")?,
        knots_v: full_knots(&s.knots[1], nv, s.order[1], "a neighbouring face")?,
        control,
        weights,
    })
}

fn host_surface(s: &patch_core::nurbs::NurbsSurface) -> crate::document::NurbsSurface {
    let (nu, nv) = (s.nu(), s.nv());
    let mut cvs = Vec::with_capacity(nu * nv * 4);
    let mut rational = false;
    for i in 0..nu {
        for j in 0..nv {
            let w = s.weight(i, j);
            if (w - 1.0).abs() > 1e-12 {
                rational = true;
            }
            let p = s.control[i][j];
            cvs.extend([p.x * w, p.y * w, p.z * w, w]);
        }
    }
    crate::document::NurbsSurface {
        order: [s.degree_u + 1, s.degree_v + 1],
        count: [nu, nv],
        knots: [stored_knots(&s.knots_u), stored_knots(&s.knots_v)],
        cvs,
        rational,
    }
}

/// Refit a rational edge as a polynomial B-spline to within `tolerance`
/// (doubling spans until it fits), returning the fit and its measured max
/// deviation from the exact curve. Deviation is measured on the
/// midpoints between the fitting samples, never on the fitted
/// parameters themselves. When no span count reaches the tolerance the
/// edge is refused by name (the caller creates nothing) instead of
/// returning the best approximate fit. Polynomial curves pass through
/// unchanged.
fn polynomial_edge(
    curve: &patch_core::nurbs::NurbsCurve,
    name: &str,
    tolerance: f64,
) -> Result<(patch_core::nurbs::NurbsCurve, f64), String> {
    if !curve.is_rational() {
        return Ok((curve.clone(), 0.0));
    }
    let degree = curve.degree.clamp(3, 5);
    let (t0, t1) = (curve.t_min(), curve.t_max());
    let mut best: Option<(patch_core::nurbs::NurbsCurve, f64)> = None;
    for spans in [8usize, 16, 32, 64] {
        let knots = patch_core::nurbs::uniform_clamped_knots(degree, spans);
        let samples: Vec<(f64, Pv)> = (0..=64)
            .map(|i| {
                let u = f64::from(i) / 64.0;
                (u, curve.eval(t0 + (t1 - t0) * u))
            })
            .collect();
        let Ok(fitted) = patch_core::nurbs::fit_curve_ls(&samples, degree, &knots) else {
            continue;
        };
        // Measured on 128 offset midpoints plus both ends: none of the
        // interior probes is a fitting sample, so the reported maximum
        // cannot understate the true deviation the way re-measuring at
        // the 65 fitted parameters would.
        let probes = std::iter::once(0.0)
            .chain((0..128).map(|i| (f64::from(i) + 0.5) / 128.0))
            .chain(std::iter::once(1.0));
        let mut dev = 0.0f64;
        for u in probes {
            dev = dev.max(fitted.eval(u).distance(curve.eval(t0 + (t1 - t0) * u)));
        }
        if best.as_ref().is_none_or(|(_, bd)| dev < *bd) {
            best = Some((fitted, dev));
        }
        if dev <= tolerance {
            break;
        }
    }
    match best {
        Some((fitted, dev)) if dev <= tolerance => Ok((fitted, dev)),
        Some((_, dev)) => Err(format!(
            "Patch: {name} is a rational edge whose polynomial refit deviates {dev} (more than the fit tolerance {tolerance}); nothing was created - convert the edge to a polynomial curve explicitly"
        )),
        None => Err(format!(
            "Patch: {name} is a rational edge that could not be refit; nothing was created"
        )),
    }
}

#[cfg(test)]
mod polynomial_edge_tests {
    use super::polynomial_edge;

    fn rational_arc() -> patch_core::nurbs::NurbsCurve {
        patch_core::nurbs::NurbsCurve {
            degree: 2,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            control: vec![
                patch_core::math::Vec3::new(1.0, 0.0, 0.0),
                patch_core::math::Vec3::new(1.0, 1.0, 0.0),
                patch_core::math::Vec3::new(0.0, 1.0, 0.0),
            ],
            weights: vec![1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0],
        }
    }

    #[test]
    fn rational_edge_refit_refuses_by_name_beyond_tolerance() {
        let e = polynomial_edge(&rational_arc(), "arc-7", 0.0).unwrap_err();
        assert!(e.contains("arc-7"), "{e}");
        assert!(e.contains("nothing was created"), "{e}");
    }

    #[test]
    fn rational_edge_refit_reports_offset_measured_deviation() {
        let arc = rational_arc();
        let (fitted, dev) =
            polynomial_edge(&arc, "arc-7", 1e-3).expect("the arc fits within tolerance");
        assert!(dev <= 1e-3, "reported deviation {dev}");
        // Independent dense check: the reported maximum must not
        // understate the true maximum over a fine sampling.
        let (t0, t1) = (arc.t_min(), arc.t_max());
        let mut dense = 0.0f64;
        for i in 0..=1024 {
            let u = f64::from(i) / 1024.0;
            dense = dense.max(fitted.eval(u).distance(arc.eval(t0 + (t1 - t0) * u)));
        }
        assert!(dev >= 0.9 * dense, "reported {dev} vs dense {dense}");
        assert!(dense <= 1e-3, "dense deviation {dense}");
        // The reported value is exactly the maximum over the offset
        // measurement set (128 midpoints plus both ends), recomputed
        // here independently from the returned curve.
        let mut offset = fitted.eval(0.0).distance(arc.eval(t0));
        offset = offset.max(fitted.eval(1.0).distance(arc.eval(t1)));
        for i in 0..128 {
            let u = (f64::from(i) + 0.5) / 128.0;
            offset = offset.max(fitted.eval(u).distance(arc.eval(t0 + (t1 - t0) * u)));
        }
        assert!(
            (dev - offset).abs() <= 1e-12 * offset.max(1.0),
            "reported {dev} vs offset-set maximum {offset}"
        );
    }

    #[test]
    fn polynomial_edge_passes_through_unchanged() {
        let line = patch_core::nurbs::NurbsCurve::new(
            1,
            vec![0.0, 0.0, 1.0, 1.0],
            vec![
                patch_core::math::Vec3::new(0.0, 0.0, 0.0),
                patch_core::math::Vec3::new(3.0, 0.0, 0.0),
            ],
        );
        let (curve, dev) = polynomial_edge(&line, "line-1", 0.0).expect("polynomial passes");
        assert_eq!(dev, 0.0);
        assert_eq!(curve.control.len(), 2);
    }
}

fn cand_ends(c: &PatchCand) -> (Pv, Pv) {
    (c.curve.eval(c.curve.t_min()), c.curve.eval(c.curve.t_max()))
}

/// The maximal end-to-end chain of open curves within `tol` of each other,
/// in chain order; the bool marks a curve travelled end-to-start. The
/// chain's ends stay free (the caller decides loop, rails or interior).
fn chain_open(cands: &[PatchCand], open: &[usize], tol: f64) -> Vec<(usize, bool)> {
    let mut used = vec![false; cands.len()];
    let start = open[0];
    used[start] = true;
    let mut chain = vec![(start, false)];
    loop {
        let (idx, flip) = *chain.last().expect("chain is never empty");
        let (a, b) = cand_ends(&cands[idx]);
        let tail = if flip { a } else { b };
        let mut best: Option<(f64, usize, bool)> = None;
        for &j in open {
            if used[j] {
                continue;
            }
            let (ja, jb) = cand_ends(&cands[j]);
            for (d, fl) in [(tail.distance(ja), false), (tail.distance(jb), true)] {
                if d <= tol && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, j, fl));
                }
            }
        }
        match best {
            Some((_, j, fl)) => {
                used[j] = true;
                chain.push((j, fl));
            }
            None => break,
        }
    }
    loop {
        let (idx, flip) = chain[0];
        let (a, b) = cand_ends(&cands[idx]);
        let head = if flip { b } else { a };
        let mut best: Option<(f64, usize, bool)> = None;
        for &j in open {
            if used[j] {
                continue;
            }
            let (ja, jb) = cand_ends(&cands[j]);
            // The prepended curve travels into the head: touching with its
            // end travels forward, touching with its start travels flipped.
            for (d, fl) in [(head.distance(jb), false), (head.distance(ja), true)] {
                if d <= tol && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, j, fl));
                }
            }
        }
        match best {
            Some((_, j, fl)) => {
                used[j] = true;
                chain.insert(0, (j, fl));
            }
            None => break,
        }
    }
    chain
}

/// Distance from a point to a surface: a 9x9 grid finds the basin, then a
/// shrinking pattern search converges on the closest point. Only used to
/// decide which neighbouring face an edge belongs to.
fn surf_dist(s: &patch_core::nurbs::NurbsSurface, p: Pv) -> f64 {
    let (du, dv) = (s.degree_u, s.degree_v);
    let (nu, nv) = (s.nu(), s.nv());
    if nu <= du || nv <= dv || s.knots_u.len() <= nu || s.knots_v.len() <= nv {
        return f64::INFINITY;
    }
    let (u0, u1) = (s.knots_u[du], s.knots_u[nu]);
    let (v0, v1) = (s.knots_v[dv], s.knots_v[nv]);
    let (mut bu, mut bv) = (u0, v0);
    let mut best = f64::INFINITY;
    for i in 0..=8 {
        for j in 0..=8 {
            let (u, v) = (
                u0 + (u1 - u0) * f64::from(i) / 8.0,
                v0 + (v1 - v0) * f64::from(j) / 8.0,
            );
            let d = p.distance(s.eval(u, v));
            if d < best {
                best = d;
                bu = u;
                bv = v;
            }
        }
    }
    let (mut su, mut sv) = ((u1 - u0) / 8.0, (v1 - v0) / 8.0);
    let mut guard = 0;
    while (su > 1e-10 * (1.0 + (u1 - u0)) || sv > 1e-10 * (1.0 + (v1 - v0))) && guard < 200 {
        guard += 1;
        let mut moved = false;
        for (du2, dv2) in [
            (su, 0.0),
            (-su, 0.0),
            (0.0, sv),
            (0.0, -sv),
            (su, sv),
            (su, -sv),
            (-su, sv),
            (-su, -sv),
        ] {
            let (u, v) = ((bu + du2).clamp(u0, u1), (bv + dv2).clamp(v0, v1));
            let d = p.distance(s.eval(u, v));
            if d < best {
                best = d;
                bu = u;
                bv = v;
                moved = true;
            }
        }
        if !moved {
            su *= 0.5;
            sv *= 0.5;
        }
    }
    best
}

impl App {
    /// Shell's face prompt is active (viewport clicks pick faces, MEASURED `ShellCmd.pick_face`).
    pub(super) fn picking_shell_faces(&self) -> bool {
        self.runner.active_name() == Some("Shell")
            && self
                .runner
                .prompt()
                .is_some_and(|p| p.starts_with("Select faces to remove"))
    }

    /// The exact solid face under the cursor: the solid's name and the face's 1-based id
    /// (the nearest face hit by the pick ray, in front of everything else).
    pub(super) fn face_at(&self, x: f64, y: f64) -> Option<(String, u32)> {
        self.face_hit(x, y).map(|(name, face, _)| (name, face))
    }

    /// [`App::face_at`] with the shown triangle under the cursor.
    pub(super) fn face_hit(&self, x: f64, y: f64) -> Option<(String, u32, [P3; 3])> {
        let cam = self.view_camera(x, y)?;
        let m = cam.view_projection();
        let clip = |p: P3| -> Option<(f64, f64, f64)> {
            let row = |r: usize| (0..3).map(|k| m[r * 4 + k] * p[k]).sum::<f64>() + m[r * 4 + 3];
            let w = row(3);
            let (sx, sy) = crate::snap::project(cam, p)?;
            (w > 1e-12).then(|| (sx, sy, row(2) / w))
        };
        let mut best: Option<(f64, String, u32, [P3; 3])> = None;
        for o in &self.scene.doc.objects {
            if !matches!(o.geometry, Geometry::Solid(_)) {
                continue;
            }
            let Some(d) = self.scene.exact.get(&o.id) else {
                continue;
            };
            for (k, f) in d.faces.iter().enumerate() {
                for t in &f.triangles {
                    let Some([a, b, c]) = t
                        .iter()
                        .map(|i| clip(f.vertices[*i as usize]))
                        .collect::<Option<Vec<_>>>()
                        .and_then(|v| <[_; 3]>::try_from(v).ok())
                    else {
                        continue;
                    };
                    let area = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1);
                    if area.abs() < 1e-12 {
                        continue;
                    }
                    let w1 = ((b.0 - x) * (c.1 - y) - (c.0 - x) * (b.1 - y)) / area;
                    let w2 = ((c.0 - x) * (a.1 - y) - (a.0 - x) * (c.1 - y)) / area;
                    let w3 = 1.0 - w1 - w2;
                    if w1 < 0.0 || w2 < 0.0 || w3 < 0.0 {
                        continue;
                    }
                    let z = w1 * a.2 + w2 * b.2 + w3 * c.2;
                    if best.as_ref().is_none_or(|b| z < b.0) {
                        let at = t.map(|i| f.vertices[i as usize]);
                        best = Some((z, o.id_string(), k as u32 + 1, at));
                    }
                }
            }
        }
        best.map(|b| (b.1, b.2, b.3))
    }

    /// The unified Extrude (#1219, #1303): [`extrude_built`], published as ONE Undo record.
    pub(super) fn extrude_effect(
        &mut self,
        r: narwhal_command_core::extrude::ExtrudeCommandRequest,
    ) -> Result<(String, bool), String> {
        let b = extrude_built(&self.scene.doc, &r, &self.picked_edge_curves)?;
        self.publish_built(b, Vec::new(), None)
    }

    /// Shell's display of its solid (its faces are picked on it), if shown.
    pub(super) fn shell_display(&self, r: &SurfaceRequest) -> Option<crate::exact::Display> {
        if r.command != CommandId::Shell {
            return None;
        }
        let n = r.names.first()?;
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| &o.id_string() == n)?;
        self.scene.exact.get(&o.id).cloned()
    }

    pub(super) fn patch_effect(&mut self, r: SurfaceRequest) -> Result<(String, bool), String> {
        let Some(st) = r.patch.clone() else {
            return Err("Patch: missing dialog settings (nothing was created)".into());
        };
        let built = Self::patch_built(&self.scene.doc, &r.names, &st)?;
        let result = patch_core::solver::solve(&built.spec).map_err(|e| format!("Patch: {e}"))?;
        let geom = Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: host_surface(&result.surface),
                planar: false,
                outer_loop: built.boundary_docs.clone(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: built.boundary_docs.clone(),
        };
        let names = self
            .history
            .replace(&mut self.scene.doc, &[], vec![geom], built.color)?;
        let note = if built.solid_selected {
            "adjacent solid faces are not neighbours yet (select a surface object for G1/G2)"
        } else {
            ""
        };
        Ok((
            format!(
                "{}\n{}\n{}\n{}\n{note}",
                names.join(", "),
                result.metrics.max_deviation,
                if result.metrics.pass || !st.satisfy_tolerances {
                    "pass"
                } else {
                    "fail"
                },
                built.refit_dev,
            ),
            true,
        ))
    }

    /// Patch: a smooth energy-minimised surface through the selected
    /// boundary loop (or two rails, or one closed rail), matching adjacent
    /// selected faces to the requested continuity and following any interior
    /// curves and points. The result is ONE exact NURBS surface object; the
    /// boundary objects are kept. Anything unusable is refused by name and
    /// nothing is created.
    pub fn patch_built(
        doc: &Document,
        names: &[String],
        st: &sc::PatchSettings,
    ) -> Result<PatchBuilt, String> {
        use patch_core::spec::{
            BoundaryEdge, Continuity, InteriorCurve, InteriorPoint, NeighbourSurface, PatchSpec,
        };
        // Classify the mixed selection (owned clones).
        let mut cands: Vec<PatchCand> = Vec::new();
        let mut points: Vec<P3> = Vec::new();
        let mut cloud: Vec<Pv> = Vec::new();
        let mut neighbours: Vec<NeighbourSurface> = Vec::new();
        let mut solid_selected = false;
        let mut color: Option<[u8; 4]> = None;
        for (sel, name) in names.iter().enumerate() {
            let Some(o) = doc.objects.iter().find(|o| o.id_string() == *name) else {
                return Err(format!("Patch: {name} is no longer in the document"));
            };
            if color.is_none() {
                color = Some(o.color);
            }
            match &o.geometry {
                Geometry::Curve(c) => {
                    let raw = doc_curve(c, name)?;
                    let (curve, refit_dev) = polynomial_edge(&raw, name, st.fit_tolerance)?;
                    cands.push(PatchCand {
                        sel,
                        name: name.clone(),
                        curve,
                        doc: c.clone(),
                        refit_dev,
                    });
                }
                Geometry::Point(p) => points.push(*p),
                // A mesh or a point cloud: a soft reference cloud the patch
                // stays near (stride-sampled so a dense mesh stays bounded).
                Geometry::Mesh { vertices, .. } => {
                    let stride = (vertices.len() / 4096).max(1);
                    cloud.extend(vertices.iter().step_by(stride).map(|p| pv(*p)));
                }
                Geometry::Points(ps) => {
                    let stride = (ps.len() / 4096).max(1);
                    cloud.extend(ps.iter().step_by(stride).map(|p| pv(*p)));
                }
                Geometry::Brep { faces, .. } => {
                    for f in faces {
                        if let Ok(surface) = doc_surface(&f.surface) {
                            neighbours.push(NeighbourSurface {
                                name: name.clone(),
                                surface,
                            });
                        }
                    }
                }
                Geometry::Solid(_) => solid_selected = true,
                _ => {
                    return Err(format!(
                        "Patch: {name} cannot be used (select curves, surfaces or points)"
                    ))
                }
            }
        }
        if cands.is_empty() {
            return Err("Patch: select boundary curves first (nothing to patch)".into());
        }
        // Scale-aware tolerances from the selected extents.
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        let mut grow = |p: Pv| {
            for k in 0..3 {
                let v = [p.x, p.y, p.z][k];
                lo[k] = lo[k].min(v);
                hi[k] = hi[k].max(v);
            }
        };
        for c in &cands {
            for p in &c.curve.control {
                grow(*p);
            }
        }
        for p in &points {
            grow(pv(*p));
        }
        for p in &cloud {
            grow(*p);
        }
        let diag = (0..3)
            .map(|k| hi[k] - lo[k])
            .fold(0.0f64, f64::max)
            .max(1e-12);
        let tol_chain = (diag * 1e-5).max(1e-9);
        let tol_surf = diag * 1e-3 + tol_chain * 10.0;

        let closed_flags: Vec<bool> = cands
            .iter()
            .map(|c| {
                let (a, b) = cand_ends(c);
                a.distance(b) <= tol_chain
            })
            .collect();
        let closed_idx: Vec<usize> = (0..cands.len()).filter(|&i| closed_flags[i]).collect();
        let open: Vec<usize> = (0..cands.len()).filter(|&i| !closed_flags[i]).collect();

        // Boundary (loop order, with travel flips) and interior curves.
        let (boundary, tube): (Vec<(usize, bool)>, bool) = if closed_idx.len() > 1 {
            return Err(
                "Patch: select one closed curve (a periodic patch takes a single rail)".into(),
            );
        } else if closed_idx.len() == 1 {
            // One closed rail: a periodic patch; open curves are guides.
            (vec![(closed_idx[0], false)], true)
        } else if open.is_empty() {
            return Err("Patch: select boundary curves first (nothing to patch)".into());
        } else {
            let chain = chain_open(&cands, &open, tol_chain);
            let ends_meet = {
                let (fi, ff) = chain[0];
                let (li, lf) = *chain.last().expect("chain is never empty");
                let (fa, fb) = cand_ends(&cands[fi]);
                let (la, lb) = cand_ends(&cands[li]);
                let head = if ff { fb } else { fa };
                let tail = if lf { la } else { lb };
                head.distance(tail) <= tol_chain
            };
            if open.len() == 2 {
                // Two rails (a sweep-like patch) in selection order.
                (vec![(open[0], false), (open[1], false)], false)
            } else if ends_meet && chain.len() >= 3 {
                (chain, false)
            } else if chain.len() >= 3 {
                // An open chain of 3+: let the solver name the gap (it
                // auto-joins gaps within the gap tolerance).
                (chain, false)
            } else {
                // Rails plus interior guides: the rail pair is the pair
                // whose corresponding ends come closest.
                let mut pair: Option<(f64, usize, usize)> = None;
                for a in 0..open.len() {
                    for b in (a + 1)..open.len() {
                        let (a0, a1) = cand_ends(&cands[open[a]]);
                        let (b0, b1) = cand_ends(&cands[open[b]]);
                        let cost = (a0.distance(b0) + a1.distance(b1))
                            .min(a0.distance(b1) + a1.distance(b0));
                        if pair.is_none_or(|(bc, _, _)| cost < bc) {
                            pair = Some((cost, open[a], open[b]));
                        }
                    }
                }
                match pair {
                    Some((_, a, b)) => (vec![(a, false), (b, false)], false),
                    None => {
                        return Err(
                            "Patch: select 2 rails, or 3 to 5 curves forming a closed loop".into(),
                        )
                    }
                }
            }
        };
        let in_boundary: std::collections::HashSet<usize> =
            boundary.iter().map(|(i, _)| *i).collect();
        let interior: Vec<usize> = (0..cands.len())
            .filter(|i| !in_boundary.contains(i))
            .collect();

        let mut edges: Vec<BoundaryEdge> = Vec::new();
        for &(idx, flip) in &boundary {
            let c = &cands[idx];
            let (a, b) = cand_ends(c);
            let mid = c.curve.eval((c.curve.t_min() + c.curve.t_max()) / 2.0);
            // The neighbour whose face this edge lies on (if any).
            let mut matched: Option<(usize, f64)> = None;
            for (j, nb) in neighbours.iter().enumerate() {
                let d = surf_dist(&nb.surface, a)
                    .max(surf_dist(&nb.surface, b))
                    .max(surf_dist(&nb.surface, mid));
                if d <= tol_surf && matched.is_none_or(|(_, bd)| d < bd) {
                    matched = Some((j, d));
                }
            }
            let continuity = match matched {
                None => Continuity::G0,
                Some(_) => match st.continuity_at(c.sel) {
                    1 => Continuity::G1,
                    2 => Continuity::G2,
                    3 => Continuity::G3,
                    _ => Continuity::G0,
                },
            };
            let natural = matched.is_some() && c.refit_dev == 0.0;
            edges.push(BoundaryEdge {
                name: c.name.clone(),
                curve: c.curve.clone(),
                flip,
                neighbour: matched.map(|(j, _)| j),
                natural,
                continuity,
            });
        }

        let settings = patch_core::spec::Settings {
            reference: if cloud.is_empty() {
                None
            } else {
                Some(patch_core::spec::ReferenceCloud {
                    points: cloud,
                    weight: 1.0,
                })
            },
            auto_fit: st.auto_fit && !(st.quad_sided && edges.len() == 4 && !tube),
            degree_u: st.degree_u,
            degree_v: st.degree_v,
            spans_u: st.spans_u,
            spans_v: st.spans_v,
            max_spans_u: st.max_spans,
            max_spans_v: st.max_spans,
            fairness: st.tension,
            fit_tolerance: st.fit_tolerance,
            gap_tolerance: tol_chain,
            allow_continuity_fallback: true,
            periodic_u: tube,
            ..patch_core::spec::Settings::default()
        };
        let spec = PatchSpec {
            edges,
            interior_curves: interior
                .iter()
                .map(|&i| InteriorCurve::hard(cands[i].curve.clone()))
                .collect(),
            interior_points: points.iter().map(|p| InteriorPoint::hard(pv(*p))).collect(),
            neighbours,
            settings,
        };
        let refit_dev = cands.iter().map(|c| c.refit_dev).fold(0.0f64, f64::max);
        let boundary_docs: Vec<NurbsCurve> = boundary
            .iter()
            .map(|&(i, _)| cands[i].doc.clone())
            .collect();
        Ok(PatchBuilt {
            spec,
            boundary_docs,
            refit_dev,
            solid_selected,
            color: color.unwrap_or(crate::edit::DEFAULT_COLOR),
        })
    }

    pub(super) fn surface_effect(&mut self, r: SurfaceRequest) -> Result<(String, bool), String> {
        if r.command == CommandId::Patch {
            return self.patch_effect(r);
        }
        if matches!(r.command, CommandId::MoveFace | CommandId::MoveEdge) {
            return self.move_part_effect(r);
        }
        if r.command == CommandId::OrientOnSrf {
            return self.orient_on_srf_effect(r);
        }
        if r.command == CommandId::OffsetNormal {
            return self.offset_normal_effect(r);
        }
        if r.command == CommandId::EdgeSrf {
            // MEASURED commands.py EdgeSrfCmd.execute: non-curves are named first
            // ("EdgeSrf: only curves can be edges (Box1)"), then the count is checked.
            let bad: Vec<String> = r
                .names
                .iter()
                .filter_map(|n| {
                    if self.picked_edge_curves.contains_key(n.as_str()) {
                        return None;
                    }
                    let k = self
                        .scene
                        .doc
                        .objects
                        .iter()
                        .position(|o| o.id_string() == *n);
                    match k.map(|k| (k, &self.scene.doc.objects[k].geometry)) {
                        Some((_, Geometry::Curve(_))) => None,
                        Some((k, _)) => Some(self.object_display_name(k)),
                        None => Some(n.clone()),
                    }
                })
                .collect();
            if !bad.is_empty() {
                return Err(format!(
                    "EdgeSrf: only curves can be edges ({})",
                    bad.join(", ")
                ));
            }
            if !(2..=4).contains(&r.names.len()) {
                return Err("EdgeSrf: select 2, 3, or 4 curves".into());
            }
        }
        if heavy(&r) {
            let shown = self.shell_display(&r);
            let b = surface_built(&self.scene.doc, &r, shown.as_ref())?;
            return self.publish_built(b, Vec::new(), None);
        }
        let doc = &self.scene.doc;
        let picked = &self.picked_edge_curves;
        let mut remove: Vec<String> = Vec::new();
        let mut extra: Option<String> = None;
        let made: Vec<Geometry> = match r.command {
            CommandId::PlanarSrf => {
                let (made, said) = planar_srf_faces(doc, &r.names, picked)?;
                extra = said;
                made
            }
            CommandId::EdgeSrf => {
                let mut curves: Vec<Value> = r
                    .names
                    .iter()
                    .map(|n| curve_named(doc, n, picked).map(typed_profile))
                    .collect::<Result<_, _>>()?;
                if curves.len() == 2 {
                    // MEASURED `bridge.make_edge_srf`: two curves are closed with straight
                    // segments between their ends.
                    let ends = |n: &str| -> Result<(P3, P3), String> {
                        let p = crate::tess::sample_curve(curve_named(doc, n, picked)?, 0.0);
                        Ok((p[0], p[p.len() - 1]))
                    };
                    let (a0, a1) = ends(&r.names[0])?;
                    let (b0, b1) = ends(&r.names[1])?;
                    curves = vec![
                        curves[0].clone(),
                        json!({"ctype": "line", "a": a1, "b": b1}),
                        curves[1].clone(),
                        json!({"ctype": "line", "a": b0, "b": a0}),
                    ];
                }
                vec![exact_solid(
                    "EdgeSrf",
                    json!({"kind": "edge_surface", "curves": curves}),
                )?]
            }
            CommandId::DupBorder => {
                // MEASURED help: the NAKED edges (bounding exactly one face) joined end to
                // end into border curves, each segment exact; a closed solid has none.
                // OutputLayer=Input puts each border on its input object's layer.
                let input_layer = r.corners == "Input";
                let tol = self
                    .history
                    .authority
                    .as_ref()
                    .map_or(0.001, |a| a.doc.units().1);
                let mut names = r.names.clone();
                names.sort();
                names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                let mut made = Vec::new();
                for n in &names {
                    let Some(o) = doc.objects.iter().find(|o| o.id_string() == *n) else {
                        continue;
                    };
                    let Geometry::Solid(src) = &o.geometry else {
                        continue;
                    };
                    let naked = crate::exact::naked_edge_ids(src)?;
                    let edges: Vec<NurbsCurve> = crate::exact::edge_curves_indexed(src)?
                        .into_iter()
                        .filter(|(id, _)| naked.contains(id))
                        .map(|(_, c)| c)
                        .collect();
                    let layer = if input_layer {
                        self.layer_id_of(narwhal_host_document::Id(o.id))
                    } else {
                        None
                    };
                    for m in super::effects_curves::join_chains(&edges, tol)
                        .map_err(|e| format!("DupBorder: {e}"))?
                    {
                        made.push((m, layer));
                    }
                }
                if made.is_empty() {
                    return Err("DupBorder: the selected objects have no naked edges (a \
                                closed solid has no border)"
                        .into());
                }
                let n = made.len();
                self.commit_exact_layered("DupBorder", &[], made)?;
                return Ok((n.to_string(), true));
            }
            CommandId::DupEdge => {
                // MEASURED `_selected_surface_edges`: the selection in sorted name order, the
                // EXACT edges of each solid (curves and points have none), DupBorder keeping
                // only the closed ones.
                // MEASURED `_DupEdgesBase.execute`: OutputLayer=Input puts each curve on
                // its input object's layer (`native_project.resolve_output_layer`).
                let input_layer = r.corners == "Input";
                let mut names = r.names.clone();
                names.sort();
                names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                let mut curves = Vec::new();
                let mut layers = Vec::new();
                for n in &names {
                    let Some(o) = doc.objects.iter().find(|o| o.id_string() == *n) else {
                        continue;
                    };
                    let Geometry::Solid(src) = &o.geometry else {
                        continue;
                    };
                    let layer = if input_layer {
                        self.layer_id_of(narwhal_host_document::Id(o.id))
                    } else {
                        None
                    };
                    for c in crate::exact::edge_curves(src)? {
                        curves.push(Geometry::Curve(c));
                        layers.push(layer);
                    }
                }
                if curves.is_empty() {
                    return Err(
                        "DupEdge: select a surface or polysurface first (a curve or \
                                point has no edges to duplicate)"
                            .into(),
                    );
                }
                let n = curves.len();
                if input_layer {
                    let attrs = layers
                        .into_iter()
                        .map(|layer| crate::authority::NewAttrs {
                            layer,
                            name: None,
                            group: None,
                        })
                        .collect();
                    self.history.set_new_attrs(attrs, Vec::new());
                }
                self.history.replace(
                    &mut self.scene.doc,
                    &[],
                    curves,
                    crate::edit::DEFAULT_COLOR,
                )?;
                return Ok((n.to_string(), true));
            }
            CommandId::SrfPt => {
                // MEASURED `bridge.make_srf_pt`: the same native corner checks and messages;
                // three corners are the exact planar triangle, four the exact bilinear patch
                // (a Straight loft between the edges 1->2 and 4->3 is that degree-1 x 1 surface).
                let c = &r.picks;
                let fail = |m: String| format!("SrfPt: {m}. Nothing was created.");
                match narwhal_pure_core::surface::corner_problem(c, 1e-9) {
                    (1, _) => {
                        return Err(fail(format!(
                            "SrfPt needs 3 or 4 corner points (got {})",
                            c.len()
                        )))
                    }
                    (2, [i, j]) => return Err(fail(format!("corners {i} and {j} coincide"))),
                    (3, _) => return Err(fail("the first three corners are in a line".into())),
                    _ => {}
                }
                let recipe = if c.len() == 3 {
                    json!({"kind": "planar_face", "loops": [[{"ctype": "polyline",
                        "points": [c[0], c[1], c[2], c[0]]}]]})
                } else {
                    json!({"kind": "loft", "style": "Straight", "cap": false, "curves": [
                        {"ctype": "line", "a": c[0], "b": c[1]},
                        {"ctype": "line", "a": c[3], "b": c[2]}]})
                };
                vec![exact_solid("SrfPt", recipe)?]
            }
            CommandId::ExtrudeCrvToPoint => {
                let profile = curve_named(doc, &r.names[0], picked).map(typed_profile)?;
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    remove = r
                        .names
                        .iter()
                        .filter(|n| doc.objects.iter().any(|o| &o.id_string() == *n))
                        .cloned()
                        .collect();
                }
                vec![exact_solid(
                    "ExtrudeCrvToPoint",
                    json!({"kind": "extrude_to_point", "profile": profile, "apex": r.point,
                        "solid": r.flag(sc::SURFACE_SOLID)}),
                )?]
            }
            CommandId::ExtrudeCrvTapered => {
                // MEASURED `ExtrudeCrvTaperedCmd`: `bridge.extrude_curve(.., draft_deg=..)`'s
                // `extrusion` recipe with draft/corners/flip (replayed supervised).
                let mut out = Vec::new();
                for n in &r.names {
                    let c = curve_named(doc, n, picked)?;
                    let d = narwhal_pure_core::extrude_plan::default_direction(
                        plane_normal(c),
                        r.cplane_z,
                    )
                    .map_err(|_| "ExtrudeCrvTapered: the extrusion direction is not finite")?;
                    out.push(exact_solid(
                        "ExtrudeCrvTapered",
                        json!({"kind": "extrusion", "profile": typed_profile(c),
                            "dir": d.map(|v| v * r.distance), "both": false,
                            "solid": r.flag(sc::SURFACE_SOLID), "draft": r.draft_deg,
                            "corners": r.corners, "flip": r.flag(sc::SURFACE_FLIP_ANGLE)}),
                    )?);
                }
                if r.flag(sc::SURFACE_DELETE_INPUT) {
                    remove = r
                        .names
                        .iter()
                        .filter(|n| doc.objects.iter().any(|o| &o.id_string() == *n))
                        .cloned()
                        .collect();
                }
                out
            }
            CommandId::Sweep2 => {
                // Q7-fix: RefitRails refits to the DOCUMENT's absolute tolerance (the
                // Units dialog's field), not a hard-coded constant.
                let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
                vec![super::effects_sweeps::sweep2(doc, &r, tol, picked)?]
            }
            CommandId::Sweep1 if r.sections.len() > 1 => {
                vec![super::effects_sweeps::sweep1_freeform(doc, &r, picked)?]
            }
            CommandId::Sweep1 => {
                let rail = curve_named(doc, &r.names[0], picked).map(typed_profile)?;
                let section = curve_named(doc, &r.sections[0], picked).map(typed_profile)?;
                vec![exact_solid(
                    "Sweep1",
                    json!({"kind": "sweep1", "rail": rail, "section": section}),
                )?]
            }
            CommandId::Shell if r.flag(sc::SURFACE_EDIT_THICKNESS) => {
                // MATCH ShellCmd.execute: the durable recipe is the history. DeleteInput
                // only applies to creation; preserve the shell's identity and attributes.
                let n = &r.names[0];
                let mut recipe = recipe_named(doc, n)?;
                let faces = serde_json::from_value::<Vec<i64>>(recipe["remove"].clone())
                    .unwrap_or_default();
                let (remove, thickness) = narwhal_pure_core::offset_shell::validate_shell_edit(
                    recipe["kind"] == "shell",
                    recipe["a"].is_object(),
                    &faces,
                    recipe["thickness"].as_f64().unwrap_or_default(),
                    r.distance,
                )
                .map_err(|_| format!("Shell: {n} has no shell history or the recipe is invalid"))?;
                recipe["remove"] = json!(remove);
                recipe["thickness"] = json!(thickness);
                let json = recipe.to_string();
                let master = crate::exact::replay(&json)?;
                #[cfg(not(feature = "exact"))]
                let _ = master;
                #[cfg(feature = "exact")]
                {
                    let info = inspect_brep(&master)?;
                    if info.valid != 1 || info.airtight != 1 {
                        return Err("Shell: not a closed solid -- try a thinner wall".into());
                    }
                }
                let made = Geometry::Solid(crate::exact::Source::Recipe(json));
                self.history
                    .modify(&mut self.scene.doc, &r.names, |geometry| {
                        *geometry = made.clone();
                        Ok(())
                    })?;
                return Ok((n.clone(), true));
            }
            other => return Err(format!("{other:?}: not implemented in the native host yet")),
        };
        let color = doc
            .objects
            .iter()
            .find(|o| r.names.first() == Some(&o.id_string()))
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        let b = super::boolean_bg::Built {
            made,
            remove,
            color,
            extra,
            suffix: None,
        };
        self.publish_built(b, Vec::new(), None)
    }
}

/// The unified Extrude (#1219, #1303): every picked curve or planar surface along the
/// one resolved direction, straight or drafted, as the exact `extrusion`/`prism`
/// recipes ExtrudeCrv, ExtrudeCrvTapered and ExtrudeSrf already replay -- published
/// as ONE Undo record. Anything a recipe cannot carry is refused by name first. The
/// synchronous path and the worker both run this.
pub(super) fn extrude_built(
    doc: &Document,
    r: &narwhal_command_core::extrude::ExtrudeCommandRequest,
    picked: &std::collections::HashMap<String, NurbsCurve>,
) -> Result<super::boolean_bg::Built, String> {
    let taper = r.taper_deg;
    let both = r.both_sides();
    if taper != 0.0 && both {
        // OURS: the plan asks for two drafted halves joined; not built yet.
        return Err(
            "Extrude: a tapered BothSides extrusion is not implemented in the native \
             host yet"
                .into(),
        );
    }
    let dir = r.direction.map(|v| v * r.distance);
    let solid = r.solid();
    // The popup's taper grows OUTWARD when positive; the recipe's draft is
    // positive INWARD (ExtrudeCrvTapered's DraftAngle).
    let draft = |mut j: Value| {
        if taper != 0.0 {
            j["draft"] = (-taper).into();
            j["corners"] = ["Sharp", "Round", "Smooth"][(r.corners() as usize).min(2)].into();
        }
        j
    };
    let mut made = Vec::new();
    for n in &r.names {
        // A picked surface edge extrudes as its exact curve profile.
        if let Some(c) = picked.get(n) {
            let recipe = if taper == 0.0 {
                json!({"kind": "extrusion", "profile": super::extrusion_profile(c),
                    "dir": dir, "both": both, "solid": solid})
            } else {
                draft(json!({"kind": "extrusion", "profile": typed_profile(c),
                    "dir": dir, "both": false, "solid": solid}))
            };
            made.push(exact_solid("Extrude", recipe)?);
            continue;
        }
        let recipe = match doc.objects.iter().find(|o| &o.id_string() == n) {
            None => return Err(format!("Extrude: {n}: no longer in the document")),
            Some(o) => match &o.geometry {
                Geometry::Curve(c) if taper == 0.0 => json!({"kind": "extrusion",
                    "profile": super::extrusion_profile(c), "dir": dir, "both": both,
                    "solid": solid}),
                Geometry::Curve(c) => draft(json!({"kind": "extrusion",
                    "profile": typed_profile(c), "dir": dir, "both": false,
                    "solid": solid})),
                Geometry::Solid(_) => {
                    let a = recipe_named(doc, n)?;
                    if face_normal(&a).is_none() {
                        return Err(format!(
                            "Extrude: {n}: only a planar surface can be extruded in the \
                             native host yet"
                        ));
                    }
                    // As ExtrudeSrf: one boundary extrudes as its profile, so a disc
                    // gives {CYLINDER:1, PLANE:2}; a region with holes is the prism.
                    let loops = a["loops"].as_array().map_or(0, Vec::len);
                    match a["loops"][0].as_array().filter(|l| l.len() == 1) {
                        Some(l) if loops == 1 => draft(json!({"kind": "extrusion",
                            "profile": l[0], "dir": dir, "both": both, "solid": solid})),
                        _ => draft(json!({"kind": "prism", "a": a, "dir": dir,
                            "both": both, "solid": solid})),
                    }
                }
                _ => return Err(format!("Extrude: {n}: not a curve or surface")),
            },
        };
        made.push(exact_solid("Extrude", recipe)?);
    }
    let remove = if r.removes_input() {
        r.names
            .iter()
            .filter(|n| doc.objects.iter().any(|o| &o.id_string() == *n))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let color = doc
        .objects
        .iter()
        .find(|o| r.names.first() == Some(&o.id_string()))
        .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
    Ok(super::boolean_bg::Built {
        made,
        remove,
        color,
        extra: None,
        suffix: None,
    })
}

/// The heavy exact surface commands a live session builds on a worker.
pub(super) fn heavy(r: &SurfaceRequest) -> bool {
    matches!(
        r.command,
        CommandId::Cap
            | CommandId::ExtrudeSrf
            | CommandId::OffsetSrf
            | CommandId::BooleanSplit
            | CommandId::CreateSolid
            | CommandId::Pull
            | CommandId::ClosestPt
            | CommandId::ExtrudeSrfToPoint
            | CommandId::ExtrudeSrfAlongCrv
            | CommandId::Slab
            | CommandId::BlendSrf
            | CommandId::MatchSrf
            | CommandId::WireCut
    ) || (r.command == CommandId::Shell && !r.flag(sc::SURFACE_EDIT_THICKNESS))
}

/// Cap, ExtrudeSrf, OffsetSrf and Shell's exact result (the synchronous path and the
/// worker both run this). `shown`: Shell's display of its solid, if shown.
pub(super) fn surface_built(
    doc: &Document,
    r: &SurfaceRequest,
    shown: Option<&crate::exact::Display>,
) -> Result<super::boolean_bg::Built, String> {
    if r.command == CommandId::BooleanSplit {
        return super::solid_cmds::boolean_split_built(doc, r);
    }
    if r.command == CommandId::CreateSolid {
        return super::solid_cmds::create_solid_built(doc, r);
    }
    if r.command == CommandId::WireCut {
        return super::wire_cut::built(doc, r);
    }
    if r.command == CommandId::Pull {
        return super::place_cmds::pull_built(doc, r);
    }
    if r.command == CommandId::ClosestPt {
        return super::place_cmds::closest_pt_built(doc, r);
    }
    if matches!(r.command, CommandId::BlendSrf | CommandId::MatchSrf) {
        let (made, remove) = super::srf_blend::built(doc, r)?;
        let color = doc
            .objects
            .iter()
            .find(|o| r.names.first() == Some(&o.id_string()))
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        return Ok(super::boolean_bg::Built {
            made,
            remove,
            color,
            extra: None,
            suffix: None,
        });
    }
    let mut remove: Vec<String> = Vec::new();
    let mut self_remove: Vec<String> = Vec::new();
    let mut through: Option<f64> = None;
    let made: Vec<Geometry> = match r.command {
        CommandId::Cap => {
            // MEASURED `bridge.cap_planar_holes_occt`: geometry_core's exact `cap` closure,
            // replayed in the supervised worker (`crate::supervised`), never in the host.
            let mut out = Vec::new();
            for n in &r.names {
                let a = recipe_named(doc, n)?;
                out.push(exact_solid("Cap", cap_tree(&a)?)?);
                remove.push(n.clone());
            }
            out
        }
        CommandId::ExtrudeSrf => {
            let mut out = Vec::new();
            for n in &r.names {
                // MEASURED `make_extrude_srf` / `ExtrudeSrfCmd.direction_for`: a planar
                // surface extrudes along its plane normal, anything else along the
                // CPlane Z -- always the exact OCCT `prism` of the face, never facets.
                // Direction (SURFACE_DIRECTION): the picked unit axis replaces it.
                let (a, normal) = surface_operand(doc, n)?;
                let d = match (r.flag(sc::SURFACE_DIRECTION), r.point) {
                    (true, Some(axis)) => axis,
                    _ => narwhal_pure_core::extrude_plan::default_direction(normal, r.cplane_z)
                        .map_err(|_| "ExtrudeSrf: the extrusion direction is not finite")?,
                };
                let dir = d.map(|v| v * r.distance);
                let (both, solid) = (r.flag(sc::SURFACE_BOTH_SIDES), r.flag(sc::SURFACE_SOLID));
                // A region with one boundary extrudes through ExtrudeCrv's `extrusion`
                // recipe, so a disc gives {CYLINDER:1, PLANE:2}; a region with holes stays
                // the exact `prism` of the face (MEASURED `bridge.make_extrude_srf`).
                let loops = a["loops"].as_array().map_or(0, Vec::len);
                let single = a["loops"][0].as_array().filter(|l| l.len() == 1);
                let recipe = match single {
                    Some(l) if loops == 1 => json!({"kind": "extrusion", "profile": l[0],
                        "dir": dir, "both": both, "solid": solid}),
                    _ => json!({"kind": "prism", "a": a, "dir": dir, "both": both,
                        "solid": solid}),
                };
                out.push(closed_if_solid(
                    "ExtrudeSrf",
                    exact_solid("ExtrudeSrf", recipe)?,
                    solid,
                )?);
            }
            if r.flag(sc::SURFACE_DELETE_INPUT) {
                remove = r
                    .names
                    .iter()
                    .filter(|n| doc.objects.iter().any(|o| &o.id_string() == *n))
                    .cloned()
                    .collect();
            }
            out
        }
        CommandId::OffsetSrf => {
            // MEASURED `OffsetSrfCmd.execute`: a single surface offsets by
            // `thick_surface` (Solid=Yes) or alone (Solid=No), BothSides at +d and -d
            // (pure_core `offset_srf_distances`; two solids are united); a polysurface
            // offsets as one `offset` shape and refuses BothSides.
            let mut out = Vec::new();
            for n in &r.names {
                let a = recipe_named(doc, n)?;
                let bytes = crate::exact::replay(&a.to_string())?;
                let single = face_count(&a)? == 1;
                let mut distance = r.distance;
                if let (true, Some(p)) = (r.flag(sc::SURFACE_THROUGH_POINT), r.point) {
                    if !single {
                        return Err(format!(
                            "OffsetSrf: ThroughPoint needs a single surface; {n:?} is not one"
                        ));
                    }
                    distance = through_distance(&bytes, p)?;
                    through = Some(distance);
                }
                if !single {
                    if r.flag(sc::SURFACE_BOTH_SIDES) {
                        return Err("OffsetSrf: BothSides on POLYSURFACES is not implemented \
                                    yet -- a single surface is"
                            .into());
                    }
                    out.push(exact_solid(
                        "OffsetSrf",
                        json!({"kind": "offset", "a": a, "distance": distance,
                            "solid": r.flag(sc::SURFACE_SOLID)}),
                    )?);
                    continue;
                }
                let (count, ds) = narwhal_pure_core::offset_shell::offset_srf_distances(
                    distance,
                    r.flag(sc::SURFACE_BOTH_SIDES),
                    crate::commands::DOCUMENT_TOLERANCE,
                )
                .map_err(|e| {
                    use narwhal_pure_core::offset_shell::OffsetSrfPlanError as E;
                    format!(
                        "OffsetSrf: {}",
                        match e {
                            E::ZeroDistance => "the offset distance must not be zero",
                            E::InvalidInput => "invalid offset distance or tolerance",
                        }
                    )
                })?;
                let ds = &ds[..count];
                if r.flag(sc::SURFACE_SOLID) {
                    let solids: Vec<Value> = ds
                        .iter()
                        .map(|d| json!({"kind": "thick_surface", "a": a, "distance": d}))
                        .collect();
                    let recipe = match solids.as_slice() {
                        [one] => one.clone(),
                        [s1, s2] => json!({"kind": "boolean", "op": "UNION", "a": s1, "b": s2}),
                        _ => unreachable!("one or two distances"),
                    };
                    out.push(exact_solid("OffsetSrf", recipe)?);
                } else {
                    // OURS: the exact OCCT offset face, where Python fits a NURBS
                    // approximation (`native_nearest.surface_offset_fit`, exact only for planes).
                    for d in ds {
                        out.push(exact_solid(
                            "OffsetSrf",
                            json!({"kind": "offset", "a": a, "distance": d, "solid": false}),
                        )?);
                    }
                }
            }
            if r.flag(sc::SURFACE_DELETE_INPUT) {
                remove = r
                    .names
                    .iter()
                    .filter(|n| doc.objects.iter().any(|o| &o.id_string() == *n))
                    .cloned()
                    .collect();
            }
            out
        }
        CommandId::Shell => {
            // MEASURED `bridge.shell_occt`: the picked faces (1-based topology ids) and
            // the faces nearest the picked points are removed; recipe `shell`.
            let n = &r.names[0];
            let a = recipe_named(doc, n)?;
            let o = doc
                .objects
                .iter()
                .find(|o| &o.id_string() == n)
                .ok_or("gone")?;
            let Geometry::Solid(source) = &o.geometry else {
                return Err(format!("Shell: {n} is not an exact solid"));
            };
            let fresh;
            let display = match shown {
                Some(d) => d,
                None => {
                    fresh = crate::exact::tessellate(n, source, 0.01)?;
                    &fresh
                }
            };
            let count = display.faces.len() as u32;
            if let Some(bad) = r.faces.iter().find(|f| !(1..=count).contains(*f)) {
                return Err(format!("Shell: face {bad} is not a face of the solid"));
            }
            let mut remove: Vec<u32> = r.faces.clone();
            for p in &r.picks {
                remove.push(nearest_face(display, *p).ok_or("Shell: no face is near that point")?);
            }
            remove.sort_unstable();
            remove.dedup();
            if remove.len() as u32 >= count {
                return Err("Shell: leave at least one face unselected".into());
            }
            let made = exact_solid(
                "Shell",
                json!({"kind": "shell", "a": a, "remove": remove, "thickness": r.distance}),
            )?;
            if r.flag(sc::SURFACE_DELETE_INPUT) {
                self_remove.push(n.clone());
            }
            vec![made]
        }
        CommandId::ExtrudeSrfToPoint | CommandId::ExtrudeSrfAlongCrv | CommandId::Slab => {
            // DeleteInput removes the surface (never the path).
            if r.flag(sc::SURFACE_DELETE_INPUT) && r.command != CommandId::Slab {
                remove.push(r.names[0].clone());
            }
            super::srf_extrusions::built(doc, r)?
        }
        other => return Err(format!("{other:?}: not a heavy surface command")),
    };
    let color = doc
        .objects
        .iter()
        .find(|o| r.names.first() == Some(&o.id_string()))
        .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
    remove.extend(self_remove);
    Ok(super::boolean_bg::Built {
        made,
        remove,
        color,
        extra: None,
        // command_core's OffsetSrf ThroughPoint message reads the computed distance.
        suffix: through.map(|d| d.to_string()),
    })
}

/// MEASURED `cap_worker._worker` mode `create`: the version-1 Cap tree
/// `{kind: cap, version: 1, a, tolerance, source, result}` whose `source` and `result` are
/// `native_master` snapshots of the operand and the capped shape (geometry_core verifies
/// that binding on every replay). Both are built in the supervised worker.
fn cap_tree(a: &Value) -> Result<Value, String> {
    let tolerance = crate::commands::DOCUMENT_TOLERANCE;
    let source = crate::exact::replay(&a.to_string())?;
    let result =
        crate::exact::replay(&json!({"kind": "cap", "a": a, "tolerance": tolerance}).to_string())?;
    let tree = json!({"kind": "cap", "version": 1, "a": a, "tolerance": tolerance,
        "source": native_master(&source)?, "result": native_master(&result)?});
    // The bound tree must replay (geometry_core checks source/snapshot/result).
    crate::exact::replay(&tree.to_string())?;
    Ok(tree)
}

/// MEASURED `occt_backend.native_master_recipe`: `{kind: native_master, encoding: "OCCT
/// BinTools", wrapper_type: <the shape's TopoDS class>, data: <base64>}`.
pub(crate) fn native_master(bytes: &[u8]) -> Result<Value, String> {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let node = |w: &str| {
        json!({"kind": "native_master", "encoding": "OCCT BinTools", "wrapper_type": w,
            "data": data})
    };
    let wrapper = [
        "TopoDS_Solid",
        "TopoDS_Shell",
        "TopoDS_Compound",
        "TopoDS_CompSolid",
        "TopoDS_Face",
    ]
    .into_iter()
    .find(|w| crate::exact::replay_flags(&node(w).to_string(), 0).is_ok())
    .ok_or("Cap: the exact result is not a solid, shell or compound")?;
    Ok(node(wrapper))
}

/// The number of faces of an exact recipe (OCCT topology).
fn face_count(a: &Value) -> Result<usize, String> {
    Ok(
        crate::exact::tessellate("count", &crate::exact::Source::Recipe(a.to_string()), 1.0)?
            .faces
            .len(),
    )
}

/// MEASURED `OffsetSrfCmd._through_distance`: the point's signed distance along the
/// surface normal at the exact closest point (geometry_core `nearest_face_v1` mode 2, the
/// `closest_point_and_normal_on_shape` query), signed by pure_core `through_point_distance`.
fn through_distance(bytes: &[u8], p: P3) -> Result<f64, String> {
    #[cfg(feature = "exact")]
    {
        crate::exact::count_measure();
        extern "C" {
            fn narwhal_geometry_core_nearest_face_v1(
                data: *const u8,
                length: usize,
                mode: u32,
                point: *const f64,
                out: *mut f64,
            ) -> i64;
        }
        let mut out = [0f64; 13];
        let found = unsafe {
            narwhal_geometry_core_nearest_face_v1(
                bytes.as_ptr(),
                bytes.len(),
                2,
                p.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        if found != 1 {
            return Err("OffsetSrf: the surface has no face near that point".into());
        }
        narwhal_pure_core::offset_shell::through_point_distance(
            p,
            [out[1], out[2], out[3]],
            [out[4], out[5], out[6]],
            crate::commands::DOCUMENT_TOLERANCE,
        )
        .map_err(|e| {
            use narwhal_pure_core::offset_shell::ThroughPointError as E;
            // MEASURED `native_offset_shell.through_point_distance` messages.
            format!(
                "OffsetSrf: {}",
                match e {
                    E::ZeroDistance => "the point lies on the surface, so the offset would be zero",
                    E::DegenerateNormal => "the surface normal at the closest point is degenerate",
                    E::InvalidInput => "invalid through-point coordinates or tolerance",
                }
            )
        })
    }
    #[cfg(not(feature = "exact"))]
    {
        let _ = (bytes, p);
        Err("OffsetSrf: ThroughPoint needs the exact (OCCT) build".into())
    }
}

/// The 1-based id of the display face nearest `p` (display face order is the topology
/// order, MEASURED for edges in `App::edge_at`). Only resolves the pick; the geometry built
/// is the exact recipe.
fn nearest_face(d: &crate::exact::Display, p: P3) -> Option<u32> {
    let mut best: Option<(f64, u32)> = None;
    for (k, f) in d.faces.iter().enumerate() {
        for t in &f.triangles {
            let q = closest_on_triangle(p, t.map(|i| f.vertices[i as usize]));
            let dd = dot(sub(q, p), sub(q, p));
            if best.is_none_or(|b| dd < b.0) {
                best = Some((dd, k as u32 + 1));
            }
        }
    }
    best.map(|b| b.1)
}

/// Ericson, Real-Time Collision Detection 5.1.5.
fn closest_on_triangle(p: P3, [a, b, c]: [P3; 3]) -> P3 {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let at = |u: f64, v: f64| [0, 1, 2].map(|k| a[k] + ab[k] * u + ac[k] * v);
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return at(d1 / (d1 - d3), 0.0);
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return at(0.0, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0, 1, 2].map(|k| b[k] + (c[k] - b[k]) * w);
    }
    let den = 1.0 / (va + vb + vc);
    at(vb * den, vc * den)
}

/// A planar surface's frame for the unified Extrude: a point of its outer loop and its
/// unit plane normal; `None` for anything else (curves are framed by `extrude_frame`).
pub(super) fn surface_frame(doc: &Document, name: &str) -> Option<(P3, P3)> {
    let a = recipe_named(doc, name).ok()?;
    let normal = face_normal(&a)?;
    let first = a.get("loops")?.get(0)?.get(0)?;
    let start: P3 = match first.get("ctype")?.as_str()? {
        "circle" => serde_json::from_value(first.get("center")?.clone()).ok()?,
        "polyline" => serde_json::from_value(first.get("points")?.get(0)?.clone()).ok()?,
        "nurbs" => serde_json::from_value(first.get("poles")?.get(0)?.clone()).ok()?,
        _ => return None,
    };
    Some((start, normal))
}

/// The normal of a `planar_face` recipe's outer loop (the surfaces PlanarSrf/Plane make).
fn face_normal(a: &Value) -> Option<P3> {
    if a.get("kind")?.as_str()? != "planar_face" {
        return None;
    }
    let first = a.get("loops")?.get(0)?.get(0)?;
    if first.get("ctype")?.as_str()? == "circle" {
        let n: P3 = serde_json::from_value(first.get("normal")?.clone()).ok()?;
        let l = dot(n, n).sqrt();
        return (l > 0.0).then(|| n.map(|v| v / l));
    }
    let pts: Vec<P3> = match first.get("ctype")?.as_str()? {
        "polyline" => serde_json::from_value(first.get("points")?.clone()).ok()?,
        "nurbs" => serde_json::from_value(first.get("poles")?.clone()).ok()?,
        _ => return None,
    };
    let o = *pts.first()?;
    let mut n = [0.0; 3];
    for w in pts.windows(2) {
        let c = cross(sub(w[0], o), sub(w[1], o));
        n = [n[0] + c[0], n[1] + c[1], n[2] + c[2]];
    }
    let l = dot(n, n).sqrt();
    (l > 1e-12).then(|| n.map(|v| v / l))
}

/// geometry_core's ABI-1 inspection record (`NarwhalBrepInspectionV1`), shared with
/// the display worker ([`crate::exact::Facts`]).
#[cfg(feature = "exact")]
pub(super) use crate::exact::inspect_brep;

#[cfg(all(test, feature = "exact"))]
mod tests {
    use crate::app::tests::{app, last, solid, typed};
    use crate::app::App;
    use crate::document::Geometry;

    use super::inspect_brep;
    use crate::exact::Inspection;

    /// The last object's recipe and its OCCT inspection.
    fn last_solid(a: &App) -> (serde_json::Value, Inspection) {
        let o = a.scene.doc.objects.last().expect("an object");
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?} {:?}", o.geometry, a.hud.cmd.transcript())
        };
        let bytes = crate::exact::replay(j).unwrap();
        let i = inspect_brep(&bytes).unwrap();
        (serde_json::from_str(j).unwrap(), i)
    }

    fn name(a: &App, i: usize) -> String {
        a.scene.doc.objects[i].id_string()
    }

    /// Faces by kind: [plane, cylinder, cone, sphere, torus, bezier, bspline, revolution,
    /// extrusion, offset, other].
    fn planes(i: &Inspection) -> u64 {
        i.kinds[0]
    }

    #[test]
    fn planarsrf_makes_one_exact_face_with_a_hole() {
        let mut a = app();
        typed(&mut a, "Rectangle\n0,0,0\n10,10,0\n");
        typed(&mut a, "Circle\n5,5,0\n2\n");
        let (r, c) = (name(&a, 0), name(&a, 1));
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, &format!("PlanarSrf\n{r}\n{c}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            n + 1
        );
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "planar_face");
        assert_eq!(
            v["loops"].as_array().unwrap().len(),
            2,
            "the circle is a hole"
        );
        assert_eq!((i.face_count, planes(&i)), (1, 1));
        let area = 100.0 - std::f64::consts::PI * 4.0;
        let _ = area;
    }

    #[test]
    fn planarsrf_refuses_an_open_curve_and_changes_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,0,0\n");
        let l = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{l}\n\n"));
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
    }

    #[test]
    fn edgesrf_from_four_lines_is_one_exact_face() {
        let mut a = app();
        for l in [
            "0,0,0\n4,0,0",
            "4,0,0\n4,4,1",
            "4,4,1\n0,4,0",
            "0,4,0\n0,0,0",
        ] {
            typed(&mut a, &format!("Line\n{l}\n"));
        }
        let names: Vec<String> = (0..4).map(|i| name(&a, i)).collect();
        typed(&mut a, &format!("EdgeSrf\n{}\n\n", names.join("\n")));
        assert!(last(&a).contains("from 4 edge curves"), "{}", last(&a));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "edge_surface");
        assert_eq!(i.face_count, 1);
    }

    /// MEASURED today (selection_persist 03): a preselected box is named before the
    /// count is checked; one curve still gets the count message.
    #[test]
    fn edgesrf_names_non_curves_before_the_count() {
        let mut a = app();
        let bx = solid(&mut a, r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        let shown = a.object_display_name(0);
        typed(&mut a, &format!("EdgeSrf\n{bx}\n\n"));
        assert_eq!(
            last(&a),
            format!("EdgeSrf: only curves can be edges ({shown})")
        );
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let l = name(&a, 1);
        typed(&mut a, &format!("EdgeSrf\n{l}\n\n"));
        assert_eq!(last(&a), "EdgeSrf: select 2, 3, or 4 curves");
    }

    #[test]
    fn dupedge_and_dupborder_duplicate_the_exact_edges() {
        let mut a = app();
        let cyl = solid(&mut a, r#"{"kind":"cylinder","radius":2,"height":5}"#);
        let bx = solid(
            &mut a,
            r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[1,0,0,9,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        // MEASURED docstring: a cylinder is 2 closed circles + 1 open seam; a box 12 lines.
        typed(&mut a, &format!("DupEdge\n{cyl}\n{bx}\n\n"));
        assert_eq!(last(&a), "Duplicate Edge -- 15 curve(s) from the selection");
        let edges = a.scene.doc.objects.len();
        assert_eq!(edges, 2 + 15);
        // A closed solid has no naked edge: no border at all.
        typed(&mut a, &format!("DupBorder\n{cyl}\n{bx}\n\n"));
        assert!(last(&a).contains("have no naked edges"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), edges);
    }

    /// The uncapped cylinder side: radius 2, 3 high, one face with a seam.
    const OPEN_CYLINDER: &str = r#"{"kind":"extrusion","profile":{"ctype":"circle","radius":2,
        "center":[0,0,0],"normal":[0,0,1]},"dir":[0,0,3],"both":false,"solid":false}"#;

    /// MEASURED help: DupBorder duplicates the NAKED edges joined into borders. A planar
    /// rectangle's four open lines are ONE closed border; an open cylinder gives its two
    /// exact circles (never the seam); one Undo record.
    #[test]
    fn dupborder_joins_the_naked_edges_into_borders() {
        let mut a = app();
        let rect = solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[4,0,0],[4,3,0],[0,3,0],[0,0,0]]}]]}"#,
        );
        typed(&mut a, &format!("DupBorder\n{rect}\n\n"));
        assert_eq!(
            last(&a),
            "Duplicate Border -- 1 curve(s) from the selection"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        let Geometry::Curve(c) = &a.scene.doc.objects[1].geometry else {
            panic!("a curve")
        };
        let p = crate::tess::sample_curve(c, 0.0);
        let (s, e) = (p[0], p[p.len() - 1]);
        assert!(
            (0..3).all(|k| (s[k] - e[k]).abs() < 1e-9),
            "closed {s:?} {e:?}"
        );
        let corner = |q: [f64; 3]| p.iter().any(|x| (0..3).all(|k| (x[k] - q[k]).abs() < 1e-9));
        assert!(corner([4.0, 0.0, 0.0]) && corner([4.0, 3.0, 0.0]) && corner([0.0, 3.0, 0.0]));
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 1);

        let cyl = solid(&mut a, OPEN_CYLINDER);
        typed(&mut a, &format!("DupBorder\n{cyl}\n\n"));
        assert_eq!(
            last(&a),
            "Duplicate Border -- 2 curve(s) from the selection"
        );
        for o in &a.scene.doc.objects[2..] {
            let Geometry::Curve(c) = &o.geometry else {
                panic!("a curve")
            };
            // Exact rational circles of radius 2, not polylines or the seam line.
            assert!(c.order >= 3 && c.rational, "{c:?}");
            for q in crate::tess::sample_curve(c, 0.0) {
                assert!(
                    ((q[0] * q[0] + q[1] * q[1]).sqrt() - 2.0).abs() < 1e-9,
                    "{q:?}"
                );
            }
        }
    }

    /// MEASURED `_DupEdgesBase.execute`: OutputLayer=Input puts each edge curve on its
    /// input's layer; Current keeps the current layer. One Undo record.
    #[test]
    fn dupedge_output_layer_input_uses_each_inputs_layer() {
        use narwhal_host_document as hd;
        let mut a = app();
        let cyl = solid(&mut a, OPEN_CYLINDER);
        let id = hd::Id(a.scene.doc.objects[0].id);
        let au = a.history.authority.as_mut().unwrap();
        let current = au.layer().unwrap();
        let settings = au.doc.layers()[0].clone();
        let mut t = au.doc.begin("Layer");
        let other = t.add_layer_path("Other", &settings).unwrap();
        t.commit();
        au.set_properties(&[id], None, Some(other)).unwrap();
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, &format!("DupBorder\nOutputLayer=Input\n{cyl}\n\n"));
        assert_eq!(
            last(&a),
            "Duplicate Border -- 2 curve(s) from the selection"
        );
        assert_eq!(a.scene.doc.objects.len(), 3);
        for k in 1..3 {
            let e = hd::Id(a.scene.doc.objects[k].id);
            assert_eq!(a.layer_id_of(e), Some(other));
        }
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(
            &mut a,
            &format!("DupBorder\nOutputLayer=Current\n{cyl}\n\n"),
        );
        let e = hd::Id(a.scene.doc.objects[2].id);
        assert_eq!(a.layer_id_of(e), Some(current));
    }

    #[test]
    fn srfpt_builds_the_exact_triangle_and_bilinear_patch() {
        let mut a = app();
        // Enter at the fourth corner: the planar triangle (MEASURED `SrfPtCmd._feed`).
        typed(&mut a, "SrfPt\n0,0,0\n4,0,0\n0,3,0\n\n");
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "planar_face", "{}", last(&a));
        assert_eq!((i.face_count, planes(&i)), (1, 1), "{i:?}");
        assert!(last(&a).ends_with("(triangular surface)"), "{}", last(&a));
        // Four non-coplanar corners: one bilinear (B-spline), never planar facets.
        typed(&mut a, "SrfPt\n0,0,0\n4,0,0\n4,3,2\n0,3,0\n");
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "loft", "{}", last(&a));
        assert_eq!((i.face_count, planes(&i)), (1, 0), "{i:?}");
        assert!(last(&a).ends_with("(four-corner surface)"), "{}", last(&a));
        // The patch passes through its corners: the bilinear midpoint is the corner mean.
        let d = crate::exact::tessellate("t", &crate::exact::Source::Recipe(v.to_string()), 0.01)
            .unwrap();
        // ...and its boundary runs corner 2 -> 3 (picked round the boundary, 1-2-3-4).
        for q in [[2.0, 1.5, 0.5], [4.0, 1.5, 1.0], [2.0, 3.0, 1.0]] {
            let f = &d.faces[0];
            let near = f
                .triangles
                .iter()
                .map(|t| {
                    let p = super::closest_on_triangle(q, t.map(|i| f.vertices[i as usize]));
                    (p[0] - q[0]).hypot(p[1] - q[1]).hypot(p[2] - q[2])
                })
                .fold(f64::MAX, f64::min);
            assert!(near < 0.05, "{q:?} {near}");
        }
        // MEASURED messages for degenerate corners.
        let before = a.scene.doc.objects.len();
        typed(&mut a, "SrfPt\n0,0,0\n1,1,1\n2,2,2\n\n");
        assert!(
            last(&a)
                .ends_with("SrfPt: the first three corners are in a line. Nothing was created."),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), before);
    }

    #[test]
    fn extrudecrvtopoint_of_a_circle_is_an_airtight_cone() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("ExtrudeCrvToPoint\n{c}\n0,0,6\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrude_to_point");
        assert_eq!(i.airtight, 1, "{i:?}");
        let cone = std::f64::consts::PI * 4.0 * 6.0 / 3.0;
        assert!((i.volume - cone).abs() < 1e-6 * cone, "{}", i.volume);
    }

    #[test]
    fn extrudecrvtapered_is_an_airtight_drafted_solid_along_the_curve_normal() {
        let mut a = app();
        // A front-plane square: its plane normal is Y, not the Top CPlane's Z.
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,0,4\n0,0,4\nC\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("ExtrudeCrvTapered\n{c}\n2\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrusion", "{}", last(&a));
        assert_eq!(v["draft"], 5.0);
        let d = &v["dir"];
        assert!(
            d[1].as_f64().unwrap().abs() == 2.0 && d[2].as_f64().unwrap() == 0.0,
            "{d}"
        );
        assert_eq!((i.airtight, i.face_count, planes(&i)), (1, 6, 6), "{i:?}");
        // Positive DraftAngle tapers inward: less than the straight prism's 32.
        assert!(i.volume < 32.0 && i.volume > 25.0, "{}", i.volume);
    }

    /// An arch: an open 120-degree cylindrical face of radius 2 in the XZ plane, 5 long in Y.
    const ARCH: &str = r#"{"kind":"extrusion","profile":{"ctype":"arc","center":[0,0,0],
        "normal":[0,-1,0],"xaxis":[1,0,0],"radius":2,"start":0.5235987755982988,
        "end":2.6179938779914944},"dir":[0,5,0],"both":false,"solid":false}"#;

    /// The arch swept 2 along Z: {CYLINDER:2, PLANE:4}, airtight, volume = its XY shadow
    /// (2 r cos 30deg x 5) x 2 -- the exact prism, no B-spline or faceted face.
    fn assert_exact_arch_prism(a: &App, dir: [f64; 3]) {
        let (v, i) = last_solid(a);
        assert_eq!(v["kind"], "prism", "{}", last(a));
        assert_eq!(
            v["a"]["kind"], "extrusion",
            "the operand's recipe is nested"
        );
        let d: Vec<f64> = (0..3).map(|k| v["dir"][k].as_f64().unwrap()).collect();
        assert_eq!(d, dir);
        assert_eq!(
            (i.airtight, i.face_count, i.kinds[0], i.kinds[1]),
            (1, 6, 4, 2),
            "{i:?}"
        );
        assert_eq!(i.kinds[5] + i.kinds[6] + i.kinds[10], 0, "{i:?}");
        let want = 2.0 * 2.0 * (std::f64::consts::PI / 6.0).cos() * 5.0 * 2.0;
        assert!(
            (i.volume - want).abs() < 1e-6 * want,
            "{} vs {want}",
            i.volume
        );
    }

    /// MEASURED `make_extrude_srf`: a non-planar surface extrudes along the CPlane Z as the
    /// exact `prism` of its face.
    #[test]
    fn extrudesrf_of_a_curved_surface_is_the_exact_prism_along_cplane_z() {
        let mut a = app();
        let s = solid(&mut a, ARCH);
        typed(&mut a, &format!("ExtrudeSrf\n{s}\nSolid=Yes\n2\n"));
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_exact_arch_prism(&a, [0.0, 0.0, 2.0]);
    }

    /// The Gumball's Extrude dots show for a one-face curved surface, and a drag makes the
    /// same exact prism along the dragged axis.
    #[test]
    fn gumball_extrude_of_a_curved_surface_is_the_exact_prism() {
        let mut a = app();
        solid(&mut a, ARCH);
        a.scene.selected = vec![0];
        assert!(a.gumball_extrude_available());
        a.gumball_extrude([0.0, 0.0, 2.0], false);
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_exact_arch_prism(&a, [0.0, 0.0, 2.0]);
        // A closed solid shows no dots.
        let mut b = app();
        solid(&mut b, r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        b.scene.selected = vec![0];
        assert!(!b.gumball_extrude_available());
    }

    /// An open polysurface -- a flat floor joined to a quarter cylinder, swept 5 along Y.
    const FLOOR_AND_QUARTER: &str = r#"{"kind":"extrusion","profile":{"ctype":"polycurve",
        "segments":[{"ctype":"line","a":[0,0,0],"b":[2,0,0]},{"ctype":"arc","center":[2,0,1],
        "normal":[0,-1,0],"xaxis":[1,0,0],"radius":1,"start":4.71238898038469,
        "end":6.283185307179586}]},"dir":[0,5,0],"both":false,"solid":false}"#;

    /// Gumball refreshes answer the Extrude dots without rebuilding the exact shape: from
    /// the solid's measured facts when the display has them (no build at all), and else
    /// from one build per exact source, cached -- an edit (same object id, new source, no
    /// facts yet) is answered afresh, once.
    #[test]
    fn gumball_refreshes_build_an_unchanged_polysurface_once() {
        let builds = || super::EXTRUDABLE_BUILDS.with(|n| n.get());
        let dots = |a: &App| {
            let w = a.gumball_widget(0).expect("a Gumball");
            let n = w.handles.len();
            for _ in 0..20 {
                assert_eq!(a.gumball_widget(0).expect("a Gumball").handles.len(), n);
            }
            n
        };
        let mut a = app();
        solid(&mut a, FLOOR_AND_QUARTER);
        a.scene.selected = vec![0];
        let start = builds();
        let open = dots(&a);
        assert!(a.gumball_extrude_available());
        // Its facts (face count, airtightness) were measured with its display.
        assert_eq!(builds() - start, 0);

        // The same object becomes a closed box, with no facts measured for it yet: the
        // Extrude dots go, and 20 refreshes build its exact shape once.
        a.scene.doc.objects[0].geometry = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#.into(),
        ));
        let closed = dots(&a);
        assert!(!a.gumball_extrude_available());
        assert!(closed < open, "{closed} {open}");
        assert_eq!(builds() - start, 1);
    }

    /// MEASURED `bridge.gumball_extrude` (whole open polysurface): the per-face exact prisms
    /// unioned into ONE airtight solid; the quarter cylinder stays CYLINDER (top and
    /// bottom), no B-spline or faceted face, and every column is 2 tall so the volume is
    /// 2 x the 3 x 5 shadow. Ctrl (open) gives the open prism of the whole shape.
    #[test]
    fn gumball_extrude_of_an_open_polysurface_is_one_exact_solid() {
        let mut a = app();
        solid(&mut a, FLOOR_AND_QUARTER);
        a.scene.selected = vec![0];
        a.gumball_extrude([0.0, 0.0, 2.0], false);
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "boolean", "{v}");
        assert_eq!(v["a"]["a"]["kind"], "face", "{v}");
        assert_eq!(i.airtight, 1, "{i:?}");
        assert_eq!(i.kinds[1], 2, "{i:?}");
        assert_eq!(i.kinds[5] + i.kinds[6] + i.kinds[10], 0, "{i:?}");
        assert!((i.volume - 30.0).abs() < 1e-6, "{}", i.volume);
        // Ctrl: the open sides.
        let mut b = app();
        solid(&mut b, FLOOR_AND_QUARTER);
        b.scene.selected = vec![0];
        b.gumball_extrude([0.0, 0.0, 2.0], true);
        let (v, i) = last_solid(&b);
        assert_eq!(
            (v["kind"].as_str(), v["solid"].as_bool()),
            (Some("prism"), Some(false))
        );
        assert_eq!(i.airtight, 0, "{i:?}");
        // A direction in a planar face's plane is refused by name; nothing changes.
        let mut c = app();
        solid(&mut c, FLOOR_AND_QUARTER);
        c.scene.selected = vec![0];
        c.gumball_extrude([1.0, 0.0, 0.0], false);
        assert_eq!(c.scene.doc.objects.len(), 1);
        assert!(
            format!("{:?}", c.hud.cmd.transcript()).contains("lies in the face plane"),
            "{:?}",
            c.hud.cmd.transcript()
        );
    }

    /// ExtrudeSrf Direction: the picked axis replaces the plane normal, still the exact
    /// disc extrusion {CYLINDER:1, PLANE:2}; then the remembered distance repeats on Enter.
    #[test]
    fn extrudesrf_direction_extrudes_along_the_picked_axis_and_enter_repeats() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = name(&a, 1);
        typed(
            &mut a,
            &format!("ExtrudeSrf\n{s}\nSolid=Yes\nDirection\n0,0,0\n0,0,-1\n3\n"),
        );
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrusion", "{}", last(&a));
        assert_eq!((i.airtight, i.face_count, i.kinds[1]), (1, 3, 1), "{i:?}");
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects.last().unwrap().geometry).unwrap();
        assert!(
            (lo[2] + 3.0).abs() < 1e-6 && hi[2].abs() < 1e-6,
            "{lo:?} {hi:?}"
        );
        // Enter at the next distance prompt uses the remembered 3 (the normal side).
        typed(&mut a, &format!("ExtrudeSrf\n{s}\n\n"));
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects.last().unwrap().geometry).unwrap();
        assert!(
            lo[2].abs() < 1e-6 && (hi[2] - 3.0).abs() < 1e-6,
            "{lo:?} {hi:?}"
        );
    }

    #[test]
    fn extrudesrf_and_offsetsrf_and_cap_stay_exact() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = name(&a, 1);
        typed(&mut a, &format!("ExtrudeSrf\n{s}\nSolid=Yes\n3\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrusion", "{}", last(&a));
        // A disc extrudes to {CYLINDER:1, PLANE:2}, airtight.
        assert_eq!(
            (i.airtight, i.face_count, planes(&i), i.kinds[1]),
            (1, 3, 2, 1),
            "{i:?}"
        );
        let cyl = std::f64::consts::PI * 4.0 * 3.0;
        assert!((i.volume - cyl).abs() < 1e-6 * cyl, "{}", i.volume);
        // Open tube (no Solid) then Cap: an airtight cylinder.
        typed(&mut a, &format!("ExtrudeSrf\n{s}\n3\n"));
        let tube = a.scene.doc.objects.last().unwrap().id_string();
        let (_, open) = last_solid(&a);
        assert_eq!(open.airtight, 0, "{open:?}");
        let count = a.scene.doc.objects.len();
        typed(&mut a, &format!("Cap\n{tube}\n\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "cap", "{}", last(&a));
        // The Python form (cap_worker `create`): exactly these keys, version 1, the operand's
        // recipe as `a`, and native_master snapshots of the source and the result.
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["a", "kind", "result", "source", "tolerance", "version"]
        );
        assert_eq!(
            (v["version"].as_i64(), v["tolerance"].as_f64()),
            (Some(1), Some(0.001))
        );
        assert_eq!(v["a"]["kind"], "extrusion");
        for k in ["source", "result"] {
            let mut m: Vec<&str> = v[k]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            m.sort_unstable();
            assert_eq!(m, ["data", "encoding", "kind", "wrapper_type"], "{k}");
            assert_eq!(
                (v[k]["kind"].as_str(), v[k]["encoding"].as_str()),
                (Some("native_master"), Some("OCCT BinTools"))
            );
        }
        assert_eq!(v["source"]["wrapper_type"], "TopoDS_Shell");
        assert_eq!(v["result"]["wrapper_type"], "TopoDS_Solid");
        assert_eq!(i.airtight, 1, "{i:?}");
        assert!((i.volume - cyl).abs() < 1e-6 * cyl, "{}", i.volume);
        assert_eq!(
            a.scene.doc.objects.len(),
            count,
            "Cap replaces the open object"
        );
        // OffsetSrf of the disc: exact, one face moved by the distance.
        typed(
            &mut a,
            &format!("OffsetSrf\n{s}\nSolid=No\nDeleteInput=No\n\n"),
        );
        let (v, _) = last_solid(&a);
        assert_eq!(v["kind"], "offset", "{:?}", a.hud.cmd.transcript());
        assert_eq!(v["distance"], 1.0);
        // ThroughPoint: offset through (0,0,-2.5), i.e. 2.5 against the disc's +Z normal.
        typed(&mut a, &format!("OffsetSrf\n{s}\nThroughPoint\n0,0,-2.5\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["distance"], -2.5, "{}", last(&a));
        let cyl = std::f64::consts::PI * 4.0 * 2.5;
        assert!(
            (i.volume - cyl).abs() < 1e-6 * cyl,
            "Solid=Yes slab: {}",
            i.volume
        );
    }

    #[test]
    fn sweep1_is_smooth_along_the_rail() {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n10,0,0\n5,5,0\n");
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let (rail, sec) = (name(&a, 0), name(&a, 1));
        typed(&mut a, &format!("Sweep1\n{rail}\n{sec}\n\n"));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "sweep1", "{}", last(&a));
        assert!(i.face_count >= 1);
        // Audit gate 4: no face is planar strips along a curved rail.
        assert_eq!(planes(&i), 0, "{i:?}");
    }

    fn add_box(a: &mut App) -> String {
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"box","dx":10,"dy":10,"dz":4}"#.into(),
                )),
            )
            .unwrap();
        a.sync();
        name(a, 0)
    }

    /// The removed face is the picked one: the cavity floor (z = 1) is a face, the top is open.
    fn assert_open_top_shell(a: &App) {
        let (v, i) = last_solid(a);
        assert_eq!(v["kind"], "shell", "{}", last(a));
        assert_eq!(i.airtight, 1, "{i:?}");
        assert!(
            (i.volume - (400.0 - 8.0 * 8.0 * 3.0)).abs() < 1e-6,
            "{}",
            i.volume
        );
        let o = a.scene.doc.objects.last().unwrap();
        let Geometry::Solid(s) = &o.geometry else {
            unreachable!()
        };
        let d = crate::exact::tessellate("t", s, 0.1).unwrap();
        let flat_at = |z: f64| {
            d.faces
                .iter()
                .any(|f| f.vertices.iter().all(|p| (p[2] - z).abs() < 1e-9))
        };
        assert!(
            flat_at(1.0) && flat_at(0.0) && !flat_at(3.0),
            "the top was removed"
        );
    }

    #[test]
    fn shell_removes_the_face_nearest_a_typed_point() {
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n\n"));
        assert!(
            last(&a).contains("pick at least one face to remove"),
            "{}",
            last(&a)
        );
        typed(&mut a, "5,5,4\n");
        assert!(last(&a).contains("1 face(s) picked"), "{}", last(&a));
        typed(&mut a, "\n");
        assert!(
            last(&a).contains("(thickness 1, 1 face(s) removed)"),
            "{}",
            last(&a)
        );
        assert_eq!(
            a.scene.doc.objects.len(),
            1,
            "DeleteInput=Yes replaces the box"
        );
        assert_open_top_shell(&a);
    }

    #[test]
    fn shell_edit_thickness_replays_history_in_place() {
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n"));
        let prompt = a.runner.prompt().unwrap();
        assert!(
            prompt.contains("Thickness=1")
                && prompt.contains("DeleteInput=Yes")
                && prompt.contains("EditThickness"),
            "{prompt}"
        );
        typed(&mut a, "Thickness\n");
        assert_eq!(a.runner.prompt().unwrap(), "Thickness <1.000>:");
        typed(&mut a, "\nDeleteInput\n");
        assert!(a.runner.prompt().unwrap().contains("DeleteInput=No"));
        typed(&mut a, "5,5,4\n\n");
        assert_open_top_shell(&a);
        let shell = name(&a, 1);
        let (before, _) = last_solid(&a);
        typed(&mut a, &format!("Shell\n{b}\n0,5,2\nEditThickness\n"));
        assert!(a
            .runner
            .prompt()
            .unwrap()
            .starts_with("Select shells with history for editing thickness"));
        typed(&mut a, &format!("{shell}\n2\n"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(name(&a, 0), b);
        assert_eq!(name(&a, 1), shell);
        let (after, i) = last_solid(&a);
        assert_eq!(after["a"], before["a"]);
        assert_eq!(after["remove"], before["remove"]);
        assert_eq!(i.airtight, 1);
        assert!(
            (i.volume - (400.0 - 6.0 * 6.0 * 2.0)).abs() < 1e-6,
            "{i:?} {}",
            last(&a)
        );
        let Geometry::Solid(s) = &a.scene.doc.objects[1].geometry else {
            unreachable!()
        };
        let d = crate::exact::tessellate("edited", s, 0.1).unwrap();
        assert!(d
            .faces
            .iter()
            .any(|f| f.vertices.iter().all(|p| (p[2] - 2.0).abs() < 1e-9)));
        typed(&mut a, "Undo\n");
        assert_eq!(last_solid(&a).0, before);
    }

    #[test]
    fn shell_edit_thickness_refuses_purged_history() {
        use crate::exact::Source;
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n5,5,4\n\n"));
        let shell = name(&a, 0);
        let master = crate::exact::replay(&last_solid(&a).0.to_string()).unwrap();
        let bare = Geometry::Solid(Source::Master(master));
        a.scene.doc.objects[0].geometry = bare.clone();
        typed(&mut a, &format!("Shell\nEditThickness\n{shell}\n2\n"));
        assert!(last(&a).contains("without a recipe"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects[0].geometry, bare);
    }

    #[test]
    fn shell_edit_thickness_refuses_unrelated_recipe() {
        let mut a = app();
        let b = add_box(&mut a);
        let before = last_solid(&a).0;
        typed(&mut a, &format!("Shell\nEditThickness\n{b}\n2\n"));
        assert!(last(&a).contains("no shell history"), "{}", last(&a));
        assert_eq!(last_solid(&a).0, before);
        typed(&mut a, &format!("Shell\nEditThickness\n{b}\n-1\n"));
        assert!(last(&a).contains("must be positive"), "{}", last(&a));
        assert_eq!(last_solid(&a).0, before);
    }

    #[test]
    fn shell_picks_the_face_under_a_viewport_click() {
        let mut a = app();
        let b = add_box(&mut a);
        typed(&mut a, &format!("Shell\n{b}\n"));
        a.scene.exact.update(&a.scene.doc, 0.01);
        let cam = *a.scene.camera();
        let (x, y) = crate::snap::project(&cam, [5.0, 5.0, 4.0]).unwrap();
        a.click(x, y);
        assert!(last(&a).contains("1 face(s) picked"), "{}", last(&a));
        typed(&mut a, "\n");
        assert_open_top_shell(&a);
    }

    /// ThroughPoint on a curved single surface (a 45-degree cylinder patch of radius 10, the
    /// Arc command's centre/start/end): the exact closest point and normal sign the
    /// distance; Solid=Yes is the radius 10..12 sector shell.
    #[test]
    fn offsetsrf_through_point_on_a_curved_surface() {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n10,0,0\n5,5,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\n4\n");
        let s = a.scene.doc.objects.last().unwrap().id_string();
        let t = std::f64::consts::PI / 8.0;
        typed(
            &mut a,
            &format!(
                "OffsetSrf\n{s}\nThroughPoint\n{},{},2\n",
                12.0 * t.cos(),
                12.0 * t.sin()
            ),
        );
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "thick_surface", "{}", last(&a));
        assert!(
            (v["distance"].as_f64().unwrap().abs() - 2.0).abs() < 1e-9,
            "{v}"
        );
        // MEASURED `OffsetSrfCmd.execute`: the message shows the through-point distance.
        let d = v["distance"].as_f64().unwrap();
        let want = format!("(offset {})", narwhal_command_core::text::format_num(d));
        assert!(last(&a).ends_with(&want), "{}", last(&a));
        let shell = std::f64::consts::PI / 8.0 * (144.0 - 100.0) * 4.0;
        assert!((i.volume - shell).abs() < 1e-6 * shell, "{}", i.volume);
    }

    /// BothSides on a single surface: +d and -d, united into one airtight slab.
    #[test]
    fn offsetsrf_both_sides_unites_one_slab() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = name(&a, 1);
        typed(&mut a, &format!("OffsetSrf\n{s}\nBothSides=Yes\n\n"));
        assert!(last(&a).ends_with("(offset +/-1)"), "{}", last(&a));
        let (v, i) = last_solid(&a);
        assert_eq!(
            (v["kind"].as_str(), v["op"].as_str()),
            (Some("boolean"), Some("UNION"))
        );
        assert_eq!(i.airtight, 1);
        let slab = std::f64::consts::PI * 4.0 * 2.0;
        assert!((i.volume - slab).abs() < 1e-6 * slab, "{}", i.volume);
    }

    /// #1303: the unified Extrude runs in the host. A circle is the exact
    /// {CYLINDER:1, PLANE:2} solid along the curve-plane normal, and ONE Undo removes it.
    #[test]
    fn unified_extrude_of_a_circle_is_an_exact_cylinder_and_one_undo_step() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("Extrude\n{c}\nSolid=Yes\n3\n"));
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(&a));
        let (v, i) = last_solid(&a);
        assert_eq!(v["kind"], "extrusion", "{}", last(&a));
        assert_eq!(
            (i.airtight, i.face_count, planes(&i), i.kinds[1]),
            (1, 3, 2, 1),
            "{i:?}"
        );
        let cyl = std::f64::consts::PI * 4.0 * 3.0;
        assert!((i.volume - cyl).abs() < 1e-6 * cyl, "{}", i.volume);
        assert!(last(&a).starts_with("Created"), "{}", last(&a));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(name(&a, 0), c, "the profile stays");
    }

    /// A Front-plane square extrudes along ITS normal (Y), Solid=No leaves an open
    /// four-plane tube, and DeleteInput removes the profile in the same Undo step.
    #[test]
    fn unified_extrude_follows_the_profile_normal_and_its_options() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,0,4\n0,0,4\nC\n");
        let c = name(&a, 0);
        typed(
            &mut a,
            &format!("Extrude\n{c}\nSolid=No\nDeleteInput=Yes\n2\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        let (v, i) = last_solid(&a);
        let d = &v["dir"];
        assert!(
            d[1].as_f64().unwrap().abs() == 2.0 && d[2].as_f64().unwrap() == 0.0,
            "{d}"
        );
        assert_eq!((i.airtight, i.face_count, planes(&i)), (0, 4, 4), "{i:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(name(&a, 0), c, "one Undo brings the profile back");
    }

    /// Tapered: a positive taper grows OUTWARD (the popup's sign), so the drafted square
    /// holds more than the straight prism's 32 and stays six exact planes.
    #[test]
    fn unified_extrude_tapered_grows_outward_and_stays_planar() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,4,0\n0,4,0\nC\n");
        let c = name(&a, 0);
        typed(
            &mut a,
            &format!("Extrude\n{c}\nMode=Tapered\nSolid=Yes\n2\n"),
        );
        let (v, i) = last_solid(&a);
        assert_eq!(v["draft"], -5.0, "{:?}", a.hud.cmd.transcript());
        assert_eq!((i.airtight, i.face_count, planes(&i)), (1, 6, 6), "{i:?}");
        assert!(i.volume > 32.0 && i.volume < 40.0, "{}", i.volume);
        // Tapered BothSides is refused by name and changes nothing.
        let before = a.scene.doc.objects.len();
        typed(
            &mut a,
            &format!("Extrude\n{c}\nMode=Tapered\nBothSides=Yes\n2\n"),
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("tapered BothSides")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), before);
    }

    /// A planar surface (a PlanarSrf disc) extrudes to the same exact cylinder.
    #[test]
    fn unified_extrude_of_a_planar_surface_is_exact() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let c = name(&a, 0);
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = name(&a, 1);
        typed(&mut a, &format!("Extrude\n{s}\nSolid=Yes\n3\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let (_, i) = last_solid(&a);
        assert_eq!(
            (i.airtight, i.face_count, planes(&i), i.kinds[1]),
            (1, 3, 2, 1),
            "{i:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }
}

/// Whether a solid is a surface the Gumball's extrude dots can extrude (MEASURED ui.py
/// `_extrude_handle_available`: one-face surfaces, and any brep that is not a closed
/// solid -- an open polysurface extrudes through `polysurface_extrusion`).
///
/// `known`: the face count and airtightness the display worker already measured for this
/// very source (`Some(None)`: it could not be measured), so the UI thread neither replays
/// nor inspects. Otherwise the answer is built once and cached per exact source: a source
/// is one object revision (as for [`crate::exact::tight_bounds`]); any edit makes a new one.
pub(super) fn is_extrudable_surface(
    source: &crate::exact::Source,
    known: Option<Option<(u64, bool)>>,
) -> bool {
    let open_or_one = |(n, closed): (u64, bool)| n == 1 || (n > 1 && !closed);
    if let Some(k) = known {
        return match source {
            crate::exact::Source::Recipe(j) => serde_json::from_str::<Value>(j)
                .is_ok_and(|a| face_normal(&a).is_some() || k.is_some_and(open_or_one)),
            crate::exact::Source::Master(_) => false,
        };
    }
    if let Some(known) = EXTRUDABLE.with(|c| c.borrow().get(source).copied()) {
        return known;
    }
    let answer = match source {
        crate::exact::Source::Recipe(j) => serde_json::from_str::<Value>(j).is_ok_and(|a| {
            face_normal(&a).is_some() || exact_face_and_airtight(source).is_some_and(open_or_one)
        }),
        crate::exact::Source::Master(_) => false,
    };
    EXTRUDABLE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= crate::exact::BOUNDS_CACHE_LIMIT {
            map.clear();
        }
        map.insert(source.clone(), answer);
    });
    answer
}

thread_local! {
    static EXTRUDABLE: std::cell::RefCell<std::collections::HashMap<crate::exact::Source, bool>> =
        Default::default();
    /// Exact shapes built by [`is_extrudable_surface`] (tests: a refresh builds nothing).
    #[cfg(test)]
    static EXTRUDABLE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The face count and airtightness of a solid's exact shape (None: cannot be built here).
#[cfg(feature = "exact")]
fn exact_face_and_airtight(s: &crate::exact::Source) -> Option<(u64, bool)> {
    #[cfg(test)]
    EXTRUDABLE_BUILDS.with(|n| n.set(n.get() + 1));
    let b = crate::exact::brep_bytes(s).ok()?;
    inspect_brep(&b)
        .ok()
        .map(|i| (i.face_count, i.airtight == 1))
}
#[cfg(not(feature = "exact"))]
fn exact_face_and_airtight(_: &crate::exact::Source) -> Option<(u64, bool)> {
    None
}

/// A surface operand's recipe and its exact plane normal (None: not one planar face).
fn surface_operand(doc: &Document, name: &str) -> Result<(Value, Option<P3>), String> {
    let a = recipe_named(doc, name)?;
    if let Some(n) = face_normal(&a) {
        return Ok((a, Some(n)));
    }
    let n = exact_face_normal(&a)?;
    Ok((a, n))
}

/// The face count of a recipe's exact shape (None when it cannot be built here).
#[cfg(feature = "exact")]
fn exact_face_count(a: &Value) -> Option<u64> {
    let s = crate::exact::Source::Recipe(a.to_string());
    let b = crate::exact::brep_bytes(&s).ok()?;
    inspect_brep(&b).ok().map(|i| i.face_count)
}
#[cfg(not(feature = "exact"))]
fn exact_face_count(_: &Value) -> Option<u64> {
    None
}

/// The exact plane normal of a one-face shape (OCCT topology, not its display mesh).
#[cfg(feature = "exact")]
fn exact_face_normal(a: &Value) -> Result<Option<P3>, String> {
    if exact_face_count(a) != Some(1) {
        return Ok(None);
    }
    let s = crate::exact::Source::Recipe(a.to_string());
    Ok(crate::exact::face_plane(&s, 0)?.map(|f| f[3]))
}
#[cfg(not(feature = "exact"))]
fn exact_face_normal(_: &Value) -> Result<Option<P3>, String> {
    Ok(None)
}

/// MEASURED `make_extrude_srf`: a solid result must be closed, else it is refused by name.
#[cfg(feature = "exact")]
pub(super) fn closed_if_solid(what: &str, g: Geometry, solid: bool) -> Result<Geometry, String> {
    if solid {
        if let Geometry::Solid(s) = &g {
            let i = inspect_brep(&crate::exact::brep_bytes(s)?)?;
            if i.airtight != 1 {
                return Err(format!("{what}: the result is not a closed solid"));
            }
        }
    }
    Ok(g)
}
#[cfg(not(feature = "exact"))]
pub(super) fn closed_if_solid(_: &str, g: Geometry, _: bool) -> Result<Geometry, String> {
    Ok(g)
}

/// MEASURED `bridge.gumball_extrude` (whole polysurface): an open polysurface of
/// `faces` faces extrudes along `dir` as the exact `prism` of the whole shape when open,
/// else as ONE solid -- the per-face exact prisms (`face` recipes, 1-based) folded by a
/// balanced pairwise `UNION` tree, so curved faces stay analytic. A closed solid, or a
/// planar face the direction lies in, is refused by name (pure_core plans both).
fn polysurface_extrusion(
    name: &str,
    a: Value,
    faces: u64,
    dir: P3,
    solid: bool,
) -> Result<Value, String> {
    use narwhal_pure_core::gumball_extrude as gx;
    let len = dot(dir, dir).sqrt();
    let closed = exact_airtight(&a)?;
    let (vec, strategy) = gx::plan_polysurface_extrude(faces as usize, closed, solid, dir, len)
        .map_err(|rc| match rc {
            gx::ERR_CLOSED_SOLID => format!(
                "{name}: extruding a closed solid as a whole polysurface is not supported -- \
                 pick a face to push or pull"
            ),
            _ => format!("{name}: invalid Gumball polysurface extrusion (rc={rc})"),
        })?;
    for k in 0..faces as u32 {
        if let Some(n) = exact_plane_normal(&a, k)? {
            if gx::plan_face_extrude(gx::MODE_EXTRUDE_AXIS, dir, n, len) == Err(gx::ERR_IN_PLANE) {
                return Err(format!(
                    "{name}: whole-polysurface extrusion refused: face {}: extrusion \
                     direction lies in the face plane",
                    k + 1
                ));
            }
        }
    }
    if strategy == gx::STRATEGY_OPEN_POLYSURFACE_OPEN {
        return Ok(json!({"kind": "prism", "a": a, "dir": vec, "both": false, "solid": false}));
    }
    let mut layer: Vec<Value> = (1..=faces)
        .map(|k| {
            json!({"kind": "prism", "a": {"kind": "face", "a": a, "index": k},
                "dir": vec, "both": false, "solid": true})
        })
        .collect();
    while layer.len() > 1 {
        let mut it = layer.into_iter();
        let mut next = Vec::new();
        while let Some(x) = it.next() {
            next.push(match it.next() {
                Some(y) => json!({"kind": "boolean", "op": "UNION", "a": x, "b": y}),
                None => x,
            });
        }
        layer = next;
    }
    Ok(layer.remove(0))
}

/// Whether a recipe's exact shape is airtight (a closed solid).
#[cfg(feature = "exact")]
fn exact_airtight(a: &Value) -> Result<bool, String> {
    let s = crate::exact::Source::Recipe(a.to_string());
    Ok(inspect_brep(&crate::exact::brep_bytes(&s)?)?.airtight == 1)
}
#[cfg(not(feature = "exact"))]
fn exact_airtight(_: &Value) -> Result<bool, String> {
    Err("Gumball polysurface extrusion requires the exact geometry feature".into())
}

/// The plane normal of face `k` (0-based) of a recipe's exact shape (None: curved).
#[cfg(feature = "exact")]
fn exact_plane_normal(a: &Value, k: u32) -> Result<Option<P3>, String> {
    let s = crate::exact::Source::Recipe(a.to_string());
    Ok(crate::exact::face_plane(&s, k)?.map(|f| f[3]))
}
#[cfg(not(feature = "exact"))]
fn exact_plane_normal(_: &Value, _: u32) -> Result<Option<P3>, String> {
    Ok(None)
}

/// The exact recipe a Gumball extrude makes of one-face surface `name` along `dir` (the
/// signed extrusion vector): as ExtrudeSrf, a planar region with one boundary through the
/// `extrusion` recipe (a disc gives {CYLINDER:1, PLANE:2}); anything else -- holes, or a
/// curved face -- as the exact `prism` of the face.
pub(super) fn surface_extrusion(
    doc: &Document,
    name: &str,
    dir: P3,
    solid: bool,
) -> Result<Value, String> {
    let a = recipe_named(doc, name)?;
    if face_normal(&a).is_none() {
        match exact_face_count(&a) {
            Some(1) => {}
            Some(n) if n > 1 => return polysurface_extrusion(name, a, n, dir, solid),
            _ => {
                return Err(format!(
                    "{name}: the Gumball extrudes curves and one-face surfaces only"
                ))
            }
        }
        return Ok(json!({"kind": "prism", "a": a, "dir": dir, "both": false, "solid": solid}));
    }
    let loops = a["loops"].as_array().map_or(0, Vec::len);
    Ok(match a["loops"][0].as_array().filter(|l| l.len() == 1) {
        Some(l) if loops == 1 => json!({"kind": "extrusion", "profile": l[0], "dir": dir,
            "both": false, "solid": solid}),
        _ => json!({"kind": "prism", "a": a, "dir": dir, "both": false, "solid": solid}),
    })
}

#[cfg(test)]
mod patch_tests {
    use crate::app::tests::{four_views, last, typed};
    use crate::app::App;
    use crate::document::{Geometry, NurbsCurve, Object};

    fn seed(a: &mut App, geometry: Geometry) -> String {
        let n = a.scene.doc.objects.len();
        let mut id = [0u8; 16];
        id[0] = 0xA0;
        id[1] = (n + 1) as u8;
        id[15] = 0x5A;
        a.scene.doc.objects.push(Object {
            id,
            color: [255, 0, 0, 255],
            geometry,
        });
        a.scene.doc.objects.last().expect("seeded").id_string()
    }

    fn seg(p: [f64; 3], q: [f64; 3]) -> Geometry {
        Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![p[0], p[1], p[2], 1.0, q[0], q[1], q[2], 1.0],
            rational: false,
        })
    }

    #[test]
    fn patch_from_four_lines_is_one_nurbs_surface() {
        let mut a = four_views();
        let corners = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 4.0, 1.0],
            [0.0, 4.0, 0.0],
        ];
        let names: Vec<String> = (0..4)
            .map(|i| seed(&mut a, seg(corners[i], corners[(i + 1) % 4])))
            .collect();
        // Selection step, then the options step: two Enters create.
        typed(&mut a, &format!("Patch\n{}\n\n\n", names.join("\n")));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 5);
        let Geometry::Brep { faces, .. } = &a.scene.doc.objects[4].geometry else {
            panic!("Patch created a Brep surface");
        };
        assert_eq!(faces.len(), 1);
        // Quad-sided default: explicit cubic 4x4 spans.
        assert_eq!(faces[0].surface.order, [4, 4]);
        assert_eq!(faces[0].surface.count, [7, 7]);
        assert!(!faces[0].surface.rational);
    }

    #[test]
    fn patch_previews_the_solved_surface_before_enter() {
        let mut a = four_views();
        let corners = [
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 4.0, 1.0],
            [0.0, 4.0, 0.0],
        ];
        let names: Vec<String> = (0..4)
            .map(|i| seed(&mut a, seg(corners[i], corners[(i + 1) % 4])))
            .collect();
        // Names accumulate at the selection step; the preview already solves.
        typed(&mut a, &format!("Patch\n{}\n", names.join("\n")));
        let lines = a
            .patch_preview_lines()
            .expect("a live preview for the accumulating selection");
        assert_eq!(lines.len(), 18);
        let max_z = lines
            .iter()
            .flatten()
            .map(|p| p[2])
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            max_z > 0.5,
            "the preview reaches the lifted corner ({max_z})"
        );
    }

    #[test]
    fn patch_matches_the_shared_edge_to_its_neighbour_face() {
        use narwhal_command_core::surface_cmds::PatchSettings;
        use patch_core::spec::Continuity;
        let mut a = four_views();
        // A vertical neighbour face in y=0; the loop's first edge is its
        // bottom edge, the other three run out to y=4 and back.
        let face = seed(
            &mut a,
            Geometry::Brep {
                faces: vec![crate::document::Face {
                    surface: crate::document::NurbsSurface {
                        order: [2, 2],
                        count: [2, 2],
                        knots: [vec![0.0, 0.0, 4.0, 4.0], vec![0.0, 0.0, 4.0, 4.0]],
                        cvs: vec![
                            0.0, 0.0, 0.0, 1.0, 4.0, 0.0, 0.0, 1.0, 0.0, 0.0, 4.0, 1.0, 4.0, 0.0,
                            4.0, 1.0,
                        ],
                        rational: false,
                    },
                    planar: true,
                    outer_loop: Vec::new(),
                    inner_loops: Vec::new(),
                    uv_loops: Vec::new(),
                }],
                edges: Vec::new(),
            },
        );
        let e1 = seed(&mut a, seg([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]));
        let e2 = seed(&mut a, seg([4.0, 0.0, 0.0], [4.0, 4.0, 0.0]));
        let e3 = seed(&mut a, seg([4.0, 4.0, 0.0], [0.0, 4.0, 0.0]));
        let e4 = seed(&mut a, seg([0.0, 4.0, 0.0], [0.0, 0.0, 0.0]));
        let st = PatchSettings {
            continuity_all: 0,
            // Selection order: the face is 0, the shared edge is 1.
            per_edge: [255, 1, 255, 255, 255, 255, 255, 255],
            auto_fit: true,
            quad_sided: true,
            satisfy_tolerances: true,
            tension: 0.5,
            fit_tolerance: 0.001,
            max_spans: 16,
            degree_u: 3,
            degree_v: 3,
            spans_u: 4,
            spans_v: 4,
        };
        let built = App::patch_built(&a.scene.doc, &[face, e1.clone(), e2, e3, e4], &st)
            .expect("the loop patches");
        assert_eq!(built.spec.edges.len(), 4);
        assert_eq!(built.spec.edges[0].name, e1);
        assert_eq!(built.spec.edges[0].continuity, Continuity::G1);
        assert_eq!(built.spec.edges[0].neighbour, Some(0));
        assert!(built.spec.edges[0].natural);
        for e in &built.spec.edges[1..] {
            assert_eq!(e.continuity, Continuity::G0);
            assert_eq!(e.neighbour, None);
        }
        // And the whole spec solves with tangent continuity at that edge.
        let result = patch_core::solver::solve(&built.spec).expect("the spec solves");
        assert!(result.edges[0].pass_g1, "{:?}", result.edges[0]);
    }

    /// A crown: one domed face, a four-edge loop lying on it, and a patch
    /// filling the loop tangent (G1) to the crown along the shared edge.
    #[test]
    fn patch_fills_a_crown_loop_tangent_along_the_shared_edge() {
        use narwhal_command_core::surface_cmds::PatchSettings;
        use patch_core::spec::Continuity;
        let mut a = four_views();
        // Crown: a degree-3 dome over [-5, 5]^2, z = 10 - (x^2 + y^2) / 8.
        let f = |x: f64, y: f64| 10.0 - (x * x + y * y) / 8.0;
        let pos = [-5.0, -5.0 / 3.0, 5.0 / 3.0, 5.0];
        let mut cvs = Vec::new();
        for &y in &pos {
            for &x in &pos {
                cvs.extend([x, y, f(x, y), 1.0]);
            }
        }
        let crown_id = seed(
            &mut a,
            Geometry::Brep {
                faces: vec![crate::document::Face {
                    surface: crate::document::NurbsSurface {
                        order: [4, 4],
                        count: [4, 4],
                        knots: [
                            vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
                            vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
                        ],
                        cvs,
                        rational: false,
                    },
                    planar: false,
                    outer_loop: Vec::new(),
                    inner_loops: Vec::new(),
                    uv_loops: Vec::new(),
                }],
                edges: Vec::new(),
            },
        );
        // The loop: quadratic Bezier edges through points evaluated on the
        // crown surface itself (u, v in [0.32, 0.68]^2).
        let crown = super::doc_surface(&match &a.scene.doc.objects[0].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            _ => panic!("crown face"),
        })
        .expect("crown converts");
        let at = |u: f64, v: f64| {
            let p = crown.eval(u, v);
            [p.x, p.y, p.z]
        };
        let lo = 0.32;
        let hi = 0.68;
        let mid = (lo + hi) / 2.0;
        let corners = [at(lo, lo), at(hi, lo), at(hi, hi), at(lo, hi)];
        let mids = [at(mid, lo), at(hi, mid), at(mid, hi), at(lo, mid)];
        let names = [&crown_id];
        let mut edge_names = Vec::new();
        for i in 0..4 {
            let (p0, p1, m) = (corners[i], corners[(i + 1) % 4], mids[i]);
            let c = [
                2.0 * m[0] - (p0[0] + p1[0]) / 2.0,
                2.0 * m[1] - (p0[1] + p1[1]) / 2.0,
                2.0 * m[2] - (p0[2] + p1[2]) / 2.0,
            ];
            edge_names.push(seed(
                &mut a,
                Geometry::Curve(NurbsCurve {
                    order: 3,
                    knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    cvs: vec![
                        p0[0], p0[1], p0[2], 1.0, c[0], c[1], c[2], 1.0, p1[0], p1[1], p1[2], 1.0,
                    ],
                    rational: false,
                }),
            ));
        }
        let st = PatchSettings {
            continuity_all: 0,
            // Selection order: crown 0, shared edge 1 -> G1 there.
            per_edge: [255, 1, 255, 255, 255, 255, 255, 255],
            auto_fit: true,
            quad_sided: false,
            satisfy_tolerances: true,
            tension: 0.5,
            fit_tolerance: 0.001,
            max_spans: 16,
            degree_u: 3,
            degree_v: 3,
            spans_u: 4,
            spans_v: 4,
        };
        let mut all: Vec<String> = names.iter().map(|s| (*s).to_string()).collect();
        all.extend(edge_names.iter().cloned());
        let built = App::patch_built(&a.scene.doc, &all, &st).expect("the crown loop patches");
        assert_eq!(built.spec.edges.len(), 4);
        assert_eq!(built.spec.edges[0].neighbour, Some(0));
        assert_eq!(built.spec.edges[0].continuity, Continuity::G1);
        for e in &built.spec.edges[1..] {
            assert_eq!(e.continuity, Continuity::G0, "{}", e.name);
        }
        let result = patch_core::solver::solve(&built.spec).expect("the crown spec solves");
        for (i, e) in result.edges.iter().enumerate() {
            assert!(e.pass_g0, "edge {i}: {e:?}");
        }
        // Tangent to the crown along the shared edge (a flipped or missing
        // cross-derivative would read tens of degrees here).
        assert!(
            result.edges[0].g1_max_deg < 2.0,
            "edge 0: {:?}",
            result.edges[0]
        );
        assert!(
            result.metrics.max_deviation < 0.01,
            "max deviation {}",
            result.metrics.max_deviation
        );
    }

    #[test]
    fn patch_two_rails_lift_to_an_interior_point() {
        let mut a = four_views();
        let n1 = seed(&mut a, seg([0.0, 0.0, 0.0], [4.0, 0.0, 0.0]));
        let n2 = seed(&mut a, seg([0.0, 4.0, 0.0], [4.0, 4.0, 0.0]));
        let n3 = seed(&mut a, Geometry::Point([2.0, 2.0, 3.0]));
        typed(&mut a, &format!("Patch\n{n1}\n{n2}\n{n3}\n\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 4);
        let Geometry::Brep { faces, .. } = &a.scene.doc.objects[3].geometry else {
            panic!("Patch created a Brep surface");
        };
        let max_z = faces[0]
            .surface
            .cvs
            .chunks_exact(4)
            .map(|h| h[2] / h[3])
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            max_z > 1.5,
            "the interior point lifts the patch (max z {max_z})"
        );
    }

    #[test]
    fn patch_open_loop_is_refused_by_name() {
        let mut a = four_views();
        let names = [
            seed(&mut a, seg([0.0, 0.0, 0.0], [4.0, 0.0, 0.0])),
            seed(&mut a, seg([4.0, 0.0, 0.0], [4.0, 4.0, 0.0])),
            seed(&mut a, seg([4.0, 4.0, 0.0], [8.0, 4.0, 0.0])),
        ];
        typed(&mut a, &format!("Patch\n{}\n\n\n", names.join("\n")));
        assert!(
            last(&a).contains("Patch: boundary loop is open"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 3, "nothing was created");
    }
}
