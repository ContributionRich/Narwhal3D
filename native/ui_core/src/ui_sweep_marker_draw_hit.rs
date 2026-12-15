//! Revisioned UI sweep orientation marker geometry and hit-test snapshot (#828).
//!
//! Computes projected marker directions, shaft/arrowhead line segments, square
//! marker rects, label positions, and closed-circle hit circles once per
//! revision so drawing and click hit-testing consume the exact same snapshot.
//!
//! Source behavior preserved from `narwhal3d/ui.py` (`_sweep_direction_markers`,
//! `_draw_sweep_orientation_guides`, `_sweep_orientation_click`).
//! OURS: explicit revisioned snapshot store, fail-closed validation of non-finite
//! inputs / stale revisions / context mismatches / malformed UTF-8 / buffer
//! bounds, and zero-partial-write C ABI.

use crate::draw_list::{DrawList, DrawListError};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

pub const SWEEP_MARKER_ABI_VERSION: u32 = 1;

pub const MAX_HANDLES: usize = 65_536;
pub const MAX_GUIDES: usize = 65_536;
pub const MAX_LABELS_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LINE_VERTICES: usize = MAX_GUIDES * 6;

pub const GUIDE_FLAG_ANCHOR_VALID: u32 = 1 << 0;
pub const GUIDE_FLAG_TIP_VALID: u32 = 1 << 1;
const GUIDE_FLAGS_MASK: u32 = GUIDE_FLAG_ANCHOR_VALID | GUIDE_FLAG_TIP_VALID;

pub const ITEM_FLAG_HAS_DIRECTION: u32 = 1 << 0;

pub const MOD_SHIFT: u32 = 1 << 0;
pub const MOD_CTRL: u32 = 1 << 1;
const MOD_MASK: u32 = MOD_SHIFT | MOD_CTRL;

pub const HIT_KIND_NONE: u32 = 0;
pub const HIT_KIND_ONE: u32 = 1;
pub const HIT_KIND_OVERLAP: u32 = 2;
pub const HIT_KIND_MODIFIER_REFUSAL: u32 = 3;

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_STALE: u32 = 2;
pub const STATUS_ERR_BOUND: u32 = 3;
pub const STATUS_ERR_POISON: u32 = 4;
pub const STATUS_ERR_SHORT: u32 = 5;

