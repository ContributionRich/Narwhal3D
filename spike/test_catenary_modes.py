"""Catenary Length, Parameter, and Apex modes: required Rust DLL parity and refusals.

Pure-Python host-boundary test against narwhal_pure_core (no rhino3dm/Blender
required). Set NARWHAL_PURE_CORE to test a freshly built library.
"""
import importlib.util
import math
import os
import sys
import tempfile
import types
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location(
        "narwhal3d." + name, str(ROOT / "narwhal3d" / (name + ".py")))
    mod = importlib.util.module_from_spec(spec)
    sys.modules["narwhal3d." + name] = mod
    setattr(pkg, name, mod)
    spec.loader.exec_module(mod)
    return mod


native = load("native_coil")
checks = []


def check(condition, label):
    checks.append((bool(condition), label))


def raises(exc_type, fragment, fn):
    try:
        fn()
    except exc_type as exc:
        return fragment in str(exc)
    return False


def bezier_point(p0, p1, p2, p3, t):
    s = 1.0 - t
    b0 = s * s * s
    b1 = 3.0 * s * s * t
    b2 = 3.0 * s * t * t
    b3 = t * t * t
    return tuple(p0[k] * b0 + p1[k] * b1 + p2[k] * b2 + p3[k] * b3 for k in range(3))


def dist3(a, b):
    return math.sqrt(sum((a[k] - b[k]) ** 2 for k in range(3)))


def poles_xyz(flat):
    return [flat[i:i + 3] for i in range(0, len(flat), 3)]


def approx_curve_length(flat_poles, spans, sub=64):
    pts = poles_xyz(flat_poles)
    total = 0.0
    for s in range(spans):
        c = pts[3 * s:3 * s + 4]
        prev = bezier_point(*c, 0.0)
        for k in range(1, sub + 1):
            curr = bezier_point(*c, k / sub)
            total += dist3(prev, curr)
            prev = curr
    return total


def lowest_y(flat_poles, spans, sub=64):
    pts = poles_xyz(flat_poles)
    best = None
    for s in range(spans):
        c = pts[3 * s:3 * s + 4]
        for k in range(sub + 1):
            p = bezier_point(*c, k / sub)
            if best is None or p[1] < best[1]:
                best = p
    return best


native._reset_for_tests()
before = native._native_catenary_calls

# 1. Parameter mode: symmetric closed-form check
a_in = 3.0
half = 5.0
expected_sag = a_in * (math.cosh(half / a_in) - 1.0)
expected_len = 2.0 * a_in * math.sinh(half / a_in)
poles, knots, spans, dev, apex, param, length = native.catenary_mode_plan(
    "Parameter", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0), a_in, 1e-4)
pts = poles_xyz(poles)
check(native._native_catenary_calls == before + 1,
      "catenary_mode_plan records required native call")
check(dist3(pts[0], (-5.0, 0.0, 0.0)) < 1e-12 and dist3(pts[-1], (5.0, 0.0, 0.0)) < 1e-12,
      "Parameter mode preserves exact endpoints")
check(abs(param - a_in) < 1e-12 and abs(length - expected_len) < 1e-10,
      "Parameter mode matches analytic parameter and arc length")
check(dist3(apex, (0.0, -expected_sag, 0.0)) < 1e-10 and dev <= 1e-4,
      "Parameter mode matches analytic apex within tolerance")
check(abs(approx_curve_length(poles, spans) - expected_len) < 1e-3,
      "Parameter mode NURBS curve length agrees with analytic length")

# 2. Length mode: symmetric and inclined endpoints
poles_l, _k, spans_l, dev_l, apex_l, param_l, len_l = native.catenary_mode_plan(
    "Length", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0), 12.0, 1e-4)
check(abs(len_l - 12.0) < 1e-9 and abs(approx_curve_length(poles_l, spans_l) - 12.0) < 1e-3
      and dev_l <= 1e-4,
      "Length mode symmetric curve matches requested arc length")

poles_li, _k, spans_li, dev_li, apex_li, param_li, len_li = native.catenary_mode_plan(
    "Length", (0.0, 0.0, 0.0), (10.0, 4.0, 0.0), (5.0, -5.0, 0.0), 14.0, 1e-4)
