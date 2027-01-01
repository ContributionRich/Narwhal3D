// SPDX-License-Identifier: GPL-3.0-or-later
//! CollapseMeshFace and CollapseMeshFacesByArea / EdgeLength / AspectRatio (#1673-#1676),
//! Unweld, UnweldEdge (#1681, #1682) and WeldEdge (#1683). The geometry is
//! `narwhal_pure_core::mesh_collapse`; the stored mesh is rewritten, so its other data
//! stays. ONE Undo step for all meshes; none when nothing changes.
//!
//! OURS: the defaults, prompts, option spellings and messages. A value is typed as
//! `Name=value` (or a bare number for the main one) and is kept until the program closes.
use super::*;
use crate::app::meshcmds::{drawn, Edit};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_collapse::{self, Merged, Refused};
use narwhal_pure_core::mesh_edit;

/// The values of the commands, on the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct Options {
    min_area: f64,
    max_area: f64,
    length: f64,
    longer: bool,
    aspect: f64,
    angle: f64,
    modify_normals: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            min_area: 0.0,
            max_area: 0.001,
            length: 0.01,
            longer: false,
            aspect: 10.0,
            angle: 30.0,
            modify_normals: true,
        }
    }
}

/// A number from `low` to `high` given for `opt`.
fn number(name: &str, opt: &str, value: Option<&str>, low: f64, high: f64) -> Result<f64, String> {
    let Some(v) = value else {
        return Err(format!("{name}: type {opt}=<number>"));
    };
    match v.trim().parse::<f64>() {
        Ok(x) if x.is_finite() && (low..=high).contains(&x) => Ok(x),
        _ if high == f64::MAX => Err(format!("{name}: {opt} must be {low} or more")),
        _ => Err(format!("{name}: {opt} must be {low} to {high}")),
    }
}

impl Options {
    pub(super) fn options(&self, kind: Kind) -> Vec<String> {
        let g = py_format_g;
        let yn = |b: bool| if b { "Yes" } else { "No" };
        match kind {
            Kind::CollapseMeshFacesByArea => vec![
                format!("MinimumArea={}", g(self.min_area)),
                format!("MaximumArea={}", g(self.max_area)),
            ],
            Kind::CollapseMeshFacesByEdgeLength => vec![
                format!("EdgeLength={}", g(self.length)),
                format!("Mode={}", if self.longer { "Longer" } else { "Shorter" }),
            ],
            Kind::CollapseMeshFacesByAspectRatio => {
                vec![format!("AspectRatio={}", g(self.aspect))]
            }
            Kind::Unweld => vec![
                format!("Angle={}", g(self.angle)),
                format!("ModifyNormals={}", yn(self.modify_normals)),
            ],
            _ => Vec::new(),
        }
    }

    fn set(&mut self, name: &str, opt: &str, value: Option<String>) -> Result<(), String> {
        let v = value.as_deref();
        match opt {
            "MinimumArea" => self.min_area = number(name, opt, v, 0.0, f64::MAX)?,
            "MaximumArea" => self.max_area = number(name, opt, v, 0.0, f64::MAX)?,
            "EdgeLength" => self.length = number(name, opt, v, 0.0, f64::MAX)?,
            "AspectRatio" => self.aspect = number(name, opt, v, 1.0, f64::MAX)?,
            "Angle" => self.angle = number(name, opt, v, 0.0, 180.0)?,
            "ModifyNormals" => {
                self.modify_normals = yes(value, self.modify_normals)
                    .ok_or_else(|| format!("{name}: ModifyNormals must be Yes or No"))?;
            }
            _ => {
                self.longer = match v.map(str::to_ascii_lowercase).as_deref() {
                    None => !self.longer,
                    Some("shorter") => false,
                    Some("longer") => true,
                    _ => return Err(format!("{name}: Mode must be Shorter or Longer")),
                }
            }
        }
        Ok(())
    }

    /// The option a bare number sets.
    fn main_option(kind: Kind) -> &'static str {
        match kind {
            Kind::CollapseMeshFacesByArea => "MaximumArea",
            Kind::CollapseMeshFacesByEdgeLength => "EdgeLength",
            Kind::CollapseMeshFacesByAspectRatio => "AspectRatio",
            _ => "Angle",
        }
    }
}

/// OURS prompts.
pub(super) fn prompt(kind: Kind, picked: bool) -> &'static str {
    match (kind, picked) {
        (Kind::Unweld, true) => "Press Enter to unweld:",
        (_, true) => "Press Enter to collapse the faces:",
        (Kind::Unweld, false) => "Select meshes to unweld:",
        _ => "Select meshes to collapse faces of:",
    }
}

fn why(r: Refused) -> &'static str {
    match r {
        Refused::NonManifold => "it would leave three faces on one edge",
        Refused::NoFaceLeft => "it would leave the mesh no face",
    }
}

pub(super) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(super) fn read_error(name: &str, e: hd::Error) -> String {
    format!("'{name}': {}; not changed", e.message().trim())
}

