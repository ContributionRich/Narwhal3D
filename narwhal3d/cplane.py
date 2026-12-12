"""Construction planes: per-viewport orthonormal coordinate frames (**no `bpy`**).

All vector, frame, camera-plane, and ray math lives in ``native/pure_core/src/cplane.rs``.
This module is a thin value holder and fail-closed ctypes adapter with no Python math
fallback and no relative imports.
"""
from __future__ import annotations

import ctypes
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_CPLANE_MATH_ABI_VERSION = 1
_FRAME_LEN = 9

_OK = 0
_ERR_ABI = -1
_ERR_DEGENERATE = -2
_ERR_NOT_PERPENDICULAR = -3

_DoubleP = ctypes.POINTER(ctypes.c_double)
_UInt8P = ctypes.POINTER(ctypes.c_uint8)
_D3 = ctypes.c_double * 3
_D9 = ctypes.c_double * 9

_LIBRARY_NAME = (
    "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
)
_PACKAGED_LIBRARY = str(Path(__file__).resolve().parent / "native" / _LIBRARY_NAME)

_lock = threading.Lock()
_cached_exports: dict[str, ctypes._CFuncPtr] | None = None


class CPlaneCoreUnavailable(RuntimeError):
    """Raised when the required native pure_core CPlane math ABI is unavailable."""


def reload_binding():
    """Clear the cached library binding so the next call requalifies the native library."""
    global _cached_exports
    with _lock:
        _cached_exports = None


def _load_exports() -> dict[str, ctypes._CFuncPtr]:
    global _cached_exports
    if _cached_exports is not None:
        return _cached_exports
    with _lock:
        if _cached_exports is not None:
            return _cached_exports
        path = os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY
        try:
            lib = ctypes.CDLL(path)
            abi = lib.narwhal_pure_core_abi_version
            abi.argtypes, abi.restype = [], ctypes.c_uint32
            if abi() != _ABI_VERSION:
                raise CPlaneCoreUnavailable(
                    f"CPlane native library {path!r} returned unsupported ABI version"
                )
            cp_abi = lib.narwhal_pure_core_cplane_abi
            cp_abi.argtypes, cp_abi.restype = [], ctypes.c_uint32
            if cp_abi() != _CPLANE_MATH_ABI_VERSION:
                raise CPlaneCoreUnavailable(
                    f"CPlane native library {path!r} returned unsupported cplane ABI"
                )

            specs = (
                ("dot", "narwhal_pure_core_cplane_dot", [_DoubleP, _DoubleP, _DoubleP]),
                ("cross", "narwhal_pure_core_cplane_cross", [_DoubleP, _DoubleP, _DoubleP]),
                ("normalize", "narwhal_pure_core_cplane_normalize", [_DoubleP, _DoubleP]),
                ("frame_init", "narwhal_pure_core_cplane_frame_init",
                 [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]),
                ("to_world", "narwhal_pure_core_cplane_to_world", [_DoubleP, _DoubleP, _DoubleP]),
                ("from_world", "narwhal_pure_core_cplane_from_world",
                 [_DoubleP, _DoubleP, _DoubleP]),
                ("vector_to_world", "narwhal_pure_core_cplane_vector_to_world",
                 [_DoubleP, _DoubleP, _DoubleP]),
                ("elevated", "narwhal_pure_core_cplane_elevated",
                 [_DoubleP, ctypes.c_double, _DoubleP, ctypes.c_size_t]),
                ("frames_equal", "narwhal_pure_core_cplane_frames_equal",
                 [_DoubleP, _DoubleP, _UInt8P]),
                ("from_camera", "narwhal_pure_core_cplane_from_camera",
                 [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]),
                ("ray_axis_point", "narwhal_pure_core_cplane_ray_axis_point",
                 [_DoubleP, _DoubleP, _DoubleP, _DoubleP, _DoubleP]),
                ("ray_plane_intersect", "narwhal_pure_core_cplane_ray_plane_intersect",
                 [_DoubleP, _DoubleP, _DoubleP, _DoubleP, _DoubleP]),
            )
            exports: dict[str, ctypes._CFuncPtr] = {}
            for key, symbol, argtypes in specs:
                fn = getattr(lib, symbol)
                fn.argtypes = argtypes
                fn.restype = ctypes.c_int32
                exports[key] = fn
        except CPlaneCoreUnavailable:
            raise
        except (OSError, AttributeError) as exc:
            raise CPlaneCoreUnavailable(
                f"Required CPlane native library unavailable at {path!r}: {exc}"
            ) from exc
        _cached_exports = exports
        return exports


def _vec3(v):
    return _D3(float(v[0]), float(v[1]), float(v[2]))


def _frame9(plane):
    o, x, y = plane.origin, plane.xaxis, plane.yaxis
    return _D9(
        float(o[0]), float(o[1]), float(o[2]),
        float(x[0]), float(x[1]), float(x[2]),
        float(y[0]), float(y[1]), float(y[2]),
    )


