#!/usr/bin/env python3
"""Direct ABI, routing and required-library tests for the Rust CDR v15 codec."""
from __future__ import annotations

import ctypes
import hashlib
import importlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import types
import zipfile

ROOT = Path(__file__).resolve().parents[1]
crate = ROOT / "native" / "cdr_core"
rust_tests = subprocess.run(
    ["cargo", "+1.95.0", "test", "--locked", "--offline"],
    cwd=crate, text=True, capture_output=True,
)
build = subprocess.run(
    ["cargo", "+1.95.0", "build", "--release", "--locked", "--offline"],
    cwd=crate, text=True, capture_output=True,
)
LIB = crate / "target" / "release" / "libnarwhal_cdr_core.so"
# The retired Python RIFF writer's own output (hairline, the two strokes below),
# captured once before it was deleted. It is the independent record of the old
# engine and the addressable uncompressed fixture for the security probes.
LEGACY_RIFF = crate / "tests" / "data" / "legacy_riff_v15_python.bin"
# The retired Python CDR reader's own results, captured before it was deleted:
# its drawing for the legacy fixture and its refusal text for malformed inputs.
PYTHON_READER_CAPTURE = json.loads(
    (crate / "tests" / "data" / "python_reader_capture_v15.json").read_text())
# Rust's RIFF walker checks the declared size and the record tree before the
# metadata, and names page-less packages differently. None of these reasons is a
# converter-routing marker (import_commands._cdr_unsupported_reason).
READER_MESSAGE_DIVERGENCES = {
    "truncated/no_metadata": "invalid CDR RIFF size",
    "truncated/bad_utf8_metadata": "invalid CDR RIFF size",
    "no_pages/no_metadata": "CDR package has no measurable page dimensions",
}
RIFF_DEPTH_LIMIT = 256  # reader.rs MAX_DEPTH
LEGACY_RIFF_SHA256 = "883e1a0443104303f6e44f198c506058f0a38127ac374c39475f729ac295143f"

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
native = importlib.import_module("narwhal3d.native_cdr")
writer = importlib.import_module("narwhal3d.cdr_writer")
reader = importlib.import_module("narwhal3d.cdr_reader")
vector = importlib.import_module("narwhal3d.vector_export")

checks = 0


def check(condition, label):
    global checks
    checks += 1
    print("  ok  " if condition else "  FAIL", label)
    if not condition:
        raise AssertionError(label)


