"""Required Rust ctypes adapter for DXF export layer/unit/diagnostic planning.

Rust (`native/pure_core/src/dxf_export_plan.rs`) owns layer deduplication and
packed colors, display true-color packing, model unit header metadata with unit
coordinate scaling (`coord_scale == 1.0`), exact/approximate/skipped/refused
diagnostics, and summary/error message formatting.

Python here is strictly ctypes FFI marshalling; there is no Python fallback.
"""
from __future__ import annotations

import ctypes
import os
from pathlib import Path
import struct
import sys
import threading

KIND_WRITTEN = 1
KIND_SKIPPED = 2
KIND_REFUSED = 3

DIAG_EXACT = 1
DIAG_APPROXIMATE = 2
DIAG_SKIPPED = 3
DIAG_REFUSED = 4

_ABI_VERSION = 1
_OK = 0
_ABSENT = 1
_BUSY = 2
_INVALID = 3
_LIMIT = 5

_HEADER = struct.Struct("<IIQqqddIIQIIII")
_REC_HEAD = struct.Struct("<IIII")
_LAYER_BODY = struct.Struct("<II")
_ITEM_PLAN_BODY = struct.Struct("<16sIIII")
_DIAG_BODY = struct.Struct("<16sQdII")
_SUMMARY_BODY = struct.Struct("<II")

_cache = None
_lock = threading.Lock()


class NativeDxfExportPlanError(RuntimeError):
    """Required DXF export plan native library missing/stale or protocol error."""


class DxfExportItemV1(ctypes.Structure):
    _fields_ = [
        ("abi_version", ctypes.c_uint32),
        ("record_size", ctypes.c_uint32),
        ("uuid", ctypes.c_uint8 * 16),
        ("kind", ctypes.c_uint32),
        ("exact", ctypes.c_uint32),
        ("entity_count", ctypes.c_uint64),
        ("name", ctypes.c_void_p),
        ("name_len", ctypes.c_uint64),
        ("layer", ctypes.c_void_p),
        ("layer_len", ctypes.c_uint64),
        ("layer_rgb", ctypes.c_uint8 * 4),
        ("reserved", ctypes.c_uint32),
        ("display_rgb", ctypes.c_double * 3),
        ("reason", ctypes.c_void_p),
        ("reason_len", ctypes.c_uint64),
    ]


class DxfExportPlanPrepareV1(ctypes.Structure):
    _fields_ = [
        ("abi_version", ctypes.c_uint32),
        ("record_size", ctypes.c_uint32),
        ("items", ctypes.POINTER(DxfExportItemV1)),
        ("item_count", ctypes.c_uint64),
        ("items_byte_len", ctypes.c_uint64),
        ("unit", ctypes.c_void_p),
        ("unit_len", ctypes.c_uint64),
        ("unit_mode", ctypes.c_uint8),
        ("reserved", ctypes.c_uint8 * 7),
        ("tolerance", ctypes.c_double),
        ("path", ctypes.c_void_p),
        ("path_len", ctypes.c_uint64),
    ]


