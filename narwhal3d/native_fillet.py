"""Required native two-curve Fillet/Chamfer corner solver adapter (`curve_fillet.rs`).

All corner computation runs in Rust (`native/pure_core/src/curve_fillet.rs`). Missing or
stale native library raises `NativeFilletError(RuntimeError)` with no Python fallback.
"""
from __future__ import annotations

import array
import ctypes as C
import os
from pathlib import Path
import sys
import threading
from typing import NamedTuple

_ENV = "NARWHAL_PURE_CORE"
_ABI_VERSION = 1
_D = C.POINTER(C.c_double)
_SZ = C.POINTER(C.c_size_t)
_U32 = C.POINTER(C.c_uint32)

OK = 0
ERR_NULL, ERR_INPUT, ERR_NONPOSITIVE_RADIUS, ERR_PARALLEL = -1, -2, -3, -4
ERR_RADIUS_TOO_LARGE, ERR_NEGATIVE_DIST, ERR_DIST_TOO_LARGE, ERR_CONCENTRIC = -5, -6, -7, -8
ERR_NO_FIT, ERR_COINCIDENT_TANGENTS, ERR_NO_CONVERGENCE, ERR_NO_HITS = -9, -10, -11, -12
ERR_SAME_SEGMENT, ERR_NOT_ADJACENT, ERR_WRONG_CORNER, ERR_SHORT = -13, -14, -15, -16
PRIM_LINE, PRIM_CIRCLE, PRIM_ARC = 0, 1, 2
EXT_NONE, EXT_START, EXT_END, EXT_TRIM_FROM_START, EXT_TRIM_FROM_END = 0, 1, 2, 3, 4
EXTEND_ARCS_ARC, EXTEND_ARCS_LINE = 0, 1
EXT_MODE_NONE, EXT_MODE_ARC_START_LINE, EXT_MODE_ARC_END_LINE = 0, 1, 2
EXT_MODE_ARC_START_ARC, EXT_MODE_ARC_END_ARC = 3, 4


class NativeFilletError(RuntimeError):
    """Required pure_core curve_fillet library missing, stale, or protocol failure."""


LineFilletResult = NamedTuple("LineFilletResult", [
    ("centre", tuple[float, float, float]), ("t1", tuple[float, float, float]),
    ("mid", tuple[float, float, float]), ("t2", tuple[float, float, float]),
    ("far_a", tuple[float, float, float]), ("far_b", tuple[float, float, float]),
    ("tan_len", float), ("arm_a", float), ("arm_b", float),
])
LineChamferResult = NamedTuple("LineChamferResult", [
    ("t1", tuple[float, float, float]), ("t2", tuple[float, float, float]),
    ("far_a", tuple[float, float, float]), ("far_b", tuple[float, float, float]),
    ("arm_a", float), ("arm_b", float),
])
PrimitiveFilletResult = NamedTuple("PrimitiveFilletResult", [
    ("centre", tuple[float, float, float]), ("ta3", tuple[float, float, float]),
    ("mid", tuple[float, float, float]), ("tb3", tuple[float, float, float]),
    ("normal", tuple[float, float, float]), ("sweep", float),
])
PrimitiveFilletExtResult = NamedTuple("PrimitiveFilletExtResult", [
    ("centre", tuple[float, float, float]), ("ta3", tuple[float, float, float]),
    ("mid", tuple[float, float, float]), ("tb3", tuple[float, float, float]),
    ("normal", tuple[float, float, float]), ("sweep", float),
    ("ext_mode_a", int), ("ext_anchor_a", tuple[float, float, float]),
    ("ext_mode_b", int), ("ext_anchor_b", tuple[float, float, float]),
])
PrimitiveChamferExtResult = NamedTuple("PrimitiveChamferExtResult", [
    ("pa3", tuple[float, float, float]), ("pb3", tuple[float, float, float]),
    ("arm_a", float), ("arm_b", float),
    ("ext_mode_a", int), ("ext_anchor_a", tuple[float, float, float]),
    ("ext_mode_b", int), ("ext_anchor_b", tuple[float, float, float]),
])
PrimitiveCandidateResult = NamedTuple("PrimitiveCandidateResult", [
    ("centre", tuple[float, float, float]), ("ta3", tuple[float, float, float]),
    ("tb3", tuple[float, float, float]), ("normal", tuple[float, float, float]),
])
GeneralFilletResult = NamedTuple("GeneralFilletResult", [
    ("centre", tuple[float, float, float]), ("fa3", tuple[float, float, float]),
    ("mid", tuple[float, float, float]), ("fb3", tuple[float, float, float]),
    ("ta", float), ("tb", float), ("sweep", float),
])
NewtonFilletResult = NamedTuple("NewtonFilletResult", [
    ("centre", tuple[float, float, float]), ("fa3", tuple[float, float, float]),
    ("fb3", tuple[float, float, float]), ("ta", float), ("tb", float),
])
GeneralChamferResult = NamedTuple("GeneralChamferResult", [
    ("pa3", tuple[float, float, float]), ("ta", float),
    ("pb3", tuple[float, float, float]), ("tb", float),
    ("arm_a", float), ("arm_b", float),
])
SmoothExtensionResult = NamedTuple("SmoothExtensionResult", [
    ("at_start", bool),
    ("cvs", tuple[tuple[float, float, float], ...] | None),
])
SmoothGeneralFilletResult = NamedTuple("SmoothGeneralFilletResult", [
    ("centre", tuple[float, float, float]), ("fa3", tuple[float, float, float]),
    ("mid", tuple[float, float, float]), ("fb3", tuple[float, float, float]),
    ("ta", float), ("tb", float), ("sweep", float),
    ("ext_a", SmoothExtensionResult | None), ("ext_b", SmoothExtensionResult | None),
])
SmoothGeneralChamferResult = NamedTuple("SmoothGeneralChamferResult", [
    ("pa3", tuple[float, float, float]), ("ta", float),
    ("pb3", tuple[float, float, float]), ("tb", float),
    ("arm_a", float), ("arm_b", float),
    ("ext_a", SmoothExtensionResult | None), ("ext_b", SmoothExtensionResult | None),
])

