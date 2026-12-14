#!/usr/bin/env python3
"""Verify Narwhal 3D Linux AppDir and AppImage release artifacts."""

from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import sys
import tempfile
from typing import Any

from build_linux_native import UI_CORE_IDENTITY, probe_ui_core, inventory as native_source_inventory, probe_geometry_core_join, probe_command_session, geometry_source_inventory, GEOMETRY_CORE_EXPORTS, GEOMETRY_CORE_REQUIRED_CAPABILITIES
from check_pure_core import PURE_CORE_PARSE_IDENTITY, probe_pure_core_parser, probe_pure_core_retirement, probe_pure_core_curve_record_hits, probe_pure_core_polyline_nearest, probe_pure_core_polyline_samples, probe_pure_core_remove_join_cv, probe_pure_core_polycurve_samples, probe_pure_core_offset_fit, probe_pure_core_surface_offset, probe_pure_core_surface_grid, probe_pure_core_surface_display, probe_pure_core_dxf_approx, probe_pure_core_planar_area

from release_policy import (
    MAX_HOST_GLIBC, format_glibc, glibc_versions, scan_runtime_glibc,
    validate_preview_version,
)


PRODUCT = "Narwhal 3D"
PLATFORM = "linux-x86_64"
PACKAGE_FORMAT = "appimage"
RUNTIME_FLAVOR = "native-narwhal-runtime"
BLENDER_VERSION = "5.2.2"
BLENDER_SOURCE_COMMIT = "d13f752e3b9c4f8c261cda552b1021f8bcc0382c"
RUNTIME_BUILD_EPOCH_KEY = "build_source_date_epoch"
APPIMAGETOOL_VERSION = "1.9.1"
APPIMAGETOOL_SHA256 = "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
APPIMAGE_RUNTIME_VERSION = "20251108"
APPIMAGE_RUNTIME_SHA256 = "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
APP_ROOT_RELATIVE = Path("usr/lib/narwhal3d")
RUNTIME_RELATIVE = Path("tools/blender-patched")
NATIVE_COMPONENT_RELATIVE = Path("runtime/linux-x86_64/bin")
OCCT_LIB_RELATIVE = Path("5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs")
CDR_MULTIVERSION_PROTOCOL = "narwhal-cdr-multiversion 1 tracedraw 821ba154 read 16-18 write 17"
DOCUMENT_CORE_PROTOCOL = "narwhal-document-core 1"
NATIVE_COMPONENTS = (
    "libnarwhal_cdr_core.so", "libnarwhal_geometry_core.so",
    "libnarwhal_platform_core.so", "libnarwhal_pure_core.so",
    "libnarwhal_selection_core.so", "narwhal-converter-supervisor",
    "narwhal-cdr-multiversion", "narwhal-document-core", "narwhal-welcome",
    "libnarwhal_automation.so", "narwhal-automation",
    "libnarwhal_application_core.so", "libnarwhal_ui_core.so",
    "narwhal-picture-trace", "narwhal-picture-pdf", "narwhal-library-core",
)
PACKAGED_ACCELERATORS = (
    "libnarwhal_geometry_core.so", "libnarwhal_platform_core.so",
    "libnarwhal_pure_core.so", "libnarwhal_selection_core.so",
    "libnarwhal_application_core.so", "libnarwhal_ui_core.so",
)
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
NATIVE_LIBRARY_ABIS = {
    "libnarwhal_application_core.so": ("narwhal_session_abi", 1),
    "libnarwhal_automation.so": ("narwhal_workflow_abi", 1),
    "libnarwhal_cdr_core.so": ("narwhal_cdr_abi_version", 3),
    "libnarwhal_geometry_core.so": ("narwhal_geometry_core_abi_version", 4),
    "libnarwhal_platform_core.so": ("narwhal_platform_core_abi_version", 1),
    "libnarwhal_pure_core.so": ("narwhal_pure_core_abi_version", 1),
    "libnarwhal_selection_core.so": ("narwhal_selection_core_abi_version", 1),
}
MANIFEST_RELATIVE = PurePosixPath("usr/lib/narwhal3d/packaging/release-manifest.json")
LOCK_RELATIVE = APP_ROOT_RELATIVE / "packaging/linux-x86_64.lock.json"
FORBIDDEN_PARTS = {"vendor", "More_Data", "ExamplePhotos", ".git", "bug_reports", "artifacts"}
EXCLUDED_APP_FILES = {
    PurePosixPath("usr/lib/narwhal3d/narwhal3d/kernel/brep_writer.cpp"),
}
EXCLUDED_APP_TREE = PurePosixPath("usr/lib/narwhal3d/narwhal3d/kernel/bin")
#: The only file allowed below kernel/bin: the exact-save helper, bound to its manifest record.
EXACT_SAVE_HELPER = EXCLUDED_APP_TREE / "brep_writer-linux-x86_64"
EXACT_SAVE_LICENSE = PurePosixPath("usr/lib/narwhal3d/licenses/openNURBS-LICENSE.txt")
EXACT_SAVE_PROTOCOL = "brep_writer ONBREP 1"
DISTRIBUTIONS = {
    "rhino3dm": "8.35.0",
    "cadquery-ocp-novtk": "8.0.1.0.0",
    "cadquery-ocp-proxy": "8.0.1.0.0",
}
REQUIRED_ARTIFACT_IDS = {"appimagetool", "appimage-runtime", "blender-runtime", *DISTRIBUTIONS}
REVISION_RE = re.compile(r"[0-9a-f]{40}\Z")
SHA256_RE = re.compile(r"[0-9a-f]{64}\Z")
JsonObject = dict[str, Any]

REQUIRED_NOTICE_PATHS = {
    "usr/lib/narwhal3d/LICENSE",
    "usr/lib/narwhal3d/THIRD_PARTY_NOTICES",
    "usr/lib/narwhal3d/licenses",
    "usr/lib/narwhal3d/licenses/GPL-3.0-or-later.txt",
    "usr/lib/narwhal3d/licenses/rhino3dm-MIT.txt",
    "usr/lib/narwhal3d/licenses/OCP-Apache-2.0.txt",
    "usr/lib/narwhal3d/licenses/LGPL-2.1-or-later.txt",
    "usr/lib/narwhal3d/licenses/OCCT-exception-1.0.txt",
    "usr/lib/narwhal3d/licenses/AppImage-MIT.txt",
    "usr/lib/narwhal3d/licenses/openNURBS-LICENSE.txt",
    "usr/lib/narwhal3d/licenses/TraceDraw-MIT.txt",
    "usr/lib/narwhal3d/licenses/TraceDraw-Rust-Dependencies.txt",
    "usr/lib/narwhal3d/licenses/Native-Rust-Dependencies.txt",
    "usr/lib/narwhal3d/licenses/PictureTrace-Rust-Dependencies.txt",
    "usr/lib/narwhal3d/licenses/VectorCraft-MIT.txt",
    "usr/lib/narwhal3d/licenses/VectorCraft-Apache-2.0.txt",
    "usr/lib/narwhal3d/licenses/VectorCraft-NOTICE.txt",
    "usr/lib/narwhal3d/licenses/CPython-PSF-License.txt",
    "usr/lib/narwhal3d/licenses/application_core-OPENNURBS.txt",
    "usr/lib/narwhal3d/licenses/PDF-Poppler-NOTICE.txt",
}
REQUIRED_PATHS = {
    *REQUIRED_NOTICE_PATHS,
    ".DirIcon",
    "AppRun",
    "narwhal3d.desktop",
    "narwhal3d.png",
    "usr",
    "usr/lib",
    "usr/lib/narwhal3d",
    "usr/lib/narwhal3d/narwhal3d.sh",
    "usr/lib/narwhal3d/narwhal3d",
    "usr/lib/narwhal3d/launch/bootstrap.py",
    "usr/lib/narwhal3d/narwhal3d/kernel/bin/brep_writer-linux-x86_64",
    "usr/lib/narwhal3d/launch/check_native.py",
    "usr/lib/narwhal3d/launch/narwhal3d.desktop.in",
    "usr/lib/narwhal3d/launch/narwhal3d-3dm.xml",
    "usr/lib/narwhal3d/launch/narwhal3d.png",
    "usr/lib/narwhal3d/packaging/linux-x86_64.lock.json",
    "usr/lib/narwhal3d/packaging/README.md",
    "usr/lib/narwhal3d/packaging/NOTICES.md",
    "usr/lib/narwhal3d/tools/blender-patched/blender",
    "usr/lib/narwhal3d/tools/blender-patched/5.2/python/bin/python3.13",
    "usr/lib/narwhal3d/tools/blender-patched/.narwhal3d-native-runtime.json",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_ui_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_ui_core.so",

    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_application_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_application_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_automation.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-automation",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_cdr_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_geometry_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_platform_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_pure_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/libnarwhal_selection_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_geometry_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_platform_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_pure_core.so",
    "usr/lib/narwhal3d/narwhal3d/native/libnarwhal_selection_core.so",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-converter-supervisor",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-cdr-multiversion",
    "usr/lib/narwhal3d/runtime/linux-x86_64/bin/narwhal-document-core",
}


