"""OURS: real-runtime exact pixels of the native painter (A4, #214/#217, Draw-list ABI 4).

Python is required only to drive Blender's GUI and capture its framebuffer; the code
under test is the runtime's C++ painter and the Rust draw-list encoder. On Linux the
native painter is the only painter, so there is no host pass to compare against:
every component is compared with the exact pixels recorded from the retired host
painter path (`spike/fixtures/native_painter_expected.json`, sha256 of each crop of a
1600x1000 window), and an unused expected value fails the run.
Gate entry (isolated HOME/XDG, settings, data, logs; the GUI lock):
  python3 spike/test_native_painter_gui.py --launch
Components: sidebar tooltip, sidebar flyout with its icons, print dialog with its
clipped page preview, command bar, left band, right band with every dock tab, and the
3D viewport's inline 2D group (pane labels, tab strip, completion list, snap marker,
point markers with the projected dashed control polygon and the 2 px selection
stroke), in both themes. The native pass must really paint (records/painted counters)
and no host GPU draw may happen for a natively painted component. A failed recording
must be an error with nothing painted (no host fallback), and a runtime without the
painter must be refused at startup. A runtime whose painter is mutated must fail.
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
OUT = ROOT / 'artifacts'
START = time.monotonic()
RESULT = {'status': 'running', 'checks': [], 'components': {}}
LOCK = threading.Lock()

#: Fixed window size: the interface scale follows the window, and fixed expected values
#: need one geometry.
WINDOW_GEOMETRY = ('0', '0', '1600', '1000')
FIXTURE = ROOT / 'spike' / 'fixtures' / 'native_painter_expected.json'

if '--launch' in sys.argv:
    # Gate entry: disposable HOME/XDG, settings and logs; the shared GUI lock; one window.
    import fcntl
    import subprocess
    sys.path.insert(0, str(ROOT / 'spike'))
    import memory_bound
    import runtime_paths
    scratch = Path(tempfile.mkdtemp(prefix='native-painter-gui-'))
    env = os.environ.copy()
    # A memory-bound scope may start from the user manager's environment, which names the
    # Wayland socket again (gate25 attempt 4: the window still came up on Wayland). `env -u`
    # removes it in the process that execs Blender, whatever environment that started with.
    X11_ONLY = ('env', '-u', 'WAYLAND_DISPLAY') if env.get('DISPLAY') else ()
    for key in ('NARWHAL3D_UI_READY', 'NARWHAL3D_WELCOME_REQUEST', 'NARWHAL3D_THEME'):
        env.pop(key, None)
    if env.get('DISPLAY'):
        # X11 (Xwayland) honours --window-geometry in pixels on every output. Native
        # Wayland sizes the window in the output's logical units: MEASURED 1600x999 on a
        # 1.75-scaled output, and a compositor may maximize it (gate25: 2560x1348).
        env.pop('WAYLAND_DISPLAY', None)
    data = subprocess.check_output(['bash', str(ROOT / 'narwhal3d.sh')], cwd=ROOT, text=True,
                                   env=dict(env, NARWHAL3D_LAUNCHER_TEST='native-paths'), timeout=10)
    for row in data.splitlines():
        key, value = row.split('=', 1)
        if value:
            env[key] = value
    for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_STATE_HOME'):
        (scratch / key).mkdir()
        env[key] = str(scratch / key)
    env.update(NARWHAL3D_SETTINGS_FILE=str(scratch / 'tmp' / 'preferences.json'), TMPDIR=str(scratch / 'tmp'),
               NARWHAL3D_DATA_DIR=str(scratch / 'data'), NARWHAL3D_LOG_DIR=str(scratch / 'logs'),
               NARWHAL3D_NO_DIALOGS='1', NARWHAL_DOCUMENT_SHADOW='0', PYTHONDONTWRITEBYTECODE='1',
               NARWHAL3D_DEFER_FIRST_PRESENT='1')
    (scratch / 'tmp').mkdir()
    with open(str(memory_bound.lock_path('narwhal3d_gui.lock', '/var/tmp')), 'a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with (scratch / 'run.log').open('w') as log:
            proc = subprocess.run(
                [*memory_bound.prefix('4G'), *X11_ONLY, 'timeout', '--kill-after=5s', '280s',
                 str(runtime_paths.blender(ROOT)), '--factory-startup', '--enable-event-simulate',
                 '--window-geometry', *WINDOW_GEOMETRY, '--python-exit-code', '1',
                 '--python', str(Path(__file__).resolve()), '--python', str(ROOT / 'launch/bootstrap.py')],
                cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=300)
    text = (scratch / 'run.log').read_text(errors='replace')
    line = next((l for l in text.splitlines() if l.startswith('NATIVE_PAINTER_RESULT ')), None)
    print(line or text[-4000:])
    raise SystemExit(0 if proc.returncode == 0 and line and '"passed"' in line else 1)


def check(ok, label, fatal=True):
    RESULT['checks'].append({'ok': bool(ok), 'label': label})
    if not ok and fatal:
        raise AssertionError(label)


def finish(code, error=None):
    if not LOCK.acquire(blocking=False):
        os._exit(1)
    RESULT.update(status='failed' if code else 'passed', error=error,
                  elapsed_s=time.monotonic() - START)
    try:
        OUT.mkdir(exist_ok=True)
        (OUT / 'native_painter_gui.json').write_text(json.dumps(RESULT, indent=2))
        print('NATIVE_PAINTER_RESULT ' + json.dumps({k: RESULT[k] for k in ('status', 'error')}),
              flush=True)
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(code)  # Blender swallows exceptions from timer callbacks.


def watchdog():
    time.sleep(220)
    finish(1, '220s watchdog expired')


def settle():
    for area in WIN.screen.areas:
        area.tag_redraw()
    yield .25
    bpy.ops.wm.redraw_timer(type='DRAW_WIN_SWAP', iterations=2)
    yield .15


def capture(name):
    from spike.gate_capture import screenshot as gate_screenshot
    import numpy as np
    path = OUT / ('native_painter_' + name + '.png')
    check(gate_screenshot(bpy, filepath=str(path)) == {'FINISHED'}, name + ': capture')
    image = bpy.data.images.load(str(path), check_existing=False)
    try:
        image.colorspace_settings.name = 'Non-Color'
        w, h = image.size
        pixels = np.empty(w * h * 4, dtype=np.float32)
        image.pixels.foreach_get(pixels)
        return np.round(pixels.reshape(h, w, 4) * 255).astype(np.uint8)
    finally:
        bpy.data.images.remove(image)


def crop_hash(image, box):
    """sha256 of the RGBA bytes inside `box` (x0, y0, x1, y1 inclusive, rows from the
    bottom as Blender stores them)."""
    import hashlib
    import numpy as np
    x0, y0, x1, y1 = box
    return hashlib.sha256(np.ascontiguousarray(image[y0:y1 + 1, x0:x1 + 1]).tobytes()).hexdigest()


#: NARWHAL_PAINTER_RECORD_HOST=1: record expected values for this window size from the
#: host painter (the path other platforms still use) instead of testing the native one.
RECORD = os.environ.get('NARWHAL_PAINTER_RECORD_HOST') == '1'
EXPECTED = {}
USED = set()
RECORDED = {}


def native_check(ok, label):
    if not RECORD:
        check(ok, label)


def expect(name, image, box):
    """The native crop equals the exact pixels recorded from the host painter."""
    if RECORD:
        RECORDED[name] = {'box': [int(v) for v in box], 'sha256': crop_hash(image, box)}
        return
    want = EXPECTED.get(name)
    check(want is not None, name + ': has an expected value')
    USED.add(name)
    got = crop_hash(image, want['box'])
    RESULT['components'][name]['sha256'] = got
    check(got == want['sha256'], name + ': native pixels IDENTICAL to the recorded host pixels',
          fatal=False)


#: GPU draw calls (batches built + text runs drawn) per context region pointer.
GPU_CALLS = {}
UNROUTED = set()
#: The 3D viewport callbacks painted inline (host order) by the native painter.
INLINE = ('draw_viewport_label', 'draw_viewport_tabs', 'draw_completion_overlay',
          'draw_snap_marker', 'draw_point_markers')
#: Host GPU draw calls (not recordings) issued from inside each INLINE callback.
INLINE_CALLS = {}
#: PROJECTED / LINE_WIDTH records made by recordings since the last reset.
PROJECTED_CALLS, LINE_WIDTH_CALLS = [0], [0]


def count_records():
    for name, counter in (('projected', PROJECTED_CALLS), ('line_width', LINE_WIDTH_CALLS)):
        original = getattr(native_painter.Recorder, name)

        def wrapper(self, *args, _original=original, _counter=counter):
            _counter[0] += 1
            return _original(self, *args)
        setattr(native_painter.Recorder, name, wrapper)
RECORDING_FAILURES = []


#: The window's own MOUSEMOVE path re-derives sidebar/flyout hover from the real pointer;
#: an event reaching the test window would reset the state under test between its
#: captures (MEASURED: 2 of 9 runs). The test drives hover itself, through these.
HELD = {}


def hold_hover():
    """Detach the window's pointer-driven hover updates for the whole run."""
    for name in ('sidebar_hover_redraw_update', 'sidebar_flyout_hover_update'):
        HELD[name] = getattr(ui, name)
        setattr(ui, name, lambda *_args: False)


