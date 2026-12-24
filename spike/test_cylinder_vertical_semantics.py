#!/usr/bin/env python3
"""BH-0013 regression test: Cylinder Vertical must make the cylinder AXIS
perpendicular to the construction plane (height along CPlane +Z), per the
documented option semantics -- not stand the base circle up.

MEASURED on f9163b68 (and re-measured on g32-bh 409d8641): Cylinder Vertical on
the Top cplane, base (2,0), radius pick (3,0), height 3, produces a cylinder
whose base circle stands in the XZ plane with its axis along -Y:
bbox (1, -3, -1) .. (3, 0, 1). The documented semantics say otherwise:

  Reference help (commands/cylinder, MEASURED from the reference help corpus):
    "Vertical -- Creates a cylinder perpendicular to the construction plane.
     The CPlane +Z direction defines the positive direction when you type a
     number to set the height."
  Narwhal's OWN option help (commands.py:5098, same wording):
    "Creates a cylinder perpendicular to the construction plane."

A cylinder "perpendicular to the construction plane" has its AXIS along the
plane normal; on the Top cplane that is +Z, and the height is positive along
+Z. The implementation's OURS comment (commands.py:4712) says it "mirrors
`Circle Vertical`" -- but the reference app's Circle Vertical ("Draws a circle
perpendicular to the construction plane") and Cylinder Vertical are DIFFERENT
semantics; mirroring the circle's option gives the cylinder the circle's
geometry (base circle perpendicular to the plane, axis lying IN the plane).

Expected (DERIVED from the help wording above; no live reference geometry capture
of Vertical exists yet -- GEN21 records "Not run: ...Vertical..."): the Vertical
cylinder must equal the default cylinder with the same base centre, radius
|pick - centre| and height -- on the Top cplane: bbox (1, -1, 0) .. (3, 1, 3).

Contract: Vertical(base, radius-pick, height) on the Top cplane must produce a
cylinder whose bbox matches the default-flow cylinder with r=|pick-base|,
h=height (axis along CPlane +Z). A standing base circle FAILS.

Run (expects EXIT=1 until fixed):
  . <gate env> && $NW_PY spike/test_cylinder_vertical_semantics.py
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
import rhino3dm as r3  # noqa: E402

commands._remove_display_objects = lambda obs: None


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


def run(key, feeds):
    ctx = HeadlessCtx()
    cmd = copy.deepcopy(commands.COMMANDS[key])
    msgs = []
    try:
        msg, done = cmd.begin(ctx)
        msgs.append(msg)
        n = 0
        while not done and n < 16:
            line = feeds[n] if n < len(feeds) else ''
            msg, done = cmd.feed(line, ctx)
            if msg:
                msgs.append(msg)
            n += 1
    except Exception as exc:  # noqa: BLE001
        return False, [f'RAISED {type(exc).__name__}: {exc}'], ctx
    created = any(isinstance(m, str) and m.startswith('Created') for m in msgs)
    return created, msgs, ctx


def solid_bbox(ctx, name):
    for o in ctx.model.file.Objects:
        if o.Attributes.Name == name:
            bb = o.Geometry.GetBoundingBox()
            return (bb.Min.X, bb.Min.Y, bb.Min.Z, bb.Max.X, bb.Max.Y, bb.Max.Z)
    return None


TOL = 0.05

# Default-flow control: centre (2,0), r=1, h=3 -> bbox (1,-1,0)..(3,1,3).
created, msgs, ctx = run('cylinder', ['2,0', '1', '3'])
ctrl = solid_bbox(ctx, 'Cylinder1')
ctrl_ok = created and ctrl is not None
print(f'{"PASS" if ctrl_ok else "FAIL"}  default cyl (2,0) r=1 h=3 (control)')
print(f'      bbox={ctrl}')
if not ctrl_ok:
    print('BH-0013 harness broken: control did not create')
    sys.exit(1)

# Vertical mode: base (2,0), radius pick (3,0) -> r=1, height 3.
created, msgs, ctx = run('cylinder', ['Vertical', '2,0', '3,0', '3'])
vbox = solid_bbox(ctx, 'Cylinder1')
ok = (created and vbox is not None
      and all(abs(g - e) < TOL for g, e in zip(vbox, ctrl)))
print(f'{"PASS" if ok else "FAIL"}  cyl Vertical base(2,0) pick(3,0) h=3')
print(f'      bbox={vbox}')
print(f'      expected (axis along CPlane +Z, == default): {ctrl}')
print(f'      msgs={msgs[-2:]}')

if not ok:
    print('\nBH-0013 RED: Cylinder Vertical does not put the axis along the '
          'CPlane normal (base circle stands up instead).')
    sys.exit(1)
print('\nBH-0013 GREEN: Cylinder Vertical axis is along the CPlane normal.')
sys.exit(0)
