//! SPDX-License-Identifier: GPL-3.0-or-later
//! JoinEdge (#1545): two picked naked edges, farther apart than Join bridges, become ONE
//! shared edge, so that two surfaces or polysurfaces become one (or one closes a slit).
//!
//! geometry_core `join_edges_v1` measures the largest distance between the edges and joins
//! them: no surface, curve or trim is moved or refitted, the shared edge's tolerance is
//! raised to cover the distance, and both numbers are reported. Above the document
//! tolerance the command asks first. The first pick's object keeps its id, layer and
//! attributes and becomes the joined one; the other goes. ONE Undo record.
//!
//! OURS: the wording; Enter at the question means Yes; edges that correspond only partly
//! are refused; objects without an exact OCCT master say "not implemented yet".
use super::exactcmds::{quiet, Running, Step};
use super::measure::{fmt_g, unit_name};
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use std::sync::Arc;

const NAME: &str = "JoinEdge";

/// The joined edges, ready to commit: nothing is measured or tessellated any more.
pub(super) struct JoinMade {
    separation: f64,
    tolerance: f64,
    naked: u32,
    closed: bool,
    object: hd::PreparedObject,
    display: crate::exact::Prepared,
}

/// What the picks refer to, to know at the commit that it is still there unchanged.
type Masters = Vec<(hd::Id, Arc<[u8]>)>;

#[derive(Default)]
pub(super) struct Session {
    masters: Masters,
    /// Measured and waiting for the Yes/No answer.
    made: Option<Box<JoinMade>>,
}

pub(super) fn prompt(r: &Running) -> String {
    match r.edges.len() {
        0 => "Select first naked edge to join:".into(),
        _ => "Select second naked edge to join:".into(),
    }
}

impl App {
    /// The command starts: picked edges answer the first steps.
    pub(super) fn join_edge_start(&mut self, mut r: Running) -> Changed {
        r.step = Step::Edges;
        self.exc = Some(r);
        let picked: Vec<(hd::Id, u32)> = self
            .sel_parts
            .iter()
            .filter(|p| p.1 == narwhal_host_select::PartKind::Edge)
            .map(|p| (hd::Id(p.0.to_le_bytes()), p.2))
            .collect();
        self.sync();
        let mut out = quiet();
        if picked.len() <= 2 {
            for (id, edge) in picked {
                out = self.join_edge_pick(id, edge);
            }
        }
        out
    }

    pub(super) fn join_edge_question(&self) -> Option<String> {
        let m = self.exc.as_ref()?.join.made.as_ref()?;
        let (units, tolerance) = self.join_units();
        Some(format!(
            "The edges are up to {}{units} apart, more than the document tolerance {}. Join \
             them? <Yes> ( Yes  No ):",
            fmt_g(m.separation, 12),
            fmt_g(tolerance, 12)
        ))
    }

    /// The document's length unit with a space before it, and its tolerance.
    fn join_units(&self) -> (String, f64) {
        let (code, tolerance) = self
            .history
            .authority
            .as_ref()
            .map_or((0, 0.001), |a| (a.doc.units().0, a.doc.units().1));
        let units = match unit_name(code) {
            "" => String::new(),
            u => format!(" {u}"),
        };
        (units, tolerance)
    }