check(rust_tests.returncode == 0, "Rust CDR unit tests pass from tracked vendored source")
check(build.returncode == 0 and LIB.is_file(), "Rust CDR core builds from tracked source")
prior = os.environ.get("NARWHAL_CDR_CORE")
os.environ["NARWHAL_CDR_CORE"] = str(LIB)
native.reset_for_tests()
try:
    strokes = [
        vector.Stroke(
            beziers=(((10.0, 20.0), (20.0, 35.0), (30.0, 5.0), (40.0, 20.0)),),
            rgb=(1.0, 0.0, 0.0), width_mm=0.25, layer="Cut"),
        vector.Stroke(
            beziers=(
                ((55.0, 15.0), (60.0, 15.0), (65.0, 15.0), (70.0, 15.0)),
                ((70.0, 15.0), (70.0, 25.0), (70.0, 35.0), (70.0, 45.0)),
                ((70.0, 45.0), (65.0, 45.0), (60.0, 45.0), (55.0, 45.0)),
                ((55.0, 45.0), (55.0, 35.0), (55.0, 25.0), (55.0, 15.0)),
            ),
            closed=True, rgb=(0.0, 0.0, 1.0), width_mm=0.5, layer="Outline"),
    ]
    check(native.status() == f"ready: {LIB}",
          "adapter verifies ABI 3 on the exact source-built library")

    check(not any(hasattr(writer, name) for name in ("_riff", "_riff_python", "_loda")),
          "the retired Python RIFF writer is absent; the Rust package is the only writer")
    check(not any(hasattr(reader, name) for name in (
              "_read_cdr_python", "_records", "_inflate", "_args", "_collect_objects")),
          "the retired Python CDR reader is absent; the Rust reader is the only decoder")
    with tempfile.TemporaryDirectory(prefix="narwhal_native_cdr_") as temporary:
        path = Path(temporary) / "native.cdr"
        writer.write_cdr(str(path), strokes, 100.0, 80.0, "Native", hairline=True)
        with zipfile.ZipFile(path) as archive:
            sample_metadata = archive.read("metadata/metadata.xml")
        drawing = reader.read_cdr(str(path))
        ordinary = Path(temporary) / "ordinary.cdr"
        writer.write_cdr(str(ordinary), strokes, 100.0, 80.0, "Widths")
        ordinary_drawing = reader.read_cdr(str(ordinary))
        check(len(drawing.objects) == 2 and drawing.objects[1].paths[0].closed,
              "production writer and reader execute Rust and preserve closed paths")
        expected = [point for bezier in strokes[0].beziers for point in bezier]
        actual = [point for bezier in drawing.objects[0].paths[0].beziers
                  for point in bezier]
        check(len(actual) == len(expected)
              and max(abs(a - b) for pair_a, pair_b in zip(actual, expected)
                      for a, b in zip(pair_a, pair_b)) <= 0.0001,
              "native coordinates round-trip exactly within one CDR unit")
        check([obj.layer for obj in drawing.objects] == ["Cut", "Outline"]
              and [obj.rgb for obj in drawing.objects] == [(255, 0, 0), (0, 0, 255)],
              "native route preserves layer grouping and RGB styles")
        check(all(obj.hairline for obj in drawing.objects),
              "native Hairline remains exactly 0.003 inch")
        check([round(obj.width_mm, 6) for obj in ordinary_drawing.objects]
              == [0.25, 0.5],
              "native route preserves distinct ordinary outline widths")

    # Security mutations below target individual RIFF records. Keep those probes
    # on the legacy uncompressed fixture so each malformed field remains directly
    # addressable; production package assertions above exercise the compressed ABI.
    sample_riff = LEGACY_RIFF.read_bytes()
    legacy_drawing = native.read_v15(sample_riff, b"")
    check(legacy_drawing == PYTHON_READER_CAPTURE["ok"]["legacy_riff_no_metadata"],
          "Rust reader equals the retired Python reader's frozen drawing")
    # Independent of both engines: the fixture is the two strokes above, hairline.
    check(legacy_drawing["width_mm"] == 100.0 and legacy_drawing["height_mm"] == 80.0
          and [obj["layer"] for obj in legacy_drawing["objects"]] == ["Cut", "Outline"]
          and [obj["rgb"] for obj in legacy_drawing["objects"]] == [[255, 0, 0], [0, 0, 255]]
          and [obj["width_mm"] for obj in legacy_drawing["objects"]] == [0.0762, 0.0762]
          and [path["closed"] for obj in legacy_drawing["objects"]
               for path in obj["paths"]] == [False, True]
          and legacy_drawing["objects"][0]["paths"][0]["beziers"]
          == [[[10.0, 20.0], [20.0, 35.0], [30.0, 5.0], [40.0, 20.0]]]
          and legacy_drawing["objects"][1]["paths"][0]["beziers"][1]
          == [[70.0, 15.0], [70.0, 25.0], [70.0, 35.0], [70.0, 45.0]],
          "legacy fixture decodes to its hand-derived strokes, layers, colors and Hairline")
    check(hashlib.sha256(sample_riff).hexdigest() == LEGACY_RIFF_SHA256,
          "frozen capture of the retired Python RIFF writer is unchanged")
    check(native.read_v15(sample_riff, sample_metadata) == native.read_v15(
              native.riff_v15(strokes, 100.0, 80.0, True), sample_metadata),
          "Rust RIFF decodes to exactly the drawing the retired Python writer produced")

    library = ctypes.CDLL(str(LIB))
    read_function = library.narwhal_cdr_v15_read
    read_function.argtypes = [
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_size_t),
    ]
    read_function.restype = ctypes.c_int32

    with tempfile.TemporaryDirectory(prefix="narwhal_cdr_metadata_") as temporary:
        malformed_metadata_path = Path(temporary) / "malformed-metadata.cdr"
        with zipfile.ZipFile(malformed_metadata_path, "w") as archive:
            archive.writestr("content/riffData.cdr", sample_riff)
            archive.writestr("metadata/metadata.xml", b"\xff")
        try:
            reader.read_cdr(str(malformed_metadata_path))
        except reader.CDRReadError:
            malformed_metadata_rejected = True
        else:
            malformed_metadata_rejected = False
        check(malformed_metadata_rejected,
              "malformed UTF-8 metadata is refused by the production reader")

    obj_list = b"LIST" + (4).to_bytes(4, "little") + b"obj "
    layr_list = b"LIST" + (4 + len(obj_list)).to_bytes(4, "little") + b"layr" + obj_list
    page_list = b"LIST" + (4 + len(layr_list)).to_bytes(4, "little") + b"page" + layr_list
    mixed_body = b"CDRF" + b"vrsn" + (2).to_bytes(4, "little") + (1500).to_bytes(2, "little") + page_list
    mixed = b"RIFF" + len(mixed_body).to_bytes(4, "little") + mixed_body
    with tempfile.TemporaryDirectory(prefix="narwhal_cdr_reason_") as temporary:
        mixed_path = Path(temporary) / "mixed.cdr"
        with zipfile.ZipFile(mixed_path, "w") as archive:
            archive.writestr("content/riffData.cdr", bytes(mixed))
            archive.writestr("metadata/metadata.xml", sample_metadata)
        try:
            reader.read_cdr(str(mixed_path))
        except reader.CDRReadError as exc:
            mixed_reason = str(exc)
        else:
            mixed_reason = None
        check(mixed_reason == "the CDR contains an unsupported non-curve object",
              "production reader raises the decoder's routing reason as CDRReadError")

    with tempfile.TemporaryDirectory(prefix="narwhal_cdr_member_limit_") as temporary:
        limited_path = Path(temporary) / "limited.cdr"
        with zipfile.ZipFile(limited_path, "w") as archive:
            archive.writestr("content/riffData.cdr", sample_riff)
            archive.writestr("metadata/metadata.xml", sample_metadata)
        saved_limit = reader.MAX_RIFF_BYTES
        reader.MAX_RIFF_BYTES = len(sample_riff) - 1
        try:
            try:
                reader.read_cdr(str(limited_path))
            except reader.CDRReadError:
                member_limit_rejected = True
            else:
                member_limit_rejected = False
        finally:
            reader.MAX_RIFF_BYTES = saved_limit
        check(member_limit_rejected,
              "package member limits apply before native decoding")

    unsupported = bytearray(sample_riff)
    unsupported[20:22] = (1600).to_bytes(2, "little")
    with tempfile.TemporaryDirectory(prefix="narwhal_unsupported_cdr_") as temporary:
        unsupported_path = Path(temporary) / "unsupported.cdr"
        with zipfile.ZipFile(unsupported_path, "w") as archive:
            archive.writestr("content/riffData.cdr", unsupported)
            archive.writestr("metadata/metadata.xml", sample_metadata)
        try:
            reader.read_cdr(str(unsupported_path))
        except reader.CDRReadError as exc:
            explicit_unsupported = "version 15, not 1600" in str(exc)
        else:
            explicit_unsupported = False
        check(explicit_unsupported,
              "production reader reports unsupported versions explicitly")

    class MalformedFunction:
        def __call__(self, _source, _length, output, _capacity, required_pointer):
            version = b"vrsn" + (2).to_bytes(4, "little") + (1500).to_bytes(2, "little")
            body = b"CDRF" + version + b"LIST" + (0).to_bytes(4, "little")
            malformed = b"RIFF" + len(body).to_bytes(4, "little") + body
            ctypes.cast(required_pointer, ctypes.POINTER(ctypes.c_size_t))[0] = len(malformed)
            if output is None:
                return 1
            ctypes.memmove(output, malformed, len(malformed))
            return 0

    class MalformedLibrary:
        narwhal_cdr_v15_riff = MalformedFunction()

    saved_library, saved_checked = native._library, native._checked
    native._library, native._checked = MalformedLibrary(), True
    try:
        check(native.riff_v15(strokes, 100.0, 80.0) is None,
              "adapter rejects kindless native LISTs with no document/page")
    finally:
        native._library, native._checked = saved_library, saved_checked

    class MalformedReadFunction:
        def __call__(self, _riff, _riff_len, _metadata, _metadata_len,
                     output, _capacity, required_pointer):
            malformed = b'{"version":1500,"objects":[]}'
            ctypes.cast(required_pointer, ctypes.POINTER(ctypes.c_size_t))[0] = len(malformed)
            if output is None:
                return 1
            ctypes.memmove(output, malformed, len(malformed))
            return 0

    class MalformedReadLibrary:
        narwhal_cdr_v15_read = MalformedReadFunction()

    native._library, native._checked = MalformedReadLibrary(), True
    try:
        try:
            native.read_v15(sample_riff, sample_metadata)
        except native.CDRCoreUnavailable as exc:
            invalid_json_refused = "invalid drawing" in str(exc)
        else:
            invalid_json_refused = False
        check(invalid_json_refused,
              "adapter refuses malformed or incomplete native reader JSON by name")
    finally:
        native._library, native._checked = saved_library, saved_checked

    original_package = native.package_v15
    native.package_v15 = lambda *_a, **_k: None
    try:
        with tempfile.TemporaryDirectory(prefix="narwhal_no_cdr_fallback_") as temporary:
            refused_path = Path(temporary) / "refused.cdr"
            try:
                writer.write_cdr(str(refused_path), strokes, 100.0, 80.0)
            except RuntimeError as error:
                refused = "legacy RIFF subset" in str(error) and not refused_path.exists()
            else:
                refused = False
        check(refused, "production writer refuses when the Rust package ABI is unavailable")
    finally:
        native.package_v15 = original_package

    many = strokes * 250

    with tempfile.TemporaryDirectory(prefix="narwhal_native_cdr_bench_") as temporary:
        many_path = Path(temporary) / "many.cdr"
        writer.write_cdr(str(many_path), many, 100.0, 80.0, "Reader benchmark")
        with zipfile.ZipFile(many_path) as archive:
            many_riff = archive.read("content/riffData.cdr")
            many_metadata = archive.read("metadata/metadata.xml")
        started = time.perf_counter()
        native_many = native.read_v15(many_riff, many_metadata)
        rust_read_ms = (time.perf_counter() - started) * 1000
        check(native_many is not None
              and len(native_many["objects"]) == 500,
              "large source-built Rust reader returns every object")
        print(f"  measured 500-object read: native adapter {rust_read_ms:.3f} ms")

    # The CDR core is REQUIRED: an absent or foreign library refuses by name and
    # never reaches another copy, the converter or a Python decoder.
    def refusal_without(library_path):
        os.environ["NARWHAL_CDR_CORE"] = str(library_path)
        native.reset_for_tests()
        outcomes = []
        with tempfile.TemporaryDirectory(prefix="narwhal_cdr_required_") as temporary:
            source = Path(temporary) / "source.cdr"
            os.environ["NARWHAL_CDR_CORE"] = str(LIB)
            native.reset_for_tests()
            writer.write_cdr(str(source), strokes, 100.0, 80.0, "Required")
            os.environ["NARWHAL_CDR_CORE"] = str(library_path)
            native.reset_for_tests()
            before = source.read_bytes()
            for action in (lambda: reader.read_cdr(str(source)),
                           lambda: writer.write_cdr(str(Path(temporary) / "out.cdr"),
                                                    strokes, 100.0, 80.0)):
                try:
                    action()
                except native.CDRCoreUnavailable as exc:
                    outcomes.append(str(exc))
                except Exception as exc:  # noqa: BLE001 -- any other outcome fails below
                    outcomes.append(f"wrong error {type(exc).__name__}: {exc}")
                else:
                    outcomes.append("no refusal")
            untouched = (source.read_bytes() == before
                         and not (Path(temporary) / "out.cdr").exists())
        return outcomes, untouched, native.status()

    missing = LIB.with_name("libnarwhal_cdr_core_missing.so")
    outcomes, untouched, status = refusal_without(missing)
    check(len(outcomes) == 2 and all(
              outcome.startswith("required native CDR core libnarwhal_cdr_core is unavailable")
              and str(missing) in outcome for outcome in outcomes)
          and untouched and status == f"no library at {missing}",
          "a missing explicit CDR core refuses read and write by name, touches no file "
          "and never loads another copy")
    foreign = ROOT / "narwhal3d" / "native" / "libnarwhal_pure_core.so"
    if foreign.is_file():
        outcomes, untouched, status = refusal_without(foreign)
        check(len(outcomes) == 2 and all("is unavailable (declined" in outcome
                                         and "narwhal_cdr_abi_version" in outcome
                                         for outcome in outcomes) and untouched,
              "a foreign library without the CDR ABI refuses by name")
    class StaleFunction:
        def __init__(self, value=0):
            self.value = value

        def __call__(self, *_args):
            return self.value

    class StaleLibrary:
        """An ABI-3 library from before the reader-reason export existed."""
        narwhal_cdr_abi_version = StaleFunction(3)
        narwhal_cdr_v15_riff = StaleFunction()
        narwhal_cdr_v15_package = StaleFunction()
        narwhal_cdr_v15_validate_package = StaleFunction()
        narwhal_cdr_v15_read = StaleFunction()

    os.environ["NARWHAL_CDR_CORE"] = str(LIB)
    native.reset_for_tests()
    saved_cdll = native.ctypes.CDLL
    native.ctypes.CDLL = lambda _path: StaleLibrary()
    try:
        try:
            native.require()
        except native.CDRCoreUnavailable as exc:
            stale_reason = str(exc)
        else:
            stale_reason = ""
    finally:
        native.ctypes.CDLL = saved_cdll
        native.reset_for_tests()
    check(f"{LIB} lacks required export narwhal_cdr_v15_read_error" in stale_reason,
          "a stale library without the reader-reason export refuses by name")
    saved_load = native._load
    native._load = lambda: None
    try:
        try:
            refusal_reason = None
            native.require()
        except native.CDRCoreUnavailable as exc:
            refusal_reason = str(exc)
        check(refusal_reason is not None
              and not isinstance(native.CDRCoreUnavailable("x"), reader.CDRReadError),
              "library absence is not a CDRReadError, so import never routes it to the converter")
    finally:
        native._load = saved_load
finally:
    if prior is None:
        os.environ.pop("NARWHAL_CDR_CORE", None)
    else:
        os.environ["NARWHAL_CDR_CORE"] = prior
    native.reset_for_tests()

print(f"\n{checks}/{checks} native CDR checks passed")
