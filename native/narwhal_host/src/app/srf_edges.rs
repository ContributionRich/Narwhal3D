// SPDX-License-Identifier: GPL-3.0-or-later
//! RemoveEdge, MergeAllEdges, ExtractPipedCurve and ConnectSrf (#1701, #1702, #1696, #1694),
//! NEW in the native host. They run in the `exactcmds` session and commit through the face
//! edit path (`facecmds`): ONE Undo record per run, none when nothing changes.
//!
//! * RemoveEdge: the picked edge between two faces on ONE exact surface removed, the two
//!   faces merged on that surface (geometry_core face edit op 9); the edges it split at its
//!   ends rejoin. An edge between different surfaces, a seam or a naked edge is refused.
//! * MergeAllEdges: every pair of edges of the selected polysurfaces that continue each
//!   other exactly on the same faces merged (op 10); the count is reported.
//! * ExtractPipedCurve: the rail of a pipe copied from its `pipe` recipe (exact NURBS
//!   rails as stored; arc, circle and polyline rails rebuilt from their exact typed form,
//!   the recipe's `xform` applied exactly). Objects without a pipe recipe are refused by
//!   name -- nothing is reconstructed from the surfaces.
//! * ConnectSrf: two picked edges of two single surfaces; each is extended past its edge
//!   to the exact curve where they meet and trimmed there (geometry_core `connect_srf_v2`).
//!
//! OURS (reported): ConnectSrf extends planar surfaces at STRAIGHT edges, and untrimmed
//! cylinders, cones, spheres, tori and extruded walls at any of their four sides, by at most
//! ten times the size of both surfaces. They must meet in a curve known exactly (a line, a
//! conic, or a wall's own profile on a plane); any other crossing, and every other surface,
//! says "not implemented yet". Extension is sticky for the
//! session. The prompts' wording. A circle rail's seam starts on an axis square to its
//! normal (the recipe keeps no seam).
use super::exactcmds::{quiet, Kind, Running, Step};
use super::facecmds::{prepared, FaceEditMade};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

/// ConnectSrf `Extension=Line` (else Smooth), sticky for the session.
static EXTENSION_LINE: AtomicBool = AtomicBool::new(false);

fn extension_name() -> &'static str {
    if EXTENSION_LINE.load(Ordering::Relaxed) {
        "Line"
    } else {
        "Smooth"
    }
}

pub(super) fn connect_prompt(r: &Running) -> String {
    let which = if r.edges.is_empty() {
        "first"
    } else {
        "second"
    };
    format!(
        "Select {which} edge to connect ( Extension={} ):",
        extension_name()
    )
}

impl App {
    /// RemoveEdge: one preselected edge runs at once, else the edge prompt.
    pub(super) fn remove_edge_start(&mut self, mut r: Running) -> Changed {
        let edges: Vec<(hd::Id, u32)> = self
            .sel_parts
            .iter()
            .filter(|p| p.1 == narwhal_host_select::PartKind::Edge)
            .map(|p| (hd::Id(p.0.to_le_bytes()), p.2))
            .collect();
        r.step = Step::Edges;
        // UnjoinEdge (#1722) takes every preselected edge at once.
        if edges.len() == 1 || (r.kind == Kind::UnjoinEdge && !edges.is_empty()) {
            r.faces = edges;
            self.exc = Some(r);
            return self.face_edit_run();
        }
        self.exc = Some(r);
        self.sync();
        quiet()
    }

