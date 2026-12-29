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
        // The pane title is at the upper left; reserve a title-height strip at the
        // top right as ui_core's corner-button boundary (OURS host placement).
        let b = core::box_for_region(cam.width, [0.0, cam.height - 20.0 * scale, 0.0, 0.0], scale)?;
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

/// The view a camera rotation looks along, named like SetView's views, or `None`
/// when it is not one of the six axis views.
pub fn axis_view_name(rotation: [f64; 4]) -> Option<&'static str> {
    let back = crate::camera::rotate(rotation, [0.0, 0.0, 1.0]);
    let names = [
        ([1.0, 0.0, 0.0], "Right"),
        ([-1.0, 0.0, 0.0], "Left"),
        ([0.0, 1.0, 0.0], "Back"),
        ([0.0, -1.0, 0.0], "Front"),
        ([0.0, 0.0, 1.0], "Top"),
        ([0.0, 0.0, -1.0], "Bottom"),
    ];
    names.into_iter().find_map(|(v, name)| {
        let dot = back[0] * v[0] + back[1] * v[1] + back[2] * v[2];
        (dot > 1.0 - 1e-9).then_some(name)
    })
}
