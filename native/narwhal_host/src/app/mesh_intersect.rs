// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshIntersect (#1745): polylines where the selected meshes cross each other.
//!
//! Every triangle of one mesh is cut with every triangle of each other mesh: the crossing
//! is the stretch of the line common to both triangle planes that lies in both triangles,
//! from the exact edge-plane crossing points. Pieces that meet end to end are chained into
//! polylines (degree-1 curves; a chain that comes back to its start is closed), and corners
//! that lie straight between their neighbours are dropped. Faces lying in one plane with
//! each other are left out and counted with `CoplanarFaces=Drop`; `Polylines` adds the
//! outlines of the shared regions and `Meshes` the regions as one mesh (B38.11, MEASURED
//! meshintersect.htm; each region is a triangle clipped by the other, exactly).
//! `Tolerance=Auto|Literal` (MEASURED options; Auto is OURS: a thousandth of the document
//! tolerance). Self-crossings of one mesh are the separate MeshSelfIntersect command
//! (MEASURED "See also"; `mesh_cut`). OURS: the curves go on the current layer, are selected, and are ONE Undo step.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;

const NAME: &str = "MeshIntersect";
type P3 = [f64; 3];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn lerp(a: P3, b: P3, t: f64) -> P3 {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}
fn dist(a: P3, b: P3) -> f64 {
    dot(sub(a, b), sub(a, b)).sqrt()
}

/// Where triangle `t` meets the plane `(n, d)` (`dot(n, p) = d`): two points, or `None`.
fn cut(t: &[P3; 3], n: P3, d: f64, eps: f64) -> Option<[P3; 2]> {
    let s = t.map(|p| dot(n, p) - d);
    let s = s.map(|x| if x.abs() <= eps { 0.0 } else { x });
    if s.iter().all(|x| *x > 0.0) || s.iter().all(|x| *x < 0.0) {
        return None;
    }
    let mut pts: Vec<P3> = Vec::with_capacity(3);
    for i in 0..3 {
        let (a, b) = (i, (i + 1) % 3);
        if s[a] == 0.0 {
            pts.push(t[a]);
        }
        if s[a] * s[b] < 0.0 {
            pts.push(lerp(t[a], t[b], s[a] / (s[a] - s[b])));
        }
    }
    match pts.len() {
        2 => Some([pts[0], pts[1]]),
        3 => None, // the triangle lies in the plane
        _ => None, // touches at one corner only
    }
}

/// The segment where two triangles cross, `Err(())` when they lie in one plane.
pub fn tri_tri(a: &[P3; 3], b: &[P3; 3]) -> Result<Option<[P3; 2]>, ()> {
    let scale = a
        .iter()
        .chain(b)
        .flat_map(|p| p.iter())
        .fold(1.0_f64, |m, c| m.max(c.abs()));
    let eps = 1e-12 * scale;
    let na = cross(sub(a[1], a[0]), sub(a[2], a[0]));
    let nb = cross(sub(b[1], b[0]), sub(b[2], b[0]));
    if dot(na, na) == 0.0 || dot(nb, nb) == 0.0 {
        return Ok(None);
    }
    let (la, lb) = (dot(na, na).sqrt(), dot(nb, nb).sqrt());
    let (na, nb) = (na.map(|c| c / la), nb.map(|c| c / lb));
    let line = cross(na, nb);
    if dot(line, line).sqrt() <= 1e-12 {
        let off = (dot(nb, a[0]) - dot(nb, b[0])).abs();
        return if off <= eps { Err(()) } else { Ok(None) };
    }
    let Some(sa) = cut(a, nb, dot(nb, b[0]), eps) else {
        return Ok(None);
    };
    let Some(sb) = cut(b, na, dot(na, a[0]), eps) else {
        return Ok(None);
    };
    let t = |p: P3| dot(line, p);
    let (mut a0, mut a1) = (sa[0], sa[1]);
    if t(a0) > t(a1) {
        std::mem::swap(&mut a0, &mut a1);
    }
    let (mut b0, mut b1) = (sb[0], sb[1]);
    if t(b0) > t(b1) {
        std::mem::swap(&mut b0, &mut b1);
    }
    let lo = if t(a0) >= t(b0) { a0 } else { b0 };
    let hi = if t(a1) <= t(b1) { a1 } else { b1 };
    if t(hi) - t(lo) <= eps {
        return Ok(None);
    }
    Ok(Some([lo, hi]))
}

