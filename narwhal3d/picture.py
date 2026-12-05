"""`Picture` -- an image on an exact planar surface. Pure: no bpy, no rhino3dm.

MEASURED (commands/picture.htm): "draws a rectangular planar surface with the specified
image assigned to its material ... The defining rectangle retains the same aspect
(length to width) ratio as the image." / "1to1 ... The plane size will be the print size
of the bitmap image calculated from the resolution (dots-per-inch) and the pixel
dimension." / "A Picture material will be created ... The image file name becomes the
material name." / "When a Picture plane is split and shrunk, a new material will be added
for each new Picture plane. The goal is to make the texture display consistent."

What lives here:

* the IMAGE HEADER reader -- PNG (IHDR size, pHYs density) and JPEG (SOFn size, JFIF APP0
  density). Other formats are refused BY NAME; nothing is decoded, only headers read.
* the FRAME -- where the image sits in space: ``origin`` (the image's lower-left corner),
  ``u`` (the vector spanning its full WIDTH) and ``v`` (its full HEIGHT). It is stored on
  the geometry as a JSON user string, so the texture stays registered to the ORIGINAL
  rectangle after any trim or split (a piece is not re-normalised to 0..1), and it moves
  with the geometry (`bridge.transform_geometry` maps origin, u and v).
* the aspect-locked SIZING of the rectangle from the picked points.
"""
from __future__ import annotations

import ctypes
import json
import math
import os
from pathlib import Path
import sys
import threading

#: the user-string key the frame is stored under (geometry user strings survive save,
#: reload and Duplicate)
KEY = "Narwhal3D:Picture"

#: The density assumed when an image declares none. The help gives no default;
#: 72 dpi is the conventional screen density. `ImageInfo.dpi_declared` says whether the
#: file stated one, and the command reports it when it had to assume.
DEFAULT_DPI = 72.0

SUPPORTED = ("PNG", "JPEG")

#: the file-dialog filter (`filedialog.ask_open_path(..., filters)` shape)
FILTERS = (("Images and PDF (PNG, JPEG, PDF)", "*.png *.jpg *.jpeg *.pdf *.PDF"),)


class ImageInfo:
    __slots__ = ("format", "width", "height", "dpi_x", "dpi_y", "dpi_declared", "page_inches")

    def __init__(self, fmt, width, height, dpi_x=None, dpi_y=None):
        self.page_inches = None
        self.format = fmt
        self.width = int(width)
        self.height = int(height)
        self.dpi_declared = bool(dpi_x and dpi_y)
        self.dpi_x = float(dpi_x) if dpi_x else DEFAULT_DPI
        self.dpi_y = float(dpi_y) if dpi_y else DEFAULT_DPI

    @property
    def aspect(self):
        """width / height."""
        return (self.page_inches[0] / self.page_inches[1] if self.page_inches
                else self.width / self.height)

    def print_size_inches(self):
        """``(width, height)`` in inches -- `1to1`'s pixel dimension / dpi."""
        return self.page_inches or (self.width / self.dpi_x, self.height / self.dpi_y)

    def __repr__(self):  # pragma: no cover - debugging aid
        return (f"ImageInfo({self.format} {self.width}x{self.height} "
                f"{self.dpi_x:g}x{self.dpi_y:g}dpi)")


_MAX_HEADER_BYTES = 1 << 20
_UNSUPPORTED_FORMATS = {11: "GIF", 12: "BMP", 13: "TIFF", 14: "WEBP"}
_BINDING_LOCK = threading.Lock()
_BINDING = None


class _PictureInfo(ctypes.Structure):
    _fields_ = [
        ("format", ctypes.c_uint32),
        ("width", ctypes.c_uint32),
        ("height", ctypes.c_uint32),
        ("dpi_declared", ctypes.c_uint8),
        ("pad", ctypes.c_uint8 * 3),
        ("dpi_x", ctypes.c_double),
        ("dpi_y", ctypes.c_double),
    ]


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so"


