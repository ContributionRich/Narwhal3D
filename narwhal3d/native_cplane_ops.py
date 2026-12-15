"""Required ctypes adapter for Rust CPlane frame operations and history in ``native/pure_core``.

No Python geometry-frame or history-stack fallback exists when the native library or
export is unavailable: callers receive an explicit ``RuntimeError`` or ``ValueError``.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_CPLANE_ABI_VERSION = 2
_FRAME_LEN = 9
_QUAT_LEN = 4

OK = 0
ERR_SHORT = 1
STATUS_EMPTY = 2
ERR_ABI = -1
ERR_DEGENERATE = -2

_DoubleP = ctypes.POINTER(ctypes.c_double)
_UInt8P = ctypes.POINTER(ctypes.c_uint8)
_LIBRARY_NAME = (
    "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
)
_PACKAGED_LIBRARY = str(Path(__file__).resolve().parent / "native" / _LIBRARY_NAME)

_lock = threading.Lock()
_cached_path: str | None = None
_cached_exports: dict[str, ctypes._CFuncPtr] | None = None


def reload_binding():
    """Clear the cached library binding so the next call requalifies the DLL/SO."""
    global _cached_path, _cached_exports
    with _lock:
        _cached_path = None
        _cached_exports = None


def _library_path() -> str:
    return os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY


def _load_exports():
    global _cached_path, _cached_exports
    path = _library_path()
    with _lock:
        if _cached_exports is not None and _cached_path == path:
            return _cached_exports
        try:
            lib = ctypes.CDLL(path)
            abi = lib.narwhal_pure_core_abi_version
            abi.argtypes, abi.restype = [], ctypes.c_uint32
            if abi() != _ABI_VERSION:
                raise RuntimeError(
                    f"CPlane native library {path!r} returned unsupported ABI version"
                )
            cp_abi = lib.narwhal_pure_core_cplane_abi_version
            cp_abi.argtypes, cp_abi.restype = [], ctypes.c_uint32
            if cp_abi() != _CPLANE_ABI_VERSION:
                raise RuntimeError(
                    f"CPlane native library {path!r} returned unsupported cplane ABI"
                )

            fn_3pt = lib.narwhal_pure_core_cplane_3point
            fn_3pt.argtypes = [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_3pt.restype = ctypes.c_int32

            fn_rot_axis = lib.narwhal_pure_core_cplane_rotate_axis
            fn_rot_axis.argtypes = [
                _DoubleP,
                _DoubleP,
                _DoubleP,
                ctypes.c_double,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_rot_axis.restype = ctypes.c_int32

            fn_rot_ref = lib.narwhal_pure_core_cplane_rotate_axis_ref
            fn_rot_ref.argtypes = [
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_rot_ref.restype = ctypes.c_int32

            fn_curve = lib.narwhal_pure_core_cplane_curve_perp
            fn_curve.argtypes = [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_curve.restype = ctypes.c_int32

            fn_srf = lib.narwhal_pure_core_cplane_surface_tangent
            fn_srf.argtypes = [
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_srf.restype = ctypes.c_int32

            fn_move_origin = lib.narwhal_pure_core_cplane_move_origin
            fn_move_origin.argtypes = [_DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_move_origin.restype = ctypes.c_int32

            fn_through = lib.narwhal_pure_core_cplane_through
            fn_through.argtypes = [_DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_through.restype = ctypes.c_int32

            fn_xz = lib.narwhal_pure_core_cplane_from_xz
            fn_xz.argtypes = [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_xz.restype = ctypes.c_int32

            fn_plan_quat = lib.narwhal_pure_core_cplane_plan_quaternion
            fn_plan_quat.argtypes = [_DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_plan_quat.restype = ctypes.c_int32

            fn_h_new = lib.narwhal_pure_core_cplane_history_new
            fn_h_new.argtypes = [ctypes.c_size_t]
            fn_h_new.restype = ctypes.c_void_p

            fn_h_free = lib.narwhal_pure_core_cplane_history_free
            fn_h_free.argtypes = [ctypes.c_void_p]
            fn_h_free.restype = None

            fn_h_record = lib.narwhal_pure_core_cplane_history_record
            fn_h_record.argtypes = [
                ctypes.c_void_p,
                ctypes.c_char_p,
                ctypes.c_size_t,
                _DoubleP,
                _DoubleP,
            ]
            fn_h_record.restype = ctypes.c_int32

            fn_h_can_undo = lib.narwhal_pure_core_cplane_history_can_undo
            fn_h_can_undo.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t]
            fn_h_can_undo.restype = ctypes.c_int32

            fn_h_can_redo = lib.narwhal_pure_core_cplane_history_can_redo
            fn_h_can_redo.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t]
            fn_h_can_redo.restype = ctypes.c_int32

            fn_h_peek_undo = lib.narwhal_pure_core_cplane_history_peek_undo
            fn_h_peek_undo.argtypes = [
                ctypes.c_void_p,
                ctypes.c_char_p,
                ctypes.c_size_t,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_h_peek_undo.restype = ctypes.c_int32

            fn_h_commit_undo = lib.narwhal_pure_core_cplane_history_commit_undo
            fn_h_commit_undo.argtypes = [
                ctypes.c_void_p,
                ctypes.c_char_p,
                ctypes.c_size_t,
                _DoubleP,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_h_commit_undo.restype = ctypes.c_int32

            fn_h_peek_redo = lib.narwhal_pure_core_cplane_history_peek_redo
            fn_h_peek_redo.argtypes = [
                ctypes.c_void_p,
                ctypes.c_char_p,
                ctypes.c_size_t,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_h_peek_redo.restype = ctypes.c_int32

            fn_h_commit_redo = lib.narwhal_pure_core_cplane_history_commit_redo
            fn_h_commit_redo.argtypes = [
                ctypes.c_void_p,
                ctypes.c_char_p,
                ctypes.c_size_t,
                _DoubleP,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_h_commit_redo.restype = ctypes.c_int32

            fn_h_clear = lib.narwhal_pure_core_cplane_history_clear
            fn_h_clear.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t]
            fn_h_clear.restype = ctypes.c_int32

            exports = {
                "3point": fn_3pt,
                "rotate_axis": fn_rot_axis,
                "rotate_axis_ref": fn_rot_ref,
                "curve_perp": fn_curve,
                "surface_tangent": fn_srf,
                "move_origin": fn_move_origin,
                "through": fn_through,
                "from_xz": fn_xz,
                "plan_quaternion": fn_plan_quat,
                "history_new": fn_h_new,
                "history_free": fn_h_free,
                "history_record": fn_h_record,
                "history_can_undo": fn_h_can_undo,
                "history_can_redo": fn_h_can_redo,
                "history_peek_undo": fn_h_peek_undo,
                "history_commit_undo": fn_h_commit_undo,
                "history_peek_redo": fn_h_peek_redo,
                "history_commit_redo": fn_h_commit_redo,
                "history_clear": fn_h_clear,
            }
        except (OSError, AttributeError) as exc:
            raise RuntimeError(
                f"CPlane native operations require narwhal_pure_core ({path}): {exc}"
            ) from exc
        _cached_path = path
        _cached_exports = exports
        return exports


def _vec3(values, label):
    if len(values) != 3:
        raise ValueError(f"{label} must have 3 coordinates")
    floats = [float(v) for v in values]
    if not all(math.isfinite(v) for v in floats):
        raise ValueError(f"{label} coordinates must be finite")
    return (ctypes.c_double * 3)(*floats)


def _frame9(plane):
    vals = [float(v) for v in (*plane.origin, *plane.xaxis, *plane.yaxis)]
    if len(vals) != _FRAME_LEN or not all(math.isfinite(v) for v in vals):
        raise ValueError("CPlane frame values must be 9 finite coordinates")
    return (ctypes.c_double * _FRAME_LEN)(*vals)


def _vp_bytes(viewport_key) -> bytes:
    if isinstance(viewport_key, str):
        raw = f"s:{viewport_key}".encode("utf-8")
    else:
        raw = f"r:{viewport_key!r}".encode("utf-8")
    if not raw:
        raise ValueError("viewport key must not be empty")
    return raw


def _make_plane(out_buf, op_name, plane_cls=None):
    vals = [float(out_buf[i]) for i in range(_FRAME_LEN)]
    if not all(math.isfinite(v) for v in vals):
        raise RuntimeError(f"CPlane native {op_name} returned non-finite coordinates")
    if plane_cls is None:
        from . import cplane

        plane_cls = cplane.CPlane
    return plane_cls(tuple(vals[0:3]), tuple(vals[3:6]), tuple(vals[6:9]))


def _check_status(code, op_name, detail):
    if code == OK:
        return
    if code == ERR_DEGENERATE:
        raise ValueError(f"CPlane {op_name}: {detail}")
    if code == ERR_SHORT:
        raise RuntimeError(f"CPlane native {op_name} output buffer too short")
    raise ValueError(f"CPlane {op_name} rejected invalid input (code {code})")


def cplane_from_3point(p1, p2, p3, *, plane_cls=None):
    """Build a CPlane from origin `p1`, X-direction point `p2`, and plane point `p3`."""
    fn = _load_exports()["3point"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(_vec3(p1, "p1"), _vec3(p2, "p2"), _vec3(p3, "p3"), out, _FRAME_LEN)
    _check_status(rc, "3Point", "points must be distinct and non-collinear")
    return _make_plane(out, "3Point", plane_cls=plane_cls)


def cplane_rotate_axis(plane, axis_start, axis_end, angle_deg, *, plane_cls=None):
    """Rigidly rotate `plane` around the two-point axis `(axis_start -> axis_end)` by `angle_deg`."""
    angle = float(angle_deg)
    if not math.isfinite(angle):
        raise ValueError("CPlane Rotate: angle must be finite")
    fn = _load_exports()["rotate_axis"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _frame9(plane),
        _vec3(axis_start, "axis_start"),
        _vec3(axis_end, "axis_end"),
        angle,
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Rotate", "axis start and end points must be distinct")
    return _make_plane(out, "Rotate", plane_cls=plane_cls)


def cplane_rotate_axis_ref(plane, axis_start, axis_end, ref1, ref2, *, plane_cls=None):
    """Rigidly rotate `plane` around `(axis_start -> axis_end)` by the angle from `ref1` to `ref2`."""
    fn = _load_exports()["rotate_axis_ref"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _frame9(plane),
        _vec3(axis_start, "axis_start"),
        _vec3(axis_end, "axis_end"),
        _vec3(ref1, "ref1"),
        _vec3(ref2, "ref2"),
        out,
        _FRAME_LEN,
    )
    _check_status(
        rc,
        "Rotate",
        "axis endpoints must be distinct and reference points must not lie on the axis",
    )
    return _make_plane(out, "Rotate", plane_cls=plane_cls)


def cplane_curve_perp(point, tangent, hint_x=(1.0, 0.0, 0.0), *, plane_cls=None):
    """Build a CPlane at `point` perpendicular to `tangent`."""
    fn = _load_exports()["curve_perp"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _vec3(point, "point"),
        _vec3(tangent, "tangent"),
        _vec3(hint_x, "hint_x"),
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Curve", "curve tangent is zero-length at the chosen point")
    return _make_plane(out, "Curve", plane_cls=plane_cls)


def cplane_surface_tangent(point, du, dv, normal, *, plane_cls=None):
    """Build a CPlane at `point` tangent to a surface with derivatives `du`, `dv` and `normal`."""
    fn = _load_exports()["surface_tangent"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _vec3(point, "point"),
        _vec3(du, "du"),
        _vec3(dv, "dv"),
        _vec3(normal, "normal"),
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Surface", "surface normal/derivatives are degenerate at the chosen point")
    return _make_plane(out, "Surface", plane_cls=plane_cls)


def cplane_move_origin(plane, origin, *, plane_cls=None):
    """Move `plane`'s origin to `origin` while preserving its orientation."""
    fn = _load_exports()["move_origin"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(_frame9(plane), _vec3(origin, "origin"), out, _FRAME_LEN)
    _check_status(rc, "Origin", "invalid CPlane frame or target origin")
    return _make_plane(out, "Origin", plane_cls=plane_cls)


def cplane_through(plane, point, *, plane_cls=None):
    """Move `plane` along its normal so it passes through `point`."""
    fn = _load_exports()["through"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(_frame9(plane), _vec3(point, "point"), out, _FRAME_LEN)
    _check_status(rc, "Through", "invalid CPlane frame or target point")
    return _make_plane(out, "Through", plane_cls=plane_cls)


def cplane_from_xz(origin, x_hint, z_axis, *, plane_cls=None):
    """Build a right-handed CPlane from `origin`, `x_hint`, and `z_axis`."""
    fn = _load_exports()["from_xz"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _vec3(origin, "origin"),
        _vec3(x_hint, "x_hint"),
        _vec3(z_axis, "z_axis"),
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Object", "degenerate plane normal or axes")
    return _make_plane(out, "Object", plane_cls=plane_cls)


def cplane_plan_quaternion(xaxis, yaxis) -> tuple[float, float, float, float]:
    """Compute unit view quaternion ``(w, x, y, z)`` looking down a CPlane's Z axis."""
    fn = _load_exports()["plan_quaternion"]
    out = (ctypes.c_double * _QUAT_LEN)()
    rc = fn(_vec3(xaxis, "xaxis"), _vec3(yaxis, "yaxis"), out, _QUAT_LEN)
    _check_status(rc, "Plan", "CPlane axes must be finite, non-zero, and perpendicular")
    vals = tuple(float(out[i]) for i in range(_QUAT_LEN))
    if not all(math.isfinite(v) for v in vals):
        raise RuntimeError("CPlane native Plan returned non-finite quaternion")
    return vals


class NativeCPlaneHistory:
    """Thin ctypes owner for the Rust-backed per-viewport CPlane undo/redo stack."""

    __slots__ = ("max_entries", "_handle", "_exports")

    def __init__(self, max_entries: int = 100):
        limit = int(max_entries)
        if limit < 1:
            raise ValueError("max_entries must be at least 1")
        exports = _load_exports()
        handle = exports["history_new"](limit)
        if not handle:
            raise RuntimeError("CPlane native history allocation failed")
        self.max_entries = limit
        self._handle = handle
        self._exports = exports

    def close(self):
        handle = getattr(self, "_handle", None)
        if handle:
            self._handle = None
            self._exports["history_free"](handle)

    def __del__(self):
        try:
            self.close()
        except Exception:  # noqa: BLE001
            pass

    def _require_handle(self):
        if not self._handle:
            raise RuntimeError("CPlaneHistory handle has been closed")
        return self._handle

    def record(self, viewport_key, previous_plane, new_plane) -> bool:
        if previous_plane is None or new_plane is None:
            return False
        vp = _vp_bytes(viewport_key)
        rc = self._exports["history_record"](
            self._require_handle(),
            vp,
            len(vp),
            _frame9(previous_plane),
            _frame9(new_plane),
        )
        if rc < 0:
            _check_status(rc, "History.record", "invalid CPlane frame")
        return rc == 1

    def can_undo(self, viewport_key) -> bool:
        vp = _vp_bytes(viewport_key)
        rc = self._exports["history_can_undo"](self._require_handle(), vp, len(vp))
        if rc < 0:
            _check_status(rc, "History.can_undo", "invalid viewport key")
        return rc == 1

    def can_redo(self, viewport_key) -> bool:
        vp = _vp_bytes(viewport_key)
        rc = self._exports["history_can_redo"](self._require_handle(), vp, len(vp))
        if rc < 0:
            _check_status(rc, "History.can_redo", "invalid viewport key")
        return rc == 1

    def peek_undo(self, viewport_key, *, plane_cls=None):
        vp = _vp_bytes(viewport_key)
        out = (ctypes.c_double * _FRAME_LEN)()
        rc = self._exports["history_peek_undo"](
            self._require_handle(), vp, len(vp), out, _FRAME_LEN
        )
        if rc == STATUS_EMPTY:
            return None
        _check_status(rc, "History.peek_undo", "failed to read undo frame")
        return _make_plane(out, "History.peek_undo", plane_cls=plane_cls)

    def commit_undo(self, viewport_key, current_plane, *, plane_cls=None):
        vp = _vp_bytes(viewport_key)
        out = (ctypes.c_double * _FRAME_LEN)()
        rc = self._exports["history_commit_undo"](
            self._require_handle(), vp, len(vp), _frame9(current_plane), out, _FRAME_LEN
        )
        if rc == STATUS_EMPTY:
            return None
        _check_status(rc, "History.commit_undo", "invalid current CPlane frame")
        return _make_plane(out, "History.commit_undo", plane_cls=plane_cls)

    def peek_redo(self, viewport_key, *, plane_cls=None):
        vp = _vp_bytes(viewport_key)
        out = (ctypes.c_double * _FRAME_LEN)()
        rc = self._exports["history_peek_redo"](
            self._require_handle(), vp, len(vp), out, _FRAME_LEN
        )
        if rc == STATUS_EMPTY:
            return None
        _check_status(rc, "History.peek_redo", "failed to read redo frame")
        return _make_plane(out, "History.peek_redo", plane_cls=plane_cls)

    def commit_redo(self, viewport_key, current_plane, *, plane_cls=None):
        vp = _vp_bytes(viewport_key)
        out = (ctypes.c_double * _FRAME_LEN)()
        rc = self._exports["history_commit_redo"](
            self._require_handle(), vp, len(vp), _frame9(current_plane), out, _FRAME_LEN
        )
        if rc == STATUS_EMPTY:
            return None
        _check_status(rc, "History.commit_redo", "invalid current CPlane frame")
        return _make_plane(out, "History.commit_redo", plane_cls=plane_cls)

    def undo(self, viewport_key, current_plane, *, plane_cls=None):
        return self.commit_undo(viewport_key, current_plane, plane_cls=plane_cls)

    def redo(self, viewport_key, current_plane, *, plane_cls=None):
        return self.commit_redo(viewport_key, current_plane, plane_cls=plane_cls)

    def clear(self, viewport_key=None):
        if viewport_key is None:
            rc = self._exports["history_clear"](self._require_handle(), None, 0)
        else:
            vp = _vp_bytes(viewport_key)
            rc = self._exports["history_clear"](self._require_handle(), vp, len(vp))
        _check_status(rc, "History.clear", "invalid viewport key")
