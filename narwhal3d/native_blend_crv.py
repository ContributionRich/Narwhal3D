"""REQUIRED Rust `BlendCrv` planning & solver adapter (`BlendStart=PickPoint`, `Trim`, `Point`).

All computational math for `BlendCrv`'s `BlendStart=PickPoint` trim-interval planning,
same-curve pick planning, derivative orientation, chord-length speed scaling, and exact
Bezier control-point solving runs in `native/pure_core/src/blend_crv.rs`.

Error contract: this binding is REQUIRED (no Python fallback). A missing, stale, or
refused library raises `NativeBlendCrvError(RuntimeError)` explicitly by name.
Geometric degeneracies reported by the native solver (status `-3`: coincident ends/picks
or zero tangent when continuity requires one) raise `ValueError`.
"""
from __future__ import annotations

import ctypes
import math
import os
import sys
import threading
from pathlib import Path
from typing import NamedTuple

_ENV = "NARWHAL_PURE_CORE"
_lock = threading.Lock()
_ABI_VERSION = 1
_MAX_K = 4
_MAX_OUT = 30

BLEND_CRV_OK = 0
BLEND_CRV_ERR_INPUT = -1
BLEND_CRV_ERR_OUT = -2
BLEND_CRV_ERR_DEGENERATE = -3


class NativeBlendCrvError(RuntimeError):
    """The native BlendCrv binding is missing, refused, or failed to execute."""


class _Record(NamedTuple):
    signature: tuple[str, str | None]
    library: ctypes.CDLL
    plan_pick: object
    plan_same_curve_pick: object
    solve: object


_record: _Record | None = None


def _reset_for_tests():
    """Clear the cached library record (used by unit tests)."""
    global _record
    with _lock:
        _record = None


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _binding() -> _Record:
    global _record
    explicit = os.environ.get(_ENV)
    signature = ("packaged", None) if explicit is None else ("env", explicit)
    rec = _record
    if rec is not None and rec.signature == signature:
        return rec
    with _lock:
        rec = _record
        if rec is not None and rec.signature == signature:
            return rec
        if explicit is None:
            candidates = (Path(__file__).resolve().parent / "native" / _library_name(),)
        else:
            candidates = (Path(explicit).expanduser(),)
        for path in candidates:
            if not path.is_file():
                continue
            try:
                lib = ctypes.CDLL(str(path))
            except OSError:
                continue
            try:
                ver_fn = lib.narwhal_pure_core_abi_version
                ver_fn.argtypes = []
                ver_fn.restype = ctypes.c_uint32
                if int(ver_fn()) != _ABI_VERSION:
                    continue
                fn_plan = lib.narwhal_pure_core_blend_crv_plan_pick
                fn_same = lib.narwhal_pure_core_blend_crv_plan_same_curve_pick
                fn_solve = lib.narwhal_pure_core_blend_crv_solve
            except AttributeError:
                continue

            fn_plan.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_uint32),
            ]
            fn_plan.restype = ctypes.c_int32

            fn_same.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_uint32),
            ]
            fn_same.restype = ctypes.c_int32

            fn_solve.argtypes = [
                ctypes.POINTER(ctypes.c_double),
                ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_double),
                ctypes.c_size_t,
                ctypes.c_uint32,
                ctypes.c_uint32,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.POINTER(ctypes.c_double),
                ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_double),
                ctypes.POINTER(ctypes.c_double),
            ]
            fn_solve.restype = ctypes.c_int32

            rec = _Record(signature, lib, fn_plan, fn_same, fn_solve)
            _record = rec
            return rec
        raise NativeBlendCrvError(
            f"no usable pure-core BlendCrv library under signature {signature!r} "
            f"(candidates tried: {', '.join(str(c) for c in candidates)}); "
            "BlendCrv PickPoint/Trim/Point planning is native-only"
        )


def available() -> bool:
    """Return True when a usable native BlendCrv binding is loaded; raise otherwise."""
    _binding()
    return True


def plan_pick(
    t0: float,
    t1: float,
    t_pick: float,
    pick_pt: tuple[float, float, float] | list[float],
    tangent: tuple[float, float, float] | list[float],
    other_pt: tuple[float, float, float] | list[float],
) -> tuple[float, float, float, bool]:
    """Plan kept trim interval and outward sign for a `BlendStart=PickPoint` curve pick.

    Chooses the kept side whose outward tangent at `t_pick` points toward `other_pt`
    (positive dot product with `other_pt - pick_pt`), falling back to the longer
    parameter side only when near-orthogonal / ambiguous.

    Returns ``(trim_t0, trim_t1, outward_sign, needs_trim)``.
    """
    if len(pick_pt) != 3 or len(tangent) != 3 or len(other_pt) != 3:
        raise NativeBlendCrvError(
            "plan_pick requires 3-component pick_pt, tangent, and other_pt vectors"
        )
    rec = _binding()
    out_t0 = ctypes.c_double()
    out_t1 = ctypes.c_double()
    out_sign = ctypes.c_double()
    out_needs = ctypes.c_uint32()
    try:
        p_buf = _doubles(pick_pt)
        t_buf = _doubles(tangent)
        q_buf = _doubles(other_pt)
        rc = rec.plan_pick(
            float(t0),
            float(t1),
            float(t_pick),
            p_buf,
            t_buf,
            q_buf,
            ctypes.byref(out_t0),
            ctypes.byref(out_t1),
            ctypes.byref(out_sign),
            ctypes.byref(out_needs),
        )
    except Exception as exc:
        raise NativeBlendCrvError(f"native BlendCrv plan_pick failed: {exc!r}") from exc
    if rc == BLEND_CRV_ERR_DEGENERATE:
        raise ValueError("degenerate curve pick parameter")
    if rc != BLEND_CRV_OK:
        raise NativeBlendCrvError(
            f"native BlendCrv plan_pick rejected inputs (status {rc})"
        )
    return (
        float(out_t0.value),
        float(out_t1.value),
        float(out_sign.value),
        bool(out_needs.value),
    )


