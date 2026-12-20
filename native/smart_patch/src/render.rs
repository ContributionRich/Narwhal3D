//! Dependency-free software preview renderer.
//!
//! The host UI uploads the resulting RGBA buffer as its own texture, the CLI
//! writes it as a PPM, and tests compare deterministic pixels.  It is a small
//! z-buffer rasteriser: shaded surface, zebra isophotes, Gaussian-curvature
//! colour map, control net, iso-parameter lines, boundary curves, curvature
//! combs and parameter-space trimming.

use crate::boundary::surface_domain;
use crate::math::*;
use crate::nurbs::*;
use crate::spec::{AnalysisOptions, PatchResult, TrimLoop};
use serde::{Deserialize, Serialize};

/// Orbit camera around the patch bounding box (degrees, orthographic-ish
/// perspective).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Camera {
    pub yaw_deg: f64,
    pub pitch_deg: f64,
    pub zoom: f64,
    pub pan_x: f64,
    pub pan_y: f64,
    /// Vertical field of view in degrees.
    pub fov_deg: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw_deg: -55.0,
            pitch_deg: 28.0,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            fov_deg: 40.0,
        }
    }
}

/// Surface colouring mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShadingMode {
    #[default]
    Smooth,
    Flat,
    Zebra,
    Gaussian,
    Normals,
}

impl ShadingMode {
    pub const ALL: [ShadingMode; 5] = [
        ShadingMode::Smooth,
        ShadingMode::Flat,
        ShadingMode::Zebra,
        ShadingMode::Gaussian,
        ShadingMode::Normals,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ShadingMode::Smooth => "Shaded",
            ShadingMode::Flat => "Flat",
            ShadingMode::Zebra => "Zebra",
            ShadingMode::Gaussian => "Gaussian curvature",
            ShadingMode::Normals => "Normals",
        }
    }
}

/// Everything the renderer needs besides the result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RenderOptions {
    pub width: usize,
    pub height: usize,
    pub camera: Camera,
    pub shading: ShadingMode,
    pub show_surface: bool,
    pub show_boundary: bool,
    pub show_cv_net: bool,
    pub show_isocurves: bool,
    pub show_comb: bool,
    pub trim: bool,
    pub comb_scale: f64,
    /// Samples per surface direction for the display mesh.
    pub mesh_samples: usize,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            width: 480,
            height: 360,
            camera: Camera::default(),
            shading: ShadingMode::Smooth,
            show_surface: true,
            show_boundary: true,
            show_cv_net: false,
            show_isocurves: false,
            show_comb: false,
            trim: false,
            comb_scale: 1.0,
            mesh_samples: 48,
        }
    }
}

impl RenderOptions {
    /// Build display options from the persisted analysis toggles.
    pub fn from_analysis(analysis: &AnalysisOptions) -> Self {
        let mut o = Self::default();
        o.show_comb = analysis.curvature_comb;
        o.comb_scale = analysis.comb_scale;
        if analysis.zebra {
            o.shading = ShadingMode::Zebra;
        } else if analysis.gaussian_map {
            o.shading = ShadingMode::Gaussian;
        }
        o
    }
}

/// Rendered RGBA image (row-major, top row first).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreviewImage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

impl PreviewImage {
    pub fn new(width: usize, height: usize, background: [u8; 3]) -> Self {
        let mut rgba = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            rgba.extend_from_slice(&[background[0], background[1], background[2], 255]);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    #[inline]
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.width + x) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }

    #[inline]
    fn set(&mut self, x: usize, y: usize, c: [u8; 3]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let i = (y * self.width + x) * 4;
        self.rgba[i] = c[0];
        self.rgba[i + 1] = c[1];
        self.rgba[i + 2] = c[2];
        self.rgba[i + 3] = 255;
    }

    /// Binary PPM (P6) encoding for headless output.
    pub fn ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        for y in 0..self.height {
            for x in 0..self.width {
                let p = self.pixel(x, y);
                out.extend_from_slice(&p[..3]);
            }
        }
        out
    }
}

