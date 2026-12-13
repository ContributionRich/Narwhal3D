"""Exact circles tangent to curves for ``Circle Tangent`` and ``Arc Tangent``.

All tangent-circle computation (closed-form two-primitive offset loci, general
NURBS multi-seed Newton refinement, three-line incircle/excircle 3x3 linear
systems, extent validation, and pick-nearest selection) runs in Rust
(`native/pure_core/src/tangent_circle.rs`). Missing or ABI-mismatched native
library raises `TangentCircleError(RuntimeError)` with no Python fallback.

Python keeps only SDK reads of the picked curves, flat-buffer C ABI marshaling,
and returning `TangentCircle`.
"""
from __future__ import annotations

import array
import ctypes as C
import os
from pathlib import Path
import sys
import threading
from typing import NamedTuple

try:                                  # normal import, inside the addon package
    from . import fillet, native_fillet
except ImportError:                   # support direct module loading
    import fillet
    import native_fillet

_ENV = "NARWHAL_PURE_CORE"
_ABI_VERSION = 1
_D = C.POINTER(C.c_double)

OK = 0
ERR_NULL, ERR_INPUT, ERR_NONPOSITIVE_RADIUS = -1, -2, -3
ERR_SAME_LINE, ERR_NOT_COPLANAR, ERR_DEGENERATE_LINE = -4, -5, -6
ERR_NO_PLANE, ERR_NO_SOLUTION, ERR_NO_THREE_LINE_SOLUTION = -7, -8, -9


class TangentCircleError(RuntimeError):
    """Required pure_core tangent_circle library missing, stale, or protocol failure."""


class TangentCircle:
    """A circle tangent to curves: centre, radius, plane normal and the tangent points
    (in pick order)."""

    __slots__ = ("center", "radius", "normal", "tangents")

    def __init__(self, center, radius, normal, tangents):
        self.center = tuple(center)
        self.radius = float(radius)
        self.normal = tuple(normal)
        self.tangents = [tuple(t) for t in tangents]

    def __repr__(self):
        return f"TangentCircle(c={self.center}, r={self.radius:g})"


_Bindings = NamedTuple("_Bindings", [
    ("signature", tuple[str, str | None]),
    ("library", C.CDLL),
    ("two_primitives", object),
    ("two_nurbs", object),
    ("three_lines", object),
])

_lock = threading.Lock()
_cache: _Bindings | None = None


def _reset_for_tests() -> None:
    global _cache
    with _lock:
        _cache = None


def _library_name() -> str:
    return "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"


def _bind_fn(lib: C.CDLL, name: str, argtypes: list, restype=C.c_int32):
    fn = getattr(lib, name)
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
        path = (
            Path(__file__).resolve().parent / "native" / _library_name()
            if explicit is None
            else Path(explicit).expanduser()
        )
        try:
            lib = C.CDLL(str(path))
            if int(_bind_fn(lib, "narwhal_pure_core_abi_version", [], C.c_uint32)()) != _ABI_VERSION:
                raise TangentCircleError(f"required pure_core tangent_circle ABI version mismatch at {path}")
            na = [C.c_size_t, _D, C.c_size_t, _D, C.c_size_t, C.c_ubyte, C.c_ubyte]
            rec = _Bindings(
                sig,
                lib,
                _bind_fn(
                    lib,
                    "narwhal_pure_core_tangent_circle_two_primitives_v1",
                    [C.c_uint32, _D, C.c_uint32, _D, C.c_double, _D, _D, C.c_double, _D],
                ),
                _bind_fn(
                    lib,
                    "narwhal_pure_core_tangent_circle_two_nurbs_v1",
                    na + na + [C.c_double, _D, _D, C.c_double, _D],
                ),
                _bind_fn(
                    lib,
                    "narwhal_pure_core_tangent_circle_three_lines_v1",
                    [_D, _D, C.c_double, _D],
                ),
            )
        except TangentCircleError:
            raise
        except (OSError, AttributeError) as exc:
            raise TangentCircleError(
                f"required pure_core tangent_circle library missing or stale: {path}: {exc}"
            ) from exc
        _cache = rec
        return rec


