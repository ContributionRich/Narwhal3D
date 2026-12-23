#!/usr/bin/env python3
"""BH-0007 regression test: Ellipse MarkFoci must never be a SILENT no-op.

MEASURED on f9163b68: confirming "MarkFoci=Yes" and drawing an ellipse in the
DEFAULT (centre) or CORNER flow creates the ellipse with NO focus points and
NO message -- the option is confirmed and then ignored. Only the FromFoci
flow places the foci (ellipse.rs: `Mode::FromFoci` computes
`mark_foci.then_some([f1, f2])`; Default/Corner/Diameter/Vertical hardcode
`foci = None` even when mark_foci is true).

The contract this test pins (either fix direction passes, silence fails):
  MarkFoci=Yes + a flow whose foci are computable (centre/axes) must EITHER
  place point objects at the exact foci (centre +- sqrt(a^2-b^2) along the
  major axis) OR refuse MarkFoci by name (the app's explicit-refusal policy --
  the native document adapter path already refuses it: commands.py:5967).
  A silent "Created Ellipse1" with no foci and no mention of MarkFoci FAILS.

Run (expects EXIT=1 until fixed):
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 \
      spike/test_ellipse_markfoci_ignored.py
Not wired into run_tests.sh on purpose (bug-hunt branch only).
"""
import copy
import importlib.util
import math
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
        return []

    def select_by_names(self, names):
        self.sel = list(names)
        return list(names)

    def object_by_name(self, name):
        return None


def run_ellipse(feeds):
    ctx = HeadlessCtx()
    cmd = copy.deepcopy(commands.COMMANDS['ellipse'])
    msg, done = cmd.begin(ctx)
    msgs = [msg]
    n = 0
    while not done and n < 10:
        msg, done = cmd.feed(feeds[n] if n < len(feeds) else '', ctx)
        msgs.append(msg)
        n += 1
    pts = []
    n_ellipse = 0
    for o in ctx.model.file.Objects:
        if isinstance(o.Geometry, r3.Point):
            p = o.Geometry.Location
            pts.append((p.X, p.Y, p.Z))
        elif 'Ellipse' in (o.Attributes.Name or ''):
            n_ellipse += 1
    return msgs[-1], pts, n_ellipse


fails = []


def expect(cond, label, detail=''):
    print(('  ok   ' if cond else '  FAIL ') + label + (f'  [{detail}]' if detail else ''))
    if not cond:
        fails.append(label)


def check_not_silent(label, msg, pts, n_ellipse, want_foci):
    """The contract: foci placed (exactly), OR an explicit refusal -- never silence."""
    if pts:
        ok = all(any(abs(p[0] - wx) < 1e-6 and abs(p[1] - wy) < 1e-6 and abs(p[2] - wz) < 1e-6
                     for p in pts)
                 for (wx, wy, wz) in want_foci)
        expect(ok, f'{label}: focus points placed at the exact foci',
               f'pts={[(round(a, 4), round(b, 4), round(c, 4)) for a, b, c in pts]} '
               f'want={want_foci}')
        return
    refused = ('markfoci' in str(msg).lower()
               and n_ellipse == 0)
    expect(refused, f'{label}: MarkFoci refused by name (not silent)',
           f'msg={msg!r} ellipses={n_ellipse}')


print('CONTROL: FromFoci + MarkFoci places the foci (the option IS wired there)')
msg, pts, n_el = run_ellipse(['FromFoci', 'MarkFoci', '-2,0,0', '2,0,0', '0,1.5,0'])
expect(len(pts) == 2, 'FromFoci+MarkFoci places 2 focus points',
       f'msg={msg!r} pts={pts}')
expect({(round(p[0], 6), round(p[1], 6), round(p[2], 6)) for p in pts}
       == {(-2.0, 0.0, 0.0), (2.0, 0.0, 0.0)},
       'FromFoci+MarkFoci foci are the input focus points', f'pts={pts}')

print()
print('BH-0007: Default (centre/axes) flow + MarkFoci=Yes')
# centre (0,0), a=2 along x, b=1 -> c = sqrt(4-1) = sqrt(3); foci (+-sqrt(3), 0)
c = math.sqrt(3.0)
msg, pts, n_el = run_ellipse(['MarkFoci', '0,0,0', '2,0,0', '0,1,0'])
check_not_silent('Default+MarkFoci', msg, pts, n_el,
                 [(-c, 0.0, 0.0), (c, 0.0, 0.0)])

print()
print('BH-0007: Corner flow + MarkFoci=Yes (corners (-2,-1)..(2,1) -> same ellipse)')
msg, pts, n_el = run_ellipse(['Corner', 'MarkFoci', '-2,-1,0', '2,1,0'])
check_not_silent('Corner+MarkFoci', msg, pts, n_el,
                 [(-c, 0.0, 0.0), (c, 0.0, 0.0)])

print()
if fails:
    print(f'{len(fails)} CHECKS FAILED (BH-0007: Ellipse MarkFoci silently ignored '
          f'outside the FromFoci flow)')
    sys.exit(1)
print('ALL CHECKS PASSED')
