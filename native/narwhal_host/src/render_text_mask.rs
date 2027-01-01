// SPDX-License-Identifier: GPL-3.0-or-later
//! The masks behind annotation text (TextMask, #1839): a flat rectangle over what is drawn
//! at and behind the text, then the text again on top of it.
//!
//! OURS: they are painted after the pane's scene and grid and tested against its depth, so a
//! mask covers the lines in its own plane (a dimension's line, a hatch, the grid) and all
//! behind it, and nothing in front. An object higher in the draw order stays on the mask.
//! A Rendered pane draws no annotation text, so no mask either.
use super::*;
use crate::linetype::OwnerStyle;

/// One mask, in world coordinates ([`crate::document::TextMask`]).
#[derive(Clone, Debug, PartialEq)]
pub struct MaskedText {
    pub object: u32,
    pub corners: [P3; 4],
    /// None: the pane's background.
    pub color: Option<[u8; 3]>,
    pub strokes: Vec<Vec<P3>>,
    /// The text's colour in a shaded and in a wireframe pane.
    pub ink: [[f32; 4]; 2],
    /// The text's line width and dashes, as the annotation's own lines have them.
    pub style: OwnerStyle,
    /// It moves with a Gumball drag of the selection.
    pub selected: bool,
}

#[derive(Default)]
pub(super) struct TextMasks {
    /// Lowest in the draw order first.
    items: Vec<MaskedText>,
    /// Per item: the far end of its depth range, and whether some object ranks higher.
    depth: Vec<(f32, bool)>,
}

/// A pane's masks, ready to draw: per mask its fill's and its text's vertices.
pub(super) struct PaneMasks {
    fill: Buffer,
    text: Buffer,
    /// The text as plain lines, for the line modes.
    ink: Option<Buffer>,
    /// The text's lines in the pane's mode (Monochrome's lose their colour).
    monochrome: bool,
    runs: Vec<Run>,
}

struct Run {
    first_fill: u32,
    text: std::ops::Range<u32>,
    far: f32,
    below_others: bool,
}

/// The order to paint `items` in, seen along `forward`: farther planes first, and within a
/// plane as given (the draw order).
fn paint_order(items: &[MaskedText], forward: P3) -> Vec<usize> {
    struct Plane {
        origin: P3,
        normal: P3,
        depth: f64,
        items: Vec<usize>,
    }
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let sub = |a: P3, b: P3| [0, 1, 2].map(|k| a[k] - b[k]);
    let mut planes: Vec<Plane> = Vec::new();
    for (k, item) in items.iter().enumerate() {
        let [a, b, _, d] = item.corners;
        let (u, v) = (sub(b, a), sub(d, a));
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let l = dot(n, n).sqrt();
        let n = n.map(|c| if l > 0.0 { c / l } else { 0.0 });
        let near = 1e-6 * (dot(u, u) + dot(v, v)).sqrt();
        let depth = item.corners.iter().map(|c| dot(*c, forward)).sum::<f64>() / 4.0;
        let same = planes.iter_mut().find(|p| {
            let on = |c: &P3| dot(sub(*c, p.origin), p.normal).abs() <= near;
            item.corners.iter().all(on)
        });
        match same {
            Some(p) => {
                // The mean depth of its masks.
                let count = p.items.len() as f64;
                p.depth = (p.depth * count + depth) / (count + 1.0);
                p.items.push(k);
            }
            None => planes.push(Plane {
                origin: a,
                normal: n,
                depth,
                items: vec![k],
            }),
        }
    }
    planes.sort_by(|p, q| q.depth.total_cmp(&p.depth));
    planes.into_iter().flat_map(|p| p.items).collect()
}

impl Renderer {
    /// The masked annotation texts (after the scene upload, whose origin they share), lowest
    /// in the draw order first. `ranks`: as for the scene ([`UploadInput::ranks`]).
    pub fn set_text_masks(&mut self, items: Vec<MaskedText>, ranks: &[u32]) {
        let top = ranks.iter().copied().max().unwrap_or(0);
        let step = depth_step(top);
        let depth = (items.iter())
            .map(|i| {
                let rank = ranks.get(i.object as usize).copied().unwrap_or(0);
                // Half a rank nearer than the annotation's own lines.
                (1.0 - (rank as f32 + 0.5) * step, rank < top)
            })
            .collect();
        self.text_masks = TextMasks { items, depth };
    }