_Bindings = NamedTuple("_Bindings", [
    ("signature", tuple[str, str | None]), ("library", C.CDLL),
    ("fillet_lines", object), ("chamfer_lines", object),
    ("fillet_primitives", object), ("fillet_primitives_ext", object),
    ("chamfer_primitives_ext", object), ("primitive_candidates", object),
    ("fillet_general_nurbs", object), ("fillet_newton_nurbs", object),
    ("chamfer_general_nurbs", object),
    ("fillet_general_nurbs_smooth", object), ("chamfer_general_nurbs_smooth", object),
    ("fillet_general_nurbs_line_ext", object), ("chamfer_general_nurbs_line_ext", object),
    ("pick_corner", object), ("adjacent_pair", object),
])

_lock = threading.Lock()
_cache: _Bindings | None = None
_native_calls = 0

_STATIC_ERRORS = {
    ERR_NONPOSITIVE_RADIUS: "fillet radius must be positive",
    ERR_PARALLEL: "fillet/chamfer: the lines are parallel and do not meet",
    ERR_NEGATIVE_DIST: "chamfer distances must be non-negative",
    ERR_CONCENTRIC: "fillet: the two circles are concentric; no corner",
    ERR_COINCIDENT_TANGENTS: "fillet: the tangent points coincide; no corner at this radius",
    ERR_NO_HITS: "chamfer: the curves do not meet; there is no corner to cut",
    ERR_SAME_SEGMENT: "both picks are on the same segment -- pick the two segments on either side of the corner",
    ERR_WRONG_CORNER: "the fillet fits only at the OTHER corner of this two-segment curve -- filleting the picked corner is not implemented yet",
    ERR_INPUT: "fillet/chamfer: malformed or non-finite input",
}


def _reset_for_tests() -> None:
    global _cache
    with _lock:
        _cache = None


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _bind_fn(lib: C.CDLL, name: str, argtypes: list, restype=C.c_int32):
    fn = getattr(lib, name)
    fn.argtypes, fn.restype = argtypes, restype
    return fn


def _bind_optional_fn(lib: C.CDLL, name: str, argtypes: list, restype=C.c_int32):
    fn = getattr(lib, name, None)
    if fn is None:
        return None
    fn.argtypes, fn.restype = argtypes, restype
    return fn


