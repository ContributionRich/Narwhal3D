"""Thin ctypes adapter to Rust AI dock panel policy and layout (`narwhal_ui_core`, #378).

Rust owns review-keyboard reachability, transcript scrolling/clamping/anchoring,
bubble geometry, click routing, panel chrome metrics, and palettes. Python keeps
only ctypes FFI marshaling and Blender BLF text-measurement callbacks.
"""
import ctypes as C
from functools import lru_cache
import importlib.util, json, sys
from pathlib import Path

if __package__:
    from . import native_text_layout as _ntl, native_textfield as _editor
else:
    def _load(mod_name, file_name):
        if mod_name not in sys.modules:
            spec = importlib.util.spec_from_file_location(mod_name, Path(__file__).with_name(file_name))
            mod = importlib.util.module_from_spec(spec); sys.modules[mod_name] = mod; spec.loader.exec_module(mod)
        return sys.modules[mod_name]
    _editor = _load("_narwhal_native_textfield", "native_textfield.py")
    _ntl = _load("_narwhal_native_text_layout", "native_text_layout.py")

_ROLES = {"user": 0, "assistant": 1, "status": 2}
_F2I = {None: 0, "approve": 1, "reject": 2}
_I2F = {0: None, 1: "approve", 2: "reject"}
_KEYS = {k: i + 1 for i, k in enumerate((
    "LEFTMOUSE", "RIGHTMOUSE", "MIDDLEMOUSE", "WHEELUPMOUSE", "WHEELDOWNMOUSE",
    "TAB", "RET", "NUMPAD_ENTER", "ESC", "HOME", "END", "PAGE_UP", "PAGE_DOWN",
    "UP_ARROW", "DOWN_ARROW"))}
_VALS = {"PRESS": 1, "REPEAT": 2}
_AST = {"connected": 1, "sending": 2, "awaiting_review": 3}
_SKEY = {1: "connected_build", 2: "connected_review", 3: "sending", 4: "awaiting_review", 5: "default"}
_EHIT = {("input", None): 5, ("button", "new"): 6, ("button", "mode"): 7, ("button", "settings"): 8, ("button", "send"): 10}
_R4, _U32, _U64, _F64, _VP, _SZ = C.c_double * 4, C.c_uint32, C.c_uint64, C.c_double, C.c_void_p, C.c_size_t
_TMAP = {"I": _U32, "Q": _U64, "d": _F64, "R": _R4}


def _st(name, fields):
    return type(name, (C.Structure,), {"_fields_": [(n, _TMAP[t]) for n, t in fields]})


_ReviewReq = _st("_ReviewReq", [(n, "I") for n in ("hp", "dm", "rf", "cf", "df", "comp", "key", "val", "rep", "in_tr")])
_ReviewReply = _st("_ReviewReply", [(n, "I") for n in ("handled", "redraw", "next_focus", "clr_comp", "clr_chat", "decision")])
_TrEventReq = _st("_TrEventReq", [(n, "I") for n in ("op", "open", "lay", "in_tr", "cf", "key", "val", "res")] + [(n, "d") for n in ("off", "ch", "vh", "sc")])
_TrEventReply = _st("_TrEventReply", [(n, "I") for n in ("handled", "redraw", "chat_focus", "comp_op")] + [("offset", "d")])
_ClickReq = _st("_ClickReq", [("x", "d"), ("y", "d")] + [(n, "R") for n in ("tr", "ap", "rj", "inp", "snd", "nw", "set", "md")] + [(n, "I") for n in ("pend", "hap", "hrj", "sndg", "cf", "hext", "ext", "res")])
_ClickReply = _st("_ClickReply", [(n, "I") for n in ("action", "next_chat_focus", "update_chat_focus", "clear_composer_focus", "redraw", "res")])
_ChromeReq = _st("_ChromeReq", [("sc", "d"), ("tr", "R"), ("mr", "R"), ("cr", "R"), ("ir", "R"), ("sr", "R"), ("tw", "d"), ("rx", "d"), ("ry", "d"), ("setr", "R"), ("ww", "d"), ("wh", "d"), ("fdx", "d"), ("fdy", "d")] + [(n, "I") for n in ("hset", "bld", "herr", "ast", "pend", "res")])
_ChromeReply = _st("_ChromeReply", [(n, "d") for n in ("heading_width", "switch_left", "switch_cy", "thumb_x", "connection_dot_x", "connection_dot_y", "connection_text_x", "connection_text_w", "settings_anchor_x", "settings_anchor_y", "chat_text_width_normal", "chat_text_width_status")] + [(n, "I") for n in ("title_visible", "mode_visible", "connection_visible", "input_visible", "send_is_cancel", "status_text_key", "status_max_lines", "res")])
_ItemIn = _st("_ItemIn", [("role", "I"), ("lines", "I"), ("max_w", "d")])
_ItemOut = _st("_ItemOut", [("role", "I"), ("res", "I"), ("left", "d"), ("top", "d"), ("width", "d"), ("bubble", "R"), ("padding", "d"), ("line_h", "d")])
_BoxItem = _st("_BoxItem", [("msg_id", "Q"), ("top", "d"), ("bubble", "R")])
_ViewReq = _st("_ViewReq", [("content_height", "d"), ("rect", "R"), ("offset", "d"), ("scale", "d")])
_VisibleOut = _st("_VisibleOut", [("index", "I"), ("res", "I"), ("screen_bubble", "R"), ("screen_top", "d")])
_ThumbOut = _st("_ThumbOut", [("visible", "I"), ("res", "I"), ("rect", "R")])
_AnchoredReq = _st("_AnchoredReq", [("oh", "d"), ("or_", "R"), ("nh", "d"), ("nr", "R"), ("off", "d")])
_bound = None


