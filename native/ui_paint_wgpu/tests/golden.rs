//! Golden test: the same encoded ui_core draw lists painted by this wgpu painter and by
//! the current host's native painter (reference PNGs captured with
//! `spike/capture_wgpu_golden_reference.py`; see README "Golden references").
//!
//! Tolerances (documented in README):
//! * geometry-only lists: every pixel within `GEOMETRY_TOLERANCE` per channel;
//! * lists with text: pixels outside the text bands must match like geometry; inside a
//!   band the ink box, width and weight are compared -- the two rasterisers differ in
//!   hinting, so text is compared for placement, extent and weight, not bit-exactly.

use narwhal_ui_paint_wgpu::golden;
use narwhal_ui_paint_wgpu::image::{diff, ink_box, ink_mass, ssim};
use narwhal_ui_paint_wgpu::{decode_v4, FontSet, OffscreenGpu, RgbaImage};
use std::path::PathBuf;

/// Per-channel difference allowed for geometry (rounding of 0.5 colour steps and
/// blending: MEASURED max 1 outside wide-line edges).
pub const GEOMETRY_TOLERANCE: u8 = 1;
/// Pixels allowed over `GEOMETRY_TOLERANCE`: the edges of wide (3 px) diagonal lines,
/// which the host rasterises with its own polyline shader (MEASURED 35 in `shapes`).
pub const GEOMETRY_EDGE_BUDGET: usize = 48;
/// Text: ink bounding box left/top/bottom within 1 px, ink width within this fraction
/// (MEASURED worst 1.4% at 11 px: the host snaps each advance through its hinter),
/// ink weight (sum of coverage) within `TEXT_INK_RATIO` (MEASURED 0.87: the host's
/// hinted stems are darker).
pub const TEXT_WIDTH_ERR: f64 = 0.025;
pub const TEXT_INK_RATIO: (f64, f64) = (0.80, 1.20);
const INK_THRESHOLD: u8 = 24;
/// Mean colour of fully inked pixels (stem interiors) per channel, 0..255.
const TEXT_COLOUR_TOLERANCE: f64 = 6.0;

/// Mean RGB of the pixels at least 85% as far from `bg` as the farthest one: the
/// text colour where coverage is full, independent of anti-aliasing.
fn ink_colour(img: &RgbaImage, bg: [u8; 3]) -> [f64; 3] {
    let dist = |p: &[u8]| (0..3).map(|k| p[k].abs_diff(bg[k])).max().unwrap_or(0);
    let far = img.pixels.chunks(4).map(dist).max().unwrap_or(0) as f64;
    let (mut sum, mut n) = ([0.0f64; 3], 0.0f64);
    for p in img
        .pixels
        .chunks(4)
        .filter(|p| dist(p) as f64 >= 0.85 * far)
    {
        for k in 0..3 {
            sum[k] += p[k] as f64;
        }
        n += 1.0;
    }
    sum.map(|v| v / n.max(1.0))
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.png"))
}

fn out_dir() -> Option<PathBuf> {
    std::env::var_os("UI_PAINT_GOLDEN_OUT").map(PathBuf::from)
}

