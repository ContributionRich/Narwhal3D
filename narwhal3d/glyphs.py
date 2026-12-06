"""Small vector glyphs for panel chrome, as flat triangle lists (no bpy).

All triangle geometry and bounds calculations are owned by Rust `native/ui_core`
(`narwhal_ui_glyph_batch` / `narwhal_ui_glyph_bounds`). Python provides fail-closed
ctypes transport, preallocated scratch buffers, and a bounded warm-redraw cache.
"""
from __future__ import annotations

from collections import OrderedDict
import ctypes as C
from pathlib import Path
import struct
import sys

if __package__:
    from . import native_textfield
else:
    # Standalone script/test imports (such as spike/test_glyphs.py) have no package.
    import importlib.util as _importlib_util

    _loader_name = "_narwhal_native_textfield"
    if _loader_name not in sys.modules:
        _spec = _importlib_util.spec_from_file_location(
            _loader_name, Path(__file__).with_name("native_textfield.py")
        )
        _mod = _importlib_util.module_from_spec(_spec)
        sys.modules[_loader_name] = _mod
        _spec.loader.exec_module(_mod)
    native_textfield = sys.modules[_loader_name]

MAX_SPECS = 4096
MAX_POINTS = 65536
MAX_VERTICES = 262144
_CACHE_MAX = 512
_BATCH_CACHE_MAX = 32
_BATCH_CACHE_VERTS_MAX = 131072

_KIND_DISC = 0
_KIND_SEGMENT = 1
_KIND_POLYLINE = 2
_KIND_ARC = 3
_KIND_RECT = 4
_KIND_EYE = 5
_KIND_LOCK = 6
_KIND_PLUS = 7
_KIND_ELLIPSIS = 8
_KIND_TICK = 9
_KIND_MAGNIFIER = 10

_FLAG_PRIMARY = 1
_FLAG_HAS_WIDTH = 2

_UNPACK_XY = struct.Struct("dd").iter_unpack


class _Point(C.Structure):
    _fields_ = [("x", C.c_double), ("y", C.c_double)]


class _GlyphSpec(C.Structure):
    _fields_ = [
        ("kind", C.c_uint32),
        ("flags", C.c_uint32),
        ("segments", C.c_uint32),
        ("point_start", C.c_uint32),
        ("point_count", C.c_uint32),
        ("reserved", C.c_uint32),
        ("a", C.c_double),
        ("b", C.c_double),
        ("c", C.c_double),
        ("d", C.c_double),
        ("e", C.c_double),
        ("f", C.c_double),
    ]


class _GlyphSpan(C.Structure):
    _fields_ = [("vertex_start", C.c_uint32), ("vertex_count", C.c_uint32)]


_bound_lib = None
_fn_batch = None
_fn_bounds = None

_spec_scratch = (_GlyphSpec * 128)()
_span_scratch = (_GlyphSpan * 128)()
_point_scratch = (_Point * 256)()
_vert_scratch = (_Point * 8192)()
_busy = False

_scalar_cache: OrderedDict[tuple, tuple[tuple[float, float], ...]] = OrderedDict()
_batch_cache: OrderedDict[tuple, tuple[int, tuple[tuple[tuple[float, float], ...], ...]]] = OrderedDict()
_batch_cached_verts = 0


