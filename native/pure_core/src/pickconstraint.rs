//! Bounded live pick/Ortho solver. Display/prompt state stays in the host.
//! Wire v1: 32 finite doubles; operations APPLY=0, FIXED=1, UNIT=2,
//! RADIUS=3, ORTHO=4. Output is four doubles (xyz, radius).
//! Input offsets: base 0..3, cursor 3..6, plane origin 6..9,
//! plane X/Y/Z 9..18, locked direction 18..21; 21/22 reserved;
//! distance 23, has-distance 24, angle degrees 25, has-angle 26,
//! incremental 27, lock (none/direction/circle = 0/1/2) 28,
//! circle radius 29, Ortho degrees 30, reserved 31. Flags are 0/1.
//! Reserved values must be finite, and are otherwise ignored.
//! Status 0=point, 1=no direction/fixed point, negative=invalid; no writes
//! on errors or status 1. Null, misaligned and overlapping buffers are refused.
//! Caller remains responsible for actual allocation validity and exclusive output access.
use crate::detmath::DetMath;
use std::slice;
type V = [f64; 3];
fn v(a: &[f64], i: usize) -> V {
    [a[i], a[i + 1], a[i + 2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: V, s: f64) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(a: V) -> Option<V> {
    let n = dot(a, a).sqrt();
    if n < 1e-12 {
        None
    } else {
        Some(scale_div(a, n))
    }
}
fn scale_div(a: V, n: f64) -> V {
    [a[0] / n, a[1] / n, a[2] / n]
}
fn angle(a: &[f64]) -> Option<V> {
    let t = a[25].to_radians();
    let x = v(a, 9);
    let y = v(a, 12);
    let z = v(a, 15);
    unit(add(
        add(scale(x, t.dcos()), scale(y, t.dsin())),
        scale(z, 0.0),
    ))
}
fn fixed(a: &[f64]) -> Option<V> {
    if a[24] != 1.0 || a[27] != 0.0 {
        return None;
    }
    let d = if a[26] == 1.0 {
        angle(a)
    } else if a[28] == 1.0 {
        Some(v(a, 18))
    } else {
        None
    };
    d.map(|d| add(v(a, 0), scale(d, a[23])))
}
fn solve(op: u32, a: &[f64]) -> Result<Option<[f64; 4]>, i32> {
    if !a.iter().all(|x| x.is_finite()) {
        return Err(-2);
    }
    if ![a[24], a[26], a[27]].iter().all(|x| *x == 0.0 || *x == 1.0)
        || ![0.0, 1.0, 2.0].contains(&a[28])
        || a[23] < 0.0
        || a[29] < 0.0
    {
        return Err(-2);
    }
    let b = v(a, 0);
    let cursor = v(a, 3);
    let p = match op {
        0 => {
            if let Some(p) = fixed(a) {
                p
            } else {
                let mut p = cursor;
                if a[26] == 1.0 || a[28] == 1.0 {
                    let d = if a[26] == 1.0 {
                        angle(a).ok_or(-2)?
                    } else {
                        v(a, 18)
                    };
                    p = add(b, scale(d, dot(sub(p, b), d)));
                } else if a[28] == 2.0 {
                    let n = v(a, 15);
                    let d = sub(p, b);
                    let d = sub(d, scale(n, dot(d, n)));
                    match unit(d) {
                        Some(u) => p = add(b, scale(u, a[29])),
                        None => return Ok(Some([p[0], p[1], p[2], 0.0])),
                    }
                }
                if a[24] == 1.0 {
                    let d = sub(p, b);
                    let length = dot(d, d).sqrt();
                    if let Some(u) = unit(d) {
                        let mut r = a[23];
                        if a[27] == 1.0 {
                            if r == 0.0 {
                                return Err(-2);
                            }
                            r *= (length / r).round_ties_even().max(1.0);
                        }
                        p = add(b, scale(u, r));
                    }
                }
                p
            }
        }
        1 => match fixed(a) {
            Some(p) => p,
            None => return Ok(None),
        },
        2 => match unit(sub(cursor, b)) {
            Some(p) => p,
            None => return Ok(None),
        },
        3 => {
            let d = sub(cursor, b);
            let r = d[0].dhypot(d[1]).dhypot(d[2]);
            if r < 1e-12 {
                return Ok(None);
            }
            return Ok(Some([0.0, 0.0, 0.0, r]));
        }
        4 => {
            let step = a[30].to_radians();
            if step <= 0.0 {
                cursor
            } else {
                let o = v(a, 6);
                let x = v(a, 9);
                let y = v(a, 12);
                let z = v(a, 15);
                let db = sub(b, o);
                let dp = sub(cursor, o);
                let bu = dot(db, x);
                let bv = dot(db, y);
                let bw = dot(db, z);
                let du = dot(dp, x) - bu;
                let dv = dot(dp, y) - bv;
                if du == 0.0 && dv == 0.0 {
                    cursor
                } else {
                    let t = (dv.datan2(du) / step).round_ties_even() * step;
                    let snap = |q: f64| {
                        if q.abs() < 1e-12 {
                            0.0
                        } else if (q.abs() - 1.0).abs() < 1e-12 {
                            1.0_f64.copysign(q)
                        } else {
                            q
                        }
                    };
                    let cu = snap(t.dcos());
                    let cv = snap(t.dsin());
                    let t = du * cu + dv * cv;
                    // Preserve CPlane.to_world's left-associative arithmetic.
                    let u = bu + t * cu;
                    let v = bv + t * cv;
                    [
                        o[0] + x[0] * u + y[0] * v + z[0] * bw,
                        o[1] + x[1] * u + y[1] * v + z[1] * bw,
                        o[2] + x[2] * u + y[2] * v + z[2] * bw,
                    ]
                }
            }
        }
        _ => return Err(-1),
    };
    Ok(Some([p[0], p[1], p[2], 0.0]))
}
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_v1_capability() -> u32 {
    1
}
/// # Safety
/// Non-null, accepted pointers must designate readable/writable allocations of
/// the specified lengths with exclusive output access. Alignment, address overflow
/// and overlap are checked before creating a slice. Nothing is retained.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pickconstraint_v1(
    op: u32,
    input: *const f64,
    input_len: usize,
    output: *mut f64,
    output_len: usize,
) -> i32 {
    if input.is_null() || output.is_null() || input_len != 32 || output_len != 4 || op > 4 {
        return -1;
    }
    let start = input as usize;
    let dest = output as usize;
    let align = std::mem::align_of::<f64>();
    if !start.is_multiple_of(align) || !dest.is_multiple_of(align) {
        return -1;
    }
    let Some(end) = start.checked_add(32 * std::mem::size_of::<f64>()) else {
        return -1;
    };
    let Some(dest_end) = dest.checked_add(4 * std::mem::size_of::<f64>()) else {
        return -1;
    };
    if start < dest_end && dest < end {
        return -1;
    }
    let a = unsafe { slice::from_raw_parts(input, 32) };
    match solve(op, a) {
        Ok(Some(p)) if p.iter().all(|v| v.is_finite()) => {
            unsafe { std::ptr::copy_nonoverlapping(p.as_ptr(), output, 4) };
            0
        }
        Ok(Some(_)) => -3,
        Ok(None) => 1,
        Err(e) => e,
    }
}
/// Fixed typed event packet; header is checked before input is read. Input and
/// output have disjoint layout by construction; no state or pointers are retained.
#[repr(C)]
pub struct PickEventV1 {
    pub byte_size: u32,
    pub operation: u32,
    pub input: [f64; 32],
    pub output: [f64; 4],
}
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_event_v1_capability() -> u32 {
    std::mem::size_of::<PickEventV1>() as u32
}
/// # Safety
/// An aligned non-null pointer must reference at least a readable 8-byte header;
/// a header declaring the correct byte_size must reference a complete live packet
/// with exclusive writable output access. Misalignment/null/invalid headers are
/// refused. No writes occur on error or no-result status.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pickconstraint_event_v1(
    packet: *mut PickEventV1,
) -> i32 {
    let start = packet as usize;
    if packet.is_null()
        || !start.is_multiple_of(std::mem::align_of::<PickEventV1>())
        || start
            .checked_add(std::mem::size_of::<PickEventV1>())
            .is_none()
    {
        return -1;
    }
    let size = unsafe { std::ptr::addr_of!((*packet).byte_size).read() };
    let op = unsafe { std::ptr::addr_of!((*packet).operation).read() };
    if size != std::mem::size_of::<PickEventV1>() as u32 || op > 4 {
        return -1;
    }
    // Copy before writing: no live input reference can alias output, even when
    // this typed event entry point is called from a non-Rust host.
    let input = unsafe { std::ptr::addr_of!((*packet).input).read() };
    match solve(op, &input) {
        Ok(Some(p)) if p.iter().all(|v| v.is_finite()) => {
            unsafe { std::ptr::addr_of_mut!((*packet).output).write(p) };
            0
        }
        Ok(Some(_)) => -3,
        Ok(None) => 1,
        Err(e) => e,
    }
}

