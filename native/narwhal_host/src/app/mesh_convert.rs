//! SPDX-License-Identifier: GPL-3.0-or-later
//! The mesh conversion commands. Each is a MESH command: a polygon mesh is what the user
//! asks for, so its output (or input) is a mesh by request and the exact geometry it came
//! from is never replaced.
//!
//! * Mesh: a new mesh object from each selected surface, polysurface or solid; the source
//!   stays (help Mesh: "separate from the objects they were created from"). A solid's
//!   faces meet on their shared edges, so its mesh is closed. Each run is ONE Undo step.
//! * ReduceMesh: fewer polygons for the selected meshes
//!   (`narwhal_pure_core::mesh_reduce`), all of them in ONE Undo step.
//! * ExtractRenderMesh (#1596): Mesh at its default density, no prompt; non-surfaces
//!   are skipped with a count. ONE Undo step.
//! * MeshToNURB: each selected mesh as one polysurface of a NURBS surface per face
//!   (`narwhal_pure_core::mesh_to_nurb`), tagged mesh-derived (faceted by definition, so
//!   STEP export and the analytic audit never take it for exact geometry). ONE Undo step;
//!   the mesh stays.
//!
//! DERIVED (help): Mesh's "Fewer polygons / More polygons" slider and its detailed
//! "Maximum distance, edge to surface"; ReduceMesh's "Reduce by ___ percent" and
//! "Planar only"; MeshToNURB's TrimTriangularFaces and UseNgons options, shown only
//! when nothing is preselected.
//! OURS: the dialogs are command-line steps (the density and the percent are typed);
//! density d gives a largest distance of 10^-(1 + 3 d) times the object's bounding-box
//! diagonal (0.5: about 0.3 %); MaxDistance=0 means "from the density"; ReduceMesh
//! keeps naked-edge vertices where they are and leaves its result as triangles;
//! TrimTriangularFaces=Yes and UseNgons=Yes are not implemented yet and say so; the
//! prompts and the wording. Preview is not implemented yet.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_reduce::{reduce, triangles_of};
use narwhal_pure_core::mesh_to_nurb::{describe, weld};

/// The options of the three commands, kept for the run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    /// Mesh: 0 (fewer polygons) to 1 (more polygons).
    pub(super) density: f64,
    /// Mesh: the largest distance from the mesh to the surface; 0: from the density.
    pub(super) max_distance: f64,
    /// ReduceMesh: how much of the starting polygon count goes, in percent.
    pub(super) percent: f64,
    pub(super) planar_only: bool,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            density: 0.5,
            max_distance: 0.0,
            percent: 50.0,
            planar_only: false,
        }
    }
}

fn number(value: Option<String>, what: &str) -> Result<f64, String> {
    let v = value.ok_or_else(|| format!("{what}: type a number"))?;
    match v.trim().parse::<f64>() {
        Ok(x) if x.is_finite() => Ok(x),
        _ => Err(format!("{what}: type a number, not \"{v}\"")),
    }
}

/// The render mesh of a surface, polysurface or solid, nowhere farther from it than `tol`:
/// points and triangles.
pub(super) fn render_mesh(
    name: &str,
    g: &Geometry,
    tol: f64,
) -> Result<(Vec<P3>, Vec<[u32; 3]>), String> {
    match g {
        Geometry::Solid(source) => {
            let upp = tol / crate::exact::TOLERANCE_PX;
            let d = crate::exact::tessellate(name, source, upp)?;
            let mut v = Vec::new();
            let mut t = Vec::new();
            for f in &d.faces {
                let base = v.len() as u32;
                v.extend_from_slice(&f.vertices);
                t.extend(f.triangles.iter().map(|x| x.map(|i| i + base)));
            }
            Ok((v, t))
        }
        Geometry::Brep { faces, .. } => {
            let mut out = crate::tess::Shaded::default();
            for f in faces {
                crate::tess::shade_face(f, tol, 0, &mut out);
            }
            Ok((out.positions, out.triangles))
        }
        _ => Err(format!("'{name}' is not a surface, polysurface or solid")),
    }
}

