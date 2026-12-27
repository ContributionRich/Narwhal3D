//! SPDX-License-Identifier: GPL-3.0-or-later
//! MeshPolyline (#1455): each selected closed polyline as a mesh of triangles on its own
//! vertices (`narwhal_pure_core::mesh_polyline`), all of one run as ONE Undo step. The
//! polylines stay.
//!
//! OURS: a polyline that cannot be meshed is named with the reason and the others are still
//! meshed; one inside another is reported, not cut out; the wording.
use super::*;
use narwhal_pure_core::mesh_polyline::{mesh_polyline, surrounds};

const NAME: &str = "MeshPolyline";

/// The corners of a closed polyline, the first one not repeated.
fn corners(c: &NurbsCurve) -> Option<Vec<P3>> {
    if c.order != 2 || !is_closed(c) {
        return None;
    }
    let at = |h: &[f64]| {
        let w = if c.rational { h[3] } else { 1.0 };
        [h[0] / w, h[1] / w, h[2] / w]
    };
    let mut p: Vec<P3> = c.cvs.chunks(4).map(at).collect();
    p.pop();
    Some(p)
}

impl App {
    pub(super) fn mesh_polylines(&mut self, ids: &[hd::Id]) -> Changed {
        match self.mesh_polylines_of(ids) {
            Ok((lines, changed)) => {
                let named = |l: String| format!("{NAME}: {l}");
                let text: Vec<_> = lines.into_iter().map(named).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn mesh_polylines_of(&mut self, ids: &[hd::Id]) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let tolerance = self.model_tolerance();
        let (mut lines, mut skipped, mut triangles) = (Vec::new(), 0, 0);
        let mut taken: Vec<(String, Vec<P3>)> = Vec::new();
        let (mut shown, mut archives) = (Vec::new(), Vec::new());
        for &id in ids {
            let points = match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => corners(&c),
                _ => None,
            };
            let Some(points) = points else {
                skipped += 1;
                continue;
            };
            let name = self.label_of(id);
            let mesh = match mesh_polyline(&points) {
                Ok(m) => m,
                Err(e) => {
                    lines.push(format!("'{name}' {}; not meshed", e.reason()));
                    continue;
                }
            };
            if mesh.off_plane > tolerance {
                lines.push(format!(
                    "'{name}' is not planar; meshed along its area normal"
                ));
            }
            let faces: Vec<[u32; 4]> = (mesh.triangles.iter())
                .map(|t| [t[0], t[1], t[2], t[2]])
                .collect();
            let archive = hd::build::mesh_with_vertex_normals(&points, &faces);
            archives.push(archive.map_err(|e| e.message().trim().to_string())?);
            triangles += faces.len();
            shown.push(Geometry::Mesh {
                vertices: points.clone(),
                triangles: mesh.triangles,
            });
            taken.push((name, points));
        }
        for (inner, p) in &taken {
            for (outer, q) in &taken {
                if inner != outer && surrounds(q, p, tolerance) {
                    lines.push(format!(
                        "'{inner}' lies inside '{outer}'; it is not cut out as a hole"
                    ));
                }
            }
        }
        if skipped > 0 {
            let are = if skipped == 1 {
                "object that is not a closed polyline"
            } else {
                "objects that are not closed polylines"
            };
            lines.push(format!("skipped {skipped} {are}"));
        }
        let n = shown.len();
        if n == 0 {
            lines.push("nothing added".into());
            return Ok((lines, false));
        }
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let added = self.add_named(NAME, shown, vec![None; n]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        added?;
        let es = if n == 1 { "" } else { "es" };
        lines.push(format!("added {n} mesh{es} of {triangles} triangles"));
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    const SQUARE: &str = "Polyline\n0,0,0\n1,0,0\n1,1,0\n0,1,0\n0,0,0";
    const L: &str = "Polyline\n5,0,0\n9,0,0\n9,1,0\n6,1,0\n6,3,0\n5,3,0\n5,0,0";

    /// What the command says with everything these lines draw selected.
    fn run(lines: &[&str]) -> (App, String) {
        let mut a = app();
        for l in lines {
            typed(&mut a, &format!("{l}\n"));
        }
        assert_eq!(a.scene.doc.objects.len(), lines.len());
        a.scene.selected = (0..lines.len() as u32).collect();
        a.hud.cmd.message("before");
        typed(&mut a, "MeshPolyline\n");
        assert!(a.crv_tool.is_none());
        let t = a.hud.cmd.transcript().join("\n");
        let said = t.rsplit("before\n").next().unwrap();
        let answer = |l: &&str| l.starts_with("MeshPolyline: ") && !l.contains("Make a mesh");
        let said = said.lines().filter(answer).collect::<Vec<_>>().join("\n");
        (a, said)
    }

    fn meshes(a: &App) -> Vec<(hd::Id, Vec<P3>, Vec<[u32; 3]>)> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Mesh {
                    vertices,
                    triangles,
                } => Some((hd::Id(o.id), vertices.clone(), triangles.clone())),
                _ => None,
            })
            .collect()
    }

