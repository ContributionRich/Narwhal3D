//! Background exact-display tessellation ([`crate::Scene::tessellate_in_background`]):
//! an edit's result, an Undo and a view rescale tessellate nothing on the calling (UI)
//! thread, the previous display draws meanwhile, and the prepared display is bit-equal to
//! the synchronous path at the same scale.

use crate::document::{Document, Geometry, Object};
use crate::exact::{self, Source};
use crate::Scene;

fn cylinder() -> Source {
    Source::Recipe(r#"{"kind":"cylinder","radius":400,"height":300}"#.into())
}

fn sphere() -> Source {
    exact::translate(
        &Source::Recipe(r#"{"kind":"sphere","radius":250}"#.into()),
        [300.0, 0.0, 300.0],
    )
    .unwrap()
}

fn doc(solids: &[(u8, Source)]) -> Document {
    Document {
        objects: solids
            .iter()
            .map(|(k, s)| Object {
                id: [*k; 16],
                color: [0; 4],
                geometry: Geometry::Solid(s.clone()),
            })
            .collect(),
        ..Default::default()
    }
}

fn scenes(d: Document) -> (Scene, Scene) {
    let sync = Scene::new(d.clone(), 800.0, 600.0);
    let mut bg = Scene::new(d, 800.0, 600.0);
    bg.tessellate_in_background().unwrap();
    (sync, bg)
}

/// Bit-for-bit the same display: shaded mesh, wires, per-solid exact display and snap edges.
fn same_display(s: &Scene, w: &Scene) {
    let bits =
        |v: &[[f64; 3]]| -> Vec<[u64; 3]> { v.iter().map(|p| p.map(f64::to_bits)).collect() };
    assert!(!s.shaded.triangles.is_empty(), "the solids shade");
    assert_eq!(
        bits(&s.shaded.positions),
        bits(&w.shaded.positions),
        "shaded positions"
    );
    assert_eq!(
        bits(&s.shaded.normals),
        bits(&w.shaded.normals),
        "shaded normals"
    );
    assert_eq!(s.shaded.triangles, w.shaded.triangles);
    assert_eq!(s.shaded.owner, w.shaded.owner);
    assert_eq!(bits(&s.wires.points), bits(&w.wires.points), "wire points");
    assert_eq!(s.wires.offsets, w.wires.offsets);
    assert_eq!(s.wires.owner, w.wires.owner);
    assert_eq!(s.doc.objects.len(), w.doc.objects.len());
    for o in &s.doc.objects {
        assert_eq!(s.exact.get(&o.id), w.exact.get(&o.id), "exact display");
        assert_eq!(s.exact.edges(&o.id), w.exact.edges(&o.id), "snap edges");
    }
}

/// A boolean's result, a gumball move of a solid, and the Undo of both: the rebuild (the
/// UI thread's commit) tessellates nothing; the old display draws until the worker's
/// arrives; the arrived display equals the synchronous one.
#[test]
fn edits_and_undo_tessellate_nothing_on_the_ui_thread() {
    let before = doc(&[(1, cylinder()), (2, sphere())]);
    let (mut sync, mut bg) = scenes(before.clone());
    same_display(&sync, &bg);
    let union = exact::boolean("UNION", &[&cylinder(), &sphere()]).unwrap();
    let moved = exact::translate(&union, [50.0, 0.0, 0.0]).unwrap();
    for edited in [doc(&[(1, union)]), doc(&[(1, moved)]), before] {
        let old = bg.exact.get(&[1; 16]).cloned();
        assert!(old.is_some());
        sync.doc = edited.clone();
        sync.rebuild();
        bg.doc = edited;
        let n = exact::tessellations_on_this_thread();
        bg.rebuild();
        assert_eq!(
            exact::tessellations_on_this_thread(),
            n,
            "the commit tessellated"
        );
        assert!(bg.exact_busy(), "prepared on the worker");
        assert_eq!(
            bg.exact.get(&[1; 16]).cloned(),
            old,
            "the previous display draws meanwhile"
        );
        bg.wait_exact();
        assert!(!bg.exact_busy());
        assert_eq!(
            exact::tessellations_on_this_thread(),
            n,
            "the swap tessellated"
        );
        same_display(&sync, &bg);
        assert!(bg.exact.get(&[1; 16]).is_some());
    }
}

/// Zooming in past the rescale factor re-tessellates every solid on the worker; the old
/// (coarser) meshes draw meanwhile; the result equals the synchronous rescale.
#[test]
fn a_rescale_retessellates_in_the_background() {
    let d = doc(&[(1, cylinder()), (2, sphere())]);
    let (mut sync, mut bg) = scenes(d);
    let coarse: Vec<_> = [1u8, 2].map(|k| bg.exact.get(&[k; 16]).cloned()).to_vec();
    for s in [&mut sync, &mut bg] {
        for v in &mut s.views {
            v.camera.zoom(4.0);
        }
    }
    let t = std::time::Instant::now();
    assert!(sync.refresh_wires(), "the sync scene rescales");
    eprintln!("sync rescale {:?}", t.elapsed());
    let n = exact::tessellations_on_this_thread();
    assert!(bg.refresh_wires());
    assert_eq!(
        exact::tessellations_on_this_thread(),
        n,
        "the rescale tessellated here"
    );
    assert!(bg.exact_busy());
    let now: Vec<_> = [1u8, 2].map(|k| bg.exact.get(&[k; 16]).cloned()).to_vec();
    assert_eq!(now, coarse, "the old meshes draw meanwhile");
    let t = std::time::Instant::now();
    bg.wait_exact();
    eprintln!("bg rescale {:?}", t.elapsed());
    assert_eq!(exact::tessellations_on_this_thread(), n);
    same_display(&sync, &bg);
    // the input can expose a scale mix-up: the rescaled display differs from the old one
    assert_ne!(
        bg.exact.get(&[1; 16]).cloned(),
        coarse[0],
        "a scale-blind input"
    );
}

/// Many solids arriving from the worker swap in batched: while more are still coming,
/// two swaps are never closer than [`crate::EXACT_SWAP_INTERVAL`] (one per arrival
/// dropped frames on a big document); the last arrival swaps in at once, and the final
/// display equals the synchronous one.
#[test]
fn arriving_solids_swap_in_batches() {
    let solids: Vec<(u8, Source)> = (1..=60u8)
        .map(|k| {
            let base = if k % 6 == 0 {
                Source::Recipe(format!(
                    r#"{{"kind":"sphere","radius":{}}}"#,
                    100 + k as u32
                ))
            } else {
                Source::Recipe(r#"{"kind":"box","size":[100,100,100]}"#.into())
            };
            let s = exact::translate(&base, [k as f64 * 300.0, 0.0, 0.0]).unwrap();
            (k, s)
        })
        .collect();
    let (mut sync, mut bg) = scenes(doc(&[]));
    sync.doc = doc(&solids);
    sync.rebuild();
    bg.doc = doc(&solids);
    bg.rebuild();
    assert!(bg.exact_busy());
    let start = std::time::Instant::now();
    let mut swaps = Vec::new();
    while bg.exact_busy() && start.elapsed() < std::time::Duration::from_secs(120) {
        if bg.poll_exact() {
            swaps.push(bg.exact_swapped.unwrap());
        }
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
    if bg.poll_exact() {
        swaps.push(bg.exact_swapped.unwrap());
    }
    assert!(!bg.exact_busy());
    assert_eq!(swaps.len() as u64, bg.exact_swaps);
    eprintln!(
        "{} solids, {} swaps in {:?}",
        solids.len(),
        swaps.len(),
        start.elapsed()
    );
    assert!(!swaps.is_empty(), "the arrivals swapped in");
    // all but the last swap happened while more were coming
    let early = &swaps[..swaps.len() - 1];
    for (a, b) in early.iter().zip(early.iter().skip(1)) {
        assert!(
            b.duration_since(*a) >= crate::EXACT_SWAP_INTERVAL,
            "swaps {:?} apart: not batched",
            b.duration_since(*a)
        );
    }
    assert!(
        swaps.len() < solids.len() / 2,
        "{} swaps: not batched",
        swaps.len()
    );
    assert!(!bg.poll_exact(), "nothing left to swap");
    same_display(&sync, &bg);
}

/// A retessellation moves the mesh bounds by a tolerance; the display origin stays put
/// (so unchanged objects keep their display data) and stays near the centre.
#[test]
fn the_display_origin_ignores_tessellation_jitter() {
    let (lo, hi) = ([-30.2, -15.1, 0.0], [28.9, 13.7, 2.05]);
    let o = crate::display_origin(lo, hi);
    for d in [1e-4, -3e-4, 2e-3] {
        let j = |p: [f64; 3]| p.map(|v| v + d);
        assert_eq!(
            crate::display_origin(j(lo), j(hi)),
            o,
            "jitter {d} moved the origin"
        );
    }
    for i in 0..3 {
        let c = (lo[i] + hi[i]) / 2.0;
        assert!(
            (o[i] - c).abs() <= (hi[0] - lo[0]) / 64.0,
            "far from the centre"
        );
    }
    assert_eq!(
        crate::display_origin([1.0; 3], [1.0; 3]),
        [1.0; 3],
        "a point"
    );
}
