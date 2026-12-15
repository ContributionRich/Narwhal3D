//! Display-only BRep subobject drag preview snapshot (#827).
//!
//! Ported from `_brep_preview_wireframe`, `_subobject_highlight_keys` and the
//! packet construction in `draw_subobject_highlight`:
//!
//! - a selected edge translates every sample fully;
//! - an adjacent edge tapers linearly from each endpoint that is within the
//!   source tolerance of the moved subobject (`max(1e-8, span * 1e-7)`);
//! - a selected face edge translates fully only when both endpoints are on it;
//! - selected face/edge/vertex highlight packets are projected independently;
//!   a face triangle is dropped as a whole when any corner is invisible;
//! - vertex dots paint as a fixed 8-pixel square (`x +/- 4`), independent of the
//!   world taper weights.
//!
//! OURS (not reference-application behavior):
//!
//! - stable numeric part/subobject IDs must be unique; a missing, duplicate or
//!   stale ID is a named refusal instead of silently selecting another part;
//! - every referenced part revision must equal the snapshot revision;
//! - inputs and outputs are bounded, non-finite required inputs refuse by name,
//!   and there is no panic-based error path or partial snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum parts accepted by one snapshot.
pub const MAX_PARTS: usize = 4096;
/// Maximum selected/command/frozen keys accepted by one snapshot.
pub const MAX_KEYS: usize = 65536;
/// Maximum samples in one edge polyline or triangles on one face.
pub const MAX_SAMPLES: usize = 1_048_576;
/// Maximum emitted preview polylines, segments, triangles or dots per group.
pub const MAX_OUTPUT: usize = 4_194_304;

/// Half-size in pixels of the selected-vertex square.
pub const VERTEX_DOT_HALF_SIZE: f64 = 4.0;

/// A world-space point. Display-only: never document geometry.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Point3 {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn coordinate(self, axis: usize) -> f64 {
        match axis {
            0 => self.x,
            1 => self.y,
            _ => self.z,
        }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// Euclidean distance, the source's `math.dist`.
    pub fn distance(self, other: Self) -> f64 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        let dz = self.z - other.z;
        (dx * dx + dy * dy + dz * dz).sqrt()
    }
}

/// A projected pixel point.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point2 {
    pub x: f64,
    pub y: f64,
}

impl Point2 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// BRep subobject kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SubobjectKind {
    Vertex,
    Edge,
    Face,
}

/// One stable subobject identity: part ID, kind and per-kind index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubobjectKey {
    pub part: u64,
    pub kind: SubobjectKind,
    pub index: u64,
}

impl SubobjectKey {
    pub const fn new(part: u64, kind: SubobjectKind, index: u64) -> Self {
        Self { part, kind, index }
    }
}

/// One part's sampled BRep display geometry.
#[derive(Debug, Clone, Default)]
pub struct PartGeometry {
    pub vertices: Vec<(u64, Point3)>,
    pub edges: Vec<(u64, Vec<Point3>)>,
    pub faces: Vec<(u64, Vec<[Point3; 3]>)>,
}

/// One stable part and the revision its geometry belongs to.
#[derive(Debug, Clone)]
pub struct ScenePart {
    pub id: u64,
    pub revision: u64,
    pub geometry: PartGeometry,
}

impl ScenePart {
    pub fn new(id: u64, revision: u64, geometry: PartGeometry) -> Self {
        Self {
            id,
            revision,
            geometry,
        }
    }
}

/// Screen projection supplied by the host adapter (the existing
/// `narwhal_project_display_points_f64` export in production). `None` is an
/// unprojectable point, never an error.
pub trait ProjectPoint {
    fn project(&self, point: Point3) -> Option<Point2>;
}

impl<F: Fn(Point3) -> Option<Point2>> ProjectPoint for F {
    fn project(&self, point: Point3) -> Option<Point2> {
        self(point)
    }
}

