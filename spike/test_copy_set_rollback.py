"""A refused copy set is all or nothing, and takes no Undo snapshot of its own (#493).

Plain Python (no Blender), on the real model, Undo stack and `commands._copy_set`; only
the making of one copy is replaced, so that a chosen copy can be refused.

- outside a record, in a fresh record and in one that already captured, a set whose SECOND
  copy is refused leaves no copy, no used copy name and no Undo step of its own;
- a set that succeeds takes no snapshot beyond the record's one "before": none at all once
  the record has captured (an Alt tap during a Gumball drag, every Array element after
  the first);
- a refused Alt tap (the production `ui._gumball_toggle_copy`) keeps the drag so far, and
  one Undo still takes the whole drag back.

The checks are then repeated on faulty copies of the production functions and must go RED.
"""
import ast
import os
import sys
import types
from unittest.mock import patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

import rhino3dm as r3  # noqa: E402
from narwhal3d import bridge, commands, gumball, undo  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

failures = []


def check(cond, label, detail=""):
    print(("  ok    " if cond else "  FAIL  ") + label + ("" if cond else f"  {detail!r}"))
    if not cond:
        failures.append(label)


class Ctx:
    """The parts of NarwhalContext that a copy set touches, on the real model and stack."""

    note_change = commands.NarwhalContext.note_change

    def __init__(self):
        self.model, self.undo, self.counters = NarwhalModel(), undo.UndoStack(), {}
        for name, x in (("Src A", 0.0), ("Src B", 1.0)):
            self.model.add_object(r3.Point(r3.Point3d(x, 0.0, 0.0)), name, None)

    def _restore_document(self, snap, rollback=None):
        self.model.restore(snap, rollback)

    def where(self):
        return {o.Attributes.Name: o.Geometry.Location.X for o in self.model.file.Objects}

    def move(self, dx):
        self.note_change("Move")
        for name in ("Src A", "Src B"):
            oid = self.model.object_id_by_name(name)
            x = self.model.file.Objects.FindId(oid).Geometry.Location.X
            assert self.model.replace_geometry(oid, r3.Point(r3.Point3d(x + dx, 0.0, 0.0)))


START = {"Src A": 0.0, "Src B": 1.0}


def copying(refuse=None):
    """Make each copy as `_duplicate_with_transform` does; `refuse` names a source whose
    copy is refused AFTER the document has it, as a failed display publication is."""
    def duplicate(ctx, name, xform, base):
        ctx.note_change(base)
        ctx.counters[base] = n = ctx.counters.get(base, 0) + 1
        x = ctx.where()[name] + xform.M03
        ctx.model.add_object(r3.Point(r3.Point3d(x, 0.0, 0.0)), f"{base} {n}", None)
        if name == refuse:
            raise RuntimeError("the display was refused")
        return f"{base} {n}"
    return patch.object(commands, "_duplicate_with_transform", duplicate)


def copy_set(ctx, dx=10.0, refuse=None):
    """The copies made, or the refusal."""
    with copying(refuse):
        try:
            return commands._copy_set(
                ctx, ["Src A", "Src B"], lambda _nm: r3.Transform.Translation(dx, 0.0, 0.0), "Copy")
        except RuntimeError as exc:
            return str(exc)


def refused_sets():
    ctx = Ctx()
    got = copy_set(ctx, refuse="Src B")
    check(got == "the display was refused", "outside a record: the refusal is re-raised", got)
    check(ctx.where() == START and ctx.counters == {},
          "outside a record: no copy and no used name is left", (ctx.where(), ctx.counters))
    check(ctx.undo.undo_names() == [] and not ctx.undo.recording,
          "outside a record: no Undo step and no open record", ctx.undo.undo_names())

    ctx = Ctx()
    ctx.undo.begin("Mirror")
    copy_set(ctx, refuse="Src B")
    check(ctx.where() == START and ctx.undo.recording,
          "in a fresh record: no copy is left and the record still belongs to its object", ctx.where())
    ctx.undo.end()
    check(ctx.undo.undo_names() == [], "in a fresh record: the set left nothing to undo",
          ctx.undo.undo_names())

    ctx = Ctx()
    ctx.undo.begin("Array")
    copy_set(ctx, 10.0)
    copy_set(ctx, 20.0, refuse="Src B")
    check(ctx.where() == START, "a later set of one command: the whole command is refused",
          ctx.where())


