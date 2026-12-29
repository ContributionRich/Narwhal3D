//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact B-rep edge classification and overlay diagnostics for `ShowEdges`.
//!
//! Classifies master B-rep edges by exact face-trim adjacency:
//! - `Interior`: shared by 2 distinct faces, or a seam edge on a closed face
//!   (2+ trims on 1 face, or `is_seam == true` on 1 face).
//! - `Naked`: referenced by exactly 1 non-seam face trim.
//! - `NonManifold`: shared by more than 2 distinct faces.
//!
//! Faceted display proxy meshes attached to exact B-rep objects are never
//! inspected for edge counts or edge classification; overlay polylines come
//! exclusively from tessellated exact master edge curves.

use crate::{checked_slice, raw_span_is_valid};
use std::collections::BTreeSet;
use std::mem::size_of;
use std::ptr;

/// C ABI status: success.
pub const STATUS_OK: i32 = 0;
/// C ABI status: null, misaligned, address-wrapping, or overlapping pointer.
pub const STATUS_POINTER_ERROR: i32 = -1;
/// C ABI status: invalid counts, indices, bounds, or non-finite values.
pub const STATUS_INVALID_INPUT: i32 = -2;
/// C ABI status: caller output capacity is smaller than required; counts written to metadata.
pub const STATUS_CAPACITY: i32 = -3;

/// C ABI edge classification code for [`EdgeClassification::Interior`].
pub const EDGE_CLASS_INTERIOR: u8 = 0;
/// C ABI edge classification code for [`EdgeClassification::Naked`].
pub const EDGE_CLASS_NAKED: u8 = 1;
/// C ABI edge classification code for [`EdgeClassification::NonManifold`].
pub const EDGE_CLASS_NON_MANIFOLD: u8 = 2;

/// Maximum combined record count across inputs/outputs in one diagnostic request.
pub const MAX_TOTAL_RECORDS: usize = 65_536;
/// Maximum overlay polyline points admitted across all edges in one request.
pub const MAX_TOTAL_POLYLINE_POINTS: usize = 1_048_576;

/// Three-dimensional point `[x, y, z]`.
pub type Point3 = [f64; 3];

/// Filter mode controlling which classified edges are highlighted, zoomed, or marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EdgeFilterMode {
    All,
    Naked,
    NonManifold,
}

impl EdgeFilterMode {
    /// Canonical option keyword.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Naked => "Naked",
            Self::NonManifold => "NonManifold",
        }
    }

    /// True if `class` is included under this filter mode.
    pub const fn matches(self, class: EdgeClassification) -> bool {
        match self {
            Self::All => true,
            Self::Naked => matches!(class, EdgeClassification::Naked),
            Self::NonManifold => matches!(class, EdgeClassification::NonManifold),
        }
    }
}

/// Exact topological classification of one master B-rep edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EdgeClassification {
    /// Shared by 2 distinct faces, or a seam edge on a closed face.
    Interior,
    /// Bound to 1 face (non-seam).
    Naked,
    /// Shared by more than 2 distinct faces.
    NonManifold,
}

impl EdgeClassification {
    /// Numeric C ABI discriminator.
    pub const fn code(self) -> u8 {
        match self {
            Self::Interior => EDGE_CLASS_INTERIOR,
            Self::Naked => EDGE_CLASS_NAKED,
            Self::NonManifold => EDGE_CLASS_NON_MANIFOLD,
        }
    }
}

/// Zoom navigation target over the filtered edge set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ZoomTarget {
    All,
    Current,
    Next,
    Previous,
}

/// Faceted display-only proxy mesh attached to an object for viewport rendering.
///
/// Never authoritative for B-rep topology diagnostics: `ShowEdges` ignores this
/// structure completely when classifying and counting exact master B-rep edges.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayProxyMesh {
    pub vertices: Vec<Point3>,
    pub triangles: Vec<[u32; 3]>,
}

/// Exact master edge topology and sampled exact-curve overlay polyline.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactEdgeSpec {
    /// Stable edge identifier within the owning object.
    pub edge_id: u32,
    /// Face indices of all trims referencing this edge (repeated face index for a seam).
    pub face_trims: Vec<u32>,
    /// Explicit seam indicator from the exact kernel (e.g., closed surface seam trim).
    pub is_seam: bool,
    /// Exact edge curve sampled into a 3D polyline strictly for viewport overlay display.
    pub overlay_polyline: Vec<Point3>,
}

