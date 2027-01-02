//! Display sampling of the limit surface: a smooth-shaded triangle mesh whose
//! every vertex is the exact limit point of a refined cage vertex, with the
//! exact limit normal of its sector, and one polyline per cage edge through
//! limit points. DISPLAY ONLY: nothing here is geometry; the cage is.

use std::collections::BTreeMap;

use narwhal_detmath::DetMath;

use crate::cage::{Cage, EdgeTag, FaceId, VertexId};
use crate::limit::{limit_points, LimitError};
use crate::subdivide::subdivide;

type P3 = [f64; 3];

/// OURS: the deepest refinement drawn.
pub const MAX_LEVEL: u32 = 4;
/// OURS: refinement stops before the mesh would exceed this many quads (level 1,
/// one quad per face corner, is always drawn).
pub const MAX_QUADS: usize = 8192;
/// OURS: refine while a quad's corner normals, or consecutive segments of an
/// edge polyline, turn more than this.
pub const MAX_TURN_DEG: f64 = 7.5;

/// The limit curve of one cage edge as a polyline of limit points.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayEdge {
    /// `2^level + 1` points, from the edge's first cage vertex to its second.
    pub points: Vec<P3>,
    pub crease: bool,
}

/// The drawn form of a cage.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayMesh {
    pub level: u32,
    /// One entry per refined vertex and sector (a crease splits the normals).
    pub positions: Vec<P3>,
    pub normals: Vec<P3>,
    /// Two per refined quad, quads in cage face order (children in order).
    pub triangles: Vec<[u32; 3]>,
    /// In [`Cage::edge_ids`] order.
    pub edges: Vec<DisplayEdge>,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl DisplayMesh {
    /// Whether every quad and edge polyline turns at most [`MAX_TURN_DEG`].
    fn is_smooth_enough(&self) -> bool {
        let cos = MAX_TURN_DEG.to_radians().dcos();
        let quads = self.triangles.chunks_exact(2).all(|t| {
            let q = [t[0][0], t[0][1], t[0][2], t[1][2]];
            (0..4).all(|k| {
                let (a, b) = (q[k] as usize, q[(k + 1) % 4] as usize);
                dot(self.normals[a], self.normals[b]) >= cos
            })
        });
        quads
            && self.edges.iter().all(|e| {
                e.points.windows(3).all(|w| {
                    let (a, b) = (sub(w[1], w[0]), sub(w[2], w[1]));
                    dot(a, b) >= cos * (dot(a, a) * dot(b, b)).sqrt()
                })
            })
    }
}

/// The drawn form of `cage`, refined until it is smooth enough (adaptive, up to
/// [`MAX_LEVEL`] within [`MAX_QUADS`]).
pub fn display_mesh(cage: &Cage) -> Result<DisplayMesh, LimitError> {
    let mut level = 1;
    loop {
        let mesh = display_mesh_at(cage, level)?;
        // The next level has four times the quads (two triangles each).
        if level >= MAX_LEVEL || 2 * mesh.triangles.len() > MAX_QUADS || mesh.is_smooth_enough() {
            return Ok(mesh);
        }
        level += 1;
    }
}

fn ordinals(cage: &Cage) -> BTreeMap<VertexId, usize> {
    cage.vertex_ids().zip(0..).collect()
}

fn key(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

/// The drawn form of `cage` refined `level` times (at least once).
pub fn display_mesh_at(cage: &Cage, level: u32) -> Result<DisplayMesh, LimitError> {
    let level = level.max(1);
    // Each cage edge as a chain of vertex ordinals; subdivision keeps vertex
    // ordinals and puts the edge point of side k at corner 1 of child k.
    let start = ordinals(cage);
    let mut chains = Vec::with_capacity(cage.edge_count());
    let mut creases = Vec::with_capacity(cage.edge_count());
    for e in cage.edge_ids() {
        let [a, b] = cage.edge_vertices(e)?;
        chains.push(vec![start[&a], start[&b]]);
        creases.push(cage.edge_tag(e)? == EdgeTag::Crease);
    }
    let mut fine = cage.clone();
    for _ in 0..level {
        let next = subdivide(&fine)?;
        let (old, new) = (ordinals(&fine), ordinals(&next));
        let children: Vec<FaceId> = next.face_ids().collect();
        let mut children = children.into_iter();
        let mut middle = BTreeMap::new();
        for f in fine.face_ids() {
            let vs = fine.face_vertices(f)?;
            for k in 0..vs.len() {
                let child = next.face_vertices(children.next().expect("child"))?;
                let (a, b) = (old[&vs[k]], old[&vs[(k + 1) % vs.len()]]);
                middle.insert(key(a, b), new[&child[1]]);
            }
        }
        for chain in &mut chains {
            let mut out = vec![chain[0]];
            for w in chain.windows(2) {
                out.extend([middle[&key(w[0], w[1])], w[1]]);
            }
            *chain = out;
        }
        fine = next;
    }
    let limits = limit_points(&fine)?;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut corner: BTreeMap<(FaceId, VertexId), u32> = BTreeMap::new();
    for l in &limits {
        for s in &l.sectors {
            for &f in &s.faces {
                corner.insert((f, l.vertex), positions.len() as u32);
            }
            positions.push(l.point);
            normals.push(s.normal);
        }
    }
    let mut triangles = Vec::with_capacity(2 * fine.face_count());
    for f in fine.face_ids() {
        let vs = fine.face_vertices(f)?;
        let q: Vec<u32> = vs.iter().map(|&v| corner[&(f, v)]).collect();
        triangles.extend([[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
    }
    let edges = chains
        .into_iter()
        .zip(creases)
        .map(|(chain, crease)| DisplayEdge {
            points: chain.into_iter().map(|i| limits[i].point).collect(),
            crease,
        })
        .collect();
    Ok(DisplayMesh {
        level,
        positions,
        normals,
        triangles,
        edges,
    })
}