/// Named refusals. Every variant refuses the whole snapshot; none substitutes
/// another part or returns partial output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiError {
    NonFiniteInput {
        field: &'static str,
    },
    DuplicatePartId {
        part: u64,
    },
    DuplicateSubobjectId {
        part: u64,
        kind: SubobjectKind,
        index: u64,
    },
    MissingPart {
        part: u64,
    },
    MissingSubobject {
        key: SubobjectKey,
    },
    StaleRevision {
        part: u64,
        expected: u64,
        actual: u64,
    },
    LimitExceeded {
        what: &'static str,
    },
    Overflow,
}

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteInput { field } => write!(f, "non-finite required input: {field}"),
            Self::DuplicatePartId { part } => write!(f, "duplicate stable part ID: {part}"),
            Self::DuplicateSubobjectId { part, kind, index } => {
                write!(
                    f,
                    "duplicate stable subobject ID: part {part} {kind:?} {index}"
                )
            }
            Self::MissingPart { part } => write!(f, "missing stable part ID: {part}"),
            Self::MissingSubobject { key } => write!(
                f,
                "missing stable subobject ID: part {} {:?} {}",
                key.part, key.kind, key.index
            ),
            Self::StaleRevision {
                part,
                expected,
                actual,
            } => write!(
                f,
                "stale revision for part {part}: expected {expected}, got {actual}"
            ),
            Self::LimitExceeded { what } => write!(f, "limit exceeded: {what}"),
            Self::Overflow => write!(f, "arithmetic overflow in display snapshot"),
        }
    }
}

impl std::error::Error for UiError {}

/// Prospective display polylines plus face/edge/vertex pixel groups. Every
/// field is display-only and must never become document geometry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubobjectSnapshot {
    pub revision: u64,
    /// Tapered world-space wireframe for the frozen drag part, source-ordered.
    pub preview_polylines: Vec<Vec<Point3>>,
    /// Projected preview segments (consecutive visible sample pairs).
    pub preview_segments: Vec<[Point2; 2]>,
    /// Projected selected face triangles; invisible triangles are dropped whole.
    pub face_triangles: Vec<[Point2; 3]>,
    /// Projected selected edge segments.
    pub edge_segments: Vec<[Point2; 2]>,
    /// Projected selected vertex centers.
    pub vertex_dots: Vec<Point2>,
}

impl SubobjectSnapshot {
    /// Fixed-size square painter input for every selected vertex.
    pub fn vertex_squares(&self) -> Vec<[[Point2; 3]; 2]> {
        self.vertex_dots
            .iter()
            .copied()
            .map(vertex_square)
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.preview_polylines.is_empty()
            && self.preview_segments.is_empty()
            && self.face_triangles.is_empty()
            && self.edge_segments.is_empty()
            && self.vertex_dots.is_empty()
    }
}

/// Two triangles of the fixed 8-pixel selected-vertex square. The size is a
/// pixel constant, independent of world taper weights.
pub fn vertex_square(center: Point2) -> [[Point2; 3]; 2] {
    let (x, y) = (center.x, center.y);
    let half = VERTEX_DOT_HALF_SIZE;
    [
        [
            Point2::new(x - half, y - half),
            Point2::new(x + half, y - half),
            Point2::new(x + half, y + half),
        ],
        [
            Point2::new(x - half, y - half),
            Point2::new(x + half, y + half),
            Point2::new(x - half, y + half),
        ],
    ]
}

/// Selected/command parts plus the frozen solid part owned by an active drag,
/// deduplicated and source-ordered.
pub fn subobject_highlight_keys(
    selected_keys: &[SubobjectKey],
    command_edge_keys: &[SubobjectKey],
    frozen_drag_part: Option<SubobjectKey>,
) -> BTreeSet<SubobjectKey> {
    selected_keys
        .iter()
        .chain(command_edge_keys)
        .copied()
        .chain(frozen_drag_part)
        .collect()
}

