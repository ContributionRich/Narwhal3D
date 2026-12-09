"""OURS: real-runtime pixel parity of the native painter (A4, #214/#217).

Python is required only to drive Blender's GUI and capture its framebuffer; the code
under test is the runtime's C++ painter and the Rust draw-list encoder.
Run SERIAL under the GUI lock, on a runtime built with apply_native_painter.rs:
  NARWHAL3D_SETTINGS_FILE=/tmp/<fresh>/preferences.json NARWHAL3D_DEFER_FIRST_PRESENT=1 \
  timeout 240s tools/blender-patched/blender --factory-startup --enable-event-simulate \
    --python-exit-code 1 --python spike/test_native_painter_gui.py --python launch/bootstrap.py
For each window-chrome component that moved (sidebar tooltip, print dialog with its
clipped page preview) and both themes, the whole window is captured with the host
painter and then with the native painter; every pixel must be identical, the native
pass must really paint (records/painted counters) and the host painter must not run
for that component in the draw pass. A runtime whose painter is mutated must fail.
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
    import numpy as np
    path = OUT / ('native_painter_' + name + '.png')
    check(bpy.ops.screen.screenshot(filepath=str(path)) == {'FINISHED'}, name + ': capture')
    image = bpy.data.images.load(str(path), check_existing=False)
    try:
        image.colorspace_settings.name = 'Non-Color'
        w, h = image.size
        pixels = np.empty(w * h * 4, dtype=np.float32)
        image.pixels.foreach_get(pixels)
        return np.round(pixels.reshape(h, w, 4) * 255).astype(np.uint8)
    finally:
        bpy.data.images.remove(image)


def set_mode(native):
    """Host painter vs native painter for the SAME app state. Production fixes the mode
    per process; the test flips it so both captures share one window and layout."""
    os.environ[native_painter.FLAG] = '1' if native else '0'
    if native:
        ui._publish_window_chrome(WIN)
    else:
        for layer, _stage, _paint in ui._NATIVE_CHROME:
            native_painter.publish(WIN, layer, None)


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
    prepare()
    yield from settle()
    set_mode(False)
    yield from settle()
    original, wrapper, calls = counted_draws(component)
    setattr(ui, component, wrapper)
    try:
        yield from settle()
        host = capture(name + '_host')
        host_calls = len(calls)
        calls.clear()
        before = native_painter.service()[0].stats()
        set_mode(True)
        yield from settle()
        native = capture(name + '_native')
        after = native_painter.service()[0].stats()
        native_calls = len(calls)
    finally:
        setattr(ui, component, original)
    set_mode(False)
    dismiss()
    yield from settle()
    empty = capture(name + '_dismissed')
    import numpy as np
    diff = np.argwhere(np.any(host != native, axis=2))
    visible = np.argwhere(np.any(host != empty, axis=2))
    box = lambda idx: ([int(idx[:, 1].min()), int(idx[:, 0].min()),
                        int(idx[:, 1].max()), int(idx[:, 0].max())] if len(idx) else None)
    RESULT['components'][name] = {
        'size': list(host.shape[:2]), 'differing_pixels': int(len(diff)),
        'differing_box_xyxy': box(diff), 'component_pixels': int(len(visible)),
        'component_box_xyxy': box(visible), 'host_draw_calls': host_calls,
        'native_mode_host_draw_calls': native_calls,
        'painted': after['painted'] - before['painted'], 'records': after['records'] - before['records'],
        'stale': after['stale'] - before['stale'], 'published': after['published'] - before['published'],
        'preview': dict(PREVIEW),
    }
    PREVIEW.clear()
    row = RESULT['components'][name]
    check(row['component_pixels'] > 200, name + ': component visibly painted by the host painter')
    check(host_calls > 0, name + ': host painter ran in host mode')
    check(native_calls == 0, name + ': host painter did NOT run in the draw pass in native mode')
    check(row['published'] >= 1 and row['painted'] >= 1 and row['records'] > 0,
          name + ': native painter published and painted records')
    check(row['stale'] == 0, name + ': no stale-size skips')
    check(row['differing_pixels'] == 0, name + ': native pixels IDENTICAL to the host painter',
          fatal=False)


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
    """With the flag set, the chrome's own repaint requests publish and clear the native
    lists -- no explicit publication call."""
    os.environ[native_painter.FLAG] = '1'
    try:
        for label, show, hide in (
                ('tooltip', lambda: ui.sidebar_hover_redraw_update(*pointer),
                 lambda: ui.sidebar_hover_redraw_update(-1, -1)),
                ('print dialog', ui.open_print_dialog, ui.close_print_dialog)):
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
    finally:
        os.environ[native_painter.FLAG] = '0'


def frame_ms(native, iterations=20):
    set_mode(native)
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
    for line in ('Circle', '0,0,0', '120'):
        ui.app_state.feed_line(line)
    yield from settle()
    original_theme = ui.design.THEME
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
                           lambda: ui.sidebar_hover_redraw_update(*pointer),
                           lambda: ui.sidebar_hover_redraw_update(-1, -1))
        yield from compare(theme + '_print_dialog', 'draw_print_dialog', open_overflowing_print,
                           ui.close_print_dialog)
        preview = RESULT['components'][theme + '_print_dialog']['preview']
        check(preview['inside_sheet'] > 0, theme + ': print preview has visible line points')
        check(preview['outside_sheet'] > 0, theme + ': preview overflows the sheet, so it is clipped')
    ui.set_shell_theme(original_theme)
    yield from production_triggers(module, pointer)
    check(ui.open_print_dialog(), 'print dialog reopens for frame timing')
    yield from settle()
    RESULT['frame_ms_print_dialog'] = {'host': frame_ms(False), 'native': frame_ms(True)}
    set_mode(False)
    ui.close_print_dialog()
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
    import bpy
    sys.path.insert(0, str(ROOT))
    from narwhal3d import ui, native_painter, preferences
    check(not bpy.app.background and not ui._preferences_ready, 'GUI test precedes bootstrap')
    check(preferences.settings_path().resolve() == settings, 'settings API honors isolated override')
    os.environ[native_painter.FLAG] = '0'
    OUT.mkdir(exist_ok=True)
    STEPS = run()
    bpy.app.timers.register(tick, first_interval=.1)
except BaseException:
    finish(1, traceback.format_exc())
