// SPDX-License-Identifier: GPL-3.0-or-later
//! A live session's heavy exact effects -- FilletEdge/ChamferEdge, Shell, OffsetSrf, Cap,
//! ExtrudeSrf, Extrude, ExtrudeCrv and the Gumball extrude -- run on a worker: the UI
//! thread replays, measures and tessellates nothing for them, keeps its input for after
//! them, Esc discards them, and the commit is ONE Undo step holding exactly the
//! synchronous path's result. A turned Gumball frame's box is measured on a worker too.
use super::boolean_bg_tests::{counters, doc, wait};
use super::tests::{app, solid, typed};
use super::*;
use crate::exact;
use narwhal_command_core::{
    engine::{BevelEffect, CommandId},
    extrude as ex, surface_cmds as sc,
};

/// What starts the effect.
enum Go {
    Effect(Effect),
    Gumball(P3),
}

/// Makes the operands (`k` keeps each test's sizes distinct: the exact caches are
/// process-wide) and says what to run.
type Setup = fn(&mut App, f64) -> Go;

/// Each object's exact master, recipe and summary (none for a curve), in document order.
type Exact = Vec<(
    Option<Vec<u8>>,
    Option<String>,
    Option<serde_json::Map<String, serde_json::Value>>,
)>;
fn exact_state(a: &App) -> Exact {
    let d = doc(a);
    d.object_ids()
        .iter()
        .map(|&id| {
            let o = d.object(id).unwrap();
            let m = o.master.as_ref();
            (
                m.map(|m| m.bintools.to_vec()),
                o.geometry.recipe().map(str::to_string),
                m.map(|m| (*m.summary).clone()),
            )
        })
        .collect()
}

/// Starts it (the synchronous path's caller rebuilds the scene after a command's
/// effect, as the event loop does).
fn start(a: &mut App, go: Go) {
    match go {
        Go::Effect(e) => {
            let c = a.log(Step {
                messages: Vec::new(),
                effect: Some(e),
            });
            if c.geometry && !a.exact_job_running() {
                a.scene.rebuild();
            }
        }
        Go::Gumball(v) => {
            a.gumball_extrude(v, false);
        }
    }
}

fn surface(command: CommandId, names: Vec<String>, distance: f64, flags: u32) -> Effect {
    Effect::Surface(Box::new(sc::SurfaceRequest {
        command,
        names,
        sections: vec![],
        point: None,
        distance,
        draft_deg: 0.0,
        corners: String::new(),
        flags,
        faces: vec![],
        picks: vec![],
        boundary: None,
        cplane_z: [0.0, 0.0, 1.0],
        patch: None,
    }))
}

fn bevel(chamfer: bool, name: String, radii: &[(u64, f64, f64)]) -> Effect {
    Effect::Bevel {
        chamfer,
        bevel: BevelEffect {
            owner_name: name,
            default_size: radii[0].1,
            trim_and_join: false,
            replace_input: true,
            remember_selection: false,
            edges: radii.to_vec(),
        },
    }
}

fn box_of(a: &mut App, k: f64) -> String {
    solid(
        a,
        &format!(
            r#"{{"kind":"box","dx":{},"dy":{},"dz":4}}"#,
            10.0 + k,
            8.0 + k
        ),
    )
}

/// A planar square with a round hole (a prism when extruded).
fn holed(k: f64) -> String {
    let s = 10.0 + k;
    format!(
        r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[[0,0,0],[{s},0,0],[{s},{s},0],[0,{s},0],[0,0,0]]}}],[{{"ctype":"circle","radius":2,"center":[5,5,0],"normal":[0,0,1]}}]]}}"#
    )
}

