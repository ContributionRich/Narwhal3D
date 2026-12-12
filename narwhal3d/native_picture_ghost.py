"""Thin ctypes adapter for narwhal_ui_core Picture ghost placement snapshot ABI 1 (#823).

Python is retained here solely for ctypes FFI transport between Blender's host
image/GPU draw callback (`draw_picture_ghost`) and `native/ui_core`. No Python
quad, UV, or outline geometry computation or silent fallback exists here.
"""

from __future__ import annotations

import ctypes as C
from typing import NamedTuple

from . import native_textfield

_MAX_STRUCT_BYTES = 4096
_MAX_CORNERS = 4
_MAX_TRIANGLE_INDICES = 6
_MAX_TRIANGLE_VERTICES = 6
_MAX_OUTLINE_ENDPOINTS = 8

_FLAG_HAS_PREVIEW = 1 << 0
_FLAG_TEXTURE_AVAILABLE = 1 << 1

TEXTURE_STATUS_NOT_APPLICABLE = 0
TEXTURE_STATUS_AVAILABLE = 1
TEXTURE_STATUS_UNAVAILABLE = 2


class PictureGhostNativeError(RuntimeError):
    """Raised when narwhal_ui_core picture_ghost ABI 1 is unavailable or fails."""


class PictureGhostSnapshot(NamedTuple):
    revision: int
    has_preview: bool
    texture_available: bool
    texture_status: int
    corners: tuple[tuple[float, float, float], ...]
    triangle_indices: tuple[int, ...]
    triangle_vertices: tuple[tuple[float, float, float], ...]
    triangle_uvs: tuple[tuple[float, float], ...]
    outline_endpoints: tuple[tuple[float, float, float], ...]


