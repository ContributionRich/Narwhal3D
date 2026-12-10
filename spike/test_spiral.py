"""Spiral command: variable-radius, Flat, options and smooth NURBS geometry."""
import importlib.util
import math
import os
import re
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIB = os.path.join(ROOT, "native", "pure_core", "target",
                   "x86_64-unknown-linux-gnu", "release", "libnarwhal_pure_core.so")
os.environ["NARWHAL_PURE_CORE"] = LIB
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


cplane = load("cplane")
load("bridge")
model = load("model")
load("options")
commands = load("commands")
checks = []


def check(condition, label):
    checks.append((bool(condition), label))


class Ctx:
    def __init__(self, plane=cplane.WORLD_TOP):
        self.model = model.NarwhalModel()
        self.plane = plane
        self.made = []

    def active_cplane(self):
        return self.plane

    def add_geometry(self, geom, base_name, layer_index=None):
        name = "%s_%d" % (base_name, len(self.made) + 1)
        self.model.add_object(geom, name, 0)
        self.made.append((name, geom))
        return name, name

    def note_change(self, _label=None):
        pass

    def selected_objects(self):
        return []

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Geometry
        return None


def says_turns(message, n):
    """True when the message reports exactly n turns ("6.25 turns" is not "5 turns")."""
    return re.search(r"(?<![\d.])%s turns\b" % re.escape(str(n)), message or "") is not None


def swept_turns(curve, samples=2001):
    """Unwrapped angle swept around the Z axis by the curve, in turns, plus the start/end
    radial directions. Measured on the curve itself, not on the command message."""
    t0, t1 = curve.Domain.T0, curve.Domain.T1
    total, prev, first, last = 0.0, None, None, None
    for i in range(samples):
        p = curve.PointAt(t0 + (t1 - t0) * i / (samples - 1))
        ang = math.atan2(p.Y, p.X)
        if prev is not None:
            total += (ang - prev + math.pi) % (2 * math.pi) - math.pi
        prev = ang
        r = math.hypot(p.X, p.Y)
        last = (p.X / r, p.Y / r)
        first = first or last
    return total / (2 * math.pi), first, last


def check_five_turns(curve, sign, label):
    turns, first, last = swept_turns(curve)
    check(abs(turns - 5 * sign) * 2 * math.pi < 1e-3
          and math.hypot(first[0] - last[0], first[1] - last[1]) < 1e-6,
          "%s sweeps exactly 5 turns (%.6f), end radial direction equals the start" % (label, turns))


# MEASURED (research_preview_14 P55): a typed FIRST radius stays locked until Enter (or a
# pick), so each typed first radius below is followed by "".
def run(lines, plane=cplane.WORLD_TOP):
    ctx = Ctx(plane)
    command = commands.SpiralCmd()
    message, done = command.begin(ctx)
    for line in lines:
        if done:
            break
        message, done = command.feed(line, ctx)
    return ctx, command, message, done


ctx, command, message, done = run(["0,0,0", "0,0,4", "1", "", "3"])
curve = ctx.made[0][1] if ctx.made else None
check(done and curve is not None and curve.Degree == 3 and not curve.IsPolyline(),
      "default Spiral creates one smooth cubic NURBS")
check(curve is not None
      and curve.PointAtStart.DistanceTo(commands.r3.Point3d(1, 0, 0)) < 1e-9
      and curve.PointAtEnd.DistanceTo(commands.r3.Point3d(3, 0, 4)) < 1e-8,
      "start/end radii and axis determine the spiral endpoints")
check("radii 1->3" in message and "NURBS deviation" in message,
      "result reports radii and achieved approximation deviation")

ctx, command, message, done = run(
    ["Pitch=2", "0,0,0", "0,0,10", "1", "", "2"])
check(done and says_turns(message, 5),
      "Pitch precedence derives Spiral turn count")
check_five_turns(ctx.made[0][1], 1, "Spiral Pitch=2 on a 10-long axis")

ctx, command, _message, done = run(
    ["Diameter/Radius=Diameter", "0,0,0", "0,0,4", "2", "", "6"])
diameter = ctx.made[0][1] if ctx.made else None
check(done and diameter is not None
      and diameter.PointAtStart.DistanceTo(commands.r3.Point3d(1, 0, 0)) < 1e-9
      and diameter.PointAtEnd.DistanceTo(commands.r3.Point3d(3, 0, 4)) < 1e-8
      and command.steps[2][0] == "First diameter and start point:"
      and command.steps[3][0] == "Second diameter:",
      "Diameter mode applies to both radii and both prompts")

ctx, command, message, done = run(
    ["Flat", "Turns=2", "0,0,0", "0,0,5", "1", "", "4"])