def install_gpu_counters():
    """Count every host GPU draw issued while a given region is the drawing context:
    a region painted natively must issue none (its handler only records)."""
    import blf
    import gpu_extras.batch as batch_module
    originals = (batch_module.batch_for_shader, blf.draw)

    def counted(original):
        def wrapper(*args, **kwargs):
            region = getattr(bpy.context, 'region', None)
            key = region.as_pointer() if region is not None else None
            GPU_CALLS[key] = GPU_CALLS.get(key, 0) + 1
            frame = sys._getframe(1)
            while frame is not None:
                if frame.f_code.co_name in INLINE:
                    if ui._RECORDER is None:
                        INLINE_CALLS[frame.f_code.co_name] = INLINE_CALLS.get(frame.f_code.co_name, 0) + 1
                    break
                frame = frame.f_back
            if ui._RECORDER is not None:   # a paint call the recorder did not capture
                import traceback as tb
                UNROUTED.add(''.join(tb.format_stack(limit=4)[:-1]))
            return original(*args, **kwargs)
        return wrapper
    batch_module.batch_for_shader = counted(originals[0])
    blf.draw = counted(originals[1])


def info_regions():
    found = {}
    for area in WIN.screen.areas:
        if area.type != 'INFO':
            continue
        region = next(r for r in area.regions if r.type == 'WINDOW')
        if not ui._info_area_is_band(area):
            found['command_bar'] = region
        elif ui._band_side(area) == 'left':
            found['left_band'] = region
        elif ui._band_side(area) == 'right':
            found['right_band'] = region
    return found