def _pt(p) -> tuple[float, float, float]:
    return (float(p[0]), float(p[1]), float(p[2])) if not hasattr(p, "X") \
        else (float(p.X), float(p.Y), float(p.Z))


def _c3(p):
    return (C.c_double * 3)(*_pt(p))


def _doubles(values):
    buf = array.array("d", values)
    return buf, (C.c_double * len(buf)).from_buffer(buf)


def _raise_err(rc: int, op: str, radius: float | None = None) -> None:
    if rc == ERR_NONPOSITIVE_RADIUS:
        raise ValueError("the radius must be positive")
    if rc == ERR_SAME_LINE:
        raise ValueError("the two lines are the same line")
    if rc == ERR_NOT_COPLANAR:
        raise ValueError("the three lines are not in one plane" if op == "three_lines"
                         else "the curves are not in one plane")
    if rc == ERR_DEGENERATE_LINE:
        raise ValueError("a line has zero length")
    if rc == ERR_NO_PLANE:
        raise ValueError("the curves give no plane for a tangent circle")
    if rc == ERR_NO_SOLUTION:
        raise ValueError(f"no circle of radius {radius:g} is tangent to both curves "
                         f"within their extents")
    if rc == ERR_NO_THREE_LINE_SOLUTION:
        raise ValueError("no circle is tangent to all three lines within their extents "
                         "(two may be parallel, or the lines do not bound a corner)")
    if rc == ERR_INPUT:
        raise ValueError(f"tangent circle ({op}): malformed or non-finite input")
    raise TangentCircleError(f"native tangent_circle_{op} protocol error {rc}")


def circle_tangent_to_two(curve_a, curve_b, radius, pick_a, pick_b, tol=1e-7):
    """The circle of `radius` tangent to `curve_a` and `curve_b`, nearest the picks."""
    if not radius > 0:
        raise ValueError("the radius must be positive")
    pa_pick, pb_pick = _c3(pick_a), _c3(pick_b)
    pa, pb = fillet._primitive(curve_a), fillet._primitive(curve_b)
    out = (C.c_double * 13)()
    if pa is not None and pb is not None:
        ka, da = native_fillet._pack_primitive(pa)
        kb, db = native_fillet._pack_primitive(pb)
        rc = _bindings().two_primitives(ka, da, kb, db, float(radius), pa_pick, pb_pick, float(tol), out)
        op = "two_primitives"
    else:
        aa, _ka = native_fillet._pack_nurbs(*fillet._nurbs_pack(curve_a))
        ab, _kb = native_fillet._pack_nurbs(*fillet._nurbs_pack(curve_b))
        rc = _bindings().two_nurbs(*aa, *ab, float(radius), pa_pick, pb_pick, float(tol), out)
        op = "two_nurbs"
    if rc != OK:
        _raise_err(rc, op, float(radius))
    return TangentCircle(
        (out[0], out[1], out[2]),
        out[3],
        (out[4], out[5], out[6]),
        [(out[7], out[8], out[9]), (out[10], out[11], out[12])],
    )


def circle_tangent_to_three_lines(lines, picks, tol=1e-9):
    """The incircle / excircle tangent to three coplanar LINES, nearest the picks."""
    if len(lines) != 3 or len(picks) != 3:
        raise ValueError("circle_tangent_to_three_lines requires exactly three lines and three picks")
    prims = [fillet._primitive(c) for c in lines]
    if any(p is None or p[0] != "line" for p in prims):
        raise ValueError("a circle tangent to THREE curves is built for three lines; "
                         "curves and arcs need the general (Apollonius) solver, which "
                         "is not implemented yet")
    _bl, cl = _doubles(v for p in prims for pt in (p[1], p[2]) for v in pt)
    _bp, cp = _doubles(v for p in picks for v in _pt(p))
    out = (C.c_double * 16)()
    rc = _bindings().three_lines(cl, cp, float(tol), out)
    if rc != OK:
        _raise_err(rc, "three_lines")
    return TangentCircle(
        (out[0], out[1], out[2]),
        out[3],
        (out[4], out[5], out[6]),
        [(out[7], out[8], out[9]), (out[10], out[11], out[12]), (out[13], out[14], out[15])],
    )
