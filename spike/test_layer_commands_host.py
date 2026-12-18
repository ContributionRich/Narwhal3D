#!/usr/bin/env python3
"""Native layer commands on the real host: the registered commands on a real `NarwhalContext`,
its document and Undo stack (only Blender display hooks are stubbed).

Run:
  scripts/run_suite.sh spike/test_layer_commands_host.py   (headless Blender: BLENDER_SUITES)

The rules live in native/command_core/src/layer_commands.rs (Rust tests there); this suite
checks only what Rust cannot reach: the plan lands on the document in ONE Undo step, an
abandoned command changes nothing, and copies keep their exact masters.
"""
import importlib.util
import os
import sys
import types

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg


def _load(name, relpath):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, "narwhal3d", relpath))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


bridge = _load("narwhal3d.bridge", "bridge.py")
model = _load("narwhal3d.model", "model.py")
_load("narwhal3d.options", "options.py")
commands = _load("narwhal3d.commands", "commands.py")
import narwhal3d.kernel as kernel  # noqa: E402
layer_commands = _load("narwhal3d.layer_commands", "layer_commands.py")

bridge.refresh_display_objects = lambda ctx, changes: True
bridge.note_display_changed = lambda names, removed=False: None
failures = []
CYL = PT = None


def check(cond, label):
    print(("  ok   " if cond else "  FAIL ") + label)
    if not cond:
        failures.append(label)


def fresh():
    """Layers 0 Default, 1 A, 2 B; CYL (exact cylinder) on 0, PT (a point) on 1."""
    ctx = commands.NarwhalContext(model.NarwhalModel())
    ctx.selected_objects = lambda: []
    ctx.rebuild_display = lambda: None
    ctx.selected = []
    ctx.select_by_names = lambda names: ctx.selected.extend(names)
    for name in ("A", "B"):
        ctx.model.add_layer(name)
    global CYL, PT
    bpy.data.batch_remove(list(bpy.data.objects))
    CYL = ctx.add_geometry(bridge.make_cylinder((0, 0, 0), 2.0, 5.0), "Cyl", 0)[1]
    PT = ctx.add_geometry(commands.r3.Point(commands.r3.Point3d(1, 2, 3)), "Pt", 1)[1]
    ctx.undo.clear()
    return ctx


def layer_of(ctx, name):
    return int(ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(name)).Attributes.LayerIndex)


def state(ctx):
    """Every fact a layer command can change: objects, the layer table, the current layer."""
    f = ctx.model.file
    return ([(o.Attributes.Name, int(o.Attributes.LayerIndex), str(o.Attributes.Mode)) for o in f.Objects],
            [(f.Layers[i].Name, f.Layers[i].Visible, f.Layers[i].Locked) for i in range(len(f.Layers))],
            ctx.model.current_layer_index)


def run(ctx, key, answers):
    cmd = type(commands.COMMANDS[key])()
    cmd.begin(ctx)
    out = (None, False)
    for text in answers:
        out = cmd.feed(text, ctx)
    return out


def abandoned(key, answers):
    """Start the command, answer all but the last prompt, then drop it (Esc)."""
    ctx = fresh()
    before, depth = state(ctx), len(ctx.undo._undo)
    cmd = type(commands.COMMANDS[key])()
    cmd.begin(ctx)
    for text in answers[:-1]:
        cmd.feed(text, ctx)
    check(len(ctx.undo._undo) == depth and state(ctx) == before,
          f"{key}: abandoned before the last answer changes nothing and records no Undo")


print("ChangeToCurrentLayer")
ctx = fresh()
ctx.model.set_current_layer(2)
depth = len(ctx.undo._undo)
msg, done = run(ctx, "changetocurrentlayer", [CYL, PT, ""])
check(done and layer_of(ctx, CYL) == 2 and layer_of(ctx, PT) == 2,
      f"both objects move to the current layer ({msg!r})")