def compare_region(name, key):
    """Exact pixels of one natively painted region."""
    region = info_regions()[key]
    pointer = region.as_pointer()
    yield from settle()
    before = native_painter.service()[0].stats()
    GPU_CALLS.clear()
    yield from settle()
    native = capture(name + '_native')
    native_calls = GPU_CALLS.get(pointer, 0)
    after = native_painter.service()[0].stats()
    row = RESULT['components'][name] = {
        'size': list(native.shape[:2]), 'region_xywh': [region.x, region.y, region.width, region.height],
        'native_mode_host_gpu_calls': native_calls,
        'painted': after['region_painted'] - before['region_painted'],
        'records': after['records'] - before['records'],
        'stale': after['stale'] - before['stale'], 'published': after['published'] - before['published'],
        'missing_images': after['missing_images'] - before['missing_images']}
    row['recording_failures'] = list(RECORDING_FAILURES)
    RECORDING_FAILURES.clear()
    row['unrouted'] = sorted(UNROUTED)
    native_check(native_calls == 0, name + ': no host GPU draw in the region')
    # An unchanged list is not republished (`publish_region`), so only painting counts.
    native_check(row['painted'] >= 1 and row['records'] > 0, name + ': native painter painted region records')
    native_check(row['missing_images'] == 0, name + ': every recorded icon image was live')
    expect(name, native, (region.x, region.y, region.x + region.width - 1, region.y + region.height - 1))


def view3d_state(shown):
    """The 3D viewport's 2D group fully shown or not: completion list, snap marker, and
    the point markers -- the circle's control points with its dashed control polygon
    (projected by the control-point shader), a point object, and a live selection
    window in the Top pane (translucent fill and a 2 px stroke)."""
    from types import SimpleNamespace
    ui.app_state.cancel()
    ui.app_state.input_buffer = 'Ci' if shown else ''
    ui.set_active_snap(SimpleNamespace(point=(0.0, 0.0, 0.0), mode='Cen') if shown else None)
    if shown:
        ui._points_on.add('Circle1')
    else:
        ui._points_on.discard('Circle1')
    top = next(a for a in WIN.screen.areas if a.type == 'VIEW_3D')
    ui._sel_drag = ({'start': (60, 60), 'now': (190, 140), 'pane': ui._pane_key(top),
                     'shift': False, 'ctrl': False, 'active': True} if shown else None)
    ui._tag_redraw_viewports()


def view3d_box():
    """The four panes' WINDOW regions, as one window-pixel box."""
    regions = [r for a in WIN.screen.areas if a.type == 'VIEW_3D' for r in a.regions
               if r.type == 'WINDOW']
    return (min(r.x for r in regions), min(r.y for r in regions),
            max(r.x + r.width for r in regions) - 1, max(r.y + r.height for r in regions) - 1)


