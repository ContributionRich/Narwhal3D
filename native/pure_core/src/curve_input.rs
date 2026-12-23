//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Rules for the curves a command accepts as input: which references are well formed,
//! which segment or edge of an object they may name, when a remembered pick is stale, and
//! in what order individually picked curves were accepted.
//!
//! OURS: a reference is an object name, `('segment', owner, zero-based index)` or
//! `('edge', owner, one-based topology id)`. The host reads the document, passes what it
//! found and copies the exact curve; it decides none of the refusals. A display proxy's
//! facets are never an edge source, and an ambiguous selection order is refused, not
//! guessed.

use crate::{checked_slice, raw_span_is_valid};
use std::collections::BTreeSet;
use std::mem::size_of;

pub const OK: i32 = 0;
/// Invalid pointers, sizes, flags or text.
pub const ERR_PROTOCOL: i32 = -1;

/// The object name is blank.
pub const REF_BLANK_NAME: i32 = 1;
/// The kind is not one this reference form knows.
pub const REF_KIND: i32 = 2;
/// The owner is not a non-blank name.
pub const REF_OWNER: i32 = 3;
/// The index is not an integer, or is below the kind's first index.
pub const REF_INDEX: i32 = 4;

/// The curve is not made of segments.
pub const SEGMENT_CLASS: i32 = 1;
/// A straight-run curve whose exact vertices the host could not read.
pub const SEGMENT_NO_VERTICES: i32 = 2;
pub const SEGMENT_RANGE: i32 = 3;
pub const SEGMENT_ZERO_LENGTH: i32 = 4;

/// The object has no edges to name.
pub const EDGE_CLASS: i32 = 1;
/// The object is a display proxy and its exact shape is not available.
pub const EDGE_NO_EXACT_SOURCE: i32 = 2;
/// The current topology has no edge with this id.
pub const EDGE_ID: i32 = 3;

pub const PICK_DOCUMENT: i32 = 1;
pub const PICK_MISSING: i32 = 2;
pub const PICK_CHANGED: i32 = 3;

/// Several objects were selected at once.
pub const ORDER_BATCH: i32 = 1;
/// The selection was replaced or restored outside the pick sequence.
pub const ORDER_RESTORED: i32 = 2;
/// The selection holds an object that was never picked individually.
pub const ORDER_UNACCEPTED: i32 = 3;
/// The selection and the accepted picks are not the same objects.
pub const ORDER_MISMATCH: i32 = 4;
/// The sequence was already refused.
pub const ORDER_REFUSED: i32 = 5;

const FLAG_BATCH: u32 = 1;
const FLAG_REFUSED: u32 = 2;
const FLAG_RESTORED: u32 = 4;

const MAX_TEXT_BYTES: usize = 1 << 20;
const MAX_ITEMS: usize = 1 << 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefForm {
    /// A whole object by name.
    Name,
    /// A stored `(kind, owner, index)` reference.
    Stored,
    /// A `(owner, kind, index)` triple as the viewport reports it.
    Selected,
}