pub const PARSE_KIND_NONE: u32 = 0;
pub const PARSE_KIND_DISTANCE: u32 = 1;
pub const PARSE_KIND_ANGLE: u32 = 2;
pub const PARSE_KIND_ERROR: u32 = 3;

pub const ERR_INVALID: i32 = -1;
pub const ERR_VALUE: i32 = -2;
pub const ERR_NONFINITE: i32 = -3;
pub const ERR_SHORT: i32 = -4;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct PickParseReplyV1 {
    pub kind: u32,
    pub slice_start: u32,
    pub slice_end: u32,
    pub reserved: u32,
    pub value: f64,
    pub coords_reply: crate::coords_owned::Reply,
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn is_py_space(cp: u32) -> bool {
    char::from_u32(cp).is_some_and(crate::python_text::is_space)
}

fn trim_py(s: &[u32]) -> (usize, usize) {
    let mut lo = 0;
    let mut hi = s.len();
    while lo < hi && is_py_space(s[lo]) {
        lo += 1;
    }
    while lo < hi && is_py_space(s[hi - 1]) {
        hi -= 1;
    }
    (lo, hi)
}

/// Parse a typed command-line token as a pick constraint (`<angle` or bare distance).
/// Returns `(PickParseReplyV1, Option<Vec<u32>>)` where the optional UTF-32 message is
/// populated only for `PARSE_KIND_ERROR`.
pub fn parse_constraint(
    s: &[u32],
    model: &[u32],
    model_string: bool,
) -> (PickParseReplyV1, Option<Vec<u32>>) {
    let (lo, hi) = trim_py(s);
    if lo == hi {
        return (PickParseReplyV1::default(), None);
    }
    let trimmed = &s[lo..hi];
    if trimmed[0] == 60 {
        // '<angle' constraint
        let angle_slice = &trimmed[1..];
        let r = crate::coords_owned::parse(angle_slice, model, model_string, 2);
        if r.code != 0 {
            let model_opt = model_string.then_some(model);
            let msg = crate::coords_message::message(angle_slice, model_opt, &r, None)
                .ok()
                .flatten()
                .unwrap_or_default();
            return (
                PickParseReplyV1 {
                    kind: PARSE_KIND_ERROR,
                    slice_start: (lo + 1) as u32,
                    slice_end: hi as u32,
                    reserved: 0,
                    value: 0.0,
                    coords_reply: r,
                },
                Some(msg),
            );
        }
        return (
            PickParseReplyV1 {
                kind: PARSE_KIND_ANGLE,
                slice_start: (lo + 1) as u32,
                slice_end: hi as u32,
                reserved: 0,
                value: r.values[0],
                coords_reply: crate::coords_owned::Reply::default(),
            },
            None,
        );
    }
    if trimmed[0] == 64 || trimmed.contains(&60) || trimmed.contains(&44) {
        return (PickParseReplyV1::default(), None);
    }
    let r = crate::coords_owned::parse(trimmed, model, model_string, 1);
    if r.code != 0 {
        return (PickParseReplyV1::default(), None);
    }
    let value = r.values[0];
    if value == 0.0 || !value.is_finite() {
        return (PickParseReplyV1::default(), None);
    }
    (
        PickParseReplyV1 {
            kind: PARSE_KIND_DISTANCE,
            slice_start: lo as u32,
            slice_end: hi as u32,
            reserved: 0,
            value,
            coords_reply: crate::coords_owned::Reply::default(),
        },
        None,
    )
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_parse_v1_capability() -> u32 {
    std::mem::size_of::<PickParseReplyV1>() as u32
}

/// # Safety
/// Input spans must be valid initialized UTF-32 slices when non-empty.
/// Output pointers must be valid, aligned, writable, exclusive, and non-overlapping
/// with all inputs and each other. Caller-owned outputs may be uninitialized.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pickconstraint_parse_v1(
    input: *const u32,
    input_len: usize,
    model: *const u32,
    model_len: usize,
    model_kind: u32,
    unicode: u32,
    out_reply: *mut PickParseReplyV1,
    out_reply_size: usize,
    out_err: *mut u32,
    out_err_cap: usize,
    out_err_len: *mut usize,
) -> i32 {
    if out_reply.is_null()
        || out_err_len.is_null()
        || out_reply_size != std::mem::size_of::<PickParseReplyV1>()
        || model_kind > 1
        || unicode != 151
        || (model_kind == 0 && model_len != 0)
        || (out_err_cap > 0 && out_err.is_null())
    {
        return ERR_INVALID;
    }
    let (Some(in_r), Some(mod_r), Some(rep_r), Some(err_r), Some(len_r)) = (
        byte_range(input, input_len),
        byte_range(model, model_len),
        byte_range(out_reply.cast_const(), 1),
        byte_range(out_err.cast_const(), out_err_cap),
        byte_range(out_err_len.cast_const(), 1),
    ) else {
        return ERR_INVALID;
    };
    let inputs = [in_r, mod_r];
    let outputs = [rep_r, err_r, len_r];
    for &o in &outputs {
        for &i in &inputs {
            if ranges_overlap(i, o) {
                return ERR_INVALID;
            }
        }
    }
    if ranges_overlap(rep_r, err_r) || ranges_overlap(rep_r, len_r) || ranges_overlap(err_r, len_r)
    {
        return ERR_INVALID;
    }
    let s = if input_len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(input, input_len) }
    };
    let m = if model_len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(model, model_len) }
    };
    let (reply, err_msg) = parse_constraint(s, m, model_kind == 1);
    if let Some(msg) = err_msg {
        unsafe { std::ptr::write(out_err_len, msg.len()) };
        if out_err_cap < msg.len() {
            unsafe { std::ptr::write(out_reply, reply) };
            return ERR_SHORT;
        }
        if !msg.is_empty() {
            unsafe { std::ptr::copy_nonoverlapping(msg.as_ptr(), out_err, msg.len()) };
        }
    } else {
        unsafe { std::ptr::write(out_err_len, 0) };
    }
    unsafe { std::ptr::write(out_reply, reply) };
    0
}

