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
//! After the picks comes the handle step (`var_handles`, B38.36): the handles start
//! evenly spaced (fillet), at the ends (chamfer) or at the corners (offset) and can be
//! picked, dragged, typed, added, copied, moved and removed before Enter builds exactly;
//! a fillet handle's place along the edge reaches OCCT (geometry_core `FILLET_AT`), a
//! chamfer's rails run straight between handles (OURS). A fillet of curved surfaces skips
//! the handle step (its edge is OCCT's to find) and builds at once, evenly spaced (OURS).
//!
//! B40 (MEASURED help variablefilletsrf.htm / variablechamfersrf.htm / variableoffsetsrf
//! .htm): the value options are `Radius` and `ChamferDistance` (`Radii=` / `Distances=`
//! stay accepted, OURS); "Type IP for InfinitePlane options" -- refused by name;
//! VariableOffsetSrf's `Tolerance`, `AddHandle` ("by picking locations on the surface"),
//! `SideTangency` (refused by name) and `Solid` ("Makes a closed solid from the input and
//! offset surfaces by adding the side surfaces"). Solid is exact: the planar input, the
//! offset NURBS and four side faces ruled between their straight and offset edges, sewn
//! and checked airtight by OCCT (else refused). With handles inside the surface the
//! offset is ONE tensor B-spline (degree <= 3) through every handle exactly
//! ([`Field`], OURS: grid interpolation, see there); each handle's offset is measured on
//! the built surface against `Tolerance`.
//!
//! OURS (flagged) limits, refused by name and nothing changed: VariableFilletSrf over more than one shared edge, and with Extend; RailType=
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
    /// VariableOffsetSrf Solid (OURS default No).
    pub solid: bool,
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
            solid: false,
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
        // MEASURED "Type IP for InfinitePlane options".
        ("VariableFilletSrf" | "VariableChamferSrf", "ip" | "infiniteplane") => {
            return Err(format!("{what}: InfinitePlane is not implemented yet"))
        }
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
        ("VariableChamferSrf", "chamferdistance" | "distances" | "distance") => {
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
        ("VariableOffsetSrf", "solid") => s.solid = yes_no(what, "Solid", val, s.solid)?,
        ("VariableOffsetSrf", "sidetangency") => {
            return Err(format!("{what}: SideTangency is not implemented yet"))
        }
        ("VariableOffsetSrf", "corners") => match val.map(str::to_ascii_lowercase).as_deref() {
            Some("yes" | "y") => {}
            _ => return not_yet(),
        },
        _ => return not_yet(),
    }
    Ok(())
}

/// A Yes/No option value; no value toggles.
pub(super) fn yes_no(what: &str, name: &str, v: Option<&str>, now: bool) -> Result<bool, String> {
    match v.map(str::to_ascii_lowercase).as_deref() {
        None => Ok(!now),
        Some("yes" | "y") => Ok(true),
        Some("no" | "n") => Ok(false),
        Some(o) => Err(format!("{what}: {name}={o}: type Yes or No")),
    }
}