/// Exact master B-rep object specification plus optional display proxy mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactBrepObjectSpec {
    pub object_id: [u8; 16],
    pub master_face_count: u32,
    pub master_edges: Vec<ExactEdgeSpec>,
    /// Optional viewport tessellation; ignored by exact edge classification.
    pub display_proxy: Option<DisplayProxyMesh>,
}

/// Aggregate exact edge counts across analyzed objects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EdgeCounts {
    pub total_edges: usize,
    pub interior_edges: usize,
    pub naked_edges: usize,
    pub non_manifold_edges: usize,
}

impl EdgeCounts {
    /// Canonical human-readable diagnostic summary (`"N naked edges, M non-manifold edges"`).
    pub fn summary(self) -> String {
        format!(
            "{} naked edges, {} non-manifold edges",
            self.naked_edges, self.non_manifold_edges
        )
    }

    /// Detailed diagnostic summary including total master edge count.
    pub fn detailed_summary(self) -> String {
        format!(
            "Found {} edges: {} naked edges, {} non-manifold edges",
            self.total_edges, self.naked_edges, self.non_manifold_edges
        )
    }

    /// Count of edges matching `filter`.
    pub const fn count_for(self, filter: EdgeFilterMode) -> usize {
        match filter {
            EdgeFilterMode::All => self.total_edges,
            EdgeFilterMode::Naked => self.naked_edges,
            EdgeFilterMode::NonManifold => self.non_manifold_edges,
        }
    }
}

/// Classified exact edge diagnostic record for overlay display, Zoom, and Mark.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeDiagnostic {
    pub object_id: [u8; 16],
    pub object_index: usize,
    pub edge_index: usize,
    pub edge_id: u32,
    pub classification: EdgeClassification,
    pub distinct_face_count: usize,
    pub is_seam: bool,
    pub start: Point3,
    pub end: Point3,
    pub bbox_min: Point3,
    pub bbox_max: Point3,
    pub overlay_polyline: Vec<Point3>,
}

/// Endpoint marker emitted by `ShowEdges` `Mark` for one edge end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeEndpointMark {
    pub object_id: [u8; 16],
    pub edge_id: u32,
    pub position: Point3,
}

/// Bounding-box and cursor update returned by [`ShowEdgesReport::zoom`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomResult {
    pub cursor: Option<usize>,
    pub matched_count: usize,
    pub bbox_min: Point3,
    pub bbox_max: Point3,
}

/// Errors returned by exact B-rep edge classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowEdgesError {
    LimitExceeded,
    NilObjectId,
    EdgeHasNoFaces,
    FaceIndexOutOfRange,
    InvalidPolyline,
    NonFiniteCoordinate,
}

/// Complete exact edge diagnostic report over one or more B-rep objects.
#[derive(Clone, Debug, PartialEq)]
pub struct ShowEdgesReport {
    pub counts: EdgeCounts,
    pub edges: Vec<EdgeDiagnostic>,
}

impl ShowEdgesReport {
    /// Canonical `"N naked edges, M non-manifold edges"` summary string.
    pub fn summary(&self) -> String {
        self.counts.summary()
    }

    /// Detailed summary string including total master edge count.
    pub fn detailed_summary(&self) -> String {
        self.counts.detailed_summary()
    }

    /// Indices into `self.edges` matching `filter` in deterministic object/edge order.
    pub fn filtered_indices(&self, filter: EdgeFilterMode) -> Vec<usize> {
        self.edges
            .iter()
            .enumerate()
            .filter_map(|(idx, edge)| filter.matches(edge.classification).then_some(idx))
            .collect()
    }

    /// Overlay polylines for all edges matching `filter`.
    pub fn overlay_polylines(&self, filter: EdgeFilterMode) -> Vec<&[Point3]> {
        self.edges
            .iter()
            .filter(|edge| filter.matches(edge.classification))
            .map(|edge| edge.overlay_polyline.as_slice())
            .collect()
    }

