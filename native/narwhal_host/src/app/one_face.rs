// SPDX-License-Identifier: GPL-3.0-or-later
//! InsertPoint (#1789) and PatchSingleFace (#1791), NEW in the native host: one pick on a
//! mesh that changes its faces and moves no vertex (`narwhal_pure_core::mesh_insert`), in the
//! stored mesh, as ONE Undo step.
//!
//! OURS (reported):
//! - InsertPoint takes a click on a face or a typed point that lies on one within the
//!   document's tolerance. On a side of a face every face with that side is split, so the mesh
//!   stays welded; an unwelded seam is two sides, and only the picked one is split.
//! - The new vertex's normal, colour and texture data are interpolated.
//! - PatchSingleFace makes a triangle or a quad, the only faces a mesh here stores: a hole
//!   with more sides is refused, with a pointer to FillMeshHole.
use super::*;
use narwhal_pure_core::mesh_holes::{fill_hole, MAX_EDGES};
use narwhal_pure_core::mesh_insert::{insert_point, nearest_place, place_on, single_face, Place};

const INSERT: &str = "InsertPoint";
const PATCH: &str = "PatchSingleFace";

impl App {
    pub(super) fn insert_point_click(&mut self, x: f64, y: f64) -> Changed {
        let hit = self.view_camera(x, y).map(|c| c.ray(x, y)).and_then(|r| {
            let meshes = self.pickable_meshes();
            (meshes.into_iter())
                .filter_map(|(id, v, f)| {
                    let (k, t) = mesh_edit::ray_face(&v, &f, r.0, r.1)?;
                    let p = [0, 1, 2].map(|i| r.0[i] + t * r.1[i]);
                    Some((t, id, k, place_on(&v, &f[k], p)?.0))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
        });
        match hit {
            Some((_, id, face, place)) => self.insert_point_at(id, face, place),
            None => {
                let said = format!("{INSERT}: there is no mesh face under the cursor");
                self.curve_tool_say(said, false)
            }
        }
    }

    pub(super) fn insert_point_typed(&mut self, p: P3) -> Changed {
        let near = (self.pickable_meshes().into_iter())
            .filter_map(|(id, v, f)| {
                nearest_place(&v, &f, p).map(|(k, place, d)| (d, id, k, place))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match near {
            Some((d, id, face, place)) if d <= self.model_tolerance() => {
                self.insert_point_at(id, face, place)
            }
            _ => {
                let said = format!("{INSERT}: the point is not on a mesh face; pick another");
                self.curve_tool_say(said, false)
            }
        }
    }

    fn insert_point_at(&mut self, id: hd::Id, face: usize, place: Place) -> Changed {
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((mut v, f)) = doc.mesh_faces(id) else {
            return self.curve_tool_say(format!("{INSERT}: '{name}' cannot be read"), false);
        };
        let Some(new) = insert_point(&v, &f, face, place) else {
            let said = format!("{INSERT}: there is a vertex already; pick another point");
            return self.curve_tool_say(said, false);
        };
        let at = new.place;
        let archive = doc.mesh_archive_with_vertex(id, at.corners, at.weights, &new.faces);
        v.push(at.point(&v));
        let more = new.faces.len() - f.len();
        let said = format!(
            "{INSERT}: added a vertex and {} to '{name}'",
            count(more, "face")
        );
        self.one_face_made(INSERT, id, archive, (v, new.faces), said)
    }

    pub(super) fn patch_single_face(&mut self, id: hd::Id, e: [u32; 2]) -> Changed {
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().expect("read").doc;
        let Ok((v, mut f)) = doc.mesh_faces(id) else {
            return self.curve_tool_say(format!("{PATCH}: '{name}' cannot be read"), false);
        };
        let more = "one face with more than four sides is not implemented yet; use FillMeshHole";
        let why = match fill_hole(&v, &crate::app::meshcmds::drawn(&f), e) {
            Ok(Some(Ok(new))) => match single_face(&new) {
                Some(face) => {
                    f.push(face);
                    let archive = doc.mesh_archive_with_faces(id, &f);
                    let said = format!("{PATCH}: closed a hole of '{name}' with one face");
                    return self.one_face_made(PATCH, id, archive, (v, f), said);
                }
                None => format!("that hole has {} sides, and {more}", new.len() + 2),
            },
            Ok(Some(Err(Open::TooLong))) => {
                format!("that hole has more than {MAX_EDGES} sides, and {more}")
            }
            Ok(Some(Err(Open::Overlap))) => {
                "a face on that border would overlap others (an outline is no hole)".into()
            }
            Ok(None) => "that edge is not naked".into(),
            Err(_) => "the faces beside that hole disagree or share an edge with two others; \
                       try UnifyMeshNormals"
                .into(),
        };
        self.curve_tool_say(format!("{PATCH}: {why}; pick another"), false)
    }

    /// The changed mesh stored and shown; the command ends.
    fn one_face_made(
        &mut self,
        command: &str,
        id: hd::Id,
        archive: hd::Result<std::sync::Arc<[u8]>>,
        (vertices, faces): (Vec<P3>, Vec<Face>),
        said: String,
    ) -> Changed {
        let archive = match archive {
            Ok(a) => a,
            Err(e) => {
                let msg = format!("{command}: {}; nothing changed", e.message().trim());
                return self.curve_tool_end(msg, false);
            }
        };
        let shown = Geometry::Mesh {
            vertices,
            triangles: crate::app::meshcmds::drawn(&faces),
        };
        let names: Vec<String> = self.display_name(id).into_iter().collect();
        self.history.authority.as_mut().expect("read").pending_edits = vec![(id.0, archive)];
        let done = (self.history).modify_each(&mut self.scene.doc, &names, |_, g| {
            g.clone_from(&shown);
            Ok(())
        });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        self.scene.rebuild();
        match done {
            Ok(_) => self.curve_tool_end(said, true),
            Err(e) => self.curve_tool_end(format!("{command}: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{add, click_at, last, stored, CORNERS, FACES};
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn open(a: &App) -> usize {
        a.scene.doc.objects.len()
    }

    const SQUARE: [P3; 4] = [[0., 0., 0.], [4., 0., 0.], [4., 4., 0.], [0., 4., 0.]];

    #[test]
    fn insert_point_splits_a_quad_into_four_in_one_undo() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let id = add(&mut a, &SQUARE, &[[0, 1, 2, 3]]);
        a.scene.selected.clear();
        let steps = undos(&a);
        typed(&mut a, "InsertPoint\n");
        assert_eq!(a.prompt(), "Point on a mesh face:");
        click_at(&mut a, [9., 9., 0.]);
        assert_eq!(
            last(&a),
            "InsertPoint: there is no mesh face under the cursor"
        );
        typed(&mut a, "1,3,0.5\n");
        assert_eq!(
            last(&a),
            "InsertPoint: the point is not on a mesh face; pick another"
        );
        typed(&mut a, "4,4,0\n");
        assert_eq!(
            last(&a),
            "InsertPoint: there is a vertex already; pick another point"
        );
        assert_eq!((undos(&a), stored(&a, id).0.len()), (steps, 4));
        click_at(&mut a, [1., 3., 0.]);
        assert!(
            last(&a).starts_with("InsertPoint: added a vertex and 3 faces to"),
            "{}",
            last(&a)
        );
        assert!(a.crv_tool.is_none());
        let (v, f) = stored(&a, id);
        assert_eq!(f, [[0, 1, 4, 4], [1, 2, 4, 4], [2, 3, 4, 4], [3, 0, 4, 4]]);
        assert_eq!(v[..4], SQUARE);
        assert!(
            (0..3).all(|k| (v[4][k] - [1., 3., 0.][k]).abs() < 1e-6),
            "{v:?}"
        );
        let Geometry::Mesh {
            vertices,
            triangles,
        } = &a.scene.doc.objects[0].geometry
        else {
            panic!("a mesh");
        };
        assert_eq!((vertices.clone(), triangles.len()), (v, 4));
        assert_eq!(undos(&a), steps + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id), (SQUARE.to_vec(), vec![[0, 1, 2, 3]]));
    }

    #[test]
    fn insert_point_takes_a_typed_point_and_the_nearer_mesh() {
        let mut a = app();
        let low = add(&mut a, &SQUARE, &[[0, 1, 2, 3]]);
        let high = add(&mut a, &SQUARE.map(|p| [p[0], p[1], 2.]), &[[0, 1, 2, 3]]);
        typed(&mut a, "InsertPoint\n1,1,2\n");
        assert_eq!((stored(&a, low).1.len(), stored(&a, high).1.len()), (1, 4));
        assert_eq!(stored(&a, high).0[4], [1., 1., 2.]);
        let steps = undos(&a);
        typed(&mut a, "InsertPoint\n\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(undos(&a), steps);
    }

    #[test]
    fn patch_single_face_closes_a_box_and_refuses_other_edges() {
        let mut a = app();
        // The box without its top quad.
        let mut f = FACES.to_vec();
        let top = f.remove(1);
        let id = add(&mut a, &CORNERS, &f);
        a.scene.selected.clear();
        let steps = undos(&a);
        typed(&mut a, "PatchSingleFace\n");
        assert_eq!(a.prompt(), "Select a naked edge of the hole:");
        a.patch_single_face(id, [0, 1]);
        assert_eq!(
            last(&a),
            "PatchSingleFace: that edge is not naked; pick another"
        );
        assert_eq!((undos(&a), a.crv_tool.is_some()), (steps, true));
        click_at(&mut a, [1., 0., 4.]);
        assert!(
            last(&a).starts_with("PatchSingleFace: closed a hole of"),
            "{}",
            last(&a)
        );
        assert!(a.crv_tool.is_none());
        let (v, nf) = stored(&a, id);
        assert_eq!((v.as_slice(), nf.len()), (&CORNERS[..], 8));
        let mut new = nf[7];
        let turn = new.iter().position(|k| *k == top[0]).unwrap();
        new.rotate_left(turn);
        assert_eq!(new, top, "the quad that was there, facing out");
        assert!(mesh_edit::naked_edges(&nf).is_empty());
        assert_eq!((undos(&a), open(&a)), (steps + 1, 1));
        typed(&mut a, "Undo\n");
        assert_eq!(stored(&a, id).1, f);
    }

    #[test]
    fn patch_single_face_refuses_outlines_and_larger_holes_by_name() {
        let mut a = app();
        // A ring of quads round a hole with six sides, flat.
        let c = [[1., 0.], [2., 0.], [3., 1.], [2., 2.], [1., 2.], [0., 1.]];
        let ring = |s: f64| c.map(|p| [1.5 + s * (p[0] - 1.5), 1. + s * (p[1] - 1.), 0.]);
        let v = [ring(1.0), ring(2.0)].concat();
        let f: Vec<Face> = (0..6u32)
            .map(|i| [i + 6, (i + 1) % 6 + 6, (i + 1) % 6, i])
            .collect();
        let id = add(&mut a, &v, &f);
        let steps = undos(&a);
        typed(&mut a, "PatchSingleFace\n");
        a.patch_single_face(id, [0, 1]);
        assert_eq!(
            last(&a),
            "PatchSingleFace: that hole has 6 sides, and one face with more than four sides is \
             not implemented yet; use FillMeshHole; pick another"
        );
        a.patch_single_face(id, [6, 7]);
        assert!(last(&a).contains("an outline is no hole"), "{}", last(&a));
        assert_eq!((undos(&a), stored(&a, id).1), (steps, f));
    }

    /// The row the menu table gives each command is there and enabled.
    #[test]
    fn the_mesh_edit_menu_has_both_rows() {
        use narwhal_host_chrome::content::MenuRow;
        let mut a = app();
        a.enable_chrome().unwrap();
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let rows = &menus.iter().find(|(title, _)| title == "Mesh").unwrap().1;
        let rows = rows.iter().find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. } if label == "Mesh Edit" => Some(rows),
            _ => None,
        });
        let rows = rows.expect("the popup");
        for (key, label) in [
            ("insertpoint", "Insert Point"),
            ("patchsingleface", "Patch Single Face"),
        ] {
            let row = rows.iter().find(|r| r.label() == label);
            let Some(MenuRow::Item {
                command, enabled, ..
            }) = row
            else {
                panic!("no row {label}");
            };
            assert_eq!((command.as_deref(), *enabled), (Some(key), true));
        }
    }
}
