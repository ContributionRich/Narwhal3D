// SPDX-License-Identifier: GPL-3.0-or-later
//! PolylineOnMesh (#1648) and MeshSplit (#1654), child modules of `curves1` sharing its
//! running-tool state. The geometry is `narwhal_pure_core::mesh_path` and `mesh_split`.
//!
//! PolylineOnMesh: a mesh, then points on it (a click is the ray's hit on that mesh, a
//! typed point is moved onto it when within the model tolerance); between picks the
//! polyline follows the mesh. Enter adds ONE polyline (one Undo step), `Close` joins it back
//! to the start, `Undo` drops the last pick, Esc adds nothing.
//!
//! MeshSplit: meshes to split, Enter, then cutting objects, Enter. Each split mesh is
//! replaced by its pieces in ONE Undo step; cutters that do not separate a mesh change
//! nothing and record nothing. What cuts:
//!
//! * a mesh, as it is;
//! * a line or polyline, as the exact planar walls its segments sweep along the active
//!   CPlane's Z (MEASURED, help MeshSplit), in any view; a segment along that Z is refused;
//! * a curved curve, as the wall it sweeps along the view direction of the active PARALLEL
//!   view, right through the mesh (OURS);
//! * a surface, polysurface or solid, through a render mesh of it. A flat one cuts exactly.
//!
//! The edges of a mesh are straight, so a curved cut is made of chords. That route is named
//! `approx` and its largest distance from the curve or the surface is measured and reported.
//!
//! Both are mesh commands: surfaces, polysurfaces and solids to draw on or to split are
//! refused by name (mesh them first). OURS: the wording; the chords lie within the model
//! tolerance of the curve; the render mesh is asked to lie within 1/10000 of the object's
//! bounding-box diagonal, or within the model tolerance where that is more; a perspective
//! view is not implemented for curved curves; a build without the exact kernel does not cut with
//! polysurfaces (their faces would be meshed apart, with slits between them).
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_path::{polyline_on_mesh, PathRefused};
use narwhal_pure_core::mesh_split::{curtain, split_and_cuts, wall, Cut, Split};
use narwhal_pure_core::nearest::{closest_on_nurbs_surface, Nurbs};

const POLY: &str = "PolylineOnMesh";
const SPLIT: &str = "MeshSplit";

pub(super) type Tri = [u32; 3];

/// What a chosen object cuts with.
pub(super) enum Cutter {
    Mesh(Vec<P3>, Vec<Tri>),
    /// A line or polyline (its points) and the CPlane Z it is extruded along.
    Polyline(Vec<P3>, P3),
    Curve(crate::document::NurbsCurve),
    /// A render mesh, and what it stands for.
    Surface(Vec<P3>, Vec<Tri>, Exact),
}

/// The exact geometry behind a render mesh, to measure a cut against.
pub(super) enum Exact {
    Solid(crate::exact::Source),
    Face(Box<crate::document::NurbsSurface>),
}

/// OURS: places along a cut, at most, where its distance from the surface is measured.
const MEASURED: usize = 2000;

impl Exact {
    fn distance(&self, p: P3, tolerance: f64) -> Result<f64, String> {
        match self {
            Exact::Solid(s) => crate::exact::nearest_face_radius(s, p)?
                .map(|f| f.distance)
                .ok_or("the distance of the cut could not be measured".into()),
            Exact::Face(s) => closest_on_nurbs_surface(
                s.order,
                s.count,
                s.knots.clone(),
                &s.cvs,
                s.rational,
                p,
                tolerance,
            )
            .map(|c| c.distance)
            .map_err(|_| "the distance of the cut could not be measured".into()),
        }
    }

