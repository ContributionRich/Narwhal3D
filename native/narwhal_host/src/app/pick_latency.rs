// SPDX-License-Identifier: GPL-3.0-or-later
//! Hover and box-selection latency with 10,000 objects (#1265), and the same hits as
//! the plain searches the index replaced.
use super::tests::{app, typed};
use super::App;
use crate::camera::Camera;
use crate::document::{Document, Geometry, NurbsCurve, Object};
use crate::mouse::Gesture;
use crate::tess::P3;
use std::time::Instant;

/// Objects per side of the square grid in the timing run, and the grid's spacing.
const SIDE: usize = 100;
const STEP: f64 = 4.0;

/// Cell `(i, j)`'s centre on the ground plane, of `side` x `side` cells.
fn cell(side: usize, i: usize, j: usize) -> P3 {
    let at = |k: usize| (k as f64 - (side - 1) as f64 / 2.0) * STEP;
    [at(i), at(j), 0.0]
}

/// Half solids and half curves, alternating on a grid. DISPLAY data only: a solid is
/// a cylinder's triangles and edges as an exact solid's display gives them (this test
/// needs no kernel); a curve is an exact cubic, sampled by the host.
fn grid(side: usize) -> App {
    let mut a = app();
    let mut doc = Document::default();
    for k in 0..side * side {
        let (i, j) = (k % side, k / side);
        let c = cell(side, i, j);
        let geometry = if (i + j) % 2 == 0 {
            Geometry::Brep {
                faces: vec![],
                edges: vec![],
            }
        } else {
            let mut cvs = Vec::new();
            for p in [
                [-1.2, -1.0, 0.0],
                [-0.4, 1.6, 2.0],
                [0.4, -1.6, 1.0],
                [1.2, 1.0, 0.5],
            ] {
                cvs.extend([c[0] + p[0], c[1] + p[1], c[2] + p[2], 1.0]);
            }
            Geometry::Curve(NurbsCurve {
                order: 4,
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                cvs,
                rational: false,
            })
        };
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&(k as u64 + 1).to_le_bytes());
        doc.objects.push(Object {
            id,
            color: [120, 120, 120, 255],
            geometry,
        });
    }
    a.scene.doc = doc;
    a.scene.maximize(true);
    a.scene.rebuild();
    const N: usize = 48;
    for k in (0..side * side).filter(|k| (k % side + k / side).is_multiple_of(2)) {
        let c = cell(side, k % side, k / side);
        let ring = |z: f64| -> Vec<P3> {
            (0..N)
                .map(|s| {
                    let t = s as f64 / N as f64 * std::f64::consts::TAU;
                    [c[0] + t.cos(), c[1] + t.sin(), z]
                })
                .collect()
        };
        let (mut v, n) = (ring(0.0), N as u32);
        v.extend(ring(3.0));
        v.extend([c, [c[0], c[1], 3.0]]);
        let mut t = Vec::new();
        for s in 0..n {
            let e = (s + 1) % n;
            t.extend([[s, e, n + e], [s, n + e, n + s]]);
            t.extend([[2 * n, e, s], [2 * n + 1, n + s, n + e]]);
        }
        std::sync::Arc::make_mut(&mut a.scene.shaded).push_mesh(&v, &t, k as u32);
        let w = std::sync::Arc::make_mut(&mut a.scene.wires);
        for z in [0.0, 3.0] {
            let mut line = ring(z);
            line.push(line[0]);
            w.points.extend(line);
            w.offsets.push(w.points.len() as u64);
            w.owner.push(k as u32);
        }
        w.points.extend([v[0], v[N]]);
        w.offsets.push(w.points.len() as u64);
        w.owner.push(k as u32);
    }
    let half = side as f64 * STEP / 2.0;
    for k in 0..a.scene.views.len() {
        look(&mut a, k);
        let cam = &mut a.scene.views[k].camera;
        cam.zoom_extents([-half, -half, 0.0], [half, half, 3.0]);
    }
    look(&mut a, 0);
    a
}

/// View `k` alone in the window, keeping the display this test made (a new scale would
/// have the host make its own, without the solids).
fn look(a: &mut App, k: usize) {
    a.scene.active = k;
    a.scene.maximized = true;
    a.scene.layout_views();
    a.scene.wire_ppu = a.scene.max_ppu();
}

