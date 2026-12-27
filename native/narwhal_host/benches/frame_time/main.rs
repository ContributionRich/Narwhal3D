// SPDX-License-Identifier: GPL-3.0-or-later
//! Viewport frame time of the native host with many solids (#1264), without a window:
//! `cargo bench --bench frame_time [-- <solids>...]`. Four views at 1920 x 1080; the
//! Perspective view orbits, as under a dragged mouse, and every frame draws all four.
use narwhal_host::render::{viewport_format, Gpu, Mode, Offscreen, Renderer};
use narwhal_host::{authority::display_cache, Scene};
use narwhal_ui_core::orbit_pivot::DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX;
use std::time::{Duration, Instant};

mod fixture;

const FRAMES: usize = 200;

/// Median and 95th percentile, in ms.
fn figures(mut t: Vec<Duration>) -> [f64; 2] {
    t.sort();
    [t[t.len() / 2], t[t.len() * 95 / 100]].map(|d| d.as_secs_f64() * 1e3)
}

/// The four-view scene at 1920 x 1080, every view in `mode` and showing everything.
fn scene(count: usize, mode: Mode) -> Scene {
    let shown = display_cache(&fixture::document(count)).unwrap();
    let mut scene = Scene::new(shown, 1920.0, 1080.0);
    let wide = (count as f64).sqrt().ceil() * 3.0;
    for v in &mut scene.views {
        v.mode = mode;
        v.camera.zoom_extents([0.0; 3], [wide, wide, 2.5]);
    }
    scene
}

fn main() {
    let mut counts: Vec<usize> = std::env::args().filter_map(|a| a.parse().ok()).collect();
    if counts.is_empty() {
        counts = vec![500, 2_000, 10_000];
    }
    let Ok(dev) = Gpu::new(None, Gpu::instance()) else {
        println!("no graphics card: nothing measured");
        return;
    };
    let info = &dev.adapter_info;
    println!("{} ({:?}), {FRAMES} frames each", info.name, info.backend);
    println!("CPU: until the last view is submitted; wait: from there until the card is done.");
    println!("still: the same frames with the camera at rest.\n");
    println!("solids mode       frame median    p95 |    CPU   wait |  still    CPU   wait");
    for count in counts {
        let mut scene = scene(count, Mode::Shaded);
        for mode in [Mode::Wireframe, Mode::Shaded] {
            scene.views.iter_mut().for_each(|v| v.mode = mode);
            let mut renderer = Renderer::new(&dev, viewport_format(&dev));
            renderer.mode = mode;
            scene.upload(&dev, &mut renderer);
            let target = Offscreen::new(&dev, 1920, 1080);
            let moving = scene.views.iter().position(|v| v.name == "Perspective");
            let moving = moving.expect("a Perspective view");
            let start = scene.views[moving].camera;
            let mut run = |orbit: f64| {
                scene.views[moving].camera = start;
                let (mut frame, mut cpu, mut wait) = (Vec::new(), Vec::new(), Vec::new());
                // The first frames make the pipelines and the buffers.
                for k in 0..FRAMES + 5 {
                    scene.views[moving].camera.orbit(orbit, 0.0);
                    let t = Instant::now();
                    scene.draw(&dev, &renderer, &target.color_view, &target.depth_view);
                    let sent = t.elapsed();
                    dev.device
                        .poll(wgpu::PollType::wait_indefinitely())
                        .unwrap();
                    if k >= 5 {
                        frame.push(t.elapsed());
                        cpu.push(sent);
                        wait.push(t.elapsed() - sent);
                    }
                }
                [frame, cpu, wait].map(figures)
            };
            // Once around.
            let step = std::f64::consts::TAU / FRAMES as f64 / DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX;
            let [frame, cpu, wait] = run(step);
            let still = run(0.0).map(|f| f[0]);
            println!(
                "{count:>6} {:<10} {:>9.2} ms {:>6.2} | {:>6.2} {:>6.2} | {:>6.2} {:>6.2} {:>6.2}",
                mode.name(),
                frame[0],
                frame[1],
                cpu[0],
                wait[0],
                still[0],
                still[1],
                still[2]
            );
            assert_eq!(dev.errors().count(), 0, "the frames were drawn");
        }
    }
}
