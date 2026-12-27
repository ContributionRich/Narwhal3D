//! SPDX-License-Identifier: GPL-3.0-or-later
//! MeshFromLines (#1506): one mesh from line segments that meet end to end. Each closed
//! region the segments bound becomes a face: three sides a triangle, four a quad (up to
//! `MaxSidesPerFace`). The mesh is added (and, with `DeleteInput=Yes`, the lines removed)
//! as ONE Undo step.
//!
//! MEASURED (help): line segments touching end to end forming closed regions; polylines
//! are not accepted; options MaxSidesPerFace and DeleteInput.
//! OURS: ends meet within the document's absolute tolerance; a region is a chordless
//! cycle of the segments with no other segment end inside it (so the outline around a
//! fan of triangles is no face); faces are wound alike across shared edges, the first of
//! each connected part facing world +Z where it can; MaxSidesPerFace above 4 is not
//! implemented yet; DeleteInput defaults to No; the wording.
use super::*;

const NAME: &str = "MeshFromLines";

/// MeshFromLines' options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    pub(super) max_sides: u32,
    pub(super) delete_input: bool,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            max_sides: 4,
            delete_input: false,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let yn = if self.delete_input { "Yes" } else { "No" };
        vec![
            format!("MaxSidesPerFace={}", self.max_sides),
            format!("DeleteInput={yn}"),
        ]
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        match option {
            "MaxSidesPerFace" => {
                let v = value.ok_or("MaxSidesPerFace: type 3 or 4")?;
                match v.trim().parse::<u32>() {
                    Ok(n @ 3..=4) => self.max_sides = n,
                    Ok(n) if n > 4 => {
                        return Err(format!(
                            "{NAME}: MaxSidesPerFace={n} (faces of more than 4 sides) is \
                             not implemented yet"
                        ))
                    }
                    _ => return Err("MaxSidesPerFace: type 3 or 4".into()),
                }
            }
            "DeleteInput" => match yes(value, self.delete_input) {
                Some(b) => self.delete_input = b,
                None => return Err("DeleteInput must be Yes or No".into()),
            },
            _ => {
                return Err(format!(
                    "{NAME}: the {option} option is not implemented yet"
                ))
            }
        }
        Ok(())
    }
}

/// The two ends of a single-span line, or None.
fn line_ends(c: &NurbsCurve) -> Option<[P3; 2]> {
    if c.order != 2 || c.cvs.len() != 8 {
        return None;
    }
    let at = |h: &[f64]| {
        let w = if c.rational { h[3] } else { 1.0 };
        [h[0] / w, h[1] / w, h[2] / w]
    };
    Some([at(&c.cvs[0..4]), at(&c.cvs[4..8])])
}

fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Newell's normal of a polygon (not normalized: twice the area).
fn newell(p: &[P3]) -> P3 {
    let mut n = [0.0; 3];
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

/// `q` strictly inside the planar polygon `p` (on its plane within `tol`).
fn inside(p: &[P3], q: P3, tol: f64) -> bool {
    let n = newell(p);
    let l = dot3(n, n).sqrt();
    if l < 1e-30 {
        return false;
    }
    let n = [n[0] / l, n[1] / l, n[2] / l];
    if p.iter().any(|v| dot3(sub3(*v, p[0]), n).abs() > tol) || dot3(sub3(q, p[0]), n).abs() > tol {
        return false;
    }
    // Project along the dominant normal axis and count crossings.
    let k = (0..3)
        .max_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs()))
        .unwrap_or(2);
    let (i, j) = ((k + 1) % 3, (k + 2) % 3);
    let mut wn = false;
    for e in 0..p.len() {
        let (a, b) = (p[e], p[(e + 1) % p.len()]);
        // On an edge (within tol): not strictly inside.
        let ab = sub3(b, a);
        let t = (dot3(sub3(q, a), ab) / dot3(ab, ab)).clamp(0.0, 1.0);
        let f = [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t];
        if dot3(sub3(q, f), sub3(q, f)).sqrt() <= tol {
            return false;
        }
        if (a[j] > q[j]) != (b[j] > q[j]) {
            let x = a[i] + (q[j] - a[j]) / (b[j] - a[j]) * (b[i] - a[i]);
            if x > q[i] {
                wn = !wn;
            }
        }
    }
    wn
}

