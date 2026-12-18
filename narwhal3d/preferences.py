"""OURS: application preference persistence, with no UI/runtime imports.

Python is intentional here: this is small JSON/disk orchestration for UI state,
not geometry or a performance-sensitive computation. Import through the running
app package (whose __init__ starts the UI); headless clients can use a lightweight
package loader, as spike/test_preferences.py does.

Public API:
* settings_path() resolves NARWHAL3D_SETTINGS_FILE first, then the OS config path.
* get(key) returns a defensive copy of a validated cached value; unknown -> KeyError.
* load() refreshes from disk and returns a defensive snapshot; malformed -> defaults.
* reset_cache() invalidates memory only. A path change also invalidates the cache.
* update(mapping) validates before writing, fresh-merges ONLY supplied keys, and
  returns the new validated snapshot. Unknown keys -> KeyError, invalid values ->
  ValueError, I/O errors propagate; a failed write never changes the cache.

Nested ai_config/print_settings dictionaries replace that preference, not patch it;
unknown nested fields are dropped, including raw credentials. Other top-level owners'
fields are preserved verbatim. Read/merge/replace is not an interprocess transaction:
sequential stale clients merge safely, but simultaneous writers need caller locking.
"""
from __future__ import annotations

from collections.abc import Mapping
from copy import deepcopy
import ctypes
import json
import math
import os
from pathlib import Path
import platform
import re
import sys

from . import ai_assistant, toolbar_data, uiscale

_ROOT = Path(__file__).resolve().parents[1]
_MIN_CAPACITY = 4096
_MAX_OUTPUT_BYTES = 512 * 1024 * 1024
_ByteP = ctypes.POINTER(ctypes.c_ubyte)
_native_cache = None


class SettingsCoreUnavailable(RuntimeError):
    """Raised when the required application-core user-settings ABI is missing or stale."""


def _native_library_path():
    explicit = os.environ.get("NARWHAL_APPLICATION_CORE")
    if explicit is not None:
        if not explicit:
            raise SettingsCoreUnavailable("empty NARWHAL_APPLICATION_CORE path")
        return Path(explicit).expanduser().resolve()
    if sys.platform == "win32":
        system, name = "windows", "narwhal_application_core.dll"
    elif sys.platform.startswith("linux"):
        system, name = "linux", "libnarwhal_application_core.so"
    else:
        raise SettingsCoreUnavailable(f"unsupported platform: {sys.platform}")
    machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(platform.machine().lower(), platform.machine().lower())
    for candidate in (_ROOT / "narwhal3d" / "native" / name,
                      _ROOT / "artifacts" / "application-core" / f"{system}-{machine}" / name):
        if candidate.exists():
            return candidate.resolve()
    raise SettingsCoreUnavailable("application-core library not installed")


def _native_call(request, *, retry_read=False):
    global _native_cache
    lib_path = _native_library_path()
    if _native_cache is None or _native_cache[0] != lib_path:
        try:
            lib = ctypes.CDLL(str(lib_path))
            abi = lib.narwhal_user_settings_abi
            abi.argtypes, abi.restype = [], ctypes.c_uint32
            if abi() != 1:
                raise SettingsCoreUnavailable("user-settings ABI must be 1")
            fn = lib.narwhal_user_settings_json
            fn.argtypes = [_ByteP, ctypes.c_size_t, _ByteP, ctypes.c_size_t]
            fn.restype = ctypes.c_ssize_t
        except SettingsCoreUnavailable:
            raise
        except (AttributeError, OSError, TypeError, ctypes.ArgumentError) as exc:
            raise SettingsCoreUnavailable(f"user-settings ABI unavailable in {lib_path}") from exc
        _native_cache = (lib_path, fn)
    fn = _native_cache[1]
    raw = json.dumps(request, separators=(",", ":")).encode("utf-8")
    in_buf = (ctypes.c_ubyte * len(raw)).from_buffer_copy(raw)
    cap = _MIN_CAPACITY
    for _ in range(2 if retry_read else 1):
        out_buf = (ctypes.c_ubyte * cap)()
        n = fn(in_buf, len(raw), out_buf, cap)
        if n < 0:
            raise RuntimeError("native user-settings descriptor rejected")
        if n <= cap:
            reply = json.loads(bytes(out_buf[:n]).decode("utf-8"))
            if reply.get("status") == "ok":
                return reply
            code = reply.get("code", "unknown")
            if code == "permission_denied":
                raise PermissionError(code)
            if code == "io_error":
                raise OSError(code)
            raise RuntimeError(f"native user-settings error: {code}")
        if not retry_read or n > _MAX_OUTPUT_BYTES:
            raise RuntimeError("native user-settings reply exceeded capacity")
        cap = n
    raise RuntimeError("native user-settings reply size changed")


