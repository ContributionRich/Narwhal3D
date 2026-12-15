//! Rust UI grip visibility model: automatic selection, suppression and marker
//! classification (#825).
//!
//! GPL-3.0-or-later.
//!
//! Preserves the viewport grip visibility semantics from `narwhal3d/ui.py`
//! (`effective_points_on`, `_cp_rows` visible-grip pruning, and `draw_point_markers`
//! print-pane suppression + marker class assignment):
//! - Automatic control-point display applies **only** when exactly one object is
//!   selected (`selection_ids.len() == 1`, deduplicated).
//! - Explicit `PointsOn` IDs remain shown regardless of selection count.
//! - Suppressing an auto-shown object (`PointsOff`) hides it while the selection
//!   remains unchanged; changing the selection resets suppression so re-selecting
//!   the object restores automatic display.
//! - Selected grips whose owning object is no longer shown are pruned so hidden
//!   grips cannot remain active drag targets.
//! - When `pane == print_pane` (both present), point marker jobs are suppressed
//!   in that pane only.
//! - Otherwise, document point rows receive `MarkerClass::DefaultPoint`
//!   (`pointdisplay::Style::RoundControlPoint`, code 4), ordinary control-point
//!   rows receive `MarkerClass::ControlPoint` (`Style::ControlPoint`, code 1),
//!   and selected control-point rows receive `MarkerClass::ActiveControlPoint`
//!   (`Style::ActivePoint`, code 2).
//!
//! `OURS` policy (explicit native boundary contracts):
//! - Monotonic non-decreasing `revision` per `GripVisibilityState`; a lower
//!   revision is rejected with `UiError::StaleRevision` without mutating state.
//! - Bounded collection sizes (`MAX_ITEMS = 1_048_576`) and bounded live handles
//!   (`MAX_HANDLES = 65_536`).
//! - Strict C ABI validation of pointer non-nullness, alignment, struct sizes,
//!   reserved fields, flag masks, capacity bounds, and pairwise non-overlap.
//!   Short output capacity returns `STATUS_ERR_SHORT` with required lengths in
//!   `*out`, leaving all output arrays untouched and state unmutated.
//! - Object IDs are opaque `u64` values independent of display labels (including
//!   non-ASCII UTF-8 such as `"曲線 λ"`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};

/// Opaque object identifier independent of display labels.
pub type ObjectId = u64;

/// Opaque viewport pane identifier.
pub type PaneId = u64;

/// `OURS` upper bound on any input/output list length in one update call.
pub const MAX_ITEMS: usize = 1_048_576;

/// `OURS` upper bound on concurrently live C ABI handles.
pub const MAX_HANDLES: usize = 65_536;

/// C ABI status codes.
pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_STALE: u32 = 2;
pub const STATUS_ERR_SHORT: u32 = 3;
pub const STATUS_ERR_BOUND: u32 = 4;
pub const STATUS_ERR_POISON: u32 = 5;

/// `NarwhalGripVisibilityRequest::flags` bitmask values.
pub const FLAG_HAS_PANE: u32 = 1 << 0;
pub const FLAG_HAS_PRINT_PANE: u32 = 1 << 1;
pub const FLAG_SEED_PREV_SELECTION: u32 = 1 << 2;
const VALID_FLAGS: u32 = FLAG_HAS_PANE | FLAG_HAS_PRINT_PANE | FLAG_SEED_PREV_SELECTION;

/// `NarwhalPointRowInput::kind` discriminants.
pub const ROW_KIND_DOCUMENT_POINT: u32 = 0;
pub const ROW_KIND_CONTROL_POINT: u32 = 1;

/// Identifies one control-point grip on a document object.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GripKey {
    pub object_id: ObjectId,
    pub grip_index: u32,
    pub reserved: u32,
}

impl GripKey {
    /// Construct a grip key with `reserved = 0`.
    #[inline]
    pub const fn new(object_id: ObjectId, grip_index: u32) -> Self {
        Self {
            object_id,
            grip_index,
            reserved: 0,
        }
    }
}

