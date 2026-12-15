"""Stage-3 offline parity: native ONX_Model::Write/Read against rhino3dm, compared
SEMANTICALLY through the mirror's record digests (ids, names, layers, user strings incl.
Narwhal3D:Recipe, geometry/attribute archives, settings, properties, document strings).

Python is unavoidable HERE ONLY for the rhino3dm cross-reads (rhino3dm is a CPython
extension). The digest/compare/uncarried/base64 policy is tested in Rust (cargo test).

    python3.13 -B native/document_mirror/test_parity.py --library <.so> \
        --document-core <narwhal-document-core> [--case test_name]
"""
import argparse
import base64
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import unittest
import uuid
import zlib
from pathlib import Path

import rhino3dm as r3

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
from test_mirror import RECIPE, fixture, load  # noqa: E402

ARGS = None
M = None


def public_fixtures():
    """Every historical .3dm/.narwhal fixture in the PUBLIC tree, as (name, document.3dm).
    MEASURED 2026-12-03: no tracked .3dm/.narwhal files exist; the only historical
    document fixture is spike/fixtures/document_schema1_historical.json (a schema-1
    .narwhal container, zlib-hex) whose document member is document.3dm."""
    out = []
    tracked = subprocess.run(["git", "-C", str(ROOT), "ls-files"], capture_output=True, text=True,
                             check=True).stdout.split()
    for name in tracked:
        if name.endswith(".3dm"):
            out.append((name, ROOT / name))
        elif name.endswith(".narwhal"):
            out.append((name, unpack(ROOT / name)))
        elif name.startswith("spike/fixtures/") and name.endswith(".json"):
            data = json.loads((ROOT / name).read_text())
            if isinstance(data, dict) and data.get("encoding") == "zlib-hex" and "payload" in data:
                container = Path(tempfile.mkdtemp(dir=WORK)) / "fixture.narwhal"
                container.write_bytes(zlib.decompress(bytes.fromhex(data["payload"])))
                out.append((name, unpack(container)))
    return out


def unpack(container):
    stage = Path(tempfile.mkdtemp(dir=WORK)) / "stage"
    subprocess.run([ARGS.document_core, "unpack", str(container.resolve()), str(stage)], check=True,
                   capture_output=True)
    return stage / "document.3dm"


WORK = None


def rich_document(saved=True):
    """The fixture with non-default settings and document text. `saved`: as every real
    document is once saved -- written and re-read through rhino3dm, so it holds the
    format's DimStyle and RDK plug-in data (MEASURED: any 3dm write adds both)."""
    f, ids = fixture()
    f.Settings.ModelUnitSystem = r3.UnitSystem.Inches
    f.Settings.ModelAbsoluteTolerance = 0.001
    f.Strings["Narwhal3D:DocumentNote"] = "kept"
    if not saved:
        return f, ids
    path = Path(tempfile.mkdtemp(dir=WORK)) / "saved.3dm"
    assert f.Write(str(path), 8)
    loaded = r3.File3dm.Read(str(path))
    assert len(loaded.DimStyles) == 1 and len(loaded.PlugInData) == 1
    return loaded, ids


def full_document(saved):
    """Every kind of document-level state the snapshot carries, non-default: settings (units,
    tolerances, base point, URL, page units), RDK render settings (ground plane, sun, safe
    frame, skylight -- held only in the RDK document XML), properties (application),
    document strings, a child layer with a user string, and a named dimension style."""
    f, ids = fixture()
    s = f.Settings
    s.ModelUnitSystem, s.ModelAbsoluteTolerance, s.PageUnitSystem = r3.UnitSystem.Inches, 0.001, r3.UnitSystem.Feet
    s.ModelBasePoint, s.ModelUrl = r3.Point3d(1, 2, 3), "https://example.invalid/model"
    rs = s.RenderSettings
    rs.GroundPlane.Enabled, rs.GroundPlane.Altitude = True, 2.5
    rs.Sun.EnableOn, rs.SafeFrame.Enabled, rs.Skylight.Enabled = True, True, True
    f.ApplicationName, f.ApplicationUrl, f.ApplicationDetails = "Narwhal3D", "https://example.invalid", "snapshot test"
    f.Strings["Narwhal3D:DocumentNote"] = "kept"
    f.Strings["Second"] = "two"
    child = r3.Layer()
    child.Name, child.ParentLayerId = "Child", f.Layers[1].Id
    child.SetUserString("LayerNote", "on a child layer")
    f.Layers.Add(child)
    style = r3.DimensionStyle()
    style.Name, style.TextHeight = "Shop", 3.5
    f.DimStyles.Add(style)
    if not saved:
        return f, ids
    path = Path(tempfile.mkdtemp(dir=WORK)) / "full.3dm"
    assert f.Write(str(path), 8)
    return r3.File3dm.Read(str(path)), ids


def same_second():
    """openNURBS stamps revision times in whole seconds: start two first saves together."""
    time.sleep(1.02 - time.time() % 1.0)


class AnnotationTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue: all fixture state/assertions live in C++.
    # Run separately with test_reference_transfer.cpp as --library. This is a
    # same-runtime component test, never a product/host-policy qualification.
    def test_annotation_override_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        check = library.nwm_test_annotation_transfer
        check.argtypes = []
        check.restype = ctypes.c_int
        self.assertEqual(check(), 0, "native annotation override fixture failed; see SDK diagnostic/source line")


class UnknownUserDataTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue: the live document must be a real rhino3dm File3dm
    # (the other openNURBS runtime). Fixture state and assertions live in C++; run with
    # test_reference_transfer.cpp as --library. Not a product/host-policy qualification.
    def test_unknown_userdata_provenance_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        path = Path(tempfile.mkdtemp(dir=WORK)) / "foreign_userdata_v7.3dm"
        write = library.nwm_test_unknown_userdata_write
        write.argtypes = [ctypes.c_char_p]
        write.restype = ctypes.c_int
        self.assertEqual(write(str(path).encode()), 0, "native fixture file was not written")
        self.assertEqual(r3.File3dm.ReadArchiveVersion(str(path)), 70)
        live = r3.File3dm.Read(str(path))
        self.assertIsNotNone(live)
        check = library.nwm_test_unknown_userdata_transfer
        check.argtypes = [ctypes.py_object]
        check.restype = ctypes.c_int
        self.assertEqual(check(live), 0, "native unknown userdata fixture failed; see source line")


PUBLIC_PAYLOAD = bytes((i * 37 + 11) % 256 for i in range(300))   # sha256 9b854f0a...f300f2


def embedded_document():
    """Two embedded files of the public payload: index 0 READ from a saved document (the
    reader cleans its name and records a compressed length), index 1 ADDED afterwards
    (loaded: compressed length zero, name exactly as set)."""
    work = Path(tempfile.mkdtemp(dir=WORK))
    (work / "payload.bin").write_bytes(PUBLIC_PAYLOAD)
    f, _ids = fixture()
    first = r3.EmbeddedFile.Read(str(work / "payload.bin"))
    first.Filename = "C:/public/first.bin"
    f.EmbeddedFiles.Add(first)
    assert f.Write(str(work / "embedded.3dm"), 8)
    live = r3.File3dm.Read(str(work / "embedded.3dm"))
    second = r3.EmbeddedFile.Read(str(work / "payload.bin"))
    second.Filename = "C:/public/second.bin"
    live.EmbeddedFiles.Add(second)
    return live


class EmbeddedFileTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue: the live document must be a real rhino3dm File3dm
    # (the other openNURBS runtime). Literal assertions live in C++; run with
    # test_reference_transfer.cpp as --library.
    def test_embedded_file_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        live = embedded_document()
        self.assertEqual([(x.Filename, x.Length) for x in live.EmbeddedFiles],
                         [("/public/first.bin", 300), ("C:/public/second.bin", 300)])
        check = library.nwm_test_embedded_file_transfer
        check.argtypes = [ctypes.py_object]
        check.restype = ctypes.c_int
        self.assertEqual(check(live), 0, "native embedded file fixture failed; see source line")
        refusals = library.nwm_test_embedded_file_refusals
        refusals.argtypes = []
        refusals.restype = ctypes.c_int
        self.assertEqual(refusals(), 0, "native embedded file refusal fixture failed; see source line")