check(len(ctx.undo._undo) == depth + 1, "one Undo step")
ctx.undo_last()
check(layer_of(ctx, CYL) == 0 and layer_of(ctx, PT) == 1, "Undo restores both layers")
depth = len(ctx.undo._undo)
ctx.model.set_current_layer(0)
msg, done = run(ctx, "changetocurrentlayer", [CYL, ""])
check(done and len(ctx.undo._undo) == depth and "0 objects" in msg,
      f"nothing to change records no Undo ({msg!r})")
abandoned("changetocurrentlayer", [CYL, ""])

print("SetLayerToObject")
ctx = fresh()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "setlayertoobject", [PT])
check(done and ctx.model.current_layer_index == 1 and len(ctx.undo._undo) == depth + 1,
      f"the picked object's layer is current, one Undo step ({msg!r})")
ctx.undo_last()
check(ctx.model.current_layer_index == 0, "Undo restores the current layer")
ctx.redo_last()
check(ctx.model.current_layer_index == 1, "Redo makes it current again")
depth = len(ctx.undo._undo)
msg, done = run(ctx, "setlayertoobject", [PT])
check(done and "already current" in msg and len(ctx.undo._undo) == depth,
      f"an already current layer records no Undo ({msg!r})")
abandoned("setlayertoobject", [PT])

print("OneLayerOff")
ctx = fresh()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "onelayeroff", [PT])
check(done and not ctx.model.file.Layers[1].Visible and ctx.model.file.Layers[0].Visible
      and len(ctx.undo._undo) == depth + 1, f"only the picked object's layer is off ({msg!r})")
ctx.undo_last()
check(ctx.model.file.Layers[1].Visible, "Undo turns it back on")
depth = len(ctx.undo._undo)
msg, done = run(ctx, "onelayeroff", [CYL])
check(done and ctx.model.file.Layers[0].Visible and len(ctx.undo._undo) == depth and "current" in msg,
      f"the current layer is refused with no Undo ({msg!r})")
abandoned("onelayeroff", [PT])

print("MatchLayer")
ctx = fresh()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "matchlayer", [CYL, "", PT])
check(done and layer_of(ctx, CYL) == 1 and len(ctx.undo._undo) == depth + 1,
      f"the selected object takes the picked object's layer in one Undo step ({msg!r})")
ctx = fresh()
depth = len(ctx.undo._undo)
cmd = type(commands.COMMANDS["matchlayer"])()
cmd.begin(ctx)
cmd.feed(CYL, ctx)
cmd.feed("", ctx)
msg, done = cmd.feed(CYL, ctx)
check(not done and "another layer" in msg and cmd.steps[cmd.step_index][1] == commands.OBJECTS
      and len(ctx.undo._undo) == depth, f"a target inside the selection re-prompts ({msg!r})")
msg, done = cmd.feed(PT, ctx)
check(done and layer_of(ctx, CYL) == 1 and len(ctx.undo._undo) == depth + 1,
      f"the next pick completes it in one Undo step ({msg!r})")
abandoned("matchlayer", [CYL, "", PT])

print("SelLayerNumber")
ctx = fresh()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "sellayernumber", ["1"])
check(done and ctx.selected == [PT] and len(ctx.undo._undo) == depth,
      f"layer number 1 selects Pt and records no Undo ({msg!r})")
ctx.selected.clear()
msg, done = run(ctx, "sellayernumber", ["7"])
check(done and ctx.selected == [] and "no layer number 7" in msg, f"out of range is reported ({msg!r})")

print("Layer Current")
from narwhal3d.state import app_state  # noqa: E402  (Layer acts on the app's document)
app_state.set_model(fresh().model)
app_state._rebuild_layers()
ctx = app_state.ctx
ctx.rebuild_display = lambda: None
depth = len(ctx.undo._undo)
cmd = type(commands.COMMANDS["layer"])()
cmd.begin(ctx)
msg, _ = cmd.feed("Current=B", ctx)
check(ctx.model.current_layer_index == 2 and len(ctx.undo._undo) == depth + 1,
      f"Layer Current makes B current in one Undo step ({msg!r})")
ctx.undo_last()
check(ctx.model.current_layer_index == 0, "Undo restores the previous current layer")

