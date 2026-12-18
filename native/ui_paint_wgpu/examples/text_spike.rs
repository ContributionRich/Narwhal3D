//! Text-quality spike: the host painter's text (reference PNGs in tests/golden) against
//! (i) cosmic-text + swash through glyphon, fractional layout; (ii) the same with
//! cosmic-text metrics hinting (whole-pixel advances); (iii) ab_glyph (the rasteriser
//! egui/epaint uses), CPU raster with kerning. Same font file (Inter), same sizes.
//!
//!   cargo run --example text_spike -- <out dir>
//!
//! Prints one row per (theme, size, variant): SSIM, mean absolute difference, ink width
//! difference (px) and ink-mass ratio, and writes every rendering to <out dir>.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use glyphon::{Attrs, Buffer, Family, Metrics, Shaping};
use narwhal_ui_core::theme::ThemeId;
use narwhal_ui_paint_wgpu::golden::{self, SPIKE_ROW, SPIKE_SIZES, SPIKE_TEXT};
use narwhal_ui_paint_wgpu::image::{diff, ink_box, ink_mass, ssim};
use narwhal_ui_paint_wgpu::{decode_v4, FontSet, OffscreenGpu, PaintOp, RgbaImage};
use std::path::PathBuf;

fn ab_glyph_render(list: &narwhal_ui_paint_wgpu::PaintList, ttf: &[u8]) -> RgbaImage {
    let font = FontRef::try_from_slice(ttf).expect("ttf");
    let (w, h) = (list.width, list.height);
    let mut img = RgbaImage {
        width: w,
        height: h,
        pixels: vec![0; (w * h * 4) as usize],
    };
    for op in &list.ops {
        match op {
            PaintOp::Rect { rect, color } => {
                let q = |v: f32| (v * 255.0).round() as u8;
                for y in (h as f32 - rect[3]).max(0.0) as u32..(h as f32 - rect[1]) as u32 {
                    for x in rect[0] as u32..(rect[2] as u32).min(w) {
                        let i = ((y * w + x) * 4) as usize;
                        img.pixels[i..i + 4].copy_from_slice(&[
                            q(color[0]),
                            q(color[1]),
                            q(color[2]),
                            255,
                        ]);
                    }
                }
            }
            PaintOp::Text {
                x,
                y,
                size,
                color,
                text,
                ..
            } => {
                let scale =
                    PxScale::from(*size * font.height_unscaled() / font.units_per_em().unwrap());
                let scaled = font.as_scaled(scale);
                let baseline = h as f32 - *y;
                let mut pen = *x;
                let mut previous = None;
                for ch in text.chars() {
                    let id = font.glyph_id(ch);
                    if let Some(p) = previous {
                        pen += scaled.kern(p, id);
                    }
                    let glyph = id.with_scale_and_position(scale, ab_glyph::point(pen, baseline));
                    if let Some(outline) = font.outline_glyph(glyph) {
                        let b = outline.px_bounds();
                        outline.draw(|gx, gy, c| {
                            let (px, py) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                            if px < 0 || py < 0 || px >= w as i32 || py >= h as i32 {
                                return;
                            }
                            let i = ((py as u32 * w + px as u32) * 4) as usize;
                            for (k, channel) in color.iter().take(3).enumerate() {
                                let dst = img.pixels[i + k] as f32;
                                let src = channel * 255.0;
                                img.pixels[i + k] = (dst + (src - dst) * c.min(1.0)).round() as u8;
                            }
                        });
                    }
                    pen += scaled.h_advance(id);
                    previous = Some(id);
                }
            }
            _ => {}
        }
    }
    img
}

/// Pen position after each character (cosmic-text layout), like BLF prefix widths.
fn cosmic_prefixes(fonts: &mut FontSet, size: f32, hinting: bool) -> Vec<f32> {
    let family = fonts.family(0).unwrap().to_owned();
    let system = fonts.font_system();
    let mut buffer = Buffer::new(system, Metrics::new(size, size * 1.25));
    buffer.set_size(None, None);
    buffer.set_hinting(if hinting {
        glyphon::cosmic_text::Hinting::Enabled
    } else {
        glyphon::cosmic_text::Hinting::Disabled
    });
    buffer.set_text(
        SPIKE_TEXT,
        &Attrs::new().family(Family::Name(&family)),
        Shaping::Advanced,
        None,
    );
    buffer.shape_until_scroll(system, false);
    let run = buffer.layout_runs().next().unwrap();
    run.glyphs.iter().map(|g| g.x + g.w).collect()
}