/// Display-only prospective edge polylines for one translated BRep part.
pub fn brep_preview_wireframe(
    part: &ScenePart,
    key: SubobjectKey,
    delta: [f64; 3],
) -> Result<Vec<Vec<Point3>>, UiError> {
    if key.part != part.id {
        return Err(UiError::MissingPart { part: key.part });
    }
    if !delta.iter().all(|value| value.is_finite()) {
        return Err(UiError::NonFiniteInput { field: "delta" });
    }
    validate_part(part)?;
    let geometry = &part.geometry;
    let mut all_points: Vec<Point3> = geometry.vertices.iter().map(|(_, p)| *p).collect();
    if all_points.is_empty() {
        all_points = geometry
            .edges
            .iter()
            .flat_map(|(_, line)| line.iter().copied())
            .collect();
    }
    if all_points.is_empty() {
        return Ok(Vec::new());
    }
    let mut span = 0.0_f64;
    for axis in 0..3 {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for point in &all_points {
            let value = point.coordinate(axis);
            min = min.min(value);
            max = max.max(value);
        }
        span = span.max(max - min);
    }
    if !span.is_finite() {
        return Err(UiError::Overflow);
    }
    let tolerance = (span * 1e-7).max(1e-8);
    let moved_points: Vec<Point3> = match key.kind {
        SubobjectKind::Edge => match geometry.edges.iter().find(|(id, _)| *id == key.index) {
            Some((_, line)) => match (line.first(), line.last()) {
                (Some(first), Some(last)) => vec![*first, *last],
                _ => Vec::new(),
            },
            None => return Err(UiError::MissingSubobject { key }),
        },
        SubobjectKind::Vertex => vec![geometry
            .vertices
            .iter()
            .find(|(id, _)| *id == key.index)
            .map(|(_, point)| *point)
            .ok_or(UiError::MissingSubobject { key })?],
        SubobjectKind::Face => geometry
            .faces
            .iter()
            .find(|(id, _)| *id == key.index)
            .map(|(_, triangles)| triangles.iter().flatten().copied().collect())
            .ok_or(UiError::MissingSubobject { key })?,
    };
    let moved = |point: Point3| moved_points.iter().any(|c| point.distance(*c) <= tolerance);
    let mut result = Vec::new();
    for (edge_id, source) in &geometry.edges {
        if source.is_empty() {
            continue;
        }
        if result.len() >= MAX_OUTPUT {
            return Err(UiError::LimitExceeded {
                what: "preview polylines",
            });
        }
        let denominator = (source.len() - 1).max(1) as f64;
        let first = moved(source[0]);
        let last = moved(source[source.len() - 1]);
        let selected = key.kind == SubobjectKind::Edge && key.index == *edge_id;
        let face_edge = key.kind == SubobjectKind::Face && first && last;
        let mut line = Vec::with_capacity(source.len());
        for (index, point) in source.iter().enumerate() {
            let weight = if selected || face_edge {
                1.0
            } else {
                let fraction = index as f64 / denominator;
                let head = if first { 1.0 - fraction } else { 0.0 };
                let tail = if last { fraction } else { 0.0 };
                head.max(tail)
            };
            let translated = Point3::new(
                point.x + weight * delta[0],
                point.y + weight * delta[1],
                point.z + weight * delta[2],
            );
            if !translated.is_finite() {
                return Err(UiError::Overflow);
            }
            line.push(translated);
        }
        result.push(line);
    }
    Ok(result)
}

