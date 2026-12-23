"""Required Rust-backed Sweep1/Sweep2 station frames and scaling adapter.

Python owns only curve extraction (`nurbs_data`), ctypes marshalling, and host
error mapping. Stationing, framing and Sweep2 correspondence execute in
``native/pure_core/src/sweep_frames.rs``; style, route, pipe options and section
placement in ``sweep_plan.rs``. No Python fallback remains.
"""
from __future__ import annotations

import array
import ctypes as C
import math

from . import native_abi as A

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_FRAME_STRIDE = 12
_MAX_EXPLICIT_STATIONS = 4096
_STATUS_OK = 0
_STATUS_SHORT = 1
_ROADLIKE = 1
_XFORM_STRIDE = 16
_DP = C.POINTER(C.c_double)
_native_calls = 0


class NativeSweepFramesUnavailable(RuntimeError):
    """Required native sweep-frames library is missing, stale, or failed ABI checks."""


def _library_name() -> str:
    return A.library_file("narwhal_pure_core")


_NURBS = "usize *f64 usize *f64 usize u8 u8"
_binding = A.Binding(
    NativeSweepFramesUnavailable, A.pure_core(NativeSweepFramesUnavailable, _ENV_PATH),
    {
        "narwhal_pure_core_sweep1_frames_v1":
            f"i32: {_NURBS} u32 u8 *f64 usize f64 *f64 usize *f64 usize *usize",
        "narwhal_pure_core_sweep2_frames_v1":
            f"i32: {_NURBS} {_NURBS} *f64 *f64 usize f64 *f64 usize *f64 usize *f64 usize *usize",
        "narwhal_pure_core_sweep_style_v1": "i32: *u8 usize *u32",
        "narwhal_pure_core_sweep1_route_v1":
            f"i32: {_NURBS} u32 u8 *f64 u8 u8 f64 *u32 *f64",
        "narwhal_pure_core_sweep_pipe_plan_v1": "i32: f64 *u8 usize *u8 usize u8 u8 *u32",
        "narwhal_pure_core_sweep_pipe_circle_v1": "i32: f64 *f64 *f64 *f64",
        "narwhal_pure_core_sweep_transforms_v1": "i32: *f64 *f64 usize *f64 usize u8 *f64 usize",
    },
    abi=(("narwhal_pure_core_abi_version", _ABI_VERSION),),
    unavailable="required sweep_frames native library missing or stale: {exc}",
    missing="required sweep_frames native library missing or stale: {exc}",
    mismatch="sweep_frames native ABI mismatch: {symbol}",
)


def _export(name):
    return getattr(_binding(), f"narwhal_pure_core_{name}_v1")


def _doubles(values):
    arr = values if isinstance(values, array.array) and values.typecode == "d" else array.array("d", values)
    return arr, (C.c_double * len(arr)).from_buffer(arr)


def _unpack_frame(buf, offset=0):
    return (
        (buf[offset], buf[offset + 1], buf[offset + 2]),
        (buf[offset + 3], buf[offset + 4], buf[offset + 5]),
        (buf[offset + 6], buf[offset + 7], buf[offset + 8]),
        (buf[offset + 9], buf[offset + 10], buf[offset + 11]),
    )


def _raise_error(code, style=None, radius=None, cap=None):
    if code == -4:
        raise ValueError(
            f"sweep frame style '{style}' not implemented; only 'Freeform' "
            f"(rotation-minimising) and 'Roadlike' (fixed up-axis) are built"
        )
    messages = {
        -5: "sweep: the rail has no tangent at a station",
        -6: "sweep (Roadlike): the up axis is degenerate",
        -7: "sweep (Roadlike): the rail tangent is parallel to the up axis, so "
            "the frame is under-defined -- choose a different up axis",
        -8: "sweep2: the section's endpoints coincide, so it cannot span two rails "
            "(its start follows rail A and its end follows rail B)",
        -9: "sweep2: the two rails meet at a station, so the section has zero width there",
        -10: f"pipe radius must be positive (got {radius})",
        -11: "pipe: the rail has no tangent at its start",
        -12: "pipe Cap=Round (hemispherical) not implemented; only 'None' and 'Flat' are built",
        -13: f"pipe cap '{cap}' unknown; use 'None', 'Flat' or 'Round'",
    }
    if code in messages:
        raise ValueError(messages[code])
    raise NativeSweepFramesUnavailable(f"sweep_frames native protocol failure ({code})")


