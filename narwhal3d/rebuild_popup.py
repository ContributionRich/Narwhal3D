"""App-styled curve Rebuild popup, drawn in the viewport it opened over.

All popup model, parsing, layout, hit-testing, scroll, focus, and state-machine logic
lives in `native/ui_core` (`rebuild_popup.rs`, ABI 1). This module is thin host glue:
- fail-closed ctypes bridge to `narwhal_ui_core` (no Python fallback engine);
- `bpy` area/region/window lookup, draw-handler registration, clipboard access, and
  invoking `NARWHAL_OT_rebuild_dialog` / `ui._rebuild_counts_changed`;
- GPU/BLF painting (`_paint_*`, `paint_popup`, `_GpuPainter`, `_draw`).
"""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass
import json
import math
import weakref

from . import design, glyphs, native_textfield as _editor, rebuild, workspace_overlay

POINT_MIN, POINT_MAX = 2, 10000
DEGREE_MIN, DEGREE_MAX = 1, rebuild.MAX_DEGREE
MAX_FIELD_CHARS = 12

FOCUS_ORDER = ("close", "point", "degree", "delete", "create", "tangent",
               "cancel", "ok")
SURFACE_FOCUS_ORDER = ("close", "point_u", "degree_u", "point_v", "degree_v",
                       "delete", "create", "cancel", "ok")
#: (operator attribute, label, minimum, maximum, last-set key for count coupling)
FIELDS = {
    "point": ("point_count", "Point count", POINT_MIN, POINT_MAX, "PointCount"),
    "degree": ("degree", "Degree", DEGREE_MIN, DEGREE_MAX, "Degree"),
}
SURFACE_POINT_MAX = 256
SURFACE_FIELDS = {
    "point_u": ("point_count_u", "Point count U", POINT_MIN, SURFACE_POINT_MAX, "PointCountU"),
    "degree_u": ("degree_u", "Degree U", DEGREE_MIN, DEGREE_MAX, "DegreeU"),
    "point_v": ("point_count_v", "Point count V", POINT_MIN, SURFACE_POINT_MAX, "PointCountV"),
    "degree_v": ("degree_v", "Degree V", DEGREE_MIN, DEGREE_MAX, "DegreeV"),
}
#: (operator attribute, label)
CHECKS = {
    "delete": ("delete_input", "Delete input"),
    "create": ("current_layer", "Create new object on current layer"),
    "tangent": ("preserve_tangents", "Preserve end tangent directions"),
}
SURFACE_CHECKS = {
    "delete": CHECKS["delete"],
    "create": CHECKS["create"],
}
BODY_TARGETS = ("point", "degree", "delete", "create", "tangent")
SURFACE_BODY_TARGETS = ("point_u", "degree_u", "point_v", "degree_v", "delete", "create")
HOVERABLE = BODY_TARGETS + ("close", "cancel", "ok")
SURFACE_HOVERABLE = SURFACE_BODY_TARGETS + ("close", "cancel", "ok")
SUBTITLE = "Refine the selected curve's structure."
SURFACE_SUBTITLE = "Refine the selected surface's U/V structure."

UNIMPLEMENTED = "Master curve / SubD-friendly / trimmed surface rebuild"
UNIMPLEMENTED_STATE = "Not implemented yet"
ERROR_INK = {"light": (0xAC, 0x57, 0x1E), "dark": (0xF1, 0xB8, 0x78)}

DIALOG_W = 454.0
EDGE_X, EDGE_Y = 14.0, 12.0
RADIUS = 11.0
HEADER_H = 66.0
FOOTER_H = 57.0
PAD_X = 17.0
COL_GAP = 11.0
FIELD_H = 33.0
CURRENT_GAP = 5.0
OPTION_H = 17.0
OPTION_GAP = 10.0
CHECK = 15.0
BUTTON_H = 31.0
LINE = 1.45
TEXT_BASE = 0.36
SCROLL_STEP = 40.0
FS = {"title": 15.0, "sub": 10.5, "mini": 10.0, "label": 11.5, "hint": 10.0,
      "field": 12.0, "feedback": 10.5, "adv_title": 11.0,
      "adv_state": 10.5, "button": 11.5}

_STATUS_OK = 0
_STATUS_SHORT = 3
_OP_PARSE_COUNT = 0
_OP_CURRENT_LABELS = 1
_OP_LAYOUT = 2
_OP_HIT = 3
_OP_SCROLL_FOR = 4
_OP_FIT = 5
_OP_CLASSIFY_EVENT = 6
_OP_SYNC_STATE = 11
_OP_HANDLE_KEY = 12
_OP_HANDLE_POINTER = 13
_OP_POST_OK_RESULT = 14
_OP_SCROLL_FEEDBACK = 15
_OP_SIGNATURE = 17

_MEASURE_CB = C.CFUNCTYPE(
    C.c_uint32, C.POINTER(C.c_uint8), C.c_size_t, C.c_double, C.c_void_p, C.POINTER(C.c_double),
)

