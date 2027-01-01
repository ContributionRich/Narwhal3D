// SPDX-License-Identifier: GPL-3.0-or-later
//! FilletSrf (#1411) and ChamferSrf (#1412): a constant-radius fillet or a flat chamfer
//! between two planar surfaces, run by the host (`shape_cmds`) on an exact worker.
//!
//! Each surface is picked on the side to keep. Where the two planes meet (the line `L`,
//! direction `d`), `a_i` is the in-plane unit direction from `L` towards the pick on
//! surface `i`, and `theta` the angle between `a_1` and `a_2` (the corner kept).
//!
//! * FilletSrf: the rolling ball of radius `r` touches plane `i` on the contact line
//!   `L + a_i * r / tan(theta / 2)`. The fillet is the circular arc between the contact
//!   lines swept along `d`: ONE rational quadratic NURBS face whose middle pole is on `L`
//!   with weight `sin(theta / 2)` -- a true circular arc of radius `r` (OCCT recognises it
//!   as a CYLINDER), never facets. DERIVED: arc angle `pi - theta`.
//!   `BlendType=G2Blend` keeps the same contact lines but replaces the arc with the
//!   exact quintic Bezier section of `pure_core::surface_fillet::g2_section`: its end
//!   tangents lie along the planes and its end curvatures vanish, so it meets each
//!   plane G1 and G2 (measured in pure_core, never claimed from the flags).
//! * ChamferSrf: the chamfer edges are `L + a_1 * d1` and `L + a_2 * d2` (distances along
//!   each surface from the intersection, `d1` on the first pick); the bevel is the exact
//!   PLANE through both.
//!
//! By default (Extend=No) the new face spans the overlap, along `d`, of the two contact
//! lines inside their surfaces. Extend=Yes extends it to the union of those spans, i.e.
//! to the longer input's edges. Trim=Yes cuts each input at its contact line, keeping
//! the picked side, only where the new face lies on it (where the inputs are of unequal
//! length the rest stays whole, so the trimmed edges meet the new face's edges with no
//! gap); the inputs are replaced in the same ONE Undo record. Trim=No keeps both
//! inputs whole and untrimmed.
//!
//! FilletSrf of any other pair (#1588) -- a plane and a cylinder, two cylinders, NURBS,
//! trimmed or untrimmed surfaces, or Join=Yes -- runs exactly in OCCT (`exact::
//! surface_fillet`, geometry_core `surface_fillet_v1`): the General Fuse splits both
//! surfaces along their exact intersection, the piece of each nearest its pick is kept,
//! and the rolling-ball `BRepFilletAPI_MakeFillet` builds the blend. ChFi3d keeps analytic
//! pairs analytic (plane/plane a CYLINDER, a plane and a cylinder normal to it a TORUS);
//! other pairs get an exact-to-tolerance BSpline blend, never facets. Trim=Yes replaces the
//! inputs with the kept pieces trimmed at the contact curves (OURS: the far side of the
//! intersection is dropped along its whole length); Join=Yes makes the trimmed inputs and
//! the fillet ONE polysurface. One Undo record either way.
//! FilletSrf `Extend=Yes` (help: "when one input surface is longer than the other, the
//! fillet surface is extended on the longer edge") on the OCCT route (curved surfaces or
//! Join=Yes; planar pairs extend on the planar route below): the
//! shorter input is enlarged within its own exact surface for the blend, so the fillet
//! spans the longer edge (geometry_core `FILLET_EXTEND`). OURS: the shorter input itself
//! is not extended (its trimmed piece is cut back to its original face).
//!
//! OURS (flagged) limits, refused by name and nothing changed: the planar route above only
//! takes planar surfaces bounded by straight edges (one boundary, no holes) -- others go to
//! OCCT; a contact line missing its surface (the radius or distance is too large for the
//! corner); parallel or tangent surfaces; surfaces that do not intersect (OCCT route);
//! polysurfaces. On the OCCT route BlendType=G2Blend and Extend=Yes (OCCT's rolling ball is G1;
//! a G2 blend is not implemented there yet), BlendType other than Arc/G2Blend, and
//! ChamferSrf of non-planar surfaces say "not implemented yet".
//!
//! ChamferSrf `Extend=Yes` (help: "when one input surface is longer than the other, the
//! chamfer surface is extended on the longer edge"): the bevel spans the UNION, along
//! `d`, of the two contact lines inside their surfaces instead of their overlap (still
//! the exact plane through both edges); each input is trimmed where the bevel is.
//! OURS: the shorter input itself is not extended.
//! ChamferSrf `Split=Yes` (help: "splits the original surfaces at the resulting surface
//! edges"): each input is replaced by its two pieces either side of the chamfer edge
//! (the kept side and the cut-off strip, both exact planar faces), with the bevel, in
//! ONE Undo record. OURS: Split=Yes takes precedence over Trim; a non-convex input is
//! refused by name (not implemented yet).
use super::{App, Changed};
use crate::document::{Document, Geometry};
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

/// Sticky options between runs. OURS: Radius 1, Distances 1,1, Trim=Yes,
/// BlendType=Arc, Extend=No.
#[derive(Clone, Debug)]
pub(super) struct Sticky {
    pub radius: f64,
    pub distances: [f64; 2],
    pub trim: bool,
    /// FilletSrf Join=Yes: the trimmed inputs and the fillet become one polysurface.
    pub join: bool,
    /// BlendType: false is Arc (the circular G1 section), true is G2Blend.
    pub blend_g2: bool,
    /// Extend (FilletSrf only): extend the fillet to the longer input's edges.
    pub extend: bool,
    /// ChamferSrf Extend and Split (OURS default No for both).
    pub chamfer_extend: bool,
    pub split: bool,
    /// VariableFilletSrf / VariableChamferSrf / VariableOffsetSrf (`var_srf`).
    pub var: super::var_srf::Sticky,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            radius: 1.0,
            distances: [1.0, 1.0],
            trim: true,
            join: false,
            blend_g2: false,
            extend: false,
            chamfer_extend: false,
            split: false,
            var: Default::default(),
        }
    }
}

/// The two picks of a run: surface name and the point on the side to keep.
pub(super) type Picks = Vec<(String, P3)>;

/// A planar surface bounded by one straight-edged loop (world coordinates).
#[derive(Clone, Debug)]
pub(super) struct Face {
    /// The boundary corners, not repeated at the end.
    pub pts: Vec<P3>,
    pub n: P3,
}

impl Face {
    pub(super) fn size(&self) -> f64 {
        let o = self.pts[0];
        self.pts
            .iter()
            .map(|p| norm(sub(*p, o)))
            .fold(1.0, f64::max)
    }

    /// True when `p` lies on the surface (in its plane, inside its boundary).
    pub fn contains(&self, p: P3) -> bool {
        let tol = 1e-7 * self.size();
        if dot(sub(p, self.pts[0]), self.n).abs() > tol {
            return false;
        }
        // Winding about the normal: the boundary angle sum.
        let mut w = 0.0;
        for i in 0..self.pts.len() {
            let a = sub(self.pts[i], p);
            let b = sub(self.pts[(i + 1) % self.pts.len()], p);
            if norm(a) <= tol || norm(b) <= tol {
                return true;
            }
            w += dot(cross(a, b), self.n).atan2(dot(a, b));
        }
        w.abs() > std::f64::consts::PI
    }
}

fn apply(m: &[f64], p: P3) -> P3 {
    let r = |k: usize| m[4 * k] * p[0] + m[4 * k + 1] * p[1] + m[4 * k + 2] * p[2] + m[4 * k + 3];
    let w = r(3);
    [r(0) / w, r(1) / w, r(2) / w]
}

/// The planar surface `a` (a `planar_face` recipe) as a [`Face`]; refused by name.
pub(super) fn face_of(what: &str, name: &str, a: &Value) -> Result<Face, String> {
    let only = || {
        format!(
            "{what}: {name}: only planar surfaces bounded by straight edges are implemented \
             yet. Nothing was changed."
        )
    };
    if a["kind"] != "planar_face" {
        return Err(only());
    }
    let loops = a["loops"].as_array().ok_or_else(only)?;
    if loops.len() != 1 {
        return Err(format!(
            "{what}: {name}: a surface with holes is not implemented yet. Nothing was changed."
        ));
    }
    let mut pts: Vec<P3> = Vec::new();
    for c in loops[0].as_array().ok_or_else(only)? {
        if c["ctype"] != "polyline" {
            return Err(only());
        }
        let p: Vec<P3> = serde_json::from_value(c["points"].clone()).map_err(|_| only())?;
        for q in p {
            if pts.last().is_none_or(|l| norm(sub(*l, q)) > 1e-12) {
                pts.push(q);
            }
        }
    }
    if let Some(x) = a.get("xform").and_then(Value::as_array) {
        let m: Vec<f64> = x.iter().filter_map(Value::as_f64).collect();
        if m.len() != 16 {
            return Err(only());
        }
        pts = pts.iter().map(|p| apply(&m, *p)).collect();
    }
    if pts.len() > 1 && norm(sub(pts[0], pts[pts.len() - 1])) <= 1e-9 {
        pts.pop();
    }
    if pts.len() < 3 {
        return Err(only());
    }
    let o = pts[0];
    let mut n = [0.0; 3];
    for w in pts.windows(2) {
        n = add(n, cross(sub(w[0], o), sub(w[1], o)));
    }
    if norm(n) <= 1e-12 {
        return Err(only());
    }
    let face = Face { pts, n: unit(n) };
    let tol = 1e-7 * face.size();
    if face.pts.iter().any(|p| dot(sub(*p, o), face.n).abs() > tol) {
        return Err(only());
    }
    Ok(face)
}

/// A FilletSrf cut: radius, section kind and end behaviour.
#[derive(Clone, Copy, Debug)]
pub(super) struct FilletCut {
    pub radius: f64,
    /// BlendType=G2Blend (quintic G2 section) instead of BlendType=Arc.
    pub g2: bool,
    /// Extend=Yes: span the union of the contact spans, not only their overlap.
    pub extend: bool,
    /// FilletSrfToRail: the fillet ends abreast of these points at the latest.
    pub between: Option<[P3; 2]>,
}

