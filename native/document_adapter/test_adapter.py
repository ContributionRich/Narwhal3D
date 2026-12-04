#!/usr/bin/env python3
"""Qualification tests for _narwhal_document_adapter (#234 CREATE_POINT slice).

Run with the bundled interpreter (has rhino3dm; no Blender needed):

  tools/blender-patched/5.2/python/bin/python3.13 -B native/document_adapter/test_adapter.py \
      --library /var/tmp/nw-document-adapter/build/_narwhal_document_adapter.so \
      --core /var/tmp/nw-document-adapter/core-target/release/libnarwhal_application_core.so \
      [--fault-library PATH ...] [--observer PATH] [--case NAME]

Each --fault-library is run in its own child process (one native module per process).
Why Python: this is the CPython host boundary under test (sys.monitoring, rhino3dm
originals, ctypes into the loaded core). No geometry is computed here.
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes
import gc
import importlib.machinery
import importlib.util
import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
import uuid

import rhino3dm as r3

ARGS = None
ADAPTER = None   # the loaded extension module
CORE = None      # ctypes handle to the ALREADY loaded application core

# rhino3dm's ORIGINAL pybind callables, captured before anything could wrap them
# (narwhal3d/model.py _install_watch must capture the same set before wrapping).
ORIGINALS = {
    "objects_get": vars(r3.File3dm)["Objects"].fget,
    "add_point": vars(r3.File3dmObjectTable)["AddPoint"],
    "delete": vars(r3.File3dmObjectTable)["Delete"],
    "attributes_type": r3.ObjectAttributes,
    "attributes_init": vars(r3.ObjectAttributes)["__init__"],
    "name_set": vars(r3.ObjectAttributes)["Name"].fset,
    "layer_set": vars(r3.ObjectAttributes)["LayerIndex"].fset,
    "find_id": vars(r3.File3dmObjectTable)["FindId"],
    "object_geometry": vars(r3.File3dmObject)["Geometry"].fget,
    "object_attributes": vars(r3.File3dmObject)["Attributes"].fget,
    "add": vars(r3.File3dmObjectTable)["Add"],
    "mode_set": vars(r3.ObjectAttributes)["Mode"].fset,
    "mode_type": r3.ObjectMode,
    "translation": r3.Transform.Translation,
    "geometry_transform": vars(r3.GeometryBase)["Transform"],
    "duplicate": vars(r3.GeometryBase)["Duplicate"],
    "user_string_count": vars(r3.CommonObject)["UserStringCount"].fget,
}

# ---------------------------------------------------------------- command_core ABI
NC_OK, NC_STALE, NC_BUSY, NC_CLOSED, NC_DUPLICATE = 0, 4, 5, 7, 8
COMMAND_POINT, INPUT_TEXT, TRANSITION_EFFECT, EFFECT_CREATE_POINT = 1, 3, 2, 1
COMMAND_DELETE, EFFECT_DELETE_OBJECTS = 2, 2
COMMAND_HIDE, COMMAND_LOCK, COMMAND_SHOW, COMMAND_UNLOCK, COMMAND_MOVE = 3, 4, 5, 6, 7
_Bytes = ctypes.POINTER(ctypes.c_uint8)


class Session(ctypes.Structure):
    _fields_ = [("slot", ctypes.c_uint32), ("generation", ctypes.c_uint32)]


class Config(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("command", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("document_revision", ctypes.c_uint64), ("context", ctypes.c_void_p)]


class Result(ctypes.Structure):
    _fields_ = [("status", ctypes.c_int32), ("session", Session)]


class Input(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64),
                ("kind", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("point", ctypes.c_double * 3), ("text", _Bytes), ("text_len", ctypes.c_size_t),
                ("context", ctypes.c_void_p)]


class Claim(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("effect", ctypes.c_uint64),
                ("document_revision", ctypes.c_uint64), ("effect_kind", ctypes.c_uint32),
                ("reserved", ctypes.c_uint32), ("effect_revision", ctypes.c_uint64),
                ("point", ctypes.c_double * 3)]


class Text(ctypes.Structure):
    _fields_ = [("text", _Bytes), ("len", ctypes.c_size_t)]


class Context(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("origin", ctypes.c_double * 3), ("xaxis", ctypes.c_double * 3),
                ("yaxis", ctypes.c_double * 3), ("zaxis", ctypes.c_double * 3),
                ("model_unit", _Bytes), ("model_unit_len", ctypes.c_size_t),
                ("selection", ctypes.POINTER(Text)), ("selection_len", ctypes.c_size_t)]


class Reply(ctypes.Structure):
    _fields_ = [("version", ctypes.c_uint32), ("size", ctypes.c_uint32),
                ("request", ctypes.c_uint64), ("document_revision", ctypes.c_uint64),
                ("transition", ctypes.c_uint32), ("effect_kind", ctypes.c_uint32),
                ("flags", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("effect", ctypes.c_uint64), ("effect_revision", ctypes.c_uint64),
                ("point", ctypes.c_double * 3),
                ("prompt", _Bytes), ("prompt_capacity", ctypes.c_size_t), ("prompt_len", ctypes.c_size_t),
                ("message", _Bytes), ("message_capacity", ctypes.c_size_t), ("message_len", ctypes.c_size_t)]


def _reply():
    prompt, message = (ctypes.c_uint8 * 8192)(), (ctypes.c_uint8 * 8192)()
    out = Reply(version=1, size=ctypes.sizeof(Reply), prompt=ctypes.cast(prompt, _Bytes),
                prompt_capacity=8192, message=ctypes.cast(message, _Bytes), message_capacity=8192)
    return out, (prompt, message)


def load_core(path):
    lib = ctypes.CDLL(path)
    lib.nc_session_create.argtypes = [ctypes.POINTER(Config), ctypes.POINTER(Reply)]
    lib.nc_session_create.restype = Result
    lib.nc_session_feed.argtypes = [Session, ctypes.POINTER(Input), ctypes.POINTER(Reply)]
    lib.nc_session_feed.restype = ctypes.c_int32
    lib.nc_session_claim.argtypes = [Session, ctypes.POINTER(Claim)]
    lib.nc_session_claim.restype = ctypes.c_int32
    lib.nc_session_destroy.argtypes = [Session]
    lib.nc_session_destroy.restype = ctypes.c_int32
    for name in ("narwhal_object_registry_json",):
        getattr(lib, name).argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t]
        getattr(lib, name).restype = ctypes.c_ssize_t
    lib.narwhal_object_registry_observe.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p,
                                                    ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t]
    lib.narwhal_object_registry_observe.restype = ctypes.c_ssize_t
    return lib


def registry(op, **fields):
    data = json.dumps(dict(op=op, **fields)).encode()
    out = ctypes.create_string_buffer(1 << 20)
    n = CORE.narwhal_object_registry_json(data, len(data), out, len(out))
    reply = json.loads(out.raw[:n])
    if reply.get("status") != "ok":
        raise RuntimeError(reply)
    return reply


def observe(header, data):
    header = json.dumps(header).encode()
    out = ctypes.create_string_buffer(4096)
    n = CORE.narwhal_object_registry_observe(header, len(header), data, len(data), out, len(out))
    return json.loads(out.raw[:n])


class DeleteSession:
    """A real native selection session (Delete by default) whose preselection, or a
    step-less command, becomes the effect at once."""

    def __init__(self, revision, names, command=COMMAND_DELETE):
        keep = [(ctypes.c_uint8 * len(n.encode())).from_buffer_copy(n.encode()) for n in names]
        texts = (Text * len(names))(*[Text(ctypes.cast(k, _Bytes), len(k)) for k in keep])
        unit = (ctypes.c_uint8 * 11).from_buffer_copy(b"Millimeters")
        context = Context(1, ctypes.sizeof(Context), (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0),
                          (0.0, 0.0, 1.0), ctypes.cast(unit, _Bytes), 11, texts, len(names))
        out, self._keep = _reply()
        config = Config(1, ctypes.sizeof(Config), command, 0, revision,
                        ctypes.cast(ctypes.pointer(context), ctypes.c_void_p))
        result = CORE.nc_session_create(ctypes.byref(config), ctypes.byref(out))
        assert result.status == NC_OK, result.status
        assert out.transition == TRANSITION_EFFECT and out.effect_kind == command, out.effect_kind
        self.handle = Session(result.session.slot, result.session.generation)
        self.request, self.effect = out.request, out.effect

    claim_status = None  # bound below (same record as Point)

    def args(self):
        return self.handle.slot, self.handle.generation, self.request, self.effect

    def destroy(self):
        CORE.nc_session_destroy(self.handle)


class MoveSession(DeleteSession):
    """A real native Move session: preselected names, then typed from/to points."""

    def __init__(self, revision, names, start="0,0,0", end="1.5,-2,0.25"):
        keep = [(ctypes.c_uint8 * len(n.encode())).from_buffer_copy(n.encode()) for n in names]
        texts = (Text * len(names))(*[Text(ctypes.cast(k, _Bytes), len(k)) for k in keep])
        unit = (ctypes.c_uint8 * 11).from_buffer_copy(b"Millimeters")
        self._context = Context(1, ctypes.sizeof(Context), (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0),
                                (0.0, 0.0, 1.0), ctypes.cast(unit, _Bytes), 11, texts, len(names))
        self._keep_all = (keep, texts, unit)
        out, self._keep = _reply()
        config = Config(1, ctypes.sizeof(Config), COMMAND_MOVE, 0, revision,
                        ctypes.cast(ctypes.pointer(self._context), ctypes.c_void_p))
        result = CORE.nc_session_create(ctypes.byref(config), ctypes.byref(out))
        assert result.status == NC_OK, result.status
        self.handle = Session(result.session.slot, result.session.generation)
        self.feed(start, revision, 1)
        reply = self.feed(end, revision, 2)
        assert reply.transition == TRANSITION_EFFECT and reply.effect_kind == COMMAND_MOVE, reply.effect_kind
        self.request, self.effect, self.vector = reply.request, reply.effect, tuple(reply.point)


class PointSession:
    """A real native Point session fed one typed coordinate."""

    def __init__(self, revision, text="0.1,0.2,0.3"):
        out, self._keep = _reply()
        config = Config(1, ctypes.sizeof(Config), COMMAND_POINT, 0, revision, None)
        result = CORE.nc_session_create(ctypes.byref(config), ctypes.byref(out))
        assert result.status == NC_OK, result.status
        self.handle = Session(result.session.slot, result.session.generation)
        reply = self.feed(text, revision, request=1)
        assert reply.transition == TRANSITION_EFFECT and reply.effect_kind == EFFECT_CREATE_POINT
        self.request, self.effect = reply.request, reply.effect
        self.point = tuple(reply.point)

    def feed_status(self, text, revision, request):
        data = text.encode()
        buf = (ctypes.c_uint8 * len(data)).from_buffer_copy(data)
        record = Input(1, ctypes.sizeof(Input), request, revision, INPUT_TEXT, 0, (0.0, 0.0, 0.0),
                       ctypes.cast(buf, _Bytes), len(data), None)
        out, keep = _reply()
        status = CORE.nc_session_feed(self.handle, ctypes.byref(record), ctypes.byref(out))
        return status, out

    def feed(self, text, revision, request):
        status, out = self.feed_status(text, revision, request)
        assert status == NC_OK, status
        return out

    def claim_status(self, revision):
        record = Claim(1, ctypes.sizeof(Claim), self.request, self.effect, revision, 0, 0, 0, (0.0, 0.0, 0.0))
        return CORE.nc_session_claim(self.handle, ctypes.byref(record))

    def args(self):
        return self.handle.slot, self.handle.generation, self.request, self.effect

    def destroy(self):
        CORE.nc_session_destroy(self.handle)


DeleteSession.claim_status = PointSession.claim_status
MoveSession.feed = PointSession.feed
DeleteSession.feed_status = PointSession.feed_status


def load_adapter(path):
    loader = importlib.machinery.ExtensionFileLoader("_narwhal_document_adapter", path)
    spec = importlib.util.spec_from_file_location("_narwhal_document_adapter", path, loader=loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def bits(point):
    return struct.pack("<3d", *point)


def location(obj):
    p = obj.Geometry.Location
    return (p.X, p.Y, p.Z)


@contextlib.contextmanager
def outcome(test, kind, pattern=""):
    """Assert the adapter's outcome CLASS and reason; any other outcome is a FAIL, not an ERROR."""
    try:
        yield
    except ADAPTER.AdapterError as exc:
        test.assertIsInstance(exc, kind, f"{type(exc).__name__}: {exc}")
        if pattern:
            test.assertRegex(str(exc), pattern)
        return
    test.fail(f"expected {kind.__name__}, but the call succeeded")


