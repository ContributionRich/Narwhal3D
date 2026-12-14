"""Thin fail-closed ctypes adapter for the Rust Layers panel core (#374).

Layout, bounded scroll, hit-testing, Unicode casefold filtering, and interaction
state transitions live in `native/ui_core/src/layers_panel.rs`. Missing libraries
or ABI mismatches fail closed without any Python fallback.
"""
from __future__ import annotations

import ctypes as C

from . import native_abi as A

LAYOUT_OP_LIST = 0
LAYOUT_OP_LAYERS = 1
LAYOUT_OP_SCROLL = 2
LAYOUT_OP_COLUMN_GEOM = 3
LAYOUT_FLAG_HAS_WIDTH = 1 << 0

HIT_OP_ROW = 0
HIT_OP_COLUMN = 1
HIT_OP_SCROLL = 2
HIT_OP_BOX = 3
HIT_OP_ROW_AND_COLUMN = 4

INTERACT_OP_PRESS = 0
INTERACT_OP_CLICK = 1
INTERACT_OP_RENAME_KEY = 2
INTERACT_OP_SEARCH_KEY = 3
INTERACT_OP_SCROLL_STEP = 4
INTERACT_FLAG_ACTIVE = 1 << 0
INTERACT_FLAG_SHIFT = 1 << 1

ACTION_NONE = 0
ACTION_BEGIN_RENAME = 1
ACTION_SET_CURRENT = 2
ACTION_TOGGLE_VISIBLE = 3
ACTION_TOGGLE_LOCKED = 4
ACTION_PICK_COLOR = 5
ACTION_OPEN_MENU = 6
PRESS_FLAG_COMMIT_RENAME_FIRST = 1 << 0

KEY_ACTION_UNHANDLED = 0
KEY_ACTION_COMMIT = 1
KEY_ACTION_COMMIT_AND_NEW = 2
KEY_ACTION_CANCEL = 3
KEY_ACTION_BACKSPACE = 4
KEY_ACTION_DELETE = 5
KEY_ACTION_SELECT_ALL = 6
KEY_ACTION_MOVE_LEFT = 7
KEY_ACTION_MOVE_RIGHT = 8
KEY_ACTION_HOME = 9
KEY_ACTION_END = 10
KEY_ACTION_INSERT = 11
KEY_ACTION_NOOP_HANDLED = 12
KEY_ACTION_BLUR = 13
KEY_ACTION_CLEAR_AND_BLUR = 14
KEY_FLAG_SELECT = 1 << 0

_KEY_KINDS = {
    "enter": 1, "tab": 2, "insert": 3, "esc": 4, "back": 5, "delete": 6,
    "select_all": 7, "left": 8, "right": 9, "home": 10, "end": 11,
    "char": 12, "paste": 13,
}

Rect4 = C.c_double * 4


_ns = globals()
LayersMetrics = A.struct(
    "LayersMetrics", "header_h row_h name_col_w narrow_col_w search_h search_pad:f64 "
    "column_count reserved:u32", _ns)
LayersCell = A.struct("LayersCell", "index:i64 rect:f64[4]", _ns)
LayersDivider = A.struct("LayersDivider", "x y0 y1:f64", _ns)
LayersLayoutRequest = A.struct(
    "LayersLayoutRequest", "op flags:u32 body:f64[4] offset width:f64 n_rows column_index:i64 "
    "metrics:LayersMetrics", _ns)
LayersLayoutReply = A.struct(
    "LayersLayoutReply", "has_search reserved:u32 search header viewport list cell_rect:f64[4] "
    "name_col_width col_x0 col_x1 offset max_offset content_extent:f64 total cell_count "
    "divider_count:u64", _ns)
LayersHitRequest = A.struct(
    "LayersHitRequest", "op flags:u32 x y:f64 box_rect:f64[4] metrics:LayersMetrics", _ns)
LayersHitReply = A.struct("LayersHitReply", "hit reserved:u32 row_index column_index:i64", _ns)
LayersInteractRequest = A.struct(
    "LayersInteractRequest", "op flags:u32 row_index column_index row_count column_count:i64 "
    "key_kind reserved:u32 now last_click_time:f64 last_click_row:i64 double_click_seconds offset "
    "max_offset direction row_h:f64", _ns)
LayersInteractReply = A.struct(
    "LayersInteractReply", "action flags:u32 new_last_click_time:f64 new_last_click_row:i64 "
    "new_offset:f64", _ns)

