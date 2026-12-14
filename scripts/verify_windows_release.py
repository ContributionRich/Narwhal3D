#!/usr/bin/env python3
"""Verify a Narwhal 3D Windows x86_64 prerelease directory or portable ZIP."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import struct
import subprocess
import sys
import tempfile
import zipfile

from release_policy import validate_preview_version
from build_linux_native import UI_CORE_EXPORTS, UI_CORE_IDENTITY, UI_CORE_SOURCE, verify_ui_core_source
from check_pure_core import (PURE_CORE_PARSE_EXPORTS, PURE_CORE_RETIREMENT_EXPORTS,
                             probe_pure_core_parser, probe_pure_core_retirement)

PRODUCT = "Narwhal 3D"
PLATFORM = "windows-x86_64"
FORMAT = "portable-zip"
FORBIDDEN_PARTS = {"bug_" + "reports", "More" + "_Data", "Example" + "Photos", ".git", "artifacts"}
FORBIDDEN_FILES = {"brep_" + "writer.cpp"}
FORBIDDEN_SUFFIXES = {".pyc", ".pyo", ".pdb", ".lib", ".exp"}
FORBIDDEN_RUNTIME_TOOLS = {"datatoc.exe", "makesdna.exe", "makesrna.exe"}
APPLICATION_CORE_ABI = 1
APPLICATION_CORE_HISTORY_ABI = 1
APPLICATION_CORE_EXPORTS = (
    "narwhal_history_abi", "narwhal_history_json",
    "narwhal_session_abi", "narwhal_session_json",
    "narwhal_load_jobs_abi", "narwhal_load_jobs_json",
    "narwhal_save_jobs_abi", "narwhal_save_jobs_json",
    "narwhal_runtime_hash_abi", "narwhal_runtime_hash_file_v1",
    "narwhal_clipboard_envelope_abi", "narwhal_clipboard_envelope_json",
    "narwhal_recent_files_abi", "narwhal_recent_files_json",
    # Native command sessions (native/command_core), linked into this library.
    "nc_abi_version", "nc_session_count", "nc_session_create",
    "nc_session_destroy", "nc_session_feed", "nc_session_resolve",
    "nc_session_claim", "nc_session_effect_names", "nc_session_effect_points",
    "nc_session_polygon_state", "nc_session_set_cylinder_sticky",
    "nc_session_preview_points",
    "nc_session_rectangle_state",
    # Command catalog (#204): exports 10-14.
    "nc_catalog_configure", "nc_catalog_count", "nc_catalog_entry",
    "nc_catalog_resolve", "nc_catalog_alias",
    # Command controller (#206): exports 15-16.
    "nc_controller_begin", "nc_controller_report",
    # Selection family (#223): exports 17-18.
    "nc_selection_compute", "nc_selection_report",
)
APPLICATION_CORE_REGISTRY_ABI = 1
APPLICATION_CORE_OBSERVATION_ABI = 1
APPLICATION_CORE_REGISTRY_EXPORTS = (
    "narwhal_object_observation_abi", "narwhal_object_registry_abi",
    "narwhal_object_registry_json", "narwhal_object_registry_observe",
)
APPLICATION_CORE_ADJACENT = "app/narwhal3d/native/narwhal_application_core.dll"
APPLICATION_CORE_LICENSE = "licenses/application_core-OPENNURBS.txt"
APPLICATION_CORE_SOURCE = "app/runtime/windows-x86_64/bin/application-core-source.json"
UI_CORE_ADJACENT = "app/narwhal3d/native/narwhal_ui_core.dll"
UI_CORE_SOURCE_PATH = "app/runtime/windows-x86_64/bin/" + UI_CORE_SOURCE
#: The one file allowed below kernel/bin: the separately built exact-save helper, bound by record.
EXACT_SAVE_HELPER = "app/narwhal3d/kernel/bin/brep_writer-win32-amd64.exe"
EXACT_SAVE_LICENSE = "app/licenses/openNURBS-LICENSE.txt"
EXACT_SAVE_PROTOCOL = "brep_writer ONBREP 1"
DOCUMENT_OBSERVER_RECORD = "document-observer"
DOCUMENT_OBSERVER_LIBRARY = "app/narwhal3d/native/document-observer/_narwhal_document_observer.pyd"
DOCUMENT_OBSERVER_RECEIPT = "app/narwhal3d/native/document-observer/build.json"
DOCUMENT_OBSERVER_EXPORT = "PyInit__narwhal_document_observer"
NATIVE_COMPONENT_PATHS = {
    "narwhal_ui_core.dll": "app/runtime/windows-x86_64/bin/narwhal_ui_core.dll",
    "narwhal_application_core.dll": "app/runtime/windows-x86_64/bin/narwhal_application_core.dll",
    "narwhal_automation.dll": "app/runtime/windows-x86_64/bin/narwhal_automation.dll",
    "narwhal_cdr_core.dll": "app/runtime/windows-x86_64/bin/narwhal_cdr_core.dll",
    "narwhal-converter-supervisor.exe": "app/runtime/windows-x86_64/bin/narwhal-converter-supervisor.exe",
    "narwhal-cdr-multiversion.exe": "app/runtime/windows-x86_64/bin/narwhal-cdr-multiversion.exe",
    "narwhal-document-core.exe": "app/runtime/windows-x86_64/bin/narwhal-document-core.exe",
    "narwhal-welcome.exe": "app/runtime/windows-x86_64/bin/narwhal-welcome.exe",
    "narwhal-picture-trace.exe": "app/runtime/windows-x86_64/bin/narwhal-picture-trace.exe",
    "narwhal-library-core.exe": "app/runtime/windows-x86_64/bin/narwhal-library-core.exe",
    "narwhal_geometry_core.dll": "app/narwhal3d/native/narwhal_geometry_core.dll",
    "narwhal_platform_core.dll": "app/narwhal3d/native/narwhal_platform_core.dll",
    "narwhal_pure_core.dll": "app/narwhal3d/native/narwhal_pure_core.dll",
    "narwhal_selection_core.dll": "app/narwhal3d/native/narwhal_selection_core.dll",
}
GEOMETRY_CORE_ABI = 4
GEOMETRY_CORE_EXPORTS = (
    "narwhal_geometry_core_abi_version",
    "narwhal_geometry_core_capabilities",
    "narwhal_geometry_core_cap_exact_v1",
    "narwhal_geometry_core_verify_cap_v1",
    "narwhal_geometry_core_nurbs_convert_seam_safe_v1",
    "narwhal_geometry_core_edit_session_import",
    "narwhal_geometry_core_edit_session_move",
    "narwhal_geometry_core_edit_session_move_mode",
    "narwhal_geometry_core_edit_session_release",
    "narwhal_geometry_core_inspect_brep",
    "narwhal_geometry_core_join_exact_v1",
    "narwhal_geometry_core_join_mapped_v1",
    "narwhal_geometry_core_make_box_brep",
    "narwhal_geometry_core_move_component_brep",
    "narwhal_geometry_core_prepare_freeform_v1",
    "narwhal_geometry_core_recipe_replay_v1",
    "narwhal_geometry_core_resolve_edge_targets_v1",
    "narwhal_geometry_core_step_export_v1",
    "narwhal_geometry_core_sweep1_freeform_approx_v1",
    "narwhal_geometry_core_sweep1_parallel_v1",
    "narwhal_geometry_core_surface_properties_v1",
    "narwhal_geometry_core_verify_join_v1",
    "narwhal_geometry_core_volume_properties_v1",
    "narwhal_geometry_core_document_differences_v1",
    "narwhal_geometry_core_face_covers_translated_v1",
    "narwhal_geometry_core_curve_section_v1",
    "narwhal_geometry_core_split_face_v1",
    "narwhal_geometry_core_bevel_affected_edges_v1",
    "narwhal_geometry_core_bevel_sections_v1",
)
GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES = (
    "tkbo-", "tkbrep-", "tkernel-", "tkg3d-", "tkgeomalgo-", "tkgeombase-",
    "tkmath-", "tkprim-", "tkshhealing-", "tktopalgo-",
)
GEOMETRY_ALLOWED_MSVC_EXPORT = re.compile(r"\?\?_F[A-Za-z0-9_?$@]+@@QEAAXXZ\Z")
PLATFORM_CORE_ABI = 1
PLATFORM_CORE_EXPORTS = (
    "narwhal_platform_core_abi_version",
    "narwhal_platform_dialog_result_copy_v1",
    "narwhal_platform_dialog_result_discard_v1",
    "narwhal_platform_file_dialog_v1",
    "narwhal_platform_message_box_v1",
)
PLATFORM_REQUIRED_IMPORTS = {"comdlg32.dll", "user32.dll"}
FORBIDDEN_LAUNCH_DLLS = {"shell32.dll"}
FORBIDDEN_LAUNCH_IMPORTS = {
    "createprocessa", "createprocessw", "createprocessasusera",
    "createprocessasuserw", "createprocesswithlogonw",
    "createprocesswithtokenw", "shellexecutea", "shellexecutew",
    "shellexecuteexa", "shellexecuteexw", "winexec",
}
REQUIRED = {
    "Narwhal3D.exe", "Narwhal3D.cmd", "README-FIRST.txt",
    "runtime/blender.exe", "runtime/5.2/python/bin/python.exe",
    "app/narwhal3d/__init__.py", "app/narwhal3d/cdr_reader.py",
    "app/narwhal3d/cdr_writer.py", "app/launch/bootstrap.py",
    "app/LICENSE", "app/THIRD_PARTY_NOTICES", "app/STATUS.md", "app/CHANGELOG.md",
    "app/licenses/GPL-3.0-or-later.txt", "app/licenses/rhino3dm-MIT.txt",
    "app/licenses/OCP-Apache-2.0.txt", "app/licenses/LGPL-2.1-or-later.txt",
    "app/licenses/OCCT-exception-1.0.txt", "app/licenses/TraceDraw-MIT.txt",
    "app/licenses/TraceDraw-Rust-Dependencies.txt", "windows-release-manifest.json",
    "app/licenses/PictureTrace-Rust-Dependencies.txt", "app/licenses/VectorCraft-MIT.txt",
    "app/licenses/VectorCraft-Apache-2.0.txt", "app/licenses/VectorCraft-NOTICE.txt",
    "app/licenses/Library-Rust-Dependencies.txt",
    "app/licenses/CPython-PSF-License.txt",
    "app/runtime/windows-x86_64/bin/narwhal_cdr_core.dll",
    "app/runtime/windows-x86_64/bin/narwhal-converter-supervisor.exe",
    "app/runtime/windows-x86_64/bin/narwhal-cdr-multiversion.exe",
    "app/runtime/windows-x86_64/bin/narwhal-document-core.exe",
    *NATIVE_COMPONENT_PATHS.values(),
    UI_CORE_ADJACENT,
    UI_CORE_SOURCE_PATH,
    APPLICATION_CORE_ADJACENT,
    APPLICATION_CORE_SOURCE,
    "app/" + APPLICATION_CORE_LICENSE,
    "app/licenses/Native-Rust-Dependencies.txt",
    EXACT_SAVE_HELPER, EXACT_SAVE_LICENSE,
    DOCUMENT_OBSERVER_LIBRARY, DOCUMENT_OBSERVER_RECEIPT,
}
SOURCE_ROOTS = ("narwhal3d", "launch", "licenses")
SOURCE_FILES = ("LICENSE", "THIRD_PARTY_NOTICES", "CHANGELOG.md", "STATUS.md")
GENERATED_PACKAGE_FILES = {
    "narwhal3d/native/narwhal_ui_core.dll",
    "narwhal3d/native/narwhal_application_core.dll",
    "narwhal3d/native/narwhal_geometry_core.dll",
    "narwhal3d/native/narwhal_platform_core.dll",
    "narwhal3d/native/narwhal_pure_core.dll",
    "narwhal3d/native/narwhal_selection_core.dll",
}
#: Packaged-only inputs bound by manifest records rather than compared with maintained source.
PACKAGED_ONLY_FILES = frozenset(path.removeprefix("app/") for path in (
    EXACT_SAVE_HELPER, EXACT_SAVE_LICENSE, DOCUMENT_OBSERVER_LIBRARY, DOCUMENT_OBSERVER_RECEIPT))
SHA_RE = re.compile(r"[0-9a-f]{64}\Z")
CDR_MULTIVERSION_PROTOCOL = "narwhal-cdr-multiversion 1 tracedraw 821ba154 read 16-18 write 17"
DOCUMENT_CORE_PROTOCOL = "narwhal-document-core 1"


class VerificationError(RuntimeError):
    pass


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def normalized(data: bytes) -> bytes:
    return data.replace(b"\r\n", b"\n")


def inventory(root: Path) -> list[dict[str, object]]:
    out = []
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            raise VerificationError(f"Windows package contains a symlink: {path.relative_to(root)}")
        if path.is_file() and path.name != "windows-release-manifest.json":
            out.append({
                "path": path.relative_to(root).as_posix(),
                "size": path.stat().st_size,
                "sha256": sha256(path),
            })
    return out


def validate_paths(root: Path, actual: list[dict[str, object]]) -> None:
    paths = {str(item["path"]) for item in actual}
    missing = sorted(REQUIRED - paths - {"windows-release-manifest.json"})
    if missing:
        raise VerificationError("Windows package is missing: " + ", ".join(missing))
    if not (root / "windows-release-manifest.json").is_file():
        raise VerificationError("Windows release manifest is missing")
    for shown in sorted(paths):
        path = PurePosixPath(shown)
        if set(path.parts) & FORBIDDEN_PARTS:
            raise VerificationError(f"private/build payload is forbidden: {shown}")
        if path.name in FORBIDDEN_FILES or path.suffix.lower() in FORBIDDEN_SUFFIXES:
            raise VerificationError(f"cache/debug/private file is forbidden: {shown}")
        if "__pycache__" in path.parts or path.name in FORBIDDEN_RUNTIME_TOOLS:
            raise VerificationError(f"cache/build tool is forbidden: {shown}")
        if shown != EXACT_SAVE_HELPER and any(part == "kernel" for part in path.parts) and "bin" in path.parts:
            raise VerificationError(f"private kernel helper tree is forbidden: {shown}")


def verify_public_source(root: Path, revision: str) -> None:
    paths: list[str] = []
    for directory in SOURCE_ROOTS:
        paths.extend(
            path.relative_to(root / "app").as_posix()
            for path in (root / "app" / directory).rglob("*")
            if path.is_file()
        )
    paths.extend(SOURCE_FILES)
    for relative in paths:
        if relative in GENERATED_PACKAGE_FILES or relative in PACKAGED_ONLY_FILES:
            continue
        package_path = root / "app" / relative
        try:
            expected = subprocess.run(
                ["git", "--no-pager", "show", f"{revision}:" + (
                    "native/application_core/OPENNURBS_LICENSE"
                    if relative == APPLICATION_CORE_LICENSE else relative)], check=True,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout
        except (OSError, subprocess.SubprocessError) as exc:
            raise VerificationError(f"cannot read public source {revision}:{relative}") from exc
        if normalized(package_path.read_bytes()) != normalized(expected):
            raise VerificationError(f"packaged application differs from public source: {relative}")


def require_bytes(path: Path, markers: tuple[bytes, ...], description: str) -> None:
    data = path.read_bytes()
    if not data.startswith(b"MZ") or any(marker not in data for marker in markers):
        raise VerificationError(f"{description} has wrong PE identity/content: {path.name}")


def inspect_pe_dll(path: Path, *, constant_exports: dict[str, int] | None = None) -> dict[str, object]:
    """Read PE32+ DLL exports/imports without trusting a host-side PE tool."""
    try:
        data = path.read_bytes()
    except OSError as exc:
        raise VerificationError(f"cannot read Windows DLL {path.name}: {exc}") from exc

    def unpack(fmt: str, offset: int):
        size = struct.calcsize(fmt)
        if offset < 0 or offset + size > len(data):
            raise VerificationError(f"truncated PE structure in {path.name}")
        return struct.unpack_from(fmt, data, offset)

    if len(data) < 0x40 or data[:2] != b"MZ":
        raise VerificationError(f"{path.name} lacks a complete DOS header")
    pe_offset = unpack("<I", 0x3c)[0]
    if pe_offset < 0x40 or pe_offset + 24 > len(data) or data[pe_offset:pe_offset + 4] != b"PE\0\0":
        raise VerificationError(f"{path.name} lacks a valid PE signature")
    machine, section_count, _timestamp, _symbols, _symbol_count, optional_size, characteristics = unpack(
        "<HHIIIHH", pe_offset + 4)
    optional = pe_offset + 24
    if machine != 0x8664 or unpack("<H", optional)[0] != 0x20b:
        raise VerificationError(f"{path.name} is not an x86-64 PE32+ image")
    if not characteristics & 0x0002 or not characteristics & 0x2000:
        raise VerificationError(f"{path.name} is not marked as an executable DLL")
    if optional_size < 128 or optional + optional_size > len(data) or section_count == 0:
        raise VerificationError(f"{path.name} has a truncated optional/section header")
    size_of_headers = unpack("<I", optional + 60)[0]
    directories = optional + 112
    export_rva, export_size = unpack("<II", directories)
    import_rva, import_size = unpack("<II", directories + 8)
    section_table = optional + optional_size
    sections = []
    for index in range(section_count):
        entry = section_table + index * 40
        virtual_size, virtual_address, raw_size, raw_offset = unpack("<IIII", entry + 8)
        sections.append((virtual_address, max(virtual_size, raw_size), raw_offset, raw_size))

    def rva_offset(rva: int, needed: int = 1) -> int:
        if rva < size_of_headers and rva + needed <= len(data):
            return rva
        for virtual_address, span, raw_offset, raw_size in sections:
            delta = rva - virtual_address
            if 0 <= delta and delta + needed <= raw_size and delta < span:
                offset = raw_offset + delta
                if offset + needed <= len(data):
                    return offset
        raise VerificationError(f"{path.name} contains an unmapped PE RVA 0x{rva:x}")

    def c_string(rva: int) -> str:
        offset = rva_offset(rva)
        end = data.find(b"\0", offset, min(len(data), offset + 4096))
        if end < 0:
            raise VerificationError(f"{path.name} contains an unterminated PE name")
        try:
            return data[offset:end].decode("ascii")
        except UnicodeDecodeError as exc:
            raise VerificationError(f"{path.name} contains a non-ASCII PE name") from exc

    if not export_rva or export_size < 40:
        raise VerificationError(f"{path.name} has no PE export directory")
    export_offset = rva_offset(export_rva, 40)
    export_count = unpack("<I", export_offset + 24)[0]
    export_names_rva = unpack("<I", export_offset + 32)[0]
    if export_count > 65536:
        raise VerificationError(f"{path.name} has an unreasonable PE export count")
    exports = tuple(sorted(c_string(unpack("<I", rva_offset(export_names_rva, export_count * 4) + 4 * index)[0])
                           for index in range(export_count)))

    # OURS: cross-host qualification accepts only a direct x86-64 constant-return
    # leaf for these ABI version exports. Unknown code generation fails closed;
    # this is not execution or native Windows acceptance.
    for symbol, expected in (constant_exports or {}).items():
        if exports.count(symbol) != 1:
            raise VerificationError(f"{path.name} lacks exactly one {symbol} export")
        functions = unpack("<I", export_offset + 20)[0]
        functions_rva = unpack("<I", export_offset + 28)[0]
        ordinals_rva = unpack("<I", export_offset + 36)[0]
        for index in range(export_count):
            name_rva = unpack("<I", rva_offset(export_names_rva + 4 * index, 4))[0]
            if c_string(name_rva) != symbol:
                continue
            ordinal = unpack("<H", rva_offset(ordinals_rva + 2 * index, 2))[0]
            if ordinal >= functions:
                raise VerificationError(f"invalid {symbol} export ordinal")
            function_rva = unpack("<I", rva_offset(functions_rva + 4 * ordinal, 4))[0]
            if export_rva <= function_rva < export_rva + export_size:
                raise VerificationError(f"forwarded {symbol} ABI is not qualified")
            offset = rva_offset(function_rva, 6)
            if data[offset:offset + 6] != b"\xb8" + struct.pack("<I", expected) + b"\xc3":
                raise VerificationError(f"{symbol} ABI is wrong or not a qualified constant-return leaf")

    if not import_rva or import_size < 20:
        raise VerificationError(f"{path.name} has no PE import directory")
    imports: dict[str, tuple[str, ...]] = {}
    descriptor = rva_offset(import_rva, 20)
    for _ in range(min(import_size // 20, 4096)):
        original_thunk, timestamp, forwarder, name_rva, first_thunk = unpack("<IIIII", descriptor)
        descriptor += 20
        if not any((original_thunk, timestamp, forwarder, name_rva, first_thunk)):
            break
        dll = c_string(name_rva).lower()
        thunk_rva = original_thunk or first_thunk
        symbols = []
        for index in range(65536):
            value = unpack("<Q", rva_offset(thunk_rva + index * 8, 8))[0]
            if value == 0:
                break
            if value & (1 << 63):
                symbols.append(f"ordinal:{value & 0xffff}")
            else:
                symbols.append(c_string(value + 2))
        else:
            raise VerificationError(f"{path.name} has an unterminated PE import thunk")
        imports[dll] = tuple(sorted(symbols))
    else:
        raise VerificationError(f"{path.name} has an unterminated PE import directory")
    if not imports:
        raise VerificationError(f"{path.name} has an empty PE import directory")
    return {
        "machine": "pe32plus-x86-64",
        "exports": exports,
        "dependencies": tuple(sorted(imports)),
        "import_symbols": imports,
    }


def verify_geometry_core_identity(path: Path) -> dict[str, object]:
    identity = inspect_pe_dll(path)
    exports = identity["exports"]
    dependencies = set(identity["dependencies"])
    public_exports = tuple(name for name in exports
                           if name.startswith("narwhal_geometry_core_"))
    generated_exports = tuple(name for name in exports
                              if not name.startswith("narwhal_geometry_core_"))
    if tuple(sorted(public_exports)) != tuple(sorted(GEOMETRY_CORE_EXPORTS)):
        raise VerificationError(f"Windows geometry-core public exports differ: {public_exports}")
    if not all(GEOMETRY_ALLOWED_MSVC_EXPORT.fullmatch(name) for name in generated_exports):
        raise VerificationError(
            f"Windows geometry-core has unexpected non-ABI exports: {generated_exports}")
    missing = [prefix for prefix in GEOMETRY_REQUIRED_OCCT_IMPORT_PREFIXES
               if not any(name.startswith(prefix) and name.endswith(".dll")
                          for name in dependencies)]
    if missing:
        raise VerificationError(
            "Windows geometry core lacks hashed pinned-OCCT imports: " + ", ".join(missing))
    unpinned = sorted(name for name in dependencies
                      if name.lower().startswith("tk") and "-" not in name)
    if unpinned:
        raise VerificationError(
            "Windows geometry core imports unpinned OCCT DLL names: " + ", ".join(unpinned))
    return identity


def verify_platform_core_identity(path: Path) -> dict[str, object]:
    identity = inspect_pe_dll(path)
    exports = identity["exports"]
    dependencies = set(identity["dependencies"])
    symbols = {symbol.lower() for names in identity["import_symbols"].values() for symbol in names}
    if exports != PLATFORM_CORE_EXPORTS:
        raise VerificationError(f"Windows platform-core exports differ: {exports}")
    missing = PLATFORM_REQUIRED_IMPORTS - dependencies
    if missing:
        raise VerificationError("Windows platform core lacks native dialog imports: " + ", ".join(sorted(missing)))
    forbidden_dlls = dependencies & FORBIDDEN_LAUNCH_DLLS
    forbidden_symbols = symbols & FORBIDDEN_LAUNCH_IMPORTS
    if forbidden_dlls or forbidden_symbols:
        found = sorted(forbidden_dlls | forbidden_symbols)
        raise VerificationError("Windows platform core imports forbidden shell/process launch API: " + ", ".join(found))
    return identity


def metadata_version(site: Path, distribution: str) -> str | None:
    wanted = distribution.lower().replace("_", "-")
    for metadata in site.glob("*.dist-info/METADATA"):
        fields = {}
        for line in metadata.read_text(encoding="utf-8", errors="replace").splitlines():
            if ": " in line:
                key, value = line.split(": ", 1)
                if key in {"Name", "Version"} and key not in fields:
                    fields[key] = value
        if fields.get("Name", "").lower().replace("_", "-") == wanted:
            return fields.get("Version")
    return None


def verify_ui_core_identity(path: Path) -> dict[str, object]:
    # Static cross-host evidence only; State88 is executed by the Windows build
    # probe and bound through the source receipt, not inferred from PE opcodes.
    identity = inspect_pe_dll(path, constant_exports={
        "narwhal_editor_abi": 1, "narwhal_popup_abi": 1,
        "narwhal_transcript_abi": 1, "narwhal_transcript_capabilities": 7,
        "narwhal_ui_cmdbar_abi": 1, "narwhal_ui_completion_abi": 1,
        "narwhal_ui_content_abi": 1, "narwhal_ui_keymap_policy_abi": 1,
        "narwhal_ui_curve_pass_abi": 1, "narwhal_ui_grid_render_abi": 1,
        "narwhal_ui_sidebar_layout_abi": 1, "narwhal_ui_library_panel_abi": 1,
        "narwhal_ui_statusbar_abi": 1,
        "narwhal_ui_object_properties_abi": 1,
        "narwhal_ui_grid_settings_abi": 1,
        "narwhal_ui_rebuild_popup_abi": 1,
        "narwhal_ui_report_panel_abi": 1,
        "narwhal_ui_snap_marker_abi": 1,
        "narwhal_ui_picture_ghost_abi": 1,
        "narwhal_ui_preview_pass_abi": 1,
        "narwhal_ui_grip_visibility_abi": 1,
        "narwhal_ui_hover_highlight_abi": 1,
        "narwhal_ui_sweep_marker_abi": 1,
        "narwhal_ui_gumball_widget_abi": 1,
        "narwhal_ui_right_dock_abi": 1,
        "narwhal_ui_text_layout_abi": 1,
        "narwhal_ui_theme_abi": 1, "narwhal_ui_ai_panel_abi": 1,
        "narwhal_ui_nav_abi": 1, "narwhal_ui_text_layout_abi": 1,
        "narwhal_ui_orbit_pivot_abi": 1, "narwhal_ui_text_layout_abi": 1,
        "narwhal_ui_curve_pass_abi": 1, "narwhal_ui_layers_panel_abi": 1,
        "narwhal_ui_popup_paint_abi": 1, "narwhal_ui_text_layout_abi": 1,
        "narwhal_ui_theme_abi": 1,
        "narwhal_ui_theme_abi": 1, "narwhal_ui_toolbar_abi": 1,
        "narwhal_ui_viewport_chrome_abi": 1,
        "narwhal_ui_curve_pass_abi": 1, "narwhal_ui_text_layout_abi": 1,
        "narwhal_ui_theme_abi": 1, "narwhal_ui_selection_gesture_abi": 1,
        "narwhal_ui_curve_pass_abi": 1, "narwhal_ui_pointer_abi": 1,
        "narwhal_ui_text_layout_abi": 1, "narwhal_ui_theme_abi": 1,
    })
    if identity["exports"] != UI_CORE_EXPORTS:
        raise VerificationError("Windows ui-core lacks the exact editor/popup/transcript/content ABI exports")
    return identity


def verify_ui_core_copies(root: Path) -> None:
    runtime = root / NATIVE_COMPONENT_PATHS["narwhal_ui_core.dll"]
    adjacent = root / UI_CORE_ADJACENT
    for path in (runtime, adjacent):
        if not path.is_file() or path.is_symlink():
            raise VerificationError(f"missing regular ui-core DLL: {path}")
    if sha256(runtime) != sha256(adjacent):
        raise VerificationError("ui-core runtime/adjacent copies differ")


def ui_core_record(root: Path, source: Path) -> dict:
    verify_ui_core_copies(root)
    library = root / NATIVE_COMPONENT_PATHS["narwhal_ui_core.dll"]
    try:
        verify_ui_core_source(library.parent, source, library.name)
    except ValueError as error:
        raise VerificationError(str(error)) from error
    identity = verify_ui_core_identity(library)
    return {**UI_CORE_IDENTITY, "machine": identity["machine"]}


def verify_application_core_identity(path: Path) -> dict[str, object]:
    identity = inspect_pe_dll(path, constant_exports={
        "narwhal_session_abi": APPLICATION_CORE_ABI,
        "narwhal_history_abi": APPLICATION_CORE_HISTORY_ABI,
        "narwhal_load_jobs_abi": 1,
        "narwhal_save_jobs_abi": 1,
        "narwhal_runtime_hash_abi": 1,
        "narwhal_clipboard_envelope_abi": 1,
        "narwhal_recent_files_abi": 1,
        "narwhal_object_registry_abi": APPLICATION_CORE_REGISTRY_ABI,
        "narwhal_object_observation_abi": APPLICATION_CORE_OBSERVATION_ABI,
    })
    expected = tuple(sorted(APPLICATION_CORE_EXPORTS + APPLICATION_CORE_REGISTRY_EXPORTS))
    if identity["exports"] != expected:
        found = set(identity["exports"])
        missing = sorted(set(expected) - found)
        unexpected = sorted(found - set(expected))
        detail = (f"missing {missing}, unexpected {unexpected}" if missing or unexpected
                  else "duplicate export names")
        raise VerificationError(
            f"Windows application core lacks the exact session/history/registry ABI exports ({detail})")
    return identity


def verify_application_core_source(root: Path, source: Path) -> dict:
    from build_linux_native import inventory as source_inventory
    try:
        path = root / APPLICATION_CORE_SOURCE
        if path.is_symlink():
            raise VerificationError("linked application-core source receipt")
        receipt = json.loads(path.read_text(encoding="utf-8"))
        expected = {"inputs": source_inventory(source, "application_core"),
                    "sha256": sha256(root / NATIVE_COMPONENT_PATHS["narwhal_application_core.dll"]),
                    "abi": APPLICATION_CORE_ABI,
                    "history_abi": APPLICATION_CORE_HISTORY_ABI}
        if receipt != expected:
            raise VerificationError("application-core source/ABI/binary receipt differs")
    except (OSError, ValueError) as exc:
        raise VerificationError(f"cannot bind application-core source: {exc}") from exc
    return receipt


def verify_application_core_copies(root: Path) -> None:
    runtime = root / NATIVE_COMPONENT_PATHS["narwhal_application_core.dll"]
    adjacent = root / APPLICATION_CORE_ADJACENT
    for path in (runtime, adjacent):
        if not path.is_file() or path.is_symlink():
            raise VerificationError(f"missing regular application-core DLL: {path}")
    if sha256(runtime) != sha256(adjacent):
        raise VerificationError("application-core runtime/adjacent copies differ")


def verify_pure_core_identity(path: Path) -> dict[str, object]:
    """Require owned exports cross-host; execute semantics on native Windows.

    Stable core-ABI-1 rebuild/blend/unit functions are required exports, not constant
    identity leaves. Only actual version functions belong in constant_exports.
    """
    identity = inspect_pe_dll(path, constant_exports={
        "narwhal_pure_core_abi_version": 1, "narwhal_pure_core_parse_abi": 2,
        "narwhal_pure_core_calc_abi2": 2, "narwhal_pure_core_bearing_abi2": 2,
        "narwhal_pure_core_coords_owned_abi1": 1,
        "narwhal_pure_core_svgpath_owned_version": 14, "narwhal_pure_core_alias_identity": 1,
        "narwhal_pure_core_dxf_owned_abi_version": 2,
        "narwhal_pure_core_dxf_reader24_abi_version": 1,
        "narwhal_pure_core_divide_abi_version": 1,
    })
    if any(identity["exports"].count(name) != 1 for name in PURE_CORE_PARSE_EXPORTS):
        raise VerificationError("Windows pure-core lacks required parser ABI exports")
    if any(identity["exports"].count(name) != 1 for name in PURE_CORE_RETIREMENT_EXPORTS):
        raise VerificationError("Windows pure-core lacks required retirement ABI exports")
    for name in ("narwhal_pure_core_curve_curve_record_hits", "narwhal_pure_core_nearest_on_polyline", "narwhal_pure_core_line_samples", "narwhal_pure_core_polyline_samples", "narwhal_pure_core_polycurve_samples", "narwhal_pure_core_brep_edge_samples", "narwhal_pure_core_remove_join_cv_v1",
                 "narwhal_pure_core_offset_fit", "narwhal_pure_core_surface_offset", "narwhal_pure_core_surface_grid", "narwhal_pure_core_surface_display_params", "narwhal_pure_core_dxf_approx_points", "narwhal_pure_core_planar_area_centroid",
                 "narwhal_pure_core_curve_plane_v1", "narwhal_pure_core_closed_curve_area_v1", "narwhal_pure_core_combine_centroids_v1", "narwhal_pure_core_angle_between_v1",
                 "narwhal_pure_core_divide_abi_version", "narwhal_pure_core_divide_polyline_v1",
                 "narwhal_pure_core_sweep_rail_stations_v1", "narwhal_pure_core_sweep1_frames_v1", "narwhal_pure_core_sweep2_frames_v1",
                 "narwhal_pure_core_conic_net_v1"):
        if identity["exports"].count(name) != 1:
            raise VerificationError("Windows pure-core lacks additive curve record/nearest export: " + name)
    if sys.platform == "win32":
        try:
            probe_pure_core_parser(path)
            probe_pure_core_retirement(path)
        except ValueError as exc:
            raise VerificationError(str(exc)) from exc
    return identity


def pure_core_record(path: Path) -> dict:
    identity = verify_pure_core_identity(path)
    # No claim of semantic execution in a cross-host manifest.
    return {"abi": 1, "parse_abi": 2, "machine": identity["machine"],
            "exports": list(identity["exports"])}


def verify_automation_core_identity(path: Path) -> dict[str, object]:
    identity = inspect_pe_dll(path)
    if set(identity["exports"]) != {"narwhal_workflow_abi", "narwhal_workflow_api_revision", "narwhal_workflow_json"}:
        raise VerificationError("Windows automation library lacks the exact workflow ABI")
    return identity


def verify_exact_save_helper(root: Path, record: object) -> None:
    """The packaged exact-save helper is bound to its manifest record and openNURBS license."""
    helper = root / EXACT_SAVE_HELPER
    license_text = root / EXACT_SAVE_LICENSE
    for path in (helper, license_text):
        if not path.is_file() or path.is_symlink():
            raise VerificationError(f"missing regular exact-save helper input: {path.name}")
    data = helper.read_bytes()
    if (not isinstance(record, dict) or record.get("size") != len(data)
            or record.get("sha256") != sha256(helper)
            or record.get("license_sha256") != sha256(license_text)):
        raise VerificationError("invalid packaged exact-save helper record")
    if not data.startswith(b"MZ") or EXACT_SAVE_PROTOCOL.encode("ascii") not in data:
        raise VerificationError("packaged exact-save helper lacks the ONBREP 1 identity")
    protocol = record.get("protocol")
    if protocol is not None and (not isinstance(protocol, str) or not (
            protocol == EXACT_SAVE_PROTOCOL or protocol.startswith(EXACT_SAVE_PROTOCOL + " "))):
        raise VerificationError("exact-save helper record names the wrong protocol")


def verify_document_observer(root: Path, record: object) -> None:
    """The packaged document observer is a PE module bound to its manifest record."""
    library = root / DOCUMENT_OBSERVER_LIBRARY
    receipt = root / DOCUMENT_OBSERVER_RECEIPT
    for path in (library, receipt):
        if not path.is_file() or path.is_symlink():
            raise VerificationError(f"missing regular document observer file: {path.name}")
    if not isinstance(record, dict) or record.get("sha256") != sha256(library):
        raise VerificationError("document observer record does not match the packaged library")
    if DOCUMENT_OBSERVER_EXPORT not in inspect_pe_dll(library)["exports"]:
        raise VerificationError("packaged document observer lacks its Python module export")


def verify_runtime_appicon(path: Path) -> None:
    # Python only transports paths; Rust owns bounded PE/resource admission.
    from source_tools import _rpc, AuditError
    try:
        _rpc("pe_appicon", path=path)
    except AuditError as exc:
        raise VerificationError(str(exc)) from exc


def verify_directory(root: Path, args: argparse.Namespace) -> None:
    manifest_path = root / "windows-release-manifest.json"
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise VerificationError(f"cannot read Windows release manifest: {exc}") from exc
    expected_identity = {
        "schema": 1, "product": PRODUCT, "version": args.expected_version,
        "prerelease": True, "platform": PLATFORM, "package_format": FORMAT,
        "narwhal_source_revision": args.expected_source_revision,
    }
    for key, value in expected_identity.items():
        if manifest.get(key) != value:
            raise VerificationError(f"manifest {key}: expected {value!r}, got {manifest.get(key)!r}")
    if manifest.get("runtime_source_revision") != "d13f752e3b9c4f8c261cda552b1021f8bcc0382c":
        raise VerificationError("Windows runtime is not the pinned Blender source revision")
    actual = inventory(root)
    validate_paths(root, actual)
    if manifest.get("inventory") != actual:
        raise VerificationError("Windows package inventory/hash manifest does not match")
    native_components = manifest.get("native_components")
    if not isinstance(native_components, dict) or set(native_components) != {
            *NATIVE_COMPONENT_PATHS, DOCUMENT_OBSERVER_RECORD}:
        raise VerificationError("Windows manifest lacks the exact native component set")
    for field in ("runtime_binary_sha256", "launcher_sha256", "launcher_source_sha256"):
        if not isinstance(manifest.get(field), str) or not SHA_RE.fullmatch(manifest[field]):
            raise VerificationError(f"manifest has invalid {field}")
    if sha256(root / "runtime/blender.exe") != manifest["runtime_binary_sha256"]:
        raise VerificationError("runtime executable hash does not match manifest")
    verify_runtime_appicon(root / "runtime/blender.exe")
    if sha256(root / "Narwhal3D.exe") != manifest["launcher_sha256"]:
        raise VerificationError("launcher hash does not match manifest")
    launcher_source = Path(__file__).resolve().parents[1] / "packaging/windows/narwhal3d_launcher.c"
    if sha256(launcher_source) != manifest["launcher_source_sha256"]:
        raise VerificationError("launcher source hash does not match public source")
    require_bytes(
        root / "Narwhal3D.exe",
        (
            "Narwhal 3D".encode("utf-16le"),
            "Narwhal3D.exe".encode("utf-16le"),
            "NARWHAL3D_VERSION".encode("utf-16le"),
            "NARWHAL3D_PACKAGE_PATH".encode("utf-16le"),
            args.expected_version.encode("utf-16le"),
        ),
        "Narwhal launcher")
    verify_application_core_copies(root)
    verify_application_core_source(root, Path(__file__).resolve().parents[1])
    for filename, relative_path in NATIVE_COMPONENT_PATHS.items():
        path = root / relative_path
        record = native_components[filename]
        data = path.read_bytes()
        if (not isinstance(record, dict) or record.get("sha256") != sha256(path)
                or record.get("size") != path.stat().st_size or not data.startswith(b"MZ")):
            raise VerificationError(f"invalid packaged native component: {filename}")
        if filename == "narwhal-welcome.exe":
            markers = (b"--runtime is required", b"--bootstrap is required",
                       b"NARWHAL3D_WELCOME_REQUEST", b"NARWHAL3D_VERSION",
                       b"releases?per_page=20", b"download sha256 does not match",
                       b"Update ZIP expands beyond the safe limit")
            if record.get("launch_contract") != 1 or not all(marker in data for marker in markers):
                raise VerificationError("Windows native welcome lacks its launch/request contract")
        if filename == "narwhal_ui_core.dll":
            expected_ui = ui_core_record(root, Path(__file__).resolve().parents[1])
            if any(record.get(key) != value for key, value in expected_ui.items()):
                raise VerificationError("Windows ui-core manifest identity differs")
        if filename == "narwhal_pure_core.dll":
            if any(record.get(key) != value for key, value in pure_core_record(path).items()):
                raise VerificationError("Windows pure-core parser manifest identity differs")
        if filename == "narwhal_application_core.dll":
            identity = verify_application_core_identity(path)
            if (record.get("abi") != APPLICATION_CORE_ABI
                    or record.get("history_abi") != APPLICATION_CORE_HISTORY_ABI
                    or record.get("exports") != list(identity["exports"])
                    or record.get("machine") != identity["machine"]):
                raise VerificationError("Windows application-core manifest identity differs")
        if filename == "narwhal_automation.dll":
            identity = verify_automation_core_identity(path)
            if record.get("exports") != list(identity["exports"]) or record.get("machine") != identity["machine"]:
                raise VerificationError("Windows automation manifest identity differs")
        if filename == "narwhal_geometry_core.dll":
            identity = verify_geometry_core_identity(path)
            expected_identity = {
                "abi": GEOMETRY_CORE_ABI,
                "machine": identity["machine"],
                "exports": list(identity["exports"]),
                "dependencies": list(identity["dependencies"]),
                "real_bintools_move": "airtight",
            }
            for key, expected in expected_identity.items():
                if record.get(key) != expected:
                    raise VerificationError(f"Windows geometry-core manifest {key} differs")
        if filename == "narwhal_platform_core.dll":
            identity = verify_platform_core_identity(path)
            expected_identity = {
                "abi": PLATFORM_CORE_ABI,
                "machine": identity["machine"],
                "exports": list(identity["exports"]),
                "dependencies": list(identity["dependencies"]),
            }
            for key, expected in expected_identity.items():
                if record.get(key) != expected:
                    raise VerificationError(f"Windows platform-core manifest {key} differs")
        if filename == "narwhal-cdr-multiversion.exe" and (
                record.get("protocol") != CDR_MULTIVERSION_PROTOCOL
                or CDR_MULTIVERSION_PROTOCOL.encode("ascii") not in data):
            raise VerificationError("Windows multi-version CDR helper has the wrong protocol")
        if filename == "narwhal-picture-trace.exe" and (
                b"narwhal-picture-trace: " not in data or b"--offset-in" not in data):
            # TracePicture runs this helper; 0.4.11 shipped without it.
            raise VerificationError("Windows picture tracer is missing or not the TracePicture helper")
        if (filename == "narwhal-converter-supervisor.exe"
                and record.get("memory_limit_probe_mib") != 64):
            raise VerificationError(
                "Windows converter supervisor lacks executed memory-limit evidence")
        if filename == "narwhal-document-core.exe":
            if (record.get("protocol") != DOCUMENT_CORE_PROTOCOL
                    or DOCUMENT_CORE_PROTOCOL.encode("ascii") not in data):
                raise VerificationError("Windows Narwhal document core has the wrong protocol")
            try:
                from verify_document_core import source_aggregate
                expected_source = source_aggregate()
            except Exception as exc:  # noqa: BLE001
                raise VerificationError(f"cannot bind document-core source: {exc}") from exc
            if record.get("source_aggregate_sha256") != expected_source:
                raise VerificationError("Windows document core is not bound to current source")
    verify_document_observer(root, native_components.get(DOCUMENT_OBSERVER_RECORD))
    verify_exact_save_helper(root, manifest.get("exact_save_helper"))
    require_bytes(
        root / "runtime/blender.exe",
        (b"Narwhal 3D quit", b" - Narwhal 3D"),
        "native runtime")
    site = root / "runtime/5.2/python/lib/site-packages"
    expected_distributions = {
        "rhino3dm": "8.35.0",
        "cadquery-ocp-novtk": "8.0.1.0.0",
        "cadquery-ocp-proxy": "8.0.1.0.0",
    }
    for name, version in expected_distributions.items():
        if metadata_version(site, name) != version:
            raise VerificationError(f"wrong or missing bundled distribution: {name} {version}")
    if manifest.get("excluded_components") != ["optional-converters", "installer-file-associations"]:
        raise VerificationError("Windows release exclusion policy is absent or altered")
    validation = manifest.get("validation")
    if not isinstance(validation, dict) or validation.get("windows_packaged_headless_bootstrap") is not True:
        raise VerificationError("Windows packaged headless-bootstrap evidence is absent")
    if validation.get("physical_gpu_real_window") is not False or validation.get("code_signed") is not False:
        raise VerificationError("Windows preview overclaims physical-GPU or signing status")
    verify_public_source(root, args.expected_source_revision)


def safe_zip_members(archive: zipfile.ZipFile, expected_root: str) -> None:
    for info in archive.infolist():
        path = PurePosixPath(info.filename)
        if path.is_absolute() or ".." in path.parts or not path.parts or path.parts[0] != expected_root:
            raise VerificationError(f"unsafe/unexpected ZIP path: {info.filename}")
        mode = (info.external_attr >> 16) & 0o170000
        if mode == 0o120000:
            raise VerificationError(f"ZIP contains a symlink: {info.filename}")
    bad = archive.testzip()
    if bad:
        raise VerificationError(f"ZIP CRC failed: {bad}")


def verify_zip(path: Path, args: argparse.Namespace) -> None:
    expected_name = f"Narwhal_3D-{args.expected_version}-Windows-x86_64.zip"
    if path.name != expected_name:
        raise VerificationError(f"expected ZIP name {expected_name}, got {path.name}")
    sidecar = path.with_name(path.name + ".sha256")
    if not sidecar.is_file():
        raise VerificationError("Windows ZIP checksum sidecar is missing")
    expected_line = f"{sha256(path)}  {path.name}"
    if sidecar.read_text(encoding="ascii").strip() != expected_line:
        raise VerificationError("Windows ZIP checksum sidecar does not match")
    root_name = path.name.removesuffix(".zip")
    with zipfile.ZipFile(path) as archive:
        safe_zip_members(archive, root_name)
        with tempfile.TemporaryDirectory(prefix="narwhal3d-windows-verify-") as temporary:
            archive.extractall(temporary)
            verify_directory(Path(temporary) / root_name, args)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("--expected-version", required=True)
    parser.add_argument("--expected-source-revision", required=True)
    args = parser.parse_args()
    try:
        validate_preview_version(args.expected_version)
        if args.release.is_dir():
            verify_directory(args.release.resolve(), args)
        else:
            verify_zip(args.release.resolve(), args)
        print(f"verified Narwhal 3D {args.expected_version} Windows x86_64 prerelease")
        return 0
    except (ValueError, VerificationError, OSError, zipfile.BadZipFile) as exc:
        print(f"verify_windows_release.py: error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
