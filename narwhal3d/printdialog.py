"""The Print dialog's MODEL: settings, layout, dropdowns, fields, preview. Pure.

The controls modelled here are the settings `print2d` can honour: file destination,
size, orientation, output colour, view, output scale, default line width, and selected-
object visibility. The preview updates from the same settings used for file output.

The dialog is drawn by the app rather than as a Blender properties popup because that popup
layout is not rebuilt for the live interactions required by the preview. Everything that
does not need the GPU lives here; `ui.py` only draws it and routes events to it.

Interaction, the way every desktop dropdown works: click a setting -> its list opens
under it; click an item -> chosen, list closes; click anywhere else -> list closes and
nothing else happens; Esc closes the list. A check box toggles. A field takes digits
and '.', Enter/Tab or a click elsewhere commits, Esc abandons the edit.

Coordinates are Blender REGION pixels: origin bottom-left, y up.
"""
from __future__ import annotations

from dataclasses import dataclass, field

from . import print2d

#: (label, file extension) -- the "printers" this build can print to
DESTINATIONS = (("PDF", ".pdf"), ("CorelDRAW 2015/X7", ".cdr"),
                ("Adobe Illustrator", ".ai"), ("SVG", ".svg"))
ORIENTATIONS = ("Landscape", "Portrait")
AREAS = ("Viewport", "Extents")
#: Preset values for the dialog's scale box.
SCALES = ("Fit", "1:1", "1:2", "1:5", "1:10", "1:20", "1:50", "1:100",
          "2:1", "5:1", "10:1")
COLORS = ("PrintColor", "DisplayColor", "BlackWhite")
COLOR_LABELS = {"PrintColor": "Print color", "DisplayColor": "Display color",
                "BlackWhite": "Black and white"}
WIDTHS = ("Hairline",) + tuple(f"{w:.2f}" for w in print2d.PRINT_WIDTHS_MM)
SIZES = tuple(print2d.PAGE_SIZES_MM) + (print2d.CUSTOM,)
#: Largest accepted custom sheet; 5 m accommodates large-format plotters.
MAX_CUSTOM_MM = 5000.0
#: Typed custom sizes are shown to this many decimals of the paper unit.
FIELD_DIGITS = 4
#: The Custom sheet a document starts with, per paper unit (mm): A4 for metric, Letter
#: (8.5 x 11 in) for inch. OURS -- no reference help page says what a custom sheet defaults to.
DEFAULT_CUSTOM_MM = {"Millimeters": (210.0, 297.0), "Centimeters": (210.0, 297.0),
                     "Inches": (215.9, 279.4)}


def default_custom_mm(unit):
    """``(width, height)`` in mm of the default Custom sheet for document `unit`."""
    return DEFAULT_CUSTOM_MM[print2d.paper_unit(unit)[0]]

#: (id, label, kind) -- kind: "choice" (a dropdown), "check", "field"
ROWS = (
    ("destination", "Printer", "choice"),
    ("cdr_version", "CorelDRAW version", "choice"),
    ("size", "Size", "choice"),
    ("custom_w", "  Width", "field"),        # + the paper unit: DialogState.row_label
    ("custom_h", "  Height", "field"),
    ("orientation", "Orientation", "choice"),
    ("color", "Output color", "choice"),
    ("view", "View", "choice"),
    ("area", "Area", "choice"),
    ("scale", "Scale (paper = model)", "choice"),
    ("width", "Default line width", "choice"),
    ("selected_only", "Only selected objects", "check"),
)
ROW_LABELS = {rid: label for rid, label, _k in ROWS}
ROW_KINDS = {rid: kind for rid, _l, kind in ROWS}
BUTTONS = (("print", "Print"), ("close", "Close"))

def restore_settings(state, saved):
    """Apply remembered dialog settings (`preferences` 'print_settings') to `state`.

    The View is contextual and never restored. A remembered Custom size that is exactly
    a DEFAULT sheet (the dialog saves the size whether or not Custom was used) is not a
    choice, so the document's own default stands: Letter on an inch document, A4 on a
    mm one. Any other remembered size is restored as typed.
    """
    saved = {k: v for k, v in dict(saved).items() if k not in ("view", "unit")}
    pair = (saved.get("custom_w"), saved.get("custom_h"))
    if pair in DEFAULT_CUSTOM_MM.values():
        saved.pop("custom_w", None)
        saved.pop("custom_h", None)
    for key, value in saved.items():
        setattr(state, key, value)
    return state


