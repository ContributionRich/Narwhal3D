"""Pure layout and content model for Narwhal 3D's right dock.

The dock has six working panels—Layers, Properties, Display, Bug Report, Library, and AI
Assistant—in a fixed vertical tab strip. Sizes and colors are project UI constants. The panel body
uses all remaining live width so resizing the dock expands useful content rather than
scaling icons. Unsupported controls are omitted instead of being drawn as dead chrome.
"""

from . import native_layers_panel as _layers_panel
from . import toolbars
from .object_properties import (
    ObjectProperties, aggregate, aggregate_capabilities, MIXED, UNAVAILABLE,
)


def _display_value(aggregate_value):
    return ("varies" if aggregate_value.state == MIXED else
            "unavailable" if aggregate_value.state == UNAVAILABLE else
            aggregate_value.value)


def property_rows(selection):
    """Return CAD-style Object Properties rows for zero or more objects.

    This is deliberately a pure view adapter: it only aggregates supplied
    :class:`ObjectProperties` values.  Unsupported/non-persistent fields are
    omitted rather than presented as editable document state.
    """
    selection = tuple(selection)
    if not selection:
        return [("", "No object selected")]
    rows = []
    if len(selection) > 1:
        rows.append(("Selected", f"{len(selection)} objects"))
    values = aggregate(selection)
    caps = aggregate_capabilities(selection)
    ordered = (
        ("Type", "type"), ("Name", "name"), ("Layer", "layer"),
        ("Display Color source", "display_color_source"),
        ("Display Color", "display_color"),
        ("Linetype", "linetype"), ("Linetype source", "linetype_source"),
        ("Linetype scale", "linetype_scale"),
        ("Print source", "print_color_source"),
        ("Print width source", "print_width_source"),
        ("Print color", "print_color"),
        ("Print width", "print_width"), ("No print", "no_print"),
    )
    for label, field_name in ordered:
        # A field can be inspected in an adapter but still not be persistent;
        # do not make that look like a document property we can edit/save.
        if not caps[field_name].available and not caps[field_name].persistent:
            continue
        rows.append((label, _display_value(values[field_name])))
    return rows


# Descriptive alias for callers and focused tests.
format_property_rows = property_rows


#: Default band width in project logical pixels. UI design: a 280 px inspector made
#: of a 72 px tab rail and the panel body.
BAND_W = 280

#: Width of the vertical tab rail down the band's LEFT edge (icon over label).
TAB_STRIP_W = 72

#: Vertical distance between tab tops (the design's 63 px minimum tab height).
TAB_PITCH = 63

#: Fixed tab icon edge length; dock resizing does not scale bitmap artwork.
TAB_ICON = 20

#: Tab label size, and where the label baseline sits above the tab's bottom.
TAB_LABEL_FONT = 11.0

#: The panel's own title row ("Layers") above its body.
PANEL_TITLE_H = 34
TAB_LABEL_INSET = 6

#: Height of the optional caption row.
TITLE_H = 21


class Tab:
    """One tab of the Right Container.

    `built` is the honest flag: False means the panel's BODY is not implemented,
    and the draw says so rather than showing empty chrome that reads as a panel
    with nothing in it.
    """

    __slots__ = ("name", "icon", "built", "reason")

    def __init__(self, name, icon, built=False, reason=""):
        self.name = name
        self.icon = icon
        self.built = bool(built)
        self.reason = reason

    def __repr__(self):  # pragma: no cover - debugging aid
        return f"Tab({self.name!r}, built={self.built})"


from . import ui_icon_data


#: Working panels in product order, using the approved v4.4 tab artwork.
TABS = (
    Tab("Layers", ui_icon_data.INSPECTOR_ICONS["Layers"], built=True, reason=""),
    Tab("Properties", ui_icon_data.INSPECTOR_ICONS["Properties"], built=True, reason=""),
    Tab("Display", ui_icon_data.INSPECTOR_ICONS["Display"], built=True, reason=""),
    Tab("Bug Report", ui_icon_data.INSPECTOR_ICONS["Bug Report"], built=True, reason=""),
    Tab("Library", ui_icon_data.INSPECTOR_ICONS["Library"], built=True, reason=""),
    Tab("AI Assistant", ui_icon_data.INSPECTOR_ICONS["AI Assistant"], built=True, reason=""),
)