class Document:
    """A real File3dm with two layers, one pre-existing object and a live registry owner."""

    def __init__(self, extra=()):
        self.file = r3.File3dm()
        for name in ("Default", "Parts"):
            layer = r3.Layer()
            layer.Name = name
            self.file.Layers.Add(layer)
        attrs = r3.ObjectAttributes()
        attrs.Name = "Existing"
        self.existing = str(self.file.Objects.AddPoint(5.0, 6.0, 7.0, attrs))
        self.ids = {}
        for i, name in enumerate(extra):
            attrs = r3.ObjectAttributes()
            attrs.Name = name
            self.ids[name] = str(self.file.Objects.AddPoint(float(i), 0.0, 0.0, attrs))
        self.owner = registry("create", rows=[])["owner"]
        registry("track", owner=self.owner)
        reply = observe({"op": "index", "owner": self.owner, "revision": 0}, ADAPTER.index(self.file))
        assert reply["status"] == "ok", reply
        registry("bind_display", owner=self.owner, id=self.existing, display="Existing 1")

    def revision(self):
        return registry("info", owner=self.owner)["revision"]

    def info(self):
        return registry("info", owner=self.owner)

    def index(self):
        return ADAPTER.index(self.file)

    def close(self):
        registry("close", owner=self.owner)


