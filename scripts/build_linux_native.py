#!/usr/bin/env python3
"""Build source-bound native helpers in the pinned portable Linux container.

Build orchestration only. Preserves prior compiler targets, uses no network, and
writes receipts after checking that all source inputs stayed unchanged.
"""
from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from check_pure_core import probe_pure_core_curve_hits, probe_pure_core_curve_record_hits, probe_pure_core_line_samples, probe_pure_core_nearest_batch, probe_pure_core_nurbs_record, probe_pure_core_offset_fit, probe_pure_core_surface_offset, probe_pure_core_surface_grid, probe_pure_core_surface_display, probe_pure_core_parser, probe_pure_core_polycurve_samples, probe_pure_core_polyline_nearest, probe_pure_core_polyline_samples, probe_pure_core_retirement, probe_pure_core_remove_join_cv, probe_pure_core_dxf_approx, probe_pure_core_planar_area
import source_tools as _native

IMAGE = "quay.io/pypa/manylinux_2_28_x86_64@sha256:1e7b8460ad8fb3fb0fbe1cd818845159ac896b4fd17452d56e892c291f3b97a8"
COMPONENTS = {
    "welcome": ("narwhal-welcome",),
    "pure_core": ("libnarwhal_pure_core.so",),
    "geometry_core": ("libnarwhal_geometry_core.so",),
    "platform_core": ("libnarwhal_platform_core.so",),
    "selection_core": ("libnarwhal_selection_core.so",),
    "cdr_core": ("libnarwhal_cdr_core.so",),
    "cdr_multiversion": ("narwhal-cdr-multiversion",),
    "document_core": ("narwhal-document-core",),
    "library_core": ("narwhal-library-core",),
    "application_core": ("libnarwhal_application_core.so",),
    "ui_core": ("libnarwhal_ui_core.so",),
    "converter_supervisor": ("narwhal-converter-supervisor",),
    "automation_core": ("libnarwhal_automation.so", "narwhal-automation"),
    "picture_trace": ("narwhal-picture-trace",),
    "picture_pdf": ("narwhal-picture-pdf",),
}


# Geometry-core receipt policy lives in Rust (geometry_artifact_receipt);
# these names remain only as caller-compatible views of its metadata.
_GEOMETRY_CORE_METADATA = _native._rpc(
    "geometry_artifact_receipt", action="metadata")
GEOMETRY_CORE_EXPORTS = tuple(_GEOMETRY_CORE_METADATA["exports"])
GEOMETRY_CORE_REQUIRED_CAPABILITIES = _GEOMETRY_CORE_METADATA["required_capabilities"]
GEOMETRY_CORE_SOURCE = _GEOMETRY_CORE_METADATA["source_receipt"]
GEOMETRY_CORE_REQUIRED_SOURCE = tuple(_GEOMETRY_CORE_METADATA["required_source"])

# Packaging contract from native/ui_core/narwhal_ui_core.h. Python only loads the
# C ABI and checks receipts; all editor and popup behavior remains in Rust.
# Single source shared with the Rust Windows release verifier (native/source_tools).
_UI_CORE_CONTRACT = json.loads((_native.ROOT / "native/source_tools/src/release_ui_core.json").read_text(encoding="utf-8"))
UI_CORE_EXPORTS = tuple(_UI_CORE_CONTRACT["exports"])
UI_CORE_IDENTITY = {**_UI_CORE_CONTRACT["identity"], "exports": list(UI_CORE_EXPORTS)}
UI_CORE_SOURCE = _UI_CORE_CONTRACT["source_receipt"]
UI_CORE_REQUIRED_SOURCE = tuple(_UI_CORE_CONTRACT["required_source"])


def probe_ui_core(path: Path, python: Path | str = sys.executable, *, env=None) -> dict:
    """Execute the actual library in an isolated child, not just inspect symbol strings.

    Transport only: the ctypes-free probe, its State88/Request40/Reply56 checks and the
    identity admission live in native/source_tools ui_core_probe.rs. ``python`` is kept
    for callers' signatures; the child is the native tool, not an interpreter.
    """
    del python
    try:
        return _native._rpc("ui_core_probe", library=str(path),
                            environment=None if env is None else dict(env))
    except _native.AuditError as error:
        raise ValueError(str(error)) from error


