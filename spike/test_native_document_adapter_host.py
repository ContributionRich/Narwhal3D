"""#234 slices 1-2 in the real host: Point's CREATE_POINT and Delete's DELETE_OBJECTS
effects run in the native document adapter.

Python justification: drives Blender, the Python-owned Undo history and display, which no
Rust test can reach. The adapter's own contracts (claim, verification, compensation,
refusals) are covered by native/document_adapter/test_adapter.py and its compiled mutants.

Proves, in the real application: a Point is applied by native code that starts exactly
one Python frame, rhino3dm's pinned `uuid.UUID.__init__` (owner-accepted SDK boundary),
and a Delete by native code that starts none; no Narwhal Python; one Undo record each;
Undo/Redo/save exact; failures roll back.

Run:
  NARWHAL_APPLICATION_CORE=<lib with nc_session_claim> NARWHAL_DOCUMENT_ADAPTER=<built .so> \
    tools/blender-5.2.2-linux-x64/blender -b --factory-startup --python spike/test_native_document_adapter_host.py
"""
import gc
import os
import sys
import tempfile
import traceback
import uuid

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import commands, native_command, native_document_adapter  # noqa: E402
from narwhal3d import model as model_module  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state as st  # noqa: E402

results = []
PINNED = uuid.UUID.__init__.__code__
TOOL = 4    # unassigned sys.monitoring tool id (0-2 and 5 are named defaults)


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


def points(model):
    return [(o.Geometry.Location.X, o.Geometry.Location.Y, o.Geometry.Location.Z) for o in model.file.Objects
            if type(o.Geometry).__name__ == "Point"]


class Monitored:
    """The real extension module with apply_create_point watched by sys.monitoring."""

    def __init__(self, module):
        self.module, self.started, self.applied = module, [], 0

    def __getattr__(self, name):
        return getattr(self.module, name)

    def apply_create_point(self, *args):
        return self._watched(self.module.apply_create_point, args)

    def apply_delete_objects(self, *args):
        return self._watched(self.module.apply_delete_objects, args)

    def apply_set_mode(self, *args):
        return self._watched(self.module.apply_set_mode, args)

    def apply_translate_objects(self, *args):
        return self._watched(self.module.apply_translate_objects, args)

    def _watched(self, function, args):
        started = []
        sys.monitoring.use_tool_id(TOOL, "native-point-adapter-proof")
        sys.monitoring.register_callback(TOOL, sys.monitoring.events.PY_START,
                                         lambda code, _offset: started.append(code))
        sys.monitoring.set_events(TOOL, sys.monitoring.events.PY_START)
        try:
            return function(*args)
        finally:
            sys.monitoring.set_events(TOOL, 0)
            sys.monitoring.free_tool_id(TOOL)
            self.started.append(started)
            self.applied += 1


real_load = native_document_adapter.load
monitored = None


def load(core_path):
    global monitored
    module, adapter = real_load(core_path)
    if monitored is None:
        monitored = Monitored(module)
    return monitored, adapter


calls = {"resolve": 0, "add_geometry": 0}
counted_resolve = native_command.Session.resolve


def resolve(self, *args, **kwargs):
    calls["resolve"] += 1
    return counted_resolve(self, *args, **kwargs)


