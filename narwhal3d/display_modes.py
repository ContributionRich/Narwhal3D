"""Display-mode model for SetDisplayMode.

MEASURED (options/view_displaymode_options.htm, SetDisplayMode):
  "Command-line options: Viewport Active / All, Mode (a display mode name)."
  "Shortcuts: Ctrl (CMD) + Alt + G Ghosted, R Rendered, S Shaded, W Wireframe, X XRay."

**Wireframe, Shaded, Rendered, Ghosted, and X-Ray** are implemented via the
Rust policy in ``native/pure_core/src/display_modes.rs``. Raytraced, Technical,
Artistic, Pen, Monochrome, and Arctic have no shortcut in the measured list and
are out of scope for this model.

``blender_shading`` maps to the host viewport shading tag
(WIREFRAME / SOLID / SOLID_LIT / SOLID_GHOSTED / SOLID_XRAY).
"""
from __future__ import annotations

from dataclasses import dataclass

try:
    from . import native_display_modes
except ImportError:  # loaded by file path (pure tests): sibling module
    import importlib.util as _ilu
    import os as _os
    import sys as _sys
    _spec = _ilu.spec_from_file_location(
        "narwhal_native_display_modes",
        _os.path.join(_os.path.dirname(_os.path.abspath(__file__)),
                     "native_display_modes.py"))
    native_display_modes = _ilu.module_from_spec(_spec)
    _sys.modules.setdefault("narwhal_native_display_modes", native_display_modes)
    _spec.loader.exec_module(native_display_modes)


@dataclass(frozen=True)
class Mode:
    name: str
    shortcut_letter: str
    implemented: bool
    blender_shading: str | None


def _to_mode(policy: native_display_modes.DisplayModePolicy) -> Mode:
    return Mode(
        policy.name,
        policy.shortcut,
        policy.implemented,
        policy.shading,
    )


MODES: tuple[Mode, ...] = (
    Mode("Wireframe", "W", True, "WIREFRAME"),
    Mode("Shaded", "S", True, "SOLID"),
    Mode("Rendered", "R", True, "SOLID_LIT"),
    Mode("Ghosted", "G", True, "SOLID_GHOSTED"),
    Mode("X-Ray", "X", True, "SOLID_XRAY"),
)


def mode_by_name(text):
    """Find a mode by name via Rust pure_core.

    Case-insensitive, unique-prefix match. Leading ``_`` / ``-`` characters
    and hyphens are stripped (macro syntax: ``-_SetDisplayMode Mode=_Shaded``).

    Returns ``(Mode, None)`` on success, ``(None, error_message)`` on failure.
    """
    if not isinstance(text, str):
        return None, f"mode name must be a string, got {type(text).__name__}"
    policy, err = native_display_modes.lookup(text)
    if policy is None:
        return None, err
    return _to_mode(policy), None


def mode_by_shortcut(letter):
    """Find a mode by its shortcut letter (case-insensitive) via Rust pure_core.

    Returns the ``Mode`` or ``None`` if the letter is not in the measured list.
    """
    policy = native_display_modes.by_shortcut(letter)
    return None if policy is None else _to_mode(policy)


def apply(current, pane_key, mode_name, scope="Active"):
    """Apply a display mode to the active pane (``scope="Active"``) or to
    every pane in ``current`` (``scope="All"``).

    ``current`` is a dict ``{pane_key: mode_name_string}`` and is never
    mutated. Returns ``(new_dict, None)`` on success, ``(current, error)``
    on failure. An unbuilt mode is FOUND but refused by name ("not
    implemented yet"), and an unknown scope is refused rather than guessed.
    """
    if not isinstance(current, dict):
        return current, "current must be a dict of pane_key -> mode name"
    scope_key = scope.strip().lower() if isinstance(scope, str) else None
    if scope_key not in ("active", "all"):
        return current, f"unknown scope {scope!r} -- use 'Active' or 'All'"
    mode, err = mode_by_name(mode_name)
    if err is not None:
        return current, err
    if not mode.implemented:
        return current, f"the {mode.name} display mode is not implemented yet"
    new = dict(current)
    if scope_key == "all":
        for k in new:
            new[k] = mode.name
    else:
        new[pane_key] = mode.name
    return new, None
