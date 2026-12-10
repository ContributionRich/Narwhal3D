"""Native painter publication (A4, #214/#217): Rust encodes, native C++ paints.

The only painter on Linux, whose runtime carries it (other platforms' runtimes do not
yet, so the host painter still draws there). The chrome's paint calls are recorded into
a Rust draw list (``ui_core`` Draw-list ABI 4) and handed to the patched runtime's
``_narwhal_painter`` module, whose painter never calls Python. Window chrome is published
outside the draw pass; a region's list is recorded by that region's own draw handler
(which then issues no GPU call) and painted by the runtime clipped to the region.
Python is still needed here only because the chrome's layout lives in ``ui.py``
(blocker B) and ctypes/bpy are the only bridges until the UI core publishes directly.
"""
import ctypes as C
from functools import lru_cache
import os
from pathlib import Path
import platform
import sys
from types import SimpleNamespace

ABI = 4
_DOUBLES = [C.c_double] * 4
#: Platforms whose runtime is built with the native painter (`apply_native_painter.rs`).
NATIVE = sys.platform.startswith('linux')


@lru_cache(maxsize=1)
def _binding():
    name = ('narwhal_ui_core.dll' if sys.platform == 'win32' else
            'libnarwhal_ui_core.dylib' if sys.platform == 'darwin' else
            'libnarwhal_ui_core.so')
    configured = os.environ.get('NARWHAL_UI_CORE_LIBRARY')
    path = Path(configured) if configured else Path(__file__).with_name('native') / name
    if configured is None and not path.is_file():
        system = {'win32': 'windows', 'darwin': 'macos'}.get(sys.platform, sys.platform)
        machine = {'amd64': 'x86_64', 'aarch64': 'arm64'}.get(
            platform.machine().lower(), platform.machine().lower())
        path = Path(__file__).resolve().parents[1] / 'artifacts/ui-core' / (system + '-' + machine) / name
    lib = C.CDLL(str(path))
    signatures = {
        'abi': ([], C.c_uint32),
        'begin': ([C.c_uint32, C.c_uint32, C.c_uint32, C.POINTER(C.c_uint64)], C.c_uint32),
        'clip_push': ([C.c_uint64] + [C.c_int32] * 4, C.c_uint32),
        'clip_pop': ([C.c_uint64], C.c_uint32),
        'rect': ([C.c_uint64] + _DOUBLES + _DOUBLES, C.c_uint32),
        'tris': ([C.c_uint64, C.c_void_p, C.c_size_t] + _DOUBLES, C.c_uint32),
        'lines': ([C.c_uint64, C.c_void_p, C.c_size_t] + _DOUBLES, C.c_uint32),
        'text': ([C.c_uint64] + [C.c_double] * 3 + [C.c_uint32] + _DOUBLES
                 + [C.c_char_p, C.c_size_t], C.c_uint32),
        'image': ([C.c_uint64] + _DOUBLES + _DOUBLES + [C.c_uint32, C.c_uint32], C.c_uint32),
        'blend': ([C.c_uint64, C.c_uint32], C.c_uint32),
        'text_raw': ([C.c_uint64] + [C.c_double] * 3 + [C.c_uint32] + _DOUBLES
                     + [C.c_char_p, C.c_size_t], C.c_uint32),
        'projected': ([C.c_uint64, C.c_uint32, C.c_void_p, C.c_void_p, C.c_size_t]
                      + _DOUBLES + [C.c_double, C.c_double], C.c_uint32),
        'line_width': ([C.c_uint64, C.c_double], C.c_uint32),
        'text_clip': ([C.c_uint64, C.c_uint32, C.c_uint32] + [C.c_double] * 4, C.c_uint32),
        'finish': ([C.c_uint64, C.c_void_p, C.c_size_t, C.POINTER(C.c_size_t)], C.c_uint32),
        'discard': ([C.c_uint64], C.c_uint32),
    }
    fns = {}
    for short, (args, result) in signatures.items():
        fn = getattr(lib, 'narwhal_ui_draw_list_' + short)
        fn.argtypes, fn.restype = args, result
        fns[short] = fn
    if fns['abi']() != ABI:
        raise RuntimeError('draw-list ABI mismatch')
    return SimpleNamespace(**fns)


@lru_cache(maxsize=1)
def service():
    """The runtime's publication module, or the reason it is unavailable."""
    try:
        import _narwhal_painter
        if _narwhal_painter.abi() != ABI:
            return None, 'runtime painter ABI mismatch'
        _binding()
    except (ImportError, OSError, AttributeError, RuntimeError) as error:
        return None, repr(error)
    return _narwhal_painter, None


