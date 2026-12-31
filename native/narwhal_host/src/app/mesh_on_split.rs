// SPDX-License-Identifier: GPL-3.0-or-later
//! PolylineOnMesh (#1648) and MeshSplit (#1654), child modules of `curves1` sharing its
//! running-tool state. The geometry is `narwhal_pure_core::mesh_path` and `mesh_split`.
//!
//! PolylineOnMesh: a mesh, then points on it (a click is the ray's hit on that mesh, a
//! typed point is moved onto it when within the model tolerance); between picks the
//! polyline follows the mesh. Enter adds ONE polyline (one Undo step), `Close` joins it back
//! to the start, `Undo` drops the last pick, Esc adds nothing.
//!
//! MeshSplit: meshes to split, Enter, then cutting meshes, Enter. Each split mesh is
//! replaced by its pieces in ONE Undo step; cutters that do not separate a mesh change
//! nothing and record nothing.
//!
//! Both are mesh commands: surfaces, polysurfaces and solids are refused by name (mesh them
//! first). Line and polyline cutters are extruded along the active CPlane's Z (MEASURED,
//! help MeshSplit) into the exact planar walls their segments sweep, so the cut follows
//! them exactly. OURS: curved cutting curves are not implemented yet and say so (their
//! wall would have to be approximated); IP and the options are not implemented yet.
use super::*;
use narwhal_pure_core::mesh_path::{polyline_on_mesh, PathRefused};
use narwhal_pure_core::mesh_split::split;

const POLY: &str = "PolylineOnMesh";
const SPLIT: &str = "MeshSplit";

type Tri = [u32; 3];

#[derive(Default)]
pub(super) struct OnMesh {
    /// The chosen mesh's vertices and triangles.
    mesh: Option<(Vec<P3>, Vec<Tri>)>,
    /// The picks (on the mesh) and the run on the mesh ending at each pick after the first.
    picks: Vec<P3>,
    runs: Vec<Vec<P3>>,
    close: bool,
}

impl OnMesh {
    pub(super) fn chosen(&self) -> bool {
        self.mesh.is_some()
    }

    pub(super) fn options(&self) -> Vec<String> {
        if self.mesh.is_none() {
            return Vec::new();
        }
        let mut o = vec![format!("Close={}", if self.close { "Yes" } else { "No" })];
        if !self.picks.is_empty() {
            o.push("Undo".into());
        }
        o
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (self.mesh.is_some(), self.picks.is_empty()) {
            (false, _) => "Select mesh to draw on:",
            (true, true) => "Start of polyline on mesh:",
            (true, false) => "Next point of polyline on mesh. Press Enter when done:",
        }
    }

    /// The polyline so far.
    pub(super) fn path(&self) -> Vec<P3> {
        let mut p: Vec<P3> = self.picks.first().copied().into_iter().collect();
        for r in &self.runs {
            p.extend(r.iter().skip(1));
        }
        p
    }

    pub(super) fn wires(&self) -> Vec<Vec<P3>> {
        let p = self.path();
        if p.len() >= 2 {
            vec![p]
        } else {
            Vec::new()
        }
    }
}

fn path_refused(e: PathRefused) -> &'static str {
    match e {
        PathRefused::OffMesh => "that point is not on the mesh",
        PathRefused::AlongNormal => "the two points lie along the mesh normal; pick another",
        PathRefused::NoPath => "the mesh does not join those two points",
    }
}

impl App {
    /// The mesh's vertices and triangles, or why the object is not one.
    fn mesh_of(&self, id: hd::Id) -> Result<(Vec<P3>, Vec<Tri>), String> {
        let name = self.label_of(id);
        match self.geometry_of(id) {
            Some(Geometry::Mesh { .. }) => {}
            None => return Err(format!("'{name}' is gone")),
            Some(_) => {
                return Err(format!(
                    "'{name}' is not a mesh; mesh commands take meshes (mesh it first with Mesh)"
                ))
            }
        }
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let (v, f) = a
            .doc
            .mesh_faces(id)
            .map_err(|e| e.message().trim().to_string())?;
        Ok((v, crate::app::meshcmds::drawn(&f)))
    }