class VerificationError(RuntimeError):
    """The AppDir or AppImage is incomplete, tampered with, or unsafe."""


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def binary_contains(path: Path, marker: bytes) -> bool:
    """Search a large binary for an exact native-branding marker."""
    overlap = b""
    with path.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            data = overlap + chunk
            if marker in data:
                return True
            overlap = data[-max(0, len(marker) - 1):]
    return False


def validate_optional_epoch(value: object, description: str) -> int | None:
    """Return an optional nonnegative epoch while rejecting booleans and strings."""
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise VerificationError(f"{description} must be null or a nonnegative integer")
    return value


def read_json(path: Path, description: str) -> JsonObject:
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise VerificationError(f"cannot read {description} {path}: {exc}") from exc
    if not isinstance(value, dict):
        raise VerificationError(f"{description} must be a JSON object: {path}")
    return value


def is_excluded_app_payload(path: PurePosixPath) -> bool:
    """Return whether an AppDir-relative path is forbidden private payload."""
    return path in EXCLUDED_APP_FILES or (
        path not in {EXCLUDED_APP_TREE, EXACT_SAVE_HELPER} and path.is_relative_to(EXCLUDED_APP_TREE)
    )


def checked_relative(value: str) -> PurePosixPath:
    """Parse a canonical, AppDir-relative manifest path."""
    if not value or value.startswith("/") or "\\" in value:
        raise VerificationError(f"unsafe manifest path: {value!r}")
    path = PurePosixPath(value)
    if path.as_posix() != value or value in {".", ".."} or ".." in path.parts:
        raise VerificationError(f"non-canonical manifest path: {value!r}")
    if FORBIDDEN_PARTS.intersection(path.parts):
        raise VerificationError(f"forbidden private path in release: {value}")
    if is_excluded_app_payload(path):
        raise VerificationError(f"excluded private application payload in release: {value}")
    tools_root = PurePosixPath("usr/lib/narwhal3d/tools")
    runtime_root = tools_root / "blender-patched"
    if path.is_relative_to(tools_root) and path != tools_root and not path.is_relative_to(runtime_root):
        raise VerificationError(f"unexpected tools payload in release: {value}")
    return path


def actual_inventory(appdir: Path) -> dict[str, JsonObject]:
    """Build the exact filesystem inventory recorded by the assembler."""
    result: dict[str, JsonObject] = {}
    root = appdir.resolve()
    licenses_root = PurePosixPath("usr/lib/narwhal3d/licenses")
    for path in sorted(appdir.rglob("*"), key=lambda item: item.relative_to(appdir).as_posix()):
        relative_text = path.relative_to(appdir).as_posix()
        relative = checked_relative(relative_text)
        if relative == MANIFEST_RELATIVE:
            continue
        info = path.lstat()
        entry: JsonObject = {"path": relative_text, "mode": f"{stat.S_IMODE(info.st_mode):04o}"}
        if stat.S_ISLNK(info.st_mode):
            if relative == EXCLUDED_APP_TREE:
                raise VerificationError("excluded kernel/bin path must not be a symlink")
            if relative.is_relative_to(licenses_root):
                raise VerificationError(f"symlink is not allowed in bundled licenses: {relative}")
            target_text = os.readlink(path)
            if os.path.isabs(target_text):
                raise VerificationError(f"absolute symlink: {relative} -> {target_text}")
            try:
                target = path.resolve(strict=True)
            except OSError as exc:
                raise VerificationError(f"broken symlink: {relative} -> {target_text}") from exc
            if not target.is_relative_to(root):
                raise VerificationError(f"symlink escapes AppDir: {relative} -> {target_text}")
            entry["type"] = "symlink"
            entry["target"] = target_text
        elif stat.S_ISDIR(info.st_mode):
            entry["type"] = "directory"
        elif stat.S_ISREG(info.st_mode):
            entry["type"] = "file"
            entry["size"] = info.st_size
            entry["sha256"] = sha256_file(path)
        else:
            raise VerificationError(f"unsupported filesystem entry: {relative}")
        result[relative_text] = entry
    return result


def expected_inventory(manifest: JsonObject) -> dict[str, JsonObject]:
    entries = manifest.get("inventory")
    if not isinstance(entries, list):
        raise VerificationError("release manifest inventory is not a list")
    result: dict[str, JsonObject] = {}
    for entry in entries:
        if not isinstance(entry, dict) or not isinstance(entry.get("path"), str):
            raise VerificationError("release manifest contains an invalid inventory entry")
        relative = checked_relative(entry["path"])
        if relative == MANIFEST_RELATIVE:
            raise VerificationError("release manifest must not recursively inventory itself")
        if entry["path"] in result:
            raise VerificationError(f"duplicate inventory path: {entry['path']}")
        result[entry["path"]] = entry
    return result


def verify_identity(manifest: JsonObject, args: argparse.Namespace) -> JsonObject:
    try:
        validate_preview_version(args.expected_version)
    except ValueError as exc:
        raise VerificationError(str(exc)) from exc
    if manifest.get("schema") != 1:
        raise VerificationError("unsupported release manifest schema")
    identity = manifest.get("identity")
    if not isinstance(identity, dict):
        raise VerificationError("release manifest has no identity object")
    expected = {
        "product": PRODUCT,
        "version": args.expected_version,
        "platform": PLATFORM,
        "package_format": PACKAGE_FORMAT,
        "app_root": APP_ROOT_RELATIVE.as_posix(),
        "runtime_flavor": RUNTIME_FLAVOR,
        "blender_version": BLENDER_VERSION,
        "runtime_source_commit": BLENDER_SOURCE_COMMIT,
        "appimagetool_version": APPIMAGETOOL_VERSION,
        "appimagetool_sha256": APPIMAGETOOL_SHA256,
        "appimage_runtime_version": APPIMAGE_RUNTIME_VERSION,
        "appimage_runtime_sha256": APPIMAGE_RUNTIME_SHA256,
        "source_revision": args.expected_source_revision.lower(),
        "max_host_glibc": format_glibc(MAX_HOST_GLIBC),
    }
    if args.expected_source_date_epoch is not None:
        expected["source_date_epoch"] = args.expected_source_date_epoch
    for key, value in expected.items():
        if identity.get(key) != value:
            raise VerificationError(f"release identity {key!r}: expected {value!r}, got {identity.get(key)!r}")
    source_date_epoch = identity.get("source_date_epoch")
    if isinstance(source_date_epoch, bool) or not isinstance(source_date_epoch, int) or source_date_epoch < 0:
        raise VerificationError("release identity has an invalid source_date_epoch")
    if "runtime_build_source_date_epoch" not in identity:
        raise VerificationError("release identity lacks runtime_build_source_date_epoch")
    validate_optional_epoch(
        identity.get("runtime_build_source_date_epoch"),
        "release identity runtime_build_source_date_epoch",
    )
    required_glibc = identity.get("runtime_required_glibc")
    parsed_glibc = glibc_versions(f"GLIBC_{required_glibc}") \
        if isinstance(required_glibc, str) else set()
    if len(parsed_glibc) != 1 or max(parsed_glibc) > MAX_HOST_GLIBC:
        raise VerificationError("release identity has an invalid runtime_required_glibc")
    for field in ("lock_sha256", "runtime_patch_aggregate_sha256", "runtime_binary_sha256"):
        value = identity.get(field)
        if not isinstance(value, str) or not SHA256_RE.fullmatch(value):
            raise VerificationError(f"release identity has an invalid {field}")
    build_timestamp = identity.get("runtime_build_timestamp_utc")
    if not isinstance(build_timestamp, str) or not build_timestamp.endswith("Z"):
        raise VerificationError("release identity has an invalid native runtime build timestamp")
    if manifest.get("excluded_components") != ["optional-converters"]:
        raise VerificationError("release exclusion policy is absent or altered")
    return identity