def plan_same_curve_pick(
    t0: float, t1: float, t_pick1: float, t_pick2: float
) -> tuple[float, float, float, float, bool]:
    """Plan kept trim interval and signs when both `PickPoint` picks lie on one curve.

    Returns ``(trim_t0, trim_t1, sign1_outward, sign2_into, needs_trim)``.
    """
    rec = _binding()
    out_t0 = ctypes.c_double()
    out_t1 = ctypes.c_double()
    out_s1 = ctypes.c_double()
    out_s2 = ctypes.c_double()
    out_needs = ctypes.c_uint32()
    try:
        rc = rec.plan_same_curve_pick(
            float(t0),
            float(t1),
            float(t_pick1),
            float(t_pick2),
            ctypes.byref(out_t0),
            ctypes.byref(out_t1),
            ctypes.byref(out_s1),
            ctypes.byref(out_s2),
            ctypes.byref(out_needs),
        )
    except Exception as exc:
        raise NativeBlendCrvError(
            f"native BlendCrv plan_same_curve_pick failed: {exc!r}"
        ) from exc
    if rc == BLEND_CRV_ERR_DEGENERATE:
        raise ValueError("pick two distinct points on the curve")
    if rc != BLEND_CRV_OK:
        raise NativeBlendCrvError(
            f"native BlendCrv plan_same_curve_pick rejected inputs (status {rc})"
        )
    return (
        float(out_t0.value),
        float(out_t1.value),
        float(out_s1.value),
        float(out_s2.value),
        bool(out_needs.value),
    )


def _doubles(values) -> ctypes.Array:
    buf = (ctypes.c_double * len(values))()
    for i, v in enumerate(values):
        buf[i] = float(v)
    return buf


def solve_blend(
    raw0: list[float] | tuple[float, ...],
    raw1: list[float] | tuple[float, ...],
    k0: int,
    k1: int,
    sign0: float,
    sign1: float,
) -> tuple[list[tuple[float, float, float]], float, float]:
    """Solve oriented blend Bezier control points and speed factors in Rust.

    `raw0` / `raw1` are flat xyz derivative spans of length `3 * (k0 + 1)` and
    `3 * (k1 + 1)`. For `Point` mode, pass `k1 = 0` and `raw1 = [x, y, z]`.
    Returns ``(points, lam0, lam1)``.
    """
    for k in (k0, k1):
        if not isinstance(k, int) or isinstance(k, bool) or k < 0 or k > _MAX_K:
            raise NativeBlendCrvError(
                f"unsupported blend order k={k!r}; only integer orders 0..4 (G0..G4) are supported"
            )
    if len(raw0) != 3 * (k0 + 1) or len(raw1) != 3 * (k1 + 1):
        raise NativeBlendCrvError(
            f"derivative spans must be 3*(k+1) doubles each "
            f"(got {len(raw0)} for k0={k0} and {len(raw1)} for k1={k1})"
        )
    rec = _binding()
    n_pts = k0 + k1 + 2
    out_pts = (ctypes.c_double * _MAX_OUT)()
    out_lam0 = ctypes.c_double()
    out_lam1 = ctypes.c_double()
    try:
        r0c = _doubles(raw0)
        r1c = _doubles(raw1)
        rc = rec.solve(
            r0c,
            len(raw0),
            r1c,
            len(raw1),
            k0,
            k1,
            float(sign0),
            float(sign1),
            out_pts,
            _MAX_OUT,
            ctypes.byref(out_lam0),
            ctypes.byref(out_lam1),
        )
    except Exception as exc:
        raise NativeBlendCrvError(f"native BlendCrv solve failed: {exc!r}") from exc
    if rc == BLEND_CRV_ERR_DEGENERATE:
        raise ValueError(
            "degenerate blend (coincident ends or zero tangent at a continuity end)"
        )
    if rc != BLEND_CRV_OK:
        raise NativeBlendCrvError(
            f"native BlendCrv solve rejected validated inputs (status {rc})"
        )
    points = [
        (float(out_pts[i * 3]), float(out_pts[i * 3 + 1]), float(out_pts[i * 3 + 2]))
        for i in range(n_pts)
    ]
    lam0 = float(out_lam0.value)
    lam1 = float(out_lam1.value)
    if not (math.isfinite(lam0) and math.isfinite(lam1)):
        raise NativeBlendCrvError("native BlendCrv solve returned non-finite speed factor")
    for x, y, z in points:
        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
            raise NativeBlendCrvError(
                "native BlendCrv solve returned non-finite control point"
            )
    return points, lam0, lam1
