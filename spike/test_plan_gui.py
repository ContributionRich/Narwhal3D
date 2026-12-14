"""Issue #359: Plan command qualified against actual Blender viewports.

  python3 -B spike/test_plan_gui.py --launch
  python3 -B spike/test_plan_gui.py --launch --mutation skip_ortho
  python3 -B spike/test_plan_gui.py --launch --mutation x_as_up

Both mutations must exit RED. Disposable Blender window, real AppState command
dispatch, World CPlane, Front-like CPlane (rotated 90 deg about world X),
shifted origin (5, 5, 0), Undo/Redo + encoded document invariance, and other-pane
isolation.

Python is necessary Blender/UI/test glue. Fresh HOME/settings per child, shared
GUI lock (narwhal3d_gui.lock in NARWHAL_LOCK_DIR, default /var/tmp), 3G memory
bound, 120s deadline, no shared artifacts, no builds.
"""
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'spike'))


def launch():
    import argparse
    import fcntl
    import subprocess
    import memory_bound
    import runtime_paths

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--launch', action='store_true')
    parser.add_argument('--mutation', choices=('skip_ortho', 'x_as_up'), default='')
    args = parser.parse_args()
    out = Path(tempfile.mkdtemp(prefix='plan-view-gui-'))
    print('PLAN_GUI_OUTPUT', out, flush=True)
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
               PYTHONPATH=str(ROOT / 'vendor/occt'), PLAN_GUI_MUTATION=args.mutation)
    bounded_prefix = memory_bound.prefix('3G')
    with open(str(memory_bound.lock_path('narwhal3d_gui.lock', '/var/tmp')), 'a') as lock:
        wait_until = time.monotonic() + 60
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() > wait_until:
                    raise TimeoutError('GUI lock busy for 60s; no window launched')
                time.sleep(.25)
        child = out / 'run'
        child.mkdir()
        child_env = dict(env, PLAN_GUI_OUTPUT=str(child))
        for key, subdir in (('HOME', 'home'), ('XDG_CONFIG_HOME', 'config'),
                            ('XDG_CACHE_HOME', 'cache'), ('XDG_DATA_HOME', 'data'),
                            ('XDG_STATE_HOME', 'state')):
            folder = child / subdir
            folder.mkdir()
            child_env[key] = str(folder)
        child_env['NARWHAL3D_SETTINGS_FILE'] = str(child / 'preferences.json')
        cmd = [*bounded_prefix, 'timeout', '--signal=TERM', '--kill-after=3s', '120s',
               str(runtime_paths.blender(ROOT)), '--factory-startup',
               '--window-geometry', '0', '0', '1400', '850',
               '--python-exit-code', '1', '--python', str(Path(__file__).resolve()),
               '--python', str(ROOT / 'launch/bootstrap.py')]
        with (child / 'run.log').open('w') as log:
            result = subprocess.run(cmd, cwd=ROOT, env=child_env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=125)
        text = (child / 'run.log').read_text()
        print(text, flush=True)
        report = child / 'result.json'
        if not report.exists():
            raise RuntimeError(f'no result, child exit {result.returncode}; see {child}')
        data = json.loads(report.read_text())
        failed = bool(result.returncode or data['status'] != 'passed')
        print('PLAN_GUI_COMPLETED', data['status'], child, flush=True)
    return int(failed)


if '--launch' in sys.argv:
    raise SystemExit(launch())

import threading
import traceback

START = time.monotonic()
OUT = Path(os.environ['PLAN_GUI_OUTPUT'])
RESULT = {'status': 'running', 'checks': [], 'pid': os.getpid(),
          'mutation': os.environ.get('PLAN_GUI_MUTATION', '')}
FINISH_LOCK = threading.Lock()


def check(ok, label, fatal=True):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    print('PLAN_GUI', 'PASS' if ok else 'FAIL', label, flush=True)
    if not ok and fatal:
        raise AssertionError(label)


def finish(error=None):
    if not FINISH_LOCK.acquire(False):
        return
    code = int(bool(error) or any(not row['ok'] for row in RESULT['checks']))
    RESULT.update(status='failed' if code else 'passed', error=error,
                  elapsed_s=time.monotonic() - START)
    (OUT / 'result.json').write_text(json.dumps(RESULT, indent=2))
    print('PLAN_GUI_RESULT', RESULT['status'], 'checks', len(RESULT['checks']), flush=True)
    sys.stdout.flush()
    sys.stderr.flush()
    os._exit(code)


def snapshot(st):
    encoded = st.model.file.Encode()
    document = hashlib.sha256(json.dumps(encoded, sort_keys=True).encode()).hexdigest()
    undo = st.ctx.undo
    return {'document': document, 'undo': list(undo.undo_names()), 'redo': list(undo.redo_names()),
            'generation': undo.generation, 'state_id': undo.state_id,
            'current_serial': undo.current_serial, 'next_serial': undo.next_serial,
            'recording': undo.recording, 'captured': undo.captured}


def pane_snapshot(area):
    rv = area.spaces.active.region_3d
    return (tuple(rv.view_rotation), tuple(rv.view_location), rv.view_perspective, rv.view_distance)


