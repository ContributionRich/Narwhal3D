// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshIntersect (#1745): polylines where the selected meshes cross each other.
//!
//! Every triangle of one mesh is cut with every triangle of each other mesh: the crossing
//! is the stretch of the line common to both triangle planes that lies in both triangles,
//! from the exact edge-plane crossing points. Pieces that meet end to end are chained into
//! polylines (degree-1 curves; a chain that comes back to its start is closed), and corners
//! that lie straight between their neighbours are dropped. Faces lying in one plane with
//! each other are left out and counted (coplanar overlap is not implemented yet). OURS: the
//! curves go on the current layer, are selected, and are ONE Undo step.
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
    pub(super) fn mesh_intersect_command(&mut self, word: &str) -> Option<Changed> {
        if !word
            .trim_start_matches(['_', '-', '!'])
            .eq_ignore_ascii_case(NAME)
        {
            return None;
        }
        self.hud.cmd.set_last(NAME);
        let (msg, changed) = match self.mesh_intersect_selected() {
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

    fn mesh_intersect_selected(&mut self) -> Result<Option<String>, String> {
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
        let tol = doc.units().1.max(1e-9) * 1e-3;
        let (mut pieces, mut coplanar) = (Vec::new(), 0);
        for i in 0..meshes.len() {
            for j in i + 1..meshes.len() {
                let (p, c) = mesh_mesh(&meshes[i], &meshes[j]);
                pieces.extend(p);
                coplanar += c;
            }
        }
        let note = if coplanar > 0 {
            format!("; {coplanar} face pair(s) lying in one plane left out (coplanar overlap is not implemented yet)")
        } else {
            String::new()
        };
        if pieces.is_empty() {
            if coplanar > 0 {
                return Err(format!("no crossing found{note}"));
            }
            return Ok(None);
        }
        let runs = chain(&pieces, tol);
        let layer = doc.current_layer();
        let mut objects = Vec::new();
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
        Ok(Some(format!("{NAME}: {} curve(s) added{note}", runs.len())))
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
