//! Gumball widget geometry, solid shading and handle picking (OURS ABI 1, A4 #1).
//!
//! GPL-3.0-or-later.
//!
//! Owns what used to be `narwhal3d/gumball.py` `build` (with `_cone`, `_cube`,
//! `_sphere`, `_arrow`, `_scale_handle`, `_rotate_arc`, `_plane_handle`,
//! `_menu_ball`, `_origin_marker`, `_extrude_handle`, `_dashed_segment`,
//! `plane_visible`, `axis_faces_viewer`, `axis_edge_on`), `pick_scored` /
//! `menu_pick_tolerance_px`, and `ui.gumball_solid_triangles`. The Python side keeps
//! only the ctypes call and the bpy batches; there is no Python fallback.
//!
//! The widget is DISPLAY geometry (a screen-sized transform handle), never document
//! geometry: tessellating its cones and spheres is the viewport's business.
//!
//! Dimension provenance (MEASURED / DERIVED / OURS) is documented next to the
//! proportion table in `narwhal3d/gumball.py` (`SIZES_PX`, `PROPORTIONS`), which is the
//! host configuration passed in through [`Proportions`]. Error policy is OURS: any
//! non-finite input, bad pointer or short buffer fails closed without partial output.

/// Handle kinds, in the order of `gumball.py`'s kind strings.
pub const KIND_MOVE: u32 = 0;
pub const KIND_ROTATE: u32 = 1;
pub const KIND_SCALE: u32 = 2;
pub const KIND_ORIGIN: u32 = 3;
pub const KIND_PLANE: u32 = 4;
pub const KIND_EXTRUDE_HANDLE: u32 = 5;
pub const KIND_MENU: u32 = 6;
const KIND_COUNT: u32 = 7;

/// `axis` value of a handle that belongs to no axis (origin, menu).
pub const NO_AXIS: i32 = -1;

/// Axis colours, RGBA. OURS.
pub const AXIS_COLORS: [[f64; 4]; 3] = [
    [0.86, 0.16, 0.16, 1.0],
    [0.16, 0.68, 0.16, 1.0],
    [0.22, 0.38, 0.92, 1.0],
];
/// Origin marker and menu ball colour. OURS.
pub const ORIGIN_COLOR: [f64; 4] = [0.15, 0.15, 0.15, 1.0];
/// Sides of the arrow's cone tip. OURS: a rendering detail.
pub const CONE_SEGMENTS: usize = 16;
/// OURS: an axis within this angle of the view direction (or of the screen plane) is
/// hidden (or its rotate arc is).
pub const AXIS_HIDE_ANGLE_DEG: f64 = 12.0;
/// Which x/y diagonal the menu ball sits on (opposite the XY Move-2D window icon).
pub const MENU_BALL_DIAGONAL: (f64, f64) = (-1.0, -1.0);
/// The Scale handle sits on the side of its axis opposite the Move arrow.
pub const SCALE_HANDLE_SIGN: f64 = -1.0;
/// The menu ball's radial offset split over x and y. Deliberately the four-digit
/// value the retired Python used (not `FRAC_1_SQRT_2`), so the ball does not move.
#[allow(clippy::approx_constant)]
const MENU_DIAGONAL_FACTOR: f64 = 0.7071;
const EPS: f64 = 1e-9;
const SPHERE_RINGS: usize = 6;
const SPHERE_SEGMENTS: usize = 12;
/// Upper bound on tessellation counts accepted from the proportion table.
pub const MAX_SEGMENTS: f64 = 1024.0;
/// Upper bound on leader dashes per leader (dash length is a fraction of `size`).
const MAX_DASHES: f64 = 100_000.0;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_SHORT: u32 = 3;

type V3 = [f64; 3];

/// Widget proportions as fractions of the widget size (see `gumball.PROPORTIONS`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Proportions {
    pub arrow_tip: f64,
    pub arc_radius: f64,
    pub head_len: f64,
    pub head_half: f64,
    pub scale_half: f64,
    pub plane_at: f64,
    pub plane_size: f64,
    pub menu_at: f64,
    pub menu_radius: f64,
    pub extrude_radius: f64,
    pub scale_at: f64,
    pub extrude_at: f64,
    pub arc_span: f64,
    pub arc_segments: f64,
    pub origin_half: f64,
    pub menu_segments: f64,
    pub leader_dash: f64,
}

