"""Typed host-substring text metric provider and layout ABI 1 adapter (#213, #364).

GPL-3.0-or-later.

Python owns ctypes marshaling, host font/BLF measurement callbacks, and weakref
cleanup. Rust owns the exact-substring metric cache, fail-closed epoch validation,
and layout/fit algorithms (wrap_spans, caret_xy, index_at, selection_rects,
ellipsize, wrap_words).

The single-line command field is laid out and painted by ui_core itself
(`cmdbar_paint.rs`); the layer search and rename fields use `SingleLineTextLayout`.
"""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass
import math
import os
from pathlib import Path
import platform
import struct
import sys
import weakref

_UTF32_CODEC = "utf-32-le" if sys.byteorder == "little" else "utf-32-be"
_LIMIT = 16 * 1024 * 1024

ELLIPSIZE_EMPTY_WHEN_NONPOSITIVE_WIDTH = 1 << 0
ELLIPSIZE_EMPTY_WHEN_EXHAUSTED = 1 << 1
WRAP_WORDS_CLIP = 0
WRAP_WORDS_GREEDY = 1
WRAP_RAIL_LABEL = 2

_MEASURE_CB = C.CFUNCTYPE(
    C.c_uint32,
    C.POINTER(C.c_uint32),
    C.c_size_t,
    C.c_void_p,
    C.POINTER(C.c_double),
)


class _CEpoch(C.Structure):
    _fields_ = [
        ("font_instance", C.c_uint64),
        ("font_revision", C.c_uint64),
        ("size_bits", C.c_uint64),
        ("dpi_scale_bits", C.c_uint64),
        ("style_revision", C.c_uint64),
        ("shaping_epoch", C.c_uint64),
        ("text_revision", C.c_uint64),
        ("wrap_width_bits", C.c_uint64),
    ]


class _CStats(C.Structure):
    _fields_ = [
        ("cached_entries", C.c_uint64),
        ("callback_count", C.c_uint64),
        ("cache_hits", C.c_uint64),
        ("epoch_resets", C.c_uint64),
        ("stale_rejections", C.c_uint64),
        ("failed", C.c_uint64),
    ]


class _CSpan(C.Structure):
    _fields_ = [
        ("start", C.c_int64),
        ("end", C.c_int64),
    ]


class _CRect(C.Structure):
    _fields_ = [
        ("line", C.c_uint64),
        ("x0", C.c_double),
        ("x1", C.c_double),
    ]


class StaleMetricEpochError(RuntimeError):
    """Raised when a layout call's epoch does not match the active metric cache epoch."""


class TextMetricFailureError(RuntimeError):
    """Raised when host substring measurement fails or returns a non-finite width."""


def _f64_bits(value: float) -> int:
    return struct.unpack("<Q", struct.pack("<d", float(value)))[0]


@dataclass(frozen=True)
class TextMetricEpoch:
    """Complete font/style/size/scale/shaping/text/width epoch for exact substring caching."""

    font_instance: int
    font_revision: int
    size: float
    dpi_scale: float
    style_revision: int
    shaping_epoch: int
    text_revision: int
    wrap_width: float = 0.0

    def to_c(self) -> _CEpoch:
        return _CEpoch(
            font_instance=int(self.font_instance),
            font_revision=int(self.font_revision),
            size_bits=_f64_bits(self.size),
            dpi_scale_bits=_f64_bits(self.dpi_scale),
            style_revision=int(self.style_revision),
            shaping_epoch=int(self.shaping_epoch),
            text_revision=int(self.text_revision),
            wrap_width_bits=_f64_bits(self.wrap_width),
        )


@dataclass(frozen=True)
class TextMetricStats:
    cached_entries: int
    callback_count: int
    cache_hits: int
    epoch_resets: int
    stale_rejections: int
    failed: bool


_loaded_library: C.CDLL | None = None


