"""Native CDR v15 vector writer targeting CorelDRAW 2015/X7.

This is a real CDR writer, not a PDF/SVG file with a ``.cdr`` suffix. The
production package and compressed/indexed RIFF ``CDRF`` stream are built entirely
by the tracked Rust core; Python only marshals strokes and writes returned bytes. The
implemented interchange subset is deliberately narrow: pages, layers, RGB
outlines, line widths, open/closed paths, and cubic Beziers.  Those are exactly
the primitives produced by :mod:`print2d` for manufacturing drawings.

MEASURED from CorelDRAW v15 files and independently decoded with libcdr 0.1.9.
CorelDRAW's 2015/X7 help says X7 reads CDR versions 7 through 17, so v15 is
used as the broad-compatible native stream rather than merely relabeling a file:
coordinates are signed 32-bit values in 1/254000 inch (10,000 units/mm), path
node types are move=0x00, line=0x40, cubic-control=0xc0, cubic-end=0x80, and the
closed flag is 0x08.  libcdr's public parser is the second source for the RIFF,
``loda``, ``outl``, and color record layouts.
"""
from __future__ import annotations

from collections.abc import Iterable
from typing import Protocol

CDR_VERSION = 1500
MIMETYPE = "application/x-vnd.corel.draw.document+zip"
UNITS_PER_MM = 10_000
# CorelDRAW v15 stores Hairline as 762 coordinate units, exactly
# 0.003 inch / 0.0762 mm.
HAIRLINE_MM = 0.0762

Point2 = tuple[float, float]
Bezier = tuple[Point2, Point2, Point2, Point2]
RGB = tuple[float, float, float]


class StrokeLike(Protocol):
    beziers: tuple[Bezier, ...]
    closed: bool
    rgb: RGB
    width_mm: float
    layer: str


def write_cdr(path: str, strokes: Iterable[StrokeLike], page_w_mm: float,
              page_h_mm: float, title: str = "", hairline: bool = False) -> int:
    """Write a compressed native CDR v15 package for CorelDRAW 2015.

    ``hairline=True`` stores every outline at Corel's native 0.003-inch
    Hairline width, irrespective of the document print width.
    """
    strokes = [stroke for stroke in strokes if stroke.beziers]
    if page_w_mm <= 0 or page_h_mm <= 0:
        raise ValueError("CDR page dimensions must be positive")
    if not strokes:
        raise ValueError("a CDR drawing needs at least one non-empty stroke")
    if any(1 + 3 * len(stroke.beziers) > 0xFFFF for stroke in strokes):
        raise ValueError("one CDR curve exceeds the v15 limit of 65535 path nodes")

    from . import native_cdr

    package = native_cdr.package_v15(
        strokes, page_w_mm, page_h_mm, title=title, hairline=hairline)
    if package is None:
        raise RuntimeError(
            "native CorelDRAW v15 package writer is unavailable; refusing to emit "
            "the legacy RIFF subset that real CorelDRAW cannot open")
    with open(path, "wb") as stream:
        stream.write(package)
    return len(package)