/// Marker classification assigned to each host-supplied point row.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkerClass {
    /// Document point object (`pure_core::pointdisplay::Style::RoundControlPoint`).
    DefaultPoint = 0,
    /// Ordinary control point grip (`pure_core::pointdisplay::Style::ControlPoint`).
    ControlPoint = 1,
    /// Selected / active control point grip (`pure_core::pointdisplay::Style::ActivePoint`).
    ActiveControlPoint = 2,
}

impl MarkerClass {
    /// Matching numeric discriminant in `pure_core::pointdisplay::Style`.
    #[inline]
    pub const fn pointdisplay_style_code(self) -> u32 {
        match self {
            Self::DefaultPoint => 4,       // Style::RoundControlPoint
            Self::ControlPoint => 1,       // Style::ControlPoint
            Self::ActiveControlPoint => 2, // Style::ActivePoint
        }
    }
}

/// Host-supplied point row to classify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointRowInput {
    DocumentPoint,
    ControlPoint(GripKey),
}

/// Explicit error values returned by `GripVisibilityState` (`OURS` policy).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiError {
    StaleRevision {
        provided: u64,
        current: u64,
    },
    BoundExceeded {
        field: &'static str,
        len: usize,
        max: usize,
    },
    InvalidVariant {
        field: &'static str,
        value: u32,
    },
    NonZeroReserved {
        field: &'static str,
        value: u32,
    },
}

/// Computed visibility and marker-classification plan for one frame/redraw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GripPlan {
    pub revision: u64,
    pub shown_ids: Vec<ObjectId>,
    pub suppressed_ids: Vec<ObjectId>,
    pub retained_selected_grips: Vec<GripKey>,
    pub print_pane_suppressed: bool,
    pub row_classes: Vec<MarkerClass>,
}

impl GripPlan {
    /// Classify host-supplied point rows against this plan.
    ///
    /// When `self.print_pane_suppressed` is `true`, returns an empty `Vec`
    /// because all point-marker draw jobs are suppressed in the print pane.
    pub fn classify_rows(&self, rows: &[PointRowInput]) -> Result<Vec<MarkerClass>, UiError> {
        if rows.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "rows",
                len: rows.len(),
                max: MAX_ITEMS,
            });
        }
        if self.print_pane_suppressed {
            return Ok(Vec::new());
        }
        let retained: BTreeSet<GripKey> = self.retained_selected_grips.iter().copied().collect();
        let mut classes = Vec::with_capacity(rows.len());
        for row in rows {
            let cls = match *row {
                PointRowInput::DocumentPoint => MarkerClass::DefaultPoint,
                PointRowInput::ControlPoint(key) => {
                    if key.reserved != 0 {
                        return Err(UiError::NonZeroReserved {
                            field: "row.grip.reserved",
                            value: key.reserved,
                        });
                    }
                    if retained.contains(&key) {
                        MarkerClass::ActiveControlPoint
                    } else {
                        MarkerClass::ControlPoint
                    }
                }
            };
            classes.push(cls);
        }
        Ok(classes)
    }
}

/// Persistent per-session grip visibility state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GripVisibilityState {
    last_selection: BTreeSet<ObjectId>,
    suppressed: BTreeSet<ObjectId>,
    last_revision: Option<u64>,
}

impl GripVisibilityState {
    /// Create a fresh visibility state with empty selection and suppression.
    pub fn new() -> Self {
        Self::default()
    }

    /// Last committed revision, if any.
    pub fn last_revision(&self) -> Option<u64> {
        self.last_revision
    }

    /// Last observed selection set.
    pub fn last_selection(&self) -> &BTreeSet<ObjectId> {
        &self.last_selection
    }

    /// Current auto-grip suppression set.
    pub fn suppressed(&self) -> &BTreeSet<ObjectId> {
        &self.suppressed
    }