const DIRECTION_EPSILON: f64 = 1e-6;
const SHAFT_LENGTH_PX: f64 = 24.0;
const ARROW_BACK_PX: f64 = 7.0;
const ARROW_WING_PX: f64 = 4.0;
const MARKER_HALF_SIZE_PX: f64 = 6.0;
const LABEL_OFFSET_PX: f64 = 9.0;
const LABEL_FONT_SIZE_PX: f64 = 13.0;
const HIT_RADIUS_PX: f64 = 12.0;

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedGuideInput {
    pub anchor: [f64; 2],
    pub anchor_valid: bool,
    pub tip: [f64; 2],
    pub tip_valid: bool,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SnapshotContext {
    pub pane_id: u64,
    pub command_id: u64,
    pub guides_revision: u64,
    pub view_revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SweepMarkerItem {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub dx: f64,
    pub dy: f64,
    pub has_direction: bool,
    pub shaft: Option<[[f64; 2]; 2]>,
    pub arrowheads: Option<[[[f64; 2]; 2]; 2]>,
    pub rect: [f64; 4],
    pub text_pos: [f64; 2],
    pub text_size: f64,
    pub hit_radius: f64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarkerSnapshot {
    pub revision: u64,
    pub context: SnapshotContext,
    pub scale: f64,
    pub markers: Vec<SweepMarkerItem>,
    pub line_vertices: Vec<[f64; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerHit {
    None,
    One(usize),
    Overlap,
    ModifierRefusal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiError {
    InvalidScale,
    NonFinite,
    InvalidModifiers,
    UnknownHandle,
    StaleRevision,
    ContextMismatch,
    CapacityExceeded,
    InvalidUtf8,
    InvalidArgument,
    BufferTooSmall,
    Poisoned,
    DrawListFailed,
}

impl From<DrawListError> for UiError {
    fn from(_: DrawListError) -> Self {
        UiError::DrawListFailed
    }
}

impl MarkerSnapshot {
    /// Emit this snapshot's lines, marker rects, and UTF-8 labels into a `DrawList`.
    pub fn to_draw_list(
        &self,
        width: u32,
        height: u32,
        stage: u32,
        font: u32,
        color: [f64; 4],
    ) -> Result<DrawList, UiError> {
        let mut dl = DrawList::new(width, height, stage)?;
        if !self.line_vertices.is_empty() {
            let mut flat = Vec::with_capacity(self.line_vertices.len() * 2);
            for &[vx, vy] in &self.line_vertices {
                flat.push(vx as f32);
                flat.push(vy as f32);
            }
            dl.lines(&flat, color)?;
        }
        for m in &self.markers {
            dl.rect(m.rect, color)?;
            dl.text(
                m.text_pos[0],
                m.text_pos[1],
                m.text_size,
                font,
                color,
                m.label.as_bytes(),
            )?;
        }
        Ok(dl)
    }
}

fn validate_scale(scale: f64) -> Result<(), UiError> {
    if !scale.is_finite() {
        return Err(UiError::NonFinite);
    }
    if scale <= 0.0 {
        return Err(UiError::InvalidScale);
    }
    Ok(())
}

fn build_snapshot(
    guides: &[ProjectedGuideInput],
    scale: f64,
    context: SnapshotContext,
    revision: u64,
) -> Result<MarkerSnapshot, UiError> {
    validate_scale(scale)?;
    if guides.len() > MAX_GUIDES {
        return Err(UiError::CapacityExceeded);
    }
    let mut total_label_bytes: usize = 0;
    for g in guides {
        if g.anchor_valid && (!g.anchor[0].is_finite() || !g.anchor[1].is_finite()) {
            return Err(UiError::NonFinite);
        }
        if g.tip_valid && (!g.tip[0].is_finite() || !g.tip[1].is_finite()) {
            return Err(UiError::NonFinite);
        }
        total_label_bytes = total_label_bytes
            .checked_add(g.label.len())
            .ok_or(UiError::CapacityExceeded)?;
        if total_label_bytes > MAX_LABELS_BYTES {
            return Err(UiError::CapacityExceeded);
        }
    }

    let mut markers = Vec::with_capacity(guides.len());
    let mut line_vertices = Vec::new();
    let half = MARKER_HALF_SIZE_PX * scale;
    let label_off = LABEL_OFFSET_PX * scale;
    let text_size = LABEL_FONT_SIZE_PX * scale;
    let hit_radius = HIT_RADIUS_PX * scale;
    if !half.is_finite()
        || !label_off.is_finite()
        || !text_size.is_finite()
        || !hit_radius.is_finite()
        || !(hit_radius * hit_radius).is_finite()
    {
        return Err(UiError::NonFinite);
    }

    for (index, g) in guides.iter().enumerate() {
        if !g.anchor_valid {
            continue;
        }
        let x = g.anchor[0];
        let y = g.anchor[1];
        let (dx, dy) = if g.tip_valid {
            let rx = g.tip[0] - x;
            let ry = g.tip[1] - y;
            let len = rx.hypot(ry);
            if !len.is_finite() {
                return Err(UiError::NonFinite);
            }
            if len > DIRECTION_EPSILON {
                (rx / len, ry / len)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };
        let has_direction = dx != 0.0 || dy != 0.0;
        let (shaft, arrowheads) = if has_direction {
            let tx = x + SHAFT_LENGTH_PX * scale * dx;
            let ty = y + SHAFT_LENGTH_PX * scale * dy;
            let a1x = tx - ARROW_BACK_PX * scale * dx - ARROW_WING_PX * scale * dy;
            let a1y = ty - ARROW_BACK_PX * scale * dy + ARROW_WING_PX * scale * dx;
            let a2x = tx - ARROW_BACK_PX * scale * dx + ARROW_WING_PX * scale * dy;
            let a2y = ty - ARROW_BACK_PX * scale * dy - ARROW_WING_PX * scale * dx;
            if !tx.is_finite()
                || !ty.is_finite()
                || !a1x.is_finite()
                || !a1y.is_finite()
                || !a2x.is_finite()
                || !a2y.is_finite()
            {
                return Err(UiError::NonFinite);
            }
            line_vertices.extend_from_slice(&[
                [x, y],
                [tx, ty],
                [tx, ty],
                [a1x, a1y],
                [tx, ty],
                [a2x, a2y],
            ]);
            (
                Some([[x, y], [tx, ty]]),
                Some([[[tx, ty], [a1x, a1y]], [[tx, ty], [a2x, a2y]]]),
            )
        } else {
            (None, None)
        };
        let rect = [x - half, y - half, x + half, y + half];
        let text_pos = [x + label_off, y + label_off];
        if !rect.iter().all(|v| v.is_finite()) || !text_pos.iter().all(|v| v.is_finite()) {
            return Err(UiError::NonFinite);
        }
        markers.push(SweepMarkerItem {
            index,
            x,
            y,
            dx,
            dy,
            has_direction,
            shaft,
            arrowheads,
            rect,
            text_pos,
            text_size,
            hit_radius,
            label: g.label.clone(),
        });
    }

    Ok(MarkerSnapshot {
        revision,
        context,
        scale,
        markers,
        line_vertices,
    })
}

/// Pure function to build a revisioned marker snapshot (revision = 1).
pub fn sweep_marker_snapshot(
    projected_anchor_tip_with_validity: &[ProjectedGuideInput],
    scale: f64,
    pane_id: u64,
    command_id: u64,
    guides_revision: u64,
    view_revision: u64,
) -> Result<MarkerSnapshot, UiError> {
    let context = SnapshotContext {
        pane_id,
        command_id,
        guides_revision,
        view_revision,
    };
    build_snapshot(projected_anchor_tip_with_validity, scale, context, 1)
}

/// Classify a click against a specific `MarkerSnapshot` and expected `snapshot_revision`.
pub fn marker_hit(
    snapshot: &MarkerSnapshot,
    snapshot_revision: u64,
    pointer: [f64; 2],
    modifiers: u32,
) -> Result<MarkerHit, UiError> {
    if snapshot.revision == 0 || snapshot.revision != snapshot_revision {
        return Err(UiError::StaleRevision);
    }
    if !pointer[0].is_finite() || !pointer[1].is_finite() {
        return Err(UiError::NonFinite);
    }
    if modifiers & !MOD_MASK != 0 {
        return Err(UiError::InvalidModifiers);
    }
    if modifiers & (MOD_SHIFT | MOD_CTRL) != 0 {
        return Ok(MarkerHit::ModifierRefusal);
    }
    let rx = pointer[0];
    let ry = pointer[1];
    let mut hits: Vec<usize> = Vec::new();
    for m in &snapshot.markers {
        let dx = m.x - rx;
        let dy = m.y - ry;
        let dist_sq = dx * dx + dy * dy;
        let radius_sq = m.hit_radius * m.hit_radius;
        if dist_sq.is_finite() && radius_sq.is_finite() && dist_sq <= radius_sq {
            hits.push(m.index);
        }
    }
    match hits.as_slice() {
        [] => Ok(MarkerHit::None),
        [only] => Ok(MarkerHit::One(*only)),
        _ => Ok(MarkerHit::Overlap),
    }
}

/// Revisioned snapshot store for one viewport/controller handle.
#[derive(Default, Clone, Debug)]
pub struct SweepMarkerStore {
    next_revision: u64,
    current: Option<MarkerSnapshot>,
}

impl SweepMarkerStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> Option<&MarkerSnapshot> {
        self.current.as_ref()
    }

    pub fn clear(&mut self) {
        self.current = None;
    }

    /// Build and commit a new snapshot. Empty guides clear the cache and return
    /// an empty snapshot with `revision == 0`. On error, the store is untouched.
    pub fn sweep_marker_snapshot(
        &mut self,
        projected_anchor_tip_with_validity: &[ProjectedGuideInput],
        scale: f64,
        pane_id: u64,
        command_id: u64,
        guides_revision: u64,
        view_revision: u64,
    ) -> Result<MarkerSnapshot, UiError> {
        let context = SnapshotContext {
            pane_id,
            command_id,
            guides_revision,
            view_revision,
        };
        if projected_anchor_tip_with_validity.is_empty() {
            validate_scale(scale)?;
            self.current = None;
            return Ok(MarkerSnapshot {
                revision: 0,
                context,
                scale,
                markers: Vec::new(),
                line_vertices: Vec::new(),
            });
        }
        let next_rev = self
            .next_revision
            .checked_add(1)
            .ok_or(UiError::CapacityExceeded)?;
        let snapshot =
            build_snapshot(projected_anchor_tip_with_validity, scale, context, next_rev)?;
        self.next_revision = next_rev;
        self.current = Some(snapshot.clone());
        Ok(snapshot)
    }

    /// Hit-test against the currently stored snapshot by revision alone.
    pub fn marker_hit(
        &self,
        snapshot_revision: u64,
        pointer: [f64; 2],
        modifiers: u32,
    ) -> Result<MarkerHit, UiError> {
        let current = self.current.as_ref().ok_or(UiError::StaleRevision)?;
        marker_hit(current, snapshot_revision, pointer, modifiers)
    }

    /// Hit-test requiring both matching revision AND matching pane/command/guides/view context.
    #[allow(clippy::too_many_arguments)]
    pub fn marker_hit_checked(
        &self,
        snapshot_revision: u64,
        pane_id: u64,
        command_id: u64,
        guides_revision: u64,
        view_revision: u64,
        pointer: [f64; 2],
        modifiers: u32,
    ) -> Result<MarkerHit, UiError> {
        let current = self.current.as_ref().ok_or(UiError::StaleRevision)?;
        if current.revision == 0 || current.revision != snapshot_revision {
            return Err(UiError::StaleRevision);
        }
        let expected = SnapshotContext {
            pane_id,
            command_id,
            guides_revision,
            view_revision,
        };
        if current.context != expected {
            return Err(UiError::ContextMismatch);
        }
        marker_hit(current, snapshot_revision, pointer, modifiers)
    }
}

// ============================================================================
// C ABI
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NarwhalSweepMarkerRequest {
    pub scale: f64,
    pub pane_id: u64,
    pub command_id: u64,
    pub guides_revision: u64,
    pub view_revision: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NarwhalSweepMarkerGuideInput {
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub tip_x: f64,
    pub tip_y: f64,
    pub label_off: u32,
    pub label_len: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NarwhalSweepMarkerReply {
    pub revision: u64,
    pub marker_count: u64,
    pub line_vertex_count: u64,
    pub labels_byte_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NarwhalSweepMarkerDrawItem {
    pub index: u64,
    pub x: f64,
    pub y: f64,
    pub dx: f64,
    pub dy: f64,
    pub rect: [f64; 4],
    pub text_x: f64,
    pub text_y: f64,
    pub text_size: f64,
    pub hit_radius: f64,
    pub label_off: u32,
    pub label_len: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NarwhalSweepMarkerHitRequest {
    pub snapshot_revision: u64,
    pub pane_id: u64,
    pub command_id: u64,
    pub guides_revision: u64,
    pub view_revision: u64,
    pub pointer_x: f64,
    pub pointer_y: f64,
    pub modifiers: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NarwhalSweepMarkerHitReply {
    pub kind: u32,
    pub reserved: u32,
    pub index: u64,
}

#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<u64, SweepMarkerStore>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(Default::default)
}

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn any_output_overlaps(inputs: &[(usize, usize)], outputs: &[(usize, usize)]) -> bool {
    for (i, &out) in outputs.iter().enumerate() {
        for &inp in inputs {
            if ranges_overlap(out, inp) {
                return true;
            }
        }
        for &other in &outputs[i + 1..] {
            if ranges_overlap(out, other) {
                return true;
            }
        }
    }
    false
}

#[no_mangle]
pub extern "C" fn narwhal_ui_sweep_marker_abi() -> u32 {
    SWEEP_MARKER_ABI_VERSION
}

/// Create a revisioned sweep-marker snapshot handle.
///
/// # Safety
/// `out_handle` must be non-null, aligned, and writable for one `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_sweep_marker_create(out_handle: *mut u64) -> u32 {
    if !raw_span_is_valid(out_handle, 1) {
        return STATUS_ERR_ARG;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.len() >= MAX_HANDLES {
        return STATUS_ERR_BOUND;
    }
    let Some(id) = reg.next.checked_add(1) else {
        return STATUS_ERR_BOUND;
    };
    reg.next = id;
    reg.entries.insert(id, SweepMarkerStore::new());
    out_handle.write(id);
    STATUS_OK
}

/// Destroy a sweep-marker snapshot handle.
#[no_mangle]
pub extern "C" fn narwhal_ui_sweep_marker_destroy(handle: u64) -> u32 {
    if handle == 0 {
        return STATUS_ERR_STALE;
    }
    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.remove(&handle).is_some() {
        STATUS_OK
    } else {
        STATUS_ERR_STALE
    }
}

/// Build and publish a revisioned sweep-marker draw & hit snapshot.
///
/// Validates all pointers, alignments, struct byte sizes, bounds, and buffer
/// overlaps before reading or writing any memory. If any output capacity is
/// insufficient, writes required counts to `*out_reply` with `revision = 0`,
/// leaves all output arrays untouched, does not mutate the handle's stored
/// snapshot, and returns `STATUS_ERR_SHORT` (5).
///
/// # Safety
/// - `request` must be non-null, aligned, and readable for one `NarwhalSweepMarkerRequest`.
/// - `out_reply` must be non-null, aligned, and writable for one `NarwhalSweepMarkerReply`.
/// - Non-empty input/output buffers must be non-null, aligned, and valid for their counts.
/// - Output buffers must be pairwise disjoint and disjoint from all input buffers.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_ui_sweep_marker_snapshot(
    handle: u64,
    request: *const NarwhalSweepMarkerRequest,
    request_bytes: usize,
    guides: *const NarwhalSweepMarkerGuideInput,
    guide_count: usize,
    labels_utf8: *const u8,
    labels_len: usize,
    out_reply: *mut NarwhalSweepMarkerReply,
    reply_bytes: usize,
    out_markers: *mut NarwhalSweepMarkerDrawItem,
    marker_capacity: usize,
    out_lines: *mut f64,
    line_vertex_capacity: usize,
    out_labels_utf8: *mut u8,
    out_labels_capacity: usize,
) -> u32 {
    if request_bytes != std::mem::size_of::<NarwhalSweepMarkerRequest>()
        || reply_bytes != std::mem::size_of::<NarwhalSweepMarkerReply>()
        || !raw_span_is_valid(request, 1)
        || !raw_span_is_valid(out_reply, 1)
    {
        return STATUS_ERR_ARG;
    }
    if guide_count > MAX_GUIDES
        || labels_len > MAX_LABELS_BYTES
        || marker_capacity > MAX_GUIDES
        || line_vertex_capacity > MAX_LINE_VERTICES
        || out_labels_capacity > MAX_LABELS_BYTES
    {
        return STATUS_ERR_BOUND;
    }
    let Some(line_f64_capacity) = line_vertex_capacity.checked_mul(2) else {
        return STATUS_ERR_BOUND;
    };
    if !raw_span_is_valid(guides, guide_count)
        || !raw_span_is_valid(labels_utf8, labels_len)
        || !raw_span_is_valid(out_markers, marker_capacity)
        || !raw_span_is_valid(out_lines, line_f64_capacity)
        || !raw_span_is_valid(out_labels_utf8, out_labels_capacity)
    {
        return STATUS_ERR_ARG;
    }
    let (
        Some(r_req),
        Some(r_guides),
        Some(r_labels),
        Some(r_reply),
        Some(r_markers),
        Some(r_lines),
        Some(r_out_labels),
    ) = (
        byte_range(request, 1),
        byte_range(guides, guide_count),
        byte_range(labels_utf8, labels_len),
        byte_range(out_reply, 1),
        byte_range(out_markers, marker_capacity),
        byte_range(out_lines, line_f64_capacity),
        byte_range(out_labels_utf8, out_labels_capacity),
    )
    else {
        return STATUS_ERR_ARG;
    };
    if any_output_overlaps(
        &[r_req, r_guides, r_labels],
        &[r_reply, r_markers, r_lines, r_out_labels],
    ) {
        return STATUS_ERR_ARG;
    }
    if handle == 0 {
        return STATUS_ERR_STALE;
    }

    let req = *request;
    if validate_scale(req.scale).is_err() {
        return STATUS_ERR_ARG;
    }

    let raw_guides = if guide_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(guides, guide_count)
    };
    let raw_labels = if labels_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(labels_utf8, labels_len)
    };

    let mut parsed_guides = Vec::with_capacity(guide_count);
    for g in raw_guides {
        if g.reserved != 0 || (g.flags & !GUIDE_FLAGS_MASK) != 0 {
            return STATUS_ERR_ARG;
        }
        let off = g.label_off as usize;
        let len = g.label_len as usize;
        let Some(end) = off.checked_add(len) else {
            return STATUS_ERR_ARG;
        };
        if end > raw_labels.len() {
            return STATUS_ERR_ARG;
        }
        let Ok(label_str) = std::str::from_utf8(&raw_labels[off..end]) else {
            return STATUS_ERR_ARG;
        };
        parsed_guides.push(ProjectedGuideInput {
            anchor: [g.anchor_x, g.anchor_y],
            anchor_valid: (g.flags & GUIDE_FLAG_ANCHOR_VALID) != 0,
            tip: [g.tip_x, g.tip_y],
            tip_valid: (g.flags & GUIDE_FLAG_TIP_VALID) != 0,
            label: label_str.to_string(),
        });
    }

    let Ok(mut reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    let Some(store) = reg.entries.get_mut(&handle) else {
        return STATUS_ERR_STALE;
    };

    let context = SnapshotContext {
        pane_id: req.pane_id,
        command_id: req.command_id,
        guides_revision: req.guides_revision,
        view_revision: req.view_revision,
    };

    if parsed_guides.is_empty() {
        store.clear();
        out_reply.write(NarwhalSweepMarkerReply {
            revision: 0,
            marker_count: 0,
            line_vertex_count: 0,
            labels_byte_len: 0,
        });
        return STATUS_OK;
    }

    let Some(next_rev) = store.next_revision.checked_add(1) else {
        return STATUS_ERR_BOUND;
    };
    let snapshot = match build_snapshot(&parsed_guides, req.scale, context, next_rev) {
        Ok(s) => s,
        Err(UiError::CapacityExceeded) => return STATUS_ERR_BOUND,
        Err(_) => return STATUS_ERR_ARG,
    };

    let needed_markers = snapshot.markers.len();
    let needed_line_vertices = snapshot.line_vertices.len();
    let mut needed_labels_bytes: usize = 0;
    for m in &snapshot.markers {
        let Some(next) = needed_labels_bytes.checked_add(m.label.len()) else {
            return STATUS_ERR_BOUND;
        };
        needed_labels_bytes = next;
    }
    if needed_labels_bytes > u32::MAX as usize {
        return STATUS_ERR_BOUND;
    }

    if marker_capacity < needed_markers
        || line_vertex_capacity < needed_line_vertices
        || out_labels_capacity < needed_labels_bytes
    {
        out_reply.write(NarwhalSweepMarkerReply {
            revision: 0,
            marker_count: needed_markers as u64,
            line_vertex_count: needed_line_vertices as u64,
            labels_byte_len: needed_labels_bytes as u64,
        });
        return STATUS_ERR_SHORT;
    }

    // All capacities validated: commit snapshot and write outputs atomically.
    let mut label_cursor: usize = 0;
    for (i, m) in snapshot.markers.iter().enumerate() {
        let lb = m.label.as_bytes();
        if !lb.is_empty() {
            std::ptr::copy_nonoverlapping(lb.as_ptr(), out_labels_utf8.add(label_cursor), lb.len());
        }
        let item = NarwhalSweepMarkerDrawItem {
            index: m.index as u64,
            x: m.x,
            y: m.y,
            dx: m.dx,
            dy: m.dy,
            rect: m.rect,
            text_x: m.text_pos[0],
            text_y: m.text_pos[1],
            text_size: m.text_size,
            hit_radius: m.hit_radius,
            label_off: label_cursor as u32,
            label_len: lb.len() as u32,
            flags: if m.has_direction {
                ITEM_FLAG_HAS_DIRECTION
            } else {
                0
            },
            reserved: 0,
        };
        out_markers.add(i).write(item);
        label_cursor += lb.len();
    }
    for (i, &[vx, vy]) in snapshot.line_vertices.iter().enumerate() {
        out_lines.add(i * 2).write(vx);
        out_lines.add(i * 2 + 1).write(vy);
    }

    store.next_revision = next_rev;
    store.current = Some(snapshot);

    out_reply.write(NarwhalSweepMarkerReply {
        revision: next_rev,
        marker_count: needed_markers as u64,
        line_vertex_count: needed_line_vertices as u64,
        labels_byte_len: needed_labels_bytes as u64,
    });
    STATUS_OK
}

/// Hit-test a pointer click against the handle's current revisioned snapshot.
///
/// # Safety
/// - `request` must be non-null, aligned, and readable for one `NarwhalSweepMarkerHitRequest`.
/// - `out_reply` must be non-null, aligned, and writable for one `NarwhalSweepMarkerHitReply`.
/// - `request` and `out_reply` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_sweep_marker_hit(
    handle: u64,
    request: *const NarwhalSweepMarkerHitRequest,
    request_bytes: usize,
    out_reply: *mut NarwhalSweepMarkerHitReply,
    reply_bytes: usize,
) -> u32 {
    if request_bytes != std::mem::size_of::<NarwhalSweepMarkerHitRequest>()
        || reply_bytes != std::mem::size_of::<NarwhalSweepMarkerHitReply>()
        || !raw_span_is_valid(request, 1)
        || !raw_span_is_valid(out_reply, 1)
    {
        return STATUS_ERR_ARG;
    }
    let (Some(r_req), Some(r_reply)) = (byte_range(request, 1), byte_range(out_reply, 1)) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(r_req, r_reply) {
        return STATUS_ERR_ARG;
    }
    if handle == 0 {
        return STATUS_ERR_STALE;
    }
    let req = *request;
    if req.reserved != 0
        || (req.modifiers & !MOD_MASK) != 0
        || !req.pointer_x.is_finite()
        || !req.pointer_y.is_finite()
    {
        return STATUS_ERR_ARG;
    }

    let Ok(reg) = registry().lock() else {
        return STATUS_ERR_POISON;
    };
    let Some(store) = reg.entries.get(&handle) else {
        return STATUS_ERR_STALE;
    };

    match store.marker_hit_checked(
        req.snapshot_revision,
        req.pane_id,
        req.command_id,
        req.guides_revision,
        req.view_revision,
        [req.pointer_x, req.pointer_y],
        req.modifiers,
    ) {
        Ok(hit) => {
            let reply = match hit {
                MarkerHit::None => NarwhalSweepMarkerHitReply {
                    kind: HIT_KIND_NONE,
                    reserved: 0,
                    index: 0,
                },
                MarkerHit::One(idx) => NarwhalSweepMarkerHitReply {
                    kind: HIT_KIND_ONE,
                    reserved: 0,
                    index: idx as u64,
                },
                MarkerHit::Overlap => NarwhalSweepMarkerHitReply {
                    kind: HIT_KIND_OVERLAP,
                    reserved: 0,
                    index: 0,
                },
                MarkerHit::ModifierRefusal => NarwhalSweepMarkerHitReply {
                    kind: HIT_KIND_MODIFIER_REFUSAL,
                    reserved: 0,
                    index: 0,
                },
            };
            out_reply.write(reply);
            STATUS_OK
        }
        Err(UiError::StaleRevision | UiError::ContextMismatch | UiError::UnknownHandle) => {
            STATUS_ERR_STALE
        }
        Err(_) => STATUS_ERR_ARG,
    }
}