pub(super) fn options(r: &Running) -> Vec<String> {
    let s = &r.mesh_convert;
    let yn = |b: bool| if b { "Yes" } else { "No" };
    match r.kind {
        Kind::Mesh if r.first.is_some() => {
            let d = if s.max_distance > 0.0 {
                py_format_g(s.max_distance)
            } else {
                "Auto".into()
            };
            vec![format!("MaxDistance={d}")]
        }
        Kind::ReduceMesh if r.first.is_some() => {
            vec![format!("PlanarOnly={}", yn(s.planar_only))]
        }
        Kind::MeshToNURB => vec!["TrimTriangularFaces=No".into(), "UseNgons=No".into()],
        _ => Vec::new(),
    }
}

impl App {
    /// The step after the objects: the density (Mesh) or the percent (ReduceMesh).
    pub(super) fn mesh_convert_prompt(&self) -> Option<String> {
        let r = self.crv_tool.as_ref()?;
        r.first?;
        let s = &r.mesh_convert;
        let ask = match r.kind {
            Kind::Mesh => format!(
                "Polygon density, 0 for fewer to 1 for more <{}>:",
                py_format_g(s.density)
            ),
            Kind::ReduceMesh => format!(
                "Reduce the polygon count by percent <{}>:",
                py_format_g(s.percent)
            ),
            _ => return None,
        };
        Some(prompt(&ask, &r.kind.options(r)))
    }

    /// The objects are chosen: each must be the right kind, then the number is next.
    pub(super) fn mesh_convert_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let kind = self.crv_tool.as_ref().expect("running").kind;
        for id in &ids {
            let g = self.geometry_of(*id);
            let ok = match kind {
                Kind::Mesh => matches!(g, Some(Geometry::Brep { .. } | Geometry::Solid(_))),
                _ => matches!(g, Some(Geometry::Mesh { .. })),
            };
            if !ok {
                let name = self.label_of(*id);
                let what = match kind {
                    Kind::Mesh => "is not a surface, polysurface or solid",
                    _ => "is not a mesh",
                };
                self.scene.selected.clear();
                return self.curve_tool_say(format!("{}: '{name}' {what}", kind.name()), false);
            }
        }
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn mesh_convert_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        let s = &mut r.mesh_convert;
        let set = match opt {
            "MaxDistance" => number(value, opt).and_then(|x| {
                if x >= 0.0 {
                    s.max_distance = x;
                    Ok(())
                } else {
                    Err(format!(
                        "{opt}: type 0 (from the density) or a distance above 0"
                    ))
                }
            }),
            "PlanarOnly" => match yes(value, s.planar_only) {
                Some(b) => {
                    s.planar_only = b;
                    Ok(())
                }
                None => Err("PlanarOnly must be Yes or No".into()),
            },
            "TrimTriangularFaces" | "UseNgons" => match yes(value, false) {
                Some(false) => Ok(()),
                Some(true) => Err(format!("{opt}=Yes is not implemented yet")),
                None => Err(format!("{opt} must be Yes or No")),
            },
            _ => Err(format!("the {opt} option is not implemented yet")),
        };
        match set {
            Ok(()) => {
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_say(format!("{name}: {e}"), false),
        }
    }