class AdapterTests(unittest.TestCase):
    def setUp(self):
        self.adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        self.doc = Document()

    def tearDown(self):
        self.doc.close()

    def apply(self, session, label="Point 7", layer=1, adapter=None):
        return ADAPTER.apply_create_point(adapter or self.adapter, self.doc.file, *session.args(),
                                          self.doc.owner, label, layer)

    def test_exact_create(self):
        base = self.doc.revision()
        before = len(self.doc.file.Objects)
        session = PointSession(base)
        result = self.apply(session)
        (new_id,) = result["added"]
        self.assertEqual(result["revision"], base + 1)
        self.assertEqual(self.doc.revision(), base + 1)          # exactly one revision step
        self.assertEqual(result["message"], "Created Point 7")
        self.assertEqual(str(uuid.UUID(new_id)), new_id)
        self.assertEqual(len(self.doc.file.Objects), before + 1)
        obj = self.doc.file.Objects.FindId(new_id)
        self.assertEqual(obj.Attributes.Name, "Point 7")
        self.assertEqual(obj.Attributes.LayerIndex, 1)
        self.assertEqual(bits(location(obj)), bits(session.point))
        self.assertIsInstance(obj.Geometry, r3.Point)
        row = registry("get", owner=self.doc.owner, id=new_id)["row"]
        self.assertEqual((row["name"], row["display"]), ("Point 7", "Point 7"))
        self.assertEqual(registry("get", owner=self.doc.owner, id=self.doc.existing)["row"]["display"], "Existing 1")
        self.assertEqual(self.doc.info()["count"], before + 1)
        # Session finished: further input is refused as CLOSED.
        self.assertEqual(session.feed_status("1,1,1", base + 1, request=2)[0], NC_CLOSED)
        # Persisted exactly: save, reload, compare identity/name/layer/location bitwise.
        with tempfile.TemporaryDirectory(prefix="nw-adapter-") as folder:
            path = os.path.join(folder, "created.3dm")
            self.assertTrue(self.doc.file.Write(path, 8))
            reloaded = r3.File3dm.Read(path)
            again = reloaded.Objects.FindId(new_id)
            self.assertIsNotNone(again)
            self.assertEqual(str(again.Attributes.Id), new_id)
            self.assertEqual(again.Attributes.Name, "Point 7")
            self.assertEqual(again.Attributes.LayerIndex, 1)
            self.assertEqual(bits(location(again)), bits(session.point))
        session.destroy()

    def test_duplicate_apply_refused_without_insertion(self):
        session = PointSession(self.doc.revision())
        self.apply(session)
        index, revision, calls = self.doc.index(), self.doc.revision(), ADAPTER.sdk_calls()
        with outcome(self, ADAPTER.Refused, rf"session claim refused \(status {NC_DUPLICATE}\)"):
            self.apply(session)
        self.assertEqual(self.doc.index(), index)
        self.assertEqual(self.doc.revision(), revision)
        self.assertEqual(ADAPTER.sdk_calls(), calls)
        session.destroy()

    def test_stale_apply_refused_without_insertion(self):
        session = PointSession(self.doc.revision())
        registry("bind_display", owner=self.doc.owner, id=self.doc.existing, display="Renamed")
        index, revision, calls = self.doc.index(), self.doc.revision(), ADAPTER.sdk_calls()
        with outcome(self, ADAPTER.Refused, rf"session claim refused \(status {NC_STALE}\)"):
            self.apply(session)
        self.assertEqual((self.doc.index(), self.doc.revision(), ADAPTER.sdk_calls()), (index, revision, calls))
        # The refused claim changed nothing: the effect is still claimable at its base.
        self.assertEqual(session.claim_status(revision - 1), NC_OK)
        session.destroy()

    def test_unknown_session_makes_no_sdk_call(self):
        session = PointSession(self.doc.revision())
        index, calls = self.doc.index(), ADAPTER.sdk_calls()
        for args in ((60, 99, session.request, session.effect),
                     (session.handle.slot, session.handle.generation, session.request, session.effect + 1)):
            with outcome(self, ADAPTER.Refused, "session claim refused"):
                ADAPTER.apply_create_point(self.adapter, self.doc.file, *args, self.doc.owner, "P", 0)
        self.assertEqual((self.doc.index(), ADAPTER.sdk_calls()), (index, calls))
        session.destroy()

    def test_verification_failure_compensates(self):
        # MEASURED: rhino3dm rewrites an absent layer index (5) to 0 on insertion, so the
        # native verification fails AFTER a real insertion -- a production failure path.
        base, index, info = self.doc.revision(), self.doc.index(), self.doc.info()
        session = PointSession(base)
        with outcome(self, ADAPTER.Compensated, "layer differs.*session resolved FAILED"):
            self.apply(session, layer=5)
        self.assertEqual(self.doc.index(), index)
        self.assertEqual(self.doc.info(), info)                   # registry untouched
        # Resolved FAILED: the session is finished and the effect cannot be claimed again.
        self.assertEqual(session.feed_status("1,1,1", base, request=2)[0], NC_CLOSED)
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)
        session.destroy()

    def test_unmediated_document_write_compensates(self):
        # An unjournaled external insertion makes the registry refuse publication; the
        # adapter's own insertion is undone and the external one is left untouched.
        base = self.doc.revision()
        session = PointSession(base)
        ORIGINALS["add_point"](ORIGINALS["objects_get"](self.doc.file), 9.0, 9.0, 9.0)
        index = self.doc.index()
        with outcome(self, ADAPTER.Compensated, "unmediated_object_index_write"):
            self.apply(session)
        self.assertEqual(self.doc.index(), index)
        self.assertFalse(self.doc.info()["authoritative"])
        session.destroy()

    def test_python_function_originals_refused(self):
        add = ORIGINALS["add_point"]

        def wrapped_add_point(table, *args):           # like narwhal3d/model.py _wrap_table
            return add(table, *args)

        for key, value in (("add_point", wrapped_add_point), ("delete", lambda *a: None),
                           ("name_set", vars(r3.ObjectAttributes)["Name"].fset.__call__),
                           ("objects_get", len), ("layer_set", print)):
            with self.subTest(key=key):
                with outcome(self, ADAPTER.Refused):
                    ADAPTER.open(ARGS.core, dict(ORIGINALS, **{key: value}))
        with outcome(self, ADAPTER.Refused, "missing"):
            ADAPTER.open(ARGS.core, {k: v for k, v in ORIGINALS.items() if k != "delete"})
        with outcome(self, ADAPTER.Refused, "unknown"):
            ADAPTER.open(ARGS.core, dict(ORIGINALS, extra=len))

        class Attributes(r3.ObjectAttributes):
            def __new__(cls, *a):
                return super().__new__(cls)
        with outcome(self, ADAPTER.Refused, "attributes_type"):
            ADAPTER.open(ARGS.core, dict(ORIGINALS, attributes_type=Attributes))

    def test_no_python_bytecode_during_apply(self):
        base = self.doc.revision()
        session = PointSession(base)
        mon = sys.monitoring
        tool = mon.PROFILER_ID
        started = []
        mon.use_tool_id(tool, "nw-adapter-test")
        mon.register_callback(tool, mon.events.PY_START, lambda code, offset: started.append(code))
        gc.collect()
        gc.disable()
        try:
            call = ADAPTER.apply_create_point
            args = (self.adapter, self.doc.file, *session.args(), self.doc.owner, "Point 7", 1)
            mon.set_events(tool, mon.events.PY_START)
            try:
                result = call(*args)              # ONLY the native call is monitored
            finally:
                mon.set_events(tool, 0)
            during_apply = list(started)
            # Control: the same monitor DOES see a mis-wired (wrapped Python) table function.
            add = ORIGINALS["add_point"]

            def wrapped_add_point(table, *args):
                return add(table, *args)
            started.clear()
            table = ORIGINALS["objects_get"](self.doc.file)
            mon.set_events(tool, mon.events.PY_START)
            try:
                extra = wrapped_add_point(table, 1.0, 1.0, 1.0)
            finally:
                mon.set_events(tool, 0)
            control = list(started)
        finally:
            gc.enable()
            mon.register_callback(tool, mon.events.PY_START, None)
            mon.free_tool_id(tool)
        self.assertEqual(result["revision"], base + 1)
        # DECLARED SDK BOUNDARY (MEASURED): rhino3dm 8.35.0 builds AddPoint's return value
        # with the stdlib `uuid.UUID(str)` constructor (bnd_uuid.cpp ON_UUID_to_Binding).
        # That single stdlib frame is inside the original pybind callable and cannot be
        # avoided through any original AddPoint overload. Nothing else may run: no
        # narwhal3d code, no wrapper, no import machinery.
        self.assertEqual(during_apply, [uuid.UUID.__init__.__code__],
                         [f"{c.co_qualname}@{c.co_filename}" for c in during_apply])
        self.assertIn(wrapped_add_point.__code__, control)
        self.assertGreater(len(control), len(during_apply))
        ORIGINALS["delete"](table, str(extra))
        session.destroy()

    def test_main_thread_required(self):
        session = PointSession(self.doc.revision())
        errors = []

        def worker():
            try:
                self.apply(session)
            except ADAPTER.Refused as exc:
                errors.append(str(exc))
        thread = threading.Thread(target=worker)
        thread.start()
        thread.join()
        self.assertEqual(len(errors), 1)
        self.assertIn("main thread", errors[0])
        self.assertEqual(session.claim_status(self.doc.revision()), NC_OK)
        session.destroy()

    def test_index_matches_observer(self):
        if not ARGS.observer:
            self.skipTest("--observer not supplied")
        spec = importlib.util.spec_from_file_location("_narwhal_document_observer", ARGS.observer)
        observer = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(observer)
        self.apply(PointSession(self.doc.revision()), label="Ünïcode ✓")
        self.assertEqual(ADAPTER.index(self.doc.file), observer.index(self.doc.file))


