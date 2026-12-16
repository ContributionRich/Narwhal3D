#!/usr/bin/env python3
"""BH-0022 regression test: Rebuild's surface output must survive STEP export.

`RebuildCmd`'s surface path (commands.py:20506-20523) fits a new surface in Rust
(`rebuild.rebuild_surface`), wraps it with `r3.Brep.CreateFromSurface` and adds it
with NO master, NO recipe and NO representation tag -- `rebuild.py` contains no
tagging calls at all. `_tag_representation` (commands.py:1349) deliberately skips
non-solids ("curves/surfaces have nothing to declare"), so the new object enters
the document with `representation='unknown'` and BOTH export gates refuse it:

  * STEP: `kernel.require_analytic` raises ("representation unknown. Use an
    exact solid producer ...") -- while the command itself reports success
    ("Rebuilt 1 surface(s) -> Surface1. Maximum deviation = 2.26e-15", MEASURED);
  * STL/OBJ: `_export_meshes` refuses ("no exact shape behind").

MEASURED (bug-hunt probe): in-session, all three
formats refuse the rebuilt surface; after a .3dm save + APP reload
(`NarwhalModel.load` -> `rehydrate_document` -> `adopt_brep`, which registers a
master AND tags via `register_master`), the SAME object exports to all three
formats fine. The refusal is an in-session-only state defect with an
undiscoverable accidental workaround -- same family and shape as BH-0021
(OffsetSrf Solid=No) and BH-0014/BH-0020.

Note: Rebuild refuses surfaces that already carry a master OR a recipe
(`_classify_surface`), so its accepted inputs are exactly the recipe-less
surfaces -- this test feeds it a raw rhino3dm trimmed plane (no app producer,
no recipe), keeping the test independent of any BH-0014/BH-0021 fix.

Contract (user-visible, fix-agnostic): the object Rebuild creates from a surface
must (1) pass `kernel.require_analytic`, (2) have an exact OCCT operand via
`bridge._occt_operand`, and (3) export through `export_commands._export_step`
(a STEP file must be written). Any provenance-adding fix (tag + recipe, master
like `offset_surface_solid`, or an `_occt_operand` fallback) must turn it green.

Run (EXIT=0 when fixed):
  $PY spike/test_rebuild_surface_step_export.py
Needs the OCCT kernel (vendor/occt on PYTHONPATH + cadquery_ocp libs on
LD_LIBRARY_PATH) and the native cores (NARWHAL_GEOMETRY_CORE / NARWHAL_PURE_CORE).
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
import narwhal3d.commands as commands  # noqa: E402
import narwhal3d.export_commands as ex  # noqa: E402


class _FakeSettings:
    ModelUnitSystem = "Millimeters"


class _FakeDoc:
    Settings = _FakeSettings()


class _FakeModel:
    file = _FakeDoc()


class _FakeFile:
    Objects = []


class _FakeModelCtx:
    """`_layer_index_of` walks `ctx.model.file.Objects`; an empty list is enough."""
    file = _FakeFile()


class _FakeAttr:
    def __init__(self, name):
        self.Name = name


class _FakeObj:
    def __init__(self, geom, name):
        self.Geometry = geom
        self.Attributes = _FakeAttr(name)


class _FakeCtx:
    """The minimal command context RebuildCmd.execute touches. No bpy needed."""

    def __init__(self, geom, name):
        self._geom = geom
        self._name = name
        self.added = []
        self.model = _FakeModelCtx()

    def geom_by_name(self, name):
        return self._geom if name == self._name else None

    def add_geometry(self, geom, base_name, layer_index=None, **kwargs):
        self.added.append(geom)
        disp = base_name + str(len(self.added))
        return disp, disp


def _planar_input():
    """A raw 4x4 trimmed plane at z=0 -- rhino3dm-only, no app producer, so it
    carries NO recipe/master/tag and Rebuild accepts it (IsSurface=True, one face)."""
    pc = r3.PolyCurve()
    pts = [r3.Point3d(-2, -2, 0), r3.Point3d(2, -2, 0),
           r3.Point3d(2, 2, 0), r3.Point3d(-2, 2, 0),
           r3.Point3d(-2, -2, 0)]
    for i in range(4):
        pc.Append(r3.LineCurve(pts[i], pts[i + 1]).ToNurbsCurve())
    plane = r3.Plane(r3.Point3d(0, 0, 0), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 1, 0))
    b = r3.Brep.CreateTrimmedPlane(plane, pc)
    assert b is not None and b.IsValid and b.IsSurface and len(b.Faces) == 1
    return b


def main():
    failures = []

    inp = _planar_input()

    cmd = commands.RebuildCmd()
    cmd.opt["DeleteInput"] = False  # keep the fake context minimal
    cmd.args = [["Surf0"]]

    ctx = _FakeCtx(inp, "Surf0")
    try:
        msg, handled = cmd.execute(ctx)
    except Exception as e:  # noqa: BLE001
        print(f"FAIL: execute raised {e!r}")
        return 1
    print(f"execute -> handled={handled} msg={msg!r}")
    if not handled or not str(msg).startswith("Rebuilt"):
        failures.append(f"command did not report success: handled={handled} msg={msg!r}")

    out = ctx.added[0] if ctx.added else None
    if out is None:
        failures.append("add_geometry was never called -- no object was created")
        print("\nFAIL (BH-0022):")
        for f in failures:
            print(f"  - {f}")
        return 1

    rec = kernel.recipe_of(out)
    print(f"output: IsSolid={out.IsSolid} faces={len(out.Faces)} "
          f"tag={kernel.representation_of(out)!r} "
          f"recipe={(rec or {}).get('kind') if isinstance(rec, dict) else rec} "
          f"master={kernel.master_of(out) is not None}")

    # contract 1: it must pass the analytic gate
    try:
        kernel.require_analytic(out, "STEP export")
        print("  require_analytic: PASS")
    except Exception as e:  # noqa: BLE001
        failures.append(f"require_analytic refused: {e}")
        print(f"  require_analytic: REFUSED -> {e}")

    # contract 2: an exact OCCT operand must exist (master or recipe replay)
    shape, reason = bridge._occt_operand_or_reason(out)
    if shape is None:
        failures.append(f"no exact operand: {reason}")
        print(f"  _occt_operand: None ({reason})")
    else:
        print("  _occt_operand: valid shape")

    # contract 3: the STEP export path must write a file for it
    tmp = tempfile.mkdtemp(prefix="bh0022-")
    out_path = os.path.join(tmp, "rebuilt.step")
    try:
        emsg = ex._export_step(_FakeModel(), [_FakeObj(out.Duplicate(), "O0")], out_path)
        ok = os.path.exists(out_path) and os.path.getsize(out_path) > 0
        print(f"  _export_step: {emsg} (file ok={ok})")
        if not ok:
            failures.append("_export_step reported success but wrote no file")
    except Exception as e:  # noqa: BLE001
        failures.append(f"_export_step refused: {e}")
        print(f"  _export_step: REFUSED -> {e}")

    # contract 4: registering the output must not make it un-rebuildable. Its master is
    # built from its OWN exact faces, so Rebuild may rebuild it again.
    again = commands.RebuildCmd()
    again.opt["DeleteInput"] = False
    again.args = [["Again"]]
    ctx2 = _FakeCtx(out, "Again")
    msg2, _handled = again.execute(ctx2)
    print(f"  rebuild of the rebuilt surface -> {msg2!r}")
    if not str(msg2).startswith("Rebuilt") or not ctx2.added:
        failures.append(f"the rebuilt surface can no longer be rebuilt: {msg2!r}")

    if failures:
        print("\nFAIL (BH-0022):")
        for f in failures:
            print(f"  - {f}")
        return 1
    print("\nPASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