    /// A typed density or percent; Enter alone takes the one shown and runs.
    pub(super) fn mesh_convert_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let (kind, name) = (r.kind, r.kind.name());
        if !text.is_empty() {
            let v = text.parse::<f64>().ok().filter(|v| v.is_finite());
            let s = &mut r.mesh_convert;
            match (kind, v) {
                (Kind::Mesh, Some(d)) if (0.0..=1.0).contains(&d) => s.density = d,
                (Kind::ReduceMesh, Some(p)) if p > 0.0 && p < 100.0 => s.percent = p,
                (Kind::Mesh, _) => {
                    let e = format!("{name}: type a density from 0 to 1, not \"{text}\"");
                    return self.curve_tool_say(e, false);
                }
                _ => {
                    let e = format!("{name}: type a percent above 0 and below 100, not \"{text}\"");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, s) = (r.set.clone(), r.mesh_convert);
        let done = match kind {
            Kind::Mesh => self.mesh_objects(&ids, s),
            _ => self.reduce_meshes(&ids, s),
        };
        match done {
            Ok((lines, changed)) => {
                let text: Vec<_> = lines.into_iter().map(|l| format!("{name}: {l}")).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{name}: {e}; nothing changed"), false),
        }
    }

    /// Mesh: one mesh per object, the objects kept.
    fn mesh_objects(&mut self, ids: &[hd::Id], s: Session) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let weld_tol = self.model_tolerance();
        let (mut shown, mut archives, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        let mut faces_total = 0;
        for &id in ids {
            let name = self.label_of(id);
            let g = self
                .geometry_of(id)
                .ok_or_else(|| format!("'{name}' is gone"))?;
            let (lo, hi) = self.mesh_extent(id, &g)?;
            let diag = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt();
            let tol = if s.max_distance > 0.0 {
                s.max_distance
            } else {
                diag * 10f64.powf(-(1.0 + 3.0 * s.density))
            };
            if !(tol > 0.0 && tol.is_finite()) {
                return Err(format!("'{name}' has no size to mesh"));
            }
            let (v, t) = render_mesh(&name, &g, tol)?;
            let (points, slot) = weld(&v, weld_tol);
            let quads: Vec<[u32; 4]> = (t.iter())
                .map(|f| f.map(|i| slot[i as usize]))
                .filter(|[a, b, c]| a != b && b != c && a != c)
                .map(|[a, b, c]| [a, b, c, c])
                .collect();
            if quads.is_empty() {
                lines.push(format!("'{name}' gave no polygons; not meshed"));
                continue;
            }
            faces_total += quads.len();
            let (archive, mesh) = super::mesh_prims::Mesh {
                vertices: points,
                faces: quads,
            }
            .stored()?;
            archives.push(archive);
            shown.push(mesh);
        }
        let n = shown.len();
        if n == 0 {
            lines.push("nothing added".into());
            return Ok((lines, false));
        }
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = archives.into();
        }
        let added = self.add_named("Mesh", shown, vec![None; n]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        added?;
        let es = if n == 1 { "" } else { "es" };
        lines.push(format!("added {n} mesh{es} of {faces_total} polygons"));
        Ok((lines, true))
    }

    /// The exact extent of a solid, else of what is drawn.
    pub(super) fn mesh_extent(&self, id: hd::Id, g: &Geometry) -> Result<(P3, P3), String> {
        if let Geometry::Solid(source) = g {
            return crate::exact::tight_bounds(source);
        }
        let mut out = crate::tess::Shaded::default();
        if let Geometry::Brep { faces, .. } = g {
            for f in faces {
                crate::tess::shade_face(f, f64::INFINITY, 0, &mut out);
            }
        }
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for p in &out.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if lo[0] > hi[0] {
            return Err(format!("'{}' draws nothing", self.label_of(id)));
        }
        Ok((lo, hi))
    }

    /// ReduceMesh: each mesh with fewer triangles, all in ONE Undo step.
    fn reduce_meshes(&mut self, ids: &[hd::Id], s: Session) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let tolerance = self.model_tolerance();
        let (mut lines, mut edits, mut shown) = (Vec::new(), Vec::new(), Vec::new());
        for &id in ids {
            let name = self.label_of(id);
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let (vertices, faces) =
                (doc.mesh_faces(id)).map_err(|e| format!("'{name}': {}", e.message().trim()))?;
            let tris = triangles_of(&vertices, &faces);
            let start = tris.len();
            let target = ((start as f64) * (1.0 - s.percent / 100.0)).round() as usize;
            let r = match reduce(&vertices, &tris, target, s.planar_only, tolerance) {
                Ok(r) => r,
                Err(e) => {
                    lines.push(format!("'{name}' {}; not changed", e.reason()));
                    continue;
                }
            };
            if r.triangles.len() >= start {
                lines.push(format!("'{name}' cannot be reduced further; not changed"));
                continue;
            }
            lines.push(format!(
                "reduced '{name}' from {start} to {} polygons",
                r.triangles.len()
            ));
            let quads: Vec<[u32; 4]> = r
                .triangles
                .iter()
                .map(|t| [t[0], t[1], t[2], t[2]])
                .collect();
            let (archive, mesh) = super::mesh_prims::Mesh {
                vertices: r.vertices,
                faces: quads,
            }
            .stored()?;
            edits.push((id.0, archive));
            shown.push((id, mesh));
        }
        if edits.is_empty() {
            return Ok((lines, false));
        }
        let names: Vec<String> = (shown.iter())
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        self.history.authority.as_mut().expect("read").pending_edits = edits;
        let done = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                if let Some((_, new)) = shown.iter().find(|(k, _)| k.0 == *id) {
                    *g = new.clone();
                }
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_edits.clear();
        }
        if done.is_ok() {
            // The caller rebuilds the scene for a changed document; the selection stays.
            self.scene.keep_after_rebuild = self.scene.selected_ids();
        }
        done.map(|_| (lines, true))
    }

