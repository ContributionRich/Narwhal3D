"""ctypes adapter for the Rust CageEdit volume (``native/pure_core/src/cage.rs``).

There is deliberately no Python copy of the deformation: CageEdit is Rust-only, and it
reports that it is unavailable when the pure core cannot be loaded.
"""
from __future__ import annotations

import array
import ctypes
import math
import operator

from . import native_surface


def _bind():
    lib = native_surface._lib()
    if lib is None:
        return None
    try:
        rest = lib.narwhal_pure_core_cage_rest_points
        deform = lib.narwhal_pure_core_cage_deform
    except AttributeError:
        return None
    d = ctypes.POINTER(ctypes.c_double)
    u = ctypes.POINTER(ctypes.c_uint64)
    rest.argtypes = [d, u, d, ctypes.c_size_t]
    rest.restype = ctypes.c_int64
    deform.argtypes = [d, u, d, d, ctypes.c_size_t, d]
    deform.restype = ctypes.c_int64
    return rest, deform


def available():
    return _bind() is not None


# Mirror the ABI's bounds BEFORE allocating caller-owned buffers. Geometry validation
# remains in Rust; Python must establish the sizes of the memory Rust may read.
_MAX_COUNT = 64
_MAX_POINTS = 10_000_000
_INPUT_ERRORS = (TypeError, ValueError, OverflowError, LookupError)


def _xyz(point):
    if isinstance(point, (str, bytes)) or len(point) != 3:
        raise ValueError("expected an xyz triple")
    xyz = tuple(float(point[i]) for i in range(3))
    if not all(math.isfinite(c) for c in xyz):
        raise ValueError("expected finite coordinates")
    return xyz


def _frame(origin, axes, degrees, counts):
    try:
        if len(axes) != 3 or len(degrees) != 3 or len(counts) != 3:
            return None
        deg = tuple(operator.index(degrees[i]) for i in range(3))
        cnt = tuple(operator.index(counts[i]) for i in range(3))
        if any(not 1 <= n <= _MAX_COUNT or not 0 <= d < n for d, n in zip(deg, cnt)):
            return None
        f = array.array("d", [*_xyz(origin), *_xyz(axes[0]),
                              *_xyz(axes[1]), *_xyz(axes[2])])
        s = array.array("Q", [*deg, *cnt])
    except _INPUT_ERRORS:
        return None
    return (f, (ctypes.c_double * 12).from_buffer(f),
            s, (ctypes.c_uint64 * 6).from_buffer(s))


def _triples(flat):
    """``(x, y, z)`` tuples of a flat array, in order."""
    it = iter(flat)
    return list(zip(it, it, it))


def rest_points(origin, axes, degrees, counts):
    """The undeformed lattice as a list of xyz tuples, or None when unavailable/invalid."""
    bound = _bind()
    if bound is None:
        return None
    frame = _frame(origin, axes, degrees, counts)
    if frame is None:
        return None
    keep_f, f, keep_s, s = frame
    total = keep_s[3] * keep_s[4] * keep_s[5]
    out = array.array("d", [0.0]) * (3 * total)
    n = bound[0](f, s, (ctypes.c_double * len(out)).from_buffer(out), len(out))
    if n != total:
        return None
    return _triples(out)


def deform(origin, axes, degrees, counts, lattice, points):
    """Deformed copies of `points` through `lattice`, or None when unavailable/invalid."""
    bound = _bind()
    if bound is None:
        return None
    frame = _frame(origin, axes, degrees, counts)
    if frame is None:
        return None
    keep_f, f, keep_s, s = frame
    total = keep_s[3] * keep_s[4] * keep_s[5]
    try:
        count = len(points)
        if len(lattice) != total or count > _MAX_POINTS:
            return None
        cage = array.array("d", (c for p in lattice for c in _xyz(p)))
        pts = array.array("d", (c for p in points for c in _xyz(p)))
    except _INPUT_ERRORS:
        return None
    if len(cage) != 3 * total or len(pts) != 3 * count:
        return None
    if count == 0:
        return []
    out = array.array("d", [0.0]) * len(pts)
    inside = bound[1](f, s, (ctypes.c_double * len(cage)).from_buffer(cage),
                      (ctypes.c_double * len(pts)).from_buffer(pts), count,
                      (ctypes.c_double * len(out)).from_buffer(out))
    if inside < 0:
        return None
    return _triples(out)


