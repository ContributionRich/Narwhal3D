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

// ---------------------------------------------------------------------------
// Recognition: what a modelled mesh was made of, rebuilt by rule rather than
// by copying facets. Coplanar facets merge into planar regions; a strip of
// regions whose normals stay square to an axis, whose corners lie on one
// circle about it and which is tangent to two planes along its rails is a
// cylindrical surface (a fillet strip or a round wall), reported with its
// axis and radius so the caller can rebuild it exactly. A strip of one
// facet (a chamfer) and closed tubes (no tangent rails) are not reported:
// those need the tangency/ring rules beyond this minimum.
// ---------------------------------------------------------------------------

fn rec_sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn rec_dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn rec_cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Newell's normal of a welded face's corners (not normalised).
fn rec_newell(points: &[P3], corners: &[u32]) -> P3 {
    let mut n = [0.0; 3];
    for i in 0..corners.len() {
        let a = points[corners[i] as usize];
        let b = points[corners[(i + 1) % corners.len()] as usize];
        let c = rec_cross(a, b);
        n = [n[0] + c[0], n[1] + c[1], n[2] + c[2]];
    }
    n
}

/// Welded faces as distinct-corner loops, with the validation `describe` does.
fn rec_faces(
    vertices: &[P3],
    faces: &[[u32; 4]],
    tolerance: f64,
) -> Result<(Vec<P3>, Vec<Vec<u32>>), DescribeError> {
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
    let mut kept = Vec::new();
    for f in faces {
        let mut c: Vec<u32> = f.iter().map(|i| slot[*i as usize]).collect();
        if f[2] == f[3] {
            c.pop();
        }
        let distinct = c.len() >= 3 && (0..c.len()).all(|i| (i + 1..c.len()).all(|j| c[i] != c[j]));
        if distinct {
            kept.push(c);
        }
    }
    if kept.is_empty() {
        return Err(DescribeError::Empty);
    }
    Ok((points, kept))
}

/// One maximal set of coplanar facets.
#[derive(Clone, Debug, PartialEq)]
pub struct CoplanarRegion {
    /// Indices of the mesh faces in this region.
    pub faces: Vec<usize>,
    /// Welded corner indices, sorted.
    pub corners: Vec<u32>,
    /// Area-weighted unit normal.
    pub normal: P3,
    /// A point of the region's plane (its first corner).
    pub point: P3,
}

struct RecMesh {
    points: Vec<P3>,
    normals: Vec<P3>,
    /// Face neighbours across a shared edge.
    adjacent: Vec<Vec<usize>>,
    regions: Vec<CoplanarRegion>,
    region_of: Vec<usize>,
}

