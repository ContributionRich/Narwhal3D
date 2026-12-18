#!/usr/bin/env python3
"""Qualification suite and actual-SDK probe for SetUserText AttachTo=Object (#199).

Runs pure-core native policy checks everywhere (including Windows hosts via
`--policy-only`), and runs full `SetUserTextCmd` transactional / Undo / rollback /
reserved-key / proxy-only checks plus actual-SDK `GeometryBase` persistence and
clone/replacement probes when `rhino3dm` is available on Linux/Blender.

Missing `rhino3dm` in the default mode fails loudly rather than silently
skipping actual-SDK qualification.
"""
from __future__ import annotations

import argparse
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]


def _setup_package():
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    pkg.__package__ = "narwhal3d"
    sys.modules["narwhal3d"] = pkg
    return pkg


def _load(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, str(ROOT / rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _ensure_native_library():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return
    suffix = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.dylib"
        if sys.platform == "darwin"
        else "libnarwhal_pure_core.so"
    )
    candidates = [
        ROOT / "narwhal3d" / "native" / suffix,
        ROOT / "native" / "pure_core" / "target" / "release" / suffix,
        ROOT / "native" / "pure_core" / "target" / "debug" / suffix,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / suffix,
    ]
    for candidate in candidates:
        if candidate.is_file():
            os.environ["NARWHAL_PURE_CORE"] = str(candidate)
            return
    raise SystemExit(
        "NARWHAL_PURE_CORE is required and no built pure_core library was found; "
        "native policy tests may not silently skip"
    )


_setup_package()
_ensure_native_library()
native_metadata = _load("narwhal3d.native_metadata", "narwhal3d/native_metadata.py")


class PolicyContractTests(unittest.TestCase):
    """Deterministic Rust-owned policy tests runnable without rhino3dm."""

    def test_reserved_recipe_master_and_identity_keys_are_refused(self):
        reserved = (
            ("Narwhal3D:Recipe", native_metadata.DECISION_REFUSE_RESERVED_RECIPE_KEY),
            ("  narwhal3d:RECIPE ", native_metadata.DECISION_REFUSE_RESERVED_RECIPE_KEY),
            ("Narwhal3D:KernelShape", native_metadata.DECISION_REFUSE_RESERVED_MASTER_KEY),
            ("Narwhal3D:Representation", native_metadata.DECISION_REFUSE_RESERVED_MASTER_KEY),
            ("Narwhal3D:DocumentForm", native_metadata.DECISION_REFUSE_RESERVED_MASTER_KEY),
            ("Narwhal3D:NativeMasterSHA256", native_metadata.DECISION_REFUSE_RESERVED_MASTER_KEY),
            ("Narwhal3D:Picture", native_metadata.DECISION_REFUSE_RESERVED_IDENTITY_KEY),
            ("Narwhal3D:LibraryPicture", native_metadata.DECISION_REFUSE_RESERVED_IDENTITY_KEY),
            ("Narwhal3D:Cage", native_metadata.DECISION_REFUSE_RESERVED_IDENTITY_KEY),
            ("Narwhal3D:SnapFeature", native_metadata.DECISION_REFUSE_RESERVED_IDENTITY_KEY),
            ("NarwhalAI.Batch", native_metadata.DECISION_REFUSE_RESERVED_IDENTITY_KEY),
            ("NarwhalAI.Component", native_metadata.DECISION_REFUSE_RESERVED_IDENTITY_KEY),
        )
        for key, expected in reserved:
            decision = native_metadata.qualify_object_user_text(
                attach_to=native_metadata.ATTACH_OBJECT,
                key=key,
                sdk_qualified=True,
                object_found=True,
            )
            self.assertEqual(decision, expected, key)
            message = native_metadata.user_text_refusal_message(
                decision, key=key, object_name="Obj",
            )
            self.assertIsNotNone(message)
            self.assertIn("reserved", message.lower())

    def test_ordinary_and_hidden_keys_follow_object_guards(self):
        for key in ("Material", ".hidden", "Vendor:PartId", "Unicode_Δ"):
            self.assertEqual(native_metadata.classify_user_text_key(key), native_metadata.KEY_ALLOWED)
            self.assertEqual(
                native_metadata.qualify_object_user_text(
                    attach_to=native_metadata.ATTACH_OBJECT,
                    key=key,
                    sdk_qualified=False,
                    object_found=True,
                ),
                native_metadata.DECISION_REFUSE_SDK_UNQUALIFIED,
            )
            self.assertEqual(
                native_metadata.qualify_object_user_text(
                    attach_to=native_metadata.ATTACH_OBJECT,
                    key=key,
                    sdk_qualified=True,
                    object_found=True,
                    proxy_only=True,
                ),
                native_metadata.DECISION_REFUSE_PROXY_ONLY,
            )
            self.assertEqual(
                native_metadata.qualify_object_user_text(
                    attach_to=native_metadata.ATTACH_OBJECT,
                    key=key,
                    sdk_qualified=True,
                    object_found=True,
                    object_locked=True,
                ),
                native_metadata.DECISION_REFUSE_LOCKED_OBJECT,
            )
            self.assertEqual(
                native_metadata.qualify_object_user_text(
                    attach_to=native_metadata.ATTACH_OBJECT,
                    key=key,
                    sdk_qualified=True,
                    object_found=True,
                ),
                native_metadata.DECISION_ALLOW_SET,
            )

    def test_missing_or_malformed_native_export_never_falls_back(self):
        with patch.object(native_metadata, "_user_text_bindings", return_value=(None, None, None)):
            with self.assertRaises(RuntimeError):
                native_metadata.qualify_object_user_text(
                    attach_to=native_metadata.ATTACH_OBJECT,
                    key="Material",
                    object_found=True,
                )


def _load_command_stack():
    for module_name in (
        "cplane", "bridge", "gumball", "osnap", "coords", "options",
        "undo", "divide", "project", "extend",
        "named_cplanes", "isolate_state", "selection_state", "user_text",
    ):
        _load(f"narwhal3d.{module_name}", f"narwhal3d/{module_name}.py")
    _load("narwhal3d.model", "narwhal3d/model.py")
    return _load("narwhal3d.commands", "narwhal3d/commands.py")


def run_sdk_probe():
    """Probe actual rhino3dm GeometryBase user-string persistence and clone/replace."""
    import rhino3dm as r3

    model_mod = sys.modules["narwhal3d.model"]
    bridge = sys.modules["narwhal3d.bridge"]

    samples = {
        "Point": bridge.make_point((1.0, 2.0, 3.0)),
        "LineCurve": bridge.make_line((0.0, 0.0, 0.0), (5.0, 0.0, 0.0)),
        "NurbsCurve": r3.NurbsCurve.Create(
            False, 2, [r3.Point3d(0, 0, 0), r3.Point3d(1, 2, 0), r3.Point3d(3, 0, 0)],
        ),
        "PolylineCurve": r3.PolylineCurve([r3.Point3d(0, 0, 0), r3.Point3d(2, 0, 0), r3.Point3d(2, 2, 0)]),
        "Brep": r3.Brep.CreateFromBox(
            r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 2))),
        ),
        "Extrusion": r3.Extrusion.Create(
            r3.PolylineCurve([
                r3.Point3d(0, 0, 0), r3.Point3d(2, 0, 0),
                r3.Point3d(2, 2, 0), r3.Point3d(0, 2, 0),
                r3.Point3d(0, 0, 0),
            ]),
            3.0,
            True,
        ),
        "Mesh": bridge.mesh_from_triangles(
            [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)],
            [(0, 1, 2), (0, 2, 3)],
        ),
    }

    report = {}
    for label, geom in samples.items():
        entry = {"type": type(geom).__name__}
        setter = getattr(geom, "SetUserString", None)
        getter = getattr(geom, "GetUserString", None)
        lister = getattr(geom, "GetUserStrings", None)
        entry["has_methods"] = all(callable(fn) for fn in (setter, getter, lister))
        if not entry["has_methods"]:
            report[label] = entry
            continue

        entry["set_ok"] = bool(setter("ProbeKey", "ProbeVal"))
        entry["read_back"] = getter("ProbeKey")
        entry["hidden_ok"] = bool(setter(".probe_hidden", "Secret"))
        entry["hidden_read_back"] = getter(".probe_hidden")
        dup = geom.Duplicate()
        entry["duplicate_preserved"] = (
            dup is not None
            and dup.GetUserString("ProbeKey") == "ProbeVal"
            and dup.GetUserString(".probe_hidden") == "Secret"
        )

        m = model_mod.NarwhalModel()
        oid, _attrs = m.add_object(geom, label)
        entry["replace_preserved"] = bool(m.replace_geometry(oid, dup))
        replaced = m.file.Objects.FindId(oid)
        entry["after_replace"] = (
            replaced is not None
            and replaced.Geometry.GetUserString("ProbeKey") == "ProbeVal"
        )
        with tempfile.TemporaryDirectory() as td:
            path = os.path.join(td, f"probe_{label}.3dm")
            entry["save_ok"] = bool(m.save(path))
            reloaded = r3.File3dm.Read(path)
            reloaded_obj = reloaded.Objects.FindId(oid) if reloaded is not None else None
            entry["reload_value"] = (
                reloaded_obj.Geometry.GetUserString("ProbeKey")
                if reloaded_obj is not None
                else None
            )
            entry["reload_hidden"] = (
                reloaded_obj.Geometry.GetUserString(".probe_hidden")
                if reloaded_obj is not None
                else None
            )
        entry["remove_ok"] = bool(setter("ProbeKey", ""))
        entry["after_remove"] = getter("ProbeKey")
        report[label] = entry
    return report


