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
