// SPDX-License-Identifier: GPL-3.0-or-later
//! Object snaps are searched through a cache kept across pointer moves: the targets
//! (from the exact curves) are built once per object revision and the Int pair hits
//! once per snapper, with results identical to a fresh, uncached search.

use super::tests::{app, typed};
use super::App;
use crate::snap;
use narwhal_host_snaps::Mode;

fn all_modes(a: &mut App) {
    if !a.hud.flag("osnap") {
        a.hud.toggle("osnap");
    }
    for m in [
        Mode::End,
        Mode::Near,
        Mode::Mid,
        Mode::Cen,
        Mode::Int,
        Mode::Perp,
        Mode::Tan,
        Mode::Quad,
    ] {
        a.osnap.set(m, true);
    }
}

/// Pixel positions over the middle of the view.
fn sweep(a: &App) -> Vec<(f64, f64)> {
    let c = a.scene.camera();
    let mut v = Vec::new();
    for i in 0..24 {
        for j in 0..16 {
            v.push((
                c.x0 + c.width * (0.1 + 0.8 * i as f64 / 23.0),
                c.y0 + c.height * (0.1 + 0.8 * j as f64 / 15.0),
            ));
        }
    }
    v
}

/// Cached and uncached searches over the sweep; returns how many found an object snap.
fn compare(a: &App, cache: &mut snap::SnapCache, base: Option<[f64; 3]>) -> usize {
    let modes = snap::Modes {
        osnap: true,
        suspend: false,
        first_point: base.is_none(),
        grid: false,
        ortho: false,
        grid_spacing: 1.0,
        ortho_angle: 90.0,
    };
    let s = &a.scene;
    let mut hits = 0;
    for (x, y) in sweep(a) {
        let args = (base, None);
        let fresh = snap::snap(
            s.camera(),
            &s.doc,
            &s.exact,
            Some(&s.shaded),
            x,
            y,
            modes,
            args,
            &a.osnap,
        );
        let kept = snap::snap_cached(
            cache,
            s.camera(),
            &s.doc,
            &s.exact,
            Some(&s.shaded),
            x,
            y,
            modes,
            args,
            &a.osnap,
        );
        assert_eq!(fresh, kept, "at ({x}, {y})");
        hits += kept.is_some_and(|h| matches!(h.kind, Some(snap::SnapKind::Osnap(_)))) as usize;
    }
    hits
}

#[test]
fn cached_snaps_equal_uncached_and_build_once_per_object_revision() {
    let mut a = app();
    all_modes(&mut a);
    // Crossing lines (Int), a circle (Cen/Quad/Tan) and a solid (exact edges).
    typed(&mut a, "Line\n-8,-3,0\n8,3,0\n");
    typed(&mut a, "Line\n-8,3,0\n8,-3,0\n");
    typed(&mut a, "Circle\n0,0,0\n4\n");
    typed(&mut a, "Box\n-5,-5,0\n5,5,0\n5\n");
    let n = a.scene.doc.objects.len();
    assert_eq!(n, 4);
    let mut cache = snap::SnapCache::default();
    let hits = compare(&a, &mut cache, None) + compare(&a, &mut cache, Some([9.0, 9.0, 0.0]));
    assert!(hits > 50, "the sweep finds object snaps ({hits})");
    assert_eq!(cache.built, n, "each object's targets are built once");
    let pairs = cache.snapper(&a.scene.doc, &a.scene.exact).memoized_pairs();
    assert!(pairs > 0, "Int pair hits are kept across moves");
    compare(&a, &mut cache, None);
    assert_eq!(
        cache.snapper(&a.scene.doc, &a.scene.exact).memoized_pairs(),
        pairs,
        "a repeated sweep computes no new pair"
    );
    assert_eq!(cache.built, n);
    // Moving one object rebuilds only that object; results still match.
    match &mut a.scene.doc.objects[0].geometry {
        crate::document::Geometry::Curve(c) => {
            c.cvs.iter_mut().skip(1).step_by(4).for_each(|y| *y += 1.0)
        }
        g => panic!("a line: {g:?}"),
    }
    a.scene.rebuild();
    compare(&a, &mut cache, None);
    assert!(cache.built > n, "the moved object is rebuilt");
    assert!(
        cache.built <= n + 1,
        "only the moved object ({})",
        cache.built
    );
}

