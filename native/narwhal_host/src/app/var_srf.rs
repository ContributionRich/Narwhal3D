// SPDX-License-Identifier: GPL-3.0-or-later
//! VariableFilletSrf (#1716), VariableChamferSrf (#1717) and VariableOffsetSrf (#1718):
//! the variable-size relatives of FilletSrf / ChamferSrf / OffsetSrf, run through the
//! `srf_fillet` surface-pick flow on an exact worker, ONE Undo record per run.
//!
//! * VariableFilletSrf: two surfaces of any kind (picked on the side to keep), then
//!   `Radii=r1,r2[,...]` -- the radius handles, evenly spaced along the one edge where the
//!   surfaces meet, the first at the end nearer the first pick. Built exactly by OCCT's
//!   evolving rolling-ball fillet (`BRepFilletAPI_MakeFillet::SetRadius` radius law, see
//!   `exact::surface_fillet_variable`), never facets. `TrimAndJoin=Yes` trims both
//!   surfaces and joins them with the fillet into ONE polysurface, `Trim` trims only, `No`
//!   adds the fillet alone. `RailType=RollingBall` only.
//! * VariableChamferSrf: two planar surfaces bounded by straight edges, then
//!   `Distances=d1,d2` -- the distance from the edge where they meet, measured in each
//!   surface at right angles to that edge, `d1` at the end nearer the first pick and `d2`
//!   at the other. The chamfer is the exact RULED (bilinear, degree 1x1) surface between
//!   the two straight rails. `TrimAndJoin=Trim` trims both surfaces at the rails, `No`
//!   keeps them. `RailType=DistanceFromEdge` only.
//! * VariableOffsetSrf: one planar surface with four straight edges (a convex
//!   quadrilateral), then `Distances=d1,d2,d3,d4` at its corners in boundary order, along
//!   the normal of that boundary's winding. The result is ONE exact bilinear NURBS surface
//!   through the offset corners; each corner's offset is measured on the built surface
//!   and reported against `Tolerance`.
//!
//! OURS (flagged) limits, refused by name and nothing changed: AddHandle / AddPoint
//! (handles at picked points) are not implemented yet -- the handles are evenly spaced
//! (fillet) or at the ends (chamfer) or at the corners (offset, Corners=Yes only);
//! VariableFilletSrf over more than one shared edge, and with Extend; RailType=
//! DistanceFromEdge for the fillet and RollingBall for the chamfer; TrimAndJoin=Yes
//! (joining) for the chamfer; a chamfer whose surfaces are of unequal length along the
//! edge, or not convex, with Trim; a non-convex quadrilateral for the offset (its
//! bilinear surface would fold over itself -- a self-intersecting result).
use super::srf_fillet::{convex, polyline_face, span, Face};
use crate::document::Geometry;
use crate::tess::P3;
use serde_json::{json, Value};

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    mul(a, 1.0 / norm(a))
}
fn g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}
fn list(v: &[f64]) -> String {
    v.iter().map(|x| g(*x)).collect::<Vec<_>>().join(",")
}

/// The three commands this module runs.
pub(super) const NAMES: [&str; 3] = [
    "VariableFilletSrf",
    "VariableChamferSrf",
    "VariableOffsetSrf",
];

pub(super) fn is_var(what: &str) -> bool {
    NAMES.contains(&what)
}

/// TrimAndJoin: keep the inputs, trim them, or trim and join into one polysurface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TrimJoin {
    No,
    Trim,
    Yes,
}

impl TrimJoin {
    fn word(self) -> &'static str {
        match self {
            TrimJoin::No => "No",
            TrimJoin::Trim => "Trim",
            TrimJoin::Yes => "Yes",
        }
    }
}

/// Sticky options between runs. OURS: Radii 1,2; Distances 1,2; TrimAndJoin=Yes (fillet)
/// and Trim (chamfer); corner offsets 1,1,1,1; Tolerance the document's.
#[derive(Clone, Debug)]
pub(super) struct Sticky {
    pub radii: Vec<f64>,
    pub fillet_tj: TrimJoin,
    pub distances: [f64; 2],
    pub chamfer_tj: TrimJoin,
    pub offsets: [f64; 4],
    pub tolerance: f64,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            radii: vec![1.0, 2.0],
            fillet_tj: TrimJoin::Yes,
            distances: [1.0, 2.0],
            chamfer_tj: TrimJoin::Trim,
            offsets: [1.0; 4],
            tolerance: crate::commands::DOCUMENT_TOLERANCE,
        }
    }
}

