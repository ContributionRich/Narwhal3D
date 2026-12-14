#!/usr/bin/env python3
"""Qualification tests for _narwhal_document_adapter (#234 slices, #219 Line, #220 Circle, #224 Copy,
#225-#227 Rotate/Scale/Mirror).

Run with the bundled interpreter (has rhino3dm; no Blender needed):

  tools/blender-patched/5.2/python/bin/python3.13 -B native/document_adapter/test_adapter.py \
      --library /var/tmp/nw-document-adapter/build/_narwhal_document_adapter.so \
      --core /var/tmp/nw-document-adapter/core-target/release/libnarwhal_application_core.so \
      [--fault-library PATH ...] [--observer PATH] [--case NAME]

Table-driven: one runner per contract, one row per effect. Each --fault-library runs in its
own child process (one native module per process).
Windows: the same arguments with the .pyd and narwhal_application_core.dll (build.ps1).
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
import os
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
import uuid

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
ARGS = None
ADAPTER = None   # the loaded extension module
CORE = None      # ctypes handle to the ALREADY loaded application core

# rhino3dm's ORIGINAL pybind callables, captured before anything could wrap them
# (narwhal3d/model.py _install_watch must capture the same set before wrapping).
_T, _A, _O, _G = (vars(r3.File3dmObjectTable), vars(r3.ObjectAttributes), vars(r3.File3dmObject),
                  vars(r3.GeometryBase))
ORIGINALS = {
    "objects_get": vars(r3.File3dm)["Objects"].fget, "add_point": _T["AddPoint"], "delete": _T["Delete"],
    "attributes_type": r3.ObjectAttributes, "attributes_init": _A["__init__"],
    "name_set": _A["Name"].fset, "layer_set": _A["LayerIndex"].fset, "find_id": _T["FindId"],
    "object_geometry": _O["Geometry"].fget, "object_attributes": _O["Attributes"].fget, "add": _T["Add"],
    "mode_set": _A["Mode"].fset, "mode_type": r3.ObjectMode, "translation": r3.Transform.Translation,
    "geometry_transform": _G["Transform"], "duplicate": _G["Duplicate"],
    "user_string_count": vars(r3.CommonObject)["UserStringCount"].fget,
    "add_line": _T["AddLine"], "point3d_type": r3.Point3d, "point3d_init": vars(r3.Point3d)["__init__"],
    "circle_type": r3.Circle, "circle_init": vars(r3.Circle)["__init__"],
    "circle_to_nurbs": vars(r3.Circle)["ToNurbsCurve"], "plane_type": r3.Plane,
    "plane_init": vars(r3.Plane)["__init__"], "vector3d_type": r3.Vector3d,
    "vector3d_init": vars(r3.Vector3d)["__init__"], "plane_to_plane": r3.Transform.PlaneToPlane,
    "arc_type": r3.Arc, "arc_init": vars(r3.Arc)["__init__"], "arc_to_nurbs": r3.NurbsCurve.CreateFromArc,
    "transform_type": r3.Transform, "transform_identity": r3.Transform.Identity,
}

# ---------------------------------------------------------------- command_core ABI
NC_OK, NC_STALE, NC_BUSY, NC_CLOSED, NC_DUPLICATE = 0, 4, 5, 7, 8
POINT, DELETE, HIDE, LOCK, SHOW, UNLOCK, MOVE, LINE, COPY, ROTATE, SCALE, MIRROR, CIRCLE = range(1, 14)
ARC, ELLIPSE = 16, 17
INPUT_ENTER, INPUT_TEXT, TRANSITION_EFFECT = 1, 3, 2
_Bytes = ctypes.POINTER(ctypes.c_uint8)
_D3 = ctypes.c_double * 3
_u32, _u64 = ctypes.c_uint32, ctypes.c_uint64


def _record(*fields):
    return type("Record", (ctypes.Structure,), {"_fields_": [("version", _u32), ("size", _u32), *fields]})


Session = type("Session", (ctypes.Structure,), {"_fields_": [("slot", _u32), ("generation", _u32)]})
Text = type("Text", (ctypes.Structure,), {"_fields_": [("text", _Bytes), ("len", ctypes.c_size_t)]})
Config = _record(("command", _u32), ("reserved", _u32), ("document_revision", _u64), ("context", ctypes.c_void_p))
Result = type("Result", (ctypes.Structure,), {"_fields_": [("status", ctypes.c_int32), ("session", Session)]})
Input = _record(("request", _u64), ("document_revision", _u64), ("kind", _u32), ("reserved", _u32),
                ("point", _D3), ("text", _Bytes), ("text_len", ctypes.c_size_t), ("context", ctypes.c_void_p))
Claim = _record(("request", _u64), ("effect", _u64), ("document_revision", _u64), ("effect_kind", _u32),
                ("reserved", _u32), ("effect_revision", _u64), ("point", _D3))
Points = _record(("request", _u64), ("effect", _u64), ("count", _u32), ("reserved", _u32),
                 ("points", ctypes.POINTER(_D3)), ("points_capacity", ctypes.c_size_t))
Context = _record(("origin", _D3), ("xaxis", _D3), ("yaxis", _D3), ("zaxis", _D3), ("model_unit", _Bytes),
                  ("model_unit_len", ctypes.c_size_t), ("selection", ctypes.POINTER(Text)),
                  ("selection_len", ctypes.c_size_t))
Reply = _record(("request", _u64), ("document_revision", _u64), ("transition", _u32), ("effect_kind", _u32),
                ("flags", _u32), ("reserved", _u32), ("effect", _u64), ("effect_revision", _u64), ("point", _D3),
                ("prompt", _Bytes), ("prompt_capacity", ctypes.c_size_t), ("prompt_len", ctypes.c_size_t),
                ("message", _Bytes), ("message_capacity", ctypes.c_size_t), ("message_len", ctypes.c_size_t))


def _reply():
    prompt, message = (ctypes.c_uint8 * 8192)(), (ctypes.c_uint8 * 8192)()
    out = Reply(version=1, size=ctypes.sizeof(Reply), prompt=ctypes.cast(prompt, _Bytes),
                prompt_capacity=8192, message=ctypes.cast(message, _Bytes), message_capacity=8192)
    return out, (prompt, message)


def load_core(path):
    lib = ctypes.CDLL(path)
    for name, args, res in (("nc_session_create", [ctypes.POINTER(Config), ctypes.POINTER(Reply)], Result),
                            ("nc_session_feed", [Session, ctypes.POINTER(Input), ctypes.POINTER(Reply)],
                             ctypes.c_int32),
                            ("nc_session_claim", [Session, ctypes.POINTER(Claim)], ctypes.c_int32),
                            ("nc_session_effect_points", [Session, ctypes.POINTER(Points)], ctypes.c_int32),
                            ("nc_session_destroy", [Session], ctypes.c_int32)):
        getattr(lib, name).argtypes, getattr(lib, name).restype = args, res
    lib.narwhal_object_registry_json.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t]
    lib.narwhal_object_registry_json.restype = ctypes.c_ssize_t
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


class Native:
    """A real native session: the command, a preselection (None: no context) and typed lines
    (None: Enter). The reply to the last line (or to create, with no lines) is the effect."""

    def __init__(self, revision, command, names=None, lines=(), cplane=None):
        self._keep = [(ctypes.c_uint8 * max(len(n.encode()), 1)).from_buffer_copy(n.encode() or b"\0")
                      for n in names or ()]
        context = None
        if cplane is not None:                 # (origin, x, y, z) of the active CPlane, no selection
            unit = (ctypes.c_uint8 * 11).from_buffer_copy(b"Millimeters")
            self._context = Context(1, ctypes.sizeof(Context), *cplane, ctypes.cast(unit, _Bytes), 11, None, 0)
            self._keep.append(unit)
            context = ctypes.cast(ctypes.pointer(self._context), ctypes.c_void_p)
        if names is not None:
            texts = (Text * max(len(names), 1))(*[Text(ctypes.cast(k, _Bytes), len(n.encode()))
                                                  for k, n in zip(self._keep, names)])
            unit = (ctypes.c_uint8 * 11).from_buffer_copy(b"Millimeters")
            self._context = Context(1, ctypes.sizeof(Context), (0.0,) * 3, (1.0, 0.0, 0.0), (0.0, 1.0, 0.0),
                                    (0.0, 0.0, 1.0), ctypes.cast(unit, _Bytes), 11, texts, len(names))
            self._keep += [texts, unit]
            context = ctypes.cast(ctypes.pointer(self._context), ctypes.c_void_p)
        out, self._buffers = _reply()
        config = Config(1, ctypes.sizeof(Config), command, 0, revision, context)
        result = CORE.nc_session_create(ctypes.byref(config), ctypes.byref(out))
        assert result.status == NC_OK, result.status
        self.handle = Session(result.session.slot, result.session.generation)
        typed = context if cplane is not None else None   # the CPlane reads every typed line
        for request, text in enumerate(lines, 1):
            status, out = self.feed_status(text, revision, request, typed)
            assert status == NC_OK, status
        assert out.transition == TRANSITION_EFFECT, (command, out.transition)
        self.request, self.effect, self.point = out.request, out.effect, tuple(out.point)
        self.matrix = out.effect_kind in (10, 11)

    def feed_status(self, text, revision, request=99, context=None):
        """`text` None is Enter. Request 99 is above every request the fixtures use."""
        data = (text or "").encode()
        buf = (ctypes.c_uint8 * max(len(data), 1)).from_buffer_copy(data or b"\0")
        record = Input(1, ctypes.sizeof(Input), request, revision, INPUT_ENTER if text is None else INPUT_TEXT,
                       0, (0.0, 0.0, 0.0), ctypes.cast(buf, _Bytes) if data else None, len(data), context)
        out, _keep = _reply()
        return CORE.nc_session_feed(self.handle, ctypes.byref(record), ctypes.byref(out)), out

    def claim_status(self, revision):
        record = Claim(1, ctypes.sizeof(Claim), self.request, self.effect, revision, 0, 0, 0, (0.0, 0.0, 0.0))
        return CORE.nc_session_claim(self.handle, ctypes.byref(record))

    def args(self):
        return self.handle.slot, self.handle.generation, self.request, self.effect

    def xform(self):
        """The rhino3dm Transform of the effect's affine matrix (identity if it has none),
        built the way the host builds it: its four columns, set entry by entry."""
        buffer = (_D3 * 8)()
        record = Points(1, ctypes.sizeof(Points), self.request, self.effect, 0, 0, buffer, 8)
        status = CORE.nc_session_effect_points(self.handle, ctypes.byref(record))
        xform = r3.Transform(1.0)
        if status == NC_OK and record.count >= 4 and self.matrix:
            for c in range(4):
                for r in range(3):
                    setattr(xform, f"M{r}{c}", buffer[c][r])
        return xform

    def destroy(self):
        CORE.nc_session_destroy(self.handle)


START, END = (0.1, 0.2, 0.3), (4.5, -6.0, 7.25)
VECTORS = ((1.0, 2.0, 3.0), (-1.0, 0.0, 0.5))
MOVE_VECTOR = (1.5, -2.0, 0.25)
# Session factories: (revision, names) -> Native.
SESSIONS = {
    "point": lambda rev, names=None: Native(rev, POINT, None, ["0.1,0.2,0.3"]),
    "line": lambda rev, names=None: Native(rev, LINE, None, ["0.1,0.2,0.3", "4.5,-6,7.25"]),
    "delete": lambda rev, names: Native(rev, DELETE, names),
    "hide": lambda rev, names: Native(rev, HIDE, names),
    "lock": lambda rev, names: Native(rev, LOCK, names),
    "show": lambda rev, names=(): Native(rev, SHOW, list(names)),
    "unlock": lambda rev, names=(): Native(rev, UNLOCK, list(names)),
    "move": lambda rev, names: Native(rev, MOVE, names, ["0,0,0", "1.5,-2,0.25"]),
    "copy": lambda rev, names: Native(rev, COPY, names, ["0,0,0", "1,2,3", "-1,0,0.5", None]),
    "rotate": lambda rev, names: Native(rev, ROTATE, names, ["1,1,0", "30"]),
    "rotate_copy": lambda rev, names: Native(rev, ROTATE, names, ["c", "1,1,0", "30"]),
    "scale": lambda rev, names: Native(rev, SCALE, names, ["1,2,0", "2.5"]),
    "mirror": lambda rev, names: Native(rev, MIRROR, names, ["0.3,0.7,0", "2.1,-1.9,0"]),
    "circle": lambda rev, names=None: Native(rev, CIRCLE, None, ["0.1,0.2,0.3", "2.5"]),
    # Center flow: centre, start (= START, the claim point), then a typed 90 degree sweep.
    "arc": lambda rev, names=None: Native(rev, ARC, None, ["-0.9,0.2,0.3", "0.1,0.2,0.3", "90"]),
    # Default flow: centre (the claim point), first axis end, second axis end.
    "ellipse": lambda rev, names=None: Native(rev, ELLIPSE, None, ["0.1,0.2,0.3", "3.1,0.2,0.3", "0.1,1.7,0.3"]),
}


def load_adapter(path):
    loader = importlib.machinery.ExtensionFileLoader("_narwhal_document_adapter", path)
    spec = importlib.util.spec_from_file_location("_narwhal_document_adapter", path, loader=loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def bits(point):
    return struct.pack("<3d", *point)


def xyz(p):
    return (p.X, p.Y, p.Z)


def ends(curve):
    return (xyz(curve.PointAtStart), xyz(curve.PointAtEnd))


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


def applied(test, call, what="the delivery must apply"):
    """Call the adapter where it must succeed; a refusal is a FAIL, not an ERROR."""
    try:
        return call()
    except ADAPTER.AdapterError as exc:
        test.fail(f"{what}: {exc!r}")


def frames(call, *args):
    """(result, code objects started) for ONE native call, watched by sys.monitoring."""
    mon, tool, started = sys.monitoring, sys.monitoring.PROFILER_ID, []
    mon.use_tool_id(tool, "nw-adapter-test")
    mon.register_callback(tool, mon.events.PY_START, lambda code, offset: started.append(code))
    gc.collect()
    gc.disable()
    try:
        mon.set_events(tool, mon.events.PY_START)
        try:
            return call(*args), started
        finally:
            mon.set_events(tool, 0)
    finally:
        gc.enable()
        mon.register_callback(tool, mon.events.PY_START, None)
        mon.free_tool_id(tool)


def with_curves(doc):
    """An exact arc, a point cloud (neither point nor curve) and a grouped point."""
    attrs = r3.ObjectAttributes()
    attrs.Name = "Arc"
    doc.ids["Arc"] = str(doc.file.Objects.AddArc(r3.Arc(r3.Point3d(1.0, 1.0, 0.0), 2.0, 1.25), attrs))
    attrs = r3.ObjectAttributes()
    attrs.Name = "Cloud"
    doc.ids["Cloud"] = str(doc.file.Objects.Add(r3.PointCloud([r3.Point3d(0, 0, 0), r3.Point3d(1, 0, 0)]), attrs))
    doc.file.Groups.Add(r3.Group())
    attrs = r3.ObjectAttributes()
    attrs.Name = "Grouped"
    attrs.AddToGroup(0)
    doc.ids["Grouped"] = str(doc.file.Objects.AddPoint(9.0, 9.0, 9.0, attrs))
    attrs = r3.ObjectAttributes()
    attrs.Name = "Curve"
    curve = r3.NurbsCurve.Create(False, 3, [r3.Point3d(0, 0, 0), r3.Point3d(1, 2, 0), r3.Point3d(3, -1, 1),
                                             r3.Point3d(4, 0, 2)])
    doc.ids["Curve"] = str(doc.file.Objects.Add(curve, attrs))


class Document:
    """A real File3dm with two layers, one pre-existing object and a live registry owner."""

    def __init__(self, extra=(), setup=None):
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
        if setup is not None:
            setup(self)                     # more objects, before the registry indexes them
        for obj in self.file.Objects:       # fill cached boxes, which a native box read would
            obj.Geometry.GetBoundingBox()   # (MEASURED: a point cloud's Encode includes its box)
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

    def table(self):
        return ORIGINALS["objects_get"](self.file)

    def geometry(self, name):
        return ORIGINALS["object_geometry"](ORIGINALS["find_id"](self.table(), self.ids[name]))

    def dirty(self):
        return {row[0] for row in registry("dirty", owner=self.owner)["rows"]}

    def close(self):
        registry("close", owner=self.owner)


def rows(doc):
    """(id, name) rows of the live document, in physical order."""
    return [(str(o.Attributes.Id), o.Attributes.Name) for o in doc.file.Objects]


def exact(doc):
    """Every object's id, name, mode and exact geometry, independent of physical order."""
    return sorted((str(o.Attributes.Id), o.Attributes.Name, int(o.Attributes.Mode), str(o.Geometry.Encode()))
                  for o in doc.file.Objects)