def lock_artifacts(lock: JsonObject) -> dict[str, JsonObject]:
    artifacts = lock.get("artifacts")
    if not isinstance(artifacts, list):
        raise VerificationError("bundled lock has no artifact list")
    result: dict[str, JsonObject] = {}
    for item in artifacts:
        if not isinstance(item, dict) or not isinstance(item.get("id"), str) or item["id"] in result:
            raise VerificationError("bundled lock contains an invalid or duplicate artifact")
        result[item["id"]] = item
    if set(result) != REQUIRED_ARTIFACT_IDS:
        raise VerificationError("bundled lock artifact set is incomplete or unexpected")
    return result


def verify_lock_and_markers(appdir: Path, identity: JsonObject) -> None:
    lock_path = appdir / LOCK_RELATIVE
    if not lock_path.is_file() or lock_path.is_symlink():
        raise VerificationError("bundled artifact lock is missing or is a symlink")
    raw_lock = lock_path.read_bytes()
    if hashlib.sha256(raw_lock).hexdigest() != identity["lock_sha256"]:
        raise VerificationError("bundled artifact lock hash does not match release identity")
    lock = read_json(lock_path, "artifact lock")
    if lock.get("schema") != 1 or lock.get("product") != PRODUCT or lock.get("platform") != PLATFORM:
        raise VerificationError("bundled lock has the wrong identity")
    development_runtime = lock.get("runtime")
    if not isinstance(development_runtime, dict) or development_runtime != {
        "purpose": "development-bootstrap-only",
        "flavor": "official-blender-runtime",
        "blender_version": BLENDER_VERSION,
        "bundle_path": "tools/blender-5.2.2-linux-x64",
    }:
        raise VerificationError("bundled lock must identify the official runtime as development-only")
    artifacts = lock_artifacts(lock)
    appimagetool = artifacts["appimagetool"]
    if (
        appimagetool.get("version") != APPIMAGETOOL_VERSION
        or appimagetool.get("filename") != "appimagetool-x86_64.AppImage"
        or appimagetool.get("sha256") != APPIMAGETOOL_SHA256
        or appimagetool.get("executable") is not True
    ):
        raise VerificationError("bundled appimagetool lock entry is not the required 1.9.1 artifact")
    appimage_runtime = artifacts["appimage-runtime"]
    if (
        appimage_runtime.get("kind") != "appimage-runtime"
        or appimage_runtime.get("version") != APPIMAGE_RUNTIME_VERSION
        or appimage_runtime.get("filename") != "runtime-x86_64"
        or appimage_runtime.get("sha256") != APPIMAGE_RUNTIME_SHA256
    ):
        raise VerificationError("bundled lock has the wrong AppImage type2 runtime")

    runtime = appdir / APP_ROOT_RELATIVE / RUNTIME_RELATIVE
    try:
        runtime_glibc, _glibc_path = scan_runtime_glibc(runtime)
    except RuntimeError as exc:
        raise VerificationError(str(exc)) from exc
    if format_glibc(runtime_glibc) != identity.get("runtime_required_glibc"):
        raise VerificationError("measured runtime GLIBC requirement differs from release identity")
    for official_marker in (".narwhal3d-runtime.json", ".narwhal3d-artifact.json"):
        if (runtime / official_marker).exists() or (runtime / official_marker).is_symlink():
            raise VerificationError(f"official development runtime marker is forbidden: {official_marker}")
    marker = read_json(runtime / ".narwhal3d-native-runtime.json", "native runtime provenance marker")
    if "source_date_epoch" in marker:
        raise VerificationError("native runtime marker uses deprecated ambiguous source_date_epoch")
    if RUNTIME_BUILD_EPOCH_KEY not in marker:
        raise VerificationError("native runtime marker lacks build_source_date_epoch")
    validate_optional_epoch(marker.get(RUNTIME_BUILD_EPOCH_KEY), "native build_source_date_epoch")
    marker_expected = {
        "schema": 1,
        "product": PRODUCT,
        "platform": PLATFORM,
        "runtime_flavor": RUNTIME_FLAVOR,
        "blender_version": BLENDER_VERSION,
        "blender_source_commit": BLENDER_SOURCE_COMMIT,
        "build_source_date_epoch": identity["runtime_build_source_date_epoch"],
        "build_timestamp_utc": identity["runtime_build_timestamp_utc"],
        "patch_aggregate_sha256": identity["runtime_patch_aggregate_sha256"],
        "binary_sha256": identity["runtime_binary_sha256"],
    }
    for key, value in marker_expected.items():
        if marker.get(key) != value:
            raise VerificationError(f"native runtime marker field {key!r} is inconsistent")
    patch_inputs = marker.get("patch_inputs")
    expected_names = sorted([
        "blender_patches/apply_app_drawn.py",
        "blender_patches/apply_cad_boundary_wires.py",
        "blender_patches/apply_deferred_first_present.py",
        "blender_patches/apply_narwhal3d_branding.py",
        "blender_patches/apply_preclose.rs",
        "blender_patches/apply_statusbar_height.rs",
        "blender_patches/apply_window_overlay.rs",
        "blender_patches/narwhal3d_app_icon.svg",
        "blender_patches/narwhal3d_window_icons.json",
        "blender_patches/apply_host_core.rs",
        "blender_patches/apply_native_startup.rs",
        "blender_patches/apply_native_painter.rs",
        "blender_patches/native_painter/WM_narwhal_painter.hh",
        "blender_patches/native_painter/wm_narwhal_painter.cc",
        "blender_patches/native_painter/bpy_narwhal_painter.hh",
        "blender_patches/native_painter/bpy_narwhal_painter.cc",
        "native/host_core/.gitignore",
        "native/host_core/Cargo.toml",
        "native/host_core/Cargo.lock",
        "native/host_core/README.md",
        "native/host_core/src/lib.rs",
        "native/host_core/src/scheduler.rs",
        "native/host_core/tests/scheduler.rs",
        "native/host_core/src/services.rs",
        "native/host_core/tests/services.rs",
        "native/host_core/src/input.rs",
        "native/host_core/tests/input.rs",
        "native/host_core/src/startup.rs",
        "native/host_core/tests/startup.rs",
        "native/host_core/src/scene.rs",
        "native/host_core/tests/scene.rs",
        "native/host_core/host/test_support/WM_api.hh",
        "native/host_core/include/host_core.h",
        "native/host_core/tests/abi.c",
        "native/host_core/host/WM_narwhal_host_core.hh",
        "native/host_core/host/wm_narwhal_host_core.cc",
        "native/host_core/host/WM_narwhal_startup.hh",
        "native/host_core/host/wm_narwhal_startup.cc",
        "native/host_core/host/wm_narwhal_scene.cc",
        "native/host_core/host/README.md",
        "native/host_core/host/tests.rs",
        "native/host_core/host/test_support/BKE_context.hh",
        "native/host_core/host/test_support/BLI_threads.h",
        "native/host_core/host/test_support/WM_types.hh",
        "native/host_core/host/test_support/DNA_windowmanager_types.h",
        "native/host_core/host/test_support/witness.cc",
    ])
    if not isinstance(patch_inputs, list) or [item.get("path") for item in patch_inputs if isinstance(item, dict)] != expected_names:
        raise VerificationError("native runtime marker has an incomplete or unordered patch input list")
    aggregate = hashlib.sha256()
    for item in patch_inputs:
        if not isinstance(item, dict):
            raise VerificationError("native runtime marker has an invalid patch input")
        name = item.get("path")
        digest = item.get("sha256")
        if not isinstance(name, str) or not isinstance(digest, str) or not SHA256_RE.fullmatch(digest):
            raise VerificationError("native runtime marker has an invalid patch hash")
        aggregate.update(name.encode("utf-8") + b"\0" + digest.encode("ascii") + b"\n")
    if aggregate.hexdigest() != marker["patch_aggregate_sha256"]:
        raise VerificationError("native runtime patch aggregate does not match its input hashes")
    binary = runtime / "blender"
    if marker["binary_sha256"] != sha256_file(binary):
        raise VerificationError("native runtime binary hash does not match provenance")
    version_first_line = marker.get("version_first_line")
    if not isinstance(version_first_line, str) or not version_first_line.startswith("Narwhal 3D 5.2.2"):
        raise VerificationError("native runtime marker has the wrong version banner")
    if not binary_contains(binary, b"NARWHAL_HOST_CORE_PILOT_V1"):
        raise VerificationError("native runtime binary lacks the host-core pilot marker")
    if not binary_contains(binary, b"NARWHAL_NATIVE_STARTUP_V1"):
        raise VerificationError("native runtime binary lacks the native startup hook marker")
    if not binary_contains(binary, b"NARWHAL_NATIVE_PAINTER_V1"):
        raise VerificationError("native runtime binary lacks the native painter marker")
    if not binary_contains(binary, b" - Narwhal 3D") or not binary_contains(binary, b"Narwhal 3D quit"):
        raise VerificationError("native runtime binary lacks required Narwhal title/quit markers")