#[test]
fn golden_lists_match_the_host_painter() {
    let gpu = OffscreenGpu::new().expect("an offscreen GPU adapter (no window needed)");
    let mut painter = gpu.painter(FontSet::bundled().expect("bundled fonts"));
    let mut failures = Vec::new();
    for case in golden::all().expect("golden lists") {
        let list = decode_v4(&case.bytes).expect("decode");
        let (image, stats) = gpu
            .render(&mut painter, &list, [0.0, 0.0, 0.0, 1.0])
            .expect("paint");
        assert!(stats.vertices > 0, "{}: painted nothing", case.name);
        let reference = RgbaImage::load_png(&fixture(case.name)).expect("reference png");
        if let Some(dir) = out_dir() {
            std::fs::create_dir_all(&dir).unwrap();
            image
                .save_png(&dir.join(format!("{}.wgpu.png", case.name)))
                .unwrap();
            let mut delta = image.clone();
            for (o, (a, b)) in delta
                .pixels
                .chunks_mut(4)
                .zip(image.pixels.chunks(4).zip(reference.pixels.chunks(4)))
            {
                for k in 0..3 {
                    o[k] = a[k].abs_diff(b[k]).saturating_mul(4);
                }
                o[3] = 255;
            }
            delta
                .save_png(&dir.join(format!("{}.diff.png", case.name)))
                .unwrap();
        }
        let d = diff(&image, &reference, GEOMETRY_TOLERANCE).expect("same size");
        let s = ssim(&image, &reference).unwrap();
        let bg = reference.at(reference.width - 1, reference.height - 1);
        let bg = [bg[0], bg[1], bg[2]];
        let ink = ink_mass(&image, bg) / ink_mass(&reference, bg).max(1e-9);
        println!(
            "GOLDEN {}: max {} mean {:.3} over-tol {}/{} ssim {:.4} ink {:.3}",
            case.name, d.max, d.mean, d.over, d.pixels, s, ink
        );
        if !case.has_text {
            if d.over > GEOMETRY_EDGE_BUDGET {
                failures.push(format!("{}: {} pixels over tolerance", case.name, d.over));
            }
            continue;
        }
        // Outside the text bands every pixel must match like geometry.
        let bands = text_bands(&case);
        let in_band = |y: u32| bands.iter().any(|(a, b)| (*a..*b).contains(&y));
        let mut outside = 0;
        for y in (0..reference.height).filter(|y| !in_band(*y)) {
            for x in 0..reference.width {
                let (a, b) = (image.at(x, y), reference.at(x, y));
                if (0..3).any(|k| a[k].abs_diff(b[k]) > GEOMETRY_TOLERANCE) {
                    outside += 1;
                }
            }
        }
        if outside > GEOMETRY_EDGE_BUDGET {
            failures.push(format!(
                "{}: {outside} non-text pixels over tolerance",
                case.name
            ));
        }
        // Inside each band: ink placement, extent and weight.
        for (y0, y1) in bands {
            let ours = image.crop(0, y0, image.width, y1 - y0);
            let host = reference.crop(0, y0, reference.width, y1 - y0);
            let (Some(o), Some(r)) = (
                ink_box(&ours, bg, INK_THRESHOLD),
                ink_box(&host, bg, INK_THRESHOLD),
            ) else {
                failures.push(format!("{}: band {y0}..{y1} has no text ink", case.name));
                continue;
            };
            let width_err =
                ((o[2] - o[0]) as f64 - (r[2] - r[0]) as f64).abs() / (r[2] - r[0]) as f64;
            let weight = ink_mass(&ours, bg) / ink_mass(&host, bg).max(1e-9);
            println!(
                "  band {y0}..{y1}: ink box ours {o:?} host {r:?} width err {:.2}% weight {weight:.3}",
                width_err * 100.0
            );
            if o[0].abs_diff(r[0]) > 1 || o[1].abs_diff(r[1]) > 1 || o[3].abs_diff(r[3]) > 1 {
                failures.push(format!(
                    "{}: band {y0}..{y1} ink placed at {o:?}, host {r:?}",
                    case.name
                ));
            }
            if width_err > TEXT_WIDTH_ERR {
                failures.push(format!(
                    "{}: band {y0}..{y1} width error {:.2}%",
                    case.name,
                    width_err * 100.0
                ));
            }
            let (co, cr) = (ink_colour(&ours, bg), ink_colour(&host, bg));
            if (0..3).any(|k| (co[k] - cr[k]).abs() > TEXT_COLOUR_TOLERANCE) {
                failures.push(format!(
                    "{}: band {y0}..{y1} ink colour {co:?}, host {cr:?}",
                    case.name
                ));
            }
            if !(TEXT_INK_RATIO.0..=TEXT_INK_RATIO.1).contains(&weight) {
                failures.push(format!(
                    "{}: band {y0}..{y1} ink ratio {weight:.3}",
                    case.name
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "golden mismatches:\n{}",
        failures.join("\n")
    );
}

/// Row ranges (top-down, half-open) that hold text in each golden list.
fn text_bands(case: &golden::GoldenList) -> Vec<(u32, u32)> {
    match case.name {
        // 11 px text on baseline 8 of a 26 px bar: rows 3..22 from the top.
        "statusbar" => vec![(3, 22)],
        "text_light" | "text_dark" => (0..golden::SPIKE_SIZES.len() as u32)
            .map(|i| (i * golden::SPIKE_ROW, (i + 1) * golden::SPIKE_ROW))
            .collect(),
        _ => Vec::new(),
    }
}