_CONTROLLER_LINE = 1
_CONTROLLER_RECTANGLE = 2
_CONTROLLER_BOX = 3
_WORLD_TOP_AXES = ((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))


def _bind_controller():
    lib = native_surface._lib()
    if lib is None:
        return None
    try:
        fn = lib.narwhal_pure_core_cage_controller_frame
    except AttributeError:
        return None
    d = ctypes.POINTER(ctypes.c_double)
    u = ctypes.POINTER(ctypes.c_uint64)
    fn.argtypes = [
        ctypes.c_uint32,
        d,
        d,
        u,
        d,
        ctypes.c_size_t,
        u,
        ctypes.c_size_t,
    ]
    fn.restype = ctypes.c_int32
    return fn


def controller_available():
    return _bind_controller() is not None


def _controller_frame(kind, p0, p1, height, plane_axes, degrees, counts, active_dims):
    """Build ``(origin, axes, degrees, counts)`` via Rust, or None if unavailable/invalid."""
    fn = _bind_controller()
    if fn is None:
        return None
    try:
        if len(plane_axes) != 3 or len(degrees) != 3 or len(counts) != 3:
            return None
        deg = tuple(operator.index(degrees[i]) for i in range(3))
        cnt = tuple(operator.index(counts[i]) for i in range(3))
        for i in range(active_dims):
            if cnt[i] < 2 or cnt[i] > _MAX_COUNT or deg[i] < 1 or deg[i] >= _MAX_COUNT:
                return None
        for i in range(active_dims, 3):
            if cnt[i] < 1 or cnt[i] > _MAX_COUNT or deg[i] < 0 or deg[i] >= _MAX_COUNT:
                return None
        h = float(height)
        if not math.isfinite(h):
            return None
        spec = array.array("d", [*_xyz(p0), *_xyz(p1), h])
        plane = array.array("d", [*_xyz(plane_axes[0]), *_xyz(plane_axes[1]),
                                  *_xyz(plane_axes[2])])
        req_shape = array.array("Q", [*deg, *cnt])
    except _INPUT_ERRORS:
        return None
    out_f = array.array("d", [0.0]) * 12
    out_s = array.array("Q", [0]) * 6
    rc = fn(
        kind,
        (ctypes.c_double * 7).from_buffer(spec),
        (ctypes.c_double * 9).from_buffer(plane),
        (ctypes.c_uint64 * 6).from_buffer(req_shape),
        (ctypes.c_double * 12).from_buffer(out_f),
        12,
        (ctypes.c_uint64 * 6).from_buffer(out_s),
        6,
    )
    if rc != 0:
        return None
    origin = (out_f[0], out_f[1], out_f[2])
    axes = [
        [out_f[3], out_f[4], out_f[5]],
        [out_f[6], out_f[7], out_f[8]],
        [out_f[9], out_f[10], out_f[11]],
    ]
    out_deg = [int(out_s[0]), int(out_s[1]), int(out_s[2])]
    out_cnt = [int(out_s[3]), int(out_s[4]), int(out_s[5])]
    return origin, axes, out_deg, out_cnt


def line_frame(start, end, degree=3, count=4):
    return _controller_frame(
        _CONTROLLER_LINE, start, end, 0.0, _WORLD_TOP_AXES,
        (degree, 0, 0), (count, 1, 1), 1)


def rectangle_frame(corner1, corner2, plane_axes, degrees=(3, 3), counts=(4, 4)):
    return _controller_frame(
        _CONTROLLER_RECTANGLE, corner1, corner2, 0.0, plane_axes,
        (degrees[0], degrees[1], 0), (counts[0], counts[1], 1), 2)


def box_frame(corner1, corner2, height, plane_axes, degrees=(3, 3, 3), counts=(4, 4, 4)):
    return _controller_frame(
        _CONTROLLER_BOX, corner1, corner2, height, plane_axes, degrees, counts, 3)