def _binding():
    global _cache
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    key = explicit or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    filename = ("narwhal_pure_core.dll" if sys.platform == "win32" else
                "libnarwhal_pure_core.so")
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / filename
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            core_abi = lib.narwhal_pure_core_abi_version
            core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
            if core_abi() != 1:
                raise NativeDxfExportPlanError("required DXF export plan ABI version mismatch")
            prepare_fn = lib.narwhal_dxf_export_plan_prepare_v1
            prepare_fn.argtypes = [ctypes.POINTER(DxfExportPlanPrepareV1), ctypes.POINTER(ctypes.c_uint64)]
            prepare_fn.restype = ctypes.c_int32
            read_fn = lib.narwhal_dxf_export_plan_read_v1
            read_fn.argtypes = [ctypes.c_uint64, ctypes.c_void_p, ctypes.c_size_t]
            read_fn.restype = ctypes.c_int64
            release_fn = lib.narwhal_dxf_export_plan_release_v1
            release_fn.argtypes = [ctypes.c_uint64]
            release_fn.restype = ctypes.c_int32
        except (OSError, AttributeError) as exc:
            raise NativeDxfExportPlanError(
                f"required DXF export plan native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = key, (prepare_fn, read_fn, release_fn)
        return _cache[1]


def _bytes_view(text: str, keepalive: list):
    raw = text.encode("utf-8", "surrogatepass")
    if not raw:
        return None, 0
    buf = (ctypes.c_uint8 * len(raw)).from_buffer_copy(raw)
    keepalive.append(buf)
    return ctypes.cast(buf, ctypes.c_void_p), len(raw)


def _unpack_plan(payload: bytes) -> dict:
    view = memoryview(payload)
    if len(view) < _HEADER.size:
        raise NativeDxfExportPlanError("DXF export plan payload truncated")
    (abi, rec_size, _token, insunits, measurement, coord_scale, tolerance,
     exportable, reserved, total_entities, layer_count, item_plan_count,
     diag_count, summary_count) = _HEADER.unpack_from(view, 0)
    if abi != _ABI_VERSION or rec_size != _HEADER.size or reserved != 0 or summary_count != 1:
        raise NativeDxfExportPlanError("DXF export plan header layout invalid")
    pos = _HEADER.size
    layers = {}
    for _ in range(layer_count):
        abi_r, rsize, kind, _flags = _REC_HEAD.unpack_from(view, pos)
        if abi_r != _ABI_VERSION or kind != 1:
            raise NativeDxfExportPlanError("DXF export plan layer record invalid")
        color, name_len = _LAYER_BODY.unpack_from(view, pos + _REC_HEAD.size)
        name_start = pos + _REC_HEAD.size + _LAYER_BODY.size
        layers[bytes(view[name_start:name_start + name_len]).decode("utf-8")] = color
        pos += rsize
    item_plans = []
    for _ in range(item_plan_count):
        abi_r, rsize, kind, flags = _REC_HEAD.unpack_from(view, pos)
        if abi_r != _ABI_VERSION or kind != 2:
            raise NativeDxfExportPlanError("DXF export plan item record invalid")
        uuid_b, _in_idx, _l_idx, true_color, layer_len = _ITEM_PLAN_BODY.unpack_from(
            view, pos + _REC_HEAD.size)
        l_start = pos + _REC_HEAD.size + _ITEM_PLAN_BODY.size
        item_plans.append({
            "uuid": uuid_b,
            "exact": bool(flags & 1),
            "true_color": true_color,
            "layer": bytes(view[l_start:l_start + layer_len]).decode("utf-8"),
        })
        pos += rsize
    diagnostics = []
    for _ in range(diag_count):
        abi_r, rsize, kind, diag_kind = _REC_HEAD.unpack_from(view, pos)
        if abi_r != _ABI_VERSION or kind != 3:
            raise NativeDxfExportPlanError("DXF export plan diagnostic record invalid")
        uuid_b, ent_count, diag_tol, n_len, r_len = _DIAG_BODY.unpack_from(
            view, pos + _REC_HEAD.size)
        d_start = pos + _REC_HEAD.size + _DIAG_BODY.size
        diagnostics.append({
            "kind": diag_kind,
            "uuid": uuid_b,
            "entity_count": ent_count,
            "tolerance": diag_tol,
            "name": bytes(view[d_start:d_start + n_len]).decode("utf-8"),
            "reason": bytes(view[d_start + n_len:d_start + n_len + r_len]).decode("utf-8"),
        })
        pos += rsize
    abi_r, rsize, kind, _exp = _REC_HEAD.unpack_from(view, pos)
    if abi_r != _ABI_VERSION or kind != 4:
        raise NativeDxfExportPlanError("DXF export plan summary record invalid")
    u_len, m_len = _SUMMARY_BODY.unpack_from(view, pos + _REC_HEAD.size)
    s_start = pos + _REC_HEAD.size + _SUMMARY_BODY.size
    unit_lower = bytes(view[s_start:s_start + u_len]).decode("utf-8")
    message = bytes(view[s_start + u_len:s_start + u_len + m_len]).decode("utf-8")
    if pos + rsize != len(view):
        raise NativeDxfExportPlanError("DXF export plan payload trailing bytes")
    return {
        "insunits": insunits,
        "measurement": None if measurement < 0 else measurement,
        "coord_scale": coord_scale,
        "tolerance": tolerance,
        "exportable": bool(exportable),
        "total_entities": total_entities,
        "layers": layers,
        "item_plans": item_plans,
        "diagnostics": diagnostics,
        "unit_lower": unit_lower,
        "message": message,
    }


def plan_export(items, unit: str, tolerance: float, path: str) -> dict:
    """Build and decode a native DXF export plan over classified entity records."""
    prepare_fn, read_fn, release_fn = _binding()
    keepalive = []
    item_count = len(items)
    item_array = (DxfExportItemV1 * item_count)()
    item_size = ctypes.sizeof(DxfExportItemV1)
    for idx, (uuid_bytes, kind, exact, ent_count, name, layer, layer_rgb, disp_rgb, reason) in enumerate(items):
        if len(uuid_bytes) != 16:
            raise ValueError("DXF export plan requires 16-byte object UUIDs")
        row = item_array[idx]
        row.abi_version = _ABI_VERSION
        row.record_size = item_size
        ctypes.memmove(row.uuid, uuid_bytes, 16)
        row.kind = int(kind)
        row.exact = 1 if exact else 0
        row.entity_count = int(ent_count)
        row.name, row.name_len = _bytes_view(str(name), keepalive)
        row.layer, row.layer_len = _bytes_view(str(layer), keepalive)
        row.layer_rgb[0] = int(layer_rgb[0]) & 0xFF
        row.layer_rgb[1] = int(layer_rgb[1]) & 0xFF
        row.layer_rgb[2] = int(layer_rgb[2]) & 0xFF
        row.layer_rgb[3] = 0
        row.display_rgb[0] = float(disp_rgb[0])
        row.display_rgb[1] = float(disp_rgb[1])
        row.display_rgb[2] = float(disp_rgb[2])
        row.reason, row.reason_len = _bytes_view(str(reason), keepalive)

    unit_ptr, unit_len = _bytes_view("" if unit is None else str(unit), keepalive)
    path_ptr, path_len = _bytes_view(str(path), keepalive)
    req = DxfExportPlanPrepareV1()
    req.abi_version = _ABI_VERSION
    req.record_size = ctypes.sizeof(DxfExportPlanPrepareV1)
    req.items = item_array if item_count else ctypes.POINTER(DxfExportItemV1)()
    req.item_count = item_count
    req.items_byte_len = item_count * item_size
    req.unit = unit_ptr
    req.unit_len = unit_len
    req.unit_mode = 0 if unit is None else 1
    req.tolerance = float(tolerance)
    req.path = path_ptr
    req.path_len = path_len

    token = ctypes.c_uint64(0)
    rc = prepare_fn(ctypes.byref(req), ctypes.byref(token))
    if rc == _INVALID:
        raise ValueError("DXF export plan rejected invalid input")
    if rc == _LIMIT:
        raise ValueError("DXF export plan resource limit exceeded")
    if rc != _OK or token.value == 0:
        raise NativeDxfExportPlanError(f"DXF export plan prepare failed ({rc})")

    try:
        need = read_fn(token.value, None, 0)
        if need <= 0:
            raise NativeDxfExportPlanError(f"DXF export plan length query failed ({need})")
        out = (ctypes.c_uint8 * need)()
        got = read_fn(token.value, out, need)
        if got != need:
            raise NativeDxfExportPlanError(f"DXF export plan read failed ({got} != {need})")
        return _unpack_plan(bytes(out))
    finally:
        rel_rc = release_fn(token.value)
        if rel_rc not in (_OK, _ABSENT):
            raise NativeDxfExportPlanError(f"DXF export plan release failed ({rel_rc})")