/// The scripted 1,000-sample cursor path: a closed curve over the objects' part of the
/// viewport, and a little past it.
fn path(a: &App) -> Vec<(f64, f64)> {
    let c = a.scene.camera();
    let (cx, cy) = (c.x0 + c.width / 2.0, c.y0 + c.height / 2.0);
    let r = 0.52 * c.width.min(c.height);
    (0..1000)
        .map(|k| {
            let t = k as f64 / 1000.0 * std::f64::consts::TAU;
            (cx + r * (3.0 * t).sin(), cy + r * (4.0 * t + 0.3).sin())
        })
        .collect()
}

/// Millisecond percentiles of `f` over `samples`.
fn timed<T>(name: &str, samples: &[T], mut f: impl FnMut(&T)) -> f64 {
    let mut ms: Vec<f64> = samples
        .iter()
        .map(|s| {
            let t = Instant::now();
            f(s);
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
    println!(
        "{name:<34} n={:<5} p50={:9.3} p95={:9.3} p99={:9.3} max={:9.3} ms",
        ms.len(),
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.0)
    );
    at(0.95)
}

/// A Top-view rectangle around `w` x `h` cells: pixel corners, left-top to right-bottom.
fn rectangle(a: &App, w: usize, h: usize) -> ((f64, f64), (f64, f64)) {
    let (i, j) = (30, 30);
    let (p, q) = (cell(SIDE, i, j), cell(SIDE, i + w - 1, j + h - 1));
    let g = STEP / 2.0;
    let at = |x, y| crate::snap::project(a.scene.camera(), [x, y, 0.0]).unwrap();
    (at(p[0] - g, q[1] + g), at(q[0] + g, p[1] - g))
}

fn top(a: &mut App) {
    look(a, 0);
    a.sync();
}

/// Timing (run by hand: `cargo test --release --lib pick_latency -- --ignored
/// --nocapture`).
#[test]
#[ignore]
fn hover_and_box_selection_times() {
    let mut a = grid(SIDE);
    let t = Instant::now();
    a.pick_object(10.0, 10.0);
    println!(
        "{} triangles, {} polylines, {} points; first pick {:.3} ms",
        a.scene.shaded.triangles.len(),
        a.scene.wires.owner.len(),
        a.scene.wires.points.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
    let step = std::env::var("PICK_STEP").map_or(1, |s| s.parse().unwrap());
    for k in 0..a.scene.views.len() {
        look(&mut a, k);
        let (samples, mut hits) = (path(&a), 0);
        let samples: Vec<_> = samples.into_iter().step_by(step).collect();
        let name = format!("hover query, {} view", a.scene.views[k].name);
        timed(&name, &samples, |p| {
            hits += a.pick_object(p.0, p.1).is_some() as usize
        });
        println!("  {hits} samples hit");
    }
    top(&mut a);
    let samples: Vec<_> = path(&a).into_iter().step_by(5 * step).collect();
    timed("idle cursor event", &samples, |p| {
        a.cursor(p.0, p.1);
    });
    typed(&mut a, "Move\n");
    timed("select-objects cursor event", &samples, |p| {
        a.cursor(p.0, p.1);
    });
    typed(&mut a, "\u{1b}\u{1b}");
    top(&mut a);
    // Alt: a rectangle even though the press is within reach of an object.
    let alt = narwhal_host_select::Mods {
        alt: true,
        ..Default::default()
    };
    for (w, h) in [(5, 2), (10, 10), (40, 25)] {
        let (p, q) = rectangle(&a, w, h);
        for (kind, p, q) in [("window", p, q), ("crossing", q, p)] {
            timed(&format!("{kind} {} hits", w * h), &[(); 9], |_| {
                a.scene.selected.clear();
                a.press = Some(([p.0, p.1], alt));
                a.release(q.0, q.1);
                assert_eq!(a.scene.selected.len(), w * h);
            });
        }
    }
    let (p, q) = rectangle(&a, 10, 10);
    a.press_with(p.0, p.1, false, false);
    timed("rectangle drag cursor event", &[(); 9], |_| {
        a.cursor(q.0, q.1);
    });
}

/// The searches as they were before the boxes: every triangle, every polyline.
mod plain {
    use super::*;
    use crate::pick::{ray_triangle, Pick, CURVE_PICK_PX};
    use crate::tess::{Shaded, Wires};
    use narwhal_selection_core::narwhal_nearest_projected_polylines_f64;

    pub fn first_hit(shaded: &Shaded, o: P3, d: P3) -> Option<(u32, f64)> {
        let mut best: Option<(u32, f64)> = None;
        for (k, t) in shaded.triangles.iter().enumerate() {
            let [a, b, c] = t.map(|i| shaded.positions[i as usize]);
            if let Some(hit) = ray_triangle(o, d, a, b, c) {
                if best.is_none_or(|(_, bt)| hit < bt) {
                    best = Some((shaded.owner[k], hit));
                }
            }
        }
        best
    }

    pub fn pick(cam: &Camera, shaded: &Shaded, wires: &Wires, x: f64, y: f64) -> Option<Pick> {
        let (o, d) = cam.ray(x, y);
        let face = first_hit(shaded, o, d);
        let n = wires.owner.len();
        let matrix = cam.view_projection();
        let flat: Vec<f64> = wires.points.iter().flatten().copied().collect();
        let mouse = [x - cam.x0, cam.height - (y - cam.y0)];
        let (mut seg, mut par, mut dist, mut valid) =
            (vec![0u64; n], vec![0.0; n], vec![0.0; n], vec![0u8; n]);
        // SAFETY: buffers sized as the ABI documents; nothing overlaps.
        let status = unsafe {
            narwhal_nearest_projected_polylines_f64(
                matrix.as_ptr(),
                flat.as_ptr(),
                wires.points.len(),
                wires.offsets.as_ptr(),
                n,
                cam.width,
                cam.height,
                mouse.as_ptr(),
                seg.as_mut_ptr(),
                par.as_mut_ptr(),
                dist.as_mut_ptr(),
                valid.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        let mut best: Option<(usize, f64)> = None;
        for k in (0..n).filter(|&k| valid[k] != 0 && dist[k] <= CURVE_PICK_PX) {
            let start = wires.offsets[k] as usize + seg[k] as usize;
            let (a, b) = (wires.points[start], wires.points[start + 1]);
            let p = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * par[k]);
            let (eye, dir) = cam.ray_to(p);
            let depth = (0..3).map(|i| (p[i] - eye[i]).powi(2)).sum::<f64>().sqrt();
            let hidden = first_hit(shaded, eye, dir).is_some_and(|(_, t)| t < depth * (1.0 - 1e-4));
            if !hidden && best.is_none_or(|(_, bd)| dist[k] < bd) {
                best = Some((k, dist[k]));
            }
        }
        let wire = best.map(|(k, _)| Pick {
            object: wires.owner[k],
            by_wire: true,
        });
        wire.or(face.map(|(object, _)| Pick {
            object,
            by_wire: false,
        }))
    }
}

/// Every view, whole and zoomed in close, with every kind of hit on the path.
fn every_view(a: &mut App, mut f: impl FnMut(&mut App, &str)) {
    for k in 0..a.scene.views.len() {
        look(a, k);
        let whole = a.scene.views[k].camera;
        for close in [1.0, 6.0, 40.0] {
            let cam = &mut a.scene.views[k].camera;
            *cam = whole;
            cam.distance /= close;
            let name = format!("{} x{close}", a.scene.views[k].name);
            f(a, &name);
        }
        a.scene.views[k].camera = whole;
    }
}

/// The boxes change no hover result: on the scripted path, in every view, the hit list
/// is the one the plain search gives.
#[test]
fn hover_hits_are_those_of_the_plain_search() {
    let mut a = grid(12);
    let (mut wire, mut face, mut none) = (0, 0, 0);
    every_view(&mut a, |a, name| {
        let (s, samples) = (&a.scene, path(a));
        let cam = s.camera();
        for (x, y) in samples.into_iter().step_by(8) {
            let want = plain::pick(cam, &s.shaded, &s.wires, x, y);
            assert_eq!(s.pick(x, y), want, "{name} at {x} {y}");
            let (o, d) = cam.ray(x, y);
            assert_eq!(
                crate::pick::first_hit(&s.shaded, o, d),
                plain::first_hit(&s.shaded, o, d),
                "{name} ray at {x} {y}"
            );
            match want {
                Some(p) if p.by_wire => wire += 1,
                Some(_) => face += 1,
                None => none += 1,
            }
        }
    });
    assert!(
        wire > 100 && face > 50 && none > 100,
        "{wire} {face} {none}"
    );
    // An edit gives new boxes, not the old ones: a line above everything.
    top(&mut a);
    let (x, y) = (path(&a)[0].0, path(&a)[0].1);
    a.scene.pick(x, y);
    a.scene.doc.objects.push(Object {
        id: [255; 16],
        color: [0, 0, 0, 255],
        geometry: Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 20.0, 1.0, 45.0, 0.0, 20.0, 1.0],
            rational: false,
        }),
    });
    a.scene.rebuild();
    let s = &a.scene;
    let at = crate::snap::project(s.camera(), [40.0, 0.0, 20.0]).unwrap();
    assert_eq!(
        s.pick(at.0, at.1),
        plain::pick(s.camera(), &s.shaded, &s.wires, at.0, at.1)
    );
    assert_eq!(
        s.pick(at.0, at.1).map(|p| p.object as usize),
        Some(s.doc.objects.len() - 1),
        "the new line"
    );
}