/// Format the command-line constraint description, matching CPython's `:g` formatting.
pub fn describe_constraint(
    has_angle: bool,
    angle: f64,
    has_distance: bool,
    distance: f64,
    incremental: bool,
    lock_mode: u32,
    lock_radius: f64,
) -> Result<String, i32> {
    if lock_mode > 2
        || (has_angle && !angle.is_finite())
        || (has_distance && !distance.is_finite())
        || (lock_mode == 2 && !lock_radius.is_finite())
    {
        return Err(ERR_VALUE);
    }
    let mut bits: Vec<String> = Vec::with_capacity(3);
    if has_angle {
        bits.push(format!(
            "angle {}",
            crate::coords_message::py_format_g(angle)
        ));
    }
    if has_distance {
        let prefix = if incremental {
            "increment "
        } else {
            "distance "
        };
        bits.push(format!(
            "{prefix}{}",
            crate::coords_message::py_format_g(distance)
        ));
    }
    if lock_mode == 1 {
        bits.push("direction locked".to_string());
    } else if lock_mode == 2 {
        bits.push(format!(
            "circle locked (r={})",
            crate::coords_message::py_format_g(lock_radius)
        ));
    }
    Ok(bits.join(", "))
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_describe_v1_capability() -> u32 {
    1
}

/// # Safety
/// Output pointers must be valid, aligned, writable, exclusive, and non-overlapping.
/// Caller-owned output buffers may be uninitialized.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pickconstraint_describe_v1(
    has_angle: u32,
    angle: f64,
    has_distance: u32,
    distance: f64,
    incremental: u32,
    lock_mode: u32,
    lock_radius: f64,
    out_buf: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if out_len.is_null()
        || has_angle > 1
        || has_distance > 1
        || incremental > 1
        || (out_cap > 0 && out_buf.is_null())
    {
        return ERR_INVALID;
    }
    let (Some(buf_r), Some(len_r)) = (
        byte_range(out_buf.cast_const(), out_cap),
        byte_range(out_len.cast_const(), 1),
    ) else {
        return ERR_INVALID;
    };
    if ranges_overlap(buf_r, len_r) {
        return ERR_INVALID;
    }
    let text = match describe_constraint(
        has_angle != 0,
        angle,
        has_distance != 0,
        distance,
        incremental != 0,
        lock_mode,
        lock_radius,
    ) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let bytes = text.as_bytes();
    unsafe { std::ptr::write(out_len, bytes.len()) };
    if out_cap < bytes.len() {
        return ERR_SHORT;
    }
    if !bytes.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len()) };
    }
    0
}

