//! A PolyCurve's callback-search brackets: its segment joints and its NURBS segments'
//! knots mapped into the PolyCurve's own parameter, plus the equal spans.
//!
//! Replaces `native_nearest._segment_breaks` and the joint/equal-span merge in
//! `CallbackCurve.__init__` (Python). The host reads only the SDK's segment structure
//! (`SegmentDomain`, `SegmentCurve(i).Domain`, its `Knots`); every number computed from
//! it is computed here, in the same operation order, so the bits are unchanged.

/// Knots accepted in total, as the host bound before this moved (`< 100000`).
pub const MAX_BREAK_KNOTS: usize = 100_000;
/// Segments read, as the host bound (`min(count, 20000)`).
pub const MAX_SEGMENTS: usize = 20_000;
/// Equal spans, as `_span_count` clamps (`min(max(1, n), 20000)`).
pub const MAX_SPANS: usize = 20_000;

/// One segment: its domain in the PolyCurve `(a, b)`, its own domain `(s0, s1)`, and
/// `Some(knots)` when it exposes `Knots`.
pub struct Segment<'a> {
    pub a: f64,
    pub b: f64,
    pub s0: f64,
    pub s1: f64,
    pub knots: Option<&'a [f64]>,
}

/// Joints and mapped knots (finite only), then — when any — the `span_count` equal
/// spans' interior parameters over `[t0, t1]`. Empty when there are no joints.
pub fn callback_breaks(segments: &[Segment], t0: f64, t1: f64, span_count: usize) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for seg in segments.iter().take(MAX_SEGMENTS) {
        let (a, b, s0, s1) = (seg.a, seg.b, seg.s0, seg.s1);
        out.push(a);
        if let Some(ks) = seg.knots {
            if s1 > s0 && out.len() + ks.len() < MAX_BREAK_KNOTS {
                out.extend(ks.iter().map(|&k| a + (b - a) * (k - s0) / (s1 - s0)));
            }
        }
    }
    out.retain(|v| v.is_finite());
    if !out.is_empty() {
        let n = span_count.clamp(1, MAX_SPANS);
        out.extend((1..n).map(|i| t0 + (t1 - t0) * i as f64 / n as f64));
    }
    out
}

/// C ABI. `rows` holds 5 values per segment: `a, b, s0, s1, knot_count` where a negative
/// `knot_count` means the segment exposes no `Knots`; `knots` holds every exposed knot in
/// segment order. Writes the breaks to `out` (capacity `out_cap`) and their number to
/// `out_len`. Returns 0; -2 for malformed rows or too small an output; -1 for bad pointers.
///
/// # Safety
/// `rows` readable for `segment_count * 5`, `knots` for `knot_count`, `out` writable for
/// `out_cap`, `out_len` writable.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_polycurve_callback_breaks_v1(
    rows: *const f64,
    segment_count: usize,
    knots: *const f64,
    knot_count: usize,
    t0: f64,
    t1: f64,
    span_count: usize,
    out: *mut f64,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if out_len.is_null() || segment_count > MAX_SEGMENTS {
        return if out_len.is_null() { -1 } else { -2 };
    }
    let (Some(rows), Some(knots)) = (
        crate::checked_slice(rows, segment_count.saturating_mul(5)),
        crate::checked_slice(knots, knot_count),
    ) else {
        return -1;
    };
    let mut segments = Vec::with_capacity(segment_count);
    let mut at = 0usize;
    for r in rows.chunks_exact(5) {
        let ks = if r[4] < 0.0 {
            None
        } else {
            if r[4].fract() != 0.0 || r[4] > (knots.len() - at) as f64 {
                return -2;
            }
            let n = r[4] as usize;
            at += n;
            Some(&knots[at - n..at])
        };
        segments.push(Segment {
            a: r[0],
            b: r[1],
            s0: r[2],
            s1: r[3],
            knots: ks,
        });
    }
    if at != knots.len() {
        return -2;
    }
    let got = callback_breaks(&segments, t0, t1, span_count);
    let Some(dst) = crate::checked_slice_mut(out, out_cap) else {
        return -1;
    };
    if got.len() > dst.len() {
        return -2;
    }
    dst[..got.len()].copy_from_slice(&got);
    *out_len = got.len();
    0
}