def verify_ui_core_source(directory: Path, source: Path, library: str) -> dict:
    """Bind the staged binary to the full crate (including header, tables and license)."""
    try:
        receipt = directory / UI_CORE_SOURCE
        binary = directory / library
        if any(not path.is_file() or path.is_symlink() for path in (receipt, binary)):
            raise ValueError("missing regular ui-core source receipt/library")
        actual = json.loads(receipt.read_text(encoding="utf-8"))
        crate = source / "native/ui_core"
        for name in UI_CORE_REQUIRED_SOURCE:
            if not (crate / name).is_file():
                raise ValueError(f"missing ui-core source input: {name}")
        if (source / "native").is_symlink() or crate.is_symlink():
            raise ValueError("symlinked ui-core source directory")
        for directory, dirs, _ in os.walk(crate):
            dirs[:] = [name for name in dirs if name not in {".git", "target", "__pycache__"}]
            if any((Path(directory) / name).is_symlink() for name in dirs):
                raise ValueError("symlinked ui-core source directory")
        expected = {"inputs": inventory(source, "ui_core"), "sha256": digest(binary)}
        if actual != expected:
            raise ValueError("ui-core source/binary receipt differs")
    except (OSError, ValueError) as error:
        raise ValueError(f"cannot bind ui-core source: {error}") from error
    return actual


def digest(path: Path) -> str:
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def _geometry_rpc(action, **arguments):
    # Transport only: inventory, receipt parsing and Join/Cap admission
    # policy all live in native/source_tools geometry_artifact_receipt.
    try:
        return _native._rpc("geometry_artifact_receipt", action=action, **arguments)
    except _native.AuditError as error:
        raise ValueError(str(error)) from error


def geometry_source_inventory(root):
    return _geometry_rpc("inventory", geometry_root=str(root))


def verify_geometry_core_source(directory, root, library_name="libnarwhal_geometry_core.so"):
    return _geometry_rpc("verify_source", directory=str(directory),
                         geometry_root=str(root), library_name=library_name)


COMMAND_SESSION_PROBE = (
    "import sys,types\n"
    "sys.path.insert(0, sys.argv[1])\n"
    "from narwhal3d import native_command as n\n"
    "plane = types.SimpleNamespace(origin=(0.0, 0.0, 0.0), xaxis=(1.0, 0.0, 0.0),\n"
    "                              yaxis=(0.0, 1.0, 0.0), zaxis=(0.0, 0.0, 1.0))\n"
    "s = n.Session(n.COMMAND_POINT, 0, plane, 'Millimeters')\n"
    "r = s.feed(n.INPUT_TEXT, '1,2,3', 0, plane, 'Millimeters')\n"
    "s.close()\n"
    "print(s.first.prompt, r.transition, r.effect_kind, r.point, sep='|')\n")
COMMAND_SESSION_EXPECTED = "Location of point object:|2|1|(1.0, 2.0, 3.0)"


def probe_command_session(library, root, python=None, *, env=None):
    """Run a real Point session in the packaged application core (not just dlsym).

    The production Point command requires these exports; an incompatible library must
    fail packaging, not the user's first Point. Platform qualification is separate.
    """
    environment = dict(env if env is not None else os.environ)
    environment["NARWHAL_APPLICATION_CORE"] = str(Path(library).resolve())
    try:
        completed = subprocess.run(
            [str(python or sys.executable), "-I", "-B", "-c", COMMAND_SESSION_PROBE,
             str(Path(root).resolve())],
            env=environment, text=True, capture_output=True, timeout=60, check=True)
    except (OSError, subprocess.SubprocessError) as error:
        raise ValueError("command-session admission failed: "
                         + (getattr(error, "stderr", "") or str(error))) from error
    actual = completed.stdout.strip()
    if actual != COMMAND_SESSION_EXPECTED:
        raise ValueError(f"command-session admission differs: {actual!r}")
    return actual


