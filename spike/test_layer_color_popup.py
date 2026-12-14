"""Layer colour popup (in-app, Blender's own colour picker -- never a host program).

Runs the unchanged ``NARWHAL_OT_layer_color`` class from ``narwhal3d/ui.py`` inside a
real headless Blender: registers it, executes it with a chosen colour and checks the
layer receives exactly that 0..255 colour through ``set_layer_color``; an unknown layer
is cancelled and changes nothing. Run: blender -b --factory-startup --python <this>.
"""
import ast
import os
import sys
import types

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from narwhal3d import colordialog  # noqa: E402  (pure module, no bpy)

source = open(os.path.join(ROOT, "narwhal3d", "ui.py"), encoding="utf-8").read()
node = next(n for n in ast.parse(source).body
            if isinstance(n, ast.ClassDef) and n.name == "NARWHAL_OT_layer_color")
assert "subprocess" not in ast.unparse(node), "the popup must not run a host program"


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
print("layer colour popup: OK (in-app picker, exact 0..255 colour, unknown layer refused)")