pts_li = poles_xyz(poles_li)
check(dist3(pts_li[0], (0.0, 0.0, 0.0)) < 1e-12 and dist3(pts_li[-1], (10.0, 4.0, 0.0)) < 1e-12
      and abs(len_li - 14.0) < 1e-9 and abs(approx_curve_length(poles_li, spans_li) - 14.0) < 1e-3,
      "Length mode inclined curve matches endpoints and requested length")

# 3. Apex mode: symmetric and inclined endpoints (OURS: elevation projected along gravity)
poles_a, _k, spans_a, dev_a, apex_a, param_a, len_a = native.catenary_mode_plan(
    "Apex", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0), (0.0, -2.0, 0.0), 1e-4)
low_pt = lowest_y(poles_a, spans_a)
check(dist3(apex_a, (0.0, -2.0, 0.0)) < 1e-10 and dist3(low_pt, (0.0, -2.0, 0.0)) < 1e-3
      and dev_a <= 1e-4,
      "Apex mode symmetric curve lowest point matches requested apex")

poles_ai, _k, spans_ai, dev_ai, apex_ai, param_ai, len_ai = native.catenary_mode_plan(
    "Apex", (0.0, 0.0, 0.0), (10.0, 3.0, 0.0), (5.0, -5.0, 0.0), (5.0, -2.0, 0.0), 1e-4)
low_inc = lowest_y(poles_ai, spans_ai)
check(abs(apex_ai[1] - (-2.0)) < 1e-9 and abs(low_inc[1] - (-2.0)) < 1e-3
      and 0.0 < apex_ai[0] < 5.0 and dev_ai <= 1e-4,
      "Apex mode inclined curve achieves exact requested apex elevation")

# Cross-mode consistency: Apex -> Parameter -> Length round-trip
_p2, _k2, _s2, _d2, apex_rt, param_rt, len_rt = native.catenary_mode_plan(
    "Length", (0.0, 0.0, 0.0), (10.0, 3.0, 0.0), (5.0, -5.0, 0.0), len_ai, 1e-4)
check(dist3(apex_rt, apex_ai) < 1e-7 and abs(param_rt - param_ai) < 1e-7,
      "Apex and Length modes agree on solved parameter and apex")

# 4. Refusal checks
check(raises(ValueError, "greater than the chord length",
             lambda: native.catenary_mode_plan(
                 "Length", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0), 10.0, 1e-3)),
      "Length <= chord refuses explicitly")
check(raises(ValueError, "parameter must be positive",
             lambda: native.catenary_mode_plan(
                 "Parameter", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0), 0.0, 1e-3)),
      "Parameter <= 0 refuses explicitly")
check(raises(ValueError, "strictly below both endpoints",
             lambda: native.catenary_mode_plan(
                 "Apex", (0.0, 0.0, 0.0), (10.0, 3.0, 0.0), (5.0, -5.0, 0.0), (5.0, 1.0, 0.0), 1e-3)),
      "unreachable Apex refuses explicitly")
check(raises(ValueError, "non-zero horizontal span",
             lambda: native.catenary_mode_plan(
                 "Parameter", (0.0, 0.0, 0.0), (0.0, -5.0, 0.0), (0.0, -10.0, 0.0), 2.0, 1e-3)),
      "degenerate vertical span refuses explicitly")
check(raises(ValueError, "must be finite",
             lambda: native.catenary_mode_plan(
                 "Length", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0), float("nan"), 1e-3)),
      "non-finite scalar refuses explicitly")

# 5. Missing native library refuses with RuntimeError (no Python fallback)
with tempfile.TemporaryDirectory() as td:
    missing = str(Path(td) / "missing_pure_core")
    with patch.dict(os.environ, {"NARWHAL_PURE_CORE": missing}):
        native._reset_for_tests()
        check(raises(RuntimeError, "required catenary mode native v1",
                     lambda: native.catenary_mode_plan(
                         "Length", (-5.0, 0.0, 0.0), (5.0, 0.0, 0.0),
                         (0.0, -1.0, 0.0), 12.0, 1e-3)),
              "missing native library refuses with RuntimeError and no Python fallback")
native._reset_for_tests()

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
