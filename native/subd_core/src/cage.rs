//! Cage topology. A half-edge is (face, side): `next`/`prev` step the face's
//! side number and the twin is the other use of the same edge, so there is no
//! separate half-edge table that could disagree with the faces.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::slots::Slots;

macro_rules! component_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name {
            pub index: u32,
            pub generation: u32,
        }
    };
}
component_id!(VertexId);
component_id!(EdgeId);
component_id!(FaceId);

/// Side `side` of `face`, running from its vertex `side` to vertex `side + 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HalfEdge {
    pub face: FaceId,
    pub side: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexTag {
    Smooth,
    Crease,
    Corner,
    Dart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeTag {
    Smooth,
    Crease,
}

/// A refusal. Vertex numbers are slot indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CageError {
    StaleId,
    NonFinitePoint,
    FaceTooSmall,
    RepeatedFaceVertex { vertex: u32 },
    VertexOutOfRange { index: usize },
    NonManifoldEdge { a: u32, b: u32 },
    InconsistentOrientation { a: u32, b: u32 },
    NonManifoldVertex { vertex: u32 },
    IsolatedVertex { vertex: u32 },
    BoundaryEdgeIsAlwaysCrease,
}

impl fmt::Display for CageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::StaleId => write!(f, "stale SubD component id"),
            Self::NonFinitePoint => write!(f, "SubD vertex coordinates must be finite"),
            Self::FaceTooSmall => write!(f, "SubD face needs at least 3 vertices"),
            Self::RepeatedFaceVertex { vertex } => {
                write!(f, "SubD face uses vertex {vertex} twice")
            }
            Self::VertexOutOfRange { index } => {
                write!(f, "SubD face names missing vertex {index}")
            }
            Self::NonManifoldEdge { a, b } => write!(
                f,
                "non-manifold edge between vertices {a} and {b}: it already has two faces"
            ),
            Self::InconsistentOrientation { a, b } => write!(
                f,
                "inconsistent face orientation across the edge between vertices {a} and {b}"
            ),
            Self::NonManifoldVertex { vertex } => {
                write!(
                    f,
                    "non-manifold vertex {vertex}: its faces form separate fans"
                )
            }
            Self::IsolatedVertex { vertex } => {
                write!(f, "isolated vertex {vertex}: it belongs to no face")
            }
            Self::BoundaryEdgeIsAlwaysCrease => {
                write!(f, "a SubD boundary edge is always a crease")
            }
        }
    }
}

impl std::error::Error for CageError {}

#[derive(Clone, Debug)]
pub(crate) struct Vertex {
    pub(crate) point: [f64; 3],
    pub(crate) corner: bool,
    pub(crate) edges: Vec<u32>,
}

