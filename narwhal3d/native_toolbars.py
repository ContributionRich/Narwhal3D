"""Thin fail-closed ctypes adapter for Rust toolbar tab-row & scroll layout (#371).

Python owns only ctypes FFI, weakref handle cleanup, and host-facing dict/tuple
conversion. Missing or ABI-mismatched `narwhal_ui_core` fails closed; no Python
fallback layout engine exists here.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
import json
import math
from pathlib import Path
import sys
import weakref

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

OP_CREATE_CATEGORY_SCROLL = 0
OP_PUBLISH_CATEGORY_SCROLL = 1
OP_CREATE_CONTEXT_SCROLL = 2
OP_PUBLISH_CONTEXT_SCROLL = 3
OP_CREATE_TAB_ROW = 4
OP_CREATE_CATEGORY_BOXES = 5
OP_CREATE_SCROLL_CELLS = 6
OP_DESTROY = 7

HIT_NONE = 0
HIT_CELL = 1
HIT_FLYOUT = 2

HIT_FLAG_TAB_ROW = 1 << 0
HIT_FLAG_CHECK_FLYOUT = 1 << 1

_LIMIT = 8 * 1024 * 1024
Rect = C.c_double * 4


class ToolbarCellInput(C.Structure):
    _fields_ = [("index", C.c_uint64), ("rect", Rect)]


class ToolbarCell(C.Structure):
    _fields_ = [("index", C.c_uint64), ("rect", Rect), ("hit_rect", Rect)]


class ToolbarHit(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("reserved", C.c_uint32),
        ("index", C.c_int64),
        ("rect", Rect),
        ("hit_rect", Rect),
    ]


class ToolbarRequest(C.Structure):
    _fields_ = [
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("count", C.c_uint64),
        ("columns", C.c_uint64),
        ("viewport", Rect),
        ("offset", C.c_double),
        ("x_offset", C.c_double),
        ("item_size", C.c_double),
        ("gap", C.c_double),
        ("pad", C.c_double),
        ("width", C.c_double),
        ("x0", C.c_double),
        ("row_top", C.c_double),
        ("row_h", C.c_double),
    ]


class ToolbarReply(C.Structure):
    _fields_ = [
        ("handle", C.c_uint64),
        ("revision", C.c_uint64),
        ("cell_count", C.c_uint64),
        ("total", C.c_uint64),
        ("hidden", C.c_uint64),
        ("offset", C.c_double),
        ("max_offset", C.c_double),
        ("content_extent", C.c_double),
        ("x_offset", C.c_double),
        ("max_x_offset", C.c_double),
        ("content_width", C.c_double),
        ("viewport", Rect),
        ("row_top", C.c_double),
        ("row_h", C.c_double),
    ]


_bound = None


def library():
    """Return the bound `narwhal_ui_core` library or raise RuntimeError."""
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("toolbar layout requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_toolbar_abi.argtypes = []
        lib.narwhal_ui_toolbar_abi.restype = C.c_uint32
        if lib.narwhal_ui_toolbar_abi() != 1:
            raise RuntimeError("toolbar layout ABI mismatch")
        lib.narwhal_ui_toolbar_apply.argtypes = [
            C.c_uint64, C.POINTER(ToolbarRequest), C.c_size_t,
            C.POINTER(C.c_double), C.c_size_t,
            C.POINTER(ToolbarCellInput), C.c_size_t,
            C.POINTER(ToolbarReply), C.c_size_t,
        ]
        lib.narwhal_ui_toolbar_apply.restype = C.c_uint32
        lib.narwhal_ui_toolbar_read.argtypes = [
            C.c_uint64, C.c_uint64, C.c_size_t,
            C.POINTER(ToolbarCell), C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_toolbar_read.restype = C.c_uint32
        lib.narwhal_ui_toolbar_hit.argtypes = [
            C.c_uint64, C.c_uint64, C.c_double, C.c_double,
            C.c_uint32, C.c_double, C.c_double, C.c_double,
            C.POINTER(ToolbarHit), C.c_size_t,
        ]
        lib.narwhal_ui_toolbar_hit.restype = C.c_uint32
        lib.narwhal_ui_toolbar_query.argtypes = [
            C.c_uint32, C.c_void_p, C.c_size_t,
            C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_toolbar_query.restype = C.c_uint32
    except (AttributeError, RuntimeError) as exc:
        raise RuntimeError("UI core lacks supported toolbar ABI 1") from exc
    _bound = lib
    return lib


def _finite(value, label="value"):
    v = float(value)
    if not math.isfinite(v):
        raise ValueError(f"{label} must be finite")
    return v


def _rect(values):
    x0, y0, x1, y1 = values
    return Rect(_finite(x0, "x0"), _finite(y0, "y0"), _finite(x1, "x1"), _finite(y1, "y1"))


def _destroy(lib, handle):
    if not handle:
        return
    req = ToolbarRequest(op=OP_DESTROY)
    reply = ToolbarReply()
    lib.narwhal_ui_toolbar_apply(
        handle, C.byref(req), C.sizeof(req),
        None, 0, None, 0, C.byref(reply), C.sizeof(reply),
    )


def _read_cells(lib, handle, revision, count):
    if count == 0:
        return (), ()
    arr = (ToolbarCell * count)()
    total = C.c_size_t()
    rc = lib.narwhal_ui_toolbar_read(handle, revision, 0, arr, count, C.byref(total))
    if rc != 0 or total.value != count:
        raise RuntimeError(f"native toolbar read failed: status {rc}")
    cells = tuple((int(c.index), c.rect[0], c.rect[1], c.rect[2], c.rect[3]) for c in arr)
    hits = tuple((int(c.index), c.hit_rect[0], c.hit_rect[1], c.hit_rect[2], c.hit_rect[3]) for c in arr)
    return cells, hits


class ToolbarSnapshot:
    """Reusable native handle for an immutable revisioned toolbar layout snapshot."""

    def __init__(self):
        self._lib = library()
        self._handle = 0
        self._revision = 0
        self._finalizer = None
        self.reply = None
        self.names = ()

    def publish_category_scroll(self, names, viewport, offset=0.0, *, button_w=80.0, gap=3.0, pad=7.0):
        names = tuple(names or ())
        op = OP_PUBLISH_CATEGORY_SCROLL if self._handle else OP_CREATE_CATEGORY_SCROLL
        req = ToolbarRequest(
            op=op, count=len(names), viewport=_rect(viewport),
            offset=_finite(offset, "offset"), item_size=_finite(button_w, "button_w"),
            gap=_finite(gap, "gap"), pad=_finite(pad, "pad"),
        )
        reply = ToolbarReply()
        rc = self._lib.narwhal_ui_toolbar_apply(
            self._handle, C.byref(req), C.sizeof(req),
            None, 0, None, 0, C.byref(reply), C.sizeof(reply),
        )
        if rc == 1:
            raise ValueError("category width must be positive; gap/padding nonnegative")
        if rc != 0:
            raise RuntimeError(f"native toolbar apply failed: status {rc}")
        if not self._handle:
            self._handle = int(reply.handle)
            self._finalizer = weakref.finalize(self, _destroy, self._lib, self._handle)
        self._revision = int(reply.revision)
        self.reply = reply
        self.names = names
        return _read_cells(self._lib, self._handle, self._revision, int(reply.cell_count))

    def hit_tab_name(self, x, y):
        if not self._handle or not self.names:
            return None
        out = ToolbarHit()
        rc = self._lib.narwhal_ui_toolbar_hit(
            self._handle, self._revision, _finite(x, "x"), _finite(y, "y"),
            HIT_FLAG_TAB_ROW, 0.0, 0.0, 0.0, C.byref(out), C.sizeof(out),
        )
        if rc != 0:
            raise RuntimeError(f"native toolbar hit failed: status {rc}")
        if out.kind == HIT_NONE or not (0 <= out.index < len(self.names)):
            return None
        return self.names[out.index]

    def close(self):
        if self._finalizer is not None:
            self._finalizer()
            self._finalizer = None
        self._handle = 0
        self._revision = 0


def query(op, **arguments):
    payload = json.dumps(arguments, ensure_ascii=True, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if not 0 < len(payload) <= _LIMIT:
        raise ValueError("toolbar query input exceeds transport budget")
    lib = library()
    src = C.create_string_buffer(payload)
    needed = C.c_size_t()
    rc = lib.narwhal_ui_toolbar_query(op, src, len(payload), None, 0, C.byref(needed))
    if rc == 1:
        raise ValueError("invalid toolbar query argument")
    if rc != 0 or not 0 < needed.value <= _LIMIT:
        raise RuntimeError(f"native toolbar query sizing failed: status {rc}")
    buf = C.create_string_buffer(needed.value)
    got = C.c_size_t()
    rc = lib.narwhal_ui_toolbar_query(op, src, len(payload), buf, needed.value, C.byref(got))
    if rc != 0 or got.value != needed.value:
        raise RuntimeError(f"native toolbar query read failed: status {rc}")
    return json.loads(buf.raw.decode("utf-8"))


def _oneshot(req, widths=None, raw_cells=None):
    lib = library()
    w_arr = (C.c_double * len(widths))(*widths) if widths else None
    c_arr = (ToolbarCellInput * len(raw_cells))(*raw_cells) if raw_cells else None
    reply = ToolbarReply()
    rc = lib.narwhal_ui_toolbar_apply(
        0, C.byref(req), C.sizeof(req),
        w_arr, len(widths or ()), c_arr, len(raw_cells or ()),
        C.byref(reply), C.sizeof(reply),
    )
    if rc == 1:
        raise ValueError("invalid toolbar layout metrics")
    if rc != 0:
        raise RuntimeError(f"native toolbar apply failed: status {rc}")
    try:
        cells, hits = _read_cells(lib, int(reply.handle), int(reply.revision), int(reply.cell_count))
        return reply, cells, hits
    finally:
        _destroy(lib, int(reply.handle))


def tab_row_boxes(names, text_widths, width, pad_x=10.0):
    pairs = list(zip(names or (), text_widths or ()))
    widths = [_finite(w, "text_width") for _, w in pairs]
    req = ToolbarRequest(
        op=OP_CREATE_TAB_ROW, width=_finite(width, "width"),
        pad=_finite(pad_x, "pad_x"), row_top=18.0, row_h=18.0,
    )
    _, cells, _ = _oneshot(req, widths=widths)
    return [(pairs[i][0], x0, x1) for i, x0, _y0, x1, _y1 in cells]


def category_boxes(names, width, button_w, gap=2.0, x0=0.0):
    names = tuple(names or ())
    req = ToolbarRequest(
        op=OP_CREATE_CATEGORY_BOXES, count=len(names),
        width=_finite(width, "width"), item_size=_finite(button_w, "button_w"),
        gap=_finite(gap, "gap"), x0=_finite(x0, "x0"), row_top=18.0, row_h=18.0,
    )
    _, cells, _ = _oneshot(req)
    return [(names[i], cx0, cx1) for i, cx0, _y0, cx1, _y1 in cells]


def hit_tab_row(x, y, boxes, row_top, row_h=18.0):
    boxes = list(boxes or ())
    if not boxes:
        return None
    xv = _finite(x, "x")
    yv = _finite(y, "y")
    rt = _finite(row_top, "row_top")
    rh = _finite(row_h, "row_h")
    if rh < 0.0:
        return None
    if rh == 0.0:
        if yv != rt:
            return None
        cell_bot = rt - 1.0
    else:
        cell_bot = rt - rh
    xs0 = [_finite(x0, "x0") for _name, x0, _x1 in boxes]
    xs1 = [_finite(x1, "x1") for _name, _x0, x1 in boxes]
    raw = [ToolbarCellInput(index=i, rect=Rect(x0, cell_bot, x1, rt))
           for i, (x0, x1) in enumerate(zip(xs0, xs1))]
    vp = Rect(min(xs0), cell_bot, max(xs1), rt)
    lib = library()
    c_arr = (ToolbarCellInput * len(raw))(*raw)
    req = ToolbarRequest(op=OP_CREATE_SCROLL_CELLS, viewport=vp)
    reply = ToolbarReply()
    rc = lib.narwhal_ui_toolbar_apply(
        0, C.byref(req), C.sizeof(req), None, 0, c_arr, len(raw), C.byref(reply), C.sizeof(reply),
    )
    if rc != 0:
        raise RuntimeError(f"native hit_tab_row apply failed: status {rc}")
    try:
        out = ToolbarHit()
        rc = lib.narwhal_ui_toolbar_hit(
            int(reply.handle), int(reply.revision), xv, yv,
            HIT_FLAG_TAB_ROW, 0.0, 0.0, 0.0, C.byref(out), C.sizeof(out),
        )
        if rc != 0:
            raise RuntimeError(f"native hit_tab_row failed: status {rc}")
        return boxes[out.index][0] if out.kind != HIT_NONE and 0 <= out.index < len(boxes) else None
    finally:
        _destroy(lib, int(reply.handle))


def scroll_cells(viewport, cells):
    raw = [ToolbarCellInput(index=int(i), rect=_rect((x0, y0, x1, y1))) for i, x0, y0, x1, y1 in cells]
    req = ToolbarRequest(op=OP_CREATE_SCROLL_CELLS, viewport=_rect(viewport))
    _, vis, hits = _oneshot(req, raw_cells=raw)
    return {"viewport": tuple(viewport), "cells": vis, "hit_cells": hits}


def category_scroll_layout(names, viewport, offset=0.0, *, button_w=80.0, gap=3.0, pad=7.0):
    names = tuple(names or ())
    req = ToolbarRequest(
        op=OP_CREATE_CATEGORY_SCROLL, count=len(names), viewport=_rect(viewport),
        offset=_finite(offset, "offset"), item_size=_finite(button_w, "button_w"),
        gap=_finite(gap, "gap"), pad=_finite(pad, "pad"),
    )
    reply, vis, hits = _oneshot(req)
    return {
        "viewport": tuple(viewport), "cells": vis, "hit_cells": hits,
        "offset": reply.offset, "max_offset": reply.max_offset,
        "content_extent": reply.content_extent, "total": int(reply.total),
    }


def context_scroll_layout(n_buttons, viewport, offset=0.0, *, cell=35.0, columns=3, gap=3.0, pad=4.0, x_offset=0.0):
    if columns < 1 or int(columns) != columns:
        raise ValueError("positive cell/integer columns and nonnegative gap/padding required")
    req = ToolbarRequest(
        op=OP_CREATE_CONTEXT_SCROLL, count=max(0, int(n_buttons)), columns=int(columns),
        viewport=_rect(viewport), offset=_finite(offset, "offset"),
        x_offset=_finite(x_offset, "x_offset"), item_size=_finite(cell, "cell"),
        gap=_finite(gap, "gap"), pad=_finite(pad, "pad"),
    )
    reply, vis, hits = _oneshot(req)
    return {
        "viewport": tuple(viewport), "cells": vis, "hit_cells": hits,
        "offset": reply.offset, "max_offset": reply.max_offset,
        "content_extent": reply.content_extent, "total": int(reply.total),
        "x_offset": reply.x_offset, "max_x_offset": reply.max_x_offset,
        "content_width": reply.content_width,
    }


def hit_scroll(x, y, layout):
    cells = layout["hit_cells"]
    if not cells:
        return None
    raw = [ToolbarCellInput(index=int(i), rect=_rect((x0, y0, x1, y1))) for i, x0, y0, x1, y1 in cells]
    lib = library()
    c_arr = (ToolbarCellInput * len(raw))(*raw)
    req = ToolbarRequest(op=OP_CREATE_SCROLL_CELLS, viewport=_rect(layout["viewport"]))
    reply = ToolbarReply()
    rc = lib.narwhal_ui_toolbar_apply(
        0, C.byref(req), C.sizeof(req), None, 0, c_arr, len(raw), C.byref(reply), C.sizeof(reply),
    )
    if rc != 0:
        raise RuntimeError(f"native hit_scroll apply failed: status {rc}")
    try:
        out = ToolbarHit()
        rc = lib.narwhal_ui_toolbar_hit(
            int(reply.handle), int(reply.revision), _finite(x, "x"), _finite(y, "y"),
            0, 0.0, 0.0, 0.0, C.byref(out), C.sizeof(out),
        )
        if rc != 0:
            raise RuntimeError(f"native hit_scroll failed: status {rc}")
        return int(out.index) if out.kind != HIT_NONE else None
    finally:
        _destroy(lib, int(reply.handle))


def context_scroll_action_at(x, y, layout, buttons, pad=2.0, mark=5.0, hot=12.0):
    cells = layout["cells"]
    if not cells or not buttons:
        return None
    raw = [ToolbarCellInput(index=int(i), rect=_rect((x0, y0, x1, y1))) for i, x0, y0, x1, y1 in cells]
    lib = library()
    c_arr = (ToolbarCellInput * len(raw))(*raw)
    req = ToolbarRequest(op=OP_CREATE_SCROLL_CELLS, viewport=_rect(layout["viewport"]))
    reply = ToolbarReply()
    rc = lib.narwhal_ui_toolbar_apply(
        0, C.byref(req), C.sizeof(req), None, 0, c_arr, len(raw), C.byref(reply), C.sizeof(reply),
    )
    if rc != 0:
        raise RuntimeError(f"native context_scroll_action_at apply failed: status {rc}")
    try:
        out = ToolbarHit()
        rc = lib.narwhal_ui_toolbar_hit(
            int(reply.handle), int(reply.revision), _finite(x, "x"), _finite(y, "y"),
            HIT_FLAG_CHECK_FLYOUT, _finite(pad, "pad"), _finite(mark, "mark"), _finite(hot, "hot"),
            C.byref(out), C.sizeof(out),
        )
        if rc != 0:
            raise RuntimeError(f"native context_scroll_action_at hit failed: status {rc}")
        if out.kind == HIT_NONE or not (0 <= out.index < len(buttons)):
            return None
        has_link = bool(getattr(buttons[out.index], "link", None))
        return (int(out.index), "flyout" if (out.kind == HIT_FLYOUT and has_link) else "command")
    finally:
        _destroy(lib, int(reply.handle))
