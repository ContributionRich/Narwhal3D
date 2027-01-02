//! Catmull-Clark subdivision of a control cage, with the openNURBS `ON_SubD`
//! crease, corner and dart rules (`ON_SubDimple::GlobalSubdivide`,
//! `ON_SubDimple::LocalSubdivide`, `ON_SubD{Vertex,Edge,Face}::
//! EvaluateCatmullClarkSubdivisionPoint`, `ON_SubDSectorType`).
//!
//! Vertex rules: smooth and dart vertices use the Catmull-Clark rule
//! `(1 - 2/n) V + (sum of edge ends + sum of face centroids) / n^2`; a crease
//! vertex uses `(6 V + A + B) / 8` with its two crease neighbours; a corner
//! stays where it is. Crease edges split at their midpoint. A smooth edge with
//! one tagged (non-smooth) end replaces the `3/8 (P0 + P1)` part of its rule by
//! `3/4 (w P_tagged + (1 - w) P_other)`, where `w` is the sector coefficient
//! `1/2 + cos(theta) / 3` of the sector around the tagged end; a `SmoothX` edge
//! (both ends tagged) ignores the coefficients. Sector coefficients are
//! recomputed from each level's cage, which equals openNURBS carrying them down
//! from level 0: subdivision keeps every sector's face count and the directions
//! of a corner's crease edges.
//!
//! Limits, refused by name: semi-sharp creases do not exist in [`Cage`]; a
//! pinned corner whose smooth edges are not bounded by two distinct creases has
//! no corner sector angle (openNURBS has no defined rule for it either).

use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::fmt;

use narwhal_detmath::DetMath;

use crate::cage::{Cage, CageError, Edge, FaceId, VertexTag};

/// A subdivision refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubdivideError {
    Cage(CageError),
    EmptyCage,
    NoFacesSelected,
    /// A pinned vertex with a smooth edge whose sector is not closed by two
    /// different crease edges, so it has no corner sector angle.
    CornerSectorUnbounded {
        vertex: u32,
    },
}

impl fmt::Display for SubdivideError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Cage(e) => write!(f, "{e}"),
            Self::EmptyCage => write!(f, "cannot subdivide an empty SubD cage"),
            Self::NoFacesSelected => write!(f, "no SubD faces were selected to subdivide"),
            Self::CornerSectorUnbounded { vertex } => write!(
                f,
                "corner vertex {vertex} has a smooth sector not bounded by two creases"
            ),
        }
    }
}

impl std::error::Error for SubdivideError {}

impl From<CageError> for SubdivideError {
    fn from(e: CageError) -> Self {
        Self::Cage(e)
    }
}

type P3 = [f64; 3];

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// One global Catmull-Clark step: every face becomes one quad per side.
pub fn subdivide(cage: &Cage) -> Result<Cage, SubdivideError> {
    let rules = Rules::new(cage)?;
    let all: Vec<u32> = cage.faces.iter().map(|(f, _, _)| f).collect();
    rules.build(&all)
}

/// `levels` global steps.
pub fn subdivide_levels(cage: &Cage, levels: u32) -> Result<Cage, SubdivideError> {
    let mut out = cage.clone();
    for _ in 0..levels {
        out = subdivide(&out)?;
    }
    Ok(out)
}

/// openNURBS `LocalSubdivide`: the listed faces become quads around their
/// centroid; every other face keeps its vertices and gains the new midpoints
/// of the edges it shares with them. Only vertices whose every edge belongs to
/// a listed face move. Listing every face is a global step.
pub fn subdivide_faces(cage: &Cage, faces: &[FaceId]) -> Result<Cage, SubdivideError> {
    let mut marked = BTreeSet::new();
    for &f in faces {
        cage.face_vertices(f)?;
        marked.insert(f.index);
    }
    if marked.is_empty() {
        return Err(SubdivideError::NoFacesSelected);
    }
    let rules = Rules::new(cage)?;
    let marked: Vec<u32> = marked.into_iter().collect();
    rules.build(&marked)
}

