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
    except Exception as exc:  # noqa: BLE001
        return f"<wrong exception {type(exc).__name__}: {exc}>"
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
msg = raises(ValueError, nf.fillet_primitives_ext, short_arc, far_line, 1.0, 1e-7, "Arc")
check(msg is not None and "does not fit" in msg, f"ExtendArcsBy=Arc unchanged refusal ({msg!r})")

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
