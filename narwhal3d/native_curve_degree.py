"""Required Rust ctypes adapter for tolerance-checked curve degree lowering.

Rust (`native/pure_core/src/curve_degree_approx.rs`) owns all NURBS evaluation,
least-squares fitting, adaptive simple-knot refinement, and peak deviation
measurement. Python here is strictly ctypes FFI and rhino3dm boundary glue;
there is no Python fallback.
"""
from __future__ import annotations

import array
import ctypes
from functools import lru_cache
import math
import os
from pathlib import Path
import sys

ERR_OK = 0
ERR_NULL = -1
ERR_INPUT = -2
ERR_SHORT = -3
ERR_TOLERANCE = -4
ERR_SOLVE = -5


class DegreeApproxToleranceError(ValueError):
    """Raised when degree lowering cannot meet tolerance within the knot budget."""

    def __init__(self, message: str, best_deviation: float):
        super().__init__(message)
        self.best_deviation = best_deviation


@lru_cache(maxsize=4)
def _binding(path):
    if path == "":
        raise RuntimeError(
            "NARWHAL_PURE_CORE is set to an empty string; refusing to fall back"
        )
    suffix = "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
    library_path = (
        Path(path).expanduser() if path else Path(__file__).resolve().parent / "native" / suffix
    )
    try:
        lib = ctypes.CDLL(str(library_path))
        core_abi = lib.narwhal_pure_core_abi_version
        core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
        deg_abi = lib.narwhal_pure_core_curve_degree_approx_abi
        deg_abi.argtypes, deg_abi.restype = [], ctypes.c_uint32
        if core_abi() != 1 or deg_abi() != 1:
            raise RuntimeError("Required Rust curve-degree-approx ABI is stale; not replayed")

        f64_p = ctypes.POINTER(ctypes.c_double)
        sz_p = ctypes.POINTER(ctypes.c_size_t)

        fn = lib.narwhal_pure_core_lower_degree_approx_v1
        fn.argtypes = [
            ctypes.c_size_t,  # order
            f64_p,            # knots
            ctypes.c_size_t,  # knot_count
            f64_p,            # cvs
            ctypes.c_size_t,  # cv_count
            ctypes.c_uint8,   # rational
            ctypes.c_size_t,  # target_degree
            ctypes.c_double,  # tolerance
            ctypes.c_size_t,  # max_interior_knots
            f64_p,            # out_cvs
            ctypes.c_size_t,  # out_cvs_cap
            f64_p,            # out_knots
            ctypes.c_size_t,  # out_knots_cap
            sz_p,             # out_cv_count
            sz_p,             # out_knot_count
            f64_p,            # out_max_deviation
        ]
        fn.restype = ctypes.c_int32
        return fn
    except (OSError, AttributeError) as error:
        raise RuntimeError(
            "Required Rust curve-degree-approx library unavailable; not replayed"
        ) from error


def _fn():
    return _binding(os.environ.get("NARWHAL_PURE_CORE"))


