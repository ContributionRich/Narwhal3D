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


# ---------------------------------------------------------------------------
# Band, tab and Display panel boxes: Rust (`native/ui_core/src/ui_right_dock.rs`).
# Python passes the (uiscale-scaled) metrics and rebuilds tuples; a missing or
# mismatched library raises `RightDockNativeError` by name. No Python twin.
# ---------------------------------------------------------------------------
import ctypes as _C

_Box = _C.c_double * 4


class RightDockNativeError(RuntimeError):
    """Native right-dock layout support is missing, incompatible or refused input."""


class _DockIn(_C.Structure):
    _fields_ = [("width", _C.c_double), ("height", _C.c_double), ("title_h", _C.c_double),
                ("strip_w", _C.c_double), ("pitch", _C.c_double),
                ("tab_count", _C.c_uint32), ("reserved", _C.c_uint32)]


class _DockOut(_C.Structure):
    _fields_ = [("title", _Box), ("strip", _Box), ("body", _Box), ("tab_count", _C.c_uint32),
                ("reserved", _C.c_uint32), ("tabs", _Box * 16)]


class _DisplayIn(_C.Structure):
    _fields_ = [("body", _Box), ("pad", _C.c_double), ("label_h", _C.c_double),
                ("row_h", _C.c_double), ("gap", _C.c_double),
                ("viewport_count", _C.c_uint32), ("mode_count", _C.c_uint32)]


class _DisplayOut(_C.Structure):
    _fields_ = [("labels", _Box * 3), ("scope", _Box * 2), ("scope_count", _C.c_uint32),
                ("mode_count", _C.c_uint32), ("viewport_count", _C.c_uint32),
                ("reserved", _C.c_uint32)]


_bound = None


def _library():
    global _bound
    try:
        from . import native_textfield
        lib = native_textfield.library()
        if _bound is lib:
            return lib
        lib.narwhal_ui_right_dock_abi.restype = _C.c_uint32
        if lib.narwhal_ui_right_dock_abi() != 1:
            raise RightDockNativeError("narwhal_ui_right_dock_abi mismatch")
        lib.narwhal_ui_right_dock_layout.argtypes = [_C.POINTER(_DockIn), _C.POINTER(_DockOut)]
        lib.narwhal_ui_right_dock_layout.restype = _C.c_uint32
        lib.narwhal_ui_right_dock_hit.argtypes = [
            _C.c_double, _C.c_double, _C.POINTER(_C.c_double), _C.c_uint64, _C.c_uint32,
            _C.POINTER(_C.c_int64)]
        lib.narwhal_ui_right_dock_hit.restype = _C.c_uint32
        lib.narwhal_ui_display_panel_layout.argtypes = [
            _C.POINTER(_DisplayIn), _C.POINTER(_DisplayOut), _C.POINTER(_C.c_double),
            _C.POINTER(_C.c_double)]
        lib.narwhal_ui_display_panel_layout.restype = _C.c_uint32
    except RightDockNativeError:
        raise
    except Exception as exc:  # noqa: BLE001 -- refused by name
        raise RightDockNativeError(f"native right-dock layout unavailable: {exc}") from exc
    _bound = lib
    return lib


def _num(v):
    """Whole numbers come back as ints, as the retired Python produced them."""
    return int(v) if float(v).is_integer() else float(v)


def _tup(box):
    return tuple(_num(v) for v in box)


def box_hit(x, y, boxes, closed=False):
    """Index of the first ``(x0, y0, x1, y1)`` box containing the point, or None.

    Half-open (``x0 <= x < x1``) unless `closed`, which includes the far edges.
    """
    boxes = list(boxes)
    flat = (_C.c_double * (4 * len(boxes)))(*(float(v) for b in boxes for v in b))
    index = _C.c_int64(-1)
    status = _library().narwhal_ui_right_dock_hit(float(x), float(y), flat, len(boxes),
                                                   1 if closed else 0, _C.byref(index))
    if status != 0 or not -1 <= index.value < len(boxes):
        raise RightDockNativeError(f"narwhal_ui_right_dock_hit refused (status={status})")
    return None if index.value < 0 else index.value


def layout(width, height, title_h=None):
    """The band's boxes in REGION coordinates (origin bottom-left, y up).

    ``title`` (zero-height when the host header carries the caption: the drawing
    site passes ``title_h=0``), ``strip`` (the tab rail down the left edge), ``tabs``
    (one box per :data:`TABS` entry that fits, top-down) and ``body``. Each box is
    ``(x0, y0, x1, y1)``.
    """
    title_h = TITLE_H if title_h is None else title_h   # read now: uiscale may have rescaled it
    data = _DockIn(width=float(width), height=float(height), title_h=float(title_h),
                   strip_w=float(TAB_STRIP_W), pitch=float(TAB_PITCH), tab_count=len(TABS))
    out = _DockOut()
    status = _library().narwhal_ui_right_dock_layout(data, out)
    if status != 0 or out.tab_count > len(TABS):
        raise RightDockNativeError(f"narwhal_ui_right_dock_layout refused (status={status})")
    return {"title": _tup(out.title), "strip": _tup(out.strip),
            "tabs": [_tup(out.tabs[i]) for i in range(out.tab_count)], "body": _tup(out.body)}


def hit_tab(x, y, tabs):
    """Index of the tab box containing ``(x, y)``, or None, against the boxes the
    draw recorded (never recomputed geometry)."""
    return box_hit(x, y, tabs)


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
    """Responsive boxes for the Display scope, mode and viewport rows."""
    viewport_names, mode_names = tuple(viewport_names), tuple(mode_names)
    data = _DisplayIn(body=_Box(*(float(v) for v in body)), pad=float(DISPLAY_PAD),
                      label_h=float(DISPLAY_LABEL_H), row_h=float(DISPLAY_ROW_H),
                      gap=float(DISPLAY_GAP), viewport_count=len(viewport_names),
                      mode_count=len(mode_names))
    out = _DisplayOut()
    modes = (_C.c_double * max(1, 4 * len(mode_names)))()
    views = (_C.c_double * max(1, 4 * len(viewport_names)))()
    status = _library().narwhal_ui_display_panel_layout(data, out, modes, views)
    if (status != 0 or out.scope_count > 2 or out.mode_count > len(mode_names)
            or out.viewport_count > len(viewport_names)):
        raise RightDockNativeError(f"narwhal_ui_display_panel_layout refused (status={status})")
    labels = [(name, *_tup(out.labels[i]))
              for i, name in enumerate(("Apply to", "Display mode", "Viewports"))]
    scope = [("scope", name, *_tup(out.scope[i]))
             for i, name in enumerate(("Active", "All")[:out.scope_count])]
    return {"labels": labels, "scope": scope,
            "modes": [("mode", mode_names[i], *_tup(modes[4 * i:4 * i + 4]))
                      for i in range(out.mode_count)],
            "viewports": [("viewport", viewport_names[i], *_tup(views[4 * i:4 * i + 4]))
                          for i in range(out.viewport_count)]}


def display_panel_hit(x, y, layout):
    """``(kind, value)`` under a point, against the boxes actually drawn."""
    rows = [r for key in ("scope", "modes", "viewports") for r in (layout or {}).get(key, ())]
    index = box_hit(x, y, [r[2:6] for r in rows])
    return None if index is None else rows[index][:2]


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
