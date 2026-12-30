//! SPDX-License-Identifier: GPL-3.0-or-later
//! EdgeContinuity (#1560): how two faces meet along an edge -- the largest distance, angle
//! and difference in curvature, and the class reached (G0, G1, G2). Both faces are measured
//! on their own exact surfaces (geometry_core `edge_continuity_v1`), never on a display
//! mesh. The command line tells the numbers and a marker shows the worst place of each edge,
//! until Enter or Esc. Nothing in the document changes and no Undo step is made.
//!
//! OURS: the wording; an edge shared by two faces needs no other edge, so Enter measures at
//! once when only such edges are picked; every naked edge picked is compared with the one
//! other edge; a picked edge picked again is let go; each edge is measured at
//! [`SAMPLES`] places; the numbers go to the command line, not to a panel;
//! `pure_core::edge_continuity` tells what each class needs. Objects without an exact OCCT
//! master say "not implemented yet".
use super::exactcmds::{quiet, Running, Step};
use super::measure::{fmt_g, unit_name};
use super::{App, Changed};
use crate::document::Geometry;
use crate::snap;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::edge_continuity::{self as ec, Report, Sample, CURVATURE_TOLERANCE};
use std::sync::Arc;

const NAME: &str = "EdgeContinuity";
/// Places measured along each edge, both ends included.
const SAMPLES: u32 = 65;

/// An edge: its object and 0-based OCCT edge index.
type Edge = (hd::Id, u32);

struct Picked {
    edge: Edge,
    /// Between two faces, so that it needs no other edge.
    shared: bool,
    master: Arc<[u8]>,
}

/// One edge measured.
pub(super) struct Measured {
    report: Report,
    worst: Sample,
}

#[derive(Default)]
pub(super) struct Session {
    first: Vec<Picked>,
    shown: Vec<Measured>,
}

/// One comparison to make: the masters (one or two), the edges, and whether it is one shared
/// edge.
type Pair = (Vec<Arc<[u8]>>, u32, u32, bool);

/// The exact work (the worker's in a live session).
fn measured(pairs: &[Pair], tolerance: f64, angle: f64) -> Result<Vec<Measured>, String> {
    let one = |(masters, a, b, shared): &Pair| {
        let parts: Vec<&[u8]> = masters.iter().map(|m| &m[..]).collect();
        let values = hd::Document::edge_continuity(&parts, *a, *b, *shared, SAMPLES)
            .map_err(|e| e.message().trim().to_string())?;
        let samples = ec::samples(&values).ok_or("the edge cannot be measured")?;
        let report = ec::report(&samples, tolerance, angle);
        Ok(Measured {
            worst: samples[report.worst],
            report,
        })
    };
    pairs.iter().map(one).collect()
}

pub(super) fn prompt(r: &Running) -> &'static str {
    match r.step {
        Step::OtherEdge => "Select other edge:",
        Step::EdgeShown => "Press Enter to take the markers away:",
        _ if r.continuity.first.is_empty() => "Select first edge to test:",
        _ => "Select first edge to test. Press Enter when done:",
    }
}

impl App {
    fn continuity(&mut self) -> &mut Session {
        &mut self.exc.as_mut().expect("running").continuity
    }

    /// The command starts: picked edges are the first ones. When they need no other edge they
    /// are measured at once, and so are two naked ones, with each other.
    pub(super) fn edge_continuity_start(&mut self, mut r: Running) -> Changed {
        r.step = Step::Edges;
        self.exc = Some(r);
        let picked: Vec<Edge> = (self.sel_parts.iter())
            .filter(|p| p.1 == narwhal_host_select::PartKind::Edge)
            .map(|p| (hd::Id(p.0.to_le_bytes()), p.2))
            .collect();
        self.sync();
        for e in &picked {
            self.edge_continuity_pick(*e);
        }
        let first = &self.continuity().first;
        let naked = first.iter().filter(|p| !p.shared).count();
        if first.is_empty() || first.len() < picked.len() {
            return quiet();
        }
        if naked == 0 {
            return self.edge_continuity_run(None);
        }
        if naked == 2 && first.len() == 2 {
            let other = self.continuity().first.pop().expect("two");
            return self.edge_continuity_run(Some(other));
        }
        self.edge_continuity_other()
    }

