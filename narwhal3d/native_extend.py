"""Required Rust ctypes adapter for `Extend` curve-end geometry and output planning.

Python owns SDK curve reads (`rhino3dm` polyline/arc inspection, end-segment
lookup, endpoint/tangent evaluation) and exact SDK curve construction /
`PolyCurve` joining; Rust (`native/pure_core/src/extend.rs` and
`native/pure_core/src/curve_extend.rs`) owns end/style/join normalization,
`Natural` dispatch, line/polyline extension math, same-radius arc widening and
continuation with full-turn guard, Merge/Yes/No output planning, and arc
orientation verification. No Python fallback exists when the native library is
missing, stale, or fails ABI checks.
"""
from __future__ import annotations

import array
import ctypes
import math
from typing import NamedTuple

from . import native_abi as A

_ABI_VERSION = 1
_EXTEND_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"

# curve_extend.rs output-planner exports (Join=Merge/Yes/No)
ERR_OK = 0
ERR_INVALID = -1
ERR_DEGENERATE = -4
ERR_FULL_TURN = -5
ERR_BEHIND_END = -6

END_CODES = {"Start": 0, "End": 1}
JOIN_CODES = {"Merge": 0, "Yes": 1, "No": 2}

BUILD_MERGED = 0
BUILD_POLYCURVE = 1
BUILD_EXTENSION_ONLY = 2


class ExtendOutputPlan(NamedTuple):
    build_mode: int
    replace_original: bool
    prepend_extension: bool


# extend.rs full curve-end geometry planner exports
END_START = 0
END_END = 1

STYLE_NATURAL = 0
STYLE_LINE = 1
STYLE_ARC = 2
STYLE_SMOOTH = 3

JOIN_MODE_MERGE = 0
JOIN_MODE_YES = 1
JOIN_MODE_NO = 2

SEG_OTHER = 0
SEG_POLYLINE = 1
SEG_ARC = 2

ACTION_MERGE_LINE = 1
ACTION_MERGE_POLYLINE = 2
ACTION_JOIN_LINE = 3
ACTION_MERGE_ARC = 4
ACTION_JOIN_ARC = 5
ACTION_EXT_LINE = 6
ACTION_EXT_ARC = 7

JOIN_NONE = 0
JOIN_CURVE_THEN_EXT = 1
JOIN_EXT_THEN_CURVE = 2

_OK = 0
_ERR_SHORT = 1
_ERR_ABI = -1
_ERR_UNKNOWN_END = -2
_ERR_UNKNOWN_STYLE = -3
_ERR_NON_POSITIVE_LENGTH = -4
_ERR_CLOSED_CURVE = -5
_ERR_SMOOTH_UNIMPLEMENTED = -6
_ERR_ARC_NON_ARC_END = -7
_ERR_ZERO_LENGTH_END_SEG = -8
_ERR_ZERO_TANGENT = -9
_ERR_NON_POSITIVE_RADIUS = -10
_ERR_ARC_FULL_TURN = -11
_ERR_ORIENT_MISMATCH = -12
_ERR_INVALID_TOLERANCE = -13
_ERR_UNKNOWN_JOIN = -14

_END_NAMES = {END_START: "Start", END_END: "End"}
_STYLE_NAMES = {
    STYLE_NATURAL: "Natural",
    STYLE_LINE: "Line",
    STYLE_ARC: "Arc",
    STYLE_SMOOTH: "Smooth",
}
_JOIN_NAMES = {
    JOIN_MODE_MERGE: "Merge",
    JOIN_MODE_YES: "Yes",
    JOIN_MODE_NO: "No",
}

_SMOOTH_MESSAGE = (
    "Extend Type=Smooth is not implemented yet. It is curvature-continuous "
    "(commands/extend.htm: \"Makes a smooth curve extension curvature continuous "
    "with the original curve\"), which needs an extension whose first AND second "
    "derivatives match the curve's at the join -- a fit, not a formula. Use "
    "Type=Line or Type=Arc, or extend a line/polyline/arc where Natural resolves "
    "to one of those"
)

_ARC_NON_ARC_MESSAGE = (
    "Extend Type=Arc needs the end being extended to BE an arc. "
    "commands/extend.htm says an arc extension is \"tangent to the original "
    "curve\", which fixes its direction but not its radius; the reference CAD application resolves "
    "that with the Center and ToPoint sub-options, neither of which is a "
    "length. Choosing a radius here (from the end curvature, say) would be "
    "Type=Smooth wearing Type=Arc's name, so it is refused instead"
)

