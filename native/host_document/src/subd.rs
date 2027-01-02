// SPDX-License-Identifier: GPL-3.0-or-later
//! SubD S3: the openNURBS shim of `narwhal_subd_core`. A Rust [`Cage`] crosses to and from
//! an `ON_SubD` archive (the .3dm format), and openNURBS answers as the parity oracle:
//! limit points and normals per subdivision level, its own geometry hash and its own
//! reference SubD box. MEASURED: the public openNURBS has no SubD -> brep (`ON_SubD::BrepForm`
//! returns null; `GetSurfaceBrep` is not in it), so ToNURBS has no openNURBS oracle. The cage is the geometry; nothing here
//! approximates it.
//!
//! What the cage record v1 cannot hold is refused by name, never dropped: semi-sharp
//! creases (`ON_SubDEdgeSharpness`), a SubD whose active level is not its control net, wire
//! edges, and a vertex tag the cage's tag rule does not reproduce.

use std::collections::HashMap;

use narwhal_subd_core::{Cage, EdgeId, EdgeTag, FaceId, VertexId, VertexTag};

use crate::{ffi, Document, Error, Id, Result};

/// A cage in the shim's flat form (vertex indices, tag codes).
pub(crate) struct CageArrays {
    pub(crate) points: Vec<[f64; 3]>,
    pub(crate) vertex_tags: Vec<u8>,
    pub(crate) edge_vertices: Vec<[u32; 2]>,
    pub(crate) edge_creases: Vec<u8>,
    pub(crate) face_sizes: Vec<u32>,
    pub(crate) face_corners: Vec<u32>,
}

/// A cage read from an `ON_SubD`, with the openNURBS component id of each cage component.
#[derive(Debug)]
pub struct OnSubdCage {
    pub cage: Cage,
    pub vertex_ids: Vec<(VertexId, u32)>,
    /// Each edge with its openNURBS id and its openNURBS direction (start, end).
    pub edge_ids: Vec<(EdgeId, u32, [VertexId; 2])>,
    pub face_ids: Vec<(FaceId, u32)>,
}

/// One openNURBS vertex at a subdivision level with its limit point and limit normal in the
/// sector of `sector_face` (the vertex's first face).
#[derive(Clone, Debug, PartialEq)]
pub struct LimitVertex {
    pub id: u32,
    pub tag: VertexTag,
    pub control: [f64; 3],
    pub limit: [f64; 3],
    pub sector_face: u32,
    pub normal: [f64; 3],
}

const VERTEX_TAGS: [VertexTag; 4] = [
    VertexTag::Smooth,
    VertexTag::Crease,
    VertexTag::Corner,
    VertexTag::Dart,
];

fn vertex_code(tag: VertexTag) -> u8 {
    match tag {
        VertexTag::Smooth => 0,
        VertexTag::Crease => 1,
        VertexTag::Corner => 2,
        VertexTag::Dart => 3,
    }
}

fn cage_error(e: narwhal_subd_core::CageError) -> Error {
    Error::new(format!("the SubD is not a valid cage: {e}"))
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let s = self
            .b
            .get(self.at..self.at + n)
            .ok_or_else(|| Error::new("truncated SubD shim reply"))?;
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        let mut a = [0; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(a))
    }
    fn f64(&mut self) -> Result<f64> {
        let mut a = [0; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(f64::from_le_bytes(a))
    }
    fn point(&mut self) -> Result<[f64; 3]> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
    fn tag(&mut self) -> Result<VertexTag> {
        VERTEX_TAGS
            .get(usize::from(self.u8()?))
            .copied()
            .ok_or_else(|| Error::new("unknown SubD vertex tag"))
    }
    fn done(&self) -> Result<()> {
        if self.at == self.b.len() {
            Ok(())
        } else {
            Err(Error::new("trailing bytes in SubD shim reply"))
        }
    }
}

