//! SPDX-License-Identifier: GPL-3.0-or-later
//! ShrinkWrap (#1885): one closed mesh wrapped around the selected objects; QuadRemesh
//! (#1883): each selected closed object as an all-quad mesh on its surface. Both are
//! `narwhal_pure_core::shrink_wrap` (surface nets on a distance field); ONE Undo step.
//!
//! MEASURED (reference help): ShrinkWrap takes surfaces, polysurfaces, meshes, point clouds
//! and points, with `TargetEdgeLength`, `Offset`, `SmoothingIterations` (0 disables),
//! `InflateVerticesAndPoints` (on by default for points and point clouds, off for the
//! others) and `DeleteInput`. QuadRemesh takes surfaces and meshes, with `TargetQuadCount`
//! (scale independent) or `TargetEdgeLength` (scale dependent).
//!
//! OURS: the options are typed on the command line (no dialog); TargetEdgeLength=Auto is
//! a fiftieth of the input's bounding-box diagonal; SmoothingIterations starts at 0 and
//! DeleteInput at No; TargetQuadCount starts at 2000 and gives the edge length
//! `sqrt(area / count)`. Surfaces are wrapped through their render mesh. Not implemented
//! yet: PolygonOptimization, FillHoles, ComputeVertexColors and Preview (ShrinkWrap);
//! AdaptiveSize, UseSurfaceEdges, Symmetry, GuideCurves, DetectHardEdges, ConvertToSubD
//! and Preview (QuadRemesh) -- each is offered and says so -- and remeshing an open object.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::shrink_wrap::{self as sw, Input, Options};

pub(super) const WRAP: &str = "ShrinkWrap";
pub(super) const REMESH: &str = "QuadRemesh";

/// Options offered that only answer "not implemented yet".
const WRAP_NOT_YET: [&str; 4] = [
    "PolygonOptimization",
    "FillHoles",
    "ComputeVertexColors",
    "Preview",
];
const REMESH_NOT_YET: [&str; 7] = [
    "AdaptiveSize",
    "UseSurfaceEdges",
    "Symmetry",
    "GuideCurves",
    "DetectHardEdges",
    "ConvertToSubD",
    "Preview",
];

fn not_yet(remesh: bool) -> &'static [&'static str] {
    if remesh {
        &REMESH_NOT_YET
    } else {
        &WRAP_NOT_YET
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    /// `None`: Auto.
    pub edge: Option<f64>,
    pub quad_count: u32,
    pub offset: f64,
    pub smoothing: u32,
    /// `None`: by the input (Yes for points only).
    pub inflate: Option<bool>,
    pub delete_input: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            edge: None,
            quad_count: 2000,
            offset: 0.0,
            smoothing: 0,
            inflate: None,
            delete_input: false,
        }
    }
}