class _PictureGhostInput(C.Structure):
    _fields_ = [
        ("origin", C.c_double * 3),
        ("u", C.c_double * 3),
        ("v", C.c_double * 3),
        ("revision", C.c_uint64),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class _PictureGhostSnapshot(C.Structure):
    _fields_ = [
        ("revision", C.c_uint64),
        ("has_preview", C.c_uint32),
        ("texture_status", C.c_uint32),
        ("corner_count", C.c_uint32),
        ("triangle_index_count", C.c_uint32),
        ("triangle_vertex_count", C.c_uint32),
        ("outline_endpoint_count", C.c_uint32),
        ("triangle_indices", C.c_uint32 * _MAX_TRIANGLE_INDICES),
        ("corners", (C.c_double * 3) * _MAX_CORNERS),
        ("triangle_vertices", (C.c_double * 3) * _MAX_TRIANGLE_VERTICES),
        ("triangle_uvs", (C.c_double * 2) * _MAX_TRIANGLE_VERTICES),
        ("outline_endpoints", (C.c_double * 3) * _MAX_OUTLINE_ENDPOINTS),
    ]


_bound_lib = None
_fn_layout = None


def _bind_native():
    global _bound_lib, _fn_layout
    try:
        lib = native_textfield.library()
    except RuntimeError as exc:
        raise PictureGhostNativeError(
            "required native UI picture_ghost ABI 1 is unavailable"
        ) from exc
    if lib is _bound_lib and _fn_layout is not None:
        return _fn_layout
    try:
        abi = lib.narwhal_ui_picture_ghost_abi
        abi.argtypes, abi.restype = [], C.c_uint32
        if int(abi()) != 1:
            raise PictureGhostNativeError("narwhal_ui_picture_ghost_abi mismatch")
        fn = lib.narwhal_ui_picture_ghost_layout
        fn.argtypes = [
            C.POINTER(_PictureGhostInput),
            C.c_size_t,
            C.POINTER(_PictureGhostSnapshot),
            C.c_size_t,
        ]
        fn.restype = C.c_uint32
    except PictureGhostNativeError:
        raise
    except (AttributeError, OSError) as exc:
        raise PictureGhostNativeError(
            "narwhal_ui_core missing picture_ghost ABI 1 exports"
        ) from exc
    _bound_lib = lib
    _fn_layout = fn
    return fn


def _vec3(values) -> tuple[float, float, float]:
    if len(values) != 3:
        raise ValueError("picture ghost frame vector must have exactly 3 components")
    return (float(values[0]), float(values[1]), float(values[2]))


def _checked_size(size: int, expected: int, label: str) -> int:
    if size <= 0 or size > _MAX_STRUCT_BYTES or size != expected:
        raise PictureGhostNativeError(f"invalid {label} size: {size}")
    return size


def picture_ghost_snapshot(
    frame,
    *,
    texture_available: bool = False,
    revision: int = 0,
) -> PictureGhostSnapshot:
    """Compute a Picture ghost placement snapshot via `narwhal_ui_core`.

    Fail-closed: raises `PictureGhostNativeError` when the native library or
    ABI export is missing/mismatched, and `ValueError` on non-finite frames.
    """
    if type(revision) is not int or revision < 0 or revision > (1 << 64) - 1:
        raise ValueError("revision must be an int fitting in uint64")
    fn = _bind_native()
    req = _PictureGhostInput()
    req.revision = int(revision)
    req.reserved = 0
    if frame is None:
        req.flags = 0
    else:
        origin, u_vec, v_vec = frame
        o = _vec3(origin)
        u = _vec3(u_vec)
        v = _vec3(v_vec)
        req.origin = (C.c_double * 3)(*o)
        req.u = (C.c_double * 3)(*u)
        req.v = (C.c_double * 3)(*v)
        req.flags = _FLAG_HAS_PREVIEW | (
            _FLAG_TEXTURE_AVAILABLE if texture_available else 0
        )

    out = _PictureGhostSnapshot()
    in_bytes = _checked_size(C.sizeof(req), 88, "input")
    out_bytes = _checked_size(C.sizeof(out), 584, "output")
    status = int(
        fn(C.byref(req), C.c_size_t(in_bytes), C.byref(out), C.c_size_t(out_bytes))
    )
    if status == 2:
        raise ValueError("picture ghost placement frame is non-finite or overflows")
    if status != 0:
        raise PictureGhostNativeError(
            f"narwhal_ui_picture_ghost_layout failed (status={status})"
        )

    c_count = int(out.corner_count)
    i_count = int(out.triangle_index_count)
    v_count = int(out.triangle_vertex_count)
    o_count = int(out.outline_endpoint_count)
    if (
        c_count > _MAX_CORNERS
        or i_count > _MAX_TRIANGLE_INDICES
        or v_count > _MAX_TRIANGLE_VERTICES
        or o_count > _MAX_OUTLINE_ENDPOINTS
    ):
        raise PictureGhostNativeError("native picture ghost snapshot counts out of bounds")

    return PictureGhostSnapshot(
        revision=int(out.revision),
        has_preview=bool(out.has_preview),
        texture_available=(int(out.texture_status) == TEXTURE_STATUS_AVAILABLE),
        texture_status=int(out.texture_status),
        corners=tuple(
            (float(out.corners[i][0]), float(out.corners[i][1]), float(out.corners[i][2]))
            for i in range(c_count)
        ),
        triangle_indices=tuple(int(out.triangle_indices[i]) for i in range(i_count)),
        triangle_vertices=tuple(
            (
                float(out.triangle_vertices[i][0]),
                float(out.triangle_vertices[i][1]),
                float(out.triangle_vertices[i][2]),
            )
            for i in range(v_count)
        ),
        triangle_uvs=tuple(
            (float(out.triangle_uvs[i][0]), float(out.triangle_uvs[i][1]))
            for i in range(v_count)
        ),
        outline_endpoints=tuple(
            (
                float(out.outline_endpoints[i][0]),
                float(out.outline_endpoints[i][1]),
                float(out.outline_endpoints[i][2]),
            )
            for i in range(o_count)
        ),
    )
