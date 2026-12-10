"""Narwhal 3D design tokens -- thin facade over Rust ui_core theme data (#386).

Palettes, sRGB/linear conversion, grid blend, widget colours, and Blender theme
field maps are computed in `native/ui_core/src/theme.rs`. Python keeps only
module-level token exports and logical pixel size constants for UI callers.
"""
import os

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

THEMES = _native.palettes()
DEFAULT_THEME = "light"


def theme_name(environ=None):
    """The configured theme, falling back to the default for an unknown value."""
    raw = (environ if environ is not None else os.environ).get("NARWHAL3D_THEME", "")
    valid, name = _native.normalize_theme_name(raw if isinstance(raw, str) else "")
    if valid:
        return name
    if environ is None:
        try:
            from . import preferences
            return preferences.get("theme")
        except ImportError:
            pass  # Standalone token probes have no application package.
    return DEFAULT_THEME


THEME = theme_name()
globals().update(THEMES[THEME])


def set_theme(name):
    """OURS: select light/dark at runtime; return whether the theme changed."""
    global THEME
    if not isinstance(name, str):
        raise ValueError("theme must be 'light' or 'dark'")
    valid, normalized = _native.normalize_theme_name(name)
    if not valid:
        raise ValueError("theme must be 'light' or 'dark'")
    changed = normalized != THEME
    globals().update(THEMES[normalized])
    THEME = normalized
    return changed


# ---------------------------------------------------------------------------
# sizes (logical px) -- identical in both themes
# ---------------------------------------------------------------------------

MENUBAR_H = 26
CATEGORY_H = 78
CATEGORY_BUTTON_W = 80
COMMAND_BOX_H = 65
COMMAND_MARGIN = 5
GAP = 5
VIEWPORT_GAP = 4
RADIUS = 6
PANEL_RADIUS = 4
VIEWPORT_RADIUS = 5
VIEWPORT_BORDER_W = 2
CHIP_RADIUS = 4
LEFT_PANEL_W = 126
TOOL_CELL = 35
RIGHT_RAIL_W = 72
RIGHT_PANEL_W = 208
TITLE_CHIP_INSET = 6
TITLE_CHIP_PAD_X = 10
TITLE_CHIP_PAD_Y = 6
STATUS_H = 37
STATUS_CHIP_PAD = 8

CONSOLE_H = COMMAND_BOX_H + 2 * COMMAND_MARGIN
CONSOLE_INPUT_FONT = 14
PROMPT_FONT = 13
CONSOLE_HISTORY_WEIGHT = 500
PROMPT_WEIGHT = 650
CONSOLE_FOCUS_W = 2
TOOL_GAP = 3
CATEGORY_GAP = 3
CATEGORY_PAD_X = 7
CATEGORY_PAD_Y = 5
CATEGORY_RADIUS = 6
RAIL_ACTIVE_WEIGHT = 650
RAIL_ICON_RADIUS = 8
RAIL_ICON_SIZE = 20
VIEWPORT_CONTROL_SIZE = 20
VIEWPORT_CONTROL_ICON_SIZE = 13
FLYOUT_CELL = 32
FLYOUT_ICON = 22
COORDINATE_SLOT_W = 242


def rgb01(rgb, alpha=1.0):
    return _native.rgb01(rgb, alpha)


def srgb_to_linear(component):
    return _native.srgb_to_linear(component)


def linear(rgb, alpha=1.0):
    return _native.linear(rgb, alpha)


def grid_blend():
    return _native.grid_blend(GRID_MINOR, VIEWPORT_BG)


def blender_theme():
    return _native.blender_theme(THEME)


def space_colours():
    return _native.space_colours(THEME)
