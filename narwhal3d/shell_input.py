"""Blender event adapter for the native single-line command console.

MEASURED: v4's #command is an HTML input; submission/completion/history are
separate key handlers. OURS: this adapter delegates editing to TextField.
Rust decides routing (#211, native/ui_core/ROUTING.md). Python stays only for
ctypes, the Blender event object and the TextField holder: it snapshots, executes.

``route(event, bits)`` returns the Rust decision. ``edit(route, event, text,
clipboard)`` returns None for a non-edit action, else assign result['text'] and
consume the event; a 'clipboard' key is the string to write to the clipboard.
Redraw even when only the caret/selection changed. ``handle`` = focused edits.

``sync(app_text)`` returns the persistent TextField for drawing/click placement:
``field.caret`` is a Python string index and ``field.selection()`` is (lo, hi)
or None. Main owns mouse placement, focus, clipping and caret visibility.
Echo returned text back before the next call. An external text change resets
the caret to the end and clears selection, once; identical text preserves both.
Identical external assignments are indistinguishable from no change.
"""
import ctypes as C
import sys
import unicodedata
from typing import NamedTuple

from .textfield import TextField


_field = TextField(multiline=False)
_last_text = ""

# Rust ConsoleAction codes (native/ui_core/src/routing.rs).
(PASS_THROUGH, SUBMIT, REPEAT_LAST, ESCAPE, TAB, SELECT_ALL, COPY, CUT, PASTE, LEFT,
 RIGHT, HOME, END, BACKSPACE, DELETE, INSERT, UP, DOWN, TRIM_LAST, UNDO, REDO,
 APPEND_ASCII) = range(22)
FOCUSED, HAS_TEXT, NONBLANK, ACTIVE_COMMAND, LAST_COMMAND, TAIL = 1, 2, 4, 8, 16, 32


class _Reply(C.Structure):
    _fields_ = [("action", C.c_uint32), ("flags", C.c_uint32)]


class Route(NamedTuple):
    action: int
    select: bool
    source: str | None  # "unicode" / "ascii": the payload Insert/AppendAscii types
    shift: bool


# Modal ABI 1 stage kinds (routing.rs / modal_ffi.rs) and owner snapshot bits.
(CANCEL_EXIT, OFFER_POPUPS, FIELD, LAYER_ROW, FLYOUT, DOCK, CAPTURE, PRINT_MOVE, PRINT_RELEASE,
 PRINT_POINTER, CONSOLE, PENDING_MENU, POINTER) = range(1, 14)
OWNERS = ("exit_confirm", "layer_rename", "layer_search", "flyout", "ai_drag", "ai_focus",
          "bug_drag", "bug_focus", "print_dialog", "gumball", "relocate", "cp_drag",
          "trim_drag", "sel_drag", "pending_menu")
FIELDS = ("layer_rename", "layer_search", "ai", "bug", "print")
FIELD_KINDS = ("enter", "submit", "esc", "tab", "insert", "back", "delete", "left", "right", "up",
               "down", "home", "end", "select_all", "copy", "cut", "paste", "char", "char", None)
CAPTURES = ("ai_drag", "bug_drag", "gumball", "relocate", "cp_drag", "trim", "selection")
STEPS = ("move", "end", "alt_press", "alt_release", "shift_change", "cancel", "swallow_release")
_PLAN_CAPACITY = 12
_POINTER_PLAN_CAPACITY = 12

