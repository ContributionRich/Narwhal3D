"""HandleCurve chained Bézier command and C1 continuity."""
import importlib.util, math, os, sys, types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(n):
    s = importlib.util.spec_from_file_location("narwhal3d." + n, os.path.join(ROOT, "narwhal3d", n + ".py"))
    m = importlib.util.module_from_spec(s)
    sys.modules["narwhal3d." + n] = m
    setattr(pkg, n, m)
    s.loader.exec_module(m)
    return m


hc = load("handlecurve")
checks = []


def check(v, l):
    checks.append((bool(v), l))


def check_native_plan():
    before = hc._native_calls
    ctrls, knots, segs = hc.plan_handle_curve([(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0)], closed=False)
    check(segs == 1 and ctrls == ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 2.0, 0.0), (3.0, 2.0, 0.0))
          and knots == (0.0, 0.0, 0.0, 1.0, 1.0, 1.0) and hc._native_calls == before + 1,
          "open 1-segment control net and clamped cubic knots match Rust plan")

    ctrls2, knots2, segs2 = hc.plan_handle_curve([(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0), (6, 0, 0), (7, 0, 0)], closed=False)
    check(segs2 == 2
          and ctrls2 == ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 2.0, 0.0), (3.0, 2.0, 0.0),
                         (4.0, 2.0, 0.0), (5.0, 0.0, 0.0), (6.0, 0.0, 0.0))
          and knots2 == (0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0),
          "open 3-anchor plan preserves complete 7-CV control net and knots")

    ctrls3, knots3, segs3 = hc.plan_handle_curve(
        [(0, 0, 0.5), (1.2, -0.4, 0.9), (3.1, 2.5, -1.2), (4.0, 2.1, -0.5), (5.8, -1.0, 2.3), (4.9, -2.0, 1.7)],
        closed=True)
    check(segs3 == 3 and len(ctrls3) == 10 and ctrls3[0] == ctrls3[-1]
          and knots3 == (0.0, 0.0, 0.0, 1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 1.0, 1.0, 1.0),
          "closed 3-anchor 3D plan closes seam and preserves exact 1/3, 2/3 knots")

    ctrls_deg, knots_deg, segs_deg = hc.plan_handle_curve([(0, 0, 0), (0, 0, 0), (2, 0, 0), (2, 0, 0)], closed=True)
    check(segs_deg == 2 and len(ctrls_deg) == 7 and knots_deg == (0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0),
          "degenerate zero-length handles produce valid 2-segment closed plan")

    for bad in ([], [(0, 0, 0)], [(0, 0, 0), (1, 0, 0), (2, 0, 0)]):
        try:
            hc.plan_handle_curve(bad)
            ok = False
        except ValueError as exc:
            ok = "handle for every curve point" in str(exc)
        check(ok, f"rejects invalid point count {len(bad)}")

    # Over the native cap (100,000 points = 50,000 pairs) is its own refusal, not a
    # misleading "pick a handle" message; exactly at the cap still builds.
    at_cap = [(float(i), 0.0, 0.0) for i in range(100_000)]
    try:
        hc.plan_handle_curve(at_cap + [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)])
        msg = ""
    except ValueError as exc:
        msg = str(exc)
    check("too many points" in msg and "50,000" in msg and "handle for every" not in msg,
          f"over-cap input reports the pair limit, not a missing handle: {msg!r}")
    check(hc.plan_handle_curve(at_cap)[2] == 49_999, "exactly 50,000 pairs is accepted")

    for bad in ([(0, 0, 0), (float("nan"), 0, 0), (1, 0, 0), (2, 0, 0)],
                [(0, 0, 0), (1, 0, 0), (1e308, 0, 0), (0, 0, 0)]):
        try:
            hc.plan_handle_curve(bad)
            ok = False
        except ValueError as exc:
            ok = "finite" in str(exc)
        check(ok, "rejects non-finite input and reflected handle overflow")

    prev = os.environ.get("NARWHAL_PURE_CORE")
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core.missing")
    hc._reset_for_tests()
    try:
        try:
            hc.plan_handle_curve([(0, 0, 0), (1, 0, 0), (2, 0, 0), (3, 0, 0)])
            failed_closed = False
        except RuntimeError:
            failed_closed = True
    finally:
        if prev is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = prev
        hc._reset_for_tests()
    check(failed_closed, "missing native library fails closed with RuntimeError (no Python fallback)")


check_native_plan()