    /// The largest distance of the cuts from the surface, at their ends and middles.
    fn away(&self, cuts: &[&Cut], tolerance: f64) -> Result<f64, String> {
        let places: Vec<P3> = cuts
            .iter()
            .flat_map(|c| {
                let [a, b] = c.ends;
                [a, [0, 1, 2].map(|k| (a[k] + b[k]) / 2.0), b]
            })
            .collect();
        let step = places.len().div_ceil(MEASURED).max(1);
        let mut away = 0.0f64;
        for p in places.iter().step_by(step) {
            away = away.max(self.distance(*p, tolerance)?);
        }
        Ok(away)
    }
}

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
    pub(super) fn mesh_of(&self, id: hd::Id) -> Result<(Vec<P3>, Vec<Tri>), String> {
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
        let mut cutters = Vec::new();
        for &id in ids {
            let checked = if first {
                self.mesh_of(id).map(|_| ())
            } else {
                self.cutter_of(id).map(|c| cutters.push((id, c)))
            };
            if let Err(e) = checked {
                return self.curve_tool_say(format!("{SPLIT}: {e}"), false);
            }
        }
        self.scene.selected.clear();
        if first {
            self.crv_tool.as_mut().expect("running").set = ids.to_vec();
            self.ask_curve_tool();
            return quiet();
        }
        self.mesh_split_run(&cutters)
    }

    /// The direction curves cut along: that of the active view, which must be parallel.
    fn cut_direction(&self) -> Result<P3, String> {
        let camera = self.scene.camera();
        if !camera.parallel {
            return Err(
                "cutting with curves in a perspective view is not implemented yet; use a \
                 parallel view"
                    .into(),
            );
        }
        let (view, normal) = (camera.forward(), camera.cplane[3]);
        let along: f64 = (0..3).map(|k| view[k] * normal[k]).sum();
        // A plan view: along the plane's normal itself, free of the camera's rounding.
        Ok(if along.abs() > 1.0 - 1e-12 {
            normal
        } else {
            view
        })
    }

    /// What object `id` cuts with, or why it cannot.
    pub(super) fn cutter_of(&self, id: hd::Id) -> Result<Cutter, String> {
        let name = self.label_of(id);
        let g = self
            .geometry_of(id)
            .ok_or_else(|| format!("'{name}' is gone"))?;
        match g {
            Geometry::Mesh { .. } => self.mesh_of(id).map(|(v, t)| Cutter::Mesh(v, t)),
            Geometry::Curve(c) if c.order == 2 && c.cvs.chunks_exact(4).all(|h| h[3] == 1.0) => {
                let points: Vec<P3> = c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
                let dir = self.scene.camera().cplane[3];
                match curtain(&points, dir, 1.0) {
                    Some(_) => Ok(Cutter::Polyline(points, dir)),
                    None => Err(format!("'{name}' runs along the CPlane Z")),
                }
            }
            Geometry::Curve(c) => self
                .cut_direction()
                .map(|_| Cutter::Curve(c))
                .map_err(|e| format!("'{name}': {e}")),
            Geometry::Brep { .. } | Geometry::Solid(_) => self
                .surface_cutter(id, &name, g)
                .map_err(|e| format!("'{name}' cannot cut: {e}")),
            _ => Err(format!(
                "'{name}' is not a mesh, curve, surface or polysurface"
            )),
        }
    }

    /// The render mesh of a surface, polysurface or solid. With the exact kernel every one
    /// of them is meshed as one shape, whose faces meet on their shared edges.
    fn surface_cutter(&self, id: hd::Id, name: &str, g: Geometry) -> Result<Cutter, String> {
        let g = match g {
            Geometry::Brep { .. } if cfg!(feature = "exact") => {
                let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
                let master = doc
                    .exact_master(id)
                    .map_err(|e| e.message().trim().to_string())?;
                Geometry::Solid(crate::exact::Source::Master(master.bintools.to_vec()))
            }
            g => g,
        };
        let (g, exact) = match g {
            Geometry::Solid(s) => (Geometry::Solid(s.clone()), Exact::Solid(s)),
            Geometry::Brep { mut faces, edges } => {
                let [face] = &mut faces[..] else {
                    return Err("cutting with a polysurface needs the exact build".into());
                };
                if !face.planar && face.uv_loops.is_empty() {
                    // Its own border as its trim, so that it is meshed to the distance asked.
                    face.uv_loops = vec![border(&face.surface)];
                }
                let exact = Exact::Face(Box::new(face.surface.clone()));
                (Geometry::Brep { faces, edges }, exact)
            }
            _ => return Err("it is not a surface".into()),
        };
        let (lo, hi) = self.mesh_extent(id, &g)?;
        let size = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
        let away = self.model_tolerance().max(1e-4 * size);
        let (v, t) = super::mesh_convert::render_mesh(name, &g, away)?;
        if t.is_empty() {
            return Err("it gave no polygons".into());
        }
        Ok(Cutter::Surface(v, t, exact))
    }

    /// The direction the curves among `cutters` cut along.
    pub(super) fn cut_along(&self, cutters: &[(hd::Id, Cutter)]) -> Result<P3, String> {
        match cutters.iter().any(|(_, c)| matches!(c, Cutter::Curve(_))) {
            true => self.cut_direction(),
            false => Ok([0.0; 3]),
        }
    }

    /// A line for each cutter whose cut is not exact, for command `name`: the route and its
    /// distance `away`, on a mesh of this `size`.
    pub(super) fn cut_notes(
        &self,
        name: &str,
        cutters: &[(hd::Id, Cutter)],
        away: &[f64],
        size: f64,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        for ((id, cutter), away) in cutters.iter().zip(away) {
            // Rounding is no approximation.
            if *away <= 1e-9 * size {
                continue;
            }
            let (label, away) = (self.label_of(*id), py_format_g(*away));
            lines.push(match cutter {
                Cutter::Curve(_) => format!(
                    "{name}: '{label}' cuts along chords (route approx, within {away} of the \
                     curve as seen in this view)"
                ),
                _ => format!(
                    "{name}: '{label}' cuts through its render mesh (route approx, the cut is \
                     within {away} of it)"
                ),
            });
        }
        lines
    }

    fn mesh_split_run(&mut self, cutters: &[(hd::Id, Cutter)]) -> Changed {
        match self.mesh_split_pieces(cutters) {
            Ok((lines, changed)) => self.curve_tool_end(lines.join("\n"), changed),
            Err(e) => self.curve_tool_end(format!("{SPLIT}: {e}; nothing changed"), false),
        }
    }

    /// Splits the chosen meshes, all in ONE Undo step: what to say, and whether any changed.
    fn mesh_split_pieces(
        &mut self,
        cutters: &[(hd::Id, Cutter)],
    ) -> Result<(Vec<String>, bool), String> {
        let targets = self.crv_tool.as_ref().expect("running").set.clone();
        let tolerance = self.model_tolerance();
        let along = self.cut_along(cutters)?;
        // The largest distance of a cut from each cutter, and the size it is judged by.
        let mut away = vec![0.0f64; cutters.len()];
        let mut size = 1.0f64;
        let mut remove = Vec::new();
        let mut shown = Vec::new();
        let mut archives = Vec::new();
        let mut layers = Vec::new();
        let mut lines = Vec::new();
        for &id in &targets {
            let (v, t) = self.mesh_of(id)?;
            let Some(split) = cut_mesh(id, (&v, &t), cutters, (along, tolerance), &mut away)?
            else {
                continue;
            };
            size = v.iter().flatten().fold(size, |m, x| m.max(x.abs()));
            let pieces = split.pieces;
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
                archives.push(
                    hd::build::mesh(&p.vertices, &quads)
                        .map_err(|e| e.message().trim().to_string())?,
                );
                shown.push(Geometry::Mesh {
                    vertices: p.vertices,
                    triangles: p.triangles,
                });
                layers.push(self.layer_id_of(id));
            }
        }
        if remove.is_empty() {
            let none = "the cutting objects do not split the meshes; nothing changed";
            return Ok((vec![format!("{SPLIT}: {none}")], false));
        }
        lines.extend(self.cut_notes(SPLIT, cutters, &away, size));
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
        r.map(|_| (lines, true))
    }
}

