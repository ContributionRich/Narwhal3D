"""Required planar-loop Rust boundary; Python only marshals buffers and indices.

Used by existing planar display, hit-test and cap callers. No geometry operation,
triangulation engine, alternate library search or Python replay lives here.
"""
from __future__ import annotations

import array
import ctypes
import itertools
import math
import os
from pathlib import Path
import sys
import threading

_MAX_POINTS = 1 << 20
_UNWRITTEN = (1 << 64) - 1
_lock = threading.Lock()
_cache = None
_plane_cache = None
_native_calls = 0
_native_area_calls = 0
_native_plane_basis_calls = 0
_native_project_calls = 0


class NativeTessellateError(RuntimeError):
    """Required native support is missing/stale or violates its protocol."""


class TessellationInputError(ValueError):
    """Input cannot cross the bounded binary64 planar-loop boundary."""


def _library_name():
    return ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")


def _ear_clip_binding():
    global _cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        path = (Path(key).expanduser() if key != "<packaged>" else
                Path(__file__).resolve().parent / "native" / _library_name())
        try:
            library = ctypes.CDLL(str(path))
            version = library.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeTessellateError(f"required ear clip core ABI mismatch: {path}")
            dp, up = ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_uint64)
            clip = library.narwhal_pure_core_ear_clip_display
            clip.argtypes, clip.restype = [dp, ctypes.c_size_t, up, ctypes.c_size_t, up], ctypes.c_int32
            area = library.narwhal_pure_core_earclip_signed_area_v1
            area.argtypes, area.restype = [dp, ctypes.c_size_t, dp, up], ctypes.c_int32
        except (OSError, AttributeError) as error:
            raise NativeTessellateError(f"required ear clip native library missing or stale: {path}: {error}") from error
        binding = library, clip, area
        _cache = key, binding
        return binding


def require_support():
    """Resolve both required helpers and core ABI 1, even for an empty loop."""
    _ear_clip_binding()
    return True


def _pack(poly):
    n = len(poly)
    if n > _MAX_POINTS:
        raise TessellationInputError("ear clip point count exceeds 1048576")
    try:
        # Pair unpacking rejects mixed row arities. islice also bounds work when
        # a hostile container reports a smaller length than its actual stream.
        values = array.array("d", [v for x, y in itertools.islice(poly, n + 1) for v in (x, y)])
    except (TypeError, ValueError, OverflowError) as error:
        raise TessellationInputError(f"ear clip needs binary64 xy pairs: {error}") from error
    if len(values) != 2 * n:
        raise TessellationInputError("ear clip point count changed during packing")
    view = (ctypes.c_double * len(values)).from_buffer(values)
    return n, values, view


def _call(function, *args):
    try:
        code = function(*args)
    except Exception as error:
        raise NativeTessellateError(f"required ear clip ABI call failed: {error}") from error
    if code == -2:
        raise TessellationInputError("ear clip rejected nonfinite input or point limit")
    if code != 0:
        raise NativeTessellateError(f"required ear clip ABI refused a valid host span ({code})")


def ear_clip(poly):
    """Return exact ordered triples, including legitimate empty/partial results."""
    global _native_calls
    _library, clip, _area = _ear_clip_binding()
    n, owned, points = _pack(poly)
    capacity = 3 * max(0, n - 2)
    output = array.array("Q", [_UNWRITTEN]) * capacity
    view = (ctypes.c_uint64 * capacity).from_buffer(output)
    count = ctypes.c_uint64(_UNWRITTEN)
    _call(clip, points, n, view, capacity, ctypes.byref(count))
    if count.value > max(0, n - 2):
        raise NativeTessellateError("required ear clip returned an unwritten/invalid triangle count")
    used = 3 * count.value
    triples = list(zip(output[0:used:3], output[1:used:3], output[2:used:3]))
    if any(i >= n or j >= n or k >= n or i == j or j == k or i == k for i, j, k in triples):
        raise NativeTessellateError("required ear clip returned an invalid vertex index/triple")
    _native_calls += 1
    return triples


