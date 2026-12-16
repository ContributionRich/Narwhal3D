"""A refused copy set is all or nothing, and a refused copy leaves no Undo step (#493).

Plain Python (no Blender): the native display clone is replaced by a stub that refuses,
so the rollback in `commands._all_or_nothing_copies` and the owned Undo step in
`NarwhalContext._add_geometry` run on any host with the native model and Undo stack.

- a two-object set whose SECOND copy is refused leaves the document, the copy names
  and the Undo stack exactly as they were, and the refusal is re-raised by name;
- inside a caller's open record the set rolls the document back but leaves the
  record open for its owner (a command or a Gumball drag);
- with the Undo stack disabled, or no stack at all, a refused set still rolls back;
- a set that succeeds outside a record is ONE Undo step that removes every copy;
- a refused clone-sourced copy outside a record leaves no Undo step, while a copy
  that succeeds leaves exactly one;
- only a proper rigid motion takes the native display clone (`_duplicate_with_transform`
  asks the same native admission as the display-mesh reuse, #757).

The suite then re-runs each refusal with the rollback (or the owned step) disabled
and requires RED, so a check that cannot fail is caught.
"""
import os
import sys
import types
from unittest.mock import patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

import rhino3dm as r3  # noqa: E402
from narwhal3d import bridge, commands, undo  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

failures = []


def check(cond, label, detail=""):
    print(("  ok    " if cond else "  FAIL  ") + label + ("" if cond else f"  {detail!r}"))
    if not cond:
        failures.append(label)
    return cond


class Ctx:
    """The parts of NarwhalContext that a copy set touches, on the real model and stack."""

    def __init__(self):
        self.model = NarwhalModel()
        self.undo = undo.UndoStack()
        self.counters = {}

    def note_change(self, name=None):
        return commands.NarwhalContext.note_change(self, name)

    def next_name(self, base):
        n = self.counters.get(base, 0) + 1
        self.counters[base] = n
        return f"{base} {n}"

    def _restore_document(self, snap, rollback=None):
        self.model.restore(snap, rollback)
        return True

    def names(self):
        return sorted(o.Attributes.Name for o in self.model.file.Objects)

    def add_copy(self, base, x, refuse=False):
        """One copy as `_add_geometry` makes it: snapshot, name, add -- then the
        native display clone either succeeds or is refused."""
        self.note_change(base)
        name = self.next_name(base)
        self.model.add_object(r3.Point(r3.Point3d(x, 0.0, 0.0)), name, None)
        if refuse:
            raise bridge.NativeScenePublishRefused(
                "nh_scene_mesh_clone refused the display clone (status 7)")
        return name


def fixture():
    ctx = Ctx()
    ctx.model.add_object(r3.Point(r3.Point3d(0.0, 0.0, 0.0)), "Src A", None)
    ctx.model.add_object(r3.Point(r3.Point3d(1.0, 0.0, 0.0)), "Src B", None)
    ctx.undo.clear()
    return ctx


def refused_set(ctx):
    def make():
        return [ctx.add_copy("Copy", 10.0), ctx.add_copy("Copy", 11.0, refuse=True)]
    try:
        commands._all_or_nothing_copies(ctx, make, "Copy")
    except bridge.NativeScenePublishRefused as exc:
        return exc
    return None


def run_refusal_outside_record(label_suffix=""):
    ctx = fixture()
    names0, undo0 = ctx.names(), list(ctx.undo.undo_names())
    refusal = refused_set(ctx)
    ok = check(refusal is not None and "refused" in str(refusal),
               "the refused second copy is re-raised by name" + label_suffix, repr(refusal))
    ok &= check(ctx.names() == names0, "the first copy is rolled back too" + label_suffix,
                ctx.names())
    ok &= check(ctx.counters == {}, "no copy name is consumed" + label_suffix, ctx.counters)
    ok &= check(list(ctx.undo.undo_names()) == undo0 and not ctx.undo.recording,
                "the refused set leaves no Undo step and no open record" + label_suffix,
                (ctx.undo.undo_names(), ctx.undo.recording))
    return ok


print("-- a refused second copy rolls the whole set back (outside a record) --")
run_refusal_outside_record()

print("\n-- inside a caller's record the set rolls back and the record stays the caller's --")
ctx = fixture()
names0 = ctx.names()
ctx.undo.begin("Gumball Move")
refusal = refused_set(ctx)
check(refusal is not None, "the refusal reaches the caller", repr(refusal))
check(ctx.names() == names0, "the document is rolled back", ctx.names())
check(ctx.undo.recording, "the caller's record is still open for its owner")
ctx.undo.abandon()

print("\n-- a disabled or missing Undo stack: the document still rolls back --")


class BareCtx:
    """A context with a document and nothing else: no Undo stack, name counters or display."""

    def __init__(self):
        self.model = fixture().model

    def add_copy(self, _base, x, refuse=False):
        return Ctx.add_copy(self, "Copy", x, refuse)

    def note_change(self, _name=None):
        pass

    def next_name(self, base):
        return f"{base} {len(self.model.file.Objects)}"


