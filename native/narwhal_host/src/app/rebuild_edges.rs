// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildEdges (#1557): edges that drifted from their faces get new 3-D curves from the
//! trims of those faces (geometry_core `rebuild_edges_v1`: surfaces, trims and every edge
//! within `Tolerance` stay as they are). Whole objects, a preselection at once; the work runs
//! on the exact worker in a live session. ONE Undo record in every run, also when no edge was
//! off: such an object is recorded as it is, byte for byte.
//!
//! OURS: the line before the result, which tells what was off, by how much, and what is
//! approximate; an edge whose faces are themselves apart is left and told; an untrimmed
//! surface has no edge curves of its own and counts as in order; `Tolerance` is kept for the
//! session. Meshes and surfaces without an exact master are left out by name.
use super::exactcmds::{quiet, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use std::sync::Arc;

const NAME: &str = "RebuildEdges";
pub(super) const TOLERANCE: f64 = 1e-5;

/// An object to look at: its exact master and format, or none for a plain surface.
struct Input {
    id: hd::Id,
    label: String,
    master: Option<(Arc<[u8]>, u32)>,
}

impl App {
    /// The command starts; a preselection runs at once.
    pub(super) fn rebuild_edges_start(&mut self, mut r: Running) -> Changed {
        r.step = Step::Objects;
        r.set = self.selected_ids();
        let ready = !r.set.is_empty();
        self.exc = Some(r);
        if ready {
            return self.rebuild_edges_run();
        }
        self.sync();
        quiet()
    }

    pub(super) fn rebuild_edges_prompt(&self, step: Step) -> String {
        let t = py_format_g(self.rebuild_tolerance);
        match step {
            Step::Tolerance => format!("Tolerance <{t}>:"),
            _ => format!("Select surfaces to rebuild edges ( Tolerance={t} ):"),
        }
    }

    pub(super) fn rebuild_edges_input(&mut self, text: &str) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let asked = r.step == Step::Tolerance;
        if text.is_empty() && !asked {
            let set = self.selected_ids();
            if set.is_empty() {
                return self.exc_end(format!("{NAME} cancelled"), false);
            }
            self.exc.as_mut().expect("running").set = set;
            return self.rebuild_edges_run();
        }
        let value = match text.split_once('=') {
            _ if asked => text,
            Some((o, v)) if o.trim().eq_ignore_ascii_case("Tolerance") => v.trim(),
            None if text.eq_ignore_ascii_case("Tolerance") => {
                r.step = Step::Tolerance;
                self.sync();
                return quiet();
            }
            _ => return self.exc_say(format!("{NAME}: unknown option {text}")),
        };
        r.step = Step::Objects;
        // Enter keeps the value.
        if !value.is_empty() {
            match value.parse::<f64>() {
                Ok(v) if v > 0.0 && v.is_finite() => self.rebuild_tolerance = v,
                _ => {
                    return self.exc_say(format!("{NAME}: Tolerance must be a number above 0"));
                }
            }
        }
        self.sync();
        quiet()
    }

    fn rebuild_edges_run(&mut self) -> Changed {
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
        let tolerance = self.rebuild_tolerance;
        self.face_edit_spawn(super::exactcmds::Kind::RebuildEdges, move || {
            made(inputs, tolerance, out)
        })
    }
}

