//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! MeshToNURB: every face of a polygon mesh as a NURBS surface, all joined along the mesh
//! edges into one polysurface, as an "ONBREP 1" description (native/brep_writer/README.md).
//! The result is faceted BY DEFINITION (one surface per mesh face); the caller tags it
//! mesh-derived and never presents it as analytic geometry.
//!
//! * A quad `[a, b, c, d]` is the degree-1 surface with corners a (0,0), b (1,0),
//!   c (1,1) and d (0,1): exactly the bilinear patch (flat when the quad is flat).
//! * A triangle `[a, b, c, c]` is the same surface with its v = 1 side collapsed into c
//!   (help MeshToNURB, TrimTriangularFaces=No: "untrimmed surfaces that have one edge
//!   collapsed into a point"); that side is a singular trim.
//! * Each surface's normal (u x v) is the face's own winding, so the polysurface faces
//!   the way the mesh does.
//! * Vertices within `tolerance` of each other are one vertex (a mesh's split normals or
//!   texture seams store one point twice); a face that then repeats a corner is skipped.

use crate::detmath::DetMath;
use std::collections::HashMap;
use std::fmt::Write;

type P3 = [f64; 3];

/// openNURBS's own cap on brep faces in one description (brep_writer README).
pub const MAX_FACES: usize = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    pub text: String,
    pub faces: usize,
    /// Faces skipped because a corner repeats once nearby vertices are one.
    pub degenerate: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescribeError {
    NonFinite,
    BadIndex,
    TooMany,
    Empty,
}

impl DescribeError {
    pub fn reason(self) -> String {
        match self {
            Self::NonFinite => "has a vertex that is not finite".into(),
            Self::BadIndex => "has a face that names a missing vertex".into(),
            Self::TooMany => format!("has more than {MAX_FACES} faces"),
            Self::Empty => "has no face with distinct corners".into(),
        }
    }
}

/// Vertices within `tolerance` of an earlier one made one: the distinct points in
/// first-use order, and each input vertex's point. Shared by Mesh (a solid's faces
/// meshed apart meet on their common edges) and MeshToNURB.
pub fn weld(vertices: &[P3], tolerance: f64) -> (Vec<P3>, Vec<u32>) {
    // A grid of `tolerance` cells, neighbours searched.
    // Any cell size finds the points within `tolerance`; a zero tolerance uses 1.
    let cell = if tolerance > 0.0 { tolerance } else { 1.0 };
    let key = |p: &P3| p.map(|x| (x / cell).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let mut points: Vec<P3> = Vec::new();
    let mut slot = vec![0u32; vertices.len()];
    for (i, p) in vertices.iter().enumerate() {
        let k = key(p);
        let mut found = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let c = [
                        k[0].saturating_add(dx),
                        k[1].saturating_add(dy),
                        k[2].saturating_add(dz),
                    ];
                    for &j in grid.get(&c).into_iter().flatten() {
                        let q = points[j as usize];
                        let d = (0..3).map(|a| (p[a] - q[a]).dpowi(2)).sum::<f64>().sqrt();
                        if d <= tolerance {
                            found = Some(j);
                            break 'search;
                        }
                    }
                }
            }
        }
        slot[i] = found.unwrap_or_else(|| {
            points.push(*p);
            let j = points.len() as u32 - 1;
            grid.entry(k).or_default().push(j);
            j
        });
    }
    (points, slot)
}

