"""Required native SVG and PDF/AI vector import C ABI adapter (`#319`).

PDF and PDF-compatible Illustrator files are parsed by
`native/pure_core/src/pdf_import.rs` (no external converter programs); its
plan reuses the SVG plan wire format below.

Rust (`native/pure_core/src/svg_import.rs`) owns XML parsing, viewBox/unit
scaling, transforms, styles/colours, `<use>` cycle protection, and shape
planning. Missing/stale native library raises `NativeSvgImportError` (no
Python fallback).
"""
from __future__ import annotations

import ctypes as C
import math
import os
from pathlib import Path
import struct
import sys
import threading
from typing import NamedTuple

_MAGIC = b"SVGI\x00\x00\x00\x01"
_MAX_IN = 32 * 1024 * 1024
_MAX_OUT = 64 * 1024 * 1024
_MAX_ITEMS = 500_000
_BASE_NAMES = ("Curve", "Circle", "Ellipse", "Rectangle", "Line", "Polyline")
_U8, _U32, _I32, _U64, _F64, _LINE, _PT2, _PT3, _RGB = (
    struct.Struct(f) for f in ("<B", "<I", "<i", "<Q", "<d", "<4d", "<2d", "<3d", "<3B")
)


class NativeSvgImportError(RuntimeError):
    """Required native SVG import library, ABI, or wire protocol failure."""


class SvgImportFormatError(ValueError):
    """Malformed XML, invalid SVG geometry/attribute, or resource limit error."""


class PdfImportError(ValueError):
    """A PDF/AI file the native importer refuses, named (encrypted, legacy PostScript...)."""


class SvgImportPlan(NamedTuple):
    has_explicit_unit_scale: bool
    user_unit_mm: float
    width_val: float
    width_unit: str
    vb_width: float
    page_size: tuple[float, float] | None
    arcs: int
    skipped: int
    clipped: int
    layers: dict[str, tuple[int, int, int]]
    items: list[tuple[str, object, str, str | None]]


_cache = None
_lock = threading.Lock()


def _reset_for_tests() -> None:
    global _cache
    with _lock:
        _cache = None


def _binding():
    global _cache
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    key = ("env", explicit) if explicit is not None else ("packaged", None)
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    lib_name = (
        "narwhal_pure_core.dll" if sys.platform == "win32" else
        "libnarwhal_pure_core.so"
    )
    path = (Path(explicit).expanduser() if explicit is not None
            else Path(__file__).resolve().parent / "native" / lib_name)
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            for sym in ("narwhal_pure_core_abi_version", "narwhal_pure_core_svg_import_abi_version",
                        "narwhal_pure_core_pdf_import_abi_version"):
                fn_v = getattr(lib, sym)
                fn_v.argtypes, fn_v.restype = [], C.c_uint32
                if fn_v() != 1:
                    raise NativeSvgImportError(f"SVG import ABI version mismatch ({sym})")
            fn = lib.narwhal_pure_core_svg_import_plan_v1
            fn.argtypes = [C.c_void_p, C.c_size_t, C.c_double, C.c_double, C.c_double,
                           C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t)]
            fn.restype = C.c_int32
            pdf = lib.narwhal_pure_core_pdf_import_plan_v1
            pdf.argtypes, pdf.restype = fn.argtypes, C.c_int32
        except (OSError, AttributeError, C.ArgumentError) as exc:
            raise NativeSvgImportError(f"SVG import native library unavailable ({path}): {exc}") from exc
        _cache = (key, (lib, fn, pdf))
        return _cache[1]


def _unpack_plan(payload: bytes, start: int = 0) -> SvgImportPlan:
    view = memoryview(payload)
    n = len(view)
    if n < start + 8 or view[start:start + 8] != _MAGIC:
        raise NativeSvgImportError("SVG import plan invalid magic/version")
    off = start + 8

    def take(codec):
        nonlocal off
        if off + codec.size > n:
            raise NativeSvgImportError("SVG import plan truncated")
        val = codec.unpack_from(view, off)
        off += codec.size
        return val

    def take_str() -> str:
        nonlocal off
        (slen,) = take(_U32)
        if slen > n - off:
            raise NativeSvgImportError("SVG import plan string out of bounds")
        try:
            s = bytes(view[off:off + slen]).decode("utf-8")
        except UnicodeDecodeError as exc:
            raise NativeSvgImportError("SVG import plan invalid UTF-8") from exc
        off += slen
        return s

    (has_scale,) = take(_U8)
    (user_unit_mm,) = take(_F64)
    (width_val,) = take(_F64)
    (vb_width,) = take(_F64)
    width_unit = take_str()
    (has_page,) = take(_U8)
    (pw,), (ph,) = take(_F64), take(_F64)
    (arcs,), (skipped,), (clipped,) = take(_U64), take(_U64), take(_U64)

    (layer_count,) = take(_U32)
    if layer_count > _MAX_ITEMS:
        raise NativeSvgImportError("SVG import plan excessive layer count")
    layer_names: list[str] = []
    layers: dict[str, tuple[int, int, int]] = {}
    for _ in range(layer_count):
        name = take_str()
        rgb = take(_RGB)
        layer_names.append(name)
        layers[name] = rgb

    (item_count,) = take(_U32)
    if item_count > _MAX_ITEMS:
        raise NativeSvgImportError("SVG import plan excessive item count")
    items: list[tuple[str, object, str, str | None]] = []
    for _ in range(item_count):
        (kind,), (base_id,), (layer_idx,) = take(_U8), take(_U8), take(_I32)
        if base_id >= len(_BASE_NAMES):
            raise NativeSvgImportError(f"SVG import plan invalid base_name {base_id}")
        if layer_idx == -1:
            layer_name = None
        elif 0 <= layer_idx < len(layer_names):
            layer_name = layer_names[layer_idx]
        else:
            raise NativeSvgImportError(f"SVG import plan invalid layer {layer_idx}")
        base = _BASE_NAMES[base_id]
        if kind == 1:
            x0, y0, x1, y1 = take(_LINE)
            items.append(("line", ((x0, y0), (x1, y1)), base, layer_name))
        elif kind == 2:
            (cnt,) = take(_U32)
            if cnt > (n - off) // _PT2.size:
                raise NativeSvgImportError("SVG import plan polyline truncated")
            items.append(("polyline", [take(_PT2) for _ in range(cnt)], base, layer_name))
        elif kind == 3:
            (closed_u8,), (cnt,) = take(_U8), take(_U32)
            if cnt > (n - off) // _PT2.size:
                raise NativeSvgImportError("SVG import plan cubic truncated")
            items.append(("cubic", (bool(closed_u8), [take(_PT2) for _ in range(cnt)]), base, layer_name))
        elif kind == 4:
            items.append(("conic", tuple(take(_PT3) for _ in range(9)), base, layer_name))
        else:
            raise NativeSvgImportError(f"SVG import plan unknown kind {kind}")
    if off != n:
        raise NativeSvgImportError("SVG import plan trailing bytes")
    return SvgImportPlan(bool(has_scale), user_unit_mm, width_val, width_unit, vb_width,
                         (pw, ph) if has_page else None, arcs, skipped, clipped, layers, items)