def modes(doc):
    return {o.Attributes.Name: int(o.Attributes.Mode) for o in doc.file.Objects}


def locations(doc):
    out = {}
    for o in doc.file.Objects:
        box = o.Geometry.GetBoundingBox()
        out[o.Attributes.Name] = (*xyz(box.Min), *xyz(box.Max))
    return out


def python_circle(center, radius, x=(1.0, 0.0, 0.0), y=(0.0, 1.0, 0.0)):
    """What the Python Circle stores: bridge.make_circle's exact sequence, Circle(r).ToNurbsCurve()
    moved by PlaneToPlane(world XY, Plane(centre, x, y)) (the host proof compares against
    bridge.make_circle itself)."""
    curve = r3.Circle(float(radius)).ToNurbsCurve()
    world = r3.Plane(r3.Point3d(0.0, 0.0, 0.0), r3.Vector3d(1.0, 0.0, 0.0), r3.Vector3d(0.0, 1.0, 0.0))
    curve.Transform(r3.Transform.PlaneToPlane(world, r3.Plane(r3.Point3d(*center), r3.Vector3d(*x),
                                                              r3.Vector3d(*y))))
    return curve


def python_arc(start, on_arc, end):
    """What the Python Arc stores: bridge.make_arc's exact sequence, Arc(start, on, end) then
    NurbsCurve.CreateFromArc."""
    return r3.NurbsCurve.CreateFromArc(r3.Arc(r3.Point3d(*start), r3.Point3d(*on_arc), r3.Point3d(*end)))


