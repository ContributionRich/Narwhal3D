"""Tests for Conic Tangent and Perpendicular modes (Rust pure_core + ConicCmd)."""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

checks = []


def check(condition, label):
    checks.append((bool(condition), label))


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _norm(a):
    return math.sqrt(_dot(a, a))


def _unit(a):
    n = _norm(a)
    return (a[0] / n, a[1] / n, a[2] / n)


def _eval_rational_quadratic(p0, p1, p2, w, t):
    s = 1.0 - t
    b0 = s * s
    b1 = 2.0 * w * s * t
    b2 = t * t
    d = b0 + b1 + b2
    return (
        (b0 * p0[0] + b1 * p1[0] + b2 * p2[0]) / d,
        (b0 * p0[1] + b1 * p1[1] + b2 * p2[1]) / d,
        (b0 * p0[2] + b1 * p1[2] + b2 * p2[2]) / d,
    )


def _load_direct(name):
    path = os.path.join(ROOT, "narwhal3d", name + ".py")
    spec = importlib.util.spec_from_file_location("narwhal3d." + name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _ensure_native_dll_env():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return
    lib_name = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else ("libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so")
    )
    candidates = [
        os.path.join(ROOT, "narwhal3d", "native", lib_name),
        os.path.join(ROOT, "native", "pure_core", "target", "release", lib_name),
        os.path.join(ROOT, "native", "pure_core", "target", "debug", lib_name),
    ]
    for path in candidates:
        if os.path.isfile(path):
            os.environ["NARWHAL_PURE_CORE"] = path
            return


_ensure_native_dll_env()
native_conic_modes = _load_direct("native_conic_modes")

# ---------------------------------------------------------------------------
# 1. Direct Rust DLL parity, geometry invariants, and refusal tests
# ---------------------------------------------------------------------------
calls_before = native_conic_modes.native_calls()

# Tangent at start with explicit rho = 0.25 (w = 1/3)
p0, p1, p2, weights, rho = native_conic_modes.solve_conic_mode(
    "Tangent",
    "start",
    (0.0, 0.0, 0.0),
    (1.0, 0.0, 0.0),
    (0.0, 0.0, 1.0),
    (2.0, 2.0, 0.0),
    (2.0, 1.0, 0.0),
    rho=0.25,
)
start_tan = _unit(_sub(p1, p0))
tan_sin = _norm(_cross(start_tan, (1.0, 0.0, 0.0)))
check(
    math.dist(p0, (0.0, 0.0, 0.0)) < 1e-12
    and math.dist(p1, (2.0, 0.0, 0.0)) < 1e-12
    and math.dist(p2, (2.0, 2.0, 0.0)) < 1e-12
    and abs(weights[1] - (1.0 / 3.0)) < 1e-12
    and abs(rho - 0.25) < 1e-15
    and tan_sin < 1e-9,
    "DLL Tangent start solves exact apex, weight w=rho/(1-rho), and parallel start tangent (< 1e-9 rad)",
)

# Perpendicular at start with through-point
tp = (0.5, 1.5, 0.0)
p0, p1, p2, weights, rho = native_conic_modes.solve_conic_mode(
    "Perpendicular",
    "start",
    (0.0, 0.0, 0.0),
    (1.0, 0.0, 0.0),
    (0.0, 0.0, 1.0),
    (2.0, 2.0, 0.0),
    (1.0, 2.0, 0.0),
    through_point=tp,
)
perp_tan = _unit(_sub(p1, p0))
mid_pt = _eval_rational_quadratic(p0, p1, p2, weights[1], 0.5)
check(
    math.dist(p1, (0.0, 2.0, 0.0)) < 1e-12
    and abs(_dot(perp_tan, (1.0, 0.0, 0.0))) < 1e-9
    and math.dist(mid_pt, tp) < 1e-10
    and abs(weights[1] - rho / (1.0 - rho)) < 1e-12,
    "DLL Perpendicular start with through-point hits exact point and orthogonal tangent (< 1e-9)",
)