/// The faces (vertex indices, wound alike) the edges bound, up to `max` sides.
pub(super) fn faces_of(
    vertices: &[P3],
    edges: &[[usize; 2]],
    max: u32,
    tol: f64,
) -> Vec<Vec<usize>> {
    let n = vertices.len();
    let mut adj = vec![std::collections::BTreeSet::new(); n];
    for e in edges {
        adj[e[0]].insert(e[1]);
        adj[e[1]].insert(e[0]);
    }
    let edge = |a: usize, b: usize| adj[a].contains(&b);
    let mut found: Vec<Vec<usize>> = Vec::new();
    for a in 0..n {
        for &b in adj[a].iter().filter(|b| **b > a) {
            for &c in adj[b].iter().filter(|c| **c > a && **c != b) {
                if edge(c, a) && b < c {
                    found.push(vec![a, b, c]);
                }
                if max < 4 {
                    continue;
                }
                for &d in adj[c].iter().filter(|d| **d > a && **d != b) {
                    if b < d && edge(d, a) && !edge(a, c) && !edge(b, d) {
                        found.push(vec![a, b, c, d]);
                    }
                }
            }
        }
    }
    found.retain(|f| {
        let p: Vec<P3> = f.iter().map(|i| vertices[*i]).collect();
        !(0..n).any(|v| !f.contains(&v) && inside(&p, vertices[v], tol))
    });
    orient(&mut found, vertices);
    found
}

/// Winds the faces alike across shared edges (BFS from the first of each part).
fn orient(faces: &mut [Vec<usize>], vertices: &[P3]) {
    let steps = |f: &[usize]| -> Vec<(usize, usize)> {
        (0..f.len()).map(|i| (f[i], f[(i + 1) % f.len()])).collect()
    };
    let mut done = vec![false; faces.len()];
    for seed in 0..faces.len() {
        if done[seed] {
            continue;
        }
        let p: Vec<P3> = faces[seed].iter().map(|i| vertices[*i]).collect();
        if newell(&p)[2] < -1e-12 {
            faces[seed].reverse();
        }
        done[seed] = true;
        let mut queue = std::collections::VecDeque::from([seed]);
        while let Some(f) = queue.pop_front() {
            let own = steps(&faces[f]);
            for g in 0..faces.len() {
                if done[g] {
                    continue;
                }
                let theirs = steps(&faces[g]);
                let same = theirs.iter().any(|s| own.contains(s));
                let opposite = theirs.iter().any(|(a, b)| own.contains(&(*b, *a)));
                if same || opposite {
                    if same {
                        faces[g].reverse();
                    }
                    done[g] = true;
                    queue.push_back(g);
                }
            }
        }
    }
}