def require():
    """Startup, once: on a native-painter platform a runtime without the painter (or a
    UI core without its draw-list ABI) is refused by name, so a stale runtime never runs
    with its chrome unpainted."""
    if NATIVE:
        module, reason = service()
        if module is None:
            raise SystemExit(f'[narwhal3d] refused: the native painter is unavailable '
                             f'({reason}); build the runtime with '
                             'scripts/build_blender_linux.sh')


def enabled():
    """True on a native-painter platform; `require` refused an unavailable painter at
    startup, so there is no per-call fallback."""
    return NATIVE


def window_size(window):
    return service()[0].window_size(window.as_pointer())


class _Shader:
    """Stands in for a shader while recording: binding is the painter's; the uniforms a
    later `batch.draw` uses are kept (`color`, and the projected shader's `persmat`,
    `dash`, `gap`)."""

    def __init__(self):
        self.uniforms = {'color': (1.0, 1.0, 1.0, 1.0), 'dash': 0.0, 'gap': 0.0}

    def bind(self):
        pass

    def uniform_float(self, name, value):
        if name == 'persmat':   # mathutils Matrix -> the column-major floats GPU gets
            value = tuple(float(value[r][c]) for c in range(4) for r in range(4))
        elif not isinstance(value, (int, float)):
            value = tuple(float(v) for v in value)
        self.uniforms[name] = value


class _Batch:
    """`batch_for_shader(shader, prim, {"pos": xy})` while recording: TRIS or LINES of
    region-pixel vertices, drawn with the shader's colour at `draw` time."""

    def __init__(self, recorder, prim, content):
        from array import array
        if prim not in ('TRIS', 'LINES') or set(content) != {'pos'}:
            raise ValueError(f'batch {prim} {sorted(content)} is not in the draw list')
        self._recorder, self._prim = recorder, prim
        self._xy = array('f', [float(c) for p in content['pos'] for c in p[:2]])

    def draw(self, shader):
        color = shader.uniforms['color']
        (self._recorder.tris if self._prim == 'TRIS' else self._recorder.lines)(self._xy, color)


class ProjectedBatch:
    """The control-point shader's batch while recording: `vertices` is an (n, 6) float32
    array (x, y, z, offset x, y, dash phase), already expanded by the index buffer."""

    def __init__(self, prim, vertices):
        import numpy as np
        if prim not in ('TRIS', 'LINES'):
            raise ValueError(f'projected {prim} is not in the draw list')
        self.prim = prim
        self.vertices = np.ascontiguousarray(vertices, dtype=np.float32)

    def draw(self, shader):
        from . import ui
        u = shader.uniforms
        ui._RECORDER.projected(self.prim == 'LINES', u['persmat'], self.vertices,
                               u['color'], u['dash'], u['gap'])


#: IMAGE flags of Draw-list ABI 2+ (see native/ui_core/src/draw_list.rs).
IMAGE_TONE, IMAGE_DARK, IMAGE_UNAVAILABLE, IMAGE_SCENE_LINEAR = 1, 2, 4, 8
_images = {}


def image_id(image):
    """The painter's id for a live Image datablock (cached per datablock address)."""
    pointer = image.as_pointer()
    found = _images.get(pointer)
    if found is None:
        found = service()[0].image(pointer)
        if not found:
            raise ValueError('native painter refused the image')
        _images[pointer] = found
    return found