def text_width(text, size=13.0):
    """Estimated drawn width in px of `text` at font `size` px (a conservative upper
    bound, from Blender 5.2.2's MEASURED UI font advances). Rust: `ui_print_dialog`."""
    return _call(0, {"size": float(size), "texts": [text or ""]})[0]


@dataclass
class DialogState:
    destination: int = 0
    cdr_version: str = "15"
    size: str = print2d.DEFAULT_PAGE
    orientation: str = print2d.DEFAULT_ORIENTATION
    color: str = "PrintColor"
    views: tuple = ()
    view: str = ""
    area: str = "Viewport"
    scale: str = "Fit"
    width: str = f"{print2d.DEFAULT_WIDTH_MM:.2f}"
    selected_only: bool = False
    custom_w: float | None = None    # ALWAYS mm; shown and typed in the paper unit;
    custom_h: float | None = None    # None = the document's default (`default_custom_mm`)
    #: the DOCUMENT's unit system; page lengths are shown in its paper unit
    #: (`print2d.paper_unit`). Line widths stay mm -- MEASURED, commands/print.htm:
    #: "normal drafting widths (in millimeters)".
    unit: str = "Millimeters"
    message: str = ""
    # interaction state
    open_dropdown: str | None = None
    hover: int | None = None
    focus: str | None = None
    edit_text: str = ""
    extra: dict = field(default_factory=dict)

    def __post_init__(self):
        w, h = default_custom_mm(self.unit)
        if self.custom_w is None:
            self.custom_w = w
        if self.custom_h is None:
            self.custom_h = h

    # -- rows ---------------------------------------------------------------
    def visible_rows(self):
        """The rows to draw: the size fields only when Size is Custom."""
        out = []
        for rid, label, kind in ROWS:
            if kind == "field" and self.size != print2d.CUSTOM:
                continue
            if rid == "cdr_version" and self.extension() != ".cdr":
                continue
            out.append((rid, label, kind))
        return out

    def paper(self):
        """``(unit system, abbreviation, mm per unit)`` page lengths are shown in."""
        return print2d.paper_unit(self.unit)

    def row_label(self, rid):
        """The drawn label of row `rid`; the size fields name the paper unit."""
        if ROW_KINDS[rid] == "field":
            return f"{ROW_LABELS[rid]} ({self.paper()[1]})"
        return ROW_LABELS[rid]

    def _size_text(self, w_mm, h_mm):
        return (f"{print2d.show_length(w_mm, self.unit)} x "
                f"{print2d.show_length(h_mm, self.unit)} {self.paper()[1]}")

    def field_text(self, rid):
        """A committed custom size (mm) as typed text in the paper unit."""
        return self._typed(getattr(self, rid))

    def _typed(self, mm):
        text = f"{mm / self.paper()[2]:.{FIELD_DIGITS}f}"
        return text.rstrip("0").rstrip(".") if "." in text else text

    def page_text(self, page):
        """The status line's page size, in the paper unit."""
        return self._size_text(page.width_mm, page.height_mm)

    def choices(self, rid):
        return {
            "destination": tuple(range(len(DESTINATIONS))),
            "cdr_version": ("15", "17"),
            "size": SIZES,
            "orientation": ORIENTATIONS,
            "color": COLORS,
            "view": tuple(self.views) or ("",),
            "area": AREAS,
            "scale": SCALES,
            "width": WIDTHS,
        }[rid]

    def label_of(self, rid, value):
        if rid == "destination":
            return f"{DESTINATIONS[value][0]} ({DESTINATIONS[value][1]})"
        if rid == "color":
            return COLOR_LABELS[value]
        if rid == "width":
            return value if value == "Hairline" else f"{value} mm"
        if rid == "size" and value == print2d.CUSTOM:
            return "Custom..."
        if rid == "size":
            w, h = print2d.PAGE_SIZES_MM[value]
            return f"{value}  ({self._size_text(w, h)})"
        return str(value) or "--"

    def shown(self, rid):
        if rid in ("custom_w", "custom_h"):
            if self.focus == rid:
                return self.edit_text
            return self.field_text(rid)
        v = getattr(self, rid)
        if rid == "selected_only":
            return "Yes" if v else "No"
        if rid == "orientation" and self.size == print2d.CUSTOM:
            return "(from width x height)"
        if rid == "size" and v == print2d.CUSTOM:
            return (f"Custom  ({self._typed(self.custom_w)} x {self._typed(self.custom_h)} "
                    f"{self.paper()[1]})")
        return self.label_of(rid, v)

    # -- what the settings mean --------------------------------------------
    def extension(self):
        return DESTINATIONS[self.destination][1]

    def width_mm(self):
        return print2d.HAIRLINE_MM if self.width == "Hairline" else float(self.width)

    def scale_value(self):
        from .print_commands import parse_scale

        return parse_scale(self.scale)

    def live_value(self, rid):
        """A valid size as it is typed, otherwise the last committed value."""
        if self.focus == rid:
            try:
                v = float(self.edit_text) * self.paper()[2]
            except ValueError:
                v = None
            if v is not None and 0 < v <= MAX_CUSTOM_MM:
                return v
        return getattr(self, rid)

    def setup(self):
        """The `print2d.PageSetup` these settings describe (typed sizes included)."""
        return print2d.PageSetup(size=self.size, orientation=self.orientation,
                                 area=self.area, scale=self.scale_value(),
                                 color=self.color,
                                 default_width_mm=self.width_mm(),
                                 custom_mm=(self.live_value("custom_w"),
                                            self.live_value("custom_h")),
                                 cdr_version=int(self.cdr_version))


