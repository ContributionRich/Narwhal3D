"""#234/#219/#220/#224-#227 in the real host: native Point, Line, Circle, Copy, Delete,
Hide/Lock/Show/Unlock, Move, Rotate, Scale and Mirror effects run in the native document adapter (table-driven: one
row per scenario).

Python justification: drives Blender, the Python-owned Undo history and display, which no
Rust test can reach. The adapter's own contracts (claim, verification, compensation,
refusals) are covered by native/document_adapter/test_adapter.py and its compiled mutants.

Every native edit row proves: the reported message; no Python geometry path; exactly the
pinned rhino3dm `uuid.UUID.__init__` frame per insertion (owner-accepted SDK boundary) and
nothing else; the change journal; one Undo record; Undo, Redo and save/reload exact;
displays that follow the document. Rollback rows prove a failure after publication leaves
document, display, history, naming, SelLast and sessions as they were.

Run:
  NARWHAL_APPLICATION_CORE=<lib with nc_session_claim> NARWHAL_DOCUMENT_ADAPTER=<built .so> \
    tools/blender-5.2.2-linux-x64/blender -b --factory-startup --python spike/test_native_document_adapter_host.py
"""
import contextlib
import gc
import math
import os
import re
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
DISPLAYED = re.compile(r"^(Point|Line|Circle|Arc|Ellipse|Copy)\d+$")


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


class Monitored:
    """The real extension module; every `apply_*` call is watched by sys.monitoring."""

    def __init__(self, module):
        self.module, self.started, self.applied = module, [], 0

    def __getattr__(self, name):
        function = getattr(self.module, name)
        if not name.startswith("apply_"):
            return function

        def watched(*args):
            started = []
            sys.monitoring.use_tool_id(TOOL, "native-adapter-proof")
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
        return watched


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


@contextlib.contextmanager
def patched(owner, name, value):
    """Temporarily replace `owner.name` (restored even on failure)."""
    had, old = name in vars(owner), getattr(owner, name, None)
    setattr(owner, name, value)
    try:
        yield
    finally:
        if had:
            setattr(owner, name, old)
        else:
            delattr(owner, name)


def forbid(cls, what):
    def python_execute(*_args, **_kwargs):
        raise AssertionError(f"a native {what} must not use the Python {cls.__name__}.execute path")
    return patched(cls, "execute", python_execute)


def run(command, *lines):
    st.start_command(command)
    for line in lines:
        st.feed_line(line)
    return st.history[-1]