struct Rules<'a> {
    cage: &'a Cage,
    tags: Vec<Option<VertexTag>>,
}

impl<'a> Rules<'a> {
    fn new(cage: &'a Cage) -> Result<Self, SubdivideError> {
        if cage.face_count() == 0 {
            return Err(SubdivideError::EmptyCage);
        }
        cage.validate()?;
        let mut tags = vec![None; cage.vertices.records().len()];
        for v in cage.vertex_ids() {
            tags[v.index as usize] = Some(cage.vertex_tag(v)?);
        }
        Ok(Self { cage, tags })
    }

    fn tag(&self, v: u32) -> VertexTag {
        self.tags[v as usize].expect("live vertex tag")
    }

    fn point(&self, v: u32) -> P3 {
        self.cage.vertices.get(v).expect("live vertex").point
    }

    fn edge(&self, e: u32) -> &Edge {
        self.cage.edge_at(e)
    }

    fn is_crease(&self, e: u32) -> bool {
        let edge = self.edge(e);
        edge.crease || edge.uses.len() != 2
    }

    fn other_end(&self, e: u32, v: u32) -> u32 {
        let [a, b] = self.edge(e).ends;
        if a == v {
            b
        } else {
            a
        }
    }

    fn centroid(&self, f: u32) -> P3 {
        let face = self.cage.face_at(f);
        let sum = face
            .vertices
            .iter()
            .fold([0.0; 3], |s, &v| add(s, self.point(v)));
        scale(sum, 1.0 / face.vertices.len() as f64)
    }

    /// The other edge of face `f` at vertex `v`, given one of them.
    fn turn(&self, f: u32, e: u32, v: u32) -> u32 {
        let face = self.cage.face_at(f);
        let n = face.edges.len();
        let side = face
            .edges
            .iter()
            .position(|&x| x == e)
            .expect("edge on face");
        if face.vertices[side] == v {
            face.edges[(side + n - 1) % n]
        } else {
            face.edges[(side + 1) % n]
        }
    }

    /// Faces of the sector at `v` that holds smooth edge `e`, and the crease
    /// edges bounding it on each side (`None` when it wraps all the way).
    fn sector(&self, v: u32, e: u32) -> (usize, [Option<u32>; 2]) {
        let mut faces = BTreeSet::new();
        let mut bounds = [None, None];
        for (k, &(start, _)) in self.edge(e).uses.iter().enumerate() {
            let (mut f, mut at) = (start, e);
            loop {
                faces.insert(f);
                let next = self.turn(f, at, v);
                if self.is_crease(next) {
                    bounds[k] = Some(next);
                    break;
                }
                if next == e {
                    break;
                }
                let uses = &self.edge(next).uses;
                f = if uses[0].0 == f { uses[1].0 } else { uses[0].0 };
                at = next;
            }
        }
        (faces.len(), bounds)
    }

    /// `ON_SubDSectorType` coefficient for smooth edge `e` at tagged end `v`.
    fn sector_coefficient(&self, v: u32, e: u32) -> Result<f64, SubdivideError> {
        let (n, bounds) = self.sector(v, e);
        let theta = match self.tag(v) {
            VertexTag::Smooth => unreachable!("only a tagged end has a sector coefficient"),
            VertexTag::Crease => PI / n as f64,
            VertexTag::Dart => 2.0 * PI / n as f64,
            VertexTag::Corner => {
                let (Some(a), Some(b)) = (bounds[0], bounds[1]) else {
                    return Err(SubdivideError::CornerSectorUnbounded { vertex: v });
                };
                let p = self.point(v);
                let angle = corner_angle(
                    sub(self.point(self.other_end(a, v)), p),
                    sub(self.point(self.other_end(b, v)), p),
                );
                corner_sector_theta(n, angle)
                    .ok_or(SubdivideError::CornerSectorUnbounded { vertex: v })?
            }
        };
        Ok(coefficient_from_theta(theta))
    }

