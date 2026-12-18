"""OURS: capture the current runtime painter's pixels for the wgpu painter's golden lists.

Host glue only (Python is the only way into the runtime's window and its painter): the
lists are authored and encoded in Rust (`native/ui_paint_wgpu/examples/golden_lists.rs`),
this script publishes each one unchanged except for the header's window size (the lists
are bottom-left anchored), captures the window and writes the list's crop as a PNG
(rows top-down) for `native/ui_paint_wgpu/tests/golden.rs`.

  blender --factory-startup --window-geometry 0 0 1600 1000 \
      --python spike/capture_wgpu_golden_reference.py -- <lists dir> <out dir>

Runs only in a private display (the designserver container's Xvfb); never on a desktop.
"""
import os
import struct
import sys
import zlib
from pathlib import Path

import bpy

ARGS = sys.argv[sys.argv.index('--') + 1:]
LISTS, OUT = Path(ARGS[0]), Path(ARGS[1])
LAYER = 3


def write_png(path, width, height, rows):
    raw = b''.join(b'\x00' + row for row in rows)

    def chunk(kind, data):
        body = kind + data
        return struct.pack('>I', len(data)) + body + struct.pack('>I', zlib.crc32(body))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(raw, 9)) + chunk(b'IEND', b''))


GRAB = {}


def _grab():
    """Window overlay: read the composed window back after the stage-0 list painted."""
    if GRAB.get('want'):
        import gpu
        w, h = GRAB['size']
        fb = gpu.state.active_framebuffer_get()
        GRAB['pixels'] = fb.read_color(0, 0, w, h, 4, 0, 'UBYTE')
        GRAB['want'] = False


def capture(win):
    import numpy as np
    buf = GRAB.pop('pixels')
    w, h = GRAB['size']
    return np.array(buf.to_list(), dtype=np.uint8).reshape(h, w, 4)   # rows from the bottom


def steps():
    import _narwhal_painter as painter
    win = bpy.context.window_manager.windows[0]
    size = painter.window_size(win.as_pointer())
    print('WGPU-GOLDEN window', size, 'abi', painter.abi(), flush=True)
    OUT.mkdir(parents=True, exist_ok=True)
    GRAB['size'] = size
    handle = bpy.types.Window.draw_handler_add(_grab, (), 'POST_PIXEL')
    for path in sorted(LISTS.glob('*.nwdl')):
        data = bytearray(path.read_bytes())
        width, height = struct.unpack_from('<II', data, 16)
        struct.pack_into('<III', data, 16, size[0], size[1], 0)   # stage 0: before overlays
        painter.publish(win.as_pointer(), LAYER, bytes(data))
        for area in win.screen.areas:
            area.tag_redraw()
        yield 0.5
        GRAB['want'] = True
        for area in win.screen.areas:
            area.tag_redraw()
        yield 0.5
        pixels = capture(win)
        painter.publish(win.as_pointer(), LAYER, None)
        crop = pixels[:height, :width][::-1]
        write_png(OUT / (path.stem + '.png'), width, height, [bytes(row.tobytes()) for row in crop])
        print('WGPU-GOLDEN wrote', path.stem, width, height, 'painted', painter.stats(), flush=True)
    bpy.types.Window.draw_handler_remove(handle)
    metrics = os.environ.get('WGPU_GOLDEN_BLF_TEXT')
    if metrics:
        # Text-quality spike: the host's prefix widths (BLF, font 0) per size.
        import blf
        import json
        rows = {}
        for size in (11, 12, 13):
            blf.size(0, size)
            rows[size] = [round(blf.dimensions(0, metrics[:k])[0], 3) for k in range(1, len(metrics) + 1)]
        (OUT / 'blf_prefix_widths.json').write_text(json.dumps({'text': metrics, 'widths': rows}))
    bpy.ops.wm.quit_blender()


STEPS = steps()


def tick():
    try:
        return next(STEPS)
    except StopIteration:
        return None
    except Exception:
        import traceback
        traceback.print_exc()
        os._exit(1)


bpy.app.timers.register(tick, first_interval=2.0)
