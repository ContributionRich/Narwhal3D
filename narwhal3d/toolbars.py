"""Narwhal 3D's temporary toolbar model.

The module is intentionally pure: it exposes toolbar buttons and layout geometry
without importing the host UI. Content and bundled icon names live in
:mod:`toolbar_data`; renderers consume the stable :class:`Button` API below.
"""
from __future__ import annotations

import os

from . import flyout_icon_data
from . import native_ui_content
from . import native_toolbars as _native
from . import toolbar_data
from . import toolbar_macro_data
from . import ui_icon_data

ICON_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "icons")
V4_ICON_NAMES = frozenset({
    "v4-panel-properties.png", "v4-panel-display.png",
    "v4-panel-ai-assistant.png", "v4-viewport-maximize.png",
    "v4-viewport-restore.png",
})


_TAB_META = None


def _tab_meta():
    global _TAB_META
    if _TAB_META is None:
        _TAB_META = _native.query(7)
    return _TAB_META


def container_name():
    """Return the name of this project's toolbar container."""
    return _tab_meta()["container"]


def tab_names():
    """Return the original category names in display order."""
    return tuple(_tab_meta()["tab_names"])


def default_tab():
    """Return the first category, or ``None`` when no categories exist."""
    return _tab_meta()["default_tab"]


# Project-owned display metrics. Values remain compatible with the current host UI.
TAB_ROW_H = 18.0
TAB_PAD_X = 10.0
TAB_FONT_SIZE = 12.0


def tab_row_boxes(names, text_widths, width, pad_x=None):
    """Return fitted ``(name, x0, x1)`` tab boxes from left to right."""
    return _native.tab_row_boxes(names, text_widths, width, TAB_PAD_X if pad_x is None else pad_x)


def tabs_hidden(names, boxes):
    """Return the number of category tabs that did not fit."""
    return max(0, len(names or ()) - len(boxes or ()))


def hit_tab_row(x, y, boxes, row_top, row_h=None):
    """Return the tab name at a point, using half-open horizontal boxes."""
    return _native.hit_tab_row(x, y, boxes, row_top, TAB_ROW_H if row_h is None else row_h)


class Button:
    """One toolbar button using the API consumed by the host UI.

    ``left`` and ``right`` are lowercase command keys. ``link`` names an optional
    category flyout. Availability flags describe the supplied command registry;
    unavailable actions remain representable and identify themselves on hover.
    """

    __slots__ = ("text", "tooltip", "left", "right", "right_tooltip", "icon",
                 "link", "enabled", "right_enabled", "preset", "macros")

    def __init__(self, text, tooltip, left, right, right_tooltip, icon,
                 enabled, right_enabled, link=None, preset=(), macros=(None, None)):
        self.macros = tuple(macros or (None, None))
        self.text = text
        self.tooltip = tooltip
        self.left = left
        self.right = right
        self.right_tooltip = right_tooltip
        self.icon = icon
        self.link = link or None
        self.enabled = bool(enabled)
        self.right_enabled = bool(right_enabled)
        self.preset = tuple(preset or ())

    @property
    def label(self):
        """Return non-empty fallback text for renderers without an icon."""
        return self.text or self.tooltip or (self.left or "?")

    @property
    def is_separator(self):
        """Return whether this record is an intentional toolbar spacer."""
        return not any((self.text, self.tooltip, self.left, self.right, self.icon, self.link))

    def hover_text(self):
        """Identify the primary action and any alternate right-click action."""
        return _native.query(
            5,
            text=self.text or "",
            tooltip=self.tooltip or "",
            left=self.left,
            right=self.right,
            right_tooltip=self.right_tooltip or "",
            enabled=self.enabled,
            right_enabled=self.right_enabled,
        )["hover"]

    def __repr__(self):  # pragma: no cover - debugging aid
        mark = "" if self.enabled else " (disabled)"
        return f"Button({self.label!r}{mark})"


def _macros_for(record):
    key = (record.get("text") or "", record.get("command"), record.get("right_command"))
    return toolbar_macro_data.MACROS.get(key) or (None, None)


def _tokenize_macro(macro):
    if not macro:
        return None
    try:
        from . import macro as _macro
        return _macro.tokenize(macro)
    except Exception:  # noqa: BLE001 -- an unreadable macro is treated as absent
        return None


