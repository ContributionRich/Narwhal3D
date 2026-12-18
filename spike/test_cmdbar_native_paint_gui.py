"""OURS: R4 -- the command bar is painted by the UI core at the host's request.

Real runtime, private display. For several command-bar states (idle, typing, a
selection, a running command's options with one hovered, a hovered/scrolled category
strip, the completion list open) the application only publishes plain state; the UI
core lays out and encodes the region's draw list itself. Each list must be
byte-identical to `REFERENCE` -- the list the former application-side painter recorded
for the same state (identical lists are identical pixels: one painter paints both). Hit
tests must answer from what was painted. Gate entry (isolated HOME/XDG, GUI lock):
  python3 spike/test_cmdbar_native_paint_gui.py --launch
"""
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import traceback

ROOT = Path(__file__).resolve().parents[1]
START = time.monotonic()
RESULT = {'status': 'running', 'checks': [], 'states': {}}
LOCK = threading.Lock()
TAG = 'CMDBAR_NATIVE_PAINT'

if '--launch' in sys.argv:
    import subprocess
    sys.path.insert(0, str(ROOT / 'spike'))
    import runtime_paths
    scratch = Path(tempfile.mkdtemp(prefix='cmdbar-paint-gui-'))
    env = {k: v for k, v in os.environ.items() if k not in ('WAYLAND_DISPLAY', 'NARWHAL3D_UI_READY')}
    data = subprocess.check_output(['bash', str(ROOT / 'narwhal3d.sh')], cwd=ROOT, text=True,
                                   env=dict(env, NARWHAL3D_LAUNCHER_TEST='native-paths'), timeout=10)
    for row in data.splitlines():
        key, value = row.split('=', 1)
        if value:
            env[key] = value
    for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_STATE_HOME', 'tmp'):
        (scratch / key).mkdir()
        if key != 'tmp':
            env[key] = str(scratch / key)
    env.update(NARWHAL3D_SETTINGS_FILE=str(scratch / 'tmp' / 'preferences.json'), TMPDIR=str(scratch / 'tmp'),
               NARWHAL3D_DATA_DIR=str(scratch / 'data'), NARWHAL3D_LOG_DIR=str(scratch / 'logs'),
               NARWHAL3D_NO_DIALOGS='1', NARWHAL_DOCUMENT_SHADOW='0', PYTHONDONTWRITEBYTECODE='1',
               NARWHAL3D_DEFER_FIRST_PRESENT='1')
    with (scratch / 'run.log').open('w') as log:
        proc = subprocess.run(
            ['timeout', '--kill-after=5s', '200s', str(runtime_paths.blender(ROOT)), '--factory-startup',
             '--enable-event-simulate', '--window-geometry', '0', '0', '1600', '1000', '--python-exit-code', '1',
             '--python', str(Path(__file__).resolve()), '--python', str(ROOT / 'launch/bootstrap.py')],
            cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=220)
    text = (scratch / 'run.log').read_text(errors='replace')
    line = next((l for l in text.splitlines() if l.startswith(TAG + '_RESULT ')), None)
    print('\n'.join(l for l in text.splitlines() if l.startswith(TAG)) or text[-4000:])
    raise SystemExit(0 if proc.returncode == 0 and line and '"passed"' in line else 1)


def check(ok, label):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    print(TAG, 'PASS' if ok else 'FAIL', label, flush=True)
    if not ok:
        raise AssertionError(label)


def finish(code, error=None):
    if not LOCK.acquire(blocking=False):
        os._exit(1)
    RESULT.update(status='failed' if code else 'passed', error=error,
                  elapsed_s=round(time.monotonic() - START, 2))
    print(TAG + '_RESULT ' + json.dumps(RESULT, default=str), flush=True)
    sys.stdout.flush()
    os._exit(code)


def records(data):
    import struct
    n = struct.unpack_from('<I', data, 8)[0]
    return [data[32 + 48 * i:80 + 48 * i] for i in range(n)], data[32 + 48 * n:]