def render_content_document():
    """Read from a saved document: a material "Public red" holding a texture child in slot
    "bitmap-texture" and a double parameter (amount 100/3), an environment "Public sky";
    then a texture added after the read (never saved). MEASURED: rhino3dm's
    RenderMaterial.SetChild rejects its own RenderTexture, so the child is given as XML."""
    work = Path(tempfile.mkdtemp(dir=WORK))
    f, _ids = fixture()
    red = r3.RenderMaterial()
    assert red.SetParameter("diffuse", "0.25,0.5,0.75,1")
    child = ('<texture instance-name="Public texture" child-slot-name="bitmap-texture" '
             'plug-in-id="16592D58-4A2F-401D-BF5E-3B87741C1B1B"><parameters>'
             '<filename type="string">C:/public/tex.png</filename></parameters></texture>')
    assert red.SetXML(red.XML(False).rstrip().replace("</material>", child + "</material>"))
    red.Name = "Public red"
    assert red.SetChildSlotAmount(100 / 3, "bitmap-texture")
    f.RenderContent.Add(red)
    sky = r3.RenderEnvironment()
    sky.Name = "Public sky"
    f.RenderContent.Add(sky)
    assert f.Write(str(work / "content.3dm"), 8)
    live = r3.File3dm.Read(str(work / "content.3dm"))
    added = r3.RenderTexture()
    added.FileName = "C:/public/added.png"
    assert added.SetChildSlotAmount(100 / 3, "bump")
    live.RenderContent.Add(added)
    return live


class RenderContentTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue (the live document must be a rhino3dm File3dm);
    # literal assertions live in C++. Run with test_reference_transfer.cpp as --library.
    def test_render_content_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        live = render_content_document()
        self.assertEqual([(c.Kind, c.Name) for c in live.RenderContent],
                         [("material", "Public red"), ("environment", "Public sky"), ("texture", "")])
        check = library.nwm_test_render_content_transfer
        check.argtypes = [ctypes.py_object]
        check.restype = ctypes.c_int
        self.assertEqual(check(live), 0, "native render content fixture failed; see source line")
        same = library.nwm_test_render_content_same_runtime
        same.argtypes = []
        same.restype = ctypes.c_int
        self.assertEqual(same(), 0, "native render content same-runtime fixture failed; see source line")

    def test_uncarried_write_refusal(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        target = Path(tempfile.mkdtemp(dir=WORK)) / "refused.3dm"
        check = library.nwm_test_uncarried_write_refusal
        check.argtypes = [ctypes.c_char_p]
        check.restype = ctypes.c_int
        self.assertEqual(check(str(target).encode()), 0, "uncarried write refusal fixture failed; see source line")
        self.assertFalse(target.exists())


class InstanceDefinitionUserDataTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue: the live document must be a rhino3dm File3dm read
    # from a version-70 file our runtime writes (rhino3dm cannot create foreign plug-in
    # userdata), and rhino3dm's own save is the reference. Assertions live in C++; run with
    # test_reference_transfer.cpp as --library.
    def test_idef_userdata_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        work = Path(tempfile.mkdtemp(dir=WORK))
        source, native, encoded = work / "idef_goo_v7.3dm", work / "native.3dm", work / "encoded.3dm"
        write = library.nwm_test_idef_goo_write
        write.argtypes = [ctypes.c_char_p]
        write.restype = ctypes.c_int
        self.assertEqual(write(str(source).encode()), 0, "native fixture file was not written")
        self.assertEqual(r3.File3dm.ReadArchiveVersion(str(source)), 70)
        live = r3.File3dm.Read(str(source))
        self.assertEqual([d.Name for d in live.InstanceDefinitions], ["Public block"])
        check = library.nwm_test_idef_goo_transfer
        check.argtypes = [ctypes.py_object, ctypes.c_char_p]
        check.restype = ctypes.c_int
        self.assertEqual(check(live, str(native).encode()), 0, "native idef userdata fixture failed; see source line")
        encoded.write_bytes(base64.b64decode(live.Encode()))
        files = library.nwm_test_idef_goo_files
        files.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
        files.restype = ctypes.c_int
        self.assertEqual(files(str(native).encode(), str(encoded).encode()), 0,
                         "native save differs from rhino3dm's save; see source line")
        for path in (native, encoded):
            self.assertEqual([d.Name for d in r3.File3dm.Read(str(path)).InstanceDefinitions], ["Public block"])


class SlotUserDataTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue, as for block definitions: the live documents are
    # rhino3dm File3dm objects read from version-70 files our runtime writes, and rhino3dm's
    # own save is the reference. Assertions live in C++ (test_reference_transfer.cpp, as
    # --library). Slots: 0 geometry, 1 attributes, 2 layer, 3 dimension style, 4 annotation,
    # 5 annotation with overrides, 6 inside an annotation's override style; -1 all at once.
    def test_slot_userdata_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        write, check, files = (library.nwm_test_slot_goo_write, library.nwm_test_slot_goo_transfer,
                               library.nwm_test_slot_goo_files)
        write.argtypes, write.restype = [ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        check.argtypes, check.restype = [ctypes.py_object, ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        files.argtypes, files.restype = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        for slot in (0, 1, 2, 3, 4, 5, 6, -1):
            with self.subTest(slot=slot):
                work = Path(tempfile.mkdtemp(dir=WORK))
                source, native, encoded = work / "slot_goo_v7.3dm", work / "native.3dm", work / "encoded.3dm"
                self.assertEqual(write(str(source).encode(), slot), 0, "native fixture file was not written")
                self.assertEqual(r3.File3dm.ReadArchiveVersion(str(source)), 70)
                live = r3.File3dm.Read(str(source))
                self.assertEqual([layer.Name for layer in live.Layers], ["Goo layer"])
                self.assertEqual(check(live, str(native).encode(), slot), 0,
                                 "native slot userdata fixture failed; see source line")
                encoded.write_bytes(base64.b64decode(live.Encode()))
                self.assertEqual(files(str(native).encode(), str(encoded).encode(), slot), 0,
                                 "native save differs from rhino3dm's save; see source line")
                for path in (native, encoded):
                    self.assertEqual([layer.Name for layer in r3.File3dm.Read(str(path)).Layers], ["Goo layer"])
                if slot == -1:
                    self.publications(live)

    def publications(self, live):
        """Incremental and witness publications of objects holding goo update in place:
        a dropped or reordered goo item would fail the post-publication record check and
        rebuild instead."""
        mod = load("_narwhal_document_mirror", ARGS.library)
        mirror = mod.build(live)
        self.assertIsNone(mod.verify(mirror, live))
        curve, overridden = "71000000-0000-0000-0000-00000000000a", "71000000-0000-0000-0000-00000000000f"
        live.Objects.FindId(curve).Attributes.Name = "Goo curve renamed"
        result = mod.publish(mirror, live, [curve])
        self.assertEqual((result["rebuilt"], result["updated"], result["check"]), (False, 1, "incremental"),
                         result["report"])
        live.Objects.FindId(overridden).Geometry.Transform(r3.Transform.Translation(0, 0, 2))
        try:
            witness = mod.witness(live)
        except RuntimeError as error:
            self.fail(f"witness refused: {error}")
        result = mod.publish(mirror, live, [overridden], witness=witness)
        self.assertEqual((result["rebuilt"], result["updated"], result["check"]), (False, 1, "witness"),
                         result["report"])
        self.assertEqual(mod.witness(mirror), witness)
        # An annotation whose override style holds a user string, then goo (nested order).
        nested = "71000000-0000-0000-0000-000000000010"
        live.Objects.FindId(nested).Geometry.Transform(r3.Transform.Translation(0, 1, 0))
        result = mod.publish(mirror, live, [nested])
        self.assertEqual((result["rebuilt"], result["updated"], result["check"]), (False, 1, "incremental"),
                         result["report"])
        self.assertIsNone(mod.verify(mirror, live))


class NestedUserDataTransfer(unittest.TestCase):
    # Minimal unavoidable CPython glue, as for the slots: live documents are rhino3dm File3dm
    # objects read from version-70 files our runtime writes; rhino3dm's own save is the
    # reference. Assertions live in C++ (test_reference_transfer.cpp, as --library).
    # Containers: 0 extrusion profile, 1 extrusion cached mesh, 2 Brep face mesh, 3 hatch loop,
    # 4 curve-on-surface, 5 material texture, 6 texture mapping primitive, 7 render settings,
    # 8 view viewports, 9 history record value (unreachable: refused); -1 all but 9.
    def test_nested_userdata_transfer(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        write, check, files = (library.nwm_test_nested_goo_write, library.nwm_test_nested_goo_transfer,
                               library.nwm_test_nested_goo_files)
        write.argtypes, write.restype = [ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        check.argtypes, check.restype = [ctypes.py_object, ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        files.argtypes, files.restype = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        for container in (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, -1):
            with self.subTest(container=container):
                work = Path(tempfile.mkdtemp(dir=WORK))
                source, native, encoded = work / "nested_goo_v7.3dm", work / "native.3dm", work / "encoded.3dm"
                self.assertEqual(write(str(source).encode(), container), 0, "native fixture file was not written")
                self.assertEqual(r3.File3dm.ReadArchiveVersion(str(source)), 70)
                live = r3.File3dm.Read(str(source))
                self.assertEqual([layer.Name for layer in live.Layers], ["Nested layer"])
                self.assertEqual(check(live, str(native).encode(), container), 0,
                                 "native nested userdata fixture failed; see source line")
                if container == 9:
                    self.assertFalse(native.exists())
                    continue
                encoded.write_bytes(base64.b64decode(live.Encode()))
                self.assertEqual(files(str(native).encode(), str(encoded).encode(), container), 0,
                                 "native save differs from rhino3dm's save; see source line")


class NativeTables(unittest.TestCase):
    # Minimal unavoidable CPython glue: rhino3dm 8.35 cannot add hatch patterns, texture
    # mappings or history records, so the live document is a rhino3dm File3dm read from a file
    # our runtime writes, and rhino3dm's own save is the reference. Assertions live in C++
    # (test_reference_transfer.cpp, as --library).
    def test_native_tables_are_carried_exactly(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        write, check, files = (library.nwm_test_tables_write, library.nwm_test_tables_transfer,
                               library.nwm_test_tables_files)
        write.argtypes, write.restype = [ctypes.c_char_p], ctypes.c_int
        check.argtypes, check.restype = [ctypes.py_object, ctypes.c_char_p], ctypes.c_int
        files.argtypes, files.restype = [ctypes.c_char_p, ctypes.c_char_p], ctypes.c_int
        work = Path(tempfile.mkdtemp(dir=WORK))
        source, native, encoded = work / "tables.3dm", work / "native.3dm", work / "encoded.3dm"
        self.assertEqual(write(str(source).encode()), 0, "native fixture file was not written")
        live = r3.File3dm.Read(str(source))
        self.assertIsNotNone(live)
        self.assertEqual(check(live, str(native).encode()), 0, "native tables fixture failed; see source line")
        encoded.write_bytes(base64.b64decode(live.Encode()))
        self.assertEqual(files(str(native).encode(), str(encoded).encode()), 0,
                         "native save differs from rhino3dm's save; see source line")


class RdkAttributeOrder(unittest.TestCase):
    # Minimal unavoidable CPython glue: the live document is a rhino3dm File3dm read from a
    # file our runtime writes (rhino3dm exposes no raw RDK document XML), and rhino3dm's own
    # save is the reference. Assertions live in C++ (test_reference_transfer.cpp, as --library).
    def test_rdk_attribute_order(self):
        import ctypes
        library = ctypes.PyDLL(ARGS.library)
        write, check, files = (library.nwm_test_rdk_order_write, library.nwm_test_rdk_order_transfer,
                               library.nwm_test_rdk_order_files)
        write.argtypes, write.restype = [ctypes.c_char_p], ctypes.c_int
        check.argtypes, check.restype = [ctypes.py_object, ctypes.c_char_p], ctypes.c_int
        files.argtypes, files.restype = [ctypes.c_char_p, ctypes.c_char_p], ctypes.c_int
        work = Path(tempfile.mkdtemp(dir=WORK))
        source, native, encoded = work / "rdk_order.3dm", work / "native.3dm", work / "encoded.3dm"
        self.assertEqual(write(str(source).encode()), 0, "native fixture file was not written")
        live = r3.File3dm.Read(str(source))
        self.assertIsNotNone(live)
        self.assertEqual(check(live, str(native).encode()), 0, "native RDK order fixture failed; see source line")
        encoded.write_bytes(base64.b64decode(live.Encode()))
        self.assertEqual(files(str(native).encode(), str(encoded).encode()), 0,
                         "native save differs from rhino3dm's save; see source line")


    def test_save_job_writes_a_document_rhino3dm_resaves_differently(self):
        """MEASURED (owner corpus, 2026-12-15): a rhino3dm read+save is not a fixed point --
        the file holds the RDK attributes "cba", a read holds "abc", and rhino3dm's own save
        of that read writes "abc". The save job reads the app's save, so the native file can
        only equal rhino3dm's own save of what it read; it is accepted when every record that
        differs from the save is one rhino3dm's own re-save changes too."""
        import ctypes
        import importlib.machinery
        import importlib.util
        from unittest import mock
        sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
        from narwhal3d import mirror_job, native_document_mirror as ndm
        write = ctypes.PyDLL(ARGS.library).nwm_test_rdk_order_write
        write.argtypes, write.restype = [ctypes.c_char_p], ctypes.c_int
        scratch = Path(tempfile.mkdtemp(dir=WORK))
        saved = scratch / "rhino3dm.3dm"
        self.assertEqual(write(str(saved).encode()), 0, "native fixture file was not written")
        (scratch / "archive-path").write_text(str(saved), encoding="utf-8")
        loader = importlib.machinery.ExtensionFileLoader("_narwhal_document_mirror", ARGS.library)
        module = importlib.util.module_from_spec(
            importlib.util.spec_from_file_location("_narwhal_document_mirror", ARGS.library, loader=loader))
        loader.exec_module(module)
        with mock.patch.object(ndm, "load", lambda: module), mock.patch.dict(ndm._loaded, {"digest": "test"}):
            report = mirror_job.run(scratch, "write")
        self.assertEqual((report["outcome"], report.get("reason")), ("written", None), report)

    def test_subd_serial_number_is_not_compared(self):
        """MEASURED (owner corpus, 2026-12-15): a SubD archive holds the runtime
        GeometryContentSerialNumber, so two reads of one file recorded different SubD bytes
        and every document holding a SubD was a native mismatch. The record leaves exactly
        that counter out; the save job then writes the file."""
        import ctypes
        import importlib.machinery
        import importlib.util
        from unittest import mock
        sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
        from narwhal3d import mirror_job, native_document_mirror as ndm
        write = ctypes.PyDLL(ARGS.library).nwm_test_subd_write
        write.argtypes, write.restype = [ctypes.c_char_p, ctypes.c_int], ctypes.c_int
        scratch = Path(tempfile.mkdtemp(dir=WORK))
        saved, taller = scratch / "rhino3dm.3dm", scratch / "taller.3dm"
        self.assertEqual(write(str(saved).encode(), 2), 0, "native SubD fixture file was not written")
        self.assertEqual(write(str(taller).encode(), 3), 0, "native SubD fixture file was not written")
        loader = importlib.machinery.ExtensionFileLoader("_narwhal_document_mirror", ARGS.library)
        module = importlib.util.module_from_spec(
            importlib.util.spec_from_file_location("_narwhal_document_mirror", ARGS.library, loader=loader))
        loader.exec_module(module)
        first, second = module.records(module.read(str(saved))), module.records(module.read(str(saved)))
        self.assertEqual(first, second, "two reads of one file record the same SubD")
        other = module.records(module.read(str(taller)))
        self.assertNotEqual(first, other, "the SubD itself is compared")
        live = r3.File3dm.Read(str(saved))
        self.assertEqual([o.Geometry.ObjectType for o in live.Objects], [r3.ObjectType.SubD])
        (scratch / "archive-path").write_text(str(saved), encoding="utf-8")
        with mock.patch.object(ndm, "load", lambda: module), mock.patch.dict(ndm._loaded, {"digest": "test"}):
            report = mirror_job.run(scratch, "write")
        self.assertEqual((report["outcome"], report.get("reason")), ("written", None), report)


class Parity(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(dir=WORK))

    def path(self, name):
        return str(self.dir / name)

    def built(self, live):
        try:
            return M.build(live)
        except RuntimeError as error:   # the build's own convergence compare: an assertion
            self.fail(f"mirror build failed: {error}")

    # (a) native write -> rhino3dm read
    def test_native_write_then_rhino3dm_read(self):
        live, ids = rich_document()
        mirror = self.built(live)
        self.assertEqual(M.uncarried(mirror), [])
        M.write(mirror, self.path("native.3dm"))
        back = r3.File3dm.Read(self.path("native.3dm"))
        self.assertIsNone(M.verify(self.built(back), live))
        self.assertEqual(back.Objects.FindId(ids["sphere"]).Geometry.GetUserString(RECIPE),
                         '{"kind":"sphere","r":3}')
        self.assertEqual(back.Settings.ModelUnitSystem, r3.UnitSystem.Inches)
        self.assertEqual([tuple(item) for item in back.Strings], [("Narwhal3D:DocumentNote", "kept")])

    # (b) rhino3dm write -> native read
    def test_rhino3dm_write_then_native_read(self):
        live, _ids = rich_document()
        self.assertTrue(live.Write(self.path("sdk-written.3dm"), 8))
        self.assertIsNone(M.verify(M.read(self.path("sdk-written.3dm")), live))
        self.assertIsNone(M.verify(M.read(self.path("sdk-written.3dm")), r3.File3dm.Read(self.path("sdk-written.3dm"))))

    # (c) native write -> native read
    def test_native_write_then_native_read(self):
        live, _ids = rich_document()
        M.write(self.built(live), self.path("native.3dm"))
        self.assertIsNone(M.verify(M.read(self.path("native.3dm")), live))

    def test_rdk_entry_is_derived_state(self):
        """OURS: the RDK document user-data entry is digested as derived. MEASURED: a render
        setting changed through rhino3dm after a read updates the live RDK document XML but
        leaves the live RDK user-data entry as read (stale) until a save regenerates it; the
        snapshot carries the live XML, and the native save regenerates the entry from it."""
        live, _ids = rich_document()
        live.Settings.RenderSettings.GroundPlane.Enabled = True
        live.Settings.RenderSettings.GroundPlane.Altitude = 7.25
        M.write(self.built(live), self.path("native.3dm"))
        self.assertIsNone(M.verify(M.read(self.path("native.3dm")), live))
        back = r3.File3dm.Read(self.path("native.3dm")).Settings.RenderSettings.GroundPlane
        self.assertEqual((back.Enabled, back.Altitude), (True, 7.25))

    def test_settings_and_document_strings_reach_the_digest(self):
        live, _ids = rich_document()
        mirror = self.built(live)
        live.Settings.ModelUnitSystem = r3.UnitSystem.Meters
        self.assertEqual(M.verify(mirror, live), "document field settings differs")
        live.Settings.ModelUnitSystem = r3.UnitSystem.Inches
        live.Strings["Narwhal3D:DocumentNote"] = "changed"
        self.assertEqual(M.verify(mirror, live), "document field user_strings differs")

    def test_render_settings_reach_the_digest(self):
        """MEASURED: a render setting held only in the RDK document XML (ground plane, safe
        frame, ...) changes no other record -- ON_3dmSettings::Write omits that XML -- so the
        mirror missed it after build. The document record now digests the XML."""
        live, _ids = rich_document()
        mirror = self.built(live)
        self.assertIsNone(M.verify(mirror, live))
        live.Settings.RenderSettings.GroundPlane.Altitude = 7.25
        self.assertEqual(M.verify(mirror, live), "document field rdk_document_xml differs")
        live.Settings.RenderSettings.GroundPlane.Altitude = 0.0
        self.assertIsNone(M.verify(mirror, live))
        live.Settings.RenderSettings.SafeFrame.Enabled = not live.Settings.RenderSettings.SafeFrame.Enabled
        self.assertEqual(M.verify(mirror, live), "document field rdk_document_xml differs")
        result = M.publish(mirror, live, [], full=True)
        self.assertEqual((result["rebuilt"], result["report"]), (True, "document field rdk_document_xml differs"))
        self.assertIsNone(M.verify(mirror, live))
        M.write(mirror, self.path("native.3dm"))
        self.assertEqual(r3.File3dm.Read(self.path("native.3dm")).Settings.RenderSettings.SafeFrame.Enabled,
                         live.Settings.RenderSettings.SafeFrame.Enabled)

    # (d) every historical fixture in the public tree
    def test_public_historical_fixtures(self):
        fixtures = public_fixtures()
        print(f"\n  public historical fixtures: {[name for name, _ in fixtures]}", file=sys.stderr)
        self.assertEqual(len(fixtures), 1, "the measured public fixture list changed; review it")
        for name, document in fixtures:
            with self.subTest(fixture=name):
                live = r3.File3dm.Read(str(document))
                native = M.read(str(document))
                self.assertIsNone(M.verify(native, live), name)
                records = M.records(native)
                self.assertIn(b"Narwhal3D:Recipe", records)
                first = self.path("resaved-1.3dm")
                M.write(native, first)
                self.assertIsNone(M.verify(self.built(r3.File3dm.Read(first)), live), name)
                self.assertIsNone(M.verify(M.read(first), live), name)
                again = M.read(first)
                M.write(again, self.path("resaved-2.3dm"))
                self.assertEqual(M.records(M.read(self.path("resaved-2.3dm"))), records,
                                 "a second native re-save is semantically identical")

    # ------------------------------- the DECLARED live side effect (rhino3dm's own Encode)
    def twins(self, saved):
        """Two identical documents; the mirror works on the first only. rhino3dm exposes
        no modified/dirty state on File3dm (MEASURED: no such member), so none is compared."""
        def copy_of(f):
            # Identical twins: both copied from ONE source (Duplicate bumps userdata copy
            # counts, which rhino3dm's raw Encode includes). Never serialize a live document
            # here -- that would be the very side effect under test.
            twin = r3.File3dm()
            for layer in f.Layers:
                copy = r3.Layer()
                copy.Name, copy.Id = layer.Name, layer.Id
                twin.Layers.Add(copy)
            for item in f.Objects:
                attributes = r3.ObjectAttributes()
                attributes.Name, attributes.LayerIndex, attributes.Id = (
                    item.Attributes.Name, item.Attributes.LayerIndex, item.Attributes.Id)
                twin.Objects.Add(item.Geometry.Duplicate(), attributes)
            twin.Settings.ModelUnitSystem, twin.Settings.ModelAbsoluteTolerance = (
                f.Settings.ModelUnitSystem, f.Settings.ModelAbsoluteTolerance)
            twin.Strings["Narwhal3D:DocumentNote"] = "kept"
            return twin
        source, _ids = rich_document(saved=False)
        if not saved:
            return copy_of(source), copy_of(source)
        assert copy_of(source).Write(self.path("twin.3dm"), 8)
        return r3.File3dm.Read(self.path("twin.3dm")), r3.File3dm.Read(self.path("twin.3dm"))

    @staticmethod
    def state(f):
        def created(doc):
            try:
                return str(doc.Created), str(doc.LastEdited)
            except Exception:  # noqa: BLE001 -- unset times raise in rhino3dm 8.35
                return "unset"
        s = f.Settings
        return {
            "objects": [(str(o.Attributes.Id), o.Geometry.Encode()["data"], o.Attributes.Name,
                         o.Attributes.LayerIndex) for o in f.Objects],
            "layers": [(str(x.Id), x.Name) for x in f.Layers],
            # MEASURED: a default dimstyle's id is generated per READ, so twins differ there.
            "dimstyles": [x.Name for x in f.DimStyles],
            "tables": (len(f.Groups), len(f.Materials), len(f.Linetypes)),
            "settings": [getattr(s, n) for n in ("ModelUnitSystem", "ModelAbsoluteTolerance", "ModelUrl",
                                                 "ModelRelativeTolerance", "PageUnitSystem")],
            "strings": [tuple(x) for x in f.Strings], "rdk_xml": f.RdkXml(),
            "plugins": len(f.PlugInData), "revision": f.Revision, "times": created(f),
        }

    def exercise(self, f):
        mirror = self.built(f)
        attributes = r3.ObjectAttributes()
        attributes.Id = "99999999-0000-0000-0000-000000000009"
        f.Objects.AddPoint(4, 5, 6, attributes)
        M.publish(mirror, f, [str(attributes.Id)])
        M.publish(mirror, f, [], witness=M.witness(f))
        self.assertIsNone(M.verify(mirror, f))
        M.write(mirror, self.path("mirror-side.3dm"))
        return mirror

    def test_only_declared_live_change(self):
        """The host-runtime snapshot changes NOTHING on the live document, saved or never
        saved: no RDK user-data entry, no revision history, no times (the former Encode path
        stamped both on a never-saved document). Checked through rhino3dm's accessors AND
        byte-for-byte through rhino3dm's own complete serialization of the twins."""
        for saved in (True, False):
            with self.subTest(saved=saved):
                a, b = self.twins(saved)
                encoded_before = a.Encode() if saved else None   # Encode leaves a SAVED document unchanged
                time.sleep(1.1)                       # a revision stamp would now differ
                self.exercise(a)
                M.publish(M.build(a), a, [], full=True)
                M.digests(a), M.records(a), M.document_xml(a)
                attributes = r3.ObjectAttributes()
                attributes.Id = "99999999-0000-0000-0000-000000000009"
                b.Objects.AddPoint(4, 5, 6, attributes)
                sa, sb = self.state(a), self.state(b)
                self.assertEqual(sorted(key for key in sa if sa[key] != sb[key]), [])
                self.assertEqual((sa["plugins"], sa["revision"]), (1, 1) if saved else (0, 0))
                if saved:
                    # (the twins' default dimension style ids differ: generated per READ)
                    a.Objects.Delete("99999999-0000-0000-0000-000000000009")
                    self.assertEqual(a.Encode(), encoded_before, "rhino3dm serializes it byte-identically")
                else:
                    same_second()
                    self.assertEqual(a.Encode(), b.Encode(), "the twins serialize byte-identically")

    def test_later_rhino3dm_save_is_semantically_identical(self):
        """A rhino3dm save after mirror activity equals the same save without it, record for
        record, for a never-saved document too: its revision history (creation time included)
        is stamped by that save, not by the mirror. A never-saved document's files are
        byte-identical (written to one path; saved twins differ in their per-read dimstyle id)."""
        for saved in (True, False):
            with self.subTest(saved=saved):
                a, b = self.twins(saved)
                self.exercise(a)
                attributes = r3.ObjectAttributes()
                attributes.Id = "99999999-0000-0000-0000-000000000009"
                b.Objects.AddPoint(4, 5, 6, attributes)
                time.sleep(1.1)                       # a stamp taken by the mirror would differ
                pa, pb, one = self.path("with-mirror.3dm"), self.path("without-mirror.3dm"), self.path("one.3dm")
                same_second()
                self.assertTrue(a.Write(one, 8))
                bytes_a = Path(one).read_bytes()
                self.assertTrue(b.Write(one, 8))
                if not saved:
                    self.assertEqual(bytes_a, Path(one).read_bytes())
                self.assertTrue(a.Write(pa, 8) and b.Write(pb, 8))
                ra, rb = M.read(pa), M.read(pb)
                self.assertIsNone(M.verify(ra, r3.File3dm.Read(pa)))
                da, db = M.digests(ra), M.digests(rb)
                self.assertEqual(len(da), len(db))
                self.assertEqual([(x[0], x[1]) for x, y in zip(da, db) if x != y], [])

    def test_snapshot_is_complete_against_rhino3dm_encode(self):
        """The host-runtime snapshot carries everything the former Encode path carried.
        Saved document: the mirror's records equal those of a native read of rhino3dm's own
        Encode bytes, and Encode itself changes nothing. Saved and never saved: the mirror's
        native save equals rhino3dm's Encode record for record, RDK document XML included."""
        for saved in (True, False):
            with self.subTest(saved=saved):
                live, _ids = full_document(saved)
                mirror = self.built(live)
                self.assertEqual(M.uncarried(mirror), [])
                before = M.records(live)
                native, encoded = self.path("native.3dm"), self.path("encoded.3dm")
                same_second()
                M.write(mirror, native)
                Path(encoded).write_bytes(base64.b64decode(live.Encode()))
                if saved:
                    self.assertEqual(M.records(live), before)
                    self.assertIsNone(M.verify(M.read(encoded), live))
                    self.assertEqual(M.records(mirror), M.records(M.read(encoded)))
                    self.assertEqual(M.document_xml(mirror), M.document_xml(M.read(encoded)))
                self.assertEqual(M.records(M.read(native)), M.records(M.read(encoded)))
                self.assertEqual(M.document_xml(M.read(native)), M.document_xml(M.read(encoded)))
                back = r3.File3dm.Read(native)
                self.assertEqual(back.RdkXml(), r3.File3dm.Read(encoded).RdkXml())
                rs = back.Settings.RenderSettings
                self.assertEqual((rs.GroundPlane.Enabled, rs.GroundPlane.Altitude, rs.Sun.EnableOn,
                                  rs.SafeFrame.Enabled, rs.Skylight.Enabled), (True, 2.5, True, True, True))
                self.assertEqual((back.ApplicationName, back.ApplicationDetails), ("Narwhal3D", "snapshot test"))
                self.assertEqual([tuple(x) for x in back.Strings], [("Narwhal3D:DocumentNote", "kept"), ("Second", "two")])
                self.assertEqual((back.Settings.ModelUrl, back.Settings.PageUnitSystem), ("https://example.invalid/model", r3.UnitSystem.Feet))
                self.assertIn("Shop", [x.Name for x in back.DimStyles])
                child = [x for x in back.Layers if x.Name == "Child"][0]
                self.assertEqual((str(child.ParentLayerId), child.GetUserString("LayerNote")), (str(back.Layers[1].Id), "on a child layer"))

    # ---------------------------------------------------- refusals, never a lossy file
    def carried(self, live):
        """The mirror carries every table: its native write equals rhino3dm's own encoding
        of the same document record for record (exact archives), and reads back."""
        mirror = self.built(live)
        self.assertEqual(M.uncarried(mirror), [])
        native, encoded = self.path("carried.3dm"), self.path("carried-encoded.3dm")
        same_second()
        M.write(mirror, native)
        Path(encoded).write_bytes(base64.b64decode(live.Encode()))
        self.assertEqual(M.records(M.read(native)), M.records(M.read(encoded)))
        return r3.File3dm.Read(native)

    def test_groups_are_carried_exactly(self):
        live, _ids = rich_document()
        group = r3.Group()
        group.Name = "G"
        live.Groups.Add(group)
        attributes = r3.ObjectAttributes()
        attributes.AddToGroup(0)
        live.Objects.AddPoint(1, 2, 3, attributes)
        back = self.carried(live)
        self.assertEqual([g.Name for g in back.Groups], ["G"])
        self.assertIn([0], [list(o.Attributes.GetGroupList() or []) for o in back.Objects])

    def test_standalone_reference_transfer_is_exact(self):
        """Actual SDK integration only: native transfer must not remap absent tables.
        No private corpus bytes/names. The materials and group tables are carried too.
        """
        live, _ids = rich_document()
        for number in range(3):
            material = r3.Material()
            material.Name = f"Public material {number}"
            live.Materials.Add(material)
        layer = live.Layers[0]
        layer.RenderMaterialIndex = 2
        layer.SetUserString("Public layer key", "retain exact payload")
        group = r3.Group()
        group.Name = "Public group"
        live.Groups.Add(group)
        attributes = r3.ObjectAttributes()
        attributes.SetUserString("Public attributes key", "retain exact payload")
        live.Objects.AddPoint(11, 12, 13, attributes)
        path = self.path("public-reference-transfer.3dm")
        self.assertTrue(live.Write(path, 8))
        live = r3.File3dm.Read(path)
        before = M.records(live)
        try:
            mirror = M.build(live)
        except RuntimeError as exc:
            self.fail(f"exact standalone reference transfer failed: {exc}")
        self.assertIsNone(M.verify(mirror, live))
        self.assertEqual(M.records(mirror), before)
        self.assertEqual(M.records(live), before, "live archives unchanged")
        self.assertEqual(live.Layers[0].RenderMaterialIndex, 2)
        self.assertEqual(M.uncarried(mirror), [])
        back = self.carried(live)
        self.assertEqual(back.Layers[0].RenderMaterialIndex, 2)
        self.assertEqual([m.Name for m in back.Materials][:3], [f"Public material {n}" for n in range(3)])
        # The live-built mirror now owns these tables exactly as an ordinary native read does.
        native = M.read(path)
        self.assertIsNone(M.verify(native, live))
        M.write(native, self.path("owned-roundtrip.3dm"))
        self.assertEqual(M.records(M.read(self.path("carried.3dm"))),
                         M.records(M.read(self.path("owned-roundtrip.3dm"))))
        back = r3.File3dm.Read(self.path("owned-roundtrip.3dm"))
        self.assertEqual(back.Layers[0].RenderMaterialIndex, 2)
        self.assertEqual([str(m.Id) for m in back.Materials], [str(m.Id) for m in live.Materials])
        self.assertEqual([str(g.Id) for g in back.Groups], [str(g.Id) for g in live.Groups])
        self.assertIsNone(M.verify(M.read(self.path("owned-roundtrip.3dm")), live))
        # Exact same-identity object insertion must preserve material/group links.
        attributes.MaterialIndex = 1
        attributes.MaterialSource = r3.ObjectMaterialSource.MaterialFromObject
        attributes.AddToGroup(0)
        brep = r3.Brep.CreateFromBoundingBox(r3.BoundingBox(0, 0, 0, 1, 2, 3))
        linked_id = str(live.Objects.AddBrep(brep, attributes))
        before = M.records(live)
        try:
            exact = M.build(live)
        except RuntimeError as exc:
            self.fail(f"exact object attribute insertion failed: {exc}")
        self.assertIsNone(M.verify(exact, live))
        self.assertEqual(M.records(exact), before)
        self.assertEqual(M.records(live), before)
        self.assertEqual(M.uncarried(exact), [])
        linked = self.path("linked-objects.3dm")
        M.write(exact, linked)
        self.assertIsNone(M.verify(M.read(linked), live))
        back = r3.File3dm.Read(linked)
        brep_attributes = [o.Attributes for o in back.Objects if str(o.Attributes.Id) == linked_id]
        self.assertEqual(len(brep_attributes), 1)
        self.assertEqual(brep_attributes[0].MaterialIndex, 1)
        self.assertEqual(list(brep_attributes[0].GetGroupList()), [0])

    def test_render_content_is_carried_exactly(self):
        """Render content is carried: the mirror's native save equals rhino3dm's own save of
        the same document record for record (each content's XML text, kind and identity
        included), and the RDK document XML too. MEASURED boundary: both saves persist the
        never-saved texture's in-memory 1/3 as %.15g text, the form every openNURBS writer
        keeps; the mirror holds that form."""
        live = render_content_document()
        mirror = self.built(live)
        self.assertEqual(M.uncarried(mirror), [])
        self.assertEqual(M.records(mirror), M.records(live))
        back = self.carried(live)
        self.assertEqual(M.document_xml(M.read(self.path("carried.3dm"))),
                         M.document_xml(M.read(self.path("carried-encoded.3dm"))))
        encoded = r3.File3dm.Read(self.path("carried-encoded.3dm"))
        for read in (back, encoded):
            self.assertEqual([(c.Kind, c.Name) for c in read.RenderContent],
                             [("material", "Public red"), ("environment", "Public sky"), ("texture", "")])
            self.assertEqual([c.XML(True) for c in read.RenderContent], [c.XML(True) for c in back.RenderContent])
            red = read.RenderContent[0]
            self.assertEqual((red.GetParameter("diffuse"), red.FirstChild.Name, red.FirstChild.ChildSlotName),
                             ("0.25,0.5,0.75,1", "Public texture", "bitmap-texture"))
            self.assertEqual(red.FirstChild.GetParameter("filename"), "C:/public/tex.png")
            self.assertEqual(read.RenderContent[2].GetParameter("filename"), "C:/public/added.png")
            self.assertEqual(red.ChildSlotAmount("bitmap-texture"), 33.3333333333333)
            self.assertEqual(read.RenderContent[2].ChildSlotAmount("bump"), 33.3333333333333)
        self.assertEqual(live.RenderContent[2].ChildSlotAmount("bump"), 100 / 3)

    def test_embedded_files_are_carried_exactly(self):
        """MEASURED: every reader gives an embedded file a FRESH component id (it is not
        written), so two reads are compared record for record except those two records, and
        the files themselves through rhino3dm: names, lengths and bytes, in order."""
        live = embedded_document()
        mirror = self.built(live)
        self.assertEqual(M.uncarried(mirror), [])
        self.assertEqual(M.records(mirror), M.records(live))
        native, encoded = self.path("embedded-native.3dm"), self.path("embedded-encoded.3dm")
        same_second()
        M.write(mirror, native)
        # rhino3dm's own version-8 save (the app's save): CompressedLength is the size of
        # the archive segment a read consumed, so Encode's archive family would differ.
        self.assertTrue(live.Write(encoded, 8))
        # Every read gives each embedded file a fresh id, so records key them by index:
        # two separate reads of one file, and the native and rhino3dm saves, compare equal.
        for path in (native, encoded):
            self.assertEqual(M.records(M.read(path)), M.records(M.read(path)))
        self.assertEqual(M.records(M.read(native)), M.records(M.read(encoded)))
        for path in (native, encoded):
            back = r3.File3dm.Read(path)
            self.assertEqual(list(back.EmbeddedFilePaths()), ["/public/first.bin", "C:/public/second.bin"])
            self.assertEqual([(x.Filename, x.Length) for x in back.EmbeddedFiles],
                             [("/public/first.bin", 300), ("/public/second.bin", 300)])
            for name in back.EmbeddedFilePaths():
                self.assertEqual(base64.b64decode(back.GetEmbeddedFileAsBase64(name)), PUBLIC_PAYLOAD)
        self.assertEqual([(x.Filename, x.Length) for x in live.EmbeddedFiles],
                         [("/public/first.bin", 300), ("C:/public/second.bin", 300)])

    def test_large_embedded_file_is_carried_exactly(self):
        """MEASURED: an owner document embeds a 41 MB image; the 16 MiB per-object cap
        refused its build ("cannot serialize an embedded file"). An incompressible 17 MiB
        public payload, read from a save, must write natively record for record, and its
        record must still see every payload byte."""
        import hashlib
        work = Path(tempfile.mkdtemp(dir=WORK))
        payload = b"".join(hashlib.sha256(i.to_bytes(4, "little")).digest() for i in range(17 * 32768))
        base, _ids = fixture()
        self.assertTrue(base.Write(str(work / "base.3dm"), 8))

        def saved_with(data, name):
            (work / "large.bin").write_bytes(data)
            f = r3.File3dm.Read(str(work / "base.3dm"))        # same document, same ids
            item = r3.EmbeddedFile.Read(str(work / "large.bin"))
            item.Filename = "/public/large.bin"
            f.EmbeddedFiles.Add(item)
            self.assertTrue(f.Write(str(work / name), 8))
            return str(work / name)

        live = r3.File3dm.Read(saved_with(payload, "large.3dm"))
        self.assertEqual([x.Length for x in live.EmbeddedFiles], [len(payload)])
        mirror = self.built(live)
        native, saved = self.path("large-native.3dm"), self.path("large-saved.3dm")
        M.write(mirror, native)
        self.assertTrue(live.Write(saved, 8))
        self.assertEqual(M.records(M.read(native)), M.records(M.read(saved)))
        back = r3.File3dm.Read(native)
        self.assertEqual(base64.b64decode(back.GetEmbeddedFileAsBase64("/public/large.bin")), payload)
        # The digest is of every payload byte: one changed byte is a different record.
        again = saved_with(payload, "again.3dm")
        changed = saved_with(payload[:-1] + bytes([payload[-1] ^ 1]), "changed.3dm")
        self.assertEqual(M.records(M.read(again)), M.records(M.read(str(work / "large.3dm"))))
        self.assertNotEqual(M.records(M.read(changed)), M.records(M.read(again)))

    def test_materials_and_linetypes_are_carried_exactly(self):
        live, _ids = rich_document()
        material = r3.Material()
        material.Name = "Brushed"
        live.Materials.Add(material)
        dashed = r3.Linetype.Dashed           # MEASURED: Linetypes.Add(Linetype()) segfaults in rhino3dm 8.35
        dashed.Name = "Dash2"
        live.Linetypes.Add(dashed)
        back = self.carried(live)
        self.assertIn("Brushed", [m.Name for m in back.Materials])
        # MEASURED (rhino3dm 8.35, stock too): releasing a File3dm.Linetypes entry wrapper
        # segfaults, so the carried line pattern is read from the native record stream.
        self.assertIn("Dash2".encode(), M.records(M.read(self.path("carried.3dm"))))

    def test_unsaved_document_gains_only_the_format_defaults(self):
        """MEASURED: ANY 3dm write (rhino3dm's or ours) of a never-saved document differs from
        it in exactly three records: a default dimension style (a document with none stores
        one), the RDK document user data (every writer creates it), and the document record --
        the first save's revision history, and the reader's current layer (ONX_Model::Read
        makes the first visible root layer current when the settings name none, as a
        never-saved rhino3dm document's do). Nothing else. The live document gains none of
        them from the mirror (the former Encode path gave it the first two of the last three)."""
        live, _ids = rich_document(saved=False)
        expected = {("document", "-" * 36), ("dimstyle", "00000000-0000-0000-0000-000000000000"),
                    ("plugin data", "16592d58-4a2f-401d-bf5e-3b87741c1b1b")}
        unsaved = set(M.digests(live))      # rhino3dm's own save below stamps the live document
        def differing(path):
            return {(kind, key) for kind, key, _ in set(M.digests(M.read(path))) ^ unsaved}
        M.write(self.built(live), self.path("native.3dm"))
        self.assertEqual(differing(self.path("native.3dm")), expected)
        self.assertEqual((live.Revision, len(live.PlugInData)), (0, 0), "the mirror did not stamp the live document")
        self.assertTrue(live.Write(self.path("sdk-written.3dm"), 8))
        self.assertEqual(differing(self.path("sdk-written.3dm")), expected)
        self.assertEqual(M.records(M.read(self.path("native.3dm")))[:12], M.records(M.read(self.path("sdk-written.3dm")))[:12])

    def test_render_lights_are_carried_exactly(self):
        """A light is a model-geometry row of the RenderLight table (ONX_Model gives an
        ON_Light its own component type). The mirror carries it as an object row: same
        identity, attributes and exact archive, and the native write equals rhino3dm's own
        encoding record for record."""
        live, _ids = rich_document()
        light = r3.Light()
        light.Location, light.Diffuse = r3.Point3d(1, 2, 7), (10, 20, 30, 255)
        light.Name = "Key"
        attributes = r3.ObjectAttributes()
        attributes.Name = "Key light"
        attributes.SetUserString("LightNote", "kept")
        light_id = live.Objects.Add(light, attributes)
        self.carried(live)
        # rhino3dm's object table lists model geometry only (MEASURED: FindId misses a light),
        # so the carried light is read from the native record stream.
        records = M.records(M.read(self.path("carried.3dm")))
        self.assertIn(str(light_id).encode(), records)
        self.assertIn("LightNote".encode(), records)

    def test_file_references_are_written_for_the_save_path(self):
        """A material texture is a file reference, archived with a path relative to the
        archive's own folder (ON_FileReference::Write). A save copied to a scratch folder and
        written natively there must be written FOR the save's path, or every textured
        material differs from the save (MEASURED on a real document: 538 RenderMaterial
        archives). Synthetic: a texture two folders above the save."""
        root = Path(self.path("refs"))
        (root / "a" / "b").mkdir(parents=True)
        (root / "scratch").mkdir()
        (root / "tex.png").write_bytes(b"\x89PNG fixture")
        live = r3.File3dm()
        material = r3.Material()
        material.Name = "Textured"
        texture = r3.Texture()
        texture.FileName = str(root / "tex.png")
        material.SetBitmapTexture(texture)
        live.Materials.Add(material)
        live.Objects.AddPoint(r3.Point3d(0, 0, 0))
        saved = root / "a" / "b" / "doc.3dm"
        self.assertTrue(live.Write(str(saved), 8))
        copy = root / "scratch" / "rhino3dm.3dm"
        copy.write_bytes(saved.read_bytes())
        mirror = self.built(r3.File3dm.Read(str(copy)))
        native = root / "scratch" / "native.3dm"
        M.write(mirror, str(native), str(saved))
        self.assertEqual(M.records(M.read(str(native))), M.records(M.read(str(copy))))
        M.write(mirror, str(native))                  # written for the scratch folder
        self.assertNotEqual(M.records(M.read(str(native))), M.records(M.read(str(copy))),
                            "the fixture no longer exposes archive-relative file references")

    def test_index_gaps_are_carried_exactly(self):
        """Deleting a table entry leaves an index gap (the manifest slot stays, MEASURED in
        ON_ComponentManifestTableIndex::RemoveItem). The mirror reproduces each gap, so every
        carried entry and reference keeps its live index, and the native write equals
        rhino3dm's own record for record. Gaps in groups, layers, materials, line patterns and
        dimension styles."""
        live, _ids = rich_document()
        for name in "abc":
            group = r3.Group()
            group.Name = name
            live.Groups.Add(group)
        for name in ("M0", "M1"):
            material = r3.Material()
            material.Name = name
            live.Materials.Add(material)
        style = r3.DimensionStyle()
        style.Name = "Kept"
        live.DimStyles.Add(style)
        attributes = r3.ObjectAttributes()
        attributes.AddToGroup(2)
        live.Objects.AddPoint(4, 5, 6, attributes)
        self.assertTrue(live.Groups.Delete(0))
        self.assertTrue(live.Groups.Delete(1))
        self.assertTrue(live.Layers.Delete(str(live.Layers[0].Id)))
        self.assertTrue(live.Materials.Delete(str(live.Materials[0].Id)))
        # MEASURED (rhino3dm 8.35): releasing a File3dm.Linetypes entry wrapper segfaults, so
        # each line pattern gets a known id before Add and is deleted by that id; no table
        # entry wrapper is ever created.
        line_ids = []
        for name in ("D0", "D1"):
            dashed = r3.Linetype.Dashed
            dashed.Name, dashed.Id = name, uuid.uuid4()
            line_ids.append(str(dashed.Id))
            live.Linetypes.Add(dashed)
        live.Linetypes.Delete(line_ids[0])
        self.assertTrue(live.DimStyles.Delete(str(live.DimStyles[0].Id)))
        back = self.carried(live)
        self.assertEqual([g.Name for g in back.Groups], ["c"])
        self.assertIn([0], [list(o.Attributes.GetGroupList() or []) for o in back.Objects])
        self.assertEqual([m.Name for m in back.Materials], ["M1"])
        self.assertEqual([d.Name for d in back.DimStyles], ["Kept"])
        native_records = M.records(M.read(self.path("carried.3dm")))
        self.assertIn(b"D1", native_records)
        self.assertNotIn(b"D0", native_records)
        self.assertEqual(len(back.Layers), len(live.Layers))

    def test_stock_host_is_refused_by_name(self):
        """A stock rhino3dm (no patched snapshot entry point) is refused BY NAME, and the
        refusal does not fall back to the mutating Encode: the never-saved document keeps
        revision 0, no RDK user data and no times. Runs in a child with the patched module
        removed from sys.path, so the interpreter's own (stock) rhino3dm is the host."""
        patched = str(Path(r3.__file__).resolve().parents[1])
        child = textwrap.dedent(f"""
            import json, sys
            sys.path = [p for p in sys.path if p and str(__import__("pathlib").Path(p).resolve()) != {patched!r}]
            sys.path.insert(0, {str(HERE)!r})
            import rhino3dm as r3
            from test_mirror import load
            M = load("_narwhal_document_mirror", {ARGS.library!r})
            f = r3.File3dm()
            f.Objects.AddPoint(1, 2, 3)
            before = (f.Revision, len(f.PlugInData), f.RdkXml())
            try:
                M.build(f)
                outcome = "built"
            except Exception as exc:
                outcome = str(exc)
            print(json.dumps({{"host": r3._rhino3dm.__file__, "outcome": outcome,
                              "unchanged": before == (f.Revision, len(f.PlugInData), f.RdkXml()),
                              "revision": f.Revision}}))
        """)
        env = {k: v for k, v in os.environ.items() if k != "PYTHONPATH"}
        env["PYTHONPATH"] = os.pathsep.join(p for p in os.environ.get("PYTHONPATH", "").split(os.pathsep)
                                            if p and str(Path(p).resolve()) != patched)
        run = subprocess.run([sys.executable, "-B", "-c", child], capture_output=True, text=True, env=env, timeout=120)
        self.assertEqual(run.returncode, 0, run.stderr[-2000:])
        got = json.loads(run.stdout.strip().splitlines()[-1])
        self.assertNotEqual(str(Path(got["host"]).resolve().parents[1]), patched, "the child must load the stock host")
        self.assertIn("rhino3dm exports no narwhal_rhino3dm_document_snapshot_v1", got["outcome"])
        self.assertTrue(got["unchanged"] and got["revision"] == 0, f"the refusal touched the live document: {got}")

    def test_host_exports_the_snapshot_entry(self):
        """The host under test is the Narwhal-patched rhino3dm (the entry point is resolvable
        from the very image that owns File3dm)."""
        import ctypes
        lib = ctypes.CDLL(r3._rhino3dm.__file__, mode=os.RTLD_NOW | os.RTLD_NOLOAD)
        self.assertTrue(hasattr(lib, "narwhal_rhino3dm_document_snapshot_v1"))

    def heavy(self):
        """A saved document whose native write, read and digests each take long enough
        (MEASURED: ~0.3 s apiece) for a thread to be seen running, or not, meanwhile."""
        f = r3.File3dm()
        for k in range(6):
            mesh, n = r3.Mesh(), 60
            for i in range(n):
                for j in range(n):
                    mesh.Vertices.Add(i + 100 * k, j, (i * j) % 7)
            for i in range(n - 1):
                for j in range(n - 1):
                    mesh.Faces.AddFace(i * n + j, i * n + j + 1, (i + 1) * n + j + 1, (i + 1) * n + j)
            f.Objects.AddMesh(mesh)
        path = self.path("heavy.3dm")
        self.assertTrue(f.Write(path, 8))
        live = r3.File3dm.Read(path)
        return live, M.build(live), path

    def test_native_calls_release_the_gil(self):
        """write, read and digests run GIL-free: this thread keeps running while each runs in a
        worker (a call holding the GIL would let it tick only at the call's edges)."""
        _live, mirror, path = self.heavy()
        calls = {"write": lambda: M.write(mirror, self.path("heavy-native.3dm")),
                 "read": lambda: M.read(path), "digests": lambda: M.digests(mirror)}
        for name, call in calls.items():
            with self.subTest(call=name):
                window, done = [], threading.Event()

                def run():
                    start = time.perf_counter()
                    call()
                    window.extend((start, time.perf_counter()))
                    done.set()
                ticks = []
                worker = threading.Thread(target=run)
                worker.start()
                while not done.is_set():
                    ticks.append(time.perf_counter())
                    time.sleep(0.001)
                worker.join()
                start, end = window
                self.assertGreater(end - start, 0.08, "the input is too small to expose a held GIL")
                inside = [t for t in ticks if start + 0.02 < t < end - 0.02]
                self.assertGreater(len(inside), 10, f"{name}: this thread ran {len(inside)} times in {end - start:.3f} s")

    def test_concurrent_native_calls_are_exact_and_serialized(self):
        """Two threads read and digest at once with exact results, and a mutator waits for a
        GIL-free native write of the same mirror (the mirror's lock) instead of running inside it."""
        _live, mirror, path = self.heavy()
        expected_file, expected_mirror = M.digests(M.read(path)), M.digests(mirror)
        results, errors = [], []

        def reader():
            try:
                for _ in range(2):
                    results.append((M.digests(M.read(path)), M.digests(mirror)))
            except Exception as error:  # noqa: BLE001 -- reported below
                errors.append(error)
        threads = [threading.Thread(target=reader) for _ in range(2)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(errors, [])
        self.assertEqual(results, [(expected_file, expected_mirror)] * 4)
        start = time.perf_counter()
        M.write(mirror, self.path("timed.3dm"))
        duration = time.perf_counter() - start
        self.assertGreater(duration, 0.08, "the input is too small to expose a missing lock")
        began = []
        writer = threading.Thread(target=lambda: (began.append(time.perf_counter()),
                                                  M.write(mirror, self.path("locked.3dm"))))
        writer.start()
        while not began:
            time.sleep(0.001)
        time.sleep(duration * 0.25)
        M.set_full_check_period(mirror, 64)     # exclusive: must wait for the write to finish
        returned = time.perf_counter()
        writer.join()
        self.assertGreater(returned - began[0], duration * 0.6,
                           f"the mutator ran inside the write ({returned - began[0]:.3f} s of {duration:.3f} s)")
        self.assertEqual(M.digests(M.read(self.path("locked.3dm"))), M.digests(M.read(self.path("timed.3dm"))))

    def test_unreadable_file_is_refused(self):
        Path(self.path("junk.3dm")).write_bytes(b"not a 3dm file")
        with self.assertRaisesRegex(RuntimeError, "native read failed"):
            M.read(self.path("junk.3dm"))


def main():
    global ARGS, M, WORK
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", required=True)
    parser.add_argument("--document-core")
    parser.add_argument("--case")
    ARGS = parser.parse_args()
    if r3.__version__ != "8.35.0":
        sys.exit(f"pinned rhino3dm 8.35.0 required, found {r3.__version__}")
    components = {"test_annotation_override_transfer": AnnotationTransfer,
                  "test_unknown_userdata_provenance_transfer": UnknownUserDataTransfer,
                  "test_embedded_file_transfer": EmbeddedFileTransfer,
                  "test_render_content_transfer": RenderContentTransfer,
                  "test_uncarried_write_refusal": RenderContentTransfer,
                  "test_idef_userdata_transfer": InstanceDefinitionUserDataTransfer,
                  "test_slot_userdata_transfer": SlotUserDataTransfer,
                  "test_nested_userdata_transfer": NestedUserDataTransfer,
                  "test_rdk_attribute_order": RdkAttributeOrder,
                  "test_subd_serial_number_is_not_compared": RdkAttributeOrder,
                  "test_save_job_writes_a_document_rhino3dm_resaves_differently": RdkAttributeOrder,
                  "test_native_tables_are_carried_exactly": NativeTables}
    component_only = ARGS.case in components
    if not component_only:
        if not ARGS.document_core:
            parser.error("--document-core is required except for the native component fixtures")
        M = load("_narwhal_document_mirror", ARGS.library)
        import test_mirror
        test_mirror.M = M
    WORK = tempfile.mkdtemp(prefix="nw-mirror-parity-", dir=os.environ.get("TMPDIR", "/var/tmp"))
    suite = (unittest.defaultTestLoader.loadTestsFromName(ARGS.case, components.get(ARGS.case, Parity)) if ARGS.case
             else unittest.defaultTestLoader.loadTestsFromTestCase(Parity))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    import shutil
    shutil.rmtree(WORK, ignore_errors=True)
    sys.exit(0 if result.wasSuccessful() else 1)


if __name__ == "__main__":
    main()