_DP = ctypes.POINTER(ctypes.c_double)
_U8P = ctypes.POINTER(ctypes.c_ubyte)
_native_calls = 0


class NativeExtendError(RuntimeError):
    """Required native Extend library is missing, stale, or failed ABI checks."""


_load = A.pure_core(NativeExtendError, _ENV_PATH)
_CURVE_REFUSAL = "Required Rust curve-extend library unavailable; not replayed: {exc}"
_curve = A.Binding(
    NativeExtendError, _load,
    {
        "narwhal_pure_core_extend_plan_v1": "i32: u8 u8 *u8 *u8 *u8",
        "narwhal_pure_core_extend_line_segment_v1": "i32: *f64 *f64 f64 u8 *f64 *f64",
        "narwhal_pure_core_extend_arc_angles_v1": "i32: f64 f64 f64 f64 u8 u8 *f64 *f64",
        "narwhal_pure_core_extend_project_line_v1": "i32: *f64 *f64 *f64 *f64",
        "narwhal_pure_core_extend_project_arc_v1": "i32: *f64 *f64 *f64 *f64 f64 f64 *f64 *f64",
    },
    abi=(("narwhal_pure_core_abi_version", 1), ("narwhal_pure_core_curve_extend_abi", 1)),
    unavailable=_CURVE_REFUSAL, missing=_CURVE_REFUSAL,
    mismatch="Required Rust curve-extend ABI is stale; not replayed",
)
_binding = _curve  # `_binding.cache_clear()` forgets the bound handle (tests)


def _fns():
    _curve()
    return _curve.fns


def _vec3(values):
    return (ctypes.c_double * 3)(float(values[0]), float(values[1]), float(values[2]))


def plan_output(end: str, join: str) -> ExtendOutputPlan:
    """Return Rust's Extend output-assembly plan for `(end, join)`."""
    if end not in END_CODES:
        raise ValueError(f"unknown end {end!r}; valid: Start, End")
    if join not in JOIN_CODES:
        raise ValueError(f"unknown Extend Join {join!r}; valid: Merge, Yes, No")
    out_build = ctypes.c_uint8(0xFF)
    out_replace = ctypes.c_uint8(0xFF)
    out_prepend = ctypes.c_uint8(0xFF)
    rc = _fns()[0](END_CODES[end], JOIN_CODES[join], ctypes.byref(out_build),
                   ctypes.byref(out_replace), ctypes.byref(out_prepend))
    if rc != ERR_OK:
        raise ValueError(f"invalid Extend output plan input ({rc})")
    if out_build.value not in (BUILD_MERGED, BUILD_POLYCURVE, BUILD_EXTENSION_ONLY):
        raise RuntimeError(f"Rust curve-extend returned invalid build_mode {out_build.value}")
    if out_replace.value not in (0, 1) or out_prepend.value not in (0, 1):
        raise RuntimeError("Rust curve-extend returned invalid boolean flag")
    return ExtendOutputPlan(int(out_build.value), bool(out_replace.value), bool(out_prepend.value))


def line_extension_segment(end_point, outward_tangent, length: float, end: str):
    """Return oriented `(start, end)` 3D endpoints for a tangent line extension."""
    if end not in END_CODES:
        raise ValueError(f"unknown end {end!r}; valid: Start, End")
    p = _vec3(end_point)
    t = _vec3(outward_tangent)
    out_s = (ctypes.c_double * 3)()
    out_e = (ctypes.c_double * 3)()
    rc = _fns()[1](p, t, float(length), END_CODES[end], out_s, out_e)
    if rc == ERR_DEGENERATE:
        raise ValueError(f"the curve has no tangent at its {end.lower()}")
    if rc != ERR_OK:
        raise ValueError(f"invalid line extension input ({rc})")
    return (
        (float(out_s[0]), float(out_s[1]), float(out_s[2])),
        (float(out_e[0]), float(out_e[1]), float(out_e[2])),
    )


def arc_extension_angles(
    radius: float, a0: float, a1: float, length: float, end: str, join: str
):
    """Return `(lo, hi)` angle domain for an arc extension, or raise ValueError."""
    if end not in END_CODES:
        raise ValueError(f"unknown end {end!r}; valid: Start, End")
    if join not in JOIN_CODES:
        raise ValueError(f"unknown Extend Join {join!r}; valid: Merge, Yes, No")
    out_lo = ctypes.c_double(0.0)
    out_hi = ctypes.c_double(0.0)
    rc = _fns()[2](float(radius), float(a0), float(a1), float(length), END_CODES[end],
                   JOIN_CODES[join], ctypes.byref(out_lo), ctypes.byref(out_hi))
    if rc == ERR_FULL_TURN:
        raise ValueError("arc extension reaches or exceeds a full turn (360 degrees)")
    if rc == ERR_DEGENERATE:
        raise ValueError(f"the arc has a non-positive radius ({radius!r})")
    if rc != ERR_OK:
        raise ValueError(f"invalid arc extension input ({rc})")
    return (float(out_lo.value), float(out_hi.value))