/// The exact work (the worker's in a live session).
fn made(inputs: Vec<Input>, tolerance: f64, mut out: Vec<String>) -> Result<FaceEditMade, String> {
    let mut m = FaceEditMade::default();
    let (mut rebuilt, mut approx, mut left) = (0, 0, 0);
    let (mut before, mut after, mut worst) = (0.0f64, 0.0f64, 0.0f64);
    let mut done = 0;
    for Input { id, label, master } in inputs {
        let Some((bytes, format)) = master else {
            m.rewrite.push(id);
            done += 1;
            continue;
        };
        let r = match hd::Document::edges_rebuilt(&bytes, tolerance, format) {
            Ok(r) => r,
            Err(e) => {
                out.push(format!("'{label}': {}", e.message()));
                continue;
            }
        };
        match r.bytes {
            Some(b) => m.replace.push((id, prepared(b)?.0)),
            None => m.rewrite.push(id),
        }
        done += 1;
        rebuilt += r.rebuilt;
        approx += r.approximate;
        left += r.left;
        before = before.max(r.before);
        after = after.max(r.after);
        worst = worst.max(r.worst);
    }
    if done == 0 {
        return Err(out.join("; "));
    }
    let edges = |n: u32| {
        if n == 1 {
            "1 edge".into()
        } else {
            format!("{n} edges")
        }
    };
    let mut said = Vec::new();
    if rebuilt > 0 {
        let how = match approx {
            0 => format!("exact: largest deviation {}", py_format_g(after)),
            n => format!(
                "{} approximate: largest deviation {}",
                edges(n),
                py_format_g(after)
            ),
        };
        said.push(format!(
            "new curves for {}, up to {} off the faces before ({how})",
            edges(rebuilt),
            py_format_g(before)
        ));
    }
    if left > 0 {
        said.push(format!(
            "{} still up to {} off, because the trims of the faces are apart there",
            edges(left),
            py_format_g(worst)
        ));
    }
    if !out.is_empty() {
        said.push(format!("left out: {}", out.join("; ")));
    }
    if !said.is_empty() {
        m.said = Some(format!("{NAME}: {}", said.join("; ")));
    }
    m.report = format!("Rebuilt edges on {done} surface(s).");
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::{Face, NurbsSurface};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn square() -> Geometry {
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order: [2, 2],
                    count: [2, 2],
                    knots: [vec![0., 1.], vec![0., 1.]],
                    rational: false,
                    cvs: vec![
                        0., 0., 0., 1., 0., 2., 0., 1., 2., 0., 0., 1., 2., 2., 0., 1.,
                    ],
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    /// The option takes a value on its line, or after its name; it is kept, and a bad value
    /// changes nothing.
    #[test]
    fn the_tolerance_is_asked_for_and_kept() {
        let mut a = app();
        typed(&mut a, "RebuildEdges\n");
        let ask = "Select surfaces to rebuild edges ( Tolerance=1e-05 ):";
        assert_eq!(a.prompt(), ask);
        typed(&mut a, "Tolerance=0.1\n");
        assert_eq!(a.prompt(), ask.replace("1e-05", "0.1"));
        typed(&mut a, "Tolerance\n");
        assert_eq!(a.prompt(), "Tolerance <0.1>:");
        typed(&mut a, "0.02\n");
        for bad in ["Tolerance=0", "Tolerance=-1", "Tolerance=x"] {
            typed(&mut a, &format!("{bad}\n"));
            assert_eq!(a.rebuild_tolerance, 0.02, "{bad}");
        }
        typed(&mut a, "\n");
        assert_eq!(last(&a), "RebuildEdges cancelled");
        typed(&mut a, "RebuildEdges\n");
        assert_eq!(a.prompt(), ask.replace("1e-05", "0.02"));
    }

    /// An untrimmed surface is in order; other objects are left out by name, and alone they
    /// make no Undo step.
    #[test]
    fn other_objects_are_left_out_by_name() {
        let mut a = app();
        a.history.add(&mut a.scene.doc, square()).unwrap();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0, 1];
        let before = undos(&a);
        typed(&mut a, "RebuildEdges\n");
        assert_eq!(last(&a), "Rebuilt edges on 1 surface(s).");
        let said = a.hud.cmd.transcript();
        assert!(said[said.len() - 2].ends_with("is not a surface or polysurface"));
        assert_eq!(undos(&a), before + 1);
        a.scene.selected = vec![1];
        typed(&mut a, "RebuildEdges\n");
        assert!(last(&a).ends_with("is not a surface or polysurface"));
        assert_eq!(undos(&a), before + 1);
    }

    #[cfg(feature = "exact")]
    mod exact {
        use super::super::super::boolean_bg_tests::{doc, wait};
        use super::*;

        extern "C" {
            fn narwhal_geometry_core_rebuild_edges_fixture_v1(
                kind: u32,
                off: f64,
                output: *mut u8,
                capacity: usize,
            ) -> i64;
        }

        /// The kernel's test shape `kind` with an edge `off` its faces, selected.
        fn with(kind: u32, off: f64) -> (App, hd::Id) {
            let call = |o: *mut u8, c: usize| unsafe {
                narwhal_geometry_core_rebuild_edges_fixture_v1(kind, off, o, c)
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

        /// The drawn upright edge of the box nearest (2, 3): how far it is from there.
        fn upright(a: &App, id: hd::Id) -> f64 {
            let off = |p: &[f64; 3]| (p[0] - 2.0).abs().max((p[1] - 3.0).abs());
            let edges = &a.scene.exact.get(&id.0).expect("displayed exact").edges;
            edges
                .iter()
                .map(|e| {
                    e.iter()
                        .map(|p| off(&[p[0], p[1], p[2]]))
                        .fold(0.0, f64::max)
                })
                .fold(f64::INFINITY, f64::min)
        }

        fn said(a: &App) -> String {
            let t = a.hud.cmd.transcript();
            t[t.len() - 2].clone()
        }

        /// Acceptance: the edge is on both faces, the box airtight, and Undo gives back the
        /// very object.
        #[test]
        fn a_moved_box_edge_is_rebuilt_and_undone() {
            let (mut a, id) = with(0, 0.01);
            let source = doc(&a).object(id).unwrap().clone();
            assert!((upright(&a, id) - 0.01).abs() < 1e-9);
            let before = undos(&a);
            typed(&mut a, "RebuildEdges\n");
            assert_eq!(last(&a), "Rebuilt edges on 1 surface(s).");
            assert!(
                said(&a).contains("new curves for 1 edge, up to 0.01 off"),
                "{}",
                said(&a)
            );
            assert!(said(&a).contains("(exact: largest deviation"));
            assert!(upright(&a, id) < 1e-9);
            let now = doc(&a).object(id).unwrap().clone();
            let s = &now.master.as_ref().unwrap().summary;
            assert_eq!(s["airtight"], true, "{s:?}");
            assert_eq!(now.attributes, source.attributes);
            assert_eq!(undos(&a), before + 1);
            typed(&mut a, "Undo\n");
            assert!(*doc(&a).object(id).unwrap() == source);
        }

        /// Acceptance: a clean cylinder stays byte for byte, and is still one Undo step.
        #[test]
        fn a_clean_cylinder_is_one_undo_step_and_the_same_bytes() {
            let (mut a, id) = with(1, 0.0);
            let source = doc(&a).object(id).unwrap().clone();
            let before = undos(&a);
            typed(&mut a, "RebuildEdges\n");
            assert_eq!(last(&a), "Rebuilt edges on 1 surface(s).");
            assert!(*doc(&a).object(id).unwrap() == source);
            assert_eq!(undos(&a), before + 1);
            typed(&mut a, "Undo\n");
            assert!(*doc(&a).object(id).unwrap() == source);
            assert_eq!(undos(&a), before);
        }

        /// Acceptance: an edge within the tolerance stays where it is.
        #[test]
        fn an_edge_within_the_tolerance_stays() {
            let (mut a, id) = with(0, 0.01);
            let source = doc(&a).object(id).unwrap().clone();
            a.scene.selected.clear();
            typed(&mut a, "RebuildEdges\nTolerance=0.1\n");
            a.scene.selected = vec![0];
            typed(&mut a, "\n");
            assert_eq!(last(&a), "Rebuilt edges on 1 surface(s).");
            assert!(*doc(&a).object(id).unwrap() == source);
        }

        /// A curve that is no exact image is called approximate; an edge whose faces are
        /// apart is told.
        #[test]
        fn what_is_approximate_or_still_off_is_told() {
            let (mut a, _) = with(2, 0.01);
            typed(&mut a, "RebuildEdges\n");
            let told = said(&a);
            assert!(
                told.contains("(1 edge approximate: largest deviation "),
                "{told}"
            );
            let (mut a, _) = with(3, 0.01);
            typed(&mut a, "RebuildEdges\n");
            let told = said(&a);
            assert!(told.contains("1 edge still up to 0.0"), "{told}");
        }

        /// In a live session the kernel works on the worker, and the result is the same.
        #[test]
        fn a_live_session_rebuilds_on_the_worker() {
            let (mut a, id) = with(0, 0.01);
            a.background_exact = true;
            let before = undos(&a);
            typed(&mut a, "RebuildEdges\n");
            assert_eq!(undos(&a), before, "not yet");
            wait(&mut a);
            assert_eq!(last(&a), "Rebuilt edges on 1 surface(s).");
            assert!(upright(&a, id) < 1e-9);
            assert_eq!(undos(&a), before + 1);
        }
    }
}
