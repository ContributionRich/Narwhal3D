//! Pure viewport orientation, clip-range, and orthographic projection math (#367).

pub const VIEW_TOP: [f64; 4] = [1.0, 0.0, 0.0, 0.0];
#[allow(clippy::approx_constant)]
pub const VIEW_FRONT: [f64; 4] = [0.7071, 0.7071, 0.0, 0.0];
pub const VIEW_RIGHT: [f64; 4] = [0.5, 0.5, 0.5, 0.5];
pub const ORTHO_DISTANCE: f64 = 31.494;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewLabel {
    Perspective = 0,
    Top = 1,
    Front = 2,
    Right = 3,
    Custom = 4,
}

/// True if quaternions `a` and `b` represent the same rotation within `tol`
/// (accepting both `q` and `-q`).
pub fn quat_close(a: [f64; 4], b: [f64; 4], tol: f64) -> bool {
    let pos = (0..4).all(|i| (a[i] - b[i]).abs() <= tol);
    let neg = (0..4).all(|i| (a[i] + b[i]).abs() <= tol);
    pos || neg
}

/// Map a viewport's orientation quaternion and perspective flag to its label.
///
/// `is_persp` wins outright; otherwise orthographic quaternions are matched
/// against Top, Front, and Right in order, falling back to Custom.
pub fn quat_to_label(q: [f64; 4], is_persp: bool, tol: f64) -> ViewLabel {
    if is_persp {
        return ViewLabel::Perspective;
    }
    if quat_close(q, VIEW_TOP, tol) {
        return ViewLabel::Top;
    }
    if quat_close(q, VIEW_FRONT, tol) {
        return ViewLabel::Front;
    }
    if quat_close(q, VIEW_RIGHT, tol) {
        return ViewLabel::Right;
    }
    ViewLabel::Custom
}

/// Compute `(clip_start, clip_end)` for a viewport given orbit distance,
/// view location, scene bounding radius, and scene center.
pub fn clip_range_for(
    view_distance: f64,
    view_location: [f64; 3],
    scene_radius: f64,
    scene_center: [f64; 3],
) -> (f64, f64) {
    let d = if view_distance > 1e-6 {
        view_distance
    } else {
        1e-6
    };
    let dx = view_location[0] - scene_center[0];
    let dy = view_location[1] - scene_center[1];
    let dz = view_location[2] - scene_center[2];
    let off = (dx * dx + dy * dy + dz * dz).sqrt();
    let r = if scene_radius > 0.0 {
        scene_radius
    } else {
        0.0
    };
    let reach = d + off + r;
    let end = if 4.0 * reach > 1000.0 {
        4.0 * reach
    } else {
        1000.0
    };
    let s1 = 0.01 * d;
    let s2 = end * 1e-6;
    let mut start = 1e-5_f64;
    if s1 > start {
        start = s1;
    }
    if s2 > start {
        start = s2;
    }
    (start, end)
}

/// Hysteresis check: returns `true` when `(want_start, want_end)` differs from
/// `(have_start, have_end)` by more than a factor of 2 on either plane.
pub fn clip_range_needs_update(
    want_start: f64,
    want_end: f64,
    have_start: f64,
    have_end: f64,
) -> bool {
    let r0 = want_start / have_start.max(1e-12);
    let r1 = want_end / have_end.max(1e-12);
    let ok0 = (0.5..=2.0).contains(&r0);
    let ok1 = (0.5..=2.0).contains(&r1);
    !(ok0 && ok1)
}

/// World-space size of one screen pixel in an orthographic viewport.
///
/// OURS (#64): Derived from Blender's `BKE_camera_params_from_view3d` /
/// `BKE_camera_params_compute_viewplane`:
///   `ortho_scale = view_distance * sensor_size_mm / lens_mm`
///   `viewfac = max(region_w, region_h)`
///   `pixsize = (ortho_scale / viewfac) * 2.0`
pub fn ortho_pixsize(
    region_w: f64,
    region_h: f64,
    view_distance: f64,
    lens_mm: f64,
    sensor_size_mm: f64,
) -> f64 {
    if ![region_w, region_h, view_distance, lens_mm, sensor_size_mm]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0)
    {
        return 0.0;
    }
    let viewfac = region_w.max(region_h);
    let ortho_scale = view_distance * sensor_size_mm / lens_mm;
    let result = (ortho_scale / viewfac) * 2.0;
    if result.is_finite() && result > 0.0 {
        result
    } else {
        0.0
    }
}

