"""Required native ctypes adapter for Document Properties > Grid settings (#521).

All validation, serialization, planning, and store state live in Rust
(``native/ui_core/src/grid_settings.rs``). Fails closed with ``GridSettingsNativeError``.
"""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass, replace
import importlib.util
import json
import math
from numbers import Real
from pathlib import Path
import sys
from typing import Mapping
import weakref

ACTIVE, ALL, MAX_GRID_LINE_COUNT = "active", "all", 100_000
APPLY_TO = (ACTIVE, ALL)
_bound = None


class GridSettingsNativeError(RuntimeError):
    """Raised when native grid-settings support is missing, incompatible, or fails."""


def _editor_mod():
    if __package__:
        try:
            from . import native_textfield as mod
            return mod
        except ImportError:
            pass
    name = "_narwhal_native_textfield"
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name("native_textfield.py"))
        mod = importlib.util.module_from_spec(spec)
        sys.modules[name] = mod
        spec.loader.exec_module(mod)
    return sys.modules[name]


def library():
    global _bound
    try:
        lib = _editor_mod().library()
    except Exception as exc:  # noqa: BLE001
        raise GridSettingsNativeError(f"narwhal_ui_core grid_settings unavailable: {exc}") from exc
    if _bound is lib:
        return lib
    try:
        for fn, args in (
            ("narwhal_ui_grid_settings_abi", []),
            ("narwhal_ui_grid_settings_create", [C.POINTER(C.c_uint64)]),
            ("narwhal_ui_grid_settings_destroy", [C.c_uint64]),
            ("narwhal_ui_grid_settings_call", [C.c_uint64, C.c_uint32, C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t)]),
        ):
            sym = getattr(lib, fn)
            sym.argtypes, sym.restype = args, C.c_uint32
        if int(lib.narwhal_ui_grid_settings_abi()) != 1:
            raise GridSettingsNativeError("narwhal_ui_grid_settings_abi mismatch")
    except GridSettingsNativeError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise GridSettingsNativeError(f"narwhal_ui_core missing grid_settings exports: {exc}") from exc
    _bound = lib
    return lib


def _call_native(lib, handle: int, op: int, payload: dict) -> dict:
    raw = json.dumps(payload, separators=(",", ":"), allow_nan=False).encode("utf-8")
    in_buf = C.create_string_buffer(raw, len(raw)) if raw else None
    in_ptr = C.addressof(in_buf) if in_buf is not None else 0
    cap = 4096
    for _ in range(3):
        out_buf, req = (C.c_uint8 * cap)(), C.c_size_t(0)
        st = int(lib.narwhal_ui_grid_settings_call(handle, op, in_ptr, len(raw), C.addressof(out_buf), cap, C.byref(req)))
        if st == 0:
            return json.loads(bytes(out_buf[: int(req.value)]).decode("utf-8"))
        if st == 3 and int(req.value) > cap:
            cap = int(req.value)
            continue
        raise GridSettingsNativeError(f"narwhal_ui_grid_settings_call(op={op}) failed (status={st})")
    raise GridSettingsNativeError(f"narwhal_ui_grid_settings_call(op={op}) exceeded sizing retries")


def _ok(resp: dict) -> dict:
    if not resp.get("ok"):
        raise ValueError(str(resp.get("error", "invalid grid settings")))
    return resp


def _enc(v):
    if isinstance(v, (bool, int, str)) or v is None:
        return v
    if isinstance(v, Real):
        f = float(v)
        return f if math.isfinite(f) else "__non_finite__"
    return "__invalid_type__"


def _intern_key(py_to_k: dict, k_to_py: dict, vid) -> str:
    try:
        k = py_to_k.get(vid)
    except TypeError as exc:
        raise ValueError("viewport IDs must be hashable") from exc
    if k is None:
        k = f"k{len(py_to_k)}"
        py_to_k[vid], k_to_py[k] = k, vid
    return k


def _lookup_key(py_to_k: dict, vid) -> str:
    try:
        return py_to_k.get(vid, "__missing__")
    except TypeError:
        return "__missing__"


def _destroy(lib, handle: int) -> None:
    if handle:
        try:
            lib.narwhal_ui_grid_settings_destroy(handle)
        except Exception:  # noqa: BLE001
            pass