def signed_area(poly):
    """Original shoelace value, including its IEEE overflow/nonfinite results."""
    global _native_area_calls
    _library, _clip, area = _ear_clip_binding()
    n, owned, points = _pack(poly)
    output, count = ctypes.c_double(), ctypes.c_uint64(_UNWRITTEN)
    _call(area, points, n, ctypes.byref(output), ctypes.byref(count))
    if count.value != 1:
        raise NativeTessellateError("required signed area returned an unwritten/invalid value count")
    _native_area_calls += 1
    return output.value


def _plane_loop_binding():
    global _plane_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _plane_cache is not None and _plane_cache[0] == key:
        return _plane_cache[1]
    with _lock:
        if _plane_cache is not None and _plane_cache[0] == key:
            return _plane_cache[1]
        path = (Path(key).expanduser() if key != "<packaged>" else
                Path(__file__).resolve().parent / "native" / _library_name())
        try:
            library = ctypes.CDLL(str(path))
            version = library.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeTessellateError(f"required plane loop core ABI mismatch: {path}")
            dp, up = ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_uint64)
            basis = library.narwhal_pure_core_display_plane_basis_v1
            basis.argtypes, basis.restype = [dp, dp, up], ctypes.c_int32
            project = library.narwhal_pure_core_display_project_to_plane_v1
            project.argtypes = [dp, ctypes.c_size_t, dp, dp, dp, dp, ctypes.c_size_t, up]
            project.restype = ctypes.c_int32
        except (OSError, AttributeError) as error:
            raise NativeTessellateError(
                f"required plane loop native library missing or stale: {path}: {error}"
            ) from error
        binding = library, basis, project
        _plane_cache = key, binding
        return binding


def _pack_vec3(vec, label):
    try:
        x, y, z = vec
        return (ctypes.c_double * 3)(float(x), float(y), float(z))
    except (TypeError, ValueError, OverflowError) as error:
        raise TessellationInputError(f"{label} needs binary64 xyz triple: {error}") from error


def _pack_points3d(points3d):
    try:
        n = len(points3d)
    except TypeError as error:
        raise TessellationInputError(f"project_to_plane needs sized xyz sequence: {error}") from error
    if n > _MAX_POINTS:
        raise TessellationInputError("project_to_plane point count exceeds 1048576")
    try:
        values = array.array(
            "d",
            [v for x, y, z in itertools.islice(points3d, n + 1) for v in (x, y, z)],
        )
    except (TypeError, ValueError, OverflowError) as error:
        raise TessellationInputError(f"project_to_plane needs binary64 xyz triples: {error}") from error
    if len(values) != 3 * n:
        raise TessellationInputError("project_to_plane point count changed during packing")
    view = (ctypes.c_double * len(values)).from_buffer(values)
    return n, values, view


def plane_basis(normal):
    """Display-only orthonormal basis (u, v) from required Rust support."""
    global _native_plane_basis_calls
    _library, basis, _project = _plane_loop_binding()
    n_vec = _pack_vec3(normal, "plane_basis normal")
    out = (ctypes.c_double * 6)()
    count = ctypes.c_uint64(_UNWRITTEN)
    _call(basis, n_vec, out, ctypes.byref(count))
    if count.value != 6 or not all(math.isfinite(out[i]) for i in range(6)):
        raise NativeTessellateError("required plane_basis returned an unwritten/invalid basis")
    _native_plane_basis_calls += 1
    return (out[0], out[1], out[2]), (out[3], out[4], out[5])


def project_to_plane(points3d, origin, u_axis, v_axis):
    """Bulk 3-D to in-plane (u, v) display projection from required Rust support."""
    global _native_project_calls
    _library, _basis, project = _plane_loop_binding()
    o_vec = _pack_vec3(origin, "project_to_plane origin")
    u_vec = _pack_vec3(u_axis, "project_to_plane u_axis")
    v_vec = _pack_vec3(v_axis, "project_to_plane v_axis")
    n, owned, pts_view = _pack_points3d(points3d)
    capacity = 2 * n
    output = array.array("d", [math.nan]) * capacity
    out_view = (ctypes.c_double * capacity).from_buffer(output)
    count = ctypes.c_uint64(_UNWRITTEN)
    _call(project, pts_view, n, o_vec, u_vec, v_vec, out_view, capacity, ctypes.byref(count))
    if count.value != n or not all(math.isfinite(v) for v in output):
        raise NativeTessellateError("required project_to_plane returned an unwritten/invalid result")
    _native_project_calls += 1
    return list(zip(output[0::2], output[1::2]))


