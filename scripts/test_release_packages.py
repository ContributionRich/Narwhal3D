#!/usr/bin/env python3
"""Host tests of release orchestration; do not claim target GUI acceptance."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import assemble_macos_release as mac
import assemble_linux_release as linux


class PackageTests(unittest.TestCase):
    def test_appimage_compression_keeps_explicit_cpu_and_memory_bounds(self):
        command = linux.appimagetool_command(Path("tool"), Path("runtime"), Path("appdir"), Path("appimage"))
        self.assertEqual(command[2:4], ["--runtime-file", "runtime"])
        self.assertIn("--mksquashfs-opt=4", command)
        self.assertIn("--mksquashfs-opt=512M", command)
        self.assertEqual(command[-2:], ["appdir", "appimage"])

    def test_mac_inventory_tracks_bytes_and_rejects_escaping_links(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bundle = root / "App.app"
            bundle.mkdir()
            (bundle / "file").write_bytes(b"one")
            before = mac.inventory(bundle)
            (bundle / "file").write_bytes(b"two")
            self.assertNotEqual(before, mac.inventory(bundle))
            (bundle / "alias").symlink_to("file")
            self.assertIn({"path": "alias", "link": "file"}, mac.inventory(bundle))
            (root / "outside").write_text("not bundled")
            (bundle / "escape").symlink_to("../outside")
            with self.assertRaises(ValueError):
                mac.inventory(bundle)

    def test_macho_scan_does_not_hide_wrong_architectures(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            magic = [b"\xcf\xfa\xed\xfe", b"\xfe\xed\xfa\xcf", b"\xce\xfa\xed\xfe", b"\xfe\xed\xfa\xce",
                     b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca", b"\xca\xfe\xba\xbf", b"\xbf\xba\xfe\xca"]
            for i, header in enumerate(magic):
                (root / str(i)).write_bytes(header + b"fixture")
            (root / "text").write_text("not a binary")
            self.assertEqual(len(list(mac.binaries(root))), 8)

    def test_macho_dependency_and_minimum_os_gates(self):
        def result(dependency="/usr/lib/libSystem.B.dylib", minimum="14.0"):
            def call(*args, **kwargs):
                if args[0] == "lipo":
                    return ""
                if "-L" in args:
                    return "fixture:\n\t" + dependency + " (compatibility version 1.0.0)\n"
                return "cmd LC_BUILD_VERSION\n minos " + minimum + "\n"
            return call
        with patch.object(mac, "run", side_effect=result()):
            mac.verify_macho(Path("fixture"))
        for dependency, minimum in (("/Users/builder/lib.dylib", "14.0"),
                                    ("/opt/homebrew/lib.dylib", "14.0"),
                                    ("/usr/lib/libSystem.B.dylib", "14.0.1"),
                                    ("/usr/lib/libSystem.B.dylib", "15.0")):
            with patch.object(mac, "run", side_effect=result(dependency, minimum)):
                with self.assertRaises(ValueError):
                    mac.verify_macho(Path("fixture"))

    @classmethod
    def _native_portable(cls):
        """Return the compiled portable executable, rebuilding it from current source.

        An explicit override must exist (fail closed by name); otherwise cargo
        rebuilds incrementally so a stale prebuilt binary is never silently
        tested in place of the current production-native invocation. Only
        when cargo is unavailable may an existing prebuilt binary be used.
        """
        root = Path(__file__).resolve().parents[1]
        exe_name = "narwhal-portable-payload.exe" if os.name == "nt" else "narwhal-portable-payload"
        override = os.environ.get("NARWHAL_PORTABLE_EXE") or os.environ.get("NARWHAL3D_PORTABLE_EXE")
        if override:
            path = Path(override)
            if not path.is_file():
                raise AssertionError(f"portable native helper override not found: {path}")
            return path
        candidates = [
            root / "packaging/windows/portable/target/debug" / exe_name,
            root / "packaging/windows/portable/target/release" / exe_name,
        ]
        cargo = shutil.which("cargo")
        if cargo is None:
            for candidate in candidates:
                if candidate.is_file():
                    return candidate
            raise unittest.SkipTest(
                "portable native helper not built and cargo unavailable "
                "(scripts/setup_dev_native.sh)")
        manifest = root / "packaging/windows/portable/Cargo.toml"
        result = subprocess.run([cargo, "build", "--locked", "--manifest-path", str(manifest)],
                                cwd=root, text=True, capture_output=True, timeout=300)
        if result.returncode != 0:
            raise AssertionError(f"portable native helper build failed: {result.stderr.strip()[-1000:]}")
        for candidate in candidates:
            if candidate.is_file():
                return candidate
        raise AssertionError(
            "portable native helper was not produced by cargo build: "
            + ", ".join(str(candidate) for candidate in candidates))

    def _run_native(self, portable, *args, env_extra=None):
        root = Path(__file__).resolve().parents[1]
        env = os.environ.copy()
        env.setdefault("PYTHONDONTWRITEBYTECODE", "1")
        env.update(env_extra or {})
        return subprocess.run([str(portable), *[str(arg) for arg in args]],
                              cwd=root, env=env, text=True, capture_output=True, timeout=120)

    def _write_script(self, path, body):
        path.write_text("#!" + sys.executable + "\n" + body, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP)
        return path

    def _recording_packer(self, directory, log, source="a" * 40, extract_fails=False):
        body = (
            "import json, sys\n"
            "from pathlib import Path\n"
            f"LOG = Path({str(log)!r})\n"
            "def record(event):\n"
            "    with LOG.open('a', encoding='utf-8') as handle:\n"
            "        handle.write(event + '\\n')\n"
            "if sys.argv[1] == '--extract-for-verification':\n"
            "    record('extract')\n"
            f"    if {extract_fails!r}:\n"
            "        print('recording packer extraction refused', file=sys.stderr); sys.exit(3)\n"
            "    destination = Path(sys.argv[3]); destination.mkdir(parents=True, exist_ok=True)\n"
            "    (destination / 'extracted.txt').write_text('extracted', encoding='utf-8')\n"
            f"    print(json.dumps({{'version': '0.4.8', 'source_revision': {source!r}}}))\n"
            "elif sys.argv[1] == '--pack':\n"
            "    record('pack')\n"
            "    Path(sys.argv[4]).write_bytes(Path(sys.argv[2]).read_bytes())\n"
            "else:\n"
            "    record('unknown'); sys.exit(3)\n"
        )
        return self._write_script(Path(directory) / "recording_packer.py", body)

    def _recording_verifier(self, directory, log):
        body = (
            "import sys\n"
            "from pathlib import Path\n"
            f"LOG = Path({str(log)!r})\n"
            "with LOG.open('a', encoding='utf-8') as handle:\n"
            "    handle.write('verify ' + ' '.join(sys.argv[1:]) + '\\n')\n"
        )
        return self._write_script(Path(directory) / "recording_verifier.py", body)

    def _recording_fixture(self, directory, *, extract_fails=False):
        root = Path(directory)
        log = root / "events.log"
        log.write_text("", encoding="utf-8")
        packer = self._recording_packer(root, log, extract_fails=extract_fails)
        verifier = self._recording_verifier(root, log)
        env = {"NARWHAL3D_VERIFY_WINDOWS_RELEASE": str(verifier)}
        return log, packer, env

    def test_windows_stub_requires_current_version_and_every_icon(self):
        icon = Path(__file__).resolve().parents[1] / "packaging/windows/narwhal3d.ico"
        portable = self._native_portable()
        with tempfile.TemporaryDirectory() as directory:
            stub = Path(directory) / "stub.exe"
            manifest = b"level='asInvoker' >true</longPathAware>"

            def validate(version):
                return self._run_native(portable, "release-orchestrate", "validate-stub",
                                        stub, version, icon)

            stub.write_bytes(b"MZ" + "0.4.8".encode("utf-16le") + manifest + icon.read_bytes())
            result = validate("0.4.8")
            self.assertEqual(result.returncode, 0, result.stderr)
            result = validate("0.4.9")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("lacks the expected native version resource", result.stderr)
            stub.write_bytes(b"MZ" + "0.4.8".encode("utf-16le") + manifest)
            result = validate("0.4.8")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("stale or missing native icon resources", result.stderr)
            stub.write_bytes(b"MZ" + "0.4.8".encode("utf-16le") + icon.read_bytes())
            result = validate("0.4.8")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("non-elevated long-path application manifest", result.stderr)

    def test_exe_verification_checks_extracted_identity_and_package(self):
        if os.name == "nt":
            self.skipTest("recording packer scripts are POSIX; Windows uses a native packer executable")
        icon = Path(__file__).resolve().parents[1] / "packaging/windows/narwhal3d.ico"
        portable = self._native_portable()
        with tempfile.TemporaryDirectory() as directory:
            exe = Path(directory) / "Narwhal_3D-0.4.8-Windows-x86_64.exe"
            manifest = b"level='asInvoker' >true</longPathAware>"
            exe.write_bytes(b"MZ" + "0.4.8".encode("utf-16le") + manifest + icon.read_bytes())
            log, packer, env = self._recording_fixture(directory)
            result = self._run_native(portable, "release-orchestrate", "--verify-existing",
                                      exe, packer, "0.4.8", "a" * 40, icon, env_extra=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Extracted portable EXE passed the Windows package gates.", result.stdout)
            events = log.read_text(encoding="utf-8").splitlines()
            self.assertEqual(events[0], "extract")
            self.assertTrue(events[1].startswith("verify "), events)
            self.assertIn("--expected-version 0.4.8", events[1])
            self.assertIn("--expected-source-revision " + "a" * 40, events[1])
            result = self._run_native(portable, "release-orchestrate", "--verify-existing",
                                      exe, packer, "0.4.8", "b" * 40, icon, env_extra=env)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("portable EXE identity differs from the requested release", result.stderr)
            events = log.read_text(encoding="utf-8").splitlines()
            self.assertEqual(events.count("extract"), 2)
            self.assertEqual(sum(event.startswith("verify ") for event in events), 1)

    def test_windows_assemble_extracts_before_publishing_receipt(self):
        if os.name == "nt":
            self.skipTest("recording packer scripts are POSIX; Windows uses a native packer executable")
        icon = Path(__file__).resolve().parents[1] / "packaging/windows/narwhal3d.ico"
        portable = self._native_portable()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "package"
            package.mkdir()
            stub = root / "stub.exe"
            manifest = b"level='asInvoker' >true</longPathAware>"
            stub.write_bytes(b"MZ" + "0.4.8".encode("utf-16le") + manifest + icon.read_bytes())
            output = root / "Narwhal_3D-0.4.8-Windows-x86_64.exe"
            log, packer, env = self._recording_fixture(directory)
            result = self._run_native(portable, "release-orchestrate", "assemble",
                                      package, stub, packer, output, "0.4.8", "a" * 40, icon,
                                      env_extra=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Assembled and verified", result.stdout)
            events = log.read_text(encoding="utf-8").splitlines()
            self.assertTrue(events[0].startswith("verify "), events)
            self.assertEqual(events[1], "pack")
            self.assertEqual(events[2], "extract")
            self.assertTrue(events[3].startswith("verify "), events)
            digest = hashlib.sha256(output.read_bytes()).hexdigest()
            receipt_path = Path(str(output) + ".build.json")
            self.assertEqual(json.loads(receipt_path.read_text(encoding="utf-8")), {
                "schema": 1,
                "version": "0.4.8",
                "source_revision": "a" * 40,
                "sha256": digest,
                "size": output.stat().st_size,
                "stub_sha256": hashlib.sha256(stub.read_bytes()).hexdigest(),
                "packer_sha256": hashlib.sha256(packer.read_bytes()).hexdigest(),
                "extracted_package_verified": True,
                "native_gui_qualified": False,
            })
            self.assertEqual(Path(str(output) + ".sha256").read_text(encoding="utf-8"),
                             f"{digest}  {output.name}\n")

    def test_windows_assemble_failure_publishes_no_receipt(self):
        if os.name == "nt":
            self.skipTest("recording packer scripts are POSIX; Windows uses a native packer executable")
        icon = Path(__file__).resolve().parents[1] / "packaging/windows/narwhal3d.ico"
        portable = self._native_portable()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "package"
            package.mkdir()
            stub = root / "stub.exe"
            manifest = b"level='asInvoker' >true</longPathAware>"
            stub.write_bytes(b"MZ" + "0.4.8".encode("utf-16le") + manifest + icon.read_bytes())
            output = root / "Narwhal_3D-0.4.8-Windows-x86_64.exe"
            log, packer, env = self._recording_fixture(directory, extract_fails=True)
            result = self._run_native(portable, "release-orchestrate", "assemble",
                                      package, stub, packer, output, "0.4.8", "a" * 40, icon,
                                      env_extra=env)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("--extract-for-verification", result.stderr)
            events = log.read_text(encoding="utf-8").splitlines()
            self.assertEqual(events[1], "pack")
            self.assertEqual(events[2], "extract")
            self.assertEqual(sum(event.startswith("verify ") for event in events), 1)
            self.assertFalse(Path(str(output) + ".sha256").exists())
            self.assertFalse(Path(str(output) + ".build.json").exists())

    def test_windows_assemble_refuses_existing_output_before_verifier_or_pack(self):
        if os.name == "nt":
            self.skipTest("recording packer scripts are POSIX; Windows uses a native packer executable")
        icon = Path(__file__).resolve().parents[1] / "packaging/windows/narwhal3d.ico"
        portable = self._native_portable()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "Narwhal_3D-0.4.8-Windows-x86_64.exe"
            output.write_bytes(b"stale")
            log, packer, env = self._recording_fixture(directory)
            result = self._run_native(portable, "release-orchestrate", "assemble",
                                      root / "package", root / "stub.exe", packer, output,
                                      "0.4.8", "a" * 40, icon, env_extra=env)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("refusing to overwrite", result.stderr)
            self.assertEqual(log.read_text(encoding="utf-8"), "")
            self.assertFalse(Path(str(output) + ".build.json").exists())

    def test_linux_picture_tracer_must_actually_trace(self):
        # 0.4.11 shipped without the TracePicture helper; presence alone is not enough.
        import os
        import stat
        root = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as folder:
            def fake(body):
                path = Path(folder) / "fake-tracer"
                path.write_text("#!/bin/sh\n" + body + "\n")
                path.chmod(path.stat().st_mode | stat.S_IXUSR)
                return path
            for body in ("exit 2", "echo not-json", "echo '{\"loops\": []}'",
                         "echo '{\"loops\": [{\"closed\": false, \"nodes\": [1, 2, 3, 4]}]}'"):
                with self.assertRaises(linux.ReleaseError, msg=body):
                    linux.probe_picture_trace(fake(body))
            real = Path(os.environ.get("NARWHAL3D_PICTURE_TRACE") or
                        root / "native/picture_trace/target/release/narwhal-picture-trace")
            if not real.is_file():
                self.skipTest("picture tracer not built (scripts/setup_dev_native.sh)")
            result = linux.probe_picture_trace(real)
            self.assertEqual(result["loops"], 1)
            self.assertGreaterEqual(result["nodes"], 4)
        self.assertIn("narwhal-picture-trace", linux.NATIVE_COMPONENTS)
        for name in ("PictureTrace-Rust-Dependencies.txt", "VectorCraft-MIT.txt",
                     "VectorCraft-Apache-2.0.txt", "VectorCraft-NOTICE.txt"):
            self.assertIn(name, linux.REQUIRED_LICENSE_FILES)
            self.assertTrue((root / "licenses" / name).is_file(), name)


if __name__ == "__main__":
    unittest.main()
