"""Bounded command-bar layout & immutable revisioned snapshot bridge (#212).

Reuses the shared `narwhal_ui_core` library handle. Rust computes all draw and
hit-test geometry once per published revision; Python owns only ctypes FFI,
explicit host text measurement callbacks, opaque label maps, and handle GC.

No Python fallback layout engine is constructed here; missing libraries or ABI
mismatches fail closed.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
import json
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

# Request flags (must match native/ui_core/src/cmdbar.rs)
REQ_SCALE_METRICS = 1 << 0
REQ_SHOW_COMPLETIONS = 1 << 1
REQ_INPUT_ACTIVE = 1 << 2
REQ_HAS_SELECTION = 1 << 3
REQ_CONSOLE_LAYOUT = 1 << 4

# Segment flags
SEG_ACTIVE_MODE = 1 << 0
SEG_HOVERED = 1 << 1

# Completion flags
COMP_CLICKABLE = 1 << 0
COMP_HIGHLIGHTED = 1 << 1

# Item kinds
ITEM_BACKGROUND = 0
ITEM_CLIP_FRAME = 1
ITEM_HISTORY_ROW = 2
ITEM_PROMPT_LINE = 3
ITEM_OPTION_SEGMENT = 4
ITEM_COMPLETION_ROW = 5
ITEM_SELECTION_RECT = 6
ITEM_CARET_RECT = 7
ITEM_CONSOLE_BOX = 8
ITEM_FOCUS_LINE = 9
ITEM_TEXT_SEGMENT = 10
ITEM_MODE_UNDERLINE = 11
ITEM_INPUT_TEXT = 12

# Item flags
ITEM_FLAG_CLICKABLE = 1 << 0
ITEM_FLAG_CLIPPED = 1 << 1
ITEM_FLAG_ACTIVE_MODE = 1 << 2
ITEM_FLAG_HIGHLIGHTED = 1 << 3

# Hit kinds
HIT_OUTSIDE = 0
HIT_BACKGROUND = 1
HIT_HISTORY_ROW = 2
HIT_PROMPT_LINE = 3
HIT_OPTION = 4
HIT_COMPLETION = 5

OP_CREATE = 0
OP_PUBLISH = 1
OP_DESTROY = 2

Rect = C.c_double * 4


class StaleSnapshotError(RuntimeError):
    """Raised when reading or hit-testing a superseded or closed snapshot."""


class CmdbarRequest(C.Structure):
    _fields_ = [
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("width", C.c_double),
        ("height", C.c_double),
        ("scale", C.c_double),
        ("line_h", C.c_double),
        ("pad_x", C.c_double),
        ("pad_y", C.c_double),
        ("top_inset", C.c_double),
        ("history_count", C.c_uint64),
        ("scroll_offset", C.c_uint64),
        ("max_completions", C.c_uint64),
        ("prompt_x_offset", C.c_double),
        ("input_x", C.c_double),
        ("selection_x0", C.c_double),
        ("selection_x1", C.c_double),
        ("caret_x", C.c_double),
    ]


class CmdbarSegment(C.Structure):
    _fields_ = [
        ("width", C.c_double),
        ("option_index", C.c_int64),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class CmdbarReply(C.Structure):
    _fields_ = [
        ("handle", C.c_uint64),
        ("revision", C.c_uint64),
        ("item_count", C.c_uint64),
        ("max_history", C.c_uint64),
        ("visible_history", C.c_uint64),
        ("scroll_offset", C.c_uint64),
        ("max_scroll", C.c_uint64),
        ("visible_completions", C.c_uint64),
        ("prompt_y", C.c_double),
        ("clip_rect", Rect),
        ("effective_line_h", C.c_double),
        ("effective_scale", C.c_double),
    ]


class CmdbarItem(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("flags", C.c_uint32),
        ("index", C.c_int64),
        ("rect", Rect),
        ("unclipped_rect", Rect),
    ]


class CmdbarHit(C.Structure):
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
        raise RuntimeError("command-bar layout requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_cmdbar_abi.argtypes = []
        lib.narwhal_ui_cmdbar_abi.restype = C.c_uint32
        if lib.narwhal_ui_cmdbar_abi() != 1:
            raise RuntimeError("command-bar layout ABI mismatch")
        lib.narwhal_ui_cmdbar_apply.argtypes = [
            C.c_uint64,
            C.c_void_p,
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
        ]
        lib.narwhal_ui_cmdbar_apply.restype = C.c_uint32
        lib.narwhal_ui_cmdbar_read.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_cmdbar_read.restype = C.c_uint32
        lib.narwhal_ui_cmdbar_hit.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_double,
            C.c_double,
            C.c_void_p,
            C.c_size_t,
        ]
        lib.narwhal_ui_cmdbar_hit.restype = C.c_uint32
    except (AttributeError, RuntimeError) as exc:
        raise RuntimeError("UI core lacks supported command-bar layout ABI 1") from exc
    _bound = lib
    return lib


def _destroy_handle(lib, handle):
    if not handle:
        return
    req = CmdbarRequest(op=OP_DESTROY)
    reply = CmdbarReply()
    lib.narwhal_ui_cmdbar_apply(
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
        raise StaleSnapshotError(f"stale or closed command-bar snapshot during {context}")
    if rc == 1:
        raise ValueError(f"invalid command-bar argument during {context}")
    if rc == 3:
        raise OverflowError(f"command-bar resource bound exceeded during {context}")
    raise RuntimeError(f"command-bar native error {rc} during {context}")


class CmdbarSnapshot:
    """Immutable view of one published command-bar layout revision."""

    __slots__ = (
        "_lib",
        "handle",
        "revision",
        "item_count",
        "max_history",
        "visible_history",
        "scroll_offset",
        "max_scroll",
        "visible_completions",
        "prompt_y",
        "clip_rect",
        "effective_line_h",
        "effective_scale",
        "option_names",
        "completion_names",
    )

    def __init__(self, lib, reply: CmdbarReply, option_names, completion_names):
        self._lib = lib
        self.handle = int(reply.handle)
        self.revision = int(reply.revision)
        self.item_count = int(reply.item_count)
        self.max_history = int(reply.max_history)
        self.visible_history = int(reply.visible_history)
        self.scroll_offset = int(reply.scroll_offset)
        self.max_scroll = int(reply.max_scroll)
        self.visible_completions = int(reply.visible_completions)
        self.prompt_y = float(reply.prompt_y)
        self.clip_rect = tuple(float(v) for v in reply.clip_rect)
        self.effective_line_h = float(reply.effective_line_h)
        self.effective_scale = float(reply.effective_scale)
        self.option_names = tuple(option_names)
        self.completion_names = tuple(completion_names)

    def read_items(self):
        """Read immutable draw/hit items from Rust for this exact revision."""
        total = C.c_size_t(0)
        rc = self._lib.narwhal_ui_cmdbar_read(
            self.handle, self.revision, 0, None, 0, C.byref(total)
        )
        _check_status(rc, "read(size)")
        count = total.value
        if count == 0:
            return ()
        buf = (CmdbarItem * count)()
        rc = self._lib.narwhal_ui_cmdbar_read(
            self.handle, self.revision, 0, buf, count, C.byref(total)
        )
        _check_status(rc, "read(items)")
        return tuple(
            {
                "kind": int(it.kind),
                "flags": int(it.flags),
                "index": int(it.index),
                "rect": tuple(float(v) for v in it.rect),
                "unclipped_rect": tuple(float(v) for v in it.unclipped_rect),
            }
            for it in buf
        )

    def hit(self, x: float, y: float):
        """Hit-test `(x, y)` against this exact immutable snapshot revision."""
        out = CmdbarHit()
        rc = self._lib.narwhal_ui_cmdbar_hit(
            self.handle,
            self.revision,
            float(x),
            float(y),
            C.byref(out),
            C.sizeof(out),
        )
        _check_status(rc, "hit")
        kind = int(out.kind)
        idx = int(out.index)
        name = None
        if kind == HIT_OPTION and 0 <= idx < len(self.option_names):
            name = self.option_names[idx]
        elif kind == HIT_COMPLETION and 0 <= idx < len(self.completion_names):
            name = self.completion_names[idx]
        return {
            "kind": kind,
            "flags": int(out.flags),
            "index": idx,
            "item_index": int(out.item_index),
            "rect": tuple(float(v) for v in out.rect),
            "name": name,
        }


class CmdbarLayout:
    """Persistent command-bar layout owner publishing immutable revisioned snapshots."""

    def __init__(self, lib=None):
        self._lib = library() if lib is None else lib
        self._handle = 0
        self._revision = 0
        self._finalizer = None

    @property
    def handle(self) -> int:
        return self._handle

    @property
    def revision(self) -> int:
        return self._revision

    def publish(
        self,
        *,
        width: float,
        height: float,
        scale: float = 1.0,
        line_h: float = 16.0,
        pad_x: float = 8.0,
        pad_y: float = 4.0,
        top_inset: float = 0.0,
        scale_metrics: bool = False,
        history_count: int = 0,
        scroll_offset: int = 0,
        segments=(),
        measure=None,
        active_modes=(),
        hovered_option=None,
        completions=(),
        max_completions: int = 5,
        highlighted_completion: int = -1,
        prompt_x_offset: float = 0.0,
        input_active: bool = False,
        input_x: float = 0.0,
        selection_range=None,
        caret_x: float = 0.0,
    ) -> CmdbarSnapshot:
        """Compute and publish a new immutable revisioned command-bar snapshot.

        Host text measurements remain explicit: when `segments` is non-empty,
        `measure(text) -> float` is called for each segment text and only the
        resulting widths are sent to Rust.
        """
        flags = 0
        if scale_metrics:
            flags |= REQ_SCALE_METRICS
        if completions:
            flags |= REQ_SHOW_COMPLETIONS
        if input_active:
            flags |= REQ_INPUT_ACTIVE
        sel_x0, sel_x1 = 0.0, 0.0
        if selection_range is not None:
            flags |= REQ_HAS_SELECTION
            sel_x0, sel_x1 = float(selection_range[0]), float(selection_range[1])

        active_set = set(active_modes or ())
        option_names = []
        seg_structs = []
        if segments:
            if measure is None:
                raise ValueError("explicit host measure callback is required for segments")
            for text, opt_name in segments:
                w = float(measure(text))
                if opt_name is not None:
                    opt_idx = len(option_names)
                    option_names.append(opt_name)
                    sflags = 0
                    if opt_name in active_set:
                        sflags |= SEG_ACTIVE_MODE
                    if hovered_option is not None and opt_name == hovered_option:
                        sflags |= SEG_HOVERED
                else:
                    opt_idx = -1
                    sflags = 0
                seg_structs.append(CmdbarSegment(w, opt_idx, sflags, 0))

        comp_names = list(completions or ())
        comp_flags_list = []
        for idx, cname in enumerate(comp_names):
            cf = COMP_CLICKABLE if cname is not None else 0
            if idx == highlighted_completion:
                cf |= COMP_HIGHLIGHTED
            comp_flags_list.append(cf)

        seg_arr = (CmdbarSegment * len(seg_structs))(*seg_structs) if seg_structs else None
        comp_arr = (C.c_uint32 * len(comp_flags_list))(*comp_flags_list) if comp_flags_list else None

        hist_n = int(history_count)
        scroll_n = int(scroll_offset)
        max_comp_n = int(max_completions)
        if hist_n < 0 or scroll_n < 0 or max_comp_n < 0:
            raise ValueError("history_count, scroll_offset, and max_completions must be >= 0")

        op = OP_CREATE if self._handle == 0 else OP_PUBLISH
        req = CmdbarRequest(
            op=op,
            flags=flags,
            width=float(width),
            height=float(height),
            scale=float(scale),
            line_h=float(line_h),
            pad_x=float(pad_x),
            pad_y=float(pad_y),
            top_inset=float(top_inset),
            history_count=hist_n,
            scroll_offset=scroll_n,
            max_completions=max_comp_n,
            prompt_x_offset=float(prompt_x_offset),
            input_x=float(input_x),
            selection_x0=sel_x0,
            selection_x1=sel_x1,
            caret_x=float(caret_x),
        )
        reply = CmdbarReply()
        rc = self._lib.narwhal_ui_cmdbar_apply(
            self._handle,
            C.byref(req),
            C.sizeof(req),
            seg_arr,
            len(seg_structs),
            comp_arr,
            len(comp_flags_list),
            C.byref(reply),
            C.sizeof(reply),
        )
        _check_status(rc, "apply")
        if self._handle == 0:
            self._handle = int(reply.handle)
            self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)
        self._revision = int(reply.revision)
        return CmdbarSnapshot(self._lib, reply, option_names, comp_names)

    def publish_console(
        self,
        *,
        width: float,
        height: float,
        scale: float = 1.0,
        tab_row_h: float = 0.0,
        console_margin: float = 5.0,
        input_font: float = 14.0,
        option_band_h: float = 16.0,
        history_count: int = 0,
        scroll_offset: int = 0,
        segments=(),
        measure=None,
        active_modes=(),
        hovered_option=None,
        trailing_space: float = 0.0,
        input_active: bool = False,
        selection_range=None,
        caret_x: float = 0.0,
    ) -> CmdbarSnapshot:
        """Compute and publish a framed two-line console layout snapshot (#489)."""
        flags = REQ_CONSOLE_LAYOUT
        if input_active:
            flags |= REQ_INPUT_ACTIVE
        sel_x0, sel_x1 = 0.0, 0.0
        if selection_range is not None:
            flags |= REQ_HAS_SELECTION
            sel_x0, sel_x1 = float(selection_range[0]), float(selection_range[1])

        active_set = set(active_modes or ())
        option_names = []
        seg_structs = []
        if segments:
            if measure is None:
                raise ValueError("explicit host measure callback is required for segments")
            for text, opt_name in segments:
                w = float(measure(text))
                if opt_name is not None:
                    opt_idx = len(option_names)
                    option_names.append(opt_name)
                    sflags = 0
                    if opt_name in active_set:
                        sflags |= SEG_ACTIVE_MODE
                    if hovered_option is not None and opt_name == hovered_option:
                        sflags |= SEG_HOVERED
                else:
                    opt_idx = -1
                    sflags = 0
                seg_structs.append(CmdbarSegment(w, opt_idx, sflags, 0))

        seg_arr = (CmdbarSegment * len(seg_structs))(*seg_structs) if seg_structs else None
        hist_n = int(history_count)
        scroll_n = int(scroll_offset)
        if hist_n < 0 or scroll_n < 0:
            raise ValueError("history_count and scroll_offset must be >= 0")

        op = OP_CREATE if self._handle == 0 else OP_PUBLISH
        req = CmdbarRequest(
            op=op,
            flags=flags,
            width=float(width),
            height=float(height),
            scale=float(scale),
            line_h=float(option_band_h),
            pad_x=float(console_margin),
            pad_y=float(input_font),
            top_inset=float(tab_row_h),
            history_count=hist_n,
            scroll_offset=scroll_n,
            max_completions=0,
            prompt_x_offset=float(trailing_space),
            input_x=0.0,
            selection_x0=sel_x0,
            selection_x1=sel_x1,
            caret_x=float(caret_x),
        )
        reply = CmdbarReply()
        rc = self._lib.narwhal_ui_cmdbar_apply(
            self._handle,
            C.byref(req),
            C.sizeof(req),
            seg_arr,
            len(seg_structs),
            None,
            0,
            C.byref(reply),
            C.sizeof(reply),
        )
        _check_status(rc, "apply(console)")
        if self._handle == 0:
            self._handle = int(reply.handle)
            self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)
        self._revision = int(reply.revision)
        return CmdbarSnapshot(self._lib, reply, option_names, ())

    def close(self):
        """Destroy the native command-bar handle immediately."""
        if self._handle != 0:
            handle = self._handle
            self._handle = 0
            self._revision = 0
            if self._finalizer is not None:
                self._finalizer.detach()
                self._finalizer = None
            _destroy_handle(self._lib, handle)