/// One frozen drag snapshot: prospective display polylines plus face/edge/vertex
/// pixel groups. `revision` must match every referenced part.
#[allow(clippy::too_many_arguments)]
pub fn subobject_snapshot<P: ProjectPoint>(
    parts: &[ScenePart],
    selected_keys: &[SubobjectKey],
    command_edge_keys: &[SubobjectKey],
    frozen_drag_part: Option<SubobjectKey>,
    delta: [f64; 3],
    projected_validity: &P,
    revision: u64,
) -> Result<SubobjectSnapshot, UiError> {
    if parts.len() > MAX_PARTS {
        return Err(UiError::LimitExceeded { what: "parts" });
    }
    if !delta.iter().all(|value| value.is_finite()) {
        return Err(UiError::NonFiniteInput { field: "delta" });
    }
    let key_count = selected_keys
        .len()
        .checked_add(command_edge_keys.len())
        .and_then(|count| count.checked_add(usize::from(frozen_drag_part.is_some())))
        .ok_or(UiError::Overflow)?;
    if key_count > MAX_KEYS {
        return Err(UiError::LimitExceeded { what: "keys" });
    }
    let mut by_id: BTreeMap<u64, &ScenePart> = BTreeMap::new();
    for part in parts {
        if by_id.insert(part.id, part).is_some() {
            return Err(UiError::DuplicatePartId { part: part.id });
        }
    }
    for part in parts {
        validate_part(part)?;
    }
    let keys = subobject_highlight_keys(selected_keys, command_edge_keys, frozen_drag_part);
    for key in &keys {
        let part = by_id
            .get(&key.part)
            .ok_or(UiError::MissingPart { part: key.part })?;
        if part.revision != revision {
            return Err(UiError::StaleRevision {
                part: part.id,
                expected: revision,
                actual: part.revision,
            });
        }
    }
    let mut snapshot = SubobjectSnapshot {
        revision,
        ..SubobjectSnapshot::default()
    };
    if let Some(key) = frozen_drag_part {
        let part = by_id[&key.part];
        let polylines = brep_preview_wireframe(part, key, delta)?;
        for line in &polylines {
            for pair in line.windows(2) {
                let start = project(pair[0], projected_validity)?;
                let end = project(pair[1], projected_validity)?;
                if let (Some(start), Some(end)) = (start, end) {
                    push_segment(&mut snapshot.preview_segments, start, end)?;
                }
            }
        }
        snapshot.preview_polylines = polylines;
    }
    for key in &keys {
        let part = by_id[&key.part];
        match key.kind {
            SubobjectKind::Face => {
                let triangles = part
                    .geometry
                    .faces
                    .iter()
                    .find(|(id, _)| *id == key.index)
                    .map(|(_, triangles)| triangles)
                    .ok_or(UiError::MissingSubobject { key: *key })?;
                for triangle in triangles {
                    let mut projected = [Point2::default(); 3];
                    let mut visible = true;
                    for (slot, point) in projected.iter_mut().zip(triangle) {
                        match project(*point, projected_validity)? {
                            Some(point) => *slot = point,
                            None => {
                                visible = false;
                                break;
                            }
                        }
                    }
                    if visible {
                        if snapshot.face_triangles.len() >= MAX_OUTPUT {
                            return Err(UiError::LimitExceeded {
                                what: "face triangles",
                            });
                        }
                        snapshot.face_triangles.push(projected);
                    }
                }
            }
            SubobjectKind::Edge => {
                let line = part
                    .geometry
                    .edges
                    .iter()
                    .find(|(id, _)| *id == key.index)
                    .map(|(_, line)| line)
                    .ok_or(UiError::MissingSubobject { key: *key })?;
                let mut previous = None;
                for point in line {
                    let current = project(*point, projected_validity)?;
                    if let (Some(start), Some(end)) = (previous, current) {
                        push_segment(&mut snapshot.edge_segments, start, end)?;
                    }
                    previous = current;
                }
            }
            SubobjectKind::Vertex => {
                let point = part
                    .geometry
                    .vertices
                    .iter()
                    .find(|(id, _)| *id == key.index)
                    .map(|(_, point)| *point)
                    .ok_or(UiError::MissingSubobject { key: *key })?;
                if let Some(point) = project(point, projected_validity)? {
                    if snapshot.vertex_dots.len() >= MAX_OUTPUT {
                        return Err(UiError::LimitExceeded {
                            what: "vertex dots",
                        });
                    }
                    snapshot.vertex_dots.push(point);
                }
            }
        }
    }
    Ok(snapshot)
}

fn validate_part(part: &ScenePart) -> Result<(), UiError> {
    let mut ids: BTreeSet<(SubobjectKind, u64)> = BTreeSet::new();
    for (id, point) in &part.geometry.vertices {
        if !point.is_finite() {
            return Err(UiError::NonFiniteInput { field: "vertex" });
        }
        if !ids.insert((SubobjectKind::Vertex, *id)) {
            return Err(UiError::DuplicateSubobjectId {
                part: part.id,
                kind: SubobjectKind::Vertex,
                index: *id,
            });
        }
    }
    for (id, line) in &part.geometry.edges {
        if line.len() > MAX_SAMPLES {
            return Err(UiError::LimitExceeded {
                what: "edge samples",
            });
        }
        if !line.iter().all(|point| point.is_finite()) {
            return Err(UiError::NonFiniteInput {
                field: "edge point",
            });
        }
        if !ids.insert((SubobjectKind::Edge, *id)) {
            return Err(UiError::DuplicateSubobjectId {
                part: part.id,
                kind: SubobjectKind::Edge,
                index: *id,
            });
        }
    }
    for (id, triangles) in &part.geometry.faces {
        if triangles.len() > MAX_SAMPLES {
            return Err(UiError::LimitExceeded {
                what: "face triangles",
            });
        }
        if triangles.iter().flatten().any(|point| !point.is_finite()) {
            return Err(UiError::NonFiniteInput {
                field: "face point",
            });
        }
        if !ids.insert((SubobjectKind::Face, *id)) {
            return Err(UiError::DuplicateSubobjectId {
                part: part.id,
                kind: SubobjectKind::Face,
                index: *id,
            });
        }
    }
    Ok(())
}

fn project<P: ProjectPoint>(point: Point3, projector: &P) -> Result<Option<Point2>, UiError> {
    match projector.project(point) {
        Some(projected) if projected.is_finite() => Ok(Some(projected)),
        Some(_) => Err(UiError::NonFiniteInput {
            field: "projected point",
        }),
        None => Ok(None),
    }
}

