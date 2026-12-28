// SPDX-License-Identifier: GPL-3.0-or-later
//! A live session's viewport interaction -- orbit, pan, zoom, hover with object snaps,
//! selection, a Gumball move drag, a click-drag move and the Properties refresh -- runs
//! no exact OCCT work (replay, transform, bounds, inspection, tessellation, Boolean) on
//! the UI thread, on a document of exact solids that includes an OCCT master with no
//! recipe (kk's kind).
use super::boolean_bg_tests::counters;
use super::tests::{app, typed};
use super::*;
use crate::buttons::Button;
use crate::exact::{self, Source};
use narwhal_host_document as hd;

/// A recipe sphere, a recipe cylinder and an OCCT master with no recipe, displayed by
/// the exact-display worker, exact effects on their worker too (the window's setup).
fn live() -> App {
    let mut a = app();
    a.scene.tessellate_in_background().unwrap();
    a.background_exact = true;
    typed(&mut a, "Sphere\n-5,2,1\n3\n");
    typed(&mut a, "Cylinder\n4,-3,0\n2\n4\n");
    let Some(Geometry::Solid(Source::Recipe(json))) =
        a.scene.doc.objects.last().map(|o| o.geometry.clone())
    else {
        panic!("{:?}", a.hud.cmd.transcript())
    };
    let moved = exact::translate(
        &Source::Master(exact::replay(&json).unwrap()),
        [-2.0, 6.0, 0.0],
    )
    .unwrap();
    a.history
        .add(&mut a.scene.doc, Geometry::Solid(moved))
        .unwrap();
    a.scene.rebuild();
    settle(&mut a);
    a.scene.selected.clear();
    a.sync();
    a
}

/// Lets the workers finish and the main loop take their results (between gestures).
fn settle(a: &mut App) {
    a.scene.wait_exact();
    a.exact_arrived();
    super::boolean_bg_tests::wait(a);
}

fn centre(a: &App) -> (f64, f64) {
    snap::project(a.scene.camera(), [0.0, 0.0, 1.0]).unwrap()
}

/// Runs `gesture`, then the main loop's turns that take the workers' results (also on
/// this thread), and returns the UI-thread exact counters they moved.
fn measured(a: &mut App, gesture: impl FnOnce(&mut App)) -> [u64; 4] {
    let before = counters();
    gesture(a);
    settle(a);
    let after = counters();
    [0, 1, 2, 3].map(|k| after[k] - before[k])
}

fn orbit(a: &mut App) {
    let (x, y) = centre(a);
    for k in 0..10 {
        a.cursor(x + 4.0 * k as f64, y);
        a.nav_drag(Button::Right, 4.0, 1.0, 0);
        a.sync();
    }
}

fn pan(a: &mut App) {
    let (x, y) = centre(a);
    for k in 0..10 {
        a.cursor(x, y + 3.0 * k as f64);
        a.nav_drag(Button::Right, 3.0, 2.0, crate::camera::MOD_SHIFT);
        a.sync();
    }
}

fn zoom(a: &mut App) {
    let (x, y) = centre(a);
    for _ in 0..6 {
        a.wheel(x, y, 1.0, 0);
        a.sync();
    }
    for _ in 0..6 {
        a.wheel(x, y, -1.0, 0);
        a.sync();
    }
}

/// Idle hover, then hover while a command wants a point (object snaps searched).
fn hover(a: &mut App) {
    let (x, y) = centre(a);
    for k in 0..12 {
        a.cursor(x - 60.0 + 10.0 * k as f64, y + 5.0);
    }
    typed(a, "Line\n");
    for k in 0..12 {
        a.cursor(x - 60.0 + 10.0 * k as f64, y - 5.0);
    }
    typed(a, "\u{1b}");
}

fn select_all(a: &mut App) {
    typed(a, "SelAll\n");
    assert_eq!(a.scene.selected.len(), 3);
    a.sync();
}

/// Presses the move arrow along x of the active view's Gumball and drags it (no
/// release: the drag itself, frame by frame).
fn gumball_drag(a: &mut App) -> (f64, f64) {
    let w = a.gumball_widget(a.scene.active).expect("gumball");
    let h = w
        .handles
        .iter()
        .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
        .expect("move arrow");
    let line = &h.hot[0];
    let (x, y) = snap::project(a.scene.camera(), line[line.len() / 2]).unwrap();
    a.press_with(x, y, false, false);
    for k in 1..=10 {
        a.cursor(x + 4.0 * k as f64, y);
        a.sync();
    }
    (x + 40.0, y)
}

