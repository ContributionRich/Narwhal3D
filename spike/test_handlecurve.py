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

    # SharpClosed (#42 / #198) seam math and degenerate closing span fallbacks/refusals.
    teardrop = [(0, 0, 0), (1, 2, 0), (4, 0, 0), (4, -2, 0)]
    sc_ctrls, sc_knots, sc_segs = hc.plan_handle_curve(teardrop, seam_mode="sharp")
    check(sc_segs == 2 and len(sc_ctrls) == 7 and sc_ctrls[0] == (0.0, 0.0, 0.0)
          and sc_ctrls[-1] == (0.0, 0.0, 0.0)
          and math.dist(sc_ctrls[5], (4.0 / 3.0, -2.0 / 3.0, 0.0)) < 1e-12
          and sc_ctrls[2] == (4.0, 2.0, 0.0)
          and sc_knots == (0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0),
          "SharpClosed 2-anchor teardrop sets C_{3n-1} = (2*A0 + H_{n-1})/3 and keeps interior C1")

    loop3 = [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0), (2, -3, 0), (0, -3, 0)]
    sc3_ctrls, sc3_knots, sc3_segs = hc.plan_handle_curve(loop3, seam_mode="sharp")
    check(sc3_segs == 3 and len(sc3_ctrls) == 10
          and math.dist(sc3_ctrls[8], (0.0, -1.0, 0.0)) < 1e-12
          and sc3_knots == (0.0, 0.0, 0.0, 1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 1.0, 1.0, 1.0),
          "SharpClosed 3-anchor loop computes expected closing incoming handle")

    fb_ctrls, _fb_knots, fb_segs = hc.plan_handle_curve([(0, 0, 0), (1, 0, 0), (3, 3, 0), (0, 0, 0)], seam_mode="sharp")
    check(fb_segs == 2 and math.dist(fb_ctrls[5], (1.0, 1.0, 0.0)) < 1e-12,
          "SharpClosed degenerate closing handle falls back to A_{n-1}")

    try:
        hc.plan_handle_curve([(0, 0, 0), (1, 0, 0), (0, 0, 0), (0, 0, 0)], seam_mode="sharp")
        deg_msg = ""
    except ValueError as exc:
        deg_msg = str(exc)
    check("degenerate" in deg_msg, f"SharpClosed double-degenerate closing span is refused: {deg_msg!r}")

    for bad_mode in ("bogus", True):
        try:
            hc.plan_handle_curve(teardrop, seam_mode=bad_mode)
            bad_mode_ok = False
        except ValueError:
            bad_mode_ok = True
        check(bad_mode_ok, f"rejects invalid seam_mode {bad_mode!r}")

    # Rust state machine parity via DLL: prompt gating, PersistentClose, Sharp, AutoClose, Enter, Undo.
    check(hc.query_state([], persistent_close=False) == (hc.PROMPT_CURVE_POINT, False, hc.SEAM_NONE),
          "state_v1 empty session -> Curve point, cannot close")
    check(hc.query_state([(0, 0, 0), (1, 0, 0), (3, 2, 0)], persistent_close=True) == (hc.PROMPT_HANDLE_LOCATION, False, hc.SEAM_NONE),
          "state_v1 pending H1 with PersistentClose -> Handle location, preview not closed yet")
    check(hc.query_state(teardrop, persistent_close=True) == (hc.PROMPT_NEXT_CURVE_POINT, True, hc.SEAM_SMOOTH_CLOSED),
          "state_v1 >=2 pairs with PersistentClose -> Next curve point, can_close, SmoothClosed preview")
    for act in (hc.ACTION_CLOSE, hc.ACTION_SHARP):
        rc_early, _pk, _cc, _ps, done_early, _cs, _kp = hc.step_state([], act)
        check(rc_early == -7 and not done_early, f"state_v1 early action {act} on empty refuses non-terminatingly")
        rc_pend, _pk, _cc, _ps, done_pend, _cs, _kp = hc.step_state([(0, 0, 0), (1, 0, 0), (3, 2, 0)], act)
        check(rc_pend == -6 and not done_pend, f"state_v1 action {act} with pending anchor refuses non-terminatingly")

    rc_enter_pend, _pk, _cc, _ps, done_enter_pend, _cs, _kp = hc.step_state([(0, 0, 0), (1, 0, 0), (3, 2, 0)], hc.ACTION_ENTER)
    check(rc_enter_pend == -6 and done_enter_pend, "state_v1 Enter with pending anchor refuses terminally")
    rc_enter_few, _pk, _cc, _ps, done_enter_few, _cs, _kp = hc.step_state([(0, 0, 0), (1, 0, 0)], hc.ACTION_ENTER, persistent_close=True)
    check(rc_enter_few == -7 and done_enter_few, "state_v1 Enter with 1 pair refuses terminally even under PersistentClose")
    rc_auto, _pk, _cc, _ps, done_auto, cs_auto, keep_auto = hc.step_state(
        teardrop, hc.ACTION_PICK_POINT, event_point=(0.005, 0, 0), auto_close=True, persistent_close=True, auto_close_tol=0.01)
    check(rc_auto == 0 and done_auto and cs_auto == hc.SEAM_SMOOTH_CLOSED and not keep_auto,
          "state_v1 AutoClose fires on anchor near A0 without keeping closing pick")

    # Preview module parity (no rhino3dm required): open, PersistentClose, mid-pair cursor preview.
    load("cplane")
    opts_mod = load("options")
    preview_mod = load("preview")

    def prompt_tokens(prompt_text):
        inner = prompt_text.split("(", 1)[1].rsplit(")", 1)[0]
        return inner.split()

    # Option prompt gating parity via options.py + DLL (no rhino3dm required).
    all_opts = (
        opts_mod.Option("AutoClose", opts_mod.TOGGLE, default=False),
        opts_mod.Option("PersistentClose", opts_mod.TOGGLE, default=False),
        opts_mod.Option("Close", opts_mod.MODE),
        opts_mod.Option("Sharp", opts_mod.MODE),
        opts_mod.Option("Undo", opts_mod.MODE),
    )
    gated_opts = tuple(o for o in all_opts if o.name not in ("Close", "Sharp"))
    p_hidden = opts_mod.format_prompt("Curve point:", gated_opts, {"AutoClose": False, "PersistentClose": False})
    check("Close" not in prompt_tokens(p_hidden) and "Sharp" not in prompt_tokens(p_hidden)
          and "PersistentClose=No" in prompt_tokens(p_hidden),
          f"gated prompt hides standalone Close/Sharp tokens: {p_hidden!r}")
    p_shown = opts_mod.format_prompt("Next curve point:", all_opts, {"AutoClose": False, "PersistentClose": True})
    check("Close" in prompt_tokens(p_shown) and "Sharp" in prompt_tokens(p_shown)
          and "PersistentClose=Yes" in prompt_tokens(p_shown),
          f"closable prompt includes standalone Close/Sharp tokens: {p_shown!r}")
    plane = sys.modules["narwhal3d.cplane"].WORLD_TOP
    cmd_pc = types.SimpleNamespace(opt={"PersistentClose": True})
    cmd_open = types.SimpleNamespace(opt={"PersistentClose": False})
    check(preview_mod.segments("HandleCurve", [], (1, 0, 0), plane, cmd=cmd_pc) == [],
          "preview_handlecurve with 0 picks draws nothing")
    rows_h0 = preview_mod.segments("HandleCurve", [(0, 0, 0)], (1, 0, 0), plane, cmd=cmd_pc)
    check(len(rows_h0) == 1 and rows_h0[0] == [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)],
          "preview_handlecurve at (0, A0) shows guide line only")
    rows_h1 = preview_mod.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0)], (4, 2, 0), plane, cmd=cmd_pc)
    check(len(rows_h1) == 2 and len(rows_h1[1]) == 17 and rows_h1[1][-1] == (3.0, 2.0, 0.0),
          "preview_handlecurve at (1, A1) with PersistentClose=Yes stays open 1-span candidate")
    rows_pc2 = preview_mod.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0)], (6, 0, 0), plane, cmd=cmd_pc)
    check(len(rows_pc2) == 2 and len(rows_pc2[1]) == 33 and rows_pc2[1][0] == (0.0, 0.0, 0.0) and rows_pc2[1][-1] == (0.0, 0.0, 0.0),
          "preview_handlecurve at 2 pairs with PersistentClose=Yes closes live preview loop")
    rows_mid_a = preview_mod.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0), (6, 0, 0)], (7, 0, 0), plane, cmd=cmd_pc)
    rows_mid_b = preview_mod.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0), (6, 0, 0)], (7, 2, 0), plane, cmd=cmd_pc)
    check(len(rows_mid_a) == 2 and len(rows_mid_a[1]) == 49 and rows_mid_a[1][0] == rows_mid_a[1][-1] == (0.0, 0.0, 0.0)
          and rows_mid_a[1] != rows_mid_b[1],
          "preview_handlecurve mid-pair Handle location dynamically updates closed loop with cursor")
    rows_disarmed = preview_mod.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0)], (6, 0, 0), plane, cmd=cmd_open)
    check(len(rows_disarmed) == 2 and len(rows_disarmed[1]) == 17 and rows_disarmed[1][-1] == (3.0, 2.0, 0.0),
          "preview_handlecurve reverts to Open when PersistentClose=No")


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

    def prompt_tokens(prompt_text):
        inner = prompt_text.split("(", 1)[1].rsplit(")", 1)[0]
        return inner.split()

    # Early Close and Sharp refuse non-terminatingly and preserve collected picks.
    cmd_early = commands.HandleCurveCmd()
    ctx_early = Ctx()
    cmd_early.begin(ctx_early)
    early_toks = prompt_tokens(cmd_early.prompt)
    check("Close" not in early_toks and "Sharp" not in early_toks and "PersistentClose=No" in early_toks,
          f"initial HandleCurve prompt hides Close/Sharp and renders PersistentClose=No: {cmd_early.prompt!r}")
    for opt_name in ("Close", "Sharp"):
        m_early, d_early = cmd_early.feed(opt_name, ctx_early)
        check(not d_early and "at least 2" in m_early, f"early {opt_name} at 0 pairs refuses non-terminatingly: {m_early!r}")
    for pt in ("0,0,0", "1,0,0", "3,2,0"):
        cmd_early.feed(pt, ctx_early)
    for opt_name in ("Close", "Sharp"):
        m_pend, d_pend = cmd_early.feed(opt_name, ctx_early)
        check(not d_pend and "pick a handle" in m_pend and len(cmd_early.args) == 3,
              f"early {opt_name} with pending anchor refuses non-terminatingly and preserves picks: {m_pend!r}")
    cmd_early.feed("4,2,0", ctx_early)
    closable_toks = prompt_tokens(cmd_early.prompt)
    check("Close" in closable_toks and "Sharp" in closable_toks,
          f"Close and Sharp appear once 2 pairs are complete: {cmd_early.prompt!r}")
    m_done, d_done = cmd_early.feed("", ctx_early)
    check(d_done and len(ctx_early.made) == 1 and not ctx_early.made[0].IsClosed,
          f"session remains valid and commits open curve after early Close/Sharp refusals: {m_done!r}")

    # PersistentClose (#42 / #198): toggle, 2-pair threshold, continuation, disarm, Undo, Enter.
    cmd_pc = commands.HandleCurveCmd()
    ctx_pc = Ctx()
    cmd_pc.begin(ctx_pc)
    m_tog, d_tog = cmd_pc.feed("PersistentClose", ctx_pc)
    check(not d_tog and cmd_pc.opt["PersistentClose"] is True and "PersistentClose=Yes" in prompt_tokens(cmd_pc.prompt),
          f"bare PersistentClose flips No -> Yes without ending command: {m_tog!r}")
    for pt in ("0,0,0", "1,0,0", "3,2,0"):
        cmd_pc.feed(pt, ctx_pc)
    pending_toks = prompt_tokens(cmd_pc.prompt)
    check("Close" not in pending_toks and "Sharp" not in pending_toks,
          "Close/Sharp remain hidden while H1 is pending even with PersistentClose=Yes")
    cmd_pc.feed("4,2,0", ctx_pc)
    ready_toks = prompt_tokens(cmd_pc.prompt)
    check("Close" in ready_toks and "Sharp" in ready_toks,
          "Close/Sharp appear as soon as pair 2 completes")
    # Undo below 2 pairs keeps PersistentClose=Yes and hides Close/Sharp again.
    m_undo, d_undo = cmd_pc.feed("Undo", ctx_pc)
    undo_toks = prompt_tokens(cmd_pc.prompt)
    check(not d_undo and cmd_pc.opt["PersistentClose"] is True
          and "Close" not in undo_toks and "Sharp" not in undo_toks and len(cmd_pc.args) == 3,
          f"Undo drops back to Handle location while keeping PersistentClose=Yes: {m_undo!r}")
    cmd_pc.feed("4,2,0", ctx_pc)
    cmd_pc.feed("6,0,0", ctx_pc)
    cmd_pc.feed("7,0,0", ctx_pc)
    m_pc_enter, d_pc_enter = cmd_pc.feed("", ctx_pc)
    c_pc = ctx_pc.made[0] if ctx_pc.made else None
    check(d_pc_enter and c_pc is not None and c_pc.IsClosed and not c_pc.IsPeriodic and len(c_pc.Points) == 10 and "C1 cubic" in m_pc_enter,
          f"PersistentClose=Yes + Enter commits clamped C1 closed loop with 3 pairs: {m_pc_enter!r}")
    if c_pc is not None:
        da = c_pc.DerivativeAt(c_pc.Domain.T0, 1)[1]
        db = c_pc.DerivativeAt(c_pc.Domain.T1, 1)[1]
        check(da.DistanceTo(db) < 1e-9, "PersistentClose committed curve is C1 across the seam")

    # Disarming PersistentClose=No reverts to open commit on Enter.
    ctx_dis, _c_dis, m_dis, d_dis = run(["PersistentClose=Yes", "0,0,0", "1,0,0", "3,2,0", "4,2,0", "PersistentClose=No", ""])
    check(d_dis and len(ctx_dis.made) == 1 and not ctx_dis.made[0].IsClosed,
          f"PersistentClose=No disarms back to open curve: {m_dis!r}")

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

    # Sharp (#42 / #198): closes with G0 kink, non-periodic clamped NURBS, non-zero seam derivatives.
    ctx_sh, _cmd_sh, msg_sh, done_sh = run(["PersistentClose=Yes", "0,0,0", "1,2,0", "4,0,0", "4,-2,0", "Sharp"])
    c_sh = ctx_sh.made[0] if ctx_sh.made else None
    check(done_sh and c_sh is not None and c_sh.IsValid and c_sh.IsClosed and not c_sh.IsPeriodic and "sharp closed cubic" in msg_sh,
          f"Sharp closes with a clamped non-periodic NURBS even with PersistentClose=Yes: {msg_sh!r}")
    if c_sh is not None:
        d_start = c_sh.DerivativeAt(c_sh.Domain.T0, 1)[1]
        d_end = c_sh.DerivativeAt(c_sh.Domain.T1, 1)[1]
        l_start = math.sqrt(d_start.X ** 2 + d_start.Y ** 2 + d_start.Z ** 2)
        l_end = math.sqrt(d_end.X ** 2 + d_end.Y ** 2 + d_end.Z ** 2)
        if l_start > 1e-6 and l_end > 1e-6:
            cos_kink = max(-1.0, min(1.0, (d_start.X * d_end.X + d_start.Y * d_end.Y + d_start.Z * d_end.Z) / (l_start * l_end)))
            theta = math.acos(cos_kink)
            kink_ok = abs(theta - math.pi / 2.0) < 1e-9
        else:
            theta = float("nan")
            kink_ok = False
        check(kink_ok,
              f"Sharp 2-anchor teardrop has non-zero seam derivatives and pi/2 kink angle ({theta:.6f})")
        t_mid = 0.5 * (c_sh.Domain.T0 + c_sh.Domain.T1)
        jl = c_sh.DerivativeAt(t_mid - 1e-8, 1)[1]
        jr = c_sh.DerivativeAt(t_mid + 1e-8, 1)[1]
        check(jl.DistanceTo(jr) < 1e-5, "Sharp curve retains C1 continuity at interior anchor")

    # Sharp on degenerate closing span refuses non-terminatingly and preserves picks.
    # The degenerate (anchor == handle == first anchor) pair follows a real span: if it were the
    # SECOND anchor, the recovered curve would pass back through its start one third of the way
    # along and openNURBS IsClosed (which samples interior points) could never report it closed.
    cmd_deg = commands.HandleCurveCmd()
    ctx_deg = Ctx()
    cmd_deg.begin(ctx_deg)
    for pt in ("0,0,0", "1,0,0", "3,0,0", "4,-1,0", "0,0,0", "0,0,0"):
        cmd_deg.feed(pt, ctx_deg)
    m_deg, d_deg = cmd_deg.feed("Sharp", ctx_deg)
    check(not d_deg and "degenerate" in m_deg and len(cmd_deg.args) == 6 and not ctx_deg.made,
          f"Sharp double-degenerate span refuses non-terminatingly and preserves picks: {m_deg!r}")
    cmd_deg.feed("2,-2,0", ctx_deg)
    cmd_deg.feed("1,-2,0", ctx_deg)
    m_rec, d_rec = cmd_deg.feed("Sharp", ctx_deg)
    check(d_rec and len(ctx_deg.made) == 1 and ctx_deg.made[0].IsClosed,
          f"session recovers after degenerate Sharp refusal and commits after adding another pair: {m_rec!r}")

    # One Undo step invariant: picks, toggles, and refusals leave 0 committed undo records; commit creates 1.
    class UndoCtx(Ctx):
        def __init__(self):
            super().__init__()
            self.records = []
            self._open = None

        def begin_undo(self, label):
            self._open = [label, 0]

        def note_change(self, _=None):
            if self._open is not None:
                self._open[1] += 1

        def end_undo(self):
            if self._open is not None and self._open[1] > 0:
                self.records.append(tuple(self._open))
            self._open = None

        def add_geometry(self, g, b, layer_index=None):
            res = super().add_geometry(g, b, layer_index=layer_index)
            self.note_change()
            return res

    uctx = UndoCtx()
    ucmd = commands.HandleCurveCmd()
    ucmd.begin(uctx)
    for step_text in ("PersistentClose=Yes", "Sharp", "0,0,0", "1,2,0", "4,0,0", "4,-2,0"):
        ucmd.feed(step_text, uctx)
    check(uctx.records == [], "picks, toggles, and non-terminating refusals record zero document undo steps")
    _umsg, ud = ucmd.feed("Sharp", uctx)
    check(ud and uctx.records == [("HandleCurve", 1)] and len(uctx.made) == 1,
          "final Sharp commit records exactly one HandleCurve undo step")

    check("handlecurve" in commands.COMMANDS, "HandleCurve is registered")
    rows = preview.segments("HandleCurve", [(0, 0, 0), (1, 0, 0), (3, 2, 0), (4, 2, 0)], (6, 0, 0), commands.cplane.WORLD_TOP)
    check(len(rows) == 2 and len(rows[1]) == 17 and rows[1][0] == (0.0, 0.0, 0.0), "live HandleCurve preview shows the committed Bézier span and next pick guide")

for ok, label in checks:
    print(f"[{'PASS' if ok else 'FAIL'}] {label}")
f = sum(not x for x, _ in checks)
print(f"\n{len(checks)-f}/{len(checks)} passed")
raise SystemExit(1 if f else 0)