    /// Compute the target bounding box and updated cursor for `Zoom` navigation.
    ///
    /// Returns `None` if no edges match `filter`.
    pub fn zoom(
        &self,
        filter: EdgeFilterMode,
        target: ZoomTarget,
        current_cursor: Option<usize>,
    ) -> Option<ZoomResult> {
        let matched = self.filtered_indices(filter);
        let len = matched.len();
        if len == 0 {
            return None;
        }

        match target {
            ZoomTarget::All => {
                let first_idx = *matched.first()?;
                let first = self.edges.get(first_idx)?;
                let mut bmin = first.bbox_min;
                let mut bmax = first.bbox_max;
                for &idx in matched.iter().skip(1) {
                    let edge = self.edges.get(idx)?;
                    bmin = min_point(bmin, edge.bbox_min);
                    bmax = max_point(bmax, edge.bbox_max);
                }
                let next_cursor = current_cursor.filter(|&c| c < len);
                Some(ZoomResult {
                    cursor: next_cursor,
                    matched_count: len,
                    bbox_min: bmin,
                    bbox_max: bmax,
                })
            }
            ZoomTarget::Current => {
                let pos = current_cursor.filter(|&c| c < len).unwrap_or(0);
                let edge_idx = *matched.get(pos)?;
                let edge = self.edges.get(edge_idx)?;
                Some(ZoomResult {
                    cursor: Some(pos),
                    matched_count: len,
                    bbox_min: edge.bbox_min,
                    bbox_max: edge.bbox_max,
                })
            }
            ZoomTarget::Next => {
                let pos = match current_cursor {
                    Some(c) if c < len => (c + 1) % len,
                    _ => 0,
                };
                let edge_idx = *matched.get(pos)?;
                let edge = self.edges.get(edge_idx)?;
                Some(ZoomResult {
                    cursor: Some(pos),
                    matched_count: len,
                    bbox_min: edge.bbox_min,
                    bbox_max: edge.bbox_max,
                })
            }
            ZoomTarget::Previous => {
                let pos = match current_cursor {
                    Some(c) if c < len => (c + len - 1) % len,
                    _ => len - 1,
                };
                let edge_idx = *matched.get(pos)?;
                let edge = self.edges.get(edge_idx)?;
                Some(ZoomResult {
                    cursor: Some(pos),
                    matched_count: len,
                    bbox_min: edge.bbox_min,
                    bbox_max: edge.bbox_max,
                })
            }
        }
    }

    /// Extract edge-end point markers (`start` and `end`) for all edges matching `filter`.
    pub fn mark_endpoints(&self, filter: EdgeFilterMode) -> Vec<EdgeEndpointMark> {
        let mut out = Vec::new();
        for edge in &self.edges {
            if filter.matches(edge.classification) {
                out.push(EdgeEndpointMark {
                    object_id: edge.object_id,
                    edge_id: edge.edge_id,
                    position: edge.start,
                });
                out.push(EdgeEndpointMark {
                    object_id: edge.object_id,
                    edge_id: edge.edge_id,
                    position: edge.end,
                });
            }
        }
        out
    }
}

fn point_is_finite(p: Point3) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn min_point(a: Point3, b: Point3) -> Point3 {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])]
}

fn max_point(a: Point3, b: Point3) -> Point3 {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])]
}

fn polyline_endpoints_and_bbox(
    pts: &[Point3],
) -> Result<(Point3, Point3, Point3, Point3), ShowEdgesError> {
    if pts.len() < 2 {
        return Err(ShowEdgesError::InvalidPolyline);
    }
    let first = *pts.first().ok_or(ShowEdgesError::InvalidPolyline)?;
    let last = *pts.last().ok_or(ShowEdgesError::InvalidPolyline)?;
    let mut bmin = first;
    let mut bmax = first;
    for &p in pts {
        if !point_is_finite(p) {
            return Err(ShowEdgesError::NonFiniteCoordinate);
        }
        bmin = min_point(bmin, p);
        bmax = max_point(bmax, p);
    }
    Ok((first, last, bmin, bmax))
}

/// Classify a single exact master B-rep edge from its face-trim incidences and seam flag.
///
/// Rules:
/// - `distinct_faces == 0`: error (`EdgeHasNoFaces`).
/// - `distinct_faces > 2`: `NonManifold`.
/// - `distinct_faces == 2`: `Interior`.
/// - `distinct_faces == 1` and (`is_seam || face_trims.len() >= 2`): `Interior` (seam edge on closed face).
/// - `distinct_faces == 1` and `!is_seam && face_trims.len() == 1`: `Naked`.
pub fn classify_edge_faces(
    face_trims: &[u32],
    is_seam: bool,
    master_face_count: Option<u32>,
) -> Result<(EdgeClassification, usize), ShowEdgesError> {
    if face_trims.is_empty() {
        return Err(ShowEdgesError::EdgeHasNoFaces);
    }
    if face_trims.len() > MAX_TOTAL_RECORDS {
        return Err(ShowEdgesError::LimitExceeded);
    }
    let mut distinct = BTreeSet::new();
    for &face_idx in face_trims {
        if let Some(limit) = master_face_count {
            if face_idx >= limit {
                return Err(ShowEdgesError::FaceIndexOutOfRange);
            }
        }
        distinct.insert(face_idx);
    }
    let distinct_count = distinct.len();
    let class = if distinct_count > 2 {
        EdgeClassification::NonManifold
    } else if distinct_count == 2 || is_seam || face_trims.len() >= 2 {
        EdgeClassification::Interior
    } else {
        EdgeClassification::Naked
    };
    Ok((class, distinct_count))
}

