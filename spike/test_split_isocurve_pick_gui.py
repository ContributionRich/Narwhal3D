"""OURS: real-window Split Isocurve surface-hit pick test (Python needs bpy).

Guards ui.py's surface_pick_target -> object_pick_location hook: open cylinder
(r=5, z=0..10), Perspective (World Top CPlane), click (0,-5,6), Direction=U
(horizontal circle) -> exact cylinders [0,6]/[6,10]. SPLIT_PICK_MUTATION=no-hook
MUST fail.
"""
import json, os, sys, tempfile, threading, time, traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'artifacts' / 'split_pick'
START = time.monotonic()
RESULT = {'status': 'running', 'checks': [], 'mutation': os.environ.get('SPLIT_PICK_MUTATION', '')}
POS, LOCK = (0, 0), threading.Lock()


def check(ok, label):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    print('SPLIT_PICK', 'PASS' if ok else 'FAIL', label, flush=True)
    if not ok:
        raise AssertionError(label)

def finish(code, error=None):
    if not LOCK.acquire(blocking=False):
        os._exit(1)
    RESULT.update(status='failed' if code else 'passed', error=error, elapsed_s=time.monotonic() - START)
    try:
        OUT.mkdir(parents=True, exist_ok=True)
        (OUT / 'result.json').write_text(json.dumps(RESULT, indent=2, default=str))
        print('SPLIT_PICK_RESULT ' + json.dumps(RESULT, default=str), flush=True)
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(code)


def tap(key, pt=None):
    global POS
    w = bpy.context.window_manager.windows[0]
    if pt is not None:
        POS = tuple(round(v) for v in pt)
        w.event_simulate(type='MOUSEMOVE', value='NOTHING', x=POS[0], y=POS[1])
        yield .12
    w.event_simulate(type=key, value='PRESS', x=POS[0], y=POS[1])
    yield .06
    w.event_simulate(type=key, value='RELEASE', x=POS[0], y=POS[1])
    yield .3


def install_mutation():
    m = RESULT['mutation']
    if m == 'no-hook':
        orig = ui.object_pick_location
        def _nh(a, s, r, rx, ry, nm):
            c = st.active_command
            if c and callable(getattr(c, 'surface_pick_target', None)) and c.surface_pick_target() == nm:
                return None
            return orig(a, s, r, rx, ry, nm)
        ui.object_pick_location = _nh
    elif m:
        raise ValueError('Unknown mutation: ' + m)


def split_cylinder_wall_click():
    from mathutils import Vector
    cyl = bridge.make_revolve(bridge.make_line((5, 0, 0), (5, 0, 10)), (0, 0, 0), (0, 0, 1))
    _, nm = st.ctx.add_geometry(cyl, 'SplitIsoCyl')
    st.feed_line('SelAll')
    area = ui._pane_by_label('Perspective')
    rv = area.spaces.active.region_3d
    rv.view_location, rv.view_distance = Vector((0, 0, 5)), 35
    rv.update()
    ui.set_active_pane(area)
    ui._tag_redraw_viewports()
    yield .5
    st.start_command('Split')
    yield .2
    st.feed_line('Isocurve')
    st.feed_line('Direction=U')  # U-isocurve: horizontal circle (const v=z)
    yield .2
    cmd = st.active_command
    check(cmd is not None and cmd.surface_pick_target() == nm, f'target={nm!r}')
    reg = ui._window_region(area)
    xy = ui._project_2d(reg, rv, (0.0, -5.0, 6.0))
    check(xy is not None, '(0,-5,6) projects')
    yield from tap('LEFTMOUSE', (reg.x + xy[0], reg.y + xy[1]))
    yield from tap('RET')
    objs = list(st.model.file.Objects)
    check(st.active_command is None and len(objs) == 2, f'2 pieces (n={len(objs)})')
    zs = []
    for o in objs:
        m = kernel.master_of(o.Geometry)
        check(m is not None and ob.face_types(m) == {'CYLINDER': 1}, f'{o.Attributes.Name} cylinder')
        lo, hi = ob.tight_bbox(m)
        zs.append((lo[2], hi[2]))
    (a0, a1), (b0, b1) = sorted(zs)
    check(abs(a0) <= .05 and abs(a1 - 6) <= .05 and abs(b0 - 6) <= .05 and abs(b1 - 10) <= .05, f'z={zs}')
    st.feed_line('Undo')
    yield .4
    check(len(list(st.model.file.Objects)) == 1 and st.ctx.geom_by_name(nm) is not None, 'Undo ok')


def run():
    global st
    deadline = time.monotonic() + 45
    while not (os.environ.get('NARWHAL3D_UI_READY') == '1' and not ui._viewports_in_progress
               and ui._viewport_count() == 4 and ui.is_input_active()):
        if time.monotonic() > deadline:
            raise RuntimeError('Bootstrap timeout')
        yield .15
    st = ui.app_state
    check(not list(st.model.file.Objects), 'empty doc')
    check(ob.available(), 'OCCT available')
    ui.set_gumball(False)
    install_mutation()
    RESULT['case'] = 'split_cylinder_wall_click'
    yield from split_cylinder_wall_click()


def tick():
    try:
        with bpy.context.temp_override(window=bpy.context.window_manager.windows[0]):
            return next(STEPS)
    except StopIteration:
        finish(0)
    except BaseException:
        finish(1, traceback.format_exc())


threading.Thread(target=lambda: (time.sleep(180), finish(1, '180s watchdog')), daemon=True).start()
try:
    ov = os.environ.get('NARWHAL3D_SETTINGS_FILE', '')
    s = Path(ov).expanduser() if ov else None
    check(s and s.is_absolute() and s.resolve().is_relative_to(Path(tempfile.gettempdir()).resolve())
          and not s.is_symlink(), 'temp settings required')
    check('narwhal3d' not in sys.modules and not os.environ.get('NARWHAL3D_UI_READY'), 'pre-bootstrap')
    check(os.environ.get('NARWHAL3D_DEFER_FIRST_PRESENT') == '1', 'deferred launch')
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT))
    import bpy
    from narwhal3d import ui, bridge, kernel
    from narwhal3d.kernel import occt_backend as ob
    check(not bpy.app.background, 'real GUI required')
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(1, traceback.format_exc())
