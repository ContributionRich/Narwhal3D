"""CurveThroughPolyline command fidelity and exact vertex conversion."""
import importlib.util
import math
import os
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location(
        "narwhal3d." + name, os.path.join(ROOT, "narwhal3d", name + ".py"))
    mod = importlib.util.module_from_spec(spec)
    sys.modules["narwhal3d." + name] = mod
    setattr(pkg, name, mod)
    spec.loader.exec_module(mod)
    return mod


load("cplane")
bridge = load("bridge")
interpolate = load("interpolate")
model = load("model")
undo = load("undo")
load("options")
commands = load("commands")
checks = []


def check(condition, label):
    checks.append((bool(condition), label))


VERTICES = [(0.0, 0.0, 0.0), (1.0, 2.0, 0.0),
            (4.0, 3.0, 0.0), (8.0, 0.0, 0.0)]
CLOSED_RING = [
    (0.0, 0.0, 0.0),
    (4.0, 1.0, 0.0),
    (7.0, 5.0, 1.0),
    (3.0, 9.0, 0.0),
    (-2.0, 6.0, 2.0),
    (-3.0, 2.0, 0.0),
]


class Ctx:
    def __init__(self, source_vertices=VERTICES, extra=None):
        self.model = model.NarwhalModel()
        self.undo = undo.UndoStack()
        self.model.add_object(r3.PolylineCurve([r3.Point3d(*p) for p in source_vertices]),
                              "Source", 0)
        for name, verts in (extra or []):
            self.model.add_object(r3.PolylineCurve([r3.Point3d(*p) for p in verts]),
                                  name, 0)
        self.made = []

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, _label=None):
        return self.undo.capture(self.model.snapshot())

    def undo_last(self):
        record = self.undo.undo(self.model.snapshot())
        if record is None:
            return None
        self.model.restore(record.before)
        return record.name

    def redo_last(self):
        record = self.undo.redo(self.model.snapshot())
        if record is None:
            return None
        self.model.restore(record.after)
        return record.name

    def names(self):
        return [obj.Attributes.Name for obj in self.model.file.Objects]

    def geom_by_name(self, name):
        item = self.model.file.Objects.FindId(self.model.object_id_by_name(name))
        return item.Geometry if item is not None else None

    def object_by_name(self, _name):
        return None

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        name = "%s_%d" % (base_name, len(self.made) + 1)
        self.model.add_object(geom, name, 0)
        self.made.append(geom)
        return name, name


ctx = Ctx()
command = commands.CurveThroughPolylineCmd()
command.args = [["Source"]]
message, done = command.execute(ctx)
curve = ctx.made[0] if ctx.made else None
controls = [(curve.Points[i].X, curve.Points[i].Y, curve.Points[i].Z)
            for i in range(len(curve.Points))] if curve else []
check(done and controls == VERTICES and "Created 1 curve" in message,
      "default ControlPoint curve controls match every polyline vertex")

ctx = Ctx()
command = commands.CurveThroughPolylineCmd()
command.args = [["Source"]]
command.opt["CurveType"] = "Interpolated"
command.opt["Knots"] = "Chord"
message, done = command.execute(ctx)
curve = ctx.made[0] if ctx.made else None
params = interpolate.parameters(VERTICES, "Chord")
domain = curve.Domain if curve else None
errors = [curve.PointAt(domain.T0 + value * (domain.T1 - domain.T0)).DistanceTo(r3.Point3d(*point))
          for value, point in zip(params, VERTICES)] if curve else [math.inf]
check(done and max(errors) < 1e-9,
      "Interpolated curve passes through every source vertex")

ctx = Ctx()
command = commands.CurveThroughPolylineCmd()
command.args = [["Source"]]
command.opt["DeleteInput"] = True
message, done = command.execute(ctx)
check(done and ctx.model.object_id_by_name("Source") is None
      and ctx.model.object_count() == 1,
      "DeleteInput removes the source only after successful conversion")

ctx = Ctx()
command = commands.CurveThroughPolylineCmd()
command.args = [["Source"]]
command.opt["Degree"] = 2
command.execute(ctx)
check(ctx.made and ctx.made[0].Degree == 2,
      "Degree controls the supported output degree")

subcrv_vertices = [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0)]
for delete_source in (False, True):
    ctx = Ctx(source_vertices=subcrv_vertices)
    source_id = ctx.model.object_id_by_name("Source")
    command = commands.CurveThroughPolylineCmd()
    command.opt["DeleteInput"] = delete_source
    for line in ("SubCrv", "Source", "5,0,0", "10,5,0"):
        message, done = command.feed(line, ctx)
        if done:
            break
    ends = bridge.curve_ends(ctx.made[0]) if ctx.made else None
    check(done and len(ctx.made) == 1 and ends is not None
          and math.dist(ends[0], (5, 0, 0)) < 1e-9
          and math.dist(ends[1], (10, 5, 0)) < 1e-9,
          f"SubCrv uses only the picked span (DeleteInput={delete_source}): {message}")
    if delete_source:
        check(ctx.model.object_id_by_name("Source") is None
              and ctx.undo_last() == "CurveThroughPolyline"
              and ctx.model.object_id_by_name("Source") == source_id
              and ctx.model.object_count() == 1,
              "SubCrv DeleteInput and curve creation share one Undo step")
    else:
        check(ctx.model.object_id_by_name("Source") == source_id
              and bridge._polyline_vertices(ctx.geom_by_name("Source")) == subcrv_vertices,
              "SubCrv retains the original source polyline")
