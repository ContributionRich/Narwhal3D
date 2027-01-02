// SPDX-License-Identifier: GPL-3.0-or-later
//! A layout page shown in a viewport (#1778): its sheet, and each detail on it drawn through
//! the detail's own camera and cut off at its border. The viewport keeps its model camera
//! underneath; when a command changes that camera the model is shown again.
//!
//! OURS: the details draw in the viewport's display mode, without grid and gradient, on
//! the page's paper. Later details cover earlier ones.
use crate::app::named_view::rotation_of;
use crate::camera::{Camera, LENS_MM, SENSOR_MM, VIEWPORT_ZOOM};
use crate::render::{paper, PageWindow, Renderer};
use crate::{Scene, View};
use narwhal_host_document as hd;

/// The part of a viewport that the page does not fill when it is fitted.
const MARGIN: f64 = 0.05;
/// How far a page can be zoomed, in pixels per millimetre.
const ZOOM: [f64; 2] = [1e-3, 1e3];
const SHEET_BORDER: [f64; 4] = [0.35, 0.35, 0.35, 1.0];

/// A page in a viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct PageView {
    pub id: hd::Id,
    pub name: String,
    pub size_mm: [f64; 2],
    pub details: Vec<(hd::Id, hd::details::Detail)>,
    /// The point of the page in the middle of the viewport, and pixels per millimetre.
    /// `None`: the whole page, also after the viewport's size changes.
    place: Option<([f64; 2], f64)>,
    /// The model camera when the page was shown.
    model: Camera,
    /// The document's revision the page was read at.
    revision: u64,
}

fn same_look(a: &Camera, b: &Camera) -> bool {
    (a.target, a.rotation, a.distance) == (b.target, b.rotation, b.distance)
        && (a.parallel, a.lens) == (b.parallel, b.lens)
}

/// `a` and `b` in common, in whole pixels; `None` when that is nothing.
fn common(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let low = [0, 1].map(|k| a[k].max(b[k]).round());
    let high = [0, 1].map(|k| (a[k] + a[k + 2]).min(b[k] + b[k + 2]).round());
    let size = [high[0] - low[0], high[1] - low[1]];
    (size[0] >= 1.0 && size[1] >= 1.0).then_some([low[0], low[1], size[0], size[1]])
}

/// `rect` with one more pixel on each side.
fn bordered([x, y, w, h]: [f64; 4]) -> [f64; 4] {
    [x - 1.0, y - 1.0, w + 2.0, h + 2.0]
}

impl PageView {
    fn read(doc: &hd::Document, id: hd::Id, model: Camera) -> Option<Self> {
        let page = doc.layouts().iter().find(|p| p.id == id)?;
        Some(PageView {
            id,
            name: page.name.clone(),
            size_mm: page.size_mm,
            details: doc.details(id),
            place: None,
            model,
            revision: doc.revision(),
        })
    }

    fn placed(&self, pane: &Camera) -> ([f64; 2], f64) {
        self.place.unwrap_or_else(|| {
            let room = 1.0 - 2.0 * MARGIN;
            let [w, h] = self.size_mm;
            let scale = (pane.width / w).min(pane.height / h) * room;
            ([w / 2.0, h / 2.0], scale)
        })
    }

    /// The point of the page, in millimetres from its lower left corner, at a pixel.
    pub fn at(&self, pane: &Camera, x: f64, y: f64) -> [f64; 2] {
        let (mid, scale) = self.placed(pane);
        [
            mid[0] + (x - pane.x0 - pane.width / 2.0) / scale,
            mid[1] - (y - pane.y0 - pane.height / 2.0) / scale,
        ]
    }

    /// The pixel of a point of the page.
    pub fn pixel(&self, pane: &Camera, p: [f64; 2]) -> (f64, f64) {
        let (mid, scale) = self.placed(pane);
        (
            pane.x0 + pane.width / 2.0 + (p[0] - mid[0]) * scale,
            pane.y0 + pane.height / 2.0 - (p[1] - mid[1]) * scale,
        )
    }

    /// Moves the page with the pointer.
    pub fn pan(&mut self, pane: &Camera, dx: f64, dy: f64) {
        let (mid, scale) = self.placed(pane);
        self.place = Some(([mid[0] - dx / scale, mid[1] + dy / scale], scale));
    }

    /// Makes the page `factor` times as large around a pixel.
    pub fn zoom(&mut self, pane: &Camera, x: f64, y: f64, factor: f64) {
        let fixed = self.at(pane, x, y);
        let (mid, scale) = self.placed(pane);
        let new = (scale * factor).clamp(ZOOM[0], ZOOM[1]);
        let k = scale / new;
        let mid = [0, 1].map(|i| fixed[i] + (mid[i] - fixed[i]) * k);
        self.place = Some((mid, new));
    }