/// Project a point in view coordinates `(x, y, z)` to 2D region pixel coordinates.
pub fn project_ortho_point(
    point: [f64; 3],
    region_w: f64,
    region_h: f64,
    view_distance: f64,
    lens_mm: f64,
    sensor_size_mm: f64,
) -> (f64, f64) {
    let [x, y, z] = point;
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return (0.0, 0.0);
    }
    let pixsize = ortho_pixsize(region_w, region_h, view_distance, lens_mm, sensor_size_mm);
    if pixsize <= 0.0 {
        return (0.0, 0.0);
    }
    let px = (region_w * 0.5) + (x / pixsize);
    let py = (region_h * 0.5) + (y / pixsize);
    if px.is_finite() && py.is_finite() {
        (px, py)
    } else {
        (0.0, 0.0)
    }
}

/// Return the orthographic `view_distance` for 1:1 scale at the given DPI,
/// or `None` when inputs are invalid or produce a non-finite / non-positive result.
///
/// OURS (#64): Targets the requested reference pixel density (default 96 DPI):
///   `pixels_per_mm = dpi / 25.4`
///   `pixels_per_unit = unit_scale_to_mm * pixels_per_mm`
///   `view_distance = (max(region_w, region_h) / (2.0 * pixels_per_unit)) * (lens_mm / sensor_size_mm)`
pub fn zoom_1to1_distance(
    region_w: f64,
    region_h: f64,
    unit_scale_to_mm: f64,
    dpi: f64,
    lens_mm: f64,
    sensor_size_mm: f64,
) -> Option<f64> {
    if ![
        region_w,
        region_h,
        unit_scale_to_mm,
        dpi,
        lens_mm,
        sensor_size_mm,
    ]
    .iter()
    .all(|v| v.is_finite() && *v > 0.0)
    {
        return None;
    }
    let pixels_per_mm = dpi / 25.4;
    let pixels_per_unit = unit_scale_to_mm * pixels_per_mm;
    let denominator = 2.0 * pixels_per_unit;
    if !denominator.is_finite() || denominator <= 0.0 {
        return None;
    }
    let result = (region_w.max(region_h) / denominator) * (lens_mm / sensor_size_mm);
    if result.is_finite() && result > 0.0 {
        Some(result)
    } else {
        None
    }
}

/// Convert two 3D world locations spanning `span` screen pixels into pixels-per-unit.
pub fn pixels_per_unit_from_points(a: [f64; 3], b: [f64; 3], span: f64) -> Option<f64> {
    if !span.is_finite() || span <= 0.0 || !a.iter().chain(b.iter()).all(|v| v.is_finite()) {
        return None;
    }
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    let world = (dx * dx + dy * dy + dz * dz).sqrt();
    if !world.is_finite() || world <= 0.0 {
        return None;
    }
    let ppu = span / world;
    (ppu.is_finite() && ppu > 0.0).then_some(ppu)
}

/// Merge `[-grid_extent, +grid_extent]^3` with `box_count` world-space AABBs
/// (`mins[i]`, `maxs[i]`) and return `(center, radius)`.
pub fn scene_extent_from_boxes(
    grid_extent: f64,
    mins: &[f64],
    maxs: &[f64],
) -> Option<([f64; 3], f64)> {
    if !grid_extent.is_finite() || grid_extent < 0.0 {
        return None;
    }
    if mins.len() != maxs.len() || !mins.len().is_multiple_of(3) {
        return None;
    }
    let mut lo = [-grid_extent; 3];
    let mut hi = [grid_extent; 3];
    for (mn, mx) in mins.chunks_exact(3).zip(maxs.chunks_exact(3)) {
        for i in 0..3 {
            if !mn[i].is_finite() || !mx[i].is_finite() {
                return None;
            }
            if mn[i] < lo[i] {
                lo[i] = mn[i];
            }
            if mx[i] > hi[i] {
                hi[i] = mx[i];
            }
        }
    }
    let center = [
        (lo[0] + hi[0]) * 0.5,
        (lo[1] + hi[1]) * 0.5,
        (lo[2] + hi[2]) * 0.5,
    ];
    let dx = hi[0] - lo[0];
    let dy = hi[1] - lo[1];
    let dz = hi[2] - lo[2];
    let radius = 0.5 * (dx * dx + dy * dy + dz * dz).sqrt();
    if center.iter().all(|v| v.is_finite()) && radius.is_finite() {
        Some((center, radius))
    } else {
        None
    }
}