    /// The edges under the cursor, the nearest on screen first.
    fn edges_under(&self, x: f64, y: f64) -> Vec<Edge> {
        let Some(cam) = self.view_camera(x, y) else {
            return Vec::new();
        };
        let mut near: Vec<(f64, Edge)> = Vec::new();
        for o in &self.scene.doc.objects {
            let Some(d) =
                (self.scene.exact.get(&o.id)).filter(|_| matches!(o.geometry, Geometry::Solid(_)))
            else {
                continue;
            };
            // The drawn lines skip degenerate edges; the edge ids count them.
            for (line, id) in d.edges.iter().zip(&d.edge_ids) {
                let away = (line.windows(2))
                    .filter_map(|w| {
                        let (a, b) = (snap::project(cam, w[0])?, snap::project(cam, w[1])?);
                        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                        let l = dx * dx + dy * dy;
                        let t = ((x - a.0) * dx + (y - a.1) * dy) / if l > 0.0 { l } else { 1.0 };
                        let t = t.clamp(0.0, 1.0);
                        Some((a.0 + t * dx - x).hypot(a.1 + t * dy - y))
                    })
                    .fold(f64::INFINITY, f64::min);
                if away <= narwhal_host_select::SUBOBJECT_PICK_PX {
                    near.push((away, (hd::Id(o.id), *id)));
                }
            }
        }
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.into_iter().map(|n| n.1).collect()
    }

    /// A click for an edge. Two naked edges can lie on each other: for the other edge the
    /// nearest one that is not picked yet counts.
    pub(super) fn edge_continuity_click(&mut self, x: f64, y: f64) -> Changed {
        let other = match self.exc.as_ref().map(|r| r.step) {
            Some(Step::Edges) => false,
            Some(Step::OtherEdge) => true,
            _ => return quiet(),
        };
        let under = self.edges_under(x, y);
        let first = &self.continuity().first;
        let free = |e: &&Edge| !other || first.iter().all(|p| p.edge != **e);
        if let Some(e) = under.iter().find(free).copied() {
            return self.edge_continuity_pick(e);
        }
        let below = (self.pick_object(x, y))
            .and_then(|k| self.scene.doc.objects.get(k as usize))
            .map(|o| (hd::Id(o.id), o.geometry.clone()));
        let what = match below {
            Some((id, Geometry::Brep { .. })) => format!(
                "'{}' has no exact OCCT master; measuring its edges is not implemented yet",
                self.label_of(id)
            ),
            _ if !under.is_empty() => "that edge is already picked; pick another".into(),
            _ => "there is no edge of a surface or polysurface under the cursor".into(),
        };
        self.exc_say(format!("{NAME}: {what}"))
    }

    fn edge_continuity_pick(&mut self, edge: Edge) -> Changed {
        let picked = match self.edge_continuity_master(edge) {
            Ok(p) => p,
            Err(e) => return self.exc_say(format!("{NAME}: {e} -- pick another")),
        };
        if self.exc.as_ref().is_some_and(|r| r.step == Step::OtherEdge) {
            if picked.shared {
                return self.exc_say(format!(
                    "{NAME}: the other edge must be naked, that one joins two faces -- pick \
                     another"
                ));
            }
            return self.edge_continuity_run(Some(picked));
        }
        let first = &mut self.continuity().first;
        match first.iter().position(|p| p.edge == edge) {
            Some(k) => drop(first.remove(k)),
            None => first.push(picked),
        }
        self.sync();
        quiet()
    }

    /// What is needed to measure at `edge`, or why it cannot be.
    fn edge_continuity_master(&self, edge: Edge) -> Result<Picked, String> {
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (master, _) = (doc.master_source(edge.0, NAME)).map_err(|e| e.message().to_string())?;
        let source = crate::exact::Source::Master(master.to_vec());
        let naked = crate::exact::naked_edge_ids(&source)?.contains(&(edge.1 + 1));
        Ok(Picked {
            edge,
            shared: !naked,
            master,
        })
    }

