"""Python-to-native integration tests for `narwhal3d/tangent_circle.py` (`tangent_circle.rs`).

Exercises `circle_tangent_to_two` and `circle_tangent_to_three_lines` against the
compiled `narwhal_pure_core` C ABI with hand-derived answers, refusals, and the
missing-library named error (`TangentCircleError`).
"""
from __future__ import annotations

import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)


class _Pt:
    def __init__(self, x, y, z=0.0):
        self.X, self.Y, self.Z = float(x), float(y), float(z)


class _Plane:
    def __init__(self, o=(0, 0, 0), x=(1, 0, 0), y=(0, 1, 0), z=(0, 0, 1)):
        self.Origin, self.XAxis, self.YAxis, self.ZAxis = _Pt(*o), _Pt(*x), _Pt(*y), _Pt(*z)


class _ArcStub:
    def __init__(self, center, radius, plane, is_circle=True, sa=0.0, ea=2.0 * math.pi):
        self.Center, self.Radius, self.Plane = _Pt(*center), float(radius), plane
        self.IsCircle, self.StartAngle, self.EndAngle = is_circle, float(sa), float(ea)


class _LineStub:
    def __init__(self, p0, p1):
        self.PointAtStart, self.PointAtEnd = _Pt(*p0), _Pt(*p1)

    def TryGetArc(self):
        return None

    def IsLinear(self):
        return True


class _CircleStub:
    def __init__(self, center, radius, plane=None):
        self._arc = _ArcStub(center, radius, plane or _Plane(), is_circle=True)

    def TryGetArc(self):
        return self._arc

    def IsLinear(self):
        return False


class _CV:
    def __init__(self, x, y, z, w=1.0):
        self.X, self.Y, self.Z, self.W = float(x), float(y), float(z), float(w)


class _Knots:
    def __init__(self, values):
        self._values = [float(v) for v in values]

    def ToList(self):
        return list(self._values)


class _NurbsStub:
    def __init__(self, order, knots, pts, rational=False, closed=False):
        self.Order, self.IsRational, self.IsClosed = int(order), bool(rational), bool(closed)
        self.Knots, self.Points = _Knots(knots), [_CV(*p) for p in pts]

    def TryGetArc(self):
        return None

    def IsLinear(self):
        return False

    def ToNurbsCurve(self):
        return self


if "rhino3dm" not in sys.modules:
    try:
        import rhino3dm  # noqa: F401
    except ImportError:
        stub = types.ModuleType("rhino3dm")
        stub.NurbsCurve = type("NurbsCurve", (), {})
        sys.modules["rhino3dm"] = stub

from narwhal3d import tangent_circle as tc  # noqa: E402


def _near(a, b, tol=1e-9):
    return math.dist(a, b) <= tol


def _expect_raises(exc_type, fn, substr=""):
    try:
        fn()
    except exc_type as exc:
        if substr and substr not in str(exc):
            raise AssertionError(f"expected {substr!r} in {exc!r}") from exc
        return
    raise AssertionError(f"expected {exc_type.__name__} to be raised")


