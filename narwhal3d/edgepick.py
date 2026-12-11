"""EDGE PICKING: thin C ABI boundary over `native/pure_core/src/edgepick.rs`.

Python marshals serialized edge dicts and formats `EdgePickError`; Rust owns
rational NURBS evaluation, exact nearest-point distance, ranking, on-edge
tolerance, and ambiguity refusal. No Python fallback exists.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI, _EP_ABI, _ENV = 1, 1, "NARWHAL_PURE_CORE"
AMBIGUITY_RATIO = 2.0
ON_EDGE_TOLERANCE = 1e-7

_D, _Z, _I64, _I32 = ctypes.c_double, ctypes.c_size_t, ctypes.c_int64, ctypes.c_int32
_FP, _IP, _ZP = ctypes.POINTER(_D), ctypes.POINTER(_I64), ctypes.POINTER(_Z)
_lock = threading.Lock()
_cache = None


class EdgePickError(ValueError):
    """An edge could not be identified, with a message fit to show the user."""


class _Outcome(ctypes.Structure):
    _fields_ = [("best_index", _I64), ("second_index", _I64), ("best_distance", _D),
                ("second_distance", _D), ("on_edge_count", ctypes.c_uint64)]


_C_ARGS = [_Z, _FP, _Z, _FP, _Z, _FP, _Z]
_B_ARGS = [_Z, _IP, _ZP, _ZP, _FP, _FP, _Z, _ZP, _FP, _FP]
_SPECS = (
    ("narwhal_pure_core_edgepick_evaluate_v1", _C_ARGS + [_D, _FP]),
    ("narwhal_pure_core_edgepick_sample_v1", _C_ARGS + [_Z, _FP, _Z, _ZP]),
    ("narwhal_pure_core_edgepick_distance_v1", _C_ARGS + [_FP, _FP]),
    ("narwhal_pure_core_edgepick_rank_v1", _B_ARGS + [_FP, _IP, _Z, _ZP]),
    ("narwhal_pure_core_edgepick_pick_v1", _B_ARGS + [_D, ctypes.POINTER(_Outcome)]),
)


def _library_name():
    return "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise EdgePickError("NARWHAL_PURE_CORE is empty; refusing fallback to packaged library")
    return ("env", explicit)


def _binding():
    global _cache
    sig = _signature_from_env()
    if _cache is not None and _cache[0] == sig:
        return _cache[1]
    path = (Path(sig[1]).expanduser() if sig[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == sig:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            for sym, expected in (("narwhal_pure_core_abi_version", _ABI),
                                  ("narwhal_pure_core_edgepick_abi", _EP_ABI)):
                fn = getattr(lib, sym)
                fn.argtypes, fn.restype = [], ctypes.c_uint32
                if fn() != expected:
                    raise EdgePickError(f"edgepick native ABI mismatch: {path}")
            fns = []
            for sym, argtypes in _SPECS:
                fn = getattr(lib, sym)
                fn.argtypes, fn.restype = argtypes, _I32
                fns.append(fn)
        except (AttributeError, OSError) as exc:
            raise EdgePickError(f"required edgepick native library missing or stale: {path}: {exc}") from exc
        result = (*fns, lib)
        _cache = (sig, result)
        return result


def _f64(values):
    buf = array.array("d", (float(v) for v in values))
    return (buf, (_D * len(buf)).from_buffer(buf)) if buf else (None, None)


def _pack_curve(curve):
    try:
        deg, poles, knots, weights = int(curve["degree"]), curve["poles"], curve["knots"], curve.get("weights")
        if deg < 1 or not poles or not knots:
            raise EdgePickError("edge curve has invalid degree, poles, or knots")
        p_b, p_p = _f64(c for p in poles for c in (p[0], p[1], p[2]))
        k_b, k_p = _f64(knots)
        w_b, w_p, w_n = (*_f64(weights), len(weights)) if weights else (None, None, 0)
    except EdgePickError:
        raise
    except (KeyError, TypeError, ValueError, IndexError) as exc:
        raise EdgePickError(f"malformed serialized edge curve: {exc}") from exc
    return (deg, p_p, len(poles), w_p, w_n, k_p, len(k_b)), (p_b, w_b, k_b)


def _pack_batch(curves):
    indices, degrees, p_offs, k_offs, poles, weights, knots = [], [], [0], [0], [], [], []
    for i, curve in enumerate(curves):
        try:
            deg, p_raw, k_raw = int(curve["degree"]), curve["poles"], curve["knots"]
            w_raw, idx = curve.get("weights"), int(curve.get("index", i + 1))
            if deg < 1 or not p_raw or not k_raw or (w_raw and len(w_raw) != len(p_raw)):
                continue
            p_chunk = [float(c) for p in p_raw for c in (p[0], p[1], p[2])]
            k_chunk = [float(k) for k in k_raw]
            w_chunk = [float(w) for w in w_raw] if w_raw else [1.0] * len(p_raw)
        except (KeyError, TypeError, ValueError, IndexError):
            continue
        indices.append(idx)
        degrees.append(deg)
        poles.extend(p_chunk)
        weights.extend(w_chunk)
        knots.extend(k_chunk)
        p_offs.append(len(weights))
        k_offs.append(len(knots))
    n = len(indices)
    if n == 0:
        return (0, None, None, None, None, None, 0, None, None), 0, ()
    i_b, d_b = (_I64 * n)(*indices), (_Z * n)(*degrees)
    po_b, ko_b = (_Z * (n + 1))(*p_offs), (_Z * (n + 1))(*k_offs)
    p_b, p_p = _f64(poles)
    w_b, w_p = _f64(weights)
    k_b, k_p = _f64(knots)
    return (n, i_b, d_b, po_b, p_p, w_p, len(weights), ko_b, k_p), n, (i_b, d_b, po_b, ko_b, p_b, w_b, k_b)


def evaluate(curve, t, _basis=None):
    """Evaluate a serialized rational NURBS `curve` at parameter `t` in Rust."""
    args, _keep = _pack_curve(curve)
    out = (_D * 3)()
    code = _binding()[0](*args, float(t), out)
    if code == 2:
        raise EdgePickError("a curve evaluated to a zero total weight")
    if code != 0:
        raise EdgePickError(f"a curve with {args[2]} poles at degree {args[0]} cannot be evaluated (code {code})")
    return (float(out[0]), float(out[1]), float(out[2]))


def sample(curve, n=48):
    """`n + 1` points along a serialized curve, spanning its whole domain."""
    segs = int(n)
    if segs < 0:
        raise EdgePickError(f"sample count must be non-negative, got {segs}")
    args, _keep = _pack_curve(curve)
    cap = (segs + 1) * 3
    out, written = array.array("d", [0.0]) * cap, _Z(0)
    code = _binding()[1](*args, segs, (_D * cap).from_buffer(out), cap, ctypes.byref(written))
    if code != 0:
        raise EdgePickError(f"failed to sample serialized edge curve (code {code})")
    return [(out[i * 3], out[i * 3 + 1], out[i * 3 + 2]) for i in range(written.value)]


def distance_to(curve, point, n=48):
    """Exact shortest distance from `point` to a serialized rational NURBS curve."""
    args, _keep = _pack_curve(curve)
    _pt_b, pt_p = _f64((point[0], point[1], point[2]))
    out_d = _D(0.0)
    code = _binding()[2](*args, pt_p, ctypes.byref(out_d))
    if code != 0:
        raise EdgePickError(f"failed to compute distance to serialized edge curve (code {code})")
    return float(out_d.value)


def ranked(curves, point, n=48):
    """``[(distance, index)]`` for every valid curve, nearest first."""
    rank_fn = _binding()[3]
    args, count, _keep = _pack_batch(curves)
    if count == 0:
        return []
    _pt_b, pt_p = _f64((point[0], point[1], point[2]))
    out_d, out_i, out_n = array.array("d", [0.0]) * count, (_I64 * count)(), _Z(0)
    code = rank_fn(*args, pt_p, (_D * count).from_buffer(out_d), out_i, count, ctypes.byref(out_n))
    if code != 0:
        raise EdgePickError(f"native edge ranking failed (code {code})")
    return [(float(out_d[j]), int(out_i[j])) for j in range(out_n.value)]


def pick(curves, point, n=48, ratio=AMBIGUITY_RATIO):
    """The `index` of the edge nearest `point`. Raises when the pick is AMBIGUOUS."""
    pick_fn = _binding()[4]
    args, _count, _keep = _pack_batch(curves)
    _pt_b, pt_p = _f64((point[0], point[1], point[2]))
    out, r = _Outcome(), float(ratio)
    if not math.isfinite(r) or r < 1.0:
        raise EdgePickError(f"invalid ambiguity ratio {ratio!r}")
    code = pick_fn(*args, pt_p, r, ctypes.byref(out))
    if code == 0:
        return int(out.best_index)
    if code == 1:
        raise EdgePickError("this object has no edges to pick from")
    if code == 2:
        raise EdgePickError(
            f"the point lies on {out.on_edge_count} edges at once (it is a vertex or a seam) -- "
            f"edges {out.best_index} ({out.best_distance:.6g} away) and "
            f"{out.second_index} ({out.second_distance:.6g} away) both pass through it; "
            f"pick nearer the middle of the edge you mean")
    if code == 3:
        raise EdgePickError(
            f"the point is ambiguous between edge {out.best_index} ({out.best_distance:.6g} away) "
            f"and edge {out.second_index} ({out.second_distance:.6g} away); "
            f"pick nearer the middle of the edge you mean")
    raise EdgePickError(f"native edge pick failed (code {code})")


def pick_all(curves, points, n=48, ratio=AMBIGUITY_RATIO):
    """Indices for several points, de-duplicated and sorted."""
    return sorted({pick(curves, p, n, ratio) for p in points})


def _reset_for_tests():
    global _cache
    with _lock:
        _cache = None