impl App {
    pub(super) fn mesh_from_lines(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        match self.mesh_from_lines_of(ids, s) {
            Ok((lines, changed)) => {
                let named = |l: String| format!("{NAME}: {l}");
                let text: Vec<_> = lines.into_iter().map(named).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn mesh_from_lines_of(
        &mut self,
        ids: &[hd::Id],
        s: Session,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let tol = self.model_tolerance();
        let (mut vertices, mut edges, mut used) = (Vec::<P3>::new(), Vec::new(), Vec::new());
        let mut skipped = 0;
        let index = |p: P3, vertices: &mut Vec<P3>| -> usize {
            let near = |v: &P3| dot3(sub3(*v, p), sub3(*v, p)).sqrt() <= tol;
            match vertices.iter().position(near) {
                Some(i) => i,
                None => {
                    vertices.push(p);
                    vertices.len() - 1
                }
            }
        };
        for &id in ids {
            let ends = match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => line_ends(&c),
                _ => None,
            };
            let Some([a, b]) = ends else {
                skipped += 1;
                continue;
            };
            let (i, j) = (index(a, &mut vertices), index(b, &mut vertices));
            if i != j {
                let e = [i.min(j), i.max(j)];
                if !edges.contains(&e) {
                    edges.push(e);
                }
            }
            used.push(id);
        }
        let mut lines = Vec::new();
        if skipped > 0 {
            let are = if skipped == 1 {
                "object that is not a line segment"
            } else {
                "objects that are not line segments"
            };
            lines.push(format!("skipped {skipped} {are}"));
        }
        let faces = faces_of(&vertices, &edges, s.max_sides, tol);
        if faces.is_empty() {
            lines.push(format!(
                "the lines close no region of 3 to {} sides; nothing added",
                s.max_sides
            ));
            return Ok((lines, false));
        }
        // Only the vertices the faces use, in first-use order.
        let mut keep: Vec<usize> = Vec::new();
        for f in &faces {
            for v in f {
                if !keep.contains(v) {
                    keep.push(*v);
                }
            }
        }
        let at = |v: usize| keep.iter().position(|k| *k == v).expect("kept") as u32;
        let quads: Vec<[u32; 4]> = (faces.iter())
            .map(|f| match f[..] {
                [a, b, c] => [at(a), at(b), at(c), at(c)],
                [a, b, c, d] => [at(a), at(b), at(c), at(d)],
                _ => unreachable!("3 or 4 sides"),
            })
            .collect();
        let points: Vec<P3> = keep.iter().map(|v| vertices[*v]).collect();
        let archive =
            hd::build::mesh(&points, &quads).map_err(|e| e.message().trim().to_string())?;
        let shown = Geometry::Mesh {
            vertices: points,
            triangles: crate::app::meshcmds::drawn(&quads),
        };
        let remove: Vec<String> = if s.delete_input {
            used.iter().filter_map(|i| self.display_name(*i)).collect()
        } else {
            Vec::new()
        };
        let attrs = self.history.named(NAME, vec![None]);
        self.history.set_new_attrs(attrs, Vec::new());
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let added = self.history.replace(
            &mut self.scene.doc,
            &remove,
            vec![shown],
            crate::edit::DEFAULT_COLOR,
        );
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        added?;
        let tris = quads.iter().filter(|q| q[2] == q[3]).count();
        let faces_said = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        let mut done = format!(
            "added 1 mesh of {}: {}, {}",
            faces_said(quads.len(), "face"),
            faces_said(quads.len() - tris, "quad"),
            faces_said(tris, "triangle")
        );
        if s.delete_input {
            done += &format!("; deleted {}", faces_said(remove.len(), "line"));
        }
        lines.push(done);
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn run(a: &mut App, lines: &[&str]) -> String {
        for l in lines {
            typed(a, &format!("Line\n{l}\n"));
        }
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
        a.hud.cmd.message("before");
        typed(a, "MeshFromLines\n");
        assert!(a.crv_tool.is_none());
        said(a)
    }

    fn said(a: &App) -> String {
        let t = a.hud.cmd.transcript().join("\n");
        let after = t.rsplit("before\n").next().unwrap();
        let answer = |l: &&str| l.starts_with("MeshFromLines: ") && !l.contains("Make one mesh");
        after.lines().filter(answer).collect::<Vec<_>>().join("\n")
    }

    fn meshes(a: &App) -> Vec<(Vec<P3>, Vec<[u32; 3]>)> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Mesh {
                    vertices,
                    triangles,
                } => Some((vertices.clone(), triangles.clone())),
                _ => None,
            })
            .collect()
    }

    fn signed_area_z(v: &[P3], t: &[[u32; 3]]) -> f64 {
        let one = |t: &[u32; 3]| {
            let [a, b, c] = t.map(|i| v[i as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / 2.0
        };
        assert!(t.iter().all(|t| one(t) > 0.0), "every face faces +Z");
        t.iter().map(one).sum()
    }

    /// A 2x1 grid of unit squares (7 lines) is two quads, wound alike, in ONE Undo step;
    /// the lines stay.
    #[test]
    fn mesh_from_lines_two_quads_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let grid = [
            "0,0,0\n1,0,0",
            "1,0,0\n2,0,0",
            "2,0,0\n2,1,0",
            "2,1,0\n1,1,0",
            "1,1,0\n0,1,0",
            "0,1,0\n0,0,0",
            "1,0,0\n1,1,0",
        ];
        let n = a
            .history
            .authority
            .as_ref()
            .map_or(0, |x| x.doc.undo_count());
        let said = run(&mut a, &grid);
        assert_eq!(
            said,
            "MeshFromLines: added 1 mesh of 2 faces: 2 quads, 0 triangles"
        );
        let m = meshes(&a);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0.len(), 6);
        assert!((signed_area_z(&m[0].0, &m[0].1) - 2.0).abs() < 1e-12);
        assert_eq!(a.scene.doc.objects.len(), 8);
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        assert_eq!(undos, n + grid.len() + 1);
        typed(&mut a, "Undo\n");
        assert_eq!((meshes(&a).len(), a.scene.doc.objects.len()), (0, 7));
    }