def macro_lines(macro, command):
    """Command-line answers a button macro gives after starting ``command``."""
    if not macro or not command:
        return None
    steps = _tokenize_macro(macro)
    if steps is None:
        return None
    res = _native.query(4, steps=steps, command=command)
    return None if res is None else (res["answers"], bool(res["rest"]))


def _button(record, implemented):
    left = record.get("command")
    right = record.get("right_command")
    return Button(
        record.get("text") or "",
        record.get("tooltip") or "",
        left,
        right,
        record.get("right_tooltip") or "",
        record.get("icon"),
        bool(left and left in implemented and record.get("available", True)),
        bool(right and right in implemented),
        record.get("link"),
        record.get("preset") or (),
        _macros_for(record),
    )


def _presented_buttons(category, records, implemented):
    """Apply approved art to visible slots without changing authored action data."""
    buttons = []
    index = 0
    for record in records:
        button = _button(record, implemented)
        if not button.is_separator:
            visual = ui_icon_data.presentation(category, index, record)
            if visual is not None:
                button.text, button.icon = visual
            index += 1
        buttons.append(button)
    return buttons


def tab_rows(name, implemented):
    """Return buttons for one category, or ``[]`` for an unknown category."""
    tab = next((t for t in toolbar_data.TABS if t["name"] == name), None)
    if tab is None:
        return []
    implemented = set(implemented or ())
    return _presented_buttons(name if name != "Standard" else None, tab["buttons"], implemented)


def icon_path(icon):
    """Resolve a bundled Narwhal icon, rejecting unknown or unsafe names.

    Resolution is restricted to the explicit toolbar/v4/v4.4 allowlists and to real files
    whose resolved location remains inside :data:`ICON_DIR`. Missing files return
    ``None`` so a renderer can safely use button text instead.
    """
    if not isinstance(icon, str) or (
                icon not in toolbar_data.ICON_NAMES and icon not in V4_ICON_NAMES
                                and icon not in ui_icon_data.PNG_NAMES):
        return None
    if icon != os.path.basename(icon):
        return None
    root = os.path.realpath(ICON_DIR)
    path = os.path.realpath(os.path.join(root, icon))
    try:
        if os.path.commonpath((root, path)) != root:
            return None
    except ValueError:
        return None
    return path if os.path.isfile(path) else None


def icons_available():
    """Return whether every icon declared by the toolbar is bundled and safe."""
    return bool(toolbar_data.ICON_NAMES) and all(
        icon_path(name) is not None
                for name in toolbar_data.ICON_NAMES | ui_icon_data.PNG_NAMES)


def coverage(implemented):
    """Return ``(enabled, total)`` primary actions across all category tabs."""
    res = _native.query(8, implemented=sorted(implemented or ()))
    return int(res["enabled"]), int(res["total"])


# Fixed-size, responsive favorites grid. These values are original UI choices.
SIDEBAR_COLUMNS = 4
SIDEBAR_ICON = 24
SIDEBAR_PAD = 2.0
SIDEBAR_CELL = SIDEBAR_ICON + SIDEBAR_PAD * 2
SIDEBAR_MARK = 5.0
SIDEBAR_FLYOUT_HOT = 12.0
SIDEBAR_TOOLTIP_PAD = 5.0
SIDEBAR_TOOLTIP_GAP = 4.0
SIDEBAR_TOOLTIP_LINE = 14.0
SIDEBAR_TOOLTIP_FONT = 11.0
FLYOUT_COLUMNS = 5
FLYOUT_CELL = 32.0
FLYOUT_ICON = 22.0
FLYOUT_GAP = 2.0
FLYOUT_MARGIN = 4.0
FLYOUT_TITLE_H = 14.0
FLYOUT_OVERLAP = 0.0


def sidebar_name():
    """Return the project's favorites-toolbar name."""
    sidebar = getattr(toolbar_data, "SIDEBAR", None)
    return (sidebar or {}).get("name")


def sidebar_buttons(implemented=None):
    """Return favorites as :class:`Button` records."""
    sidebar = getattr(toolbar_data, "SIDEBAR", None)
    if not sidebar:
        return []
    implemented = set(implemented or ())
    return _presented_buttons("Standard", sidebar.get("buttons") or (), implemented)


