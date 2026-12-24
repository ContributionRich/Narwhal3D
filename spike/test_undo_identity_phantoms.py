#!/usr/bin/env python3
"""BH-0006 regression test: identity transforms must leave NO undo record.

Move with base == target, Rotate 0 degrees and Scale factor 1 are identity
transforms: they change nothing. The app's own rule (spike/test_undo.py,
"a command that changed nothing leaves no undo step" -- Zoom/Help follow it)
says such a command must not push an undo record. MEASURED on f9163b68: each
of them reports success ("Moved 1 object(s)" / "Rotated 1 object(s)" /
"Scaled 1 object(s)"), changes nothing, AND pushes a phantom record -- so the
user's next Undo says "Undoing Move" and visibly does nothing, and phantoms
crowd out real history under DEFAULT_LIMIT.

Run (expects EXIT=1 until fixed):
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 \
      spike/test_undo_identity_phantoms.py
Not wired into run_tests.sh on purpose (bug-hunt branch only).
"""
import copy
import importlib.util
import os
import sys
import types

ROOT = os.environ.get('NW_ROOT', os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
pkg = types.ModuleType('narwhal3d')
pkg.__path__ = [os.path.join(ROOT, 'narwhal3d')]
sys.modules['narwhal3d'] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


for rel in ('cplane', 'coords', 'osnap', 'options', 'bridge', 'undo', 'model',
            'analysis', 'native_arclength'):
    _load(f'narwhal3d.{rel}', f'narwhal3d/{rel}.py')
commands = _load('narwhal3d.commands', 'narwhal3d/commands.py')
model = sys.modules['narwhal3d.model']
import rhino3dm as r3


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
        return [type('O', (), {'name': n, 'Attributes': type('A', (), {'Name': n})()})
                for n in self.sel]

    def select_by_names(self, names):
        self.sel = list(names)
        return list(names)

    def object_by_name(self, name):
        return None


def fresh_ctx():
    """A document with ONE circle at (5,0) -- off the origin so a transform
    about the origin visibly moves it."""
    ctx = HeadlessCtx()
    g = r3.Circle(1.0).ToNurbsCurve()
    g.Translate(r3.Vector3d(5.0, 0.0, 0.0))
    ctx.model.add_object(g, 'Circle1')
    ctx.sel = ['Circle1']
    return ctx


def center_of(ctx):
    bb = ctx.model.file.Objects[0].Geometry.GetBoundingBox()
    return (round((bb.Min.X + bb.Max.X) / 2, 6),
            round((bb.Min.Y + bb.Max.Y) / 2, 6),
            round((bb.Min.Z + bb.Max.Z) / 2, 6))


def drive(ctx, key, lines):
    cmd = copy.deepcopy(commands.COMMANDS[key])
    msg, done = cmd.begin(ctx)
    n = 0
    while not done and n < 10:
        msg, done = cmd.feed(lines[n] if n < len(lines) else '', ctx)
        n += 1
    return msg, done


fails = []


def expect(cond, label, detail=''):
    print(('  ok   ' if cond else '  FAIL ') + label + (f'  [{detail}]' if detail else ''))
    if not cond:
        fails.append(label)


print('Identity transforms change nothing -- they must leave no undo record')

# Move: base point == to point -> zero displacement
ctx = fresh_ctx()
before = list(ctx.undo.undo_names())
msg, done = drive(ctx, 'move', ['5,0', '5,0'])
expect(done, 'Move (base == target) completes', f'msg={msg!r}')
expect(center_of(ctx) == (5.0, 0.0, 0.0), 'Move (base == target) changes nothing')
after = list(ctx.undo.undo_names())
expect(len(after) == len(before),
       'Move (base == target) leaves NO undo record',
       f'{before} -> {after} (phantom {msg!r})')

# Rotate: 0 degrees
ctx = fresh_ctx()
before = list(ctx.undo.undo_names())
msg, done = drive(ctx, 'rotate', ['5,0', '0'])
expect(done, 'Rotate 0 degrees completes', f'msg={msg!r}')
expect(center_of(ctx) == (5.0, 0.0, 0.0), 'Rotate 0 degrees changes nothing')
after = list(ctx.undo.undo_names())
expect(len(after) == len(before),
       'Rotate 0 degrees leaves NO undo record',
       f'{before} -> {after} (phantom {msg!r})')

# Scale: factor 1
ctx = fresh_ctx()
before = list(ctx.undo.undo_names())
msg, done = drive(ctx, 'scale', ['5,0', '1'])
expect(done, 'Scale factor 1 completes', f'msg={msg!r}')
expect(center_of(ctx) == (5.0, 0.0, 0.0), 'Scale factor 1 changes nothing')
after = list(ctx.undo.undo_names())
expect(len(after) == len(before),
       'Scale factor 1 leaves NO undo record',
       f'{before} -> {after} (phantom {msg!r})')

# CONTROL: a real move must still work exactly as before (one record, undo
# restores, redo restores) -- this is what proves the three checks above are
# testing the phantom and not a broken harness.
ctx = fresh_ctx()
before = list(ctx.undo.undo_names())
pre_center = center_of(ctx)
msg, done = drive(ctx, 'move', ['0,0', '5,0'])
expect(done and center_of(ctx) == (10.0, 0.0, 0.0),
       'control: a real move still moves the object', f'msg={msg!r}')
after = list(ctx.undo.undo_names())
expect(len(after) == len(before) + 1 and after[0] == 'Move',
       'control: a real move leaves exactly ONE "Move" record', f'{before} -> {after}')
ctx.undo_last()
expect(center_of(ctx) == pre_center, 'control: undo restores the original position')
ctx.redo_last()
expect(center_of(ctx) == (10.0, 0.0, 0.0), 'control: redo re-applies the move')

print()
if fails:
    print(f'{len(fails)} CHECKS FAILED (BH-0006: phantom undo records for identity transforms)')
    sys.exit(1)
print('ALL CHECKS PASSED')