impl Session {
    pub fn options(&self, remesh: bool) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let edge = self.edge.map_or("Auto".into(), py_format_g);
        let mut v = Vec::new();
        if remesh {
            // The one in force shows its value; the other is offered by name.
            match self.edge {
                Some(_) => v.extend(["TargetQuadCount".into(), format!("TargetEdgeLength={edge}")]),
                None => v.extend([
                    format!("TargetQuadCount={}", self.quad_count),
                    "TargetEdgeLength".into(),
                ]),
            }
        } else {
            v.push(format!("TargetEdgeLength={edge}"));
            v.push(format!("Offset={}", py_format_g(self.offset)));
            v.push(format!("SmoothingIterations={}", self.smoothing));
            let inflate = self.inflate.map_or("Auto", yn);
            v.push(format!("InflateVerticesAndPoints={inflate}"));
        }
        v.push(format!("DeleteInput={}", yn(self.delete_input)));
        v.extend(not_yet(remesh).iter().map(|o| o.to_string()));
        v
    }

    pub fn set(&mut self, remesh: bool, opt: &str, value: Option<String>) -> Result<(), String> {
        let name = if remesh { REMESH } else { WRAP };
        let is = |w: &str| opt.eq_ignore_ascii_case(w);
        let number = |what: &str| -> Result<f64, String> {
            let v = value.as_deref().map(str::trim).unwrap_or("");
            v.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("{name}: type {what}=<number>"))
        };
        if let Some(o) = not_yet(remesh).iter().find(|o| is(o)) {
            return Err(format!("{name}: {o} is not implemented yet"));
        }
        if is("DeleteInput") {
            self.delete_input = yes(value.clone(), self.delete_input)
                .ok_or(format!("{name}: DeleteInput must be Yes or No"))?;
        } else if is("TargetEdgeLength") {
            if value
                .as_deref()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("auto"))
            {
                self.edge = None;
                return Ok(());
            }
            let e = number("TargetEdgeLength")?;
            if e <= 0.0 {
                return Err(format!("{name}: TargetEdgeLength must be more than 0"));
            }
            self.edge = Some(e);
        } else if remesh && is("TargetQuadCount") {
            let c = number("TargetQuadCount")?;
            if !(1.0..=1e6).contains(&c) || c.fract() != 0.0 {
                return Err(format!(
                    "{name}: TargetQuadCount must be a whole number 1 to 1000000"
                ));
            }
            self.quad_count = c as u32;
            self.edge = None;
        } else if !remesh && is("Offset") {
            self.offset = number("Offset")?;
        } else if !remesh && is("SmoothingIterations") {
            let c = number("SmoothingIterations")?;
            if !(0.0..=1000.0).contains(&c) || c.fract() != 0.0 {
                return Err(format!(
                    "{name}: SmoothingIterations must be a whole number 0 to 1000"
                ));
            }
            self.smoothing = c as u32;
        } else if !remesh && is("InflateVerticesAndPoints") {
            if value
                .as_deref()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("auto"))
            {
                self.inflate = None;
                return Ok(());
            }
            let now = self.inflate.unwrap_or(false);
            self.inflate = Some(yes(value.clone(), now).ok_or(format!(
                "{name}: InflateVerticesAndPoints must be Yes, No or Auto"
            ))?);
        } else {
            return Err(format!("{name}: unknown option {opt}"));
        }
        Ok(())
    }
}

/// The triangles (welded) and points of one object, or why it cannot be taken.
struct Taken {
    vertices: Vec<P3>,
    triangles: Vec<[u32; 3]>,
    points: Vec<P3>,
}

fn bounds(points: impl Iterator<Item = P3>) -> Option<(P3, P3)> {
    let mut b: Option<(P3, P3)> = None;
    for p in points {
        let (lo, hi) = b.get_or_insert((p, p));
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    b
}

fn diagonal((lo, hi): (P3, P3)) -> f64 {
    (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt()
}

/// Edges of `triangles` used by one triangle only.
fn open_edges(triangles: &[[u32; 3]]) -> usize {
    let mut count = std::collections::HashMap::new();
    for t in triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *count.entry((a.min(b), a.max(b))).or_insert(0u32) += 1;
        }
    }
    count.values().filter(|&&c| c == 1).count()
}

impl App {
    fn wrap_taken(&self, id: hd::Id) -> Result<Option<Taken>, String> {
        let name = self.label_of(id);
        let tol = self.model_tolerance();
        let g = self
            .geometry_of(id)
            .ok_or_else(|| format!("'{name}' is gone"))?;
        let (v, t) = match &g {
            Geometry::Mesh {
                vertices,
                triangles,
            } => (vertices.clone(), triangles.clone()),
            Geometry::Point(p) => {
                return Ok(Some(Taken {
                    vertices: Vec::new(),
                    triangles: Vec::new(),
                    points: vec![*p],
                }))
            }
            Geometry::Points(p) => {
                return Ok(Some(Taken {
                    vertices: Vec::new(),
                    triangles: Vec::new(),
                    points: p.clone(),
                }))
            }
            Geometry::Brep { .. } | Geometry::Solid(_) => {
                let (lo, hi) = self.mesh_extent(id, &g)?;
                let fine = (diagonal((lo, hi)) * 1e-3).max(tol);
                super::mesh_convert::render_mesh(&name, &g, fine)?
            }
            _ => return Ok(None),
        };
        let (vertices, slot) = narwhal_pure_core::mesh_to_nurb::weld(&v, tol);
        let triangles = (t.iter())
            .map(|f| f.map(|i| slot[i as usize]))
            .filter(|[a, b, c]| a != b && b != c && a != c)
            .collect();
        Ok(Some(Taken {
            vertices,
            triangles,
            points: Vec::new(),
        }))
    }