fn push_segment(out: &mut Vec<[Point2; 2]>, start: Point2, end: Point2) -> Result<(), UiError> {
    if out.len() >= MAX_OUTPUT {
        return Err(UiError::LimitExceeded {
            what: "output segments",
        });
    }
    out.push([start, end]);
    Ok(())
}

// ---------------------------------------------------------------------------
// BRep preview wireframe C ABI 1 (#827): the host's `_brep_preview_wireframe`.
// ---------------------------------------------------------------------------

/// Success.
pub const PREVIEW_OK: u32 = 0;
/// A null, misaligned, overlapping, inconsistent or oversized argument.
pub const PREVIEW_ERR_ARG: u32 = 1;
/// The moved subobject is not in the part (`MissingSubobject`).
pub const PREVIEW_ERR_MISSING: u32 = 2;
/// The output buffers are too small; nothing was written but `out_line_count`.
pub const PREVIEW_ERR_SHORT: u32 = 3;
/// Non-finite or duplicate geometry, a non-finite delta or an overflowing result.
pub const PREVIEW_ERR_GEOMETRY: u32 = 4;
/// A sample or output bound was exceeded.
pub const PREVIEW_ERR_LIMIT: u32 = 5;

#[no_mangle]
pub extern "C" fn narwhal_ui_brep_preview_abi() -> u32 {
    1
}