def compare_view3d(name):
    """Exact pixels of the inline-painted 3D viewport group in every pane."""
    view3d_state(True)
    yield from settle()
    INLINE_CALLS.clear()
    PROJECTED_CALLS[0] = LINE_WIDTH_CALLS[0] = 0
    before = native_painter.service()[0].stats()
    yield from settle()
    native = capture(name + '_native')
    native_calls = dict(INLINE_CALLS)
    after = native_painter.service()[0].stats()
    view3d_state(False)
    yield from settle()
    empty = capture(name + '_dismissed')
    import numpy as np
    shown = np.argwhere(np.any(native != empty, axis=2))
    row = RESULT['components'][name] = {
        'size': list(native.shape[:2]), 'completion_and_snap_pixels': int(len(shown)),
        'native_mode_host_gpu_calls': native_calls,
        'inline_painted': after['inline_painted'] - before['inline_painted'],
        'records': after['records'] - before['records'],
        'rejected': after['rejected'] - before['rejected'],
        'missing_images': after['missing_images'] - before['missing_images'],
        'errors': dict(ui._REGION_RECORDING_ERRORS),
        'projected': PROJECTED_CALLS[0], 'line_width': LINE_WIDTH_CALLS[0]}
    native_check(row['projected'] > 0 and row['line_width'] > 0,
          name + ': control polygon/markers recorded as PROJECTED, selection stroke as LINE_WIDTH')
    check(row['completion_and_snap_pixels'] > 200, name + ': completion list and snap marker visible')
    native_check(not native_calls, name + ': no host GPU draw from an inline callback')
    # 4 panes x labels + tabs (bottom row) + completion (owning pane) + snap: at least 6
    # inline lists per frame, over two settled frames.
    native_check(row['inline_painted'] >= 12 and row['rejected'] == 0 and row['records'] > 0,
          name + ': native painter painted every inline list')
    native_check(row['missing_images'] == 0 and not row['errors'], name + ': no missing image, no failed recording')
    expect(name, native, view3d_box())


def failed_recording_is_an_error():
    """Native mode with a painter that fails mid-recording: the failure is recorded by
    name and raised, the region gets no list, and the host painter draws NOTHING."""
    regions = info_regions()
    original = native_painter.Recorder.finish

    def broken(self):
        self.discard()
        raise RuntimeError('injected recording failure')
    view3d_state(True)
    ui._REGION_RECORDING_ERRORS.clear()
    yield from settle()
    native_painter.Recorder.finish = broken
    try:
        GPU_CALLS.clear()
        INLINE_CALLS.clear()
        before = native_painter.service()[0].stats()
        yield from settle()
        after = native_painter.service()[0].stats()
        calls = {key: GPU_CALLS.get(region.as_pointer(), 0) for key, region in regions.items()}
        inline_calls = dict(INLINE_CALLS)
    finally:
        native_painter.Recorder.finish = original
    errors = dict(ui._REGION_RECORDING_ERRORS)
    producers = set(errors)
    RESULT['failed_recording'] = {'errors': errors, 'host_calls': calls,
                                  'inline_host_calls': inline_calls,
                                  'inline_painted': after['inline_painted'] - before['inline_painted']}
    for slot in sorted(ui._REGION_SLOTS.values()):
        check(f'region slot {slot}' in producers, f'failed recording of region slot {slot} is an error')
    for callback in INLINE:
        check(callback in producers, f'failed recording of {callback} is an error')
    check(not any(calls.values()) and not inline_calls,
          'a failed recording is not painted by the host painter (no fallback)')
    check(after['inline_painted'] == before['inline_painted'], 'a failed inline recording paints nothing')
    ui._REGION_RECORDING_ERRORS.clear()
    view3d_state(False)
    yield from settle()


def flush_replays_state():
    """`_paint_host_segment` splits an inline recording: the list after a flush must
    start in the blend, line width, scissor and text clip the host painter had then."""
    import struct
    recorder = native_painter.Recorder((64, 48), 0)
    recorder.blend_set('NONE')
    recorder.line_width(2.0)
    recorder.gpu.state.scissor_test_set(True)
    recorder.gpu.state.scissor_set(4, 5, 30, 20)
    recorder.blf.enable(0, recorder.blf.CLIPPING)
    recorder.blf.clipping(0, 1, 2, 40, 30)
    recorder.text(6, 7, 'A', 11.0, (0, 0, 0, 1))
    first = recorder.flush()
    recorder.text(6, 7, 'B', 11.0, (0, 0, 0, 1))
    second = recorder.finish()
    ops = lambda data: [struct.unpack_from('<4I8f', data, 32 + 48 * i)
                        for i in range(struct.unpack_from('<I', data, 8)[0])]
    head = [(r[0], r[1], r[4]) for r in ops(second)]
    RESULT['flush_replay'] = head
    check(first is not None and len(ops(first)) >= 5, 'flush returns the list so far')
    check(head[:4] == [(8, 0, 0.0), (12, 0, 2.0), (1, 0, 4.0), (10, 0, 1.0)],
          'the list after a flush restates blend, line width, scissor and text clip')


