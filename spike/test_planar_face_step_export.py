#!/usr/bin/env python3
"""BH-0014 regression test: pieces of a PLANAR Split/Trim must survive STEP export.

Splitting a planar surface (`bridge.split_planar_surface`, also used by
`bridge.trim_planar_surface`) produces single-loop trimmed planar faces via
`r3.Brep.CreateTrimmedPlane`. That producer (`bridge._piece_geometry`) records a
`planar_face` recipe but sets NO representation tag on the exact in-file geometry,
so `kernel.require_analytic` refuses them ("representation unknown. Use an exact
solid producer ...") and `export_commands._export_step` REFUSES THE WHOLE SELECTION
and writes nothing.

MEASURED false-refusal evidence (f9163b68, on a copy of a real user document):
  * 11 untagged single planar_face breps in that document;
  * the SAME face geometry via the Shrink/hole path (tagged analytic-master) passes
    require_analytic and exports: a 42 KB STEP with ADVANCED_FACE entities;
  * `bridge._occt_operand` replays the UNTAGGED piece's own recipe into a VALID
    OCCT face -- the geometry is exact and exportable; only the tag is missing;
  * a fresh 4x4 square split by a diagonal yields two pieces, both tag='unknown',
    both refused -- the producer path is live in the current build.

Contract (user-visible, fix-agnostic): every piece of a planar split must pass
`kernel.require_analytic` and a selection of all pieces must export through
`export_commands._export_step` (a STEP file must be written). Whether the fix tags
the pieces `analytic` or relaxes the gate, this test must go green.

Run (EXIT=0 when fixed):
  $PY spike/test_planar_face_step_export.py
"""
import os
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import rhino3dm as r3  # noqa: E402
import narwhal3d.kernel as kernel  # noqa: E402
import narwhal3d.bridge as bridge  # noqa: E402
import narwhal3d.export_commands as ex  # noqa: E402


class _FakeSettings:
    ModelUnitSystem = "Millimeters"


class _FakeDoc:
    Settings = _FakeSettings()


class _FakeModel:
    file = _FakeDoc()


class _FakeAttr:
    def __init__(self, name):
        self.Name = name


class _FakeObj:
    def __init__(self, geom, name):
        self.Geometry = geom
        self.Attributes = _FakeAttr(name)


def make_square():
    """An exact 4x4 planar face in z=0 (single-loop trimmed plane)."""
    plane = r3.Plane(r3.Point3d(0, 0, 0), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 1, 0))
    pc = r3.PolyCurve()
    pts = [r3.Point3d(0, 0, 0), r3.Point3d(4, 0, 0),
           r3.Point3d(4, 4, 0), r3.Point3d(0, 4, 0), r3.Point3d(0, 0, 0)]
    for i in range(4):
        pc.Append(r3.LineCurve(pts[i], pts[i + 1]).ToNurbsCurve())
    sq = r3.Brep.CreateTrimmedPlane(plane, pc)
    assert sq is not None and sq.IsValid and len(sq.Faces) == 1, "input square failed"
    return sq


def main():
    failures = []

    square = make_square()
    diag = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 4, 0)).ToNurbsCurve()
    pieces = bridge.split_planar_surface(square, [diag])
    if len(pieces) != 2:
        print(f"FAIL: split produced {len(pieces)} pieces, expected 2")
        return 1

    for i, p in enumerate(pieces):
        tag = kernel.representation_of(p)
        has_recipe = kernel.recipe_of(p) is not None
        print(f"piece[{i}]: faces={len(p.Faces)} tag={tag!r} recipe={has_recipe} "
              f"master={kernel.master_of(p) is not None}")

        # contract 1: the exact piece must pass the analytic gate
        try:
            kernel.require_analytic(p, "STEP export")
            print(f"  require_analytic: PASS")
        except Exception as e:
            failures.append(f"piece[{i}] require_analytic refused: {e}")
            print(f"  require_analytic: REFUSED -> {e}")

        # contract 2: an exact OCCT operand must be available (recipe replay)
        shape, reason = bridge._occt_operand_or_reason(p)
        if shape is None:
            failures.append(f"piece[{i}] no exact operand: {reason}")
            print(f"  _occt_operand: None ({reason})")
        else:
            print(f"  _occt_operand: valid shape")

    # contract 3: the full export path must write a STEP for the whole selection
    tmp = tempfile.mkdtemp(prefix="bh0014-")
    out = os.path.join(tmp, "pieces.step")
    objs = [_FakeObj(p.Duplicate(), f"Piece{i}") for i, p in enumerate(pieces)]
    try:
        msg = ex._export_step(_FakeModel(), objs, out)
        ok = os.path.exists(out) and os.path.getsize(out) > 0
        print(f"_export_step: {msg} (file ok={ok})")
        if not ok:
            failures.append("_export_step reported success but no file")
    except Exception as e:
        failures.append(f"_export_step refused: {e}")
        print(f"_export_step: REFUSED -> {e}")

    if failures:
        print("\nFAIL (BH-0014):")
        for f in failures:
            print(f"  - {f}")
        return 1
    print("\nPASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