print("OneLayerOn")
ctx = fresh()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "onelayeron", ["b"])
layers = ctx.model.file.Layers
check(done and [layers[i].Visible for i in range(3)] == [False, False, True]
      and ctx.model.current_layer_index == 2 and len(ctx.undo._undo) == depth + 1,
      f"only B is on and current, one Undo step ({msg!r})")
ctx.undo_last()
layers = ctx.model.file.Layers
check([layers[i].Visible for i in range(3)] == [True, True, True]
      and ctx.model.current_layer_index == 0, "Undo turns every layer back on and restores the current layer")
msg, done = run(ctx, "onelayeron", [f"Select={PT}", ""])
check(done and ctx.model.current_layer_index == 1 and not ctx.model.file.Layers[0].Visible,
      f"Select names the layer by an object ({msg!r})")
from types import SimpleNamespace  # noqa: E402
ctx = fresh()
cmd = type(commands.COMMANDS["onelayeron"])()
cmd.begin(ctx)
msg, done = cmd.feed("Select", ctx)
check(not done and cmd.steps[cmd.step_index][1] == commands.OBJECTS,
      f"a bare Select turns the prompt into an object pick (viewport click routing) ({msg!r})")
ctx.selected_objects = lambda: [SimpleNamespace(name=PT)]   # what a viewport click selects
msg, done = cmd.feed("", ctx)
check(done and ctx.model.current_layer_index == 1 and not ctx.model.file.Layers[0].Visible,
      f"the picked object's layer is kept on ({msg!r})")
ctx = fresh()
msg, done = run(ctx, "onelayeron", ["Select", PT])
check(done and ctx.model.current_layer_index == 1, f"a typed name at the pick prompt works too ({msg!r})")
msg, done = run(ctx, "onelayeron", ["b"])
check(done and ctx.model.current_layer_index == 2, f"the next run asks for a layer name again ({msg!r})")
abandoned("onelayeron", [f"Select={PT}", ""])

print("CopyToLayer")
ctx = fresh()
depth, count = len(ctx.undo._undo), len(ctx.model.file.Objects)
msg, done = run(ctx, "copytolayer", [CYL, "", "A"])
names = [o.Attributes.Name for o in ctx.model.file.Objects]
copy = next((n for n in names if n not in (CYL, PT)), None)
check(done and copy is not None and len(names) == count + 1 and layer_of(ctx, copy) == 1
      and layer_of(ctx, CYL) == 0 and len(ctx.undo._undo) == depth + 1,
      f"one copy on layer A, the original stays, one Undo step ({msg!r})")
original, copied = ctx.geom_by_name(CYL), ctx.geom_by_name(copy) if copy else None
check(copied is not None and kernel.describe(copied) == kernel.describe(original)
      and len(copied.Faces) == 3, f"the copy is the same exact solid ({kernel.describe(copied)!r})")
master_o, master_c = kernel.master_of(original), kernel.master_of(copied)
check((master_o is None) == (master_c is None) and (master_c is None or master_c is not master_o),
      "an exact master is duplicated, never shared with the original")
ctx.undo_last()
check(len(ctx.model.file.Objects) == count, "Undo removes the copy")
msg, done = run(ctx, "copytolayer", [PT, "", "NewLayer=Yes", "SetCurrent=Yes", "Fresh"])
check(done and ctx.model.file.Layers[3].Name == "Fresh" and ctx.model.current_layer_index == 3,
      f"NewLayer creates the layer, SetCurrent makes it current ({msg!r})")
ctx.model.file.Layers[2].Locked = True
depth = len(ctx.undo._undo)
msg, done = run(ctx, "copytolayer", [PT, "", "B"])
check(done and "locked" in msg and len(ctx.undo._undo) == depth, f"a locked target is refused ({msg!r})")
ctx = fresh()
msg, done = run(ctx, "copytolayer", [CYL, "", "SelectObject", PT])
copies = [o.Attributes.Name for o in ctx.model.file.Objects if o.Attributes.Name not in (CYL, PT)]
check(done and len(copies) == 1 and layer_of(ctx, copies[0]) == 1,
      f"SelectObject picks the target layer by an object ({msg!r})")