    /// Adds `meshes` (each with the layer of its source) as ONE Undo step, deleting
    /// `sources` when asked.
    fn wrap_publish(
        &mut self,
        name: &str,
        meshes: Vec<(sw::Wrapped, Option<hd::Id>)>,
        sources: &[hd::Id],
        delete: bool,
    ) -> Result<(), String> {
        let (mut shown, mut archives, mut layers) = (Vec::new(), Vec::new(), Vec::new());
        for (w, layer) in meshes {
            let (archive, mesh) = super::mesh_prims::Mesh {
                vertices: w.vertices,
                faces: w.quads,
            }
            .stored()?;
            archives.push(archive);
            shown.push(mesh);
            layers.push(layer);
        }
        let remove: Vec<String> = if delete {
            (self.scene.doc.objects.iter())
                .filter(|o| sources.iter().any(|s| s.0 == o.id))
                .map(|o| o.id_string())
                .collect()
        } else {
            Vec::new()
        };
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let attrs = self.history.named(name, layers);
        self.history.set_new_attrs(attrs, Vec::new());
        let done = (self.history).replace(
            &mut self.scene.doc,
            &remove,
            shown,
            crate::edit::DEFAULT_COLOR,
        );
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        self.scene.rebuild();
        done.map(|_| ())
    }

    pub(super) fn shrink_wrap(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        let said = self.shrink_wrap_of(ids, s);
        let text = match said {
            Ok((l, changed)) => return self.curve_tool_end(format!("{WRAP}: {l}"), changed),
            Err(e) => format!("{WRAP}: {e}; nothing added"),
        };
        self.curve_tool_end(text, false)
    }

    fn shrink_wrap_of(&mut self, ids: &[hd::Id], s: Session) -> Result<(String, bool), String> {
        self.ensure_authority()?;
        let (mut vertices, mut triangles, mut points) = (Vec::new(), Vec::new(), Vec::new());
        let (mut used, mut skipped) = (Vec::new(), 0);
        for &id in ids {
            let Some(t) = self.wrap_taken(id)? else {
                skipped += 1;
                continue;
            };
            let base = vertices.len() as u32;
            vertices.extend(t.vertices);
            triangles.extend(t.triangles.iter().map(|f| f.map(|i| i + base)));
            points.extend(t.points);
            used.push(id);
        }
        let b = bounds(vertices.iter().chain(&points).copied())
            .ok_or("select surfaces, polysurfaces, meshes, point clouds or points")?;
        let edge = s.edge.unwrap_or_else(|| diagonal(b) / 50.0);
        let edge = if edge > 0.0 { edge } else { 1.0 };
        let inflate = s.inflate.unwrap_or(triangles.is_empty());
        let input = Input {
            vertices: &vertices,
            triangles: &triangles,
            points: &points,
        };
        let o = Options {
            edge,
            offset: s.offset,
            inflate,
            smoothing: s.smoothing,
        };
        let w = sw::wrap(input, o).map_err(|r| r.reason())?;
        let closed = sw::is_closed(&w.quads);
        let quads = w.quads.len();
        let layer = used.first().and_then(|id| self.layer_id_of(*id));
        self.wrap_publish(WRAP, vec![(w, layer)], &used, s.delete_input)?;
        let mut l = format!(
            "added 1 {}mesh of {quads} quads (edge length {})",
            if closed { "closed " } else { "" },
            py_format_g(edge)
        );
        if !closed {
            l += "; some of its edges meet more than two faces";
        }
        if skipped > 0 {
            l += &format!("; skipped {skipped} object(s) that cannot be wrapped");
        }
        if s.delete_input {
            l += "; inputs deleted";
        }
        Ok((l, true))
    }

