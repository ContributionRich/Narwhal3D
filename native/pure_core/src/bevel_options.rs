//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-Rust planning, topology traversal, and validation helpers for
//! `FilletEdge` and `ChamferEdge` options:
//!
//! - `ChainEdges`: deterministic edge-chain graph walk (Position / Tangency,
//!   Forward / Backward / Both, angle and gap tolerances, branch detection,
//!   explicit refusal of `Curvature`).
//! - `FaceEdges`: deterministic merge of non-seam/non-degenerate face edges
//!   into an existing edge selection.
//! - `PreviousEdgeSelection`: reconciliation of a remembered edge selection
//!   against the current solid's valid edge set.
//! - `Edit`: validation of durable `"fillet"` / `"chamfer"` recipes before
//!   reconstructing the base operand and entering handle editing.
//! - `TrimAndJoin`: execution and recipe-recording policy planning.
//!
//! Python owns only OCCT/BRep topology extraction, exact kernel execution,
//! `File3dm` document replacement/addition, and single-step Undo recording.
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem::size_of;

pub const OK: i32 = 0;
pub const ERR_SHORT_BUFFER: i32 = 1;
pub const ERR_INVALID: i32 = -1;
pub const ERR_UNSUPPORTED: i32 = -2;

/// OURS: Conservative admission caps to bound pure-core allocations against
/// malformed or hostile inputs.
pub const MAX_EDGES: usize = 1_048_576;

pub const EDGE_FLAG_SEAM_OR_DEGENERATE: u32 = 1 << 0;
pub const EDGE_FLAG_TANGENT: u32 = 1 << 1;

pub const CONTINUITY_POSITION: u32 = 0;
pub const CONTINUITY_TANGENCY: u32 = 1;
pub const CONTINUITY_CURVATURE: u32 = 2;

pub const DIRECTION_BOTH: u32 = 0;
pub const DIRECTION_FORWARD: u32 = 1;
pub const DIRECTION_BACKWARD: u32 = 2;

pub const BEVEL_KIND_FILLET: u32 = 0;
pub const BEVEL_KIND_CHAMFER: u32 = 1;

pub const EDIT_FLAG_HAS_BASE_RECIPE: u32 = 1 << 0;
pub const EDIT_FLAG_HAS_XFORM: u32 = 1 << 1;
pub const EDIT_FLAG_TRIM_AND_JOIN: u32 = 1 << 2;
pub const EDIT_FLAG_HAS_EXPLICIT_EDGES: u32 = 1 << 3;
pub const EDIT_FLAG_HAS_EDGE_TARGETS: u32 = 1 << 4;
pub const EDIT_FLAG_HAS_EDGE_RADII: u32 = 1 << 5;
pub const EDIT_FLAG_HAS_EDGE_ENDPOINTS: u32 = 1 << 6;

pub const EDIT_OK: i32 = 0;
pub const EDIT_ERR_WRONG_KIND: i32 = 1;
pub const EDIT_ERR_NO_BASE: i32 = 2;
pub const EDIT_ERR_HAS_XFORM: i32 = 3;
pub const EDIT_ERR_UNTRIMMED: i32 = 4;
pub const EDIT_ERR_BAD_SIZE: i32 = 5;
pub const EDIT_ERR_BAD_EDGES: i32 = 6;
pub const EDIT_ERR_BAD_TARGETS: i32 = 7;
pub const EDIT_ERR_BAD_RADII: i32 = 8;
pub const EDIT_ERR_BAD_ENDPOINTS: i32 = 9;

pub const TRIM_ACTION_REPLACE_SOLID: u32 = 0;
pub const TRIM_ACTION_ADD_SURFACES_KEEP_INPUT: u32 = 1;

/// C-layout edge topology descriptor extracted from an exact B-Rep solid.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BevelEdgeRecord {
    pub edge_id: u32,
    pub flags: u32,
    pub v0: u32,
    pub v1: u32,
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub t0: [f64; 3],
    pub t1: [f64; 3],
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

fn finite_vec3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn unit3(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite_vec3(v) {
        return None;
    }
    let norm = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if norm <= 1e-12 {
        return None;
    }
    Some([v[0] / norm, v[1] / norm, v[2] / norm])
}

fn neg3(v: [f64; 3]) -> [f64; 3] {
    [-v[0], -v[1], -v[2]]
}

fn turn_degrees(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dot = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0);
    dot.dacos().to_degrees()
}

/// Pure result of `plan_edge_chain`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeChainPlan {
    pub edges: Vec<u32>,
    pub branch_points: Vec<[f64; 3]>,
}