    fn vertex_point(&self, v: u32) -> P3 {
        let p = self.point(v);
        let vertex = self.cage.vertices.get(v).expect("live vertex");
        match self.tag(v) {
            VertexTag::Corner => p,
            VertexTag::Crease => {
                let mut ends = vertex
                    .edges
                    .iter()
                    .filter(|&&e| self.is_crease(e))
                    .map(|&e| self.point(self.other_end(e, v)));
                let (a, b) = (ends.next().expect("crease"), ends.next().expect("crease"));
                scale(add(scale(p, 6.0), add(a, b)), 0.125)
            }
            VertexTag::Smooth | VertexTag::Dart => {
                let faces: BTreeSet<u32> = vertex
                    .edges
                    .iter()
                    .flat_map(|&e| self.edge(e).uses.iter().map(|&(f, _)| f))
                    .collect();
                let n = vertex.edges.len() as f64;
                let edge_sum = vertex
                    .edges
                    .iter()
                    .fold([0.0; 3], |s, &e| add(s, self.point(self.other_end(e, v))));
                let face_sum = faces
                    .iter()
                    .fold([0.0; 3], |s, &f| add(s, self.centroid(f)));
                add(
                    scale(p, 1.0 - 2.0 / n),
                    scale(add(edge_sum, face_sum), 1.0 / (n * n)),
                )
            }
        }
    }

    fn edge_point(&self, e: u32) -> Result<P3, SubdivideError> {
        let edge = self.edge(e);
        let [a, b] = edge.ends;
        let (pa, pb) = (self.point(a), self.point(b));
        let ends = add(pa, pb);
        if self.is_crease(e) {
            return Ok(scale(ends, 0.5));
        }
        let smooth = |v| self.tag(v) == VertexTag::Smooth;
        let tagged = if !smooth(a) {
            Some(a)
        } else if !smooth(b) {
            Some(b)
        } else {
            None
        };
        let smooth_x = !smooth(a) && !smooth(b);
        let base = match tagged {
            Some(t) if !smooth_x => {
                let w = self.sector_coefficient(t, e)?;
                let (pt, po) = if t == a { (pa, pb) } else { (pb, pa) };
                scale(add(scale(pt, w), scale(po, 1.0 - w)), 0.75)
            }
            _ => scale(ends, 0.375),
        };
        // Each neighbouring n-gon adds its centroid / 4 beyond the 3/8 part.
        let mut point = base;
        let mut x = -0.125;
        for &(f, _) in &edge.uses {
            let face = self.cage.face_at(f);
            let k = 4.0 * face.vertices.len() as f64;
            let others = face
                .vertices
                .iter()
                .filter(|&&v| v != a && v != b)
                .fold([0.0; 3], |s, &v| add(s, self.point(v)));
            point = add(point, scale(others, 1.0 / k));
            x += 1.0 / k;
        }
        Ok(add(point, scale(ends, x)))
    }