    /// Enter after the first edges.
    fn edge_continuity_other(&mut self) -> Changed {
        let r = self.exc.as_mut().expect("running");
        if r.continuity.first.iter().all(|p| p.shared) {
            return self.edge_continuity_run(None);
        }
        r.step = Step::OtherEdge;
        self.sync();
        quiet()
    }

    /// Measures: on a worker in a live session, the command running on until
    /// [`App::exact_jobs_poll`] hands the result over; else at once.
    fn edge_continuity_run(&mut self, other: Option<Picked>) -> Changed {
        let (_, tolerance, angle) = self.continuity_units();
        let pair = |p: &Picked| -> Option<Pair> {
            if p.shared {
                return Some((vec![p.master.clone()], p.edge.1, p.edge.1, true));
            }
            let o = other.as_ref()?;
            let mut masters = vec![p.master.clone()];
            if o.edge.0 != p.edge.0 {
                masters.push(o.master.clone());
            }
            Some((masters, p.edge.1, o.edge.1, false))
        };
        let pairs: Vec<Pair> = self.continuity().first.iter().filter_map(pair).collect();
        let work = move || measured(&pairs, tolerance, angle);
        if self.host_job_allowed() {
            use super::boolean_bg::{Commit, HostCmd, Outcome};
            let job = Box::new(move || work().map(Outcome::EdgeContinuity));
            if self.spawn_job(job, Commit::Host(HostCmd::EdgeContinuity)) {
                (self.hud.cmd).message("EdgeContinuity: measuring... (Esc cancels)");
                return quiet();
            }
            return self.exc_end(format!("{NAME}: no worker thread could start"), false);
        }
        self.edge_continuity_measured(work())
    }

    /// The numbers are there: the command line tells them and the markers show.
    pub(super) fn edge_continuity_measured(
        &mut self,
        made: Result<Vec<Measured>, String>,
    ) -> Changed {
        match made {
            Err(e) => self.exc_end(format!("{NAME}: {e}"), false),
            Ok(m) => {
                if let Some(r) = self.exc.as_mut() {
                    r.step = Step::EdgeShown;
                    r.continuity.shown = m;
                }
                let lines = self.edge_continuity_lines();
                self.exc_say(format!("{NAME}: {}", lines.join("; ")))
            }
        }
    }

    pub(super) fn edge_continuity_input(&mut self, text: &str) -> Changed {
        let r = self.exc.as_ref().expect("running");
        if !text.is_empty() {
            let what = match r.step {
                Step::EdgeShown => "press Enter to take the markers away",
                _ => "typed edges are not implemented yet; pick the edges",
            };
            return self.exc_say(format!("{NAME}: {text} -- {what}"));
        }
        match r.step {
            Step::EdgeShown => self.exc_end(String::new(), false),
            Step::Edges if !r.continuity.first.is_empty() => self.edge_continuity_other(),
            _ => self.exc_cancel(),
        }
    }

    /// The document's length unit with a space before it, its tolerance and its angle
    /// tolerance in degrees.
    fn continuity_units(&self) -> (String, f64, f64) {
        let Some(a) = self.history.authority.as_ref() else {
            return (String::new(), 0.001, 1.0);
        };
        let (code, tolerance) = (a.doc.units().0, a.doc.units().1);
        let unit = match unit_name(code) {
            "" => String::new(),
            u => format!(" {u}"),
        };
        (unit, tolerance, a.doc.angle_tolerance_degrees())
    }

    /// What the command line tells: each edge, then the tolerances.
    fn edge_continuity_lines(&self) -> Vec<String> {
        let shown = self.exc.as_ref().map_or(&[][..], |r| &r.continuity.shown);
        let (unit, tolerance, angle) = self.continuity_units();
        let mut lines = Vec::new();
        for (k, m) in shown.iter().enumerate() {
            let r = &m.report;
            let class = match r.class {
                None => "not continuous".to_string(),
                Some(n) => format!("G{n}"),
            };
            let n = |v: f64| fmt_g(v, 6);
            let which = if shown.len() > 1 {
                format!("edge {}: ", k + 1)
            } else {
                String::new()
            };
            lines.push(format!("{which}{class}"));
            lines.push(format!("largest distance {}{unit}", n(r.distance)));
            lines.push(format!("largest angle {} degrees", n(r.angle)));
            lines.push(format!("largest curvature difference {}", n(r.curvature)));
        }
        lines.push(format!(
            "tolerances: distance {}{unit}, angle {} degrees, curvature {} %",
            fmt_g(tolerance, 6),
            fmt_g(angle, 6),
            fmt_g(100.0 * CURVATURE_TOLERANCE, 6)
        ));
        lines
    }