def verify_app_run_version(app_run_text: str, expected_version: str) -> None:
    """Require one launcher version and the AppImage path contract used by updates."""
    expected_line = f"export NARWHAL3D_VERSION={expected_version}"
    version_lines = [line for line in app_run_text.splitlines()
                     if line.startswith("export NARWHAL3D_VERSION=")]
    if version_lines != [expected_line]:
        raise VerificationError(
            f"AppRun version must be exactly one {expected_line!r} line; got {version_lines}"
        )
    if ('${APPIMAGE:-}' not in app_run_text
            or 'export NARWHAL3D_PACKAGE_PATH="$APPIMAGE"' not in app_run_text):
        raise VerificationError("AppRun does not pass the current AppImage path to the updater")


def verify_desktop_version(desktop_text: str, expected_version: str) -> None:
    """Require exactly one AppImage version line matching release identity."""
    expected_line = f"X-AppImage-Version={expected_version}"
    version_lines = [line for line in desktop_text.splitlines() if line.startswith("X-AppImage-Version=")]
    if version_lines != [expected_line]:
        raise VerificationError(
            f"AppDir desktop version must be exactly one {expected_line!r} line; got {version_lines}"
        )


def verify_appdir_shape(appdir: Path, expected_version: str) -> None:
    app_run = appdir / "AppRun"
    desktop = appdir / "narwhal3d.desktop"
    icon = appdir / "narwhal3d.png"
    dir_icon = appdir / ".DirIcon"
    if not app_run.is_file() or app_run.is_symlink() or not os.access(app_run, os.X_OK):
        raise VerificationError("AppDir root AppRun is missing, symlinked, or non-executable")
    app_run_text = app_run.read_text(encoding="utf-8")
    if "NARWHAL3D_APPIMAGE=1" not in app_run_text or "usr/lib/narwhal3d/narwhal3d.sh" not in app_run_text:
        raise VerificationError("AppRun does not identify AppImage mode and launch the internal application")
    verify_app_run_version(app_run_text, expected_version)
    if not desktop.is_file() or desktop.is_symlink():
        raise VerificationError("AppDir root narwhal3d.desktop is missing or symlinked")
    desktop_text = desktop.read_text(encoding="utf-8")
    for required in ("Name=Narwhal 3D", "Exec=AppRun %F", "Icon=narwhal3d", "Type=Application"):
        if required not in desktop_text:
            raise VerificationError(f"AppDir desktop entry lacks {required!r}")
    verify_desktop_version(desktop_text, expected_version)
    if not icon.is_file() or icon.is_symlink():
        raise VerificationError("AppDir root icon is missing or symlinked")
    if not dir_icon.is_symlink() or os.readlink(dir_icon) != "narwhal3d.png":
        raise VerificationError("AppDir .DirIcon must be a relative link to narwhal3d.png")
    package = appdir / APP_ROOT_RELATIVE / "narwhal3d"
    if not package.is_dir() or package.is_symlink():
        raise VerificationError("internal narwhal3d application package is missing or symlinked")


def verify_notice_payload(actual: dict[str, JsonObject]) -> None:
    """Require regular project notices and the complete mandatory license set."""
    for path in sorted(REQUIRED_NOTICE_PATHS):
        expected_type = "directory" if path.endswith("/licenses") else "file"
        entry = actual.get(path)
        if entry is None or entry.get("type") != expected_type:
            raise VerificationError(f"required notice path is missing or not a regular {expected_type}: {path}")


def verify_native_manifest(appdir: Path, native_components: object) -> None:
    """Bind the exact native manifest records to regular packaged files."""
    expected_keys = {*NATIVE_COMPONENTS, "required_glibc", "document-observer"}
    if not isinstance(native_components, dict) or set(native_components) != expected_keys:
        raise VerificationError("release manifest lacks the exact native component set")
    app_root = appdir / APP_ROOT_RELATIVE
    runtime_native = app_root / NATIVE_COMPONENT_RELATIVE
    packaged_native = app_root / "narwhal3d/native"
    for filename in NATIVE_COMPONENTS:
        record = native_components.get(filename)
        path = runtime_native / filename
        if (not isinstance(record, dict) or not path.is_file() or path.is_symlink()
                or record.get("size") != path.stat().st_size
                or record.get("sha256") != sha256_file(path)):
            raise VerificationError(f"invalid native component manifest record: {filename}")
    for filename in PACKAGED_ACCELERATORS:
        adjacent = packaged_native / filename
        record = native_components[filename]
        if (not adjacent.is_file() or adjacent.is_symlink()
                or adjacent.stat().st_size != record["size"]
                or sha256_file(adjacent) != record["sha256"]):
            raise VerificationError(f"invalid adjacent packaged accelerator: {filename}")
    observer = native_components["document-observer"]
    observer_dir = app_root / "narwhal3d/native/document-observer"
    observer_library = observer_dir / "_narwhal_document_observer.so"
    if (not isinstance(observer, dict) or not observer_library.is_file() or observer_library.is_symlink()
            or not (observer_dir / "build.json").is_file() or (observer_dir / "build.json").is_symlink()
            or observer.get("sha256") != sha256_file(observer_library)):
        raise VerificationError("invalid packaged document observer record")
    for filename, (_symbol, expected_abi) in NATIVE_LIBRARY_ABIS.items():
        if native_components[filename].get("abi") != expected_abi:
            raise VerificationError(f"native manifest has the wrong {filename} ABI")
    parser = native_components["libnarwhal_pure_core.so"]
    if any(parser.get(key) != value for key, value in PURE_CORE_PARSE_IDENTITY.items()):
        raise VerificationError("native manifest lacks pure-core parser ABI/export evidence")
    application = native_components["libnarwhal_application_core.so"]
    if (application.get("history_abi") != APPLICATION_CORE_HISTORY_ABI
            or application.get("exports") != list(APPLICATION_CORE_EXPORTS)):
        raise VerificationError("native manifest lacks application-core history ABI/export evidence")
    if native_components["narwhal-welcome"].get("launch_contract") != 1:
        raise VerificationError("release manifest lacks native welcome launch-contract evidence")