def _curve_spec(rail):
    try:
        from . import nurbs_data
    except ImportError:
        import nurbs_data
    is_linear = False
    try:
        is_linear = bool(rail.IsLinear(1e-9))
    except AttributeError:
        pass
    nurbs = rail if type(rail).__name__ == "NurbsCurve" else rail.ToNurbsCurve()
    order, rational, knots, cvs = nurbs_data.arrays(nurbs)
    return order, rational, knots, cvs, is_linear


def _default_tol():
    try:
        from . import units
    except ImportError:
        return 1e-6
    return float(units.document_tolerance())


def _validated_req(stations):
    if stations is None:
        return 0
    req = max(2, int(stations))
    if req > _MAX_EXPLICIT_STATIONS:
        raise ValueError(f"sweep station count {req} exceeds limit ({_MAX_EXPLICIT_STATIONS})")
    return req


def _validated_cvs(cvs):
    arr, ptr = _doubles(cvs)
    if len(arr) == 0 or len(arr) % 4 != 0:
        raise ValueError(f"invalid packed CV length {len(arr)}: must be a positive multiple of 4")
    return arr, ptr


def _nan(n):
    return array.array("d", [math.nan]) * n


def _buf(arr):
    return (C.c_double * len(arr)).from_buffer(arr)


def _sized(call, per_station, req, fixed=()):
    """Run ``call`` with NaN-filled station buffers, re-sizing once on STATUS_SHORT."""
    n_out = C.c_size_t(0)
    cap = req if req else 96
    for _ in range(2):
        outs = [_nan(cap * k) for k in per_station]
        rc = call(*(x for o in (*fixed, *outs) for x in (_buf(o), len(o))), C.byref(n_out))
        if rc != _STATUS_SHORT:
            break
        cap = n_out.value
    return rc, n_out.value, outs


