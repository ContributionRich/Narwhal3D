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
        .corner_radius(8)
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
}
