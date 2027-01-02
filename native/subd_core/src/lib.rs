//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! SubD control cage: a manifold polygon mesh with crease and corner marks.
//!
//! The cage is the whole definition of a SubD object; the limit surface is a
//! pure function of it and is never stored here. Tag rules follow openNURBS
//! `ON_SubD` (`ON_SubDVertex::SuggestedVertexTag`, `ON_SubDLevel::UpdateEdgeTags`).
//!
//! Limits of this model: creases are hard only (openNURBS also has semi-sharp
//! edge sharpness, which this record cannot hold), and wire edges, isolated
//! vertices and non-manifold components are refused by name.

mod cage;
mod codec;
mod display;
mod limit;
mod slots;
mod subdivide;
mod to_nurbs;

pub use cage::{Cage, CageError, EdgeId, EdgeTag, FaceId, HalfEdge, VertexId, VertexTag};
pub use codec::{CodecError, ContentHash, CODEC_VERSION};
pub use display::{
    display_mesh, display_mesh_at, DisplayEdge, DisplayMesh, MAX_LEVEL, MAX_QUADS, MAX_TURN_DEG,
};
pub use limit::{eval_bicubic, limit_points, regular_patch, LimitError, SectorLimit, VertexLimit};
pub use subdivide::{subdivide, subdivide_faces, subdivide_levels, SubdivideError};
pub use to_nurbs::{
    eval_patch, to_nurbs, EvProcess, NurbsConversion, NurbsPatch, PatchCell, ToNurbsError,
    ToNurbsOptions, EV_PATCH_APPROX, MIN_LEVELS, SAMPLE_LEVELS,
};
