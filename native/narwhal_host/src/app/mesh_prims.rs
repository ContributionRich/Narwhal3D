// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshPlane (#1451), MeshCylinder (#1452) and MeshCone (#1453): polygon mesh primitives.
//!
//! These are mesh commands: their output is a MESH object by design, so no exact surface
//! is involved (the exact Plane / Cylinder / Cone commands make the analytic geometry).
//! Vertices are welded (shared between neighbouring faces), every face is wound so its
//! normal points out of the solid (or along the CPlane Z for a plane), and the quads are
//! stored as quads in the document (a triangle repeats its last index, `[a, b, c, c]`).
//!
//! * MeshPlane: two opposite corners in the active CPlane (or `Center=Yes`: the centre
//!   then a corner), `XCount` by `YCount` quads on an equal grid. A whole number typed at
//!   the first prompt sets both counts; `0` there picks the CPlane origin.
//! * MeshCylinder: base centre, radius (typed or picked), then the height along the CPlane
//!   Z (typed or picked). `AroundFaces`, `VerticalFaces`, `Solid` (cap both ends),
//!   `CapFaceStyle` (Quad needs an even `AroundFaces`; an odd count always caps with
//!   triangles) and `BothSides` (the cylinder runs the height both ways from the base).
//! * MeshCone: the same, tapering linearly to ONE apex vertex (no repeated apex vertices,
//!   so no zero-area faces); `Solid` caps the base.
//!
//! OURS (flagged): defaults XCount = YCount = 10, AroundFaces = VerticalFaces = 10,
//! Solid = Yes, CapFaceStyle = Quad; a Tri cap is a fan to a centre vertex and a Quad
//! cap pairs neighbouring fan triangles into planar quads about that centre. The height
//! is measured along the CPlane Z by default (DirectionConstraint=Vertical); with
//! DirectionConstraint=None the end pick sets the axis direction too. The other
//! rectangle and circle modes (3Point, EdgeMidpoint, Vertical, AroundCurve, 2Point,
//! Tangent, FitPoints) and DirectionConstraint=AroundCurve say "not implemented yet".
use super::{App, Changed, Kind, Running};
use crate::document::Geometry;
use crate::tess::P3;

/// The largest mesh these commands build, in vertices.
pub(super) const MAX_VERTICES: usize = 1_048_576;
/// The largest face count along one direction.
pub(super) const MAX_COUNT: u32 = 10_000;

/// A welded mesh: quads, and triangles as `[a, b, c, c]`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mesh {
    pub vertices: Vec<P3>,
    pub faces: Vec<[u32; 4]>,
}

impl Mesh {
    /// Each quad split along its first diagonal, each triangle as it is.
    pub fn triangles(&self) -> Vec<[u32; 3]> {
        self.faces
            .iter()
            .flat_map(|&[a, b, c, d]| {
                if c == d {
                    vec![[a, b, c]]
                } else {
                    vec![[a, b, c], [a, c, d]]
                }
            })
            .collect()
    }

    /// THE add path every mesh primitive shares (MeshPlane / Cylinder / Cone, MeshTorus,
    /// MeshPolyline, MeshEllipsoid, MeshTruncatedCone): the quads as the object's own
    /// archive WITH its face and vertex normals, and the display triangles (each quad split
    /// along its first diagonal).
    pub fn stored(self) -> Result<(std::sync::Arc<[u8]>, Geometry), String> {
        let archive =
            narwhal_host_document::build::mesh_with_vertex_normals(&self.vertices, &self.faces)
                .map_err(|e| e.message().trim().to_string())?;
        let triangles = self.triangles();
        // The archive keeps the double-precision vertices (ON_Mesh::m_dV), so the display
        // rebuilt from the document (Undo, Open) shows these same ones.
        let shown = Geometry::Mesh {
            vertices: self.vertices,
            triangles,
        };
        Ok((archive, shown))
    }

    /// Edges used by exactly one face (each face's edges counted once).
    #[cfg(test)]
    pub fn naked_edges(&self) -> usize {
        let mut count = std::collections::HashMap::new();
        for f in &self.faces {
            let n = if f[2] == f[3] { 3 } else { 4 };
            for i in 0..n {
                let (a, b) = (f[i], f[(i + 1) % n]);
                *count.entry((a.min(b), a.max(b))).or_insert(0) += 1;
            }
        }
        count.values().filter(|&&c| c == 1).count()
    }

    #[cfg(test)]
    pub fn edges(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        for f in &self.faces {
            let n = if f[2] == f[3] { 3 } else { 4 };
            for i in 0..n {
                let (a, b) = (f[i], f[(i + 1) % n]);
                seen.insert((a.min(b), a.max(b)));
            }
        }
        seen.len()
    }
}

fn at(o: P3, x: P3, y: P3, z: P3, u: f64, v: f64, w: f64) -> P3 {
    std::array::from_fn(|i| o[i] + x[i] * u + y[i] * v + z[i] * w)
}

