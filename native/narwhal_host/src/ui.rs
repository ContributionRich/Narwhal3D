// SPDX-License-Identifier: GPL-3.0-or-later
//! The host's UI band below the 3D viewport: the command line (ui_core cmdbar layout,
//! one transcript row above the prompt) and the ui_core status bar along the bottom.
//! Encoded as a ui_core draw list (ABI 4) and painted by
//! `narwhal_ui_paint_wgpu::Painter` after the viewport pass, in the same frame.
//!
//! Live state: the typed line with caret/selection, the transcript, cursor coordinates
//! on the world XY plane, and the Grid Snap / Ortho / Gumball toggles (clicks are
//! decided by ui_core `statusbar::decide_click`).

use crate::camera::Camera;
use crate::cmdline::{CommandLine, Outcome, PROMPT};
use crate::render::Gpu;
use narwhal_ui_core::cmdbar::{self, LayoutParams};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::grid_render::GridSettings;
use narwhal_ui_core::routing::Key;
use narwhal_ui_core::statusbar;
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use narwhal_ui_paint_wgpu::{decode_v4, golden, FontSet, PaintList, Painter};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// OURS: band geometry in physical pixels.
pub const STATUS_H: u32 = 26;
pub const COMMAND_H: u32 = 44;
pub const LINE_H: f64 = 18.0;
pub const PAD_X: f64 = 8.0;
pub const PAD_Y: f64 = 4.0;
pub const FONT_PX: f64 = 12.0;
/// Baseline above a row's bottom edge.
const BASELINE: f64 = 5.0;
pub const THEME: ThemeId = ThemeId::Dark;

pub fn band_height() -> u32 {
    STATUS_H + COMMAND_H
}

/// Height of the 3D viewport in a `height` px frame.
pub fn viewport_height(height: u32) -> u32 {
    height.saturating_sub(band_height()).max(1)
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

/// What a host event did, for the caller to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Redraw,
    /// A command line to execute (the host's command table decides).
    Run(String),
    /// Esc on an empty line.
    Cancel,
}

pub struct HostUi {
    pub cmd: CommandLine,
    state: Map<String, Value>,
    unimplemented: BTreeSet<String>,
}

impl Default for HostUi {
    fn default() -> Self {
        Self::new()
    }
}

impl HostUi {
    pub fn new() -> Self {
        let state = statusbar::screenshot_state()
            .as_object()
            .cloned()
            .unwrap_or_default();
        Self {
            cmd: CommandLine::new(),
            state,
            unimplemented: statusbar::STATUSBAR_UNIMPLEMENTED
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    pub fn flag(&self, key: &str) -> bool {
        match self.state.get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Object(o)) => o.get("on").and_then(Value::as_bool).unwrap_or(false),
            _ => false,
        }
    }

    fn toggle(&mut self, key: &str) {
        let on = !self.flag(key);
        match self.state.get_mut(key) {
            Some(Value::Object(o)) => {
                o.insert("on".into(), Value::Bool(on));
            }
            _ => {
                self.state.insert(key.into(), Value::Bool(on));
            }
        }
    }

    pub fn coordinates(&self) -> Option<[f64; 3]> {
        statusbar::parse_coords(self.state.get("coordinates"))
            .ok()
            .flatten()
            .map(|(x, y, z)| [x, y, z])
    }

    /// Cursor moved to viewport pixel (x, y): the readout shows where the cursor ray
    /// meets the world XY plane, on the grid when Grid Snap is on; off-plane, "-".
    pub fn cursor(&mut self, camera: &Camera, x: f64, y: f64) {
        let inside = (0.0..camera.width).contains(&x) && (0.0..camera.height).contains(&y);
        let hit = inside.then(|| camera.ray(x, y)).and_then(|(o, d)| {
            (d[2].abs() > 1e-12)
                .then(|| -o[2] / d[2])
                .filter(|t| *t > 0.0)
                .map(|t| [o[0] + d[0] * t, o[1] + d[1] * t])
        });
        let value = match hit {
            Some([mut px, mut py]) => {
                if self.flag("grid_snap") {
                    let s = GridSettings::default().spacing;
                    px = (px / s).round() * s;
                    py = (py / s).round() * s;
                }
                // -0.000 reads badly.
                json!([px + 0.0, py + 0.0, 0.0])
            }
            None => Value::Null,
        };
        self.state.insert("coordinates".into(), value);
    }

