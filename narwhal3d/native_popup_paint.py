"""Fail-closed ctypes adapter for ui_core popup paint (#829) and workspace bounds.

The open popup's state, layout and paint (Draw-list ABI 4, or items for hosts without
the native painter) live in Rust (`popup_ffi.rs`, `ui_popup_paint_workspace_snapshot.rs`).
Python hands over the row labels once per open, with BLF-measured shortcut widths
(BLF is the host's), and the design theme colours.
"""
import ctypes as C
import math

from . import native_abi as A

MAX_WORKSPACE_REGIONS = 4096

ITEM_KIND_PANEL_BG = 0
ITEM_KIND_SEPARATOR = 1
ITEM_KIND_SELECTED_ROW = 2

ROW_FLAG_SEPARATOR = 1 << 0
ROW_FLAG_ENABLED = 1 << 1
ROW_FLAG_HAS_CHILDREN = 1 << 2
ROW_FLAG_HAS_ACTION = 1 << 3
ROW_FLAG_DANGER = 1 << 4
ROW_FLAG_CHECKED = 1 << 5

_Rect4 = C.c_double * 4
_ns = globals()
_WorkspaceRegion = A.struct("_WorkspaceRegion", "x y width height:f64 is_window reserved:u32")
_PaintRow = A.struct(
    "_PaintRow", "rect:f64[4] shortcut_width:f64 label_off label_len shortcut_off shortcut_len flags "
    "reserved:u32")
_PaintItem = A.struct(
    "_PaintItem", "kind panel_index:u32 row_index:i64 rect:f64[4] origin:f64[2] font_size radius:f64 "
    "color border_color:f64[4] text_off text_len:u32")

library = A.Binding(
    RuntimeError, A.ui_core,
    {
        "narwhal_ui_popup_rect_intersect": "u32: *f64 *f64 *f64 *u32",
        "narwhal_ui_popup_region_rect": "u32: *f64 *f64 *f64",
        "narwhal_ui_workspace_bounds": "u32: *_WorkspaceRegion usize *f64 *u32",
    },
    abi=(("narwhal_ui_popup_paint_abi", 1),), ns=_ns,
    missing="cannot load configured/installed popup paint core: {exc}",
    mismatch="cannot load configured/installed popup paint core: popup paint ABI mismatch",
)


def _require_rect4(rect, name):
    return A.floats(rect, 4, name)


def rect_intersect(a, b):
    lib = library()
    a_buf = _require_rect4(a, 'rect a')
    b_buf = _require_rect4(b, 'rect b')
    out = _Rect4()
    nonempty = C.c_uint32(0)
    rc = lib.narwhal_ui_popup_rect_intersect(a_buf, b_buf, out, C.byref(nonempty))
    if rc != 0:
        raise RuntimeError(f'narwhal_ui_popup_rect_intersect failed ({rc})')
    return tuple(out) if nonempty.value else None


def region_rect(rect, origin):
    lib = library()
    r_buf = _require_rect4(rect, 'rect')
    o_buf = A.floats(origin, 2, 'origin')
    out = _Rect4()
    rc = lib.narwhal_ui_popup_region_rect(r_buf, o_buf, out)
    if rc != 0:
        raise RuntimeError(f'narwhal_ui_popup_region_rect failed ({rc})')
    return tuple(out)


def workspace_bounds(regions):
    lib = library()
    items = list(regions)
    if len(items) > MAX_WORKSPACE_REGIONS:
        raise ValueError('workspace region count exceeds native bound')
    buf = (_WorkspaceRegion * len(items))() if items else None
    for i, (x, y, w, h, is_win) in enumerate(items):
        fx, fy, fw, fh = float(x), float(y), float(w), float(h)
        if not all(math.isfinite(v) for v in (fx, fy, fw, fh)):
            raise ValueError('workspace region coordinates must be finite')
        buf[i] = _WorkspaceRegion(fx, fy, fw, fh, 1 if is_win else 0, 0)
    out = _Rect4()
    nonempty = C.c_uint32(0)
    rc = lib.narwhal_ui_workspace_bounds(buf, len(items), out, C.byref(nonempty))
    if rc != 0:
        raise RuntimeError(f'narwhal_ui_workspace_bounds failed ({rc})')
    return tuple(out) if nonempty.value else None


