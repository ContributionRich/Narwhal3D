#!/usr/bin/env python3
"""SurfaceFillet host integration: native policy adapter and exact edge sampling.

The numerical decisions (option validation, two-set validation, chain
propagation, conic sections, continuity, spans, end conditions) are Rust unit
tests in `native/pure_core/src/surface_fillet.rs`. This suite checks the host
side: that the adapter reaches those exports and that shared Brep edges are
sampled correctly.
"""
import importlib.util
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
    ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu",
    "release", "libnarwhal_pure_core.so"))

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg

calls = {"n": 0, "ok": 0}


def check(ok, label):
    calls["n"] += 1
    calls["ok"] += bool(ok)
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def load(name):
    path = os.path.join(ROOT, "narwhal3d", f"{name}.py")
    spec = importlib.util.spec_from_file_location(f"narwhal3d.{name}", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    setattr(pkg, name, module)
    spec.loader.exec_module(module)
    return module


native = load("native_surface_fillet")
check(native.available(), "pure-core library loads with the SurfaceFillet ABI v1")

options = native.normalize_options(
    2.0, "G2", sharpness=None, output="Bezier", trim="No",
    start=("Extent", 0.5), end=("TrimToBoundary", 0.0), chain=True,
    angle_tolerance=2.0, gap_tolerance=0.01)
check(options["radius"] == 2.0 and options["continuity"] == "G2"
      and options["output"] == "Bezier" and options["trim"] == "No"
      and options["start"] == ("Extent", 0.5) and options["chain"]
      and not options["sharpness_clamped"], "options round-trip through Rust")

clamped = native.normalize_options(1.0, sharpness=9.0)
check(clamped["sharpness"] is not None and clamped["sharpness_clamped"],
      "a finite sharpness outside the conic range is clamped by Rust")

try:
    native.normalize_options(0.0)
    check(False, "a zero radius is refused")
except ValueError as error:
    check("radius" in str(error), "a zero radius is refused by name")

section = native.conic_section((0, 0, 0), (0, 1, 0), (1, 1, 0))
check(section["kind"] == "Circular"
      and abs(section["weight"] - 2 ** -0.5) < 1e-12,
      "the circular section has the classic quarter-arc weight")

spans = native.bezier_spans([0, 0, 0, 0, 0.5, 1, 1, 1, 1], 3)
check(len(spans) == 2 and spans[0]["inserts_at_end"] == 2
      and spans[1]["inserts_at_start"] == 2, "span policy reports exact insertions")

ends = native.plan_ends(("Extent", 100.0), ("Natural", 0.0), False, 10.0, 1.0, 1.0)
check(not ends["accepted"] and ends["start_refusal"] == 1,
      "an impossible extent is refused by Rust")
ends = native.plan_ends(("Extent", 0.5), ("Natural", 0.0), True, 10.0, 1.0, 1.0)
check(ends["accepted"] and ends["closed_ignored"],
      "a closed chain ignores end conditions")

try:
    import rhino3dm as r3
except ImportError:
    r3 = None

if r3 is None:
    print("  .. rhino3dm unavailable; host sampling checks skipped")
else:
    host = load("surface_fillet")
    box = r3.Brep.CreateFromBox(r3.BoundingBox(0, 0, 0, 2, 3, 4))
    items = host.items_for_object("box", box)
    check(len(items) == 6, "a box expands to six exact face items")
    report = host.validate(items[:2], items[2:3], gap_tolerance=1e-6, chain=True)
    check(report["ok"], "a two-set selection of box faces validates")
    check(report["summary"]["a_components"] == 1
          and report["summary"]["b_components"] == 1,
          "each side is one component")
    check(report["summary"]["angle_failures"] == 1
          and report["summary"]["worst_angle_deg"] == 90.0,
          "the 90 degree face join is a measured tangent break")
    check(len(set(report["g1_components"])) == 3,
          "the tangent break stops G1 propagation")
    check(len(report["pair_records"]) == 2, "two shared edges were sampled")
    expanded = host.chain_selection(items[:2], items[2:3], report)
    check(len(expanded[0]) == 2 and len(expanded[1]) == 1 and expanded[2] == 0,
          "chain expansion keeps only the seed components")
    duplicate = host.validate(items, items, gap_tolerance=1e-6)
    check(duplicate["code"] & 4 and duplicate["summary"]["overlaps"] == 6,
          "the same faces on both sides are reported as an overlap")

passed, total = calls["ok"], calls["n"]
print(f"\n{passed}/{total} host checks passed")
sys.exit(0 if passed == total else 1)