CORE_NOT_LOADED = r"""
import importlib.machinery, importlib.util, sys, ctypes
sys.path.insert(0, sys.argv[3])
import test_adapter as t
module = t.load_adapter(sys.argv[1])
try:
    module.open(sys.argv[2], dict(t.ORIGINALS))
    print("OPENED_WITHOUT_CORE")
except module.Refused as exc:
    print("REFUSED:", exc)
maps = open("/proc/self/maps").read()
print("CORE_MAPPED" if "libnarwhal_application_core" in maps else "CORE_NOT_MAPPED")
ctypes.CDLL(sys.argv[2])
module.open(sys.argv[2], dict(t.ORIGINALS))
print("OPENED_AFTER_LOAD")
"""


def rows(doc):
    """(id, name) rows of the live document, in physical order."""
    return [(str(o.Attributes.Id), o.Attributes.Name) for o in doc.file.Objects]


class DeleteTests(unittest.TestCase):
    """#234 slice 2: DELETE_OBJECTS through rhino3dm's original FindId/getters/Delete."""

    def setUp(self):
        self.adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        self.doc = Document(extra=("Alpha", "Beta", "Gamma"))

    def tearDown(self):
        self.doc.close()

    def apply(self, session):
        return ADAPTER.apply_delete_objects(self.adapter, self.doc.file, *session.args(), self.doc.owner)

    def test_exact_delete(self):
        base, before = self.doc.revision(), rows(self.doc)
        session = DeleteSession(base, ["alpha", "Gamma", "Missing"])   # case-insensitive, missing skipped
        started = []
        args = (self.adapter, self.doc.file, *session.args(), self.doc.owner)
        sys.monitoring.use_tool_id(4, "delete-proof")
        sys.monitoring.register_callback(4, sys.monitoring.events.PY_START, lambda c, _o: started.append(c))
        sys.monitoring.set_events(4, sys.monitoring.events.PY_START)
        try:
            result = ADAPTER.apply_delete_objects(*args)
        finally:
            sys.monitoring.set_events(4, 0)
            sys.monitoring.free_tool_id(4)
        self.assertEqual(started, [], "a native deletion runs no Python at all")
        ids = [self.doc.ids["Alpha"], self.doc.ids["Gamma"]]
        self.assertEqual(result["removed"], ids)
        self.assertEqual(result["message"], "Deleted 2 object(s)")
        self.assertEqual(result["revision"], base + 1)
        self.assertEqual(self.doc.revision(), base + 1)
        self.assertEqual(rows(self.doc), [r for r in before if r[0] not in ids])  # order kept
        for oid in ids:
            self.assertIsNone(registry("get", owner=self.doc.owner, id=oid)["row"])
        survivor = registry("get", owner=self.doc.owner, id=self.doc.existing)["row"]
        self.assertEqual(survivor["display"], "Existing 1")                # binds untouched
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)          # resolved
        session.destroy()

    def test_missing_names_apply_zero_without_sdk_calls(self):
        base, before, calls = self.doc.revision(), self.doc.index(), ADAPTER.sdk_calls()
        session = DeleteSession(base, ["Nope"])
        try:
            result = self.apply(session)
        except ADAPTER.AdapterError as exc:
            self.fail(f"a deletion of nothing must apply cleanly: {exc!r}")
        self.assertEqual((result["removed"], result["message"]), ([], "Deleted 0 object(s)"))
        self.assertEqual((result["revision"], self.doc.revision()), (base, base))
        self.assertEqual(self.doc.index(), before)
        self.assertEqual(ADAPTER.sdk_calls(), calls)
        session.destroy()

    def test_duplicate_names_delete_once(self):
        base = self.doc.revision()
        session = DeleteSession(base, ["Beta", "BETA", "beta"])
        result = self.apply(session)
        self.assertEqual(result["removed"], [self.doc.ids["Beta"]])
        self.assertEqual(result["message"], "Deleted 1 object(s)")
        session.destroy()

    def test_stale_and_repeated_delivery_refused_without_change(self):
        base, before = self.doc.revision(), self.doc.index()
        session = DeleteSession(base, ["Alpha"])
        self.apply(session)
        after = self.doc.index()
        with outcome(self, ADAPTER.Refused, "claim refused"):
            self.apply(session)                                             # duplicate delivery
        self.assertEqual(self.doc.index(), after)
        stale = DeleteSession(base, ["Beta"])                               # bound to the old revision
        with outcome(self, ADAPTER.Refused, "claim refused"):
            self.apply(stale)
        self.assertNotEqual(after, before)
        self.assertEqual(self.doc.index(), after)
        self.assertIn(self.doc.ids["Beta"], [r[0] for r in rows(self.doc)])
        session.destroy()
        stale.destroy()

    def test_point_effect_refused_by_delete(self):
        base, before = self.doc.revision(), self.doc.index()
        session = PointSession(base)
        with outcome(self, ADAPTER.Refused, "unsupported native effect"):
            self.apply(session)
        self.assertEqual((self.doc.index(), self.doc.revision()), (before, base))
        self.assertEqual(session.feed_status("1,1,1", base, 2)[0], NC_CLOSED)   # resolved FAILED
        session.destroy()

    def test_registry_document_disagreement_refused_before_any_deletion(self):
        ORIGINALS["delete"](ORIGINALS["objects_get"](self.doc.file), self.doc.ids["Beta"])  # unmediated
        base, before = self.doc.revision(), self.doc.index()
        session = DeleteSession(base, ["Alpha", "Beta"])
        with outcome(self, ADAPTER.Refused, "disagree"):
            self.apply(session)
        self.assertEqual(self.doc.index(), before)                          # Alpha NOT deleted
        self.assertEqual(self.doc.revision(), base)
        session.destroy()


