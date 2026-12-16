#!/usr/bin/env python3
"""BH-0020 regression test: faces of an exploded PRIMITIVE solid must survive STEP export.

`Explode` on a primitive (Box, Cylinder, ...) routes through `bridge.explode_brep`'s
BREP path, because that function picks its route with a MASTER-ONLY check
(`master = k.master_of(geom); if master is not None ...`). A primitive is an exact
rhino3dm brep with a recipe and NO master, so it falls to `BrepFace.DuplicateFace(False)`,
which copies the exact trimmed face but registers/tags nothing. The pieces therefore have
`representation='unknown'`, no recipe and no master, so `kernel.require_analytic` refuses
them and `export_commands._export_step` REFUSES THE WHOLE SELECTION and writes nothing
("... representation unknown. Use an exact solid producer ..."). STL/OBJ refuse too
("no exact shape behind ..."); only .3dm still works.

This is an internal inconsistency, MEASURED on gate 6568bd2d:
  * the SAME `Explode` on a MASTER-backed solid (boolean) yields registered faces
    (analytic-master + a `face` recipe) that STEP-export fine;
  * `bridge._subobject_source` / `extract_subobject` route RECIPE-AWARE ("the MASTER, else
    the shape rebuilt from the RECIPE (a primitive), else the r3.Brep's own topology") and
    produce EXPORTABLE faces from the same box -- the fix pattern already exists;
  * `explode_brep` and `ExplodeCmd` are unchanged at gate 6568bd2d.

Contract (user-visible, fix-agnostic): every piece of an exploded primitive must pass
`kernel.require_analytic`, have an exact OCCT operand, and a selection of all pieces must
export through `export_commands._export_step` (a STEP file must be written). Whether the
fix registers the faces, routes primitives recipe-aware, or both, this test must go green.

Run (EXIT=0 when fixed):
  $PY spike/test_explode_primitive_step_export.py
Needs the OCCT kernel available (vendor/occt on PYTHONPATH + cadquery_ocp libs on
LD_LIBRARY_PATH).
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


def main():
    failures = []

    box = bridge.make_box((0, 0, 0), (2, 3, 0), 4.0)
    # sanity: the primitive itself is exact and exportable (the control)
    print(f"box: tag={kernel.representation_of(box)!r} "
          f"recipe={(kernel.recipe_of(box) or {}).get('kind')!r} "
          f"master={kernel.master_of(box) is not None}")
    if kernel.representation_of(box) != kernel.ANALYTIC:
        print("FAIL: the input box is not tagged analytic -- test precondition broken")
        return 1

    result = bridge.explode_brep(box)
    if result is None:
        print("FAIL: explode_brep(box) returned None, expected pieces")
        return 1
    pieces, source = result
    print(f"explode_brep(box): source={source!r} npieces={len(pieces)}")
    if len(pieces) < 2:
        print(f"FAIL: exploded into {len(pieces)} pieces, expected >= 2")
        return 1

    for i, p in enumerate(pieces):
        tag = kernel.representation_of(p)
        rec = kernel.recipe_of(p)
        print(f"piece[{i}]: faces={len(p.Faces)} tag={tag!r} "
              f"recipe={(rec or {}).get('kind') if isinstance(rec, dict) else rec} "
              f"master={kernel.master_of(p) is not None}")

        # contract 1: the exact piece must pass the analytic gate
        try:
            kernel.require_analytic(p, "STEP export")
            print("  require_analytic: PASS")
        except Exception as e:
            failures.append(f"piece[{i}] require_analytic refused: {e}")
            print(f"  require_analytic: REFUSED -> {e}")

        # contract 2: an exact OCCT operand must be available (master or recipe replay)
        shape, reason = bridge._occt_operand_or_reason(p)
        if shape is None:
            failures.append(f"piece[{i}] no exact operand: {reason}")
            print(f"  _occt_operand: None ({reason})")
        else:
            print("  _occt_operand: valid shape")

    # contract 3: the full export path must write a STEP for the whole selection
    tmp = tempfile.mkdtemp(prefix="bh0020-")
    out = os.path.join(tmp, "exploded.step")
    objs = [_FakeObj(p.Duplicate(), f"Surface{i}") for i, p in enumerate(pieces)]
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
        print("\nFAIL (BH-0020):")
        for f in failures:
            print(f"  - {f}")
        return 1
    print("\nPASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