def _rail(spec):
    order, rational, knots, cvs, is_linear = spec
    k_arr, k_ptr = _doubles(knots)
    c_arr, c_ptr = _validated_cvs(cvs)
    return (order, k_ptr, len(k_arr), c_ptr, len(c_arr) // 4, int(bool(rational)), int(bool(is_linear))), (k_arr, c_arr)


def _text(value):
    data = str(value).encode("utf-8", "replace")
    return (C.c_uint8 * len(data)).from_buffer_copy(data), len(data)


def _plan(name, *args, **named):
    rc = _export(name)(*args)
    if rc != _STATUS_OK:
        _raise_error(rc, **named)


def style_code(style):
    """Return Rust's code for a frame style, or refuse the style by name."""
    out = C.c_uint32()
    _plan("sweep_style", *_text(style), C.byref(out), style=style)
    return out.value


def _up_axis(code, up):
    """``(has_up, pointer)``: only a Roadlike frame reads an up axis."""
    if code != _ROADLIKE or up is None:
        return 0, _DP()
    return 1, (C.c_double * 3)(*(float(up[i]) for i in range(3)))


def sweep1_route_raw(spec, style, up, planar, sampled, tolerance=1e-9):
    """Return ``(exact, binormal)``: whether the kernel sweeps the section itself, and
    about which constant binormal (``None`` for a rotation-minimising sweep)."""
    code = style_code(style)
    native_rail, _keep = _rail(spec)
    route, binormal = C.c_uint32(), (C.c_double * 3)()
    _plan("sweep1_route", *native_rail, code, *_up_axis(code, up), sampled, planar, tolerance,
          C.byref(route), binormal)
    return route.value != 0, list(binormal) if route.value == 2 else None


def sweep1_route(rail, style, up, planar, sampled):
    """`sweep1_route_raw` for a host rail curve at the document tolerance."""
    return sweep1_route_raw(_curve_spec(rail), style, up, planar, sampled, _default_tol())


def pipe_plan(radius, cap, style, has_up, has_stations):
    """Return ``(exact, flat_caps)`` for a pipe, or refuse its options by name."""
    out = C.c_uint32()
    _plan("sweep_pipe_plan", radius, *_text(style), *_text(cap), has_up, has_stations,
          C.byref(out), style=style, radius=radius, cap=cap)
    return bool(out.value & 1), bool(out.value & 2)


def pipe_circle_transform(radius, point, tangent):
    """Return the matrix that carries a circle about the origin to the rail's start."""
    out = (C.c_double * _XFORM_STRIDE)()
    _plan("sweep_pipe_circle", radius, (C.c_double * 3)(*point), (C.c_double * 3)(*tangent), out,
          radius=radius)
    return tuple(out)


def section_transforms(base, frames, widths=(), maintain_height=False):
    """Return the row-major matrix that carries the section from ``base`` to each frame,
    widened by ``widths`` (Sweep2) in every direction or along the span only."""
    _b, base_ptr = _doubles(v for axis in base for v in axis)
    _f, frames_ptr = _doubles(v for frame in frames for axis in frame for v in axis)
    _w, widths_ptr = _doubles(widths)
    out = (C.c_double * (len(frames) * _XFORM_STRIDE))()
    _plan("sweep_transforms", base_ptr, frames_ptr, len(frames), widths_ptr, len(widths), maintain_height,
          out, len(out))
    return [tuple(out[i:i + _XFORM_STRIDE]) for i in range(0, len(out), _XFORM_STRIDE)]


def sweep1_frames_raw(order, rational, knots, cvs, is_linear=False, style="Freeform",
                      up=None, stations=None, tolerance=1e-9):
    """Return ``(params, frames)`` from raw NURBS arrays via Rust."""
    global _native_calls
    code = style_code(style)
    req = _validated_req(stations)
    s1_fn = _export("sweep1_frames")
    rail, _keep = _rail((order, rational, knots, cvs, is_linear))
    has_up, u_ptr = _up_axis(code, up)
    rc, n, (f_arr, p_arr) = _sized(
        lambda *out: s1_fn(*rail, code, has_up, u_ptr, req, float(tolerance), *out),
        (_FRAME_STRIDE, 1), req)
    if rc != _STATUS_OK:
        _raise_error(rc, style=style)
    _native_calls += 1
    return list(p_arr[:n]), [_unpack_frame(f_arr, i * _FRAME_STRIDE) for i in range(n)]


def sweep1_frames(rail, style="Freeform", up=None, stations=None, tolerance=None):
    """Return ``(params, frames)`` for a host rail curve via Rust."""
    order, rational, knots, cvs, is_linear = _curve_spec(rail)
    tol = _default_tol() if tolerance is None else float(tolerance)
    return sweep1_frames_raw(order, rational, knots, cvs, is_linear, style, up, stations, tol)


def sweep2_frames_raw(spec_a, spec_b, section_start, section_end, stations=None, tolerance=1e-9):
    """Return ``(base_frame, frames, scales)`` from raw NURBS specs via Rust."""
    global _native_calls
    req = _validated_req(stations)
    s2_fn = _export("sweep2_frames")
    rail_a, _keep_a = _rail(spec_a)
    rail_b, _keep_b = _rail(spec_b)
    s0_arr, s0_ptr = _doubles(tuple(float(section_start[i]) for i in range(3)))
    s1_arr, s1_ptr = _doubles(tuple(float(section_end[i]) for i in range(3)))
    bf_arr = _nan(_FRAME_STRIDE)
    rc, n, (f_arr, sc_arr) = _sized(
        lambda *out: s2_fn(*rail_a, *rail_b, s0_ptr, s1_ptr, req, float(tolerance), *out),
        (_FRAME_STRIDE, 1), req, fixed=(bf_arr,))
    del s0_arr, s1_arr
    if rc != _STATUS_OK:
        _raise_error(rc)
    _native_calls += 1
    frames = [_unpack_frame(f_arr, i * _FRAME_STRIDE) for i in range(n)]
    return _unpack_frame(bf_arr, 0), frames, list(sc_arr[:n])


def sweep2_frames(rail_a, rail_b, section_start, section_end, stations=None, tolerance=None):
    """Return ``(base_frame, frames, scales)`` for two host rail curves via Rust."""
    tol = _default_tol() if tolerance is None else float(tolerance)
    return sweep2_frames_raw(_curve_spec(rail_a), _curve_spec(rail_b),
                             section_start, section_end, stations, tol)


def _reset_for_tests():
    global _native_calls
    _binding.reset()
    _native_calls = 0
