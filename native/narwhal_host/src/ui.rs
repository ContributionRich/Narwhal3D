// SPDX-License-Identifier: GPL-3.0-or-later
//! The host's UI band: a ui_core status bar along the bottom edge and a command-line
//! strip above it, encoded as a ui_core draw list (ABI 4) and painted over the
//! viewport by `narwhal_ui_paint_wgpu::Painter` in the same frame.
//!
//! Stage 2 step A: static content (the status bar's canonical screenshot state and an
//! idle `Command:` prompt). Input, history and live status values are not wired yet.

use crate::render::Gpu;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use narwhal_ui_paint_wgpu::{decode_v4, golden, FontSet, PaintList, Painter};

/// OURS: band heights in physical pixels (the status bar matches the golden list).
pub const STATUS_H: u32 = 26;
pub const COMMAND_H: u32 = 28;
pub const THEME: ThemeId = ThemeId::Dark;
/// The idle prompt the strip shows (not an input field yet).
pub const PROMPT: &str = "Command:";

/// Height of the whole band at the bottom of the frame.
pub fn band_height() -> u32 {
    STATUS_H + COMMAND_H
}

pub fn token(name: &str) -> [f64; 4] {
    let c = token_rgb(THEME, name).unwrap_or([255, 0, 255]);
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

/// ABI 4 bytes for a `width` x `height` frame (bottom-left list coordinates).
pub fn encode(width: u32, height: u32) -> Result<Vec<u8>, String> {
    let e = |e: narwhal_ui_core::draw_list::DrawListError| format!("ui draw list: {e:?}");
    let mut l = DrawList::new(width, height, 1).map_err(e)?;
    let w = width as f64;
    let cells = golden::statusbar_cells().map_err(e)?;
    golden::draw_statusbar(&mut l, THEME, &cells, w, 0.0, STATUS_H as f64).map_err(e)?;
    let y0 = STATUS_H as f64;
    let top = y0 + COMMAND_H as f64;
    l.rect([0.0, y0, w, top], token("CONSOLE_BG")).map_err(e)?;
    l.rect([0.0, top - 1.0, w, top], token("CONSOLE_BORDER"))
        .map_err(e)?;
    l.text(8.0, y0 + 9.0, 12.0, 0, token("PROMPT"), PROMPT.as_bytes())
        .map_err(e)?;
    l.finish().map_err(e)
}

pub fn list(width: u32, height: u32) -> Result<PaintList, String> {
    decode_v4(&encode(width, height)?).map_err(|e| format!("ui decode: {e:?}"))
}

/// Paints the UI band over an already rendered frame.
pub struct Overlay {
    painter: Painter,
}

impl Overlay {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Result<Self, String> {
        let fonts = FontSet::bundled().map_err(|e| format!("ui fonts: {e:?}"))?;
        Ok(Self {
            painter: Painter::new(&gpu.device, &gpu.queue, format, fonts),
        })
    }

    /// Paints into `view` (`width` x `height`, the painter's format), loading what the
    /// viewport pass left there.
    pub fn paint(
        &mut self,
        gpu: &Gpu,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let list = list(width, height)?;
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        self.painter
            .paint(&gpu.device, &gpu.queue, &mut enc, view, &list, None)
            .map_err(|e| format!("ui paint: {e:?}"))?;
        gpu.queue.submit([enc.finish()]);
        Ok(())
    }
}