fn bbox(t: &[P3; 3]) -> [P3; 2] {
    let mut lo = t[0];
    let mut hi = t[0];
    for p in &t[1..] {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    [lo, hi]
}

/// The region two triangles lying in one plane share: triangle `b` clipped by the three
/// edges of `a` (Sutherland-Hodgman, in the plane), a convex polygon, or `None`.
pub fn coplanar_overlap(a: &[P3; 3], b: &[P3; 3]) -> Option<Vec<P3>> {
    let n = cross(sub(a[1], a[0]), sub(a[2], a[0]));
    if dot(n, n) == 0.0 {
        return None;
    }
    let mut poly: Vec<P3> = b.to_vec();
    for i in 0..3 {
        let (p, q) = (a[i], a[(i + 1) % 3]);
        // Inside: the side of the edge the triangle is on (counter-clockwise about `n`).
        let inward = cross(n, sub(q, p));
        let side = |x: P3| dot(inward, sub(x, p));
        let mut out = Vec::with_capacity(poly.len() + 1);
        for k in 0..poly.len() {
            let (s, e) = (poly[k], poly[(k + 1) % poly.len()]);
            let (ds, de) = (side(s), side(e));
            if ds >= 0.0 {
                out.push(s);
            }
            if (ds >= 0.0) != (de >= 0.0) {
                out.push(lerp(s, e, ds / (ds - de)));
            }
        }
        poly = out;
        if poly.len() < 3 {
            return None;
        }
    }
    let area = (1..poly.len() - 1)
        .map(|k| cross(sub(poly[k], poly[0]), sub(poly[k + 1], poly[0])))
        .fold([0.0; 3], |s, x| [s[0] + x[0], s[1] + x[1], s[2] + x[2]]);
    (dot(area, area).sqrt() > 0.0).then_some(poly)
}

/// The coplanar overlaps of two meshes as one welded triangle mesh (points within `tol`
/// are one vertex): `CoplanarFaces=Meshes`. Its naked edges are the overlaps' outlines.
pub fn coplanar_mesh(a: &[[P3; 3]], b: &[[P3; 3]], tol: f64) -> (Vec<P3>, Vec<[u32; 4]>) {
    let (mut v, mut f): (Vec<P3>, Vec<[u32; 4]>) = (Vec::new(), Vec::new());
    let at = |p: P3, v: &mut Vec<P3>| -> u32 {
        match v.iter().position(|q| dist(*q, p) <= tol) {
            Some(k) => k as u32,
            None => {
                v.push(p);
                (v.len() - 1) as u32
            }
        }
    };
    for ta in a {
        for tb in b {
            if !matches!(tri_tri(ta, tb), Err(())) {
                continue;
            }
            let Some(poly) = coplanar_overlap(ta, tb) else {
                continue;
            };
            let k: Vec<u32> = poly.iter().map(|p| at(*p, &mut v)).collect();
            for i in 1..k.len() - 1 {
                let t = [k[0], k[i], k[i + 1]];
                if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                    f.push([t[0], t[1], t[2], t[2]]);
                }
            }
        }
    }
    (v, f)
}

/// The crossing pieces of two triangle meshes, and how many face pairs lie in one plane.
pub fn mesh_mesh(a: &[[P3; 3]], b: &[[P3; 3]]) -> (Vec<[P3; 2]>, usize) {
    let bb: Vec<[P3; 2]> = b.iter().map(bbox).collect();
    let (mut out, mut coplanar) = (Vec::new(), 0);
    for ta in a {
        let ba = bbox(ta);
        for (tb, bx) in b.iter().zip(&bb) {
            if (0..3).any(|i| ba[1][i] < bx[0][i] || bx[1][i] < ba[0][i]) {
                continue;
            }
            match tri_tri(ta, tb) {
                Ok(Some(s)) => out.push(s),
                Ok(None) => {}
                Err(()) => coplanar += 1,
            }
        }
    }
    (out, coplanar)
}

/// The pieces chained end to end (ends within `tol` are one point), straight corners dropped.
pub fn chain(pieces: &[[P3; 2]], tol: f64) -> Vec<Vec<P3>> {
    let mut left: Vec<[P3; 2]> = pieces.to_vec();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let mut run = vec![first[0], first[1]];
        loop {
            let end = *run.last().expect("two");
            let start = run[0];
            if run.len() > 2 && dist(start, end) <= tol {
                break;
            }
            let found = left
                .iter()
                .position(|s| dist(s[0], end) <= tol || dist(s[1], end) <= tol);
            if let Some(k) = found {
                let s = left.swap_remove(k);
                run.push(if dist(s[0], end) <= tol { s[1] } else { s[0] });
                continue;
            }
            let back = left
                .iter()
                .position(|s| dist(s[0], start) <= tol || dist(s[1], start) <= tol);
            match back {
                Some(k) => {
                    let s = left.swap_remove(k);
                    run.insert(0, if dist(s[0], start) <= tol { s[1] } else { s[0] });
                }
                None => break,
            }
        }
        out.push(straightened(run, tol));
    }
    out
}

