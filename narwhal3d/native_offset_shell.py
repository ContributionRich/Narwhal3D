"""Required Rust-backed validation and signed-distance helpers for
``OffsetSrf ThroughPoint`` and ``Shell EditThickness``.

Python owns only host geometry queries (``rhino3dm.NurbsSurface`` closest-point
and normal evaluation, OCCT ``from_recipe`` replay) and command/Undo
orchestration. Signed normal projection, tolerance refusal, shell thickness
validation, and shell-recipe editability checks run in ``narwhal_pure_core``
with no Python fallback.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_REMOVE_FACES = 65_536
_I64_MIN = -(1 << 63)
_I64_MAX = (1 << 63) - 1
_SENTINEL_U32 = 0xA5A55A5A
_SENTINEL_LEN = 0xDEAD_BEEF
_SENTINEL_F64 = -9.87654321e100

_F64P = ctypes.POINTER(ctypes.c_double)
_I64P = ctypes.POINTER(ctypes.c_int64)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_U8P = ctypes.POINTER(ctypes.c_uint8)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)
_SENTINEL_U8 = 0xA5

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeOffsetShellError(RuntimeError):
    """Required native OffsetSrf/Shell support is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeOffsetShellError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeOffsetShellError(
                    f"OffsetSrf/Shell native ABI mismatch: {path}"
                )

            fn_tp = lib.narwhal_pure_core_through_point_distance_v1
            fn_tp.argtypes = [_F64P, _F64P, _F64P, ctypes.c_double, _F64P]
            fn_tp.restype = ctypes.c_int32

            fn_th = lib.narwhal_pure_core_validate_shell_thickness_v1
            fn_th.argtypes = [ctypes.c_double, ctypes.c_double, _F64P]
            fn_th.restype = ctypes.c_int32

            fn_se = lib.narwhal_pure_core_validate_shell_edit_v1
            fn_se.argtypes = [
                ctypes.c_uint8,
                ctypes.c_uint8,
                _I64P,
                ctypes.c_size_t,
                ctypes.c_double,
                ctypes.c_double,
                _U32P,
                ctypes.c_size_t,
                _SIZEP,
                _F64P,
            ]
            fn_se.restype = ctypes.c_int32

            fn_od = lib.narwhal_pure_core_offset_srf_distances_v1
            fn_od.argtypes = [
                ctypes.c_double,
                ctypes.c_uint8,
                ctypes.c_double,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            fn_od.restype = ctypes.c_int32

            fn_op = lib.narwhal_pure_core_plan_offset_polysurface_v1
            fn_op.argtypes = [
                ctypes.c_double,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_uint8,
                ctypes.c_double,
                _F64P,
                _U8P,
                _U8P,
            ]
            fn_op.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeOffsetShellError(
                f"required OffsetSrf/Shell native library missing or stale: {path}: {exc}"
            ) from exc
        fns = (fn_tp, fn_th, fn_se, fn_od, fn_op)
        _cache = (signature, fns, lib)
        return fns


def _pack_vec3(vec, label):
    try:
        vals = tuple(float(c) for c in vec)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"{label} must be a 3-D vector") from exc
    if len(vals) != 3:
        raise ValueError(f"{label} must have 3 coordinates")
    return (ctypes.c_double * 3)(vals[0], vals[1], vals[2])


def _pack_i64(values):
    if not values:
        return None, None
    if array.array("q").itemsize == 8:
        buf = array.array("q", values)
        view = (ctypes.c_int64 * len(buf)).from_buffer(buf)
        return buf, view
    view = (ctypes.c_int64 * len(values))(*values)
    return view, view


def _alloc_u32(capacity):
    if capacity == 0:
        return None, None
    if array.array("I").itemsize == 4:
        buf = array.array("I", [_SENTINEL_U32]) * capacity
        view = (ctypes.c_uint32 * capacity).from_buffer(buf)
        return buf, view
    buf = (ctypes.c_uint32 * capacity)(*([_SENTINEL_U32] * capacity))
    return buf, buf