/// How many surfaces the command picks.
pub(super) fn picks_needed(what: &str) -> usize {
    if what == "VariableOffsetSrf" {
        1
    } else {
        2
    }
}

/// One option word at the surface prompt; `Err` = the message to show (nothing changes).
pub(super) fn option(what: &str, word: &str, s: &mut Sticky) -> Result<(), String> {
    let (key, val) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => match word.split_once(char::is_whitespace) {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (word, None),
        },
    };
    let k = key.to_ascii_lowercase();
    let numbers = |v: Option<&str>| -> Option<Vec<f64>> {
        v?.split(',')
            .map(|x| x.trim().parse::<f64>().ok().filter(|x| x.is_finite()))
            .collect()
    };
    let not_yet = || Err(format!("{what}: {word}: not implemented yet"));
    let tj = |v: Option<&str>, allow_yes: bool| -> Result<TrimJoin, String> {
        match v.map(str::to_ascii_lowercase).as_deref() {
            Some("yes" | "y") if allow_yes => Ok(TrimJoin::Yes),
            Some("yes" | "y") => Err(format!(
                "{what}: TrimAndJoin=Yes (joining) is not implemented yet -- \
                 TrimAndJoin=Trim trims both surfaces"
            )),
            Some("trim") => Ok(TrimJoin::Trim),
            Some("no" | "n") => Ok(TrimJoin::No),
            _ => Err(format!("{what}: TrimAndJoin: type Yes, Trim or No")),
        }
    };
    match (what, k.as_str()) {
        ("VariableFilletSrf", "radii" | "radius") => {
            let v = numbers(val).filter(|v| !v.is_empty() && v.len() <= 64);
            let v = v.ok_or(format!(
                "{what}: Radii must be numbers along the edge (r1,r2,...)"
            ))?;
            if v.iter().any(|r| *r <= 0.0) {
                return Err(format!(
                    "{what}: every radius must be positive (a negative or zero radius is \
                     refused)"
                ));
            }
            s.radii = if v.len() == 1 { vec![v[0], v[0]] } else { v };
        }
        ("VariableFilletSrf", "trimandjoin") => s.fillet_tj = tj(val, true)?,
        ("VariableFilletSrf", "railtype") => match val.map(str::to_ascii_lowercase).as_deref() {
            Some("rollingball") => {}
            _ => return not_yet(),
        },
        ("VariableChamferSrf", "distances" | "distance") => {
            let v = numbers(val).ok_or(format!(
                "{what}: Distances must be one or two numbers (d1,d2)"
            ))?;
            let d = match v.as_slice() {
                [d] => [*d, *d],
                [d1, d2] => [*d1, *d2],
                _ => {
                    return Err(format!(
                        "{what}: Distances must be one or two numbers (d1,d2)"
                    ))
                }
            };
            if d.iter().any(|x| *x <= 0.0) {
                return Err(format!(
                    "{what}: every distance must be positive (a zero or negative distance is \
                     refused)"
                ));
            }
            s.distances = d;
        }
        ("VariableChamferSrf", "trimandjoin") => s.chamfer_tj = tj(val, false)?,
        ("VariableChamferSrf", "railtype") => match val.map(str::to_ascii_lowercase).as_deref() {
            Some("distancefromedge") => {}
            _ => return not_yet(),
        },
        ("VariableOffsetSrf", "distances" | "distance") => {
            let v = numbers(val).ok_or(format!(
                "{what}: Distances must be four numbers, one per corner (d1,d2,d3,d4)"
            ))?;
            s.offsets = match v.as_slice() {
                [d] => [*d; 4],
                [a, b, c, d] => [*a, *b, *c, *d],
                _ => {
                    return Err(format!(
                        "{what}: Distances must be four numbers, one per corner (d1,d2,d3,d4)"
                    ))
                }
            };
        }
        ("VariableOffsetSrf", "tolerance") => {
            s.tolerance = val
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|t| t.is_finite() && *t > 0.0)
                .ok_or(format!("{what}: Tolerance must be a positive number"))?;
        }
        ("VariableOffsetSrf", "corners") => match val.map(str::to_ascii_lowercase).as_deref() {
            Some("yes" | "y") => {}
            _ => return not_yet(),
        },
        _ => return not_yet(),
    }
    Ok(())
}

