"""Thin ctypes bridge to the Rust status-bar authority in ``narwhal_ui_core`` (#370).

All pane metadata, coordinate/compact formatting, cell layout sizing, layer
resolution, and click/right-click/unit/tolerance decisions live in
``native/ui_core/src/statusbar.rs``. Python owns only ctypes FFI marshalling;
missing or ABI-mismatched native libraries fail closed with ``RuntimeError``.
"""
from __future__ import annotations

import copy
import ctypes as C
import importlib.util
import json
import math
from pathlib import Path
import sys

KIND_TOGGLE = "toggle"
KIND_ALIGNMENT = "alignment"
KIND_READOUT = "readout"

_OP_MODEL = 0
_OP_RENDER_PANE = 1
_OP_COMPACT_COORDS = 2
_OP_LAYOUT_CELLS = 3
_OP_CLICK = 4
_OP_RIGHT_CLICK = 5
_OP_CONTEXT_MENU = 6
_OP_RESOLVE_LAYER = 7
_OP_CHOOSE_UNITS = 8
_OP_CHOOSE_TOLERANCE = 9
_OP_FORMAT_TOLERANCE = 10

_STATUS_OK = 0
_STATUS_SHORT = 3


class Pane:
    """Read-only projection of a Rust status-bar pane descriptor."""

    __slots__ = ("id", "label", "kind", "clickable", "width_chars")

    def __init__(self, id, label, kind, clickable, width_chars):
        self.id = id
        self.label = label
        self.kind = kind
        self.clickable = clickable
        self.width_chars = width_chars

    def __repr__(self):  # pragma: no cover - debugging aid
        return (f"Pane(id={self.id!r}, label={self.label!r}, "
                f"kind={self.kind!r}, clickable={self.clickable!r})")


_bound_lib = None


def _editor_module():
    if __package__:
        from . import native_textfield as _ed
        return _ed
    name = "_narwhal_native_textfield"
    mod = sys.modules.get(name)
    if mod is None:
        base = Path(__file__).parent if "__file__" in globals() else Path.cwd() / "narwhal3d"
        spec = importlib.util.spec_from_file_location(name, base / "native_textfield.py")
        if spec is None or spec.loader is None:
            raise RuntimeError("required native UI statusbar core loader is unavailable")
        mod = importlib.util.module_from_spec(spec)
        sys.modules[name] = mod
        spec.loader.exec_module(mod)
    return mod


def _library():
    global _bound_lib
    lib = _editor_module().library()
    if _bound_lib is lib:
        return lib
    try:
        lib.narwhal_ui_statusbar_abi.argtypes = []
        lib.narwhal_ui_statusbar_abi.restype = C.c_uint32
        if lib.narwhal_ui_statusbar_abi() != 1:
            raise RuntimeError("required native UI statusbar core ABI mismatch")
        lib.narwhal_ui_statusbar_eval.argtypes = [
            C.c_uint32, C.c_void_p, C.c_size_t, C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t),
        ]
        lib.narwhal_ui_statusbar_eval.restype = C.c_uint32
    except (AttributeError, OSError, RuntimeError) as exc:
        raise RuntimeError("required native UI statusbar core is unavailable") from exc
    _bound_lib = lib
    return lib


def _eval(op: int, payload: dict) -> dict:
    lib = _library()
    raw = json.dumps(payload, separators=(",", ":"), default=str).encode("utf-8")
    in_buf = C.create_string_buffer(raw, len(raw)) if raw else None
    out_cap = 4096
    out_buf = C.create_string_buffer(out_cap)
    required = C.c_size_t(0)
    rc = lib.narwhal_ui_statusbar_eval(op, in_buf, len(raw), out_buf, out_cap, C.byref(required))
    if rc == _STATUS_SHORT and required.value > out_cap:
        out_cap = required.value
        out_buf = C.create_string_buffer(out_cap)
        rc = lib.narwhal_ui_statusbar_eval(op, in_buf, len(raw), out_buf, out_cap, C.byref(required))
    if rc != _STATUS_OK:
        raise RuntimeError(f"native statusbar eval failed (op={op}, status={rc})")
    return json.loads(out_buf.raw[:required.value].decode("utf-8"))


def _coerce_coords(value):
    if value is None or isinstance(value, dict):
        return value
    return [float(value[0]), float(value[1]), float(value[2])]


def _coerce_state(state):
    if not state:
        return {}
    out = dict(state)
    if "coordinates" in out and out["coordinates"] is not None:
        out["coordinates"] = _coerce_coords(out["coordinates"])
    return out


_MODEL: dict | None = None
_MODEL_ATTRS: dict[str, object] | None = None
_PANE_BY_ID: dict[str, Pane] | None = None


def _model() -> dict:
    global _MODEL, _MODEL_ATTRS, _PANE_BY_ID
    if _MODEL is None:
        m = _eval(_OP_MODEL, {})
        pane_list = [
            Pane(p["id"], p["label"], p["kind"], bool(p["clickable"]), int(p["width_chars"]))
            for p in m["panes"]
        ]
        _PANE_BY_ID = {p.id: p for p in pane_list}
        _MODEL_ATTRS = {
            "COORD_FIELD_WIDTH": int(m["coord_field_width"]),
            "ALIGNMENTS": tuple(m["alignments"]),
            "PANES": pane_list,
            "STATUS_UNIT_OPTIONS": tuple(m["unit_options"]),
            "STATUS_TOLERANCES": tuple(float(v) for v in m["tolerances"]),
            "STATUSBAR_UNIMPLEMENTED": frozenset(m["unimplemented"]),
            "STATUSBAR_UNITS_PER_CHAR": float(m["units_per_char"]),
            "STATUSBAR_RIGHT_CLICK_MENUS": dict(m["right_click_menus"]),
        }
        _MODEL = m
    return _MODEL