def sidebar_flyout_rows(button, implemented=None):
    """Return distinct actions in the category linked by ``button``."""
    name = getattr(button, "link", None)
    records = getattr(toolbar_data, "FLYOUTS", {}).get(name) if name else None
    if records is None:
        return []
    implemented = set(implemented or ())
    records = [dict(record) for record in records]
    for record in records:
        icon = flyout_icon_data.icon_for(name, record.get("text") or "")
        if icon:
            record["icon"] = icon
    if name == "Circle":
        presets = {
            "Circle: center, radius": (),
            "Circle: diameter": ("Radius/Diameter=Diameter",),
            "Circle: 3 points": ("3Point",),
            "Circle: tangent, tangent, radius": ("Tangent",),
            "Circle tangent to 3 curves": ("Tangent",),
        }
        routed = []
        for record in records:
            text = record.get("text") or ""
            if text in presets:
                record["preset"] = presets[text]
            else:
                record["available"] = False
                record["preset"] = ()
            routed.append(record)
        records = routed
    return [_button(record, implemented) for record in records]


def _activation(button, right):
    if button is None:
        return (), False
    macro = button.macros[1 if right else 0]
    steps = _tokenize_macro(macro) if (right or not button.preset) else None
    res = _native.query(
        6, left=button.left, right=button.right,
        preset=list(button.preset), steps=steps, right_click=bool(right),
    )
    return tuple(res["lines"]), bool(res["has_rest"])


def activation_lines(button, right=False):
    """Command-line tokens for one toolbar activation, preserving flyout presets."""
    return _activation(button, right)[0]


def activation_has_rest(button, right=False):
    """True when the button's macro continues after a Pause."""
    return _activation(button, right)[1]


def button_key(button):
    """Return the stable fields identifying a button across sidebar redraws."""
    if button is None:
        return None
    return (button.left, button.right, button.link, button.icon,
            button.text, button.tooltip, button.preset)


def sidebar_button_index(buttons, target, preferred=None):
    """Resolve a retained button after redraw rebuilt equivalent button objects."""
    wanted = button_key(target)
    if wanted is None:
        return None
    if preferred is not None:
        index = int(preferred)
        if 0 <= index < len(buttons or ()) and button_key(buttons[index]) == wanted:
            return index
    for index, button in enumerate(buttons or ()):
        if button_key(button) == wanted:
            return index
    return None


def sidebar_tooltip_lines(button, part="command", command_name=None):
    """HTMLv7 descriptions: primary, alternate action, then actual flyout link.

    ``part`` is retained for API compatibility; the whole cell shows full help.
    ``command_name`` is only a primary fallback, never an authored-text override.
    MEASURED: tmp/v7_app.js toolTip; command-only fallbacks are OURS.
    """
    if button is None:
        return ()
    lines = []
    primary = button.tooltip or button.text or command_name or button.left
    if primary:
        lines.append(str(primary) + ("" if button.enabled else " - not implemented yet"))
    alternate = button.right_tooltip or button.right
    if alternate:
        lines.append(f"right-click: {alternate}" +
                     ("" if button.right_enabled else " - not implemented yet"))
    if button.link:
        lines.append(f"◢ opens the {button.link} toolbar")
    return tuple(lines)


def hover_weight(elapsed, duration=.12):
    """Clamped background-transition progress; not a tooltip visibility delay.

    MEASURED: HTMLv7 uses background .12s ease. OURS: a small cubic ease-out
    approximation, not an exact CSS Bezier solver. Host UI animation glue stays
    in Python; interpolate from the current weight to 1 (enter) or 0 (leave).
    Nonpositive duration completes immediately, including at elapsed zero.
    """
    if duration <= 0:
        return 1.0
    t = min(1.0, max(0.0, float(elapsed) / duration))
    return 1.0 - (1.0 - t) ** 3


def tooltip_box_at(pointer, widths, linecount, windowsize, scale=1.0):
    """Pointer-anchored ``(x0, y0, x1, y1)`` tooltip box, or None without lines.

    Physical pixels, bottom-left origin; the measured offsets and clamping live in
    ui_core (`sidebar_layout::tooltip_box_at`).
    """
    box = native_ui_content.sidebar_layout(
        0, pointer=None if pointer is None else [pointer[0], pointer[1]],
        widths=list(widths or ()), linecount=int(linecount),
        window=[windowsize[0], windowsize[1]], scale=scale)
    return None if box is None else tuple(box)


def sidebar_tooltip_layout(cell, text_width, window_width, window_height,
                           gap=None, pad=None, line_height=None):
    """A compact tooltip box beside ``cell``, clamped to the application window."""
    if cell is None:
        return None
    return tuple(native_ui_content.sidebar_layout(
        1, cell=list(cell), text_width=text_width, window=[window_width, window_height],
        gap=SIDEBAR_TOOLTIP_GAP if gap is None else gap,
        pad=SIDEBAR_TOOLTIP_PAD if pad is None else pad,
        line_height=SIDEBAR_TOOLTIP_LINE if line_height is None else line_height))