# R4: the command bar is painted by the UI core at the host's request. The application
# only publishes plain state when it changes and reads back what was painted.
_paint_bound = None


def _paint_lib():
    global _paint_bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("command-bar painting requires the native UI core")
    if lib is not _paint_bound:
        if lib.narwhal_ui_cmdbar_paint_abi() != 2:
            raise RuntimeError("command-bar paint ABI mismatch")
        u32p, i64p = C.POINTER(C.c_uint32), C.POINTER(C.c_int64)
        lib.narwhal_ui_cmdbar_paint_select_press.argtypes = [C.c_double] * 3 + [u32p, u32p]
        lib.narwhal_ui_cmdbar_paint_select_drag.argtypes = [C.c_double, C.c_double, u32p]
        lib.narwhal_ui_cmdbar_paint_select_release.argtypes = [u32p]
        lib.narwhal_ui_cmdbar_paint_select_clear.argtypes = [C.c_uint32, u32p]
        lib.narwhal_ui_cmdbar_paint_select_state.argtypes = [u32p, u32p, i64p, i64p, i64p]
        lib.narwhal_ui_cmdbar_paint_select_copy.argtypes = [C.c_void_p, C.c_size_t,
                                                            C.POINTER(C.c_size_t)]
        lib.narwhal_ui_cmdbar_paint_select_column_x.argtypes = [C.c_int64, C.c_int64,
                                                                C.POINTER(C.c_double)]
        lib.narwhal_ui_cmdbar_paint_publish.argtypes = [C.c_char_p, C.c_size_t]
        lib.narwhal_ui_cmdbar_paint_info.argtypes = [C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t)]
        lib.narwhal_ui_cmdbar_paint_hit.argtypes = [C.c_double, C.c_double, C.POINTER(C.c_uint32),
                                                    C.POINTER(C.c_int64)]
        lib.narwhal_ui_cmdbar_paint_preview.argtypes = [C.c_uint32, C.c_uint32, C.c_void_p,
                                                        C.c_size_t, C.POINTER(C.c_size_t)]
        _paint_bound = lib
    return lib


