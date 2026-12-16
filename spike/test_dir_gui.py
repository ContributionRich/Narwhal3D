"""BH-0024: real-window `Dir` -- arrows drawn, a mouse click flips, hover inspects, one Undo.

A +X line and a +Z plane surface in the Top pane. `Dir` on both: Enter flips nothing and the
arrows reach the viewport draw pass; a real LEFTMOUSE on the line reverses only it; Enter ends;
one Undo restores. Then `Dir` on the line alone: moving the mouse over it gives the hover
arrow at the cursor.

  python3 -B spike/test_dir_gui.py --launch
  python3 -B spike/test_dir_gui.py --launch --mutation no-click-pick   # MUST fail
  python3 -B spike/test_dir_gui.py --launch --mutation no-inspect      # MUST fail

Python is necessary Blender/UI/test glue (event simulation and the viewport draw pass are
only reachable through bpy). Fresh HOME/settings per child, shared GUI lock, 3G bound.
"""
import json, os, sys, tempfile, threading, time, traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def launch():
    import argparse
    import fcntl
    import subprocess
    sys.path.insert(0, str(ROOT / 'spike'))
    import memory_bound
    import runtime_paths

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--launch', action='store_true')
    parser.add_argument('--mutation', choices=('no-click-pick', 'no-inspect'), default='')
    args = parser.parse_args()
    out = Path(tempfile.mkdtemp(prefix='dir-gui-'))
    env = os.environ.copy()
    for key in ('NARWHAL3D_UI_READY', 'NARWHAL3D_THEME', 'NARWHAL3D_WELCOME_REQUEST',
                'NARWHAL3D_PRESENT_WATCHDOG'):
        env.pop(key, None)
    paths = subprocess.check_output(
        ['bash', str(ROOT / 'narwhal3d.sh')], cwd=ROOT,
        env=dict(env, NARWHAL3D_LAUNCHER_TEST='native-paths'), text=True, timeout=10)
    for row in paths.splitlines():
        key, value = row.split('=', 1)
        if value:
            env[key] = value
    env.update(PYTHONDONTWRITEBYTECODE='1', NARWHAL3D_NO_DIALOGS='1',
               NARWHAL3D_DEFER_FIRST_PRESENT='1', NARWHAL3D_STATUSBAR_HEIGHT='37',
               PYTHONPATH=str(ROOT / 'vendor/occt'), DIR_GUI_MUTATION=args.mutation)
    with open(str(memory_bound.lock_path('narwhal3d_gui.lock', '/var/tmp')), 'a') as lock:
        wait_until = time.monotonic() + 600
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() > wait_until:
                    raise TimeoutError('GUI lock busy for 600s; no window launched')
                time.sleep(.25)
        child = out / 'run'
        child.mkdir()
        child_env = dict(env, HARNESS_OUT=str(child))
        for key, subdir in (('HOME', 'home'), ('XDG_CONFIG_HOME', 'config'),
                            ('XDG_CACHE_HOME', 'cache'), ('XDG_DATA_HOME', 'data'),
                            ('XDG_STATE_HOME', 'state')):
            (child / subdir).mkdir()
            child_env[key] = str(child / subdir)
        child_env['NARWHAL3D_SETTINGS_FILE'] = str(child / 'preferences.json')
        cmd = [*memory_bound.prefix('3G'), 'timeout', '--signal=TERM', '--kill-after=3s', '150s',
               str(runtime_paths.blender(ROOT)), '--enable-event-simulate', '--factory-startup',
               '--window-geometry', '0', '0', '1400', '850',
               '--python-exit-code', '1', '--python', str(Path(__file__).resolve()),
               '--python', str(ROOT / 'launch/bootstrap.py')]
        with (child / 'run.log').open('w') as log:
            result = subprocess.run(cmd, cwd=ROOT, env=child_env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=160)
        text = (child / 'run.log').read_text()
        print(text, flush=True)
        report = child / 'result.json'
        if not report.exists():
            raise RuntimeError(f'no result, child exit {result.returncode}; see {child}')
        data = json.loads(report.read_text())
        bad = 'Traceback' in text.replace(data.get('error') or '', '') or 'draw failed' in text
        failed = bool(result.returncode or data['status'] != 'passed' or bad)
        print('DIR_GUI_COMPLETED', 'failed' if failed else 'passed', child, flush=True)
    if not failed:
        import shutil
        shutil.rmtree(out, ignore_errors=True)
    return int(failed)


if '--launch' in sys.argv:
    raise SystemExit(launch())

OUT = Path(os.environ.get('HARNESS_OUT') or ROOT / 'artifacts' / 'dir_gui')
START = time.monotonic()
RESULT = {'status': 'running', 'checks': [], 'mutation': os.environ.get('DIR_GUI_MUTATION', '')}
POS, LOCK = (0, 0), threading.Lock()


def check(ok, label):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    print('DIR_GUI', 'PASS' if ok else 'FAIL', label, flush=True)
    if not ok:
        raise AssertionError(label)

