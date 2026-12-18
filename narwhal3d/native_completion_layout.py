"""Bounded completion popup layout & immutable revisioned snapshot bridge (#212).

Reuses the shared `narwhal_ui_core` library handle. Rust computes all draw and
hit-test geometry once per published revision; Python owns only ctypes FFI,
explicit host text measurement callbacks, opaque label maps, and handle GC.

No Python fallback layout engine is constructed here; missing libraries or ABI
mismatches fail closed.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
from itertools import islice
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

# Request flags (must match native/ui_core/src/completion.rs)
REQ_SCALE_METRICS = 1 << 0
REQ_AUTO_WIDTH = 1 << 1
REQ_CLAMP_X = 1 << 2
REQ_CLAMP_HIGHLIGHT = 1 << 3

# Entry input flags
COMP_CLICKABLE = 1 << 0

# Draw item kinds
ITEM_CLIP_FRAME = 0
ITEM_BACKDROP = 1
ITEM_ROW = 2

# Draw item flags
ITEM_FLAG_CLICKABLE = 1 << 0
ITEM_FLAG_CLIPPED = 1 << 1
ITEM_FLAG_HIGHLIGHTED = 1 << 2

# Hit kinds
HIT_OUTSIDE = 0
HIT_BACKDROP = 1
HIT_DIVIDER = 2
HIT_ROW = 3

OP_CREATE = 0
OP_PUBLISH = 1
OP_DESTROY = 2

MAX_COMPLETIONS = 4096
_U64_MAX = (1 << 64) - 1
_I64_MIN = -(1 << 63)
_I64_MAX = (1 << 63) - 1

Rect = C.c_double * 4


class StaleSnapshotError(RuntimeError):
    """Raised when reading or hit-testing a superseded or closed snapshot."""


class CompletionEntryInput(C.Structure):
    _fields_ = [
        ("label_width", C.c_double),
        ("flags", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class CompletionRequest(C.Structure):
    _fields_ = [
        ("op", C.c_uint32),
        ("flags", C.c_uint32),
        ("anchor_x", C.c_double),
        ("anchor_y", C.c_double),
        ("bounds_x", C.c_double),
        ("bounds_y", C.c_double),
        ("bounds_width", C.c_double),
        ("bounds_height", C.c_double),
        ("scale", C.c_double),
        ("line_h", C.c_double),
        ("pad_x", C.c_double),
        ("pad_y", C.c_double),
        ("min_width", C.c_double),
        ("max_width", C.c_double),
        ("max_rows", C.c_uint64),
        ("scroll_offset", C.c_uint64),
        ("highlighted_index", C.c_int64),
    ]


class CompletionReply(C.Structure):
    _fields_ = [
        ("handle", C.c_uint64),
        ("revision", C.c_uint64),
        ("item_count", C.c_uint64),
        ("max_rows_fit", C.c_uint64),
        ("visible_rows", C.c_uint64),
        ("scroll_offset", C.c_uint64),
        ("max_scroll", C.c_uint64),
        ("highlighted_index", C.c_int64),
        ("popup_rect", Rect),
        ("clip_rect", Rect),
        ("effective_width", C.c_double),
        ("effective_line_h", C.c_double),
        ("effective_scale", C.c_double),
        ("effective_pad_x", C.c_double),
        ("effective_pad_y", C.c_double),
    ]


class CompletionDrawItem(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("flags", C.c_uint32),
        ("index", C.c_int64),
        ("rect", Rect),
        ("unclipped_rect", Rect),
    ]


class CompletionHitResult(C.Structure):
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
        raise RuntimeError("completion popup layout requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_completion_abi.argtypes = []
        lib.narwhal_ui_completion_abi.restype = C.c_uint32
        if lib.narwhal_ui_completion_abi() != 1:
            raise RuntimeError("completion popup layout ABI mismatch")
        lib.narwhal_ui_completion_apply.argtypes = [
            C.c_uint64,
            C.POINTER(CompletionRequest),
            C.c_size_t,
            C.POINTER(CompletionEntryInput),
            C.c_size_t,
            C.POINTER(CompletionReply),
            C.c_size_t,
        ]
        lib.narwhal_ui_completion_apply.restype = C.c_uint32
        lib.narwhal_ui_completion_read.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_size_t,
            C.POINTER(CompletionDrawItem),
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_completion_read.restype = C.c_uint32
        lib.narwhal_ui_completion_hit.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_double,
            C.c_double,
            C.POINTER(CompletionHitResult),
            C.c_size_t,
        ]
        lib.narwhal_ui_completion_hit.restype = C.c_uint32
        lib.narwhal_ui_completion_step.argtypes = [
            C.c_uint64,
            C.c_uint64,
            C.c_int64,
            C.c_int64,
            C.POINTER(C.c_int64),
        ]
        lib.narwhal_ui_completion_step.restype = C.c_uint32
    except (AttributeError, RuntimeError) as exc:
        raise RuntimeError("UI core lacks supported completion popup layout ABI 1") from exc
    _bound = lib
    return lib


def _destroy_handle(lib, handle):
    if not handle:
        return
    req = CompletionRequest(op=OP_DESTROY)
    reply = CompletionReply()
    lib.narwhal_ui_completion_apply(
        handle,
        C.byref(req),
        C.sizeof(req),
        None,
        0,
        C.byref(reply),
        C.sizeof(reply),
    )


def _check_status(rc, context):
    if rc == 0:
        return
    if rc == 2:
        raise StaleSnapshotError(f"stale or closed completion popup snapshot during {context}")
    if rc == 1:
        raise ValueError(f"invalid completion popup argument during {context}")
    if rc == 3:
        raise OverflowError(f"completion popup resource bound exceeded during {context}")
    raise RuntimeError(f"completion popup native error {rc} during {context}")


class CompletionSnapshot:
    """Immutable view of one published completion popup layout revision."""

    __slots__ = (
        "_lib",
        "_handle",
        "_revision",
        "_item_count",
        "_max_rows_fit",
        "_visible_rows",
        "_scroll_offset",
        "_max_scroll",
        "_highlighted_index",
        "_popup_rect",
        "_clip_rect",
        "_effective_width",
        "_effective_line_h",
        "_effective_scale",
        "_effective_pad_x",
        "_effective_pad_y",
        "_entry_names",
    )

    def __init__(self, lib, reply: CompletionReply, entry_names):
        self._lib = lib
        self._handle = int(reply.handle)
        self._revision = int(reply.revision)
        self._item_count = int(reply.item_count)
        self._max_rows_fit = int(reply.max_rows_fit)
        self._visible_rows = int(reply.visible_rows)
        self._scroll_offset = int(reply.scroll_offset)
        self._max_scroll = int(reply.max_scroll)
        self._highlighted_index = int(reply.highlighted_index)
        self._popup_rect = tuple(float(v) for v in reply.popup_rect)
        self._clip_rect = tuple(float(v) for v in reply.clip_rect)
        self._effective_width = float(reply.effective_width)
        self._effective_line_h = float(reply.effective_line_h)
        self._effective_scale = float(reply.effective_scale)
        self._effective_pad_x = float(reply.effective_pad_x)
        self._effective_pad_y = float(reply.effective_pad_y)
        self._entry_names = tuple(entry_names)

    @property
    def handle(self) -> int:
        return self._handle

    @property
    def revision(self) -> int:
        return self._revision

    @property
    def item_count(self) -> int:
        return self._item_count

    @property
    def max_rows_fit(self) -> int:
        return self._max_rows_fit

    @property
    def visible_rows(self) -> int:
        return self._visible_rows

    @property
    def scroll_offset(self) -> int:
        return self._scroll_offset

    @property
    def max_scroll(self) -> int:
        return self._max_scroll

    @property
    def highlighted_index(self) -> int:
        return self._highlighted_index

    @property
    def popup_rect(self) -> tuple[float, ...]:
        return self._popup_rect

    @property
    def clip_rect(self) -> tuple[float, ...]:
        return self._clip_rect

    @property
    def effective_width(self) -> float:
        return self._effective_width

    @property
    def effective_line_h(self) -> float:
        return self._effective_line_h

    @property
    def effective_scale(self) -> float:
        return self._effective_scale

    @property
    def effective_pad_x(self) -> float:
        return self._effective_pad_x

    @property
    def effective_pad_y(self) -> float:
        return self._effective_pad_y

    @property
    def entry_names(self) -> tuple:
        return self._entry_names

    @property
    def highlighted_name(self):
        if 0 <= self._highlighted_index < len(self._entry_names):
            return self._entry_names[self._highlighted_index]
        return None

    def read_items(self):
        """Read immutable draw/hit items from Rust for this exact revision."""
        total = C.c_size_t(0)
        rc = self._lib.narwhal_ui_completion_read(
            self._handle, self._revision, 0, None, 0, C.byref(total)
        )
        _check_status(rc, "read(size)")
        count = total.value
        if count == 0:
            return ()
        buf = (CompletionDrawItem * count)()
        rc = self._lib.narwhal_ui_completion_read(
            self._handle, self._revision, 0, buf, count, C.byref(total)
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

    def step(self, from_index: int, delta: int) -> int:
        """One arrow-key highlight step over this snapshot's drawn rows (Rust)."""
        out = C.c_int64(0)
        rc = self._lib.narwhal_ui_completion_step(
            self._handle, self._revision, int(from_index), int(delta), C.byref(out)
        )
        _check_status(rc, "step")
        return int(out.value)

    def hit(self, x: float, y: float):
        """Hit-test `(x, y)` against this exact immutable snapshot revision."""
        out = CompletionHitResult()
        rc = self._lib.narwhal_ui_completion_hit(
            self._handle,
            self._revision,
            float(x),
            float(y),
            C.byref(out),
            C.sizeof(out),
        )
        _check_status(rc, "hit")
        kind = int(out.kind)
        idx = int(out.index)
        name = None
        if kind == HIT_ROW and 0 <= idx < len(self._entry_names):
            name = self._entry_names[idx]
        return {
            "kind": kind,
            "flags": int(out.flags),
            "index": idx,
            "item_index": int(out.item_index),
            "rect": tuple(float(v) for v in out.rect),
            "name": name,
            "inside": kind != HIT_OUTSIDE,
        }