fn fillet(a: &mut App, k: f64) -> Go {
    let b = box_of(a, k);
    Go::Effect(bevel(false, b, &[(1, 1.0, 1.0), (2, 1.0, 1.0)]))
}
fn fillet_law(a: &mut App, k: f64) -> Go {
    let b = box_of(a, k);
    Go::Effect(bevel(false, b, &[(1, 1.0, 0.5), (2, 0.75, 0.75)]))
}
fn chamfer(a: &mut App, k: f64) -> Go {
    let b = box_of(a, k);
    Go::Effect(bevel(true, b, &[(1, 0.5, 0.5)]))
}
fn shell(a: &mut App, k: f64) -> Go {
    let b = box_of(a, k);
    let Go::Effect(Effect::Surface(mut r)) = Go::Effect(surface(CommandId::Shell, vec![b], 1.0, 0))
    else {
        unreachable!()
    };
    r.picks = vec![[5.0, 4.0, 4.0]];
    Go::Effect(Effect::Surface(r))
}
fn offset_solid(a: &mut App, k: f64) -> Go {
    let b = box_of(a, k);
    Go::Effect(surface(
        CommandId::OffsetSrf,
        vec![b],
        1.0,
        sc::SURFACE_SOLID,
    ))
}
fn offset_through(a: &mut App, k: f64) -> Go {
    let f = solid(a, &holed(k));
    let Effect::Surface(mut r) = surface(
        CommandId::OffsetSrf,
        vec![f],
        1.0,
        sc::SURFACE_THROUGH_POINT,
    ) else {
        unreachable!()
    };
    r.point = Some([1.0, 1.0, 2.5]);
    Go::Effect(Effect::Surface(r))
}
fn extrude_srf(a: &mut App, k: f64) -> Go {
    let f = solid(a, &holed(k));
    Go::Effect(surface(
        CommandId::ExtrudeSrf,
        vec![f],
        3.0,
        sc::SURFACE_SOLID,
    ))
}
fn slab(a: &mut App, k: f64) -> Go {
    // #1218: a slab of width 1 + k beside a 10-unit line, 3 high.
    a.history
        .add(
            &mut a.scene.doc,
            Geometry::Curve(crate::document::NurbsCurve {
                order: 2,
                knots: vec![0.0, 1.0],
                cvs: vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
                rational: false,
            }),
        )
        .unwrap();
    a.sync();
    let c = a.scene.doc.objects.last().unwrap().id_string();
    let Go::Effect(Effect::Surface(mut r)) = Go::Effect(surface(CommandId::Slab, vec![c], 3.0, 0))
    else {
        unreachable!()
    };
    r.draft_deg = 1.0 + k;
    r.point = Some([5.0, 1.0, 0.0]);
    Go::Effect(Effect::Surface(r))
}
fn blend_srf(a: &mut App, k: f64) -> Go {
    // #1413: a Tangency blend between two strips 4 + k apart.
    use super::srf_blend::app_tests::{edge_near, strip};
    let s0 = solid(a, &strip(-5.0, 0.0, 0.0));
    let s1 = solid(a, &strip(4.0 + k, 9.0, 2.0));
    let e0 = edge_near(a, &s0, [5.0, 0.0, 0.0]);
    let e1 = edge_near(a, &s1, [5.0, 4.0 + k, 2.0]);
    let Effect::Surface(mut r) = surface(CommandId::BlendSrf, vec![s0, s1], 1.0, 0) else {
        unreachable!()
    };
    r.draft_deg = 1.0;
    r.faces = vec![e0, e1];
    r.corners = "Tangency Curvature".into();
    Go::Effect(Effect::Surface(r))
}
fn match_srf(a: &mut App, k: f64) -> Go {
    // #1414: a straight strip matched (Tangency) to another one 1 + k away.
    use super::srf_blend::app_tests::{edge_near, strip};
    let t = solid(a, &strip(-5.0, 0.0, 0.0));
    let s = solid(a, &strip(1.0 + k, 6.0, 1.0));
    let es = edge_near(a, &s, [5.0, 1.0 + k, 1.0]);
    let et = edge_near(a, &t, [5.0, 0.0, 0.0]);
    let Effect::Surface(mut r) = surface(CommandId::MatchSrf, vec![s, t], 0.0, 0) else {
        unreachable!()
    };
    r.faces = vec![es, et];
    r.corners = "Tangency None".into();
    Go::Effect(Effect::Surface(r))
}
fn cap(a: &mut App, k: f64) -> Go {
    // An open tube (ExtrudeSrf of a disc without Solid): Cap closes both ends.
    let open = format!(
        r#"{{"kind":"extrusion","profile":{{"ctype":"circle","radius":{},"center":[0,0,0],"normal":[0,0,1]}},"dir":[0,0,3],"both":false,"solid":false}}"#,
        2.0 + k
    );
    let t = solid(a, &open);
    Go::Effect(surface(CommandId::Cap, vec![t], 0.0, 0))
}
fn extrude(a: &mut App, k: f64) -> Go {
    let f = solid(a, &holed(k));
    Go::Effect(Effect::Extrude(ex::ExtrudeCommandRequest {
        names: vec![f],
        direction: [0.0, 0.0, 1.0],
        distance: 4.0,
        taper_deg: 0.0,
        flags: ex::EXTRUDE_CMD_SOLID,
    }))
}
fn extrude_crv(a: &mut App, k: f64) -> Go {
    typed(a, &format!("Circle\n0,0,0\n{}\n", 2.0 + k));
    let c = a.scene.doc.objects.last().unwrap().id_string();
    Go::Effect(Effect::ExtrudeCrv(ex::ExtrudeRequest {
        names: vec![c],
        distance: 5.0,
        flags: ex::EXTRUDE_SOLID,
        direction: [0.0, 0.0, 1.0],
    }))
}
fn gumball(a: &mut App, k: f64) -> Go {
    solid(a, &holed(k));
    a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
    Go::Gumball([0.0, 0.0, 2.0 + k])
}

