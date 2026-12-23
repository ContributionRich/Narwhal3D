"""BH-0003: typed object names at a "Select objects" (objects_multi) step.

A name typed at the prompt is echoed ("Circle2 added (1 so far)") and confirmed
with Enter. The command must then act on EXACTLY the typed objects -- not on
whatever happens to be selected -- and an unknown name must be refused by name.
Before the fix Move/Copy/Delete/Rotate/Hide/Lock/Join acted on the live
selection: the wrong object was moved or DELETED, or "Moved 0 object(s)" was
reported for a named object that never moved.

Every case drives the real `Command.begin`/`feed`/`execute` with a real
`NarwhalModel`. A "click" is simulated by changing the context's selection while
the prompt is open -- the UI's selection gesture at an objects step.
Python here is host glue: it drives the Python command layer under test.

Run: blender -b --factory-startup --python-exit-code 1 --python <this>
     (append `-- --mutations` to prove the shared resolution is load-bearing).
"""
import copy
import importlib.util
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


for _rel in ("cplane", "coords", "osnap", "options", "bridge", "undo", "model",
             "analysis", "native_arclength"):
    _load(f"narwhal3d.{_rel}", f"narwhal3d/{_rel}.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
analysis = sys.modules["narwhal3d.analysis"]
model = sys.modules["narwhal3d.model"]
r3 = commands.r3
# Display-only helpers need real scene objects / UI rows, which a headless
# context has none of; the document-level set choice proven here is unaffected.
commands._remove_display_objects = lambda obs: None
ui = _load("narwhal3d.ui", "narwhal3d/ui.py")


def _no_rows(names):
    raise RuntimeError("headless: no UI rows")


ui.object_ids_for_names = _no_rows


class HeadlessCtx(commands.NarwhalContext):
    def __init__(self):
        super().__init__(model.NarwhalModel())
        self.sel = []

    def add_geometry(self, geom, base_name, layer_index=0, **kw):
        self.note_change(base_name)
        display = self.next_name(base_name)
        obj_id, _ = self.model.add_object(geom, display, layer_index)
        return obj_id, display

    def rebuild_display(self):
        pass

    def selected_objects(self):
        return [types.SimpleNamespace(name=n) for n in self.sel]

    def select_by_names(self, names, already_expanded=False):
        known = {o.Attributes.Name.lower(): o.Attributes.Name
                 for o in self.model.file.Objects}
        self.sel = [known[n.lower()] for n in names if n.lower() in known]
        return list(self.sel)


def drive(ctx, key, lines, click=None):
    """Feed `lines`; `click=(i, names)` selects `names` right after line i."""
    cmd = copy.deepcopy(commands.COMMANDS[key])
    msgs = [cmd.begin(ctx)]
    for i, line in enumerate(lines):
        if msgs[-1][1]:
            break
        msgs.append(cmd.feed(line, ctx))
        if click is not None and i == click[0]:
            ctx.sel = list(click[1])
    return msgs


def centre(ctx, name):
    for o in ctx.model.file.Objects:
        if o.Attributes.Name == name:
            lo, hi = analysis.bounding_box(o.Geometry)
            return tuple(round((float(a) + float(b)) / 2, 6)
                         for a, b in zip((lo.X, lo.Y, lo.Z), (hi.X, hi.Y, hi.Z)))
    return None


def names(ctx):
    return [o.Attributes.Name for o in ctx.model.file.Objects]


def mode(ctx, name):
    for o in ctx.model.file.Objects:
        if o.Attributes.Name == name:
            return o.Attributes.Mode
    return None


def two_circles():
    ctx = HeadlessCtx()
    drive(ctx, "circle", ["2,0", "1"])
    drive(ctx, "circle", ["10,0", "1"])
    assert names(ctx) == ["Circle1", "Circle2"], names(ctx)
    return ctx


failures = []


def check(cond, label, detail=""):
    print(("  ok   " if cond else "  FAIL ") + label + (f"  [{detail}]" if detail and not cond else ""))
    if not cond:
        failures.append(label)


def run_cases():
    print("A: Move, typed Circle2, nothing selected")
    ctx = two_circles()
    msgs = drive(ctx, "move", ["Circle2", "", "0,0", "5,0"])
    check(centre(ctx, "Circle2") == (15.0, 0.0, 0.0) and msgs[-1] == ("Moved 1 object(s)", True),
          "A: the typed object moves and the count is true", msgs[-1])

    print("B: Move, type Circle2 then click Circle1")
    ctx = two_circles()
    drive(ctx, "move", ["Circle2", "", "0,0", "5,0"], click=(0, ["Circle1"]))
    check(centre(ctx, "Circle2") == (15.0, 0.0, 0.0) and centre(ctx, "Circle1") == (2.0, 0.0, 0.0),
          "B: only the typed Circle2 moves; the clicked Circle1 stays")
    check(ctx.undo.undo_names()[:1] == ["Move"] and ctx.undo.undo_names().count("Move") == 1,
          "B: one Undo record for the Move", ctx.undo.undo_names())

    print("C: Delete, type Circle2 then click Circle1")
    ctx = two_circles()
    msgs = drive(ctx, "delete", ["Circle2", ""], click=(0, ["Circle1"]))
    check(names(ctx) == ["Circle1"], "C: the typed Circle2 is deleted, Circle1 kept", names(ctx))

    print("D: Copy, type Circle2 then click Circle1")
    ctx = two_circles()
    drive(ctx, "copy", ["Circle2", "", "0,0", "5,0", ""], click=(0, ["Circle1"]))
    extra = [n for n in names(ctx) if n not in ("Circle1", "Circle2")]
    check(len(extra) == 1 and centre(ctx, extra[0]) == (15.0, 0.0, 0.0),
          "D: the copy is of the typed Circle2", extra)

    print("E: Move, unknown typed name")
    ctx = two_circles()
    msgs = drive(ctx, "move", ["NoSuchObject", ""])
    check(msgs[2] == ("Move: no object named 'NoSuchObject'", False),
          "E: refused by name, command stays at the prompt", msgs[2:])
    check(centre(ctx, "Circle1") == (2.0, 0.0, 0.0) and centre(ctx, "Circle2") == (10.0, 0.0, 0.0),
          "E: nothing changed")

    print("E2: Delete, one known and one unknown name")
    ctx = two_circles()
    msgs = drive(ctx, "delete", ["Circle2", "Nope", ""])
    check(msgs[3] == ("Delete: no object named 'Nope'", False) and names(ctx) == ["Circle1", "Circle2"],
          "E2: the whole set is refused, nothing deleted", (msgs[3:], names(ctx)))

    print("F: Rotate Copy=No, type Circle2 then click Circle1")
    ctx = two_circles()
    drive(ctx, "rotate", ["Circle2", "", "0,0", "90"], click=(0, ["Circle1"]))
    check(centre(ctx, "Circle2") == (0.0, 10.0, 0.0) and centre(ctx, "Circle1") == (2.0, 0.0, 0.0),
          "F: only the typed Circle2 rotates")

    print("G: Rotate Copy=Yes (control: already honoured the names)")
    ctx = two_circles()
    drive(ctx, "rotate", ["Copy", "Circle2", "", "0,0", "90"], click=(1, ["Circle1"]))
    extra = [n for n in names(ctx) if n not in ("Circle1", "Circle2")]
    check(len(extra) == 1 and centre(ctx, extra[0]) == (0.0, 10.0, 0.0),
          "G: the rotated copy is of the typed Circle2", extra)

    print("H: Hide and Lock, type Circle2 then click Circle1")
    for key, want in (("hide", r3.ObjectMode.Hidden), ("lock", r3.ObjectMode.Locked)):
        ctx = two_circles()
        drive(ctx, key, ["Circle2", ""], click=(0, ["Circle1"]))
        check(mode(ctx, "Circle2") == want and mode(ctx, "Circle1") == r3.ObjectMode.Normal,
              f"H: {key} acts on the typed Circle2 only", (mode(ctx, "Circle1"), mode(ctx, "Circle2")))

    print("I: Join, type two touching lines while a third is selected")
    ctx = HeadlessCtx()
    drive(ctx, "line", ["0,0", "5,0"])
    drive(ctx, "line", ["5,0", "5,5"])
    drive(ctx, "line", ["20,0", "25,0"])
    msgs = drive(ctx, "join", ["Line1", "line2", ""], click=(0, ["Line3"]))
    check("Line3" in names(ctx) and "Line1" not in names(ctx) and "Line2" not in names(ctx),
          "I: the typed lines (case-insensitive) join; the clicked Line3 is untouched",
          (msgs[-1], names(ctx)))

    print("J: selection still works when nothing is typed")
    ctx = two_circles()
    ctx.sel = ["Circle1"]
    drive(ctx, "move", ["0,0", "5,0"])   # a preselection fills the set step
    check(centre(ctx, "Circle1") == (7.0, 0.0, 0.0) and centre(ctx, "Circle2") == (10.0, 0.0, 0.0),
          "J: a selected set (no typing) is unchanged behaviour")

    print("K: a typed set is not left selected for the next command")
    ctx = two_circles()
    msgs = drive(ctx, "area", ["Circle1", ""])
    check(msgs[-1][1] and "Area =" in str(msgs[-1][0]), "K: Area measured the typed Circle1",
          msgs[-1])
    check(ctx.sel == [], "K: Area Circle1 leaves nothing selected (gate 32 addon_e2e)", ctx.sel)


def mutations():
    """Each mutant removes one half of the shared resolution and must go RED."""
    global failures
    base = commands.Command
    mutants = {
        "no typed-set selection": ("_hold_typed_set", lambda self, typed, ctx: None),
        "no unknown-name refusal": ("_refuse_unknown_names", lambda self, typed, ctx: None),
        "no typed-set release": ("_release_typed_set", lambda self, ctx: None),
    }
    ok = True
    for label, (attr, fake) in mutants.items():
        original = getattr(base, attr)
        setattr(base, attr, fake)
        saved, failures = failures, []
        try:
            run_cases()
        finally:
            setattr(base, attr, original)
        red = bool(failures)
        failures = saved
        print(f"MUTANT {label}: {'RED' if red else 'GREEN (not caught!)'}")
        ok = ok and red
    return ok


run_cases()
if "--mutations" in sys.argv:
    if not mutations():
        failures.append("a mutant survived")
print("ALL PASS" if not failures else f"{len(failures)} FAIL: " + "; ".join(map(str, failures)))
sys.exit(1 if failures else 0)
