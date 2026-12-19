"""Lightweight fake-based reader tests through the application's execution callback.

Run: python3 -B spike/test_automation_bridge.py
The channel (framing, envelopes, replay, budgets, deadlines) is Rust's
(native/automation_core/src/host_service.rs); its Python twin was retired by the A7
flip. These tests drive `automation_tools` through `automation_host._NativeHost._execute`,
the one Python call the native pump makes per admitted request, and wrap results the way
host_service frames them. All mutation variants are exec'd in isolated package
namespaces in memory. Real Blender integration belongs to the parent harness.
"""
from __future__ import annotations

import contextlib
import copy
import importlib.util
import io
import json
from pathlib import Path
import socket
import sys
import threading
import types
import unittest
from unittest.mock import patch
import uuid

ROOT = Path(__file__).resolve().parents[1]
SOURCES = {name: (ROOT / "narwhal3d" / (name + ".py")).read_text()
           for name in ("automation_tools", "automation_host")}
SESSION = "a1" * 16
SECRET = "private-token-MUST-NOT-LEAK"
TOOL = "narwhal.document_summary"


def load_modules(sources):
    package_name = "_automation_test_" + uuid.uuid4().hex
    package = types.ModuleType(package_name)
    package.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules[package_name] = package
    modules = {}
    for name, source in sources.items():
        module = types.ModuleType(package_name + "." + name)
        module.__package__ = package_name
        module.__file__ = str(ROOT / "narwhal3d" / (name + ".py"))
        sys.modules[module.__name__] = module
        exec(compile(source, name + ".py", "exec"), module.__dict__)
        setattr(package, name, module)
        modules[name] = module
    # Real pure kernel tag/master readers, but no OCP imports or geometry work.
    spec = importlib.util.spec_from_file_location(package_name + ".kernel",
                                                 ROOT / "narwhal3d/kernel/__init__.py")
    kernel = importlib.util.module_from_spec(spec)
    sys.modules[kernel.__name__] = kernel
    spec.loader.exec_module(kernel)
    package.kernel = kernel
    return package_name, modules["automation_tools"], modules["automation_host"], kernel


def unload(package_name):
    for name in list(sys.modules):
        if name == package_name or name.startswith(package_name + "."):
            del sys.modules[name]


class Geometry:
    def __init__(self, tags=None):
        self.tags = dict(tags or {})

    def GetUserString(self, key):
        if key not in {"Narwhal3D:Representation", "Narwhal3D:KernelShape"}:
            raise AssertionError("must not read recipes or unrelated user strings")
        return self.tags.get(key, "")

    def __getattr__(self, _name):
        raise AssertionError("no geometry calculations or validity claims")


def row(index=1, name="Part", tags=None):
    return types.SimpleNamespace(
        Attributes=types.SimpleNamespace(Id=uuid.UUID(int=index), Name=name, LayerIndex=0),
        Geometry=Geometry(tags))


class Table:
    def __init__(self, rows, reported=None):
        self.rows = rows
        self.reported = len(rows) if reported is None else reported
        self.probes = 0
        self.iterations = 0

    def __len__(self):
        return self.reported

    def __iter__(self):
        self.iterations += 1
        for obj in self.rows:
            self.probes += 1
            yield obj


class Selection:
    def __init__(self, names):
        self.names = names
        self.probes = 0
        self.calls = 0

    def selected_objects(self):
        self.calls += 1
        for name in self.names:
            self.probes += 1
            yield types.SimpleNamespace(name=name)


def app_fixture(rows=None, names=()):
    rows = [row()] if rows is None else rows
    table = Table(rows)
    model = types.SimpleNamespace(
        file=types.SimpleNamespace(Objects=table, Layers=[object()]),
        current_layer_index=0, object_count=lambda: len(table),
        unit_system=lambda: "Millimeters", absolute_tolerance=lambda: 0.01,
        angle_tolerance_degrees=lambda: 1.0, relative_tolerance=lambda: 0.01,
        blender_name_for=lambda _oid: None)
    return types.SimpleNamespace(model=model, ctx=Selection(names),
                                 doc_title=lambda: "Untitled", doc_modified=lambda: False)


