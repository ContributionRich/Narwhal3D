"""Research13 #76/#134: SelAll and Invert never select hidden or locked objects.

MEASURED (docs/measured/research_all_13/notes/076-Invert.md, 134-SelAll.md): with a line
hidden, `Invert` on an empty selection selected only the two visible lines, and with a
visible line selected it added only the other visible line; `SelAll` never counted hidden
or locked objects. The app used to build its candidate list from EVERY named document
object, so it would have selected hidden and locked ones too.

Headless: a stand-in `narwhal3d.ui` records what the command asks to select.

Run: tools/blender-patched/5.2/python/bin/python3.13 spike/test_research13_selection.py
"""
import importlib.util
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ADDON = os.path.join(ROOT, "narwhal3d")

_pkg = types.ModuleType("narwhal3d")
_pkg.__path__ = [ADDON]
_pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = _pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


_load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
_load("narwhal3d.undo", "narwhal3d/undo.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
r3 = bridge.r3

_applied = []
_ui = types.ModuleType("narwhal3d.ui")
_ui.apply_selection = lambda names: (_applied.append(list(names)) or list(names))
sys.modules["narwhal3d.ui"] = _ui
_pkg.ui = _ui


class Obj:
    def __init__(self, name):
        self.name = name


class Ctx:
    def __init__(self):
        self.model = model.NarwhalModel()
        self.selected = []

    def add(self, name, y, mode=None):
        self.model.add_object(bridge.make_line((0, y, 0), (4, y, 0)), name, 0)
        if mode is not None:
            for fobj in self.model.file.Objects:
                if fobj.Attributes.Name == name:
                    fobj.Attributes.Mode = mode

    def selected_objects(self):
        return [Obj(n) for n in self.selected]

    def select_by_names(self, names):
        self.selected = list(names)
        return self.selected

    def geom_by_name(self, name):
        for fobj in self.model.file.Objects:
            if fobj.Attributes.Name == name:
                return fobj.Geometry
        return None


checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(("  ok   " if ok else "  FAIL ") + label)


def run(key, ctx):
    _applied.clear()
    cmd = commands.COMMANDS[key].__class__()
    msg, done = cmd.begin(ctx)
    return set(_applied[-1]) if _applied else None, done


def fixture():
    ctx = Ctx()
    ctx.add("L1", 0)
    ctx.add("L2", 1)
    ctx.add("H", 2, r3.ObjectMode.Hidden)
    ctx.add("K", 3, r3.ObjectMode.Locked)
    return ctx


ctx = fixture()
got, done = run("selall", ctx)
check(done and got == {"L1", "L2"}, f"SelAll selects only visible, unlocked objects (got {got})")

ctx = fixture()
got, done = run("invert", ctx)
check(done and got == {"L1", "L2"},
      f"Invert of an empty selection: the visible objects only, never H or K (got {got})")

ctx = fixture()
ctx.selected = ["L2"]
got, done = run("invert", ctx)
check(done and got == {"L1"}, f"Invert with L2 selected adds only L1 (got {got})")

ctx = fixture()
ctx.selected = ["H"]          # the selection survives a Hide in the app
got, done = run("invert", ctx)
check(done and got == {"L1", "L2"},
      f"Invert drops a selected hidden object and never adds it back (got {got})")

# MEASURED (note 138): `_Select` -> "Select objects:"; typed `All` -> "3 curves added to
# selection." and the prompt stays open; Enter ends it.
ctx = fixture()
ctx.add("L3", 4)
cmd = commands.COMMANDS["select"].__class__()
msg, done = cmd.begin(ctx)
check(not done and cmd.prompt == "Select objects:", f"Select prompts {cmd.prompt!r}")
msg, done = cmd.feed("All", ctx)
check(not done and msg == "3 curves added to selection."
      and set(ctx.selected) == {"L1", "L2", "L3"},
      f"All: the 3 selectable curves, prompt still open ({msg!r}, {ctx.selected})")
msg, done = cmd.feed("", ctx)
check(done and set(ctx.selected) == {"L1", "L2", "L3"}, "Enter ends Select, selection kept")

ctx = fixture()
ctx.selected = ["K"]
cmd = commands.COMMANDS["select"].__class__()
cmd.begin(ctx)
check(ctx.selected == [], "Select starts from an empty selection (the app's earlier behaviour)")
msg, done = cmd.feed("L1", ctx)
msg, done = cmd.feed("L2", ctx)
check(not done and ctx.selected == ["L1", "L2"] and msg == "1 curve added to selection.",
      f"each typed name ADDS to the selection ({msg!r}, {ctx.selected})")

# #223: the native type filters read the host's brep face count -- a box is a
# polysurface, never a surface, and filters report the measured nouns.
ctx = fixture()
ctx.model.add_object(bridge.make_box((0, 0, 0), (1, 1, 0), 1), "B", 0)
for key, want, picked in (("selsrf", "No objects added to selection.", []),
                          ("selpolysrf", "1 polysurface added to selection.", ["B"])):
    ctx.selected = []
    msg, done = commands.COMMANDS[key].__class__().begin(ctx)
    check(done and msg == want and ctx.selected == picked, f"{key} on a box: {msg!r} {ctx.selected}")


# #223 correction, MEASURED (help, Lock): "You cannot select locked objects."; Hide
# "conceals selected objects from view". The type filters skip H and K too.
ctx = fixture()
msg, done = commands.COMMANDS["selcrv"].__class__().begin(ctx)
check(done and ctx.selected == ["L1", "L2"] and msg == "2 curves added to selection.",
      f"SelCrv never selects hidden or locked curves ({ctx.selected}, {msg!r})")


# #223 property family, native: the host reports real group memberships and user text.
ctx = fixture()
group = r3.Group()
group.Name = "Parts"
ctx.model.file.Groups.Add(group)
for fobj in ctx.model.file.Objects:
    if fobj.Attributes.Name in ("L2", "K"):
        fobj.Attributes.AddToGroup(0)
    if fobj.Attributes.Name in ("L1", "H"):
        fobj.Attributes.SetUserString("Material", "Steel")
        fobj.Attributes.SetUserString("Finish", "Matte")


def prop(key, *args, selected=()):
    ctx.selected = list(selected)
    command = commands.COMMANDS[key].__class__()
    command.args = list(args)
    msg, done = command.execute(ctx)
    return ctx.selected, msg


check(prop("selname", "l?") == (["L1", "L2"], "2 curves added to selection."), "SelName l? (H and K never)")
check(prop("selname", "l2", selected=["L1"]) == (["L1", "L2"], "1 curve added to selection."),
      "SelName adds after the current selection")
check(prop("selgroup", "Parts") == (["L2"], "1 curve added to selection."), "SelGroup skips the locked member")
check(prop("selgroup", "parts")[1] == "SelGroup: group 'parts' was not found", "SelGroup is case-sensitive")
check(prop("selkeyvalue", "material", "st*") == (["L1"], "1 curve added to selection."),
      "SelKeyValue matches one row, case-insensitively, never the hidden object")
check(prop("selkeyvalue", "Material", "Matte")[1] == "No objects added to selection.",
      "SelKeyValue never pairs a key and a value from different rows")
check(prop("selvalue", "")[1] == "SelValue: a pattern is required", "SelValue refuses an empty pattern")


# #223 rest of the family, native: SelLayer reads the host layer table and LayerIndex;
# SelPrev reads the host selection history.
ctx = fixture()
layer = r3.Layer()
layer.Name = "Parts B"
ctx.model.file.Layers.Add(layer)
for fobj in ctx.model.file.Objects:
    if fobj.Attributes.Name in ("L2", "K"):
        fobj.Attributes.LayerIndex = len(ctx.model.file.Layers) - 1
# Correction (MEASURED, help Lock: "You cannot select locked objects."): the locked K on
# the layer is not selected, and the count is what was selected.
check(prop("sellayer", '"parts*"') == (["L2"], "SelLayer: 1 object selected on Parts B"),
      "SelLayer matches a quoted pattern and never selects the locked object")
check(prop("sellayer", "nope")[1].startswith("SelLayer: no layer matching 'nope' (the document has: "),
      "SelLayer lists the document's layers when nothing matches")
selection_state = sys.modules["narwhal3d.selection_state"]
selection_state.clear_all()
check(prop("selprev")[1].startswith("SelPrev: there is no previous selection"), "SelPrev with no history")
selection_state.selection_changed(ctx.model, ["L1"])
selection_state.selection_changed(ctx.model, ["L2"])
check(prop("selprev", selected=["L2"]) == (["L2", "L1"], "1 curve added to selection."),
      "SelPrev adds the previous selection after the current one")
check(prop("selprev", selected=["l1"]) == (["l1"], "No objects added to selection."),
      "SelPrev never re-adds an already selected name (case-insensitive)")


# SelDup never selects a locked copy (the same correction); a locked copy still counts
# as a duplicate of the original.
ctx = fixture()
ctx.add("D", 0, r3.ObjectMode.Locked)   # same line as L1, locked
# #358 SelID, native: objects are matched by their real Attributes.Id, case-insensitively, with or
# without braces; it combines with the current selection exactly as SelName does.
def object_id(name):
    return next(str(f.Attributes.Id) for f in ctx.model.file.Objects if f.Attributes.Name == name)


l2 = object_id("L2")
check(prop("selid", "{" + l2.upper() + "}") == (["L2"], "1 curve added to selection."),
      "SelID: an upper-case ID in braces selects exactly that object")
check(prop("selid", l2, selected=["L1"]) == (["L1", "L2"], "1 curve added to selection."),
      "SelID adds after the current selection, as SelName does")
check(prop("selid", l2, selected=["L2"]) == (["L2"], "No objects added to selection."),
      "SelID of an already selected object adds nothing")
check(prop("selid", "00000000-0000-0000-0000-000000000000", selected=["L1"])
      == (["L1"], "SelID: no object with ID '00000000-0000-0000-0000-000000000000'"),
      "SelID: an unknown ID is reported by name and the selection is unchanged")
check(prop("selid", "not-an-id", selected=["L1"])[0] == ["L1"]
      and "is not an object ID" in prop("selid", "not-an-id", selected=["L1"])[1],
      "SelID: malformed text is refused by name and the selection is unchanged")
for hidden in ("H", "K"):
    got = prop("selid", object_id(hidden), selected=["L1"])
    check(got[0] == ["L1"] and "hidden or locked and cannot be selected" in got[1],
          f"SelID never selects the {hidden} object and says why ({got[1]!r})")
check(commands.COMMANDS["selid"].records_undo is False, "SelID records no Undo step")


ctx.add("E", 0)                         # same line as L1
check(prop("seldup") == (["E"], "Found 1 duplicate. 1 object added to selection."),
      "SelDup selects the unlocked copy only")


# #1020 SelVisible: native occlusion predicate + crossing window, two corner prompts,
# clean cancel at every prompt, and zero Undo records.
import ctypes as _ctypes
check(_ctypes.sizeof(commands.native_command._SelObject) == 88,
      "_SelObject ctypes layout matches 88-byte NcSelectionObject")
check(_ctypes.sizeof(commands.native_command._SelRequest) == 176,
      "_SelRequest ctypes layout matches 176-byte NcSelectionRequest")

ctx = fixture()
ctx.model.add_object(bridge.make_box((0, 0, 0), (2, 2, 0), 2), "FrontBox", 0)
ctx.model.add_object(bridge.make_box((0, 0, -4), (2, 2, 0), 2), "BackBox", 0)
ctx.model.add_object(bridge.make_box((10, 10, 0), (12, 12, 0), 2), "OutsideBox", 0)
ctx.model.add_object(bridge.make_box((0, 0, 0), (1, 1, 0), 1), "HiddenBox", 0)
for fobj in ctx.model.file.Objects:
    if fobj.Attributes.Name == "HiddenBox":
        fobj.Attributes.Mode = r3.ObjectMode.Hidden

def _facts(p0, p1):
    return ({"L1", "FrontBox", "BackBox", "HiddenBox"}, {"L1": 5, "FrontBox": 42, "BackBox": 0, "HiddenBox": 9})

ctx.visible_crossing_facts = _facts
ctx.selected = ["L1"]
cmd = commands.COMMANDS["selvisible"].__class__()
msg, done = cmd.begin(ctx)
check(not done and cmd.prompt == "First corner of crossing window:",
      f"SelVisible prompt 1 ({cmd.prompt!r})")
# Cancel at step 0 leaves selection unchanged and records no Undo.
msg_c0, done_c0 = cmd.feed("", ctx)
check(done_c0 and msg_c0 == "SelVisible cancelled" and ctx.selected == ["L1"],
      f"SelVisible cancels cleanly at step 0 ({msg_c0!r}, {ctx.selected})")

# Cancel at step 1 leaves selection unchanged and records no Undo.
cmd = commands.COMMANDS["selvisible"].__class__()
cmd.begin(ctx)
msg1, done1 = cmd.feed("0,0,0", ctx)
check(not done1 and cmd.prompt == "Other corner of crossing window:",
      f"SelVisible prompt 2 ({cmd.prompt!r})")
msg_c1, done_c1 = cmd.feed("", ctx)
check(done_c1 and msg_c1 == "SelVisible cancelled" and ctx.selected == ["L1"],
      f"SelVisible cancels cleanly at step 1 ({msg_c1!r}, {ctx.selected})")

# Complete two corners -> selects only unoccluded surface/mesh inside crossing window.
cmd = commands.COMMANDS["selvisible"].__class__()
cmd.begin(ctx)
cmd.feed("0,0,0", ctx)
msg2, done2 = cmd.feed("5,5,0", ctx)
check(done2 and ctx.selected == ["FrontBox"] and msg2 == "1 polysurface added to selection.",
      f"SelVisible selects unoccluded polysurface only ({ctx.selected}, {msg2!r})")
check(commands.COMMANDS["selvisible"].records_undo is False, "SelVisible records no Undo step")


failed = [label for ok, label in checks if not ok]
print(f"\n{len(checks) - len(failed)}/{len(checks)} passed")
sys.exit(1 if failed else 0)