library = A.Binding(
    RuntimeError, A.ui_core,
    {
        "narwhal_ui_layers_panel_layout": "u32: *LayersLayoutRequest usize *i64 usize *LayersCell "
        "*LayersCell usize *LayersDivider usize *LayersLayoutReply usize",
        "narwhal_ui_layers_panel_hit": "u32: *LayersHitRequest usize *LayersCell usize *LayersCell "
        "usize *LayersHitReply usize",
        "narwhal_ui_layers_panel_filter": "u32: *u8 usize *u8 usize *u64 usize *u64 usize *usize",
        "narwhal_ui_layers_panel_interact": "u32: *LayersInteractRequest usize *LayersInteractReply usize",
    },
    abi=(("narwhal_ui_layers_panel_abi", 1),), ns=_ns,
    missing="required native Layers panel ABI 1 unavailable: {exc}",
    mismatch="required native Layers panel ABI 1 unavailable: unsupported native Layers panel ABI version",
)


def make_metrics(header_h, row_h, name_col_w, narrow_col_w, search_h, search_pad, count=6):
    return LayersMetrics(
        float(header_h), float(row_h), float(name_col_w), float(narrow_col_w),
        float(search_h), float(search_pad), int(count), 0,
    )


def _rect4(b):
    return Rect4(float(b[0]), float(b[1]), float(b[2]), float(b[3]))


def _t4(r):
    return (r[0], r[1], r[2], r[3])


def _column_geom(index, width, count, metrics, row_box=(0.0, 0.0, 0.0, 0.0), want_divs=False):
    lib = library()
    flags = LAYOUT_FLAG_HAS_WIDTH if width is not None else 0
    req = LayersLayoutRequest(
        LAYOUT_OP_COLUMN_GEOM, flags, _rect4(row_box), 0.0,
        0.0 if width is None else float(width), 0, int(index), metrics,
    )
    rep = LayersLayoutReply()
    divs = (LayersDivider * max(0, int(count) - 1))() if want_divs else None
    cap = len(divs) if divs is not None else 0
    rc = lib.narwhal_ui_layers_panel_layout(
        C.byref(req), C.sizeof(req), None, 0, None, None, 0, divs, cap,
        C.byref(rep), C.sizeof(rep),
    )
    if rc != 0:
        raise RuntimeError(f"native layers column geometry failed (rc={rc})")
    return rep, ([divs[i].x for i in range(rep.divider_count)] if want_divs else [])


def name_column_width(width, count, metrics):
    return _column_geom(0, width, count, metrics)[0].name_col_width


def column_x(index, width, count, metrics):
    rep = _column_geom(index, width, count, metrics)[0]
    return (rep.col_x0, rep.col_x1)


def column_dividers(count, width, metrics):
    return _column_geom(0, width, count, metrics, want_divs=True)[1]


def cell(row_box, index, count, metrics):
    return _t4(_column_geom(index, None, count, metrics, row_box=row_box)[0].cell_rect)


def _run_layout(op, body, metrics, n_rows=0, indices=None, offset=0.0):
    lib = library()
    idx_arr = None
    idx_n = 0
    if indices is not None:
        idx_list = [int(i) for i in indices]
        idx_n = len(idx_list)
        if idx_n:
            idx_arr = (C.c_int64 * idx_n)(*idx_list)
    req = LayersLayoutRequest(op, 0, _rect4(body), float(offset), 0.0, int(n_rows), 0, metrics)
    rep = LayersLayoutReply()
    rc = lib.narwhal_ui_layers_panel_layout(
        C.byref(req), C.sizeof(req), idx_arr, idx_n, None, None, 0, None, 0,
        C.byref(rep), C.sizeof(rep),
    )
    if rc != 0:
        raise RuntimeError(f"native layers layout failed (rc={rc})")
    n_cells = int(rep.cell_count)
    n_divs = int(rep.divider_count)
    cells = (LayersCell * n_cells)() if n_cells else None
    hits = (LayersCell * n_cells)() if (n_cells and op == LAYOUT_OP_SCROLL) else None
    divs = (LayersDivider * n_divs)() if n_divs else None
    if n_cells or n_divs:
        rc = lib.narwhal_ui_layers_panel_layout(
            C.byref(req), C.sizeof(req), idx_arr, idx_n, cells, hits, n_cells,
            divs, n_divs, C.byref(rep), C.sizeof(rep),
        )
        if rc != 0:
            raise RuntimeError(f"native layers layout read failed (rc={rc})")
    div_list = [(divs[i].x, divs[i].y0, divs[i].y1) for i in range(n_divs)]
    if op == LAYOUT_OP_SCROLL:
        return {
            "search": _t4(rep.search) if rep.has_search else None,
            "header": _t4(rep.header),
            "viewport": _t4(rep.viewport),
            "list": _t4(rep.list),
            "dividers": div_list,
            "cells": tuple((cells[i].index, *cells[i].rect) for i in range(n_cells)),
            "hit_cells": tuple((hits[i].index, *hits[i].rect) for i in range(n_cells)),
            "offset": rep.offset,
            "max_offset": rep.max_offset,
            "content_extent": rep.content_extent,
            "total": int(rep.total),
        }
    out = {
        "header": _t4(rep.header),
        "rows": [_t4(cells[i].rect) for i in range(n_cells)],
        "dividers": div_list,
        "list": _t4(rep.list),
    }
    if op == LAYOUT_OP_LAYERS:
        out["search"] = _t4(rep.search) if rep.has_search else None
    return out