/// Compute preview cursor for a typed size at a DISTANCE prompt.
/// - `mode == 0` (axis): `origin[0..3] + axis[3..6] * value[12]`.
/// - `mode == 1` (radial): project `cursor[3..6] - base[0..3]` into plane perpendicular to
///   `zaxis[9..12]`, normalize when length > 1e-9 else fall back to `xaxis[6..9]`, then
///   `base + u * value[12]`.
pub fn size_cursor(mode: u32, input: &[f64; 13]) -> Result<[f64; 3], i32> {
    if mode > 1 {
        return Err(ERR_INVALID);
    }
    if !input.iter().all(|x| x.is_finite()) {
        return Err(ERR_VALUE);
    }
    let value = input[12];
    let p = if mode == 0 {
        let origin = v(input, 0);
        let axis = v(input, 3);
        add(origin, scale(axis, value))
    } else {
        let base = v(input, 0);
        let cursor = v(input, 3);
        let xaxis = v(input, 6);
        let zaxis = v(input, 9);
        let d = sub(cursor, base);
        let along = dot(d, zaxis);
        let proj = sub(d, scale(zaxis, along));
        let max_c = proj[0].abs().max(proj[1].abs()).max(proj[2].abs());
        let u = if max_c == 0.0 {
            xaxis
        } else {
            let s = scale_div(proj, max_c);
            let s_len = dot(s, s).sqrt();
            let len = max_c * s_len;
            if len > 1e-9 {
                scale_div(s, s_len)
            } else {
                xaxis
            }
        };
        add(base, scale(u, value))
    };
    if !p.iter().all(|x| x.is_finite()) {
        return Err(ERR_NONFINITE);
    }
    Ok(p)
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_size_cursor_v1_capability() -> u32 {
    1
}

/// # Safety
/// Input must reference 13 initialized `f64` values; output must reference 3 writable,
/// exclusive, non-overlapping `f64` slots (may be uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pickconstraint_size_cursor_v1(
    mode: u32,
    input: *const f64,
    input_len: usize,
    output: *mut f64,
    output_len: usize,
) -> i32 {
    if input.is_null() || output.is_null() || input_len != 13 || output_len != 3 || mode > 1 {
        return ERR_INVALID;
    }
    let (Some(in_r), Some(out_r)) = (byte_range(input, 13), byte_range(output.cast_const(), 3))
    else {
        return ERR_INVALID;
    };
    if ranges_overlap(in_r, out_r) {
        return ERR_INVALID;
    }
    let a = unsafe { slice::from_raw_parts(input, 13) };
    let arr: &[f64; 13] = a.try_into().unwrap();
    match size_cursor(mode, arr) {
        Ok(p) => {
            unsafe { std::ptr::copy_nonoverlapping(p.as_ptr(), output, 3) };
            0
        }
        Err(e) => e,
    }
}