#[derive(Clone, Debug)]
pub(crate) struct Edge {
    pub(crate) ends: [u32; 2],
    /// User crease mark; only ever set on an edge with two faces.
    pub(crate) crease: bool,
    /// (face slot, side), at most two.
    pub(crate) uses: Vec<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Face {
    pub(crate) vertices: Vec<u32>,
    pub(crate) edges: Vec<u32>,
}

fn pair(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// The control cage. Building face by face may pass through states that
/// [`Cage::validate`] refuses (two fans at a vertex, an unused vertex).
#[derive(Clone, Debug, Default)]
pub struct Cage {
    pub(crate) vertices: Slots<Vertex>,
    pub(crate) edges: Slots<Edge>,
    pub(crate) faces: Slots<Face>,
    pub(crate) by_pair: BTreeMap<(u32, u32), u32>,
}

impl Cage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds and validates a cage from an indexed polygon list.
    pub fn from_faces<F: AsRef<[usize]>>(
        points: &[[f64; 3]],
        faces: &[F],
    ) -> Result<Self, CageError> {
        let mut cage = Self::new();
        let ids = points
            .iter()
            .map(|&p| cage.add_vertex(p))
            .collect::<Result<Vec<_>, _>>()?;
        for face in faces {
            let loop_ids = face
                .as_ref()
                .iter()
                .map(|&i| {
                    ids.get(i)
                        .copied()
                        .ok_or(CageError::VertexOutOfRange { index: i })
                })
                .collect::<Result<Vec<_>, _>>()?;
            cage.add_face(&loop_ids)?;
        }
        cage.validate()?;
        Ok(cage)
    }

    pub fn add_vertex(&mut self, point: [f64; 3]) -> Result<VertexId, CageError> {
        check_point(point)?;
        let (index, generation) = self.vertices.insert(Vertex {
            point,
            corner: false,
            edges: Vec::new(),
        });
        Ok(VertexId { index, generation })
    }

    /// Adds a face wound through `loop_ids`. A refused face changes nothing.
    pub fn add_face(&mut self, loop_ids: &[VertexId]) -> Result<FaceId, CageError> {
        for &v in loop_ids {
            self.vertex(v)?;
        }
        let vertices: Vec<u32> = loop_ids.iter().map(|v| v.index).collect();
        self.check_loop(&vertices)?;
        let n = vertices.len();
        let mut edges = Vec::with_capacity(n);
        for side in 0..n {
            let (a, b) = (vertices[side], vertices[(side + 1) % n]);
            let edge = match self.by_pair.get(&pair(a, b)) {
                Some(&edge) => edge,
                None => self.insert_edge([a, b]),
            };
            edges.push(edge);
        }
        let (index, generation) = self.faces.insert(Face { vertices, edges });
        self.link_face(index);
        Ok(FaceId { index, generation })
    }

    /// The face checks shared by [`Cage::add_face`] and record decoding.
    pub(crate) fn check_loop(&self, vertices: &[u32]) -> Result<(), CageError> {
        let n = vertices.len();
        if n < 3 {
            return Err(CageError::FaceTooSmall);
        }
        let mut seen = BTreeSet::new();
        if let Some(&vertex) = vertices.iter().find(|&&v| !seen.insert(v)) {
            return Err(CageError::RepeatedFaceVertex { vertex });
        }
        for side in 0..n {
            let (a, b) = (vertices[side], vertices[(side + 1) % n]);
            let Some(edge) = self.by_pair.get(&pair(a, b)).map(|&e| self.edge_at(e)) else {
                continue;
            };
            if edge.uses.len() >= 2 {
                return Err(CageError::NonManifoldEdge { a, b });
            }
            // The neighbour must run the shared edge the other way, b to a.
            if let Some(&(face, other)) = edge.uses.first() {
                if self.face_at(face).vertices[other as usize] == a {
                    return Err(CageError::InconsistentOrientation { a, b });
                }
            }
        }
        Ok(())
    }

    fn insert_edge(&mut self, ends: [u32; 2]) -> u32 {
        let (index, _) = self.edges.insert(Edge {
            ends,
            crease: false,
            uses: Vec::new(),
        });
        self.attach_edge(index);
        index
    }

    /// Registers a stored edge with its pair lookup and its two vertices.
    pub(crate) fn attach_edge(&mut self, edge: u32) {
        let [a, b] = self.edge_at(edge).ends;
        self.by_pair.insert(pair(a, b), edge);
        for v in [a, b] {
            if let Some(vertex) = self.vertices.get_mut(v) {
                vertex.edges.push(edge);
            }
        }
    }

    /// Records a stored face's half-edges on its edges.
    pub(crate) fn link_face(&mut self, face: u32) {
        let edges = self.face_at(face).edges.clone();
        for (side, edge) in edges.into_iter().enumerate() {
            if let Some(edge) = self.edges.get_mut(edge) {
                edge.uses.push((face, side as u32));
            }
        }
    }

    /// Removes a set of faces, with the edges and vertices left unused, as one
    /// step. Refused, changing nothing, if the result would be non-manifold.
    pub fn remove_faces(&mut self, faces: &[FaceId]) -> Result<(), CageError> {
        for &f in faces {
            self.face(f)?;
        }
        let mut next = self.clone();
        let mut touched = BTreeSet::new();
        for &f in faces {
            let Some(face) = next.faces.get(f.index).cloned() else {
                continue; // listed twice
            };
            next.faces.remove(f.index);
            touched.extend(face.vertices);
            for edge_index in face.edges {
                let Some(edge) = next.edges.get_mut(edge_index) else {
                    continue;
                };
                edge.uses.retain(|&(used, _)| used != f.index);
                // A boundary edge is a crease by topology and stores no mark.
                edge.crease = false;
                if edge.uses.is_empty() {
                    let [a, b] = edge.ends;
                    next.edges.remove(edge_index);
                    next.by_pair.remove(&pair(a, b));
                    for v in [a, b] {
                        if let Some(vertex) = next.vertices.get_mut(v) {
                            vertex.edges.retain(|&e| e != edge_index);
                        }
                    }
                }
            }
        }
        for v in touched {
            if next.vertex_at(v).edges.is_empty() {
                next.vertices.remove(v);
            } else {
                next.check_fan(v)?;
            }
        }
        *self = next;
        Ok(())
    }

    /// Checks that every vertex belongs to one connected fan of faces.
    /// (Edge manifoldness and orientation hold by construction.)
    pub fn validate(&self) -> Result<(), CageError> {
        for (v, _, vertex) in self.vertices.iter() {
            if vertex.edges.is_empty() {
                return Err(CageError::IsolatedVertex { vertex: v });
            }
            self.check_fan(v)?;
        }
        Ok(())
    }

    fn check_fan(&self, v: u32) -> Result<(), CageError> {
        let edges = &self.vertex_at(v).edges;
        let faces_of = |e: u32| self.edge_at(e).uses.iter().map(|&(f, _)| f);
        let all: BTreeSet<u32> = edges.iter().flat_map(|&e| faces_of(e)).collect();
        let mut reached = BTreeSet::new();
        let mut stack: Vec<u32> = all.first().copied().into_iter().collect();
        while let Some(face) = stack.pop() {
            if !reached.insert(face) {
                continue;
            }
            for &e in &self.face_at(face).edges {
                if edges.contains(&e) {
                    stack.extend(faces_of(e));
                }
            }
        }
        if reached.len() == all.len() {
            Ok(())
        } else {
            Err(CageError::NonManifoldVertex { vertex: v })
        }
    }

    pub fn set_point(&mut self, v: VertexId, point: [f64; 3]) -> Result<(), CageError> {
        check_point(point)?;
        self.vertex(v)?;
        if let Some(vertex) = self.vertices.get_mut(v.index) {
            vertex.point = point;
        }
        Ok(())
    }

    /// Pins a vertex (its limit point is the cage point) or releases it.
    pub fn set_corner(&mut self, v: VertexId, corner: bool) -> Result<(), CageError> {
        self.vertex(v)?;
        if let Some(vertex) = self.vertices.get_mut(v.index) {
            vertex.corner = corner;
        }
        Ok(())
    }

    pub fn set_edge_crease(&mut self, e: EdgeId, crease: bool) -> Result<(), CageError> {
        if self.edge(e)?.uses.len() < 2 {
            return if crease {
                Ok(())
            } else {
                Err(CageError::BoundaryEdgeIsAlwaysCrease)
            };
        }
        if let Some(edge) = self.edges.get_mut(e.index) {
            edge.crease = crease;
        }
        Ok(())
    }

    fn vertex_at(&self, index: u32) -> &Vertex {
        self.vertices.get(index).expect("live SubD vertex")
    }

    pub(crate) fn edge_at(&self, index: u32) -> &Edge {
        self.edges.get(index).expect("live SubD edge")
    }

    pub(crate) fn face_at(&self, index: u32) -> &Face {
        self.faces.get(index).expect("live SubD face")
    }

    fn vertex(&self, id: VertexId) -> Result<&Vertex, CageError> {
        (self.vertices.generation(id.index) == Some(id.generation))
            .then(|| self.vertices.get(id.index))
            .flatten()
            .ok_or(CageError::StaleId)
    }

    fn edge(&self, id: EdgeId) -> Result<&Edge, CageError> {
        (self.edges.generation(id.index) == Some(id.generation))
            .then(|| self.edges.get(id.index))
            .flatten()
            .ok_or(CageError::StaleId)
    }

    fn face(&self, id: FaceId) -> Result<&Face, CageError> {
        (self.faces.generation(id.index) == Some(id.generation))
            .then(|| self.faces.get(id.index))
            .flatten()
            .ok_or(CageError::StaleId)
    }

    fn vertex_id(&self, index: u32) -> VertexId {
        VertexId {
            index,
            generation: self.vertices.generation(index).expect("vertex slot"),
        }
    }

    fn edge_id(&self, index: u32) -> EdgeId {
        EdgeId {
            index,
            generation: self.edges.generation(index).expect("edge slot"),
        }
    }

    fn face_id(&self, index: u32) -> FaceId {
        FaceId {
            index,
            generation: self.faces.generation(index).expect("face slot"),
        }
    }

    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn vertex_ids(&self) -> impl Iterator<Item = VertexId> + '_ {
        self.vertices
            .iter()
            .map(|(index, generation, _)| VertexId { index, generation })
    }

