"""Trimmed ui_core host-adapter smoke. Requires NARWHAL_UI_CORE_LIBRARY, no bpy.

Computational, ABI, layout, and text-metrics tests live in Rust under
`native/ui_core/tests/`. This suite retains Python-only loader/stale-library
refusal across all five production ui_core adapters plus editor/layout/text-metric
ctypes boundary assertions.
"""
import ast
import copy
import ctypes as C
import gc
import importlib.util
import math
import os
from pathlib import Path
import sys
from types import ModuleType, SimpleNamespace as NS
import unittest
from unittest.mock import patch
import weakref

from ui_golden_data import GOLDEN_PATH, load_data

ROOT = Path(os.environ.get("UI_CORE_SOURCE_DIR", Path(__file__).resolve().parents[1]))
ENV = "NARWHAL_UI_CORE_LIBRARY"
PKG = ModuleType("_ui_core_host_smoke")
PKG.__path__ = [str(ROOT / "narwhal3d")]
sys.modules[PKG.__name__] = PKG


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


tf = _load("_ui_smoke_tf", "narwhal3d/textfield.py")
ed = sys.modules["_narwhal_native_textfield"]
nt = _load(PKG.__name__ + ".native_textfield", "narwhal3d/native_textfield.py")
np = _load(PKG.__name__ + ".native_popup", "narwhal3d/native_popup.py")
cb = _load("_ui_smoke_cb", "narwhal3d/native_cmdbar.py")
cp = _load("_ui_smoke_cp", "narwhal3d/native_completion_layout.py")
tm = _load("_ui_smoke_tm", "narwhal3d/native_text_layout.py")


def _state(f):
    return f.text, f.caret, f.anchor, f.multiline, f.max_chars


