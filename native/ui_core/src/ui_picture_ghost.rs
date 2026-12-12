//! Picture ghost quad placement snapshot, UV association, and outline (#823).
//!
//! MEASURED from `narwhal3d/ui.py` (`draw_picture_ghost`):
//! - Four world corners from `(origin, u, v)` at `(a, b)` in
//!   `[(0, 0), (1, 0), (1, 1), (0, 1)]`:
//!   `corner(a, b) = origin + a * u + b * v`.
//! - Two textured triangles with indices `[0, 1, 2, 0, 2, 3]` and UVs
//!   `[(0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)]`.
//! - Four-edge outline as 8 segment endpoints:
//!   `[c0, c1, c1, c2, c2, c3, c3, c0]`.
//! - World placement does not depend on DPI, scrolling, or label encodings.
//! - Outline remains available when no texture image is loaded.
//!
//! OURS:
//! - Explicit revision tagging on every snapshot.
//! - Explicit `TextureAvailability` status (`Available`, `Unavailable`,
//!   `NotApplicable`) so image unavailability is reported rather than claiming
//!   textured success.
//! - Atomic refusal (`UiError::NonFiniteFrame` / `UiError::CoordinateOverflow`)
//!   on non-finite inputs or corner overflow, with zero writes to C ABI outputs.
//! - Empty preview produces an empty snapshot (`is_empty() == true`) rather
//!   than a backend error.
//!
//! C ABI 1 exports:
//! - `narwhal_ui_picture_ghost_abi`
//! - `narwhal_ui_picture_ghost_layout`

use std::fmt;

pub const CORNER_COUNT: usize = 4;
pub const TRIANGLE_INDEX_COUNT: usize = 6;
pub const TRIANGLE_VERTEX_COUNT: usize = 6;
pub const OUTLINE_ENDPOINT_COUNT: usize = 8;

/// Two-triangle quad indexing matching `draw_picture_ghost`.
pub const TRIANGLE_INDICES: [u32; TRIANGLE_INDEX_COUNT] = [0, 1, 2, 0, 2, 3];

/// Six texture coordinates associated 1-to-1 with `TRIANGLE_INDICES`.
pub const TRIANGLE_UVS: [[f64; 2]; TRIANGLE_VERTEX_COUNT] = [
    [0.0, 0.0],
    [1.0, 0.0],
    [1.0, 1.0],
    [0.0, 0.0],
    [1.0, 1.0],
    [0.0, 1.0],
];

/// C ABI status codes (OURS).
pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_NONFINITE: u32 = 2;
pub const STATUS_ERR_CAPACITY: u32 = 3;

/// C ABI input flags (OURS).
pub const FLAG_HAS_PREVIEW: u32 = 1 << 0;
pub const FLAG_TEXTURE_AVAILABLE: u32 = 1 << 1;
const VALID_FLAGS: u32 = FLAG_HAS_PREVIEW | FLAG_TEXTURE_AVAILABLE;

/// C ABI `texture_status` values (OURS).
pub const TEXTURE_STATUS_NOT_APPLICABLE: u32 = 0;
pub const TEXTURE_STATUS_AVAILABLE: u32 = 1;
pub const TEXTURE_STATUS_UNAVAILABLE: u32 = 2;

/// Host-reported texture availability carried explicitly in the snapshot (OURS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureAvailability {
    /// Snapshot is empty (no active preview).
    NotApplicable,
    /// Host image/texture is loaded and ready for textured quad draw.
    Available,
    /// Host image/texture is unavailable; outline remains drawable.
    Unavailable,
}

impl TextureAvailability {
    #[inline]
    pub const fn to_abi(self) -> u32 {
        match self {
            Self::NotApplicable => TEXTURE_STATUS_NOT_APPLICABLE,
            Self::Available => TEXTURE_STATUS_AVAILABLE,
            Self::Unavailable => TEXTURE_STATUS_UNAVAILABLE,
        }
    }
}

/// Placement frame `(origin, u, v)` in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PictureGhostFrame {
    pub origin: [f64; 3],
    pub u: [f64; 3],
    pub v: [f64; 3],
}

/// Errors returned by [`picture_ghost_layout`] (OURS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiError {
    /// One or more components of `origin`, `u`, or `v` were NaN or infinite.
    NonFiniteFrame,
    /// Computing a quad corner overflowed to a non-finite coordinate.
    CoordinateOverflow,
}

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteFrame => write!(
                f,
                "picture ghost placement frame contains non-finite values"
            ),
            Self::CoordinateOverflow => write!(
                f,
                "picture ghost corner computation overflowed to non-finite coordinates"
            ),
        }
    }
}

impl std::error::Error for UiError {}