_bound = None
_popup = None
_release_pending = [False]


# ---------------------------------------------------------------------------
# fail-closed ctypes bridge to native/ui_core (ABI 1)
# ---------------------------------------------------------------------------

def _library():
    """Return the bound `narwhal_ui_core` library or fail closed with RuntimeError."""
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("Rebuild popup requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_rebuild_popup_abi.argtypes = []
        lib.narwhal_ui_rebuild_popup_abi.restype = C.c_uint32
        if lib.narwhal_ui_rebuild_popup_abi() != 1:
            raise RuntimeError("Rebuild popup ABI mismatch")
        lib.narwhal_ui_rebuild_popup_create.argtypes = [C.c_void_p, C.c_size_t, C.POINTER(C.c_uint64)]
        lib.narwhal_ui_rebuild_popup_create.restype = C.c_uint32
        lib.narwhal_ui_rebuild_popup_destroy.argtypes = [C.c_uint64]
        lib.narwhal_ui_rebuild_popup_destroy.restype = C.c_uint32
        lib.narwhal_ui_rebuild_popup_call.argtypes = [
            C.c_uint64, C.c_uint32, C.c_void_p, C.c_size_t,
            C.c_void_p, C.c_void_p, C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_rebuild_popup_call.restype = C.c_uint32
    except (AttributeError, OSError, RuntimeError) as exc:
        raise RuntimeError(f"native Rebuild popup ABI 1 unavailable: {exc}") from exc
    _bound = lib
    return lib


def _make_measure_cb(measure_fn):
    if measure_fn is None:
        return None, None

    @_MEASURE_CB
    def _cb(ptr, length, size_px, _ctx, width_out):
        try:
            text = C.string_at(ptr, length).decode("utf-8") if length else ""
            w = float(measure_fn(text, size_px))
            if not math.isfinite(w):
                return 1
            width_out[0] = w
            return 0
        except Exception:  # noqa: BLE001
            return 1

    return _cb, C.cast(_cb, C.c_void_p)


def _call(handle, op, payload, measure_fn=None):
    lib = _library()
    raw = json.dumps(payload, separators=(",", ":")).encode("utf-8")
    in_buf = C.create_string_buffer(raw, len(raw)) if raw else None
    _keep_cb, cb_ptr = _make_measure_cb(measure_fn)
    cap = 4096
    for _ in range(2):
        out_buf = (C.c_uint8 * cap)()
        needed = C.c_size_t(0)
        status = lib.narwhal_ui_rebuild_popup_call(
            handle, op, in_buf, len(raw), cb_ptr, None, out_buf, cap, C.byref(needed),
        )
        if status == _STATUS_OK:
            return json.loads(bytes(out_buf[: needed.value]).decode("utf-8"))
        if status == _STATUS_SHORT and needed.value > cap:
            cap = needed.value
            continue
        raise RuntimeError(f"narwhal_ui_rebuild_popup_call(op={op}) failed: status={status}")
    raise RuntimeError(f"narwhal_ui_rebuild_popup_call(op={op}) buffer negotiation failed")


def _destroy_handle(lib, handle):
    if handle:
        lib.narwhal_ui_rebuild_popup_destroy(handle)


# ---------------------------------------------------------------------------
# thin data carriers & pure delegations to Rust
# ---------------------------------------------------------------------------

class Draft:
    def __init__(self, last, surface=False):
        self.surface = bool(surface)
        self.point_count = int(last["PointCount"])
        self.degree = int(last["Degree"])
        self.point_count_u = int(last.get("PointCountU", 10))
        self.degree_u = int(last.get("DegreeU", 3))
        self.point_count_v = int(last.get("PointCountV", 10))
        self.degree_v = int(last.get("DegreeV", 3))
        self.delete_input = bool(last["DeleteInput"])
        self.current_layer = bool(last["CurrentLayer"])
        self.preserve_tangents = bool(last["PreserveTangents"])
        self.last_report = ""

    def report(self, level, text):
        self.last_report = str(text)


def parse_count(text, lo, hi, label):
    res = _call(0, _OP_PARSE_COUNT, {
        "text": None if text is None else str(text),
        "lo": int(lo), "hi": int(hi), "label": str(label),
    })
    return res["value"], res["error"]


def current_labels(counts, surface=False):
    payload = None if counts is None else [[int(v) for v in row] for row in counts]
    return tuple(_call(0, _OP_CURRENT_LABELS, {"counts": payload, "surface": bool(surface)})["labels"])


def feedback(st):
    return st._feedback_text, st._feedback_is_error


@dataclass(frozen=True)
class Rect:
    x: float
    y: float
    w: float
    h: float

    @property
    def right(self):
        return self.x + self.w

    @property
    def top(self):
        return self.y + self.h

    def contains(self, px, py):
        return self.x <= px < self.right and self.y <= py < self.top


def _rect(d):
    return Rect(d["x"], d["y"], d["w"], d["h"])


def _rect_dict(r):
    return {"x": r.x, "y": r.y, "w": r.w, "h": r.h}


@dataclass
class Layout:
    scale: float
    dialog: Rect
    header: Rect
    body: Rect
    footer: Rect
    rects: dict
    targets: dict
    spans: dict
    body_h: float
    content_h: float
    max_scroll: float
    scroll: float
    feedback: list
    current: tuple


def layout(region_w, region_h, scale, measure, feedback_text="", scroll=0.0,
           current=("", ""), surface=False):
    s = float(scale)
    if not s > 0:
        raise ValueError("interface scale must be positive")
    res = _call(0, _OP_LAYOUT, {
        "region_w": float(region_w), "region_h": float(region_h), "scale": s,
        "feedback_text": feedback_text or "", "scroll": float(scroll),
        "current": [str(v) for v in current], "surface": bool(surface),
    }, measure_fn=measure)
    return Layout(
        res["scale"], _rect(res["dialog"]), _rect(res["header"]), _rect(res["body"]),
        _rect(res["footer"]),
        {k: _rect(v) for k, v in res["rects"].items()},
        {k: _rect(v) for k, v in res["targets"].items()},
        {k: (v[0], v[1]) for k, v in res["spans"].items()},
        res["body_h"], res["content_h"], res["max_scroll"], res["scroll"],
        list(res["feedback"]), tuple(res["current"]),
    )


def hit(lay, x, y):
    return _call(0, _OP_HIT, {
        "targets": {k: _rect_dict(v) for k, v in lay.targets.items()},
        "body": _rect_dict(lay.body), "dialog": _rect_dict(lay.dialog),
        "x": float(x), "y": float(y),
    })["target"]


def scroll_for(lay, target):
    return _call(0, _OP_SCROLL_FOR, {
        "spans": {k: [v[0], v[1]] for k, v in lay.spans.items()},
        "scroll": lay.scroll, "body_h": lay.body_h, "max_scroll": lay.max_scroll,
        "target": target,
    })["scroll"]


def fit(text, width, size, measure):
    return _call(0, _OP_FIT, {
        "text": str(text), "width": float(width), "size": float(size),
    }, measure_fn=measure)["text"]


# ---------------------------------------------------------------------------
# host lifecycle & event glue (state owned by Rust handle)
# ---------------------------------------------------------------------------

class _FieldView:
    """Read-only view of a Rust-owned TextField inside RebuildPopup."""

    def __init__(self, snap):
        self.text = snap["text"]
        self.caret = snap["caret"]
        sel = snap["selection"]
        self._sel = (sel[0], sel[1]) if sel is not None else None

    def selection(self):
        return self._sel


class _Popup:
    def __init__(self, pane_key, draft, handler):
        lib = _library()
        raw = json.dumps({
            "point_count": draft.point_count, "degree": draft.degree,
            "surface": draft.surface,
            "point_count_u": draft.point_count_u, "degree_u": draft.degree_u,
            "point_count_v": draft.point_count_v, "degree_v": draft.degree_v,
            "delete_input": draft.delete_input, "current_layer": draft.current_layer,
            "preserve_tangents": draft.preserve_tangents, "last_report": draft.last_report,
        }, separators=(",", ":")).encode("utf-8")
        in_buf = C.create_string_buffer(raw, len(raw))
        handle = C.c_uint64(0)
        status = lib.narwhal_ui_rebuild_popup_create(in_buf, len(raw), C.byref(handle))
        if status != _STATUS_OK or not handle.value:
            raise RuntimeError(f"narwhal_ui_rebuild_popup_create failed: status={status}")
        self._handle = handle.value
        self._finalizer = weakref.finalize(self, _destroy_handle, lib, handle.value)
        self.pane_key = pane_key
        self.window_key = workspace_overlay.window_key()
        self.draft = draft
        self.handler = handler
        self.surface = bool(getattr(draft, "surface", False))
        self._apply_snapshot(_call(self._handle, _OP_SYNC_STATE, {}))

    def _apply_snapshot(self, snap):
        d = snap["draft"]
        for attr in ("point_count_u", "degree_u", "point_count_v", "degree_v"):
            setattr(self.draft, attr, d[attr])
        self.draft.point_count = d["point_count"]
        self.draft.degree = d["degree"]
        self.draft.delete_input = d["delete_input"]
        self.draft.current_layer = d["current_layer"]
        self.draft.preserve_tangents = d["preserve_tangents"]
        self.draft.last_report = d["last_report"]
        self.focus = snap["focus"]
        self.hover = snap["hover"]
        self.drag = snap["drag"]
        self._scroll = snap["scroll"]
        fe = snap["field_error"]
        self._field_error = (fe[0], fe[1]) if fe is not None else None
        self._error = snap["error"]
        self._feedback_text = snap["feedback_text"]
        self._feedback_is_error = snap["feedback_is_error"]
        self.fields = {rid: _FieldView(snap[rid]) for rid in _field_specs(self)}

    @property
    def field_error(self):
        return self._field_error

    @field_error.setter
    def field_error(self, value):
        payload = None if value is None else [str(value[0]), str(value[1])]
        self._apply_snapshot(_call(self._handle, _OP_SYNC_STATE, {"field_error": payload}))

    @property
    def error(self):
        return self._error

    @error.setter
    def error(self, value):
        self._apply_snapshot(_call(self._handle, _OP_SYNC_STATE, {"error": str(value)}))

    @property
    def scroll(self):
        return self._scroll

    @scroll.setter
    def scroll(self, value):
        self._apply_snapshot(_call(self._handle, _OP_SYNC_STATE, {"scroll": float(value)}))

    def destroy(self):
        if self._finalizer.alive:
            self._finalizer()
        self._handle = 0


def is_open():
    return _popup is not None


def _pane_area(ui):
    area = ui.active_pane_area()
    if area is None:
        areas = ui._view3d_areas()
        area = areas[0] if areas else None
    return area


def _window_region(area):
    if area is None:
        return None
    return next((r for r in area.regions if r.type == "WINDOW"), None)


def _pane_region(ui, key):
    if not any(ui._pane_key(area) == key for area in ui._view3d_areas()):
        return None
    return workspace_overlay.region(ui)


def open(ui):
    """Open the popup over the modeling workspace for the queued Rebuild window."""
    global _popup
    import bpy

    close(ui)
    window = ui._rebuild_window
    if window is None:
        return False
    if not ui._rebuild_source_current():
        ui._clear_rebuild_window()
        return False
    area = _pane_area(ui)
    if _window_region(area) is None:
        return False
    draft = Draft(ui._rebuild_last, surface=(window.get("kind") == "surface"))
    window["operator"] = draft
    if not hasattr(bpy.types.Window, "draw_handler_add"):
        ui.app_state.log("Rebuild: the centered dialog requires native window overlay support")
        return False
    handler = bpy.types.Window.draw_handler_add(_draw, (ui,), "POST_PIXEL")
    _release_pending[0] = False
    _popup = _Popup(ui._pane_key(area), draft, handler)
    ui._tag_redraw_viewports()
    return True


def close(ui):
    """Remove this popup's draw handler, release its Rust handle, and forget its draft."""
    global _popup
    st = _popup
    if st is None:
        return
    _popup = None
    st.destroy()
    import bpy

    bpy.types.Window.draw_handler_remove(st.handler)
    window = ui._rebuild_window
    if window is not None and window.get("operator") is st.draft:
        window["operator"] = None
    ui._tag_redraw_viewports()


def _counts_payload(ui):
    counts = (ui._rebuild_window or {}).get("counts")
    return None if counts is None else [[int(v) for v in row] for row in counts]


def _layout(st, ui, region_w, region_h, scroll=None):
    text, _bad = feedback(st)
    counts = (ui._rebuild_window or {}).get("counts")
    return layout(region_w, region_h, ui._ui_scale(), ui._text_width, text,
                  st.scroll if scroll is None else scroll,
                  current_labels(counts, surface=st.surface), surface=st.surface)


def _measure(ui, size):
    """Width of text in the field font. Trailing spaces count, as in printdialog."""
    guard = ui._text_width("|", size)
    return lambda t: (ui._text_width(t + "|", size) - guard) if t else 0.0


def _signature(st, ui):
    window = ui._rebuild_window or {}
    return _call(st._handle, _OP_SIGNATURE, {
        "window_message": window.get("message"),
        "preview_len": len(window.get("preview") or ()),
    })["signature"]


def _field_specs(st):
    return SURFACE_FIELDS if st.surface else FIELDS

def _check_specs(st):
    return SURFACE_CHECKS if st.surface else CHECKS

def _focus_order(st):
    return SURFACE_FOCUS_ORDER if st.surface else FOCUS_ORDER

def _dispatch_actions(st, ui, context, actions):
    for act in actions:
        kind = act["kind"]
        if kind == "counts_changed":
            ui._rebuild_counts_changed(st.draft, None, act["last_set"])
        elif kind == "clear_preview":
            if ui._rebuild_window is not None:
                ui._rebuild_window["preview"] = ()
                ui._rebuild_window["message"] = "Settings changed"
        elif kind == "set_clipboard":
            if act["text"] and context is not None:
                context.window_manager.clipboard = act["text"]
        elif kind == "execute_cancel":
            ui.NARWHAL_OT_rebuild_dialog.cancel(st.draft, None)
            close(ui)
            return
        elif kind == "execute_ok":
            st.draft.last_report = ""
            ui._rebuild_window["operator"] = st.draft
            result = ui.NARWHAL_OT_rebuild_dialog.execute(st.draft, context)
            if not st._handle or _popup is not st:
                return
            post = _call(st._handle, _OP_POST_OK_RESULT, {
                "finished": result == {"FINISHED"},
                "window_cleared": ui._rebuild_window is None,
                "last_report": st.draft.last_report,
            })
            st._apply_snapshot(post["state"])
            if any(a["kind"] == "close" for a in post["actions"]):
                close(ui)
                return


def handle_event(ui, event, context=None):
    """Consume an input event while the popup is open via Rust state machine."""
    st = _popup
    etype = getattr(event, "type", "")
    value = getattr(event, "value", "")
    ctrl = bool(getattr(event, "ctrl", False))
    alt = bool(getattr(event, "alt", False))
    shift = bool(getattr(event, "shift", False))
    ch = getattr(event, "ascii", "") or ""
    route_info = _call(0, _OP_CLASSIFY_EVENT, {
        "is_open": st is not None, "release_pending": _release_pending[0],
        "etype": etype, "value": value, "ctrl": ctrl, "alt": alt, "ascii": ch,
    })
    route = route_info["route"]
    if st is None:
        if route == "consume_release":
            _release_pending[0] = False
            return True
        return False
    if ui._rebuild_window is None or not ui._rebuild_source_current():
        close(ui)
        return False
    if not workspace_overlay.belongs_to(st.window_key):
        return False
    if route == "passthrough":
        return False
    region = _pane_region(ui, st.pane_key)
    if region is None:
        close(ui)
        return False
    if context is None:
        import bpy

        context = bpy.context
    before = _signature(st, ui)
    errors_before = (st.field_error, st.error)
    if route == "mouse":
        res = _call(st._handle, _OP_HANDLE_POINTER, {
            "region_w": float(region.width), "region_h": float(region.height),
            "scale": float(ui._ui_scale()), "counts": _counts_payload(ui),
            "etype": etype, "value": value,
            "x": float(event.mouse_x - region.x), "y": float(event.mouse_y - region.y),
            "shift": shift,
        }, measure_fn=ui._text_width)
        st._apply_snapshot(res["state"])
        _dispatch_actions(st, ui, context, res["actions"])
    elif route == "key":
        key_ch = (getattr(getattr(context, "window_manager", None), "clipboard", "") or ""
                  if route_info["needs_clipboard"] else route_info["ch"])
        res = _call(st._handle, _OP_HANDLE_KEY, {
            "region_w": float(region.width), "region_h": float(region.height),
            "scale": float(ui._ui_scale()), "counts": _counts_payload(ui),
            "kind": route_info["kind"], "ch": key_ch, "shift": shift,
        }, measure_fn=ui._text_width)
        st._apply_snapshot(res["state"])
        _dispatch_actions(st, ui, context, res["actions"])
    if _popup is None:
        if etype == "LEFTMOUSE" and value in ("PRESS", "DOUBLE_CLICK"):
            _release_pending[0] = True
        return True
    if (st.field_error, st.error) != errors_before and (st.field_error or st.error):
        res = _call(st._handle, _OP_SCROLL_FEEDBACK, {
            "region_w": float(region.width), "region_h": float(region.height),
            "scale": float(ui._ui_scale()), "counts": _counts_payload(ui),
        }, measure_fn=ui._text_width)
        st._apply_snapshot(res["state"])
    if _signature(st, ui) != before:
        ui._tag_redraw_viewports()
    return True


# ---------------------------------------------------------------------------
# drawing (reads state only; GPU/BLF host glue)
# ---------------------------------------------------------------------------

def _palette():
    """The app's tokens, read now so a theme change shows on the next paint."""
    dark = design.THEME == "dark"
    rgb = design.rgb01
    accent = rgb(design.ACCENT)
    return {
        "scrim": (0.0, 0.0, 0.0, 0.56) if dark else (18 / 255, 27 / 255, 41 / 255, 0.31),
        "shadow": (0.0, 0.0, 0.0) if dark else (23 / 255, 38 / 255, 60 / 255),
        "panel": rgb(design.PANEL_BG),
        "header": rgb(design.PANEL_HEADER_BG),
        "outline": rgb(design.PANEL_OUTLINE),
        "list": rgb(design.LIST_BG),
        "chip": rgb(design.CHIP_BG),
        "field": rgb(design.FIELD_BG),
        "border": rgb(design.BORDER),
        "border_strong": rgb(design.BORDER_STRONG),
        "accent": accent,
        "accent_faint": accent[:3] + (0.48,),
        "focus_glow": accent[:3] + (0.2,),
        "accent_soft": rgb(design.ACCENT_SOFT),
        "text": rgb(design.TEXT),
        "text_strong": rgb(design.TEXT_STRONG),
        "text_muted": rgb(design.TEXT_MUTED),
        "tool_hover": rgb(design.TOOL_HOVER),
        "on_accent": rgb(design.ACTIVE_TITLE_TEXT),
        "error": rgb(ERROR_INK["dark" if dark else "light"]),
        "white": (1.0, 1.0, 1.0, 1.0),
    }


def _brighten(color):
    """CSS ``filter: brightness(1.035)``."""
    return (min(1.0, color[0] * 1.035), min(1.0, color[1] * 1.035),
            min(1.0, color[2] * 1.035), color[3])


def _svg(cx, cy, k):
    """Map SVG icon coordinates (24-unit box, y down) to pixels about (cx, cy)."""
    return lambda x, y: (cx + (x - 12) * k, cy - (y - 12) * k)


def _dashed(points, dash, gap, width):
    """Tris for a stroked polyline drawn as dashes of `dash` on and `gap` off."""
    tris = []
    on, remaining = True, dash
    for (x0, y0), (x1, y1) in zip(points, points[1:]):
        length = math.hypot(x1 - x0, y1 - y0)
        t = 0.0
        while t < length:
            step = min(remaining, length - t)
            if on:
                a = (x0 + (x1 - x0) * t / length, y0 + (y1 - y0) * t / length)
                b = (x0 + (x1 - x0) * (t + step) / length, y0 + (y1 - y0) * (t + step) / length)
                tris += glyphs.segment(a[0], a[1], b[0], b[1], width)
            t += step
            remaining -= step
            if remaining <= 1e-9:
                on = not on
                remaining = dash if on else gap
    return tris


def _label(p, rect, text, size, color, align="left", max_w=None):
    width = rect.w if max_w is None else max_w
    shown = fit(text, width, size, p.text_width)
    tw = p.text_width(shown, size)
    if align == "center":
        x = rect.x + (rect.w - tw) / 2
    elif align == "right":
        x = rect.right - tw
    else:
        x = rect.x
    p.text(x, rect.y + rect.h / 2 - TEXT_BASE * size, shown, size, color)


def _ring(p, rect, radius, background, accent, s):
    """The keyboard focus ring: a 2 px accent band 2 px outside the control."""
    p.round(rect.x - 4 * s, rect.y - 4 * s, rect.right + 4 * s, rect.top + 4 * s,
            radius + 4 * s, accent)
    p.round(rect.x - 2 * s, rect.y - 2 * s, rect.right + 2 * s, rect.top + 2 * s,
            radius + 2 * s, background)


def _paint_header(lay, st, pal, p):
    s = lay.scale
    icon = lay.rects["icon"]
    p.round(icon.x, icon.y, icon.right, icon.top, 8 * s, pal["list"], pal["border"], s)
    f = _svg(icon.x + icon.w / 2, icon.y + icon.h / 2, s)
    p.glyph(glyphs.polyline([f(x, y) for x, y in
                             ((3, 17.7), (7.6, 10.5), (12.8, 13.6), (20.4, 5.3))], 1.7 * s),
            pal["accent"])
    p.glyph(_dashed([f(x, y) for x, y in ((3, 9), (9.3, 9), (13, 17), (20.5, 17))],
                    2 * s, 2 * s, 1.7 * s), pal["accent_faint"])
    for x, y in ((3, 17.7), (12.8, 13.6), (20.4, 5.3)):
        p.glyph(glyphs.disc(*f(x, y), 1.2 * s, segments=10), pal["accent"])
    _label(p, lay.rects["title"], "Rebuild", FS["title"] * s, pal["text_strong"])
    _label(p, lay.rects["subtitle"], SURFACE_SUBTITLE if st.surface else SUBTITLE, FS["sub"] * s, pal["text_muted"])
    close_r = lay.rects["close"]
    if st.focus == "close":
        _ring(p, close_r, 5 * s, pal["header"], pal["accent"], s)
    hovered = st.hover == "close"
    if hovered:
        p.round(close_r.x, close_r.y, close_r.right, close_r.top, 5 * s, pal["chip"])
    cx, cy, d = close_r.x + close_r.w / 2, close_r.y + close_r.h / 2, 4.5 * s
    p.glyph(glyphs.segment(cx - d, cy - d, cx + d, cy + d, 1.6 * s) +
            glyphs.segment(cx - d, cy + d, cx + d, cy - d, 1.6 * s),
            pal["text_strong"] if hovered else pal["text_muted"])


def _paint_field(lay, st, pal, p, rid, ui):
    s = lay.scale
    box = lay.rects[rid + "_box"]
    field = st.fields[rid]
    focused = st.focus == rid
    bad = st.field_error is not None and st.field_error[0] == rid
    border = (pal["error"] if bad else pal["accent"]
              if focused or st.hover == rid else pal["border_strong"])
    if focused:
        p.round(box.x - 2 * s, box.y - 2 * s, box.right + 2 * s, box.top + 2 * s,
                8 * s, pal["focus_glow"])
    p.round(box.x, box.y, box.right, box.top, 6 * s, pal["field"], border, s)
    size = FS["field"] * s
    tx = box.x + 9 * s
    measure = _measure(ui, size)
    if focused and field.selection() is not None:
        lo_, hi_ = field.selection()
        p.rect(tx + measure(field.text[:lo_]), box.y + 4 * s,
               tx + measure(field.text[:hi_]), box.top - 4 * s, pal["accent_soft"])
    p.text(tx, box.y + box.h / 2 - TEXT_BASE * size,
           fit(field.text, box.right - 9 * s - tx, size, p.text_width), size, pal["text_strong"])
    if focused:
        caret = tx + measure(field.text[:field.caret])
        p.rect(caret, box.y + 5 * s, caret + 1.5 * s, box.top - 5 * s, pal["text_strong"])


def _paint_check(lay, st, pal, p, rid):
    s = lay.scale
    attr, label = CHECKS[rid]
    row = lay.rects[rid]
    on = bool(getattr(st.draft, attr))
    box = Rect(row.x, row.y + (row.h - CHECK * s) / 2, CHECK * s, CHECK * s)
    if st.focus == rid:
        _ring(p, box, 4 * s, pal["panel"], pal["accent"], s)
    if on:
        p.round(box.x, box.y, box.right, box.top, 4 * s, pal["accent"], pal["accent"], s)
        cx, cy = box.x + box.w / 2, box.y + box.h / 2
        p.glyph(glyphs.polyline([(cx - 3.2 * s, cy + 0.2 * s), (cx - 1.0 * s, cy - 2.0 * s),
                                 (cx + 3.0 * s, cy + 2.6 * s)], 1.8 * s), pal["white"])
    else:
        p.round(box.x, box.y, box.right, box.top, 4 * s, pal["field"], pal["border_strong"], s)
    colour = pal["text_strong"] if st.hover == rid else pal["text"]
    _label(p, Rect(row.x + 24 * s, row.y, row.w - 24 * s, row.h), label, FS["label"] * s,
           colour)


def _paint_body(lay, st, pal, p, ui):
    s = lay.scale
    _label(p, lay.rects["mini"], "SURFACE SETTINGS" if st.surface else "CURVE SETTINGS",
           FS["mini"] * s, pal["text_muted"])
    for index, (rid, spec) in enumerate(_field_specs(st).items()):
        title_rect = lay.rects[rid + "_title"]
        hint = f"Min. {spec[2]}"
        hint_w = p.text_width(hint, FS["hint"] * s)
        _label(p, title_rect, spec[1], FS["label"] * s, pal["text_strong"],
               max_w=title_rect.w - hint_w - 6 * s)
        _label(p, title_rect, hint, FS["hint"] * s, pal["text_muted"], align="right")
        _paint_field(lay, st, pal, p, rid, ui)
        if index < len(lay.current) and lay.current[index]:
            _label(p, lay.rects[rid + "_current"], lay.current[index], FS["hint"] * s,
                   pal["text_muted"])
    for rid in _check_specs(st):
        _paint_check(lay, st, pal, p, rid)
    _paint_feedback(lay, st, pal, p)
    _paint_advanced(lay, pal, p)
    if lay.max_scroll > 0:
        thumb = max(18 * s, lay.body_h ** 2 / lay.content_h)
        travel = lay.body_h - thumb
        top = lay.body.top - travel * (lay.scroll / lay.max_scroll)
        p.rect(lay.body.right - 6 * s, top - thumb, lay.body.right - 3 * s, top,
               pal["text_muted"])


def _paint_feedback(lay, st, pal, p):
    if "feedback" not in lay.rects:
        return
    s = lay.scale
    r = lay.rects["feedback"]
    _text, bad = feedback(st)
    p.round(r.x, r.y, r.right, r.top, 5 * s, pal["list"], pal["border"], s)
    size, line_h = FS["feedback"] * s, FS["feedback"] * LINE * s
    colour = pal["error"] if bad else pal["text_muted"]
    for i, line in enumerate(lay.feedback):
        top = r.top - 9 * s - i * line_h
        p.text(r.x + 10 * s, top - line_h / 2 - TEXT_BASE * size,
               fit(line, r.w - 20 * s, size, p.text_width), size, colour)


def _paint_advanced(lay, pal, p):
    s = lay.scale
    r = lay.rects["advanced"]
    p.round(r.x, r.y, r.right, r.top, 7 * s, pal["list"], pal["border"], s)
    x, w = r.x + 11 * s, r.w - 22 * s
    title_h = FS["adv_title"] * LINE * s
    state_h = FS["adv_state"] * LINE * s
    title = Rect(x, r.top - 11 * s - title_h, w, title_h)
    _label(p, title, UNIMPLEMENTED, FS["adv_title"] * s, pal["text_strong"])
    state = Rect(x, title.y - 5 * s - state_h, w, state_h)
    k = 13 / 24 * s
    f = _svg(x + 6.5 * s, state.y + state_h / 2, k)
    cx, cy = f(12, 12)
    p.glyph(glyphs.arc(cx, cy, 8.5 * k, 0.0, 2 * math.pi, 1.8 * k), pal["text_muted"])
    p.glyph(glyphs.segment(*f(12, 10.5), *f(12, 16.5), 2 * k) + glyphs.disc(*f(12, 7.5), k),
            pal["text_muted"])
    _label(p, Rect(x + 20 * s, state.y, w - 20 * s, state_h), UNIMPLEMENTED_STATE,
           FS["adv_state"] * s, pal["text_muted"])


def _paint_footer(lay, st, pal, p):
    s = lay.scale
    for name, label in (("cancel", "Cancel"), ("ok", "OK")):
        r = lay.rects[name]
        primary = name == "ok"
        if st.focus == name:
            _ring(p, r, 6 * s, pal["panel"], pal["accent"], s)
        fill = pal["accent"] if primary else pal["chip"]
        if st.hover == name:
            fill = _brighten(fill)
        p.round(r.x, r.y, r.right, r.top, 6 * s, fill,
                pal["accent"] if primary else pal["border_strong"], s)
        _label(p, r, label, FS["button"] * s,
               pal["on_accent"] if primary else pal["text_strong"], align="center")


def paint_popup(ui, st, region_w, region_h, p):
    """Paint the popup with painter `p`. Reads `st` and `ui`; writes neither."""
    pal = _palette()
    lay = _layout(st, ui, region_w, region_h)
    s = lay.scale
    d, hd, ft, bd = lay.dialog, lay.header, lay.footer, lay.body
    p.begin()
    try:
        p.rect(0, 0, region_w, region_h, pal["scrim"])
        strength = 2.0 if design.THEME == "dark" else 1.0
        for grow, alpha in ((20, 0.035), (12, 0.05), (5, 0.07)):
            p.round(d.x - grow * s, d.y - (grow + 8) * s, d.right + grow * s,
                    d.top + (grow - 8) * s, (RADIUS + grow) * s,
                    pal["shadow"] + (min(1.0, alpha * strength),))
        p.round(d.x, d.y, d.right, d.top, RADIUS * s, pal["outline"])
        p.round(d.x + s, d.y + s, d.right - s, d.top - s, (RADIUS - 1) * s, pal["panel"])
        p.round(d.x + s, hd.y - RADIUS * s, d.right - s, d.top - s, (RADIUS - 1) * s,
                pal["header"])
        p.rect(d.x + s, hd.y - RADIUS * s, d.right - s, hd.y, pal["panel"])
        p.rect(d.x + s, hd.y - s, d.right - s, hd.y, pal["border"])
        p.rect(d.x + s, ft.top - s, d.right - s, ft.top, pal["border"])
        _paint_header(lay, st, pal, p)
        p.clip(bd.x, bd.y, bd.right, bd.top)
        try:
            _paint_body(lay, st, pal, p, ui)
        finally:
            p.unclip()
        _paint_footer(lay, st, pal, p)
    finally:
        p.end()


class _GpuPainter:
    """The real painter: the `ui` GPU helpers, with alpha blending and scissoring."""

    def __init__(self, ui, origin=(0, 0)):
        import gpu

        self.x, self.y = origin
        self.ui = ui
        self.gpu = gpu
        self.shader = ui._uniform_color_shader()
        if self.shader is None:
            raise RuntimeError("no flat colour shader for the Rebuild popup")

    def begin(self):
        self.gpu.state.blend_set("ALPHA")

    def end(self):
        self.gpu.state.blend_set("NONE")

    def rect(self, x0, y0, x1, y1, colour):
        self.shader.bind()
        self.ui._draw_rect(self.shader, x0 + self.x, y0 + self.y,
                           x1 + self.x, y1 + self.y, colour)

    def round(self, x0, y0, x1, y1, radius, fill, border=None, border_width=1.0):
        self.shader.bind()
        self.ui._draw_round_rect(self.shader, x0 + self.x, y0 + self.y,
                                 x1 + self.x, y1 + self.y, radius, fill, border, border_width)

    def glyph(self, tris, colour):
        self.ui._draw_glyph(self.shader, [(x + self.x, y + self.y) for x, y in tris], colour)
        self.gpu.state.blend_set("ALPHA")

    def text(self, x, y, text, size, colour):
        self.ui._draw_text(x + self.x, y + self.y, text, size, colour)
        self.gpu.state.blend_set("ALPHA")

    def text_width(self, text, size):
        return self.ui._text_width(text, size)

    def clip(self, x0, y0, x1, y1):
        self.gpu.state.scissor_test_set(True)
        self.gpu.state.scissor_set(int(x0 + self.x), int(y0 + self.y),
                                   max(0, int(math.ceil(x1 - x0))),
                                   max(0, int(math.ceil(y1 - y0))))

    def unclip(self):
        self.gpu.state.scissor_test_set(False)


def _draw(ui):
    """Native window POST_PIXEL: one dialog above the combined viewport workspace."""
    st = _popup
    if st is None:
        return
    if not workspace_overlay.belongs_to(st.window_key):
        return
    region = _pane_region(ui, st.pane_key)
    if region is None:
        return
    if ui._rebuild_window is None or not ui._rebuild_source_current():
        return
    try:
        paint_popup(ui, st, region.width, region.height, _GpuPainter(ui, (region.x, region.y)))
    except Exception as exc:  # noqa: BLE001
        print(f"[narwhal3d] rebuild popup draw failed: {exc!r}")
