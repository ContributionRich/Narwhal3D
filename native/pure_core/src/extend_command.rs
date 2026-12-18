//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The `Extend` command's steps: what each answer means, which answers are refused and in what
//! words, which end a pick chooses, and how far a picked point extends the curve (#457).
//!
//! The host reads facts (is this text a number, a point, an object; the curve's end) and applies
//! the returned action. It decides nothing. No document geometry is owned here.
use crate::detmath::DetMath;

use crate::curve_extend::{
    project_arc_extension_length, project_line_extension_length, END_END, END_START,
    ERR_BEHIND_END, ERR_DEGENERATE,
};
use crate::extend::{natural_style_for, ExtendStyle, SegmentKind};

const OK: i32 = 0;
const ERR_INVALID: i32 = -1;

/// Picking boundary objects, or typing a length.
pub const PHASE_BOUNDARIES: u32 = 0;
/// Picking the curves to extend to the boundaries or by the length.
pub const PHASE_CURVES: u32 = 1;
/// Dynamic extend: picking the curve.
pub const PHASE_DYNAMIC_CURVE: u32 = 2;
/// Dynamic extend: picking the new end, or typing a length.
pub const PHASE_DYNAMIC_END: u32 = 3;

/// Facts about the answer and the object it names (in `PHASE_DYNAMIC_END`, the chosen curve).
pub const IS_EMPTY: u32 = 1;
pub const IS_NUMBER: u32 = 2;
pub const IS_POINT: u32 = 4;
pub const HAS_OBJECT: u32 = 8;
pub const OBJECT_IS_CURVE: u32 = 16;
pub const CURVE_IS_CLOSED: u32 = 32;
pub const HAS_TANGENT: u32 = 64;
pub const HAS_ARC: u32 = 128;

/// Stay at (or move to) `phase`, showing the message if there is one.
pub const ACTION_WAIT: u32 = 0;
/// End the command with the message.
pub const ACTION_FINISH: u32 = 1;
pub const ACTION_ADD_BOUNDARY: u32 = 2;
/// Extend every curve by `length`.
pub const ACTION_SET_LENGTH: u32 = 3;
pub const ACTION_ADD_CURVE: u32 = 4;
/// Extend the collected curves.
pub const ACTION_RUN: u32 = 5;
/// Extend this curve dynamically, at the end nearest the pick.
pub const ACTION_SET_TARGET: u32 = 6;
/// Extend the dynamic curve by `length`.
pub const ACTION_EXTEND: u32 = 7;

pub const MSG_NONE: u32 = 0;
pub const MSG_CANCELLED: u32 = 1;
pub const MSG_NO_OBJECT: u32 = 2;
pub const MSG_NOT_POSITIVE: u32 = 3;
pub const MSG_NOT_CURVE: u32 = 4;
pub const MSG_CLOSED: u32 = 5;
pub const MSG_CURVE_GONE: u32 = 6;
pub const MSG_NOT_A_POINT: u32 = 7;
pub const MSG_SMOOTH: u32 = 8;
pub const MSG_ARC_NEEDS_ARC: u32 = 9;
pub const MSG_NO_TANGENT: u32 = 10;
pub const MSG_BEHIND_END: u32 = 11;
pub const MSG_NO_DIRECTION: u32 = 12;
pub const MSG_INVALID_GEOMETRY: u32 = 13;