    /// Synchronize the stored previous selection stamp from a host that also
    /// mutates selection/suppression outside `update` (e.g. `set_points_on`).
    pub fn seed_previous_selection(&mut self, prev_selection: &[ObjectId]) -> Result<(), UiError> {
        if prev_selection.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "prev_selection",
                len: prev_selection.len(),
                max: MAX_ITEMS,
            });
        }
        self.last_selection = prev_selection.iter().copied().collect();
        Ok(())
    }

    /// Evaluate grip visibility, suppression reset, selected-grip pruning, and
    /// print-pane suppression without row classification.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        selection_ids: &[ObjectId],
        explicit_ids: &[ObjectId],
        suppressed_ids: &[ObjectId],
        selected_grips: &[GripKey],
        pane: Option<PaneId>,
        print_pane: Option<PaneId>,
        revision: u64,
    ) -> Result<GripPlan, UiError> {
        self.update_with_rows(
            selection_ids,
            explicit_ids,
            suppressed_ids,
            selected_grips,
            &[],
            pane,
            print_pane,
            revision,
        )
    }

    /// Evaluate grip visibility, suppression reset, selected-grip pruning,
    /// print-pane suppression, and per-row marker classification atomically.
    ///
    /// On error, `self` is left completely unchanged.
    #[allow(clippy::too_many_arguments)]
    pub fn update_with_rows(
        &mut self,
        selection_ids: &[ObjectId],
        explicit_ids: &[ObjectId],
        suppressed_ids: &[ObjectId],
        selected_grips: &[GripKey],
        rows: &[PointRowInput],
        pane: Option<PaneId>,
        print_pane: Option<PaneId>,
        revision: u64,
    ) -> Result<GripPlan, UiError> {
        if selection_ids.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "selection_ids",
                len: selection_ids.len(),
                max: MAX_ITEMS,
            });
        }
        if explicit_ids.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "explicit_ids",
                len: explicit_ids.len(),
                max: MAX_ITEMS,
            });
        }
        if suppressed_ids.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "suppressed_ids",
                len: suppressed_ids.len(),
                max: MAX_ITEMS,
            });
        }
        if selected_grips.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "selected_grips",
                len: selected_grips.len(),
                max: MAX_ITEMS,
            });
        }
        if rows.len() > MAX_ITEMS {
            return Err(UiError::BoundExceeded {
                field: "rows",
                len: rows.len(),
                max: MAX_ITEMS,
            });
        }
        if let Some(prev) = self.last_revision {
            if revision < prev {
                return Err(UiError::StaleRevision {
                    provided: revision,
                    current: prev,
                });
            }
        }
        for g in selected_grips {
            if g.reserved != 0 {
                return Err(UiError::NonZeroReserved {
                    field: "selected_grips.reserved",
                    value: g.reserved,
                });
            }
        }

        let sel_set: BTreeSet<ObjectId> = selection_ids.iter().copied().collect();
        let mut shown_set: BTreeSet<ObjectId> = explicit_ids.iter().copied().collect();

        // Suppression expires whenever the selection set changes.
        let next_suppressed: BTreeSet<ObjectId> = if sel_set != self.last_selection {
            BTreeSet::new()
        } else {
            suppressed_ids.iter().copied().collect()
        };

        // Automatic control-point display applies ONLY to an exactly-one selection.
        if sel_set.len() == 1 {
            for &id in &sel_set {
                if !next_suppressed.contains(&id) {
                    shown_set.insert(id);
                }
            }
        }

        // Retain only selected grips whose owning object is currently shown.
        let retained_set: BTreeSet<GripKey> = selected_grips
            .iter()
            .copied()
            .filter(|g| shown_set.contains(&g.object_id))
            .collect();

        let print_pane_suppressed = matches!((pane, print_pane), (Some(p), Some(pp)) if p == pp);

        let mut plan = GripPlan {
            revision,
            shown_ids: shown_set.into_iter().collect(),
            suppressed_ids: next_suppressed.iter().copied().collect(),
            retained_selected_grips: retained_set.into_iter().collect(),
            print_pane_suppressed,
            row_classes: Vec::new(),
        };
        plan.row_classes = plan.classify_rows(rows)?;

        // Commit state only after all validation and classification succeed.
        self.last_selection = sel_set;
        self.suppressed = next_suppressed;
        self.last_revision = Some(revision);

        Ok(plan)
    }
}

// ---------------------------------------------------------------------------
// C ABI (Grip Visibility ABI 1)
// ---------------------------------------------------------------------------

/// C ABI row descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarwhalPointRowInput {
    pub kind: u32,
    pub grip_index: u32,
    pub object_id: ObjectId,
}