# ---------------------------------------------------------------------------
# layout
# ---------------------------------------------------------------------------

@dataclass
class Rect:
    x: float
    y: float
    w: float
    h: float

    def contains(self, px, py):
        return self.x <= px < self.x + self.w and self.y <= py < self.y + self.h

    @property
    def center(self):
        return (self.x + self.w / 2.0, self.y + self.h / 2.0)


@dataclass
class Layout:
    panel: Rect
    title: Rect
    rows: list          # (rid, label_rect, value_rect)
    preview: Rect
    buttons: list       # (bid, rect)
    dropdown: list = field(default_factory=list)   # (index, rect) of the open list
    scale: float = 1.0


#: Height kept free under the rows for the status text (two lines), at scale 1.
NOTES_RESERVE = 62
#: The smallest region (at scale 1) the dialog is laid out for without clipping. It
#: scales with the interface, as every figure here does.
MIN_REGION = (680.0, 480.0)


# The geometry below is Rust (`native/ui_core/src/ui_print_dialog.rs`, Print Dialog
# ABI 1): Python sends the texts the columns must fit and rebuilds `Rect`s. A missing
# or mismatched library raises `PrintDialogNativeError` by name. No Python twin.
import ctypes as _C  # noqa: E402
import json as _json  # noqa: E402


class PrintDialogNativeError(RuntimeError):
    """Native print-dialog layout support is missing, incompatible or refused input."""


_bound = None


def _call(op, request):
    global _bound
    try:
        from . import native_textfield
        lib = native_textfield.library()
        if _bound is not lib:
            lib.narwhal_ui_print_dialog_abi.restype = _C.c_uint32
            if lib.narwhal_ui_print_dialog_abi() != 1:
                raise PrintDialogNativeError("narwhal_ui_print_dialog_abi mismatch")
            fn = lib.narwhal_ui_print_dialog_call
            fn.argtypes = [_C.c_uint32, _C.c_char_p, _C.c_size_t, _C.c_void_p, _C.c_size_t,
                           _C.POINTER(_C.c_size_t)]
            fn.restype = _C.c_uint32
            _bound = lib
    except PrintDialogNativeError:
        raise
    except Exception as exc:  # noqa: BLE001 -- refused by name
        raise PrintDialogNativeError(f"native print-dialog layout unavailable: {exc}") from exc
    data = _json.dumps(request).encode()
    need, cap = _C.c_size_t(0), 4096
    buf = _C.create_string_buffer(cap)
    status = _bound.narwhal_ui_print_dialog_call(op, data, len(data), buf, cap, _C.byref(need))
    if status == 3:
        cap = need.value
        buf = _C.create_string_buffer(cap)
        status = _bound.narwhal_ui_print_dialog_call(op, data, len(data), buf, cap,
                                                     _C.byref(need))
    if status != 0:
        raise PrintDialogNativeError(f"narwhal_ui_print_dialog_call op {op} refused "
                                     f"(status={status})")
    return _json.loads(buf.raw[:need.value])


def _r(r):
    return [r.x, r.y, r.w, r.h]


