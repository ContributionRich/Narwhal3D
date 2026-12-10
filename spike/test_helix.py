"""Helix command: measured flow/options and smooth NURBS geometry."""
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


def run(lines, plane=cplane.WORLD_TOP):
    ctx = Ctx(plane)
    command = commands.HelixCmd()
    message, done = command.begin(ctx)
    for line in lines:
        if done:
            break
        message, done = command.feed(line, ctx)
    return ctx, command, message, done


ctx, command, message, done = run(["0,0,0", "0,0,10", "2", ""])
curve = ctx.made[0][1] if ctx.made else None
check(done and curve is not None and curve.Degree == 3 and not curve.IsPolyline(),
      "default Helix creates one smooth cubic NURBS")
check(curve is not None and curve.PointAtStart.DistanceTo(
      commands.r3.Point3d(2, 0, 0)) < 1e-9
      and curve.PointAtEnd.DistanceTo(commands.r3.Point3d(2, 0, 10)) < 1e-8,
      "default axis and radius determine exact helix endpoints")
check(says_turns(message, 10) and "NURBS deviation" in message,
      "result reports turns, pitch and achieved approximation deviation")

ctx, command, message, done = run(
    ["Pitch=2", "0,0,0", "0,0,10", "2", ""])
check(done and len(ctx.made) == 1 and says_turns(message, 5),
      "Pitch takes precedence and derives the turn count from axis length")
check_five_turns(ctx.made[0][1], 1, "Helix Pitch=2 on a 10-long axis")

ctx, command, message, done = run(
    ["Diameter/Radius=Diameter", "0,0,0", "0,0,10", "4", ""])
diameter_curve = ctx.made[0][1] if ctx.made else None
check(done and diameter_curve is not None
      and diameter_curve.PointAtStart.DistanceTo(commands.r3.Point3d(2, 0, 0)) < 1e-9
      and "Diameter" in command.steps[2][0] and "Radius" not in command.steps[2][0],
      "Diameter mode uses half the entered value and keeps the prompt truthful")

forward = curve
ctx, command, _message, done = run(
    ["ReverseTwist", "0,0,0", "0,0,10", "2", ""])
reverse = ctx.made[0][1] if ctx.made else None
check(done and reverse is not None
      and forward.Points[1].Y > 0.0 and reverse.Points[1].Y < 0.0,
      "ReverseTwist changes winding direction")

ctx, command, _message, done = run(
    ["Vertical", "0,0,0", "10", "", "2", ""], cplane.WORLD_FRONT)
vertical = ctx.made[0][1] if ctx.made else None
check(done and vertical is not None
      and vertical.PointAtEnd.DistanceTo(commands.r3.Point3d(2, -10, 0)) < 1e-8,
      "Vertical follows the active Front CPlane normal")

# OURS (#41): Helix AroundCurve winds a rotation-minimizing cubic NURBS coil
# around a selected spine curve, honoring Turns, Pitch, Diameter/Radius, and ReverseTwist.
ctx = Ctx(cplane.WORLD_TOP)
spine_arc = commands.r3.Arc(
    commands.r3.Circle(commands.r3.Point3d(0, 0, 0), 10.0), math.pi
).ToNurbsCurve()
ctx.model.add_object(spine_arc, "SpineArc", 0)
command = commands.HelixCmd()
command.begin(ctx)
message, done = command.feed("AroundCurve", ctx)
check(not done and "select a spine curve" in (message or "")
      and command.prompt.startswith("Select curve"),
      "Helix AroundCurve switches to Select curve prompt")
message, done = command.feed("MissingCurve", ctx)
check(not done and "no curve named" in (message or ""),
      "Helix AroundCurve refuses missing curve name explicitly")
for line in ("Turns=4", "SpineArc", "1.5", ""):
    message, done = command.feed(line, ctx)
around_curve = ctx.made[0][1] if ctx.made else None
check(done and around_curve is not None
      and around_curve.Degree == 3 and not around_curve.IsPolyline()
      and says_turns(message, 4) and "NURBS deviation" in (message or ""),
      "Helix AroundCurve builds a smooth cubic NURBS around a curved spine")
if around_curve is not None:
    dom = around_curve.Domain
    max_rad_err = 0.0
    for i in range(65):
        pt = around_curve.PointAt(dom.T0 + (dom.T1 - dom.T0) * i / 64.0)
        rho = math.hypot(pt.X, pt.Y)
        max_rad_err = max(max_rad_err, abs(math.hypot(rho - 10.0, pt.Z) - 1.5))
    check(max_rad_err < 0.02,
          f"Helix AroundCurve maintains constant radius 1.5 around circular spine (err={max_rad_err:.4g})")