    fn area(v: &[P3], t: &[[u32; 3]]) -> f64 {
        let one = |t: &[u32; 3]| {
            let [a, b, c] = t.map(|i| v[i as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / 2.0
        };
        assert!(t.iter().all(|t| one(t) > 0.0), "wound as the polyline");
        t.iter().map(one).sum()
    }

    /// Acceptance 1, 2 and 4: a square and a concave L, in one Undo step, stored with
    /// vertex normals.
    #[test]
    fn mesh_polyline_of_two_polylines_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let (mut a, said) = run(&[SQUARE, L]);
        assert_eq!(said, "MeshPolyline: added 2 meshes of 6 triangles");
        let m = meshes(&a);
        assert_eq!(m.iter().map(|m| m.2.len()).collect::<Vec<_>>(), [2, 4]);
        let square = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        assert_eq!(m[0].1, square);
        assert!((area(&m[0].1, &m[0].2) - 1.0).abs() < 1e-12);
        assert!((area(&m[1].1, &m[1].2) - 6.0).abs() < 1e-12);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let stored = hd::testing::mesh_parts(&doc.geometry_archive(m[1].0).unwrap()).unwrap();
        assert_eq!(stored.normals, vec![[0., 0., 1.]; 6]);
        let faces: Vec<_> = m[1].2.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
        assert_eq!(stored.faces, faces);
        typed(&mut a, "Undo\n");
        assert_eq!((meshes(&a).len(), a.scene.doc.objects.len()), (0, 2));
    }

    /// Acceptance 3: what is no closed polyline is counted, nothing is added.
    #[test]
    fn mesh_polyline_skips_open_and_curved() {
        let open = "Polyline\n0,0,0\n1,0,0\n1,1,0\n";
        let (a, said) = run(&[open]);
        assert_eq!(
            said,
            "MeshPolyline: skipped 1 object that is not a closed polyline\n\
             MeshPolyline: nothing added"
        );
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), 1);
        let (a, said) = run(&[open, "Circle\n9,9,0\n3", "Point\n1,1,0", SQUARE]);
        assert_eq!(
            said,
            "MeshPolyline: skipped 3 objects that are not closed polylines\n\
             MeshPolyline: added 1 mesh of 2 triangles"
        );
        assert_eq!(meshes(&a).len(), 1);
    }

    /// One that cannot be meshed is named, one inside another and one that is not planar are
    /// reported.
    #[test]
    fn mesh_polyline_says_what_is_special() {
        let crossing = "Polyline\n0,0,0\n4,4,0\n4,0,0\n0,3,0\n0,0,0";
        let around = "Polyline\n-1,-1,0\n3,-1,0\n3,3,0\n-1,3,0\n-1,-1,0";
        let bent = "Polyline\n20,0,0\n24,0,1\n24,4,0\n20,4,1\n20,0,0";
        let (a, said) = run(&[crossing, SQUARE, around, bent]);
        let names: Vec<String> = (a.scene.doc.objects.iter())
            .map(|o| a.label_of(hd::Id(o.id)))
            .collect();
        assert_eq!(
            said,
            format!(
                "MeshPolyline: '{}' crosses or touches itself; not meshed\n\
                 MeshPolyline: '{}' is not planar; meshed along its area normal\n\
                 MeshPolyline: '{}' lies inside '{}'; it is not cut out as a hole\n\
                 MeshPolyline: added 3 meshes of 6 triangles",
                names[0], names[3], names[1], names[2]
            )
        );
    }

    /// Without a selection the command asks.
    #[test]
    fn mesh_polyline_asks_for_polylines() {
        let mut a = app();
        typed(&mut a, &format!("{SQUARE}\n"));
        a.scene.selected.clear();
        typed(&mut a, "MeshPolyline\n");
        assert_eq!(a.prompt(), "Select closed polylines to mesh:");
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(meshes(&a).len(), 1);
    }
}
