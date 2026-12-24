#!/usr/bin/env python3
"""BH-0010 regression test: Revolve of a tangent-continuous (G1) profile must
succeed with the DEFAULT options (SplitAtTangents=No).

MEASURED on f9163b68: revolving a PolyCurve profile with one exact G1 join --
quarter arc (1,0,0)->(0,1,0) tangent to line (0,1,0)->(-2,1,0) -- about the Z
axis with the DEFAULT options fails:
  "Revolve: native replay of the \\"revolve\\" recipe failed: the OCCT operation failed"
with NO output. SplitAtTangents=Yes succeeds (2 faces; the join becomes a joined
edge), and a KINKED profile succeeds in both modes. Reproducible with an
APP-CREATED profile too (join command on arc+line -> PolyCurve -> revolve,
probe <probe dir>/probe_bh0010_join.py under blender -b), so it is not
a synthetic-profile artifact.

Root cause (DERIVED): with SplitAtTangents=No the tangent run is merged into a
single exact rational NURBS curve (bridge.py _revolve_profile_recipe, :3690)
and the OCCT revolve of THAT merged curve fails inside the geometry_core recipe
replay (native/geometry_core/src/recipe.rs:549). The per-segment path
(SplitAtTangents=Yes) revolves the same profile fine.

Contract: revolving a valid G1 profile with default options MUST produce a
revolved Brep. A generic failure ("OCCT operation failed", no output) FAILS.
A better error message alone is NOT a fix: the operation is valid and the
geometry can be revolved -- the SplitAtTangents=Yes path proves it.

Run (expects EXIT=1 until fixed):
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 \
      spike/test_revolve_tangent_default_fails.py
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
        return [type('O', (), {'name': n, 'Attributes': type('A', (), {'Name': n})()})
                for n in self.sel]

    def select_by_names(self, names):
        self.sel = list(names)
        return list(names)

    def object_by_name(self, name):
        return None


def seed_profile(ctx, kinked=False):
    a = r3.Arc(r3.Point3d(1, 0, 0),
               r3.Point3d(math.cos(math.pi / 4), math.sin(math.pi / 4), 0),
               r3.Point3d(0, 1, 0))
    end = r3.Point3d(-1, 2, 0) if kinked else r3.Point3d(-2, 1, 0)
    ln = r3.LineCurve(r3.Point3d(0, 1, 0), end)
    pc = r3.PolyCurve()
    assert pc.Append(a) and pc.Append(ln)
    ctx.model.add_object(pc, 'Profile1')


def run_revolve(feeds, kinked=False):
    ctx = HeadlessCtx()
    seed_profile(ctx, kinked=kinked)
    ctx.sel = ['Profile1']
    cmd = copy.deepcopy(commands.COMMANDS['revolve'])
    msgs = []
    msg, done = cmd.begin(ctx)
    msgs.append(msg)
    n = 0
    while not done and n < 10:
        msg, done = cmd.feed(feeds[n] if n < len(feeds) else '', ctx)
        msgs.append(msg)
        n += 1
    breps = []
    for o in ctx.model.file.Objects:
        g = o.Geometry
        if isinstance(g, r3.Brep):
            try:
                breps.append((o.Attributes.Name, len(g.Faces)))
            except Exception:
                breps.append((o.Attributes.Name, -1))
    return breps, [m for m in msgs if m]


fails = []


def expect(cond, label, detail=''):
    print(('  ok   ' if cond else '  FAIL ') + label + (f'  [{detail}]' if detail else ''))
    if not cond:
        fails.append(label)


print('CONTROL: kinked profile, default options (must work before and after)')
breps, msgs = run_revolve(['0,0', '0,1', '', ''], kinked=True)
expect(len(breps) == 1 and breps[0][1] >= 1, 'kinked profile revolves with default options',
       f'breps={breps} msgs={msgs}')

print()
print('CONTROL: tangent profile, SplitAtTangents=Yes (must work before and after)')
breps, msgs = run_revolve(['SplitAtTangents', '0,0', '0,1', '', ''])
expect(len(breps) == 1 and breps[0][1] == 2, 'tangent profile revolves with SplitAtTangents=Yes (2 faces)',
       f'breps={breps} msgs={msgs}')

print()
print('BH-0010: tangent profile, DEFAULT options (the merge path)')
breps, msgs = run_revolve(['0,0', '0,1', '', ''])
expect(len(breps) == 1 and breps[0][1] >= 1,
       'tangent profile revolves with DEFAULT options (merge path must produce a solid)',
       f'breps={breps} msgs={msgs}')

print()
if fails:
    print(f'{len(fails)} CHECKS FAILED (BH-0010: Revolve of a tangent-continuous profile '
          f'fails with default options -- generic OCCT failure, no output)')
    sys.exit(1)
print('ALL CHECKS PASSED')