fn boolean_split(a: &mut App, k: f64) -> Go {
    let b = box_of(a, k);
    let c = solid(
        a,
        r#"{"kind":"cylinder","radius":2,"height":10,"xform":[1,0,0,5,0,1,0,4,0,0,1,-3,0,0,0,1]}"#,
    );
    let Effect::Surface(mut r) = surface(
        CommandId::BooleanSplit,
        vec![b],
        0.0,
        sc::SURFACE_DELETE_INPUT,
    ) else {
        unreachable!()
    };
    r.sections = vec![c];
    Go::Effect(Effect::Surface(r))
}

fn wire_cut(a: &mut App, k: f64) -> Go {
    // #1382: a line across the box, so the pieces are separated masters.
    let b = box_of(a, k);
    typed(a, "Line\n2,-20,0\n2,20,0\n");
    let c = a.scene.doc.objects.last().unwrap().id_string();
    let Effect::Surface(mut r) = surface(
        CommandId::WireCut,
        vec![b],
        0.0,
        sc::SURFACE_DELETE_INPUT | sc::SURFACE_CUT_THROUGH | sc::SURFACE_KEEP_ALL,
    ) else {
        unreachable!()
    };
    r.sections = vec![c];
    Go::Effect(Effect::Surface(r))
}

fn create_solid(a: &mut App, k: f64) -> Go {
    let s = 4.0 + k;
    let mut names = Vec::new();
    for axis in 0..3 {
        for at in [0.0, s] {
            let p = |u: f64, v: f64| {
                let mut p = [0.0; 3];
                p[axis] = at;
                p[(axis + 1) % 3] = u;
                p[(axis + 2) % 3] = v;
                format!("[{},{},{}]", p[0], p[1], p[2])
            };
            let (lo, hi) = (-1.0, s + 1.0);
            names.push(solid(
                a,
                &format!(
                    r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[{},{},{},{},{}]}}]]}}"#,
                    p(lo, lo),
                    p(hi, lo),
                    p(hi, hi),
                    p(lo, hi),
                    p(lo, lo)
                ),
            ));
        }
    }
    Go::Effect(surface(
        CommandId::CreateSolid,
        names,
        0.0,
        sc::SURFACE_DELETE_INPUT,
    ))
}

