"""Pure view-navigation rules with no `bpy` dependency.

Narwhal 3D uses projection-sensitive right-button navigation: an unmodified drag
rotates perspective views and pans parallel views. Modifier combinations select
pan, zoom, dolly, tilt, camera rotation, or lens adjustment. This module keeps
that mapping testable without launching Blender; `ui.py` maps supported actions
to Blender operators.

======================================  ==========================================
Input                                   the reference CAD application does
======================================  ==========================================
RMB-drag                                **rotate** a perspective view,
                                        **pan** a parallel view
Shift + RMB-drag                        pan a perspective view
Ctrl + RMB-drag up/down                  zoom the view in/out
Alt + RMB-drag up/down                   pan a perspective view in/out
Shift + Alt + RMB-drag up/down           tilt the view
Ctrl + Shift + RMB-drag                  force a parallel view to rotate
Ctrl + Alt + RMB-drag                    rotate the camera
Ctrl + Shift + Alt + RMB-drag up/down    adjust the camera lens length
Wheel / MMB scroll                       zoom the view in/out
Alt + scroll                             pan a perspective view in/out
======================================  ==========================================

Not every row is implemented, and this module does not pretend otherwise:
:data:`BLENDER_OP` maps an action to the Blender operator that performs it and
holds ``None`` for the ones we have not built. ``ui.py`` reports those as "not
implemented yet" rather than silently doing something else -- the same honesty
rule the command options follow.
"""
from __future__ import annotations

try:
    from . import native_navigation as _native_nav
except ImportError:  # loaded by file path (pure tests): sibling module
    import importlib.util as _ilu
    import os as _os
    import sys as _sys
    _nav_spec = _ilu.spec_from_file_location(
        "_narwhal_native_navigation",
        _os.path.join(_os.path.dirname(_os.path.abspath(__file__)), "native_navigation.py"),
    )
    _native_nav = _ilu.module_from_spec(_nav_spec)
    _sys.modules.setdefault("_narwhal_native_navigation", _native_nav)
    _nav_spec.loader.exec_module(_native_nav)

_TABLES = _native_nav.tables()

ACTIONS = tuple(_TABLES["actions"])
ROTATE, PAN, ZOOM, DOLLY, TILT, LENS, ROTATE_CAMERA, NONE = ACTIONS

# Derived directly from Rust `narwhal_ui_nav_tables` (single source of truth).
BLENDER_OP = dict(_TABLES["blender_op"])


def blender_op(action):
    """The Blender operator id for `action`, or ``None`` if unimplemented (Rust)."""
    return _native_nav.blender_op(action)


def is_implemented(action):
    """True when we can actually perform `action` (Rust)."""
    return _native_nav.is_implemented(action)


def rmb_action(perspective: bool, ctrl: bool = False, shift: bool = False,
               alt: bool = False):
    """What a right-button drag does, per the table in this module's docstring (Rust)."""
    return _native_nav.rmb_action(perspective, ctrl=ctrl, shift=shift, alt=alt)


# ---------------------------------------------------------------------------
# WHAT A RIGHT-BUTTON PRESS TURNS OUT TO HAVE BEEN
#
# The right button has THREE jobs in the reference CAD application, and which one you get is decided by
# what happens after the press -- so none of them can be settled at press time.
#
# MEASURED (user_interface/keyboard modifiers.htm), under "Enter":
#     "To accept command-line input, do one of the following: Press the Enter key.
#      Press the Spacebar. Click the right mouse button."
#   -> a right-CLICK is Enter. With nothing typed, the reference CAD application's Enter repeats the last
#      command, so a short stationary right-click acts as Enter.
#
# MEASURED (options/mouse.htm), under "Right mouse button":
#     "Enable click-and-hold context menus -- Displays a context menu with right
#      mouse button click, hold and RELEASE in a viewport."
#     "Context menu delay ___ milliseconds -- Number of milliseconds you must click
#      and hold the right mouse button to display the context menus. Set 0 to make
#      a right-click immediately display the context menu and stop repeating the
#      last command."
#   -> the menu appears on RELEASE, not during the hold. So measuring the elapsed
#      time at release is not an approximation of the reference CAD application, it is what the reference CAD application does.
#      And delay 0 is a documented special case that removes the Enter meaning
#      entirely ("stop repeating the last command").
#
# MEASURED (user_interface/shortcuts.htm, already in `rmb_action`): dragging the
# right button navigates the view.
#
# So: moved -> drag; held past the delay -> menu; otherwise -> Enter.
# ---------------------------------------------------------------------------