def project_line_length(end_point, outward_tangent, picked_point) -> float:
    """Project `picked_point` onto `outward_tangent` from `end_point` via Rust."""
    out_len = ctypes.c_double(0.0)
    rc = _fns()[3](
        _vec3(end_point),
        _vec3(outward_tangent),
        _vec3(picked_point),
        ctypes.byref(out_len),
    )
    if rc == ERR_BEHIND_END:
        raise ValueError(
            "Extend: dynamic extend refused -- picked point is behind or at the curve end "
            "(OURS: negative or zero extension does not shorten the curve)"
        )
    if rc == ERR_DEGENERATE:
        raise ValueError("Extend: the curve end has no tangent direction to project onto")
    if rc != ERR_OK:
        raise ValueError(f"Extend: invalid dynamic line projection input ({rc})")
    return float(out_len.value)


def project_arc_length(
    center,
    normal,
    end_point,
    outward_tangent,
    radius: float,
    existing_span: float,
    picked_point,
) -> float:
    """Project `picked_point` onto an arc continuation circle via Rust."""
    out_len = ctypes.c_double(0.0)
    rc = _fns()[4](
        _vec3(center),
        _vec3(normal),
        _vec3(end_point),
        _vec3(outward_tangent),
        float(radius),
        float(existing_span),
        _vec3(picked_point),
        ctypes.byref(out_len),
    )
    if rc == ERR_BEHIND_END:
        raise ValueError(
            "Extend: dynamic extend refused -- picked point is behind the curve end or "
            "overlaps the existing arc (OURS: negative or zero extension does not shorten the curve)"
        )
    if rc == ERR_DEGENERATE:
        raise ValueError(
            "Extend: dynamic extend refused -- picked point lies on the arc center axis "
            "or arc geometry is degenerate"
        )
    if rc != ERR_OK:
        raise ValueError(f"Extend: invalid dynamic arc projection input ({rc})")
    return float(out_len.value)


_extend = A.Binding(
    NativeExtendError, _load,
    {
        "narwhal_pure_core_extend_parse_end_v1": "i32: *u8 usize *u32",
        "narwhal_pure_core_extend_parse_style_v1": "i32: *u8 usize *u32",
        "narwhal_pure_core_extend_parse_join_v1": "i32: *u8 usize *u32",
        "narwhal_pure_core_extend_natural_style_v1": "i32: u32 *u32",
        # end style join length is_closed end_seg_kind | has_whole_polyline verts count |
        # has_end_tangent point tangent | has_whole_arc has_end_arc radius a0 a1 |
        # out_action out_join_order out_points cap needed out_arc_domain out_keep_end
        "narwhal_pure_core_extend_curve_plan_v1": "i32: u32 u32 u32 f64 u8 u32 u8 *f64 usize "
        "u8 *f64 *f64 u8 u8 f64 f64 f64 *u32 *u32 *f64 usize *usize *f64 *u32",
        "narwhal_pure_core_extend_check_orient_v1": "i32: *f64 *f64 *f64 f64 *u8",
    },
    abi=(("narwhal_pure_core_abi_version", _ABI_VERSION),
         ("narwhal_pure_core_extend_abi_version", _EXTEND_ABI_VERSION)),
    unavailable="required Extend native library missing or stale: {exc}",
    missing="required Extend native library missing or stale: {exc}",
    mismatch="Extend native ABI version mismatch: {symbol}",
)


def _bindings():
    _extend()
    return _extend.fns


def available():
    """True when the required Rust Extend ABI is loadable and matches version."""
    try:
        _bindings()
        return True
    except NativeExtendError:
        return False


def _bytes_ptr(raw):
    if not raw:
        return None, ctypes.cast(0, _U8P)
    buf = (ctypes.c_ubyte * len(raw)).from_buffer_copy(raw)
    return buf, buf


def _parse(slot, what, value, refusal_code, refusal, names):
    global _native_calls
    raw = str(value).encode("utf-8")
    _keep, ptr = _bytes_ptr(raw)
    out = ctypes.c_uint32(0)
    code = _bindings()[slot](ptr, len(raw), ctypes.byref(out))
    if code == refusal_code:
        raise ValueError(refusal.format(value))
    if code != _OK:
        raise NativeExtendError(f"Extend {what} native protocol failure ({code})")
    _native_calls += 1
    return int(out.value), names[int(out.value)]


