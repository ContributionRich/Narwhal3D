#!/usr/bin/env python3
"""Pure Windows launcher and build-script regression checks (the release verifier is Rust: native/source_tools windows_release)."""
from __future__ import annotations

import re
import runpy
import struct
import subprocess
import zlib
from pathlib import Path
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SOURCE_VERSION = tomllib.loads((ROOT / "native/welcome/Cargo.toml").read_text())["package"]["version"]
sys.path.insert(0, str(ROOT / "scripts"))
from validate_windows_icon import RESOLUTIONS, PNG_SIGNATURE, decode_rgba_png, validate_icon

checks = 0


def check(condition: bool, label: str) -> None:
    global checks
    checks += 1
    print(f"  {'PASS' if condition else 'FAIL'}  {label}")
    if not condition:
        raise AssertionError(label)


launcher = (ROOT / "packaging/windows/narwhal3d_launcher.c").read_text(encoding="utf-8")
resource = (ROOT / "packaging/windows/narwhal3d_launcher.rc.in").read_text(encoding="utf-8")
icon = (ROOT / "packaging/windows/narwhal3d.ico").read_bytes()
build_script = (ROOT / "scripts/build_windows_blender_engineering.ps1").read_text(encoding="utf-8")

check("CreateProcessW" in launcher and "bin\\\\narwhal-host.exe" in launcher
      and "blender.exe" not in launcher and "bootstrap.py" not in launcher
      and "narwhal-welcome.exe" in launcher
      and "launch_program = welcome" in launcher
      and 'L"--runtime"' in launcher and 'L"--native-host"' in launcher,
      "native launcher routes normal startup through the welcome to the native host")
check("CommandLineToArgvW" in launcher and "append_argument" in launcher
      and "for (int i = 1; i < argc; ++i)" in launcher,
      "native launcher preserves quoted Unicode user file arguments")
check("if (test_mode[0])" in launcher
      and "NARWHAL3D_LAUNCHER_TEST is not implemented for the native host" in launcher
      and "launch_program = runtime" not in launcher,
      "the Blender-only headless/version test modes are refused by name")
check("NARWHAL3D_PACKAGE_FORMAT" in launcher and "windows-portable" in launcher
      and "NARWHAL3D_WINDOWS" in launcher
      and '#define NARWHAL3D_VERSION L"development"' in launcher
      and 'SetEnvironmentVariableW(L"NARWHAL3D_VERSION", NARWHAL3D_VERSION)' in launcher
      and 'SetEnvironmentVariableW(L"NARWHAL3D_PACKAGE_PATH", root)' in launcher,
      "launcher identifies the portable Windows environment and exact update target")
check('GetEnvironmentVariableW(L"NARWHAL3D_LAUNCHER_TEST", test_mode, 32)' in launcher
      and 'wcscmp(test_mode, L"headless")' not in launcher,
      "the launcher's test switch is environment-only and has no Blender headless route")
check("requestedExecutionLevel level='asInvoker'" in resource
      and "longPathAware" in resource and "dpiAware" in resource,
      "launcher manifest requests no elevation and opts into DPI/long paths")
check("Narwhal 3D early prerelease launcher" in resource
      and "OriginalFilename\", \"Narwhal3D.exe" in resource
      and resource.count("__VERSION_COMMA__") == 2
      and resource.count("__VERSION__ prerelease") == 2,
      "launcher resource carries independent identity and rendered-version placeholders")
check(validate_icon(icon) == RESOLUTIONS,
      "Windows ICO decodes seven RGBA resolutions with visible artwork and antialiased transparency")


def rejected_icon(candidate, reason, label):
    try:
        validate_icon(candidate)
    except ValueError as exc:
        check(reason in str(exc), f"ICO mutation RED: {label}")
    else:
        check(False, f"ICO mutation escaped validation: {label}")


def directory_mutation(offset, fmt, value):
    candidate = bytearray(icon)
    struct.pack_into(fmt, candidate, offset, value)
    return bytes(candidate)


def png_chunk(kind, payload):
    return (struct.pack(">I", len(payload)) + kind + payload
            + struct.pack(">I", zlib.crc32(kind + payload)))