#: The right button turned out to be a view drag.
RMB_DRAG = "drag"
#: It turned out to be Enter (accept input / repeat the last command).
RMB_ENTER = "enter"
#: It turned out to be a context menu.
RMB_MENU = "menu"

RMB_OUTCOMES = (RMB_DRAG, RMB_ENTER, RMB_MENU)

#: Default delay before a stationary right-button press opens a context menu (Rust-owned).
DEFAULT_CONTEXT_MENU_DELAY_MS = int(_TABLES["default_context_menu_delay_ms"])

#: OURS. Pointer travel threshold (px) distinguishing click from drag (Rust-owned).
RMB_DRAG_THRESHOLD_PX = float(_TABLES["rmb_drag_threshold_px"])


def rmb_release_action(held_ms, moved_px, delay_ms=None, drag_threshold_px=None):
    """What a right-button press turned out to be, decided at release (Rust)."""
    return _native_nav.rmb_release_action(held_ms, moved_px, delay_ms, drag_threshold_px)


#: The three context menus, MEASURED from user_interface/cad_window.htm:
#: "One of the three context menus appears when you click, hold, and release the
#: right mouse button in a viewport." -- and which one depends on the selection.
MENU_VIEWPORT = "Viewport"
MENU_OBJECT = "Object"
MENU_CONTROL_POINT = "Control Point"

CONTEXT_MENUS = (MENU_VIEWPORT, MENU_OBJECT, MENU_CONTROL_POINT)

#: Each context menu is represented explicitly so unsupported rows can be reported
#: rather than silently skipped.
CONTEXT_MENUS_IMPLEMENTED = CONTEXT_MENUS


# ---------------------------------------------------------------------------
# WHAT IS *IN* THE THREE CONTEXT MENUS
#
# Compatibility labels retain their `&` accelerator marks; :func:`display_label`
# removes those marks for drawing. Unsupported rows remain visible and report that
# they are unavailable instead of silently disappearing.
# ---------------------------------------------------------------------------

#: A separator row. :func:`collapse_separators` removes leading, repeated, and
#: trailing separators because the conditional head can otherwise create runs.
SEPARATOR = None

#: Item actions that are NOT a the reference CAD application command name.
ACTION_REPEAT = "repeat"        #: the `&Repeat X` / `&Enter` slot
ACTION_CUSTOMISE = "customise"  #: `Add items to this menu...` -> an Options page


class ContextItem:
    """One row of a context menu.

    `label` is the reference CAD application's verbatim text, `command` the the reference CAD application command the row runs (or
    None), and `action` marks the two rows that are not commands at all.
    """

    __slots__ = ("label", "command", "action")

    def __init__(self, label, command=None, action=None):
        self.label = label
        self.command = command
        self.action = action

    def __repr__(self):  # pragma: no cover - debugging aid
        return f"ContextItem({self.label!r}, command={self.command!r})"

    def __eq__(self, other):
        return (isinstance(other, ContextItem) and self.label == other.label
                and self.command == other.command and self.action == other.action)


#: Cut/Copy/Paste form the common head of all three menus.
_HEAD_CLIPBOARD = (
    ContextItem("Cu&t", "Cut"),
    ContextItem("&Copy", "CopyToClipboard"),
    ContextItem("&Paste", "Paste"),
)