def list_layout(body, n_rows, metrics):
    return _run_layout(LAYOUT_OP_LIST, body, metrics, n_rows=n_rows)


def layers_layout(body, n_rows, metrics):
    return _run_layout(LAYOUT_OP_LAYERS, body, metrics, n_rows=n_rows)


def layers_scroll_layout(body, indices, offset, metrics):
    if metrics.row_h <= 0.0:
        raise ValueError("layer row height must be positive")
    return _run_layout(LAYOUT_OP_SCROLL, body, metrics, indices=indices, offset=offset)


def _cells_array(rows):
    n = len(rows)
    if not n:
        return None, 0
    arr = (LayersCell * n)()
    for i, r in enumerate(rows):
        if len(r) == 5:
            arr[i] = LayersCell(int(r[0]), _rect4(r[1:]))
        else:
            arr[i] = LayersCell(i, _rect4(r))
    return arr, n


def _hit(name, op, flags, x, y, box, metrics, cells=(None, 0), hits=(None, 0)):
    req = LayersHitRequest(op, flags, float(x), float(y), box, metrics)
    rep = LayersHitReply()
    rc = library().narwhal_ui_layers_panel_hit(
        C.byref(req), C.sizeof(req), *cells, *hits, C.byref(rep), C.sizeof(rep),
    )
    if rc != 0:
        raise RuntimeError(f"native layers {name} failed (rc={rc})")
    return rep


def hit_row(x, y, rows, metrics):
    rep = _hit("hit_row", HIT_OP_ROW, 0, x, y, Rect4(), metrics, _cells_array(rows))
    return int(rep.row_index) if rep.hit else None


def hit_column(x, row_box, metrics):
    rep = _hit("hit_column", HIT_OP_COLUMN, 0, x, 0.0, _rect4(row_box), metrics)
    return int(rep.column_index) if rep.hit else None


def hit_row_and_column(x, y, rows, metrics):
    rep = _hit("hit_row_and_column", HIT_OP_ROW_AND_COLUMN, 0, x, y, Rect4(), metrics,
               _cells_array(rows))
    return (int(rep.row_index), int(rep.column_index)) if rep.hit else None


def layers_scroll_hit(x, y, layout, metrics):
    rep = _hit("scroll_hit", HIT_OP_SCROLL, 0, x, y, Rect4(), metrics,
               _cells_array(layout["cells"]), _cells_array(layout["hit_cells"]))
    return (int(rep.row_index), int(rep.column_index)) if rep.hit else None


def box_at(x, y, box, active):
    if box is None:
        return False
    flags = INTERACT_FLAG_ACTIVE if active else 0
    return bool(_hit("box_at", HIT_OP_BOX, flags, x, y, _rect4(box), LayersMetrics()).hit)


