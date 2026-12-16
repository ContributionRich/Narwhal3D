"""Portable Narwhal3D document-fragment clipboard encoding.

The clipboard text envelope (prefix, version gate, base64, streaming-bounded zlib,
JSON schema, and layer-cycle validation) is owned by native Rust (`narwhal_application_core`
clipboard_envelope ABI1). This module keeps only rhino3dm CommonObject archive encode/decode,
ObjectAttributes reconstruction, and the thin fail-closed ctypes adapter.
"""
from __future__ import annotations

import ctypes
import json
import os
import platform
import sys
from dataclasses import dataclass
from pathlib import Path

import rhino3dm as r3


FORMAT = "narwhal3d-document-fragment"
VERSION = 1
PREFIX = "application/x-narwhal3d-document-fragment;version=1+zlib+base64,"
MAX_UNCOMPRESSED_BYTES = 256 * 1024 * 1024

_ROOT = Path(__file__).resolve().parents[1]
_ENV_PATH = "NARWHAL_APPLICATION_CORE"
_ABI_VERSION = 1
_MIN_CAPACITY = 16384
_MAX_OUTPUT_BYTES = 512 * 1024 * 1024
_ByteP = ctypes.POINTER(ctypes.c_ubyte)

_ATTRIBUTE_FIELDS = (
    "Name",
    "LayerIndex",
    "Visible",
    "ObjectColor",
    "ColorSource",
    "Mode",
    "MaterialIndex",
    "MaterialSource",
)
_ENUMS = {
    "ObjectColorSource": r3.ObjectColorSource,
    "ObjectMode": r3.ObjectMode,
    "ObjectMaterialSource": r3.ObjectMaterialSource,
}
_process_text = None


class ClipboardFormatError(ValueError):
    """The clipboard does not contain a valid Narwhal3D document fragment."""


class ClipboardNativeUnavailable(RuntimeError):
    """The native application-core library is missing, unloadable, or lacks clipboard ABI1."""


@dataclass
class DecodedObject:
    geometry: object
    attributes: r3.ObjectAttributes
    layer_key: str
    material_key: str | None
    group_keys: tuple[str, ...]


@dataclass
class DecodedLayer:
    layer: r3.Layer
    parent_key: str | None
    material_key: str | None


@dataclass
class DecodedFragment:
    objects: tuple[DecodedObject, ...]
    layers: dict[str, DecodedLayer]
    materials: dict[str, r3.Material]
    groups: dict[str, r3.Group]


def remember_process_text(text: str) -> None:
    """Remember a successful clipboard write for sessions without a system clipboard."""
    global _process_text
    _process_text = str(text)


def process_text() -> str | None:
    """Return the last successfully written in-process fragment, if any."""
    return _process_text


def _library_name() -> str:
    return "narwhal_application_core.dll" if sys.platform == "win32" else "libnarwhal_application_core.so"


def _platform_tag() -> str:
    system = "windows" if sys.platform == "win32" else sys.platform
    machine = {"amd64": "x86_64", "aarch64": "arm64"}.get(platform.machine().lower(), platform.machine().lower())
    return f"{system}-{machine}"


def _load_native():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is not None:
        if not explicit:
            raise ClipboardNativeUnavailable("empty NARWHAL_APPLICATION_CORE path")
        candidates = (Path(explicit).expanduser(),)
    else:
        name = _library_name()
        candidates = (
            _ROOT / "narwhal3d" / "native" / name,
            _ROOT / "artifacts" / "application-core" / _platform_tag() / name,
        )
    for path in candidates:
        if explicit is None and not path.exists():
            continue
        try:
            library = ctypes.CDLL(str(path.resolve()))
            abi = library.narwhal_clipboard_envelope_abi
            abi.argtypes = []
            abi.restype = ctypes.c_uint32
            if abi() != _ABI_VERSION:
                raise ClipboardNativeUnavailable(f"clipboard envelope ABI must be {_ABI_VERSION}")
            call = library.narwhal_clipboard_envelope_json
            call.argtypes = [_ByteP, ctypes.c_size_t, _ByteP, ctypes.c_size_t]
            call.restype = ctypes.c_ssize_t
            return call
        except ClipboardNativeUnavailable:
            raise
        except (AttributeError, OSError, TypeError, ctypes.ArgumentError) as exc:
            raise ClipboardNativeUnavailable(f"cannot load clipboard envelope ABI1 from {path}: {exc}") from exc
    raise ClipboardNativeUnavailable("application-core library with clipboard envelope ABI1 is not installed")


