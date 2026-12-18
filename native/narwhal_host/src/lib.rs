// SPDX-License-Identifier: GPL-3.0-or-later
//! Prototype native host (stage 1): reads a document through openNURBS, draws it with
//! wgpu (grid, shaded, wireframe), navigates with the app's navigation rules and picks
//! objects with the selection core. Display data only: the document's exact NURBS
//! geometry is never replaced by the meshes and polylines drawn here.

pub mod app;
pub mod authority;
pub mod automation;
pub mod buttons;
pub mod camera;
pub mod cmdline;
pub mod commands;
pub mod document;
pub mod edit;
pub mod exact;
pub mod geom;
pub mod gumball;
pub mod layout;
pub mod mouse;
pub mod pick;
pub mod preview;
pub mod render;
pub mod select;
pub mod snap;
pub mod strokefont;
pub mod tess;
pub mod ui;

use camera::Camera;
use document::Document;
use render::{Gpu, Mode, Renderer};
use tess::{Shaded, Wires, P3};

/// A loaded document with its display data and view.
pub struct Scene {
    pub doc: Document,
    pub shaded: Shaded,
    pub wires: Wires,
    /// The viewports, in layout order: Top (top-left), Perspective (top-right), Front
    /// (bottom-left), Right (bottom-right) -- MEASURED `ui._assign_four_views`.
    pub views: Vec<View>,
    /// Index of the active view (commands, navigation and the status bar use it).
    pub active: usize,
    /// Only the active view is shown, filling the viewport area.
    pub maximized: bool,
    /// The viewport area in window pixels: `[x0, y0, width, height]`.
    pub area: [f64; 4],
    /// Selected object indices (sorted, unique).
    pub selected: Vec<u32>,
    /// Display data of exact OCCT solids at the current view scale.
    pub exact: exact::Cache,
    /// Each view's rectangle as fractions of the area ([`layout`]), parallel to `views`.
    pub rects: Vec<layout::Rect>,
    /// A running drag's shaded preview (display only; see [`preview`]).
    pub preview: tess::Shaded,
    /// The preview changed since the renderer last took it.
    pub preview_dirty: bool,
    wire_ppu: f64,
}

/// One viewport: its title and camera (whose `x0, y0, width, height` is its rect).
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub name: String,
    pub camera: Camera,
}

/// OURS: pixels between the four viewports.
pub const VIEW_GAP: f64 = 2.0;

/// The default four views in layout order (MEASURED, see [`Scene::views`]).
pub const FOUR_VIEWS: [&str; 4] = ["Top", "Perspective", "Front", "Right"];

/// OURS (the app's `should_retessellate` idea): rebuild wires when the on-screen scale
/// changes by more than this factor.
pub const WIRE_REBUILD_FACTOR: f64 = 1.5;

/// OURS: the scale exact solids are first tessellated at, only to find the extents.
const BOOTSTRAP_UNITS_PER_PIXEL: f64 = 1.0;

impl Scene {
    pub fn new(doc: Document, width: f64, height: f64) -> Self {
        let mut exact = exact::Cache::default();
        exact.update(&doc, BOOTSTRAP_UNITS_PER_PIXEL);
        // Coarse display first: its bounds fit the views and bound the exact scale.
        let wires = tess::wires(&doc, 0.0, &exact);
        let shaded = tess::shade(&doc, &exact, 0.0);
        let views = FOUR_VIEWS
            .iter()
            .map(|n| View {
                name: n.to_string(),
                camera: Camera::named(n, width, height).expect("a default named view"),
            })
            .collect();
        let mut scene = Self {
            shaded,
            wires,
            doc,
            views,
            active: 1,
            maximized: false,
            area: [0.0, 0.0, width, height],
            selected: Vec::new(),
            preview: Default::default(),
            preview_dirty: false,
            rects: layout::four(),
            exact,
            wire_ppu: 0.0,
        };
        scene.layout_views();
        if let Some((lo, hi)) = tess::bounds(&scene.shaded, &scene.wires) {
            for v in &mut scene.views {
                v.camera.zoom_extents(lo, hi);
            }
        }
        scene.retessellate();
        scene
    }

    pub fn camera(&self) -> &Camera {
        &self.views[self.active].camera
    }

    pub fn camera_mut(&mut self) -> &mut Camera {
        &mut self.views[self.active].camera
    }