fn rec_build(
    vertices: &[P3],
    faces: &[[u32; 4]],
    weld_tolerance: f64,
    angle_tolerance: f64,
    distance_tolerance: f64,
) -> Result<RecMesh, DescribeError> {
    if !angle_tolerance.is_finite()
        || angle_tolerance < 0.0
        || !distance_tolerance.is_finite()
        || distance_tolerance < 0.0
    {
        return Err(DescribeError::NonFinite);
    }
    let (points, kept) = rec_faces(vertices, faces, weld_tolerance)?;
    let nf = kept.len();
    let mut normals = Vec::with_capacity(nf);
    for c in &kept {
        let n = rec_newell(&points, c);
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        normals.push(if l > 0.0 {
            [n[0] / l, n[1] / l, n[2] / l]
        } else {
            [0.0; 3]
        });
    }
    let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (fi, c) in kept.iter().enumerate() {
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            let e = (a.min(b), a.max(b));
            edges.entry(e).or_default().push(fi);
        }
    }
    let mut adjacent = vec![Vec::new(); nf];
    for fs in edges.values() {
        for pair in [(fs.first(), fs.get(1)), (fs.get(1), fs.get(2))] {
            if let (Some(&a), Some(&b)) = pair {
                if a != b {
                    adjacent[a].push(b);
                    adjacent[b].push(a);
                }
            }
        }
    }
    // Union-find over coplanar neighbours.
    let mut parent: Vec<usize> = (0..nf).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            let q = p[i];
            p[i] = p[q];
            i = q;
        }
        i
    }
    let cos_tol = angle_tolerance.cos();
    let coplanar = |a: usize, b: usize, normals: &[P3], kept: &[Vec<u32>]| -> bool {
        let (na, nb) = (normals[a], normals[b]);
        if na == [0.0; 3] || nb == [0.0; 3] || rec_dot(na, nb) < cos_tol {
            return false;
        }
        let on_plane = |f: usize, n: P3, origin: P3| -> bool {
            kept[f].iter().all(|&ci| {
                rec_dot(rec_sub(points[ci as usize], origin), n).abs() <= distance_tolerance
            })
        };
        let pa = points[kept[a][0] as usize];
        let pb = points[kept[b][0] as usize];
        on_plane(b, na, pa) && on_plane(a, nb, pb)
    };
    for (a, neighbours) in adjacent.iter().enumerate() {
        for &b in neighbours {
            if b > a && coplanar(a, b, &normals, &kept) {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                if ra != rb {
                    parent[rb] = ra;
                }
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..nf {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut regions: Vec<CoplanarRegion> = Vec::new();
    let mut region_of = vec![0usize; nf];
    let mut keys: Vec<usize> = groups.keys().copied().collect();
    keys.sort_unstable();
    for key in keys {
        let fs = &groups[&key];
        let ri = regions.len();
        let mut nacc = [0.0; 3];
        let mut corners: Vec<u32> = Vec::new();
        for &fi in fs {
            region_of[fi] = ri;
            let n = normals[fi];
            nacc = [nacc[0] + n[0], nacc[1] + n[1], nacc[2] + n[2]];
            for &ci in &kept[fi] {
                if !corners.contains(&ci) {
                    corners.push(ci);
                }
            }
        }
        corners.sort_unstable();
        let l = (nacc[0] * nacc[0] + nacc[1] * nacc[1] + nacc[2] * nacc[2]).sqrt();
        let normal = if l > 0.0 {
            [nacc[0] / l, nacc[1] / l, nacc[2] / l]
        } else {
            normals[fs[0]]
        };
        let point = points[corners[0] as usize];
        regions.push(CoplanarRegion {
            faces: fs.clone(),
            corners,
            normal,
            point,
        });
    }
    Ok(RecMesh {
        points,
        normals,
        adjacent,
        regions,
        region_of,
    })
}

/// Merge coplanar facets of a welded mesh into regions: neighbours join when
/// their normals agree within `angle_tolerance` radians and every corner of
/// each lies within `distance_tolerance` of the other's plane.
pub fn coplanar_regions(
    vertices: &[P3],
    faces: &[[u32; 4]],
    weld_tolerance: f64,
    angle_tolerance: f64,
    distance_tolerance: f64,
) -> Result<Vec<CoplanarRegion>, DescribeError> {
    Ok(rec_build(
        vertices,
        faces,
        weld_tolerance,
        angle_tolerance,
        distance_tolerance,
    )?
    .regions)
}

/// A cylindrical surface found in the mesh: the regions and faces swept on
/// one circle about an axis, tangent to two planes along its rails.
#[derive(Clone, Debug, PartialEq)]
pub struct CylinderStrip {
    pub faces: Vec<usize>,
    pub regions: Vec<usize>,
    /// A point on the axis.
    pub axis_point: P3,
    /// The axis direction (unit, as given).
    pub axis_dir: P3,
    pub radius: f64,
}

/// Algebraic (Kasa) circle fit over projected points; `(centre, radius,
/// max_residual)`. `None` when the system is singular.
#[allow(clippy::needless_range_loop)]
fn rec_circle(pts: &[[f64; 2]]) -> Option<([f64; 2], f64, f64)> {
    // x² + y² = X x + Y y + Z with X = 2h, Y = 2k, Z = R² - h² - k².
    let mut ata = [[0.0; 3]; 3];
    let mut atb = [0.0; 3];
    for p in pts {
        let row = [p[0], p[1], 1.0];
        let rhs = p[0] * p[0] + p[1] * p[1];
        for i in 0..3 {
            atb[i] += row[i] * rhs;
            for j in 0..3 {
                ata[i][j] += row[i] * row[j];
            }
        }
    }
    let mut m = ata.to_vec();
    let mut x = atb.to_vec();
    for c in 0..3 {
        let piv = (c..3).max_by(|&i, &j| {
            m[i][c]
                .abs()
                .partial_cmp(&m[j][c].abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        if m[piv][c] == 0.0 || !m[piv][c].is_finite() {
            return None;
        }
        m.swap(c, piv);
        x.swap(c, piv);
        for r in (c + 1)..3 {
            let f = m[r][c] / m[c][c];
            for k in c..3 {
                m[r][k] -= f * m[c][k];
            }
            x[r] -= f * x[c];
        }
    }
    let mut sol = [0.0; 3];
    for i in (0..3).rev() {
        let mut s = x[i];
        for k in (i + 1)..3 {
            s -= m[i][k] * sol[k];
        }
        sol[i] = s / m[i][i];
    }
    let centre = [0.5 * sol[0], 0.5 * sol[1]];
    let r2 = sol[2] + centre[0] * centre[0] + centre[1] * centre[1];
    if !(r2.is_finite() && r2 > 0.0) {
        return None;
    }
    let radius = r2.sqrt();
    let resid = pts
        .iter()
        .map(|p| {
            let d = ((p[0] - centre[0]).powi(2) + (p[1] - centre[1]).powi(2)).sqrt();
            (d - radius).abs()
        })
        .fold(0.0f64, f64::max);
    Some((centre, radius, resid))
}

/// Find cylindrical strips about `axis_dir`: regions whose face normals are
/// square to the axis and whose corners lie on one circle about it (within
/// `circle_tolerance`), merged across shared edges when the circle agrees,
/// and kept only when the strip has at least two regions and is tangent to
/// at least two neighbouring planes along its rails (a plane containing the
/// axis direction at distance `radius` from the axis line). One-facet
/// chamfers and closed tubes are not reported.
pub fn cylindrical_strips(
    vertices: &[P3],
    faces: &[[u32; 4]],
    weld_tolerance: f64,
    angle_tolerance: f64,
    distance_tolerance: f64,
    axis_dir: P3,
    circle_tolerance: f64,
) -> Result<Vec<CylinderStrip>, DescribeError> {
    let la =
        (axis_dir[0] * axis_dir[0] + axis_dir[1] * axis_dir[1] + axis_dir[2] * axis_dir[2]).sqrt();
    if !(la.is_finite()
        && la > 0.0
        && axis_dir.iter().all(|x| x.is_finite())
        && circle_tolerance.is_finite()
        && circle_tolerance >= 0.0)
    {
        return Err(DescribeError::NonFinite);
    }
    let a = [axis_dir[0] / la, axis_dir[1] / la, axis_dir[2] / la];
    // Orthonormal basis of the plane square to the axis.
    let helper = if a[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let e1u = rec_cross(a, helper);
    let l1 = (e1u[0] * e1u[0] + e1u[1] * e1u[1] + e1u[2] * e1u[2]).sqrt();
    let e1 = [e1u[0] / l1, e1u[1] / l1, e1u[2] / l1];
    let e2 = rec_cross(a, e1);
    let mesh = rec_build(
        vertices,
        faces,
        weld_tolerance,
        angle_tolerance,
        distance_tolerance,
    )?;
    let sin_tol = angle_tolerance.sin();
    // A region can belong to a round strip when all its face normals are
    // square to the axis. (Its own corners need not fit a circle: one
    // prismatic facet has only two distinct projected corners. The circle
    // is fitted over pairs and rechecked over the whole strip.)
    let square: Vec<bool> = mesh
        .regions
        .iter()
        .map(|region| {
            region
                .faces
                .iter()
                .all(|&fi| rec_dot(mesh.normals[fi], a).abs() <= sin_tol.max(1e-12))
        })
        .collect();
    let projected = |mesh: &RecMesh, regs: &[usize]| -> Vec<[f64; 2]> {
        let mut pts: Vec<[f64; 2]> = Vec::new();
        for &ra in regs {
            for &ci in &mesh.regions[ra].corners {
                let p = mesh.points[ci as usize];
                let q = [rec_dot(p, e1), rec_dot(p, e2)];
                if !pts.contains(&q) {
                    pts.push(q);
                }
            }
        }
        pts
    };
    // Region adjacency across shared edges.
    let nr = mesh.regions.len();
    let mut radj: Vec<Vec<usize>> = vec![Vec::new(); nr];
    for (fi, ns) in mesh.adjacent.iter().enumerate() {
        for &gj in ns {
            let (ra, rb) = (mesh.region_of[fi], mesh.region_of[gj]);
            if ra != rb && !radj[ra].contains(&rb) {
                radj[ra].push(rb);
            }
        }
    }
    // Candidate strips: seed from an adjacent square pair (three projected
    // corners fix a circle), then grow over neighbouring square regions
    // whose every projected corner lies on that circle. (Merging whenever
    // a pair merely fits would chain everything: three points always fit.)
    let mut candidates: Vec<Vec<usize>> = Vec::new();
    for ra in 0..nr {
        if !square[ra] {
            continue;
        }
        for &rb in &radj[ra] {
            if rb <= ra || !square[rb] {
                continue;
            }
            let seed_pts = projected(&mesh, &[ra, rb]);
            if seed_pts.len() < 3 {
                continue;
            }
            let Some((centre, radius, resid)) = rec_circle(&seed_pts) else {
                continue;
            };
            if resid > circle_tolerance {
                continue;
            }
            let on_circle = |reg: usize| -> bool {
                projected(&mesh, &[reg]).iter().all(|q| {
                    let d = ((q[0] - centre[0]).powi(2) + (q[1] - centre[1]).powi(2)).sqrt();
                    (d - radius).abs() <= circle_tolerance
                })
            };
            let mut group = vec![ra, rb];
            let mut frontier: Vec<usize> = radj[ra]
                .iter()
                .chain(&radj[rb])
                .copied()
                .filter(|&r| square[r] && !group.contains(&r))
                .collect();
            while let Some(r) = frontier.pop() {
                if group.contains(&r) || !on_circle(r) {
                    continue;
                }
                group.push(r);
                for &nb in &radj[r] {
                    if square[nb] && !group.contains(&nb) && !frontier.contains(&nb) {
                        frontier.push(nb);
                    }
                }
            }
            group.sort_unstable();
            if !candidates.contains(&group) {
                candidates.push(group);
            }
        }
    }
    candidates.sort();
    let mut out = Vec::new();
    for regs in &candidates {
        if regs.len() < 2 {
            continue;
        }
        // The whole strip's corners on one circle (pairwise fits can chain).
        struct Circ {
            centre2: [f64; 2],
            radius: f64,
        }
        let pts = projected(&mesh, regs);
        let Some((centre2, radius, resid)) = rec_circle(&pts) else {
            continue;
        };
        if resid > circle_tolerance {
            continue;
        }
        let c0 = Circ { centre2, radius };
        // Tangent rail planes: neighbouring regions whose plane contains
        // the axis direction and sits at distance `radius` from the axis.
        let mut rails = 0usize;
        for &ra in regs {
            for &rb in &radj[ra] {
                if regs.contains(&rb) {
                    continue;
                }
                let nb = mesh.regions[rb].normal;
                if rec_dot(nb, a).abs() > sin_tol.max(1e-12) {
                    continue;
                }
                // The plane contains the axis direction; its distance from
                // the axis line is the normal component of any point offset.
                let c3 = [
                    c0.centre2[0] * e1[0] + c0.centre2[1] * e2[0],
                    c0.centre2[0] * e1[1] + c0.centre2[1] * e2[1],
                    c0.centre2[0] * e1[2] + c0.centre2[1] * e2[2],
                ];
                let dist = rec_dot(rec_sub(mesh.regions[rb].point, c3), nb).abs();
                if (dist - c0.radius).abs() <= circle_tolerance {
                    rails += 1;
                }
            }
        }
        if rails < 2 {
            continue;
        }
        let first_corner = mesh.points[mesh.regions[regs[0]].corners[0] as usize];
        let along = rec_dot(first_corner, a);
        let axis_point = [
            c0.centre2[0] * e1[0] + c0.centre2[1] * e2[0] + along * a[0],
            c0.centre2[0] * e1[1] + c0.centre2[1] * e2[1] + along * a[1],
            c0.centre2[0] * e1[2] + c0.centre2[1] * e2[2] + along * a[2],
        ];
        let mut strip_faces: Vec<usize> = Vec::new();
        for &ra in regs {
            strip_faces.extend(mesh.regions[ra].faces.iter().copied());
        }
        strip_faces.sort_unstable();
        out.push(CylinderStrip {
            faces: strip_faces,
            regions: regs.clone(),
            axis_point,
            axis_dir: a,
            radius: c0.radius,
        });
    }
    Ok(out)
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

    /// A prism along z over a CCW cross-section, with fan caps.
    fn prism(cross: &[[f64; 2]]) -> (Vec<P3>, Vec<[u32; 4]>) {
        let m = cross.len();
        let mut verts: Vec<P3> = cross.iter().map(|p| [p[0], p[1], 0.0]).collect();
        verts.extend(cross.iter().map(|p| [p[0], p[1], 3.0]));
        let c: P3 = [
            cross.iter().map(|p| p[0]).sum::<f64>() / m as f64,
            cross.iter().map(|p| p[1]).sum::<f64>() / m as f64,
            0.0,
        ];
        verts.push(c);
        verts.push([c[0], c[1], 3.0]);
        let (cb, ct) = ((2 * m) as u32, (2 * m + 1) as u32);
        let mut faces = Vec::new();
        for i in 0..m {
            let j = (i + 1) % m;
            faces.push([i as u32, j as u32, (m + j) as u32, (m + i) as u32]);
            faces.push([cb, j as u32, i as u32, i as u32]);
            faces.push([ct, (m + i) as u32, (m + j) as u32, (m + j) as u32]);
        }
        (verts, faces)
    }

    #[test]
    fn prism_caps_merge_and_the_round_top_is_one_strip() {
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let cross = [
            [-2.0, -1.0],
            [2.0, -1.0],
            [2.0, 0.0],
            [2.0 * s2, 2.0 * s2],
            [0.0, 2.0],
            [-2.0 * s2, 2.0 * s2],
            [-2.0, 0.0],
        ];
        let (verts, faces) = prism(&cross);
        let regions = coplanar_regions(&verts, &faces, 1e-9, 0.01, 1e-6).unwrap();
        assert_eq!(regions.len(), 9, "7 side facets + 2 merged caps");
        assert!(regions.iter().any(|r| r.faces.len() == 7), "a cap merged");
        let strips =
            cylindrical_strips(&verts, &faces, 1e-9, 0.01, 1e-6, [0., 0., 1.], 1e-6).unwrap();
        assert_eq!(strips.len(), 1, "{strips:?}");
        let strip = &strips[0];
        assert_eq!(strip.faces.len(), 4, "the four arc facets");
        assert!((strip.radius - 2.0).abs() < 1e-6, "radius {}", strip.radius);
        assert!(
            strip.axis_point[0].abs() < 1e-6 && strip.axis_point[1].abs() < 1e-6,
            "axis through the origin: {:?}",
            strip.axis_point
        );
        assert_eq!(strip.axis_dir, [0.0, 0.0, 1.0]);
    }

    #[test]
    fn chamfers_and_boxes_report_no_strip() {
        let chamfered = [
            [-1.0, -1.0],
            [1.0, -1.0],
            [1.0, 0.2],
            [0.2, 1.0],
            [-1.0, 1.0],
        ];
        let (verts, faces) = prism(&chamfered);
        let strips =
            cylindrical_strips(&verts, &faces, 1e-9, 0.01, 1e-6, [0., 0., 1.], 1e-6).unwrap();
        assert!(
            strips.is_empty(),
            "one chamfer facet is not a round: {strips:?}"
        );
        let square = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        let (verts, faces) = prism(&square);
        let strips =
            cylindrical_strips(&verts, &faces, 1e-9, 0.01, 1e-6, [0., 0., 1.], 1e-6).unwrap();
        assert!(strips.is_empty(), "a box has no round: {strips:?}");
    }

    #[test]
    fn recognition_refuses_bad_input() {
        let (verts, faces) = prism(&[[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]);
        assert_eq!(
            cylindrical_strips(&verts, &faces, 1e-9, 0.01, 1e-6, [0., 0., 0.], 1e-6),
            Err(DescribeError::NonFinite)
        );
        assert_eq!(
            coplanar_regions(&verts[..2], &faces, 1e-9, 0.01, 1e-6),
            Err(DescribeError::BadIndex)
        );
    }
}