# Pointer plan ABI 1 (#365): phases, stage kinds, and hit snapshot bits.
PHASE_TITLE_DOUBLECLICK, PHASE_SHELL_CHROME, PHASE_MODAL_POINTER, PHASE_TOOL_SCROLL = range(4)
(PTR_PASS_THROUGH, PTR_TITLE_RELEASE_GUARD, PTR_CLEAR_LAST_TITLE_CLICK, PTR_TITLE_DOUBLE_CLICK,
 PTR_TOOL_SCROLL_DRAG_MOVE, PTR_TOOL_SCROLL_DRAG_END, PTR_TOOL_SCROLL_THUMB_PRESS,
 PTR_TOOL_SCROLL_TRACK_PAGE, PTR_SCROLL_CATEGORY_STRIP, PTR_SCROLL_TOOL_BAND,
 PTR_SCROLL_LAYER_LIST, PTR_CLEAR_SIDEBAR_TOOLTIP, PTR_CHROME_RIGHT_FLYOUT,
 PTR_CHROME_RIGHT_SIDEBAR, PTR_UPDATE_CONSOLE_FOCUS, PTR_CHROME_VIEWPORT_TAB,
 PTR_CHROME_PANE_CORNER, PTR_CHROME_PANE_TITLE_ARROW, PTR_CHROME_PANE_TITLE,
 PTR_OPEN_PENDING_MENU, PTR_TAB_STRIP_WHEEL, PTR_VIEW_WHEEL_PASS_THROUGH,
 PTR_UNFOCUS_LAYER_SEARCH, PTR_OFFER_COMMAND_BAR, PTR_OSNAP_PANEL, PTR_LEFT_HEADER,
 PTR_SIDEBAR_ACTION, PTR_RIGHT_TAB, PTR_OFFER_AI_PANEL, PTR_OFFER_BUG_PANEL,
 PTR_DISPLAY_PANEL, PTR_PROPERTIES_DETAILS, PTR_LAYER_SEARCH, PTR_LAYER_MENU_BUTTON,
 PTR_LAYER_NEW_BUTTON, PTR_COMMIT_LAYER_RENAME, PTR_LAYER_ROW, PTR_ACTIVATE_PANE,
 PTR_OFFER_POINT_PICK, PTR_COMPLETION_ITEM, PTR_COMPLETION_BOX, PTR_VIEWPORT_TAB,
 PTR_PANE_TITLE, PTR_PANE_CORNER_BUTTON, PTR_PANE_TITLE_ARROW, PTR_OFFER_GUMBALL_RELOCATE,
 PTR_OFFER_GUMBALL_BEGIN, PTR_SELECTION_IDLE, PTR_SELECTION_COMMAND,
 PTR_VIEW_CUBE) = range(50)
POINTER_HITS = (
    "title_release_guard", "title_double_click_match", "tool_scroll_drag",
    "tool_scroll_indicator", "tool_scroll_track", "tool_scroll_thumb",
    "cmdbar_tab_row", "tool_scroll_viewport", "layer_scroll_viewport",
    "sidebar_flyout_action", "sidebar_action", "cmdbar_body", "viewport_tab",
    "pane_corner_button", "pane_title_arrow", "pane_title", "pending_menu",
    "layer_search_focused", "osnap_panel", "left_header", "right_tab",
    "display_panel", "properties_details", "layer_search", "layer_menu_button",
    "layer_new_button", "layer_rename_editing", "layer_row", "in_view3d",
    "has_region", "has_space", "active_command", "wants_point",
    "completion_item", "completion_box", "gumball_numeric", "at_selection_step",
    "view_cube",
)
_POINTER_HIT_INDEX = {name: 1 << i for i, name in enumerate(POINTER_HITS)}

_route_fn = None
_plan_fn = None
_pointer_plan_fn = None


class _Stage(C.Structure):
    _fields_ = [("kind", C.c_uint32), ("detail", C.c_uint32)]


def _plan_binding():
    global _plan_fn
    if _plan_fn is None:
        lib = TextField.__init__.__globals__["library"]()
        try:
            lib.narwhal_ui_modal_abi.restype = C.c_uint32
            if lib.narwhal_ui_modal_abi() != 1:
                raise RuntimeError("modal ABI mismatch")
            fn = lib.narwhal_ui_modal_plan
        except AttributeError as exc:
            raise RuntimeError("required native UI modal ABI 1 is unavailable") from exc
        fn.argtypes = [C.c_char_p, C.c_size_t, C.c_char_p, C.c_size_t, C.c_void_p, C.c_size_t,
                       C.c_void_p, C.c_size_t, C.c_uint32, C.c_uint32, C.c_uint32,
                       C.POINTER(_Stage), C.c_size_t, C.POINTER(C.c_size_t)]
        fn.restype = C.c_uint32
        _plan_fn = fn
    return _plan_fn