# Tangent and Perpendicular at END
p0, p1, p2, weights, rho = native_conic_modes.solve_conic_mode(
    "Tangent",
    "end",
    (2.0, 2.0, 0.0),
    (0.0, 1.0, 0.0),
    (0.0, 0.0, 1.0),
    (0.0, 0.0, 0.0),
    (1.0, 0.0, 0.0),
    rho=0.6,
)
end_tan = _unit(_sub(p2, p1))
check(
    math.dist(p0, (0.0, 0.0, 0.0)) < 1e-12
    and math.dist(p1, (2.0, 0.0, 0.0)) < 1e-12
    and math.dist(p2, (2.0, 2.0, 0.0)) < 1e-12
    and abs(weights[1] - 1.5) < 1e-12
    and _norm(_cross(end_tan, (0.0, 1.0, 0.0))) < 1e-9,
    "DLL Tangent end preserves endpoint order and end tangency (< 1e-9 rad)",
)

p0, p1, p2, weights, rho = native_conic_modes.solve_conic_mode(
    "Perpendicular",
    "end",
    (2.0, 2.0, 0.0),
    (1.0, 0.0, 0.0),
    (0.0, 0.0, 1.0),
    (0.0, 0.0, 0.0),
    (1.0, 0.0, 0.0),
    rho=0.75,
)
end_tan_p = _unit(_sub(p2, p1))
check(
    math.dist(p1, (2.0, 0.0, 0.0)) < 1e-12
    and abs(weights[1] - 3.0) < 1e-12
    and abs(_dot(end_tan_p, (1.0, 0.0, 0.0))) < 1e-9,
    "DLL Perpendicular end satisfies orthogonality (< 1e-9) and exact weight",
)

# 3D tilted plane + fallback when curve tangent is parallel to CPlane normal
p0, p1, p2, weights, rho = native_conic_modes.solve_conic_mode(
    "Perpendicular",
    "start",
    (0.0, 0.0, 0.0),
    (0.0, 0.0, 1.0),
    (0.0, 0.0, 1.0),
    (2.0, 0.0, 2.0),
    (2.0, 0.0, 1.0),
    rho=0.5,
)
check(
    math.dist(p1, (2.0, 0.0, 0.0)) < 1e-12
    and abs(_dot(_unit(_sub(p1, p0)), (0.0, 0.0, 1.0))) < 1e-9,
    "DLL Perpendicular falls back cleanly when curve tangent is parallel to CPlane normal",
)

# Refusal cases
def _raises_value_error(fn):
    try:
        fn()
    except ValueError:
        return True
    return False


check(
    _raises_value_error(lambda: native_conic_modes.solve_conic_mode(
        "Tangent", "start", (0, 0, 0), (0, 0, 0), (0, 0, 1), (2, 2, 0), (2, 0, 0), rho=0.5)),
    "DLL refuses degenerate zero curve tangent",
)
check(
    _raises_value_error(lambda: native_conic_modes.solve_conic_mode(
        "Tangent", "start", (0, 0, 0), (1, 0, 0), (0, 0, 1), (2, 2, 0), (5, 2, 0), rho=0.5)),
    "DLL refuses parallel tangent rays (no finite apex)",
)
check(
    _raises_value_error(lambda: native_conic_modes.solve_conic_mode(
        "Tangent", "start", (0, 0, 0), (1, 0, 0), (0, 0, 1), (2, 2, 1), (2, 0, 1), rho=0.5)),
    "DLL refuses skew 3D tangent rays",
)
check(
    all(_raises_value_error(lambda r=bad: native_conic_modes.solve_conic_mode(
        "Tangent", "start", (0, 0, 0), (1, 0, 0), (0, 0, 1), (2, 2, 0), (2, 0, 0), rho=r))
        for bad in (0.0, -0.25, 1.0, 1.25, float("nan"), float("inf"))),
    "DLL refuses invalid rho (<= 0, >= 1, NaN, inf)",
)
check(
    _raises_value_error(lambda: native_conic_modes.solve_conic_mode(
        "Tangent", "start", (0, 0, 0), (1, 0, 0), (0, 0, 1), (2, 2, 0), (2, 0, 0),
        through_point=(3.0, 1.0, 0.0))),
    "DLL refuses through-point outside control triangle",
)

# Missing / empty native library must fail explicitly (no Python fallback)
saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = ""
    native_conic_modes.reset_cache()
    try:
        native_conic_modes.solve_conic_mode(
            "Tangent", "start", (0, 0, 0), (1, 0, 0), (0, 0, 1), (2, 2, 0), (2, 0, 0), rho=0.5
        )
        missing_failed = False
    except native_conic_modes.NativeConicModesError:
        missing_failed = True
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env
    native_conic_modes.reset_cache()

check(missing_failed, "missing/empty NARWHAL_PURE_CORE raises NativeConicModesError (no Python fallback)")
check(native_conic_modes.native_calls() > calls_before, "native pure_core solver was invoked")

