"""Required Rust-backed direction logic for ``MatchCrvDir`` and ``Dir``.

Python only marshals sampled points through ctypes to ``narwhal_pure_core`` and validates
the reply; the comparison (chord, mid tangent, closed-loop orientation), ``Dir``'s sample
parameters, arrow glyphs and hover pick are Rust's. There is no Python fallback.
"""
from __future__ import annotations

import array
import ctypes
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_DP = ctypes.POINTER(ctypes.c_double)
_U8P = ctypes.POINTER(ctypes.c_uint8)

_lock = threading.Lock()
_cache = None

# The refusals Rust returns, as the text a user sees (after "<name>: ").
_REFUSALS = {
    -2: "an open curve cannot be matched with a closed curve",
    -3: "is closed but has no usable plane to compare orientation in",
    -4: "the curve to match is closed but has no usable plane to compare orientation in",
    -5: "has no direction (its start and end coincide and so does its middle)",
}


class NativeCurveDirectionUnavailable(RuntimeError):
    """The required native library is missing, stale, or broke its contract."""


class CurveDirectionRefused(ValueError):
    """Rust refused to compare the two curves; the message says why."""

    def __init__(self, code):
        self.code = code
        super().__init__(_REFUSALS[code])


def _binding():
    global _cache
    explicit = os.environ.get(_ENV_PATH)
    if explicit == "":
        raise NativeCurveDirectionUnavailable(
            "NARWHAL_PURE_CORE is set to an empty string; refusing to fall back")
    signature = explicit or None
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    name = {"win32": "narwhal_pure_core.dll"}.get(
        sys.platform, "libnarwhal_pure_core.so")
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / name
    with _lock:
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeCurveDirectionUnavailable(f"MatchCrvDir native ABI mismatch: {path}")
            fn = lib.narwhal_pure_core_curve_direction_match_v1
            fn.argtypes = [ctypes.c_uint8, _DP, ctypes.c_size_t,
                           ctypes.c_uint8, _DP, ctypes.c_size_t, _U8P]
            fn.restype = ctypes.c_int32
            fractions = lib.narwhal_pure_core_direction_fractions_v1
            fractions.argtypes, fractions.restype = [ctypes.c_size_t, _DP], ctypes.c_int32
            arrows = lib.narwhal_pure_core_direction_arrows_v1
            arrows.argtypes = [_DP, _DP, ctypes.c_size_t, _DP, ctypes.c_size_t,
                               ctypes.c_double, _DP, _U8P]
            arrows.restype = ctypes.c_int32
            hover = lib.narwhal_pure_core_direction_hover_v1
            hover.argtypes = [_DP, ctypes.c_size_t, _DP, ctypes.c_double,
                              ctypes.POINTER(ctypes.c_uint64)]
            hover.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeCurveDirectionUnavailable(
                f"required MatchCrvDir native library missing or stale: {path}: {exc}") from exc
        _cache = (signature, fn, {"fractions": fractions, "arrows": arrows, "hover": hover})
        return fn


def _pack(points):
    flat = array.array("d", (float(c) for p in points for c in p))
    return (ctypes.c_double * len(flat)).from_buffer(flat), flat


def must_reverse(reference_closed, reference_points, target_closed, target_points):
    """True when the target must be reversed to match the reference's direction.

    Raises :class:`CurveDirectionRefused` for a pair Rust will not compare.
    """
    fn = _binding()
    ref_view, ref_keep = _pack(reference_points)
    tgt_view, tgt_keep = _pack(target_points)
    out = ctypes.c_uint8(0xA5)
    try:
        code = fn(1 if reference_closed else 0, ref_view, len(reference_points),
                  1 if target_closed else 0, tgt_view, len(target_points), ctypes.byref(out))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeCurveDirectionUnavailable(f"MatchCrvDir native ABI call failed: {exc}") from exc
    del ref_keep, tgt_keep
    if code == 0:
        if out.value not in (0, 1):
            raise NativeCurveDirectionUnavailable("MatchCrvDir native returned an invalid decision")
        return bool(out.value)
    if code in _REFUSALS:
        raise CurveDirectionRefused(code)
    raise NativeCurveDirectionUnavailable(f"MatchCrvDir native protocol failure ({code})")


# ---------------------------------------------------------------------------------------
# `Dir` display (direction_arrows.rs). Display wires only -- never document geometry.

#: Points in one arrow polyline (base, tip, four barbs returning to the tip).
ARROW_POINTS = 10
_NO_SAMPLE = 2 ** 64 - 1


def _dir_fn(name):
    _binding()
    return _cache[2][name]


def sample_fractions(count):
    """``count`` cell-centre fractions of a unit domain (where Dir evaluates arrows)."""
    out = (ctypes.c_double * int(count))()
    try:
        code = _dir_fn("fractions")(int(count), out)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeCurveDirectionUnavailable(f"Dir native ABI call failed: {exc}") from exc
    if code != 0:
        raise NativeCurveDirectionUnavailable(f"Dir native fractions refused ({code})")
    return list(out)


def arrow_polylines(points, directions, extent_points, length_fraction):
    """One arrow polyline (or None where the direction vanished) per ``(point, direction)``,
    sized as ``length_fraction`` of the extent of ``extent_points``. Raises ``ValueError``
    when the object has no extent."""
    if not points:
        return []
    pv, pk = _pack(points)
    dv, dk = _pack(directions)
    ev, ek = _pack(extent_points)
    out = (ctypes.c_double * (len(points) * 3 * ARROW_POINTS))()
    valid = (ctypes.c_uint8 * len(points))()
    try:
        code = _dir_fn("arrows")(pv, dv, len(points), ev, len(extent_points),
                                 float(length_fraction), out, valid)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeCurveDirectionUnavailable(f"Dir native ABI call failed: {exc}") from exc
    del pk, dk, ek
    if code == -2:
        raise ValueError("has no extent to show a direction on")
    if code != 0:
        raise NativeCurveDirectionUnavailable(f"Dir native arrows refused ({code})")
    lines = []
    for i in range(len(points)):
        if valid[i] not in (0, 1):
            raise NativeCurveDirectionUnavailable("Dir native returned an invalid arrow flag")
        if not valid[i]:
            lines.append(None)
            continue
        base = i * 3 * ARROW_POINTS
        lines.append([(out[base + 3 * j], out[base + 3 * j + 1], out[base + 3 * j + 2])
                      for j in range(ARROW_POINTS)])
    return lines


def hover_sample(points, cursor, reach_fraction):
    """Index of the sample nearest ``cursor`` within reach, else None."""
    if not points:
        return None
    pv, pk = _pack(points)
    cv, ck = _pack([cursor])
    idx = ctypes.c_uint64(0)
    try:
        code = _dir_fn("hover")(pv, len(points), cv, float(reach_fraction), ctypes.byref(idx))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeCurveDirectionUnavailable(f"Dir native ABI call failed: {exc}") from exc
    del pk, ck
    if code != 0:
        raise NativeCurveDirectionUnavailable(f"Dir native hover refused ({code})")
    if idx.value == _NO_SAMPLE:
        return None
    if idx.value >= len(points):
        raise NativeCurveDirectionUnavailable("Dir native returned an invalid sample index")
    return int(idx.value)
