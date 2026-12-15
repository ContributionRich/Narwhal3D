"""Hyperbola command exact rational branch construction."""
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
native_conic_modes = load("native_conic_modes")
load("conics")
model = load("model")
undo = load("undo")
load("options")
preview = load("preview")
commands = load("commands")
checks = []


def check(condition, label):
    checks.append((bool(condition), label))


class Ctx:
    def __init__(self):
        self.model = model.NarwhalModel()
        self.undo = undo.UndoStack()
        self.made = []

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        name = "%s_%d" % (base_name, len(self.made) + 1)
        self.model.add_object(geom, name, 0)
        self.made.append((base_name, geom))
        return name, name

    def note_change(self, label=None):
        if self.undo.recording and not self.undo.captured:
            self.undo.capture(self.model.snapshot())

    def selected_objects(self):
        return []


def run(lines):
    ctx = Ctx()
    command = commands.HyperbolaCmd()
    message, done = command.begin(ctx)
    for line in lines:
        if done:
            break
        message, done = command.feed(line, ctx)
    return ctx, command, message, done


# A=3, B=4, focus distance C=5; endpoint (3.75, 3) lies on x²/9-y²/16=1.
ctx, command, message, done = run(["0,0,0", "5,0,0", "3.75,3,0"])
curve = ctx.made[0][1] if ctx.made else None
check(done and curve is not None and curve.Degree == 2 and curve.IsRational
      and len(curve.Points) == 3 and not curve.IsPolyline(),
      "default Center mode creates one exact rational quadratic branch")
# MEASURED (Research13 #71): the reference CAD application's default branch is SYMMETRIC about the axis --
# from the mirrored end, through the vertex, to the picked end.
check(curve is not None
      and curve.PointAtStart.DistanceTo(r3.Point3d(3.75, -3, 0)) < 1e-10
      and curve.PointAtEnd.DistanceTo(r3.Point3d(3.75, 3, 0)) < 1e-10
      and curve.PointAt(0.5).DistanceTo(r3.Point3d(3, 0, 0)) < 1e-10
      and "A=3" in message and "B=4" in message,
      "center/focus/end recover the exact A=3 B=4 hyperbola, symmetric through the vertex")
maximum = 0.0
if curve:
    for index in range(101):
        point = curve.PointAt(curve.Domain.T0 + (curve.Domain.T1 - curve.Domain.T0) * index / 100)
        maximum = max(maximum, abs(point.X * point.X / 9.0 - point.Y * point.Y / 16.0 - 1.0))
check(maximum < 1e-12, "every sampled point satisfies the analytic hyperbola equation")

ctx, command, message, done = run(
    ["BothBranches=Yes", "0,0,0", "5,0,0", "3.75,3,0"])
branches = [geom for kind, geom in ctx.made if kind == "Hyperbola"]
check(done and len(branches) == 2
      and branches[1].PointAt(0.5).DistanceTo(r3.Point3d(-3, 0, 0)) < 1e-10
      and branches[1].PointAtEnd.DistanceTo(r3.Point3d(-3.75, -3, 0)) < 1e-10
      and "2 hyperbola branches" in message,
      "BothBranches creates the centrally reflected exact branch")

ctx, command, _message, done = run(
    ["MarkFoci=Yes", "0,0,0", "5,0,0", "3.75,3,0"])
points = [geom.Location for kind, geom in ctx.made if kind == "Point"]
check(done and len(points) == 2
      and points[0].DistanceTo(r3.Point3d(5, 0, 0)) < 1e-12
      and points[1].DistanceTo(r3.Point3d(-5, 0, 0)) < 1e-12,
      "MarkFoci creates both exact focus points")
# --- Issue #449: FromFoci, FromVertex, FromCoefficient modes ---
Y_ON_CURVE = 3.0 * math.sqrt(3.0)  # x=8 on x^2/16 - y^2/9 = 1 (a=4, b=3, c=5)
END_STR = f"8,{Y_ON_CURVE:.15f},0"
calls_before = native_conic_modes.native_hyperbola_calls()

foci_ctx, _cmd, foci_msg, foci_done = run(["FromFoci", "-5,0,0", "5,0,0", END_STR])
foci_curve = foci_ctx.made[0][1] if foci_ctx.made else None
foci_weights = [foci_curve.Points[i].W for i in range(len(foci_curve.Points))] if foci_curve else []
foci_max_diff = 0.0
if foci_curve:
    f1_pt, f2_pt = r3.Point3d(-5, 0, 0), r3.Point3d(5, 0, 0)
    for idx in range(101):
        t = foci_curve.Domain.T0 + (foci_curve.Domain.T1 - foci_curve.Domain.T0) * idx / 100
        pt = foci_curve.PointAt(t)
        foci_max_diff = max(foci_max_diff, abs(abs(pt.DistanceTo(f1_pt) - pt.DistanceTo(f2_pt)) - 8.0))
check(
    foci_done and foci_curve is not None and foci_curve.Degree == 2 and foci_curve.IsRational
    and len(foci_curve.Points) == 3 and not foci_curve.IsPolyline()
    and any(abs(w - 1.0) > 1e-6 for w in foci_weights)
    and "A=4" in foci_msg and "B=3" in foci_msg
    and foci_max_diff < 1e-9
    and native_conic_modes.native_hyperbola_calls() > calls_before,
    f"FromFoci builds exact rational quadratic (a=4, b=3, c=5) with |d1-d2|=2a < 1e-9 (max={foci_max_diff:.3e})",
)