struct Projector {
    eye: Vec3,
    right: Vec3,
    up: Vec3,
    forward: Vec3,
    focal: f64,
    cx: f64,
    cy: f64,
    pan: (f64, f64),
}

#[derive(Clone, Copy, Debug)]
struct Projected {
    x: f64,
    y: f64,
    depth: f64,
}

impl Projector {
    fn new(bounds: &BBox, cam: &Camera, width: usize, height: usize) -> Self {
        let center = bounds.center();
        let radius = (bounds.diagonal() * 0.5).max(1e-12);
        let yaw = cam.yaw_deg.to_radians();
        let pitch = cam.pitch_deg.to_radians();
        let dir = Vec3::new(
            pitch.cos() * yaw.cos(),
            pitch.cos() * yaw.sin(),
            pitch.sin(),
        );
        let dist = 3.0 * radius / cam.zoom.clamp(0.05, 20.0);
        let eye = center + dir * dist;
        let forward = (center - eye)
            .normalized()
            .unwrap_or(Vec3::new(0.0, 0.0, -1.0));
        let world_up = if forward.z.abs() > 0.95 {
            Vec3::new(0.0, 1.0, 0.0)
        } else {
            Vec3::new(0.0, 0.0, 1.0)
        };
        let right = forward
            .cross(world_up)
            .normalized()
            .unwrap_or(Vec3::new(1.0, 0.0, 0.0));
        let up = right.cross(forward);
        let focal = 0.5 * height as f64 / (0.5 * cam.fov_deg.to_radians()).tan();
        Self {
            eye,
            right,
            up,
            forward,
            focal,
            cx: width as f64 * 0.5,
            cy: height as f64 * 0.5,
            pan: (cam.pan_x, cam.pan_y),
        }
    }

    fn project(&self, p: Vec3) -> Option<Projected> {
        let rel = p - self.eye;
        let z = rel.dot(self.forward);
        if z <= 1e-9 {
            return None;
        }
        let x = rel.dot(self.right);
        let y = rel.dot(self.up);
        Some(Projected {
            x: self.cx + self.focal * x / z + self.pan.0,
            y: self.cy - self.focal * y / z + self.pan.1,
            depth: z,
        })
    }

    fn view_dir(&self, p: Vec3) -> Vec3 {
        (self.eye - p)
            .normalized()
            .unwrap_or(Vec3::new(0.0, 0.0, 1.0))
    }
}

/// Screen-space projector shared with the popup for picking.
pub struct ScreenProjector {
    inner: Projector,
}

impl ScreenProjector {
    /// Projector matching [`render_surface`]'s camera for `surface`.
    pub fn for_surface(
        surface: &NurbsSurface,
        camera: &Camera,
        width: usize,
        height: usize,
    ) -> Self {
        let mut bounds = BBox::empty();
        for row in &surface.control {
            for p in row {
                bounds.expand(*p);
            }
        }
        if bounds.is_empty() {
            bounds.expand(Vec3::zero());
            bounds.expand(Vec3::new(1.0, 1.0, 1.0));
        }
        Self {
            inner: Projector::new(&bounds, camera, width, height),
        }
    }

    /// Pixel coordinates (origin top-left) or `None` behind the camera.
    pub fn project(&self, p: Vec3) -> Option<(f64, f64)> {
        self.inner.project(p).map(|q| (q.x, q.y))
    }
}

