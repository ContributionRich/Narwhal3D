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
//!
//! C ABI: text is UTF-8 with its byte length, lists come with their count, and every other
//! number is an `i64`, so the host needs one marshaller for all the rules.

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
/// Not a refusal: the object is a display proxy, whose edges need its exact shape.
pub const EDGE_PROXY: i32 = 4;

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

const MAX_ITEMS: usize = 1 << 24;
/// Ends every id of an id list, so an empty list and an empty id stay apart.
const ID_END: char = '\0';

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
pub fn check_edge(proxy: bool, source: Option<&str>, ids: &[i64], id: i64) -> Result<(), i32> {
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

/// One selection event as the host saw it, with the objects' document ids.
#[derive(Clone, Copy, Debug)]
pub struct PickEvent<'a> {
    pub accepted: &'a [&'a str],
    pub selected: &'a [&'a str],
    pub picked: Option<&'a str>,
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
    let selected: BTreeSet<&str> = event.selected.iter().copied().collect();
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
    let accepted: BTreeSet<&str> = order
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
    accepted: &[&str],
    selected: &[&str],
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
    if data.is_null() && len == 0 {
        return Ok(None);
    }
    let bytes = unsafe { items(data, len)? };
    std::str::from_utf8(bytes)
        .map(Some)
        .map_err(|_| ERR_PROTOCOL)
}

unsafe fn items<'a, T>(data: *const T, len: usize) -> Result<&'a [T], i32> {
    if data.is_null() || len > MAX_ITEMS {
        return Err(ERR_PROTOCOL);
    }
    unsafe { checked_slice(data, len) }.ok_or(ERR_PROTOCOL)
}

unsafe fn ids<'a>(data: *const u8, len: usize) -> Result<Vec<&'a str>, i32> {
    let list = unsafe { text(data, len)? }.ok_or(ERR_PROTOCOL)?;
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let list = list.strip_suffix(ID_END).ok_or(ERR_PROTOCOL)?;
    Ok(list.split(ID_END).collect())
}

fn flag(value: i64) -> Result<bool, i32> {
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
    form: i64,
    kind: *const u8,
    kind_len: usize,
    owner: *const u8,
    owner_len: usize,
    has_index: i64,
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

/// Check segment `index`. `degree` is 0 for a joined curve of `count` segments, 1 for a
/// polyline or degree-1 NURBS curve through the xyz `vertices` (`numbers` values, null when
/// unreadable) and anything else for a curve without segments. Writes a straight segment's
/// two ends to the 6 `ends`; a joined curve writes nothing. Returns 0, a `SEGMENT_*` code
/// or -1; `ends` is untouched on error.
///
/// # Safety
/// Non-null `vertices` must reference `numbers` readable `f64`, and `ends` 6 writable
/// `f64` that do not overlap them.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_segment_v1(
    degree: i64,
    count: i64,
    vertices: *const f64,
    numbers: usize,
    index: i64,
    ends: *mut f64,
) -> i32 {
    let run = || {
        if !raw_span_is_valid(ends.cast_const(), 6) {
            return Err(ERR_PROTOCOL);
        }
        let source = match degree {
            0 => SegmentSource::Joined(usize::try_from(count).map_err(|_| ERR_PROTOCOL)?),
            1 if vertices.is_null() && numbers == 0 => SegmentSource::Vertices(None),
            1 => {
                let flat = unsafe { items(vertices, numbers)? };
                let (points, rest) = flat.as_chunks::<3>();
                if !rest.is_empty() || overlap(vertices, numbers, ends.cast_const(), 6) {
                    return Err(ERR_PROTOCOL);
                }
                SegmentSource::Vertices(Some(points))
            }
            _ => SegmentSource::Other,
        };
        let index = u64::try_from(index).map_err(|_| ERR_PROTOCOL)?;
        if let Some(found) = segment(source, index)? {
            let flat = found.as_flattened();
            unsafe { std::ptr::copy_nonoverlapping(flat.as_ptr(), ends, 6) };
        }
        Ok(())
    };
    code(run())
}

/// Is this object a display proxy, whose edges must come from its exact shape? Returns 0
/// for no, `EDGE_PROXY` for yes, `EDGE_CLASS` or -1.
///
/// # Safety
/// A non-null `representation` must span its byte length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_edge_owner_v1(
    has_edges: i64,
    has_master_key: i64,
    representation: *const u8,
    representation_len: usize,
) -> i32 {
    let run = || {
        let tag = unsafe { text(representation, representation_len)? }.unwrap_or("");
        match is_proxy(flag(has_edges)?, flag(has_master_key)?, tag)? {
            true => Err(EDGE_PROXY),
            false => Ok(()),
        }
    };
    code(run())
}