try:
    check(native_document_adapter.configured(), "adapter enabled for this run",
          os.environ.get(native_document_adapter.ENV))
    # An SDK without the original entry points (a pure suite's stub) is refused by
    # name before anything opens, instead of opening with a partial table.
    saved_originals = model_module.SDK_ORIGINALS
    model_module.SDK_ORIGINALS, model_module.SDK_ORIGINALS_ERROR = {}, "AttributeError: stub"
    try:
        real_load(native_command.library_path())
        refused = None
    except native_document_adapter.AdapterUnavailable as exc:
        refused = str(exc)
    finally:
        model_module.SDK_ORIGINALS, model_module.SDK_ORIGINALS_ERROR = saved_originals, None
    check(refused == "rhino3dm original callables unavailable: AttributeError: stub",
          "missing rhino3dm originals are refused by name", refused)
    check(bool(saved_originals) and len(saved_originals) == 17,
          "the real rhino3dm yields all 17 original callables", len(saved_originals))
    native_document_adapter.load = load
    native_command.Session.resolve = resolve
    model, ctx = st.model, st.ctx
    real_add_geometry = ctx.add_geometry

    def add_geometry(*args, **kwargs):
        calls["add_geometry"] += 1
        return real_add_geometry(*args, **kwargs)
    ctx.add_geometry = add_geometry

    # A second layer made current, so the layer argument is observable.
    import rhino3dm as r3
    layer = r3.Layer()
    layer.Name = "Adapter"
    model.file.Layers.Add(layer)
    model.current_layer_index = len(model.file.Layers) - 1
    undo_before = ctx.undo._info()["undo_count"]
    revision_before = model.object_registry_revision()["revision"]

    journal_before = model_module.journal_state()[0]
    st.start_command("Point")
    st.feed_line("w1.25,-2.5,3.75")
    check(st.active_command is None and st.history[-1] == "Created Point1",
          "native creation reported", st.history[-1])
    check(points(model) == [(1.25, -2.5, 3.75)], "exact point in the document", points(model))
    obj = next(iter(model.file.Objects))
    check(obj.Attributes.Name == "Point1" and obj.Attributes.LayerIndex == model.current_layer_index,
          "name and current layer applied natively", (obj.Attributes.Name, obj.Attributes.LayerIndex))
    check(model.object_id_by_name("Point1") == str(obj.Attributes.Id), "registry binds the display name")
    # UI row/snap caches patch from the Python journal; a native edit must appear in it.
    check((str(obj.Attributes.Id), True) in model_module.journal_since(journal_before),
          "native creation recorded in the change journal", model_module.journal_since(journal_before))
    check(model.object_registry_revision()["revision"] > revision_before, "registry revision advanced",
          (revision_before, model.object_registry_revision()))
    check(calls == {"resolve": 0, "add_geometry": 0}, "native adapter applied and resolved the effect",
          calls)
    started = monitored.started[-1] if monitored and monitored.started else None
    check(monitored is not None and monitored.applied == 1, "one native application")
    check(started is not None and len(started) >= 1 and set(started) == {PINNED},
          "only the pinned rhino3dm uuid.UUID.__init__ frame ran during the native edit",
          sorted({f"{c.co_filename}:{c.co_qualname}" for c in started or ()}))
    import bpy
    check("Point1" in bpy.data.objects, "display object created",
          sorted(o.name for o in bpy.data.objects))
    info = ctx.undo._info()
    check(info["undo_count"] == undo_before + 1 and ctx.undo.undo_names()[0] == "Point",
          "exactly one Undo record named Point", info)

    st.start_command("Undo")
    check(points(model) == [], "Undo removes the point", points(model))
    st.start_command("Redo")
    check(points(model) == [(1.25, -2.5, 3.75)], "Redo restores it exactly", points(model))
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "adapter.3dm")
        check(model.save(path), "save")
        check(points(NarwhalModel.load(path)) == [(1.25, -2.5, 3.75)], "exact point survives save and reload")

    def coherent():
        gc.collect()
        info = ctx.undo._info()
        return {"points": points(model),
                "displays": sorted(o.name for o in bpy.data.objects if o.name.startswith("Point")),
                "undo": info["undo_count"], "redo": info["redo_count"], "open": info["open_record"],
                "counter": ctx.counters.get("Point"),
                "sessions": native_command._lib().nc_session_count()}

    # A refused claim (wrong effect id) changes nothing and is reported, not success.
    expected = coherent()
    real_args = native_command.Session.executor_args
    native_command.Session.executor_args = lambda self, effect: (*real_args(self, effect)[:3], effect.effect + 1)
    try:
        st.start_command("Point")
        st.feed_line("7,8,9")
    finally:
        native_command.Session.executor_args = real_args
    check(st.history[-1].startswith("Error:") and "Refused" in st.history[-1], "refused claim reported",
          st.history[-1])
    check(monitored.started[-1] == [], "a refused claim ran no Python at all (no SDK call)",
          monitored.started[-1])
    got = coherent()
    check(got == expected, "refused claim left document/display/history/naming/session unchanged",
          {k: (got[k], expected[k]) for k in got if got[k] != expected[k]})

    # Published natively, then the Python display step raises: Undo's restore path rolls back.
    def display_fails(*_args, **_kwargs):
        check(len(points(model)) == len(expected["points"]) + 1, "point was inserted before display")
        raise RuntimeError("display failed")
    ctx._make_display_object = display_fails
    try:
        st.start_command("Point")
        st.feed_line("9,9,9")
    finally:
        del ctx._make_display_object
    check(st.history[-1] == "Error: RuntimeError('display failed')", "display failure reported",
          st.history[-1])
    got = coherent()
    check(got == expected, "post-publication failure restored document/display/history/naming/session",
          {k: (got[k], expected[k]) for k in got if got[k] != expected[k]})

    # History and naming continue normally afterwards.
    st.start_command("Point", "w6,6,6")
    check(st.history[-1] == "Created Point2" and points(model)[-1] == (6.0, 6.0, 6.0),
          "next creation after failures", st.history[-1])
    applied = [s for s in monitored.started if s]
    check(len(applied) == 3 and all(set(s) == {PINNED} for s in applied),
          "every applied native Point ran only the pinned frame", len(applied))

    # ------------------------------------------------------------ Delete (#234 slice 2)
    python_delete = commands.DeleteCmd.execute

    def python_execute(*_args, **_kwargs):
        raise AssertionError("Delete must not use the Python DeleteCmd.execute path")
    commands.DeleteCmd.execute = python_execute
    st.start_command("Point", "w0,0,9")                 # Point3
    check(sorted(points(model)) == sorted([(1.25, -2.5, 3.75), (6.0, 6.0, 6.0), (0.0, 0.0, 9.0)]),
          "three points before Delete", (points(model), st.history[-3:]))
    before_delete = sorted(points(model))
    undo_before = ctx.undo._info()["undo_count"]
    revision_before = model.object_registry_revision()["revision"]
    applied_before = monitored.applied
    ctx.select_by_names(["Point1", "Point3"])
    deleted_ids = {model.object_id_by_name("Point1"), model.object_id_by_name("Point3")}
    journal_before = model_module.journal_state()[0]
    st.start_command("Delete")                           # preselection runs at once
    check(st.active_command is None and st.history[-1] == "Deleted 2 object(s)",
          "preselected Delete applied natively", st.history[-1])
    check(points(model) == [(6.0, 6.0, 6.0)], "exactly the selected objects deleted", points(model))
    check(monitored.applied == applied_before + 1 and monitored.started[-1] == [],
          "the native deletion ran no Python at all",
          sorted({f"{c.co_filename}:{c.co_qualname}" for c in monitored.started[-1]}))
    check(not {"Point1", "Point3"} & {o.name for o in bpy.data.objects}, "their display objects removed",
          sorted(o.name for o in bpy.data.objects))
    check(model.object_id_by_name("Point1") is None and model.object_id_by_name("Point2") is not None,
          "registry dropped exactly the deleted rows")
    journalled = {oid for oid, moved in model_module.journal_since(journal_before) if moved}
    check(deleted_ids <= journalled, "native deletion recorded in the change journal",
          (deleted_ids, journalled))
    check(model.object_registry_revision()["revision"] > revision_before, "registry revision advanced")
    info = ctx.undo._info()
    check(info["undo_count"] == undo_before + 1 and ctx.undo.undo_names()[0] == "Delete",
          "exactly one Undo record named Delete", info)
    st.start_command("Undo")
    check(sorted(points(model)) == before_delete, "Undo restores both points exactly", points(model))
    check({"Point1", "Point3"} <= {o.name for o in bpy.data.objects}, "Undo restores their display")
    st.start_command("Redo")
    check(points(model) == [(6.0, 6.0, 6.0)], "Redo deletes them again", points(model))

    # Typed names, then Enter.
    ctx.select_by_names([])
    st.start_command("Delete")
    check(st.active_command is not None and st.active_command.prompt == "Select objects to delete:",
          "native Delete prompt", getattr(st.active_command, "prompt", None))
    st.feed_line("point2")
    check(st.history[-1] == "point2 added (1 so far) -- press Enter when done", "typed name collected",
          st.history[-1])
    st.feed_line("")
    check(st.history[-1] == "Deleted 1 object(s)" and points(model) == [], "typed Delete applied",
          (st.history[-1], points(model)))
    st.start_command("Undo")
    check(points(model) == [(6.0, 6.0, 6.0)], "Undo restores the typed deletion", points(model))

    # Nothing selected: Enter cancels and records nothing.
    count = ctx.undo._info()["undo_count"]
    st.start_command("Delete")
    st.feed_line("")
    check(st.history[-1] == "Delete cancelled" and ctx.undo._info()["undo_count"] == count,
          "empty Delete cancels without history", st.history[-1])

    # Deleted natively, then display removal raises: Undo's restore path rolls back.
    expected = coherent()
    real_remove = commands._remove_display_objects

    def remove_fails(objects):
        check(points(model) == [], "document deletion happened before display removal")
        raise RuntimeError("display removal failed")
    commands._remove_display_objects = remove_fails
    raised = None
    try:
        ctx.select_by_names(["Point2"])
        st.start_command("Delete")         # a preselected command's failure raises from begin,
    except RuntimeError as exc:            # exactly as the Python Delete's does
        raised = exc
    finally:
        commands._remove_display_objects = real_remove
    check(str(raised) == "display removal failed", "Delete failure raised, not reported as success",
          (raised, st.history[-1]))
    ctx.select_by_names([])
    got = coherent()
    check(got == expected, "failed Delete restored document/display/history/session",
          {k: (got[k], expected[k]) for k in got if got[k] != expected[k]})
    commands.DeleteCmd.execute = python_delete

    # ------------------------------------------------ Hide/Show/Lock/Unlock (#234 slice 3)
    def python_visibility(*_args, **_kwargs):
        raise AssertionError("visibility commands must not use the Python execute path")
    python_mode_execute = commands._VisibilityCmd.execute
    commands._VisibilityCmd.execute = python_visibility

    def mode_of(name):
        oid = model.object_id_by_name(name)
        return int(model.file.Objects.FindId(oid).Attributes.Mode)

    st.start_command("Point", "w7,7,7")
    point4 = st.history[-1].removeprefix("Created ")
    applied_before = monitored.applied
    history_len, undo_before = len(st.history), ctx.undo._info()["undo_count"]
    journal_before = model_module.journal_state()[0]
    ctx.select_by_names(["Point2"])
    st.start_command("Hide")
    check(st.active_command is None and st.history[history_len:] == ["Hide: Hide the selected objects from view."],
          "Hide applied natively and silently (only the start line)", st.history[history_len:])
    check(mode_of("Point2") == 1 and mode_of(point4) == 0, "exactly the selection hidden",
          (mode_of("Point2"), mode_of(point4)))
    check(monitored.applied == applied_before + 1 and monitored.started[-1] == [],
          "the native mode change ran no Python at all")
    check((model.object_id_by_name("Point2"), False) in model_module.journal_since(journal_before),
          "attribute edit recorded in the change journal (not moved)")
    check(ctx.undo._info()["undo_count"] == undo_before + 1 and ctx.undo.undo_names()[0] == "Hide",
          "one Undo record named Hide", ctx.undo.undo_names()[:2])
    ctx.select_by_names([])
    st.start_command("Show")
    check(st.history[-1] == "Showing one hidden object." and mode_of("Point2") == 0,
          "Show re-displays the hidden object", st.history[-1])
    count = ctx.undo._info()["undo_count"]
    st.start_command("Show")
    check(st.history[-1] == "No objects are hidden." and ctx.undo._info()["undo_count"] == count,
          "Show with nothing hidden reports it and records no history", st.history[-1])

    st.start_command("Lock")
    check(st.active_command is not None and st.active_command.prompt == "Select objects to lock:",
          "native Lock prompt")
    st.feed_line(point4.lower())
    st.feed_line("")
    check(mode_of(point4) == 2 and mode_of("Point2") == 0, "typed-name Lock applied natively")
    st.start_command("Unlock")
    check(st.history[-1] == "Unlocking one object." and mode_of(point4) == 0, "Unlock reports and unlocks",
          st.history[-1])
    st.start_command("Undo")
    check(mode_of(point4) == 2, "Undo restores the lock exactly")
    st.start_command("Redo")
    check(mode_of(point4) == 0, "Redo unlocks again")
    commands._VisibilityCmd.execute = python_mode_execute

    # ------------------------------------------------------------ Move (#234 transform slice)
    def location(name):
        p = model.file.Objects.FindId(model.object_id_by_name(name)).Geometry.Location
        return (p.X, p.Y, p.Z)

    def display_offset(name):
        ob = bpy.data.objects.get(name)
        return tuple(ob.matrix_world.translation) if ob is not None else None

    python_move = commands.MoveCmd.execute

    def python_move_execute(*_args, **_kwargs):
        raise AssertionError("Move must not use the Python MoveCmd.execute path")
    commands.MoveCmd.execute = python_move_execute
    applied_before = monitored.applied
    undo_before = ctx.undo._info()["undo_count"]
    journal_before = model_module.journal_state()[0]
    start, shown = location("Point2"), display_offset("Point2")
    ctx.select_by_names(["Point2"])
    st.start_command("Move")
    check(st.active_command is not None and
          st.active_command.prompt.startswith("Point to move from. Press Enter to use bounding box center"),
          "native Move takes the preselection and asks for the from point",
          getattr(st.active_command, "prompt", None))
    st.feed_line("0,0,0")
    st.feed_line("1,2,3")
    check(st.history[-1] == "Moved 1 object(s)", "native Move reported", st.history[-1])
    check(location("Point2") == (start[0] + 1, start[1] + 2, start[2] + 3), "document point moved exactly",
          (start, location("Point2")))
    check(monitored.applied == applied_before + 1 and monitored.started[-1] == [],
          "the native translation ran no Python at all")
    check(shown is not None and display_offset("Point2") == (shown[0] + 1, shown[1] + 2, shown[2] + 3),
          "display object moved by the same vector", (shown, display_offset("Point2")))
    check((model.object_id_by_name("Point2"), False) in model_module.journal_since(journal_before),
          "translation recorded in the change journal")
    check(ctx.undo._info()["undo_count"] == undo_before + 1 and ctx.undo.undo_names()[0] == "Move",
          "one Undo record named Move", ctx.undo.undo_names()[:2])
    st.start_command("Undo")
    check(location("Point2") == start, "Undo restores the exact location", location("Point2"))
    st.start_command("Redo")
    check(location("Point2") == (start[0] + 1, start[1] + 2, start[2] + 3), "Redo moves it again")

    # Enter at the FROM step: the selection's bounding-box centre (MEASURED _enter_default).
    p4 = location(point4)
    ctx.select_by_names([point4])
    st.start_command("Move")
    st.feed_line("")
    st.feed_line(f"w{p4[0] + 3},{p4[1]},{p4[2]}")
    check(location(point4) == (p4[0] + 3, p4[1], p4[2]), "Enter uses the bounding-box centre",
          (p4, location(point4)))

    # Vertical: a typed distance along the CPlane normal (World Top: +Z).
    p4 = location(point4)
    st.start_command("Move")
    st.feed_line("v")
    check(st.history[-1] == "Move: Vertical -- the move is along the CPlane normal", "Vertical accepted",
          st.history[-1])
    st.feed_line("0,0,0")
    st.feed_line("-2")
    check(location(point4) == (p4[0], p4[1], p4[2] - 2), "Vertical moved along the normal",
          (p4, location(point4)))

    # A tagged object is Python-owned: the native adapter refuses it untouched and the
    # host performs the claimed effect through bridge.transform_geometry.
    model.file.Objects.FindId(model.object_id_by_name(point4)).Geometry.SetUserString("Note", "x")
    p4 = location(point4)
    st.start_command("Move")
    st.feed_line("0,0,0")
    st.feed_line("0,5,0")
    check(st.history[-1] == "Moved 1 object(s)" and location(point4) == (p4[0], p4[1] + 5, p4[2]),
          "tagged geometry moved through the Python transform path", (st.history[-1], location(point4)))
    commands.MoveCmd.execute = python_move
    ctx.select_by_names([])
    # The created-moved-deleted document survives save and reload exactly.
    expected_points = sorted(points(model))
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "moved.3dm")
        check(model.save(path), "save after native create/move/delete")
        check(sorted(points(NarwhalModel.load(path))) == expected_points,
              "native create/move/delete survives save and reload exactly",
              (expected_points, sorted(points(NarwhalModel.load(path)))))

    del ctx.add_geometry
    native_command.Session.resolve = counted_resolve
    native_document_adapter.load = real_load
    gc.collect()
    check(native_command._lib().nc_session_count() == 0, "no native session leaked",
          native_command._lib().nc_session_count())
except Exception:  # noqa: BLE001
    results.append((False, "unexpected exception", traceback.format_exc()))

failed = [r for r in results if not r[0]]
for ok, label, detail in results:
    print(("ok   " if ok else "FAIL ") + label + ("" if ok or not detail else f": {detail}"))
print(f"\n{len(results) - len(failed)}/{len(results)} native document adapter host checks passed")
sys.exit(1 if failed else 0)