def parse_end(end):
    """Normalize `end` via Rust and return `(end_code, canonical_name)`."""
    return _parse(0, "parse_end", end, _ERR_UNKNOWN_END,
                  "unknown end {!r}; valid: Start, End", _END_NAMES)


def parse_style(style):
    """Normalize `style` via Rust and return `(style_code, canonical_name)`."""
    return _parse(1, "parse_style", style, _ERR_UNKNOWN_STYLE,
                  "unknown Extend type {!r}; valid: Natural, Line, Arc, Smooth", _STYLE_NAMES)


def parse_join(join):
    """Normalize `join` via Rust and return `(join_code, canonical_name)`."""
    return _parse(2, "parse_join", join, _ERR_UNKNOWN_JOIN,
                  "unknown Extend Join {!r}; valid: Merge, Yes, No", _JOIN_NAMES)


def natural_style(end_seg_kind):
    """Resolve `Natural` style for `end_seg_kind` via Rust."""
    global _native_calls
    natural_fn = _bindings()[3]
    out = ctypes.c_uint32(0)
    code = natural_fn(int(end_seg_kind), ctypes.byref(out))
    if code != _OK:
        raise NativeExtendError(f"Extend natural_style native protocol failure ({code})")
    _native_calls += 1
    return _STYLE_NAMES[int(out.value)]


def _raise_plan_error(code, *, end_name, style_raw, join_raw, length, arc_info):
    if code == _ERR_UNKNOWN_END:
        raise ValueError(f"unknown end {end_name!r}; valid: Start, End")
    if code == _ERR_UNKNOWN_STYLE:
        raise ValueError(f"unknown Extend type {style_raw!r}; valid: Natural, Line, Arc, Smooth")
    if code == _ERR_UNKNOWN_JOIN:
        raise ValueError(f"unknown Extend Join {join_raw!r}; valid: Merge, Yes, No")
    if code == _ERR_NON_POSITIVE_LENGTH:
        raise ValueError(
            f"Extend needs a positive length; got {length!r}. the reference CAD application asks you to "
            "\"type a length\" or pick the end of the extension, and neither can "
            "be zero or negative"
        )
    if code == _ERR_CLOSED_CURVE:
        raise ValueError(
            "a closed curve has no end to extend. the reference CAD application's Extend asks you to "
            "\"Select a curve ... near the end\"; a closed curve has none. Split "
            "it first if you meant to open it -- this will not open it for you"
        )
    if code == _ERR_SMOOTH_UNIMPLEMENTED:
        raise ValueError(_SMOOTH_MESSAGE)
    if code == _ERR_ARC_NON_ARC_END:
        raise ValueError(_ARC_NON_ARC_MESSAGE)
    if code == _ERR_ZERO_LENGTH_END_SEG:
        raise ValueError(
            "the polyline's end segment has zero length, so it has no direction "
            "to extend along"
        )
    if code == _ERR_ZERO_TANGENT:
        raise ValueError(f"the curve has no tangent at its {end_name.lower()}")
    if code == _ERR_NON_POSITIVE_RADIUS:
        radius = arc_info[0] if arc_info is not None else 0.0
        raise ValueError(f"the arc has a non-positive radius ({radius!r})")
    if code == _ERR_ARC_FULL_TURN:
        if arc_info is not None:
            radius, a0, a1 = arc_info
            span = abs(a1 - a0)
            delta = length / radius if radius > 0.0 else float("inf")
            total = span + delta
            raise ValueError(
                f"extending this arc by {length!r} adds {math.degrees(delta):.3f} "
                f"degrees to a {math.degrees(span):.3f}-degree arc of radius "
                f"{radius!r}, giving {math.degrees(total):.3f} degrees -- a full turn "
                f"or more. That is a circle or a self-overlapping arc, not an "
                f"extension; the reference CAD application's help does not say what it does here, so this is "
                f"refused rather than silently clamped"
            )
        raise ValueError("arc extension would reach or exceed a full turn")
    raise NativeExtendError(f"Extend plan native protocol failure ({code})")