/// Walk connected edges from `start_edge_id` using topology vertices and/or
/// gap tolerance, with optional tangent continuity checking and branch stop.
pub fn plan_edge_chain(
    records: &[BevelEdgeRecord],
    start_edge_id: u32,
    continuity: u32,
    direction: u32,
    angle_tolerance_deg: f64,
    gap_tolerance: f64,
) -> Result<EdgeChainPlan, i32> {
    if records.len() > MAX_EDGES || start_edge_id == 0 {
        return Err(ERR_INVALID);
    }
    if continuity == CONTINUITY_CURVATURE {
        return Err(ERR_UNSUPPORTED);
    }
    if continuity != CONTINUITY_POSITION && continuity != CONTINUITY_TANGENCY {
        return Err(ERR_INVALID);
    }
    if direction != DIRECTION_BOTH
        && direction != DIRECTION_FORWARD
        && direction != DIRECTION_BACKWARD
    {
        return Err(ERR_INVALID);
    }
    if !angle_tolerance_deg.is_finite() || !(0.0..=180.0).contains(&angle_tolerance_deg) {
        return Err(ERR_INVALID);
    }
    if !gap_tolerance.is_finite() || gap_tolerance < 0.0 {
        return Err(ERR_INVALID);
    }

    let mut by_id: HashMap<u32, usize> = HashMap::with_capacity(records.len());
    let mut by_vertex: HashMap<u32, Vec<u32>> = HashMap::new();
    for (idx, rec) in records.iter().enumerate() {
        if rec.edge_id == 0 || !finite_vec3(rec.p0) || !finite_vec3(rec.p1) {
            return Err(ERR_INVALID);
        }
        if by_id.insert(rec.edge_id, idx).is_some() {
            return Err(ERR_INVALID);
        }
        if (rec.flags & EDGE_FLAG_SEAM_OR_DEGENERATE) == 0 {
            if rec.v0 != 0 {
                by_vertex.entry(rec.v0).or_default().push(rec.edge_id);
            }
            if rec.v1 != 0 && rec.v1 != rec.v0 {
                by_vertex.entry(rec.v1).or_default().push(rec.edge_id);
            }
        }
    }

    let Some(&start_idx) = by_id.get(&start_edge_id) else {
        return Err(ERR_INVALID);
    };
    let start_rec = records[start_idx];
    if (start_rec.flags & EDGE_FLAG_SEAM_OR_DEGENERATE) != 0 {
        return Err(ERR_INVALID);
    }

    let reached = |vertex: u32, point: [f64; 3]| -> BTreeSet<u32> {
        let mut found = BTreeSet::new();
        if vertex != 0 {
            if let Some(ids) = by_vertex.get(&vertex) {
                for &id in ids {
                    found.insert(id);
                }
            }
        }
        if gap_tolerance > 0.0 {
            for rec in records {
                if (rec.flags & EDGE_FLAG_SEAM_OR_DEGENERATE) != 0 {
                    continue;
                }
                if dist3(rec.p0, point) <= gap_tolerance || dist3(rec.p1, point) <= gap_tolerance {
                    found.insert(rec.edge_id);
                }
            }
        }
        found
    };

    let entry_end = |rec: &BevelEdgeRecord, vertex: u32, point: [f64; 3]| -> Option<usize> {
        let m0 = (vertex != 0 && rec.v0 == vertex)
            || (gap_tolerance > 0.0 && dist3(rec.p0, point) <= gap_tolerance);
        let m1 = (vertex != 0 && rec.v1 == vertex)
            || (gap_tolerance > 0.0 && dist3(rec.p1, point) <= gap_tolerance);
        match (m0, m1) {
            (true, false) => Some(0),
            (false, true) => Some(1),
            _ => None,
        }
    };

    let mut branch_points: Vec<[f64; 3]> = Vec::new();
    let mut visited: HashSet<u32> = HashSet::new();
    visited.insert(start_edge_id);

    let mut walk = |mut cur_id: u32,
                    mut leave_end: usize,
                    mut out_dir: Option<[f64; 3]>,
                    visited: &mut HashSet<u32>|
     -> Vec<u32> {
        let mut chain = Vec::new();
        loop {
            let rec = records[by_id[&cur_id]];
            let (vertex, point) = if leave_end == 0 {
                (rec.v0, rec.p0)
            } else {
                (rec.v1, rec.p1)
            };
            let mut options: Vec<(u32, usize, Option<[f64; 3]>)> = Vec::new();
            for cand_id in reached(vertex, point) {
                if visited.contains(&cand_id) {
                    continue;
                }
                let nxt = records[by_id[&cand_id]];
                if (nxt.flags & EDGE_FLAG_SEAM_OR_DEGENERATE) != 0 {
                    continue;
                }
                let Some(enter) = entry_end(&nxt, vertex, point) else {
                    continue;
                };
                let (entering, next_leave, next_out) = if enter == 0 {
                    (unit3(nxt.t0), 1usize, unit3(nxt.t1))
                } else {
                    (unit3(nxt.t1).map(neg3), 0usize, unit3(nxt.t0).map(neg3))
                };
                let joins = continuity == CONTINUITY_POSITION
                    || match (out_dir, entering) {
                        (Some(o), Some(e)) => turn_degrees(o, e) <= angle_tolerance_deg,
                        _ => false,
                    };
                if joins {
                    options.push((cand_id, next_leave, next_out));
                }
            }
            if options.is_empty() {
                return chain;
            }
            if options.len() > 1 {
                branch_points.push(point);
                return chain;
            }
            let (next_id, next_leave, next_out) = options[0];
            cur_id = next_id;
            leave_end = next_leave;
            out_dir = next_out;
            visited.insert(cur_id);
            chain.push(cur_id);
        }
    };

    let forward = if direction == DIRECTION_FORWARD || direction == DIRECTION_BOTH {
        walk(start_edge_id, 1, unit3(start_rec.t1), &mut visited)
    } else {
        Vec::new()
    };
    let backward = if direction == DIRECTION_BACKWARD || direction == DIRECTION_BOTH {
        walk(
            start_edge_id,
            0,
            unit3(start_rec.t0).map(neg3),
            &mut visited,
        )
    } else {
        Vec::new()
    };

    let mut edges = Vec::with_capacity(backward.len() + 1 + forward.len());
    edges.extend(backward.into_iter().rev());
    edges.push(start_edge_id);
    edges.extend(forward);
    Ok(EdgeChainPlan {
        edges,
        branch_points,
    })
}

/// Pure result of `plan_face_edges`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceEdgesPlan {
    pub merged: Vec<u32>,
    pub added_count: usize,
    pub skipped_seam_count: usize,
}

/// Deterministically merge non-seam/non-degenerate edges of a picked face into
/// the existing edge selection. Existing selection order is preserved; newly
/// added valid face edges are appended in ascending edge-id order.
pub fn plan_face_edges(
    face_edges: &[u32],
    face_edge_flags: &[u32],
    valid_edges: &[u32],
    existing_selected: &[u32],
) -> Result<FaceEdgesPlan, i32> {
    if face_edges.len() != face_edge_flags.len()
        || face_edges.len() > MAX_EDGES
        || valid_edges.len() > MAX_EDGES
        || existing_selected.len() > MAX_EDGES
    {
        return Err(ERR_INVALID);
    }
    let mut valid_set: HashSet<u32> = HashSet::with_capacity(valid_edges.len());
    for &id in valid_edges {
        if id == 0 {
            return Err(ERR_INVALID);
        }
        valid_set.insert(id);
    }

    let mut merged: Vec<u32> = Vec::with_capacity(existing_selected.len() + face_edges.len());
    let mut seen: HashSet<u32> = HashSet::with_capacity(existing_selected.len() + face_edges.len());
    for &id in existing_selected {
        if id == 0 || !valid_set.contains(&id) {
            return Err(ERR_INVALID);
        }
        if seen.insert(id) {
            merged.push(id);
        }
    }

    let mut skipped_seam_count = 0usize;
    let mut candidate_face_edges: BTreeSet<u32> = BTreeSet::new();
    let mut seen_face_raw: HashSet<u32> = HashSet::new();
    for (&id, &flags) in face_edges.iter().zip(face_edge_flags.iter()) {
        if id == 0 || !valid_set.contains(&id) {
            return Err(ERR_INVALID);
        }
        if !seen_face_raw.insert(id) {
            continue;
        }
        if (flags & (EDGE_FLAG_SEAM_OR_DEGENERATE | EDGE_FLAG_TANGENT)) != 0 {
            skipped_seam_count += 1;
            continue;
        }
        candidate_face_edges.insert(id);
    }

    let mut added_count = 0usize;
    for id in candidate_face_edges {
        if seen.insert(id) {
            merged.push(id);
            added_count += 1;
        }
    }

    Ok(FaceEdgesPlan {
        merged,
        added_count,
        skipped_seam_count,
    })
}

/// Pure result of `plan_previous_selection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousSelectionPlan {
    pub merged: Vec<u32>,
    pub restored_count: usize,
    pub added_count: usize,
    pub missing_count: usize,
}