def _bind_affine():
    lib = native_surface._lib()
    if lib is None:
        return None
    try:
        affine_fn = lib.narwhal_pure_core_cage_affine
        inside_fn = lib.narwhal_pure_core_cage_inside_count
    except AttributeError:
        return None
    d = ctypes.POINTER(ctypes.c_double)
    u = ctypes.POINTER(ctypes.c_uint64)
    affine_fn.argtypes = [d, u, d, d]
    affine_fn.restype = ctypes.c_int32
    inside_fn.argtypes = [d, u, d, ctypes.c_size_t]
    inside_fn.restype = ctypes.c_int64
    return affine_fn, inside_fn


def affine(origin, axes, degrees, counts, lattice):
    """The exact affine map (3 rows of 4) the cage applies inside its domain when the
    lattice move is affine; False when it is not; None when unavailable/invalid."""
    bound = _bind_affine()
    if bound is None:
        return None
    frame = _frame(origin, axes, degrees, counts)
    if frame is None:
        return None
    keep_f, f, keep_s, s = frame
    total = keep_s[3] * keep_s[4] * keep_s[5]
    try:
        if len(lattice) != total:
            return None
        cage = array.array("d", (c for p in lattice for c in _xyz(p)))
    except _INPUT_ERRORS:
        return None
    out = array.array("d", [0.0]) * 12
    rc = bound[0](f, s, (ctypes.c_double * len(cage)).from_buffer(cage),
                  (ctypes.c_double * 12).from_buffer(out))
    if rc < 0:
        return None
    if rc == 0:
        return False
    return [list(out[r * 4:(r + 1) * 4]) for r in range(3)]


def inside_count(origin, axes, degrees, counts, points):
    """How many of `points` lie in the cage's active domain, or None."""
    bound = _bind_affine()
    if bound is None:
        return None
    frame = _frame(origin, axes, degrees, counts)
    if frame is None:
        return None
    keep_f, f, keep_s, s = frame
    try:
        if len(points) > _MAX_POINTS:
            return None
        pts = array.array("d", (c for p in points for c in _xyz(p)))
    except _INPUT_ERRORS:
        return None
    if not pts:
        return 0
    n = bound[1](f, s, (ctypes.c_double * len(pts)).from_buffer(pts), len(pts) // 3)
    return None if n < 0 else int(n)


#: `bounding_frame` refusals by code, worded for the user.
BOUNDING_ERRORS = {-4: "the captives have no extent to cage",
                   -5: "PointCount must be at least 2 in every direction"}


def bounding_frame(points, plane_axes, degrees, counts):
    """``(origin, axes, degrees, counts)`` of the BoundingBox controller around `points`
    in `plane_axes` (Rust `Cage::bounding`), a negative refusal code, or None when the
    core is unavailable or the input is invalid."""
    lib = native_surface._lib()
    fn = getattr(lib, "narwhal_pure_core_cage_bounding_frame", None) if lib else None
    if fn is None:
        return None
    d = ctypes.POINTER(ctypes.c_double)
    u = ctypes.POINTER(ctypes.c_uint64)
    fn.argtypes = [d, ctypes.c_size_t, d, u, d, u]
    fn.restype = ctypes.c_int32
    try:
        if not points or len(points) > _MAX_POINTS or len(plane_axes) != 3:
            return None
        pts = array.array("d", (c for p in points for c in _xyz(p)))
        plane = array.array("d", (c for a in plane_axes for c in _xyz(a)))
        shape = array.array("Q", [*(operator.index(v) for v in degrees),
                                  *(operator.index(v) for v in counts)])
        if len(shape) != 6 or any(v > 1 << 32 for v in shape):
            return None
    except _INPUT_ERRORS + (OverflowError,):
        return None
    out_f = array.array("d", [0.0]) * 12
    out_s = array.array("Q", [0]) * 6
    rc = fn((ctypes.c_double * len(pts)).from_buffer(pts), len(pts) // 3,
            (ctypes.c_double * 9).from_buffer(plane), (ctypes.c_uint64 * 6).from_buffer(shape),
            (ctypes.c_double * 12).from_buffer(out_f), (ctypes.c_uint64 * 6).from_buffer(out_s))
    if rc != 0:
        return rc if rc in BOUNDING_ERRORS else None
    return ((out_f[0], out_f[1], out_f[2]),
            [list(out_f[3:6]), list(out_f[6:9]), list(out_f[9:12])],
            [int(v) for v in out_s[:3]], [int(v) for v in out_s[3:]])
