#!/usr/bin/env python3
"""Hermetic ABI tests for the minimal platform_core ctypes boundary."""
from __future__ import annotations

import ctypes
import inspect
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = types.ModuleType("narwhal3d")
PACKAGE.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", PACKAGE)

from narwhal3d import filedialog
from narwhal3d import native_platform as native


def _text(value):
    return ctypes.string_at(value.data, value.length).decode("utf-8")


class _Function:
    def __init__(self, callback):
        self.callback = callback
        self.argtypes = None
        self.restype = None

    def __call__(self, *args):
        return self.callback(*args)


class FakeCDLL:
    def __init__(self, abi=1):
        self.abi = abi
        self.dialog_status = native._STATUS_OK
        self.dialog_path = "C:\\模型 files\\part one.narwhal"
        self.dialog_token = 0
        self.dialogs = []
        self.discarded = []
        self.narwhal_platform_core_abi_version = _Function(lambda: self.abi)
        self.narwhal_platform_file_dialog_v1 = _Function(self._dialog)
        self.narwhal_platform_dialog_result_discard_v1 = _Function(self._discard)

    def _dialog(self, request_pointer, result_pointer):
        request = ctypes.cast(request_pointer, ctypes.POINTER(native._FileRequest)).contents
        pairs = []
        for index in range(request.filter_count):
            pair = request.filters[index]
            pairs.append((pair.struct_size, pair.abi_version,
                          _text(pair.description), _text(pair.glob)))
        self.dialogs.append({
            "size": request.struct_size,
            "abi": request.abi_version,
            "kind": request.dialog_kind,
            "reserved": request.reserved,
            "owner": request.owner_window,
            "title": _text(request.title),
            "start": _text(request.start_path),
            "pairs": pairs,
            "capacity": request.output_capacity,
        })
        result = ctypes.cast(result_pointer, ctypes.POINTER(native._DialogResult)).contents
        result.struct_size = ctypes.sizeof(native._DialogResult)
        result.abi_version = native.ABI_VERSION
        result.status = self.dialog_status
        result.retry_token = self.dialog_token
        if self.dialog_status == native._STATUS_OK:
            encoded = self.dialog_path.encode("utf-8")
            ctypes.memmove(request.output, encoded + b"\0", len(encoded) + 1)
            result.required_capacity = len(encoded) + 1
            result.written_length = len(encoded)
        return self.dialog_status

    def _discard(self, token):
        self.discarded.append(int(token))
        return native._STATUS_OK


def _install(fake):
    os.environ[native._ENV] = native.__file__
    native._reset_for_tests(lambda _path: fake)