def python_ellipse(center, axis1, axis2):
    """What the Python Ellipse stores: bridge.make_ellipse's exact sequence, the unit circle's
    NURBS form mapped by the affine Transform whose columns are the semi-axes and the centre."""
    u = [axis1[i] - center[i] for i in range(3)]
    v = [axis2[i] - center[i] for i in range(3)]
    curve = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 1.0).ToNurbsCurve()
    t = r3.Transform.Identity()
    t.M00 = u[0]; t.M01 = v[0]; t.M02 = 0.0; t.M03 = center[0]
    t.M10 = u[1]; t.M11 = v[1]; t.M12 = 0.0; t.M13 = center[1]
    t.M20 = u[2]; t.M21 = v[2]; t.M22 = 0.0; t.M23 = center[2]
    t.M30 = 0.0;  t.M31 = 0.0;  t.M32 = 0.0;  t.M33 = 1.0
    curve.Transform(t)
    return curve


def effect_points(session, capacity=8):
    buffer = (_D3 * capacity)()
    record = Points(1, ctypes.sizeof(Points), session.request, session.effect, 0, 0, buffer, capacity)
    assert CORE.nc_session_effect_points(session.handle, ctypes.byref(record)) == NC_OK
    return [tuple(buffer[i]) for i in range(record.count)]


def python_copy(doc, name, vector):
    """What the Python Copy/Move builds: Duplicate, then Transform(Translation)."""
    dup = doc.file.Objects.FindId(doc.ids[name]).Geometry.Duplicate()
    dup.Transform(r3.Transform.Translation(*vector))
    return dup


# Effect families: (adapter, doc, session, **kw) -> (entry point, its arguments).
def _create(entry):
    return lambda a, doc, s, **kw: (getattr(ADAPTER, entry), (a, doc.file, *s.args(), doc.owner,
                                                              kw.get("label", "P"), kw.get("layer", 1)))


def _plain(entry):
    return lambda a, doc, s, **kw: (getattr(ADAPTER, entry), (a, doc.file, *s.args(), doc.owner))


CALLS = {
    "point": _create("apply_create_point"), "line": _create("apply_create_line"),
    "circle": _create("apply_create_circle"),
    "arc": _create("apply_create_arc"),
    "ellipse": _create("apply_create_ellipse"),
    "copy": lambda a, doc, s, **kw: (ADAPTER.apply_copy_objects, (a, doc.file, *s.args(), doc.owner, "Copy",
                                                                 kw.get("first", 4), kw.get("layer", 1))),
    "delete": _plain("apply_delete_objects"), "mode": _plain("apply_set_mode"),
    "move": _plain("apply_translate_objects"),
    "transform": lambda a, doc, s, **kw: (ADAPTER.apply_transform_objects,
                                          (a, doc.file, *s.args(), doc.owner, kw.get("xform", s.xform()))),
    "mirror": lambda a, doc, s, **kw: (ADAPTER.apply_copy_objects, (a, doc.file, *s.args(), doc.owner, "Mirror",
                                                                    kw.get("first", 1), kw.get("layer", 1),
                                                                    s.xform())),
    "rotate_copy": lambda a, doc, s, **kw: (ADAPTER.apply_copy_objects, (a, doc.file, *s.args(), doc.owner, "Rotate",
                                                                         kw.get("first", 1), kw.get("layer", 1),
                                                                         s.xform())),
}
FIXTURE = dict(extra=("Alpha", "Beta", "alpha"), setup=with_curves)


class Case(unittest.TestCase):
    def setUp(self):
        self.adapter = ADAPTER.open(ARGS.core, dict(ORIGINALS))
        self.doc = Document(**FIXTURE)

    def tearDown(self):
        self.doc.close()

    def run_on(self, family, session, **kw):
        entry, args = CALLS[family](self.adapter, self.doc, session, **kw)
        return entry(*args)

    def watched(self, family, session, **kw):
        """(result, Python frames started) for exactly the native call."""
        entry, args = CALLS[family](self.adapter, self.doc, session, **kw)
        return frames(entry, *args)

    def fresh(self):
        """A new fixture for the next row."""
        self.tearDown()
        self.setUp()