/// Clicks and rectangles from the nearby objects alone give the same candidates and hits
/// as from the whole document, with locked objects, groups, points and wireframe.
#[test]
fn clicks_and_rectangles_match_the_whole_document() {
    let mut a = grid(12);
    for k in (0..144).step_by(7) {
        let id = a.scene.doc.objects[k].id;
        a.scene.doc.locked.insert(id);
    }
    for k in (3..144).step_by(10) {
        let c = cell(12, k % 12, k / 12);
        a.scene.doc.objects[k].geometry = Geometry::Point([c[0] + 1.5, c[1] + 1.5, 1.0]);
    }
    // Pairs far apart on the grid, so a hit pulls in a member that is not near.
    let groups: Vec<Option<u64>> = (0..144u64)
        .map(|k| (k % 5 == 0).then_some(k % 72))
        .collect();
    let (mut clicks, mut boxed) = (0, 0);
    every_view(&mut a, |a, name| {
        let cam = *a.scene.camera();
        let view = crate::mouse::view(&cam);
        let samples = path(a);
        for wireframe in [false, true] {
            let whole = crate::mouse::scene(&a.scene, wireframe, &groups);
            let near = |g| crate::mouse::scene_for(&a.scene, wireframe, &groups, g);
            for s in samples.windows(60).step_by(50) {
                let (p, q) = ([s[0].0, s[0].1], [s[59].0, s[59].1]);
                let want = whole.candidates(&view, p, false);
                assert_eq!(
                    near(Gesture::Click(&cam, p, false)).candidates(&view, p, false),
                    want,
                    "{name} {p:?}"
                );
                clicks += want.len();
                for mode in [
                    narwhal_host_select::DragMode::Window,
                    narwhal_host_select::DragMode::Crossing,
                ] {
                    let want = whole.rectangle(&view, p, q, mode);
                    let got =
                        near(Gesture::Rectangle(&cam, p, q, mode)).rectangle(&view, p, q, mode);
                    assert_eq!(got, want, "{name} {mode:?} {p:?} {q:?}");
                    boxed += want.len();
                }
            }
        }
    });
    assert!(clicks > 50 && boxed > 500, "{clicks} {boxed}");
}