def vec_close(a, b, tol=1e-9):
    return all(abs(x - y) < tol for x, y in zip(a, b))


def run():
    deadline = time.monotonic() + 45
    while not (os.environ.get('NARWHAL3D_UI_READY') == '1' and not ui._viewports_in_progress
               and ui._viewport_count() == 4 and ui.is_input_active()):
        if time.monotonic() > deadline:
            raise RuntimeError('Bootstrap not ready in 45s')
        yield .15
    st = ui.app_state
    for y in (0, 5):
        for line in ('Line', f'0,{y},0', f'10,{y},0', ''):
            st.feed_line(line)
    st.feed_line('Undo')
    check(st.ctx.undo.can_undo and st.ctx.undo.can_redo, 'Undo and Redo seeded')

    persp = ui._pane_by_label('Perspective')
    # bpy hands out a fresh wrapper per access: compare areas by pointer, not identity.
    others = [a for a in ui._view3d_areas()
              if persp is None or a.as_pointer() != persp.as_pointer()]
    check(persp is not None and len(others) == 3, 'four viewports available')
    ui.set_active_pane(persp)
    rv = persp.spaces.active.region_3d
    rv.view_perspective = 'PERSP'
    rv.view_rotation = Quaternion(views.VIEW_PERSP)
    rv.view_location = Vector((1.0, 2.0, 3.0))
    orig_dist = rv.view_distance
    before_doc = snapshot(st)
    before_others = [pane_snapshot(a) for a in others]

    # 1. World CPlane in a PERSP pane -> ORTHO and Top rotation
    st.feed_line('Plan')
    yield .2
    check(rv.view_perspective == 'ORTHO', 'World CPlane Plan sets ORTHO projection')
    check(views.quat_to_label(rv.view_rotation, rv.view_perspective) == 'Top',
          'World CPlane Plan produces Top rotation')
    check(vec_close(rv.view_location, (0.0, 0.0, 0.0), tol=1e-6), 'World CPlane Plan targets origin')
    check(abs(rv.view_distance - orig_dist) < 1e-6, 'Plan preserves view_distance')
    check(snapshot(st) == before_doc, 'Plan leaves document and Undo/Redo unchanged')
    check([pane_snapshot(a) for a in others] == before_others, 'Plan leaves other panes unchanged')

    # 2. CPlane rotated 90 deg about world X (Front-like)
    front_cp = cplane.CPlane((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0))
    ui.set_cplane(persp, front_cp)
    rv.view_perspective = 'PERSP'
    st.feed_line('Plan')
    yield .2
    view_dir = rv.view_rotation @ Vector((0.0, 0.0, -1.0))
    screen_up = rv.view_rotation @ Vector((0.0, 1.0, 0.0))
    neg_z = tuple(-c for c in front_cp.zaxis)
    check(rv.view_perspective == 'ORTHO', 'Front-like CPlane Plan sets ORTHO')
    check(vec_close(view_dir, neg_z, tol=1e-6), f'view_dir {tuple(view_dir)} == -z {neg_z}')
    check(vec_close(screen_up, front_cp.yaxis, tol=1e-6), f'screen_up {tuple(screen_up)} == y {front_cp.yaxis}')

    # 3. CPlane origin (5, 5, 0)
    shifted_cp = cplane.CPlane((5.0, 5.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0))
    ui.set_cplane(persp, shifted_cp)
    st.feed_line('Plan')
    yield .2
    check(vec_close(rv.view_location, (5.0, 5.0, 0.0), tol=1e-6),
          f'shifted CPlane origin target {tuple(rv.view_location)} == (5,5,0)')
    check(snapshot(st) == before_doc, 'all Plan calls leave document and Undo/Redo unchanged')


def window():
    return bpy.context.window_manager.windows[0]


def tick():
    try:
        with bpy.context.temp_override(window=window()):
            return next(STEPS)
    except StopIteration:
        finish()
    except BaseException:
        finish(traceback.format_exc())


threading.Thread(target=lambda: (time.sleep(70), finish('70s child watchdog')), daemon=True).start()
try:
    sys.path.insert(0, str(ROOT))
    import bpy
    from mathutils import Quaternion, Vector
    from narwhal3d import commands, cplane, native_cplane_ops, ui, views
    check(not bpy.app.background, 'actual GUI Blender required')
    bpy.context.preferences.filepaths.use_auto_save_temporary_files = False
    if RESULT['mutation'] == 'skip_ortho':
        orig_exec = commands.PlanCmd.execute

        def skip_ortho(self, ctx):
            area = ui.active_pane_area()
            before = area.spaces.active.region_3d.view_perspective if area else 'PERSP'
            res = orig_exec(self, ctx)
            if area:
                area.spaces.active.region_3d.view_perspective = before
            return res

        commands.PlanCmd.execute = skip_ortho
    elif RESULT['mutation'] == 'x_as_up':
        orig_quat = native_cplane_ops.cplane_plan_quaternion

        def x_as_up(xaxis, yaxis):
            return orig_quat(yaxis, tuple(-c for c in xaxis))

        native_cplane_ops.cplane_plan_quaternion = x_as_up
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(traceback.format_exc())
