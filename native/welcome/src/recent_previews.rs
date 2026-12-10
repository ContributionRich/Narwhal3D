// SPDX-License-Identifier: GPL-3.0-or-later

//! Recent-file thumbnails: the preview image stored inside each `.narwhal`/`.3dm`.
//!
//! The document core's bounded reader decodes previews off the UI thread; textures are
//! cached per file version (path, length, modification time), so a re-saved file shows
//! its new preview. A file without one keeps the placeholder tile, labelled with its
//! format and "No preview".

use eframe::egui;
use narwhal_document_core::preview;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::SystemTime;

/// OURS: previews are scaled to fit this side before they become textures.
pub const TILE_PREVIEW_SIDE: u32 = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileVersion {
    length: u64,
    modified: Option<SystemTime>,
}

fn version_of(path: &Path) -> Option<FileVersion> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileVersion {
        length: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

enum Slot {
    Loading,
    Ready(egui::TextureHandle),
    Missing,
}

/// What a Recent tile can show right now.
pub enum Preview<'a> {
    Loading,
    Ready(&'a egui::TextureHandle),
    Missing,
}

type Loaded = (PathBuf, Option<FileVersion>, Option<egui::ColorImage>);

pub struct RecentPreviews {
    slots: HashMap<PathBuf, (Option<FileVersion>, Slot)>,
    sender: Sender<Loaded>,
    results: Receiver<Loaded>,
}

impl Default for RecentPreviews {
    fn default() -> Self {
        let (sender, results) = mpsc::channel();
        Self {
            slots: HashMap::new(),
            sender,
            results,
        }
    }
}

/// The stored preview of `path`, scaled for a tile, or None when it has none.
pub fn load_image(path: &Path) -> Option<egui::ColorImage> {
    let image = preview::read_preview(path).ok().flatten()?;
    let image = preview::fit(&image, TILE_PREVIEW_SIDE);
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [image.width as usize, image.height as usize],
        &image.pixels,
    ))
}

impl RecentPreviews {
    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((path, version, image)) = self.results.try_recv() {
            let Some((current, slot)) = self.slots.get_mut(&path) else {
                continue;
            };
            if *current != version {
                continue; // a newer read of a re-saved file is already pending
            }
            *slot = match image {
                Some(image) => Slot::Ready(ctx.load_texture(
                    format!("recent-preview:{}", path.display()),
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                None => Slot::Missing,
            };
        }
    }

    /// The tile state for `path`; starts a background read for a new or changed file.
    pub fn get(&mut self, ctx: &egui::Context, path: &Path) -> Preview<'_> {
        self.poll(ctx);
        let version = version_of(path);
        let stale = self
            .slots
            .get(path)
            .is_none_or(|(known, _)| *known != version);
        if stale {
            self.slots
                .insert(path.to_path_buf(), (version.clone(), Slot::Loading));
            let (sender, ctx, path) = (self.sender.clone(), ctx.clone(), path.to_path_buf());
            std::thread::spawn(move || {
                let image = load_image(&path);
                if sender.send((path, version, image)).is_ok() {
                    ctx.request_repaint();
                }
            });
        }
        match &self.slots[path].1 {
            Slot::Loading => Preview::Loading,
            Slot::Ready(texture) => Preview::Ready(texture),
            Slot::Missing => Preview::Missing,
        }
    }
}

/// The placeholder text of a tile without a preview image.
pub fn placeholder_label(path: &Path, missing: bool) -> String {
    let kind = match path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("narwhal") => "NARWHAL",
        Some("3dm") => "3DM",
        _ => "MODEL",
    };
    if missing {
        format!("{kind}\nNo preview")
    } else {
        kind.to_string()
    }
}

/// Colours of a Recent tile.
pub struct TileStyle {
    pub fill: egui::Color32,
    pub text: egui::Color32,
    pub border: egui::Color32,
}