def library() -> C.CDLL:
    global _loaded_library
    if _loaded_library is not None:
        return _loaded_library
    configured = os.environ.get("NARWHAL_UI_CORE_LIBRARY")
    name = (
        "narwhal_ui_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_ui_core.so"
    )
    if configured == "":
        raise RuntimeError("empty NARWHAL_UI_CORE_LIBRARY path")
    path = Path(configured) if configured else Path(__file__).with_name("native") / name
    if configured is None and not path.is_file():
        system = {"win32": "windows"}.get(sys.platform, sys.platform)
        machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(
            platform.machine().lower(), platform.machine().lower()
        )
        path = (
            Path(__file__).resolve().parents[1]
            / "artifacts/ui-core"
            / (system + "-" + machine)
            / name
        )
    if configured is None and not path.is_file():
        raise RuntimeError("required native UI text layout core is unavailable")
    try:
        lib = C.CDLL(str(path))
        u32, u64, i64, sz, f64, vp = (
            C.c_uint32, C.c_uint64, C.c_int64, C.c_size_t, C.c_double, C.c_void_p,
        )
        ep_p, st_p = C.POINTER(_CEpoch), C.POINTER(_CStats)
        sp_p, rc_p = C.POINTER(_CSpan), C.POINTER(_CRect)
        u32_p, u64_p, i64_p, sz_p, f64_p = (
            C.POINTER(u32), C.POINTER(u64), C.POINTER(i64), C.POINTER(sz), C.POINTER(f64),
        )
        lib.narwhal_ui_text_layout_abi.argtypes = []
        lib.narwhal_ui_text_layout_abi.restype = u32
        if lib.narwhal_ui_text_layout_abi() != 1:
            raise RuntimeError("text layout ABI mismatch")
        for sym, args in (
            ("narwhal_ui_text_metrics_create", [ep_p, sz, u64_p]),
            ("narwhal_ui_text_metrics_set_epoch", [u64, ep_p, sz]),
            ("narwhal_ui_text_metrics_stats", [u64, st_p, sz]),
            ("narwhal_ui_text_metrics_destroy", [u64]),
            ("narwhal_ui_text_wrap_spans", [u64, ep_p, sz, vp, sz, f64, _MEASURE_CB, vp, sp_p, sz, sz_p]),
            ("narwhal_ui_text_caret_xy", [u64, ep_p, sz, sp_p, sz, vp, sz, i64, _MEASURE_CB, vp, f64_p, sz_p]),
            ("narwhal_ui_text_index_at", [u64, ep_p, sz, sp_p, sz, vp, sz, f64, i64, _MEASURE_CB, vp, i64_p]),
            ("narwhal_ui_text_selection_rects", [u64, ep_p, sz, sp_p, sz, vp, sz, u32, i64, i64, _MEASURE_CB, vp, rc_p, sz, sz_p]),
            ("narwhal_ui_text_ellipsize", [u64, ep_p, sz, vp, sz, vp, sz, f64, u32, _MEASURE_CB, vp, sz_p, u32_p]),
            ("narwhal_ui_text_wrap_words", [u64, ep_p, sz, vp, sz, f64, u32, _MEASURE_CB, vp, sp_p, sz, sz_p, u32_p, sz, sz_p]),
        ):
            fn = getattr(lib, sym)
            fn.argtypes, fn.restype = args, u32
    except (OSError, AttributeError, RuntimeError) as exc:
        raise RuntimeError("required native UI text layout ABI 1 is unavailable") from exc
    _loaded_library = lib
    return lib


def _encode_text(text: str):
    raw = text.encode(_UTF32_CODEC, "surrogatepass")
    length = len(raw) // 4
    if length > _LIMIT:
        raise OverflowError("text exceeds native layout bound")
    if length == 0:
        return None, 0
    return (C.c_uint32 * length).from_buffer_copy(raw), length