    pub fn edge_ids(&self) -> impl Iterator<Item = EdgeId> + '_ {
        self.edges
            .iter()
            .map(|(index, generation, _)| EdgeId { index, generation })
    }

    pub fn face_ids(&self) -> impl Iterator<Item = FaceId> + '_ {
        self.faces
            .iter()
            .map(|(index, generation, _)| FaceId { index, generation })
    }

    pub fn point(&self, v: VertexId) -> Result<[f64; 3], CageError> {
        Ok(self.vertex(v)?.point)
    }

    /// Whether the vertex was explicitly pinned with [`Cage::set_corner`].
    pub fn is_pinned(&self, v: VertexId) -> Result<bool, CageError> {
        Ok(self.vertex(v)?.corner)
    }

    /// The tag the subdivision rules use. A pinned vertex, or one on three or
    /// more creases, is a corner; two creases make a crease vertex, one a dart.
    /// An unpinned open-boundary vertex is therefore a crease, not a corner.
    pub fn vertex_tag(&self, v: VertexId) -> Result<VertexTag, CageError> {
        let vertex = self.vertex(v)?;
        if vertex.corner || vertex.edges.len() < 2 {
            return Ok(VertexTag::Corner);
        }
        let creases = vertex
            .edges
            .iter()
            .filter(|&&e| self.tag_of(self.edge_at(e)) == EdgeTag::Crease)
            .count();
        Ok(match creases {
            0 => VertexTag::Smooth,
            1 => VertexTag::Dart,
            2 => VertexTag::Crease,
            _ => VertexTag::Corner,
        })
    }

    fn tag_of(&self, edge: &Edge) -> EdgeTag {
        if edge.crease || edge.uses.len() != 2 {
            EdgeTag::Crease
        } else {
            EdgeTag::Smooth
        }
    }

    pub fn edge_tag(&self, e: EdgeId) -> Result<EdgeTag, CageError> {
        Ok(self.tag_of(self.edge(e)?))
    }

    /// openNURBS `SmoothX`: a smooth edge whose two ends are both non-smooth,
    /// which the first subdivision step must treat specially.
    pub fn is_smooth_x(&self, e: EdgeId) -> Result<bool, CageError> {
        if self.edge_tag(e)? != EdgeTag::Smooth {
            return Ok(false);
        }
        for v in self.edge_vertices(e)? {
            if self.vertex_tag(v)? == VertexTag::Smooth {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn is_boundary(&self, e: EdgeId) -> Result<bool, CageError> {
        Ok(self.edge(e)?.uses.len() == 1)
    }

    pub fn edge_vertices(&self, e: EdgeId) -> Result<[VertexId; 2], CageError> {
        let [a, b] = self.edge(e)?.ends;
        Ok([self.vertex_id(a), self.vertex_id(b)])
    }

    pub fn edge_between(&self, a: VertexId, b: VertexId) -> Option<EdgeId> {
        self.vertex(a).ok()?;
        self.vertex(b).ok()?;
        self.by_pair
            .get(&pair(a.index, b.index))
            .map(|&e| self.edge_id(e))
    }

    pub fn edge_halfedges(&self, e: EdgeId) -> Result<Vec<HalfEdge>, CageError> {
        Ok(self
            .edge(e)?
            .uses
            .iter()
            .map(|&(face, side)| HalfEdge {
                face: self.face_id(face),
                side,
            })
            .collect())
    }

    /// Incident edges, in no particular order.
    pub fn vertex_edges(&self, v: VertexId) -> Result<Vec<EdgeId>, CageError> {
        Ok(self
            .vertex(v)?
            .edges
            .iter()
            .map(|&e| self.edge_id(e))
            .collect())
    }

    pub fn face_vertices(&self, f: FaceId) -> Result<Vec<VertexId>, CageError> {
        Ok(self
            .face(f)?
            .vertices
            .iter()
            .map(|&v| self.vertex_id(v))
            .collect())
    }

    /// Edge `i` joins face vertex `i` to vertex `i + 1`.
    pub fn face_edges(&self, f: FaceId) -> Result<Vec<EdgeId>, CageError> {
        Ok(self
            .face(f)?
            .edges
            .iter()
            .map(|&e| self.edge_id(e))
            .collect())
    }

    fn side_of(&self, h: HalfEdge) -> Result<(&Face, usize), CageError> {
        let face = self.face(h.face)?;
        let side = h.side as usize;
        (side < face.vertices.len())
            .then_some((face, side))
            .ok_or(CageError::StaleId)
    }

    pub fn origin(&self, h: HalfEdge) -> Result<VertexId, CageError> {
        let (face, side) = self.side_of(h)?;
        Ok(self.vertex_id(face.vertices[side]))
    }

    pub fn halfedge_edge(&self, h: HalfEdge) -> Result<EdgeId, CageError> {
        let (face, side) = self.side_of(h)?;
        Ok(self.edge_id(face.edges[side]))
    }

    pub fn next(&self, h: HalfEdge) -> Result<HalfEdge, CageError> {
        let (face, side) = self.side_of(h)?;
        Ok(HalfEdge {
            face: h.face,
            side: ((side + 1) % face.vertices.len()) as u32,
        })
    }

    pub fn prev(&self, h: HalfEdge) -> Result<HalfEdge, CageError> {
        let (face, side) = self.side_of(h)?;
        let n = face.vertices.len();
        Ok(HalfEdge {
            face: h.face,
            side: ((side + n - 1) % n) as u32,
        })
    }

    /// The same edge seen from the neighbouring face; `None` on a boundary.
    pub fn twin(&self, h: HalfEdge) -> Result<Option<HalfEdge>, CageError> {
        let edge = self.halfedge_edge(h)?;
        Ok(self
            .edge_halfedges(edge)?
            .into_iter()
            .find(|other| *other != h))
    }
}

fn check_point(point: [f64; 3]) -> Result<(), CageError> {
    if point.iter().all(|c| c.is_finite()) {
        Ok(())
    } else {
        Err(CageError::NonFinitePoint)
    }
}