def snapshots():
    def counted(ctx, dx):
        calls = []
        real = ctx.model.snapshot
        with patch.object(ctx.model, "snapshot", lambda: calls.append(1) or real()):
            copy_set(ctx, dx)
        return len(calls)

    ctx = Ctx()
    check(counted(ctx, 10.0) == 1, "outside a record: the Undo step's own snapshot only")
    check(ctx.undo.undo_names() == ["Copy"], "outside a record: one Undo step for the set",
          ctx.undo.undo_names())
    ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore)
    check(ctx.where() == START, "one Undo removes the set", ctx.where())
    ctx.undo.begin("Array")
    got = [counted(ctx, 10.0), counted(ctx, 20.0), counted(ctx, 30.0)]
    check(got == [1, 0, 0], "in a record: one snapshot for the record, none per set", got)


def production(module, name, scope, swap=("", "")):
    """`name` from the module's source, with one piece of text swapped, defined in `scope`."""
    path = os.path.join(ROOT, "narwhal3d", module)
    with open(path, encoding="utf-8") as fh:
        source = fh.read()
    node = next(n for n in ast.parse(source).body
                if isinstance(n, ast.FunctionDef) and n.name == name)
    text = ast.get_source_segment(source, node)
    assert not swap[0] or text.count(swap[0]) == 1, swap[0]
    exec(compile(text.replace(*swap) if swap[0] else text, path, "exec"), scope)  # noqa: S102


def refused_alt_tap(swap=("", "")):
    ctx = Ctx()
    ctx.undo.begin("Gumball Move")
    ctx.move(7.0)                              # the drag so far, as `_gumball_flush` commits it
    st = {"kind": gumball.MOVE, "total": 7.0, "axis_dir": (1.0, 0.0, 0.0)}
    selected = [types.SimpleNamespace(name=n) for n in ("Src A", "Src B")]
    scope = {
        "_gumball_drag": st, "_gumball_flush": lambda _st: False, "gumball": gumball,
        "commands": commands, "app_state": types.SimpleNamespace(ctx=ctx),
        "bridge": types.SimpleNamespace(selected_display_objects=lambda: selected,
                                        translation_xform=bridge.translation_xform),
        "invalidate_snap_cache": lambda: None, "_tag_redraw_viewports": lambda: None}
    production("ui.py", "_gumball_drag_inverse", scope)
    production("ui.py", "_gumball_toggle_copy", scope, swap)
    with copying("Src B"), patch.object(
            commands, "apply_transform", lambda c, xform: c.move(xform.M03)):
        message = scope["_gumball_toggle_copy"]()
    check("copy failed" in message and st["copy"] is False,
          "a refused Alt tap says so and leaves copy mode", message)
    check(ctx.where() == {"Src A": 7.0, "Src B": 8.0},
          "a refused Alt tap leaves no copy and keeps the drag so far", ctx.where())
    ctx.undo.end()
    ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore)
    check(ctx.where() == START and ctx.undo.undo_names() == [],
          "one Undo takes the whole drag back", (ctx.where(), ctx.undo.undo_names()))


for run in (refused_sets, snapshots, refused_alt_tap):
    print(f"-- {run.__name__} --")
    run()

print("-- Undo recording off (file import): a set is made as before --")
ctx = Ctx()
ctx.undo.enabled = False
check(copy_set(ctx) == ["Copy 1", "Copy 2"] and len(ctx.where()) == 4, "the copies are made")


def mutant(what, run, expect, swap=None):
    """`run` must fail the check `expect` while one production function is faulty."""
    before, real = len(failures), commands._all_or_nothing_copies
    try:
        with patch("builtins.print", lambda *a, **k: None):
            if swap is None:
                run()
            else:
                production("commands.py", "_all_or_nothing_copies", vars(commands), swap)
                run()
    finally:
        commands._all_or_nothing_copies = real
    red = failures[before:]
    del failures[before:]
    check(any(expect in label for label in red), f"RED: {what}", red)


print("-- mutants --")
mutant("the document is not restored", refused_sets, "no copy and no used name",
       ("ctx._restore_document(before)", "pass"))
mutant("the record keeps its snapshot", refused_sets, "left nothing to undo",
       ("record.before = None", "pass"))
mutant("a set takes its own snapshot", snapshots, "none per set",
       ("result = make()", "ctx.model.snapshot(); result = make()"))
mutant("the drag is not re-applied",
       lambda: refused_alt_tap(("if dragged:", "if False:")), "keeps the drag so far")

print()
if failures:
    print(f"FAIL: {len(failures)} check(s): {failures}")
    sys.exit(1)
print("PASS: a refused copy set leaves nothing behind and takes no snapshot of its own")
