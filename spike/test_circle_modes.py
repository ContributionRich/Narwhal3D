"""Verification suite for Circle AroundCurve, FitPoints, and Orientation (#35).

Exercises:
1. Required Rust C ABI bindings in `narwhal3d/native_circle_modes.py` (parity,
   orthonormality, tilted 3D least-squares fits, explicit error refusals, and
   missing-library refusal without Python fallback).
2. Pure preview geometry in `narwhal3d/preview.py` for AroundCurve and Orientation.
3. Full `CircleCmd` command-bar execution, exact rational NURBS circles, mesh
   vertex refusal, and single-Undo boundaries when `rhino3dm` is available.

Run on Linux/Blender:
    tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_circle_modes.py
Run DLL + preview checks on Windows host (with built narwhal_pure_core.dll):
    NARWHAL_PURE_CORE=native/pure_core/target/release/narwhal_pure_core.dll python spike/test_circle_modes.py
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
native_cm = _load("narwhal3d.native_circle_modes", "narwhal3d/native_circle_modes.py")
_load("narwhal3d.native_preview", "narwhal3d/native_preview.py")
preview = _load("narwhal3d.preview", "narwhal3d/preview.py")

checks = 0
failures: list[str] = []


def check(cond: bool, label: str) -> None:
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def dot3(a, b) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def cross3(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def norm3(a) -> float:
    return math.sqrt(dot3(a, a))


def near3(a, b, tol: float = 1e-9) -> bool:
    return a is not None and b is not None and math.dist(a, b) <= tol


def is_orthonormal_right_handed(frame, expected_z, tol: float = 1e-11) -> bool:
    ez_len = norm3(expected_z)
    ez = tuple(c / ez_len for c in expected_z)
    return (
        abs(norm3(frame.xaxis) - 1.0) < tol
        and abs(norm3(frame.yaxis) - 1.0) < tol
        and abs(norm3(frame.zaxis) - 1.0) < tol
        and abs(dot3(frame.xaxis, frame.yaxis)) < tol
        and abs(dot3(frame.xaxis, frame.zaxis)) < tol
        and abs(dot3(frame.yaxis, frame.zaxis)) < tol
        and near3(cross3(frame.xaxis, frame.yaxis), frame.zaxis, tol)
        and near3(frame.zaxis, ez, tol)
    )


# ---------------------------------------------------------------- 1. Native Rust DLL solvers
print("-- 1. Native Rust circle_modes DLL solvers --")

f_gen = native_cm.around_curve_frame((1.0, 2.0, 3.0), (3.0, 4.0, 0.0))
check(
    near3(f_gen.center, (1.0, 2.0, 3.0)) and is_orthonormal_right_handed(f_gen, (3.0, 4.0, 0.0)),
    "around_curve_frame builds right-handed orthonormal frame perpendicular to general tangent",
)

f_up = native_cm.around_curve_frame((0.0, 0.0, 5.0), (0.0, 0.0, 2.0))
check(
    is_orthonormal_right_handed(f_up, (0.0, 0.0, 1.0)),
    "around_curve_frame stabilizes tangent parallel to World +Z",
)

f_down = native_cm.around_curve_frame((0.0, 0.0, -5.0), (0.0, 0.0, -3.0))
check(
    is_orthonormal_right_handed(f_down, (0.0, 0.0, -1.0)),
    "around_curve_frame stabilizes tangent parallel to World -Z",
)

for bad_label, fn_call in (
    ("zero tangent", lambda: native_cm.around_curve_frame((0, 0, 0), (0, 0, 0))),
    ("NaN center", lambda: native_cm.around_curve_frame((math.nan, 0, 0), (1, 0, 0))),
    ("Inf tangent", lambda: native_cm.around_curve_frame((0, 0, 0), (math.inf, 0, 0))),
):
    try:
        fn_call()
        check(False, f"around_curve_frame refuses {bad_label}")
    except native_cm.CircleModesInputError:
        check(True, f"around_curve_frame refuses {bad_label}")

f_or = native_cm.orientation_frame((1.0, -2.0, 3.0), (1.0, 2.0, 6.0))
check(
    near3(f_or.center, (1.0, -2.0, 3.0)) and is_orthonormal_right_handed(f_or, (0.0, 4.0, 3.0)),
    "orientation_frame builds right-handed frame with normal (normal_point - center)",
)

try:
    native_cm.orientation_frame((1.0, 2.0, 3.0), (1.0, 2.0, 3.0))
    check(False, "orientation_frame refuses coincident center and normal point")
except native_cm.CircleModesInputError:
    check(True, "orientation_frame refuses coincident center and normal point")

# FitPoints: exact XY circle of radius 5 at origin
fit_xy = native_cm.fit_points([(5, 0, 0), (0, 5, 0), (-5, 0, 0), (0, -5, 0)])
check(
    near3(fit_xy.center, (0.0, 0.0, 0.0), 1e-11)
    and abs(fit_xy.radius - 5.0) < 1e-11
    and fit_xy.max_deviation < 1e-11
    and abs(abs(fit_xy.zaxis[2]) - 1.0) < 1e-11,
    "fit_points on 4 points of R5 origin circle returns exact center, radius, and zero deviation",
)

# FitPoints: tilted 3D circle
c0, r0 = (1.0, 2.0, 3.0), 4.0
u0, v0 = (1.0, 0.0, 0.0), (0.0, 0.6, 0.8)
tilted_pts = [
    tuple(c0[k] + r0 * (math.cos(t) * u0[k] + math.sin(t) * v0[k]) for k in range(3))
    for t in (0.15, 1.05, 2.1, 3.3, 4.4, 5.5)
]
fit_3d = native_cm.fit_points(tilted_pts)
check(
    near3(fit_3d.center, c0, 1e-10)
    and abs(fit_3d.radius - r0) < 1e-10
    and fit_3d.max_deviation < 1e-10
    and abs(abs(dot3(fit_3d.zaxis, cross3(u0, v0))) - 1.0) < 1e-10,
    "fit_points recovers tilted 3D circle center, radius, plane normal, and deviation",
)

# FitPoints: noisy circle reports accurate max_deviation
noisy_pts = [
    ((10.0 + (0.1 if k % 2 == 0 else -0.1)) * math.cos(2.0 * math.pi * k / 8.0),
     (10.0 + (0.1 if k % 2 == 0 else -0.1)) * math.sin(2.0 * math.pi * k / 8.0),
     0.0)
    for k in range(8)
]
fit_noisy = native_cm.fit_points(noisy_pts)
check(
    near3(fit_noisy.center, (0.0, 0.0, 0.0), 1e-9)
    and abs(fit_noisy.radius - 10.0) < 1e-9
    and abs(fit_noisy.max_deviation - 0.1) < 1e-9,
    f"fit_points on noisy circle reports max_deviation=0.1 (got {fit_noisy.max_deviation:.6g})",
)

for bad_label, bad_pts in (
    ("< 3 points", [(0, 0, 0), (1, 0, 0)]),
    ("collinear points", [(0, 0, 0), (1, 1, 1), (2, 2, 2)]),
    ("coincident points", [(3, 3, 3), (3, 3, 3), (3, 3, 3)]),
    ("non-finite point", [(0, 0, 0), (1, 0, 0), (0, math.nan, 0)]),
):
    try:
        native_cm.fit_points(bad_pts)
        check(False, f"fit_points refuses {bad_label}")
    except native_cm.CircleModesInputError:
        check(True, f"fit_points refuses {bad_label}")

# Verify no silent Python fallback when NARWHAL_PURE_CORE points to a missing library
prev_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core_library.dll")
    try:
        native_cm.around_curve_frame((0, 0, 0), (1, 0, 0))
        check(False, "missing native library raises NativeCircleModesError without fallback")
    except native_cm.NativeCircleModesError:
        check(True, "missing native library raises NativeCircleModesError without fallback")
finally:
    if prev_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = prev_env


# ---------------------------------------------------------------- 2. Preview checks (pure)
print("\n-- 2. Preview checks for Orientation and AroundCurve --")
fake_orient_cmd = types.SimpleNamespace(_orientation_circle=True)
segs_axis = preview.segments("circle", [(1.0, 2.0, 3.0)], (1.0, 5.0, 7.0), cplane.WORLD_TOP, cmd=fake_orient_cmd)
check(
    segs_axis == [[(1.0, 2.0, 3.0), (1.0, 5.0, 7.0)]],
    "Orientation preview at normal step draws guide segment from center to cursor",
)

segs_orient = preview.segments(
    "circle", [(1.0, 2.0, 3.0), (1.0, 5.0, 7.0)], (5.0, 2.0, 3.0), cplane.WORLD_TOP, cmd=fake_orient_cmd
)
expected_orient_n = (0.0, 0.6, 0.8)
check(
    len(segs_orient) == 2
    and len(segs_orient[0]) > 16
    and all(
        abs(math.dist(p, (1.0, 2.0, 3.0)) - 4.0) < 1e-9
        and abs(dot3(tuple(p[k] - (1.0, 2.0, 3.0)[k] for k in range(3)), expected_orient_n)) < 1e-9
        for p in segs_orient[0]
    ),
    "Orientation preview ring lies in Rust-solved plane with exact radius",
)

ac_frame = native_cm.around_curve_frame((4.0, 0.0, 0.0), (1.0, 0.0, 0.0))
fake_ac_cmd = types.SimpleNamespace(
    _around_curve=True,
    _around_curve_frame=ac_frame,
    size_mode="diameter",
    radius_from=lambda value, mode: value / 2.0 if mode == "diameter" else value,
)
segs_ac = preview.segments(
    "circle", ["Line_1", (4.0, 3.0, 0.0)], (4.0, 5.0, 0.0), cplane.WORLD_TOP, cmd=fake_ac_cmd
)
check(
    len(segs_ac) == 2
    and len(segs_ac[0]) > 16
    and all(
        abs(math.dist(p, (4.0, 0.0, 0.0)) - 2.5) < 1e-9 and abs(p[0] - 4.0) < 1e-9
        for p in segs_ac[0]
    ),
    "AroundCurve preview ring applies size_mode conversion (Diameter=5 -> R2.5) perpendicular to tangent",
)


# ---------------------------------------------------------------- 3. Full CircleCmd tests (rhino3dm)
try:
    import rhino3dm as r3
except ModuleNotFoundError:
    r3 = None

if r3 is None:
    print("\n-- 3. Full CircleCmd tests skipped (rhino3dm unavailable on this host) --")
else:
    print("\n-- 3. Full CircleCmd tests (AroundCurve, FitPoints, Orientation, Undo) --")
    bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
    model = _load("narwhal3d.model", "narwhal3d/model.py")
    _load("narwhal3d.options", "narwhal3d/options.py")
    commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

    class UndoTrackingCtx:
        def __init__(self, plane=None):
            self.model = model.NarwhalModel()
            self.plane = plane
            self.n = 0
            self.undo_begins = 0
            self.undo_ends = 0

        def begin_undo(self, _name):
            self.undo_begins += 1

        def end_undo(self):
            self.undo_ends += 1

        def add_geometry(self, geom, base_name, layer_index=None):
            self.n += 1
            nm = f"{base_name}_{self.n}"
            self.model.add_object(geom, nm, 0)
            return nm, nm

        def active_cplane(self):
            return self.plane

        def selected_objects(self):
            return []

        def note_change(self, label=None):
            pass

        def geoms(self):
            return [o.Geometry for o in self.model.file.Objects]

        def geom_by_name(self, name):
            for o in self.model.file.Objects:
                if (o.Attributes.Name or "").lower() == name.lower():
                    return o.Geometry
            return None

    def arc_of(crv):
        a = crv.TryGetArc() if crv is not None else None
        return a if a is not None and a.IsValid else None

    def true_arc(crv):
        nc = crv.ToNurbsCurve() if crv is not None else None
        return nc is not None and nc.Degree == 2 and nc.IsRational

    # 3a. AroundCurve on a curved arc (non-linear curve) + Diameter option + single Undo
    ctx = UndoTrackingCtx()
    arc_curve = r3.NurbsCurve.CreateFromArc(
        r3.Arc(r3.Point3d(10.0, 0.0, 0.0), r3.Point3d(0.0, 10.0, 0.0), r3.Point3d(-10.0, 0.0, 0.0))
    )
    ctx.add_geometry(arc_curve, "ArcRail")
    cmd = type(commands.COMMANDS["circle"])()
    cmd.begin(ctx)
    for line in ("AroundCurve", "Diameter", "ArcRail_1", "0,12,0", "6"):
        msg, done = cmd.feed(line, ctx)
    g = ctx.geoms()[-1] if len(ctx.geoms()) == 2 else None
    a = arc_of(g)
    # Closest point on radius-10 XY semicircle to (0,12,0) is (0,10,0), tangent is (-1,0,0).
    check(
        done
        and a is not None
        and a.IsCircle
        and true_arc(g)
        and near3((a.Center.X, a.Center.Y, a.Center.Z), (0.0, 10.0, 0.0), 1e-9)
        and abs(a.Radius - 3.0) < 1e-9
        and abs(abs(a.Plane.ZAxis.X) - 1.0) < 1e-9
        and abs(a.Plane.ZAxis.Y) < 1e-9
        and abs(a.Plane.ZAxis.Z) < 1e-9,
        f"CircleCmd AroundCurve on curved arc with Diameter=6 -> R3 at (0,10,0) ({msg!r})",
    )
    check(
        ctx.undo_begins == ctx.undo_ends and ctx.undo_begins >= 1,
        "CircleCmd AroundCurve balances undo boundaries cleanly",
    )

    # 3b. FitPoints on tilted 3D point objects + curve control points + typed coordinates
    ctx2 = UndoTrackingCtx()
    names2 = []
    for p in tilted_pts:
        _, nm = ctx2.add_geometry(r3.Point(r3.Point3d(*p)), "Pt")
        names2.append(nm)
    cmd2 = type(commands.COMMANDS["circle"])()
    cmd2.begin(ctx2)
    msg_fp_enter, done_fp_enter = cmd2.feed("FitPoints", ctx2)
    check(
        not done_fp_enter
        and cmd2.steps[0][0] == "Select points to build a circle from:"
        and "all its control points" in (msg_fp_enter or ""),
        f"CircleCmd FitPoints uses measured prompt and documents OURS control-point extension ({msg_fp_enter!r})",
    )
    for line in names2 + [""]:
        msg2, done2 = cmd2.feed(line, ctx2)
    g2 = ctx2.geoms()[-1] if len(ctx2.geoms()) == len(tilted_pts) + 1 else None
    a2 = arc_of(g2)
    check(
        done2
        and a2 is not None
        and a2.IsCircle
        and true_arc(g2)
        and near3((a2.Center.X, a2.Center.Y, a2.Center.Z), c0, 1e-9)
        and abs(a2.Radius - r0) < 1e-9
        and "max deviation" in (msg2 or ""),
        f"CircleCmd FitPoints on tilted 3D points -> exact circle ({msg2!r})",
    )

    # 3c. FitPoints via typed coordinates
    ctx3 = UndoTrackingCtx()
    cmd3 = type(commands.COMMANDS["circle"])()
    cmd3.begin(ctx3)
    for line in ("FitPoints", "5,0,0", "0,5,0", "-5,0,0", "0,-5,0", ""):
        msg3, done3 = cmd3.feed(line, ctx3)
    g3 = ctx3.geoms()[0] if len(ctx3.geoms()) == 1 else None
    a3 = arc_of(g3)
    check(
        done3
        and a3 is not None
        and a3.IsCircle
        and near3((a3.Center.X, a3.Center.Y, a3.Center.Z), (0, 0, 0), 1e-9)
        and abs(a3.Radius - 5.0) < 1e-9,
        f"CircleCmd FitPoints accepts typed coordinates ({msg3!r})",
    )

    # 3d. Orientation at the Radius prompt (after picking center) with Circumference option
    ctx4 = UndoTrackingCtx()
    cmd4 = type(commands.COMMANDS["circle"])()
    cmd4.begin(ctx4)
    cmd4.feed("1,2,3", ctx4)
    msg4_mode, done4_mode = cmd4.feed("Orientation", ctx4)
    check(
        not done4_mode
        and "Orientation mode" in (msg4_mode or "")
        and cmd4.prompt.startswith("Perpendicular direction"),
        f"CircleCmd Orientation at Radius prompt advances to Perpendicular direction ({msg4_mode!r})",
    )
    for line in ("1,5,7", f"Circumference={2 * math.pi * 4.0:.12f}"):
        msg4, done4 = cmd4.feed(line, ctx4)
    g4 = ctx4.geoms()[0] if len(ctx4.geoms()) == 1 else None
    a4 = arc_of(g4)
    check(
        done4
        and a4 is not None
        and a4.IsCircle
        and true_arc(g4)
        and near3((a4.Center.X, a4.Center.Y, a4.Center.Z), (1, 2, 3), 1e-9)
        and abs(a4.Radius - 4.0) < 1e-9
        and abs(abs(a4.Plane.ZAxis.Y) - 0.6) < 1e-9
        and abs(abs(a4.Plane.ZAxis.Z) - 0.8) < 1e-9,
        f"CircleCmd Orientation with Circumference -> exact oriented circle ({msg4!r})",
    )

    # 3e. Switching modes before first point clears stale mode flags; parked size transfers cleanly
    ctx_sw = UndoTrackingCtx()
    cmd_sw = type(commands.COMMANDS["circle"])()
    cmd_sw.begin(ctx_sw)
    for line in ("AroundCurve", "2Point", "0,0,0", "4,0,0"):
        msg_sw, done_sw = cmd_sw.feed(line, ctx_sw)
    g_sw = ctx_sw.geoms()[0] if len(ctx_sw.geoms()) == 1 else None
    a_sw = arc_of(g_sw)
    check(
        done_sw
        and a_sw is not None
        and near3((a_sw.Center.X, a_sw.Center.Y, a_sw.Center.Z), (2.0, 0.0, 0.0), 1e-9)
        and abs(a_sw.Radius - 2.0) < 1e-9,
        f"CircleCmd AroundCurve -> 2Point mode switch resets stale state ({msg_sw!r})",
    )

    ctx_pk = UndoTrackingCtx()
    cmd_pk = type(commands.COMMANDS["circle"])()
    cmd_pk.begin(ctx_pk)
    for line in ("0,0,0", "Orientation", f"Circumference={2 * math.pi * 3.0:.12f}", "0,0,5"):
        msg_pk, done_pk = cmd_pk.feed(line, ctx_pk)
    g_pk = ctx_pk.geoms()[0] if len(ctx_pk.geoms()) == 1 else None
    a_pk = arc_of(g_pk)
    check(
        done_pk
        and a_pk is not None
        and near3((a_pk.Center.X, a_pk.Center.Y, a_pk.Center.Z), (0.0, 0.0, 0.0), 1e-9)
        and abs(a_pk.Radius - 3.0) < 1e-9,
        f"CircleCmd parked Circumference transfers into Orientation placement ({msg_pk!r})",
    )

    # 3f. _NativeCircleCmd hands off AroundCurve, FitPoints (at center) and Orientation (at radius)
    # Reuse commands.native_command directly (do NOT reload into a second Unsupported class).
    native_command = commands.native_command
    for mode_name, start_prompt, typed_before in (
        ("AroundCurve", "Center of circle:", []),
        ("FitPoints", "Center of circle:", []),
        ("Orientation", "Radius:", ["0,0,0"]),
    ):
        ctx_ho = UndoTrackingCtx()
        cmd_ho = type(commands.COMMANDS["circle"])()

        class _StubNativeSession:
            def __init__(self, target_mode):
                self.closed = False
                self.target_mode = target_mode

            def feed(self, kind, text, revision=0, plane=None, unit=None, selection=(), point=(0.0, 0.0, 0.0)):
                raise native_command.Unsupported(f"host option {self.target_mode}")

            def close(self):
                self.closed = True

        stub = _StubNativeSession(mode_name)
        cmd_ho._native = stub
        cmd_ho._native_prompt = start_prompt
        cmd_ho._typed = list(typed_before)
        m_ho, d_ho = cmd_ho.feed(mode_name, ctx_ho)
        check(
            stub.closed
            and cmd_ho._native is None
            and not d_ho
            and f"{mode_name} mode" in (m_ho or ""),
            f"_NativeCircleCmd hands off {mode_name} cleanly on Unsupported ({m_ho!r})",
        )
        if mode_name == "Orientation":
            cmd_ho.feed("0,0,5", ctx_ho)
            m_fin, d_fin = cmd_ho.feed("3", ctx_ho)
            g_fin = ctx_ho.geoms()[0] if len(ctx_ho.geoms()) == 1 else None
            a_fin = arc_of(g_fin)
            check(
                d_fin
                and a_fin is not None
                and near3((a_fin.Center.X, a_fin.Center.Y, a_fin.Center.Z), (0.0, 0.0, 0.0), 1e-9)
                and abs(a_fin.Radius - 3.0) < 1e-9,
                f"_NativeCircleCmd Orientation hand-off replays 0,0,0 and builds R3 circle ({m_fin!r})",
            )

    # 3g. Step-order refusals: AroundCurve/FitPoints after center; Orientation before center
    for mode_name in ("AroundCurve", "FitPoints"):
        ctx_late = UndoTrackingCtx()
        cmd_late = type(commands.COMMANDS["circle"])()
        cmd_late.begin(ctx_late)
        cmd_late.feed("0,0,0", ctx_late)
        m_late, d_late = cmd_late.feed(mode_name, ctx_late)
        check(
            not d_late and "before the first point" in (m_late or ""),
            f"CircleCmd {mode_name} after first point is refused ({m_late!r})",
        )
    ctx_early = UndoTrackingCtx()
    cmd_early = type(commands.COMMANDS["circle"])()
    cmd_early.begin(ctx_early)
    m_early, d_early = cmd_early.feed("Orientation", ctx_early)
    check(
        not d_early and "Radius prompt" in (m_early or ""),
        f"CircleCmd Orientation before center is refused ({m_early!r})",
    )

    # 3h. Per-step option lists (#397), MEASURED in the reference CAD application: the centre
    # prompt lists the construction modes, the Radius prompt the size options.
    ctx_pr = UndoTrackingCtx()
    cmd_pr = commands.CircleCmd()
    cmd_pr.begin(ctx_pr)
    check(
        cmd_pr.prompt == "Center of circle ( Deformable=No  Vertical  2Point  3Point  Tangent  "
                         "AroundCurve  FitPoints ):",
        f"CircleCmd centre prompt lists only the construction modes ({cmd_pr.prompt!r})",
    )
    m_ori, d_ori = cmd_pr.feed("Orientation", ctx_pr)
    check(
        not d_ori and m_ori == "Circle: Orientation is chosen at the Radius prompt (pick the center first)"
        and cmd_pr.step_index == 0 and not ctx_pr.geoms(),
        f"Orientation typed at the centre prompt is still refused by name ({m_ori!r})",
    )
    m_abbr, _ = cmd_pr.feed("ori", ctx_pr)
    check(
        cmd_pr.step_index == 0 and "Orientation is chosen" not in (m_abbr or ""),
        f"an abbreviation of a hidden option is not offered at the centre prompt ({m_abbr!r})",
    )
    cmd_pr.feed("0,0,0", ctx_pr)
    check(
        cmd_pr.prompt == "Radius <1.000> ( Radius/Diameter=Radius  Orientation  Circumference  Area ):",
        f"CircleCmd radius prompt lists only the size options ({cmd_pr.prompt!r})",
    )

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for item in failures:
        print("FAIL:", item)
    sys.exit(1)
print("CIRCLE MODES PASSED")
