"""Thin ctypes bridge to Rust keymap & shortcut-competition policy (#366).

Reuses the shared `narwhal_ui_core` library handle. Rust owns all shortcut
registration tables and shortcut-competition predicates; Python keeps only
ctypes FFI marshaling and Blender `bpy` keymap glue. Missing libraries or ABI
mismatches fail closed with an explicit RuntimeError (no Python fallback).
"""
from __future__ import annotations

import ctypes as C
from functools import lru_cache
import importlib.util
import json
from pathlib import Path
import sys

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

MOD_CTRL = 1 << 0
MOD_SHIFT = 1 << 1
MOD_ALT = 1 << 2
MOD_OSKEY = 1 << 3
MOD_ANY = 1 << 4

REASON_NONE = 0
REASON_COMPETING_LETTER = 1
REASON_COMPETING_RMB = 2
REASON_COMPETING_DESTRUCTIVE = 3
REASON_COMPETING_DOCUMENT_BYPASS = 4

STATUS_OK = 0
STATUS_INVALID = 1
STATUS_SHORT = 3


class KeymapItemDesc(C.Structure):
    _fields_ = [
        ("keymap_off", C.c_uint32),
        ("keymap_len", C.c_uint32),
        ("idname_off", C.c_uint32),
        ("idname_len", C.c_uint32),
        ("map_type_off", C.c_uint32),
        ("map_type_len", C.c_uint32),
        ("key_type_off", C.c_uint32),
        ("key_type_len", C.c_uint32),
        ("value_off", C.c_uint32),
        ("value_len", C.c_uint32),
        ("mods", C.c_uint32),
        ("reserved", C.c_uint32),
    ]


class KeymapSuppressMatch(C.Structure):
    _fields_ = [
        ("index", C.c_uint32),
        ("reason", C.c_uint32),
    ]


_bound = None


def library():
    """Return the bound `narwhal_ui_core` library or raise RuntimeError."""
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("keymap policy requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_keymap_policy_abi.argtypes = []
        lib.narwhal_ui_keymap_policy_abi.restype = C.c_uint32
        if lib.narwhal_ui_keymap_policy_abi() != 1:
            raise RuntimeError("keymap policy ABI mismatch")
        lib.narwhal_ui_keymap_policy_eval_v1.argtypes = [
            C.POINTER(KeymapItemDesc),
            C.c_size_t,
            C.c_void_p,
            C.c_size_t,
            C.POINTER(KeymapSuppressMatch),
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_keymap_policy_eval_v1.restype = C.c_uint32
        lib.narwhal_ui_keymap_policy_tables_v1.argtypes = [
            C.c_void_p,
            C.c_size_t,
            C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_keymap_policy_tables_v1.restype = C.c_uint32
    except (AttributeError, OSError, RuntimeError) as exc:
        raise RuntimeError(f"native keymap policy ABI 1 unavailable: {exc}") from exc
    _bound = lib
    return lib


def _mods_dict(mask: int) -> dict[str, bool]:
    out: dict[str, bool] = {}
    if mask & MOD_CTRL:
        out["ctrl"] = True
    if mask & MOD_SHIFT:
        out["shift"] = True
    if mask & MOD_ALT:
        out["alt"] = True
    if mask & MOD_OSKEY:
        out["oskey"] = True
    return out


@lru_cache(maxsize=1)
def tables() -> dict:
    """Load the Rust-owned shortcut and target-keymap tables."""
    lib = library()
    needed = C.c_size_t(0)
    status = lib.narwhal_ui_keymap_policy_tables_v1(None, 0, C.byref(needed))
    if status not in (STATUS_OK, STATUS_SHORT):
        raise RuntimeError(f"narwhal_ui_keymap_policy_tables_v1 failed: status={status}")
    buf = (C.c_char * needed.value)()
    actual = C.c_size_t(0)
    status = lib.narwhal_ui_keymap_policy_tables_v1(buf, needed.value, C.byref(actual))
    if status != STATUS_OK or actual.value != needed.value:
        raise RuntimeError(f"narwhal_ui_keymap_policy_tables_v1 read failed: status={status}")
    raw = json.loads(bytes(buf[: actual.value]).decode("utf-8"))
    return {
        "shortcuts": tuple(
            (km, sp, key, _mods_dict(int(mask)), idn, cmd)
            for km, sp, key, mask, idn, cmd in raw["shortcuts"]
        ),
        "typeable": list(raw["typeable"]),
        "typeable_upper": list(raw["typeable_upper"]),
        "nav_modifiers": tuple(_mods_dict(int(mask)) for mask in raw["nav_modifiers"]),
        "ctrl_wheel_zoom_keys": tuple((k, int(d)) for k, d in raw["ctrl_wheel_zoom_keys"]),
        "suppress_target_keymaps": tuple(raw["suppress_target_keymaps"]),
        "registrations": tuple(
            (km, sp, key, _mods_dict(int(mask)), idn, tuple((n, v) for n, v in props))
            for km, sp, key, mask, idn, props in raw["registrations"]
        ),
    }


def evaluate_suppression(descriptors) -> list[tuple[int, int]]:
    """Classify a sequence of `(keymap_name, idname, map_type, key_type, value,
    ctrl, shift, alt, oskey, any_mod)` descriptors via Rust.

    Returns a list of `(index, reason)` pairs for every item that must be suppressed.
    """
    lib = library()
    items = list(descriptors)
    n = len(items)
    if n == 0:
        return []

    arena = bytearray()
    descs = (KeymapItemDesc * n)()

    def _put(text: str) -> tuple[int, int]:
        enc = text.encode("utf-8")
        off = len(arena)
        arena.extend(enc)
        return off, len(enc)

    for i, (km, idn, map_type, key_type, value, ctrl, shift, alt, oskey, any_mod) in enumerate(items):
        km_off, km_len = _put(km)
        id_off, id_len = _put(idn)
        mt_off, mt_len = _put(map_type)
        kt_off, kt_len = _put(key_type)
        vl_off, vl_len = _put(value)
        mods = (
            (MOD_CTRL if ctrl else 0)
            | (MOD_SHIFT if shift else 0)
            | (MOD_ALT if alt else 0)
            | (MOD_OSKEY if oskey else 0)
            | (MOD_ANY if any_mod else 0)
        )
        descs[i] = KeymapItemDesc(
            km_off, km_len, id_off, id_len, mt_off, mt_len, kt_off, kt_len, vl_off, vl_len, mods, 0
        )

    arena_buf = (C.c_uint8 * len(arena)).from_buffer(arena) if arena else None
    out_matches = (KeymapSuppressMatch * n)()
    out_count = C.c_size_t(0)
    status = lib.narwhal_ui_keymap_policy_eval_v1(
        descs,
        n,
        C.cast(arena_buf, C.c_void_p) if arena_buf is not None else None,
        len(arena),
        out_matches,
        n,
        C.byref(out_count),
    )
    if status != STATUS_OK:
        raise RuntimeError(f"narwhal_ui_keymap_policy_eval_v1 failed: status={status}")
    count = out_count.value
    return [(out_matches[i].index, out_matches[i].reason) for i in range(count)]