def _lay(lay):
    return {"panel": _r(lay.panel), "title": _r(lay.title),
            "rows": [[_r(lr), _r(vr)] for _rid, lr, vr in lay.rows],
            "preview": _r(lay.preview), "buttons": [_r(b) for _bid, b in lay.buttons],
            "dropdown": [_r(d) for _i, d in lay.dropdown], "scale": lay.scale}


def layout(region_w, region_h, ui_scale=1.0, state=None):
    """Where everything goes in a region of this size (centred panel; a left column
    whose label and value columns fit the measured text of EVERY row, so columns do
    not move when a setting changes; preview on the right; buttons along the bottom).
    With a `state`, only its visible rows are laid out and its open list is placed."""
    st = state if state is not None else DialogState()
    vis = st.visible_rows() if state is not None else list(ROWS)
    values = [None if kind == "check" else ["0" * FIELD_MAX_CHARS] if kind == "field"
              else [st.label_of(rid, o) for o in st.choices(rid)] + [st.shown(rid)]
              for rid, _text, kind in ROWS]
    dropdown = None
    if state is not None and state.open_dropdown:
        rid = state.open_dropdown
        labels = [state.label_of(rid, o) for o in state.choices(rid)]
        rids = [r for r, _l, _k in vis]
        if rid in rids:
            dropdown = {"row": rids.index(rid), "labels": labels}
    out = _call(1, {"region_w": float(region_w), "region_h": float(region_h),
                    "scale": float(ui_scale), "visible": len(vis), "dropdown": dropdown,
                    "labels": [st.row_label(rid) for rid, _t, _k in ROWS], "values": values})
    return Layout(Rect(*out["panel"]), Rect(*out["title"]),
                  [(rid, Rect(*lr), Rect(*vr))
                   for (rid, _l, _k), (lr, vr) in zip(vis, out["rows"])],
                  Rect(*out["preview"]),
                  [(bid, Rect(*b)) for (bid, _l), b in zip(BUTTONS, out["buttons"])],
                  list(enumerate(Rect(*d) for d in out["dropdown"])), out["scale"])


def dropdown_items(lay, rid, n, region_h, labels=None):
    """``[(index, rect)]`` for an open list of `n` items under (or over) row `rid`:
    on the side with room for every item, else the larger side with items shrunk;
    inside the panel's content area; widened to fit `labels`."""
    box = next((vr for r, _l, vr in lay.rows if r == rid), None)
    if box is None:
        return []
    out = _call(2, {"layout": _lay(lay), "box": _r(box), "n": int(n),
                    "region_h": float(region_h), "labels": list(labels) if labels else None})
    return [(i, Rect(*r)) for i, r in enumerate(out)]


def notes_rect(lay):
    """The free space under the controls for the status / NOTE text, short of the
    preview and of the buttons."""
    return Rect(*_call(4, {"layout": _lay(lay)}))


def wrap(text, width, measure):
    """Greedy word-wrap of `text` to `width` using `measure(str) -> px`. Rust: `text_metrics`."""
    from . import native_text_layout

    return native_text_layout.wrap_words(
        text or "", float(width), measure, mode=native_text_layout.WRAP_WORDS_GREEDY
    )


def hit(lay, x, y):
    """What is under (x, y): ``("item", i)`` in an open list, ``("row", rid)``,
    ``("button", bid)``, ``("panel", None)``, or None (outside the dialog)."""
    got = _call(3, {"layout": _lay(lay), "x": float(x), "y": float(y)})
    if got is None:
        return None
    kind, i = got
    if kind == "item":
        return ("item", lay.dropdown[i][0])
    if kind == "row":
        return ("row", lay.rows[i][0])
    if kind == "button":
        return ("button", lay.buttons[i][0])
    return ("panel", None)


# ---------------------------------------------------------------------------
# interaction -- pure state transitions
# ---------------------------------------------------------------------------

#: where a field's text starts inside its box, at scale 1 (ui.py draws it there)
FIELD_TEXT_PAD = 6
#: Maximum character count for a typed size (in the paper unit).
FIELD_MAX_CHARS = 12


def field_of(state):
    """The `textfield.TextField` behind the focused field's synchronized `edit_text`."""
    from . import textfield

    f = state.extra.get("field")
    if f is None or state.extra.get("field_for") != state.focus:
        f = textfield.TextField(state.edit_text, multiline=False,
                                max_chars=FIELD_MAX_CHARS)
        state.extra["field"], state.extra["field_for"] = f, state.focus
    elif f.text != state.edit_text:
        f.set_text(state.edit_text)
    return f