/// 100,000 zigzag polylines of 32 segments, one unit long and half a unit wide, each in
/// the middle of its cell and seen from above in parallel projection, so what a rectangle
/// catches can be counted by hand.
const LINES: [usize; 2] = [400, 250];

fn hundred_thousand_polylines() -> App {
    let mut a = app();
    let mut doc = Document::default();
    for k in 0..LINES[0] * LINES[1] {
        let [x, y] = [k % LINES[0], k / LINES[0]].map(|n| n as f64 * STEP);
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&(k as u64 + 1).to_le_bytes());
        doc.objects.push(Object {
            id,
            color: [120, 120, 120, 255],
            geometry: Geometry::Curve(NurbsCurve {
                order: 2,
                knots: (0..33).map(f64::from).collect(),
                cvs: (0..33)
                    .flat_map(|i| {
                        let side = if i % 2 == 0 { 0.25 } else { -0.25 };
                        [x - 0.5 + f64::from(i) / 32.0, y + side, 0.0, 1.0]
                    })
                    .collect(),
                rational: false,
            }),
        });
    }
    a.scene.doc = doc;
    a.scene.maximize(true);
    a.scene.rebuild();
    look(&mut a, 0);
    let far = LINES.map(|n| n as f64 * STEP);
    a.scene
        .camera_mut()
        .zoom_extents([-STEP, -STEP, 0.0], [far[0], far[1], 0.0]);
    a.scene.wire_ppu = a.scene.max_ppu();
    a
}