fn point_in_loop(u: f64, v: f64, points: &[(f64, f64)]) -> bool {
    if points.len() < 3 {
        return true;
    }
    let mut inside = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let (ui, vi) = points[i];
        let (uj, vj) = points[j];
        if ((vi > v) != (vj > v)) && (u < (uj - ui) * (v - vi) / (vj - vi) + ui) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn in_trim(u: f64, v: f64, loops: &[TrimLoop]) -> bool {
    if loops.is_empty() {
        return true;
    }
    loops.iter().any(|l| point_in_loop(u, v, &l.points))
}

fn normal_curvature(d: &SurfaceDerivs, normal: Vec3, w: Vec3) -> f64 {
    let e = d.su.dot(d.su);
    let f = d.su.dot(d.sv);
    let g = d.sv.dot(d.sv);
    let det = e * g - f * f;
    if det.abs() <= 1e-24 * (e * g).max(1e-24) {
        return 0.0;
    }
    let r1 = d.su.dot(w);
    let r2 = d.sv.dot(w);
    let a = (g * r1 - f * r2) / det;
    let b = (e * r2 - f * r1) / det;
    (d.suu * (a * a) + d.suv * (2.0 * a * b) + d.svv * (b * b)).dot(normal)
}

fn gaussian_curvature(d: &SurfaceDerivs, normal: Vec3) -> f64 {
    let e = d.su.dot(d.su);
    let f = d.su.dot(d.sv);
    let g = d.sv.dot(d.sv);
    let det = e * g - f * f;
    if det.abs() <= 1e-24 * (e * g).max(1e-24) {
        return 0.0;
    }
    let l = d.suu.dot(normal);
    let m = d.suv.dot(normal);
    let n = d.svv.dot(normal);
    (l * n - m * m) / det
}

fn shade_lambert(n: Vec3, light: Vec3, base: [f64; 3]) -> [u8; 3] {
    let ndl = n.dot(light).max(0.0);
    let fill = n
        .dot(Vec3::new(-0.4, 0.5, 0.2).normalized().unwrap())
        .max(0.0)
        * 0.25;
    let amb = 0.28;
    let k = amb + 0.78 * ndl + fill;
    [
        ((base[0] * k).clamp(0.0, 1.0) * 255.0) as u8,
        ((base[1] * k).clamp(0.0, 1.0) * 255.0) as u8,
        ((base[2] * k).clamp(0.0, 1.0) * 255.0) as u8,
    ]
}

fn color_map_curvature(k: f64, scale: f64) -> [u8; 3] {
    let t = (k / scale.max(1e-30)).tanh();
    if t >= 0.0 {
        let t = t as f64;
        [
            (240.0 + 15.0 * t) as u8,
            (240.0 - 150.0 * t) as u8,
            (240.0 - 150.0 * t) as u8,
        ]
    } else {
        let t = (-t) as f64;
        [
            (240.0 - 170.0 * t) as u8,
            (240.0 - 120.0 * t) as u8,
            (240.0 + 15.0 * t) as u8,
        ]
    }
}

fn percentile(values: &mut [f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((values.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    values[idx]
}

#[derive(Clone, Copy)]
struct Vertex {
    p: Vec3,
    n: Vec3,
    uv: (f64, f64),
    k: f64,
    proj: Option<Projected>,
}

fn mesh_vertices(surface: &NurbsSurface, samples: usize) -> (Vec<Vertex>, usize, usize) {
    let (u0, u1, v0, v1) = surface_domain(surface);
    let nu = samples.clamp(4, 256);
    let nv = samples.clamp(4, 256);
    let mut verts = Vec::with_capacity((nu + 1) * (nv + 1));
    for j in 0..=nv {
        let v = v0 + (v1 - v0) * j as f64 / nv as f64;
        for i in 0..=nu {
            let u = u0 + (u1 - u0) * i as f64 / nu as f64;
            let d = surface.derivs(u, v);
            let n =
                d.su.cross(d.sv)
                    .normalized()
                    .unwrap_or(Vec3::new(0.0, 0.0, 1.0));
            let k = gaussian_curvature(&d, n);
            verts.push(Vertex {
                p: d.p,
                n,
                uv: (u, v),
                k,
                proj: None,
            });
        }
    }
    (verts, nu, nv)
}

fn raster_triangle(
    img: &mut PreviewImage,
    zbuf: &mut [f64],
    vs: [&Vertex; 3],
    shading: ShadingMode,
    k_scale: f64,
    proj: &Projector,
    trim_loops: Option<&[TrimLoop]>,
    flat_color: Option<[u8; 3]>,
) {
    let (a, b, c) = match (vs[0].proj, vs[1].proj, vs[2].proj) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => return,
    };
    // Back-face cull in screen space keeps the z-buffer simple.
    let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if area.abs() < 1e-12 {
        return;
    }
    let min_x = a.x.min(b.x).min(c.x).floor().max(0.0) as usize;
    let max_x = a.x.max(b.x).max(c.x).ceil().min(img.width as f64 - 1.0) as usize;
    let min_y = a.y.min(b.y).min(c.y).floor().max(0.0) as usize;
    let max_y = a.y.max(b.y).max(c.y).ceil().min(img.height as f64 - 1.0) as usize;
    let light = Vec3::new(-0.35, 0.45, 0.82).normalized().unwrap();
    let inv_area = 1.0 / area;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let w0 = ((b.x - px) * (c.y - py) - (c.x - px) * (b.y - py)) * inv_area;
            let w1 = ((c.x - px) * (a.y - py) - (a.x - px) * (c.y - py)) * inv_area;
            let w2 = 1.0 - w0 - w1;
            if w0 < -1e-9 || w1 < -1e-9 || w2 < -1e-9 {
                continue;
            }
            let depth = w0 * a.depth + w1 * b.depth + w2 * c.depth;
            let zi = y * img.width + x;
            if depth >= zbuf[zi] {
                continue;
            }
            let uv = (
                w0 * vs[0].uv.0 + w1 * vs[1].uv.0 + w2 * vs[2].uv.0,
                w0 * vs[0].uv.1 + w1 * vs[1].uv.1 + w2 * vs[2].uv.1,
            );
            if let Some(loops) = trim_loops {
                if !in_trim(uv.0, uv.1, loops) {
                    continue;
                }
            }
            let n = (vs[0].n * w0 + vs[1].n * w1 + vs[2].n * w2)
                .normalized()
                .unwrap_or(Vec3::new(0.0, 0.0, 1.0));
            let p = vs[0].p * w0 + vs[1].p * w1 + vs[2].p * w2;
            let color = if let Some(col) = flat_color {
                col
            } else {
                match shading {
                    ShadingMode::Smooth => shade_lambert(n, light, [0.82, 0.80, 0.74]),
                    ShadingMode::Flat => shade_lambert(n, light, [0.78, 0.80, 0.84]),
                    ShadingMode::Normals => [
                        ((n.x * 0.5 + 0.5) * 255.0) as u8,
                        ((n.y * 0.5 + 0.5) * 255.0) as u8,
                        ((n.z * 0.5 + 0.5) * 255.0) as u8,
                    ],
                    ShadingMode::Zebra => {
                        let vdir = proj.view_dir(p);
                        let r = n * (2.0 * n.dot(vdir)) - vdir;
                        let stripe = (r.dot(Vec3::new(0.6, 0.7, 0.0)) * 28.0).sin();
                        if stripe >= 0.0 {
                            [230, 230, 230]
                        } else {
                            [28, 30, 34]
                        }
                    }
                    ShadingMode::Gaussian => {
                        let k = w0 * vs[0].k + w1 * vs[1].k + w2 * vs[2].k;
                        color_map_curvature(k, k_scale)
                    }
                }
            };
            zbuf[zi] = depth;
            img.set(x, y, color);
        }
    }
}

fn draw_line(
    img: &mut PreviewImage,
    zbuf: &mut [f64],
    a: Projected,
    b: Projected,
    color: [u8; 3],
    depth_bias: f64,
    depth_test: bool,
) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0);
    let n = steps as usize;
    for s in 0..=n {
        let t = s as f64 / n as f64;
        let x = a.x + dx * t;
        let y = a.y + dy * t;
        if x < 0.0 || y < 0.0 || x >= img.width as f64 || y >= img.height as f64 {
            continue;
        }
        let xi = x as usize;
        let yi = y as usize;
        let depth = a.depth + (b.depth - a.depth) * t;
        let zi = yi * img.width + xi;
        if depth_test && depth > zbuf[zi] + depth_bias {
            continue;
        }
        img.set(xi, yi, color);
        if !depth_test {
            zbuf[zi] = zbuf[zi].min(depth);
        }
    }
}