/// The surface prompt.
pub(super) fn prompt(what: &str, picks: usize, s: &Sticky) -> String {
    match what {
        "VariableFilletSrf" => format!(
            "Select {} surface to fillet on the side to keep ( Radii={}  RailType=RollingBall  \
             TrimAndJoin={} ):",
            if picks == 0 { "first" } else { "second" },
            list(&s.radii),
            s.fillet_tj.word()
        ),
        "VariableChamferSrf" => format!(
            "Select {} surface to chamfer on the side to keep ( Distances={}  \
             RailType=DistanceFromEdge  TrimAndJoin={} ):",
            if picks == 0 { "first" } else { "second" },
            list(&s.distances),
            s.chamfer_tj.word()
        ),
        _ => format!(
            "Select surface to offset ( Distances={}  Corners=Yes  Tolerance={} ):",
            list(&s.offsets),
            g(s.tolerance)
        ),
    }
}

/// A degree 1x1 NURBS face through four corners (`p00`, `p10`, `p11`, `p01` around it),
/// as a `brep_data` recipe: the exact ruled surface between `p00-p01` and `p10-p11`.
fn bilinear(p00: P3, p10: P3, p11: P3, p01: P3) -> Value {
    let edge = |a: P3, b: P3| {
        json!({"degree": 1, "poles": [a, b], "weights": [1.0, 1.0],
            "knots": [0.0, 1.0], "periodic": false})
    };
    json!({"kind": "brep_data", "data": {
        "edges": [edge(p00, p10), edge(p10, p11), edge(p01, p11), edge(p00, p01)],
        "faces": [{
            "surface": {"degree_u": 1, "degree_v": 1,
                "poles": [[p00, p01], [p10, p11]],
                "weights": [[1.0, 1.0], [1.0, 1.0]],
                "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]},
            "reversed": false,
            "loops": [{"outer": true,
                "trims": [[0, false], [1, false], [2, true], [3, true]]}]}]}})
}

/// `pts` clipped to `dot(x - o, m) >= 0` (Sutherland-Hodgman; exact for a convex `pts`).
fn clip(pts: &[P3], o: P3, m: P3) -> Vec<P3> {
    let side = |p: P3| dot(sub(p, o), m);
    let mut out: Vec<P3> = Vec::new();
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let (sa, sb) = (side(a), side(b));
        if sa >= 0.0 {
            out.push(a);
        }
        if (sa < 0.0 && sb > 0.0) || (sa > 0.0 && sb < 0.0) {
            out.push(add(a, mul(sub(b, a), sa / (sa - sb))));
        }
    }
    out.dedup_by(|a, b| norm(sub(*a, *b)) <= 1e-12);
    if out.len() > 1 && norm(sub(out[0], out[out.len() - 1])) <= 1e-12 {
        out.pop();
    }
    out
}

/// The variable chamfer: the bevel face and, with `trim`, both inputs trimmed at the rails.
#[derive(Debug)]
pub(super) struct Chamfer {
    pub face: Value,
    pub trimmed: Option<[Value; 2]>,
    /// The rail ends: on the first surface (start, end), then on the second.
    #[cfg_attr(not(test), allow(dead_code))]
    pub rails: [[P3; 2]; 2],
}