/// A readable `len`-element slice, or None for a null/misaligned pointer with
/// `len > 0`. A zero length never reads the pointer.
unsafe fn ffi_slice<'a, T>(ptr: *const T, len: usize) -> Option<&'a [T]> {
    if len == 0 {
        return Some(&[]);
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    len.checked_mul(std::mem::size_of::<T>())?;
    Some(std::slice::from_raw_parts(ptr, len))
}

fn ffi_point(xyz: &[f64], index: usize) -> Point3 {
    Point3::new(xyz[3 * index], xyz[3 * index + 1], xyz[3 * index + 2])
}

/// Split `count` groups by `offsets` (`count + 1` entries, starting at 0,
/// non-decreasing, ending at `total`).
fn ffi_groups(offsets: &[u64], count: usize, total: usize) -> Option<Vec<(usize, usize)>> {
    if offsets.len() != count.checked_add(1)? || offsets[0] != 0 {
        return None;
    }
    let mut groups = Vec::with_capacity(count);
    for pair in offsets.windows(2) {
        let (start, end) = (
            usize::try_from(pair[0]).ok()?,
            usize::try_from(pair[1]).ok()?,
        );
        if end < start || end > total {
            return None;
        }
        groups.push((start, end));
    }
    (offsets[count] == total as u64).then_some(groups)
}

fn ffi_status(error: &UiError) -> u32 {
    match error {
        UiError::MissingSubobject { .. } | UiError::MissingPart { .. } => PREVIEW_ERR_MISSING,
        UiError::LimitExceeded { .. } => PREVIEW_ERR_LIMIT,
        _ => PREVIEW_ERR_GEOMETRY,
    }
}

/// The display-only prospective wireframe of one BRep part whose `kind`
/// (0 vertex, 1 edge, 2 face) subobject `index` is dragged by `delta`
/// ([`brep_preview_wireframe`]).
///
/// Vertices are `vertex_count` ids and XYZ triples. Edge `i` is `edge_ids[i]` with
/// the XYZ samples `edge_offsets[i]..edge_offsets[i + 1]` of `edge_xyz`
/// (`edge_count + 1` offsets ending at `edge_point_count`). Face `i` is
/// `face_ids[i]` with the triangles `face_offsets[i]..face_offsets[i + 1]` of
/// `face_xyz` (nine values per triangle). One output polyline per non-empty edge,
/// source-ordered: `out_offsets` gets `line_count + 1` entries and `out_xyz` the
/// samples. `*out_line_count` is always written on `PREVIEW_OK` and
/// `PREVIEW_ERR_SHORT`; nothing else is written unless the status is OK.
///
/// # Safety
/// Every non-null pointer must be valid for its stated element count and
/// aligned; output buffers must not overlap the inputs.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_brep_preview_wireframe(
    vertex_ids: *const u64,
    vertex_xyz: *const f64,
    vertex_count: usize,
    edge_ids: *const u64,
    edge_offsets: *const u64,
    edge_count: usize,
    edge_xyz: *const f64,
    edge_point_count: usize,
    face_ids: *const u64,
    face_offsets: *const u64,
    face_count: usize,
    face_xyz: *const f64,
    face_triangle_count: usize,
    kind: u32,
    index: u64,
    delta: *const f64,
    out_xyz: *mut f64,
    out_point_capacity: usize,
    out_offsets: *mut u64,
    out_offset_capacity: usize,
    out_line_count: *mut usize,
) -> u32 {
    if vertex_count > MAX_SAMPLES
        || edge_count > MAX_OUTPUT
        || edge_point_count > MAX_OUTPUT
        || face_count > MAX_OUTPUT
        || face_triangle_count > MAX_OUTPUT
    {
        return PREVIEW_ERR_LIMIT;
    }
    let kind = match kind {
        0 => SubobjectKind::Vertex,
        1 => SubobjectKind::Edge,
        2 => SubobjectKind::Face,
        _ => return PREVIEW_ERR_ARG,
    };
    let (
        Some(vertex_ids),
        Some(vertex_xyz),
        Some(edge_ids),
        Some(edge_offsets),
        Some(edge_xyz),
        Some(face_ids),
        Some(face_offsets),
        Some(face_xyz),
        Some(delta),
    ) = (
        ffi_slice(vertex_ids, vertex_count),
        ffi_slice(vertex_xyz, vertex_count * 3),
        ffi_slice(edge_ids, edge_count),
        ffi_slice(edge_offsets, edge_count + 1),
        ffi_slice(edge_xyz, edge_point_count * 3),
        ffi_slice(face_ids, face_count),
        ffi_slice(face_offsets, face_count + 1),
        ffi_slice(face_xyz, face_triangle_count * 9),
        ffi_slice(delta, 3),
    )
    else {
        return PREVIEW_ERR_ARG;
    };
    if out_line_count.is_null()
        || !(out_line_count as usize).is_multiple_of(std::mem::align_of::<usize>())
    {
        return PREVIEW_ERR_ARG;
    }
    let (Some(edge_groups), Some(face_groups)) = (
        ffi_groups(edge_offsets, edge_count, edge_point_count),
        ffi_groups(face_offsets, face_count, face_triangle_count),
    ) else {
        return PREVIEW_ERR_ARG;
    };
    let geometry = PartGeometry {
        vertices: (0..vertex_count)
            .map(|i| (vertex_ids[i], ffi_point(vertex_xyz, i)))
            .collect(),
        edges: edge_groups
            .iter()
            .zip(edge_ids)
            .map(|(&(start, end), &id)| {
                (id, (start..end).map(|i| ffi_point(edge_xyz, i)).collect())
            })
            .collect(),
        faces: face_groups
            .iter()
            .zip(face_ids)
            .map(|(&(start, end), &id)| {
                let triangles = (start..end)
                    .map(|t| {
                        [
                            ffi_point(face_xyz, 3 * t),
                            ffi_point(face_xyz, 3 * t + 1),
                            ffi_point(face_xyz, 3 * t + 2),
                        ]
                    })
                    .collect();
                (id, triangles)
            })
            .collect(),
    };
    let part = ScenePart::new(0, 0, geometry);
    let lines = match brep_preview_wireframe(
        &part,
        SubobjectKey::new(0, kind, index),
        [delta[0], delta[1], delta[2]],
    ) {
        Ok(lines) => lines,
        Err(error) => return ffi_status(&error),
    };
    let points: usize = lines.iter().map(Vec::len).sum();
    *out_line_count = lines.len();
    if points > out_point_capacity || lines.len() + 1 > out_offset_capacity {
        return PREVIEW_ERR_SHORT;
    }
    let aligned = |ptr: usize, align: usize| ptr != 0 && ptr.is_multiple_of(align);
    if (points > 0 && !aligned(out_xyz as usize, std::mem::align_of::<f64>()))
        || !aligned(out_offsets as usize, std::mem::align_of::<u64>())
    {
        return PREVIEW_ERR_ARG;
    }
    let xyz: &mut [f64] = if points == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(out_xyz, points * 3)
    };
    let offsets = std::slice::from_raw_parts_mut(out_offsets, lines.len() + 1);
    let mut cursor = 0usize;
    offsets[0] = 0;
    for (line_index, line) in lines.iter().enumerate() {
        for point in line {
            xyz[3 * cursor] = point.x;
            xyz[3 * cursor + 1] = point.y;
            xyz[3 * cursor + 2] = point.z;
            cursor += 1;
        }
        offsets[line_index + 1] = cursor as u64;
    }
    PREVIEW_OK
}