abandoned("copytolayer", [CYL, "", "A"])

# A solid whose geometry IS an exact OCCT master (a box drilled by a cylinder): the copy
# must carry its own master with the same faces and recipe, and survive save + reload.
from narwhal3d.kernel import occt_backend as occt  # noqa: E402
ctx = fresh()
drilled = bridge.boolean_breps([bridge.make_box((0, 0, 0), (4, 4, 0), 4.0)],
                               bridge.make_cylinder((2, 2, -1), 1.0, 6.0), "DIFFERENCE")[0]
DRILLED = ctx.add_geometry(drilled, "Drilled", 0)[1]
ctx.undo.clear()
msg, done = run(ctx, "copytolayer", [DRILLED, "", "B"])
copy = next(o.Attributes.Name for o in ctx.model.file.Objects if int(o.Attributes.LayerIndex) == 2)
master_o, master_c = kernel.master_of(ctx.geom_by_name(DRILLED)), kernel.master_of(ctx.geom_by_name(copy))
check(done and master_o is not None and master_c is not None and master_c is not master_o
      and occt.face_types(master_c) == occt.face_types(master_o) == {"PLANE": 6, "CYLINDER": 1}
      and occt.is_airtight(master_c), f"the copy owns its own exact master {{PLANE:6, CYLINDER:1}} ({msg!r})")
recipe_o, recipe_c = kernel.recipe_of(ctx.geom_by_name(DRILLED)), kernel.recipe_of(ctx.geom_by_name(copy))
check(recipe_c.get("kind") == recipe_o.get("kind") == "native_master" and recipe_c.get("data") == recipe_o.get("data"),
      f"the copy keeps the exact recipe snapshot (kind {recipe_c.get('kind')!r})")
check(abs(occt.volume(master_c) - occt.volume(master_o)) < 1e-9, "same exact volume")

print("DupLayer")
ctx = fresh()
ctx.model.file.Layers[1].Color = (10, 20, 30, 255)
depth, count = len(ctx.undo._undo), len(ctx.model.file.Objects)
msg, done = run(ctx, "duplayer", ["A", ""])
layers = ctx.model.file.Layers
on_new = [o.Attributes.Name for o in ctx.model.file.Objects if int(o.Attributes.LayerIndex) == 3]
check(done and len(layers) == 4 and layers[3].Name == "A 001" and tuple(layers[3].Color)[:3] == (10, 20, 30)
      and len(on_new) == 1 and len(ctx.model.file.Objects) == count + 1 and len(ctx.undo._undo) == depth + 1,
      f"A 001 keeps A's colour and holds a copy of Pt, one Undo step ({msg!r})")
ctx.undo_last()
check(len(ctx.model.file.Layers) == 3 and len(ctx.model.file.Objects) == count, "Undo removes layer and copy")
msg, done = run(ctx, "duplayer", ["Default", "SetCurrent=Yes", "Solids"])
copy = next(o.Attributes.Name for o in ctx.model.file.Objects if int(o.Attributes.LayerIndex) == 3)
check(done and ctx.model.current_layer_index == 3 and len(ctx.geom_by_name(copy).Faces) == 3,
      f"the duplicated layer holds the exact cylinder copy and is current ({msg!r})")
ctx = fresh()
depth = len(ctx.undo._undo)
cmd = type(commands.COMMANDS["duplayer"])()
cmd.begin(ctx)
cmd.feed("A", ctx)
msg, done = cmd.feed("b", ctx)
check(not done and "another name" in msg and len(ctx.model.file.Layers) == 3
      and len(ctx.undo._undo) == depth, f"a used name re-prompts ({msg!r})")
msg, done = cmd.feed("A2", ctx)
check(done and ctx.model.file.Layers[3].Name == "A2" and len(ctx.undo._undo) == depth + 1,
      f"the next name duplicates the layer ({msg!r})")
abandoned("duplayer", ["A", ""])

print(f"\n{len(failures)} failure(s)")
sys.exit(1 if failures else 0)
