#!/usr/bin/env python3
"""Arc-length host-boundary smoke: live rhino3dm packing, fallback, rebuild parity, and timing.

Full 5315-row bit-parity against `arclength._invert` and exact rational circle
arc-length/refusal coverage live in Rust (`arclength_golden.rs`,
`curve_construction_host_cases.rs`).
"""
import importlib.util
import math
import os
import sys
import time
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIBRARY = os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
    ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu", "release",
    "libnarwhal_pure_core.so"))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location(
        f"narwhal3d.{name}", os.path.join(ROOT, "narwhal3d", f"{name}.py"))
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    setattr(pkg, name, module)
    spec.loader.exec_module(module)
    return module


load("units")
native = load("native_arclength")
arclength = load("arclength")
rebuild = load("rebuild")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def cpc(points, degree=3):
    return r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(*p) for p in points], degree)


def python_params(prepared, lengths, tol):
    return [arclength._invert(prepared._curve, prepared._table, s, tol) for s in lengths]


def outcome(fn):
    try:
        return ("value", fn())
    except Exception as exc:  # noqa: BLE001
        return ("error", type(exc).__name__, str(exc))


source = cpc([(i * 1.5, math.sin(i * 0.7) * 4, math.cos(i * 0.3)) for i in range(30)])
check(native.available(), f"pure-core library loads ({LIBRARY})")

prepared = arclength.PreparedLength(source)
total = prepared.total
check(prepared._packed is not None, "NurbsCurve packs native span table")
for s in (-1.0, total + 1.0, total * 2.0):
    got = outcome(lambda: prepared.parameter_at(s))
    want = outcome(lambda: arclength._invert(prepared._curve, prepared._table, s, None))
    check(got == want and got[0] == "error", f"out-of-range length {s:.4g} matches Python error")
lengths = [total * 0.31, total * 0.77]
check(prepared.parameters_at(lengths) == python_params(prepared, lengths, None),
      "document tolerance used when none is given")

line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 3, 0))
poly = r3.PolyCurve()
poly.Append(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 0, 0)))
poly.Append(cpc([(4, 0, 0), (5, -3, 1), (8, -1, 0), (10, 2, 0)]))
for name, curve in (("LineCurve", line), ("PolyCurve", poly)):
    p = arclength.PreparedLength(curve)
    ls = [p.total * k / 7 for k in range(8)]
    check(p._packed is None and p.parameters_at(ls) == python_params(p, ls, None),
          f"{name} keeps Python inversion")

before = native._native_calls
with_rust = rebuild.rebuild_curve(source, 12, 3)
calls = native._native_calls - before
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    check(arclength.PreparedLength(source)._packed is None, "missing library skips packing")
    from narwhal3d import native_rebuild
    try:
        rebuild.rebuild_curve(source, 12, 3)
    except native_rebuild.NativeRebuildError as error:
        check("unavailable" in str(error), "missing library refuses native-only fitting")
    else:
        check(False, "missing library must not replay Python fitting")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

real_pack = arclength._native_pack
arclength._native_pack = lambda curve, table: None
try:
    plain = rebuild.rebuild_curve(source, 12, 3)
finally:
    arclength._native_pack = real_pack


def cvs(curve):
    return [(p.X, p.Y, p.Z, p.W) for p in curve.Points]


check(calls >= 3 and cvs(with_rust[0]) == cvs(plain[0]) and with_rust[1] == plain[1],
      f"rebuild_curve parity with Python inversion ({calls} native batches)")


def best(fn):
    out = math.inf
    for _ in range(3):
        start = time.perf_counter()
        fn()
        out = min(out, time.perf_counter() - start)
    return out


lengths = [total * i / 800 for i in range(1, 800)]
python_t = best(lambda: python_params(prepared, lengths, None))
rust_t = best(lambda: prepared.parameters_at(lengths))
fast = best(lambda: rebuild.rebuild_curve(source, 40, 3))
real_pack = arclength._native_pack
arclength._native_pack = lambda curve, table: None
try:
    slow = best(lambda: rebuild.rebuild_curve(source, 40, 3))
finally:
    arclength._native_pack = real_pack
check(rust_t < python_t and fast < slow, "Rust route is faster end to end")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
