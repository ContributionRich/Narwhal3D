#!/usr/bin/env python3
"""Qualification contract for the line samples export (narwhal_pure_core_line_samples).

scripts/check_pure_core.py probes the built library. This test pins the behaviour around it:
the probe accepts the library named by NARWHAL_PURE_CORE with the pinned witness bits and
refusals, refuses a library without the export, and native_nearest keeps lines on PointAt
on every platform that has not qualified it. Run with the bundled runtime:
  NARWHAL_PURE_CORE=$PWD/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so \
      tools/blender-patched/5.2/python/bin/python3.13 spike/test_pure_core_line_samples_gate.py
"""
import importlib.util
import os
from pathlib import Path
import platform
import sys
import types

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import check_pure_core as gate  # noqa: E402

LIBRARY = os.environ.get("NARWHAL_PURE_CORE", "")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def load_native_nearest():
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules.setdefault("narwhal3d", pkg)
    spec = importlib.util.spec_from_file_location(
        "narwhal3d.native_nearest", ROOT / "narwhal3d" / "native_nearest.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def refused(path):
    try:
        gate.probe_pure_core_line_samples(Path(path))
    except ValueError:
        return True
    return False


print("\n-- probe: the named library gives the pinned witness bits --")
if not (LIBRARY and Path(LIBRARY).is_file()):
    check(False, "NARWHAL_PURE_CORE names the built library")
else:
    try:
        identity = gate.probe_pure_core_line_samples(Path(LIBRARY))
    except ValueError as exc:
        identity = str(exc)
    check(identity == gate.PURE_CORE_LINE_SAMPLES_IDENTITY,
          "the witness samples match the pinned digest, and the refusals their pinned statuses")

print("\n-- a library without the export, or no library, is refused --")
check(refused(ROOT / "no-such-library.so"), "a missing library is refused")
LIBM = next((p for p in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(p)), None)
if sys.platform == "linux" and LIBM:
    check(refused(LIBM), "libm, which lacks the pure-core exports, is refused")
else:
    print("  skip libm negative (not Linux, or no libm found)")

print("\n-- native_nearest: the line route is required (no platform gate or PointAt fallback) --")
if not LIBRARY:
    check(False, "NARWHAL_PURE_CORE names the library for the routing checks")
else:
    native = load_native_nearest()
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY
    line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(2, 4, 8))
    before = native._native_line_calls
    check(native.sample(line, 4) == [(0.0, 0.0, 0.0), (0.5, 1.0, 2.0), (1.0, 2.0, 4.0),
                                      (1.5, 3.0, 6.0), (2.0, 4.0, 8.0)]
          and native._native_line_calls == before + 1,
          "native_nearest.sample routes LineCurve through the required Rust export")
    try:
        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "no-such-library.so")
        raised = False
        try:
            native.sample(line, 4)
        except native.NativeNearestError:
            raised = True
        check(raised, "missing library raises NativeNearestError (no PointAt fallback)")
    finally:
        os.environ["NARWHAL_PURE_CORE"] = LIBRARY
    check(not any(hasattr(native, name) for name in
                  ("LINE_QUALIFIED_PLATFORMS", "line_capability", "_line_state",
                   "_point_at_samples", "_line_witness_curves", "_line_parity"))
          and not hasattr(gate, "PURE_CORE_LINE_SAMPLES_QUALIFIED_PLATFORMS"),
          "platform gate, capability, and runtime witness symbols are retired")

failed = sum(not ok for ok, _ in checks)
print(f"\n{len(checks) - failed}/{len(checks)} passed")
raise SystemExit(1 if failed else 0)
