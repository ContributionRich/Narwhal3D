"""Fail-closed ctypes adapter for native/ui_core hover highlight snapshot ABI 1 (#826).

Host-only responsibilities remaining in Python:
- Reading selection_menu / hover_pick / gumball drag state from Blender/Python host objects.
- Calling Blender's `bpy_extras.view3d_utils.location_3d_to_region_2d` via caller-supplied
  `project_point` callback (Rust cannot directly invoke Blender's `bpy_extras` projection).
- Submitting returned pixel geometry to Blender's `gpu` shader/batch callbacks.

All choice-vs-base precedence, extrusion-ghost merge, point-square bounds, per-pair line
validity, complete-triangle validity, revision validation, and face/line alpha assembly
live in `native/ui_core/src/ui_hover_highlight_snapshot.rs`.
"""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass

from . import native_textfield

ABI_VERSION = 1

U64_MAX = (1 << 64) - 1
MAX_PROJECTED_POINTS = 1_048_576
MAX_POLYLINES = 262_144
MAX_OUTPUT_ITEMS = 2_097_152

STATUS_OK = 0
STATUS_ERR_ARG = 1
STATUS_ERR_STALE = 2
STATUS_ERR_SHORT = 3
STATUS_ERR_BOUND = 4

FLAG_HAS_CHOICE = 1 << 0
FLAG_GUIDE_PRESENT = 1 << 1


class HoverHighlightNativeError(RuntimeError):
    """Raised when narwhal_ui_core hover_highlight ABI 1 is unavailable or fails."""


@dataclass(frozen=True)
class HoverHighlightSnapshot:
    revision: int
    point_squares: tuple[tuple[float, float, float, float], ...]
    line_vertices: tuple[tuple[float, float], ...]
    tri_vertices: tuple[tuple[float, float], ...]
    point_color: tuple[float, float, float, float]
    line_color: tuple[float, float, float, float]
    face_color: tuple[float, float, float, float]