/// The mesh `id` (its vertices and triangles) cut by those of `cutters` that are not itself,
/// curves along `along`; `away` grows to the largest distance of a cut from each cutter. None
/// when they do not divide it.
pub(super) fn cut_mesh(
    id: hd::Id,
    (v, t): (&[P3], &[Tri]),
    cutters: &[(hd::Id, Cutter)],
    (along, tolerance): (P3, f64),
    away: &mut [f64],
) -> Result<Option<Split>, String> {
    // A mesh among its own cutters is left out; `mine` keeps which one each is.
    let mut mine = Vec::new();
    let mut meshes = Vec::new();
    for (k, (c, cutter)) in cutters.iter().enumerate() {
        let (m, off) = match cutter {
            _ if *c == id => continue,
            Cutter::Mesh(v, t) | Cutter::Surface(v, t, _) => ((v.clone(), t.clone()), 0.0),
            Cutter::Polyline(ps, dir) => {
                // Walls reaching past every vertex of the mesh from every point.
                let mut reach = 1.0f64;
                for p in ps {
                    for q in v {
                        let d = (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f64>().sqrt();
                        reach = reach.max(2.0 * d);
                    }
                }
                match curtain(ps, *dir, reach) {
                    Some(m) => (m, 0.0),
                    None => return Err("a cutting polyline runs along the CPlane Z".into()),
                }
            }
            Cutter::Curve(c) => {
                let curve = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                    .ok_or("a cutting curve cannot be evaluated")?;
                // A curve seen as a point cuts nothing.
                match wall(&curve, along, v, tolerance) {
                    Some(w) => ((w.vertices, w.triangles), w.deviation),
                    None => continue,
                }
            }
        };
        mine.push((k, off));
        meshes.push(m);
    }
    let Some(split) = split_and_cuts(v, t, &meshes) else {
        return Ok(None);
    };
    for (n, (k, off)) in mine.iter().enumerate() {
        let cuts: Vec<&Cut> = split.cuts.iter().filter(|c| c.by == n).collect();
        if cuts.is_empty() {
            continue;
        }
        let off = match &cutters[*k].1 {
            Cutter::Surface(_, _, exact) => exact.away(&cuts, tolerance)?,
            _ => *off,
        };
        away[*k] = away[*k].max(off);
    }
    Ok(Some(split))
}

/// The border of a surface's domain, as trims.
fn border(s: &crate::document::NurbsSurface) -> Vec<crate::document::NurbsCurve> {
    let range = |k: usize| {
        let (n, order) = (s.count[k], s.order[k]);
        [s.knots[k][order - 2], s.knots[k][n - 1]]
    };
    let ([u0, u1], [v0, v1]) = (range(0), range(1));
    let c = [[u0, v0, 0.0], [u1, v0, 0.0], [u1, v1, 0.0], [u0, v1, 0.0]];
    (0..4)
        .map(|k| crate::geom::polyline(&[c[k], c[(k + 1) % 4]]))
        .collect()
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
    /// cutter in a perspective view is refused by name and changes nothing (a polyline
    /// needs no parallel view).
    #[test]
    fn mesh_split_by_a_polyline_along_the_cplane_z() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=3\nYCount=3\n0,0,0\n3,3,0\n");
        typed(&mut a, "Polyline\n-1,1.5,7\n1,1.5,7\n1,-1,7\n\n");
        typed(&mut a, "Circle\n1.5,1.5,4\n1\n");
        a.scene.camera_mut().parallel = false;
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
            said(&a).contains("in a perspective view is not implemented yet"),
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
    /// cutter that misses changes nothing and records nothing; a point cannot cut.
    #[test]
    fn mesh_split_plane_by_box() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=3\nYCount=3\n0,0,0\n3,3,0\n");
        typed(&mut a, "MeshBox\n1.3,-1,-1\n1.5,4,-1\n2\n1\n1\n1\n");
        typed(&mut a, "MeshBox\n10,10,10\n11,11,10\n1\n1\n1\n1\n");
        typed(&mut a, "Point\n1,1,0\n");
        let m = meshes(&a);
        assert_eq!(m.len(), 3, "{}", said(&a));
        let area0 = narwhal_pure_core::mesh_split::area(&m[0].0, &m[0].1);
        let (n, before) = (a.scene.doc.objects.len(), undos(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "MeshSplit\n");
        assert_eq!(a.prompt(), "Select cutting objects. Press Enter when done:");
        a.scene.selected = vec![3];
        typed(&mut a, "\n");
        assert!(said(&a).contains("is not a mesh, curve, surface or polysurface"));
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

    /// The active view, parallel.
    fn view(a: &mut App, name: &str) {
        a.scene.active = (a.scene.views.iter().position(|v| v.name == name)).expect(name);
        a.scene.camera_mut().parallel = true;
    }

    /// MeshSplit of object 0 with `cutters`.
    fn cut(a: &mut App, cutters: &[u32]) {
        a.scene.selected = vec![0];
        typed(a, "MeshSplit\n");
        a.scene.selected = cutters.to_vec();
        typed(a, "\n");
    }

    fn areas(a: &App) -> Vec<f64> {
        let mut out: Vec<f64> = meshes(a)
            .iter()
            .map(|(v, t)| narwhal_pure_core::mesh_split::area(v, t))
            .collect();
        out.sort_by(f64::total_cmp);
        out
    }

    /// The deviation the last line that names route approx reports.
    fn reported(a: &App) -> f64 {
        let text = said(a);
        let at = text.rsplit("within ").next().expect("a deviation");
        at.split(' ').next().unwrap().parse().expect(&text)
    }

    /// The largest `distance` of the places where the smallest piece was cut out of a mesh
    /// of `size`: the corners and middles of the edges only one of its triangles has.
    fn farthest(a: &App, size: [f64; 2], distance: impl Fn(P3) -> f64) -> f64 {
        let rim_of_mesh = |p: &P3| (0..2).any(|k| p[k] == 0.0 || p[k] == size[k]);
        let (v, t) = (meshes(a).into_iter())
            .min_by(|a, b| {
                let area = narwhal_pure_core::mesh_split::area;
                area(&a.0, &a.1).total_cmp(&area(&b.0, &b.1))
            })
            .expect("a piece");
        let sides = |t: &Tri| [0, 1, 2].map(|e| [t[e], t[(e + 1) % 3]]);
        let all: Vec<[u32; 2]> = t.iter().flat_map(sides).collect();
        let rim = all.iter().filter(|[a, b]| !all.contains(&[*b, *a]));
        rim.flat_map(|[i, j]| {
            let (p, q) = (v[*i as usize], v[*j as usize]);
            [p, [0, 1, 2].map(|k| (p[k] + q[k]) / 2.0)]
        })
        .filter(|p| !rim_of_mesh(p))
        .map(distance)
        .fold(0.0, f64::max)
    }

    /// [`farthest`] from the circle about (1.9, 1.6) of radius 1.2.
    fn off_the_circle(a: &App) -> f64 {
        farthest(a, [4.0, 3.0], |p| {
            ((p[0] - 1.9).hypot(p[1] - 1.6) - 1.2).abs()
        })
    }

    /// A line far above the mesh cuts along the view, exactly: 4 x 3 at y = 1 + x / 4 is 6
    /// and 6 with the corner of the L below it cut off as 1.5 x 1. One Undo step.
    #[test]
    fn mesh_split_by_a_line_along_the_view() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n");
        typed(&mut a, "Line\n-1,0.5,50\n5,2,70\n");
        typed(&mut a, "Polyline\n2.5,-1,9\n2.5,1.25,9\n5,1.25,9\n\n");
        view(&mut a, "Top");
        let (n, before) = (a.scene.doc.objects.len(), undos(&a));
        cut(&mut a, &[1]);
        // Below y = 0.75 + x / 4 over 0..4: 3 + 2 = 5 of the 12.
        assert!(said(&a).contains("split into 2 pieces"), "{}", said(&a));
        assert!(!said(&a).contains("approx"), "{}", said(&a));
        let got = areas(&a);
        assert_eq!(got.len(), 2);
        assert!((got[0] - 5.0).abs() < 1e-9 && (got[1] - 7.0).abs() < 1e-9);
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n + 1, before + 1));
        typed(&mut a, "Undo\n");
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, before));
        assert_eq!(areas(&a), [12.0]);
        // The bend of a polyline inside a face: the corner piece is 1.5 x 1.25.
        let k = curve_index(&a, 1);
        cut_mesh(&mut a, &[k]);
        let got = areas(&a);
        assert!((got[0] - 1.875).abs() < 1e-9, "{got:?}");
        assert!((got.iter().sum::<f64>() - 12.0).abs() < 1e-9, "{got:?}");
        assert!(!said(&a).contains("approx"), "{}", said(&a));
    }

    /// The place of the `n`th curve in the document.
    fn curve_index(a: &App, n: usize) -> u32 {
        let o = &a.scene.doc.objects;
        (0..o.len())
            .filter(|&k| matches!(o[k].geometry, Geometry::Curve(_)))
            .nth(n)
            .expect("a curve") as u32
    }

    /// [`cut`] of the first mesh, wherever Undo put it.
    fn cut_mesh(a: &mut App, cutters: &[u32]) {
        let o = &a.scene.doc.objects;
        let k = (0..o.len())
            .find(|&k| matches!(o[k].geometry, Geometry::Mesh { .. }))
            .expect("a mesh");
        a.scene.selected = vec![k as u32];
        typed(a, "MeshSplit\n");
        a.scene.selected = cutters.to_vec();
        typed(a, "\n");
    }

    /// A circle cuts a disc out along chords: the route is named, and the largest distance
    /// it reports holds at the corners and the middles of the chords and is not idle.
    #[test]
    fn mesh_split_by_a_circle_is_named_approximate() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n");
        typed(&mut a, "Circle\n1.9,1.6,20\n1.2\n");
        view(&mut a, "Top");
        cut(&mut a, &[1]);
        assert!(said(&a).contains("split into 2 pieces"), "{}", said(&a));
        assert!(said(&a).contains("cuts along chords (route approx, within "));
        let off = reported(&a);
        assert!(off > 1e-6 && off <= a.model_tolerance(), "{off}");
        let got = areas(&a);
        let disc = std::f64::consts::PI * 1.44;
        // Chords cut a little off the disc: never more than its rim times the distance.
        assert!(got[0] < disc && disc - got[0] < 7.6 * off, "{got:?} {disc}");
        assert!((got.iter().sum::<f64>() - 12.0).abs() < 1e-9, "{got:?}");
        let worst = off_the_circle(&a);
        assert!(
            worst <= off * 1.00001 && worst > 0.5 * off,
            "{worst}, not {off}"
        );
    }

    /// The view decides: from the front the same circle stands on edge and its shadow on a
    /// mesh box takes the circle's outline out of the front and the back. A perspective
    /// view is refused, the command goes on.
    #[test]
    fn mesh_split_by_a_curve_needs_a_parallel_view() {
        let mut a = app();
        typed(&mut a, "MeshBox\n0,0,0\n4,5,0\n3\n1\n1\n1\n");
        typed(&mut a, "Line\n-1,-9,1\n5,-9,1\n");
        view(&mut a, "Front");
        a.scene.camera_mut().parallel = false;
        let before = undos(&a);
        cut(&mut a, &[1]);
        assert!(
            said(&a).contains("in a perspective view is not implemented yet"),
            "{}",
            said(&a)
        );
        assert!(a.crv_tool.is_some(), "another view can be chosen");
        assert_eq!((meshes(&a).len(), undos(&a)), (1, before));
        a.scene.camera_mut().parallel = true;
        a.scene.selected = vec![1];
        typed(&mut a, "\n");
        // The box cut at z = 1: the lower part has the floor and 1 of the walls' 3.
        let got = areas(&a);
        assert_eq!(got.len(), 2, "{}", said(&a));
        assert!((got[0] - 38.0).abs() < 1e-9 && (got[1] - 56.0).abs() < 1e-9);
        // The same line from the top runs beside the box and cuts nothing.
        typed(&mut a, "Undo\n");
        view(&mut a, "Top");
        let k = curve_index(&a, 0);
        cut_mesh(&mut a, &[k]);
        assert!(said(&a).ends_with("do not split the meshes; nothing changed"));
        assert_eq!((meshes(&a).len(), undos(&a)), (1, before));
    }

    /// Adds a surface of `count` control points with knots of one span, and gives its place.
    fn add_surface(a: &mut App, count: [i32; 2], cv: &[f64], ku: &[f64]) -> u32 {
        let s = hd::build::nurbs_surface(false, count, count, cv, ku, &[0., 1.]).unwrap();
        a.ensure_authority().unwrap();
        let authority = a.history.authority.as_mut().unwrap();
        let layer = authority.layer().unwrap();
        let object = authority.doc.new_object(s, layer).unwrap();
        authority.step("Add", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.len() as u32 - 1
    }

    /// Untrimmed surfaces, in every build: a slanted flat one cuts exactly, a parabolic one
    /// within the distance that is reported, whatever the view.
    #[test]
    fn mesh_split_by_untrimmed_surfaces() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n");
        // Through x = 1 at y = 0 and x = 2.5 at y = 3, leaning over in z.
        let flat = [
            [0.3, -1., -1.],
            [0.7, -1., 1.],
            [2.8, 4., -1.],
            [3.2, 4., 1.],
        ]
        .concat();
        let flat = add_surface(&mut a, [2, 2], &flat, &[0., 1.]);
        // x = 1 + 4 t (1 - t) at y = 5 t - 1, upright.
        let bent = [
            [1., -1., -1.],
            [1., -1., 1.],
            [3., 1.5, -1.],
            [3., 1.5, 1.],
            [1., 4., -1.],
            [1., 4., 1.],
        ];
        let bent = add_surface(&mut a, [3, 2], &bent.concat(), &[0., 0., 1., 1.]);
        a.scene.camera_mut().parallel = false;
        let before = undos(&a);
        cut(&mut a, &[flat]);
        let got = areas(&a);
        assert_eq!(got.len(), 2, "{}", said(&a));
        // x = 0.5 (y + 1) + 0.5 between y = 0 and 3: 3 (1 + 2.5) / 2.
        assert!((got[0] - 5.25).abs() < 1e-9, "{got:?}");
        assert!(!said(&a).contains("approx"), "{}", said(&a));
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        let o = &a.scene.doc.objects;
        let bent = (0..o.len())
            .find(|&k| match &o[k].geometry {
                Geometry::Brep { faces, .. } => faces[0].surface.count == [3, 2],
                _ => false,
            })
            .unwrap_or(bent as usize);
        cut_mesh(&mut a, &[bent as u32]);
        let (got, off) = (areas(&a), reported(&a));
        assert_eq!(got.len(), 2, "{}", said(&a));
        assert!(said(&a).contains("cuts through its render mesh (route approx"));
        assert!(off > 1e-7 && off < 0.01, "{off}");
        // The integral of x over y = 0..3 is 5.64; the cut is less than 4 long.
        assert!((got[0] - 5.64).abs() < 4.0 * off, "{got:?} {off}");
        assert!((got.iter().sum::<f64>() - 12.0).abs() < 1e-9, "{got:?}");
        assert_eq!(undos(&a), before + 1);
    }

    /// A large surface is meshed to the distance asked for (1/10000 of its size), not to
    /// that of its drawing, which is about 1 here.
    #[test]
    fn mesh_split_by_a_large_surface_stays_close() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n400,300,0\n");
        // x = 100 + 400 t (1 - t) at y = 500 t - 100, upright.
        let bent = [
            [100., -100., -9.],
            [100., -100., 9.],
            [300., 150., -9.],
            [300., 150., 9.],
            [100., 400., -9.],
            [100., 400., 9.],
        ];
        let bent = add_surface(&mut a, [3, 2], &bent.concat(), &[0., 0., 1., 1.]);
        cut(&mut a, &[bent]);
        let (got, off) = (areas(&a), reported(&a));
        assert_eq!(got.len(), 2, "{}", said(&a));
        assert!(off > 1e-5 && off <= 0.06, "{off}");
        assert!((got[0] - 56400.0).abs() < 400.0 * off, "{got:?} {off}");
        // The distance from the parabola, by its slope there, is the one reported.
        let worst = farthest(&a, [400.0, 300.0], |p| {
            let t = (p[1] + 100.0) / 500.0;
            let slope = 400.0 * (1.0 - 2.0 * t) / 500.0;
            (p[0] - 100.0 - 400.0 * t * (1.0 - t)).abs() / 1f64.hypot(slope)
        });
        assert!((worst - off).abs() < 0.01 * off, "{worst}, not {off}");
    }

    /// A flat surface cuts exactly; a cylinder's side through its render mesh, with the
    /// distance of the cut measured against the exact cylinder (exact kernel).
    #[test]
    fn mesh_split_by_surfaces() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n");
        typed(&mut a, "Line\n1.5,-1,-1\n1.5,4,-1\n");
        a.scene.selected = vec![1];
        typed(&mut a, "ExtrudeCrv\n2\n");
        typed(&mut a, "Circle\n1.9,1.6,-1\n1.2\n");
        let circle = a.scene.doc.objects.len() as u32 - 1;
        a.scene.selected = vec![circle];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n2\n");
        let o = &a.scene.doc.objects;
        let surfaces: Vec<u32> = (0..o.len())
            .filter(|&k| matches!(o[k].geometry, Geometry::Brep { .. } | Geometry::Solid(_)))
            .map(|k| k as u32)
            .collect();
        assert_eq!(surfaces.len(), 2, "{}", said(&a));
        let before = undos(&a);
        cut(&mut a, &surfaces[..1]);
        let got = areas(&a);
        assert_eq!(got.len(), 2, "{}", said(&a));
        assert!((got[0] - 4.5).abs() < 1e-9 && (got[1] - 7.5).abs() < 1e-9);
        assert!(!said(&a).contains("approx"), "{}", said(&a));
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        let o = &a.scene.doc.objects;
        let round = (0..o.len())
            .filter(|&k| matches!(o[k].geometry, Geometry::Brep { .. } | Geometry::Solid(_)))
            .nth(1)
            .unwrap() as u32;
        cut_mesh(&mut a, &[round]);
        assert!(
            said(&a).contains("cuts through its render mesh (route approx, the cut is within "),
            "{}",
            said(&a)
        );
        let off = reported(&a);
        let got = areas(&a);
        assert_eq!(got.len(), 2, "{}", said(&a));
        let disc = std::f64::consts::PI * 1.44;
        assert!(off > 1e-7 && off < 0.01, "{off}");
        assert!((disc - got[0]).abs() <= 7.6 * off, "{got:?} {disc} {off}");
        assert!((got.iter().sum::<f64>() - 12.0).abs() < 1e-9, "{got:?}");
        let worst = off_the_circle(&a);
        assert!(
            worst <= off * 1.00001 && worst > 0.5 * off,
            "{worst}, not {off}"
        );
        assert_eq!(undos(&a), before + 1);
    }

    /// A solid box and a sphere as cutters (exact kernel): the faces of the box meet
    /// without slits, so the 1 x 1 square inside it is a piece of its own.
    #[test]
    fn mesh_split_by_solids() {
        if !cfg!(feature = "exact") {
            return;
        }
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n");
        typed(&mut a, "Box\n0.4,0.7,-1\n1.4,1.7,-1\n2\n");
        typed(&mut a, "Sphere\n2.8,1.6,0.3\n0.9\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{}", said(&a));
        cut(&mut a, &[1, 2]);
        let got = areas(&a);
        assert_eq!(got.len(), 3, "{}", said(&a));
        assert!((got[0] - 1.0).abs() < 1e-9, "{got:?}");
        // The sphere meets z = 0 in a circle of radius^2 0.81 - 0.09.
        let (off, disc) = (reported(&a), std::f64::consts::PI * 0.72);
        assert!(off > 1e-7 && off < 0.01, "{off}");
        assert!((disc - got[1]).abs() <= 6.0 * off, "{got:?} {disc} {off}");
        assert_eq!(
            said(&a).matches("route approx").count(),
            1,
            "the box is flat"
        );
        assert!((got.iter().sum::<f64>() - 12.0).abs() < 1e-9, "{got:?}");
    }

    /// A polysurface the document holds as openNURBS faces, not as an exact solid: with the
    /// exact kernel it cuts as one shape, else it is refused by name.
    #[test]
    fn mesh_split_by_a_polysurface_of_opennurbs_faces() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n");
        let at = [-1.0, 1.0].map(|z| [[0.4, 0.7, z], [1.4, 0.7, z], [1.4, 1.7, z], [0.4, 1.7, z]]);
        a.ensure_authority().unwrap();
        let h = a.history.authority.as_mut().unwrap();
        let layer = h.doc.layers()[0].id;
        let bytes = hd::build::brep_box(std::array::from_fn(|k| at[k / 4][k % 4])).unwrap();
        let object = h.doc.new_object(bytes, layer).unwrap();
        h.step("Box", |t| t.add_object(object)).unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        assert!(matches!(
            &a.scene.doc.objects[1].geometry,
            Geometry::Brep { faces, .. } if faces.len() == 6
        ));
        let before = undos(&a);
        cut(&mut a, &[1]);
        let got = areas(&a);
        if cfg!(feature = "exact") {
            assert_eq!(got.len(), 2, "{}", said(&a));
            assert!((got[0] - 1.0).abs() < 1e-9 && (got[1] - 11.0).abs() < 1e-9);
            assert!(!said(&a).contains("approx"), "{}", said(&a));
            assert_eq!(undos(&a), before + 1);
        } else {
            assert!(
                said(&a).contains("cutting with a polysurface needs the exact build"),
                "{}",
                said(&a)
            );
            assert_eq!(got, [12.0]);
            assert_eq!(undos(&a), before);
        }
    }
}