def _encode_spans(spans):
    count = len(spans)
    if count == 0:
        return None, 0
    buf = (_CSpan * count)()
    for i, (start, end) in enumerate(spans):
        buf[i].start = int(start)
        buf[i].end = int(end)
    return buf, count


def _make_callback(measure):
    caught: list[BaseException] = []

    @_MEASURE_CB
    def _cb(ptr, length, _user_data, out_width):
        try:
            if length == 0:
                sub = ""
            else:
                sub = C.string_at(ptr, length * 4).decode(_UTF32_CODEC, "surrogatepass")
            w = float(measure(sub))
            if not math.isfinite(w):
                return 1
            out_width[0] = w
            return 0
        except BaseException as exc:
            caught.append(exc)
            return 1

    return _cb, caught


def _raise_status(rc: int, caught: list[BaseException] | None = None):
    if rc == 0:
        return
    if caught:
        raise caught[0]
    if rc == 1:
        raise ValueError("invalid text layout argument or epoch")
    if rc == 2:
        raise StaleMetricEpochError("stale or mismatched text metric epoch/handle")
    if rc == 3:
        raise OverflowError("text layout capacity or bound exceeded")
    if rc == 4:
        raise RuntimeError("text metric handle busy or registry poisoned")
    if rc == 5:
        raise TextMetricFailureError("host text measurement failed for active epoch")
    if rc in (6, 7):
        raise IndexError("text layout index out of range")
    if rc == 8:
        raise ValueError("text wrapping cannot make progress with this width/measurement")
    raise RuntimeError(f"unexpected text layout status: {rc}")