    /// The views on screen (all four, or only the active one when maximized).
    pub fn visible_views(&self) -> Vec<usize> {
        if self.maximized {
            vec![self.active]
        } else {
            (0..self.views.len()).collect()
        }
    }

    /// The visible view under window pixel `(x, y)`.
    pub fn view_at(&self, x: f64, y: f64) -> Option<usize> {
        self.visible_views()
            .into_iter()
            .find(|&k| self.views[k].camera.contains(x, y))
    }

    /// Moves the viewport area and re-lays the views out.
    pub fn set_area(&mut self, x0: f64, y0: f64, width: f64, height: f64) {
        self.area = [x0, y0, width.max(1.0), height.max(1.0)];
        self.layout_views();
        self.refresh_wires();
    }

    /// Sizes each view from its layout rectangle ([`Scene::rects`]; internal edges leave
    /// a [`VIEW_GAP`]), or the active view filling the area when maximized.
    pub fn layout_views(&mut self) {
        let [x0, y0, w, h] = self.area;
        let g = VIEW_GAP / 2.0;
        for (k, v) in self.views.iter_mut().enumerate() {
            let c = &mut v.camera;
            if self.maximized {
                (c.x0, c.y0, c.width, c.height) = (x0, y0, w, h);
                continue;
            }
            let r = self.rects.get(k).copied().unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let inset = |f: f64, lo: bool| match (f > 1e-9 && f < 1.0 - 1e-9, lo) {
                (false, _) => 0.0,
                (true, true) => g,
                (true, false) => -g,
            };
            let (l, t) = (
                x0 + r[0] * w + inset(r[0], true),
                y0 + r[1] * h + inset(r[1], true),
            );
            let (rr, b) = (
                x0 + r[2] * w + inset(r[2], false),
                y0 + r[3] * h + inset(r[3], false),
            );
            (c.x0, c.y0, c.width, c.height) = (l, t, (rr - l).max(1.0), (b - t).max(1.0));
        }
    }

    /// SplitViewportHorizontal (`true`) / SplitViewportVertical: the active view splits;
    /// the new half is a copy of it (camera and construction plane) and becomes active.
    pub fn split_view(&mut self, horizontal: bool) -> Result<(), String> {
        if self.maximized {
            self.maximize(false);
        }
        let k = layout::split(&mut self.rects, self.active, horizontal)?;
        let copy = self.views[self.active].clone();
        self.views.push(copy);
        self.active = k;
        self.layout_views();
        self.refresh_wires();
        Ok(())
    }

    /// CloseViewport: the active view closes; a neighbour takes its space and becomes
    /// active.
    pub fn close_view(&mut self) -> Result<(), String> {
        if self.maximized {
            self.maximize(false);
        }
        let k = self.active;
        let before = self.rects.clone();
        layout::close(&mut self.rects, k)?;
        self.views.remove(k);
        // The grown neighbour: the first view whose rectangle changed.
        let grown = (0..self.rects.len())
            .find(|&j| self.rects[j] != before[if j < k { j } else { j + 1 }])
            .unwrap_or(0);
        self.active = grown;
        self.layout_views();
        self.refresh_wires();
        Ok(())
    }

    /// The layout as JSON (OURS): each pane's rectangle, camera and construction plane,
    /// the active pane and whether it is maximized. Saved with the document.
    pub fn layout_json(&self) -> String {
        let views: Vec<serde_json::Value> = self
            .views
            .iter()
            .zip(&self.rects)
            .map(|(v, r)| {
                let c = &v.camera;
                serde_json::json!({"name": v.name, "rect": r, "target": c.target,
                    "rotation": c.rotation, "distance": c.distance, "parallel": c.parallel,
                    "cplane": c.cplane})
            })
            .collect();
        serde_json::json!({"version": 1, "active": self.active, "maximized": self.maximized,
            "views": views})
        .to_string()
    }