fn pull(a: &mut App, k: f64) -> Go {
    let s = solid(a, r#"{"kind":"sphere","radius":5}"#);
    let mut names = Vec::new();
    for p in [[k, 1.0, 9.0], [-7.0, k, 2.0]] {
        names.push(a.history.add(&mut a.scene.doc, Geometry::Point(p)).unwrap());
    }
    a.scene.rebuild();
    let Effect::Surface(mut r) = surface(CommandId::Pull, names, 0.0, 0) else {
        unreachable!()
    };
    r.sections = vec![s];
    Go::Effect(Effect::Surface(r))
}

fn closest_pt(a: &mut App, k: f64) -> Go {
    let s = solid(a, r#"{"kind":"sphere","radius":5}"#);
    let Effect::Surface(mut r) = surface(CommandId::ClosestPt, vec![s], 0.0, 0) else {
        unreachable!()
    };
    r.point = Some([k, 1.0, 9.0]);
    Go::Effect(Effect::Surface(r))
}

fn ready(background: bool, setup: Setup, k: f64) -> (App, Option<Go>) {
    let mut a = app();
    a.background_exact = background;
    let go = setup(&mut a, k);
    (a, Some(go))
}

/// The worker FIRST (nothing the synchronous path caches can help it), then the
/// synchronous path on identical operands: the same exact document, transcript,
/// display and selection, ONE Undo step, and no OCCT on the UI thread.
fn same_as_synchronous(setup: Setup, k: f64) {
    let (mut a, go) = ready(true, setup, k);
    let objects = a.scene.doc.objects.clone();
    let undos = doc(&a).undo_count();
    let before = counters();
    start(&mut a, go.unwrap());
    assert!(a.exact_job_running(), "{:?}", a.hud.cmd.transcript());
    assert_eq!(a.scene.doc.objects, objects, "nothing changed yet");
    assert_eq!(doc(&a).undo_count(), undos);
    wait(&mut a);
    assert_eq!(
        counters(),
        before,
        "[booleans, exact measures, tessellations, document measures] on the UI thread"
    );
    let (mut sync, go) = ready(false, setup, k);
    start(&mut sync, go.unwrap());
    assert!(!sync.exact_job_running());
    assert!(
        !a.scene.doc.objects.is_empty() && doc(&a).undo_count() == undos + 1,
        "ONE Undo step: {:?}",
        a.hud.cmd.transcript()
    );
    assert_eq!(
        doc(&sync).undo_count(),
        undos + 1,
        "{:?}",
        sync.hud.cmd.transcript()
    );
    assert_eq!(
        exact_state(&a),
        exact_state(&sync),
        "the synchronous exact result"
    );
    let tail = |x: &App| {
        x.hud
            .cmd
            .transcript()
            .iter()
            .filter(|l| !l.contains("computing"))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(tail(&a), tail(&sync), "the transcript");
    assert_eq!(a.scene.selected, sync.scene.selected, "the selection");
    for (o, s) in a.scene.doc.objects.iter().zip(&sync.scene.doc.objects) {
        assert_eq!(
            a.scene.exact.get(&o.id),
            sync.scene.exact.get(&s.id),
            "display"
        );
    }
    typed(&mut a, "Undo\n");
    assert_eq!(
        a.scene.doc.objects, objects,
        "Undo brings the operands back"
    );
}

#[test]
fn a_live_fillet_runs_on_its_worker() {
    same_as_synchronous(fillet, 0.25);
}
#[test]
fn a_live_variable_fillet_runs_on_its_worker() {
    same_as_synchronous(fillet_law, 0.5);
}
#[test]
fn a_live_chamfer_runs_on_its_worker() {
    same_as_synchronous(chamfer, 0.75);
}
#[test]
fn a_live_shell_runs_on_its_worker() {
    same_as_synchronous(shell, 1.0);
}
#[test]
fn a_live_offsetsrf_runs_on_its_worker() {
    same_as_synchronous(offset_solid, 1.25);
}
#[test]
fn a_live_offsetsrf_through_point_runs_on_its_worker() {
    same_as_synchronous(offset_through, 1.5);
}
#[test]
fn a_live_extrudesrf_runs_on_its_worker() {
    same_as_synchronous(extrude_srf, 1.75);
}
#[test]
fn a_live_slab_runs_on_its_worker() {
    same_as_synchronous(slab, 1.0);
}
#[test]
fn a_live_blendsrf_runs_on_its_worker() {
    same_as_synchronous(blend_srf, 0.5);
}
#[test]
fn a_live_matchsrf_runs_on_its_worker() {
    same_as_synchronous(match_srf, 0.5);
}
#[test]
fn a_live_cap_runs_on_its_worker() {
    same_as_synchronous(cap, 2.0);
}
#[test]
fn a_live_extrude_runs_on_its_worker() {
    same_as_synchronous(extrude, 2.25);
}
#[test]
fn a_live_extrudecrv_runs_on_its_worker() {
    same_as_synchronous(extrude_crv, 2.5);
}
#[test]
fn a_live_boolean_split_runs_on_its_worker() {
    same_as_synchronous(boolean_split, 3.0);
}
#[test]
fn a_live_wire_cut_runs_on_its_worker() {
    same_as_synchronous(wire_cut, 3.5);
}
#[test]
fn a_live_create_solid_runs_on_its_worker() {
    same_as_synchronous(create_solid, 3.25);
}
#[test]
fn a_live_pull_runs_on_its_worker() {
    same_as_synchronous(pull, 1.5);
}
#[test]
fn a_live_closest_pt_runs_on_its_worker() {
    same_as_synchronous(closest_pt, 1.5);
}
#[test]
fn a_live_gumball_extrude_runs_on_its_worker() {
    same_as_synchronous(gumball, 2.75);
}

/// Esc while it computes: nothing changes, and it says so.
fn esc_cancels(setup: Setup, k: f64, said: &str) {
    let (mut a, go) = ready(true, setup, k);
    let objects = a.scene.doc.objects.clone();
    let undos = doc(&a).undo_count();
    start(&mut a, go.unwrap());
    assert!(a.exact_job_running());
    a.key(Key::Esc, 0, "");
    assert!(!a.exact_job_running());
    std::thread::sleep(std::time::Duration::from_millis(300));
    a.exact_jobs_poll();
    assert_eq!(a.scene.doc.objects, objects, "nothing changed");
    assert_eq!(doc(&a).undo_count(), undos);
    assert!(
        a.hud.cmd.transcript().iter().any(|l| l.ends_with(said)),
        "{:?}",
        a.hud.cmd.transcript()
    );
}

#[test]
fn esc_cancels_a_running_fillet() {
    esc_cancels(fillet, 3.0, "cancelled: nothing changed");
}
#[test]
fn esc_cancels_a_running_gumball_extrude() {
    esc_cancels(gumball, 3.25, "Gumball extrude cancelled: nothing changed");
}

/// Keys typed meanwhile are held and run after the commit: a held Undo undoes it.
#[test]
fn input_meanwhile_waits_for_the_result() {
    for (setup, k) in [(shell as Setup, 3.5), (gumball as Setup, 3.75)] {
        let (mut a, go) = ready(true, setup, k);
        let objects = a.scene.doc.objects.clone();
        start(&mut a, go.unwrap());
        assert!(a.exact_job_running());
        let cam = *a.scene.camera();
        let selected = a.scene.selected.clone();
        a.click(cam.x0 + 5.0, cam.y0 + 5.0);
        assert_eq!(a.scene.selected, selected, "no pick meanwhile");
        typed(&mut a, "Undo\n");
        assert!(a.exact_job_running(), "the Undo is held");
        wait(&mut a);
        assert_eq!(
            a.scene.doc.objects, objects,
            "the held Undo ran after the commit"
        );
    }
}

/// A turned Gumball frame: in a live session the solids' box in it is measured on a
/// worker (no OCCT here), bit-equal to measuring here, and while a changed solid is
/// re-measured the last centre stays.
#[test]
fn a_turned_frame_box_is_measured_on_a_worker() {
    let mut a = app();
    a.scene.tessellate_in_background().unwrap();
    typed(&mut a, "Sphere\n-5,2,1\n3\n");
    typed(&mut a, "Cylinder\n7,-3,1\n4\n5\n");
    a.scene.wait_exact();
    typed(&mut a, "SelAll\n");
    let (c, s) = (0.6f64.cos(), 0.6f64.sin());
    let ax: [P3; 3] = [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]];
    let measured = |a: &App| {
        let boxes: Vec<(P3, P3)> = a
            .scene
            .selected
            .iter()
            .map(|&k| {
                frame_boxes::measure_in_frame(&a.scene.doc.objects[k as usize].geometry, &ax)
                    .unwrap()
            })
            .collect();
        let (lo, hi) = boxes
            .into_iter()
            .reduce(|(a, b), (c, d)| {
                (
                    [0, 1, 2].map(|i| a[i].min(c[i])),
                    [0, 1, 2].map(|i| b[i].max(d[i])),
                )
            })
            .unwrap();
        let m = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        [0, 1, 2].map(|k| ax[0][k] * m[0] + ax[1][k] * m[1] + ax[2][k] * m[2])
    };
    let settle = |a: &mut App| {
        let t = std::time::Instant::now();
        while a.frame_boxes_busy() {
            assert!(t.elapsed().as_secs() < 60);
            std::thread::sleep(std::time::Duration::from_millis(5));
            a.frame_boxes_poll();
        }
    };
    let before = exact::measures_on_this_thread();
    assert_eq!(
        a.selection_centre_in(Some(ax)),
        None,
        "not measured yet: no gumball"
    );
    assert_eq!(
        exact::measures_on_this_thread(),
        before,
        "OCCT on the UI thread"
    );
    settle(&mut a);
    let first = a.selection_centre_in(Some(ax)).expect("measured");
    assert_eq!(
        exact::measures_on_this_thread(),
        before,
        "OCCT on the UI thread"
    );
    let want = measured(&a);
    assert_eq!(
        first.map(f64::to_bits),
        want.map(f64::to_bits),
        "{first:?} vs {want:?}"
    );
    // A solid changes: its box is re-measured; meanwhile the last centre stays.
    let n = a.scene.doc.objects[1].id_string();
    typed(&mut a, &format!("Move\n{n}\n\n0,0,0\n0,9,0\n"));
    typed(&mut a, "SelAll\n");
    let before = exact::measures_on_this_thread();
    assert_eq!(
        a.selection_centre_in(Some(ax)),
        Some(first),
        "the last centre stays"
    );
    assert_eq!(exact::measures_on_this_thread(), before);
    settle(&mut a);
    let moved = a.selection_centre_in(Some(ax)).unwrap();
    let want = measured(&a);
    assert_eq!(moved.map(f64::to_bits), want.map(f64::to_bits));
    assert_ne!(moved, first);
}

/// MEASURE (ignored): UI-thread cost of each heavy exact effect on a kk-sized solid
/// (a 100x100x20 plate minus 36 cylinders: ~150 edges), synchronous path.
#[cfg(feature = "exact")]
#[test]
#[ignore]
fn measure_heavy_exact_effects() {
    use narwhal_command_core::{
        engine::{BevelEffect, CommandId},
        extrude as ex, surface_cmds as sc,
    };
    let mut holes = serde_json::Value::Null;
    let mut loops = vec![
        serde_json::json!([{"ctype":"polyline","points":[[0,0,0],[100,0,0],[100,100,0],[0,100,0],[0,0,0]]}]),
    ];
    for i in 0..6 {
        for j in 0..6 {
            let (x, y) = (10.0 + 16.0 * i as f64, 10.0 + 16.0 * j as f64);
            let c = serde_json::json!({"kind":"cylinder","radius":4,"height":30,
            "xform":[1,0,0,x,0,1,0,y,0,0,1,-5,0,0,0,1]});
            holes = if holes.is_null() {
                c
            } else {
                serde_json::json!({"kind":"boolean","op":"UNION","a":holes,"b":c})
            };
            loops.push(serde_json::json!([{"ctype":"circle","radius":4,"center":[x,y,0],"normal":[0,0,1]}]));
        }
    }
    let plate = serde_json::json!({"kind":"boolean","op":"DIFFERENCE",
        "a":{"kind":"box","dx":100,"dy":100,"dz":20},"b":holes})
    .to_string();
    let face = serde_json::json!({"kind":"planar_face","loops":loops}).to_string();
    let tube = r#"{"kind":"extrusion","profile":{"ctype":"circle","radius":20,"center":[0,0,0],"normal":[0,0,1]},"dir":[0,0,10],"both":false,"solid":false}"#.to_string();
    let srf = |command, names: Vec<String>, distance, flags, picks: Vec<[f64; 3]>| {
        Effect::Surface(Box::new(sc::SurfaceRequest {
            command,
            names,
            sections: vec![],
            point: None,
            distance,
            draft_deg: 0.0,
            corners: String::new(),
            flags,
            faces: vec![],
            picks,
            boundary: None,
            cplane_z: [0.0, 0.0, 1.0],
            patch: None,
        }))
    };
    type Case<'a> = (&'a str, &'a str, Box<dyn Fn(String) -> Effect>);
    let cases: Vec<Case> = vec![
        (
            "FilletEdge r1 (4 edges)",
            &plate,
            Box::new(|n| Effect::Bevel {
                chamfer: false,
                bevel: BevelEffect {
                    owner_name: n,
                    default_size: 1.0,
                    trim_and_join: false,
                    replace_input: true,
                    remember_selection: false,
                    edges: (1..=4).map(|e| (e, 1.0, 1.0)).collect(),
                },
            }),
        ),
        (
            "ChamferEdge 1 (4 edges)",
            &plate,
            Box::new(|n| Effect::Bevel {
                chamfer: true,
                bevel: BevelEffect {
                    owner_name: n,
                    default_size: 1.0,
                    trim_and_join: false,
                    replace_input: true,
                    remember_selection: false,
                    edges: (1..=4).map(|e| (e, 1.0, 1.0)).collect(),
                },
            }),
        ),
        (
            "Shell t1 (top face)",
            &plate,
            Box::new(move |n| srf(CommandId::Shell, vec![n], 1.0, 0, vec![[50.0, 2.0, 20.0]])),
        ),
        (
            "OffsetSrf 1 Solid",
            &plate,
            Box::new(move |n| {
                srf(
                    CommandId::OffsetSrf,
                    vec![n],
                    1.0,
                    sc::SURFACE_SOLID,
                    vec![],
                )
            }),
        ),
        (
            "ExtrudeSrf 10 Solid",
            &face,
            Box::new(move |n| {
                srf(
                    CommandId::ExtrudeSrf,
                    vec![n],
                    10.0,
                    sc::SURFACE_SOLID,
                    vec![],
                )
            }),
        ),
        (
            "Extrude 10 Solid",
            &face,
            Box::new(|n| {
                Effect::Extrude(ex::ExtrudeCommandRequest {
                    names: vec![n],
                    direction: [0.0, 0.0, 1.0],
                    distance: 10.0,
                    taper_deg: 0.0,
                    flags: ex::EXTRUDE_CMD_SOLID,
                })
            }),
        ),
        (
            "Cap (open r20 tube)",
            &tube,
            Box::new(move |n| srf(CommandId::Cap, vec![n], 0.0, 0, vec![])),
        ),
    ];
    for (label, recipe, effect) in cases {
        let mut a = super::tests::app();
        let n = super::tests::solid(&mut a, recipe);
        let t = std::time::Instant::now();
        let r = a.perform(effect(n));
        let p = t.elapsed();
        a.scene.rebuild();
        eprintln!(
            "MEASURE {label}: perform {:.0} ms, +display {:.0} ms -> {:?}",
            p.as_secs_f64() * 1e3,
            t.elapsed().as_secs_f64() * 1e3,
            r.map(|x| x.1)
        );
    }
    // Gumball extrude of the 36-hole face.
    let mut a = super::tests::app();
    super::tests::solid(&mut a, &face);
    a.scene.selected = vec![0];
    let t = std::time::Instant::now();
    a.gumball_extrude([0.0, 0.0, 10.0], false);
    eprintln!(
        "MEASURE Gumball extrude 10: {:.0} ms, {} objects",
        t.elapsed().as_secs_f64() * 1e3,
        a.scene.doc.objects.len()
    );
    // ExtrudeCrv of a circle.
    let mut a = super::tests::app();
    super::tests::typed(&mut a, "Circle\n0,0,0\n20\n");
    let n = a.scene.doc.objects[0].id_string();
    let t = std::time::Instant::now();
    let r = a.perform(Effect::ExtrudeCrv(ex::ExtrudeRequest {
        names: vec![n],
        distance: 10.0,
        flags: ex::EXTRUDE_SOLID,
        direction: [0.0, 0.0, 1.0],
    }));
    a.scene.rebuild();
    eprintln!(
        "MEASURE ExtrudeCrv circle: {:.0} ms {:?}",
        t.elapsed().as_secs_f64() * 1e3,
        r.map(|x| x.1)
    );
}

/// A typed command: it stays running while its result computes, and its result line
/// (OffsetSrf ThroughPoint reports the computed distance) is the synchronous one.
#[test]
fn a_typed_offsetsrf_through_point_stays_running_and_reports_the_same() {
    let run = |background: bool| {
        let mut a = app();
        a.background_exact = background;
        typed(&mut a, "Circle\n0,0,0\n2.125\n");
        let c = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("PlanarSrf\n{c}\n\n"));
        let s = a.scene.doc.objects[1].id_string();
        typed(&mut a, &format!("OffsetSrf\n{s}\nThroughPoint\n0,0,-2.5\n"));
        if background {
            assert!(a.exact_job_running(), "{:?}", a.hud.cmd.transcript());
            assert_eq!(a.runner.active_name(), Some("OffsetSrf"));
            wait(&mut a);
        }
        assert_eq!(a.runner.active_name(), None);
        let lines: Vec<String> = a
            .hud
            .cmd
            .transcript()
            .iter()
            .filter(|l| !l.contains("computing"))
            .cloned()
            .collect();
        (lines, exact_state(&a))
    };
    let live = run(true);
    let sync = run(false);
    assert!(live.0.iter().any(|l| l.contains("2.5")), "{:?}", live.0);
    assert_eq!(live, sync);
}