/// C ABI update request. All caller-owned buffers must be valid, aligned, and
/// non-overlapping with every output buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NarwhalGripVisibilityRequest {
    pub revision: u64,
    pub pane: u64,
    pub print_pane: u64,
    pub flags: u32,
    pub reserved: u32,
    pub prev_selection_ptr: *const u64,
    pub prev_selection_len: usize,
    pub selection_ptr: *const u64,
    pub selection_len: usize,
    pub explicit_ptr: *const u64,
    pub explicit_len: usize,
    pub suppressed_ptr: *const u64,
    pub suppressed_len: usize,
    pub selected_grips_ptr: *const GripKey,
    pub selected_grips_len: usize,
    pub rows_ptr: *const NarwhalPointRowInput,
    pub rows_len: usize,
    pub out_shown_ptr: *mut u64,
    pub out_shown_cap: usize,
    pub out_suppressed_ptr: *mut u64,
    pub out_suppressed_cap: usize,
    pub out_retained_grips_ptr: *mut GripKey,
    pub out_retained_grips_cap: usize,
    pub out_row_classes_ptr: *mut u8,
    pub out_row_classes_cap: usize,
}

/// C ABI update reply written to `*out` on `STATUS_OK` or `STATUS_ERR_SHORT`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarwhalGripVisibilityReply {
    pub revision: u64,
    pub shown_len: usize,
    pub suppressed_len: usize,
    pub retained_grips_len: usize,
    pub row_classes_len: usize,
    pub print_pane_suppressed: u32,
    pub reserved: u32,
}

#[derive(Default)]
struct GripRegistry {
    next: u64,
    entries: BTreeMap<u64, GripVisibilityState>,
}

static GRIP_REGISTRY: OnceLock<Mutex<GripRegistry>> = OnceLock::new();

fn grip_registry() -> &'static Mutex<GripRegistry> {
    GRIP_REGISTRY.get_or_init(Default::default)
}

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn single_byte_range<T>(ptr: *const T) -> Option<(usize, usize)> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(std::mem::size_of::<T>())?;
    Some((start, end))
}

#[inline]
fn slice_byte_range<T>(ptr: *const T, count: usize) -> Result<Option<(usize, usize)>, u32> {
    if count > MAX_ITEMS {
        return Err(STATUS_ERR_BOUND);
    }
    if count == 0 {
        if !ptr.is_null() && !is_aligned(ptr) {
            return Err(STATUS_ERR_ARG);
        }
        return Ok(None);
    }
    if ptr.is_null() || !is_aligned(ptr) {
        return Err(STATUS_ERR_ARG);
    }
    let bytes = count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(STATUS_ERR_BOUND)?;
    let start = ptr as usize;
    let end = start.checked_add(bytes).ok_or(STATUS_ERR_ARG)?;
    Ok(Some((start, end)))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// Grip visibility ABI version (`1`).
#[no_mangle]
pub extern "C" fn narwhal_ui_grip_visibility_abi() -> u32 {
    1
}

/// Create a new `GripVisibilityState` handle.
///
/// # Safety
/// `out_handle` must be non-null, aligned, and writable for one `u64`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_grip_visibility_create(out_handle: *mut u64) -> u32 {
    if single_byte_range(out_handle).is_none() {
        return STATUS_ERR_ARG;
    }
    let Ok(mut reg) = grip_registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.len() >= MAX_HANDLES {
        return STATUS_ERR_BOUND;
    }
    let Some(id) = reg.next.checked_add(1) else {
        return STATUS_ERR_BOUND;
    };
    reg.next = id;
    reg.entries.insert(id, GripVisibilityState::new());
    std::ptr::write(out_handle, id);
    STATUS_OK
}

/// Destroy a `GripVisibilityState` handle.
#[no_mangle]
pub extern "C" fn narwhal_ui_grip_visibility_destroy(handle: u64) -> u32 {
    if handle == 0 {
        return STATUS_ERR_ARG;
    }
    let Ok(mut reg) = grip_registry().lock() else {
        return STATUS_ERR_POISON;
    };
    if reg.entries.remove(&handle).is_none() {
        return STATUS_ERR_STALE;
    }
    STATUS_OK
}