check("curvethroughpolyline" in commands.COMMANDS,
      "CurveThroughPolyline is registered")

# The production polyline route must ask the compiled Rust helper, rather than
# reproducing endpoint-distance policy in Python. Wrap only the ABI call to
# observe operations; every result still comes from the real native library.
from unittest.mock import patch
helper_operations = []
real_helper = interpolate._native.helper


def observed_helper(operation, *args, **kwargs):
    helper_operations.append(operation)
    return real_helper(operation, *args, **kwargs)


for vertices in (VERTICES, CLOSED_RING + [CLOSED_RING[0]]):
    ctx = Ctx(vertices)
    command = commands.CurveThroughPolylineCmd()
    command.args = [["Source"]]
    command.opt["CurveType"] = "Interpolated"
    helper_operations.clear()
    with patch.object(interpolate._native, "helper", observed_helper):
        command.execute(ctx)
    check(11 in helper_operations and len(ctx.made) == 1,
          "production open/closed polyline conversion uses the native normalizer")

# The helper transport admits one repeated endpoint beyond the periodic solver's
# 2048 distinct-point limit; this was already accepted by the Python normalizer.
max_points = [(float(i), float(i % 7), 0.) for i in range(2048)]
normalized, was_closed = interpolate.normalize_closed_polyline(max_points + [max_points[0]])
check(was_closed and normalized == max_points,
      "native normalizer preserves 2048 distinct points plus closing endpoint")
for sentinel in (1.5, -1., 100.):
    with patch.object(interpolate._native, "helper", return_value=[sentinel]):
        try:
            interpolate.normalize_closed_polyline(VERTICES)
        except RuntimeError:
            rejected = True
        else:
            rejected = False
    check(rejected, "invalid native normalization framing refuses without numeric fallback")

# --- Issue #195: closed interpolated cubic polyline handling ----------------

closed_vertices = CLOSED_RING + [CLOSED_RING[0]]
for style in interpolate.KNOT_STYLES:
    ctx = Ctx(closed_vertices)
    command = commands.CurveThroughPolylineCmd()
    command.args = [["Source"]]
    command.opt["CurveType"] = "Interpolated"
    command.opt["Knots"] = style
    message, done = command.execute(ctx)
    curve = ctx.made[0] if ctx.made else None
    domain = curve.Domain if curve else None
    params = interpolate.closed_parameters(CLOSED_RING, style)
    errors = [
        curve.PointAt(domain.T0 + value * (domain.T1 - domain.T0)).DistanceTo(r3.Point3d(*point))
        for value, point in zip(params, CLOSED_RING)
    ] if curve else [math.inf]
    seam_gap = curve.PointAtStart.DistanceTo(curve.PointAtEnd) if curve else math.inf
    deriv_err = math.inf
    if curve:
        d0 = curve.DerivativeAt(domain.T0, 2)
        d1 = curve.DerivativeAt(domain.T1, 2)
        deriv_err = max(
            d0[order].DistanceTo(d1[order])
            / max(1.0, math.sqrt(d0[order].X ** 2 + d0[order].Y ** 2 + d0[order].Z ** 2))
            for order in (1, 2)
        )
    check(
        done and curve is not None and curve.IsValid and curve.IsClosed and curve.IsPeriodic
        and curve.Degree == 3 and "Created 1 curve" in message
        and max(errors) < 1e-9 and seam_gap < 1e-12 and deriv_err < 1e-7,
        f"closed Interpolated cubic ({style}) passes through vertices with C2 seam",
    )

near_closed = CLOSED_RING + [(CLOSED_RING[0][0] + 5e-13, CLOSED_RING[0][1], CLOSED_RING[0][2])]
normalized_curve = bridge.make_interpolated_curve(near_closed, degree=3, style="Chord", closed=True)
check(
    normalized_curve is not None and normalized_curve.IsValid
    and normalized_curve.IsClosed and normalized_curve.IsPeriodic
    and normalized_curve.Degree == 3,
    "make_interpolated_curve(closed=True) normalizes repeated closing endpoint",
)

for bad_degree in (1, 2, 5):
    ctx = Ctx(closed_vertices)
    command = commands.CurveThroughPolylineCmd()
    command.args = [["Source"]]
    command.opt["CurveType"] = "Interpolated"
    command.opt["Degree"] = bad_degree
    message, done = command.execute(ctx)
    check(
        done and "not implemented yet" in message and not ctx.made and ctx.undo_last() is None,
        f"closed Interpolated degree {bad_degree} refuses explicitly with no undo record",
    )

