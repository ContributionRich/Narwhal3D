// SPDX-License-Identifier: GPL-3.0-or-later
//! RepairMesh (#1792): one mesh is checked step by step, for degenerate faces, duplicate
//! faces, unwelded edges, non-manifold edges and naked edges. A step that finds something
//! says so and asks; only Yes changes anything. The checks and repairs are
//! `narwhal_pure_core::mesh_repair`: they change the face list alone, so every vertex that
//! stays keeps its place, colour and texture data. All accepted repairs are stored together
//! as ONE Undo step at the end; Esc at any question leaves the mesh as it was.
//!
//! OURS: the prompts and wording; Enter answers Yes for degenerate and duplicate faces and No
//! for the edges, which a good mesh can have (a crease, an open sheet); non-manifold edges
//! come before naked ones, since a hanging face has naked edges of its own; the repair of a
//! non-manifold edge deletes the faces that hang from it. A mesh with n-gons is not
//! implemented yet.
use super::*;
use crate::app::meshcmds::{drawn, Edit};
use narwhal_pure_core::mesh_edit::{compact, Face};
use narwhal_pure_core::mesh_repair::{find, Cannot, Found, How, Repair, Step, STEPS};

const NAME: &str = "RepairMesh";

/// The mesh in repair.
pub(super) struct Session {
    id: hd::Id,
    name: String,
    vertices: Vec<P3>,
    /// The faces with every repair accepted so far.
    faces: Vec<Face>,
    /// The next entry of `STEPS`.
    next: usize,
    /// What is asked: the step, how many problems, and the repair.
    asked: Option<(Step, usize, Repair)>,
    /// What was done and what stays, for the last line.
    done: Vec<String>,
    stays: Vec<String>,
    welded: bool,
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn problems(step: Step, n: usize) -> String {
    count(
        n,
        match step {
            Step::DegenerateFaces => "degenerate face",
            Step::DuplicateFaces => "duplicate face",
            Step::UnweldedEdges => "unwelded edge",
            Step::NonManifoldEdges => "non-manifold edge",
            Step::NakedEdges => "naked edge",
        },
    )
}

fn enter_is_yes(step: Step) -> bool {
    matches!(step, Step::DegenerateFaces | Step::DuplicateFaces)
}

/// What the repair would do, as a question.
fn question(how: How) -> String {
    match how {
        How::Degenerate { removed: 0, .. } => "Make triangles of them?".into(),
        How::Degenerate { removed, reshaped } => format!(
            "Remove {}{}?",
            count(removed, "face"),
            if reshaped > 0 {
                format!(" and make {} of the rest", count(reshaped, "triangle"))
            } else {
                String::new()
            }
        ),
        How::Duplicate { removed } => format!("Remove {}?", count(removed, "face")),
        How::Weld => "Weld them?".into(),
        How::Hanging { removed, .. } => {
            format!("Delete {} hanging from them?", count(removed, "face"))
        }
        How::Fill { holes, added, .. } => format!(
            "Fill {} with {}?",
            count(holes, "hole"),
            count(added, "face")
        ),
    }
}

/// What the repair did, and what it left.
fn said(step: Step, n: usize, how: How) -> (String, Option<String>) {
    match how {
        How::Degenerate { removed, reshaped } => {
            let gone = format!("removed {}", count(removed, "degenerate face"));
            let made = format!("made {} of degenerate quads", count(reshaped, "triangle"));
            let line = match (removed, reshaped) {
                (_, 0) => gone,
                (0, _) => made,
                _ => format!("{gone}, {made}"),
            };
            (line, None)
        }
        How::Duplicate { removed } => (
            format!("removed {}", count(removed, "duplicate face")),
            None,
        ),
        How::Weld => (format!("welded {}", problems(step, n)), None),
        How::Hanging { removed, left } => (
            format!("deleted {}", count(removed, "hanging face")),
            (left > 0).then(|| problems(step, left)),
        ),
        How::Fill { holes, added, open } => (
            format!(
                "filled {} with {}",
                count(holes, "hole"),
                count(added, "face")
            ),
            (open > 0).then(|| count(open, "open border")),
        ),
    }
}

fn why(c: Cannot) -> &'static str {
    match c {
        Cannot::NoFaceLeft => "no face would be left (Delete removes the object)",
        Cannot::Collapses => "a face with an edge of no length would collapse",
        Cannot::NothingHangs => "no faces hang from a part that goes on without them",
        Cannot::NoHole => "there is no hole that new faces can close",
        Cannot::Crack => "they are cracks that only faces without area could close",
        Cannot::Unclear => {
            "faces beside an open border disagree or share an edge with two others \
             (UnifyMeshNormals turns them)"
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec!["Yes".into(), "No".into()]
    }

    pub(super) fn prompt(&self) -> String {
        let Some((step, n, repair)) = &self.asked else {
            return String::new();
        };
        format!(
            "{} in '{}'. {} Press Enter for {}",
            problems(*step, *n),
            self.name,
            question(repair.how),
            if enter_is_yes(*step) { "Yes" } else { "No" }
        )
    }

    /// Goes on to the next step with a repair to ask about. Problems without one are
    /// returned, a line each.
    fn advance(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        while self.asked.is_none() && self.next < STEPS.len() {
            let step = STEPS[self.next];
            self.next += 1;
            let Some(Found { count, repair }) = find(step, &self.vertices, &self.faces) else {
                continue;
            };
            match repair {
                Ok(r) => self.asked = Some((step, count, r)),
                Err(c) => {
                    let what = problems(step, count);
                    lines.push(format!(
                        "{NAME}: {what} in '{}', not repaired: {}",
                        self.name,
                        why(c)
                    ));
                    self.stays.push(what);
                    if c == Cannot::NoFaceLeft {
                        self.next = STEPS.len(); // nothing is left to look at
                    }
                }
            }
        }
        lines
    }

    fn answer(&mut self, accepted: bool) {
        let Some((step, n, repair)) = self.asked.take() else {
            return;
        };
        if !accepted {
            self.stays.push(problems(step, n));
            return;
        }
        let (done, left) = said(step, n, repair.how);
        self.done.push(done);
        self.stays.extend(left);
        self.welded |= repair.how == How::Weld;
        self.faces = repair.faces;
    }
}

impl App {
    /// The mesh is chosen: the first question, or the end when there is none.
    pub(super) fn repair_mesh_begin(&mut self, ids: &[hd::Id]) -> Changed {
        let refuse = |a: &mut App, e: String| {
            a.scene.selected.clear();
            a.curve_tool_say(format!("{NAME}: {e}"), false)
        };
        let [id] = *ids else {
            return refuse(self, "select one mesh".into());
        };
        let name = self.label_of(id);
        if !matches!(self.geometry_of(id), Some(Geometry::Mesh { .. })) {
            return refuse(self, format!("'{name}' is not a mesh"));
        }
        let read = self.ensure_authority().and_then(|()| {
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let err = |e: hd::Error| format!("'{name}' cannot be read: {}", e.message().trim());
            if doc.mesh_ngon_count(id).map_err(err)? > 0 {
                return Err(format!("'{name}' has n-gons: not implemented yet"));
            }
            doc.mesh_faces(id).map_err(err)
        });
        let (vertices, faces) = match read {
            Ok(mesh) => mesh,
            Err(e) => return refuse(self, e),
        };
        let r = self.crv_tool.as_mut().expect("running");
        r.first = Some(id);
        r.repair_mesh = Some(Session {
            id,
            name,
            vertices,
            faces,
            next: 0,
            asked: None,
            done: Vec::new(),
            stays: Vec::new(),
            welded: false,
        });
        self.repair_mesh_next()
    }