def _call_native(request: dict) -> dict:
    call = _load_native()
    raw = json.dumps(request, separators=(",", ":")).encode("utf-8")
    in_buf = (ctypes.c_ubyte * len(raw)).from_buffer_copy(raw)
    capacity = min(max(_MIN_CAPACITY, len(raw) * 2), _MAX_OUTPUT_BYTES)
    for _ in range(2):
        out_buf = (ctypes.c_ubyte * capacity)()
        written = call(in_buf, len(raw), out_buf, capacity)
        if written < 0:
            raise ClipboardFormatError("native clipboard envelope call failed")
        if written <= capacity:
            reply = json.loads(bytes(out_buf[:written]).decode("utf-8"))
            if reply.get("status") != "ok":
                raise ClipboardFormatError(
                    reply.get("message") or reply.get("code") or "malformed Narwhal3D document fragment"
                )
            return reply
        if written > _MAX_OUTPUT_BYTES:
            raise ClipboardFormatError("clipboard document fragment is too large")
        capacity = int(written)
    raise ClipboardFormatError("native clipboard envelope reply did not stabilize")


def encode_envelope(objects: list, layers: dict, materials: dict, groups: dict) -> str:
    """Validate and encode a fragment payload through the native Rust envelope ABI."""
    reply = _call_native({
        "op": "encode",
        "objects": objects,
        "layers": layers,
        "materials": materials,
        "groups": groups,
    })
    return str(reply["text"])


def decode_envelope(text: str, *, max_uncompressed_bytes: int | None = None) -> dict:
    """Validate and decode a clipboard text envelope through the native Rust ABI."""
    if not isinstance(text, str):
        raise ClipboardFormatError("clipboard content is not text")
    req = {"op": "decode", "text": text}
    if max_uncompressed_bytes is not None:
        req["max_uncompressed_bytes"] = int(max_uncompressed_bytes)
    return _call_native(req)["document"]


def _json_value(value):
    enum_name = type(value).__name__
    if enum_name in _ENUMS and hasattr(value, "value"):
        return {"enum": enum_name, "value": int(value.value)}
    if isinstance(value, (tuple, list)):
        return list(value)
    if isinstance(value, (str, int, float, bool)) or value is None:
        return value
    raise ClipboardFormatError(
        f"unsupported object attribute value {type(value).__name__}"
    )


def _attribute_record(attributes) -> dict:
    fields = {}
    for name in _ATTRIBUTE_FIELDS:
        try:
            fields[name] = _json_value(getattr(attributes, name))
        except ClipboardFormatError:
            raise
        except Exception as exc:  # noqa: BLE001
            raise ClipboardFormatError(f"could not read object attribute {name}: {exc}") from exc
    try:
        user_strings = [[str(key), str(value)]
                        for key, value in (attributes.GetUserStrings2() or [])]
    except Exception as exc:  # noqa: BLE001
        raise ClipboardFormatError(f"could not read object user text: {exc}") from exc
    return {"fields": fields, "user_strings": user_strings}


def _decode_attributes(record) -> r3.ObjectAttributes:
    attributes = r3.ObjectAttributes()
    fields = record["fields"]
    for name in _ATTRIBUTE_FIELDS:
        value = fields[name]
        if isinstance(value, dict) and "enum" in value:
            try:
                value = _ENUMS[value["enum"]](int(value["value"]))
            except (KeyError, TypeError, ValueError) as exc:
                raise ClipboardFormatError(f"invalid {name} enum value") from exc
        elif name == "ObjectColor":
            value = tuple(int(component) for component in value)
        try:
            setattr(attributes, name, value)
        except Exception as exc:  # noqa: BLE001
            raise ClipboardFormatError(f"could not restore object attribute {name}: {exc}") from exc
    for row in record.get("user_strings", []):
        if not attributes.SetUserString(str(row[0]), str(row[1])):
            raise ClipboardFormatError(f"could not restore object user text {row[0]!r}")
    return attributes


def _common_record(value, expected_type, label: str) -> dict:
    try:
        record = value.Encode()
        # This also proves every nested value is JSON-safe before the clipboard can change.
        record = json.loads(json.dumps(record, separators=(",", ":")))
        decoded = r3.CommonObject.Decode(record)
    except Exception as exc:  # noqa: BLE001
        raise ClipboardFormatError(f"could not encode {label}: {exc}") from exc
    if not isinstance(decoded, expected_type):
        raise ClipboardFormatError(
            f"could not encode {label}: decoded as {type(decoded).__name__}"
        )
    return record


def _decode_common(record, expected_type, label: str):
    try:
        value = r3.CommonObject.Decode(record)
    except Exception as exc:  # noqa: BLE001
        raise ClipboardFormatError(f"could not decode {label}: {exc}") from exc
    if not isinstance(value, expected_type):
        raise ClipboardFormatError(
            f"could not decode {label}: got {type(value).__name__}"
        )
    return value