class Reader:
    def __init__(self, result=None, error=None):
        self.calls = []
        self.result = {"ok": True} if result is None else result
        self.error = error

    def read(self, tool, arguments):
        self.calls.append((tool, arguments))
        if self.error:
            raise self.error
        return self.result


def worker_call(call):
    results = []

    def run():
        try:
            call()
        except Exception as exc:
            results.append(exc)
    thread = threading.Thread(target=run)
    thread.start()
    thread.join(timeout=2)
    if thread.is_alive():
        raise AssertionError("thread did not finish")
    return results


MAX_FRAME = 65_536   # host_service.rs MAX_FRAME, which is also the result capacity


class Controls(unittest.TestCase):
    tools = None
    bridge_module = None   # the automation_host module (kept name: dependants import it)
    kernel = None

    def execute(self, reader, tool=TOOL, arguments=None, seq=1, app=None):
        """One admitted request through `_NativeHost._execute`, framed as host_service
        frames it. Returns the reply dict, or None where Rust closes the channel."""
        import ctypes
        host_module = self.bridge_module
        app = app if app is not None else getattr(reader, "_app", None) or app_fixture()
        state = types.ModuleType(host_module.__package__ + ".state")
        state.app_state = app
        sys.modules[state.__name__] = state
        host = object.__new__(host_module._NativeHost)
        host._app, host._model, host._file = app, app.model, app.model.file
        host._reader, host._closed, host._handle = reader, False, 0
        tool_b = tool.encode("ascii")
        args_b = json.dumps({} if arguments is None else arguments).encode()
        out = ctypes.create_string_buffer(MAX_FRAME)
        size = ctypes.c_size_t(0)
        status = host._execute(0, ctypes.cast(ctypes.c_char_p(tool_b), ctypes.c_void_p), len(tool_b),
                               ctypes.cast(ctypes.c_char_p(args_b), ctypes.c_void_p), len(args_b),
                               ctypes.cast(out, ctypes.c_void_p), MAX_FRAME, ctypes.pointer(size))
        data = out.raw[:size.value].decode("ascii")
        if status == 0:
            wire = '{"session":"%s","seq":%d,"result":%s}\n' % (SESSION, seq, data)
        elif status == 1 and data != "result_too_large":
            wire = '{"session":"%s","seq":%d,"error":"%s"}\n' % (SESSION, seq, data)
        else:
            return None
        if len(wire) > MAX_FRAME:
            return None
        return json.loads(wire)

    def reader(self, app=None):
        reader = self.tools.ApplicationReader(app or app_fixture(), "0.4.6-test")
        return reader

    def test_main_thread_for_reader_calls(self):
        reader = self.reader()
        for call in (lambda: self.tools.ApplicationReader(app_fixture(), "version"),
                     lambda: reader.read(TOOL, {})):
            with self.subTest(call=call):
                errors = worker_call(call)
                self.assertEqual(len(errors), 1)
                self.assertEqual(str(errors[0]), "main_thread_required")

    def test_execute_wraps_results_and_static_errors(self):
        app = app_fixture()
        reply = self.execute(self.reader(app), app=app)
        self.assertEqual(set(reply), {"session", "seq", "result"})
        self.assertEqual(reply["result"]["object_count"], 1)
        reply = self.execute(self.reader(app), tool="narwhal.object_summary",
                             arguments={"secret": SECRET}, app=app)
        self.assertEqual(reply, {"session": SESSION, "seq": 1, "error": "invalid_arguments"})
        failing = Reader(error=RuntimeError(SECRET))
        reply = self.execute(failing, app=app)
        self.assertEqual(reply["error"], "read_failed")
        self.assertNotIn(SECRET, json.dumps(reply))

    def test_reader_application_and_document(self):
        app = app_fixture()
        reader = self.reader(app)
        with patch.dict(sys.modules, {"bpy": types.SimpleNamespace(
                app=types.SimpleNamespace(version_string="5.2.2 actual"))}):
            result = reader.read("narwhal.application_info", {})
        self.assertEqual(result, {"application_version": "0.4.6-test",
                                 "blender_version": "5.2.2 actual",
                                 "permissions": {"read_only": True, "mutations": False}})
        document = reader.read(TOOL, {})
        self.assertEqual(document, {"object_count": 1, "layer_count": 1,
                                   "unit_system": "Millimeters", "tolerance": .01,
                                   "angle_tolerance_degrees": 1.0,
                                   "relative_tolerance": 0.01,
                                   "current_layer_index": 0, "title": "Untitled",
                                   "modified": False, "revision": None})
        self.assertEqual(app.model.file.Objects.iterations, 0)
        app.doc_title = lambda: "T" * 300
        self.assertEqual(len(reader.read(TOOL, {})["title"]), 256)
        with patch.dict(sys.modules, {"bpy": None}):
            with self.assertRaisesRegex(self.tools.ReadError, "application_unavailable"):
                reader.read("narwhal.application_info", {})
        for version in (None, "", "x" * 257):
            with self.assertRaises(ValueError):
                self.tools.ApplicationReader(app, version)

    def test_reader_validation_and_safe_errors(self):
        reader = self.reader()
        for tool in ("narwhal.delete", "eval", "exec", "narwhal.run_command", [], None):
            with self.assertRaisesRegex(self.tools.ReadError, "tool_not_allowed"):
                reader.read(tool, {})
        for tool in self.tools.TOOLS:
            with self.assertRaisesRegex(self.tools.ReadError, "invalid_arguments"):
                reader.read(tool, {"secret": SECRET})
        for value in (None, 1, "{00000000-0000-0000-0000-000000000001}",
                      "00000000000000000000000000000001", str(uuid.UUID(int=1)) + "\n"):
            with self.assertRaisesRegex(self.tools.ReadError, "invalid_arguments"):
                reader.read("narwhal.object_summary", {"object_id": value})
        app = app_fixture()
        def fail():
            raise RuntimeError(SECRET)
        app.doc_title = fail
        with self.assertRaisesRegex(self.tools.ReadError, "^read_failed$"):
            self.reader(app).read(TOOL, {})
        app.model.absolute_tolerance = lambda: float("inf")
        with self.assertRaisesRegex(self.tools.ReadError, "^read_failed$"):
            self.reader(app).read(TOOL, {})
        app = app_fixture()
        app.model.angle_tolerance_degrees = lambda: float("nan")
        with self.assertRaisesRegex(self.tools.ReadError, "^read_failed$"):
            self.reader(app).read(TOOL, {})
        app = app_fixture()
        app.model.relative_tolerance = lambda: -0.01
        with self.assertRaisesRegex(self.tools.ReadError, "^read_failed$"):
            self.reader(app).read(TOOL, {})

    def test_selection_mapping_scope_and_bounded_probes(self):
        rows = [row(i + 1, "part" + str(i)) for i in range(70)]
        app = app_fixture(rows, [r.Attributes.Name for r in rows])
        result = self.reader(app).read("narwhal.selection_summary", {})
        self.assertEqual(result["scope"], "whole_objects")
        self.assertTrue(result["truncated"])
        self.assertEqual(len(result["objects"]), 64)
        self.assertEqual(app.ctx.probes, 65)
        self.assertEqual(result["objects"][0], {"object_id": str(uuid.UUID(int=1)),
                                              "name": "part0", "layer_index": 0})
        long_name = "N" * 300
        app = app_fixture([row(name=long_name)], ["display-alias"])
        app.model.blender_name_for = lambda _oid: "display-alias"
        result = self.reader(app).read("narwhal.selection_summary", {})
        self.assertEqual(result["objects"][0]["name"], "N" * 256)
        self.assertFalse(result["truncated"])
        for rows, names in (([], []), ([row()], ["Part"] * 3)):
            app = app_fixture(rows, names)
            result = self.reader(app).read("narwhal.selection_summary", {})
            self.assertFalse(result["truncated"])
            self.assertEqual(len(result["objects"]), bool(names))
        for rows in ([row()], [row(1), row(2)]):
            app = app_fixture(rows, ["unknown"] if len(rows) == 1 else ["Part"])
            with self.assertRaisesRegex(self.tools.ReadError, "selection_unavailable"):
                self.reader(app).read("narwhal.selection_summary", {})

    def test_combined_unicode_selection_result_budget(self):
        for first_codepoint in (0x1F300, 0x4E00):
            with self.subTest(first_codepoint=first_codepoint):
                names = [chr(first_codepoint + i) * 256 for i in range(64)]
                rows = [row(i + 1, name) for i, name in enumerate(names)]
                for obj in rows:
                    obj.Attributes.LayerIndex = 2147483647
                expected = [{"object_id": str(obj.Attributes.Id), "name": obj.Attributes.Name,
                             "layer_index": obj.Attributes.LayerIndex} for obj in rows]
                full = {"scope": "whole_objects", "objects": expected, "truncated": False}
                encode = lambda value: json.dumps(
                    value, ensure_ascii=True, allow_nan=False, separators=(",", ":")).encode("ascii")
                # Neither the object count nor character cap alone exposes this bug.
                self.assertGreater(len(encode(full)), 65536)
                app = app_fixture(rows, names)
                result = self.reader(app).read("narwhal.selection_summary", {})
                self.assertLessEqual(len(encode(result)), 48 * 1024)
                self.assertTrue(result["truncated"])
                count = len(result["objects"])
                self.assertGreater(count, 0)
                self.assertLess(count, 64)
                self.assertEqual(result["objects"], expected[:count])
                next_result = dict(result, objects=expected[:count + 1])
                self.assertGreater(len(encode(next_result)), 48 * 1024)
                self.assertEqual(app.ctx.probes, 64)
                self.assertEqual([obj.Attributes.Name for obj in rows], names)

    def test_combined_unicode_selection_execute_roundtrip(self):
        for first_codepoint in (0x1F300, 0x4E00):
            with self.subTest(first_codepoint=first_codepoint):
                names = [chr(first_codepoint + i) * 256 for i in range(64)]
                app = app_fixture([row(i + 1, name) for i, name in enumerate(names)], names)
                reader = self.reader(app)
                reply = self.execute(reader, tool="narwhal.selection_summary", app=app)
                self.assertIsNotNone(reply)
                self.assertEqual(set(reply), {"session", "seq", "result"})
                result = reply["result"]
                self.assertLessEqual(len(json.dumps(result, ensure_ascii=True,
                                                     separators=(",", ":")).encode("ascii")),
                                     48 * 1024)
                self.assertTrue(result["truncated"])
                self.assertGreater(len(result["objects"]), 0)
                self.assertLess(len(result["objects"]), 64)
                self.assertEqual([obj["name"] for obj in result["objects"]],
                                 names[:len(result["objects"])])
                followup = self.execute(reader, seq=2, app=app)
                self.assertEqual(followup["seq"], 2)
                self.assertEqual(followup["result"]["object_count"], 64)

    def test_scan_limit_precedes_iteration_and_selection(self):
        app = app_fixture()
        app.model.file.Objects.reported = 10001
        reader = self.reader(app)
        for tool, args in (("narwhal.selection_summary", {}),
                           ("narwhal.object_summary", {"object_id": str(uuid.UUID(int=1))})):
            with self.assertRaisesRegex(self.tools.ReadError, "scan_limit"):
                reader.read(tool, args)
        self.assertEqual(app.model.file.Objects.iterations, 0)
        self.assertEqual(app.ctx.calls, 0)
        app.model.file.Objects.reported = 10000
        result = reader.read("narwhal.object_summary", {"object_id": str(uuid.UUID(int=1))})
        self.assertEqual(result["object_id"], str(uuid.UUID(int=1)))
        with self.assertRaisesRegex(self.tools.ReadError, "object_not_found"):
            reader.read("narwhal.object_summary", {"object_id": str(uuid.UUID(int=2))})

    def test_object_honesty_no_geometry_work_or_document_mutation(self):
        for declared, present in (("analytic-master", False), ("analytic-master", True),
                                  ("analytic", False), ("mesh-derived", False),
                                  ("", False)):
            geom_row = row(name="N" * 300, tags={"Narwhal3D:Representation": declared,
                                               "Narwhal3D:KernelShape": "test-master"})
            self.kernel.forget_masters()
            if present:
                self.kernel._publish_master("test-master", object())
            app = app_fixture([geom_row], [geom_row.Attributes.Name])
            before = (copy.deepcopy(vars(geom_row.Attributes)), dict(geom_row.Geometry.tags),
                      self.kernel.master_store().stats(), dict(vars(app.model)), dict(vars(app)))
            reader = self.reader(app)
            result = reader.read("narwhal.object_summary", {"object_id": str(geom_row.Attributes.Id)})
            reader.read(TOOL, {})
            reader.read("narwhal.selection_summary", {})
            self.assertEqual(result["name"], "N" * 256)
            self.assertEqual(result["storage_type"], "Geometry")
            self.assertEqual(result["representation_declared"], declared or "unknown")
            self.assertEqual(result["master_present"], present)
            missing = declared == "analytic-master" and not present
            self.assertEqual(result["integrity"], "missing_master" if missing else "not_audited")
            self.assertEqual(result["geometry_source"], None if missing else
                             "occt_master" if present else "document_geometry")
            self.assertEqual(set(result), {"object_id", "name", "layer_index", "storage_type",
                                          "representation_declared", "master_present",
                                          "geometry_source", "integrity", "revision_token"})
            self.assertIsNone(result["revision_token"])  # No authoritative registry in this mock.
            after = (vars(geom_row.Attributes), geom_row.Geometry.tags,
                     self.kernel.master_store().stats(), vars(app.model), vars(app))
            self.assertEqual(before, after)



