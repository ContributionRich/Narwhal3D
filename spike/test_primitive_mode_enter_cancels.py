#!/usr/bin/env python3
"""BH-0011 regression test: Enter at a primitive-mode DISTANCE step must use the
command's default, never cancel the whole command.

MEASURED on f9163b68 (and re-measured on g32-bh 409d8641): in EVERY Cylinder/Cone
construction mode (2Point, 3Point, Vertical, AroundCurve, FitPoints) and in Sphere
Orientation, pressing Enter at the height/radius prompt CANCELS the command
("Cylinder cancelled" / "Cone cancelled" / "Sphere cancelled") and produces no
output -- after the user has already given every earlier input. The NORMAL flow
accepts Enter at the same prompt with the sticky default (cylinder "End of
cylinder <5.000>": Enter -> created with h=5; sphere "Radius <1.000>": Enter ->
created r=1), and the reference CAD application behaves the same way: the
MEASURED prompt is `End of cylinder <5.000> ( DirectionConstraint=Vertical
BothSides=No ):` and Enter accepts the shown default
(commands.py SizeStepMixin docstring, research_all_13 #021 #023 #035 #165,
MEASURED).

Root cause (DERIVED, two mechanisms, same user-visible bug):
1. _PrimitiveModesMixin.on_mode sets `self._points_mode = name` for EVERY mode
   (commands.py:4685), and _StickySizeMixin._sticky_on() has the blanket guard
   `not getattr(self, "_points_mode", None)` (commands.py:2316) -- so the sticky
   default is off at every step of every mode, including the height step, which
   is NOT replaced (the precise tuple-equality guard right above it,
   `self.steps[idx] == type(self).steps[idx]`, is already True there).
2. For modes that MOVE the height/radius step to a different index (FitPoints /
   AroundCurve put height at index 1/3; Sphere Orientation puts radius at index
   2 while _sticky_defaults only has {1: 1.0}), the index-keyed sticky lookup
   misses even without the blanket guard.

Either way _enter_default() returns None and base Command._feed cancels
(commands.py:1305).

Contract: after a complete mode feed, Enter at the DISTANCE step must CREATE the
primitive (with some default). Cancellation FAILS. The normal-flow control must
keep passing (it does today) so a regression here cannot hide.

Run (expects EXIT=1 until fixed):
  . <gate env> && $NW_PY spike/test_primitive_mode_enter_cancels.py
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


def run(key, feeds, preselect=(), seed_fn=None):
    ctx = HeadlessCtx()
    if seed_fn:
        seed_fn(ctx)
    ctx.sel = list(preselect)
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


def seed_pts3(ctx):
    for i, (x, y) in enumerate([(0, 0), (2, 0), (1, 2)]):
        ctx.model.add_object(r3.Point(r3.Point3d(x, y, 0)), f'Pt{i + 1}')


# (label, command, feeds, preselect, seed, expected_created_object)
CASES = [
    ('cyl 2Point Enter@height', 'cylinder', ['2Point', '0,0', '4,0', ''],
     (), None, 'Cylinder1'),
    ('cyl 3Point Enter@height', 'cylinder', ['3Point', '0,0', '4,0', '2,2', ''],
     (), None, 'Cylinder1'),
    ('cyl Vertical Enter@height', 'cylinder', ['Vertical', '2,0', '3,0', ''],
     (), None, 'Cylinder1'),
    ('cyl FitPoints Enter@height (preselect)', 'cylinder', ['FitPoints', ''],
     ('Pt1', 'Pt2', 'Pt3'), seed_pts3, 'Cylinder1'),
    ('cone 2Point Enter@height', 'cone', ['2Point', '0,0', '4,0', ''],
     (), None, 'Cone1'),
    ('cone FitPoints Enter@height (preselect)', 'cone', ['FitPoints', ''],
     ('Pt1', 'Pt2', 'Pt3'), seed_pts3, 'Cone1'),
    ('sphere Orientation Enter@radius', 'sphere', ['Orientation', '0,0', '0,0,1', ''],
     (), None, 'Sphere1'),
]
CONTROL = ('cyl NORMAL Enter@height (control, passes today)', 'cylinder',
           ['2,0', '2', ''], (), None, 'Cylinder1')

failures = []
for label, key, feeds, pre, seed, expect in CASES:
    created, msgs, ctx = run(key, feeds, preselect=pre, seed_fn=seed)
    names = sorted(o.Attributes.Name for o in ctx.model.file.Objects)
    status = 'PASS' if created and expect in names else 'FAIL'
    if status == 'FAIL':
        failures.append(label)
    print(f'{status}  {label}')
    print(f'      objects={names} last_msgs={msgs[-2:]}')

created, msgs, ctx = run(CONTROL[1], CONTROL[2], preselect=CONTROL[3], seed_fn=CONTROL[4])
names = sorted(o.Attributes.Name for o in ctx.model.file.Objects)
ctrl_ok = created and CONTROL[5] in names
print(f'{"PASS" if ctrl_ok else "FAIL"}  {CONTROL[0]}')
print(f'      objects={names} last_msgs={msgs[-2:]}')

if failures or not ctrl_ok:
    print(f'\nBH-0011 RED: {len(failures)}/{len(CASES)} mode cases cancelled '
          f'instead of using the default; control_ok={ctrl_ok}')
    sys.exit(1)
print('\nBH-0011 GREEN: every mode Enter-at-distance-step used a default.')
sys.exit(0)