# Pitch precedence & ReverseTwist on AroundCurve
ctx_p = Ctx(cplane.WORLD_TOP)
line_spine = commands.r3.LineCurve(
    commands.r3.Point3d(0, 0, 0), commands.r3.Point3d(0, 0, 10)
)
ctx_p.model.add_object(line_spine, "SpineLine", 0)
cmd_p = commands.HelixCmd()
cmd_p.begin(ctx_p)
for line in ("AroundCurve", "Pitch=2", "ReverseTwist", "SpineLine", "2"):
    msg_p, done_p = cmd_p.feed(line, ctx_p)
# Malformed radial pick after locking a radius must refuse explicitly, not silently swallow.
bad_msg, bad_done = cmd_p.feed("1,notanumber", ctx_p)
check(not bad_done and bad_msg and bad_msg.startswith("Helix:"),
      f"Helix AroundCurve refuses malformed radial pick after locked radius ({bad_msg!r})")
msg_p, done_p = cmd_p.feed("", ctx_p)
rev_around = ctx_p.made[0][1] if ctx_p.made else None
check(done_p and rev_around is not None and says_turns(msg_p, 5)
      and rev_around.Points[1].Y < 0.0,
      "Helix AroundCurve honors Pitch precedence and ReverseTwist")
check_five_turns(rev_around, -1, "Helix AroundCurve Pitch=2 ReverseTwist")
check("helix" in commands.COMMANDS and isinstance(commands.COMMANDS["helix"], commands.HelixCmd),
      "Helix is registered as a runnable command")

# MEASURED (research_all_13 #068): Turns 0 is refused with this message and asked again,
# leaving the old value; an axis end ON the start returns silently, nothing made.
ctx = Ctx(cplane.WORLD_TOP)
command = commands.HelixCmd()
command.begin(ctx)
message, done = command.feed("Turns", ctx)
message, done = command.feed("0", ctx)
check(not done and message == "Number must be bigger than or equal to 1.49012e-08"
      and command.pending_option is not None and float(command.opt["Turns"]) == 10.0,
      f"Turns 0 is refused and asked again, the value kept ({message!r})")
message, done = command.feed("4", ctx)
for line in ("0,0,0", "0,0,10", "2", ""):
    message, done = command.feed(line, ctx)
check(done and says_turns(message, 4), f"the re-asked Turns is then used ({message!r})")
# MEASURED (#068 item 2): a typed radius stays on the radius prompt; Enter commits it.
ctx = Ctx(cplane.WORLD_TOP)
command = commands.HelixCmd()
command.begin(ctx)
for line in ("0,0,0", "0,0,10"):
    command.feed(line, ctx)
message, done = command.feed("2", ctx)
check(not done and not ctx.made and command.prompt.startswith("Radius"),
      f"a typed radius keeps the prompt, nothing built yet ({command.prompt!r})")
message, done = command.feed("", ctx)
check(done and ctx.made and ctx.made[0][1].PointAtStart.DistanceTo(
      commands.r3.Point3d(2, 0, 0)) < 1e-9, "the bare Enter commits it: start (2,0,0)")
command = commands.HelixCmd()
command.begin(Ctx(cplane.WORLD_TOP))
command.feed("Vertical", Ctx(cplane.WORLD_TOP))
check(command.prompt.startswith("Start of axis"), "Vertical: Start of axis first")
command.feed("0,0,0", Ctx(cplane.WORLD_TOP))
check(command.prompt.startswith("End of axis"), f"Vertical: then 'End of axis' ({command.prompt!r})")
message, done = command.feed("5", Ctx(cplane.WORLD_TOP))
check(not done and command.prompt.startswith("End of axis"),
      "Vertical: a typed axis length stays on 'End of axis' until Enter (MEASURED #068)")
ctx, command, message, done = run(["0,0,0", "0,0,0"])
check(done and message is None and not ctx.made,
      f"a degenerate axis returns silently, nothing made ({message!r})")


class UndoCtx(commands.NarwhalContext):
    def __init__(self):
        super().__init__(model.NarwhalModel())

    def active_cplane(self):
        return cplane.WORLD_TOP

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        name = self.next_name(base_name)
        object_id, _attrs = self.model.add_object(geom, name, 0)
        return object_id, name

    def rebuild_display(self):
        pass

    def selected_objects(self):
        return []

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Geometry
        return None


undo_ctx = UndoCtx()
for cls, values in ((commands.HelixCmd, ["0,0,0", "0,0,5", "1", ""]),
                    (commands.SpiralCmd, ["0,0,0", "0,0,5", "1", "", "2"])):
    instance = cls()
    instance.begin(undo_ctx)
    for value in values:
        instance.feed(value, undo_ctx)
check(undo_ctx.model.object_count() == 2
      and undo_ctx.undo.undo_names() == ["Spiral", "Helix"],
      "Helix and Spiral each create one correctly named undo record")
check(undo_ctx.undo_last() == "Spiral" and undo_ctx.model.object_count() == 1
      and undo_ctx.undo_last() == "Helix" and undo_ctx.model.object_count() == 0,
      "undo removes each coil command atomically")

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
