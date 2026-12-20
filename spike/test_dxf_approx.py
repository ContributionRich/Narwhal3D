#!/usr/bin/env python3
"""DXF curve approximation in Rust: the host adapter and its refusals.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_dxf_approx.py

Export writes a curve that is not a line, a polyline or a horizontal circle or arc to DXF as a
POLYLINE from `export_commands._approx_points`, which hands the curve's `Encode()` record to Rust
(narwhal_pure_core_dxf_approx_points, native/pure_core/src/dxf_approx.rs) through
`native_nearest.dxf_approx_points`. That is the only route: the Python twin is retired, and its
answers on every curve this suite used to compare, plus tilted ArcCurves, curves carrying a
user string and zero-length LineCurves, are frozen bit for bit in
native/pure_core/tests/dxf_approx_frozen.rs. This suite checks what only the host can: the
adapter returns Rust's points (including more than its first buffer holds), each refusal
reaches the export by name and the rest of the export is still written, and a missing library
is an error, not a fallback.
"""
import importlib.util
import os
import sys
import tempfile
import types
import uuid

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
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


for name in ("nurbs_data", "native_nearest", "export_commands"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
export = sys.modules["narwhal3d.export_commands"]
checks = []
P = r3.Point3d


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def xyz(p):
    return (p.X, p.Y, p.Z)


def routed(curve, tol):
    before = native._native_dxf_approx_calls
    d = curve.Domain
    got = export._approx_points(curve, tol, d.T0, d.T1)
    return got, native._native_dxf_approx_calls == before + 1


def refusal(curve, tol=1e-3):
    d = curve.Domain
    try:
        export._approx_points(curve, tol, d.T0, d.T1)
    except native.DxfApproxRefused as exc:
        return str(exc)
    return None


print("\n-- every class that reaches the approximation runs in Rust --")
vertical = r3.ArcCurve.CreateFromArc(r3.Arc(P(0, 0, 0), P(0, 1, 1), P(0, 2, 0)))
tilted = r3.ArcCurve.CreateFromCircle(r3.Circle(P(1, 2, 3), 3.0))
tilted.Rotate(0.7, r3.Vector3d(1, 0, 0), P(1, 2, 3))
wave = r3.NurbsCurve.Create(False, 3, [P(i, (i % 3) - 1.0, i * 0.1) for i in range(9)])
tagged = r3.ArcCurve.CreateFromArc(r3.Arc(P(1, 0, 0), P(2, 1, 2), P(3, 0, 0)))
tagged.SetUserString("NarwhalAI.Component", "part")
point = r3.LineCurve(P(1, 1, 1), P(1, 1, 1))
for label, curve, n in (("a vertical ArcCurve arc", vertical, 65),
                        ("a tilted ArcCurve circle", tilted, 129),
                        ("a NurbsCurve", wave, None),
                        ("an ArcCurve with a user string", tagged, None),
                        ("a zero-length LineCurve", point, 2)):
    got, used = routed(curve, 1e-3)
    d = curve.Domain
    check(used and got[0] == xyz(curve.PointAt(d.T0)) and got[-1] == xyz(curve.PointAt(d.T1))
          and (n is None or len(got) == n),
          f"{label}: {len(got)} points through Rust, ending on PointAt(T0) and PointAt(T1)")
big = r3.ArcCurve.CreateFromCircle(r3.Circle(P(3.1, -2.7, 0.4), 20.0))
big.Rotate(0.3, r3.Vector3d(0, 1, 0), P(0, 0, 0))
got, used = routed(big, 1e-6)
check(used and len(got) > 4096,
      f"a tilted radius-20 circle at 1e-6: {len(got)} points, more than the first buffer's 4096")

print("\n-- refusals are named, never approximated another way --")
one = r3.PolylineCurve([P(1, 1, 1)])
check(refusal(one) == native.DXF_APPROX_UNREAD,
      "a one-point PolylineCurve (no polyline, nothing that evaluates) is refused by name")
flat = r3.NurbsCurve(2, False, 3, 3)
for i, (x, y) in enumerate([(0, 0), (1, 2), (3, 0)]):
    flat.Points[i] = r3.Point4d(x, y, 0, 1)
for i, k in enumerate([0, 0, 1, 1]):
    flat.Knots[i] = k
check(refusal(flat) == native.DXF_APPROX_UNREAD, "a 2-D NurbsCurve is refused by name")
huge = r3.NurbsCurve.Create(False, 2, [P(-1e200, 0, 0), P(0, 1, 0), P(1e200, 0, 0)])
check(refusal(huge, 0.01) == native.DXF_APPROX_NOT_FINITE,
      "a chord whose square overflows is refused by name")

print("\n-- the export: refused curves are named, the rest is written --")
doc = r3.File3dm()
for name, curve in (("tilted circle", tilted), ("one point", one), ("wave", wave)):
    attrs = r3.ObjectAttributes()
    attrs.Name = name
    doc.Objects.AddCurve(curve, attrs)
model = types.SimpleNamespace(file=doc, unit_system=lambda: "Millimeters")
path = os.path.join(tempfile.mkdtemp(), "out.dxf")
msg = export._export_dxf(model, list(doc.Objects), path, 1e-3)
check("Exported 2 DXF entities" in msg and f"{native.DXF_APPROX_UNREAD[0].upper()}"
      f"{native.DXF_APPROX_UNREAD[1:]}: one point" in msg and os.path.isfile(path),
      f"two curves written, the refused one named: {msg!r}")
alone = r3.File3dm()
alone.Objects.AddCurve(one)
try:
    export._export_dxf(types.SimpleNamespace(file=alone, unit_system=lambda: "Millimeters"),
                       list(alone.Objects), path + "2", 1e-3)
    msg = None
except ValueError as exc:
    msg = str(exc)
check(msg is not None and native.DXF_APPROX_UNREAD in msg
      and not os.path.exists(path + "2"),
      f"nothing written when every curve is refused, and the error says why: {msg!r}")
joined = r3.PolyCurve()
joined.Append(r3.LineCurve(P(0, 0, 0), P(2, 0, 0)))
joined.Append(r3.Arc(P(2, 0, 0), P(3, 1, 0.5), P(4, 0, 1)))
before = native._native_dxf_approx_calls
entities, exact = export._dxf_entities(joined, 1e-3, 25.4)
check([e["type"] for e in entities] == ["LINE", "POLYLINE"] and not exact
      and native._native_dxf_approx_calls == before + 1,
      "a polycurve's tilted arc segment is approximated in Rust")
empty_pc = r3.PolyCurve()
try:
    export._dxf_entities(empty_pc, 1e-3, 1.0)
    refused = None
except native.DxfApproxRefused as exc:
    refused = str(exc)
check(refused is not None and "empty PolyCurve" in refused,
      f"an empty PolyCurve raises DxfApproxRefused directly: {refused!r}")
empty_attrs = r3.ObjectAttributes()
empty_attrs.Name = "empty polycurve"
empty_attrs.Id = uuid.uuid4()
empty_obj = types.SimpleNamespace(Geometry=empty_pc, Attributes=empty_attrs)
mixed_path = path + "3"
msg = export._export_dxf(model, list(doc.Objects) + [empty_obj], mixed_path, 1e-3)
check("Exported 2 DXF entities" in msg and "empty polycurve" in msg
      and "empty PolyCurve" in msg and os.path.isfile(mixed_path),
      f"an empty PolyCurve is skipped and named while the rest of the DXF is written: {msg!r}")
try:
    export._export_dxf(model, [empty_obj], path + "4", 1e-3)
    msg = None
except ValueError as exc:
    msg = str(exc)
check(msg is not None and "empty polycurve" in msg and "empty PolyCurve" in msg
      and not os.path.exists(path + "4"),
      f"nothing written when only an empty PolyCurve is exported: {msg!r}")

print("\n-- the library is required: no fallback --")
real_fn, real_env = native._dxf_approx_fn, os.environ.get("NARWHAL_PURE_CORE")
native._dxf_approx_fn = None
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    routed(wave, 1e-3)
    check(False, "a missing library raises NativeNearestError")
except native.NativeNearestError:
    check(True, "a missing library raises NativeNearestError")
finally:
    native._dxf_approx_fn = real_fn
    os.environ["NARWHAL_PURE_CORE"] = real_env
check(not hasattr(export, "_python_approx_points") and not hasattr(native, "_dxf_approx_parity")
      and not hasattr(native, "_dxf_approx_witnesses")
      and not hasattr(native, "DXF_APPROX_QUALIFIED_PLATFORMS"),
      "the Python twin, its parity witnesses and its platform gate are retired")

print("\n-- qualification: the probe --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_dxf_approx(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_DXF_APPROX_IDENTITY,
      "the probe gives the pinned witness points, and the refusals their pinned statuses")
try:
    gate.probe_pure_core_dxf_approx(gate.Path(ROOT) / "no-such-library.so")
    refused = False
except ValueError:
    refused = True
check(refused, "a missing library is refused by the probe")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