/// Reconcile a remembered edge selection against the current solid's valid
/// edges and any already-selected edges.
pub fn plan_previous_selection(
    previous_edges: &[u32],
    valid_edges: &[u32],
    current_selected: &[u32],
) -> Result<PreviousSelectionPlan, i32> {
    if previous_edges.len() > MAX_EDGES
        || valid_edges.len() > MAX_EDGES
        || current_selected.len() > MAX_EDGES
    {
        return Err(ERR_INVALID);
    }
    let mut valid_set: HashSet<u32> = HashSet::with_capacity(valid_edges.len());
    for &id in valid_edges {
        if id == 0 {
            return Err(ERR_INVALID);
        }
        valid_set.insert(id);
    }

    let mut merged: Vec<u32> = Vec::with_capacity(current_selected.len() + previous_edges.len());
    let mut seen: HashSet<u32> =
        HashSet::with_capacity(current_selected.len() + previous_edges.len());
    for &id in current_selected {
        if id == 0 || !valid_set.contains(&id) {
            return Err(ERR_INVALID);
        }
        if seen.insert(id) {
            merged.push(id);
        }
    }

    let mut restored_count = 0usize;
    let mut added_count = 0usize;
    let mut missing_count = 0usize;
    let mut prev_seen: HashSet<u32> = HashSet::with_capacity(previous_edges.len());
    for &id in previous_edges {
        if id == 0 {
            return Err(ERR_INVALID);
        }
        if !prev_seen.insert(id) {
            continue;
        }
        if valid_set.contains(&id) {
            restored_count += 1;
            if seen.insert(id) {
                merged.push(id);
                added_count += 1;
            }
        } else {
            missing_count += 1;
        }
    }

    Ok(PreviousSelectionPlan {
        merged,
        restored_count,
        added_count,
        missing_count,
    })
}

/// Validate a durable bevel recipe before entering `Edit` mode.
#[allow(clippy::too_many_arguments)]
pub fn validate_edit_recipe(
    expected_kind: u32,
    actual_kind: u32,
    flags: u32,
    size: f64,
    edge_ids: &[u32],
    target_count: usize,
    radii_pairs: &[f64],
    endpoint_count: usize,
) -> i32 {
    if expected_kind != BEVEL_KIND_FILLET && expected_kind != BEVEL_KIND_CHAMFER {
        return ERR_INVALID;
    }
    if edge_ids.len() > MAX_EDGES || radii_pairs.len() > MAX_EDGES * 2 {
        return ERR_INVALID;
    }
    if actual_kind != expected_kind {
        return EDIT_ERR_WRONG_KIND;
    }
    if (flags & EDIT_FLAG_HAS_BASE_RECIPE) == 0 {
        return EDIT_ERR_NO_BASE;
    }
    if (flags & EDIT_FLAG_HAS_XFORM) != 0 {
        return EDIT_ERR_HAS_XFORM;
    }
    if (flags & EDIT_FLAG_TRIM_AND_JOIN) == 0 {
        return EDIT_ERR_UNTRIMMED;
    }
    if !size.is_finite() || size <= 0.0 {
        return EDIT_ERR_BAD_SIZE;
    }

    let has_explicit_edges = (flags & EDIT_FLAG_HAS_EXPLICIT_EDGES) != 0;
    let has_targets = (flags & EDIT_FLAG_HAS_EDGE_TARGETS) != 0;
    let has_radii = (flags & EDIT_FLAG_HAS_EDGE_RADII) != 0;
    let has_endpoints = (flags & EDIT_FLAG_HAS_EDGE_ENDPOINTS) != 0;

    if has_explicit_edges {
        if edge_ids.is_empty() {
            return EDIT_ERR_BAD_EDGES;
        }
        let mut seen: HashSet<u32> = HashSet::with_capacity(edge_ids.len());
        for &id in edge_ids {
            if id == 0 || !seen.insert(id) {
                return EDIT_ERR_BAD_EDGES;
            }
        }
    } else if !edge_ids.is_empty() {
        return EDIT_ERR_BAD_EDGES;
    }

    if has_targets && (!has_explicit_edges || target_count != edge_ids.len()) {
        return EDIT_ERR_BAD_TARGETS;
    }

    if has_radii {
        if !has_targets || radii_pairs.len() != edge_ids.len() * 2 {
            return EDIT_ERR_BAD_RADII;
        }
        for pair in radii_pairs.chunks_exact(2) {
            let (r0, r1) = (pair[0], pair[1]);
            if !r0.is_finite() || r0 <= 0.0 || !r1.is_finite() || r1 <= 0.0 {
                return EDIT_ERR_BAD_RADII;
            }
            if expected_kind == BEVEL_KIND_CHAMFER && r0 != r1 {
                return EDIT_ERR_BAD_RADII;
            }
        }
        if !has_endpoints || endpoint_count != edge_ids.len() {
            return EDIT_ERR_BAD_ENDPOINTS;
        }
    } else if has_endpoints || endpoint_count != 0 || !radii_pairs.is_empty() {
        return EDIT_ERR_BAD_ENDPOINTS;
    }

    EDIT_OK
}

/// Pure execution plan for `TrimAndJoin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimAndJoinPlan {
    pub action: u32,
    pub require_airtight: u32,
    pub record_trim_flag: u32,
    pub keep_previous_selection: u32,
}

/// Compute the execution and recipe-recording policy for `TrimAndJoin`.
pub fn plan_trim_and_join(
    trim_and_join: u32,
    is_edit_session: u32,
    is_chamfer: u32,
    edge_count: usize,
) -> Result<TrimAndJoinPlan, i32> {
    if trim_and_join > 1 || is_edit_session > 1 || is_chamfer > 1 || edge_count == 0 {
        return Err(ERR_INVALID);
    }
    if is_edit_session == 1 && trim_and_join == 0 {
        // OURS: Editing an existing solid bevel in place cannot switch to
        // untrimmed sheets without replacing or losing the edited solid.
        return Err(ERR_UNSUPPORTED);
    }
    if trim_and_join == 1 {
        Ok(TrimAndJoinPlan {
            action: TRIM_ACTION_REPLACE_SOLID,
            require_airtight: 1,
            record_trim_flag: 0,
            keep_previous_selection: 1,
        })
    } else {
        Ok(TrimAndJoinPlan {
            action: TRIM_ACTION_ADD_SURFACES_KEEP_INPUT,
            require_airtight: 0,
            record_trim_flag: 1,
            keep_previous_selection: 1,
        })
    }
}