def run_all():
    # 1. 3-4-5 right triangle: incircle + all three excircles
    lines = [
        _LineStub((-5, 0, 0), (10, 0, 0)),
        _LineStub((0, -5, 0), (0, 10, 0)),
        _LineStub((-4, 6, 0), (8, -3, 0)),
    ]
    cases = [
        ("incircle", [(1, 0, 0), (0, 1, 0), (1.6, 1.8, 0)], (1, 1, 0), 1.0),
        ("excircle_a", [(6, 0, 0), (0, 6, 0), (2.4, 1.2, 0)], (6, 6, 0), 6.0),
        ("excircle_b", [(-2, 0, 0), (0, 2, 0), (-0.8, 3.6, 0)], (-2, 2, 0), 2.0),
        ("excircle_c", [(3, 0, 0), (0, -3, 0), (4.8, -0.6, 0)], (3, -3, 0), 3.0),
    ]
    for label, picks, exp_c, exp_r in cases:
        sol = tc.circle_tangent_to_three_lines(lines, picks)
        assert _near(sol.center, exp_c, 1e-9), f"{label} center: {sol.center} != {exp_c}"
        assert abs(sol.radius - exp_r) < 1e-9, f"{label} radius: {sol.radius} != {exp_r}"

    # 2. Perpendicular lines: all 4 quadrants follow picks
    lx = _LineStub((-10, 0, 0), (10, 0, 0))
    ly = _LineStub((0, -10, 0), (0, 10, 0))
    for sx, sy in ((1, 1), (-1, 1), (-1, -1), (1, -1)):
        sol = tc.circle_tangent_to_two(lx, ly, 2.5, (sx * 3, 0, 0), (0, sy * 3, 0))
        assert _near(sol.center, (sx * 2.5, sy * 2.5, 0), 1e-9)
        assert _near(sol.tangents[0], (sx * 2.5, 0, 0), 1e-9)
        assert _near(sol.tangents[1], (0, sy * 2.5, 0), 1e-9)

    # 3. Line + circle: externally tangent AND internally tangent
    circ = _CircleStub((0, 0, 0), 5.0)
    hline = _LineStub((-10, 3, 0), (10, 3, 0))
    x_ext, x_int = math.sqrt(20.0), math.sqrt(12.0)
    ext = tc.circle_tangent_to_two(hline, circ, 1.0, (x_ext, 3, 0), (5 * x_ext / 6, 20 / 6, 0))
    assert _near(ext.center, (x_ext, 4.0, 0.0), 1e-9)
    intr = tc.circle_tangent_to_two(hline, circ, 1.0, (x_int, 3, 0), (5 * x_int / 4, 2.5, 0))
    assert _near(intr.center, (x_int, 2.0, 0.0), 1e-9)

    # 3b. General NURBS two-curve Newton route across C ABI
    na = _NurbsStub(3, [0, 0, 1, 1], [(0, 0, 0), (5, 0, 0), (10, 3, 0)])
    nb = _NurbsStub(3, [0, 0, 1, 1], [(0, 0, 0), (0, 5, 0), (3, 10, 0)])
    nsol = tc.circle_tangent_to_two(na, nb, 1.5, (2.0, 0.1, 0), (0.1, 2.0, 0))
    assert abs(nsol.center[0] - nsol.center[1]) < 1e-6 and nsol.center[0] > 0.0
    assert abs(math.dist(nsol.center, nsol.tangents[0]) - 1.5) < 1e-6
    assert abs(math.dist(nsol.center, nsol.tangents[1]) - 1.5) < 1e-6

    # An arc is only touched on its own span: |centre| = 5 + 1 and y = -6.5 + 1 give
    # x = sqrt(36 - 30.25), on the lower half circle but not on the first quarter.
    class _OpenArc(_CircleStub):
        def __init__(self, sa, ea):
            self._arc = _ArcStub((0, 0, 0), 5.0, _Plane(), is_circle=False, sa=sa, ea=ea)

    low = _LineStub((-20, -6.5, 0), (20, -6.5, 0))
    picks = (2.0, -4.6, 0), (2.4, -6.5, 0)
    sol = tc.circle_tangent_to_two(_OpenArc(-math.pi, 0.0), low, 1.0, *picks)
    assert _near(sol.center, (math.sqrt(5.75), -5.5, 0.0)), sol
    _expect_raises(ValueError, lambda: tc.circle_tangent_to_two(
        _OpenArc(0.0, math.pi / 2), low, 1.0, *picks), "no circle")

    # 4. Refusals
    _expect_raises(ValueError, lambda: tc.circle_tangent_to_two(lx, ly, 0.0, (1, 0, 0), (0, 1, 0)), "positive")
    _expect_raises(ValueError, lambda: tc.circle_tangent_to_two(lx, ly, 25.0, (1, 0, 0), (0, 1, 0)), "no circle")
    _expect_raises(
        ValueError,
        lambda: tc.circle_tangent_to_three_lines([lx, ly, circ], [(1, 0, 0), (0, 1, 0), (5, 0, 0)]),
        "three lines",
    )
    _expect_raises(
        ValueError,
        lambda: tc.circle_tangent_to_three_lines(
            [_LineStub((0, 0, 0), (4, 0, 0)), _LineStub((0, 0, 0), (0, 3, 0)), _LineStub((4, 0, 1), (0, 3, 1))],
            [(1, 0, 0), (0, 1, 0), (2, 1.5, 1)],
        ),
        "one plane",
    )

    # 5. Missing DLL raises TangentCircleError(RuntimeError), no Python fallback
    prev = os.environ.get("NARWHAL_PURE_CORE")
    try:
        os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_narwhal_pure_core.dll")
        tc._reset_for_tests()
        _expect_raises(
            tc.TangentCircleError,
            lambda: tc.circle_tangent_to_two(lx, ly, 1.0, (1, 0, 0), (0, 1, 0)),
            "missing or stale",
        )
    finally:
        if prev is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = prev
        tc._reset_for_tests()

    print("TANGENT CIRCLE PYTHON-TO-DLL PASSED (all checks ok)")


if __name__ == "__main__":
    run_all()