# ---------------------------------------------------------------------------
# 2. Command & preview integration tests (real rhino3dm if installed, else isolated mocks)
# ---------------------------------------------------------------------------
try:
    import rhino3dm as _r3  # noqa: F401
    HAS_RHINO3DM = True
except ImportError:
    HAS_RHINO3DM = False

if HAS_RHINO3DM:
    import rhino3dm as r3
    from narwhal3d import commands, model, preview

    class _RealCtx:
        def __init__(self):
            self.model = model.NarwhalModel()
            self.made = []
            self.undo_notes = []

        def add_geometry(self, geom, base_name, layer_index=None):
            name = "%s_%d" % (base_name, len(self.made) + 1)
            self.model.add_object(geom, name, 0)
            self.made.append(geom)
            return name, name

        def note_change(self, label=None):
            self.undo_notes.append(label)

        def selected_objects(self):
            return []

    def _run_real(ref_curve, inputs):
        ctx = _RealCtx()
        if ref_curve is not None:
            ctx.model.add_object(ref_curve, "Ref", 0)
        cmd = commands.ConicCmd()
        msg, done = cmd.begin(ctx)
        for line in inputs:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return ctx, cmd, msg, done

    ref = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 0, 0))
    ctx, cmd, msg, done = _run_real(ref, ["Tangent", "0,0,0", "2,2,0", "2,1,0", "0.5"])
    c = ctx.made[0] if ctx.made else None
    t0 = c.TangentAt(c.Domain.T0) if c else None
    check(
        done and c is not None and c.Degree == 2 and c.IsRational and len(c.Points) == 3
        and not c.IsPolyline()
        and _norm(_cross((t0.X, t0.Y, t0.Z), (1.0, 0.0, 0.0))) < 1e-9,
        "real rhino3dm Conic Tangent creates exact rational quadratic parallel to curve (< 1e-9 rad)",
    )

    ctx, cmd, msg, done = _run_real(ref, ["Perpendicular", "0,0,0", "2,2,0", "1,2,0", "0.5"])
    c = ctx.made[0] if ctx.made else None
    t0 = c.TangentAt(c.Domain.T0) if c else None
    check(
        done and c is not None and c.Degree == 2 and c.IsRational and len(c.Points) == 3
        and not c.IsPolyline()
        and abs(_dot((t0.X, t0.Y, t0.Z), (1.0, 0.0, 0.0))) < 1e-9,
        "real rhino3dm Conic Perpendicular creates exact rational quadratic orthogonal to curve (< 1e-9)",
    )

    # End-constrained Tangent
    ctx, cmd, msg, done = _run_real(
        r3.LineCurve(r3.Point3d(2, 0, 0), r3.Point3d(2, 4, 0)),
        ["0,0,0", "Tangent", "2,2,0", "1,0,0", "0.5"],
    )
    c = ctx.made[0] if ctx.made else None
    t1 = c.TangentAt(c.Domain.T1) if c else None
    check(
        done and c is not None and _norm(_cross((t1.X, t1.Y, t1.Z), (0.0, 1.0, 0.0))) < 1e-9,
        "real rhino3dm Conic end-Tangent constrains end tangent (< 1e-9 rad)",
    )

    # No curve in document refuses immediately at the curve pick and re-prompts
    ctx, cmd, msg, done = _run_real(None, ["Tangent", "0,0,0"])
    check(not done and not ctx.made and cmd.step_index == 0 and "select a curve" in msg.lower(),
          "real rhino3dm Conic Tangent refuses immediately when document has no curve")

    # SubCrv remains refused
    ctx, cmd, msg, done = _run_real(ref, ["SubCrv"])
    check(not done and not ctx.made and "not implemented yet" in msg,
          "real rhino3dm Conic SubCrv remains explicitly refused")