def _pointer_plan_binding():
    global _pointer_plan_fn
    if _pointer_plan_fn is None:
        lib = TextField.__init__.__globals__["library"]()
        try:
            lib.narwhal_ui_pointer_abi.restype = C.c_uint32
            if lib.narwhal_ui_pointer_abi() != 1:
                raise RuntimeError("pointer ABI mismatch")
            fn = lib.narwhal_ui_pointer_plan
        except AttributeError as exc:
            raise RuntimeError("required native UI pointer ABI 1 is unavailable") from exc
        fn.argtypes = [C.c_uint32, C.c_char_p, C.c_size_t, C.c_char_p, C.c_size_t,
                       C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.c_uint32, C.c_uint64,
                       C.POINTER(_Stage), C.c_size_t, C.POINTER(C.c_size_t)]
        fn.restype = C.c_uint32
        _pointer_plan_fn = fn
    return _pointer_plan_fn


def _binding():
    """Bind the route export from the one ui_core library the editor already loaded."""
    global _route_fn
    if _route_fn is None:
        # The loader module that defined TextField (it may be file-path loaded).
        lib = TextField.__init__.__globals__["library"]()
        try:
            lib.narwhal_ui_route_abi.restype = C.c_uint32
            if lib.narwhal_ui_route_abi() != 1:
                raise RuntimeError("route ABI mismatch")
            fn = lib.narwhal_ui_route_console
        except AttributeError as exc:
            raise RuntimeError("required native UI route ABI 1 is unavailable") from exc
        fn.argtypes = [C.c_char_p, C.c_size_t, C.c_char_p, C.c_size_t, C.c_void_p, C.c_size_t,
                       C.c_void_p, C.c_size_t, C.c_uint32, C.c_uint32, C.POINTER(_Reply), C.c_size_t]
        fn.restype = C.c_uint32
        _route_fn = fn
    return _route_fn


def _points(text):
    data = (text or "").encode("utf-32-le" if sys.byteorder == "little" else "utf-32-be",
                               "surrogatepass")
    count = len(data) // 4
    return ((C.c_uint32 * count).from_buffer_copy(data) if count else None), count


def snapshot(*, focused, text, active, last, tail=False):
    """The five console booleans Rust reads (plus the modal-tail stage bit)."""
    return (FOCUSED * bool(focused) | HAS_TEXT * bool(text) | NONBLANK * bool(text.strip())
            | ACTIVE_COMMAND * bool(active) | LAST_COMMAND * bool(last) | TAIL * bool(tail))


def _event_args(event):
    key = str(getattr(event, "type", "")).encode("ascii", "replace")
    value = str(getattr(event, "value", "")).encode("ascii", "replace")
    uni, uni_n = _points(getattr(event, "unicode", ""))
    asc, asc_n = _points(getattr(event, "ascii", ""))
    flags = (1 * bool(getattr(event, "ctrl", False)) | 2 * bool(getattr(event, "shift", False))
             | 4 * bool(getattr(event, "alt", False)) | 8 * bool(getattr(event, "oskey", False))
             | 16 * bool(getattr(event, "is_repeat", False))
             | 32 * (unicodedata.unidata_version == "16.0.0"))
    return key, len(key), value, len(value), uni, uni_n, asc, asc_n, flags


def route(event, bits):
    """Snapshot one Blender event and return Rust's console route."""
    out = _Reply()
    if _binding()(*_event_args(event), bits, C.byref(out), C.sizeof(out)) != 0 \
            or out.action > APPEND_ASCII:
        raise RuntimeError("native console route rejected the event snapshot")
    return Route(out.action, bool(out.flags & 1),
                 "unicode" if out.flags & 2 else "ascii" if out.flags & 4 else None,
                 bool(out.flags & 8))


def owner_bits(**live):
    """Pack the live modal owners (names in OWNERS) for the Rust plan."""
    unknown = set(live) - set(OWNERS)
    if unknown:
        raise ValueError(f"unknown modal owners {sorted(unknown)}")
    return sum(1 << i for i, name in enumerate(OWNERS) if live.get(name))