    /// A square split by a diagonal is two triangles, not a quad; a fan around a centre
    /// point is three triangles, not the outline.
    #[test]
    fn mesh_from_lines_chords_and_fans() {
        let mut a = app();
        let split = [
            "0,0,0\n1,0,0",
            "1,0,0\n1,1,0",
            "1,1,0\n0,1,0",
            "0,1,0\n0,0,0",
            "0,0,0\n1,1,0",
        ];
        let said = run(&mut a, &split);
        assert_eq!(
            said,
            "MeshFromLines: added 1 mesh of 2 faces: 0 quads, 2 triangles"
        );
        let mut a = app();
        let fan = [
            "0,0,0\n4,0,0",
            "4,0,0\n2,3,0",
            "2,3,0\n0,0,0",
            "0,0,0\n2,1,0",
            "4,0,0\n2,1,0",
            "2,3,0\n2,1,0",
        ];
        let said = run(&mut a, &fan);
        assert_eq!(
            said,
            "MeshFromLines: added 1 mesh of 3 faces: 0 quads, 3 triangles"
        );
        let m = meshes(&a);
        assert!((signed_area_z(&m[0].0, &m[0].1) - 6.0).abs() < 1e-12);
    }

    /// The 12 edges of a cube close it: 6 quads wound alike (every edge crossed both ways).
    #[test]
    fn mesh_from_lines_closes_a_cube() {
        let c = |i: usize| [(i & 1) as f64, ((i >> 1) & 1) as f64, ((i >> 2) & 1) as f64];
        let mut edges = Vec::new();
        for i in 0..8usize {
            for bit in [1, 2, 4] {
                if i & bit == 0 {
                    let (p, q) = (c(i), c(i | bit));
                    edges.push(format!(
                        "{},{},{}\n{},{},{}",
                        p[0], p[1], p[2], q[0], q[1], q[2]
                    ));
                }
            }
        }
        let refs: Vec<&str> = edges.iter().map(String::as_str).collect();
        let mut a = app();
        let said = run(&mut a, &refs);
        assert_eq!(
            said,
            "MeshFromLines: added 1 mesh of 6 faces: 6 quads, 0 triangles"
        );
        let (v, t) = &meshes(&a)[0];
        let mut steps = std::collections::HashMap::new();
        for tri in t {
            for k in 0..3 {
                let (p, q) = (tri[k], tri[(k + 1) % 3]);
                *steps.entry((p, q)).or_insert(0) += 1;
            }
        }
        // Outer edges of the quads (not their diagonals) run once each way.
        let along = |p: u32, q: u32| {
            let d = sub3(v[p as usize], v[q as usize]);
            (dot3(d, d) - 1.0).abs() < 1e-12
        };
        for ((p, q), n) in &steps {
            if along(*p, *q) {
                assert_eq!((*n, steps.get(&(*q, *p))), (1, Some(&1)), "edge {p}-{q}");
            }
        }
    }

    /// Options: MaxSidesPerFace=3 makes no quads; DeleteInput=Yes removes the lines in the
    /// same step; what is no line is counted; more than 4 sides is not implemented yet.
    #[test]
    fn mesh_from_lines_options_and_skips() {
        let mut a = app();
        let square = [
            "0,0,0\n1,0,0",
            "1,0,0\n1,1,0",
            "1,1,0\n0,1,0",
            "0,1,0\n0,0,0",
        ];
        for l in square {
            typed(&mut a, &format!("Line\n{l}\n"));
        }
        typed(&mut a, "Circle\n5,5,0\n1\n");
        a.scene.selected.clear();
        a.hud.cmd.message("before");
        typed(&mut a, "MeshFromLines\n");
        assert_eq!(
            a.prompt(),
            "Select lines to mesh ( MaxSidesPerFace=4  DeleteInput=No ):"
        );
        typed(&mut a, "MaxSidesPerFace=5\n");
        assert!(a.hud.cmd.transcript().iter().any(
            |l| l.contains("MaxSidesPerFace=5 (faces of more than 4 sides) is not implemented yet")
        ));
        typed(&mut a, "MaxSidesPerFace=3\n");
        a.hud.cmd.message("before");
        a.scene.selected = (0..5).collect();
        typed(&mut a, "\n");
        assert_eq!(
            said(&a),
            "MeshFromLines: skipped 1 object that is not a line segment\n\
             MeshFromLines: the lines close no region of 3 to 3 sides; nothing added"
        );
        assert_eq!(a.scene.doc.objects.len(), 5);
        a.scene.selected.clear();
        a.hud.cmd.message("before");
        typed(&mut a, "MeshFromLines\n");
        typed(&mut a, "DeleteInput=Yes\n");
        a.scene.selected = (0..5).collect();
        typed(&mut a, "\n");
        assert_eq!(
            said(&a),
            "MeshFromLines: skipped 1 object that is not a line segment\n\
             MeshFromLines: added 1 mesh of 1 face: 1 quad, 0 triangles; deleted 4 lines"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        typed(&mut a, "Undo\n");
        assert_eq!((meshes(&a).len(), a.scene.doc.objects.len()), (0, 5));
    }
}
