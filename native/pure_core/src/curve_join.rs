//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Join's chain assembly: one joined curve from the members `joinchain` ordered (each with
//! its reverse flag), moved here from the retired Python `bridge._build_polyline_chain` /
//! `_build_polycurve_chain` / `_polyline_vertices`. The host only converts curves.
//!
//! MEASURED (commands/join.htm): "Join turns lines into polylines, curves into polycurves".
//! A member is STRAIGHT when every one of its segments is an exact line or polyline
//! (`curve_offset::whole`, from the exact NURBS data -- not its class). Then:
//! * every member straight -> one polyline; a joint within `tolerance` is one vertex;
//! * otherwise one joined curve: a run of two or more consecutive straight members becomes
//!   ONE polyline segment (MEASURED Research13 #78: two lines and a free curve joined to
//!   "Open polycurve with 2 curve segments"), every other member keeps its own exact
//!   segments (reversed where the chain needs it), flattened as `PolyCurve.RemoveNesting`.

use crate::curve_offset::{dist, serialize, whole, Nc, Object, Whole, P3};

/// One chain member: its segments (a polycurve's, or the curve itself), whether the chain
/// runs it backwards, and its class hint (echoed when the member is kept whole).
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub segments: Vec<Nc>,
    pub reverse: bool,
}

/// The member's vertices in its own direction when it is only straight runs, else None.
fn vertices(m: &Member) -> Option<Vec<P3>> {
    let mut out: Vec<P3> = Vec::new();
    for s in &m.segments {
        let run = match whole(s) {
            Whole::Line(a, b) => vec![a, b],
            Whole::Polyline(v) => v,
            _ => return None,
        };
        let skip = usize::from(out.last().is_some_and(|l| *l == run[0]));
        out.extend_from_slice(&run[skip..]);
    }
    (out.len() >= 2).then_some(out)
}

/// `_build_polyline_chain`: the merged polyline of straight members, or None.
fn polyline(members: &[&Member], tolerance: f64) -> Option<Nc> {
    let mut verts: Vec<P3> = Vec::new();
    for m in members {
        let mut run = vertices(m)?;
        if m.reverse {
            run.reverse();
        }
        let skip = usize::from(verts.last().is_some_and(|l| dist(*l, run[0]) <= tolerance));
        verts.extend_from_slice(&run[skip..]);
    }
    (verts.len() >= 2).then(|| Nc::polyline(&verts))
}

fn own(m: &Member) -> Vec<Nc> {
    if m.reverse {
        m.segments.iter().rev().map(Nc::reversed).collect()
    } else {
        m.segments.clone()
    }
}

/// The joined curve for one chain, or None when it cannot be built.
pub fn assemble(members: &[Member], tolerance: f64) -> Option<Object> {
    if members.is_empty() || members.iter().any(|m| m.segments.is_empty()) {
        return None;
    }
    let all: Vec<&Member> = members.iter().collect();
    if let Some(p) = polyline(&all, tolerance) {
        return Some(vec![p]);
    }
    let mut out: Object = Vec::new();
    let mut run: Vec<&Member> = Vec::new();
    let flush = |run: &mut Vec<&Member>, out: &mut Object| -> Option<()> {
        if run.len() >= 2 {
            out.push(polyline(run, tolerance)?);
        } else {
            for m in run.iter() {
                out.extend(own(m));
            }
        }
        run.clear();
        Some(())
    };
    for m in members {
        if vertices(m).is_some() {
            run.push(m);
            continue;
        }
        flush(&mut run, &mut out)?;
        out.extend(own(m));
    }
    flush(&mut run, &mut out)?;
    Some(out)
}

/// Read `[member_count, per member: reverse, segment_count, per segment: kind, degree,
/// rational, knot_count, cv_count, knots..., cvs (4 each)...]`.
fn parse(data: &[f64]) -> Option<Vec<Member>> {
    let int = |v: f64| (v >= 0.0 && v.fract() == 0.0 && v < 1e9).then_some(v as usize);
    let mut at = 1;
    let mut members = Vec::new();
    for _ in 0..int(*data.first()?)? {
        let reverse = *data.get(at)? != 0.0;
        let count = int(*data.get(at + 1)?)?;
        at += 2;
        let mut segments = Vec::new();
        for _ in 0..count {
            let h = data.get(at..at + 5)?;
            let (kind, degree, nk, nc) = (int(h[0])?, int(h[1])?, int(h[3])?, int(h[4])?);
            let knots = data.get(at + 5..at + 5 + nk)?.to_vec();
            let cvs = data.get(at + 5 + nk..at + 5 + nk + 4 * nc)?.to_vec();
            at += 5 + nk + 4 * nc;
            if degree < 1 || nc <= degree || nk != nc + degree - 1 {
                return None;
            }
            segments.push(Nc {
                kind: kind as u32,
                degree,
                rational: h[2] != 0.0,
                knots,
                cvs,
            });
        }
        members.push(Member { segments, reverse });
    }
    (at == data.len()).then_some(members)
}

/// The joined curve of one chain for the host: `input` as [`parse`] reads it; writes
/// `curve_offset::serialize` of the one object to `out` and its length to `len`. Returns 0
/// (built), 1 (cannot be built), 4 (room: only `len` written) or -1 (malformed).
///
/// # Safety
/// `input` holds `input_len` readable doubles, `out` `out_capacity` writable ones (or is
/// null when `out_capacity` is 0), and `len` one writable `u64`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_join_chain_v1(
    input: *const f64,
    input_len: usize,
    tolerance: f64,
    out: *mut f64,
    out_capacity: usize,
    len: *mut u64,
) -> i32 {
    let Some(data) = (unsafe { crate::checked_slice(input, input_len) }) else {
        return -1;
    };
    if len.is_null() || tolerance.is_nan() || tolerance < 0.0 {
        return -1;
    }
    let Some(members) = parse(data) else {
        return -1;
    };
    let Some(object) = assemble(&members, tolerance) else {
        return 1;
    };
    let flat = serialize(&[object]);
    unsafe { *len = flat.len() as u64 };
    if flat.len() > out_capacity {
        return 4;
    }
    let Some(dst) = (unsafe { crate::checked_slice_mut(out, flat.len()) }) else {
        return -1;
    };
    dst.copy_from_slice(&flat);
    0
}