def png_image(size, raw, *, header=None, compressed=None):
    return (PNG_SIGNATURE
            + png_chunk(b"IHDR", header or struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + png_chunk(b"IDAT", zlib.compress(raw) if compressed is None else compressed)
            + png_chunk(b"IEND", b""))


frames = []
for index in range(len(RESOLUTIONS)):
    length, offset = struct.unpack_from("<II", icon, 14 + index * 16)
    frames.append(icon[offset:offset + length])


def replace_frame(index, image):
    images = list(frames)
    images[index] = image
    offset = 6 + 16 * len(images)
    directory = bytearray(icon[:offset])
    for i, frame in enumerate(images):
        struct.pack_into("<II", directory, 14 + i * 16, len(frame), offset)
        offset += len(frame)
    return bytes(directory) + b"".join(images)


for offset, fmt, value, reason, label in (
    (0, "<H", 1, "header", "reserved header"),
    (2, "<H", 2, "header", "cursor instead of icon"),
    (4, "<H", 1, "header", "missing resolutions"),
    (22, "B", 16, "directory entry", "duplicate/mismatched resolution"),
    (6, "B", 20, "directory entry", "unsupported resolution"),
    (8, "B", 1, "directory entry", "palette metadata"),
    (9, "B", 1, "directory entry", "reserved entry"),
    (10, "<H", 2, "directory entry", "invalid planes"),
    (12, "<H", 24, "directory entry", "lost RGBA depth"),
    (14, "<I", len(icon), "outside payload", "out-of-bounds image length"),
    (18, "<I", 0, "outside payload", "image inside directory"),
    (34, "<I", 118, "overlap", "overlapping images"),
):
    rejected_icon(directory_mutation(offset, fmt, value), reason, label)
rejected_icon(icon[:100], "truncated ICO directory", "truncated directory")
rejected_icon(icon[:-1], "outside payload", "truncated last image")
rejected_icon(icon + b"padding", "trailing bytes", "unreferenced trailing data")

for index, size in enumerate(RESOLUTIONS):
    png = frames[index]
    pixels = decode_rgba_png(png, size)
    raw = b"".join(b"\0" + pixels[row:row + size * 4]
                   for row in range(0, len(pixels), size * 4))
    broken_crc = bytearray(png)
    broken_crc[29] ^= 1
    rejected_icon(replace_frame(index, bytes(broken_crc)), "CRC", f"{size}px PNG CRC")
    for alpha, label in ((255, "opaque"), (0, "invisible"), (128, "no opaque artwork")):
        changed = bytearray(pixels)
        changed[3::4] = bytes([alpha]) * (size * size)
        scanlines = b"".join(b"\0" + changed[row:row + size * 4]
                             for row in range(0, len(changed), size * 4))
        rejected_icon(replace_frame(index, png_image(size, scanlines)), "alpha",
                      f"{size}px {label} with valid PNG CRC/zlib")
    binary_alpha = bytearray(pixels)
    binary_alpha[3::4] = bytes(255 if a else 0 for a in pixels[3::4])
    binary_rows = b"".join(b"\0" + binary_alpha[row:row + size * 4]
                           for row in range(0, len(binary_alpha), size * 4))
    rejected_icon(replace_frame(index, png_image(size, binary_rows)), "alpha",
                  f"{size}px antialiasing lost")
    flat = bytearray(pixels)
    for i in range(0, len(flat), 4):
        flat[i:i + 3] = b"\x42\x42\x42"
    flat_rows = b"".join(b"\0" + flat[row:row + size * 4]
                         for row in range(0, len(flat), size * 4))
    rejected_icon(replace_frame(index, png_image(size, flat_rows)), "colour detail",
                  f"{size}px visible colour detail lost")
    check(validate_icon(replace_frame(index, png_image(size, raw))) == RESOLUTIONS,
          f"ICO restored GREEN: {size}px fully decoded/re-encoded pixels")

# Checksummed corruptions must reach decoding, not merely fail the CRC guard.
size = RESOLUTIONS[0]
pixels = decode_rgba_png(frames[0], size)
raw = b"".join(b"\0" + pixels[row:row + size * 4]
               for row in range(0, len(pixels), size * 4))
for image, reason, label in (
    (png_image(size, raw, header=struct.pack(">IIBBBBB", 32, 32, 8, 6, 0, 0, 0)),
     "dimensions/format", "PNG/directory disagreement"),
    (png_image(size, raw, header=struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)),
     "dimensions/format", "RGB instead of RGBA"),
    (png_image(size, raw, compressed=b"not zlib"), "compressed stream", "invalid zlib"),
    (png_image(size, raw, compressed=zlib.compress(raw)[:-1]), "decoded length/end", "zlib truncation"),
    (png_image(size, raw, compressed=zlib.compress(raw) + zlib.compress(raw)),
     "decoded length/end", "extra compressed stream"),
    (png_image(size, raw[:-1]), "decoded length/end", "short decoded image"),
    (png_image(size, raw + b"\0"), "decoded length/end", "oversized decoded image"),
    (png_image(size, b"\5" + raw[1:]), "scanline filter", "invalid decoded filter"),
    (frames[0][:-12], "terminal IEND", "missing PNG end"),
    (frames[0] + png_chunk(b"IEND", b""), "terminal IEND", "duplicate PNG end"),
):
    rejected_icon(replace_frame(0, image), reason, label)