impl Proportions {
    fn fields(&self) -> [f64; 17] {
        [
            self.arrow_tip,
            self.arc_radius,
            self.head_len,
            self.head_half,
            self.scale_half,
            self.plane_at,
            self.plane_size,
            self.menu_at,
            self.menu_radius,
            self.extrude_radius,
            self.scale_at,
            self.extrude_at,
            self.arc_span,
            self.arc_segments,
            self.origin_half,
            self.menu_segments,
            self.leader_dash,
        ]
    }

    fn valid(&self) -> bool {
        self.fields().iter().all(|v| v.is_finite())
            && (0.0..=MAX_SEGMENTS).contains(&self.arc_segments)
            && (0.0..=MAX_SEGMENTS).contains(&self.menu_segments)
    }
}

/// Everything `build` reads.
#[derive(Clone, Copy, Debug)]
pub struct BuildInput {
    pub origin: V3,
    /// The frame's x, y and normal axes, in that order.
    pub axes: [V3; 3],
    pub size: f64,
    pub view_dir: Option<V3>,
    pub plane_angle_deg: f64,
    pub extrude: bool,
    pub proportions: Proportions,
}

/// One grabbable part of the widget: `polylines` to draw, `hot` to hit-test and
/// filled `solids` as `(p0, p1, p2, outward_normal)` triangles.
#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub kind: u32,
    pub axis: i32,
    pub color: [f64; 4],
    pub label: String,
    pub polylines: Vec<Vec<V3>>,
    pub hot: Vec<Vec<V3>>,
    pub solids: Vec<[V3; 4]>,
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(v: V3, s: f64) -> V3 {
    [v[0] * s, v[1] * s, v[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(v: V3) -> Option<V3> {
    let n = dot(v, v).sqrt();
    (n >= EPS).then(|| [v[0] / n, v[1] / n, v[2] / n])
}
/// Python's `_unit` result used where `None` would have raised: a zero vector.
fn unit0(v: V3) -> V3 {
    unit(v).unwrap_or([0.0; 3])
}
fn axis_name(axis: usize) -> char {
    ['x', 'y', 'z'][axis]
}

/// True when `axis` lies within `angle_deg` of the view direction (either sign).
pub fn axis_faces_viewer(axis: V3, view_dir: V3, angle_deg: f64) -> bool {
    match (unit(axis), unit(view_dir)) {
        (Some(a), Some(v)) => dot(a, v).abs() >= angle_deg.to_radians().cos(),
        _ => false,
    }
}

/// True when `axis` lies within `angle_deg` of the screen plane.
pub fn axis_edge_on(axis: V3, view_dir: V3, angle_deg: f64) -> bool {
    match (unit(axis), unit(view_dir)) {
        (Some(a), Some(v)) => dot(a, v).abs() <= angle_deg.to_radians().sin(),
        _ => false,
    }
}

/// The Move-2D plane visibility rule: shown while the plane normal is within
/// `angle_deg` (clamped to 0..=90) of the view direction, either sign.
pub fn plane_visible(normal: V3, view_dir: V3, angle_deg: f64) -> bool {
    let (Some(n), Some(v)) = (unit(normal), unit(view_dir)) else {
        return false;
    };
    if !angle_deg.is_finite() {
        return false;
    }
    let limit = angle_deg.clamp(0.0, 90.0);
    let off_axis = dot(n, v).abs().clamp(-1.0, 1.0).acos();
    off_axis <= limit.to_radians() + EPS
}

/// The direction, from the widget origin, in which the Scale handle lies.
pub fn scale_axis_direction(axis_dir: V3) -> V3 {
    mul(axis_dir, SCALE_HANDLE_SIGN)
}

fn cone(base: V3, tip: V3, radius: f64, axis_dir: V3, oa: V3, ob: V3) -> Vec<[V3; 4]> {
    let seg = CONE_SEGMENTS;
    let ring: Vec<V3> = (0..seg)
        .map(|i| {
            let t = 2.0 * std::f64::consts::PI * i as f64 / seg as f64;
            add(
                base,
                add(mul(oa, radius * t.cos()), mul(ob, radius * t.sin())),
            )
        })
        .collect();
    let back = mul(axis_dir, -1.0);
    let mut tris = Vec::with_capacity(2 * seg);
    for i in 0..seg {
        let (a, b) = (ring[i], ring[(i + 1) % seg]);
        let mut n = unit0(cross(sub(b, a), sub(tip, a)));
        let mid = mul(add(a, b), 0.5);
        if dot(n, sub(mid, base)) < 0.0 {
            n = mul(n, -1.0);
        }
        tris.push([a, b, tip, n]);
        tris.push([base, b, a, back]);
    }
    tris
}

fn cube(centre: V3, axes: [V3; 3], half: f64) -> Vec<[V3; 4]> {
    let mut tris = Vec::with_capacity(12);
    for k in 0..3 {
        let (u, v) = (axes[(k + 1) % 3], axes[(k + 2) % 3]);
        for sign in [1.0, -1.0] {
            let n = mul(axes[k], sign);
            let c = add(centre, mul(n, half));
            let (du, dv) = (mul(u, half), mul(v, half));
            let q = [
                add(add(c, du), dv),
                add(sub(c, du), dv),
                sub(sub(c, du), dv),
                sub(add(c, du), dv),
            ];
            tris.push([q[0], q[1], q[2], n]);
            tris.push([q[0], q[2], q[3], n]);
        }
    }
    tris
}

fn sphere(centre: V3, axes: [V3; 3], radius: f64) -> Vec<[V3; 4]> {
    let (x, y, z) = (unit0(axes[0]), unit0(axes[1]), unit0(axes[2]));
    let pi = std::f64::consts::PI;
    let rows: Vec<Vec<(V3, V3)>> = (0..=SPHERE_RINGS)
        .map(|j| {
            let lat = -pi / 2.0 + pi * j as f64 / SPHERE_RINGS as f64;
            (0..SPHERE_SEGMENTS)
                .map(|i| {
                    let lon = 2.0 * pi * i as f64 / SPHERE_SEGMENTS as f64;
                    let n = add(
                        mul(x, lat.cos() * lon.cos()),
                        add(mul(y, lat.cos() * lon.sin()), mul(z, lat.sin())),
                    );
                    (add(centre, mul(n, radius)), n)
                })
                .collect()
        })
        .collect();
    let mut tris = Vec::new();
    for j in 0..SPHERE_RINGS {
        for i in 0..SPHERE_SEGMENTS {
            let (a, b) = (rows[j][i], rows[j][(i + 1) % SPHERE_SEGMENTS]);
            let (c, d) = (rows[j + 1][(i + 1) % SPHERE_SEGMENTS], rows[j + 1][i]);
            if j > 0 {
                tris.push([a.0, b.0, c.0, unit0(add(a.1, add(b.1, c.1)))]);
            }
            if j < SPHERE_RINGS - 1 {
                tris.push([a.0, c.0, d.0, unit0(add(a.1, add(c.1, d.1)))]);
            }
        }
    }
    tris
}

/// `a` -> `b` as short two-point dashes with equal gaps; empty for a non-positive dash.
pub fn dashed_segment(a: V3, b: V3, dash_len: f64) -> Vec<Vec<V3>> {
    if dash_len <= 0.0 {
        return Vec::new();
    }
    let span = sub(b, a);
    let total = dot(span, span).sqrt();
    if total <= EPS || total / dash_len > MAX_DASHES {
        return Vec::new();
    }
    let u = mul(span, 1.0 / total);
    let mut out = Vec::new();
    let mut walked = 0.0;
    while walked < total {
        let end = (walked + dash_len).min(total);
        out.push(vec![add(a, mul(u, walked)), add(a, mul(u, end))]);
        walked += dash_len * 2.0;
    }
    out
}

fn handle(kind: u32, axis: i32, color: [f64; 4], label: String) -> Handle {
    Handle {
        kind,
        axis,
        color,
        label,
        polylines: Vec::new(),
        hot: Vec::new(),
        solids: Vec::new(),
    }
}

fn extrude_handle(o: V3, dir: V3, axes: [V3; 3], size: f64, i: usize, p: &Proportions) -> Handle {
    let centre = add(o, mul(dir, size * p.extrude_at));
    let r = size * p.extrude_radius;
    let mut h = handle(
        KIND_EXTRUDE_HANDLE,
        i as i32,
        AXIS_COLORS[i],
        format!("Extrude {}", axis_name(i)),
    );
    h.hot = axes
        .iter()
        .map(|&a| vec![sub(centre, mul(a, r)), add(centre, mul(a, r))])
        .collect();
    h.solids = sphere(centre, axes, r);
    h
}

#[allow(clippy::too_many_arguments)]
fn arrow(
    o: V3,
    dir: V3,
    size: f64,
    i: usize,
    oa: V3,
    ob: V3,
    p: &Proportions,
    extrude: bool,
) -> Handle {
    let tip = add(o, mul(dir, size * p.arrow_tip));
    let back = add(tip, mul(dir, -size * p.head_len));
    let mut shaft = vec![vec![o, back]];
    if extrude && p.extrude_radius > 0.0 {
        // OURS: leave the extrude sphere clear; only the DRAW geometry is split.
        let end = p.arrow_tip - p.head_len;
        let lo = (p.extrude_at - p.extrude_radius).max(0.0);
        let hi = end.min(p.extrude_at + p.extrude_radius);
        if lo < hi {
            shaft = [(0.0, lo), (hi, end)]
                .into_iter()
                .filter(|(a, b)| a < b)
                .map(|(a, b)| vec![add(o, mul(dir, size * a)), add(o, mul(dir, size * b))])
                .collect();
        }
    }
    let mut h = handle(
        KIND_MOVE,
        i as i32,
        AXIS_COLORS[i],
        format!("Move {}", axis_name(i)),
    );
    h.solids = cone(back, tip, size * p.head_half, dir, oa, ob);
    // Hot only from just past the origin marker, so the centre stays grabbable.
    let hot_from = add(o, mul(dir, size * 2.0 * p.origin_half));
    h.polylines = shaft;
    h.hot = vec![vec![hot_from, tip]];
    h
}

#[allow(clippy::too_many_arguments)]
fn scale_handle(o: V3, dir: V3, size: f64, i: usize, oa: V3, ob: V3, p: &Proportions) -> Handle {
    let at = add(o, mul(scale_axis_direction(dir), size * p.scale_at));
    let a = mul(oa, size * p.scale_half);
    let b = mul(ob, size * p.scale_half);
    let mut h = handle(
        KIND_SCALE,
        i as i32,
        AXIS_COLORS[i],
        format!("Scale {}", axis_name(i)),
    );
    // The leader is drawn but not hot: it would swallow clicks meant for the arrow.
    h.polylines = dashed_segment(o, at, size * p.leader_dash);
    h.hot = vec![vec![sub(at, a), add(at, a)], vec![sub(at, b), add(at, b)]];
    h.solids = cube(at, [unit0(dir), unit0(oa), unit0(ob)], size * p.scale_half);
    h
}

fn rotate_arc(o: V3, size: f64, i: usize, from: V3, to: V3, p: &Proportions) -> Handle {
    let radius = size * p.arc_radius;
    let segs = p.arc_segments as usize;
    let span = p.arc_span.to_radians();
    let pts: Vec<V3> = (0..=segs)
        .map(|k| {
            // Python divides by `segs` too; zero segments gives one NaN-free point only
            // when k == 0, so guard the division like a single-point arc.
            let a = if segs == 0 {
                0.0
            } else {
                span * k as f64 / segs as f64
            };
            add(
                o,
                add(mul(from, a.cos() * radius), mul(to, a.sin() * radius)),
            )
        })
        .collect();
    let mut h = handle(
        KIND_ROTATE,
        i as i32,
        AXIS_COLORS[i],
        format!("Rotate {}", axis_name(i)),
    );
    h.polylines = vec![pts.clone()];
    h.hot = vec![pts];
    h
}

fn menu_ball(o: V3, axes: [V3; 3], size: f64, p: &Proportions) -> Handle {
    let radius = p.menu_radius * size;
    let segments = p.menu_segments as usize;
    let (sx, sy) = MENU_BALL_DIAGONAL;
    let dx = mul(axes[0], sx * p.menu_at * size * MENU_DIAGONAL_FACTOR);
    let dy = mul(axes[1], sy * p.menu_at * size * MENU_DIAGONAL_FACTOR);
    let centre = add(add(o, dx), dy);
    let points: Vec<V3> = (0..=segments)
        .map(|n| {
            let t = if segments == 0 {
                0.0
            } else {
                2.0 * std::f64::consts::PI * n as f64 / segments as f64
            };
            add(
                centre,
                add(
                    mul(axes[0], radius * t.cos()),
                    mul(axes[1], radius * t.sin()),
                ),
            )
        })
        .collect();
    let dxy = add(dx, dy);
    let edge = sub(centre, mul(dxy, radius / dot(dxy, dxy).sqrt().max(EPS)));
    let mut h = handle(KIND_MENU, NO_AXIS, ORIGIN_COLOR, "Gumball menu".into());
    h.polylines = vec![points.clone()];
    h.polylines
        .extend(dashed_segment(o, edge, size * p.leader_dash));
    // Only the circle is hot.
    h.hot = vec![points];
    h
}

fn origin_marker(o: V3, axes: [V3; 3], size: f64, p: &Proportions) -> Handle {
    let hh = size * p.origin_half;
    let (a, b) = (mul(axes[0], hh), mul(axes[1], hh));
    let mut square = vec![
        add(add(o, a), b),
        add(sub(o, a), b),
        sub(sub(o, a), b),
        sub(add(o, a), b),
    ];
    square.push(square[0]);
    let mut h = handle(KIND_ORIGIN, NO_AXIS, ORIGIN_COLOR, "Move freely".into());
    h.polylines = vec![square];
    h.hot = vec![vec![sub(o, a), add(o, a)], vec![sub(o, b), add(o, b)]];
    h.solids = cube(o, [unit0(axes[0]), unit0(axes[1]), unit0(axes[2])], hh);
    h
}

fn plane_handle(o: V3, normal_axis: usize, axes: [V3; 3], size: f64, p: &Proportions) -> Handle {
    let (j, k) = ((normal_axis + 1) % 3, (normal_axis + 2) % 3);
    let (u, v) = (axes[j], axes[k]);
    let step = size * p.plane_at * std::f64::consts::FRAC_1_SQRT_2;
    let half = size * p.plane_size * 0.5;
    let centre = add(o, add(mul(u, step), mul(v, step)));
    let at = |du: f64, dv: f64| add(centre, add(mul(u, du), mul(v, dv)));
    let outer = vec![
        at(-half, -half),
        at(half, -half),
        at(half, half),
        at(-half, half),
        at(-half, -half),
    ];
    let mid_u = vec![at(-half, 0.0), at(half, 0.0)];
    let mid_v = vec![at(0.0, -half), at(0.0, half)];
    let (lo, hi) = (j.min(k), j.max(k));
    let label = format!("Move {}{}", axis_name(lo), axis_name(hi));
    let mut h = handle(
        KIND_PLANE,
        normal_axis as i32,
        AXIS_COLORS[normal_axis],
        label,
    );
    h.polylines = vec![outer, mid_u.clone(), mid_v.clone()];
    h.hot = vec![mid_u, mid_v];
    h
}

/// Every handle of the widget, in world coordinates and in pick-priority order.
/// Empty for a non-positive or non-finite size. A handle family whose proportion is
/// zero is omitted ("set the size to zero to turn it off").
pub fn build(input: &BuildInput) -> Vec<Handle> {
    let (o, axes, size, p) = (input.origin, input.axes, input.size, &input.proportions);
    if !(size.is_finite() && size > 0.0) {
        return Vec::new();
    }
    let want_move = p.arrow_tip > 0.0;
    let want_scale = p.scale_half > 0.0;
    let want_rotate = p.arc_radius > 0.0;
    let want_plane = p.plane_size > 0.0 && input.view_dir.is_some();
    let mut out = Vec::new();
    for i in 0..3 {
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let end_on = input
            .view_dir
            .is_some_and(|v| axis_faces_viewer(axes[i], v, AXIS_HIDE_ANGLE_DEG));
        let want_extrude = input.extrude && p.extrude_radius > 0.0 && !end_on;
        if want_extrude {
            // Before the arrow: where their hit regions overlap, the visible dot wins.
            out.push(extrude_handle(o, axes[i], axes, size, i, p));
        }
        if want_move && !end_on {
            out.push(arrow(
                o,
                axes[i],
                size,
                i,
                axes[j],
                axes[k],
                p,
                want_extrude,
            ));
        }
        if want_scale && !end_on {
            out.push(scale_handle(o, axes[i], size, i, axes[j], axes[k], p));
        }
        let edge_on = input
            .view_dir
            .is_some_and(|v| axis_edge_on(axes[i], v, AXIS_HIDE_ANGLE_DEG));
        if want_rotate && !edge_on {
            out.push(rotate_arc(o, size, i, axes[j], axes[k], p));
        }
    }
    if want_plane {
        let view = input.view_dir.unwrap_or([0.0; 3]);
        for i in 0..3 {
            if plane_visible(axes[i], view, input.plane_angle_deg) {
                out.push(plane_handle(o, i, axes, size, p));
            }
        }
    }
    out.push(origin_marker(o, axes, size, p));
    if p.menu_radius > 0.0 {
        out.push(menu_ball(o, axes, size, p));
    }
    out
}

/// The menu ball's own pick tolerance: its radius plus a margin, never more than the
/// general tolerance (fussier than the arrows, never greedier).
pub fn menu_pick_tolerance_px(
    size_px: f64,
    menu_radius: f64,
    margin_px: f64,
    general_px: f64,
) -> f64 {
    (menu_radius * size_px + margin_px).min(general_px)
}

/// Index of the handle the cursor grabs from `(kind, distance)` pairs in build order,
/// or `None`. Each candidate is held to ITS OWN tolerance before it may win (so the
/// menu ball cannot win on distance and then fail, killing the click); exact ties
/// keep the earlier handle.
pub fn pick_scored(scored: &[(u32, f64)], tolerance: f64, menu_tolerance: f64) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (index, &(kind, d)) in scored.iter().enumerate() {
        let tol = if kind == KIND_MENU {
            menu_tolerance
        } else {
            tolerance
        };
        if d > tol {
            continue;
        }
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((index, d));
        }
    }
    best.map(|(i, _)| i)
}

/// How the solids are seen: perspective eye point, or orthographic view direction.
#[derive(Clone, Copy, Debug)]
pub struct ShadeView {
    pub perspective: bool,
    pub eye: V3,
    /// `None` shades an orthographic view as if looking down -Z.
    pub view_dir: Option<V3>,
    pub shade_min: f64,
}

/// Front faces of `tris` (`(p0, p1, p2, n)`, with a base colour each) shaded by how
/// squarely they face the viewer, between `shade_min` and 1. Back faces are dropped:
/// the solids are closed, so the front faces are what is visible.
pub fn shade(tris: &[[V3; 4]], colors: &[[f64; 4]], view: &ShadeView) -> Vec<([V3; 3], [f64; 4])> {
    let mut out = Vec::new();
    for (t, base) in tris.iter().zip(colors) {
        let v = if view.perspective {
            let m = [0, 1, 2].map(|k| (t[0][k] + t[1][k] + t[2][k]) / 3.0);
            sub(m, view.eye)
        } else {
            view.view_dir.unwrap_or([0.0, 0.0, -1.0])
        };
        let mut vl = dot(v, v).sqrt();
        if vl == 0.0 {
            vl = 1.0;
        }
        let facing = -dot(t[3], v) / vl;
        if facing <= 0.0 {
            continue;
        }
        let s = view.shade_min + (1.0 - view.shade_min) * facing;
        out.push((
            [t[0], t[1], t[2]],
            [base[0] * s, base[1] * s, base[2] * s, base[3]],
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// C ABI
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NarwhalGumballBuildInput {
    pub origin: [f64; 3],
    pub axes: [[f64; 3]; 3],
    pub size: f64,
    pub view_dir: [f64; 3],
    pub has_view_dir: u32,
    pub extrude: u32,
    pub plane_angle_deg: f64,
    pub proportions: Proportions,
}

pub const LABEL_BYTES: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalGumballHandle {
    pub kind: u32,
    pub axis: i32,
    pub color: [f64; 4],
    pub label: [u8; LABEL_BYTES],
    pub label_len: u32,
    /// First polyline index / count of the DRAW polylines.
    pub draw_first: u32,
    pub draw_count: u32,
    pub hot_first: u32,
    pub hot_count: u32,
    pub solid_first: u32,
    pub solid_count: u32,
    pub reserved: u32,
}

/// Element counts written (or, for `STATUS_ERR_SHORT`, needed).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarwhalGumballCounts {
    pub handles: u64,
    pub polylines: u64,
    pub points: u64,
    pub solids: u64,
}

/// Caller-owned output buffers. `polyline_ends[i]` is the exclusive end point index of
/// polyline `i`; `points` holds 3 doubles each and `solids` 12 (p0, p1, p2, normal).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NarwhalGumballBuildOutput {
    pub handles: *mut NarwhalGumballHandle,
    pub handle_capacity: u64,
    pub polyline_ends: *mut u32,
    pub polyline_capacity: u64,
    pub points: *mut f64,
    pub point_capacity: u64,
    pub solids: *mut f64,
    pub solid_capacity: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NarwhalGumballShadeView {
    pub perspective: u32,
    pub has_view_dir: u32,
    pub eye: [f64; 3],
    pub view_dir: [f64; 3],
    pub shade_min: f64,
}

#[no_mangle]
pub extern "C" fn narwhal_ui_gumball_widget_abi() -> u32 {
    1
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// Builds the widget into caller buffers. Fails closed (no partial output) on a null
/// pointer, non-finite input or short buffer; a short buffer writes the needed counts.
///
/// # Safety
/// `input`, `output` and `counts` must be valid; each output buffer must hold its
/// declared capacity of elements (3 doubles per point, 12 per solid).
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_gumball_build(
    input: *const NarwhalGumballBuildInput,
    output: *const NarwhalGumballBuildOutput,
    counts: *mut NarwhalGumballCounts,
) -> u32 {
    if input.is_null() || output.is_null() || counts.is_null() {
        return STATUS_ERR_ARG;
    }
    let (i, o) = (&*input, &*output);
    let flat_axes: Vec<f64> = i.axes.iter().flatten().copied().collect();
    if !finite(&i.origin)
        || !finite(&flat_axes)
        || !finite(&i.view_dir)
        || !i.size.is_finite()
        || !i.plane_angle_deg.is_finite()
        || i.has_view_dir > 1
        || i.extrude > 1
        || !i.proportions.valid()
    {
        return STATUS_ERR_ARG;
    }
    let handles = build(&BuildInput {
        origin: i.origin,
        axes: i.axes,
        size: i.size,
        view_dir: (i.has_view_dir == 1).then_some(i.view_dir),
        plane_angle_deg: i.plane_angle_deg,
        extrude: i.extrude == 1,
        proportions: i.proportions,
    });
    let mut need = NarwhalGumballCounts {
        handles: handles.len() as u64,
        ..Default::default()
    };
    for h in &handles {
        need.polylines += (h.polylines.len() + h.hot.len()) as u64;
        need.points += h
            .polylines
            .iter()
            .chain(&h.hot)
            .map(|p| p.len() as u64)
            .sum::<u64>();
        need.solids += h.solids.len() as u64;
    }
    *counts = need;
    if need.handles > o.handle_capacity
        || need.polylines > o.polyline_capacity
        || need.points > o.point_capacity
        || need.solids > o.solid_capacity
    {
        return STATUS_ERR_SHORT;
    }
    if need.points > u32::MAX as u64
        || (need.handles > 0 && o.handles.is_null())
        || (need.polylines > 0 && (o.polyline_ends.is_null() || o.points.is_null()))
        || (need.solids > 0 && o.solids.is_null())
    {
        return STATUS_ERR_ARG;
    }
    let (mut line, mut point, mut solid) = (0usize, 0usize, 0usize);
    for (n, h) in handles.iter().enumerate() {
        let mut rec = NarwhalGumballHandle {
            kind: h.kind,
            axis: h.axis,
            color: h.color,
            label_len: h.label.len().min(LABEL_BYTES) as u32,
            ..Default::default()
        };
        rec.label[..rec.label_len as usize]
            .copy_from_slice(&h.label.as_bytes()[..rec.label_len as usize]);
        for (hot, group) in [(false, &h.polylines), (true, &h.hot)] {
            let start = line as u32;
            for pl in group {
                for p in pl {
                    for (k, value) in p.iter().enumerate() {
                        *o.points.add(point * 3 + k) = *value;
                    }
                    point += 1;
                }
                *o.polyline_ends.add(line) = point as u32;
                line += 1;
            }
            if hot {
                (rec.hot_first, rec.hot_count) = (start, group.len() as u32);
            } else {
                (rec.draw_first, rec.draw_count) = (start, group.len() as u32);
            }
        }
        rec.solid_first = solid as u32;
        rec.solid_count = h.solids.len() as u32;
        for t in &h.solids {
            for (k, value) in t.iter().flatten().enumerate() {
                *o.solids.add(solid * 12 + k) = *value;
            }
            solid += 1;
        }
        *o.handles.add(n) = rec;
    }
    STATUS_OK
}

/// Picks among `count` `(kind, distance)` pairs in build order. Writes the winning
/// index, or -1 for none. Distances may be `+inf` (unprojectable) but not NaN or
/// negative; the tolerances must be finite and non-negative.
///
/// # Safety
/// `kinds` and `distances` must hold `count` elements; `out_index` must be valid.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_gumball_pick(
    kinds: *const u32,
    distances: *const f64,
    count: u64,
    tolerance_px: f64,
    size_px: f64,
    menu_radius: f64,
    menu_margin_px: f64,
    general_px: f64,
    out_index: *mut i64,
) -> u32 {
    if out_index.is_null()
        || (count > 0 && (kinds.is_null() || distances.is_null()))
        || count > 1 << 20
    {
        return STATUS_ERR_ARG;
    }
    let params = [
        tolerance_px,
        size_px,
        menu_radius,
        menu_margin_px,
        general_px,
    ];
    if !finite(&params) || params.iter().any(|v| *v < 0.0) {
        return STATUS_ERR_ARG;
    }
    let n = count as usize;
    let (k, d) = if n == 0 {
        (&[][..], &[][..])
    } else {
        (
            std::slice::from_raw_parts(kinds, n),
            std::slice::from_raw_parts(distances, n),
        )
    };
    if k.iter().any(|x| *x >= KIND_COUNT) || d.iter().any(|x| x.is_nan() || *x < 0.0) {
        return STATUS_ERR_ARG;
    }
    let scored: Vec<(u32, f64)> = k.iter().copied().zip(d.iter().copied()).collect();
    let menu = menu_pick_tolerance_px(size_px, menu_radius, menu_margin_px, general_px);
    *out_index = pick_scored(&scored, tolerance_px, menu).map_or(-1, |i| i as i64);
    STATUS_OK
}

/// Shades `count` solid triangles (12 doubles each) with one RGBA base colour each,
/// writing the visible ones as 9 position doubles and 4 colour doubles per triangle.
///
/// # Safety
/// Input buffers must hold `count` elements; outputs must hold `count` elements too.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_gumball_shade(
    tris: *const f64,
    colors: *const f64,
    count: u64,
    view: *const NarwhalGumballShadeView,
    out_positions: *mut f64,
    out_colors: *mut f64,
    out_count: *mut u64,
) -> u32 {
    if view.is_null() || out_count.is_null() || count > 1 << 24 {
        return STATUS_ERR_ARG;
    }
    let n = count as usize;
    if n > 0
        && (tris.is_null() || colors.is_null() || out_positions.is_null() || out_colors.is_null())
    {
        return STATUS_ERR_ARG;
    }
    let v = &*view;
    if v.perspective > 1
        || v.has_view_dir > 1
        || !finite(&v.eye)
        || !finite(&v.view_dir)
        || !v.shade_min.is_finite()
    {
        return STATUS_ERR_ARG;
    }
    let (t, c) = if n == 0 {
        (&[][..], &[][..])
    } else {
        (
            std::slice::from_raw_parts(tris, n * 12),
            std::slice::from_raw_parts(colors, n * 4),
        )
    };
    if !finite(t) || !finite(c) {
        return STATUS_ERR_ARG;
    }
    let tris: Vec<[V3; 4]> = t
        .chunks_exact(12)
        .map(|q| {
            [
                [q[0], q[1], q[2]],
                [q[3], q[4], q[5]],
                [q[6], q[7], q[8]],
                [q[9], q[10], q[11]],
            ]
        })
        .collect();
    let cols: Vec<[f64; 4]> = c
        .chunks_exact(4)
        .map(|q| [q[0], q[1], q[2], q[3]])
        .collect();
    let shaded = shade(
        &tris,
        &cols,
        &ShadeView {
            perspective: v.perspective == 1,
            eye: v.eye,
            view_dir: (v.has_view_dir == 1).then_some(v.view_dir),
            shade_min: v.shade_min,
        },
    );
    for (m, (pos, col)) in shaded.iter().enumerate() {
        for (k, value) in pos.iter().flatten().enumerate() {
            *out_positions.add(m * 9 + k) = *value;
        }
        for (k, value) in col.iter().enumerate() {
            *out_colors.add(m * 4 + k) = *value;
        }
    }
    *out_count = shaded.len() as u64;
    STATUS_OK
}