def modes(doc):
    return {o.Attributes.Name: int(o.Attributes.Mode) for o in doc.file.Objects}


class ModeTests(unittest.TestCase):
    """#234 slice 3: Hide/Lock/Show/Unlock through the original Attributes getter and Mode setter."""

    def setUp(self):
        self.adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        self.doc = Document(extra=("Alpha", "Beta", "alpha"))

    def tearDown(self):
        self.doc.close()

    def apply(self, session):
        return ADAPTER.apply_set_mode(self.adapter, self.doc.file, *session.args(), self.doc.owner)

    def test_hide_by_name_matches_every_object_case_insensitively(self):
        base = self.doc.revision()
        session = DeleteSession(base, ["ALPHA", "Missing"], COMMAND_HIDE)
        started = []
        args = (self.adapter, self.doc.file, *session.args(), self.doc.owner)
        sys.monitoring.use_tool_id(4, "mode-proof")
        sys.monitoring.register_callback(4, sys.monitoring.events.PY_START, lambda c, _o: started.append(c))
        sys.monitoring.set_events(4, sys.monitoring.events.PY_START)
        try:
            result = ADAPTER.apply_set_mode(*args)
        finally:
            sys.monitoring.set_events(4, 0)
            sys.monitoring.free_tool_id(4)
        self.assertEqual(started, [], "a native mode change runs no Python bytecode")
        self.assertEqual(modes(self.doc), {"Existing": 0, "Alpha": 1, "Beta": 0, "alpha": 1})
        self.assertEqual(sorted(result["changed"]), sorted([self.doc.ids["Alpha"], self.doc.ids["alpha"]]))
        self.assertEqual((result["message"], result["revision"]), ("", base))   # silent
        dirty = {row[0] for row in registry("dirty", owner=self.doc.owner)["rows"]}
        self.assertEqual(dirty, set(result["changed"]), "exactly the changed objects journalled")
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)
        session.destroy()

    def test_lock_then_unlock_all_locked(self):
        base = self.doc.revision()
        lock = DeleteSession(base, ["Beta", "Existing"], COMMAND_LOCK)
        self.apply(lock)
        self.assertEqual(modes(self.doc), {"Existing": 2, "Alpha": 0, "Beta": 2, "alpha": 0})
        unlock = DeleteSession(base, [], COMMAND_UNLOCK)
        result = self.apply(unlock)
        self.assertEqual(result["message"], "Unlocking 2 objects.")
        self.assertEqual(set(modes(self.doc).values()), {0})
        lock.destroy()
        unlock.destroy()

    def test_show_only_hidden_and_report_none(self):
        base = self.doc.revision()
        hide = DeleteSession(base, ["Beta"], COMMAND_HIDE)
        self.apply(hide)
        lock = DeleteSession(base, ["Alpha"], COMMAND_LOCK)       # locked objects stay locked
        self.apply(lock)
        show = DeleteSession(base, [], COMMAND_SHOW)
        self.assertEqual(self.apply(show)["message"], "Showing one hidden object.")
        self.assertEqual(modes(self.doc), {"Existing": 0, "Alpha": 2, "Beta": 0, "alpha": 2})  # both locked
        calls = ADAPTER.sdk_calls()
        again = DeleteSession(base, [], COMMAND_SHOW)
        result = self.apply(again)
        self.assertEqual((result["message"], result["changed"]), ("No objects are hidden.", []))
        self.assertEqual(ADAPTER.sdk_calls(), calls, "nothing to change: no SDK call")
        for s in (hide, lock, show, again):
            s.destroy()

    def test_stale_claim_and_wrong_effect_refused_without_change(self):
        base, before = self.doc.revision(), modes(self.doc)
        stale = DeleteSession(base + 1, ["Alpha"], COMMAND_HIDE)
        with outcome(self, ADAPTER.Refused, "claim refused"):
            self.apply(stale)
        point = PointSession(base)
        with outcome(self, ADAPTER.Refused, "unsupported native effect"):
            self.apply(point)
        deleting = DeleteSession(base, ["Alpha"])
        with outcome(self, ADAPTER.Refused, "unsupported native effect"):
            self.apply(deleting)
        self.assertEqual(modes(self.doc), before)
        for s in (stale, point, deleting):
            s.destroy()


