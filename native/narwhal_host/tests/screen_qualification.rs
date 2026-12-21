// SPDX-License-Identifier: GPL-3.0-or-later
//! Executable screen qualification (#1145): the real `narwhal-host` executable, full
//! application chrome, scripted input replayed through its own event path, one
//! offscreen frame (`--headless`, no window, no display server) compared pixel by
//! pixel with a committed reference PNG.
//!
//! The references in `tests/golden/screen_*.png` are native regression references
//! measured from this executable (OURS), not parity with another renderer. Regenerate
//! one deliberately with `NARWHAL_BLESS_SCREEN=1` after reviewing the change; a
//! mismatch writes the actual frame and a difference mask next to the test's temp dir
//! and names them in the failure. The pixel comparison is machine-specific (GPU,
//! driver), so it runs only with `NARWHAL_SCREEN_GOLDEN=1` in the local GPU lane.
#![cfg(has_opennurbs)]

use narwhal_host::document;
use std::path::{Path, PathBuf};
use std::process::Command;

const W: u32 = 960;
const H: u32 = 600;
/// A channel within this of the reference matches (GPU rounding, blending order).
const CHANNEL_TOL: u8 = 8;
/// At most this fraction of pixels may differ beyond `CHANNEL_TOL` (driver
/// rasterisation of edge pixels). Any real drawing break moves far more.
const MAX_BAD_FRACTION: f64 = 0.0005;

struct Run {
    dir: PathBuf,
}

impl Run {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nh-screen-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    /// The executable's headless frame of the fixture document after `input`.
    fn frame(&self, input: &[&str]) -> Vec<u8> {
        let file = self.dir.join("fixture.3dm");
        document::write_fixture(&file).unwrap();
        let out = self.dir.join("frame.png");
        let run = Command::new(env!("CARGO_BIN_EXE_narwhal-host"))
            .arg(&file)
            .args(["--headless", "--size", &format!("{W}x{H}")])
            .args(input)
            .arg("--out")
            .arg(&out)
            // A private, empty home: no user preferences or recent files leak in.
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("XDG_CACHE_HOME", self.dir.join("cache"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "narwhal-host failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let f = narwhal_document_core::png::decode(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!((f.width, f.height), (W, H));
        f.pixels
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("screen_{name}.png"))
}

fn write_png(path: &Path, pixels: Vec<u8>) {
    let image = narwhal_document_core::png::Rgba::new(W, H, pixels).unwrap();
    std::fs::write(path, narwhal_document_core::png::encode(&image)).unwrap();
}

/// Number of distinct colours: a reference must be a real picture, so blessing a
/// blank or one-colour frame cannot qualify.
fn distinct_colours(p: &[u8]) -> usize {
    let mut seen: Vec<u32> = p
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], 0]))
        .collect();
    seen.sort_unstable();
    seen.dedup();
    seen.len()
}

/// Pixels whose RGB differs from the reference beyond `CHANNEL_TOL`.
fn bad_pixels(actual: &[u8], reference: &[u8]) -> Vec<usize> {
    actual
        .chunks_exact(4)
        .zip(reference.chunks_exact(4))
        .enumerate()
        .filter(|(_, (a, b))| (0..3).any(|k| a[k].abs_diff(b[k]) > CHANNEL_TOL))
        .map(|(i, _)| i)
        .collect()
}

fn qualify(name: &str, run: &Run, input: &[&str]) {
    let actual = run.frame(input);
    assert!(
        distinct_colours(&actual) > 64,
        "{name}: the frame is not a real picture ({} colours)",
        distinct_colours(&actual)
    );
    let path = golden(name);
    if std::env::var_os("NARWHAL_BLESS_SCREEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_png(&path, actual);
        eprintln!("blessed {}", path.display());
        return;
    }
    // The frame comes from whatever GPU and driver the machine has, so the pixel
    // comparison runs only in the pinned local GPU lane (`NARWHAL_SCREEN_GOLDEN=1`);
    // elsewhere the real executable still renders and the frame is checked above.
    if std::env::var_os("NARWHAL_SCREEN_GOLDEN").is_none() {
        eprintln!(
            "{name}: pixel comparison skipped (set NARWHAL_SCREEN_GOLDEN=1 in the local GPU lane)"
        );
        return;
    }
    let reference = narwhal_document_core::png::decode(
        &std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap();
    assert_eq!((reference.width, reference.height), (W, H), "{name} size");
    let bad = bad_pixels(&actual, &reference.pixels);
    let limit = (MAX_BAD_FRACTION * (W * H) as f64) as usize;
    if bad.len() > limit {
        let got = run.dir.join(format!("actual_{name}.png"));
        let mut mask = vec![0u8; (W * H * 4) as usize];
        for &i in &bad {
            mask[i * 4..i * 4 + 4].copy_from_slice(&[255, 0, 255, 255]);
        }
        let diff = run.dir.join(format!("diff_{name}.png"));
        write_png(&got, actual);
        write_png(&diff, mask);
        let first: Vec<(usize, usize)> = bad
            .iter()
            .take(5)
            .map(|&i| (i % W as usize, i / W as usize))
            .collect();
        panic!(
            "{name}: {} px differ from {} beyond {CHANNEL_TOL} (limit {limit}); first {first:?}; actual {}, mask {}",
            bad.len(),
            path.display(),
            got.display(),
            diff.display()
        );
    }
}

/// Default four-view layout, full chrome: a box drawn by typed input, then all
/// selected (selection highlight), shaded.
#[test]
fn four_views_after_a_typed_box_and_select_all_match_the_reference() {
    let run = Run::new("shaded");
    qualify(
        "shaded_box_selall",
        &run,
        &[
            "--type",
            "Box\\n-15,0,0\\n-5,10,0\\n8\\n",
            "--type",
            "SelAll\\n",
        ],
    );
}

/// The same document after a typed display-mode change: every viewport wireframe.
#[test]
fn wireframe_mode_typed_on_the_command_line_matches_the_reference() {
    let run = Run::new("wire");
    qualify(
        "wireframe_box",
        &run,
        &[
            "--type",
            "Box\\n-15,0,0\\n-5,10,0\\n8\\n",
            "--type",
            "SetDisplayMode Wireframe\\n",
        ],
    );
}

/// Maximized Perspective, ghosted, with the cursor moved over the viewport.
#[test]
fn maximized_ghosted_view_matches_the_reference() {
    let run = Run::new("ghost");
    qualify(
        "ghosted_max",
        &run,
        &["--maximize", "--mode", "ghosted", "--cursor", "480,260"],
    );
}

/// The comparison itself must fail on a changed picture (a check that cannot fail
/// is not a check).
#[test]
fn the_comparison_rejects_a_changed_frame() {
    let a = vec![100u8; (W * H * 4) as usize];
    let mut b = a.clone();
    assert!(bad_pixels(&a, &b).is_empty());
    b[4 * 10] = 100 + CHANNEL_TOL;
    assert!(bad_pixels(&a, &b).is_empty(), "within tolerance");
    b[4 * 10] = 100 + CHANNEL_TOL + 1;
    assert_eq!(bad_pixels(&a, &b), vec![10]);
    assert_eq!(distinct_colours(&a), 1);
}