class NativeTextLayoutSession:
    """Persistent native exact-substring metric cache and layout session."""

    def __init__(self, epoch: TextMetricEpoch, lib: C.CDLL | None = None):
        self.lib = library() if lib is None else lib
        c_epoch = epoch.to_c()
        handle = C.c_uint64(0)
        rc = self.lib.narwhal_ui_text_metrics_create(
            C.byref(c_epoch), C.sizeof(c_epoch), C.byref(handle)
        )
        _raise_status(rc)
        self._handle = int(handle.value)
        self._epoch = epoch
        self._finalizer = weakref.finalize(
            self, self.lib.narwhal_ui_text_metrics_destroy, self._handle
        )

    @property
    def epoch(self) -> TextMetricEpoch:
        return self._epoch

    def close(self) -> None:
        self._finalizer()

    def _prep(self, epoch: TextMetricEpoch | None) -> _CEpoch:
        if not self._finalizer.alive:
            raise StaleMetricEpochError("text metric session is closed")
        return (self._epoch if epoch is None else epoch).to_c()

    def set_epoch(self, epoch: TextMetricEpoch) -> None:
        c_epoch = self._prep(epoch)
        _raise_status(self.lib.narwhal_ui_text_metrics_set_epoch(self._handle, C.byref(c_epoch), C.sizeof(c_epoch)))
        self._epoch = epoch

    def stats(self) -> TextMetricStats:
        self._prep(self._epoch)
        out = _CStats()
        _raise_status(self.lib.narwhal_ui_text_metrics_stats(self._handle, C.byref(out), C.sizeof(out)))
        return TextMetricStats(
            cached_entries=int(out.cached_entries),
            callback_count=int(out.callback_count),
            cache_hits=int(out.cache_hits),
            epoch_resets=int(out.epoch_resets),
            stale_rejections=int(out.stale_rejections),
            failed=bool(out.failed),
        )

    def wrap_spans(
        self, text: str, width: float, measure, *, epoch: TextMetricEpoch | None = None
    ) -> list[tuple[int, int]]:
        c_epoch = self._prep(epoch)
        buf, length = _encode_text(text)
        cb, caught = _make_callback(measure)
        cap = max(1, length + 1)
        out, count = (_CSpan * cap)(), C.c_size_t(0)
        rc = self.lib.narwhal_ui_text_wrap_spans(
            self._handle, C.byref(c_epoch), C.sizeof(c_epoch), buf, length, float(width), cb, None, out, cap, C.byref(count),
        )
        _raise_status(rc, caught)
        return [(int(out[i].start), int(out[i].end)) for i in range(count.value)]

    def caret_xy(
        self, spans, text: str, index: int, measure, line_height=None, *, epoch: TextMetricEpoch | None = None
    ) -> tuple[float, int]:
        del line_height  # Unused by contract, matching legacy caret_xy
        c_epoch = self._prep(epoch)
        buf, length = _encode_text(text)
        s_buf, s_count = _encode_spans(spans)
        cb, caught = _make_callback(measure)
        out_x, out_line = C.c_double(0.0), C.c_size_t(0)
        rc = self.lib.narwhal_ui_text_caret_xy(
            self._handle, C.byref(c_epoch), C.sizeof(c_epoch), s_buf, s_count, buf, length, int(index),
            cb, None, C.byref(out_x), C.byref(out_line),
        )
        _raise_status(rc, caught)
        return (float(out_x.value), int(out_line.value))

    def index_at(
        self, spans, text: str, x: float, line: int, measure, *, epoch: TextMetricEpoch | None = None
    ) -> int:
        c_epoch = self._prep(epoch)
        buf, length = _encode_text(text)
        s_buf, s_count = _encode_spans(spans)
        cb, caught = _make_callback(measure)
        out_index = C.c_int64(0)
        rc = self.lib.narwhal_ui_text_index_at(
            self._handle, C.byref(c_epoch), C.sizeof(c_epoch), s_buf, s_count, buf, length, float(x), int(line),
            cb, None, C.byref(out_index),
        )
        _raise_status(rc, caught)
        return int(out_index.value)

    def selection_rects(
        self, spans, text: str, sel, measure, *, epoch: TextMetricEpoch | None = None
    ) -> list[tuple[int, float, float]]:
        c_epoch = self._prep(epoch)
        buf, length = _encode_text(text)
        s_buf, s_count = _encode_spans(spans)
        cb, caught = _make_callback(measure)
        has_sel = 1 if sel else 0
        sel_lo, sel_hi = (int(sel[0]), int(sel[1])) if sel else (0, 0)
        cap = max(1, s_count)
        out, count = (_CRect * cap)(), C.c_size_t(0)
        rc = self.lib.narwhal_ui_text_selection_rects(
            self._handle, C.byref(c_epoch), C.sizeof(c_epoch), s_buf, s_count, buf, length, has_sel, sel_lo, sel_hi,
            cb, None, out, cap, C.byref(count),
        )
        _raise_status(rc, caught)
        return [(int(out[i].line), float(out[i].x0), float(out[i].x1)) for i in range(count.value)]

    def ellipsize(
        self, text: str, width: float, measure, *, ellipsis: str = "\u2026",
        empty_on_nonpositive_width: bool = True, empty_when_exhausted: bool = True,
        epoch: TextMetricEpoch | None = None,
    ) -> str:
        c_epoch = self._prep(epoch)
        t_buf, t_len = _encode_text(text)
        e_buf, e_len = _encode_text(ellipsis)
        flags = (
            (ELLIPSIZE_EMPTY_WHEN_NONPOSITIVE_WIDTH if empty_on_nonpositive_width else 0)
            | (ELLIPSIZE_EMPTY_WHEN_EXHAUSTED if empty_when_exhausted else 0)
        )
        cb, caught = _make_callback(measure)
        prefix_len, append_ell = C.c_size_t(0), C.c_uint32(0)
        rc = self.lib.narwhal_ui_text_ellipsize(
            self._handle, C.byref(c_epoch), C.sizeof(c_epoch), t_buf, t_len, e_buf, e_len, float(width), flags,
            cb, None, C.byref(prefix_len), C.byref(append_ell),
        )
        _raise_status(rc, caught)
        out = text[: int(prefix_len.value)]
        return out + ellipsis if append_ell.value else out

    def wrap_words(
        self, text: str, width: float, measure, *, mode: int = WRAP_WORDS_CLIP,
        epoch: TextMetricEpoch | None = None,
    ) -> list[str]:
        c_epoch = self._prep(epoch)
        t_buf, t_len = _encode_text(text)
        cb, caught = _make_callback(measure)
        span_cap, cp_cap = max(1, t_len + 1), max(1, t_len * 2 + 2)
        line_count, cp_len = C.c_size_t(0), C.c_size_t(0)
        for _ in range(2):
            out_spans = (_CSpan * span_cap)()
            out_cps = (C.c_uint32 * cp_cap)()
            rc = self.lib.narwhal_ui_text_wrap_words(
                self._handle, C.byref(c_epoch), C.sizeof(c_epoch), t_buf, t_len, float(width), int(mode),
                cb, None, out_spans, span_cap, C.byref(line_count), out_cps, cp_cap, C.byref(cp_len),
            )
            if rc != 3:
                break
            span_cap, cp_cap = max(1, int(line_count.value)), max(1, int(cp_len.value))
        _raise_status(rc, caught)
        n_lines, n_cps = int(line_count.value), int(cp_len.value)
        joined = C.string_at(out_cps, n_cps * 4).decode(_UTF32_CODEC, "surrogatepass") if n_cps else ""
        return [joined[int(out_spans[i].start) : int(out_spans[i].end)] for i in range(n_lines)]