/// The cage of an `ON_SubD` archive's control net. Every openNURBS vertex tag must be the
/// one the cage derives (a Corner is kept as a pinned vertex); edges no face uses are
/// refused.
pub fn cage_from_archive(bytes: &[u8]) -> Result<OnSubdCage> {
    let reply = ffi::subd_cage(bytes)?;
    let mut r = Reader { b: &reply, at: 0 };
    let nv = r.u32()? as usize;
    let mut on_vertices = Vec::with_capacity(nv);
    let mut index = HashMap::with_capacity(nv);
    for i in 0..nv {
        let id = r.u32()?;
        let tag = r.tag()?;
        let p = r.point()?;
        if index.insert(id, i).is_some() {
            return Err(Error::new("the SubD repeats a vertex id"));
        }
        on_vertices.push((id, tag, p));
    }
    let ne = r.u32()? as usize;
    let mut on_edges = Vec::with_capacity(ne);
    for _ in 0..ne {
        let id = r.u32()?;
        let a = r.u32()?;
        let b = r.u32()?;
        let crease = r.u8()? == 1;
        on_edges.push((id, a, b, crease));
    }
    let nf = r.u32()? as usize;
    let mut faces = Vec::with_capacity(nf);
    let mut on_face_ids = Vec::with_capacity(nf);
    for _ in 0..nf {
        on_face_ids.push(r.u32()?);
        let c = r.u32()? as usize;
        let mut corners = Vec::with_capacity(c.min(1024));
        for _ in 0..c {
            let v = r.u32()?;
            corners.push(
                *index
                    .get(&v)
                    .ok_or_else(|| Error::new("a SubD face names a missing vertex"))?,
            );
        }
        faces.push(corners);
    }
    r.done()?;
    let points: Vec<[f64; 3]> = on_vertices.iter().map(|v| v.2).collect();
    let mut cage = Cage::from_faces(&points, &faces).map_err(cage_error)?;
    let vids: Vec<VertexId> = cage.vertex_ids().collect();
    let fids: Vec<FaceId> = cage.face_ids().collect();
    if vids.len() != nv || fids.len() != nf {
        return Err(Error::new("the cage lost SubD components"));
    }
    if cage.edge_count() != ne {
        return Err(Error::new(
            "the SubD has edges no face uses, which a cage cannot hold",
        ));
    }
    let mut edge_ids = Vec::with_capacity(ne);
    for &(id, a, b, crease) in &on_edges {
        let (Some(&a), Some(&b)) = (index.get(&a), index.get(&b)) else {
            return Err(Error::new("a SubD edge names a missing vertex"));
        };
        let e = cage
            .edge_between(vids[a], vids[b])
            .ok_or_else(|| Error::new("a SubD edge is not a cage edge"))?;
        if cage.is_boundary(e).map_err(cage_error)? {
            if !crease {
                return Err(Error::new("a SubD boundary edge is not a crease"));
            }
        } else {
            cage.set_edge_crease(e, crease).map_err(cage_error)?;
        }
        edge_ids.push((e, id, [vids[a], vids[b]]));
    }
    for (i, &(id, tag, _)) in on_vertices.iter().enumerate() {
        let v = vids[i];
        if tag == VertexTag::Corner && cage.vertex_tag(v).map_err(cage_error)? != tag {
            cage.set_corner(v, true).map_err(cage_error)?;
        }
        let derived = cage.vertex_tag(v).map_err(cage_error)?;
        if derived != tag {
            return Err(Error::new(format!(
                "SubD vertex {id} is tagged {tag:?} but the cage rule makes it {derived:?}"
            )));
        }
    }
    Ok(OnSubdCage {
        vertex_ids: vids
            .iter()
            .zip(&on_vertices)
            .map(|(&v, o)| (v, o.0))
            .collect(),
        edge_ids,
        face_ids: fids.into_iter().zip(on_face_ids).collect(),
        cage,
    })
}

/// The `ON_SubD` archive of a cage (vertices, edges and faces in cage order, so openNURBS
/// numbers them 1..).
pub fn archive_from_cage(cage: &Cage) -> Result<Vec<u8>> {
    let vertices: Vec<VertexId> = cage.vertex_ids().collect();
    let edges = cage
        .edge_ids()
        .map(|e| cage.edge_vertices(e).map_err(cage_error))
        .collect::<Result<Vec<_>>>()?;
    let faces: Vec<FaceId> = cage.face_ids().collect();
    archive_in_order(cage, &vertices, &edges, &faces)
}