@dataclass(frozen=True)
class GridSettings:
    """Validated settings for one construction-plane grid."""

    snap_spacing: float = 1.0
    minor_spacing: float = 1.0
    major_interval: int = 10
    grid_line_count: int = 200
    show_grid: bool = True
    show_grid_axes: bool = True
    show_world_axes: bool = True
    apply_to: str = ACTIVE

    def __post_init__(self) -> None:
        resp = _ok(_call_native(library(), 0, 0, {k: _enc(getattr(self, k)) for k in self.__dataclass_fields__}))
        for k, v in resp["settings"].items():
            object.__setattr__(self, k, v)

    @classmethod
    def _from_native(cls, data: Mapping) -> "GridSettings":
        obj = object.__new__(cls)
        for k in cls.__dataclass_fields__:
            object.__setattr__(obj, k, data[k])
        return obj

    def copy(self, **changes) -> "GridSettings":
        return replace(self, **changes)

    def to_dict(self) -> dict:
        return {k: getattr(self, k) for k in self.__dataclass_fields__}

    @classmethod
    def from_dict(cls, values: Mapping) -> "GridSettings":
        payload = None if not isinstance(values, Mapping) else {
            (k if isinstance(k, str) else f"__non_str_{i}__"): _enc(v)
            for i, (k, v) in enumerate(values.items())
        }
        return cls._from_native(_ok(_call_native(library(), 0, 1, {"values": payload}))["settings"])

    def application_plan(self, viewport_ids, *, active_viewport_id=None) -> tuple:
        py_to_k, k_to_py = {}, {}
        keys = [_intern_key(py_to_k, k_to_py, vid) for vid in tuple(viewport_ids)]
        ak = None if active_viewport_id is None else _lookup_key(py_to_k, active_viewport_id)
        resp = _ok(_call_native(library(), 0, 2, {"settings": self.to_dict(), "viewport_ids": keys, "active_viewport_id": ak}))
        return tuple((k_to_py[k], GridSettings._from_native(s)) for k, s in resp["plan"])

    plan_for_viewports = application_plan


class GridSettingsStore:
    """Thin native-backed document/viewport store used by ``Grid`` and ``SnapSize``."""

    def __init__(self, viewport_settings=None, *, active_viewport_id=None):
        supplied = dict(viewport_settings or {})
        if any(not isinstance(v, GridSettings) for v in supplied.values()):
            raise ValueError("viewport settings must be GridSettings values")
        self._lib, self._py_to_k, self._k_to_py = library(), {}, {}
        entries = [[_intern_key(self._py_to_k, self._k_to_py, vid), val.to_dict()] for vid, val in supplied.items()]
        ak = None if active_viewport_id is None else _lookup_key(self._py_to_k, active_viewport_id)
        h = C.c_uint64(0)
        st = int(self._lib.narwhal_ui_grid_settings_create(C.byref(h)))
        if st != 0 or not h.value:
            raise GridSettingsNativeError(f"narwhal_ui_grid_settings_create failed (status={st})")
        self._handle = int(h.value)
        self._fin = weakref.finalize(self, _destroy, self._lib, self._handle)
        try:
            _ok(self._call(4, {"entries": entries, "active_viewport_id": ak}))
        except Exception:
            self.close()
            raise

    def _call(self, op: int, payload: dict) -> dict:
        if not self._handle:
            raise GridSettingsNativeError("grid_settings handle is closed")
        return _call_native(self._lib, self._handle, op, payload)

    def close(self) -> None:
        if self._handle:
            h, self._handle = self._handle, 0
            self._fin.detach()
            self._lib.narwhal_ui_grid_settings_destroy(h)

    @property
    def viewport_ids(self) -> tuple:
        return tuple(self._k_to_py[k] for k in _ok(self._call(5, {}))["viewport_ids"])

    @property
    def active_viewport_id(self):
        return self._k_to_py[_ok(self._call(6, {}))["active_viewport_id"]]

    @active_viewport_id.setter
    def active_viewport_id(self, viewport_id) -> None:
        _ok(self._call(7, {"active_viewport_id": _intern_key(self._py_to_k, self._k_to_py, viewport_id)}))

    def sync_viewports(self, viewport_ids, *, active_viewport_id=None) -> None:
        keys = [_intern_key(self._py_to_k, self._k_to_py, vid) for vid in tuple(viewport_ids)]
        ak = None if active_viewport_id is None else _lookup_key(self._py_to_k, active_viewport_id)
        _ok(self._call(8, {"viewport_ids": keys, "active_viewport_id": ak}))

    def settings_for(self, viewport_id) -> GridSettings:
        resp = self._call(9, {"viewport_id": _lookup_key(self._py_to_k, viewport_id)})
        if not resp.get("ok"):
            raise ValueError(f"unknown viewport ID: {viewport_id!r}")
        return GridSettings._from_native(resp["settings"])

    def snapshot(self) -> dict:
        return {self._k_to_py[k]: GridSettings._from_native(s) for k, s in _ok(self._call(10, {}))["entries"]}

    def apply(self, settings: GridSettings) -> tuple:
        if not isinstance(settings, GridSettings):
            raise ValueError("settings must be a GridSettings value")
        return tuple(self._k_to_py[k] for k in _ok(self._call(11, {"settings": settings.to_dict()}))["changed"])

    def apply_snap_spacing(self, spacing: float, apply_to: str = ACTIVE) -> tuple:
        return tuple(self._k_to_py[k] for k in _ok(self._call(12, {"spacing": _enc(spacing), "apply_to": _enc(apply_to)}))["changed"])

    def undo(self) -> bool:
        return bool(_ok(self._call(13, {}))["undone"])

    @property
    def undo_count(self) -> int:
        return int(_ok(self._call(14, {}))["undo_count"])


def invalidate_grid_caches(batch_cache: dict, extent_cache: dict) -> None:
    """Invalidate the renderer's mutable caches after a grid settings change."""
    batch_cache.clear()
    extent_cache["key"] = None


__all__ = [
    "ACTIVE", "ALL", "APPLY_TO", "MAX_GRID_LINE_COUNT",
    "GridSettings", "GridSettingsNativeError", "GridSettingsStore", "invalidate_grid_caches",
]
