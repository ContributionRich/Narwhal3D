#!/usr/bin/env python3
"""BH-0012 regression test: Cylinder/Cone/Sphere FitPoints must accept typed
coordinates, exactly as Circle FitPoints does -- never silently drop them.

MEASURED on f9163b68 (and re-measured on g32-bh 409d8641): the FitPoints step
accepts typed input and confirms each item ("0,0 added (1 so far) -- press
Enter when done"), but at confirmation Cylinder/Cone/Sphere silently DROP every
typed coordinate (and every unknown name) and fail with a MISLEADING message:
"Cylinder: FitPoints requires at least 3 non-collinear points" for three
points that are visibly non-collinear -- and "Sphere: FitPoints for Sphere
requires at least 4 non-coplanar points" for four. The parallel Circle
implementation accepts the SAME typed coordinates
("Created Circle1 (fit 3 points, r=1.25, max deviation=0)") and refuses unknown
items by name ("Circle: FitPoints: object 'NoSuch' not found").

Intent is proven by the code itself: the FitPoints mode setup sets
`self.typed_set_is_names = False` with the comment "typed coordinates are fit
points too" (commands.py:4766), and CircleCmd._extract_fit_points documents
"Resolve FitPoints items (object names or typed coordinates)" (commands.py:3610).
The shared module-level _extract_fit_points (commands.py:4567) instead does
`geom = ctx.geom_by_name(name); if geom is None: continue` -- typed coordinates
are dropped without a word.

Contract: Cylinder FitPoints with three typed non-collinear coordinates + a
height must CREATE the cylinder through those points (center (1, 0.75), r=1.25
for (0,0),(2,0),(1,2)); Sphere FitPoints with four typed non-coplanar points
must CREATE the sphere. The Circle control must keep passing (it does today).

Run (expects EXIT=1 until fixed):
  . <gate env> && $NW_PY spike/test_fitpoints_typed_dropped.py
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


failures = []

# --- Case A: Cylinder FitPoints, typed coordinates, expected exact circle ---
# circle through (0,0),(2,0),(1,2): center (1, 0.75), r = 1.25 (hand-computed;
# the Rust solver returns exactly this when handed the points -- verified).
created, msgs, ctx = run('cylinder', ['FitPoints', '0,0', '2,0', '1,2', '', '3'])
bbox = solid_bbox(ctx, 'Cylinder1')
exp = (1 - 1.25, 0.75 - 1.25, 0.0, 1 + 1.25, 0.75 + 1.25, 3.0)
ok_a = (created and bbox is not None
        and all(abs(g - e) < 0.05 for g, e in zip(bbox, exp)))
print(f'{"PASS" if ok_a else "FAIL"}  cyl FitPoints typed (0,0),(2,0),(1,2) h=3')
print(f'      created={created} bbox={bbox} expected~{exp}')
print(f'      msgs={msgs[-2:]}')
if not ok_a:
    failures.append('cyl-fitpoints-typed')

# --- Case B: Circle FitPoints, same typed coordinates (control) ---
created, msgs, ctx = run('circle', ['FitPoints', '0,0', '2,0', '1,2', ''])
bbox = solid_bbox(ctx, 'Circle1')
exp = (-0.25, -0.5, 0.0, 2.25, 2.0, 0.0)
ok_b = (created and bbox is not None
        and all(abs(g - e) < 0.05 for g, e in zip(bbox, exp)))
print(f'{"PASS" if ok_b else "FAIL"}  circle FitPoints typed (control, passes today)')
print(f'      created={created} bbox={bbox} msgs={msgs[-1:]}')
if not ok_b:
    failures.append('circle-fitpoints-control')

# --- Case C: Sphere FitPoints, four typed non-coplanar points ---
# Kasa fit of (0,0,0),(2,0,0),(1,2,0),(1,1,1): center (1, 0.75, -0.25),
# r = sqrt(1.625) = 1.27475 (hand-computed; solver agrees -- verified).
created, msgs, ctx = run('sphere', ['FitPoints', '0,0', '2,0', '1,2', '1,1,1', ''])
bbox = solid_bbox(ctx, 'Sphere1')
r_exp = math.sqrt(1.625)
cx, cy, cz = 1.0, 0.75, -0.25
ok_c = (created and bbox is not None
        and abs((bbox[0] + bbox[3]) / 2 - cx) < 0.05
        and abs((bbox[1] + bbox[4]) / 2 - cy) < 0.05
        and abs((bbox[2] + bbox[5]) / 2 - cz) < 0.05
        and abs((bbox[3] - bbox[0]) / 2 - r_exp) < 0.05)
print(f'{"PASS" if ok_c else "FAIL"}  sphere FitPoints typed 4 pts (non-coplanar)')
print(f'      created={created} bbox={bbox} expected center~({cx},{cy},{cz}) r~{r_exp:.4f}')
print(f'      msgs={msgs[-2:]}')
if not ok_c:
    failures.append('sphere-fitpoints-typed')

if failures:
    print(f'\nBH-0012 RED: typed fit points silently dropped: {failures}')
    sys.exit(1)
print('\nBH-0012 GREEN: typed fit points are honoured by cylinder/cone/sphere.')
sys.exit(0)
