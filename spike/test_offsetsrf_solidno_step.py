#!/usr/bin/env python3
"""BH-0021 regression test: OffsetSrf Solid=No output must survive STEP export.

The Solid=No branch of `OffsetSrfCmd.execute` (commands.py:9415-9418) wraps
`offset.surface_offset(...)` with `r3.Brep.CreateFromSurface(res.curve)` and
registers NO master, NO recipe and NO representation tag. The output is an
exact surface (for planar input `surface_offset` reports `.exact=True`;
MEASURED max_deviation 2.2e-16), yet it enters the document with
`representation='unknown'`, no recipe and no master.

`_tag_representation` (commands.py:1349) deliberately skips non-solids
("curves/surfaces have nothing to declare"), so the document boundary does not
tag it either -- the in-document object is indistinguishable from the raw
producer output, and BOTH export paths refuse it:

  * STEP: `kernel.require_analytic` raises ("representation unknown. Use an
    exact solid producer ...") -- misleading, since the producer's own result
    says `.exact=True`; and even a bare ANALYTIC tag would not suffice:
    `_export_step`'s second gate (`bridge._occt_operand`: master, else recipe
    replay) would refuse with "no analytic solid behind it";
  * STL/OBJ: `_export_meshes` refuses ("no exact shape behind").

Internal inconsistency, MEASURED (bug-hunt probe):
the SAME command with the Solid=YES toggle produces a tagged analytic-master
with a thick_surface recipe that STEP-exports fine (15 KB); polysurface
OffsetSrf is always tagged (offset_polysurface_occt). Third instance of the
untagged-producer family (after BH-0014 `_piece_geometry` single-loop and
BH-0020 `explode_brep` brep route).

Contract (user-visible, fix-agnostic): the object OffsetSrf creates with
Solid=No must (1) pass `kernel.require_analytic`, (2) have an exact OCCT
operand via `bridge._occt_operand`, and (3) export through
`export_commands._export_step` (a STEP file must be written). Whether the fix
tags + records a planar_face recipe, registers a master like
`offset_surface_solid` does, or extends `_occt_operand`'s fallback, this test
must go green.

Run (EXIT=0 when fixed):
  $PY spike/test_offsetsrf_solidno_step.py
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


class _FakeAttr:
    def __init__(self, name):
        self.Name = name


class _FakeObj:
    def __init__(self, geom, name):
        self.Geometry = geom
        self.Attributes = _FakeAttr(name)


class _FakeCtx:
    """The minimal command context OffsetSrfCmd.execute touches: name lookup
    and add_geometry capture. No `.model` attribute, so `_document_tolerance`
    falls back to the documented 0.01 default (units.document_tolerance looks
    `narwhal3d.state` up in sys.modules, never imports it)."""

    def __init__(self, geom, name):
        self._geom = geom
        self._name = name
        self.added = None

    def geom_by_name(self, name):
        return self._geom if name == self._name else None

    def add_geometry(self, geom, base_name, layer_index=None, **kwargs):
        self.added = geom
        return base_name + "1", base_name + "1"


def _planar_input():
    """A single 4x4 planar surface at z=0 -- the input the MEASURED probe used."""
    pc = r3.PolyCurve()
    pts = [r3.Point3d(-2, -2, 0), r3.Point3d(2, -2, 0),
           r3.Point3d(2, 2, 0), r3.Point3d(-2, 2, 0),
           r3.Point3d(-2, -2, 0)]
    for i in range(4):
        pc.Append(r3.LineCurve(pts[i], pts[i + 1]).ToNurbsCurve())
    return bridge.make_planar_srf([pc])[0]


def main():
    failures = []

    inp = _planar_input()
    if not (isinstance(inp, r3.Brep) and bridge.is_single_surface(inp)):
        print("FAIL: test precondition broken -- input is not a single surface")
        return 1

    cmd = commands.OffsetSrfCmd()
    cmd.opt["Solid"] = False        # the BH-0021 scenario (the default is True)
    cmd.opt["DeleteInput"] = False  # keep the fake context minimal
    cmd.opt["Distance"] = 1.0
    cmd.args = ["Surf0", None]      # typed=None -> the Distance option is used

    ctx = _FakeCtx(inp, "Surf0")
    try:
        msg, handled = cmd.execute(ctx)
    except Exception as e:  # noqa: BLE001
        print(f"FAIL: execute raised {e!r}")
        return 1
    print(f"execute -> handled={handled} msg={msg!r}")
    if not handled or not str(msg).startswith("Created"):
        failures.append(f"command did not report success: handled={handled} msg={msg!r}")

    out = ctx.added
    if out is None:
        failures.append("add_geometry was never called -- no object was created")
        print("\nFAIL (BH-0021):")
        for f in failures:
            print(f"  - {f}")
        return 1

    rec = kernel.recipe_of(out)
    print(f"output: IsSolid={out.IsSolid} tag={kernel.representation_of(out)!r} "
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
    tmp = tempfile.mkdtemp(prefix="bh0021-")
    out_path = os.path.join(tmp, "offsetsrf.step")
    try:
        emsg = ex._export_step(_FakeModel(), [_FakeObj(out.Duplicate(), "O0")], out_path)
        ok = os.path.exists(out_path) and os.path.getsize(out_path) > 0
        print(f"  _export_step: {emsg} (file ok={ok})")
        if not ok:
            failures.append("_export_step reported success but wrote no file")
    except Exception as e:  # noqa: BLE001
        failures.append(f"_export_step refused: {e}")
        print(f"  _export_step: REFUSED -> {e}")

    if failures:
        print("\nFAIL (BH-0021):")
        for f in failures:
            print(f"  - {f}")
        return 1
    print("\nPASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