/// `nx` by `ny` quads over `[0, w] x [0, h]` of the frame at `o`, wound along `z`. The far
/// sides are exactly `w` and `h`, not a rounded multiple of a step.
pub(super) fn mesh_plane(frame: [P3; 4], w: f64, h: f64, nx: u32, ny: u32) -> Result<Mesh, String> {
    let [o, x, y, z] = frame;
    if !(w.is_finite() && h.is_finite()) || w < 1e-9 || h < 1e-9 {
        return Err("MeshPlane: the corners must differ in both directions".into());
    }
    if nx == 0 || ny == 0 {
        return Err("MeshPlane: face counts must be at least 1".into());
    }
    if (nx as usize + 1) * (ny as usize + 1) > MAX_VERTICES {
        return Err("MeshPlane: the face counts make too large a mesh".into());
    }
    let step = |i: u32, n: u32, size: f64| {
        if i == n {
            size
        } else {
            size * f64::from(i) / f64::from(n)
        }
    };
    let mut vertices = Vec::new();
    for j in 0..=ny {
        for i in 0..=nx {
            vertices.push(at(o, x, y, z, step(i, nx, w), step(j, ny, h), 0.0));
        }
    }
    let id = |i: u32, j: u32| j * (nx + 1) + i;
    let mut faces = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            faces.push([id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)]);
        }
    }
    Ok(Mesh { vertices, faces })
}

/// A mesh cylinder (`top_radius == radius`) or cone (`top_radius == 0`, one apex vertex)
/// on the frame `(o, x, y, z)`: the base circle at `w = base`, the top at `w = base +
/// height` (`height > 0`). Ring vertices lie on the exact circles (`cos`/`sin` of
/// `2 pi k / around`).
#[allow(clippy::too_many_arguments)]
pub(super) fn mesh_tube(
    name: &str,
    frame: [P3; 4],
    radius: f64,
    cone: bool,
    base: f64,
    height: f64,
    around: u32,
    vertical: u32,
    solid: bool,
    quad_cap: bool,
) -> Result<Mesh, String> {
    let [o, x, y, z] = frame;
    if !(radius.is_finite() && height.is_finite() && base.is_finite()) {
        return Err(format!("{name}: the size is not finite"));
    }
    if radius < 1e-9 {
        return Err(format!("{name}: the radius must be positive"));
    }
    if height < 1e-9 {
        return Err(format!("{name}: the height must not be zero"));
    }
    if around < 3 {
        return Err(format!("{name}: AroundFaces must be at least 3"));
    }
    if vertical < 1 {
        return Err(format!("{name}: VerticalFaces must be at least 1"));
    }
    let rings = if cone { vertical } else { vertical + 1 } as usize;
    if rings * around as usize + 3 > MAX_VERTICES {
        return Err(format!("{name}: the face counts make too large a mesh"));
    }
    let n = around;
    let mut vertices = Vec::with_capacity(rings * n as usize + 3);
    for k in 0..rings as u32 {
        let t = f64::from(k) / f64::from(vertical);
        let w = if k == vertical {
            base + height
        } else {
            base + height * t
        };
        let r = if cone { radius * (1.0 - t) } else { radius };
        for i in 0..n {
            let a = std::f64::consts::TAU * f64::from(i) / f64::from(n);
            vertices.push(at(o, x, y, z, r * a.cos(), r * a.sin(), w));
        }
    }
    let ring = |k: u32, i: u32| k * n + i % n;
    let mut faces = Vec::new();
    // Side quads (edge along the circle) x (edge up) points outward.
    let bands = if cone { vertical - 1 } else { vertical };
    for k in 0..bands {
        for i in 0..n {
            faces.push([
                ring(k, i),
                ring(k, i + 1),
                ring(k + 1, i + 1),
                ring(k + 1, i),
            ]);
        }
    }
    if cone {
        vertices.push(at(o, x, y, z, 0.0, 0.0, base + height));
        let apex = (vertices.len() - 1) as u32;
        let k = vertical - 1;
        for i in 0..n {
            faces.push([ring(k, i), ring(k, i + 1), apex, apex]);
        }
    }
    if solid {
        let quad = quad_cap && n.is_multiple_of(2);
        let mut cap = |k: u32, w: f64, up: bool| {
            vertices.push(at(o, x, y, z, 0.0, 0.0, w));
            let c = (vertices.len() - 1) as u32;
            let mut push = |mut f: Vec<u32>| {
                if !up {
                    f[1..].reverse();
                }
                faces.push(if f.len() == 3 {
                    [f[0], f[1], f[2], f[2]]
                } else {
                    [f[0], f[1], f[2], f[3]]
                });
            };
            if quad {
                for i in (0..n).step_by(2) {
                    push(vec![c, ring(k, i), ring(k, i + 1), ring(k, i + 2)]);
                }
            } else {
                for i in 0..n {
                    push(vec![c, ring(k, i), ring(k, i + 1)]);
                }
            }
        };
        cap(0, base, false);
        if !cone {
            cap(vertical, base + height, true);
        }
    }
    Ok(Mesh { vertices, faces })
}

/// The running mesh primitive's answers and options.
#[derive(Clone, Debug)]
pub(super) struct Session {
    /// The first corner / base centre.
    first: Option<P3>,
    radius: Option<f64>,
    /// MeshPlane: a length typed at the second step (reference help: "Other corner or
    /// length"); the width is asked next.
    length: Option<f64>,
    counts: [u32; 2],
    around: u32,
    vertical: u32,
    solid: bool,
    quad_cap: bool,
    both_sides: bool,
    center: bool,
    diameter: bool,
    /// DirectionConstraint=None (reference help): the end point sets the axis
    /// direction as well as the height, so the solid leans toward it.
    free_axis: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            first: None,
            radius: None,
            length: None,
            counts: [10, 10],
            around: 10,
            vertical: 10,
            solid: true,
            quad_cap: true,
            both_sides: false,
            center: false,
            diameter: false,
            free_axis: false,
        }
    }
}