/// The surface prompt.
pub(super) fn prompt(what: &str, picks: usize, s: &Sticky) -> String {
    match what {
        "VariableFilletSrf" => format!(
            "Select {} surface to fillet on the side to keep ( Radius={}  RailType=RollingBall  \
             TrimAndJoin={} ):",
            if picks == 0 { "first" } else { "second" },
            list(&s.radii),
            s.fillet_tj.word()
        ),
        "VariableChamferSrf" => format!(
            "Select {} surface to chamfer on the side to keep ( ChamferDistance={}  \
             RailType=DistanceFromEdge  TrimAndJoin={} ):",
            if picks == 0 { "first" } else { "second" },
            list(&s.distances),
            s.chamfer_tj.word()
        ),
        _ => format!(
            "Select surface to offset ( Distances={}  Corners=Yes  Tolerance={}  Solid={} ):",
            list(&s.offsets),
            g(s.tolerance),
            if s.solid { "Yes" } else { "No" }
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
    /// The rails, from the end nearer the first pick: on the first surface, then the second.
    #[cfg_attr(not(test), allow(dead_code))]
    pub rails: [Vec<P3>; 2],
}

/// Where two planar surfaces meet: the edge from the end nearer the first pick (`start`)
/// to `end`, and the unit directions into each surface at right angles to it.
#[derive(Clone, Copy, Debug)]
pub(super) struct EdgeFrame {
    pub start: P3,
    pub end: P3,
    pub a: P3,
    pub b: P3,
    /// Both surfaces span the edge alike (their own edge ends coincide).
    pub equal: bool,
}

impl EdgeFrame {
    pub fn at(&self, t: f64) -> P3 {
        add(self.start, mul(sub(self.end, self.start), t))
    }
    /// The angle between the two surfaces at the edge (radians, 0..pi).
    pub fn theta(&self) -> f64 {
        dot(self.a, self.b).clamp(-1.0, 1.0).acos()
    }
}

/// The edge where planar `a` (picked at `pa`) and `b` (picked at `pb`) meet; refusals by name.
pub(super) fn edge_frame(
    what: &str,
    a: &Face,
    pa: P3,
    b: &Face,
    pb: P3,
) -> Result<EdgeFrame, String> {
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
    let tol = 1e-9 * size;
    let equal = (sa.0 - sb.0).abs() <= tol && (sa.1 - sb.1).abs() <= tol;
    // The first handle at the end nearer the first pick.
    let (start, end) = if norm(sub(pa, at(lo))) <= norm(sub(pa, at(hi))) {
        (at(lo), at(hi))
    } else {
        (at(hi), at(lo))
    };
    Ok(EdgeFrame {
        start,
        end,
        a: a1,
        b: a2,
        equal,
    })
}

/// The variable chamfer between planar `a` (picked at `pa`) and `b` (picked at `pb`),
/// `dist[0]` at the end of their edge nearer `pa`; refusals by name.
#[cfg(test)]
pub(super) fn chamfer(
    what: &str,
    a: &Face,
    pa: P3,
    b: &Face,
    pb: P3,
    dist: [f64; 2],
    trim: bool,
) -> Result<Chamfer, String> {
    chamfer_at(what, a, pa, b, pb, &[(0.0, dist[0]), (1.0, dist[1])], trim)
}

/// The variable chamfer with distance handles `(t, d)` along the edge (`t` 0 at the end
/// nearer `pa`, 1 at the other, increasing, the first 0 and the last 1). OURS: the distance
/// runs linearly between handles, so each rail is a polyline through the handles and the
/// chamfer is ONE exact ruled (degree 1x1) NURBS surface with a knot at each handle.
pub(super) fn chamfer_at(
    what: &str,
    a: &Face,
    pa: P3,
    b: &Face,
    pb: P3,
    handles: &[(f64, f64)],
    trim: bool,
) -> Result<Chamfer, String> {
    let fail = |m: &str| Err(format!("{what}: {m}. Nothing was changed."));
    let e = edge_frame(what, a, pa, b, pb)?;
    let ra: Vec<P3> = handles
        .iter()
        .map(|(t, d)| add(e.at(*t), mul(e.a, *d)))
        .collect();
    let rb: Vec<P3> = handles
        .iter()
        .map(|(t, d)| add(e.at(*t), mul(e.b, *d)))
        .collect();
    if !(ra.iter().all(|p| a.contains(*p)) && rb.iter().all(|p| b.contains(*p))) {
        let d: Vec<f64> = handles.iter().map(|h| h.1).collect();
        return Err(format!(
            "{what}: the distances {} are too large -- the corner is narrower than that. \
             Nothing was changed.",
            list(&d)
        ));
    }
    let ts: Vec<f64> = handles.iter().map(|h| h.0).collect();
    let face = ruled(&ra, &rb, &ts);
    let trimmed = if trim {
        if !e.equal {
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
        let keep = |f: &Face, r: &[P3], toward: P3| {
            let (r0, rn) = (r[0], r[r.len() - 1]);
            let mut m = cross(f.n, unit(sub(rn, r0)));
            if dot(m, toward) < 0.0 {
                m = mul(m, -1.0);
            }
            let mut out = clip(&f.pts, r0, m);
            // The chord r0-rn bounds the clipped piece: run the rail through the handles
            // between them instead.
            let mid = &r[1..r.len() - 1];
            if !mid.is_empty() {
                let near = |p: P3, q: P3| norm(sub(p, q)) <= 1e-9 * f.size();
                let n = out.len();
                for i in 0..n {
                    let (p, q) = (out[i], out[(i + 1) % n]);
                    let ins: Vec<P3> = if near(p, r0) && near(q, rn) {
                        mid.to_vec()
                    } else if near(p, rn) && near(q, r0) {
                        mid.iter().rev().copied().collect()
                    } else {
                        continue;
                    };
                    let at = i + 1;
                    out.splice(at..at, ins);
                    break;
                }
            }
            out
        };
        let (ka, kb) = (keep(a, &ra, e.a), keep(b, &rb, e.b));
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

/// A degree 1x1 NURBS face ruled between the polylines `ra` and `rb` (equal length, the
/// v knots `ts`), as a `brep_data` recipe.
fn ruled(ra: &[P3], rb: &[P3], ts: &[f64]) -> Value {
    if ra.len() == 2 {
        return bilinear(ra[0], rb[0], rb[1], ra[1]);
    }
    let n = ra.len();
    let edge = |p: Vec<P3>, k: Vec<f64>| {
        json!({"degree": 1, "weights": vec![1.0; p.len()], "poles": p,
            "knots": k, "periodic": false})
    };
    json!({"kind": "brep_data", "data": {
        "edges": [edge(vec![ra[0], rb[0]], vec![0.0, 1.0]),
                  edge(rb.to_vec(), ts.to_vec()),
                  edge(vec![ra[n - 1], rb[n - 1]], vec![0.0, 1.0]),
                  edge(ra.to_vec(), ts.to_vec())],
        "faces": [{
            "surface": {"degree_u": 1, "degree_v": 1,
                "poles": [ra, rb],
                "weights": [vec![1.0; n], vec![1.0; n]],
                "knots_u": [0.0, 1.0], "knots_v": ts},
            "reversed": false,
            "loops": [{"outer": true,
                "trims": [[0, false], [1, false], [2, true], [3, true]]}]}]}})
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
    offset_shape(what, q, f.n, dist, &[], false).map(|(v, o, _)| (v, o))
}

/// The point `(u, v)` of the bilinear map of the corners `q` (`q[0]` at (0,0), `q[1]`
/// (1,0), `q[2]` (1,1), `q[3]` (0,1)).
pub(super) fn bilerp(q: &[P3; 4], uv: [f64; 2]) -> P3 {
    let [u, v] = uv;
    let a = add(mul(q[0], (1.0 - u) * (1.0 - v)), mul(q[1], u * (1.0 - v)));
    add(a, add(mul(q[2], u * v), mul(q[3], (1.0 - u) * v)))
}

/// `(u, v)` of `p` (projected on the plane of the planar convex quadrilateral `q`, normal
/// `n`) under [`bilerp`] (Newton; None when it does not converge).
pub(super) fn uv_of(q: &[P3; 4], n: P3, p: P3) -> Option<[f64; 2]> {
    let p = sub(p, mul(n, dot(sub(p, q[0]), n) / dot(n, n)));
    let (mut u, mut v) = (0.5, 0.5);
    let size = norm(sub(q[2], q[0])).max(norm(sub(q[3], q[1])));
    for _ in 0..50 {
        let r = sub(bilerp(q, [u, v]), p);
        let du = add(mul(sub(q[1], q[0]), 1.0 - v), mul(sub(q[2], q[3]), v));
        let dv = add(mul(sub(q[3], q[0]), 1.0 - u), mul(sub(q[2], q[1]), u));
        // Least squares on the plane: [du dv]^T [du dv] x = [du dv]^T r.
        let (a, b, c) = (dot(du, du), dot(du, dv), dot(dv, dv));
        let (e, f) = (dot(du, r), dot(dv, r));
        let det = a * c - b * b;
        if det.abs() <= 1e-300 {
            return None;
        }
        let (su, sv) = ((c * e - b * f) / det, (a * f - b * e) / det);
        u -= su;
        v -= sv;
        if norm(sub(bilerp(q, [u, v]), p)) <= 1e-13 * size.max(1.0) {
            return Some([u, v]);
        }
    }
    None
}

/// The offset distance over the surface: ONE tensor-product B-spline (degree <= 3 each
/// way) that passes EXACTLY through every corner and added handle. OURS (flagged): the
/// grid is every handle's u and v; the grid nodes that are no handle take the bilinear
/// blend of the corner values, and the grid is interpolated (knots by averaging, Piegl &
/// Tiller 9.8) -- so with no added handle the field is the bilinear one exactly.
#[derive(Clone, Debug)]
pub(super) struct Field {
    pub pu: usize,
    pub pv: usize,
    /// Full clamped knot vectors.
    pub ku: Vec<f64>,
    pub kv: Vec<f64>,
    /// Coefficients `c[i][j]`.
    pub c: Vec<Vec<f64>>,
}

fn avg_knots(t: &[f64], p: usize) -> Vec<f64> {
    let n = t.len();
    let mut k = vec![t[0]; p + 1];
    for j in 1..n - p {
        k.push(t[j..j + p].iter().sum::<f64>() / p as f64);
    }
    k.extend(std::iter::repeat_n(t[n - 1], p + 1));
    k
}

/// Every B-spline basis function of degree `p` on the full knot vector `k` at `t`.
pub(super) fn basis(k: &[f64], p: usize, t: f64) -> Vec<f64> {
    let m = k.len() - 1;
    let n = m - p;
    let mut b: Vec<f64> = (0..m)
        .map(|i| f64::from(k[i] <= t && t < k[i + 1]))
        .collect();
    if t >= k[m] {
        b.iter_mut().for_each(|x| *x = 0.0);
        b[n - 1] = 1.0;
    }
    for d in 1..=p {
        for i in 0..m - d {
            let l = if k[i + d] > k[i] {
                (t - k[i]) / (k[i + d] - k[i]) * b[i]
            } else {
                0.0
            };
            let r = if k[i + d + 1] > k[i + 1] {
                (k[i + d + 1] - t) / (k[i + d + 1] - k[i + 1]) * b[i + 1]
            } else {
                0.0
            };
            b[i] = l + r;
        }
    }
    b.truncate(n);
    b
}

/// `a x = y` by Gaussian elimination with partial pivoting.
fn solve(mut a: Vec<Vec<f64>>, mut y: Vec<f64>) -> Option<Vec<f64>> {
    let n = y.len();
    for c in 0..n {
        let piv = (c..n).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[piv][c].abs() <= 1e-14 {
            return None;
        }
        a.swap(c, piv);
        y.swap(c, piv);
        for r in c + 1..n {
            let f = a[r][c] / a[c][c];
            let (above, below) = a.split_at_mut(r);
            for (x, p) in below[0][c..n].iter_mut().zip(&above[c][c..n]) {
                *x -= f * p;
            }
            y[r] -= f * y[c];
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let s: f64 = (r + 1..n).map(|k| a[r][k] * x[k]).sum();
        x[r] = (y[r] - s) / a[r][r];
    }
    Some(x)
}

fn greville(k: &[f64], p: usize, i: usize) -> f64 {
    if p == 0 {
        return k[i];
    }
    k[i + 1..=i + p].iter().sum::<f64>() / p as f64
}

impl Field {
    /// `corners`: the offsets at `q[0..4]`; `inner`: `((u, v), offset)` of each added handle.
    pub fn new(corners: [f64; 4], inner: &[([f64; 2], f64)]) -> Option<Field> {
        let blend = |u: f64, v: f64| {
            corners[0] * (1.0 - u) * (1.0 - v)
                + corners[1] * u * (1.0 - v)
                + corners[2] * u * v
                + corners[3] * (1.0 - u) * v
        };
        let grid = |k: usize| {
            let mut g: Vec<f64> = [0.0, 1.0]
                .into_iter()
                .chain(inner.iter().map(|h| h.0[k]))
                .collect();
            g.sort_by(f64::total_cmp);
            g.dedup_by(|a, b| (*a - *b).abs() <= 1e-9);
            g
        };
        let (gu, gv) = (grid(0), grid(1));
        let same = |a: f64, b: f64| (a - b).abs() <= 1e-9;
        let vals: Vec<Vec<f64>> = gu
            .iter()
            .map(|&u| {
                gv.iter()
                    .map(|&v| {
                        inner
                            .iter()
                            .find(|h| same(h.0[0], u) && same(h.0[1], v))
                            .map_or(blend(u, v), |h| h.1)
                    })
                    .collect()
            })
            .collect();
        let (pu, pv) = ((gu.len() - 1).min(3), (gv.len() - 1).min(3));
        let (ku, kv) = (avg_knots(&gu, pu), avg_knots(&gv, pv));
        let mat = |g: &[f64], k: &[f64], p: usize| -> Vec<Vec<f64>> {
            g.iter().map(|&t| basis(k, p, t)).collect()
        };
        let (mu, mv) = (mat(&gu, &ku, pu), mat(&gv, &kv, pv));
        // Along u for every grid v, then along v for every u coefficient.
        let mut r = vec![vec![0.0; gv.len()]; gu.len()];
        for j in 0..gv.len() {
            let col = solve(mu.clone(), vals.iter().map(|row| row[j]).collect())?;
            for i in 0..gu.len() {
                r[i][j] = col[i];
            }
        }
        let c = r
            .into_iter()
            .map(|row| solve(mv.clone(), row))
            .collect::<Option<Vec<_>>>()?;
        Some(Field { pu, pv, ku, kv, c })
    }

    pub fn at(&self, uv: [f64; 2]) -> f64 {
        let (bu, bv) = (
            basis(&self.ku, self.pu, uv[0]),
            basis(&self.kv, self.pv, uv[1]),
        );
        let mut s = 0.0;
        for (i, a) in bu.iter().enumerate() {
            for (j, b) in bv.iter().enumerate() {
                s += a * b * self.c[i][j];
            }
        }
        s
    }
}

/// A non-rational curve edge in rhino3dm's flat knots.
fn curve_json(poles: Vec<P3>, full: &[f64], degree: usize) -> Value {
    json!({"degree": degree, "weights": vec![1.0; poles.len()], "poles": poles,
        "knots": full[1..full.len() - 1].to_vec(), "periodic": false})
}

/// A non-rational surface face whose outer loop is `trims` (edge index, reversed).
fn face_json(
    poles: Vec<Vec<P3>>,
    (pu, ku): (usize, &[f64]),
    (pv, kv): (usize, &[f64]),
    trims: [(usize, bool); 4],
) -> Value {
    let w: Vec<Vec<f64>> = poles.iter().map(|r| vec![1.0; r.len()]).collect();
    json!({
        "surface": {"degree_u": pu, "degree_v": pv, "poles": poles, "weights": w,
            "knots_u": ku[1..ku.len() - 1].to_vec(), "knots_v": kv[1..kv.len() - 1].to_vec()},
        "reversed": false,
        "loops": [{"outer": true, "trims": trims.map(|(e, r)| json!([e, r]))}]})
}

/// VariableOffsetSrf's exact shape over the convex planar quadrilateral `q` (normal `n`):
/// the offset surface `bilerp(q, uv) + n * Field(uv)` as ONE B-spline face -- exact, the
/// bilinear part lies in the spline space, so its poles are `bilerp` at the Greville
/// points -- or, `solid`, with the input face and four ruled side faces sewn closed.
/// Returns the recipe, the offset corners and each added handle's offset point.
pub(super) fn offset_shape(
    what: &str,
    q: [P3; 4],
    n: P3,
    dist: [f64; 4],
    inner: &[([f64; 2], f64)],
    solid: bool,
) -> Result<(Value, [P3; 4], Vec<P3>), String> {
    let f = Field::new(dist, inner).ok_or(format!(
        "{what}: the handles give no surface through all of them (two are too close). \
         Nothing was changed."
    ))?;
    let (nu, nv) = (f.c.len(), f.c[0].len());
    let gu: Vec<f64> = (0..nu).map(|i| greville(&f.ku, f.pu, i)).collect();
    let gv: Vec<f64> = (0..nv).map(|j| greville(&f.kv, f.pv, j)).collect();
    let base = |i: usize, j: usize| bilerp(&q, [gu[i], gv[j]]);
    let top: Vec<Vec<P3>> = (0..nu)
        .map(|i| {
            (0..nv)
                .map(|j| add(base(i, j), mul(n, f.c[i][j])))
                .collect()
        })
        .collect();
    let corners: [P3; 4] = std::array::from_fn(|i| add(q[i], mul(n, dist[i])));
    let points: Vec<P3> = inner
        .iter()
        .map(|(uv, d)| add(bilerp(&q, *uv), mul(n, *d)))
        .collect();
    let (ku, kv) = (&f.ku[..], &f.kv[..]);
    let row = |j: usize| (0..nu).map(|i| top[i][j]).collect::<Vec<P3>>();
    let col = |i: usize| top[i].clone();
    let mut edges = vec![
        curve_json(row(0), ku, f.pu),
        curve_json(col(nu - 1), kv, f.pv),
        curve_json(row(nv - 1), ku, f.pu),
        curve_json(col(0), kv, f.pv),
    ];
    let lin = [0.0, 0.0, 1.0, 1.0];
    let mut faces = vec![face_json(
        top.clone(),
        (f.pu, ku),
        (f.pv, kv),
        [(0, false), (1, false), (2, true), (3, true)],
    )];
    if solid {
        let all = f.c.iter().flatten().chain(dist.iter());
        let (lo, hi) = all.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| {
            (l.min(*x), h.max(*x))
        });
        if !(lo > 0.0 || hi < 0.0) {
            return Err(format!(
                "{what}: Solid needs the offset on one side of the surface everywhere (it \
                 touches or crosses it, so the solid would be self-intersecting). Nothing \
                 was changed."
            ));
        }
        // 4..8 the input's edges, 8..12 the corner stems.
        edges.push(curve_json(vec![q[0], q[1]], &lin, 1));
        edges.push(curve_json(vec![q[1], q[2]], &lin, 1));
        edges.push(curve_json(vec![q[3], q[2]], &lin, 1));
        edges.push(curve_json(vec![q[0], q[3]], &lin, 1));
        for k in 0..4 {
            edges.push(curve_json(vec![q[k], corners[k]], &lin, 1));
        }
        faces.push(face_json(
            vec![vec![q[0], q[3]], vec![q[1], q[2]]],
            (1, &lin),
            (1, &lin),
            [(4, false), (5, false), (6, true), (7, true)],
        ));
        // Each side ruled between the input's straight edge (in the same spline space)
        // and the offset's edge above it.
        let side = |bot: Vec<P3>, up: Vec<P3>| -> Vec<Vec<P3>> {
            bot.into_iter().zip(up).map(|(a, b)| vec![a, b]).collect()
        };
        let b_row = |v: f64| (0..nu).map(|i| bilerp(&q, [gu[i], v])).collect::<Vec<P3>>();
        let b_col = |u: f64| (0..nv).map(|j| bilerp(&q, [u, gv[j]])).collect::<Vec<P3>>();
        faces.push(face_json(
            side(b_row(0.0), row(0)),
            (f.pu, ku),
            (1, &lin),
            [(4, false), (9, false), (0, true), (8, true)],
        ));
        faces.push(face_json(
            side(b_col(1.0), col(nu - 1)),
            (f.pv, kv),
            (1, &lin),
            [(5, false), (10, false), (1, true), (9, true)],
        ));
        faces.push(face_json(
            side(b_row(1.0), row(nv - 1)),
            (f.pu, ku),
            (1, &lin),
            [(6, false), (10, false), (2, true), (11, true)],
        ));
        faces.push(face_json(
            side(b_col(0.0), col(0)),
            (f.pv, kv),
            (1, &lin),
            [(7, false), (11, false), (3, true), (8, true)],
        ));
    }
    let recipe = json!({"kind": "brep_data", "data": {"edges": edges, "faces": faces}});
    Ok((recipe, corners, points))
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
/// `handles`: the distance handles `(t, d)` (see [`chamfer_at`]); None: `s.distances`.
pub(super) fn built_chamfer(
    faces: [(String, Face, P3); 2],
    s: Sticky,
    handles: Option<Vec<(f64, f64)>>,
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    let what = "VariableChamferSrf";
    let [(na, fa, pa), (nb, fb, pb)] = faces;
    let trim = s.chamfer_tj == TrimJoin::Trim;
    let handles = handles.unwrap_or_else(|| vec![(0.0, s.distances[0]), (1.0, s.distances[1])]);
    let c = chamfer_at(what, &fa, pa, &fb, pb, &handles, trim)?;
    let shown: Vec<f64> = handles.iter().map(|h| h.1).collect();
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
            list(&shown),
            if trim { ", both surfaces trimmed" } else { "" }
        )),
    })
}

/// VariableOffsetSrf's exact build: the offsets are measured on the built surface (the
/// corners as its vertices, each added handle as its nearest point on the shape).
/// `inner`: the added handles `((u, v), offset)`, already flipped like `s.offsets`.
pub(super) fn built_offset(
    face: Face,
    s: Sticky,
    inner: Vec<([f64; 2], f64)>,
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    let what = "VariableOffsetSrf";
    let q = quad(what, &face)?;
    let (recipe, corners, points) = offset_shape(what, q, face.n, s.offsets, &inner, s.solid)?;
    let made = super::exact_solid(what, recipe)?;
    let Geometry::Solid(src) = &made else {
        return Err(format!(
            "{what}: the offset is not a surface. Nothing was changed."
        ));
    };
    let bytes = crate::exact::brep_bytes(src).map_err(|e| format!("{what}: {e}"))?;
    if s.solid {
        let ins = crate::exact::inspect_brep(&bytes).map_err(|e| format!("{what}: {e}"))?;
        if ins.airtight != 1 {
            return Err(format!(
                "{what}: Solid: the sewn faces are not an airtight solid. Nothing was changed."
            ));
        }
    }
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
    for p in &points {
        let f = crate::exact::nearest_face_frame(&bytes, *p)
            .map_err(|e| format!("{what}: {e}. Nothing was changed."))?
            .ok_or(format!(
                "{what}: a handle's offset could not be measured. Nothing was changed."
            ))?;
        worst = worst.max(norm(sub(f[0], *p)));
    }
    if worst > s.tolerance {
        return Err(format!(
            "{what}: the offset misses a handle's distance by {} (Tolerance {}). Nothing was \
             changed.",
            g(worst),
            g(s.tolerance)
        ));
    }
    let extra = if inner.is_empty() {
        String::new()
    } else {
        format!(
            " and {} added handle{} {}",
            inner.len(),
            if inner.len() == 1 { "" } else { "s" },
            list(&inner.iter().map(|h| h.1).collect::<Vec<_>>())
        )
    };
    Ok(super::boolean_bg::Built {
        made: vec![made],
        remove: Vec::new(),
        color,
        extra: None,
        suffix: Some(format!(
            "{what}: 1 {} created; corner offsets {}{extra} (largest deviation {} within \
             Tolerance {})",
            if s.solid { "closed solid" } else { "surface" },
            list(&s.offsets),
            g(worst),
            g(s.tolerance)
        )),
    })
}

/// VariableFilletSrf's exact build in OCCT.
/// `at`: each radius's place along the edge (the handles); None: evenly spaced.
pub(super) fn built_fillet(
    inputs: [(String, crate::exact::Source, P3); 2],
    s: Sticky,
    at: Option<Vec<f64>>,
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
    let parts = crate::exact::surface_fillet_variable(
        &a,
        &b,
        [pa, pb],
        &s.radii,
        at.as_deref(),
        trim,
        join,
    )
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
        // Picked near y = 10, the first distance goes there (the rails run from the end
        // nearer the first pick).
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
        assert!(close(c.rails[0][0], [1., 10., 0.]) && close(c.rails[0][1], [2., 0., 0.]));
        assert!(c.trimmed.is_none());
        // A handle added in the middle: the rail bends there (OURS: linear between).
        let c2 = chamfer_at(
            "C",
            &floor(),
            [5., 1., 0.],
            &wall(),
            [0., 1., 5.],
            &[(0., 1.), (0.5, 3.), (1., 1.)],
            true,
        )
        .unwrap();
        assert!(close(c2.rails[0][1], [3., 5., 0.]) && close(c2.rails[1][1], [0., 5., 3.]));
        let kept = c2.trimmed.as_ref().unwrap()[0]["loops"][0][0]["points"].clone();
        let kept: Vec<P3> = serde_json::from_value(kept).unwrap();
        assert!(kept.iter().any(|p| close(*p, [3., 5., 0.])), "{kept:?}");
        assert_eq!(
            c2.face["data"]["faces"][0]["surface"]["knots_v"],
            json!([0., 0.5, 1.])
        );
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

    /// B40: the measured option names, the old ones still accepted; InfinitePlane and
    /// SideTangency refused by name; Solid sticky.
    #[test]
    fn measured_option_names() {
        let mut s = Sticky::default();
        option("VariableChamferSrf", "ChamferDistance=1,3", &mut s).unwrap();
        assert_eq!(s.distances, [1., 3.]);
        option("VariableChamferSrf", "Distances=2,3", &mut s).unwrap();
        assert_eq!(s.distances, [2., 3.]);
        option("VariableFilletSrf", "Radius=4", &mut s).unwrap();
        assert_eq!(s.radii, vec![4., 4.]);
        assert!(prompt("VariableFilletSrf", 0, &s).contains("( Radius=4,4  "));
        assert!(prompt("VariableChamferSrf", 0, &s).contains("( ChamferDistance=2,3  "));
        for w in ["IP", "InfinitePlane"] {
            for c in ["VariableFilletSrf", "VariableChamferSrf"] {
                let e = option(c, w, &mut s).unwrap_err();
                assert!(e.contains("InfinitePlane is not implemented yet"), "{e}");
            }
        }
        let e = option("VariableOffsetSrf", "SideTangency", &mut s).unwrap_err();
        assert!(e.contains("SideTangency is not implemented yet"), "{e}");
        option("VariableOffsetSrf", "Solid=Yes", &mut s).unwrap();
        assert!(s.solid);
        assert!(prompt("VariableOffsetSrf", 0, &s).contains("Solid=Yes"));
        option("VariableOffsetSrf", "Tolerance=0.01", &mut s).unwrap();
        assert_eq!(s.tolerance, 0.01);
    }

    /// The offset field passes EXACTLY through every corner and added handle, is the
    /// bilinear blend with none, and the offset surface's poles reproduce
    /// `bilerp + n * field` (evaluated from the recipe's own poles and knots).
    #[test]
    fn offset_field_and_surface_through_every_handle() {
        let c = [1., 1., 2., 2.];
        let f = Field::new(c, &[]).unwrap();
        assert_eq!((f.pu, f.pv), (1, 1));
        let blend = |_u: f64, v: f64| 1. + v;
        assert!((f.at([0.3, 0.7]) - blend(0.3, 0.7)).abs() < 1e-14);
        let inner = [([0.5, 0.25], 4.0), ([0.2, 0.8], -1.0), ([0.7, 0.6], 2.5)];
        let f = Field::new(c, &inner).unwrap();
        assert_eq!((f.pu, f.pv), (3, 3));
        for (uv, d) in inner {
            assert!((f.at(uv) - d).abs() < 1e-12, "{uv:?} {}", f.at(uv));
        }
        for (uv, d) in [
            ([0., 0.], 1.),
            ([1., 0.], 1.),
            ([1., 1.], 2.),
            ([0., 1.], 2.),
        ] {
            assert!((f.at(uv) - d).abs() < 1e-12, "{uv:?} {}", f.at(uv));
        }
        let q = [[0., 0., 0.], [10., 0., 0.], [12., 9., 0.], [-1., 8., 0.]];
        let (r, corners, pts) = offset_shape("O", q, [0., 0., 1.], c, &inner, false).unwrap();
        let sf = &r["data"]["faces"][0]["surface"];
        let full = |k: &Value, p: usize| {
            let mut v: Vec<f64> = serde_json::from_value(k.clone()).unwrap();
            v.insert(0, v[0]);
            v.push(v[v.len() - 1]);
            assert_eq!(p, 3);
            v
        };
        let (ku, kv) = (full(&sf["knots_u"], 3), full(&sf["knots_v"], 3));
        let poles: Vec<Vec<P3>> = serde_json::from_value(sf["poles"].clone()).unwrap();
        let eval = |uv: [f64; 2]| {
            let (bu, bv) = (basis(&ku, 3, uv[0]), basis(&kv, 3, uv[1]));
            let mut s = [0.; 3];
            for (i, a) in bu.iter().enumerate() {
                for (j, b) in bv.iter().enumerate() {
                    s = add(s, mul(poles[i][j], a * b));
                }
            }
            s
        };
        for (k, (uv, _)) in inner.iter().enumerate() {
            assert!(
                norm(sub(eval(*uv), pts[k])) < 1e-11,
                "{:?} {:?}",
                eval(*uv),
                pts[k]
            );
        }
        for uv in [[0.1, 0.9], [0.33, 0.44], [0.9, 0.05]] {
            let want = add(bilerp(&q, uv), [0., 0., f.at(uv)]);
            assert!(norm(sub(eval(uv), want)) < 1e-11, "{uv:?}");
        }
        assert!(norm(sub(eval([1., 1.]), corners[2])) < 1e-12);
        // Solid: refused where the offset crosses the surface (self-intersecting).
        let e = offset_shape("O", q, [0., 0., 1.], c, &inner, true).unwrap_err();
        assert!(e.contains("self-intersecting"), "{e}");
        let (r, _, _) = offset_shape("O", q, [0., 0., 1.], c, &[], true).unwrap();
        assert_eq!(r["data"]["faces"].as_array().unwrap().len(), 6);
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
            "VariableFilletSrf\nRadii=1,3\nTrimAndJoin=Trim\n5,1,0\n0,1,5\n\n",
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
            "VariableFilletSrf\nRadii=1,3\nTrimAndJoin=Yes\n5,1,0\n0,1,5\n\n",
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
        typed(
            &mut a,
            "VariableChamferSrf\nDistances=1,2\n5,1,0\n0,1,5\n\n",
        );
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
        typed(&mut a, "VariableOffsetSrf\nDistances=1,1,2,2\n5,5,0\n\n");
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

    /// B38.36: after the picks the handles appear and nothing is built until Enter.
    /// AddHandle a quarter along the edge, its value grip picked and typed 3: the exact
    /// OCCT fillet takes radius 3 THERE (geometry_core FILLET_AT) -- the trimmed floor's
    /// contact edge is 3 from the corner at y = 2.5 and 1 at both ends.
    #[test]
    fn variable_fillet_added_handle_sets_the_radius_where_it_is() {
        let mut a = setup();
        let n = undos(&a);
        typed(
            &mut a,
            "VariableFilletSrf\nRadii=1,1\nTrimAndJoin=Trim\n5,1,0\n0,1,5\n",
        );
        assert!(
            a.prompt()
                .starts_with("Select handle to edit. Press Enter when done"),
            "{}",
            a.prompt()
        );
        assert_eq!(a.scene.doc.objects.len(), 2, "nothing built before Enter");
        assert_eq!(undos(&a), n);
        typed(&mut a, "AddHandle\n0,2.5,0\n");
        assert!(a.prompt().contains("RemoveHandle"), "{}", a.prompt());
        // The new handle's value grip: where the ball touches the floor, 1 from the edge.
        typed(&mut a, "1,2.5,0\n");
        assert!(a.prompt().starts_with("New radius <1>"), "{}", a.prompt());
        typed(&mut a, "3\n\n");
        assert!(
            said(
                &a,
                "VariableFilletSrf: 1 fillet surface (radii 1,3,1) created, both surfaces trimmed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let fb = bytes(&a.scene.doc.objects[0].geometry);
        let gap = |x: f64, y: f64| {
            let p = [x, y, 0.0];
            let f = crate::exact::nearest_face_frame(&fb, p).unwrap().unwrap();
            norm(sub(f[0], p))
        };
        assert!(
            gap(2.97, 2.5) > 1e-3 && gap(3.03, 2.5) < 1e-9,
            "{} {}",
            gap(2.97, 2.5),
            gap(3.03, 2.5)
        );
        let floor = vertices(&fb).unwrap();
        let has = |p: P3| floor.iter().any(|q| norm(sub(*q, p)) < 1e-6);
        assert!(has([1., 0., 0.]) && has([1., 10., 0.]), "{floor:?}");
        let k = kinds(&a.scene.doc.objects[2].geometry);
        assert_eq!(k[0], 0, "no PLANE faces in the fillet: {k:?}");
    }

    /// Dragging a chamfer handle's grip: the press picks it, the preview follows the
    /// cursor (display only, the document untouched), the release sets it; Enter builds
    /// the exact chamfer through the dragged distance.
    #[test]
    fn variable_chamfer_handle_drags_with_a_live_preview() {
        let mut a = setup();
        a.scene.active = 0;
        typed(
            &mut a,
            "VariableChamferSrf\nDistances=1,1\nTrimAndJoin=No\n5,1,0\n0,1,5\n",
        );
        let cam = a.scene.views[a.scene.active].camera;
        let (x0, y0) = crate::snap::project(&cam, [1., 0., 0.]).unwrap();
        a.cursor(x0, y0);
        a.sync();
        let grip_shown = |a: &App, p: P3, active: bool| {
            let (x, y) = crate::snap::project(&cam, p).unwrap();
            a.hud.marks.points.iter().any(|(s, _, st)| {
                (s.0 - x).abs() < 1.0
                    && (s.1 - y).abs() < 1.0
                    && (*st == narwhal_pure_core::pointdisplay::Style::ActivePoint as u32) == active
            })
        };
        assert!(
            grip_shown(&a, [1., 0., 0.], false),
            "{:?}",
            a.hud.marks.points
        );
        a.press_with(x0, y0, false, false);
        assert!(a.prompt().starts_with("New distance <1>"), "{}", a.prompt());
        let (x1, y1) = crate::snap::project(&cam, [2., 0., 0.]).unwrap();
        a.cursor(x1, y1);
        a.sync();
        assert!(
            grip_shown(&a, [2., 0., 0.], true),
            "the dragged grip follows"
        );
        let rung = crate::snap::project(&cam, [0., 0., 2.]).unwrap();
        assert!(
            a.hud.marks.preview.iter().any(|s| s
                .iter()
                .any(|q| (q.0 - rung.0).abs() < 1.0 && (q.1 - rung.1).abs() < 1.0)),
            "the preview rung reaches the wall at the dragged distance"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        a.release(x1, y1);
        assert!(
            a.prompt().starts_with("Select handle to edit"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\n");
        assert!(
            said(
                &a,
                "VariableChamferSrf: 1 chamfer surface created (distances 2,1)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let v = vertices(&bytes(&a.scene.doc.objects[2].geometry)).unwrap();
        for p in [[2., 0., 0.], [0., 0., 2.], [1., 10., 0.], [0., 10., 1.]] {
            assert!(v.iter().any(|q| norm(sub(*q, p)) < 1e-6), "{p:?} in {v:?}");
        }
    }

    /// B40 AddHandle on the surface: a handle in the middle typed 3 -- the ONE offset
    /// surface passes through (5,5,3), measured on the built shape by OCCT; Solid closes
    /// it airtight with the exact volume (corners 1,1,2,2 on 10x10: 150).
    #[test]
    fn variable_offset_added_handle_and_solid() {
        let mut a = setup();
        let n = undos(&a);
        typed(
            &mut a,
            "VariableOffsetSrf\nDistances=1,1,1,1\n5,5,0\nAddHandle\n5,5,0\n5,5,1\n3\n\n",
        );
        assert!(
            said(
                &a,
                "VariableOffsetSrf: 1 surface created; corner offsets 1,1,1,1 and 1 added handle 3"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let b = bytes(&a.scene.doc.objects[2].geometry);
        let f = crate::exact::nearest_face_frame(&b, [5., 5., 3.])
            .unwrap()
            .unwrap();
        assert!(norm(sub(f[0], [5., 5., 3.])) < 1e-9, "{:?}", f[0]);
        let k = kinds(&a.scene.doc.objects[2].geometry);
        assert_eq!(k.iter().sum::<u64>(), 1, "one face: {k:?}");
        assert_eq!(k[0], 0, "not a plane: {k:?}");
        typed(
            &mut a,
            "VariableOffsetSrf\nDistances=1,1,2,2\nSolid=Yes\n5,5,0\n\n",
        );
        assert!(
            said(
                &a,
                "VariableOffsetSrf: 1 closed solid created; corner offsets 1,1,2,2"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let b = bytes(&a.scene.doc.objects[3].geometry);
        let ins = crate::exact::inspect_brep(&b).unwrap();
        assert_eq!(ins.airtight, 1);
        assert_eq!(ins.face_count, 6);
        assert!((ins.volume.abs() - 150.).abs() < 1e-6, "{}", ins.volume);
    }

    /// FromTwoPoints sets the chamfer handle to the two points' distance; FromCurve sets
    /// the fillet handle to the picked circle's exact radius.
    #[test]
    fn variable_handles_from_two_points_and_from_curve() {
        let mut a = setup();
        typed(
            &mut a,
            "VariableChamferSrf\nChamferDistance=1,1\nTrimAndJoin=No\n5,1,0\n0,1,5\n\
             1,0,0\nFromTwoPoints\n0,0,0\n0,0,2\n\n",
        );
        assert!(
            said(
                &a,
                "VariableChamferSrf: 1 chamfer surface created (distances 2,1)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "Circle\n0,0,20\n1.75\n");
        let before = a.scene.doc.objects.len();
        typed(
            &mut a,
            "VariableFilletSrf\nRadius=1\nTrimAndJoin=No\n5,1,0\n0,1,5\n1,0,0\nFromCurve\n\
             1.75,0,20\n\n",
        );
        assert!(
            said(
                &a,
                "VariableFilletSrf: 1 fillet surface (radii 1.75,1) created"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), before + 1);
    }

    /// LinkHandles scales every corner with the edited one; Flip offsets the other way.
    #[test]
    fn variable_offset_link_and_flip() {
        let mut a = setup();
        typed(
            &mut a,
            "VariableOffsetSrf\nDistances=1,1,2,2\n5,5,0\nLinkHandles=Yes\n0,0,1\n2\nFlip\n\n",
        );
        assert!(
            said(
                &a,
                "VariableOffsetSrf: 1 surface created; corner offsets -2,-2,-4,-4"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let v = vertices(&bytes(&a.scene.doc.objects[2].geometry)).unwrap();
        for p in [
            [0., 0., -2.],
            [10., 0., -2.],
            [10., 10., -4.],
            [0., 10., -4.],
        ] {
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
