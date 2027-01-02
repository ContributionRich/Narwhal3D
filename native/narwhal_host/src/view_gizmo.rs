// SPDX-License-Identifier: GPL-3.0-or-later
//! Thin native adapter for the axis orientation gizmo (ui_core `view_gizmo`).
//!
//! One gizmo per visible pane, in that pane's top-right corner and following that
//! pane's camera. Geometry, colours, hit testing, snap targets and orbit math are
//! authored by ui_core in the whole frame's bottom-up pixel space; this module only
//! places the box and converts the host's top-down pointer coordinates.
use crate::camera::Camera;
use narwhal_ui_core::view_gizmo::{self as core, GizmoAxis, Rect};
use narwhal_ui_paint_wgpu::{decode_v4, PaintList};

#[derive(Clone, Debug)]
pub struct Gizmo {
    pub rotation: [f64; 4],
    /// `(x0, y0, size)` in whole-frame bottom-up pixels.
    pub box_: [f64; 3],
    pub region: [u32; 2],
    /// The front-most endpoint under the pointer.
    pub hover: Option<GizmoAxis>,
    /// The pointer is over the gizmo's circular footprint (draws the backdrop).
    pub inside: bool,
    pub scale: f64,
}

/// What a press on a gizmo grabbed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grab {
    pub pane: usize,
    pub axis: Option<GizmoAxis>,
    pub press: [f64; 2],
    pub last: [f64; 2],
    pub dragged: bool,
}

impl Gizmo {
    pub fn new(cam: &Camera, region: [u32; 2], scale: f64) -> Option<Self> {
        Self::under_title(cam, region, scale, scale)
    }

    /// [`Self::new`] under a pane title drawn at scale `title` (View > Text Size makes
    /// it larger than the gizmo).
    pub fn under_title(cam: &Camera, region: [u32; 2], scale: f64, title: f64) -> Option<Self> {
        // The pane title is at the upper left; reserve a title-height strip at the
        // top right as ui_core's corner-button boundary (OURS host placement).
        let b = core::box_for_region(cam.width, [0.0, cam.height - 20.0 * title, 0.0, 0.0], scale)?;
        Some(Self {
            rotation: cam.rotation,
            box_: [
                cam.x0 + b[0],
                region[1] as f64 - cam.y0 - cam.height + b[1],
                b[2],
            ],
            region,
            hover: None,
            inside: false,
            scale,
        })
    }

    /// OURS (owner review): drops the gizmo below the pane's button row (window
    /// y-down `row_bottom`) so its gap to that row equals its gap to the pane's
    /// right edge, which stays as placed. Refused (unchanged) when it would no
    /// longer fit in the pane.
    pub fn below_row(&mut self, cam: &Camera, row_bottom: f64) {
        let size = self.box_[2];
        let right_gap = cam.x0 + cam.width - (self.box_[0] + size);
        let top = row_bottom + right_gap;
        if !(right_gap.is_finite() && top.is_finite()) || top + size > cam.y0 + cam.height {
            return;
        }
        self.box_[1] = self.region[1] as f64 - top - size;
    }

    /// The gizmo's square box as window y-down `[x0, y0, x1, y1]`.
    pub fn window_box(&self) -> [f64; 4] {
        let [x, y, s] = self.box_;
        let h = self.region[1] as f64;
        [x, h - y - s, x + s, h - y]
    }

    fn rect(&self) -> Rect {
        Rect::square(self.box_[0], self.box_[1], self.box_[2])
    }

    fn point(&self, x: f64, y: f64) -> [f64; 2] {
        [x, self.region[1] as f64 - y]
    }

    /// Whether the top-down window point is over the gizmo's footprint.
    pub fn inside(&self, x: f64, y: f64) -> bool {
        let on = core::AxisGizmoOptions { enabled: true };
        core::pointer_inside(self.rect(), &on, self.point(x, y))
    }

    /// The front-most axis end-point under the top-down window point.
    pub fn hit(&self, x: f64, y: f64) -> Option<GizmoAxis> {
        let on = core::AxisGizmoOptions { enabled: true };
        let ends = core::layout(self.rotation, self.rect(), &on)?;
        core::hit(&ends, self.point(x, y))
    }

    /// Where `axis`'s end-point is drawn, as a top-down window point.
    pub fn endpoint(&self, axis: GizmoAxis) -> Option<(f64, f64)> {
        let on = core::AxisGizmoOptions { enabled: true };
        let e = core::layout(self.rotation, self.rect(), &on)?
            .into_iter()
            .find(|e| e.axis == axis)?;
        Some((e.center[0], self.region[1] as f64 - e.center[1]))
    }

    /// Updates the hover state for a pointer position; true when it changed.
    pub fn set_pointer(&mut self, at: Option<(f64, f64)>) -> bool {
        let (hover, inside) = match at {
            Some((x, y)) => (self.hit(x, y), self.inside(x, y)),
            None => (None, false),
        };
        let changed = hover != self.hover || inside != self.inside;
        self.hover = hover;
        self.inside = inside;
        changed
    }

    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        core::draw_list(
            self.rotation,
            self.box_,
            self.region,
            self.hover,
            self.inside,
            core::AxisGizmoColors::for_theme(crate::ui::theme()),
            0,
            core::GIZMO_FONT * self.scale,
            true,
        )
        .map_err(|e| format!("view gizmo draw: {e:?}"))
    }

    pub fn list(&self) -> Result<PaintList, String> {
        decode_v4(&self.bytes()?).map_err(|e| format!("view gizmo decode: {e:?}"))
    }
}