def _unpack_frame(buf) -> CPlane:
    return CPlane._from_validated(
        (buf[0], buf[1], buf[2]),
        (buf[3], buf[4], buf[5]),
        (buf[6], buf[7], buf[8]),
    )


def dot(a, b):
    out = ctypes.c_double()
    rc = _load_exports()["dot"](_vec3(a), _vec3(b), ctypes.byref(out))
    if rc != _OK:
        raise ValueError("dot requires finite 3D vectors")
    return out.value


def cross(a, b):
    out = _D3()
    rc = _load_exports()["cross"](_vec3(a), _vec3(b), out)
    if rc != _OK:
        raise ValueError("cross requires finite 3D vectors")
    return (out[0], out[1], out[2])


def normalize(v):
    """Unit vector, or None when `v` is (nearly) zero-length."""
    out = _D3()
    rc = _load_exports()["normalize"](_vec3(v), out)
    if rc == _ERR_DEGENERATE:
        return None
    if rc != _OK:
        raise ValueError("normalize requires a finite 3D vector")
    return (out[0], out[1], out[2])


class CPlane:
    """An origin plus an orthonormal x/y frame -- per-viewport construction plane."""

    __slots__ = ("origin", "xaxis", "yaxis")

    @classmethod
    def _from_validated(cls, origin, xaxis, yaxis):
        obj = cls.__new__(cls)
        obj.origin = origin
        obj.xaxis = xaxis
        obj.yaxis = yaxis
        return obj

    def __init__(self, origin=(0.0, 0.0, 0.0), xaxis=(1.0, 0.0, 0.0),
                 yaxis=(0.0, 1.0, 0.0)):
        out = _D9()
        rc = _load_exports()["frame_init"](
            _vec3(origin), _vec3(xaxis), _vec3(yaxis), out, _FRAME_LEN
        )
        if rc == _ERR_DEGENERATE:
            raise ValueError("CPlane axes must be non-zero")
        if rc == _ERR_NOT_PERPENDICULAR:
            x, y = normalize(xaxis), normalize(yaxis)
            raise ValueError(
                f"CPlane axes must be perpendicular (x.y={dot(x, y):.6f})"
            )
        if rc != _OK:
            raise ValueError("CPlane origin and axes must be finite")
        self.origin = (out[0], out[1], out[2])
        self.xaxis = (out[3], out[4], out[5])
        self.yaxis = (out[6], out[7], out[8])

    @property
    def zaxis(self):
        """The plane normal, always ``x X y`` so the frame stays right-handed."""
        return cross(self.xaxis, self.yaxis)

    normal = zaxis

    def as_origin_normal(self):
        """``(origin, normal)`` -- the shape :func:`ray_plane_intersect` takes."""
        return self.origin, self.zaxis

    def to_world(self, u, v, w=0.0):
        """CPlane coordinates -> world."""
        out = _D3()
        rc = _load_exports()["to_world"](
            _frame9(self), _D3(float(u), float(v), float(w)), out
        )
        if rc != _OK:
            raise ValueError("to_world requires finite coordinates")
        return (out[0], out[1], out[2])

    def from_world(self, point):
        """World -> CPlane coordinates ``(u, v, w)``."""
        out = _D3()
        rc = _load_exports()["from_world"](_frame9(self), _vec3(point), out)
        if rc != _OK:
            raise ValueError("from_world requires finite coordinates")
        return (out[0], out[1], out[2])

    def vector_to_world(self, u, v, w=0.0):
        """A CPlane-space direction -> world, ignoring the origin."""
        out = _D3()
        rc = _load_exports()["vector_to_world"](
            _frame9(self), _D3(float(u), float(v), float(w)), out
        )
        if rc != _OK:
            raise ValueError("vector_to_world requires finite coordinates")
        return (out[0], out[1], out[2])

    def moved_to(self, origin):
        """Same orientation, new origin (``CPlane Origin``)."""
        return CPlane(origin, self.xaxis, self.yaxis)

    def elevated(self, distance):
        """Shift the origin along the normal (``CPlane Elevation``)."""
        out = _D9()
        rc = _load_exports()["elevated"](
            _frame9(self), float(distance), out, _FRAME_LEN
        )
        if rc != _OK:
            raise ValueError("elevated requires a finite distance and valid frame")
        return _unpack_frame(out)

    def __eq__(self, other):
        if not isinstance(other, CPlane):
            return NotImplemented
        out = ctypes.c_uint8()
        rc = _load_exports()["frames_equal"](
            _frame9(self), _frame9(other), ctypes.byref(out)
        )
        if rc != _OK:
            return False
        return bool(out.value)

    def __repr__(self):  # pragma: no cover - debugging aid
        return (f"CPlane(origin={self.origin}, xaxis={self.xaxis}, "
                f"yaxis={self.yaxis})")


