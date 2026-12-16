#!/usr/bin/env python3
"""BH-0019 regression test: CloseCrv's endpoint-move branch (the DEFAULT
Tolerance=0 path) must produce a CLOSED curve.

The endpoint-move branch of `CloseCrvCmd.execute` (commands.py:13740-13744, the
`tol == 0 or gap <= tol` path) closes an open curve by moving its last control
point onto its first:

    n = bridge.control_point_count(geom)
    if n >= 2:
        ctx.note_change(self.name)
        bridge.set_control_point(geom, n - 1, start)   # endpoint move
        moved += 1

The endpoints end up coincident, but the curve's closed flag is never set, so
`IsClosed` stays False (MEASURED on 99a7e3fd: a degree-1 PolylineCurve
(0,0)->(3,0)->(3,4) after the move has curve_ends ((0,0,0),(0,0,0)) yet
IsClosed=False -- the flag is not derived from endpoint coincidence on this
build, and PolylineCurve.IsClosed has no setter). The command still reports
"Closed 1 by moving endpoints.", and every downstream IsClosed consumer then
treats the curve as open: `Area` silently re-prompts on it and re-running
CloseCrv loops forever re-"closing" it.

Internal inconsistency (MEASURED, probe_closec.py): the SAME command's LINE
branch (Tolerance>0 with a wide gap, CloseWideGapsWithLine=Yes default) replaces
the curve with a joined closed PolyCurve (`bridge.join_curves` -> IsClosed=True,
MEASURED). The two branches disagree about what "closed" means, and the broken
one is the DEFAULT.

closecrv.htm verbatim: "If Tolerance is set to zero, all selected open curves
are closed by moving endpoints." -- the result is a CLOSED curve.

Contract (user-visible, fix-agnostic): after CloseCrv (default Tolerance=0) runs
on an open polyline, the curve CloseCrv leaves behind -- edited in place, or
replaced via add_geometry the way the LINE branch does -- must satisfy
`IsClosed == True`. This test must go green.

Run (expects EXIT=1 until fixed):
  NW_ROOT=<tree under test> <python with the native cores> \
      spike/test_closec_endpoints_not_closed.py
Needs narwhal3d.commands to import (the Rust unit-table ABI: NARWHAL_PURE_CORE /
NARWHAL_GEOMETRY_CORE and friends, as <gate env> sets them). No
OCCT kernel, no GUI: bridge.make_polyline / curve_ends / control_point_count /
set_control_point / join_curves are pure rhino3dm. Not wired into run_tests.sh
on purpose (bug-hunt branch only).
"""
import os
import sys

ROOT = os.environ.get('NW_ROOT', os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

import narwhal3d.bridge as bridge  # noqa: E402
import narwhal3d.commands as commands  # noqa: E402


class _FakeSelected:
    def __init__(self, name):
        self.name = name


class _FakeFile:
    def __init__(self):
        self.Objects = []


class _FakeModel:
    """Just enough document for CloseCrv's replacement path (the LINE branch):
    an empty object table, id lookup -> None, no-op delete."""
    def __init__(self):
        self.file = _FakeFile()
    def object_id_by_name(self, name):
        return None
    def remove_object(self, oid):
        pass


class _FakeCtx:
    """The context CloseCrvCmd.execute touches on EITHER branch:
      * endpoint-move (in place): selected_objects, geom_by_name, note_change;
      * join/replace (LINE branch): + model (id lookup/remove), object_by_name,
        add_geometry. add_geometry is captured so the test can inspect whichever
        curve the command leaves behind."""
    def __init__(self, geom, name):
        self._geom = geom
        self._name = name
        self.model = _FakeModel()
        self.notified = []
        self.added = None

    def selected_objects(self):
        return [_FakeSelected(self._name)]

    def geom_by_name(self, name):
        return self._geom if name == self._name else None

    def note_change(self, *a, **k):
        self.notified.append(a)

    def object_by_name(self, name):
        return None

    def add_geometry(self, geom, base_name, layer_index=None, **kwargs):
        self.added = geom
        return base_name + "1", base_name + "1"


def _open_polyline():
    """An open degree-1 polyline (0,0)->(3,0)->(3,4): a 5-unit endpoint gap --
    the input the MEASURED probe_closec.py used."""
    return bridge.make_polyline([(0, 0, 0), (3, 0, 0), (3, 4, 0)], degree=1)


def main():
    geom = _open_polyline()
    if geom.IsClosed:
        print("FAIL: test precondition broken -- the input polyline is already closed")
        return 1
    ends = bridge.curve_ends(geom)
    if ends is None or ends[0] == ends[1]:
        print("FAIL: test precondition broken -- the input is not open with distinct ends")
        return 1

    cmd = commands.CloseCrvCmd()
    cmd.opt["Tolerance"] = 0.0                 # the DEFAULT: endpoint-move branch
    cmd.opt["CloseWideGapsWithLine"] = True
    ctx = _FakeCtx(geom, "PO")
    try:
        msg, handled = cmd.execute(ctx)
    except Exception as e:  # noqa: BLE001
        print(f"FAIL: execute raised {e!r}")
        return 1
    print(f"execute -> handled={handled} msg={msg!r}")

    # Whichever curve CloseCrv leaves behind: the in-place edit, or the replacement.
    result = ctx.added if ctx.added is not None else geom
    print(f"result: type={type(result).__name__} IsClosed={result.IsClosed} "
          f"ends={bridge.curve_ends(result)} (added={ctx.added is not None})")

    failures = []
    if not handled:
        failures.append(f"command not handled: handled={handled}")
    if not ctx.notified:
        failures.append("note_change was never called -- the close branch did not run")
    if not result.IsClosed:
        failures.append(
            "BH-0019: CloseCrv (default Tolerance=0) left the curve "
            f"IsClosed={result.IsClosed} (ends {bridge.curve_ends(result)}). "
            "The endpoint-move branch moves the endpoints to coincide but never "
            "sets the closed flag, so Area/CloseCrv still treat it as open; the "
            "LINE branch's join path produces IsClosed=True for the same job")

    if failures:
        print("\nFAIL (BH-0019):")
        for f in failures:
            print("  -", f)
        return 1
    print("\nPASS: CloseCrv (default) produced a closed curve")
    return 0


if __name__ == "__main__":
    sys.exit(main())