/// The variable chamfer between planar `a` (picked at `pa`) and `b` (picked at `pb`),
/// `dist[0]` at the end of their edge nearer `pa`; refusals by name.
pub(super) fn chamfer(
    what: &str,
    a: &Face,
    pa: P3,
    b: &Face,
    pb: P3,
    dist: [f64; 2],
    trim: bool,
) -> Result<Chamfer, String> {
    let fail = |m: &str| Err(format!("{what}: {m}. Nothing was changed."));
    let dc = cross(a.n, b.n);
    if norm(dc) <= 1e-9 {
        return fail("the surfaces are parallel, so they make no corner");
    }
    let d = unit(dc);
    let (h1, h2) = (dot(a.n, a.pts[0]), dot(b.n, b.pts[0]));
    let c12 = dot(a.n, b.n);
    let den = 1.0 - c12 * c12;
    let l0 = add(
        mul(a.n, (h1 - h2 * c12) / den),
        mul(b.n, (h2 - h1 * c12) / den),
    );
    let side = |f: &Face, p: P3| -> Option<P3> {
        let a = unit(cross(d, f.n));
        let s = dot(sub(p, l0), a);
        (s.abs() > 1e-9 * f.size()).then(|| if s < 0.0 { mul(a, -1.0) } else { a })
    };
    let (Some(a1), Some(a2)) = (side(a, pa), side(b, pb)) else {
        return fail("pick each surface away from where the surfaces meet");
    };
    let theta = dot(a1, a2).clamp(-1.0, 1.0).acos();
    if theta <= 1e-9 || std::f64::consts::PI - theta <= 1e-9 {
        return fail("the surfaces are tangent, so they make no corner");
    }
    let w = |e: String| format!("{what}: {e}. Nothing was changed.");
    let (Some(sa), Some(sb)) = (span(a, l0, d).map_err(w)?, span(b, l0, d).map_err(w)?) else {
        return fail("the surfaces do not meet along an edge");
    };
    let (lo, hi) = (sa.0.max(sb.0), sa.1.min(sb.1));
    let size = a.size().max(b.size());
    if hi - lo <= 1e-9 * size {
        return fail("the surfaces do not overlap along the corner");
    }
    let at = |t: f64| add(l0, mul(d, t));
    // The first distance at the end nearer the first pick.
    let (dlo, dhi) = if norm(sub(pa, at(lo))) <= norm(sub(pa, at(hi))) {
        (dist[0], dist[1])
    } else {
        (dist[1], dist[0])
    };
    let ra = [add(at(lo), mul(a1, dlo)), add(at(hi), mul(a1, dhi))];
    let rb = [add(at(lo), mul(a2, dlo)), add(at(hi), mul(a2, dhi))];
    if !(a.contains(ra[0]) && a.contains(ra[1]) && b.contains(rb[0]) && b.contains(rb[1])) {
        return Err(format!(
            "{what}: the distances {} are too large -- the corner is narrower than that. \
             Nothing was changed.",
            list(&dist)
        ));
    }
    let face = bilinear(ra[0], rb[0], rb[1], ra[1]);
    let trimmed = if trim {
        let tol = 1e-9 * size;
        if (sa.0 - sb.0).abs() > tol || (sa.1 - sb.1).abs() > tol {
            return fail(
                "trimming surfaces of unequal length along the corner is not implemented \
                 yet for a variable chamfer (use TrimAndJoin=No)",
            );
        }
        if !(convex(a) && convex(b)) {
            return fail(
                "trimming a non-convex surface is not implemented yet for a variable chamfer \
                 (use TrimAndJoin=No)",
            );
        }
        let keep = |f: &Face, r: [P3; 2], toward: P3| {
            let mut m = cross(f.n, unit(sub(r[1], r[0])));
            if dot(m, toward) < 0.0 {
                m = mul(m, -1.0);
            }
            clip(&f.pts, r[0], m)
        };
        let (ka, kb) = (keep(a, ra, a1), keep(b, rb, a2));
        if ka.len() < 3 || kb.len() < 3 {
            return fail("the chamfer leaves nothing of a surface to keep");
        }
        Some([polyline_face(ka), polyline_face(kb)])
    } else {
        None
    };
    Ok(Chamfer {
        face,
        trimmed,
        rails: [ra, rb],
    })
}

/// The four corners of `f` (collinear boundary points dropped), or a named refusal.
fn quad(what: &str, f: &Face) -> Result<[P3; 4], String> {
    let n = f.pts.len();
    let tol = 1e-9 * f.size();
    let pts: Vec<P3> = (0..n)
        .filter(|&i| {
            let (p, q, r) = (f.pts[(i + n - 1) % n], f.pts[i], f.pts[(i + 1) % n]);
            norm(cross(sub(q, p), sub(r, q))) > tol * norm(sub(r, p)).max(tol)
        })
        .map(|i| f.pts[i])
        .collect();
    let [p0, p1, p2, p3] = pts.as_slice() else {
        return Err(format!(
            "{what}: only a planar surface with four corners is implemented yet (this one \
             has {}). Nothing was changed.",
            pts.len()
        ));
    };
    let q = [*p0, *p1, *p2, *p3];
    // Every turn the same way about the normal: else the bilinear surface folds over.
    let turns: Vec<f64> = (0..4)
        .map(|i| {
            dot(
                cross(
                    sub(q[(i + 1) % 4], q[i]),
                    sub(q[(i + 2) % 4], q[(i + 1) % 4]),
                ),
                f.n,
            )
        })
        .collect();
    if !(turns.iter().all(|t| *t > 0.0) || turns.iter().all(|t| *t < 0.0)) {
        return Err(format!(
            "{what}: the result would be self-intersecting (the surface is not convex, so \
             the offset would fold over itself). Nothing was changed."
        ));
    }
    Ok(q)
}

/// The variable offset of planar `f`: ONE bilinear face through its corners moved along
/// its normal by `dist` (corner order), and the offset corners.
pub(super) fn offset(what: &str, f: &Face, dist: [f64; 4]) -> Result<(Value, [P3; 4]), String> {
    let q = quad(what, f)?;
    let o: [P3; 4] = std::array::from_fn(|i| add(q[i], mul(f.n, dist[i])));
    Ok((bilinear(o[0], o[1], o[2], o[3]), o))
}

