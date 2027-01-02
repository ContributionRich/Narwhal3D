// SPDX-License-Identifier: GPL-3.0-or-later
//! Viewport camera in the app's terms: a target (`view_location`), a camera-to-world
//! rotation quaternion `(w, x, y, z)` and a distance, as the current viewport keeps them.
//! Orbit is ui_core's `orbit_around_pivot` at its default sensitivity; the mouse-button
//! mapping is ui_core's navigation table (`narwhal_ui_nav_map`).

use narwhal_ui_core::orbit_pivot::{orbit_around_pivot, DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX};

pub type P3 = [f64; 3];
/// Row-major 4x4 (the selection core's convention: `clip = M * [x, y, z, 1]`).
pub type M4 = [f64; 16];

/// OURS: 50 mm lens on a 36 mm sensor across the larger viewport side.
pub const LENS_MM: f64 = 50.0;
pub const SENSOR_MM: f64 = 36.0;
/// MEASURED (ui_core `view_math::ortho_pixsize`, the formula today's app projects with:
/// `ortho_scale = dist * sensor / lens`, then `* 2.0`; Blender's viewport applies the
/// same `CAMERA_PARAM_ZOOM_INIT_PERSP = 2` to perspective views): a viewport frames
/// twice what a 50 mm lens on a 36 mm sensor would. Without it every default view showed
/// half the width of today's app (QA #6: a circle today shows was off-screen).
pub const VIEWPORT_ZOOM: f64 = 2.0;
/// OURS: one wheel notch scales the view distance by this factor.
pub const WHEEL_ZOOM_FACTOR: f64 = 1.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub target: P3,
    pub rotation: [f64; 4],
    pub distance: f64,
    pub width: f64,
    pub height: f64,
    /// Parallel (orthographic) projection; the scale is the perspective scale at the
    /// target distance, so switching keeps the target plane's size.
    pub parallel: bool,
    /// The viewport's top-left corner in window pixels: every pixel coordinate this
    /// camera takes or returns is a WINDOW coordinate.
    pub x0: f64,
    pub y0: f64,
    /// The view's construction plane: origin, x, y, z (unit, right-handed).
    pub cplane: [P3; 4],
    /// The lens length in mm on the [`SENSOR_MM`] sensor (PerspectiveAngle, #1494).
    pub lens: f64,
}

/// DollyZoom's lens range in mm (OURS).
pub const LENS_MIN_MM: f64 = 1.0;
pub const LENS_MAX_MM: f64 = 10000.0;

/// The world Top construction plane.
pub const CPLANE_TOP: [P3; 4] = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
/// The world Front construction plane (XZ, normal -Y).
pub const CPLANE_FRONT: [P3; 4] = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
/// The world Right construction plane (YZ, normal +X).
pub const CPLANE_RIGHT: [P3; 4] = [[0.0; 3], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];

/// MEASURED (views.py, from the reference application's default cameras): view
/// rotations `(w, x, y, z)` mapping view space to world, looking down view -Z.
pub const VIEW_TOP: [f64; 4] = [1.0, 0.0, 0.0, 0.0];
// The app stores the measured 4-digit value (normalized on use), not FRAC_1_SQRT_2.
#[allow(clippy::approx_constant)]
pub const VIEW_FRONT: [f64; 4] = [0.7071, 0.7071, 0.0, 0.0];
// Back: the measured 4-digit value as well (normalized on use).
#[allow(clippy::approx_constant)]
pub const VIEW_BACK: [f64; 4] = [0.0, 0.0, 0.7071, 0.7071];
pub const VIEW_RIGHT: [f64; 4] = [0.5, 0.5, 0.5, 0.5];
pub const VIEW_PERSP: [f64; 4] = [0.836518, 0.482962, 0.129406, 0.224139];
/// MEASURED (views.py): camera distances from the origin target.
pub const PERSP_DISTANCE: f64 = 146.058;
pub const ORTHO_DISTANCE: f64 = 31.494;

/// One default named view: rotation, distance, projection and construction plane.
pub struct NamedView {
    pub name: &'static str,
    pub rotation: [f64; 4],
    pub distance: f64,
    pub parallel: bool,
    pub cplane: [P3; 4],
}