flat = ctx.made[0][1] if ctx.made else None
check(done and flat is not None
      and abs(flat.PointAtStart.Z) < 1e-12 and abs(flat.PointAtEnd.Z) < 1e-12
      and flat.PointAtEnd.DistanceTo(commands.r3.Point3d(4, 0, 0)) < 1e-8
      and "pitch 0" in message,
      "Flat creates a truly planar variable-radius spiral")

ctx, command, _message, done = run(
    ["ReverseTwist", "0,0,0", "0,0,4", "1", "", "3"])
reverse = ctx.made[0][1] if ctx.made else None
check(done and reverse is not None and curve.Points[1].Y > 0.0 and reverse.Points[1].Y < 0.0,
      "ReverseTwist reverses Spiral winding")

ctx, command, _message, done = run(
    ["Vertical", "0,0,0", "4", "1", "", "3"], cplane.WORLD_RIGHT)
vertical = ctx.made[0][1] if ctx.made else None
check(done and vertical is not None
      and vertical.PointAtEnd.DistanceTo(commands.r3.Point3d(4, 3, 0)) < 1e-8,
      "Vertical follows the active Right CPlane normal")

# OURS (#41): Spiral AroundCurve winds a variable-radius rotation-minimizing
# cubic NURBS coil around a selected spine curve, honoring Turns, Pitch, and ReverseTwist.
ctx = Ctx(cplane.WORLD_TOP)
spine_arc = commands.r3.Arc(
    commands.r3.Circle(commands.r3.Point3d(0, 0, 0), 10.0), math.pi
).ToNurbsCurve()
ctx.model.add_object(spine_arc, "SpineArc", 0)
command = commands.SpiralCmd()
command.begin(ctx)
message, done = command.feed("AroundCurve", ctx)
check(not done and "select a spine curve" in (message or "")
      and command.prompt.startswith("Select curve"),
      "Spiral AroundCurve switches to Select curve prompt")
msg_flat, done_flat = command.feed("Flat", ctx)
check(not done_flat and "cannot be combined with AroundCurve" in (msg_flat or ""),
      "Spiral refuses Flat combined with AroundCurve")
for line in ("Turns=4", "SpineArc", "1", "", "3"):
    message, done = command.feed(line, ctx)
around_spiral = ctx.made[0][1] if ctx.made else None
check(done and around_spiral is not None
      and around_spiral.Degree == 3 and not around_spiral.IsPolyline()
      and says_turns(message, 4) and "radii 1->3" in (message or ""),
      "Spiral AroundCurve builds a smooth variable-radius cubic NURBS around a curve")
if around_spiral is not None:
    p_start = around_spiral.PointAtStart
    p_end = around_spiral.PointAtEnd
    r_start = math.hypot(math.hypot(p_start.X, p_start.Y) - 10.0, p_start.Z)
    r_end = math.hypot(math.hypot(p_end.X, p_end.Y) - 10.0, p_end.Z)
    check(abs(r_start - 1.0) < 1e-4 and abs(r_end - 3.0) < 1e-4,
          f"Spiral AroundCurve interpolates radius 1->3 along spine ({r_start:.4f}->{r_end:.4f})")

# Pitch precedence & ReverseTwist on Spiral AroundCurve
ctx_p = Ctx(cplane.WORLD_TOP)
line_spine = commands.r3.LineCurve(
    commands.r3.Point3d(0, 0, 0), commands.r3.Point3d(0, 0, 10)
)
ctx_p.model.add_object(line_spine, "SpineLine", 0)
cmd_p = commands.SpiralCmd()
cmd_p.begin(ctx_p)
for line in ("AroundCurve", "Pitch=2", "ReverseTwist", "SpineLine", "1"):
    msg_p, done_p = cmd_p.feed(line, ctx_p)
# Malformed radial pick after locking a radius must refuse explicitly, not silently swallow.
bad_msg, bad_done = cmd_p.feed("1,notanumber", ctx_p)
check(not bad_done and bad_msg and bad_msg.startswith("Spiral:"),
      f"Spiral AroundCurve refuses malformed radial pick after locked radius ({bad_msg!r})")
for line in ("", "2"):
    msg_p, done_p = cmd_p.feed(line, ctx_p)
rev_spiral = ctx_p.made[0][1] if ctx_p.made else None
check(done_p and rev_spiral is not None and says_turns(msg_p, 5)
      and rev_spiral.Points[1].Y < 0.0,
      "Spiral AroundCurve honors Pitch precedence and ReverseTwist")
check_five_turns(rev_spiral, -1, "Spiral AroundCurve Pitch=2 ReverseTwist")
check("spiral" in commands.COMMANDS
      and isinstance(commands.COMMANDS["spiral"], commands.SpiralCmd),
      "Spiral is registered as a runnable command")

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