def from_camera(direction, up, origin=(0.0, 0.0, 0.0)):
    """The CPlane of a view from its camera frame, or None when degenerate."""
    out = _D9()
    rc = _load_exports()["from_camera"](
        _vec3(direction), _vec3(up), _vec3(origin), out, _FRAME_LEN
    )
    if rc == _ERR_DEGENERATE:
        return None
    if rc != _OK:
        raise ValueError("from_camera requires finite 3D vectors")
    return _unpack_frame(out)


WORLD_TOP = CPlane._from_validated((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0))
WORLD_FRONT = CPlane._from_validated((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0))
WORLD_RIGHT = CPlane._from_validated((0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
WORLD_BOTTOM = CPlane._from_validated((0.0, 0.0, 0.0), (-1.0, 0.0, 0.0), (0.0, 1.0, 0.0))
WORLD_BACK = CPlane._from_validated((0.0, 0.0, 0.0), (-1.0, 0.0, 0.0), (0.0, 0.0, 1.0))
WORLD_LEFT = CPlane._from_validated((0.0, 0.0, 0.0), (0.0, -1.0, 0.0), (0.0, 0.0, 1.0))

WORLD_CPLANES = {
    "Top": WORLD_TOP,
    "Bottom": WORLD_BOTTOM,
    "Front": WORLD_FRONT,
    "Back": WORLD_BACK,
    "Left": WORLD_LEFT,
    "Right": WORLD_RIGHT,
}

TOP = ((0.0, 0.0, 0.0), (0.0, 0.0, 1.0))
FRONT = ((0.0, 0.0, 0.0), (0.0, -1.0, 0.0))
RIGHT = ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0))

CPLANE_BY_LABEL = {
    "Top": TOP,
    "Front": FRONT,
    "Right": RIGHT,
    "Perspective": TOP,
    "Custom": TOP,
}

FRAME_BY_LABEL = {
    "Top": WORLD_TOP,
    "Front": WORLD_FRONT,
    "Right": WORLD_RIGHT,
    "Perspective": WORLD_TOP,
    "Custom": WORLD_TOP,
}


def ray_axis_point(origin, direction, axis_origin, axis_direction):
    """The point on an axis nearest to a view ray, or None when parallel/degenerate."""
    out = _D3()
    rc = _load_exports()["ray_axis_point"](
        _vec3(origin), _vec3(direction), _vec3(axis_origin), _vec3(axis_direction), out
    )
    if rc == _ERR_DEGENERATE:
        return None
    if rc != _OK:
        raise ValueError("ray_axis_point requires finite 3D vectors")
    return (out[0], out[1], out[2])


DEFAULT_CPLANE_HISTORY_LIMIT = 100


def _native_cplane_ops():
    """Load the required Rust `native_cplane_ops` adapter without relative imports."""
    try:
        from narwhal3d import native_cplane_ops
        return native_cplane_ops
    except ImportError:
        import native_cplane_ops
        return native_cplane_ops


class CPlaneHistory:
    """Thin wrapper around the Rust-owned bounded per-viewport CPlane undo/redo stack."""

    __slots__ = ("max_entries", "_native")

    def __init__(self, max_entries: int = DEFAULT_CPLANE_HISTORY_LIMIT):
        self._native = _native_cplane_ops().NativeCPlaneHistory(max_entries)
        self.max_entries = self._native.max_entries

    def close(self):
        self._native.close()

    def record(self, viewport_key, previous_plane, new_plane) -> bool:
        return self._native.record(viewport_key, previous_plane, new_plane)

    def can_undo(self, viewport_key) -> bool:
        return self._native.can_undo(viewport_key)

    def can_redo(self, viewport_key) -> bool:
        return self._native.can_redo(viewport_key)

    def peek_undo(self, viewport_key):
        return self._native.peek_undo(viewport_key, plane_cls=CPlane)

    def commit_undo(self, viewport_key, current_plane):
        return self._native.commit_undo(viewport_key, current_plane, plane_cls=CPlane)

    def peek_redo(self, viewport_key):
        return self._native.peek_redo(viewport_key, plane_cls=CPlane)

    def commit_redo(self, viewport_key, current_plane):
        return self._native.commit_redo(viewport_key, current_plane, plane_cls=CPlane)

    def undo(self, viewport_key, current_plane):
        return self.commit_undo(viewport_key, current_plane)

    def redo(self, viewport_key, current_plane):
        return self.commit_redo(viewport_key, current_plane)

    def clear(self, viewport_key=None):
        self._native.clear(viewport_key)


def ray_plane_intersect(origin, direction, plane_origin, plane_normal):
    """Intersect a ray with a plane, returning `(x, y, z)` or None."""
    out = _D3()
    rc = _load_exports()["ray_plane_intersect"](
        _vec3(origin), _vec3(direction), _vec3(plane_origin), _vec3(plane_normal), out
    )
    if rc == _ERR_DEGENERATE:
        return None
    if rc != _OK:
        raise ValueError("ray_plane_intersect requires finite 3D vectors")
    return (out[0], out[1], out[2])