    /// Restores a [`Scene::layout_json`] layout. A malformed one changes nothing.
    pub fn restore_layout(&mut self, json: &str) -> Result<(), String> {
        use serde_json::Value;
        let bad = || "viewport layout: unsupported or malformed".to_string();
        let l: Value = serde_json::from_str(json).map_err(|e| format!("viewport layout: {e}"))?;
        let nums = |v: &Value, n: usize| -> Option<Vec<f64>> {
            let a = v.as_array()?;
            (a.len() == n).then(|| a.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())?
        };
        let p3 = |v: &Value| nums(v, 3).map(|n| [n[0], n[1], n[2]]);
        struct V {
            name: String,
            rect: layout::Rect,
            target: P3,
            rotation: [f64; 4],
            distance: f64,
            parallel: bool,
            cplane: [P3; 4],
        }
        let parse = |v: &Value| -> Option<V> {
            let r = nums(&v["rect"], 4)?;
            let q = nums(&v["rotation"], 4)?;
            let cp = v["cplane"].as_array().filter(|a| a.len() == 4)?;
            let rect = [r[0], r[1], r[2], r[3]];
            let ok = rect.iter().all(|x| (0.0..=1.0).contains(x)) && r[0] < r[2] && r[1] < r[3];
            let distance = v["distance"].as_f64().filter(|d| *d > 0.0)?;
            ok.then_some(())?;
            Some(V {
                name: v["name"].as_str()?.to_string(),
                rect,
                target: p3(&v["target"])?,
                rotation: [q[0], q[1], q[2], q[3]],
                distance,
                parallel: v["parallel"].as_bool()?,
                cplane: [p3(&cp[0])?, p3(&cp[1])?, p3(&cp[2])?, p3(&cp[3])?],
            })
        };
        if l["version"].as_u64() != Some(1) {
            return Err(bad());
        }
        let views: Vec<V> = l["views"]
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(parse)
            .collect::<Option<_>>()
            .ok_or_else(bad)?;
        let active = l["active"].as_u64().ok_or_else(bad)? as usize;
        if views.is_empty() || active >= views.len() {
            return Err(bad());
        }
        let l_maximized = l["maximized"].as_bool().unwrap_or(false);
        let (w, h) = (self.area[2], self.area[3]);
        self.views = views
            .iter()
            .map(|v| {
                let mut camera = Camera::named("Perspective", w, h).expect("a named view");
                camera.target = v.target;
                camera.rotation = v.rotation;
                camera.distance = v.distance;
                camera.parallel = v.parallel;
                camera.cplane = v.cplane;
                View {
                    name: v.name.clone(),
                    camera,
                }
            })
            .collect();
        self.rects = views.iter().map(|v| v.rect).collect();
        self.active = active;
        self.maximized = l_maximized;
        self.layout_views();
        self.refresh_wires();
        Ok(())
    }

    /// The default four views (4View after splits or closes).
    pub fn four_views(&mut self) {
        let (w, h) = (self.area[2], self.area[3]);
        self.views = FOUR_VIEWS
            .iter()
            .map(|n| View {
                name: n.to_string(),
                camera: Camera::named(n, w, h).expect("a default named view"),
            })
            .collect();
        self.rects = layout::four();
        self.active = 1;
        self.maximized = false;
        self.layout_views();
        self.refresh_wires();
    }

    /// Finest on-screen scale over the visible views (pixels per world unit).
    fn max_ppu(&self) -> f64 {
        self.visible_views()
            .into_iter()
            .map(|k| self.views[k].camera.pixels_per_unit())
            .fold(0.0, f64::max)
    }