def verify_ui_core_manifest(native_components: dict) -> None:
    """Check UI source/ABI evidence after verify_native_manifest binds both copies."""
    record = native_components["libnarwhal_ui_core.so"]
    if any(record.get(key) != value for key, value in UI_CORE_IDENTITY.items()):
        raise VerificationError("native manifest lacks ui-core editor/popup ABI/State88/export evidence")
    try:
        expected = native_source_inventory(Path(__file__).resolve().parents[1], "ui_core")
        if record.get("source_inputs") != expected:
            raise ValueError("ui-core manifest source inputs differ")
    except (OSError, ValueError) as error:
        raise VerificationError(str(error)) from error


def verify_geometry_core_manifest(native_components):
    record = native_components.get("libnarwhal_geometry_core.so", {})
    probe = record.get("geometry_core", {})
    try:
        if record.get("source_inputs") != geometry_source_inventory(Path(__file__).resolve().parents[1]):
            raise ValueError("geometry-core manifest source inputs differ")
        if (probe.get("abi") != 4
                or probe.get("capabilities", 0) & GEOMETRY_CORE_REQUIRED_CAPABILITIES != GEOMETRY_CORE_REQUIRED_CAPABILITIES
                or probe.get("exports") != list(GEOMETRY_CORE_EXPORTS)
                or probe.get("join_semantics") != {"suite": "exact Join startup", "exact_faces": 3,
                    "closed": True, "operand_count": 3, "recipe_verified": True}):
            raise ValueError("geometry-core manifest lacks exact Join evidence")
        if probe.get("cap_semantics") != {"suite": "exact Cap startup", "exact_faces": 3,
                "closed": True, "recipe_verified": True, "supervised": True, "shifted_cone": True}:
            raise ValueError("geometry-core manifest lacks supervised exact Cap evidence")
    except (OSError, ValueError) as error:
        raise VerificationError(str(error)) from error


def verify_native_library_abis(app_root: Path, python: Path, environment: dict[str, str]) -> None:
    """Execute ABI/export probes against the actual loader slots in the package."""
    native_dir = app_root / NATIVE_COMPONENT_RELATIVE
    try:
        probe_pure_core_parser(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                               python, env=environment)
        probe_pure_core_retirement(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                   python, env=environment)
        probe_pure_core_curve_record_hits(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                          python, env=environment)
        probe_pure_core_polyline_nearest(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                        python, env=environment)
        probe_pure_core_polyline_samples(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                        python, env=environment)
        probe_pure_core_polycurve_samples(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                         python, env=environment)
        probe_pure_core_remove_join_cv(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                       python, env=environment)
        probe_pure_core_offset_fit(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                       python, env=environment)
        probe_pure_core_dxf_approx(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                   python, env=environment)
        probe_pure_core_surface_offset(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                       python, env=environment)
        probe_pure_core_planar_area(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                    python, env=environment)
        probe_pure_core_surface_grid(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                       python, env=environment)
        probe_pure_core_surface_display(app_root / "narwhal3d/native/libnarwhal_pure_core.so",
                                        python, env=environment)
    except ValueError as exc:
        raise VerificationError(str(exc)) from exc
    abi_probe = (
        "import ctypes,json,sys; "
        "results={}; "
        "specs=json.loads(sys.argv[1]); "
        "[(lambda lib, symbol, name, exports: ([getattr(lib, export) for export in exports], "
        "setattr(getattr(lib, symbol), 'argtypes', []), "
        "setattr(getattr(lib, symbol), 'restype', ctypes.c_uint32), "
        "results.__setitem__(name, int(getattr(lib, symbol)()))))(ctypes.CDLL(path), symbol, name, exports) "
        "for name, path, symbol, exports in specs]; "
        "print(json.dumps(results,sort_keys=True))"
    )
    abi_specs = [
        (filename, str((app_root / "narwhal3d/native" / filename)
                       if filename in PACKAGED_ACCELERATORS else native_dir / filename), symbol,
         APPLICATION_CORE_EXPORTS if filename == "libnarwhal_application_core.so" else ())
        for filename, (symbol, _expected) in NATIVE_LIBRARY_ABIS.items()
    ]
    abi_specs.append(("application_core_history", str(app_root / "narwhal3d/native/libnarwhal_application_core.so"),
                      "narwhal_history_abi", APPLICATION_CORE_EXPORTS))
    for job_kind in ("load", "save"):
        abi_specs.append((f"application_core_{job_kind}_jobs",
                          str(app_root / "narwhal3d/native/libnarwhal_application_core.so"),
                          f"narwhal_{job_kind}_jobs_abi", APPLICATION_CORE_EXPORTS))
    abi_specs.append(("application_core_runtime_hash",
                      str(app_root / "narwhal3d/native/libnarwhal_application_core.so"),
                      "narwhal_runtime_hash_abi", APPLICATION_CORE_EXPORTS))
    abi_specs.append(("application_core_clipboard_envelope",
                      str(app_root / "narwhal3d/native/libnarwhal_application_core.so"),
                      "narwhal_clipboard_envelope_abi", APPLICATION_CORE_EXPORTS))
    try:
        completed = subprocess.run(
            [str(python), "-I", "-c", abi_probe, json.dumps(abi_specs)],
            cwd=app_root, env=environment, text=True, capture_output=True,
            timeout=30, check=True)
        actual_abis = json.loads(completed.stdout.strip())
    except (OSError, subprocess.SubprocessError, json.JSONDecodeError) as exc:
        detail = getattr(exc, "stderr", "")
        raise VerificationError(f"cannot load packaged native accelerators: {detail or exc}") from exc
    expected_abis = {name: expected for name, (_symbol, expected) in NATIVE_LIBRARY_ABIS.items()}
    expected_abis["application_core_history"] = APPLICATION_CORE_HISTORY_ABI
    expected_abis.update(application_core_load_jobs=1,application_core_save_jobs=1,
                         application_core_runtime_hash=1,
                         application_core_clipboard_envelope=1)
    if actual_abis != expected_abis:
        raise VerificationError(
            f"packaged native accelerator ABIs: expected {expected_abis}, got {actual_abis}")


    try:
        probe_geometry_core_join(app_root / "narwhal3d/native/libnarwhal_geometry_core.so",
                                 app_root, python, env=environment)
    except ValueError as error:
        raise VerificationError(str(error)) from error
    try:
        probe_command_session(app_root / "narwhal3d/native/libnarwhal_application_core.so",
                              app_root, python, env=environment)
    except ValueError as error:
        raise VerificationError(str(error)) from error