impl FilletCut {
    /// The default Arc fillet of this radius (Extend=No).
    #[cfg(test)]
    pub(super) fn arc(radius: f64) -> Self {
        Self {
            radius,
            g2: false,
            extend: false,
            between: None,
        }
    }
}

/// What the corner gets.
#[derive(Clone, Copy, Debug)]
pub(super) enum Cut {
    Fillet(FilletCut),
    Chamfer(f64, f64),
}

/// The exact result: the new face's recipe, and each input trimmed (Trim=Yes).
#[derive(Debug)]
pub(super) struct Result2 {
    pub face: Value,
    pub trimmed: [Value; 2],
    /// Each input's cut-off strip (the part Trim removes), as boundary corners.
    pub cutoff: [Vec<P3>; 2],
}

/// `f` clipped to the region the notch removes (Sutherland-Hodgman on its three
/// half-planes; exact for a convex `f`).
fn cut_off(f: &Face, q: P3, keep: P3, d: P3, lo: f64, hi: f64) -> Vec<P3> {
    let planes: [(P3, f64); 3] = [
        (keep, dot(q, keep)),
        (mul(d, -1.0), -(dot(q, d) + lo)),
        (d, dot(q, d) + hi),
    ];
    let mut poly = f.pts.clone();
    for (n, c) in planes {
        // Keep dot(x, n) <= c.
        let side = |p: P3| dot(p, n) - c;
        let mut out = Vec::new();
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let (sa, sb) = (side(a), side(b));
            if sa <= 0.0 {
                out.push(a);
            }
            if (sa < 0.0 && sb > 0.0) || (sa > 0.0 && sb < 0.0) {
                out.push(add(a, mul(sub(b, a), sa / (sa - sb))));
            }
        }
        poly = out;
        if poly.is_empty() {
            break;
        }
    }
    poly.dedup_by(|a, b| norm(sub(*a, *b)) <= 1e-12);
    if poly.len() > 1 && norm(sub(poly[0], poly[poly.len() - 1])) <= 1e-12 {
        poly.pop();
    }
    poly
}

/// Is the boundary convex (every turn the same way about the normal)?
pub(super) fn convex(f: &Face) -> bool {
    let n = f.pts.len();
    let tol = 1e-12 * f.size() * f.size();
    let turns: Vec<f64> = (0..n)
        .map(|i| {
            let (a, b, c) = (f.pts[i], f.pts[(i + 1) % n], f.pts[(i + 2) % n]);
            dot(cross(sub(b, a), sub(c, b)), f.n)
        })
        .collect();
    turns.iter().all(|t| *t >= -tol) || turns.iter().all(|t| *t <= tol)
}

/// The parameter interval along `d` of the line `q + d t` inside `f` (a single span).
pub(super) fn span(f: &Face, q: P3, d: P3) -> Result<Option<(f64, f64)>, String> {
    let m = cross(f.n, d);
    let tol = 1e-9 * f.size();
    let mut ts: Vec<f64> = Vec::new();
    for i in 0..f.pts.len() {
        let a = f.pts[i];
        let b = f.pts[(i + 1) % f.pts.len()];
        let (sa, sb) = (dot(sub(a, q), m), dot(sub(b, q), m));
        if (sa > tol && sb > tol) || (sa < -tol && sb < -tol) {
            continue;
        }
        if sa.abs() <= tol && sb.abs() <= tol {
            // An edge on the line: its ends bound the span.
            ts.push(dot(sub(a, q), d));
            ts.push(dot(sub(b, q), d));
            continue;
        }
        let k = sa / (sa - sb);
        ts.push(dot(sub(add(a, mul(sub(b, a), k)), q), d));
    }
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|a, b| (*a - *b).abs() <= tol);
    match ts.len() {
        0 | 1 => Ok(None),
        2 => Ok(Some((ts[0], ts[1]))),
        _ => Err(
            "a boundary crossing the contact line more than twice is not implemented \
                  yet"
            .into(),
        ),
    }
}

/// `f` with the notch behind its contact line removed only where the new face exists:
/// the region `R = { dot(x - q, keep) < 0, lo <= dot(x - q, d) <= hi }` (the strip
/// between the contact line and the intersection, and beyond it, along the overlap).
/// Outside `[lo, hi]` the surface is kept whole, so the trimmed edge is exactly the new
/// face's edge and no gap opens where the inputs are of unequal length.
fn notch(f: &Face, q: P3, keep: P3, d: P3, lo: f64, hi: f64) -> Vec<P3> {
    let tol = 1e-9 * f.size();
    let al = |p: P3| dot(sub(p, q), keep);
    let de = |p: P3| dot(sub(p, q), d);
    let inside = |p: P3| al(p) < -tol && de(p) >= lo - tol && de(p) <= hi + tol;
    // Position along the boundary of R: ray at d=lo (u = alpha <= 0), the contact
    // segment (u = delta - lo), ray at d=hi (u = hi - lo - alpha).
    let u = |p: P3| {
        let (a, e) = (al(p), de(p));
        if a.abs() <= tol && e >= lo - tol && e <= hi + tol {
            e - lo
        } else if (e - lo).abs() <= (e - hi).abs() {
            a
        } else {
            hi - lo - a
        }
    };
    let corners = [(0.0, add(q, mul(d, lo))), (hi - lo, add(q, mul(d, hi)))];
    let n = f.pts.len();
    let Some(start) = (0..n).find(|&i| !inside(f.pts[i])) else {
        return Vec::new();
    };
    let mut out: Vec<P3> = Vec::new();
    let mut entry: Option<f64> = None;
    for k in 0..n {
        let a = f.pts[(start + k) % n];
        let b = f.pts[(start + k + 1) % n];
        if !inside(a) {
            out.push(a);
        }
        // The closed interval of the edge inside R (Liang-Barsky on three half-planes).
        let ab = sub(b, a);
        let (mut s0, mut s1) = (0.0f64, 1.0f64);
        for (p0, dp) in [
            (al(a), dot(ab, keep)),
            (lo - de(a), -dot(ab, d)),
            (de(a) - hi, dot(ab, d)),
        ] {
            // Require p0 + dp s <= 0.
            if dp.abs() <= 1e-15 {
                if p0 > tol {
                    s1 = -1.0;
                }
            } else if dp > 0.0 {
                s1 = s1.min(-p0 / dp);
            } else {
                s0 = s0.max(-p0 / dp);
            }
        }
        let at = |s: f64| add(a, mul(ab, s));
        if s1 - s0 <= 1e-12 || !inside(at((s0 + s1) / 2.0)) {
            continue;
        }
        if !inside(a) {
            let e = at(s0);
            out.push(e);
            entry = Some(u(e));
        }
        if !inside(b) {
            let x = at(s1);
            let ue = entry.take().unwrap_or(0.0);
            let ux = u(x);
            let mut cs: Vec<(f64, P3)> = corners
                .iter()
                .copied()
                .filter(|(c, _)| (*c - ue.min(ux)) > tol && (ue.max(ux) - *c) > tol)
                .collect();
            if ue > ux {
                cs.reverse();
            }
            out.extend(cs.into_iter().map(|(_, p)| p));
            out.push(x);
        }
    }
    out.dedup_by(|a, b| norm(sub(*a, *b)) <= 1e-12);
    if out.len() > 1 && norm(sub(out[0], out[out.len() - 1])) <= 1e-12 {
        out.pop();
    }
    out
}

pub(super) fn polyline_face(mut pts: Vec<P3>) -> Value {
    pts.push(pts[0]);
    json!({"kind": "planar_face", "loops": [[{"ctype": "polyline", "points": pts}]]})
}

fn g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

/// The fillet or chamfer between `a` (picked at `pa`) and `b` (picked at `pb`).
#[cfg(test)]
pub(super) fn corner(
    what: &str,
    a: &Face,
    pa: P3,
    b: &Face,
    pb: P3,
    cut: Cut,
) -> Result<Result2, String> {
    corner_ext(what, a, pa, b, pb, cut, false)
}

