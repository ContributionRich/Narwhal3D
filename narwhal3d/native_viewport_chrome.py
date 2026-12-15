"""Bounded viewport chrome geometry & immutable revisioned snapshot bridge (#369, #212).

Reuses the shared `narwhal_ui_core` library handle. Rust computes title chip,
title arrow, title menu union, arrow triangle, corner maximize/restore button &
glyph segments, viewport tab strip boxes & wheel cycling, and Osnap panel layout
& row hit tests once per published revision; Python owns only ctypes FFI,
host text-width callbacks, opaque label tuples, and handle GC.

No Python fallback geometry engine exists here; missing libraries or ABI
mismatches fail closed.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
import math
from pathlib import Path
import sys
import threading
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

# Request flags (must match native/ui_core/src/viewport_chrome.rs)
REQ_HAS_TITLE = 1 << 0
REQ_EXPLICIT_TITLE_RECT = 1 << 1
REQ_HAS_CORNER = 1 << 2
REQ_EXPLICIT_CORNER_RECT = 1 << 3
REQ_MAXIMIZED = 1 << 4
REQ_HAS_TAB_STRIP = 1 << 5
REQ_EXPLICIT_TAB_BOXES = 1 << 6
REQ_HAS_OSNAP_PANEL = 1 << 7
REQ_EXPLICIT_OSNAP_BOXES = 1 << 8

# Tab / Osnap flags
TAB_FLAG_ADD = 1 << 0
TAB_FLAG_ACTIVE = 1 << 1
OSNAP_FLAG_ON = 1 << 0
OSNAP_FLAG_IMPLEMENTED = 1 << 1

# Draw item kinds
ITEM_TITLE_CHIP = 0
ITEM_TITLE_ARROW = 1
ITEM_TITLE_MENU = 2
ITEM_CORNER_BUTTON = 3
ITEM_TAB = 4
ITEM_OSNAP_PANEL = 5
ITEM_OSNAP_ROW = 6

# Hit result kinds
HIT_NONE = 0
HIT_TITLE_CHIP = 1
HIT_TITLE_ARROW = 2
HIT_CORNER_BUTTON = 3
HIT_TAB = 4
HIT_OSNAP_ROW = 5

# Hit target mask bits
HIT_MASK_TITLE_CHIP = 1 << 0
HIT_MASK_TITLE_ARROW = 1 << 1
HIT_MASK_CORNER_BUTTON = 1 << 2
HIT_MASK_TAB_STRIP = 1 << 3
HIT_MASK_OSNAP_PANEL = 1 << 4
HIT_MASK_ALL = (1 << 5) - 1

OP_CREATE = 0
OP_PUBLISH = 1
OP_DESTROY = 2

MAX_TABS = 256
MAX_OSNAP_ROWS = 256

Rect = C.c_double * 4
Point = C.c_double * 2
Point3 = Point * 3
Segment = C.c_double * 4
Segment6 = Segment * 6


class StaleSnapshotError(RuntimeError):
    """Raised when reading, hit-testing, or cycling a superseded/closed snapshot."""


class ViewportChromeTabInput(C.Structure):
    _fields_ = [
        ("text_width", C.c_double),
        ("explicit_x0", C.c_double),
        ("explicit_x1", C.c_double),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class ViewportChromeOsnapInput(C.Structure):
    _fields_ = [
        ("explicit_rect", Rect),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class ViewportChromeRequest(C.Structure):
    _fields_ = [
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("region_w", C.c_double),
        ("region_h", C.c_double),
        ("text_w", C.c_double),
        ("text_h", C.c_double),
        ("label_pad", C.c_double),
        ("chip_pad_x", C.c_double),
        ("chip_pad_y", C.c_double),
        ("arrow_w", C.c_double),
        ("arrow_half", C.c_double),
        ("arrow_h", C.c_double),
        ("corner_size", C.c_double),
        ("corner_inset", C.c_double),
        ("explicit_title_rect", Rect),
        ("explicit_corner_rect", Rect),
        ("tab_strip_x0", C.c_double),
        ("tab_strip_y", C.c_double),
        ("tab_h", C.c_double),
        ("tab_pad_x", C.c_double),
        ("tab_gap", C.c_double),
        ("osnap_x0", C.c_double),
        ("osnap_y_bottom", C.c_double),
        ("osnap_width", C.c_double),
        ("osnap_row_h", C.c_double),
        ("osnap_title_h", C.c_double),
        ("osnap_pad", C.c_double),
        ("osnap_box", C.c_double),
        ("osnap_row_count_override", C.c_uint64),
    ]


class ViewportChromeReply(C.Structure):
    _fields_ = [
        ("handle", C.c_uint64),
        ("revision", C.c_uint64),
        ("item_count", C.c_uint64),
        ("tab_count", C.c_uint64),
        ("osnap_row_count", C.c_uint64),
        ("corner_glyph_count", C.c_uint32),
        ("present_mask", C.c_uint32),
        ("baseline_y", C.c_double),
        ("title_rect", Rect),
        ("arrow_rect", Rect),
        ("menu_rect", Rect),
        ("arrow_triangle", Point3),
        ("corner_rect", Rect),
        ("corner_glyph_segments", Segment6),
        ("osnap_panel_rect", Rect),
        ("osnap_header_rect", Rect),
        ("osnap_total_height", C.c_double),
    ]


class ViewportChromeItem(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("flags", C.c_uint32),
        ("index", C.c_int64),
        ("rect", Rect),
        ("aux_rect", Rect),
    ]


class ViewportChromeHit(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("flags", C.c_uint32),
        ("index", C.c_int64),
        ("item_index", C.c_uint64),
        ("rect", Rect),
    ]


_bound = None


def library():
    """Return the bound `narwhal_ui_core` library or raise RuntimeError."""
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("viewport chrome layout requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_viewport_chrome_abi.argtypes = []
        lib.narwhal_ui_viewport_chrome_abi.restype = C.c_uint32
        if lib.narwhal_ui_viewport_chrome_abi() != 1:
            raise RuntimeError("viewport chrome layout ABI mismatch")
        lib.narwhal_ui_viewport_chrome_apply.argtypes = [
            C.c_uint64,
            C.POINTER(ViewportChromeRequest),
            C.c_size_t,
            C.POINTER(ViewportChromeTabInput),
            C.c_size_t,
            C.POINTER(ViewportChromeOsnapInput),
            C.c_size_t,
            C.POINTER(ViewportChromeReply),
            C.c_size_t,
        ]
        lib.narwhal_ui_viewport_chrome_apply.restype = C.c_uint32
        lib.narwhal_ui_viewport_chrome_read.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_size_t,
            C.POINTER(ViewportChromeItem),
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_viewport_chrome_read.restype = C.c_uint32
        lib.narwhal_ui_viewport_chrome_hit.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_uint32,
            C.c_double,
            C.c_double,
            C.POINTER(ViewportChromeHit),
            C.c_size_t,
        ]
        lib.narwhal_ui_viewport_chrome_hit.restype = C.c_uint32
        lib.narwhal_ui_viewport_chrome_cycle_tab.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_int64,
            C.c_int64,
            C.POINTER(C.c_int64),
        ]
        lib.narwhal_ui_viewport_chrome_cycle_tab.restype = C.c_uint32
    except (AttributeError, RuntimeError) as exc:
        raise RuntimeError("UI core lacks supported viewport chrome ABI 1") from exc
    _bound = lib
    return lib


def _destroy_handle(lib, handle):
    if not handle:
        return
    req = ViewportChromeRequest(op=OP_DESTROY)
    reply = ViewportChromeReply()
    lib.narwhal_ui_viewport_chrome_apply(
        handle,
        C.byref(req),
        C.sizeof(req),
        None,
        0,
        None,
        0,
        C.byref(reply),
        C.sizeof(reply),
    )


def _check_status(rc, context):
    if rc == 0:
        return
    if rc == 2:
        raise StaleSnapshotError(f"stale or closed viewport chrome snapshot during {context}")
    if rc == 1:
        raise ValueError(f"invalid viewport chrome argument during {context}")
    if rc == 3:
        raise OverflowError(f"viewport chrome resource bound exceeded during {context}")
    raise RuntimeError(f"viewport chrome native error {rc} during {context}")


def _to_rect(r):
    return (float(r[0]), float(r[1]), float(r[2]), float(r[3]))


def _finite_xy(x, y):
    try:
        fx, fy = float(x), float(y)
    except (TypeError, ValueError, OverflowError):
        return None
    if not (math.isfinite(fx) and math.isfinite(fy)):
        return None
    return fx, fy


class ViewportChromeSnapshot:
    """Immutable view of one published viewport chrome snapshot revision."""

    __slots__ = (
        "_lib",
        "handle",
        "revision",
        "item_count",
        "present_mask",
        "baseline_y",
        "title_rect",
        "arrow_rect",
        "menu_rect",
        "arrow_triangle",
        "corner_rect",
        "corner_glyph_segments",
        "osnap_panel_rect",
        "osnap_header_rect",
        "osnap_total_height",
        "tab_labels",
        "osnap_labels",
    )

    def __init__(self, lib, reply: ViewportChromeReply, tab_labels=(), osnap_labels=()):
        self._lib = lib
        self.handle = int(reply.handle)
        self.revision = int(reply.revision)
        self.item_count = int(reply.item_count)
        self.present_mask = int(reply.present_mask)
        self.baseline_y = float(reply.baseline_y)
        self.title_rect = _to_rect(reply.title_rect)
        self.arrow_rect = _to_rect(reply.arrow_rect)
        self.menu_rect = _to_rect(reply.menu_rect)
        self.arrow_triangle = tuple(
            (float(reply.arrow_triangle[i][0]), float(reply.arrow_triangle[i][1]))
            for i in range(3)
        )
        self.corner_rect = _to_rect(reply.corner_rect)
        n_seg = int(reply.corner_glyph_count)
        self.corner_glyph_segments = [
            ((float(reply.corner_glyph_segments[i][0]), float(reply.corner_glyph_segments[i][1])),
             (float(reply.corner_glyph_segments[i][2]), float(reply.corner_glyph_segments[i][3])))
            for i in range(n_seg)
        ]
        self.osnap_panel_rect = _to_rect(reply.osnap_panel_rect)
        self.osnap_header_rect = _to_rect(reply.osnap_header_rect)
        self.osnap_total_height = float(reply.osnap_total_height)
        self.tab_labels = tuple(tab_labels)
        self.osnap_labels = tuple(osnap_labels)

    def read_items(self):
        total = C.c_size_t(0)
        rc = self._lib.narwhal_ui_viewport_chrome_read(
            self.handle, self.revision, 0, None, 0, C.byref(total)
        )
        _check_status(rc, "read(size)")
        count = total.value
        if count == 0:
            return ()
        buf = (ViewportChromeItem * count)()
        rc = self._lib.narwhal_ui_viewport_chrome_read(
            self.handle, self.revision, 0, buf, count, C.byref(total)
        )
        _check_status(rc, "read(items)")
        return tuple(
            {
                "kind": int(it.kind),
                "flags": int(it.flags),
                "index": int(it.index),
                "rect": _to_rect(it.rect),
                "aux_rect": _to_rect(it.aux_rect),
            }
            for it in buf
        )

    def hit(self, x: float, y: float, target_mask: int = HIT_MASK_ALL):
        xy = _finite_xy(x, y)
        if xy is None:
            return {"kind": HIT_NONE, "flags": 0, "index": -1, "item_index": 0,
                    "rect": (0.0, 0.0, 0.0, 0.0), "label": None}
        out = ViewportChromeHit()
        rc = self._lib.narwhal_ui_viewport_chrome_hit(
            self.handle, self.revision, int(target_mask), xy[0], xy[1],
            C.byref(out), C.sizeof(out),
        )
        _check_status(rc, "hit")
        kind = int(out.kind)
        idx = int(out.index)
        label = None
        if kind == HIT_TAB and 0 <= idx < len(self.tab_labels):
            label = self.tab_labels[idx]
        elif kind == HIT_OSNAP_ROW and 0 <= idx < len(self.osnap_labels):
            label = self.osnap_labels[idx]
        return {
            "kind": kind,
            "flags": int(out.flags),
            "index": idx,
            "item_index": int(out.item_index),
            "rect": _to_rect(out.rect),
            "label": label,
        }

    def hit_title_chip(self, x: float, y: float) -> bool:
        return self.hit(x, y, HIT_MASK_TITLE_CHIP)["kind"] == HIT_TITLE_CHIP

    def hit_title_arrow(self, x: float, y: float) -> bool:
        return self.hit(x, y, HIT_MASK_TITLE_ARROW)["kind"] == HIT_TITLE_ARROW

    def hit_corner_button(self, x: float, y: float) -> bool:
        return self.hit(x, y, HIT_MASK_CORNER_BUTTON)["kind"] == HIT_CORNER_BUTTON

    def hit_tab(self, x: float, y: float):
        res = self.hit(x, y, HIT_MASK_TAB_STRIP)
        return res["label"] if res["kind"] == HIT_TAB else None

    def hit_osnap_row(self, x: float, y: float):
        res = self.hit(x, y, HIT_MASK_OSNAP_PANEL)
        return res["label"] if res["kind"] == HIT_OSNAP_ROW else None

    def cycle_tab(self, current_label, delta: int):
        try:
            cur_idx = self.tab_labels.index(current_label)
        except ValueError:
            cur_idx = -1
        out_idx = C.c_int64(-1)
        rc = self._lib.narwhal_ui_viewport_chrome_cycle_tab(
            self.handle, self.revision, int(cur_idx), int(delta), C.byref(out_idx)
        )
        _check_status(rc, "cycle_tab")
        idx = int(out_idx.value)
        if 0 <= idx < len(self.tab_labels):
            return self.tab_labels[idx]
        return None


class ViewportChromeLayout:
    """Persistent owner publishing immutable revisioned viewport chrome snapshots."""

    def __init__(self, lib=None):
        self._lib = library() if lib is None else lib
        self._handle = 0
        self._revision = 0
        self._finalizer = None
        self._lock = threading.Lock()

    @property
    def handle(self) -> int:
        return self._handle

    @property
    def revision(self) -> int:
        return self._revision

    def publish(self, req: ViewportChromeRequest, tabs=(), osnap_rows=(),
                tab_labels=(), osnap_labels=()) -> ViewportChromeSnapshot:
        with self._lock:
            req.op = OP_CREATE if self._handle == 0 else OP_PUBLISH
            tab_arr = (ViewportChromeTabInput * len(tabs))(*tabs) if tabs else None
            osnap_arr = (ViewportChromeOsnapInput * len(osnap_rows))(*osnap_rows) if osnap_rows else None
            reply = ViewportChromeReply()
            rc = self._lib.narwhal_ui_viewport_chrome_apply(
                self._handle,
                C.byref(req),
                C.sizeof(req),
                tab_arr,
                len(tabs),
                osnap_arr,
                len(osnap_rows),
                C.byref(reply),
                C.sizeof(reply),
            )
            _check_status(rc, "apply")
            if self._handle == 0:
                self._handle = int(reply.handle)
                self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)
            self._revision = int(reply.revision)
            return ViewportChromeSnapshot(self._lib, reply, tab_labels=tab_labels, osnap_labels=osnap_labels)

    def close(self):
        with self._lock:
            if self._handle:
                handle = self._handle
                self._handle = 0
                if self._finalizer is not None:
                    self._finalizer.detach()
                    self._finalizer = None
                _destroy_handle(self._lib, handle)


_tls = threading.local()


def _scratch_layout() -> ViewportChromeLayout:
    layout = getattr(_tls, "layout", None)
    lib = library()
    if layout is None or layout._lib is not lib:
        layout = ViewportChromeLayout(lib)
        _tls.layout = layout
    return layout


def compute_title_rect(text_w, text_h, region_h, label_pad, pad_x, pad_y):
    req = ViewportChromeRequest(
        flags=REQ_HAS_TITLE,
        region_h=float(region_h),
        text_w=float(text_w),
        text_h=float(text_h),
        label_pad=float(label_pad),
        chip_pad_x=float(pad_x),
        chip_pad_y=float(pad_y),
    )
    return _scratch_layout().publish(req).title_rect


def hit_title(x, y, rect):
    if rect is None or _finite_xy(x, y) is None:
        return False
    req = ViewportChromeRequest(
        flags=REQ_EXPLICIT_TITLE_RECT,
        explicit_title_rect=Rect(*(float(v) for v in rect)),
    )
    return _scratch_layout().publish(req).hit_title_chip(x, y)


def compute_title_arrow_rect(rect, width):
    if rect is None:
        return None
    req = ViewportChromeRequest(
        flags=REQ_EXPLICIT_TITLE_RECT,
        explicit_title_rect=Rect(*(float(v) for v in rect)),
        arrow_w=float(width),
    )
    return _scratch_layout().publish(req).arrow_rect


def compute_title_menu_rect(rect, width):
    if rect is None:
        return None
    req = ViewportChromeRequest(
        flags=REQ_EXPLICIT_TITLE_RECT,
        explicit_title_rect=Rect(*(float(v) for v in rect)),
        arrow_w=float(width),
    )
    return _scratch_layout().publish(req).menu_rect


def compute_title_arrow_triangle(rect, width, half, height):
    if rect is None:
        return None
    req = ViewportChromeRequest(
        flags=REQ_EXPLICIT_TITLE_RECT,
        explicit_title_rect=Rect(*(float(v) for v in rect)),
        arrow_w=float(width),
        arrow_half=float(half),
        arrow_h=float(height),
    )
    return _scratch_layout().publish(req).arrow_triangle


def hit_title_arrow(x, y, rect, width):
    if rect is None or _finite_xy(x, y) is None:
        return False
    req = ViewportChromeRequest(
        flags=REQ_EXPLICIT_TITLE_RECT,
        explicit_title_rect=Rect(*(float(v) for v in rect)),
        arrow_w=float(width),
    )
    return _scratch_layout().publish(req).hit_title_arrow(x, y)


def compute_corner_button_rect(region_w, region_h, size, inset):
    req = ViewportChromeRequest(
        flags=REQ_HAS_CORNER,
        region_w=float(region_w),
        region_h=float(region_h),
        corner_size=float(size),
        corner_inset=float(inset),
    )
    return _scratch_layout().publish(req).corner_rect


def hit_corner_button(x, y, region_w, region_h, size, inset):
    if _finite_xy(x, y) is None:
        return False
    req = ViewportChromeRequest(
        flags=REQ_HAS_CORNER,
        region_w=float(region_w),
        region_h=float(region_h),
        corner_size=float(size),
        corner_inset=float(inset),
    )
    return _scratch_layout().publish(req).hit_corner_button(x, y)


def compute_corner_glyph(rect, maximized):
    flags = REQ_EXPLICIT_CORNER_RECT | (REQ_MAXIMIZED if maximized else 0)
    req = ViewportChromeRequest(
        flags=flags,
        explicit_corner_rect=Rect(*(float(v) for v in rect)),
    )
    return _scratch_layout().publish(req).corner_glyph_segments


def compute_tab_boxes(labels, measure, x0, h, pad_x, gap):
    labels = tuple(labels or ())
    if not labels:
        return []
    tabs = [
        ViewportChromeTabInput(text_width=float(measure(label)))
        for label in labels
    ]
    req = ViewportChromeRequest(
        flags=REQ_HAS_TAB_STRIP,
        tab_strip_x0=float(x0),
        tab_strip_y=0.0,
        tab_h=float(h),
        tab_pad_x=float(pad_x),
        tab_gap=float(gap),
    )
    snap = _scratch_layout().publish(req, tabs=tabs, tab_labels=labels)
    return [
        (labels[it["index"]], it["rect"][0], it["rect"][2])
        for it in snap.read_items()
        if it["kind"] == ITEM_TAB
    ]


def hit_tab(x, boxes):
    if not boxes or _finite_xy(x, 0.0) is None:
        return None
    labels = tuple(b[0] for b in boxes)
    tabs = [
        ViewportChromeTabInput(explicit_x0=float(a), explicit_x1=float(b))
        for _l, a, b in boxes
    ]
    req = ViewportChromeRequest(
        flags=REQ_EXPLICIT_TAB_BOXES,
        tab_strip_y=0.0,
        tab_h=1.0,
    )
    return _scratch_layout().publish(req, tabs=tabs, tab_labels=labels).hit_tab(x, 0.0)


def cycle_tab(labels, current, delta, add_label="+"):
    labels = tuple(labels or ())
    if not labels:
        return None
    tabs = [
        ViewportChromeTabInput(flags=TAB_FLAG_ADD if label == add_label else 0)
        for label in labels
    ]
    req = ViewportChromeRequest(
        flags=REQ_HAS_TAB_STRIP,
        tab_h=1.0,
    )
    return _scratch_layout().publish(req, tabs=tabs, tab_labels=labels).cycle_tab(current, int(delta))


def compute_osnap_panel_height(n_rows, row_h, title_h, pad):
    req = ViewportChromeRequest(
        flags=REQ_HAS_OSNAP_PANEL,
        osnap_row_h=float(row_h),
        osnap_title_h=float(title_h),
        osnap_pad=float(pad),
        osnap_row_count_override=max(0, int(n_rows)),
    )
    return _scratch_layout().publish(req).osnap_total_height


def compute_osnap_panel_boxes(labels, x0, y_bottom, width, row_h, title_h, pad, box_size=13.0):
    labels = tuple(labels or ())
    if not labels:
        return []
    rows = [ViewportChromeOsnapInput() for _ in labels]
    req = ViewportChromeRequest(
        flags=REQ_HAS_OSNAP_PANEL,
        osnap_x0=float(x0),
        osnap_y_bottom=float(y_bottom),
        osnap_width=float(width),
        osnap_row_h=float(row_h),
        osnap_title_h=float(title_h),
        osnap_pad=float(pad),
        osnap_box=float(box_size),
    )
    snap = _scratch_layout().publish(req, osnap_rows=rows, osnap_labels=labels)
    return [
        (labels[it["index"]], it["rect"][0], it["rect"][1], it["rect"][2], it["rect"][3])
        for it in snap.read_items()
        if it["kind"] == ITEM_OSNAP_ROW
    ]


def hit_osnap_panel_row(x, y, boxes):
    if not boxes or _finite_xy(x, y) is None:
        return None
    labels = tuple(b[0] for b in boxes)
    rows = [
        ViewportChromeOsnapInput(explicit_rect=Rect(float(x0), float(y0), float(x1), float(y1)))
        for _l, x0, y0, x1, y1 in boxes
    ]
    req = ViewportChromeRequest(flags=REQ_EXPLICIT_OSNAP_BOXES)
    return _scratch_layout().publish(req, osnap_rows=rows, osnap_labels=labels).hit_osnap_row(x, y)