class NativePlatformTests(unittest.TestCase):
    def tearDown(self):
        os.environ.pop(native._ENV, None)
        native._reset_for_tests()
        filedialog.set_backend(None)

    def test_exact_struct_field_order(self):
        expected = {
            native._Utf8Slice: ("data", "length"),
            native._FilterPair: ("struct_size", "abi_version", "description", "glob"),
            native._FileRequest: ("struct_size", "abi_version", "dialog_kind", "reserved",
                                  "owner_window", "title", "start_path", "filters",
                                  "filter_count", "output", "output_capacity"),
            native._DialogResult: ("struct_size", "abi_version", "status", "error_code",
                                   "system_error", "selected_filter_index",
                                   "required_capacity", "written_length", "retry_token"),
        }
        for record, names in expected.items():
            self.assertEqual(tuple(field[0] for field in record._fields_), names)

    def test_exact_file_structs_utf8_filters_and_kinds(self):
        fake = FakeCDLL()
        _install(fake)
        filters = (("Narwhal 模型", "*.narwhal;*.3dm"),
                   ("Spaced images", "*.png *.jpg"))
        start = "C:\\工作 files\\a model.narwhal"

        self.assertEqual(native.open_file("Open 模型", start, filters),
                         (native.OK, fake.dialog_path))
        self.assertEqual(native.save_file("Save As", start, filters),
                         (native.OK, fake.dialog_path))
        self.assertEqual([row["kind"] for row in fake.dialogs],
                         [native._DIALOG_OPEN, native._DIALOG_SAVE])
        row = fake.dialogs[0]
        self.assertEqual((row["size"], row["abi"], row["reserved"], row["owner"]),
                         (ctypes.sizeof(native._FileRequest), 1, 0, 0))
        self.assertEqual((row["title"], row["start"]), ("Open 模型", start))
        self.assertEqual(row["capacity"], 512 * 1024)
        self.assertEqual(row["pairs"], [
            (ctypes.sizeof(native._FilterPair), 1, *filters[0]),
            (ctypes.sizeof(native._FilterPair), 1, *filters[1]),
        ])

    def test_dialog_status_mapping_and_token_discard_on_every_path(self):
        cases = ((native._STATUS_OK, native.OK),
                 (native._STATUS_CANCEL, native.CANCEL),
                 (native._STATUS_UNAVAILABLE, native.UNAVAILABLE),
                 (native._STATUS_ERROR, native.ERROR))
        for token, (raw_status, expected) in enumerate(cases, 41):
            fake = FakeCDLL()
            fake.dialog_status = raw_status
            fake.dialog_token = token
            _install(fake)
            status, value = native.open_file("Open", "C:\\", (("All", "*.*"),))
            self.assertEqual(status, expected)
            self.assertEqual(value, fake.dialog_path if expected == native.OK else None)
            self.assertEqual(fake.discarded, [token])

    def test_wrong_abi_is_unavailable(self):
        _install(FakeCDLL(abi=99))
        self.assertEqual(native.save_file("Save", "C:\\", ()),
                         (native.UNAVAILABLE, None))

    def test_windows_backend_is_native_only_and_delegates(self):
        old_platform = filedialog.sys.platform
        old_headless = filedialog.headless
        calls = []
        old_save = native.save_file
        old_open = native.open_file
        try:
            native.save_file = lambda *args: calls.append(("save", args)) or (native.OK, "s")
            native.open_file = lambda *args: calls.append(("open", args)) or (native.OK, "o")
            filedialog.sys.platform = "win32"
            filedialog.headless = lambda: False
            filedialog.set_backend(None)
            backend = filedialog.backend()
            if not isinstance(backend, filedialog._Native):
                self.fail(f"Windows chose {backend!r} instead of _Native")
            self.assertEqual(backend.save("T", "S", (("D", "G"),)), (native.OK, "s"))
            self.assertEqual(backend.open("T", "S", ()), (native.OK, "o"))
            self.assertEqual([item[0] for item in calls], ["save", "open"])
            # the question is the same in-app dialog as on Linux, never a system box
            asked = []
            filedialog.set_prompter(lambda title, text, buttons, detail:
                                    asked.append((title, text, buttons, detail)) or True)
            self.assertEqual(filedialog.ask_yes_no_cancel(
                "T", "M", replay=lambda: None, buttons=("Save", "Don't Save"), detail="D"),
                (filedialog.PENDING, None))
            self.assertEqual(asked, [("T", "M", ("Save", "Don't Save"), "D")])
            filedialog.set_prompter(None)
            native.open_file = lambda *_args: (native.ERROR, None)
            self.assertEqual(backend.open("T", "S", ()), (filedialog.UNAVAILABLE, None))
            self.assertIn("native Windows", filedialog.unavailable_hint())
        finally:
            filedialog.sys.platform = old_platform
            filedialog.headless = old_headless
            native.save_file = old_save
            native.open_file = old_open

    def test_linux_backend_uses_the_portal_first(self):
        old = (filedialog.sys.platform, filedialog.headless, native.save_file, native.open_file)
        calls = []
        try:
            native.save_file = lambda *args: calls.append("portal-save") or (native.OK, "/p.3dm")
            native.open_file = lambda *args: calls.append("portal-open") or (native.CANCEL, None)
            filedialog.sys.platform = "linux"
            filedialog.headless = lambda: False
            filedialog.set_backend(None)
            filedialog.set_prompter(None)
            backend = filedialog.backend()
            self.assertIsInstance(backend, filedialog._Native)
            self.assertEqual(backend.save("T", "/s", ()), (native.OK, "/p.3dm"))
            self.assertEqual(backend.open("T", "/s", ()), (native.CANCEL, None))
            # no in-app popup registered (no window): nobody to ask
            self.assertEqual(filedialog.ask_yes_no_cancel("T", "M", replay=lambda: None),
                             (filedialog.UNAVAILABLE, None))
            self.assertEqual(calls, ["portal-save", "portal-open"])
            native.open_file = lambda *args: (native.UNAVAILABLE, None)
            self.assertEqual(backend.open("T", "/s", ()), (filedialog.UNAVAILABLE, None))
            native.save_file = lambda *args: (native.ERROR, None)
            self.assertEqual(backend.save("T", "/s", ()), (filedialog.UNAVAILABLE, None))
            source = open(os.path.join(ROOT, "narwhal3d", "filedialog.py"), encoding="utf-8").read()
            for word in ("subprocess", "kdialog", "zenity", "shutil"):
                self.assertNotIn(word, source)
        finally:
            (filedialog.sys.platform, filedialog.headless, native.save_file, native.open_file) = old
            filedialog.set_backend(None)

    def test_in_app_question_replays_the_caller_with_the_answer(self):
        old = (filedialog.sys.platform, filedialog.headless)
        opened, got = [], []
        try:
            filedialog.sys.platform = "linux"
            filedialog.headless = lambda: False
            filedialog.set_backend(None)
            filedialog.set_prompter(lambda title, text, buttons, detail: opened.append((title, text)) or True)

            def caller():
                got.append(filedialog.ask_yes_no_cancel("T", "Save?", replay=caller))

            caller()
            self.assertEqual(got, [(filedialog.PENDING, None)])
            caller()                            # asked again while up: no second popup
            self.assertEqual(opened, [("T", "Save?")])
            self.assertEqual(filedialog.answer("T", "Save?", filedialog.OK, "no"), True)
            # both waiting callers re-ran and received the answer, once each
            self.assertEqual(got[2:], [(filedialog.OK, "no"), (filedialog.OK, "no")])
            # the answer is not kept: the next question opens a new popup
            self.assertEqual(filedialog.answer("T", "Save?", filedialog.OK, "yes"), False)
            self.assertEqual(filedialog.ask_yes_no_cancel("T", "Save?", replay=lambda: None),
                             (filedialog.PENDING, None))
            self.assertEqual(len(opened), 2)
            filedialog.answer("T", "Save?", filedialog.CANCEL)
            # a caller that cannot be replayed is never left waiting forever
            self.assertEqual(filedialog.ask_yes_no_cancel("T", "Other?"),
                             (filedialog.UNAVAILABLE, None))
            self.assertEqual(len(opened), 2)
            # a popup that could not open answers UNAVAILABLE
            filedialog.set_prompter(lambda title, text, buttons, detail: False)
            self.assertEqual(filedialog.ask_yes_no_cancel("T", "Save?", replay=caller),
                             (filedialog.UNAVAILABLE, None))
        finally:
            filedialog.sys.platform, filedialog.headless = old
            filedialog.set_prompter(None)
            filedialog.set_backend(None)

    def test_library_replace_proceeds_only_on_yes(self):
        # import_package alone: the panel module needs the built ui_core library
        import ast
        source = (ROOT / "narwhal3d" / "library_panel.py").read_text(encoding="utf-8")
        node = next(n for n in ast.parse(source).body
                    if isinstance(n, ast.FunctionDef) and n.name == "import_package")
        library_panel = types.SimpleNamespace()
        ns = {"filedialog": filedialog, "store": lambda: None}
        exec(compile(ast.unparse(node), "library_panel.py", "exec"), ns)
        library_panel.import_package = ns["import_package"]
        jobs, asked = [], []

        class Ask:
            def __init__(self, reply):
                self.reply = reply

            def ask(self, title, text):
                asked.append(title)
                return self.reply
        try:
            ns["_background"] = lambda fn, message, *a: jobs.append(message)
            ns["_schedule"] = lambda fn: fn()
            for reply, want in (((filedialog.OK, "yes"), ["Library imported"]),
                                ((filedialog.OK, "no"), []), ((filedialog.CANCEL, None), []),
                                ((filedialog.UNAVAILABLE, None), [])):
                jobs.clear()
                filedialog.set_backend(Ask(reply))
                library_panel.import_package("/x.narwhallib", True)
                self.assertEqual(jobs, want, reply)
            asked.clear()
            library_panel.import_package("/x.narwhallib", False)    # merge never asks
            self.assertEqual((asked, jobs), ([], ["Library imported"]))
        finally:
            filedialog.set_backend(None)

    def test_font_path_transport_and_retry(self):
        fake = FakeCDLL()
        seen = []
        path = "/usr/share/fonts/" + "x" * 5000 + "/Liberation Sans.ttf"

        def font(family, output, capacity, required):
            seen.append((_text(family), capacity))
            data = path.encode()
            ctypes.cast(required, ctypes.POINTER(ctypes.c_size_t))[0] = len(data) + 1
            if fake.font_status != native._STATUS_OK:
                return fake.font_status
            if capacity < len(data) + 1:
                return native._STATUS_ERROR
            ctypes.memmove(output, data + b"\0", len(data) + 1)
            return native._STATUS_OK
        fake.font_status = native._STATUS_OK
        fake.narwhal_platform_font_path_v1 = _Function(font)
        _install(fake)
        self.assertEqual(native.font_path("Arial"), (native.OK, path))
        self.assertEqual(seen, [("Arial", 4096), ("Arial", len(path) + 1)])
        fake.font_status = native._STATUS_UNAVAILABLE
        self.assertEqual(native.font_path("Arial"), (native.UNAVAILABLE, None))
        older = FakeCDLL()
        _install(older)
        self.assertEqual(native.font_path("Arial"), (native.UNAVAILABLE, None))

    def test_source_boundaries(self):
        native_source = Path(native.__file__).read_text(encoding="utf-8")
        for forbidden in ("subprocess", "WinDLL", "windll", "GetOpenFileName",
                          "GetSaveFileName", "MessageBoxW", "tkinter"):
            self.assertNotIn(forbidden, native_source)
        windows_source = inspect.getsource(filedialog._Native)
        self.assertNotIn("ctypes", windows_source)
        self.assertNotIn("shutil", windows_source)
        self.assertNotIn("subprocess", windows_source)
        self.assertNotIn("os.path", windows_source)
        self.assertIn("getattr(native_platform, method)", windows_source)


if __name__ == "__main__":
    unittest.main(verbosity=2)