if "--plan-only" not in sys.argv:
    import rhino3dm as r3
    load("cplane"); load("bridge"); model = load("model"); load("options"); preview = load("preview"); commands = load("commands")

    class Ctx:
        def __init__(self): self.model = model.NarwhalModel(); self.made = []
        def add_geometry(self, g, b, layer_index=None): self.made.append(g); return "id", f"{b}_1"
        def note_change(self, _=None): pass
        def selected_objects(self): return []

    def run(lines):
        c = Ctx(); cmd = commands.HandleCurveCmd(); msg, done = cmd.begin(c)
        for line in lines:
            if done: break
            msg, done = cmd.feed(line, c)
        return c, cmd, msg, done

    values = ["0,0,0", "1,0,0", "3,2,0", "4,2,0", "6,0,0", "7,0,0", ""]
    ctx, cmd, msg, done = run(values); curve = ctx.made[0] if ctx.made else None
    check(done and curve and curve.Degree == 3 and not curve.IsRational and not curve.IsPolyline() and "C1 cubic" in msg, "HandleCurve commits one genuine non-rational cubic NURBS")
    check(curve and curve.PointAtStart.DistanceTo(r3.Point3d(0, 0, 0)) < 1e-12 and curve.PointAtEnd.DistanceTo(r3.Point3d(6, 0, 0)) < 1e-12, "curve starts and ends on picked anchors")
    left = curve.DerivativeAt(.5 - 1e-8, 1)[1]; right = curve.DerivativeAt(.5 + 1e-8, 1)[1]; dot = left.X * right.X + left.Y * right.Y + left.Z * right.Z; ll = math.sqrt(left.X**2 + left.Y**2 + left.Z**2); rr = math.sqrt(right.X**2 + right.Y**2 + right.Z**2)
    check(dot / (ll * rr) > 1 - 1e-8 and abs(ll - rr) / max(ll, rr) < 1e-6, "shared handle makes the internal join parametrically C1")
    ctx, cmd, msg, done = run(["0,0,0", "1,0,0", "3,2,0", "4,2,0", "Undo", ""])
    check(done and not ctx.made and "handle for every" in msg, "Undo reverses the last pick and incomplete pairs refuse")
    ctx, cmd, msg, done = run(["0,0,0", "1,0,0", "3,2,0", "4,2,0", "Close"])
    check(done and ctx.made and ctx.made[0].IsClosed, "Close creates a closed handle curve")
    ctx, cmd, msg, done = run(["PersistentClose"]); check(not done and "not implemented yet" in msg, "PersistentClose refuses explicitly")
    # AutoClose (#42): a curve point within the document tolerance of the first closes it
    ctx, cmd, msg, done = run(["AutoClose=Yes", "0,0,0", "1,0,0", "3,2,0", "4,2,0", "6,0,0", "7,0,0", "0.000001,0,0"])
    c = ctx.made[0] if ctx.made else None
    check(done and c is not None and c.IsClosed and "not implemented" not in msg, f"AutoClose: an anchor on the first one closes the curve ({msg!r})")
    check(c is not None and len(c.Points) == 10, "AutoClose: the closing pick is not kept, three anchors give three spans")
    if c is not None:
        a = c.DerivativeAt(c.Domain.T0, 1)[1]; b = c.DerivativeAt(c.Domain.T1, 1)[1]
        check(a.DistanceTo(b) < 1e-9, "AutoClose: the seam reuses the first handle and is C1, as Close is")
    ctx, cmd, msg, done = run(["AutoClose=Yes", "0,0,0", "1,0,0", "3,2,0", "4,2,0", "0.5,0,0"])
    check(not done and not ctx.made, "AutoClose: a curve point away from the first just continues")
    ctx, cmd, msg, done = run(["0,0,0", "1,0,0", "3,2,0", "4,2,0", "0,0,0", "1,1,0", ""])
    check(done and ctx.made and len(ctx.made[0].Points) == 7, "without AutoClose that pick is kept as a third anchor: two spans, not a C1 loop")
    ctx, cmd, msg, done = run(["AutoClose=Yes", "0,0,0", "0,0,0"])
    check(not done and not ctx.made, "AutoClose: a HANDLE on the first anchor does not close")
    ctx, cmd, msg, done = run(["Sharp"]); check(not done and "not implemented yet" in msg, "Sharp still refuses explicitly")
    check("handlecurve" in commands.COMMANDS, "HandleCurve is registered")
    rows = preview.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0)], (6, 0, 0), commands.cplane.WORLD_TOP)
    check(len(rows) == 2 and len(rows[1]) == 17 and rows[1][0] == (0.0, 0.0, 0.0), "live HandleCurve preview shows the committed Bézier span and next pick guide")

for ok, label in checks:
    print(f"[{'PASS' if ok else 'FAIL'}] {label}")
f = sum(not x for x, _ in checks)
print(f"\n{len(checks)-f}/{len(checks)} passed")
raise SystemExit(1 if f else 0)