/// [`corner`]; with `extend` the new face spans the union of the contact spans.
pub(super) fn corner_ext(
    what: &str,
    a: &Face,
    pa: P3,
    b: &Face,
    pb: P3,
    cut: Cut,
    extend: bool,
) -> Result<Result2, String> {
    let fail = |m: &str| Err(format!("{what}: {m}. Nothing was changed."));
    let dc = cross(a.n, b.n);
    if norm(dc) <= 1e-9 {
        return fail("the surfaces are parallel, so they make no corner");
    }
    let d = unit(dc);
    // A point on both planes.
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
    let cos = dot(a1, a2).clamp(-1.0, 1.0);
    let theta = cos.acos();
    if theta <= 1e-9 || std::f64::consts::PI - theta <= 1e-9 {
        return fail("the surfaces are tangent, so they make no corner");
    }
    let (s1, s2, size, g2, extend) = match cut {
        Cut::Fillet(f) => {
            let s = f.radius / (theta / 2.0).tan();
            (s, s, format!("the radius {}", g(f.radius)), f.g2, f.extend)
        }
        Cut::Chamfer(d1, d2) => (
            d1,
            d2,
            format!("the distances {},{}", g(d1), g(d2)),
            false,
            extend,
        ),
    };
    let (t1, t2) = (add(l0, mul(a1, s1)), add(l0, mul(a2, s2)));
    let too_big = || {
        Err(format!(
            "{what}: {size} is too large -- the corner is narrower than that. Nothing was \
             changed."
        ))
    };
    let w = |e: String| format!("{what}: {e}. Nothing was changed.");
    let Some((lo1, hi1)) = span(a, t1, d).map_err(w)? else {
        return too_big();
    };
    let Some((lo2, hi2)) = span(b, t2, d).map_err(w)? else {
        return too_big();
    };
    // The contact spans must overlap along the corner; Extend=No (the natural
    // end) stops the fillet there, Extend=Yes runs it to the union of the spans
    // (the longer input's edges).
    let (mut olo, mut ohi) = (lo1.max(lo2), hi1.min(hi2));
    if let Cut::Fillet(FilletCut {
        between: Some(ends),
        ..
    }) = cut
    {
        let [s, e] = ends.map(|p| dot(sub(p, l0), d));
        (olo, ohi) = (olo.max(s.min(e)), ohi.min(s.max(e)));
    }
    if ohi - olo <= 1e-9 * a.size().max(b.size()) {
        return fail("the surfaces do not overlap along the corner");
    }
    let (lo, hi) = if extend {
        (lo1.min(lo2), hi1.max(hi2))
    } else {
        (olo, ohi)
    };
    let at = |p: P3, t: f64| add(p, mul(d, t));
    let face = match cut {
        Cut::Chamfer(..) => polyline_face(vec![at(t1, lo), at(t2, lo), at(t2, hi), at(t1, hi)]),
        Cut::Fillet(_) if g2 => {
            // BlendType=G2Blend: the exact quintic section of
            // `pure_core::surface_fillet::g2_section` through the same contacts,
            // swept along `d` -- ONE polynomial degree-5 face, never facets.
            let section =
                narwhal_pure_core::surface_fillet::g2_section(at(t1, lo), at(l0, lo), at(t2, lo))
                    .map_err(|_| {
                    format!("{what}: the corner makes no G2 section. Nothing was changed.")
                })?;
            let row = |t: f64| -> Vec<P3> {
                section
                    .control
                    .iter()
                    .map(|p| add(*p, mul(d, t - lo)))
                    .collect()
            };
            let edge = |p: Vec<P3>, wts: Vec<f64>, k: Vec<f64>, degree: u32| {
                json!({"degree": degree, "poles": p,
                    "weights": wts, "knots": k, "periodic": false})
            };
            let flat5 = narwhal_pure_core::surface_fillet::QuinticSection::FLAT_KNOTS.to_vec();
            let ones6 = vec![1.0; 6];
            let edges = vec![
                edge(row(lo), ones6.clone(), flat5.clone(), 5),
                edge(
                    vec![at(t2, lo), at(t2, hi)],
                    vec![1.0, 1.0],
                    vec![lo, hi],
                    1,
                ),
                edge(row(hi), ones6.clone(), flat5, 5),
                edge(
                    vec![at(t1, lo), at(t1, hi)],
                    vec![1.0, 1.0],
                    vec![lo, hi],
                    1,
                ),
            ];
            let poles: Vec<Vec<P3>> = row(lo)
                .into_iter()
                .zip(row(hi))
                .map(|(p, q)| vec![p, q])
                .collect();
            let weights: Vec<Vec<f64>> = ones6.iter().map(|x| vec![*x, *x]).collect();
            json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
                "surface": {"degree_u": 5, "degree_v": 1, "poles": poles, "weights": weights,
                    "knots_u": narwhal_pure_core::surface_fillet::QuinticSection::FLAT_KNOTS,
                    "knots_v": [lo, hi]},
                "reversed": false,
                "loops": [{"outer": true,
                    "trims": [[0, false], [1, false], [2, true], [3, true]]}]}]}})
        }
        Cut::Fillet(_) => {
            // The arc t1 -> t2 about the ball centre: its tangents meet on L, weight
            // cos(half the arc angle) = sin(theta / 2).
            let wm = (theta / 2.0).sin();
            let arc = |t: f64| vec![at(t1, t), at(l0, t), at(t2, t)];
            let edge = |p: Vec<P3>, wts: Vec<f64>, k: Vec<f64>, degree: u32| {
                json!({"degree": degree, "poles": p,
                    "weights": wts, "knots": k, "periodic": false})
            };
            let arcw = vec![1.0, wm, 1.0];
            let edges = vec![
                edge(arc(lo), arcw.clone(), vec![0.0, 0.0, 1.0, 1.0], 2),
                edge(
                    vec![at(t2, lo), at(t2, hi)],
                    vec![1.0, 1.0],
                    vec![lo, hi],
                    1,
                ),
                edge(arc(hi), arcw.clone(), vec![0.0, 0.0, 1.0, 1.0], 2),
                edge(
                    vec![at(t1, lo), at(t1, hi)],
                    vec![1.0, 1.0],
                    vec![lo, hi],
                    1,
                ),
            ];
            let poles: Vec<Vec<P3>> = arc(lo)
                .into_iter()
                .zip(arc(hi))
                .map(|(p, q)| vec![p, q])
                .collect();
            let weights: Vec<Vec<f64>> = arcw.iter().map(|x| vec![*x, *x]).collect();
            json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
                "surface": {"degree_u": 2, "degree_v": 1, "poles": poles, "weights": weights,
                    "knots_u": [0.0, 0.0, 1.0, 1.0], "knots_v": [lo, hi]},
                "reversed": false,
                "loops": [{"outer": true,
                    "trims": [[0, false], [1, false], [2, true], [3, true]]}]}]}})
        }
    };
    // Each input is cut only where the new face lies on it: the fillet span
    // clipped to that surface's own contact span (they agree when Extend=No).
    let k1 = notch(a, t1, a1, d, lo.max(lo1), hi.min(hi1));
    let k2 = notch(b, t2, a2, d, lo.max(lo2), hi.min(hi2));
    if k1.len() < 3 || k2.len() < 3 {
        return too_big();
    }
    Ok(Result2 {
        face,
        trimmed: [polyline_face(k1), polyline_face(k2)],
        cutoff: [cut_off(a, t1, a1, d, lo, hi), cut_off(b, t2, a2, d, lo, hi)],
    })
}

/// The exact build (worker or synchronous): new objects and the inputs they replace.
pub(super) fn built(
    what: &'static str,
    faces: [(String, Face, P3); 2],
    cut: Cut,
    s: Sticky,
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    let chamfer = matches!(cut, Cut::Chamfer(..));
    let (extend, split) = (chamfer && s.chamfer_extend, chamfer && s.split);
    let trim = s.trim && !split;
    let [(na, fa, pa), (nb, fb, pb)] = faces;
    if split && !(convex(&fa) && convex(&fb)) {
        return Err(format!(
            "{what}: Split=Yes on a non-convex surface is not implemented yet. Nothing was \
             changed."
        ));
    }
    let r = corner_ext(what, &fa, pa, &fb, pb, cut, extend)?;
    let mut made = Vec::new();
    let mut remove = Vec::new();
    if split {
        let [ta, tb] = r.trimmed;
        let [ca, cb] = r.cutoff;
        for (kept, off) in [(ta, ca), (tb, cb)] {
            made.push(super::exact_solid(what, kept)?);
            if off.len() >= 3 {
                made.push(super::exact_solid(what, polyline_face(off))?);
            }
        }
        remove = vec![na, nb];
    } else if trim {
        let [ta, tb] = r.trimmed;
        made.push(super::exact_solid(what, ta)?);
        made.push(super::exact_solid(what, tb)?);
        remove = vec![na, nb];
    }
    made.push(super::exact_solid(what, r.face)?);
    let noun = if matches!(cut, Cut::Fillet(_)) {
        "fillet"
    } else {
        "chamfer"
    };
    Ok(super::boolean_bg::Built {
        made,
        remove,
        color,
        extra: None,
        suffix: Some(format!(
            "{what}: 1 {noun} surface created{}",
            if split {
                ", both surfaces split"
            } else if trim {
                ", both surfaces trimmed"
            } else {
                ""
            }
        )),
    })
}

/// FilletSrf of any surface pair, exactly in OCCT (see the module docs): new objects and
/// the inputs they replace (Trim=Yes or Join=Yes).
pub(super) fn built_exact(
    inputs: [(String, crate::exact::Source, P3); 2],
    radius: f64,
    [trim, join, extend]: [bool; 3],
    color: [u8; 4],
) -> Result<super::boolean_bg::Built, String> {
    // shapec_hole_end names the command.
    let fail = |e: String| format!("{e}. Nothing was changed.");
    let [(na, sa, pa), (nb, sb, pb)] = inputs;
    let a = crate::exact::brep_bytes(&sa).map_err(fail)?;
    let b = crate::exact::brep_bytes(&sb).map_err(fail)?;
    let parts =
        crate::exact::surface_fillet(&a, &b, [pa, pb], radius, trim, join, extend).map_err(fail)?;
    let made: Vec<Geometry> = parts
        .into_iter()
        .map(|p| Geometry::Solid(crate::exact::Source::Master(p)))
        .collect();
    let suffix = if join {
        "FilletSrf: 1 fillet surface created and joined with both surfaces into 1 polysurface"
    } else if trim {
        "FilletSrf: 1 fillet surface created, both surfaces trimmed"
    } else {
        "FilletSrf: 1 fillet surface created"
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
        suffix: Some(suffix.into()),
    })
}

/// The exact source of the surface `name` (any kind) for the OCCT FilletSrf route.
fn doc_source(doc: &Document, what: &str, name: &str) -> Result<crate::exact::Source, String> {
    let o = doc
        .objects
        .iter()
        .find(|o| o.id_string() == name)
        .ok_or_else(|| format!("{what}: {name}: no longer in the document"))?;
    match &o.geometry {
        Geometry::Solid(s) => Ok(s.clone()),
        _ => Err(format!(
            "{what}: {name}: not a surface. Nothing was changed."
        )),
    }
}