    /// A click at RemoveEdge's or ConnectSrf's edge prompt.
    pub(super) fn srf_edge_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(kind) = self.exc.as_ref().map(|r| r.kind) else {
            return Changed::default();
        };
        let hit = self.edge_at(x, y).and_then(|(name, i)| {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id_string() == name)?;
            Some((hd::Id(o.id), (i as u32).saturating_sub(1)))
        });
        let Some((id, edge)) = hit else {
            return self.exc_say(format!(
                "{}: there is no edge of a surface, solid or polysurface under the cursor",
                kind.name()
            ));
        };
        self.srf_edge_pick(id, edge)
    }

    /// RemoveEdge runs on its one edge; ConnectSrf runs on its second (another object's).
    pub(super) fn srf_edge_pick(&mut self, id: hd::Id, edge: u32) -> Changed {
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        if matches!(r.kind, Kind::RemoveEdge | Kind::UnjoinEdge) {
            r.faces = vec![(id, edge)];
            return self.face_edit_run();
        }
        match r.edges.first().copied() {
            None => {
                r.edges.push((id, edge));
                self.sync();
                quiet()
            }
            Some((first, _)) if first == id => self.exc_say(
                "ConnectSrf: the second edge must be on another surface -- pick another".into(),
            ),
            Some((first, e)) => self.connect_srf_run((first, e), (id, edge)),
        }
    }

    /// Typed input at RemoveEdge's or ConnectSrf's edge prompt.
    pub(super) fn srf_edge_input(&mut self, text: &str) -> Changed {
        let Some(name) = self.exc.as_ref().map(|r| r.kind.name()) else {
            return Changed::default();
        };
        if text.is_empty() {
            return self.exc_end(format!("{name} cancelled"), false);
        }
        if name == "ConnectSrf" {
            let (opt, val) = match text.split_once('=') {
                Some((o, v)) => (o.trim(), Some(v.trim().to_ascii_lowercase())),
                None => (text, None),
            };
            if opt.eq_ignore_ascii_case("Extension") {
                let line = match val.as_deref() {
                    Some("line") => true,
                    Some("smooth") => false,
                    None => !EXTENSION_LINE.load(Ordering::Relaxed),
                    Some(_) => {
                        return self.exc_say("ConnectSrf: Extension is Smooth or Line".into())
                    }
                };
                EXTENSION_LINE.store(line, Ordering::Relaxed);
                self.sync();
                return quiet();
            }
        }
        self.exc_say(format!(
            "{name}: {text} -- typed edges are not implemented yet; pick the edges"
        ))
    }

    /// ConnectSrf: both exact faces extended and trimmed on the worker (inline outside a
    /// live session), committed as ONE Undo record replacing both.
    fn connect_srf_run(&mut self, a: (hd::Id, u32), b: (hd::Id, u32)) -> Changed {
        let sources = match self.history.authority.as_ref() {
            Some(au) => au
                .doc
                .master_source(a.0, "ConnectSrf")
                .and_then(|x| Ok((x, au.doc.master_source(b.0, "ConnectSrf")?)))
                .map_err(|e| e.message().to_string()),
            None => Err("no document: edits need the native document".to_string()),
        };
        let ((ba, format), (bb, _)) = match sources {
            Ok(s) => s,
            Err(e) => return self.exc_end(format!("ConnectSrf: {e}"), false),
        };
        let (ida, idb) = (a.0, b.0);
        let (ea, eb) = (a.1, b.1);
        let line = EXTENSION_LINE.load(Ordering::Relaxed);
        self.face_edit_spawn(Kind::ConnectSrf, move || {
            let err = |e: hd::Error| e.message().to_string();
            let mut replace = Vec::new();
            for (which, id) in [(0, ida), (1, idb)] {
                let bytes = hd::Document::connect_srf(&ba, ea, &bb, eb, line, which, format)
                    .map_err(err)?;
                replace.push((id, prepared(bytes)?.0));
            }
            Ok(FaceEditMade::made(
                replace,
                Vec::new(),
                "ConnectSrf: extended and trimmed 2 surfaces to meet".into(),
            ))
        })
    }

    /// ExtractPipedCurve: each selected pipe's rail as a new curve on the pipe's layer, ONE
    /// Undo record; objects without a pipe recipe are skipped by name.
    pub(super) fn extract_piped_curve_run(&mut self, ids: &[hd::Id]) -> Changed {
        let name = "ExtractPipedCurve";
        let mut curves = Vec::new();
        let mut notes = Vec::new();
        for &id in ids {
            let label = self.label_of(id);
            let recipe = self
                .history
                .authority
                .as_ref()
                .and_then(|a| a.doc.object(id))
                .and_then(|o| o.geometry.recipe().map(str::to_string));
            let rail = match recipe {
                Some(raw) => rail_of_recipe(&raw),
                None => Err("not a pipe: it has no pipe recipe".into()),
            };
            match rail.and_then(|c| crate::authority::encode(&Geometry::Curve(c))) {
                Ok(bytes) => curves.push((id, bytes)),
                Err(e) => notes.push(format!("{label} ({e})")),
            }
        }
        if curves.is_empty() {
            let why = if notes.is_empty() {
                "nothing selected".to_string()
            } else {
                format!("nothing extracted: skipped {}", notes.join(", "))
            };
            return self.exc_end(format!("{name}: {why}"), false);
        }
        let tail = if notes.is_empty() {
            String::new()
        } else {
            format!(" (skipped {})", notes.join(", "))
        };
        let report = format!("{name}: extracted {} rail curve(s){tail}", curves.len());
        self.face_edit_publish(Ok(FaceEditMade::made(Vec::new(), curves, report)))
    }
}

