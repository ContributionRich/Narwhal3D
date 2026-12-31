// SPDX-License-Identifier: GPL-3.0-or-later
//! OffsetMesh (#1742): a mesh with every vertex moved `Distance` along its vertex normal, or
//! with `Solid=Yes` the closed mesh between the two. The geometry is
//! `narwhal_pure_core::mesh_offset`; the result is made from the stored mesh, so colours,
//! texture data and user text stay. ONE Undo step.
//!
//! MEASURED (help): Solid adds a wall that joins the original and the offset mesh; BothSides
//! offsets to both sides, each by the distance; DeleteInput deletes the original.
//! OURS: a negative distance goes to the other side of the normals; with BothSides=Yes and
//! Solid=Yes the two offsets are joined and the original is not part of it; Solid=Yes makes a
//! closed input hollow; Solid=Yes on a mesh with n-gons is not implemented yet; the first
//! values, the prompts and the wording. A number sets Distance and Enter runs; the values
//! are kept until the program closes.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mesh_offset::{moved, shell, vertex_normals, Refused};

const NAME: &str = "OffsetMesh";

/// The options, on the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct Options {
    distance: f64,
    solid: bool,
    both_sides: bool,
    delete_input: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            distance: 1.0,
            solid: false,
            both_sides: false,
            delete_input: false,
        }
    }
}

impl Options {
    pub(super) fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        vec![
            format!("Distance={}", py_format_g(self.distance)),
            format!("Solid={}", yn(self.solid)),
            format!("BothSides={}", yn(self.both_sides)),
            format!("DeleteInput={}", yn(self.delete_input)),
        ]
    }

    fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let flag = match option {
            "Distance" => {
                self.distance = match value.as_deref().map(|v| v.trim().parse::<f64>()) {
                    Some(Ok(0.0)) => return Err("Distance cannot be 0".into()),
                    Some(Ok(d)) if d.is_finite() => d,
                    _ => return Err("Distance needs a number, as Distance=2".into()),
                };
                return Ok(());
            }
            "Solid" => &mut self.solid,
            "BothSides" => &mut self.both_sides,
            _ => &mut self.delete_input,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }
}

fn why(r: Refused) -> String {
    let at = |p: P3| p.map(py_format_g).join(",");
    match r {
        Refused::NoFaces => "has no faces that can be read".into(),
        Refused::Disagree => {
            "has faces that point to different sides (UnifyMeshNormals turns them)".into()
        }
        Refused::OneSided => "has only one side".into(),
        Refused::NoNormal(p) => format!("has no normal at the vertex {}", at(p)),
        Refused::Distance(p) => {
            format!("cannot move by this distance at the vertex {}", at(p))
        }
        Refused::NonManifold => {
            "has an edge with more than two faces, so it has no Solid offset".into()
        }
        Refused::Pinched(p) => format!(
            "has a boundary that touches itself at the vertex {}, so it has no Solid offset",
            at(p)
        ),
    }
}

/// The archives OffsetMesh makes of mesh `id`.
fn made(doc: &hd::Document, id: hd::Id, o: Options) -> Result<Vec<std::sync::Arc<[u8]>>, String> {
    let err = |e: hd::Error| format!("cannot be offset: {}", e.message().trim());
    let (v, f) = doc.mesh_faces(id).map_err(err)?;
    let n = vertex_normals(&v, &f).map_err(why)?;
    let to = |d: f64| moved(&v, &n, d).map_err(why);
    if !o.solid {
        let mut out = vec![to(o.distance)?];
        if o.both_sides {
            out.push(to(-o.distance)?);
        }
        return out
            .iter()
            .map(|p| doc.mesh_archive_offset(id, p, None).map_err(err))
            .collect();
    }
    if doc.mesh_ngon_count(id).map_err(err)? > 0 {
        return Err("has n-gons: Solid=Yes on it is not implemented yet".into());
    }
    let faces = shell(&v, &f).map_err(why)?;
    let other = if o.both_sides { -o.distance } else { 0.0 };
    // The copy farther along the normals comes first: it keeps its faces.
    let mut points = to(o.distance.max(other))?;
    points.extend(to(o.distance.min(other))?);
    let archive = doc.mesh_archive_offset(id, &points, Some(&faces));
    Ok(vec![archive.map_err(err)?])
}

impl App {
    /// The mesh is chosen: its distance and options are next.
    pub(super) fn offset_mesh_begin(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = ids else {
            self.scene.selected.clear();
            return self.curve_tool_say(format!("{NAME}: select one mesh"), false);
        };
        if !matches!(self.geometry_of(*id), Some(Geometry::Mesh { .. })) {
            self.scene.selected.clear();
            let name = self.label_of(*id);
            return self.curve_tool_say(format!("{NAME}: '{name}' is not a mesh"), false);
        }
        self.crv_tool.as_mut().expect("running").first = Some(*id);
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn offset_mesh_option(&mut self, option: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.offset_mesh.set(option, value) {
            return self.curve_tool_say(format!("{NAME}: {e}"), false);
        }
        self.offset_mesh = r.offset_mesh;
        self.ask_curve_tool();
        quiet()
    }

    /// At the distance step: a number, or Enter to run.
    pub(super) fn offset_mesh_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return match self.offset_mesh_run() {
                Ok(said) => self.curve_tool_end(format!("{NAME}: {said}"), true),
                Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
            };
        }
        if text.trim().parse::<f64>().is_err() {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        self.offset_mesh_option("Distance", Some(text.to_string()))
    }

    fn offset_mesh_run(&mut self) -> Result<String, String> {
        self.ensure_authority()?;
        let r = self.crv_tool.as_ref().expect("running");
        let (id, o) = (r.first.ok_or("there is no mesh")?, r.offset_mesh);
        let name = self.label_of(id);
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let named = |e: String| format!("'{name}' {e}");
        let attributes = &doc.object(id).ok_or("the mesh is gone")?.attributes;
        let mut parts = Vec::new();
        for archive in made(doc, id, o).map_err(named)? {
            let mut part = doc
                .new_object(archive, attributes.layer)
                .map_err(|e| named(e.message().trim().to_string()))?;
            part.attributes = attributes.clone();
            parts.push(part);
        }
        let new: Vec<[u8; 16]> = parts.iter().map(|p| p.id.0).collect();
        self.history
            .authority
            .as_mut()
            .ok_or("no document")?
            .step(NAME, |t| {
                if o.delete_input {
                    t.delete_object(id)?;
                }
                for part in parts {
                    t.add_object(part)?;
                }
                Ok(())
            })?;
        self.history.refresh(&mut self.scene.doc)?;
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = new;
        Ok(format!(
            "offset '{name}' by {}{}{}",
            py_format_g(o.distance),
            if o.both_sides { " to both sides" } else { "" },
            if o.solid { " as one closed mesh" } else { "" }
        ))
    }
}

#[cfg(test)]
#[path = "offset_mesh_tests.rs"]
mod tests;