class UiCoreHostAdapterSmokeTests(unittest.TestCase):
    def test_no_bpy_and_all_five_adapters_load_and_refuse_stale(self):
        self.assertNotIn("bpy", sys.modules)
        self.assertEqual(ed.library().narwhal_editor_abi(), 1)
        self.assertEqual(np.library().narwhal_popup_abi(), 1)
        self.assertEqual(cb.library().narwhal_ui_cmdbar_abi(), 1)
        self.assertEqual(cp.library().narwhal_ui_completion_abi(), 1)
        self.assertEqual(tm.library().narwhal_ui_text_layout_abi(), 1)

        stale = NS(**{k: (lambda: 99) for k in (
            "narwhal_editor_abi", "narwhal_popup_abi", "narwhal_ui_cmdbar_abi",
            "narwhal_ui_completion_abi", "narwhal_ui_text_layout_abi")})

        with patch.object(ed, "_loaded_library", None), patch.dict(os.environ, {ENV: "/missing/ui.so"}):
            with self.assertRaises(RuntimeError):
                tf.TextField("preserve")
        with patch.object(ed, "_loaded_library", None), patch.object(C, "CDLL", return_value=stale), \
                patch.dict(os.environ, {ENV: "stale"}):
            with self.assertRaises(RuntimeError):
                tf.TextField("preserve")
        with patch.object(ed, "library", return_value=None):
            with self.assertRaisesRegex(RuntimeError, "required native"):
                tf.TextField("a\r\nb")
        with patch.object(ed, "_loaded_library", None), patch.object(Path, "is_file", return_value=False), \
                patch.dict(os.environ, {}, clear=True):
            with self.assertRaisesRegex(RuntimeError, "required native"):
                ed.library()
        with patch.object(ed.unicodedata, "unidata_version", "99.0.0"):
            with self.assertRaisesRegex(RuntimeError, "unsupported Unicode"):
                tf.TextField("abc")

        with patch.object(np, "library", return_value=None):
            with self.assertRaisesRegex(RuntimeError, "required native"):
                np.model((1000, 800), 1, None)
        with patch.object(nt, "_loaded_library", None), patch.dict(os.environ, {ENV: "/missing/no.so"}):
            with self.assertRaisesRegex(RuntimeError, "cannot load"):
                np.model((1000, 800), 1, None)
        with patch.object(nt, "library", return_value=NS()):
            with self.assertRaisesRegex(RuntimeError, "popup core"):
                np.library()

        for mod in (cb, cp):
            with patch.object(mod, "_bound", None), patch.object(mod._editor, "library", return_value=stale):
                with self.assertRaises(RuntimeError):
                    mod.library()
        with patch.object(tm, "_loaded_library", None), patch.object(C, "CDLL", return_value=stale), \
                patch.dict(os.environ, {ENV: "stale"}):
            with self.assertRaises(RuntimeError):
                tm.library()

    def test_editor_properties_coercions_hooks_faults_and_layer_ast(self):
        f = tf.TextField("abc")
        owner = f._native
        f.caret, f.anchor, f.text, f.max_chars, f.multiline = 1, 2, "x\x00\r\ud800", 2, True
        self.assertEqual(_state(f), ("x\x00\r\ud800", 1, 2, True, 2))
        self.assertIs(f._native, owner)
        self.assertNotIn("text", f.__dict__)
        f.anchor, f.caret, f.max_chars, f.multiline = None, True, True, 0
        self.assertEqual(_state(f)[1:], (1, None, False, 1))

        for k, v, err in (("caret", -1, ValueError), ("caret", 99, ValueError), ("anchor", "1", TypeError),
                          ("max_chars", 2.5, TypeError), ("max_chars", 2**90, OverflowError),
                          ("text", None, TypeError), ("text", b"abc", TypeError)):
            g = tf.TextField("abc")
            before, calls = _state(g), g._native.calls
            with self.assertRaises(err):
                setattr(g, k, v)
            self.assertEqual((_state(g), g._native.calls), (before, calls))

        g = tf.TextField("abcd")
        g.set_caret(1, True)
        with self.assertRaises(ValueError):
            g.set_caret("bad", True)
        self.assertEqual(g.selection(), (1, 4))
        h = tf.TextField(b"ab", multiline=1, max_chars=True)
        self.assertEqual(_state(h), ("b", 1, None, True, 1))
        h.max_chars = None
        h.set_text(None)
        self.assertEqual(h.text, "None")

        class Coerce:
            def __str__(self):
                g.set_caret(0)
                return "X"

        g.insert(Coerce())
        self.assertEqual(_state(g)[:3], ("Xabcd", 1, None))

        class Sub(tf.TextField):
            def set_text(self, text):
                self.tag = "sub"
                super().set_text(str(text).upper())

        s = Sub("ab")
        for c in (copy.copy(s), copy.deepcopy(s)):
            self.assertIs(type(c), Sub)
            self.assertEqual((c.text, c.tag), ("AB", "sub"))
            self.assertNotEqual(c._native.state.handle, s._native.state.handle)

        p = tf.TextField("hello")
        cached = p.text
        p.move(-1)
        self.assertIs(p.text, cached)
        for ver in ("15.1.0", "16.0.0"):
            with patch.object(ed.unicodedata, "unidata_version", ver):
                self.assertEqual(bool(tf.TextField("a\u0085b", True)._native.state.flags & 8), ver == "16.0.0")
        ref = weakref.ref(p._native)
        del p
        gc.collect()
        self.assertIsNone(ref())

        cl = tf.TextField("closed")
        cl._native.close()
        for fn in (lambda: cl.text, lambda: cl.insert("x"), lambda: copy.copy(cl)):
            with self.assertRaises(RuntimeError):
                fn()

        for fld in ("length", "caret", "handle", "revision", "text_revision", "inserted"):
            hf = tf.TextField("abc")
            real = hf._native.lib
            entries = 0

            def bad_edit(*a, real=real, fld=fld):
                nonlocal entries
                entries += 1
                rc = real.narwhal_editor_edit(*a)
                setattr(a[-2]._obj, fld, 0 if "revision" in fld else (1 << 40))
                return rc

            hf._native.lib = NS(narwhal_editor_edit=bad_edit)
            with self.assertRaises(RuntimeError):
                hf.insert("X")
            with self.assertRaises(RuntimeError):
                hf.insert("Y")
            self.assertEqual(entries, 1)

        for op in ("edit", "read"):
            tr = tf.TextField("abc")
            real = tr._native.lib

            def boom_edit(*a, real=real):
                real.narwhal_editor_edit(*a)
                raise OSError("boom")

            if op == "read":
                tr.insert("X")
            tr._native.lib = NS(narwhal_editor_edit=boom_edit,
                                narwhal_editor_read=lambda *a: (_ for _ in ()).throw(OSError("boom")))
            with self.assertRaises(OSError):
                tr.insert("X") if op == "edit" else tr.text
            self.assertTrue(tr._native.failed)
            with self.assertRaises(RuntimeError):
                tr.text

        lim = tf.TextField("abcd")
        with patch.object(ed, "LIMIT", 3):
            with self.assertRaises(OverflowError):
                lim.insert("abcd")
            with self.assertRaises(RuntimeError):
                copy.copy(lim)

        tree = ast.parse((ROOT / "narwhal3d/ui.py").read_text(encoding="utf-8"))
        names = {"layer_rename_begin", "layer_rename_editing", "layer_rename_cancel", "layer_rename_key"}
        nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
        self.assertEqual(len(nodes), len(names))
        ns = dict(textfield=tf, _layer_edit=None, _tag_redraw_bands=lambda: None)
        exec(compile(ast.Module(body=nodes, type_ignores=[]), "ui.py:layer", "exec"), ns)
        self.assertTrue(ns["layer_rename_begin"]("Original"))
        lf = ns["_layer_edit"]["field"]
        self.assertIsNotNone(lf._native)
        ns["layer_rename_key"]("paste", "New\r\nlayer😀")
        self.assertEqual(lf.text, "New layer😀")
        ns["layer_rename_key"]("left", shift=True)
        ns["layer_rename_key"]("back")
        self.assertEqual(lf.text, "New layer")
        ns["layer_rename_key"]("esc")
        self.assertFalse(ns["layer_rename_editing"]())

    def test_cmdbar_completion_text_metrics_and_golden_digest_boundaries(self):
        lay = cb.CmdbarLayout()
        try:
            s1, s2 = lay.publish(width=400.0, height=94.0), lay.publish(width=500.0, height=94.0)
            with self.assertRaises(cb.StaleSnapshotError):
                s1.read_items()
            with self.assertRaises(ValueError):
                s2.hit(math.nan, 10.0)
            with self.assertRaises(ValueError):
                lay.publish(width=400.0, height=94.0, segments=[("A", "A")], measure=None)
            for kw in ({"history_count": -1}, {"scroll_offset": -1}, {"max_completions": -1}):
                with self.assertRaises(ValueError):
                    lay.publish(width=400.0, height=94.0, **kw)
        finally:
            lay.close()

        cl = cp.CompletionLayout()
        base = dict(anchor_x=0.0, anchor_y=200.0, bounds_width=600.0, bounds_height=200.0)
        try:
            c1, c2 = cl.publish(entries=["A"], **base), cl.publish(entries=["B"], **base)
            with self.assertRaises(cp.StaleSnapshotError):
                c1.read_items()
            with self.assertRaises(AttributeError):
                c2.revision = 1
            with self.assertRaises(ValueError):
                cl.publish(entries=["A"], measure=None, auto_width=True, **base)
            for kw in ({"max_rows": -1}, {"scroll_offset": -1}):
                with self.assertRaises(ValueError):
                    cl.publish(**base, **kw)
            for kw in ({"max_rows": (1 << 64) + 1}, {"scroll_offset": 1 << 64}, {"highlighted_index": 1 << 63}):
                with self.assertRaises(OverflowError):
                    cl.publish(**base, **kw)
            seen = []
            with self.assertRaises(OverflowError):
                cl.publish(entries=(f"C{i}" for i in range(5000)),
                           measure=lambda s: seen.append(s) or 7.0, **base)
            self.assertEqual(seen, [])
        finally:
            cl.close()

        ts = tm.NativeTextLayoutSession(tm.TextMetricEpoch(1, 1, 13.0, 1.0, 1, 1, 1, 45.0))
        try:
            with self.assertRaises(tm.StaleMetricEpochError):
                ts.wrap_spans("AV", 45.0, lambda s: 10.0,
                              epoch=tm.TextMetricEpoch(2, 1, 13.0, 1.0, 1, 1, 1, 45.0))
            with self.assertRaises(IndexError):
                ts.caret_xy([], "AV", 0, lambda s: 10.0)
            with self.assertRaises(OverflowError):
                ts.index_at([(0, (1 << 63) - 1)], "A", 0.0, 0, lambda s: 10.0)
            with self.assertRaises(IndexError):
                ts.selection_rects([(0, -5)], "AV", (0, 1), lambda s: 10.0)
            with self.assertRaises(tm.TextMetricFailureError):
                ts.wrap_spans("AV", 45.0, lambda s: math.inf)
        finally:
            ts.close()
        with patch.object(tm, "__package__", "_qfix"), \
                patch.dict(sys.modules, {"blf": NS(size=lambda *a: None), "_qfix": NS(textfield=tf)}):
            with self.assertRaisesRegex(ValueError, "non-empty"):
                tm.qualify_against_blf([])
        with self.assertRaisesRegex(RuntimeError, "blf module is unavailable"):
            tm.qualify_against_blf([("AV fi", 45.0)])

        with patch.object(Path, "read_bytes", return_value=GOLDEN_PATH.read_bytes() + b"\n# tampered\n"):
            with self.assertRaisesRegex(ValueError, "DATA SHA-256 mismatch"):
                load_data()


if __name__ == "__main__":
    unittest.main()