class CreateTests(Case):
    """#234 Point, #219 Line and #220 Circle: one exact object through AddPoint / Point3d + AddLine /
    Circle + ToNurbsCurve + PlaneToPlane + Add."""

    ROWS = (("point", "Point 7", r3.Point, lambda g: [bits(xyz(g.Location))], [bits(START)], ""),
            ("line", "Line 3", r3.LineCurve, lambda g: [bits(p) for p in ends(g)], [bits(START), bits(END)], ""),
            ("circle", "Circle 2", r3.NurbsCurve, lambda g: [g.Encode()], [python_circle(START, 2.5).Encode()],
             " (r=2.5)"))

    def test_exact_create(self):
        for family, label, kind, geometry, want, suffix in self.ROWS:
            with self.subTest(family=family):
                base, before = self.doc.revision(), len(self.doc.file.Objects)
                session = SESSIONS[family](base)
                self.assertEqual(bits(session.point), bits(START))
                result = applied(self, lambda: self.run_on(family, session, label=label))
                (new_id,) = result["added"]
                self.assertEqual((result["revision"], self.doc.revision()), (base + 1, base + 1))  # one step
                self.assertEqual(result["message"], f"Created {label}{suffix}")
                self.assertEqual(str(uuid.UUID(new_id)), new_id)
                self.assertEqual((len(self.doc.file.Objects), self.doc.info()["count"]), (before + 1, before + 1))
                obj = self.doc.file.Objects.FindId(new_id)
                self.assertIsInstance(obj.Geometry, kind)              # an exact point / line curve
                self.assertEqual(geometry(obj.Geometry), want)
                if kind is r3.LineCurve:
                    self.assertEqual((obj.Geometry.Degree, obj.Geometry.IsValid), (1, True))
                if kind is r3.NurbsCurve:                              # never a polygon
                    g = obj.Geometry
                    self.assertEqual((g.Degree, g.IsRational, len(g.Points), g.IsClosed, g.IsCircle()),
                                     (2, True, 9, True, True))
                self.assertEqual((obj.Attributes.Name, obj.Attributes.LayerIndex), (label, 1))
                row = registry("get", owner=self.doc.owner, id=new_id)["row"]
                self.assertEqual((row["name"], row["display"]), (label, label))
                existing = registry("get", owner=self.doc.owner, id=self.doc.existing)["row"]
                self.assertEqual(existing["display"], "Existing 1")
                self.assertEqual(session.feed_status("1,1,1", base + 1)[0], NC_CLOSED)
                with tempfile.TemporaryDirectory(prefix="nw-adapter-") as folder:
                    path = os.path.join(folder, "created.3dm")
                    self.assertTrue(self.doc.file.Write(path, 8))
                    again = r3.File3dm.Read(path).Objects.FindId(new_id)
                    self.assertIsInstance(again.Geometry, kind)
                    self.assertEqual(geometry(again.Geometry), want)
                    self.assertEqual((str(again.Attributes.Id), again.Attributes.Name, again.Attributes.LayerIndex),
                                     (new_id, label, 1))
                session.destroy()

    # (active CPlane (origin, x, y, z), typed lines): every circle must encode exactly like the
    # Python Circle's for the session's own centre, radius and frame (read back from the effect).
    TILTED = ((1.0, -2.0, 0.5), (0.6, 0.8, 0.0), (0.0, 0.0, 1.0), (0.8, -0.6, 0.0))
    SKEW = ((0.0, 0.0, 0.0), (0.36, 0.48, 0.8), (0.8, -0.6, 0.0), (0.48, 0.64, -0.6))
    CIRCLES = ((TILTED, ["3,4", "2.5"]), (SKEW, ["w-1.5,2.25,7", "r0.3,0.4,0.5"]), (None, ["0,0,0", "0.001"]),
               (SKEW, ["1e3,-2e3,5", "1e6"]))

    def test_exact_circle_in_the_active_cplane(self):
        for cplane, lines in self.CIRCLES:
            with self.subTest(cplane=cplane, lines=lines):
                base = self.doc.revision()
                session = Native(base, CIRCLE, None, lines, cplane=cplane)
                centre, x, y, (radius, *_zero) = effect_points(session)
                if cplane is not None:
                    self.assertEqual((x, y), (cplane[1], cplane[2]))     # the CPlane's own frame
                result = applied(self, lambda: self.run_on("circle", session, label="Circle 9", layer=0))
                (new_id,) = result["added"]
                g = self.doc.file.Objects.FindId(new_id).Geometry
                want = python_circle(centre, radius, x, y)
                self.assertEqual(g.Encode(), want.Encode())              # byte-identical to Python's
                self.assertEqual([p.W for p in g.Points], [p.W for p in want.Points])
                self.assertEqual((list(g.Knots), g.Domain.T0, g.Domain.T1),
                                 (list(want.Knots), 0.0, 2 * 3.141592653589793))
                self.assertEqual(g.UserStringCount, 0)
                session.destroy()

    # #322 Arc: (active CPlane, typed lines). Center flow and StartPoint (three points); every
    # arc must encode exactly like bridge.make_arc's for the session's own three points.
    ARCS = ((None, ["-0.9,0.2,0.3", "0.1,0.2,0.3", "90"]), (TILTED, ["0,0", "2,0", "135"]),
            (SKEW, ["StartPoint", "1,0", "0,1", "-1,0"]))

    def test_exact_arc(self):
        for cplane, lines in self.ARCS:
            with self.subTest(cplane=cplane, lines=lines):
                base, before = self.doc.revision(), len(self.doc.file.Objects)
                session = Native(base, ARC, None, lines, cplane=cplane)
                start, on_arc, end = effect_points(session)
                self.assertEqual(bits(session.point), bits(start))
                result = applied(self, lambda: self.run_on("arc", session, label="Arc 4", layer=1))
                (new_id,) = result["added"]
                self.assertEqual((result["revision"], self.doc.revision()), (base + 1, base + 1))
                self.assertEqual(result["message"], "Created Arc 4")
                self.assertEqual(len(self.doc.file.Objects), before + 1)
                obj = self.doc.file.Objects.FindId(new_id)
                g = obj.Geometry
                want = python_arc(start, on_arc, end)
                self.assertIsInstance(g, r3.NurbsCurve)
                self.assertEqual(g.Encode(), want.Encode())              # byte-identical to Python's
                self.assertEqual((g.Degree, g.IsRational, g.IsClosed, g.IsArc()), (2, True, False, True))
                self.assertEqual((obj.Attributes.Name, obj.Attributes.LayerIndex), ("Arc 4", 1))
                with tempfile.TemporaryDirectory(prefix="nw-adapter-") as folder:
                    path = os.path.join(folder, "arc.3dm")
                    self.assertTrue(self.doc.file.Write(path, 8))
                    again = r3.File3dm.Read(path).Objects.FindId(new_id).Geometry
                    self.assertEqual(again.Encode(), want.Encode())    # rational survives reload
                session.destroy()

    # #323 Ellipse: (active CPlane, typed lines). Default, Corner on a tilted CPlane and Diameter
    # on a skew one; every ellipse must encode exactly like bridge.make_ellipse's.
    ELLIPSES = ((None, ["0.1,0.2,0.3", "3.1,0.2,0.3", "0.1,1.7,0.3"]), (TILTED, ["Corner", "0,0", "4,2"]),
                (SKEW, ["Diameter", "-2,0", "2,0", "0,1"]))

    def test_exact_ellipse(self):
        for cplane, lines in self.ELLIPSES:
            with self.subTest(cplane=cplane, lines=lines):
                base, before = self.doc.revision(), len(self.doc.file.Objects)
                session = Native(base, ELLIPSE, None, lines, cplane=cplane)
                center, axis1, axis2 = effect_points(session)
                self.assertEqual(bits(session.point), bits(center))
                result = applied(self, lambda: self.run_on("ellipse", session, label="Ellipse 2", layer=1))
                (new_id,) = result["added"]
                self.assertEqual((result["revision"], self.doc.revision()), (base + 1, base + 1))
                self.assertTrue(result["message"].startswith("Created Ellipse 2 (a="), result["message"])
                self.assertEqual(len(self.doc.file.Objects), before + 1)
                obj = self.doc.file.Objects.FindId(new_id)
                g = obj.Geometry
                want = python_ellipse(center, axis1, axis2)
                self.assertIsInstance(g, r3.NurbsCurve)
                self.assertEqual(g.Encode(), want.Encode())              # byte-identical to Python's
                self.assertEqual((g.Order, g.IsRational, g.IsClosed, len(g.Points)), (3, True, True, 9))
                with tempfile.TemporaryDirectory(prefix="nw-adapter-") as folder:
                    path = os.path.join(folder, "ellipse.3dm")
                    self.assertTrue(self.doc.file.Write(path, 8))
                    again = r3.File3dm.Read(path).Objects.FindId(new_id).Geometry
                    self.assertEqual(again.Encode(), want.Encode())    # rational survives reload
                session.destroy()

    def test_ellipse_markfoci_is_refused_without_change(self):
        # FromFoci + MarkFoci=Yes carries two focus points; the adapter inserts one object
        # per effect, so it refuses the effect (FAILED) and the document is untouched.
        base, index = self.doc.revision(), self.doc.index()
        session = Native(base, ELLIPSE, None, ["FromFoci", "MarkFoci=Yes", "-1.5,0,0", "1.5,0,0", "0,2,0"])
        self.assertEqual(len(effect_points(session)), 5)
        with outcome(self, ADAPTER.Refused, "unsupported native effect"):
            self.run_on("ellipse", session, label="Ellipse 3", layer=1)
        self.assertEqual((self.doc.revision(), self.doc.index()), (base, index))
        session.destroy()

    def test_unknown_session_makes_no_sdk_call(self):
        session = SESSIONS["point"](self.doc.revision())
        index, calls = self.doc.index(), ADAPTER.sdk_calls()
        for args in ((60, 99, session.request, session.effect),
                     (session.handle.slot, session.handle.generation, session.request, session.effect + 1)):
            with outcome(self, ADAPTER.Refused, "session claim refused"):
                ADAPTER.apply_create_point(self.adapter, self.doc.file, *args, self.doc.owner, "P", 0)
        self.assertEqual((self.doc.index(), ADAPTER.sdk_calls()), (index, calls))
        session.destroy()

    def test_unmediated_document_write_compensates(self):
        # An unjournaled external insertion makes the registry refuse publication; the
        # adapter's own insertion is undone and the external one is left untouched.
        session = SESSIONS["point"](self.doc.revision())
        ORIGINALS["add_point"](self.doc.table(), 9.0, 9.0, 9.0)
        index = self.doc.index()
        with outcome(self, ADAPTER.Compensated, "unmediated_object_index_write"):
            self.run_on("point", session)
        self.assertEqual(self.doc.index(), index)
        self.assertFalse(self.doc.info()["authoritative"])
        session.destroy()

    def test_main_thread_required(self):
        session = SESSIONS["point"](self.doc.revision())
        errors = []

        def worker():
            try:
                self.run_on("point", session)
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
        self.run_on("point", SESSIONS["point"](self.doc.revision()), label="Ünïcode ✓")
        self.assertEqual(ADAPTER.index(self.doc.file), observer.index(self.doc.file))
        # A1 step 4: a master-carrying object's key is in BOTH witnesses (NWIDX02).
        keyed = r3.Point(r3.Point3d(1, 2, 3))
        keyed.SetUserString("Narwhal3D:KernelShape", "m-adapterkey")
        self.doc.file.Objects.Add(keyed, r3.ObjectAttributes())
        index = ADAPTER.index(self.doc.file)
        self.assertIn(b"\x0c\0\0\0m-adapterkey", index)
        self.assertEqual(index, observer.index(self.doc.file))

    def test_index_carries_master_keys(self):
        """A1 step 4: the NWIDX02 witness names each object's master key (empty for
        none), so the registry derives the bindings from the adapter's publication."""
        keyed = r3.Point(r3.Point3d(1, 2, 3))
        keyed.SetUserString("narwhal3d:kernelshape", "m-adapterkey")
        self.doc.file.Objects.Add(keyed, r3.ObjectAttributes())
        index = ADAPTER.index(self.doc.file)
        self.assertEqual(index[:8], b"NWIDX02\0")
        self.assertTrue(index.endswith(b"\x0c\0\0\0m-adapterkey"), index[-40:])

    def test_python_function_originals_refused(self):
        add, add_line = ORIGINALS["add_point"], ORIGINALS["add_line"]

        def wrapped_add_point(table, *args):           # like narwhal3d/model.py _wrap_table
            return add(table, *args)

        class Attributes(r3.ObjectAttributes):
            def __new__(cls, *a):
                return super().__new__(cls)

        class Point(r3.Point3d):
            pass

        class Allocating(r3.Point3d):
            def __new__(cls, *a):
                return super().__new__(cls)

        class Plane(r3.Plane):
            pass
        for key, value, pattern in (
                ("add_point", wrapped_add_point, ""), ("delete", lambda *a: None, ""),
                ("name_set", vars(r3.ObjectAttributes)["Name"].fset.__call__, ""), ("objects_get", len, ""),
                ("layer_set", print, ""), ("attributes_type", Attributes, "attributes_type"),
                ("add_line", lambda table, *a: add_line(table, *a), "add_line"),
                ("point3d_init", lambda *a: None, "point3d_init"), ("point3d_type", Point, "point3d_type"),
                ("point3d_type", Allocating, "point3d_type"), ("point3d_type", r3.Point2d, "point3d_type"),
                ("circle_init", lambda *a: None, "circle_init"), ("circle_type", r3.Arc, "circle_type"),
                ("circle_to_nurbs", lambda c: c.ToNurbsCurve(), "circle_to_nurbs"),
                ("plane_type", Plane, "plane_type"), ("plane_init", lambda *a: None, "plane_init"),
                ("vector3d_type", r3.Point3d, "vector3d_type"), ("vector3d_init", print, "vector3d_init"),
                ("plane_to_plane", lambda *a: r3.Transform.PlaneToPlane(*a), "plane_to_plane"),
                ("arc_type", r3.Circle, "arc_type"), ("arc_init", lambda *a: None, "arc_init"),
                ("arc_to_nurbs", lambda a: r3.NurbsCurve.CreateFromArc(a), "arc_to_nurbs"),
                ("transform_type", r3.Plane, "transform_type"),
                ("transform_identity", lambda: r3.Transform.Identity(), "transform_identity"),
                ("extra", len, "unknown")):
            with self.subTest(key=key, value=value):
                with outcome(self, ADAPTER.Refused, pattern):
                    ADAPTER.open(ARGS.core, dict(ORIGINALS, **{key: value}))
        with outcome(self, ADAPTER.Refused, "missing"):
            ADAPTER.open(ARGS.core, {k: v for k, v in ORIGINALS.items() if k != "delete"})


