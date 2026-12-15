"""Host tests for the stage-1 native document mirror (_narwhal_document_mirror).

Python is unavoidable HERE ONLY because the live document is a rhino3dm CPython
``File3dm``; the policy itself is tested in Rust (``cargo test``). Run with the pinned
rhino3dm 8.35.0 CPython 3.13 host:

    python3.13 -B native/document_mirror/test_mirror.py --library <.so> \
        [--observer <_narwhal_document_observer.so>] [--case test_name]
"""
import argparse
import importlib.util
import os
import sys
import tempfile
from pathlib import Path
import unittest

import rhino3dm as r3

ARGS = None
M = None
RECIPE = "Narwhal3D:Recipe"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def fixture():
    """Points, lines, a rational circle, a degree-3 NURBS curve and exact analytic breps
    (sphere = revolved surface, cylinder, box) with recipe user strings."""
    f = r3.File3dm()
    f.Layers.AddLayer("Default", (0, 0, 0, 255))
    f.Layers.AddLayer("Parts", (255, 0, 0, 255))
    ids = {}

    def add(key, geometry, name, layer=0, attr_string=None):
        a = r3.ObjectAttributes()
        a.Name = name
        a.LayerIndex = layer
        if attr_string:
            a.SetUserString(*attr_string)
        ids[key] = str(f.Objects.Add(geometry, a))

    add("point", r3.Point(r3.Point3d(1, 2, 3)), "pt", 1, ("Note", "attribute-string"))
    add("line", r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 5, 6)), "ln")
    add("circle", r3.Circle(r3.Point3d(0, 0, 0), 2.5).ToNurbsCurve(), "ci")
    nurbs = r3.NurbsCurve.Create(False, 3, [r3.Point3d(0, 0, 0), r3.Point3d(1, 2, 0),
                                            r3.Point3d(3, -1, 1), r3.Point3d(5, 0, 2)])
    add("nurbs", nurbs, "nc")
    sphere = r3.Brep.CreateFromSphere(r3.Sphere(r3.Point3d(0, 0, 0), 3.0))
    sphere.SetUserString(RECIPE, '{"kind":"sphere","r":3}')
    add("sphere", sphere, "sp", 1)
    cylinder = r3.Brep.CreateFromCylinder(r3.Cylinder(r3.Circle(r3.Point3d(10, 0, 0), 1.5), 4.0), True, True)
    cylinder.SetUserString(RECIPE, '{"kind":"cylinder"}')
    add("cylinder", cylinder, "cy")
    box = r3.Brep.CreateFromBoundingBox(r3.BoundingBox(r3.Point3d(-1, -1, -1), r3.Point3d(2, 3, 4)))
    box.SetUserString(RECIPE, '{"kind":"box"}')
    add("box", box, "bx")
    return f, ids


def live(f, oid):
    return f.Objects.FindId(oid)


def readd(f, oid):
    """Narwhal's Undo restore / replace_geometry / adapter compensation: Delete + Add of
    an exact Duplicate with the SAME attributes (the id is kept; it lands at the end)."""
    obj = live(f, oid)
    geometry, attributes = obj.Geometry.Duplicate(), obj.Attributes
    f.Objects.Delete(oid)
    assert str(f.Objects.Add(geometry, attributes)) == oid