/// Without the geometry kernel (no `exact` feature) nothing may declare or call it: the
/// default build must link with no geometry_core set up (#1859).
#[cfg(not(feature = "exact"))]
pub(super) fn vertices(_bytes: &[u8]) -> Result<Vec<P3>, String> {
    Err(
        "this build has no geometry kernel (geometry_core), so the exact shape's vertices \
         cannot be read"
            .to_string(),
    )
}

/// The vertices of the exact shape `bytes` (each edge's two ends, deduplicated).
#[cfg(feature = "exact")]
pub(super) fn vertices(bytes: &[u8]) -> Result<Vec<P3>, String> {
    extern "C" {
        fn narwhal_geometry_core_edge_ends_v1(
            input: *const u8,
            input_length: usize,
            index: u64,
            output: *mut f64,
            count: *mut u64,
        ) -> i64;
    }
    let mut out: Vec<P3> = Vec::new();
    for index in 1u64.. {
        let mut e = [0f64; 6];
        let mut count = 0u64;
        let st = unsafe {
            narwhal_geometry_core_edge_ends_v1(
                bytes.as_ptr(),
                bytes.len(),
                index,
                e.as_mut_ptr(),
                &mut count,
            )
        };
        if st == -1 && count < index {
            break;
        }
        if st < 0 {
            return Err(format!(
                "the exact shape's edge {index} could not be read ({st})"
            ));
        }
        for p in [[e[0], e[1], e[2]], [e[3], e[4], e[5]]] {
            if !out.iter().any(|q| norm(sub(*q, p)) <= 1e-9) {
                out.push(p);
            }
        }
    }
    Ok(out)
}

/// VariableChamferSrf's exact build.
pub(super) fn built_chamfer(
    faces: [(String, Face, P3); 2],
    s: Sticky,
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    let what = "VariableChamferSrf";
    let [(na, fa, pa), (nb, fb, pb)] = faces;
    let trim = s.chamfer_tj == TrimJoin::Trim;
    let c = chamfer(what, &fa, pa, &fb, pb, s.distances, trim)?;
    let mut made = Vec::new();
    let mut remove = Vec::new();
    if let Some([ta, tb]) = c.trimmed {
        made.push(super::exact_solid(what, ta)?);
        made.push(super::exact_solid(what, tb)?);
        remove = vec![na, nb];
    }
    made.push(super::exact_solid(what, c.face)?);
    Ok(super::boolean_bg::Built {
        made,
        remove,
        color,
        extra: None,
        suffix: Some(format!(
            "{what}: 1 chamfer surface created (distances {}){}",
            list(&s.distances),
            if trim { ", both surfaces trimmed" } else { "" }
        )),
    })
}

/// VariableOffsetSrf's exact build: the offsets are measured on the built surface.
pub(super) fn built_offset(
    face: Face,
    s: Sticky,
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    let what = "VariableOffsetSrf";
    let (recipe, corners) = offset(what, &face, s.offsets)?;
    let made = super::exact_solid(what, recipe)?;
    let Geometry::Solid(src) = &made else {
        return Err(format!(
            "{what}: the offset is not a surface. Nothing was changed."
        ));
    };
    let bytes = crate::exact::brep_bytes(src).map_err(|e| format!("{what}: {e}"))?;
    let got = vertices(&bytes).map_err(|e| format!("{what}: {e}. Nothing was changed."))?;
    let base = face.pts[0];
    let mut worst = 0f64;
    for (c, d) in corners.iter().zip(s.offsets) {
        let v = got
            .iter()
            .min_by(|p, q| norm(sub(**p, *c)).total_cmp(&norm(sub(**q, *c))))
            .copied()
            .ok_or(format!(
                "{what}: the offset has no corners. Nothing was changed."
            ))?;
        let off = dot(sub(v, base), face.n);
        worst = worst.max((off - d).abs()).max(norm(sub(v, *c)));
    }
    if worst > s.tolerance {
        return Err(format!(
            "{what}: the offset misses a corner distance by {} (Tolerance {}). Nothing was \
             changed.",
            g(worst),
            g(s.tolerance)
        ));
    }
    Ok(super::boolean_bg::Built {
        made: vec![made],
        remove: Vec::new(),
        color,
        extra: None,
        suffix: Some(format!(
            "{what}: 1 surface created; corner offsets {} (largest deviation {} within \
             Tolerance {})",
            list(&s.offsets),
            g(worst),
            g(s.tolerance)
        )),
    })
}

