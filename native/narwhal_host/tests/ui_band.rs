// SPDX-License-Identifier: GPL-3.0-or-later
//! Stage 2 step A: the headless `--out` frame carries the ui_core status bar and the
//! command-line strip painted over the bottom of the viewport, and the viewport above
//! the band is the unchanged 3D render.
#![cfg(has_opennurbs)]

use narwhal_host::document;
use narwhal_host::render::{Gpu, Mode, Offscreen, Renderer};
use narwhal_host::ui::{self, COMMAND_H, STATUS_H};
use narwhal_host::Scene;
use std::process::Command;

const W: u32 = 640;
const H: u32 = 400;

fn rgb(c: [f64; 4]) -> [u8; 3] {
    [0, 1, 2].map(|i| (c[i] * 255.0).round() as u8)
}

fn px(p: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [p[i], p[i + 1], p[i + 2]]
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    (0..3).all(|k| (a[k] as i32 - b[k] as i32).abs() <= 2)
}

/// (pixels equal to `bg`, pixels clearly not `bg`) in rows `y0..y1`, columns `x0..x1`.
fn census(p: &[u8], (x0, x1): (u32, u32), (y0, y1): (u32, u32), bg: [u8; 3]) -> (u32, u32) {
    let (mut same, mut other) = (0, 0);
    for y in y0..y1 {
        for x in x0..x1 {
            let c = px(p, x, y);
            if close(c, bg) {
                same += 1;
            } else if (0..3).any(|k| (c[k] as i32 - bg[k] as i32).abs() > 40) {
                other += 1;
            }
        }
    }
    (same, other)
}

#[test]
fn headless_out_draws_the_ui_band_over_the_viewport() {
    let dir = std::env::temp_dir().join(format!("nh-ui-band-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("fixture.3dm");
    let out = dir.join("frame.png");
    document::write_fixture(&file).unwrap();

    let run = Command::new(env!("CARGO_BIN_EXE_narwhal-host"))
        .arg(&file)
        .args([
            "--headless",
            "--size",
            &format!("{W}x{H}"),
            "--mode",
            "shaded",
        ])
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let frame = narwhal_document_core::png::decode(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!((frame.width, frame.height), (W, H));
    let f = &frame.pixels;

    // Reference: the viewport alone, rendered in-process without the overlay.
    let scene = Scene::new(document::open(&file).unwrap(), W as f64, H as f64);
    std::fs::remove_dir_all(&dir).unwrap();
    let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
    let mut renderer = Renderer::new(&gpu, narwhal_host::render::FORMAT);
    renderer.mode = Mode::Shaded;
    scene.upload(&gpu, &mut renderer);
    let target = Offscreen::new(&gpu, W, H);
    renderer.draw(&gpu, &scene.camera, &target.color_view, &target.depth_view);
    let viewport = target.read(&gpu);

    let band_top = H - ui::band_height();
    let row = (W * 4) as usize;
    // Above the band: exactly the viewport render, which is not blank.
    let above = ..band_top as usize * row;
    assert!(
        f[above] == viewport[above],
        "viewport above the band changed"
    );
    let bg = rgb(narwhal_host::render::BACKGROUND);
    let (_, drawn) = census(f, (0, W), (0, band_top), bg);
    assert!(
        drawn > 2000,
        "viewport draws the scene above the band: {drawn}"
    );

    // Status bar: bottom STATUS_H rows, its background plus pane text.
    let status = (H - STATUS_H, H);
    let (same, text) = census(f, (0, W), status, rgb(ui::token("STATUS_BG")));
    assert!(same > W * STATUS_H / 2, "status bar background: {same}");
    assert!(text > 100, "status bar text: {text}");
    // Command strip: the rows above it, its background and the prompt.
    let cmd = (band_top, H - STATUS_H);
    let (same, _) = census(f, (0, W), cmd, rgb(ui::token("CONSOLE_BG")));
    assert!(
        same > W * COMMAND_H * 3 / 4,
        "command strip background: {same}"
    );
    // Below the strip's 1 px top border: the prompt, and nothing else.
    let inside = (band_top + 1, H - STATUS_H);
    let (_, prompt) = census(f, (6, 70), inside, rgb(ui::token("CONSOLE_BG")));
    assert!(prompt > 30, "prompt text drawn: {prompt}");
    let (_, beyond) = census(f, (120, W), inside, rgb(ui::token("CONSOLE_BG")));
    assert!(beyond < 40, "nothing but the prompt in the strip: {beyond}");
    // The band covered what the viewport had there.
    assert!(f[band_top as usize * row..] != viewport[band_top as usize * row..]);
}