disabled = fixture()
disabled.undo.enabled = False
for label, ctx in (("disabled", disabled), ("missing", BareCtx())):
    names0 = Ctx.names(ctx)
    refusal = refused_set(ctx)
    check(refusal is not None and Ctx.names(ctx) == names0,
          f"{label} stack: a refused set is rolled back and re-raised", (refusal, Ctx.names(ctx)))
    made = commands._all_or_nothing_copies(ctx, lambda c=ctx: [c.add_copy("Copy", 10.0)], "Copy")
    check(len(made) == 1 and len(Ctx.names(ctx)) == len(names0) + 1,
          f"{label} stack: a set that succeeds is kept", Ctx.names(ctx))
check(disabled.undo.undo_names() == [], "a disabled stack records nothing")

print("\n-- a set that succeeds is ONE Undo step that removes every copy --")
ctx = fixture()
names0 = ctx.names()
made = commands._all_or_nothing_copies(
    ctx, lambda: [ctx.add_copy("Copy", 10.0), ctx.add_copy("Copy", 11.0)], "Copy")
check(made == ["Copy 1", "Copy 2"], "both copies are made", made)
check(ctx.undo.undo_names() == ["Copy"], "one Undo step for the set", ctx.undo.undo_names())
record = ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore)
check(record is not None and record.name == "Copy" and ctx.names() == names0,
      "one Undo removes both copies", ctx.names())


def owned_add(ctx, refuse):
    """`NarwhalContext._add_geometry` with its body replaced by one stubbed copy."""
    host = types.SimpleNamespace(
        undo=ctx.undo,
        _add_geometry_body=lambda geom, base, layer, pub, attrs, clone: (
            None, ctx.add_copy(base, 20.0, refuse=refuse)))
    try:
        return commands.NarwhalContext._add_geometry(
            host, None, "Copy", None, clone_source="Src A")
    except bridge.NativeScenePublishRefused as exc:
        return exc


print("\n-- a refused clone-sourced copy outside a record leaves no Undo step --")
ctx = fixture()
got = owned_add(ctx, refuse=True)
check(isinstance(got, bridge.NativeScenePublishRefused), "the refusal is re-raised", got)
check(ctx.undo.undo_names() == [] and not ctx.undo.recording,
      "no Undo step and no open record", (ctx.undo.undo_names(), ctx.undo.recording))
ctx = fixture()
got = owned_add(ctx, refuse=False)
check(not isinstance(got, Exception) and ctx.undo.undo_names() == ["Copy"],
      "a copy that succeeds is exactly one Undo step", (got, ctx.undo.undo_names()))

print("\n-- only a proper rigid motion is copied by the native display clone --")


def transform(rows):
    xf = r3.Transform(1.0)
    for r, row in enumerate(rows):
        for c, value in enumerate(row):
            setattr(xf, f"M{r}{c}", float(value))
    return xf


def clone_source_for(xf, available=True):
    ctx, seen = fixture(), []
    ctx.geom_by_name = lambda name: r3.Point(r3.Point3d(0.0, 0.0, 0.0))
    ctx.add_geometry = lambda geom, base, layer, *, attributes, clone_source=None: (
        seen.append(clone_source) or (None, "Copy 1"))
    with patch.object(bridge, "can_clone_display_object", lambda: available), \
            patch.object(bridge, "transform_geometry", lambda geom, _xf: geom), \
            patch.object(commands, "_source_attributes", lambda _ctx, _name: (None, None)):
        assert commands._duplicate_with_transform(ctx, "Src A", xf, "Copy") == "Copy 1"
    return seen[0]


QUARTER = ((0, -1, 0, 5), (1, 0, 0, -7), (0, 0, 1, 2), (0, 0, 0, 1))
for label, rows in (("translation", ((1, 0, 0, 5), (0, 1, 0, -7), (0, 0, 1, 2), (0, 0, 0, 1))),
                    ("quarter turn", QUARTER)):
    got = clone_source_for(transform(rows))
    check(got is not None and got[0] == "Src A"
          and list(got[1]) == [float(v) for row in rows for v in row],
          f"a {label} clones the source's display mesh by that exact matrix", got)
for label, rows in (("scaled", ((2, 0, 0, 0), (0, 2, 0, 0), (0, 0, 2, 0), (0, 0, 0, 1))),
                    ("mirrored", ((-1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 0, 1))),
                    ("sheared", ((1, 0.25, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 0, 1)))):
    got = clone_source_for(transform(rows))
    check(got is None, f"a {label} copy is meshed normally, never cloned", got)
check(clone_source_for(transform(QUARTER), available=False) is None,
      "a runtime without nh_scene_mesh_clone meshes the copy normally")

print("\n-- mutants: each refusal check must go RED --")
before = len(failures)
quiet = []
with patch.object(Ctx, "_restore_document", lambda self, snap, rollback=None: True), \
        patch("builtins.print", lambda *a, **k: quiet.append(a)):
    run_refusal_outside_record(" [mutant: no document rollback]")
check(any("rolled back" in f for f in failures[before:]),
      "without the document rollback the first copy survives (RED)", failures[before:])
del failures[before:]

ctx = fixture()
with patch.object(undo.UndoStack, "abandon", lambda self: self.end()):
    owned_add(ctx, refuse=True)
check(ctx.undo.undo_names() != [],
      "without abandoning the owned step a refused copy leaves an Undo step (RED)",
      ctx.undo.undo_names())

print()
if failures:
    print(f"FAIL: {len(failures)} check(s): {failures}")
    sys.exit(1)
print("PASS: a refused copy set rolls back whole and leaves no Undo step")