    fn on_mesh(&mut self) -> &mut OnMesh {
        &mut self.crv_tool.as_mut().expect("running").on_mesh
    }

    /// PolylineOnMesh's object step.
    pub(super) fn polyline_on_mesh_object(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = *ids else {
            return self.curve_tool_say(format!("{POLY}: select one mesh"), false);
        };
        match self.mesh_of(id) {
            Ok(m) => {
                self.scene.selected.clear();
                self.on_mesh().mesh = Some(m);
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_say(format!("{POLY}: {e}"), false),
        }
    }

    /// A click once the mesh is chosen: the front-most hit of the ray on that mesh.
    pub(super) fn polyline_on_mesh_click(&mut self, x: f64, y: f64) -> Changed {
        let Some((o, d)) = self.view_camera(x, y).map(|c| c.ray(x, y)) else {
            return quiet();
        };
        let Some((v, t)) = self.on_mesh().mesh.clone() else {
            return quiet();
        };
        let hit = t
            .iter()
            .filter_map(|tri| {
                let at = |i: u32| v.get(i as usize).copied();
                crate::pick::ray_triangle(o, d, at(tri[0])?, at(tri[1])?, at(tri[2])?)
            })
            .min_by(f64::total_cmp);
        match hit {
            Some(s) => self.polyline_on_mesh_point([0, 1, 2].map(|i| o[i] + d[i] * s)),
            None => quiet(),
        }
    }

    /// A pick: on the mesh within the model tolerance, joined to the previous one along it.
    pub(super) fn polyline_on_mesh_point(&mut self, q: P3) -> Changed {
        let tol = self.model_tolerance();
        let s = self.on_mesh();
        let Some((v, t)) = s.mesh.as_ref() else {
            return quiet();
        };
        let on = narwhal_pure_core::mesh_path::closest_point(v, t, q);
        let Some(on) = on.filter(|h| h.distance <= tol) else {
            return self.curve_tool_say(format!("{POLY}: that point is not on the mesh"), false);
        };
        let Some(&last) = s.picks.last() else {
            s.picks.push(on.point);
            self.ask_curve_tool();
            return quiet();
        };
        match polyline_on_mesh(v, t, last, on.point, tol) {
            Ok(run) if run.len() >= 2 => {
                s.picks.push(on.point);
                s.runs.push(run);
                self.ask_curve_tool();
                quiet()
            }
            Ok(_) => self.curve_tool_say(format!("{POLY}: that is the previous point"), false),
            Err(e) => self.curve_tool_say(format!("{POLY}: {}", path_refused(e)), false),
        }
    }

    pub(super) fn polyline_on_mesh_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let s = self.on_mesh();
        match opt {
            "Close" => match yes(value, s.close) {
                Some(b) => {
                    s.close = b;
                    self.ask_curve_tool();
                    quiet()
                }
                None => self.curve_tool_say(format!("{POLY}: Close must be Yes or No"), false),
            },
            "Undo" => {
                s.picks.pop();
                s.runs.truncate(s.picks.len().saturating_sub(1));
                let left = s.picks.len();
                self.curve_tool_say(
                    format!("{POLY}: removed the last point ({left} left)"),
                    false,
                )
            }
            _ => self.curve_tool_say(
                format!("{POLY}: the {opt} option is not implemented yet"),
                false,
            ),
        }
    }

    /// Enter: the polyline (closed along the mesh with `Close=Yes`), ONE Undo step.
    pub(super) fn polyline_on_mesh_finish(&mut self) -> Changed {
        let tol = self.model_tolerance();
        let s = self.on_mesh();
        if s.picks.len() < 2 {
            return self.curve_tool_end(
                format!("{POLY}: pick at least two points; nothing added"),
                false,
            );
        }
        let mut path = s.path();
        if s.close {
            let (v, t) = s.mesh.as_ref().expect("chosen");
            let (from, to) = (*s.picks.last().expect("picked"), s.picks[0]);
            match polyline_on_mesh(v, t, from, to, tol) {
                Ok(run) => path.extend(run.iter().skip(1)),
                Err(e) => {
                    let e = path_refused(e);
                    return self.curve_tool_say(format!("{POLY}: cannot close: {e}"), false);
                }
            }
        }
        let curve = Geometry::Curve(crate::geom::polyline(&path));
        match self.add_named("Polyline", vec![curve], vec![None]) {
            Ok(_) => {
                let n = path.len();
                self.curve_tool_end(format!("{POLY}: added a polyline of {n} points"), true)
            }
            Err(e) => self.curve_tool_end(format!("{POLY}: {e}"), false),
        }
    }