/// The default named views. Rotations and distances MEASURED (views.py); each parallel
/// view's construction plane faces it (the reference application's world Top/Front/Right CPlanes), and
/// Perspective uses the world Top CPlane.
pub const NAMED_VIEWS: [NamedView; 4] = [
    NamedView {
        name: "Top",
        rotation: VIEW_TOP,
        distance: ORTHO_DISTANCE,
        parallel: true,
        cplane: CPLANE_TOP,
    },
    NamedView {
        name: "Front",
        rotation: VIEW_FRONT,
        distance: ORTHO_DISTANCE,
        parallel: true,
        cplane: CPLANE_FRONT,
    },
    NamedView {
        name: "Right",
        rotation: VIEW_RIGHT,
        distance: ORTHO_DISTANCE,
        parallel: true,
        cplane: CPLANE_RIGHT,
    },
    NamedView {
        name: "Perspective",
        rotation: VIEW_PERSP,
        distance: PERSP_DISTANCE,
        parallel: false,
        cplane: CPLANE_TOP,
    },
];

/// The world Bottom, Back and Left views (help SetView World: parallel views of the
/// opposite sides): Top turned half a turn about world X, Front and Right half a turn
/// about world Z. DERIVED rotations; OURS: each keeps the CPlane of its opposite view
/// (SetView World sets the matching world CPlane, #1605). Not in [`NAMED_VIEWS`], which lists
/// only the default viewports' views.
pub const OPPOSITE_VIEWS: [NamedView; 3] = [
    NamedView {
        name: "Bottom",
        rotation: [0.0, 1.0, 0.0, 0.0],
        distance: ORTHO_DISTANCE,
        parallel: true,
        cplane: CPLANE_TOP,
    },
    NamedView {
        name: "Back",
        rotation: VIEW_BACK,
        distance: ORTHO_DISTANCE,
        parallel: true,
        cplane: CPLANE_FRONT,
    },
    NamedView {
        name: "Left",
        rotation: [0.5, 0.5, -0.5, -0.5],
        distance: ORTHO_DISTANCE,
        parallel: true,
        cplane: CPLANE_RIGHT,
    },
];

/// ui_core navigation actions (`NavAction` codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Rotate,
    Pan,
    Zoom,
    Dolly,
    /// MEASURED (navigate.py table): Shift+Alt+RMB tilts the view. Not built here or in
    /// today's app (`blender_op` is None): reported as not implemented.
    Tilt,
    /// Ctrl+Shift+Alt+RMB: camera lens length (not implemented, reported).
    Lens,
    /// Ctrl+Alt+RMB: rotate the camera (not implemented, reported).
    RotateCamera,
    Other,
}