#: The per-menu tail, in code order. Keyed by the same names as :data:`CONTEXT_MENUS`.
_MENU_TAILS = {
    MENU_VIEWPORT: (
        ContextItem("Sho&w Selected Objects", "ShowSelected"),
        ContextItem("&Unlock Selected Objects", "UnlockSelected"),
        ContextItem("Show &Hidden Points", "ShowPt"),
        ContextItem("Points O&ff", "PointsOff"),
    ),
    MENU_OBJECT: (
        ContextItem("&Hide Objects", "Hide"),
        ContextItem("&Lock Objects", "Lock"),
        ContextItem("C&ontrol Points On", "PointsOn"),
        SEPARATOR,
        # These three entries are restricted to the Object menu.
        ContextItem("Object Propertie&s", "Properties"),
        ContextItem("Object &Information", "What"),
        ContextItem("Object &Material", "MaterialEditor"),
    ),
    MENU_CONTROL_POINT: (
        ContextItem("&Hide Selected Points", "HidePt"),
        ContextItem("Points O&ff", "PointsOff"),
    ),
}

#: Default user-customisable block between the Repeat slot and Cut.
_MENU_USER_BLOCK = {
    MENU_VIEWPORT: (
        ContextItem("Add items to this menu...", action=ACTION_CUSTOMISE),
    ),
    MENU_OBJECT: (
        ContextItem("Add items to this menu...", action=ACTION_CUSTOMISE),
    ),
    MENU_CONTROL_POINT: (
        ContextItem("Select connected points", "SelConnected"),
        ContextItem("Add items to this menu...", action=ACTION_CUSTOMISE),
    ),
}


def display_label(label):
    """the reference CAD application's verbatim label with its `&` accelerator marks removed.

    `&&` is a literal ampersand in a Win32 menu string, so it collapses to one --
    no current label needs that, and getting it wrong later would be invisible.
    """
    if not label:
        return ""
    out = []
    i = 0
    while i < len(label):
        if label[i] == "&":
            if i + 1 < len(label) and label[i + 1] == "&":
                out.append("&")
                i += 2
                continue
            i += 1
            continue
        out.append(label[i])
        i += 1
    return "".join(out)


def collapse_separators(items):
    """`items` with leading, trailing and repeated separators removed.

    Reproduces the reference CAD application's own appender, which refuses to add a separator when the last
    item already is one. Needed rather than decorative: the head's first slot is
    conditional, so real runs of separators occur.
    """
    out = []
    for item in items or ():
        if item is SEPARATOR:
            if not out:
                continue            # nothing to separate yet
            if out[-1] is SEPARATOR:
                continue            # the reference CAD application's early return
            out.append(SEPARATOR)
            continue
        out.append(item)
    while out and out[-1] is SEPARATOR:
        out.pop()
    return tuple(out)


def context_menu_items(kind, last_command=None):
    """The rows of context menu `kind`, in the reference CAD application's own order. () for an unknown kind.

    Structure, all MEASURED as code order in `CAD view::OnContextMenu`:

        Repeat/Enter, separator, [user block], separator, Cut/Copy/Paste,
        separator, [the menu's own items]

    `last_command` fills the first slot: DERIVED that the slot reads `&Enter` with
    nothing to repeat and `&Repeat <name>` otherwise -- the two localised strings
    (0x180912F2D, 0x1809131B1) share one buffer and only one can be shown, but the
    predicate that chooses between them was not pinned, so this is flagged.
    """
    if kind not in CONTEXT_MENUS:
        return ()
    if last_command:
        head = ContextItem(f"&Repeat {last_command}", action=ACTION_REPEAT)
    else:
        head = ContextItem("&Enter", action=ACTION_REPEAT)
    items = ((head, SEPARATOR)
             + tuple(_MENU_USER_BLOCK.get(kind, ())) + (SEPARATOR,)
             + _HEAD_CLIPBOARD + (SEPARATOR,)
             + tuple(_MENU_TAILS.get(kind, ())))
    return collapse_separators(items)


def context_menu_commands(kind):
    """Every the reference CAD application command name menu `kind` can run, deduplicated, in order.

    For the audit that checks each row either runs or reports -- it must never be
    possible to add a row whose command nobody has checked for.
    """
    seen = []
    for item in context_menu_items(kind, last_command="X"):
        if item is SEPARATOR or not item.command:
            continue
        if item.command not in seen:
            seen.append(item.command)
    return tuple(seen)


