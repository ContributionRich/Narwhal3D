"""Read native CorelDRAW v15 curve, layer, and outline records.

The reader intentionally handles the manufacturing-vector subset directly so
Corel objects are not lost or split unpredictably by LibreOffice's SVG export.
Decoding is done only by the required Rust CDR core (``native_cdr``); this module
opens the package and maps the validated result. Unsupported CDR generations or
features raise :class:`CDRReadError` with the decoder's reason; the command layer
may then use its explicitly approximate converter fallback. A missing native core
raises ``native_cdr.CDRCoreUnavailable`` instead, which is never a fallback cue.
"""
from __future__ import annotations

import struct
import zipfile
from dataclasses import dataclass, field
from typing import Any, cast

MAX_RIFF_BYTES = 64 * 1024 * 1024
MAX_METADATA_BYTES = 4 * 1024 * 1024


class CDRReadError(ValueError):
    pass


Point2 = tuple[float, float]
Bezier = tuple[Point2, Point2, Point2, Point2]
Outline = tuple[tuple[int, int, int], float, bool]


@dataclass
class Path:
    beziers: list[Bezier]
    closed: bool = False


@dataclass
class Object:
    paths: list[Path] = field(default_factory=list)
    layer: str = "Layer 1"
    rgb: tuple[int, int, int] = (0, 0, 0)
    width_mm: float = 0.0
    hairline: bool = False


@dataclass
class Drawing:
    width_mm: float
    height_mm: float
    objects: list[Object] = field(default_factory=list)
    version: int = 0


def _u16(data: bytes, offset=0) -> int:
    return struct.unpack_from("<H", data, offset)[0]


def _u32(data: bytes, offset=0) -> int:
    return struct.unpack_from("<I", data, offset)[0]


def _drawing_from_native(value: dict[str, Any]) -> Drawing:
    objects: list[Object] = []
    for raw_object in cast(list[dict[str, Any]], value["objects"]):
        paths: list[Path] = []
        for raw_path in cast(list[dict[str, Any]], raw_object["paths"]):
            beziers: list[Bezier] = []
            for raw_bezier in cast(list[list[list[float]]], raw_path["beziers"]):
                points = [(float(point[0]), float(point[1])) for point in raw_bezier]
                beziers.append((points[0], points[1], points[2], points[3]))
            paths.append(Path(beziers, bool(raw_path["closed"])))
        raw_rgb = cast(list[int], raw_object["rgb"])
        objects.append(Object(
            paths=paths,
            layer=str(raw_object["layer"]),
            rgb=(raw_rgb[0], raw_rgb[1], raw_rgb[2]),
            width_mm=float(raw_object["width_mm"]),
            hairline=bool(raw_object["hairline"]),
        ))
    return Drawing(
        width_mm=float(value["width_mm"]),
        height_mm=float(value["height_mm"]),
        objects=objects,
        version=int(value["version"]),
    )


def read_cdr(path: str) -> Drawing:
    """Read v15 curves exactly through the required Rust CDR core."""
    metadata_info = None
    try:
        with zipfile.ZipFile(path) as archive:
            riff_info = archive.getinfo("content/riffData.cdr")
            try:
                metadata_info = archive.getinfo("metadata/metadata.xml")
            except KeyError:
                pass
            if (riff_info.file_size > MAX_RIFF_BYTES
                    or metadata_info is not None
                    and metadata_info.file_size > MAX_METADATA_BYTES):
                raise CDRReadError("CDR package member exceeds the size limit")
            riff = archive.read(riff_info)
            metadata = archive.read(metadata_info) if metadata_info is not None else b""
            if len(riff) > MAX_RIFF_BYTES or len(metadata) > MAX_METADATA_BYTES:
                raise CDRReadError("CDR package member exceeds the size limit")
    except (OSError, KeyError, zipfile.BadZipFile) as exc:
        raise CDRReadError(f"not a supported packaged CDR file: {exc}") from exc
    if (len(riff) < 22 or riff[:4] != b"RIFF" or riff[8:12] != b"CDRF"
            or _u32(riff, 4) != len(riff) - 8):
        raise CDRReadError("not a valid Corel CDRF RIFF stream")
    version = _u16(riff, 20) if riff[12:16] == b"vrsn" else 0
    if version != 1500:
        raise CDRReadError(f"native CDR reader currently supports version 15, not {version}")

    from . import native_cdr
    try:
        native = native_cdr.read_v15(riff, metadata)
    except native_cdr.NativeCDRRefusal as exc:
        raise CDRReadError(str(exc)) from exc
    return _drawing_from_native(native)
