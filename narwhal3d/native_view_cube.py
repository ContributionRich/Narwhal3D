"""Required Rust view-cube projection, hit testing and view snapping (#1097).

Reuses the shared `narwhal_ui_core` library handle. Rust owns the cube
projection, the 3x3 cell classification, screen-consistent neighbour choice and
the target view quaternion; Python owns only ctypes FFI and read projections.
Missing libraries or ABI mismatches fail closed with no Python fallback.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
import math
from pathlib import Path
import sys

if __package__:
    from . import native_textfield as _editor
else:
    _name = "_narwhal_native_textfield"
    if _name not in sys.modules:
        _spec = importlib.util.spec_from_file_location(
            _name, Path(__file__).with_name("native_textfield.py")
        )
        _mod = importlib.util.module_from_spec(_spec)
        sys.modules[_name] = _mod
        _spec.loader.exec_module(_mod)
    _editor = sys.modules[_name]

STATUS_OK = 0
STATUS_INVALID = 1
STATUS_SHORT = 3

FACE_COUNT = 6
#: Face ids, in the order of their outward world normal (+X, -X, +Y, -Y, +Z, -Z).
FACE_RIGHT, FACE_LEFT, FACE_BACK, FACE_FRONT, FACE_TOP, FACE_BOTTOM = range(FACE_COUNT)
#: Face names, as shown on the cube and used by the native view-axis operator.
FACE_NAMES = ("RIGHT", "LEFT", "BACK", "FRONT", "TOP", "BOTTOM")
NO_FACE = 0xFFFFFFFF
AXIS_NONE = 0


class ViewCubeFace(C.Structure):
    _fields_ = [
        ("face", C.c_uint32),
        ("visible", C.c_uint32),
        ("reserved", C.c_uint32 * 2),
        ("polygon", (C.c_double * 2) * 4),
        ("depth", C.c_double),
    ]


class ViewCubeHit(C.Structure):
    _fields_ = [
        ("face", C.c_uint32),
        ("cell_u", C.c_uint32),
        ("cell_v", C.c_uint32),
        ("axis", C.c_uint32),
        ("quat", C.c_double * 4),
        ("polygon", (C.c_double * 2) * 4),
    ]


assert C.sizeof(ViewCubeFace) == 88
assert C.sizeof(ViewCubeHit) == 112

_bound = None


def library():
    """Return the bound `narwhal_ui_core` library or raise RuntimeError."""
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("view cube layout requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_view_cube_abi.argtypes = []
        lib.narwhal_ui_view_cube_abi.restype = C.c_uint32
        if lib.narwhal_ui_view_cube_abi() != 1:
            raise RuntimeError("view cube ABI mismatch")
        lib.narwhal_ui_view_cube_layout.argtypes = [
            C.POINTER(C.c_double), C.POINTER(C.c_double),
            C.POINTER(ViewCubeFace), C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_view_cube_layout.restype = C.c_uint32
        lib.narwhal_ui_view_cube_hit.argtypes = [
            C.POINTER(C.c_double), C.POINTER(C.c_double),
            C.c_double, C.c_double, C.POINTER(ViewCubeHit), C.c_size_t,
        ]
        lib.narwhal_ui_view_cube_hit.restype = C.c_uint32
    except (AttributeError, RuntimeError) as exc:
        raise RuntimeError("UI core lacks supported view cube ABI 1") from exc
    _bound = lib
    return lib


def _numbers(values, count, what):
    try:
        out = tuple(float(v) for v in values)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"{what} must be {count} numbers") from exc
    if len(out) != count or not all(math.isfinite(v) for v in out):
        raise ValueError(f"{what} must be {count} finite numbers")
    return out


def _box(x0, y0, size):
    x0, y0, size = _numbers((x0, y0, size), 3, "box")
    if size <= 0.0:
        raise ValueError("box size must be positive")
    return (C.c_double * 3)(x0, y0, size)


def _quat(quat):
    return (C.c_double * 4)(*_numbers(quat, 4, "quat"))


def _check(rc, context):
    if rc == STATUS_OK:
        return
    if rc == STATUS_INVALID:
        raise ValueError(f"view cube rejected its input during {context}")
    if rc == STATUS_SHORT:
        raise RuntimeError(f"view cube output buffer too short during {context}")
    raise RuntimeError(f"view cube native error {rc} during {context}")


def layout(quat, x0, y0, size):
    """The six projected faces for `quat` in the square box, as tuples of dicts.

    Each face is ``{'face', 'visible', 'polygon': ((x, y) * 4,), 'depth'}``;
    larger depth is nearer the camera. Region-pixel coordinates.
    """
    faces = (ViewCubeFace * FACE_COUNT)()
    count = C.c_size_t(0)
    rc = library().narwhal_ui_view_cube_layout(
        _quat(quat), _box(x0, y0, size), faces, FACE_COUNT, C.byref(count)
    )
    _check(rc, "layout")
    if count.value != FACE_COUNT:
        raise RuntimeError("view cube did not publish every face")
    return tuple(
        {
            "face": int(f.face),
            "visible": bool(f.visible),
            "polygon": tuple((float(p[0]), float(p[1])) for p in f.polygon),
            "depth": float(f.depth),
        }
        for f in faces
    )


def hit(quat, x0, y0, size, x, y):
    """The picked cell at region pixel `(x, y)`, or None when the point misses.

    ``{'face', 'cell_u', 'cell_v', 'axis', 'quat', 'polygon'}``: `axis` is
    ``face + 1`` for a face-centre pick (0 otherwise), `quat` is the target
    viewport view quaternion and `polygon` is the hovered cell for highlighting.
    """
    out = ViewCubeHit()
    rc = library().narwhal_ui_view_cube_hit(
        _quat(quat), _box(x0, y0, size), float(x), float(y),
        C.byref(out), C.sizeof(out),
    )
    _check(rc, "hit")
    if int(out.face) == NO_FACE:
        return None
    return {
        "face": int(out.face),
        "cell_u": int(out.cell_u),
        "cell_v": int(out.cell_v),
        "axis": int(out.axis),
        "quat": tuple(float(v) for v in out.quat),
        "polygon": tuple((float(p[0]), float(p[1])) for p in out.polygon),
    }