#: Layers is the default working panel.
DEFAULT_TAB = 0


def tab_names():
    """Return right-dock tab names in product order."""
    return tuple(t.name for t in TABS)


def layout(width, height, title_h=None):
    """Lay the band out in REGION coordinates (origin bottom-left, y upward).

    Returns a dict of boxes, each ``(x0, y0, x1, y1)``:

    ``title``
        the caption row, full width, along the top. ZERO-HEIGHT when the host
        already provides one -- see `title_h` below.
    ``strip``
        the vertical tab rail, down the LEFT edge, below the title (UI design).
    ``tabs``
        one box per :data:`TABS` entry, TOP-DOWN inside ``strip``. Shorter than
        ``TABS`` if the band is too short to hold them all -- the band is painted
        at whatever height Blender gave it, so this cannot assume there is room.
    ``body``
        everything left for the active panel's content.

    `title_h` defaults to the Verified the reference CAD application caption height, but the drawing site
    passes **0**: our band is hosted in a Blender ``INFO`` area, whose own header
    region already sits above the WINDOW region we paint and already carries the
    caption (the left dock band does the same). Drawing a second one inside the
    window would stack two caption rows. The measured number is kept because it is
    the fact, and because a future host without a header would need it.

    Blender's region coordinates put y=0 at the BOTTOM, while every number this
    module measured is a distance DOWN from the top, so the conversion happens
    here, once, instead of at each drawing site.
    """
    title_h = TITLE_H if title_h is None else title_h   # read now: uiscale may have rescaled it
    width = max(0, int(width))
    height = max(0, int(height))
    title_h = max(0, min(int(title_h), height))
    top = height
    title = (0, top - title_h, width, top)

    strip_x1 = min(width, TAB_STRIP_W)
    strip_top = top - title_h
    strip = (0, 0, strip_x1, strip_top)

    tabs = []
    for i in range(len(TABS)):
        y1 = strip_top - i * TAB_PITCH
        y0 = y1 - TAB_PITCH
        if y0 < 0:
            break
        tabs.append((0, y0, strip_x1, y1))

    body = (strip_x1, 0, width, strip_top)
    return {"title": title, "strip": strip, "tabs": tabs, "body": body}


def hit_tab(x, y, tabs):
    """Index of the tab box containing ``(x, y)``, or None.

    ``tabs`` is :func:`layout`'s ``tabs`` list in the SAME coordinate space as
    ``x``/``y``. Kept separate from `layout` so the click path tests against the
    boxes the draw recorded, which is the rule the command bar's option boxes and
    the sidebar's cells both follow -- hit-testing recomputed geometry has twice
    let dead chrome stay green in this project.
    """
    for i, (x0, y0, x1, y1) in enumerate(tabs):
        if x0 <= x < x1 and y0 <= y < y1:
            return i
    return None


def icon_box(tab_box, size=None):
    """The square an icon occupies: centred across the tab, above its label."""
    size = TAB_ICON if size is None else size   # read now: uiscale may have rescaled it
    x0, y0, x1, y1 = tab_box
    cx = (x0 + x1) * 0.5
    cy = y0 + (y1 - y0) * 0.7
    half = size * 0.5
    return (cx - half, cy - half, cx + half, cy + half)


# ---------------------------------------------------------------------------
# THE LAYERS PANEL'S LIST
#
# Fixed logical-pixel dimensions keep the compact state columns aligned while the
# layer-name column takes any extra dock width.
#
# The list and its header are real and interactive. The panel's measured SEARCH BOX
# and two 16 px toolbar rows (23 px tall; 11 buttons at a 22 px pitch) are deliberately
# omitted: drawing a search field that cannot accept input or buttons that do nothing
# would falsely present unsupported controls as implemented.
# ---------------------------------------------------------------------------