#[test]
fn the_host_searches_snaps_through_its_cache() {
    let mut a = app();
    all_modes(&mut a);
    typed(&mut a, "Line\n-8,-3,0\n8,3,0\n");
    typed(&mut a, "Box\n-5,-5,0\n5,5,0\n5\n");
    typed(&mut a, "Line\n");
    for (x, y) in sweep(&a) {
        a.cursor(x, y);
    }
    assert!(a.snap_searches.get() > 300);
    assert_eq!(a.snap_cache.borrow().built, 2, "built once, not per move");
}

/// MEASURED cost on the library model kk (set NW_KK_FILE to the .narwhal):
/// `cargo test --release --features exact kk_snap_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn kk_snap_cost() {
    let path = std::env::var("NW_KK_FILE").expect("NW_KK_FILE");
    let (_auth, doc) = crate::authority::Authority::open(std::path::Path::new(&path)).unwrap();
    let mut a = app();
    let lo_hi = doc.objects.len();
    assert!(lo_hi > 0);
    a.scene.doc = doc;
    a.scene.rebuild();
    let (lo, hi) = match &a.scene.doc.objects[0].geometry {
        crate::document::Geometry::Solid(src) => crate::exact::tight_bounds(src).unwrap(),
        g => panic!("kk is an exact solid: {g:?}"),
    };
    a.scene.camera_mut().zoom_extents(lo, hi);
    a.scene.rebuild();
    all_modes(&mut a);
    let edges: usize = a
        .scene
        .doc
        .objects
        .iter()
        .map(|o| a.scene.exact.edges(&o.id).len())
        .sum();
    let modes = a.modes();
    let s = &a.scene;
    // Next to the model's exact edges (first control points), as a command cursor is.
    let pts: Vec<(f64, f64)> = a
        .scene
        .doc
        .objects
        .iter()
        .flat_map(|o| a.scene.exact.edges(&o.id).iter())
        .filter_map(|e| snap::project(s.camera(), [e.cvs[0], e.cvs[1], e.cvs[2]]))
        .map(|(x, y)| (x + 3.0, y - 2.0))
        .cycle()
        .step_by(7)
        .take(60)
        .collect();
    let base = Some([lo[0] - 1.0, lo[1] - 1.0, lo[2]]);
    let t = std::time::Instant::now();
    let fresh: Vec<_> = pts
        .iter()
        .take(60)
        .map(|&(x, y)| {
            snap::snap(
                s.camera(),
                &s.doc,
                &s.exact,
                Some(&s.shaded),
                x,
                y,
                modes,
                (base, None),
                &a.osnap,
            )
        })
        .collect();
    let before = t.elapsed().as_secs_f64() * 1e3 / 60.0;
    let mut cache = snap::SnapCache::default();
    let _ = snap::snap_cached(
        &mut cache,
        s.camera(),
        &s.doc,
        &s.exact,
        Some(&s.shaded),
        0.0,
        0.0,
        modes,
        (base, None),
        &a.osnap,
    );
    let cold = std::time::Instant::now();
    // Warm pass over the same path (the pair hits near it), then time it.
    for &(x, y) in pts.iter().take(60) {
        let _ = snap::snap_cached(
            &mut cache,
            s.camera(),
            &s.doc,
            &s.exact,
            Some(&s.shaded),
            x,
            y,
            modes,
            (base, None),
            &a.osnap,
        );
    }
    let cold = cold.elapsed().as_secs_f64() * 1e3 / 60.0;
    let t = std::time::Instant::now();
    let kept: Vec<_> = pts
        .iter()
        .take(60)
        .map(|&(x, y)| {
            snap::snap_cached(
                &mut cache,
                s.camera(),
                &s.doc,
                &s.exact,
                Some(&s.shaded),
                x,
                y,
                modes,
                (base, None),
                &a.osnap,
            )
        })
        .collect();
    let after = t.elapsed().as_secs_f64() * 1e3 / 60.0;
    let found = kept
        .iter()
        .filter(|k| k.is_some_and(|h| matches!(h.kind, Some(snap::SnapKind::Osnap(_)))))
        .count();
    eprintln!("kk: {edges} exact edges; uncached {before:.2} ms/move, cached {after:.3} ms/move (first pass {cold:.3}); {found}/60 snapped");
    assert_eq!(fresh, kept);
}
