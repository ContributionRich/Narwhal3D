"""Opt-in native painter publication (A4, #214/#217): Rust encodes, native C++ paints.

Set ``NARWHAL3D_NATIVE_PAINTER=1``. The chrome's existing paint calls are recorded into
a Rust draw list (``ui_core`` Draw-list ABI 2) and handed to the patched runtime's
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

FLAG = 'NARWHAL3D_NATIVE_PAINTER'
ABI = 2
_DOUBLES = [C.c_double] * 4


def requested():
    return os.environ.get(FLAG) == '1'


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


_reported = False


def enabled():
    """True only when requested AND both native halves are present. A request that
    cannot be honoured is reported once, by name, never silently ignored."""
    global _reported
    if not requested():
        return False
    module, reason = service()
    if module is None and not _reported:
        _reported = True
        print(f'[narwhal3d] {FLAG}=1 but the native painter is unavailable ({reason}); '
              'the host painter keeps drawing the window chrome', flush=True)
    return module is not None


def window_size(window):
    return service()[0].window_size(window.as_pointer())


class _Shader:
    """Stands in for the flat-colour shader while recording: binding is the painter's."""

    def bind(self):
        pass

    def uniform_float(self, *_):
        pass


#: IMAGE flags of Draw-list ABI 2 (see native/ui_core/src/draw_list.rs).
IMAGE_TONE, IMAGE_DARK, IMAGE_UNAVAILABLE = 1, 2, 4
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


class Recorder:
    """Records one draw list. The Rust builder starts lazily, so an empty recording costs
    no native call; any invalid paint call latches in Rust and nothing is published."""

    def __init__(self, size, stage):
        self.size, self.stage, self._handle = size, stage, None
        self.shader = _Shader()
        self.gpu = SimpleNamespace(state=SimpleNamespace(
            blend_get=lambda: self._blend, blend_set=self.blend_set,
            viewport_get=lambda: (0, 0, size[0], size[1]),
            scissor_get=lambda: self._scissor_rect,
            scissor_test_set=self._scissor_test, scissor_set=self._scissor))
        self._scissor_on, self._scissor_rect, self._blend = False, (0, 0, size[0], size[1]), 'ALPHA'
        self._clip_open = False

    def _h(self):
        if self._handle is None:
            handle = C.c_uint64()
            self._check(_binding().begin(self.size[0], self.size[1], self.stage, C.byref(handle)))
            self._handle = handle.value
        return self._handle

    @staticmethod
    def _check(status):
        if status:
            raise ValueError(f'draw list rejected (status {status})')

    def rect(self, x0, y0, x1, y1, color):
        self._check(_binding().rect(self._h(), x0, y0, x1, y1, *color))

    def text(self, x, y, text, size, color, font_id=0):
        data = str(text).encode('utf-8')
        if data:
            self._check(_binding().text(self._h(), x, y, size, font_id, *color, data, len(data)))
            self.text_drawn()

    def lines(self, flat_xy, color):
        """`flat_xy` is an array('f') of x, y pairs, two vertices per segment."""
        address, length = flat_xy.buffer_info()
        if length:
            self._check(_binding().lines(self._h(), address, length // 2, *color))

    def image(self, image, x0, y0, x1, y1, flags=0, uv=(0.0, 0.0, 1.0, 1.0)):
        """A textured quad of an Image datablock, drawn like the host's TRI_FAN icon quad."""
        self._check(_binding().image(self._h(), x0, y0, x1, y1, *uv, image_id(image), flags))

    def blend_set(self, mode):
        """Record a blend change; only the two modes the chrome uses are representable."""
        if mode not in ('ALPHA', 'NONE'):
            raise ValueError(f'blend mode {mode!r} is not in Draw-list ABI 2')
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
