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

import array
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


_LIBRARY_NAME = ("narwhal_pure_core.dll" if sys.platform == "win32" else
                 "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
                 "libnarwhal_pure_core.so")
_PACKAGED_LIBRARY = str(Path(__file__).resolve().parent / "native" / _LIBRARY_NAME)
_BIND_LOCK = threading.Lock()
_BINDING_CACHE = None
_NATIVE_CALLS = 0


class NativePictureError(RuntimeError):
    """Required Picture native library (metadata or frame) is missing, stale, or invalid."""


def _binding():
    """The ONE pure-core binding for Picture: header metadata and frame exports.

    Loaded from the explicit ``NARWHAL_PURE_CORE`` path (an empty value is refused) or the
    adjacent packaged library; cached per source. No Python fallback math."""
    global _BINDING_CACHE
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    key = ("env", explicit) if explicit is not None else ("packaged", None)
    cached = _BINDING_CACHE
    if cached is not None and cached[0] == key:
        return cached[1]
    with _BIND_LOCK:
        cached = _BINDING_CACHE
        if cached is not None and cached[0] == key:
            return cached[1]
        if key[0] == "env":
            if not explicit:
                raise NativePictureError("NARWHAL_PURE_CORE is empty")
            path = str(Path(explicit).expanduser())
        else:
            path = _PACKAGED_LIBRARY
        try:
            lib = ctypes.CDLL(path)
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativePictureError("Picture native ABI version mismatch")
            dp = ctypes.POINTER(ctypes.c_double)
            sz = ctypes.c_size_t
            specs = {
                "picture_info": ([ctypes.c_char_p, sz, ctypes.POINTER(_PictureInfo)],
                                 "narwhal_pure_core_picture_info"),
                "corners": ([dp, sz, dp, sz], "narwhal_pure_core_picture_corners_v1"),
                "uv_of": ([dp, sz, dp, sz, dp, sz], "narwhal_pure_core_picture_uv_of_v1"),
                "transform_frame": ([dp, sz, dp, sz, dp, sz],
                                    "narwhal_pure_core_picture_transform_frame_v1"),
                "fit_size": ([ctypes.c_double, ctypes.c_double, ctypes.c_double, dp, sz],
                             "narwhal_pure_core_picture_fit_size_v1"),
                "around_curve_frame": (
                    [dp, sz, dp, sz, dp, sz, ctypes.c_double, dp, sz, ctypes.c_uint8, dp, sz],
                    "narwhal_pure_core_picture_around_curve_frame_v1",
                ),
            }
            fns = {"_lib": lib}
            for name, (argtypes, symbol) in specs.items():
                fn = getattr(lib, symbol)
                fn.argtypes, fn.restype = argtypes, ctypes.c_int32
                fns[name] = fn
        except (OSError, AttributeError) as exc:
            raise NativePictureError(
                f"required Picture native library missing or stale: {path}: {exc}") from exc
        _BINDING_CACHE = (key, fns)
        return fns


def read_image_info(path):
    """`ImageInfo` for the image at `path`. Raises ValueError, naming the problem, for an
    unreadable file or a format other than PNG / JPEG."""
    try:
        with open(path, "rb") as fh:
            data = fh.read(_MAX_HEADER_BYTES)
    except OSError as e:
        raise ValueError(f"cannot read {path!r}: {e.strerror or e}") from e
    fn = _binding()["picture_info"]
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
# the frame (native pure_core C ABI adapter; no Python arithmetic fallback)
# ---------------------------------------------------------------------------

def _vec3(value, label):
    if isinstance(value, (str, bytes)):
        raise ValueError(f"Picture: {label} must be a numeric 3-D vector")
    try:
        items = tuple(value)
        if len(items) != 3:
            raise ValueError(f"Picture: {label} must be a numeric 3-D vector")
        return tuple(float(c) for c in items)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"Picture: {label} must be a numeric 3-D vector") from exc


def _frame_buf(frame):
    try:
        values = [c for key in ("origin", "u", "v") for c in _vec3(frame[key], key)]
    except (KeyError, TypeError) as exc:
        raise ValueError("Picture: frame must contain origin, u, and v vectors") from exc
    buf = array.array("d", values)
    return buf, (ctypes.c_double * 9).from_buffer(buf)


def _rows_buf(rows):
    if isinstance(rows, (str, bytes)):
        raise ValueError("Picture: transform matrix must be 4x4 numeric rows")
    try:
        row_seq = tuple(rows)
        if len(row_seq) != 4:
            raise ValueError("Picture: transform matrix must be 4x4 numeric rows")
        flat = []
        for row in row_seq:
            if isinstance(row, (str, bytes)):
                raise ValueError("Picture: transform matrix must be 4x4 numeric rows")
            cols = tuple(row)
            if len(cols) != 4:
                raise ValueError("Picture: transform matrix must be 4x4 numeric rows")
            flat.extend(float(c) for c in cols)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError("Picture: transform matrix must be 4x4 numeric rows") from exc
    buf = array.array("d", flat)
    return buf, (ctypes.c_double * 16).from_buffer(buf)