#[test]
fn live_interaction_runs_no_exact_kernel_work_on_the_ui_thread() {
    let mut a = live();
    let mut report = Vec::new();
    let gesture =
        |report: &mut Vec<(String, [u64; 4])>, name: &str, a: &mut App, g: &dyn Fn(&mut App)| {
            let d = measured(a, |a| g(a));
            report.push((name.to_string(), d));
        };
    gesture(&mut report, "orbit", &mut a, &orbit);
    gesture(&mut report, "pan", &mut a, &pan);
    gesture(&mut report, "zoom", &mut a, &zoom);
    gesture(&mut report, "hover", &mut a, &hover);
    gesture(&mut report, "select", &mut a, &select_all);
    gesture(&mut report, "orbit selected", &mut a, &orbit);
    gesture(&mut report, "zoom selected", &mut a, &zoom);
    gesture(&mut report, "hover selected", &mut a, &hover);
    let mut end = (0.0, 0.0);
    {
        let d = measured(&mut a, |a| end = gumball_drag(a));
        report.push(("gumball drag".into(), d));
        // settle() took no drag result: the drag is still held.
        assert!(a.gum.is_some(), "the drag is held");
    }
    {
        let d = measured(&mut a, |a| {
            a.release(end.0, end.1);
            a.sync();
        });
        report.push(("gumball release".into(), d));
    }
    gesture(&mut report, "after move", &mut a, &|a: &mut App| {
        a.sync();
        orbit(a);
    });
    eprintln!("[booleans, measures, tessellations, document measures]");
    for (n, d) in &report {
        eprintln!("{n:>16}: {d:?}");
    }
    let hot: Vec<_> = report.iter().filter(|(_, d)| *d != [0; 4]).collect();
    assert!(hot.is_empty(), "UI-thread exact work: {hot:?}");
}

/// The document after a Gumball move drag of everything: each object's app geometry,
/// exact master bytes, recipe and summary, the Undo count and its name, the selection
/// and the command-line report.
type Moved = (
    Vec<(Geometry, Option<Vec<u8>>, Option<String>, Option<String>)>,
    usize,
    Vec<u32>,
    Vec<String>,
);
fn gumball_moved(background: bool) -> Moved {
    let mut a = live();
    a.background_exact = background;
    select_all(&mut a);
    let end = gumball_drag(&mut a);
    let c = counters();
    a.release(end.0, end.1);
    if background {
        assert_eq!(counters(), c, "the move measured on the UI thread");
        assert!(a.exact_job_running(), "the move runs on its worker");
        assert!(
            !a.scene.drag_hidden.is_empty(),
            "the moved preview stays drawn meanwhile"
        );
    }
    settle(&mut a);
    if background {
        assert_eq!(counters(), c, "the move's commit measured on the UI thread");
    }
    assert!(a.scene.drag_hidden.is_empty(), "the preview went");
    let d = &a.history.authority.as_ref().unwrap().doc;
    let objects = a
        .scene
        .doc
        .objects
        .iter()
        .map(|o| {
            let h = d.object(hd::Id(o.id)).unwrap();
            (
                o.geometry.clone(),
                h.master.as_ref().map(|m| m.bintools.to_vec()),
                h.geometry.recipe().map(str::to_string),
                h.master
                    .as_ref()
                    .map(|m| serde_json::Value::Object((*m.summary).clone()).to_string()),
            )
        })
        .collect();
    let transcript = a.hud.cmd.transcript();
    let tail = transcript
        .iter()
        .rev()
        .take(1)
        .map(|l| l.to_string())
        .collect();
    (objects, d.undo_count(), a.scene.selected.clone(), tail)
}