def paint_publish(parts):
    """Hand changed state parts (a dict of plain values) to the painter."""
    data = json.dumps(parts, ensure_ascii=False, allow_nan=False).encode("utf-8")
    if _paint_lib().narwhal_ui_cmdbar_paint_publish(data, len(data)) != 0:
        raise ValueError("command-bar painter refused the published state")


def _paint_bytes(fill):
    needed = C.c_size_t()
    status = fill(None, 0, C.byref(needed))
    if status == 2:
        return None
    buf = C.create_string_buffer(needed.value)
    if fill(buf, needed.value, C.byref(needed)) != 0:
        raise RuntimeError("command-bar painter read failed")
    return buf.raw[:needed.value]


def paint_info():
    """What the last paint laid out (boxes, prompt line, category scroll)."""
    return json.loads(_paint_bytes(_paint_lib().narwhal_ui_cmdbar_paint_info))


def paint_hit(x, y):
    """(kind, index) under region-local (x, y) in the last paint: 1 option, 2 tab."""
    kind, index = C.c_uint32(), C.c_int64()
    _paint_lib().narwhal_ui_cmdbar_paint_hit(float(x), float(y), C.byref(kind), C.byref(index))
    return int(kind.value), int(index.value)


def paint_preview(width, height):
    """The list the painter would hand the host for a width x height region, or None."""
    lib = _paint_lib()
    return _paint_bytes(lambda out, cap, needed: lib.narwhal_ui_cmdbar_paint_preview(
        int(width), int(height), out, cap, needed))


