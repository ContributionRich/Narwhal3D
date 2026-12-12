#!/usr/bin/env python3
"""Qualified Linux/Windows branding dispatcher (#813): real Rust effects only.

Compiles blender_patches/branding_patcher.rs and drives it through the
production Python dispatcher (apply(..., qualified=True)) against a stock
fixture tree. Tripwires prove the retired Python window_icons/text engine is
never called on that branch; a flipped Windows icon byte with a stale digest
must refuse before any write. No Blender build or GUI is involved.
Run: python3 spike/test_branding_patcher.py
"""
import base64
import hashlib
import importlib.util
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
RUSTC = shutil.which("rustc")

# Owned (qualified) text edits are the Python EDITS minus the macOS plist.
OWNED_RELS = {
    "source/blender/windowmanager/intern/wm_window.cc",
    "intern/ghost/intern/GHOST_SystemX11.hh",
    "intern/ghost/intern/GHOST_SystemWayland.cc",
    "source/creator/creator_args.cc",
    "source/blender/windowmanager/intern/wm_init_exit.cc",
}


def load_branding():
    spec = importlib.util.spec_from_file_location(
        "narwhal_branding_qualified", ROOT / "blender_patches/apply_narwhal3d_branding.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def icns(payload=b"data"):
    return b"icns" + struct.pack(">I", 8 + len(payload)) + payload


def bundle_bytes(icons):
    return json.dumps({
        "schema": 1,
        "icons": {name: {"base64": base64.b64encode(data).decode(),
                         "sha256": hashlib.sha256(data).hexdigest()}
                  for name, data in icons.items()},
    }).encode()


@unittest.skipUnless(RUSTC, "rustc is required to compile branding_patcher.rs")
class QualifiedBrandingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.native = load_branding()
        cls.tmp = tempfile.mkdtemp(prefix="branding-patcher-test-")
        cls.tool = os.path.join(cls.tmp, "branding_patcher")
        subprocess.run([RUSTC, "--edition", "2024",
                        str(ROOT / "blender_patches/branding_patcher.rs"),
                        "-o", cls.tool], check=True, capture_output=True, text=True)
        cls.env = patch.dict(os.environ, {"NARWHAL3D_BRANDING_PATCHER": cls.tool})
        cls.env.start()

    @classmethod
    def tearDownClass(cls):
        cls.env.stop()
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def make_stock(self, icons=None):
        native = self.native
        root = Path(tempfile.mkdtemp(prefix="branding-stock-", dir=self.tmp))
        edits = [e for e in native.EDITS if e[0] in OWNED_RELS]
        fixtures = {}
        for rel, stock, _new, count in edits:
            fixtures.setdefault(rel, []).extend([stock] * count)
        for rel, chunks in fixtures.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("\n".join(chunks) + "\n", encoding="utf-8")
        icon_dest = root / native.ICON_DEST
        icon_dest.parent.mkdir(parents=True, exist_ok=True)
        icon_dest.write_text("<svg><!-- old --></svg>\n")
        for relative in (native.WINDOW_ICON_DESTS["x11"], native.WINDOW_ICON_DESTS["windows"]):
            path = root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"stock native icon")
        # Non-target sentinels: macOS plist + ICNS must be byte-identical after.
        plist = root / "release/darwin/Blender.app/Contents/Info.plist"
        plist.parent.mkdir(parents=True, exist_ok=True)
        plist.write_text("macos sentinel\n")
        (root / native.WINDOW_ICON_DESTS["macos"]).parent.mkdir(parents=True, exist_ok=True)
        (root / native.WINDOW_ICON_DESTS["macos"]).write_bytes(b"macos icns sentinel")
        payload_root = root.parent / (root.name + "-payload")
        payload_root.mkdir(exist_ok=True)
        icon = payload_root / "narwhal3d_app_icon.svg"
        icon.write_bytes(b"<svg>narwhal</svg>")
        if icons is None:
            icons = {
                "x11": b"static const unsigned long BLENDER_ICONS_WM_X11[] = {0};",
                "windows": b"\x00\x00\x01\x00ico-bytes",
                "macos": icns(),
            }
        (payload_root / native.WINDOW_ICON_BUNDLE).write_bytes(bundle_bytes(icons))
        return root, icon, icons

    def snapshot(self, root):
        return {str(p.relative_to(root)): p.read_bytes()
                for p in sorted(root.rglob("*")) if p.is_file()}

    def test_qualified_apply_through_dispatcher_never_calls_python_engine(self):
        native = self.native
        root, icon, icons = self.make_stock()
        before = self.snapshot(root)

        def tripwire(*args, **kwargs):
            raise AssertionError("retired Python branding engine was called")

        with patch.object(native, "window_icons", tripwire), \
                patch.object(native, "_apply_python", tripwire):
            changed = native.apply(str(root), str(icon), qualified=True)
        self.assertEqual(set(changed), OWNED_RELS | {
            native.ICON_DEST, native.WINDOW_ICON_DESTS["x11"],
            native.WINDOW_ICON_DESTS["windows"]})
        after = self.snapshot(root)
        for rel, data in before.items():
            if rel.startswith("release/darwin/"):
                self.assertEqual(after[rel], data, rel)
        for rel, _stock, new, count in native.EDITS:
            if rel in OWNED_RELS:
                self.assertEqual(after[rel].decode().count(new), count, rel)
        self.assertEqual(after[native.WINDOW_ICON_DESTS["windows"]], icons["windows"])
        self.assertEqual(after[native.WINDOW_ICON_DESTS["x11"]], icons["x11"])
        self.assertEqual(after[native.ICON_DEST], b"<svg>narwhal</svg>")
        # Banner anchor: the normal version printf count stays three.
        creator = after["source/creator/creator_args.cc"].decode()
        self.assertEqual(creator.count('printf("Narwhal 3D %s\\n", BKE_blender_version_string());'), 3)
        self.assertEqual(native.apply(str(root), str(icon), qualified=True), [])

    def test_windows_byte_flip_refuses_before_any_write(self):
        # Producer mutation: modify decoded Windows icon, keep stale digest.
        native = self.native
        icons = {
            "x11": b"static const unsigned long BLENDER_ICONS_WM_X11[] = {0};",
            "windows": b"\x00\x00\x01\x00ico-bytes",
            "macos": icns(),
        }
        root, icon, _ = self.make_stock(icons)
        bundle_path = icon.parent / native.WINDOW_ICON_BUNDLE
        bundle = json.loads(bundle_path.read_bytes())
        decoded = bytearray(base64.b64decode(bundle["icons"]["windows"]["base64"]))
        decoded[5] ^= 0xFF
        bundle["icons"]["windows"]["base64"] = base64.b64encode(bytes(decoded)).decode()
        bundle_path.write_bytes(json.dumps(bundle).encode())
        before = self.snapshot(root)
        with self.assertRaises(RuntimeError) as caught:
            native.apply(str(root), str(icon), qualified=True)
        self.assertIn("windows", str(caught.exception))
        self.assertEqual(self.snapshot(root), before)

    def test_bad_macos_digest_refuses_even_though_not_written(self):
        native = self.native
        root, icon, icons = self.make_stock()
        bundle_path = icon.parent / native.WINDOW_ICON_BUNDLE
        raw = bundle_path.read_bytes().decode()
        bad = raw.replace(hashlib.sha256(icons["macos"]).hexdigest(), "0" * 64)
        bundle_path.write_text(bad)
        before = self.snapshot(root)
        with self.assertRaises(RuntimeError):
            native.apply(str(root), str(icon), qualified=True)
        self.assertEqual(self.snapshot(root), before)

    def test_main_dispatches_to_rust_on_qualified_platform(self):
        native = self.native
        root, icon, _icons = self.make_stock()
        capture = []
        original_env = os.environ.get("NARWHAL3D_BRANDING_PATCHER")
        outputs = []
        import io
        from contextlib import redirect_stdout
        with patch.object(native, "SOURCE", str(root)), \
                patch.object(native, "ICON_SOURCE", str(icon)), \
                patch.object(sys, "platform", "linux"), \
                patch.object(native, "window_icons",
                             side_effect=AssertionError("python engine called")):
            with redirect_stdout(io.StringIO()) as out:
                native.main()
            outputs.append(out.getvalue())
        self.assertIn("patched: source/creator/creator_args.cc", outputs[0])
        self.assertEqual(capture, [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