impl Nav {
    /// The action's name in today's app's "View <action>: not implemented yet".
    pub fn name(self) -> &'static str {
        match self {
            Nav::Rotate => "rotate",
            Nav::Pan => "pan",
            Nav::Zoom => "zoom",
            Nav::Dolly => "dolly",
            Nav::Tilt => "tilt",
            Nav::Lens => "lens",
            Nav::RotateCamera => "rotate_camera",
            Nav::Other => "none",
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct NavActionReply {
    action: u32,
    blender_op: u32,
    implemented: u32,
    reserved: u32,
}

extern "C" {
    fn narwhal_ui_nav_map(
        op: u32,
        arg0: u32,
        mods: u32,
        output: *mut NavActionReply,
        output_bytes: usize,
    ) -> u32;
}

pub const MOD_CTRL: u32 = 1;
pub const MOD_SHIFT: u32 = 2;
pub const MOD_ALT: u32 = 4;

fn nav_map(op: u32, arg0: u32, mods: u32) -> Nav {
    let mut reply = NavActionReply::default();
    // SAFETY: valid, aligned output of the declared size.
    let status = unsafe {
        narwhal_ui_nav_map(
            op,
            arg0,
            mods & 7,
            &mut reply,
            std::mem::size_of::<NavActionReply>(),
        )
    };
    match (status, reply.action) {
        (0, 0) => Nav::Rotate,
        (0, 1) => Nav::Pan,
        (0, 2) => Nav::Zoom,
        (0, 3) => Nav::Dolly,
        (0, 4) => Nav::Tilt,
        (0, 5) => Nav::Lens,
        (0, 6) => Nav::RotateCamera,
        _ => Nav::Other,
    }
}

/// Right-button drag action for the modifiers. MEASURED (navigate.py / ui_core
/// `rmb_action`): an unmodified drag ROTATES a perspective view and PANS a parallel
/// one; Ctrl+Shift forces a parallel view to rotate.
pub fn rmb_action(perspective: bool, mods: u32) -> Nav {
    nav_map(0, perspective as u32, mods)
}

/// Wheel action for the modifiers.
pub fn scroll_action(mods: u32) -> Nav {
    nav_map(2, 0, mods)
}

fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

pub fn rotate(q: [f64; 4], v: P3) -> P3 {
    let p = qmul(
        qmul(q, [0.0, v[0], v[1], v[2]]),
        [q[0], -q[1], -q[2], -q[3]],
    );
    [p[1], p[2], p[3]]
}

fn axis_angle(axis: P3, angle: f64) -> [f64; 4] {
    let (s, c) = (angle / 2.0).sin_cos();
    [c, axis[0] * s, axis[1] * s, axis[2] * s]
}

impl Camera {
    /// OURS (#1099 feature contract): native axis-view operator: keep framing, align the construction grid with
    /// the snapped camera axes. Edge/corner navigation deliberately bypasses this.
    pub fn axis_view(&mut self, rotation: [f64; 4]) {
        self.rotation = rotation;
        self.parallel = true;
        self.cplane = [
            [0.0; 3],
            rotate(rotation, [1.0, 0.0, 0.0]),
            rotate(rotation, [0.0, 1.0, 0.0]),
            rotate(rotation, [0.0, 0.0, 1.0]),
        ];
    }

    /// OURS: the default perspective direction (looking down from the front-right).
    pub fn new(width: f64, height: f64) -> Self {
        let q = qmul(
            axis_angle([0.0, 0.0, 1.0], 35f64.to_radians()),
            axis_angle([1.0, 0.0, 0.0], 60f64.to_radians()),
        );
        Self {
            target: [0.0; 3],
            rotation: q,
            distance: 50.0,
            width,
            height,
            parallel: false,
            x0: 0.0,
            y0: 0.0,
            cplane: CPLANE_TOP,
            lens: LENS_MM,
        }
    }

    /// A default named view (`Top`, `Front`, `Right`, `Perspective`) or a world opposite
    /// view (`Bottom`, `Back`, `Left`), case-insensitive.
    pub fn named(name: &str, width: f64, height: f64) -> Option<Self> {
        let v = NAMED_VIEWS
            .iter()
            .chain(OPPOSITE_VIEWS.iter())
            .find(|v| v.name.eq_ignore_ascii_case(name))?;
        let n = v.rotation.iter().map(|c| c * c).sum::<f64>().sqrt();
        Some(Self {
            rotation: v.rotation.map(|c| c / n),
            distance: v.distance,
            parallel: v.parallel,
            cplane: v.cplane,
            ..Self::new(width, height)
        })
    }

    /// Sets the rotation and projection of a named view, keeping target and offset.
    pub fn set_named(&mut self, name: &str) -> bool {
        match Self::named(name, self.width, self.height) {
            Some(c) => {
                self.rotation = c.rotation;
                self.parallel = c.parallel;
                self.cplane = c.cplane;
                true
            }
            None => false,
        }
    }

    /// View direction (unit, toward the target).
    /// The view's right, up and toward-the-eye axes in world space.
    pub fn view_axes(&self) -> [P3; 3] {
        [
            rotate(self.rotation, [1.0, 0.0, 0.0]),
            rotate(self.rotation, [0.0, 1.0, 0.0]),
            rotate(self.rotation, [0.0, 0.0, 1.0]),
        ]
    }

    pub fn forward(&self) -> P3 {
        rotate(self.rotation, [0.0, 0.0, -1.0])
    }

    /// The view ray through world point `p`: origin and unit direction toward `p`.
    /// Parallel views start the ray far behind `p` along the view direction.
    pub fn ray_to(&self, p: P3) -> (P3, P3) {
        if self.parallel {
            let f = self.forward();
            let back = self.distance * 1e3;
            return ([0, 1, 2].map(|i| p[i] - f[i] * back), f);
        }
        let e = self.eye();
        let d = [p[0] - e[0], p[1] - e[1], p[2] - e[2]];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-300);
        (e, d.map(|c| c / n))
    }

    /// Whether window pixel `(x, y)` lies in this viewport.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x0 && x < self.x0 + self.width && y >= self.y0 && y < self.y0 + self.height
    }

    pub fn eye(&self) -> P3 {
        let back = rotate(self.rotation, [0.0, 0.0, self.distance]);
        [
            self.target[0] + back[0],
            self.target[1] + back[1],
            self.target[2] + back[2],
        ]
    }