else:
    # Isolated mock-command + preview verification on hosts without rhino3dm (e.g. Windows).
    # Snapshot both sys.modules AND narwhal3d package attributes so zero state leaks.
    _saved_keys = set(sys.modules.keys())
    _saved_sys = dict(sys.modules)
    _existing_pkg = sys.modules.get("narwhal3d")
    _saved_pkg_attrs = (
        {k: getattr(_existing_pkg, k) for k in dir(_existing_pkg) if not k.startswith("__")}
        if _existing_pkg is not None
        else None
    )
    try:
        class _StubPoint4d:
            def __init__(self, x, y, z, w):
                self.X, self.Y, self.Z, self.W = float(x), float(y), float(z), float(w)

        class _StubNurbsCurve:
            def __init__(self, dim, rational, order, cv_count):
                self.Dimension = dim
                self.IsRational = rational
                self.Degree = order - 1
                self.Points = [None] * cv_count
                self.Knots = [0.0] * (order + cv_count - 2)
                self.IsValid = True

        class _StubLineCurve:
            def __init__(self, a, b):
                self.a = tuple(float(c) for c in a)
                self.b = tuple(float(c) for c in b)

            def TangentAt(self, _t):
                d = _unit(_sub(self.b, self.a))
                return types.SimpleNamespace(X=d[0], Y=d[1], Z=d[2])

        class _StubEnumMeta(type):
            def __getattr__(cls, name):
                if name.startswith("__"):
                    raise AttributeError(name)
                return f"{cls.__name__}.{name}"

        class _R3Stub(types.ModuleType):
            Curve = _StubLineCurve
            Point4d = _StubPoint4d
            NurbsCurve = _StubNurbsCurve
            UnitSystem = types.SimpleNamespace(Millimeters=2)

            def __getattr__(self, name):
                if name.startswith("__"):
                    raise AttributeError(name)
                cls = _StubEnumMeta(name, (), {})
                setattr(self, name, cls)
                return cls

        sys.modules["rhino3dm"] = _R3Stub("rhino3dm")

        import narwhal3d.commands as commands_mod
        import narwhal3d.cplane as cplane_mod
        import narwhal3d.nearest as nearest_mod
        import narwhal3d.preview as preview_mod

        # Patch closest_point_on_curve / distance_to_curve for _StubLineCurve
        def _stub_closest(curve, pt):
            ab = _sub(curve.b, curve.a)
            denom = _dot(ab, ab)
            t = max(0.0, min(1.0, _dot(_sub(pt, curve.a), ab) / denom)) if denom > 0 else 0.0
            p = tuple(curve.a[i] + t * ab[i] for i in range(3))
            return types.SimpleNamespace(point=p, t=t, distance=math.dist(p, pt))

        nearest_mod.closest_point_on_curve = _stub_closest
        nearest_mod.distance_to_curve = lambda curve, pt: _stub_closest(curve, pt).distance

        class _MockModel:
            def __init__(self, objs, cp):
                self.file = types.SimpleNamespace(Objects=objs)
                self.cplane = cp

        class _MockCtx:
            def __init__(self, curves):
                objs = [types.SimpleNamespace(Geometry=g) for g in curves]
                self.model = _MockModel(objs, cplane_mod.WORLD_TOP)
                self.made = []

            def add_geometry(self, geom, base_name, layer_index=None):
                name = "%s_%d" % (base_name, len(self.made) + 1)
                self.made.append(geom)
                return name, name

            def note_change(self, _label=None):
                pass

            def selected_objects(self):
                return []

        def _run_mock(curves, lines):
            ctx = _MockCtx(curves)
            cmd = commands_mod.ConicCmd()
            msg, done = cmd.begin(ctx)
            for line in lines:
                if done:
                    break
                msg, done = cmd.feed(line, ctx)
            return ctx, cmd, msg, done

        ref = _StubLineCurve((0, 0, 0), (4, 0, 0))
        ctx, cmd, msg, done = _run_mock([ref], ["Tangent", "0,0,0", "2,2,0", "2,1,0", "0.5"])
        c = ctx.made[0] if ctx.made else None
        if c is not None:
            p0 = (c.Points[0].X / c.Points[0].W, c.Points[0].Y / c.Points[0].W, c.Points[0].Z / c.Points[0].W)
            p1 = (c.Points[1].X / c.Points[1].W, c.Points[1].Y / c.Points[1].W, c.Points[1].Z / c.Points[1].W)
            tan_ok = _norm(_cross(_unit(_sub(p1, p0)), (1.0, 0.0, 0.0))) < 1e-9
        else:
            tan_ok = False
        check(
            done and c is not None and c.Degree == 2 and c.IsRational and len(c.Points) == 3
            and tan_ok and "exact rational quadratic" in msg,
            "ConicCmd Tangent builds exact rational quadratic parallel to curve (< 1e-9 rad)",
        )

        ctx, cmd, msg, done = _run_mock([ref], ["Perpendicular", "0,0,0", "2,2,0", "1,2,0", "0.5"])
        c = ctx.made[0] if ctx.made else None
        if c is not None:
            p0 = (c.Points[0].X / c.Points[0].W, c.Points[0].Y / c.Points[0].W, c.Points[0].Z / c.Points[0].W)
            p1 = (c.Points[1].X / c.Points[1].W, c.Points[1].Y / c.Points[1].W, c.Points[1].Z / c.Points[1].W)
            perp_ok = abs(_dot(_unit(_sub(p1, p0)), (1.0, 0.0, 0.0))) < 1e-9
        else:
            perp_ok = False
        check(
            done and c is not None and c.Degree == 2 and c.IsRational and len(c.Points) == 3
            and perp_ok and "exact rational quadratic" in msg,
            "ConicCmd Perpendicular builds exact rational quadratic orthogonal to curve (< 1e-9)",
        )

        # End-constrained Tangent
        ref_y = _StubLineCurve((2, 0, 0), (2, 4, 0))
        ctx, cmd, msg, done = _run_mock([ref_y], ["0,0,0", "Tangent", "2,2,0", "1,0,0", "0.5"])
        c = ctx.made[0] if ctx.made else None
        if c is not None:
            p1 = (c.Points[1].X / c.Points[1].W, c.Points[1].Y / c.Points[1].W, c.Points[1].Z / c.Points[1].W)
            p2 = (c.Points[2].X / c.Points[2].W, c.Points[2].Y / c.Points[2].W, c.Points[2].Z / c.Points[2].W)
            end_tan_ok = _norm(_cross(_unit(_sub(p2, p1)), (0.0, 1.0, 0.0))) < 1e-9
        else:
            end_tan_ok = False
        check(done and end_tan_ok, "ConicCmd end-Tangent constrains end tangent (< 1e-9 rad)")

        # No curve in document refuses immediately at the curve pick and re-prompts
        ctx, cmd, msg, done = _run_mock([], ["Tangent", "0,0,0"])
        check(not done and not ctx.made and cmd.step_index == 0 and "select a curve" in msg.lower(),
              "ConicCmd Tangent refuses immediately when no curve is in the document")

        # SubCrv remains refused
        ctx, cmd, msg, done = _run_mock([ref], ["SubCrv"])
        check(not done and not ctx.made and "not implemented yet" in msg,
              "ConicCmd SubCrv remains explicitly refused")

        # Live preview at Apex step snaps apex onto constrained tangent line
        class _MockCmd:
            def __init__(self, mode, end, resolved):
                self._constraint_mode = mode
                self._constraint_end = end
                self._resolved_constraint = resolved
                self._apex_first = False

        tan_cmd = _MockCmd("Tangent", "start", ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0)))
        rows_apex = preview_mod.preview_conic(
            [(0.0, 0.0, 0.0), (2.0, 2.0, 0.0)],
            (2.0, 1.0, 0.0),
            cplane_mod.WORLD_TOP,
            cmd=tan_cmd,
        )
        check(
            len(rows_apex) == 1
            and len(rows_apex[0]) == 3
            and math.dist(rows_apex[0][1], (2.0, 0.0, 0.0)) < 1e-12,
            "preview_conic Tangent snaps apex onto start tangent ray",
        )

        # Live preview at through-point step produces 65-point rational curve through cursor
        perp_cmd = _MockCmd(
            "Perpendicular", "start", ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0))
        )
        rows_curve = preview_mod.preview_conic(
            [(0.0, 0.0, 0.0), (2.0, 2.0, 0.0), (1.0, 2.0, 0.0)],
            (0.5, 1.5, 0.0),
            cplane_mod.WORLD_TOP,
            cmd=perp_cmd,
        )
        check(
            len(rows_curve) == 2
            and len(rows_curve[1]) == 65
            and math.dist(rows_curve[0][1], (0.0, 2.0, 0.0)) < 1e-12
            and math.dist(rows_curve[1][32], (0.5, 1.5, 0.0)) < 1e-10,
            "preview_conic Perpendicular renders exact 65-sample rational curve through cursor",
        )
    finally:
        for k in list(sys.modules.keys()):
            if k not in _saved_keys:
                sys.modules.pop(k, None)
        for k, v in _saved_sys.items():
            sys.modules[k] = v
        if _existing_pkg is not None and _saved_pkg_attrs is not None:
            for attr in list(dir(_existing_pkg)):
                if not attr.startswith("__") and attr not in _saved_pkg_attrs:
                    delattr(_existing_pkg, attr)
            for attr, val in _saved_pkg_attrs.items():
                setattr(_existing_pkg, attr, val)

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
