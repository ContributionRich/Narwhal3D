"""Required Rust-backed 2-D vector curve conversion and page layout (`narwhal_pure_core`).

No Python fallback exists; a missing or stale library raises `NativePrint2dError`.
"""
from __future__ import annotations

import array
import ctypes as C
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
_MAX_CUBICS = 4_000_000
_COLOR_MODES = {"PrintColor": 0, "DisplayColor": 1, "BlackWhite": 2}
_PAPER_UNITS = {0: "Millimeters", 1: "Centimeters", 2: "Inches"}
_F64P, _U8P, _U32P, _I32P, _SZP = (
    C.POINTER(t) for t in (C.c_double, C.c_uint8, C.c_uint32, C.c_int32, C.c_size_t)
)
_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativePrint2dError(RuntimeError):
    """Required native print2d support is missing, stale, or invalid."""


def _binding():
    global _cache
    explicit = os.environ.get(_ENV)
    if explicit == "":
        raise NativePrint2dError(f"{_ENV} is empty; refusing to fall back to the packaged library")
    sig = ("env", explicit) if explicit is not None else ("packaged", None)
    if _cache is not None and _cache[0] == sig:
        return _cache[1]
    lib_name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
                "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so")
    path = Path(sig[1]).expanduser() if sig[0] == "env" else Path(__file__).resolve().parent / "native" / lib_name
    with _lock:
        if _cache is not None and _cache[0] == sig:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], C.c_uint32
            if ver() != 1:
                raise NativePrint2dError(f"print2d native ABI mismatch: {path}")
            specs = (
                ("narwhal_pure_core_print2d_curve_cubics_v1",
                 [C.c_uint32, _F64P, C.c_size_t, C.c_double, _F64P, C.c_size_t, _SZP]),
                ("narwhal_pure_core_print2d_page_size_v1",
                 [C.c_char_p, C.c_size_t, C.c_uint8, C.c_double, C.c_double, _F64P]),
                ("narwhal_pure_core_print2d_resolve_objects_v1",
                 [C.c_uint32, C.c_double, C.c_size_t, _U8P, _I32P, _F64P, _U8P, _U8P, _F64P, _F64P]),
                ("narwhal_pure_core_print2d_layout_v1", [
                    _F64P, _F64P, _F64P, C.c_double, C.c_double, C.c_uint8,
                    C.c_char_p, C.c_size_t, C.c_uint8, C.c_double, C.c_double, C.c_uint8,
                    C.c_uint8, C.c_double, C.c_double, C.c_char_p, C.c_size_t,
                    C.c_size_t, _U32P, _SZP, _F64P, C.c_size_t,
                    _F64P, _U8P, _SZP, _F64P, C.c_size_t, _SZP,
                ]),
            )
            fns = []
            for name, argtypes in specs:
                fn = getattr(lib, name)
                fn.argtypes, fn.restype = argtypes, C.c_int32
                fns.append(fn)
        except (AttributeError, OSError) as exc:
            raise NativePrint2dError(f"required print2d native library missing or stale: {path}: {exc}") from exc
        bundle = (*fns, lib)
        _cache = (sig, bundle)
        return bundle


def _f64_view(values):
    if not values:
        return None, None
    buf = values if isinstance(values, array.array) and values.typecode == "d" else array.array("d", values)
    return buf, (C.c_double * len(buf)).from_buffer(buf)