/// Immutable Picture ghost placement snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureGhostSnapshot {
    pub revision: u64,
    pub texture_status: TextureAvailability,
    pub corners: Vec<[f64; 3]>,
    pub triangle_indices: Vec<u32>,
    pub triangle_vertices: Vec<[f64; 3]>,
    pub triangle_uvs: Vec<[f64; 2]>,
    pub outline_endpoints: Vec<[f64; 3]>,
}

impl PictureGhostSnapshot {
    /// Returns `true` when there is no active preview geometry.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.corners.is_empty()
    }

    /// Returns `true` when the four-edge outline is available to draw.
    #[inline]
    pub fn has_outline(&self) -> bool {
        self.outline_endpoints.len() == OUTLINE_ENDPOINT_COUNT
    }

    /// Returns `true` only when geometry exists AND the host confirmed texture availability.
    #[inline]
    pub fn is_textured_ready(&self) -> bool {
        !self.is_empty() && self.texture_status == TextureAvailability::Available
    }

    /// Attach explicit host texture availability status to a non-empty snapshot.
    #[inline]
    pub fn with_texture_status(mut self, status: TextureAvailability) -> Self {
        if self.is_empty() {
            self.texture_status = TextureAvailability::NotApplicable;
        } else {
            self.texture_status = status;
        }
        self
    }
}

#[inline]
fn vec3_is_finite(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

/// Construct an empty Picture ghost snapshot (no active preview).
pub fn picture_ghost_empty(revision: u64) -> PictureGhostSnapshot {
    PictureGhostSnapshot {
        revision,
        texture_status: TextureAvailability::NotApplicable,
        corners: Vec::new(),
        triangle_indices: Vec::new(),
        triangle_vertices: Vec::new(),
        triangle_uvs: Vec::new(),
        outline_endpoints: Vec::new(),
    }
}

/// Compute the Picture ghost quad corners, triangle indices/vertices/UVs, and outline
/// endpoints from a world placement frame `(origin, u, v)`.
///
/// Refuses atomically with `UiError::NonFiniteFrame` or `UiError::CoordinateOverflow`
/// on any non-finite input or overflowed corner. Texture availability defaults to
/// `TextureAvailability::Unavailable` until confirmed by the host.
pub fn picture_ghost_layout(
    origin: [f64; 3],
    u: [f64; 3],
    v: [f64; 3],
    revision: u64,
) -> Result<PictureGhostSnapshot, UiError> {
    if !vec3_is_finite(origin) || !vec3_is_finite(u) || !vec3_is_finite(v) {
        return Err(UiError::NonFiniteFrame);
    }

    let c0 = origin;
    let c1 = [origin[0] + u[0], origin[1] + u[1], origin[2] + u[2]];
    let c2 = [
        origin[0] + u[0] + v[0],
        origin[1] + u[1] + v[1],
        origin[2] + u[2] + v[2],
    ];
    let c3 = [origin[0] + v[0], origin[1] + v[1], origin[2] + v[2]];

    if !vec3_is_finite(c0) || !vec3_is_finite(c1) || !vec3_is_finite(c2) || !vec3_is_finite(c3) {
        return Err(UiError::CoordinateOverflow);
    }

    let corners = vec![c0, c1, c2, c3];
    let triangle_indices = TRIANGLE_INDICES.to_vec();
    let triangle_vertices = vec![c0, c1, c2, c0, c2, c3];
    let triangle_uvs = vec![
        TRIANGLE_UVS[0],
        TRIANGLE_UVS[1],
        TRIANGLE_UVS[2],
        TRIANGLE_UVS[3],
        TRIANGLE_UVS[4],
        TRIANGLE_UVS[5],
    ];
    let outline_endpoints = vec![c0, c1, c1, c2, c2, c3, c3, c0];

    Ok(PictureGhostSnapshot {
        revision,
        texture_status: TextureAvailability::Unavailable,
        corners,
        triangle_indices,
        triangle_vertices,
        triangle_uvs,
        outline_endpoints,
    })
}

/// Build a Picture ghost snapshot from an optional placement frame and host texture status.
///
/// `None` yields a valid empty snapshot (not an error).
pub fn picture_ghost_snapshot(
    frame: Option<PictureGhostFrame>,
    texture_available: bool,
    revision: u64,
) -> Result<PictureGhostSnapshot, UiError> {
    let Some(frame) = frame else {
        return Ok(picture_ghost_empty(revision));
    };
    let status = if texture_available {
        TextureAvailability::Available
    } else {
        TextureAvailability::Unavailable
    };
    picture_ghost_layout(frame.origin, frame.u, frame.v, revision)
        .map(|snap| snap.with_texture_status(status))
}

/// C ABI input descriptor (88 bytes on 64-bit targets).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPictureGhostInput {
    pub origin: [f64; 3],
    pub u: [f64; 3],
    pub v: [f64; 3],
    pub revision: u64,
    pub flags: u32,
    pub reserved: u32,
}