/// Blank as the names were always tested: Unicode white space and the ASCII separators
/// U+001C..U+001F.
fn is_blank(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Check one reference. `kind`, `owner` and `index` are `None` when the host's value has
/// the wrong type. An index is only checked against its first value here; the current
/// geometry decides the last one.
pub fn check_reference(
    form: RefForm,
    kind: Option<&str>,
    owner: Option<&str>,
    index: Option<i64>,
) -> Result<(), i32> {
    let named = owner.is_some_and(|name| !is_blank(name));
    let first = match (form, kind) {
        (RefForm::Name, _) => return if named { Ok(()) } else { Err(REF_BLANK_NAME) },
        (RefForm::Stored, Some("segment")) | (RefForm::Selected, Some("Segment")) => 0,
        (RefForm::Stored, Some("edge")) | (RefForm::Selected, Some("Edge")) => 1,
        _ => return Err(REF_KIND),
    };
    if !named {
        return Err(REF_OWNER);
    }
    match index {
        Some(value) if value >= first => Ok(()),
        _ => Err(REF_INDEX),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SegmentSource<'a> {
    /// A joined curve with this many segments, which the host copies by index.
    Joined(usize),
    /// Straight runs through these vertices; `None` when they could not be read.
    Vertices(Option<&'a [[f64; 3]]>),
    Other,
}

/// The ends of straight segment `index`, or `None` for a joined curve's own segment.
///
/// Indices are the curve's ORIGINAL ones: a zero-length run keeps its number and is
/// refused, because skipping it would move every later pick to the wrong segment.
pub fn segment(source: SegmentSource, index: u64) -> Result<Option<[[f64; 3]; 2]>, i32> {
    let at = |count: usize| {
        usize::try_from(index)
            .ok()
            .filter(|&i| i < count)
            .ok_or(SEGMENT_RANGE)
    };
    match source {
        SegmentSource::Other => Err(SEGMENT_CLASS),
        SegmentSource::Joined(count) => at(count).map(|_| None),
        SegmentSource::Vertices(None) => Err(SEGMENT_NO_VERTICES),
        SegmentSource::Vertices(Some(points)) => {
            let i = at(points.len().saturating_sub(1))?;
            let ends = [points[i], points[i + 1]];
            if ends[0] == ends[1] {
                return Err(SEGMENT_ZERO_LENGTH);
            }
            Ok(Some(ends))
        }
    }
}

/// Whether an object's own faces are only a display proxy of an exact shape. `Err` for an
/// object without edges.
pub fn is_proxy(has_edges: bool, has_master_key: bool, representation: &str) -> Result<bool, i32> {
    if !has_edges {
        return Err(EDGE_CLASS);
    }
    Ok(has_master_key || matches!(representation, "analytic-master" | "mesh-derived"))
}

/// May `source` supply the edges? A proxy needs its exact master or recipe shape.
pub fn check_edge_source(proxy: bool, source: Option<&str>, has_topology: bool) -> Result<(), i32> {
    if proxy && !(has_topology && matches!(source, Some("master" | "recipe"))) {
        return Err(EDGE_NO_EXACT_SOURCE);
    }
    Ok(())
}

/// May edge `id` be taken from this topology? Ids need not be contiguous (a cone's are 2
/// and 3), so membership decides, never the count.
pub fn check_edge(proxy: bool, source: Option<&str>, ids: &[u64], id: u64) -> Result<(), i32> {
    if !ids.contains(&id) {
        return Err(EDGE_ID);
    }
    check_edge_source(proxy, source, true)
}

/// Is a remembered pick still the object that was picked? `current` is the picked object's
/// present content fingerprint, `None` when the object is gone.
pub fn check_pick(same_document: bool, current: Option<&str>, picked: &str) -> Result<(), i32> {
    match current {
        _ if !same_document => Err(PICK_DOCUMENT),
        None => Err(PICK_MISSING),
        Some(now) if now != picked => Err(PICK_CHANGED),
        Some(_) => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickAction {
    Replace,
    Add,
    Other,
}

/// One selection event as the host saw it. Ids are any numbers that are equal exactly for
/// equal objects.
#[derive(Clone, Copy, Debug)]
pub struct PickEvent<'a> {
    pub accepted: &'a [u32],
    pub selected: &'a [u32],
    pub picked: Option<u32>,
    pub action: PickAction,
    /// Several objects were selected at once.
    pub batch: bool,
    /// An earlier event was refused.
    pub refused: bool,
    /// The selection changed since the last accepted event, outside the sequence.
    pub restored: bool,
}

/// The accepted order after an event, as positions in `accepted`; `accepted.len()` is the
/// newly picked object. The code is `OK` or the reason the order is now ambiguous.
///
/// An object picked again keeps its first pick, so content that changed in between is
/// still found stale later.
pub fn observe_pick(event: &PickEvent) -> (Vec<usize>, i32) {
    let known = event.accepted;
    let unchanged = || (0..known.len()).collect::<Vec<_>>();
    if event.batch {
        return (unchanged(), ORDER_BATCH);
    }
    let selected: BTreeSet<u32> = event.selected.iter().copied().collect();
    let picked = event.picked.filter(|id| selected.contains(id));
    let order: Vec<usize> = if event.action == PickAction::Replace {
        picked
            .map(|id| known.iter().rposition(|&k| k == id).unwrap_or(known.len()))
            .into_iter()
            .collect()
    } else {
        let unaccepted = selected
            .iter()
            .any(|id| !known.contains(id) && event.picked != Some(*id));
        if event.refused || event.restored || unaccepted {
            return (unchanged(), ORDER_UNACCEPTED);
        }
        let mut kept: Vec<usize> = (0..known.len())
            .filter(|&i| selected.contains(&known[i]))
            .collect();
        if event.action == PickAction::Add && picked.is_some_and(|id| !known.contains(&id)) {
            kept.push(known.len());
        }
        kept
    };
    let accepted: BTreeSet<u32> = order
        .iter()
        .filter_map(|&i| known.get(i).copied().or(picked))
        .collect();
    let code = if accepted == selected {
        OK
    } else {
        ORDER_MISMATCH
    };
    (order, code)
}

/// May the accepted order be used for the present selection?
pub fn check_order(
    accepted: &[u32],
    selected: &[u32],
    refused: bool,
    restored: bool,
) -> Result<(), i32> {
    if refused {
        return Err(ORDER_REFUSED);
    }
    let same = accepted.iter().collect::<BTreeSet<_>>() == selected.iter().collect();
    if restored || !same {
        return Err(ORDER_RESTORED);
    }
    Ok(())
}

fn code(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or(OK)
}

/// Null is `Ok(None)`: the host has no such text.
unsafe fn text<'a>(data: *const u8, len: usize) -> Result<Option<&'a str>, i32> {
    if data.is_null() {
        return if len == 0 {
            Ok(None)
        } else {
            Err(ERR_PROTOCOL)
        };
    }
    if len > MAX_TEXT_BYTES {
        return Err(ERR_PROTOCOL);
    }
    let bytes = unsafe { checked_slice(data, len) }.ok_or(ERR_PROTOCOL)?;
    std::str::from_utf8(bytes)
        .map(Some)
        .map_err(|_| ERR_PROTOCOL)
}

unsafe fn items<'a, T>(data: *const T, len: usize) -> Result<&'a [T], i32> {
    if len > MAX_ITEMS {
        return Err(ERR_PROTOCOL);
    }
    unsafe { checked_slice(data, len) }.ok_or(ERR_PROTOCOL)
}

fn flag(value: u32) -> Result<bool, i32> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ERR_PROTOCOL),
    }
}

fn overlap<A, B>(a: *const A, a_len: usize, b: *const B, b_len: usize) -> bool {
    // Both spans were admitted before this, so neither end can wrap.
    let (a0, b0) = (a as usize, b as usize);
    a_len != 0 && b_len != 0 && a0 < b0 + b_len * size_of::<B>() && b0 < a0 + a_len * size_of::<A>()
}

/// Check one reference. `form` is 0 for an object name (in `owner`), 1 for a stored
/// reference, 2 for a viewport selection; a null text or `has_index` 0 marks a value of
/// the wrong type. Returns 0, a `REF_*` code or -1.
///
/// # Safety
/// Each non-null text must span its byte length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_reference_v1(
    form: u32,
    kind: *const u8,
    kind_len: usize,
    owner: *const u8,
    owner_len: usize,
    has_index: u32,
    index: i64,
) -> i32 {
    let run = || {
        let form = match form {
            0 => RefForm::Name,
            1 => RefForm::Stored,
            2 => RefForm::Selected,
            _ => return Err(ERR_PROTOCOL),
        };
        let (kind, owner) = unsafe { (text(kind, kind_len)?, text(owner, owner_len)?) };
        check_reference(form, kind, owner, flag(has_index)?.then_some(index))
    };
    code(run())
}