fn draw_polyline(
    img: &mut PreviewImage,
    zbuf: &mut [f64],
    proj: &Projector,
    pts: &[Vec3],
    color: [u8; 3],
    depth_bias: f64,
    depth_test: bool,
) {
    let projected: Vec<Projected> = pts.iter().filter_map(|p| proj.project(*p)).collect();
    for pair in projected.windows(2) {
        draw_line(img, zbuf, pair[0], pair[1], color, depth_bias, depth_test);
    }
}

fn boundary_points(surface: &NurbsSurface, side: usize, n: usize) -> Vec<Vec3> {
    let (u0, u1, v0, v1) = surface_domain(surface);
    (0..=n)
        .map(|k| {
            let t = k as f64 / n as f64;
            match side {
                0 => surface.eval(u0 + (u1 - u0) * t, v0),
                1 => surface.eval(u1, v0 + (v1 - v0) * t),
                2 => surface.eval(u1 - (u1 - u0) * t, v1),
                _ => surface.eval(u0, v1 - (v1 - v0) * t),
            }
        })
        .collect()
}

fn distinct_interior_knots(knots: &[f64], degree: usize, n_ctrl: usize) -> Vec<f64> {
    let lo = knots[degree];
    let hi = knots[n_ctrl];
    let mut out = Vec::new();
    for &k in &knots[degree..=n_ctrl] {
        if k > lo + 1e-12 && k < hi - 1e-12 {
            if out
                .last()
                .map(|p: &f64| (k - *p).abs() > 1e-12)
                .unwrap_or(true)
            {
                out.push(k);
            }
        }
    }
    out
}

