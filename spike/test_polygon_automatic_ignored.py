#!/usr/bin/env python3
"""BH-0009 regression test: Polygon Automatic must never be a SILENT no-op.

MEASURED on f9163b68: confirming "Automatic=Yes" for Polygon and drawing a
5+-sided polygon creates the REGULAR polygon -- identical fingerprint to the
no-option run -- with no message about the option. Automatic is a REAL
reference option: Reference help (commands/polygon): "If the polygon has 5 or
more sides, the Automatic option creates a star where the size of the outer
and inner points are equal. ... Distances 1 and 2 are equal." Narwhal's own
option help says the same ("For 5 or more sides, creates a star where the size
of the outer and inner points are equal.") -- yet the value is never read (no
opt.get("Automatic") anywhere in PolygonCmd), and the app's own SHOWN_OPTIONS
(which mirrors the MEASURED reference option list) does not even include it.

Contract (either fix direction passes, silence fails): Automatic=Yes with 5+
sides must EITHER produce a different output (the star: more vertices than
the regular polygon) OR refuse Automatic by name. A confirmation echo +
identical regular polygon + no message FAILS.

Run (expects EXIT=1 until fixed):
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 \
      spike/test_polygon_automatic_ignored.py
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

REFUSAL = re.compile(r'automatic.*(not implemented|unimplemented|refus|unsupported|'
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
            n = g.ToNurbsCurve()
            row.append(f'pts={len(n.Points)}')
        except Exception:
            pass
        try:
            bb = g.GetBoundingBox()
            row += [round(bb.Min.X, 3), round(bb.Min.Y, 3),
                    round(bb.Max.X, 3), round(bb.Max.Y, 3)]
        except Exception:
            pass
        out.append(tuple(row))
    return sorted(out)


def run(feeds):
    ctx = HeadlessCtx()
    cmd = copy.deepcopy(commands.COMMANDS['polygon'])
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


def check(sides):
    _, fp_b, msgs_b = run([str(sides), '0,0', '2,0'])
    _, fp_o, msgs_o = run(['Automatic', str(sides), '0,0', '2,0'])
    refused = any(REFUSAL.search(str(m)) for m in msgs_o)
    confirmed = any('Automatic=' in str(m) for m in msgs_o)
    changed = fp_o != fp_b
    expect(refused or changed,
           f'Polygon {sides} sides + Automatic: star produced or refused (not silent)',
           f'refused={refused} confirmed_echo={confirmed} changed={changed} '
           f'msgs={msgs_o} base_fp={fp_b} opt_fp={fp_o}')


print('CONTROL: Star mode produces a 12-vertex star (the star machinery exists)')
_, fp_s, msgs_s = run(['Star', '6', '0,0', '2,0'])
expect(any('pts=13' in str(row) for row in fp_s),
       'Star mode 6 sides -> 13 points (12 star vertices + close)', f'fp={fp_s} msgs={msgs_s}')

print()
print('BH-0009: Automatic=Yes with 5+ sides')
check(6)
check(5)

print()
if fails:
    print(f'{len(fails)} CHECKS FAILED (BH-0009: Polygon Automatic confirmed then '
          f'silently ignored -- no star despite the option help and the reference application)')
    sys.exit(1)
print('ALL CHECKS PASSED')