/// The change that stores `archive`, drawn as it is stored.
pub(super) fn stored(
    name: &str,
    line: String,
    archive: std::sync::Arc<[u8]>,
    faces: &[mesh_edit::Face],
    vertices: usize,
) -> Result<Edit, String> {
    let shown = hd::display::decode(&archive).map_err(|e| read_error(name, e))?;
    let hd::display::DisplayGeometry::Mesh { vertices: v, .. } = shown else {
        return Err(format!("'{name}' cannot be shown; not changed"));
    };
    // The stored faces name the vertices they use, renumbered in order.
    let (_, f) = mesh_edit::compact(&vec![[0.0; 3]; vertices], faces);
    Ok(Edit::Changed {
        line,
        archive,
        shown: Some(Geometry::Mesh {
            vertices: v,
            triangles: drawn(&f),
        }),
    })
}

fn merged_edit(
    doc: &hd::Document,
    id: hd::Id,
    name: &str,
    line: String,
    m: &Merged,
) -> Result<Edit, String> {
    let archive = doc
        .mesh_archive_merged(id, &m.points, &m.faces)
        .map_err(|e| read_error(name, e))?;
    stored(name, line, archive, &m.faces, m.points.len())
}

fn collapse_edit(
    doc: &hd::Document,
    id: hd::Id,
    name: &str,
    take: impl Fn(usize, &[mesh_edit::P3], &mesh_edit::Face) -> bool,
) -> Result<Edit, String> {
    let (v, f) = doc.mesh_faces(id).map_err(|e| read_error(name, e))?;
    match mesh_collapse::collapse_faces(&v, &f, take) {
        Ok(Some(m)) => {
            let line = format!(
                "collapsed {} of '{name}'; {} removed",
                plural(m.count, "face", "faces"),
                plural(m.removed, "face", "faces")
            );
            merged_edit(doc, id, name, line, &m)
        }
        Ok(None) => Ok(Edit::Unchanged(format!(
            "no face of '{name}' qualifies; not changed"
        ))),
        Err(r) => Err(format!("'{name}': {}; not changed", why(r))),
    }
}

/// Unwelds `cut` of one mesh; `none` says why nothing split.
fn unweld_edit(
    doc: &hd::Document,
    id: hd::Id,
    name: &str,
    cut: impl Fn(&[mesh_edit::P3], &[mesh_edit::Face]) -> std::collections::BTreeSet<[u32; 2]>,
    normals: bool,
) -> Result<Edit, String> {
    let (v, f) = doc.mesh_faces(id).map_err(|e| read_error(name, e))?;
    let Some(u) = mesh_collapse::unweld(v.len(), &f, &cut(&v, &f)) else {
        return Ok(Edit::Unchanged(format!(
            "no vertex of '{name}' splits there; not changed"
        )));
    };
    let archive = doc
        .mesh_archive_unwelded(id, &u.copies, &u.faces, normals)
        .map_err(|e| read_error(name, e))?;
    let line = format!(
        "added {} to '{name}'",
        plural(u.copies.len(), "vertex", "vertices")
    );
    let vertices = v.len() + u.copies.len();
    stored(name, line, archive, &u.faces, vertices)
}

/// The picks by object, in the order the objects were first picked.
pub(super) fn by_object<T: Copy>(picks: &[(hd::Id, T)]) -> Vec<(hd::Id, Vec<T>)> {
    let mut out: Vec<(hd::Id, Vec<T>)> = Vec::new();
    for &(id, x) in picks {
        match out.iter_mut().find(|o| o.0 == id) {
            Some(o) => o.1.push(x),
            None => out.push((id, vec![x])),
        }
    }
    out
}

impl App {
    /// The meshes were selected before the command: its values are asked next.
    pub(super) fn mesh_reduce_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn mesh_reduce_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        if let Err(e) = r.mesh_collapse.set(name, opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.mesh_collapse = r.mesh_collapse;
        self.ask_curve_tool();
        quiet()
    }

    /// At the value step: a number, or Enter to run.
    pub(super) fn mesh_reduce_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if text.is_empty() {
            let ids = r.set.clone();
            return self.mesh_reduce(&ids);
        }
        if text.trim().parse::<f64>().is_err() {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        let opt = Options::main_option(r.kind);
        self.mesh_reduce_option(opt, Some(text.to_string()))
    }