/// OURS: corner radius of a Recent tile, shared by its frame and its clipped preview.
pub const TILE_CORNER_RADIUS: u8 = 8;

/// The centred part of an image of `image` pixels that covers a `tile` exactly
/// (like CSS `object-fit: cover`), as a UV rectangle. Never letterboxes.
pub fn cover_uv(image: [usize; 2], tile: egui::Vec2) -> egui::Rect {
    let image_aspect = image[0].max(1) as f32 / image[1].max(1) as f32;
    let tile_aspect = tile.x.max(1.0) / tile.y.max(1.0);
    let (width, height) = if image_aspect > tile_aspect {
        (tile_aspect / image_aspect, 1.0)
    } else {
        (1.0, image_aspect / tile_aspect)
    };
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), egui::vec2(width, height))
}

/// Show a Recent tile. A stored preview fills the whole rounded square, edge to edge,
/// clipped to its corners; a file without one shows the labelled placeholder button.
pub fn show_tile(
    ui: &mut egui::Ui,
    preview: Preview<'_>,
    path: &Path,
    size: egui::Vec2,
    style: &TileStyle,
) -> egui::Response {
    let Preview::Ready(texture) = preview else {
        return ui.add(tile_button(preview, path, size, style));
    };
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, TILE_CORNER_RADIUS, style.fill);
        egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
            .uv(cover_uv(texture.size(), rect.size()))
            .corner_radius(TILE_CORNER_RADIUS)
            .paint_at(ui, rect);
        let stroke = if response.hovered() {
            ui.visuals().widgets.hovered.bg_stroke
        } else {
            egui::Stroke::new(1.0, style.border)
        };
        ui.painter()
            .rect_stroke(rect, TILE_CORNER_RADIUS, stroke, egui::StrokeKind::Inside);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The clickable tile: the stored preview when there is one, else the labelled placeholder.