    /// Builds the next cage from the listed (marked) faces.
    fn build(&self, marked: &[u32]) -> Result<Cage, SubdivideError> {
        let cage = self.cage;
        let marked_set: BTreeSet<u32> = marked.iter().copied().collect();
        let mut edge_marked = BTreeSet::new();
        for &f in marked {
            edge_marked.extend(cage.face_at(f).edges.iter().copied());
        }
        let mut points = Vec::new();
        let mut vmap = vec![usize::MAX; cage.vertices.records().len()];
        let mut pins = Vec::new();
        for (v, _, vertex) in cage.vertices.iter() {
            let moves = vertex.edges.iter().all(|e| edge_marked.contains(e));
            vmap[v as usize] = points.len();
            if vertex.corner {
                pins.push(points.len());
            }
            points.push(if moves {
                self.vertex_point(v)
            } else {
                vertex.point
            });
        }
        let mut emap = vec![usize::MAX; cage.edges.records().len()];
        for &e in &edge_marked {
            let edge = self.edge(e);
            let all_marked = edge.uses.iter().all(|(f, _)| marked_set.contains(f));
            let point = if all_marked {
                self.edge_point(e)?
            } else {
                let [a, b] = edge.ends;
                scale(add(self.point(a), self.point(b)), 0.5)
            };
            emap[e as usize] = points.len();
            points.push(point);
        }
        let mut faces: Vec<Vec<usize>> = Vec::new();
        for (f, _, face) in cage.faces.iter() {
            let n = face.vertices.len();
            if marked_set.contains(&f) {
                let center = points.len();
                points.push(self.centroid(f));
                for i in 0..n {
                    faces.push(vec![
                        vmap[face.vertices[i] as usize],
                        emap[face.edges[i] as usize],
                        center,
                        emap[face.edges[(i + n - 1) % n] as usize],
                    ]);
                }
            } else {
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    out.push(vmap[face.vertices[i] as usize]);
                    if edge_marked.contains(&face.edges[i]) {
                        out.push(emap[face.edges[i] as usize]);
                    }
                }
                faces.push(out);
            }
        }
        let mut next = Cage::from_faces(&points, &faces)?;
        let ids: Vec<_> = next.vertex_ids().collect();
        for p in pins {
            next.set_corner(ids[p], true)?;
        }
        for (e, _, edge) in cage.edges.iter() {
            if !edge.crease || edge.uses.len() != 2 {
                continue;
            }
            let [a, b] = edge.ends.map(|v| ids[vmap[v as usize]]);
            let pieces = if edge_marked.contains(&e) {
                let m = ids[emap[e as usize]];
                vec![(a, m), (m, b)]
            } else {
                vec![(a, b)]
            };
            for (x, y) in pieces {
                let id = next.edge_between(x, y).expect("subdivided crease edge");
                next.set_edge_crease(id, true)?;
            }
        }
        debug_assert!(next.edge_ids().all(|e| next.edge_tag(e).is_ok()));
        Ok(next)
    }
}

/// `ON_SubDSectorType::SectorCoefficientFromTheta`.
pub(crate) fn coefficient_from_theta(theta: f64) -> f64 {
    let mut c = theta.dcos();
    let tol = 1e-6;
    if c.abs() <= tol {
        c = 0.0;
    } else if (c.abs() - 0.5).abs() <= tol {
        c = 0.5f64.copysign(c);
    } else if c.abs() + tol >= 1.0 {
        c = 1.0f64.copysign(c);
    }
    // openNURBS clamps to [1/6, 5/6], which |c| <= 1 already guarantees.
    0.5 + c / 3.0
}

const MAX_CORNER_INDEX: u32 = 72;
const MIN_CORNER_ANGLE: f64 = 2.0 * PI / MAX_CORNER_INDEX as f64;
const MAX_CORNER_ANGLE: f64 = 2.0 * PI - MIN_CORNER_ANGLE;

