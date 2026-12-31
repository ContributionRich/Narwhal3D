// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshTrim (#1744), a child module of `curves1` sharing its running-tool state. The geometry
//! is `narwhal_pure_core::mesh_split`; what cuts, and how exactly, is as in MeshSplit
//! (`mesh_on_split`).
//!
//! One mesh, then cutting objects, Enter, then the part to delete: a click on it, or a typed
//! point of it. The mesh keeps its identity, name, layer and user text; the faces the cut does
//! not take a part of stay as they are (quads too), and new vertices get their normal, colour
//! and texture data from the face they lie in. ONE Undo step.
//!
//! OURS: one part per run; the cut is shown while the part is asked for; `DeleteInput=Yes`
//! deletes the cutting objects in the same step (the trimmed mesh is changed either way, as
//! the issue's acceptance test has it, so what the option can keep is the cutters); a point on
//! the cut itself names no part and is asked for again; a mesh with n-gons is refused when it
//! is chosen.
use super::mesh_on_split::{cut_mesh, Tri};
use super::*;
use narwhal_pure_core::mesh_path::closest_point;
use narwhal_pure_core::mesh_split::{trim, Split};

const NAME: &str = "MeshTrim";

/// The mesh, once chosen, and its cut, once made.
#[derive(Default)]
pub(super) struct Session {
    mesh: Option<hd::Id>,
    cut: Option<CutMesh>,
    delete_cutters: bool,
}

struct CutMesh {
    vertices: Vec<P3>,
    faces: Vec<[u32; 4]>,
    split: Split,
    cutters: Vec<hd::Id>,
    /// What the cut approximates.
    notes: Vec<String>,
}

impl Session {
    /// The part to delete is asked for.
    pub(super) fn wants_part(&self) -> bool {
        self.cut.is_some()
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (&self.mesh, &self.cut) {
            (None, _) => "Select mesh to trim:",
            (Some(_), None) => "Select cutting objects. Press Enter when done:",
            (Some(_), Some(_)) => "Pick the part to delete:",
        }
    }

    pub(super) fn options(&self) -> Vec<String> {
        let yes = if self.delete_cutters { "Yes" } else { "No" };
        vec![format!("DeleteInput={yes}")]
    }

    /// The cut.
    pub(super) fn wires(&self) -> Vec<Vec<P3>> {
        self.cut.as_ref().map_or_else(Vec::new, |c| {
            c.split.cuts.iter().map(|c| c.ends.to_vec()).collect()
        })
    }
}

impl App {
    fn mesh_trim(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").mesh_trim
    }