/// One option word at a surface prompt; `Err` = the message to show (nothing changes).
pub(super) fn option(what: &str, word: &str, s: &mut Sticky) -> Result<(), String> {
    if super::var_srf::is_var(what) {
        return super::var_srf::option(what, word, &mut s.var);
    }
    let (key, val) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => match word.split_once(char::is_whitespace) {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (word, None),
        },
    };
    let k = key.to_ascii_lowercase();
    let yes_no = |v: Option<&str>, cur: bool| -> Result<bool, String> {
        match v.map(str::to_ascii_lowercase).as_deref() {
            None => Ok(!cur),
            Some("yes" | "y" | "true") => Ok(true),
            Some("no" | "n" | "false") => Ok(false),
            Some(o) => Err(format!("{what}: {key}={o}: type Yes or No")),
        }
    };
    let positive = |v: &str| v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.0);
    match (what, k.as_str()) {
        (_, "trim") => s.trim = yes_no(val, s.trim)?,
        ("FilletSrf", "radius") => {
            s.radius = val
                .and_then(positive)
                .ok_or(format!("{what}: Radius must be a positive number"))?
        }
        ("FilletSrf", "blendtype") => match val.map(str::to_ascii_lowercase).as_deref() {
            Some("arc") => s.blend_g2 = false,
            Some("g2" | "g2blend") => s.blend_g2 = true,
            // A bare BlendType toggles the kind, like the other toggles.
            None => s.blend_g2 = !s.blend_g2,
            Some(o) => return Err(format!("{what}: BlendType={o} is not implemented yet")),
        },
        ("FilletSrf", "join") => s.join = yes_no(val, s.join)?,
        ("FilletSrf", "extend") => s.extend = yes_no(val, s.extend)?,
        ("ChamferSrf", "distances" | "distance") => {
            let v: Option<Vec<f64>> =
                val.and_then(|v| v.split(',').map(|x| positive(x.trim())).collect());
            s.distances = match v.as_deref() {
                Some([d]) => [*d, *d],
                Some([d1, d2]) => [*d1, *d2],
                _ => {
                    return Err(format!(
                        "{what}: Distances must be one or two positive numbers (d1,d2)"
                    ))
                }
            }
        }
        ("ChamferSrf", "extend") => s.chamfer_extend = yes_no(val, s.chamfer_extend)?,
        ("ChamferSrf", "split") => s.split = yes_no(val, s.split)?,
        _ => return Err(format!("{what}: {word}: not implemented yet")),
    }
    Ok(())
}

/// The surface prompt.
pub(super) fn prompt(what: &str, picks: usize, s: &Sticky) -> String {
    if super::var_srf::is_var(what) {
        return super::var_srf::prompt(what, picks, &s.var);
    }
    let which = if picks == 0 { "first" } else { "second" };
    let yn = |b: bool| if b { "Yes" } else { "No" };
    let opts = if what == "FilletSrf" {
        format!(
            "Radius={}  Trim={}  Join={}  Extend={}  BlendType={}",
            g(s.radius),
            yn(s.trim),
            yn(s.join),
            yn(s.extend),
            if s.blend_g2 { "G2Blend" } else { "Arc" }
        )
    } else {
        format!(
            "Distances={},{}  Trim={}  Extend={}  Split={}",
            g(s.distances[0]),
            g(s.distances[1]),
            yn(s.trim),
            yn(s.chamfer_extend),
            yn(s.split)
        )
    };
    format!(
        "Select {which} surface to {} on the side to keep ( {opts} ):",
        noun(what)
    )
}

/// FilletSrf and VariableFilletSrf take surfaces of any kind; the rest planar ones.
fn any_kind(what: &str) -> bool {
    matches!(what, "FilletSrf" | "VariableFilletSrf")
}

fn noun(what: &str) -> &'static str {
    if what == "FilletSrf" {
        "fillet"
    } else {
        "chamfer"
    }
}

/// The planar surface `name` of the document, refused by name.
pub(super) fn doc_face(doc: &Document, what: &str, name: &str) -> Result<Face, String> {
    let o = doc
        .objects
        .iter()
        .find(|o| o.id_string() == name)
        .ok_or_else(|| format!("{what}: {name}: no longer in the document"))?;
    match &o.geometry {
        Geometry::Solid(crate::exact::Source::Recipe(j)) => {
            let a: Value = serde_json::from_str(j).map_err(|e| e.to_string())?;
            face_of(what, name, &a)
        }
        _ => Err(format!(
            "{what}: {name}: only planar surfaces bounded by straight edges are implemented \
             yet. Nothing was changed."
        )),
    }
}

impl App {
    /// A typed point at a FilletSrf / ChamferSrf surface prompt: the (unpicked) planar
    /// surface it lies on is the pick.
    pub(super) fn srf_typed_point(&mut self, what: &'static str, p: P3) -> Changed {
        let picked = self.shapec_srf_picks();
        let hit = self.scene.doc.objects.iter().find_map(|o| {
            let id = o.id_string();
            if picked.iter().any(|(n, _)| *n == id) || self.scene.doc.locked.contains(&o.id) {
                return None;
            }
            let f = doc_face(&self.scene.doc, what, &id).ok()?;
            f.contains(p).then_some(id)
        });
        // FilletSrf takes any surface: one whose exact face passes through the point.
        let hit = hit.or_else(|| {
            any_kind(what).then_some(())?;
            self.scene.doc.objects.iter().find_map(|o| {
                let id = o.id_string();
                if picked.iter().any(|(n, _)| *n == id) || self.scene.doc.locked.contains(&o.id) {
                    return None;
                }
                let Geometry::Solid(s) = &o.geometry else {
                    return None;
                };
                let bytes = crate::exact::brep_bytes(s).ok()?;
                let [foot, ..] = crate::exact::nearest_face_frame(&bytes, p).ok()??;
                (norm(sub(foot, p)) <= crate::commands::DOCUMENT_TOLERANCE).then_some(id)
            })
        });
        match hit {
            Some(id) => self.srf_pick(what, id, p),
            None => {
                let kind = if any_kind(what) { "" } else { "planar " };
                self.hud
                    .cmd
                    .message(format!("{what}: no {kind}surface is at that point"));
                self.shapec_reask_quiet()
            }
        }
    }

    /// A clicked surface: the side point is where the view ray meets its plane.
    pub(super) fn srf_click(&mut self, what: &'static str, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let id = self.scene.doc.objects[k as usize].id_string();
        let face = match doc_face(&self.scene.doc, what, &id) {
            Ok(f) => f,
            Err(e) => {
                // FilletSrf takes any surface: the side point is where the view ray meets
                // the picked face's shown triangle (OCCT keeps the piece nearest it).
                let solid = matches!(
                    self.scene.doc.objects[k as usize].geometry,
                    Geometry::Solid(_)
                );
                if any_kind(what) && solid {
                    let hit =
                        self.face_hit(x, y)
                            .filter(|(h, _, _)| *h == id)
                            .and_then(|(_, _, tri)| {
                                let (o, d) = self.view_camera(x, y)?.ray(x, y);
                                super::face_split_merge::ray_plane(o, d, tri)
                            });
                    if let Some(p) = hit {
                        return self.srf_pick(what, id, p);
                    }
                }
                self.hud.cmd.message(e);
                return self.shapec_reask_quiet();
            }
        };
        let Some(cam) = self
            .scene
            .view_at(x, y)
            .map(|v| &self.scene.views[v].camera)
        else {
            return Changed::default();
        };
        let (o, d) = cam.ray(x, y);
        let den = dot(d, face.n);
        if den.abs() <= 1e-12 {
            self.hud.cmd.message(format!(
                "{what}: the surface is edge-on in this view -- pick it in another view"
            ));
            return self.shapec_reask_quiet();
        }
        let t = dot(sub(face.pts[0], o), face.n) / den;
        self.srf_pick(what, id, add(o, mul(d, t)))
    }

    fn srf_pick(&mut self, what: &'static str, id: String, p: P3) -> Changed {
        let mut picks = self.shapec_srf_picks();
        if picks.iter().any(|(n, _)| *n == id) {
            self.hud
                .cmd
                .message(format!("{what}: pick a different second surface"));
            return self.shapec_reask_quiet();
        }
        picks.push((id, p));
        if picks.len() < super::var_srf::picks_needed(what) {
            self.shapec_srf_set(picks);
            return self.shapec_reask_quiet();
        }
        self.shapec_srf_set(picks.clone());
        let doc = &self.scene.doc;
        let s = self.shapec_srf_sticky();
        if super::var_srf::is_var(what) {
            return self.var_srf_handles(what, picks, s.var);
        }
        let planar = picks.iter().all(|(n, _)| doc_face(doc, what, n).is_ok());
        if what == "FilletSrf" && (s.join || !planar) {
            // OURS: OCCT's rolling ball is G1; the planar route alone builds G2Blend.
            // Extend=Yes runs in OCCT here (geometry_core FILLET_EXTEND).
            if s.blend_g2 {
                return self.shapec_hole_end(format!(
                    "{what}: BlendType=G2Blend is not implemented yet for curved surfaces or \
                     with Join=Yes. Nothing was changed."
                ));
            }
            let sources = (|| -> Result<[(String, crate::exact::Source, P3); 2], String> {
                let f = |k: usize| -> Result<(String, crate::exact::Source, P3), String> {
                    let (n, p) = &picks[k];
                    Ok((n.clone(), doc_source(doc, what, n)?, *p))
                };
                Ok([f(0)?, f(1)?])
            })();
            let sources = match sources {
                Ok(s) => s,
                Err(e) => return self.shapec_hole_end(e),
            };
            let color = doc
                .objects
                .iter()
                .find(|o| o.id_string() == picks[0].0)
                .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
            let (radius, trim, join, extend) = (s.radius, s.trim, s.join, s.extend);
            let build: super::boolean_bg::Build =
                Box::new(move || built_exact(sources, radius, [trim, join, extend], color));
            return self.shapec_spawn_or_publish(what, build);
        }
        let faces = (|| -> Result<[(String, Face, P3); 2], String> {
            let f = |k: usize| -> Result<(String, Face, P3), String> {
                let (n, p) = &picks[k];
                Ok((n.clone(), doc_face(doc, what, n)?, *p))
            };
            Ok([f(0)?, f(1)?])
        })();
        let faces = match faces {
            Ok(f) => f,
            Err(e) => return self.shapec_hole_end(e),
        };
        let cut = if what == "FilletSrf" {
            Cut::Fillet(FilletCut {
                radius: s.radius,
                g2: s.blend_g2,
                extend: s.extend,
                between: None,
            })
        } else {
            Cut::Chamfer(s.distances[0], s.distances[1])
        };
        // Fail fast on the UI thread (pure maths, no OCCT): nothing changes.
        let extend = what == "ChamferSrf" && s.chamfer_extend;
        if let Err(e) = corner_ext(
            what,
            &faces[0].1,
            faces[0].2,
            &faces[1].1,
            faces[1].2,
            cut,
            extend,
        ) {
            return self.shapec_hole_end(e);
        }
        let color = doc
            .objects
            .iter()
            .find(|o| o.id_string() == picks[0].0)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        let s = s.clone();
        let build: super::boolean_bg::Build = Box::new(move || built(what, faces, cut, s, color));
        self.shapec_spawn_or_publish(what, build)
    }
}