class DeliveryTests(Case):
    """Every effect: claims, effect kinds, Python frames and verification failures."""

    # (family, session, names, first-delivery-must-apply)
    REPEATS = (("point", "point", None), ("line", "line", None), ("circle", "circle", None),
               ("arc", "arc", None), ("ellipse", "ellipse", None),
               ("copy", "copy", ["Alpha"]),
               ("delete", "delete", ["Alpha"]), ("mode", "hide", ["Alpha"]), ("move", "move", ["Alpha"]),
               ("transform", "rotate", ["Alpha"]), ("transform", "scale", ["Arc"]), ("mirror", "mirror", ["Alpha"]))

    def test_duplicate_and_stale_deliveries_change_nothing(self):
        for family, kind, names in self.REPEATS:
            with self.subTest(family=family):
                self.fresh()
                session = SESSIONS[kind](self.doc.revision(), names)
                applied(self, lambda: self.run_on(family, session), what="the first delivery must apply")
                index, revision, state, calls = self.doc.index(), self.doc.revision(), exact(self.doc), \
                    ADAPTER.sdk_calls()
                with outcome(self, ADAPTER.Refused, rf"session claim refused \(status {NC_DUPLICATE}\)"):
                    self.run_on(family, session)
                stale = SESSIONS[kind](revision + 1, names)      # bound to a revision never reached
                with outcome(self, ADAPTER.Refused, rf"session claim refused \(status {NC_STALE}\)"):
                    self.run_on(family, stale)
                self.assertEqual((self.doc.index(), self.doc.revision(), exact(self.doc), ADAPTER.sdk_calls()),
                                 (index, revision, state, calls))
                behind = SESSIONS[kind](revision, names)
                registry("bind_display", owner=self.doc.owner, id=self.doc.existing, display="Renamed")
                with outcome(self, ADAPTER.Refused, rf"session claim refused \(status {NC_STALE}\)"):
                    self.run_on(family, behind)
                self.assertEqual((self.doc.index(), exact(self.doc), ADAPTER.sdk_calls()), (index, state, calls))
                # A refused claim changed nothing: the effect is still claimable at its base.
                self.assertEqual(behind.claim_status(revision), NC_OK)
                for s in (session, stale, behind):
                    s.destroy()

    # (family run, session given to it): each must refuse as "unsupported native effect".
    WRONG = (("line", "point"), ("point", "line"), ("circle", "line"), ("line", "circle"), ("point", "circle"),
             ("arc", "circle"), ("circle", "arc"), ("ellipse", "arc"), ("arc", "ellipse"),
             ("delete", "point"), ("mode", "point"),
             ("mode", "delete"), ("move", "hide"), ("copy", "move"), ("move", "copy"), ("transform", "move"),
             ("move", "rotate"), ("mirror", "copy"), ("copy", "mirror"), ("transform", "mirror"))

    def test_wrong_effect_refused_without_change(self):
        for family, kind in self.WRONG:
            with self.subTest(family=family, session=kind):
                base, index, state = self.doc.revision(), self.doc.index(), exact(self.doc)
                session = SESSIONS[kind](base, ["Alpha"])
                with outcome(self, ADAPTER.Refused, "unsupported native effect"):
                    self.run_on(family, session)
                self.assertEqual((self.doc.index(), self.doc.revision(), exact(self.doc)), (index, base, state))
                self.assertEqual(session.claim_status(base), NC_DUPLICATE)        # resolved FAILED
                self.assertEqual(session.feed_status("1,1,1", base)[0], NC_CLOSED)
                session.destroy()

    # (family, session, names, extra kwargs, expected Python frames per call)
    FRAMES = (("point", "point", None, {}, 1), ("line", "line", None, {}, 1), ("circle", "circle", None, {}, 1),
              ("copy", "copy", ["Alpha", "Arc"], {"first": 1, "layer": 0}, 4),
              ("delete", "delete", ["Beta"], {}, 0), ("mode", "hide", ["Beta"], {}, 0),
              ("move", "move", ["Beta"], {}, 0), ("transform", "rotate", ["Beta", "Curve"], {}, 0),
              ("transform", "scale", ["Arc"], {}, 0), ("mirror", "mirror", ["Alpha", "Arc"], {}, 2))

    def test_only_the_pinned_uuid_frames_run(self):
        # DECLARED SDK BOUNDARY (MEASURED): rhino3dm 8.35.0 builds AddPoint/AddLine/Add's return
        # value with the stdlib `uuid.UUID(str)` constructor (bnd_uuid.cpp ON_UUID_to_Binding),
        # one frame per insertion. Nothing else may run: no narwhal3d code, no wrapper, no import.
        for family, kind, names, kw, count in self.FRAMES:
            with self.subTest(family=family):
                self.fresh()
                session = SESSIONS[kind](self.doc.revision(), names)
                result, started = self.watched(family, session, **kw)
                self.assertTrue(result["message"] is not None)
                self.assertEqual(started, [uuid.UUID.__init__.__code__] * count,
                                 [f"{c.co_qualname}@{c.co_filename}" for c in started])
                session.destroy()
        # Control: the same monitor DOES see a mis-wired (wrapped Python) table function.
        add = ORIGINALS["add_point"]

        def wrapped_add_point(table, *args):
            return add(table, *args)
        extra, control = frames(wrapped_add_point, self.doc.table(), 1.0, 1.0, 1.0)
        self.assertIn(wrapped_add_point.__code__, control)
        self.assertGreater(len(control), 1)
        ORIGINALS["delete"](self.doc.table(), str(extra))

    def test_verification_failure_compensates(self):
        # MEASURED: rhino3dm rewrites an absent layer index (5) to 0 on insertion, so the
        # native verification fails AFTER a real insertion -- a production failure path.
        for family, kind, names in (("point", "point", None), ("line", "line", None), ("circle", "circle", None),
                                    ("copy", "copy", ["Alpha", "Arc"]), ("mirror", "mirror", ["Alpha", "Arc"])):
            with self.subTest(family=family):
                base, index, info = self.doc.revision(), self.doc.index(), self.doc.info()
                session = SESSIONS[kind](base, names)
                with outcome(self, ADAPTER.Compensated, "layer differs.*session resolved FAILED"):
                    self.run_on(family, session, layer=5)
                self.assertEqual((self.doc.index(), self.doc.info()), (index, info))   # registry untouched
                self.assertEqual(session.claim_status(base), NC_DUPLICATE)
                self.assertEqual(session.feed_status("1,1,1", base)[0], NC_CLOSED)
                session.destroy()

    def test_missing_names_change_nothing_without_sdk_calls(self):
        for family, kind, message in (("delete", "delete", "Deleted 0 object(s)"),
                                      ("copy", "copy", "Created 0 copy(ies): "),
                                      ("transform", "rotate", "Rotated 0 object(s)"),
                                      ("mirror", "mirror", "Mirrored 0 copy(ies): ")):
            with self.subTest(family=family):
                base, index, calls = self.doc.revision(), self.doc.index(), ADAPTER.sdk_calls()
                session = SESSIONS[kind](base, ["Nobody"])
                result = applied(self, lambda: self.run_on(family, session), what="an effect on nothing must apply cleanly")
                ids = result.get("removed", result.get("added", result.get("moved")))
                self.assertEqual((ids, result["message"], result["revision"]), ([], message, base))
                self.assertEqual((self.doc.index(), self.doc.revision(), ADAPTER.sdk_calls()), (index, base, calls))
                session.destroy()