/// Render a solved patch (surface plus trim loops and analysis options).
pub fn render_result(result: &PatchResult, opts: &RenderOptions) -> PreviewImage {
    render_surface(&result.surface, &result.trim_loops, opts)
}

/// Render an arbitrary NURBS surface with optional parameter-space trim loops.
pub fn render_surface(
    surface: &NurbsSurface,
    trim_loops: &[TrimLoop],
    opts: &RenderOptions,
) -> PreviewImage {
    let width = opts.width.clamp(16, 4096);
    let height = opts.height.clamp(16, 4096);
    let mut img = PreviewImage::new(width, height, [24, 26, 30]);
    let mut zbuf = vec![f64::INFINITY; width * height];
    let mut bounds = BBox::empty();
    for row in &surface.control {
        for p in row {
            bounds.expand(*p);
        }
    }
    if bounds.is_empty() {
        bounds.expand(Vec3::zero());
        bounds.expand(Vec3::new(1.0, 1.0, 1.0));
    }
    let proj = Projector::new(&bounds, &opts.camera, width, height);
    let (mut verts, nu, nv) = mesh_vertices(surface, opts.mesh_samples);
    for v in &mut verts {
        v.proj = proj.project(v.p);
    }
    let mut ks: Vec<f64> = verts.iter().map(|v| v.k.abs()).collect();
    let k_scale = percentile(&mut ks, 0.9).max(1e-9);
    let trim = if opts.trim && !trim_loops.is_empty() {
        Some(trim_loops)
    } else {
        None
    };
    if opts.show_surface {
        for j in 0..nv {
            for i in 0..nu {
                let idx = |i: usize, j: usize| j * (nu + 1) + i;
                let a = &verts[idx(i, j)];
                let b = &verts[idx(i + 1, j)];
                let c = &verts[idx(i + 1, j + 1)];
                let d = &verts[idx(i, j + 1)];
                raster_triangle(
                    &mut img,
                    &mut zbuf,
                    [a, b, c],
                    opts.shading,
                    k_scale,
                    &proj,
                    trim,
                    None,
                );
                raster_triangle(
                    &mut img,
                    &mut zbuf,
                    [a, c, d],
                    opts.shading,
                    k_scale,
                    &proj,
                    trim,
                    None,
                );
            }
        }
    }

    let bias = 1e-4 * bounds.diagonal().max(1.0);

    if opts.show_isocurves {
        let ku = distinct_interior_knots(&surface.knots_u, surface.degree_u, surface.nu());
        let kv = distinct_interior_knots(&surface.knots_v, surface.degree_v, surface.nv());
        let (u0, u1, v0, v1) = surface_domain(surface);
        for u in ku {
            let pts: Vec<Vec3> = (0..=64)
                .map(|k| surface.eval(u, v0 + (v1 - v0) * k as f64 / 64.0))
                .collect();
            draw_polyline(
                &mut img,
                &mut zbuf,
                &proj,
                &pts,
                [120, 170, 200],
                bias,
                true,
            );
            let _ = (u0, u1);
        }
        for v in kv {
            let pts: Vec<Vec3> = (0..=64)
                .map(|k| surface.eval(u0 + (u1 - u0) * k as f64 / 64.0, v))
                .collect();
            draw_polyline(
                &mut img,
                &mut zbuf,
                &proj,
                &pts,
                [120, 170, 200],
                bias,
                true,
            );
        }
    }

    if opts.show_boundary {
        for side in 0..4 {
            let pts = boundary_points(surface, side, 96);
            draw_polyline(&mut img, &mut zbuf, &proj, &pts, [240, 170, 60], bias, true);
        }
    }

    if opts.trim {
        for lp in trim_loops {
            if lp.points.len() < 2 {
                continue;
            }
            let mut pts = Vec::with_capacity(lp.points.len() + 1);
            for (u, v) in &lp.points {
                pts.push(surface.eval(*u, *v));
            }
            pts.push(surface.eval(lp.points[0].0, lp.points[0].1));
            draw_polyline(&mut img, &mut zbuf, &proj, &pts, [90, 220, 160], bias, true);
        }
    }

    if opts.show_comb {
        for side in 0..4 {
            let n = 64;
            let mut spine = Vec::with_capacity(n + 1);
            let mut tips = Vec::with_capacity(n + 1);
            for k in 0..=n {
                let t = k as f64 / n as f64;
                let (u, v, du, dv) = match side {
                    0 => (u_lerp(surface, t), v0_of(surface), 1.0, 0.0),
                    1 => (u1_of(surface), v_lerp(surface, t), 0.0, 1.0),
                    2 => (u_lerp(surface, 1.0 - t), v1_of(surface), -1.0, 0.0),
                    _ => (u0_of(surface), v_lerp(surface, 1.0 - t), 0.0, -1.0),
                };
                let d = surface.derivs(u, v);
                let nvec =
                    d.su.cross(d.sv)
                        .normalized()
                        .unwrap_or(Vec3::new(0.0, 0.0, 1.0));
                let tang = (d.su * du + d.sv * dv)
                    .normalized()
                    .unwrap_or(Vec3::new(1.0, 0.0, 0.0));
                let kn = normal_curvature(&d, nvec, tang);
                let p = d.p;
                spine.push(p);
                tips.push(p + nvec * (kn * opts.comb_scale));
            }
            draw_polyline(
                &mut img,
                &mut zbuf,
                &proj,
                &spine,
                [235, 235, 235],
                bias,
                true,
            );
            for (a, b) in spine.iter().zip(tips.iter()) {
                let col = if ((b.z - a.z) * 1.0) >= 0.0 {
                    [250, 120, 110]
                } else {
                    [110, 160, 250]
                };
                if let (Some(pa), Some(pb)) = (proj.project(*a), proj.project(*b)) {
                    draw_line(&mut img, &mut zbuf, pa, pb, col, bias, true);
                }
            }
            draw_polyline(
                &mut img,
                &mut zbuf,
                &proj,
                &tips,
                [255, 210, 120],
                bias,
                true,
            );
        }
    }

    if opts.show_cv_net {
        let nu = surface.nu();
        let nv = surface.nv();
        for j in 0..nv {
            let pts: Vec<Vec3> = (0..nu).map(|i| surface.control[i][j]).collect();
            draw_polyline(&mut img, &mut zbuf, &proj, &pts, [90, 200, 150], 0.0, false);
        }
        for i in 0..nu {
            let pts: Vec<Vec3> = (0..nv).map(|j| surface.control[i][j]).collect();
            draw_polyline(&mut img, &mut zbuf, &proj, &pts, [90, 200, 150], 0.0, false);
        }
        for i in 0..nu {
            for j in 0..nv {
                if let Some(p) = proj.project(surface.control[i][j]) {
                    let (x, y) = (p.x.round() as isize, p.y.round() as isize);
                    for dy in -1isize..=1 {
                        for dx in -1isize..=1 {
                            let (xx, yy) = (x + dx, y + dy);
                            if xx >= 0 && yy >= 0 && xx < width as isize && yy < height as isize {
                                img.set(xx as usize, yy as usize, [230, 200, 90]);
                            }
                        }
                    }
                }
            }
        }
    }
    img
}