class _Blf:
    """Stands in for `blf` while recording: size/colour/position are per-font state as in
    BLF, `draw` records a TEXT_RAW run at the exact pen, measurement stays real."""

    def __init__(self, recorder):
        import blf
        self._recorder, self.state = recorder, {}
        self.CLIPPING = blf.CLIPPING
        # font -> (enabled, rect): BLF glyph clipping as the host would have it now;
        # a text run records it only when it differs from what the list last set.
        self.clip, self.clip_recorded = {}, {}

    def _clip_option(self, option):
        if option != self.CLIPPING:
            raise ValueError(f'blf option {option!r} is not recordable in the draw list')

    def enable(self, fid, option):
        self._clip_option(option)
        self.clip[fid] = (True, self.clip.get(fid, (False, None))[1])

    def disable(self, fid, option):
        self._clip_option(option)
        self.clip[fid] = (False, self.clip.get(fid, (False, None))[1])

    def clipping(self, fid, xmin, ymin, xmax, ymax):
        self.clip[fid] = (self.clip.get(fid, (False, None))[0], (xmin, ymin, xmax, ymax))

    def sync_clip(self, fid):
        want = self.clip.get(fid, (False, None))
        have = self.clip_recorded.get(fid, (False, None))
        if want[0] == have[0] and (not want[0] or want[1] == have[1]):
            return
        if want[0] and want[1] is None:
            raise ValueError(f'blf clipping enabled on font {fid} without a rectangle')
        self._recorder.text_clip(fid, *want)
        self.clip_recorded[fid] = want

    def _font(self, fid):
        return self.state.setdefault(fid, {})

    def size(self, fid, size):
        import blf
        blf.size(fid, size)          # measurement (`dimensions`) must see the same size
        self._font(fid)['size'] = size

    def color(self, fid, r, g, b, a):
        self._font(fid)['color'] = (r, g, b, a)

    def position(self, fid, x, y, _z):
        self._font(fid)['pos'] = (x, y)

    def dimensions(self, fid, text):
        import blf
        return blf.dimensions(fid, text)

    def draw(self, fid, text):
        font = self._font(fid)
        if not {'size', 'color', 'pos'} <= font.keys():
            raise ValueError(f'blf.draw on font {fid} before its state was set while recording')
        self._recorder.text(*font['pos'], text, font['size'], font['color'], fid, raw=True)

    def __getattr__(self, name):
        raise ValueError(f'blf.{name} is not recordable in the draw list')