    /// The object steps: the mesh, then the cutters.
    pub(super) fn mesh_trim_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let done = match self.mesh_trim().mesh {
            None => self.mesh_trim_mesh(ids),
            Some(id) => match self.mesh_trim_cut(id, ids) {
                Ok(true) => Ok(()),
                Ok(false) => {
                    let none = "the cutting objects do not cut the mesh into parts";
                    return self.curve_tool_end(format!("{NAME}: {none}; nothing changed"), false);
                }
                Err(e) => Err(e),
            },
        };
        match done {
            Ok(()) => {
                self.scene.selected.clear();
                self.ask_curve_tool();
                quiet()
            }
            Err(e) => self.curve_tool_say(format!("{NAME}: {e}"), false),
        }
    }

    fn mesh_trim_mesh(&mut self, ids: &[hd::Id]) -> Result<(), String> {
        let [id] = *ids else {
            return Err("select one mesh".into());
        };
        self.mesh_of(id)?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let same = (doc.mesh_faces(id)).and_then(|f| doc.mesh_archive_cut(id, &[], &[], &[], &f.1));
        if let Err(e) = same {
            let name = self.label_of(id);
            let ngons = e.message().contains("n-gons");
            return Err(if ngons {
                format!("'{name}' has n-gons; trimming those is not implemented yet")
            } else {
                format!("'{name}': {}", e.message().trim())
            });
        }
        self.mesh_trim().mesh = Some(id);
        Ok(())
    }

    /// Cuts mesh `id`; whether that divides it.
    fn mesh_trim_cut(&mut self, id: hd::Id, ids: &[hd::Id]) -> Result<bool, String> {
        let cutters = (ids.iter())
            .map(|&c| self.cutter_of(c).map(|cutter| (c, cutter)))
            .collect::<Result<Vec<_>, _>>()?;
        let along = self.cut_along(&cutters)?;
        let (vertices, triangles) = self.mesh_of(id)?;
        let mut away = vec![0.0; cutters.len()];
        let how = (along, self.model_tolerance());
        let Some(split) = cut_mesh(id, (&vertices, &triangles), &cutters, how, &mut away)? else {
            return Ok(false);
        };
        let size = vertices
            .iter()
            .flatten()
            .fold(1.0f64, |m, x| m.max(x.abs()));
        let notes = self.cut_notes(NAME, &cutters, &away, size);
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (_, faces) = (doc.mesh_faces(id)).map_err(|e| e.message().trim().to_string())?;
        self.mesh_trim().cut = Some(CutMesh {
            vertices,
            faces,
            split,
            cutters: ids.iter().copied().filter(|c| *c != id).collect(),
            notes,
        });
        Ok(true)
    }

    /// A click: the front-most part under it.
    pub(super) fn mesh_trim_click(&mut self, x: f64, y: f64) -> Changed {
        let Some((o, d)) = self.view_camera(x, y).map(|c| c.ray(x, y)) else {
            return quiet();
        };
        let Some(cut) = &self.mesh_trim().cut else {
            return quiet();
        };
        let hit = |(v, t): (&[P3], &[Tri])| {
            t.iter()
                .filter_map(|t| {
                    let [a, b, c] = t.map(|i| v[i as usize]);
                    crate::pick::ray_triangle(o, d, a, b, c)
                })
                .min_by(f64::total_cmp)
        };
        let part = (cut.split.pieces.iter().enumerate())
            .filter_map(|(k, p)| Some((k, hit((&p.vertices, &p.triangles))?)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        match part {
            Some((k, _)) => self.mesh_trim_without(k),
            None => quiet(),
        }
    }

    /// A typed point: the part it is on.
    pub(super) fn mesh_trim_point(&mut self, q: P3) -> Changed {
        let tolerance = self.model_tolerance();
        let Some(cut) = &self.mesh_trim().cut else {
            return quiet();
        };
        let mut at: Vec<(f64, usize)> = (cut.split.pieces.iter().enumerate())
            .filter_map(|(k, p)| {
                closest_point(&p.vertices, &p.triangles, q).map(|h| (h.distance, k))
            })
            .collect();
        at.sort_by(|a, b| a.0.total_cmp(&b.0));
        let wrong = match at[..] {
            [(near, _), ..] if near > tolerance => "that point is not on the mesh",
            [(near, _), (next, _), ..] if next - near <= cut.split.round => {
                "that point is on the cut; pick inside a part"
            }
            [(_, k), ..] => return self.mesh_trim_without(k),
            [] => "that point is not on the mesh",
        };
        self.curve_tool_say(format!("{NAME}: {wrong}"), false)
    }

    pub(super) fn mesh_trim_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let s = self.mesh_trim();
        if opt != "DeleteInput" {
            let no = format!("{NAME}: the {opt} option is not implemented yet");
            return self.curve_tool_say(no, false);
        }
        match yes(value, s.delete_cutters) {
            Some(b) => {
                s.delete_cutters = b;
                self.ask_curve_tool();
                quiet()
            }
            None => self.curve_tool_say(format!("{NAME}: DeleteInput must be Yes or No"), false),
        }
    }

    /// Deletes part `gone`, ONE Undo step.
    fn mesh_trim_without(&mut self, gone: usize) -> Changed {
        match self.mesh_trim_run(gone) {
            Ok(lines) => self.curve_tool_end(lines.join("\n"), true),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn mesh_trim_run(&mut self, gone: usize) -> Result<Vec<String>, String> {
        let s = std::mem::take(self.mesh_trim());
        let (Some(id), Some(cut)) = (s.mesh, s.cut) else {
            return Err("there is no cut".into());
        };
        let name = self.label_of(id);
        let left = trim(&cut.vertices, &cut.faces, &cut.split, gone)
            .ok_or_else(|| format!("'{name}' cannot be trimmed there"))?;
        let authority = self.history.authority.as_mut().ok_or("no document")?;
        let says = |e: hd::Error| e.message().trim().to_string();
        let mut o = (authority.doc.object(id))
            .ok_or_else(|| format!("'{name}' is gone"))?
            .clone();
        let (corners, shares, points): (Vec<_>, Vec<_>, Vec<_>) = {
            let a = &left.added;
            (
                a.iter().map(|a| a.corners).collect(),
                a.iter().map(|a| a.shares).collect(),
                a.iter().map(|a| a.point).collect(),
            )
        };
        let archive = (authority.doc)
            .mesh_archive_cut(id, &corners, &shares, &points, &left.faces)
            .map_err(|e| format!("'{name}': {}", says(e)))?;
        o.geometry.payload = hd::Payload::Archive(archive);
        let cutters = if s.delete_cutters {
            cut.cutters
        } else {
            Vec::new()
        };
        let mut lines = vec![match cutters.len() {
            0 => format!("{NAME}: trimmed '{name}'"),
            n => format!("{NAME}: trimmed '{name}' and deleted {n} cutting object(s)"),
        }];
        authority.step(NAME, |t| {
            t.replace_object(o)?;
            for c in cutters {
                t.delete_object(c)?;
            }
            Ok(())
        })?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        lines.extend(cut.notes);
        Ok(lines)
    }
}

#[cfg(test)]
#[path = "mesh_trim_tests.rs"]
mod tests;