    /// Tangent of half the field of view across the larger side.
    fn half_tan(&self) -> f64 {
        VIEWPORT_ZOOM * SENSOR_MM / (2.0 * self.lens)
    }

    /// The viewport's shorter over longer region side (1 for an empty region).
    fn short_over_long(&self) -> f64 {
        let (w, h) = self.region_size();
        match w.min(h) > 0.0 {
            true => w.min(h) / w.max(h),
            false => 1.0,
        }
    }

    /// Half the angle of view across the viewport's SHORTER side, in degrees
    /// (PerspectiveAngle, #1494).
    pub fn half_angle_deg(&self) -> f64 {
        (self.half_tan() * self.short_over_long())
            .atan()
            .to_degrees()
    }

    /// DollyZoom (#1800): the lens becomes `lens` (clamped to [`LENS_MIN_MM`],
    /// [`LENS_MAX_MM`]) and the eye moves along the view direction by the same ratio,
    /// so the plane through the target keeps its size on screen; the target stays.
    pub fn dolly_zoom(&mut self, lens: f64) {
        let lens = lens.clamp(LENS_MIN_MM, LENS_MAX_MM);
        self.distance *= lens / self.lens;
        self.lens = lens;
    }

    /// Sets the lens so half the angle of view across the shorter side is `degrees`
    /// (0 < degrees < 90); eye and target stay.
    pub fn set_half_angle_deg(&mut self, degrees: f64) {
        let half_tan = degrees.to_radians().tan() / self.short_over_long();
        self.lens = VIEWPORT_ZOOM * SENSOR_MM / (2.0 * half_tan);
    }

    /// MEASURED (parity frame/pick at 1920x1200 and 2560x1348: the same pixels pick the
    /// same world points only with this): today's Blender region is the pane's outer
    /// rectangle grown by 1 px on every side, in whole pixels, and its vertical centre
    /// sits 1 px higher (Blender's y-up pixel rows). Returns the region centre's offset
    /// from this rectangle's centre (pixels, y down) and the region's larger side, which
    /// sets the scale (`ortho_pixsize`'s `viewfac`).
    pub fn region(&self) -> (f64, f64, f64) {
        let (l, r) = (self.x0.round() - 1.0, (self.x0 + self.width).round() + 1.0);
        let (t, b) = (self.y0.round() - 1.0, (self.y0 + self.height).round() + 1.0);
        let dx = (l + r) / 2.0 - (self.x0 + self.width / 2.0);
        let dy = (t + b) / 2.0 - 1.0 - (self.y0 + self.height / 2.0);
        (dx, dy, (r - l).max(b - t).max(1.0))
    }

    /// The near and far distances of a perspective view.
    pub(crate) fn clip(&self) -> (f64, f64) {
        (self.distance * 1e-3, self.distance * 1e3)
    }