/// C ABI: Edge-chain topology traversal (`ChainEdges`).
///
/// # Safety
/// All non-empty pointer spans must be valid, properly aligned, and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_bevel_edge_chain_v1(
    records: *const BevelEdgeRecord,
    record_len: usize,
    start_edge_id: u32,
    continuity: u32,
    direction: u32,
    angle_tolerance_deg: f64,
    gap_tolerance: f64,
    out_edges: *mut u32,
    out_edge_cap: usize,
    out_edge_len: *mut usize,
    out_branches: *mut f64,
    out_branch_cap: usize,
    out_branch_len: *mut usize,
) -> i32 {
    if record_len > MAX_EDGES || out_edge_cap > MAX_EDGES || out_branch_cap > MAX_EDGES {
        return ERR_INVALID;
    }
    if out_edge_len.is_null()
        || !raw_span_is_valid(out_edge_len.cast_const(), 1)
        || out_branch_len.is_null()
        || !raw_span_is_valid(out_branch_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(records_slice) = (unsafe { checked_slice(records, record_len) }) else {
        return ERR_INVALID;
    };
    let Some(branch_f64_cap) = out_branch_cap.checked_mul(3) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_edges.cast_const(), out_edge_cap)
        || !raw_span_is_valid(out_branches.cast_const(), branch_f64_cap)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(records, record_len, out_edges.cast_const(), out_edge_cap)
        || ranges_overlap(records, record_len, out_edge_len.cast_const(), 1)
        || ranges_overlap(
            records,
            record_len,
            out_branches.cast_const(),
            branch_f64_cap,
        )
        || ranges_overlap(records, record_len, out_branch_len.cast_const(), 1)
        || ranges_overlap(
            out_edges.cast_const(),
            out_edge_cap,
            out_edge_len.cast_const(),
            1,
        )
        || ranges_overlap(
            out_edges.cast_const(),
            out_edge_cap,
            out_branches.cast_const(),
            branch_f64_cap,
        )
        || ranges_overlap(
            out_edges.cast_const(),
            out_edge_cap,
            out_branch_len.cast_const(),
            1,
        )
        || ranges_overlap(
            out_edge_len.cast_const(),
            1,
            out_branches.cast_const(),
            branch_f64_cap,
        )
        || ranges_overlap(out_edge_len.cast_const(), 1, out_branch_len.cast_const(), 1)
        || ranges_overlap(
            out_branches.cast_const(),
            branch_f64_cap,
            out_branch_len.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }

    let plan = match plan_edge_chain(
        records_slice,
        start_edge_id,
        continuity,
        direction,
        angle_tolerance_deg,
        gap_tolerance,
    ) {
        Ok(plan) => plan,
        Err(code) => return code,
    };

    unsafe {
        out_edge_len.write(plan.edges.len());
        out_branch_len.write(plan.branch_points.len());
    }
    if out_edge_cap < plan.edges.len() || out_branch_cap < plan.branch_points.len() {
        return ERR_SHORT_BUFFER;
    }
    if !plan.edges.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(plan.edges.as_ptr(), out_edges, plan.edges.len());
        }
    }
    for (i, pt) in plan.branch_points.iter().enumerate() {
        unsafe {
            std::ptr::copy_nonoverlapping(pt.as_ptr(), out_branches.add(i * 3), 3);
        }
    }
    OK
}

/// C ABI: Face-edge selection merge (`FaceEdges`).
///
/// # Safety
/// All non-empty pointer spans must be valid, properly aligned, and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_bevel_face_edges_v1(
    face_edges: *const u32,
    face_edge_len: usize,
    face_edge_flags: *const u32,
    face_edge_flag_len: usize,
    valid_edges: *const u32,
    valid_edge_len: usize,
    existing_selected: *const u32,
    existing_selected_len: usize,
    out_merged: *mut u32,
    out_merged_cap: usize,
    out_merged_len: *mut usize,
    out_added_count: *mut usize,
    out_skipped_seam_count: *mut usize,
) -> i32 {
    if face_edge_len > MAX_EDGES
        || face_edge_flag_len > MAX_EDGES
        || valid_edge_len > MAX_EDGES
        || existing_selected_len > MAX_EDGES
        || out_merged_cap > MAX_EDGES
    {
        return ERR_INVALID;
    }
    if out_merged_len.is_null()
        || !raw_span_is_valid(out_merged_len.cast_const(), 1)
        || out_added_count.is_null()
        || !raw_span_is_valid(out_added_count.cast_const(), 1)
        || out_skipped_seam_count.is_null()
        || !raw_span_is_valid(out_skipped_seam_count.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(face_slice) = (unsafe { checked_slice(face_edges, face_edge_len) }) else {
        return ERR_INVALID;
    };
    let Some(flag_slice) = (unsafe { checked_slice(face_edge_flags, face_edge_flag_len) }) else {
        return ERR_INVALID;
    };
    let Some(valid_slice) = (unsafe { checked_slice(valid_edges, valid_edge_len) }) else {
        return ERR_INVALID;
    };
    let Some(existing_slice) = (unsafe { checked_slice(existing_selected, existing_selected_len) })
    else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_merged.cast_const(), out_merged_cap) {
        return ERR_INVALID;
    }

    let inputs = [
        (face_edges.cast::<u8>(), face_edge_len * size_of::<u32>()),
        (
            face_edge_flags.cast::<u8>(),
            face_edge_flag_len * size_of::<u32>(),
        ),
        (valid_edges.cast::<u8>(), valid_edge_len * size_of::<u32>()),
        (
            existing_selected.cast::<u8>(),
            existing_selected_len * size_of::<u32>(),
        ),
    ];
    let outputs = [
        (
            out_merged.cast_const().cast::<u8>(),
            out_merged_cap * size_of::<u32>(),
        ),
        (out_merged_len.cast_const().cast::<u8>(), size_of::<usize>()),
        (
            out_added_count.cast_const().cast::<u8>(),
            size_of::<usize>(),
        ),
        (
            out_skipped_seam_count.cast_const().cast::<u8>(),
            size_of::<usize>(),
        ),
    ];
    for (o_idx, &(op, olen)) in outputs.iter().enumerate() {
        for &(ip, ilen) in &inputs {
            if ranges_overlap(ip, ilen, op, olen) {
                return ERR_INVALID;
            }
        }
        for &(op2, olen2) in outputs.iter().skip(o_idx + 1) {
            if ranges_overlap(op, olen, op2, olen2) {
                return ERR_INVALID;
            }
        }
    }

    let plan = match plan_face_edges(face_slice, flag_slice, valid_slice, existing_slice) {
        Ok(plan) => plan,
        Err(code) => return code,
    };

    unsafe {
        out_merged_len.write(plan.merged.len());
        out_added_count.write(plan.added_count);
        out_skipped_seam_count.write(plan.skipped_seam_count);
    }
    if out_merged_cap < plan.merged.len() {
        return ERR_SHORT_BUFFER;
    }
    if !plan.merged.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(plan.merged.as_ptr(), out_merged, plan.merged.len());
        }
    }
    OK
}