def _reset_for_tests():
    global _cache, _plane_cache, _native_calls, _native_area_calls
    global _native_plane_basis_calls, _native_project_calls
    global _piece_needs_cache, _native_piece_needs_calls, _native_piece_segments_calls
    with _lock:
        _cache, _plane_cache = None, None
        _native_calls, _native_area_calls = 0, 0
        _native_plane_basis_calls, _native_project_calls = 0, 0
        _piece_needs_cache, _native_piece_needs_calls, _native_piece_segments_calls = None, 0, 0


_MAX_PIECE_SEGMENTS = 1 << 20
_DEFAULT_MAX_ANGLE_DEG = 5.0
_DEFAULT_MIN_CHORD_FACTOR = 4.0
_piece_needs_cache = None
_native_piece_needs_calls = 0
_native_piece_segments_calls = 0


def _piece_needs_binding():
    global _piece_needs_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _piece_needs_cache is not None and _piece_needs_cache[0] == key:
        return _piece_needs_cache[1]
    with _lock:
        if _piece_needs_cache is not None and _piece_needs_cache[0] == key:
            return _piece_needs_cache[1]
        path = (Path(key).expanduser() if key != "<packaged>" else
                Path(__file__).resolve().parent / "native" / _library_name())
        try:
            library = ctypes.CDLL(str(path))
            version = library.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeTessellateError(f"required display piece-needs core ABI mismatch: {path}")
            dp = ctypes.POINTER(ctypes.c_double)
            up = ctypes.POINTER(ctypes.c_uint64)
            sz, d = ctypes.c_size_t, ctypes.c_double
            needs_fn = library.narwhal_pure_core_display_piece_needs_v1
            needs_fn.argtypes = [dp, sz, dp, sz, d, d, d, dp, sz, up]
            needs_fn.restype = ctypes.c_int32
            seg_fn = library.narwhal_pure_core_display_piece_segments_v1
            seg_fn.argtypes = [dp, sz, dp, sz, d, d, d, sz, up]
            seg_fn.restype = ctypes.c_int32
        except (OSError, AttributeError) as error:
            raise NativeTessellateError(
                f"required display piece-needs native library missing or stale: {path}: {error}"
            ) from error
        binding = library, needs_fn, seg_fn
        _piece_needs_cache = key, binding
        return binding


def _pack_points3(seq, label):
    try:
        n = len(seq)
    except TypeError as error:
        raise TessellationInputError(f"{label} must be a sized sequence: {error}") from error
    if n > _MAX_POINTS:
        raise TessellationInputError(f"{label} point count exceeds {_MAX_POINTS}")
    try:
        values = array.array("d", [v for x, y, z in itertools.islice(seq, n + 1) for v in (x, y, z)])
    except (TypeError, ValueError, OverflowError) as error:
        raise TessellationInputError(f"{label} needs binary64 xyz triples: {error}") from error
    if len(values) != 3 * n:
        raise TessellationInputError(f"{label} point count changed during packing")
    view = (ctypes.c_double * len(values)).from_buffer(values)
    return n, values, view


def _as_float(value, label):
    if isinstance(value, bool):
        raise TessellationInputError(f"{label} must be a finite float")
    try:
        out = float(value)
    except (TypeError, ValueError, OverflowError) as error:
        raise TessellationInputError(f"{label} must be a finite float: {error}") from error
    if not math.isfinite(out):
        raise TessellationInputError(f"{label} must be finite")
    return out