impl App {
    /// VariableFilletSrf / VariableChamferSrf / VariableOffsetSrf with all picks made:
    /// fail fast on the UI thread where it is pure maths, then build exactly (`var_srf`).
    /// All picks made: the handle step (B38.36), or -- a fillet of curved surfaces, whose
    /// edge is OCCT's to find -- the build at once with the handles evenly spaced (OURS).
    fn var_srf_handles(
        &mut self,
        what: &'static str,
        picks: Picks,
        s: super::var_srf::Sticky,
    ) -> Changed {
        use super::var_handles::Handles;
        let doc = &self.scene.doc;
        let faces: Result<Vec<Face>, String> =
            picks.iter().map(|(n, _)| doc_face(doc, what, n)).collect();
        let h = match (what, faces) {
            ("VariableOffsetSrf", Ok(f)) => super::var_srf::offset(what, &f[0], [0.0; 4])
                .map(|(_, q)| Handles::corners(q, f[0].n, s.offsets, s.solid)),
            ("VariableFilletSrf", Err(_)) => return self.var_srf_run(what, picks, s, None),
            (_, Ok(f)) => super::var_srf::edge_frame(what, &f[0], picks[0].1, &f[1], picks[1].1)
                .map(|e| {
                    if what == "VariableFilletSrf" {
                        Handles::edge(what, e, true, &s.radii)
                    } else {
                        Handles::edge(what, e, false, &s.distances)
                    }
                }),
            (_, Err(e)) => Err(e),
        };
        match h {
            Ok(h) => {
                self.shapec_var_handles_set(Some(h));
                self.shapec_reask_quiet()
            }
            Err(e) => self.shapec_hole_end(e),
        }
    }

    /// Enter at the handle step: the exact build from the handles.
    pub(super) fn var_srf_build(&mut self, h: super::var_handles::Handles) -> Changed {
        let what = h.what;
        let picks = self.shapec_srf_picks();
        let mut s = self.shapec_srf_sticky().var;
        match what {
            "VariableFilletSrf" => s.radii = h.values(),
            "VariableChamferSrf" => {
                let v = h.values();
                s.distances = [v[0], v[v.len() - 1]];
            }
            _ => {
                let v = h.values();
                s.offsets = [v[0], v[1], v[2], v[3]];
                s.solid = h.solid;
            }
        }
        // The values are sticky for the next run (the places are not: OURS).
        self.shapec_sticky.srf.var = s.clone();
        self.var_srf_run(what, picks, s, Some(h))
    }