/// The polylines a rectangle between two ground points catches, and the median seconds of
/// three selections: gathered as the app does for the rectangle, or (`scan`) from
/// everything, as without the boxes.
fn boxed(
    a: &App,
    [from, to]: [[f64; 2]; 2],
    mode: narwhal_host_select::DragMode,
    scan: bool,
) -> (Vec<u128>, f64) {
    let cam = *a.scene.camera();
    let at = |p: [f64; 2]| {
        let (x, y) = crate::snap::project(&cam, [p[0], p[1], 0.0]).unwrap();
        [x, y]
    };
    let (p, q) = (at(from), at(to));
    let mut times = [0.0; 3];
    let mut hits = Vec::new();
    for t in &mut times {
        let start = Instant::now();
        let gesture = if scan {
            Gesture::Whole
        } else {
            Gesture::Rectangle(&cam, p, q, mode)
        };
        hits = a
            .select_scene(gesture)
            .rectangle(&crate::mouse::view(&cam), p, q, mode);
        *t = start.elapsed().as_secs_f64();
    }
    times.sort_by(f64::total_cmp);
    (hits, times[1])
}

/// Window and crossing selections among 100,000 objects (#1243): the exact hits, within a
/// time budget. Around everything that is a generous fixed limit. Around a few it is also
/// half of what a scan of everything takes on the same machine, which holds in a debug
/// build and on a slow machine, and fails without the boxes.
#[test]
fn window_selection_stays_fast_with_100000_objects() {
    use narwhal_host_select::DragMode::{Crossing, Window};
    const LIMIT_S: f64 = 10.0;
    const SHARE: f64 = 0.5;
    let a = hundred_thousand_polylines();
    let all = LINES[0] * LINES[1];
    assert_eq!(a.scene.doc.objects.len(), all);
    a.scene.pick(10.0, 10.0); // builds the boxes
    let g = STEP / 2.0;
    let at = |i: usize, j: usize, dx: f64, dy: f64| [i as f64 * STEP + dx, j as f64 * STEP + dy];
    // The last one's left and right sides cut through the polylines of its outer columns.
    for (name, corners, window, crossing) in [
        (
            "all",
            [at(0, 0, -g, -g), at(LINES[0] - 1, LINES[1] - 1, g, g)],
            all,
            all,
        ),
        (
            "50 x 40",
            [at(100, 80, -g, -g), at(149, 119, g, g)],
            50 * 40,
            50 * 40,
        ),
        (
            "50 x 40, sides cut",
            [at(100, 80, 0.0, -g), at(149, 119, 0.0, g)],
            48 * 40,
            50 * 40,
        ),
    ] {
        let mut found = Vec::new();
        for (mode, count) in [(Window, window), (Crossing, crossing)] {
            let (hits, t) = boxed(&a, corners, mode, false);
            assert_eq!(hits.len(), count, "{name}: {mode:?}");
            assert!(t < LIMIT_S, "{name}: {mode:?} took {t:.2} s");
            print!("{name}: {mode:?} {:.1} ms", t * 1e3);
            let (scanned, whole) = boxed(&a, corners, mode, true);
            assert_eq!(hits, scanned, "{name}: {mode:?}");
            println!(", scan {:.1} ms", whole * 1e3);
            assert!(
                count == all || t < SHARE * whole,
                "{name}: {mode:?} took {t:.4} s, a scan of everything {whole:.4} s"
            );
            found.push(hits);
        }
        // Exactly the polylines the window holds, not only as many; crossing has them all.
        let [lo, hi] = corners;
        let held = |k: usize| {
            let [x, y] = at(k % LINES[0], k / LINES[0], 0.0, 0.0);
            x - 0.5 > lo[0] && x + 0.5 < hi[0] && y > lo[1] && y < hi[1]
        };
        let want: Vec<u128> = (0..all).filter(|k| held(*k)).map(|k| k as u128).collect();
        assert_eq!(found[0], want, "{name}");
        let touched: std::collections::HashSet<_> = found[1].iter().collect();
        assert!(found[0].iter().all(|k| touched.contains(k)), "{name}");
    }
}
