#!/usr/bin/env python3
"""Blend host integration: adapter loading/caching, routing, ctypes faults, and live curves.

All 623 frozen legacy numeric records, independent Bernstein checks, and C ABI
refusals live in Rust (`blend_golden.rs`, `curve_construction_host_cases.rs`).
"""
import ctypes
import importlib.util
import json
import os
from pathlib import Path
import struct
import sys
import types
from unittest.mock import patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIBRARY = os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
    ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu",
    "release", "libnarwhal_pure_core.so"))

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name, path):
    spec = importlib.util.spec_from_file_location(f"narwhal3d.{name}", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    setattr(pkg, name, module)
    spec.loader.exec_module(module)
    return module


native = load("native_blend", os.path.join(ROOT, "narwhal3d", "native_blend.py"))
blend = load("blend", os.path.join(ROOT, "narwhal3d", "blend.py"))
check_calls = {"n": 0, "ok": 0}


def check(ok, label):
    check_calls["n"] += 1
    check_calls["ok"] += bool(ok)
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def bits_match(a, b):
    if len(a) != len(b):
        return False
    return all(len(xa) == len(ya) and all(struct.pack("=d", x) == struct.pack("=d", y)
               for x, y in zip(xa, ya)) for xa, ya in zip(a, b))


check(native.available(), f"pure-core library loads with blend ABI v1 ({LIBRARY})")


class StubFn:
    def __init__(self, result):
        self.result = result

    def __call__(self, *args):
        return self.result


def _raised(fn):
    try:
        fn()
    except native.NativeBlendError:
        return True
    return False


for version, has_solver in ((None, True), (2, True), (1, False)):
    library = types.SimpleNamespace()
    if version is not None:
        library.narwhal_pure_core_abi_version = StubFn(version)
    if has_solver:
        library.narwhal_pure_core_blend_bezier_points = StubFn(0)
    try:
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": f"/fake-blend-{version}-{has_solver}"}), \
                patch.object(native.Path, "is_file", return_value=True), \
                patch.object(native.ctypes, "CDLL", return_value=library):
            check(_raised(native.available), f"refused library ({version}, {has_solver}) raises NativeBlendError")
    finally:
        native._record = None
check(native.available(), "real library requalified after refused probes")

try:
    with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/definitely/not/a/library.so"}), \
            patch.object(native.Path, "is_file", return_value=False):
        check(_raised(native.available), "absent library raises NativeBlendError")
finally:
    native._record = None
check(native.available(), "real library requalified after absent probe")

PACKAGED_SIG = ("packaged", None)
native._record = native._Record(PACKAGED_SIG, types.SimpleNamespace(), StubFn(0))
with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "<packaged>"}):
    check(_raised(native.available) and native._record is not None
          and native._record.signature == PACKAGED_SIG,
          "env '<packaged>' is distinct from packaged record")
native._record = None

p0f, p1f = [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]
first = native.blend_bezier_points(p0f, p1f, 0, 0, 1.0, 1.0)
with patch.object(native.Path, "is_file", side_effect=AssertionError("Path touched")), \
        patch.object(native.ctypes, "CDLL", side_effect=AssertionError("CDLL touched")):
    check(first == native.blend_bezier_points(p0f, p1f, 0, 0, 1.0, 1.0), "warm cache skips Path/CDLL")
native._record = None

libA, libB = types.SimpleNamespace(tag="A"), types.SimpleNamespace(tag="B")
fnA, fnB = StubFn(0), StubFn(0)
native._record = native._Record(("env", "/a.so"), libA, fnA)
switched = native._Record(("env", "/b.so"), libB, fnB)
native._record = switched
check(native._record is switched and native._record.library is libB
      and native._record.fn is fnB and native._record.signature == ("env", "/b.so"),
      "binding switch replaces record atomically")
native._record = None

asked = []


class _FakePath:
    def __init__(self, *parts):
        asked.append(os.path.join(*parts))

    def expanduser(self):
        return self

    def resolve(self):
        return self

    def is_file(self):
        return False


with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}), patch.object(native, "Path", _FakePath):
    empty_refused = _raised(native.available)
packaged_base = os.path.join(os.path.dirname(os.path.abspath(native.__file__)), "native")
check(empty_refused and all(packaged_base not in a for a in asked) and native._record is None,
      "empty NARWHAL_PURE_CORE is refused without packaged fallback")
native._record = None

# All 25 (k0, k1) pairs route through the native binding.
_real_native = native.blend_bezier_points
_hits = {"n": 0}


def _spy(*a, **kw):
    _hits["n"] += 1
    return _real_native(*a, **kw)


def _case(k):
    return [(float(i), 0.0, 0.0) if i == 0 else (0.0, float(i), 0.0) for i in range(k + 1)]


bad_route = 0
for k0 in range(5):
    for k1 in range(5):
        native.blend_bezier_points = _spy
        _hits["n"] = 0
        blend.blend_bezier_points(_case(k0), _case(k1), k0, k1, 1.0, 1.0)
        native.blend_bezier_points = _real_native
        bad_route += _hits["n"] < 1
check(bad_route == 0, "all 25 (k0, k1) pairs route through native binding")

