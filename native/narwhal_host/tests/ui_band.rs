// SPDX-License-Identifier: GPL-3.0-or-later
//! Native host stage 2: the headless `--out` frame is the 3D viewport above a UI band
//! (ui_core command line + status bar) painted by the wgpu painter. The viewport is
//! sized to the area above the band, the command line takes typed input, and
//! submitted commands reach the host.
#![cfg(has_opennurbs)]

use narwhal_host::document;
use narwhal_host::render::{Gpu, Mode, Offscreen, Renderer};
use narwhal_host::ui::{self, STATUS_H};
use narwhal_host::Scene;
use std::path::PathBuf;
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

/// (pixels equal to `bg`, pixels clearly not `bg`) in columns `x0..x1`, rows `y0..y1`.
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

struct Fixture {
    dir: PathBuf,
    file: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nh-ui-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("fixture.3dm");
        document::write_fixture(&file).unwrap();
        Self { dir, file }
    }

    /// Runs the binary headless with `extra` args; returns the frame's RGBA rows.
    fn frame(&self, extra: &[&str]) -> Vec<u8> {
        let out = self.dir.join("frame.png");
        let size = format!("{W}x{H}");
        let run = Command::new(env!("CARGO_BIN_EXE_narwhal-host"))
            .arg(&self.file)
            .args(["--headless", "--size", &size, "--mode", "shaded"])
            .args(extra)
            .arg("--out")
            .arg(&out)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let f = narwhal_document_core::png::decode(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!((f.width, f.height), (W, H));
        f.pixels
    }

    /// The viewport alone, in-process, into a target exactly the size of the area
    /// above the band (so the host must restrict its 3D pass to that area).
    fn viewport(&self, mode: Mode) -> (Scene, Vec<u8>) {
        let view_h = ui::viewport_height(H);
        let scene = Scene::new(document::open(&self.file).unwrap(), W as f64, view_h as f64);
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let mut renderer = Renderer::new(&gpu, narwhal_host::render::FORMAT);
        renderer.mode = mode;
        scene.upload(&gpu, &mut renderer);
        let target = Offscreen::new(&gpu, W, view_h);
        renderer.draw(&gpu, &scene.camera, &target.color_view, &target.depth_view);
        let mut rows = target.read(&gpu);
        rows.resize((W * H * 4) as usize, 0);
        (scene, rows)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn above_band(p: &[u8]) -> &[u8] {
    &p[..(H - ui::band_height()) as usize * (W * 4) as usize]
}

fn project(scene: &Scene, p: [f64; 3]) -> (u32, u32) {
    let c = &scene.camera;
    let m = c.view_projection();
    let v = [p[0], p[1], p[2], 1.0];
    let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * v[k]).sum::<f64>();
    let w = row(3);
    (
        ((row(0) / w + 1.0) * c.width / 2.0) as u32,
        ((1.0 - row(1) / w) * c.height / 2.0) as u32,
    )
}

/// Rows of the command line's two lines (frame rows, top to bottom).
fn history_rows() -> (u32, u32) {
    let top = H - STATUS_H - ui::PAD_Y as u32 - 2 * ui::LINE_H as u32;
    (top, top + ui::LINE_H as u32)
}

fn prompt_rows() -> (u32, u32) {
    let (_, b) = history_rows();
    (b, b + ui::LINE_H as u32)
}

fn input_x() -> u32 {
    let gpu = narwhal_ui_paint_wgpu::OffscreenGpu::new().expect("a GPU adapter");
    let fonts = narwhal_ui_paint_wgpu::FontSet::bundled().unwrap();
    let mut painter = gpu.painter(fonts);
    let w = painter
        .measure(
            0,
            ui::FONT_PX as f32,
            &format!("{} ", narwhal_host::cmdline::PROMPT),
        )
        .unwrap();
    (ui::PAD_X + w as f64) as u32
}

fn console_bg() -> [u8; 3] {
    rgb(ui::token("CONSOLE_BG"))
}

#[test]
fn headless_frame_is_the_viewport_above_the_ui_band() {
    let fx = Fixture::new("band");
    let f = fx.frame(&[]);
    let (scene, viewport) = fx.viewport(Mode::Shaded);

    // Above the band: exactly the viewport render, sized to that area (the box centre
    // projected with the band-sized camera is red), and not blank.
    assert!(
        above_band(&f) == above_band(&viewport),
        "viewport above the band"
    );
    let (bx, by) = project(&scene, [5.0, 5.0, 10.0]);
    assert!(by < H - ui::band_height(), "box top is in the viewport");
    let c = px(&f, bx, by);
    assert!(c[0] > c[1] + 40 && c[0] > c[2] + 40, "box red: {c:?}");

    // Status bar: bottom STATUS_H rows, background plus pane text.
    let status = (H - STATUS_H, H);
    let (same, text) = census(&f, (0, W), status, rgb(ui::token("STATUS_BG")));
    assert!(same > W * STATUS_H / 2, "status bar background: {same}");
    assert!(text > 100, "status bar text: {text}");
    // Command line: background, the prompt, a caret right after it; empty transcript.
    let band_top = H - ui::band_height();
    let (same, _) = census(&f, (0, W), (band_top + 1, H - STATUS_H), console_bg());
    assert!(same > W * (ui::COMMAND_H - 1) * 3 / 4, "console bg: {same}");
    // The input starts after "Command: " as the painter measures it.
    let input_x = input_x();
    let (_, prompt) = census(&f, (6, input_x - 3), prompt_rows(), console_bg());
    assert!(prompt > 30, "prompt text drawn: {prompt}");
    let (_, caret) = census(&f, (input_x, input_x + 2), prompt_rows(), console_bg());
    assert!(caret >= 18, "caret at the input start: {caret}");
    let (_, beyond) = census(&f, (input_x + 3, W), prompt_rows(), console_bg());
    assert_eq!(beyond, 0, "nothing typed");
    let (_, history) = census(&f, (0, W), history_rows(), console_bg());
    assert_eq!(history, 0, "empty transcript");
}

#[test]
fn typed_text_shows_and_submitted_lines_reach_the_transcript() {
    let fx = Fixture::new("typed");
    let f = fx.frame(&["--type", "Frobnicate\\nCircle"]);
    // The unknown command is reported in the transcript row above the prompt.
    let (_, history) = census(&f, (0, W), history_rows(), console_bg());
    assert!(history > 60, "transcript row: {history}");
    // "Circle" is typed after the prompt; the caret follows it.
    let (_, typed) = census(&f, (60, 140), prompt_rows(), console_bg());
    assert!(typed > 60, "typed text: {typed}");
    let (_, far) = census(&f, (160, W), prompt_rows(), console_bg());
    assert_eq!(far, 0, "nothing past the input");
}

#[test]
fn set_display_mode_typed_on_the_command_line_changes_the_viewport() {
    let fx = Fixture::new("mode");
    let f = fx.frame(&["--type", "SetDisplayMode Wireframe\\n"]);
    let (_, wire) = fx.viewport(Mode::Wireframe);
    assert!(above_band(&f) == above_band(&wire), "wireframe viewport");
    let (_, shaded) = fx.viewport(Mode::Shaded);
    assert!(above_band(&f) != above_band(&shaded));
}

#[test]
fn a_typed_line_is_drawn_and_undo_removes_it() {
    let fx = Fixture::new("line");
    let (scene, base) = fx.viewport(Mode::Shaded);
    let f = fx.frame(&["--type", "Line\\n0,-25,0\\n40,-25,0\\n"]);
    // The exact line's midpoint is drawn dark (default layer colour) on the grid.
    let (mx, my) = narwhal_host::snap::project(&scene.camera, [20.0, -25.0, 0.0]).unwrap();
    let dark = (-2..=2).any(|dy: i32| {
        let c = px(&f, mx as u32, (my as i32 + dy) as u32);
        c.iter().all(|&v| v < 60)
    });
    assert!(dark, "line drawn at its midpoint");
    assert!(above_band(&f) != above_band(&base));
    let (_, msg) = census(&f, (0, W), history_rows(), console_bg());
    assert!(msg > 40, "\"Created line\" in the transcript: {msg}");
    // One Undo record: Undo restores the viewport exactly.
    let undone = fx.frame(&["--type", "Line\\n0,-25,0\\n40,-25,0\\nUndo\\n"]);
    assert!(
        above_band(&undone) == above_band(&base),
        "undo restores the view"
    );
}

#[test]
fn a_typed_box_is_shaded_and_a_typed_delete_removes_it() {
    let fx = Fixture::new("box");
    let (scene, base) = fx.viewport(Mode::Shaded);
    let f = fx.frame(&["--type", "Box\\n-15,0,0\\n-5,10,0\\n8\\n"]);
    let (bx, by) = narwhal_host::snap::project(&scene.camera, [-10.0, 5.0, 8.0]).unwrap();
    let c = px(&f, bx as u32, by as u32);
    assert!(
        c != px(&base, bx as u32, by as u32) && c[0] > 100 && c[0].abs_diff(c[2]) < 6,
        "the box top is shaded (neutral grey): {c:?}"
    );
    // Select the box by clicking its top, Delete: the viewport is the original again.
    let click = format!("{},{}", bx as u32, by as u32);
    let g = fx.frame(&[
        "--type",
        "Box\\n-15,0,0\\n-5,10,0\\n8\\n",
        "--click",
        &click,
        "--type",
        "Delete\\n",
    ]);
    assert!(above_band(&g) == above_band(&base), "deleted");
}