    /// World-to-clip matrix, row-major, depth 0..1 (GPU convention).
    pub fn view_projection(&self) -> M4 {
        let x = rotate(self.rotation, [1.0, 0.0, 0.0]);
        let y = rotate(self.rotation, [0.0, 1.0, 0.0]);
        let z = rotate(self.rotation, [0.0, 0.0, 1.0]);
        let e = self.eye();
        let d = |a: P3| -(a[0] * e[0] + a[1] * e[1] + a[2] * e[2]);
        let view = [
            x[0],
            x[1],
            x[2],
            d(x),
            y[0],
            y[1],
            y[2],
            d(y),
            z[0],
            z[1],
            z[2],
            d(z),
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        let t = self.half_tan();
        let (rdx, rdy, viewfac) = self.region();
        let (sx, sy) = (
            viewfac / (self.width.max(1e-9) * t),
            viewfac / (self.height.max(1e-9) * t),
        );
        // The region centre's offset in NDC (y up).
        let (tx, ty) = (
            2.0 * rdx / self.width.max(1e-9),
            -2.0 * rdy / self.height.max(1e-9),
        );
        if self.parallel {
            // Orthographic: the perspective scale at the target plane; depth spans
            // +-1000 distances around the eye so nothing in front or behind is clipped.
            let (ox, oy) = (sx / self.distance, sy / self.distance);
            let (n, f) = (-self.distance * 1e3, self.distance * 1e3);
            let proj = [
                ox,
                0.0,
                0.0,
                tx,
                0.0,
                oy,
                0.0,
                ty,
                0.0,
                0.0,
                -1.0 / (f - n),
                -n / (f - n),
                0.0,
                0.0,
                0.0,
                1.0,
            ];
            return mul(&proj, &view);
        }
        let (n, f) = self.clip();
        let proj = [
            sx,
            0.0,
            -tx,
            0.0,
            0.0,
            sy,
            -ty,
            0.0,
            0.0,
            0.0,
            f / (n - f),
            n * f / (n - f),
            0.0,
            0.0,
            -1.0,
            0.0,
        ];
        mul(&proj, &view)
    }

    /// World units per screen pixel at view depth `depth`.
    pub fn units_per_pixel_at(&self, depth: f64) -> f64 {
        if self.parallel {
            return 1.0 / self.pixels_per_unit();
        }
        2.0 * self.half_tan() * depth / self.region().2
    }

    /// Screen pixels per world unit at the target distance.
    pub fn pixels_per_unit(&self) -> f64 {
        self.region().2 / (2.0 * self.half_tan() * self.distance)
    }

    /// Fits a bounding box in view, keeping the direction.
    pub fn zoom_extents(&mut self, lo: P3, hi: P3) {
        self.target = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        let r = 0.5
            * ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2))
                .sqrt()
                .max(1e-6);
        let aspect = self.width.min(self.height) / self.width.max(self.height);
        let t = self.half_tan() * aspect;
        self.distance = r * 1.1 / t.atan().sin();
    }

    /// Zoom Extents / Selected as today's app frames them. MEASURED (today's `Zoom`
    /// runs Blender's `view3d.view_all(center=False)` / `view_selected`;
    /// view3d_navigate_view_all.cc `view3d_from_minmax` + view3d_utils.cc
    /// `ED_view3d_radius_to_dist`): the target is the box centre; the box's LARGEST
    /// side (not its diagonal) times `VIEW3D_MARGIN = 1.4` is the diameter, the
    /// distance is `radius / tan(fov/2)` with the viewport's 2x zoom (`half_tan`, the
    /// same for parallel views: `radius / (sensor / lens)`), times the region's
    /// long/short side ratio. A parallel view of a single point only recentres.
    /// Blender's near-clip floor (`clip_start * 1.5`) is not applied: our near clip
    /// follows the distance.
    pub fn view_all(&mut self, lo: P3, hi: P3) {
        self.target = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        let size = (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max);
        if self.parallel && size < 1e-4 {
            return;
        }
        let radius = size / 2.0 * 1.4;
        let (winx, winy) = self.region_size();
        let aspect = if winx > 0.0 && winy > 0.0 {
            (winx / winy).max(winy / winx)
        } else {
            1.0
        };
        let d = radius / self.half_tan() * aspect;
        if d.is_finite() && d > 0.0 {
            self.distance = d;
        }
    }

    /// The Blender region's width and height in pixels (see `region`).
    pub fn region_size(&self) -> (f64, f64) {
        let (l, r) = (self.x0.round() - 1.0, (self.x0 + self.width).round() + 1.0);
        let (t, b) = (self.y0.round() - 1.0, (self.y0 + self.height).round() + 1.0);
        (r - l, b - t)
    }

    pub fn orbit(&mut self, dx: f64, dy: f64) {
        let pivot = self.target;
        self.orbit_about(pivot, dx, dy);
    }

    /// Orbits around `pivot` (MEASURED ui.py `_step_pivot_orbit`: "Rotate View Around
    /// Gumball" turns the view around the Gumball origin): the target moves with the
    /// turn, so the pivot stays where it was on screen.
    pub fn orbit_about(&mut self, pivot: P3, dx: f64, dy: f64) {
        if let Some(step) = orbit_around_pivot(
            self.target,
            self.rotation,
            pivot,
            // ui_core takes the host's pointer delta with y UP (Blender's event
            // coordinates, as ui.py `_step_pivot_orbit` passes them); ours is y down.
            dx,
            -dy,
            DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
        ) {
            self.target = step.view_location;
            self.rotation = step.view_rotation_wxyz;
        }
    }

    /// Pans so the scene follows the pointer (pixels, y down).
    /// Turns the view about its own direction (TiltView, #1464): the up vector goes
    /// right-handed about it, so the picture turns anticlockwise. Eye and target stay.
    pub fn tilt(&mut self, degrees: f64) {
        let q = qmul(
            self.rotation,
            axis_angle([0.0, 0.0, -1.0], degrees.to_radians()),
        );
        let n = q.iter().map(|x| x * x).sum::<f64>().sqrt();
        self.rotation = q.map(|x| x / n);
    }

    /// Turns the view about the world `axis` through the eye (RotateCamera, #1519): the
    /// eye and distance stay and the target swings around the eye, right-handed.
    pub fn turn_about_eye(&mut self, axis: P3, degrees: f64) {
        let n = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        if n == 0.0 || !degrees.is_finite() {
            return;
        }
        let eye = self.eye();
        let q = qmul(
            axis_angle(axis.map(|c| c / n), degrees.to_radians()),
            self.rotation,
        );
        let m = q.iter().map(|x| x * x).sum::<f64>().sqrt();
        self.rotation = q.map(|x| x / m);
        let back = rotate(self.rotation, [0.0, 0.0, self.distance]);
        self.target = [eye[0] - back[0], eye[1] - back[1], eye[2] - back[2]];
    }

    /// Turns the eye about world Z through the target by `degrees`, right-handed (an
    /// anticlockwise turn seen from above); target and distance stay (Turntable, #1578).
    pub fn spin_about_target(&mut self, degrees: f64) {
        if !degrees.is_finite() {
            return;
        }
        let q = qmul(
            axis_angle([0.0, 0.0, 1.0], degrees.to_radians()),
            self.rotation,
        );
        let n = q.iter().map(|x| x * x).sum::<f64>().sqrt();
        self.rotation = q.map(|x| x / n);
    }

    /// The target moves to `p` (MoveTargetToObjects, #1577). OURS: a perspective eye
    /// stays and turns the shortest way to look at `p` (the distance becomes eye to
    /// `p`); a parallel view keeps its direction and slides so `p` is the target.
    pub fn move_target_to(&mut self, p: P3) {
        if !p.iter().all(|c| c.is_finite()) {
            return;
        }
        let eye = self.eye();
        let to = [p[0] - eye[0], p[1] - eye[1], p[2] - eye[2]];
        let len = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
        if self.parallel || len < 1e-9 {
            self.target = p;
            return;
        }
        let f0 = self.forward();
        let f1 = to.map(|c| c / len);
        let d = f0[0] * f1[0] + f0[1] * f1[1] + f0[2] * f1[2];
        let axis = [
            f0[1] * f1[2] - f0[2] * f1[1],
            f0[2] * f1[0] - f0[0] * f1[2],
            f0[0] * f1[1] - f0[1] * f1[0],
        ];
        let s = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        if s > 1e-12 || d < 0.0 {
            // Opposite directions: half a turn about the view's up axis.
            let (axis, angle) = if s > 1e-12 {
                (axis.map(|c| c / s), s.atan2(d))
            } else {
                (self.view_axes()[1], std::f64::consts::PI)
            };
            let q = qmul(axis_angle(axis, angle), self.rotation);
            let n = q.iter().map(|x| x * x).sum::<f64>().sqrt();
            self.rotation = q.map(|x| x / n);
        }
        self.distance = len;
        self.target = p;
    }

    /// The eye at `eye` looking at `target` (ViewportProperties, #99); false, and nothing
    /// changes, when those are one place or not finite. OURS: in the same direction as now
    /// the view keeps its turn; otherwise it stands upright (world Z up), and straight up or
    /// down it turns there the shortest way.
    pub fn look_from(&mut self, eye: P3, target: P3) -> bool {
        let back = [0, 1, 2].map(|k| eye[k] - target[k]);
        let len = (back[0] * back[0] + back[1] * back[1] + back[2] * back[2]).sqrt();
        if !(len.is_finite() && len > 1e-9) {
            return false;
        }
        let back = back.map(|c| c / len);
        let now = self.view_axes()[2];
        let turned = [0, 1, 2].map(|k| back[k] - now[k]);
        let flat = (back[0] * back[0] + back[1] * back[1]).sqrt();
        if turned.iter().any(|d| d.abs() > 1e-12) {
            if flat > 1e-9 {
                let right = [-back[1] / flat, back[0] / flat, 0.0];
                let up = [
                    -back[2] * right[1],
                    back[2] * right[0],
                    back[0] * right[1] - back[1] * right[0],
                ];
                let q = narwhal_ui_core::view_gizmo::quat_from_columns(right, up, back);
                self.rotation = q.unwrap_or(self.rotation);
            } else {
                // From the present eye, so that the target moves straight above or below it.
                self.target = [0, 1, 2].map(|k| target[k] + (back[k] - now[k]) * len);
                self.distance = len;
                let parallel = std::mem::replace(&mut self.parallel, false);
                self.move_target_to(target);
                self.parallel = parallel;
            }
        }
        (self.target, self.distance) = (target, len);
        true
    }

    pub fn pan(&mut self, dx: f64, dy: f64) {
        let s = 1.0 / self.pixels_per_unit();
        let x = rotate(self.rotation, [1.0, 0.0, 0.0]);
        let y = rotate(self.rotation, [0.0, 1.0, 0.0]);
        for k in 0..3 {
            self.target[k] += (-dx * x[k] + dy * y[k]) * s;
        }
    }

    /// The viewport title. MEASURED (ui.py `draw_viewport_label`: "The label is
    /// derived from the region's own orientation every frame so it stays correct when
    /// the user orbits"; views.py `quat_to_label`, tolerance 1e-3): Perspective for a
    /// perspective view, else Top / Front / Right when the rotation is one of those,
    /// else Custom.
    pub fn label(&self) -> &'static str {
        use narwhal_ui_core::view_math::{quat_to_label, ViewLabel};
        match quat_to_label(self.rotation, !self.parallel, 1e-3) {
            ViewLabel::Perspective => "Perspective",
            ViewLabel::Top => "Top",
            ViewLabel::Front => "Front",
            ViewLabel::Right => "Right",
            ViewLabel::Custom => "Custom",
        }
    }

    /// `notches > 0` zooms in.
    pub fn zoom(&mut self, notches: f64) {
        self.distance /= WHEEL_ZOOM_FACTOR.powf(notches);
    }

    /// Zooms about the window pixel `(px, py)`: the point under the cursor on the
    /// target plane stays under the cursor. MEASURED (ui.py `ZOOM_TO_MOUSE = True`:
    /// "Wheel zoom focuses on the initial cursor location ... the point under the
    /// cursor stayed within 0.1 px of it"). Holds for both projections: the target
    /// moves toward the cursor point by the same factor as the distance.
    pub fn zoom_at(&mut self, px: f64, py: f64, notches: f64) {
        let (o, d) = self.ray(px, py);
        let n = rotate(self.rotation, [0.0, 0.0, 1.0]);
        let denom: f64 = (0..3).map(|i| d[i] * n[i]).sum();
        if !denom.is_finite() || denom.abs() < 1e-12 {
            self.zoom(notches);
            return;
        }
        let t: f64 = (0..3).map(|i| (self.target[i] - o[i]) * n[i]).sum::<f64>() / denom;
        let p = [0, 1, 2].map(|i| o[i] + d[i] * t);
        let k = 1.0 / WHEEL_ZOOM_FACTOR.powf(notches);
        self.distance *= k;
        self.target = [0, 1, 2].map(|i| p[i] + (self.target[i] - p[i]) * k);
    }

    /// Dollies (MEASURED navigate.py: "pan a perspective view in/out"): the camera and
    /// its target move together along the view direction, the distance unchanged.
    /// OURS: one notch moves by the distance a wheel-notch zoom would remove.
    pub fn dolly(&mut self, notches: f64) {
        let step = self.distance * (1.0 - 1.0 / WHEEL_ZOOM_FACTOR.powf(notches));
        let forward = rotate(self.rotation, [0.0, 0.0, -1.0]);
        for (t, f) in self.target.iter_mut().zip(forward) {
            *t += f * step;
        }
    }

    /// Unit ray through a window pixel (y down): origin, direction.
    pub fn ray(&self, px: f64, py: f64) -> (P3, P3) {
        let (px, py) = (px - self.x0, py - self.y0);
        let t = self.half_tan();
        let (rdx, rdy, viewfac) = self.region();
        let m = viewfac / 2.0;
        let sx = (px - self.width / 2.0 - rdx) / m * t;
        let sy = (self.height / 2.0 + rdy - py) / m * t;
        if self.parallel {
            let on_target = rotate(self.rotation, [sx * self.distance, sy * self.distance, 0.0]);
            let p = [0, 1, 2].map(|i| self.target[i] + on_target[i]);
            return self.ray_to(p);
        }
        let d = rotate(self.rotation, [sx, sy, -1.0]);
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        (self.eye(), [d[0] / n, d[1] / n, d[2] / n])
    }
}

