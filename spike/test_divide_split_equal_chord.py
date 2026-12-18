"""Integration tests for Divide with Split=Yes + EqualChordLength (Issue #458).

Part 1 exercises `narwhal3d.native_divide_chord` directly against the compiled
`narwhal_pure_core` shared library (works without rhino3dm).
Part 2 exercises `DivideCmd` + `UndoStack` + exact rational degree-2 arc geometry
when `rhino3dm` is available.
"""
from __future__ import annotations

import math
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_divide_chord  # noqa: E402


def _eval_semicircle_rational_q2(r: float, t: float) -> tuple[float, float, float]:
    """Exact evaluation of the 2-span rational quadratic semicircle of radius `r` on [0, pi]."""
    w = math.sqrt(0.5)
    half = 0.5 * math.pi
    if t <= half:
        u = t / half
        p0, p1, p2 = (r, 0.0, 0.0), (r, r, 0.0), (0.0, r, 0.0)
    else:
        u = (t - half) / half
        p0, p1, p2 = (0.0, r, 0.0), (-r, r, 0.0), (-r, 0.0, 0.0)
    b0 = (1.0 - u) * (1.0 - u)
    b1 = 2.0 * u * (1.0 - u) * w
    b2 = u * u
    denom = b0 + b1 + b2
    return (
        (b0 * p0[0] + b1 * p1[0] + b2 * p2[0]) / denom,
        (b0 * p0[1] + b1 * p1[1] + b2 * p2[1]) / denom,
        0.0,
    )


def _semicircle_nurbs(r: float):
    w = math.sqrt(0.5)
    half = 0.5 * math.pi
    knots = [0.0, 0.0, half, half, math.pi, math.pi]
    cvs = [
        r, 0.0, 0.0, 1.0,
        r * w, r * w, 0.0, w,
        0.0, r, 0.0, 1.0,
        -r * w, r * w, 0.0, w,
        -r, 0.0, 0.0, 1.0,
    ]
    return 3, knots, cvs, True


def _circle_nurbs(r: float):
    w = math.sqrt(0.5)
    half = 0.5 * math.pi
    knots = [
        0.0, 0.0, half, half, math.pi, math.pi,
        1.5 * math.pi, 1.5 * math.pi, 2.0 * math.pi, 2.0 * math.pi,
    ]
    cvs = [
        r, 0.0, 0.0, 1.0,
        r * w, r * w, 0.0, w,
        0.0, r, 0.0, 1.0,
        -r * w, r * w, 0.0, w,
        -r, 0.0, 0.0, 1.0,
        -r * w, -r * w, 0.0, w,
        0.0, -r, 0.0, 1.0,
        r * w, -r * w, 0.0, w,
        r, 0.0, 0.0, 1.0,
    ]
    return 3, knots, cvs, True


def test_native_dll():
    # 1. Semicircle r=10, chord=5
    order, knots, cvs, rational = _semicircle_nurbs(10.0)
    params, has_rem = native_divide_chord.equal_chord_params(order, knots, cvs, rational, 5.0)
    assert len(params) == 6, f"expected 6 interior cuts, got {len(params)}"
    assert has_rem is True, "expected remainder on r=10 semicircle with chord=5"

    all_t = [0.0] + params + [math.pi]
    pts = [_eval_semicircle_rational_q2(10.0, t) for t in all_t]
    chords = [math.dist(pts[i], pts[i + 1]) for i in range(len(pts) - 1)]
    for i, c in enumerate(chords[:-1]):
        assert abs(c - 5.0) < 1e-9, f"piece {i} chord={c} != 5.0"
    assert 1.0 < chords[-1] < 1.2, f"unexpected remainder chord={chords[-1]}"
    for p in pts:
        assert abs(math.hypot(p[0], p[1]) - 10.0) < 1e-9, f"point off circle: {p}"
    # Sum of piece central angles equals pi (arc length 10*pi preserved within 1e-9).
    angles = [math.atan2(p[1], p[0]) for p in pts]
    angles[-1] = math.pi
    arc_total = sum(10.0 * (angles[i + 1] - angles[i]) for i in range(len(angles) - 1))
    assert abs(arc_total - 10.0 * math.pi) < 1e-9, f"arc_total={arc_total}"

    # 2. Closed circle r=10, chord=10 (exact hexagon, no remainder)
    c_order, c_knots, c_cvs, c_rat = _circle_nurbs(10.0)
    c_params, c_rem = native_divide_chord.equal_chord_params(c_order, c_knots, c_cvs, c_rat, 10.0)
    assert len(c_params) == 5 and c_rem is False

    # 3. Two-pass capacity resize (> initial cap 64): line length 100, chord 1 => 99 cuts
    l_knots = [0.0, 100.0]
    l_cvs = [0.0, 0.0, 0.0, 1.0, 100.0, 0.0, 0.0, 1.0]
    l_params, l_rem = native_divide_chord.equal_chord_params(2, l_knots, l_cvs, False, 1.0)
    assert len(l_params) == 99 and l_rem is False
    assert all(abs(l_params[i] - float(i + 1)) < 1e-9 for i in range(99))

    # 4. Chord == line length => 0 cuts, no remainder; chord > length => ValueError
    w_params, w_rem = native_divide_chord.equal_chord_params(2, l_knots, l_cvs, False, 100.0)
    assert w_params == [] and w_rem is False
    for bad in (100.5, 0.0, -3.0, float("nan")):
        try:
            native_divide_chord.equal_chord_params(2, l_knots, l_cvs, False, bad)
        except ValueError:
            pass
        else:
            raise AssertionError(f"expected ValueError for chord={bad!r}")

    # 5. Zero-length curve => ValueError
    z_cvs = [1.0, 2.0, 3.0, 1.0, 1.0, 2.0, 3.0, 1.0]
    try:
        native_divide_chord.equal_chord_params(2, [0.0, 1.0], z_cvs, False, 1.0)
    except ValueError:
        pass
    else:
        raise AssertionError("expected ValueError for zero-length curve")

    # 6. Fail-closed when library path is invalid (no Python fallback)
    saved = os.environ.get("NARWHAL_PURE_CORE")
    try:
        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_pure_core.dll")
        native_divide_chord._reset_for_tests()
        try:
            native_divide_chord.equal_chord_params(order, knots, cvs, rational, 5.0)
        except native_divide_chord.NativeDivideChordError:
            pass
        else:
            raise AssertionError("expected NativeDivideChordError on missing DLL")
    finally:
        if saved is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = saved
        native_divide_chord._reset_for_tests()

    print("PASS: test_native_dll (semicircle r=10 chord=5, hexagon, 99-cut resize, refusals, fail-closed)")


