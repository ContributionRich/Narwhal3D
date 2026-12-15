"""Fail-closed ctypes adapter for the Rust Bug Report panel model (#363).

Rust (`native/ui_core`: `report_panel` + `text_metrics`) owns layout, hit testing,
chip packing, click/drag/release/key transitions, exact-substring text layout,
report numbering, Markdown formatting, and GitHub issue URL generation.
Python keeps only ctypes marshaling, host filesystem I/O, and OS home expansion.
"""
from __future__ import annotations

import ctypes as C
from dataclasses import dataclass, field
import json
import os

from . import native_text_layout as _ntl, native_textfield as _ntf, textfield

CATEGORIES = (("bug", "Bug"), ("behavior", "Behavior"), ("idea", "Idea"),
              ("missing", "Missing feature"))
CHECKS = (("shot", "Include screenshot"), ("log", "Include session log"),
          ("ai", "Include AI diagnostics"),
          ("file", "Include current file"), ("usage", "Monitor usage (local)"))
REPORT_FILE, MAX_CHARS = "BUG_REPORTS.md", 8000
GITHUB_NEW_ISSUE = "https://github.com/ContributionRich/Narwhal3D/issues/new"
GITHUB_PREFILL_LIMIT = 3500

_CHECK_IDS = tuple(cid for cid, _ in CHECKS)
_STATE_FLAGS = ("include_shot", "include_log", "include_ai", "include_file", "monitor_usage")
_KEY_CODES = {k: i for i, k in enumerate((
    "char", "back", "delete", "enter", "submit", "paste", "esc", "select_all",
    "copy", "cut", "left", "right", "home", "end", "up", "down",
))}
_HIT_KINDS = {1: "category", 2: "box", 3: "check", 4: "button"}
_ACTIONS = {0: None, 1: "blur", 2: "focus", 3: "category_menu", 5: "submit",
            6: "clear", 7: "edited", 8: "moved", 9: "copy"}
_D4 = C.c_double * 4


class _CLayout(C.Structure):
    _fields_ = [("title", _D4), ("category", _D4), ("box_rect", _D4),
                ("checks", _D4 * 5), ("submit", _D4), ("status", _D4)]


class _CState(C.Structure):
    _fields_ = [("focus", C.c_uint32), ("flags", C.c_uint32),
                ("scroll", C.c_int64), ("goal_x", C.c_double), ("reserved", C.c_uint64)]


class _CAction(C.Structure):
    _fields_ = [("code", C.c_uint32), ("detail", C.c_uint32),
                ("editor_op", C.c_uint32), ("flags", C.c_uint32),
                ("result_i64", C.c_int64), ("view_rows", C.c_int64),
                ("view_line_h", C.c_double), ("view_x0", C.c_double),
                ("view_top", C.c_double), ("view_width", C.c_double)]


class _CChip(C.Structure):
    _fields_ = [("row", C.c_uint32), ("index", C.c_uint32),
                ("x", C.c_double), ("width", C.c_double)]


_bound = None


def _lib() -> C.CDLL:
    global _bound
    lib = _ntf.library()
    if lib is _bound:
        return lib
    d, u, i64, sz, vp = C.c_double, C.c_uint32, C.c_int64, C.c_size_t, C.c_void_p
    try:
        for fn, args in (
            ("narwhal_ui_report_panel_abi", []),
            ("narwhal_ui_report_panel_layout_v1", [d] * 5 + [C.POINTER(_CLayout), sz]),
            ("narwhal_ui_report_panel_interact_v1",
             [u, C.POINTER(_CLayout), sz, C.POINTER(_CState), sz, d, d, u, i64, i64, C.POINTER(_CAction), sz]),
            ("narwhal_ui_report_panel_chip_rows_v1",
             [d] * 3 + [C.POINTER(d), sz, C.POINTER(_CChip), sz, C.POINTER(sz)]),
            ("narwhal_ui_report_panel_text_op_v1", [u, vp, sz, vp, sz, C.POINTER(sz)]),
        ):
            sym = getattr(lib, fn)
            sym.argtypes, sym.restype = args, u
        if lib.narwhal_ui_report_panel_abi() != 1:
            raise RuntimeError("report panel ABI mismatch")
    except (AttributeError, OSError, RuntimeError) as exc:
        raise RuntimeError(f"native report panel ABI 1 unavailable: {exc}") from exc
    _bound = lib
    return lib