/// A live Gumball move carries every moved solid's display and facts along: nothing is
/// re-tessellated after the commit, and what is shown is the moved solid's own display
/// (a fresh tessellation of the moved source at the same scale) and facts.
#[test]
fn a_live_gumball_move_carries_the_displays() {
    let mut a = live();
    select_all(&mut a);
    let end = gumball_drag(&mut a);
    a.release(end.0, end.1);
    super::boolean_bg_tests::wait(&mut a);
    assert!(a.scene.drag_hidden.is_empty(), "the move committed");
    assert!(
        !a.scene.exact.busy(),
        "a moved solid was re-tessellated after a pure translation"
    );
    let scale = a.scene.exact.units_per_pixel();
    let mut solids = 0;
    for o in &a.scene.doc.objects {
        let Geometry::Solid(s) = &o.geometry else {
            continue;
        };
        solids += 1;
        let shown = a.scene.exact.get(&o.id).expect("a display").clone();
        let fresh = exact::tessellate(&o.id_string(), s, scale).unwrap();
        let close = |p: &[f64; 3], q: &[f64; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-6);
        let bounds = |ps: &mut dyn Iterator<Item = [f64; 3]>| {
            ps.fold(([f64::MAX; 3], [f64::MIN; 3]), |(lo, hi), p| {
                (
                    [0, 1, 2].map(|k| lo[k].min(p[k])),
                    [0, 1, 2].map(|k| hi[k].max(p[k])),
                )
            })
        };
        let all = |d: &exact::Display| {
            bounds(&mut d.faces.iter().flat_map(|f| f.vertices.iter().copied()))
        };
        let (b0, b1) = (all(&shown), all(&fresh));
        assert!(
            close(&b0.0, &b1.0) && close(&b0.1, &b1.1),
            "{b0:?} vs {b1:?}"
        );
        assert_eq!(shown.faces.len(), fresh.faces.len());
        assert_eq!(shown.edge_ids, fresh.edge_ids);
        assert_eq!(shown.vertices.len(), fresh.vertices.len());
        for (p, q) in shown.vertices.iter().zip(&fresh.vertices) {
            assert!(close(p, q), "vertex {p:?} vs {q:?}");
        }
        let facts = a.scene.exact.facts(&o.id, s).expect("facts").clone();
        let want = exact::solid_facts(s);
        let (Some(fb), Some(wb)) = (facts.bounds, want.bounds) else {
            panic!("bounds")
        };
        assert!(
            close(&fb.0, &wb.0) && close(&fb.1, &wb.1),
            "{fb:?} vs {wb:?}"
        );
        assert_eq!(facts.topology, want.topology);
        assert_eq!(facts.curves.len(), want.curves.len());
        for (c, w) in facts.curves.iter().zip(&want.curves) {
            assert_eq!(c.cvs.len(), w.cvs.len());
            assert!(c.cvs.iter().zip(&w.cvs).all(|(x, y)| (x - y).abs() < 1e-6));
        }
    }
    assert_eq!(solids, 3);
}

/// The worker's move is the synchronous move, bit for bit, as ONE Undo step.
#[test]
fn a_live_gumball_move_is_the_synchronous_move() {
    let sync = gumball_moved(false);
    let worker = gumball_moved(true);
    assert_eq!(sync.0.len(), 3);
    assert_ne!(sync.0[2].1, live_master(), "fixture: the master moved");
    assert_eq!(sync, worker);
}

fn live_master() -> Option<Vec<u8>> {
    let a = live();
    let d = &a.history.authority.as_ref().unwrap().doc;
    let id = a.scene.doc.objects[2].id;
    d.object(hd::Id(id))
        .unwrap()
        .master
        .as_ref()
        .map(|m| m.bintools.to_vec())
}

/// Esc while the worker moves: nothing changes, the preview goes.
#[test]
fn esc_cancels_a_live_gumball_move() {
    let mut a = live();
    select_all(&mut a);
    let before: Vec<Geometry> = a
        .scene
        .doc
        .objects
        .iter()
        .map(|o| o.geometry.clone())
        .collect();
    let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
    let end = gumball_drag(&mut a);
    a.release(end.0, end.1);
    assert!(a.exact_job_running());
    typed(&mut a, "\u{1b}");
    assert!(!a.exact_job_running());
    assert!(a.scene.drag_hidden.is_empty());
    settle(&mut a);
    let after: Vec<Geometry> = a
        .scene
        .doc
        .objects
        .iter()
        .map(|o| o.geometry.clone())
        .collect();
    assert_eq!(before, after);
    assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), undo);
    assert!(
        a.hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.to_string().contains("Gumball move cancelled")),
        "{:?}",
        a.hud.cmd.transcript()
    );
}

/// A live document for timing: `NW_KK_FILE` (the Library asset, placed twice) or 200
/// exact solids and curves (`NW_PERF_FIXTURE=200`).
fn timing_fixture() -> App {
    let mut a = app();
    match std::env::var("NW_PERF_FIXTURE").as_deref() {
        Ok("200") => {
            for k in 0..200 {
                let (x, y) = ((k % 20) as f64 * 3.0 - 30.0, (k / 20) as f64 * 3.0 - 15.0);
                match k % 4 {
                    0 => typed(
                        &mut a,
                        &format!("Box\n{x},{y},0\n{},{},0\n1\n", x + 1.0, y + 1.0),
                    ),
                    1 => typed(&mut a, &format!("Cylinder\n{x},{y},0\n0.8\n2\n")),
                    2 => typed(&mut a, &format!("Sphere\n{x},{y},1\n0.9\n")),
                    _ => typed(&mut a, &format!("Circle\n{x},{y},0\n0.7\n")),
                }
            }
            assert_eq!(a.scene.doc.objects.len(), 200);
        }
        _ => {
            let file =
                std::path::PathBuf::from(std::env::var_os("NW_KK_FILE").expect("NW_KK_FILE"));
            a.hud.chrome_state.library.assets = vec![narwhal_host_chrome::LibraryAsset {
                id: "part".into(),
                name: "part".into(),
                category_id: "uncategorized".into(),
                source_file: file.display().to_string(),
                thumbnail: String::new(),
                image: None,
            }];
            let plane = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            a.library_place("part", Some(([0.0; 3], plane)));
            a.library_place("part", Some(([30.0, 0.0, 0.0], plane)));
        }
    }
    a.scene.tessellate_in_background().unwrap();
    a.background_exact = true;
    typed(&mut a, "ZoomExtents\n");
    a.scene.rebuild();
    settle(&mut a);
    a.scene.selected.clear();
    a.sync();
    a
}