/// Ortho effective rule: Shift temporarily inverts persistent Ortho mode.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_ortho_effective_v1(
    ortho_on: u32,
    shift_held: u32,
) -> u32 {
    u32::from((ortho_on != 0) != (shift_held != 0))
}

/// Prompt/mode eligibility policy for pick constraints, typed size cursor, and ortho.
/// - `kind == 0`: `_constraint_prompt` eligibility (flags: 0=has_cmd, 1=has_pending_option,
///   2=variable_points, 3=step_is_point, 4=has_base, 5=has_token).
/// - `kind == 1`: `typed_size_cursor` eligibility (flags: 0=has_cmd, 1=has_cursor,
///   2=has_pending_option, 3=has_subcrv, 4=step_is_distance).
/// - `kind == 2`: `apply_ortho` eligibility (flags: 0=has_point, 1=has_cmd, 2=ortho_on,
///   3=shift_held, 4=permits_ortho, 5=has_base).
/// - `kind == 3`: toggle state (flag 0 = current_on -> returns `!current_on`).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_pickconstraint_prompt_policy_v1(
    kind: u32,
    flags: u32,
    step_index: usize,
    step_count: usize,
) -> u32 {
    let bit = |n: u32| (flags & (1u32 << n)) != 0;
    let ok = match kind {
        0 => {
            bit(0) && !bit(1) && (bit(2) || (step_index < step_count && bit(3))) && bit(4) && bit(5)
        }
        1 => bit(0) && bit(1) && !bit(2) && !bit(3) && step_index < step_count && bit(4),
        2 => bit(0) && bit(1) && (bit(2) != bit(3)) && bit(4) && bit(5),
        3 => !bit(0),
        _ => false,
    };
    u32::from(ok)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn u32s(s: &str) -> Vec<u32> {
        s.chars().map(u32::from).collect()
    }

    fn from_u32s(s: &[u32]) -> String {
        s.iter().filter_map(|&c| char::from_u32(c)).collect()
    }

    #[test]
    fn ties_and_axes() {
        let mut a = [0.0; 32];
        a[9] = 1.0;
        a[13] = 1.0;
        a[17] = 1.0;
        a[3] = 2.5;
        a[23] = 1.0;
        a[24] = 1.0;
        a[27] = 1.0;
        assert_eq!(solve(0, &a).unwrap().unwrap()[0], 2.0);
        a[3] = 3.5;
        assert_eq!(solve(0, &a).unwrap().unwrap()[0], 4.0);
        a[3] = 1.0;
        a[4] = 5.0;
        a[30] = 90.0;
        assert_eq!(solve(4, &a).unwrap().unwrap(), [0.0, 5.0, 0.0, 0.0]);
    }

    #[test]
    fn ortho_exact_45_and_configured_angles() {
        // World Top plane: origin=(0,0,0), X=(1,0,0), Y=(0,1,0), Z=(0,0,1)
        let mut a = [0.0; 32];
        a[9] = 1.0;
        a[13] = 1.0;
        a[17] = 1.0;
        a[30] = 90.0;
        // At exactly 45 deg with 90 deg ortho, round_ties_even snaps to X axis (0 or 180 deg).
        for (x, y) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
            a[3] = x;
            a[4] = y;
            a[5] = 0.0;
            assert_eq!(solve(4, &a).unwrap().unwrap(), [x, 0.0, 0.0, 0.0]);
        }
        // With 45 deg ortho, (1, 1, 0) stays on the 45 deg diagonal: (1, 1, 0).
        a[30] = 45.0;
        a[3] = 1.0;
        a[4] = 1.0;
        let out = solve(4, &a).unwrap().unwrap();
        assert!((out[0] - 1.0).abs() < 1e-12);
        assert!((out[1] - 1.0).abs() < 1e-12);
        assert!(out[2].abs() < 1e-12);
    }

    #[test]
    fn parse_typed_tokens_hand_derived() {
        let mm = u32s("Millimeters");
        let cm = u32s("Centimeters");

        let (r, e) = parse_constraint(&u32s("<45"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ANGLE);
        assert_eq!(r.value, 45.0);
        assert!(e.is_none());

        let (r, e) = parse_constraint(&u32s("  <  -22.5  "), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ANGLE);
        assert_eq!(r.value, -22.5);
        assert!(e.is_none());

        let (r, _) = parse_constraint(&u32s("<1rad"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ANGLE);
        assert!((r.value - (180.0 / std::f64::consts::PI)).abs() < 1e-12);

        let (r, _) = parse_constraint(&u32s("<100grad"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ANGLE);
        assert!((r.value - 90.0).abs() < 1e-12);

        let (r, _) = parse_constraint(&u32s("<30d15'30\""), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ANGLE);
        assert!((r.value - (30.0 + 15.0 / 60.0 + 30.0 / 3600.0)).abs() < 1e-12);

        let (r, e) = parse_constraint(&u32s("<"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ERROR);
        assert_eq!(from_u32s(e.as_ref().unwrap()), "no angle given");

        let (r, e) = parse_constraint(&u32s("<abc"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ERROR);
        assert_eq!(from_u32s(e.as_ref().unwrap()), "'abc' is not an angle");

        let (r, e) = parse_constraint(&u32s("<1e308rad"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_ERROR);
        assert_eq!(
            from_u32s(e.as_ref().unwrap()),
            "coordinate number outside finite range"
        );

        let (r, _) = parse_constraint(&u32s("10"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_DISTANCE);
        assert_eq!(r.value, 10.0);

        let (r, _) = parse_constraint(&u32s("-5"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_DISTANCE);
        assert_eq!(r.value, -5.0);

        let (r, _) = parse_constraint(&u32s("27cm"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_DISTANCE);
        assert!((r.value - 270.0).abs() < 1e-12);

        let (r, _) = parse_constraint(&u32s("27cm"), &cm, true);
        assert_eq!(r.kind, PARSE_KIND_DISTANCE);
        assert!((r.value - 27.0).abs() < 1e-12);

        let (r, _) = parse_constraint(&u32s("2in"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_DISTANCE);
        assert!((r.value - 50.8).abs() < 1e-12);

        let (r, _) = parse_constraint(&u32s("10*sin(30d)"), &mm, true);
        assert_eq!(r.kind, PARSE_KIND_DISTANCE);
        assert!((r.value - 5.0).abs() < 1e-12);

        for non_constraint in [
            "10<30", "0", "-0", "1,2", "@5,5", "max(1,2)", "Radius", "", "   ", "1e400", "nan",
            "inf",
        ] {
            let (r, e) = parse_constraint(&u32s(non_constraint), &mm, true);
            assert_eq!(
                r.kind, PARSE_KIND_NONE,
                "expected NONE for {non_constraint:?}"
            );
            assert!(e.is_none());
        }
    }

    #[test]
    fn describe_and_size_cursor_hand_derived() {
        assert_eq!(
            describe_constraint(false, 0.0, false, 0.0, false, 0, 0.0).unwrap(),
            ""
        );
        assert_eq!(
            describe_constraint(true, 20.0, true, 5.0, false, 0, 0.0).unwrap(),
            "angle 20, distance 5"
        );
        assert_eq!(
            describe_constraint(true, 30.0, true, 2.5, true, 2, 12.25).unwrap(),
            "angle 30, increment 2.5, circle locked (r=12.25)"
        );
        assert_eq!(
            describe_constraint(false, 0.0, false, 0.0, false, 1, 0.0).unwrap(),
            "direction locked"
        );

        // Axis mode: (1,2,3) + (0.6,0.8,0) * (-5) = (-2, -2, 3)
        let mut inp = [0.0; 13];
        inp[0] = 1.0;
        inp[1] = 2.0;
        inp[2] = 3.0;
        inp[3] = 0.6;
        inp[4] = 0.8;
        inp[12] = -5.0;
        let out = size_cursor(0, &inp).unwrap();
        assert!((out[0] + 2.0).abs() < 1e-12);
        assert!((out[1] + 2.0).abs() < 1e-12);
        assert!((out[2] - 3.0).abs() < 1e-12);

        // Radial mode: base=(0,0,0), cursor=(3,4,10), xaxis=(1,0,0), zaxis=(0,0,1), value=5 -> (3,4,0)
        let rad_in = [
            0.0, 0.0, 0.0, 3.0, 4.0, 10.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 5.0,
        ];
        let rad_out = size_cursor(1, &rad_in).unwrap();
        assert!((rad_out[0] - 3.0).abs() < 1e-12);
        assert!((rad_out[1] - 4.0).abs() < 1e-12);
        assert!(rad_out[2].abs() < 1e-12);

        // Degenerate radial (cursor along normal) falls back to xaxis
        let deg_in = [
            1.0, 2.0, 3.0, 1.0, 2.0, 9.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 4.0,
        ];
        let deg_out = size_cursor(1, &deg_in).unwrap();
        assert_eq!(deg_out, [5.0, 2.0, 3.0]);

        // Huge radial coordinates do not overflow during normalization
        let huge_in = [
            0.0, 0.0, 0.0, 1e155, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 5.0,
        ];
        let huge_out = size_cursor(1, &huge_in).unwrap();
        assert!(
            (huge_out[0] - 5.0).abs() < 1e-12
                && huge_out[1].abs() < 1e-12
                && huge_out[2].abs() < 1e-12
        );
    }

    #[test]
    fn ffi_soundness_maybe_uninit_short_and_overlap() {
        // Parse FFI: ERR_SHORT then OK into MaybeUninit buffers
        let inp = u32s("<abc");
        let mm = u32s("Millimeters");
        let mut reply = MaybeUninit::<PickParseReplyV1>::uninit();
        let mut err_len = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_parse_v1(
                inp.as_ptr(),
                inp.len(),
                mm.as_ptr(),
                mm.len(),
                1,
                151,
                reply.as_mut_ptr(),
                std::mem::size_of::<PickParseReplyV1>(),
                std::ptr::null_mut(),
                0,
                err_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        let needed = unsafe { err_len.assume_init() };
        assert_eq!(needed, "'abc' is not an angle".len());

        let mut buf: Vec<MaybeUninit<u32>> = vec![MaybeUninit::uninit(); needed];
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_parse_v1(
                inp.as_ptr(),
                inp.len(),
                mm.as_ptr(),
                mm.len(),
                1,
                151,
                reply.as_mut_ptr(),
                std::mem::size_of::<PickParseReplyV1>(),
                buf.as_mut_ptr().cast::<u32>(),
                buf.len(),
                err_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        let msg: Vec<u32> = buf
            .into_iter()
            .map(|u| unsafe { u.assume_init() })
            .collect();
        assert_eq!(from_u32s(&msg), "'abc' is not an angle");
        let rep = unsafe { reply.assume_init() };
        assert_eq!(rep.kind, PARSE_KIND_ERROR);

        // Overlap check on parse FFI: out_err aliasing inp must be refused
        let mut shared = u32s("<abc");
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_parse_v1(
                shared.as_ptr(),
                shared.len(),
                mm.as_ptr(),
                mm.len(),
                1,
                151,
                reply.as_mut_ptr(),
                std::mem::size_of::<PickParseReplyV1>(),
                shared.as_mut_ptr(),
                shared.len(),
                err_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_INVALID);

        // Describe FFI: ERR_SHORT then OK into MaybeUninit
        let mut desc_len = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_describe_v1(
                1,
                45.0,
                1,
                10.0,
                0,
                0,
                0.0,
                std::ptr::null_mut(),
                0,
                desc_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SHORT);
        let dneed = unsafe { desc_len.assume_init() };
        let mut dbuf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); dneed];
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_describe_v1(
                1,
                45.0,
                1,
                10.0,
                0,
                0,
                0.0,
                dbuf.as_mut_ptr().cast::<u8>(),
                dbuf.len(),
                desc_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        let bytes: Vec<u8> = dbuf
            .into_iter()
            .map(|u| unsafe { u.assume_init() })
            .collect();
        assert_eq!(
            std::str::from_utf8(&bytes).unwrap(),
            "angle 45, distance 10"
        );

        // Size cursor FFI: MaybeUninit OK + overlap refusal
        let rad_in = [
            0.0, 0.0, 0.0, 3.0, 4.0, 10.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 5.0,
        ];
        let mut out_arr = [MaybeUninit::<f64>::uninit(); 3];
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_size_cursor_v1(
                1,
                rad_in.as_ptr(),
                13,
                out_arr.as_mut_ptr().cast::<f64>(),
                3,
            )
        };
        assert_eq!(rc, 0);
        let vals = [
            unsafe { out_arr[0].assume_init() },
            unsafe { out_arr[1].assume_init() },
            unsafe { out_arr[2].assume_init() },
        ];
        assert!(
            (vals[0] - 3.0).abs() < 1e-12 && (vals[1] - 4.0).abs() < 1e-12 && vals[2].abs() < 1e-12
        );

        let mut overlap_arr = rad_in;
        let rc = unsafe {
            narwhal_pure_core_pickconstraint_size_cursor_v1(
                1,
                overlap_arr.as_ptr(),
                13,
                overlap_arr.as_mut_ptr(),
                3,
            )
        };
        assert_eq!(rc, ERR_INVALID);
    }

    #[test]
    fn ortho_effective_and_prompt_policy_cases() {
        assert_eq!(narwhal_pure_core_pickconstraint_ortho_effective_v1(0, 0), 0);
        assert_eq!(narwhal_pure_core_pickconstraint_ortho_effective_v1(1, 0), 1);
        assert_eq!(narwhal_pure_core_pickconstraint_ortho_effective_v1(0, 1), 1);
        assert_eq!(narwhal_pure_core_pickconstraint_ortho_effective_v1(1, 1), 0);

        // Prompt policy kind 0: has_cmd|step_is_point|has_base|has_token, step 0 < 2
        let ok_flags = (1 << 0) | (1 << 3) | (1 << 4) | (1 << 5);
        assert_eq!(
            narwhal_pure_core_pickconstraint_prompt_policy_v1(0, ok_flags, 0, 2),
            1
        );
        // Pending option disables it
        assert_eq!(
            narwhal_pure_core_pickconstraint_prompt_policy_v1(0, ok_flags | (1 << 1), 0, 2),
            0
        );
        // Out of bounds step_index disables it unless variable_points is set
        assert_eq!(
            narwhal_pure_core_pickconstraint_prompt_policy_v1(0, ok_flags, 2, 2),
            0
        );
        assert_eq!(
            narwhal_pure_core_pickconstraint_prompt_policy_v1(0, ok_flags | (1 << 2), 2, 2),
            1
        );
        // Toggle kind 3
        assert_eq!(
            narwhal_pure_core_pickconstraint_prompt_policy_v1(3, 0, 0, 0),
            1
        );
        assert_eq!(
            narwhal_pure_core_pickconstraint_prompt_policy_v1(3, 1, 0, 0),
            0
        );
    }

    #[test]
    fn errors_do_not_write() {
        let a = [0.0; 32];
        let mut out = [123.0; 4];
        assert_eq!(
            unsafe { narwhal_pure_core_pickconstraint_v1(99, a.as_ptr(), 32, out.as_mut_ptr(), 4) },
            -1
        );
        assert_eq!(out, [123.0; 4]);
    }
}