pub fn tile_button<'a>(
    preview: Preview<'a>,
    path: &Path,
    size: egui::Vec2,
    style: &TileStyle,
) -> egui::Button<'a> {
    let button = match preview {
        Preview::Ready(texture) => egui::Button::image(
            egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
                .max_size(size - egui::vec2(8.0, 8.0))
                .maintain_aspect_ratio(true),
        ),
        other => egui::Button::new(
            egui::RichText::new(placeholder_label(path, matches!(other, Preview::Missing)))
                .size(10.0)
                .strong()
                .color(style.text),
        ),
    };
    button
        .fill(style.fill)
        .stroke(egui::Stroke::new(1.0, style.border))
        .corner_radius(TILE_CORNER_RADIUS)
        .min_size(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A version-8 archive (header, properties table, end mark) whose 24x16 preview,
    /// stored by the document core, has pixel (x, y) = (7x, 11y, x^y).
    fn previewed_archive(path: &Path) {
        let mut table = 0xA000_0026u32.to_le_bytes().to_vec();
        table.extend_from_slice(&1u64.to_le_bytes());
        table.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        table.extend_from_slice(&0u64.to_le_bytes());
        let mut bytes = b"3D Geometry File Format       80".to_vec();
        bytes.extend_from_slice(&0x1000_0014u32.to_le_bytes());
        bytes.extend_from_slice(&(table.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&table);
        let total = bytes.len() as u64 + 20;
        bytes.extend_from_slice(&0x0000_7FFFu32.to_le_bytes());
        bytes.extend_from_slice(&8u64.to_le_bytes());
        bytes.extend_from_slice(&total.to_le_bytes());
        std::fs::write(path, bytes).unwrap();
        let mut pixels = Vec::new();
        for y in 0..16u32 {
            for x in 0..24u32 {
                pixels.extend_from_slice(&[(x * 7) as u8, (y * 11) as u8, (x ^ y) as u8, 255]);
            }
        }
        let image = narwhal_document_core::png::Rgba::new(24, 16, pixels).unwrap();
        preview::embed_preview(path, &image).unwrap();
    }

    fn scratch(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "narwhal-welcome-previews-{}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn settle<'a>(
        previews: &'a mut RecentPreviews,
        ctx: &egui::Context,
        path: &Path,
    ) -> Preview<'a> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while matches!(previews.get(ctx, path), Preview::Loading) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        previews.get(ctx, path)
    }

    fn texture_meshes(ctx: &egui::Context, preview: Preview<'_>, path: &Path) -> (usize, String) {
        let style = TileStyle {
            fill: egui::Color32::GRAY,
            text: egui::Color32::BLACK,
            border: egui::Color32::DARK_GRAY,
        };
        let mut button = Some(tile_button(preview, path, egui::vec2(160.0, 78.0), &style));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.add(button.take().unwrap());
        });
        output.textures_delta.clear(); // a headless test has no renderer to upload to
        let mut meshes = 0;
        let mut text = String::new();
        for clipped in output.shapes {
            // Images are painted as texture-brushed rects; text uses the font atlas.
            if clipped.shape.texture_id() != egui::TextureId::default() {
                meshes += 1;
            }
            if let egui::Shape::Text(shape) = &clipped.shape {
                text.push_str(shape.galley.text());
            }
        }
        (meshes, text)
    }

    #[test]
    fn placeholder_names_the_format() {
        assert_eq!(
            placeholder_label(Path::new("/a/Part.narwhal"), false),
            "NARWHAL"
        );
        assert_eq!(
            placeholder_label(Path::new("/a/Part.3DM"), true),
            "3DM\nNo preview"
        );
        assert_eq!(
            placeholder_label(Path::new("/a/Part"), true),
            "MODEL\nNo preview"
        );
    }

    #[test]
    fn stored_previews_load_and_files_without_one_stay_placeholders() {
        let root = scratch("load");
        let golden = root.join("golden.3dm");
        previewed_archive(&golden);
        let image = load_image(&golden).unwrap();
        assert_eq!(image.size, [24, 16]);
        assert_eq!(image.pixels[0], egui::Color32::from_rgb(0, 0, 0));
        assert_eq!(image.pixels[24 + 1], egui::Color32::from_rgb(7, 11, 0));
        let text = root.join("notes.3dm");
        std::fs::write(&text, b"not a model").unwrap();
        assert!(load_image(&text).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tiles_draw_the_preview_texture_and_reload_a_resaved_file() {
        let root = scratch("tiles");
        let ctx = egui::Context::default();
        let mut previews = RecentPreviews::default();
        let model = root.join("model.3dm");
        previewed_archive(&model);
        let Preview::Ready(texture) = settle(&mut previews, &ctx, &model) else {
            panic!("the stored preview must load");
        };
        assert_eq!(texture.size(), [24, 16]);
        let (meshes, _) = texture_meshes(&ctx, settle(&mut previews, &ctx, &model), &model);
        assert_eq!(meshes, 1, "a tile with a preview draws its texture");

        // The same path re-saved without a preview: the tile falls back to the placeholder.
        std::fs::write(
            &model,
            b"3D Geometry File Format        2 and not much else",
        )
        .unwrap();
        assert!(matches!(
            settle(&mut previews, &ctx, &model),
            Preview::Missing
        ));
        let (meshes, text) = texture_meshes(&ctx, settle(&mut previews, &ctx, &model), &model);
        assert_eq!(meshes, 0);
        assert!(
            text.contains("3DM") && text.contains("No preview"),
            "{text}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A preview like the ones Save stores: Library grid background, 256x144.
    fn tile_preview_archive(path: &Path) {
        let (width, height) = (256u32, 144u32);
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let inside = (90..166).contains(&x) && (30..114).contains(&y);
                pixels.extend_from_slice(if inside {
                    &[120, 120, 120, 255]
                } else {
                    &[0, 0, 0, 0]
                });
            }
        }
        previewed_archive(path);
        let image = narwhal_document_core::png::Rgba::new(width, height, pixels).unwrap();
        preview::embed_preview(path, &preview::over_tile_background(&image)).unwrap();
    }

    fn cross(a: egui::Vec2, b: egui::Vec2) -> f32 {
        a.x * b.y - a.y * b.x
    }

    /// CPU raster of the tile's tessellated output (solid colours + the preview texture,
    /// sampled nearest), so the real widget can be measured and saved as a PNG headless.
    fn raster_tile(
        ctx: &egui::Context,
        image: &egui::ColorImage,
        path: &Path,
        previews: &mut RecentPreviews,
        size: egui::Vec2,
    ) -> (Vec<[u8; 4]>, usize, usize) {
        let style = TileStyle {
            fill: egui::Color32::from_rgb(40, 40, 40),
            text: egui::Color32::WHITE,
            border: egui::Color32::from_rgb(90, 90, 90),
        };
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                size + egui::vec2(20.0, 20.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let preview = previews.get(ui.ctx(), path);
            show_tile(ui, preview, path, size, &style);
        });
        output.textures_delta.clear(); // no GPU: textures are sampled from `image` below
        let (w, h) = ((size.x + 20.0) as usize, (size.y + 20.0) as usize);
        let mut canvas = vec![[255u8, 0, 255, 255]; w * h]; // magenta: anything unpainted
        for clipped in ctx.tessellate(output.shapes, 1.0) {
            let egui::epaint::Primitive::Mesh(mesh) = clipped.primitive else {
                continue;
            };
            let textured = mesh.texture_id != egui::TextureId::default();
            for tri in mesh.indices.chunks(3) {
                let v = [
                    &mesh.vertices[tri[0] as usize],
                    &mesh.vertices[tri[1] as usize],
                    &mesh.vertices[tri[2] as usize],
                ];
                let area = cross(v[1].pos - v[0].pos, v[2].pos - v[0].pos);
                if area.abs() < 1e-6 {
                    continue;
                }
                let (x0, x1) = (
                    v.iter()
                        .map(|p| p.pos.x)
                        .fold(f32::MAX, f32::min)
                        .floor()
                        .max(0.0) as usize,
                    v.iter()
                        .map(|p| p.pos.x)
                        .fold(f32::MIN, f32::max)
                        .ceil()
                        .min(w as f32) as usize,
                );
                let (y0, y1) = (
                    v.iter()
                        .map(|p| p.pos.y)
                        .fold(f32::MAX, f32::min)
                        .floor()
                        .max(0.0) as usize,
                    v.iter()
                        .map(|p| p.pos.y)
                        .fold(f32::MIN, f32::max)
                        .ceil()
                        .min(h as f32) as usize,
                );
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
                        let b0 = cross(v[2].pos - v[1].pos, p - v[1].pos) / area;
                        let b1 = cross(v[0].pos - v[2].pos, p - v[2].pos) / area;
                        let b2 = 1.0 - b0 - b1;
                        if b0 < 0.0 || b1 < 0.0 || b2 < 0.0 {
                            continue;
                        }
                        let colour =
                            |i: usize| -> [f32; 4] { v[i].color.to_array().map(f32::from) };
                        let mut c = [0f32; 4];
                        for (k, value) in c.iter_mut().enumerate() {
                            *value = colour(0)[k] * b0 + colour(1)[k] * b1 + colour(2)[k] * b2;
                        }
                        if textured {
                            let uv = v[0].uv.to_vec2() * b0
                                + v[1].uv.to_vec2() * b1
                                + v[2].uv.to_vec2() * b2;
                            let tx =
                                ((uv.x * image.size[0] as f32) as usize).min(image.size[0] - 1);
                            let ty =
                                ((uv.y * image.size[1] as f32) as usize).min(image.size[1] - 1);
                            let t = image.pixels[ty * image.size[0] + tx].to_array();
                            for k in 0..4 {
                                c[k] = c[k] * f32::from(t[k]) / 255.0;
                            }
                        }
                        // premultiplied "over"
                        let dst = &mut canvas[y * w + x];
                        let a = c[3] / 255.0;
                        for k in 0..3 {
                            dst[k] =
                                (c[k] + f32::from(dst[k]) * (1.0 - a)).round().min(255.0) as u8;
                        }
                    }
                }
            }
        }
        (canvas, w, h)
    }

    #[test]
    fn a_stored_preview_fills_the_rounded_tile_with_the_library_grid() {
        let root = scratch("fill");
        let ctx = egui::Context::default();
        let mut previews = RecentPreviews::default();
        let model = root.join("model.3dm");
        tile_preview_archive(&model);
        assert!(matches!(
            settle(&mut previews, &ctx, &model),
            Preview::Ready(_)
        ));
        let image = load_image(&model).unwrap();
        let size = egui::vec2(136.0, 78.0);
        let (canvas, w, _h) = raster_tile(&ctx, &image, &model, &mut previews, size);
        if let Ok(out) = std::env::var("NARWHAL_WELCOME_TILE_PNG") {
            let mut bytes = Vec::new();
            for p in &canvas {
                bytes.extend_from_slice(p);
            }
            let rgba = narwhal_document_core::png::Rgba::new(
                w as u32,
                canvas.len() as u32 / w as u32,
                bytes,
            )
            .unwrap();
            std::fs::write(out, narwhal_document_core::png::encode(&rgba)).unwrap();
        }
        // The tile occupies (0,0)..(136,78) (no panel margin headless). Inside, away from the
        // rounded corners, every pixel must be preview, never tile fill or unpainted.
        let fill = [40u8, 40, 40];
        let tile = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let inner = tile.shrink(TILE_CORNER_RADIUS as f32);
        let mut covered = 0usize;
        let mut total = 0usize;
        let mut grid = 0usize;
        let background = preview::TILE_FILL;
        for y in inner.min.y as usize..inner.max.y as usize {
            for x in tile.min.x as usize + 2..tile.max.x as usize - 2 {
                let p = canvas[y * w + x];
                total += 1;
                let rgb = [p[0], p[1], p[2]];
                if rgb != fill && rgb != [255, 0, 255] {
                    covered += 1;
                }
                if rgb != background
                    && rgb
                        .iter()
                        .zip(background)
                        .all(|(a, b)| a < &b && b - a < 12)
                {
                    grid += 1;
                }
            }
        }
        let coverage = covered as f32 / total as f32;
        let sample = canvas[20 * w + 12];
        assert_eq!(
            [sample[0], sample[1], sample[2]],
            [170, 181, 193],
            "the tile shows the light viewport grey behind the grid"
        );
        assert!(
            coverage > 0.99,
            "preview covers {:.0}% of the tile",
            coverage * 100.0
        );
        assert!(
            grid > 40,
            "the Library grid shows in the tile ({grid} grid pixels)"
        );
        // the image is clipped to the rounded corner: the very corner pixel is not preview
        let corner = canvas[(tile.min.y as usize) * w + tile.min.x as usize];
        assert_ne!(
            [corner[0], corner[1], corner[2]],
            background,
            "corners are rounded off"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cover_uv_crops_instead_of_letterboxing() {
        let uv = cover_uv([256, 144], egui::vec2(136.0, 78.0));
        assert!((uv.width() / uv.height() * 256.0 / 144.0 - 136.0 / 78.0).abs() < 1e-3);
        assert!(uv.width() <= 1.0 && uv.height() <= 1.0 && (uv.center().x - 0.5).abs() < 1e-6);
        let square = cover_uv([256, 256], egui::vec2(136.0, 78.0));
        assert!((square.width() - 1.0).abs() < 1e-6 && square.height() < 0.6);
    }
}