def _build_sdk_test_case():
    import rhino3dm as r3

    commands = _load_command_stack()
    bridge = sys.modules["narwhal3d.bridge"]
    kernel = sys.modules["narwhal3d.kernel"]
    model_mod = sys.modules["narwhal3d.model"]

    class Ctx:
        def __init__(self):
            self.model = model_mod.NarwhalModel()
            self.undo = commands.undo.UndoStack()

        def begin_undo(self, name):
            return self.undo.begin(name)

        def end_undo(self):
            return self.undo.end()

        def note_change(self, name=None):
            if not self.undo.recording:
                self.undo.begin(name or "Change")
                self.undo.capture(self.model.snapshot())
                self.undo.end()
                return True
            return self.undo.capture(self.model.snapshot())

        def selected_objects(self):
            return []

    class SdkCommandTests(unittest.TestCase):
        def test_default_attributes_mode_unchanged(self):
            ctx = Ctx()
            line = bridge.make_line((0, 0, 0), (1, 0, 0))
            oid, _ = ctx.model.add_object(line, "L")
            cmd = commands.SetUserTextCmd()
            cmd.begin(ctx)
            cmd.feed("L", ctx)
            msg, done = cmd.feed("Material", ctx)
            self.assertFalse(done)
            msg, done = cmd.feed("Brass", ctx)
            self.assertTrue(done)
            self.assertEqual(ctx.model.file.Objects.FindId(oid).Attributes.GetUserString("Material"), "Brass")
            self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "")

        def test_object_attach_is_qualified_by_default_and_writes_the_geometry_only(self):
            self.assertTrue(commands.SetUserTextCmd._object_attach_qualified())
            ctx = Ctx()
            oid, _ = ctx.model.add_object(bridge.make_line((0, 0, 0), (1, 0, 0)), "L")
            cmd = commands.SetUserTextCmd()
            cmd.begin(ctx)
            cmd.feed("L", ctx)
            opt_msg, opt_done = cmd.feed("AttachTo=Object", ctx)
            self.assertFalse(opt_done)
            self.assertEqual(cmd.opt["AttachTo"], "Object")
            cmd.feed("Material", ctx)
            msg, done = cmd.feed("Brass", ctx)
            self.assertTrue(done)
            stored = ctx.model.file.Objects.FindId(oid)
            self.assertEqual(stored.Geometry.GetUserString("Material"), "Brass")
            self.assertEqual(stored.Attributes.GetUserString("Material"), "")
            self.assertTrue(ctx.undo.can_undo)

        def test_unqualified_object_attach_never_silently_falls_back_to_attributes(self):
            ctx = Ctx()
            line = bridge.make_line((0, 0, 0), (1, 0, 0))
            oid, _ = ctx.model.add_object(line, "L")
            patcher = patch.object(commands.SetUserTextCmd, "_OBJECT_USER_TEXT_QUALIFIED", False)
            patcher.start()
            self.addCleanup(patcher.stop)
            cmd = commands.SetUserTextCmd()
            cmd.begin(ctx)
            cmd.feed("L", ctx)
            opt_msg, opt_done = cmd.feed("AttachTo=Object", ctx)
            self.assertFalse(opt_done)
            self.assertIn("AttachTo=Object", opt_msg)
            self.assertEqual(cmd.opt["AttachTo"], "Object")
            self.assertIn("AttachTo=Object", cmd.prompt)
            cmd.feed("Material", ctx)
            exec_msg, exec_done = cmd.feed("Brass", ctx)
            self.assertTrue(exec_done)
            self.assertIn("AttachTo=Object", exec_msg)
            stored = ctx.model.file.Objects.FindId(oid)
            self.assertEqual(stored.Attributes.GetUserString("Material"), "")
            self.assertEqual(stored.Geometry.GetUserString("Material"), "")
            self.assertFalse(ctx.undo.can_undo)

        def test_qualified_object_attach_enforces_guards_undo_save_and_rollback(self):
            ctx = Ctx()
            line = bridge.make_line((0, 0, 0), (3, 0, 0))
            oid, _ = ctx.model.add_object(line, "L")

            locked_line = bridge.make_line((0, 1, 0), (3, 1, 0))
            locked_id, _ = ctx.model.add_object(locked_line, "LockedL")
            ctx.model.file.Objects.FindId(locked_id).Attributes.Mode = r3.ObjectMode.Locked

            proxy_brep = r3.Brep.CreateFromBox(
                r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 1))),
            )
            proxy_brep.SetUserString(kernel.DOCUMENT_FORM_KEY, "triangulated")
            kernel.record_recipe(proxy_brep, {"kind": "box"})
            tri_id, _ = ctx.model.add_object(proxy_brep, "TriFacetBox")

            exact_brep = r3.Brep.CreateFromBox(
                r3.Box(r3.BoundingBox(r3.Point3d(2, 0, 0), r3.Point3d(3, 1, 1))),
            )
            kernel.record_recipe(exact_brep, {"kind": "box"})
            exact_id, _ = ctx.model.add_object(exact_brep, "ExactBox")

            with patch.object(commands.SetUserTextCmd, "_OBJECT_USER_TEXT_QUALIFIED", True):
                # Reserved recipe/master/identity keys refused
                for reserved_key in (
                    kernel.RECIPE_KEY,
                    kernel.MASTER_KEY,
                    kernel.REPRESENTATION_KEY,
                    kernel.DOCUMENT_FORM_KEY,
                    "Narwhal3D:NativeMasterSHA256",
                    "NarwhalAI.Batch",
                ):
                    cmd = commands.SetUserTextCmd()
                    cmd.begin(ctx)
                    cmd.feed("L", ctx)
                    cmd.feed("AttachTo=Object", ctx)
                    cmd.feed(reserved_key, ctx)
                    msg, done = cmd.feed("corrupt", ctx)
                    self.assertTrue(done)
                    self.assertIn("reserved", msg.lower(), reserved_key)
                    self.assertFalse(ctx.undo.can_undo)

                # Missing object refused
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("NoSuchObj", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed("Steel", ctx)
                self.assertTrue(done)
                self.assertIn("no object", msg.lower())

                # Locked object refused
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("LockedL", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed("Steel", ctx)
                self.assertTrue(done)
                self.assertIn("locked", msg.lower())
                self.assertEqual(ctx.model.file.Objects.FindId(locked_id).Geometry.GetUserString("Material"), "")

                # Triangulated display copy refused with the exact reason, nothing touched
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("TriFacetBox", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed("Steel", ctx)
                self.assertTrue(done)
                self.assertEqual(
                    msg,
                    "SetUserText: 'TriFacetBox' has a display proxy or analytic master; "
                    "mutating proxy user text alone is refused",
                )
                self.assertEqual(ctx.model.file.Objects.FindId(tri_id).Geometry.GetUserString("Material"), "")
                self.assertFalse(ctx.undo.can_undo)

                # An exact (non-triangulated) solid is accepted: the guard must not over-refuse
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("ExactBox", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed("Steel", ctx)
                self.assertTrue(done)
                self.assertNotIn("proxy", msg.lower())
                self.assertEqual(ctx.model.file.Objects.FindId(exact_id).Geometry.GetUserString("Material"), "Steel")
                ctx.undo.undo(ctx.model.snapshot())

                # Create -> Edit -> Unchanged -> Undo/Redo -> Save/Reload -> Delete
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("L", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed("Brass", ctx)
                self.assertTrue(done)
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "Brass")
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Attributes.GetUserString("Material"), "")

                # Edit
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("L", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed("Copper", ctx)
                self.assertTrue(done)
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "Copper")

                # One Undo -> Brass, Redo -> Copper
                rec = ctx.undo.undo(ctx.model.snapshot())
                self.assertIsNotNone(rec)
                ctx.model.restore(rec.before)
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "Brass")
                redo = ctx.undo.redo(ctx.model.snapshot())
                self.assertIsNotNone(redo)
                ctx.model.restore(redo.after)
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "Copper")

                # Save & reload
                with tempfile.TemporaryDirectory() as td:
                    path = os.path.join(td, "object_user_text.3dm")
                    self.assertTrue(ctx.model.save(path))
                    fresh = r3.File3dm.Read(path)
                    self.assertEqual(fresh.Objects.FindId(oid).Geometry.GetUserString("Material"), "Copper")

                # Injected rollback fault: prior value restored and no stray Undo record kept
                undo_depth_before = len(ctx.undo._undo)
                target_geom = ctx.model.file.Objects.FindId(oid).Geometry
                real_setter = type(target_geom).SetUserString
                calls = {"count": 0}

                def faulty_setter(self_geom, k, v):
                    calls["count"] += 1
                    if calls["count"] == 1:
                        if fault_mode == "returns_false":
                            return False
                        real_setter(self_geom, k, v)
                        raise RuntimeError("injected failure after SDK mutation")
                    return real_setter(self_geom, k, v)

                for fault_mode in ("returns_false", "mutates_then_raises"):
                    calls["count"] = 0
                    with patch.object(type(target_geom), "SetUserString", faulty_setter):
                        # A setter may mutate before raising; rollback must restore the prior value.
                        cmd = commands.SetUserTextCmd()
                        cmd.begin(ctx)
                        cmd.feed("L", ctx)
                        cmd.feed("AttachTo=Object", ctx)
                        cmd.feed("Material", ctx)
                        msg, done = cmd.feed("Titanium", ctx)
                    self.assertTrue(done)
                    self.assertIn("rolled back", msg.lower())
                    self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "Copper")
                    self.assertEqual(len(ctx.undo._undo), undo_depth_before)
                # Delete via ""
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("L", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                msg, done = cmd.feed('""', ctx)
                self.assertTrue(done)
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material"), "")

        def test_analytic_solid_geometry_text_keeps_master_recipe_and_faces(self):
            occt = bridge._occt()
            self.assertIsNotNone(occt, "the exact kernel is required for this qualification")
            ctx = Ctx()
            solid = bridge.make_truncated_cone((0.0, 0.0, 0.0), 3.0, 1.0, 4.0)
            oid, _ = ctx.model.add_object(solid, "Cone")
            self.assertIsNotNone(kernel.master_of(solid))

            def exact_state():
                geom = ctx.model.file.Objects.FindId(oid).Geometry
                master = kernel.master_of(geom)
                return (master is not None, occt.face_types(master) if master is not None else None,
                        kernel.recipe_of(geom), kernel.representation_of(geom))

            def text():
                return ctx.model.file.Objects.FindId(oid).Geometry.GetUserString("Material")

            before = exact_state()
            self.assertEqual(before[1], {"CONE": 1, "PLANE": 2})

            def run(value):
                cmd = commands.SetUserTextCmd()
                cmd.begin(ctx)
                cmd.feed("Cone", ctx)
                cmd.feed("AttachTo=Object", ctx)
                cmd.feed("Material", ctx)
                return cmd.feed(value, ctx)

            depth = len(ctx.undo._undo)
            for value, want in (("Brass", "Brass"), ("Copper", "Copper"), ('""', "")):
                msg, done = run(value)
                self.assertTrue(done, msg)
                self.assertEqual(text(), want, msg)
                depth += 1
                self.assertEqual(len(ctx.undo._undo), depth, f"{value!r}: one Undo step")
                self.assertEqual(exact_state(), before, f"{value!r}: master, recipe and faces unchanged")
                self.assertEqual(ctx.model.file.Objects.FindId(oid).Attributes.GetUserString("Material"), "")
            # Undo walks back through delete, edit, create; Redo forward again.
            for want in ("Copper", "Brass", ""):
                record = ctx.undo.undo(ctx.model.snapshot())
                self.assertIsNotNone(record)
                ctx.model.restore(record.before)
                self.assertEqual(text(), want)
                self.assertEqual(exact_state(), before)
            for want in ("Brass", "Copper", ""):
                redo = ctx.undo.redo(ctx.model.snapshot())
                self.assertIsNotNone(redo)
                ctx.model.restore(redo.after)
                self.assertEqual(text(), want)
                self.assertEqual(exact_state(), before)
            # Save and reload, in the interchange format and in the native container.
            msg, done = run("Brass")
            self.assertTrue(done, msg)
            with tempfile.TemporaryDirectory() as td:
                path = os.path.join(td, "cone.3dm")
                self.assertTrue(ctx.model.save(path))
                kernel.forget_masters()
                back = [o.Geometry for o in r3.File3dm.Read(path).Objects]
                restored, lost = bridge.rehydrate_document(back)
                self.assertEqual((restored, lost), (1, 0))
                self.assertEqual(back[0].GetUserString("Material"), "Brass")
                self.assertEqual(occt.face_types(kernel.master_of(back[0])), before[1])
                native_path = os.path.join(td, "cone.narwhal")
                narwhal_document = _load("narwhal3d.narwhal_document", "narwhal3d/narwhal_document.py")
                self.assertTrue(narwhal_document.save_model(ctx.model, native_path))
                loaded = narwhal_document.load_model(native_path)
                reloaded = next(o for o in loaded.file.Objects if o.Attributes.Name == "Cone")
                self.assertEqual(reloaded.Geometry.GetUserString("Material"), "Brass")
                self.assertEqual(occt.face_types(kernel.master_of(reloaded.Geometry)), before[1])

        def test_failed_rollback_disables_object_writes_and_preserves_recovery_undo(self):
            for rollback_fault in ("raises", "returns_false", "does_not_restore"):
                with self.subTest(rollback_fault=rollback_fault):
                    ctx = Ctx()
                    line = bridge.make_line((1, 2, 3), (5, 8, 13))
                    line.SetUserString("Material", "Copper")
                    oid, _ = ctx.model.add_object(line, "Actual metadata source")
                    geom = ctx.model.file.Objects.FindId(oid).Geometry
                    setter = type(geom).SetUserString
                    calls = {"count": 0}

                    def faulty_setter(target, key, value):
                        calls["count"] += 1
                        if calls["count"] == 1:
                            setter(target, key, value)
                            raise RuntimeError("injected failure after write")
                        if rollback_fault == "raises":
                            raise RuntimeError("injected rollback exception")
                        return rollback_fault != "returns_false"

                    def run(value):
                        cmd = commands.SetUserTextCmd()
                        cmd.begin(ctx)
                        cmd.feed("Actual metadata source", ctx)
                        cmd.feed("AttachTo=Object", ctx)
                        cmd.feed("Material", ctx)
                        return cmd.feed(value, ctx)

                    with patch.object(commands.SetUserTextCmd, "_OBJECT_USER_TEXT_QUALIFIED", True):
                        with patch.object(type(geom), "SetUserString", faulty_setter):
                            message, done = run("Titanium")
                        self.assertTrue(done)
                        self.assertIn("rollback failed", message.lower())
                        self.assertIn("reload", message.lower())
                        self.assertNotIn("rolled back", message.lower())
                        self.assertFalse(commands.SetUserTextCmd._object_attach_qualified())
                        self.assertEqual(geom.GetUserString("Material"), "Titanium")
                        self.assertEqual(ctx.model.file.Objects.FindId(oid).Attributes.GetUserString("Material"), "")
                        refused, done = run("Steel")
                        self.assertTrue(done)
                        self.assertIn("unqualified", refused.lower())
                        self.assertEqual(geom.GetUserString("Material"), "Titanium")
                        # Do not abandon the only recovery record for a change
                        # whose rollback failed. Existing native Undo can recover it.
                        record = ctx.undo.undo(ctx.model.snapshot())
                        self.assertIsNotNone(record)
                        ctx.model.restore(record.before)
                        restored = ctx.model.file.Objects.FindId(oid)
                        self.assertEqual(restored.Attributes.Name, "Actual metadata source")
                        self.assertEqual(restored.Geometry.GetUserString("Material"), "Copper")
                        self.assertFalse(ctx.undo.can_undo)

        def test_actual_sdk_geometry_persistence_probe(self):
            report = run_sdk_probe()
            for label, entry in report.items():
                self.assertTrue(entry.get("has_methods"), label)
                self.assertTrue(entry.get("set_ok"), label)
                self.assertEqual(entry.get("read_back"), "ProbeVal", label)
                self.assertEqual(entry.get("hidden_read_back"), "Secret", label)
                self.assertTrue(entry.get("duplicate_preserved"), label)
                self.assertTrue(entry.get("replace_preserved"), label)
                self.assertTrue(entry.get("after_replace"), label)
                self.assertTrue(entry.get("save_ok"), label)
                self.assertEqual(entry.get("reload_value"), "ProbeVal", label)
                self.assertEqual(entry.get("reload_hidden"), "Secret", label)
                self.assertEqual(entry.get("after_remove"), "", label)

    return SdkCommandTests


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--policy-only",
        action="store_true",
        help="Run deterministic pure-core policy checks only (for hosts without rhino3dm).",
    )
    args = parser.parse_args()

    suite = unittest.TestSuite()
    suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(PolicyContractTests))
    if not args.policy_only:
        try:
            import rhino3dm  # noqa: F401
        except ImportError as exc:
            raise SystemExit(
                f"rhino3dm is required for actual-SDK and SetUserTextCmd probes ({exc}); "
                "pass --policy-only for DLL policy checks only"
            ) from exc
        suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(_build_sdk_test_case()))
    else:
        print("NOTE: --policy-only selected; rhino3dm actual-SDK persistence probes were NOT run.")

    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)


if __name__ == "__main__":
    main()