fn ab_glyph_prefixes(ttf: &[u8], size: f32) -> Vec<f32> {
    let font = FontRef::try_from_slice(ttf).unwrap();
    let scaled = font.as_scaled(PxScale::from(
        size * font.height_unscaled() / font.units_per_em().unwrap(),
    ));
    let (mut pen, mut prev, mut out) = (0.0, None, Vec::new());
    for ch in SPIKE_TEXT.chars() {
        let id = font.glyph_id(ch);
        if let Some(p) = prev {
            pen += scaled.kern(p, id);
        }
        pen += scaled.h_advance(id);
        out.push(pen);
        prev = Some(id);
    }
    out
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("output directory"));
    std::fs::create_dir_all(&out).unwrap();
    let golden_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let ttf = wuff::decompress_woff2(narwhal_ui_paint_wgpu::fonts::INTER_WOFF2).expect("woff2");
    let gpu = OffscreenGpu::new().expect("offscreen adapter");
    println!(
        "adapter: {} ({:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend
    );
    let blf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(golden_dir.join("blf_prefix_widths.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(blf["text"].as_str(), Some(SPIKE_TEXT));
    println!("advances vs host BLF prefix widths (px): size variant mean|err| max|err| total");
    for size in SPIKE_SIZES {
        let host: Vec<f64> = blf["widths"][format!("{size}")]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let mut fonts = FontSet::bundled().unwrap();
        for (name, ours) in [
            (
                "cosmic-swash",
                cosmic_prefixes(&mut fonts, size as f32, false),
            ),
            (
                "cosmic-swash-hinted",
                cosmic_prefixes(&mut fonts, size as f32, true),
            ),
            ("ab_glyph", ab_glyph_prefixes(&ttf, size as f32)),
        ] {
            let errs: Vec<f64> = host
                .iter()
                .zip(&ours)
                .map(|(h, o)| (*o as f64 - h).abs())
                .collect();
            println!(
                "  {size:4} {name:20} {:6.2} {:6.2} {:+7.2}",
                errs.iter().sum::<f64>() / errs.len() as f64,
                errs.iter().cloned().fold(0.0, f64::max),
                *ours.last().unwrap() as f64 - host.last().unwrap()
            );
        }
    }
    println!("theme  size variant              ssim    mean   ink_w_diff  ink_mass_ratio");
    for theme in [ThemeId::Light, ThemeId::Dark] {
        let case = golden::text_sizes(theme).unwrap();
        let list = decode_v4(&case.bytes).unwrap();
        let reference =
            RgbaImage::load_png(&golden_dir.join(format!("{}.png", case.name))).unwrap();
        let mut variants: Vec<(&str, RgbaImage)> = Vec::new();
        for (name, hinting) in [("cosmic-swash", false), ("cosmic-swash-hinted", true)] {
            let mut painter = gpu.painter(FontSet::bundled().unwrap());
            painter.set_metrics_hinting(hinting);
            let (img, _) = gpu
                .render(&mut painter, &list, [0.0, 0.0, 0.0, 1.0])
                .unwrap();
            variants.push((name, img));
        }
        variants.push(("ab_glyph", ab_glyph_render(&list, &ttf)));
        for (name, img) in &variants {
            img.save_png(&out.join(format!("{}.{name}.png", case.name)))
                .unwrap();
        }
        reference
            .save_png(&out.join(format!("{}.reference.png", case.name)))
            .unwrap();
        let bg = reference.at(reference.width - 1, reference.height - 1);
        let bg = [bg[0], bg[1], bg[2]];
        for (row, size) in SPIKE_SIZES.iter().enumerate() {
            let y = row as u32 * SPIKE_ROW;
            let r = reference.crop(0, y, reference.width, SPIKE_ROW);
            let rbox = ink_box(&r, bg, 24).unwrap();
            for (name, img) in &variants {
                let c = img.crop(0, y, img.width, SPIKE_ROW);
                let d = diff(&c, &r, 0).unwrap();
                let cbox = ink_box(&c, bg, 24).unwrap();
                println!(
                    "{:6} {:4} {:20} {:.4}  {:6.2}  {:+4} px      {:.3}",
                    case.name.trim_start_matches("text_"),
                    size,
                    name,
                    ssim(&c, &r).unwrap(),
                    d.mean,
                    (cbox[2] - cbox[0]) as i64 - (rbox[2] - rbox[0]) as i64,
                    ink_mass(&c, bg) / ink_mass(&r, bg)
                );
            }
        }
    }
}