/// C ABI: Previous edge selection reconciliation (`PreviousEdgeSelection`).
///
/// # Safety
/// All non-empty pointer spans must be valid, properly aligned, and disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_bevel_previous_selection_v1(
    previous_edges: *const u32,
    previous_len: usize,
    valid_edges: *const u32,
    valid_len: usize,
    current_selected: *const u32,
    current_len: usize,
    out_merged: *mut u32,
    out_merged_cap: usize,
    out_merged_len: *mut usize,
    out_restored_count: *mut usize,
    out_added_count: *mut usize,
    out_missing_count: *mut usize,
) -> i32 {
    if previous_len > MAX_EDGES
        || valid_len > MAX_EDGES
        || current_len > MAX_EDGES
        || out_merged_cap > MAX_EDGES
    {
        return ERR_INVALID;
    }
    if out_merged_len.is_null()
        || !raw_span_is_valid(out_merged_len.cast_const(), 1)
        || out_restored_count.is_null()
        || !raw_span_is_valid(out_restored_count.cast_const(), 1)
        || out_added_count.is_null()
        || !raw_span_is_valid(out_added_count.cast_const(), 1)
        || out_missing_count.is_null()
        || !raw_span_is_valid(out_missing_count.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(prev_slice) = (unsafe { checked_slice(previous_edges, previous_len) }) else {
        return ERR_INVALID;
    };
    let Some(valid_slice) = (unsafe { checked_slice(valid_edges, valid_len) }) else {
        return ERR_INVALID;
    };
    let Some(cur_slice) = (unsafe { checked_slice(current_selected, current_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_merged.cast_const(), out_merged_cap) {
        return ERR_INVALID;
    }

    let inputs = [
        (previous_edges.cast::<u8>(), previous_len * size_of::<u32>()),
        (valid_edges.cast::<u8>(), valid_len * size_of::<u32>()),
        (
            current_selected.cast::<u8>(),
            current_len * size_of::<u32>(),
        ),
    ];
    let outputs = [
        (
            out_merged.cast_const().cast::<u8>(),
            out_merged_cap * size_of::<u32>(),
        ),
        (out_merged_len.cast_const().cast::<u8>(), size_of::<usize>()),
        (
            out_restored_count.cast_const().cast::<u8>(),
            size_of::<usize>(),
        ),
        (
            out_added_count.cast_const().cast::<u8>(),
            size_of::<usize>(),
        ),
        (
            out_missing_count.cast_const().cast::<u8>(),
            size_of::<usize>(),
        ),
    ];
    for (o_idx, &(op, olen)) in outputs.iter().enumerate() {
        for &(ip, ilen) in &inputs {
            if ranges_overlap(ip, ilen, op, olen) {
                return ERR_INVALID;
            }
        }
        for &(op2, olen2) in outputs.iter().skip(o_idx + 1) {
            if ranges_overlap(op, olen, op2, olen2) {
                return ERR_INVALID;
            }
        }
    }

    let plan = match plan_previous_selection(prev_slice, valid_slice, cur_slice) {
        Ok(plan) => plan,
        Err(code) => return code,
    };

    unsafe {
        out_merged_len.write(plan.merged.len());
        out_restored_count.write(plan.restored_count);
        out_added_count.write(plan.added_count);
        out_missing_count.write(plan.missing_count);
    }
    if out_merged_cap < plan.merged.len() {
        return ERR_SHORT_BUFFER;
    }
    if !plan.merged.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(plan.merged.as_ptr(), out_merged, plan.merged.len());
        }
    }
    OK
}

/// C ABI: Edit-recipe validation (`Edit`).
///
/// # Safety
/// All non-empty pointer spans must be valid and properly aligned.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_bevel_validate_edit_v1(
    expected_kind: u32,
    actual_kind: u32,
    flags: u32,
    size: f64,
    edge_ids: *const u32,
    edge_len: usize,
    target_count: usize,
    radii_pairs: *const f64,
    radii_pair_count: usize,
    endpoint_count: usize,
) -> i32 {
    if edge_len > MAX_EDGES || radii_pair_count > MAX_EDGES {
        return ERR_INVALID;
    }
    let Some(edges_slice) = (unsafe { checked_slice(edge_ids, edge_len) }) else {
        return ERR_INVALID;
    };
    let Some(radii_f64_len) = radii_pair_count.checked_mul(2) else {
        return ERR_INVALID;
    };
    let Some(radii_slice) = (unsafe { checked_slice(radii_pairs, radii_f64_len) }) else {
        return ERR_INVALID;
    };
    validate_edit_recipe(
        expected_kind,
        actual_kind,
        flags,
        size,
        edges_slice,
        target_count,
        radii_slice,
        endpoint_count,
    )
}