/// `ON_SubDSectorType::CornerSectorAngleRadiansFromEdges`: the unsigned angle
/// in `[0, pi]` between the two crease directions (a concave corner measures
/// as its convex complement, as in openNURBS).
pub(crate) fn corner_angle(a: P3, b: P3) -> f64 {
    let unit = |v: P3| scale(v, 1.0 / (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt());
    let (a, b) = (unit(a), unit(b));
    let cos = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let sin = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    // openNURBS also zeroes |cos| and |sin| below 0.002 first; the two
    // 0.999 snaps below already cover those angles.
    let alpha = if sin >= 0.999 {
        0.5 * PI
    } else if cos.abs() >= 0.999 {
        if cos < 0.0 {
            PI
        } else {
            0.0
        }
    } else {
        sin.datan2(cos)
    };
    // openNURBS then clamps to [5, 355] degrees and snaps pi; the clamps and
    // the 5-degree grid in `corner_sector_theta` give the same result.
    alpha
}

/// `ON_SubDSectorType::AngleRadiansFromCornerAngleIndex`. Its special cases
/// (pi/6, pi/4, ...) are bit-equal to `i * 5 degrees` in f64, so one formula.
fn angle_from_corner_index(i: u32) -> f64 {
    f64::from(i) * MIN_CORNER_ANGLE
}

/// `ON_SubDSectorType::CornerSectorThetaFromCornerAngle`.
pub(crate) fn corner_sector_theta(faces: usize, angle: f64) -> Option<f64> {
    let tol = 0.25 * PI / 180.0;
    // `corner_angle` is already in [0, pi]; openNURBS' fold of angles above pi
    // and its snap of the last quarter degree to pi change nothing here.
    let a = angle;
    if a <= tol {
        return None;
    }
    let index = if a <= MIN_CORNER_ANGLE {
        1
    } else if a >= MAX_CORNER_ANGLE {
        MAX_CORNER_INDEX - 1
    } else {
        let mut i = (f64::from(MAX_CORNER_INDEX) * (a / (2.0 * PI))).floor() as u32;
        if i >= MAX_CORNER_INDEX - 1 {
            i = MAX_CORNER_INDEX - 1;
        } else if i < 1 {
            i = 1;
        } else {
            let d0 = (angle_from_corner_index(i) - a).abs();
            let d1 = (angle_from_corner_index(i + 1) - a).abs();
            if d1 < d0 {
                i += 1;
            }
        }
        i
    };
    Some(angle_from_corner_index(index) / faces as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sector_coefficients_match_the_opennurbs_closed_forms() {
        // Crease sector of one face: theta = pi, w = 1/2 - 1/3.
        assert_eq!(coefficient_from_theta(PI), 0.5 - 1.0 / 3.0);
        assert_eq!(coefficient_from_theta(PI / 2.0), 0.5);
        assert_eq!(coefficient_from_theta(PI / 3.0), 0.5 + 0.5 / 3.0);
        // A right-angle corner over three faces: theta = pi/6.
        let theta = corner_sector_theta(3, corner_angle([1.0, 0.0, 0.0], [0.0, 2.0, 0.0]));
        assert_eq!(theta, Some(PI / 6.0));
        // Angles snap to the 5-degree grid: 47 degrees -> 45.
        let a = 47f64.to_radians();
        let theta =
            corner_sector_theta(1, corner_angle([1.0, 0.0, 0.0], [a.dcos(), a.dsin(), 0.0]));
        assert_eq!(theta, Some(0.25 * PI));
        assert_eq!(corner_sector_theta(1, 0.001), None);
        let at = |deg: f64| {
            let r = deg.to_radians();
            corner_angle([2.0, 0.0, 0.0], [r.dcos(), r.dsin(), 0.0])
        };
        // Within 2.56 degrees of a right angle the angle is exactly pi/2:
        // 87.44 would otherwise round to the 85-degree grid line.
        assert_eq!(corner_sector_theta(1, at(87.44)), Some(0.5 * PI));
        // Within 2.56 degrees of straight it is 0 (refused) or pi.
        assert_eq!(corner_sector_theta(1, at(2.5)), None);
        assert_eq!(corner_sector_theta(2, at(177.5)), Some(0.5 * PI));
        // Nearest grid angle, not the floor: 48.5 degrees -> 50.
        let a = 48.5f64.to_radians();
        let theta =
            corner_sector_theta(1, corner_angle([1.0, 0.0, 0.0], [a.dcos(), a.dsin(), 0.0]));
        assert_eq!(theta, Some(10.0 * MIN_CORNER_ANGLE));
        // Cosines within 1e-6 of 0, 1/2 and 1 snap, so the common weights are exact.
        assert_eq!(coefficient_from_theta(PI / 2.0 + 1e-7), 0.5);
        assert_eq!(coefficient_from_theta(PI / 3.0 + 1e-7), 0.5 + 0.5 / 3.0);
        assert_eq!(
            coefficient_from_theta(2.0 * PI / 3.0 + 1e-7),
            0.5 - 0.5 / 3.0
        );
        assert_eq!(coefficient_from_theta(1e-4), 0.5 + 1.0 / 3.0);
    }
}