BLF_QUALIFICATION_CORPUS: tuple[tuple[str, float], ...] = (
    ("AVATAR To Wa Te Yo LT P. V, AW VA", 80.0),
    ("fi fl ffi ffl office waffle baffle", 75.0),
    ("e\u0301 a\u0308 o\u0302 n\u0303 cafe\u0301 resume\u0301", 70.0),
    ("日本語テスト 中文测试 한국어 AV fi", 90.0),
    ("ExtrudeCrv BothSides=Yes Solid=Yes", 110.0),
    ("AV fi\n\nalpha   beta   gamma\nlongunbreakableAVfiword", 60.0),
)


def _blf_measure_for(font_id: int, size: float):
    """Return a production host-substring BLF metric callback for `(font_id, size)`."""
    try:
        import blf  # type: ignore[import-not-found]
    except ImportError as exc:
        raise RuntimeError("Blender blf module is unavailable in this environment") from exc
    sized = False

    def _measure(sub: str) -> float:
        nonlocal sized
        if not sized:
            blf.size(font_id, float(size))
            sized = True
        return float(blf.dimensions(font_id, sub)[0])

    return _measure


class SingleLineTextLayout:
    """Persistent native single-line caret/selection layout over Text Layout ABI 1.

    Tracks `(editor_handle, editor_text_revision)` with font, size, DPI scale,
    style, and shaping epochs so steady-state redraws reuse the Rust cache with
    0 host callbacks while any change invalidates deterministically. Fails closed.
    """

    def __init__(self, lib: C.CDLL | None = None):
        self._lib = lib
        self._session: NativeTextLayoutSession | None = None
        self._epoch: TextMetricEpoch | None = None
        self._text_key: tuple | None = None
        self._text_rev: int = 0
        self._measure_ref = None
        self._measure_rev: int = 1

    def close(self) -> None:
        if self._session is not None:
            self._session.close()
            self._session = None
            self._epoch = None
            self._text_key = None

    def stats(self) -> TextMetricStats | None:
        return None if self._session is None else self._session.stats()

    def layout_field(
        self,
        field,
        *,
        size: float,
        dpi_scale: float = 1.0,
        font_id: int = 0,
        font_revision: int = 1,
        style_revision: int = 1,
        shaping_epoch: int = 1,
        measure=None,
    ) -> tuple[float, tuple[float, float] | None]:
        """Return `(caret_x, (sel_x0, sel_x1) | None)` via Rust Text Layout ABI 1."""
        state = field._native.state
        key = (int(state.handle), int(state.text_revision))
        if key != self._text_key:
            self._text_rev += 1
            self._text_key = key
        epoch = TextMetricEpoch(
            font_instance=int(font_id) + 1,
            font_revision=int(font_revision),
            size=float(size),
            dpi_scale=float(dpi_scale),
            style_revision=int(style_revision),
            shaping_epoch=int(shaping_epoch),
            text_revision=self._text_rev,
            wrap_width=0.0,
        )
        if self._session is None:
            self._session = NativeTextLayoutSession(epoch, lib=self._lib)
        elif epoch != self._epoch:
            self._session.set_epoch(epoch)
        self._epoch = epoch

        provider = _blf_measure_for(font_id, size) if measure is None else measure
        text = field.text
        spans = [(0, len(text))]
        sel = field.selection()
        rects = self._session.selection_rects(spans, text, sel, provider, epoch=epoch)
        sel_rect = (rects[0][1], rects[0][2]) if rects else None
        caret_x, _line = self._session.caret_xy(spans, text, field.caret, provider, epoch=epoch)
        return (caret_x, sel_rect)

    def line_index_at(self, text: str, x: float, *, size: float, dpi_scale: float = 1.0,
                      font_id: int = 0, measure=None) -> int:
        """Caret index nearest pixel `x` in one unwrapped line (Rust `index_at`)."""
        epoch, provider = self._line_epoch(text, size, dpi_scale, font_id, measure)
        return self._session.index_at([(0, len(text))], text, x, 0, provider, epoch=epoch)

    def line_span_x(self, text: str, lo: int, hi: int, *, size: float, dpi_scale: float = 1.0,
                    font_id: int = 0, measure=None):
        """`(x0, x1)` of `text[lo:hi]` in one unwrapped line (Rust `selection_rects`)."""
        epoch, provider = self._line_epoch(text, size, dpi_scale, font_id, measure)
        rects = self._session.selection_rects([(0, len(text))], text, (lo, hi), provider,
                                              epoch=epoch)
        return (rects[0][1], rects[0][2]) if rects else None

    def _line_epoch(self, text, size, dpi_scale, font_id, measure):
        if measure is not self._measure_ref:
            self._measure_ref = measure
            self._measure_rev += 1
        key = ("line", text)
        if key != self._text_key:
            self._text_rev += 1
            self._text_key = key
        epoch = TextMetricEpoch(
            font_instance=int(font_id) + 1, font_revision=self._measure_rev, size=float(size),
            dpi_scale=float(dpi_scale), style_revision=1, shaping_epoch=1,
            text_revision=self._text_rev, wrap_width=0.0,
        )
        if self._session is None:
            self._session = NativeTextLayoutSession(epoch, lib=self._lib)
        elif epoch != self._epoch:
            self._session.set_epoch(epoch)
        self._epoch = epoch
        return epoch, (_blf_measure_for(font_id, size) if measure is None else measure)