    /// A key press while the command line has focus (it always does in this host).
    pub fn key(&mut self, key: Key, mods: u32, text: &str) -> Action {
        match self.cmd.key(key, mods, text) {
            Outcome::NotConsumed => Action::None,
            Outcome::Edited => Action::Redraw,
            Outcome::Run(line) => Action::Run(line),
            Outcome::Cancel => Action::Cancel,
        }
    }

    fn cells(&self) -> Vec<Value> {
        statusbar::layout_cells(
            &self.state,
            200.0,
            statusbar::STATUSBAR_UNITS_PER_CHAR,
            &self.unimplemented,
        )
        .unwrap_or_default()
    }

    /// Left click at frame pixel (x, y) in a `height` px frame. True if the band took it.
    pub fn click(&mut self, x: f64, y: f64, height: u32) -> bool {
        let top = height.saturating_sub(band_height()) as f64;
        if y < top {
            return false;
        }
        if y < (height - STATUS_H) as f64 {
            return true; // the command line: it already has focus
        }
        let cells = self.cells();
        let spans = golden::statusbar_spans(&cells);
        let Some(id) = cells
            .iter()
            .zip(spans)
            .find(|(_, (a, b))| (*a..*b).contains(&x))
            .and_then(|(c, _)| c["id"].as_str().map(str::to_string))
        else {
            return true;
        };
        let d = statusbar::decide_click(&id, false, false, Some("Default"), &self.unimplemented);
        match d["action"].as_str().unwrap_or("none") {
            "toggle_grid_snap" => self.toggle("grid_snap"),
            "toggle_ortho" => self.toggle("ortho"),
            "toggle_gumball" => self.toggle("gumball"),
            "none" => {}
            other => {
                let msg = d["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{other}: not implemented in the native host yet"));
                self.cmd.message(msg);
            }
        }
        true
    }

    /// ABI 4 bytes for a `width` x `height` frame. `measure(text, px)` is the text width
    /// in pixels as the painter shapes it.
    pub fn encode(
        &self,
        width: u32,
        height: u32,
        measure: &mut dyn FnMut(&str, f64) -> f64,
    ) -> Result<Vec<u8>, DrawListError> {
        let mut l = DrawList::new(width, height, 1)?;
        let w = width as f64;
        golden::draw_statusbar(&mut l, THEME, &self.cells(), w, 0.0, STATUS_H as f64)?;

        let y0 = STATUS_H as f64;
        let prompt_w = measure(&format!("{PROMPT} "), FONT_PX);
        let input_x = PAD_X + prompt_w;
        let caret_x = measure(&self.cmd.prefix(self.cmd.caret()), FONT_PX);
        let sel = self.cmd.selection();
        let (sx0, sx1) = sel.map_or((0.0, 0.0), |(a, b)| {
            (
                measure(&self.cmd.prefix(a), FONT_PX),
                measure(&self.cmd.prefix(b), FONT_PX),
            )
        });
        let mut flags = cmdbar::REQ_INPUT_ACTIVE;
        if sel.is_some() {
            flags |= cmdbar::REQ_HAS_SELECTION;
        }
        let params = LayoutParams {
            flags,
            width: w,
            height: COMMAND_H as f64,
            scale: 1.0,
            line_h: LINE_H,
            pad_x: PAD_X,
            pad_y: PAD_Y,
            history_count: self.cmd.transcript().len() as u64,
            prompt_x_offset: prompt_w,
            input_x,
            selection_x0: sx0,
            selection_x1: sx1,
            caret_x,
            ..Default::default()
        };
        let snap = cmdbar::build_snapshot(0, &params, &[], &[]);
        let at = |r: [f64; 4]| [r[0], r[1] + y0, r[2], r[3] + y0];
        for item in &snap.items {
            let r = at(item.rect);
            match item.kind {
                cmdbar::ITEM_BACKGROUND => {
                    l.rect(r, token("CONSOLE_BG"))?;
                    l.rect([0.0, r[3] - 1.0, w, r[3]], token("CONSOLE_BORDER"))?;
                }
                cmdbar::ITEM_HISTORY_ROW => {
                    let line = &self.cmd.transcript()[item.index as usize];
                    l.text(
                        r[0],
                        r[1] + BASELINE,
                        FONT_PX,
                        0,
                        token("CONSOLE_TEXT"),
                        line.as_bytes(),
                    )?;
                }
                cmdbar::ITEM_PROMPT_LINE => {
                    let base = r[1] + BASELINE;
                    l.text(r[0], base, FONT_PX, 0, token("PROMPT"), PROMPT.as_bytes())?;
                    let text = self.cmd.text();
                    l.text(
                        input_x,
                        base,
                        FONT_PX,
                        0,
                        token("CONSOLE_INPUT"),
                        text.as_bytes(),
                    )?;
                }
                cmdbar::ITEM_SELECTION_RECT => l.rect(r, token("ACCENT_SOFT"))?,
                cmdbar::ITEM_CARET_RECT => l.rect(r, token("CONSOLE_INPUT"))?,
                _ => {}
            }
        }
        l.finish()
    }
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

    pub fn list(&mut self, ui: &HostUi, width: u32, height: u32) -> Result<PaintList, String> {
        let painter = &mut self.painter;
        let mut measure = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
        let bytes = ui
            .encode(width, height, &mut measure)
            .map_err(|e| format!("ui draw list: {e:?}"))?;
        decode_v4(&bytes).map_err(|e| format!("ui decode: {e:?}"))
    }

    /// Paints into `view` (`width` x `height`, the painter's format), loading what the
    /// viewport pass left there.
    pub fn paint(
        &mut self,
        gpu: &Gpu,
        ui: &HostUi,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let list = self.list(ui, width, height)?;
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        self.painter
            .paint(&gpu.device, &gpu.queue, &mut enc, view, &list, None)
            .map_err(|e| format!("ui paint: {e:?}"))?;
        gpu.queue.submit([enc.finish()]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(c: &Camera, p: [f64; 3]) -> (f64, f64) {
        let m = c.view_projection();
        let v = [p[0], p[1], p[2], 1.0];
        let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * v[k]).sum::<f64>();
        let w = row(3);
        (
            (row(0) / w + 1.0) * c.width / 2.0,
            (1.0 - row(1) / w) * c.height / 2.0,
        )
    }

    fn camera() -> Camera {
        let mut c = Camera::new(640.0, viewport_height(400) as f64);
        c.zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 5.0]);
        c
    }

    #[test]
    fn cursor_reads_the_world_xy_point_under_it() {
        let c = camera();
        let mut ui = HostUi::new();
        let (x, y) = project(&c, [3.25, -1.5, 0.0]);
        ui.cursor(&c, x, y);
        let p = ui.coordinates().expect("on the plane");
        assert!(
            (p[0] - 3.25).abs() < 1e-6 && (p[1] + 1.5).abs() < 1e-6,
            "{p:?}"
        );
        // Below the viewport (in the band): no readout.
        ui.cursor(&c, x, c.height + 5.0);
        assert_eq!(ui.coordinates(), None);
    }

    fn pane_x(ui: &HostUi, id: &str) -> f64 {
        let cells = ui.cells();
        let spans = golden::statusbar_spans(&cells);
        let k = cells.iter().position(|c| c["id"] == id).unwrap();
        (spans[k].0 + spans[k].1) / 2.0
    }

    #[test]
    fn status_pane_clicks_toggle_and_grid_snap_rounds_the_readout() {
        let c = camera();
        let mut ui = HostUi::new();
        let status_y = 400.0 - STATUS_H as f64 / 2.0;
        assert!(!ui.flag("grid_snap"));
        assert!(ui.click(pane_x(&ui, "grid_snap"), status_y, 400));
        assert!(ui.flag("grid_snap"));
        let (x, y) = project(&c, [3.4, -1.6, 0.0]);
        ui.cursor(&c, x, y);
        assert_eq!(ui.coordinates(), Some([3.0, -2.0, 0.0]));
        assert!(ui.click(pane_x(&ui, "ortho"), status_y, 400));
        assert!(ui.flag("ortho"));
        assert!(ui.flag("gumball"));
        assert!(ui.click(pane_x(&ui, "gumball"), status_y, 400));
        assert!(!ui.flag("gumball"));
        // An unimplemented pane says so on the command line.
        assert!(ui.click(pane_x(&ui, "smarttrack"), status_y, 400));
        assert!(ui
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("not implemented"));
        // Above the band the click belongs to the viewport.
        assert!(!ui.click(100.0, 100.0, 400));
    }
}
