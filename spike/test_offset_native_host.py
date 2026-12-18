"""Curve Offset runs natively by default (command_core CommandId 44, CREATE_OFFSET_CURVE): the
real host drives the session, builds the exact offset and publishes it in one Undo record.

Python justification: drives Blender, the Python-owned Undo history and the rhino3dm document
the exact offset is built in; command_core's own protocol is covered by
native/command_core/tests/offset.rs.

Run:
  tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_offset_native_host.py
"""
import gc
import os
import sys
import traceback

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import commands, native_command  # noqa: E402
from narwhal3d.state import app_state as st  # noqa: E402

results = []


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


def run(command, *lines):
    st.start_command(command)
    for line in lines:
        st.feed_line(line)
    return st.history[-1]


outcomes = []
real_resolve = native_command.Session.resolve


def resolve(self, effect, outcome, revision, text=""):
    outcomes.append(outcome)
    return real_resolve(self, effect, outcome, revision, text)


native_command.Session.resolve = resolve

try:
    import rhino3dm as r3
    model, ctx = st.model, st.ctx

    def obj(name):
        oid = model.object_id_by_name(name)
        return model.file.Objects.FindId(oid) if oid else None

    def names():
        return sorted(o.Attributes.Name for o in model.file.Objects)

    _, line = ctx.add_geometry(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 0, 0)), "Crv")
    _, circle = ctx.add_geometry(
        r3.Circle(r3.Point3d(10, 0, 0), 5.0).ToNurbsCurve(), "Circ")
    ctx.select_by_names([])

    # 1. The native session owns the protocol: curve, then side; a number sets Distance.
    st.start_command("Offset")
    cmd = st.active_command
    check(cmd._native is not None, "Offset runs natively by default")
    check(cmd.prompt.startswith("Select curve"), "first prompt asks for the curve", cmd.prompt)
    st.feed_line(line)
    check(cmd.prompt.startswith("Side to offset") and "Distance=1" in cmd.prompt,
          "a named curve goes to the side prompt", cmd.prompt)
    st.feed_line("2.5")
    check(st.active_command is cmd and "Distance=2.5" in cmd.prompt,
          "a number at the side prompt sets Distance and keeps the prompt", cmd.prompt)
    # The live preview is drawn on the cursor's side at the session's Distance.
    preview = cmd.preview_curves(ctx.geom_by_name, (2.0, 7.0, 0.0))
    check(len(preview) == 1 and all(abs(p[1] - 2.5) < 1e-12 for p in preview[0]),
          "the live preview is the +2.5 side under the cursor", preview)
    info = ctx.undo._info()
    before = names()
    st.feed_line("2,1,0")
    got = st.history[-1]
    check(st.active_command is None and got == "Created Offset1 (d=2.5, exact)"
          and outcomes == [native_command.APPLIED],
          "the side pick offsets by Distance, resolved APPLIED", (got, outcomes))
    out = obj("Offset1").Geometry
    ends = [(out.PointAtStart.X, out.PointAtStart.Y), (out.PointAtEnd.X, out.PointAtEnd.Y)]
    check(ends == [(0.0, 2.5), (4.0, 2.5)], "the offset line is exact", ends)
    now = ctx.undo._info()
    check(now["undo_count"] == info["undo_count"] + 1 and ctx.undo.undo_names()[0] == "Offset",
          "exactly one Undo record named Offset", (info, now, ctx.undo.undo_names()[:2]))
    run("Undo")
    check(names() == before, "Undo removes the offset", names())
    run("Redo")

    # 2. Distance is sticky into the next session; a circle offsets to an exact circle.
    st.start_command("Offset")
    check("Distance=2.5" in st.active_command.prompt, "Distance is sticky",
          st.active_command.prompt)
    st.feed_line(circle)
    st.feed_line("Distance=2")
    st.feed_line("20,0,0")
    got = st.history[-1]
    check(got == "Created Offset2 (r=7)", "outside a circle: r=5 offset by 2", got)
    curve = obj("Offset2").Geometry
    nurbs = curve.ToNurbsCurve()
    circ = curve.TryGetCircle(1e-12)
    check(nurbs.IsRational and nurbs.Degree == 2 and circ is not None
          and abs(circ.Radius - 7.0) < 1e-12,
          "the offset circle is an exact rational NURBS circle",
          (nurbs.IsRational, nurbs.Degree, None if circ is None else circ.Radius))

    # 3. A refusal reports the host's sentence and changes nothing (no Undo record).
    info, before = ctx.undo._info(), names()
    got = run("Offset", circle, "Cap=Flat", "20,0,0")
    check(got == "Offset: Cap cannot be applied to a closed curve"
          and outcomes[-1] == native_command.FAILED_OUTCOME,
          "Cap on a closed curve is refused by name, resolved FAILED", (got, outcomes))
    check(names() == before and ctx.undo._info()["undo_count"] == info["undo_count"],
          "the refusal leaves no object and no Undo record")
    # Not positive: refused and the prompt stays.
    st.start_command("Offset")
    st.feed_line(line)
    st.feed_line("-1")
    check(st.history[-1] == "Offset: the distance must be positive"
          and st.active_command is not None, "a negative Distance is refused", st.history[-1])
    st.cancel()

    # 4. InCPlane uses the CPlane the session captured (world top here: same as the curve's).
    got = run("Offset", line, "InCPlane=Yes", "Distance=1", "2,-3,0")
    out = obj(got.split()[1]).Geometry if got.startswith("Created ") else None
    check(out is not None and abs(out.PointAtStart.Y + 1.0) < 1e-12,
          "InCPlane offsets in the CPlane to the picked side", got)

    # 5. SubCrv hands the command to the compatibility path, keeping what was typed.
    st.start_command("Offset")
    st.feed_line(line)
    st.feed_line("SubCrv")
    cmd = st.active_command
    check(cmd is not None and cmd._native is None and cmd.args[:1] == [line],
          "SubCrv hands off to the compatibility path", (cmd and cmd.args, cmd and cmd.prompt))
    st.cancel()

    # 6. Revert switch.
    os.environ[commands.PYTHON_OFFSET_ENV] = "1"
    try:
        st.start_command("Offset")
        check(st.active_command._native is None, "revert switch: Offset runs its Python protocol")
        st.cancel()
    finally:
        del os.environ[commands.PYTHON_OFFSET_ENV]

    gc.collect()
    check(native_command._lib().nc_session_count() == 0, "no native session leaked",
          native_command._lib().nc_session_count())
except Exception:  # noqa: BLE001
    results.append((False, "unexpected exception", traceback.format_exc()))

failed = [r for r in results if not r[0]]
for ok, label, detail in results:
    print(("ok   " if ok else "FAIL ") + label + ("" if ok or not detail else f": {detail}"))
print(f"\n{len(results) - len(failed)}/{len(results)} native Offset host checks passed")
sys.exit(1 if failed else 0)