pub fn mul(a: &M4, b: &M4) -> M4 {
    let mut out = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_mapping_comes_from_ui_core() {
        assert_eq!(rmb_action(true, 0), Nav::Rotate);
        assert_eq!(rmb_action(false, 0), Nav::Pan);
        assert_eq!(rmb_action(false, MOD_CTRL | MOD_SHIFT), Nav::Rotate);
        assert_eq!(rmb_action(true, MOD_SHIFT), Nav::Pan);
        assert_eq!(rmb_action(true, MOD_CTRL), Nav::Zoom);
        assert_eq!(rmb_action(true, MOD_ALT), Nav::Dolly);
        assert_eq!(rmb_action(true, MOD_SHIFT | MOD_ALT), Nav::Tilt);
        assert_eq!(rmb_action(true, MOD_CTRL | MOD_ALT), Nav::RotateCamera);
        assert_eq!(rmb_action(true, 7), Nav::Lens);
        assert_eq!(scroll_action(0), Nav::Zoom);
        assert_eq!(scroll_action(MOD_ALT), Nav::Dolly);
    }

    /// Blender's view_all rule (see `view_all`), worked by hand for undo_history's three
    /// r=5 circles at x = 0, 15, 30: box 40 x 10 x 0, so the largest side (40, not the
    /// 41.2 diagonal) sets radius 28; region 1002 x 502 px.
    #[test]
    fn view_all_frames_the_largest_side_with_blender_margin() {
        for parallel in [true, false] {
            let mut c = Camera::new(1000.0, 500.0);
            c.parallel = parallel;
            c.view_all([-5.0, -5.0, 0.0], [35.0, 5.0, 0.0]);
            assert_eq!(c.target, [15.0, 0.0, 0.0]);
            let want = 28.0 / 0.72 * (1002.0 / 502.0);
            assert!((c.distance - want).abs() < 1e-9, "{} vs {want}", c.distance);
        }
        // A parallel view of one point only recentres.
        let mut c = Camera::new(1000.0, 500.0);
        c.parallel = true;
        let d0 = c.distance;
        c.view_all([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]);
        assert_eq!((c.target, c.distance), ([1.0, 2.0, 3.0], d0));
    }

    #[test]
    fn target_projects_to_the_viewport_centre() {
        let mut c = Camera::new(800.0, 600.0);
        c.target = [3.0, 4.0, 5.0];
        let m = c.view_projection();
        let p = [3.0, 4.0, 5.0, 1.0];
        let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * p[k]).sum::<f64>();
        let w = row(3);
        assert!(w > 0.0);
        // The target sits at today's region centre (see `region`): 1 px up here.
        let (rdx, rdy, _) = c.region();
        assert_eq!((rdx, rdy), (0.0, -1.0));
        assert!((row(0) / w).abs() < 1e-12 && (row(1) / w - 2.0 / 600.0).abs() < 1e-12);
        let (o, d) = c.ray(400.0 + rdx, 300.0 + rdy);
        let to = [3.0 - o[0], 4.0 - o[1], 5.0 - o[2]];
        let n = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
        assert!((to[0] / n - d[0]).abs() < 1e-12);
    }

    #[test]
    fn default_views_frame_what_todays_app_frames() {
        // QA #6: the parallel scale is today's `ortho_pixsize` (Blender's viewport).
        // Today's Blender region is the pane grown 1 px each side (see `region`).
        let top = Camera::named("Top", 600.0, 400.0).unwrap();
        let today = narwhal_ui_core::view_math::ortho_pixsize(
            602.0,
            402.0,
            ORTHO_DISTANCE,
            LENS_MM,
            SENSOR_MM,
        );
        assert!((top.units_per_pixel_at(top.distance) / today - 1.0).abs() < 1e-9);
        // Perspective: half the larger side subtends atan(2 * 36 / (2 * 50)).
        let p = Camera::named("Perspective", 600.0, 400.0).unwrap();
        let half = p.units_per_pixel_at(1.0) * 301.0;
        assert!((half - 0.72).abs() < 1e-9, "{half}");
    }

    #[test]
    fn orbit_keeps_the_target_and_distance() {
        let mut c = Camera::new(800.0, 600.0);
        c.target = [1.0, 2.0, 3.0];
        let before = c.eye();
        c.orbit(40.0, 10.0);
        assert_eq!(c.target, [1.0, 2.0, 3.0]);
        let e = c.eye();
        let dist = ((e[0] - 1.0).powi(2) + (e[1] - 2.0).powi(2) + (e[2] - 3.0).powi(2)).sqrt();
        assert!((dist - c.distance).abs() < 1e-9);
        assert_ne!(before, e);
    }
}