def library():
    global _bound
    lib = _editor.library()
    if lib is None:
        raise RuntimeError("AI panel requires the native UI core")
    if lib is _bound:
        return lib
    try:
        lib.narwhal_ui_ai_panel_abi.argtypes, lib.narwhal_ui_ai_panel_abi.restype = [], _U32
        if lib.narwhal_ui_ai_panel_abi() != 1:
            raise RuntimeError("AI panel ABI mismatch")
        for name, args in (
            ("narwhal_ui_ai_panel_tables_v1", [_VP, _SZ, C.POINTER(_SZ)]),
            ("narwhal_ui_ai_panel_review_event_v1", [_VP, _SZ, _VP, _SZ]),
            ("narwhal_ui_ai_panel_transcript_event_v1", [_VP, _SZ, _VP, _SZ]),
            ("narwhal_ui_ai_panel_click_v1", [_VP, _SZ, _VP, _SZ]),
            ("narwhal_ui_ai_panel_chrome_v1", [_VP, _SZ, _VP, _SZ]),
            ("narwhal_ui_ai_panel_transcript_layout_v1", [_F64, _F64, _VP, _SZ, _VP, _SZ, C.POINTER(_SZ), C.POINTER(_F64)]),
            ("narwhal_ui_ai_panel_transcript_view_v1", [_VP, _SZ, _VP, _SZ, _VP, _SZ, C.POINTER(_SZ), C.POINTER(_F64), _VP]),
            ("narwhal_ui_ai_panel_anchored_offset_v1", [_VP, _SZ, _VP, _SZ, _VP, _SZ, C.POINTER(_F64)]),
        ):
            fn = getattr(lib, name); fn.argtypes, fn.restype = args, _U32
    except (AttributeError, OSError, RuntimeError) as exc:
        raise RuntimeError(f"native AI panel ABI 1 unavailable: {exc}") from exc
    _bound = lib
    return lib


@lru_cache(maxsize=1)
def tables():
    lib, needed, actual = library(), _SZ(0), _SZ(0)
    if lib.narwhal_ui_ai_panel_tables_v1(None, 0, C.byref(needed)) not in (0, 3):
        raise RuntimeError("narwhal_ui_ai_panel_tables_v1 sizing failed")
    buf = (C.c_char * needed.value)()
    if lib.narwhal_ui_ai_panel_tables_v1(buf, needed.value, C.byref(actual)) != 0 or actual.value != needed.value:
        raise RuntimeError("narwhal_ui_ai_panel_tables_v1 read failed")
    raw = json.loads(bytes(buf[:actual.value]).decode("utf-8"))
    raw["palettes"] = {t: {k: tuple(v) for k, v in p.items()} for t, p in raw["palettes"].items()}
    return raw


PALETTES = tables()["palettes"]