/// Check segment `index`. `class` is 1 for a joined curve of `count` segments (`vertices`
/// null), 2 for a polyline and 3 for a NURBS curve of `degree`, both with `count` xyz
/// `vertices` (null when unreadable), and 0 for anything else. Writes a straight segment's two ends to `ends`; a
/// joined curve writes nothing. Returns 0, a `SEGMENT_*` code or -1; `ends` is untouched
/// on error.
///
/// # Safety
/// Non-null `vertices` must reference `3 * count` readable `f64`, and `ends` 6 writable
/// `f64` that do not overlap them.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_segment_v1(
    class: u32,
    degree: u32,
    count: usize,
    vertices: *const f64,
    index: u64,
    ends: *mut f64,
) -> i32 {
    let run = || {
        if !raw_span_is_valid(ends.cast_const(), 6) || count > MAX_ITEMS {
            return Err(ERR_PROTOCOL);
        }
        let source = match class {
            0 => SegmentSource::Other,
            // Only a degree-1 NURBS curve is made of straight runs.
            3 if degree != 1 => SegmentSource::Other,
            1 => SegmentSource::Joined(count),
            2 | 3 if vertices.is_null() => SegmentSource::Vertices(None),
            2 | 3 => {
                let flat = unsafe { items(vertices, 3 * count)? };
                if overlap(vertices, 3 * count, ends.cast_const(), 6) {
                    return Err(ERR_PROTOCOL);
                }
                SegmentSource::Vertices(Some(flat.as_chunks::<3>().0))
            }
            _ => return Err(ERR_PROTOCOL),
        };
        if let Some(found) = segment(source, index)? {
            let flat = found.as_flattened();
            unsafe { std::ptr::copy_nonoverlapping(flat.as_ptr(), ends, 6) };
        }
        Ok(())
    };
    code(run())
}