def verify_executables_and_imports(appdir: Path) -> None:
    app_root = appdir / APP_ROOT_RELATIVE
    runtime = app_root / RUNTIME_RELATIVE
    blender = runtime / "blender"
    python = runtime / "5.2/python/bin/python3.13"
    launcher = app_root / "narwhal3d.sh"
    native_dir = app_root / NATIVE_COMPONENT_RELATIVE
    cdr_library = native_dir / "libnarwhal_cdr_core.so"
    geometry_core = app_root / "narwhal3d/native/libnarwhal_geometry_core.so"
    platform_core = app_root / "narwhal3d/native/libnarwhal_platform_core.so"
    supervisor = native_dir / "narwhal-converter-supervisor"
    multiversion = native_dir / "narwhal-cdr-multiversion"
    document_core = native_dir / "narwhal-document-core"
    welcome = native_dir / "narwhal-welcome"
    pure_core = app_root / "narwhal3d/native/libnarwhal_pure_core.so"
    selection_core = app_root / "narwhal3d/native/libnarwhal_selection_core.so"
    for library_path in (cdr_library, geometry_core, platform_core, pure_core, selection_core):
        if not library_path.is_file() or library_path.is_symlink():
            raise VerificationError(f"native library missing or symlinked: {library_path}")
    for path, description in ((launcher, "launcher"), (blender, "Blender"),
                              (python, "bundled Python"),
                              (supervisor, "native converter supervisor"),
                              (multiversion, "bundled multi-version CDR reader"),
                              (document_core, "bundled Narwhal document core"),
                              (welcome, "native welcome window")):
        if not path.is_file() or path.is_symlink() or not os.access(path, os.X_OK):
            raise VerificationError(f"{description} is missing, symlinked, or non-executable: {path}")
    welcome_data = welcome.read_bytes()
    if not all(marker in welcome_data for marker in
               (b"--runtime is required", b"--bootstrap is required",
                b"NARWHAL3D_WELCOME_REQUEST", b"NARWHAL3D_VERSION",
                b"releases?per_page=20", b"download sha256 does not match",
                b"could not atomically replace current AppImage")):
        raise VerificationError("native welcome executable lacks its launch/request contract")

    try:
        supervised = subprocess.run(
            [str(supervisor), "--timeout-ms", "5000", "--max-output", "4096",
             "--memory-mib", "64", "--", "/bin/true"],
            text=True, capture_output=True, timeout=15, check=True)
        supervisor_packet = json.loads(supervised.stdout)
    except (OSError, subprocess.SubprocessError, json.JSONDecodeError) as exc:
        raise VerificationError(
            f"packaged converter supervisor lacks enforced memory-limit support: {exc}") from exc
    if (not isinstance(supervisor_packet, dict)
            or supervisor_packet.get("returncode") != 0
            or supervisor_packet.get("timed_out") is not False
            or supervisor_packet.get("error") is not None):
        raise VerificationError(
            f"packaged converter supervisor memory probe failed: {supervisor_packet!r}")

    environment = os.environ.copy()
    environment["PYTHONDONTWRITEBYTECODE"] = "1"
    occt_library_dir = runtime / OCCT_LIB_RELATIVE
    if not occt_library_dir.is_dir() or occt_library_dir.is_symlink():
        raise VerificationError(
            f"bundled OCCT library directory is missing or symlinked: {occt_library_dir}")
    environment["LD_LIBRARY_PATH"] = str(occt_library_dir)
    try:
        completed = subprocess.run(
            [str(blender), "--version"],
            cwd=app_root,
            env=environment,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=30,
            check=True,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        raise VerificationError(f"cannot execute bundled Blender: {exc}") from exc
    first_line = completed.stdout.splitlines()[0] if completed.stdout.splitlines() else ""
    if not first_line.startswith("Narwhal 3D 5.2.2"):
        raise VerificationError(f"unexpected native Narwhal runtime identity: {first_line!r}")
    marker = read_json(runtime / ".narwhal3d-native-runtime.json", "native runtime provenance marker")
    if marker.get("version_first_line") != first_line:
        raise VerificationError("executed native version banner differs from provenance")
    verify_native_library_abis(app_root, python, environment)
    try:
        probe_ui_core(app_root / "narwhal3d/native/libnarwhal_ui_core.so", python, env=environment)
    except ValueError as error:
        raise VerificationError(str(error)) from error
    try:
        completed = subprocess.run(
            [str(multiversion), "--version"], text=True, capture_output=True,
            timeout=30, check=True)
    except (OSError, subprocess.SubprocessError) as exc:
        raise VerificationError(f"cannot execute packaged multi-version CDR reader: {exc}") from exc
    if completed.stdout.strip() != CDR_MULTIVERSION_PROTOCOL:
        raise VerificationError("packaged multi-version CDR reader has the wrong protocol")
    try:
        completed = subprocess.run(
            [str(document_core), "--version"], text=True, capture_output=True,
            timeout=30, check=True)
    except (OSError, subprocess.SubprocessError) as exc:
        raise VerificationError(f"cannot execute packaged Narwhal document core: {exc}") from exc
    if completed.stdout.strip() != DOCUMENT_CORE_PROTOCOL:
        raise VerificationError("packaged Narwhal document core has the wrong protocol")
    with tempfile.TemporaryDirectory(prefix="narwhal-document-core-release-") as temporary:
        root = Path(temporary)
        staging = root / "staging"
        staging.mkdir()
        (staging / "manifest.json").write_text("{}\n", encoding="utf-8")
        (staging / "document.3dm").write_bytes(b"release-probe")
        packed = root / "probe.narwhal"
        unpacked = root / "unpacked"
        inspect_text = ""
        for arguments in (("pack", str(staging), str(packed)),
                          ("inspect", str(packed)),
                          ("unpack", str(packed), str(unpacked))):
            try:
                result = subprocess.run(
                    [str(document_core), *arguments], text=True, capture_output=True,
                    timeout=30, check=True)
            except (OSError, subprocess.SubprocessError) as exc:
                raise VerificationError(
                    f"packaged Narwhal document core failed {arguments[0]}: {exc}") from exc
            if arguments[0] == "inspect":
                inspect_text = result.stdout
        if ((unpacked / "manifest.json").read_text(encoding="utf-8") != "{}\n"
                or (unpacked / "document.3dm").read_bytes() != b"release-probe"
                or "document.3dm" not in inspect_text):
            raise VerificationError("packaged Narwhal document core failed its round trip")

    probe = r'''
import importlib.metadata
import json
import sys
import rhino3dm
import OCP
print(json.dumps({
    "python": list(sys.version_info[:2]),
    "rhino3dm": importlib.metadata.version("rhino3dm"),
    "cadquery-ocp-novtk": importlib.metadata.version("cadquery-ocp-novtk"),
    "cadquery-ocp-proxy": importlib.metadata.version("cadquery-ocp-proxy"),
}, sort_keys=True))
'''
    try:
        completed = subprocess.run(
            [str(python), "-I", "-c", probe],
            cwd=app_root,
            env=environment,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=60,
            check=True,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        detail = getattr(exc, "stderr", "")
        raise VerificationError(f"bundled dependency import probe failed: {detail or exc}") from exc
    try:
        result = json.loads(completed.stdout.strip().splitlines()[-1])
    except (IndexError, json.JSONDecodeError) as exc:
        raise VerificationError(f"dependency probe returned invalid output: {completed.stdout!r}") from exc
    expected = {"python": [3, 13], **DISTRIBUTIONS}
    if result != expected:
        raise VerificationError(f"dependency identity mismatch: expected {expected}, got {result}")


def verify_appdir(appdir: Path, args: argparse.Namespace) -> None:
    if not appdir.is_dir() or appdir.is_symlink():
        raise VerificationError(f"AppDir must be a real directory: {appdir}")
    verify_appdir_shape(appdir, args.expected_version)
    manifest_path = appdir / MANIFEST_RELATIVE
    if not manifest_path.is_file() or manifest_path.is_symlink():
        raise VerificationError("release manifest is missing or is a symlink")
    manifest = read_json(manifest_path, "release manifest")
    identity = verify_identity(manifest, args)
    native_components = manifest.get("native_components")
    verify_native_manifest(appdir, native_components)
    verify_ui_core_manifest(native_components)
    verify_geometry_core_manifest(native_components)
    if native_components.get("required_glibc") is None:
        raise VerificationError("release manifest lacks native component provenance")
    supervisor_record = native_components.get("narwhal-converter-supervisor")
    if (not isinstance(supervisor_record, dict)
            or supervisor_record.get("memory_limit_probe_mib") != 64):
        raise VerificationError("release manifest lacks converter-supervisor memory-limit evidence")
    expected = expected_inventory(manifest)
    actual = actual_inventory(appdir)
    missing_required = REQUIRED_PATHS - set(actual)
    if missing_required:
        raise VerificationError(f"required AppDir paths are missing: {', '.join(sorted(missing_required))}")
    verify_notice_payload(actual)
    if set(expected) != set(actual):
        missing = sorted(set(expected) - set(actual))
        extra = sorted(set(actual) - set(expected))
        raise VerificationError(f"inventory path mismatch; missing={missing}, extra={extra}")
    for path in sorted(expected):
        if expected[path] != actual[path]:
            raise VerificationError(f"inventory metadata/hash mismatch: {path}")
    verify_lock_and_markers(appdir, identity)
    verify_executables_and_imports(appdir)
    verify_exact_save_helper(appdir, manifest.get("exact_save_helper"))
    # Rust owns PDF dependency/source/license admission; this is package transport.
    from source_tools import _rpc, AuditError
    try:
        pdf_record = _rpc('pdf_bundle', action='verify',
                          directory=str(appdir / APP_ROOT_RELATIVE / NATIVE_COMPONENT_RELATIVE),
                          lock=str(appdir / APP_ROOT_RELATIVE / 'packaging/linux-pdf.lock.json'))
    except AuditError as error:
        raise VerificationError(str(error)) from error
    if manifest.get('pdf_renderer') != pdf_record:
        raise VerificationError('PDF renderer source/ELF/license record differs')


def verify_exact_save_helper(appdir: Path, record: object) -> None:
    """The packaged exact-save helper matches its record and speaks the ONBREP protocol."""
    helper = appdir / EXACT_SAVE_HELPER
    license_text = appdir / EXACT_SAVE_LICENSE
    if (not isinstance(record, dict) or not helper.is_file() or helper.is_symlink()
            or not os.access(helper, os.X_OK) or not license_text.is_file() or license_text.is_symlink()
            or record.get("size") != helper.stat().st_size
            or record.get("sha256") != sha256_file(helper)
            or record.get("license_sha256") != sha256_file(license_text)):
        raise VerificationError("invalid packaged exact-save helper record")
    try:
        answer = subprocess.run([str(helper), "--version"], text=True, capture_output=True,
                                timeout=30, check=True).stdout.strip()
    except (OSError, subprocess.SubprocessError) as exc:
        raise VerificationError(f"packaged exact-save helper does not run: {exc}") from exc
    if answer != EXACT_SAVE_PROTOCOL and not answer.startswith(EXACT_SAVE_PROTOCOL + " "):
        raise VerificationError(f"packaged exact-save helper protocol is wrong: {answer!r}")
    if record.get("protocol") != answer:
        raise VerificationError("packaged exact-save helper protocol differs from its record")


def verify_appimage_checksum(appimage: Path) -> None:
    checksum_path = Path(f"{appimage}.sha256")
    if not checksum_path.is_file() or checksum_path.is_symlink():
        raise VerificationError(f"AppImage checksum sidecar is missing: {checksum_path}")
    fields = checksum_path.read_text(encoding="ascii").strip().split()
    if len(fields) != 2 or fields[1] != appimage.name or not SHA256_RE.fullmatch(fields[0]):
        raise VerificationError("AppImage checksum sidecar has an invalid format or filename")
    actual = sha256_file(appimage)
    if fields[0] != actual:
        raise VerificationError(f"AppImage SHA-256 mismatch: expected {fields[0]}, got {actual}")


def extract_appimage(appimage: Path, destination: Path) -> Path:
    """Extract an AppImage through its runtime without requiring FUSE."""
    if not appimage.is_file() or appimage.is_symlink() or not os.access(appimage, os.X_OK):
        raise VerificationError(f"AppImage is missing, symlinked, or non-executable: {appimage}")
    environment = os.environ.copy()
    environment.update({"APPIMAGE_EXTRACT_AND_RUN": "1", "LC_ALL": "C", "TZ": "UTC"})
    try:
        completed = subprocess.run(
            [str(appimage), "--appimage-extract"],
            cwd=destination,
            env=environment,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=180,
            check=True,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        detail = getattr(exc, "stdout", "")
        raise VerificationError(f"AppImage extraction failed: {detail or exc}") from exc
    extracted = destination / "squashfs-root"
    if not extracted.is_dir() or extracted.is_symlink():
        raise VerificationError("AppImage extraction did not create squashfs-root")
    return extracted


def verify_release(release: Path, args: argparse.Namespace) -> None:
    if release.is_dir() and not release.is_symlink():
        expected_name = f"Narwhal_3D-{args.expected_version}-x86_64.AppDir"
        if release.name != expected_name:
            raise VerificationError(f"unexpected AppDir filename: expected {expected_name}, got {release.name}")
        verify_appdir(release, args)
        return
    expected_name = f"Narwhal_3D-{args.expected_version}-x86_64.AppImage"
    if release.name != expected_name:
        raise VerificationError(f"unexpected AppImage filename: expected {expected_name}, got {release.name}")
    verify_appimage_checksum(release)
    with tempfile.TemporaryDirectory(prefix="narwhal3d-appimage-verify-") as temporary:
        extracted = extract_appimage(release, Path(temporary))
        verify_appdir(extracted, args)


def self_check() -> None:
    for preview in ("0.4.0", "0.4.9-alpha.1"):
        validate_preview_version(preview)
    for forbidden in ("0.3.9", "0.5.0", "1.0.0"):
        try:
            validate_preview_version(forbidden)
        except ValueError:
            pass
        else:
            raise VerificationError(f"self-check accepted release outside 0.4.x: {forbidden}")
    if max(glibc_versions("GLIBC_2.35 GLIBC_2.43")) != (2, 43) \
            or MAX_HOST_GLIBC != (2, 35):
        raise VerificationError("self-check lost the Ubuntu 22.04 host-glibc gate")
    verify_app_run_version(
        '#!/bin/sh\nexport NARWHAL3D_VERSION=0.1.0\nif [ -n "${APPIMAGE:-}" ]; then\n'
        'export NARWHAL3D_PACKAGE_PATH="$APPIMAGE"\nfi\n', "0.1.0")
    for mutated_app_run in (
        '#!/bin/sh\nif [ -n "${APPIMAGE:-}" ]; then\nexport NARWHAL3D_PACKAGE_PATH="$APPIMAGE"\nfi\n',
        '#!/bin/sh\nexport NARWHAL3D_VERSION=0.1.1\nif [ -n "${APPIMAGE:-}" ]; then\nexport NARWHAL3D_PACKAGE_PATH="$APPIMAGE"\nfi\n',
        '#!/bin/sh\nexport NARWHAL3D_VERSION=0.1.0\nexport NARWHAL3D_VERSION=0.1.0\n',
    ):
        try:
            verify_app_run_version(mutated_app_run, "0.1.0")
        except VerificationError:
            pass
        else:
            raise VerificationError("self-check accepted an unsafe or mismatched AppRun")
    verify_desktop_version("[Desktop Entry]\nX-AppImage-Version=0.1.0\n", "0.1.0")
    for mutated_desktop in (
        "[Desktop Entry]\n",
        "[Desktop Entry]\nX-AppImage-Version=0.1.1\n",
        "[Desktop Entry]\nX-AppImage-Version=0.1.0\nX-AppImage-Version=0.1.0\n",
    ):
        try:
            verify_desktop_version(mutated_desktop, "0.1.0")
        except VerificationError:
            pass
        else:
            raise VerificationError("self-check accepted mutated AppImage desktop version")
    for unsafe in ("../escape", "/absolute", "vendor/private", "dir\\child"):
        try:
            checked_relative(unsafe)
        except VerificationError:
            pass
        else:
            raise VerificationError(f"self-check accepted unsafe path: {unsafe!r}")
    expected_excluded_files = {
        PurePosixPath("usr/lib/narwhal3d/narwhal3d/kernel/brep_writer.cpp"),
    }
    if EXCLUDED_APP_FILES != expected_excluded_files:
        raise VerificationError("self-check found an incomplete excluded application payload set")
    for included in ("cdr_reader.py", "cdr_writer.py"):
        path = APP_ROOT_RELATIVE / "narwhal3d" / included
        if is_excluded_app_payload(PurePosixPath(path.as_posix())):
            raise VerificationError(f"self-check still excludes public CDR source: {included}")
    if NATIVE_COMPONENTS != (
        "libnarwhal_cdr_core.so", "libnarwhal_geometry_core.so",
        "libnarwhal_platform_core.so", "libnarwhal_pure_core.so",
        "libnarwhal_selection_core.so", "narwhal-converter-supervisor",
        "narwhal-cdr-multiversion", "narwhal-document-core", "narwhal-welcome",
        "libnarwhal_automation.so", "narwhal-automation",
        "libnarwhal_application_core.so", "libnarwhal_ui_core.so",
        "narwhal-picture-trace", "narwhal-picture-pdf", "narwhal-library-core",
    ):
        raise VerificationError("self-check found an incomplete native component set")
    if PACKAGED_ACCELERATORS != (
        "libnarwhal_geometry_core.so", "libnarwhal_platform_core.so",
        "libnarwhal_pure_core.so", "libnarwhal_selection_core.so",
        "libnarwhal_application_core.so", "libnarwhal_ui_core.so",
    ) or {name: abi for name, (_symbol, abi) in NATIVE_LIBRARY_ABIS.items()} != {
        "libnarwhal_application_core.so": 1,
        "libnarwhal_automation.so": 1,
        "libnarwhal_cdr_core.so": 3,
        "libnarwhal_geometry_core.so": 4,
        "libnarwhal_platform_core.so": 1,
        "libnarwhal_pure_core.so": 1,
        "libnarwhal_selection_core.so": 1,
    }:
        raise VerificationError("self-check found an incomplete accelerator ABI contract")
    if is_excluded_app_payload(EXACT_SAVE_HELPER):
        raise VerificationError("self-check rejected the packaged exact-save helper")
    for excluded in (*expected_excluded_files, EXCLUDED_APP_TREE / "helper"):
        if not is_excluded_app_payload(excluded):
            raise VerificationError(f"self-check accepted excluded application payload: {excluded}")
        try:
            checked_relative(excluded.as_posix())
        except VerificationError:
            pass
        else:
            raise VerificationError(f"self-check allowed excluded manifest path: {excluded}")
    if is_excluded_app_payload(EXCLUDED_APP_TREE):
        raise VerificationError("self-check rejected an empty kernel/bin directory rather than its payload")
    expected_artifacts = {
        "appimagetool",
        "appimage-runtime",
        "blender-runtime",
        "rhino3dm",
        "cadquery-ocp-novtk",
        "cadquery-ocp-proxy",
    }
    if REQUIRED_ARTIFACT_IDS != expected_artifacts:
        raise VerificationError("self-check found an incomplete required artifact set")
    if (
        APPIMAGE_RUNTIME_VERSION != "20251108"
        or APPIMAGE_RUNTIME_SHA256 != "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
    ):
        raise VerificationError("self-check found the wrong AppImage type2 runtime identity")
    if RUNTIME_FLAVOR != "native-narwhal-runtime" or RUNTIME_RELATIVE != Path("tools/blender-patched"):
        raise VerificationError("self-check found a non-native release runtime")
    if BLENDER_SOURCE_COMMIT != "d13f752e3b9c4f8c261cda552b1021f8bcc0382c":
        raise VerificationError("self-check found the wrong native Blender commit")
    if RUNTIME_BUILD_EPOCH_KEY != "build_source_date_epoch":
        raise VerificationError("self-check found an ambiguous native build epoch key")
    if validate_optional_epoch(None, "self-check epoch") is not None:
        raise VerificationError("self-check changed null native build epoch")
    if validate_optional_epoch(17, "self-check epoch") != 17:
        raise VerificationError("self-check changed valid native build epoch")
    for invalid_epoch in (-1, False, "17"):
        try:
            validate_optional_epoch(invalid_epoch, "self-check epoch")
        except VerificationError:
            pass
        else:
            raise VerificationError(f"self-check accepted invalid native build epoch: {invalid_epoch!r}")
    expected_notices = {
        "usr/lib/narwhal3d/LICENSE",
        "usr/lib/narwhal3d/THIRD_PARTY_NOTICES",
        "usr/lib/narwhal3d/licenses",
        "usr/lib/narwhal3d/licenses/GPL-3.0-or-later.txt",
        "usr/lib/narwhal3d/licenses/rhino3dm-MIT.txt",
        "usr/lib/narwhal3d/licenses/OCP-Apache-2.0.txt",
        "usr/lib/narwhal3d/licenses/LGPL-2.1-or-later.txt",
        "usr/lib/narwhal3d/licenses/OCCT-exception-1.0.txt",
        "usr/lib/narwhal3d/licenses/AppImage-MIT.txt",
        "usr/lib/narwhal3d/licenses/openNURBS-LICENSE.txt",
        "usr/lib/narwhal3d/licenses/TraceDraw-MIT.txt",
        "usr/lib/narwhal3d/licenses/TraceDraw-Rust-Dependencies.txt",
        "usr/lib/narwhal3d/licenses/Native-Rust-Dependencies.txt",
        "usr/lib/narwhal3d/licenses/PictureTrace-Rust-Dependencies.txt",
        "usr/lib/narwhal3d/licenses/VectorCraft-MIT.txt",
        "usr/lib/narwhal3d/licenses/VectorCraft-Apache-2.0.txt",
        "usr/lib/narwhal3d/licenses/VectorCraft-NOTICE.txt",
    "usr/lib/narwhal3d/licenses/CPython-PSF-License.txt",
        "usr/lib/narwhal3d/licenses/application_core-OPENNURBS.txt",
    "usr/lib/narwhal3d/licenses/PDF-Poppler-NOTICE.txt",
    }
    if REQUIRED_NOTICE_PATHS != expected_notices or not expected_notices.issubset(REQUIRED_PATHS):
        raise VerificationError("self-check found an incomplete required notice set")
    notice_inventory = {
        path: {"type": "directory" if path.endswith("/licenses") else "file"}
        for path in REQUIRED_NOTICE_PATHS
    }
    verify_notice_payload(notice_inventory)
    del notice_inventory["usr/lib/narwhal3d/licenses/OCCT-exception-1.0.txt"]
    try:
        verify_notice_payload(notice_inventory)
    except VerificationError:
        pass
    else:
        raise VerificationError("self-check accepted an incomplete notice inventory")
    if not MANIFEST_RELATIVE.is_relative_to(PurePosixPath("usr/lib/narwhal3d")):
        raise VerificationError("self-check found manifest outside internal app root")
    print("verify_linux_release.py self-check: OK")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Verify a Narwhal 3D Linux x86_64 AppDir or final AppImage."
    )
    parser.add_argument("release", nargs="?", type=Path, help="AppDir or AppImage to verify")
    parser.add_argument("--expected-version", help="exact expected public release version")
    parser.add_argument("--expected-source-revision", help="exact expected 40-hex source revision")
    parser.add_argument("--expected-source-date-epoch", type=int, help="optional exact source timestamp")
    parser.add_argument("--self-check", action="store_true", help="run local pure checks and exit")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        if args.self_check:
            self_check()
            return 0
        missing = [
            option
            for option, value in (
                ("release", args.release),
                ("--expected-version", args.expected_version),
                ("--expected-source-revision", args.expected_source_revision),
            )
            if value is None
        ]
        if missing:
            raise VerificationError(f"required arguments missing: {', '.join(missing)}")
        try:
            validate_preview_version(args.expected_version)
        except ValueError as exc:
            raise VerificationError(str(exc)) from exc
        if not REVISION_RE.fullmatch(args.expected_source_revision.lower()):
            raise VerificationError("--expected-source-revision must be a full 40-hex Git revision")
        if args.expected_source_date_epoch is not None and args.expected_source_date_epoch < 0:
            raise VerificationError("--expected-source-date-epoch must be non-negative")
        verify_release(args.release.resolve(), args)
        print(f"verified Narwhal 3D {args.expected_version} Linux x86_64 release: {args.release}")
        return 0
    except (VerificationError, OSError) as exc:
        print(f"verify_linux_release.py: error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