for label, bad_verts, expected_text in (
    ("two distinct vertices closed", [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (0.0, 0.0, 0.0)], "at least 3"),
    ("coincident interior vertices", [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (2.0, 0.0, 0.0), (0.0, 2.0, 0.0), (0.0, 0.0, 0.0)], "coincident"),
):
    ctx = Ctx(bad_verts)
    command = commands.CurveThroughPolylineCmd()
    command.args = [["Source"]]
    command.opt["CurveType"] = "Interpolated"
    command.opt["DeleteInput"] = True
    message, done = command.execute(ctx)
    check(
        done and expected_text in message and not ctx.made
        and ctx.model.object_id_by_name("Source") is not None
        and ctx.undo_last() is None,
        f"invalid closed polyline ({label}) refuses without deleting input or recording undo",
    )

ctx = Ctx(closed_vertices, extra=[("Second", [(0.0, 0.0, 0.0), (5.0, 0.0, 0.0), (5.0, 5.0, 0.0), (0.0, 0.0, 0.0)])])
command = commands.CurveThroughPolylineCmd()
command.args = [["Source", "Second"]]
command.opt["CurveType"] = "Interpolated"
command.opt["DeleteInput"] = True
message, done = command.execute(ctx)
check(
    done and len(ctx.made) == 2 and ctx.model.object_count() == 2
    and ctx.model.object_id_by_name("Source") is None
    and ctx.model.object_id_by_name("Second") is None
    and ctx.undo_last() == "CurveThroughPolyline"
    and ctx.undo_last() is None
    and set(ctx.names()) == {"Source", "Second"}
    and ctx.redo_last() == "CurveThroughPolyline"
    and ctx.model.object_count() == 2
    and ctx.model.object_id_by_name("Source") is None
    and ctx.model.object_id_by_name("Second") is None,
    "DeleteInput + multiple curves use one Undo/Redo step",
)


class FailingPublishCtx(Ctx):
    def __init__(self, fail_on_call=1, extra=None):
        super().__init__(closed_vertices, extra=extra)
        self.fail_on_call = fail_on_call
        self.calls = 0

    def add_geometry(self, geom, base_name, layer_index=None):
        self.calls += 1
        if self.calls == self.fail_on_call:
            raise RuntimeError("simulated publication failure")
        return super().add_geometry(geom, base_name, layer_index)


ctx = FailingPublishCtx(fail_on_call=1)
command = commands.CurveThroughPolylineCmd()
command.args = [["Source"]]
command.opt["CurveType"] = "Interpolated"
command.opt["DeleteInput"] = True
raised = False
try:
    command.execute(ctx)
except RuntimeError:
    raised = True
check(
    raised and ctx.model.object_id_by_name("Source") is not None
    and ctx.model.object_count() == 1 and ctx.undo_last() is None,
    "DeleteInput keeps source polyline when first publication fails",
)

second_verts = [(0.0, 0.0, 0.0), (5.0, 0.0, 0.0), (5.0, 5.0, 0.0), (0.0, 0.0, 0.0)]
ctx = FailingPublishCtx(fail_on_call=2, extra=[("Second", second_verts)])
command = commands.CurveThroughPolylineCmd()
command.args = [["Source", "Second"]]
command.opt["CurveType"] = "Interpolated"
command.opt["DeleteInput"] = True
raised = False
try:
    command.execute(ctx)
except RuntimeError:
    raised = True
check(
    raised and set(ctx.names()) == {"Source", "Second"}
    and ctx.model.object_count() == 2 and ctx.undo_last() is None,
    "DeleteInput rolls back first output and keeps sources when second publication fails",
)


class FailingDeleteCtx(Ctx):
    def __init__(self, fail_on_delete=2):
        super().__init__(closed_vertices, extra=[("Second", second_verts)])
        self.fail_on_delete = fail_on_delete
        self.delete_calls = 0
        orig_remove = self.model.remove_object

        def guarded_remove(oid):
            self.delete_calls += 1
            if self.delete_calls == self.fail_on_delete:
                raise RuntimeError("simulated delete failure")
            return orig_remove(oid)

        self.model.remove_object = guarded_remove


ctx = FailingDeleteCtx(fail_on_delete=2)
command = commands.CurveThroughPolylineCmd()
command.args = [["Source", "Second"]]
command.opt["CurveType"] = "Interpolated"
command.opt["DeleteInput"] = True
raised = False
try:
    command._recorded(ctx, lambda: command.execute(ctx))
except RuntimeError:
    raised = True
check(
    raised and set(ctx.names()) == {"Source", "Second"}
    and ctx.model.object_count() == 2 and ctx.undo_last() is None,
    "Command._recorded rolls back outputs and deleted sources when second deletion fails",
)

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