def startup_refusal():
    """On a native-painter platform a runtime whose painter (or UI core) cannot load is
    refused at startup, by name; on another platform nothing is refused."""
    saved = os.environ.get('NARWHAL_UI_CORE_LIBRARY'), native_painter.NATIVE
    try:
        os.environ['NARWHAL_UI_CORE_LIBRARY'] = str(OUT / 'no-such-ui-core.so')
        native_painter._binding.cache_clear()
        native_painter.service.cache_clear()
        native_painter.NATIVE = False
        native_painter.require()            # host-painter platform: nothing to refuse
        native_painter.NATIVE = True
        try:
            native_painter.require()
            refused = None
        except SystemExit as exit_:
            refused = str(exit_)
        RESULT['startup_refusal'] = {'refused': refused, 'service': repr(native_painter.service())}
        check(refused is not None and 'refused' in refused and 'native painter' in refused,
              'unavailable native painter is refused at startup by name')
    finally:
        if saved[0] is None:
            os.environ.pop('NARWHAL_UI_CORE_LIBRARY', None)
        else:
            os.environ['NARWHAL_UI_CORE_LIBRARY'] = saved[0]
        native_painter.NATIVE = saved[1]
        native_painter._binding.cache_clear()
        native_painter.service.cache_clear()
    native_painter.require()                # the real runtime is admitted
    check(native_painter.service()[0] is not None, 'painter service restored after the refusal probe')


def counted_draws(component):
    """Count draw-pass (not recording) calls of a host painter function."""
    calls = []
    original = getattr(ui, component)

    def wrapper(*args, **kwargs):
        if ui._RECORDER is None:
            calls.append(1)
        return original(*args, **kwargs)
    return original, wrapper, calls


def compare(name, component, prepare, dismiss):
    before = native_painter.service()[0].stats()
    prepare()
    yield from settle()
    original, wrapper, calls = counted_draws(component)
    setattr(ui, component, wrapper)
    try:
        yield from settle()
        native = capture(name + '_native')
        after = native_painter.service()[0].stats()
        native_calls = len(calls)
    finally:
        setattr(ui, component, original)
    dismiss()
    yield from settle()
    empty = capture(name + '_dismissed')
    import numpy as np
    visible = np.argwhere(np.any(native != empty, axis=2))
    box = lambda idx: (int(idx[:, 1].min()), int(idx[:, 0].min()), int(idx[:, 1].max()), int(idx[:, 0].max()))
    RESULT['components'][name] = {
        'size': list(native.shape[:2]), 'component_pixels': int(len(visible)),
        'native_mode_host_draw_calls': native_calls,
        'painted': after['painted'] - before['painted'], 'records': after['records'] - before['records'],
        'stale': after['stale'] - before['stale'], 'published': after['published'] - before['published'],
        'preview': dict(PREVIEW), 'missing_images': after['missing_images'] - before['missing_images'],
    }
    PREVIEW.clear()
    row = RESULT['components'][name]
    check(row['component_pixels'] > 200, name + ': component visibly painted')
    native_check(native_calls == 0, name + ': host painter did NOT run in the draw pass')
    native_check(row['published'] >= 1 and row['painted'] >= 1 and row['records'] > 0,
          name + ': native painter published and painted records')
    native_check(row['stale'] == 0, name + ': no stale-size skips')
    native_check(row['missing_images'] == 0, name + ': every recorded icon image was live')
    expect(name, native, box(visible) if len(visible) else (0, 0, 0, 0))


def open_overflowing_print():
    check(ui.open_print_dialog(), 'print dialog opens')
    state = ui._print_dialog['state']
    state.scale = '1:1'
    state.view = next(label for label in ui._print_dialog['views'] if 'Top' in label)
    ui._print_dialog_refresh()
    page = ui._print_dialog['page']
    check(page is not None and len(page.strokes) > 0, 'print page has strokes: ' + state.message)
    region = ui._print_dialog_region()
    lay = ui._print_dialog_layout(region)
    sheet = ui.printdialog.page_rect(lay.preview, page.width_mm, page.height_mm)
    x0, y0 = sheet.x + region.x, sheet.y + region.y
    segments = outside = 0
    for pts, _rgb, _w in ui.printdialog.preview_lines(page, sheet):
        for x, y in pts:
            segments += 1
            gx, gy = x + region.x, y + region.y
            outside += not (x0 <= gx <= x0 + sheet.w and y0 <= gy <= y0 + sheet.h)
    PREVIEW.update(segments=segments, outside_sheet=outside, inside_sheet=segments - outside)


PREVIEW = {}


def open_flyout():
    """A linked tool's flyout, with a hovered cell (hover plate and its tooltip)."""
    for index, button in enumerate(ui._sidebar_buttons):
        if getattr(button, 'link', None) and ui.show_sidebar_flyout(button, index):
            break
    layout = ui.sidebar_flyout_layout()
    check(layout is not None and len(layout['cells']) > 1, 'a linked sidebar flyout opens')
    _, x0, y0, x1, y1 = layout['cells'][1]
    HELD["sidebar_flyout_hover_update"](int((x0 + x1) / 2), int((y0 + y1) / 2))
    ui._tag_redraw_viewports()


def close_flyout():
    ui.sidebar_flyout_close()