/// C ABI output snapshot (584 bytes on 64-bit targets).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalPictureGhostSnapshot {
    pub revision: u64,
    pub has_preview: u32,
    pub texture_status: u32,
    pub corner_count: u32,
    pub triangle_index_count: u32,
    pub triangle_vertex_count: u32,
    pub outline_endpoint_count: u32,
    pub triangle_indices: [u32; TRIANGLE_INDEX_COUNT],
    pub corners: [[f64; 3]; CORNER_COUNT],
    pub triangle_vertices: [[f64; 3]; TRIANGLE_VERTEX_COUNT],
    pub triangle_uvs: [[f64; 2]; TRIANGLE_VERTEX_COUNT],
    pub outline_endpoints: [[f64; 3]; OUTLINE_ENDPOINT_COUNT],
}

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn byte_range<T>(ptr: *const T) -> Option<(usize, usize)> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(std::mem::size_of::<T>())?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_picture_ghost_abi() -> u32 {
    1
}

/// Compute a Picture ghost placement snapshot over the C ABI.
///
/// All pointer, alignment, size/capacity, overlap, and flag validations run
/// strictly before any output write. Short `output_bytes` returns
/// `STATUS_ERR_CAPACITY` (3) with zero writes to `output`. Non-finite inputs or
/// corner overflow return `STATUS_ERR_NONFINITE` (2) with zero writes to `output`.
///
/// # Safety
/// - `input` must be non-null, aligned, and readable for one initialized
///   `NarwhalPictureGhostInput`.
/// - `output` must be non-null, aligned, and writable for one
///   `NarwhalPictureGhostSnapshot` (may be uninitialized) when `output_bytes`
///   equals `sizeof(NarwhalPictureGhostSnapshot)`.
/// - `input` and `output` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_picture_ghost_layout(
    input: *const NarwhalPictureGhostInput,
    input_bytes: usize,
    output: *mut NarwhalPictureGhostSnapshot,
    output_bytes: usize,
) -> u32 {
    if input_bytes != std::mem::size_of::<NarwhalPictureGhostInput>() {
        return STATUS_ERR_ARG;
    }
    let expected_out = std::mem::size_of::<NarwhalPictureGhostSnapshot>();
    if output_bytes < expected_out {
        return STATUS_ERR_CAPACITY;
    }
    if output_bytes > expected_out {
        return STATUS_ERR_ARG;
    }
    let (Some(in_range), Some(out_range)) = (byte_range(input), byte_range(output)) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(in_range, out_range) {
        return STATUS_ERR_ARG;
    }

    let req = std::ptr::read(input);
    if (req.flags & !VALID_FLAGS) != 0 || req.reserved != 0 {
        return STATUS_ERR_ARG;
    }

    if (req.flags & FLAG_HAS_PREVIEW) == 0 {
        let empty = NarwhalPictureGhostSnapshot {
            revision: req.revision,
            has_preview: 0,
            texture_status: TEXTURE_STATUS_NOT_APPLICABLE,
            ..NarwhalPictureGhostSnapshot::default()
        };
        std::ptr::write(output, empty);
        return STATUS_OK;
    }

    let texture_available = (req.flags & FLAG_TEXTURE_AVAILABLE) != 0;
    let Ok(snap) = picture_ghost_snapshot(
        Some(PictureGhostFrame {
            origin: req.origin,
            u: req.u,
            v: req.v,
        }),
        texture_available,
        req.revision,
    ) else {
        return STATUS_ERR_NONFINITE;
    };

    let mut out = NarwhalPictureGhostSnapshot {
        revision: snap.revision,
        has_preview: 1,
        texture_status: snap.texture_status.to_abi(),
        corner_count: snap.corners.len().min(CORNER_COUNT) as u32,
        triangle_index_count: snap.triangle_indices.len().min(TRIANGLE_INDEX_COUNT) as u32,
        triangle_vertex_count: snap.triangle_vertices.len().min(TRIANGLE_VERTEX_COUNT) as u32,
        outline_endpoint_count: snap.outline_endpoints.len().min(OUTLINE_ENDPOINT_COUNT) as u32,
        ..NarwhalPictureGhostSnapshot::default()
    };

    for (dst, src) in out.corners.iter_mut().zip(snap.corners.iter()) {
        *dst = *src;
    }
    for (dst, src) in out
        .triangle_indices
        .iter_mut()
        .zip(snap.triangle_indices.iter())
    {
        *dst = *src;
    }
    for (dst, src) in out
        .triangle_vertices
        .iter_mut()
        .zip(snap.triangle_vertices.iter())
    {
        *dst = *src;
    }
    for (dst, src) in out.triangle_uvs.iter_mut().zip(snap.triangle_uvs.iter()) {
        *dst = *src;
    }
    for (dst, src) in out
        .outline_endpoints
        .iter_mut()
        .zip(snap.outline_endpoints.iter())
    {
        *dst = *src;
    }

    std::ptr::write(output, out);
    STATUS_OK
}