def test_divide_cmd_with_undo():
    try:
        import rhino3dm as r3
    except ImportError:
        print("SKIP: test_divide_cmd_with_undo (rhino3dm not installed in this Python)")
        return

    from narwhal3d import arclength, commands, nearest
    from narwhal3d.model import NarwhalModel
    from narwhal3d.undo import UndoStack

    class _Obj:
        def __init__(self, name):
            self.name = name

    class _Ctx:
        def __init__(self):
            self.model = NarwhalModel()
            self.undo = UndoStack()
            self._selected = []

        def object_by_name(self, name):
            return None

        def add_geometry(self, geom, base="Curve", layer_index=0):
            attr = r3.ObjectAttributes()
            n = 1
            existing = {o.Attributes.Name for o in self.model.file.Objects}
            while f"{base}{n}" in existing:
                n += 1
            name = f"{base}{n}"
            attr.Name = name
            attr.LayerIndex = layer_index
            self.model.file.Objects.Add(geom, attr)
            return None, name

        def geom_by_name(self, name):
            for o in self.model.file.Objects:
                if o.Attributes.Name == name:
                    return o.Geometry
            return None

        def selected_objects(self):
            return [_Obj(n) for n in self._selected]

        def remove_by_name(self, name):
            for o in list(self.model.file.Objects):
                if o.Attributes.Name == name:
                    self.model.file.Objects.Delete(o.Attributes.Id)

        def note_change(self, name=None):
            if not self.undo.enabled:
                return False
            if self.undo.recording and self.undo.captured:
                return False
            implicit = not self.undo.recording
            if implicit:
                self.undo.begin(name or "Change")
            captured = self.undo.capture(self.model.snapshot())
            if implicit:
                self.undo.end()
            return captured

    def _run_curve(curve, base, tokens):
        ctx = _Ctx()
        _, name = ctx.add_geometry(curve, base)
        ctx._selected = [name]
        cmd = commands.DivideCmd()
        cmd.begin(ctx)
        msg, done = "", False
        for tok in tokens:
            msg, done = cmd.feed(tok, ctx)
            if done:
                break
        return ctx, msg, done

    def _run_semi(tokens):
        semi = r3.Arc(r3.Point3d(0, 0, 0), 10.0, math.pi).ToNurbsCurve()
        return _run_curve(semi, "Semi", tokens)

    ctx, msg, done = _run_semi(["Split=Yes", "EqualChordLength", "5"])
    pieces = [o.Geometry for o in ctx.model.file.Objects]
    assert done and len(pieces) == 7, f"expected 7 pieces, got {len(pieces)} ({msg!r})"
    chords = [
        math.dist(
            (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
            (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
        )
        for p in pieces
    ]
    assert all(abs(c - 5.0) < 1e-9 for c in chords[:-1]), f"chords={chords}"
    assert chords[-1] < 5.0 - 1e-3, f"rem={chords[-1]}"
    assert abs(sum(arclength.length_of(p) for p in pieces) - 10.0 * math.pi) < 1e-9
    for i in range(len(pieces) - 1):
        a, b = pieces[i].PointAtEnd, pieces[i + 1].PointAtStart
        assert math.dist((a.X, a.Y, a.Z), (b.X, b.Y, b.Z)) < 1e-9
    assert all(p.ToNurbsCurve().IsRational and p.ToNurbsCurve().Degree == 2 for p in pieces)

    # One Undo restores the single original curve.
    assert ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore) is not None
    restored = list(ctx.model.file.Objects)
    assert len(restored) == 1
    assert abs(arclength.length_of(restored[0].Geometry) - 10.0 * math.pi) < 1e-9

    # DeleteRemainder=Yes drops the 7th piece.
    ctx2, msg2, done2 = _run_semi(["Split=Yes", "DeleteRemainder=Yes", "EqualChordLength", "5"])
    pieces2 = [o.Geometry for o in ctx2.model.file.Objects]
    assert done2 and len(pieces2) == 6 and "deleted the shorter remainder" in msg2

    # Closed circle r=10, EqualChordLength=10 => 6 exact pieces (seam cut required), each chord 10.
    circle10 = r3.Circle(r3.Point3d(0, 0, 0), 10.0).ToNurbsCurve()
    ctx3, msg3, done3 = _run_curve(circle10, "Circle", ["Split=Yes", "EqualChordLength", "10"])
    pieces3 = [o.Geometry for o in ctx3.model.file.Objects]
    assert done3 and len(pieces3) == 6, f"expected 6 pieces on closed circle, got {len(pieces3)} ({msg3!r})"
    chords3 = [
        math.dist(
            (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
            (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
        )
        for p in pieces3
    ]
    assert all(abs(c - 10.0) < 1e-9 for c in chords3), f"circle chords={chords3}"
    assert ctx3.undo.undo(ctx3.model.snapshot(), restore=ctx3.model.restore) is not None
    assert len(list(ctx3.model.file.Objects)) == 1

    # Placed points (Split=No) sit ON the exact curve at exact arc-length / chord stations --
    # never on a sampled polygon (64 samples put a r=10 circle's points ~1e-2 inside it).
    def _points(curve, tokens):
        ctx, msg, done = _run_curve(curve, "Src", tokens)
        pts = [(o.Geometry.Location.X, o.Geometry.Location.Y, o.Geometry.Location.Z)
               for o in ctx.model.file.Objects if isinstance(o.Geometry, r3.Point)]
        assert done, msg
        return pts

    def _angle(p):
        return math.atan2(p[1], p[0]) % (2.0 * math.pi)

    circle = r3.Circle(r3.Point3d(0, 0, 0), 10.0).ToNurbsCurve()
    pts = _points(circle, ["7"])
    assert len(pts) == 8, pts
    for k, p in enumerate(pts[:-1]):
        assert abs(math.hypot(p[0], p[1]) - 10.0) < 1e-9 and abs(p[2]) < 1e-12, (k, p)
        assert abs(_angle(p) - 2.0 * math.pi * k / 7) < 1e-9, (k, p)
    pts = _points(circle, ["Length", "7"])
    assert len(pts) == 9, pts                     # 2*pi*10 = 62.83: stations 0, 7, ..., 56
    for k, p in enumerate(pts):
        assert abs(math.hypot(p[0], p[1]) - 10.0) < 1e-9, (k, p)
        assert abs(_angle(p) - 0.7 * k) < 1e-9, (k, p)
    semi = r3.Arc(r3.Point3d(0, 0, 0), 10.0, math.pi).ToNurbsCurve()
    pts = _points(semi, ["EqualChordLength", "5"])
    assert len(pts) == 7, pts
    for a, b in zip(pts, pts[1:]):
        assert abs(math.hypot(b[0], b[1]) - 10.0) < 1e-9 and abs(math.dist(a, b) - 5.0) < 1e-9

    # A high-curvature, non-uniform cubic: every point on the curve, arc spacing exact.
    wiggle = r3.NurbsCurve.Create(False, 3, [r3.Point3d(*c) for c in (
        (0, 0, 0), (1, 6, 0), (1.5, -6, 1), (3, 6, 0), (3.2, -5, -1), (6, 0, 0))])
    total = arclength.length_of(wiggle)
    pts = _points(wiggle, ["5"])
    assert len(pts) == 6, pts
    params = []
    for p in pts:
        t = nearest.closest_point_on_curve(wiggle, p).t
        q = wiggle.PointAt(t)
        assert math.dist(p, (q.X, q.Y, q.Z)) < 1e-9, (p, q)
        params.append(t)
    for k, t in enumerate(params):
        s = arclength.length_of(wiggle, wiggle.Domain.T0, t)
        assert abs(s - total * k / 5) < 1e-9, (k, s, total)
    print("PASS: test_divide_cmd_with_undo")


if __name__ == "__main__":
    test_native_dll()
    test_divide_cmd_with_undo()