fn point(v: &Value) -> Option<P3> {
    let a = v.as_array()?;
    (a.len() == 3).then_some(())?;
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

fn number(v: &Value, key: &str) -> Result<f64, String> {
    v[key]
        .as_f64()
        .ok_or_else(|| format!("the pipe rail has no numeric {key}"))
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: P3) -> Option<P3> {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| [a[0] / l, a[1] / l, a[2] / l])
}

/// The rail of a `pipe` recipe as the exact curve it names, under the recipe's `xform`.
pub(super) fn rail_of_recipe(raw: &str) -> Result<NurbsCurve, String> {
    let v: Value = serde_json::from_str(raw).map_err(|_| "its recipe is malformed".to_string())?;
    let kind = v["kind"].as_str().unwrap_or("");
    if kind != "pipe" {
        return Err(format!("not a pipe: its recipe is a {kind}"));
    }
    let mut c = curve_of_profile(&v["rail"])?;
    match v.get("xform") {
        None | Some(Value::Null) => {}
        Some(Value::Array(x)) if x.is_empty() => {}
        Some(Value::Array(x)) if x.len() == 16 => {
            let mut m = [0.0; 16];
            for (k, e) in x.iter().enumerate() {
                m[k] = e.as_f64().ok_or("its recipe xform is not numeric")?;
            }
            let mut g = Geometry::Curve(c);
            crate::geom::transform(&mut g, &m)?;
            let Geometry::Curve(t) = g else {
                return Err("the transformed rail is not a curve".into());
            };
            c = t;
        }
        Some(_) => return Err("its recipe xform is malformed".into()),
    }
    Ok(c)
}

