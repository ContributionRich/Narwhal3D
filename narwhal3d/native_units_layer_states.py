"""Required Rust-backed adapters for custom unit scale validation/conversion and
``LayerStateManager`` `.3dm` import collision/merge planning.

Python owns only host `File3dm` I/O, JSON serialization, and ctypes marshalling
to ``narwhal_pure_core``. No Python validation or collision-policy fallback exists.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import struct
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_LAYER_STATES = 65_536
_MAX_STATE_NAME_BYTES = 16 * 1024
_MAX_STATE_BLOB_BYTES = 16 * 1024 * 1024

_RC_OK = 0
_RC_SHORT = 1
_RC_REJECTED = 2
_RC_EMPTY_INCOMING = 2
_RC_INVALID_INCOMING = 3
_RC_INVALID_EXISTING = 4
_RC_OUT_OF_RANGE = 5
_RC_AMBIGUOUS_TARGET = 6
_RC_AMBIGUOUS_SOURCE = 7

DECISION_ADD = 0
DECISION_SKIP_COLLISION = 1
LAYER_UNMAPPED = 0xFFFF_FFFF

MIN_CUSTOM_UNIT_SCALE_M = 1e-9
MAX_CUSTOM_UNIT_SCALE_M = 1e9
MIN_CUSTOM_UNITS_PER_METER = 1e-9
MAX_CUSTOM_UNITS_PER_METER = 1e9
MAX_CUSTOM_UNIT_NAME_BYTES = 256

_SENTINEL_U8 = 0xA5
_SENTINEL_U32 = 0xCAFE_BABE
_SENTINEL_LEN = 0xDEAD_BEEF
_SENTINEL_F64_BITS = 0x7FF8_0000_0000_0029

_U8P = ctypes.POINTER(ctypes.c_uint8)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_F64P = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeUnitsLayerStatesError(RuntimeError):
    """Required native custom-units / layer-state export is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeUnitsLayerStatesError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeUnitsLayerStatesError(
                    f"pure_core native ABI mismatch: {path}"
                )
            validate_scale = lib.narwhal_pure_core_validate_custom_unit_scale_v1
            validate_scale.argtypes = [ctypes.c_double, _F64P]
            validate_scale.restype = ctypes.c_int32

            validate_upm = lib.narwhal_pure_core_validate_custom_units_per_meter_v1
            validate_upm.argtypes = [ctypes.c_double, _F64P]
            validate_upm.restype = ctypes.c_int32

            validate_name = lib.narwhal_pure_core_validate_custom_unit_name_v1
            validate_name.argtypes = [
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            validate_name.restype = ctypes.c_int32

            conversion_factor = lib.narwhal_pure_core_custom_unit_conversion_factor_v1
            conversion_factor.argtypes = [ctypes.c_double, ctypes.c_double, _F64P]
            conversion_factor.restype = ctypes.c_int32

            plan_import = lib.narwhal_pure_core_plan_layer_state_import_v1
            plan_import.argtypes = [
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            plan_import.restype = ctypes.c_int32

            remap_targets = lib.narwhal_pure_core_remap_layer_state_targets_v1
            remap_targets.argtypes = [
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U32P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            remap_targets.restype = ctypes.c_int32

            remap_hierarchy = lib.narwhal_pure_core_remap_layer_state_hierarchy_v1
            remap_hierarchy.argtypes = [
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U8P,
                ctypes.c_size_t,
                _U32P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            remap_hierarchy.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeUnitsLayerStatesError(
                f"required pure_core units/layer-states native library missing or stale: {path}: {exc}"
            ) from exc
        exports = (
            validate_scale,
            conversion_factor,
            plan_import,
            remap_targets,
            remap_hierarchy,
            validate_upm,
            validate_name,
        )
        _cache = (signature, exports, lib)
        return exports


def _sentinel_f64():
    return ctypes.c_double.from_buffer_copy(
        _SENTINEL_F64_BITS.to_bytes(8, sys.byteorder)
    )


def _untouched_f64(box):
    return ctypes.c_uint64.from_buffer_copy(box).value == _SENTINEL_F64_BITS


def _coerce_float(value, label):
    if isinstance(value, bool):
        raise ValueError(f"{label} must be a positive finite number (got {value!r})")
    try:
        num = float(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"{label} must be a positive finite number (got {value!r})") from exc
    return num


def custom_unit_scale_mm(meters_per_custom):
    """Validate `meters_per_custom` in Rust and return its millimetre scale."""
    global _native_calls
    value = _coerce_float(meters_per_custom, "custom unit scale")
    validate_scale = _binding()[0]
    out_mm = _sentinel_f64()
    _native_calls += 1
    try:
        rc = validate_scale(value, ctypes.byref(out_mm))
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(f"native custom-unit validation failed: {exc}") from exc
    if rc == _RC_REJECTED:
        if not _untouched_f64(out_mm):
            raise NativeUnitsLayerStatesError("native validation wrote output on refusal")
        raise ValueError(
            f"custom unit scale must be positive and finite (got {meters_per_custom!r})"
        )
    if rc == _RC_OUT_OF_RANGE:
        if not _untouched_f64(out_mm):
            raise NativeUnitsLayerStatesError("native validation wrote output on range refusal")
        raise ValueError(
            f"custom unit scale out of supported range [{MIN_CUSTOM_UNIT_SCALE_M:g}, "
            f"{MAX_CUSTOM_UNIT_SCALE_M:g}] meters/unit (got {meters_per_custom!r})"
        )
    if rc != _RC_OK:
        if not _untouched_f64(out_mm):
            raise NativeUnitsLayerStatesError("native validation wrote output on ABI error")
        raise NativeUnitsLayerStatesError(f"native custom-unit validation error status {rc}")
    scale_mm = out_mm.value
    if not math.isfinite(scale_mm) or scale_mm <= 0.0:
        raise NativeUnitsLayerStatesError("native validation returned non-positive/non-finite mm scale")
    return scale_mm


def validate_custom_unit_scale(meters_per_custom):
    """Validate `meters_per_custom` via Rust and return `(float_scale, scale_mm)`."""
    scale_mm = custom_unit_scale_mm(meters_per_custom)
    return float(meters_per_custom), scale_mm


def custom_units_per_meter_mm(units_per_meter):
    """Validate `units_per_meter` in Rust and return its millimetre scale (`1000 / units_per_meter`)."""
    global _native_calls
    value = _coerce_float(units_per_meter, "custom units per meter")
    validate_upm = _binding()[5]
    out_mm = _sentinel_f64()
    _native_calls += 1
    try:
        rc = validate_upm(value, ctypes.byref(out_mm))
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(
            f"native custom units-per-meter validation failed: {exc}"
        ) from exc
    if rc == _RC_REJECTED:
        if not _untouched_f64(out_mm):
            raise NativeUnitsLayerStatesError("native validation wrote output on refusal")
        raise ValueError(
            f"custom units per meter must be positive and finite (got {units_per_meter!r})"
        )
    if rc == _RC_OUT_OF_RANGE:
        if not _untouched_f64(out_mm):
            raise NativeUnitsLayerStatesError("native validation wrote output on range refusal")
        raise ValueError(
            f"custom units per meter out of supported range [{MIN_CUSTOM_UNITS_PER_METER:g}, "
            f"{MAX_CUSTOM_UNITS_PER_METER:g}] units/meter (got {units_per_meter!r})"
        )
    if rc != _RC_OK:
        if not _untouched_f64(out_mm):
            raise NativeUnitsLayerStatesError("native validation wrote output on ABI error")
        raise NativeUnitsLayerStatesError(
            f"native custom units-per-meter validation error status {rc}"
        )
    scale_mm = out_mm.value
    if not math.isfinite(scale_mm) or scale_mm <= 0.0:
        raise NativeUnitsLayerStatesError(
            "native validation returned non-positive/non-finite mm scale"
        )
    return scale_mm


def validate_custom_units_per_meter(units_per_meter):
    """Validate `units_per_meter` via Rust and return `(float_scale, scale_mm)`."""
    scale_mm = custom_units_per_meter_mm(units_per_meter)
    return float(units_per_meter), scale_mm


def validate_custom_unit_name(name):
    """Validate and normalize a custom unit display name in Rust."""
    global _native_calls
    if not isinstance(name, str):
        raise ValueError(f"custom unit name must be a non-empty string (got {name!r})")
    try:
        raw = name.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise ValueError(f"custom unit name must be valid UTF-8: {exc}") from exc
    if len(raw) > _MAX_STATE_NAME_BYTES:
        raise ValueError(
            f"custom unit name exceeds maximum length of {MAX_CUSTOM_UNIT_NAME_BYTES} bytes"
        )
    validate_name = _binding()[6]
    raw_buf = (ctypes.c_uint8 * len(raw)).from_buffer_copy(raw) if raw else None
    raw_ptr = ctypes.cast(raw_buf, _U8P) if raw_buf is not None else ctypes.cast(0, _U8P)
    out_len = ctypes.c_size_t(_SENTINEL_LEN)
    _native_calls += 1
    try:
        rc = validate_name(raw_ptr, len(raw), ctypes.cast(0, _U8P), 0, ctypes.byref(out_len))
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(
            f"native custom unit name validation failed: {exc}"
        ) from exc
    if rc == _RC_REJECTED:
        if out_len.value != _SENTINEL_LEN:
            raise NativeUnitsLayerStatesError("native name validation wrote output on refusal")
        raise ValueError("custom unit name must not be empty")
    if rc == _RC_INVALID_INCOMING:
        if out_len.value != _SENTINEL_LEN:
            raise NativeUnitsLayerStatesError("native name validation wrote output on refusal")
        raise ValueError(f"custom unit name must not contain control characters (got {name!r})")
    if rc == _RC_OUT_OF_RANGE:
        if out_len.value != _SENTINEL_LEN:
            raise NativeUnitsLayerStatesError("native name validation wrote output on refusal")
        raise ValueError(
            f"custom unit name exceeds maximum length of {MAX_CUSTOM_UNIT_NAME_BYTES} bytes"
        )
    if rc != _RC_SHORT:
        if out_len.value != _SENTINEL_LEN:
            raise NativeUnitsLayerStatesError("native name validation wrote output on ABI error")
        raise NativeUnitsLayerStatesError(
            f"native custom unit name validation error status {rc}"
        )
    needed = int(out_len.value)
    if needed <= 0 or needed > MAX_CUSTOM_UNIT_NAME_BYTES:
        raise NativeUnitsLayerStatesError(
            f"native custom unit name returned out-of-range length {needed}"
        )
    out_buf = (ctypes.c_uint8 * needed)(*([_SENTINEL_U8] * needed))
    out_len2 = ctypes.c_size_t(_SENTINEL_LEN)
    _native_calls += 1
    try:
        rc2 = validate_name(
            raw_ptr, len(raw), ctypes.cast(out_buf, _U8P), needed, ctypes.byref(out_len2)
        )
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(
            f"native custom unit name validation failed: {exc}"
        ) from exc
    if rc2 != _RC_OK or int(out_len2.value) != needed:
        raise NativeUnitsLayerStatesError(
            f"native custom unit name write pass failed (rc={rc2}, len={out_len2.value})"
        )
    return bytes(out_buf).decode("utf-8")


def custom_unit_conversion_factor(from_mm, to_mm):
    """Compute validated `from_mm / to_mm` conversion factor in Rust."""
    global _native_calls
    sf = _coerce_float(from_mm, "source unit scale")
    st = _coerce_float(to_mm, "target unit scale")
    conversion_factor = _binding()[1]
    out_factor = _sentinel_f64()
    _native_calls += 1
    try:
        rc = conversion_factor(sf, st, ctypes.byref(out_factor))
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(f"native conversion factor call failed: {exc}") from exc
    if rc == _RC_REJECTED:
        if not _untouched_f64(out_factor):
            raise NativeUnitsLayerStatesError("native conversion wrote output on refusal")
        raise ValueError("unit conversion scales and factor must be positive and finite")
    if rc != _RC_OK:
        if not _untouched_f64(out_factor):
            raise NativeUnitsLayerStatesError("native conversion wrote output on ABI error")
        raise NativeUnitsLayerStatesError(f"native conversion factor error status {rc}")
    factor = out_factor.value
    if not math.isfinite(factor) or factor <= 0.0:
        raise NativeUnitsLayerStatesError("native conversion returned non-positive/non-finite factor")
    return factor


def _pack_names(names, label):
    if not isinstance(names, (list, tuple)):
        names = list(names)
    if len(names) > _MAX_LAYER_STATES:
        raise ValueError(f"{label} layer state count exceeds {_MAX_LAYER_STATES}")
    parts = [struct.pack("<I", len(names))]
    total = 4
    for name in names:
        if not isinstance(name, str):
            raise ValueError(f"{label} layer state name must be a string (got {name!r})")
        try:
            encoded = name.encode("utf-8")
        except UnicodeEncodeError as exc:
            raise ValueError(f"{label} layer state name is not valid UTF-8: {name!r}") from exc
        if len(encoded) > _MAX_STATE_NAME_BYTES:
            raise ValueError(f"{label} layer state name exceeds {_MAX_STATE_NAME_BYTES} bytes")
        total += 4 + len(encoded)
        if total > _MAX_STATE_BLOB_BYTES:
            raise ValueError(f"{label} layer state payload exceeds {_MAX_STATE_BLOB_BYTES} bytes")
        parts.append(struct.pack("<I", len(encoded)))
        parts.append(encoded)
    blob = b"".join(parts)
    buf = (ctypes.c_uint8 * len(blob)).from_buffer_copy(blob)
    return buf, len(blob)


def plan_layer_state_import(existing_names, incoming_names):
    """Plan layer-state `.3dm` import in Rust.

    Returns ``(decisions, added_names, skipped_collisions)`` where ``decisions``
    is a tuple of ``DECISION_ADD`` / ``DECISION_SKIP_COLLISION`` matching
    ``incoming_names`` order.
    """
    global _native_calls
    existing_list = list(existing_names)
    incoming_list = list(incoming_names)
    existing_buf, existing_len = _pack_names(existing_list, "existing")
    incoming_buf, incoming_len = _pack_names(incoming_list, "incoming")

    plan_import = _binding()[2]
    cap = len(incoming_list)
    out_buf = (ctypes.c_uint8 * cap)(*([_SENTINEL_U8] * cap)) if cap > 0 else None
    out_len = ctypes.c_size_t(_SENTINEL_LEN)

    _native_calls += 1
    try:
        rc = plan_import(
            existing_buf,
            existing_len,
            incoming_buf,
            incoming_len,
            out_buf,
            cap,
            ctypes.byref(out_len),
        )
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(f"native layer-state import call failed: {exc}") from exc

    if rc == _RC_EMPTY_INCOMING:
        if out_len.value != _SENTINEL_LEN or (out_buf is not None and any(b != _SENTINEL_U8 for b in out_buf)):
            raise NativeUnitsLayerStatesError("native import planner wrote output on empty incoming")
        raise ValueError("no saved layer states found")
    if rc == _RC_INVALID_INCOMING:
        if out_len.value != _SENTINEL_LEN or (out_buf is not None and any(b != _SENTINEL_U8 for b in out_buf)):
            raise NativeUnitsLayerStatesError("native import planner wrote output on invalid incoming")
        raise ValueError("incoming layer states contain blank or duplicate names")
    if rc == _RC_INVALID_EXISTING:
        if out_len.value != _SENTINEL_LEN or (out_buf is not None and any(b != _SENTINEL_U8 for b in out_buf)):
            raise NativeUnitsLayerStatesError("native import planner wrote output on invalid existing")
        raise ValueError("existing layer states contain blank or duplicate names")
    if rc != _RC_OK:
        if out_len.value != _SENTINEL_LEN or (out_buf is not None and any(b != _SENTINEL_U8 for b in out_buf)):
            raise NativeUnitsLayerStatesError("native import planner wrote output on ABI error")
        raise NativeUnitsLayerStatesError(f"native layer-state import planner error status {rc}")

    if out_len.value != cap:
        raise NativeUnitsLayerStatesError(
            f"native import planner returned out-of-range length {out_len.value} (expected {cap})"
        )
    decisions = tuple(int(out_buf[i]) for i in range(cap)) if cap > 0 else ()
    added = []
    skipped = []
    for name, decision in zip(incoming_list, decisions):
        if decision == DECISION_ADD:
            added.append(name)
        elif decision == DECISION_SKIP_COLLISION:
            skipped.append(name)
        else:
            raise NativeUnitsLayerStatesError(f"native import planner returned invalid decision {decision!r}")
    return decisions, tuple(added), tuple(skipped)


def remap_layer_state_targets(
    target_paths,
    target_names,
    source_paths,
    source_names,
    *,
    state_name=None,
):
    """Map imported layer-state entries to target document layer indices in Rust.

    Returns a tuple of ``int | None`` (one per source entry) where ``None`` means
    the source layer has no matching layer in the target document. Raises
    ``ValueError`` naming the offending layer on ambiguous target or source matches.
    """
    global _native_calls
    tp_list = list(target_paths)
    tn_list = list(target_names)
    sp_list = list(source_paths)
    sn_list = list(source_names)
    if len(tp_list) != len(tn_list):
        raise ValueError("target layer paths and names must have the same length")
    if len(sp_list) != len(sn_list):
        raise ValueError("source layer paths and names must have the same length")

    tp_buf, tp_len = _pack_names(tp_list, "target_paths")
    tn_buf, tn_len = _pack_names(tn_list, "target_names")
    sp_buf, sp_len = _pack_names(sp_list, "source_paths")
    sn_buf, sn_len = _pack_names(sn_list, "source_names")

    remap_targets = _binding()[3]
    cap = len(sp_list)
    out_buf = (ctypes.c_uint32 * cap)(*([_SENTINEL_U32] * cap)) if cap > 0 else None
    out_len = ctypes.c_size_t(_SENTINEL_LEN)

    _native_calls += 1
    try:
        rc = remap_targets(
            tp_buf,
            tp_len,
            tn_buf,
            tn_len,
            sp_buf,
            sp_len,
            sn_buf,
            sn_len,
            out_buf,
            cap,
            ctypes.byref(out_len),
        )
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(f"native layer-state remap call failed: {exc}") from exc

    prefix = f"layer state {state_name!r}: " if state_name is not None else ""
    if rc == _RC_AMBIGUOUS_TARGET:
        if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
            raise NativeUnitsLayerStatesError("native layer remap wrote output on ambiguity refusal")
        idx = out_len.value
        if idx >= cap:
            raise NativeUnitsLayerStatesError(
                f"native layer remap returned out-of-range ambiguity index {idx}"
            )
        label = sp_list[idx] or sn_list[idx]
        raise ValueError(
            f"{prefix}ambiguous layer match for {label!r}: multiple target layers match "
            f"without a unique full path"
        )
    if rc == _RC_AMBIGUOUS_SOURCE:
        if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
            raise NativeUnitsLayerStatesError("native layer remap wrote output on source-collision refusal")
        idx = out_len.value
        if idx >= cap:
            raise NativeUnitsLayerStatesError(
                f"native layer remap returned out-of-range collision index {idx}"
            )
        label = sp_list[idx] or sn_list[idx]
        raise ValueError(
            f"{prefix}ambiguous layer mapping: multiple source layers (including {label!r}) "
            f"map to the same target layer"
        )
    if rc != _RC_OK:
        if out_len.value != _SENTINEL_LEN or (out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf)):
            raise NativeUnitsLayerStatesError("native layer remap wrote output on ABI error")
        raise NativeUnitsLayerStatesError(f"native layer-state remap error status {rc}")

    if out_len.value != cap:
        raise NativeUnitsLayerStatesError(
            f"native layer remap returned out-of-range length {out_len.value} (expected {cap})"
        )
    out = []
    for i in range(cap):
        val = int(out_buf[i])
        if val == LAYER_UNMAPPED:
            out.append(None)
        elif val < len(tp_list):
            out.append(val)
        else:
            raise NativeUnitsLayerStatesError(
                f"native layer remap returned out-of-range target index {val}"
            )
    return tuple(out)


def _pack_hierarchy(entries, label):
    if not isinstance(entries, (list, tuple)):
        entries = list(entries)
    if len(entries) > _MAX_LAYER_STATES:
        raise ValueError(f"{label} layer count exceeds {_MAX_LAYER_STATES}")
    parts = [struct.pack("<I", len(entries))]
    total = 4
    for entry in entries:
        if len(entry) != 3:
            raise ValueError(f"{label} layer entry must be (id, parent_id, name)")
        for field in entry:
            if not isinstance(field, str):
                raise ValueError(f"{label} layer field must be a string (got {field!r})")
            try:
                encoded = field.encode("utf-8")
            except UnicodeEncodeError as exc:
                raise ValueError(f"{label} layer field is not valid UTF-8: {field!r}") from exc
            if len(encoded) > _MAX_STATE_NAME_BYTES:
                raise ValueError(f"{label} layer field exceeds {_MAX_STATE_NAME_BYTES} bytes")
            total += 4 + len(encoded)
            if total > _MAX_STATE_BLOB_BYTES:
                raise ValueError(f"{label} layer payload exceeds {_MAX_STATE_BLOB_BYTES} bytes")
            parts.append(struct.pack("<I", len(encoded)))
            parts.append(encoded)
    blob = b"".join(parts)
    buf = (ctypes.c_uint8 * len(blob)).from_buffer_copy(blob)
    return buf, len(blob)


def remap_layer_state_hierarchy(
    target_layers,
    source_layers,
    record_ids,
    record_names,
    *,
    state_name=None,
):
    """Derive full layer paths and remap saved layer-state records in Rust.

    ``target_layers`` and ``source_layers`` are sequences of
    ``(id, parent_id, name)`` string triples. Returns a tuple of ``int | None``
    matching ``record_ids`` order, refusing ambiguous matches by name.
    """
    global _native_calls
    tl_list = list(target_layers)
    sl_list = list(source_layers) if source_layers is not None else []
    ri_list = list(record_ids)
    rn_list = list(record_names)
    if len(ri_list) != len(rn_list):
        raise ValueError("record ids and names must have the same length")

    tl_buf, tl_len = _pack_hierarchy(tl_list, "target_layers")
    sl_buf, sl_len = _pack_hierarchy(sl_list, "source_layers")
    ri_buf, ri_len = _pack_names(ri_list, "record_ids")
    rn_buf, rn_len = _pack_names(rn_list, "record_names")

    remap_hierarchy = _binding()[4]
    cap = len(ri_list)
    out_buf = (ctypes.c_uint32 * cap)(*([_SENTINEL_U32] * cap)) if cap > 0 else None
    out_len = ctypes.c_size_t(_SENTINEL_LEN)

    _native_calls += 1
    try:
        rc = remap_hierarchy(
            tl_buf,
            tl_len,
            sl_buf,
            sl_len,
            ri_buf,
            ri_len,
            rn_buf,
            rn_len,
            out_buf,
            cap,
            ctypes.byref(out_len),
        )
    except (OSError, ctypes.ArgumentError) as exc:
        raise NativeUnitsLayerStatesError(f"native layer-state hierarchy remap call failed: {exc}") from exc

    prefix = f"layer state {state_name!r}: " if state_name is not None else ""
    if rc == _RC_AMBIGUOUS_TARGET:
        if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
            raise NativeUnitsLayerStatesError("native layer remap wrote output on ambiguity refusal")
        idx = out_len.value
        if idx >= cap:
            raise NativeUnitsLayerStatesError(
                f"native layer remap returned out-of-range ambiguity index {idx}"
            )
        label = rn_list[idx] or ri_list[idx]
        raise ValueError(
            f"{prefix}ambiguous layer match for {label!r}: multiple target layers match "
            f"without a unique full path"
        )
    if rc == _RC_AMBIGUOUS_SOURCE:
        if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
            raise NativeUnitsLayerStatesError("native layer remap wrote output on source-collision refusal")
        idx = out_len.value
        if idx >= cap:
            raise NativeUnitsLayerStatesError(
                f"native layer remap returned out-of-range collision index {idx}"
            )
        label = rn_list[idx] or ri_list[idx]
        raise ValueError(
            f"{prefix}ambiguous layer mapping: multiple source layers (including {label!r}) "
            f"map to the same target layer"
        )
    if rc != _RC_OK:
        if out_len.value != _SENTINEL_LEN or (out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf)):
            raise NativeUnitsLayerStatesError("native layer remap wrote output on ABI error")
        raise NativeUnitsLayerStatesError(f"native layer-state hierarchy remap error status {rc}")

    if out_len.value != cap:
        raise NativeUnitsLayerStatesError(
            f"native layer remap returned out-of-range length {out_len.value} (expected {cap})"
        )
    out = []
    for i in range(cap):
        val = int(out_buf[i])
        if val == LAYER_UNMAPPED:
            out.append(None)
        elif val < len(tl_list):
            out.append(val)
        else:
            raise NativeUnitsLayerStatesError(
                f"native layer remap returned out-of-range target index {val}"
            )
    return tuple(out)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