def _run(width: float, fn):
    s = NativeTextLayoutSession(TextMetricEpoch(1, 1, 13.0, 1.0, 1, 1, 1, float(width)))
    try:
        return fn(s)
    finally:
        s.close()


def wrap_spans(text: str, width: float, measure) -> list[tuple[int, int]]:
    return _run(width, lambda s: s.wrap_spans(text, float(width), measure))


def wrap_lines(text: str, width: float, measure, *, rstrip_spaces: bool = False) -> list[str]:
    return [text[a:b].rstrip(" ") if rstrip_spaces else text[a:b] for a, b in wrap_spans(text, width, measure)]


def ellipsize(
    text: str, width: float, measure, *, ellipsis: str = "\u2026",
    empty_on_nonpositive_width: bool = True, empty_when_exhausted: bool = True,
) -> str:
    return _run(width, lambda s: s.ellipsize(
        text, float(width), measure, ellipsis=ellipsis,
        empty_on_nonpositive_width=empty_on_nonpositive_width, empty_when_exhausted=empty_when_exhausted,
    ))


def fit(text: str, width: float, measure) -> str:
    return ellipsize(
        text, width, measure, ellipsis="...",
        empty_on_nonpositive_width=False, empty_when_exhausted=False,
    )


def wrap_words(text: str, width: float, measure, *, mode: int = WRAP_WORDS_CLIP) -> list[str]:
    return _run(width, lambda s: s.wrap_words(text, float(width), measure, mode=mode))