try:
    import bpy
    import rhino3dm as r3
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
    check(bool(saved_originals) and len(saved_originals) == 33,
          "the real rhino3dm yields all 28 original callables", len(saved_originals))
    native_document_adapter.load = load
    native_command.Session.resolve = resolve
    load(native_command.library_path())         # the monitored module, before any row
    model, ctx = st.model, st.ctx
    real_add_geometry = ctx.add_geometry

    def add_geometry(*args, **kwargs):
        calls["add_geometry"] += 1
        return real_add_geometry(*args, **kwargs)
    ctx.add_geometry = add_geometry
    # A second layer made current, so the layer argument is observable.
    layer = r3.Layer()
    layer.Name = "Adapter"
    model.file.Layers.Add(layer)
    model.current_layer_index = len(model.file.Layers) - 1

    def document(m=model):
        """Every object: name, layer, mode and exact geometry (Encode)."""
        def geometry_row(o):
            geom = o.Geometry
            if o.Attributes.Name == "MirrorPlane1":
                # The new exact plane fixture is adopted on Open; top-level kernel
                # ownership tags are process-local. Pin its analytic surface and every
                # trim edge byte-for-byte instead of comparing those ownership tags.
                assert len(geom.Faces) == 1 and geom.Faces[0].IsPlanar() and not geom.IsSolid
                return str((geom.Surfaces[0].ToNurbsSurface().Encode(),
                            [edge.ToNurbsCurve().Encode() for edge in geom.Edges]))
            return str(geom.Encode())
        return sorted((o.Attributes.Name, o.Attributes.LayerIndex, int(o.Attributes.Mode), geometry_row(o))
                      for o in m.file.Objects)

    def by_id():
        return {str(o.Attributes.Id): (o.Attributes.Name, int(o.Attributes.Mode), str(o.Geometry.Encode()))
                for o in model.file.Objects}

    def obj(name):
        oid = model.object_id_by_name(name)
        return model.file.Objects.FindId(oid) if oid else None

    def displays():
        """(display objects, document objects) among the names commands create."""
        return (sorted(o.name for o in bpy.data.objects if DISPLAYED.match(o.name)),
                sorted(o.Attributes.Name for o in model.file.Objects if DISPLAYED.match(o.Attributes.Name)))

    def state(base):
        gc.collect()
        info = ctx.undo._info()
        return {"document": document(), "displays": displays()[0], "undo": info["undo_count"],
                "redo": info["redo_count"], "open": info["open_record"], "counter": ctx.counters.get(base),
                "created": commands.selection_state.created_state(model),
                "sessions": native_command._lib().nc_session_count()}

    def same(label, got, expected):
        check(got == expected, label, {k: (got[k], expected[k]) for k in got if got[k] != expected[k]})

    def edit(label, command, lines, message, *, undo, inserts=0, select=None, guard=None, python=False,
             handed=False, expect=None, then=None):
        """One native edit row. `expect()` -> {name: geometry} it must equal afterwards (exactly, by
        Encode; by box on the Python path, whose user data records its transforms); `then()` runs
        right after the edit, before Undo."""
        if select is not None:
            ctx.select_by_names(select)
        before, info, rows = document(), ctx.undo._info(), by_id()
        wanted = expect() if expect else {}
        applied, adds, revision = monitored.applied, calls["add_geometry"], model.object_registry_revision()["revision"]
        serial = model_module.journal_state()[0]
        with guard or contextlib.nullcontext():
            got = run(command, *lines)
        check(st.active_command is None and message in (None, got), f"{label}: reported", (got, message))
        after = document()
        for name, geometry in wanted.items():
            got, key = obj(name), (lambda g: str(g.GetBoundingBox().Min) + str(g.GetBoundingBox().Max)) \
                if python else (lambda g: g.Encode())
            check(got is not None and key(got.Geometry) == key(geometry),
                  f"{label}: {name} is exactly the expected geometry")
        if then:
            then()
        check(monitored.applied == applied + (0 if handed else 1),
              f"{label}: " + ("no native application (handed to Python)" if handed else "one native application"),
              monitored.applied - applied)
        frames = [] if python else [PINNED] * inserts
        check(handed or monitored.started[-1] == frames, f"{label}: only the pinned rhino3dm frame per insertion",
              sorted({f"{c.co_filename}:{c.co_qualname}" for c in monitored.started[-1]}))
        check(python or handed or calls["add_geometry"] == adds, f"{label}: no Python geometry insertion")
        now_rows = by_id()
        changed = {oid for oid in rows.keys() | now_rows.keys() if rows.get(oid) != now_rows.get(oid)}
        journalled = {oid for oid, _moved in model_module.journal_since(serial)}
        check(changed and changed <= journalled, f"{label}: every changed object is in the change journal",
              (changed, journalled))
        membership = rows.keys() != now_rows.keys()
        check(model.object_registry_revision()["revision"] > revision if membership else
              model.object_registry_revision()["revision"] >= revision,
              f"{label}: registry revision advanced" if membership else f"{label}: registry revision kept")
        check(displays()[0] == displays()[1], f"{label}: displays follow the document", displays())
        now = ctx.undo._info()
        if undo:
            check(now["undo_count"] == info["undo_count"] + 1 and ctx.undo.undo_names()[0] == undo,
                  f"{label}: exactly one Undo record named {undo}", (now, ctx.undo.undo_names()[:2]))
            run("Undo")
            check(python or document() == before, f"{label}: Undo restores exactly")
            check(displays()[0] == displays()[1], f"{label}: Undo restores the displays")
            run("Redo")
            check((python or document() == after) and displays()[0] == displays()[1],
                  f"{label}: Redo reapplies exactly",
                  (sorted(set(document()) ^ set(after)), displays()))
        else:
            check(now["undo_count"] == info["undo_count"], f"{label}: no Undo record", now)
        with tempfile.TemporaryDirectory() as directory:
            path = os.path.join(directory, "adapter.3dm")
            saved = model.save(path)
            loaded_rows = document(NarwhalModel.load(path)) if saved else []
            current_rows = document()
            check(saved and loaded_rows == current_rows,
                  f"{label}: survives save and reload exactly",
                  sorted({row[0] for row in set(loaded_rows) ^ set(current_rows)}))
        return after

    def unchanged(label, base, action, message=None, raises=None):
        """`action()` must change nothing at all (document, display, history, naming, SelLast)."""
        expected = state(base)
        raised = None
        try:
            action()
        except Exception as exc:  # noqa: BLE001
            raised = exc
        if raises is not None:
            check(str(raised) == raises, f"{label}: raised, not reported as success", (raised, st.history[-1]))
        elif message is not None:
            check(st.history[-1] == message, f"{label}: reported", st.history[-1])
        same(f"{label}: nothing changed", state(base), expected)

    inserted = []

    def failing(*_args, **_kwargs):
        inserted.append(len(model.file.Objects))
        raise RuntimeError("display failed")

    # ------------------------------------------------------------ creation (#234, #219)
    edit("Point", "Point", ["w1.25,-2.5,3.75"], "Created Point1", undo="Point", inserts=1)
    p1 = obj("Point1")
    check(p1 is not None and (p1.Geometry.Location.X, p1.Geometry.Location.Y, p1.Geometry.Location.Z)
          == (1.25, -2.5, 3.75) and p1.Attributes.LayerIndex == model.current_layer_index,
          "Point: exact location on the current layer")
    check(calls["resolve"] == 0, "Point: the adapter resolved the effect, not Python", calls)

    # A refused claim (wrong effect id) changes nothing and is reported, not success.
    real_args = native_command.Session.executor_args
    unchanged("refused claim", "Point", lambda: [
        setattr(native_command.Session, "executor_args",
                lambda self, effect: (*real_args(self, effect)[:3], effect.effect + 1)),
        run("Point", "7,8,9"), setattr(native_command.Session, "executor_args", real_args)])
    native_command.Session.executor_args = real_args
    check(st.history[-1].startswith("Error:") and "Refused" in st.history[-1], "refused claim reported",
          st.history[-1])
    check(monitored.started[-1] == [], "a refused claim ran no Python at all (no SDK call)", monitored.started[-1])


    edit("next Point", "Point", ["w6,6,6"], "Created Point2", undo="Point", inserts=1)
    edit("third Point", "Point", ["w0,0,9"], "Created Point3", undo="Point", inserts=1)

    with forbid(commands.LineCmd, "Line"):
        edit("Line", "Line", ["w0.1,0.2,0.3", "w4.5,-6,7.25"], "Created Line1", undo="Line", inserts=1)
        line = obj("Line1").Geometry
        check(type(line).__name__ == "LineCurve" and (line.PointAtStart.X, line.PointAtEnd.Z) == (0.1, 7.25),
              "Line: one exact line curve", type(line).__name__)
        unchanged("Esc mid-line", "Line", lambda: [run("Line", "w1,1,1"), st.cancel()])
        unchanged("Enter at the line end", "Line", lambda: run("Line", "w1,1,1", ""), "Line cancelled")
        edit("BothSides Line", "Line", ["b", "w1,1,1", "w1,1,1", "w2,1,1"], "Created Line2", undo="Line",
             inserts=1)
        both = obj("Line2").Geometry
        check((both.PointAtStart.X, both.PointAtEnd.X) == (0.0, 2.0),
              "BothSides mirrors the start and a zero-length end re-prompts")

        # Native Line modes (#219): Vertical, Angled, FourPoint, Bisector execute in
        # command_core + document_adapter and project steps, args, axis_constraint, and preview.
        from narwhal3d import cplane, preview
        edit("BothSides Vertical Line (native)", "Line", ["b", "Vertical", "w0,0,0", "2"],
             "Created Line3", undo="Line", inserts=1)
        vertical = obj("Line3").Geometry
        check(type(vertical).__name__ == "LineCurve"
              and (vertical.PointAtStart.Z, vertical.PointAtEnd.Z) == (-2.0, 2.0),
              "native BothSides Vertical creates exact (-2..2) LineCurve", type(vertical).__name__)
        edit("Angled Line (native)", "Line", ["Angled", "w0,0,0", "w4,0,0", "90", "3"],
             "Created Line4", undo="Line", inserts=1)
        angled = obj("Line4").Geometry
        check(math.dist((angled.PointAtStart.X, angled.PointAtStart.Y, angled.PointAtStart.Z), (0.0, 0.0, 0.0)) < 1e-12
              and math.dist((angled.PointAtEnd.X, angled.PointAtEnd.Y, angled.PointAtEnd.Z), (0.0, 3.0, 0.0)) < 1e-12,
              "native Angled creates exact (0,0,0)-(0,3,0) LineCurve")
        edit("FourPoint Line (native)", "Line", ["FourPoint", "w0,0,0", "w4,0,0", "w1,2,0", "w7,5,0"],
             "Created Line5", undo="Line", inserts=1)
        four_pt = obj("Line5").Geometry
        check(math.dist((four_pt.PointAtStart.X, four_pt.PointAtStart.Y, four_pt.PointAtStart.Z), (1.0, 2.0, 0.0)) < 1e-12
              and math.dist((four_pt.PointAtEnd.X, four_pt.PointAtEnd.Y, four_pt.PointAtEnd.Z), (7.0, 2.0, 0.0)) < 1e-12,
              "native FourPoint creates exact (1,2,0)-(7,2,0) LineCurve")
        edit("Bisector Line (native)", "Line", ["Bisector", "w0,0,0", "w2,0,0", "w0,2,0", "w3,3,0"],
             "Created Line6", undo="Line", inserts=1)
        bisector = obj("Line6").Geometry
        check(math.dist((bisector.PointAtStart.X, bisector.PointAtStart.Y, bisector.PointAtStart.Z), (0.0, 0.0, 0.0)) < 1e-12
              and math.dist((bisector.PointAtEnd.X, bisector.PointAtEnd.Y, bisector.PointAtEnd.Z), (3.0, 3.0, 0.0)) < 1e-12,
              "native Bisector creates exact (0,0,0)-(3,3,0) LineCurve")
        for label, feed_lines, cursor, exp_axis, exp_seg in (
            ("Vertical preview", ["Vertical", "w1,2,0"], (7.0, 9.0, -3.0),
             ((1.0, 2.0, 0.0), (0.0, 0.0, 1.0)), ((1.0, 2.0, 0.0), (1.0, 2.0, -3.0))),
            ("Angled preview", ["Angled", "w0,0,0", "w4,0,0", "90"], (5.0, 3.0, 0.0),
             ((0.0, 0.0, 0.0), (0.0, 1.0, 0.0)), ((0.0, 0.0, 0.0), (0.0, 3.0, 0.0))),
            ("FourPoint preview", ["FourPoint", "w0,0,0", "w4,0,0", "w1,2,0"], (7.0, 5.0, 0.0),
             ((1.0, 2.0, 0.0), (1.0, 0.0, 0.0)), ((1.0, 2.0, 0.0), (7.0, 2.0, 0.0))),
            ("Bisector preview", ["Bisector", "w0,0,0", "w2,0,0", "w0,2,0"], (3.0, 3.0, 0.0),
             ((0.0, 0.0, 0.0), (math.sqrt(0.5), math.sqrt(0.5), 0.0)), ((0.0, 0.0, 0.0), (3.0, 3.0, 0.0))),
        ):
            st.start_command("Line")
            for text in feed_lines:
                st.feed_line(text)
            ax = st.active_command.axis_constraint(cplane.WORLD_TOP)
            segs = preview.segments("Line", st.active_command.args, cursor, cplane.WORLD_TOP, cmd=st.active_command)
            check(st.active_command._native is not None
                  and ax is not None and math.dist(ax[0], exp_axis[0]) < 1e-12 and math.dist(ax[1], exp_axis[1]) < 1e-12
                  and len(segs) == 1 and math.dist(segs[0][0], exp_seg[0]) < 1e-12 and math.dist(segs[0][1], exp_seg[1]) < 1e-12,
                  f"native Line {label} and axis_constraint match", (ax, segs))
            st.cancel()

        # Displayed and recorded, then Undo finalization raises: everything is put back,
        # including the display-name counter and SelLast's "last created" record.
        def finalize_fails():
            raise RuntimeError("finalize failed")

        def finalize():
            with patched(ctx, "end_undo", finalize_fails):
                run("Line", "w5,5,5", "w6,5,5")
        unchanged("Line finalization failure", "Line", finalize, "Error: RuntimeError('finalize failed')")

    # ------------------------------------------------------------ Circle (#220)
    from narwhal3d import bridge, cplane

    def circle(centre, radius, plane=cplane.WORLD_TOP):
        """The Python Circle's own stored geometry (bridge.make_circle)."""
        return bridge.make_circle(centre, radius, plane)

    centre_options = "( Deformable=No  Vertical  2Point  3Point  Tangent  AroundCurve  FitPoints ):"
    radius_options = "( Radius/Diameter=Radius  Orientation  Circumference  Area ):"
    with forbid(commands.CircleCmd, "Circle"):
        st.start_command("Circle")
        check(st.active_command.prompt == "Center of circle " + centre_options, "native Circle centre prompt",
              st.active_command.prompt)
        st.feed_line("w1.25,-2.5,3.75")
        check(st.active_command._native is not None
              and st.active_command.prompt == "Radius <1.000> " + radius_options,
              "native Circle shows the host's sticky radius default", st.active_command.prompt)
        st.cancel()
        edit("Circle", "Circle", ["w1.25,-2.5,3.75", "2.5"], "Created Circle1 (r=2.5)", undo="Circle", inserts=1,
             expect=lambda: {"Circle1": circle((1.25, -2.5, 3.75), 2.5)})
        made = obj("Circle1")
        g = made.Geometry
        check(type(g).__name__ == "NurbsCurve" and (g.Degree, g.IsRational, len(g.Points), g.IsCircle())
              == (2, True, 9, True) and g.UserStringCount == 0
              and made.Attributes.LayerIndex == model.current_layer_index,
              "Circle: an exact rational circle (never a polygon) on the current layer, untagged",
              (type(g).__name__, g.Degree, len(g.Points)))
        st.start_command("Circle")
        st.feed_line("w0,0,9")
        check(st.active_command.prompt.startswith("Radius <2.500> ("), "the created radius is the next default",
              st.active_command.prompt)
        st.cancel()
        edit("Circle Enter default", "Circle", ["w0,0,9", ""], "Created Circle2 (r=2.5)", undo="Circle", inserts=1,
             expect=lambda: {"Circle2": circle((0.0, 0.0, 9.0), 2.5)})
        tilted = cplane.CPlane((1.0, -2.0, 0.5), (0.6, 0.8, 0.0), (0.0, 0.0, 1.0))
        with patched(ctx, "active_cplane", lambda: tilted):
            edit("Circle on a tilted CPlane", "Circle", ["3,4", "r0.3,0.4,1.2"], "Created Circle3 (r=1.3)",
                 undo="Circle", inserts=1,
                 expect=lambda: {"Circle3": circle(tilted.to_world(3.0, 4.0), math.dist(
                     tilted.to_world(3.0, 4.0), tilted.to_world(3.3, 4.4, 1.2)), tilted)})
        edit("Circle after a typo, picked radius", "Circle", ["w0,0,0", "abc", "w3,4,0"], "Created Circle4 (r=5)",
             undo="Circle", inserts=1, expect=lambda: {"Circle4": circle((0.0, 0.0, 0.0), 5.0)})
        unchanged("Esc mid-Circle", "Circle", lambda: [run("Circle", "w1,1,1"), st.cancel()])
        unchanged("Enter at the circle centre", "Circle", lambda: run("Circle", ""), "Circle cancelled")
        unchanged("non-positive radius", "Circle", lambda: run("Circle", "w1,1,1", "-2"), "Radius must be positive")
        check(commands._NativeCircleCmd._sticky_values[1] == 5.0, "a refused radius is not remembered (as Python)",
              commands._NativeCircleCmd._sticky_values)
        # Native size and point modes (#220): Diameter, Circumference, Area, 2Point, 3Point, Vertical.
        edit("Circle 2Point native", "Circle", ["2Point", "w0,0,0", "w4,0,0"], "Created Circle5 (r=2)",
             undo="Circle", inserts=1, expect=lambda: {"Circle5": circle((2.0, 0.0, 0.0), 2.0)})
        check(commands._NativeCircleCmd._sticky_values[1] == 5.0, "2Point does not overwrite sticky radius",
              commands._NativeCircleCmd._sticky_values)
        edit("Circle Diameter native", "Circle", ["w1,1,1", "Diameter", "4"], "Created Circle6 (r=2)",
             undo="Circle", inserts=1, expect=lambda: {"Circle6": circle((1.0, 1.0, 1.0), 2.0)})
        edit("Circle Circumference native", "Circle", ["w0,0,0", f"Circumference={2 * math.pi * 3:.17g}"],
             "Created Circle7 (r=3)", undo="Circle", inserts=1,
             expect=lambda: {"Circle7": circle((0.0, 0.0, 0.0), 3.0)})
        edit("Circle Area parked native", "Circle", [f"Area={math.pi * 4:.17g}", "w2,0,0"],
             "Created Circle8 (r=2)", undo="Circle", inserts=1,
             expect=lambda: {"Circle8": circle((2.0, 0.0, 0.0), 2.0)})
        edit("Circle 3Point native", "Circle", ["3Point", "w3,0,0", "w0,3,0", "w-3,0,0"],
             "Created Circle9 (r=3)", undo="Circle", inserts=1,
             expect=lambda: {"Circle9": circle((0.0, 0.0, 0.0), 3.0)})
        vert_plane = cplane.CPlane((1.0, 2.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
        edit("Circle Vertical native", "Circle", ["Vertical", "w1,2,0", "", "2.5", "w1,10,0"],
             "Created Circle10 (vertical, r=2.5)", undo="Circle", inserts=1,
             expect=lambda: {"Circle10": circle((1.0, 2.0, 0.0), 2.5, vert_plane)})
        # Rubber-band preview in native mode (#220): CenterRadius, 2Point, 3Point, Vertical.
        from narwhal3d import preview
        for label, steps, cursor in (
            ("CenterRadius preview", ["w0,0,0"], (3.0, 0.0, 0.0)),
            ("2Point preview", ["2Point", "w0,0,0"], (4.0, 0.0, 0.0)),
            ("3Point preview", ["3Point", "w3,0,0", "w0,3,0"], (-3.0, 0.0, 0.0)),
            ("Vertical preview", ["Vertical", "w0,0,0", "2.5"], (5.0, 0.0, 0.0)),
        ):
            st.start_command("Circle")
            for line in steps:
                st.feed_line(line)
            segs = preview.segments("Circle", st.active_command.args, cursor, cplane.WORLD_TOP, cmd=st.active_command)
            check(st.active_command._native is not None and bool(segs), f"native Circle {label} renders", len(segs))
            st.cancel()
    # Hand-over: a host-owned option (Deformable) replays typed lines into Python Circle,
    # which refuses Deformable by name (BH-0008) and keeps the replayed centre.
    applied = monitored.applied
    st.start_command("Circle")
    st.feed_line("w1,1,1")
    st.feed_line("Deformable=Yes")
    check(st.active_command._native is None
          and st.history[-1] == "Circle: the Deformable option is not implemented yet",
          "Deformable handed to the Python Circle with centre replayed", st.history[-1])
    st.feed_line("2")
    check(st.history[-1] == "Created Circle11 (r=2)" and monitored.applied == applied
          and obj("Circle11").Geometry.Encode() == circle((1.0, 1.0, 1.0), 2.0).Encode(),
          "the Python Circle finished after Deformable hand-over", st.history[-1])

    # ------------------------------------------------------------ Arc (#322)
    def arc(start, on_arc, end):
        """The Python Arc's own stored geometry (bridge.make_arc)."""
        return bridge.make_arc(start, on_arc, end)

    with forbid(commands.ArcCmd, "Arc"):
        edit("Arc StartPoint", "Arc", ["StartPoint", "w3,0,0", "w-3,0,0", "w0,3,0"], "Created Arc1",
             undo="Arc", inserts=1, expect=lambda: {"Arc1": arc((3.0, 0.0, 0.0), (0.0, 3.0, 0.0), (-3.0, 0.0, 0.0))})
        made = obj("Arc1")
        g = made.Geometry
        check(type(g).__name__ == "NurbsCurve" and (g.Degree, g.IsRational, g.IsClosed, g.IsArc())
              == (2, True, False, True) and g.UserStringCount == 0
              and made.Attributes.LayerIndex == model.current_layer_index,
              "Arc: an exact rational quadratic arc (never a polyline) on the current layer, untagged",
              (type(g).__name__, g.Degree, g.IsRational))
        edit("Arc Center 90", "Arc", ["w1,1,1", "w4,1,1", "90"], "Created Arc2", undo="Arc", inserts=1)
        g = obj("Arc2").Geometry
        check((g.Degree, g.IsRational, g.IsArc()) == (2, True, True)
              and max(abs(a - b) for a, b in zip(
                  (g.PointAtEnd.X, g.PointAtEnd.Y, g.PointAtEnd.Z), (1.0, 4.0, 1.0))) < 1e-12,
              "Arc Center: a typed 90 ends a quarter turn counter-clockwise", str(g.PointAtEnd))
        unchanged("Esc mid-Arc", "Arc", lambda: [run("Arc", "w1,1,1"), st.cancel()])

    # ------------------------------------------------------------ Ellipse (#323)
    with forbid(commands.EllipseCmd, "Ellipse"):
        edit("Ellipse Default", "Ellipse", ["w1,1,1", "w4,1,1", "w1,3,1"], "Created Ellipse1 (a=3, b=2)",
             undo="Ellipse", inserts=1,
             expect=lambda: {"Ellipse1": bridge.make_ellipse((1.0, 1.0, 1.0), (4.0, 1.0, 1.0), (1.0, 3.0, 1.0))})
        made = obj("Ellipse1")
        g = made.Geometry
        check(type(g).__name__ == "NurbsCurve" and (g.Order, g.IsRational, g.IsClosed, len(g.Points))
              == (3, True, True, 9) and g.UserStringCount == 0
              and made.Attributes.LayerIndex == model.current_layer_index,
              "Ellipse: an exact closed rational quadratic ellipse (never a polyline) on the current layer",
              (type(g).__name__, g.Order, g.IsRational, g.IsClosed))
        unchanged("Ellipse MarkFoci refused by name", "Ellipse",
                  lambda: run("Ellipse", "FromFoci", "MarkFoci=Yes", "w-1.5,0,0", "w1.5,0,0", "w0,2,0"),
                  message="Error: " + commands._ELLIPSE_MARKFOCI_REFUSAL)
        unchanged("Esc mid-Ellipse", "Ellipse", lambda: [run("Ellipse", "w1,1,1"), st.cancel()])

    for base, lines in (("Point", ["9,9,9"]), ("Line", ["w5,5,5", "w6,5,5"]), ("Circle", ["w5,5,5", "1"]),
                        ("Arc", ["w5,5,5", "w6,5,5", "90"]),
                        ("Ellipse", ["w5,5,5", "w7,5,5", "w5,6,5"]), ("Copy", ["0,0,0", "7,0,0", ""])):
        # Published natively, then the Python display step raises: Undo's restore path rolls back.
        def act(base=base, lines=lines):
            with patched(ctx, "_make_display_object", failing):
                if base == "Copy":
                    ctx.select_by_names(["Line1"])
                run(base, *lines)
        count = len(model.file.Objects)
        unchanged(f"{base} display failure", base, act, "Error: RuntimeError('display failed')")
        check(inserted and inserted[-1] > count, f"{base}: inserted natively before the display failed", inserted)
    ctx.select_by_names([])

    # ------------------------------------------------------------ hand-overs to Python
    applied = monitored.applied
    st.start_command("Line")
    for text in ("b", "Normal"):
        st.feed_line(text)
    check(st.active_command._native is None and st.active_command._compat_mode,
          "Normal handed to the Python Line compatibility path", st.history[-1])
    # Normal resolves the nearest visible curve within pick tolerance: here Line5, the
    # straight FourPoint fixture (1,2,0)-(7,2,0), so the normal is the in-CPlane
    # perpendicular (+Y) at (4,2,0); BothSides mirrors it. A pick with nothing in
    # tolerance is refused by name, never given a CPlane-Z fallback. MEASURED.
    for text in ("w4,2,0", "2"):
        st.feed_line(text)
    normal_line = obj("Line7")
    check(normal_line is not None and type(normal_line.Geometry).__name__ == "NurbsCurve"
          and math.dist((normal_line.Geometry.PointAtStart.X, normal_line.Geometry.PointAtStart.Y,
                         normal_line.Geometry.PointAtStart.Z), (4.0, 0.0, 0.0)) < 1e-9
          and math.dist((normal_line.Geometry.PointAtEnd.X, normal_line.Geometry.PointAtEnd.Y,
                         normal_line.Geometry.PointAtEnd.Z), (4.0, 4.0, 0.0)) < 1e-9
          and monitored.applied == applied, "the Python Line Normal finished with BothSides replayed", st.history[-1])

    # ------------------------------------------------------------ Copy (#224)
    def translated(name, vector):
        dup = obj(name).Geometry.Duplicate()
        dup.Transform(r3.Transform.Translation(*vector))
        return dup

    with forbid(commands.CopyCmd, "Copy"):
        edit("Copy", "Copy", ["0,0,0", "1,2,3", "0,5,0", ""], "Created 2 copy(ies): Copy1, Copy2", undo="Copy",
             inserts=2, select=["Line1"], expect=lambda: {"Copy1": translated("Line1", (1, 2, 3)),
                                                          "Copy2": translated("Line1", (0, 5, 0))})
        check(obj("Copy1").Attributes.LayerIndex == model.current_layer_index, "copies land on the current layer")
        centre = obj("Line1").Geometry.GetBoundingBox().Center
        edit("Copy from the bbox centre", "Copy", ["", "w0.5,0,0", ""], "Created 1 copy(ies): Copy3",
             undo="Copy", inserts=1, expect=lambda: {"Copy3": translated("Line1", (0.5 - centre.X, -centre.Y,
                                                                                   -centre.Z))})
        edit("Copy Vertical", "Copy", ["0,0,0", "Vertical", "3,0,2", ""], "Created 1 copy(ies): Copy4",
             undo="Copy", inserts=1, expect=lambda: {"Copy4": translated("Line1", (0, 0, 2))})
        edit("Copy InPlace", "Copy", ["InPlace"], "Created 1 copy(ies): Copy5",
             undo="Copy", inserts=1, expect=lambda: {"Copy5": translated("Line1", (0, 0, 0))})
        edit("Copy FromLastPoint", "Copy", ["FromLastPoint", "0,0,0", "5,0,0", "8,0,0", ""],
             "Created 2 copy(ies): Copy6, Copy7", undo="Copy", inserts=2,
             expect=lambda: {"Copy6": translated("Line1", (5, 0, 0)),
                             "Copy7": translated("Line1", (3, 0, 0))})
        edit("Copy UseLastDistance", "Copy", ["0,0,0", "3,4,0", "UseLastDistance", "0,10,0", ""],
             "Created 2 copy(ies): Copy8, Copy9", undo="Copy", inserts=2,
             expect=lambda: {"Copy8": translated("Line1", (3, 4, 0)),
                             "Copy9": translated("Line1", (0, 5, 0))})
        edit("Copy UseLastDirection", "Copy", ["0,0,0", "3,4,0", "UseLastDirection", "10,0,0", ""],
             "Created 2 copy(ies): Copy10, Copy11", undo="Copy", inserts=2,
             expect=lambda: {"Copy10": translated("Line1", (3, 4, 0)),
                             "Copy11": translated("Line1", (6, 8, 0))})
        unchanged("Esc mid-Copy", "Copy", lambda: [run("Copy", "0,0,0", "1,0,0"), st.cancel()])
        unchanged("Copy without a destination", "Copy", lambda: run("Copy", "0,0,0", ""),
                  "Copy: no destination point given")
    obj("Line1").Geometry.SetUserString("Note", "x")   # Python-owned from here on
    edit("tagged Copy (NotNative, Python path)", "Copy", ["0,0,4", "0,0,8", ""], "Created 1 copy(ies): Copy12",
         undo="Copy", python=True)
    check(obj("Copy12").Geometry.GetUserString("Note") == "x", "the Python copy carries the tag")
    ctx.select_by_names([])

    # ------------------------------------------------------------ Delete (#234 slice 2)
    with forbid(commands.DeleteCmd, "Delete"):
        edit("preselected Delete", "Delete", [], "Deleted 2 object(s)", undo="Delete", select=["Point1", "Point3"])
        check(obj("Point1") is None and obj("Point2") is not None, "registry dropped exactly the deleted rows")
        ctx.select_by_names([])
        st.start_command("Delete")
        check(st.active_command is not None and st.active_command.prompt == "Select objects to delete:",
              "native Delete prompt", getattr(st.active_command, "prompt", None))
        st.feed_line("point2")
        check(st.history[-1] == "point2 added (1 so far) -- press Enter when done", "typed name collected",
              st.history[-1])
        st.cancel()
        edit("typed Delete", "Delete", ["point2", ""], "Deleted 1 object(s)", undo="Delete")
        run("Undo")
        check(obj("Point2") is not None, "Undo restores the typed deletion")
        unchanged("empty Delete", "Point", lambda: run("Delete", ""), "Delete cancelled")

        def removal_fails(objects):
            raise RuntimeError("display removal failed")

        def delete_fails():
            with patched(commands, "_remove_display_objects", removal_fails):
                ctx.select_by_names(["Point2"])
                try:
                    st.start_command("Delete")      # a preselected command's failure raises from begin,
                finally:                            # exactly as the Python Delete's does
                    ctx.select_by_names([])
        unchanged("Delete display failure", "Point", delete_fails, raises="display removal failed")

    # ------------------------------------------------ Hide/Show/Lock/Unlock (#234 slice 3)
    def mode_of(name):
        return int(obj(name).Attributes.Mode)

    with forbid(commands._VisibilityCmd, "visibility command"):
        # The transcript keeps its newest 200 lines, so count from a marker, not an index.
        marker = "-- before Hide --"
        st.history.append(marker)

        def since_marker():
            lines = list(st.history)
            return lines[len(lines) - lines[::-1].index(marker):] if marker in lines else None
        edit("Hide", "Hide", [], "Hide: Hide the selected objects from view.", undo="Hide", select=["Point2"],
             then=lambda: check(since_marker() == ["Hide: Hide the selected objects from view."]
                                and mode_of("Point2") == 1, "Hide applied silently (only the start line)",
                                since_marker()))
        ctx.select_by_names([])
        edit("Show", "Show", [], "Showing one hidden object.", undo="Show")
        unchanged("Show with nothing hidden", "Point", lambda: run("Show"), "No objects are hidden.")
        edit("typed Lock", "Lock", ["line2", ""], None, undo="Lock")
        check(mode_of("Line2") == 2 and mode_of("Point2") == 0, "typed-name Lock applied natively")
        edit("Unlock", "Unlock", [], "Unlocking one object.", undo="Unlock")
        check(mode_of("Line2") == 0, "Unlock unlocks")

    # ------------------------------------------------------------ Move (#234 transform slice)
    def display_offset(name):
        ob = bpy.data.objects.get(name)
        return tuple(ob.matrix_world.translation) if ob is not None else None

    with forbid(commands.MoveCmd, "Move"):
        shown = display_offset("Point2")
        ctx.select_by_names(["Point2"])
        st.start_command("Move")
        check(st.active_command is not None and st.active_command.prompt.startswith(
              "Point to move from. Press Enter to use bounding box center"),
              "native Move takes the preselection and asks for the from point")
        st.cancel()
        edit("Move", "Move", ["0,0,0", "1,2,3"], "Moved 1 object(s)", undo="Move",
             expect=lambda: {"Point2": translated("Point2", (1, 2, 3))},
             then=lambda: check(display_offset("Point2") == (shown[0] + 1, shown[1] + 2, shown[2] + 3),
                                "Move: the display moved by the same vector", (shown, display_offset("Point2"))))
        centre = obj("Point2").Geometry.Location
        edit("Move from the bbox centre", "Move", ["", "w9,9,9"], "Moved 1 object(s)", undo="Move",
             expect=lambda: {"Point2": translated("Point2", (9 - centre.X, 9 - centre.Y, 9 - centre.Z))})
        edit("Vertical Move", "Move", ["v", "0,0,0", "-2"], "Moved 1 object(s)", undo="Move",
             expect=lambda: {"Point2": translated("Point2", (0, 0, -2))})
        unchanged("Move SubCrv refusal", "Move", lambda: [run("Move", "SubCrv"), st.cancel()],
                  "Move cancelled")
        unchanged("Move Normal + Vertical refusal", "Move", lambda: [run("Move", "Vertical", "Normal"), st.cancel()],
                  "Move cancelled")
    obj("Point2").Geometry.SetUserString("Note", "x")
    edit("tagged Move (NotNative, Python path)", "Move", ["0,0,0", "0,5,0"], "Moved 1 object(s)", undo="Move",
         python=True, expect=lambda: {"Point2": translated("Point2", (0, 5, 0))})
    ctx.select_by_names([])

    # ------------------------------------------- Rotate (#225), Scale (#226), Mirror (#227)
    import math
    from narwhal3d import cplane

    def _translation_xf(d):
        return r3.Transform.Translation(*d)

    def xf(name, x):
        dup = obj(name).Geometry.Duplicate()
        dup.Transform(x)
        return dup

    # Python's own matrices for the same answers (commands._affine/_rotation_m3/_mirror_xform,
    # r3.Transform.Scale): the native results must equal them exactly (Encode).
    rot30 = commands._affine(commands._rotation_m3((0.0, 0.0, 1.0), math.radians(30.0)), (1.0, 1.0, 0.0))
    rot90 = commands._affine(commands._rotation_m3((0.0, 0.0, 1.0), math.atan2(2.0, 0.0)), (1.0, 1.0, 0.0))
    scale = r3.Transform.Scale(r3.Point3d(1.0, 2.0, 0.0), 2.5)
    mirror = commands._mirror_xform((0.3, 0.7, 0.0), cplane.cross(commands._sub3((2.1, -1.9, 0.0), (0.3, 0.7, 0.0)),
                                                                     (0.0, 0.0, 1.0)))
    ctx.select_by_names(["Line2"])
    with forbid(commands.RotateCmd, "Rotate"), forbid(commands.ScaleCmd, "Scale"), \
            forbid(commands.MirrorCmd, "Mirror"):
        shown = bpy.data.objects["Line2"].matrix_world.copy()

        def display_rotated():
            from mathutils import Matrix
            want = Matrix([[getattr(rot30, f"M{r}{c}") for c in range(4)] for r in range(4)]) @ shown
            got = bpy.data.objects["Line2"].matrix_world
            check(all(abs(got[r][c] - want[r][c]) < 1e-12 for r in range(4) for c in range(4)),
                  "Rotate: the display turned by the same matrix", (got, want))
        edit("Rotate", "Rotate", ["1,1,0", "30"], "Rotated 1 object(s)", undo="Rotate",
             expect=lambda: {"Line2": xf("Line2", rot30)}, then=display_rotated)
        check(commands._AngleCmd._last_axis_points.get("Rotate") == [(1.0, 1.0, 0.0)],
              "Rotate: UseLastCenter will answer with this centre", commands._AngleCmd._last_axis_points)
        edit("Rotate by reference points", "Rotate", ["1,1,0", "2,1,0", "1,3,0"], "Rotated 1 object(s)",
             undo="Rotate", expect=lambda: {"Line2": xf("Line2", rot90)})
        rot45 = commands._affine(commands._rotation_m3((0.0, 0.0, 1.0), math.radians(45.0)), (1.0, 1.0, 0.0))
        edit("Rotate Copy (native)", "Rotate", ["c", "1,1,0", "45"], "Rotated 1 copy(ies): Rotate1",
             undo="Rotate", inserts=1, expect=lambda: {"Rotate1": xf("Line2", rot45)})
        edit("Rotate UseLastCenter (native)", "Rotate", ["u", "30"], "Rotated 1 object(s)",
             undo="Rotate", expect=lambda: {"Line2": xf("Line2", rot30)})
        edit("Rotate Copy + UseLastCenter (native)", "Rotate", ["Copy=Yes", "UseLastCenter", "45"],
             "Rotated 1 copy(ies): Rotate2", undo="Rotate", inserts=1,
             expect=lambda: {"Rotate2": xf("Line2", rot45)})
        st.start_command("Rotate")
        st.feed_line("1,1,0")
        st.feed_line("u")
        check("Rotate: UseLastCenter answers the center of rotation prompt" in st.history[-1],
              "Rotate UseLastCenter at angle prompt refused natively", st.history[-1])
        st.cancel()
        saved_center = commands._AngleCmd._last_axis_points.pop("Rotate", None)
        try:
            st.start_command("Rotate")
            st.feed_line("u")
            check("Rotate: there is no previous center of rotation yet" in st.history[-1],
                  "Rotate UseLastCenter without history refused natively", st.history[-1])
            st.cancel()
        finally:
            if saved_center is not None:
                commands._AngleCmd._last_axis_points["Rotate"] = saved_center
        edit("Scale", "Scale", ["1,2,0", "2.5"], "Scaled 1 object(s)", undo="Scale",
             expect=lambda: {"Line2": xf("Line2", scale)})
        st.start_command("Scale")
        st.feed_line("1,2,0")
        check(st.active_command.prompt.startswith("Scale factor or first reference point <2.5> ( Copy=No"),
              "Scale: the typed factor is the next default (shown natively)", st.active_command.prompt)
        st.cancel()
        edit("Scale Enter default", "Scale", ["1,2,0", ""], "Scaled 1 object(s)", undo="Scale",
             expect=lambda: {"Line2": xf("Line2", scale)})
        edit("Scale Copy", "Scale", ["Copy", "1,2,0", "2.5"], "Scaled 1 copy(ies): Scale1", undo="Scale",
             inserts=1, expect=lambda: {"Scale1": xf("Line2", scale)})
        edit("Scale Rigid", "Scale", ["Rigid", "1,2,0", "2.5"], "Moved 1 object(s) rigidly", undo="Scale",
             python=True, handed=True,
             expect=lambda: {"Line2": xf("Line2", commands._ScaleBase._rigid(scale, obj("Line2").Geometry))})
        edit("Scale Copy Rigid", "Scale", ["Copy", "Rigid", "1,2,0", "2.5"],
             "Moved 1 copy(ies) rigidly: Scale2", undo="Scale", python=True, handed=True,
             expect=lambda: {"Scale2": xf("Line2", commands._ScaleBase._rigid(scale, obj("Line2").Geometry))})
        # Scale2D (36), Scale1D (37), Rotate3D (38): native protocol + matrix, exactly Python's.
        scale2d = commands.Scale2DCmd()._compute([["Line2"], (1.0, 2.0, 0.0), 2.5])
        scale1d = commands.Scale1DCmd()._compute([["Line2"], (1.0, 2.0, 0.0), 2.5, (2.0, 2.0, 0.0)])
        rot3d = commands.Rotate3DCmd()._compute([["Line2"], (1.0, 1.0, 0.0), (2.0, 3.0, 4.0), 131.0])
        with forbid(commands.Rotate3DCmd, "Rotate3D"):
            edit("Scale2D", "Scale2D", ["1,2,0", "2.5"], "Scaled 1 object(s)", undo="Scale2D",
                 expect=lambda: {"Line2": xf("Line2", scale2d)})
            edit("Scale2D Enter default", "Scale2D", ["1,2,0", ""], "Scaled 1 object(s)", undo="Scale2D",
                 expect=lambda: {"Line2": xf("Line2", scale2d)})
            edit("Scale1D XAxis", "Scale1D", ["1,2,0", "2.5", "XAxis"], "Scaled 1 object(s)", undo="Scale1D",
                 expect=lambda: {"Line2": xf("Line2", scale1d)})
            edit("Scale1D Copy", "Scale1D", ["Copy", "1,2,0", "2.5", "2,2,0"], "Scaled 1 copy(ies): Scale1D1",
                 undo="Scale1D", inserts=1, expect=lambda: {"Scale1D1": xf("Line2", scale1d)})
            edit("Rotate3D", "Rotate3D", ["1,1,0", "2,3,4", "131"], "Rotated 1 object(s)", undo="Rotate3D",
                 expect=lambda: {"Line2": xf("Line2", rot3d)})
            check(commands._AngleCmd._last_axis_points.get("Rotate3D") == [(1.0, 1.0, 0.0), (2.0, 3.0, 4.0)],
                  "Rotate3D: UseLastAxis will answer with this axis", commands._AngleCmd._last_axis_points)
            unchanged("Rotate3D cancel", "Rotate3D",
                      lambda: [run("Rotate3D", "1,1,0", "2,3,4", "5,0,0"), st.cancel()], None)
        # The live preview is command_core's matrix: exactly what the pick would apply.
        def preview_of(command, lines, cursor):
            st.start_command(command)
            for line in lines:
                st.feed_line(line)
            try:
                return st.active_command.live_xform(cursor)
            finally:
                st.cancel()
        same_xform = lambda a, b: a is not None and all(
            getattr(a, f"M{r}{c}") == getattr(b, f"M{r}{c}") for r in range(4) for c in range(4))
        rot3d_ref = commands.Rotate3DCmd()._compute(
            [["Line2"], (1.0, 1.0, 0.0), (2.0, 3.0, 4.0), (5.0, 0.0, 0.0), (0.0, 5.0, 1.0)])
        check(same_xform(preview_of("Rotate3D", ["1,1,0", "2,3,4", "5,0,0"], (0.0, 5.0, 1.0)), rot3d_ref),
              "Rotate3D: the native preview is the reference-point rotation")
        check(preview_of("Scale2D", ["1,2,0"], (3.5, 2.0, 0.0)) is None,
              "Scale2D: a first reference point previews nothing")
        check(same_xform(preview_of("Move", ["1,1,0"], (4.0, 5.0, 6.0)), _translation_xf((3.0, 4.0, 6.0))),
              "Move: the native preview is the translation from the FROM point")
        # The rubber band still draws from the native session's collected points.
        from narwhal3d import preview as _preview
        st.start_command("Scale")
        st.feed_line("1,2,0")
        band = _preview.segments("scale", st.active_command.args, (4.0, 4.0, 0.0), cplane.WORLD_TOP)
        st.cancel()
        check(band == [[(1.0, 2.0, 0.0), (4.0, 4.0, 0.0)]], "Scale: the native base->cursor band", band)
        # Copy's band keeps every placed copy (as its vector off FROM, `preview.preview_copy`).
        st.start_command("Copy")
        st.feed_line("1,1,0")
        st.feed_line("4,3,0")
        placed = list(st.active_command.args)
        st.cancel()
        check(placed == [["Line2"], (1.0, 1.0, 0.0), (3.0, 2.0, 0.0)], "Copy: the placed copy stays in the band",
              placed)
        # The retired revert switch NARWHAL_PYTHON_TRANSFORMS=1 no longer reaches Python.
        check(not hasattr(commands, "PYTHON_TRANSFORMS_ENV"), "the transform revert switch constant is gone")
        os.environ["NARWHAL_PYTHON_TRANSFORMS"] = "1"
        try:
            st.start_command("Scale1D")
            check(st.active_command._native is not None,
                  "the retired revert switch no longer puts Scale1D on its Python protocol")
            st.cancel()
        finally:
            del os.environ["NARWHAL_PYTHON_TRANSFORMS"]
        # A remembered axis answers both axis prompts on the compatibility path, in one record.
        edit("Rotate3D UseLastAxis (handed)", "Rotate3D", ["u", "131"], "Rotated 1 object(s)",
             undo="Rotate3D", python=True, handed=True, select=["Line2"], expect=lambda: {"Line2": xf("Line2", rot3d)})
        edit("Mirror", "Mirror", ["0.3,0.7,0", "2.1,-1.9,0"], "Mirrored 1 copy(ies): Mirror1", undo="Mirror",
             inserts=1, expect=lambda: {"Mirror1": xf("Line2", mirror)})
        source, image = obj("Line2").Geometry, obj("Mirror1").Geometry
        start = source.PointAtStart
        start.Transform(mirror)
        check(image.Degree == source.Degree and type(image) is type(source)
              and image.PointAtStart.DistanceTo(start) < 1e-12,
              "Mirror keeps the curve's type, degree and direction", (type(image).__name__, image.Degree))

        def mirror_fails():
            with patched(ctx, "_make_display_object", failing):
                run("Mirror", "0,0,0", "1,1,0")
        unchanged("Mirror display failure", "Mirror", mirror_fails, "Error: RuntimeError('display failed')")
        # #149: a native copy stays on its SOURCE's layer, never the current one.
        obj("Line2").Attributes.LayerIndex = 0
        check(obj("Line2").Attributes.LayerIndex == 0 != model.current_layer_index,
              "Line2 sits off the current layer")
        edit("Mirror off the current layer", "Mirror", ["0,0,0", "1,1,0"], "Mirrored 1 copy(ies): Mirror2",
             undo="Mirror", inserts=1)
        check(obj("Mirror2").Attributes.LayerIndex == 0,
              "#149: the native mirror copy keeps its source's layer", obj("Mirror2").Attributes.LayerIndex)
        obj("Line2").Attributes.LayerIndex = model.current_layer_index
        # A source attribute the native copy cannot carry (an object colour) sends the copy
        # through the Python path, which duplicates the attributes wholesale. The host decides
        # that before calling the adapter, so there is no native application at all.
        attrs = obj("Line2").Attributes
        attrs.ObjectColor, attrs.ColorSource = (9, 99, 199, 255), r3.ObjectColorSource.ColorFromObject
        edit("coloured Mirror (Python path)", "Mirror", ["0,0,0", "1,1,0"], "Mirrored 1 copy(ies): Mirror3",
             undo="Mirror", python=True, handed=True)
        image = obj("Mirror3").Attributes
        check(tuple(image.ObjectColor) == (9, 99, 199, 255)
              and image.ColorSource == r3.ObjectColorSource.ColorFromObject,
              "the mirror copy keeps its source's object colour", (image.ObjectColor, image.ColorSource))
        attrs = obj("Line2").Attributes
        attrs.ObjectColor, attrs.ColorSource = (0, 0, 0, 255), r3.ObjectColorSource.ColorFromLayer
        mirror_3pt = commands._mirror_xform(
            (0.0, 0.0, 0.0), cplane.cross((1.0, 0.0, 0.0), (0.0, 0.0, 1.0)))
        mirror_x = commands._mirror_xform((0.0, 0.0, 0.0), (0.0, 1.0, 0.0))
        edit("Mirror Copy=No (in-place)", "Mirror", ["Copy=No", "0.3,0.7,0", "2.1,-1.9,0"],
             "Mirrored 1 object(s)", undo="Mirror", expect=lambda: {"Line2": xf("Line2", mirror)})
        edit("Mirror 3Point Copy=No", "Mirror", ["Copy=No", "3Point", "0,0,0", "1,0,0", "0,0,1"],
             "Mirrored 1 object(s)", undo="Mirror", expect=lambda: {"Line2": xf("Line2", mirror_3pt)})
        edit("Mirror XAxis Copy=No", "Mirror", ["Copy=No", "XAxis"],
             "Mirrored 1 object(s)", undo="Mirror", expect=lambda: {"Line2": xf("Line2", mirror_x)})
    # Combined native policy: the remaining axis/Object modes use real SDK geometry.
    # Host orchestration is required here; Rust sessions cannot drive Blender display/Undo.
    from narwhal3d import bridge
    _fixture_id, fixture = real_add_geometry(r3.Point(r3.Point3d(1, 2, 3)), "MirrorFixture")
    plane_geom = r3.Brep.CreateFromSurface(r3.PlaneSurface(
        r3.Plane.WorldXY(), r3.Interval(0, 4), r3.Interval(0, 4)).ToNurbsSurface())
    _plane_id, plane_name = real_add_geometry(plane_geom, "MirrorPlane")
    for axis, normal in (("YAxis", (1, 0, 0)), ("ZAxis", (0, 0, 1))):
        matrix = commands._mirror_xform((0, 0, 0), normal)
        edit(f"Mirror {axis} combined", "Mirror", ["Copy=No", axis],
             "Mirrored 1 object(s)", undo="Mirror", select=[fixture],
             expect=lambda matrix=matrix: {fixture: xf(fixture, matrix)})
    matrix = commands._mirror_xform((0, 0, 0), (0, 0, 1))
    edit("Mirror Object combined", "Mirror", ["Copy=No", "Object", plane_name],
         "Mirrored 1 object(s)", undo="Mirror", select=[fixture],
         expect=lambda: {fixture: xf(fixture, matrix)})
    ctx.select_by_names(["Line2"])
    # The native route's live preview comes from command_core: nothing while the angle /
    # factor is still open (a cursor there is a first reference point), and for Mirror the
    # mirror the pick would make.
    for command, lines, want in (("Rotate", ["1,1,0"], None), ("Scale", ["1,2,0"], None),
                                 ("Mirror", ["0,0,0"], commands._mirror_xform(
                                     (0.0, 0.0, 0.0), cplane.cross((4.0, 5.0, 0.0), (0.0, 0.0, 1.0))))):
        st.start_command(command)
        for line in lines:
            st.feed_line(line)
        got = st.active_command.live_xform((4, 5, 0))
        check(st.active_command._native is not None
              and (got is None if want is None else all(
                  abs(getattr(got, f"M{r}{c}") - getattr(want, f"M{r}{c}")) < 1e-15
                  for r in range(4) for c in range(4))),
              f"{command}: the native live preview", got)
        st.cancel()
    # MEASURED `_ScaleBase._feed`: even a refused zero factor becomes the next default.
    unchanged("Scale by zero", "Line", lambda: run("Scale", "1,2,0", "0"),
              "Scale: a scale factor of 0 would collapse the objects to a point")
    check(commands._ScaleBase._sticky_factor.get("Scale") == 0.0, "Scale: the zero factor is remembered as Python does")
    ctx.select_by_names(["Line1"])                       # tagged: Python-owned
    edit("tagged Rotate (NotNative, Python path)", "Rotate", ["0,0,0", "90"], "Rotated 1 object(s)",
         undo="Rotate", python=True)
    ctx.select_by_names([])

    # ------------------------------------------------ Move Normal (#224): the surface bridge
    # The host resolves the picked surface and the point on it, and gives the native session
    # the foot point and unit normal. Every expected vector below is written out by hand.
    def corners(name):
        box = obj(name).Geometry.GetBoundingBox()
        return [(p.X, p.Y, p.Z) for p in (box.Min, box.Max)]

    def exact_corners(name):
        """The kernel shape's own box (the master, or the recipe rebuilt); None without one."""
        from narwhal3d.kernel import occt_backend
        shape = bridge._occt_operand(obj(name).Geometry)
        return None if shape is None else [tuple(p) for p in occt_backend.tight_bbox(shape)]

    def near(got, start, vector):
        return all(abs(g - (s + v)) < 1e-6 for a, b in zip(got, start) for g, s, v in zip(a, b, vector))

    def move_normal(label, source, surface, lines, vector):
        """One successful Move Normal: document, kernel shape, display, one Undo, Redo, reload."""
        ctx.select_by_names([source])
        still, start, exact = (0.0, 0.0, 0.0), corners(source), exact_corners(source)
        fixed, shown, info = corners(surface), display_offset(source), ctx.undo._info()
        applied = monitored.applied

        def at(offset, when):
            check(near(corners(source), start, offset), f"{label}: {when}", (start, corners(source), offset))
            if exact is not None:
                check(near(exact_corners(source), exact, offset), f"{label}: {when}, kernel shape too",
                      (exact, exact_corners(source), offset))
        got = run("Move", "Normal", surface, *lines)
        check(st.active_command is None and got == "Moved 1 object(s)", f"{label}: reported", got)
        check(monitored.applied == applied + 1, f"{label}: the effect went to the native adapter once",
              monitored.applied - applied)
        at(vector, "moved along the surface normal")
        check(near([display_offset(source)], [shown], vector), f"{label}: the display followed",
              (shown, display_offset(source)))
        check(near(corners(surface), fixed, still), f"{label}: the picked surface did not move")
        check(ctx.undo._info()["undo_count"] == info["undo_count"] + 1 and ctx.undo.undo_names()[0] == "Move",
              f"{label}: exactly one Undo record", (info, ctx.undo._info()))
        run("Undo")
        at(still, "Undo restores it")
        run("Redo")
        at(vector, "Redo reapplies it")
        with tempfile.TemporaryDirectory() as directory:
            path = os.path.join(directory, "normal.3dm")
            check(model.save(path), f"{label}: saved")
            loaded = NarwhalModel.load(path)
            geom = next(o.Geometry for o in loaded.file.Objects if o.Attributes.Name == source)
            box = geom.GetBoundingBox()
            check(near([(p.X, p.Y, p.Z) for p in (box.Min, box.Max)], start, vector),
                  f"{label}: survives save and reload")
            if exact is not None:
                from narwhal3d.kernel import occt_backend
                shape = bridge._occt_operand(geom)
                check(shape is not None and near(occt_backend.tight_bbox(shape), exact, vector),
                      f"{label}: the reloaded kernel shape moved too")
                # This process still holds the master, so the check above never reads the recipe.
                rebuilt = occt_backend.from_recipe(kernel.recipe_of(geom))
                check(near(occt_backend.tight_bbox(rebuilt), exact, vector),
                      f"{label}: the saved recipe alone rebuilds the moved shape",
                      (exact, occt_backend.tight_bbox(rebuilt), vector))
        run("Undo")

    def drilled(x, y):
        """A 10 x 10 x 2 block with a through hole of radius 1 at its centre, with its master."""
        return bridge.boolean_brep(
            bridge.make_box((x, y, 0), (x + 10, y + 10, 0), 2.0),
            bridge.make_cylinder((x + 5, y + 5, -1), 1.0, 4.0), "DIFFERENCE")

    # A plane through (20,0,0) whose unit normal is exactly (0.6, 0, 0.8), with no master.
    tilted = r3.Brep.CreateFromSurface(r3.PlaneSurface(
        r3.Plane(r3.Point3d(20, 0, 0), r3.Vector3d(0.8, 0, -0.6), r3.Vector3d(0, 1, 0)),
        r3.Interval(0, 10), r3.Interval(0, 10)).ToNurbsSurface())
    _, marker_point = real_add_geometry(r3.Point(r3.Point3d(1, 2, 3)), "NormalPoint")
    _, slope = real_add_geometry(tilted, "NormalSlope")
    _, plate = real_add_geometry(drilled(40, 0), "NormalPlate")
    _, solid = real_add_geometry(drilled(60, 0), "NormalSolid")
    ring_curves = [bridge.make_circle((85, 5, 2), 4.0), bridge.make_circle((85, 5, 2), 1.0)]
    _, ring = real_add_geometry(bridge.make_planar_srf(ring_curves)[0], "NormalRing")
    _, wire = real_add_geometry(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(1, 0, 0)), "NormalWire")
    from narwhal3d import kernel
    check(kernel.master_of(obj(solid).Geometry) is not None and kernel.master_of(obj(plate).Geometry) is not None
          and kernel.master_of(obj(slope).Geometry) is None and not kernel.recipe_of(obj(slope).Geometry),
          "Move Normal fixtures: two master-bearing solids and one plain surface")

    with forbid(commands.MoveCmd, "Move"):
        for source in (marker_point, solid):
            # The picked-points row clicks 2 off the slope; the foot there is (20.8, 1, -0.6).
            move_normal(f"Move Normal, {source}, typed distance", source, slope,
                        ["w20.8,1,-0.6", "5"], (3.0, 0.0, 4.0))
            move_normal(f"Move Normal, {source}, negative distance", source, slope,
                        ["w20.8,1,-0.6", "-5"], (-3.0, 0.0, -4.0))
            move_normal(f"Move Normal, {source}, picked points", source, slope,
                        ["w22,1,1", "w21.8,3,2.4"], (1.8, 0.0, 2.4))
            move_normal(f"Move Normal, {source}, top of a trimmed solid", source, plate,
                        ["w42,5,2", "3"], (0.0, 0.0, 3.0))
            move_normal(f"Move Normal, {source}, side of a trimmed solid", source, plate,
                        ["w40,5,1", "3"], (-3.0, 0.0, 0.0))

        ctx.select_by_names([marker_point])
        unchanged("Move Normal in the hole", "Move", lambda: run("Move", "Normal", plate, "w45,5,2"),
                  f"Move: the picked point is not on {plate}")
        unchanged("Move Normal on a curve", "Move", lambda: run("Move", "Normal", wire),
                  "Move: Normal from a curve is not implemented yet")
        unchanged("Move Normal, then Esc", "Move",
                  lambda: [run("Move", "Normal", slope, "w20.8,1,-0.6"), st.cancel()], "Move cancelled")
        # 0.1 inside the ring's hole: off the ring at the default tolerance, on it at 0.2.
        # One flat face, so the nearest face is never ambiguous; its side is not pinned here.
        tolerance, start = model.absolute_tolerance(), corners(marker_point)
        check(tolerance < 0.1, "the document tolerance is below the 0.1 gap", tolerance)
        unchanged("Move Normal just off the edge", "Move", lambda: run("Move", "Normal", ring, "w85,5.9,2"),
                  f"Move: the picked point is not on {ring}")
        model.set_absolute_tolerance(0.2)
        try:
            got = run("Move", "Normal", ring, "w85,5.9,2", "3")
            check(got == "Moved 1 object(s)" and (near(corners(marker_point), start, (0.0, 0.0, 3.0))
                                                  or near(corners(marker_point), start, (0.0, 0.0, -3.0))),
                  "Move Normal within a 0.2 document tolerance", (got, start, corners(marker_point)))
            run("Undo")
        finally:
            model.set_absolute_tolerance(tolerance)
        check(near(corners(marker_point), start, (0.0, 0.0, 0.0)), "the tolerance row was undone")

        # A display failure after the geometry changed rolls everything back.
        def failing_once(real):
            pending = [True]

            def call(*args, **kwargs):
                if pending:
                    pending.clear()
                    raise RuntimeError("display failed")
                return real(*args, **kwargs)
            return call
        for source in (marker_point, solid):
            ctx.select_by_names([source])
            start, exact, info = corners(source), exact_corners(source), ctx.undo._info()
            with patched(bridge, "set_matrix_world", failing_once(bridge.set_matrix_world)):
                got = run("Move", "Normal", slope, "w20.8,1,-0.6", "5")
            now = ctx.undo._info()
            check(got == "Error: RuntimeError('display failed')", f"Move Normal rollback, {source}: reported", got)
            check(near(corners(source), start, (0, 0, 0))
                  and (exact is None or near(exact_corners(source), exact, (0, 0, 0))),
                  f"Move Normal rollback, {source}: geometry and kernel shape restored",
                  (start, corners(source), exact, exact_corners(source)))
            check((now["undo_count"], now["open_record"]) == (info["undo_count"], info["open_record"]),
                  f"Move Normal rollback, {source}: no Undo record", (info, now))
        ctx.select_by_names([])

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