/// `NW_KK_FILE=<asset> cargo test --release --features exact interaction_frame_times -- --ignored --nocapture`
/// (or `NW_PERF_FIXTURE=200`): UI-thread milliseconds per input event of each gesture.
#[test]
#[ignore]
fn interaction_frame_times() {
    let mut a = timing_fixture();
    let time = |name: &str, steps: f64, a: &mut App, g: &dyn Fn(&mut App)| {
        let c = counters();
        let t = std::time::Instant::now();
        g(a);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let d = counters();
        eprintln!(
            "{name:>16}: {:8.3} ms/event  kernel {:?}",
            ms / steps,
            [0, 1, 2, 3].map(|k| d[k] - c[k])
        );
        settle(a);
    };
    time("orbit", 10.0, &mut a, &orbit);
    time("pan", 10.0, &mut a, &pan);
    time("zoom", 12.0, &mut a, &zoom);
    time("hover", 26.0, &mut a, &hover);
    time("select all", 1.0, &mut a, &|a: &mut App| {
        typed(a, "SelAll\n");
        a.sync();
    });
    time("orbit selected", 10.0, &mut a, &orbit);
    time("hover selected", 26.0, &mut a, &hover);
    let end = std::cell::Cell::new((0.0, 0.0));
    time("gumball drag", 11.0, &mut a, &|a: &mut App| {
        end.set(gumball_drag(a))
    });
    time("gumball release", 1.0, &mut a, &|a: &mut App| {
        let (x, y) = end.get();
        a.release(x, y);
        a.sync();
        // The main loop's commit turn (the worker's time is not the UI's).
        let t = std::time::Instant::now();
        while a.exact_job_running() && t.elapsed().as_secs() < 120 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            let t = std::time::Instant::now();
            a.exact_jobs_poll();
            if !a.exact_job_running() {
                let ms = t.elapsed().as_secs_f64() * 1e3;
                eprintln!("{:>16}: {ms:8.3} ms (UI commit turn)", "move commit");
            }
        }
    });
    time("after move", 10.0, &mut a, &orbit);
}

/// A live Gumball Scale or Rotate drag of exact solids: after its worker commit, while
/// the moved solids' displays are still on the display worker, the Gumball stays where
/// the drag's transform carried it (it neither vanishes nor hops) and is the same frame
/// once they arrive.
#[test]
fn a_live_gumball_scale_or_rotate_keeps_the_gumball_while_displays_compute() {
    for kind in [
        narwhal_host_gumball::KIND_SCALE,
        narwhal_host_gumball::KIND_ROTATE,
    ] {
        let mut a = live();
        select_all(&mut a);
        let before = a.gumball_frame().expect("a gumball").0;
        let w = a.gumball_widget(a.scene.active).expect("gumball");
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == kind && h.axis == 2)
            .or_else(|| w.handles.iter().find(|h| h.kind == kind))
            .expect("handle");
        let line = &h.hot[0];
        let (x, y) = snap::project(a.scene.camera(), line[line.len() / 2]).unwrap();
        a.press_with(x, y, false, false);
        for k in 1..=10 {
            a.cursor(x + 6.0 * k as f64, y + 3.0 * k as f64);
            a.sync();
        }
        a.release(x + 60.0, y + 30.0);
        assert!(a.exact_job_running(), "the transform runs on its worker");
        super::boolean_bg_tests::wait(&mut a);
        let unknown = a.scene.selected.iter().any(|&k| {
            let o = &a.scene.doc.objects[k as usize];
            matches!(&o.geometry, Geometry::Solid(s) if a.scene.exact.facts(&o.id, s).is_none())
        });
        assert!(unknown, "kind {kind}: the displays are still computing");
        let during = a.gumball_frame().expect("the Gumball stays visible").0;
        settle(&mut a);
        let after = a.gumball_frame().expect("a gumball").0;
        let close = |p: P3, q: P3| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-6);
        if kind == narwhal_host_gumball::KIND_SCALE {
            assert!(
                close(during, after),
                "kind {kind}: {during:?} hopped to {after:?}"
            );
        } else {
            // A turn about the Gumball origin keeps the origin where it was.
            assert!(
                close(during, before),
                "kind {kind}: {during:?} vs {before:?}"
            );
        }
    }
}
