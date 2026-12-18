"""OURS: command-bar text selection (#1028) driven by real Window.event_simulate.

  python3 -B spike/test_cmdbar_select_gui.py --launch
  python3 -B spike/test_cmdbar_select_gui.py --launch --mutation no_drag
  python3 -B spike/test_cmdbar_select_gui.py --launch --mutation no_copy
  python3 -B spike/test_cmdbar_select_gui.py --launch --mutation no_multi

Every mutation must exit RED. (Letting the drag's release pass through instead of swallowing it
was also tried: no observable effect was found -- no selection, no command point -- so it is
not a mutation here; the release checks below guard the outcomes instead.) Checks: a drag along the (single, newest) history row selects
that span and Ctrl+C puts exactly it on the real window-manager clipboard; a drag past the
row clamps to its end; a double
click selects one word, a triple click the whole row; a drag that ends over a viewport
swallows its release (no document selection, no drag left live); a click elsewhere clears.
Since native hooks R4 the bar is painted by the UI core and the selection lives there
(cmdbar_paint_select.rs); rows and columns come from what it painted.
Launcher follows test_selection_menu_gui.py: fresh HOME/settings, shared GUI lock,
3G/no swap, 150s timeout. Only the history fixture lines and one box use APIs; every
press, move, release and key is a real event.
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
MUTATIONS = ('no_drag', 'no_copy', 'no_multi')


def launch():
    import argparse
    import fcntl
    import subprocess

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--launch', action='store_true')
    parser.add_argument('--mutation', choices=MUTATIONS, default='')
    args = parser.parse_args()
    out = Path(tempfile.mkdtemp(prefix='cmdbar-select-gui-'))
    print('CMDBAR_SELECT_OUTPUT', out, flush=True)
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
    env.update(CMDBAR_SELECT_OUTPUT=str(out), CMDBAR_SELECT_MUTATION=args.mutation,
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
        cmd = [*memory_bound.prefix('3G'), 'timeout', '--signal=TERM', '--kill-after=5s', '150s',
               str(runtime_paths.blender(ROOT)), '--factory-startup',
               '--enable-event-simulate', '--python-exit-code', '1',
               '--python', str(Path(__file__).resolve()),
               '--python', str(ROOT / 'launch/bootstrap.py')]
        with (out / 'run.log').open('w') as log:
            result = subprocess.run(cmd, cwd=ROOT, env=env, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=165)
        text = (out / 'run.log').read_text()
        print(text, flush=True)
        report = out / 'result.json'
        if not report.exists():
            raise RuntimeError('GUI exited without result: ' + str(result.returncode))
        data = json.loads(report.read_text())
        print('CMDBAR_SELECT_COMPLETED', out, 'exit', result.returncode, flush=True)
        return result.returncode or int(data['status'] != 'passed'
                                        or 'Traceback (most recent call last)' in text)


if '--launch' in sys.argv:
    raise SystemExit(launch())

import threading
import traceback

START = time.monotonic()
OUT = Path(os.environ['CMDBAR_SELECT_OUTPUT'])
RESULT = {'status': 'running', 'checks': [], 'events': [], 'input': 'actual Window.event_simulate',
          'mutation': os.environ.get('CMDBAR_SELECT_MUTATION', '')}
POSITION = (0, 0)
FINISH_LOCK = threading.Lock()
LINES = ('first line of history', 'third row here', 'alpha beta gamma')


def check(ok, label):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    print('CMDBAR_SELECT', 'PASS' if ok else 'FAIL', label, flush=True)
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
            print('CMDBAR_SELECT_ERROR', error, flush=True)
        print('CMDBAR_SELECT_RESULT', RESULT['status'], 'checks', len(RESULT['checks']), flush=True)
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(code)


def window():
    return bpy.context.window_manager.windows[0]


def event(kind, value, point=None, *, ctrl=False):
    global POSITION
    if point is not None:
        POSITION = tuple(round(v) for v in point)
    RESULT['events'].append((kind, value, POSITION, ctrl))
    window().event_simulate(type=kind, value=value, x=POSITION[0], y=POSITION[1], ctrl=ctrl)


def move(point):
    event('MOUSEMOVE', 'NOTHING', point)
    yield .12


def clicks(point, count):
    """`count` presses well inside the multi-click interval and slop."""
    yield from move(point)
    for _ in range(count):
        event('LEFTMOUSE', 'PRESS')
        yield .03
        event('LEFTMOUSE', 'RELEASE')
        yield .03
    yield .3


def ctrl_c():
    event('C', 'PRESS', ctrl=True)
    yield .05
    event('C', 'RELEASE', ctrl=True)
    yield .3


def _region():
    return next(r for r in ui._cmdbar_area().regions if r.type == 'WINDOW')


def rows():
    """{history index: window rect} for the rows the UI core painted (R4 painter)."""
    region = _region()
    return {i: (region.x + r[0], region.y + r[1], region.x + r[2], region.y + r[3])
            for i, r in ui._cmdbar_painted().get('history_rows', ())}


def column_x(index, rect, col):
    """Window x of the glyph boundary before `col` of painted history row `index`."""
    x = native_cmdbar.select_column_x(index, col)
    check(x is not None, 'row %d is painted' % index)
    return _region().x + x


def mid_y(rect):
    return (rect[1] + rect[3]) / 2


def run():
    deadline = time.monotonic() + 45
    while not (os.environ.get('NARWHAL3D_UI_READY') == '1' and not ui._viewports_in_progress
               and ui._viewport_count() == 4 and ui.is_input_active()):
        if time.monotonic() > deadline:
            raise RuntimeError('Bootstrap not ready in 45s')
        yield .15
    global st
    st = ui.app_state
    check(not list(st.model.file.Objects), 'refuse nonempty startup document')
    _, box = st.ctx.add_geometry(bridge.make_box((-4, -4, 0), (4, 4, 0), 4), 'SelectBox')
    for line in LINES:
        st.history.append(line)
    row = len(st.history) - 1
    text = LINES[-1]
    # MEASURED (cmdbar.rs build_console_snapshot): the console layout shows ONE history row,
    # the newest. Every check runs on that row; a drag past it clamps instead of scrolling.
    deadline = time.monotonic() + 5
    while True:
        ui.redraw_cmdbar()
        yield .25
        drawn = rows()
        if row in drawn or time.monotonic() > deadline:
            break
    RESULT['drawn_rows'] = {'history': len(st.history), 'row': row, 'drawn': sorted(drawn)}
    check(row in drawn, 'newest history row is drawn')
    r = drawn[row]
    wm = bpy.context.window_manager

    # 1. drag from column 0 to column 10 of the row, then Ctrl+C copies exactly that span.
    wm.clipboard = 'sentinel'
    yield from move((column_x(row, r, 0) + 1, mid_y(r)))
    event('LEFTMOUSE', 'PRESS')
    yield .1
    for col in (3, 7, 10):
        yield from move((column_x(row, r, col), mid_y(r)))
    event('LEFTMOUSE', 'RELEASE')
    yield .2
    check(not ui.cmdbar_selection_dragging(), 'release ends the drag')
    yield from ctrl_c()
    check(wm.clipboard == text[:10], 'drag copies the dragged span %r (got %r)' % (text[:10], wm.clipboard))

    # 2. a drag that leaves the bar downward clamps to the end of the row.
    wm.clipboard = 'sentinel'
    yield from move((column_x(row, r, 6), mid_y(r)))
    event('LEFTMOUSE', 'PRESS')
    yield .1
    yield from move((column_x(row, r, 8), mid_y(r)))
    yield from move((column_x(row, r, 8), r[1] - 60))
    event('LEFTMOUSE', 'RELEASE')
    yield .2
    yield from ctrl_c()
    check(wm.clipboard == text[6:], 'drag past the row clamps to its end %r (got %r)' % (text[6:], wm.clipboard))

    # 3. a plain click clears; Ctrl+C then has nothing to copy from the history.
    yield from clicks((column_x(row, r, 3), mid_y(r)), 1)
    check(ui.cmdbar_history_copy_text() == '', 'single click clears the old selection')

    # 4. double click on "beta" selects that word.
    beta = text.index('beta')
    yield .6
    yield from clicks((column_x(row, r, beta + 2), mid_y(r)), 2)
    yield from ctrl_c()
    check(wm.clipboard == 'beta', 'double click copies the word under the pointer (got %r)' % wm.clipboard)

    # 5. triple click selects the whole row.
    yield .6
    yield from clicks((column_x(row, r, beta + 2) + 1, mid_y(r)), 3)
    yield from ctrl_c()
    check(wm.clipboard == text, 'triple click copies the whole row (got %r)' % wm.clipboard)

    # 6. drag from the history row out over the Top viewport: the release is swallowed.
    area = ui._pane_by_label('Top')
    region = ui._window_region(area)
    ui.set_active_pane(area)
    target = ui._project_2d(region, area.spaces.active.region_3d, (0, 0, 2))
    check(target is not None, 'box centre projects into Top')
    target = (region.x + target[0], region.y + target[1])
    ui.apply_selection([])
    yield .2
    yield from move((column_x(row, r, 0) + 1, mid_y(r)))
    event('LEFTMOUSE', 'PRESS')
    yield .1
    yield from move(target)
    yield from move((target[0] + 1, target[1]))
    event('LEFTMOUSE', 'RELEASE')
    yield .4
    check(not ui.cmdbar_selection_dragging(), 'release over a viewport ends the text drag')
    check(box not in ui.selection_names(), 'release over the box does not select it')
    check(ui.cmdbar_history_copy_text() != '', 'the dragged text stays selected after the release')
    # 7. the same drag while Line waits for its first point: the release enters no point.
    st.start_command('Line')
    yield .3
    cmd = st.active_command
    check(cmd is not None and cmd.step_index == 0 and not cmd.args, 'Line waits for its start point')
    yield from move((column_x(row, r, 0) + 1, mid_y(r)))
    event('LEFTMOUSE', 'PRESS')
    yield .1
    yield from move(target)
    yield from move((target[0] + 2, target[1]))
    event('LEFTMOUSE', 'RELEASE')
    yield .4
    check(st.active_command is cmd and cmd.step_index == 0 and not cmd.args,
          'a text-drag release over a viewport enters no Line point')
    st.cancel()
    yield .3
    # the very next real click on the box still selects it (pointer not left captured).
    yield from clicks(target, 1)
    check(box in ui.selection_names(), 'next click on the box selects it normally')
    check(ui.cmdbar_history_copy_text() == '', 'that click cleared the history selection')


def tick():
    try:
        with bpy.context.temp_override(window=window()):
            return next(STEPS)
    except StopIteration:
        finish()
    except BaseException:
        finish(traceback.format_exc())


threading.Thread(target=lambda: (time.sleep(140), finish('140s watchdog')), daemon=True).start()
try:
    settings = Path(os.environ['NARWHAL3D_SETTINGS_FILE'])
    check(settings.parent == OUT and not settings.exists() and OUT.is_relative_to(Path(tempfile.gettempdir())),
          'fresh isolated temporary settings')
    check('narwhal3d' not in sys.modules and not os.environ.get('NARWHAL3D_UI_READY'), 'test precedes bootstrap')
    check(RESULT['mutation'] in ('',) + MUTATIONS, 'known process-local mutation')
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT))
    import bpy
    from narwhal3d import ui, bridge, native_cmdbar
    check(not bpy.app.background, 'real window required')
    mutation = RESULT['mutation']
    if mutation == 'no_drag':
        ui.cmdbar_selection_drag = lambda *a, **k: False
    elif mutation == 'no_copy':
        ui.cmdbar_history_copy_text = lambda: ''
    elif mutation == 'no_multi':
        _spaced = iter(range(10 ** 9, 10 ** 12, 10 ** 6))
        # every press looks like a fresh single click (far beyond the multi-click interval)
        ui._cmdbar_now_ms = lambda: float(next(_spaced))
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(traceback.format_exc())
