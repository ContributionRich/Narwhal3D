"""Trimmed ui_core host-adapter smoke. Requires NARWHAL_UI_CORE_LIBRARY, no bpy.

Computational, ABI, layout, and text-metrics tests live in Rust under
`native/ui_core/tests/`. This suite retains Python-only loader/stale-library
refusal across all five production ui_core adapters, editor/layout/text-metric
ctypes boundaries, and the 120-trace Python `textfield.py` layout callback check.
"""
import ast, copy, ctypes as C, gc, importlib.util, json, math, os, sys, unittest, weakref
from pathlib import Path
from types import ModuleType, SimpleNamespace as NS
from unittest.mock import patch
from ui_golden_data import DATA, GOLDEN_PATH, load_data

REPO_ROOT = Path(__file__).resolve().parents[1]
SRC_ROOT = Path(os.environ.get("UI_CORE_SOURCE_DIR", REPO_ROOT))
ENV = "NARWHAL_UI_CORE_LIBRARY"
PKG = ModuleType("_ui_core_host_smoke")
PKG.__path__ = [str(SRC_ROOT / "narwhal3d"), str(REPO_ROOT / "narwhal3d")]
sys.modules[PKG.__name__] = PKG


def _path(rel):
    p = SRC_ROOT / rel
    return p if p.exists() else REPO_ROOT / rel


def _load(name, rel):
    path = _path(rel)
    spec = importlib.util.spec_from_file_location(name, path)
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
lp = _load(PKG.__name__ + ".native_layers_panel", "narwhal3d/native_layers_panel.py")
po, pd = patch.object, patch.dict


def _state(f):
    return f.text, f.caret, f.anchor, f.multiline, f.max_chars


class _Measure:
    def __init__(self, fail=None, stateful=False):
        self.calls, self.fail, self.stateful = [], fail, stateful

    def __call__(self, text):
        self.calls.append(text)
        if len(self.calls) == self.fail:
            raise RuntimeError("font callback failure")
        return 10 * len(text) - 9 * text.count("AV") + (len(self.calls) % 3 if self.stateful else 0)


def _outcome(call):
    try:
        return ["ok", json.loads(json.dumps(call()))]
    except Exception as exc:
        return ["error", type(exc).__name__, str(exc)]


