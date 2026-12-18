// SPDX-License-Identifier: GPL-3.0-or-later
//! Prototype native host (stage 1): reads a document through openNURBS, draws it with
//! wgpu (grid, shaded, wireframe), navigates with the app's navigation rules and picks
//! objects with the selection core. Display data only: the document's exact NURBS
//! geometry is never replaced by the meshes and polylines drawn here.

pub mod app;
pub mod camera;
pub mod cmdline;
pub mod commands;
pub mod document;
pub mod edit;
pub mod exact;
pub mod geom;
pub mod pick;
pub mod render;
pub mod snap;
pub mod tess;
pub mod ui;

use camera::Camera;
use document::Document;
use render::{Gpu, Mode, Renderer};
use tess::{Shaded, Wires};

/// A loaded document with its display data and view.
pub struct Scene {
    pub doc: Document,
    pub shaded: Shaded,
    pub wires: Wires,
    pub camera: Camera,
    /// Selected object indices (sorted, unique).
    pub selected: Vec<u32>,
    /// Display data of exact OCCT solids at the current view scale.
    pub exact: exact::Cache,
    wire_ppu: f64,
}

/// OURS (the app's `should_retessellate` idea): rebuild wires when the on-screen scale
/// changes by more than this factor.
pub const WIRE_REBUILD_FACTOR: f64 = 1.5;

/// OURS: the scale exact solids are first tessellated at, only to find the extents.
const BOOTSTRAP_UNITS_PER_PIXEL: f64 = 1.0;

impl Scene {
    pub fn new(doc: Document, width: f64, height: f64) -> Self {
        let mut exact = exact::Cache::default();
        exact.update(&doc, BOOTSTRAP_UNITS_PER_PIXEL);
        let mut camera = Camera::new(width, height);
        // Coarse display first: its bounds fit the view and bound the exact scale.
        let wires = tess::wires(&doc, 0.0, &exact);
        let shaded = tess::shade(&doc, &exact);
        if let Some((lo, hi)) = tess::bounds(&shaded, &wires) {
            camera.zoom_extents(lo, hi);
        }
        let mut scene = Self {
            shaded,
            wires,
            doc,
            camera,
            selected: Vec::new(),
            exact,
            wire_ppu: 0.0,
        };
        scene.retessellate();
        scene
    }

    /// The conservative exact-solid display scale for the current view.
    fn exact_units_per_pixel(&self) -> f64 {
        match tess::bounds(&self.shaded, &self.wires) {
            Some((lo, hi)) => exact::units_per_pixel(&self.camera, lo, hi),
            None => 1.0 / self.camera.pixels_per_unit(),
        }
    }

    fn retessellate(&mut self) {
        let upp = self.exact_units_per_pixel();
        self.exact.update(&self.doc, upp);
        self.shaded = tess::shade(&self.doc, &self.exact);
        let ppu = self.camera.pixels_per_unit();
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
        let ppu = self.camera.pixels_per_unit();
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

    pub fn upload(&self, gpu: &Gpu, renderer: &mut Renderer) {
        renderer.set_scene(
            gpu,
            self.centre(),
            &self.shaded,
            &self.colors(renderer.mode, false),
        );
        renderer.set_wires(gpu, &self.wires, &self.colors(renderer.mode, true));
    }

    pub fn pick(&self, x: f64, y: f64) -> Option<pick::Pick> {
        pick::pick(&self.camera, &self.shaded, &self.wires, x, y)
    }
}