    pub(super) fn pane_masks(
        &self,
        device: &wgpu::Device,
        cam: &Camera,
        mode: Mode,
    ) -> Option<PaneMasks> {
        let masks = &self.text_masks;
        if masks.items.is_empty() || mode == Mode::Rendered {
            return None;
        }
        let moved = |item: &MaskedText, p: P3| match &self.moving {
            Some(m) if item.selected => crate::geom::apply(m, p),
            _ => p,
        };
        // Captured over a plain grey (transparent background), the masks are that grey too.
        let background = (self.backdrop.get())
            .map_or(pane_background(mode), |grey| [grey, grey, grey, 1.0])
            .map(|v| v as f32);
        let (mut fill, mut runs) = (Vec::new(), Vec::new());
        let (mut wires, mut colors) = (Wires::default(), Vec::new());
        let mut styles = WireStyles::default();
        wires.offsets.push(0);
        let mut at = 0;
        for k in paint_order(&masks.items, cam.forward()) {
            let item = &masks.items[k];
            let color = item.color.map_or(background, |c| {
                let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
                [r, g, b, 1.0]
            });
            let first_fill = fill.len() as u32;
            for c in [0, 1, 2, 0, 2, 3] {
                fill.push(Vertex {
                    pos: f32v(moved(item, item.corners[c]), self.origin),
                    normal: [0.0; 3],
                    color,
                    render: rgba8(color),
                    exempt: 0,
                });
            }
            let first = at;
            for s in &item.strokes {
                wires.points.extend(s.iter().map(|p| moved(item, *p)));
                wires.offsets.push(wires.points.len() as u64);
                wires.owner.push(colors.len() as u32);
                at += 6 * s.len().saturating_sub(1) as u32;
            }
            styles.per_object.push(item.style);
            colors.push(item.ink[usize::from(mode == Mode::Wireframe)]);
            let (far, below_others) = masks.depth[k];
            runs.push(Run {
                first_fill,
                text: first..at,
                far,
                below_others,
            });
        }
        let lines = mode.line_style().is_some();
        Some(PaneMasks {
            fill: upload_on(device, &fill)?,
            text: upload_on(
                device,
                &aa_wire_vertices_where(&wires, &colors, self.origin, &styles, &[], |_| true),
            )?,
            ink: lines
                .then(|| upload_on(device, &wire_vertices(&wires, &colors, self.origin)))
                .flatten(),
            monochrome: mode == Mode::Monochrome,
            runs,
        })
    }

    /// Each mask, then its text on it.
    pub(super) fn draw_text_masks(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: [f32; 4],
        style: Option<LineStyle>,
        masks: &PaneMasks,
    ) {
        let [x, y, w, h] = view;
        for run in &masks.runs {
            pass.set_viewport(x, y, w, h, 0.0, run.far);
            // Wide lines in the mask's plane lie a little before it where the view is
            // slanted. The lift that covers them would also cover objects drawn on top.
            pass.set_pipeline(if run.below_others {
                &self.shadow_pipeline
            } else {
                &self.mask_pipeline
            });
            pass.set_vertex_buffer(0, masks.fill.buffer.slice(..));
            pass.draw(run.first_fill..run.first_fill + 6, 0..1);
            match (style, &masks.ink) {
                (Some(style), Some(ink)) => {
                    pass.set_pipeline(&self.ink);
                    pass.set_vertex_buffer(0, ink.buffer.slice(..));
                    for &(dx, dy) in style.offsets {
                        pass.set_viewport(x + dx, y + dy, w, h, 0.0, run.far);
                        // Two vertices a segment here, six there.
                        pass.draw(run.text.start / 3..run.text.end / 3, 0..1);
                    }
                }
                _ => {
                    pass.set_pipeline(if masks.monochrome {
                        &self.lines_mono
                    } else {
                        &self.lines
                    });
                    pass.set_vertex_buffer(0, masks.text.buffer.slice(..));
                    pass.draw(run.text.clone(), 0..1);
                }
            }
        }
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
    }
}

#[cfg(test)]
#[path = "render_text_mask_tests.rs"]
mod tests;