pub(super) fn is_mesh_prim(k: Kind) -> bool {
    matches!(k, Kind::MeshPlane | Kind::MeshCylinder | Kind::MeshCone)
}

/// The modes and options the reference behaviour lists that are not implemented yet.
const NOT_YET: &[&str] = &[
    "3Point",
    "EdgeMidpoint",
    "Vertical",
    "AroundCurve",
    "2Point",
    "Tangent",
    "FitPoints",
    "Deformable",
];

pub(super) fn options(r: &Running) -> Vec<String> {
    let s = &r.mesh_prim;
    let yn = |b: bool| if b { "Yes" } else { "No" };
    match r.kind {
        Kind::MeshPlane => {
            let mut o = vec![
                format!("XCount={}", s.counts[0]),
                format!("YCount={}", s.counts[1]),
            ];
            if s.first.is_none() {
                o.push(format!("Center={}", yn(s.center)));
            }
            o
        }
        _ => {
            let mut o = Vec::new();
            if s.first.is_some() && s.radius.is_none() {
                o.push(if s.diameter { "Radius" } else { "Diameter" }.into());
            }
            o.push(format!("AroundFaces={}", s.around));
            o.push(format!("VerticalFaces={}", s.vertical));
            o.push(format!("Solid={}", yn(s.solid)));
            if s.solid {
                let quad = s.quad_cap && s.around.is_multiple_of(2);
                o.push(format!(
                    "CapFaceStyle={}",
                    if quad { "Quad" } else { "Tri" }
                ));
            }
            o.push(format!(
                "DirectionConstraint={}",
                if s.free_axis { "None" } else { "Vertical" }
            ));
            if r.kind == Kind::MeshCylinder && s.radius.is_some() {
                o.push(format!("BothSides={}", yn(s.both_sides)));
            }
            o
        }
    }
}

pub(super) fn prompt(r: &Running) -> &'static str {
    let s = &r.mesh_prim;
    match (r.kind, s.first.is_some(), s.radius.is_some()) {
        (Kind::MeshPlane, false, _) if s.center => "Center of plane:",
        (Kind::MeshPlane, false, _) => "First corner of plane:",
        (Kind::MeshPlane, true, _) if s.length.is_some() => "Width. Press Enter to use length:",
        (Kind::MeshPlane, true, _) => "Other corner or length:",
        (_, false, _) => "Center of base:",
        (_, true, false) if s.diameter => "Diameter:",
        (_, true, false) => "Radius:",
        (Kind::MeshCone, true, true) => "End of mesh cone:",
        _ => "End of mesh cylinder:",
    }
}

fn whole(v: &str, least: u32) -> Option<u32> {
    let f: f64 = v.trim().parse().ok()?;
    (f.fract() == 0.0 && f >= f64::from(least) && f <= f64::from(MAX_COUNT)).then_some(f as u32)
}

impl App {
    fn mesh_prim(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").mesh_prim
    }

    fn mesh_prim_ask(&mut self) -> Changed {
        self.ask_curve_tool();
        super::quiet()
    }

