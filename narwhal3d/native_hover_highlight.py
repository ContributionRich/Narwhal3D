"""Fail-closed adapter for native/ui_core hover highlight snapshot ABI 1 (#826).

Host-only: reading selection_menu / hover_pick / gumball state, projecting points
through the caller's Blender `project_point` callback, and submitting the pixel
geometry to `gpu`. Choice-vs-base precedence, extrusion-ghost merge, point squares,
line/triangle validity, revision checks and alpha assembly live in
`native/ui_core/src/ui_hover_highlight_snapshot.rs`.
"""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass

from . import native_abi as A

ABI_VERSION = 1
U64_MAX = A.U64_MAX
MAX_PROJECTED_POINTS = 1_048_576
MAX_POLYLINES = 262_144
MAX_OUTPUT_ITEMS = 2_097_152
STATUS_OK, STATUS_ERR_ARG, STATUS_ERR_STALE, STATUS_ERR_SHORT, STATUS_ERR_BOUND = range(5)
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


_ns = globals()
_ProjectedPoint = A.struct("_ProjectedPoint", "x y:f64 valid reserved:u32")
_Span = A.struct("_Span", "start len:u32")
_TargetDesc = A.struct("_TargetDesc", "point_start point_count polyline_start polyline_count "
                       "triangle_start triangle_count:u32")
_Request = A.struct("_Request", "revision min_revision:u64 color:f64[4] choice base:_TargetDesc "
                    "ext_ghost_polyline_start ext_ghost_polyline_count flags reserved:u32", _ns)
_PointSquare = A.struct("_PointSquare", "x0 y0 x1 y1:f64")
_Point2D = A.struct("_Point2D", "x y:f64")
_SnapshotMeta = A.struct("_SnapshotMeta", "revision point_square_count line_vertex_count "
                         "tri_vertex_count:u64 point_color line_color face_color:f64[4]")

_binding = A.Binding(
    HoverHighlightNativeError, A.ui_core,
    {"narwhal_ui_hover_highlight_snapshot": "u32: *_Request usize *_ProjectedPoint usize *_Span "
     "usize *_PointSquare usize *_Point2D usize *_Point2D usize *_SnapshotMeta usize"},
    abi=(("narwhal_ui_hover_highlight_abi", ABI_VERSION),), ns=_ns,
    unavailable="required native UI hover_highlight ABI 1 is unavailable",
    missing="narwhal_ui_core missing hover_highlight ABI 1 exports",
    mismatch="narwhal_ui_hover_highlight_abi mismatch",
)


def _bind_native():
    _binding()
    return _binding.fns[0]


def _append_point(pts, projected) -> None:
    if len(pts) >= MAX_PROJECTED_POINTS:
        raise HoverHighlightNativeError("projected point count exceeds native bound")
    pts.append((0.0, 0.0, 0) if projected is None else (float(projected[0]), float(projected[1]), 1))


def _append_polyline(pl, project_point, pts, pls) -> None:
    if len(pls) >= MAX_POLYLINES:
        raise HoverHighlightNativeError("polyline count exceeds native bound")
    seg_start = len(pts)
    for w in pl:
        _append_point(pts, project_point(w))
    pls.append((seg_start, len(pts) - seg_start))


def _pack_target(target, project_point, pts, pls):
    points, lines, tris = target
    point_start = len(pts)
    for w in points:
        _append_point(pts, project_point(w))
    point_count = len(pts) - point_start
    pl_start = len(pls)
    for pl in lines:
        _append_polyline(pl, project_point, pts, pls)
    tri_start, tri_count = len(pts), 0
    for tri in tris:
        if len(tri) != 3:
            raise HoverHighlightNativeError("triangle input must have exactly 3 corners")
        for w in tri:
            _append_point(pts, project_point(w))
        tri_count += 1
    return _TargetDesc(point_start, point_count, pl_start, len(pls) - pl_start, tri_start, tri_count)