/// How a polygon mesh edge is shown by `ShowEdges` (meshes have no interior class: the
/// edges between two welded faces are never shown).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeshEdgeClass {
    /// One face, also when vertices at equal coordinates are taken as one.
    Naked,
    /// Two faces meet there on vertices of their own (equal coordinates, other indices).
    Unwelded,
    /// More than two faces at equal coordinates.
    NonManifold,
}

impl MeshEdgeClass {
    /// Whether `filter` shows it: `All` shows every class, `Naked` the naked edges only.
    pub const fn shown_by(self, filter: EdgeFilterMode) -> bool {
        match filter {
            EdgeFilterMode::All => true,
            EdgeFilterMode::Naked => matches!(self, Self::Naked),
            EdgeFilterMode::NonManifold => matches!(self, Self::NonManifold),
        }
    }
}

/// The shown edges of a polygon mesh (faces of four indices, a triangle repeating its
/// last), as `[low, high]` vertex indices of one face, sorted: every edge whose place
/// (its ends' coordinates) is used by other than exactly two faces, or by two faces on
/// different vertex indices. An index outside `vertices` is `None`.
pub fn classify_mesh_edges(
    vertices: &[Point3],
    faces: &[[u32; 4]],
) -> Option<Vec<([u32; 2], MeshEdgeClass)>> {
    use std::collections::{BTreeMap, HashMap};
    if faces
        .iter()
        .flatten()
        .any(|&v| v as usize >= vertices.len())
    {
        return None;
    }
    let mut first: HashMap<[u64; 3], u32> = HashMap::new();
    // `+ 0.0`: minus zero is the same place as zero.
    let place: Vec<u32> = (0u32..)
        .zip(vertices)
        .map(|(i, p)| *first.entry(p.map(|x| (x + 0.0).to_bits())).or_insert(i))
        .collect();
    let key = |a: u32, b: u32| if a < b { [a, b] } else { [b, a] };
    // Per place edge: the index edges on it, one per face side.
    let mut at: BTreeMap<[u32; 2], Vec<[u32; 2]>> = BTreeMap::new();
    for f in faces {
        let n = if f[2] == f[3] { 3 } else { 4 };
        for k in 0..n {
            let (a, b) = (f[k], f[(k + 1) % n]);
            if place[a as usize] == place[b as usize] {
                continue;
            }
            at.entry(key(place[a as usize], place[b as usize]))
                .or_default()
                .push(key(a, b));
        }
    }
    let mut out = Vec::new();
    for sides in at.values() {
        let class = match sides.len() {
            1 => MeshEdgeClass::Naked,
            2 if sides[0] == sides[1] => continue,
            2 => MeshEdgeClass::Unwelded,
            _ => MeshEdgeClass::NonManifold,
        };
        out.push((sides[0], class));
    }
    out.sort_by_key(|e| e.0);
    Some(out)
}