/// Is this object a display proxy, whose edges must come from its exact shape? Writes 0 or
/// 1 to `proxy`. Returns 0, `EDGE_CLASS` or -1; `proxy` is untouched on error.
///
/// # Safety
/// `representation` must span its byte length and `proxy` must be writable.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_edge_owner_v1(
    has_edges: u32,
    has_master_key: u32,
    representation: *const u8,
    representation_len: usize,
    proxy: *mut u32,
) -> i32 {
    let run = || {
        if !raw_span_is_valid(proxy.cast_const(), 1) {
            return Err(ERR_PROTOCOL);
        }
        let tag = unsafe { text(representation, representation_len)? }.unwrap_or("");
        let found = is_proxy(flag(has_edges)?, flag(has_master_key)?, tag)?;
        unsafe { proxy.write(u32::from(found)) };
        Ok(())
    };
    code(run())
}

/// May `source` ("master", "recipe", "brep" or null) supply this object's edges? The host
/// asks before it reads any topology. Returns 0, `EDGE_NO_EXACT_SOURCE` or -1.
///
/// # Safety
/// A non-null `source` must span its byte length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_edge_source_v1(
    proxy: u32,
    source: *const u8,
    source_len: usize,
    has_topology: u32,
) -> i32 {
    let run = || {
        let source = unsafe { text(source, source_len)? };
        check_edge_source(flag(proxy)?, source, flag(has_topology)?)
    };
    code(run())
}

/// May edge `id` be taken from the topology with these edge `ids`? Returns 0, `EDGE_ID`,
/// `EDGE_NO_EXACT_SOURCE` or -1.
///
/// # Safety
/// `ids` must reference `count` readable `u64`; a non-null `source` must span its length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_edge_v1(
    proxy: u32,
    source: *const u8,
    source_len: usize,
    ids: *const u64,
    count: usize,
    id: u64,
) -> i32 {
    let run = || {
        let (source, ids) = unsafe { (text(source, source_len)?, items(ids, count)?) };
        check_edge(flag(proxy)?, source, ids, id)
    };
    code(run())
}

/// Is a remembered pick still valid? A null `current` means the object is gone. Returns 0,
/// a `PICK_*` code or -1.
///
/// # Safety
/// Each non-null text must span its byte length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_pick_v1(
    same_document: u32,
    current: *const u8,
    current_len: usize,
    picked: *const u8,
    picked_len: usize,
) -> i32 {
    let run = || {
        let (current, picked) = unsafe { (text(current, current_len)?, text(picked, picked_len)?) };
        check_pick(flag(same_document)?, current, picked.ok_or(ERR_PROTOCOL)?)
    };
    code(run())
}

/// Accept or refuse one selection event. `picked` is -1 for none; `action` is 0 replace,
/// 1 add, 2 anything else; `flags` are 1 several at once, 2 already refused, 4 selection
/// changed outside the sequence. Writes the accepted order as positions in `accepted`
/// (`accepted_count` is the new pick) to `order`, and its length to `order_count`, also
/// when the order is refused. Returns 0, an `ORDER_*` code or -1, which writes nothing.
///
/// # Safety
/// `accepted` and `selected` must reference their counts of readable `u32`; `order` must
/// have room for `accepted_count + 1` `u32`; no output may overlap an input or the other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_observe_v1(
    accepted: *const u32,
    accepted_count: usize,
    selected: *const u32,
    selected_count: usize,
    picked: i64,
    action: u32,
    flags: u32,
    order: *mut u32,
    order_count: *mut usize,
) -> i32 {
    let run = || {
        let (known, chosen) = unsafe {
            (
                items(accepted, accepted_count)?,
                items(selected, selected_count)?,
            )
        };
        let (out, length, room) = (
            order.cast_const(),
            order_count.cast_const(),
            known.len() + 1,
        );
        if !raw_span_is_valid(out, room)
            || !raw_span_is_valid(length, 1)
            || overlap(accepted, accepted_count, out, room)
            || overlap(selected, selected_count, out, room)
            || overlap(accepted, accepted_count, length, 1)
            || overlap(selected, selected_count, length, 1)
            || overlap(out, room, length, 1)
            || flags & !(FLAG_BATCH | FLAG_REFUSED | FLAG_RESTORED) != 0
        {
            return Err(ERR_PROTOCOL);
        }
        let event = PickEvent {
            accepted: known,
            selected: chosen,
            picked: match picked {
                -1 => None,
                id => Some(u32::try_from(id).map_err(|_| ERR_PROTOCOL)?),
            },
            action: match action {
                0 => PickAction::Replace,
                1 => PickAction::Add,
                2 => PickAction::Other,
                _ => return Err(ERR_PROTOCOL),
            },
            batch: flags & FLAG_BATCH != 0,
            refused: flags & FLAG_REFUSED != 0,
            restored: flags & FLAG_RESTORED != 0,
        };
        let (kept, outcome) = observe_pick(&event);
        for (slot, position) in kept.iter().enumerate() {
            unsafe { order.add(slot).write(*position as u32) };
        }
        unsafe { order_count.write(kept.len()) };
        if outcome == OK {
            Ok(())
        } else {
            Err(outcome)
        }
    };
    code(run())
}