def _interact(op, cl=None, cs=None, x=0.0, y=0.0, flags=0, a0=0, a1=0) -> _CAction:
    act = _CAction()
    rc = _lib().narwhal_ui_report_panel_interact_v1(
        op, C.byref(cl) if cl is not None else None, C.sizeof(cl) if cl is not None else 0,
        C.byref(cs) if cs is not None else None, C.sizeof(cs) if cs is not None else 0,
        float(x), float(y), flags, int(a0), int(a1), C.byref(act), C.sizeof(act))
    if rc != 0:
        raise RuntimeError(f"report panel interact op {op} failed with status {rc}")
    return act


def _text_op(op: int, payload: str) -> str:
    lib, raw = _lib(), payload.encode("utf-8")
    in_buf = C.create_string_buffer(raw, len(raw)) if raw else None
    out_len, cap = C.c_size_t(0), max(256, len(raw) * 2 + 256)
    for _ in range(2):
        out_buf = (C.c_ubyte * cap)()
        rc = lib.narwhal_ui_report_panel_text_op_v1(op, in_buf, len(raw), out_buf, cap, C.byref(out_len))
        if rc == 0:
            return bytes(out_buf[:out_len.value]).decode("utf-8")
        if rc == 3 and out_len.value > cap:
            cap = int(out_len.value)
            continue
        raise RuntimeError(f"report panel text op {op} failed with status {rc}")
    raise RuntimeError(f"report panel text op {op} exceeded buffer retry")


def _json_op(op: int, **kw) -> str:
    return _text_op(op, json.dumps(kw, ensure_ascii=False))


@dataclass
class ReportState:
    text: str = ""
    category: str = "bug"
    focus: bool = False
    message: str = ""
    extra: dict = field(default_factory=dict)
    include_shot: bool = True
    include_log: bool = False
    include_ai: bool = False
    include_file: bool = False
    monitor_usage: bool = False


def field_of(state):
    f = state.extra.get("field")
    if f is None:
        f = textfield.TextField(state.text, multiline=True, max_chars=MAX_CHARS)
        state.extra["field"] = f
    elif f.text != state.text:
        f.set_text(state.text)
    return f


def _pack_state(st: ReportState) -> _CState:
    gx = st.extra.get("goal_x")
    flags = sum(1 << i for i, a in enumerate(_STATE_FLAGS) if getattr(st, a))
    flags |= (32 if st.extra.get("dragging") else 0) | (64 if gx is not None else 0)
    return _CState(int(bool(st.focus)), flags, int(st.extra.get("scroll", 0)),
                   float(gx) if gx is not None else 0.0, 0)


def _unpack_state(st: ReportState, cs: _CState) -> None:
    st.focus = bool(cs.focus)
    for i, a in enumerate(_STATE_FLAGS):
        setattr(st, a, bool(cs.flags & (1 << i)))
    if cs.flags & 32:
        st.extra["dragging"] = True
    else:
        st.extra.pop("dragging", None)
    if cs.flags & 64:
        st.extra["goal_x"] = float(cs.goal_x)
    else:
        st.extra.pop("goal_x", None)
    st.extra["scroll"] = int(cs.scroll)