def _bindings() -> _Bindings:
    global _cache
    explicit = os.environ.get(_ENV)
    sig = ("packaged", None) if explicit is None else ("env", explicit)
    if _cache is not None and _cache.signature == sig:
        return _cache
    with _lock:
        if _cache is not None and _cache.signature == sig:
            return _cache
        path = Path(__file__).resolve().parent / "native" / _library_name() if explicit is None else Path(explicit).expanduser()
        try:
            lib = C.CDLL(str(path))
            if int(_bind_fn(lib, "narwhal_pure_core_abi_version", [], C.c_uint32)()) != _ABI_VERSION:
                raise NativeFilletError(f"required pure_core curve_fillet ABI version mismatch at {path}")
            na = [C.c_size_t, _D, C.c_size_t, _D, C.c_size_t, C.c_ubyte, C.c_ubyte]
            rec = _Bindings(
                sig, lib,
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_lines_v1", [_D, _D, _D, _D, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_chamfer_lines_v1", [_D, _D, _D, _D, C.c_double, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_primitives_v1", [C.c_uint32, _D, C.c_uint32, _D, C.c_double, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_primitives_ext_v1", [C.c_uint32, _D, C.c_uint32, _D, C.c_double, C.c_double, C.c_uint32, _D, _U32]),
                _bind_fn(lib, "narwhal_pure_core_curve_chamfer_primitives_ext_v1", [C.c_uint32, _D, C.c_uint32, _D, C.c_double, C.c_double, C.c_double, C.c_uint32, _D, _U32]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_primitive_candidates_v1", [C.c_uint32, _D, C.c_uint32, _D, C.c_double, C.c_double, _D, C.c_size_t, _SZ]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_general_nurbs_v1", na + na + [C.c_double, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_newton_nurbs_v1", na + na + [C.c_double, _D, _D, _D, C.c_double, C.c_double, C.c_uint32, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_chamfer_general_nurbs_v1", na + na + [_D, _D, _D, C.c_size_t, C.c_double, C.c_double, _D]),
                _bind_optional_fn(lib, "narwhal_pure_core_curve_fillet_general_nurbs_smooth_v1", na + na + [C.c_ubyte, C.c_ubyte, C.c_double, C.c_double, _D]),
                _bind_optional_fn(lib, "narwhal_pure_core_curve_chamfer_general_nurbs_smooth_v1", na + na + [_D, _D, _D, C.c_size_t, C.c_ubyte, C.c_ubyte, C.c_double, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_general_nurbs_line_ext_v1", na + na + [C.c_ubyte, C.c_ubyte, C.c_double, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_chamfer_general_nurbs_line_ext_v1", na + na + [_D, _D, _D, C.c_size_t, C.c_ubyte, C.c_ubyte, C.c_double, C.c_double, _D]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_pick_corner_v1", [_D, _D, C.c_size_t, C.c_ubyte, _D, _D, _D, _D, _SZ]),
                _bind_fn(lib, "narwhal_pure_core_curve_fillet_adjacent_pair_v1", [C.c_size_t, C.c_ubyte, C.c_size_t, C.c_size_t, C.c_ubyte, _D, _D, _D, _D, _SZ]),
            )
        except NativeFilletError:
            raise
        except (OSError, AttributeError) as exc:
            raise NativeFilletError(f"required pure_core curve_fillet library missing or stale: {path}: {exc}") from exc
        _cache = rec
        return rec


def available() -> bool:
    _bindings()
    return True


def _p3(p) -> tuple[float, float, float]:
    return (float(p[0]), float(p[1]), float(p[2]))


def _c3(p):
    return (C.c_double * 3)(*_p3(p))


def _doubles(values):
    buf = array.array("d", values)
    return buf, (C.c_double * len(buf)).from_buffer(buf)


def _raise_err(rc: int, op: str) -> None:
    msg = _STATIC_ERRORS.get(rc)
    if msg is not None:
        raise ValueError(msg)
    raise NativeFilletError(f"native {op} protocol error {rc}")


def _pack_primitive(prim) -> tuple[int, C.Array]:
    data = [0.0] * 18
    tag = prim[0]
    if tag == "line":
        data[0:3], data[3:6] = _p3(prim[1]), _p3(prim[2])
        return PRIM_LINE, (C.c_double * 18)(*data)
    pl = prim[3]
    if hasattr(pl, "Origin"):
        axes = ((pl.Origin.X, pl.Origin.Y, pl.Origin.Z), (pl.XAxis.X, pl.XAxis.Y, pl.XAxis.Z),
                (pl.YAxis.X, pl.YAxis.Y, pl.YAxis.Z), (pl.ZAxis.X, pl.ZAxis.Y, pl.ZAxis.Z))
    else:
        axes = tuple(_p3(v) for v in pl[:4])
    data[0:3], data[3] = _p3(prim[1]), float(prim[2])
    for idx, v in enumerate(axes):
        data[4 + idx * 3:7 + idx * 3] = _p3(v)
    if tag == "circle":
        return PRIM_CIRCLE, (C.c_double * 18)(*data)
    if tag == "arc":
        data[16], data[17] = float(prim[4]), float(prim[5])
        return PRIM_ARC, (C.c_double * 18)(*data)
    raise ValueError(f"unsupported primitive kind: {tag!r}")


def _pack_nurbs(order: int, knots, cvs, rational: bool, closed: bool):
    kb, ck = _doubles(knots)
    cb, cc = _doubles(cvs)
    return (int(order), ck, len(kb), cc, len(cb) // 4, int(bool(rational)), int(bool(closed))), (kb, cb)


def fillet_lines(a0, a1, b0, b1, radius: float) -> LineFilletResult:
    global _native_calls
    out = (C.c_double * 21)()
    rc = _bindings().fillet_lines(_c3(a0), _c3(a1), _c3(b0), _c3(b1), float(radius), out)
    _native_calls += 1
    if rc == OK:
        return LineFilletResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]), (out[6], out[7], out[8]),
            (out[9], out[10], out[11]), (out[12], out[13], out[14]), (out[15], out[16], out[17]),
            out[18], out[19], out[20],
        )
    if rc == ERR_RADIUS_TOO_LARGE:
        raise ValueError(f"fillet radius {radius} too large for this corner (needs {out[18]:.4f} along each arm, have {min(out[19], out[20]):.4f})")
    _raise_err(rc, "curve_fillet_lines")


def chamfer_lines(a0, a1, b0, b1, dist_a: float, dist_b: float) -> LineChamferResult:
    global _native_calls
    out = (C.c_double * 14)()
    rc = _bindings().chamfer_lines(_c3(a0), _c3(a1), _c3(b0), _c3(b1), float(dist_a), float(dist_b), out)
    _native_calls += 1
    if rc == OK:
        return LineChamferResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]),
            (out[6], out[7], out[8]), (out[9], out[10], out[11]), out[12], out[13],
        )
    if rc == ERR_DIST_TOO_LARGE:
        raise ValueError(f"chamfer distances ({dist_a}, {dist_b}) exceed the arms ({out[12]:.4f}, {out[13]:.4f})")
    _raise_err(rc, "curve_chamfer_lines")