    /// A click for the next edge at window pixel (x, y).
    pub(super) fn join_edge_click(&mut self, x: f64, y: f64) -> Changed {
        let hit = self.edge_at(x, y).and_then(|(name, line)| {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == name)?;
            // The drawn lines skip degenerate edges; the join counts them.
            let edge = *self.scene.exact.get(&o.id)?.edge_ids.get(line - 1)?;
            Some((hd::Id(o.id), edge))
        });
        if let Some((id, edge)) = hit {
            return self.join_edge_pick(id, edge);
        }
        let under = self
            .pick_object(x, y)
            .and_then(|k| self.scene.doc.objects.get(k as usize))
            .map(|o| (hd::Id(o.id), o.geometry.clone()));
        let what = match under {
            Some((id, Geometry::Mesh { .. })) => format!(
                "'{}' is a mesh; pick a naked edge of a surface or polysurface",
                self.label_of(id)
            ),
            Some((id, Geometry::Brep { .. })) => format!(
                "'{}' has no exact OCCT master; joining its edges is not implemented yet",
                self.label_of(id)
            ),
            _ => "there is no edge of a surface or polysurface under the cursor".into(),
        };
        self.exc_say(format!("{NAME}: {what}"))
    }

    /// Picks edge `edge` (0-based OCCT edge order) of `id`; the second one runs the join.
    pub(super) fn join_edge_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let master = match self.join_edge_master(id, edge) {
            Ok(m) => m,
            Err(e) => return self.exc_say(format!("{NAME}: {e} -- pick another")),
        };
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if r.edges.contains(&(id, edge)) {
            return self.exc_say(format!(
                "{NAME}: that edge is already picked -- pick another"
            ));
        }
        r.edges.push((id, edge));
        if r.join.masters.iter().all(|m| m.0 != id) {
            r.join.masters.push((id, master));
        }
        if r.edges.len() == 2 {
            return self.join_edge_run();
        }
        self.sync();
        quiet()
    }

    /// The exact master of a pickable naked edge's object, or why it cannot be joined.
    fn join_edge_master(&self, id: hd::Id, edge: u32) -> Result<Arc<[u8]>, String> {
        let name = self.label_of(id);
        if self.scene.doc.locked.contains(&id.0) {
            return Err(format!("'{name}' is locked"));
        }
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let (bytes, _) = doc
            .master_source(id, NAME)
            .map_err(|e| e.message().to_string())?;
        let source = crate::exact::Source::Master(bytes.to_vec());
        if !crate::exact::naked_edge_ids(&source)?.contains(&(edge + 1)) {
            return Err(format!(
                "that edge of '{name}' is not naked (it already joins two faces, or is a seam)"
            ));
        }
        Ok(bytes)
    }

    /// Measures and joins the two picked edges: in a live session on a worker, the command
    /// running until [`App::exact_jobs_poll`] hands the result over; else inline.
    fn join_edge_run(&mut self) -> Changed {
        let (_, tolerance) = self.join_units();
        let Some(r) = self.exc.as_ref() else {
            return Changed::default();
        };
        let masters = r.join.masters.clone();
        let (first, a) = r.edges[0];
        let b = r.edges[1].1;
        let format = self
            .history
            .authority
            .as_ref()
            .map_or(hd::DEFAULT_BINTOOLS_FORMAT, |x| x.doc.master_format());
        let color = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == first.0)
            .map_or([0; 4], |o| o.color);
        let upp = self.scene.exact_target_units_per_pixel();
        let work = move || made(&masters, a, b, tolerance, format, color, upp);
        if self.host_job_allowed() {
            let job =
                Box::new(move || work().map(|m| super::boolean_bg::Outcome::JoinEdge(Box::new(m))));
            if self.spawn_job(
                job,
                super::boolean_bg::Commit::Host(super::boolean_bg::HostCmd::JoinEdge),
            ) {
                self.hud
                    .cmd
                    .message("JoinEdge: measuring the edges... (Esc cancels)");
                return quiet();
            }
            return self.exc_end(format!("{NAME}: no worker thread could start"), false);
        }
        self.join_edge_made(work().map(Box::new))
    }

    /// The join is made: within the document tolerance it is committed, above it the
    /// question comes first. A refusal is named and the picks start again.
    pub(super) fn join_edge_made(&mut self, made: Result<Box<JoinMade>, String>) -> Changed {
        let (_, tolerance) = self.join_units();
        match made {
            Err(e) => {
                if let Some(r) = self.exc.as_mut() {
                    r.edges.clear();
                    r.join = Session::default();
                }
                self.exc_say(format!("{NAME}: {e}"))
            }
            Ok(m) if m.separation > tolerance => {
                if let Some(r) = self.exc.as_mut() {
                    r.step = Step::JoinAsk;
                    r.join.made = Some(m);
                }
                self.sync();
                quiet()
            }
            Ok(m) => self.join_edge_commit(*m),
        }
    }

    pub(super) fn join_edge_input(&mut self, text: &str) -> Changed {
        let asked = self.exc.as_ref().is_some_and(|r| r.step == Step::JoinAsk);
        if !asked {
            if text.is_empty() {
                return self.exc_end(format!("{NAME} cancelled"), false);
            }
            return self.exc_say(format!(
                "{NAME}: {text} -- typed edges are not implemented yet; pick the edges"
            ));
        }
        let yes = text.is_empty() || ["y", "yes"].iter().any(|t| text.eq_ignore_ascii_case(t));
        if yes {
            let made = self.exc.as_mut().and_then(|r| r.join.made.take());
            return match made {
                Some(m) => self.join_edge_commit(*m),
                None => self.exc_cancel(),
            };
        }
        if ["n", "no"].iter().any(|t| text.eq_ignore_ascii_case(t)) {
            return self.exc_end(format!("{NAME}: not joined; nothing changed"), false);
        }
        self.exc_say(format!("{NAME}: answer Yes or No, not \"{text}\""))
    }

    /// Commits the joined object as ONE Undo record.
    fn join_edge_commit(&mut self, m: JoinMade) -> Changed {
        let (units, _) = self.join_units();
        let masters = self
            .exc
            .as_mut()
            .map(|r| std::mem::take(&mut r.join.masters))
            .unwrap_or_default();
        let left = match (m.closed, m.naked) {
            (true, _) => "the result is a closed solid".to_string(),
            (false, 1) => "1 naked edge is left".to_string(),
            (false, n) => format!("{n} naked edges are left"),
        };
        let line = format!(
            "{NAME}: joined 2 edges into 1, up to {}{units} apart; the joined edge has a \
             tolerance of {}{units}; {left}",
            fmt_g(m.separation, 12),
            fmt_g(m.tolerance, 12)
        );
        let done = (|| {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            for (id, bytes) in &masters {
                let now = a.doc.object(*id).and_then(|o| o.master.as_ref());
                if !now.is_some_and(|n| Arc::ptr_eq(&n.bintools, bytes)) {
                    return Err("a picked object has changed".to_string());
                }
            }
            let keep = masters.first().ok_or("no picked object")?.0;
            let err = |e: hd::Error| e.message().to_string();
            let o = a.doc.place_replacement(keep, m.object).map_err(err)?;
            let mut tx = a.doc.begin(NAME);
            tx.replace_object(o).map_err(err)?;
            for (id, _) in &masters[1..] {
                tx.delete_object(*id).map_err(err)?;
            }
            tx.commit();
            self.scene.exact.prefill(m.display);
            self.history.refresh(&mut self.scene.doc)?;
            self.sel_parts.clear();
            self.scene.rebuild();
            Ok(())
        })();
        match done {
            Ok(()) => self.exc_end(line, true),
            Err(e) => self.exc_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }
}