    /// The markers, while they show: at each edge's worst place a square on both faces, and
    /// a line between them.
    pub(super) fn edge_continuity_wires(&self) -> Vec<Vec<P3>> {
        let open = self.exc.as_ref().filter(|r| r.step == Step::EdgeShown);
        let camera = self.scene.camera();
        let [right, up, _] = camera.view_axes();
        let size = 6.0 / camera.pixels_per_unit();
        let square = |p: P3| {
            let corner = |(r, u): (f64, f64)| {
                std::array::from_fn(|k| p[k] + size * (r * right[k] + u * up[k]))
            };
            [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.), (-1., -1.)].map(corner)
        };
        let shown = open.into_iter().flat_map(|r| &r.continuity.shown);
        shown
            .flat_map(|m| {
                let [a, b] = m.worst.points;
                [square(a).to_vec(), square(b).to_vec(), vec![a, b]]
            })
            .collect()
    }
}

/// The measuring is tested in geometry_core; here the command around it.
#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::tests::{app, typed};
    use super::*;

    extern "C" {
        fn narwhal_geometry_core_edge_continuity_fixture_v1(
            kind: u32,
            size: f64,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    /// The parts of the kernel's test shape `kind` as objects.
    fn parts(kind: u32, size: f64, background: bool) -> (App, Vec<hd::Id>) {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_edge_continuity_fixture_v1(kind, size, o, c)
        };
        let n = call(std::ptr::null_mut(), 0);
        let mut b = vec![0u8; n as usize];
        assert_eq!(call(b.as_mut_ptr(), b.len()), n);
        let mut a = app();
        a.ensure_authority().unwrap();
        a.background_exact = background;
        for part in hd::Document::compound_children(&b).unwrap() {
            let g = Geometry::Solid(crate::exact::Source::Master(part));
            a.history.add(&mut a.scene.doc, g).unwrap();
        }
        a.scene.rebuild();
        a.sync();
        let ids = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        (a, ids)
    }

    /// The drawn edges of `id` whose every point `is` so.
    fn edges(a: &App, id: hd::Id, is: impl Fn(&P3) -> bool) -> Vec<Edge> {
        let d = a.scene.exact.get(&id.0).expect("displayed exact");
        (d.edges.iter().zip(&d.edge_ids))
            .filter(|(line, _)| line.iter().all(&is))
            .map(|(_, e)| (id, *e))
            .collect()
    }

    fn at(x: f64, k: usize) -> impl Fn(&P3) -> bool {
        move |p| (p[k] - x).abs() < 1e-9
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn number_after(text: &str, before: &str) -> f64 {
        let rest = text
            .split(before)
            .nth(1)
            .unwrap_or_else(|| panic!("{text}"));
        let word = rest.split([' ', ';']).next().unwrap();
        word.parse().unwrap_or_else(|_| panic!("{word} in {text}"))
    }

    fn step(a: &App) -> Option<Step> {
        a.exc.as_ref().map(|r| r.step)
    }

    fn preselect(a: &mut App, edges: &[Edge]) {
        for (id, e) in edges {
            let part = narwhal_host_select::PartKind::Edge;
            a.sel_parts.push((u128::from_le_bytes(id.0), part, *e));
        }
    }

    /// Undo steps, and whether the document counts as changed since it was saved.
    fn history(a: &App) -> (usize, bool) {
        (doc(a).undo_count(), doc(a).is_modified())
    }

    /// Acceptance 1 and 4.
    #[test]
    fn a_box_edge_is_g0_at_90_degrees_and_changes_nothing() {
        let mut said = Vec::new();
        for background in [false, true] {
            let (mut a, ids) = parts(0, 0.0, background);
            let before = history(&a);
            let edge = edges(&a, ids[0], |p| at(2.0, 0)(p) && at(3.0, 1)(p))[0];
            typed(&mut a, "EdgeContinuity\n");
            assert_eq!(
                a.exc_prompt().as_deref(),
                Some("Select first edge to test:")
            );
            a.edge_continuity_pick(edge);
            let measures = counters();
            typed(&mut a, "\n");
            if background {
                assert!(a.exact_job_running());
                wait(&mut a);
                assert_eq!(counters(), measures, "no OCCT measure on the UI thread");
            }
            assert_eq!(step(&a), Some(Step::EdgeShown), "{}", last(&a));
            let text = last(&a);
            assert!(text.starts_with("EdgeContinuity: G0; "), "{text}");
            assert_eq!(number_after(&text, "largest angle "), 90.0);
            assert_eq!(number_after(&text, "largest distance "), 0.0);
            let used = format!(
                "; tolerances: distance {} millimeters, angle 1 degrees, curvature 1 %",
                fmt_g(doc(&a).units().1, 6)
            );
            assert!(text.ends_with(&used), "{text}");
            said.push(text);
            // Enter takes the markers away.
            assert_eq!(a.edge_continuity_wires().len(), 3);
            typed(&mut a, "\n");
            assert!(a.exc.is_none() && a.edge_continuity_wires().is_empty());
            assert_eq!(history(&a), before);
        }
        assert_eq!(said[0], said[1]);
    }

    /// Acceptance 2: tangent, but flat on one side and round on the other.
    #[test]
    fn a_fillet_meets_the_flat_face_g1_and_not_g2() {
        let (mut a, ids) = parts(1, 0.5, false);
        let d = a.scene.exact.get(&ids[0].0).unwrap();
        let all: Vec<Edge> = d.edge_ids.iter().map(|e| (ids[0], *e)).collect();
        let mut g1 = 0;
        for e in all {
            a.sel_parts.clear();
            preselect(&mut a, &[e]);
            typed(&mut a, "EdgeContinuity\n");
            let text = last(&a);
            assert_eq!(step(&a), Some(Step::EdgeShown), "{text}");
            if text.starts_with("EdgeContinuity: G1; ") {
                g1 += 1;
                assert!(number_after(&text, "largest angle ") < 1e-4, "{text}");
                let bend = number_after(&text, "largest curvature difference ");
                assert!((bend - 2.0).abs() < 1e-5, "{text}");
            } else {
                assert!(text.starts_with("EdgeContinuity: G0; "), "{text}");
            }
            typed(&mut a, "\n");
        }
        assert_eq!(g1, 2);
    }

    /// Acceptance 3: the naked edges of two surfaces lie on each other; the second click at
    /// the same place takes the other one.
    #[test]
    fn two_planes_that_touch_are_picked_by_two_clicks_at_one_place() {
        let turn = 0.5f64;
        let (mut a, ids) = parts(2, turn, false);
        let before = history(&a);
        a.scene.camera_mut().zoom_extents([0.0; 3], [2.0, 1.0, 0.5]);
        let cam = *a.scene.camera();
        let (x, y) = snap::project(&cam, [1.0, 0.5, 0.0]).unwrap();
        let under = a.edges_under(x, y);
        assert_eq!(under.len(), 2, "an edge of each");
        typed(&mut a, "EdgeContinuity\n");
        a.edge_continuity_click(x, y);
        assert_eq!(
            a.exc_prompt().as_deref(),
            Some("Select first edge to test. Press Enter when done:")
        );
        typed(&mut a, "\n");
        assert_eq!(a.exc_prompt().as_deref(), Some("Select other edge:"));
        a.edge_continuity_click(x, y);
        let text = last(&a);
        assert!(text.starts_with("EdgeContinuity: G0; "), "{text}");
        let angle = number_after(&text, "largest angle ");
        assert!((angle - turn.to_degrees()).abs() < 1e-4, "{text}");
        assert_eq!(history(&a), before);
        assert_eq!(ids.len(), 2);
        // Class, three numbers and the tolerances; the markers are on the edge.
        assert_eq!(text.split("; ").count(), 5, "{text}");
        let wires = a.edge_continuity_wires();
        assert_eq!(wires.len(), 3);
        assert!(wires[2]
            .iter()
            .all(|p| (p[0] - 1.0).abs() < 1e-9 && p[2].abs() < 1e-9));
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.exc.is_none() && a.edge_continuity_wires().is_empty());
        assert_eq!(history(&a), before);
    }

    /// Two preselected naked edges are compared at once; the marker joins both faces.
    #[test]
    fn edges_apart_are_not_continuous_and_the_marker_spans_the_gap() {
        let (mut a, ids) = parts(4, 0.25, false);
        let pair = [
            edges(&a, ids[0], at(1.0, 0))[0],
            edges(&a, ids[1], at(1.25, 0))[0],
        ];
        preselect(&mut a, &pair);
        typed(&mut a, "EdgeContinuity\n");
        let text = last(&a);
        assert!(
            text.starts_with("EdgeContinuity: not continuous; "),
            "{text}"
        );
        assert_eq!(number_after(&text, "largest distance "), 0.25);
        let line = &a.edge_continuity_wires()[2];
        assert_eq!([line[0][0], line[1][0]], [1.0, 1.25]);
    }

    /// Several first edges, each with its own numbers and marker.
    #[test]
    fn several_edges_are_told_one_by_one() {
        let (mut a, ids) = parts(0, 0.0, false);
        let top = edges(&a, ids[0], at(4.0, 2));
        assert_eq!(top.len(), 4);
        typed(&mut a, "EdgeContinuity\n");
        for e in &top {
            a.edge_continuity_pick(*e);
        }
        // Picked again: let go.
        a.edge_continuity_pick(top[0]);
        typed(&mut a, "\n");
        let text = last(&a);
        assert!(
            text.contains("edge 1: G0") && text.contains("edge 3: G0"),
            "{text}"
        );
        assert!(!text.contains("edge 4"), "{text}");
        assert_eq!(a.edge_continuity_wires().len(), 9);
        typed(&mut a, "Zoom\n");
        assert!(
            last(&a).contains("press Enter to take the markers away"),
            "{}",
            last(&a)
        );
    }

    #[test]
    fn wrong_picks_are_named_and_the_prompt_stays() {
        let (mut a, ids) = parts(0, 0.0, false);
        let shared = edges(&a, ids[0], at(4.0, 2))[0];
        typed(&mut a, "EdgeContinuity\n");
        a.edge_continuity_click(1.0, 1.0);
        assert!(last(&a).contains("there is no edge"), "{}", last(&a));
        typed(&mut a, "Edge1\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "EdgeContinuity cancelled");
        // A naked first edge needs a naked other one.
        let (mut b, planes) = parts(4, 0.25, false);
        let naked = edges(&b, planes[0], at(1.0, 0))[0];
        typed(&mut b, "EdgeContinuity\n");
        b.edge_continuity_pick(naked);
        typed(&mut b, "\n");
        b.scene
            .camera_mut()
            .zoom_extents([0.0; 3], [2.25, 1.0, 0.0]);
        let cam = *b.scene.camera();
        let (x, y) = snap::project(&cam, [1.0, 0.5, 0.0]).unwrap();
        b.edge_continuity_click(x, y);
        assert_eq!(step(&b), Some(Step::OtherEdge));
        assert!(last(&b).contains("already picked"), "{}", last(&b));
        // The edge of a solid in the second step.
        preselect(&mut a, &[]);
        a.exc = None;
        let mut picked = a.edge_continuity_master(shared).unwrap();
        assert!(picked.shared);
        picked.shared = false;
        typed(&mut a, "EdgeContinuity\n");
        a.continuity().first.push(picked);
        typed(&mut a, "\n");
        assert_eq!(step(&a), Some(Step::OtherEdge));
        a.edge_continuity_pick(shared);
        assert!(
            last(&a).contains("the other edge must be naked"),
            "{}",
            last(&a)
        );
        assert_eq!(step(&a), Some(Step::OtherEdge));
    }
}