/// `{name}` is the quoted object name, `{answer}` the quoted answer and `{detail}` why it is
/// not a point.
pub fn message(code: u32) -> &'static str {
    match code {
        MSG_CANCELLED => "Extend cancelled",
        MSG_NO_OBJECT => "No object named {name}",
        MSG_NOT_POSITIVE => "Extend: the extension length must be positive",
        MSG_NOT_CURVE => {
            "Extend: {name} is not a curve (extending a point, surface or edge is not \
             implemented yet)"
        }
        MSG_CLOSED => "Extend: a closed curve has no end to extend",
        MSG_CURVE_GONE => "Extend: {name} is no longer a curve",
        MSG_NOT_A_POINT => "Extend: invalid point or length {answer}: {detail}",
        MSG_SMOOTH => {
            "Extend Type=Smooth is not implemented yet. It is curvature-continuous \
             (commands/extend.htm: \"Makes a smooth curve extension curvature continuous with \
             the original curve\"), which needs an extension whose first AND second derivatives \
             match the curve's at the join -- a fit, not a formula. Use Type=Line or Type=Arc, \
             or extend a line/polyline/arc where Natural resolves to one of those"
        }
        MSG_ARC_NEEDS_ARC => {
            "Extend Type=Arc needs the end being extended to BE an arc. commands/extend.htm says \
             an arc extension is \"tangent to the original curve\", which fixes its direction but \
             not its radius; the reference CAD application resolves that with the Center and \
             ToPoint sub-options, neither of which is a length. Choosing a radius here (from the \
             end curvature, say) would be Type=Smooth wearing Type=Arc's name, so it is refused \
             instead"
        }
        MSG_NO_TANGENT => "Extend: the curve has no tangent at that end",
        MSG_BEHIND_END => {
            "Extend: the picked point is at or behind the curve end, or on the existing arc \
             (OURS: a dynamic extension never shortens the curve)"
        }
        MSG_NO_DIRECTION => {
            "Extend: the picked point lies on the arc's axis, or the end is degenerate"
        }
        MSG_INVALID_GEOMETRY => "Extend: the curve end or the picked point is not usable",
        _ => "",
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExtendStep {
    pub phase: u32,
    pub facts: u32,
    /// Boundaries and curves collected so far.
    pub boundaries: u32,
    pub curves: u32,
    /// `extend::EXTEND_STYLE_*` and `EXTEND_SEG_*` of the end segment.
    pub style: u32,
    pub end_kind: u32,
    /// `END_START` or `END_END`.
    pub end: u32,
    pub reserved: u32,
    pub number: f64,
    pub point: [f64; 3],
    pub end_point: [f64; 3],
    /// The curve's own tangent at that end (it points into the curve at the start).
    pub tangent: [f64; 3],
    pub arc_center: [f64; 3],
    pub arc_radius: f64,
    pub arc_angles: [f64; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExtendReply {
    pub action: u32,
    /// The phase the command is in after this answer.
    pub phase: u32,
    pub message: u32,
    pub reserved: u32,
    pub length: f64,
}

/// The end nearest the pick; `END_END` on a tie.
pub fn nearest_end(start: [f64; 3], end: [f64; 3], pick: [f64; 3]) -> u8 {
    let far = |p: [f64; 3]| {
        (p[0] - pick[0])
            .dhypot(p[1] - pick[1])
            .dhypot(p[2] - pick[2])
    };
    if far(start) < far(end) {
        END_START
    } else {
        END_END
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The extension length that reaches the picked point's projection, or the message refusing it.
fn picked_length(step: &ExtendStep, has: impl Fn(u32) -> bool) -> Result<f64, u32> {
    if has(CURVE_IS_CLOSED) {
        return Err(MSG_CLOSED);
    }
    let style = ExtendStyle::from_code(step.style).map_err(|_| MSG_INVALID_GEOMETRY)?;
    let style = match style {
        ExtendStyle::Natural => {
            natural_style_for(SegmentKind::from_code(step.end_kind).ok_or(MSG_INVALID_GEOMETRY)?)
        }
        other => other,
    };
    if style == ExtendStyle::Smooth {
        return Err(MSG_SMOOTH);
    }
    if !has(HAS_TANGENT) {
        return Err(MSG_NO_TANGENT);
    }
    let outward = match u8::try_from(step.end) {
        Ok(END_END) => step.tangent,
        Ok(END_START) => step.tangent.map(|v| -v),
        _ => return Err(MSG_INVALID_GEOMETRY),
    };
    let length = if style == ExtendStyle::Line {
        project_line_extension_length(step.end_point, outward, step.point)
    } else if has(HAS_ARC) {
        // The circle's plane holds the radius to the end and the tangent there.
        let c = step.arc_center;
        let p = step.end_point;
        let normal = cross([p[0] - c[0], p[1] - c[1], p[2] - c[2]], outward);
        let span = (step.arc_angles[1] - step.arc_angles[0]).abs();
        project_arc_extension_length(c, normal, p, outward, step.arc_radius, span, step.point)
    } else {
        return Err(MSG_ARC_NEEDS_ARC);
    };
    length.map_err(|code| match code {
        ERR_BEHIND_END => MSG_BEHIND_END,
        ERR_DEGENERATE => MSG_NO_DIRECTION,
        _ => MSG_INVALID_GEOMETRY,
    })
}

/// What the command does with one answer. `None` for an unknown phase.
pub fn extend_step(step: &ExtendStep) -> Option<ExtendReply> {
    let has = |fact: u32| step.facts & fact != 0;
    let reply = |action, phase, message| ExtendReply {
        action,
        phase,
        message,
        ..ExtendReply::default()
    };
    let refuse = |message| reply(ACTION_WAIT, step.phase, message);
    let finish = |message| reply(ACTION_FINISH, step.phase, message);
    let by_length = |action, phase| {
        if step.number.is_finite() && step.number > 0.0 {
            ExtendReply {
                length: step.number,
                ..reply(action, phase, MSG_NONE)
            }
        } else {
            refuse(MSG_NOT_POSITIVE)
        }
    };
    Some(match step.phase {
        PHASE_BOUNDARIES => {
            if has(IS_EMPTY) {
                let next = if step.boundaries == 0 {
                    PHASE_DYNAMIC_CURVE
                } else {
                    PHASE_CURVES
                };
                reply(ACTION_WAIT, next, MSG_NONE)
            } else if has(IS_NUMBER) {
                by_length(ACTION_SET_LENGTH, PHASE_CURVES)
            } else if !has(HAS_OBJECT) {
                refuse(MSG_NO_OBJECT)
            } else {
                reply(ACTION_ADD_BOUNDARY, PHASE_BOUNDARIES, MSG_NONE)
            }
        }
        PHASE_CURVES => {
            if has(IS_EMPTY) && step.curves == 0 {
                finish(MSG_CANCELLED)
            } else if has(IS_EMPTY) {
                reply(ACTION_RUN, PHASE_CURVES, MSG_NONE)
            } else if !has(HAS_OBJECT) {
                refuse(MSG_NO_OBJECT)
            } else {
                reply(ACTION_ADD_CURVE, PHASE_CURVES, MSG_NONE)
            }
        }
        PHASE_DYNAMIC_CURVE => {
            if has(IS_EMPTY) {
                finish(MSG_CANCELLED)
            } else if !has(HAS_OBJECT) {
                refuse(MSG_NO_OBJECT)
            } else if !has(OBJECT_IS_CURVE) {
                refuse(MSG_NOT_CURVE)
            } else if has(CURVE_IS_CLOSED) {
                refuse(MSG_CLOSED)
            } else {
                reply(ACTION_SET_TARGET, PHASE_DYNAMIC_END, MSG_NONE)
            }
        }
        PHASE_DYNAMIC_END => {
            if has(IS_EMPTY) {
                finish(MSG_CANCELLED)
            } else if !has(OBJECT_IS_CURVE) {
                finish(MSG_CURVE_GONE)
            } else if has(IS_NUMBER) {
                by_length(ACTION_EXTEND, PHASE_DYNAMIC_END)
            } else if !has(IS_POINT) {
                refuse(MSG_NOT_A_POINT)
            } else {
                match picked_length(step, has) {
                    Ok(length) => ExtendReply {
                        length,
                        ..reply(ACTION_EXTEND, PHASE_DYNAMIC_END, MSG_NONE)
                    },
                    Err(message) => refuse(message),
                }
            }
        }
        _ => return None,
    })
}

/// Decide one answer. Returns 0, or -1 with nothing written.
///
/// # Safety
/// `step` must point to one initialized `ExtendStep` and `reply` to one writable `ExtendReply`
/// that does not overlap it.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_command_step_v1(
    step: *const ExtendStep,
    reply: *mut ExtendReply,
) -> i32 {
    if step.is_null()
        || reply.is_null()
        || !crate::raw_span_is_valid(step, 1)
        || !crate::raw_span_is_valid(reply.cast_const(), 1)
        || crate::curve_extend::spans_overlap(step, 1, reply, 1)
    {
        return ERR_INVALID;
    }
    match extend_step(unsafe { &*step }) {
        Some(answer) => {
            unsafe { reply.write(answer) };
            OK
        }
        None => ERR_INVALID,
    }
}

/// `END_START` or `END_END`, whichever is nearer the pick; -1 for an invalid pointer.
///
/// # Safety
/// `points` must point to 9 initialized `f64`: the curve's start, its end and the pick.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_nearest_end_v1(points: *const f64) -> i32 {
    match unsafe { crate::checked_slice(points, 9) } {
        Some(&[a, b, c, d, e, f, g, h, i]) => {
            i32::from(nearest_end([a, b, c], [d, e, f], [g, h, i]))
        }
        _ => ERR_INVALID,
    }
}

/// The message text for a code: static UTF-8 that is not NUL-terminated. Null for a null `len`.
///
/// # Safety
/// `len` must be null or point to one writable `usize`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_extend_message_v1(
    code: u32,
    len: *mut usize,
) -> *const u8 {
    if len.is_null() || !crate::raw_span_is_valid(len.cast_const(), 1) {
        return std::ptr::null();
    }
    let text = message(code);
    unsafe { len.write(text.len()) };
    text.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extend::{
        EXTEND_SEG_ARC, EXTEND_SEG_OTHER, EXTEND_SEG_POLYLINE, EXTEND_STYLE_ARC, EXTEND_STYLE_LINE,
        EXTEND_STYLE_NATURAL, EXTEND_STYLE_SMOOTH,
    };
    use std::f64::consts::PI;

    const CURVE: u32 = HAS_OBJECT | OBJECT_IS_CURVE | HAS_TANGENT;

    fn at(phase: u32, facts: u32) -> ExtendStep {
        ExtendStep {
            phase,
            facts,
            ..ExtendStep::default()
        }
    }

    fn outcome(step: &ExtendStep) -> (u32, u32, u32) {
        let reply = extend_step(step).expect("known phase");
        (reply.action, reply.phase, reply.message)
    }

    /// The line (0,0,0)-(10,0,0), extended at `end`, with `point` picked.
    fn line(end: u8, point: [f64; 3]) -> ExtendStep {
        ExtendStep {
            end: end.into(),
            end_kind: EXTEND_SEG_POLYLINE,
            point,
            end_point: if end == END_END {
                [10.0, 0.0, 0.0]
            } else {
                [0.0; 3]
            },
            tangent: [1.0, 0.0, 0.0],
            ..at(PHASE_DYNAMIC_END, CURVE | IS_POINT)
        }
    }

    /// A quarter circle of radius 5 about (1,2,3) in the XZ plane, from +X to +Z.
    fn arc(end: u8, point: [f64; 3]) -> ExtendStep {
        let (end_point, tangent) = if end == END_END {
            ([1.0, 2.0, 8.0], [-1.0, 0.0, 0.0])
        } else {
            ([6.0, 2.0, 3.0], [0.0, 0.0, 1.0])
        };
        ExtendStep {
            end: end.into(),
            end_kind: EXTEND_SEG_ARC,
            point,
            end_point,
            tangent,
            arc_center: [1.0, 2.0, 3.0],
            arc_radius: 5.0,
            arc_angles: [0.0, PI / 2.0],
            ..at(PHASE_DYNAMIC_END, CURVE | IS_POINT | HAS_ARC)
        }
    }

    #[test]
    fn boundaries_then_length_objects_or_dynamic_extend() {
        let mut step = at(PHASE_BOUNDARIES, IS_EMPTY);
        assert_eq!(outcome(&step), (ACTION_WAIT, PHASE_DYNAMIC_CURVE, MSG_NONE));
        step.boundaries = 1;
        assert_eq!(outcome(&step), (ACTION_WAIT, PHASE_CURVES, MSG_NONE));
        // A typed number is a length even where an object has that name.
        let mut step = at(PHASE_BOUNDARIES, IS_NUMBER | HAS_OBJECT);
        step.number = 2.5;
        assert_eq!(outcome(&step), (ACTION_SET_LENGTH, PHASE_CURVES, MSG_NONE));
        assert_eq!(extend_step(&step).expect("reply").length, 2.5);
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            step.number = bad;
            assert_eq!(
                outcome(&step),
                (ACTION_WAIT, PHASE_BOUNDARIES, MSG_NOT_POSITIVE)
            );
        }
        assert_eq!(
            outcome(&at(PHASE_BOUNDARIES, 0)),
            (ACTION_WAIT, PHASE_BOUNDARIES, MSG_NO_OBJECT)
        );
        assert_eq!(
            outcome(&at(PHASE_BOUNDARIES, HAS_OBJECT)),
            (ACTION_ADD_BOUNDARY, PHASE_BOUNDARIES, MSG_NONE)
        );
    }

    #[test]
    fn curves_repeat_until_enter_and_enter_alone_cancels() {
        let mut step = at(PHASE_CURVES, IS_EMPTY);
        assert_eq!(outcome(&step), (ACTION_FINISH, PHASE_CURVES, MSG_CANCELLED));
        step.curves = 2;
        assert_eq!(outcome(&step), (ACTION_RUN, PHASE_CURVES, MSG_NONE));
        // Here a number is a name.
        assert_eq!(
            outcome(&at(PHASE_CURVES, IS_NUMBER)),
            (ACTION_WAIT, PHASE_CURVES, MSG_NO_OBJECT)
        );
        assert_eq!(
            outcome(&at(PHASE_CURVES, IS_NUMBER | HAS_OBJECT)),
            (ACTION_ADD_CURVE, PHASE_CURVES, MSG_NONE)
        );
    }

    #[test]
    fn the_dynamic_curve_must_be_an_open_curve() {
        for (facts, expected) in [
            (
                IS_EMPTY,
                (ACTION_FINISH, PHASE_DYNAMIC_CURVE, MSG_CANCELLED),
            ),
            (0, (ACTION_WAIT, PHASE_DYNAMIC_CURVE, MSG_NO_OBJECT)),
            (
                HAS_OBJECT,
                (ACTION_WAIT, PHASE_DYNAMIC_CURVE, MSG_NOT_CURVE),
            ),
            (
                CURVE | CURVE_IS_CLOSED,
                (ACTION_WAIT, PHASE_DYNAMIC_CURVE, MSG_CLOSED),
            ),
            (CURVE, (ACTION_SET_TARGET, PHASE_DYNAMIC_END, MSG_NONE)),
        ] {
            assert_eq!(outcome(&at(PHASE_DYNAMIC_CURVE, facts)), expected);
        }
    }

    #[test]
    fn the_dynamic_end_takes_a_length_or_a_point() {
        let wait = |message| (ACTION_WAIT, PHASE_DYNAMIC_END, message);
        let end = |facts| outcome(&at(PHASE_DYNAMIC_END, facts));
        let finish = |message| (ACTION_FINISH, PHASE_DYNAMIC_END, message);
        assert_eq!(end(CURVE | IS_EMPTY), finish(MSG_CANCELLED));
        assert_eq!(end(IS_POINT), finish(MSG_CURVE_GONE));
        assert_eq!(end(CURVE), wait(MSG_NOT_A_POINT));
        assert_eq!(end(CURVE | IS_NUMBER), wait(MSG_NOT_POSITIVE));
        // A number wins over a point reading of the same text.
        let mut step = line(END_END, [14.0, 3.0, 0.0]);
        step.facts |= IS_NUMBER;
        step.number = 2.5;
        assert_eq!(extend_step(&step).expect("reply").length, 2.5);
        assert_eq!(extend_step(&at(4, IS_EMPTY)), None);
    }

    #[test]
    fn a_pick_projects_onto_the_line_at_either_end_and_never_shortens_it() {
        let length = |step: &ExtendStep| {
            let reply = extend_step(step).expect("reply");
            (reply.action == ACTION_EXTEND).then_some(reply.length)
        };
        assert_eq!(length(&line(END_END, [14.0, 3.0, 0.0])), Some(4.0));
        assert_eq!(length(&line(END_START, [-4.0, 3.0, 0.0])), Some(4.0));
        for step in [
            line(END_END, [8.0, 3.0, 0.0]),
            line(END_END, [10.0, 3.0, 0.0]),
            line(END_START, [2.0, 0.0, 0.0]),
        ] {
            assert_eq!(
                outcome(&step),
                (ACTION_WAIT, PHASE_DYNAMIC_END, MSG_BEHIND_END)
            );
        }
    }

    #[test]
    fn a_pick_projects_onto_the_arcs_own_circle_in_its_own_plane() {
        // Off the circle and off its plane: only the angle counts.
        let end = extend_step(&arc(END_END, [-9.0, 7.0, 3.0])).expect("reply");
        assert_eq!(end.action, ACTION_EXTEND);
        assert!((end.length - 2.5 * PI).abs() < 1e-12, "{end:?}");
        let start = extend_step(&arc(END_START, [1.0, 0.0, -7.0])).expect("reply");
        assert!((start.length - 2.5 * PI).abs() < 1e-12, "{start:?}");
        let refused = |step| outcome(&step).2;
        assert_eq!(refused(arc(END_END, [4.0, 2.0, 6.0])), MSG_BEHIND_END);
        assert_eq!(refused(arc(END_END, [1.0, 9.0, 3.0])), MSG_NO_DIRECTION);
        // Type=Line on an arc's end follows the tangent.
        let mut tangent = arc(END_END, [-3.0, 2.0, 0.0]);
        tangent.style = EXTEND_STYLE_LINE;
        assert_eq!(extend_step(&tangent).expect("reply").length, 4.0);
    }

    #[test]
    fn the_type_option_decides_the_shape_or_is_refused_by_name() {
        let refused = |style, end_kind, drop: u32| {
            let mut step = line(END_END, [14.0, 3.0, 0.0]);
            step.style = style;
            step.end_kind = end_kind;
            step.facts &= !drop;
            outcome(&step).2
        };
        assert_eq!(
            refused(EXTEND_STYLE_SMOOTH, EXTEND_SEG_POLYLINE, 0),
            MSG_SMOOTH
        );
        assert_eq!(
            refused(EXTEND_STYLE_NATURAL, EXTEND_SEG_OTHER, 0),
            MSG_SMOOTH
        );
        assert_eq!(refused(EXTEND_STYLE_LINE, EXTEND_SEG_OTHER, 0), MSG_NONE);
        assert_eq!(
            refused(EXTEND_STYLE_ARC, EXTEND_SEG_POLYLINE, 0),
            MSG_ARC_NEEDS_ARC
        );
        assert_eq!(
            refused(EXTEND_STYLE_LINE, EXTEND_SEG_POLYLINE, HAS_TANGENT),
            MSG_NO_TANGENT
        );
        assert_eq!(refused(9, EXTEND_SEG_POLYLINE, 0), MSG_INVALID_GEOMETRY);
        let mut closed = line(END_END, [14.0, 3.0, 0.0]);
        closed.facts |= CURVE_IS_CLOSED;
        assert_eq!(outcome(&closed).2, MSG_CLOSED);
        let mut bad = line(END_END, [f64::NAN, 3.0, 0.0]);
        assert_eq!(outcome(&bad).2, MSG_INVALID_GEOMETRY);
        bad = line(END_END, [14.0, 3.0, 0.0]);
        bad.end = 7;
        assert_eq!(outcome(&bad).2, MSG_INVALID_GEOMETRY);
    }

    #[test]
    fn the_pick_chooses_the_nearer_end() {
        let (a, b) = ([0.0; 3], [10.0, 0.0, 0.0]);
        assert_eq!(nearest_end(a, b, [4.9, 8.0, 0.0]), END_START);
        assert_eq!(nearest_end(a, b, [5.0, 8.0, 0.0]), END_END);
        assert_eq!(nearest_end(a, b, [5.1, 0.0, 0.0]), END_END);
    }

    #[test]
    fn c_abi_writes_only_on_success() {
        let step = line(END_START, [-4.0, 3.0, 0.0]);
        let mut reply = ExtendReply::default();
        let call = narwhal_pure_core_extend_command_step_v1;
        assert_eq!(unsafe { call(&step, &mut reply) }, OK);
        assert_eq!(Some(reply), extend_step(&step));
        let before = reply;
        assert_eq!(unsafe { call(std::ptr::null(), &mut reply) }, ERR_INVALID);
        assert_eq!(unsafe { call(&at(9, 0), &mut reply) }, ERR_INVALID);
        assert_eq!(unsafe { call(&step, std::ptr::null_mut()) }, ERR_INVALID);
        assert_eq!(reply, before);
        let mut shared = step;
        let aliased: *mut ExtendReply = (&raw mut shared).cast();
        assert_eq!(
            unsafe { call(aliased.cast_const().cast(), aliased) },
            ERR_INVALID
        );
        assert_eq!(shared, step);

        let points = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let nearest = narwhal_pure_core_extend_nearest_end_v1;
        assert_eq!(unsafe { nearest(points.as_ptr()) }, i32::from(END_START));
        assert_eq!(unsafe { nearest(std::ptr::null()) }, ERR_INVALID);

        let mut len = 0_usize;
        for code in MSG_NONE..=MSG_INVALID_GEOMETRY + 1 {
            let text = unsafe { narwhal_pure_core_extend_message_v1(code, &mut len) };
            let bytes = unsafe { std::slice::from_raw_parts(text, len) };
            assert_eq!(bytes, message(code).as_bytes());
            assert_eq!(
                bytes.is_empty(),
                !(MSG_CANCELLED..=MSG_INVALID_GEOMETRY).contains(&code)
            );
        }
        let none = unsafe { narwhal_pure_core_extend_message_v1(1, std::ptr::null_mut()) };
        assert!(none.is_null());
    }
}