def locations(doc):
    out = {}
    for o in doc.file.Objects:
        g = o.Geometry
        box = g.GetBoundingBox()
        out[o.Attributes.Name] = (box.Min.X, box.Min.Y, box.Min.Z, box.Max.X, box.Max.Y, box.Max.Z)
    return out


class TranslateTests(unittest.TestCase):
    """#234 transform slice: untagged geometry through the original Transform."""

    def setUp(self):
        self.adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        self.doc = Document(extra=("Alpha", "Beta"))
        attrs = r3.ObjectAttributes()
        attrs.Name = "Curve"
        curve = r3.NurbsCurve.Create(False, 3, [r3.Point3d(0, 0, 0), r3.Point3d(1, 2, 0),
                                                 r3.Point3d(3, -1, 1), r3.Point3d(4, 0, 2)])
        added = str(ORIGINALS["add"](ORIGINALS["objects_get"](self.doc.file), curve, attrs))
        registry("mark", owner=self.doc.owner, ids=[added], moved=True)       # an announced add
        reply = observe({"op": "index", "owner": self.doc.owner, "revision": self.doc.revision()},
                        self.doc.index())
        assert reply["status"] == "ok", reply

    def tearDown(self):
        self.doc.close()

    def apply(self, session):
        return ADAPTER.apply_translate_objects(self.adapter, self.doc.file, *session.args(), self.doc.owner)

    def test_exact_translation_of_untagged_geometry(self):
        base, before = self.doc.revision(), locations(self.doc)
        dirty_before = {row[0] for row in registry("dirty", owner=self.doc.owner)["rows"]}
        session = MoveSession(base, ["alpha", "CURVE", "Missing"])
        self.assertEqual(session.vector, (1.5, -2.0, 0.25))
        started = []
        args = (self.adapter, self.doc.file, *session.args(), self.doc.owner)
        sys.monitoring.use_tool_id(4, "translate-proof")
        sys.monitoring.register_callback(4, sys.monitoring.events.PY_START, lambda c, _o: started.append(c))
        sys.monitoring.set_events(4, sys.monitoring.events.PY_START)
        try:
            result = ADAPTER.apply_translate_objects(*args)
        finally:
            sys.monitoring.set_events(4, 0)
            sys.monitoring.free_tool_id(4)
        self.assertEqual(started, [], "a native translation runs no Python bytecode")
        self.assertEqual(result["message"], "Moved 2 object(s)")
        after = locations(self.doc)
        for name in ("Alpha", "Curve"):
            want = tuple(v + d for v, d in zip(before[name], session.vector * 2))
            self.assertEqual(after[name], want, name)
        for name in ("Existing", "Beta"):
            self.assertEqual(after[name], before[name], name)
        self.assertEqual(self.doc.index(), self.doc.index())                 # order untouched
        dirty = {row[0] for row in registry("dirty", owner=self.doc.owner)["rows"]}
        self.assertEqual(dirty, dirty_before | set(result["moved"]))
        self.assertIn(self.doc.ids["Alpha"], dirty - dirty_before, "the moved point is journalled")
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)
        session.destroy()

    def test_tagged_geometry_is_not_native_and_nothing_changes(self):
        tagged = ORIGINALS["find_id"](ORIGINALS["objects_get"](self.doc.file), self.doc.ids["Beta"])
        ORIGINALS["object_geometry"](tagged).SetUserString("Narwhal3D:Recipe", "{}")
        base, before, index = self.doc.revision(), locations(self.doc), self.doc.index()
        dirty = registry("dirty", owner=self.doc.owner)["rows"]
        session = MoveSession(base, ["Alpha", "Beta"])
        with outcome(self, ADAPTER.NotNative, "bridge.transform_geometry"):
            self.apply(session)
        self.assertEqual((locations(self.doc), self.doc.index()), (before, index))   # Alpha NOT moved
        self.assertEqual(registry("dirty", owner=self.doc.owner)["rows"], dirty)
        # The effect stays claimed but pending, for the host to perform and resolve.
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)
        self.assertEqual(session.feed_status("x", base, 3)[0], NC_BUSY)
        session.destroy()

    def test_stale_and_wrong_effect_refused_without_change(self):
        base, before = self.doc.revision(), locations(self.doc)
        stale = MoveSession(base + 1, ["Alpha"])
        with outcome(self, ADAPTER.Refused, "claim refused"):
            self.apply(stale)
        hide = DeleteSession(base, ["Alpha"], COMMAND_HIDE)
        with outcome(self, ADAPTER.Refused, "unsupported native effect"):
            self.apply(hide)
        self.assertEqual(locations(self.doc), before)
        stale.destroy()
        hide.destroy()