    /// Pixels (x, y, width, height) of left, bottom, right and top on the page.
    pub fn pixels(&self, pane: &Camera, [l, b, r, t]: [f64; 4]) -> [f64; 4] {
        let (x0, y0) = self.pixel(pane, [l, t]);
        let (x1, y1) = self.pixel(pane, [r, b]);
        [x0, y0, x1 - x0, y1 - y0]
    }

    /// The camera of each detail, its rectangle the detail's on the screen.
    fn cameras(&self, pane: &Camera) -> Vec<(hd::Id, Camera, [f64; 2])> {
        let all = self.details.iter();
        all.filter_map(|(id, d)| {
            let (camera, shift) = detail_camera(&d.view, self.pixels(pane, d.rect_mm))?;
            Some((*id, camera, shift))
        })
        .collect()
    }
}

/// A camera that shows what `from` shows in `rect` (pixels), and how many pixels right and
/// down its picture then has to move: a perspective frustum may be one-sided.
fn detail_camera(from: &hd::NamedView, rect: [f64; 4]) -> Option<(Camera, [f64; 2])> {
    let [x0, y0, width, height] = rect;
    let mut c = Camera::new(width, height);
    (c.x0, c.y0) = (x0, y0);
    c.rotation = rotation_of(from.direction, from.up)?;
    c.parallel = from.parallel;
    let [left, right, bottom, top, near, _] = from.frustum;
    let (mid_x, mid_y) = ((left + right) / 2.0, (bottom + top) / 2.0);
    // Pixels per unit of the frustum's width.
    let scale = width / (right - left);
    (scale.is_finite() && scale > 0.0).then_some(())?;
    let forward = c.forward();
    let depth = (0..3)
        .map(|k| (from.target[k] - from.location[k]) * forward[k])
        .sum::<f64>();
    let side = c.region().2;
    let mut shift = [0.0; 2];
    let mut eye = from.location;
    if c.parallel {
        c.lens = LENS_MM;
        c.distance = side * LENS_MM / (VIEWPORT_ZOOM * SENSOR_MM * scale);
        let [x, y, _] = c.view_axes();
        eye = [0, 1, 2].map(|k| eye[k] + x[k] * mid_x + y[k] * mid_y);
        c.target = [0, 1, 2].map(|k| eye[k] + forward[k] * depth);
    } else {
        (near > 0.0).then_some(())?;
        let focal = near * scale;
        c.lens = VIEWPORT_ZOOM * SENSOR_MM * focal / side;
        if depth > 1e-9 {
            c.distance = depth;
        }
        c.target = [0, 1, 2].map(|k| eye[k] + forward[k] * c.distance);
        shift = [-mid_x * scale, mid_y * scale];
    }
    let good = c.target.iter().all(|v| v.is_finite()) && c.distance > 0.0 && c.lens > 0.0;
    good.then_some((c, shift))
}

/// The part `rect` of what `camera` draws in its own rectangle, its picture `shift` pixels
/// further right and down.
fn window(camera: &Camera, rect: [f64; 4], shift: [f64; 2]) -> PageWindow {
    // The camera keeps the middle of its picture a little off its rectangle's middle.
    let (dx, dy, _) = camera.region();
    let middle = [
        camera.x0 + camera.width / 2.0 - dx + shift[0],
        camera.y0 + camera.height / 2.0 - dy + shift[1],
    ];
    let [x, y, w, h] = rect;
    PageWindow {
        rect,
        clip: [
            [camera.width / w, 2.0 * (middle[0] - x) / w - 1.0],
            [camera.height / h, 1.0 - 2.0 * (middle[1] - y) / h],
        ],
    }
}

/// How a viewport's picture is put into its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Put {
    /// The first of a picture: the whole target is cleared.
    First,
    /// A further one in a cleared target.
    Next,
    /// Over the picture that is there.
    Again,
}

impl View {
    /// The page this viewport shows.
    pub fn page(&self) -> Option<&PageView> {
        let page = self.page.as_deref();
        page.filter(|p| same_look(&p.model, &self.camera))
    }

    pub fn page_mut(&mut self) -> Option<&mut PageView> {
        let camera = &self.camera;
        let page = self.page.as_deref_mut();
        page.filter(|p| same_look(&p.model, camera))
    }

    /// Shows the layout page `id` of `doc`. False: it has no such page.
    pub fn show_page(&mut self, doc: &hd::Document, id: hd::Id) -> bool {
        self.page = PageView::read(doc, id, self.camera).map(Box::new);
        self.page.is_some()
    }