def flyout_icon_groups(buttons, columns=FLYOUT_COLUMNS):
    """Split flyout buttons into separator-preserving rows of icon cells.

    The return shape is ``groups -> rows -> buttons``. Empty separator runs are
    discarded, and every non-empty row contains at most ``columns`` buttons.
    """
    columns = max(1, int(columns))
    groups = []
    group = []

    def finish_group():
        if not group:
            return
        groups.append(tuple(tuple(group[i:i + columns])
                            for i in range(0, len(group), columns)))
        group.clear()

    for button in buttons or ():
        if button.is_separator:
            finish_group()
        else:
            group.append(button)
    finish_group()
    return tuple(groups)


def flyout_icon_buttons(buttons):
    """Return drawable flyout actions in order, omitting separator records."""
    return tuple(button for button in (buttons or ()) if not button.is_separator)


def flyout_popup_layout(anchor_x, anchor_y, buttons, window_width, window_height,
                        columns=None, cell=None):
    """Lay out the light floating icon toolbar in window coordinates (ui_core)."""
    items = flyout_icon_buttons(buttons)
    layout = native_ui_content.sidebar_layout(
        2, anchor=[anchor_x, anchor_y], count=len(items), window=[window_width, window_height],
        columns=int(FLYOUT_COLUMNS if columns is None else columns),
        cell=FLYOUT_CELL if cell is None else cell, gap=FLYOUT_GAP, margin=FLYOUT_MARGIN,
        title_h=FLYOUT_TITLE_H, overlap=FLYOUT_OVERLAP)
    return {"panel": tuple(layout["panel"]), "title": tuple(layout["title"]),
            "cells": tuple(map(tuple, layout["cells"])), "buttons": items}


def hit_flyout(x, y, cells):
    """Return a floating-toolbar icon index at a window point, or ``None``."""
    return hit_sidebar(x, y, cells)


def sidebar_columns(width, cell=None):
    """Return the number of fixed-size columns that fit, with a minimum of one."""
    return native_ui_content.sidebar_layout(
        3, width=width, cell=SIDEBAR_CELL if cell is None else cell)


def sidebar_grid_x(width, columns, cell=None):
    """Return the left edge that centers the favorites grid."""
    return native_ui_content.sidebar_layout(
        4, width=width, columns=int(columns), cell=SIDEBAR_CELL if cell is None else cell)


def sidebar_rows(n_buttons, columns=SIDEBAR_COLUMNS):
    """Return the number of rows needed for ``n_buttons``."""
    return native_ui_content.sidebar_layout(5, n=int(n_buttons), columns=int(columns))


def sidebar_height(n_buttons, columns=SIDEBAR_COLUMNS, cell=None):
    """Return the favorites grid height in pixels."""
    return native_ui_content.sidebar_layout(
        6, n=int(n_buttons), columns=int(columns), cell=SIDEBAR_CELL if cell is None else cell)


def sidebar_cells(n_buttons, x0, y_top, columns=SIDEBAR_COLUMNS, cell=None):
    """Return indexed boxes filled left-to-right and then downward."""
    return [tuple(c) for c in native_ui_content.sidebar_layout(
        7, n=int(n_buttons), x0=x0, y_top=y_top, columns=int(columns),
        cell=SIDEBAR_CELL if cell is None else cell)]


def _corner(pad, mark, hot):
    return {"pad": SIDEBAR_PAD if pad is None else pad,
            "mark": SIDEBAR_MARK if mark is None else mark,
            "hot": SIDEBAR_FLYOUT_HOT if hot is None else hot}


def sidebar_flyout_box(cell, pad=None, mark=None, hot=None):
    """Return the bottom-right hit box for a linked-category marker."""
    if cell is None:
        return None
    return tuple(native_ui_content.sidebar_layout(8, cell=list(cell), **_corner(pad, mark, hot)))


def sidebar_action_at(x, y, cells, buttons, pad=None, mark=None, hot=None):
    """Return ``(button_index, 'flyout'|'command')`` at a point."""
    action = native_ui_content.sidebar_layout(
        9, x=x, y=y, cells=[list(c) for c in cells or ()],
        links=[bool(getattr(b, "link", None)) for b in buttons or ()],
        **_corner(pad, mark, hot))
    return None if action is None else tuple(action)


