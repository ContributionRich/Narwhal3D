// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact geometry decoded for display: what the renderer samples (never the document's
//! geometry itself). Curves and surfaces stay NURBS; brep faces carry EVERY trim loop
//! (outer and inner) with their 2-D parameter-space trims and 3-D edges.
use crate::{ffi, Error, Result};

#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurve {
    /// 2 (a trim in a surface's parameter space) or 3.
    pub dim: usize,
    pub order: usize,
    pub knots: Vec<f64>,
    /// Homogeneous `[x*w, y*w, z*w, w]` per control point (z = 0 for dim 2).
    pub cvs: Vec<f64>,
    pub rational: bool,
}
impl NurbsCurve {
    pub fn cv_count(&self) -> usize {
        self.cvs.len() / 4
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurface {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    /// Homogeneous CVs, index `(i * count[1] + j) * 4`.
    pub cvs: Vec<f64>,
    pub rational: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopKind {
    Outer,
    Inner,
    Slit,
    CurveOnSurface,
    Unknown(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trim {
    /// The 3-D edge (index into `DisplayGeometry::Brep::edges`); None for a singular trim
    /// (a sphere pole).
    pub edge: Option<usize>,
    /// The edge runs opposite to the trim.
    pub edge_reversed: bool,
    /// The trim in the face surface's (u, v) parameter space (dim 2).
    pub curve: NurbsCurve,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub kind: LoopKind,
    pub trims: Vec<Trim>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub surface: NurbsSurface,
    pub planar: bool,
    /// The face normal is opposite to the surface normal.
    pub reversed: bool,
    pub loops: Vec<Loop>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DisplayGeometry {
    Curve(NurbsCurve),
    Surface(NurbsSurface),
    /// Breps, and the exact brep form of extrusions and other brep-capable objects.
    Brep {
        faces: Vec<Face>,
        edges: Vec<NurbsCurve>,
    },
    Mesh {
        vertices: Vec<[f64; 3]>,
        triangles: Vec<[u32; 3]>,
    },
    Point([f64; 3]),
    Points(Vec<[f64; 3]>),
    /// Text, a leader, a dimension or a text dot: its text and placement.
    Annotation(Annotation),
    /// A hatch: its plane (origin, x axis, y axis) and its boundary loops, each with
    /// whether it is an outer loop, as exact curves.
    Hatch {
        plane: [[f64; 3]; 3],
        loops: Vec<(bool, NurbsCurve)>,
    },
    /// A clipping plane (display only).
    ClippingPlane(ClippingPlane),
    /// A light.
    Light(Light),
    /// A detail of a layout page (#1778).
    Detail(Box<crate::details::DetailRecord>),
    /// Not displayable yet; named by its openNURBS class (never silently dropped).
    Unsupported(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationKind {
    Text,
    Leader,
    /// Aligned or rotated: `points` are the two definition points, the two arrow points,
    /// the dimension-line point and the text point.
    LinearDimension,
    /// Angular, radial, ordinate or centre mark: `points` is the text point only.
    OtherDimension,
    TextDot,
}

/// An annotation's text and placement, in world coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    pub kind: AnnotationKind,
    /// Plain text (rich-text formatting removed). A dimension's text may be the "<>"
    /// placeholder for its measurement.
    pub text: String,
    /// The annotation plane: origin, x axis, y axis.
    pub plane: [[f64; 3]; 3],
    /// A dimension's measured value.
    pub measurement: Option<f64>,
    /// A leader's points; see [`AnnotationKind`] for dimensions; a text dot's centre.
    pub points: Vec<[f64; 3]>,
    /// From the document ([`crate::Document::display`]; None from bare bytes and for text
    /// dots): the object id, dimension kind, displayed text, drawn text height, style
    /// arrow size and every definition point.
    pub info: Option<Box<crate::annotation::AnnotationInfo>>,
}

/// A clipping plane (openNURBS ON_ClippingPlaneSurface): display-only, it never cuts the
/// document's geometry. MEASURED openNURBS ON_ClippingPlaneInfo: a point is visible where
/// the plane equation is <= 0, so the side `plane[3]` (the normal) points to is clipped.
#[derive(Debug, Clone, PartialEq)]
pub struct ClippingPlane {
    /// Origin, x axis, y axis, z axis (the normal; x cross y).
    pub plane: [[f64; 3]; 4],
    /// The plane's extents along x and along y: `[x0, x1, y0, y1]`.
    pub extents: [f64; 4],
    pub enabled: bool,
    /// The viewports it clips (their openNURBS viewport ids).
    pub viewports: Vec<crate::Id>,
    /// Custom depth (openNURBS ON_ClippingPlane DepthEnabled / Depth). MEASURED (help:
    /// commands/clippingplane): "Clips objects beyond the depth point"; Depth is "the
    /// thickness of the visible portion of a clipped object".
    pub depth_enabled: bool,
    pub depth: f64,
    /// Objects Clipped (openNURBS ON_ClippingPlane participation lists).
    pub participation: Participation,
}

/// MEASURED (help: commands/clippingplane, Objects Clipped): "All: Clips all objects in
/// clipped views. Include Selected: Only clips the objects selected for custom clipping.
/// Exclude Selected: Only clips the objects not selected for custom clipping", by
/// objects or layers. openNURBS: ParticipationListsEnabled (off = All) and
/// ClipParticipationListsAreExclusionLists.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Participation {
    pub enabled: bool,
    pub exclusion: bool,
    pub objects: Vec<crate::Id>,
    /// Layer indices (the document's layer table).
    pub layers: Vec<i32>,
}

impl Participation {
    /// Whether a plane with these lists clips an object `id` on layer `layer`.
    pub fn clips(&self, id: crate::Id, layer: i32) -> bool {
        if !self.enabled {
            return true;
        }
        let listed = self.objects.contains(&id) || self.layers.contains(&layer);
        listed != self.exclusion
    }
}

impl ClippingPlane {
    /// The plane equation `(n, d)` with `n . p + d > 0` on the clipped side.
    pub fn equation(&self) -> [f64; 4] {
        let [o, _, _, z] = self.plane;
        let l = (z[0] * z[0] + z[1] * z[1] + z[2] * z[2])
            .sqrt()
            .max(f64::MIN_POSITIVE);
        let n = [z[0] / l, z[1] / l, z[2] / l];
        [n[0], n[1], n[2], -(n[0] * o[0] + n[1] * o[1] + n[2] * o[2])]
    }
    /// Whether `p` is clipped away (on the normal side).
    pub fn clips(&self, p: [f64; 3]) -> bool {
        let e = self.equation();
        e[0] * p[0] + e[1] * p[1] + e[2] * p[2] + e[3] > 0.0
    }
    /// The equations clipping a view: the plane, and with custom depth the opposite
    /// half-space beyond `depth` behind it (so only a slab `depth` thick stays visible).
    pub fn equations(&self) -> Vec<[f64; 4]> {
        let e = self.equation();
        let mut out = vec![e];
        if self.depth_enabled {
            out.push([-e[0], -e[1], -e[2], -e[3] - self.depth.max(0.0)]);
        }
        out
    }
    /// The four corners of its rectangle, counter-clockwise about the normal.
    pub fn corners(&self) -> [[f64; 3]; 4] {
        let [o, x, y, _] = self.plane;
        let at = |u: f64, v: f64| std::array::from_fn(|k| o[k] + u * x[k] + v * y[k]);
        let [x0, x1, y0, y1] = self.extents;
        [at(x0, y0), at(x1, y0), at(x1, y1), at(x0, y1)]
    }
}

/// openNURBS ON::light_style values of the lights the host makes and draws.
pub const LIGHT_DIRECTIONAL: u32 = 7;
pub const LIGHT_POINT: u32 = 8;
pub const LIGHT_SPOT: u32 = 9;
pub const LIGHT_LINEAR: u32 = 11;
pub const LIGHT_RECTANGULAR: u32 = 12;

/// A light (openNURBS ON_Light), in world coordinates. Not geometry: it is never exported
/// as a solid.
#[derive(Debug, Clone, PartialEq)]
pub struct Light {
    /// ON::light_style (see `LIGHT_*`).
    pub style: u32,
    pub on: bool,
    pub location: [f64; 3],
    pub direction: [f64; 3],
    /// A rectangular light's sides (ON_Light Length and Width).
    pub length: [f64; 3],
    pub width: [f64; 3],
    /// A spot light's cone half angle, radians.
    pub spot_angle: f64,
    /// Diffuse colour, RGBA (alpha 255 = opaque).
    pub color: [u8; 4],
    pub intensity: f64,
    pub name: String,
}

impl Light {
    /// The light's kind as the app names it.
    pub fn kind_name(&self) -> &'static str {
        match self.style {
            LIGHT_DIRECTIONAL | 4 => "directional light",
            LIGHT_POINT | 5 => "point light",
            LIGHT_SPOT | 6 => "spot light",
            LIGHT_RECTANGULAR => "rectangular light",
            LIGHT_LINEAR => "linear light",
            10 => "ambient light",
            _ => "light",
        }
    }
}

fn put_f64(o: &mut Vec<u8>, v: f64) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_p3(o: &mut Vec<u8>, p: [f64; 3]) {
    p.iter().for_each(|v| put_f64(o, *v));
}
fn put_str(o: &mut Vec<u8>, s: &str) {
    o.extend_from_slice(&(s.len() as u32).to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

/// The openNURBS archive of a clipping plane, applied onto `base` (an existing clipping
/// plane archive, so fields not carried here are kept) when given.
pub fn clipping_plane_archive(c: &ClippingPlane, base: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut o = Vec::new();
    c.plane.iter().for_each(|p| put_p3(&mut o, *p));
    c.extents.iter().for_each(|v| put_f64(&mut o, *v));
    o.push(c.enabled as u8);
    o.extend_from_slice(&(c.viewports.len() as u32).to_le_bytes());
    for id in &c.viewports {
        o.extend_from_slice(&id.0);
    }
    o.push(c.depth_enabled as u8);
    put_f64(&mut o, c.depth);
    let p = &c.participation;
    o.push(p.enabled as u8);
    o.push(p.exclusion as u8);
    o.extend_from_slice(&(p.objects.len() as u32).to_le_bytes());
    for id in &p.objects {
        o.extend_from_slice(&id.0);
    }
    o.extend_from_slice(&(p.layers.len() as u32).to_le_bytes());
    for l in &p.layers {
        o.extend_from_slice(&l.to_le_bytes());
    }
    ffi::special_make(9, base.unwrap_or(&[]), &o)
}

/// The openNURBS archive of a light (see [`clipping_plane_archive`] for `base`).
pub fn light_archive(l: &Light, base: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut o = Vec::new();
    o.extend_from_slice(&l.style.to_le_bytes());
    o.push(l.on as u8);
    for p in [l.location, l.direction, l.length, l.width] {
        put_p3(&mut o, p);
    }
    put_f64(&mut o, l.spot_angle);
    // Out::color: r, g, b, 255 - alpha.
    o.extend_from_slice(&[l.color[0], l.color[1], l.color[2], 255 - l.color[3]]);
    put_f64(&mut o, l.intensity);
    put_str(&mut o, &l.name);
    ffi::special_make(10, base.unwrap_or(&[]), &o)
}

/// The openNURBS archive of a detail (see [`clipping_plane_archive`] for `base`).
pub(crate) fn detail_archive(
    d: &crate::details::DetailRecord,
    base: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut o = Vec::new();
    d.rect.iter().for_each(|v| put_f64(&mut o, *v));
    put_f64(&mut o, d.page_per_model);
    let v = &d.view;
    o.extend_from_slice(&v.id.0);
    put_str(&mut o, &v.name);
    o.push(v.parallel as u8);
    for p in [v.location, v.direction, v.up] {
        put_p3(&mut o, p);
    }
    v.frustum.iter().for_each(|f| put_f64(&mut o, *f));
    put_p3(&mut o, v.target);
    o.extend_from_slice(&v.display_mode.0);
    ffi::special_make(11, base.unwrap_or(&[]), &o)
}

struct R<'a> {
    b: &'a [u8],
    at: usize,
}
impl R<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let s = self
            .b
            .get(self.at..self.at.checked_add(n).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self, item_bytes: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n.saturating_mul(item_bytes) > self.b.len() - self.at {
            return Err(bad());
        }
        Ok(n)
    }
    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f64s(&mut self, n: usize) -> Result<Vec<f64>> {
        (0..n).map(|_| self.f64()).collect()
    }
    fn p3(&mut self) -> Result<[f64; 3]> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
    fn curve(&mut self) -> Result<NurbsCurve> {
        let dim = self.u32()? as usize;
        let order = self.u32()? as usize;
        let count = self.u32()? as usize;
        let rational = self.u8()? != 0;
        if order < 2 || count < order {
            return Err(bad());
        }
        let knots = self.f64s(order + count - 2)?;
        let cvs = self.f64s(count * 4)?;
        Ok(NurbsCurve {
            dim,
            order,
            knots,
            cvs,
            rational,
        })
    }
    fn surface(&mut self) -> Result<NurbsSurface> {
        let order = [self.u32()? as usize, self.u32()? as usize];
        let count = [self.u32()? as usize, self.u32()? as usize];
        let rational = self.u8()? != 0;
        if order.iter().zip(&count).any(|(o, c)| *o < 2 || c < o) {
            return Err(bad());
        }
        let ku = self.f64s(order[0] + count[0] - 2)?;
        let kv = self.f64s(order[1] + count[1] - 2)?;
        let cvs = self.f64s(count[0] * count[1] * 4)?;
        Ok(NurbsSurface {
            order,
            count,
            knots: [ku, kv],
            cvs,
            rational,
        })
    }
}

fn bad() -> Error {
    Error::new("malformed display geometry")
}

/// One leaf segment of a polycurve (nested polycurves flattened): its interval of the
/// polycurve's parameter and the degree of its own curve (lines and polylines are 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolycurveLeaf {
    pub domain: [f64; 2],
    pub degree: u32,
}

/// The leaf segments of an exact ON_PolyCurve archive, in order (display only: which
/// spans of its control polygon lie on the curve). Anything else is an error.
pub fn polycurve_leaves(archive: &[u8]) -> Result<Vec<PolycurveLeaf>> {
    let bytes = ffi::polycurve_leaves(archive)?;
    let mut r = R { b: &bytes, at: 0 };
    let n = r.count(20)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let domain = [r.f64()?, r.f64()?];
        out.push(PolycurveLeaf {
            domain,
            degree: r.u32()?,
        });
    }
    if r.at != bytes.len() {
        return Err(bad());
    }
    Ok(out)
}

/// Decode an exact openNURBS geometry archive for display.
pub fn decode(archive: &[u8]) -> Result<DisplayGeometry> {
    let bytes = ffi::display(archive)?;
    let mut r = R { b: &bytes, at: 0 };
    if r.take(4)? != b"NHG1" {
        return Err(bad());
    }
    let out = match r.u32()? {
        1 => DisplayGeometry::Curve(r.curve()?),
        8 => {
            let plane = [r.p3()?, r.p3()?, r.p3()?];
            let n = r.count(1)?;
            let mut loops = Vec::with_capacity(n);
            for _ in 0..n {
                let outer = r.u8()? != 0;
                loops.push((outer, r.curve()?));
            }
            DisplayGeometry::Hatch { plane, loops }
        }
        6 => DisplayGeometry::Surface(r.surface()?),
        9 => {
            let plane = [r.p3()?, r.p3()?, r.p3()?, r.p3()?];
            let extents = [r.f64()?, r.f64()?, r.f64()?, r.f64()?];
            let enabled = r.u8()? != 0;
            let n = r.count(16)?;
            let viewports = (0..n)
                .map(|_| Ok(crate::Id(r.take(16)?.try_into().unwrap())))
                .collect::<Result<Vec<_>>>()?;
            let depth_enabled = r.u8()? != 0;
            let depth = r.f64()?;
            let enabled_lists = r.u8()? != 0;
            let exclusion = r.u8()? != 0;
            let n = r.count(16)?;
            let objects = (0..n)
                .map(|_| Ok(crate::Id(r.take(16)?.try_into().unwrap())))
                .collect::<Result<Vec<_>>>()?;
            let n = r.count(4)?;
            let layers = (0..n)
                .map(|_| Ok(r.u32()? as i32))
                .collect::<Result<Vec<_>>>()?;
            DisplayGeometry::ClippingPlane(ClippingPlane {
                participation: Participation {
                    enabled: enabled_lists,
                    exclusion,
                    objects,
                    layers,
                },
                plane,
                extents,
                enabled,
                viewports,
                depth_enabled,
                depth,
            })
        }
        10 => {
            let style = r.u32()?;
            let on = r.u8()? != 0;
            let [location, direction, length, width] = [r.p3()?, r.p3()?, r.p3()?, r.p3()?];
            let spot_angle = r.f64()?;
            let c = r.take(4)?;
            let color = [c[0], c[1], c[2], 255 - c[3]];
            let intensity = r.f64()?;
            let n = r.count(1)?;
            let name = String::from_utf8_lossy(r.take(n)?).into_owned();
            DisplayGeometry::Light(Light {
                style,
                on,
                location,
                direction,
                length,
                width,
                spot_angle,
                color,
                intensity,
                name,
            })
        }
        11 => {
            let rect = [r.f64()?, r.f64()?, r.f64()?, r.f64()?];
            let page_per_model = r.f64()?;
            let id = crate::Id(r.take(16)?.try_into().unwrap());
            let n = r.count(1)?;
            let name = String::from_utf8_lossy(r.take(n)?).into_owned();
            let parallel = r.u8()? != 0;
            let [location, direction, up] = [r.p3()?, r.p3()?, r.p3()?];
            let mut frustum = [0.0; 6];
            for f in &mut frustum {
                *f = r.f64()?;
            }
            let target = r.p3()?;
            let mut view =
                crate::NamedView::new(&name, parallel, location, direction, up, frustum, target);
            view.id = id;
            view.display_mode = crate::Id(r.take(16)?.try_into().unwrap());
            DisplayGeometry::Detail(Box::new(crate::details::DetailRecord {
                rect,
                page_per_model,
                view,
            }))
        }
        2 => {
            let nf = r.count(1)?;
            let mut faces = Vec::with_capacity(nf);
            for _ in 0..nf {
                let surface = r.surface()?;
                let planar = r.u8()? != 0;
                let reversed = r.u8()? != 0;
                let nl = r.count(1)?;
                let mut loops = Vec::with_capacity(nl);
                for _ in 0..nl {
                    let kind = match r.u8()? {
                        1 => LoopKind::Outer,
                        2 => LoopKind::Inner,
                        3 => LoopKind::Slit,
                        4 => LoopKind::CurveOnSurface,
                        k => LoopKind::Unknown(k),
                    };
                    let nt = r.count(1)?;
                    let mut trims = Vec::with_capacity(nt);
                    for _ in 0..nt {
                        let ei = r.u32()? as i32;
                        let edge_reversed = r.u8()? != 0;
                        trims.push(Trim {
                            edge: usize::try_from(ei).ok(),
                            edge_reversed,
                            curve: r.curve()?,
                        });
                    }
                    loops.push(Loop { kind, trims });
                }
                faces.push(Face {
                    surface,
                    planar,
                    reversed,
                    loops,
                });
            }
            let ne = r.count(1)?;
            let edges = (0..ne).map(|_| r.curve()).collect::<Result<Vec<_>>>()?;
            if faces
                .iter()
                .flat_map(|f| &f.loops)
                .flat_map(|l| &l.trims)
                .any(|t| t.edge.is_some_and(|e| e >= edges.len()))
            {
                return Err(bad());
            }
            DisplayGeometry::Brep { faces, edges }
        }
        3 => {
            let nv = r.count(24)?;
            let vertices = (0..nv).map(|_| r.p3()).collect::<Result<Vec<_>>>()?;
            let nt = r.count(12)?;
            let mut triangles = Vec::with_capacity(nt);
            for _ in 0..nt {
                let t = [r.u32()?, r.u32()?, r.u32()?];
                if t.iter().any(|i| *i as usize >= nv) {
                    return Err(bad());
                }
                triangles.push(t);
            }
            DisplayGeometry::Mesh {
                vertices,
                triangles,
            }
        }
        4 => DisplayGeometry::Point(r.p3()?),
        5 => {
            let n = r.count(24)?;
            DisplayGeometry::Points((0..n).map(|_| r.p3()).collect::<Result<Vec<_>>>()?)
        }
        7 => {
            let kind = match r.u8()? {
                1 => AnnotationKind::Text,
                2 => AnnotationKind::Leader,
                3 => AnnotationKind::LinearDimension,
                4 => AnnotationKind::OtherDimension,
                5 => AnnotationKind::TextDot,
                _ => return Err(bad()),
            };
            let n = r.count(1)?;
            let text = String::from_utf8(r.take(n)?.to_vec()).map_err(|_| bad())?;
            let plane = [r.p3()?, r.p3()?, r.p3()?];
            let m = r.f64()?;
            let n = r.count(24)?;
            let points = (0..n).map(|_| r.p3()).collect::<Result<Vec<_>>>()?;
            DisplayGeometry::Annotation(Annotation {
                kind,
                text,
                plane,
                measurement: (!m.is_nan()).then_some(m),
                points,
                info: None,
            })
        }
        0 => {
            let n = r.count(1)?;
            DisplayGeometry::Unsupported(String::from_utf8_lossy(r.take(n)?).into_owned())
        }
        _ => return Err(bad()),
    };
    if r.at != bytes.len() {
        return Err(bad());
    }
    Ok(out)
}