/// May `source` ("master", "recipe", "brep" or null) supply a display proxy's edges? The
/// host asks before it reads any topology. Returns 0, `EDGE_NO_EXACT_SOURCE` or -1.
///
/// # Safety
/// A non-null `source` must span its byte length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_edge_source_v1(
    source: *const u8,
    source_len: usize,
    has_topology: i64,
) -> i32 {
    let run = || {
        let source = unsafe { text(source, source_len)? };
        check_edge_source(true, source, flag(has_topology)?)
    };
    code(run())
}

/// May edge `id` be taken from the topology with these edge `ids`? Returns 0, `EDGE_ID`,
/// `EDGE_NO_EXACT_SOURCE` or -1.
///
/// # Safety
/// `ids` must reference `count` readable `i64`; a non-null `source` must span its length.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_edge_v1(
    proxy: i64,
    source: *const u8,
    source_len: usize,
    ids: *const i64,
    count: usize,
    id: i64,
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
    same_document: i64,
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

/// Accept or refuse one selection event. `accepted` and `selected` are id lists, each id
/// ended by a zero byte; `picked` is null for none; `action` is "replace", "add" or
/// anything else. The flags say that several objects were selected at once, that the
/// sequence was already refused and that the selection changed outside it. Writes the
/// accepted order as positions in `accepted` (its length is the new pick) to `order`, with
/// -1 in every unused slot, also when the order is refused. Returns 0, an `ORDER_*` code
/// or -1, which writes nothing.
///
/// # Safety
/// Each non-null text must span its byte length; `order` must have room for one `i64` more
/// than there are accepted ids and must not overlap an input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_observe_v1(
    accepted: *const u8,
    accepted_len: usize,
    selected: *const u8,
    selected_len: usize,
    picked: *const u8,
    picked_len: usize,
    action: *const u8,
    action_len: usize,
    batch: i64,
    refused: i64,
    restored: i64,
    order: *mut i64,
) -> i32 {
    let run = || {
        let (known, chosen) =
            unsafe { (ids(accepted, accepted_len)?, ids(selected, selected_len)?) };
        let (picked, action) = unsafe { (text(picked, picked_len)?, text(action, action_len)?) };
        let (out, room) = (order.cast_const(), known.len() + 1);
        if !raw_span_is_valid(out, room)
            || overlap(accepted, accepted_len, out, room)
            || overlap(selected, selected_len, out, room)
        {
            return Err(ERR_PROTOCOL);
        }
        let event = PickEvent {
            accepted: &known,
            selected: &chosen,
            picked,
            action: match action.ok_or(ERR_PROTOCOL)? {
                "replace" => PickAction::Replace,
                "add" => PickAction::Add,
                _ => PickAction::Other,
            },
            batch: flag(batch)?,
            refused: flag(refused)?,
            restored: flag(restored)?,
        };
        let (kept, outcome) = observe_pick(&event);
        for slot in 0..room {
            let position = kept.get(slot).map_or(-1, |&i| i as i64);
            unsafe { order.add(slot).write(position) };
        }
        if outcome == OK {
            Ok(())
        } else {
            Err(outcome)
        }
    };
    code(run())
}