/// C ABI: Trim-and-join execution planning (`TrimAndJoin`).
///
/// Writes 4 `u32` fields into `out_plan`:
/// `[action, require_airtight, record_trim_flag, keep_previous_selection]`.
///
/// # Safety
/// `out_plan` must reference 4 writable `u32` slots.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bevel_trim_plan_v1(
    trim_and_join: u32,
    is_edit_session: u32,
    is_chamfer: u32,
    edge_count: usize,
    out_plan: *mut u32,
) -> i32 {
    if out_plan.is_null() || !raw_span_is_valid(out_plan.cast_const(), 4) {
        return ERR_INVALID;
    }
    let plan = match plan_trim_and_join(trim_and_join, is_edit_session, is_chamfer, edge_count) {
        Ok(plan) => plan,
        Err(code) => return code,
    };
    let values = [
        plan.action,
        plan.require_airtight,
        plan.record_trim_flag,
        plan.keep_previous_selection,
    ];
    unsafe {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out_plan, 4);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn make_edge(
        id: u32,
        v0: u32,
        v1: u32,
        p0: [f64; 3],
        p1: [f64; 3],
        t0: [f64; 3],
        t1: [f64; 3],
    ) -> BevelEdgeRecord {
        BevelEdgeRecord {
            edge_id: id,
            flags: 0,
            v0,
            v1,
            p0,
            p1,
            t0,
            t1,
        }
    }

    #[test]
    fn edge_chain_follows_tangent_loop_and_respects_directions() {
        // 4 tangent edges forming a square-like closed smooth loop: 1 -> 2 -> 3 -> 4 -> 1
        let records = [
            make_edge(
                1,
                10,
                20,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            make_edge(
                2,
                20,
                30,
                [1.0, 0.0, 0.0],
                [2.0, 1.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ),
            make_edge(
                3,
                30,
                40,
                [2.0, 1.0, 0.0],
                [1.0, 2.0, 0.0],
                [0.0, 1.0, 0.0],
                [-1.0, 0.0, 0.0],
            ),
            make_edge(
                4,
                40,
                10,
                [1.0, 2.0, 0.0],
                [0.0, 0.0, 0.0],
                [-1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
        ];
        let both = plan_edge_chain(&records, 1, CONTINUITY_TANGENCY, DIRECTION_BOTH, 1.0, 0.0)
            .expect("tangent loop");
        assert_eq!(both.edges, vec![1, 2, 3, 4]);
        assert!(both.branch_points.is_empty());

        let fwd = plan_edge_chain(
            &records,
            1,
            CONTINUITY_TANGENCY,
            DIRECTION_FORWARD,
            1.0,
            0.0,
        )
        .expect("forward");
        assert_eq!(fwd.edges, vec![1, 2, 3, 4]);

        let back = plan_edge_chain(
            &records,
            1,
            CONTINUITY_TANGENCY,
            DIRECTION_BACKWARD,
            1.0,
            0.0,
        )
        .expect("backward");
        assert_eq!(back.edges, vec![2, 3, 4, 1]);
    }

    #[test]
    fn edge_chain_stops_at_branch_and_bridges_gap() {
        // Branch at vertex 20: edges 2 and 3 both leave vertex 20 tangentially
        let branched = [
            make_edge(
                1,
                10,
                20,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            make_edge(
                2,
                20,
                30,
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            make_edge(
                3,
                20,
                40,
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
        ];
        let plan = plan_edge_chain(&branched, 1, CONTINUITY_TANGENCY, DIRECTION_BOTH, 1.0, 0.0)
            .expect("branch stop");
        assert_eq!(plan.edges, vec![1]);
        assert_eq!(plan.branch_points, vec![[1.0, 0.0, 0.0]]);

        // Gap bridging: 0.004 gap bridged at 0.005, not at 0.0
        let gapped = [
            make_edge(
                1,
                10,
                20,
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            make_edge(
                2,
                30,
                40,
                [10.004, 0.0, 0.0],
                [20.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
        ];
        assert_eq!(
            plan_edge_chain(&gapped, 1, CONTINUITY_TANGENCY, DIRECTION_BOTH, 1.0, 0.0)
                .unwrap()
                .edges,
            vec![1]
        );
        assert_eq!(
            plan_edge_chain(&gapped, 1, CONTINUITY_TANGENCY, DIRECTION_BOTH, 1.0, 0.005)
                .unwrap()
                .edges,
            vec![1, 2]
        );

        // Curvature explicitly refused
        assert_eq!(
            plan_edge_chain(&gapped, 1, CONTINUITY_CURVATURE, DIRECTION_BOTH, 1.0, 0.0),
            Err(ERR_UNSUPPORTED)
        );
    }

    #[test]
    fn face_edges_merges_non_seam_edges_deterministically() {
        let plan = plan_face_edges(
            &[8, 3, 5, 3, 7],
            &[0, 0, EDGE_FLAG_SEAM_OR_DEGENERATE, 0, 0],
            &[1, 2, 3, 4, 5, 6, 7, 8],
            &[7, 1],
        )
        .expect("face edges");
        assert_eq!(plan.merged, vec![7, 1, 3, 8]);
        assert_eq!(plan.added_count, 2);
        assert_eq!(plan.skipped_seam_count, 1);

        // Mismatched lengths rejected
        assert_eq!(
            plan_face_edges(&[1, 2], &[0], &[1, 2], &[]),
            Err(ERR_INVALID)
        );
        // Invalid edge id rejected
        assert_eq!(plan_face_edges(&[9], &[0], &[1, 2], &[]), Err(ERR_INVALID));
    }

    #[test]
    fn previous_selection_reconciles_valid_and_missing_edges() {
        let plan = plan_previous_selection(&[4, 2, 99, 2, 1], &[1, 2, 3, 4], &[2]).unwrap();
        assert_eq!(plan.merged, vec![2, 4, 1]);
        assert_eq!(plan.restored_count, 3);
        assert_eq!(plan.added_count, 2);
        assert_eq!(plan.missing_count, 1);

        assert_eq!(
            plan_previous_selection(&[0], &[1, 2], &[]),
            Err(ERR_INVALID)
        );
    }

    #[test]
    fn edit_recipe_validation_checks_all_invariants() {
        let base_flags = EDIT_FLAG_HAS_BASE_RECIPE | EDIT_FLAG_TRIM_AND_JOIN;
        // All-edges fillet
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_FILLET,
                base_flags,
                0.5,
                &[],
                0,
                &[],
                0
            ),
            EDIT_OK
        );
        // Selective variable fillet
        let var_flags = base_flags
            | EDIT_FLAG_HAS_EXPLICIT_EDGES
            | EDIT_FLAG_HAS_EDGE_TARGETS
            | EDIT_FLAG_HAS_EDGE_RADII
            | EDIT_FLAG_HAS_EDGE_ENDPOINTS;
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_FILLET,
                var_flags,
                0.5,
                &[1, 3],
                2,
                &[0.5, 0.8, 0.5, 0.5],
                2
            ),
            EDIT_OK
        );
        // Wrong kind (chamfer passed to FilletEdge)
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_CHAMFER,
                base_flags,
                0.5,
                &[],
                0,
                &[],
                0
            ),
            EDIT_ERR_WRONG_KIND
        );
        // Missing base recipe
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_FILLET,
                EDIT_FLAG_TRIM_AND_JOIN,
                0.5,
                &[],
                0,
                &[],
                0
            ),
            EDIT_ERR_NO_BASE
        );
        // Transformed bevel refused
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_FILLET,
                base_flags | EDIT_FLAG_HAS_XFORM,
                0.5,
                &[],
                0,
                &[],
                0
            ),
            EDIT_ERR_HAS_XFORM
        );
        // Untrimmed bevel sheet refused
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_FILLET,
                EDIT_FLAG_HAS_BASE_RECIPE,
                0.5,
                &[],
                0,
                &[],
                0
            ),
            EDIT_ERR_UNTRIMMED
        );
        // Unequal radii on chamfer refused
        assert_eq!(
            validate_edit_recipe(
                BEVEL_KIND_CHAMFER,
                BEVEL_KIND_CHAMFER,
                var_flags,
                0.5,
                &[1],
                1,
                &[0.5, 0.8],
                1
            ),
            EDIT_ERR_BAD_RADII
        );
    }

    #[test]
    fn trim_and_join_planning_covers_solid_surface_and_edit_refusal() {
        let solid = plan_trim_and_join(1, 0, 0, 2).unwrap();
        assert_eq!(solid.action, TRIM_ACTION_REPLACE_SOLID);
        assert_eq!(solid.require_airtight, 1);
        assert_eq!(solid.record_trim_flag, 0);

        let sheets = plan_trim_and_join(0, 0, 1, 2).unwrap();
        assert_eq!(sheets.action, TRIM_ACTION_ADD_SURFACES_KEEP_INPUT);
        assert_eq!(sheets.require_airtight, 0);
        assert_eq!(sheets.record_trim_flag, 1);

        // Cannot switch in-place Edit to untrimmed sheets
        assert_eq!(plan_trim_and_join(0, 1, 0, 2), Err(ERR_UNSUPPORTED));
        assert_eq!(plan_trim_and_join(1, 0, 0, 0), Err(ERR_INVALID));
    }

    #[test]
    fn ffi_short_buffer_maybeuninit_and_overlap_contracts() {
        // Test FaceEdges FFI with MaybeUninit & short buffer
        let face = [4u32, 2];
        let flags = [0u32, 0];
        let valid = [1u32, 2, 3, 4];
        let existing = [1u32];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut added = MaybeUninit::<usize>::uninit();
        let mut skipped = MaybeUninit::<usize>::uninit();
        let mut out_buf = [MaybeUninit::<u32>::uninit(); 4];

        let rc_short = unsafe {
            narwhal_pure_core_bevel_face_edges_v1(
                face.as_ptr(),
                face.len(),
                flags.as_ptr(),
                flags.len(),
                valid.as_ptr(),
                valid.len(),
                existing.as_ptr(),
                existing.len(),
                out_buf.as_mut_ptr().cast::<u32>(),
                1,
                out_len.as_mut_ptr(),
                added.as_mut_ptr(),
                skipped.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT_BUFFER);
        assert_eq!(unsafe { out_len.assume_init() }, 3);
        assert_eq!(unsafe { added.assume_init() }, 2);
        assert_eq!(unsafe { skipped.assume_init() }, 0);

        let rc_ok = unsafe {
            narwhal_pure_core_bevel_face_edges_v1(
                face.as_ptr(),
                face.len(),
                flags.as_ptr(),
                flags.len(),
                valid.as_ptr(),
                valid.len(),
                existing.as_ptr(),
                existing.len(),
                out_buf.as_mut_ptr().cast::<u32>(),
                out_buf.len(),
                out_len.as_mut_ptr(),
                added.as_mut_ptr(),
                skipped.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { out_buf[0].assume_init() }, 1);
        assert_eq!(unsafe { out_buf[1].assume_init() }, 2);
        assert_eq!(unsafe { out_buf[2].assume_init() }, 4);

        // Overlap check: out_merged aliases valid_edges
        let mut shared = [1u32, 2, 3, 4];
        let mut l = 99usize;
        let mut a = 99usize;
        let mut s = 99usize;
        let rc_overlap = unsafe {
            narwhal_pure_core_bevel_face_edges_v1(
                face.as_ptr(),
                face.len(),
                flags.as_ptr(),
                flags.len(),
                shared.as_ptr(),
                shared.len(),
                existing.as_ptr(),
                existing.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut l,
                &mut a,
                &mut s,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(l, 99);

        // TrimPlan FFI with MaybeUninit
        let mut plan_buf = [MaybeUninit::<u32>::uninit(); 4];
        let rc_trim = unsafe {
            narwhal_pure_core_bevel_trim_plan_v1(0, 0, 0, 2, plan_buf.as_mut_ptr().cast::<u32>())
        };
        assert_eq!(rc_trim, OK);
        assert_eq!(
            unsafe { plan_buf[0].assume_init() },
            TRIM_ACTION_ADD_SURFACES_KEEP_INPUT
        );
        assert_eq!(unsafe { plan_buf[1].assume_init() }, 0);
        assert_eq!(unsafe { plan_buf[2].assume_init() }, 1);
        assert_eq!(unsafe { plan_buf[3].assume_init() }, 1);

        // EdgeChain FFI with MaybeUninit & short buffer
        let chain_recs = [
            make_edge(
                1,
                10,
                20,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            make_edge(
                2,
                20,
                30,
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
        ];
        let mut edge_out = [MaybeUninit::<u32>::uninit(); 2];
        let mut edge_len = MaybeUninit::<usize>::uninit();
        let mut branch_out = [MaybeUninit::<f64>::uninit(); 3];
        let mut branch_len = MaybeUninit::<usize>::uninit();
        let rc_chain_short = unsafe {
            narwhal_pure_core_bevel_edge_chain_v1(
                chain_recs.as_ptr(),
                chain_recs.len(),
                1,
                CONTINUITY_TANGENCY,
                DIRECTION_BOTH,
                1.0,
                0.0,
                edge_out.as_mut_ptr().cast::<u32>(),
                1,
                edge_len.as_mut_ptr(),
                branch_out.as_mut_ptr().cast::<f64>(),
                1,
                branch_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_chain_short, ERR_SHORT_BUFFER);
        assert_eq!(unsafe { edge_len.assume_init() }, 2);
        assert_eq!(unsafe { branch_len.assume_init() }, 0);
        let rc_chain_ok = unsafe {
            narwhal_pure_core_bevel_edge_chain_v1(
                chain_recs.as_ptr(),
                chain_recs.len(),
                1,
                CONTINUITY_TANGENCY,
                DIRECTION_BOTH,
                1.0,
                0.0,
                edge_out.as_mut_ptr().cast::<u32>(),
                edge_out.len(),
                edge_len.as_mut_ptr(),
                branch_out.as_mut_ptr().cast::<f64>(),
                1,
                branch_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_chain_ok, OK);
        assert_eq!(unsafe { edge_out[0].assume_init() }, 1);
        assert_eq!(unsafe { edge_out[1].assume_init() }, 2);

        // PreviousSelection FFI with MaybeUninit & short buffer
        let prev = [4u32, 2, 99];
        let mut prev_out = [MaybeUninit::<u32>::uninit(); 4];
        let mut prev_len = MaybeUninit::<usize>::uninit();
        let mut prev_restored = MaybeUninit::<usize>::uninit();
        let mut prev_added = MaybeUninit::<usize>::uninit();
        let mut prev_missing = MaybeUninit::<usize>::uninit();
        let rc_prev_short = unsafe {
            narwhal_pure_core_bevel_previous_selection_v1(
                prev.as_ptr(),
                prev.len(),
                valid.as_ptr(),
                valid.len(),
                existing.as_ptr(),
                existing.len(),
                prev_out.as_mut_ptr().cast::<u32>(),
                1,
                prev_len.as_mut_ptr(),
                prev_restored.as_mut_ptr(),
                prev_added.as_mut_ptr(),
                prev_missing.as_mut_ptr(),
            )
        };
        assert_eq!(rc_prev_short, ERR_SHORT_BUFFER);
        assert_eq!(unsafe { prev_len.assume_init() }, 3);
        let rc_prev_ok = unsafe {
            narwhal_pure_core_bevel_previous_selection_v1(
                prev.as_ptr(),
                prev.len(),
                valid.as_ptr(),
                valid.len(),
                existing.as_ptr(),
                existing.len(),
                prev_out.as_mut_ptr().cast::<u32>(),
                prev_out.len(),
                prev_len.as_mut_ptr(),
                prev_restored.as_mut_ptr(),
                prev_added.as_mut_ptr(),
                prev_missing.as_mut_ptr(),
            )
        };
        assert_eq!(rc_prev_ok, OK);
        assert_eq!(unsafe { prev_out[0].assume_init() }, 1);
        assert_eq!(unsafe { prev_out[1].assume_init() }, 4);
        assert_eq!(unsafe { prev_out[2].assume_init() }, 2);
        assert_eq!(unsafe { prev_restored.assume_init() }, 2);
        assert_eq!(unsafe { prev_added.assume_init() }, 2);
        assert_eq!(unsafe { prev_missing.assume_init() }, 1);

        // ValidateEdit FFI with explicit edges and variable radii
        let edit_edges = [1u32, 3];
        let edit_radii = [0.5f64, 0.75, 0.5, 0.5];
        let edit_flags = EDIT_FLAG_HAS_BASE_RECIPE
            | EDIT_FLAG_TRIM_AND_JOIN
            | EDIT_FLAG_HAS_EXPLICIT_EDGES
            | EDIT_FLAG_HAS_EDGE_TARGETS
            | EDIT_FLAG_HAS_EDGE_RADII
            | EDIT_FLAG_HAS_EDGE_ENDPOINTS;
        let rc_edit = unsafe {
            narwhal_pure_core_bevel_validate_edit_v1(
                BEVEL_KIND_FILLET,
                BEVEL_KIND_FILLET,
                edit_flags,
                0.5,
                edit_edges.as_ptr(),
                edit_edges.len(),
                edit_edges.len(),
                edit_radii.as_ptr(),
                edit_edges.len(),
                edit_edges.len(),
            )
        };
        assert_eq!(rc_edit, EDIT_OK);
    }

    #[test]
    fn edge_chain_asymmetric_tangent_boundary_and_reversed_orientation() {
        // Independently derived angles: edge 1 arrives along 17 deg, edge 2 leaves along 20.5 deg
        // (exact angular deviation = 3.5 deg), and edge 2 is stored with reversed orientation
        // (sharing v1=20 with edge 1, so its entering direction is -t1).
        let a1 = 17.0_f64.to_radians();
        let a2 = 20.5_f64.to_radians();
        let t1 = [a1.dcos(), a1.dsin(), 0.0];
        let t2 = [a2.dcos(), a2.dsin(), 0.0];
        let p_mid = [3.7 * a1.dcos(), 3.7 * a1.dsin(), 1.25];
        let p_far = [p_mid[0] + 2.9 * t2[0], p_mid[1] + 2.9 * t2[1], 1.25];
        let edges = [
            make_edge(1, 10, 20, [0.0, 0.0, 1.25], p_mid, t1, t1),
            // Stored backwards: p0 = p_far, p1 = p_mid, t = -t2 so entering at p1 is -(-t2) = +t2.
            make_edge(
                2,
                30,
                20,
                p_far,
                p_mid,
                [-t2[0], -t2[1], 0.0],
                [-t2[0], -t2[1], 0.0],
            ),
        ];
        // Tolerance 3.0 deg < 3.5 deg -> must NOT chain
        assert_eq!(
            plan_edge_chain(&edges, 1, CONTINUITY_TANGENCY, DIRECTION_FORWARD, 3.0, 0.0)
                .unwrap()
                .edges,
            vec![1]
        );
        // Tolerance 4.0 deg > 3.5 deg -> MUST chain in forward order [1, 2]
        assert_eq!(
            plan_edge_chain(&edges, 1, CONTINUITY_TANGENCY, DIRECTION_FORWARD, 4.0, 0.0)
                .unwrap()
                .edges,
            vec![1, 2]
        );
    }

    #[test]
    fn face_edges_skips_tangent_and_seam_edges() {
        // Face has 4 boundary edges: 2 sharp creases (10, 12), 1 G1 tangent edge (11),
        // and 1 seam/degenerate edge (13). Only the 2 crease edges should be added.
        let plan = plan_face_edges(
            &[10, 11, 12, 13],
            &[0, EDGE_FLAG_TANGENT, 0, EDGE_FLAG_SEAM_OR_DEGENERATE],
            &[10, 11, 12, 13, 14],
            &[14],
        )
        .unwrap();
        assert_eq!(plan.merged, vec![14, 10, 12]);
        assert_eq!(plan.added_count, 2);
        assert_eq!(plan.skipped_seam_count, 2);
    }

    #[test]
    fn face_edges_skips_tangent_only_edge() {
        // Simulates a side face adjacent to a filleted edge: 3 crease edges + 1 G1 tangent edge.
        let plan = plan_face_edges(
            &[1, 2, 3, 4],
            &[0, EDGE_FLAG_TANGENT, 0, 0],
            &[1, 2, 3, 4, 5],
            &[],
        )
        .unwrap();
        assert_eq!(plan.merged, vec![1, 3, 4]);
        assert_eq!(plan.added_count, 3);
        assert_eq!(plan.skipped_seam_count, 1);
    }

    #[test]
    fn edge_chain_zero_tangent_terminates_cleanly_under_tangency() {
        // Pin the ABI contract: an undefined tangent crossing the C ABI as (0, 0, 0)
        // maps to None via unit3 and terminates Tangency chaining cleanly without
        // panicking or false-chaining (while Position still traverses the shared vertex).
        let leaving_zero = [
            make_edge(
                1,
                10,
                20,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ),
            make_edge(
                2,
                20,
                30,
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
        ];
        let plan_leave = plan_edge_chain(
            &leaving_zero,
            1,
            CONTINUITY_TANGENCY,
            DIRECTION_BOTH,
            180.0,
            0.0,
        )
        .unwrap();
        assert_eq!(plan_leave.edges, vec![1]);
        assert!(plan_leave.branch_points.is_empty());

        let entering_zero = [
            make_edge(
                1,
                10,
                20,
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
            make_edge(
                2,
                20,
                30,
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            ),
        ];
        let plan_enter = plan_edge_chain(
            &entering_zero,
            1,
            CONTINUITY_TANGENCY,
            DIRECTION_BOTH,
            180.0,
            0.0,
        )
        .unwrap();
        assert_eq!(plan_enter.edges, vec![1]);
        assert!(plan_enter.branch_points.is_empty());

        // Position continuity ignores tangents and still chains across vertex 20.
        let plan_pos = plan_edge_chain(
            &entering_zero,
            1,
            CONTINUITY_POSITION,
            DIRECTION_BOTH,
            1.0,
            0.0,
        )
        .unwrap();
        assert_eq!(plan_pos.edges, vec![1, 2]);

        // Also pin across the C ABI boundary.
        let mut out_edges = [MaybeUninit::<u32>::uninit(); 2];
        let mut out_edge_len = MaybeUninit::<usize>::uninit();
        let mut out_branches = [MaybeUninit::<f64>::uninit(); 3];
        let mut out_branch_len = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_bevel_edge_chain_v1(
                entering_zero.as_ptr(),
                entering_zero.len(),
                1,
                CONTINUITY_TANGENCY,
                DIRECTION_BOTH,
                180.0,
                0.0,
                out_edges.as_mut_ptr().cast::<u32>(),
                out_edges.len(),
                out_edge_len.as_mut_ptr(),
                out_branches.as_mut_ptr().cast::<f64>(),
                1,
                out_branch_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_edge_len.assume_init() }, 1);
        assert_eq!(unsafe { out_edges[0].assume_init() }, 1);
        assert_eq!(unsafe { out_branch_len.assume_init() }, 0);
    }
}