class DeleteTests(Case):
    """#234 slice 2: DELETE_OBJECTS through rhino3dm's original FindId/getters/Delete."""

    def test_exact_delete(self):
        base, before = self.doc.revision(), rows(self.doc)
        session = SESSIONS["delete"](base, ["beta", "Arc", "Missing"])   # case-insensitive, missing skipped
        result, started = self.watched("delete", session)
        self.assertEqual(started, [], "a native edit runs no Python at all")
        ids = [self.doc.ids["Beta"], self.doc.ids["Arc"]]
        self.assertEqual(result["removed"], ids)
        self.assertEqual(result["message"], "Deleted 2 object(s)")
        self.assertEqual((result["revision"], self.doc.revision()), (base + 1, base + 1))
        self.assertEqual(rows(self.doc), [r for r in before if r[0] not in ids])  # order kept
        for oid in ids:
            self.assertIsNone(registry("get", owner=self.doc.owner, id=oid)["row"])
        survivor = registry("get", owner=self.doc.owner, id=self.doc.existing)["row"]
        self.assertEqual(survivor["display"], "Existing 1")                # binds untouched
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)          # resolved
        session.destroy()

    def test_duplicate_names_delete_once(self):
        session = SESSIONS["delete"](self.doc.revision(), ["Beta", "BETA", "beta"])
        result = self.run_on("delete", session)
        self.assertEqual((result["removed"], result["message"]), ([self.doc.ids["Beta"]], "Deleted 1 object(s)"))
        session.destroy()

    def test_registry_document_disagreement_refused_before_any_deletion(self):
        ORIGINALS["delete"](self.doc.table(), self.doc.ids["Beta"])          # unmediated
        base, before = self.doc.revision(), self.doc.index()
        session = SESSIONS["delete"](base, ["Arc", "Beta"])
        with outcome(self, ADAPTER.Refused, "disagree"):
            self.run_on("delete", session)
        self.assertEqual((self.doc.index(), self.doc.revision()), (before, base))   # Arc NOT deleted
        session.destroy()


class ModeTests(Case):
    """#234 slice 3: Hide/Lock/Show/Unlock through the original Attributes getter and Mode setter."""

    def modes(self, **changed):
        want = {name: 0 for name in modes(self.doc)}
        want.update(changed)
        return want

    def test_hide_by_name_matches_every_object_case_insensitively(self):
        base = self.doc.revision()
        session = SESSIONS["hide"](base, ["ALPHA", "Missing"])
        result, started = self.watched("mode", session)
        self.assertEqual(started, [], "a native edit runs no Python at all")
        self.assertEqual(modes(self.doc), self.modes(Alpha=1, alpha=1))
        self.assertEqual(sorted(result["changed"]), sorted([self.doc.ids["Alpha"], self.doc.ids["alpha"]]))
        self.assertEqual((result["message"], result["revision"]), ("", base))   # silent
        self.assertEqual(self.doc.dirty(), set(result["changed"]), "exactly the changed objects journalled")
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)
        session.destroy()

    def test_lock_then_unlock_all_locked(self):
        base = self.doc.revision()
        lock = SESSIONS["lock"](base, ["Beta", "Existing"])
        self.run_on("mode", lock)
        self.assertEqual(modes(self.doc), self.modes(Existing=2, Beta=2))
        unlock = SESSIONS["unlock"](base)
        self.assertEqual(self.run_on("mode", unlock)["message"], "Unlocking 2 objects.")
        self.assertEqual(set(modes(self.doc).values()), {0})
        lock.destroy()
        unlock.destroy()

    def test_show_only_hidden_and_report_none(self):
        base = self.doc.revision()
        sessions = [SESSIONS["hide"](base, ["Beta"]), SESSIONS["lock"](base, ["Alpha"]), SESSIONS["show"](base)]
        for s in sessions[:2]:
            self.run_on("mode", s)
        self.assertEqual(self.run_on("mode", sessions[2])["message"], "Showing one hidden object.")
        self.assertEqual(modes(self.doc), self.modes(Alpha=2, alpha=2))    # locked objects stay locked
        calls = ADAPTER.sdk_calls()
        sessions.append(SESSIONS["show"](base))
        result = self.run_on("mode", sessions[3])
        self.assertEqual((result["message"], result["changed"]), ("No objects are hidden.", []))
        self.assertEqual(ADAPTER.sdk_calls(), calls, "nothing to change: no SDK call")
        for s in sessions:
            s.destroy()


class TransformTests(Case):
    """#234 Move and #224 Copy: untagged points and curves through the original Transform."""

    def test_exact_translation_of_untagged_geometry(self):
        registry("mark", owner=self.doc.owner, ids=[self.doc.ids["Curve"]], moved=False)   # a journal entry
        base, before, dirty_before = self.doc.revision(), locations(self.doc), self.doc.dirty()
        want = {n: python_copy(self.doc, n, MOVE_VECTOR).Encode() for n in ("Alpha", "Curve")}
        session = SESSIONS["move"](base, ["alpha", "CURVE", "Missing"])
        self.assertEqual(session.point, MOVE_VECTOR)
        result, started = self.watched("move", session)
        self.assertEqual(started, [], "a native edit runs no Python at all")
        self.assertEqual(result["message"], "Moved 2 object(s)")
        after = locations(self.doc)
        for name in ("Alpha", "Curve"):
            self.assertEqual(after[name], tuple(v + d for v, d in zip(before[name], MOVE_VECTOR * 2)), name)
            self.assertEqual(self.doc.file.Objects.FindId(self.doc.ids[name]).Geometry.Encode(), want[name])
        for name in ("Existing", "Beta", "Arc"):
            self.assertEqual(after[name], before[name], name)
        self.assertEqual(self.doc.dirty(), dirty_before | set(result["moved"]))
        self.assertIn(self.doc.ids["Alpha"], self.doc.dirty() - dirty_before, "the moved point is journalled")
        self.assertEqual(session.claim_status(base), NC_DUPLICATE)
        session.destroy()

    def test_exact_copies(self):
        base, before = self.doc.revision(), len(self.doc.file.Objects)
        originals = {n: self.doc.file.Objects.FindId(self.doc.ids[n]).Geometry.Encode() for n in ("Alpha", "Arc")}
        session = SESSIONS["copy"](base, ["Alpha", "Arc"])
        result = applied(self, lambda: self.run_on("copy", session), what="the copy must apply")
        names = ["Copy4", "Copy5", "Copy6", "Copy7"]
        self.assertEqual((result["names"], result["revision"], self.doc.revision()), (names, base + 1, base + 1))
        self.assertEqual(result["message"], "Created 4 copy(ies): Copy4, Copy5, Copy6, Copy7")
        self.assertEqual(len(self.doc.file.Objects), before + 4)
        expected = [(n, v) for v in VECTORS for n in ("Alpha", "Arc")]       # per vector, per target
        with tempfile.TemporaryDirectory(prefix="nw-adapter-") as folder:
            path = os.path.join(folder, "copies.3dm")
            self.assertTrue(self.doc.file.Write(path, 8))
            again = r3.File3dm.Read(path)
            for new_id, name, (source, vector) in zip(result["added"], names, expected):
                want = python_copy(self.doc, source, vector)
                for obj in (self.doc.file.Objects.FindId(new_id), again.Objects.FindId(new_id)):
                    self.assertIs(type(obj.Geometry), type(want))               # ArcCurve stays an arc
                    self.assertEqual(obj.Geometry.Encode(), want.Encode(), name)  # exactly Python's copy
                    self.assertEqual((obj.Attributes.Name, obj.Attributes.LayerIndex), (name, 1))
                self.assertEqual(registry("get", owner=self.doc.owner, id=new_id)["row"]["display"], name)
        for n, encoded in originals.items():
            self.assertEqual(self.doc.file.Objects.FindId(self.doc.ids[n]).Geometry.Encode(), encoded)
        session.destroy()

    # (family, session, names, what makes them Python-owned, reason)
    PYTHON_OWNED = (("move", "move", ["Alpha", "Beta"], "tag Beta", "bridge.transform_geometry"),
                    ("copy", "copy", ["Cloud"], None, "not a point or curve"),
                    ("copy", "copy", ["Grouped"], None, "grouped"),
                    ("copy", "copy", ["Arc", "Beta"], "tag Beta", "user strings"),
                    ("transform", "scale", ["Cloud"], None, "not a point or curve"),
                    ("transform", "rotate", ["Grouped"], None, "grouped"),
                    ("transform", "rotate", ["Arc", "Beta"], "tag Beta", "user strings"),
                    ("mirror", "mirror", ["Cloud"], None, "not a point or curve"),
                    ("mirror", "mirror", ["Arc", "Beta"], "tag Beta", "user strings"))

    def test_python_owned_geometry_is_not_native_and_nothing_changes(self):
        for family, kind, names, tag, reason in self.PYTHON_OWNED:
            with self.subTest(family=family, names=names):
                self.fresh()
                if tag:
                    self.doc.geometry(tag.split()[1]).SetUserString("Narwhal3D:Recipe", "{}")
                base, index, info, state, dirty = (self.doc.revision(), self.doc.index(), self.doc.info(),
                                                   exact(self.doc), self.doc.dirty())
                session = SESSIONS[kind](base, names)
                with outcome(self, ADAPTER.NotNative, reason):
                    self.run_on(family, session)
                self.assertEqual((self.doc.index(), self.doc.info(), exact(self.doc), self.doc.dirty()),
                                 (index, info, state, dirty))                 # nothing moved or copied
                # The effect stays claimed but pending, for the host to perform and resolve.
                self.assertEqual(session.claim_status(base), NC_DUPLICATE)
                self.assertEqual(session.feed_status("x", base)[0], NC_BUSY)
                session.destroy()