def hit_sidebar(x, y, cells):
    """Return the index of the half-open favorites cell at a point."""
    return native_ui_content.sidebar_layout(10, x=x, y=y, cells=[list(c) for c in cells or ()])


CATEGORY_ICON = 26.0
CATEGORY_LABEL_FONT = 11.0
CONTEXT_COLUMNS = 3
CONTEXT_HEADER_H = 30.0
CONTEXT_MIN_CELL = 26.0


def category_icon(name):
    """The bundled icon for a category, or None."""
    return _native.query(3, name=name or "")["icon"]


def context_buttons(category, implemented=None):
    """The tools the left panel shows for `category` (separators removed)."""
    if category == "Standard":
        return sidebar_buttons(implemented)
    return [button for button in tab_rows(category, implemented) if not button.is_separator]


def category_boxes(names, width, button_w, gap=2.0, x0=0.0):
    """Fixed-width ``(name, x0, x1)`` category buttons left to right."""
    return _native.category_boxes(names, width, button_w, gap=gap, x0=x0)


def context_grid(n_buttons, width, height, cell, columns=CONTEXT_COLUMNS,
                 min_cell=CONTEXT_MIN_CELL):
    """``(cell, shown)`` for the contextual grid."""
    res = _native.query(
        1, n_buttons=int(n_buttons), width=_native._finite(width, "width"),
        height=_native._finite(height, "height"), cell=_native._finite(cell, "cell"),
        columns=int(columns), min_cell=_native._finite(min_cell, "min_cell"),
    )
    return float(res["cell"]), int(res["shown"])


def bounded_scroll_offset(offset, content_extent, viewport_extent):
    """Return ``(offset, max_offset)`` in pixels, clamping stale resize/filter state."""
    res = _native.query(
        0, offset=_native._finite(offset, "offset"),
        content_extent=_native._finite(content_extent, "content_extent"),
        viewport_extent=_native._finite(viewport_extent, "viewport_extent"),
    )
    return float(res["offset"]), float(res["max_offset"])


def scroll_cells(viewport, cells):
    """Record visible indexed draw boxes and their half-open hit intersections."""
    return _native.scroll_cells(viewport, cells)


def hit_scroll(x, y, layout):
    """Original item index under the point, using the layout's recorded hit boxes."""
    return _native.hit_scroll(x, y, layout)


def category_scroll_layout(names, viewport, offset=0.0, *, button_w=80.0,
                           gap=3.0, pad=7.0):
    """Horizontal category strip; fixed-width buttons, padding on all sides."""
    return _native.category_scroll_layout(names, viewport, offset, button_w=button_w, gap=gap, pad=pad)


def context_scroll_layout(n_buttons, viewport, offset=0.0, *, cell=35.0,
                          columns=3, gap=3.0, pad=4.0, x_offset=0.0):
    """Fixed-cell context grid, three columns, scrolling top-to-bottom."""
    return _native.context_scroll_layout(
        n_buttons, viewport, offset, cell=cell, columns=columns, gap=gap, pad=pad, x_offset=x_offset,
    )


def scroll_indicator(layout, width=6.0, inset=2.0, minimum=24.0):
    """Track/thumb boxes for a vertical overflowing tool viewport, in its coordinates."""
    if not layout or layout.get("max_offset", 0) <= 0:
        return None
    res = _native.query(
        2, viewport=[_native._finite(v) for v in layout["viewport"]],
        offset=_native._finite(layout["offset"], "offset"),
        max_offset=_native._finite(layout["max_offset"], "max_offset"),
        content_extent=_native._finite(layout["content_extent"], "content_extent"),
        width=_native._finite(width, "width"), inset=_native._finite(inset, "inset"),
        minimum=_native._finite(minimum, "minimum"),
    )
    if res is None:
        return None
    return {"track": tuple(res["track"]), "thumb": tuple(res["thumb"]), "travel": float(res["travel"])}


def context_scroll_action_at(x, y, layout, buttons, pad=None, mark=None, hot=None):
    """Clipped picking with flyout corners anchored to the FULL fixed-size cells."""
    return _native.context_scroll_action_at(
        x, y, layout, buttons,
        pad=SIDEBAR_PAD if pad is None else pad,
        mark=SIDEBAR_MARK if mark is None else mark,
        hot=SIDEBAR_FLYOUT_HOT if hot is None else hot,
    )