    pub(super) fn quad_remesh(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        match self.quad_remesh_of(ids, s) {
            Ok((lines, changed)) => {
                let text: Vec<_> = lines
                    .into_iter()
                    .map(|l| format!("{REMESH}: {l}"))
                    .collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{REMESH}: {e}; nothing added"), false),
        }
    }

    fn quad_remesh_of(
        &mut self,
        ids: &[hd::Id],
        s: Session,
    ) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let (mut lines, mut made, mut used, mut skipped) = (Vec::new(), Vec::new(), Vec::new(), 0);
        for &id in ids {
            let t = match self.wrap_taken(id)? {
                Some(t) if !t.triangles.is_empty() => t,
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            let name = self.label_of(id);
            if open_edges(&t.triangles) > 0 {
                lines.push(format!(
                    "'{name}' is open; remeshing an open object is not implemented yet"
                ));
                continue;
            }
            let edge = s.edge.unwrap_or_else(|| {
                sw::edge_for_count(sw::area(&t.vertices, &t.triangles), s.quad_count)
            });
            let input = Input {
                vertices: &t.vertices,
                triangles: &t.triangles,
                points: &[],
            };
            let o = Options {
                edge,
                offset: 0.0,
                inflate: false,
                smoothing: 0,
            };
            match sw::wrap(input, o) {
                Ok(w) => {
                    lines.push(format!("'{name}' remeshed as {} quads", w.quads.len()));
                    made.push((w, self.layer_id_of(id)));
                    used.push(id);
                }
                Err(r) => lines.push(format!("'{name}': {}; not remeshed", r.reason())),
            }
        }
        if skipped > 0 {
            lines.push(format!(
                "skipped {skipped} object(s) that are not surfaces, polysurfaces or meshes"
            ));
        }
        if made.is_empty() {
            lines.push("nothing added".into());
            return Ok((lines, false));
        }
        let n = made.len();
        self.wrap_publish(REMESH, made, &used, s.delete_input)?;
        lines.push(format!("added {n} mesh{}", if n == 1 { "" } else { "es" }));
        Ok((lines, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// The stored faces (quads stay quads) of the last object.
    fn last_faces(a: &App) -> (Vec<P3>, Vec<[u32; 4]>) {
        let o = a.scene.doc.objects.last().unwrap();
        let doc = &a.history.authority.as_ref().unwrap().doc;
        doc.mesh_faces(hd::Id(o.id)).unwrap()
    }

    fn cube(a: &mut App) -> String {
        typed(
            a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,2,0\n2\n",
        );
        a.scene.selected.clear();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    /// A 2-unit mesh cube wraps in one closed quad mesh on its surface, as ONE Undo
    /// step; the cube stays (DeleteInput=No).
    #[test]
    fn shrink_wrap_of_a_mesh_cube_is_closed_quads_on_its_surface() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = cube(&mut a);
        let n = steps(&a);
        typed(
            &mut a,
            &format!("ShrinkWrap\nTargetEdgeLength=0.25\n{id}\n"),
        );
        assert!(
            said(&a).contains("ShrinkWrap: added 1 closed mesh of ")
                && said(&a).contains("quads (edge length 0.25)"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), steps(&a)), (2, n + 1));
        let (v, f) = last_faces(&a);
        assert!(f.iter().all(|q| q[2] != q[3]), "all quads");
        assert!(sw::is_closed(&f));
        for p in &v {
            let d = p.iter().map(|x| x.min(2.0 - x)).fold(f64::MAX, f64::min);
            assert!(d.abs() < 1e-6, "{p:?}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Offset moves the wrap out; points inflate; DeleteInput=Yes removes the inputs in
    /// the same Undo step.
    #[test]
    fn shrink_wrap_offset_points_and_delete_input() {
        let mut a = app();
        let id = cube(&mut a);
        typed(
            &mut a,
            &format!("ShrinkWrap\nTargetEdgeLength=0.25\nOffset=0.5\n{id}\n"),
        );
        let (v, _) = last_faces(&a);
        for p in &v {
            let c = p.map(|x| x.clamp(0.0, 2.0));
            let d = (0..3).map(|k| (p[k] - c[k]).powi(2)).sum::<f64>().sqrt();
            assert!((d - 0.5).abs() < 1e-6, "{d}");
        }
        let mut b = app();
        typed(&mut b, "Point\n0,0,0\n");
        typed(&mut b, "Point\n0.5,0,0\n");
        let n = steps(&b);
        let (p, q) = (
            b.scene.doc.objects[0].id_string(),
            b.scene.doc.objects[1].id_string(),
        );
        typed(
            &mut b,
            &format!("ShrinkWrap\nTargetEdgeLength=0.1\nOffset=0.2\nDeleteInput=Yes\n{p} {q}\n"),
        );
        assert!(said(&b).contains("closed mesh"), "{}", said(&b));
        assert!(said(&b).contains("inputs deleted"), "{}", said(&b));
        assert_eq!((b.scene.doc.objects.len(), steps(&b)), (1, n + 1));
        typed(&mut b, "Undo\n");
        assert_eq!(b.scene.doc.objects.len(), 2);
    }

    /// Refusals are named and change nothing.
    #[test]
    fn shrink_wrap_refusals_change_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        let id = a.scene.doc.objects[0].id_string();
        let n = steps(&a);
        typed(&mut a, &format!("ShrinkWrap\n{id}\n"));
        assert!(
            said(&a).contains("ShrinkWrap: select surfaces"),
            "{}",
            said(&a)
        );
        typed(&mut a, "Point\n3,3,3\n");
        let p = a.scene.doc.objects[1].id_string();
        typed(
            &mut a,
            &format!("ShrinkWrap\nInflateVerticesAndPoints=No\n{p}\n"),
        );
        assert!(
            said(&a).contains("need InflateVerticesAndPoints=Yes"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), steps(&a)), (2, n + 1));
    }

    /// Every option that is offered but not built says so by name, typed bare or with a
    /// value, and changes neither the options, the document nor the Undo list.
    #[test]
    fn unbuilt_options_are_offered_and_say_not_implemented_yet() {
        for (command, remesh) in [("ShrinkWrap", false), ("QuadRemesh", true)] {
            let listed: &[&str] = if remesh {
                &[
                    "AdaptiveSize",
                    "UseSurfaceEdges",
                    "Symmetry",
                    "GuideCurves",
                    "DetectHardEdges",
                    "ConvertToSubD",
                    "Preview",
                ]
            } else {
                &[
                    "PolygonOptimization",
                    "FillHoles",
                    "ComputeVertexColors",
                    "Preview",
                ]
            };
            let mut a = app();
            cube(&mut a);
            let (n, before) = (steps(&a), a.scene.doc.objects.clone());
            let offered = Session::default().options(remesh);
            typed(&mut a, &format!("{command}\n"));
            for o in listed {
                assert!(offered.iter().any(|x| x == o), "{command}: {o} not offered");
                for line in [o.to_string(), format!("{o}=Yes")] {
                    typed(&mut a, &format!("{line}\n"));
                    let last = a.hud.cmd.transcript().last().unwrap().clone();
                    assert!(
                        last.contains(&format!("{command}: {o} is not implemented yet")),
                        "{line}: {last}"
                    );
                }
            }
            let mut s = Session::default();
            for o in listed {
                assert!(s.set(remesh, o, Some("Yes".into())).is_err());
            }
            assert_eq!(s, Session::default());
            assert_eq!((steps(&a), &a.scene.doc.objects), (n, &before));
        }
    }

    /// QuadRemesh offers both targets, so either can be typed whichever is in force.
    #[test]
    fn quad_remesh_switches_between_edge_length_and_quad_count() {
        let mut a = app();
        let id = cube(&mut a);
        typed(&mut a, &format!("QuadRemesh\nTargetEdgeLength=0.5\n{id}\n"));
        let coarse = last_faces(&a).1.len();
        assert!(!said(&a).contains("unknown"), "{}", said(&a));
        typed(
            &mut a,
            &format!("QuadRemesh\nTargetEdgeLength=0.5\nTargetQuadCount=600\n{id}\n"),
        );
        let fine = last_faces(&a).1.len();
        assert!(coarse < 200 && fine >= 300, "{coarse} {fine}");
    }

    /// QuadRemesh: the cube becomes about TargetQuadCount quads, all on its surface,
    /// closed; an open plane is refused by name.
    #[test]
    fn quad_remesh_of_a_cube_and_an_open_plane() {
        let mut a = app();
        let id = cube(&mut a);
        let n = steps(&a);
        typed(
            &mut a,
            &format!("QuadRemesh\nTargetQuadCount=600\nDeleteInput=Yes\n{id}\n"),
        );
        assert!(
            said(&a).contains("QuadRemesh: added 1 mesh"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), steps(&a)), (1, n + 1));
        let (v, f) = last_faces(&a);
        assert!(sw::is_closed(&f) && f.iter().all(|q| q[2] != q[3]));
        assert!((300..=1200).contains(&f.len()), "{}", f.len());
        for p in &v {
            let d = p.iter().map(|x| x.min(2.0 - x)).fold(f64::MAX, f64::min);
            assert!(d.abs() < 1e-6, "{p:?}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "MeshPlane\n5,5,0\n7,7,0\n");
        let plane = a.scene.doc.objects.last().unwrap().id_string();
        let n = steps(&a);
        typed(&mut a, &format!("QuadRemesh\n{plane}\n"));
        assert!(
            said(&a).contains("is open; remeshing an open object is not implemented yet"),
            "{}",
            said(&a)
        );
        assert_eq!(steps(&a), n);
    }
}
