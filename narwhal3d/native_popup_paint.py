"""Fail-closed ctypes adapter for ui_core Popup Paint ABI 1 (#829).

Python owns only unavoidable Blender RNA reads (region boxes, theme tokens),
BLF string width measurement, and GPU/BLF draw dispatch. All clipping,
decoration placement, coordinate translation, and workspace region union
math live in Rust (`native/ui_core/src/ui_popup_paint_workspace_snapshot.rs`).
"""
import ctypes as C
import math

from . import native_abi as A

MAX_WORKSPACE_REGIONS = 4096
MAX_PANELS = 64
MAX_ROWS = 65536
MAX_STRINGS_BYTES = 8 * 1024 * 1024
MAX_ITEMS = 262144
MAX_TEXT_BYTES = 8 * 1024 * 1024

ITEM_KIND_PANEL_BG = 0
ITEM_KIND_SEPARATOR = 1
ITEM_KIND_SELECTED_ROW = 2

PANEL_FLAG_HAS_UP = 1 << 0
PANEL_FLAG_HAS_DOWN = 1 << 1

ROW_FLAG_SEPARATOR = 1 << 0
ROW_FLAG_ENABLED = 1 << 1
ROW_FLAG_HAS_CHILDREN = 1 << 2
ROW_FLAG_HAS_ACTION = 1 << 3
ROW_FLAG_DANGER = 1 << 4
ROW_FLAG_CHECKED = 1 << 5

_Rect4 = C.c_double * 4
_Vec2 = C.c_double * 2
_ns = globals()
_WorkspaceRegion = A.struct("_WorkspaceRegion", "x y width height:f64 is_window reserved:u32")
_PaintRequest = A.struct(
    "_PaintRequest", "layout_revision expected_layout_revision window_id:u64 region_bounds:f64[4] "
    "scale chip_radius:f64 menu_bg border_strong border accent text text_muted text_disabled "
    "bar_text_strong danger_normal danger_selected:f64[4]")
_PaintPanel = A.struct(
    "_PaintPanel", "row_start row_count:u64 selected:i64 rect body up down:f64[4] offset max_scroll:f64 "
    "title_off title_len flags reserved:u32")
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
        "narwhal_ui_popup_paint_snapshot": "u32: *_PaintRequest usize *_PaintPanel usize *_PaintRow "
        "usize cstr usize *_PaintItem usize *usize cstr usize *usize",
    },
    abi=(("narwhal_ui_popup_paint_abi", 1),), ns=_ns,
    missing="cannot load configured/installed popup paint core: {exc}",
    mismatch="cannot load configured/installed popup paint core: popup paint ABI mismatch",
)


def _require_u64(value, name):
    return A.u64(value, name)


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


def _encode_theme_colors(theme):
    encoded = {}
    opaque_map = {}
    for idx, key in enumerate(_THEME_SLOTS):
        val = theme[key]
        if isinstance(val, (tuple, list)) and len(val) == 4 and all(
            isinstance(x, (int, float)) and not isinstance(x, bool) for x in val
        ):
            encoded[key] = _require_rect4(val, key)
        else:
            sentinel = (float(idx + 1000), -1.0, -1.0, 1.0)
            encoded[key] = _Rect4(*sentinel)
            opaque_map[sentinel] = val
    return encoded, opaque_map