    /// Shows the model again; the name of the page that was shown.
    pub fn hide_page(&mut self) -> Option<String> {
        let name = self.page().map(|p| p.name.clone());
        self.page = None;
        name
    }
}

impl Scene {
    /// The visible views that show the model.
    pub fn model_views(&self) -> Vec<usize> {
        let mut shown = self.visible_views();
        shown.retain(|&k| self.views[k].page().is_none());
        shown
    }

    /// The visible view under a pixel, also one that shows a page.
    pub fn pane_at(&self, x: f64, y: f64) -> Option<usize> {
        let mut shown = self.visible_views().into_iter();
        shown.find(|&k| self.views[k].camera.contains(x, y))
    }

    /// The cameras the model is drawn through: the views' and the details' on shown pages.
    /// Never empty.
    pub fn drawn_cameras(&self) -> Vec<Camera> {
        let mut out = Vec::new();
        for k in self.visible_views() {
            let v = &self.views[k];
            match v.page() {
                Some(p) => out.extend(p.cameras(&v.camera).into_iter().map(|c| c.1)),
                None => out.push(v.camera),
            }
        }
        if out.is_empty() {
            out.push(self.views[self.active].camera);
        }
        out
    }

    /// Brings the shown pages up to date with `doc`; the model returns where a page is gone
    /// or the camera under it has changed.
    pub fn refresh_pages(&mut self, doc: &hd::Document) {
        for v in &mut self.views {
            let Some(old) = v.page.as_deref() else {
                continue;
            };
            let there = doc.layouts().iter().any(|p| p.id == old.id);
            if !there || v.page().is_none() {
                v.page = None;
            } else if old.revision != doc.revision() {
                let new = PageView::read(doc, old.id, old.model);
                let place = old.place;
                v.page = new.map(|p| Box::new(PageView { place, ..p }));
            }
        }
    }

    /// Draws view `k` into `pane`'s rectangle: the view's own camera, or that camera with the
    /// size of another picture.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_pane(
        &self,
        dev: &crate::Gpu,
        renderer: &Renderer,
        k: usize,
        pane: &Camera,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        put: Put,
    ) {
        let v = &self.views[k];
        renderer.flat_shade.set(v.flat);
        renderer.shade_selected.set(v.shade_selected);
        let Some(page) = v.page() else {
            self.view_extras(renderer, k);
            renderer.gradient.set(self.gradient.colors());
            renderer.z_buffer.set(v.z_buffer);
            let (mode, grid) = (v.pane_mode(), v.grid_render());
            if put == Put::Again {
                renderer.redraw_view_grid(dev, pane, mode, grid, target, depth);
            } else {
                let clear = put == Put::First;
                renderer.draw_view_grid(dev, pane, mode, grid, target, depth, clear);
            }
            return;
        };
        renderer.gradient.set(None);
        renderer.z_buffer.set(false);
        let mut page = page.clone();
        if let Some((_, scale)) = &mut page.place {
            let c = &v.camera;
            *scale *= (pane.width / c.width).min(pane.height / c.height);
        }
        let all = [pane.x0, pane.y0, pane.width, pane.height];
        let fill = |rect, color, clear| {
            if let Some(r) = common(rect, all) {
                renderer.fill_rect(dev, r, color, target, depth, clear);
            }
        };
        let around = renderer.backdrop.get();
        let around = around.map_or(crate::render::background(), |g| [g, g, g, 1.0]);
        fill(all, around, put == Put::First);
        let sheet = page.pixels(pane, [0.0, 0.0, page.size_mm[0], page.size_mm[1]]);
        fill(bordered(sheet), SHEET_BORDER, false);
        fill(sheet, paper(), false);
        let grid = narwhal_ui_core::grid_render::GridSettings {
            show_grid: false,
            show_axes: false,
            ..v.grid_render()
        };
        for (id, camera, shift) in page.cameras(pane) {
            let rect = [camera.x0, camera.y0, camera.width, camera.height];
            fill(bordered(rect), crate::ui::token("WIRE"), false);
            let Some(shown) = common(rect, all) else {
                continue;
            };
            renderer.fill_rect(dev, shown, paper(), target, depth, false);
            let (clips, mask) = crate::special::clip_slots_of(&self.doc, &[id.0]);
            renderer.set_view_extras(&clips, mask, &self.doc.lights);
            renderer.window.set(Some(window(&camera, shown, shift)));
            renderer.draw_view_grid(dev, &camera, v.pane_mode(), grid, target, depth, false);
            renderer.window.set(None);
        }
    }
}

/// [`detail_camera`], for the command's tests.
#[cfg(test)]
pub(crate) fn tests_camera(from: &hd::NamedView, rect: [f64; 4]) -> Option<(Camera, [f64; 2])> {
    detail_camera(from, rect)
}
