"""Trimmed popup host-boundary & failure-escrow smoke (NARWHAL_UI_CORE_LIBRARY, no bpy)."""
import ctypes as C, gc, importlib.util, io, os, sys, unittest, weakref
from pathlib import Path
from types import ModuleType, SimpleNamespace as NS
from unittest.mock import patch

REPO_ROOT = Path(__file__).resolve().parents[1]
SRC_ROOT = Path(os.environ.get("UI_CORE_POPUP_SOURCE", REPO_ROOT))
PKG = ModuleType("_popup_failure_smoke")
PKG.__path__ = [str(SRC_ROOT / "narwhal3d"), str(REPO_ROOT / "narwhal3d")]
sys.modules[PKG.__name__] = PKG
po, pd = patch.object, patch.dict
NOOP = lambda *a: None  # noqa: E731
LEAF = [{"label": "leaf", "action": 1}]
PARENT = [{"label": "parent", "children": [{"label": "bad", "action": 1}]}]
APP = "narwhal_popup_apply"
def _win(**kw): return NS(width=1000, height=800, screen=NS(areas=[]), **kw)


def _path(rel):
    p = SRC_ROOT / rel
    return p if p.exists() else REPO_ROOT / rel


def _load(name, rel):
    path = _path(rel)
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    exec(compile(path.read_text(encoding="utf-8"), str(path), "exec"), mod.__dict__)
    return mod


_load(PKG.__name__ + ".native_textfield", "narwhal3d/native_textfield.py")
native = _load(PKG.__name__ + ".native_popup", "narwhal3d/native_popup.py")
popup = _load(PKG.__name__ + ".shell_popup", "narwhal3d/shell_popup.py")


def _ev(k, v="PRESS", xy=(0, 0)):
    return NS(type=k, value=v, mouse_region_x=xy[0], mouse_region_y=xy[1],
              mouse_x=xy[0], mouse_y=xy[1], shift=False, ctrl=False, alt=False, oskey=False)