def lower_degree_approx_raw(
    order: int,
    knots,
    cvs,
    rational: bool,
    target_degree: int,
    tolerance: float,
    max_interior_knots: int = 0,
):
    """Call Rust `narwhal_pure_core_lower_degree_approx_v1` on raw openNURBS arrays.

    Returns ``(cvs_xyz, knots_list, max_deviation)`` where ``cvs_xyz`` is a list of
    ``(x, y, z)`` tuples and ``knots_list`` is the openNURBS simple-knot vector.
    Raises ``DegreeApproxToleranceError`` if the knot budget cannot meet ``tolerance``.
    """
    fn = _fn()
    order_i = int(order)
    target_i = int(target_degree)
    tol_f = float(tolerance)
    budget_i = int(max_interior_knots)
    if order_i < 3 or target_i < 1 or target_i >= order_i - 1:
        raise ValueError(f"invalid degree lowering request: {order_i - 1} -> {target_i}")
    if not math.isfinite(tol_f) or tol_f <= 0.0:
        raise ValueError(f"tolerance must be positive and finite, got {tolerance!r}")
    if budget_i < 0:
        raise ValueError(f"max_interior_knots must be non-negative, got {max_interior_knots!r}")

    knot_buf = knots if isinstance(knots, array.array) and knots.typecode == "d" else array.array("d", knots)
    cv_buf = cvs if isinstance(cvs, array.array) and cvs.typecode == "d" else array.array("d", cvs)
    if len(cv_buf) == 0 or len(cv_buf) % 4 != 0:
        raise ValueError("cvs must be a non-empty multiple of 4 doubles (x, y, z, w)")
    cv_count = len(cv_buf) // 4
    knot_count = len(knot_buf)

    in_knots = (ctypes.c_double * knot_count).from_buffer(knot_buf)
    in_cvs = (ctypes.c_double * len(cv_buf)).from_buffer(cv_buf)

    # First pass: initial capacity guess (often succeeds in one call).
    cap_cvs = max(cv_count + 32, target_i + 1 + 64)
    cap_knots = cap_cvs + target_i - 1
    out_cvs = array.array("d", bytes(24 * cap_cvs))
    out_knots = array.array("d", bytes(8 * cap_knots))
    out_cv_count = ctypes.c_size_t(0)
    out_knot_count = ctypes.c_size_t(0)
    out_max_dev = ctypes.c_double(0.0)

    def _call(buf_cvs, buf_knots):
        return fn(
            order_i,
            in_knots,
            knot_count,
            in_cvs,
            cv_count,
            1 if rational else 0,
            target_i,
            tol_f,
            budget_i,
            (ctypes.c_double * len(buf_cvs)).from_buffer(buf_cvs),
            len(buf_cvs),
            (ctypes.c_double * len(buf_knots)).from_buffer(buf_knots),
            len(buf_knots),
            ctypes.byref(out_cv_count),
            ctypes.byref(out_knot_count),
            ctypes.byref(out_max_dev),
        )

    rc = _call(out_cvs, out_knots)
    if rc == ERR_SHORT:
        needed_cvs = out_cv_count.value
        needed_knots = out_knot_count.value
        out_cvs = array.array("d", bytes(24 * needed_cvs))
        out_knots = array.array("d", bytes(8 * needed_knots))
        rc = _call(out_cvs, out_knots)

    if rc == ERR_TOLERANCE:
        best = float(out_max_dev.value)
        raise DegreeApproxToleranceError(
            f"cannot lower degree {order_i - 1} -> {target_i} within tolerance {tol_f:g} "
            f"(best deviation {best:g} exceeded tolerance with knot budget)",
            best,
        )
    if rc == ERR_INPUT:
        raise ValueError(f"invalid NURBS curve or degree-lowering parameters ({rc})")
    if rc != ERR_OK:
        raise RuntimeError(f"Rust curve-degree-approx failed with status {rc}")

    m = out_cv_count.value
    nk = out_knot_count.value
    if m < target_i + 1 or nk != m + target_i - 1:
        raise RuntimeError("Rust curve-degree-approx returned malformed curve counts")
    pts = [
        (out_cvs[3 * i], out_cvs[3 * i + 1], out_cvs[3 * i + 2])
        for i in range(m)
    ]
    return pts, out_knots[:nk].tolist(), float(out_max_dev.value)


def lower_degree_approx(curve, target_degree: int, tolerance: float, max_interior_knots: int = 0):
    """Lower a plain rhino3dm Curve's degree as a tolerance-checked approximation.

    Returns ``(new_nurbs_curve, max_deviation)``. Raises ``DegreeApproxToleranceError``
    (a ``ValueError`` subclass) when the knot budget cannot meet ``tolerance``.
    """
    import rhino3dm as r3

    from . import nurbs_data

    nc = curve if isinstance(curve, r3.NurbsCurve) else curve.ToNurbsCurve()
    if nc is None:
        raise ValueError("curve has no NURBS form for ChangeDegree")
    order, rational, knots, cvs = nurbs_data.arrays(nc)
    pts, out_knots, max_dev = lower_degree_approx_raw(
        order, knots, cvs, rational, target_degree, tolerance, max_interior_knots
    )
    out = r3.NurbsCurve(3, False, int(target_degree) + 1, len(pts))
    for i, (x, y, z) in enumerate(pts):
        out.Points[i] = r3.Point4d(x, y, z, 1.0)
    for i, k in enumerate(out_knots):
        out.Knots[i] = k
    if not out.IsValid:
        raise RuntimeError("ChangeDegree produced an invalid NURBS curve")
    return out, max_dev