    /// ExtractRenderMesh (#1596): a separate mesh of each selected surface, polysurface or
    /// solid, made as Mesh makes it at its default density (OURS: the render mesh is the
    /// display tessellation, so the mesh asked for is Mesh's); the sources stay. Curves and
    /// the other objects are skipped with a count (a curve has a render mesh only when
    /// piped, which is not implemented yet). ONE Undo step.
    pub(super) fn extract_render_meshes(&mut self, ids: &[hd::Id]) -> Changed {
        const NAME: &str = "ExtractRenderMesh";
        let (solids, rest): (Vec<hd::Id>, Vec<hd::Id>) = ids.iter().partition(|id| {
            matches!(
                self.geometry_of(**id),
                Some(Geometry::Brep { .. } | Geometry::Solid(_))
            )
        });
        let mut lines = Vec::new();
        if !rest.is_empty() {
            let n = rest.len();
            let what = if n == 1 { "object" } else { "objects" };
            lines.push(format!(
                "{NAME}: skipped {n} {what} with no render mesh to extract"
            ));
        }
        if solids.is_empty() {
            lines.push(format!("{NAME}: nothing added"));
            return self.curve_tool_end(lines.join("\n"), false);
        }
        match self.mesh_objects(&solids, Session::default()) {
            Ok((done, changed)) => {
                lines.extend(done.into_iter().map(|l| format!("{NAME}: {l}")));
                self.curve_tool_end(lines.join("\n"), changed)
            }
            Err(e) => {
                lines.push(format!("{NAME}: {e}; nothing added"));
                self.curve_tool_end(lines.join("\n"), false)
            }
        }
    }

    /// MeshToNURB: one mesh-derived polysurface per mesh, ONE Undo step; the meshes stay.
    pub(super) fn mesh_to_nurb(&mut self, ids: &[hd::Id]) -> Changed {
        const NAME: &str = "MeshToNURB";
        match self.mesh_to_nurb_of(ids) {
            Ok((lines, changed)) => {
                let text: Vec<_> = lines.into_iter().map(|l| format!("{NAME}: {l}")).collect();
                self.curve_tool_end(text.join("\n"), changed)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    fn mesh_to_nurb_of(&mut self, ids: &[hd::Id]) -> Result<(Vec<String>, bool), String> {
        self.ensure_authority()?;
        let tolerance = self.model_tolerance();
        let (mut lines, mut shown, mut archives) = (Vec::new(), Vec::new(), Vec::new());
        let mut skipped = 0;
        let mut surfaces = 0;
        for &id in ids {
            if !matches!(self.geometry_of(id), Some(Geometry::Mesh { .. })) {
                skipped += 1;
                continue;
            }
            let name = self.label_of(id);
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let (vertices, faces) =
                (doc.mesh_faces(id)).map_err(|e| format!("'{name}': {}", e.message().trim()))?;
            let d = match describe(&vertices, &faces, tolerance) {
                Ok(d) => d,
                Err(e) => {
                    lines.push(format!("'{name}' {}; not converted", e.reason()));
                    continue;
                }
            };
            if d.degenerate > 0 {
                let s = if d.degenerate == 1 { "" } else { "s" };
                lines.push(format!(
                    "'{name}': skipped {} degenerate face{s}",
                    d.degenerate
                ));
            }
            let made = super::super::effects_curves::brep_made(&d.text)
                .map_err(|e| format!("'{name}': {e}"))?;
            let (geometry, archive) = made.parts();
            let archive = hd::build::with_user_string(
                &archive,
                hd::REPRESENTATION_KEY,
                Some(hd::MESH_DERIVED),
            )
            .map_err(|e| e.message().trim().to_string())?;
            surfaces += d.faces;
            shown.push(geometry);
            archives.push(archive);
        }
        if skipped > 0 {
            let are = if skipped == 1 {
                "object that is not a mesh"
            } else {
                "objects that are not meshes"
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
        let added = self.add_named("MeshToNURB", shown, vec![None; n]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        added?;
        let s = if n == 1 { "" } else { "s" };
        lines.push(format!(
            "added {n} mesh-derived polysurface{s} of {surfaces} faceted surfaces"
        ));
        Ok((lines, true))
    }
}

#[cfg(test)]
#[path = "mesh_convert_tests.rs"]
mod tests;