def _pack_layout(lay: dict) -> _CLayout:
    cl = _CLayout()
    for key, attr in (("title", "title"), ("category", "category"), ("box", "box_rect"), ("status", "status")):
        setattr(cl, attr, _D4(*map(float, lay[key])))
    chk = dict(lay.get("checks", ()))
    for i, cid in enumerate(_CHECK_IDS):
        cl.checks[i] = _D4(*map(float, chk.get(cid, (0, 0, 0, 0))))
    cl.submit = _D4(*map(float, dict(lay.get("buttons", ())).get("submit", (0, 0, 0, 0))))
    return cl


def _epoch_for(st: ReportState, width: float, scale: float = 1.0, measure=None) -> _ntl.TextMetricEpoch:
    t_rev = int(getattr(getattr(getattr(field_of(st), "_native", None), "state", None), "text_revision", 1) or 1)
    f_rev = 1 if measure is None else (id(measure) & 0x7FFF_FFFF_FFFF_FFFF) or 1
    return _ntl.TextMetricEpoch(1, f_rev, 11.0, max(0.5, float(scale)), 1, 1, max(1, t_rev), float(width))


def text_layout_session(st: ReportState, epoch: _ntl.TextMetricEpoch) -> _ntl.NativeTextLayoutSession:
    sess = st.extra.get("_text_layout_session")
    if sess is None:
        sess = _ntl.NativeTextLayoutSession(epoch)
        st.extra["_text_layout_session"] = sess
    elif sess.epoch != epoch:
        sess.set_epoch(epoch)
    return sess


def wrap(text, width, measure, *, epoch: _ntl.TextMetricEpoch | None = None):
    ep = epoch or _ntl.TextMetricEpoch(1, (id(measure) & 0x7FFF_FFFF_FFFF_FFFF) or 1, 11.0, 1.0, 1, 1, 1, float(width))
    sess = _ntl.NativeTextLayoutSession(ep)
    try:
        spans = sess.wrap_spans(text, float(width), measure)
    finally:
        sess.close()
    return [text[s:e].rstrip(" ") for s, e in spans]


def chip_rows(width, labels, measure, gap, label_pad):
    n = len(labels)
    widths = (C.c_double * n)(*(float(measure(lb)) for lb in labels)) if n else None
    out, count = (_CChip * max(1, n))(), C.c_size_t(0)
    rc = _lib().narwhal_ui_report_panel_chip_rows_v1(
        float(width), float(gap), float(label_pad), widths, n, out, max(1, n), C.byref(count))
    if rc != 0:
        raise RuntimeError(f"report panel chip_rows failed with status {rc}")
    rows: list[list[tuple[int, float, float]]] = []
    for i in range(count.value):
        c = out[i]
        while len(rows) <= c.row:
            rows.append([])
        rows[c.row].append((int(c.index), float(c.x), float(c.width)))
    return rows


def layout(body, scale=1.0, measure=None):
    del measure
    out = _CLayout()
    rc = _lib().narwhal_ui_report_panel_layout_v1(*map(float, body), float(scale), C.byref(out), C.sizeof(out))
    if rc != 0:
        raise RuntimeError(f"report panel layout failed with status {rc}")
    return {
        "title": tuple(out.title),
        "category": tuple(out.category),
        "box": tuple(out.box_rect),
        "checks": [(cid, tuple(out.checks[i])) for i, cid in enumerate(_CHECK_IDS)],
        "buttons": [("submit", tuple(out.submit))],
        "status": tuple(out.status),
    }


def text_view(state, box, measure, scale=1.0, *, epoch: _ntl.TextMetricEpoch | None = None):
    cl, f = _CLayout(), field_of(state)
    cl.box_rect = _D4(*map(float, box))
    width = float(_interact(3, cl, _CState(), float(scale), 0.0, 0, 0, 1).view_width)
    ep = epoch if epoch is not None else _epoch_for(state, width, scale, measure=measure)
    sess = text_layout_session(state, ep)
    spans = sess.wrap_spans(f.text, width, measure, epoch=ep)
    _cx, caret_line = sess.caret_xy(spans, f.text, f.caret, measure, epoch=ep)
    cs = _pack_state(state)
    act = _interact(3, cl, cs, float(scale), 0.0, 0, caret_line, len(spans))
    _unpack_state(state, cs)
    return {
        "spans": spans, "first": int(act.result_i64), "rows": int(act.view_rows),
        "line_h": float(act.view_line_h), "x0": float(act.view_x0),
        "top": float(act.view_top), "width": float(act.view_width),
        "epoch": ep, "session": sess,
    }