def encode_fragment(file, objects) -> str:
    """Encode selected File3dm objects atomically as one portable text fragment."""
    selected = list(objects or ())
    if not selected:
        raise ClipboardFormatError("no document objects are selected")

    layers = {}
    materials = {}
    groups = {}

    def capture_material(index: int) -> str | None:
        if not 0 <= index < len(file.Materials):
            return None
        key = f"material:{index}"
        if key not in materials:
            materials[key] = _common_record(file.Materials[index], r3.Material, key)
        return key

    def capture_layer(index: int) -> str:
        if not 0 <= index < len(file.Layers):
            raise ClipboardFormatError(f"object refers to missing layer index {index}")
        key = f"layer:{index}"
        if key in layers:
            return key
        layer = file.Layers[index]
        parent_key = None
        try:
            parent_id = str(layer.ParentLayerId)
        except Exception:  # noqa: BLE001
            parent_id = "00000000-0000-0000-0000-000000000000"
        if parent_id != "00000000-0000-0000-0000-000000000000":
            for parent_index in range(len(file.Layers)):
                if str(file.Layers[parent_index].Id) == parent_id:
                    parent_key = capture_layer(parent_index)
                    break
        try:
            material_key = capture_material(int(layer.RenderMaterialIndex))
        except Exception:  # noqa: BLE001
            material_key = None
        layers[key] = {
            "archive": _common_record(layer, r3.Layer, key),
            "parent": parent_key,
            "material": material_key,
        }
        return key

    def capture_group(index: int) -> str:
        if not 0 <= index < len(file.Groups):
            raise ClipboardFormatError(f"object refers to missing group index {index}")
        key = f"group:{index}"
        if key not in groups:
            groups[key] = _common_record(file.Groups.FindIndex(index), r3.Group, key)
        return key

    rows = []
    from . import kernel

    seen_ids = set()
    for number, fobj in enumerate(selected):
        try:
            attributes = fobj.Attributes
            geometry = fobj.Geometry
            if kernel.recipe_ref_sha(geometry) is not None:
                # The clipboard may be read by another process: carry exact bytes.
                geometry = geometry.Duplicate()
                kernel.embed_recipe(geometry)
            source_id = str(attributes.Id)
        except Exception as exc:  # noqa: BLE001
            raise ClipboardFormatError(f"selected object {number + 1} is unreadable: {exc}") from exc
        if source_id in seen_ids:
            continue
        seen_ids.add(source_id)
        layer_key = capture_layer(int(attributes.LayerIndex))
        material_key = None
        try:
            if attributes.MaterialSource == r3.ObjectMaterialSource.MaterialFromObject:
                material_key = capture_material(int(attributes.MaterialIndex))
        except Exception as exc:  # noqa: BLE001
            raise ClipboardFormatError(f"could not read material for object {source_id}: {exc}") from exc
        try:
            group_keys = [capture_group(int(index))
                          for index in (attributes.GetGroupList2() or [])]
        except ClipboardFormatError:
            raise
        except Exception as exc:  # noqa: BLE001
            raise ClipboardFormatError(f"could not read groups for object {source_id}: {exc}") from exc
        rows.append({
            "source_id": source_id,
            "geometry": _common_record(geometry, r3.GeometryBase, f"object {source_id} geometry"),
            "attributes": _attribute_record(attributes),
            "layer": layer_key,
            "material": material_key,
            "groups": group_keys,
        })

    return encode_envelope(rows, layers, materials, groups)


def decode_fragment(text: str) -> DecodedFragment:
    """Strictly decode and validate a fragment without mutating a document."""
    document = decode_envelope(text)
    materials = {
        str(key): _decode_common(record, r3.Material, str(key))
        for key, record in document["materials"].items()
    }
    groups = {
        str(key): _decode_common(record, r3.Group, str(key))
        for key, record in document["groups"].items()
    }
    layers = {
        str(key): DecodedLayer(
            _decode_common(record["archive"], r3.Layer, str(key)),
            str(record["parent"]) if record.get("parent") is not None else None,
            str(record["material"]) if record.get("material") is not None else None,
        )
        for key, record in document["layers"].items()
    }
    objects = tuple(
        DecodedObject(
            _decode_common(record["geometry"], r3.GeometryBase,
                           f"object {number + 1} geometry"),
            _decode_attributes(record["attributes"]),
            str(record["layer"]),
            str(record["material"]) if record.get("material") is not None else None,
            tuple(str(key) for key in record.get("groups", [])),
        )
        for number, record in enumerate(document["objects"])
    )
    return DecodedFragment(objects, layers, materials, groups)
