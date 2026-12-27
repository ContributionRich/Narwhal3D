//! SPDX-License-Identifier: GPL-3.0-or-later
//! 3DFace (#1509): mesh faces from picked corners. Every three (Triangle) or four (Quad)
//! picks make a face of ONE new mesh; Enter adds it as one Undo step.
//!
//! MEASURED (help): creates mesh or SubD faces, standalone or appended to an existing
//! mesh; options Output (Mesh/SubD), Append, PolygonType (Triangle/Quad/Ngon), FromEdge.
//! OURS: Output=Mesh only -- Output=SubD, Append, PolygonType=Ngon and FromEdge are not
//! implemented yet; PolygonType defaults to Quad; a pick within the document's absolute
//! tolerance of an earlier corner is that corner (faces share it); corners of an unfinished
//! face are dropped at Enter and said so; the wording.
use super::*;

const NAME: &str = "3DFace";

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Session {
    pub(super) triangles: bool,
    pub(super) vertices: Vec<P3>,
    pub(super) faces: Vec<[u32; 4]>,
    /// The corners of the face being picked (indices into `vertices`).
    pub(super) corners: Vec<u32>,
}

impl Session {
    fn sides(&self) -> usize {
        if self.triangles {
            3
        } else {
            4
        }
    }

    pub(super) fn options(&self) -> Vec<String> {
        let kind = if self.triangles { "Triangle" } else { "Quad" };
        let mut o = vec![
            "Output=Mesh".to_string(),
            "Append".to_string(),
            format!("PolygonType={kind}"),
            "FromEdge".to_string(),
        ];
        if !self.corners.is_empty() {
            o.push("Undo".into());
        }
        o
    }

    pub(super) fn prompt(&self) -> String {
        let k = self.corners.len() + 1;
        format!(
            "Corner {k} of {} for face {}:",
            self.sides(),
            self.faces.len() + 1
        )
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let v = value.unwrap_or_default();
        match option {
            "PolygonType" if v.eq_ignore_ascii_case("Triangle") => self.triangles = true,
            "PolygonType" if v.eq_ignore_ascii_case("Quad") => self.triangles = false,
            "PolygonType" if v.eq_ignore_ascii_case("Ngon") => {
                return Err(format!("{NAME}: PolygonType=Ngon is not implemented yet"))
            }
            "PolygonType" => return Err("PolygonType: Triangle, Quad or Ngon".into()),
            "Output" if v.is_empty() || v.eq_ignore_ascii_case("Mesh") => {}
            "Output" => return Err(format!("{NAME}: Output={v} is not implemented yet")),
            "Undo" => {
                if self.corners.pop().is_none() {
                    return Err(format!("{NAME}: there is no corner to undo"));
                }
            }
            _ => {
                return Err(format!(
                    "{NAME}: the {option} option is not implemented yet"
                ))
            }
        }
        if self.corners.len() >= self.sides() {
            // Quad -> Triangle with three corners already picked: they are a face now.
            self.close_face();
        }
        Ok(())
    }

    fn close_face(&mut self) {
        let c = &self.corners;
        let f = if c.len() == 3 {
            [c[0], c[1], c[2], c[2]]
        } else {
            [c[0], c[1], c[2], c[3]]
        };
        self.faces.push(f);
        self.corners.clear();
    }

    /// One pick; a face completes when it has all its corners.
    pub(super) fn pick(&mut self, q: P3, tol: f64) -> Result<(), String> {
        let near = |v: &P3| (0..3).map(|k| (v[k] - q[k]).powi(2)).sum::<f64>().sqrt() <= tol;
        let i = match self.vertices.iter().position(near) {
            Some(i) => i as u32,
            None => {
                self.vertices.push(q);
                (self.vertices.len() - 1) as u32
            }
        };
        if self.corners.contains(&i) {
            return Err(format!("{NAME}: that corner is already part of this face"));
        }
        self.corners.push(i);
        if self.corners.len() == self.sides() {
            self.close_face();
        }
        Ok(())
    }
}