class AffineTests(Case):
    """#225 Rotate, #226 Scale (in place) and #227 Mirror (copies) by the session's matrix."""

    def test_exact_affine_transforms(self):
        for kind in ("rotate", "scale"):
            with self.subTest(kind=kind):
                self.fresh()
                registry("mark", owner=self.doc.owner, ids=[self.doc.ids["Beta"]], moved=False)
                names = ["Alpha", "Arc", "Curve"]
                base, before, dirty = self.doc.revision(), exact(self.doc), self.doc.dirty()
                session = SESSIONS[kind](base, ["alpha", "ARC", "Curve", "Missing"])
                xform = session.xform()
                want = {}
                for n in names:
                    dup = self.doc.file.Objects.FindId(self.doc.ids[n]).Geometry.Duplicate()
                    self.assertTrue(dup.Transform(xform))
                    want[n] = dup.Encode()
                result, started = applied(self, lambda: self.watched("transform", session))
                self.assertEqual(started, [], "a native transform runs no Python at all")
                verb = "Rotated" if kind == "rotate" else "Scaled"
                self.assertEqual((result["message"], result["revision"]), (f"{verb} 3 object(s)", base))
                self.assertEqual(sorted(result["moved"]), sorted(self.doc.ids[n] for n in names))
                with tempfile.TemporaryDirectory(prefix="nw-adapter-") as folder:
                    path = os.path.join(folder, "transformed.3dm")
                    self.assertTrue(self.doc.file.Write(path, 8))
                    again = r3.File3dm.Read(path)
                    for n in names:                                       # exactly Python's result
                        for f in (self.doc.file, again):
                            self.assertEqual(f.Objects.FindId(self.doc.ids[n]).Geometry.Encode(), want[n], n)
                untouched = [row for row in before if row[1] not in names]
                self.assertEqual([row for row in exact(self.doc) if row[1] not in names], untouched)
                self.assertEqual(self.doc.dirty(), dirty | set(result["moved"]), "exactly the targets journalled")
                self.assertEqual(session.claim_status(base), NC_DUPLICATE)
                session.destroy()

    def test_exact_mirrored_copies_keep_direction_and_degree(self):
        base, before = self.doc.revision(), exact(self.doc)
        session = SESSIONS["mirror"](base, ["Arc", "Curve"])
        xform = session.xform()
        result = applied(self, lambda: self.run_on("mirror", session, first=3))
        self.assertEqual((result["names"], result["revision"]), (["Mirror3", "Mirror4"], base + 1))
        self.assertEqual(result["message"], "Mirrored 2 copy(ies): Mirror3, Mirror4")
        for new_id, source in zip(result["added"], ("Arc", "Curve")):
            original = self.doc.file.Objects.FindId(self.doc.ids[source]).Geometry
            copy = self.doc.file.Objects.FindId(new_id).Geometry
            want = original.Duplicate()
            want.Transform(xform)
            self.assertEqual(copy.Encode(), want.Encode(), source)          # exactly Python's copy
            self.assertEqual((type(copy), copy.Degree, copy.IsValid), (type(original), original.Degree, True))
            start = original.PointAtStart
            start.Transform(xform)
            self.assertLess(copy.PointAtStart.DistanceTo(start), 1e-12, "direction kept: start maps to start")
        self.assertEqual([r for r in exact(self.doc) if not r[1].startswith("Mirror")], before)
        session.destroy()

    def test_exact_rotated_copies_keep_source_and_direction(self):
        base, before = self.doc.revision(), exact(self.doc)
        session = SESSIONS["rotate_copy"](base, ["Arc", "Curve"])
        xform = session.xform()
        result = applied(self, lambda: self.run_on("rotate_copy", session, first=1))
        self.assertEqual((result["names"], result["revision"]), (["Rotate1", "Rotate2"], base + 1))
        self.assertEqual(result["message"], "Rotated 2 copy(ies): Rotate1, Rotate2")
        for new_id, source in zip(result["added"], ("Arc", "Curve")):
            original = self.doc.file.Objects.FindId(self.doc.ids[source]).Geometry
            copy = self.doc.file.Objects.FindId(new_id).Geometry
            want = original.Duplicate()
            want.Transform(xform)
            self.assertEqual(copy.Encode(), want.Encode(), source)
            self.assertEqual((type(copy), copy.Degree, copy.IsValid), (type(original), original.Degree, True))
        self.assertEqual([r for r in exact(self.doc) if not r[1].startswith("Rotate")], before)
        session.destroy()

    def test_host_transform_must_be_the_sessions(self):
        for family, kind in (("transform", "rotate"), ("mirror", "mirror")):
            with self.subTest(family=family):
                base, index, state = self.doc.revision(), self.doc.index(), exact(self.doc)
                session = SESSIONS[kind](base, ["Alpha"])
                other = session.xform()
                other.M03 = other.M03 + 1e-9                                 # one entry off
                entry, args = CALLS[family](self.adapter, self.doc, session)
                with outcome(self, ADAPTER.Refused, "differs from the session's matrix"):
                    entry(*args[:-1], other)
                self.assertEqual((self.doc.index(), self.doc.revision(), exact(self.doc)), (index, base, state))
                session.destroy()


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
if sys.platform == "win32":   # every module mapped in this process, from psapi
    from ctypes import wintypes
    k = ctypes.WinDLL("kernel32")
    k.GetCurrentProcess.restype = wintypes.HANDLE
    k.K32EnumProcessModules.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.HMODULE),
                                        wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    k.K32GetModuleFileNameExW.argtypes = [wintypes.HANDLE, wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]
    modules, needed, name = (wintypes.HMODULE * 4096)(), wintypes.DWORD(), ctypes.create_unicode_buffer(32768)
    assert k.K32EnumProcessModules(k.GetCurrentProcess(), modules, ctypes.sizeof(modules), ctypes.byref(needed))
    maps = ""
    for handle in modules[:needed.value // ctypes.sizeof(wintypes.HMODULE)]:
        assert k.K32GetModuleFileNameExW(k.GetCurrentProcess(), handle, name, len(name))
        maps += name.value + "\n"
else:
    maps = open("/proc/self/maps").read()
print("CORE_MAPPED" if "narwhal_application_core" in maps else "CORE_NOT_MAPPED")
ctypes.CDLL(sys.argv[2])
module.open(sys.argv[2], dict(t.ORIGINALS))
print("OPENED_AFTER_LOAD")
"""


MISSING_LIBRARY = r"""
import os, sys
sys.path.insert(0, sys.argv[1])
os.environ["NARWHAL_DOCUMENT_ADAPTER"] = sys.argv[2]
from narwhal3d import native_document_adapter as loader
try:
    loader.load(sys.argv[3])
    print("LOADED")
except loader.AdapterUnavailable as exc:
    print("UNAVAILABLE:", exc)
"""


class LoadTests(unittest.TestCase):
    def test_missing_library_is_adapter_unavailable(self):
        # The host handles AdapterUnavailable; a raw ImportError from a missing or
        # unloadable extension would escape it.
        root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
        with tempfile.TemporaryDirectory() as folder:
            missing = os.path.join(folder, "absent", os.path.basename(ARGS.library))
            out = subprocess.run([sys.executable, "-I", "-B", "-c", MISSING_LIBRARY, root, missing, ARGS.core],
                                 capture_output=True, text=True, timeout=60)
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertTrue(out.stdout.startswith("UNAVAILABLE: cannot load native document adapter"), out.stdout)

    def test_refuses_when_core_not_loaded(self):
        out = subprocess.run([sys.executable, "-I", "-B", "-c", CORE_NOT_LOADED, ARGS.library, ARGS.core,
                              os.path.dirname(os.path.abspath(__file__))],
                             capture_output=True, text=True, timeout=60)
        self.assertEqual(out.returncode, 0, out.stderr)
        lines = out.stdout.splitlines()
        self.assertTrue(lines[0].startswith("REFUSED: application core is not loaded"), out.stdout)
        self.assertEqual(lines[1:], ["CORE_NOT_MAPPED", "OPENED_AFTER_LOAD"])


SDK_SELECTION = r"""
import ctypes, os, sys
sys.path[:0] = [sys.argv[2], sys.argv[1]]
os.environ["NARWHAL_DOCUMENT_ADAPTER"] = sys.argv[3]
ctypes.CDLL(sys.argv[4])
import rhino3dm._rhino3dm as host
assert os.path.realpath(host.__file__).startswith(os.path.realpath(sys.argv[2]) + os.sep), host.__file__
from narwhal3d import native_document_adapter as loader
try:
    loader.load(sys.argv[4])
    print("ADMITTED")
except loader.AdapterUnavailable as exc:
    print("UNAVAILABLE:", exc)
"""


class SdkSelectionTests(unittest.TestCase):
    """Explicit SDK selection at the production loader, from real installed bytes.

    Selected with --snapshot-sdk (a prefix made by `snapshot-package install`). Each row is
    an isolated child whose only rhino3dm is the given prefix; the stock package is the
    runtime's own. Refusal happens before the extension is loaded.
    """
    REFUSED_HOST = "UNAVAILABLE: rhino3dm host is not the pinned qualified build"
    REFUSED_MARKER = "UNAVAILABLE: explicit pinned SDK selection required"

    @classmethod
    def setUpClass(cls):
        import hashlib
        import sysconfig
        sys.path.insert(0, ROOT)
        from narwhal3d import native_document_adapter as loader
        sys.path.remove(ROOT)
        cls.snapshot = os.path.realpath(ARGS.snapshot_sdk)
        cls.stock = os.path.join(sysconfig.get_paths()["platlib"], "rhino3dm")
        module = "_rhino3dm.cpython-313-x86_64-linux-gnu.so"
        digest = lambda path: hashlib.sha256(open(path, "rb").read()).hexdigest()  # noqa: E731
        # Not vacuous: the rows really hold the two pinned modules and the installer's marker.
        assert digest(os.path.join(cls.snapshot, "rhino3dm", module)) == loader._SNAPSHOT_HOSTS["linux-x86_64"]
        assert digest(os.path.join(cls.stock, module)) == loader._HOSTS["linux-x86_64"]
        with open(os.path.join(cls.snapshot, ".narwhal-sdk-source.json")) as stream:
            cls.marker = json.load(stream)
        assert cls.marker["sdk_source"] == "local-built-snapshot", cls.marker

    def admission(self, prefix):
        out = subprocess.run([sys.executable, "-I", "-B", "-c", SDK_SELECTION, ROOT, prefix, ARGS.library, ARGS.core],
                             capture_output=True, text=True, timeout=120)
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        return out.stdout.strip().splitlines()[-1]

    def prefix(self, package, marker):
        import shutil
        folder = tempfile.mkdtemp(prefix="nw-adapter-sdk-", dir="/var/tmp")
        self.addCleanup(shutil.rmtree, folder)
        shutil.copytree(package, os.path.join(folder, "rhino3dm"), ignore=shutil.ignore_patterns("__pycache__"))
        if marker is not None:
            with open(os.path.join(folder, ".narwhal-sdk-source.json"), "w") as stream:
                json.dump(marker, stream)
        return folder

    def test_installed_snapshot_prefix_is_admitted(self):
        self.assertEqual(self.admission(self.snapshot), "ADMITTED")

    def test_stock_without_marker_stays_admitted(self):
        self.assertEqual(self.admission(self.prefix(self.stock, None)), "ADMITTED")

    def test_snapshot_module_without_marker_is_refused(self):
        package = os.path.join(self.snapshot, "rhino3dm")
        self.assertEqual(self.admission(self.prefix(package, None)), self.REFUSED_HOST)

    def test_stock_module_with_snapshot_marker_is_refused(self):
        self.assertEqual(self.admission(self.prefix(self.stock, self.marker)), self.REFUSED_HOST)

    def test_snapshot_module_with_stock_marker_is_refused(self):
        stock = dict(self.marker, sdk_source="stock-unpatched-baseline",
                     module_sha256="d5fed4447838a0645bfc82cf6ccc684e1c6ca6d4568533e044adf9754de169d4")
        package = os.path.join(self.snapshot, "rhino3dm")
        self.assertEqual(self.admission(self.prefix(package, stock)), self.REFUSED_HOST)

    def test_marker_drift_is_refused_by_name(self):
        package = os.path.join(self.snapshot, "rhino3dm")
        for key, value in (("module_sha256", "0" * 64), ("wheel_sha256", "0" * 64), ("receipt_sha256", "0" * 64),
                           ("sdk_source", "automatic"), ("runtime_qualified", True), ("platform", "windows-x86_64")):
            with self.subTest(key=key):
                drifted = dict(self.marker, **{key: value})
                self.assertEqual(self.admission(self.prefix(package, drifted)), self.REFUSED_MARKER)


class FaultTests(Case):
    """Run only against a qualification fault build (ADAPTER_FAULT != 0)."""

    # (family, session, names, fault-1 wording, rows re-added by the compensation)
    ROWS = (("point", "point", None, "after insertion", False), ("line", "line", None, "after insertion", False),
            ("circle", "circle", None, "after insertion", False),
            ("copy", "copy", ["Alpha", "Arc"], "after insertion", False),
            ("delete", "delete", ["Alpha", "Beta"], "after deletion", True),
            ("mode", "lock", ["Alpha", "Beta"], "after deletion", False),
            ("move", "move", ["Alpha", "Beta"], "after deletion", True),
            ("transform", "rotate", ["Alpha", "Arc"], "after the first change", True),
            ("mirror", "mirror", ["Alpha", "Arc"], "after insertion", False))

    def test_fault_compensation(self):
        fault = ADAPTER.fault()
        for family, kind, names, wording, readded in self.ROWS:
            with self.subTest(family=family):
                self.fresh()
                doc = self.doc
                base, index, info, state = doc.revision(), doc.index(), doc.info(), exact(doc)
                session = SESSIONS[kind](base, names)
                if fault in (1, 2):
                    with outcome(self, ADAPTER.Compensated, wording if fault == 1 else "at publication"):
                        self.run_on(family, session)
                    self.assertEqual(exact(doc), state)                    # exact geometry, ids, names, modes
                    if not readded:
                        self.assertEqual(doc.index(), index)               # same rows, same order
                    self.assertEqual((doc.revision(), doc.info()["count"]), (base, info["count"]))
                    # Re-adds moved rows physically; the marks make that an admitted change
                    # (an unannounced change would invalidate the authority holder; authority_invalid).
                    reply = observe({"op": "index", "owner": doc.owner, "revision": base}, doc.index())
                    self.assertEqual(reply["status"], "ok", reply)
                    self.assertEqual(session.claim_status(base), NC_DUPLICATE)   # resolved FAILED
                    self.assertEqual(session.feed_status("x", base)[0], NC_CLOSED)
                elif fault == 3:
                    with outcome(self, ADAPTER.CompensationFailed, "registry owner invalidated"):
                        self.run_on(family, session)
                    self.assertFalse(doc.info()["authoritative"])
                    reply = observe({"op": "index", "owner": doc.owner, "revision": doc.revision()}, doc.index())
                    self.assertEqual(reply.get("code"), "authority_invalid", reply)  # owner invalidated
                    self.assertEqual(session.feed_status("x", base)[0], NC_BUSY)     # left for the host
                    if family in ("point", "line", "circle", "copy", "mirror"):
                        self.assertNotEqual(doc.index(), index)                    # nothing else destroyed
                else:
                    self.fail(f"unknown fault build {fault}")
                session.destroy()


def main():
    global ARGS, ADAPTER, CORE
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", required=True)
    parser.add_argument("--core", required=True)
    parser.add_argument("--observer")
    parser.add_argument("--fault-library", action="append", default=[])
    parser.add_argument("--case")
    parser.add_argument("--snapshot-sdk", help="installer-made snapshot SDK prefix: adds SdkSelectionTests")
    ARGS, rest = parser.parse_known_args()
    ARGS.core = os.path.abspath(ARGS.core)
    ADAPTER = load_adapter(ARGS.library)
    CORE = load_core(ARGS.core)
    loader = unittest.TestLoader()
    groups = [FaultTests] if ADAPTER.fault() else [CreateTests, DeliveryTests, DeleteTests, ModeTests,
                                                   TransformTests, AffineTests, LoadTests]
    if ARGS.snapshot_sdk and not ADAPTER.fault():
        groups.append(SdkSelectionTests)
    suite = unittest.TestSuite(loader.loadTestsFromTestCase(g) for g in groups)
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