def qualify_against_blf(samples: list[tuple[str, float]], font_id: int = 0, size: float = 13.0, dpi_scale: float = 1.0) -> dict:
    """Validate wrap, caret, pointer, selection, ellipsize and wrap_words in the supplied BLF context.

    Raises RuntimeError when Blender's `blf` runtime is unavailable.
    """
    if not samples:
        raise ValueError("BLF qualification requires a non-empty sample corpus")

    try:
        import blf  # type: ignore[import-not-found]
    except ImportError as exc:
        raise RuntimeError("Blender blf module is unavailable in this environment") from exc

    blf.size(font_id, size * dpi_scale)

    def blf_measure(sub: str) -> float:
        return float(blf.dimensions(font_id, sub)[0])

    results = []
    for rev, (text, width) in enumerate(samples, start=1):
        epoch = TextMetricEpoch(
            font_instance=font_id + 1, font_revision=1, size=size, dpi_scale=dpi_scale,
            style_revision=1, shaping_epoch=1, text_revision=rev, wrap_width=width,
        )
        session = NativeTextLayoutSession(epoch)
        try:
            nat_spans = session.wrap_spans(text, width, blf_measure)
            if not nat_spans or nat_spans[0][0] != 0 or nat_spans[-1][1] != len(text):
                raise AssertionError(f"BLF wrap_spans coverage mismatch: {nat_spans!r}")
            for idx in range(len(text) + 1):
                cx, line = session.caret_xy(nat_spans, text, idx, blf_measure)
                exp_line = max((i for i, (s, _) in enumerate(nat_spans) if s <= idx), default=0)
                s, e = nat_spans[exp_line]
                exp_cx = blf_measure(text[s:min(idx, e)])
                if line != exp_line or not math.isfinite(cx) or abs(cx - exp_cx) > 1e-6:
                    raise AssertionError(f"BLF caret_xy mismatch at {idx}: {(cx, line)!r} != {(exp_cx, exp_line)!r}")
            for line, (start, end) in enumerate(nat_spans):
                soft = line + 1 < len(nat_spans) and nat_spans[line + 1][0] == end and end > start
                last = end - 1 if soft else end
                boundaries = [blf_measure(text[start:i]) for i in range(start, last + 1)]
                for x in (-1.0, 0.0, *boundaries, max(boundaries, default=0.0) + 1.0):
                    got = session.index_at(nat_spans, text, x, line, blf_measure)
                    exp_got = start + min(range(len(boundaries)), key=lambda j: abs(boundaries[j] - x))
                    if got != exp_got:
                        raise AssertionError(f"BLF index_at mismatch on line {line} at {x}: {got} != {exp_got}")
            session.selection_rects(nat_spans, text, (0, len(text)), blf_measure)
            clipped = session.ellipsize(text, width, blf_measure)
            if width > 0 and clipped and blf_measure(clipped) > width + 1e-6:
                raise AssertionError(f"BLF ellipsize exceeded width {width}: {clipped!r}")
            session.wrap_words(text, width, blf_measure, mode=WRAP_WORDS_GREEDY)
            results.append({"text_len": len(text), "width": width, "stats": session.stats()})
        finally:
            session.close()
    return {"qualified": True, "scope": "supplied_font_context_and_samples_only",
            "operations": ["wrap_spans", "caret_xy", "index_at", "selection_rects", "ellipsize", "wrap_words"],
            "samples": len(results), "details": results}