def __getattr__(name: str):
    if name in (
        "COORD_FIELD_WIDTH",
        "ALIGNMENTS",
        "PANES",
        "STATUS_UNIT_OPTIONS",
        "STATUS_TOLERANCES",
        "STATUSBAR_UNIMPLEMENTED",
        "STATUSBAR_UNITS_PER_CHAR",
        "STATUSBAR_RIGHT_CLICK_MENUS",
    ):
        _model()
        return _MODEL_ATTRS[name]
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def pane(pane_id: str) -> Pane:
    _model()
    try:
        return _PANE_BY_ID[pane_id]
    except KeyError:
        res = _eval(_OP_RENDER_PANE, {"pane_id": str(pane_id), "state": {}})
        raise KeyError(res.get("message", f"unknown status-bar pane {pane_id!r}"))


def panes() -> list[Pane]:
    _model()
    return list(_MODEL_ATTRS["PANES"])


def pane_ids() -> list[str]:
    _model()
    return [p.id for p in _MODEL_ATTRS["PANES"]]


def is_clickable(pane_id: str) -> bool:
    return pane(pane_id).clickable


def pane_width_chars(pane_id: str) -> int:
    return pane(pane_id).width_chars


def coordinate_placeholder() -> str:
    return str(_model()["coordinate_placeholder"])


def compact_coordinates(value) -> str:
    return _eval(_OP_COMPACT_COORDS, {"coordinates": _coerce_coords(value)})["text"]


def render_pane_info(pane_id: str, state: dict) -> tuple[str, bool]:
    res = _eval(_OP_RENDER_PANE, {"pane_id": str(pane_id), "state": _coerce_state(state)})
    if not res.get("ok"):
        raise KeyError(res["message"])
    return res["text"], bool(res["active"])


def render(pane_id: str, state: dict) -> str:
    return render_pane_info(pane_id, state)[0]


def is_active(pane_id: str, state: dict) -> bool:
    return render_pane_info(pane_id, state)[1]


def screenshot_state() -> dict:
    return copy.deepcopy(_model()["screenshot_state"])


def layout_cells(state: dict, coordinate_slot_w: float, units_per_char: float,
                 unimplemented=None) -> list[dict]:
    payload = {
        "state": _coerce_state(state),
        "coordinate_slot_w": float(coordinate_slot_w),
        "units_per_char": float(units_per_char),
    }
    if unimplemented is not None:
        payload["unimplemented"] = sorted(unimplemented)
    return _eval(_OP_LAYOUT_CELLS, payload)["cells"]


def decide_click(pane_id: str, *, osnap_has_session: bool = False,
                 osnap_panel_visible: bool = False, layer_name: str | None = None,
                 unimplemented=None) -> dict:
    payload = {
        "pane_id": str(pane_id),
        "osnap_has_session": bool(osnap_has_session),
        "osnap_panel_visible": bool(osnap_panel_visible),
        "layer_name": layer_name,
    }
    if unimplemented is not None:
        payload["unimplemented"] = sorted(unimplemented)
    res = _eval(_OP_CLICK, payload)
    if not res.get("ok"):
        raise KeyError(res["message"])
    return res


def decide_right_click(pane_id: str) -> dict:
    res = _eval(_OP_RIGHT_CLICK, {"pane_id": str(pane_id)})
    if not res.get("ok"):
        raise KeyError(res["message"])
    return res


def decide_context_menu(pane_id: str) -> dict:
    res = _eval(_OP_CONTEXT_MENU, {"pane_id": str(pane_id)})
    if not res.get("ok"):
        raise KeyError(res["message"])
    return res


def resolve_layer_name(layer_names: list[str], selected_layer_indices: list[int]) -> str | None:
    return _eval(_OP_RESOLVE_LAYER, {
        "layer_names": list(layer_names),
        "selected_layer_indices": list(selected_layer_indices),
    })["layer"]


def decide_choose_units(unit, has_active_command: bool, current_unit: str | None) -> dict:
    return _eval(_OP_CHOOSE_UNITS, {
        "unit": "" if unit is None else str(unit),
        "has_active_command": bool(has_active_command),
        "current_unit": current_unit,
    })


def decide_choose_tolerance(value, has_active_command: bool) -> dict:
    if isinstance(value, bool):
        coerced = None
    elif isinstance(value, float) and not math.isfinite(value):
        coerced = str(value)
    elif isinstance(value, (int, float, str)):
        coerced = value
    else:
        coerced = None
    return _eval(_OP_CHOOSE_TOLERANCE, {
        "value": coerced,
        "has_active_command": bool(has_active_command),
    })


def format_tolerance(value: float) -> dict:
    return _eval(_OP_FORMAT_TOLERANCE, {"value": float(value)})