fn u0_of(s: &NurbsSurface) -> f64 {
    surface_domain(s).0
}
fn u1_of(s: &NurbsSurface) -> f64 {
    surface_domain(s).1
}
fn v0_of(s: &NurbsSurface) -> f64 {
    surface_domain(s).2
}
fn v1_of(s: &NurbsSurface) -> f64 {
    surface_domain(s).3
}
fn u_lerp(s: &NurbsSurface, t: f64) -> f64 {
    let (a, b) = (u0_of(s), u1_of(s));
    a + (b - a) * t
}
fn v_lerp(s: &NurbsSurface, t: f64) -> f64 {
    let (a, b) = (v0_of(s), v1_of(s));
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::four_sided;
    use crate::solver::solve;

    #[test]
    fn render_is_deterministic_and_covers_surface() {
        let r = solve(&four_sided()).unwrap();
        let opts = RenderOptions {
            width: 160,
            height: 120,
            mesh_samples: 16,
            ..Default::default()
        };
        let a = render_result(&r, &opts);
        let b = render_result(&r, &opts);
        assert_eq!(a.rgba, b.rgba);
        assert_eq!(a.width, 160);
        // The patch must cover a meaningful part of the frame.
        let bg = [24u8, 26, 30];
        let lit = (0..a.height)
            .flat_map(|y| (0..a.width).map(move |x| (x, y)))
            .filter(|&(x, y)| a.pixel(x, y)[..3] != bg)
            .count();
        assert!(lit > 1000, "only {lit} shaded pixels");
    }

    #[test]
    fn ppm_header_and_size() {
        let img = PreviewImage::new(4, 3, [1, 2, 3]);
        let ppm = img.ppm();
        assert!(ppm.starts_with(b"P6\n4 3\n255\n"));
        assert_eq!(ppm.len(), "P6\n4 3\n255\n".len() + 4 * 3 * 3);
    }

    #[test]
    fn trim_hides_pixels() {
        let r = solve(&four_sided()).unwrap();
        let opts = RenderOptions {
            width: 160,
            height: 120,
            mesh_samples: 16,
            trim: true,
            ..Default::default()
        };
        let full = render_result(&r, &opts);
        let mut trimmed_result = r.clone();
        trimmed_result.trim_loops = vec![TrimLoop {
            points: vec![(0.4, 0.4), (0.6, 0.4), (0.6, 0.6), (0.4, 0.6)],
        }];
        let trimmed = render_result(&trimmed_result, &opts);
        let bg = [24u8, 26, 30];
        let count = |img: &PreviewImage| {
            (0..img.height)
                .flat_map(|y| (0..img.width).map(move |x| (x, y)))
                .filter(|&(x, y)| img.pixel(x, y)[..3] != bg)
                .count()
        };
        assert!(count(&trimmed) < count(&full));
    }
}