    /// `Yes` or `No`, typed or clicked; Enter takes the answer the prompt names.
    pub(super) fn repair_mesh_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let s = r.repair_mesh.as_mut().expect("asked");
        let accepted = if text.trim().is_empty() {
            s.asked.as_ref().map(|(step, ..)| enter_is_yes(*step))
        } else {
            narwhal_pure_core::options_coerce::parse_bool(text)
        };
        let Some(accepted) = accepted else {
            return self.curve_tool_say(format!("{NAME}: answer Yes or No"), false);
        };
        s.answer(accepted);
        self.repair_mesh_next()
    }

    fn repair_mesh_next(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let s = r.repair_mesh.as_mut().expect("begun");
        for line in s.advance() {
            self.hud.cmd.message(line);
        }
        if s.asked.is_some() {
            self.ask_curve_tool();
            return quiet();
        }
        let s = r.repair_mesh.take().expect("begun");
        let name = &s.name;
        if s.done.is_empty() {
            return self.curve_tool_end(
                if s.stays.is_empty() {
                    format!("{NAME}: no problems found in '{name}'")
                } else {
                    format!(
                        "{NAME}: '{name}' not changed; it has {}",
                        s.stays.join(", ")
                    )
                },
                false,
            );
        }
        let mut line = format!("{} in '{name}'", s.done.join("; "));
        if !s.stays.is_empty() {
            line += &format!("; still there: {}", s.stays.join(", "));
        }
        let stored = self.edit_meshes_of(NAME, &[s.id], |doc, id, _| {
            let archive = if s.welded {
                doc.mesh_archive_merged(id, &s.vertices, &s.faces)
            } else {
                doc.mesh_archive_with_faces(id, &s.faces)
            };
            let (vertices, faces) = compact(&s.vertices, &s.faces);
            Ok(Edit::Changed {
                line: line.clone(),
                archive: archive
                    .map_err(|e| format!("'{name}': {}; not changed", e.message().trim()))?,
                shown: Some(Geometry::Mesh {
                    vertices,
                    triangles: drawn(&faces),
                }),
            })
        });
        match stored {
            Ok((lines, changed)) => self.curve_tool_end(lines.join("\n"), changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }
}

#[cfg(test)]
#[path = "repair_mesh_tests.rs"]
mod tests;