# Independent fixture encodings exercise every inverse filter (especially alpha:
# filtered alpha bytes are not the actual opacity). No asset files are rewritten.
fixture = bytes((i * 37 + i // 9) % 256 for i in range(16 * 16 * 4))
for filtering in range(5):
    rows = bytearray()
    for y in range(16):
        rows.append(filtering)
        for x in range(64):
            i = y * 64 + x
            a = fixture[i - 4] if x >= 4 else 0
            b = fixture[i - 64] if y else 0
            c = fixture[i - 68] if y and x >= 4 else 0
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            paeth = a if pa <= pb and pa <= pc else b if pb <= pc else c
            predictor = (0, a, b, (a + b) // 2, paeth)[filtering]
            rows.append((fixture[i] - predictor) % 256)
    check(decode_rgba_png(png_image(16, rows), 16) == fixture,
          f"PNG filter {filtering} reconstructs every known RGBA pixel")
check(validate_icon(icon) == RESOLUTIONS, "original ICO restored GREEN after all in-memory mutations")
check("[Parameter(Mandatory=$true)]" in build_script
      and "[ValidatePattern('^[0-9a-f]{40}$')]" in build_script
      and "[string]$NarwhalRevision" in build_script
      and '$NarwhalRevision = "' not in build_script
      and f"[string]$Version = \"{SOURCE_VERSION}\"" in build_script
      and "[ValidatePattern('^0\\.4\\.[0-9]+$')]" in build_script,
      "Windows build requires immutable source and a validated 0.4.x version")
check("native\\converter_supervisor\\Cargo.toml" in build_script
      and '"--memory-mib", "64"' in build_script
      and "narwhal-converter-supervisor.exe" in build_script
      and "run packaged native-document Save/Open round trip" in build_script,
      "Windows build packages a memory-bounded supervisor and proves native Save/Open")
check("b8f597c677811d1f9f4d8a97f5ae2825c0353a42" in build_script
      and "native\\geometry_core\\Cargo.toml" in build_script
      and "build exact geometry core with pinned OCCT and MSVC" in build_script
      and "narwhal_geometry_core.dll" in build_script
      and '"geometry_move": "airtight"' in build_script,
      "Windows build compiles, packages and executes exact Rust geometry against pinned OCCT")

OBSERVER_PHASE_MARKER = "# Document observer: qualified here"
OBSERVER_SAVE_OPEN = '$PackagedDocumentTest = Join-Path'
OBSERVER_REMOVE = "Remove-Item -LiteralPath $PackagedObserverDirectory -Recurse -Force\n"
OBSERVER_SDIST_SHA256 = "8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a"


def observer_phase_ok(script: str) -> bool:
    """Structural contract for the document-observer phase; every observer_mutants() case must fail it."""
    if script.count(OBSERVER_PHASE_MARKER) != 1 or script.count(OBSERVER_SAVE_OPEN) != 1:
        return False
    start = script.index(OBSERVER_PHASE_MARKER)
    save_open = script.index(OBSERVER_SAVE_OPEN)
    phase = script[start:save_open]
    required = (
        '[string]$ObserverSdist = ""',
        f'$ObserverSdistSha256 = "{OBSERVER_SDIST_SHA256}"',
        'Join-Path $Workspace "inputs\\rhino3dm-8.35.0.tar.gz"',
        "$ObserverSdistActual -ne $ObserverSdistSha256",
        '"-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL"',
        '"-DCMAKE_POLICY_VERSION_MINIMUM=3.5"',
        '"--target", "opennurbsStatic", "zlib"',
        'Join-Path $BlenderSource "lib\\windows_x64\\python\\313\\include"',
        'Join-Path $BlenderSource "lib\\windows_x64\\python\\313\\libs\\python313.lib"',
        '"--example", "observation_check"',
        '$ObserverDecoder = Join-Path $ObserverDecoderTarget "debug\\examples\\observation_check.exe"',
        'Join-Path $NarwhalSource "native\\document_observer\\tests\\Cargo.toml"',
        '"--mutations"',
        '"--core", $ApplicationCoreTarget',
        '"--vcvars", $Vcvars64',
        '"--rust-check", $ObserverDecoder',
        '"--sdist", $ObserverSdist',
        '"--opennurbs-lib-dir", $ObserverLibraries',
        '"--python-lib", $ObserverPythonLib',
        "'^OBSERVER_RECEIPT (.+)$'",
        '$Restored.label -ne "restored" -or $Restored.status -ne "GREEN"',
        "'windows-release', 'stage-observer', $NarwhalSource",
        '$ReturnInputs += $ObserverReturnDirectory',
        '"Narwhal_3D-$Version-Windows-x86_64-document-observer"',
    )
    try:
        ordering = (
            script.index('"install locked geometry wheels"') < start,
            script.index("$ApplicationCoreTarget = Join-Path") < start,
            start < script.index('"qualify document observer against the exact packaged application core"') < save_open,
            start < script.index('"stage qualified document observer into the packaged application"') < save_open,
            start < script.index("$ObserverReturnDirectory = Join-Path") < save_open,
            save_open < script.index('"run packaged native-document Save/Open round trip"'),
            script.index('"run packaged native-document Save/Open round trip"')
            < script.rindex(OBSERVER_REMOVE) < script.index('"create engineering package archive"'),
            # Packaged-runtime probes import narwhal3d, which loads the observer: remove it after all of them.
            max(script.rindex("$RuntimePythonPath @("), script.rindex("verify_packaged_native_cores.py"))
            < script.rindex(OBSERVER_REMOVE),
        )
    except ValueError:
        return False
    return (all(token in script for token in required) and all(ordering)
            and "$LibraryDirectory" not in phase and "$DependencyPython" not in phase)


def observer_mutants(script: str):
    def once(old, new):
        count = script.count(old)
        if count != 1:
            raise AssertionError(f"mutation anchor must be unique, found {count}: {old[:60]!r}")
        return script.replace(old, new, 1)

    start = script.index(OBSERVER_PHASE_MARKER)
    phase = script[start:script.index(OBSERVER_SAVE_OPEN)]
    yield ("phase moved after the packaged Save/Open round trip",
           script.replace(phase, "", 1).replace("$Launcher = Join-Path", phase + "$Launcher = Join-Path", 1))
    yield ("sdist hash pin altered", once(f'"{OBSERVER_SDIST_SHA256}"', '"' + "0" * 64 + '"'))
    yield ("sdist SHA-256 check bypassed", once("if ($ObserverSdistActual -ne $ObserverSdistSha256) {", "if ($false) {"))
    yield ("MultiThreaded instead of MultiThreadedDLL",
           once('"-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL"', '"-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded"'))
    yield ("decoder built without the observation_check example",
           once('"--example", "observation_check"', '"--bin", "observation_check"'))
    yield ("qualification run without --mutations",
           once('"--output-root", $ObserverQualification, "--mutations")', '"--output-root", $ObserverQualification)'))
    yield ("qualification without the exact packaged core", once('"--core", $ApplicationCoreTarget, ', ""))
    yield ("qualification receipt not required to end GREEN restored",
           once('if ($Restored.label -ne "restored" -or $Restored.status -ne "GREEN") {', "if ($false) {"))
    yield ("observer folder not returned in the artifact ZIP", once("$ReturnInputs += $ObserverReturnDirectory\n", ""))
    index = script.rindex(OBSERVER_REMOVE)
    yield ("post-Save/Open observer cleanup removed",
           script[:index] + script[index + len(OBSERVER_REMOVE):])
    save_open_end = script.index('"run packaged native-document Save/Open round trip"')
    save_open_end = script.index("\n}\n", script.index("} finally {", save_open_end)) + 3
    yield ("observer removed before the packaged-runtime probes",
           script[:save_open_end] + OBSERVER_REMOVE
           + script[save_open_end:index] + script[index + len(OBSERVER_REMOVE):])
    yield ("phase reads a variable defined only on the clean-build path",
           once(OBSERVER_PHASE_MARKER, OBSERVER_PHASE_MARKER + "\n$null = $LibraryDirectory"))


check(observer_phase_ok(build_script),
      "Windows build qualifies and stages the document observer before the packaged Save/Open round trip")
for label, mutant in observer_mutants(build_script):
    check(not observer_phase_ok(mutant), f"MUTATION RED: {label}")

qualify_src = (ROOT / "native/document_observer/tests/src/qualify_cmd.rs").read_text(encoding="utf-8")
qualify_flags = set(re.findall(r"--[a-z][a-z-]*", qualify_src))
qualify_call = build_script[build_script.index("$QualifyArguments = @("):build_script.index("$QualifyLines = ")]
used_flags = set(re.findall(r'"(--[a-z][a-z-]*)"', qualify_call))
check(used_flags and used_flags <= qualify_flags,
      "Windows qualification passes only flags that Rust observer-qualify accepts")
check((ROOT / "native/application_core/examples/observation_check.rs").is_file()
      and "observation_check.exe" in build_script,
      "Windows observer decoder is built from the real application-core example")

powershell_build = (ROOT / "scripts/build_brep_writer_windows.ps1").read_text(encoding="utf-8")
check(re.search(r'ArchiveSha256 = "1a8bb8dbe363f4969f679f11810251433416b62e595a6f02c447381a9f2128fa"', powershell_build)
      and re.search(r'ArchiveDigest -ne \x24ArchiveSha256', powershell_build)
      and re.search(r'\[switch\]\x24SelfCheck', powershell_build),
      "exact-save helper build pins the openNURBS archive hash and fails closed on mismatch")
check(re.search(r'CmakeOptions = @\([^\n]*"-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded"\)', powershell_build)
      and re.search(r'CompileOptions = @\([^\n]*"/MT"[^\n]*"/DNOMINMAX"\)', powershell_build)
      and 'ProtocolPrefix = "brep_writer ONBREP 1"' in powershell_build,
      "exact-save helper build uses the MultiThreaded runtime, /DNOMINMAX and the ONBREP 1 identity")
check("narwhal3d\\kernel\\bin" not in powershell_build.lower()
      and "narwhal3d/kernel/bin" not in powershell_build.lower(),
      "exact-save helper build never references the source kernel/bin tree")

chooser_routes = {
    "Open/Save": ROOT / "narwhal3d/file_commands.py",
    "Import": ROOT / "narwhal3d/import_commands.py",
    "Export": ROOT / "narwhal3d/export_commands.py",
    "Picture": ROOT / "narwhal3d/commands.py",
    "Print command": ROOT / "narwhal3d/print_commands.py",
    "Print dialog": ROOT / "narwhal3d/ui.py",
}
for label, path in chooser_routes.items():
    text = path.read_text(encoding="utf-8")
    check("filedialog.ask_open_path" in text or "filedialog.ask_save_path" in text,
          f"{label} routes its chooser through the centralized native backend")
    check("GetOpenFileName" not in text and "GetSaveFileName" not in text,
          f"{label} does not bypass platform_core with a private Windows chooser")

runpy.run_path(str(ROOT / "spike/test_windows_build.py"))["run_checks"](check)

print(f"\n{checks}/{checks} Windows release checks passed")