def fillet_primitives(pa, pb, radius: float, tol: float = 1e-7) -> PrimitiveFilletResult:
    global _native_calls
    ka, da = _pack_primitive(pa)
    kb, db = _pack_primitive(pb)
    out = (C.c_double * 16)()
    rc = _bindings().fillet_primitives(ka, da, kb, db, float(radius), float(tol), out)
    _native_calls += 1
    if rc == OK:
        return PrimitiveFilletResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]), (out[6], out[7], out[8]),
            (out[9], out[10], out[11]), (out[12], out[13], out[14]), out[15],
        )
    if rc == ERR_NO_FIT:
        raise ValueError(f"fillet radius {radius} does not fit between these curves (no tangent arc lands on both within their extents)")
    _raise_err(rc, "curve_fillet_primitives")


def _extend_arcs_code(extend_arcs_by: str) -> int:
    key = str(extend_arcs_by).strip().lower()
    if key == "arc":
        return EXTEND_ARCS_ARC
    if key == "line":
        return EXTEND_ARCS_LINE
    raise ValueError(f"unsupported ExtendArcsBy mode: {extend_arcs_by!r}")


def fillet_primitives_ext(pa, pb, radius: float, tol: float = 1e-7, extend_arcs_by: str = "Arc") -> PrimitiveFilletExtResult:
    global _native_calls
    ka, da = _pack_primitive(pa)
    kb, db = _pack_primitive(pb)
    out, modes = (C.c_double * 22)(), (C.c_uint32 * 2)()
    rc = _bindings().fillet_primitives_ext(ka, da, kb, db, float(radius), float(tol), _extend_arcs_code(extend_arcs_by), out, modes)
    _native_calls += 1
    if rc == OK:
        return PrimitiveFilletExtResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]), (out[6], out[7], out[8]),
            (out[9], out[10], out[11]), (out[12], out[13], out[14]), out[15],
            int(modes[0]), (out[16], out[17], out[18]), int(modes[1]), (out[19], out[20], out[21]),
        )
    if rc == ERR_NO_FIT:
        raise ValueError(f"fillet radius {radius} does not fit between these curves (no tangent arc lands on both within their extents)")
    _raise_err(rc, "curve_fillet_primitives_ext")