#: Column header height in logical pixels.
HEADER_H = 24

#: One layer row in logical pixels. UI design: roomy 26 px rows (the reference CAD
#: application's compact list measured 20).
ROW_H = 26

#: Minimum width of the Name column.
NAME_COL_W = BAND_W - TAB_STRIP_W - 5 * 20   # 108: the body less five state columns

#: Width of every compact state column.
NARROW_COL_W = 20

#: UI design order: name, the current-layer tick, colour swatch, visibility (eye), lock
#: and a per-row "more" menu (the layer context menu). Material, which only reported
#: "not implemented", is left to the full Layer Properties.
COLUMNS = ("Name", "Current", "Color", "On", "Lock", "Menu")


def _layers_metrics(count=len(COLUMNS), row_h=None, search_h=None, pad=None):
    return _layers_panel.make_metrics(
        HEADER_H, ROW_H if row_h is None else row_h, NAME_COL_W, NARROW_COL_W,
        SEARCH_H if search_h is None else search_h, SEARCH_PAD if pad is None else pad,
        count,
    )


def name_column_width(width=None, count=len(COLUMNS)):
    """Responsive Name-column width via Rust ui_core."""
    return _layers_panel.name_column_width(width, count, _layers_metrics(count))


def column_x(index, width=None, count=len(COLUMNS)):
    """``(x0, x1)`` of column `index` within the list, 0 = Name."""
    return _layers_panel.column_x(index, width, count, _layers_metrics(count))


def column_dividers(count=len(COLUMNS), width=None):
    """Divider positions via Rust ui_core."""
    return _layers_panel.column_dividers(count, width, _layers_metrics(count))


def list_layout(body, n_rows):
    """Lay the Layers list out inside the panel's `body` box via Rust ui_core."""
    return _layers_panel.list_layout(body, n_rows, _layers_metrics())


def cell(row_box, index):
    """``(x0, y0, x1, y1)`` of one column's cell inside a row box."""
    return _layers_panel.cell(row_box, index, len(COLUMNS), _layers_metrics())


def hit_row(x, y, rows):
    """Index of the row containing ``(x, y)``, or None."""
    return _layers_panel.hit_row(x, y, rows, _layers_metrics())


def hit_column(x, row_box):
    """Index into :data:`COLUMNS` for a point's x within a row, or None."""
    return _layers_panel.hit_column(x, row_box, _layers_metrics())


# The Layers panel's furniture above the list (UI design): "+" and "..." on the title
# row, then a search field that filters the rows.
SEARCH_H = 26
SEARCH_PAD = 6
TITLE_BUTTON = 22


def title_buttons(title_box, size=None, pad=None):
    """``{"new": box, "menu": box}`` right-aligned and centred on the title row."""
    size = TITLE_BUTTON if size is None else size   # read now: uiscale may have rescaled it
    pad = SEARCH_PAD if pad is None else pad
    x0, y0, x1, y1 = title_box
    cy = (y0 + y1) / 2.0
    menu = (x1 - pad - size, cy - size / 2.0, x1 - pad, cy + size / 2.0)
    new = (menu[0] - 2 - size, menu[1], menu[0] - 2, menu[3])
    return {"new": new, "menu": menu}


def layers_layout(body, n_rows, search_h=None, pad=None):
    """Split the Layers body into search field + list via Rust ui_core."""
    return _layers_panel.layers_layout(
        body, n_rows, _layers_metrics(search_h=search_h, pad=pad),
    )


def layers_scroll_layout(body, indices, offset=0.0, *, row_h=None, search_h=None, pad=None):
    """Fixed-row Layers scroll layout via Rust ui_core."""
    return _layers_panel.layers_scroll_layout(
        body, indices, offset, _layers_metrics(row_h=row_h, search_h=search_h, pad=pad),
    )


def layers_scroll_hit(x, y, layout):
    """Return ``(original_layer_index, column_index)`` from recorded row boxes."""
    return _layers_panel.layers_scroll_hit(x, y, layout, _layers_metrics())