fn straightened(run: Vec<P3>, tol: f64) -> Vec<P3> {
    let mut out: Vec<P3> = Vec::with_capacity(run.len());
    for p in run {
        if out.last().is_some_and(|q| dist(*q, p) <= tol) {
            continue;
        }
        if out.len() >= 2 {
            let (a, b) = (out[out.len() - 2], out[out.len() - 1]);
            let ab = sub(b, a);
            let l = dot(ab, ab).sqrt();
            let off = dot(cross(ab, sub(p, a)), cross(ab, sub(p, a))).sqrt() / l;
            if off <= tol && dot(ab, sub(p, b)) > 0.0 {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

/// A polyline as an exact degree-1 NURBS curve archive.
pub(super) fn polyline_archive(points: &[P3]) -> hd::Result<std::sync::Arc<[u8]>> {
    let cv: Vec<f64> = points.iter().flatten().copied().collect();
    let knots: Vec<f64> = (0..points.len()).map(|k| k as f64).collect();
    hd::build::nurbs_curve(3, false, 2, points.len() as i32, &cv, &knots)
}

impl App {
    pub(super) fn mesh_intersect_command(&mut self, line: &str) -> Option<Changed> {
        let word = line.split_whitespace().next()?;
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        // MEASURED (meshintersect.htm): Tolerance=Auto|Literal, CoplanarFaces=
        // Drop|Polylines|Meshes. OURS defaults: Auto, Drop.
        let (mut literal, mut coplanar) = (false, 0usize);
        for (k, v) in super::mesh_extrude::options(line) {
            let pick = |names: &[&str]| names.iter().position(|n| n.eq_ignore_ascii_case(&v));
            if super::mesh_extrude::is_key(&k, "Tolerance") && pick(&["Auto", "Literal"]).is_some()
            {
                literal = pick(&["Auto", "Literal"]) == Some(1);
            } else if super::mesh_extrude::is_key(&k, "CoplanarFaces")
                && pick(&["Drop", "Polylines", "Meshes"]).is_some()
            {
                coplanar = pick(&["Drop", "Polylines", "Meshes"]).unwrap_or(0);
            } else {
                self.hud.cmd.message(format!(
                    "{NAME}: unknown option '{k}={v}' (Tolerance=Auto|Literal, \
                     CoplanarFaces=Drop|Polylines|Meshes); nothing added"
                ));
                self.sync();
                return Some(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
        }
        let (msg, changed) = match self.mesh_intersect_selected(literal, coplanar) {
            Ok(Some(m)) => (m, true),
            Ok(None) => (
                format!("{NAME}: the meshes do not intersect; nothing added"),
                false,
            ),
            Err(e) => (format!("{NAME}: {e}; nothing added"), false),
        };
        self.hud.cmd.message(msg);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: changed,
            geometry: changed,
        })
    }

    fn mesh_intersect_selected(
        &mut self,
        literal: bool,
        coplanar_out: usize,
    ) -> Result<Option<String>, String> {
        self.ensure_authority()?;
        let ids = self.selected_ids();
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut meshes: Vec<Vec<[P3; 3]>> = Vec::new();
        for o in &self.scene.doc.objects {
            if !ids.contains(&hd::Id(o.id)) || !matches!(o.geometry, Geometry::Mesh { .. }) {
                continue;
            }
            let (v, f) = doc
                .mesh_faces(hd::Id(o.id))
                .map_err(|e| e.message().trim().to_string())?;
            let tris = super::meshcmds::drawn(&f)
                .into_iter()
                .map(|t| t.map(|k| v[k as usize]))
                .collect();
            meshes.push(tris);
        }
        if meshes.len() < 2 {
            return Err("select two or more meshes".into());
        }
        // Literal: the document tolerance. Auto (OURS heuristic): a thousandth of it,
        // since mesh crossings come from exact plane cuts.
        let tol = if literal {
            doc.units().1.max(1e-9)
        } else {
            doc.units().1.max(1e-9) * 1e-3
        };
        let (mut pieces, mut coplanar) = (Vec::new(), 0);
        let mut overlap: Vec<(Vec<P3>, Vec<[u32; 4]>)> = Vec::new();
        for i in 0..meshes.len() {
            for j in i + 1..meshes.len() {
                let (p, c) = mesh_mesh(&meshes[i], &meshes[j]);
                pieces.extend(p);
                coplanar += c;
                if c > 0 && coplanar_out > 0 {
                    let m = coplanar_mesh(&meshes[i], &meshes[j], tol);
                    if !m.1.is_empty() {
                        overlap.push(m);
                    }
                }
            }
        }
        let layer = doc.current_layer();
        let mut objects = Vec::new();
        for (v, f) in &overlap {
            if coplanar_out == 2 {
                let bytes = hd::build::mesh(v, f).map_err(|e| e.message().to_string())?;
                objects.push(
                    doc.new_object(bytes, layer)
                        .map_err(|e| e.message().to_string())?,
                );
            } else {
                let outline: Vec<[P3; 2]> = super::mesh_extrude::naked_edges(f)
                    .into_iter()
                    .map(|[a, b]| [v[a as usize], v[b as usize]])
                    .collect();
                for r in chain(&outline, tol) {
                    let bytes = polyline_archive(&r).map_err(|e| e.message().to_string())?;
                    objects.push(
                        doc.new_object(bytes, layer)
                            .map_err(|e| e.message().to_string())?,
                    );
                }
            }
        }
        let extra = objects.len();
        if coplanar_out > 0 {
            coplanar = 0;
        }
        let note = if coplanar > 0 {
            format!("; {coplanar} face pair(s) lying in one plane left out (CoplanarFaces=Drop)")
        } else {
            String::new()
        };
        if pieces.is_empty() && extra == 0 {
            if coplanar > 0 {
                return Err(format!("no crossing found{note}"));
            }
            return Ok(None);
        }
        let runs = chain(&pieces, tol);
        for r in &runs {
            let bytes = polyline_archive(r).map_err(|e| e.message().to_string())?;
            objects.push(
                doc.new_object(bytes, layer)
                    .map_err(|e| e.message().to_string())?,
            );
        }
        let keep: Vec<[u8; 16]> = objects.iter().map(|o| o.id.0).collect();
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(NAME, |t| {
                for o in objects {
                    t.add_object(o)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = keep;
        let what = match (coplanar_out, extra) {
            (_, 0) => String::new(),
            (2, n) => format!("; {n} mesh(es) of coplanar overlap"),
            (_, n) => format!("; {n} coplanar overlap outline(s)"),
        };
        Ok(Some(format!(
            "{NAME}: {} curve(s) added{what}{note}",
            runs.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn quad(c: [P3; 4]) -> Vec<[P3; 3]> {
        vec![[c[0], c[1], c[2]], [c[0], c[2], c[3]]]
    }

    fn flat() -> [P3; 4] {
        [[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]]
    }

    fn upright() -> [P3; 4] {
        [
            [0., -0.5, -1.],
            [0., 0.5, -1.],
            [0., 0.5, 1.],
            [0., -0.5, 1.],
        ]
    }

    fn length(p: &[P3]) -> f64 {
        p.windows(2).map(|w| dist(w[0], w[1])).sum()
    }

    #[test]
    fn two_crossing_quads_meet_in_one_segment_of_length_one() {
        let (pieces, coplanar) = mesh_mesh(&quad(flat()), &quad(upright()));
        assert_eq!(coplanar, 0);
        let runs = chain(&pieces, 1e-9);
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].len(), 2, "one straight segment: {:?}", runs[0]);
        assert!(
            (length(&runs[0]) - 1.0).abs() < 1e-15,
            "{}",
            length(&runs[0])
        );
        for p in &runs[0] {
            assert_eq!((p[0], p[2]), (0.0, 0.0));
        }
    }

    #[test]
    fn apart_quads_do_not_intersect() {
        let moved = upright().map(|p| [p[0] + 5.0, p[1], p[2]]);
        assert!(mesh_mesh(&quad(flat()), &quad(moved)).0.is_empty());
        assert_eq!(
            mesh_mesh(&quad(flat()), &quad(flat())).1,
            4,
            "coplanar pairs counted"
        );
    }

    fn add(a: &mut App, c: [P3; 4]) {
        a.ensure_authority().unwrap();
        let v = c.to_vec();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&v, &[[0, 1, 2, 3]]).unwrap());
        let g = Geometry::Mesh {
            vertices: v,
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    #[test]
    fn mesh_intersect_in_the_app_adds_one_curve_in_one_undo() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add(&mut a, flat());
        add(&mut a, upright().map(|p| [p[0] + 5.0, p[1], p[2]]));
        a.scene.selected = vec![0, 1];
        let doc = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let steps = doc(&a);
        typed(&mut a, "MeshIntersect\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("do not intersect"), "{t}");
        assert_eq!(doc(&a), steps, "nothing recorded");
        add(&mut a, upright());
        a.scene.selected = vec![0, 2];
        let steps = doc(&a);
        typed(&mut a, "MeshIntersect\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("1 curve(s) added"), "{t}");
        assert_eq!(doc(&a), steps + 1, "one Undo step");
        let Geometry::Curve(c) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!()
        };
        assert_eq!((c.order, c.cvs.len()), (2, 8));
        let (p, q) = (
            [c.cvs[0], c.cvs[1], c.cvs[2]],
            [c.cvs[4], c.cvs[5], c.cvs[6]],
        );
        assert!((dist(p, q) - 1.0).abs() < 1e-15);
    }
}

#[cfg(test)]
mod coplanar_tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn quad(c: [P3; 4]) -> Vec<[P3; 3]> {
        vec![[c[0], c[1], c[2]], [c[0], c[2], c[3]]]
    }
    fn square(x0: f64) -> [P3; 4] {
        [
            [x0, 0., 0.],
            [x0 + 2., 0., 0.],
            [x0 + 2., 2., 0.],
            [x0, 2., 0.],
        ]
    }
    fn area(v: &[P3], f: &[[u32; 4]]) -> f64 {
        f.iter()
            .map(|t| {
                let c = cross(
                    sub(v[t[1] as usize], v[t[0] as usize]),
                    sub(v[t[2] as usize], v[t[0] as usize]),
                );
                dot(c, c).sqrt() / 2.0
            })
            .sum()
    }

    /// Two 2 x 2 squares in one plane, 1 apart: the shared region is 1 x 2, area 2, and its
    /// outline one closed polyline 6 long.
    #[test]
    fn coplanar_squares_share_a_one_by_two_region() {
        let (v, f) = coplanar_mesh(&quad(square(0.0)), &quad(square(1.0)), 1e-9);
        assert!((area(&v, &f) - 2.0).abs() < 1e-14, "{}", area(&v, &f));
        let outline: Vec<[P3; 2]> = super::super::mesh_extrude::naked_edges(&f)
            .into_iter()
            .map(|[a, b]| [v[a as usize], v[b as usize]])
            .collect();
        let runs = chain(&outline, 1e-9);
        assert_eq!(runs.len(), 1, "{runs:?}");
        let len: f64 = runs[0].windows(2).map(|w| dist(w[0], w[1])).sum();
        assert!((len - 6.0).abs() < 1e-14, "{len}");
        assert!(coplanar_overlap(&quad(square(0.0))[0], &quad(square(5.0))[0]).is_none());
    }

    fn add(a: &mut App, c: [P3; 4]) {
        a.ensure_authority().unwrap();
        let v = c.to_vec();
        a.history.authority.as_mut().unwrap().pending_archive =
            Some(hd::build::mesh(&v, &[[0, 1, 2, 3]]).unwrap());
        let g = Geometry::Mesh {
            vertices: v,
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
    }

    #[test]
    fn mesh_intersect_coplanar_faces_option() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        add(&mut a, square(0.0));
        add(&mut a, square(1.0));
        let n = |a: &App| a.scene.doc.objects.len();
        let last = |a: &App| a.hud.cmd.transcript().last().cloned().unwrap_or_default();
        a.scene.selected = vec![0, 1];
        typed(&mut a, "MeshIntersect\n");
        assert!(last(&a).contains("no crossing found"), "{}", last(&a));
        assert_eq!(n(&a), 2);
        a.scene.selected = vec![0, 1];
        typed(&mut a, "MeshIntersect CoplanarFaces=Polylines\n");
        assert!(
            last(&a).contains("1 coplanar overlap outline(s)"),
            "{}",
            last(&a)
        );
        assert!(matches!(
            a.scene.doc.objects[2].geometry,
            Geometry::Curve(_)
        ));
        a.scene.selected = vec![0, 1];
        typed(
            &mut a,
            "MeshIntersect CoplanarFaces=Meshes Tolerance=Literal\n",
        );
        assert!(
            last(&a).contains("1 mesh(es) of coplanar overlap"),
            "{}",
            last(&a)
        );
        assert!(matches!(
            a.scene.doc.objects[3].geometry,
            Geometry::Mesh { .. }
        ));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "MeshIntersect CoplanarFaces=Some\n");
        assert!(last(&a).contains("unknown option"), "{}", last(&a));
        assert_eq!(n(&a), 4);
    }
}