    /// Everything typed while a mesh primitive runs.
    pub(super) fn mesh_prim_input(&mut self, text: &str) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (kind, name) = (r.kind, r.kind.name());
        let word = text.split('=').next().unwrap_or_default().trim();
        if let Some(m) = NOT_YET.iter().find(|m| m.eq_ignore_ascii_case(word)) {
            return self.curve_tool_say(format!("{name}: {m} is not implemented yet"), false);
        }
        if let Some((opt, value)) = super::match_option(text, &super::Kind::options(kind, r)) {
            return self.mesh_prim_option(&opt, value);
        }
        if text.is_empty() {
            // Enter at the width step makes a square of the typed length.
            if let (Kind::MeshPlane, Some(len)) = (kind, r.mesh_prim.length) {
                return self.mesh_plane_sized(len, len);
            }
            return self.curve_tool_cancel();
        }
        if let Some(q) = super::typed_point(text) {
            return self.mesh_prim_point(q);
        }
        let Ok(v) = text.parse::<f64>() else {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        };
        let s = self.mesh_prim().clone();
        match (kind, s.first) {
            // A whole number at the first corner sets both counts; 0 is the origin.
            (Kind::MeshPlane, None) if v == 0.0 => {
                let o = self.scene.camera().cplane[0];
                self.mesh_prim_point(o)
            }
            (Kind::MeshPlane, None) => match whole(text, 1) {
                Some(c) => {
                    self.mesh_prim().counts = [c, c];
                    self.mesh_prim_ask()
                }
                None => self.curve_tool_say(
                    format!("{name}: the count is a whole number from 1 to {MAX_COUNT}"),
                    false,
                ),
            },
            (Kind::MeshPlane, Some(_)) if !(v.is_finite() && v.abs() > 1e-9) => {
                self.curve_tool_say(format!("{name}: the length must not be zero"), false)
            }
            (Kind::MeshPlane, Some(_)) => match s.length {
                None => {
                    self.mesh_prim().length = Some(v);
                    self.mesh_prim_ask()
                }
                Some(len) => self.mesh_plane_sized(len, v),
            },
            (_, None) => {
                self.curve_tool_say(format!("{name}: pick or type the base centre"), false)
            }
            (_, Some(_)) if s.radius.is_none() => {
                let r = if s.diameter { v / 2.0 } else { v };
                if !(r.is_finite() && r > 1e-9) {
                    return self
                        .curve_tool_say(format!("{name}: the radius must be positive"), false);
                }
                self.mesh_prim().radius = Some(r);
                self.mesh_prim_ask()
            }
            (_, Some(_)) => self.mesh_prim_build(v),
        }
    }

    pub(super) fn mesh_prim_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let name = self.crv_tool.as_ref().expect("running").kind.name();
        let s = self.mesh_prim();
        let flag = |cur: bool| super::yes(value.clone(), cur);
        let count = |least: u32| value.as_deref().and_then(|v| whole(v, least));
        let bad = match opt {
            "XCount" | "YCount" => match count(1) {
                Some(c) => {
                    s.counts[usize::from(opt == "YCount")] = c;
                    None
                }
                None => Some(format!("{opt} is a whole number from 1 to {MAX_COUNT}")),
            },
            "AroundFaces" => match count(3) {
                Some(c) => {
                    s.around = c;
                    None
                }
                None => Some(format!("{opt} is a whole number from 3 to {MAX_COUNT}")),
            },
            "VerticalFaces" => match count(1) {
                Some(c) => {
                    s.vertical = c;
                    None
                }
                None => Some(format!("{opt} is a whole number from 1 to {MAX_COUNT}")),
            },
            "CapFaceStyle" => match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("quad") => {
                    s.quad_cap = true;
                    (!s.around.is_multiple_of(2))
                        .then(|| "an odd AroundFaces always caps with Tri".into())
                }
                Some("tri") => {
                    s.quad_cap = false;
                    None
                }
                None => {
                    s.quad_cap = !s.quad_cap;
                    None
                }
                Some(_) => Some("CapFaceStyle is Tri or Quad".into()),
            },
            "DirectionConstraint" => {
                match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("none") => {
                        s.free_axis = true;
                        None
                    }
                    Some("vertical") => {
                        s.free_axis = false;
                        None
                    }
                    Some("aroundcurve") => {
                        Some("DirectionConstraint=AroundCurve is not implemented yet".into())
                    }
                    None => {
                        s.free_axis = !s.free_axis;
                        None
                    }
                    Some(_) => Some("DirectionConstraint is None or Vertical".into()),
                }
            }
            "Diameter" | "Radius" => {
                s.diameter = opt == "Diameter";
                None
            }
            _ => {
                let cur = match opt {
                    "Solid" => s.solid,
                    "BothSides" => s.both_sides,
                    _ => s.center,
                };
                match flag(cur) {
                    Some(b) => {
                        match opt {
                            "Solid" => s.solid = b,
                            "BothSides" => s.both_sides = b,
                            _ => s.center = b,
                        }
                        None
                    }
                    None => Some(format!("{opt} must be Yes or No")),
                }
            }
        };
        let msg = bad.map(|b| format!("{name}: {b}")).unwrap_or_default();
        self.curve_tool_say(msg, false)
    }

    /// A picked or typed point.
    pub(super) fn mesh_prim_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let kind = r.kind;
        let s = r.mesh_prim.clone();
        let [_, _, _, z] = self.scene.camera().cplane;
        let Some(first) = s.first else {
            self.mesh_prim().first = Some(q);
            return self.mesh_prim_ask();
        };
        let d: P3 = std::array::from_fn(|i| q[i] - first[i]);
        let along = d[0] * z[0] + d[1] * z[1] + d[2] * z[2];
        if kind == Kind::MeshPlane {
            if let Some(len) = s.length {
                // A picked width point after a typed length: its CPlane Y offset.
                let [_, _, y, _] = self.scene.camera().cplane;
                let w = d[0] * y[0] + d[1] * y[1] + d[2] * y[2];
                return self.mesh_plane_sized(len, w);
            }
            return self.mesh_plane_build(first, q);
        }
        if s.radius.is_none() {
            let flat: P3 = std::array::from_fn(|i| d[i] - along * z[i]);
            let r = flat.iter().map(|v| v * v).sum::<f64>().sqrt();
            if r <= 1e-9 {
                let name = kind.name();
                return self.curve_tool_say(format!("{name}: the radius must be positive"), false);
            }
            self.mesh_prim().radius = Some(r);
            return self.mesh_prim_ask();
        }
        if s.free_axis {
            // DirectionConstraint=None: the axis runs from the base centre to the pick,
            // and the base is perpendicular to it.
            let h = d.iter().map(|v| v * v).sum::<f64>().sqrt();
            if h <= 1e-9 {
                let name = kind.name();
                return self.curve_tool_say(format!("{name}: the height must not be zero"), false);
            }
            let fz: P3 = d.map(|v| v / h);
            let [_, cx, cy, _] = self.scene.camera().cplane;
            let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let seed = if dot(cx, fz).abs() < 0.9 { cx } else { cy };
            let k = dot(seed, fz);
            let px: P3 = std::array::from_fn(|i| seed[i] - k * fz[i]);
            let n = px.iter().map(|v| v * v).sum::<f64>().sqrt();
            let fx: P3 = px.map(|v| v / n);
            let fy: P3 = [
                fz[1] * fx[2] - fz[2] * fx[1],
                fz[2] * fx[0] - fz[0] * fx[2],
                fz[0] * fx[1] - fz[1] * fx[0],
            ];
            return self.mesh_prim_build_in([fx, fy, fz], h);
        }
        self.mesh_prim_build(along)
    }

    /// A typed length (along the CPlane X) and width (along Y), signed; with
    /// `Center=Yes` they are the full sides about the centre.
    fn mesh_plane_sized(&mut self, len: f64, width: f64) -> Changed {
        let s = self.mesh_prim().clone();
        let Some(first) = s.first else {
            return super::quiet();
        };
        let [_, x, y, _] = self.scene.camera().cplane;
        let (du, dv) = if s.center {
            (len / 2.0, width / 2.0)
        } else {
            (len, width)
        };
        let q = std::array::from_fn(|i| first[i] + du * x[i] + dv * y[i]);
        self.mesh_plane_build(first, q)
    }

    fn mesh_plane_build(&mut self, first: P3, q: P3) -> Changed {
        let s = self.mesh_prim().clone();
        let [_, x, y, z] = self.scene.camera().cplane;
        let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let d: P3 = std::array::from_fn(|i| q[i] - first[i]);
        let (mut du, mut dv) = (dot(d, x), dot(d, y));
        let mut start = first;
        if s.center {
            // The first point is the centre: the rectangle spans twice the offset.
            start = std::array::from_fn(|i| first[i] - du * x[i] - dv * y[i]);
            du *= 2.0;
            dv *= 2.0;
        }
        let corner: P3 =
            std::array::from_fn(|i| start[i] + du.min(0.0) * x[i] + dv.min(0.0) * y[i]);
        match mesh_plane(
            [corner, x, y, z],
            du.abs(),
            dv.abs(),
            s.counts[0],
            s.counts[1],
        ) {
            Ok(m) => self.mesh_prim_store("MeshPlane", m),
            // Refused by name and asked again; nothing is created.
            Err(e) => self.curve_tool_say(e, false),
        }
    }

    /// The height step: `height` along the CPlane Z from the base centre.
    fn mesh_prim_build(&mut self, height: f64) -> Changed {
        let [_, x, y, z] = self.scene.camera().cplane;
        // A negative height runs down the CPlane Z: the frame turns over (x and y swap,
        // so it stays right-handed and the faces still point out).
        let (fx, fy, fz) = if height < 0.0 {
            (y, x, z.map(|v| -v))
        } else {
            (x, y, z)
        };
        self.mesh_prim_build_in([fx, fy, fz], height.abs())
    }

    /// Builds the tube on axes `[x, y, z]` (right-handed, `z` the axis) at the base
    /// centre, `h` along `z`.
    fn mesh_prim_build_in(&mut self, axes: [P3; 3], h: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (kind, s) = (r.kind, r.mesh_prim.clone());
        let name = kind.name();
        let (Some(c), Some(radius)) = (s.first, s.radius) else {
            return self.curve_tool_say(format!("{name}: pick the base first"), false);
        };
        let [fx, fy, fz] = axes;
        let both = kind == Kind::MeshCylinder && s.both_sides;
        let (base, h) = if both { (-h, 2.0 * h) } else { (0.0, h) };
        match mesh_tube(
            name,
            [c, fx, fy, fz],
            radius,
            kind == Kind::MeshCone,
            base,
            h,
            s.around,
            s.vertical,
            s.solid,
            s.quad_cap,
        ) {
            Ok(m) => self.mesh_prim_store(name, m),
            Err(e) => self.curve_tool_say(e, false),
        }
    }

    /// Stores the mesh (its quads as the object's own archive) as ONE Undo record.
    fn mesh_prim_store(&mut self, name: &'static str, m: Mesh) -> Changed {
        match self.mesh_add(name, m) {
            Ok(()) => self.curve_tool_end(format!("Created {name}"), true),
            Err(e) => self.curve_tool_end(format!("{name}: {e}"), false),
        }
    }

    /// The App half of the shared add path ([`Mesh::stored`]): ONE named mesh object, ONE
    /// Undo record.
    pub(super) fn mesh_add(&mut self, name: &'static str, m: Mesh) -> Result<(), String> {
        let (archive, shown) = m.stored()?;
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives = vec![archive].into();
        }
        let made = self.add_named(name, vec![shown], vec![None]);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_archives.clear();
        }
        made.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: [P3; 4] = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
    ];

    fn normal(m: &Mesh, f: [u32; 4]) -> P3 {
        let p = |k: u32| m.vertices[k as usize];
        let (a, b, c) = (p(f[0]), p(f[1]), p(f[2]));
        let (u, v): (P3, P3) = (
            std::array::from_fn(|i| b[i] - a[i]),
            std::array::from_fn(|i| c[i] - a[i]),
        );
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    }

    fn centroid(m: &Mesh, f: [u32; 4]) -> P3 {
        let n = if f[2] == f[3] { 3 } else { 4 };
        std::array::from_fn(|i| {
            f[..n]
                .iter()
                .map(|&k| m.vertices[k as usize][i])
                .sum::<f64>()
                / n as f64
        })
    }

    /// Every face points away from the axis point at its own height (or away from the
    /// solid's middle for a cap).
    fn outward(m: &Mesh, mid: f64) -> bool {
        m.faces.iter().all(|&f| {
            let (n, c) = (normal(m, f), centroid(m, f));
            let out = [c[0], c[1], c[2] - mid];
            n[0] * out[0] + n[1] * out[1] + n[2] * out[2] > 0.0
        })
    }

    #[test]
    fn plane_grid_counts_and_far_corner() {
        let m = mesh_plane(W, 10.0, 4.0, 5, 2).unwrap();
        assert_eq!((m.vertices.len(), m.faces.len()), (18, 10));
        assert!(m.vertices.contains(&[2.0, 2.0, 0.0]));
        assert!(m.vertices.contains(&[10.0, 4.0, 0.0]));
        assert!(m.vertices.iter().all(|p| p[2] == 0.0));
        assert!(
            m.faces.iter().all(|&f| normal(&m, f)[2] > 0.0),
            "wound along +Z"
        );
        assert_eq!(m.triangles().len(), 20);
        assert!(mesh_plane(W, 0.0, 4.0, 5, 2).is_err());
        assert!(mesh_plane(W, 1.0, 4.0, 0, 2).is_err());
    }

    #[test]
    fn open_cylinder_rings_on_the_circle() {
        let m = mesh_tube("t", W, 2.0, false, 0.0, 5.0, 8, 1, false, true).unwrap();
        assert_eq!((m.vertices.len(), m.faces.len()), (16, 8));
        assert!(m.faces.iter().all(|f| f[2] != f[3]), "quads");
        // Two boundary loops of 8 edges each.
        assert_eq!(m.naked_edges(), 16);
        for p in &m.vertices {
            assert!((p[0].hypot(p[1]) - 2.0).abs() < 1e-12);
        }
        assert!(outward(&m, 2.5));
    }

    #[test]
    fn solid_cylinder_is_closed_tri_and_quad_caps() {
        let tri = mesh_tube("t", W, 2.0, false, 0.0, 5.0, 8, 1, true, false).unwrap();
        assert_eq!(tri.naked_edges(), 0);
        assert_eq!(
            tri.faces.iter().filter(|f| f[2] == f[3]).count(),
            16,
            "8 per end"
        );
        assert!(outward(&tri, 2.5));
        let quad = mesh_tube("t", W, 2.0, false, 0.0, 5.0, 8, 1, true, true).unwrap();
        assert_eq!(quad.naked_edges(), 0);
        assert_eq!(quad.faces.len(), 8 + 4 + 4);
        assert!(outward(&quad, 2.5));
        // Odd: Tri is used even when Quad is asked for.
        let odd = mesh_tube("t", W, 2.0, false, 0.0, 5.0, 7, 1, true, true).unwrap();
        assert_eq!(odd.faces.iter().filter(|f| f[2] == f[3]).count(), 14);
        assert_eq!(odd.naked_edges(), 0);
        let v = tri.vertices.len() as i64;
        assert_eq!(v - tri.edges() as i64 + tri.faces.len() as i64, 2);
    }

    #[test]
    fn both_sides_span() {
        let m = mesh_tube("t", W, 1.0, false, -5.0, 10.0, 6, 2, false, true).unwrap();
        let zs: Vec<f64> = m.vertices.iter().map(|p| p[2]).collect();
        assert_eq!(zs.iter().cloned().fold(f64::MAX, f64::min), -5.0);
        assert_eq!(zs.iter().cloned().fold(f64::MIN, f64::max), 5.0);
    }

    #[test]
    fn cone_one_apex_and_linear_taper() {
        let m = mesh_tube("c", W, 3.0, true, 0.0, 4.0, 6, 1, false, true).unwrap();
        assert_eq!((m.vertices.len(), m.faces.len()), (7, 6));
        assert!(m.faces.iter().all(|f| f[2] == f[3]));
        assert_eq!(m.naked_edges(), 6, "one boundary loop of 6 edges");
        let s = mesh_tube("c", W, 3.0, true, 0.0, 4.0, 6, 1, true, false).unwrap();
        assert_eq!(s.naked_edges(), 0);
        let v = s.vertices.len() as i64;
        assert_eq!(v - s.edges() as i64 + s.faces.len() as i64, 2);
        assert!(outward(&s, 1.0));
        let t = mesh_tube("c", W, 3.0, true, 0.0, 4.0, 6, 3, false, true).unwrap();
        for (k, (r, z)) in [(3.0, 0.0), (2.0, 4.0 / 3.0), (1.0, 8.0 / 3.0)]
            .iter()
            .enumerate()
        {
            let p = t.vertices[k * 6];
            assert!((p[0].hypot(p[1]) - r).abs() < 1e-12, "ring {k}");
            assert!((p[2] - z).abs() < 1e-12, "ring {k}");
        }
        assert_eq!(
            t.vertices.iter().filter(|p| p[2] == 4.0).count(),
            1,
            "one apex"
        );
        // No zero-area faces.
        assert!(t.faces.iter().all(|&f| {
            let n = normal(&t, f);
            n.iter().map(|v| v * v).sum::<f64>() > 1e-12
        }));
        assert!(mesh_tube("c", W, 3.0, true, 0.0, 0.0, 6, 1, true, true).is_err());
    }
}