class _ProjectedPoint(C.Structure):
    _fields_ = [
        ("x", C.c_double),
        ("y", C.c_double),
        ("valid", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class _Span(C.Structure):
    _fields_ = [
        ("start", C.c_uint32),
        ("len", C.c_uint32),
    ]


class _TargetDesc(C.Structure):
    _fields_ = [
        ("point_start", C.c_uint32),
        ("point_count", C.c_uint32),
        ("polyline_start", C.c_uint32),
        ("polyline_count", C.c_uint32),
        ("triangle_start", C.c_uint32),
        ("triangle_count", C.c_uint32),
    ]


class _Request(C.Structure):
    _fields_ = [
        ("revision", C.c_uint64),
        ("min_revision", C.c_uint64),
        ("color", C.c_double * 4),
        ("choice", _TargetDesc),
        ("base", _TargetDesc),
        ("ext_ghost_polyline_start", C.c_uint32),
        ("ext_ghost_polyline_count", C.c_uint32),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class _PointSquare(C.Structure):
    _fields_ = [
        ("x0", C.c_double),
        ("y0", C.c_double),
        ("x1", C.c_double),
        ("y1", C.c_double),
    ]


class _Point2D(C.Structure):
    _fields_ = [
        ("x", C.c_double),
        ("y", C.c_double),
    ]


class _SnapshotMeta(C.Structure):
    _fields_ = [
        ("revision", C.c_uint64),
        ("point_square_count", C.c_uint64),
        ("line_vertex_count", C.c_uint64),
        ("tri_vertex_count", C.c_uint64),
        ("point_color", C.c_double * 4),
        ("line_color", C.c_double * 4),
        ("face_color", C.c_double * 4),
    ]


_bound_lib = None
_fn_snapshot = None


def _bind_native():
    global _bound_lib, _fn_snapshot
    try:
        lib = native_textfield.library()
    except RuntimeError as exc:
        raise HoverHighlightNativeError(
            "required native UI hover_highlight ABI 1 is unavailable"
        ) from exc
    if lib is _bound_lib and _fn_snapshot is not None:
        return _fn_snapshot
    try:
        abi = lib.narwhal_ui_hover_highlight_abi
        abi.argtypes, abi.restype = [], C.c_uint32
        if int(abi()) != ABI_VERSION:
            raise HoverHighlightNativeError("narwhal_ui_hover_highlight_abi mismatch")
        fn = lib.narwhal_ui_hover_highlight_snapshot
        fn.argtypes = [
            C.POINTER(_Request),
            C.c_size_t,
            C.POINTER(_ProjectedPoint),
            C.c_size_t,
            C.POINTER(_Span),
            C.c_size_t,
            C.POINTER(_PointSquare),
            C.c_size_t,
            C.POINTER(_Point2D),
            C.c_size_t,
            C.POINTER(_Point2D),
            C.c_size_t,
            C.POINTER(_SnapshotMeta),
            C.c_size_t,
        ]
        fn.restype = C.c_uint32
    except HoverHighlightNativeError:
        raise
    except (AttributeError, OSError) as exc:
        raise HoverHighlightNativeError(
            "narwhal_ui_core missing hover_highlight ABI 1 exports"
        ) from exc
    _bound_lib = lib
    _fn_snapshot = fn
    return fn


def _append_point(pts: list[tuple[float, float, int]], projected) -> None:
    if len(pts) >= MAX_PROJECTED_POINTS:
        raise HoverHighlightNativeError("projected point count exceeds native bound")
    if projected is None:
        pts.append((0.0, 0.0, 0))
    else:
        pts.append((float(projected[0]), float(projected[1]), 1))


def _pack_target(
    target,
    project_point,
    pts: list[tuple[float, float, int]],
    pls: list[tuple[int, int]],
) -> _TargetDesc:
    points, lines, tris = target
    point_start = len(pts)
    for w in points:
        _append_point(pts, project_point(w))
    point_count = len(pts) - point_start

    pl_start = len(pls)
    for pl in lines:
        if len(pls) >= MAX_POLYLINES:
            raise HoverHighlightNativeError("polyline count exceeds native bound")
        seg_start = len(pts)
        for w in pl:
            _append_point(pts, project_point(w))
        pls.append((seg_start, len(pts) - seg_start))
    pl_count = len(pls) - pl_start

    tri_start = len(pts)
    tri_count = 0
    for tri in tris:
        if len(tri) != 3:
            raise HoverHighlightNativeError("triangle input must have exactly 3 corners")
        for w in tri:
            _append_point(pts, project_point(w))
        tri_count += 1

    return _TargetDesc(
        point_start, point_count, pl_start, pl_count, tri_start, tri_count
    )


def compute_hover_snapshot(
    *,
    choice,
    base,
    ext_ghost=(),
    guide_present: bool = False,
    project_point,
    style_color: tuple[float, float, float, float],
    revision: int = 1,
    min_revision: int = 1,
) -> HoverHighlightSnapshot:
    """Compute a hover highlight snapshot via `narwhal_ui_core` (fail-closed)."""
    if (
        type(revision) is not int
        or revision < 0
        or revision > U64_MAX
        or type(min_revision) is not int
        or min_revision < 0
        or min_revision > U64_MAX
    ):
        raise HoverHighlightNativeError("revision values must be integers in 0..=2^64-1")
    fn = _bind_native()

    pts: list[tuple[float, float, int]] = []
    pls: list[tuple[int, int]] = []

    flags = FLAG_GUIDE_PRESENT if guide_present else 0
    if choice is not None:
        flags |= FLAG_HAS_CHOICE
        choice_desc = _pack_target(choice, project_point, pts, pls)
        base_desc = _TargetDesc()
    else:
        choice_desc = _TargetDesc()
        base_desc = _pack_target(base, project_point, pts, pls)

    ghost_start = len(pls)
    if not guide_present:
        for pl in ext_ghost:
            if len(pls) >= MAX_POLYLINES:
                raise HoverHighlightNativeError("polyline count exceeds native bound")
            seg_start = len(pts)
            for w in pl:
                _append_point(pts, project_point(w))
            pls.append((seg_start, len(pts) - seg_start))
    ghost_count = len(pls) - ghost_start

    if len(pts) > MAX_PROJECTED_POINTS or len(pls) > MAX_POLYLINES:
        raise HoverHighlightNativeError("hover input exceeds native safety bounds")

    pt_arr = (_ProjectedPoint * len(pts))() if pts else None
    for i, (x, y, valid) in enumerate(pts):
        pt_arr[i].x = x
        pt_arr[i].y = y
        pt_arr[i].valid = valid
        pt_arr[i].reserved = 0

    pl_arr = (_Span * len(pls))() if pls else None
    for i, (start, length) in enumerate(pls):
        pl_arr[i].start = start
        pl_arr[i].len = length

    rgba = tuple(float(c) for c in style_color)
    if len(rgba) != 4:
        raise HoverHighlightNativeError("style_color must be a 4-tuple RGBA")

    req = _Request(
        int(revision),
        int(min_revision),
        (C.c_double * 4)(*rgba),
        choice_desc,
        base_desc,
        ghost_start,
        ghost_count,
        flags,
        0,
    )
    meta = _SnapshotMeta()

    # Pass 1: sizing query (or immediate OK if snapshot is empty).
    status = int(
        fn(
            C.byref(req),
            C.sizeof(req),
            pt_arr,
            len(pts),
            pl_arr,
            len(pls),
            None,
            0,
            None,
            0,
            None,
            0,
            C.byref(meta),
            C.sizeof(meta),
        )
    )
    if status == STATUS_OK:
        return HoverHighlightSnapshot(
            revision=int(meta.revision),
            point_squares=(),
            line_vertices=(),
            tri_vertices=(),
            point_color=tuple(float(v) for v in meta.point_color),
            line_color=tuple(float(v) for v in meta.line_color),
            face_color=tuple(float(v) for v in meta.face_color),
        )
    if status != STATUS_ERR_SHORT:
        raise HoverHighlightNativeError(
            f"narwhal_ui_hover_highlight_snapshot failed (status={status})"
        )

    sq_n = int(meta.point_square_count)
    ln_n = int(meta.line_vertex_count)
    tr_n = int(meta.tri_vertex_count)
    if sq_n > MAX_OUTPUT_ITEMS or ln_n > MAX_OUTPUT_ITEMS or tr_n > MAX_OUTPUT_ITEMS:
        raise HoverHighlightNativeError("native hover snapshot output exceeds safety bound")

    sq_arr = (_PointSquare * sq_n)() if sq_n else None
    ln_arr = (_Point2D * ln_n)() if ln_n else None
    tr_arr = (_Point2D * tr_n)() if tr_n else None

    status = int(
        fn(
            C.byref(req),
            C.sizeof(req),
            pt_arr,
            len(pts),
            pl_arr,
            len(pls),
            sq_arr,
            sq_n,
            ln_arr,
            ln_n,
            tr_arr,
            tr_n,
            C.byref(meta),
            C.sizeof(meta),
        )
    )
    if status != STATUS_OK:
        raise HoverHighlightNativeError(
            f"narwhal_ui_hover_highlight_snapshot fill failed (status={status})"
        )

    return HoverHighlightSnapshot(
        revision=int(meta.revision),
        point_squares=tuple(
            (sq_arr[i].x0, sq_arr[i].y0, sq_arr[i].x1, sq_arr[i].y1) for i in range(sq_n)
        ),
        line_vertices=tuple((ln_arr[i].x, ln_arr[i].y) for i in range(ln_n)),
        tri_vertices=tuple((tr_arr[i].x, tr_arr[i].y) for i in range(tr_n)),
        point_color=tuple(float(v) for v in meta.point_color),
        line_color=tuple(float(v) for v in meta.line_color),
        face_color=tuple(float(v) for v in meta.face_color),
    )