class UiCoreHostAdapterSmokeTests(unittest.TestCase):
    def _err(self, exc, fn, rx=None):
        with (self.assertRaisesRegex(exc, rx) if rx else self.assertRaises(exc)):
            fn()

    def test_no_bpy_and_all_five_adapters_load_and_refuse_stale(self):
        self.assertNotIn("bpy", sys.modules)
        self.assertEqual([ed.library().narwhal_editor_abi(), np.library().narwhal_popup_abi(),
                          cb.library().narwhal_ui_cmdbar_abi(), cp.library().narwhal_ui_completion_abi(),
                          tm.library().narwhal_ui_text_layout_abi()], [1, 1, 1, 1, 1])
        stale = NS(**{k: (lambda: 99) for k in (
            "narwhal_editor_abi", "narwhal_popup_abi", "narwhal_ui_cmdbar_abi",
            "narwhal_ui_completion_abi", "narwhal_ui_text_layout_abi")})
        with po(ed, "_loaded_library", None), pd(os.environ, {ENV: "/missing/ui.so"}):
            self._err(RuntimeError, lambda: tf.TextField("preserve"))
        with po(ed, "_loaded_library", None), po(C, "CDLL", return_value=stale), pd(os.environ, {ENV: "stale"}):
            self._err(RuntimeError, lambda: tf.TextField("preserve"))
        with po(ed, "library", return_value=None):
            self._err(RuntimeError, lambda: tf.TextField("a\r\nb"), "required native")
        with po(ed, "_loaded_library", None), po(Path, "is_file", return_value=False), pd(os.environ, {}, clear=True):
            self._err(RuntimeError, ed.library, "required native")
        with po(ed.unicodedata, "unidata_version", "99.0.0"):
            self._err(RuntimeError, lambda: tf.TextField("abc"), "unsupported Unicode")
        with po(np, "library", return_value=None):
            self._err(RuntimeError, lambda: np.model((1000, 800), 1, None), "required native")
        with po(nt, "_loaded_library", None), pd(os.environ, {ENV: "/missing/no.so"}):
            self._err(RuntimeError, lambda: np.model((1000, 800), 1, None), "cannot load")
        with po(nt, "library", return_value=NS()):
            self._err(RuntimeError, np.library, "popup core")
        for mod in (cb, cp):
            with po(mod, "_bound", None), po(mod._editor, "library", return_value=stale):
                self._err(RuntimeError, mod.library)
        with po(tm, "_loaded_library", None), po(C, "CDLL", return_value=stale), pd(os.environ, {ENV: "stale"}):
            self._err(RuntimeError, tm.library)

    def test_editor_properties_coercions_delta_hooks_faults_and_layer_ast(self):
        eq = self.assertEqual
        f = tf.TextField("abc")
        owner = f._native
        f.caret, f.anchor, f.text, f.max_chars, f.multiline = 1, 2, "x\x00\r\ud800", 2, True
        eq(_state(f), ("x\x00\r\ud800", 1, 2, True, 2))
        self.assertIs(f._native, owner)
        self.assertNotIn("text", f.__dict__)
        f.anchor, f.caret, f.max_chars, f.multiline = None, True, True, 0
        eq(_state(f)[1:], (1, None, False, 1))

        for k, v, err in (("caret", -1, ValueError), ("caret", 99, ValueError), ("anchor", "1", TypeError),
                          ("max_chars", 2.5, TypeError), ("max_chars", 2**90, OverflowError),
                          ("text", None, TypeError), ("text", b"abc", TypeError)):
            g = tf.TextField("abc")
            before, calls = _state(g), g._native.calls
            self._err(err, lambda k=k, v=v, g=g: setattr(g, k, v))
            eq((_state(g), g._native.calls), (before, calls))

        g = tf.TextField("abcd")
        g.set_caret(1, True)
        self._err(ValueError, lambda: g.set_caret("bad", True))
        eq((g.selection(), g.selected_text()), ((1, 4), "bcd"))
        self.assertFalse(g.insert(""))
        h = tf.TextField(b"ab", multiline=1, max_chars=True)
        eq(_state(h), ("b", 1, None, True, 1))
        h.max_chars = None
        h.set_text(None)
        eq(h.text, "None")

        class Coerce:
            def __str__(self):
                g.set_caret(0)
                return "X"

        self.assertTrue(g.insert(Coerce()))
        eq(_state(g)[:3], ("Xabcd", 1, None))

        class Sub(tf.TextField):
            def set_text(self, text):
                self.tag = "sub"
                super().set_text(str(text).upper())

        s = Sub("ab")
        for c in (copy.copy(s), copy.deepcopy(s)):
            self.assertIs(type(c), Sub)
            eq((c.text, getattr(c, "tag", None)), ("AB", "sub"))
            self.assertNotEqual(c._native.state.handle, s._native.state.handle)

        # Projection cache identity + lazy delta projection (kills projection_cache & delta_count).
        big = tf.TextField("a" * 100000)
        cached = big.text
        before_dl = big._native.downloaded
        big.move(-1)
        self.assertIs(big.text, cached)
        big.end()
        self.assertTrue(big.insert("Z"))
        eq(big.text, "a" * 100000 + "Z")
        big.backspace()
        eq(big.text, "a" * 100000)
        eq(big._native.downloaded - before_dl, 4)

        for ver in ("15.1.0", "16.0.0"):
            with po(ed.unicodedata, "unidata_version", ver):
                eq(bool(tf.TextField("a\u0085b", True)._native.state.flags & 8), ver == "16.0.0")
        ref = weakref.ref(big._native)
        del big
        gc.collect()
        self.assertIsNone(ref())

        cl = tf.TextField("closed")
        cl._native.close()
        for fn in (lambda: cl.text, lambda: cl.insert("x"), lambda: copy.copy(cl)):
            self._err(RuntimeError, fn)

        for fld in ("length", "caret", "handle", "revision", "text_revision", "inserted"):
            hf = tf.TextField("abc")
            real, entries = hf._native.lib, 0

            def bad_edit(*a, real=real, fld=fld):
                nonlocal entries
                entries += 1
                rc = real.narwhal_editor_edit(*a)
                setattr(a[-2]._obj, fld, 0 if "revision" in fld else (1 << 40))
                return rc

            hf._native.lib = NS(narwhal_editor_edit=bad_edit)
            self._err(RuntimeError, lambda hf=hf: hf.insert("X"))
            self._err(RuntimeError, lambda hf=hf: hf.insert("Y"))
            eq(entries, 1)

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
            self._err(OSError, (lambda tr=tr: tr.insert("X")) if op == "edit" else (lambda tr=tr: tr.text))
            self.assertTrue(tr._native.failed)
            self._err(RuntimeError, lambda tr=tr: tr.text)

        # Input LIMIT bound & live clone length bound (kills size_check on a live editor).
        lim = tf.TextField("abc")
        with po(ed, "LIMIT", 3):
            self._err(OverflowError, lambda: lim.insert("abcd"))
        live_clone = tf.TextField("abcd")
        with po(ed, "LIMIT", 3):
            self._err(RuntimeError, lambda: copy.copy(live_clone))

        tree = ast.parse(_path("narwhal3d/ui.py").read_text(encoding="utf-8"))
        names = {"layer_rename_begin", "layer_rename_editing", "layer_rename_cancel", "layer_rename_key"}
        nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
        eq(len(nodes), len(names))
        ns = dict(textfield=tf, _layers_panel=lp, _layer_edit=None, _tag_redraw_bands=lambda: None)
        exec(compile(ast.Module(body=nodes, type_ignores=[]), "ui.py:layer", "exec"), ns)
        self.assertTrue(ns["layer_rename_begin"]("Original"))
        lf = ns["_layer_edit"]["field"]
        self.assertIsNotNone(lf._native)
        ns["layer_rename_key"]("paste", "New\r\nlayer😀")
        eq(lf.text, "New layer😀")
        ns["layer_rename_key"]("left", shift=True)
        ns["layer_rename_key"]("back")
        eq(lf.text, "New layer")
        ns["layer_rename_key"]("esc")
        self.assertFalse(ns["layer_rename_editing"]())

    def test_golden_layout_120_traces_and_callbacks(self):
        # Covers the 60 non-stateful traces through NativeTextLayoutSession, and verifies
        # the retired Python layout twins are absent from narwhal3d/textfield.py.
        for name in ("_clamp", "_wrap_paragraph", "wrap_spans", "caret_xy", "index_at", "selection_rects"):
            self.assertFalse(hasattr(tf, name), f"{name} still defined in textfield.py")
        self.assertEqual(len(DATA["layout"]), 120)
        for tr in DATA["layout"]:
            if tr["stateful"]:
                continue
            width = float(tr["width"])
            ep = tm.TextMetricEpoch(1, 1, 13.0, 1.0, 1, 1, 1, width)
            sess = tm.NativeTextLayoutSession(ep)
            try:
                m = _Measure(tr["fail"], False)
                self.assertEqual(_outcome(lambda tr=tr, m=m, sess=sess: sess.wrap_spans(tr["text"], float(tr["width"]), m)), tr["result"])
                if tr["fail"] is None:
                    self.assertEqual(m.calls, list(dict.fromkeys(tr["calls"])))
            finally:
                sess.close()
            for name, args, expected, calls in tr["helpers"]:
                hs = tm.NativeTextLayoutSession(ep)
                try:
                    hm = _Measure(tr["fail"], False)
                    fn = (lambda args=args, hm=hm, hs=hs: hs.caret_xy(*args[:3], hm, args[3])) if name == "caret_xy" \
                        else (lambda name=name, args=args, hm=hm, hs=hs: getattr(hs, name)(*args, hm))
                    self.assertEqual(_outcome(fn), expected)
                    if tr["fail"] is None:
                        self.assertEqual(hm.calls, list(dict.fromkeys(calls)))
                finally:
                    hs.close()

    def test_cmdbar_completion_text_metrics_and_golden_digest_boundaries(self):
        lay = cb.CmdbarLayout()
        try:
            s1, s2 = lay.publish(width=400.0, height=94.0), lay.publish(width=500.0, height=94.0)
            self._err(cb.StaleSnapshotError, s1.read_items)
            self._err(ValueError, lambda: s2.hit(math.nan, 10.0))
            self._err(ValueError, lambda: lay.publish(width=400.0, height=94.0, segments=[("A", "A")], measure=None))
            for kw in ({"history_count": -1}, {"scroll_offset": -1}, {"max_completions": -1}):
                self._err(ValueError, lambda kw=kw: lay.publish(width=400.0, height=94.0, **kw))
        finally:
            lay.close()

        cl, base = cp.CompletionLayout(), dict(anchor_x=0.0, anchor_y=200.0, bounds_width=600.0, bounds_height=200.0)
        try:
            c1, c2 = cl.publish(entries=["A"], **base), cl.publish(entries=["B"], **base)
            self._err(cp.StaleSnapshotError, c1.read_items)
            self._err(AttributeError, lambda: setattr(c2, "revision", 1))
            self._err(ValueError, lambda: cl.publish(entries=["A"], measure=None, auto_width=True, **base))
            for kw in ({"max_rows": -1}, {"scroll_offset": -1}):
                self._err(ValueError, lambda kw=kw: cl.publish(**base, **kw))
            for kw in ({"max_rows": (1 << 64) + 1}, {"scroll_offset": 1 << 64}, {"highlighted_index": 1 << 63}):
                self._err(OverflowError, lambda kw=kw: cl.publish(**base, **kw))
            seen = []
            self._err(OverflowError, lambda: cl.publish(
                entries=(f"C{i}" for i in range(5000)), measure=lambda s: seen.append(s) or 7.0, **base))
            self.assertEqual(seen, [])
        finally:
            cl.close()

        ts = tm.NativeTextLayoutSession(tm.TextMetricEpoch(1, 1, 13.0, 1.0, 1, 1, 1, 45.0))
        try:
            self._err(tm.StaleMetricEpochError, lambda: ts.wrap_spans(
                "AV", 45.0, lambda s: 10.0, epoch=tm.TextMetricEpoch(2, 1, 13.0, 1.0, 1, 1, 1, 45.0)))
            self._err(IndexError, lambda: ts.caret_xy([], "AV", 0, lambda s: 10.0))
            self._err(OverflowError, lambda: ts.index_at([(0, (1 << 63) - 1)], "A", 0.0, 0, lambda s: 10.0))
            self._err(IndexError, lambda: ts.selection_rects([(0, -5)], "AV", (0, 1), lambda s: 10.0))
            self._err(tm.TextMetricFailureError, lambda: ts.wrap_spans("AV", 45.0, lambda s: math.inf))
        finally:
            ts.close()
        with po(tm, "__package__", "_qfix"), pd(sys.modules, {"blf": NS(size=lambda *a: None), "_qfix": NS(textfield=tf)}):
            self._err(ValueError, lambda: tm.qualify_against_blf([]), "non-empty")
        self._err(RuntimeError, lambda: tm.qualify_against_blf([("AV fi", 45.0)]), "blf module is unavailable")
        with po(Path, "read_bytes", return_value=GOLDEN_PATH.read_bytes() + b"\n# tampered\n"):
            self._err(ValueError, load_data, "DATA SHA-256 mismatch")

    def test_setprofile_native_routing_per_adapter(self):
        """Prove via sys.setprofile that every ui_core adapter routes through native handles."""
        targets = {
            ("native_textfield.py", "__init__", "TextField"): lambda o: o._native is not None and o._native.state.handle != 0,
            ("native_popup.py", "open", "NativePopup"): lambda o: bool(getattr(o, "handle", 0)),
            ("native_cmdbar.py", "publish", "CmdbarLayout"): lambda o: bool(getattr(o, "_handle", 0)),
            ("native_completion_layout.py", "publish", "CompletionLayout"): lambda o: bool(getattr(o, "_handle", 0)),
            ("native_text_layout.py", "wrap_spans", "NativeTextLayoutSession"): lambda o: bool(getattr(o, "_handle", 0)),
        }
        counts = {k: {"native": 0, "fallback": 0} for k in targets}

        def profile(frame, event, _arg):
            if event == "return":
                base = frame.f_code.co_filename.replace("\\", "/").rsplit("/", 1)[-1]
                obj = frame.f_locals.get("self")
                key = (base, frame.f_code.co_name, type(obj).__name__) if obj is not None else None
                if key in targets:
                    counts[key]["native" if targets[key](obj) else "fallback"] += 1

        sys.setprofile(profile)
        try:
            f = tf.TextField("hi")
            before_calls = f._native.calls
            self.assertTrue(f.insert("!"))
            self.assertGreater(f._native.calls, before_calls)

            p = np.NativePopup((800, 600), 1.0)
            try:
                p.open([{"label": "a", "action": 1}], (10, 10), "T", lambda *a: None)
            finally:
                p.dispose()

            lay = cb.CmdbarLayout()
            try:
                lay.publish(width=400.0, height=94.0)
            finally:
                lay.close()

            cl = cp.CompletionLayout()
            try:
                cl.publish(entries=["A"], anchor_x=0.0, anchor_y=200.0, bounds_width=600.0, bounds_height=200.0)
            finally:
                cl.close()

            ts = tm.NativeTextLayoutSession(tm.TextMetricEpoch(1, 1, 13.0, 1.0, 1, 1, 1, 45.0))
            try:
                self.assertTrue(ts.wrap_spans("AV", 45.0, lambda s: 10.0))
            finally:
                ts.close()
        finally:
            sys.setprofile(None)

        for key, rec in counts.items():
            self.assertGreater(rec["native"], 0, f"{key} never constructed a native owner")
            self.assertEqual(rec["fallback"], 0, f"{key} fell back to non-native path")

        for rel in ("narwhal3d/shell_input.py", "narwhal3d/bugreport.py", "narwhal3d/printdialog.py",
                    "narwhal3d/ai_assistant.py", "narwhal3d/ai_settings_popup.py"):
            tree = ast.parse(_path(rel).read_text(encoding="utf-8"))
            local_classes = {n.name for n in ast.walk(tree) if isinstance(n, ast.ClassDef)}
            self.assertNotIn("TextField", local_classes, f"{rel} defines a local fallback TextField")
            imports_tf = any(
                (isinstance(n, ast.ImportFrom) and (n.module == "textfield" or any(a.name == "textfield" for a in n.names)))
                or (isinstance(n, ast.Import) and any(a.name.endswith("textfield") for a in n.names))
                for n in ast.walk(tree)
            )
            self.assertTrue(imports_tf, f"{rel} does not route through narwhal3d.textfield")


if __name__ == "__main__":
    unittest.main()