/// Analyze exact master B-rep edges across a slice of objects.
///
/// Any attached `display_proxy` mesh is intentionally ignored so viewport
/// tessellation boundaries never pollute exact B-rep edge diagnostics.
pub fn analyze_brep_objects(
    objects: &[ExactBrepObjectSpec],
) -> Result<ShowEdgesReport, ShowEdgesError> {
    if objects.len() > MAX_TOTAL_RECORDS {
        return Err(ShowEdgesError::LimitExceeded);
    }

    let mut total_records = objects.len();
    let mut total_edges = 0usize;
    let mut total_poly_points = 0usize;

    for obj in objects {
        if obj.object_id == [0u8; 16] {
            return Err(ShowEdgesError::NilObjectId);
        }
        total_edges = total_edges
            .checked_add(obj.master_edges.len())
            .ok_or(ShowEdgesError::LimitExceeded)?;
        total_records = total_records
            .checked_add(obj.master_edges.len())
            .ok_or(ShowEdgesError::LimitExceeded)?;
        if total_edges > MAX_TOTAL_RECORDS || total_records > MAX_TOTAL_RECORDS {
            return Err(ShowEdgesError::LimitExceeded);
        }
        for edge in &obj.master_edges {
            total_records = total_records
                .checked_add(edge.face_trims.len())
                .ok_or(ShowEdgesError::LimitExceeded)?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(ShowEdgesError::LimitExceeded);
            }
            total_poly_points = total_poly_points
                .checked_add(edge.overlay_polyline.len())
                .ok_or(ShowEdgesError::LimitExceeded)?;
            if total_poly_points > MAX_TOTAL_POLYLINE_POINTS {
                return Err(ShowEdgesError::LimitExceeded);
            }
        }
    }

    let mut counts = EdgeCounts::default();
    let mut edges = Vec::with_capacity(total_edges);

    for (object_index, obj) in objects.iter().enumerate() {
        // Explicit exact-geometry invariant: `obj.display_proxy` is never consulted
        // for topology classification or counts.
        let _ignored_proxy = &obj.display_proxy;

        for (edge_index, edge) in obj.master_edges.iter().enumerate() {
            let (classification, distinct_face_count) =
                classify_edge_faces(&edge.face_trims, edge.is_seam, Some(obj.master_face_count))?;
            let (start, end, bbox_min, bbox_max) =
                polyline_endpoints_and_bbox(&edge.overlay_polyline)?;

            counts.total_edges += 1;
            match classification {
                EdgeClassification::Interior => counts.interior_edges += 1,
                EdgeClassification::Naked => counts.naked_edges += 1,
                EdgeClassification::NonManifold => counts.non_manifold_edges += 1,
            }

            edges.push(EdgeDiagnostic {
                object_id: obj.object_id,
                object_index,
                edge_index,
                edge_id: edge.edge_id,
                classification,
                distinct_face_count,
                is_seam: edge.is_seam || (distinct_face_count == 1 && edge.face_trims.len() >= 2),
                start,
                end,
                bbox_min,
                bbox_max,
                overlay_polyline: edge.overlay_polyline.clone(),
            });
        }
    }

    Ok(ShowEdgesReport { counts, edges })
}

/// C ABI summary counts written by [`narwhal_pure_core_show_edges_classify_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShowEdgesCountsV1 {
    pub total_edges: usize,
    pub interior_edges: usize,
    pub naked_edges: usize,
    pub non_manifold_edges: usize,
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 != a.1 && b.0 != b.1 && a.0 < b.1 && b.0 < a.1
}

