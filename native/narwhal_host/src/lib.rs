// SPDX-License-Identifier: GPL-3.0-or-later
//! Prototype native host (stage 1): reads a document through openNURBS, draws it with
//! wgpu (grid, shaded, wireframe), navigates with the app's navigation rules and picks
//! objects with the selection core. Display data only: the document's exact NURBS
//! geometry is never replaced by the meshes and polylines drawn here.

pub mod ai;
pub mod ai_export;
pub mod app;
pub mod authority;
pub mod automation;
pub mod build_features;
pub mod buttons;
#[cfg(feature = "exact")]
pub mod cage_exact;
pub mod camera;
pub mod clip;
pub mod cmdline;
pub mod commands;
mod depth_image;
pub mod document;
pub mod draft;
pub mod edit;
pub mod exact;
#[cfg(all(test, feature = "exact"))]
mod exact_bg_tests;
pub mod file_entry;
pub mod geom;
pub mod gumball;
pub mod help_lines;
#[cfg(all(test, feature = "exact"))]
mod import_fuzz_tests;
pub mod keys;
pub mod layout;
pub mod linetype;
pub mod load_open;
pub mod mouse;
pub mod packaged;
pub mod perf;
pub mod pick;
pub mod pick_index;
pub mod preflight;
pub mod prefs;
pub mod preview;
pub mod render;
pub mod select;
mod shadow;
pub mod snap;
pub mod special;
pub mod strokefont;
pub mod supervised;
pub mod tess;
pub mod ui;
pub mod view_gizmo;
pub mod viewchrome;

use camera::Camera;
use document::Document;
use render::{Gpu, Mode, Renderer};
use tess::{Shaded, Wires, P3};

/// An opened document's display data, built off the event loop
/// ([`Scene::prepare_display`]).
pub struct PreparedDisplay {
    exact: exact::Cache,
    shaded: Shaded,
    wires: Wires,
    ppu: f64,
}

/// A display tessellation made on the display worker ([`Scene::poll_display`]).
pub struct DisplayDone {
    shaded: Shaded,
    wires: Wires,
    ppu: f64,
    /// The `shaded_generation` it was asked for (a later rebuild makes it stale).
    generation: u64,
}

/// A loaded document with its display data and view.
pub struct Scene {
    pub doc: Document,
    /// Shared (Arc): an upload built on the display worker reads them without a copy.
    pub shaded: std::sync::Arc<Shaded>,
    pub wires: std::sync::Arc<Wires>,
    /// The viewports, in layout order: Top (top-left), Perspective (top-right), Front
    /// (bottom-left), Right (bottom-right) -- MEASURED `ui._assign_four_views`.
    pub views: Vec<View>,
    /// Index of the active view (commands, navigation and the status bar use it).
    pub active: usize,
    /// Only the active view is shown, filling the viewport area.
    pub maximized: bool,
    /// The viewport area in window pixels: `[x0, y0, width, height]`.
    pub area: [f64; 4],
    /// GradientView (#1868): the background of the panes that show the theme's.
    pub gradient: render::Gradient,
    /// Selected object indices (sorted, unique).
    pub selected: Vec<u32>,
    /// Objects an earlier step of the running command took (Sweep1's rail at its
    /// cross-section prompt): drawn in the selection colour but NOT in `selected`, so
    /// later steps never take them. Sorted, unique; empty when no command runs.
    /// DERIVED: the reference keeps earlier-prompt picks highlighted until the command ends.
    pub picked: Vec<u32>,
    /// Ids the next `rebuild` selects again (a finished in-place transform or an Undo
    /// keeps its selection, MEASURED parity transform/rotate_mouse 03-04).
    pub keep_after_rebuild: Vec<[u8; 16]>,
    /// Display data of exact OCCT solids at the current view scale.
    pub exact: exact::Cache,
    /// Each view's rectangle as fractions of the area ([`layout`]), parallel to `views`.
    pub rects: Vec<layout::Rect>,
    /// A running drag's shaded preview (display only; see [`preview`]).
    pub preview: preview::TransientPreview,
    pub(crate) picture_preview: Option<preview::PicturePreview>,
    /// DraftAngleAnalysis: the running display-only false-colour analysis.
    pub(crate) draft: Option<std::sync::Arc<draft::Draft>>,
    #[allow(clippy::type_complexity)]
    draft_cache: std::cell::RefCell<
        Option<(
            std::sync::Arc<Shaded>,
            std::sync::Arc<draft::Draft>,
            std::sync::Arc<Vec<Option<[f32; 4]>>>,
        )>,
    >,
    /// The faces picking last asked for in views that draw some objects in another mode
    /// ([`Scene::faces_drawn`]), each with the mesh and the owners they were taken from.
    #[allow(clippy::type_complexity)]
    faces_cache:
        std::cell::RefCell<Vec<(std::sync::Arc<Shaded>, Vec<bool>, std::sync::Arc<Shaded>)>>,
    /// The preview changed since the renderer last took it.
    pub preview_dirty: bool,
    /// Only the preview's matrix changed since the renderer last took it.
    pub preview_matrix_dirty: bool,
    /// Bumped whenever `shaded` is rebuilt (a moved preview retakes its triangles).
    pub shaded_generation: u64,
    /// A full re-upload is needed (the drag-hidden set changed).
    pub upload_dirty: bool,
    /// Per object: its wires' linetype and print width (set by the app from the
    /// document; LinetypeDisplay, PrintDisplay).
    pub wire_styles: std::sync::Arc<linetype::WireStyles>,
    /// Objects a Gumball move drag shows only at their moved position (MEASURED
    /// today's `_gumball_defer`: the object's own display follows the drag, so the
    /// original is not drawn where it was).
    pub drag_hidden: Vec<u32>,
    /// The drag preview draws in the objects' own shaded colours (a Gumball move), not
    /// the preview yellow.
    pub preview_colored: bool,
    wire_ppu: f64,
    /// Tessellates exact solids off the event loop ([`Scene::tessellate_in_background`]).
    exact_worker: Option<exact::Worker>,
    /// Background displays taken but not yet swapped in ([`Scene::poll_exact`]).
    exact_swap_pending: bool,
    /// When the last batch of background displays swapped in.
    pub(crate) exact_swapped: Option<std::time::Instant>,
    /// Batches of background displays swapped in (tests).
    pub exact_swaps: u64,
    /// A Gumball move drag may be drawn by the renderer itself ([`Renderer::set_moving`]):
    /// the live window sets it. Off, the drag hides the selection with an upload and
    /// draws a CPU-moved preview (and the overlay its wires).
    pub gpu_drag: bool,
    /// The renderer draws the running Gumball move (`moving`): the selection is hidden
    /// and moved by it, not by an upload.
    pub drawn_moving: bool,
    /// The running Gumball move's world matrix for the renderer (`drawn_moving`).
    pub moving: Option<[f64; 16]>,
    /// `moving` changed since the renderer last took it.
    pub moving_dirty: bool,
    /// The live window builds uploads (and display re-tessellations) on its display
    /// worker ([`render::BuildWorker`]).
    pub background_builds: bool,
    /// A display re-tessellation (at this wire density) to make on the display worker.
    pub display_wanted: Option<f64>,
    /// One is on the worker now (the next waits for it).
    pub display_in_flight: bool,
    /// The wire density last asked of the worker (None: the current one).
    asked_ppu: Option<f64>,
    /// Shaded meshes and wires built on this thread (tests: none during a zoom or drag).
    pub ui_tessellations: u64,
}

/// One viewport: its title and camera (whose `x0, y0, width, height` is its rect).
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// Which viewport of the document this is (from 1; [`viewport_id`]): it stays the
    /// same while other panes open and close, and is saved with the layout.
    pub id: u64,
    pub name: String,
    pub camera: Camera,
    /// This pane's display mode (the reference application keeps one per viewport).
    pub mode: Mode,
    /// This pane's Grid settings (the Grid / SnapSize commands): the drawn grid and
    /// the grid-snap spacing.
    pub grid: narwhal_ui_core::grid_settings::GridSettings,
    /// LockViewport (#1527): view manipulations are refused in this pane.
    pub locked: bool,
    /// FlatShade (#1756): this pane lights each render-mesh triangle flat (display only).
    pub flat: bool,
    /// ShadeSelected (#1796): a Wireframe pane draws the selected objects shaded.
    pub shade_selected: bool,
    /// AutoAlignCPlane (#1801): this pane's own construction plane, while the selected
    /// object's is shown.
    pub auto_cplane: Option<app::auto_cplane::Over>,
    /// ShowZBuffer (#1863): this pane shows its depth buffer as greys (display only).
    pub z_buffer: bool,
}

impl View {
    /// The number NewViewport (#2018) gave this viewport: the 2 of `Top 2`.
    fn number(&self) -> Option<u64> {
        let (_, number) = self.name.rsplit_once(' ')?;
        number.parse().ok().filter(|n| *n > 1)
    }

    /// OURS (#1617 follow-up): this pane is a Perspective view by role -- its
    /// name (a number after it does not count), not its projection. Its `PERSP`/`ORTHO`
    /// chip only flips the camera between a perspective and a parallel look, so a
    /// parallel Perspective pane keeps its title, its orbiting right drag and its view gizmo.
    pub fn is_perspective_pane(&self) -> bool {
        match self.number() {
            Some(_) => self.name.starts_with("Perspective "),
            None => self.name == "Perspective",
        }
    }

    /// What the pane shows: the camera's label (see `Camera::label`), except that a
    /// Perspective pane stays "Perspective" in its parallel look.
    pub fn label(&self) -> &'static str {
        if self.is_perspective_pane() {
            "Perspective"
        } else {
            self.camera.label()
        }
    }

    /// The pane's title and its tab: [`Self::label`], and its number if it has one.
    pub fn title(&self) -> String {
        match self.number() {
            Some(n) => format!("{} {n}", self.label()),
            None => self.label().into(),
        }
    }

    /// The name follows another view; the number stays.
    pub(crate) fn rename(&mut self, name: &str) {
        self.name = match self.number() {
            Some(n) => format!("{name} {n}"),
            None => name.into(),
        };
    }

    /// What the pane's pixels depend on besides the document and the frame size.
    fn picture_key(&self) -> String {
        format!(
            "{:?}{:?}{:?}{}{}{}",
            self.camera,
            self.pane_mode(),
            self.grid_render(),
            self.flat,
            self.shade_selected,
            self.z_buffer
        )
    }

    /// What the renderer draws this view in.
    pub fn pane_mode(&self) -> render::PaneMode {
        render::PaneMode {
            mode: self.mode,
            view: self.id,
        }
    }

    /// The renderer's grid for this pane (ui.py `_grid_settings_for_area`).
    pub fn grid_render(&self) -> narwhal_ui_core::grid_render::GridSettings {
        let g = &self.grid;
        narwhal_ui_core::grid_render::GridSettings {
            spacing: g.minor_spacing,
            line_count: g.grid_line_count.min(i64::MAX as u64) as i64,
            major_every: g.major_interval.min(i64::MAX as u64) as i64,
            show_grid: g.show_grid,
            show_axes: g.show_grid_axes,
        }
    }
}

/// The viewport id saved for the view `id` ([`View::id`]).
pub fn viewport_id(id: u64) -> narwhal_host_document::Id {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&id.to_le_bytes());
    out[8..].copy_from_slice(b"nwview\x40\x80");
    narwhal_host_document::Id(out)
}

/// The layout file's name for a display mode (OURS).
pub fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Shaded => "shaded",
        Mode::Wireframe => "wireframe",
        Mode::Rendered => "rendered",
        Mode::Ghosted => "ghosted",
        Mode::XRay => "x-ray",
        Mode::Technical => "technical",
        Mode::Pen => "pen",
        Mode::Artistic => "artistic",
        Mode::Monochrome => "monochrome",
    }
}

/// The display mode a [`mode_name`] names.
pub fn mode_named(name: &str) -> Option<Mode> {
    match name {
        "shaded" => Some(Mode::Shaded),
        "wireframe" => Some(Mode::Wireframe),
        "rendered" => Some(Mode::Rendered),
        "ghosted" => Some(Mode::Ghosted),
        "x-ray" => Some(Mode::XRay),
        "technical" => Some(Mode::Technical),
        "pen" => Some(Mode::Pen),
        "artistic" => Some(Mode::Artistic),
        "monochrome" => Some(Mode::Monochrome),
        _ => None,
    }
}

/// MEASURED today's app: pixels between the viewports (see `viewchrome::PANE_GAP`).
pub const VIEW_GAP: f64 = crate::viewchrome::PANE_GAP;
/// Of [`VIEW_GAP`], the whole pixels the pane AFTER a divider gives up (the larger
/// half); the pane before it gives up the rest. A divider is at `x0 - VIEW_GAP_AFTER`
/// of the pane after it.
pub const VIEW_GAP_AFTER: f64 = 3.0;

/// The default four views in layout order (MEASURED, see [`Scene::views`]).
pub const FOUR_VIEWS: [&str; 4] = ["Top", "Perspective", "Front", "Right"];

/// 3View's panes, parallel to [`layout::three`].
pub const THREE_VIEWS: [&str; 3] = ["Top", "Perspective", "Front"];

/// OURS (the app's `should_retessellate` idea): rebuild wires when the on-screen scale
/// changes by more than this factor.
pub const WIRE_REBUILD_FACTOR: f64 = 1.5;

/// OURS: while background exact displays are still arriving, they swap in at most this
/// often (about six frames), so a drag or zoom over a big document keeps its frames.
pub const EXACT_SWAP_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// The display origin (the GPU's f32 coordinates are relative to it) for scene bounds
/// `lo..hi`: their centre snapped to a power-of-two cell about 1/64 of the extent
/// (OURS). A retessellated solid moves the mesh bounds by a tolerance; an exact centre
/// then moved every vertex of every object, so no per-object display data (outline
/// edges) could be reused across uploads.
pub fn display_origin(lo: tess::P3, hi: tess::P3) -> tess::P3 {
    let extent = (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max);
    let centre = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
    if !(extent.is_finite() && extent > 0.0) {
        return centre;
    }
    let cell = (extent / 64.0).log2().ceil().exp2();
    centre.map(|c| (c / cell).round() * cell)
}

/// OURS: the scale exact solids are first tessellated at, only to find the extents.
const BOOTSTRAP_UNITS_PER_PIXEL: f64 = 1.0;

/// Scene extents for initial view and thumbnail framing: display bounds unioned with
/// exact tight bounds (`geom::bounds` via `pure_core`) for curves and points, skipping
/// exact OCCT solid re-measurement during bootstrap.
fn framing_bounds(doc: &Document, shaded: &Shaded, wires: &Wires) -> Option<(P3, P3)> {
    let mut out = tess::bounds(shaded, wires);
    let mut merge = |b: (P3, P3)| {
        out = Some(match out {
            None => b,
            Some((lo, hi)) => (
                [0, 1, 2].map(|i| lo[i].min(b.0[i])),
                [0, 1, 2].map(|i| hi[i].max(b.1[i])),
            ),
        });
    };
    fn walk_non_solid(g: &document::Geometry, merge: &mut impl FnMut((P3, P3))) {
        match g {
            document::Geometry::Curve(_)
            | document::Geometry::Point(_)
            | document::Geometry::Points(_) => {
                if let Some(b) = geom::bounds(g) {
                    merge(b);
                }
            }
            document::Geometry::Instance(parts) => {
                for (p, _) in parts {
                    walk_non_solid(p, merge);
                }
            }
            _ => {}
        }
    }
    for o in &doc.objects {
        walk_non_solid(&o.geometry, &mut merge);
    }
    out
}

/// A black-layer solid's Shaded base colour: Blender's default material grey, linear 0.8 (see [`Scene::colors`]).
pub const SHADED_FACE_GREY: f32 = 231.0 / 255.0;