def _focus_field(state, rid):
    state.focus, state.edit_text = rid, state.field_text(rid)
    f = field_of(state)
    # focusing by Tab or by choosing Custom selects the number, so typing replaces it
    # (the desktop convention); a click then puts the caret where it landed instead
    f.select_all()
    return f


def field_index_at(state, lay, rid, x, measure):
    """The caret index under window-x `x` in field `rid`'s box."""
    from . import native_text_layout

    vr = next((v for r, _l, v in lay.rows if r == rid), None)
    if vr is None:
        return 0
    text = state.edit_text
    x0 = vr.x + FIELD_TEXT_PAD * lay.scale
    tl = state.extra.get("_text_layout")
    if tl is None:
        tl = native_text_layout.SingleLineTextLayout()
        state.extra["_text_layout"] = tl
    return tl.line_index_at(text, float(x) - float(x0), size=13.0 * lay.scale,
                            dpi_scale=lay.scale, measure=measure)


def commit_field(state):
    """Apply the focused field's text. Returns True if a value changed."""
    rid = state.focus
    if rid is None:
        return False
    state.focus = None
    text = state.edit_text.strip()
    state.edit_text = ""
    _unit, abbr, unit_mm = state.paper()
    try:
        value = float(text) * unit_mm          # typed in the paper unit, kept in mm
    except ValueError:
        state.message = f"{ROW_LABELS[rid].strip()}: {text!r} is not a number"
        return False
    if not (0 < value <= MAX_CUSTOM_MM):
        state.message = (f"{ROW_LABELS[rid].strip()}: must be more than 0 and at most "
                         f"{state._typed(MAX_CUSTOM_MM)} {abbr}")
        return False
    changed = value != getattr(state, rid)
    setattr(state, rid, value)
    return changed


def click(state, lay, x, y, measure=None, shift=False):
    """A left click at (x, y). Mutates `state`; returns what happened:

    ``"chose:<rid>"`` (a value changed -- rebuild the page), ``"opened:<rid>"``,
    ``"closed"`` (an open list was dismissed), ``"toggled:<rid>"``,
    ``"focus:<rid>"``, ``"button:<bid>"``, ``"panel"`` or ``"outside"``.

    A click in a size field that ALREADY has focus places the caret under it (Shift
    extends the selection) and arms a drag-select -- with the drawing font's `measure`.
    """
    h = hit(lay, x, y)
    changed_field = False
    if state.focus is not None and h != ("row", state.focus):
        changed_field = commit_field(state)
    if state.open_dropdown is not None:
        rid = state.open_dropdown
        state.open_dropdown = None
        state.hover = None
        if h is not None and h[0] == "item":
            new = state.choices(rid)[h[1]]
            old = getattr(state, rid)
            setattr(state, rid, new)
            if rid == "destination" and state.extension() == ".cdr" and state.scale == "Fit":
                state.scale = "1:1"

            if rid == "size" and new == print2d.CUSTOM and old != print2d.CUSTOM:
                _focus_field(state, "custom_w")
            return f"chose:{rid}"
        # a click outside an open list only closes it, like every desktop dropdown
        return "closed"
    if h is None:
        return "chose:field" if changed_field else "outside"
    kind, ident = h
    if kind == "row":
        rk = ROW_KINDS[ident]
        if rk == "choice":
            state.open_dropdown = ident
            cur = getattr(state, ident)
            opts = state.choices(ident)
            state.hover = opts.index(cur) if cur in opts else None
            return f"opened:{ident}"
        if rk == "check":
            setattr(state, ident, not getattr(state, ident))
            return f"toggled:{ident}"
        first = state.focus != ident
        if first:
            _focus_field(state, ident)
        if measure is not None:
            f = field_of(state)
            f.set_caret(field_index_at(state, lay, ident, x, measure),
                        select=shift and not first)
            state.extra["dragging"] = True
        return f"focus:{ident}"
    if kind == "button":
        return f"button:{ident}"
    return "chose:field" if changed_field else "panel"