def settings_path():
    """Shared application settings path; resolve the environment in Rust at call time."""
    return Path(_native_call({"op": "settings_path"}, retry_read=True)["path"])

# MEASURED app defaults: design.DEFAULT_THEME, UI toggles and DialogState. Keep
# these independent of design/UI to avoid a startup import cycle.
DEFAULTS = {
    "theme": "light",
    "show_unavailable": True,
    "toolbar": "Standard",
    "inspector": "Layers",
    "grid_snap": False,
    "ortho": False,
    "gumball": True,
    "gumball_alignment": "CPlane",
    # OURS: neither the command page nor the Gumball options page gives a default; off by default.
    "gumball_rotate_view_around": False,
    "viewport_tabs": True,
    # Percent; 0 is Automatic (uiscale.auto_scale from the window size).
    "interface_scale": 0,
    "osnap_modes": ["End", "Point", "Mid", "Cen", "Quad"],
    "osnap_disabled": False,
    "osnap_project": False,
    "ai_config": {},
    "ai_include_selection": True,
    "ai_metadata_permission": {},
    "ai_build_mode": False,
    "ai_compatible_short_reasoning": False,
    "print_settings": {},
    # OURS: opt-in local diagnostics from the Bug Report panel; never uploaded.
    "usage_monitor": False,
    # OURS (native document plan S2/S4): a native copy of each save is compared locally
    # (never uploaded); the file itself is written by `document_writer`.
    "document_save_shadow": True,
    "document_writer": "rhino3dm",
    # OURS: AutoSave every N minutes (0 = off; the reference default is not documented)
    # and how many recovery copies to retain. NARWHAL3D_AUTOSAVE_MINUTES overrides.
    "autosave_minutes": 20,
    "autosave_keep": 10,
}
#: Inclusive integer ranges for numeric preferences.
_RANGES = {"autosave_minutes": (0, 1440), "autosave_keep": (1, 1000)}
_ENUMS = {
    "theme": ("light", "dark"),
    "toolbar": tuple(tab["name"] for tab in toolbar_data.TABS),
    "inspector": ("Layers", "Properties", "Display", "Bug Report", "Library", "AI Assistant"),
    "gumball_alignment": ("CPlane", "Object", "World", "View"),
    "document_writer": ("rhino3dm", "native"),
}
_OSNAP_MODES = ("Cen", "End", "Int", "Knot", "Mid", "Near", "Perp", "Point", "Quad", "Tan", "Vertex")
_AI_FIELDS = {
    "provider_id": str, "model": str, "endpoint": str, "credential_env": str,
    "allow_insecure_remote": bool,
}
# MEASURED printdialog.DialogState / choices(); no printdialog import because
# print2d imports rhino3dm. Transient views, dropdowns, focus and messages stay out.
_PRINT_ENUMS = {
    "destination": (0, 1, 2, 3),
    "cdr_version": ("15", "17"),
    "size": ("Letter", "Legal", "Tabloid", "A4", "A3", "A2", "A1", "A0", "Custom"),
    "orientation": ("Landscape", "Portrait"),
    "color": ("PrintColor", "DisplayColor", "BlackWhite"),
    "area": ("Viewport", "Extents"),
    "scale": ("Fit", "1:1", "1:2", "1:5", "1:10", "1:20", "1:50", "1:100",
              "2:1", "5:1", "10:1"),
    "width": ("Hairline", "0.13", "0.18", "0.25", "0.30", "0.35", "0.50", "0.60",
              "0.70", "0.80", "0.90", "1.00", "1.20", "1.40", "2.00"),
}
_PRINT_FIELDS = frozenset(_PRINT_ENUMS) | {"view", "selected_only", "custom_w", "custom_h"}
_cache = None
_cache_path = None


def _text(value, limit):
    return (type(value) is str and len(value) <= limit
            and not any(ord(ch) < 32 or ord(ch) == 127 for ch in value))


def _ai_config(value):
    clean = {key: val for key, val in value.items() if key in _AI_FIELDS}
    if any(type(val) is not _AI_FIELDS[key] for key, val in clean.items()):
        raise ValueError("invalid AI preference type")
    if "credential_env" in clean and not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", clean["credential_env"]):
        raise ValueError("credential_env must name an environment variable, not a key")
    if "endpoint" in clean and (not clean["endpoint"] or not _text(clean["endpoint"], 2048)):
        raise ValueError("invalid AI endpoint")
    if "model" in clean and not _text(clean["model"], 200):
        raise ValueError("invalid AI model")
    config = ai_assistant.set_provider(**{"provider_id": "openai_compatible", **clean})
    if "model" in clean:
        clean["model"] = config.model
    if "endpoint" in clean:
        clean["endpoint"] = ai_assistant.validate_endpoint(config.endpoint, config.allow_insecure_remote)
    return clean


