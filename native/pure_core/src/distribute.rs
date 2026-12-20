//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure bounding-box distribution along an active CPlane axis for the
//! `Distribute` command (`Mode=Gap|Center`, `Spacing=Automatic`).
//!
//! Reuses `bounding_box::frame_bounds` and `bounding_box::union_bounds` to
//! measure each object and group in the active CPlane frame, spatially sorts
//! distribution units by axis centre (ties broken by document order), and
//! returns per-object world translation offsets so the first and last units do
//! not move and only the chosen CPlane axis component changes.

use crate::bounding_box::{decode_frame, frame_bounds, ranges_overlap_mixed, union_bounds, Frame};
use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};
use std::collections::HashMap;

const OK: i32 = 0;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_TOO_FEW: i32 = -5;

const MAX_OBJECTS: usize = 1_000_000;
const MAX_GROUP_IDS: usize = 10_000_000;
const AXIS_LEN_SQ_TOL: f64 = 1e-24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistributeAxis {
    X = 0,
    Y = 1,
    Z = 2,
}

impl DistributeAxis {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::X),
            1 => Some(Self::Y),
            2 => Some(Self::Z),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn vector(self, frame: Frame) -> [f64; 3] {
        match self {
            Self::X => frame.xaxis,
            Self::Y => frame.yaxis,
            Self::Z => frame.zaxis,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistributeMode {
    Gap = 0,
    Center = 1,
}

impl DistributeMode {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Gap),
            1 => Some(Self::Center),
            _ => None,
        }
    }
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            if ra < rb {
                self.parent[rb] = ra;
            } else {
                self.parent[ra] = rb;
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct UnitSummary {
    root: usize,
    doc_order: usize,
    lo: f64,
    hi: f64,
    center: f64,
    width: f64,
}

/// Compute per-object world translation vectors for `Distribute` (`Spacing=Automatic`).
///
/// `world_bounds` contains `6 * object_count` packed `[min_x, min_y, min_z, max_x, max_y, max_z]`
/// values in document order. `group_offsets` has length `object_count + 1` and slices
/// `group_ids` for each object's group indices; objects sharing any group index (transitively)
/// move together as one distribution unit.
///
/// OURS:
/// - Bounding boxes are measured in the active CPlane frame.
/// - Sort key is the unit's bounding-box centre along `axis`, ties broken by document order.
/// - The first and last units do not move; only the chosen CPlane axis component changes.
pub fn distribute_objects(
    world_bounds: &[f64],
    group_offsets: &[usize],
    group_ids: &[i32],
    frame: Frame,
    axis: DistributeAxis,
    mode: DistributeMode,
) -> Result<(Vec<[f64; 3]>, usize), i32> {
    distribute_spaced(
        world_bounds,
        group_offsets,
        group_ids,
        frame,
        axis,
        mode,
        None,
    )
}

/// [`distribute_objects`] with `Spacing=Distance` (NEW; the reference help: "Specifies the
/// desired spacing"): with `spacing` the first unit stays and every later one, the last
/// included, is placed `spacing` after its predecessor -- between box edges (Gap) or box
/// centres (Center). `None` is `Spacing=Automatic`. `spacing` must be finite.
pub fn distribute_spaced(
    world_bounds: &[f64],
    group_offsets: &[usize],
    group_ids: &[i32],
    frame: Frame,
    axis: DistributeAxis,
    mode: DistributeMode,
    spacing: Option<f64>,
) -> Result<(Vec<[f64; 3]>, usize), i32> {
    if spacing.is_some_and(|s| !s.is_finite()) {
        return Err(ERR_INPUT);
    }
    if !world_bounds.len().is_multiple_of(6) {
        return Err(ERR_INPUT);
    }
    let object_count = world_bounds.len() / 6;
    if object_count > MAX_OBJECTS || group_ids.len() > MAX_GROUP_IDS {
        return Err(ERR_INPUT);
    }
    if group_offsets.len() != object_count.saturating_add(1) {
        return Err(ERR_INPUT);
    }
    if object_count == 0 {
        return Err(ERR_TOO_FEW);
    }
    if group_offsets[0] != 0 || group_offsets[object_count] != group_ids.len() {
        return Err(ERR_INPUT);
    }
    for pair in group_offsets.windows(2) {
        if pair[0] > pair[1] {
            return Err(ERR_INPUT);
        }
    }

    let axis_vec = axis.vector(frame);
    let len_sq = axis_vec[0] * axis_vec[0] + axis_vec[1] * axis_vec[1] + axis_vec[2] * axis_vec[2];
    if !len_sq.is_finite() || len_sq <= AXIS_LEN_SQ_TOL {
        return Err(ERR_INPUT);
    }

    // Project every object's world box into the active CPlane frame.
    let (raw_boxes, _) = world_bounds.as_chunks::<6>();
    let mut obj_frame_bounds: Vec<[f64; 6]> = Vec::with_capacity(object_count);
    for b in raw_boxes {
        let min = [b[0], b[1], b[2]];
        let max = [b[3], b[4], b[5]];
        if min[0] > max[0] || min[1] > max[1] || min[2] > max[2] {
            return Err(ERR_INPUT);
        }
        let Some(fb) = frame_bounds(min, max, frame) else {
            return Err(ERR_INPUT);
        };
        obj_frame_bounds.push(fb);
    }

    // Partition objects into connected group components (singletons if ungrouped).
    let mut uf = UnionFind::new(object_count);
    let mut first_with_group: HashMap<i32, usize> = HashMap::new();
    for obj_idx in 0..object_count {
        let start = group_offsets[obj_idx];
        let end = group_offsets[obj_idx + 1];
        for &gid in &group_ids[start..end] {
            if let Some(&first_idx) = first_with_group.get(&gid) {
                uf.union(first_idx, obj_idx);
            } else {
                first_with_group.insert(gid, obj_idx);
            }
        }
    }

    // Collect members per unit root in deterministic document order.
    let mut root_to_members: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut root_order: Vec<usize> = Vec::new();
    for obj_idx in 0..object_count {
        let root = uf.find(obj_idx);
        match root_to_members.get_mut(&root) {
            Some(members) => members.push(obj_idx),
            None => {
                root_order.push(root);
                root_to_members.insert(root, vec![obj_idx]);
            }
        }
    }

    let unit_count = root_order.len();
    if unit_count < 3 {
        return Err(ERR_TOO_FEW);
    }

    // Build per-unit CPlane bounding boxes using bounding_box::union_bounds.
    let ax = axis.index();
    let mut units: Vec<UnitSummary> = Vec::with_capacity(unit_count);
    let mut packed = Vec::new();
    for &root in &root_order {
        let Some(members) = root_to_members.get(&root) else {
            return Err(ERR_INPUT);
        };
        packed.clear();
        packed.reserve(members.len().saturating_mul(6));
        for &idx in members {
            packed.extend_from_slice(&obj_frame_bounds[idx]);
        }
        let ub = union_bounds(&packed).map_err(|_| ERR_INPUT)?;
        let lo = ub[ax];
        let hi = ub[3 + ax];
        let center = 0.5 * (lo + hi);
        let width = hi - lo;
        if !center.is_finite() || !width.is_finite() || width < 0.0 {
            return Err(ERR_INPUT);
        }
        units.push(UnitSummary {
            root,
            doc_order: members[0],
            lo,
            hi,
            center,
            width,
        });
    }

    // OURS: spatial sort by box centre along the axis; ties broken by document order.
    units.sort_by(|a, b| {
        a.center
            .total_cmp(&b.center)
            .then_with(|| a.doc_order.cmp(&b.doc_order))
    });

    // Compute per-unit scalar displacement along the chosen CPlane axis.
    let mut unit_deltas: Vec<(usize, f64)> = Vec::with_capacity(unit_count);
    unit_deltas.push((units[0].root, 0.0));
    let span_count = (unit_count - 1) as f64;
    if let Some(step) = spacing {
        let mut cursor = match mode {
            DistributeMode::Center => units[0].center,
            DistributeMode::Gap => units[0].hi,
        };
        for unit in units.iter().skip(1) {
            let delta = match mode {
                DistributeMode::Center => {
                    cursor += step;
                    cursor - unit.center
                }
                DistributeMode::Gap => {
                    let target_lo = cursor + step;
                    cursor = target_lo + unit.width;
                    target_lo - unit.lo
                }
            };
            if !delta.is_finite() {
                return Err(ERR_INPUT);
            }
            unit_deltas.push((unit.root, delta));
        }
    } else {
        match mode {
            DistributeMode::Center => {
                let first_center = units[0].center;
                let last_center = units[unit_count - 1].center;
                let step = (last_center - first_center) / span_count;
                if !step.is_finite() {
                    return Err(ERR_INPUT);
                }
                for (k, unit) in units.iter().enumerate().take(unit_count - 1).skip(1) {
                    let target_center = first_center + step * (k as f64);
                    let delta = target_center - unit.center;
                    if !delta.is_finite() {
                        return Err(ERR_INPUT);
                    }
                    unit_deltas.push((unit.root, delta));
                }
            }
            DistributeMode::Gap => {
                let first_max = units[0].hi;
                let last_min = units[unit_count - 1].lo;
                let mut middle_widths = 0.0;
                for unit in units.iter().take(unit_count - 1).skip(1) {
                    middle_widths += unit.width;
                }
                let free_span = last_min - first_max - middle_widths;
                let gap = free_span / span_count;
                if !gap.is_finite() {
                    return Err(ERR_INPUT);
                }
                let mut cursor = first_max;
                for unit in units.iter().take(unit_count - 1).skip(1) {
                    let target_lo = cursor + gap;
                    let delta = target_lo - unit.lo;
                    if !delta.is_finite() {
                        return Err(ERR_INPUT);
                    }
                    unit_deltas.push((unit.root, delta));
                    cursor = target_lo + unit.width;
                }
            }
        }
        unit_deltas.push((units[unit_count - 1].root, 0.0));
    }

    // Map each unit's scalar displacement to world translation vectors for all member objects.
    let mut offsets = vec![[0.0_f64; 3]; object_count];
    for (root, delta) in unit_deltas {
        let scale = delta / len_sq;
        let world_delta = [
            scale * axis_vec[0],
            scale * axis_vec[1],
            scale * axis_vec[2],
        ];
        if !world_delta.iter().all(|v| v.is_finite()) {
            return Err(ERR_INPUT);
        }
        if let Some(members) = root_to_members.get(&root) {
            for &idx in members {
                offsets[idx] = world_delta;
            }
        }
    }

    Ok((offsets, unit_count))
}

/// Compute per-object world translation vectors for `Distribute` (`Spacing=Automatic`).
///
/// Writes `3 * object_count` `f64`s (`[dx, dy, dz]` per object in input order) into `out_offsets`
/// (`capacity >= 3 * object_count`) and writes the distribution-unit count (with groups counted
/// once) into `out_unit_count` when non-null.
///
/// Returns:
/// - `0` on success
/// - `-1` on null/misaligned/overlapping pointers
/// - `-2` on invalid/non-finite inputs or degenerate axis
/// - `-3` on insufficient output capacity
/// - `-5` when fewer than 3 distribution units (groups counted once) are provided
///
/// No output is written on any error.
///
/// # Safety
/// All non-empty input pointers must reference initialized arrays of the declared lengths;
/// `out_offsets` must reference `capacity` writable `f64` values; `out_unit_count` must be
/// null or reference a writable `usize`; outputs must not overlap any input or each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_distribute_v1(
    world_bounds: *const f64,
    object_count: usize,
    group_offsets: *const usize,
    group_ids: *const i32,
    group_id_count: usize,
    frame: *const f64,
    has_zaxis: u32,
    axis: u32,
    mode: u32,
    out_offsets: *mut f64,
    capacity: usize,
    out_unit_count: *mut usize,
) -> i32 {
    if has_zaxis > 1 {
        return ERR_INPUT;
    }
    let Some(axis_enum) = DistributeAxis::from_u32(axis) else {
        return ERR_INPUT;
    };
    let Some(mode_enum) = DistributeMode::from_u32(mode) else {
        return ERR_INPUT;
    };
    if object_count > MAX_OBJECTS || group_id_count > MAX_GROUP_IDS {
        return ERR_INPUT;
    }
    let Some(needed_out) = object_count.checked_mul(3) else {
        return ERR_SIZE;
    };
    if capacity < needed_out {
        return ERR_SIZE;
    }
    let Some(bounds_len) = object_count.checked_mul(6) else {
        return ERR_INPUT;
    };
    let Some(offsets_len) = object_count.checked_add(1) else {
        return ERR_INPUT;
    };
    let frame_len = if has_zaxis == 1 { 12 } else { 9 };

    let Some(bounds_s) = (unsafe { checked_slice(world_bounds, bounds_len) }) else {
        return ERR_NULL;
    };
    let Some(group_off_s) = (unsafe { checked_slice(group_offsets, offsets_len) }) else {
        return ERR_NULL;
    };
    let Some(group_id_s) = (unsafe { checked_slice(group_ids, group_id_count) }) else {
        return ERR_NULL;
    };
    let Some(frame_s) = (unsafe { checked_slice(frame, frame_len) }) else {
        return ERR_NULL;
    };

    if !raw_span_is_valid(out_offsets.cast_const(), needed_out) {
        return ERR_NULL;
    }
    if ranges_overlap_mixed(
        world_bounds,
        bounds_len,
        out_offsets.cast_const(),
        needed_out,
    ) || ranges_overlap_mixed(
        group_offsets,
        offsets_len,
        out_offsets.cast_const(),
        needed_out,
    ) || ranges_overlap_mixed(
        group_ids,
        group_id_count,
        out_offsets.cast_const(),
        needed_out,
    ) || ranges_overlap_mixed(frame, frame_len, out_offsets.cast_const(), needed_out)
    {
        return ERR_NULL;
    }
    if !out_unit_count.is_null()
        && (!raw_span_is_valid(out_unit_count.cast_const(), 1)
            || ranges_overlap_mixed(
                out_offsets.cast_const(),
                needed_out,
                out_unit_count.cast_const(),
                1,
            )
            || ranges_overlap_mixed(world_bounds, bounds_len, out_unit_count.cast_const(), 1)
            || ranges_overlap_mixed(group_offsets, offsets_len, out_unit_count.cast_const(), 1)
            || ranges_overlap_mixed(group_ids, group_id_count, out_unit_count.cast_const(), 1)
            || ranges_overlap_mixed(frame, frame_len, out_unit_count.cast_const(), 1))
    {
        return ERR_NULL;
    }

    let Some(decoded_frame) = decode_frame(frame_s, has_zaxis) else {
        return ERR_INPUT;
    };

    let (offsets, unit_count) = match distribute_objects(
        bounds_s,
        group_off_s,
        group_id_s,
        decoded_frame,
        axis_enum,
        mode_enum,
    ) {
        Ok(res) => res,
        Err(code) => return code,
    };

    let Some(out_s) = (unsafe { checked_slice_mut(out_offsets, needed_out) }) else {
        return ERR_NULL;
    };
    for (i, d) in offsets.iter().enumerate() {
        let base = i * 3;
        out_s[base] = d[0];
        out_s[base + 1] = d[1];
        out_s[base + 2] = d[2];
    }
    if !out_unit_count.is_null() {
        unsafe {
            *out_unit_count = unit_count;
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world_frame() -> Frame {
        Frame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            zaxis: [0.0, 0.0, 1.0],
        }
    }

    fn unit_box_at_x(x: f64) -> [f64; 6] {
        [x, 0.0, 0.0, x + 1.0, 1.0, 1.0]
    }

    fn pack(boxes: &[[f64; 6]]) -> Vec<f64> {
        let mut out = Vec::with_capacity(boxes.len() * 6);
        for b in boxes {
            out.extend_from_slice(b);
        }
        out
    }

    fn approx(a: [f64; 3], b: [f64; 3], tol: f64) {
        for k in 0..3 {
            assert!(
                (a[k] - b[k]).abs() <= tol,
                "axis {k}: got {:?}, expected {:?}",
                a,
                b
            );
        }
    }

    /// NEW Spacing=Distance: the first unit stays, every later one (the last included)
    /// sits `spacing` after its predecessor.
    #[test]
    fn spacing_distance_places_every_later_unit() {
        let bounds = pack(&[unit_box_at_x(0.0), unit_box_at_x(7.0), unit_box_at_x(3.0)]);
        let offsets = [0, 0, 0, 0];
        let run = |mode| {
            distribute_spaced(
                &bounds,
                &offsets,
                &[],
                world_frame(),
                DistributeAxis::X,
                mode,
                Some(2.0),
            )
            .expect("spaced")
            .0
        };
        // Gap 2: [0,1] stays, then [3,4] (sorted second, no move), then [6,7] (from 7: -1).
        let g = run(DistributeMode::Gap);
        approx(g[0], [0.0; 3], 1e-12);
        approx(g[2], [0.0; 3], 1e-12);
        approx(g[1], [-1.0, 0.0, 0.0], 1e-12);
        // Center 2: centres 0.5 -> 2.5 -> 4.5.
        let c = run(DistributeMode::Center);
        approx(c[2], [-1.0, 0.0, 0.0], 1e-12);
        approx(c[1], [-3.0, 0.0, 0.0], 1e-12);
        assert_eq!(
            distribute_spaced(
                &bounds,
                &offsets,
                &[],
                world_frame(),
                DistributeAxis::X,
                DistributeMode::Gap,
                Some(f64::NAN)
            ),
            Err(ERR_INPUT)
        );
    }

    #[test]
    fn acceptance_three_unit_boxes_center_and_gap() {
        let bounds = pack(&[unit_box_at_x(0.0), unit_box_at_x(1.5), unit_box_at_x(10.0)]);
        let offsets = [0, 0, 0, 0];

        // Center: centers 0.5, 2.0, 10.5 -> middle moves to center 5.5 (delta +3.5).
        let (c_res, c_units) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Center,
        )
        .expect("center distribute");
        assert_eq!(c_units, 3);
        approx(c_res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(c_res[1], [3.5, 0.0, 0.0], 1e-12);
        approx(c_res[2], [0.0, 0.0, 0.0], 1e-12);

        // Gap: free span = 10 - 1 - 1 = 8, gap = 4 -> middle min corner at 5.0 (delta +3.5).
        let (g_res, g_units) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Gap,
        )
        .expect("gap distribute");
        assert_eq!(g_units, 3);
        approx(g_res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(g_res[1], [3.5, 0.0, 0.0], 1e-12);
        approx(g_res[2], [0.0, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn asymmetric_widths_distinguish_center_from_gap_and_min_corner() {
        // Box 0: x in [0, 2] (center 1.0, width 2)
        // Box 1: x in [3, 4] (center 3.5, width 1)
        // Box 2: x in [10, 14] (center 12.0, width 4)
        let bounds = pack(&[
            [0.0, 0.0, 0.0, 2.0, 1.0, 1.0],
            [3.0, 0.0, 0.0, 4.0, 1.0, 1.0],
            [10.0, 0.0, 0.0, 14.0, 1.0, 1.0],
        ]);
        let offsets = [0, 0, 0, 0];

        // Center: first center = 1.0, last center = 12.0 -> target middle center = 6.5.
        // Middle currently has center 3.5 -> delta = +3.0 (new min = 6.0, max = 7.0).
        // (If min corners were mistakenly used, target min would be (0+10)/2 = 5.0, delta = +2.0.)
        let (c_res, _) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Center,
        )
        .expect("center distribute");
        approx(c_res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(c_res[1], [3.0, 0.0, 0.0], 1e-12);
        approx(c_res[2], [0.0, 0.0, 0.0], 1e-12);

        // Gap: free span = 10 - 2 - 1 = 7 -> gap = 3.5 -> target middle min = 2 + 3.5 = 5.5.
        // Middle currently has min 3.0 -> delta = +2.5.
        let (g_res, _) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Gap,
        )
        .expect("gap distribute");
        approx(g_res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(g_res[1], [2.5, 0.0, 0.0], 1e-12);
        approx(g_res[2], [0.0, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn unsorted_selection_order_matches_sorted_result() {
        let bounds = pack(&[unit_box_at_x(10.0), unit_box_at_x(0.0), unit_box_at_x(1.5)]);
        let offsets = [0, 0, 0, 0];
        let (res, units) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Center,
        )
        .expect("unsorted center");
        assert_eq!(units, 3);
        approx(res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(res[1], [0.0, 0.0, 0.0], 1e-12);
        approx(res[2], [3.5, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn group_moves_as_single_unit_and_counts_once() {
        // Unit A: [0, 1]
        // Unit B (group 7): two boxes [2, 3] and [3.5, 4.5] -> union [2, 4.5] (width 2.5, center 3.25)
        // Unit C: [12, 13]
        let bounds = pack(&[
            unit_box_at_x(0.0),
            unit_box_at_x(2.0),
            unit_box_at_x(3.5),
            unit_box_at_x(12.0),
        ]);
        let group_offsets = [0, 0, 1, 2, 2];
        let group_ids = [7, 7];

        // Gap: free span = 12 - 1 - 2.5 = 8.5 -> gap = 4.25 -> target lo = 5.25 -> delta = +3.25.
        let (res, units) = distribute_objects(
            &bounds,
            &group_offsets,
            &group_ids,
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Gap,
        )
        .expect("group gap");
        assert_eq!(units, 3);
        approx(res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(res[1], [3.25, 0.0, 0.0], 1e-12);
        approx(res[2], [3.25, 0.0, 0.0], 1e-12);
        approx(res[3], [0.0, 0.0, 0.0], 1e-12);

        // Two grouped boxes + one standalone = 2 units -> refused with ERR_TOO_FEW.
        let two_units = pack(&[unit_box_at_x(0.0), unit_box_at_x(2.0), unit_box_at_x(10.0)]);
        let err = distribute_objects(
            &two_units,
            &[0, 1, 2, 2],
            &[7, 7],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Gap,
        )
        .expect_err("fewer than 3 units must fail");
        assert_eq!(err, ERR_TOO_FEW);
    }

    #[test]
    fn rotated_cplane_moves_only_along_chosen_cplane_axis() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let frame = Frame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [s, s, 0.0],
            yaxis: [-s, s, 0.0],
            zaxis: [0.0, 0.0, 1.0],
        };
        // Three point-like boxes at u = 0, u = 2, u = 10 along CPlane XAxis (v = 0, w = 0).
        let pt = |u: f64| [u * s, u * s, 0.0, u * s, u * s, 0.0];
        let bounds = pack(&[pt(0.0), pt(2.0), pt(10.0)]);
        let offsets = [0, 0, 0, 0];
        let (res, units) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            frame,
            DistributeAxis::X,
            DistributeMode::Center,
        )
        .expect("rotated cplane");
        assert_eq!(units, 3);
        // Middle moves from u=2 to u=5 -> delta_u = +3 -> world (+3s, +3s, 0).
        approx(res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(res[1], [3.0 * s, 3.0 * s, 0.0], 1e-12);
        approx(res[2], [0.0, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn yaxis_and_zaxis_world_frame() {
        let offsets = [0, 0, 0, 0];
        let y_bounds = pack(&[
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [0.0, 2.0, 0.0, 1.0, 3.0, 1.0],
            [0.0, 10.0, 0.0, 1.0, 11.0, 1.0],
        ]);
        let (y_res, y_units) = distribute_objects(
            &y_bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::Y,
            DistributeMode::Center,
        )
        .expect("yaxis center");
        assert_eq!(y_units, 3);
        approx(y_res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(y_res[1], [0.0, 3.0, 0.0], 1e-12);
        approx(y_res[2], [0.0, 0.0, 0.0], 1e-12);

        let z_bounds = pack(&[
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [0.0, 0.0, 1.0, 1.0, 1.0, 2.0],
            [0.0, 0.0, 10.0, 1.0, 1.0, 11.0],
        ]);
        let (z_res, z_units) = distribute_objects(
            &z_bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::Z,
            DistributeMode::Center,
        )
        .expect("zaxis center");
        assert_eq!(z_units, 3);
        approx(z_res[0], [0.0, 0.0, 0.0], 1e-12);
        approx(z_res[1], [0.0, 0.0, 4.0], 1e-12);
        approx(z_res[2], [0.0, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn ties_in_center_broken_by_document_order() {
        // Two boxes with identical center 5.0 (width 2 and width 4), plus anchors at 0..1 and 20..21.
        let bounds = pack(&[
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [4.0, 0.0, 0.0, 6.0, 1.0, 1.0], // doc_order 1, center 5, width 2
            [3.0, 0.0, 0.0, 7.0, 1.0, 1.0], // doc_order 2, center 5, width 4
            [20.0, 0.0, 0.0, 21.0, 1.0, 1.0],
        ]);
        let offsets = [0, 0, 0, 0, 0];
        // Gap: free span = 20 - 1 - (2 + 4) = 13 -> gap = 13/3.
        // Order: 0, 1, 2, 3.
        // Unit 1 target_lo = 1 + 13/3 = 16/3 -> delta = 16/3 - 4 = 4/3.
        // Unit 2 target_lo = 16/3 + 2 + 13/3 = 35/3 -> delta = 35/3 - 3 = 26/3.
        let (res, _) = distribute_objects(
            &bounds,
            &offsets,
            &[],
            world_frame(),
            DistributeAxis::X,
            DistributeMode::Gap,
        )
        .expect("tie break");
        approx(res[1], [4.0 / 3.0, 0.0, 0.0], 1e-12);
        approx(res[2], [26.0 / 3.0, 0.0, 0.0], 1e-12);
    }

    #[test]
    fn ffi_safety_rejects_bad_pointers_overlap_and_capacity_without_writing() {
        let bounds = pack(&[unit_box_at_x(0.0), unit_box_at_x(1.5), unit_box_at_x(10.0)]);
        let group_offsets = [0usize, 0, 0, 0];
        let frame = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let mut out = [99.0_f64; 9];
        let mut units = 77usize;

        // Insufficient capacity
        let rc = unsafe {
            narwhal_pure_core_distribute_v1(
                bounds.as_ptr(),
                3,
                group_offsets.as_ptr(),
                std::ptr::null(),
                0,
                frame.as_ptr(),
                1,
                0,
                1,
                out.as_mut_ptr(),
                8,
                &mut units,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(out, [99.0; 9]);
        assert_eq!(units, 77);

        // Null bounds
        let rc = unsafe {
            narwhal_pure_core_distribute_v1(
                std::ptr::null(),
                3,
                group_offsets.as_ptr(),
                std::ptr::null(),
                0,
                frame.as_ptr(),
                1,
                0,
                1,
                out.as_mut_ptr(),
                9,
                &mut units,
            )
        };
        assert_eq!(rc, ERR_NULL);
        assert_eq!(out, [99.0; 9]);
        assert_eq!(units, 77);

        // Overlap between bounds and out_offsets
        let mut aliased = bounds.clone();
        let rc = unsafe {
            narwhal_pure_core_distribute_v1(
                aliased.as_ptr(),
                3,
                group_offsets.as_ptr(),
                std::ptr::null(),
                0,
                frame.as_ptr(),
                1,
                0,
                1,
                aliased.as_mut_ptr(),
                9,
                &mut units,
            )
        };
        assert_eq!(rc, ERR_NULL);

        // Success path
        let rc = unsafe {
            narwhal_pure_core_distribute_v1(
                bounds.as_ptr(),
                3,
                group_offsets.as_ptr(),
                std::ptr::null(),
                0,
                frame.as_ptr(),
                1,
                0,
                1,
                out.as_mut_ptr(),
                9,
                &mut units,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(units, 3);
        approx([out[0], out[1], out[2]], [0.0, 0.0, 0.0], 1e-12);
        approx([out[3], out[4], out[5]], [3.5, 0.0, 0.0], 1e-12);
        approx([out[6], out[7], out[8]], [0.0, 0.0, 0.0], 1e-12);
    }
    #[test]
    fn axis_from_u32_maps_documented_codes_and_refuses_others() {
        // DistributeAxis declares exactly three variants with discriminants
        // X = 0, Y = 1, Z = 2, so the only representable u32 codes are 0, 1, 2:
        //   0 -> X, 1 -> Y, 2 -> Z, and everything else (3, u32::MAX) -> None.
        assert_eq!(DistributeAxis::from_u32(0), Some(DistributeAxis::X));
        assert_eq!(DistributeAxis::from_u32(1), Some(DistributeAxis::Y));
        assert_eq!(DistributeAxis::from_u32(2), Some(DistributeAxis::Z));
        assert_eq!(DistributeAxis::from_u32(3), None);
        assert_eq!(DistributeAxis::from_u32(u32::MAX), None);
    }

    #[test]
    fn mode_from_u32_maps_documented_codes_and_refuses_others() {
        // DistributeMode declares exactly two variants, Gap = 0 and Center = 1, so
        //   0 -> Gap, 1 -> Center, and everything else (2, u32::MAX) -> None.
        assert_eq!(DistributeMode::from_u32(0), Some(DistributeMode::Gap));
        assert_eq!(DistributeMode::from_u32(1), Some(DistributeMode::Center));
        assert_eq!(DistributeMode::from_u32(2), None);
        assert_eq!(DistributeMode::from_u32(u32::MAX), None);
    }
}
