"""Trimmed popup host-boundary & failure-escrow smoke. Requires NARWHAL_UI_CORE_LIBRARY, no bpy.

Computational popup layout, 900-step trace, and stateful metrics tests live in
Rust (`native/ui_core/tests/{popup28_native,editor_popup_abi}.rs`). This suite
retains Python-only `shell_popup` / `native_popup` failure-escrow, hostile-reply,
payload-GC, `--legacy` refusal, and bounded `_tree` consumption assertions.
"""
import ctypes as C
import gc
import importlib.util
import io
import os
from pathlib import Path
import sys
from types import ModuleType, SimpleNamespace as NS
import unittest
from unittest.mock import patch
import weakref

ROOT = Path(os.environ.get("UI_CORE_POPUP_SOURCE", Path(__file__).resolve().parents[1]))
PKG = ModuleType("_popup_failure_smoke")
PKG.__path__ = [str(ROOT / "narwhal3d")]
sys.modules[PKG.__name__] = PKG


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


_load(PKG.__name__ + ".native_textfield", "narwhal3d/native_textfield.py")
native = _load(PKG.__name__ + ".native_popup", "narwhal3d/native_popup.py")
popup = _load(PKG.__name__ + ".shell_popup", "narwhal3d/shell_popup.py")


def _ev(kind, value="PRESS", pos=(0, 0)):
    return NS(type=kind, value=value, mouse_region_x=pos[0], mouse_region_y=pos[1],
              mouse_x=pos[0], mouse_y=pos[1], shift=False, ctrl=False, alt=False, oskey=False)


class PopupHostFailureSmokeTests(unittest.TestCase):
    def setUp(self):
        self.messages = []
        self.win = NS(width=1000, height=800, screen=NS(areas=[]))
        self.ctx = NS(window=self.win, region=NS(type="WINDOW", width=1000, height=800))
        PKG.ui = NS(_text_width=lambda t, s: len(t) * s, app_state=NS(log=self.messages.append))
        PKG.uiscale = NS(current=lambda: 1)
        popup._model = popup._window = None
        if hasattr(popup, "_failure_releases"):
            popup._failure_releases.clear()

    def tearDown(self):
        if popup._model is not None:
            popup._model.dispose()
        popup._model = popup._window = None
        if hasattr(popup, "_failure_releases"):
            popup._failure_releases.clear()

    def test_hostile_reply_reentry_payload_gc_and_retired_legacy_flag(self):
        drv = _load("_popup_gui_policy_smoke", "spike/test_ui_core_popup_gui.py")
        with patch.dict(sys.modules, {"fcntl": NS()}), patch.object(sys, "argv", ["test", "--legacy"]), \
                patch.object(drv.tempfile, "mkdtemp") as mk:
            with self.assertRaisesRegex(ValueError, "--legacy was retired"):
                drv.launch()
            mk.assert_not_called()

        m = native.NativePopup((1000, 800), 1.0)
        m.open([{"label": "a", "action": 1}], (100, 500), "T", lambda *a: None)
        orig = m.lib.narwhal_popup_apply

        def corrupt(*a):
            rc = orig(*a)
            C.cast(a[-2], C.POINTER(native.Reply)).contents.panels = 65
            return rc

        with patch.object(m.lib, "narwhal_popup_apply", side_effect=corrupt):
            with self.assertRaisesRegex(RuntimeError, "invalid popup reply"):
                m.handle_event(_ev("HOME"))
        with self.assertRaisesRegex(RuntimeError, "not replayed"):
            m.handle_event(_ev("LEFTMOUSE"))

        m2 = native.NativePopup((1000, 800), 1.0)
        m2.open([{"label": "a", "action": 1}], (100, 500), "T", lambda *a: None)
        m2.measure = lambda *a: m2.dispose()
        with self.assertRaisesRegex(RuntimeError, "recursive popup disposal"):
            m2.open([], (0, 0), "R", lambda *a: None)

        obj = type("Payload", (), {})()
        ref = weakref.ref(obj)
        m3 = native.NativePopup((1000, 800), 1.0)
        m3.open([{"label": "x", "action": obj}], (100, 500), "", lambda *a: None)
        del obj
        m3.close()
        gc.collect()
        self.assertIsNone(ref())
        m3.dispose()

    def test_shell_popup_failure_escrow_draw_guards_and_tree_bounds(self):
        with patch.object(popup, "register"):
            p = popup.open([{"label": "p", "children": [{"label": "bad", "action": 1}]}],
                           (100, 600), "F", lambda *a: None, context=self.ctx)
            p.measure = lambda t, s: (_ for _ in ()).throw(LookupError("metric boom")) if t == "bad" else 30
            self.assertTrue(popup.handle_event(_ev("HOME"), self.ctx))
            self.assertTrue(popup.handle_event(_ev("RIGHT_ARROW"), self.ctx))
            self.assertIsNone(popup._model)
            self.assertTrue(any("metric boom" in x for x in self.messages))
            self.assertTrue(popup.handle_event(_ev("HOME", "RELEASE"), self.ctx))
            self.assertTrue(popup.handle_event(_ev("RIGHT_ARROW", "RELEASE"), self.ctx))
            self.assertFalse(popup.handle_event(_ev("B"), self.ctx))

            p2 = popup.open([{"label": "leaf", "action": 1}], (100, 600), "F", lambda *a: None, context=self.ctx)
            p2.handle_event(_ev("HOME"))
            with patch.dict(sys.modules, {"blf": NS(), "gpu": NS(), "bpy": NS(context=self.ctx)}), \
                    patch.object(p2, "resize", side_effect=OSError("draw fail")):
                popup._draw_current()
            self.assertIsNone(popup._model)
            self.assertTrue(popup.handle_event(_ev("HOME", "RELEASE"), self.ctx))

            p3 = popup.open([{"label": "leaf", "action": 1}], (100, 600), "F", lambda *a: None, context=self.ctx)
            PKG.ui.app_state.log = lambda *_: (_ for _ in ()).throw(OSError("log fail"))
            with patch("sys.stderr", new_callable=io.StringIO) as err, \
                    patch.object(p3, "close", side_effect=OSError("close fail")):
                popup.close()
            self.assertIn("close fail", err.getvalue())

            p4 = popup.open([], (0, 0), "", lambda *a: None, window_size=(1000, 800))
            with patch.dict(sys.modules, {"bpy": NS(types=NS())}):
                popup.unregister()
            self.assertFalse(p4.is_open)

        pulled = []

        def gen():
            for i in range(native.MAX_ROWS + 2):
                pulled.append(i)
                if i == native.MAX_ROWS + 1:
                    raise AssertionError("unbounded consumption")
                yield {"label": "x"}

        with self.assertRaisesRegex(ValueError, "65536"):
            native._tree(gen())
        self.assertEqual(len(pulled), native.MAX_ROWS + 1)


if __name__ == "__main__":
    unittest.main()