def popup_paint_snapshot(
    panels,
    measure_shortcut,
    region_bounds,
    scale,
    theme,
    layout_revision,
    expected_layout_revision,
    window_id=0,
):
    lib = library()
    rev = _require_u64(layout_revision, 'layout_revision')
    exp_rev = _require_u64(expected_layout_revision, 'expected_layout_revision')
    win_id = _require_u64(window_id, 'window_id')
    s = float(scale)
    if not math.isfinite(s) or not 0.0 < s <= 1e6:
        raise ValueError('scale must be finite and in (0, 1e6]')
    if len(panels) > MAX_PANELS:
        raise ValueError('panel count exceeds native bound')

    encoded_colors, opaque_map = _encode_theme_colors(theme)
    req = _PaintRequest(
        layout_revision=rev,
        expected_layout_revision=exp_rev,
        window_id=win_id,
        region_bounds=_require_rect4(region_bounds, 'region_bounds'),
        scale=s,
        chip_radius=float(theme['chip_radius']),
        menu_bg=encoded_colors['menu_bg'],
        border_strong=encoded_colors['border_strong'],
        border=encoded_colors['border'],
        accent=encoded_colors['accent'],
        text=encoded_colors['text'],
        text_muted=encoded_colors['text_muted'],
        text_disabled=encoded_colors['text_disabled'],
        bar_text_strong=encoded_colors['bar_text_strong'],
        danger_normal=encoded_colors['danger_normal'],
        danger_selected=encoded_colors['danger_selected'],
    )

    strings = bytearray()

    def push_str(text):
        raw = str(text or '').encode('utf-8')
        if b'\x00' in raw:
            raise ValueError('popup text must not contain NUL bytes')
        off = len(strings)
        if off + len(raw) > MAX_STRINGS_BYTES:
            raise ValueError('popup string arena exceeds native bound')
        strings.extend(raw)
        return off, len(raw)

    panel_list = []
    row_list = []
    for panel in panels:
        row_start = len(row_list)
        row_rects = panel.row_rects
        rows = panel.rows
        if len(rows) != len(row_rects) or row_start + len(rows) > MAX_ROWS:
            raise ValueError('popup row count exceeds native bound or mismatches rects')
        for idx, row in enumerate(rows):
            label_off, label_len = push_str(row.get('label', ''))
            shortcut = str(row.get('shortcut', ''))
            sc_off, sc_len = push_str(shortcut)
            sc_width = float(measure_shortcut(shortcut)) if shortcut else 0.0
            if not math.isfinite(sc_width) or sc_width < 0.0:
                raise ValueError('shortcut width must be finite and non-negative')
            flags = 0
            if row.get('separator'):
                flags |= ROW_FLAG_SEPARATOR
            if row.get('enabled', True):
                flags |= ROW_FLAG_ENABLED
            if row.get('children'):
                flags |= ROW_FLAG_HAS_CHILDREN
            if row.get('action') is not None:
                flags |= ROW_FLAG_HAS_ACTION
            if row.get('danger'):
                flags |= ROW_FLAG_DANGER
            if row.get('checked'):
                flags |= ROW_FLAG_CHECKED
            row_list.append(_PaintRow(
                rect=_require_rect4(row_rects[idx], 'row rect'),
                shortcut_width=sc_width,
                label_off=label_off,
                label_len=label_len,
                shortcut_off=sc_off,
                shortcut_len=sc_len,
                flags=flags,
                reserved=0,
            ))
        t_off, t_len = push_str(panel.title)
        p_flags = 0
        up_rect = _Rect4(0.0, 0.0, 0.0, 0.0)
        down_rect = _Rect4(0.0, 0.0, 0.0, 0.0)
        if panel.up is not None:
            p_flags |= PANEL_FLAG_HAS_UP
            up_rect = _require_rect4(panel.up, 'panel.up')
        if panel.down is not None:
            p_flags |= PANEL_FLAG_HAS_DOWN
            down_rect = _require_rect4(panel.down, 'panel.down')
        if panel.selected is None:
            sel = -1
        else:
            if type(panel.selected) is not int or panel.selected < 0 or panel.selected >= len(rows):
                raise ValueError('panel.selected must be None or an int in 0..len(rows)-1')
            sel = panel.selected
        panel_list.append(_PaintPanel(
            row_start=row_start,
            row_count=len(rows),
            selected=sel,
            rect=_require_rect4(panel.rect, 'panel.rect'),
            body=_require_rect4(panel.body, 'panel.body'),
            up=up_rect,
            down=down_rect,
            offset=float(panel.offset),
            max_scroll=float(panel.max_scroll),
            title_off=t_off,
            title_len=t_len,
            flags=p_flags,
            reserved=0,
        ))

    p_buf = (_PaintPanel * len(panel_list))(*panel_list) if panel_list else None
    r_buf = (_PaintRow * len(row_list))(*row_list) if row_list else None
    s_bytes = bytes(strings)
    s_ptr = C.c_char_p(s_bytes) if s_bytes else None

    needed_items = C.c_size_t(0)
    needed_text = C.c_size_t(0)
    rc = lib.narwhal_ui_popup_paint_snapshot(
        C.byref(req), C.sizeof(req),
        p_buf, len(panel_list),
        r_buf, len(row_list),
        s_ptr, len(s_bytes),
        None, 0, C.byref(needed_items),
        None, 0, C.byref(needed_text),
    )
    if rc == 0 and needed_items.value == 0:
        return []
    if rc != 3:
        raise RuntimeError(f'narwhal_ui_popup_paint_snapshot sizing failed ({rc})')
    if needed_items.value > MAX_ITEMS or needed_text.value > MAX_TEXT_BYTES:
        raise RuntimeError('popup paint snapshot output exceeds native bound')

    out_items = (_PaintItem * needed_items.value)() if needed_items.value else None
    out_text = C.create_string_buffer(needed_text.value) if needed_text.value else None
    got_items = C.c_size_t(0)
    got_text = C.c_size_t(0)
    rc = lib.narwhal_ui_popup_paint_snapshot(
        C.byref(req), C.sizeof(req),
        p_buf, len(panel_list),
        r_buf, len(row_list),
        s_ptr, len(s_bytes),
        out_items, needed_items.value, C.byref(got_items),
        out_text, needed_text.value, C.byref(got_text),
    )
    if rc != 0:
        raise RuntimeError(f'narwhal_ui_popup_paint_snapshot failed ({rc})')
    raw_text = out_text.raw[:got_text.value] if out_text is not None else b''
    result = []
    for i in range(got_items.value):
        it = out_items[i]
        text = raw_text[it.text_off:it.text_off + it.text_len].decode('utf-8') if it.text_len else ''
        c_tup = tuple(it.color)
        b_tup = tuple(it.border_color)
        result.append((
            it.kind,
            tuple(it.rect),
            (it.origin[0], it.origin[1]),
            it.font_size,
            it.radius,
            opaque_map.get(c_tup, c_tup),
            opaque_map.get(b_tup, b_tup),
            text,
        ))
    return result
