// SPDX-License-Identifier: GPL-3.0-or-later
//! RemoveAllNakedMicroEdges (#1913): naked edges of surfaces and polysurfaces shorter than
//! the model's absolute tolerance are taken out of their loops (geometry_core
//! `remove_naked_micro_edges_v1`, ShapeFix): surfaces, shared edges and the curves of every
//! other edge stay as they are. Whole objects, a preselection at once; the work runs on the
//! exact worker in a live session. ONE Undo record for all changed objects, none when no
//! object changed.
//!
//! MEASURED (help, SplitEdge page): the command removes very small single naked edges that
//! fold or loop back and have no edge to join to; it has no options.
//! OURS: "very small" is shorter than the absolute tolerance; a loop of one micro edge alone
//! is left and told; the wording; meshes and surfaces without an exact master are left out
//! by name (an untrimmed surface has four long edges and nothing to remove).
use super::exactcmds::{quiet, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use std::sync::Arc;

const NAME: &str = "RemoveAllNakedMicroEdges";
pub(super) const PROMPT: &str =
    "Select surfaces or polysurfaces to remove naked micro edges from. Press Enter when done:";

/// An object to look at: its exact master and format, or none for a plain surface.
struct Input {
    id: hd::Id,
    label: String,
    master: Option<(Arc<[u8]>, u32)>,
}

impl App {
    /// The command starts; a preselection runs at once.
    pub(super) fn micro_edges_start(&mut self, mut r: Running) -> Changed {
        r.step = Step::Objects;
        r.set = self.selected_ids();
        let ready = !r.set.is_empty();
        self.exc = Some(r);
        if ready {
            return self.micro_edges_run();
        }
        self.sync();
        quiet()
    }

    pub(super) fn micro_edges_input(&mut self, text: &str) -> Changed {
        if !text.is_empty() {
            return self.exc_say(format!("{NAME}: unknown option {text}"));
        }
        let set = self.selected_ids();
        if set.is_empty() {
            return self.exc_end(format!("{NAME} cancelled"), false);
        }
        self.exc.as_mut().expect("running").set = set;
        self.micro_edges_run()
    }

    fn micro_edges_run(&mut self) -> Changed {
        let set = self.exc.as_ref().map_or(Vec::new(), |r| r.set.clone());
        let Some(a) = self.history.authority.as_ref() else {
            return self.exc_end(format!("{NAME}: no document"), false);
        };
        let (mut inputs, mut out) = (Vec::new(), Vec::new());
        for id in set {
            let label = self.label_of(id);
            let master = match self.geometry_of(id) {
                Some(Geometry::Mesh { .. }) => {
                    out.push(format!("'{label}' is a mesh"));
                    continue;
                }
                Some(Geometry::Brep { faces, edges })
                    if crate::authority::surface_object(&faces, &edges)
                        && a.doc.object(id).is_some_and(|o| o.master.is_none()) =>
                {
                    None
                }
                Some(Geometry::Brep { .. } | Geometry::Solid(_)) => {
                    match a.doc.master_source(id, NAME) {
                        Ok(m) => Some(m),
                        Err(e) => {
                            out.push(format!("'{label}': {}", e.message()));
                            continue;
                        }
                    }
                }
                _ => {
                    out.push(format!("'{label}' is not a surface or polysurface"));
                    continue;
                }
            };
            inputs.push(Input { id, label, master });
        }
        if inputs.is_empty() {
            return self.exc_end(format!("{NAME}: {}", out.join("; ")), false);
        }
        let tolerance = self.model_tolerance();
        self.face_edit_spawn(
            super::exactcmds::Kind::RemoveAllNakedMicroEdges,
            move || made(inputs, tolerance, out),
        )
    }
}

fn edges(n: u32) -> String {
    if n == 1 {
        "1 naked micro edge".into()
    } else {
        format!("{n} naked micro edges")
    }
}

/// The exact work (the worker's in a live session).
fn made(inputs: Vec<Input>, tolerance: f64, mut out: Vec<String>) -> Result<FaceEditMade, String> {
    let mut m = FaceEditMade::default();
    let (mut removed, mut left, mut changed, mut done) = (0, 0, 0, 0);
    for Input { id, label, master } in inputs {
        let Some((bytes, format)) = master else {
            done += 1;
            continue;
        };
        let r = match hd::Document::naked_micro_edges_removed(&bytes, tolerance, format) {
            Ok(r) => r,
            Err(e) => {
                out.push(format!("'{label}': {}", e.message()));
                continue;
            }
        };
        if let Some(b) = r.bytes {
            m.replace.push((id, prepared(b)?.0));
            changed += 1;
        }
        done += 1;
        removed += r.removed;
        left += r.left;
    }
    if done == 0 {
        return Err(out.join("; "));
    }
    let mut said = Vec::new();
    if left > 0 {
        said.push(format!(
            "{} left: each is a loop alone, or could not be taken out exactly",
            edges(left)
        ));
    }
    if !out.is_empty() {
        said.push(format!("left out: {}", out.join("; ")));
    }
    if !said.is_empty() {
        m.said = Some(format!("{NAME}: {}", said.join("; ")));
    }
    m.report = if removed == 0 {
        format!("{NAME}: no naked micro edges found; nothing changed")
    } else {
        format!(
            "{NAME}: removed {} from {changed} object(s)",
            edges(removed)
        )
    };
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Other objects are left out by name, and make no Undo step.
    #[test]
    fn other_objects_are_left_out_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        let before = undos(&a);
        typed(&mut a, "RemoveAllNakedMicroEdges\n");
        assert!(
            last(&a).ends_with("is not a surface or polysurface"),
            "{}",
            last(&a)
        );
        assert_eq!(undos(&a), before);
        a.scene.selected.clear();
        typed(&mut a, "RemoveAllNakedMicroEdges\n");
        assert_eq!(a.prompt(), PROMPT);
        typed(&mut a, "Tolerance=1\n");
        assert!(
            last(&a).ends_with("unknown option Tolerance=1"),
            "{}",
            last(&a)
        );
        typed(&mut a, "\n");
        assert_eq!(last(&a), "RemoveAllNakedMicroEdges cancelled");
    }

    #[cfg(feature = "exact")]
    mod exact {
        use super::super::super::boolean_bg_tests::{doc, wait};
        use super::*;

        extern "C" {
            fn narwhal_geometry_core_kernel_cmds_fixture_v1(
                kind: u32,
                size: f64,
                output: *mut u8,
                capacity: usize,
            ) -> i64;
        }

        /// The kernel's test square with a naked edge `size` long (none: 0), selected.
        fn with(size: f64) -> (App, hd::Id) {
            let call = |o: *mut u8, c: usize| unsafe {
                narwhal_geometry_core_kernel_cmds_fixture_v1(0, size, o, c)
            };
            let n = call(std::ptr::null_mut(), 0);
            let mut b = vec![0u8; n as usize];
            assert_eq!(call(b.as_mut_ptr(), b.len()), n);
            let mut a = app();
            a.ensure_authority().unwrap();
            let g = Geometry::Solid(crate::exact::Source::Master(b));
            a.history.add(&mut a.scene.doc, g).unwrap();
            a.scene.rebuild();
            a.sync();
            a.scene.selected = vec![0];
            let id = hd::Id(a.scene.doc.objects[0].id);
            (a, id)
        }

        fn drawn_edges(a: &App, id: hd::Id) -> usize {
            a.scene
                .exact
                .get(&id.0)
                .expect("displayed exact")
                .edges
                .len()
        }

        /// Acceptance: the micro edge goes in one Undo step, the other edges stay, and Undo
        /// gives back the very object.
        #[test]
        fn a_micro_edge_is_removed_and_undone() {
            let (mut a, id) = with(1e-4);
            let source = doc(&a).object(id).unwrap().clone();
            assert_eq!(drawn_edges(&a, id), 5);
            let before = undos(&a);
            typed(&mut a, "RemoveAllNakedMicroEdges\n");
            assert_eq!(
                last(&a),
                "RemoveAllNakedMicroEdges: removed 1 naked micro edge from 1 object(s)"
            );
            assert_eq!(drawn_edges(&a, id), 4);
            assert_eq!(undos(&a), before + 1);
            let now = doc(&a).object(id).unwrap().clone();
            assert_eq!(now.attributes, source.attributes);
            typed(&mut a, "Undo\n");
            assert!(*doc(&a).object(id).unwrap() == source);
        }

        /// Acceptance: an object without micro edges is not changed and makes no Undo step.
        #[test]
        fn no_micro_edge_no_change_no_undo() {
            let (mut a, id) = with(0.0);
            let source = doc(&a).object(id).unwrap().clone();
            let before = undos(&a);
            typed(&mut a, "RemoveAllNakedMicroEdges\n");
            assert_eq!(
                last(&a),
                "RemoveAllNakedMicroEdges: no naked micro edges found; nothing changed"
            );
            assert!(*doc(&a).object(id).unwrap() == source);
            assert_eq!(undos(&a), before);
        }

        /// In a live session the kernel works on the worker, and the result is the same.
        #[test]
        fn a_live_session_removes_on_the_worker() {
            let (mut a, id) = with(1e-4);
            a.background_exact = true;
            let before = undos(&a);
            typed(&mut a, "RemoveAllNakedMicroEdges\n");
            assert_eq!(undos(&a), before, "not yet");
            wait(&mut a);
            assert_eq!(drawn_edges(&a, id), 4);
            assert_eq!(undos(&a), before + 1);
        }
    }
}
