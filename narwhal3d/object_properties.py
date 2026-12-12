"""Required ctypes adapter for Rust-owned Object Properties (#524). No Python fallback."""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass, field, fields
from functools import lru_cache
import json
import math
from typing import Any, Mapping

from . import native_textfield as _editor

MIXED = "mixed"
UNAVAILABLE = "unavailable"
_OP_SCHEMA, _OP_VALIDATE, _OP_CAPABILITY, _OP_AGG_VALUES, _OP_AGG, _OP_AGG_CAPS = range(6)
_SCHEMA_EXPORTS = {
    "DISPLAY_COLOR_SOURCES": "display_color_sources",
    "PRINT_COLOR_SOURCES": "print_color_sources",
    "PRINT_WIDTH_SOURCES": "print_width_sources",
    "LINETYPE_SOURCES": "linetype_sources",
    "RHINO3DM_UNREPRESENTABLE": "rhino3dm_unrepresentable",
}
_bound = None


class ObjectPropertiesNativeError(RuntimeError):
    """Raised when the required Rust narwhal_ui_core object-properties ABI is unavailable."""


def _library():
    global _bound
    try:
        lib = _editor.library()
    except (OSError, RuntimeError) as exc:
        raise ObjectPropertiesNativeError(f"object_properties requires narwhal_ui_core: {exc}") from exc
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_object_properties_abi.argtypes = []
        lib.narwhal_ui_object_properties_abi.restype = C.c_uint32
        if lib.narwhal_ui_object_properties_abi() != 1:
            raise ObjectPropertiesNativeError("object_properties ABI mismatch")
        lib.narwhal_ui_object_properties_call.argtypes = [
            C.c_uint32, C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_object_properties_call.restype = C.c_uint32
    except (AttributeError, OSError, RuntimeError) as exc:
        raise ObjectPropertiesNativeError(f"native object_properties ABI 1 unavailable: {exc}") from exc
    _bound = lib
    return lib


def _call(op: int, payload: Mapping[str, Any] | None = None) -> dict[str, Any]:
    lib = _library()
    raw = b"" if payload is None else json.dumps(payload, allow_nan=False).encode("utf-8")
    in_buf = (C.c_uint8 * len(raw)).from_buffer_copy(raw) if raw else None
    in_ptr = C.cast(in_buf, C.c_void_p) if in_buf is not None else None
    needed = C.c_size_t(0)
    status = lib.narwhal_ui_object_properties_call(op, in_ptr, len(raw), None, 0, C.byref(needed))
    if status not in (0, 3):
        raise ObjectPropertiesNativeError(f"object_properties call(op={op}) probe failed: status={status}")
    out_buf = (C.c_char * needed.value)()
    actual = C.c_size_t(0)
    status = lib.narwhal_ui_object_properties_call(op, in_ptr, len(raw), out_buf, needed.value, C.byref(actual))
    if status != 0 or actual.value != needed.value:
        raise ObjectPropertiesNativeError(f"object_properties call(op={op}) read failed: status={status}")
    return json.loads(bytes(out_buf[: actual.value]).decode("utf-8"))


@lru_cache(maxsize=1)
def _schema() -> dict[str, Any]:
    return _call(_OP_SCHEMA)


def __getattr__(name: str):
    if name in _SCHEMA_EXPORTS:
        return frozenset(_schema()[_SCHEMA_EXPORTS[name]])
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def __dir__():
    return sorted(set(globals()) | set(_SCHEMA_EXPORTS))


def _encode(value: Any) -> Any:
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else {"__nonfinite__": str(value)}
    if isinstance(value, tuple):
        return {"__tuple__": [_encode(v) for v in value]}
    if isinstance(value, list):
        return [_encode(v) for v in value]
    if isinstance(value, Mapping):
        return {"__dict__": {str(k): _encode(v) for k, v in value.items()}}
    return {"__repr__": f"{type(value).__qualname__}:{value!r}"}


def _encode_obj(obj: ObjectProperties) -> dict[str, Any]:
    return {f.name: _encode(getattr(obj, f.name)) for f in fields(ObjectProperties)}


@dataclass(frozen=True)
class Capability:
    available: bool = True
    persistent: bool = True
    reason: str = ""


@dataclass(frozen=True)
class ObjectProperties:
    type: str | None = None
    name: str | None = None
    layer: str | None = None
    display_color_source: str | None = None
    display_color: Any = None
    display_mode: Mapping[str, str] = field(default_factory=dict)
    linetype: str | None = None
    linetype_source: str | None = None
    linetype_scale: float | None = None
    print_color_source: str | None = None
    print_color: Any = None
    print_width_source: str | None = None
    print_width: float | None = None
    no_print: bool | None = None
    hyperlink: str | None = None
    cast_shadows: bool | None = None
    receive_shadows: bool | None = None
    isocurve_density: int | None = None
    show_isocurves: bool | None = None
    custom_mesh: bool | None = None
    custom_mesh_settings: Mapping[str, Any] | None = None

    def __post_init__(self):
        object.__setattr__(self, "display_mode", dict(self.display_mode))
        if self.custom_mesh_settings is not None:
            object.__setattr__(self, "custom_mesh_settings", dict(self.custom_mesh_settings))
        res = _call(_OP_VALIDATE, _encode_obj(self))
        if not res.get("ok"):
            raise ValueError(res["error"])

    def capability(self, field_name: str) -> Capability:
        res = _call(_OP_CAPABILITY, {"field": field_name})
        if not res.get("ok"):
            raise KeyError(res["key_error"])
        return Capability(res["available"], res["persistent"], res["reason"])

    def capabilities(self) -> dict[str, Capability]:
        return {n: Capability(c["available"], c["persistent"], c["reason"])
                for n, c in _call(_OP_CAPABILITY, {})["capabilities"].items()}


@dataclass(frozen=True)
class AggregateValue:
    state: str
    value: Any = None
    available: bool = True

    @property
    def mixed(self) -> bool:
        return self.state == MIXED

    @property
    def unavailable(self) -> bool:
        return self.state == UNAVAILABLE


def aggregate_values(values) -> AggregateValue:
    values = tuple(values)
    res = _call(_OP_AGG_VALUES, {"values": [_encode(v) for v in values]})
    val = values[res["first_index"]] if res["state"] == "same" else None
    return AggregateValue(res["state"], val, bool(res["available"]))


def aggregate(selection: list[ObjectProperties] | tuple[ObjectProperties, ...]) -> dict[str, AggregateValue]:
    selection = tuple(selection)
    res = _call(_OP_AGG, {"selection": [_encode_obj(o) for o in selection]})
    if not res.get("ok"):
        raise ValueError(res["error"])
    return {
        n: AggregateValue(r["state"], getattr(selection[r["first_index"]], n) if r["state"] == "same" else None, bool(r["available"]))
        for n, r in res["rows"].items()
    }


def aggregate_capabilities(selection: list[ObjectProperties] | tuple[ObjectProperties, ...]) -> dict[str, Capability]:
    selection = tuple(selection)
    return {n: Capability(c["available"], c["persistent"], c["reason"])
            for n, c in _call(_OP_AGG_CAPS, {"selection_len": len(selection)})["capabilities"].items()}


__all__ = [
    "Capability", "ObjectProperties", "ObjectPropertiesNativeError",
    "AggregateValue", "aggregate", "aggregate_values", "aggregate_capabilities",
    "MIXED", "UNAVAILABLE", "RHINO3DM_UNREPRESENTABLE",
]