def region_contract(module):
    """Region publication refuses a list of the wrong size and an unknown region, and a
    region list never outlives an explicit clear."""
    region = info_regions()['command_bar']
    good = native_painter.Recorder((region.width, region.height), 0)
    good.rect(0, 0, 10, 10, (1, 0, 0, 1))
    data = good.finish()
    for label, args in (('wrong size', (region.width + 1, region.height)),):
        wrong = native_painter.Recorder(args, 0)
        wrong.rect(0, 0, 10, 10, (1, 0, 0, 1))
        try:
            module.publish_region(WIN.as_pointer(), region.as_pointer(), 7, wrong.finish())
            check(False, 'region list of the ' + label + ' refused')
        except ValueError:
            pass
    try:
        module.publish_region(WIN.as_pointer(), region.as_pointer() + 8, 7, data)
        check(False, 'unknown region refused')
    except ValueError:
        pass
    try:
        module.publish_region(WIN.as_pointer(), region.as_pointer(), 8, data)
        check(False, 'region slot out of range refused')
    except ValueError:
        pass
    module.publish_region(WIN.as_pointer(), region.as_pointer(), 7, None)
    check(module.image(region.as_pointer()) == 0, 'a non-image pointer gets no image id')


def region_confinement(module):
    """A region list cannot paint outside its region: not by drawing past its edges and
    not through a clip rectangle larger than the region. Neighbouring areas are
    composited in screen order, so a spill is only visible on a neighbour composited
    EARLIER; both docked regions spill, and every neighbour is probed."""
    spill_colors = ((255, 0, 255), (0, 255, 255))
    RESULT['region_confinement'] = {}
    for key in ('command_bar', 'left_band'):
        region = info_regions()[key]
        w, h = region.width, region.height
        spill = native_painter.Recorder((w, h), 0)
        spill.rect(-60, -60, w + 60, h + 60, (1, 0, 1, 1))
        spill.gpu.state.scissor_test_set(True)
        spill.gpu.state.scissor_set(-60, -60, w + 120, h + 120)
        spill.rect(-60, -60, w + 60, h + 60, (0, 1, 1, 1))
        spill.gpu.state.scissor_test_set(False)
        module.publish_region(WIN.as_pointer(), region.as_pointer(), 7, spill.finish())
        yield from settle()
        pixels = capture('region_confinement_' + key)
        module.publish_region(WIN.as_pointer(), region.as_pointer(), 7, None)
        height, width = pixels.shape[:2]
        at = lambda x, y: tuple(int(v) for v in pixels[y, x, :3])   # rows start at the bottom
        probes = [(region.x + w // 2, region.y + h + 15), (region.x + w // 2, region.y - 15),
                  (region.x + w + 15, region.y + h // 2), (region.x + w + 15, region.y + h + 15)]
        outside = [at(x, y) for x, y in probes if 0 <= x < width and 0 <= y < height]
        inside = at(region.x + 20, region.y + 20)
        RESULT['region_confinement'][key] = {'inside': inside, 'outside': outside}
        check(inside == (0, 255, 255), key + ': region list paints inside its region')
        check(all(p not in spill_colors for p in outside),
              key + ': region list never paints outside its region, even through an oversized clip')


def publication_contract(module):
    """The runtime's own memory-safety re-check refuses malformed lists (and clears the
    layer), and a list authored for another window size is never painted."""
    import struct
    size = module.window_size(WIN.as_pointer())
    check(size is not None and min(size) > 0, 'runtime reports the native window size')
    recorder = native_painter.Recorder(size, 1)
    recorder.rect(10, 10, 60, 60, (1, 0, 0, 1))
    recorder.text(12, 12, 'Aa', 12.0, (0, 0, 0, 1))
    good = recorder.finish()
    text_record = 32 + 48

    def patched(at, value):
        data = bytearray(good)
        data[at:at + 4] = struct.pack('<I', value)
        return bytes(data)
    bad = {'truncated': good[:-4], 'magic': b'NWDX' + good[4:], 'version': patched(4, 2),
           'count': patched(8, 3), 'stage': patched(24, 2), 'reserved': patched(28, 1),
           'op': patched(32, 99), 'pop_empty': patched(32, 2),
           'text_offset': patched(text_record + 8, 1 << 16),
           'text_length': patched(text_record + 12, 4097)}
    rejected = module.stats()['rejected']
    for name, data in bad.items():
        module.publish(WIN.as_pointer(), 3, good)
        try:
            module.publish(WIN.as_pointer(), 3, data)
            accepted = True
        except ValueError:
            accepted = False
        check(not accepted, 'runtime refuses malformed list: ' + name)
    check(module.stats()['rejected'] - rejected == len(bad), 'every refusal counted')
    stale = module.stats()['stale']
    wrong = native_painter.Recorder((size[0] + 1, size[1]), 1)
    wrong.rect(0, 0, 50, 50, (1, 0, 0, 1))
    module.publish(WIN.as_pointer(), 3, wrong.finish())
    yield from settle()
    check(module.stats()['stale'] > stale, 'list for another window size is skipped, not stretched')
    module.publish(WIN.as_pointer(), 3, None)
    try:
        module.publish(WIN.as_pointer() + 8, 3, good)
        check(False, 'unknown window refused')
    except ValueError:
        pass


def production_triggers(module, pointer):
    """The chrome's own repaint requests publish and clear the native lists -- no
    explicit publication call."""
    for label, show, hide in (
            ('tooltip', lambda: HELD["sidebar_hover_redraw_update"](*pointer),
             lambda: HELD["sidebar_hover_redraw_update"](-1, -1)),
            ('print dialog', ui.open_print_dialog, ui.close_print_dialog),
            ('flyout', open_flyout, close_flyout)):
        before = module.stats()
        show()
        shown = module.stats()
        yield from settle()
        painted = module.stats()
        hide()
        hidden = module.stats()
        check(shown['published'] > before['published'], label + ': repaint request published')
        check(painted['painted'] > shown['painted'], label + ': native painter painted it')
        check(hidden['cleared'] > painted['cleared'], label + ': dismissal cleared the list')
        yield from settle()
        check(module.stats()['painted'] == hidden['painted'], label + ': nothing painted after dismissal')


def frame_ms(iterations=20):
    bpy.ops.wm.redraw_timer(type='DRAW_WIN_SWAP', iterations=2)
    start = time.perf_counter()
    bpy.ops.wm.redraw_timer(type='DRAW_WIN_SWAP', iterations=iterations)
    return (time.perf_counter() - start) * 1000 / iterations


def run():
    global WIN
    deadline = time.monotonic() + 60
    while not (os.environ.get('NARWHAL3D_UI_READY') == '1' and not ui._viewports_in_progress
               and ui._viewport_count() == 4 and ui.is_input_active() and ui._sidebar_cells):
        check(time.monotonic() < deadline, 'bootstrap ready within 60s')
        yield .2
    WIN = bpy.context.window
    want = '%sx%s' % WINDOW_GEOMETRY[2:]
    deadline = time.monotonic() + 10
    while '%dx%d' % (WIN.width, WIN.height) != want and time.monotonic() < deadline:
        yield .2                              # a late compositor configure settles here
    RESULT['window'] = size = '%dx%d' % (WIN.width, WIN.height)
    RESULT['window_backend'] = 'wayland' if os.environ.get('WAYLAND_DISPLAY') else 'x11'
    check(size == want, f'window has the requested {want} (got {size} on '
          f'{RESULT["window_backend"]}); expected pixels exist only for {want}')
    fixture = json.loads(FIXTURE.read_text())
    check(fixture['schema'] == 2, 'expected-value schema 2')
    if not RECORD:
        check(size in fixture['windows'], f'expected values exist for this {size} window '
              f'(recorded: {sorted(fixture["windows"])}); record them with NARWHAL_PAINTER_RECORD_HOST=1')
        EXPECTED.update(fixture['windows'][size])
    module, reason = native_painter.service()
    check(module is not None, f'runtime has the native painter module ({reason})')
    check(ui._window_chrome_handle is not None, 'host window chrome overlay registered')
    # #213: the native BLF measurement service equals the host binding's measurement.
    import blf
    for text, size in (('Print Setup', 14.0), ('Polyline  ✓ ▾', 12.0), ('W', 31.5)):
        blf.size(0, size)
        check(module.measure(text, 0, size) == blf.dimensions(0, text)[0],
              f'native BLF measure == host measure for {text!r} @ {size}')
    # Radius 120 mm printed 1:1 crosses the sides of an A4/Letter sheet: the preview needs
    # LINES inside the sheet AND its CLIP outside, so a painter dropping either is caught
    # (MEASURED: a fitted 20 mm circle produced no preview lines; 400 mm was all clipped).
    yield from publication_contract(module)
    region_contract(module)
    yield from region_confinement(module)
    install_gpu_counters()
    count_records()
    hold_hover()
    original_unavailable = ui._show_unavailable
    ui.set_show_unavailable(True)   # disabled icons exercise the tone shader's grey path
    for line in ('Circle', '0,0,0', '120', 'Point', '30,40,0'):
        ui.app_state.feed_line(line)
    yield from settle()
    original_theme = ui.design.THEME
    # The frozen painter oracle predates later command registrations. Exercise the
    # real completion model/draw path with its historical catalog input, not a
    # moving list whose new fuzzy matches displace the pixels under comparison.
    painter_commands = (
        'Circle', 'Conic', 'Cylinder', 'CageEdit', 'CopyToClipboard',
        'CurveThroughPolyline', 'TracePicture', 'MatchCrvDir', 'AreaCentroid',
        'ExtractWireframe', 'VolumeCentroid',
    )
    original_commands = ui.COMMANDS
    painter_catalog = {key: command for key, command in original_commands.items()
                       if command.name in painter_commands}
    check({command.name for command in painter_catalog.values()} == set(painter_commands),
          'historical painter catalog commands are still registered')
    for theme in ('light', 'dark'):
        ui.set_shell_theme(theme)
        yield from settle()
        pointer = None
        for _, x0, y0, x1, y1 in ui._sidebar_cells:
            ui.sidebar_hover_update(-1, -1)
            ui.sidebar_hover_update(int(x0 + 2), int((y0 + y1) / 2))
            if ui.sidebar_tooltip_layout():
                pointer = (int(x0 + 2), int((y0 + y1) / 2))
                break
        ui.sidebar_hover_update(-1, -1)
        check(pointer is not None, theme + ': a sidebar button shows a tooltip')
        yield from compare(theme + '_tooltip', 'draw_sidebar_tooltip_overlay',
                           lambda: HELD["sidebar_hover_redraw_update"](*pointer),
                           lambda: HELD["sidebar_hover_redraw_update"](-1, -1))
        yield from compare(theme + '_print_dialog', 'draw_print_dialog', open_overflowing_print,
                           ui.close_print_dialog)
        yield from compare(theme + '_flyout', 'draw_sidebar_flyout_overlay', open_flyout, close_flyout)
        ui.app_state.feed_line('Circle')        # prompt with option buttons
        ui.app_state.input_buffer = '3,4'
        yield from compare_region(theme + '_command_bar', 'command_bar')
        yield from compare_region(theme + '_left_band', 'left_band')
        original_tab = ui.right_tab_index()
        for index, tab in enumerate(ui.rightpanel.TABS):
            ui.set_right_tab(index)
            yield from compare_region(theme + '_right_band_' + tab.name.replace(' ', '_').lower(),
                                      'right_band')
        ui.set_right_tab(original_tab)
        ui.app_state.cancel()
        ui.app_state.input_buffer = ''
        ui.COMMANDS = painter_catalog
        try:
            yield from compare_view3d(theme + '_view3d')
        finally:
            ui.COMMANDS = original_commands
        preview = RESULT['components'][theme + '_print_dialog']['preview']
        check(preview['inside_sheet'] > 0, theme + ': print preview has visible line points')
        check(preview['outside_sheet'] > 0, theme + ': preview overflows the sheet, so it is clipped')
    ui.set_shell_theme(original_theme)
    if RECORD:
        (OUT / ('native_painter_expected_' + RESULT['window'] + '.json')).write_text(
            json.dumps(RECORDED, indent=1, sort_keys=True))
        ui.set_show_unavailable(original_unavailable)
        return
    yield from failed_recording_is_an_error()
    flush_replays_state()
    startup_refusal()
    yield from production_triggers(module, pointer)
    check(ui.open_print_dialog(), 'print dialog reopens for frame timing')
    yield from settle()
    RESULT['frame_ms_print_dialog'] = {'native': frame_ms()}
    ui.close_print_dialog()
    ui.set_show_unavailable(original_unavailable)
    check(not set(EXPECTED) - USED, 'every expected value was compared: ' + repr(sorted(set(EXPECTED) - USED)))
    check(all(row['ok'] for row in RESULT['checks']), 'all native painter checks passed')


def tick():
    try:
        with bpy.context.temp_override(window=bpy.context.window_manager.windows[0]):
            return next(STEPS)
    except StopIteration:
        finish(0)
    except BaseException:
        finish(1, traceback.format_exc())


threading.Thread(target=watchdog, daemon=True).start()
try:
    override = os.environ.get('NARWHAL3D_SETTINGS_FILE', '')
    check(bool(override), 'REFUSE missing temporary NARWHAL3D_SETTINGS_FILE')
    settings = Path(override).expanduser().resolve()
    check(settings.is_relative_to(Path(tempfile.gettempdir()).resolve()) and
          not Path(override).is_symlink() and not settings.exists(), 'REFUSE non-temporary/existing settings path')
    check(os.environ.get('NARWHAL3D_DEFER_FIRST_PRESENT') == '1', 'require deferred presentation')
    check('--enable-event-simulate' in sys.argv, 'require simulated GUI events')
    # The Library tab crop is recorded with an empty library. Under v4_live_gui.sh earlier
    # suites share one data home and leave assets behind (gate25 attempt 5: "Your assets
    # · 5"), so this suite always reads its own fresh, empty library root.
    os.environ['NARWHAL_LIBRARY_ROOT'] = tempfile.mkdtemp(prefix='painter-library-')
    import bpy
    sys.path.insert(0, str(ROOT))
    from narwhal3d import ui, native_painter, preferences
    check(not bpy.app.background and not ui._preferences_ready, 'GUI test precedes bootstrap')
    check(preferences.settings_path().resolve() == settings, 'settings API honors isolated override')
    check(native_painter.enabled(), 'the native painter is the Linux painter')
    if RECORD:
        native_painter.NATIVE = False
    OUT.mkdir(exist_ok=True)
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(1, traceback.format_exc())
