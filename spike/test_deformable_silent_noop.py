#!/usr/bin/env python3
"""BH-0008 regression test: Deformable must never be a SILENT no-op.

MEASURED on f9163b68: confirming "Deformable=Yes" for Ellipse (native session;
native/command_core/src/ellipse.rs declares toggle("Deformable") but never
consumes it -- build() has no deformable handling) and for Circle (the Python
framework confirms the toggle; CircleCmd stores it and still draws the exact
circle -- engine.rs CIRCLE_HOST_OPTIONS comment "Python stores it and still
draws the exact circle") creates the exact geometry with NO approximation and
NO message about the option.

The app's own policy is to refuse unimplemented options by name:
  - Arc's Deformable is refused exactly that way since g32-bh 88437422
    ("Arc: the Deformable option is not implemented yet", arc.rs);
  - the framework's MODE-option default refuses by name too (protocol.rs
    apply_option Branch: "{Command}: the {mode} option is not implemented yet").
TOGGLE options get no such default: they are confirmed ("Deformable=Yes") and
then silently dropped -- the BH-0003/BH-0004/BH-0007 class.

Contract this test pins (either fix direction passes, silence fails), per
command -- Deformable=Yes must EITHER be refused by name (a message matching
deformable + not-implemented/refused/unsupported wording) OR actually change
the output (a NURBS approximation differing from the exact baseline, with at
least one object created). A confirmation echo + identical exact geometry +
no refusal message FAILS.

Run (expects EXIT=1 until fixed):
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 \
      spike/test_deformable_silent_noop.py
Not wired into run_tests.sh on purpose (bug-hunt branch only).
"""
import copy
import importlib.util
import os
import re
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

REFUSAL = re.compile(r'deformable.*(not implemented|unimplemented|refus|unsupported|'
                     r'not available|cannot|no support)', re.I)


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
        return []

    def select_by_names(self, names):
        self.sel = list(names)
        return list(names)

    def object_by_name(self, name):
        return None


def fingerprint(ctx):
    out = []
    for o in ctx.model.file.Objects:
        g = o.Geometry
        row = [o.Attributes.Name, type(g).__name__]
        try:
            bb = g.GetBoundingBox()
            row += [round(bb.Min.X, 3), round(bb.Min.Y, 3), round(bb.Min.Z, 3),
                    round(bb.Max.X, 3), round(bb.Max.Y, 3), round(bb.Max.Z, 3)]
        except Exception:
            row += ['?'] * 6
        try:
            row.append(f'pts={len(g.ToNurbsCurve().Points)}')
        except Exception:
            pass
        out.append(tuple(row))
    return sorted(out)


def run(key, feeds):
    ctx = HeadlessCtx()
    cmd = copy.deepcopy(commands.COMMANDS[key])
    msgs = []
    msg, done = cmd.begin(ctx)
    msgs.append(msg)
    n = 0
    while not done and n < 10:
        msg, done = cmd.feed(feeds[n] if n < len(feeds) else '', ctx)
        msgs.append(msg)
        n += 1
    return ctx, fingerprint(ctx), [m for m in msgs if m]


fails = []


def expect(cond, label, detail=''):
    print(('  ok   ' if cond else '  FAIL ') + label + (f'  [{detail}]' if detail else ''))
    if not cond:
        fails.append(label)


def check(label, key, base_feeds):
    ctx_b, fp_b, msgs_b = run(key, base_feeds)
    ctx_o, fp_o, msgs_o = run(key, ['Deformable'] + base_feeds)
    refused = any(REFUSAL.search(str(m)) for m in msgs_o)
    confirmed = any('Deformable=' in str(m) for m in msgs_o)
    made = len(ctx_o.model.file.Objects) >= 1
    consumed = (fp_o != fp_b) and made
    expect(refused or consumed,
           f'{label}: Deformable refused by name or consumed (not silent)',
           f'refused={refused} confirmed_echo={confirmed} consumed={consumed} '
           f'msgs={msgs_o} base_fp={fp_b} opt_fp={fp_o}')


print('BH-0008: Ellipse Deformable (native session; ellipse.rs never consumes it)')
check('Ellipse', 'ellipse', ['0,0,0', '2,0,0', '0,1,0'])

print()
print('BH-0008: Circle Deformable (Python stores it, draws the exact circle)')
check('Circle', 'circle', ['0,0', '2'])

print()
if fails:
    print(f'{len(fails)} CHECKS FAILED (BH-0008: Deformable confirmed then silently '
          f'ignored -- Ellipse native session and Circle host path)')
    sys.exit(1)
print('ALL CHECKS PASSED')
