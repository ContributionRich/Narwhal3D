"""One interface scale for the whole application. Pure host glue over Rust ui_core (#386).

Scale and DPI arithmetic lives in `native/ui_core/src/theme.rs` via `native_ui_theme`.
Python remains only for the module-attribute pixel-constant registry (`register`, `base`,
`apply`, `current`).
"""
from __future__ import annotations

try:
    from . import native_ui_theme as _native
except ImportError:
    import importlib.util as _iu
    import inspect as _ins
    from pathlib import Path as _P
    _here = _P(globals().get("__file__") or _ins.currentframe().f_code.co_filename)
    _spec = _iu.spec_from_file_location("narwhal_native_ui_theme", _here.with_name("native_ui_theme.py"))
    if _spec is None or _spec.loader is None:
        raise ImportError("cannot load required native UI theme transport")
    _native = _iu.module_from_spec(_spec)
    _spec.loader.exec_module(_native)

REFERENCE = (1920.0, 1048.0)
MIN_SCALE = 0.6
MAX_SCALE = 2.5
STEP = 0.05
CHOICES = (75, 90, 100, 110, 125, 150, 175, 200)


def valid_percent(percent):
    return _native.valid_percent(percent)


def chosen_scale(percent, window_w, window_h):
    return _native.chosen_scale(percent, window_w, window_h)


def auto_scale(window_w, window_h):
    return _native.auto_scale(window_w, window_h)


def blender_view_scale(target, effective_now, view_now):
    return _native.blender_view_scale(target, effective_now, view_now)


_REGISTRY = {}
_BASE = {}
_applied = [1.0]


def register(module, names):
    """Declare `names` on `module` as pixel sizes that follow the interface scale."""
    _REGISTRY.setdefault(module, [])
    for n in names:
        if n not in _REGISTRY[module]:
            _REGISTRY[module].append(n)


def base(module, name):
    """A constant's value at scale 1 (its value at import)."""
    return _BASE.get((module, name), getattr(module, name))


def apply(scale):
    """Set every registered Python module constant to base x `scale`."""
    s = float(scale)
    changed = 0
    for module, names in _REGISTRY.items():
        for n in names:
            key = (module, n)
            if key not in _BASE:
                _BASE[key] = getattr(module, n)
            b = _BASE[key]
            v = _native.scale_int_px(b, s) if isinstance(b, int) else _native.px(b, s)
            if getattr(module, n) != v:
                setattr(module, n, v)
                changed += 1
    _applied[0] = s
    return changed


def current():
    """The scale last applied (1.0 until `apply` runs)."""
    return _applied[0]


def px(value, scale=None):
    """`value` pixels at scale 1 -> pixels now."""
    return _native.px(value, current() if scale is None else scale)