def _view_session(state, view, measure, epoch):
    sess, ep = view.get("session"), (epoch if epoch is not None else view.get("epoch"))
    if sess is None or ep is None:
        ep = _epoch_for(state, view["width"], measure=measure)
        sess = text_layout_session(state, ep)
    return sess, ep


def index_at_point(state, view, x, y, measure, *, epoch: _ntl.TextMetricEpoch | None = None):
    act = _interact(4, None, _CState(0, 0, int(view["first"]), float(y), 0), view["top"], view["line_h"])
    sess, ep = _view_session(state, view, measure, epoch)
    return sess.index_at(view["spans"], field_of(state).text, float(x) - float(view["x0"]),
                         int(act.result_i64), measure, epoch=ep)


def selection_rects(state, view, measure, *, epoch: _ntl.TextMetricEpoch | None = None):
    f = field_of(state)
    sel = f.selection()
    if sel is None:
        return []
    sess, ep = _view_session(state, view, measure, epoch)
    return sess.selection_rects(view["spans"], f.text, sel, measure, epoch=ep)


def caret_xy(state, view, measure, *, epoch: _ntl.TextMetricEpoch | None = None):
    f = field_of(state)
    sess, ep = _view_session(state, view, measure, epoch)
    return sess.caret_xy(view["spans"], f.text, f.caret, measure, epoch=ep)


def hit(lay, x, y):
    act = _interact(0, _pack_layout(lay), None, x, y)
    kind = _HIT_KINDS.get(act.code)
    if kind is None:
        return None
    if kind == "check":
        return ("check", _CHECK_IDS[act.detail])
    if kind == "button":
        return ("button", "clear" if act.detail == 1 else "submit")
    return (kind, None)


def click(state, lay, x, y, view=None, measure=None, shift=False, log_ok=True, *,
          epoch: _ntl.TextMetricEpoch | None = None):
    cs = _pack_state(state)
    flags = int(bool(log_ok)) | (2 if (view is not None and measure is not None) else 0)
    act = _interact(1, _pack_layout(lay), cs, x, y, flags)
    _unpack_state(state, cs)
    if act.code == 4:
        return f"check:{_CHECK_IDS[act.detail]}"
    if act.code == 2 and (act.flags & 1):
        field_of(state).set_caret(index_at_point(state, view, x, y, measure, epoch=epoch), select=shift)
    elif act.code == 6:
        state.text, state.message = "", ""
        field_of(state)
    return _ACTIONS.get(act.code)


def drag(state, view, x, y, measure, *, epoch: _ntl.TextMetricEpoch | None = None):
    if not _interact(5, None, _pack_state(state)).code:
        return False
    f = field_of(state)
    before = (f.anchor, f.caret)
    f.set_caret(index_at_point(state, view, x, y, measure, epoch=epoch), select=True)
    return (f.anchor, f.caret) != before


def release(state):
    cs = _pack_state(state)
    _interact(6, None, cs)
    _unpack_state(state, cs)