def finish(code, error=None):
    if not LOCK.acquire(blocking=False):
        os._exit(1)
    RESULT.update(status='failed' if code else 'passed', error=error, elapsed_s=time.monotonic() - START)
    try:
        OUT.mkdir(parents=True, exist_ok=True)
        (OUT / 'result.json').write_text(json.dumps(RESULT, indent=2, default=str))
        print('DIR_GUI_RESULT ' + json.dumps(RESULT, default=str), flush=True)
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
    if m == 'no-click-pick':
        ui._answer_objects_step_with_click = lambda *a, **k: None
    elif m == 'no-inspect':
        ui._inspect_hover = lambda *a, **k: False
    elif m:
        raise ValueError('Unknown mutation: ' + m)


def ends(c):
    return tuple(round(v, 6) for p in (c.PointAtStart, c.PointAtEnd) for v in (p.X, p.Y, p.Z))


def dir_session():
    import rhino3dm as r3
    from mathutils import Vector
    line = bridge.make_line((0, 0, 0), (8, 0, 0))
    plane = r3.Brep.CreateFromSurface(r3.PlaneSurface(
        r3.Plane.WorldXY(), r3.Interval(0.0, 4.0), r3.Interval(3.0, 7.0)))
    _, ln = st.ctx.add_geometry(line, 'DirLine')
    _, sn = st.ctx.add_geometry(plane, 'DirSrf')
    area = ui._pane_by_label('Top')
    rv = area.spaces.active.region_3d
    rv.view_location, rv.view_distance = Vector((4, 3, 0)), 20
    rv.update()
    ui.set_active_pane(area)
    ui._tag_redraw_viewports()
    yield .5
    before = ends(st.ctx.geom_by_name(ln))
    st.start_command('Dir')
    yield .2
    st.feed_line(ln)
    st.feed_line(sn)
    st.feed_line('')
    yield .2
    cmd = st.active_command
    check(cmd is not None and cmd.name == 'Dir' and cmd.step_index == 1, 'Dir waits at the flip prompt')
    check(ends(st.ctx.geom_by_name(ln)) == before, 'selecting flipped nothing')
    arrows = cmd.preview_lines()
    check(len(arrows) == 8 + 9, f'8 line + 9 surface arrows ({len(arrows)})')
    seen = []
    from narwhal3d import native_preview_pass as npp
    real = npp.build_preview_pass

    def spy(exact, dynamic, section, *a, **k):
        seen.append(len(section))
        return real(exact, dynamic, section, *a, **k)
    npp.build_preview_pass = spy
    ui._tag_redraw_viewports()
    yield .6
    npp.build_preview_pass = real
    check(seen and max(seen) == 17, f'the viewport draw pass received the 17 arrows ({seen[:4]})')
    depth = len(st.ctx.undo.undo_names())
    reg = ui._window_region(area)
    xy = ui._project_2d(reg, rv, (2.0, 0.0, 0.0))
    check(xy is not None, '(2,0,0) projects')
    yield from tap('LEFTMOUSE', (reg.x + xy[0], reg.y + xy[1]))
    yield .3
    after = ends(st.ctx.geom_by_name(ln))
    check(after == before[3:] + before[:3], f'a real click on the line reversed it ({after})')
    check(not st.ctx.geom_by_name(sn).Faces[0].OrientationIsReversed, 'the surface was not flipped')
    check(st.active_command is cmd, 'Dir keeps running after the click')
    yield from tap('RET')
    check(st.active_command is None, 'Enter ends Dir')
    check(len(st.ctx.undo.undo_names()) == depth + 1, 'one Undo record for the session')
    st.feed_line('Undo')
    yield .4
    check(ends(st.ctx.geom_by_name(ln)) == before, 'Undo restores the line')

    # single object: hover inspects
    st.feed_line('SelNone')
    st.start_command('Dir')
    st.feed_line(ln)
    st.feed_line('')
    yield .2
    cmd = st.active_command
    check(cmd is not None and cmd.inspect_target() == ln, 'single object is inspected')
    xy = ui._project_2d(reg, rv, (6.0, 0.0, 0.0))
    w = bpy.context.window_manager.windows[0]
    for dx in (0, 3, 6):
        w.event_simulate(type='MOUSEMOVE', value='NOTHING', x=round(reg.x + xy[0] - dx), y=round(reg.y + xy[1]))
        yield .15
    cur = ui._preview_cursor
    check(cur is not None and abs(cur[1]) < 1e-6 and 5.0 < cur[0] < 6.5, f'hover cursor lies ON the line ({cur})')
    hov = cmd.hover_arrow(cur) if cur else []
    check(len(hov) == 1 and hov[0][1][0] > hov[0][0][0] and abs(hov[0][0][0] - cur[0]) < 0.1,
          f'hover arrow at the cursor, pointing +X ({hov[:1]})')
    drawn = []

    def spy2(exact, dynamic, section, *a, **k):
        drawn.append(len(dynamic))
        return real(exact, dynamic, section, *a, **k)
    npp.build_preview_pass = spy2
    ui._tag_redraw_viewports()
    yield .6
    npp.build_preview_pass = real
    check(drawn and max(drawn) == 1, f'the hover arrow reached the viewport draw pass ({drawn[:4]})')
    yield from tap('ESC')
    check(st.active_command is None, 'Esc ends Dir')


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
    ui.set_gumball(False)
    install_mutation()
    RESULT['case'] = 'dir_session'
    yield from dir_session()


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
    from narwhal3d import ui, bridge
    check(not bpy.app.background, 'real GUI required')
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(1, traceback.format_exc())