def filter_layer_indices(names, query):
    """Indices of `names` containing `query`, case-insensitively via Rust ui_core."""
    return _layers_panel.filter_layer_indices(names, query)


# ---------------------------------------------------------------------------
# DISPLAY PANEL -- common per-viewport mode controls
#
# The panel exposes the existing Active/All scope and Wireframe/Shaded/Rendered
# modes. Its metrics reuse the Layers row rhythm.
# ---------------------------------------------------------------------------
DISPLAY_PAD = 11
DISPLAY_LABEL_H = 28
DISPLAY_ROW_H = 30
DISPLAY_GAP = 6


def display_panel_layout(body, viewport_names=(), mode_names=()):
    """Responsive boxes for Display scope, mode, and viewport rows."""
    bx0, by0, bx1, by1 = body
    x0, x1 = bx0 + DISPLAY_PAD, max(bx0 + DISPLAY_PAD, bx1 - DISPLAY_PAD)
    width = max(0, x1 - x0)
    y = by1 - DISPLAY_PAD
    labels = []

    def label(name):
        nonlocal y
        y0 = max(by0, y - DISPLAY_LABEL_H)
        labels.append((name, x0, y0, x1, y))
        y = y0

    def row(kind, value):
        nonlocal y
        y1_ = y
        y0_ = y1_ - DISPLAY_ROW_H
        if width <= 0 or y0_ < by0:
            return None
        y = y0_ - DISPLAY_GAP
        return (kind, value, x0, y0_, x1, y1_)

    label("Apply to")
    scope = []
    scope_y1 = y
    scope_y0 = scope_y1 - DISPLAY_ROW_H
    if width > DISPLAY_GAP and scope_y0 >= by0:
        mid = x0 + (width - DISPLAY_GAP) * 0.5
        scope = [("scope", "Active", x0, scope_y0, mid, scope_y1),
                 ("scope", "All", mid + DISPLAY_GAP, scope_y0, x1, scope_y1)]
        y = scope_y0 - DISPLAY_GAP

    label("Display mode")
    modes = []
    # Host UI layout: the approved mode buttons wrap rather than clip narrow labels.
    minimum = DISPLAY_ROW_H * (76 / 30)
    columns = max(1, int((width + DISPLAY_GAP) // (minimum + DISPLAY_GAP)))
    columns = min(columns, max(1, len(mode_names)))
    cell_w = max(0, (width - DISPLAY_GAP * (columns - 1)) / columns)
    for start in range(0, len(mode_names), columns):
        row_box = row("mode", "")
        if row_box is None:
            break
        for index, name in enumerate(mode_names[start:start + columns]):
            left = x0 + index * (cell_w + DISPLAY_GAP)
            modes.append(("mode", name, left, row_box[3], left + cell_w, row_box[5]))
    label("Viewports")
    viewports = [box for name in viewport_names
                 if (box := row("viewport", name)) is not None]
    return {"labels": labels, "scope": scope, "modes": modes,
            "viewports": viewports}


def display_panel_hit(x, y, layout):
    """``(kind, value)`` under a point, against the boxes actually drawn."""
    for key in ("scope", "modes", "viewports"):
        for kind, value, x0, y0, x1, y1 in (layout or {}).get(key, ()):
            if x0 <= x < x1 and y0 <= y < y1:
                return kind, value
    return None


def rules():
    """The measured facts this module asserts, for the test suite to pin.

    Same shape as `layers.rules` and `osnap`'s: the numbers live in one place so
    a test cannot drift from the docstring.
    """
    return {
        "band_w": BAND_W,
        "tab_strip_w": TAB_STRIP_W,
        "tab_pitch": TAB_PITCH,
        "tab_icon": TAB_ICON,
        "title_h": TITLE_H,
        "tabs": tab_names(),
        "default_tab": DEFAULT_TAB,
        "dpi_scale_of_screenshot": 1.75,
        "header_h": HEADER_H,
        "row_h": ROW_H,
        "name_col_w": NAME_COL_W,
        "narrow_col_w": NARROW_COL_W,
        "columns": COLUMNS,
        "dividers": tuple(column_dividers()),
    }