    /// The conservative exact-solid display scale for the current view.
    fn exact_units_per_pixel(&self) -> f64 {
        let bounds = tess::bounds(&self.shaded, &self.wires);
        self.visible_views()
            .into_iter()
            .map(|k| {
                let cam = &self.views[k].camera;
                match bounds {
                    Some((lo, hi)) => exact::units_per_pixel(cam, lo, hi),
                    None => 1.0 / cam.pixels_per_unit(),
                }
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// The wire density to sample at: the last one while the view scale stays within
    /// [`WIRE_REBUILD_FACTOR`] of it (edits keep untouched wires identical), else the
    /// current finest scale.
    fn wire_density(&self) -> f64 {
        let ppu = self.max_ppu();
        let ratio = ppu / self.wire_ppu;
        if (1.0 / WIRE_REBUILD_FACTOR..=WIRE_REBUILD_FACTOR).contains(&ratio) {
            self.wire_ppu
        } else {
            ppu
        }
    }

    fn retessellate(&mut self) {
        let upp = self.exact_units_per_pixel();
        self.exact.update(&self.doc, upp);
        let ppu = self.wire_density();
        self.shaded = tess::shade(&self.doc, &self.exact, crate::exact::TOLERANCE_PX / ppu);
        self.wires = tess::wires(&self.doc, ppu, &self.exact);
        self.wire_ppu = ppu;
    }

    /// Re-tessellates after a document edit (display data only), keeping the view.
    pub fn rebuild(&mut self) {
        self.retessellate();
        // Edits reorder objects (a modified object is re-appended): clear it.
        self.selected.clear();
    }

    /// Re-samples wires (and exact solids) if the view scale moved enough; true when
    /// rebuilt.
    pub fn refresh_wires(&mut self) -> bool {
        let ppu = self.max_ppu();
        let ratio = ppu / self.wire_ppu;
        if !(1.0 / WIRE_REBUILD_FACTOR..=WIRE_REBUILD_FACTOR).contains(&ratio) {
            self.retessellate();
            return true;
        }
        false
    }

    pub fn centre(&self) -> tess::P3 {
        tess::bounds(&self.shaded, &self.wires)
            .map(|(lo, hi)| [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0))
            .unwrap_or([0.0; 3])
    }

    /// Per-object colours: faces use the object colour; wires are dark in shaded mode
    /// (OURS) and the object colour in wireframe; the selection is highlighted.
    pub fn colors(&self, mode: Mode, wires: bool) -> Vec<[f32; 4]> {
        self.doc
            .objects
            .iter()
            .enumerate()
            .map(|(k, o)| {
                if self.selected.contains(&(k as u32)) {
                    return render::SELECTED;
                }
                let c = o.color.map(|v| v as f32 / 255.0);
                // OURS: black (the default layer colour) would shade as a silhouette; faces
                // fall back to a neutral material grey.
                let c = if !wires && c[0] + c[1] + c[2] < 0.15 {
                    [0.8, 0.8, 0.8, 1.0]
                } else {
                    c
                };
                let curve = matches!(o.geometry, document::Geometry::Curve(_));
                if wires && mode == Mode::Shaded && !curve {
                    [0.0, 0.0, 0.0, 1.0]
                } else {
                    c
                }
            })
            .collect()
    }

    /// Draws every visible view (the first clears the target).
    pub fn draw(
        &self,
        gpu: &Gpu,
        renderer: &Renderer,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) {
        for (i, k) in self.visible_views().into_iter().enumerate() {
            renderer.draw_view(gpu, &self.views[k].camera, target, depth, i == 0);
        }
    }

    /// Shows only the active view (`true`) or the four-view layout.
    pub fn maximize(&mut self, on: bool) {
        self.maximized = on;
        self.layout_views();
        self.refresh_wires();
    }

    pub fn upload(&self, gpu: &Gpu, renderer: &mut Renderer) {
        renderer.set_scene(
            gpu,
            self.centre(),
            &self.shaded,
            &self.colors(renderer.mode, false),
        );
        renderer.set_wires(gpu, &self.wires, &self.colors(renderer.mode, true));
        renderer.set_preview(gpu, &self.preview);
    }

    /// Sets the drag preview (empty: none).
    pub fn set_preview(&mut self, preview: tess::Shaded) {
        if !(preview.triangles.is_empty() && self.preview.triangles.is_empty()) {
            self.preview = preview;
            self.preview_dirty = true;
        }
    }

    /// The file preview: the Perspective view (layout slot 1) rendered alone into a
    /// `width` x `height` offscreen frame in display `mode`. RGBA8 rows, top to bottom.
    pub fn thumbnail(&self, gpu: &Gpu, mode: render::Mode, width: u32, height: u32) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, render::FORMAT);
        renderer.mode = mode;
        self.upload(gpu, &mut renderer);
        // The first Perspective view (else the active one).
        let k = self
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap_or(self.active);
        let mut cam = self.views[k].camera;
        cam.x0 = 0.0;
        cam.y0 = 0.0;
        cam.width = width as f64;
        cam.height = height as f64;
        let target = render::Offscreen::new(gpu, width, height);
        renderer.draw_view(gpu, &cam, &target.color_view, &target.depth_view, true);
        target.read(gpu)
    }

    pub fn pick(&self, x: f64, y: f64) -> Option<pick::Pick> {
        let cam = &self.views[self.view_at(x, y).unwrap_or(self.active)].camera;
        pick::pick(cam, &self.shaded, &self.wires, x, y)
    }
}