def diff(a, b):
    """First differing record (index, op a, op b), or None."""
    ra, arena_a = records(a)
    rb, arena_b = records(b)
    for i, (x, y) in enumerate(zip(ra, rb)):
        if x != y:
            return {'record': i, 'ops': [x[0], y[0]], 'a': x.hex(), 'b': y.hex()}
    if len(ra) != len(rb):
        return {'record': min(len(ra), len(rb)), 'counts': [len(ra), len(rb)]}
    return None if arena_a == arena_b else {'arena': True}


def cmdbar():
    area = ui._cmdbar_area()
    return area, next(r for r in area.regions if r.type == 'WINDOW')


def compare(name):
    area, region = cmdbar()
    ui._publish_cmdbar_state()
    with bpy.context.temp_override(area=area, region=region):
        reference = ui._record_region_list(REFERENCE, lambda: ui.draw_command_bar(bpy.context), region)
    painted = native_cmdbar.paint_preview(region.width, region.height)
    row = RESULT['states'][name] = {'size': [region.width, region.height],
                                    'bytes': [len(reference or b''), len(painted or b'')]}
    row['diff'] = None if reference == painted else diff(reference or b'', painted or b'')
    check(painted is not None and len(painted) > 32, name + ': the UI core painted the command bar')
    check(reference == painted, name + ': list identical to the former painter ' + json.dumps(row['diff']))
    return region


REFERENCE = 'former application painter'


def run():
    deadline = time.monotonic() + 60
    while not (os.environ.get('NARWHAL3D_UI_READY') == '1' and not ui._viewports_in_progress
               and ui.is_input_active() and ui._cmdbar_area() is not None):
        if time.monotonic() > deadline:
            check(False, 'bootstrap ready within 60s: ' + repr((
                os.environ.get('NARWHAL3D_UI_READY'), ui._viewports_in_progress,
                ui.is_input_active(), ui._cmdbar_area())))
        yield .2
    yield .5
    st = ui.app_state
    st.cancel()
    st.input_buffer = ''
    compare('empty')
    st.input_buffer = 'Circ'
    compare('typing')
    st.input_buffer = 'abcdef'
    field = ui.shell_input.sync(st.input_buffer)
    field.set_caret(1)
    field.set_caret(4, select=True)
    compare('selection')
    field.set_caret(6)
    st.input_buffer = ''
    for line in ('Circle',):
        st.feed_line(line)
    region = compare('options')
    info = native_cmdbar.paint_info()
    check(bool(info['options']), 'options: the painted layout has option boxes')
    name, x0, x1 = info['options'][0]
    kind, index = native_cmdbar.paint_hit((x0 + x1) / 2, info['prompt_y'] + 4)
    check((kind, info['option_names'][index] if kind == 1 else None) == (1, name),
          'options: a hit at the painted option box names it')
    ui._option_hover = name
    compare('option_hover')
    ui._option_hover = None
    st.cancel()
    names = list(ui.tbar.tab_names())
    ui._category_hover = names[2]
    ui._category_scroll = 40.0
    compare('tab_hover_scroll')
    ui._category_hover = None
    ui._category_scroll = 0.0
    st.input_buffer = 'Ci'
    compare('completion_open')
    st.input_buffer = ''
    ui.set_shell_theme('dark' if ui.design.THEME == 'light' else 'light')
    yield .3
    compare('other_theme')
    check(all(row['ok'] for row in RESULT['checks']), 'all command-bar paint checks passed')


def tick():
    try:
        with bpy.context.temp_override(window=bpy.context.window_manager.windows[0]):
            return next(STEPS)
    except StopIteration:
        finish(0)
    except BaseException:
        finish(1, traceback.format_exc())


threading.Thread(target=lambda: (time.sleep(170), finish(1, 'watchdog')), daemon=True).start()
try:
    import bpy
    sys.path.insert(0, str(ROOT))
    from narwhal3d import ui, native_cmdbar
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(1, traceback.format_exc())