impl Scene {
    pub fn new(doc: Document, width: f64, height: f64) -> Self {
        let mut exact = exact::Cache::default();
        exact.update(&doc, BOOTSTRAP_UNITS_PER_PIXEL);
        // Coarse display first: its bounds fit the views and bound the exact scale.
        let wires = tess::wires(&doc, 0.0, &exact);
        let shaded = tess::shade(&doc, &exact, 0.0);
        let views = FOUR_VIEWS
            .iter()
            .zip(1..)
            .map(|(n, id)| View {
                id,
                name: n.to_string(),
                camera: Camera::named(n, width, height).expect("a default named view"),
                mode: Mode::Shaded,
                grid: Default::default(),
                locked: false,
                flat: false,
                shade_selected: false,
                auto_cplane: None,
                z_buffer: false,
            })
            .collect();
        let mut scene = Self {
            shaded: std::sync::Arc::new(shaded),
            wires: std::sync::Arc::new(wires),
            doc,
            views,
            active: 1,
            maximized: false,
            area: [0.0, 0.0, width, height],
            selected: Vec::new(),
            picked: Vec::new(),
            keep_after_rebuild: Vec::new(),
            preview: Default::default(),
            picture_preview: None,
            draft: None,
            draft_cache: Default::default(),
            faces_cache: Default::default(),
            preview_dirty: false,
            preview_matrix_dirty: false,
            shaded_generation: 0,
            upload_dirty: false,
            wire_styles: Default::default(),
            drag_hidden: Vec::new(),
            preview_colored: false,
            rects: layout::four(),
            exact,
            wire_ppu: 0.0,
            exact_worker: None,
            exact_swap_pending: false,
            exact_swapped: None,
            exact_swaps: 0,
            gpu_drag: false,
            drawn_moving: false,
            moving: None,
            moving_dirty: false,
            background_builds: false,
            gradient: Default::default(),
            display_wanted: None,
            display_in_flight: false,
            asked_ppu: None,
            ui_tessellations: 0,
        };
        scene.layout_views();
        if let Some((lo, hi)) = framing_bounds(&scene.doc, &scene.shaded, &scene.wires) {
            for v in &mut scene.views {
                v.camera.zoom_extents(lo, hi);
            }
        }
        scene.retessellate();
        scene
    }

    /// Exact camera and standard display id for the .3dm live viewport table.
    pub fn document_views(&self) -> Vec<narwhal_host_document::NamedView> {
        use narwhal_host_document::NamedView;
        self.views
            .iter()
            .map(|v| {
                let c = &v.camera;
                let near = c.distance * 1e-3;
                let far = c.distance * 1e3;
                let half = if c.parallel { c.distance } else { near }
                    * camera::VIEWPORT_ZOOM
                    * camera::SENSOR_MM
                    / (2.0 * camera::LENS_MM);
                let scale = c.width.max(c.height);
                let x = half * c.width / scale;
                let y = half * c.height / scale;
                let mut view = NamedView::new(
                    &v.name,
                    c.parallel,
                    c.eye(),
                    c.forward(),
                    camera::rotate(c.rotation, [0.0, 1.0, 0.0]),
                    [-x, x, -y, y, near, far],
                    c.target,
                );
                view.id = viewport_id(v.id);
                view.display_mode = v.mode.document_id();
                view
            })
            .collect()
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
        // An odd gap splits in whole pixels: the pane before a divider gives up the
        // smaller half, the one after it the larger (no pane starts on half a pixel).
        let g_lo = VIEW_GAP_AFTER;
        let g_hi = VIEW_GAP - g_lo;
        for (k, v) in self.views.iter_mut().enumerate() {
            let c = &mut v.camera;
            if self.maximized {
                (c.x0, c.y0, c.width, c.height) = (x0, y0, w, h);
                continue;
            }
            let r = self.rects.get(k).copied().unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let inset = |f: f64, lo: bool, before: f64, after: f64| match (
                f > 1e-9 && f < 1.0 - 1e-9,
                lo,
            ) {
                (false, _) => 0.0,
                (true, true) => after,
                (true, false) => -before,
            };
            // MEASURED today (1920 x 1048, 2560 x 1348): Blender splits in its own y-up
            // frame, so across a horizontal divider the pane BELOW gives up the smaller
            // half and the one above it the larger (the top pane ends 3 px early).
            let (l, t) = (
                x0 + r[0] * w + inset(r[0], true, g_hi, g_lo),
                y0 + r[1] * h + inset(r[1], true, g_lo, g_hi),
            );
            let (rr, b) = (
                x0 + r[2] * w + inset(r[2], false, g_hi, g_lo),
                y0 + r[3] * h + inset(r[3], false, g_lo, g_hi),
            );
            (c.x0, c.y0, c.width, c.height) = (l, t, (rr - l).max(1.0), (b - t).max(1.0));
        }
    }

    /// An id for a new view: one that no view has and no object has a display mode for.
    fn free_view_id(&self) -> u64 {
        let named = |id: u64| {
            let id = viewport_id(id).0;
            (self.doc.display_modes.values().flatten()).any(|(view, _)| *view == id)
        };
        (1..)
            .find(|&id| self.views.iter().all(|v| v.id != id) && !named(id))
            .expect("fewer views than numbers")
    }

    /// The display modes the objects have of their own (SetObjectDisplayMode): in every
    /// view with one, and in the others. A mode this program does not know draws as the
    /// view's (the file keeps it).
    pub fn own_modes(&self) -> render::OwnModes {
        let mut out = render::OwnModes::default();
        let known = |view: [u8; 16], refs: &[document::ViewMode]| {
            let id = refs.iter().find(|(v, _)| *v == view)?.1;
            (Mode::IMPLEMENTED.into_iter()).find(|m| m.document_id().0 == id)
        };
        let of = |view: Option<[u8; 16]>| -> Vec<Option<Mode>> {
            (self.doc.objects.iter())
                .map(|o| {
                    let refs = self.doc.display_modes.get(&o.id)?;
                    match view.filter(|v| refs.iter().any(|r| r.0 == *v)) {
                        Some(view) => known(view, refs),
                        None => known([0; 16], refs),
                    }
                })
                .collect()
        };
        if self.doc.display_modes.is_empty() {
            return out;
        }
        out.all = of(None);
        for v in &self.views {
            let own = of(Some(viewport_id(v.id).0));
            if own != out.all {
                out.by_view.insert(v.id, own);
            }
        }
        if out.all.iter().all(Option::is_none) && out.by_view.is_empty() {
            out.all.clear();
        }
        out
    }

    /// The faces view `k` draws in the modes `test` accepts (`mode`: the view's own),
    /// None when it draws none: what picking and snapping hit and hide behind.
    pub fn faces_drawn(
        &self,
        k: usize,
        mode: Mode,
        test: fn(Mode) -> bool,
    ) -> Option<std::sync::Arc<tess::Shaded>> {
        let own = self.own_modes();
        let own = self.views.get(k).map_or(&[][..], |v| own.of(v.id));
        let keep: Vec<bool> = own.iter().map(|m| test(m.unwrap_or(mode))).collect();
        if keep.iter().all(|&k| k == test(mode)) {
            return test(mode).then(|| self.shaded.clone());
        }
        let mut cache = self.faces_cache.borrow_mut();
        // The two questions picking asks of one view take turns: both stay.
        if let Some((_, _, faces)) = (cache.iter())
            .find(|(of, kept, _)| std::sync::Arc::ptr_eq(of, &self.shaded) && *kept == keep)
        {
            return Some(faces.clone());
        }
        let faces = std::sync::Arc::new(
            self.shaded
                .of_owners(|o| keep.get(o as usize).copied().unwrap_or_else(|| test(mode))),
        );
        cache.retain(|(of, ..)| std::sync::Arc::ptr_eq(of, &self.shaded));
        if cache.len() > 3 {
            cache.remove(0);
        }
        cache.push((self.shaded.clone(), keep, faces.clone()));
        Some(faces)
    }

    /// SplitViewportHorizontal (`true`) / SplitViewportVertical: the active view splits;
    /// the new half is a copy of it (camera and construction plane) and becomes active.
    pub fn split_view(&mut self, horizontal: bool) -> Result<(), String> {
        let k = layout::split(&mut self.rects, self.active, horizontal)?;
        self.maximized = false;
        let id = self.free_view_id();
        let copy = self.views[self.active].clone();
        self.views.push(View { id, ..copy });
        self.active = k;
        self.layout_views();
        self.refresh_wires();
        Ok(())
    }

