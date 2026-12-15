"""Catenary command smooth approximation and explicit output modes."""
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
load("bridge")
load("coil")
native_coil = load("native_coil")
load("catenary")
model = load("model")
load("options")
native_preview = load("native_preview")
preview = load("preview")
commands = load("commands")
checks = []


def check(condition, label):
    checks.append((bool(condition), label))


class Ctx:
    def __init__(self):
        self.model = model.NarwhalModel()
        self.made = []

    def add_geometry(self, geom, base_name, layer_index=None):
        name = "%s_%d" % (base_name, len(self.made) + 1)
        self.model.add_object(geom, name, 0)
        self.made.append((base_name, geom))
        return name, name

    def note_change(self, _label=None):
        pass

    def selected_objects(self):
        return []


def run(lines):
    ctx = Ctx()
    command = commands.CatenaryCmd()
    message, done = command.begin(ctx)
    for line in lines:
        if done:
            break
        message, done = command.feed(line, ctx)
    return ctx, command, message, done


inputs = ["-5,0,0", "5,0,0", "0,-1,0", "0,-2,0"]
native_coil._reset_for_tests()
before_native = native_coil._native_catenary_calls
ctx, command, message, done = run(inputs)
curve = ctx.made[0][1] if ctx.made else None
mid = curve.PointAt((curve.Domain.T0 + curve.Domain.T1)/2) if curve else None
check(done and curve is not None and curve.Degree == 3 and not curve.IsPolyline(),
      "default Catenary creates one smooth cubic NURBS")
check(native_coil._native_catenary_calls == before_native + 1,
      "production Catenary uses the measured-winning Rust planner")
check(curve is not None
      and curve.PointAtStart.DistanceTo(r3.Point3d(-5, 0, 0)) < 1e-12
      and curve.PointAtEnd.DistanceTo(r3.Point3d(5, 0, 0)) < 1e-12
      and mid.DistanceTo(r3.Point3d(0, -2, 0)) < 1e-9,
      "smooth catenary has exact endpoints and analytic midpoint sag")
check("approximate NURBS deviation" in message,
      "result explicitly reports that Catenary is approximate and gives deviation")

ctx, command, _message, done = run(
    ["Output=Polyline", "PointCount=17"] + inputs)
polyline = ctx.made[0][1] if ctx.made else None
check(done and isinstance(polyline, r3.PolylineCurve) and polyline.PointCount == 17,
      "explicit Polyline output uses the requested point count")

ctx, command, _message, done = run(["MarkApex=Yes"] + inputs)
points = [geom for kind, geom in ctx.made if kind == "Point"]
check(done and len(points) == 1
      and points[0].Location.DistanceTo(r3.Point3d(0, -2, 0)) < 1e-12,
      "MarkApex adds the analytic apex point")
ctx, command, message, done = run(
    ["-5,0,0", "5,0,0", "0,-1,0", "1,-2,0"])
check(done and not ctx.made and "midpoint sag" in message,
      "unsupported asymmetric ThroughPoint refuses explicitly")
ctx, command, message, done = run(
    ["Mode=Length", "-5,0,0", "5,0,0", "0,-1,0", "12"])
curve_l = ctx.made[0][1] if ctx.made else None
check(done and curve_l is not None and curve_l.Degree == 3 and not curve_l.IsPolyline()
      and "not implemented yet" not in message and "approximate NURBS deviation" in message,
      "Length mode creates one smooth cubic NURBS and reports deviation")
if curve_l is not None:
    dom = curve_l.Domain
    pts_l = [curve_l.PointAt(dom.T0 + (dom.T1 - dom.T0) * i / 256) for i in range(257)]
    est_len = sum(pts_l[i].DistanceTo(pts_l[i + 1]) for i in range(256))
    check(abs(est_len - 12.0) < 0.01
          and curve_l.PointAtStart.DistanceTo(r3.Point3d(-5, 0, 0)) < 1e-12
          and curve_l.PointAtEnd.DistanceTo(r3.Point3d(5, 0, 0)) < 1e-12,
          "Length mode curve matches requested length and endpoints")
else:
    check(False, "Length mode curve matches requested length and endpoints")

ctx, command, message, done = run(
    ["Mode=Length", "-5,0,0", "5,0,0", "0,-1,0", "10"])
check(done and not ctx.made and "chord length" in message,
      "Length <= chord refuses explicitly")

ctx, command, message, done = run(
    ["Mode=Parameter", "MarkApex=Yes", "-5,0,0", "5,0,0", "0,-1,0", "3"])
curve_p = ctx.made[0][1] if ctx.made else None
expected_sag = 3.0 * (math.cosh(5.0 / 3.0) - 1.0)
mid_p = curve_p.PointAt((curve_p.Domain.T0 + curve_p.Domain.T1) / 2) if curve_p else None
apex_pts_p = [geom for kind, geom in ctx.made if kind == "Point"]
check(done and curve_p is not None and "not implemented yet" not in message
      and "approximate NURBS deviation" in message
      and mid_p.DistanceTo(r3.Point3d(0, -expected_sag, 0)) < 0.01
      and len(apex_pts_p) == 1
      and apex_pts_p[0].Location.DistanceTo(r3.Point3d(0, -expected_sag, 0)) < 1e-9,
      "Parameter mode matches analytic catenary parameter and MarkApex")

ctx, command, message, done = run(
    ["Mode=Parameter", "-5,0,0", "5,0,0", "0,-1,0", "0"])
check(done and not ctx.made and "parameter must be positive" in message,
      "Parameter <= 0 refuses explicitly")

ctx, command, message, done = run(
    ["Mode=Apex", "MarkApex=Yes", "0,0,0", "10,3,0", "5,-5,0", "5,-2,0"])
curve_a = ctx.made[0][1] if ctx.made else None
apex_pts_a = [geom for kind, geom in ctx.made if kind == "Point"]
if curve_a is not None:
    dom_a = curve_a.Domain
    min_y = min(curve_a.PointAt(dom_a.T0 + (dom_a.T1 - dom_a.T0) * i / 256).Y
                for i in range(257))
    check(done and "not implemented yet" not in message
          and "approximate NURBS deviation" in message
          and abs(min_y - (-2.0)) < 0.01
          and len(apex_pts_a) == 1
          and abs(apex_pts_a[0].Location.Y - (-2.0)) < 1e-9,
          "Apex mode builds inclined catenary with requested lowest elevation and MarkApex")
else:
    check(False, "Apex mode builds inclined catenary with requested lowest elevation and MarkApex")

ctx, command, message, done = run(
    ["Mode=Apex", "0,0,0", "10,3,0", "5,-5,0", "5,1,0"])
check(done and not ctx.made and "strictly below both endpoints" in message,
      "unreachable Apex refuses explicitly")
check("catenary" in commands.COMMANDS, "Catenary is registered")
before_preview = native_preview._catenary_native_calls
preview_rows = preview.segments(
    "Catenary", [(-5, 0, 0), (5, 0, 0), (0, -1, 0)], (0, -2, 0),
    commands.cplane.WORLD_TOP, cmd=commands.CatenaryCmd())
check(len(preview_rows) == 1 and len(preview_rows[0]) == 65
      and abs(preview_rows[0][32][1] + 2.0) < 1e-9
      and native_preview._catenary_native_calls == before_preview + 1,
      "live Catenary preview follows the analytic midpoint sag via native Rust")

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks)-failed, len(checks)))
raise SystemExit(1 if failed else 0)