class CompletionLayout:
    """Persistent completion popup layout owner publishing immutable revisioned snapshots."""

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

    def publish(
        self,
        *,
        anchor_x: float,
        anchor_y: float,
        bounds_x: float = 0.0,
        bounds_y: float = 0.0,
        bounds_width: float,
        bounds_height: float,
        scale: float = 1.0,
        line_h: float = 16.0,
        pad_x: float = 12.0,
        pad_y: float = 3.0,
        min_width: float = 260.0,
        max_width: float = 0.0,
        max_rows: int = 12,
        scroll_offset: int = 0,
        highlighted_index: int = 0,
        entries=(),
        measure=None,
        scale_metrics: bool = False,
        auto_width: bool = False,
        clamp_x: bool = False,
        clamp_highlight: bool = True,
    ) -> CompletionSnapshot:
        """Compute and publish a new immutable revisioned completion popup snapshot.

        Host text measurements remain explicit: when `auto_width` is True and
        clickable entries exist (or whenever `measure` is provided), `measure(name)`
        is called for each non-divider entry and only the resulting widths are sent
        to Rust.
        """
        flags = 0
        if scale_metrics:
            flags |= REQ_SCALE_METRICS
        if auto_width:
            flags |= REQ_AUTO_WIDTH
        if clamp_x:
            flags |= REQ_CLAMP_X
        if clamp_highlight:
            flags |= REQ_CLAMP_HIGHLIGHT

        max_rows_n = int(max_rows)
        scroll_n = int(scroll_offset)
        highlight_n = int(highlighted_index)
        if max_rows_n < 0 or scroll_n < 0:
            raise ValueError("max_rows and scroll_offset must be >= 0")
        if max_rows_n > MAX_COMPLETIONS:
            raise OverflowError(f"max_rows exceeds native limit ({MAX_COMPLETIONS})")
        if scroll_n > _U64_MAX:
            raise OverflowError("scroll_offset exceeds uint64 range")
        if not (_I64_MIN <= highlight_n <= _I64_MAX):
            raise OverflowError("highlighted_index exceeds int64 range")

        entry_names = list(islice(entries or (), MAX_COMPLETIONS + 1))
        if len(entry_names) > MAX_COMPLETIONS:
            raise OverflowError(
                f"completion popup entries exceed native limit ({MAX_COMPLETIONS})"
            )
        has_clickable = any(name is not None for name in entry_names)
        if auto_width and has_clickable and measure is None:
            raise ValueError("explicit host measure callback is required when auto_width is enabled")

        entry_structs = []
        for name in entry_names:
            if name is None:
                entry_structs.append(CompletionEntryInput(0.0, 0, 0))
            else:
                w = float(measure(name)) if measure is not None else 0.0
                entry_structs.append(CompletionEntryInput(w, COMP_CLICKABLE, 0))

        entry_arr = (
            (CompletionEntryInput * len(entry_structs))(*entry_structs)
            if entry_structs
            else None
        )

        with self._lock:
            op = OP_CREATE if self._handle == 0 else OP_PUBLISH
            req = CompletionRequest(
                op=op,
                flags=flags,
                anchor_x=float(anchor_x),
                anchor_y=float(anchor_y),
                bounds_x=float(bounds_x),
                bounds_y=float(bounds_y),
                bounds_width=float(bounds_width),
                bounds_height=float(bounds_height),
                scale=float(scale),
                line_h=float(line_h),
                pad_x=float(pad_x),
                pad_y=float(pad_y),
                min_width=float(min_width),
                max_width=float(max_width),
                max_rows=max_rows_n,
                scroll_offset=scroll_n,
                highlighted_index=highlight_n,
            )
            reply = CompletionReply()
            rc = self._lib.narwhal_ui_completion_apply(
                self._handle,
                C.byref(req),
                C.sizeof(req),
                entry_arr,
                len(entry_structs),
                C.byref(reply),
                C.sizeof(reply),
            )
            _check_status(rc, "apply")
            if self._handle == 0:
                self._handle = int(reply.handle)
                self._finalizer = weakref.finalize(
                    self, _destroy_handle, self._lib, self._handle
                )
            self._revision = int(reply.revision)
            return CompletionSnapshot(self._lib, reply, entry_names)

    def close(self):
        """Destroy the native completion popup handle immediately."""
        with self._lock:
            if self._handle != 0:
                handle = self._handle
                self._handle = 0
                self._revision = 0
                if self._finalizer is not None:
                    self._finalizer.detach()
                    self._finalizer = None
                _destroy_handle(self._lib, handle)
