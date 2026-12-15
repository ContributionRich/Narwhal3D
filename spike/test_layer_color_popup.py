"""In-app popups (Blender's own UI -- never a host program).

Runs the unchanged ``NARWHAL_OT_layer_color`` class from ``narwhal3d/ui.py`` inside a
real headless Blender: registers it, executes it with a chosen colour and checks the
layer receives exactly that 0..255 colour through ``set_layer_color``; an unknown layer
is cancelled and changes nothing.

Then the Save-changes question ``NARWHAL_OT_ask_yes_no_cancel``: a command waiting in
``filedialog`` is replayed with exactly the popup's answer -- Yes by default, No when
picked, Cancel from Esc -- and each answer is delivered once.
Run: blender -b --factory-startup --python <this>.
"""
import ast
import os
import sys
import types

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from narwhal3d import colordialog, filedialog  # noqa: E402  (pure modules, no bpy)

source = open(os.path.join(ROOT, "narwhal3d", "ui.py"), encoding="utf-8").read()
tree = ast.parse(source).body
node = next(n for n in tree if isinstance(n, ast.ClassDef) and n.name == "NARWHAL_OT_layer_color")
assert "subprocess" not in ast.unparse(node), "the popup must not run a host program"
question = [n for n in tree if getattr(n, "name", None) in (
    "NARWHAL_OT_ask_yes_no_cancel", "_answer_question")]
assert len(question) == 2 and "subprocess" not in "".join(map(ast.unparse, question))


class Layer:
    def __init__(self, name, color):
        self.name, self.color = name, color


class Tree:
    def __init__(self, *layers):
        self.layers = {layer.name: layer for layer in layers}

    def find(self, name):
        return self.layers.get(name)


calls, logs = [], []
layer = Layer("Walls", (10, 20, 30))
app_state = types.SimpleNamespace(layers=Tree(layer), log=logs.append)
pkg = types.ModuleType("narwhal3d")
pkg.colordialog = colordialog
pkg.filedialog = filedialog
sys.modules["narwhal3d"] = pkg
ns = {
    "__name__": "narwhal3d.ui", "__package__": "narwhal3d", "bpy": bpy,
    "app_state": app_state,
    "set_layer_color": lambda lay, rgb: calls.append((lay.name, rgb)) or f"{lay.name} color {rgb}",
    "apply_layer_state": lambda: None, "_tag_redraw_viewports": lambda: None,
}
ui = types.ModuleType("narwhal3d.ui")  # annotations resolve in the class's module
ui.__dict__.update(ns)
sys.modules["narwhal3d.ui"] = ui
exec(compile("from __future__ import annotations\n" + ast.unparse(node), "ui.py", "exec"), ui.__dict__)
cls = ui.NARWHAL_OT_layer_color
bpy.utils.register_class(cls)
try:
    result = bpy.ops.narwhal.layer_color("EXEC_DEFAULT", layer_name="Walls", color=(1.0, 0.5, 0.0))
    assert result == {"FINISHED"}, result
    assert calls == [("Walls", (255, 128, 0))], calls
    assert logs == ["Walls color (255, 128, 0)"], logs
    result = bpy.ops.narwhal.layer_color("EXEC_DEFAULT", layer_name="Nope", color=(0.0, 0.0, 0.0))
    assert result == {"CANCELLED"} and len(calls) == 1, (result, calls)
finally:
    bpy.utils.unregister_class(cls)
# -- the Save-changes question ----------------------------------------------
now = types.SimpleNamespace(register=lambda fn, first_interval=0.0: fn())
ui.bpy = types.SimpleNamespace(types=bpy.types, props=bpy.props,
                               app=types.SimpleNamespace(timers=now))
exec(compile("from __future__ import annotations\n" + "\n".join(map(ast.unparse, question)),
             "ui.py", "exec"), ui.__dict__)
ask = ui.NARWHAL_OT_ask_yes_no_cancel
assert ask.bl_idname == "narwhal.ask_yes_no_cancel"
filedialog.set_backend(types.SimpleNamespace(in_app=True))
opened, got = [], []
filedialog.set_prompter(lambda title, text: opened.append(text) or True)


def command():
    got.append(filedialog.ask_yes_no_cancel("Narwhal 3D", "Save changes to A?", replay=command))


bpy.utils.register_class(ask)
try:
    for kwargs, want in (({}, (filedialog.OK, "yes")), ({"answer": "no"}, (filedialog.OK, "no"))):
        got.clear()
        command()
        assert got == [(filedialog.PENDING, None)], got
        result = bpy.ops.narwhal.ask_yes_no_cancel(
            "EXEC_DEFAULT", title="Narwhal 3D", text="Save changes to A?", **kwargs)
        assert result == {"FINISHED"} and got[1:] == [want], (result, got)
    got.clear()
    command()
    ask.cancel(types.SimpleNamespace(title="Narwhal 3D", text="Save changes to A?"), None)
    assert got[1:] == [(filedialog.CANCEL, None)], got
    # answered once: a second delivery (e.g. Esc after OK) reaches nobody
    bpy.ops.narwhal.ask_yes_no_cancel("EXEC_DEFAULT", title="Narwhal 3D", text="Save changes to A?")
    assert len(got) == 2 and len(opened) == 3, (got, opened)
finally:
    bpy.utils.unregister_class(ask)
    filedialog.set_prompter(None)
    filedialog.set_backend(None)
print("in-app question popup: OK (Yes default, No, Cancel each replayed once)")
print("layer colour popup: OK (in-app picker, exact 0..255 colour, unknown layer refused)")