_THEME_SLOTS = (
    'menu_bg', 'border_strong', 'border', 'accent', 'text',
    'text_muted', 'text_disabled', 'bar_text_strong',
    'danger_normal', 'danger_selected',
)
_Theme = A.struct("_Theme", "chip_radius:f64 " + " ".join(_THEME_SLOTS) + ":f64[4]")
_ROW_FLAGS = (('separator', ROW_FLAG_SEPARATOR), ('enabled', ROW_FLAG_ENABLED),
              ('children', ROW_FLAG_HAS_CHILDREN), ('action', ROW_FLAG_HAS_ACTION),
              ('danger', ROW_FLAG_DANGER), ('checked', ROW_FLAG_CHECKED))
popup = A.Binding(
    RuntimeError, A.ui_core,
    {
        "narwhal_popup_present": "u32: u64 u64 cstr usize *_PaintRow usize cstr usize",
        "narwhal_popup_draw_list": "u32: u64 u64 *_Theme usize u32 u32 u32 u32 ptr usize *usize",
        "narwhal_popup_paint_items": "u32: u64 u64 *_Theme usize *f64 *_PaintItem usize *usize "
        "cstr usize *usize",
    },
    abi=(("narwhal_popup_abi", 1),), ns=_ns,
    missing="cannot load configured/installed popup paint core: {exc}",
    mismatch="cannot load configured/installed popup paint core: popup ABI mismatch",
)


def _check(name, rc):
    if rc != 0:
        raise RuntimeError(f'narwhal_popup_{name} failed ({rc})')


def theme(values):
    """The Rust theme struct from {'chip_radius': r, slot: (r, g, b, a), ...}."""
    return _Theme(float(values['chip_radius']),
                  *(A.floats(values[k], 4, k) for k in _THEME_SLOTS))


def present(handle, revision, rows, title, measure_shortcut):
    """Hand Rust the labels, shortcuts (with their measured widths) and flags of the
    flattened open rows, once per open. Python measures only because BLF is the host's."""
    strings = bytearray()

    def span(text):
        raw = str(text or '').encode('utf-8')
        if b'\x00' in raw:
            raise ValueError('popup text must not contain NUL bytes')
        strings.extend(raw)
        return len(strings) - len(raw), len(raw)

    out = (_PaintRow * len(rows))() if rows else None
    for i, row in enumerate(rows):
        shortcut = str(row.get('shortcut', ''))
        width = float(measure_shortcut(shortcut)) if shortcut else 0.0
        flags = sum(bit for key, bit in _ROW_FLAGS if (
            row.get(key) is not None if key == 'action' else
            row.get(key, True) if key == 'enabled' else row.get(key)))
        out[i] = _PaintRow(_Rect4(), width, *span(row.get('label', '')), *span(shortcut), flags, 0)
    raw_title = str(title or '').encode('utf-8')
    _check('present', popup().narwhal_popup_present(
        handle, revision, raw_title, len(raw_title), out, len(rows), bytes(strings), len(strings)))


def draw_list(handle, revision, theme_struct, size, stage, font):
    """The open popup over a `size` window as Draw-list ABI 4 bytes (None if closed)."""
    lib, needed = popup(), C.c_size_t()
    args = (handle, revision, C.byref(theme_struct), C.sizeof(theme_struct),
            int(size[0]), int(size[1]), stage, font)
    rc = lib.narwhal_popup_draw_list(*args, None, 0, C.byref(needed))
    if rc == 0 and needed.value == 0:
        return None
    if rc != 3:
        _check('draw_list', rc)
    out = (C.c_uint8 * needed.value)()
    _check('draw_list', lib.narwhal_popup_draw_list(*args, out, needed.value, C.byref(needed)))
    return bytes(out)


def paint_items(handle, revision, theme_struct, region_bounds):
    """Region-local paint items, for hosts without the native painter:
    (kind, rect, origin, font_size, radius, color, border_color, text)."""
    lib = popup()
    region = _require_rect4(region_bounds, 'region_bounds')
    n_items, n_text = C.c_size_t(), C.c_size_t()
    head = (handle, revision, C.byref(theme_struct), C.sizeof(theme_struct), region)
    rc = lib.narwhal_popup_paint_items(*head, None, 0, C.byref(n_items), None, 0, C.byref(n_text))
    if rc == 0 and n_items.value == 0:
        return []
    if rc != 3:
        _check('paint_items', rc)
    items = (_PaintItem * n_items.value)()
    text = C.create_string_buffer(max(1, n_text.value))
    _check('paint_items', lib.narwhal_popup_paint_items(
        *head, items, n_items.value, C.byref(n_items), text, n_text.value, C.byref(n_text)))
    raw = text.raw[:n_text.value]
    return [(it.kind, tuple(it.rect), tuple(it.origin), it.font_size, it.radius, tuple(it.color),
             tuple(it.border_color), raw[it.text_off:it.text_off + it.text_len].decode('utf-8'))
            for it in items]
