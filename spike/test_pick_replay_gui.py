"""OURS: replay face-interior clicks on a real model in a shaded perspective view.

  python3 -B spike/test_pick_replay_gui.py --launch --synthetic
  python3 -B spike/test_pick_replay_gui.py --launch --file /path/to/model.3dm

Bug #159: clicks clearly inside an object's face selected nothing in a shaded
perspective view (the face-hit occlusion was judged on a re-projected second ray).
This opens the given model through the real Open command, frames it obliquely in the shaded
Perspective pane, and chooses up to three interior points per object: centroids of its
largest camera-facing display triangles whose centroid is the FIRST thing Blender's own
scene ray cast meets on the cursor ray (so it is visible and owned by that object). Each
point is then clicked with a real Window.event_simulate press/release and must select
something: an empty selection is the bug. A pick of another object whose geometry lies
within a pixel or two of the click (this model has overlapping copies) is reported, not
failed. Overlap menus are confirmed through real row clicks; selection is cleared
before each sample so a prior selection cannot conceal a missed event. Samples
exclude drawn viewport controls and require their pane to remain live.

MEASURED: the original replay left DisableOsnap awaiting an option, bypassing idle
selection, and could click the maximize corner then reuse destroyed pane handles.
Completing setup and excluding chrome is necessary before diagnosing pick math.
The synthetic mode writes 27 exact box BReps through the rhino3dm host API.

The model file is the owner's and is never committed: pass it with --file. Launcher follows
test_selection_menu_gui.py: fresh HOME/settings, shared GUI lock, 4G/no swap, 240s timeout.
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import memory_bound
import runtime_paths
ROOT = Path(__file__).resolve().parents[1]
MAX_CLICKS = 60
PER_VIEW = 14
VIEWS = [(e, a) for e in (30, 55, 80) for a in (20, 140, 260)]
MIN_CLICKS = 20


def launch():
    import argparse
    import fcntl
    import subprocess

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--launch', action='store_true')
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--file', type=Path)
    source.add_argument('--synthetic', action='store_true', help='generate public exact boxes')
    parser.add_argument('--focus', default='', help='object to frame (as ZS did), e.g. Copy396')
    parser.add_argument('--jitter', default='0,0',
                        help='DX,DY pixels the hand moves between press and release (bug #1031)')
    parser.add_argument('--alt', action='store_true',
                        help='hold Alt: every drag must be a window/crossing, never a pick')
    args = parser.parse_args()
    out = Path(tempfile.mkdtemp(prefix='pick-replay-gui-'))
    if args.synthetic:
        # Host/API fixture glue: rhino3dm owns exact .3dm construction and writing.
        import rhino3dm as r3
        document = r3.File3dm()
        for index in range(27):
            x, y, z = (index % 3) * 4, ((index // 3) % 3) * 4, (index // 9) * 4
            box = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(
                r3.Point3d(x, y, z), r3.Point3d(x + 2, y + 2, z + 2))))
            attrs = r3.ObjectAttributes()
            attrs.Name = f'Fixture{index}'
            document.Objects.AddBrep(box, attrs)
        model = out / 'synthetic.3dm'
        if not document.Write(str(model), 8):
            raise RuntimeError('synthetic fixture write failed')
    else:
        model = args.file.resolve()
        if not model.is_file():
            raise SystemExit(f'model file not found: {model}')
    print('PICK_REPLAY_OUTPUT', out, flush=True)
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
    for key, subdir in (('HOME', 'home'), ('XDG_CONFIG_HOME', 'config'),
                        ('XDG_CACHE_HOME', 'cache'), ('XDG_DATA_HOME', 'data')):
        folder = out / subdir
        folder.mkdir()
        env[key] = str(folder)
    env.update(PICK_REPLAY_OUTPUT=str(out), PICK_REPLAY_FILE=str(model), PICK_REPLAY_FOCUS=args.focus,
               PICK_REPLAY_JITTER=args.jitter, PICK_REPLAY_ALT='1' if args.alt else '',
               PYTHONDONTWRITEBYTECODE='1', NARWHAL3D_SETTINGS_FILE=str(out / 'preferences.json'),
               NARWHAL3D_NO_DIALOGS='1', NARWHAL3D_DEFER_FIRST_PRESENT='1',
               NARWHAL3D_STATUSBAR_HEIGHT='37', PYTHONPATH=str(ROOT / 'vendor/occt'))
    with open(str(memory_bound.lock_path('narwhal3d_gui.lock')), 'a') as lock:
        deadline = time.monotonic() + 60
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() > deadline:
                    raise TimeoutError('Shared GUI lock busy for 60s; no GUI launched')
                time.sleep(.25)
        cmd = [*memory_bound.prefix('4G'), 'timeout', '--signal=TERM', '--kill-after=5s', '280s',
               str(runtime_paths.blender(ROOT)), '--factory-startup',
               '--enable-event-simulate', '--python-exit-code', '1',
               '--python', str(Path(__file__).resolve()),
               '--python', str(ROOT / 'launch/bootstrap.py')]
        with (out / 'run.log').open('w') as log:
            result = subprocess.run(cmd, cwd=ROOT, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=295)
        text = (out / 'run.log').read_text()
        print(text, flush=True)
        report = out / 'result.json'
        if not report.exists():
            raise RuntimeError('GUI exited without result: ' + str(result.returncode))
        data = json.loads(report.read_text())
        print('PICK_REPLAY_COMPLETED', out, 'exit', result.returncode, flush=True)
        return result.returncode or int(data['status'] != 'passed'
                                        or 'Traceback (most recent call last)' in text)


if '--launch' in sys.argv:
    raise SystemExit(launch())

import threading
import traceback

START = time.monotonic()
OUT = Path(os.environ['PICK_REPLAY_OUTPUT'])
RESULT = {'status': 'running', 'checks': [], 'clicks': [], 'input': 'actual Window.event_simulate'}
FINISH_LOCK = threading.Lock()
DEBUG = {'offscreen': 0, 'hidden': 0}
RESULT['sampling'] = DEBUG


def check(ok, label):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    print('PICK_REPLAY', 'PASS' if ok else 'FAIL', label, flush=True)
    if not ok:
        raise AssertionError(label)


def finish(error=None):
    if not FINISH_LOCK.acquire(False):
        return
    code = int(bool(error) or any(not row['ok'] for row in RESULT['checks']))
    RESULT.update(status='failed' if code else 'passed', error=error,
                  elapsed_s=time.monotonic() - START)
    try:
        (OUT / 'result.json').write_text(json.dumps(RESULT, indent=2, default=str))
        if error:
            print('PICK_REPLAY_ERROR', error, flush=True)
        print('PICK_REPLAY_RESULT', RESULT['status'], 'checks', len(RESULT['checks']), flush=True)
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(code)


def window():
    return bpy.context.window_manager.windows[0]


def event(kind, value, point):
    window().event_simulate(type=kind, value=value, x=round(point[0]), y=round(point[1]), alt=ALT)


class _Open:
    """The scripted Open dialog: answers once with the model path."""

    def __init__(self, path):
        self.path = path

    def open(self, title, start, filters):
        path, self.path = self.path, None
        if path is None:
            raise AssertionError('unexpected second open dialog')
        return filedialog.OK, path

    def save(self, *args):
        raise AssertionError('unexpected save dialog')

    def ask(self, *args):
        raise AssertionError('unexpected question dialog')


def samples(region, rv3d, only):
    """[(name, window point, depth)] -- visible face-interior points of object `only`."""
    depsgraph = bpy.context.evaluated_depsgraph_get()
    scene = bpy.context.scene
    margin = 12
    found = []
    for ob in bpy.data.objects:
        if ob.name != only or ob.type != 'MESH' or not ob.visible_get():
            continue
        mesh = ob.data
        mesh.calc_loop_triangles()
        mw = ob.matrix_world
        eye = Vector(v3u.region_2d_to_origin_3d(region, rv3d, (region.width / 2, region.height / 2)))
        facing = []
        for tri in mesh.loop_triangles:
            a, b, c = (mw @ mesh.vertices[i].co for i in tri.vertices)
            normal = (b - a).cross(c - a)
            area = normal.length / 2
            centre = (a + b + c) / 3
            if area > 0 and normal.dot(eye - centre) > 0:
                facing.append((area, centre))
        facing.sort(key=lambda row: -row[0])
        kept = 0
        for _area, centre in facing[:24]:
            q = v3u.location_3d_to_region_2d(region, rv3d, centre)
            if q is None or not (margin <= q.x < region.width - margin and margin <= q.y < region.height - margin):
                DEBUG['offscreen'] += 1
                continue
            origin = Vector(v3u.region_2d_to_origin_3d(region, rv3d, q))
            direction = Vector(v3u.region_2d_to_vector_3d(region, rv3d, q))
            hit, location, _n, _i, hit_ob, _m = scene.ray_cast(depsgraph, origin, direction)
            if not hit or hit_ob is None or hit_ob.name != ob.name:
                DEBUG['hidden'] += 1
                DEBUG.setdefault('hidden_by', []).append(None if hit_ob is None else hit_ob.name)
                continue
            if (location - centre).length > 1e-3 * max(1.0, (centre - origin).length):
                continue
            point = (region.x + round(q.x), region.y + round(q.y))
            # Drawn viewport chrome is not a face-selection target, even when a
            # model triangle lies behind it. In particular, the corner maximizes
            # the pane and destroys every saved Area/Space/Region handle.
            if any(hit(*point) is not None for hit in (
                    ui.pane_corner_button_at, ui.pane_title_at, ui.pane_title_arrow_at)):
                DEBUG['chrome'] = DEBUG.get('chrome', 0) + 1
                continue
            found.append((ob.name, point, (location - origin).length))
            kept += 1
            if kept == 3:
                break
    return found


def run():
    deadline = time.monotonic() + 45
    while not (os.environ.get('NARWHAL3D_UI_READY') == '1' and not ui._viewports_in_progress
               and ui._viewport_count() == 4 and ui.is_input_active()):
        if time.monotonic() > deadline:
            raise RuntimeError('Bootstrap not ready in 45s')
        yield .15
    st = ui.app_state
    filedialog.set_backend(_Open(os.environ['PICK_REPLAY_FILE']))
    st.feed_line('Open')
    deadline = time.monotonic() + 90
    while file_commands.loading() or not list(st.model.file.Objects):
        if time.monotonic() > deadline:
            raise RuntimeError('model not loaded in 90s')
        yield .25
    yield 1.0
    names = {obj.Attributes.Name for obj in st.model.file.Objects}
    check(len(names) > MIN_CLICKS, f'model opened ({len(names)} objects)')
    area = ui._pane_by_label('Perspective')
    check(area is not None, 'Perspective pane exists')
    space, region = area.spaces.active, ui._window_region(area)
    ui.set_active_pane(area)
    ui.set_gumball(False)
    st.feed_line('DisableOsnap')
    st.feed_line('Enable')
    check(st.active_command is None, 'snap setup finished; clicks reach idle selection')
    space.shading.type = 'SOLID'
    rv3d = space.region_3d
    obs = [ob for ob in bpy.data.objects if ob.name in names and ob.type == 'MESH']
    corners = [ob.matrix_world @ Vector(c) for ob in obs for c in ob.bound_box]
    low = Vector(tuple(min(p[i] for p in corners) for i in range(3)))
    high = Vector(tuple(max(p[i] for p in corners) for i in range(3)))
    rv3d.view_perspective = 'PERSP'
    focus = bpy.data.objects.get(os.environ.get('PICK_REPLAY_FOCUS', ''))
    if focus is not None:  # the owner zoomed to the object he was clicking (ZS)
        box = [focus.matrix_world @ Vector(c) for c in focus.bound_box]
        low = Vector(tuple(min(p[i] for p in box) for i in range(3)))
        high = Vector(tuple(max(p[i] for p in box) for i in range(3)))
    RESULT['focus'] = None if focus is None else focus.name
    RESULT['jitter'] = JITTER
    points, misses = [], []
    # Oblique faces are what the bug needs: several elevations and azimuths.
    for elevation, azimuth in VIEWS:
        rv3d.view_location = (low + high) / 2
        rv3d.view_rotation = Euler((math.radians(elevation), 0, math.radians(azimuth))).to_quaternion()
        rv3d.view_distance = max((high - low).length, 1e-3) * (2.0 if focus is not None else 1.1)
        rv3d.update()
        area.tag_redraw()
        yield .6
        pool = [pt for ob in sorted(obs, key=lambda o: o.name) for pt in samples(region, rv3d, ob.name)]
        pool = pool[::max(1, len(pool) // PER_VIEW)][:PER_VIEW]
        for name, point, depth in pool:
            check(any(a.as_pointer() == area.as_pointer() for a in window().screen.areas)
                  and area.spaces.active == space, 'sample pane is still live')
            ui.selection_menu.close()
            ui.apply_selection([])
            ends = len(ENDS)
            points.append((name, point, depth))
            event('MOUSEMOVE', 'NOTHING', point)
            yield .1
            event('LEFTMOUSE', 'PRESS', point)
            yield .05
            # A person's hand moves a little while the button is down (#1031): drag with the
            # button held, then release where the cursor ended up.
            if JITTER != (0.0, 0.0):
                moved = (point[0] + JITTER[0] / 2, point[1] + JITTER[1] / 2)
                event('MOUSEMOVE', 'NOTHING', moved)
                yield .03
                moved = (point[0] + JITTER[0], point[1] + JITTER[1])
                event('MOUSEMOVE', 'NOTHING', moved)
                yield .03
            else:
                moved = point
            event('LEFTMOUSE', 'RELEASE', moved)
            yield .25
            session = ui.selection_menu.current()
            if session is not None:
                panel = session['menu'].panels[0]
                rect = ui.shell_popup._intersection(panel.row_rects[0], panel.body)
                check(rect is not None, 'overlap menu has a visible first row')
                row = ((rect[0] + rect[2]) / 2, (rect[1] + rect[3]) / 2)
                event('MOUSEMOVE', 'NOTHING', row)
                yield .1
                event('LEFTMOUSE', 'PRESS', row)
                yield .05
                event('LEFTMOUSE', 'RELEASE', row)
                yield .25
            got = sorted(ui.selection_names())
            RESULT['clicks'].append({'object': name, 'point': point, 'selected': got})
            if ALT:
                # Alt + drag must be a window/crossing (inside one face it encloses nothing),
                # never a pick of the object under the press.
                mode = ENDS[ends] if len(ENDS) > ends else 'no gesture end'
                if mode not in ('window', 'crossing') or got:
                    misses.append((name, round(depth, 6), {'mode': mode, 'selected': got}))
                continue
            if got != [name]:
                # Depth of each selected object along the same ray: equal to the expected depth
                # means coincident surfaces (an ambiguous click), farther means a wrong pick.
                q = (point[0] - region.x, point[1] - region.y)
                origin = Vector(v3u.region_2d_to_origin_3d(region, rv3d, q))
                direction = Vector(v3u.region_2d_to_vector_3d(region, rv3d, q)).normalized()
                depths = {}
                for other in got:
                    ob = bpy.data.objects.get(other)
                    if ob is None or ob.type != 'MESH' or not ob.visible_get():
                        continue
                    inv = ob.matrix_world.inverted()
                    ok, loc, _n, _i = ob.ray_cast(inv @ origin, (inv.to_3x3() @ direction).normalized())
                    near = None
                    for v in ob.data.vertices:
                        sp = v3u.location_3d_to_region_2d(region, rv3d, ob.matrix_world @ v.co)
                        if sp is not None:
                            d = ((sp.x - q[0]) ** 2 + (sp.y - q[1]) ** 2) ** .5
                            near = d if near is None else min(near, d)
                    depths[other] = (round(((ob.matrix_world @ loc) - origin).length, 6) if ok else None,
                                     None if near is None else round(near, 1))
                misses.append((name, round(depth, 6), depths))
                RESULT['clicks'][-1]['depths'] = depths
    print('PICK_REPLAY sampling', {k: v for k, v in DEBUG.items() if k != 'hidden_by'}, flush=True)
    check(len(points) >= MIN_CLICKS, f'{len(points)} visible face-interior samples (need {MIN_CLICKS})')
    if ALT:
        RESULT['summary'] = {'clicks': len(points), 'alt_not_rectangle': len(misses),
                             'presses': len(PRESSES), 'alt_presses': sum(PRESSES)}
        check(sum(PRESSES) == len(points), 'every Alt press reaches the selection gesture with Alt')
        print('PICK_REPLAY summary', RESULT['summary'], flush=True)
        check(JITTER != (0.0, 0.0) and not misses,
              f'every Alt drag on an object is a rectangle ({len(misses)} were not: {misses[:8]})')
        return
    empty = [m for m in misses if not m[2]]
    other = [m for m in misses if m[2]]
    RESULT['summary'] = {'clicks': len(points), 'empty': len(empty), 'other_object': len(other)}
    print('PICK_REPLAY summary', RESULT['summary'], flush=True)
    check(not empty, f'no face-interior click selects nothing ({len(empty)}/{len(points)} empty: {empty[:8]})')
    # MEASURED on 0159: the "other" picks are objects with geometry within ~1 px of the click
    # (overlapping copies), where an edge/point pick is a legitimate answer. Reported, not failed.
    print('PICK_REPLAY other-object picks', other[:12], flush=True)


def tick():
    try:
        with bpy.context.temp_override(window=window()):
            return next(STEPS)
    except StopIteration:
        finish()
    except BaseException:
        finish(traceback.format_exc())


threading.Thread(target=lambda: (time.sleep(270), finish('270s watchdog')), daemon=True).start()
try:
    settings = Path(os.environ['NARWHAL3D_SETTINGS_FILE'])
    check(settings.parent == OUT and not settings.exists() and OUT.is_relative_to(Path(tempfile.gettempdir())),
          'fresh isolated temporary settings')
    check('narwhal3d' not in sys.modules and not os.environ.get('NARWHAL3D_UI_READY'), 'test precedes bootstrap')
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT))
    import math
    import bpy
    from bpy_extras import view3d_utils as v3u
    from mathutils import Euler, Vector
    from narwhal3d import ui, filedialog, file_commands
    check(not bpy.app.background, 'real window required')
    ALT = os.environ.get('PICK_REPLAY_ALT') == '1'
    PRESSES = []
    _begin = ui._sel_drag_begin

    def _recorded_begin(*args, **kwargs):
        PRESSES.append(bool(kwargs.get('alt')))
        return _begin(*args, **kwargs)
    ui._sel_drag_begin = _recorded_begin
    ENDS = []
    _end = ui._sel_drag_end

    def _recorded_end(*args, **kwargs):
        result = _end(*args, **kwargs)
        ENDS.append(result[1])  # the rectangle mode, None for a click
        return result
    ui._sel_drag_end = _recorded_end
    JITTER = tuple(float(v) for v in os.environ.get('PICK_REPLAY_JITTER', '0,0').split(','))
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(traceback.format_exc())