    /// MeshSplit's object steps: the meshes to split, then the cutters.
    pub(super) fn mesh_split_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let first = self.crv_tool.as_ref().expect("running").set.is_empty();
        for &id in ids {
            if first || !matches!(self.geometry_of(id), Some(Geometry::Curve(_))) {
                if let Err(e) = self.mesh_of(id) {
                    return self.curve_tool_say(format!("{SPLIT}: {e}"), false);
                }
            } else if let Err(e) = self.cutting_polyline(id) {
                return self.curve_tool_say(format!("{SPLIT}: {e}"), false);
            }
        }
        self.scene.selected.clear();
        if first {
            self.crv_tool.as_mut().expect("running").set = ids.to_vec();
            self.ask_curve_tool();
            return quiet();
        }
        self.mesh_split_run(ids)
    }

    /// A cutting curve's points: a line or polyline (degree 1, not rational).
    fn cutting_polyline(&self, id: hd::Id) -> Result<Vec<P3>, String> {
        let name = self.label_of(id);
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return Err(format!("'{name}' is gone"));
        };
        let flat = c.order == 2 && c.cvs.chunks_exact(4).all(|h| h[3] == 1.0);
        if !flat {
            return Err(format!(
                "'{name}': cutting with curved curves is not implemented yet (lines and \
                 polylines cut)"
            ));
        }
        Ok(c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect())
    }

    fn mesh_split_run(&mut self, cutter_ids: &[hd::Id]) -> Changed {
        let targets = self.crv_tool.as_ref().expect("running").set.clone();
        let mut cutters = Vec::new();
        let mut curves = Vec::new();
        for &id in cutter_ids {
            if matches!(self.geometry_of(id), Some(Geometry::Curve(_))) {
                match self.cutting_polyline(id) {
                    Ok(p) => curves.push((id, p)),
                    Err(e) => return self.curve_tool_end(format!("{SPLIT}: {e}"), false),
                }
                continue;
            }
            match self.mesh_of(id) {
                Ok(m) => cutters.push((id, m)),
                Err(e) => return self.curve_tool_end(format!("{SPLIT}: {e}"), false),
            }
        }
        if !curves.is_empty() {
            // Walls reaching past every target vertex from every curve point.
            let mut reach = 1.0f64;
            for &id in &targets {
                if let Ok((v, _)) = self.mesh_of(id) {
                    for q in &v {
                        for (_, ps) in &curves {
                            for p in ps {
                                reach = reach.max(2.0 * dist(*p, *q));
                            }
                        }
                    }
                }
            }
            let dir = self.scene.camera().cplane[3];
            for (id, ps) in curves {
                match narwhal_pure_core::mesh_split::curtain(&ps, dir, reach) {
                    Some(m) => cutters.push((id, m)),
                    None => {
                        let name = self.label_of(id);
                        return self.curve_tool_end(
                            format!("{SPLIT}: '{name}' runs along the CPlane Z; nothing changed"),
                            false,
                        );
                    }
                }
            }
        }
        let mut remove = Vec::new();
        let mut shown = Vec::new();
        let mut archives = Vec::new();
        let mut layers = Vec::new();
        let mut lines = Vec::new();
        for &id in &targets {
            let (v, t) = match self.mesh_of(id) {
                Ok(m) => m,
                Err(e) => return self.curve_tool_end(format!("{SPLIT}: {e}"), false),
            };
            let mine: Vec<(Vec<P3>, Vec<Tri>)> = cutters
                .iter()
                .filter(|(c, _)| *c != id)
                .map(|(_, m)| m.clone())
                .collect();
            let Some(pieces) = split(&v, &t, &mine) else {
                continue;
            };
            let name = self.label_of(id);
            lines.push(format!(
                "{SPLIT}: '{name}' split into {} pieces",
                pieces.len()
            ));
            let Some(shown_name) = self.display_name(id) else {
                continue;
            };
            remove.push(shown_name);
            for p in pieces {
                let quads: Vec<[u32; 4]> = p
                    .triangles
                    .iter()
                    .map(|t| [t[0], t[1], t[2], t[2]])
                    .collect();
                match hd::build::mesh(&p.vertices, &quads) {
                    Ok(a) => archives.push(a),
                    Err(e) => {
                        let e = e.message().trim().to_string();
                        return self
                            .curve_tool_end(format!("{SPLIT}: {e}; nothing changed"), false);
                    }
                }
                shown.push(Geometry::Mesh {
                    vertices: p.vertices,
                    triangles: p.triangles,
                });
                layers.push(self.layer_id_of(id));
            }
        }
        if remove.is_empty() {
            return self.curve_tool_end(
                format!("{SPLIT}: the cutting objects do not split the meshes; nothing changed"),
                false,
            );
        }
        let attrs = self.history.named("Mesh", layers);
        self.history.set_new_attrs(attrs, Vec::new());
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let r = self.history.replace(
            &mut self.scene.doc,
            &remove,
            shown,
            crate::edit::DEFAULT_COLOR,
        );
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
            a.pending_attrs.clear();
        }
        self.scene.rebuild();
        match r {
            Ok(_) => self.curve_tool_end(lines.join("\n"), true),
            Err(e) => self.curve_tool_end(format!("{SPLIT}: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |x| x.doc.undo_count())
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn meshes(a: &App) -> Vec<(Vec<P3>, Vec<Tri>)> {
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

    fn last_points(a: &App) -> Vec<P3> {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Curve(c) => c
                .cvs
                .chunks(4)
                .map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
                .collect(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// A flat mesh, two picks: a straight 2-point polyline on it, ONE Undo step; Undo of a
    /// pick removes it; Esc adds nothing.
    #[test]
    fn polyline_on_mesh_plane_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=4\n0,0,0\n4,4,0\n");
        let n = a.scene.doc.objects.len();
        a.scene.selected = vec![0];
        typed(&mut a, "PolylineOnMesh\n");
        assert_eq!(a.prompt(), "Start of polyline on mesh ( Close=No ):");
        let before = undos(&a);
        typed(&mut a, "0.5,0.5,0\n2,2,0\nUndo\n3.5,1,0\n\n");
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{}", said(&a));
        assert_eq!(last_points(&a), vec![[0.5, 0.5, 0.0], [3.5, 1.0, 0.0]]);
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n);
        // Esc adds nothing.
        a.scene.selected = vec![0];
        typed(&mut a, "PolylineOnMesh\n0.5,0.5,0\n2,2,0\n");
        a.curve_tool_cancel();
        assert_eq!(a.scene.doc.objects.len(), n);
    }

    /// On a mesh box, picks on two adjacent sides bend over their shared edge; every vertex
    /// is on the mesh. A surface is refused by name.
    #[test]
    fn polyline_on_mesh_box_bends_and_refuses_surfaces() {
        let mut a = app();
        typed(&mut a, "MeshBox\n0,0,0\n2,3,0\n1\n1\n1\n1\n");
        let (v, t) = meshes(&a)[0].clone();
        a.scene.selected = vec![0];
        typed(&mut a, "PolylineOnMesh\n0.5,1,1\n2,2,0.4\n\n");
        let p = last_points(&a);
        assert_eq!(p.len(), 3, "{p:?} {}", said(&a));
        assert!(
            (p[1][0] - 2.0).abs() < 1e-9 && (p[1][2] - 1.0).abs() < 1e-9,
            "{p:?}"
        );
        for q in &p {
            let h = narwhal_pure_core::mesh_path::closest_point(&v, &t, *q).unwrap();
            assert!(h.distance <= 1e-9, "{q:?}");
        }
        typed(&mut a, "Plane\n5,5,0\n6,6,0\n");
        let k = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![k];
        typed(&mut a, "PolylineOnMesh\n");
        assert!(
            said(&a).contains("is not a mesh; mesh commands take meshes"),
            "{}",
            said(&a)
        );
    }

    /// A polyline cutter is extruded along the CPlane Z: an L-shaped polyline above a
    /// 3x3 mesh plane cuts off its corner exactly (the corner piece is 1 x 1.5); a curved
    /// cutter is refused by name and changes nothing.
    #[test]
    fn mesh_split_by_a_polyline_along_the_cplane_z() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=3\nYCount=3\n0,0,0\n3,3,0\n");
        typed(&mut a, "Polyline\n-1,1.5,7\n1,1.5,7\n1,-1,7\n\n");
        typed(&mut a, "Circle\n1.5,1.5,4\n1\n");
        let (n, before) = (a.scene.doc.objects.len(), undos(&a));
        assert_eq!(n, 3, "{}", said(&a));
        let area0 = {
            let m = meshes(&a);
            narwhal_pure_core::mesh_split::area(&m[0].0, &m[0].1)
        };
        a.scene.selected = vec![0];
        typed(&mut a, "MeshSplit\n");
        a.scene.selected = vec![2];
        typed(&mut a, "\n");
        assert!(
            said(&a).contains("cutting with curved curves is not implemented yet"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, before));
        a.scene.selected = vec![1];
        typed(&mut a, "\n");
        assert!(said(&a).contains("split into 2 pieces"), "{}", said(&a));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n + 1, before + 1));
        let mut areas: Vec<f64> = meshes(&a)
            .iter()
            .map(|(v, t)| narwhal_pure_core::mesh_split::area(v, t))
            .collect();
        areas.sort_by(f64::total_cmp);
        assert!((areas[0] - 1.5).abs() < 1e-9, "{areas:?}");
        assert!((areas[0] + areas[1] - area0).abs() < 1e-9, "{areas:?}");
    }

    /// A mesh plane split by a thin mesh box standing across it (two cutting walls):
    /// three pieces, areas summing to the original, ONE Undo step that restores it; a
    /// cutter that misses changes nothing and records nothing.
    #[test]
    fn mesh_split_plane_by_box() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=3\nYCount=3\n0,0,0\n3,3,0\n");
        typed(&mut a, "MeshBox\n1.3,-1,-1\n1.5,4,-1\n2\n1\n1\n1\n");
        typed(&mut a, "MeshBox\n10,10,10\n11,11,10\n1\n1\n1\n1\n");
        typed(&mut a, "Line\n0,0,5\n1,1,5\n");
        let m = meshes(&a);
        assert_eq!(m.len(), 3, "{}", said(&a));
        let area0 = narwhal_pure_core::mesh_split::area(&m[0].0, &m[0].1);
        let (n, before) = (a.scene.doc.objects.len(), undos(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "MeshSplit\n");
        assert_eq!(a.prompt(), "Select cutting objects. Press Enter when done:");
        // Misses: no change, no Undo record.
        a.scene.selected = vec![2];
        typed(&mut a, "\n");
        assert!(
            said(&a).contains("do not split the meshes; nothing changed"),
            "{}",
            said(&a)
        );
        assert!(a.crv_tool.is_none());
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, before));
        // Crosses: three pieces, the plane gone.
        a.scene.selected = vec![0];
        typed(&mut a, "MeshSplit\n");
        a.scene.selected = vec![1];
        typed(&mut a, "\n");
        assert!(said(&a).contains("split into 3 pieces"), "{}", said(&a));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n + 2, before + 1));
        let flat: Vec<f64> = meshes(&a)
            .iter()
            .filter(|(v, _)| v.iter().all(|p| p[2].abs() < 1e-12))
            .map(|(v, t)| narwhal_pure_core::mesh_split::area(v, t))
            .collect();
        assert_eq!(flat.len(), 3);
        assert!((flat.iter().sum::<f64>() - area0).abs() < 1e-9, "{flat:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n);
        let m = meshes(&a);
        let back = m
            .iter()
            .filter(|(v, _)| v.iter().all(|p| p[2].abs() < 1e-12))
            .count();
        assert_eq!(back, 1);
    }
}
