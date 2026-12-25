// SPDX-License-Identifier: GPL-3.0-or-later
//! Selecting exact solids measures nothing in OCCT on the UI thread (MEASURED kk: SelAll
//! of two copies froze the window ~1.0 s -- an OCCT transform + tight bounds per solid,
//! per view, per `sync` for the gumball box, and a topology inspection per solid for
//! Properties). Both come from the facts the display path keeps per exact source, and
//! give exactly what the measuring path gave.
use super::*;
use crate::{document::Document, document::Geometry, exact, exact::P3, geom, render::Mode, Scene};
use narwhal_host_document as hd;

fn app() -> App {
    let mut a = App::new(
        Scene::new(Document::default(), 10.0, 10.0),
        Mode::Shaded,
        800,
    );
    a.width = 1280;
    a.resize(1280, 800);
    a
}

/// A recipe sphere, a recipe cylinder and an OCCT master with no recipe (the cylinder's
/// exact shape, moved: kk's kind), displayed, nothing selected.
fn solids(background: bool) -> App {
    let mut a = app();
    if background {
        a.scene.tessellate_in_background().unwrap();
    }
    super::tests::typed(&mut a, "Sphere\n-5,2,1\n3\n");
    super::tests::typed(&mut a, "Cylinder\n7,-3,1\n4\n5\n");
    let Some(Geometry::Solid(exact::Source::Recipe(json))) =
        a.scene.doc.objects.last().map(|o| o.geometry.clone())
    else {
        panic!("{:?}", a.hud.cmd.transcript())
    };
    let moved = exact::translate(
        &exact::Source::Master(exact::replay(&json).unwrap()),
        [3.0, 20.0, -2.0],
    )
    .unwrap();
    a.history
        .add(&mut a.scene.doc, Geometry::Solid(moved))
        .unwrap();
    a.scene.rebuild();
    a.scene.wait_exact();
    a.scene.selected.clear();
    a.sync();
    let solids = a
        .scene
        .doc
        .objects
        .iter()
        .filter(|o| matches!(o.geometry, Geometry::Solid(_)));
    assert_eq!(solids.count(), 3);
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let bare = doc.object_ids().iter().filter(|&&id| {
        let o = doc.object(id).unwrap();
        o.master.is_some() && o.geometry.recipe().is_none()
    });
    assert_eq!(bare.count(), 1, "one OCCT master without a recipe");
    a
}

fn select_all_and_move(a: &mut App) {
    super::tests::typed(a, "SelAll\n");
    assert_eq!(a.scene.selected.len(), 3);
    // `sync` runs on every pointer motion.
    for k in 0..4 {
        a.cursor = Some((300.0 + 20.0 * k as f64, 300.0));
        a.sync();
    }
}

/// The gumball box exactly as it was measured before: each solid transformed into the
/// frame in OCCT and its tight bounds taken.
fn measured_centre(a: &App, axes: Option<[P3; 3]>) -> Option<P3> {
    let boxes: Vec<(P3, P3)> = a
        .scene
        .selected
        .iter()
        .filter_map(|&k| a.scene.doc.objects.get(k as usize))
        .filter_map(|o| match axes {
            None => geom::bounds(&o.geometry),
            Some(ax) => {
                let mut m = [0.0; 16];
                for r in 0..3 {
                    m[r * 4..r * 4 + 3].copy_from_slice(&ax[r]);
                }
                m[15] = 1.0;
                let mut g = o.geometry.clone();
                geom::transform(&mut g, &m)
                    .ok()
                    .and_then(|()| geom::bounds(&g))
            }
        })
        .collect();
    let (lo, hi) = boxes.into_iter().reduce(|(a, b), (c, d)| {
        (
            [0, 1, 2].map(|i| a[i].min(c[i])),
            [0, 1, 2].map(|i| b[i].max(d[i])),
        )
    })?;
    let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
    Some(axes.map_or(c, |ax| {
        [0, 1, 2].map(|k| ax[0][k] * c[0] + ax[1][k] * c[1] + ax[2][k] * c[2])
    }))
}

const FRAMES: [[P3; 3]; 4] = [
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], // Top / World
    [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], // Front
    [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]], // Right
    [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]], // Back
];

fn check(background: bool) -> Vec<narwhal_host_chrome::SelectedObject> {
    let mut a = solids(background);
    let (exact0, doc0) = (
        exact::measures_on_this_thread(),
        hd::measures_on_this_thread(),
    );
    let tess0 = exact::tessellations_on_this_thread();
    select_all_and_move(&mut a);
    assert!(
        a.gumball_widget(0).is_some(),
        "the gumball shows for the selection"
    );
    assert_eq!(
        exact::measures_on_this_thread(),
        exact0,
        "selecting measured an exact solid in OCCT on the UI thread"
    );
    assert_eq!(
        hd::measures_on_this_thread(),
        doc0,
        "a document measure on selection"
    );
    assert_eq!(
        exact::tessellations_on_this_thread(),
        tess0,
        "a tessellation on selection"
    );
    let rows = a.hud.chrome_state.selection.clone();
    assert_eq!(rows.len(), 3);
    for r in &rows {
        assert!(
            r.geometry.iter().any(|(k, _)| k == "Faces"),
            "Properties rows measured: {:?}",
            r.geometry
        );
    }
    // The same box, bit for bit, as transforming and measuring each solid in OCCT.
    for axes in [None].into_iter().chain(FRAMES.map(Some)) {
        let kept = a.selection_centre_in(axes).unwrap();
        let measured = measured_centre(&a, axes).unwrap();
        assert_eq!(
            kept.map(f64::to_bits),
            measured.map(f64::to_bits),
            "{axes:?}: {kept:?} vs {measured:?}"
        );
    }
    rows
}

#[test]
fn selecting_exact_solids_measures_nothing_on_the_ui_thread() {
    check(false);
}

/// A live session: the display worker made the facts; the rows are the synchronous ones.
#[test]
fn background_facts_give_the_synchronous_rows() {
    let sync = check(false);
    let worker = check(true);
    assert_eq!(sync, worker);
}

/// Before the worker has measured a selected master, Properties waits instead of
/// measuring on the UI thread.
#[test]
fn a_pending_master_waits_for_the_worker() {
    let mut a = app();
    a.scene.tessellate_in_background().unwrap();
    super::tests::typed(&mut a, "Cylinder\n7,-3,1\n4\n5\n");
    let before = exact::measures_on_this_thread();
    super::tests::typed(&mut a, "SelAll\n");
    assert_eq!(exact::measures_on_this_thread(), before);
    assert!(
        a.gumball_widget(0).is_none(),
        "the gumball waits for the worker's box"
    );
    let rows = &a.hud.chrome_state.selection[0].geometry;
    assert_eq!(
        rows,
        &vec![("Details".to_string(), "measuring...".to_string())]
    );
    a.scene.wait_exact();
    a.exact_arrived();
    assert_eq!(exact::measures_on_this_thread(), before);
    assert!(a.gumball_widget(0).is_some());
    let rows = &a.hud.chrome_state.selection[0].geometry;
    assert!(rows.iter().any(|(k, _)| k == "Faces"), "{rows:?}");
}
