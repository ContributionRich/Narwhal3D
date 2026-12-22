"""Conic command and exact rational-quadratic geometry."""
import importlib.util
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
native_conic_modes = load("native_conic_modes")
model = load("model")
load("options")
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
        self.made.append(geom)
        return name, name

    def note_change(self, _label=None):
        pass

    def selected_objects(self):
        return []


def run(lines):
    ctx = Ctx()
    command = commands.ConicCmd()
    message, done = command.begin(ctx)
    for line in lines:
        if done:
            break
        message, done = command.feed(line, ctx)
    return ctx, command, message, done


ctx, command, message, done = run(["-1,0,0", "1,0,0", "0,1,0", "0.25"])
curve = ctx.made[0] if ctx.made else None
mid = curve.PointAt((curve.Domain.T0 + curve.Domain.T1) / 2.0) if curve else None
check(done and curve is not None and curve.Degree == 2 and curve.IsRational
      and len(curve.Points) == 3 and not curve.IsPolyline(),
      "typed rho creates one exact rational quadratic conic")
check(mid is not None and abs(mid.X) < 1e-12 and abs(mid.Y - 0.25) < 1e-12,
      "rho is the symmetric midpoint's normalized apex influence")
check(curve.PointAtStart.DistanceTo(r3.Point3d(-1, 0, 0)) < 1e-12
      and curve.PointAtEnd.DistanceTo(r3.Point3d(1, 0, 0)) < 1e-12
      and "exact rational quadratic" in message,
      "conic endpoints are exact and the result reports its representation")

ctx, command, _message, done = run(["-1,0,0", "1,0,0", "0,1,0", "0,0.5,0"])
through = ctx.made[0] if ctx.made else None
check(done and through is not None
      and through.PointAt((through.Domain.T0 + through.Domain.T1) / 2.0).DistanceTo(
          r3.Point3d(0, 0.5, 0)) < 1e-10,
      "picked through-point solves rho and lies exactly on the conic")

ctx, command, _message, done = run(["-1,0,0", "1,0,0", "0,1,0", "-0.32,0.6,0"])
asym = ctx.made[0] if ctx.made else None
asym_t = asym.Domain.T0 + 0.25 * (asym.Domain.T1 - asym.Domain.T0) if asym else 0.0
asym_mid = asym.PointAt((asym.Domain.T0 + asym.Domain.T1) / 2.0) if asym else None
check(done and asym is not None
      and asym.PointAt(asym_t).DistanceTo(r3.Point3d(-0.32, 0.6, 0)) < 1e-10
      and asym_mid is not None and abs(asym_mid.Y - (5.0 / 7.0)) < 1e-10,
      "asymmetric through-point (rho != 0.5) solves exact weight and lies on the conic")

ctx, command, _message, done = run(["Apex", "-1,0,0", "0,1,0", "1,0,0", "0.5"])
check(done and ctx.made and ctx.made[0].PointAtStart.DistanceTo(r3.Point3d(-1, 0, 0)) < 1e-12,
      "Apex option changes pick order without changing geometry semantics")

def run_with_curve(curve, lines):
    ctx = Ctx()
    ctx.model.add_object(curve, "RefCurve", 0)
    command = commands.ConicCmd()
    message, done = command.begin(ctx)
    for line in lines:
        if done:
            break
        message, done = command.feed(line, ctx)
    return ctx, command, message, done


ref_line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 0, 0))
ctx, command, message, done = run_with_curve(
    ref_line, ["Tangent", "0,0,0", "2,2,0", "2,1,0", "0.5"]
)
tan_curve = ctx.made[0] if ctx.made else None
if tan_curve is not None:
    tan_vec = tan_curve.TangentAt(tan_curve.Domain.T0)
    ref_vec = ref_line.TangentAt(ref_line.Domain.T0)
    cross_z = abs(tan_vec.X * ref_vec.Y - tan_vec.Y * ref_vec.X)
    cross_x = abs(tan_vec.Y * ref_vec.Z - tan_vec.Z * ref_vec.Y)
    cross_y = abs(tan_vec.Z * ref_vec.X - tan_vec.X * ref_vec.Z)
    tan_angle = (cross_x * cross_x + cross_y * cross_y + cross_z * cross_z) ** 0.5
else:
    tan_angle = 1.0
check(done and tan_curve is not None and tan_curve.Degree == 2 and tan_curve.IsRational
      and len(tan_curve.Points) == 3 and not tan_curve.IsPolyline()
      and tan_angle < 1e-9 and "exact rational quadratic" in message,
      "Tangent mode creates exact rational quadratic parallel to curve tangent (< 1e-9 rad)")

ctx, command, message, done = run_with_curve(
    ref_line, ["Perpendicular", "0,0,0", "2,2,0", "1,2,0", "0.5"]
)
perp_curve = ctx.made[0] if ctx.made else None
if perp_curve is not None:
    perp_vec = perp_curve.TangentAt(perp_curve.Domain.T0)
    ref_vec = ref_line.TangentAt(ref_line.Domain.T0)
    perp_dot = abs(perp_vec.X * ref_vec.X + perp_vec.Y * ref_vec.Y + perp_vec.Z * ref_vec.Z)
else:
    perp_dot = 1.0
check(done and perp_curve is not None and perp_curve.Degree == 2 and perp_curve.IsRational
      and len(perp_curve.Points) == 3 and not perp_curve.IsPolyline()
      and perp_dot < 1e-9 and "exact rational quadratic" in message,
      "Perpendicular mode creates exact rational quadratic perpendicular to curve tangent (< 1e-9)")

ctx, command, message, done = run(["SubCrv"])
check(not done and not ctx.made and "not implemented yet" in message,
      "SubCrv mode still refuses explicitly")
check("conic" in commands.COMMANDS, "Conic is registered")
preview_rows = preview.segments(
    "Conic", [(-1, 0, 0), (1, 0, 0), (0, 1, 0)], (0, 0.5, 0),
    commands.cplane.WORLD_TOP, cmd=commands.ConicCmd())
check(len(preview_rows) == 2 and len(preview_rows[1]) == 65
      and abs(preview_rows[1][32][1] - 0.5) < 1e-10,
      "live Conic preview follows the cursor-defined rational curve")

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