MUTATIONS = (
    ("main-thread guard", "automation_tools", "threading.current_thread() is not threading.main_thread()", "False"),
    # #654 (f1c4c2ca) added a second scan-limit check in read_object_summary_row; the
    # reader's own check is anchored by its preceding line.
    ("scan limit", "automation_tools",
     "objects = model.file.Objects\n            if len(objects) > MAX_SCAN:",
     "objects = model.file.Objects\n            if False:"),
    ("selection cap", "automation_tools", "MAX_SELECTION = 64", "MAX_SELECTION = 128"),
    ("combined selection byte budget", "automation_tools", "if encoded_size + entry_size > MAX_SELECTION_BYTES:", "if False:"),
    ("argument allowlist", "automation_tools", "elif arguments:", "elif False:"),
    ("name bound", "automation_tools", "return value[:MAX_NAME]", "return value"),
    ("missing master on open surface", "automation_tools", "missing = declared == kernel.ANALYTIC_MASTER and not master_present", "missing = False"),
    ("unverified analytic claim", "automation_tools", "\"missing_master\" if missing else \"not_audited\"", "\"missing_master\" if missing else \"analytic_validated\""),
    ("secret-safe errors", "automation_host", "code = code if type(code) is str and code in SAFE_ERRORS else \"read_failed\"", "code = str(exc)"),
)