/// The exact work (the worker's in a live session): the joined master, its document object
/// and its display at `upp`.
fn made(
    masters: &Masters,
    a: u32,
    b: u32,
    tolerance: f64,
    format: u32,
    color: [u8; 4],
    upp: f64,
) -> Result<JoinMade, String> {
    let err = |e: hd::Error| e.message().to_string();
    let parts: Vec<&[u8]> = masters.iter().map(|m| &m.1[..]).collect();
    let joined = hd::Document::joined_edges(&parts, a, b, tolerance, format).map_err(err)?;
    let master = hd::Master::measure(joined.bytes.clone().into()).map_err(err)?;
    let object = hd::Document::prepare_master_object(master, None).map_err(err)?;
    let shown = crate::document::Document {
        objects: vec![crate::document::Object {
            id: [0; 16],
            color,
            geometry: Geometry::Solid(crate::exact::Source::Master(joined.bytes)),
        }],
        ..Default::default()
    };
    Ok(JoinMade {
        separation: joined.separation,
        tolerance: joined.tolerance,
        naked: joined.naked,
        closed: joined.closed,
        object,
        display: crate::exact::Prepared::build(&shown, upp),
    })
}

/// The exact join is tested in geometry_core; here the command around it.
#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::{counters, doc, wait};
    use super::super::tests::{app, typed};
    use super::*;
    use serde_json::json;

    extern "C" {
        fn narwhal_geometry_core_join_edges_fixture_v1(
            kind: u32,
            gap: f64,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    /// The app with the parts of a fixture `gap` apart, added as masters.
    fn parts(kind: u32, gap: f64, background: bool) -> (App, Vec<hd::Id>) {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_join_edges_fixture_v1(kind, gap, o, c)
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

    fn tolerance(a: &App) -> f64 {
        doc(a).units().1
    }

    /// Five times the tolerance of a new document.
    fn gap() -> f64 {
        5.0 * tolerance(&{
            let mut a = app();
            a.ensure_authority().unwrap();
            a
        })
    }

    /// The drawn edge of `id` at x == `x` along its whole length (0-based OCCT order).
    fn edge_at_x(a: &App, id: hd::Id, x: f64) -> u32 {
        let d = a.scene.exact.get(&id.0).expect("displayed exact");
        let k = d
            .edges
            .iter()
            .position(|e| e.iter().all(|p| (p[0] - x).abs() < 1e-9))
            .expect("an edge there");
        d.edge_ids[k]
    }

    fn facing(a: &App, ids: &[hd::Id], gap: f64) -> [(hd::Id, u32); 2] {
        [
            (ids[0], edge_at_x(a, ids[0], 1.0)),
            (ids[1], edge_at_x(a, ids[1], 1.0 + gap)),
        ]
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn summary(d: &hd::Document, id: hd::Id) -> serde_json::Map<String, serde_json::Value> {
        let master = d.object(id).unwrap().master.as_ref().unwrap();
        master.summary.as_ref().clone()
    }

    fn number_after(text: &str, before: &str) -> f64 {
        let at = text.find(before).expect(text) + before.len();
        let word = text[at..].split_whitespace().next().unwrap();
        word.trim_end_matches([',', ';', '.']).parse().expect(text)
    }

    /// The first acceptance test: two rectangles five tolerances apart, joined after Yes.
    fn joined(background: bool) -> (App, Vec<hd::Id>) {
        let gap = gap();
        let (mut a, ids) = parts(0, gap, background);
        let undos = doc(&a).undo_count();
        let [first, second] = facing(&a, &ids, gap);
        typed(&mut a, "JoinEdge\n");
        assert_eq!(
            a.exc_prompt().as_deref(),
            Some("Select first naked edge to join:")
        );
        a.join_edge_pick(first.0, first.1);
        assert_eq!(
            a.exc_prompt().as_deref(),
            Some("Select second naked edge to join:")
        );
        let before = counters();
        a.join_edge_pick(second.0, second.1);
        if background {
            assert!(a.exact_job_running());
            wait(&mut a);
            assert_eq!(counters(), before, "no OCCT measure on the UI thread");
        }
        let ask = a.exc_prompt().unwrap();
        assert!((number_after(&ask, "up to ") - gap).abs() < 1e-9, "{ask}");
        assert!(ask.contains(" millimeters apart"), "{ask}");
        assert!(ask.ends_with("Join them? <Yes> ( Yes  No ):"), "{ask}");
        assert_eq!(a.scene.doc.objects.len(), 2, "nothing before the answer");
        assert_eq!(doc(&a).undo_count(), undos);
        typed(&mut a, "Yes\n");
        assert!(a.exc.is_none(), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos + 1);
        (a, ids)
    }

    #[test]
    fn two_rectangles_apart_become_one_polysurface_in_one_undo() {
        let gap = gap();
        let (mut a, ids) = joined(false);
        let text = last(&a);
        assert!((number_after(&text, "up to ") - gap).abs() < 1e-9, "{text}");
        let covers = number_after(&text, "tolerance of ");
        assert!(covers >= gap && covers < 1.01 * gap, "{text}");
        assert!(text.ends_with("; 6 naked edges are left"), "{text}");
        let left: Vec<_> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        assert_eq!(left, ids[..1], "the first object stays, the second went");
        let s = summary(doc(&a), ids[0]);
        assert_eq!(s["face_types"], json!({"PLANE": 2}));
        // Eight edges of two squares, one of them shared now; nothing moved.
        assert_eq!(a.scene.exact.get(&ids[0].0).unwrap().edges.len(), 7);
        let x1 = s["bounds"][3].as_f64().unwrap();
        assert!((x1 - 2.0 - gap).abs() < 1e-9, "{x1}");
        typed(&mut a, "Undo\n");
        let back: Vec<_> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        assert_eq!(back.len(), 2);
        assert!(ids.iter().all(|i| back.contains(i)));
        for id in ids {
            assert_eq!(summary(doc(&a), id)["face_types"], json!({"PLANE": 1}));
        }
    }

    #[test]
    fn a_live_join_measures_on_the_worker_and_gives_the_same() {
        let (live, ids) = joined(true);
        let (sync, sids) = joined(false);
        assert_eq!(last(&live), last(&sync));
        assert_eq!(summary(doc(&live), ids[0]), summary(doc(&sync), sids[0]));
    }

    #[test]
    fn the_joined_polysurface_survives_save_and_open() {
        let (mut a, ids) = joined(false);
        for name in ["joined.narwhal", "joined.3dm"] {
            let path = std::env::temp_dir().join(format!("{}-{name}", std::process::id()));
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let back = if name.ends_with(".3dm") {
                hd::Document::open_3dm(&path).unwrap()
            } else {
                hd::Document::open_narwhal(&path).unwrap()
            };
            std::fs::remove_file(&path).unwrap();
            assert_eq!(back.object_ids(), &ids[..1], "{name}");
            let shape = back.exact_shape_of(ids[0]).unwrap();
            let source = crate::exact::Source::Master(shape.to_vec());
            assert_eq!(
                crate::exact::naked_edge_ids(&source).unwrap().len(),
                6,
                "{name}"
            );
            let faces = crate::exact::tessellate("back", &source, 1.0)
                .unwrap()
                .faces;
            assert_eq!(faces.len(), 2, "{name}");
            assert!(faces.iter().all(|f| f.surface_type == 0), "{name}: planes");
        }
    }

    #[test]
    fn no_and_escape_change_nothing() {
        let gap = gap();
        for answer in ["No\n", "maybe\nn\n", ""] {
            let (mut a, ids) = parts(0, gap, false);
            let undos = doc(&a).undo_count();
            let picks = facing(&a, &ids, gap);
            typed(&mut a, "JoinEdge\n");
            for (id, e) in picks {
                a.join_edge_pick(id, e);
            }
            typed(&mut a, answer);
            if answer.is_empty() {
                a.exc_cancel();
                assert_eq!(last(&a), "JoinEdge cancelled");
            } else {
                assert_eq!(last(&a), "JoinEdge: not joined; nothing changed");
            }
            assert!(a.exc.is_none());
            assert_eq!(a.scene.doc.objects.len(), 2);
            assert_eq!(doc(&a).undo_count(), undos);
        }
    }

    #[test]
    fn a_partial_overlap_is_refused_and_both_objects_stay() {
        let gap = gap();
        for kind in [2, 3] {
            let (mut a, ids) = parts(kind, gap, false);
            let undos = doc(&a).undo_count();
            let picks = facing(&a, &ids, gap);
            typed(&mut a, "JoinEdge\n");
            for (id, e) in picks {
                a.join_edge_pick(id, e);
            }
            assert!(last(&a).contains("correspond only partly"), "{}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), 2);
            assert_eq!(doc(&a).undo_count(), undos);
            assert_eq!(
                a.exc_prompt().as_deref(),
                Some("Select first naked edge to join:"),
                "the picks start again"
            );
        }
    }

    /// Edges within the tolerance need no question; the last join of a box closes a solid
    /// and the layer and name of the first pick stay.
    #[test]
    fn a_close_lid_joins_at_once_and_closes_the_box() {
        let (mut a, ids) = parts(4, 0.0, false);
        let id = ids[0];
        for round in 0..4 {
            let at_top = |a: &App, id: hd::Id| -> Vec<(u32, [f64; 3])> {
                let d = a.scene.exact.get(&id.0).unwrap();
                let source = crate::exact::Source::Master(
                    doc(a).master_source(id, NAME).unwrap().0.to_vec(),
                );
                let naked = crate::exact::naked_edge_ids(&source).unwrap();
                d.edges
                    .iter()
                    .zip(&d.edge_ids)
                    .filter(|(e, k)| {
                        naked.contains(&(*k + 1)) && e.iter().all(|p| (p[2] - 4.0).abs() < 1e-9)
                    })
                    .map(|(e, k)| {
                        let (p, q) = (e[0], e[e.len() - 1]);
                        (*k, [0, 1, 2].map(|i| (p[i] + q[i]) / 2.0))
                    })
                    .collect()
            };
            let mine = at_top(&a, id);
            let others = if round == 0 {
                at_top(&a, ids[1])
            } else {
                mine.clone()
            };
            let near = |p: [f64; 3], q: [f64; 3]| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-6);
            let (one, two) = mine
                .iter()
                .find_map(|(k, p)| {
                    let other = |o: &&(u32, [f64; 3])| near(o.1, *p) && (round == 0 || o.0 != *k);
                    others.iter().find(other).map(|o| (*k, o.0))
                })
                .expect("a pair of edges at one place");
            typed(&mut a, "JoinEdge\n");
            a.join_edge_pick(id, one);
            a.join_edge_pick(if round == 0 { ids[1] } else { id }, two);
            assert!(a.exc.is_none(), "round {round}: {}", last(&a));
        }
        assert!(
            last(&a).ends_with("; the result is a closed solid"),
            "{}",
            last(&a)
        );
        let s = summary(doc(&a), id);
        assert_eq!(s["airtight"], json!(true));
        assert_eq!(s["face_types"], json!({"PLANE": 6}));
    }

    #[test]
    fn wrong_picks_are_named_and_the_prompt_repeats() {
        let gap = gap();
        let (mut a, ids) = parts(4, gap, false);
        typed(&mut a, "JoinEdge\n");
        // A vertical edge of the open box joins two sides already.
        let d = a.scene.exact.get(&ids[0].0).unwrap();
        let k = d
            .edges
            .iter()
            .position(|e| e.iter().all(|p| p[0].abs() < 1e-9 && p[1].abs() < 1e-9))
            .unwrap();
        let inner = d.edge_ids[k];
        a.join_edge_pick(ids[0], inner);
        assert!(last(&a).contains("is not naked"), "{}", last(&a));
        let lid = edge_at_x(&a, ids[1], 2.0);
        a.join_edge_pick(ids[1], lid);
        a.join_edge_pick(ids[1], lid);
        assert!(last(&a).contains("already picked"), "{}", last(&a));
        a.scene.doc.locked.insert(ids[0].0);
        a.join_edge_pick(ids[0], inner);
        assert!(last(&a).contains("is locked"), "{}", last(&a));
        assert_eq!(
            a.exc_prompt().as_deref(),
            Some("Select second naked edge to join:")
        );
        typed(&mut a, "x\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "JoinEdge cancelled");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Two edges picked before the command answer both steps.
    #[test]
    fn preselected_edges_go_straight_to_the_question() {
        let gap = gap();
        let (mut a, ids) = parts(0, gap, false);
        for (id, e) in facing(&a, &ids, gap) {
            let part = (
                u128::from_le_bytes(id.0),
                narwhal_host_select::PartKind::Edge,
                e,
            );
            a.sel_parts.push(part);
        }
        typed(&mut a, "JoinEdge\n");
        assert!(a.exc_prompt().unwrap().starts_with("The edges are up to "));
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
    }
}