/// VariableFilletSrf's exact build in OCCT.
pub(super) fn built_fillet(
    inputs: [(String, crate::exact::Source, P3); 2],
    s: Sticky,
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    let fail = |e: String| format!("{e}. Nothing was changed.");
    let [(na, sa, pa), (nb, sb, pb)] = inputs;
    let a = crate::exact::brep_bytes(&sa).map_err(fail)?;
    let b = crate::exact::brep_bytes(&sb).map_err(fail)?;
    let (trim, join) = match s.fillet_tj {
        TrimJoin::No => (false, false),
        TrimJoin::Trim => (true, false),
        TrimJoin::Yes => (false, true),
    };
    let parts = crate::exact::surface_fillet_variable(&a, &b, [pa, pb], &s.radii, trim, join)
        .map_err(fail)?;
    let made: Vec<Geometry> = parts
        .into_iter()
        .map(|p| Geometry::Solid(crate::exact::Source::Master(p)))
        .collect();
    let what = "VariableFilletSrf";
    let r = list(&s.radii);
    let suffix = match s.fillet_tj {
        TrimJoin::Yes => format!(
            "{what}: 1 fillet surface (radii {r}) created and joined with both surfaces into \
             1 polysurface"
        ),
        TrimJoin::Trim => {
            format!("{what}: 1 fillet surface (radii {r}) created, both surfaces trimmed")
        }
        TrimJoin::No => format!("{what}: 1 fillet surface (radii {r}) created"),
    };
    Ok(super::boolean_bg::Built {
        made,
        remove: if trim || join {
            vec![na, nb]
        } else {
            Vec::new()
        },
        color,
        extra: None,
        suffix: Some(suffix),
    })
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    fn face(pts: &[P3]) -> Face {
        let mut p = pts.to_vec();
        p.push(pts[0]);
        let a = json!({"kind": "planar_face", "loops": [[{"ctype": "polyline", "points": p}]]});
        super::super::srf_fillet::face_of("T", "t", &a).unwrap()
    }
    fn floor() -> Face {
        face(&[[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]])
    }
    fn wall() -> Face {
        face(&[[0., 0., 0.], [0., 10., 0.], [0., 10., 10.], [0., 0., 10.]])
    }

    /// Perpendicular planes, distances 1 to 2: the rails sit 1 from the edge at the end
    /// nearer the first pick and 2 at the other, on both surfaces.
    #[test]
    fn chamfer_rails_follow_the_distances() {
        let c = chamfer(
            "C",
            &floor(),
            [5., 1., 0.],
            &wall(),
            [0., 1., 5.],
            [1., 2.],
            true,
        )
        .unwrap();
        let [ra, rb] = c.rails;
        let close = |p: P3, q: P3| norm(sub(p, q)) < 1e-12;
        assert!(
            close(ra[0], [1., 0., 0.]) && close(ra[1], [2., 10., 0.]),
            "{ra:?}"
        );
        assert!(
            close(rb[0], [0., 0., 1.]) && close(rb[1], [0., 10., 2.]),
            "{rb:?}"
        );
        // Picked near y = 10, the first distance goes there.
        let c = chamfer(
            "C",
            &floor(),
            [5., 9., 0.],
            &wall(),
            [0., 9., 5.],
            [1., 2.],
            false,
        )
        .unwrap();
        assert!(close(c.rails[0][0], [2., 0., 0.]) && close(c.rails[0][1], [1., 10., 0.]));
        assert!(c.trimmed.is_none());
    }

    #[test]
    fn chamfer_refusals_and_options() {
        let e = chamfer(
            "C",
            &floor(),
            [5., 1., 0.],
            &wall(),
            [0., 1., 5.],
            [1., 20.],
            false,
        )
        .unwrap_err();
        assert!(e.contains("too large"), "{e}");
        let mut s = Sticky::default();
        let e = option("VariableChamferSrf", "Distances=0,2", &mut s).unwrap_err();
        assert!(e.contains("zero"), "{e}");
        assert_eq!(s.distances, [1., 2.]);
        option("VariableChamferSrf", "Distances=1.5,3", &mut s).unwrap();
        assert_eq!(s.distances, [1.5, 3.]);
        assert!(option("VariableChamferSrf", "AddHandle", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert!(option("VariableChamferSrf", "TrimAndJoin=Yes", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        option("VariableChamferSrf", "TrimAndJoin=No", &mut s).unwrap();
        assert_eq!(s.chamfer_tj, TrimJoin::No);
        let e = option("VariableFilletSrf", "Radii=1,-3", &mut s).unwrap_err();
        assert!(e.contains("negative"), "{e}");
        option("VariableFilletSrf", "Radii=1,3", &mut s).unwrap();
        assert_eq!(s.radii, vec![1., 3.]);
        assert!(option("VariableFilletSrf", "RailType=DistanceFromEdge", &mut s).is_err());
        assert!(option("VariableOffsetSrf", "AddPoint", &mut s).is_err());
        assert!(option("VariableOffsetSrf", "Corners=No", &mut s).is_err());
        option("VariableOffsetSrf", "Distances=1,1,2,2", &mut s).unwrap();
        assert_eq!(s.offsets, [1., 1., 2., 2.]);
    }

    #[test]
    fn offset_corners_and_the_fold_refusal() {
        let (_, o) = offset("O", &floor(), [1., 1., 2., 2.]).unwrap();
        let z: Vec<f64> = o.iter().map(|p| p[2]).collect();
        assert_eq!(z, vec![1., 1., 2., 2.]);
        // A dart (non-convex) quadrilateral folds over itself.
        let dart = face(&[[0., 0., 0.], [10., 4., 0.], [0., 8., 0.], [3., 4., 0.]]);
        let e = offset("O", &dart, [1., 1., 2., 2.]).unwrap_err();
        assert!(e.contains("self-intersecting"), "{e}");
        let pent = face(&[
            [0., 0., 0.],
            [10., 0., 0.],
            [12., 5., 0.],
            [10., 10., 0.],
            [0., 10., 0.],
        ]);
        assert!(offset("O", &pent, [1.; 4])
            .unwrap_err()
            .contains("four corners"));
        // A collinear boundary point is not a corner.
        let five = face(&[
            [0., 0., 0.],
            [5., 0., 0.],
            [10., 0., 0.],
            [10., 10., 0.],
            [0., 10., 0.],
        ]);
        assert!(offset("O", &five, [1.; 4]).is_ok());
    }
}

#[cfg(all(test, feature = "exact"))]
mod app_tests {
    use super::super::tests::{app, solid, typed};
    use super::*;
    use crate::app::App;

    const FLOOR: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[10,0,0],[10,10,0],[0,10,0],[0,0,0]]}]]}"#;
    const WALL: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,10,0],[0,10,10],[0,0,10],[0,0,0]]}]]}"#;

    fn setup() -> App {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, FLOOR);
        solid(&mut a, WALL);
        a
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn said(a: &App, start: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(start))
    }
    fn bytes(g: &Geometry) -> Vec<u8> {
        let Geometry::Solid(s) = g else { panic!() };
        crate::exact::brep_bytes(s).unwrap()
    }
    fn kinds(g: &Geometry) -> [u64; 11] {
        crate::exact::inspect_brep(&bytes(g)).unwrap().kinds
    }

    /// Perpendicular planes, Radii=1,3 picked near y = 0: the trimmed floor's contact edge
    /// is 1 from the corner at y = 0 and 3 at y = 10 (measured vertices of the exact
    /// result), and the fillet's cross-section radius in the middle is 2; the fillet is
    /// exact NURBS, never planar strips; ONE Undo record. Join gives one polysurface.
    #[test]
    fn variable_fillet_radius_follows_the_handles() {
        let mut a = setup();
        let n = undos(&a);
        typed(
            &mut a,
            "VariableFilletSrf\nRadii=1,3\nTrimAndJoin=Trim\n5,1,0\n0,1,5\n",
        );
        assert!(
            said(
                &a,
                "VariableFilletSrf: 1 fillet surface (radii 1,3) created, both surfaces trimmed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3);
        let floor = vertices(&bytes(&objs[0].geometry)).unwrap();
        let has = |p: P3| floor.iter().any(|q| norm(sub(*q, p)) < 1e-6);
        assert!(has([1., 0., 0.]) && has([3., 10., 0.]), "{floor:?}");
        let wall = vertices(&bytes(&objs[1].geometry)).unwrap();
        let has = |p: P3| wall.iter().any(|q| norm(sub(*q, p)) < 1e-6);
        assert!(has([0., 0., 1.]) && has([0., 10., 3.]), "{wall:?}");
        let fillet = &objs[2].geometry;
        let k = kinds(fillet);
        assert_eq!(k[0], 0, "no PLANE faces in the fillet: {k:?}");
        assert!(k.iter().sum::<u64>() >= 1);
        // The middle (y = 5): the trimmed floor's contact edge is 2 from the corner -- a
        // point 0.02 short of it lies off the trimmed floor, one 0.02 past it on it.
        let fb = bytes(&objs[0].geometry);
        let gap = |x: f64| {
            let p = [x, 5.0, 0.0];
            let f = crate::exact::nearest_face_frame(&fb, p).unwrap().unwrap();
            norm(sub(f[0], p))
        };
        assert!(
            gap(1.98) > 1e-3 && gap(2.02) < 1e-9,
            "{} {}",
            gap(1.98),
            gap(2.02)
        );

        let mut a = setup();
        let n = undos(&a);
        typed(
            &mut a,
            "VariableFilletSrf\nRadii=1,3\nTrimAndJoin=Yes\n5,1,0\n0,1,5\n",
        );
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.scene.doc.objects.len(), 1, "one polysurface");
        let k = kinds(&a.scene.doc.objects[0].geometry);
        assert_eq!(k[0], 2, "both planes in the polysurface: {k:?}");
    }

    #[test]
    fn variable_fillet_negative_radius_is_refused() {
        let mut a = setup();
        let n = undos(&a);
        typed(&mut a, "VariableFilletSrf\nRadii=1,-3\n");
        assert!(
            said(&a, "VariableFilletSrf: every radius must be positive"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(undos(&a), n);
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Distances 1 to 2: one exact ruled face; its corners sit 1 from the edge at y = 0
    /// and 2 at y = 10 on both surfaces; the inputs are trimmed there; ONE Undo record.
    #[test]
    fn variable_chamfer_distances_at_both_ends() {
        let mut a = setup();
        let n = undos(&a);
        typed(&mut a, "VariableChamferSrf\nDistances=1,2\n5,1,0\n0,1,5\n");
        assert!(
            said(&a, "VariableChamferSrf: 1 chamfer surface created (distances 1,2), both surfaces trimmed"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3);
        let v = vertices(&bytes(&objs[2].geometry)).unwrap();
        for p in [[1., 0., 0.], [0., 0., 1.], [2., 10., 0.], [0., 10., 2.]] {
            assert!(v.iter().any(|q| norm(sub(*q, p)) < 1e-9), "{p:?} in {v:?}");
        }
        assert_eq!(v.len(), 4);
        let floor = vertices(&bytes(&objs[0].geometry)).unwrap();
        assert!(
            floor.iter().any(|q| norm(sub(*q, [2., 10., 0.])) < 1e-9),
            "{floor:?}"
        );
        assert_eq!(
            kinds(&objs[0].geometry)[0],
            1,
            "the trimmed floor is a PLANE"
        );
        // Middle distance 1.5 (the rails are straight).
        let Geometry::Solid(s) = &objs[2].geometry else {
            panic!()
        };
        let fr = crate::exact::nearest_face_frame(&bytes(&objs[2].geometry), [1.5, 5.0, 0.0])
            .unwrap()
            .unwrap();
        assert!(norm(sub(fr[0], [1.5, 5.0, 0.0])) < 1e-9, "{:?}", fr[0]);
        let _ = s;
    }

    #[test]
    fn variable_chamfer_zero_distance_is_refused() {
        let mut a = setup();
        let n = undos(&a);
        typed(&mut a, "VariableChamferSrf\nDistances=0,2\n");
        assert!(
            said(&a, "VariableChamferSrf: every distance must be positive"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(undos(&a), n);
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Corners 1,1,2,2: ONE NURBS surface whose corners are measured 1,1,2,2 above the
    /// plane; the input stays; ONE Undo record.
    #[test]
    fn variable_offset_corners_are_measured() {
        let mut a = setup();
        let n = undos(&a);
        typed(&mut a, "VariableOffsetSrf\nDistances=1,1,2,2\n5,5,0\n");
        assert!(
            said(
                &a,
                "VariableOffsetSrf: 1 surface created; corner offsets 1,1,2,2 (largest deviation 0"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3);
        let k = kinds(&objs[2].geometry);
        assert_eq!(k.iter().sum::<u64>(), 1, "one face: {k:?}");
        let v = vertices(&bytes(&objs[2].geometry)).unwrap();
        for p in [[0., 0., 1.], [10., 0., 1.], [10., 10., 2.], [0., 10., 2.]] {
            assert!(v.iter().any(|q| norm(sub(*q, p)) < 1e-9), "{p:?} in {v:?}");
        }
    }
}

#[cfg(all(test, not(feature = "exact")))]
mod no_kernel_tests {
    #[test]
    fn vertices_without_the_kernel_names_it() {
        let e = super::vertices(b"x").unwrap_err();
        assert!(e.contains("geometry_core"), "{e}");
    }
}