def _bind():
    global _bound_lib, _fn_batch, _fn_bounds
    try:
        lib = native_textfield.library()
    except RuntimeError as exc:
        raise RuntimeError("required native UI glyph ABI 1 is unavailable") from exc
    if lib is _bound_lib and _fn_batch is not None and _fn_bounds is not None:
        return _fn_batch, _fn_bounds
    try:
        abi = lib.narwhal_ui_glyph_abi
        abi.argtypes, abi.restype = [], C.c_uint32
        if abi() != 1:
            raise RuntimeError("glyph ABI mismatch")
        batch_fn = lib.narwhal_ui_glyph_batch
        batch_fn.argtypes = [
            C.POINTER(_GlyphSpec),
            C.c_size_t,
            C.POINTER(_Point),
            C.c_size_t,
            C.POINTER(_GlyphSpan),
            C.c_size_t,
            C.POINTER(_Point),
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        batch_fn.restype = C.c_uint32
        bounds_fn = lib.narwhal_ui_glyph_bounds
        bounds_fn.argtypes = [
            C.POINTER(_Point),
            C.c_size_t,
            C.POINTER(C.c_double),
            C.c_size_t,
            C.POINTER(C.c_uint32),
        ]
        bounds_fn.restype = C.c_uint32
    except (AttributeError, RuntimeError) as exc:
        raise RuntimeError("required native UI glyph ABI 1 is unavailable") from exc
    _bound_lib = lib
    _fn_batch = batch_fn
    _fn_bounds = bounds_fn
    return batch_fn, bounds_fn


def clear_cache() -> None:
    """Clear the bounded Python-side warm glyph caches."""
    global _batch_cached_verts
    _scalar_cache.clear()
    _batch_cache.clear()
    _batch_cached_verts = 0


def _segments_arg(segments) -> int:
    if isinstance(segments, bool) or not isinstance(segments, int):
        raise TypeError("segments must be an integer")
    if segments < 0:
        return 0
    if segments > 0xFFFF_FFFF:
        raise OverflowError("segments exceeds native uint32 domain")
    return segments


def _width_flag(width):
    if width is None:
        return 0, 0.0
    return _FLAG_HAS_WIDTH, float(width)


def _encode_spec(item, point_offset: int, out_points: list[tuple[float, float]]):
    name = item[0]
    if name == "disc":
        cx, cy, r = float(item[1]), float(item[2]), float(item[3])
        segs = _segments_arg(item[4]) if len(item) > 4 else 16
        return _KIND_DISC, 0, segs, 0, 0, cx, cy, r, 0.0, 0.0, 0.0, (name, cx, cy, r, segs)
    if name == "segment":
        x0, y0, x1, y1, w = float(item[1]), float(item[2]), float(item[3]), float(item[4]), float(item[5])
        return _KIND_SEGMENT, 0, 0, 0, 0, x0, y0, x1, y1, w, 0.0, (name, x0, y0, x1, y1, w)
    if name == "polyline":
        pts_list = []
        for p in item[1]:
            if point_offset + len(out_points) + len(pts_list) >= MAX_POINTS:
                raise ValueError("glyph point count exceeds native bound")
            pts_list.append((float(p[0]), float(p[1])))
        pts = tuple(pts_list)
        w = float(item[2])
        closed = bool(item[3]) if len(item) > 3 else False
        start = point_offset + len(out_points)
        out_points.extend(pts)
        flags = _FLAG_PRIMARY if closed else 0
        return _KIND_POLYLINE, flags, 0, start, len(pts), 0.0, 0.0, 0.0, 0.0, w, 0.0, (name, pts, w, closed)
    if name == "arc":
        cx, cy, r = float(item[1]), float(item[2]), float(item[3])
        a0, a1, w = float(item[4]), float(item[5]), float(item[6])
        segs = _segments_arg(item[7]) if len(item) > 7 else 12
        return _KIND_ARC, 0, segs, 0, 0, cx, cy, r, a0, a1, w, (name, cx, cy, r, a0, a1, w, segs)
    if name == "rect":
        x0, y0, x1, y1 = float(item[1]), float(item[2]), float(item[3]), float(item[4])
        return _KIND_RECT, 0, 0, 0, 0, x0, y0, x1, y1, 0.0, 0.0, (name, x0, y0, x1, y1)
    if name == "eye":
        cx, cy, size = float(item[1]), float(item[2]), float(item[3])
        open_ = bool(item[4]) if len(item) > 4 else True
        w_arg = item[5] if len(item) > 5 else None
        wf, w = _width_flag(w_arg)
        flags = (_FLAG_PRIMARY if open_ else 0) | wf
        return _KIND_EYE, flags, 0, 0, 0, cx, cy, size, 0.0, w, 0.0, (name, cx, cy, size, open_, w_arg if w_arg is None else w)
    if name == "lock":
        cx, cy, size = float(item[1]), float(item[2]), float(item[3])
        locked = bool(item[4]) if len(item) > 4 else True
        w_arg = item[5] if len(item) > 5 else None
        wf, w = _width_flag(w_arg)
        flags = (_FLAG_PRIMARY if locked else 0) | wf
        return _KIND_LOCK, flags, 0, 0, 0, cx, cy, size, 0.0, w, 0.0, (name, cx, cy, size, locked, w_arg if w_arg is None else w)
    if name == "plus":
        cx, cy, size = float(item[1]), float(item[2]), float(item[3])
        w_arg = item[4] if len(item) > 4 else None
        wf, w = _width_flag(w_arg)
        return _KIND_PLUS, wf, 0, 0, 0, cx, cy, size, 0.0, w, 0.0, (name, cx, cy, size, w_arg if w_arg is None else w)
    if name == "ellipsis":
        cx, cy, size = float(item[1]), float(item[2]), float(item[3])
        return _KIND_ELLIPSIS, 0, 0, 0, 0, cx, cy, size, 0.0, 0.0, 0.0, (name, cx, cy, size)
    if name == "tick":
        cx, cy, size = float(item[1]), float(item[2]), float(item[3])
        w_arg = item[4] if len(item) > 4 else None
        wf, w = _width_flag(w_arg)
        return _KIND_TICK, wf, 0, 0, 0, cx, cy, size, 0.0, w, 0.0, (name, cx, cy, size, w_arg if w_arg is None else w)
    if name == "magnifier":
        cx, cy, size = float(item[1]), float(item[2]), float(item[3])
        w_arg = item[4] if len(item) > 4 else None
        wf, w = _width_flag(w_arg)
        return _KIND_MAGNIFIER, wf, 0, 0, 0, cx, cy, size, 0.0, w, 0.0, (name, cx, cy, size, w_arg if w_arg is None else w)
    raise ValueError(f"unknown glyph kind: {name!r}")


def _ensure_scratch(spec_n: int, point_n: int, vert_n: int):
    global _spec_scratch, _span_scratch, _point_scratch, _vert_scratch
    if spec_n > len(_spec_scratch):
        cap = min(MAX_SPECS, max(spec_n, len(_spec_scratch) * 2))
        _spec_scratch = (_GlyphSpec * cap)()
        _span_scratch = (_GlyphSpan * cap)()
    if point_n > len(_point_scratch):
        cap = min(MAX_POINTS, max(point_n, len(_point_scratch) * 2))
        _point_scratch = (_Point * cap)()
    if vert_n > len(_vert_scratch):
        cap = min(MAX_VERTICES, max(vert_n, len(_vert_scratch) * 2))
        _vert_scratch = (_Point * cap)()


def _run_native_batch(encoded_specs, points_list):
    global _busy, _vert_scratch
    batch_fn, _ = _bind()
    spec_n = len(encoded_specs)
    point_n = len(points_list)
    if spec_n == 0:
        return (), ()
    if spec_n > MAX_SPECS or point_n > MAX_POINTS:
        raise ValueError("glyph batch exceeds native bound")

    use_scratch = not _busy
    if use_scratch:
        _busy = True
    try:
        if use_scratch:
            _ensure_scratch(spec_n, point_n, 0)
            spec_buf = _spec_scratch
            span_buf = _span_scratch
            pt_buf = _point_scratch if point_n else None
            vert_buf = _vert_scratch
        else:
            spec_buf = (_GlyphSpec * spec_n)()
            span_buf = (_GlyphSpan * spec_n)()
            pt_buf = (_Point * point_n)() if point_n else None
            vert_buf = (_Point * min(MAX_VERTICES, max(256, spec_n * 64)))()

        for i, row in enumerate(encoded_specs):
            s = spec_buf[i]
            s.kind, s.flags, s.segments, s.point_start, s.point_count = row[0], row[1], row[2], row[3], row[4]
            s.reserved = 0
            s.a, s.b, s.c, s.d, s.e, s.f = row[5], row[6], row[7], row[8], row[9], row[10]
        if point_n:
            for i, (px, py) in enumerate(points_list):
                p = pt_buf[i]
                p.x, p.y = px, py

        needed = C.c_size_t()
        rc = batch_fn(
            spec_buf, spec_n,
            pt_buf, point_n,
            span_buf, spec_n,
            vert_buf, len(vert_buf),
            C.byref(needed),
        )
        if rc == 3 and needed.value > len(vert_buf) and needed.value <= MAX_VERTICES:
            if use_scratch:
                _ensure_scratch(spec_n, point_n, needed.value)
                vert_buf = _vert_scratch
            else:
                vert_buf = (_Point * needed.value)()
            rc = batch_fn(
                spec_buf, spec_n,
                pt_buf, point_n,
                span_buf, spec_n,
                vert_buf, len(vert_buf),
                C.byref(needed),
            )
        if rc == 3:
            raise OverflowError("glyph batch exceeds native capacity bound")
        if rc != 0:
            raise RuntimeError(f"native glyph batch failed ({rc})")

        total = needed.value
        if total == 0:
            return (), tuple((0, 0) for _ in range(spec_n))
        verts = tuple(_UNPACK_XY(memoryview(vert_buf)[:total]))
        spans = tuple((span_buf[i].vertex_start, span_buf[i].vertex_count) for i in range(spec_n))
        return verts, spans
    finally:
        if use_scratch:
            _busy = False


def _scalar_call(spec_tuple):
    pts: list[tuple[float, float]] = []
    enc = _encode_spec(spec_tuple, 0, pts)
    key = enc[11]
    cached = _scalar_cache.get(key)
    if cached is not None:
        _scalar_cache.move_to_end(key)
        return list(cached)
    verts, _ = _run_native_batch((enc,), pts)
    if len(verts) <= 4096:
        _scalar_cache[key] = verts
        while len(_scalar_cache) > _CACHE_MAX:
            _scalar_cache.popitem(last=False)
    return list(verts)


def batch(specs):
    """Build triangle lists for a sequence of glyph spec tuples in one native call."""
    pts: list[tuple[float, float]] = []
    encoded = []
    keys = []
    for item in specs:
        if len(encoded) >= MAX_SPECS:
            raise ValueError("glyph batch exceeds native bound")
        enc = _encode_spec(item, 0, pts)
        encoded.append(enc)
        keys.append(enc[11])
    if not encoded:
        return []
    cache_key = (tuple(keys),)
    hit = _batch_cache.get(cache_key)
    if hit is not None:
        _batch_cache.move_to_end(cache_key)
        return [list(g) for g in hit[1]]
    verts, spans = _run_native_batch(encoded, pts)
    result_tuples = tuple(verts[start:start + count] for start, count in spans)
    _store_batch_cache(cache_key, len(verts), result_tuples)
    return [list(g) for g in result_tuples]


def batch_groups(groups):
    """Build one concatenated triangle list per spec group in a single native call."""
    pts: list[tuple[float, float]] = []
    encoded = []
    group_counts = []
    keys = []
    for grp in groups:
        if len(group_counts) >= MAX_SPECS:
            raise ValueError("glyph group count exceeds native bound")
        count = 0
        for item in grp:
            if len(encoded) >= MAX_SPECS:
                raise ValueError("glyph batch exceeds native bound")
            enc = _encode_spec(item, 0, pts)
            encoded.append(enc)
            keys.append(enc[11])
            count += 1
        group_counts.append(count)
    if not group_counts:
        return []
    if not encoded:
        return [[] for _ in group_counts]
    cache_key = (tuple(group_counts), tuple(keys))
    hit = _batch_cache.get(cache_key)
    if hit is not None:
        _batch_cache.move_to_end(cache_key)
        return [list(g) for g in hit[1]]
    verts, spans = _run_native_batch(encoded, pts)
    result_groups = []
    idx = 0
    for count in group_counts:
        if count == 0:
            result_groups.append(())
            continue
        start = spans[idx][0]
        end_span = spans[idx + count - 1]
        end = end_span[0] + end_span[1]
        result_groups.append(verts[start:end])
        idx += count
    result_tuples = tuple(result_groups)
    _store_batch_cache(cache_key, len(verts), result_tuples)
    return [list(g) for g in result_tuples]


def _store_batch_cache(key, vert_count: int, value):
    global _batch_cached_verts
    if vert_count > _BATCH_CACHE_VERTS_MAX:
        return
    while (_batch_cached_verts + vert_count > _BATCH_CACHE_VERTS_MAX or len(_batch_cache) >= _BATCH_CACHE_MAX) and _batch_cache:
        _, (evicted_verts, _) = _batch_cache.popitem(last=False)
        _batch_cached_verts -= evicted_verts
    _batch_cache[key] = (vert_count, value)
    _batch_cached_verts += vert_count


def disc(cx, cy, r, segments=16):
    """A filled circle."""
    return _scalar_call(("disc", cx, cy, r, segments))


def segment(x0, y0, x1, y1, width):
    """A straight stroke `width` thick, as one quad (two triangles)."""
    return _scalar_call(("segment", x0, y0, x1, y1, width))


def polyline(points, width, closed=False):
    """A stroked polyline with round joints (a disc at every vertex)."""
    pts_list = []
    for p in points:
        if len(pts_list) >= MAX_POINTS:
            raise ValueError("glyph point count exceeds native bound")
        pts_list.append((float(p[0]), float(p[1])))
    return _scalar_call(("polyline", tuple(pts_list), float(width), bool(closed)))


def arc(cx, cy, r, a0, a1, width, segments=12):
    """A stroked circular arc from angle `a0` to `a1` (radians, counter-clockwise)."""
    return _scalar_call(("arc", cx, cy, r, a0, a1, width, segments))


def rect(x0, y0, x1, y1):
    return _scalar_call(("rect", x0, y0, x1, y1))


def eye(cx, cy, size, open_=True, width=None):
    """An eye `size` wide: an almond outline and a pupil. Closed = the outline struck
    through, so ON and OFF differ in shape, not only in colour."""
    return _scalar_call(("eye", cx, cy, size, open_, width))


def lock(cx, cy, size, locked=True, width=None):
    """A padlock `size` tall: a solid body and a shackle -- closed when locked, swung
    open (one leg free) when not."""
    return _scalar_call(("lock", cx, cy, size, locked, width))


def plus(cx, cy, size, width=None):
    return _scalar_call(("plus", cx, cy, size, width))


def ellipsis(cx, cy, size):
    """Three dots across `size` -- the "more" button."""
    return _scalar_call(("ellipsis", cx, cy, size))


def tick(cx, cy, size, width=None):
    return _scalar_call(("tick", cx, cy, size, width))


def magnifier(cx, cy, size, width=None):
    """A search magnifier: a ring and a handle to the lower right."""
    return _scalar_call(("magnifier", cx, cy, size, width))


def bounds(tris):
    """``(x0, y0, x1, y1)`` of a triangle list, or None when empty."""
    _, bounds_fn = _bind()
    items = []
    for item in tris:
        if len(items) >= MAX_VERTICES:
            raise OverflowError("glyph bounds input exceeds native bound")
        items.append((float(item[0]), float(item[1])))
    n = len(items)
    if n == 0:
        out = (C.c_double * 4)()
        nonempty = C.c_uint32()
        rc = bounds_fn(None, 0, out, 4, C.byref(nonempty))
        if rc != 0:
            raise RuntimeError(f"native glyph bounds failed ({rc})")
        return None if not nonempty.value else (out[0], out[1], out[2], out[3])
    global _busy
    use_scratch = not _busy
    if use_scratch:
        _busy = True
    try:
        if use_scratch:
            if n > len(_vert_scratch):
                _ensure_scratch(0, 0, n)
            buf = _vert_scratch
        else:
            buf = (_Point * n)()
        for i, (px, py) in enumerate(items):
            p = buf[i]
            p.x, p.y = px, py
        out = (C.c_double * 4)()
        nonempty = C.c_uint32()
        rc = bounds_fn(buf, n, out, 4, C.byref(nonempty))
        if rc != 0:
            raise RuntimeError(f"native glyph bounds failed ({rc})")
        return None if not nonempty.value else (out[0], out[1], out[2], out[3])
    finally:
        if use_scratch:
            _busy = False