vert_ctx, _cmd, vert_msg, vert_done = run(["FromVertex", "4,0,0", "5,0,0", END_STR])
vert_curve = vert_ctx.made[0][1] if vert_ctx.made else None
vert_max_err = 0.0
if foci_curve and vert_curve:
    for idx in range(101):
        t = foci_curve.Domain.T0 + (foci_curve.Domain.T1 - foci_curve.Domain.T0) * idx / 100
        vert_max_err = max(vert_max_err, foci_curve.PointAt(t).DistanceTo(vert_curve.PointAt(t)))
check(
    vert_done and vert_curve is not None and vert_curve.Degree == 2 and vert_curve.IsRational
    and not vert_curve.IsPolyline() and "A=4" in vert_msg and "B=3" in vert_msg
    and vert_max_err < 1e-9,
    f"FromVertex matches FromFoci branch within 1e-9 (max={vert_max_err:.3e})",
)

coeff_ctx, _cmd, coeff_msg, coeff_done = run(["FromCoefficient", "A=4", "B=3", "0,0,0", "1,0,0", END_STR])
coeff_curve = coeff_ctx.made[0][1] if coeff_ctx.made else None
coeff_max_err = 0.0
if foci_curve and coeff_curve:
    for idx in range(101):
        t = foci_curve.Domain.T0 + (foci_curve.Domain.T1 - foci_curve.Domain.T0) * idx / 100
        coeff_max_err = max(coeff_max_err, foci_curve.PointAt(t).DistanceTo(coeff_curve.PointAt(t)))
check(
    coeff_done and coeff_curve is not None and coeff_curve.Degree == 2 and coeff_curve.IsRational
    and not coeff_curve.IsPolyline() and "A=4" in coeff_msg and "B=3" in coeff_msg
    and coeff_max_err < 1e-9,
    f"FromCoefficient (A=4, B=3) matches FromFoci branch within 1e-9 (max={coeff_max_err:.3e})",
)

# MarkFoci + BothBranches + single-step Undo in every new mode
for mode_label, inputs in (
    ("FromFoci", ["FromFoci", "MarkFoci=Yes", "BothBranches=Yes", "-5,0,0", "5,0,0", END_STR]),
    ("FromVertex", ["FromVertex", "MarkFoci=Yes", "BothBranches=Yes", "4,0,0", "5,0,0", END_STR]),
    ("FromCoefficient", ["FromCoefficient", "A=4", "B=3", "MarkFoci=Yes", "BothBranches=Yes", "0,0,0", "1,0,0", END_STR]),
):
    m_ctx, _cmd, m_msg, m_done = run(inputs)
    m_branches = [geom for kind, geom in m_ctx.made if kind == "Hyperbola"]
    m_pts = [geom.Location for kind, geom in m_ctx.made if kind == "Point"]
    before_undo_count = len(m_ctx.model.file.Objects)
    undone = m_ctx.undo.undo(m_ctx.model.snapshot(), restore=m_ctx.model.restore)
    after_undo_count = len(m_ctx.model.file.Objects)
    check(
        m_done and len(m_branches) == 2 and len(m_pts) == 2
        and m_branches[1].PointAt(0.5).DistanceTo(r3.Point3d(-4, 0, 0)) < 1e-9
        and m_pts[0].DistanceTo(r3.Point3d(5, 0, 0)) < 1e-9
        and m_pts[1].DistanceTo(r3.Point3d(-5, 0, 0)) < 1e-9
        and before_undo_count == 4 and undone is not None and after_undo_count == 0,
        f"{mode_label}: MarkFoci, BothBranches, and single Undo work cleanly",
    )

# Degenerate inputs refused by name, leaving document unchanged
for label, bad_inputs in (
    ("FromFoci coincident foci", ["FromFoci", "5,0,0", "5,0,0", "8,3,0"]),
    ("FromFoci end on axis", ["FromFoci", "-5,0,0", "5,0,0", "8,0,0"]),
    ("FromVertex end on axis", ["FromVertex", "4,0,0", "5,0,0", "8,0,0"]),
    ("FromVertex non-hyperbolic end", ["FromVertex", "4,0,0", "5,0,0", "8,4,0"]),
    ("FromCoefficient end on axis", ["FromCoefficient", "A=4", "B=3", "0,0,0", "1,0,0", "8,0,0"]),
    ("FromCoefficient non-positive A", ["FromCoefficient", "A=0", "B=3", "0,0,0", "1,0,0", END_STR]),
):
    b_ctx, _cmd, b_msg, b_done = run(bad_inputs)
    check(
        b_done and not b_ctx.made and b_msg is not None and "Hyperbola:" in b_msg,
        f"degenerate {label} refused by name with document unchanged ({b_msg!r})",
    )

check("hyperbola" in commands.COMMANDS, "Hyperbola is registered")
# MEASURED (Research13 #71): the prompts, and an end ON the axis returns silently.
check([p for p, _k in commands.HyperbolaCmd().steps]
      == ["Hyperbola center:", "Hyperbola focus:", "Hyperbola end:"], "The reference CAD application's prompts")
ctx, command, message, done = run(["0,0,0", "5,0,0", "6,0,0"])
check(done and message is None and not ctx.made,
      f"an end on the focus axis returns silently, nothing made ({message!r})")
preview_cmd = commands.HyperbolaCmd()
preview_cmd.opt["ShowAsymptotes"] = True
preview_rows = preview.segments(
    "Hyperbola", [(0, 0, 0), (5, 0, 0)], (3.75, 3, 0),
    commands.cplane.WORLD_TOP, cmd=preview_cmd)
check(len(preview_rows) == 3 and len(preview_rows[0]) == 65
      and abs(preview_rows[0][0][0] - 3.75) < 1e-10
      and abs(preview_rows[0][0][1] + 3.0) < 1e-10
      and abs(preview_rows[0][-1][0] - 3.75) < 1e-10
      and abs(preview_rows[0][-1][1] - 3.0) < 1e-10,
      "live Hyperbola preview follows the exact branch and shows asymptotes")

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