def _call_out(fn, *args, out_len):
    global _NATIVE_CALLS
    out = array.array("d", [0.0]) * out_len
    try:
        rc = fn(*args, (ctypes.c_double * out_len).from_buffer(out), out_len)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativePictureError(f"Picture native ABI call failed: {exc}") from exc
    if rc == -2:
        raise ValueError("Picture: non-finite or invalid frame/sizing input")
    if rc != 0:
        raise NativePictureError(f"Picture native protocol failure ({rc})")
    if any(not math.isfinite(x) for x in out):
        raise NativePictureError("Picture native returned non-finite output")
    _NATIVE_CALLS += 1
    return out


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
    fn = _binding()["corners"]
    keep_f, f_ptr = _frame_buf(frame)
    out = _call_out(fn, f_ptr, 9, out_len=12)
    return [(out[0], out[1], out[2]), (out[3], out[4], out[5]),
            (out[6], out[7], out[8]), (out[9], out[10], out[11])]


def uv_of(frame, p):
    """The texture coordinate of world point `p`: (0,0) at the origin, (1,1) at the far
    corner, solved against u and v (exact even if a shear made them non-orthogonal)."""
    fn = _binding()["uv_of"]
    keep_f, f_ptr = _frame_buf(frame)
    p_buf = array.array("d", _vec3(p, "point"))
    p_ptr = (ctypes.c_double * 3).from_buffer(p_buf)
    out = _call_out(fn, f_ptr, 9, p_ptr, 3, out_len=2)
    return out[0], out[1]


def transform_frame(frame, rows):
    """`frame` moved by the 4x4 row-major matrix `rows`: the origin as a point, u and v
    as vectors (the linear part only), so a scale or rotation stays registered."""
    fn = _binding()["transform_frame"]
    keep_f, f_ptr = _frame_buf(frame)
    keep_r, r_ptr = _rows_buf(rows)
    res = _call_out(fn, f_ptr, 9, r_ptr, 16, out_len=9)
    out = dict(frame)
    out["origin"] = [res[0], res[1], res[2]]
    out["u"] = [res[3], res[4], res[5]]
    out["v"] = [res[6], res[7], res[8]]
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
    fn = _binding()["fit_size"]
    try:
        a, u, v = float(aspect), float(du), float(dv)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError("Picture: aspect, du, and dv must be real numbers") from exc
    out = _call_out(fn, a, u, v, out_len=4)
    if out[0] < 0.0 or out[1] < 0.0 or out[2] not in (-1.0, 1.0) or out[3] not in (-1.0, 1.0):
        raise NativePictureError("Picture native returned invalid fit_size output")
    return out[0], out[1], out[2], out[3]


def around_curve_frame(point, tangent, up_hint, aspect, size_or_corner, is_corner_pick=False):
    """``(origin, u, v)`` of a Picture plane perpendicular to a curve tangent.

    OURS (#71): delegates perpendicular curve-frame stabilization, aspect-locked sizing,
    and corner placement to ``narwhal_pure_core_picture_around_curve_frame_v1`` (no Python
    fallback math).
    """
    fn = _binding()["around_curve_frame"]
    p_buf = array.array("d", _vec3(point, "point"))
    t_buf = array.array("d", _vec3(tangent, "tangent"))
    u_buf = array.array("d", _vec3(up_hint, "up_hint"))
    try:
        a = float(aspect)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError("Picture: aspect must be a real number") from exc
    if is_corner_pick:
        s_vec = _vec3(size_or_corner, "corner")
    elif isinstance(size_or_corner, (int, float)) and not isinstance(size_or_corner, bool):
        s_vec = (float(size_or_corner), 0.0, 0.0)
    else:
        s_vec = _vec3(size_or_corner, "size")
    s_buf = array.array("d", s_vec)
    c3 = ctypes.c_double * 3
    res = _call_out(
        fn,
        c3.from_buffer(p_buf), 3,
        c3.from_buffer(t_buf), 3,
        c3.from_buffer(u_buf), 3,
        a,
        c3.from_buffer(s_buf), 3,
        1 if is_corner_pick else 0,
        out_len=9,
    )
    return (
        (res[0], res[1], res[2]),
        (res[3], res[4], res[5]),
        (res[6], res[7], res[8]),
    )


def print_size(info, model_unit, convert):
    """`1to1`: ``(width, height)`` in `model_unit`, via `convert(value, from, to)`."""
    wi, hi = info.print_size_inches()
    return convert(wi, "Inches", model_unit), convert(hi, "Inches", model_unit)


def material_name(image_path):
    """MEASURED: "The image file name becomes the material name."."""
    return os.path.basename(str(image_path))