# #1028 text selection: Rust (cmdbar_paint_select.rs) hit-tests the painted rows, counts
# clicks, extends drags, paints the highlight and holds the copy text. Which text:
SELECT_NONE, SELECT_HISTORY, SELECT_INPUT = 0, 1, 2


def select_press(x, y, time_ms):
    """Press at region-local (x, y): (which, clicks); which is SELECT_NONE off the text."""
    which, clicks = C.c_uint32(), C.c_uint32()
    if _paint_lib().narwhal_ui_cmdbar_paint_select_press(
            float(x), float(y), float(time_ms), C.byref(which), C.byref(clicks)):
        return SELECT_NONE, 0
    return int(which.value), int(clicks.value)


def select_drag(x, y):
    """Extend a held selection to region-local (x, y); the live drag's text or SELECT_NONE."""
    which = C.c_uint32()
    if _paint_lib().narwhal_ui_cmdbar_paint_select_drag(float(x), float(y), C.byref(which)):
        return SELECT_NONE
    return int(which.value)


def select_release():
    which = C.c_uint32()
    _paint_lib().narwhal_ui_cmdbar_paint_select_release(C.byref(which))
    return int(which.value)


def select_clear(keep=SELECT_NONE):
    """Drop every selection but `keep`; True when a visible one went away."""
    changed = C.c_uint32()
    _paint_lib().narwhal_ui_cmdbar_paint_select_clear(int(keep), C.byref(changed))
    return bool(changed.value)


def select_state():
    """(live drag, input range (lo, hi) or None, input caret column)."""
    drag, has = C.c_uint32(), C.c_uint32()
    lo, hi, caret = C.c_int64(), C.c_int64(), C.c_int64()
    _paint_lib().narwhal_ui_cmdbar_paint_select_state(
        C.byref(drag), C.byref(has), C.byref(lo), C.byref(hi), C.byref(caret))
    return int(drag.value), ((lo.value, hi.value) if has.value else None), int(caret.value)


def select_copy_text():
    """The selected history text, or ""."""
    return (_paint_bytes(_paint_lib().narwhal_ui_cmdbar_paint_select_copy) or b"").decode("utf-8")


def select_column_x(row, col):
    """Region x before column `col` of painted history row `row`, or None."""
    x = C.c_double()
    if _paint_lib().narwhal_ui_cmdbar_paint_select_column_x(int(row), int(col), C.byref(x)):
        return None
    return x.value