# Python wrapper marshalling refusals and ctypes fault injection.
good = [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]
flat = lambda p: [v for d in p for v in d]
for label, fn in (
    ("k=5 adapter", lambda: native.blend_bezier_points(flat(good), flat(good), 5, 1, 1.0, 1.0)),
    ("k=5 wrapper", lambda: blend.blend_bezier_points(good, good, 5, 1, 1.0, 1.0)),
    ("k=-1 adapter", lambda: native.blend_bezier_points(flat(good), flat(good), -1, 1, 1.0, 1.0)),
    ("k=-1 wrapper", lambda: blend.blend_bezier_points(good, good, -1, 1, 1.0, 1.0)),
    ("float k adapter", lambda: native.blend_bezier_points(flat(good), flat(good), 1.0, 1, 1.0, 1.0)),
    ("float k wrapper", lambda: blend.blend_bezier_points(good, good, 1.0, 1, 1.0, 1.0)),
    ("wrong len adapter", lambda: native.blend_bezier_points([0.0, 0.0, 0.0, 1.0], flat(good), 1, 1, 1.0, 1.0)),
    ("short list wrapper", lambda: blend.blend_bezier_points([(0.0, 0.0, 0.0)], good, 1, 1, 1.0, 1.0)),
    ("nan wrapper", lambda: blend.blend_bezier_points([(0.0, float("nan"), 0.0)], good, 0, 0, 1.0, 1.0)),
):
    check(_raised(fn), f"{label} raises NativeBlendError")

with patch.object(native, "_blend_binding", return_value=native._Record(PACKAGED_SIG, types.SimpleNamespace(), StubFn(-99))):
    check(_raised(lambda: blend.blend_bezier_points(good, good, 1, 1, 1.0, 1.0)), "status -99 raises NativeBlendError")


class _NonFiniteFn:
    def __call__(self, *args):
        args[8][0], args[8][1] = float("nan"), float("inf")
        return 0


with patch.object(native, "_blend_binding", return_value=native._Record(PACKAGED_SIG, types.SimpleNamespace(), _NonFiniteFn())):
    check(_raised(lambda: blend.blend_bezier_points(good, good, 0, 0, 1.0, 1.0)), "non-finite status-0 raises NativeBlendError")

for exc_cls in (ctypes.ArgumentError, ValueError):
    def _boom(*a, cls=exc_cls):
        raise cls("injected")
    with patch.object(native, "_blend_binding", return_value=native._Record(PACKAGED_SIG, types.SimpleNamespace(), _boom)):
        check(_raised(lambda: blend.blend_bezier_points(good, good, 0, 0, 1.0, 1.0)),
              f"{exc_cls.__name__} wrapped into NativeBlendError")

# Smoke representative fixture rows through wrapper + ctypes (full 623 in blend_golden.rs).
FIXTURES = Path(ROOT) / "native/pure_core/tests/fixtures"
values = lambda t: [struct.unpack("=d", struct.pack("=Q", int(v, 16)))[0] for v in t.split(",")]
vectors = lambda t: [tuple(v[i:i + 3]) for v in (values(t),) for i in range(0, len(v), 3)]
rows = (FIXTURES / "blend_numeric.txt").read_text().splitlines()
smoke_rows = [rows[0]] + [r for r in rows if r.startswith("SIGN|")]
for row in smoke_rows:
    kind, a, b, scales, start, end, expected, _ = row.split("|")
    l0, l1 = values(scales)
    p0, p1, want = vectors(start), vectors(end), vectors(expected)
    assert bits_match(blend.blend_bezier_points(p0, p1, int(a), int(b), l0, l1), want), kind
    assert bits_match(native.blend_bezier_points(flat(p0), flat(p1), int(a), int(b), l0, l1), want), kind
sign = [vectors(r.split("|")[6]) for r in smoke_rows[1:]]
check(sign[0] != sign[1], "representative numeric + SIGN fixture smoke matches through wrapper/ctypes")

try:
    import rhino3dm as r3
    l1 = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(20, 0, 0))
    l2 = r3.LineCurve(r3.Point3d(25, 12, 0), r3.Point3d(-3, 14, 0))
    curves = json.loads((FIXTURES / "blend_curves.txt").read_text())
    assert len(curves) == 5
    for case in curves:
        c1, c2 = case["continuity"]
        crv, info = blend.blend_curves(l1, "end", l2, "start", c1, c2)
        want_info = case["info"]
        check(info["degree"] == want_info["degree"]
              and bits_match([info["lambda"]], [want_info["lambda"]])
              and bits_match([(p.X, p.Y, p.Z) for p in crv.Points], vectors(case["controls"]))
              and bits_match([crv.Knots.ToList()], [values(case["knots"])])
              and crv.Degree == want_info["degree"] and crv.IsValid,
              f"blend_curves {c1}/{c2} matches legacy fixture")
except ImportError:
    print("  .. rhino3dm unavailable; live blend_curves checks skipped")

passed, total = check_calls["ok"], check_calls["n"]
print(f"\n{passed}/{total} host checks passed")
sys.exit(0 if passed == total else 1)