class LoadTests(unittest.TestCase):
    def test_refuses_when_core_not_loaded(self):
        out = subprocess.run([sys.executable, "-I", "-B", "-c", CORE_NOT_LOADED, ARGS.library, ARGS.core,
                              os.path.dirname(os.path.abspath(__file__))],
                             capture_output=True, text=True, timeout=60)
        self.assertEqual(out.returncode, 0, out.stderr)
        lines = out.stdout.splitlines()
        self.assertTrue(lines[0].startswith("REFUSED: application core is not loaded"), out.stdout)
        self.assertEqual(lines[1:], ["CORE_NOT_MAPPED", "OPENED_AFTER_LOAD"])


class FaultTests(unittest.TestCase):
    """Run only against a qualification fault build (ADAPTER_FAULT != 0)."""

    def test_fault_compensation(self):
        fault = ADAPTER.fault()
        adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        doc = Document()
        try:
            base, index, info = doc.revision(), doc.index(), doc.info()
            session = PointSession(base)
            if fault in (1, 2):
                reason = "after insertion" if fault == 1 else "at publication"
                with outcome(self, ADAPTER.Compensated, reason):
                    ADAPTER.apply_create_point(adapter, doc.file, *session.args(), doc.owner, "P", 1)
                self.assertEqual(doc.index(), index)                       # document unchanged
                self.assertEqual(doc.revision(), base)                     # registry unchanged
                self.assertEqual(doc.info()["count"], info["count"])
                self.assertEqual(session.claim_status(base), NC_DUPLICATE)  # resolved
                self.assertEqual(session.feed_status("1,1,1", base, 2)[0], NC_CLOSED)
            elif fault == 3:
                with outcome(self, ADAPTER.CompensationFailed, "registry owner invalidated"):
                    ADAPTER.apply_create_point(adapter, doc.file, *session.args(), doc.owner, "P", 1)
                self.assertFalse(doc.info()["authoritative"])
                reply = observe({"op": "index", "owner": doc.owner, "revision": doc.revision()}, doc.index())
                self.assertEqual(reply.get("code"), "authority_invalid", reply)  # owner invalidated
                self.assertNotEqual(doc.index(), index)                     # nothing else destroyed
                self.assertEqual(session.feed_status("1,1,1", base, 2)[0], NC_BUSY)  # left for host
            else:
                self.fail(f"unknown fault build {fault}")
            session.destroy()
        finally:
            doc.close()

    def test_fault_mode_compensation(self):
        fault = ADAPTER.fault()
        adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        doc = Document(extra=("Alpha", "Beta"))
        try:
            base, before = doc.revision(), modes(doc)
            session = DeleteSession(base, ["Alpha", "Beta"], COMMAND_LOCK)
            if fault in (1, 2):
                reason = "after deletion" if fault == 1 else "at publication"
                with outcome(self, ADAPTER.Compensated, reason):
                    ADAPTER.apply_set_mode(adapter, doc.file, *session.args(), doc.owner)
                self.assertEqual(modes(doc), before)                          # modes restored
                self.assertEqual(doc.revision(), base)
                self.assertEqual(session.feed_status("x", base, 2)[0], NC_CLOSED)
            elif fault == 3:
                with outcome(self, ADAPTER.CompensationFailed, "registry owner invalidated"):
                    ADAPTER.apply_set_mode(adapter, doc.file, *session.args(), doc.owner)
                reply = observe({"op": "index", "owner": doc.owner, "revision": doc.revision()}, doc.index())
                self.assertEqual(reply.get("code"), "authority_invalid", reply)
                self.assertEqual(session.feed_status("x", base, 2)[0], NC_BUSY)
            else:
                self.fail(f"unknown fault build {fault}")
            session.destroy()
        finally:
            doc.close()

    def test_fault_translate_compensation(self):
        fault = ADAPTER.fault()
        adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        doc = Document(extra=("Alpha", "Beta"))
        try:
            base, before, rows_before = doc.revision(), locations(doc), sorted(rows(doc))
            session = MoveSession(base, ["Alpha", "Beta"])
            if fault in (1, 2):
                reason = "after deletion" if fault == 1 else "at publication"
                with outcome(self, ADAPTER.Compensated, reason):
                    ADAPTER.apply_translate_objects(adapter, doc.file, *session.args(), doc.owner)
                self.assertEqual(locations(doc), before)                      # exact geometry back
                self.assertEqual(sorted(rows(doc)), rows_before)               # same ids and names
                reply = observe({"op": "index", "owner": doc.owner, "revision": base}, doc.index())
                self.assertEqual(reply["status"], "ok", reply)                 # re-adds announced
                self.assertEqual(session.feed_status("x", base, 3)[0], NC_CLOSED)
            elif fault == 3:
                with outcome(self, ADAPTER.CompensationFailed, "registry owner invalidated"):
                    ADAPTER.apply_translate_objects(adapter, doc.file, *session.args(), doc.owner)
                reply = observe({"op": "index", "owner": doc.owner, "revision": doc.revision()}, doc.index())
                self.assertEqual(reply.get("code"), "authority_invalid", reply)
            else:
                self.fail(f"unknown fault build {fault}")
            session.destroy()
        finally:
            doc.close()

    def test_fault_delete_compensation(self):
        fault = ADAPTER.fault()
        adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        doc = Document(extra=("Alpha", "Beta"))
        try:
            base, before, info = doc.revision(), rows(doc), doc.info()
            geometry = {r[0]: location(doc.file.Objects.FindId(r[0])) for r in before}
            session = DeleteSession(base, ["Alpha", "Beta"])
            if fault in (1, 2):
                reason = "after deletion" if fault == 1 else "at publication"
                with outcome(self, ADAPTER.Compensated, reason):
                    ADAPTER.apply_delete_objects(adapter, doc.file, *session.args(), doc.owner)
                self.assertEqual(sorted(rows(doc)), sorted(before))          # same ids and names
                self.assertEqual({r[0]: location(doc.file.Objects.FindId(r[0])) for r in rows(doc)},
                                 geometry)                                    # same exact geometry
                self.assertEqual(doc.revision(), base)                        # nothing published
                self.assertEqual(doc.info()["count"], info["count"])
                # The re-add moved rows physically; the marks make that an admitted change
                # (an unannounced change would invalidate the owner: authority_invalid).
                reply = observe({"op": "index", "owner": doc.owner, "revision": base}, doc.index())
                self.assertEqual(reply["status"], "ok", reply)
                self.assertEqual(session.feed_status("x", base, 2)[0], NC_CLOSED)
            elif fault == 3:
                with outcome(self, ADAPTER.CompensationFailed, "registry owner invalidated"):
                    ADAPTER.apply_delete_objects(adapter, doc.file, *session.args(), doc.owner)
                reply = observe({"op": "index", "owner": doc.owner, "revision": doc.revision()}, doc.index())
                self.assertEqual(reply.get("code"), "authority_invalid", reply)  # owner invalidated
                self.assertEqual(session.feed_status("x", base, 2)[0], NC_BUSY)
            else:
                self.fail(f"unknown fault build {fault}")
            session.destroy()
        finally:
            doc.close()