def run_suite(sources, verbosity=0):
    package, tools, bridge, kernel = load_modules(sources)
    cls = type("IsolatedControls", (Controls,), {
        "tools": tools, "bridge_module": bridge, "kernel": kernel})
    output = io.StringIO()
    try:
        result = unittest.TextTestRunner(stream=output, verbosity=verbosity).run(
            unittest.defaultTestLoader.loadTestsFromTestCase(cls))
        return result, output.getvalue()
    finally:
        unload(package)


def main():
    result, text = run_suite(SOURCES, verbosity=2)
    print(text, end="")
    if not result.wasSuccessful():
        return 1
    for label, module, old, new in MUTATIONS:
        if SOURCES[module].count(old) != 1:
            print("FAIL: mutation anchor", label)
            return 1
        sources = dict(SOURCES)
        sources[module] = sources[module].replace(old, new, 1)
        mutant, _text = run_suite(sources)
        if mutant.wasSuccessful():
            print("FAIL: surviving mutation", label)
            return 1
        print("RED confirmed:", label)
    restored, text = run_suite(SOURCES)
    if not restored.wasSuccessful():
        print(text)
        return 1
    print(f"PASS: {result.testsRun} controls; {len(MUTATIONS)} in-memory mutations RED; original GREEN")
    return 0


if __name__ == "__main__":
    sys.exit(main())