def filter_layer_indices(names, query):
    lib = library()
    q_bytes = (query or "").encode("utf-8")
    q_arr = (C.c_uint8 * len(q_bytes)).from_buffer_copy(q_bytes) if q_bytes else None
    encoded = [(n or "").encode("utf-8") for n in names]
    n_count = len(encoded)
    blob = b"".join(encoded)
    n_arr = (C.c_uint8 * len(blob)).from_buffer_copy(blob) if blob else None
    offs = None
    if n_count:
        offs = (C.c_uint64 * (n_count + 1))()
        pos = 0
        for i, item in enumerate(encoded):
            offs[i] = pos
            pos += len(item)
        offs[n_count] = pos
    out_count = C.c_size_t(0)
    rc = lib.narwhal_ui_layers_panel_filter(
        q_arr, len(q_bytes), n_arr, len(blob), offs, n_count, None, 0, C.byref(out_count),
    )
    if rc != 0:
        raise RuntimeError(f"native layers filter sizing failed (rc={rc})")
    total = int(out_count.value)
    if total == 0:
        return []
    out = (C.c_uint64 * total)()
    rc = lib.narwhal_ui_layers_panel_filter(
        q_arr, len(q_bytes), n_arr, len(blob), offs, n_count, out, total, C.byref(out_count),
    )
    if rc != 0:
        raise RuntimeError(f"native layers filter read failed (rc={rc})")
    return [int(out[i]) for i in range(int(out_count.value))]


def _interact(req):
    rep = LayersInteractReply()
    rc = library().narwhal_ui_layers_panel_interact(
        C.byref(req), C.sizeof(req), C.byref(rep), C.sizeof(rep),
    )
    if rc != 0:
        raise RuntimeError(f"native layers interact failed (rc={rc})")
    return rep


def press(row_index, column_index, row_count, column_count, now, last_click_time,
          last_click_row, double_click_seconds, is_editing):
    flags = INTERACT_FLAG_ACTIVE if is_editing else 0
    rep = _interact(LayersInteractRequest(
        INTERACT_OP_PRESS, flags, int(row_index), int(column_index), int(row_count),
        int(column_count), 0, 0, float(now), float(last_click_time),
        -1 if last_click_row is None else int(last_click_row),
        float(double_click_seconds), 0.0, 0.0, 0.0, 0.0,
    ))
    new_row = None if rep.new_last_click_row < 0 else int(rep.new_last_click_row)
    return (int(rep.action), bool(rep.flags & PRESS_FLAG_COMMIT_RENAME_FIRST),
            (rep.new_last_click_time, new_row))


def click(row_index, column_index, row_count, column_count):
    rep = _interact(LayersInteractRequest(
        INTERACT_OP_CLICK, 0, int(row_index), int(column_index), int(row_count),
        int(column_count), 0, 0, 0.0, 0.0, -1, 0.0, 0.0, 0.0, 0.0, 0.0,
    ))
    return int(rep.action)


def rename_key(is_editing, kind, shift=False):
    flags = (INTERACT_FLAG_ACTIVE if is_editing else 0) | (INTERACT_FLAG_SHIFT if shift else 0)
    rep = _interact(LayersInteractRequest(
        INTERACT_OP_RENAME_KEY, flags, 0, 0, 0, 0, _KEY_KINDS.get(kind, 0), 0,
        0.0, 0.0, -1, 0.0, 0.0, 0.0, 0.0, 0.0,
    ))
    return int(rep.action), int(rep.flags)


def search_key(is_focused, kind, shift=False):
    flags = (INTERACT_FLAG_ACTIVE if is_focused else 0) | (INTERACT_FLAG_SHIFT if shift else 0)
    rep = _interact(LayersInteractRequest(
        INTERACT_OP_SEARCH_KEY, flags, 0, 0, 0, 0, _KEY_KINDS.get(kind, 0), 0,
        0.0, 0.0, -1, 0.0, 0.0, 0.0, 0.0, 0.0,
    ))
    return int(rep.action), int(rep.flags)


def scroll_step(offset, max_offset, direction, row_h):
    rep = _interact(LayersInteractRequest(
        INTERACT_OP_SCROLL_STEP, 0, 0, 0, 0, 0, 0, 0, 0.0, 0.0, -1, 0.0,
        float(offset), float(max_offset), float(direction), float(row_h),
    ))
    return rep.new_offset


def apply_field_edit(field, action, flags, char=""):
    """Apply a Rust-classified TextField editing action to the persistent editor."""
    sel = bool(flags & KEY_FLAG_SELECT)
    if action == KEY_ACTION_BACKSPACE:
        field.backspace()
    elif action == KEY_ACTION_DELETE:
        field.delete()
    elif action == KEY_ACTION_SELECT_ALL:
        field.select_all()
    elif action == KEY_ACTION_MOVE_LEFT:
        field.move(-1, select=sel)
    elif action == KEY_ACTION_MOVE_RIGHT:
        field.move(1, select=sel)
    elif action == KEY_ACTION_HOME:
        field.home(select=sel)
    elif action == KEY_ACTION_END:
        field.end(select=sel)
    elif action == KEY_ACTION_INSERT:
        field.insert(char)