/// Bounded two-pass C ABI entrypoint to classify exact master B-rep edges from
/// flat face-trim incidence records.
///
/// Inputs:
/// - `edge_trim_counts[0..edge_count]`: number of face-trim entries per edge.
/// - `edge_is_seam[0..edge_count]`: `0` or `1` explicit seam flag per edge.
/// - `trim_face_indices[0..total_trims]`: concatenated face indices for all edges.
///
/// Outputs:
/// - `out_counts`: always written on `STATUS_OK` (`0`) or `STATUS_CAPACITY` (`-3`).
/// - `out_classes[0..edge_count]`: receives `EDGE_CLASS_*` (`0`, `1`, `2`) on `STATUS_OK`.
///   Pass `out_classes = null`, `out_classes_cap = 0` for a Pass-1 size query.
///
/// Transactional & FFI safety contract:
/// - Never forms `&mut T` or `&mut [T]` over caller-owned uninitialized output storage.
/// - Validates null, alignment, address wrap, record limits (`MAX_TOTAL_RECORDS`), and
///   input/output overlap before reading any input or writing any output. Calls that fail
///   these metadata checks return `STATUS_POINTER_ERROR` (`-1`) or `STATUS_INVALID_INPUT`
///   (`-2`) without accessing or mutating the buffers.
///
/// # Safety
///
/// For any call that passes the metadata/pointer/overlap validation above:
/// - Every non-empty input span (`edge_trim_counts`, `edge_is_seam`, `trim_face_indices`)
///   must belong to a live, properly aligned, initialized allocation readable for the duration
///   of the call.
/// - `out_counts` must point to a live, aligned, exclusively writable `ShowEdgesCountsV1`
///   allocation (may be uninitialized on entry).
/// - When `out_classes_cap > 0`, `out_classes` must point to a live, exclusively writable
///   allocation of `out_classes_cap` bytes (may be uninitialized on entry), disjoint from
///   all input buffers and `out_counts`.
/// - Address-range checks cannot prove an allocation is live; callers remain responsible
///   for valid backing memory when non-null pointers pass metadata validation.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_show_edges_classify_v1(
    edge_trim_counts: *const u32,
    edge_is_seam: *const u8,
    edge_count: usize,
    trim_face_indices: *const u32,
    total_trims: usize,
    out_classes: *mut u8,
    out_classes_cap: usize,
    out_counts: *mut ShowEdgesCountsV1,
) -> i32 {
    let Some(counts_span) = byte_range(out_counts.cast_const(), 1) else {
        return STATUS_POINTER_ERROR;
    };

    if edge_count > MAX_TOTAL_RECORDS
        || total_trims > MAX_TOTAL_RECORDS
        || out_classes_cap > MAX_TOTAL_RECORDS
    {
        return STATUS_INVALID_INPUT;
    }
    let Some(combined_records) = edge_count
        .checked_add(total_trims)
        .and_then(|v| v.checked_add(edge_count))
    else {
        return STATUS_INVALID_INPUT;
    };
    if combined_records > MAX_TOTAL_RECORDS {
        return STATUS_INVALID_INPUT;
    }

    let Some(trim_counts_span) = byte_range(edge_trim_counts, edge_count) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(seam_span) = byte_range(edge_is_seam, edge_count) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(faces_span) = byte_range(trim_face_indices, total_trims) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(out_classes_span) = byte_range(out_classes.cast_const(), out_classes_cap) else {
        return STATUS_POINTER_ERROR;
    };

    let inputs = [trim_counts_span, seam_span, faces_span];
    for &inp in &inputs {
        if spans_overlap(inp, counts_span) || spans_overlap(inp, out_classes_span) {
            return STATUS_POINTER_ERROR;
        }
    }
    if spans_overlap(counts_span, out_classes_span) {
        return STATUS_POINTER_ERROR;
    }

    let (Some(trim_counts), Some(seams), Some(faces)) = (
        unsafe { checked_slice(edge_trim_counts, edge_count) },
        unsafe { checked_slice(edge_is_seam, edge_count) },
        unsafe { checked_slice(trim_face_indices, total_trims) },
    ) else {
        return STATUS_POINTER_ERROR;
    };

    let mut sum_trims = 0usize;
    for (&cnt, &seam_flag) in trim_counts.iter().zip(seams.iter()) {
        if seam_flag > 1 {
            return STATUS_INVALID_INPUT;
        }
        let Some(next) = sum_trims.checked_add(cnt as usize) else {
            return STATUS_INVALID_INPUT;
        };
        sum_trims = next;
    }
    if sum_trims != total_trims {
        return STATUS_INVALID_INPUT;
    }

    let mut classes = Vec::with_capacity(edge_count);
    let mut counts = ShowEdgesCountsV1 {
        total_edges: edge_count,
        interior_edges: 0,
        naked_edges: 0,
        non_manifold_edges: 0,
    };

    let mut offset = 0usize;
    for (&cnt, &seam_flag) in trim_counts.iter().zip(seams.iter()) {
        let len = cnt as usize;
        let Some(end) = offset.checked_add(len) else {
            return STATUS_INVALID_INPUT;
        };
        let Some(edge_faces) = faces.get(offset..end) else {
            return STATUS_INVALID_INPUT;
        };
        offset = end;

        let Ok((class, _)) = classify_edge_faces(edge_faces, seam_flag == 1, None) else {
            return STATUS_INVALID_INPUT;
        };
        match class {
            EdgeClassification::Interior => counts.interior_edges += 1,
            EdgeClassification::Naked => counts.naked_edges += 1,
            EdgeClassification::NonManifold => counts.non_manifold_edges += 1,
        }
        classes.push(class.code());
    }

    if edge_count > out_classes_cap {
        unsafe {
            ptr::write(out_counts, counts);
        }
        return STATUS_CAPACITY;
    }

    if !classes.is_empty() {
        unsafe {
            ptr::copy_nonoverlapping(classes.as_ptr(), out_classes, classes.len());
        }
    }
    unsafe {
        ptr::write(out_counts, counts);
    }
    STATUS_OK
}