class Mirror(unittest.TestCase):
    def setUp(self):
        self.f, self.ids = fixture()
        try:
            self.mirror = M.build(self.f)
        except RuntimeError as error:   # an assertion failure, not a harness error
            self.fail(f"mirror build failed: {error}")

    def published(self, changed):
        result = M.publish(self.mirror, self.f, list(changed))
        self.assertIsNone(M.verify(self.mirror, self.f), "mirror must equal the live document")
        return result

    def assert_incremental(self, changed, **counts):
        result = self.published(changed)
        self.assertFalse(result["rebuilt"], result["report"])
        for key, value in counts.items():
            self.assertEqual(result[key], value, (key, result))

    def missed(self, expected_report):
        """The live doc changed but the publication listed nothing: the full compare must
        catch it, name the field, then drop and rebuild."""
        generation = M.stats(self.mirror)["generation"]
        result = M.publish(self.mirror, self.f, [], full=True)
        self.assertIsNone(M.verify(self.mirror, self.f), "mirror must equal the live document")
        self.assertTrue(result["rebuilt"])
        self.assertEqual(result["report"], expected_report)
        self.assertEqual(result["generation"], generation + 1)

    # ------------------------------------------------------------------ build

    def test_build_equals_live(self):
        self.assertIsNone(M.verify(self.mirror, self.f))
        self.assertEqual(M.records(self.mirror), M.records(self.f))
        self.assertEqual(M.digests(self.mirror), M.digests(self.f))
        digests = M.digests(self.f)
        self.assertEqual(len(digests), 1 + 2 + len(self.f.DimStyles) + len(self.f.PlugInData) + 7)
        records = M.records(self.mirror)
        for text in (b'{"kind":"sphere","r":3}', b"attribute-string", b"ON_Brep", b"ON_NurbsCurve",
                     b"ON_LineCurve", b"ON_Point"):
            self.assertIn(text, records)
        stats = M.stats(self.mirror)
        self.assertEqual((stats["objects"], stats["layers"], stats["rebuilds"]), (7, 2, 0))

    def test_runtime_isolation(self):
        """MEASURED: two openNURBS copies, class-id casts compare pointers. Our registry
        recognizes no live object and every mirror object."""
        self.assertEqual(M.isolation(self.f), {"objects": 7, "our_registry": 0})
        self.assertEqual(M.isolation(self.mirror), {"objects": 7, "our_registry": 7})

    def test_mirror_is_independent_copy(self):
        before = M.digests(self.mirror)
        live(self.f, self.ids["sphere"]).Geometry.Transform(r3.Transform.Translation(1, 0, 0))
        self.assertEqual(M.digests(self.mirror), before)
        self.assertEqual(M.verify(self.mirror, self.f),
                         f"object {self.ids['sphere']} field geometry differs")

    def test_observer_witness_parity(self):
        if not ARGS.observer:
            self.skipTest("--observer not given")
        observer = load("_narwhal_document_observer", ARGS.observer)
        self.assertEqual(M.witness(self.f), observer.observe(self.f))
        self.assertEqual(M.witness(self.mirror), observer.observe(self.f))

    # ----------------------------------------------------------- publication

    def test_publication_edit_sequence(self):
        ids = self.ids
        new = str(self.f.Objects.AddPoint(9, 9, 9))
        self.assert_incremental([new], appended=1, updated=0, removed=0, check="incremental")
        live(self.f, ids["sphere"]).Geometry.Transform(r3.Transform.Translation(0, 0, 5))
        self.assert_incremental([ids["sphere"]], updated=1)
        live(self.f, ids["line"]).Attributes.Name = "renamed"
        self.assert_incremental([ids["line"]], updated=1)
        live(self.f, ids["cylinder"]).Geometry.SetUserString(RECIPE, '{"kind":"cylinder","h":4}')
        self.assert_incremental([ids["cylinder"]], updated=1)
        live(self.f, ids["point"]).Attributes.LayerIndex = 0
        self.assert_incremental([ids["point"]], updated=1)
        box = live(self.f, ids["box"])
        saved = (box.Geometry.Duplicate(), box.Attributes)
        self.f.Objects.Delete(ids["box"])
        self.assert_incremental([ids["box"]], removed=1)
        # Undo of the delete: the exact copy is re-added with its id, at the end.
        self.assertEqual(str(self.f.Objects.Add(*saved)), ids["box"])
        self.assert_incremental([ids["box"]], appended=1)

    def test_undo_and_compensation_readd_in_one_publication(self):
        """Undo restore and adapter compensation delete + re-add the SAME id within one
        publication; the row moves to the end and the mirror must follow incrementally."""
        readd(self.f, self.ids["circle"])
        self.assert_incremental([self.ids["circle"]], removed=1, appended=1)
        readd(self.f, self.ids["point"])
        readd(self.f, self.ids["nurbs"])
        self.assert_incremental([self.ids["point"], self.ids["nurbs"]], removed=2, appended=2)
        # Moves are derived from the ordered index, not from the publication's id list.
        readd(self.f, self.ids["line"])
        self.assert_incremental([], removed=1, appended=1)
        # Redo after Undo: change in place again, then restore the original exactly.
        sphere = live(self.f, self.ids["sphere"])
        original = sphere.Geometry.Duplicate()
        sphere.Geometry.Transform(r3.Transform.Scale(r3.Point3d(0, 0, 0), 2.0))
        self.assert_incremental([self.ids["sphere"]], updated=1)
        attributes = sphere.Attributes
        self.f.Objects.Delete(self.ids["sphere"])
        self.f.Objects.Add(original, attributes)
        self.assert_incremental([self.ids["sphere"]], removed=1, appended=1)

    def test_incremental_check_and_the_witness(self):
        """An incremental publication serializes only the changed set, so a change the
        publication MISSED is invisible to it; the NWOBS witness taken at that publication
        (observer bytes, or the mirror's byte-identical witness) catches it without it."""
        live(self.f, self.ids["box"]).Geometry.Transform(r3.Transform.Translation(0, 1, 0))
        result = M.publish(self.mirror, self.f, [])
        self.assertEqual((result["check"], result["rebuilt"]), ("incremental", False))
        observer = load("_narwhal_document_observer", ARGS.observer) if ARGS.observer else None
        witness = observer.observe(self.f) if observer else M.witness(self.f)
        result = M.publish(self.mirror, self.f, [], witness=witness)
        self.assertEqual((result["check"], result["rebuilt"], result["report"]),
                         ("witness", True, f"object {self.ids['box']} field geometry differs"))
        self.assertIsNone(M.verify(self.mirror, self.f))

    def test_document_state_checked_when_its_fingerprint_changes(self):
        self.assertFalse(M.publish(self.mirror, self.f, [])["document_checked"])
        self.f.Settings.ModelUnitSystem = r3.UnitSystem.Meters
        result = M.publish(self.mirror, self.f, [])
        self.assertEqual((result["document_checked"], result["report"]), (True, "document field settings differs"))
        self.assertIsNone(M.verify(self.mirror, self.f))

    def test_missed_publication_rebuilds(self):
        live(self.f, self.ids["box"]).Geometry.Transform(r3.Transform.Translation(0, 1, 0))
        self.missed(f"object {self.ids['box']} field geometry differs")
        self.assertEqual(M.stats(self.mirror)["rebuilds"], 1)

    def test_mismatch_reports_name_the_field(self):
        ids = self.ids
        live(self.f, ids["line"]).Attributes.Name = "x"
        self.missed(f"object {ids['line']} field name differs")
        live(self.f, ids["point"]).Attributes.LayerIndex = 0
        self.missed(f"object {ids['point']} field layer_index differs")
        live(self.f, ids["sphere"]).Geometry.SetUserString(RECIPE, '{"kind":"sphere","r":4}')
        self.missed(f"object {ids['sphere']} field user_strings differs")
        live(self.f, ids["point"]).Attributes.SetUserString("Note", "changed")
        self.missed(f"object {ids['point']} field user_strings differs")
        live(self.f, ids["circle"]).Attributes.ObjectColor = (1, 2, 3, 255)
        self.missed(f"object {ids['circle']} field attributes differs")

    def test_layer_change_rebuilds(self):
        """Incremental layer mirroring is NOT implemented yet: a layer edit is a measured
        mismatch, so the mirror is dropped and rebuilt (correct, not incremental)."""
        layer_id = str(self.f.Layers[1].Id)
        self.f.Layers[1].Name = "Renamed"
        self.missed(f"layer {layer_id} field name differs")

    def test_unmirrorable_document_drops_the_mirror(self):
        """A rebuild that cannot reproduce the document leaves NO mirror rather than a
        stale one. A document past the mirror's object row limit is refused by name. (Large
        objects and embedded files are no longer refused: a field past the record field limit
        is compared through its SHA-256, test_parity test_large_embedded_file_is_carried_exactly.)"""
        for i in range(100_001):
            self.f.Objects.AddPoint(float(i), 0.0, 0.0)
        with self.assertRaisesRegex(RuntimeError, "mirror row limit"):
            M.publish(self.mirror, self.f, [])
        self.assertFalse(M.stats(self.mirror)["available"])
        with self.assertRaisesRegex(RuntimeError, "mirror was dropped"):
            M.digests(self.mirror)
        with self.assertRaisesRegex(RuntimeError, "mirror row limit"):
            M.build(self.f)

    def test_layer_deletion_rebuilds_with_the_gap(self):
        """Live layer deletion leaves an index gap; the rebuild reproduces it, so the mirror
        stays available and equal to the live document (references keep their indices)."""
        self.f.Layers.Delete(str(self.f.Layers[0].Id))
        try:
            M.publish(self.mirror, self.f, [])
        except RuntimeError as error:
            self.fail(f"layer deletion dropped the mirror: {error}")
        self.assertTrue(M.stats(self.mirror)["available"])
        self.assertIsNone(M.verify(self.mirror, self.f))

    def test_malformed_publication_refused(self):
        with self.assertRaises(RuntimeError):
            M.publish(self.mirror, self.f, ["not-a-uuid"])
        with self.assertRaisesRegex(TypeError, "File3dm required"):
            M.build(object())
        with self.assertRaisesRegex(TypeError, "File3dm required"):
            M.verify(self.mirror, r3.Point3d(0, 0, 0))


def main():
    global ARGS, M
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", required=True)
    parser.add_argument("--observer")
    parser.add_argument("--case")
    ARGS = parser.parse_args()
    if r3.__version__ != "8.35.0":
        sys.exit(f"pinned rhino3dm 8.35.0 required, found {r3.__version__}")
    M = load("_narwhal_document_mirror", ARGS.library)
    suite = (unittest.defaultTestLoader.loadTestsFromName(ARGS.case, Mirror) if ARGS.case
             else unittest.defaultTestLoader.loadTestsFromTestCase(Mirror))
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if result.wasSuccessful() else 1)


if __name__ == "__main__":
    main()