def _r4(box):
    return _R4(*(float(v) for v in box)) if box is not None else _R4(0.0, 0.0, 0.0, 0.0)


def panel_chrome(scale=1.0, lay=None, region=None, window_size=(0.0, 0.0), fallback=(0.0, 0.0),
                 transcript_width=1.0, building=False, has_error=False, status="", has_action_pending=False):
    sr = next((r for i, r in lay.get("buttons", ()) if i == "settings"), None) if lay else None
    req = _ChromeReq(float(scale), _r4(lay.get("title") if lay else None), _r4(lay.get("mode_toggle") if lay else None),
                     _r4(lay.get("connection") if lay else None), _r4(lay.get("input") if lay else None),
                     _r4(lay.get("status") if lay else None), float(transcript_width),
                     float(region[0]) if region else 0.0, float(region[1]) if region else 0.0, _r4(sr),
                     float(window_size[0]), float(window_size[1]), float(fallback[0]), float(fallback[1]),
                     int(region is not None and sr is not None), int(bool(building)), int(bool(has_error)),
                     _AST.get(status, 0), int(bool(has_action_pending)), 0)
    out = _ChromeReply()
    if library().narwhal_ui_ai_panel_chrome_v1(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_chrome_v1 failed")
    return out


def status_message(status_key):
    return tables()["status_messages"].get(_SKEY.get(status_key, "default"), "")


def transcript_layout(messages, width, measure, scale=1.0):
    lib = library()
    if not messages:
        return {"items": [], "height": 0.0}
    chrome = panel_chrome(scale=scale, transcript_width=width)
    n, in_arr, lines_list = len(messages), (_ItemIn * len(messages))(), []
    sc = max(0.5, float(scale))
    sess = _ntl.NativeTextLayoutSession(_ntl.TextMetricEpoch(1, 1, 11.0, sc, 1, 1, 1, float(chrome.chat_text_width_normal)))
    try:
        for i, msg in enumerate(messages):
            role_id = _ROLES.get(msg.role)
            if role_id is None:
                raise ValueError("unsupported conversation role")
            tw = float(chrome.chat_text_width_status if role_id == 2 else chrome.chat_text_width_normal)
            ep = _ntl.TextMetricEpoch(1, 1, 11.0, sc, 1, 1, 1, tw)
            if sess.epoch != ep:
                sess.set_epoch(ep)
            lines = tuple(msg.text[a:b] for a, b in sess.wrap_spans(msg.text, tw, measure, epoch=ep))
            lines_list.append(lines)
            in_arr[i] = _ItemIn(role_id, len(lines), float(max((measure(l) for l in lines), default=0.0)))
    finally:
        sess.close()
    out_arr, out_cnt, out_h = (_ItemOut * n)(), _SZ(0), _F64(0.0)
    if lib.narwhal_ui_ai_panel_transcript_layout_v1(float(width), float(scale), in_arr, n, out_arr, n, C.byref(out_cnt), C.byref(out_h)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_transcript_layout_v1 failed")
    labels = tables()["role_labels"]
    items = [{"message": msg, "role": msg.role, "label": labels[msg.role], "left": o.left, "top": o.top,
              "width": o.width, "bubble": tuple(o.bubble), "lines": lines_list[i],
              "padding": o.padding, "line_h": o.line_h} for i, (msg, o) in enumerate(zip(messages, out_arr))]
    return {"items": items, "height": out_h.value}


def scroll_offset(offset, content_height, viewport_height):
    req, out = _TrEventReq(op=2, off=float(offset), ch=float(content_height), vh=float(viewport_height)), _TrEventReply()
    if library().narwhal_ui_ai_panel_transcript_event_v1(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)) != 0:
        raise RuntimeError("scroll_offset failed")
    return out.offset


def _box_items(items):
    arr = (_BoxItem * len(items))()
    for i, it in enumerate(items):
        arr[i] = _BoxItem(id(it["message"]), float(it["top"]), _r4(it["bubble"]))
    return arr, len(items)


def transcript_view(layout, box, offset=0, scale=1.0):
    items = layout["items"]
    arr, n = _box_items(items)
    req = _ViewReq(content_height=float(layout["height"]), rect=_r4(box), offset=float(offset), scale=float(scale))
    out_arr, out_cnt, out_off, thumb = (_VisibleOut * max(1, n))(), _SZ(0), _F64(0.0), _ThumbOut()
    if library().narwhal_ui_ai_panel_transcript_view_v1(
            C.byref(req), C.sizeof(req), arr if n else None, n, out_arr if n else None, n,
            C.byref(out_cnt), C.byref(out_off), C.byref(thumb)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_transcript_view_v1 failed")
    visible = [(items[out_arr[i].index], tuple(out_arr[i].screen_bubble), out_arr[i].screen_top) for i in range(out_cnt.value)]
    return visible, out_off.value, (tuple(thumb.rect) if thumb.visible else None)


def visible_items(layout, box, offset=0):
    visible, clamped, _ = transcript_view(layout, box, offset, 1.0)
    return visible, clamped


def anchored_offset(old, new, old_box, box, offset):
    if not offset:
        return 0.0
    o_arr, o_n = _box_items(old["items"])
    n_arr, n_n = _box_items(new["items"])
    req, out = _AnchoredReq(float(old["height"]), _r4(old_box), float(new["height"]), _r4(box), float(offset)), _F64(0.0)
    if library().narwhal_ui_ai_panel_anchored_offset_v1(
            C.byref(req), C.sizeof(req), o_arr if o_n else None, o_n, n_arr if n_n else None, n_n, C.byref(out)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_anchored_offset_v1 failed")
    return out.value


def scroll_key(key, offset, content_height, viewport_height, scale=1.0):
    req = _TrEventReq(op=1, key=_KEYS.get(key, 0), off=float(offset), ch=float(content_height), vh=float(viewport_height), sc=float(scale))
    out = _TrEventReply()
    if library().narwhal_ui_ai_panel_transcript_event_v1(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)) != 0:
        raise RuntimeError("scroll_key failed")
    return out.offset if out.handled else None


def review_event(has_pending, drawn_matches_pending, review_fits, current_focus, drawn_focus,
                 composer_focused, event_type, event_value, is_repeat, inside_transcript):
    req = _ReviewReq(int(bool(has_pending)), int(bool(drawn_matches_pending)), int(bool(review_fits)),
                     _F2I.get(current_focus, 0), _F2I.get(drawn_focus, 0), int(bool(composer_focused)),
                     _KEYS.get(event_type, 0), _VALS.get(event_value, 0), int(bool(is_repeat)), int(bool(inside_transcript)))
    out = _ReviewReply()
    if library().narwhal_ui_ai_panel_review_event_v1(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_review_event_v1 failed")
    return bool(out.handled), bool(out.redraw), _I2F.get(out.next_focus), bool(out.clr_comp), bool(out.clr_chat), out.decision


def transcript_event(panel_open, has_layout, inside_transcript, chat_focus, event_type,
                     event_value, chat_offset, content_height, viewport_height, scale):
    req = _TrEventReq(0, int(bool(panel_open)), int(bool(has_layout)), int(bool(inside_transcript)),
                      int(bool(chat_focus)), _KEYS.get(event_type, 0), _VALS.get(event_value, 0), 0,
                      float(chat_offset), float(content_height), float(viewport_height), float(scale))
    out = _TrEventReply()
    if library().narwhal_ui_ai_panel_transcript_event_v1(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_transcript_event_v1 failed")
    return bool(out.handled), bool(out.redraw), bool(out.chat_focus), out.comp_op, out.offset


def panel_click(x, y, lay, has_action_pending, approve_rect, reject_rect,
                is_sending, composer_focused, external_hit=None):
    btns = dict(lay.get("buttons", ()))
    req = _ClickReq(float(x), float(y), _r4(lay.get("transcript")), _r4(approve_rect), _r4(reject_rect),
                    _r4(lay.get("input")), _r4(btns.get("send")), _r4(btns.get("new")), _r4(btns.get("settings")),
                    _r4(lay.get("mode_toggle")), int(bool(has_action_pending)), int(approve_rect is not None),
                    int(reject_rect is not None), int(bool(is_sending)), int(bool(composer_focused)),
                    int(external_hit is not None), _EHIT.get(external_hit, 0) if external_hit is not None else 0, 0)
    out = _ClickReply()
    if library().narwhal_ui_ai_panel_click_v1(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)) != 0:
        raise RuntimeError("narwhal_ui_ai_panel_click_v1 failed")
    return out