impl App {
    pub(super) fn face3d_point(&mut self, q: P3) -> Changed {
        let tol = self.model_tolerance();
        let r = self.crv_tool.as_mut().expect("running");
        match r.face3d.pick(q, tol) {
            Ok(()) => {
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_say(e, false),
        }
    }

    pub(super) fn face3d_finish(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let s = r.face3d.clone();
        if s.faces.is_empty() {
            return self.curve_tool_end(
                format!("{NAME}: no face was completed; nothing added"),
                false,
            );
        }
        // Only the corners the faces use.
        let mut keep: Vec<u32> = Vec::new();
        for f in &s.faces {
            for v in f {
                if !keep.contains(v) {
                    keep.push(*v);
                }
            }
        }
        let at = |v: u32| keep.iter().position(|k| *k == v).expect("kept") as u32;
        let faces: Vec<[u32; 4]> = s.faces.iter().map(|f| f.map(at)).collect();
        let points: Vec<P3> = keep.iter().map(|v| s.vertices[*v as usize]).collect();
        let archive = match hd::build::mesh(&points, &faces) {
            Ok(a) => a,
            Err(e) => {
                let e = e.message().trim().to_string();
                return self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false);
            }
        };
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let shown = Geometry::Mesh {
            vertices: points,
            triangles: crate::app::meshcmds::drawn(&faces),
        };
        let added = self.add_named("Mesh", vec![shown], vec![None]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        let n = faces.len();
        let mut msg = match added {
            Ok(_) => format!(
                "{NAME}: added 1 mesh of {n} face{}",
                if n == 1 { "" } else { "s" }
            ),
            Err(e) => return self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        };
        if !s.corners.is_empty() {
            msg += &format!(
                "; the unfinished face's {} corner(s) were dropped",
                s.corners.len()
            );
        }
        self.curve_tool_end(msg, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn mesh(a: &App) -> (Vec<P3>, Vec<[u32; 3]>) {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => (vertices.clone(), triangles.clone()),
            g => panic!("not a mesh: {g:?}"),
        }
    }

    /// Two quads sharing an edge are ONE mesh of 6 corners, added as ONE Undo step and
    /// stored as two quads.
    #[test]
    fn face3d_two_quads_share_corners() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "3DFace\n");
        assert_eq!(
            a.prompt(),
            "Corner 1 of 4 for face 1 ( Output=Mesh  Append  PolygonType=Quad  FromEdge ):"
        );
        typed(&mut a, "0,0,0\n1,0,0\n1,1,0\n0,1,0\n");
        assert!(
            a.prompt().starts_with("Corner 1 of 4 for face 2"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "1,0,0\n2,0,0\n2,1,0\n1,1,0\n\n");
        assert!(a.crv_tool.is_none());
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert_eq!(last, "3DFace: added 1 mesh of 2 faces");
        let (v, t) = mesh(&a);
        assert_eq!((v.len(), t.len()), (6, 4));
        let id = hd::Id(a.scene.doc.objects[0].id);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.mesh_face_counts(id).unwrap(), (0, 2));
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Triangles; Undo takes a corner back; an unfinished face is dropped and said so; the
    /// options that are not implemented say so.
    #[test]
    fn face3d_triangles_undo_and_refusals() {
        let mut a = app();
        typed(
            &mut a,
            "3DFace\nPolygonType=Triangle\n0,0,0\n5,5,5\nUndo\n1,0,0\n0,1,0\n",
        );
        typed(
            &mut a,
            "4,4,0\nOutput=SubD\nPolygonType=Ngon\nAppend\nFromEdge\n\n",
        );
        let t = a.hud.cmd.transcript();
        for said in [
            "3DFace: Output=SubD is not implemented yet",
            "3DFace: PolygonType=Ngon is not implemented yet",
            "3DFace: the Append option is not implemented yet",
            "3DFace: the FromEdge option is not implemented yet",
        ] {
            assert!(t.iter().any(|l| l == said), "{said}");
        }
        let last = t.last().cloned().unwrap();
        assert_eq!(
            last,
            "3DFace: added 1 mesh of 1 face; the unfinished face's 1 corner(s) were dropped"
        );
        let (v, tri) = mesh(&a);
        assert_eq!(v, [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]);
        assert_eq!(tri, [[0, 1, 2]]);
        typed(&mut a, "3DFace\n0,0,0\n\n");
        let last = a.hud.cmd.transcript().last().cloned().unwrap();
        assert_eq!(last, "3DFace: no face was completed; nothing added");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