/// Evaluate one grip visibility update against a live handle.
///
/// Validates all pointers, alignments, struct byte sizes, flags, reserved fields,
/// bounds, and pairwise output-vs-all buffer overlaps strictly before reading
/// slices or mutating state.
///
/// If any output array capacity is too small, returns `STATUS_ERR_SHORT`, writes
/// the required lengths to `*out`, leaves all 4 output arrays completely
/// untouched (no partial snapshot), and does NOT mutate the handle's state.
///
/// On `STATUS_ERR_ARG`, `STATUS_ERR_STALE`, `STATUS_ERR_BOUND`, or
/// `STATUS_ERR_POISON`, performs zero writes to `*out` or any output array and
/// leaves state unchanged.
///
/// # Safety
/// - `request` must be non-null, aligned, and readable for one initialized
///   `NarwhalGripVisibilityRequest`.
/// - `output` must be non-null, aligned, and writable for one
///   `NarwhalGripVisibilityReply`.
/// - Each non-empty input/output slice pointer must be valid, aligned, and
///   readable/writable for its declared element count.
/// - Every output buffer (including `output`) must be pairwise non-overlapping
///   with every other buffer in the call.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_grip_visibility_update(
    handle: u64,
    request: *const NarwhalGripVisibilityRequest,
    request_bytes: usize,
    output: *mut NarwhalGripVisibilityReply,
    output_bytes: usize,
) -> u32 {
    if handle == 0
        || request_bytes != std::mem::size_of::<NarwhalGripVisibilityRequest>()
        || output_bytes != std::mem::size_of::<NarwhalGripVisibilityReply>()
    {
        return STATUS_ERR_ARG;
    }
    let (Some(req_range), Some(out_range)) =
        (single_byte_range(request), single_byte_range(output))
    else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(req_range, out_range) {
        return STATUS_ERR_ARG;
    }

    let req = std::ptr::read(request);
    if (req.flags & !VALID_FLAGS) != 0 || req.reserved != 0 {
        return STATUS_ERR_ARG;
    }
    let seed_prev = (req.flags & FLAG_SEED_PREV_SELECTION) != 0;
    if !seed_prev && req.prev_selection_len != 0 {
        return STATUS_ERR_ARG;
    }

    let prev_range = match slice_byte_range(req.prev_selection_ptr, req.prev_selection_len) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let sel_range = match slice_byte_range(req.selection_ptr, req.selection_len) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let exp_range = match slice_byte_range(req.explicit_ptr, req.explicit_len) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let sup_range = match slice_byte_range(req.suppressed_ptr, req.suppressed_len) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let grip_range = match slice_byte_range(req.selected_grips_ptr, req.selected_grips_len) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let row_range = match slice_byte_range(req.rows_ptr, req.rows_len) {
        Ok(r) => r,
        Err(st) => return st,
    };

    let out_shown_range = match slice_byte_range(req.out_shown_ptr, req.out_shown_cap) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let out_sup_range = match slice_byte_range(req.out_suppressed_ptr, req.out_suppressed_cap) {
        Ok(r) => r,
        Err(st) => return st,
    };
    let out_grip_range =
        match slice_byte_range(req.out_retained_grips_ptr, req.out_retained_grips_cap) {
            Ok(r) => r,
            Err(st) => return st,
        };
    let out_cls_range = match slice_byte_range(req.out_row_classes_ptr, req.out_row_classes_cap) {
        Ok(r) => r,
        Err(st) => return st,
    };

    let read_ranges: [Option<(usize, usize)>; 7] = [
        Some(req_range),
        prev_range,
        sel_range,
        exp_range,
        sup_range,
        grip_range,
        row_range,
    ];
    let write_ranges: [Option<(usize, usize)>; 5] = [
        Some(out_range),
        out_shown_range,
        out_sup_range,
        out_grip_range,
        out_cls_range,
    ];
    for (i, w) in write_ranges.iter().enumerate() {
        let Some(wr) = *w else { continue };
        for r in read_ranges.iter().flatten() {
            if ranges_overlap(wr, *r) {
                return STATUS_ERR_ARG;
            }
        }
        for w2 in write_ranges[i + 1..].iter().flatten() {
            if ranges_overlap(wr, *w2) {
                return STATUS_ERR_ARG;
            }
        }
    }

    let prev_slice = if req.prev_selection_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(req.prev_selection_ptr, req.prev_selection_len)
    };
    let sel_slice = if req.selection_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(req.selection_ptr, req.selection_len)
    };
    let exp_slice = if req.explicit_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(req.explicit_ptr, req.explicit_len)
    };
    let sup_slice = if req.suppressed_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(req.suppressed_ptr, req.suppressed_len)
    };
    let grips_slice = if req.selected_grips_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(req.selected_grips_ptr, req.selected_grips_len)
    };
    let raw_rows = if req.rows_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(req.rows_ptr, req.rows_len)
    };

    let mut parsed_rows = Vec::with_capacity(raw_rows.len());
    for r in raw_rows {
        match r.kind {
            ROW_KIND_DOCUMENT_POINT => {
                if r.grip_index != 0 {
                    return STATUS_ERR_ARG;
                }
                parsed_rows.push(PointRowInput::DocumentPoint);
            }
            ROW_KIND_CONTROL_POINT => {
                parsed_rows.push(PointRowInput::ControlPoint(GripKey::new(
                    r.object_id,
                    r.grip_index,
                )));
            }
            _ => return STATUS_ERR_ARG,
        }
    }

    let pane = ((req.flags & FLAG_HAS_PANE) != 0).then_some(req.pane);
    let print_pane = ((req.flags & FLAG_HAS_PRINT_PANE) != 0).then_some(req.print_pane);

    let Ok(mut reg) = grip_registry().lock() else {
        return STATUS_ERR_POISON;
    };
    let Some(entry) = reg.entries.get_mut(&handle) else {
        return STATUS_ERR_STALE;
    };

    // Compute on a clone first so a short output buffer never mutates live state.
    let mut candidate = entry.clone();
    if seed_prev && candidate.seed_previous_selection(prev_slice).is_err() {
        return STATUS_ERR_BOUND;
    }
    let plan = match candidate.update_with_rows(
        sel_slice,
        exp_slice,
        sup_slice,
        grips_slice,
        &parsed_rows,
        pane,
        print_pane,
        req.revision,
    ) {
        Ok(p) => p,
        Err(UiError::StaleRevision { .. }) => return STATUS_ERR_STALE,
        Err(UiError::BoundExceeded { .. }) => return STATUS_ERR_BOUND,
        Err(UiError::InvalidVariant { .. } | UiError::NonZeroReserved { .. }) => {
            return STATUS_ERR_ARG;
        }
    };

    let reply = NarwhalGripVisibilityReply {
        revision: plan.revision,
        shown_len: plan.shown_ids.len(),
        suppressed_len: plan.suppressed_ids.len(),
        retained_grips_len: plan.retained_selected_grips.len(),
        row_classes_len: plan.row_classes.len(),
        print_pane_suppressed: u32::from(plan.print_pane_suppressed),
        reserved: 0,
    };

    // Check ALL output buffer capacities BEFORE writing any output array or committing state.
    if req.out_shown_cap < plan.shown_ids.len()
        || req.out_suppressed_cap < plan.suppressed_ids.len()
        || req.out_retained_grips_cap < plan.retained_selected_grips.len()
        || req.out_row_classes_cap < plan.row_classes.len()
    {
        std::ptr::write(output, reply);
        return STATUS_ERR_SHORT;
    }

    if !plan.shown_ids.is_empty() {
        std::ptr::copy_nonoverlapping(
            plan.shown_ids.as_ptr(),
            req.out_shown_ptr,
            plan.shown_ids.len(),
        );
    }
    if !plan.suppressed_ids.is_empty() {
        std::ptr::copy_nonoverlapping(
            plan.suppressed_ids.as_ptr(),
            req.out_suppressed_ptr,
            plan.suppressed_ids.len(),
        );
    }
    if !plan.retained_selected_grips.is_empty() {
        std::ptr::copy_nonoverlapping(
            plan.retained_selected_grips.as_ptr(),
            req.out_retained_grips_ptr,
            plan.retained_selected_grips.len(),
        );
    }
    if !plan.row_classes.is_empty() {
        for (i, cls) in plan.row_classes.iter().enumerate() {
            std::ptr::write(req.out_row_classes_ptr.add(i), *cls as u8);
        }
    }

    *entry = candidate;
    std::ptr::write(output, reply);
    STATUS_OK
}