#[cfg(all(test, has_opennurbs))]
mod flow_tests {
    use super::super::super::tests::{app, typed};
    use crate::document::Geometry;

    fn last(a: &super::App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn mesh(a: &super::App) -> (Vec<[f64; 3]>, usize) {
        match &a.scene.doc.objects.last().expect("an object").geometry {
            Geometry::Mesh {
                vertices,
                triangles,
            } => (vertices.clone(), triangles.len()),
            g => panic!("not a mesh: {g:?}"),
        }
    }

    fn faces(a: &super::App) -> (u32, u32) {
        let id = narwhal_host_document::Id(a.scene.doc.objects.last().unwrap().id);
        let auth = a.history.authority.as_ref().expect("document");
        auth.doc.mesh_face_counts(id).unwrap()
    }

    /// The shared add path (#1451-#1453, #1486, #1487 follow-up): every mesh primitive
    /// stores unit vertex normals, one per vertex, beside the quads it displays.
    #[test]
    fn every_mesh_primitive_stores_vertex_normals() {
        for (input, name) in [
            ("MeshPlane\nXCount=2\nYCount=2\n0,0,0\n4,4,0\n", "MeshPlane"),
            ("MeshCylinder\nAroundFaces=8\n0,0,0\n2\n5\n", "MeshCylinder"),
            ("MeshCone\nAroundFaces=6\n0,0,0\n3\n4\n", "MeshCone"),
            (
                "MeshEllipsoid\n1,2,3\n4,2,3\n1,4,3\n1\n4\n8\n",
                "MeshEllipsoid1",
            ),
            (
                "MeshTruncatedCone\nVerticalFaces=2\n0,0,0\n3\n0,0,4\n1\n",
                "MeshTruncatedCone1",
            ),
        ] {
            let mut a = app();
            typed(&mut a, input);
            assert_eq!(last(&a), format!("Created {name}"));
            let (v, _) = mesh(&a);
            let id = narwhal_host_document::Id(a.scene.doc.objects.last().unwrap().id);
            let auth = a.history.authority.as_ref().expect("document");
            let bytes = auth.doc.geometry_archive(id).unwrap();
            let parts = narwhal_host_document::testing::mesh_parts(&bytes).unwrap();
            assert_eq!(
                parts.normals.len(),
                v.len(),
                "{name}: one normal per vertex"
            );
            for n in &parts.normals {
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                assert!((l - 1.0).abs() < 1e-6, "{name}: {n:?}");
            }
        }
    }

    /// What a mesh primitive shows is what it stores: the document keeps double-precision
    /// vertices, and the display rebuilt from it (Undo, Open) must not differ. 29.4 is not
    /// a float, so a document of single-precision vertices fails.
    #[test]
    fn a_mesh_primitive_shows_the_vertices_it_stores() {
        let mut a = app();
        typed(&mut a, "MeshPlane\n29,1,0\n33,3,0\n");
        let made = mesh(&a).0;
        assert!(made.iter().any(|p| p[0] == 29.4));
        a.refresh_display().unwrap();
        assert_eq!(mesh(&a).0, made);
    }

    #[test]
    fn mesh_plane_typed_flow_and_one_undo() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=5\nYCount=2\n0,0,0\n10,4,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert_eq!(last(&a), "Created MeshPlane");
        let (v, tris) = mesh(&a);
        assert_eq!((v.len(), tris), (18, 20));
        assert!(v.contains(&[2.0, 2.0, 0.0]));
        assert_eq!(faces(&a).1, 10, "stored as 10 quads");
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty(), "one Undo removes it");
        // A typed count sets both; corners swapped still give the same grid.
        typed(&mut a, "MeshPlane\n3\n4,4,0\n0,0,0\n");
        assert_eq!(mesh(&a).0.len(), 16);
        // A zero-width rectangle is refused, and nothing is recorded.
        typed(&mut a, "Undo\n");
        typed(&mut a, "MeshPlane\n0,0,0\n0,4,0\n");
        assert!(a.scene.doc.objects.is_empty());
        assert!(last(&a).contains("differ"), "{}", last(&a));
        typed(&mut a, "Vertical\n");
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        // Center=Yes: the first point is the middle.
        typed(&mut a, "\n");
        typed(
            &mut a,
            "MeshPlane\nCenter=Yes\nXCount=2\nYCount=2\n1,1,0\n3,2,0\n",
        );
        let (v, _) = mesh(&a);
        assert!(
            v.contains(&[-1.0, 0.0, 0.0]) && v.contains(&[3.0, 2.0, 0.0]),
            "{v:?}"
        );
        assert!(v.contains(&[1.0, 1.0, 0.0]));
        // 0 at the first prompt is the CPlane origin.
        typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n0\n2,3,0\n");
        assert_eq!(
            mesh(&a).0,
            vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 3.0, 0.0],
                [2.0, 3.0, 0.0]
            ]
        );
    }

    #[test]
    fn mesh_plane_typed_length_then_width() {
        let mut a = app();
        typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n0,0,0\n5\n");
        assert!(a.scene.doc.objects.is_empty(), "{}", last(&a));
        assert!(!last(&a).contains("other corner"), "{}", last(&a));
        typed(&mut a, "2\n");
        assert_eq!(last(&a), "Created MeshPlane");
        let v = mesh(&a).0;
        assert!(v.contains(&[5.0, 2.0, 0.0]), "{v:?}");
        // Enter at the width step: a square of the length.
        typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n0,0,0\n3\n\n");
        assert!(mesh(&a).0.contains(&[3.0, 3.0, 0.0]), "{}", last(&a));
    }

    #[test]
    fn mesh_cylinder_and_cone_typed_flows() {
        let mut a = app();
        typed(
            &mut a,
            "MeshCylinder\nAroundFaces=8\nVerticalFaces=1\nSolid=No\n1,2,0\n2\n5\n",
        );
        assert_eq!(last(&a), "Created MeshCylinder");
        let (v, tris) = mesh(&a);
        assert_eq!((v.len(), tris), (16, 16));
        for p in &v {
            assert!(((p[0] - 1.0).hypot(p[1] - 2.0) - 2.0).abs() < 1e-6);
        }
        assert_eq!(faces(&a).1, 8);
        // Diameter: a typed 4 is a radius of 2.
        typed(
            &mut a,
            "MeshCylinder\nSolid=No\nVerticalFaces=1\n0,0,0\nDiameter\n4\n1\n",
        );
        assert!(mesh(&a)
            .0
            .iter()
            .all(|p| (p[0].hypot(p[1]) - 2.0).abs() < 1e-6));
        typed(&mut a, "Undo\n");
        // BothSides doubles the height about the base; a picked radius point works too.
        typed(&mut a, "MeshCylinder\n0,0,0\n3,0,0\nBothSides=Yes\n5\n");
        let (v, _) = mesh(&a);
        let z = |f: fn(f64, f64) -> f64, s| v.iter().map(|p| p[2]).fold(s, f);
        assert_eq!((z(f64::min, 9.0), z(f64::max, -9.0)), (-5.0, 5.0));
        typed(
            &mut a,
            "MeshCone\nAroundFaces=6\nVerticalFaces=1\n0,0,0\n3\n4\n",
        );
        assert_eq!(last(&a), "Created MeshCone");
        let (v, tris) = mesh(&a);
        // Base ring + apex + base centre; 6 side triangles + 3 base quads (6 triangles).
        assert_eq!((v.len(), tris), (8, 12));
        assert_eq!(a.scene.doc.objects.len(), 3);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo per command");
        typed(&mut a, "MeshCone\n0,0,0\n3\n0\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert!(last(&a).contains("height"), "{}", last(&a));
        // A height below the CPlane: the apex is below and the faces still point out.
        typed(&mut a, "-4\n");
        let (v, _) = mesh(&a);
        assert!(v.contains(&[0.0, 0.0, -4.0]), "{v:?}");
        let id = narwhal_host_document::Id(a.scene.doc.objects.last().unwrap().id);
        let auth = a.history.authority.as_ref().unwrap();
        let (pv, pf) = auth.doc.mesh_faces(id).unwrap();
        for f in pf {
            let p = |k: u32| pv[k as usize];
            let (a0, b, c) = (p(f[0]), p(f[1]), p(f[2]));
            let (u, w): ([f64; 3], [f64; 3]) = (
                std::array::from_fn(|i| b[i] - a0[i]),
                std::array::from_fn(|i| c[i] - a0[i]),
            );
            let n = [
                u[1] * w[2] - u[2] * w[1],
                u[2] * w[0] - u[0] * w[2],
                u[0] * w[1] - u[1] * w[0],
            ];
            let m: [f64; 3] =
                std::array::from_fn(|i| (a0[i] + b[i] + c[i]) / 3.0 - [0.0, 0.0, -1.0][i]);
            assert!(
                n[0] * m[0] + n[1] * m[1] + n[2] * m[2] > 0.0,
                "outward {f:?}"
            );
        }
    }

    /// MeshCone DirectionConstraint=None (reference help): the end pick off the base
    /// normal puts the apex there, and the base ring is perpendicular to the axis.
    #[test]
    fn mesh_cone_direction_none_follows_the_picked_axis() {
        let mut a = app();
        typed(
            &mut a,
            "MeshCone\nDirectionConstraint=None\nAroundFaces=8\nVerticalFaces=1\n0,0,0\n2\n3,0,4\n",
        );
        assert_eq!(last(&a), "Created MeshCone");
        let (v, _) = mesh(&a);
        assert!(
            v.iter()
                .any(|p| (0..3).all(|i| (p[i] - [3.0, 0.0, 4.0][i]).abs() < 1e-9)),
            "apex at the pick: {v:?}"
        );
        let axis = [0.6, 0.0, 0.8];
        let ring: Vec<&[f64; 3]> = v
            .iter()
            .filter(|p| (p[0].hypot(p[1]).hypot(p[2]) - 2.0).abs() < 1e-9)
            .collect();
        assert_eq!(ring.len(), 8, "{v:?}");
        for p in ring {
            let d = p[0] * axis[0] + p[1] * axis[1] + p[2] * axis[2];
            assert!(d.abs() < 1e-9, "base ring perpendicular to the axis: {p:?}");
        }
        // Vertical (the default) still ignores the lean.
        typed(&mut a, "MeshCone\nVerticalFaces=1\n0,0,0\n2\n3,0,4\n");
        let (v, _) = mesh(&a);
        assert!(v.contains(&[0.0, 0.0, 4.0]), "{v:?}");
    }
}