def main():
    global ARGS, ADAPTER, CORE
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", required=True)
    parser.add_argument("--core", required=True)
    parser.add_argument("--observer")
    parser.add_argument("--fault-library", action="append", default=[])
    parser.add_argument("--case")
    ARGS, rest = parser.parse_known_args()
    ARGS.core = os.path.abspath(ARGS.core)
    ADAPTER = load_adapter(ARGS.library)
    CORE = load_core(ARGS.core)
    loader = unittest.TestLoader()
    if ADAPTER.fault():
        suite = loader.loadTestsFromTestCase(FaultTests)
    else:
        suite = unittest.TestSuite([loader.loadTestsFromTestCase(AdapterTests),
                                    loader.loadTestsFromTestCase(DeleteTests),
                                    loader.loadTestsFromTestCase(ModeTests),
                                    loader.loadTestsFromTestCase(TranslateTests),
                                    loader.loadTestsFromTestCase(LoadTests)])
    if ARGS.case:
        suite = unittest.TestSuite(t for group in suite for t in group if t.id().endswith(ARGS.case))
    ok = unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful()
    for path in ARGS.fault_library:
        child = subprocess.run([sys.executable, "-B", os.path.abspath(__file__), "--library", path,
                                "--core", ARGS.core], timeout=120)
        print(f"FAULT_BUILD {path}: {'GREEN' if child.returncode == 0 else 'RED'}", flush=True)
        ok = ok and child.returncode == 0
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
