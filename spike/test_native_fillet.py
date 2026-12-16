"""Focused DLL adapter tests for `narwhal3d/native_fillet.py` (`curve_fillet.rs`).

Tests every C ABI export in `native/pure_core/src/curve_fillet.rs` directly through
`narwhal3d/native_fillet.py` against independent closed-form expectations, geometric
refusals, and the required-library named error contract (no Python fallback).

Run: python3 spike/test_native_fillet.py
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import types

def _xyz3(p):
    return (p.X, p.Y, p.Z)


ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules.setdefault("narwhal3d", pkg)

spec = importlib.util.spec_from_file_location(
    "narwhal3d.native_fillet", os.path.join(ROOT, "narwhal3d", "native_fillet.py")
)
nf = importlib.util.module_from_spec(spec)
sys.modules["narwhal3d.native_fillet"] = nf
spec.loader.exec_module(nf)

checks = 0
failures: list[str] = []


def check(cond: bool, label: str) -> None:
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def pt_close(a, b, tol=1e-10) -> bool:
    return math.dist(a, b) <= tol


def raises(exc_type, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except exc_type as exc:
        return str(exc)
    return None


XY_PLANE = ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))

print("-- line/line fillet --")
theta = math.pi / 3.0
r = 2.0
sol = nf.fillet_lines(
    (0.0, 0.0, 0.0),
    (10.0, 0.0, 0.0),
    (0.0, 0.0, 0.0),
    (10.0 * math.cos(theta), 10.0 * math.sin(theta), 0.0),
    r,
)
exp_tan = r / math.tan(theta / 2.0)
exp_c = (2.0 * math.sqrt(3.0), 2.0, 0.0)
check(pt_close(sol.centre, exp_c), f"60-deg bisector centre at r/sin(theta/2): {sol.centre}")
check(pt_close(sol.t1, (exp_tan, 0.0, 0.0)), f"60-deg t1: {sol.t1}")
check(
    pt_close(sol.t2, (exp_tan * math.cos(theta), exp_tan * math.sin(theta), 0.0)),
    f"60-deg t2: {sol.t2}",
)
check(abs(math.dist(sol.centre, sol.mid) - r) < 1e-12, "arc mid lies at exact radius")

msg = raises(ValueError, nf.fillet_lines, (0, 0, 0), (3, 0, 0), (0, 0, 0), (0, 3, 0), 5.0)
check(msg is not None and "too large" in msg, f"radius too large refused ({msg!r})")
msg = raises(ValueError, nf.fillet_lines, (0, 0, 0), (10, 0, 0), (0, 2, 0), (10, 2, 0), 1.0)
check(msg is not None and "parallel" in msg, f"parallel lines refused ({msg!r})")
msg = raises(ValueError, nf.fillet_lines, (0, 0, 0), (10, 0, 0), (0, 0, 0), (0, 10, 0), 0.0)
check(msg is not None and "positive" in msg, f"zero radius refused ({msg!r})")

print("\n-- line/line chamfer --")
ch = nf.chamfer_lines((0, 0, 0), (10, 0, 0), (0, 0, 0), (0, 10, 0), 2.0, 3.0)
check(pt_close(ch.t1, (2.0, 0.0, 0.0)) and pt_close(ch.t2, (0.0, 3.0, 0.0)),
      f"two-distance chamfer endpoints: {ch.t1}, {ch.t2}")
msg = raises(ValueError, nf.chamfer_lines, (0, 0, 0), (3, 0, 0), (0, 0, 0), (0, 3, 0), 4.0, 1.0)
check(msg is not None and "exceed" in msg, f"chamfer distance > arm refused ({msg!r})")

print("\n-- primitive/primitive closed-form fillet --")
circle = ("circle", (0.0, 0.0, 0.0), 5.0, XY_PLANE)
line = ("line", (0.0, 6.0, 0.0), (10.0, 6.0, 0.0))
pf = nf.fillet_primitives(circle, line, 1.0)
s11 = math.sqrt(11.0)
check(pt_close(pf.centre, (s11, 5.0, 0.0)), f"line/circle centre: {pf.centre}")
check(pt_close(pf.ta3, (5.0 * s11 / 6.0, 25.0 / 6.0, 0.0)), f"circle tangent: {pf.ta3}")
check(pt_close(pf.tb3, (s11, 6.0, 0.0)), f"line tangent: {pf.tb3}")

arc0 = ("arc", (0.0, 0.0, 0.0), 5.0, XY_PLANE, 0.0, math.pi / 2.0)
arc1 = ("arc", (11.0, 0.0, 0.0), 5.0, XY_PLANE, math.pi / 2.0, math.pi)
aa = nf.fillet_primitives(arc0, arc1, 1.0)
yc = math.sqrt(36.0 - 5.5 * 5.5)
check(pt_close(aa.centre, (5.5, yc, 0.0)), f"arc/arc centre: {aa.centre}")
check(pt_close(aa.ta3, (5.0 * 5.5 / 6.0, 5.0 * yc / 6.0, 0.0)), f"arc0 tangent: {aa.ta3}")
check(pt_close(aa.tb3, (11.0 - 5.0 * 5.5 / 6.0, 5.0 * yc / 6.0, 0.0)), f"arc1 tangent: {aa.tb3}")

cands = nf.primitive_candidates(circle, line, 1.0)
check(len(cands) >= 1 and any(pt_close(c.centre, (s11, 5.0, 0.0)) for c in cands),
      f"primitive_candidates returns valid candidate ({len(cands)})")

inner = ("circle", (0.0, 0.0, 0.0), 3.0, XY_PLANE)
msg = raises(ValueError, nf.fillet_primitives, circle, inner, 1.0)
check(msg is not None and "concentric" in msg, f"concentric circles refused ({msg!r})")

print("\n-- ExtendArcsBy=Line primitive fillet & chamfer (#503) --")
short_arc = ("arc", (0.0, 0.0, 0.0), 10.0, XY_PLANE, 0.0, math.pi / 2.0)
far_line = ("line", (-5.0, 20.0, 0.0), (-5.0, 30.0, 0.0))
# BH-0018: ExtendArcsBy=Arc (the default) runs the arc on along its circle (r kept).
farc = nf.fillet_primitives_ext(short_arc, far_line, 1.0, 1e-7, "Arc")
check(pt_close(farc.centre, (-4.0, math.sqrt(105.0), 0.0), 1e-9)
      and abs(math.dist(farc.ta3, (0.0, 0.0, 0.0)) - 10.0) < 1e-9
      and farc.ext_mode_a == nf.EXT_MODE_ARC_END_ARC
      and abs(math.dist(farc.ext_anchor_a, (0.0, 0.0, 0.0)) - 10.0) < 1e-9,
      f"ExtendArcsBy=Arc extends along the circle: {farc}")

fext = nf.fillet_primitives_ext(short_arc, far_line, 1.0, 1e-7, "Line")
check(pt_close(fext.centre, (-4.0, 11.0, 0.0), 1e-9), f"ExtendArcsBy=Line fillet centre (-4, 11): {fext.centre}")
check(pt_close(fext.ta3, (-4.0, 10.0, 0.0), 1e-9), f"ExtendArcsBy=Line fillet ta3 (-4, 10): {fext.ta3}")
check(pt_close(fext.tb3, (-5.0, 11.0, 0.0), 1e-9), f"ExtendArcsBy=Line fillet tb3 (-5, 11): {fext.tb3}")
check(
    fext.ext_mode_a == nf.EXT_MODE_ARC_END_LINE
    and pt_close(fext.ext_anchor_a, (0.0, 10.0, 0.0), 1e-12)
    and fext.ext_mode_b == nf.EXT_MODE_NONE,
    f"ExtendArcsBy=Line fillet ext metadata: mode_a={fext.ext_mode_a}, anchor_a={fext.ext_anchor_a}",
)

cext = nf.chamfer_primitives_ext(short_arc, far_line, 1.0, 1.0, 1e-7, "Line")
check(pt_close(cext.pa3, (-4.0, 10.0, 0.0), 1e-9), f"ExtendArcsBy=Line chamfer pa3 (-4, 10): {cext.pa3}")
check(pt_close(cext.pb3, (-5.0, 11.0, 0.0), 1e-9), f"ExtendArcsBy=Line chamfer pb3 (-5, 11): {cext.pb3}")
check(
    cext.ext_mode_a == nf.EXT_MODE_ARC_END_LINE
    and pt_close(cext.ext_anchor_a, (0.0, 10.0, 0.0), 1e-12)
    and cext.ext_mode_b == nf.EXT_MODE_NONE,
    f"ExtendArcsBy=Line chamfer ext metadata: mode_a={cext.ext_mode_a}, anchor_a={cext.ext_anchor_a}",
)

start_line = ("line", (20.0, -5.0, 0.0), (30.0, -5.0, 0.0))
fstart = nf.fillet_primitives_ext(short_arc, start_line, 1.0, 1e-7, "Line")
check(
    pt_close(fstart.centre, (11.0, -4.0, 0.0), 1e-9)
    and pt_close(fstart.ta3, (10.0, -4.0, 0.0), 1e-9)
    and fstart.ext_mode_a == nf.EXT_MODE_ARC_START_LINE
    and pt_close(fstart.ext_anchor_a, (10.0, 0.0, 0.0), 1e-12)
    and fstart.ext_mode_b == nf.EXT_MODE_NONE,
    f"ExtendArcsBy=Line fillet at arc START: mode_a={fstart.ext_mode_a}, centre={fstart.centre}",
)
cstart = nf.chamfer_primitives_ext(short_arc, start_line, 1.0, 1.0, 1e-7, "Line")
check(
    pt_close(cstart.pa3, (10.0, -4.0, 0.0), 1e-9)
    and pt_close(cstart.pb3, (11.0, -5.0, 0.0), 1e-9)
    and cstart.ext_mode_a == nf.EXT_MODE_ARC_START_LINE
    and pt_close(cstart.ext_anchor_a, (10.0, 0.0, 0.0), 1e-12)
    and cstart.ext_mode_b == nf.EXT_MODE_NONE,
    f"ExtendArcsBy=Line chamfer at arc START: mode_a={cstart.ext_mode_a}, pa3={cstart.pa3}",
)

msg = raises(ValueError, nf.fillet_primitives_ext, short_arc, far_line, 1.0, 1e-7, "Smooth")
check(msg is not None and "ExtendArcsBy" in msg, f"invalid ExtendArcsBy rejected ({msg!r})")
msg = raises(ValueError, nf.chamfer_primitives_ext, short_arc, far_line, 999.0, 1.0, 1e-7, "Line")
check(msg is not None and "exceed" in msg, f"chamfer dist > arm rejected ({msg!r})")

print("\n-- general NURBS Newton fillet & chamfer --")
knots = [0.0, 0.0, 1.0, 1.0]
cvs_a = [0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0, 10.0, -3.0, 0.0, 1.0]
cvs_b = [0.0, 0.0, 0.0, 1.0, 0.0, 5.0, 0.0, 1.0, -3.0, 10.0, 0.0, 1.0]
gf = nf.fillet_general_nurbs(3, knots, cvs_a, False, False, 3, knots, cvs_b, False, False, 1.5)
check(
    abs(math.dist(gf.centre, gf.fa3) - 1.5) <= 1e-6
    and abs(math.dist(gf.centre, gf.fb3) - 1.5) <= 1e-6
    and abs(math.dist(gf.centre, gf.mid) - 1.5) <= 1e-6,
    f"general NURBS Newton converges to R=1.5 within 1e-6 ({gf.centre})",
)
msg = raises(
    ValueError,
    nf.fillet_general_nurbs,
    3, knots, cvs_a, False, False,
    3, knots, cvs_b, False, False,
    50.0,
)
check(msg is not None and "Newton" in msg, f"Newton non-convergence refused by name ({msg!r})")

lin_knots = [0.0, 1.0]
lin_a = [0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0]
lin_b = [0.0, 0.0, 0.0, 1.0, 0.0, 10.0, 0.0, 1.0]
gc = nf.chamfer_general_nurbs(
    2, lin_knots, lin_a, False, False,
    2, lin_knots, lin_b, False, False,
    [((0.0, 0.0, 0.0), 0.0, 0.0)],
    2.5,
    4.0,
)
check(pt_close(gc.pa3, (2.5, 0.0, 0.0), 1e-9) and pt_close(gc.pb3, (0.0, 4.0, 0.0), 1e-9),
      f"general NURBS chamfer walk-back: {gc.pa3}, {gc.pb3}")

print("\n-- joined-curve pick & adjacent-pair selection --")
starts = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)]
ends = [(10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)]
pair = nf.pick_corner([0.0, 1.0, 10.0], [0.0, 0.5, 10.0], False, starts, ends, (9.0, 0, 0), (9.5, 0, 0))
check(pair == (0, 1), f"same-segment near shared corner resolves to (0, 1): {pair}")
check(nf.validate_adjacent_pair(3, True, 0, 2) == (2, 0), "closed wrap-around orders (2, 0)")
msg = raises(ValueError, nf.validate_adjacent_pair, 3, False, 0, 2)
check(msg is not None and "do not meet" in msg, f"non-adjacent segments refused ({msg!r})")

print("\n-- smooth (G2) NURBS extension fillet & chamfer --")


def _bezier_derivs_at_0(cvs):
    q0, q1, q2, _q3 = cvs
    d1 = tuple(3.0 * (q1[i] - q0[i]) for i in range(3))
    d2 = tuple(6.0 * (q2[i] - 2.0 * q1[i] + q0[i]) for i in range(3))
    return q0, d1, d2


def _bezier_derivs_at_1(cvs):
    _q0, q1, q2, q3 = cvs
    d1 = tuple(3.0 * (q3[i] - q2[i]) for i in range(3))
    d2 = tuple(6.0 * (q3[i] - 2.0 * q2[i] + q1[i]) for i in range(3))
    return q3, d1, d2


def _vec_angle(a, b):
    cx = a[1] * b[2] - a[2] * b[1]
    cy = a[2] * b[0] - a[0] * b[2]
    cz = a[0] * b[1] - a[1] * b[0]
    return math.atan2(math.sqrt(cx * cx + cy * cy + cz * cz), sum(a[i] * b[i] for i in range(3)))


def _curvature_from_derivs(d1, d2):
    s2 = sum(c * c for c in d1)
    s = math.sqrt(s2)
    tan = tuple(c / s for c in d1)
    proj = sum(d2[i] * tan[i] for i in range(3))
    d2_perp = tuple(d2[i] - proj * tan[i] for i in range(3))
    kvec = tuple(c / s2 for c in d2_perp)
    kmag = math.sqrt(sum(c * c for c in kvec))
    return tan, kvec, kmag


cubic_knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
# Degree-3 Bezier stopping at x=4, curving upward:
# Exact closed-form at t=1: P=(4, 1.5, 0), C'(1)=(4.5, 3, 0), C''(1)=(0, 3, 0),
# kappa = 13.5 / 29.25^(3/2).
cubic_a = [
    0.0, 0.0, 0.0, 1.0,
    1.0, 0.0, 0.0, 1.0,
    2.5, 0.5, 0.0, 1.0,
    4.0, 1.5, 0.0, 1.0,
]
vline_knots = [0.0, 1.0]
vline_b = [7.0, -2.0, 0.0, 1.0, 7.0, 10.0, 0.0, 1.0]
orig_p_end = (4.0, 1.5, 0.0)
orig_tan_end, orig_kvec_end, orig_kmag_end = _curvature_from_derivs((4.5, 3.0, 0.0), (0.0, 3.0, 0.0))
expected_kappa = 13.5 / (29.25 ** 1.5)
check(abs(orig_kmag_end - expected_kappa) / expected_kappa < 1e-12,
      "independent closed-form cubic curvature matches formula")

# Line mode (no smooth extension) still refuses short curve
msg = raises(
    ValueError,
    nf.fillet_general_nurbs,
    4, cubic_knots, cubic_a, False, False,
    2, vline_knots, vline_b, False, False,
    1.0,
)
check(msg is not None and "Newton" in msg, f"Line behaviour unchanged (short curve refused: {msg!r})")
# BH-0018: ExtendOtherCurvesBy=Line (default) extends curve A by an exact tangent LINE.
lf = nf.fillet_general_nurbs_smooth(
    4, cubic_knots, cubic_a, False, False,
    2, vline_knots, vline_b, False, False,
    True, False, 1.0, line=True,
)
lc = lf.ext_a.cvs if lf.ext_a is not None else None
check(lc is not None and not lf.ext_a.at_start and lf.ext_b is None
      and math.dist(lc[0], (4.0, 1.5, 0.0)) < 1e-12
      and all(math.dist(lc[i], tuple(lc[0][k] + (lc[3][k] - lc[0][k]) * i / 3 for k in range(3))) < 1e-12
              for i in range(4))
      and abs(math.dist(lf.centre, lf.fa3) - 1.0) < 1e-6 and abs(lf.fb3[0] - 7.0) < 1e-9,
      f"line-extension fillet: collinear exact tangent line, R1 tangent to x=7 ({lf})")

# Smooth fillet extends curve A with exact G2 continuity at joint and tangent fillet arc
sf = nf.fillet_general_nurbs_smooth(
    4, cubic_knots, cubic_a, False, False,
    2, vline_knots, vline_b, False, False,
    True, False, 1.0,
)
check(sf.ext_a is not None and not sf.ext_a.at_start and sf.ext_b is None,
      "smooth fillet returns End extension on curve A only")
ext_p0, ext_d1_0, ext_d2_0 = _bezier_derivs_at_0(sf.ext_a.cvs)
ext_tan_0, ext_kvec_0, ext_kmag_0 = _curvature_from_derivs(ext_d1_0, ext_d2_0)
pos_err = math.dist(orig_p_end, ext_p0)
tan_angle = _vec_angle(orig_tan_end, ext_tan_0)
k_rel = math.dist(orig_kvec_end, ext_kvec_0) / orig_kmag_end
check(pos_err < 1e-12, f"smooth fillet joint G0 position < 1e-12 ({pos_err:.3e})")
check(tan_angle < 1e-9, f"smooth fillet joint G1 tangent angle < 1e-9 ({tan_angle:.3e})")
check(k_rel < 1e-6 and abs(ext_kmag_0 - orig_kmag_end) / orig_kmag_end < 1e-6,
      f"smooth fillet joint G2 curvature rel < 1e-6 ({k_rel:.3e}, ext={ext_kmag_0:.6f}, orig={orig_kmag_end:.6f})")

ext_p1, ext_d1_1, _ = _bezier_derivs_at_1(sf.ext_a.cvs)
ext_tan_1 = tuple(c / math.sqrt(sum(v * v for v in ext_d1_1)) for c in ext_d1_1)
rad_a = tuple((sf.centre[i] - sf.fa3[i]) / math.dist(sf.centre, sf.fa3) for i in range(3))
rad_b = tuple((sf.centre[i] - sf.fb3[i]) / math.dist(sf.centre, sf.fb3) for i in range(3))
check(
    abs(math.dist(sf.centre, sf.fa3) - 1.0) <= 1e-6
    and abs(math.dist(sf.centre, sf.fb3) - 1.0) <= 1e-6
    and math.dist(ext_p1, sf.fa3) < 1e-9
    and abs(sf.fb3[0] - 7.0) < 1e-9
    and abs(sum(ext_tan_1[i] * rad_a[i] for i in range(3))) < 1e-6
    and abs(rad_b[1]) < 1e-6,
    "fillet arc is tangent to smooth extension and to line",
)

# Smooth chamfer on the same input (first verify Line entry point refuses empty hits)
msg = raises(
    ValueError,
    nf.chamfer_general_nurbs,
    4, cubic_knots, cubic_a, False, False,
    2, vline_knots, vline_b, False, False,
    [], 1.0, 1.0,
)
check(msg is not None and "do not meet" in msg, f"chamfer Line behaviour unchanged ({msg!r})")

sc = nf.chamfer_general_nurbs_smooth(
    4, cubic_knots, cubic_a, False, False,
    2, vline_knots, vline_b, False, False,
    [], True, False, 1.0, 1.0,
)
check(sc.ext_a is not None and not sc.ext_a.at_start and sc.ext_b is None,
      "smooth chamfer returns End extension on curve A")
cp0, cd1_0, cd2_0 = _bezier_derivs_at_0(sc.ext_a.cvs)
ctan_0, ckvec_0, ckmag_0 = _curvature_from_derivs(cd1_0, cd2_0)
c_krel = math.dist(orig_kvec_end, ckvec_0) / orig_kmag_end
check(
    math.dist(orig_p_end, cp0) < 1e-12
    and _vec_angle(orig_tan_end, ctan_0) < 1e-9
    and c_krel < 1e-6
    and math.dist(sc.ext_a.cvs[3], sc.pa3) < 1e-9
    and abs(sc.pb3[0] - 7.0) < 1e-9,
    f"smooth chamfer joint G2 and endpoints exact (k_rel={c_krel:.3e})",
)

print("\n-- FilletCmd / ChamferCmd ExtendOtherCurvesBy options (Arc removed, Smooth accepted) --")
opt_spec = importlib.util.spec_from_file_location(
    "narwhal3d.options", os.path.join(ROOT, "narwhal3d", "options.py")
)
opts_mod = importlib.util.module_from_spec(opt_spec)
sys.modules["narwhal3d.options"] = opts_mod
opt_spec.loader.exec_module(opts_mod)

# Verify declarations directly from narwhal3d/commands.py source AST/options when rhino3dm absent,
# or via live FilletCmd/ChamferCmd when rhino3dm is present.
try:
    import rhino3dm as r3
    _HAVE_R3 = True
except ImportError:
    _HAVE_R3 = False

if _HAVE_R3:
    from narwhal3d import commands as _cmds
    from narwhal3d import fillet as _fillet_mod

    for cls_name, cls in (("FilletCmd", _cmds.FilletCmd), ("ChamferCmd", _cmds.ChamferCmd)):
        opt_map = {o.name: o for o in cls.options}
        ext_opt = opt_map["ExtendOtherCurvesBy"]
        check(ext_opt.choices == ("Line", "Smooth") and ext_opt.default == "Line",
              f"{cls_name}.ExtendOtherCurvesBy choices=('Line', 'Smooth'), default='Line'")
        cmd = cls()
        m_arc = opts_mod.match("ExtendOtherCurvesBy=Arc", cls.options)
        check(m_arc.status == opts_mod.INVALID,
              f"{cls_name}: ExtendOtherCurvesBy=Arc is rejected as unknown choice ({m_arc.status})")
        m_smooth = opts_mod.match("ExtendOtherCurvesBy=Smooth", cls.options)
        check(m_smooth.status == opts_mod.SET and m_smooth.value == "Smooth",
              f"{cls_name}: ExtendOtherCurvesBy=Smooth matches SET")
        res_opt = cmd.on_option_set(m_smooth.option, m_smooth.value, None)
        check(res_opt is None or (isinstance(res_opt, tuple) and "not implemented" not in str(res_opt[0])),
              f"{cls_name}: ExtendOtherCurvesBy=Smooth accepted by on_option_set")

    # Full rhino3dm end-to-end fillet & chamfer with ExtendOtherCurvesBy="Smooth"
    crv_a = _fillet_mod._cubic_bezier_nurbs([(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.5, 0.5, 0.0), (4.0, 1.5, 0.0)])
    crv_b = r3.LineCurve(r3.Point3d(7.0, -2.0, 0.0), r3.Point3d(7.0, 10.0, 0.0))
    f_res = _fillet_mod.fillet_curves(crv_a, crv_b, 1.0, trim=True, extend_other="Smooth")
    check(isinstance(f_res.trimmed_a, r3.PolyCurve) and f_res.trimmed_a.SegmentCount == 2,
          "rhino3dm smooth fillet joins extension to original curve as 2-segment PolyCurve")
    c_res = _fillet_mod.chamfer_curves(crv_a, crv_b, 1.0, 1.0, trim=True, extend_other="Smooth")
    check(isinstance(c_res.trimmed_a, r3.PolyCurve) and c_res.trimmed_a.SegmentCount == 2,
          "rhino3dm smooth chamfer joins extension to original curve as 2-segment PolyCurve")
    msg_arc = raises(ValueError, _fillet_mod.fillet_curves, crv_a, crv_b, 1.0, True, 1e-7, "Arc")
    check(msg_arc is not None and "ExtendOtherCurvesBy" in msg_arc,
          f"fillet_curves refuses ExtendOtherCurvesBy='Arc' ({msg_arc!r})")

    # BH-0018: the DEFAULT modes extend. W1-W6: the tangent point falls past the arc, so
    # ExtendArcsBy=Arc runs the arc on along its own circle -- one exact arc, radius kept.
    def _p(t):
        return r3.Point3d(*t)
    arc_main = ((4, 0, 0), (4.2, 1.5, 0), (6, 2, 0))
    arc_short = ((4, 0, 0), (4.15, 0.5, 0), (4.5, 0.8, 0))
    for tag, l0, l1, ap in (
        ("W1", (3.82, -0.94, 0), (6.82, -0.44, 0), arc_main),
        ("W2", (2.75, -1.67, 0), (7.75, -0.17, 0), arc_main),
        ("W3", (4.52, -1.08, 0), (8.52, -0.08, 0), arc_main),
        ("W4", (5.91, -0.84, 0), (8.41, 0.66, 0), arc_main),
        ("W5", (4.8, -0.89, 0), (7.8, 0.11, 0), arc_short),
        ("W6", (4.67, -0.52, 0), (7.67, 0.48, 0), arc_short),
    ):
        src = r3.Arc(_p(ap[0]), _p(ap[1]), _p(ap[2]))
        res = _fillet_mod.fillet_curves(r3.LineCurve(_p(l0), _p(l1)), r3.NurbsCurve.CreateFromArc(src), 1.0)
        got = res.trimmed_b.TryGetArc() if hasattr(res.trimmed_b, "TryGetArc") else None
        ends = [_xyz3(res.trimmed_b.PointAtStart), _xyz3(res.trimmed_b.PointAtEnd)]
        fil = [_xyz3(res.curve.PointAtStart), _xyz3(res.curve.PointAtEnd)]
        tb = min(fil, key=lambda q: min(math.dist(q, e) for e in ends))
        kept = min(math.dist(_xyz3(o), e) for o in (src.StartPoint, src.EndPoint) for e in ends)
        check(got is not None and not got.IsCircle
              and math.dist(_xyz3(got.Center), _xyz3(src.Center)) < 1e-9
              and abs(got.Radius - src.Radius) < 1e-9
              and got.AngleDegrees > src.AngleDegrees + 1e-6
              and min(math.dist(tb, e) for e in ends) < 1e-9 and kept < 1e-9
              # the original arc plus the short run on to the tangent point, nothing else
              and abs(got.Length - src.Length - src.Radius * 2 * math.asin(min(1.0, min(
                  math.dist(tb, _xyz3(o)) for o in (src.StartPoint, src.EndPoint)) / (2 * src.Radius)))) < 1e-9,
              f"{tag}: default Fillet extends the arc along its circle (one exact arc, "
              f"r={src.Radius:.4f}, {src.AngleDegrees:.2f} -> {got.AngleDegrees if got else None})")
    # BH-09 (Z1 MEASURED): the arc's circle misses the line, so the default refuses.
    for tag, l0, l1, ap in (
        ("Z1", (4, -2, 0), (7, -1.5, 0), arc_main), ("Z2", (3, -2.5, 0), (8, -1.0, 0), arc_main),
        ("Z3", (5, -3, 0), (9, -2, 0), arc_main), ("Z4", (6, -1, 0), (8.5, 0.5, 0), arc_main),
        ("Z5", (5, -1.5, 0), (8, -0.5, 0), arc_short), ("Z6", (2, -2, 0), (6, -2.5, 0), arc_short),
    ):
        line, arc = r3.LineCurve(_p(l0), _p(l1)), r3.NurbsCurve.CreateFromArc(r3.Arc(*map(_p, ap)))
        msg = raises(ValueError, _fillet_mod.fillet_curves, line, arc, 1.0)
        check(msg is not None, f"{tag}: default Fillet refuses when the extended curves never meet ({msg!r})")
    # Y3: two non-meeting freeform cubics; default ExtendOtherCurvesBy=Line.
    ya = _fillet_mod._cubic_bezier_nurbs([(0, 0, 0), (1, 0.6, 0), (2, 0.4, 0), (3, 1.0, 0)])
    yb = _fillet_mod._cubic_bezier_nurbs([(5, 2.2, 0), (6, 1.6, 0), (7, 1.9, 0), (8, 1.2, 0)])
    yr = _fillet_mod.fillet_curves(ya, yb, 1.0)
    seg = yr.trimmed_a.SegmentCurve(yr.trimmed_a.SegmentCount - 1) if isinstance(yr.trimmed_a, r3.PolyCurve) else None
    check(isinstance(seg, r3.LineCurve)
          and math.dist(_xyz3(seg.PointAtStart), (3.0, 1.0, 0.0)) < 1e-12
          and abs(abs((seg.PointAtEnd.Y - 1.0) / (seg.PointAtEnd.X - 3.0)) - 0.6) < 1e-9
          and math.dist(_xyz3(seg.PointAtEnd), _xyz3(yr.curve.PointAtStart)) < 1e-6,
          f"Y3: default Fillet extends A with an exact tangent LineCurve ({yr.trimmed_a!r})")
    yc = _fillet_mod.chamfer_curves(ya, yb, 1.0, 1.0)
    check(isinstance(yc.trimmed_a, r3.PolyCurve), "Y1: default Chamfer extends with a tangent line")

    # Verify FilletCmd and ChamferCmd forward ExtendOtherCurvesBy=Smooth through execute()
    class _MiniUndo:
        def __init__(self, owner):
            self._owner = owner

        def abandon(self):
            self._owner._depth = 0
            self._owner._open_name = None
            self._owner._dirty = False

    class _MiniCtx:
        def __init__(self, geoms):
            self.geoms = dict(geoms)
            self.undo = _MiniUndo(self)
            self.undo_records = []
            self._depth = 0
            self._open_name = None
            self._dirty = False

        def geom_by_name(self, name):
            return self.geoms.get(name)

        def note_change(self):
            if self._depth > 0:
                self._dirty = True

        def add_geometry(self, geom, name, layer=0):
            key = f"{name}_{len(self.geoms)}"
            self.geoms[key] = geom
            self.note_change()
            return None, key

        def begin_undo(self, name):
            if self._depth == 0:
                self._open_name = name
                self._dirty = False
            self._depth += 1

        def end_undo(self):
            if self._depth <= 0:
                return
            self._depth -= 1
            if self._depth == 0:
                if self._dirty and self._open_name is not None:
                    self.undo_records.append(self._open_name)
                self._open_name = None
                self._dirty = False

    orig_replace = _cmds._replace_curve
    orig_layer = _cmds._layer_index_of
    try:
        def _fake_replace(ctx, name, pieces):
            if pieces:
                ctx.geoms[name] = pieces[0]
                ctx.note_change()
                return (name,)
            ctx.geoms.pop(name, None)
            ctx.note_change()
            return ()

        _cmds._replace_curve = _fake_replace
        _cmds._layer_index_of = lambda ctx, name: 0

        fctx = _MiniCtx({"A": crv_a, "B": crv_b})
        fcmd = _cmds.FilletCmd()
        fcmd.feed("ExtendOtherCurvesBy=Smooth", fctx)
        fcmd.feed("A", fctx)
        fmsg, fdone = fcmd.feed("B", fctx)
        check(
            fdone and isinstance(fctx.geoms.get("A"), r3.PolyCurve)
            and fctx.geoms["A"].SegmentCount == 2
            and fctx.undo_records == ["Fillet"],
            f"FilletCmd forwards ExtendOtherCurvesBy=Smooth with One Undo ({fmsg!r}, undo={fctx.undo_records!r})",
        )

        cctx = _MiniCtx({"A": crv_a, "B": crv_b})
        ccmd = _cmds.ChamferCmd()
        ccmd.feed("ExtendOtherCurvesBy=Smooth", cctx)
        ccmd.feed("A", cctx)
        cmsg, cdone = ccmd.feed("B", cctx)
        check(
            cdone and isinstance(cctx.geoms.get("A"), r3.PolyCurve)
            and cctx.geoms["A"].SegmentCount == 2
            and cctx.undo_records == ["Chamfer"],
            f"ChamferCmd forwards ExtendOtherCurvesBy=Smooth with One Undo ({cmsg!r}, undo={cctx.undo_records!r})",
        )
    finally:
        _cmds._replace_curve = orig_replace
        _cmds._layer_index_of = orig_layer
else:
    import ast
    with open(os.path.join(ROOT, "narwhal3d", "commands.py"), encoding="utf-8") as _fh:
        _tree = ast.parse(_fh.read())
    _found = {}
    for _node in _tree.body:
        if isinstance(_node, ast.ClassDef) and _node.name in ("FilletCmd", "ChamferCmd"):
            for _stmt in _node.body:
                if isinstance(_stmt, ast.Assign):
                    for _tgt in _stmt.targets:
                        if isinstance(_tgt, ast.Name) and _tgt.id == "options":
                            for _elt in _stmt.value.elts:
                                if (isinstance(_elt, ast.Call) and _elt.args
                                        and isinstance(_elt.args[0], ast.Constant)
                                        and _elt.args[0].value == "ExtendOtherCurvesBy"):
                                    for _kw in _elt.keywords:
                                        if _kw.arg == "choices":
                                            _found[_node.name] = ast.literal_eval(_kw.value)
    for _cname in ("FilletCmd", "ChamferCmd"):
        _choices = _found.get(_cname)
        check(_choices == ("Line", "Smooth"),
              f"{_cname}.ExtendOtherCurvesBy choices == ('Line', 'Smooth') (got {_choices!r})")
        _opt = opts_mod.Option("ExtendOtherCurvesBy", opts_mod.ENUM, choices=_choices, default="Line")
        _m_arc = opts_mod.match("ExtendOtherCurvesBy=Arc", (_opt,))
        check(_m_arc.status == opts_mod.INVALID,
              f"{_cname}: ExtendOtherCurvesBy=Arc rejected as unknown choice ({_m_arc.status})")
        _m_sm = opts_mod.match("ExtendOtherCurvesBy=Smooth", (_opt,))
        check(_m_sm.status == opts_mod.SET and _m_sm.value == "Smooth",
              f"{_cname}: ExtendOtherCurvesBy=Smooth accepted ({_m_sm.value!r})")

print("\n-- missing library named error (no fallback) --")
old_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core_library.bin")
    nf._reset_for_tests()
    msg = raises(nf.NativeFilletError, nf.fillet_lines, (0, 0, 0), (10, 0, 0), (0, 0, 0), (0, 10, 0), 1.0)
    check(msg is not None and "missing or stale" in msg,
          f"missing library raises NativeFilletError ({msg!r})")
finally:
    if old_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = old_env
    nf._reset_for_tests()

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    sys.exit(1)