    pub(super) fn mesh_reduce(&mut self, ids: &[hd::Id]) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (kind, name, o) = (r.kind, r.kind.name(), r.mesh_collapse);
        let done = self.edit_meshes_of(name, ids, |doc, id, mesh| match kind {
            Kind::CollapseMeshFacesByArea => collapse_edit(doc, id, mesh, |_, v, f| {
                (o.min_area..=o.max_area).contains(&mesh_collapse::face_area(v, f))
            }),
            Kind::CollapseMeshFacesByEdgeLength => collapse_edit(doc, id, mesh, |_, v, f| {
                mesh_collapse::has_edge(v, f, o.length, o.longer)
            }),
            Kind::CollapseMeshFacesByAspectRatio => collapse_edit(doc, id, mesh, |_, v, f| {
                mesh_collapse::aspect_ratio(v, f) > o.aspect
            }),
            _ => unweld_edit(
                doc,
                id,
                mesh,
                |v, f| mesh_collapse::sharp_edges(v, f, o.angle),
                o.modify_normals,
            ),
        });
        self.mesh_edit_done(name, done)
    }

    pub(super) fn mesh_edit_done(
        &mut self,
        name: &str,
        done: Result<(Vec<String>, bool), String>,
    ) -> Changed {
        match done {
            Ok((lines, changed)) => self.curve_tool_end(lines.join("\n"), changed),
            Err(e) => self.curve_tool_end(format!("{name}: {e}; nothing changed"), false),
        }
    }

    pub(super) fn collapse_picked_faces(&mut self, picks: &[(hd::Id, usize)]) -> Changed {
        const NAME: &str = "CollapseMeshFace";
        let by = by_object(picks);
        let ids: Vec<hd::Id> = by.iter().map(|o| o.0).collect();
        let done = self.edit_meshes_of(NAME, &ids, |doc, id, mesh| {
            let mine = &by.iter().find(|o| o.0 == id).expect("picked").1;
            collapse_edit(doc, id, mesh, |i, _, _| mine.contains(&i))
        });
        self.mesh_edit_done(NAME, done)
    }

    pub(super) fn unweld_picked_edges(&mut self, picks: &[(hd::Id, [u32; 2])]) -> Changed {
        const NAME: &str = "UnweldEdge";
        let by = by_object(picks);
        let ids: Vec<hd::Id> = by.iter().map(|o| o.0).collect();
        let done = self.edit_meshes_of(NAME, &ids, |doc, id, mesh| {
            let mine = &by.iter().find(|o| o.0 == id).expect("picked").1;
            unweld_edit(doc, id, mesh, |_, _| mine.iter().copied().collect(), true)
        });
        self.mesh_edit_done(NAME, done)
    }

    /// UnweldVertex (#1914): every face round each picked vertex gets its own copy of it
    /// (pure_core `unweld_vertices`); ONE Undo step for all the meshes.
    pub(super) fn unweld_picked_vertices(
        &mut self,
        picks: &[(hd::Id, u32)],
        normals: bool,
    ) -> Changed {
        const NAME: &str = "UnweldVertex";
        let by = by_object(picks);
        let ids: Vec<hd::Id> = by.iter().map(|o| o.0).collect();
        let done = self.edit_meshes_of(NAME, &ids, |doc, id, mesh| {
            let mine: std::collections::BTreeSet<u32> = by
                .iter()
                .find(|o| o.0 == id)
                .expect("picked")
                .1
                .iter()
                .copied()
                .collect();
            let (v, f) = doc.mesh_faces(id).map_err(|e| read_error(mesh, e))?;
            let Some(u) = mesh_collapse::unweld_vertices(v.len(), &f, &mine) else {
                return Ok(Edit::Unchanged(format!(
                    "no picked vertex of '{mesh}' is shared by two faces; not changed"
                )));
            };
            let archive = doc
                .mesh_archive_unwelded(id, &u.copies, &u.faces, normals)
                .map_err(|e| read_error(mesh, e))?;
            let line = format!(
                "added {} to '{mesh}'",
                plural(u.copies.len(), "vertex", "vertices")
            );
            stored(mesh, line, archive, &u.faces, v.len() + u.copies.len())
        });
        self.mesh_edit_done(NAME, done)
    }

    pub(super) fn weld_picked_edges(&mut self, picks: &[(hd::Id, [u32; 2])]) -> Changed {
        const NAME: &str = "WeldEdge";
        let by = by_object(picks);
        let ids: Vec<hd::Id> = by.iter().map(|o| o.0).collect();
        let tol = crate::app::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
        let done = self.edit_meshes_of(NAME, &ids, |doc, id, mesh| {
            let mine = &by.iter().find(|o| o.0 == id).expect("picked").1;
            let (v, f) = doc.mesh_faces(id).map_err(|e| read_error(mesh, e))?;
            match mesh_collapse::weld_edges(&v, &f, mine, tol) {
                Ok(Some(m)) => {
                    let line = format!(
                        "welded {} of '{mesh}'",
                        plural(m.count, "vertex", "vertices")
                    );
                    merged_edit(doc, id, mesh, line, &m)
                }
                Ok(None) => Ok(Edit::Unchanged(format!(
                    "no other vertices of '{mesh}' are within {} of those edges; not changed",
                    py_format_g(tol)
                ))),
                Err(r) => Err(format!("'{mesh}': {}; not changed", why(r))),
            }
        });
        self.mesh_edit_done(NAME, done)
    }
}

#[cfg(test)]
#[path = "mesh_collapse_tests.rs"]
mod tests;