/// May the accepted order be used for the present selection? The id lists and flags are
/// `narwhal_pure_core_curve_input_observe_v1`'s. Returns 0, `ORDER_REFUSED`,
/// `ORDER_RESTORED` or -1.
///
/// # Safety
/// `accepted` and `selected` must span their byte lengths.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_input_order_v1(
    accepted: *const u8,
    accepted_len: usize,
    selected: *const u8,
    selected_len: usize,
    refused: i64,
    restored: i64,
) -> i32 {
    let run = || {
        let (known, chosen) =
            unsafe { (ids(accepted, accepted_len)?, ids(selected, selected_len)?) };
        check_order(&known, &chosen, flag(refused)?, flag(restored)?)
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
            selected: &["9"],
            picked: Some("9"),
            action: PickAction::Replace,
            ..PLAIN
        };
        assert_eq!(observe_pick(&first), (vec![0], OK));
        // 9 was picked before 4, whatever order the selection reports.
        let second = PickEvent {
            accepted: &["9"],
            selected: &["4", "9"],
            picked: Some("4"),
            ..PLAIN
        };
        assert_eq!(observe_pick(&second), (vec![0, 1], OK));
        let removed = PickEvent {
            accepted: &["9", "4", "7"],
            selected: &["9", "7"],
            picked: Some("4"),
            action: PickAction::Other,
            ..PLAIN
        };
        assert_eq!(observe_pick(&removed), (vec![0, 2], OK));
        let again = PickEvent {
            accepted: &["9", "4"],
            selected: &["4", "9"],
            picked: Some("9"),
            ..PLAIN
        };
        assert_eq!(observe_pick(&again), (vec![0, 1], OK));
    }

    #[test]
    fn replacing_starts_over_but_keeps_an_earlier_pick_of_the_same_object() {
        let replace = PickEvent {
            accepted: &["9", "4"],
            selected: &["4"],
            picked: Some("4"),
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
            selected: &["9"],
            ..replace
        };
        assert_eq!(observe_pick(&missed), (vec![], ORDER_MISMATCH));
    }

    #[test]
    fn an_order_nobody_picked_is_refused() {
        let base = PickEvent {
            accepted: &["9"],
            selected: &["4", "9"],
            picked: Some("4"),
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
            selected: &["4", "5", "9"],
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
        assert_eq!(check_order(&["9", "4"], &["4", "9"], false, false), Ok(()));
        assert_eq!(check_order(&[], &[], false, false), Ok(()));
        let restored = check_order(&["9"], &["9"], false, true);
        assert_eq!(restored, Err(ORDER_RESTORED));
        for selected in [&["9", "4"][..], &["4"][..], &[][..]] {
            let other = check_order(&["9"], selected, false, false);
            assert_eq!(other, Err(ORDER_RESTORED));
        }
        let refused = check_order(&["9"], &["9"], true, true);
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
            assert_eq!(reference(2, edge, el, cone, cl, 1, 3), REF_KIND);
            assert_eq!(reference(0, null(), 0, cone, cl, 0, 0), OK);

            let mut ends = [7.0; 6];
            let points = [0., 0., 0., 2., 0., 0., 2., 3., 0.];
            let segment = narwhal_pure_core_curve_input_segment_v1;
            let (p, out) = (points.as_ptr(), ends.as_mut_ptr());
            assert_eq!(segment(1, 0, p, 9, 2, out), SEGMENT_RANGE);
            assert_eq!(segment(0, 2, null(), 0, 1, out), OK);
            assert_eq!(segment(0, 2, null(), 0, 2, out), SEGMENT_RANGE);
            assert_eq!(segment(1, 0, null(), 0, 1, out), SEGMENT_NO_VERTICES);
            assert_eq!(segment(2, 0, p, 9, 1, out), SEGMENT_CLASS);
            assert_eq!(segment(-1, 0, null(), 0, 0, out), SEGMENT_CLASS);
            assert_eq!(ends, [7.0; 6]);
            assert_eq!(segment(1, 0, p, 9, 1, ends.as_mut_ptr()), OK);
            assert_eq!(ends, [2., 0., 0., 2., 3., 0.]);

            let owner = narwhal_pure_core_curve_input_edge_owner_v1;
            assert_eq!(owner(0, 1, brep, bl), EDGE_CLASS);
            assert_eq!(owner(1, 0, null(), 0), OK);
            assert_eq!(owner(1, 1, brep, bl), EDGE_PROXY);
            let source = narwhal_pure_core_curve_input_edge_source_v1;
            assert_eq!(source(brep, bl, 1), EDGE_NO_EXACT_SOURCE);
            let (master, ml) = t("master");
            assert_eq!(source(master, ml, 1), OK);
            assert_eq!(source(master, ml, 0), EDGE_NO_EXACT_SOURCE);
            let pick_edge = narwhal_pure_core_curve_input_edge_v1;
            let cone_ids = [2_i64, 3];
            assert_eq!(pick_edge(0, brep, bl, cone_ids.as_ptr(), 2, 3), OK);
            assert_eq!(pick_edge(0, brep, bl, cone_ids.as_ptr(), 2, 1), EDGE_ID);

            let pick = narwhal_pure_core_curve_input_pick_v1;
            assert_eq!(pick(1, cone, cl, cone, cl), OK);
            assert_eq!(pick(1, null(), 0, cone, cl), PICK_MISSING);
            assert_eq!(pick(0, cone, cl, cone, cl), PICK_DOCUMENT);

            let ((k, kl), (s, sl), (new, nl)) = (t("z9\0a4\0"), t("a4\0m7\0"), t("m7"));
            let ((add, al), (replace, rl)) = (t("add"), t("replace"));
            let mut order = [7_i64; 3];
            let o = order.as_mut_ptr();
            let observe = narwhal_pure_core_curve_input_observe_v1;
            assert_eq!(observe(k, kl, s, sl, new, nl, add, al, 0, 0, 0, o), OK);
            assert_eq!(order, [1, 2, -1]);
            let refused = observe(k, kl, s, sl, null(), 0, add, al, 0, 0, 0, o);
            assert_eq!((refused, order), (ORDER_UNACCEPTED, [0, 1, -1]));
            let batch = observe(k, kl, s, sl, new, nl, add, al, 1, 0, 0, o);
            assert_eq!(batch, ORDER_BATCH);
            let earlier = observe(k, kl, s, sl, new, nl, add, al, 0, 1, 0, o);
            assert_eq!(earlier, ORDER_UNACCEPTED);
            let outside = observe(k, kl, s, sl, new, nl, add, al, 0, 0, 1, o);
            assert_eq!(outside, ORDER_UNACCEPTED);
            let empty = observe(k, 0, new, 0, null(), 0, replace, rl, 0, 1, 1, o);
            assert_eq!((empty, order), (OK, [-1, 1, -1]));
            let accept = narwhal_pure_core_curve_input_order_v1;
            assert_eq!(accept(k, kl, k, kl, 0, 0), OK);
            assert_eq!(accept(k, kl, s, sl, 0, 0), ORDER_RESTORED);
            assert_eq!(accept(k, kl, k, kl, 0, 1), ORDER_RESTORED);
            assert_eq!(accept(k, kl, k, kl, 1, 0), ORDER_REFUSED);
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

            let (mut points, mut ends) = ([0.0_f64; 9], [0.0_f64; 6]);
            let segment = narwhal_pure_core_curve_input_segment_v1;
            let (shared, out) = (points.as_mut_ptr(), ends.as_mut_ptr());
            assert_eq!(segment(0, 2, null(), 0, 0, null_mut()), ERR_PROTOCOL);
            assert_eq!(segment(0, -1, null(), 0, 0, out), ERR_PROTOCOL);
            assert_eq!(segment(0, 2, null(), 0, -1, out), ERR_PROTOCOL);
            assert_eq!(segment(1, 0, shared, 9, 0, shared.add(3)), ERR_PROTOCOL);
            assert_eq!(segment(1, 0, shared, 8, 0, out), ERR_PROTOCOL);
            assert_eq!(segment(1, 0, null(), 9, 0, out), ERR_PROTOCOL);
            assert_eq!(segment(1, 0, shared, usize::MAX, 0, out), ERR_PROTOCOL);

            let edge = narwhal_pure_core_curve_input_edge_v1;
            assert_eq!(edge(0, null(), 0, null(), 1, 1), ERR_PROTOCOL);
            let pick = narwhal_pure_core_curve_input_pick_v1;
            assert_eq!(pick(1, null(), 0, null(), 0), ERR_PROTOCOL);

            let mut order = [5_i64; 3];
            let o = order.as_mut_ptr();
            let ids = [b'a', 0];
            let (list, add) = (ids.as_ptr(), b"add".as_ptr());
            let observe = narwhal_pure_core_curve_input_observe_v1;
            let refused = [
                observe(list, 1, list, 2, null(), 0, add, 3, 0, 0, 0, o),
                observe(null(), 0, list, 2, null(), 0, add, 3, 0, 0, 0, o),
                observe(list, 2, list, 2, null(), 0, null(), 0, 0, 0, 0, o),
                observe(list, 2, list, 2, null(), 0, add, 3, 2, 0, 0, o),
                observe(list, 2, list, 2, null(), 0, add, 3, 0, 0, 0, null_mut()),
            ];
            assert_eq!(refused, [ERR_PROTOCOL; 5]);
            assert_eq!(order, [5; 3]);
            let mut shared = [0_i64; 2];
            let (same, o) = (shared.as_ptr().cast(), shared.as_mut_ptr());
            let clash = observe(same, 1, list, 2, null(), 0, add, 3, 0, 0, 0, o);
            assert_eq!(clash, ERR_PROTOCOL);
            let accept = narwhal_pure_core_curve_input_order_v1;
            assert_eq!(accept(list, 2, list, 2, 0, 2), ERR_PROTOCOL);
        }
    }
}