class Recorder:
    """Records one draw list. The Rust builder starts lazily, so an empty recording costs
    no native call; any invalid paint call latches in Rust and nothing is published."""

    def __init__(self, size, stage):
        self.size, self.stage, self._handle = size, stage, None
        self.shader = _Shader()
        self.projected_shader = _Shader()
        self.blf = _Blf(self)
        self._line_width = 1.0
        self.gpu = SimpleNamespace(state=SimpleNamespace(
            line_width_get=lambda: self._line_width, line_width_set=self.line_width,
            blend_get=lambda: self._blend, blend_set=self.blend_set,
            viewport_get=lambda: (0, 0, size[0], size[1]),
            scissor_get=lambda: self._scissor_rect,
            scissor_test_set=self._scissor_test, scissor_set=self._scissor))
        self._scissor_on, self._scissor_rect, self._blend = False, (0, 0, size[0], size[1]), 'ALPHA'
        self._clip_open = False
        self._replay = False

    def _h(self):
        if self._handle is None:
            handle = C.c_uint64()
            self._check(_binding().begin(self.size[0], self.size[1], self.stage, C.byref(handle)))
            self._handle = handle.value
            if self._replay:        # a list after `flush` starts from the same state
                self._replay = False
                if self._blend != 'ALPHA':
                    self._check(_binding().blend(self._handle, 0))
                if self._line_width != 1.0:
                    self._check(_binding().line_width(self._handle, self._line_width))
                if self._scissor_on:
                    self._apply_scissor()
        return self._handle

    @staticmethod
    def _check(status):
        if status:
            raise ValueError(f'draw list rejected (status {status})')

    def rect(self, x0, y0, x1, y1, color):
        self._check(_binding().rect(self._h(), x0, y0, x1, y1, *color))

    def text(self, x, y, text, size, color, font_id=0, raw=False):
        """A text run; `raw` keeps a fractional baseline (a direct BLF pen position)."""
        data = str(text).encode('utf-8')
        if data:
            self.blf.sync_clip(font_id)
            fn = _binding().text_raw if raw else _binding().text
            self._check(fn(self._h(), x, y, size, font_id, *color, data, len(data)))
            self.text_drawn()
        # The host `_draw_text` leaves this size/colour set on the font; later direct
        # `blf.draw` calls inherit it, so the recording must too.
        state = self.blf._font(font_id)
        state.update(size=size, color=tuple(color))
        if not raw:
            state['pos'] = (round(x), round(y))

    def lines(self, flat_xy, color):
        """`flat_xy` is an array('f') of x, y pairs, two vertices per segment."""
        address, length = flat_xy.buffer_info()
        if length:
            self._check(_binding().lines(self._h(), address, length // 2, *color))

    def batch_for_shader(self, _shader, prim, content):
        return _Batch(self, prim, content)

    def line_width(self, width):
        """`gpu.state.line_width_set`: recorded only when it changes."""
        if float(width) != self._line_width:
            self._line_width = float(width)
            self._check(_binding().line_width(self._h(), self._line_width))

    def projected(self, lines, persmat, vertices, color, dash, gap):
        """World-space geometry projected by the painter's control-point shader."""
        import numpy as np
        matrix = np.ascontiguousarray(persmat, dtype=np.float32)
        data = np.ascontiguousarray(vertices, dtype=np.float32)
        if matrix.size != 16 or data.ndim != 2 or data.shape[1] != 6:
            raise ValueError('projected geometry needs a 4x4 matrix and (n, 6) vertices')
        if len(data):
            self._check(_binding().projected(
                self._h(), int(bool(lines)), matrix.ctypes.data, data.ctypes.data, len(data),
                *color, float(dash), float(gap)))

    def text_clip(self, font_id, enabled, rect):
        """BLF glyph clipping for `font_id` from here on (`rect` xmin, ymin, xmax, ymax)."""
        self._check(_binding().text_clip(self._h(), font_id, int(enabled), *(rect or (0, 0, 0, 0))))

    def image(self, image, x0, y0, x1, y1, flags=0, uv=(0.0, 0.0, 1.0, 1.0)):
        """A textured quad of an Image datablock, drawn like the host's TRI_FAN icon quad."""
        self._check(_binding().image(self._h(), x0, y0, x1, y1, *uv, image_id(image), flags))

    def blend_set(self, mode):
        """Record a blend change; only the two modes the chrome uses are representable."""
        if mode not in ('ALPHA', 'NONE'):
            raise ValueError(f'blend mode {mode!r} is not in the draw list')
        self._blend = mode   # Every change is recorded: text may or may not have reset it.
        self._check(_binding().blend(self._h(), 1 if mode == 'ALPHA' else 0))

    def text_drawn(self):
        """Text drawing leaves blending off in the host painter and in the native one."""
        self._blend = 'NONE'

    # The host scissor is one global (enabled, rectangle) state; at most one recorded
    # clip mirrors it, re-pushed whenever either half changes.
    def _apply_scissor(self):
        if self._clip_open:
            self._clip_open = False
            self._check(_binding().clip_pop(self._h()))
        if self._scissor_on:
            x, y, w, h = (int(v) for v in self._scissor_rect)
            self._check(_binding().clip_push(self._h(), x, y, w, h))
            self._clip_open = True

    def _scissor_test(self, enabled):
        self._scissor_on = bool(enabled)
        self._apply_scissor()

    def _scissor(self, x, y, w, h):
        self._scissor_rect = (x, y, w, h)
        if self._scissor_on:
            self._apply_scissor()

    def tris(self, flat_xy, color):
        """`flat_xy` is an array('f') of x, y pairs, three vertices per triangle."""
        address, length = flat_xy.buffer_info()
        if length:
            self._check(_binding().tris(self._h(), address, length // 2, *color))

    def finish(self):
        """The encoded list, or None when nothing was painted."""
        if self._clip_open:
            self._clip_open = False
            self._check(_binding().clip_pop(self._h()))
        if self._handle is None:
            return None
        handle, self._handle = self._handle, None
        needed = C.c_size_t()
        status = _binding().finish(handle, None, 0, C.byref(needed))
        if status != 5:
            self._check(status)
        out = (C.c_uint8 * needed.value)()
        self._check(_binding().finish(handle, out, needed.value, C.byref(needed)))
        return bytes(out[:needed.value])

    def flush(self):
        """Finish the list so far (or None) and keep recording into a new one that
        starts in the same blend, line-width, scissor and text-clip state."""
        data = self.finish()
        self.blf.clip_recorded = {}
        self._replay = True
        return data

    def discard(self):
        if self._handle is not None:
            _binding().discard(self._handle)
            self._handle = None


_last = {}


def publish(window, layer, data):
    """Hand a finished list (or None to clear) to the painter; unchanged lists are not
    re-sent. Returns True when the runtime's copy changed."""
    key = (window.as_pointer(), layer)
    if _last.get(key) == data:
        return False
    service()[0].publish(key[0], layer, data)
    _last[key] = data
    return True


def publish_region(window, region, slot, data):
    """Hand a region-local list (or None) to the painter for `region` of `window`."""
    key = (window.as_pointer(), region.as_pointer(), slot)
    if _last.get(key) == data:
        return False
    service()[0].publish_region(key[0], key[1], slot, data)
    _last[key] = data
    return True


def clear_all():
    """Clear every list this process published (window chrome and regions)."""
    for key, data in list(_last.items()):
        if data is not None:
            if len(key) == 3:
                service()[0].publish_region(key[0], key[1], key[2], None)
            else:
                service()[0].publish(key[0], key[1], None)
            _last[key] = None


def forget():
    _last.clear()
    _images.clear()