def chamfer_primitives_ext(pa, pb, dist_a: float, dist_b: float, tol: float = 1e-7, extend_arcs_by: str = "Line") -> PrimitiveChamferExtResult:
    global _native_calls
    ka, da = _pack_primitive(pa)
    kb, db = _pack_primitive(pb)
    out, modes = (C.c_double * 14)(), (C.c_uint32 * 2)()
    rc = _bindings().chamfer_primitives_ext(ka, da, kb, db, float(dist_a), float(dist_b), float(tol), _extend_arcs_code(extend_arcs_by), out, modes)
    _native_calls += 1
    if rc == OK:
        return PrimitiveChamferExtResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]), out[6], out[7],
            int(modes[0]), (out[8], out[9], out[10]), int(modes[1]), (out[11], out[12], out[13]),
        )
    if rc == ERR_DIST_TOO_LARGE:
        raise ValueError(f"chamfer distances ({dist_a}, {dist_b}) exceed the available curve length")
    _raise_err(rc, "curve_chamfer_primitives_ext")


def primitive_candidates(pa, pb, radius: float, tol: float = 1e-7) -> list[PrimitiveCandidateResult]:
    global _native_calls
    fn = _bindings().primitive_candidates
    ka, da = _pack_primitive(pa)
    kb, db = _pack_primitive(pb)
    buf, count = (C.c_double * 96)(), C.c_size_t(0)
    rc = fn(ka, da, kb, db, float(radius), float(tol), buf, 96, C.byref(count))
    if rc == ERR_SHORT:
        needed = int(count.value) * 12
        buf = (C.c_double * needed)()
        rc = fn(ka, da, kb, db, float(radius), float(tol), buf, needed, C.byref(count))
    _native_calls += 1
    if rc == OK:
        return [
            PrimitiveCandidateResult(
                (buf[i], buf[i + 1], buf[i + 2]), (buf[i + 3], buf[i + 4], buf[i + 5]),
                (buf[i + 6], buf[i + 7], buf[i + 8]), (buf[i + 9], buf[i + 10], buf[i + 11]),
            )
            for i in range(0, int(count.value) * 12, 12)
        ]
    _raise_err(rc, "curve_fillet_primitive_candidates")


def fillet_general_nurbs(
    order_a: int, knots_a, cvs_a, rational_a: bool, closed_a: bool,
    order_b: int, knots_b, cvs_b, rational_b: bool, closed_b: bool,
    radius: float, tol: float = 1e-7,
) -> GeneralFilletResult:
    global _native_calls
    aa, _ka = _pack_nurbs(order_a, knots_a, cvs_a, rational_a, closed_a)
    ab, _kb = _pack_nurbs(order_b, knots_b, cvs_b, rational_b, closed_b)
    out = (C.c_double * 15)()
    rc = _bindings().fillet_general_nurbs(*aa, *ab, float(radius), float(tol), out)
    _native_calls += 1
    if rc == OK:
        return GeneralFilletResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]), (out[6], out[7], out[8]),
            (out[9], out[10], out[11]), out[12], out[13], out[14],
        )
    if rc == ERR_PARALLEL:
        raise ValueError("fillet: the curves are tangent or parallel at their nearest approach; there is no corner to round")
    if rc == ERR_NO_CONVERGENCE:
        raise ValueError(f"fillet radius {radius} does not fit between these curves (Newton refinement did not converge to a tangent arc within their extents)")
    _raise_err(rc, "curve_fillet_general_nurbs")


def fillet_newton_nurbs(
    order_a: int, knots_a, cvs_a, rational_a: bool, closed_a: bool,
    order_b: int, knots_b, cvs_b, rational_b: bool, closed_b: bool,
    radius: float, origin, e1, e2, seed, max_iters: int = 80,
) -> NewtonFilletResult | None:
    global _native_calls
    aa, _ka = _pack_nurbs(order_a, knots_a, cvs_a, rational_a, closed_a)
    ab, _kb = _pack_nurbs(order_b, knots_b, cvs_b, rational_b, closed_b)
    out = (C.c_double * 11)()
    rc = _bindings().fillet_newton_nurbs(*aa, *ab, float(radius), _c3(origin), _c3(e1), _c3(e2), float(seed[0]), float(seed[1]), int(max_iters), out)
    _native_calls += 1
    if rc == OK:
        return NewtonFilletResult((out[0], out[1], out[2]), (out[3], out[4], out[5]), (out[6], out[7], out[8]), out[9], out[10])
    if rc == ERR_NO_CONVERGENCE:
        return None
    _raise_err(rc, "curve_fillet_newton_nurbs")