impl OnSubdCage {
    /// The `ON_SubD` archive of the cage in the order and edge directions it was read in, so
    /// a SubD whose ids run 1.. comes back with the openNURBS geometry hash it had.
    pub fn archive(&self) -> Result<Vec<u8>> {
        let vertices: Vec<VertexId> = self.vertex_ids.iter().map(|v| v.0).collect();
        let edges: Vec<[VertexId; 2]> = self.edge_ids.iter().map(|e| e.2).collect();
        let faces: Vec<FaceId> = self.face_ids.iter().map(|f| f.0).collect();
        archive_in_order(&self.cage, &vertices, &edges, &faces)
    }
}

fn archive_in_order(
    cage: &Cage,
    vertices: &[VertexId],
    edges: &[[VertexId; 2]],
    faces: &[FaceId],
) -> Result<Vec<u8>> {
    cage.validate().map_err(cage_error)?;
    if vertices.len() != cage.vertex_count()
        || edges.len() != cage.edge_count()
        || faces.len() != cage.face_count()
    {
        return Err(Error::new("the component order does not cover the cage"));
    }
    let small = |n: usize| u32::try_from(n).map_err(|_| Error::new("the cage is too large"));
    let mut index = HashMap::new();
    let mut a = CageArrays {
        points: Vec::new(),
        vertex_tags: Vec::new(),
        edge_vertices: Vec::new(),
        edge_creases: Vec::new(),
        face_sizes: Vec::new(),
        face_corners: Vec::new(),
    };
    for (i, &v) in vertices.iter().enumerate() {
        index.insert(v, small(i)?);
        a.points.push(cage.point(v).map_err(cage_error)?);
        a.vertex_tags
            .push(vertex_code(cage.vertex_tag(v).map_err(cage_error)?));
    }
    let at = |v: &VertexId| {
        index
            .get(v)
            .copied()
            .ok_or_else(|| Error::new("the component order misses a vertex"))
    };
    for [p, q] in edges {
        let e = cage
            .edge_between(*p, *q)
            .ok_or_else(|| Error::new("the component order names a missing edge"))?;
        a.edge_vertices.push([at(p)?, at(q)?]);
        a.edge_creases.push(u8::from(
            cage.edge_tag(e).map_err(cage_error)? == EdgeTag::Crease,
        ));
    }
    for &f in faces {
        let vs = cage.face_vertices(f).map_err(cage_error)?;
        a.face_sizes.push(small(vs.len())?);
        for v in &vs {
            a.face_corners.push(at(v)?);
        }
    }
    ffi::subd_from_cage(&a)
}

/// openNURBS' geometry hash of a SubD archive (vertex, edge and face SHA-1): equal hashes
/// mean the same ids, topology, creases, tags and control points, so the same surface.
pub fn geometry_hash(bytes: &[u8]) -> Result<[u8; 60]> {
    let h = ffi::subd_geometry_hash(bytes)?;
    h.as_slice()
        .try_into()
        .map_err(|_| Error::new("unreadable SubD hash"))
}

/// openNURBS limit points and normals of every vertex at levels `0..=levels` (at most 4).
pub fn limit(bytes: &[u8], levels: u32) -> Result<Vec<Vec<LimitVertex>>> {
    let reply = ffi::subd_limit(bytes, levels)?;
    let mut r = Reader { b: &reply, at: 0 };
    let mut out = Vec::new();
    for _ in 0..=levels {
        let n = r.u32()? as usize;
        let mut level = Vec::with_capacity(n.min(1 << 20));
        for _ in 0..n {
            level.push(LimitVertex {
                id: r.u32()?,
                tag: r.tag()?,
                control: r.point()?,
                limit: r.point()?,
                sector_face: r.u32()?,
                normal: r.point()?,
            });
        }
        out.push(level);
    }
    r.done()?;
    Ok(out)
}

/// openNURBS' own SubD box (`ON_SubD::CreateSubDBox`), not made from a cage: the foreign
/// reference. `sharpness` 0 is smooth, above 4 a crease, between semi-sharp.
pub fn reference_box(corners: &[[f64; 3]; 8], counts: [u32; 3], sharpness: f64) -> Result<Vec<u8>> {
    ffi::subd_reference_box(corners, counts, sharpness)
}

impl Document {
    /// The cage of SubD object `id` (see [`cage_from_archive`]). Read-only.
    pub fn subd_cage(&self, id: Id) -> Result<OnSubdCage> {
        cage_from_archive(&self.geometry_archive(id)?)
    }
}