def through_point_distance(point, foot, normal, tolerance=0.0):
    """Compute signed offset distance from ``foot`` to ``point`` along ``normal``
    in Rust pure_core, refusing degenerate normals and distances within ``tolerance``.
    """
    global _native_calls
    pt_arr = _pack_vec3(point, "point")
    ft_arr = _pack_vec3(foot, "foot")
    nm_arr = _pack_vec3(normal, "normal")
    try:
        tol = float(tolerance)
    except (TypeError, ValueError) as exc:
        raise ValueError("tolerance must be a finite non-negative number") from exc

    fn_tp, _, _, _, _ = _binding()
    out_dist = ctypes.c_double(_SENTINEL_F64)
    try:
        code = fn_tp(pt_arr, ft_arr, nm_arr, tol, ctypes.byref(out_dist))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeOffsetShellError(
            f"through_point_distance native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        if out_dist.value != _SENTINEL_F64:
            raise NativeOffsetShellError("through_point_distance native error wrote output")
        if code == 2:
            raise ValueError("the point lies on the surface, so the offset would be zero")
        if code == -2:
            raise ValueError("the surface normal at the closest point is degenerate")
        if code == -1:
            raise ValueError("invalid through-point coordinates or tolerance")
        raise NativeOffsetShellError(f"through_point_distance native protocol failure ({code})")

    val = float(out_dist.value)
    if not math.isfinite(val):
        raise NativeOffsetShellError("through_point_distance native returned non-finite distance")
    _native_calls += 1
    return val


def validate_shell_thickness(thickness, tolerance=0.0):
    """Validate a shell wall thickness in Rust pure_core."""
    global _native_calls
    if type(thickness) is bool:
        raise ValueError("the shell thickness must be positive")
    try:
        t = float(thickness)
    except (TypeError, ValueError) as exc:
        raise ValueError("the shell thickness must be positive") from exc
    try:
        tol = float(tolerance)
    except (TypeError, ValueError) as exc:
        raise ValueError("tolerance must be a finite non-negative number") from exc

    _, fn_th, _, _, _ = _binding()
    out_t = ctypes.c_double(_SENTINEL_F64)
    try:
        code = fn_th(t, tol, ctypes.byref(out_t))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeOffsetShellError(
            f"validate_shell_thickness native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        if out_t.value != _SENTINEL_F64:
            raise NativeOffsetShellError("validate_shell_thickness native error wrote output")
        if code == 4:
            raise ValueError("the shell thickness must be positive")
        if code == -1:
            raise ValueError("invalid shell thickness tolerance")
        raise NativeOffsetShellError(
            f"validate_shell_thickness native protocol failure ({code})"
        )

    val = float(out_t.value)
    if not (math.isfinite(val) and val > 0.0):
        raise NativeOffsetShellError("validate_shell_thickness native returned invalid value")
    _native_calls += 1
    return val


def validate_shell_edit(recipe, new_thickness):
    """Validate a durable ``shell`` recipe and new thickness in Rust pure_core.

    Returns ``(normalized_remove_faces, validated_thickness)`` on success, or
    raises ``ValueError`` with a clear user-facing refusal reason.
    """
    global _native_calls
    is_shell = isinstance(recipe, dict) and recipe.get("kind") == "shell"
    has_base = False
    raw_remove = []
    old_t = 0.0

    if is_shell:
        base = recipe.get("a")
        has_base = isinstance(base, dict) and bool(base.get("kind"))
        remove_field = recipe.get("remove")
        if isinstance(remove_field, (list, tuple)):
            if len(remove_field) > _MAX_REMOVE_FACES:
                raise ValueError("the shell recipe has too many removed faces")
            for item in remove_field:
                if type(item) is bool or not isinstance(item, int):
                    # Pass an invalid face id (0) so Rust refuses the malformed recipe.
                    raw_remove.append(0)
                elif _I64_MIN <= item <= _I64_MAX:
                    raw_remove.append(item)
                else:
                    raw_remove.append(0)
        try:
            old_raw = recipe.get("thickness")
            old_t = float("nan") if type(old_raw) is bool or old_raw is None else float(old_raw)
        except (TypeError, ValueError):
            old_t = float("nan")

    if type(new_thickness) is bool:
        new_t = float("nan")
    else:
        try:
            new_t = float(new_thickness)
        except (TypeError, ValueError):
            new_t = float("nan")

    _, _, fn_se, _, _ = _binding()
    _in_owner, in_ptr = _pack_i64(raw_remove)
    capacity = len(raw_remove)
    out_buf, out_ptr = _alloc_u32(capacity)
    out_len = ctypes.c_size_t(_SENTINEL_LEN)
    out_t = ctypes.c_double(_SENTINEL_F64)

    try:
        code = fn_se(
            1 if is_shell else 0,
            1 if has_base else 0,
            in_ptr,
            len(raw_remove),
            old_t,
            new_t,
            out_ptr,
            capacity,
            ctypes.byref(out_len),
            ctypes.byref(out_t),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeOffsetShellError(
            f"validate_shell_edit native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
            raise NativeOffsetShellError("validate_shell_edit native error wrote face buffer")
        if out_t.value != _SENTINEL_F64:
            raise NativeOffsetShellError("validate_shell_edit native error wrote thickness")
        if code != 1 and out_len.value != _SENTINEL_LEN:
            raise NativeOffsetShellError("validate_shell_edit native error wrote output length")
        if code == 2:
            raise ValueError("that object was not created by Shell (no shell recipe)")
        if code == 3:
            raise ValueError("the shell recipe is incomplete or invalid")
        if code == 4:
            raise ValueError("the shell thickness must be positive")
        raise NativeOffsetShellError(f"validate_shell_edit native protocol failure ({code})")

    count = out_len.value
    if not 1 <= count <= capacity:
        raise NativeOffsetShellError(
            f"validate_shell_edit native returned out-of-range face count: {count}"
        )
    faces = tuple(int(out_buf[i]) for i in range(count))
    previous = 0
    for f in faces:
        if not f > previous:
            raise NativeOffsetShellError(
                "validate_shell_edit native returned invalid or unsorted face indices"
            )
        previous = f
    val = float(out_t.value)
    if not (math.isfinite(val) and val > 0.0):
        raise NativeOffsetShellError("validate_shell_edit native returned invalid thickness")
    _native_calls += 1
    return faces, val

def offset_srf_distances(distance, both_sides=False, tolerance=0.0):
    """Plan ordered signed offset distances for ``OffsetSrf`` in Rust pure_core."""
    global _native_calls
    if type(distance) is bool:
        raise ValueError("invalid offset distance")
    try:
        d = float(distance)
    except (TypeError, ValueError) as exc:
        raise ValueError("invalid offset distance") from exc
    try:
        tol = float(tolerance)
    except (TypeError, ValueError) as exc:
        raise ValueError("tolerance must be a finite non-negative number") from exc

    _, _, _, fn_od, _ = _binding()
    out_buf = (ctypes.c_double * 2)(_SENTINEL_F64, _SENTINEL_F64)
    out_len = ctypes.c_size_t(_SENTINEL_LEN)
    try:
        code = fn_od(d, 1 if both_sides else 0, tol, out_buf, 2, ctypes.byref(out_len))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeOffsetShellError(
            f"offset_srf_distances native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        if any(out_buf[i] != _SENTINEL_F64 for i in range(2)):
            raise NativeOffsetShellError("offset_srf_distances native error wrote output")
        if code != 1 and out_len.value != _SENTINEL_LEN:
            raise NativeOffsetShellError("offset_srf_distances native error wrote output length")
        if code == 2:
            raise ValueError("the offset distance must not be zero")
        if code == -1:
            raise ValueError("invalid offset distance or tolerance")
        raise NativeOffsetShellError(f"offset_srf_distances native protocol failure ({code})")

    count = out_len.value
    if count not in (1, 2):
        raise NativeOffsetShellError(f"offset_srf_distances native returned invalid count: {count}")
    vals = tuple(float(out_buf[i]) for i in range(count))
    if not all(math.isfinite(v) for v in vals):
        raise NativeOffsetShellError("offset_srf_distances native returned non-finite distance")
    _native_calls += 1
    return vals


def plan_offset_polysurface(
    distance,
    *,
    solid=False,
    corner="Sharp",
    is_closed_input=True,
    tolerance=0.0,
):
    """Validate and plan an exact polysurface/solid ``OffsetSrf`` in Rust pure_core.

    Returns ``(validated_distance, thickening, expect_closed)`` or raises
    ``ValueError`` with a named refusal reason.
    """
    global _native_calls
    if type(distance) is bool:
        raise ValueError("the offset distance must be a finite number")
    try:
        dist = float(distance)
    except (TypeError, ValueError) as exc:
        raise ValueError("the offset distance must be a finite number") from exc
    try:
        tol = float(tolerance)
    except (TypeError, ValueError) as exc:
        raise ValueError("tolerance must be a finite non-negative number") from exc
    corner_name = str(corner)
    corner_sharp = 1 if corner_name == "Sharp" else 0

    _, _, _, _, fn_op = _binding()
    out_d = ctypes.c_double(_SENTINEL_F64)
    out_th = ctypes.c_uint8(_SENTINEL_U8)
    out_cl = ctypes.c_uint8(_SENTINEL_U8)
    try:
        code = fn_op(
            dist,
            1 if solid else 0,
            corner_sharp,
            1 if is_closed_input else 0,
            tol,
            ctypes.byref(out_d),
            ctypes.byref(out_th),
            ctypes.byref(out_cl),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeOffsetShellError(
            f"plan_offset_polysurface native ABI call failed: {exc}"
        ) from exc

    if code != 0:
        if out_d.value != _SENTINEL_F64 or out_th.value != _SENTINEL_U8 or out_cl.value != _SENTINEL_U8:
            raise NativeOffsetShellError("plan_offset_polysurface native error wrote output")
        if code == 2:
            raise ValueError("the offset distance must not be zero")
        if code == 5:
            raise ValueError(f"Corner={corner_name} is not implemented yet")
        if code == -1:
            raise ValueError("invalid offset distance or tolerance")
        raise NativeOffsetShellError(f"plan_offset_polysurface native protocol failure ({code})")

    val = float(out_d.value)
    if not math.isfinite(val) or out_th.value > 1 or out_cl.value > 1:
        raise NativeOffsetShellError("plan_offset_polysurface native returned invalid plan")
    _native_calls += 1
    return val, bool(out_th.value), bool(out_cl.value)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