def _raise_status(rc: int) -> None:
    msgs = {
        -2: "SVG input invalid UTF-8, oversized, or invalid scale",
        -3: "Malformed SVG XML document",
        -4: "Malformed SVG numeric attribute or path data",
        -5: "SVG document exceeds import resource limits",
    }
    if rc in msgs:
        raise SvgImportFormatError(msgs[rc])
    raise NativeSvgImportError(f"SVG import native call failed ({rc})")


def plan_svg_bytes(
    xml_bytes: bytes | bytearray,
    model_unit_mm: float,
    offset: tuple[float, float] = (0.0, 0.0),
) -> SvgImportPlan:
    if not isinstance(xml_bytes, (bytes, bytearray)):
        raise TypeError("SVG input must be bytes or bytearray")
    if len(xml_bytes) > _MAX_IN:
        raise SvgImportFormatError("SVG input exceeds 32 MiB size limit")
    if not (math.isfinite(model_unit_mm) and model_unit_mm > 0.0
            and math.isfinite(offset[0]) and math.isfinite(offset[1])):
        raise SvgImportFormatError("SVG model unit scale and offset must be finite")
    return _unpack_plan(_call(_binding()[1], xml_bytes, model_unit_mm, offset, _raise_status))


def _call(fn, raw, model_unit_mm, offset, raise_status) -> bytes:
    """Two-pass size query, then the plan bytes."""
    owned = bytearray(raw)
    in_len = len(owned)
    in_buf = (C.c_ubyte * in_len).from_buffer(owned) if in_len else None
    in_ptr = C.cast(in_buf, C.c_void_p) if in_buf is not None else None
    args = (in_ptr, in_len, float(model_unit_mm), float(offset[0]), float(offset[1]))
    req = C.c_size_t(0)
    rc = fn(*args, None, 0, C.byref(req))
    if rc not in (0, 1):
        raise_status(rc)
    out_len = int(req.value)
    if out_len <= 0 or out_len > _MAX_OUT:
        raise NativeSvgImportError(f"import output size out of bounds ({out_len})")
    out_buf = (C.c_ubyte * out_len)()
    written = C.c_size_t(0)
    rc2 = fn(*args, C.cast(out_buf, C.c_void_p), out_len, C.byref(written))
    if rc2 != 0:
        raise_status(rc2)
    if int(written.value) != out_len:
        raise NativeSvgImportError("import output length mismatch")
    return bytes(out_buf)


_PDF_MAGIC = b"PDFI\x00\x00\x00\x01"
_PDF_REFUSALS = {
    -2: "invalid model unit scale or offset",
    -3: "the file does not contain a PDF document",
    -4: "encrypted PDF files are not supported",
    -5: "the PDF file structure is damaged and could not be read",
    -6: "the PDF exceeds the import resource limits",
    -7: "the PDF has no readable pages",
    -8: "the PDF uses a stream encoding that is not supported yet",
    -9: "legacy PostScript Illustrator files are not supported yet",
}


def _raise_pdf(rc: int) -> None:
    if rc in _PDF_REFUSALS:
        raise PdfImportError(_PDF_REFUSALS[rc])
    raise NativeSvgImportError(f"PDF import native call failed ({rc})")


def plan_pdf_bytes(raw: bytes, model_unit_mm: float,
                   offset: tuple[float, float] = (0.0, 0.0)):
    """Return ``(page_count, text_objects, images, plan)`` for PDF / PDF-compatible AI bytes.

    Every page is planned, placed bottom-to-top; ``plan.page_size`` is page 1's.
    """
    payload = _call(_binding()[2], raw, model_unit_mm, offset, _raise_pdf)
    if len(payload) < 36 or payload[:8] != _PDF_MAGIC:
        raise NativeSvgImportError("PDF import plan invalid magic/version")
    (pages,) = _U32.unpack_from(payload, 8)
    text, images, _shadings = (_U64.unpack_from(payload, 12 + 8 * i)[0] for i in range(3))
    return pages, text, images, _unpack_plan(payload, 36)