def chamfer_general_nurbs(
    order_a: int, knots_a, cvs_a, rational_a: bool, closed_a: bool,
    order_b: int, knots_b, cvs_b, rational_b: bool, closed_b: bool,
    hits, dist_a: float, dist_b: float,
) -> GeneralChamferResult:
    global _native_calls
    aa, _ka = _pack_nurbs(order_a, knots_a, cvs_a, rational_a, closed_a)
    ab, _kb = _pack_nurbs(order_b, knots_b, cvs_b, rational_b, closed_b)
    n_hits = len(hits)
    if n_hits > 0:
        _bx, cx = _doubles(v for pt, _, _ in hits for v in _p3(pt))
        _ba, ca = _doubles(float(ta) for _, ta, _ in hits)
        _bb, cb = _doubles(float(tb) for _, _, tb in hits)
    else:
        cx = ca = cb = None
    out = (C.c_double * 10)()
    rc = _bindings().chamfer_general_nurbs(*aa, *ab, cx, ca, cb, n_hits, float(dist_a), float(dist_b), out)
    _native_calls += 1
    if rc == OK:
        return GeneralChamferResult((out[0], out[1], out[2]), out[3], (out[4], out[5], out[6]), out[7], out[8], out[9])
    if rc == ERR_DIST_TOO_LARGE:
        use_b = out[9] > 0.0 and dist_b > out[9] + 1e-9
        raise ValueError(f"chamfer distance {dist_b if use_b else dist_a} exceeds the available curve length {(out[9] if use_b else out[8]):.4f}")
    _raise_err(rc, "curve_chamfer_general_nurbs")


def _unpack_smooth_ext(out, offset: int) -> SmoothExtensionResult | None:
    flag = int(round(out[offset]))
    if flag == EXT_NONE:
        return None
    if flag in (EXT_TRIM_FROM_START, EXT_TRIM_FROM_END):
        return SmoothExtensionResult(flag == EXT_TRIM_FROM_START, None)
    cvs = tuple(
        (float(out[offset + 1 + i * 3]), float(out[offset + 2 + i * 3]), float(out[offset + 3 + i * 3]))
        for i in range(4)
    )
    return SmoothExtensionResult(flag == EXT_START, cvs)


def fillet_general_nurbs_smooth(
    order_a: int, knots_a, cvs_a, rational_a: bool, closed_a: bool,
    order_b: int, knots_b, cvs_b, rational_b: bool, closed_b: bool,
    allow_extend_a: bool, allow_extend_b: bool,
    radius: float, tol: float = 1e-7, line: bool = False,
) -> SmoothGeneralFilletResult:
    """`line=True`: extend by an exact tangent line (ExtendOtherCurvesBy=Line)."""
    global _native_calls
    b = _bindings()
    fn = b.fillet_general_nurbs_line_ext if line else b.fillet_general_nurbs_smooth
    if fn is None:
        raise NativeFilletError("required pure_core smooth fillet export missing (stale library)")
    aa, _ka = _pack_nurbs(order_a, knots_a, cvs_a, rational_a, closed_a)
    ab, _kb = _pack_nurbs(order_b, knots_b, cvs_b, rational_b, closed_b)
    out = (C.c_double * 41)()
    rc = fn(
        *aa, *ab, int(bool(allow_extend_a)), int(bool(allow_extend_b)),
        float(radius), float(tol), out,
    )
    _native_calls += 1
    if rc == OK:
        return SmoothGeneralFilletResult(
            (out[0], out[1], out[2]), (out[3], out[4], out[5]), (out[6], out[7], out[8]),
            (out[9], out[10], out[11]), out[12], out[13], out[14],
            _unpack_smooth_ext(out, 15), _unpack_smooth_ext(out, 28),
        )
    if rc == ERR_PARALLEL:
        raise ValueError("fillet: the curves are tangent or parallel at their nearest approach; there is no corner to round")
    if rc == ERR_NO_CONVERGENCE:
        raise ValueError(f"fillet radius {radius} does not fit between these curves (Newton refinement did not converge to a tangent arc within their extents)")
    _raise_err(rc, "curve_fillet_general_nurbs_smooth")