/// A recipe profile (`{"ctype": ...}`) as the exact curve: NURBS as stored, polylines and
/// lines by their points, arcs and circles by their exact centre, radius and frame.
fn curve_of_profile(p: &Value) -> Result<NurbsCurve, String> {
    let bad = |what: &str| format!("the pipe rail's {what} is malformed");
    match p["ctype"].as_str().unwrap_or("") {
        "nurbs" => {
            let degree = p["degree"].as_u64().ok_or_else(|| bad("degree"))? as usize;
            let poles = p["poles"].as_array().ok_or_else(|| bad("poles"))?;
            let weights = p["weights"].as_array().ok_or_else(|| bad("weights"))?;
            let knots: Vec<f64> = p["knots"]
                .as_array()
                .ok_or_else(|| bad("knots"))?
                .iter()
                .map(|k| k.as_f64().ok_or_else(|| bad("knots")))
                .collect::<Result<_, _>>()?;
            if poles.len() != weights.len() || poles.len() < degree + 1 {
                return Err(bad("poles"));
            }
            let mut cvs = Vec::with_capacity(poles.len() * 4);
            let mut rational = false;
            for (q, w) in poles.iter().zip(weights) {
                let q = point(q).ok_or_else(|| bad("poles"))?;
                let w = w.as_f64().ok_or_else(|| bad("weights"))?;
                rational |= w != 1.0;
                cvs.extend_from_slice(&[q[0] * w, q[1] * w, q[2] * w, w]);
            }
            Ok(NurbsCurve {
                order: degree + 1,
                knots,
                cvs,
                rational,
            })
        }
        "polyline" => {
            let pts: Vec<P3> = p["points"]
                .as_array()
                .ok_or_else(|| bad("points"))?
                .iter()
                .map(|q| point(q).ok_or_else(|| bad("points")))
                .collect::<Result<_, _>>()?;
            if pts.len() < 2 {
                return Err(bad("points"));
            }
            Ok(crate::geom::polyline(&pts))
        }
        "line" => {
            let a = point(&p["a"]).ok_or_else(|| bad("start"))?;
            let b = point(&p["b"]).ok_or_else(|| bad("end"))?;
            Ok(crate::geom::polyline(&[a, b]))
        }
        "arc" | "circle" => {
            let c = point(&p["center"]).ok_or_else(|| bad("center"))?;
            let r = number(p, "radius")?;
            let n = point(&p["normal"])
                .and_then(unit)
                .ok_or_else(|| bad("normal"))?;
            if p["ctype"] == "circle" {
                let seed = if n[0].abs() < 0.9 {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, 1.0, 0.0]
                };
                let x = unit(cross(cross(n, seed), n)).ok_or_else(|| bad("normal"))?;
                return Ok(crate::geom::circle(c, r, x, cross(n, x)));
            }
            let x = point(&p["xaxis"])
                .and_then(unit)
                .ok_or_else(|| bad("xaxis"))?;
            let (start, end) = (number(p, "start")?, number(p, "end")?);
            if start.abs() > 0.0 || !(end > 0.0 && end <= std::f64::consts::TAU) {
                return Err("not implemented yet: an arc rail not starting at its x axis".into());
            }
            Ok(crate::geom::arc_curve(c, x, cross(n, x), r, end))
        }
        other => Err(format!("not implemented yet: a {other} rail")),
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::boolean_bg_tests::doc;
    use super::super::facecmds::tests::{last, select, summary};
    use super::super::tests::{app, typed};
    use super::*;
    use serde_json::json;

    extern "C" {
        fn narwhal_geometry_core_face_edit_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        fn narwhal_geometry_core_merge_edges_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        fn narwhal_geometry_core_connect_srf_fixture_v1(
            kind: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
    }

    type Fixture = unsafe extern "C" fn(u32, *mut u8, usize) -> i64;

    fn bytes(f: Fixture, kind: u32) -> Vec<u8> {
        let n = unsafe { f(kind, std::ptr::null_mut(), 0) };
        assert!(n > 0, "fixture {kind}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(unsafe { f(kind, b.as_mut_ptr(), b.len()) }, n);
        b
    }

    fn add(a: &mut App, b: Vec<u8>) -> hd::Id {
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(b)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn fresh() -> App {
        let mut a = app();
        a.ensure_authority().unwrap();
        a
    }

    fn edges_of(a: &App, id: hd::Id) -> usize {
        let m = doc(a).object(id).unwrap().master.as_ref().unwrap();
        hd::Document::edge_count(&m.bintools).unwrap()
    }

    fn near(b: &Value, want: [f64; 6]) -> bool {
        (0..6).all(|k| b[k].as_f64().is_some_and(|v| (v - want[k]).abs() <= 1e-6))
    }

    fn start_and_pick(a: &mut App, cmd: &str, picks: &[(hd::Id, u32)]) {
        typed(a, &format!("{cmd}\n"));
        for &(id, e) in picks {
            a.srf_edge_pick(id, e);
        }
    }

    /// RemoveEdge on a box whose top is split by a line: of every edge, only that line is
    /// removable; it gives the airtight 6-face box (12 edges) as ONE Undo record. A plain
    /// box edge is refused with no Undo record.
    #[test]
    fn remove_edge_restores_a_six_face_box() {
        let mut ok = Vec::new();
        for e in 0..20 {
            let mut a = fresh();
            let id = add(
                &mut a,
                bytes(narwhal_geometry_core_face_edit_fixture_v1, 17),
            );
            if e >= edges_of(&a, id) as u32 {
                break;
            }
            let undos = doc(&a).undo_count();
            start_and_pick(&mut a, "RemoveEdge", &[(id, e)]);
            if doc(&a).undo_count() == undos + 1 {
                let s = summary(&a, id);
                assert_eq!(s["face_types"], json!({"PLANE": 6}), "{}", last(&a));
                assert_eq!(s["airtight"], Value::Bool(true));
                assert_eq!(edges_of(&a, id), 12);
                assert_eq!(last(&a), "RemoveEdge: removed 1 edge, 7 faces to 6");
                ok.push(e);
            } else {
                assert_eq!(doc(&a).undo_count(), undos, "a refusal records nothing");
                assert!(last(&a).contains("no edge was removed"), "{}", last(&a));
            }
        }
        assert_eq!(ok.len(), 1, "only the split line: {ok:?}");
    }

    /// UnjoinEdge (#1722) on a plain box: every edge unjoins as ONE Undo record; the six
    /// PLANE faces stay, the box opens (no longer airtight) with one edge more, and Undo
    /// brings the closed box back. Unjoining that edge again is refused with no record.
    #[test]
    fn unjoin_edge_opens_a_box_along_one_edge() {
        let mut a = fresh();
        let id = add(
            &mut a,
            crate::exact::replay(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#).unwrap(),
        );
        assert_eq!(edges_of(&a, id), 12);
        let undos = doc(&a).undo_count();
        start_and_pick(&mut a, "UnjoinEdge", &[(id, 0)]);
        assert_eq!(doc(&a).undo_count(), undos + 1, "{}", last(&a));
        assert_eq!(last(&a), "UnjoinEdge: unjoined 1 edge(s)");
        let s = summary(&a, id);
        assert_eq!(s["face_types"], json!({"PLANE": 6}));
        assert_eq!(s["airtight"], Value::Bool(false));
        assert_eq!(edges_of(&a, id), 13);
        // The old shared edge is naked now: unjoining it (or its twin) again is refused.
        let n = edges_of(&a, id) as u32;
        let refused = (0..n)
            .filter(|&e| {
                let before = doc(&a).undo_count();
                start_and_pick(&mut a, "UnjoinEdge", &[(id, e)]);
                let r = doc(&a).undo_count() == before;
                if !r {
                    typed(&mut a, "Undo\n");
                }
                r
            })
            .count();
        assert_eq!(refused, 2, "exactly the two naked edges");
        typed(&mut a, "Undo\n");
        assert_eq!(summary(&a, id)["airtight"], Value::Bool(true));
        assert_eq!(edges_of(&a, id), 12);
    }

    /// MergeAllEdges: a box edge split in two merges back (13 -> 12 edges, 6 PLANE faces)
    /// as ONE Undo record; again, nothing merges and no Undo record is made.
    #[test]
    fn merge_all_edges_merges_once_then_records_nothing() {
        let mut a = fresh();
        let id = add(
            &mut a,
            bytes(narwhal_geometry_core_merge_edges_fixture_v1, 0),
        );
        assert_eq!(edges_of(&a, id), 13);
        select(&mut a, id);
        let undos = doc(&a).undo_count();
        typed(&mut a, "MergeAllEdges\n");
        assert_eq!(last(&a), "MergeAllEdges: merged 1 edge(s) of 1 object(s)");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        assert_eq!(edges_of(&a, id), 12);
        assert_eq!(summary(&a, id)["face_types"], json!({"PLANE": 6}));
        select(&mut a, id);
        typed(&mut a, "MergeAllEdges\n");
        assert!(last(&a).contains("no edges to merge"), "{}", last(&a));
        assert_eq!(doc(&a).undo_count(), undos + 1);
        // Picked after the command starts.
        let mut b = fresh();
        let id = add(
            &mut b,
            bytes(narwhal_geometry_core_merge_edges_fixture_v1, 4),
        );
        typed(&mut b, "MergeAllEdges\n");
        assert!(
            b.prompt().starts_with("Select polysurfaces"),
            "{}",
            b.prompt()
        );
        select(&mut b, id);
        typed(&mut b, "\n");
        assert_eq!(last(&b), "MergeAllEdges: merged 2 edge(s) of 1 object(s)");
    }

    /// Two perpendicular planes one unit apart meet on x = 3, z = 0: one pair of picked
    /// edges extends both, each staying ONE planar face, as ONE Undo record; parallel and
    /// curved surfaces are refused by name with no Undo record.
    #[test]
    fn connect_srf_meets_perpendicular_planes_and_refuses_the_rest() {
        let _turn = extension_turn();
        let mut met = 0;
        for ea in 0..4 {
            for eb in 0..4 {
                let mut a = fresh();
                let f = narwhal_geometry_core_connect_srf_fixture_v1;
                let (ia, ib) = (add(&mut a, bytes(f, 0)), add(&mut a, bytes(f, 1)));
                let undos = doc(&a).undo_count();
                start_and_pick(&mut a, "ConnectSrf", &[(ia, ea), (ib, eb)]);
                if doc(&a).undo_count() != undos + 1 {
                    assert_eq!(doc(&a).undo_count(), undos);
                    continue;
                }
                let (sa, sb) = (summary(&a, ia), summary(&a, ib));
                assert_eq!(sa["face_types"], json!({"PLANE": 1}));
                assert_eq!(sb["face_types"], json!({"PLANE": 1}));
                if near(&sa["bounds"], [0.0, 0.0, 0.0, 3.0, 2.0, 0.0])
                    && near(&sb["bounds"], [3.0, 0.0, 0.0, 3.0, 2.0, 3.0])
                {
                    met += 1;
                    assert_eq!(
                        last(&a),
                        "ConnectSrf: extended and trimmed 2 surfaces to meet"
                    );
                }
            }
        }
        assert_eq!(met, 1, "exactly the facing edge pair meets on the line");
        let f = narwhal_geometry_core_connect_srf_fixture_v1;
        for (other, why) in [(2, "cannot meet"), (3, "is closed")] {
            let mut a = fresh();
            let (ia, ib) = (add(&mut a, bytes(f, 0)), add(&mut a, bytes(f, other)));
            let undos = doc(&a).undo_count();
            start_and_pick(&mut a, "ConnectSrf", &[(ia, 0), (ib, 0)]);
            assert!(last(&a).contains(why), "{}", last(&a));
            assert_eq!(doc(&a).undo_count(), undos);
        }
        // Same surface twice, Esc-like Enter, and the sticky option.
        let mut a = fresh();
        let ia = add(&mut a, bytes(f, 0));
        start_and_pick(&mut a, "ConnectSrf", &[(ia, 0), (ia, 1)]);
        assert!(last(&a).contains("another surface"), "{}", last(&a));
        typed(&mut a, "Extension=Line\n");
        assert!(a.prompt().contains("Extension=Line"), "{}", a.prompt());
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ConnectSrf cancelled");
        typed(&mut a, "ConnectSrf\n");
        assert!(
            a.prompt().contains("Extension=Line"),
            "sticky: {}",
            a.prompt()
        );
        typed(&mut a, "Extension=Smooth\n");
        typed(&mut a, "\n");
    }

    /// Extension is one setting of the whole program: tests that set it take turns.
    fn extension_turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn names(a: &App) -> Vec<(String, Option<hd::Id>)> {
        (a.scene.doc.objects.iter())
            .map(|o| (o.id_string(), a.layer_id_of(hd::Id(o.id))))
            .collect()
    }

    fn click_at(a: &mut App, p: P3) {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    }

    /// A wall over an arc, one unit above a floor, both drawn and then picked with the mouse:
    /// the wall comes down as the same cylinder, the floor goes on to the wall's circle, as ONE
    /// Undo record, and both stay the objects they were.
    #[test]
    fn connect_srf_brings_a_curved_wall_down_to_a_floor() {
        let mut a = fresh();
        typed(
            &mut a,
            "Arc\n20,20,1\n24,20,1\n90\nSelLast\nExtrudeCrv\nSolid=No\n3\n",
        );
        typed(
            &mut a,
            "Rectangle\n18,20.5,0\n22,22.5,0\nSelNone\nSelLast\nPlanarSrf\nSelNone\n",
        );
        let n = a.scene.doc.objects.len();
        let wall = (a.scene.doc.objects.iter())
            .map(|o| hd::Id(o.id))
            .find(|id| doc(&a).object(*id).unwrap().master.is_some())
            .unwrap();
        let floor = hd::Id(a.scene.doc.objects[n - 1].id);
        let before = names(&a);
        let old = [summary(&a, wall), summary(&a, floor)];
        assert_eq!(old[0]["face_types"], json!({"CYLINDER": 1}));
        let undos = doc(&a).undo_count();
        typed(&mut a, "ConnectSrf\n");
        let half = 20.0 + 4.0 * 0.5f64.sqrt();
        click_at(&mut a, [half, half, 1.0]);
        assert!(a.prompt().starts_with("Select second"), "{}", a.prompt());
        click_at(&mut a, [22.0, 21.0, 0.0]);
        assert_eq!(
            last(&a),
            "ConnectSrf: extended and trimmed 2 surfaces to meet"
        );
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let (w, f) = (summary(&a, wall), summary(&a, floor));
        assert_eq!(w["face_types"], json!({"CYLINDER": 1}));
        assert_eq!(f["face_types"], json!({"PLANE": 1}));
        assert!(
            near(&w["bounds"], [20.0, 20.0, 0.0, 24.0, 24.0, 4.0]),
            "{w:?}"
        );
        let far = 20.0 + (16.0f64 - 0.25).sqrt();
        assert!(
            near(&f["bounds"], [18.0, 20.5, 0.0, far, 22.5, 0.0]),
            "{f:?}"
        );
        assert_eq!(names(&a), before);
        typed(&mut a, "Undo\n");
        assert_eq!([summary(&a, wall), summary(&a, floor)], old);
        typed(&mut a, "Redo\n");
        assert_eq!(summary(&a, wall), w);
    }

    /// A floor that reaches past the wall's circle is cut back on the side that is picked; and
    /// a wall over a curve through many points keeps every one of them on the floor.
    #[test]
    fn connect_srf_cuts_a_floor_back_and_takes_a_freeform_wall() {
        let mut a = fresh();
        typed(
            &mut a,
            "Arc\n20,20,1\n24,20,1\n90\nSelLast\nExtrudeCrv\nSolid=No\n3\n",
        );
        typed(
            &mut a,
            "Rectangle\n18,20.5,0\n27,22.5,0\nSelNone\nSelLast\nPlanarSrf\nSelNone\n",
        );
        let floor = hd::Id(a.scene.doc.objects.last().unwrap().id);
        typed(&mut a, "ConnectSrf\n");
        let half = 20.0 + 4.0 * 0.5f64.sqrt();
        click_at(&mut a, [half, half, 1.0]);
        click_at(&mut a, [27.0, 21.0, 0.0]);
        let f = summary(&a, floor);
        let far = 20.0 + (16.0f64 - 0.25).sqrt();
        assert!(
            near(&f["bounds"], [18.0, 20.5, 0.0, far, 22.5, 0.0]),
            "{f:?} {}",
            last(&a)
        );

        let mut a = fresh();
        typed(
            &mut a,
            "InterpCrv\n20,20,1\n21,21,1\n22,19.5,1\n23,20.5,1\n24,20,1\n25,21,1\n26,20,1\n\n",
        );
        typed(&mut a, "SelLast\nExtrudeCrv\nSolid=No\n3\n");
        typed(
            &mut a,
            "Rectangle\n21,15,0\n25,17,0\nSelNone\nSelLast\nPlanarSrf\nSelNone\n",
        );
        let n = a.scene.doc.objects.len();
        let (wall, floor) = (
            hd::Id(a.scene.doc.objects[n - 3].id),
            hd::Id(a.scene.doc.objects[n - 1].id),
        );
        let old = summary(&a, wall);
        typed(&mut a, "ConnectSrf\n");
        click_at(&mut a, [22.0, 19.5, 1.0]);
        click_at(&mut a, [23.5, 17.0, 0.0]);
        assert_eq!(
            last(&a),
            "ConnectSrf: extended and trimmed 2 surfaces to meet"
        );
        let (w, f) = (summary(&a, wall), summary(&a, floor));
        assert_eq!(w["face_types"], old["face_types"]);
        for k in [0, 1, 3, 4, 5] {
            let (x, y) = (
                w["bounds"][k].as_f64().unwrap(),
                old["bounds"][k].as_f64().unwrap(),
            );
            assert!((x - y).abs() < 1e-6, "{k}: {x} {y}");
        }
        assert!(w["bounds"][2].as_f64().unwrap().abs() < 1e-6);
        assert_eq!(f["face_types"], json!({"PLANE": 1}));
        assert!(f["bounds"][4].as_f64().unwrap() > 20.5);
    }

    /// Extension reaches the kernel: past the end of its arc the wall goes on round, or along
    /// the tangent.
    #[test]
    fn connect_srf_extension_is_smooth_or_line() {
        let _turn = extension_turn();
        let f = narwhal_geometry_core_connect_srf_fixture_v1;
        // Smooth reaches the plane from either end of the arc, Line from one only.
        let root = 3f64.sqrt();
        for (option, want) in [("Smooth", vec![-root, root]), ("Line", vec![2.0])] {
            let mut lows = Vec::new();
            for (ea, eb) in (0..16).map(|k| (k / 4, k % 4)) {
                let mut a = fresh();
                let (ia, ib) = (add(&mut a, bytes(f, 5)), add(&mut a, bytes(f, 9)));
                let undos = doc(&a).undo_count();
                let start = format!("ConnectSrf\nExtension={option}");
                start_and_pick(&mut a, &start, &[(ia, ea), (ib, eb)]);
                if doc(&a).undo_count() > undos {
                    lows.push(summary(&a, ib)["bounds"][1].as_f64().unwrap());
                }
            }
            lows.sort_by(f64::total_cmp);
            let same = lows.iter().zip(&want).all(|(x, y)| (x - y).abs() < 1e-7);
            assert!(lows.len() == want.len() && same, "{option} {lows:?}");
        }
        EXTENSION_LINE.store(false, Ordering::Relaxed);
    }

    #[test]
    fn connect_srf_refuses_curved_pairs_by_name() {
        let _turn = extension_turn();
        let f = narwhal_geometry_core_connect_srf_fixture_v1;
        for (x, y, option, why) in [
            (5, 16, "Smooth", "another curve that is known exactly"),
            (17, 6, "Smooth", "is closed"),
            (5, 18, "Smooth", "within reach"),
            (10, 11, "Line", "Extension=Line for this surface"),
        ] {
            let mut a = fresh();
            let (ia, ib) = (add(&mut a, bytes(f, x)), add(&mut a, bytes(f, y)));
            let undos = doc(&a).undo_count();
            let start = format!("ConnectSrf\nExtension={option}");
            start_and_pick(&mut a, &start, &[(ia, 0), (ib, 0)]);
            assert!(last(&a).contains(why), "{}", last(&a));
            assert_eq!(doc(&a).undo_count(), undos);
        }
        // Surfaces that meet at the picked edges: nothing changes, and no Undo record.
        let mut met = 0;
        for (ea, eb) in (0..16).map(|k| (k / 4, k % 4)) {
            let mut a = fresh();
            let (ia, ib) = (add(&mut a, bytes(f, 5)), add(&mut a, bytes(f, 22)));
            let undos = doc(&a).undo_count();
            start_and_pick(
                &mut a,
                "ConnectSrf\nExtension=Smooth",
                &[(ia, ea), (ib, eb)],
            );
            if last(&a).contains("already; nothing changed") {
                met += 1;
                assert_eq!(doc(&a).undo_count(), undos);
            }
        }
        assert_eq!(met, 1);
    }

    /// It is on the menu, enabled, and the menu runs it.
    #[test]
    fn connect_srf_is_on_the_surface_menu() {
        use narwhal_host_chrome::content::MenuRow;
        fn state(rows: &[MenuRow], want: &str) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == want => Some(*enabled),
                MenuRow::Submenu { rows, .. } => state(rows, want),
                _ => None,
            })
        }
        let mut a = fresh();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let surface = &menus.iter().find(|(n, _)| n == "Surface").unwrap().1;
        assert_eq!(state(surface, "connectsrf"), Some(true));
        a.run_chrome_command("connectsrf");
        assert!(
            a.prompt().starts_with("Select first edge"),
            "{}",
            a.prompt()
        );
    }

    /// ExtractPipedCurve on a pipe along an arc: the extracted curve has exactly the arc's
    /// control points, weights and knots, on one Undo record; a box (no pipe recipe) is
    /// refused by name with no Undo record.
    #[test]
    fn extract_piped_curve_gives_the_arc_back_exactly() {
        let mut a = fresh();
        typed(&mut a, "Arc\n0,0,0\n10,0,0\n5,5,0\n");
        let Geometry::Curve(arc) = a.scene.doc.objects[0].geometry.clone() else {
            panic!("an arc")
        };
        a.scene.selected = vec![0];
        typed(&mut a, "Pipe\n1\n1\n\n");
        let k = a.scene.doc.objects.len() - 1;
        let pipe = a.scene.doc.objects[k].id;
        a.scene.selected = vec![k as u32];
        let undos = doc(&a).undo_count();
        typed(&mut a, "ExtractPipedCurve\n");
        assert_eq!(last(&a), "ExtractPipedCurve: extracted 1 rail curve(s)");
        assert_eq!(doc(&a).undo_count(), undos + 1);
        let o = a.scene.doc.objects.last().unwrap();
        assert_ne!(o.id, pipe);
        let Geometry::Curve(c) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        assert_eq!(c.order, arc.order);
        assert_eq!(c.cvs.len(), arc.cvs.len());
        for (x, y) in c.cvs.iter().zip(&arc.cvs) {
            assert!((x - y).abs() <= 1e-9, "{:?} vs {:?}", c.cvs, arc.cvs);
        }
        for (x, y) in c.knots.iter().zip(&arc.knots) {
            assert!((x - y).abs() <= 1e-9, "{:?} vs {:?}", c.knots, arc.knots);
        }
        let mut b = fresh();
        let id = add(
            &mut b,
            bytes(narwhal_geometry_core_face_edit_fixture_v1, 17),
        );
        select(&mut b, id);
        let undos = doc(&b).undo_count();
        typed(&mut b, "ExtractPipedCurve\n");
        assert!(last(&b).contains("no pipe recipe"), "{}", last(&b));
        assert_eq!(doc(&b).undo_count(), undos);
    }

    /// A NURBS rail travels as stored, and a moved pipe's rail moves exactly with it.
    #[test]
    fn nurbs_rails_are_copied_and_xforms_applied() {
        let raw = json!({"kind": "pipe", "radius": 1,
            "rail": {"ctype": "nurbs", "degree": 2, "poles": [[0,0,0],[1,2,0],[3,0,1]],
                "weights": [1.0, 0.5, 1.0], "knots": [0.0, 0.0, 1.0, 1.0]},
            "xform": [1,0,0,5, 0,1,0,0, 0,0,1,0, 0,0,0,1]})
        .to_string();
        let c = rail_of_recipe(&raw).unwrap();
        assert_eq!(c.order, 3);
        assert_eq!(c.knots, vec![0.0, 0.0, 1.0, 1.0]);
        assert_eq!(
            c.cvs,
            vec![5.0, 0.0, 0.0, 1.0, 3.0, 1.0, 0.0, 0.5, 8.0, 0.0, 1.0, 1.0]
        );
        assert!(c.rational);
        assert!(rail_of_recipe(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#)
            .unwrap_err()
            .contains("not a pipe"));
    }

    #[test]
    fn every_new_command_is_wired() {
        for n in [
            "RemoveEdge",
            "MergeAllEdges",
            "ExtractPipedCurve",
            "ConnectSrf",
        ] {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&n.to_lowercase().as_str()),
                "{n}"
            );
            assert!(crate::help_lines::HELP.iter().any(|(k, _)| *k == n), "{n}");
        }
    }
}