def _pt(m):
    r = m.panels[0].row_rects[0]
    return ((r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5)


class PopupHostFailureSmokeTests(unittest.TestCase):
    def _reset(self):
        popup._model = popup._window = None
        if hasattr(popup, "_failure_releases"):
            popup._failure_releases.clear()

    def setUp(self):
        self.models, self.messages = [], []
        self.win = _win()
        self.ctx = NS(window=self.win, region=NS(type="WINDOW", width=1000, height=800))
        PKG.ui = NS(_text_width=lambda t, s: len(t) * s, app_state=NS(log=self.messages.append))
        PKG.uiscale = NS(current=lambda: 1, valid_percent=lambda percent: True)
        self.reg = po(popup, "register")
        self.reg.start()
        # The failure escrow is under test, not painting: since A4 the shell popup paints
        # through the native painter, which these stubs (no window pointer) cannot host.
        self.paint = po(popup, "_native", return_value=False)
        self.paint.start()
        self._reset()

    def tearDown(self):
        for m in self.models:
            m.dispose()
        self._reset()
        self.reg.stop()
        self.paint.stop()

    def _err(self, exc, fn, rx=None):
        with (self.assertRaisesRegex(exc, rx) if rx else self.assertRaises(exc)):
            fn()

    def _np(self, rows=None, cb=NOOP):
        m = native.NativePopup((1000, 800), 1.0)
        self.models.append(m)
        return m.open(LEAF if rows is None else rows, (100, 500), "T", cb)

    def _open(self, cb=NOOP, rows=None, ctx=None):
        m = popup.open(PARENT if rows is None else rows, (100, 600), "F", cb, context=ctx or self.ctx)
        self.models.append(m)
        return m

    def _no_escape(self, fn):
        try:
            return fn()
        except Exception as exc:
            self.fail(f"boundary escaped: {exc!r}")

    def _send(self, k, v="PRESS", xy=(0, 0), ctx=None):
        return self._no_escape(lambda: popup.handle_event(_ev(k, v, xy), ctx or self.ctx))

    def _rel(self, k, xy=(0, 0), ctx=None):
        return self._send(k, "RELEASE", xy, ctx)

    def _break(self, m):
        calls = []
        def measure(t, s):
            calls.append(t)
            if t == "bad":
                raise LookupError("metric fail")
            return 30
        m.measure = measure
        return calls

    def _det(self, m):
        self.assertIsNone(popup._model)
        self.assertFalse(m.is_open)
        self.assertEqual(m.lib.narwhal_popup_destroy(m.handle), 2)
        self.assertEqual(len(self.messages), 1)
        self.assertIn("not replayed", self.messages[0])
        self.messages.clear()

    def test_native_adapter_faults_payload_gc_guards_and_legacy_refusal(self):
        eq, ok, no, err, rel, opn, np_ = self.assertEqual, self.assertTrue, self.assertFalse, self._err, self._rel, self._open, self._np
        drv = _load("_popup_gui_policy_smoke", "spike/test_ui_core_popup_gui.py")
        with pd(sys.modules, {"fcntl": NS()}), po(sys, "argv", ["t", "--legacy"]), po(drv.tempfile, "mkdtemp") as mk:
            err(ValueError, drv.launch, "--legacy was retired")
            mk.assert_not_called()
        with po(native, "library", return_value=None):
            err(RuntimeError, lambda: native.model((1000, 800), 1, None), "required native")
        calls = []
        m = np_([{"label": "dis", "action": 1, "enabled": False}, {"label": "sub", "children": [{"label": "ok", "action": 2}]}], lambda *a: calls.append(a))
        rows_ref = m.panels[0].rows
        m.handle_event(_ev("MOUSEMOVE", "NOTHING", _pt(m)))
        self.assertIs(m.panels[0].rows, rows_ref)
        m.handle_event(_ev("HOME"))
        eq(m.panels[0].selected, 0)
        w0 = m.panels[0].rect
        m.resize((300, 200))
        self.assertNotEqual(m.panels[0].rect, w0)
        m.handle_event(_ev("RET"))
        eq(calls, [(None, "dis: not implemented yet")])
        h = m.handle
        m.dispose()
        eq(m.lib.narwhal_popup_destroy(h), 2)
        m2 = np_()
        orig = m2.lib.narwhal_popup_apply
        def corrupt(*a):
            rc = orig(*a)
            C.cast(a[-2], C.POINTER(native.Reply)).contents.panels = 65
            return rc
        with po(m2.lib, APP, side_effect=corrupt):
            err(RuntimeError, lambda: m2.handle_event(_ev("HOME")), "invalid popup reply")
        err(RuntimeError, lambda: m2.handle_event(_ev("LEFTMOUSE")), "not replayed")
        m3 = np_()
        h3, orig3 = m3.handle, m3.lib.narwhal_popup_apply
        with po(m3.lib, APP, side_effect=lambda *a: (orig3(*a), (_ for _ in ()).throw(OSError("ffi")))):
            err(OSError, lambda: m3.handle_event(_ev("HOME")), "ffi")
        eq(m3.lib.narwhal_popup_destroy(h3), 2)
        m4 = np_()
        m4.measure = lambda *a: (m4.dispose(), 10.0)[1]
        err(RuntimeError, lambda: m4.open([], (0, 0), "R", NOOP), "recursive popup disposal")
        obj = type("P", (), {})()
        ref, m5 = weakref.ref(obj), np_([{"label": "x", "action": obj}])
        del obj
        m5.close()
        gc.collect()
        self.assertIsNone(ref())
        other = NS(window=_win(other=True))
        a = opn(rows=[])
        a.handle_event(_ev("BUTTON7MOUSE"))
        b = opn(rows=[])
        no(a.is_open)
        b.close()
        ok(rel("BUTTON7MOUSE"))
        b.open([], (0, 0), "", NOOP)
        b.handle_event(_ev("PEN"))
        opn(rows=[], ctx=other).close()
        no(rel("PEN") or rel("PEN", ctx=other))
        prev = opn(rows=LEAF)
        PKG.ui = NS(_text_width=lambda t, s: (_ for _ in ()).throw(LookupError("font")), app_state=NS(log=self.messages.append))
        err(LookupError, lambda: popup.open([], (100, 500), "", NOOP, context=NS(window=None), window_size=(1000, 800)), "font")
        self.assertIs(popup._model, prev)
        ok(prev.is_open)

    def test_shell_popup_failure_escrow_all_boundaries(self):
        ok, no, eq, send, rel, opn, det = self.assertTrue, self.assertFalse, self.assertEqual, self._send, self._rel, self._open, self._det
        H, R, L = "HOME", "RIGHT_ARROW", "LEFTMOUSE"
        m = opn()
        calls = self._break(m)
        ok(send(H) and send(R))
        det(m)
        ok(rel(H) and rel(R))
        no(rel(R) or send("B"))
        eq(calls.count("bad"), 1)
        m = opn()
        self._break(m)
        ok(send("MOUSEMOVE", "NOTHING", _pt(m)))
        det(m)
        no(rel(L))
        cb_calls = []
        def cb_repl(*a):
            cb_calls.append(a)
            opn(rows=[{"label": "repl", "action": 2}])
            raise LookupError("after replace")
        m = opn(cb_repl, LEAF)
        send(H)
        ok(send("RET"))
        self.assertIs(popup._model, self.models[-1])
        ok(self.models[-1].is_open and not m.is_open)
        eq(cb_calls, [(1, None)])
        popup.close()
        ok(rel(H) and rel("RET"))
        self.messages.clear()
        m = opn(lambda *a: (_ for _ in ()).throw(LookupError("cb")), LEAF)
        send(H)
        ok(send("RET"))
        det(m)
        ok(rel("RET") and not send("B"))
        m = opn(rows=LEAF)
        send(H)
        with po(m, "resize", side_effect=OSError("rsz")):
            ok(send(L))
        det(m)
        ok(rel(H) and rel(L))
        m = opn(rows=LEAF)
        pos = _pt(m)
        send(L, xy=pos)
        with po(m, "resize", side_effect=OSError("rel")):
            ok(rel(L, pos))
        det(m)
        no(rel(L, pos))
        m = opn(rows=LEAF)
        m.handle_event(_ev(H))
        with pd(sys.modules, {"blf": NS(), "gpu": NS(), "bpy": NS(context=self.ctx)}), po(m, "resize", side_effect=OSError("drw")):
            self._no_escape(popup._draw_current)
        det(m)
        ok(rel(H))
        m = opn()
        m.handle_event(_ev(H))
        with pd(sys.modules, {"bpy": NS(context=self.ctx)}), po(popup, "draw", side_effect=OSError("wdrw")):
            self._no_escape(popup._draw_window)
        det(m)
        ok(rel(H))
        m = opn()
        def draw_repl(*a):
            opn(rows=LEAF)
            raise OSError("wrepl")
        with pd(sys.modules, {"bpy": NS(context=self.ctx)}), po(popup, "draw", side_effect=draw_repl):
            popup._draw_window()
        self.assertIs(popup._model, self.models[-1])
        ok(popup.is_open() and not m.is_open)
        popup.close()
        self.messages.clear()
        m = opn()
        send(H)
        orig, seen = m.lib.narwhal_popup_apply, []
        with po(m.lib, APP, side_effect=lambda *a: (seen.append(1), orig(*a), (_ for _ in ()).throw(OSError("tx")))):
            ok(send("A"))
        det(m)
        eq(len(seen), 1)
        ok(rel(H) and rel("A"))
        m = opn()
        self._break(m)
        send(H)
        send(R)
        opn(rows=[])
        popup.close()
        other = NS(window=_win(other=True))
        no(rel(H, ctx=other))
        ok(rel(H))
        opn(rows=[], ctx=other)
        popup.close()
        no(rel(R, ctx=other))
        self.messages.clear()
        m = opn()
        m.handle_event(_ev(H))
        with po(m, "close", side_effect=OSError("cls")):
            popup.close()
        det(m)
        ok(rel(H))
        m = opn()
        self._break(m)
        PKG.ui.app_state.log = lambda *_: (_ for _ in ()).throw(OSError("log"))
        with patch("sys.stderr", new_callable=io.StringIO) as serr:
            send(H)
            ok(send(R))
        self.assertIn("metric fail", serr.getvalue())
        p4 = popup.open([], (0, 0), "", NOOP, window_size=(1000, 800))
        self.models.append(p4)
        with pd(sys.modules, {"bpy": NS(types=NS())}):
            popup.unregister()
        no(p4.is_open)

    def test_tree_bounds_flat_and_nested_pre_copy(self):
        for nested in (False, True):
            copied, pulled = [], []
            class Row:
                def keys(self): copied.append(1); return ["label"]
                def __getitem__(self, k): return "leaf"
            def rows():
                for i in range(native.MAX_ROWS + 2):
                    pulled.append(i)
                    if i == native.MAX_ROWS + 1: raise AssertionError("unbounded")
                    yield Row()
            src = [{"label": "p", "children": rows()}] if nested else rows()
            self._err(ValueError, lambda src=src: native._tree(src), "65536")
            b = native.MAX_ROWS - int(nested)
            self.assertEqual((len(copied), len(pulled)), (b, b + 1))


if __name__ == "__main__":
    unittest.main()