    /// NewViewport (#2018): the active view splits along its longer side in pixels (OURS: a
    /// square one side by side). The new view has the first number no other view has in its
    /// name, so that every title stays its own.
    pub fn new_view(&mut self) -> Result<(), String> {
        let r = self.rects[self.active];
        let (wide, tall) = ((r[2] - r[0]) * self.area[2], (r[3] - r[1]) * self.area[3]);
        self.split_view(tall > wide)?;
        let free = (2..)
            .find(|n| self.views.iter().all(|v| v.number() != Some(*n)))
            .expect("fewer views than numbers");
        let new = &mut self.views[self.active];
        new.name = format!("{} {free}", new.label());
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
                serde_json::json!({"id": v.id, "name": v.name, "rect": r, "target": c.target,
                    "rotation": c.rotation, "distance": c.distance, "parallel": c.parallel,
                    "cplane": c.cplane, "mode": mode_name(v.mode)})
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
            id: Option<u64>,
            name: String,
            rect: layout::Rect,
            target: P3,
            rotation: [f64; 4],
            distance: f64,
            parallel: bool,
            cplane: [P3; 4],
            mode: Option<Mode>,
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
                // Absent in layouts saved before views had one: their place then.
                id: v["id"].as_u64(),
                name: v["name"].as_str()?.to_string(),
                rect,
                target: p3(&v["target"])?,
                rotation: [q[0], q[1], q[2], q[3]],
                distance,
                parallel: v["parallel"].as_bool()?,
                cplane: [p3(&cp[0])?, p3(&cp[1])?, p3(&cp[2])?, p3(&cp[3])?],
                // Absent in layouts saved before per-pane modes; an unknown name is malformed.
                mode: match &v["mode"] {
                    Value::Null => None,
                    m => Some(mode_named(m.as_str()?)?),
                },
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
        // Each view its own id: a missing or repeated one makes them the places.
        let mut ids: Vec<u64> = views.iter().filter_map(|v| v.id).collect();
        ids.sort_unstable();
        ids.dedup();
        let own_ids = ids.len() == views.len() && !ids.contains(&0);
        let l_maximized = l["maximized"].as_bool().unwrap_or(false);
        let (w, h) = (self.area[2], self.area[3]);
        let current = self.views[self.active].mode;
        self.views = views
            .iter()
            .zip(1..)
            .map(|(v, place)| {
                let mut camera = Camera::named("Perspective", w, h).expect("a named view");
                camera.target = v.target;
                camera.rotation = v.rotation;
                camera.distance = v.distance;
                camera.parallel = v.parallel;
                camera.cplane = v.cplane;
                View {
                    id: v.id.filter(|_| own_ids).unwrap_or(place),
                    name: v.name.clone(),
                    camera,
                    mode: v.mode.unwrap_or(current),
                    grid: Default::default(),
                    locked: false,
                    flat: false,
                    shade_selected: false,
                    auto_cplane: None,
                    z_buffer: false,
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
        self.arrange(&FOUR_VIEWS, layout::four());
    }

    /// 3View (NEW): Top and Front on the left, Perspective on the right, active.
    pub fn three_views(&mut self) {
        self.arrange(&THREE_VIEWS, layout::three());
    }

    /// Replaces the panes with default named views in `rects`; Perspective is active.
    fn arrange(&mut self, names: &[&str], rects: Vec<layout::Rect>) {
        let (w, h) = (self.area[2], self.area[3]);
        // OURS: the new panes take the active pane's display mode.
        let mode = self.views[self.active].mode;
        self.views = names
            .iter()
            .zip(1..)
            .map(|(n, id)| View {
                id,
                name: n.to_string(),
                camera: Camera::named(n, w, h).expect("a default named view"),
                mode,
                grid: Default::default(),
                locked: false,
                flat: false,
                shade_selected: false,
                auto_cplane: None,
                z_buffer: false,
            })
            .collect();
        self.rects = rects;
        self.active = names.iter().position(|n| *n == "Perspective").unwrap_or(0);
        self.maximized = false;
        self.layout_views();
        self.refresh_wires();
    }

    /// Arranges the panes as `(view, rect, display mode)`. A view already shown keeps its
    /// camera, a new one starts as its named view; no mode: the active pane's.
    pub fn show_panes(
        &mut self,
        panes: &[(&str, layout::Rect, Option<Mode>)],
        active: usize,
        maximized: bool,
    ) {
        let (w, h) = (self.area[2], self.area[3]);
        let current = self.views[self.active].mode;
        let mut had: Vec<View> = std::mem::take(&mut self.views);
        // The views that stay keep their ids; the new ones take the free ones.
        let taken: Vec<u64> = had.iter().map(|v| v.id).collect();
        let mut free = (1..).filter(|id| !taken.contains(id));
        self.views = panes
            .iter()
            .map(|(name, _, mode)| {
                let mode = mode.unwrap_or(current);
                if let Some(k) = had.iter().position(|v| v.name == *name) {
                    return View {
                        mode,
                        ..had.remove(k)
                    };
                }
                let named = Camera::named(name, w, h);
                let perspective = || Camera::named("Perspective", w, h).expect("a named view");
                View {
                    id: free.next().expect("fewer views than numbers"),
                    name: name.to_string(),
                    camera: named.unwrap_or_else(perspective),
                    mode,
                    grid: Default::default(),
                    locked: false,
                    flat: false,
                    shade_selected: false,
                    auto_cplane: None,
                    z_buffer: false,
                }
            })
            .collect();
        self.rects = panes.iter().map(|p| p.1).collect();
        self.active = active.min(self.views.len() - 1);
        self.maximized = maximized;
        self.layout_views();
        self.refresh_wires();
    }

    /// Finest on-screen scale over the visible views (pixels per world unit).
    pub(crate) fn max_ppu(&self) -> f64 {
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

    /// The scale the next display update tessellates new exact solids at (a worker
    /// tessellates a Library drop's solids at it ahead of the commit).
    pub fn exact_target_units_per_pixel(&self) -> f64 {
        self.exact
            .target_units_per_pixel(self.exact_units_per_pixel())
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

    /// From now on every exact-solid display tessellation (an edit's result, an Undo, a
    /// view rescale) runs on a worker thread; the previous display draws until
    /// [`Scene::poll_exact`] swaps the prepared one in. Display only.
    pub fn tessellate_in_background(&mut self) -> Result<(), String> {
        if self.exact_worker.is_none() {
            self.exact_worker = Some(exact::Worker::spawn()?);
        }
        Ok(())
    }

    /// Exact displays (and their facts) are made on a worker ([`Scene::tessellate_in_background`]).
    pub fn exact_in_background(&self) -> bool {
        self.exact_worker.is_some()
    }

    /// Background exact displays are still being prepared.
    pub fn exact_busy(&self) -> bool {
        self.exact_worker.is_some() && self.exact.busy()
    }

    /// Takes the exact displays the worker finished and rebuilds the shaded mesh and
    /// wires from them (no exact tessellation here); true when the display changed.
    ///
    /// Arrivals are batched (OURS): while more are still coming, the display is rebuilt
    /// at most once per [`EXACT_SWAP_INTERVAL`]; the last arrival swaps in at once.
    /// MEASURED 200 solids: one rebuild per arriving solid dropped drag and zoom frames.
    pub fn poll_exact(&mut self) -> bool {
        let Some(w) = &self.exact_worker else {
            return false;
        };
        self.exact_swap_pending |= self.exact.poll(w);
        if !self.exact_swap_pending {
            return false;
        }
        let now = std::time::Instant::now();
        if self.exact.busy()
            && self
                .exact_swapped
                .is_some_and(|t| now.duration_since(t) < EXACT_SWAP_INTERVAL)
        {
            return false;
        }
        self.exact_swap_pending = false;
        self.exact_swapped = Some(now);
        if self.background_builds {
            // Shaded and wires are rebuilt on the display worker ([`Scene::display_job`]).
            self.display_wanted = Some(self.asked_ppu.unwrap_or(self.wire_ppu));
        } else {
            self.redisplay();
        }
        self.exact_swaps += 1;
        true
    }

    /// Waits (tests) for every background exact display, then rebuilds the display.
    pub fn wait_exact(&mut self) {
        if let Some(w) = &self.exact_worker {
            if self.exact.wait(w) || self.exact_swap_pending {
                self.exact_swap_pending = false;
                self.redisplay();
            }
        }
    }

    fn redisplay(&mut self) {
        self.ui_tessellations += 1;
        let _t = crate::perf::span("retess");
        let ppu = self.wire_ppu;
        self.shaded = std::sync::Arc::new(tess::shade(
            &self.doc,
            &self.exact,
            crate::exact::TOLERANCE_PX / ppu,
        ));
        self.shaded_generation += 1;
        self.wires = std::sync::Arc::new(tess::wires(&self.doc, ppu, &self.exact));
        self.upload_dirty = true;
    }

    fn retessellate(&mut self) {
        self.asked_ppu = None;
        self.display_wanted = None;
        self.ui_tessellations += 1;
        let _t = crate::perf::span("retess");
        let _u = crate::perf::span("rt:exact");
        let upp = self.exact_units_per_pixel();
        self.exact
            .update_in(&self.doc, upp, self.exact_worker.as_ref());
        drop(_u);
        let ppu = self.wire_density();
        self.shaded = std::sync::Arc::new(tess::shade(
            &self.doc,
            &self.exact,
            crate::exact::TOLERANCE_PX / ppu,
        ));
        self.shaded_generation += 1;
        self.wires = std::sync::Arc::new(tess::wires(&self.doc, ppu, &self.exact));
        self.wire_ppu = ppu;
    }

    /// Swaps in an opened document (Open / Recover) and re-tessellates it. The views
    /// keep their cameras: MEASURED today's Open (file_commands `_publish` ->
    /// `rebuild_display`) never zooms; parity pair open_fixture 02-opened shows today's
    /// Top view clipping the fixture's sphere at the default camera. A layout saved
    /// with the file is restored afterwards and wins.
    pub fn replace_document(&mut self, doc: Document) {
        let prepared = Self::prepare_display(&doc, &self.display_cameras());
        self.install_document(doc, prepared);
    }

    /// The views of this scene without its document, for [`Scene::opened_cameras`] on the
    /// thread that reads a file.
    pub fn empty_window(&self) -> Self {
        let mut window = Self::new(Document::default(), self.area[2], self.area[3]);
        window.area = self.area;
        window.views = self.views.clone();
        window.rects = self.rects.clone();
        window.active = self.active;
        window.maximized = self.maximized;
        window
    }

    /// The cameras an [`Scene::empty_window`] has once the layout saved with the opened
    /// document is restored, so the display is built for them and not built a second time
    /// when the layout arrives (#1244).
    pub fn opened_cameras(mut self, layout: Option<&str>) -> Vec<camera::Camera> {
        if let Some(json) = layout {
            // A layout that cannot be read leaves the views as they are; the restore after
            // the Open reports it.
            let _ = self.restore_layout(json);
        }
        self.display_cameras()
    }

    /// The cameras an opened document's display is built for (the visible views).
    pub fn display_cameras(&self) -> Vec<camera::Camera> {
        self.visible_views()
            .into_iter()
            .map(|k| self.views[k].camera)
            .collect()
    }

    /// The display data `replace_document` builds for `doc` seen by `cameras`, without a
    /// scene: an Open runs it on its reader thread (exact solids and their tessellation
    /// of a big file took seconds to minutes on the event loop). Exactly the sequence
    /// `replace_document` + `retessellate` ran, except that every object's display mesh is
    /// built once (#1244): the scale of exact solids comes from the bounds of the stored
    /// geometry, not from a first coarse display.
    pub fn prepare_display(doc: &Document, cameras: &[camera::Camera]) -> PreparedDisplay {
        let mut exact = exact::Cache::default();
        let bounds = exact.measure(doc);
        let upp = cameras
            .iter()
            .map(|cam| match bounds {
                Some((lo, hi)) => exact::units_per_pixel(cam, lo, hi),
                None => 1.0 / cam.pixels_per_unit(),
            })
            .fold(f64::INFINITY, f64::min);
        exact.update(doc, upp);
        let ppu = cameras
            .iter()
            .map(|c| c.pixels_per_unit())
            .fold(0.0, f64::max);
        let shaded = tess::shade(doc, &exact, crate::exact::TOLERANCE_PX / ppu);
        let wires = tess::wires(doc, ppu, &exact);
        PreparedDisplay {
            exact,
            shaded,
            wires,
            ppu,
        }
    }

    /// Swaps in `doc` with display data from [`Scene::prepare_display`].
    pub fn install_document(&mut self, doc: Document, p: PreparedDisplay) {
        self.doc = doc;
        self.selected.clear();
        self.picked.clear();
        self.exact = p.exact;
        self.shaded = std::sync::Arc::new(p.shaded);
        self.shaded_generation += 1;
        self.wires = std::sync::Arc::new(p.wires);
        self.wire_ppu = p.ppu;
        self.upload_dirty = true;
    }

    /// Re-tessellates after a document edit (display data only), keeping the view.
    pub fn rebuild(&mut self) {
        self.retessellate();
        // Edits reorder objects (a modified object is re-appended): clear it, then find
        // again by id what the edit asked to keep.
        self.selected.clear();
        self.picked.clear();
        let keep = std::mem::take(&mut self.keep_after_rebuild);
        if !keep.is_empty() {
            self.reselect(&keep);
        }
    }

    /// What draws highlighted: the selection plus the running command's earlier picks.
    pub fn drawn_selected(&self) -> Vec<u32> {
        if self.picked.is_empty() {
            return self.selected.clone();
        }
        let mut all: Vec<u32> = self.selected.iter().chain(&self.picked).copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Sets the earlier-pick highlight; a change re-uploads the colours.
    pub fn set_picked(&mut self, mut picked: Vec<u32>) {
        picked.sort_unstable();
        picked.dedup();
        if picked != self.picked {
            self.picked = picked;
            self.upload_dirty = true;
        }
    }

    /// The selected objects' ids (stable across edits that re-list objects).
    pub fn selected_ids(&self) -> Vec<[u8; 16]> {
        self.selected
            .iter()
            .filter_map(|&k| self.doc.objects.get(k as usize).map(|o| o.id))
            .collect()
    }

    /// Selects the objects with these ids (ones that are gone drop out).
    pub fn reselect(&mut self, ids: &[[u8; 16]]) {
        self.selected = (0..self.doc.objects.len() as u32)
            .filter(|&k| ids.contains(&self.doc.objects[k as usize].id))
            .collect();
    }

    /// Re-samples wires (and exact solids) if the view scale moved enough; true when
    /// rebuilt.
    pub fn refresh_wires(&mut self) -> bool {
        let ppu = self.max_ppu();
        let ratio = ppu / self.asked_ppu.unwrap_or(self.wire_ppu);
        if !(1.0 / WIRE_REBUILD_FACTOR..=WIRE_REBUILD_FACTOR).contains(&ratio) {
            if self.background_builds {
                // A view rescale: exact solids rescale on their worker; shaded and wires
                // on the display worker (the current display draws until then).
                let upp = self.exact_units_per_pixel();
                self.exact
                    .update_in(&self.doc, upp, self.exact_worker.as_ref());
                self.asked_ppu = Some(ppu);
                self.display_wanted = Some(ppu);
            } else {
                self.retessellate();
            }
            return true;
        }
        false
    }

    pub fn centre(&self) -> tess::P3 {
        tess::bounds(&self.shaded, &self.wires)
            .map(|(lo, hi)| display_origin(lo, hi))
            .unwrap_or([0.0; 3])
    }

    /// Per-object colours: faces use the object colour; wires on a black layer use the
    /// theme WIRE colour, other wires are dark in shaded mode (OURS) and the object
    /// colour in wireframe; the selection is highlighted.
    pub fn colors(&self, mode: Mode, wires: bool) -> Vec<[f32; 4]> {
        let drawn = self.drawn_selected();
        let selected = preview::Owners::new(&drawn);
        self.doc
            .objects
            .iter()
            .enumerate()
            .map(|(k, o)| {
                // MEASURED (today, parity pair gumball_drag/01-selected): a selected solid
                // keeps its shaded faces; only its wires (edges, curves) turn SELECTED.
                let face = !wires && !matches!(o.geometry, document::Geometry::Curve(_));
                if selected.contains(k as u32) && !face {
                    return render::SELECTED;
                }
                // A section fill's edges are its section boundary (MEASURED help: popup
                // sectionstyle, Boundary "Show: Draws the boundary curves"), in its
                // boundary colour; hidden when Show is off.
                if wires {
                    if let Some(f) = self.doc.sections.iter().find(|f| f.id == o.id) {
                        return f.boundary.map_or([0.0; 4], |c| c.map(|v| v as f32 / 255.0));
                    }
                }
                // MEASURED narwhal3d/ui.py `_curve_colour_map` / `WIRE_COLOR`: a wire on a
                // black (0, 0, 0) layer draws in the theme's WIRE colour, any other in
                // its own colour.
                if wires && o.color[..3] == [0, 0, 0] {
                    return crate::ui::token("WIRE").map(|v| v as f32);
                }
                // A Rendered face shows the object's render material colour when it
                // has one (OURS, owner report), whatever its display colour source.
                let own = match (wires, mode == Mode::Rendered) {
                    (false, true) => self.doc.render_colors.get(&o.id).copied(),
                    _ => None,
                };
                let c = own.unwrap_or(o.color).map(|v| v as f32 / 255.0);
                // Black (the default layer colour) would shade as a silhouette; faces fall
                // back to a neutral material grey. MEASURED (parity pair select_kinds
                // 01-made): today's Shaded (studio.sl) draws a face that looks straight at
                // the eye at grey 148, which the headlight gives at full light.
                let c = if !wires && c[0] + c[1] + c[2] < 0.15 {
                    [SHADED_FACE_GREY, SHADED_FACE_GREY, SHADED_FACE_GREY, c[3]]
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

    /// Gives `renderer` view `k`'s clipping planes and the document's lights.
    pub fn view_extras(&self, renderer: &Renderer, k: usize) {
        let (clips, mask) = special::clip_slots(&self.doc, k);
        renderer.set_view_extras(&clips, mask, &self.doc.lights);
    }

    /// Draws every visible view (the first clears the target).
    pub fn draw(
        &self,
        dev: &Gpu,
        renderer: &Renderer,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) {
        let panes: Vec<_> = self
            .visible_views()
            .into_iter()
            .map(|k| (self.views[k].camera, self.views[k].pane_mode()))
            .collect();
        renderer.prepare_silhouettes(dev, &panes);
        for (i, k) in self.visible_views().into_iter().enumerate() {
            let v = &self.views[k];
            renderer.flat_shade.set(v.flat);
            self.view_extras(renderer, k);
            renderer.shade_selected.set(v.shade_selected);
            renderer.gradient.set(self.gradient.colors());
            renderer.z_buffer.set(v.z_buffer);
            renderer.draw_view_grid(
                dev,
                &v.camera,
                v.pane_mode(),
                v.grid_render(),
                target,
                depth,
                i == 0,
            );
        }
    }

    /// Redraws only the visible views at positions `panes` (indices into
    /// [`Scene::visible_views`]) of a picture `renderer` drew last into `target`
    /// ([`Renderer::redraw_view_grid`]); the other views keep their pixels.
    pub fn redraw_panes(
        &self,
        dev: &Gpu,
        renderer: &Renderer,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        panes: &[usize],
    ) {
        let visible = self.visible_views();
        let ks: Vec<usize> = panes
            .iter()
            .filter_map(|&i| visible.get(i).copied())
            .collect();
        let cams: Vec<_> = ks
            .iter()
            .map(|&k| (self.views[k].camera, self.views[k].pane_mode()))
            .collect();
        renderer.prepare_silhouettes(dev, &cams);
        for k in ks {
            let v = &self.views[k];
            renderer.flat_shade.set(v.flat);
            self.view_extras(renderer, k);
            renderer.shade_selected.set(v.shade_selected);
            renderer.gradient.set(self.gradient.colors());
            renderer.z_buffer.set(v.z_buffer);
            renderer.redraw_view_grid(
                dev,
                &v.camera,
                v.pane_mode(),
                v.grid_render(),
                target,
                depth,
            );
        }
    }

    /// Per visible view, what its pane's pixels depend on besides the renderer's uploads
    /// and the frame size (its camera, display mode, grid and gradient): [`SceneCache`] redraws
    /// only the panes whose key changed.
    pub fn pane_keys(&self) -> Vec<u64> {
        use std::hash::{Hash, Hasher};
        self.visible_views()
            .into_iter()
            .map(|k| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                let v = &self.views[k];
                (k, format!("{:?}", self.gradient.colors()), v.picture_key()).hash(&mut h);
                h.finish()
            })
            .collect()
    }

    /// What [`Scene::draw`] depends on besides the renderer's uploads: every visible
    /// view's camera, display mode and grid, the gradient and the frame size. Hover and menu frames
    /// leave it unchanged, so the cached viewport image is reused ([`SceneCache`]).
    pub fn draw_key(&self, generation: u64, width: u32, height: u32) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (generation, width, height).hash(&mut h);
        format!("{:?}", self.gradient.colors()).hash(&mut h);
        for k in self.visible_views() {
            let v = &self.views[k];
            v.picture_key().hash(&mut h);
        }
        h.finish()
    }

    /// View `k` rendered offscreen at its own size: (width, height, RGBA8 rows top
    /// first), as displayed (display mode, pictures, selection).
    pub fn capture(&self, gpu: &Gpu, k: usize) -> Result<(u32, u32, Vec<u8>), String> {
        let cam = self.views.get(k).ok_or("no such view")?.camera;
        let size = |v: f64| v.round().max(1.0) as u32;
        self.capture_sized(gpu, k, size(cam.width), size(cam.height))
    }

    /// View `k` as [`Scene::capture`] gives it, rendered at `width` x `height` pixels
    /// (never a resampled viewport frame). OURS: the frame shows what the viewport would
    /// show if it were that size, so the field of view spans the larger side.
    pub fn capture_sized(
        &self,
        graphics: &Gpu,
        k: usize,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let mut drawn = self.capture_over(graphics, k, width, height, &[None])?;
        Ok((width, height, drawn.remove(0)))
    }

    /// [`Scene::capture_sized`] without the view's background: RGBA with straight alpha
    /// (ViewCaptureToFile's TransparentBackground, #1799).
    pub fn capture_transparent(
        &self,
        graphics: &Gpu,
        k: usize,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let over = [Some(0.0), Some(1.0)];
        let drawn = self.capture_over(graphics, k, width, height, &over)?;
        Ok((
            width,
            height,
            app::view_capture::cut_out(
                &drawn[0],
                &drawn[1],
                render::viewport_format(graphics).is_srgb(),
            ),
        ))
    }

    /// View `k` at `width` x `height` pixels, once over each of `backdrops` (see
    /// [`Renderer::backdrop`]).
    fn capture_over(
        &self,
        graphics: &Gpu,
        k: usize,
        width: u32,
        height: u32,
        backdrops: &[Option<f64>],
    ) -> Result<Vec<Vec<u8>>, String> {
        let v = self.views.get(k).ok_or("no such view")?;
        capture_fits(
            width,
            height,
            graphics.device.limits().max_texture_dimension_2d,
        )?;
        let mut cam = v.camera;
        cam.x0 = 0.0;
        cam.y0 = 0.0;
        cam.width = width as f64;
        cam.height = height as f64;
        // Without scopes a failed allocation is an uncaptured error, which ends the app.
        let scopes = || {
            let device = &graphics.device;
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            (
                memory,
                device.push_error_scope(wgpu::ErrorFilter::Validation),
            )
        };
        let mut scope = Some(scopes());
        let mut renderer = Renderer::new(graphics, render::viewport_format(graphics));
        renderer.mode = v.mode;
        self.upload(graphics, &mut renderer);
        renderer.flat_shade.set(v.flat);
        renderer.shade_selected.set(v.shade_selected);
        renderer.gradient.set(self.gradient.colors());
        renderer.z_buffer.set(v.z_buffer);
        let t = render::Offscreen::new(graphics, width, height);
        self.view_extras(&renderer, k);
        let mut drawn = Vec::with_capacity(backdrops.len());
        for backdrop in backdrops {
            let (memory, invalid) = scope.take().unwrap_or_else(scopes);
            renderer.backdrop.set(*backdrop);
            renderer.draw_view_grid(
                graphics,
                &cam,
                v.pane_mode(),
                v.grid_render(),
                &t.color_view,
                &t.depth_view,
                true,
            );
            // Checked before the pixels are read: a frame that failed has none.
            let invalid = pollster::block_on(invalid.pop());
            let memory = pollster::block_on(memory.pop());
            if let Some(e) = memory.or(invalid) {
                return Err(format!("the GPU cannot render {width} x {height}: {e}"));
            }
            drawn.push(t.read(graphics));
        }
        Ok(drawn)
    }

    /// View `k` rendered offscreen as [`Scene::capture`] does, plus its depth: (width,
    /// height, RGBA8 rows top first = the 4x-MSAA colour RESOLVED, depth rows top first
    /// = SAMPLE 0 of the 4x-MSAA depth, 0 near .. 1 far, 1.0 where nothing drew; see
    /// [`render::Renderer::read_depth`]).
    pub fn render_readback(
        &self,
        gpu: &Gpu,
        k: usize,
    ) -> Result<(u32, u32, Vec<u8>, Vec<f32>), String> {
        let v = self.views.get(k).ok_or("no such view")?;
        let mut cam = v.camera;
        let (w, h) = (
            cam.width.round().max(1.0) as u32,
            cam.height.round().max(1.0) as u32,
        );
        cam.x0 = 0.0;
        cam.y0 = 0.0;
        let mut renderer = Renderer::new(gpu, render::viewport_format(gpu));
        renderer.mode = v.mode;
        self.upload(gpu, &mut renderer);
        renderer.flat_shade.set(v.flat);
        renderer.shade_selected.set(v.shade_selected);
        renderer.gradient.set(self.gradient.colors());
        renderer.z_buffer.set(v.z_buffer);
        let t = render::Offscreen::new(gpu, w, h);
        self.view_extras(&renderer, k);
        renderer.draw_view_grid(
            gpu,
            &cam,
            v.pane_mode(),
            v.grid_render(),
            &t.color_view,
            &t.depth_view,
            true,
        );
        let depth = renderer.read_depth(gpu).ok_or("no depth")?;
        Ok((w, h, t.read(gpu), depth))
    }

    /// Shows only the active view (`true`) or the four-view layout.
    pub fn maximize(&mut self, on: bool) {
        self.maximized = on;
        self.layout_views();
        self.refresh_wires();
    }

    pub fn upload(&self, gpu: &Gpu, renderer: &mut Renderer) {
        let _t = crate::perf::span("upload");
        let input = self.upload_input(renderer.mode);
        renderer.upload_now(gpu, input);
        self.upload_pictures(gpu, renderer);
        self.upload_previews(gpu, renderer);
    }

    /// What an upload reads from the scene (owned: it may be built on the display
    /// worker, [`render::BuildWorker`]). Faces are coloured for display `mode`.
    pub fn upload_input(&self, mode: Mode) -> render::UploadInput {
        // A Gumball move the renderer draws hides the selection itself: no upload hides it.
        let drag_hidden: &[u32] = if self.drawn_moving {
            &[]
        } else {
            &self.drag_hidden
        };
        let hidden = preview::Owners::new(drag_hidden);
        let skip: Vec<bool> = self
            .doc
            .objects
            .iter()
            .enumerate()
            .map(|(k, o)| self.doc.pictures.contains_key(&o.id) || hidden.contains(k as u32))
            .collect();
        let hide = |mut c: Vec<[f32; 4]>| {
            for &k in drag_hidden {
                if let Some(c) = c.get_mut(k as usize) {
                    c[3] = 0.0;
                }
            }
            c
        };
        let wire_shaded = hide(self.colors(Mode::Shaded, true));
        render::UploadInput {
            origin: self.centre(),
            shaded: self.shaded.clone(),
            wires: self.wires.clone(),
            selected: self.drawn_selected(),
            ranks: self.doc.draw_ranks(),
            face_colors: self.colors(mode, false),
            render_colors: self.colors(Mode::Rendered, false),
            skip,
            clip_exempt: special::exempt_masks(&self.doc),
            analysis: self.analysis_colors(),
            outline_colors: wire_shaded.clone(),
            wire_wireframe: hide(self.colors(Mode::Wireframe, true)),
            wire_shaded,
            curves: self
                .doc
                .objects
                .iter()
                .map(|o| matches!(o.geometry, document::Geometry::Curve(_)))
                .collect(),
            wire_styles: self.wire_styles.clone(),
            own_modes: self.own_modes(),
            panes: self
                .visible_views()
                .into_iter()
                .map(|k| (self.views[k].camera, self.views[k].pane_mode()))
                .collect(),
        }
    }

    /// DraftAngleAnalysis' colour per vertex of the display mesh (empty: off), kept
    /// until the mesh or the analysis changes.
    pub fn analysis_colors(&self) -> std::sync::Arc<Vec<Option<[f32; 4]>>> {
        let Some(draft) = &self.draft else {
            return Default::default();
        };
        if let Some((mesh, spec, colors)) = self.draft_cache.borrow().as_ref() {
            if std::sync::Arc::ptr_eq(mesh, &self.shaded) && std::sync::Arc::ptr_eq(spec, draft) {
                return colors.clone();
            }
        }
        let colors = std::sync::Arc::new(draft.colors(&self.doc.objects, &self.shaded));
        *self.draft_cache.borrow_mut() = Some((self.shaded.clone(), draft.clone(), colors.clone()));
        colors
    }

    /// The Picture rectangles and the masks behind annotation text (after the scene upload,
    /// whose origin they share).
    pub fn upload_pictures(&self, gpu: &Gpu, renderer: &mut Renderer) {
        let pictures: Vec<&document::Picture> = self
            .doc
            .objects
            .iter()
            .filter_map(|o| self.doc.pictures.get(&o.id).map(|p| &**p))
            .collect();
        renderer.set_pictures(gpu, &pictures);
        let ranks = self.doc.draw_ranks();
        renderer.set_text_masks(self.masked_texts(), &ranks);
    }

    /// The annotation texts with a mask, as the renderer paints them: those of block
    /// instances' members too, lowest in the draw order first.
    fn masked_texts(&self) -> Vec<render::MaskedText> {
        use document::Geometry;
        let mut found: Vec<_> = (tess::flatten(&self.doc).into_iter())
            .filter_map(|(owner, id, g, tint)| match g {
                Geometry::Annotation {
                    strokes,
                    mask: Some(mask),
                    ..
                } => Some((owner, id, strokes, mask, tint)),
                _ => None,
            })
            .collect();
        if found.is_empty() {
            return Vec::new();
        }
        found.sort_by_key(|(_, id, ..)| self.doc.draw_order_of(id));
        let hidden = preview::Owners::new(if self.drawn_moving {
            &[]
        } else {
            &self.drag_hidden
        });
        let drawn = self.drawn_selected();
        let selected = preview::Owners::new(&drawn);
        let colors = [Mode::Shaded, Mode::Wireframe].map(|m| self.colors(m, true));
        (found.into_iter())
            .filter(|(owner, ..)| !hidden.contains(*owner))
            .map(|(owner, _, strokes, mask, tint)| render::MaskedText {
                object: owner,
                corners: mask.corners,
                color: mask.color,
                strokes: strokes.clone(),
                ink: [&colors[0], &colors[1]]
                    .map(|c| render::tinted(c[owner as usize], Some(&tint))),
                style: self.wire_styles.of(owner),
                selected: selected.contains(owner),
            })
            .collect()
    }

    /// Swaps in a display tessellation made on the display worker; false when the
    /// display was rebuilt since it was asked for (stale: dropped).
    /// The display re-tessellation wanted, as a display-worker job (None: none wanted,
    /// or one is in flight). Its input is a snapshot (exact displays shared).
    pub fn display_job(&mut self) -> Option<render::WorkerJob> {
        if self.display_in_flight {
            return None;
        }
        let ppu = self.display_wanted.take()?;
        self.display_in_flight = true;
        let snapshot = tess::Snapshot::new(&self.doc, &self.exact);
        let generation = self.shaded_generation;
        Some(Box::new(move || {
            let _t = crate::perf::span("w:retess");
            render::WorkerDone::Display(Box::new(DisplayDone {
                shaded: snapshot.shade(crate::exact::TOLERANCE_PX / ppu),
                wires: snapshot.wires(ppu),
                ppu,
                generation,
            }))
        }))
    }

    pub fn take_display(&mut self, d: DisplayDone) -> bool {
        self.display_in_flight = false;
        if d.generation != self.shaded_generation {
            return false;
        }
        self.shaded = std::sync::Arc::new(d.shaded);
        self.wires = std::sync::Arc::new(d.wires);
        self.wire_ppu = d.ppu;
        if self.asked_ppu == Some(d.ppu) {
            self.asked_ppu = None;
        }
        self.shaded_generation += 1;
        true
    }

    /// Upload only disposable helper layers after pointer motion (no geometry rebuild).
    pub fn upload_previews(&self, gpu: &Gpu, renderer: &mut Renderer) {
        let colors = self
            .preview_colored
            .then(|| self.colors(renderer.mode, false));
        renderer.set_preview(gpu, &self.preview, colors.as_deref());
        renderer.set_preview_matrix(self.preview.matrix());
        renderer.set_picture_preview(gpu, self.picture_preview.as_ref());
    }

    pub(crate) fn set_picture_preview(&mut self, next: Option<preview::PicturePreview>) {
        let unchanged = match (&self.picture_preview, &next) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                std::sync::Arc::ptr_eq(&a.image, &b.image) && a.corners == b.corners
            }
            _ => false,
        };
        if !unchanged {
            self.picture_preview = next;
            self.preview_dirty = true;
        }
    }

    /// Hides `owners` from the main draw until cleared (a Gumball move drag).
    /// With [`Scene::gpu_drag`], hiding exactly the selection (a Gumball move) is left to
    /// the renderer when it can draw it ([`Scene::renderer_can_move`]): no upload.
    pub fn set_drag_hidden(&mut self, owners: Vec<u32>) {
        if self.drag_hidden == owners {
            return;
        }
        let drawn = self.gpu_drag
            && !owners.is_empty()
            && owners == self.selected
            && self.renderer_can_move();
        let was = self.drawn_moving;
        if was && !drawn {
            self.moving = None;
            self.moving_dirty = true;
        }
        // The renderer hid (or will hide) them itself: nothing to re-upload.
        let uploaded = drawn || (was && owners.is_empty());
        self.drawn_moving = drawn;
        self.drag_hidden = owners;
        if !uploaded {
            self.upload_dirty = true;
        }
    }

    /// The renderer can draw the selection moved and hide it everywhere else: every
    /// visible pane in a mode that draws faces from the split shaded buffer (the line
    /// modes and Wireframe also outline every owner), and no selected Picture,
    /// see-through object or tinted block member (those draw apart from the split).
    pub fn renderer_can_move(&self) -> bool {
        let movable = |m: Mode| {
            matches!(
                m,
                Mode::Shaded | Mode::Rendered | Mode::Ghosted | Mode::XRay | Mode::Monochrome
            )
        };
        let own = self.own_modes();
        let modes_ok = self.visible_views().into_iter().all(|k| {
            let v = &self.views[k];
            movable(v.mode) && own.of(v.id).iter().flatten().all(|&m| movable(m))
        });
        let selected = preview::Owners::new(&self.selected);
        let plain = self.selected.iter().all(|&k| {
            self.doc
                .objects
                .get(k as usize)
                .is_some_and(|o| o.color[3] == 255 && !self.doc.pictures.contains_key(&o.id))
        });
        let untinted = self
            .shaded
            .owner
            .iter()
            .zip(&self.shaded.tint)
            .all(|(o, t)| t.is_none() || !selected.contains(*o));
        modes_ok && plain && untinted
    }

    /// Sets the drag preview (empty: none).
    pub fn set_preview(&mut self, preview: tess::Shaded) {
        if self.preview.replace(preview) {
            self.preview_dirty = true;
        }
    }

    /// A Gumball move's preview: `owners`' display triangles under the world matrix
    /// `m`. The triangles are taken (and uploaded) once per drag; later moves only mark
    /// [`Scene::preview_matrix_dirty`].
    pub fn set_moved_preview(&mut self, owners: &[u32], m: &[f64; 16]) {
        if self.drawn_moving {
            if self.moving != Some(*m) {
                self.moving = Some(*m);
                self.moving_dirty = true;
            }
            return;
        }
        if self
            .preview
            .moved(&self.shaded, self.shaded_generation, owners, m)
        {
            self.preview_dirty = true;
        } else {
            self.preview_matrix_dirty = true;
        }
    }

    /// The file preview: the Perspective view (layout slot 1) rendered alone into a
    /// `width` x `height` offscreen frame in display `mode`. RGBA8 rows, top to bottom.
    /// Without GradientView: a file's preview does not depend on this user's settings.
    pub fn thumbnail(&self, gpu: &Gpu, mode: render::Mode, width: u32, height: u32) -> Vec<u8> {
        let mut renderer = Renderer::new(gpu, render::viewport_format(gpu));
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
        self.view_extras(&renderer, k);
        let target = render::Offscreen::new(gpu, width, height);
        renderer.draw_view_grid(
            gpu,
            &cam,
            render::PaneMode {
                mode,
                view: self.views[k].id,
            },
            self.views[k].grid_render(),
            &target.color_view,
            &target.depth_view,
            true,
        );
        target.read(gpu)
    }

    pub fn pick(&self, x: f64, y: f64) -> Option<pick::Pick> {
        self.pick_in(
            self.views[self.view_at(x, y).unwrap_or(self.active)].mode,
            x,
            y,
        )
    }

    /// [`Scene::pick`] with the view's mode given: Wireframe objects have no faces to hit.
    pub fn pick_in(&self, mode: Mode, x: f64, y: f64) -> Option<pick::Pick> {
        let k = self.view_at(x, y).unwrap_or(self.active);
        let faces = self
            .faces_drawn(k, mode, |m| m != Mode::Wireframe)
            .unwrap_or_default();
        pick::pick(&self.views[k].camera, &faces, &self.wires, x, y)
    }
}

/// OURS: the largest capture, in pixels (8K UHD, 7680 x 4320). The 4x multisampled
/// colour and depth targets of a frame this size already take about 1 GB.
pub const CAPTURE_MAX_PIXELS: u64 = 7680 * 4320;

/// Refuses a capture size before anything is allocated for it.
fn capture_fits(width: u32, height: u32, max_side: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err(format!("{width} x {height} has no pixels"));
    }
    if width > max_side || height > max_side {
        return Err(format!(
            "{width} x {height} is too large: this GPU renders at most {max_side} pixels a side"
        ));
    }
    if width as u64 * height as u64 > CAPTURE_MAX_PIXELS {
        return Err(format!(
            "{width} x {height} is too large: at most {CAPTURE_MAX_PIXELS} pixels in all"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod pane_modes {
    /// Frames the test strip (-12..12 x -6..6) at exactly 6 px per unit, so the lines
    /// and samples these tests place on whole and half units fall on pixel centres of
    /// the odd-sized view at any viewport field of view (the x2 viewport zoom moved them
    /// between pixels, where multisampling halves a 1 px line).
    fn frame_6px(cam: &mut crate::camera::Camera) {
        cam.zoom_extents([-12.0, -6.0, 0.0], [12.0, 6.0, 0.0]);
        assert!(cam.parallel);
        cam.distance *= cam.pixels_per_unit() / 6.0;
    }

    use super::*;

    /// Each pane draws in its own display mode: the same pane renders differently when
    /// only its mode changes, and a neighbour's mode does not leak into it.
    #[test]
    fn each_pane_draws_in_its_own_display_mode() {
        let dir = std::env::temp_dir().join(format!("nh-pane-modes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.3dm");
        document::write_fixture(&path).unwrap();
        let doc = document::open(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        // 258: the Top pane is 129 - 2 = 127 px wide, so the edge the zoom centres
        // falls on a pixel centre, not split between two columns.
        let (w, h) = (258u32, 258u32);
        let mut scene = Scene::new(doc, w as f64, h as f64);
        // Every pane looks at a small patch inside the box's face (box centre 5,5,5).
        for v in &mut scene.views {
            v.camera.zoom_extents([5.3, 5.3, 4.8], [5.7, 5.7, 5.2]);
        }
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let mut renderer = Renderer::new(&gpu, render::viewport_format(&gpu));
        scene.upload(&gpu, &mut renderer);
        let frame = |scene: &Scene| {
            let t = render::Offscreen::new(&gpu, w, h);
            scene.draw(&gpu, &renderer, &t.color_view, &t.depth_view);
            t.read(&gpu)
        };
        let cams: Vec<Camera> = scene.views.iter().map(|v| v.camera).collect();
        let centre = |px: &[u8], k: usize| {
            let c = &cams[k];
            let (x, y) = (
                (c.x0 + c.width / 2.0) as usize,
                (c.y0 + c.height / 2.0) as usize,
            );
            let i = (y * w as usize + x) * 4;
            [px[i], px[i + 1], px[i + 2]]
        };
        let (top, front) = (0, 2);
        scene.views[top].mode = Mode::Wireframe;
        scene.views[front].mode = Mode::Shaded;
        let a = frame(&scene);
        scene.views[top].mode = Mode::Shaded;
        scene.views[front].mode = Mode::Wireframe;
        let b = frame(&scene);
        assert_ne!(centre(&a, top), centre(&b, top), "Top follows its own mode");
        assert_ne!(
            centre(&a, front),
            centre(&b, front),
            "Front follows its own mode"
        );
        // Same mode, same pixels: the neighbour's mode changed, Top's did not.
        scene.views[front].mode = Mode::Shaded;
        let c = frame(&scene);
        assert_eq!(centre(&b, top), centre(&c, top));
        // A shaded pane shows the face; a wireframe pane shows the background through it.
        let bg = render::background().map(|v| (v * 255.0).round() as i32);
        let is_bg = |p: [u8; 3]| (0..3).all(|k| (p[k] as i32 - bg[k]).abs() <= 3);
        assert!(is_bg(centre(&a, top)), "{:?}", centre(&a, top));
        assert!(!is_bg(centre(&a, front)), "{:?}", centre(&a, front));
        // Wire colours follow the pane too: the red box's edge x = 10 seen from Top is
        // drawn red in wireframe and dark in shaded (over the red face).
        scene.views[top]
            .camera
            .zoom_extents([9.5, 4.5, 9.8], [10.5, 5.5, 10.2]);
        let c = scene.views[top].camera;
        let row_has = |px: &[u8], want: &dyn Fn([u8; 3]) -> bool| {
            let y = (c.y0 + c.height / 2.0) as usize;
            (c.x0 as usize..(c.x0 + c.width) as usize).any(|x| {
                let i = (y * w as usize + x) * 4;
                want([px[i], px[i + 1], px[i + 2]])
            })
        };
        let red = |p: [u8; 3]| p[0] > 150 && p[1] < 60 && p[2] < 60;
        let dark = |p: [u8; 3]| p.iter().all(|v| *v < 50);
        scene.views[top].mode = Mode::Wireframe;
        let px = frame(&scene);
        assert!(
            row_has(&px, &red),
            "wireframe: the edge in the object colour"
        );
        assert!(!row_has(&px, &dark), "wireframe: no dark edge");
        scene.views[top].mode = Mode::Shaded;
        assert!(row_has(&frame(&scene), &dark), "shaded: the edge is dark");
    }

    /// Anti-aliasing: a slanted red box edge in a wireframe view blends with the grey
    /// background (partial-coverage pixels), which a single-sampled line never does.
    #[test]
    fn wires_are_anti_aliased() {
        let dir = std::env::temp_dir().join(format!("nh-aa-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fixture.3dm");
        document::write_fixture(&path).unwrap();
        let doc = document::open(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let (w, h) = (256u32, 256u32);
        let mut scene = Scene::new(doc, w as f64, h as f64);
        scene.maximize(true);
        let k = scene.active;
        scene.views[k].mode = Mode::Wireframe;
        scene.views[k].camera.zoom_extents([0.0; 3], [10.0; 3]);
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let mut renderer = Renderer::new(&gpu, render::viewport_format(&gpu));
        scene.upload(&gpu, &mut renderer);
        let t = render::Offscreen::new(&gpu, w, h);
        scene.draw(&gpu, &renderer, &t.color_view, &t.depth_view);
        let px = t.read(&gpu);
        let blended = px
            .chunks_exact(4)
            .filter(|p| {
                // A background-to-red (200,0,0) mixture: every channel lies on the line
                // between the theme background (MEASURED design.py DEFAULT_THEME light,
                // VIEWPORT_BG AAB5C1) and the edge colour, partway along it.
                let bg = render::background().map(|v| v * 255.0);
                let edge = [200.0, 0.0, 0.0];
                let t = (bg[1] - p[1] as f64) / bg[1];
                (0.15..0.85).contains(&t)
                    && (0..3).all(|c| {
                        let want = bg[c] + (edge[c] - bg[c]) * t;
                        (p[c] as f64 - want).abs() <= 12.0
                    })
            })
            .count();
        assert!(blended > 20, "{blended} blended edge pixels");
    }

    /// A render-material transparency shows what is behind: a half-clear blue square
    /// over an opaque red one blends the two, an opaque blue square hides the red, and
    /// the result does not depend on the document order (glass is sorted per view).
    #[test]
    fn transparent_faces_blend_with_what_is_behind() {
        fn quad(z: f64, color: [u8; 4], id: u8) -> document::Object {
            document::Object {
                id: [id; 16],
                color,
                geometry: document::Geometry::Mesh {
                    vertices: vec![
                        [-5.0, -5.0, z],
                        [5.0, -5.0, z],
                        [5.0, 5.0, z],
                        [-5.0, 5.0, z],
                    ],
                    triangles: vec![[0, 1, 2], [0, 2, 3]],
                },
            }
        }
        let centre = |objects: Vec<document::Object>| -> [u8; 4] {
            let doc = Document {
                objects,
                locked: Default::default(),
                ..Default::default()
            };
            let (w, h) = (64u32, 64u32);
            let mut scene = Scene::new(doc, w as f64, h as f64);
            scene.active = 0; // Top: parallel, looking down -Z.
            scene.maximize(true);
            scene.views[0]
                .camera
                .zoom_extents([-5.0, -5.0, 0.0], [5.0, 5.0, 1.0]);
            let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
            let mut renderer = Renderer::new(&gpu, render::viewport_format(&gpu));
            scene.upload(&gpu, &mut renderer);
            let t = render::Offscreen::new(&gpu, w, h);
            scene.draw(&gpu, &renderer, &t.color_view, &t.depth_view);
            let px = t.read(&gpu);
            let at = ((h / 2 + 3) * w + w / 2 + 3) as usize * 4;
            [px[at], px[at + 1], px[at + 2], px[at + 3]]
        };
        let red = [200, 0, 0, 255];
        let opaque = centre(vec![quad(0.0, red, 1), quad(1.0, [0, 0, 200, 255], 2)]);
        // Exactly what the blue quad alone shows: the studio light's white specular
        // tints every channel a little, so "no red" is "no more red than blue alone".
        let blue_alone = centre(vec![quad(1.0, [0, 0, 200, 255], 2)]);
        assert!(
            opaque == blue_alone && opaque[2] > 60,
            "opaque blue hides red: {opaque:?} vs blue alone {blue_alone:?}"
        );
        for objects in [
            vec![quad(0.0, red, 1), quad(1.0, [0, 0, 200, 128], 2)],
            vec![quad(1.0, [0, 0, 200, 128], 2), quad(0.0, red, 1)],
        ] {
            let p = centre(objects);
            assert!(
                p[0] > 30 && p[2] > 30,
                "half-clear blue over red blends: {p:?}"
            );
        }
        // Two glass layers: the nearer (green) must be blended last, so it dominates.
        // Full-strength glass: under today's studio light a face-on face keeps about
        // 0.37 of its colour, so a 200 channel no longer separates the two orders.
        let green = [0, 255, 0, 128];
        let redglass = [255, 0, 0, 128];
        for objects in [
            vec![quad(1.0, green, 1), quad(0.0, redglass, 2)],
            vec![quad(0.0, redglass, 2), quad(1.0, green, 1)],
        ] {
            let p = centre(objects);
            assert!(p[1] > p[0] + 20, "the nearer glass is drawn last: {p:?}");
        }
        // Glass behind an opaque face is hidden by it (depth test still applies).
        let behind = centre(vec![quad(1.0, red, 1), quad(0.0, [0, 0, 200, 128], 2)]);
        let red_alone = centre(vec![quad(1.0, red, 1)]);
        assert!(
            behind == red_alone && behind[0] > 60,
            "glass behind red is hidden: {behind:?} vs red alone {red_alone:?}"
        );
    }

    /// The viewport's colours are the Blender host's theme colours (MEASURED
    /// narwhal3d/grid_render.py `draw` and ui.py `VIEWPORT_BG`, `SELECT_COLOR`,
    /// `WIRE_COLOR` / `_curve_colour_map`): background VIEWPORT_BG; minor and major grid
    /// lines GRID_MINOR / GRID_MAJOR; the positive X and Y axes AXIS_X / AXIS_Y; a curve
    /// on a black layer in WIRE, a selected one in SELECT_COLOR (1, 0.85, 0).
    #[test]
    fn viewport_background_grid_axes_and_wires_use_the_blender_host_colours() {
        let line = |a: [f64; 3], b: [f64; 3], id: u8| document::Object {
            id: [id; 16],
            color: [0, 0, 0, 255],
            geometry: document::Geometry::Curve(document::NurbsCurve {
                order: 2,
                knots: vec![0.0, 1.0],
                cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
                rational: false,
            }),
        };
        let doc = Document {
            objects: vec![
                line([-6.5, 2.5, 0.0], [-1.5, 2.5, 0.0], 1),
                line([-6.5, 4.5, 0.0], [-1.5, 4.5, 0.0], 2),
            ],
            ..Default::default()
        };
        // Odd size: the axes (through the view centre) fall on pixel centres.
        let mut scene = Scene::new(doc, 201.0, 201.0);
        scene.active = 0;
        scene.maximize(true);
        scene.views[0].mode = Mode::Wireframe;
        frame_6px(&mut scene.views[0].camera);
        scene.selected = vec![1];
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let (w, _h, px) = scene.capture(&gpu, 0).unwrap();
        let cam = scene.views[0].camera;
        let rgb = |c: [f64; 4]| c.map(|v| (v * 255.0).round() as i32);
        // The colour nearest `want` within 1 px of world point `p` (a 1 px line may
        // fall between pixels: multisampling leaves it a few levels off).
        let best = |p: [f64; 3], want: [i32; 4]| {
            let (x, y) = snap::project(&cam, p).unwrap();
            let mut d = i32::MAX;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let k = ((y as i32 + dy) as usize * w as usize + (x as i32 + dx) as usize) * 4;
                    let e = (0..3)
                        .map(|i| (px[k + i] as i32 - want[i]).abs())
                        .max()
                        .unwrap();
                    d = d.min(e);
                }
            }
            d
        };
        let tok = |n: &str| rgb(ui::token(n));
        assert!(
            best([-9.5, -4.5, 0.0], tok("VIEWPORT_BG")) <= 3,
            "background"
        );
        assert!(
            best([3.0, -4.5, 0.0], tok("GRID_MINOR")) <= 10,
            "minor line"
        );
        assert!(
            best([-10.0, -4.5, 0.0], tok("GRID_MAJOR")) <= 10,
            "major line"
        );
        // The grid's ink blends with the background (MEASURED grid.frag.glsl `blendInk`
        // and grid_render.py `draw`): MULTIPLY in a light theme shows min(axis, bg) per
        // channel, ADDITIVE in a dark one max(axis, bg).
        let bg = tok("VIEWPORT_BG");
        let multiply = render::grid_multiply(
            ui::token("GRID_MINOR").map(|v| v as f32),
            ui::token("VIEWPORT_BG").map(|v| v as f32),
        );
        let shown = |n: &str| {
            let c = tok(n);
            [0, 1, 2, 3].map(|k| {
                if multiply {
                    c[k].min(bg[k])
                } else {
                    c[k].max(bg[k])
                }
            })
        };
        // MEASURED today (fresh-eyes #19): an axis is a 1 px line smoothed over 2 px, so
        // its strongest pixel is about half the axis colour over the background.
        let soft = |n: &str| {
            let (c, b) = (shown(n), bg);
            [0, 1, 2, 3].map(|k| (c[k] + b[k]) / 2)
        };
        assert!(best([5.5, 0.0, 0.0], soft("AXIS_X")) <= 24, "X axis");
        assert!(best([0.0, 3.5, 0.0], soft("AXIS_Y")) <= 24, "Y axis");
        assert!(best([-4.0, 2.5, 0.0], tok("WIRE")) <= 6, "black layer wire");
        let sel = rgb(render::SELECTED.map(|v| v as f64));
        assert_eq!(sel, [255, 217, 0, 255]);
        // The selected wire's hue: the brightest pixel across it has G / R = 0.85
        // (multisampling may blend a 1 px line with the background, which keeps
        // the hue close; the old (1, 1, 0) gives 1.0).
        let (x, y) = snap::project(&cam, [-4.0, 4.5, 0.0]).unwrap();
        let hot = (-2i32..=2)
            .map(|dy| {
                let k = ((y as i32 + dy) as usize * w as usize + x as usize) * 4;
                [px[k] as f64, px[k + 1] as f64, px[k + 2] as f64]
            })
            .max_by(|a, b| a[0].total_cmp(&b[0]))
            .unwrap();
        let ratio = hot[1] / hot[0];
        assert!(
            hot[0] > 150.0 && (0.8..0.9).contains(&ratio),
            "selected wire {hot:?}"
        );
    }

    /// The viewport follows the host theme (MEASURED narwhal3d/grid_render.py `draw`
    /// and ui.py `WIRE_COLOR`: design VIEWPORT_BG and WIRE; Light by default,
    /// design.py `DEFAULT_THEME`): light AAB5C1 background with a black wire, dark
    /// 2C2C2C with C9D1DB.
    #[test]
    fn the_viewport_draws_in_each_theme() {
        for (t, bg, wire) in [
            (
                narwhal_ui_core::theme::ThemeId::Light,
                [0xAA, 0xB5, 0xC1],
                [0x00, 0x00, 0x00],
            ),
            (
                narwhal_ui_core::theme::ThemeId::Dark,
                [0x2C, 0x2C, 0x2C],
                [0xC9, 0xD1, 0xDB],
            ),
        ] {
            ui::TEST_THEME.with(|c| c.set(Some(t)));
            let doc = Document {
                objects: vec![document::Object {
                    id: [1; 16],
                    color: [0, 0, 0, 255],
                    geometry: document::Geometry::Curve(document::NurbsCurve {
                        order: 2,
                        knots: vec![0.0, 1.0],
                        cvs: vec![-6.5, 2.5, 0.0, 1.0, -1.5, 2.5, 0.0, 1.0],
                        rational: false,
                    }),
                }],
                ..Default::default()
            };
            let mut scene = Scene::new(doc, 201.0, 201.0);
            scene.active = 0;
            scene.maximize(true);
            scene.views[0].mode = Mode::Wireframe;
            frame_6px(&mut scene.views[0].camera);
            let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
            let (w, _h, px) = scene.capture(&gpu, 0).unwrap();
            let cam = scene.views[0].camera;
            let near = |p: [f64; 3], want: [i32; 3]| {
                let (x, y) = snap::project(&cam, p).unwrap();
                let mut d = i32::MAX;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let k =
                            ((y as i32 + dy) as usize * w as usize + (x as i32 + dx) as usize) * 4;
                        let e = (0..3)
                            .map(|i| (px[k + i] as i32 - want[i]).abs())
                            .max()
                            .unwrap();
                        d = d.min(e);
                    }
                }
                d
            };
            assert!(near([-9.5, -4.5, 0.0], bg) <= 3, "{t:?} background");
            assert!(near([-4.0, 2.5, 0.0], wire) <= 6, "{t:?} wire");
        }
        ui::TEST_THEME.with(|c| c.set(None));
    }

    /// The grid matches the Blender app's analytic grid (MEASURED narwhal3d/grid_render.py
    /// `draw`, shaders/grid.frag.glsl, ui.py grid draw handler): drawn after the scene and
    /// depth-tested, so a face above the CPlane hides it and one below shows it through;
    /// it lies on each view's CPlane (a Front view's grid is the world XZ plane); and its
    /// lines fade out when too dense (2 px per period), leaving the plain background.
    #[test]
    fn the_grid_is_depth_tested_on_the_cplane_and_fades_when_dense() {
        ui::TEST_THEME.with(|c| c.set(Some(narwhal_ui_core::theme::ThemeId::Light)));
        let quad = |z: f64, id: u8| document::Object {
            id: [id; 16],
            color: [40, 90, 200, 255],
            geometry: document::Geometry::Mesh {
                vertices: vec![
                    [-11.0, -5.0, z],
                    [-1.0, -5.0, z],
                    [-1.0, 5.0, z],
                    [-11.0, 5.0, z],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        };
        let shot = |doc: Document, setup: &dyn Fn(&mut camera::Camera)| {
            let mut scene = Scene::new(doc, 201.0, 201.0);
            scene.active = 0;
            scene.maximize(true);
            scene.views[0].mode = Mode::Shaded;
            scene.views[0].camera.parallel = true;
            scene.views[0].camera.rotation = camera::VIEW_TOP;
            scene.views[0].camera.cplane = camera::CPLANE_TOP;
            frame_6px(&mut scene.views[0].camera);
            setup(&mut scene.views[0].camera);
            let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
            let (w, _h, px) = scene.capture(&gpu, 0).unwrap();
            (scene.views[0].camera, w, px)
        };
        let at = |cam: &camera::Camera, w: u32, px: &[u8], p: [f64; 3]| {
            let (x, y) = snap::project(cam, p).unwrap();
            let k = (y as usize * w as usize + x as usize) * 4;
            [px[k] as i32, px[k + 1] as i32, px[k + 2] as i32]
        };
        // Darkest pixel within 1 px of `p` (a 1 px line may straddle two pixels).
        let darkest = |cam: &camera::Camera, w: u32, px: &[u8], p: [f64; 3]| {
            let (x, y) = snap::project(cam, p).unwrap();
            let mut best = [255; 3];
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let k = ((y as i32 + dy) as usize * w as usize + (x as i32 + dx) as usize) * 4;
                    let c = [px[k] as i32, px[k + 1] as i32, px[k + 2] as i32];
                    if c.iter().sum::<i32>() < best.iter().sum::<i32>() {
                        best = c;
                    }
                }
            }
            best
        };
        let bg = ui::token("VIEWPORT_BG").map(|v| (v * 255.0).round() as i32);
        let bg = [bg[0], bg[1], bg[2]];
        let none = |_: &mut camera::Camera| {};
        // A face above the grid hides it; one below shows the grid line through it.
        let doc = |z| Document {
            objects: vec![quad(z, 1)],
            ..Default::default()
        };
        let (cam, w, above) = shot(doc(1.0), &none);
        let (_, _, below) = shot(doc(-1.0), &none);
        let on_line = [-3.0, -2.5, 0.0];
        let between = [-3.5, -2.5, 0.0];
        let face_a = at(&cam, w, &above, between);
        let face_b = at(&cam, w, &below, between);
        assert!(
            (0..3).all(|k| (face_a[k] - face_b[k]).abs() <= 3),
            "the face itself {face_a:?} {face_b:?}"
        );
        let hidden = darkest(&cam, w, &above, on_line);
        assert!(
            (0..3).all(|k| (hidden[k] - face_a[k]).abs() <= 3),
            "a face above the grid hides its line: {hidden:?} vs face {face_a:?}"
        );
        let through = darkest(&cam, w, &below, on_line);
        assert!(
            through.iter().sum::<i32>() + 15 < face_b.iter().sum::<i32>(),
            "the grid line shows over a face below it: {through:?} vs face {face_b:?}"
        );
        // A Front view (CPlane world XZ) draws its grid: a minor line at x = 3.
        let front = |c: &mut camera::Camera| {
            c.rotation = camera::VIEW_FRONT;
            c.cplane = camera::CPLANE_FRONT;
            c.zoom_extents([-12.0, 0.0, -6.0], [12.0, 0.0, 6.0]);
        };
        let (fcam, w, fpx) = shot(Document::default(), &front);
        let line = darkest(&fcam, w, &fpx, [3.0, 0.0, -4.5]);
        let gap = at(&fcam, w, &fpx, [3.5, 0.0, -4.5]);
        assert!(
            (0..3).all(|k| (gap[k] - bg[k]).abs() <= 3),
            "between lines: background {gap:?}"
        );
        assert!(
            line.iter().sum::<i32>() + 15 < bg.iter().sum::<i32>(),
            "the Front view's XZ grid line at x = 3: {line:?} vs {bg:?}"
        );
        // Zoomed far out (about 7 units per pixel): both lattices are denser than 2 px
        // per period, so away from the axes the grid fades to the background.
        let far = |c: &mut camera::Camera| c.zoom_extents([-700.0; 3], [700.0; 3]);
        let (zcam, w, zpx) = shot(Document::default(), &far);
        for p in [[37.0, 53.0, 0.0], [-81.0, 29.0, 0.0], [113.0, -67.0, 0.0]] {
            let c = at(&zcam, w, &zpx, p);
            assert!(
                (0..3).all(|k| (c[k] - bg[k]).abs() <= 2),
                "faded at {p:?}: {c:?} vs {bg:?}"
            );
        }
        ui::TEST_THEME.with(|c| c.set(None));
    }

    /// Rendered and Ghosted look like the Blender app's (MEASURED narwhal3d/ui.py
    /// `set_display_mode`, `grid_shown_in`; pure_core display_modes POLICIES): Rendered
    /// is a white background without grid, faces lit in
    /// their own colour (owner bug report) and no surface edges, curves
    /// still drawn; Ghosted shows faces at alpha 0.5 with what is behind them (a curve
    /// under a face) visible, and keeps the grid and surface edges.
    #[test]
    fn rendered_and_ghosted_draw_like_the_blender_app() {
        ui::TEST_THEME.with(|c| c.set(Some(narwhal_ui_core::theme::ThemeId::Light)));
        let line = |a: [f64; 3], b: [f64; 3], id: u8| document::Object {
            id: [id; 16],
            color: [0, 0, 0, 255],
            geometry: document::Geometry::Curve(document::NurbsCurve {
                order: 2,
                knots: vec![0.0, 1.0],
                cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
                rational: false,
            }),
        };
        let doc = || Document {
            objects: vec![
                document::Object {
                    id: [1; 16],
                    color: [40, 90, 200, 255],
                    geometry: document::Geometry::Mesh {
                        vertices: vec![
                            [-11.0, -5.0, 1.0],
                            [-1.0, -5.0, 1.0],
                            [-1.0, 5.0, 1.0],
                            [-11.0, 5.0, 1.0],
                        ],
                        triangles: vec![[0, 1, 2], [0, 2, 3]],
                    },
                },
                // Under the face, and in the open.
                line([-9.0, -2.5, 0.0], [-3.0, -2.5, 0.0], 2),
                line([2.0, 3.5, 0.0], [8.0, 3.5, 0.0], 3),
            ],
            ..Default::default()
        };
        let shot = |mode: Mode| {
            let mut scene = Scene::new(doc(), 201.0, 201.0);
            scene.active = 0;
            scene.maximize(true);
            scene.views[0].mode = mode;
            scene.views[0].camera.parallel = true;
            scene.views[0].camera.rotation = camera::VIEW_TOP;
            scene.views[0].camera.cplane = camera::CPLANE_TOP;
            scene.views[0]
                .camera
                .zoom_extents([-12.0, -6.0, 0.0], [12.0, 6.0, 0.0]);
            let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
            let (w, _h, px) = scene.capture(&gpu, 0).unwrap();
            (scene.views[0].camera, w, px)
        };
        let get = |s: &(camera::Camera, u32, Vec<u8>), p: [f64; 3]| {
            let (x, y) = snap::project(&s.0, p).unwrap();
            let k = (y as usize * s.1 as usize + x as usize) * 4;
            [s.2[k] as i32, s.2[k + 1] as i32, s.2[k + 2] as i32]
        };
        // Darkest pixel sum within 1 px (a 1 px line may straddle two rows).
        let darkest = |s: &(camera::Camera, u32, Vec<u8>), p: [f64; 3]| {
            let (x, y) = snap::project(&s.0, p).unwrap();
            (-1i32..=1)
                .flat_map(|dy| (-1i32..=1).map(move |dx| (dx, dy)))
                .map(|(dx, dy)| {
                    let k =
                        ((y as i32 + dy) as usize * s.1 as usize + (x as i32 + dx) as usize) * 4;
                    s.2[k] as i32 + s.2[k + 1] as i32 + s.2[k + 2] as i32
                })
                .min()
                .unwrap()
        };
        let sum = |c: [i32; 3]| c[0] + c[1] + c[2];
        let shaded = shot(Mode::Shaded);
        let rendered = shot(Mode::Rendered);
        let ghosted = shot(Mode::Ghosted);
        let open = [4.5, -3.5, 0.0];
        let grid_line = [3.0, -3.5, 0.0];
        let face = [-6.0, 1.5, 1.0];
        let under = [-6.0, -2.5, 0.0];
        let edge = [-1.0, 1.5, 1.0];
        let bg = ui::token("VIEWPORT_BG").map(|v| (v * 255.0).round() as i32);
        // Rendered: white background, no grid line.
        assert_eq!(get(&rendered, open), [255, 255, 255], "white background");
        assert!(darkest(&rendered, grid_line) >= 3 * 253, "no grid");
        // The face lit in the object's own blue (owner bug report: Rendered drew every
        // object white whatever its colour).
        let f = get(&rendered, face);
        assert!(
            f[2] > f[0] + 40 && f[2] > f[1] + 40,
            "the object's own colour {f:?}"
        );
        // No surface edges: along the face's x = -1 edge nothing darker than the face.
        assert!(
            darkest(&rendered, edge) + 6 >= sum(f),
            "no edge in Rendered"
        );
        assert!(
            darkest(&shaded, edge) + 60 < sum(get(&shaded, face)),
            "Shaded edge"
        );
        // Curves still draw (black layer: light WIRE black); under an opaque face, hidden.
        // (MSAA: a 1 px line between two pixel rows covers each partly.)
        assert!(
            darkest(&rendered, [5.0, 3.5, 0.0]) + 100 < 3 * 255,
            "curve in Rendered"
        );
        assert!(
            darkest(&rendered, under) + 6 >= sum(f),
            "hidden under the face"
        );
        // Ghosted: the face is half its colour over the background; the curve under it
        // shows through; the grid shows in the open.
        let g = get(&ghosted, face);
        let s = get(&shaded, face);
        // (Channels where face and background differ: red and green here.)
        for k in (0..3).filter(|&k| (s[k] - bg[k]).abs() > 30) {
            let (lo, hi) = (s[k].min(bg[k]), s[k].max(bg[k]));
            assert!(
                g[k] > lo + 5 && g[k] < hi - 5,
                "ghosted channel {k}: {g:?} between face {s:?} and bg {bg:?}"
            );
        }
        assert!(
            darkest(&ghosted, under) + 40 < sum(g),
            "curve through the face"
        );
        // MEASURED (parity display_modes/04-ghosted): a hidden line is dimmed by the
        // translucent face in front of it -- not drawn at full strength over it.
        // Compared with the SAME curve at the SAME pixels unhidden (Wireframe, same
        // camera), so where the line falls within a pixel cannot decide the result.
        let wire = shot(Mode::Wireframe);
        assert!(
            darkest(&ghosted, under) > darkest(&wire, under) + 60,
            "hidden curve dimmed: {} vs unhidden {}",
            darkest(&ghosted, under),
            darkest(&wire, under)
        );
        assert!(darkest(&shaded, under) + 6 >= sum(s), "Shaded hides it");
        assert!(
            darkest(&ghosted, grid_line) + 15 < sum([bg[0], bg[1], bg[2]]),
            "grid"
        );
        assert!(darkest(&ghosted, edge) + 40 < sum(g), "edges in Ghosted");
        ui::TEST_THEME.with(|c| c.set(None));
    }

    /// A 10 x 10 x 2 box mesh over x -11..-1, y -5..5, z 0..2 and black lines: one at
    /// z = -1 under the box (behind it from the Top), one in the open; a Top view of it
    /// in `mode`: (camera, width, RGBA8).
    fn mode_shot(mode: Mode, extra: Vec<document::Object>) -> (camera::Camera, u32, Vec<u8>) {
        let line = |a: [f64; 3], b: [f64; 3], id: u8| document::Object {
            id: [id; 16],
            color: [0, 0, 0, 255],
            geometry: document::Geometry::Curve(document::NurbsCurve {
                order: 2,
                knots: vec![0.0, 1.0],
                cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
                rational: false,
            }),
        };
        let (x0, x1, y0, y1, z0, z1) = (-11.0, -1.0, -5.0, 5.0, 0.0, 2.0);
        let vertices = vec![
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y1, z0],
            [x0, y1, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y1, z1],
            [x0, y1, z1],
        ];
        let triangles = vec![
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        let mut objects = vec![
            document::Object {
                id: [1; 16],
                // A mid blue: under the key light every channel stays clear of the
                // background, so Shaded, X-Ray and Ghosted separate in each.
                color: [40, 90, 150, 255],
                geometry: document::Geometry::Mesh {
                    vertices,
                    triangles,
                },
            },
            line([-9.0, -2.5, -1.0], [-3.0, -2.5, -1.0], 2),
            line([2.0, 3.5, 0.0], [8.0, 3.5, 0.0], 3),
        ];
        objects.extend(extra);
        let mut scene = Scene::new(
            Document {
                objects,
                ..Default::default()
            },
            201.0,
            201.0,
        );
        scene.active = 0;
        scene.maximize(true);
        scene.views[0].mode = mode;
        scene.views[0].camera.parallel = true;
        scene.views[0].camera.rotation = camera::VIEW_TOP;
        scene.views[0].camera.cplane = camera::CPLANE_TOP;
        scene.views[0]
            .camera
            .zoom_extents([-12.0, -6.0, 0.0], [12.0, 6.0, 0.0]);
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let (w, _h, px, _depth) = scene.render_readback(&gpu, 0).unwrap();
        (scene.views[0].camera, w, px)
    }

    /// RGB at `p` in a [`mode_shot`].
    fn shot_rgb(s: &(camera::Camera, u32, Vec<u8>), p: [f64; 3]) -> [i32; 3] {
        let (x, y) = snap::project(&s.0, p).unwrap();
        let k = (y as usize * s.1 as usize + x as usize) * 4;
        [s.2[k] as i32, s.2[k + 1] as i32, s.2[k + 2] as i32]
    }

    /// The darkest RGB sum within 1 px of `p` in a [`mode_shot`].
    fn shot_darkest(s: &(camera::Camera, u32, Vec<u8>), p: [f64; 3]) -> i32 {
        let (x, y) = snap::project(&s.0, p).unwrap();
        (-1i32..=1)
            .flat_map(|dy| (-1i32..=1).map(move |dx| (dx, dy)))
            .map(|(dx, dy)| {
                let k = ((y as i32 + dy) as usize * s.1 as usize + (x as i32 + dx) as usize) * 4;
                s.2[k] as i32 + s.2[k + 1] as i32 + s.2[k + 2] as i32
            })
            .min()
            .unwrap()
    }

    /// NEW X-Ray (OURS, built natively; the Blender app refuses it): the line behind
    /// the box draws over it (hidden in Shaded); the
    /// faces are more opaque than Ghosted's; and unlike Ghosted the grid stays behind
    /// the faces.
    #[test]
    fn xray_draws_every_wire_through_semi_transparent_faces() {
        ui::TEST_THEME.with(|c| c.set(Some(narwhal_ui_core::theme::ThemeId::Light)));
        let sum = |c: [i32; 3]| c[0] + c[1] + c[2];
        let shaded = mode_shot(Mode::Shaded, vec![]);
        let ghosted = mode_shot(Mode::Ghosted, vec![]);
        let xray = mode_shot(Mode::XRay, vec![]);
        let behind = [-5.0, -2.5, 2.0];
        let face = [-5.5, 1.5, 2.0];
        // The line behind the box: hidden in Shaded, drawn over the face in X-Ray.
        let s = shot_rgb(&shaded, face);
        // Compared with the face right beside the line: today's studio light (with its
        // specular) shades a face unevenly across its width.
        let beside = [-5.0, -1.5, 2.0];
        assert!(
            shot_darkest(&shaded, behind) + 6 >= sum(shot_rgb(&shaded, beside)),
            "Shaded hides it: darkest {} vs face {}",
            shot_darkest(&shaded, behind),
            sum(shot_rgb(&shaded, beside))
        );
        assert!(
            shot_darkest(&xray, behind) + 100 < sum(shot_rgb(&xray, face)),
            "X-Ray draws it over the face: {}",
            shot_darkest(&xray, behind)
        );
        // Semi-transparent, more opaque than Ghosted: between the background and the
        // shaded face, nearer the face than Ghosted's.
        let bg = ui::token("VIEWPORT_BG").map(|v| (v * 255.0).round() as i32);
        let (x, g) = (shot_rgb(&xray, face), shot_rgb(&ghosted, face));
        for k in (0..3).filter(|&k| (s[k] - bg[k]).abs() > 30) {
            assert!(
                (x[k] - s[k]).abs() > 5 && (x[k] - s[k]).abs() + 5 < (g[k] - s[k]).abs(),
                "channel {k}: X-Ray {x:?} between shaded {s:?} and Ghosted {g:?}"
            );
        }
        // The major grid line at x = -10 under the box: behind the faces in both.
        // MEASURED (parity pair display_modes/04-ghosted): today's Ghosted box hides the
        // grid behind it; this test used to require the grid through Ghosted faces.
        let (on, off) = ([-10.0, -1.0, 2.0], [-9.5, -1.0, 2.0]);
        assert!(
            shot_darkest(&ghosted, on) + 4 >= sum(shot_rgb(&ghosted, off)),
            "Ghosted keeps the grid behind the faces"
        );
        assert!(
            shot_darkest(&xray, on) + 4 >= sum(shot_rgb(&xray, off)),
            "X-Ray keeps the grid behind the faces"
        );
        ui::TEST_THEME.with(|c| c.set(None));
    }

    /// A face with no edges bulging up from y = -5.5 to its crest at y = -3.5 (z = 1)
    /// and back, over x 2..8: from the Top its only outline is the silhouette at the
    /// crest, interior to the surface.
    fn bump() -> document::Object {
        let mut cvs = Vec::new();
        for (y, z) in [(-5.5, 0.0), (-1.5, 1.0), (-5.5, 2.0)] {
            for x in [2.0, 8.0] {
                cvs.extend([x, y, z, 1.0]);
            }
        }
        document::Object {
            id: [9; 16],
            color: [40, 90, 200, 255],
            geometry: document::Geometry::Brep {
                faces: vec![document::Face {
                    surface: document::NurbsSurface {
                        order: [3, 2],
                        count: [3, 2],
                        knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
                        cvs,
                        rational: false,
                    },
                    planar: false,
                    outer_loop: vec![],
                    inner_loops: vec![],
                    uv_loops: vec![],
                }],
                edges: vec![],
            },
        }
    }

    /// Ink across the line at `p` (a column of 5 px): the sum of each pixel's
    /// darkness, 1.0 per fully black pixel.
    fn ink_across(s: &(camera::Camera, u32, Vec<u8>), p: [f64; 3]) -> f64 {
        let (x, y) = snap::project(&s.0, p).unwrap();
        (-2i32..=2)
            .map(|dy| {
                let k = ((y as i32 + dy) as usize * s.1 as usize + x as usize) * 4;
                1.0 - (s.2[k] as f64 + s.2[k + 1] as f64 + s.2[k + 2] as f64) / 765.0
            })
            .sum()
    }

    /// NEW Technical and Pen (OURS, built natively): white faces hide the line
    /// behind the box; the box's edges and the bump's view silhouette (which has no
    /// edge) draw in black ink; Technical keeps the grid and draws 2 px lines, Pen is
    /// paper-white without grid in 1 px lines.
    #[test]
    fn technical_and_pen_draw_hidden_line_ink() {
        ui::TEST_THEME.with(|c| c.set(Some(narwhal_ui_core::theme::ThemeId::Light)));
        let sum = |c: [i32; 3]| c[0] + c[1] + c[2];
        let shaded = mode_shot(Mode::Shaded, vec![bump()]);
        let tech = mode_shot(Mode::Technical, vec![bump()]);
        let pen = mode_shot(Mode::Pen, vec![bump()]);
        let (face, behind, edge) = ([-5.5, 1.5, 2.0], [-5.0, -2.5, 2.0], [-1.0, 1.5, 2.0]);
        let crest = [5.0, -3.5, 1.0];
        let open_line = [5.5, 3.5, 0.0];
        for (s, name) in [(&tech, "Technical"), (&pen, "Pen")] {
            assert_eq!(shot_rgb(s, face), [255, 255, 255], "{name}: white face");
            assert!(
                shot_darkest(s, behind) >= 3 * 250,
                "{name}: hidden line removed"
            );
            // (A 1 px Pen line on a pixel boundary is two half-covered pixels.)
            let ink = if name == "Pen" { 600 } else { 150 };
            assert!(shot_darkest(s, edge) < ink, "{name}: ink edge");
            assert!(
                shot_darkest(s, crest) < ink,
                "{name}: silhouette at the crest"
            );
        }
        // Shaded has no line at the crest (the surface has no edge there).
        assert!(
            shot_darkest(&shaded, crest) + 30 > sum(shot_rgb(&shaded, [5.0, -4.5, 1.0])),
            "no silhouette in Shaded"
        );
        // Technical: the theme background and its grid; Pen: paper, no grid.
        let bg = ui::token("VIEWPORT_BG").map(|v| (v * 255.0).round() as i32);
        let bg = [bg[0], bg[1], bg[2]];
        assert_eq!(shot_rgb(&tech, [4.5, 1.5, 0.0]), bg);
        assert!(
            shot_darkest(&tech, [3.0, 1.5, 0.0]) + 10 < sum(bg),
            "Technical grid"
        );
        assert_eq!(shot_rgb(&pen, [4.5, 1.5, 0.0]), [255, 255, 255], "paper");
        assert!(
            shot_darkest(&pen, [3.0, 1.5, 0.0]) >= 3 * 253,
            "no grid on paper"
        );
        // Line weight: Technical about twice Pen's ink across the same line (Technical
        // over the grey theme background, so each black pixel adds less).
        // (Against a 5 px column of the same pane away from lines and grid.)
        let ink = |s| ink_across(s, open_line) - ink_across(s, [5.5, 2.5, 0.0]);
        let (t, p) = (ink(&tech), ink(&pen));
        assert!(
            p > 0.3 && p < 1.2 && t > 1.7 * p,
            "ink: Technical {t} Pen {p}"
        );
        ui::TEST_THEME.with(|c| c.set(None));
    }

    /// NEW Artistic (OURS, built natively): cream paper with per-pixel grain (Pen's
    /// paper is flat), graphite (not black) lines, and hidden lines removed.
    #[test]
    fn artistic_draws_graphite_on_grainy_paper() {
        ui::TEST_THEME.with(|c| c.set(Some(narwhal_ui_core::theme::ThemeId::Light)));
        let art = mode_shot(Mode::Artistic, vec![]);
        let pen = mode_shot(Mode::Pen, vec![]);
        // A 10 x 10 block of open paper: mean colour and spread of the red channel.
        let block = |s: &(camera::Camera, u32, Vec<u8>)| {
            let (x, y) = snap::project(&s.0, [5.0, -3.0, 0.0]).unwrap();
            let px: Vec<[i32; 3]> = (0..100)
                .map(|i| {
                    let k = ((y as usize + i / 10) * s.1 as usize + x as usize + i % 10) * 4;
                    [s.2[k] as i32, s.2[k + 1] as i32, s.2[k + 2] as i32]
                })
                .collect();
            let mean = [0, 1, 2].map(|c| px.iter().map(|p| p[c]).sum::<i32>() / 100);
            let spread =
                px.iter().map(|p| p[0]).max().unwrap() - px.iter().map(|p| p[0]).min().unwrap();
            (mean, spread)
        };
        let (m, spread) = block(&art);
        assert!(m[0] > 225 && m[0] > m[2] + 10, "cream paper {m:?}");
        assert!(spread >= 6, "grain: red spread {spread}");
        assert_eq!(block(&pen).1, 0, "Pen's paper is flat");
        // Graphite edge: dark but not black.
        let edge = shot_darkest(&art, [-1.0, 1.5, 2.0]);
        assert!(edge > 120 && edge < 450, "graphite edge {edge}");
        // Hidden line removed: nothing darker than the paper's grain over the line
        // behind the box.
        assert!(
            shot_darkest(&art, [-5.0, -2.5, 2.0]) > 3 * 200,
            "hidden line removed"
        );
        ui::TEST_THEME.with(|c| c.set(None));
    }

    /// Typed display modes resolve like the Blender app's (pure_core `lookup_mode` and
    /// ui.py `set_display_mode` messages).
    #[test]
    fn display_mode_names_resolve_like_the_blender_app() {
        use render::parse_mode;
        assert_eq!(parse_mode("rendered"), Ok(Mode::Rendered));
        assert_eq!(parse_mode("_Ghosted"), Ok(Mode::Ghosted));
        assert_eq!(parse_mode("sh"), Ok(Mode::Shaded));
        assert_eq!(parse_mode("XRay"), Ok(Mode::XRay));
        assert_eq!(parse_mode("Technical"), Ok(Mode::Technical));
        assert_eq!(parse_mode("pen"), Ok(Mode::Pen));
        assert_eq!(parse_mode("Artistic"), Ok(Mode::Artistic));
        assert_eq!(parse_mode("_Mono"), Ok(Mode::Monochrome));
        assert_eq!(
            parse_mode("Arctic"),
            Err("the Arctic display mode is not implemented yet".into())
        );
        assert_eq!(parse_mode(""), Err("no display mode given".into()));
        assert!(parse_mode("bogus")
            .unwrap_err()
            .contains("unknown display mode"));
        for m in Mode::IMPLEMENTED {
            assert_eq!(parse_mode(m.name()), Ok(m));
            assert_eq!(mode_named(mode_name(m)), Some(m));
        }
    }

    /// Perspective views sort glass by distance from the eye: of two half-clear layers
    /// the nearer (green, z = 1, the eye above) is blended last, in either document
    /// order.
    #[test]
    fn perspective_glass_is_sorted_from_the_eye() {
        fn quad(z: f64, color: [u8; 4], id: u8) -> document::Object {
            document::Object {
                id: [id; 16],
                color,
                geometry: document::Geometry::Mesh {
                    vertices: vec![
                        [-5.0, -5.0, z],
                        [5.0, -5.0, z],
                        [5.0, 5.0, z],
                        [-5.0, 5.0, z],
                    ],
                    triangles: vec![[0, 1, 2], [0, 2, 3]],
                },
            }
        }
        let (green, red) = ([0, 200, 0, 128], [200, 0, 0, 128]);
        for objects in [
            vec![quad(1.0, green, 1), quad(0.0, red, 2)],
            vec![quad(0.0, red, 2), quad(1.0, green, 1)],
        ] {
            let doc = Document {
                objects,
                locked: Default::default(),
                ..Default::default()
            };
            let (w, h) = (64u32, 64u32);
            let mut scene = Scene::new(doc, w as f64, h as f64);
            scene.active = 1; // Perspective
            scene.maximize(true);
            let cam = &mut scene.views[1].camera;
            assert!(!cam.parallel);
            cam.zoom_extents([-5.0, -5.0, 0.0], [5.0, 5.0, 1.0]);
            let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
            let mut renderer = Renderer::new(&gpu, render::viewport_format(&gpu));
            scene.upload(&gpu, &mut renderer);
            let t = render::Offscreen::new(&gpu, w, h);
            scene.draw(&gpu, &renderer, &t.color_view, &t.depth_view);
            let px = t.read(&gpu);
            // Sampled in the -x, -y quadrant, clear of the coloured X axis (theme AXIS_X
            // red, which would add red under both layers). Correct order measured G 90 /
            // R 65 on the dark theme.
            let at = ((h / 2 - 7) * w + w / 2 - 9) as usize * 4;
            let p = [px[at], px[at + 1], px[at + 2]];
            assert!(p[1] > p[0] + 6, "the nearer glass is drawn last: {p:?}");
        }
    }

    /// Shading is linear light: a 50 % grey (sRGB 128) face tilted 60 degrees, normal
    /// (0, -0.866, 0.5) in view space, lit by today's Workbench studio.sl model
    /// (render::STUDIO_ROUGHNESS) shows 65 when its colour is first decoded to linear
    /// light, and 94 if the shader lit the sRGB value directly (both computed with the
    /// same model). The shader-encoded fallback (a surface with no sRGB view) matches
    /// the sRGB target.
    #[test]
    fn shading_is_linear_light_on_both_target_kinds() {
        let tilt = 60f64.to_radians();
        let (c, s) = (tilt.cos() * 5.0, tilt.sin() * 5.0);
        let quad = document::Object {
            id: [1; 16],
            color: [128, 128, 128, 255],
            geometry: document::Geometry::Mesh {
                vertices: vec![[-5.0, -c, -s], [5.0, -c, -s], [5.0, c, s], [-5.0, c, s]],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        };
        let doc = Document {
            objects: vec![quad],
            ..Default::default()
        };
        let (w, h) = (64u32, 64u32);
        let mut scene = Scene::new(doc, w as f64, h as f64);
        scene.active = 0;
        scene.maximize(true);
        scene.views[0].camera.zoom_extents([-8.0; 3], [8.0; 3]);
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let t = render::Offscreen::new(&gpu, w, h);
        let mut shown = vec![];
        for (format, view) in [
            (render::viewport_format(&gpu), &t.color_view),
            (render::UI_FORMAT, &t.ui_view),
        ] {
            let mut renderer = Renderer::new(&gpu, format);
            scene.upload(&gpu, &mut renderer);
            scene.draw(&gpu, &renderer, view, &t.depth_view);
            let px = t.read(&gpu);
            let at = |x: u32, y: u32| px[((y * w + x) * 4) as usize];
            // Inside the face, clear of its edges and the grid (which shows through no
            // opaque face); one row above its lower edge's anti-aliased fringe, which
            // today's 1 px region framing (`Camera::region`) brings up to row h/2 + 2.
            shown.push(at(w / 2 + 6, h / 2 + 1) as i32);
        }
        for face in shown {
            assert!((face - 65).abs() <= 2, "lit face {face}");
        }
    }

    /// Pane layout, offscreen: 3View's panes render at their rectangles' pixel sizes;
    /// orbiting or re-planing one pane leaves another's pixels unchanged; splitting,
    /// dragging the divider and closing resize the captured frames exactly.
    #[test]
    fn panes_render_at_their_rects_and_keep_their_own_cameras() {
        let quad = document::Object {
            id: [1; 16],
            color: [50, 50, 200, 255],
            geometry: document::Geometry::Mesh {
                // Half a unit above the CPlane (on z = 0 the face z-fights the grid) and
                // 6 x 6 units, so the face itself -- not only its anti-aliased rim --
                // shows in the small panes under today's dimmer studio light.
                vertices: vec![
                    [1.0, -3.0, 0.5],
                    [7.0, -3.0, 0.5],
                    [7.0, 3.0, 0.5],
                    [1.0, 3.0, 0.5],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        };
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let doc = Document {
            objects: vec![quad],
            ..Default::default()
        };
        let mut s = Scene::new(doc, 200.0, 120.0);
        s.three_views();
        let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, THREE_VIEWS);
        assert_eq!(s.active, 1, "Perspective is active");
        assert!(s.views[0].camera.parallel && s.views[2].camera.parallel);
        assert!(!s.views[1].camera.parallel);
        assert_eq!(s.views[2].camera.cplane, camera::CPLANE_FRONT);
        let g = VIEW_GAP - VIEW_GAP_AFTER;
        let size = |s: &Scene, k| {
            let (w, h, _) = s.capture(&gpu, k).unwrap();
            (w, h)
        };
        // Pixel sizes from the rects: the left column gives up the smaller half of the
        // gap, Perspective (after the divider) the larger; Perspective is full height.
        // Across the horizontal divider the TOP pane gives up the larger half (today
        // splits in Blender's y-up frame).
        assert_eq!(
            size(&s, 0),
            ((100.0 - g) as u32, (60.0 - VIEW_GAP_AFTER) as u32)
        );
        assert_eq!(size(&s, 1), ((100.0 - (VIEW_GAP - g)) as u32, 120));
        for v in &mut s.views {
            v.camera.zoom_extents([-8.0; 3], [8.0; 3]);
        }
        let top = s.capture(&gpu, 0).unwrap().2;
        // Wires are anti-aliased (a 1 px line on a pixel boundary inks two pixels at
        // half strength), so a pixel counts when clearly bluer than the grey ground.
        let blue = |px: &[u8]| {
            px.chunks(4)
                .filter(|p| p[2] as i32 > p[1] as i32 + 30)
                .count()
        };
        assert!(blue(&top) > 20, "the quad shows in Top");
        s.views[1].camera.orbit(40.0, 25.0);
        s.views[1].camera.cplane = camera::CPLANE_RIGHT;
        assert_eq!(s.capture(&gpu, 0).unwrap().2, top, "Top did not move");
        assert_eq!(s.views[0].camera.cplane, camera::CPLANE_TOP);
        // Split Top side by side, drag the new divider, close: frames follow.
        s.active = 0;
        s.split_view(false).unwrap();
        assert_eq!(s.active, 3);
        // 100 px column: 50 - 2 before the new divider, 50 - 3 - 2 after it.
        assert_eq!((size(&s, 0).0, size(&s, 3).0), (48, 45));
        let at = s.rects[0][2];
        layout::move_divider(&mut s.rects, true, at, 0.1);
        s.layout_views();
        assert_eq!(size(&s, 0).0, (20.0 - g) as u32);
        assert_eq!(size(&s, 3).0, (80.0 - VIEW_GAP) as u32);
        s.close_view().unwrap();
        assert_eq!(s.rects, layout::three());
        assert_eq!(
            size(&s, 0),
            ((100.0 - g) as u32, (60.0 - VIEW_GAP_AFTER) as u32)
        );
        assert_eq!(
            s.views[1].camera.cplane,
            camera::CPLANE_RIGHT,
            "kept its CPlane"
        );
    }

    /// `render_readback`: the resolved colour as `capture` gives it, and sample-0 depth
    /// in [0, 1] -- a face where it drew, nearer for a nearer face, 1.0 where nothing.
    #[test]
    fn render_readback_gives_colour_and_sample0_depth() {
        let quad = |z: f64, id: u8| document::Object {
            id: [id; 16],
            // Blue: the theme X axis (AXIS_X) is red and runs under the face.
            color: [50, 50, 200, 255],
            geometry: document::Geometry::Mesh {
                vertices: vec![[1.0, -1.0, z], [7.0, -1.0, z], [7.0, 1.0, z], [1.0, 1.0, z]],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        };
        let gpu = Gpu::new(None, Gpu::instance()).expect("a GPU adapter");
        let mut depths = vec![];
        for z in [0.0, 3.0] {
            let doc = Document {
                objects: vec![quad(z, 1)],
                ..Default::default()
            };
            let mut scene = Scene::new(doc, 64.0, 64.0);
            scene.active = 0;
            scene.maximize(true);
            // Framed tighter since the views frame twice as wide (camera::VIEWPORT_ZOOM).
            scene.views[0].camera.zoom_extents([-4.0; 3], [4.0; 3]);
            let (w, h, rgba, depth) = scene.render_readback(&gpu, 0).unwrap();
            assert_eq!(depth.len(), (w * h) as usize);
            assert_eq!(
                rgba,
                scene.capture(&gpu, 0).unwrap().2,
                "same colour as capture"
            );
            // Off-centre and not square, so a transposed or shifted read is caught:
            // every pixel the face coloured has a face depth.
            let mut face = vec![];
            for k in 0..(w * h) as usize {
                let p = &rgba[k * 4..k * 4 + 3];
                if p[2] as i32 > p[1] as i32 + 60 {
                    face.push(depth[k]);
                }
            }
            assert!(face.len() > 20, "the face drew");
            assert!(face.iter().all(|d| *d < 1.0), "colour and depth agree");
            let centre = face.iter().sum::<f32>() / face.len() as f32;
            assert!(centre > 0.0 && centre < 1.0, "the face: {centre}");
            assert_eq!(depth[0], 1.0, "nothing drawn in the corner");
            depths.push(centre);
        }
        assert!(depths[1] < depths[0], "a nearer face is nearer: {depths:?}");
    }

    /// Display modes are saved per pane with the layout; a layout saved before per-pane
    /// modes keeps the current mode, and an unknown mode name is refused.
    #[test]
    fn pane_modes_round_trip_through_the_layout() {
        let mut s = Scene::new(Document::default(), 400.0, 300.0);
        s.views[2].mode = Mode::Wireframe;
        let saved = s.layout_json();
        let mut t = Scene::new(Document::default(), 400.0, 300.0);
        t.restore_layout(&saved).unwrap();
        let modes: Vec<Mode> = t.views.iter().map(|v| v.mode).collect();
        use Mode::{Shaded as S, Wireframe as W};
        assert_eq!(modes, [S, S, W, S]);
        // Older layouts have no "mode": the current active pane's mode applies.
        let mut old: serde_json::Value = serde_json::from_str(&saved).unwrap();
        for v in old["views"].as_array_mut().unwrap() {
            v.as_object_mut().unwrap().remove("mode");
        }
        let mut u = Scene::new(Document::default(), 400.0, 300.0);
        let k = u.active;
        u.views[k].mode = W;
        u.restore_layout(&old.to_string()).unwrap();
        assert!(u.views.iter().all(|v| v.mode == W));
        // An unknown name (Arctic is recognised but not built natively yet).
        old["views"][0]["mode"] = "arctic".into();
        let before = u.layout_json();
        assert!(u.restore_layout(&old.to_string()).is_err());
        assert_eq!(u.layout_json(), before, "a refused layout changes nothing");
    }

    /// Initial scene / thumbnail camera framing for curved NURBS uses tight exact curve
    /// bounds (`geom::bounds` -> `pure_core`), never the loose control-point hull and
    /// never under-shooting extrema between coarse bootstrap wire samples.
    #[test]
    fn scene_and_thumbnail_framing_use_tight_curve_bounds() {
        let wave = document::NurbsCurve {
            order: 4,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, //
                2.0, 0.0, 60.0, 1.0, //
                5.0, 0.0, -40.0, 1.0, //
                8.0, 0.0, 0.0, 1.0, //
            ],
            rational: false,
        };
        let s19 = 19.0_f64.sqrt();
        let eval_z = |t: f64| 180.0 * t - 480.0 * t * t + 300.0 * t * t * t;
        let want_zmin = eval_z((8.0 + s19) / 15.0);
        let want_zmax = eval_z((8.0 - s19) / 15.0);
        let want_lo = [0.0, 0.0, want_zmin];
        let want_hi = [8.0, 0.0, want_zmax];

        let doc = Document {
            objects: vec![document::Object {
                id: [9; 16],
                color: [10, 40, 90, 255],
                geometry: document::Geometry::Curve(wave),
            }],
            ..Default::default()
        };
        let scene = Scene::new(doc, 800.0, 600.0);
        let persp = &scene.views[1].camera;

        let mut want_cam = Camera::named("Perspective", 800.0, 600.0).unwrap();
        want_cam.x0 = persp.x0;
        want_cam.y0 = persp.y0;
        want_cam.width = persp.width;
        want_cam.height = persp.height;
        want_cam.zoom_extents(want_lo, want_hi);

        let mut hull_cam = want_cam;
        hull_cam.zoom_extents([0.0, 0.0, -40.0], [8.0, 0.0, 60.0]);
        assert!(
            persp.distance < hull_cam.distance * 0.5,
            "tight distance {} should be much smaller than hull {}",
            persp.distance,
            hull_cam.distance
        );
        for i in 0..3 {
            assert!(
                (persp.target[i] - want_cam.target[i]).abs() < 1e-9,
                "target[{i}]: {} vs {}",
                persp.target[i],
                want_cam.target[i]
            );
        }
        assert!(
            (persp.distance - want_cam.distance).abs() < 1e-9,
            "distance: {} vs {}",
            persp.distance,
            want_cam.distance
        );

        // Coarse bootstrap wire samples strictly under-shoot the analytical extremum,
        // confirming framing used exact `geom::bounds`, not only `tess::bounds`.
        let (_tess_lo, tess_hi) = tess::bounds(&scene.shaded, &scene.wires).unwrap();
        assert!(
            tess_hi[2] < want_zmax - 1e-5,
            "coarse wire samples {} should lie strictly inside exact {want_zmax}",
            tess_hi[2]
        );
    }
}

/// (generation, width, height), each pane's key, [`Renderer::views_drawn`] after.
type CachedPanes = ((u64, u32, u32), Vec<u64>, u64);

/// The viewports' image, kept between frames. Chrome-only frames (hover, menus, the
/// command line, panels) copy it instead of redrawing every view: a full scene draw on
/// each hover cost 500-1000 ms under load (owner report: dragging and curve creation lag).
/// `generation` must be bumped whenever the renderer's uploads change
/// ([`SceneCache::invalidate`]).
#[derive(Default)]
pub struct SceneCache {
    texture: Option<(wgpu::Texture, u32, u32, wgpu::TextureFormat)>,
    key: Option<u64>,
    generation: u64,
    /// The picture's panes: (generation and size, each pane's key, the renderer's
    /// [`Renderer::views_drawn`] after the picture was drawn).
    panes: Option<CachedPanes>,
    /// How many times the scene was actually drawn (tests and tracing).
    pub scene_draws: u64,
    /// Views drawn into the picture, whole or pane by pane (a per-frame work counter).
    pub views_drawn: u64,
}

impl SceneCache {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Draws `scene` into the cache when its [`Scene::draw_key`] changed, then copies the
    /// cache to `target` (which needs `COPY_DST`, the same size, and a copy-compatible
    /// format). `view_format` is the format the viewport draws through.
    #[allow(clippy::too_many_arguments)]
    pub fn present(
        &mut self,
        scene: &Scene,
        dev: &Gpu,
        renderer: &Renderer,
        depth: &wgpu::TextureView,
        target: &wgpu::Texture,
        view_format: Option<wgpu::TextureFormat>,
    ) {
        let size = (target.width(), target.height(), target.format());
        // Drawn already when the frame prepared it first (then only copied here).
        self.prepare(scene, dev, renderer, depth, size, view_format);
        let (tex, ..) = self.texture.as_ref().expect("cache texture");
        let mut enc = dev
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene cache copy"),
            });
        enc.copy_texture_to_texture(
            tex.as_image_copy(),
            target.as_image_copy(),
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        dev.queue.submit([enc.finish()]);
    }

    /// Draws `scene` into the cache for a target of `size` (width, height, format) when
    /// its key changed. It needs no target, so a frame draws its views before it waits
    /// for a window image (the wait then overlaps the drawing; OURS).
    pub fn prepare(
        &mut self,
        scene: &Scene,
        dev: &Gpu,
        renderer: &Renderer,
        depth: &wgpu::TextureView,
        size: (u32, u32, wgpu::TextureFormat),
        view_format: Option<wgpu::TextureFormat>,
    ) {
        let (w, h, format) = size;
        let key = scene.draw_key(self.generation, w, h);
        let fits =
            matches!(&self.texture, Some((_, tw, th, f)) if (*tw, *th, *f) == (w, h, format));
        if !fits {
            let views: Vec<wgpu::TextureFormat> = view_format.into_iter().collect();
            let t = dev.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("scene cache"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &views,
            });
            self.texture = Some((t, w, h, format));
            self.key = None;
            self.panes = None;
        }
        let (tex, ..) = self.texture.as_ref().expect("cache texture");
        if self.key != Some(key) {
            let view = tex.create_view(&wgpu::TextureViewDescriptor {
                format: view_format,
                ..Default::default()
            });
            let keys = scene.pane_keys();
            let whole = (self.generation, w, h);
            // Only the panes whose view changed, when nothing else did and no other draw
            // went through the renderer's targets since this picture (OURS).
            let changed: Option<Vec<usize>> = match &self.panes {
                Some((g, old, drawn))
                    if *g == whole
                        && old.len() == keys.len()
                        && *drawn == renderer.views_drawn() =>
                {
                    Some((0..keys.len()).filter(|&i| old[i] != keys[i]).collect())
                }
                _ => None,
            };
            let before = renderer.views_drawn();
            match &changed {
                Some(panes) => scene.redraw_panes(dev, renderer, &view, depth, panes),
                None => scene.draw(dev, renderer, &view, depth),
            }
            self.views_drawn += renderer.views_drawn() - before;
            self.panes = Some((whole, keys, renderer.views_drawn()));
            self.key = Some(key);
            self.scene_draws += 1;
        }
    }
}

/// How the main window opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowStart {
    pub maximized: bool,
    /// Logical size: the restored (un-maximized) size, or the window's size when not
    /// maximized.
    pub size: (u32, u32),
}

/// The main window at startup. Today's app (Blender's main window) opens maximized on
/// every start, direct or through the welcome window, and does not keep a size between
/// sessions (DERIVED: Blender's default initial window state is maximized; the app saves
/// no window geometry in its preferences). `--size W H` (scripted runs) opens at
/// exactly that size. Before this the window opened at winit's 800 x 600 default.
pub fn window_start(size: Option<(u32, u32)>) -> WindowStart {
    match size {
        Some(size) => WindowStart {
            maximized: false,
            size,
        },
        // OURS: the size it restores to when un-maximized.
        None => WindowStart {
            maximized: true,
            size: (1280, 800),
        },
    }
}

#[cfg(test)]
mod window_start_tests {
    #[test]
    fn the_window_opens_maximized_unless_a_size_is_given() {
        let w = super::window_start(None);
        assert!(w.maximized, "today's app opens maximized");
        assert!(w.size.0 > 800 && w.size.1 > 600, "never winit's 800 x 600");
        let s = super::window_start(Some((1600, 1000)));
        assert_eq!((s.maximized, s.size), (false, (1600, 1000)));
    }
}