def move(state, lay, x, y, measure=None):
    """Mouse moved: track the highlighted item of an open list, or extend a drag-select
    in the focused field. True if anything changed."""
    if state.extra.get("dragging") and state.focus is not None and measure is not None:
        f = field_of(state)
        before = (f.anchor, f.caret)
        f.set_caret(field_index_at(state, lay, state.focus, x, measure), select=True)
        return (f.anchor, f.caret) != before
    if state.open_dropdown is None:
        return False
    h = hit(lay, x, y)
    new = h[1] if h is not None and h[0] == "item" else state.hover
    if new != state.hover:
        state.hover = new
        return True
    return False


def release(state):
    state.extra.pop("dragging", None)


def key(state, kind, char="", shift=False):
    """A key while the dialog is open. `kind`: "char", "back", "delete", "enter",
    "tab", "esc", "left", "right", "home", "end", "select_all", "copy", "cut",
    "paste" (`char` = the clipboard). `shift` extends the selection with a motion;
    copy/cut leave their text in ``state.extra["clipboard"]``.

    Returns ``"chose:field"`` (a field committed a new value -- rebuild),
    ``"edited"``, ``"closed"`` (an open list was dismissed), ``"handled"``, or None
    when the key is not the dialog's (Esc with nothing open closes the dialog --
    the caller decides that).
    """
    if state.open_dropdown is not None:
        if kind == "esc":
            state.open_dropdown, state.hover = None, None
            return "closed"
        if kind == "enter" and state.hover is not None:
            rid = state.open_dropdown
            setattr(state, rid, state.choices(rid)[state.hover])
            if rid == "destination" and state.extension() == ".cdr" and state.scale == "Fit":
                state.scale = "1:1"

            state.open_dropdown, state.hover = None, None
            return f"chose:{rid}"
        return "handled"
    if state.focus is None:
        return None
    f = field_of(state)
    if kind in ("char", "paste"):
        # a size takes digits and ONE decimal point -- counted without the selection
        # being replaced, so selecting "2.5" and typing "." is allowed
        sel = f.selection()
        rest = f.text if sel is None else f.text[:sel[0]] + f.text[sel[1]:]
        ok = "".join(c for c in char if c.isdigit() or c == ".")
        if ok.count(".") + rest.count(".") > 1 or not ok:
            return "handled"
        f.insert(ok)
        state.edit_text = f.text
        return "chose:typing"           # rebuild the preview at the typed size
    if kind in ("back", "delete", "cut"):
        if kind == "cut":
            state.extra["clipboard"] = f.cut()
        elif kind == "back":
            f.backspace()
        else:
            f.delete()
        state.edit_text = f.text
        return "chose:typing"
    if kind == "copy":
        state.extra["clipboard"] = f.selected_text()
        return "handled"
    if kind in ("left", "right", "home", "end", "select_all"):
        {"left": lambda: f.move(-1, select=shift), "right": lambda: f.move(1, select=shift),
         "home": lambda: f.home(select=shift), "end": lambda: f.end(select=shift),
         "select_all": f.select_all}[kind]()
        return "handled"
    if kind == "esc":
        state.focus, state.edit_text = None, ""
        return "handled"
    if kind in ("enter", "tab"):
        nxt = "custom_h" if (kind == "tab" and state.focus == "custom_w") else None
        changed = commit_field(state)
        if nxt is not None:
            _focus_field(state, nxt)
        return "chose:field" if changed else "handled"
    return "handled"


# ---------------------------------------------------------------------------
# preview
# ---------------------------------------------------------------------------

def page_rect(preview, page_w_mm, page_h_mm, margin_px=16.0):
    """The sheet inside the preview pane: largest rectangle of the PAGE's aspect."""
    return Rect(*_call(5, {"preview": _r(preview), "page_w": float(page_w_mm),
                           "page_h": float(page_h_mm), "margin": float(margin_px)}))


def preview_lines(page, sheet, samples=16):
    """The page's strokes as screen polylines inside `sheet` -- WHAT WILL PRINT.

    Built from the very `print2d.Page` the PDF writer receives, so the preview cannot
    show something other than the file. Returns ``[(points, rgb, width_px)]``.
    """
    strokes = list(page.strokes)
    got = _call(6, {"sheet": _r(sheet), "page_width": float(page.width_mm or 0.0),
                    "samples": int(samples),
                    "strokes": [[[[list(map(float, p)) for p in c] for c in st.beziers],
                                 float(st.width_mm)] for st in strokes]})
    return [([tuple(p) for p in pts], st.rgb, w) for (pts, w), st in zip(got, strokes)]