def chamfer_general_nurbs_smooth(
    order_a: int, knots_a, cvs_a, rational_a: bool, closed_a: bool,
    order_b: int, knots_b, cvs_b, rational_b: bool, closed_b: bool,
    hits, allow_extend_a: bool, allow_extend_b: bool,
    dist_a: float, dist_b: float, line: bool = False,
) -> SmoothGeneralChamferResult:
    """`line=True`: extend by an exact tangent line (ExtendOtherCurvesBy=Line)."""
    global _native_calls
    b = _bindings()
    fn = b.chamfer_general_nurbs_line_ext if line else b.chamfer_general_nurbs_smooth
    if fn is None:
        raise NativeFilletError("required pure_core smooth chamfer export missing (stale library)")
    aa, _ka = _pack_nurbs(order_a, knots_a, cvs_a, rational_a, closed_a)
    ab, _kb = _pack_nurbs(order_b, knots_b, cvs_b, rational_b, closed_b)
    n_hits = len(hits)
    if n_hits > 0:
        _bx, cx = _doubles(v for pt, _, _ in hits for v in _p3(pt))
        _ba, ca = _doubles(float(ta) for _, ta, _ in hits)
        _bb, cb = _doubles(float(tb) for _, _, tb in hits)
    else:
        cx = ca = cb = None
    out = (C.c_double * 36)()
    rc = fn(
        *aa, *ab, cx, ca, cb, n_hits,
        int(bool(allow_extend_a)), int(bool(allow_extend_b)),
        float(dist_a), float(dist_b), out,
    )
    _native_calls += 1
    if rc == OK:
        return SmoothGeneralChamferResult(
            (out[0], out[1], out[2]), out[3], (out[4], out[5], out[6]), out[7],
            out[8], out[9], _unpack_smooth_ext(out, 10), _unpack_smooth_ext(out, 23),
        )
    if rc == ERR_DIST_TOO_LARGE:
        use_b = out[9] > 0.0 and dist_b > out[9] + 1e-9
        raise ValueError(f"chamfer distance {dist_b if use_b else dist_a} exceeds the available curve length {(out[9] if use_b else out[8]):.4f}")
    _raise_err(rc, "curve_chamfer_general_nurbs_smooth")


def pick_corner(distances_p0, distances_p1, closed: bool, seg_starts, seg_ends, p0, p1) -> tuple[int, int]:
    global _native_calls
    n = len(distances_p0)
    if n == 0:
        raise ValueError("the curve has no segments")
    _b0, c0 = _doubles(float(d) for d in distances_p0)
    _b1, c1 = _doubles(float(d) for d in distances_p1)
    _bs, cs = _doubles(v for pt in seg_starts for v in _p3(pt))
    _be, ce = _doubles(v for pt in seg_ends for v in _p3(pt))
    out = (C.c_size_t * 2)()
    rc = _bindings().pick_corner(c0, c1, n, int(bool(closed)), cs, ce, _c3(p0), _c3(p1), out)
    _native_calls += 1
    if rc == OK:
        return int(out[0]), int(out[1])
    _raise_err(rc, "curve_fillet_pick_corner")


def validate_adjacent_pair(seg_count: int, closed: bool, i: int, j: int, corner0=None, corner1=None, near_pt=None, arc_mid=None) -> tuple[int, int]:
    global _native_calls
    has_near = int(all(v is not None for v in (corner0, corner1, near_pt, arc_mid)))
    out = (C.c_size_t * 2)()
    rc = _bindings().adjacent_pair(
        int(seg_count), int(bool(closed)), int(i), int(j), has_near,
        _c3(corner0) if has_near else None, _c3(corner1) if has_near else None,
        _c3(near_pt) if has_near else None, _c3(arc_mid) if has_near else None, out,
    )
    _native_calls += 1
    if rc == OK:
        return int(out[0]), int(out[1])
    if rc == ERR_NOT_ADJACENT:
        raise ValueError(f"segments {i + 1} and {j + 1} of that curve do not meet at a corner -- filleting them is not implemented yet")
    _raise_err(rc, "curve_fillet_adjacent_pair")
