"""In-app popups (Blender's own UI -- never a host program).

Runs the unchanged ``NARWHAL_OT_layer_color`` class from ``narwhal3d/ui.py`` inside a
real headless Blender: registers it, executes it with a chosen colour and checks the
layer receives exactly that 0..255 colour through ``set_layer_color``; an unknown layer
is cancelled and changes nothing.

Then the Save-changes question ``NARWHAL_OT_ask_yes_no_cancel``: a command waiting in
``filedialog`` is replayed with exactly the answer given by mouse or key, once each.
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
    "NARWHAL_OT_ask_yes_no_cancel", "_answer_question", "_redraw_window")]
assert len(question) == 3 and "subprocess" not in "".join(map(ast.unparse, question))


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
# The real operator and the real Rust dialog, fed the events Blender would deliver.
sys.path.insert(0, ROOT)
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
now = types.SimpleNamespace(register=lambda fn, first_interval=0.0: fn())
hooks = []


class Window:
    draw_handler_add = staticmethod(lambda fn, args, stage: hooks.append(fn) or fn)
    draw_handler_remove = staticmethod(lambda fn: hooks.remove(fn))


ui.bpy = types.SimpleNamespace(
    types=types.SimpleNamespace(Operator=bpy.types.Operator, Window=Window), props=bpy.props,
    app=types.SimpleNamespace(timers=now))
ui.sys, ui._ui_scale = sys, lambda: 2.0
ui._text_width = lambda text, size: len(text) * size * 0.5
exec(compile("from __future__ import annotations\n" + "\n".join(map(ast.unparse, question)),
             "ui.py", "exec"), ui.__dict__)
ask = ui.NARWHAL_OT_ask_yes_no_cancel
assert ask.bl_idname == "narwhal.ask_yes_no_cancel"
filedialog.set_backend(types.SimpleNamespace(in_app=True))
got, up, modal = [], [], []
QUESTION = "Save changes to A?"


def prompt(title, text, buttons, detail):
    up.append(types.SimpleNamespace(title=title, text=text, yes=buttons[0], no=buttons[1],
                                    detail=detail))
    return True


filedialog.set_prompter(prompt)
window = types.SimpleNamespace(
    width=1600, height=900, screen=types.SimpleNamespace(areas=[]))
context = types.SimpleNamespace(
    window=window, window_manager=types.SimpleNamespace(modal_handler_add=modal.append))


def event(kind, value="PRESS", at=(0, 0), **kwargs):
    base = dict(type=kind, value=value, mouse_x=at[0], mouse_y=at[1], unicode="", shift=False,
                ctrl=False, alt=False, oskey=False, is_repeat=False)
    return types.SimpleNamespace(**{**base, **kwargs})


def command():
    got.append(filedialog.ask_yes_no_cancel("Narwhal 3D", QUESTION, replay=command,
                                            buttons=("Save", "Don't Save"), detail="Lost."))


def answer(*events):
    """Ask, deliver `events` one by one, and return what the waiting command received."""
    got.clear()
    command()
    assert got == [(filedialog.PENDING, None)], got
    op = up[-1]
    op._end = lambda *args: ask._end(op, *args)
    assert ask.invoke(op, context, None) == {"RUNNING_MODAL"} and hooks and modal[-1] is op
    for n, item in enumerate(events, 1):
        item = item(op._question._call()["buttons"]) if callable(item) else item
        result = ask.modal(op, context, item)
        assert result == ({"FINISHED"} if n == len(events) else {"RUNNING_MODAL"}), (n, result)
    assert not hooks, "the dialog is gone once it is answered"
    return got[1:]


def click(name, value):
    return lambda boxes: event("LEFTMOUSE", value, (
        (boxes[name][0] + boxes[name][2]) / 2, (boxes[name][1] + boxes[name][3]) / 2))


try:
    OK, CANCEL = filedialog.OK, filedialog.CANCEL
    for name, want in (("yes", (OK, "yes")), ("no", (OK, "no")), ("cancel", (CANCEL, None))):
        assert answer(click(name, "PRESS"), click(name, "RELEASE")) == [want], (name, got)
    # the Enter that typed the command is still held: it never saves by itself
    assert answer(event("RET", is_repeat=True), event("RET", "RELEASE"),
                  event("RET")) == [(OK, "yes")], got
    assert answer(event("LEFT_ARROW"), event("RET")) == [(OK, "no")], got
    assert answer(event("ESC")) == [(CANCEL, None)], got
    op = up[-1]
    assert (op.yes, op.no, op.detail) == ("Save", "Don't Save", "Lost.")
    # Blender ending the modal itself (e.g. a file load) counts as Cancel, once
    got.clear()
    command()
    op = up[-1]
    op._end = lambda *args: ask._end(op, *args)
    ask.invoke(op, context, None)
    assert ask.modal(op, context, event("TIMER", "NOTHING")) == {"PASS_THROUGH"}
    ask.cancel(op, context)
    assert got[1:] == [(CANCEL, None)] and not hooks, got
    assert filedialog.answer("Narwhal 3D", QUESTION, OK, "yes") is False
finally:
    filedialog.set_prompter(None)
    filedialog.set_backend(None)
print("in-app question popup: OK (Save, Don't Save, Cancel by mouse and key, each replayed once)")
print("layer colour popup: OK (in-app picker, exact 0..255 colour, unknown layer refused)")