def key(state, kind, char="", shift=False, measure=None, width=None, *,
        scale=1.0, epoch: _ntl.TextMetricEpoch | None = None):
    kcode = _KEY_CODES.get(kind)
    if kcode is None:
        return None
    f = field_of(state) if state.focus else None
    has_mw = measure is not None and width is not None
    spans = sess = ep = None
    cx, cline, scnt = 0.0, 0, 0
    if state.focus and kind in ("up", "down") and has_mw and f is not None:
        ep = epoch if epoch is not None else _epoch_for(state, float(width), scale, measure=measure)
        sess = text_layout_session(state, ep)
        spans = sess.wrap_spans(f.text, float(width), measure, epoch=ep)
        cx, cline = sess.caret_xy(spans, f.text, f.caret, measure, epoch=ep)
        scnt = len(spans)
    cs = _pack_state(state)
    saved_scroll = cs.scroll
    if kind in ("up", "down"):
        cs.scroll = scnt
    act = _interact(2, None, cs, cx, 0.0, int(bool(shift)) | (2 if has_mw else 0), kcode, cline)
    cs.scroll = saved_scroll
    _unpack_state(state, cs)
    res = _ACTIONS.get(act.code)
    if f is None or act.editor_op == 0:
        return res
    op = act.editor_op
    if op == 1: f.backspace()
    elif op == 2: f.delete()
    elif op == 3: f.select_all()
    elif op == 4: state.extra["clipboard"] = f.selected_text()
    elif op == 5: state.extra["clipboard"] = f.cut()
    elif op in (6, 7): f.move(-1 if op == 6 else 1, select=shift)
    elif op == 8: f.home(select=shift)
    elif op == 9: f.end(select=shift)
    elif op == 10 and (act.flags & 2) and sess is not None and spans is not None:
        f.set_caret(sess.index_at(spans, f.text, float(act.view_x0), int(act.result_i64),
                                  measure, epoch=ep), select=shift)
    elif op in (11, 12, 13):
        add = "\n" if op == 12 else char
        if not f.insert(add) and add:
            state.message = f"a report is limited to {MAX_CHARS} characters"
    state.text = f.text
    return res


def report_dir(root):
    return os.environ.get("NARWHAL3D_REPORT_DIR") or os.path.join(root, "bug_reports")


def _read_int(folder, op, default):
    path = os.path.join(folder, REPORT_FILE)
    if not os.path.exists(path):
        return default
    with open(path, encoding="utf-8") as fh:
        return int(_text_op(op, fh.read()))


def next_number(folder):
    return _read_int(folder, 0, 1)


def count_open(folder):
    return _read_int(folder, 1, 0)


def file_rel(number):
    return _json_op(2, number=int(number), sep=os.sep)


def format_report(number, when, category, text, context, shot_rel=None, log_lines=None,
                  doc_rel=None, doc_error=None, ai_diagnostics=None):
    ctx = [[str(k), [str(x) for x in v] if isinstance(v, (list, tuple)) else str(v)] for k, v in context]
    return _json_op(
        3, number=int(number), when=str(when), category=str(category), text=str(text),
        context=ctx, shot_rel=None if shot_rel is None else str(shot_rel),
        log_lines=None if log_lines is None else [str(ln) for ln in log_lines],
        doc_rel=None if doc_rel is None else str(doc_rel),
        doc_error=None if doc_error is None else str(doc_error),
        ai_diagnostics=None if ai_diagnostics is None else str(ai_diagnostics))


def write_report(folder, entry):
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, REPORT_FILE)
    new = not os.path.exists(path)
    with open(path, "a", encoding="utf-8") as fh:
        if new:
            fh.write("# User reports\n\nSubmitted from the application's report panel. Newest entries appear last.\n\n---\n\n")
        fh.write(entry)
    return path


def github_title(category, text):
    return _json_op(4, category=str(category), text="" if text is None else str(text))


def github_body(entry, home=None):
    raw_home = home or "~"
    resolved = raw_home if (home is not None and raw_home.startswith("/")) else os.path.abspath(os.path.expanduser(raw_home))
    return _json_op(5, entry="" if entry is None else str(entry), home=resolved)


def github_issue_url(category, text, body, limit=GITHUB_PREFILL_LIMIT):
    return _json_op(6, category=str(category), text="" if text is None else str(text),
                    body="" if body is None else str(body), limit=int(limit))