/// The description of the polysurface of `faces` (four indices each; a triangle repeats
/// its last).
pub fn describe(
    vertices: &[P3],
    faces: &[[u32; 4]],
    tolerance: f64,
) -> Result<Described, DescribeError> {
    if vertices.iter().flatten().any(|x| !x.is_finite()) {
        return Err(DescribeError::NonFinite);
    }
    if faces
        .iter()
        .flatten()
        .any(|i| *i as usize >= vertices.len())
    {
        return Err(DescribeError::BadIndex);
    }
    if faces.len() > MAX_FACES {
        return Err(DescribeError::TooMany);
    }
    let (points, slot) = weld(vertices, tolerance);
    // The faces by welded corner, triangles as three corners.
    let mut kept: Vec<Vec<u32>> = Vec::new();
    let mut degenerate = 0;
    for f in faces {
        let mut c: Vec<u32> = f.iter().map(|i| slot[*i as usize]).collect();
        if f[2] == f[3] {
            c.pop();
        }
        let distinct = (0..c.len()).all(|i| (i + 1..c.len()).all(|j| c[i] != c[j]));
        if distinct {
            kept.push(c);
        } else {
            degenerate += 1;
        }
    }
    if kept.is_empty() {
        return Err(DescribeError::Empty);
    }
    // Edges: one per pair of corners, stored from the lower vertex number.
    let mut edges: Vec<[u32; 2]> = Vec::new();
    let mut edge_of: HashMap<(u32, u32), usize> = HashMap::new();
    let mut edge = |a: u32, b: u32| -> (usize, bool) {
        let k = (a.min(b), a.max(b));
        let e = *edge_of.entry(k).or_insert_with(|| {
            edges.push([k.0, k.1]);
            edges.len() - 1
        });
        (e, a != k.0)
    };
    let mut trims: Vec<Vec<(i64, bool, i64)>> = Vec::new();
    for c in &kept {
        let ring: Vec<(i64, bool, i64)> = if c.len() == 4 {
            (0..4)
                .map(|i| {
                    let (e, r) = edge(c[i], c[(i + 1) % 4]);
                    (e as i64, r, -1)
                })
                .collect()
        } else {
            let (ab, r0) = edge(c[0], c[1]);
            let (bc, r1) = edge(c[1], c[2]);
            let (ca, r2) = edge(c[2], c[0]);
            vec![
                (ab as i64, r0, -1),
                (bc as i64, r1, -1),
                (-1, false, c[2] as i64),
                (ca as i64, r2, -1),
            ]
        };
        trims.push(ring);
    }
    let mut out = format!("ONBREP 1\ntol {tolerance:e}\nvertices {}", points.len());
    let numbers = |out: &mut String, v: &[f64]| {
        for x in v {
            let _ = write!(out, " {x:e}");
        }
    };
    for p in &points {
        numbers(&mut out, p);
    }
    let _ = write!(out, "\nedges {}\n", edges.len());
    for [a, b] in &edges {
        let _ = write!(out, "{a} {b} 3 0 2 2");
        numbers(&mut out, &points[*a as usize]);
        numbers(&mut out, &points[*b as usize]);
        numbers(&mut out, &[0.0, 1.0]);
        out.push('\n');
    }
    let _ = writeln!(out, "faces {}", kept.len());
    const UV: [[f64; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    for (c, ring) in kept.iter().zip(&trims) {
        let corner = |k: usize| points[c[k.min(c.len() - 1)] as usize];
        // U outer, V inner: (0,0) (0,1) (1,0) (1,1) = a, d, b, c (a triangle's d is c).
        let d = if c.len() == 4 { corner(3) } else { corner(2) };
        let _ = write!(out, "0 0 2 2 2 2");
        for p in [corner(0), d, corner(1), corner(2)] {
            numbers(&mut out, &p);
        }
        numbers(&mut out, &[0.0, 1.0, 0.0, 1.0]);
        let _ = write!(out, " 1 1 4");
        for (k, (e, r, singular)) in ring.iter().enumerate() {
            let _ = write!(out, " {e} {} {singular} 2 0 2 2", usize::from(*r));
            numbers(&mut out, &UV[k]);
            numbers(&mut out, &UV[(k + 1) % 4]);
            numbers(&mut out, &[0.0, 1.0]);
        }
        out.push('\n');
    }
    Ok(Described {
        text: out,
        faces: kept.len(),
        degenerate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    /// One unit quad: 4 vertices, 4 edges, one bilinear face with the mesh's corners in
    /// openNURBS order, its trims around the unit square on the edges in loop order.
    #[test]
    fn a_quad_is_one_bilinear_face() {
        let v = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let d = describe(&v, &[[0, 1, 2, 3]], 1e-6).unwrap();
        assert_eq!((d.faces, d.degenerate), (1, 0));
        let t = tokens(&d.text);
        let at = |w: &str| t.iter().position(|x| x == w).unwrap();
        assert_eq!(t[at("vertices") + 1], "4");
        assert_eq!(t[at("edges") + 1], "4");
        // Edge 2 joins vertices 2 and 3 (stored low to high).
        let e = at("edges") + 2;
        assert_eq!(&t[e + 2 * 14..e + 2 * 14 + 2], ["2", "3"]);
        let f = at("faces") + 2;
        let cv: Vec<f64> = t[f + 6..f + 18]
            .iter()
            .map(|x| x.parse().unwrap())
            .collect();
        assert_eq!(
            cv,
            [0., 0., 0., 0., 1., 0., 2., 0., 0., 2., 1., 0.],
            "a, d, b, c"
        );
        // Third trim: edge 2 run from 2 to 3 (forward), from (1,1) to (0,1).
        let third = f + 25 + 2 * 13;
        assert_eq!(&t[third..third + 3], ["2", "0", "-1"]);
        let uv: Vec<f64> = t[third + 7..third + 11]
            .iter()
            .map(|x| x.parse().unwrap())
            .collect();
        assert_eq!(uv, [1.0, 1.0, 0.0, 1.0]);
        // Fourth trim: edge 3 (0-3) run from 3 to 0: reversed.
        let fourth = third + 13;
        assert_eq!(&t[fourth..fourth + 3], ["3", "1", "-1"]);
    }

    /// A triangle's v = 1 side is a singular trim at its third corner; two triangles on
    /// one diagonal share it.
    #[test]
    fn triangles_collapse_into_their_third_corner() {
        let v = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let d = describe(&v, &[[0, 1, 2, 2], [0, 2, 3, 3]], 1e-6).unwrap();
        let t = tokens(&d.text);
        let at = |w: &str| t.iter().position(|x| x == w).unwrap();
        assert_eq!(t[at("edges") + 1], "5", "the diagonal is one edge");
        assert!(
            d.text.contains(" -1 0 2 2 0 2 2 1e0 1e0 0e0 1e0 0e0 1e0"),
            "{}",
            d.text
        );
        assert!(d.text.contains(" -1 0 3 2 0 2 2"), "{}", d.text);
    }

    /// Copies of a vertex within tolerance are one; a face left with a repeated corner is
    /// skipped and counted.
    #[test]
    fn nearby_vertices_are_one() {
        let v = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0 + 1e-9, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 1.0, 0.0],
        ];
        let d = describe(&v, &[[0, 1, 2, 2], [3, 4, 5, 2], [1, 3, 2, 2]], 1e-6).unwrap();
        assert_eq!((d.faces, d.degenerate), (2, 1));
        assert!(d.text.contains("vertices 5 "), "{}", d.text);
        let far = describe(&v, &[[0, 1, 2, 2], [3, 4, 5, 2]], 1e-12).unwrap();
        assert!(far.text.contains("vertices 6 "), "{}", far.text);
    }

    #[test]
    fn refusals() {
        let v = [[0.0; 3], [1.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0]];
        assert_eq!(
            describe(&v, &[[0, 1, 2, 2]], 0.0),
            Err(DescribeError::NonFinite)
        );
        assert_eq!(
            describe(&v[..2], &[[0, 1, 2, 2]], 0.0),
            Err(DescribeError::BadIndex)
        );
        assert_eq!(
            describe(&v[..2], &[[0, 1, 1, 1]], 0.0),
            Err(DescribeError::Empty)
        );
    }
}