def _print_settings(value):
    clean = {key: val for key, val in value.items() if key in _PRINT_FIELDS}
    for key, val in clean.items():
        if key in _PRINT_ENUMS:
            choices = _PRINT_ENUMS[key]
            valid = type(val) is type(choices[0]) and val in choices
        elif key in ("custom_w", "custom_h"):
            valid = type(val) in (int, float) and 0 < val <= 5000 and math.isfinite(val)
        elif key == "selected_only":
            valid = type(val) is bool
        else:
            # View names are document-dependent, not a fixed global enum.
            valid = _text(val, 256)
        if not valid:
            raise ValueError(f"invalid print preference: {key}")
    return clean


def _validate(key, value):
    default = DEFAULTS[key]
    if type(value) is not type(default):
        raise ValueError(f"invalid preference type: {key}")
    if key in _ENUMS and value not in _ENUMS[key]:
        raise ValueError(f"invalid preference choice: {key}")
    if key in _RANGES and not _RANGES[key][0] <= value <= _RANGES[key][1]:
        raise ValueError(f"preference out of range: {key}")
    if key == "interface_scale" and not uiscale.valid_percent(value):
        raise ValueError("invalid interface scale")
    if key == "osnap_modes":
        if any(type(mode) is not str or mode not in _OSNAP_MODES for mode in value):
            raise ValueError("invalid osnap mode")
        return list(dict.fromkeys(value))
    if key == "ai_metadata_permission":
        if not value:
            return {}
        fields = {'version', 'provider_id', 'endpoint', 'credential_env', 'allow_insecure_remote'}
        if set(value) != fields or type(value['version']) is not int or value['version'] != 1:
            raise ValueError('invalid metadata permission')
        config = _ai_config({k: v for k, v in value.items() if k != 'version'})
        expected = ai_assistant.metadata_permission(ai_assistant.set_provider(**config))
        if expected != value:
            raise ValueError('metadata permission must use a canonical endpoint')
        return expected
    if key == "ai_config":
        return _ai_config(value)
    if key == "print_settings":
        return _print_settings(value)
    return deepcopy(value)


def _snapshot(data):
    values = {}
    for key, default in DEFAULTS.items():
        try:
            values[key] = _validate(key, data.get(key, default))
        except (ValueError, TypeError):
            values[key] = deepcopy(default)
    return values


def reset_cache():
    """Forget cached reads without changing the file or the environment."""
    global _cache, _cache_path
    _cache = _cache_path = None


def load():
    """Refresh validated preferences from the current path; return a copy."""
    global _cache, _cache_path
    path = settings_path().absolute()
    values = _snapshot(_native_call({"op": "read_json", "path": str(path), "for_write": False}, retry_read=True)["data"])
    _cache, _cache_path = values, path
    return deepcopy(values)


def get(key):
    """Return a validated current value, or its default for damaged disk data."""
    if key not in DEFAULTS:
        raise KeyError(key)
    if _cache is None or _cache_path != settings_path().absolute():
        load()
    return deepcopy(_cache[key])


def update(mapping):
    """Validate, fresh-merge and atomically save only the supplied known keys."""
    global _cache, _cache_path
    if not isinstance(mapping, Mapping):
        raise TypeError("preferences.update expects a mapping")
    for key in mapping:
        if key not in DEFAULTS:
            raise KeyError(key)
    changes = {key: _validate(key, value) for key, value in mapping.items()}
    if not changes:
        return load()
    path = settings_path().absolute()
    data = _native_call({"op": "read_json", "path": str(path), "for_write": True}, retry_read=True)["data"]
    data.update(changes)
    values = _snapshot(data)
    _native_call({"op": "atomic_write", "path": str(path), "data": data})
    _cache, _cache_path = values, path
    return deepcopy(values)


def autosave_minutes():
    """AutoSave interval: a finite NARWHAL3D_AUTOSAVE_MINUTES overrides the preference."""
    override = os.environ.get("NARWHAL3D_AUTOSAVE_MINUTES", "").strip()
    if override:
        try:
            value = float(override)
        except ValueError:
            value = math.nan
        if math.isfinite(value):
            return value
    return get("autosave_minutes")