/// May the accepted order be used for the present selection? `flags` are 2 already
/// refused, 4 selection changed outside the sequence. Returns 0, `ORDER_REFUSED`,
/// `ORDER_RESTORED` or -1.
///
/// # Safety
/// `accepted` and `selected` must reference their counts of readable `u32`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_order_v1(
    accepted: *const u32,
    accepted_count: usize,
    selected: *const u32,
    selected_count: usize,
    flags: u32,
) -> i32 {
    let run = || {
        let (known, chosen) = unsafe {
            (
                items(accepted, accepted_count)?,
                items(selected, selected_count)?,
            )
        };
        if flags & !(FLAG_REFUSED | FLAG_RESTORED) != 0 {
            return Err(ERR_PROTOCOL);
        }
        check_order(
            known,
            chosen,
            flags & FLAG_REFUSED != 0,
            flags & FLAG_RESTORED != 0,
        )
    };
    code(run())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn stored_references_need_a_known_kind_a_name_and_an_index_from_its_first() {
        let check = |kind, owner, index| check_reference(RefForm::Stored, kind, owner, index);
        assert_eq!(check(Some("segment"), Some("Joined"), Some(0)), Ok(()));
        assert_eq!(
            check(Some("segment"), Some("Joined"), Some(-1)),
            Err(REF_INDEX)
        );
        assert_eq!(check(Some("edge"), Some("Cone"), Some(1)), Ok(()));
        assert_eq!(check(Some("edge"), Some("Cone"), Some(0)), Err(REF_INDEX));
        assert_eq!(check(Some("edge"), Some("Cone"), None), Err(REF_INDEX));
        assert_eq!(check(Some("face"), Some("Cone"), Some(1)), Err(REF_KIND));
        assert_eq!(check(Some("Edge"), Some("Cone"), Some(1)), Err(REF_KIND));
        assert_eq!(check(None, Some("Cone"), Some(1)), Err(REF_KIND));
        assert_eq!(check(Some("edge"), Some(" \t"), Some(1)), Err(REF_OWNER));
        assert_eq!(check(Some("edge"), None, Some(1)), Err(REF_OWNER));
        // The first fault found is reported: kind, then owner, then index.
        assert_eq!(check(Some("face"), None, None), Err(REF_KIND));
        assert_eq!(check(Some("edge"), None, None), Err(REF_OWNER));
    }

    #[test]
    fn viewport_selections_use_their_own_kind_names() {
        let check = |kind| check_reference(RefForm::Selected, Some(kind), Some("Joined"), Some(0));
        assert_eq!(check("Segment"), Ok(()));
        assert_eq!(check("Edge"), Err(REF_INDEX));
        for kind in ["segment", "edge", "Face", "Vertex", ""] {
            assert_eq!(check(kind), Err(REF_KIND), "{kind}");
        }
    }

    #[test]
    fn a_name_is_refused_only_when_blank() {
        let check = |name| check_reference(RefForm::Name, None, Some(name), None);
        assert_eq!(check("Rail 1"), Ok(()));
        assert_eq!(check(" x "), Ok(()));
        for blank in ["", "  ", "\u{a0}\u{3000}", "\u{1c}\u{1f}"] {
            assert_eq!(check(blank), Err(REF_BLANK_NAME), "{blank:?}");
        }
    }

    #[test]
    fn a_segment_keeps_its_original_index_past_a_zero_length_run() {
        // Run 1 has no length. Run 2 must stay (2,0,0)-(2,3,0) and not become run 1.
        let points = [[0., 0., 0.], [2., 0., 0.], [2., 0., 0.], [2., 3., 0.]];
        let at = |index| segment(SegmentSource::Vertices(Some(&points)), index);
        assert_eq!(at(0), Ok(Some([[0., 0., 0.], [2., 0., 0.]])));
        assert_eq!(at(1), Err(SEGMENT_ZERO_LENGTH));
        assert_eq!(at(2), Ok(Some([[2., 0., 0.], [2., 3., 0.]])));
        assert_eq!(at(3), Err(SEGMENT_RANGE));
        assert_eq!(at(u64::MAX), Err(SEGMENT_RANGE));
    }

    #[test]
    fn segments_need_a_segmented_curve_with_readable_vertices() {
        assert_eq!(segment(SegmentSource::Joined(2), 1), Ok(None));
        assert_eq!(segment(SegmentSource::Joined(2), 2), Err(SEGMENT_RANGE));
        assert_eq!(segment(SegmentSource::Other, 0), Err(SEGMENT_CLASS));
        let unread = SegmentSource::Vertices(None);
        assert_eq!(segment(unread, 0), Err(SEGMENT_NO_VERTICES));
        for few in [&[][..], &[[1., 2., 3.]][..]] {
            let source = SegmentSource::Vertices(Some(few));
            assert_eq!(segment(source, 0), Err(SEGMENT_RANGE));
        }
    }

    #[test]
    fn a_proxy_takes_edges_only_from_its_exact_shape() {
        assert_eq!(is_proxy(false, true, "analytic-master"), Err(EDGE_CLASS));
        assert_eq!(is_proxy(true, false, "analytic"), Ok(false));
        assert_eq!(is_proxy(true, false, "unknown"), Ok(false));
        assert_eq!(is_proxy(true, true, "unknown"), Ok(true));
        assert_eq!(is_proxy(true, false, "analytic-master"), Ok(true));
        assert_eq!(is_proxy(true, false, "mesh-derived"), Ok(true));

        for exact in ["master", "recipe"] {
            assert_eq!(check_edge_source(true, Some(exact), true), Ok(()));
            let missing = check_edge_source(true, Some(exact), false);
            assert_eq!(missing, Err(EDGE_NO_EXACT_SOURCE));
        }
        for facets in [Some("brep"), None] {
            let refused = check_edge_source(true, facets, true);
            assert_eq!(refused, Err(EDGE_NO_EXACT_SOURCE));
            assert_eq!(check_edge_source(false, facets, true), Ok(()));
        }
    }

    #[test]
    fn edge_ids_are_looked_up_not_counted() {
        // A cone's apex edge is left out, so its two edges are 2 and 3.
        let cone = [2, 3];
        let check = |id| check_edge(true, Some("master"), &cone, id);
        assert_eq!(check(1), Err(EDGE_ID));
        assert_eq!(check(2), Ok(()));
        assert_eq!(check(3), Ok(()));
        assert_eq!(check(4), Err(EDGE_ID));
        assert_eq!(check_edge(false, None, &[], 1), Err(EDGE_ID));
        assert_eq!(check_edge(false, Some("brep"), &cone, 2), Ok(()));
        let facets = check_edge(true, Some("brep"), &cone, 2);
        assert_eq!(facets, Err(EDGE_NO_EXACT_SOURCE));
    }

    #[test]
    fn a_pick_is_stale_in_another_document_when_deleted_or_when_edited() {
        assert_eq!(check_pick(true, Some("ab12"), "ab12"), Ok(()));
        assert_eq!(check_pick(true, Some("ab13"), "ab12"), Err(PICK_CHANGED));
        assert_eq!(check_pick(true, None, "ab12"), Err(PICK_MISSING));
        assert_eq!(check_pick(false, Some("ab12"), "ab12"), Err(PICK_DOCUMENT));
        assert_eq!(check_pick(false, None, "ab12"), Err(PICK_DOCUMENT));
    }

    const PLAIN: PickEvent = PickEvent {
        accepted: &[],
        selected: &[],
        picked: None,
        action: PickAction::Add,
        batch: false,
        refused: false,
        restored: false,
    };

    #[test]
    fn picks_keep_the_order_they_were_made_in() {
        let first = PickEvent {
            selected: &[9],
            picked: Some(9),
            action: PickAction::Replace,
            ..PLAIN
        };
        assert_eq!(observe_pick(&first), (vec![0], OK));
        // 9 was picked before 4, whatever order the selection reports.
        let second = PickEvent {
            accepted: &[9],
            selected: &[4, 9],
            picked: Some(4),
            ..PLAIN
        };
        assert_eq!(observe_pick(&second), (vec![0, 1], OK));
        let removed = PickEvent {
            accepted: &[9, 4, 7],
            selected: &[9, 7],
            picked: Some(4),
            action: PickAction::Other,
            ..PLAIN
        };
        assert_eq!(observe_pick(&removed), (vec![0, 2], OK));
        let again = PickEvent {
            accepted: &[9, 4],
            selected: &[4, 9],
            picked: Some(9),
            ..PLAIN
        };
        assert_eq!(observe_pick(&again), (vec![0, 1], OK));
    }

    #[test]
    fn replacing_starts_over_but_keeps_an_earlier_pick_of_the_same_object() {
        let replace = PickEvent {
            accepted: &[9, 4],
            selected: &[4],
            picked: Some(4),
            action: PickAction::Replace,
            refused: true,
            restored: true,
            ..PLAIN
        };
        assert_eq!(observe_pick(&replace), (vec![1], OK));
        let cleared = PickEvent {
            selected: &[],
            picked: None,
            ..replace
        };
        assert_eq!(observe_pick(&cleared), (vec![], OK));
        let missed = PickEvent {
            selected: &[9],
            ..replace
        };
        assert_eq!(observe_pick(&missed), (vec![], ORDER_MISMATCH));
    }

    #[test]
    fn an_order_nobody_picked_is_refused() {
        let base = PickEvent {
            accepted: &[9],
            selected: &[4, 9],
            picked: Some(4),
            ..PLAIN
        };
        let batch = PickEvent {
            batch: true,
            ..base
        };
        assert_eq!(observe_pick(&batch), (vec![0], ORDER_BATCH));
        let refused = PickEvent {
            refused: true,
            ..base
        };
        assert_eq!(observe_pick(&refused), (vec![0], ORDER_UNACCEPTED));
        let restored = PickEvent {
            restored: true,
            ..base
        };
        assert_eq!(observe_pick(&restored), (vec![0], ORDER_UNACCEPTED));
        let stranger = PickEvent {
            selected: &[4, 5, 9],
            ..base
        };
        assert_eq!(observe_pick(&stranger), (vec![0], ORDER_UNACCEPTED));
        // The pick is selected, but this action does not accept it.
        let not_added = PickEvent {
            action: PickAction::Other,
            ..base
        };
        assert_eq!(observe_pick(&not_added), (vec![0], ORDER_MISMATCH));
    }

    #[test]
    fn the_order_is_used_only_for_the_selection_it_was_made_for() {
        assert_eq!(check_order(&[9, 4], &[4, 9], false, false), Ok(()));
        assert_eq!(check_order(&[], &[], false, false), Ok(()));
        let restored = check_order(&[9], &[9], false, true);
        assert_eq!(restored, Err(ORDER_RESTORED));
        for selected in [&[9, 4][..], &[4][..], &[][..]] {
            let other = check_order(&[9], selected, false, false);
            assert_eq!(other, Err(ORDER_RESTORED));
        }
        let refused = check_order(&[9], &[9], true, true);
        assert_eq!(refused, Err(ORDER_REFUSED));
    }

    #[test]
    fn the_c_abi_reports_the_same_decisions() {
        let t = |s: &'static str| (s.as_ptr(), s.len());
        let ((edge, el), (cone, cl), (brep, bl)) = (t("edge"), t("Cone"), t("brep"));
        unsafe {
            let reference = narwhal_pure_core_curve_input_reference_v1;
            assert_eq!(reference(1, edge, el, cone, cl, 1, 3), OK);
            assert_eq!(reference(1, edge, el, cone, cl, 0, 3), REF_INDEX);
            assert_eq!(reference(1, null(), 0, cone, cl, 1, 3), REF_KIND);
            assert_eq!(reference(0, null(), 0, cone, cl, 0, 0), OK);

            let mut ends = [7.0; 6];
            let points = [0., 0., 0., 2., 0., 0., 2., 3., 0.];
            let segment = narwhal_pure_core_curve_input_segment_v1;
            assert_eq!(
                segment(2, 1, 3, points.as_ptr(), 2, ends.as_mut_ptr()),
                SEGMENT_RANGE
            );
            assert_eq!(segment(1, 0, 2, null(), 1, ends.as_mut_ptr()), OK);
            assert_eq!(
                segment(2, 1, 3, null(), 1, ends.as_mut_ptr()),
                SEGMENT_NO_VERTICES
            );
            assert_eq!(ends, [7.0; 6]);
            assert_eq!(
                segment(3, 2, 3, points.as_ptr(), 1, ends.as_mut_ptr()),
                SEGMENT_CLASS
            );
            assert_eq!(ends, [7.0; 6]);
            assert_eq!(segment(3, 1, 3, points.as_ptr(), 1, ends.as_mut_ptr()), OK);
            assert_eq!(ends, [2., 0., 0., 2., 3., 0.]);

            let mut proxy = 7;
            let owner = narwhal_pure_core_curve_input_edge_owner_v1;
            assert_eq!(owner(0, 1, brep, bl, &mut proxy), EDGE_CLASS);
            assert_eq!(proxy, 7);
            assert_eq!(owner(1, 1, brep, bl, &mut proxy), OK);
            assert_eq!(proxy, 1);
            let source = narwhal_pure_core_curve_input_edge_source_v1;
            assert_eq!(source(1, brep, bl, 1), EDGE_NO_EXACT_SOURCE);
            assert_eq!(source(0, brep, bl, 1), OK);
            let pick_edge = narwhal_pure_core_curve_input_edge_v1;
            assert_eq!(pick_edge(0, brep, bl, [2, 3].as_ptr(), 2, 3), OK);
            assert_eq!(pick_edge(0, brep, bl, [2, 3].as_ptr(), 2, 1), EDGE_ID);

            let pick = narwhal_pure_core_curve_input_pick_v1;
            assert_eq!(pick(1, cone, cl, cone, cl), OK);
            assert_eq!(pick(1, null(), 0, cone, cl), PICK_MISSING);
            assert_eq!(pick(0, cone, cl, cone, cl), PICK_DOCUMENT);

            let (known, chosen) = ([9_u32, 4], [4_u32, 7]);
            let (mut order, mut count) = ([0_u32; 3], 0_usize);
            let observe = narwhal_pure_core_curve_input_observe_v1;
            let (k, s, o) = (known.as_ptr(), chosen.as_ptr(), order.as_mut_ptr());
            assert_eq!(observe(k, 2, s, 2, 7, 1, 0, o, &mut count), OK);
            assert_eq!((&order[..count], count), (&[1, 2][..], 2));
            assert_eq!(
                observe(k, 2, s, 2, -1, 1, 0, order.as_mut_ptr(), &mut count),
                ORDER_UNACCEPTED
            );
            assert_eq!((&order[..count], count), (&[0, 1][..], 2));
            let accept = narwhal_pure_core_curve_input_order_v1;
            assert_eq!(accept(k, 2, k, 2, 0), OK);
            assert_eq!(accept(k, 2, k, 2, FLAG_RESTORED), ORDER_RESTORED);
            assert_eq!(accept(k, 2, k, 2, FLAG_REFUSED), ORDER_REFUSED);
        }
    }

    #[test]
    fn the_c_abi_refuses_bad_pointers_flags_and_text() {
        let bad = [0xff_u8, 0xfe];
        unsafe {
            let reference = narwhal_pure_core_curve_input_reference_v1;
            assert_eq!(reference(3, null(), 0, bad.as_ptr(), 0, 0, 0), ERR_PROTOCOL);
            assert_eq!(reference(0, null(), 0, bad.as_ptr(), 2, 0, 0), ERR_PROTOCOL);
            assert_eq!(reference(0, null(), 0, null(), 2, 0, 0), ERR_PROTOCOL);
            assert_eq!(reference(1, null(), 0, null(), 0, 2, 0), ERR_PROTOCOL);

            let mut points = [0.0_f64; 9];
            let segment = narwhal_pure_core_curve_input_segment_v1;
            assert_eq!(segment(1, 0, 2, null(), 0, null_mut()), ERR_PROTOCOL);
            let shared = points.as_mut_ptr();
            assert_eq!(segment(2, 1, 3, shared, 0, shared.add(3)), ERR_PROTOCOL);
            assert_eq!(
                segment(4, 1, 3, shared, 0, [0.0; 6].as_mut_ptr()),
                ERR_PROTOCOL
            );
            assert_eq!(
                segment(2, 1, usize::MAX, shared, 0, [0.0; 6].as_mut_ptr()),
                ERR_PROTOCOL
            );

            let owner = narwhal_pure_core_curve_input_edge_owner_v1;
            assert_eq!(owner(1, 0, null(), 0, null_mut()), ERR_PROTOCOL);
            let edge = narwhal_pure_core_curve_input_edge_v1;
            assert_eq!(edge(0, null(), 0, null(), 1, 1), ERR_PROTOCOL);
            let pick = narwhal_pure_core_curve_input_pick_v1;
            assert_eq!(pick(1, null(), 0, null(), 0), ERR_PROTOCOL);

            let (ids, mut order, mut count) = ([1_u32], [5_u32; 2], 5_usize);
            let observe = narwhal_pure_core_curve_input_observe_v1;
            let (i, c) = (ids.as_ptr(), &raw mut count);
            let o = order.as_mut_ptr();
            assert_eq!(observe(i, 1, i, 1, -2, 1, 0, o, c), ERR_PROTOCOL);
            assert_eq!(observe(i, 1, i, 1, 1, 3, 0, o, c), ERR_PROTOCOL);
            assert_eq!(observe(i, 1, i, 1, 1, 1, 8, o, c), ERR_PROTOCOL);
            assert_eq!(observe(i, 1, i, 1, 1, 1, 0, null_mut(), c), ERR_PROTOCOL);
            assert_eq!(observe(i, 1, i, 1, 1, 1, 0, o, null_mut()), ERR_PROTOCOL);
            assert_eq!(observe(o, 1, i, 1, 1, 1, 0, o, c), ERR_PROTOCOL);
            assert_eq!((order, count), ([5, 5], 5));
            let accept = narwhal_pure_core_curve_input_order_v1;
            assert_eq!(accept(i, 1, i, 1, FLAG_BATCH), ERR_PROTOCOL);
        }
    }
}