def _picture_info_binding():
    global _BINDING
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    key = explicit or "<packaged>"
    cached = _BINDING
    if cached is not None and cached[0] == key:
        return cached[2]
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / _library_name()
    with _BINDING_LOCK:
        cached = _BINDING
        if cached is not None and cached[0] == key:
            return cached[2]
        try:
            lib = ctypes.CDLL(str(path))
            abi = lib.narwhal_pure_core_abi_version
            abi.argtypes, abi.restype = [], ctypes.c_uint32
            if abi() != 1:
                raise RuntimeError("Picture native metadata requires pure-core ABI version 1")
            fn = lib.narwhal_pure_core_picture_info
            fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.POINTER(_PictureInfo)]
            fn.restype = ctypes.c_int32
        except (OSError, AttributeError, ctypes.ArgumentError) as exc:
            raise RuntimeError(
                f"Picture metadata requires native export narwhal_pure_core_picture_info: {path}: {exc}"
            ) from exc
        _BINDING = (key, lib, fn)
        return fn


def read_image_info(path):
    """`ImageInfo` for the image at `path`. Raises ValueError, naming the problem, for an
    unreadable file or a format other than PNG / JPEG."""
    try:
        with open(path, "rb") as fh:
            data = fh.read(_MAX_HEADER_BYTES)
    except OSError as e:
        raise ValueError(f"cannot read {path!r}: {e.strerror or e}") from e
    fn = _picture_info_binding()
    out = _PictureInfo()
    try:
        rc = fn(data, len(data), ctypes.byref(out))
    except (OSError, ctypes.ArgumentError, TypeError, ValueError) as exc:
        raise RuntimeError(f"Picture native metadata ABI call failed: {exc}") from exc
    if rc == 0:
        fmt = {1: "PNG", 2: "JPEG"}.get(out.format)
        if (fmt is None or out.width == 0 or out.height == 0
                or out.dpi_declared not in (0, 1)
                or tuple(out.pad) != (0, 0, 0)
                or not (math.isfinite(out.dpi_x) and out.dpi_x > 0.0)
                or not (math.isfinite(out.dpi_y) and out.dpi_y > 0.0)):
            raise RuntimeError("Picture native metadata parser returned invalid output")
        if out.dpi_declared:
            return ImageInfo(fmt, out.width, out.height, out.dpi_x, out.dpi_y)
        return ImageInfo(fmt, out.width, out.height)
    if rc == 1:
        raise ValueError(f"{path!r} is not a valid PNG (no IHDR)")
    if rc == 2:
        raise ValueError(f"{path!r} is not a valid JPEG (no frame header)")
    if rc == 10 or rc in _UNSUPPORTED_FORMATS:
        name = _UNSUPPORTED_FORMATS.get(rc) or (os.path.splitext(path)[1].lstrip(".").upper() or "this")
        raise ValueError(f"{name} images are not supported yet -- Picture reads "
                         f"{' and '.join(SUPPORTED)}")
    raise RuntimeError(f"Picture native metadata parser failed ({rc})")


def prepare_image(path):
    """Return (persistent image, info, notice); only PDF invokes native rendering.

    OURS: PDF page 1 at <=144dpi/4096px, explicitly announced; never vector import.
    Python only bridges file-dialog/SDK metadata to the Rust rasterization policy.
    """
    from pathlib import Path

    if Path(path).suffix.lower() != ".pdf":
        return path, read_image_info(path), None
    from . import converter_process, runtime_tools

    if not converter_process._supervisor():
        raise ValueError("PDF Picture needs the native converter supervisor")
    root = Path(__file__).resolve().parents[1]
    key = f"{runtime_tools.platform_name()}-{runtime_tools.arch_name()}"
    helper = next((path for path in (
        root / "runtime" / key / "bin" / "narwhal-picture-pdf",
        root / "native" / "picture_pdf" / "target" / "release" / "narwhal-picture-pdf",
    ) if path.is_file()), None)
    if helper is None:
        raise ValueError("PDF Picture rasterizer is not installed for this platform yet")
    # Persistent user DATA, not the temporary directory or an evictable render cache.
    data = Path(os.environ.get("XDG_DATA_HOME", str(Path.home() / ".local/share")))
    cache = data / "narwhal3d" / "picture-assets" / "pdf"
    result = converter_process.run([str(helper), path, str(cache)], timeout=20,
                                   memory_mib=512, max_output=8192)
    if result.returncode or result.error or result.timed_out:
        raise ValueError("PDF Picture: " + (result.error or result.stderr.strip() or
                                          "rasterization refused"))
    try:
        packet = json.loads(result.stdout)
        image = Path(packet["image"])
        if (image.parent.resolve() != cache.resolve() or image.suffix != ".png"
                or packet["page"] != 1 or not 1 <= packet["pages"] <= 10000):
            raise ValueError("invalid native PDF raster result")
        info = read_image_info(str(image))
        if not (0 < info.width <= 4096 and 0 < info.height <= 4096):
            raise ValueError("native PDF raster exceeds pixel limit")
        import math
        inches = (float(packet["width_inches"]), float(packet["height_inches"]))
        if not all(math.isfinite(v) and 0 < v <= 200 for v in inches):
            raise ValueError("invalid native PDF page dimensions")
        info.page_inches = inches
        info.format = "PDF"
        info.dpi_declared = True
        notice = (f"PDF: using page 1 of {packet['pages']} as a raster reference picture"
                  + (f"; {packet['pages'] - 1} other page(s) not imported"
                     if packet['pages'] > 1 else ""))
        return str(image), info, notice
    except (KeyError, TypeError, ValueError, OSError) as exc:
        raise ValueError(f"invalid PDF Picture raster result: {exc}") from exc