def curve_cubics(degree: int, points_xyzw, tol: float):
    """Convert packed 4-D piecewise-Bezier points to 3-D cubic Beziers via Rust."""
    global _native_calls
    fn = _binding()[0]
    in_buf, in_ptr = _f64_view(points_xyzw)
    pt_count = (len(in_buf) // 4) if in_buf is not None else 0
    if pt_count == 0:
        return []
    cap = max(4, pt_count)
    out_len = C.c_size_t(0)
    for _ in range(2):
        out_buf = array.array("d", [0.0]) * (cap * 12)
        rc = fn(int(degree), in_ptr, pt_count, float(tol),
                (C.c_double * (cap * 12)).from_buffer(out_buf), cap, C.byref(out_len))
        if rc != 1:
            break
        cap = int(out_len.value)
        if not 0 <= cap <= _MAX_CUBICS:
            raise NativePrint2dError(f"print2d curve_cubics invalid required size: {cap}")
    if rc != 0:
        raise NativePrint2dError(f"print2d native curve_cubics failed ({rc})")
    n = int(out_len.value)
    _native_calls += 1
    return [tuple((out_buf[12 * i + k], out_buf[12 * i + k + 1], out_buf[12 * i + k + 2])
                  for k in (0, 3, 6, 9)) for i in range(n)]


def page_size(size_name: str, landscape: bool, custom_w_mm: float, custom_h_mm: float):
    """Resolve ``(width_mm, height_mm)`` via Rust."""
    global _native_calls
    fn = _binding()[1]
    nb = str(size_name).encode("utf-8")
    out = (C.c_double * 2)()
    rc = fn(nb, len(nb), 1 if landscape else 0, float(custom_w_mm), float(custom_h_mm), out)
    if rc == 4:
        raise ValueError("a custom paper size needs a positive width and height")
    if rc == 3:
        raise ValueError(f"unknown paper size {size_name!r}")
    if rc != 0:
        raise NativePrint2dError(f"print2d native page_size failed ({rc})")
    _native_calls += 1
    return float(out[0]), float(out[1])


def resolve_objects(color_mode: str, default_width_mm: float, flags, sources, weights, colors_u8):
    """Resolve visibility, print width, and RGB for packed object attributes via Rust."""
    global _native_calls
    fn = _binding()[2]
    n = len(flags) // 2
    if n == 0:
        return [], [], []
    out_p, out_w, out_rgb = (C.c_uint8 * n)(), (C.c_double * n)(), (C.c_double * (3 * n))()
    rc = fn(
        _COLOR_MODES.get(color_mode, 0), float(default_width_mm), n,
        (C.c_uint8 * (2 * n))(*flags), (C.c_int32 * (3 * n))(*sources),
        (C.c_double * (2 * n))(*weights), (C.c_uint8 * (12 * n))(*colors_u8),
        out_p, out_w, out_rgb,
    )
    if rc != 0:
        raise NativePrint2dError(f"print2d native resolve_objects failed ({rc})")
    _native_calls += 1
    return ([bool(out_p[i]) for i in range(n)], [float(out_w[i]) for i in range(n)],
            [(float(out_rgb[3 * i]), float(out_rgb[3 * i + 1]), float(out_rgb[3 * i + 2])) for i in range(n)])


def layout_page(view, setup, unit_name: str, curve_degrees, curve_pt_counts, points_xyzw):
    """Run curve-to-cubic conversion, view projection, and page layout in Rust."""
    global _native_calls
    fn = _binding()[3]
    vx = (C.c_double * 3)(*(float(x) for x in view.xaxis))
    vy = (C.c_double * 3)(*(float(x) for x in view.yaxis))
    vc = (C.c_double * 3)(*(float(x) for x in view.center))
    sb, ub = str(setup.size).encode("utf-8"), str(unit_name).encode("utf-8")
    fit = setup.scale == "Fit"
    nc = len(curve_degrees)
    degs = (C.c_uint32 * nc)(*curve_degrees) if nc else None
    cnts = (C.c_size_t * nc)(*curve_pt_counts) if nc else None
    pt_buf, pt_ptr = _f64_view(points_xyzw)
    total_pts = (len(pt_buf) // 4) if pt_buf is not None else 0
    out_meta, out_unit = (C.c_double * 3)(), C.c_uint8(0)
    out_segs = (C.c_size_t * nc)() if nc else None
    out_total = C.c_size_t(0)
    cap = max(16, nc * 4)
    for _ in range(2):
        out_bez = array.array("d", [0.0]) * (cap * 8)
        rc = fn(
            vx, vy, vc, float(view.width), float(view.height), 1 if view.perspective else 0,
            sb, len(sb), 1 if setup.orientation == "Landscape" else 0,
            float(setup.custom_mm[0]), float(setup.custom_mm[1]), 1 if setup.area == "Extents" else 0,
            1 if fit else 0, 1.0 if fit else float(setup.scale), float(setup.margin_mm),
            ub, len(ub), nc, degs, cnts, pt_ptr, total_pts,
            out_meta, C.byref(out_unit), out_segs,
            (C.c_double * (cap * 8)).from_buffer(out_bez), cap, C.byref(out_total),
        )
        if rc != 1:
            break
        cap = int(out_total.value)
        if not 0 <= cap <= _MAX_CUBICS:
            raise NativePrint2dError(f"print2d layout invalid required size: {cap}")
    if rc == 2:
        raise ValueError("printing a PERSPECTIVE view is not implemented yet -- "
                         "print Top, Front, Right or another parallel view")
    if rc == 3:
        raise ValueError(f"unknown paper size {setup.size!r}")
    if rc == 4:
        raise ValueError("a custom paper size needs a positive width and height")
    if rc != 0:
        raise NativePrint2dError(f"print2d native layout_page failed ({rc})")
    _native_calls += 1
    segs = [int(out_segs[i]) for i in range(nc)] if nc else []
    beziers = [tuple((out_bez[8 * i + k], out_bez[8 * i + k + 1]) for k in (0, 2, 4, 6))
               for i in range(int(out_total.value))]
    return (float(out_meta[0]), float(out_meta[1]), float(out_meta[2]),
            _PAPER_UNITS.get(int(out_unit.value), "Millimeters"), segs, beziers)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