    fn var_srf_run(
        &mut self,
        what: &'static str,
        picks: Picks,
        mut s: super::var_srf::Sticky,
        h: Option<super::var_handles::Handles>,
    ) -> Changed {
        let doc = &self.scene.doc;
        let color = doc
            .objects
            .iter()
            .find(|o| o.id_string() == picks[0].0)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        let build: super::boolean_bg::Build = match what {
            "VariableFilletSrf" => {
                let sources = (|| -> Result<[(String, crate::exact::Source, P3); 2], String> {
                    let f = |k: usize| -> Result<(String, crate::exact::Source, P3), String> {
                        let (n, p) = &picks[k];
                        Ok((n.clone(), doc_source(doc, what, n)?, *p))
                    };
                    Ok([f(0)?, f(1)?])
                })();
                let sources = match sources {
                    Ok(v) => v,
                    Err(e) => return self.shapec_hole_end(e),
                };
                let at = h.map(|h| h.pairs().iter().map(|p| p.0).collect());
                Box::new(move || super::var_srf::built_fillet(sources, s, at, color))
            }
            "VariableChamferSrf" => {
                let faces = (|| -> Result<[(String, Face, P3); 2], String> {
                    let f = |k: usize| -> Result<(String, Face, P3), String> {
                        let (n, p) = &picks[k];
                        Ok((n.clone(), doc_face(doc, what, n)?, *p))
                    };
                    Ok([f(0)?, f(1)?])
                })();
                let faces = match faces {
                    Ok(v) => v,
                    Err(e) => return self.shapec_hole_end(e),
                };
                let trim = s.chamfer_tj == super::var_srf::TrimJoin::Trim;
                let pairs = h
                    .map(|h| h.pairs())
                    .unwrap_or_else(|| vec![(0.0, s.distances[0]), (1.0, s.distances[1])]);
                if let Err(e) = super::var_srf::chamfer_at(
                    what,
                    &faces[0].1,
                    faces[0].2,
                    &faces[1].1,
                    faces[1].2,
                    &pairs,
                    trim,
                ) {
                    return self.shapec_hole_end(e);
                }
                Box::new(move || super::var_srf::built_chamfer(faces, s, Some(pairs), color))
            }
            _ => {
                let face = match doc_face(doc, what, &picks[0].0) {
                    Ok(f) => f,
                    Err(e) => return self.shapec_hole_end(e),
                };
                // Flip: the other side of the surface (MEASURED help "Reverses the direction").
                let flip = h.as_ref().is_some_and(|h| h.flip);
                let sign = if flip { -1.0 } else { 1.0 };
                if flip {
                    s.offsets = s.offsets.map(|d| -d);
                }
                let inner: Vec<([f64; 2], f64)> = h
                    .as_ref()
                    .map(|h| {
                        h.inner()
                            .into_iter()
                            .map(|(uv, d)| (uv, d * sign))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Err(e) = super::var_srf::offset(what, &face, s.offsets) {
                    return self.shapec_hole_end(e);
                }
                Box::new(move || super::var_srf::built_offset(face, s, inner, color))
            }
        };
        self.shapec_spawn_or_publish(what, build)
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    fn plane(pts: &[P3]) -> Face {
        let a = json!({"kind": "planar_face", "loops": [[{"ctype": "polyline",
            "points": [pts[0], pts[1], pts[2], pts[3], pts[0]]}]]});
        face_of("T", "t", &a).unwrap()
    }
    fn area(v: &Value) -> f64 {
        let p: Vec<P3> = serde_json::from_value(v["loops"][0][0]["points"].clone()).unwrap();
        let mut s = [0.0; 3];
        for w in p.windows(2) {
            s = add(s, cross(w[0], w[1]));
        }
        norm(s) / 2.0
    }
    /// The floor z=0 (x in 0..10, y in 0..10) and the wall x=0 (y in 0..10, z in 0..10).
    fn corner90() -> (Face, Face) {
        (
            plane(&[[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]]),
            plane(&[[0., 0., 0.], [0., 10., 0.], [0., 10., 10.], [0., 0., 10.]]),
        )
    }

    #[test]
    fn a_right_angle_fillet_is_a_quarter_arc_with_the_exact_weight() {
        let (f, w) = corner90();
        let r = corner(
            "FilletSrf",
            &f,
            [5., 5., 0.],
            &w,
            [0., 5., 5.],
            Cut::Fillet(FilletCut::arc(2.0)),
        )
        .unwrap();
        let s = &r.face["data"]["faces"][0]["surface"];
        let poles: Vec<Vec<P3>> = serde_json::from_value(s["poles"].clone()).unwrap();
        // Contact lines at x=2 on the floor and z=2 on the wall; the middle pole on L.
        assert!(norm(sub(poles[0][0], [2.0, 0.0, 0.0])) < 1e-12);
        assert!(norm(sub(poles[1][0], [0.0, 0.0, 0.0])) < 1e-12);
        assert!(
            norm(sub(poles[2][1], [0.0, 10.0, 2.0])) < 1e-12,
            "{poles:?}"
        );
        let wm = s["weights"][1][0].as_f64().unwrap();
        assert!((wm - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert!((area(&r.trimmed[0]) - 80.0).abs() < 1e-9);
        assert!((area(&r.trimmed[1]) - 80.0).abs() < 1e-9);
    }

    #[test]
    fn a_sixty_degree_fillet_sets_back_r_over_tan_30() {
        // The floor and a wall leaning in at 60 degrees from the floor about the y axis.
        let (c, s) = (0.5f64, 3f64.sqrt() / 2.0);
        let f = plane(&[[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]]);
        let w = plane(&[
            [0., 0., 0.],
            [0., 10., 0.],
            [10. * c, 10., 10. * s],
            [10. * c, 0., 10. * s],
        ]);
        let r = corner(
            "FilletSrf",
            &f,
            [8., 5., 0.],
            &w,
            [4. * c, 5., 4. * s],
            Cut::Fillet(FilletCut::arc(2.0)),
        )
        .unwrap();
        let poles: Vec<Vec<P3>> =
            serde_json::from_value(r.face["data"]["faces"][0]["surface"]["poles"].clone()).unwrap();
        let setback = 2.0 / (30f64.to_radians()).tan();
        assert!((poles[0][0][0] - setback).abs() < 1e-12, "{poles:?}");
        assert!((setback - 3.4641016151).abs() < 1e-9);
        let wm = r.face["data"]["faces"][0]["surface"]["weights"][1][0]
            .as_f64()
            .unwrap();
        assert!((wm - 0.5).abs() < 1e-12, "sin(30 deg)");
    }

    #[test]
    fn picks_choose_the_quadrant() {
        // Two crossing planes: z=0 over x in -10..10, and x=0 over z in -10..10.
        let f = plane(&[
            [-10., 0., 0.],
            [10., 0., 0.],
            [10., 10., 0.],
            [-10., 10., 0.],
        ]);
        let w = plane(&[
            [0., 0., -10.],
            [0., 10., -10.],
            [0., 10., 10.],
            [0., 0., 10.],
        ]);
        for (px, pz) in [(5.0, 5.0), (-5.0, 5.0), (5.0, -5.0), (-5.0, -5.0)] {
            let r = corner(
                "FilletSrf",
                &f,
                [px, 5., 0.],
                &w,
                [0., 5., pz],
                Cut::Fillet(FilletCut::arc(1.0)),
            )
            .unwrap();
            let p: Vec<Vec<P3>> =
                serde_json::from_value(r.face["data"]["faces"][0]["surface"]["poles"].clone())
                    .unwrap();
            assert!((p[0][0][0] - px.signum()).abs() < 1e-12, "{p:?}");
            assert!((p[2][0][2] - pz.signum()).abs() < 1e-12, "{p:?}");
            // The kept half of the floor is on the picked side.
            let k: Vec<P3> =
                serde_json::from_value(r.trimmed[0]["loops"][0][0]["points"].clone()).unwrap();
            assert!(k.iter().all(|q| q[0] * px.signum() >= 1.0 - 1e-12), "{k:?}");
        }
    }

    #[test]
    fn chamfer_distances_follow_the_pick_order() {
        let (f, w) = corner90();
        let r = corner(
            "ChamferSrf",
            &f,
            [5., 5., 0.],
            &w,
            [0., 5., 5.],
            Cut::Chamfer(2.0, 3.0),
        )
        .unwrap();
        assert!((area(&r.face) - 10.0 * 13f64.sqrt()).abs() < 1e-9);
        assert!((area(&r.trimmed[0]) - 80.0).abs() < 1e-9);
        assert!((area(&r.trimmed[1]) - 70.0).abs() < 1e-9);
        let r = corner(
            "ChamferSrf",
            &w,
            [0., 5., 5.],
            &f,
            [5., 5., 0.],
            Cut::Chamfer(2.0, 3.0),
        )
        .unwrap();
        assert!(
            (area(&r.trimmed[0]) - 80.0).abs() < 1e-9,
            "the wall loses 2"
        );
        assert!(
            (area(&r.trimmed[1]) - 70.0).abs() < 1e-9,
            "the floor loses 3"
        );
    }

    /// Unequal rectangles: the floor is 10 long, the wall only 5. Each input is trimmed
    /// only along the fillet (y in 0..5), so its trimmed edge is exactly the fillet's
    /// edge (no gap) and the rest of the floor stays whole.
    #[test]
    fn unequal_surfaces_are_trimmed_only_where_the_new_face_is() {
        let f = plane(&[[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]]);
        let w = plane(&[[0., 0., 0.], [0., 5., 0.], [0., 5., 10.], [0., 0., 10.]]);
        let has_edge = |poly: &[P3], p: P3, q: P3| {
            (0..poly.len()).any(|i| {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                (norm(sub(a, p)) < 1e-9 && norm(sub(b, q)) < 1e-9)
                    || (norm(sub(a, q)) < 1e-9 && norm(sub(b, p)) < 1e-9)
            })
        };
        for cut in [Cut::Fillet(FilletCut::arc(2.0)), Cut::Chamfer(2.0, 3.0)] {
            let r = corner("T", &f, [5., 5., 0.], &w, [0., 2., 5.], cut).unwrap();
            let k0: Vec<P3> =
                serde_json::from_value(r.trimmed[0]["loops"][0][0]["points"].clone()).unwrap();
            let k1: Vec<P3> =
                serde_json::from_value(r.trimmed[1]["loops"][0][0]["points"].clone()).unwrap();
            let (k0, k1) = (&k0[..k0.len() - 1], &k1[..k1.len() - 1]);
            let (s1, s2) = match cut {
                Cut::Fillet(_) => (2.0, 2.0),
                Cut::Chamfer(a, b) => (a, b),
            };
            // The new face's edges on each input, within 1e-9.
            assert!(has_edge(k0, [s1, 0., 0.], [s1, 5., 0.]), "{cut:?} {k0:?}");
            assert!(has_edge(k1, [0., 0., s2], [0., 5., s2]), "{cut:?} {k1:?}");
            assert!(
                (area(&r.trimmed[0]) - (100.0 - 5.0 * s1)).abs() < 1e-9,
                "{k0:?}"
            );
            assert!(
                (area(&r.trimmed[1]) - (50.0 - 5.0 * s2)).abs() < 1e-9,
                "{k1:?}"
            );
            let kept = face_of("T", "k", &r.trimmed[0]).unwrap();
            assert!(kept.contains([0.5, 7.0, 0.0]) && !kept.contains([0.5, 3.0, 0.0]));
        }
    }

    #[test]
    fn refusals_by_name() {
        let (f, w) = corner90();
        let e = corner(
            "FilletSrf",
            &f,
            [5., 5., 0.],
            &w,
            [0., 5., 5.],
            Cut::Fillet(FilletCut::arc(20.0)),
        )
        .unwrap_err();
        assert!(e.contains("too large"), "{e}");
        let g2 = plane(&[[0., 0., 5.], [10., 0., 5.], [10., 10., 5.], [0., 10., 5.]]);
        let e = corner(
            "FilletSrf",
            &f,
            [5., 5., 0.],
            &g2,
            [5., 5., 5.],
            Cut::Fillet(FilletCut::arc(1.0)),
        )
        .unwrap_err();
        assert!(e.contains("parallel"), "{e}");
        let holed = json!({"kind": "planar_face", "loops": [[], []]});
        assert!(face_of("T", "t", &holed).unwrap_err().contains("holes"));
        let mut s = Sticky::default();
        option("FilletSrf", "Join=Yes", &mut s).unwrap();
        assert!(s.join);
        // BlendType selects the section kind; G2/G2Blend set the G2 section,
        // anything else still refuses by name.
        option("FilletSrf", "BlendType=G2", &mut s).unwrap();
        assert!(s.blend_g2);
        option("FilletSrf", "BlendType=G2Blend", &mut s).unwrap();
        assert!(s.blend_g2);
        option("FilletSrf", "BlendType=Arc", &mut s).unwrap();
        assert!(!s.blend_g2);
        assert!(option("FilletSrf", "BlendType=Deformable", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        // Extend works for FilletSrf; ChamferSrf has its own Extend and Split.
        option("FilletSrf", "Extend=Yes", &mut s).unwrap();
        assert!(s.extend && !s.chamfer_extend);
        // The prompt shows the actual sticky values, not hardcoded ones.
        option("FilletSrf", "BlendType=G2Blend", &mut s).unwrap();
        let shown = prompt("FilletSrf", 0, &s);
        assert!(shown.contains("Extend=Yes"), "{shown}");
        assert!(shown.contains("BlendType=G2Blend"), "{shown}");
        option("ChamferSrf", "Split=Yes", &mut s).unwrap();
        option("ChamferSrf", "Extend", &mut s).unwrap();
        assert!(s.split && s.chamfer_extend);
        option("ChamferSrf", "Distances=2,3", &mut s).unwrap();
        assert_eq!(s.distances, [2.0, 3.0]);
        option("FilletSrf", "Radius 2.5", &mut s).unwrap();
        option("FilletSrf", "Trim=No", &mut s).unwrap();
        assert_eq!((s.radius, s.trim), (2.5, false));
    }

    /// BlendType=G2Blend: same contacts as the arc (setback 2), but the section
    /// poles are the quintic thirds along both contact segments.
    #[test]
    fn a_g2_blend_keeps_the_contacts_and_runs_in_quintic_thirds() {
        let (f, w) = corner90();
        let r = corner(
            "FilletSrf",
            &f,
            [5., 5., 0.],
            &w,
            [0., 5., 5.],
            Cut::Fillet(FilletCut {
                radius: 2.0,
                g2: true,
                extend: false,
                between: None,
            }),
        )
        .unwrap();
        let s = &r.face["data"]["faces"][0]["surface"];
        assert_eq!(s["degree_u"], 5);
        let poles: Vec<Vec<P3>> = serde_json::from_value(s["poles"].clone()).unwrap();
        assert_eq!(poles.len(), 6);
        let expect = [
            [2.0, 0.0, 0.0],
            [4.0 / 3.0, 0.0, 0.0],
            [2.0 / 3.0, 0.0, 0.0],
            [0.0, 0.0, 2.0 / 3.0],
            [0.0, 0.0, 4.0 / 3.0],
            [0.0, 0.0, 2.0],
        ];
        for (row, want) in poles.iter().zip(expect) {
            assert!(norm(sub(row[0], want)) < 1e-12, "{row:?} vs {want:?}");
            assert!(norm(sub(row[1], [want[0], 10.0, want[2]])) < 1e-12);
        }
        let weights: Vec<Vec<f64>> = serde_json::from_value(s["weights"].clone()).unwrap();
        assert!(weights.iter().flatten().all(|x| *x == 1.0));
        assert!((area(&r.trimmed[0]) - 80.0).abs() < 1e-9);
        assert!((area(&r.trimmed[1]) - 80.0).abs() < 1e-9);
    }

    /// Extend=Yes: the fillet runs to the longer surface's far edge (y=10 here),
    /// and each input is cut only over the span on its own surface.
    #[test]
    fn extend_yes_runs_to_the_longer_surface() {
        let f = plane(&[[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]]);
        let w = plane(&[[0., 0., 0.], [0., 5., 0.], [0., 5., 10.], [0., 0., 10.]]);
        let cut = Cut::Fillet(FilletCut {
            radius: 2.0,
            g2: false,
            extend: true,
            between: None,
        });
        let r = corner("FilletSrf", &f, [5., 5., 0.], &w, [0., 2., 5.], cut).unwrap();
        // Floor cut over its whole length (100 - 2*10), wall over its (50 - 2*5).
        assert!((area(&r.trimmed[0]) - 80.0).abs() < 1e-9);
        assert!((area(&r.trimmed[1]) - 40.0).abs() < 1e-9);
        // The fillet face ends at the floor's far edge, y=10.
        let poles: Vec<Vec<P3>> =
            serde_json::from_value(r.face["data"]["faces"][0]["surface"]["poles"].clone()).unwrap();
        assert!(norm(sub(poles[0][1], [2.0, 10.0, 0.0])) < 1e-9, "{poles:?}");
        assert!(norm(sub(poles[2][0], [0.0, 0.0, 2.0])) < 1e-9);
        // Contact spans that do not overlap at all still refuse, even extended.
        let far = plane(&[[0., 20., 0.], [0., 30., 0.], [0., 30., 10.], [0., 20., 10.]]);
        let e = corner("FilletSrf", &f, [5., 5., 0.], &far, [0., 25., 5.], cut).unwrap_err();
        assert!(e.contains("do not overlap"), "{e}");
    }

    #[test]
    fn a_moved_surface_is_read_at_its_place() {
        let a = json!({"kind": "planar_face", "xform": [1,0,0,3, 0,1,0,0, 0,0,1,0, 0,0,0,1],
            "loops": [[{"ctype": "polyline", "points": [[0,0,0],[1,0,0],[1,1,0],[0,0,0]]}]]});
        let f = face_of("T", "t", &a).unwrap();
        assert_eq!(f.pts[0], [3.0, 0.0, 0.0]);
        assert!(f.contains([3.6, 0.3, 0.0]) && !f.contains([0.6, 0.3, 0.0]));
    }
}

#[cfg(all(test, feature = "exact"))]
mod app_tests {
    use super::super::tests::{app, solid, typed};
    use super::*;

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
    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l == line)
    }
    fn bytes(g: &Geometry) -> Vec<u8> {
        let Geometry::Solid(s) = g else { panic!() };
        crate::exact::brep_bytes(s).unwrap()
    }
    fn area(g: &Geometry) -> f64 {
        extern "C" {
            fn narwhal_geometry_core_mass_properties_v1(
                input: *const u8,
                len: usize,
                solid: u32,
                out: *mut f64,
            ) -> i64;
        }
        let b = bytes(g);
        let mut out = [f64::NAN; 17];
        let st = unsafe {
            narwhal_geometry_core_mass_properties_v1(b.as_ptr(), b.len(), 0, out.as_mut_ptr())
        };
        assert_eq!(st, 0);
        out[1]
    }
    fn kinds(g: &Geometry) -> [u64; 11] {
        crate::exact::inspect_brep(&bytes(g)).unwrap().kinds
    }

    /// Two 10x10 planes at 90 degrees, r=2: ONE CYLINDER face of radius 2 and area
    /// 2 pi / 4 * 2 * 10 = 10 pi; the trimmed planes 80 each; ONE Undo record.
    #[test]
    fn fillet_srf_of_two_planes_is_one_exact_cylinder() {
        let mut a = setup();
        let n = undos(&a);
        typed(&mut a, "FilletSrf\nRadius=2\n5,5,0\n0,5,5\n");
        assert!(
            said(
                &a,
                "FilletSrf: 1 fillet surface created, both surfaces trimmed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3);
        let fillet = &objs[2].geometry;
        let k = kinds(fillet);
        assert_eq!(k[1], 1, "one CYLINDER face: {k:?}");
        assert_eq!(k.iter().sum::<u64>(), 1, "{k:?}");
        assert!((area(fillet) - 10.0 * std::f64::consts::PI).abs() < 1e-7);
        let Geometry::Solid(s) = fillet else { panic!() };
        let f = crate::exact::nearest_face_radius(s, [1.0, 5.0, 1.0])
            .unwrap()
            .unwrap();
        assert!((f.radius.unwrap() - 2.0).abs() < 1e-9, "{:?}", f.radius);
        for o in &objs[..2] {
            assert_eq!(kinds(&o.geometry)[0], 1, "a PLANE");
            assert!((area(&o.geometry) - 80.0).abs() < 1e-7);
        }
    }

    /// Distances 2,3: ONE PLANE face of area 10 sqrt(13); inputs 80 and 70.
    #[test]
    fn chamfer_srf_of_two_planes_is_one_exact_plane() {
        let mut a = setup();
        typed(&mut a, "ChamferSrf\nDistances=2,3\n5,5,0\n0,5,5\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        let k = kinds(&objs[2].geometry);
        assert_eq!((k[0], k.iter().sum::<u64>()), (1, 1), "{k:?}");
        assert!((area(&objs[2].geometry) - 10.0 * 13f64.sqrt()).abs() < 1e-7);
        assert!((area(&objs[0].geometry) - 80.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 70.0).abs() < 1e-7);
    }

    /// Extend=Yes on a long floor (y 0..10) and a short wall (y 0..5): the bevel spans
    /// the longer edge (area 10 * 2 sqrt 2, not 5 * 2 sqrt 2), still ONE PLANE; the floor
    /// is trimmed along all of it (80), the wall along its own length (40).
    #[test]
    fn chamfer_extend_spans_the_longer_edge() {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, FLOOR);
        solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,5,0],[0,5,10],[0,0,10],[0,0,0]]}]]}"#,
        );
        let n = undos(&a);
        typed(
            &mut a,
            "ChamferSrf\nDistances=2\nExtend=Yes\n5,5,0\n0,2,5\n",
        );
        let objs = &a.scene.doc.objects;
        assert_eq!(
            (objs.len(), undos(&a)),
            (3, n + 1),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let k = kinds(&objs[2].geometry);
        assert_eq!((k[0], k.iter().sum::<u64>()), (1, 1), "{k:?}");
        assert!((area(&objs[2].geometry) - 20.0 * 2f64.sqrt()).abs() < 1e-7);
        assert!((area(&objs[0].geometry) - 80.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 40.0).abs() < 1e-7);
    }

    /// Split=Yes: each input becomes its kept side and its cut-off strip (floor 80 + 20,
    /// wall 70 + 30, all exact PLANEs) beside the bevel, in ONE Undo record.
    #[test]
    fn chamfer_split_keeps_both_pieces_of_each_input() {
        let mut a = setup();
        let n = undos(&a);
        typed(
            &mut a,
            "ChamferSrf\nDistances=2,3\nSplit=Yes\n5,5,0\n0,5,5\n",
        );
        assert!(
            said(
                &a,
                "ChamferSrf: 1 chamfer surface created, both surfaces split"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 5);
        let mut areas: Vec<f64> = objs.iter().map(|o| area(&o.geometry)).collect();
        for o in objs {
            assert_eq!(kinds(&o.geometry)[0], 1, "a PLANE");
        }
        areas.sort_by(f64::total_cmp);
        let want = [20.0, 30.0, 10.0 * 13f64.sqrt(), 70.0, 80.0];
        for (g, w) in areas.iter().zip(want) {
            assert!((g - w).abs() < 1e-7, "{areas:?}");
        }
    }

    /// Trim=No keeps the inputs (100 each) and adds one object.
    #[test]
    fn trim_no_keeps_the_inputs() {
        let mut a = setup();
        typed(&mut a, "ChamferSrf\nTrim=No\nDistances=2\n5,5,0\n0,5,5\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(&objs[0].geometry) - 100.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 100.0).abs() < 1e-7);
        assert!((area(&objs[2].geometry) - 20.0 * 2f64.sqrt()).abs() < 1e-7);
    }

    /// A short wall (y in 0..5) on a long floor: the floor keeps its full width past the
    /// fillet (area 100 - 2*5 = 90), the wall 50 - 10 = 40; the fillet is 5 pi.
    #[test]
    fn unequal_surfaces_leave_no_gap() {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, FLOOR);
        solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,5,0],[0,5,10],[0,0,10],[0,0,0]]}]]}"#,
        );
        typed(&mut a, "FilletSrf\nRadius=2\n5,5,0\n0,2,5\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(&objs[0].geometry) - 90.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 40.0).abs() < 1e-7);
        assert!((area(&objs[2].geometry) - 5.0 * std::f64::consts::PI).abs() < 1e-7);
    }

    /// BlendType=G2Blend: ONE exact quintic face (not a cylinder), the same
    /// contact setbacks and trimmed areas as the arc; its area is the exact
    /// quintic section length times the span, integrated here independently.
    #[test]
    fn a_g2_blend_is_one_exact_quintic_face() {
        let mut a = setup();
        typed(
            &mut a,
            "FilletSrf\nRadius=2\nBlendType=G2Blend\n5,5,0\n0,5,5\n",
        );
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        let fillet = &objs[2].geometry;
        let k = kinds(fillet);
        assert_eq!(k.iter().sum::<u64>(), 1, "one face: {k:?}");
        assert_eq!(k[1], 0, "a G2 blend is not a CYLINDER: {k:?}");
        let section = narwhal_pure_core::surface_fillet::g2_section(
            [2.0, 0.0, 0.0],
            [0.0; 3],
            [0.0, 0.0, 2.0],
        )
        .unwrap();
        // Simpson integration of |c'(t)| over the section, times the span 10.
        let steps = 2000usize;
        let mut length = 0.0f64;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let d = section.derivative(t);
            let speed = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let weight = if i == 0 || i == steps {
                1.0
            } else if i % 2 == 1 {
                4.0
            } else {
                2.0
            };
            length += weight * speed;
        }
        length /= 3.0 * steps as f64;
        assert!(
            (area(fillet) - 10.0 * length).abs() < 1e-4,
            "kernel area {} vs quintic {}",
            area(fillet),
            10.0 * length
        );
        assert!((area(&objs[0].geometry) - 80.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 80.0).abs() < 1e-7);
    }

    /// Extend=Yes on unequal surfaces: the fillet runs the floor's whole length
    /// (area 10 pi), the floor is cut over that span (80), the wall over its own (40).
    #[test]
    fn extend_yes_extends_the_fillet_to_the_longer_surface() {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, FLOOR);
        solid(
            &mut a,
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,5,0],[0,5,10],[0,0,10],[0,0,0]]}]]}"#,
        );
        typed(&mut a, "FilletSrf\nRadius=2\nExtend=Yes\n5,5,0\n0,2,5\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(&objs[0].geometry) - 80.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 40.0).abs() < 1e-7);
        assert!((area(&objs[2].geometry) - 10.0 * std::f64::consts::PI).abs() < 1e-7);
    }

    /// Trim=No keeps both FilletSrf inputs whole (100 each) and adds the fillet.
    #[test]
    fn fillet_trim_no_keeps_both_inputs_whole() {
        let mut a = setup();
        typed(&mut a, "FilletSrf\nTrim=No\nRadius=2\n5,5,0\n0,5,5\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(&objs[0].geometry) - 100.0).abs() < 1e-7);
        assert!((area(&objs[1].geometry) - 100.0).abs() < 1e-7);
        assert!((area(&objs[2].geometry) - 10.0 * std::f64::consts::PI).abs() < 1e-7);
    }

    /// Radius 20 is refused by name: the document is unchanged, no Undo record.
    #[test]
    fn an_oversize_radius_changes_nothing() {
        let mut a = setup();
        let n = undos(&a);
        let before: Vec<Vec<u8>> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| bytes(&o.geometry))
            .collect();
        typed(&mut a, "FilletSrf\nRadius=20\n5,5,0\n0,5,5\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("too large")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n);
        let after: Vec<Vec<u8>> = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| bytes(&o.geometry))
            .collect();
        assert_eq!(before, after);
    }

    /// The lateral face of a radius-3 cylinder on z in -5..10 (axis z), as ONE surface.
    fn cylinder_wall() -> String {
        for index in 1..4 {
            let j = format!(
                r#"{{"kind":"face","index":{index},"a":{{"kind":"cylinder","radius":3,"height":15,"xform":[1,0,0,0,0,1,0,0,0,0,1,-5,0,0,0,1]}}}}"#
            );
            let s = crate::exact::Source::Recipe(j.clone());
            if crate::exact::brep_bytes(&s)
                .ok()
                .and_then(|b| crate::exact::inspect_brep(&b).ok())
                .is_some_and(|i| i.kinds[1] == 1 && i.kinds.iter().sum::<u64>() == 1)
            {
                return j;
            }
        }
        panic!("no cylinder face");
    }
    const BIG_FLOOR: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0],[10,10,0],[-10,10,0],[-10,-10,0]]}]]}"#;

    /// #1588: a cylinder standing through a floor, r=1, picked on the floor outside it and
    /// on the wall above: the fillet is ONE exact TORUS face (tube 1 about a circle of
    /// radius 4 at z=1) whose area is the Pappus closed form 4 pi^2 - 2 pi; the floor keeps
    /// 400 - pi 4^2, the wall above 2 pi 3 (10 - 1); never facets; ONE Undo record.
    #[test]
    fn fillet_srf_of_a_plane_and_a_cylinder_is_one_exact_torus() {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, BIG_FLOOR);
        solid(&mut a, &cylinder_wall());
        let n = undos(&a);
        typed(&mut a, "FilletSrf\nRadius=1\n8,8,0\n0,3,6\n");
        assert!(
            said(
                &a,
                "FilletSrf: 1 fillet surface created, both surfaces trimmed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), n + 1);
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3);
        let pi = std::f64::consts::PI;
        let k = kinds(&objs[2].geometry);
        assert_eq!(
            (k[4], k.iter().sum::<u64>()),
            (1, 1),
            "one TORUS face: {k:?}"
        );
        assert!((area(&objs[2].geometry) - (4.0 * pi * pi - 2.0 * pi)).abs() < 1e-6);
        assert_eq!(kinds(&objs[0].geometry)[0], 1, "the floor stays a PLANE");
        assert!((area(&objs[0].geometry) - (400.0 - 16.0 * pi)).abs() < 1e-6);
        assert_eq!(kinds(&objs[1].geometry)[1], 1, "the wall stays a CYLINDER");
        assert!((area(&objs[1].geometry) - 2.0 * pi * 3.0 * 9.0).abs() < 1e-6);
        // Trim=No: the inputs stay as they were, only the torus is added.
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        typed(&mut a, "FilletSrf\nTrim=No\n8,8,0\n0,3,6\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert!((area(&objs[0].geometry) - 400.0).abs() < 1e-6);
        assert_eq!(kinds(&objs[2].geometry)[4], 1);
    }

    /// The OCCT route (a curved pair) builds only the G1 rolling-ball blend: BlendType=G2Blend,
    /// which only the planar route builds, is refused by name there and nothing changes.
    /// (Extend=Yes runs there: `fillet_srf_extend_on_a_plane_and_cylinder_is_the_full_torus`.)
    #[test]
    fn fillet_srf_of_a_curved_pair_refuses_g2() {
        let opt = "BlendType=G2Blend";
        {
            let mut a = app();
            a.ensure_authority().unwrap();
            solid(&mut a, BIG_FLOOR);
            solid(&mut a, &cylinder_wall());
            let n = undos(&a);
            typed(
                &mut a,
                &format!("FilletSrf\nRadius=1\n{opt}\n8,8,0\n0,3,6\n"),
            );
            assert!(
                a.hud
                    .cmd
                    .transcript()
                    .iter()
                    .any(|l| l.contains("not implemented yet for curved surfaces")),
                "{opt}: {:?}",
                a.hud.cmd.transcript()
            );
            assert_eq!(a.scene.doc.objects.len(), 2, "{opt}: nothing changed");
            assert_eq!(undos(&a), n, "{opt}: no Undo record");
        }
    }

    /// Join=Yes: the two trimmed planes and the CYLINDER fillet are ONE polysurface
    /// {PLANE:2, CYLINDER:1} of area 80 + 80 + 10 pi, in ONE Undo record.
    #[test]
    fn fillet_srf_join_makes_one_polysurface() {
        let mut a = setup();
        let n = undos(&a);
        typed(&mut a, "FilletSrf\nRadius=2\nJoin=Yes\n5,5,0\n0,5,5\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(objs.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert_eq!(undos(&a), n + 1);
        let k = kinds(&objs[0].geometry);
        assert_eq!((k[0], k[1], k.iter().sum::<u64>()), (2, 1, 3), "{k:?}");
        let i = crate::exact::inspect_brep(&bytes(&objs[0].geometry)).unwrap();
        assert_eq!(i.face_count, 3);
        assert!((area(&objs[0].geometry) - (160.0 + 10.0 * std::f64::consts::PI)).abs() < 1e-6);
    }

    /// A radius larger than the corner is refused by name on the OCCT route: nothing
    /// changes.
    #[test]
    fn fillet_srf_occt_refusals_change_nothing() {
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, BIG_FLOOR);
        solid(&mut a, &cylinder_wall());
        let n = undos(&a);
        typed(&mut a, "FilletSrf\nRadius=50\n8,8,0\n0,3,6\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("too large")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), a.scene.doc.objects.len()), (n, 2));
    }

    /// FilletSrf Extend=Yes (plane/plane): floor y 0..10, wall y 0..5. Without Extend
    /// the CYLINDER fillet runs along the overlap (area pi r/2 * 5); with Extend it runs
    /// along the LONGER edge (pi r/2 * 10 = 10 pi). The floor is trimmed to 8 x 10, the
    /// wall to 5 x 8 -- the shorter input itself is not extended. ONE Undo record.
    /// (Extend=No keeps the exact planar route, which trims the floor only where the
    /// fillet is: 80 + 10.)
    #[test]
    fn fillet_srf_extend_runs_along_the_longer_edge() {
        let pi = std::f64::consts::PI;
        let short_wall = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,5,0],[0,5,10],[0,0,10],[0,0,0]]}]]}"#;
        // Extend=No trims the floor only where the fillet is (no gap): 80 + 10.
        for (ext, want, floor) in [("No", 5.0 * pi, 90.0), ("Yes", 10.0 * pi, 80.0)] {
            let mut a = app();
            a.ensure_authority().unwrap();
            solid(&mut a, FLOOR);
            solid(&mut a, short_wall);
            let n = undos(&a);
            typed(
                &mut a,
                &format!("FilletSrf\nRadius=2\nExtend={ext}\n5,5,0\n0,2,5\n"),
            );
            let objs = &a.scene.doc.objects;
            assert_eq!(
                (objs.len(), undos(&a)),
                (3, n + 1),
                "{:?}",
                a.hud.cmd.transcript()
            );
            let k = kinds(&objs[2].geometry);
            assert_eq!((k[1], k.iter().sum::<u64>()), (1, 1), "one CYLINDER: {k:?}");
            assert!(
                (area(&objs[2].geometry) - want).abs() < 1e-6,
                "Extend={ext}"
            );
            let (fa, wa) = (area(&objs[0].geometry), area(&objs[1].geometry));
            assert!(
                (fa - floor).abs() < 1e-6,
                "Extend={ext}: floor {fa} wall {wa}"
            );
            assert!((wa - 40.0).abs() < 1e-6, "the wall is not extended: {wa}");
        }
    }

    /// FilletSrf Extend=Yes on a CURVED pair: a floor covering only y >= 0 cut by the
    /// radius-3 cylinder wall meets it along a half circle; OCCT's plain rolling ball
    /// cannot end on the floor's edge there, so Extend=No is refused by name (nothing
    /// changed). Extend enlarges the floor within its own plane, so the fillet is the FULL
    /// exact TORUS (Pappus 4 pi^2 - 2 pi) along the longer (cylinder) edge; the floor comes
    /// back cut to its own extent (200 - 8 pi), still ONE PLANE; the wall 2 pi 3 * 9.
    #[test]
    fn fillet_srf_extend_on_a_plane_and_cylinder_is_the_full_torus() {
        let pi = std::f64::consts::PI;
        let half_floor = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-10,0,0],[10,0,0],[10,10,0],[-10,10,0],[-10,0,0]]}]]}"#;
        let mut a = app();
        a.ensure_authority().unwrap();
        solid(&mut a, half_floor);
        solid(&mut a, &cylinder_wall());
        let n = undos(&a);
        typed(&mut a, "FilletSrf\nRadius=1\nExtend=No\n8,8,0\n0,3,6\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.ends_with("Nothing was changed.")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!((undos(&a), a.scene.doc.objects.len()), (n, 2));
        typed(&mut a, "FilletSrf\nExtend=Yes\n8,8,0\n0,3,6\n");
        let objs = &a.scene.doc.objects;
        assert_eq!(
            (objs.len(), undos(&a)),
            (3, n + 1),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let k = kinds(&objs[2].geometry);
        assert_eq!((k[4], k.iter().sum::<u64>()), (1, 1), "one TORUS: {k:?}");
        let t = area(&objs[2].geometry);
        assert!((t - (4.0 * pi * pi - 2.0 * pi)).abs() < 1e-6, "torus {t}");
        assert_eq!(kinds(&objs[0].geometry)[0], 1, "the floor stays one PLANE");
        let f = area(&objs[0].geometry);
        assert!((f - (200.0 - 8.0 * pi)).abs() < 1e-6, "floor {f}");
        let w = area(&objs[1].geometry);
        assert!((w - 2.0 * pi * 3.0 * 9.0).abs() < 1e-6, "wall {w}");
    }
}