# ---------------------------------------------------------------------------
# the frame
# ---------------------------------------------------------------------------

def _add(a, b):
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _scale(a, s):
    return (a[0] * s, a[1] * s, a[2] * s)


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def make_frame(image, origin, u, v):
    """The frame dict: the image path and where its rectangle lies."""
    return {"image": str(image), "origin": [float(c) for c in origin],
            "u": [float(c) for c in u], "v": [float(c) for c in v]}


def frame_to_json(frame):
    return json.dumps(frame, sort_keys=True)


def frame_from_json(text):
    """The frame dict, or None for an absent / unreadable string."""
    if not text:
        return None
    try:
        f = json.loads(text)
        if all(k in f for k in ("image", "origin", "u", "v")):
            return f
    except (TypeError, ValueError):
        pass
    return None


def corners(frame):
    """The four corners, counterclockwise from the origin (lower-left)."""
    o, u, v = (tuple(frame[k]) for k in ("origin", "u", "v"))
    return [o, _add(o, u), _add(_add(o, u), v), _add(o, v)]


def uv_of(frame, p):
    """The texture coordinate of world point `p`: (0,0) at the origin, (1,1) at the far
    corner, solved against u and v (exact even if a shear made them non-orthogonal)."""
    o, u, v = (tuple(frame[k]) for k in ("origin", "u", "v"))
    d = _sub(p, o)
    uu, vv, uv = _dot(u, u), _dot(v, v), _dot(u, v)
    det = uu * vv - uv * uv
    if abs(det) <= 1e-300:
        return 0.0, 0.0
    du, dv = _dot(d, u), _dot(d, v)
    return (du * vv - dv * uv) / det, (dv * uu - du * uv) / det


def transform_frame(frame, rows):
    """`frame` moved by the 4x4 row-major matrix `rows`: the origin as a point, u and v
    as vectors (the linear part only), so a scale or rotation stays registered."""
    def point(p):
        return tuple(rows[r][0] * p[0] + rows[r][1] * p[1] + rows[r][2] * p[2] + rows[r][3]
                     for r in range(3))

    def vector(p):
        return tuple(rows[r][0] * p[0] + rows[r][1] * p[1] + rows[r][2] * p[2]
                     for r in range(3))

    out = dict(frame)
    out["origin"] = list(point(frame["origin"]))
    out["u"] = list(vector(frame["u"]))
    out["v"] = list(vector(frame["v"]))
    return out


# ---------------------------------------------------------------------------
# sizing: the rectangle keeps the image's aspect
# ---------------------------------------------------------------------------

def fit_size(aspect, du, dv):
    """``(width, height, sign_u, sign_v)`` of the aspect-locked rectangle that reaches a
    corner picked at plane offsets (du, dv) from the first corner.

    OURS (the help says only that the aspect is kept): the rectangle is scaled until it
    reaches the pick in the direction that needs MORE -- so the picked corner always lies
    on the rectangle's boundary, and a pick straight along x (dv = 0) gives width |du|.
    The signs say which quadrant the rectangle grows into (+ when an offset is 0).
    """
    width = max(abs(du), abs(dv) * aspect)
    return width, width / aspect, (-1.0 if du < 0 else 1.0), (-1.0 if dv < 0 else 1.0)


def print_size(info, model_unit, convert):
    """`1to1`: ``(width, height)`` in `model_unit`, via `convert(value, from, to)`."""
    wi, hi = info.print_size_inches()
    return convert(wi, "Inches", model_unit), convert(hi, "Inches", model_unit)


def material_name(image_path):
    """MEASURED: "The image file name becomes the material name."."""
    return os.path.basename(str(image_path))