def probe_geometry_core_join(library, root=None, python=None, *, env=None):
    """Check all existing exports/capabilities and, with a root, actual SDK semantics.

    Rust orchestrates the host child (which only loads the candidate library
    and calls launch/check_native.py's exact Join/Cap producers, whose
    OCCT/openNURBS APIs live in that Python host) and owns admission.
    """
    arguments = dict(library=str(library), python=str(python or sys.executable))
    if root:
        arguments["probe_root"] = str(root)
    if env is not None:
        arguments["environment"] = env
    return _geometry_rpc("probe", **arguments)

def inventory(root: Path, crate: str) -> dict[str, str]:
    roots = [root / "native" / crate]
    if crate == "welcome":
        # The icon, and the path crates for Recent-file previews and the startup entry.
        roots += [root / "launch/narwhal3d.png", root / "native/document_core", root / "native/startup"]
    if crate == "cdr_multiversion":
        roots.append(root / "native/vendor/tracedraw")
    if crate == "application_core":
        # Path crates compiled into the library (Cargo.toml); their bytes are inputs too.
        roots += [root / "native/command_core", root / "native/pure_core", root / "native/startup",
                  root / "native/app_paths"]
    result = {}
    for base in roots:
        if base.is_file():
            result[base.relative_to(root).as_posix()] = digest(base)
            continue
        if not base.is_dir():
            raise ValueError(f"missing input: {base}")
        for directory, dirs, files in os.walk(base):
            dirs[:] = sorted(n for n in dirs if n not in {".git", "target", "__pycache__"})
            for name in files:
                path = Path(directory) / name
                if path.is_symlink():
                    raise ValueError(f"unreviewed source symlink: {path}")
                result[path.relative_to(root).as_posix()] = digest(path)
    return dict(sorted(result.items()))


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("source-root", "output", "seed-target", "occt-source", "occt-libs"):
        p.add_argument("--" + name, required=True, type=Path)
    p.add_argument("--crate", choices=COMPONENTS, required=True)
    p.add_argument("--jobs", type=int, default=2)
    p.add_argument("--test", action="store_true")
    args = p.parse_args()
    root, out = args.source_root.resolve(), args.output.resolve()
    if not 1 <= args.jobs <= 4:
        p.error("jobs must be 1..4")
    if out == root or root in out.parents:
        p.error("output must be outside source")
    for path in (root, args.seed_target, args.occt_source, args.occt_libs):
        if not path.is_dir():
            p.error(f"missing input directory: {path}")
    out.mkdir(parents=True, exist_ok=True)
    target = out / (args.crate + "-target")
    if not target.exists():
        subprocess.run(["cp", "-a", "--reflink=auto", str(args.seed_target), str(target)], check=True)
    before = geometry_source_inventory(root) if args.crate == "geometry_core" else inventory(root, args.crate)
    home = Path.home()
    mode = "test" if args.test else "build"
    command = ["podman", "run", "--rm", "--name", f"narwhal048-native-{args.crate}",
               "--timeout=1800", "--pull=never", "--network=none", "--read-only",
               f"--cpus={args.jobs}", "--memory=4g", "--memory-swap=4g", "--pids-limit=512",
               "--security-opt", "label=disable", "--security-opt", "no-new-privileges",
               "--tmpfs", "/tmp:rw,size=512m", "--tmpfs", "/cargohome:rw,size=32m"]
    for source, destination, access in (
        (root, "/proj", "ro"), (target, "/target", "rw"),
        (home / ".rustup", "/rustup", "ro"),
        (home / ".cargo/registry", "/cargohome/registry", "ro"),
        (home / ".cargo/git", "/cargohome/git", "ro"),
        (args.occt_source.resolve(), "/occt-source", "ro"),
        (args.occt_libs.resolve(), "/occt-libs", "ro"),
    ):
        command += ["-v", f"{source}:{destination}:{access}"]
    for value in (
        "PATH=/rustup/toolchains/1.95.0-x86_64-unknown-linux-gnu/bin:/opt/rh/gcc-toolset-14/root/usr/bin:/usr/local/bin:/usr/bin:/bin",
        "CARGO_HOME=/cargohome", "RUSTUP_HOME=/rustup", "CARGO_TARGET_DIR=/target",
        "CARGO_NET_OFFLINE=true", "CARGO_INCREMENTAL=0", "HOME=/tmp/home",
        "NARWHAL_OCCT_SOURCE_DIR=/occt-source", "NARWHAL_OCCT_LIB_DIR=/occt-libs",
        "LD_LIBRARY_PATH=/occt-libs", "LC_ALL=C", "TZ=UTC",
    ):
        command += ["-e", value]
    command += ["-w", f"/proj/native/{args.crate}", IMAGE, "cargo", mode,
                "--release", "--frozen", "--offline", "--jobs", str(args.jobs)]
    log = out / f"{args.crate}-{mode}.log"
    with log.open("w") as stream:
        completed = subprocess.run(command, stdout=stream, stderr=subprocess.STDOUT, timeout=1830)
    after = geometry_source_inventory(root) if args.crate == "geometry_core" else inventory(root, args.crate)
    receipt = {"command": command, "inputs": before, "source_unchanged": before == after,
               "returncode": completed.returncode, "log_sha256": digest(log)}
    (out / f"{args.crate}-{mode}-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    if completed.returncode or before != after:
        raise SystemExit(f"{args.crate}: failed or source changed; inspect {log}")
    if not args.test:
        if args.crate == "geometry_core":
            interpreter = args.occt_libs.resolve().parents[3] / "bin/python3.13"
            environment = dict(os.environ, LD_LIBRARY_PATH=str(args.occt_libs.resolve()),
                               PYTHONDONTWRITEBYTECODE="1")
            receipt["geometry_core"] = probe_geometry_core_join(
                target / "release/libnarwhal_geometry_core.so", root, interpreter, env=environment)
            (out / f"{args.crate}-{mode}-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
        if args.crate == "pure_core":
            receipt["pure_core_parser"] = probe_pure_core_parser(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_retirement"] = probe_pure_core_retirement(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_nearest_batch"] = probe_pure_core_nearest_batch(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_curve_hits"] = probe_pure_core_curve_hits(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_curve_record_hits"] = probe_pure_core_curve_record_hits(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_polyline_nearest"] = probe_pure_core_polyline_nearest(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_nurbs_record"] = probe_pure_core_nurbs_record(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_line_samples"] = probe_pure_core_line_samples(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_polyline_samples"] = probe_pure_core_polyline_samples(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_polycurve_samples"] = probe_pure_core_polycurve_samples(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_remove_join_cv"] = probe_pure_core_remove_join_cv(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_offset_fit"] = probe_pure_core_offset_fit(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_dxf_approx"] = probe_pure_core_dxf_approx(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_surface_offset"] = probe_pure_core_surface_offset(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_planar_area"] = probe_pure_core_planar_area(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_surface_grid"] = probe_pure_core_surface_grid(target / "release/libnarwhal_pure_core.so")
            receipt["pure_core_surface_display"] = probe_pure_core_surface_display(target / "release/libnarwhal_pure_core.so")
            (out / f"{args.crate}-{mode}-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
        (out / "bin").mkdir(exist_ok=True)
        for name in COMPONENTS[args.crate]:
            source, destination = target / "release" / name, out / "bin" / name
            if destination.exists() and digest(destination) != digest(source):
                raise SystemExit(f"refusing to overwrite previously staged {destination}")
            shutil.copy2(source, destination)
        if args.crate == "geometry_core":
            (out / "bin" / GEOMETRY_CORE_SOURCE).write_text(json.dumps(
                {"inputs": before, "sha256": digest(out / "bin/libnarwhal_geometry_core.so"),
                 "geometry_core": receipt["geometry_core"]}, sort_keys=True) + "\n")
        if args.crate == "ui_core":
            (out / "bin" / UI_CORE_SOURCE).write_text(json.dumps(
                {"inputs": before, "sha256": digest(out / "bin/libnarwhal_ui_core.so")},
                sort_keys=True) + "\n")
    print(f"{args.crate} {mode}: passed; receipt {out / (args.crate + '-' + mode + '-receipt.json')}")


if __name__ == "__main__":
    main()