def context_menu_for(has_selection=False, has_control_points=False):
    """Which of the three context menus a right-click should raise.

    MEASURED (user_interface/cad_window.htm):
        "When nothing is in selection, the Viewport Context Menu appears."
        "When objects are in selection, the Object Context Menu appears."
        "When control points are in selection, the Control Point Context menu
         appears."

    Control points win over objects: an object with its points on is still
    selected, so testing the object first would never reach the grip menu.
    """
    if has_control_points:
        return MENU_CONTROL_POINT
    if has_selection:
        return MENU_OBJECT
    return MENU_VIEWPORT


# ---------------------------------------------------------------------------
# THE MIDDLE MOUSE BUTTON  (options/mouse.htm, "Middle mouse button")
#
# the reference CAD application makes MMB configurable, and the page lists FOUR things it can be set to:
#
#   * "Most-recently used commands popup menu -- Pops up two-part menu at the
#      cursor location. You can list your favorite commands in the top section.
#      The bottom section is the list of most recent commands used."
#   * "Popup this Toolbar -- Choose a toolbar or a container to pop up at the
#      cursor location."
#   * "Run this Macro -- Lists a series of commands that run when you click the
#      middle mouse button."
#   * "Manipulate view -- Click and hold to access the default middle button
#      actions: Popup menu, Popup this toolbar, or Run this macro."
#
# Under "Manipulate view" there are three sub-modes, and the help gives the full
# modifier table for each, verbatim:
#
#   "Pan (press Alt or Shift to rotate; press Ctrl to zoom)"
#   "Rotate (press Shift to pan; press Ctrl to zoom)"
#   "Swap pan and zoom (press Ctrl to pan; press Shift to zoom)"
#
#: The compatibility documentation names the available modes but not a factory
#: default, so :data:`DEFAULT_MMB_MODE` is a project choice kept in one place.
# ---------------------------------------------------------------------------

# Derived directly from Rust `narwhal_ui_nav_tables` (single source of truth).
MMB_MODES = tuple(_TABLES["mmb_modes"])
MMB_PAN, MMB_ROTATE, MMB_SWAP, MMB_POPUP_MENU, MMB_POPUP_TOOLBAR, MMB_MACRO = MMB_MODES
MMB_VIEW_MODES = tuple(_TABLES["mmb_view_modes"])
MMB_NOT_IMPLEMENTED = tuple(_TABLES["mmb_not_implemented"])
DEFAULT_MMB_MODE = _TABLES["default_mmb_mode"]
CTRL_MMB_IS_ZOOM_IN_BOTH_DEFAULTS = True


def mmb_action(mode=DEFAULT_MMB_MODE, ctrl: bool = False,
               shift: bool = False, alt: bool = False):
    """What an MMB drag does, for `mode` and the held modifiers (Rust)."""
    return _native_nav.mmb_action(mode, ctrl=ctrl, shift=shift, alt=alt)


def mmb_message(mode):
    """What to tell the user when `mode` is one we cannot honour, else None (Rust)."""
    return _native_nav.mmb_message(mode)


def scroll_action(ctrl: bool = False, shift: bool = False, alt: bool = False):
    """What the wheel does: Alt+scroll dollies, everything else zooms (Rust)."""
    return _native_nav.scroll_action(ctrl=ctrl, shift=shift, alt=alt)


# Derived directly from Rust `narwhal_ui_nav_tables` (single source of truth).
RMB_COMPETITORS = tuple(tuple(row) for row in _TABLES["rmb_competitors"])
RMB_COMPETITOR_KEYMAPS = tuple(dict.fromkeys(k[0] for k in RMB_COMPETITORS))


def is_rmb_competitor(keymap_name: str, idname: str) -> bool:
    """True if this keymap item must be disabled for navigation to work (Rust)."""
    return _native_nav.is_rmb_competitor(keymap_name, idname)
