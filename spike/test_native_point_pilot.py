"""#205 pilot in the real host: `Point` runs its protocol in native/command_core.

Python justification: drives Blender, the Python-owned document and its existing
Undo history, which no Rust test can reach yet. Protocol behaviour itself is covered
by the Rust suites in native/command_core/tests.

Run:
  NARWHAL_APPLICATION_CORE=<lib with nc_* exports> \
    tools/blender-5.2.2-linux-x64/blender -b --factory-startup --python spike/test_native_point_pilot.py
"""
import gc
import os
import sys
import tempfile
import traceback

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import commands, native_command  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state as st  # noqa: E402

results = []


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


def points(model):
    return [(o.Geometry.Location.X, o.Geometry.Location.Y, o.Geometry.Location.Z) for o in model.file.Objects
            if type(o.Geometry).__name__ == "Point"]


calls = {"feed": 0, "resolve": 0}
for name in calls:
    original = getattr(native_command.Session, name)

    def counted(self, *args, _name=name, _original=original, **kwargs):
        calls[_name] += 1
        return _original(self, *args, **kwargs)
    setattr(native_command.Session, name, counted)


def python_protocol(*_args, **_kwargs):
    raise AssertionError("Point must not use the Python Command._feed protocol")


try:
    model, ctx = st.model, st.ctx
    base = commands.Command._feed
    commands.Command._feed = python_protocol           # proves the native path is the only one
    undo_before = ctx.undo._info()["undo_count"]

    st.start_command("Point")
    check(st.active_command.prompt == "Location of point object:", "native prompt",
          st.active_command.prompt)
    st.feed_line("abc")
    check(st.history[-1] == "'abc' is not a number (unknown name: abc)", "native parse message",
          st.history[-1])
    st.feed_line("w1.25,-2.5,3.75")
    check(st.active_command is None and st.history[-1].startswith("Created Point"),
          "acknowledged creation reported", st.history[-1])
    check(points(model) == [(1.25, -2.5, 3.75)], "exact point in the document", points(model))
    info = ctx.undo._info()
    check(info["undo_count"] == undo_before + 1, "exactly one Undo record", info)
    check(ctx.undo.undo_names()[0] == "Point", "record named after the command",
          ctx.undo.undo_names())
    check(calls["feed"] == 2 and calls["resolve"] == 1, "protocol ran natively", calls)

    st.start_command("Undo")
    check(points(model) == [], "Undo removes the point", points(model))
    st.start_command("Redo")
    check(points(model) == [(1.25, -2.5, 3.75)], "Redo restores it exactly", points(model))

    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "pilot.3dm")
        check(model.save(path), "save")
        check(points(NarwhalModel.load(path)) == [(1.25, -2.5, 3.75)],
              "exact point survives save and reload")

    # A failing document effect publishes nothing and leaves no history.
    count = ctx.undo._info()["undo_count"]
    original_add = ctx.add_geometry

    def refuse(*_args, **_kwargs):
        raise RuntimeError("kernel refused")
    ctx.add_geometry = refuse
    try:
        st.start_command("Point")
        st.feed_line("7,8,9")
    finally:
        del ctx.add_geometry
    check(ctx.add_geometry == original_add, "context restored")
    check(st.history[-1] == "Error: RuntimeError('kernel refused')", "failure reported, not success",
          st.history[-1])
    check(points(model) == [(1.25, -2.5, 3.75)], "failed effect published nothing", points(model))
    check(ctx.undo._info()["undo_count"] == count, "failed effect left no Undo record")

    # Failures AFTER insertion. A Redo entry must survive them, so make one first.
    st.start_command("Point", "w5,5,5")
    st.start_command("Undo")

    def coherent():
        """Document, display, history, naming and native sessions in one view."""
        import bpy
        gc.collect()
        info = ctx.undo._info()
        return {"points": points(model),
                "displays": sorted(o.name for o in bpy.data.objects if o.name.startswith("Point")),
                "undo": info["undo_count"], "redo": info["redo_count"],
                "open": info["open_record"], "depth": info["depth"],
                "counter": ctx.counters.get("Point"),
                "sessions": native_command._lib().nc_session_count()}

    expected = coherent()
    check(expected["redo"] >= 1 and expected["open"] is None, "baseline has Redo, no open record",
          expected)

    def fail_after_insertion(label, install, remove, message):
        install()
        try:
            st.start_command("Point")
            st.feed_line("9,9,9")
        finally:
            remove()
        check(st.history[-1] == message, f"{label}: failure reported, not success", st.history[-1])
        check(st.active_command is None, f"{label}: command ended")
        got = coherent()
        check(got == expected, f"{label}: document/display/history/naming/session restored",
              {k: (got[k], expected[k]) for k in got if got[k] != expected[k]})

    # 1. Inserted into the document, then the display step raises.
    real_display = ctx._make_display_object

    def display_fails(*args, **kwargs):
        check(len(points(model)) == len(expected["points"]) + 1, "1: point was inserted first")
        raise RuntimeError("display failed")
    fail_after_insertion("1 insertion then exception",
                         lambda: setattr(ctx, "_make_display_object", display_fails),
                         lambda: delattr(ctx, "_make_display_object"),
                         "Error: RuntimeError('display failed')")
    check(ctx._make_display_object == real_display, "display hook restored")

    # 2. Inserted and displayed, then the native acknowledgement fails.
    counted_resolve = native_command.Session.resolve

    def resolve_fails(self, effect, outcome, revision, text=""):
        if outcome == native_command.APPLIED:
            check(len(points(model)) == len(expected["points"]) + 1, "2: point was inserted first")
            raise native_command.CommandError("acknowledgement lost")
        return counted_resolve(self, effect, outcome, revision, text)
    fail_after_insertion("2 acknowledgement failure",
                         lambda: setattr(native_command.Session, "resolve", resolve_fails),
                         lambda: setattr(native_command.Session, "resolve", counted_resolve),
                         "Error: CommandError('acknowledgement lost')")

    # 3. Inserted and acknowledged, then finalizing the Undo record fails.
    acknowledged = []

    def end_fails():
        acknowledged.append(len(points(model)))
        raise RuntimeError("history unavailable")
    fail_after_insertion("3 Undo finalization failure",
                         lambda: setattr(ctx, "end_undo", end_fails),
                         lambda: delattr(ctx, "end_undo"),
                         "Error: RuntimeError('history unavailable')")
    check(acknowledged == [len(expected["points"]) + 1], "3: failed after insertion and acknowledgement",
          acknowledged)

    # 0. The display name is allocated, then insertion itself raises (nothing inserted).
    real_add_object = model.add_object

    def add_object_fails(*_args, **_kwargs):
        raise RuntimeError("insertion refused")
    fail_after_insertion("0 allocation then insertion failure",
                         lambda: setattr(model, "add_object", add_object_fails),
                         lambda: delattr(model, "add_object"),
                         "Error: RuntimeError('insertion refused')")
    check(model.add_object == real_add_object, "insertion hook restored")

    # 5. Inside an enclosing record (a macro): the outer record must not keep a capture
    # of the rolled-back attempt, or its owner would commit an empty "change".
    outer_before = ctx.undo._info()["undo_count"]
    ctx.begin_undo("Macro")
    native_command.Session.resolve = resolve_fails
    try:
        st.start_command("Point")
        st.feed_line("9,9,9")
    finally:
        native_command.Session.resolve = counted_resolve
    check(st.history[-1] == "Error: CommandError('acknowledgement lost')",
          "5: failure reported, not success", st.history[-1])
    check(ctx.undo._info()["depth"] == 1, "5: the enclosing record stays open for its owner",
          ctx.undo._info())
    ctx.end_undo()
    check(ctx.undo._info()["undo_count"] == outer_before,
          "5: enclosing record holds no capture of the rolled-back attempt", ctx.undo._info())
    check(points(model) == expected["points"], "5: nested attempt rolled back", points(model))

    # 4. History still works afterwards: Redo restores the earlier point, and the next
    # creation takes the name the failed attempts would have used.
    st.start_command("Redo")
    check(points(model)[-1] == (5.0, 5.0, 5.0), "Redo intact after failures", points(model))
    predicted = f"Point{(ctx.counters.get('Point') or 0) + 1}"
    st.start_command("Point", "w6,6,6")
    check(st.history[-1] == f"Created {predicted}", "no display name was consumed by failures",
          (st.history[-1], predicted))
    count = ctx.undo._info()["undo_count"]

    for action in ("enter", "escape"):
        st.start_command("Point")
        st.feed_line("") if action == "enter" else st.cancel()
        check(st.history[-1] == "Point cancelled", f"{action} cancels", st.history[-1])
    check(ctx.undo._info()["undo_count"] == count, "cancellation left no Undo record")

    st.start_command("Point", "w0,0,1")              # inline argument, no begin()
    check(points(model)[-1] == (0.0, 0.0, 1.0), "inline argument creates", points(model))

    commands.Command._feed = base
    gc.collect()
    check(native_command._lib().nc_session_count() == 0, "no native session leaked",
          native_command._lib().nc_session_count())
except Exception:  # noqa: BLE001
    results.append((False, "unexpected exception", traceback.format_exc()))

failed = [r for r in results if not r[0]]
for ok, label, detail in results:
    print(("ok   " if ok else "FAIL ") + label + ("" if ok or not detail else f": {detail}"))
print(f"\n{len(results) - len(failed)}/{len(results)} native Point pilot checks passed")
sys.exit(1 if failed else 0)