def compute_hover_snapshot(*, choice, base, ext_ghost=(), guide_present: bool = False,
                           project_point, style_color, revision: int = 1,
                           min_revision: int = 1) -> HoverHighlightSnapshot:
    """Compute a hover highlight snapshot via `narwhal_ui_core` (fail-closed)."""
    for value in (revision, min_revision):
        if type(value) is not int or not 0 <= value <= U64_MAX:
            raise HoverHighlightNativeError("revision values must be integers in 0..=2^64-1")
    fn = _bind_native()
    pts: list[tuple[float, float, int]] = []
    pls: list[tuple[int, int]] = []
    flags = FLAG_GUIDE_PRESENT if guide_present else 0
    if choice is not None:
        flags |= FLAG_HAS_CHOICE
        choice_desc, base_desc = _pack_target(choice, project_point, pts, pls), _TargetDesc()
    else:
        choice_desc, base_desc = _TargetDesc(), _pack_target(base, project_point, pts, pls)
    ghost_start = len(pls)
    if not guide_present:
        for pl in ext_ghost:
            _append_polyline(pl, project_point, pts, pls)
    if len(pts) > MAX_PROJECTED_POINTS or len(pls) > MAX_POLYLINES:
        raise HoverHighlightNativeError("hover input exceeds native safety bounds")
    pt_arr = (_ProjectedPoint * len(pts))(*((x, y, v, 0) for x, y, v in pts)) if pts else None
    pl_arr = (_Span * len(pls))(*pls) if pls else None
    rgba = tuple(float(c) for c in style_color)
    if len(rgba) != 4:
        raise HoverHighlightNativeError("style_color must be a 4-tuple RGBA")
    req = _Request(int(revision), int(min_revision), (C.c_double * 4)(*rgba), choice_desc,
                   base_desc, ghost_start, len(pls) - ghost_start, flags, 0)
    meta = _SnapshotMeta()

    def call(sq, sq_n, ln, ln_n, tr, tr_n):
        return int(fn(C.byref(req), C.sizeof(req), pt_arr, len(pts), pl_arr, len(pls),
                      sq, sq_n, ln, ln_n, tr, tr_n, C.byref(meta), C.sizeof(meta)))

    status = call(None, 0, None, 0, None, 0)  # sizing pass; OK means an empty snapshot
    sq_arr = ln_arr = tr_arr = None
    if status != STATUS_OK:
        if status != STATUS_ERR_SHORT:
            raise HoverHighlightNativeError(
                f"narwhal_ui_hover_highlight_snapshot failed (status={status})")
        sq_n, ln_n, tr_n = (int(meta.point_square_count), int(meta.line_vertex_count),
                            int(meta.tri_vertex_count))
        if max(sq_n, ln_n, tr_n) > MAX_OUTPUT_ITEMS:
            raise HoverHighlightNativeError("native hover snapshot output exceeds safety bound")
        sq_arr = (_PointSquare * sq_n)() if sq_n else None
        ln_arr = (_Point2D * ln_n)() if ln_n else None
        tr_arr = (_Point2D * tr_n)() if tr_n else None
        status = call(sq_arr, sq_n, ln_arr, ln_n, tr_arr, tr_n)
        if status != STATUS_OK:
            raise HoverHighlightNativeError(
                f"narwhal_ui_hover_highlight_snapshot fill failed (status={status})")
    return HoverHighlightSnapshot(
        revision=int(meta.revision),
        point_squares=tuple((s.x0, s.y0, s.x1, s.y1) for s in sq_arr or ()),
        line_vertices=tuple((p.x, p.y) for p in ln_arr or ()),
        tri_vertices=tuple((p.x, p.y) for p in tr_arr or ()),
        point_color=tuple(float(v) for v in meta.point_color),
        line_color=tuple(float(v) for v in meta.line_color),
        face_color=tuple(float(v) for v in meta.face_color),
    )