def piece_needs(points, tangents, tolerance, max_angle_deg=None, angle_min_chord_factor=None):
    """Per-interval probe demand computed by required Rust support."""
    global _native_piece_needs_calls
    _library, needs_fn, _seg_fn = _piece_needs_binding()
    n_pts, _p_owned, p_view = _pack_points3(points, "piece_needs points")
    n_tans, _t_owned, t_view = _pack_points3(tangents, "piece_needs tangents")
    if n_pts != n_tans:
        raise TessellationInputError(
            f"piece_needs length mismatch: {n_pts} points vs {n_tans} tangents"
        )
    tol = _as_float(tolerance, "tolerance")
    angle = _as_float(_DEFAULT_MAX_ANGLE_DEG if max_angle_deg is None else max_angle_deg, "max_angle_deg")
    factor = _as_float(
        _DEFAULT_MIN_CHORD_FACTOR if angle_min_chord_factor is None else angle_min_chord_factor,
        "angle_min_chord_factor",
    )
    max_needed = max(0, n_pts - 1)
    capacity = max_needed
    output = array.array("d", [math.nan]) * capacity
    out_view = (ctypes.c_double * capacity).from_buffer(output)
    out_len = ctypes.c_uint64(_UNWRITTEN)
    try:
        code = needs_fn(p_view, n_pts, t_view, n_tans, tol, angle, factor, out_view, capacity, ctypes.byref(out_len))
    except Exception as error:
        raise NativeTessellateError(f"required piece_needs ABI call failed: {error}") from error
    if code == -3:
        required = out_len.value
        if required > max_needed:
            raise NativeTessellateError("required piece_needs requested size exceeding bounded maximum")
        output = array.array("d", [math.nan]) * required
        out_view = (ctypes.c_double * required).from_buffer(output)
        out_len = ctypes.c_uint64(_UNWRITTEN)
        try:
            code = needs_fn(p_view, n_pts, t_view, n_tans, tol, angle, factor, out_view, required, ctypes.byref(out_len))
        except Exception as error:
            raise NativeTessellateError(f"required piece_needs ABI call failed: {error}") from error
    if code == -2:
        raise TessellationInputError("piece_needs rejected invalid or nonfinite input")
    if code != 0:
        raise NativeTessellateError(f"required piece_needs ABI refused a valid host span ({code})")
    if out_len.value != max_needed:
        raise NativeTessellateError("required piece_needs returned an unwritten/invalid length")
    result = output.tolist()
    if not all(math.isfinite(v) for v in result):
        raise NativeTessellateError("required piece_needs returned a nonfinite demand value")
    _native_piece_needs_calls += 1
    return result


def piece_segments_for(points, tangents, tolerance, max_angle_deg=None, maximum=1024):
    """Adaptive piece segment count computed by required Rust support."""
    global _native_piece_segments_calls
    _library, _needs_fn, seg_fn = _piece_needs_binding()
    n_pts, _p_owned, p_view = _pack_points3(points, "piece_segments_for points")
    n_tans, _t_owned, t_view = _pack_points3(tangents, "piece_segments_for tangents")
    if n_pts != n_tans:
        raise TessellationInputError(
            f"piece_segments_for length mismatch: {n_pts} points vs {n_tans} tangents"
        )
    tol = _as_float(tolerance, "tolerance")
    angle = _as_float(_DEFAULT_MAX_ANGLE_DEG if max_angle_deg is None else max_angle_deg, "max_angle_deg")
    if isinstance(maximum, bool):
        raise TessellationInputError("piece_segments_for maximum must be an integer >= 1")
    try:
        max_val = int(maximum)
    except (TypeError, ValueError, OverflowError) as error:
        raise TessellationInputError(f"piece_segments_for maximum must be an integer: {error}") from error
    if max_val < 1 or max_val > _MAX_PIECE_SEGMENTS:
        raise TessellationInputError(f"piece_segments_for maximum must be in 1..={_MAX_PIECE_SEGMENTS}")
    out_seg = ctypes.c_uint64(_UNWRITTEN)
    try:
        code = seg_fn(
            p_view, n_pts, t_view, n_tans, tol, angle, _DEFAULT_MIN_CHORD_FACTOR, max_val, ctypes.byref(out_seg)
        )
    except Exception as error:
        raise NativeTessellateError(f"required piece_segments_for ABI call failed: {error}") from error
    if code == -2:
        raise TessellationInputError("piece_segments_for rejected invalid or nonfinite input")
    if code != 0:
        raise NativeTessellateError(f"required piece_segments_for ABI refused a valid host span ({code})")
    if out_seg.value < 1 or out_seg.value > max_val:
        raise NativeTessellateError("required piece_segments_for returned an unwritten/invalid segment count")
    _native_piece_segments_calls += 1
    return int(out_seg.value)