def plan(
    *,
    end_code,
    end_name,
    style_code,
    style_raw,
    length,
    is_closed,
    end_seg_kind,
    join_code=JOIN_MODE_MERGE,
    join_raw="Merge",
    whole_polyline=None,
    end_point=None,
    end_tangent=None,
    whole_arc=None,
    end_arc=None,
):
    """Compute the exact Extend plan in Rust.

    Returns a dict with keys: ``action``, ``join_order``, ``points``,
    ``arc_domain``, and ``keep_end``.
    """
    global _native_calls
    plan_fn = _bindings()[4]

    if whole_polyline is not None and len(whole_polyline) >= 2:
        has_poly = 1
        poly_count = len(whole_polyline)
        flat_in = array.array("d", (float(c) for p in whole_polyline for c in p))
        poly_ptr = (ctypes.c_double * len(flat_in)).from_buffer(flat_in)
    else:
        has_poly = 0
        poly_count = 0
        flat_in = None
        poly_ptr = ctypes.cast(0, _DP)

    if end_point is not None and end_tangent is not None:
        has_tan = 1
        pt_arr, tan_arr = _vec3(end_point), _vec3(end_tangent)
    else:
        has_tan = 0
        pt_arr = ctypes.cast(0, _DP)
        tan_arr = ctypes.cast(0, _DP)

    arc_info = whole_arc if whole_arc is not None else end_arc
    has_whole_arc = 1 if whole_arc is not None else 0
    has_end_arc = 1 if end_arc is not None else 0
    if arc_info is not None:
        arc_r, arc_a0, arc_a1 = float(arc_info[0]), float(arc_info[1]), float(arc_info[2])
    else:
        arc_r = arc_a0 = arc_a1 = 0.0

    cap = max(6, poly_count * 3)
    out_buf = array.array("d", [0.0] * cap)
    out_ptr = (ctypes.c_double * cap).from_buffer(out_buf)
    out_action = ctypes.c_uint32(0)
    out_join = ctypes.c_uint32(0)
    out_needed = ctypes.c_size_t(0)
    out_arc_dom = (ctypes.c_double * 2)(0.0, 0.0)
    out_keep_end = ctypes.c_uint32(0)

    def _call(buf_ptr, buf_cap):
        return plan_fn(
            int(end_code), int(style_code), int(join_code), float(length), 1 if is_closed else 0,
            int(end_seg_kind), has_poly, poly_ptr, poly_count, has_tan, pt_arr, tan_arr,
            has_whole_arc, has_end_arc, arc_r, arc_a0, arc_a1, ctypes.byref(out_action),
            ctypes.byref(out_join), buf_ptr, buf_cap, ctypes.byref(out_needed), out_arc_dom,
            ctypes.byref(out_keep_end),
        )

    code = _call(out_ptr, cap)
    if code == _ERR_SHORT:
        cap = int(out_needed.value)
        out_buf = array.array("d", [0.0] * cap)
        out_ptr = (ctypes.c_double * cap).from_buffer(out_buf)
        code = _call(out_ptr, cap)

    if code != _OK:
        _raise_plan_error(code, end_name=end_name, style_raw=style_raw, join_raw=join_raw,
                          length=length, arc_info=arc_info)

    needed = int(out_needed.value)
    points = [
        (float(out_buf[3 * i]), float(out_buf[3 * i + 1]), float(out_buf[3 * i + 2]))
        for i in range(needed // 3)
    ]
    _native_calls += 1
    return {
        "action": int(out_action.value),
        "join_order": int(out_join.value),
        "points": points,
        "arc_domain": (float(out_arc_dom[0]), float(out_arc_dom[1])),
        "keep_end": int(out_keep_end.value),
    }


def check_orient(keep_pt, orig_pt, rev_pt, tol, what, keep_label):
    """Verify arc orientation via Rust; returns True if curve must be reversed."""
    global _native_calls
    orient_fn = _bindings()[5]
    out_rev = ctypes.c_ubyte(0)
    code = orient_fn(_vec3(keep_pt), _vec3(orig_pt), _vec3(rev_pt), float(tol), ctypes.byref(out_rev))
    if code == _ERR_ORIENT_MISMATCH:
        d = math.dist(rev_pt, keep_pt)
        raise ValueError(
            f"internal: could not orient the {what} -- its {keep_label} is {rev_pt}, which "
            f"is {d:.6g} from the {keep_label} that must be preserved "
            f"{keep_pt}. Refusing rather than returning a curve that runs the wrong way"
        )
    if code == _ERR_INVALID_TOLERANCE:
        raise ValueError(f"invalid tolerance: {tol!r}")
    if code != _OK:
        raise NativeExtendError(f"Extend check_orient native protocol failure ({code})")
    _native_calls += 1
    return out_rev.value == 1


def _reset_for_tests():
    global _native_calls
    _curve.reset()
    _extend.reset()
    _native_calls = 0