def plan(event, owners, bits):
    """Rust's ordered owner stages for one event: {kind: detail} (each kind once)."""
    out, count = (_Stage * _PLAN_CAPACITY)(), C.c_size_t()
    if _plan_binding()(*_event_args(event), owners, bits, out, _PLAN_CAPACITY,
                       C.byref(count)) != 0 or not 0 < count.value <= _PLAN_CAPACITY:
        raise RuntimeError("native modal plan rejected the event snapshot")
    return {out[i].kind: out[i].detail for i in range(count.value)}


def pointer_bits(**hits):
    """Pack pointer hit/state flags (names in POINTER_HITS) for the Rust pointer plan."""
    bits = 0
    for name, value in hits.items():
        bit = _POINTER_HIT_INDEX.get(name)
        if bit is None:
            raise ValueError(f"unknown pointer hit {name!r}")
        if value:
            bits |= bit
    return bits


def pointer_plan(phase, event, hits):
    """Rust's ordered pointer-routing stages for one event: tuple of (kind, detail)."""
    out, count = (_Stage * _POINTER_PLAN_CAPACITY)(), C.c_size_t()
    if _pointer_plan_binding()(phase, *_event_args(event), hits, out, _POINTER_PLAN_CAPACITY,
                               C.byref(count)) != 0 or not 0 < count.value <= _POINTER_PLAN_CAPACITY:
        raise RuntimeError("native pointer plan rejected the event snapshot")
    return tuple((out[i].kind, out[i].detail) for i in range(count.value))


def field_edit(stages, event, clipboard):
    """(field, kind, ch) for a planned Field stage, else None. kind None = swallow.

    ``clipboard`` is a zero-argument callable, called only for a planned paste."""
    detail = stages.get(FIELD)
    if detail is None:
        return None
    field, code = FIELDS[detail >> 8], detail & 255
    kind = FIELD_KINDS[code]
    if kind == "paste":
        ch = clipboard() or ""
        if field == "layer_search":  # the filter takes the first line only
            ch = (ch.splitlines() or [""])[0]
    elif kind == "char":
        ch = event.unicode if code == 17 else event.ascii
    else:
        ch = (getattr(event, "ascii", "") or "") if field == "print" else ""
    return field, kind, ch


def capture(stages):
    """(gesture, step) for a planned Capture stage, else (None, None)."""
    detail = stages.get(CAPTURE)
    return (None, None) if detail is None else (CAPTURES[detail >> 8], STEPS[detail & 255])


def sync(text: str) -> TextField:
    """Synchronize model text once per change; return the live editing field."""
    global _last_text
    if text != _last_text:
        _field.set_text(text)
        _last_text = text
    return _field


def edit(decision, event, text: str, clipboard: str):
    """Execute an editing route on the field: None or {'text', 'consumed'[, 'clipboard']}.

    Paste uses TextField's normalization: CRLF/CR/LF and tabs become spaces,
    other nonprintable controls are removed. Empty copy/cut keeps the clipboard.
    """
    global _last_text
    field = sync(text)
    action, select = decision.action, decision.select
    if not SELECT_ALL <= action <= INSERT:
        return None
    result = {"consumed": True}
    if action == SELECT_ALL:
        field.select_all()
    elif action in (COPY, CUT):
        selected = field.selected_text()
        if selected:
            result["clipboard"] = field.cut() if action == CUT else selected
    elif action == PASTE:
        field.insert(clipboard)
    elif action == LEFT:
        field.move(-1, select=select)
    elif action == RIGHT:
        field.move(1, select=select)
    elif action == HOME:
        field.home(select=select)
    elif action == END:
        field.end(select=select)
    elif action == BACKSPACE:
        field.backspace()
    elif action == DELETE:
        field.delete()
    else:
        field.insert(getattr(event, decision.source))
    result["text"] = field.text
    _last_text = field.text
    return result


def handle(event, text: str, clipboard: str):
    """Focused-field compatibility entry: editing actions only (see ``edit``)."""
    return edit(route(event, FOCUSED | TAIL), event, text, clipboard)
