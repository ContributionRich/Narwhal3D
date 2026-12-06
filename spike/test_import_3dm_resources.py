"""3DM Import carries document resources; Save keeps a file's own object names.

Host boundary (Blender -b): Import, the single Undo record and both document writers are
Python/rhino3dm-hosted today. The source is a SYNTHETIC reference-style .3dm written here
with rhino3dm: groups, per-object materials, object colours, attribute user text, a
linetype, an embedded-image Picture, unnamed and duplicate-named objects, a sublayer, a
block instance and unused table entries.
"""
import math
from pathlib import Path
import struct
import sys
import tempfile
import types
from unittest.mock import patch
import zlib

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
sys.path.insert(0, str(ROOT))
import rhino3dm as r3  # noqa: E402
from narwhal3d import bridge, commands, import_commands as imports, model  # noqa: E402
from narwhal3d import kernel, narwhal_document  # noqa: E402
from narwhal3d.kernel import occt_backend as occt  # noqa: E402

checks = 0


def check(condition, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if condition else 'FAIL'} {label}")
    assert condition, label


def png(path, rgb):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(
            ">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(b"\x00" + bytes(rgb))) + chunk(b"IEND", b""))
    return path.read_bytes()


def attributes(name="", layer=0):
    a = r3.ObjectAttributes()
    a.Name = name
    a.LayerIndex = layer
    return a


def source_file(directory):
    """A reference-style file: every table index differs from the destination's."""
    f = r3.File3dm()
    f.Settings.ModelUnitSystem = r3.UnitSystem.Inches
    for name, color in (("Parts", (200, 10, 10, 255)), ("Empty", (1, 2, 3, 255))):
        layer = r3.Layer()
        layer.Name, layer.Color = name, color
        f.Layers.Add(layer)
    child = r3.Layer()
    child.Name, child.ParentLayerId = "Holes", f.Layers[0].Id
    f.Layers.Add(child)
    for name in ("Unused Paint", "Red Steel", "Photo"):
        material = r3.Material()
        material.Name = name
        f.Materials.Add(material)
    image = png(directory / "photo.png", (0, 255, 0))
    png(directory / "unused.png", (0, 0, 255))
    f.Materials[2].SetBitmapTexture(str(directory / "photo.png"))
    f.Layers[0].RenderMaterialIndex = 0  # "Parts" exists in the destination: not brought
    for name in ("photo.png", "unused.png"):
        f.EmbeddedFiles.Add(r3.EmbeddedFile.Read(str(directory / name)))
    for name in ("Lonely", "Assembly"):
        group = r3.Group()
        group.Name = name
        f.Groups.Add(group)
    f.Linetypes.Add(r3.Linetype.Dashed)
    f.Strings["source-key"] = "source value"
    a = attributes("mat ball")
    a.ObjectColor, a.ColorSource = (10, 20, 30, 255), r3.ObjectColorSource.ColorFromObject
    a.MaterialIndex, a.MaterialSource = 1, r3.ObjectMaterialSource.MaterialFromObject
    a.SetUserString("part", "42")
    a.AddToGroup(1)
    f.Objects.AddCircle(r3.Circle(r3.Point3d(1, 0, 0), 2), a)
    b = attributes("mat ball")
    b.AddToGroup(1)
    b.LinetypeIndex, b.LinetypeSource = 0, r3.ObjectLinetypeSource.LinetypeFromObject
    f.Objects.AddLine(r3.Point3d(0, 0, 0), r3.Point3d(1, 0, 0), b)
    f.Objects.AddLine(r3.Point3d(0, 1, 0), r3.Point3d(1, 1, 0), attributes("", 2))
    picture = r3.Brep.CreateFromSurface(
        r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 2), r3.Interval(0, 1)))
    p = attributes("")
    p.MaterialIndex, p.MaterialSource = 2, r3.ObjectMaterialSource.MaterialFromObject
    f.Objects.AddBrep(picture, p)
    # a recipe-less reference polysurface: Open adopts an exact OCCT master from its faces
    f.Objects.AddBrep(r3.Brep.CreateFromBoundingBox(r3.BoundingBox(0, 0, 0, 1, 2, 3)),
                    attributes("block solid"))
    definition = f.InstanceDefinitions.Add("Bolt block", "", "", "", r3.Point3d(0, 0, 0),
                                           (bridge.make_line((0, 0, 0), (1, 0, 0)),),
                                           (r3.ObjectAttributes(),))
    f.Objects.AddInstanceObject(
        r3.InstanceReference(f.InstanceDefinitions[definition].Id, r3.Transform.Identity()),
        attributes("bolt"))
    path = directory / "reference.3dm"
    check(f.Write(str(path), 7), "write the synthetic reference-style .3dm")
    for name in ("photo.png", "unused.png"):
        (directory / name).unlink()     # the images now exist ONLY embedded in the file
    return path, image


def stored_names(reopened):
    """The names a reopened file holds: Open's generated names are mapped back."""
    return sorted(reopened.app_names.get(str(o.Attributes.Id), (o.Attributes.Name,))[0]
                  for o in reopened.file.Objects)


def test_save_keeps_file_names(directory, source):
    print("-- Open + Save keeps unnamed and duplicate names (.3dm and .narwhal) --")
    opened = model.NarwhalModel.load(str(source))
    app = sorted(o.Attributes.Name for o in opened.file.Objects)
    check(len(set(app)) == len(app) and "mat ball (2)" in app,
          f"Open still gives every object a unique app name ({app})")
    # three unnamed: a line, the Picture and the block definition's member object
    expected = sorted(["mat ball", "mat ball", "", "", "", "bolt", "block solid"])
    for suffix in (".3dm", ".narwhal"):
        target = directory / f"names{suffix}"
        if suffix == ".3dm":
            check(opened.save(str(target)), "save .3dm")
            raw = sorted(o.Attributes.Name or "" for o in r3.File3dm.Read(str(target)).Objects)
        else:
            check(narwhal_document.save_model(opened, target), "save .narwhal")
            raw = stored_names(narwhal_document.load_model(target))
        check(raw == expected, f"{suffix} stores the file's own names ({raw})")
    check(sorted(o.Attributes.Name for o in opened.file.Objects) == app,
          "the live document keeps its unique app names after both saves")
    renamed = next(o for o in opened.file.Objects if o.Attributes.Name == "mat ball (2)")
    renamed.Attributes.Name = "user choice"
    narwhal_document.save_model(opened, directory / "renamed.narwhal")
    check("user choice" in stored_names(narwhal_document.load_model(directory / "renamed.narwhal")),
          "a user rename still wins over the file's name")


def test_import(directory, source, image):
    print("-- 3DM Import carries groups, materials, colours, user text, Pictures --")
    dest = model.NarwhalModel()
    group = r3.Group()
    group.Name = "Assembly"
    dest.file.Groups.Add(group)
    dest.add_layer("Parts", (9, 9, 9))  # an existing layer is used as it is (insert.htm)
    for _ in range(3):                  # source material 1 can never land on index 1
        dest.file.Materials.Add(r3.Material())
    dest.file.Linetypes.Add(r3.Linetype.Dashed)   # source linetype 0 must not name this one
    ctx = commands.NarwhalContext(dest)
    ctx.rebuild_display = lambda: None
    ctx.select_by_names = lambda names, **_kw: list(names)
    dest.add_object(bridge.make_line((-1, 0, 0), (-2, 0, 0)), "Existing", 0)
    ctx.undo.clear()
    before = {str(o.Attributes.Id) for o in dest.file.Objects}
    tables = (len(dest.file.Groups), len(dest.file.Materials), len(dest.file.Layers))
    # A failure AFTER rows were added (and Undo captured) rolls back and leaves no record.
    with patch.object(commands.selection_state, "record_created", side_effect=RuntimeError("injected")):
        ok, message = imports.import_into(ctx, str(source))
    check(not ok and "nothing was imported: injected" in message
          and {str(o.Attributes.Id) for o in dest.file.Objects} == before
          and (len(dest.file.Groups), len(dest.file.Materials), len(dest.file.Layers)) == tables
          and ctx.undo.undo_names() == [], f"a failed publication imports nothing ({message})")
    ok, message = imports.import_into(ctx, str(source))
    print("   ", message)
    check(ok and message.startswith("Imported 5 object(s)"), "five model objects imported")
    check(ctx.undo.undo_names() == ["Import"], "the whole import is ONE Import Undo record")
    got = {o.Attributes.Name: o for o in dest.file.Objects}
    ball, line = got["mat ball"].Attributes, got["mat ball (2)"].Attributes
    check(tuple(ball.ObjectColor)[:3] == (10, 20, 30)
          and ball.ColorSource == r3.ObjectColorSource.ColorFromObject, "object colour carried")
    check(ball.GetUserString("part") == "42", "attribute user text carried")
    material = dest.file.Materials[ball.MaterialIndex]
    check(ball.MaterialSource == r3.ObjectMaterialSource.MaterialFromObject
          and ball.MaterialIndex != 1 and material.Name == "Red Steel",
          f"per-object material remapped to destination index {ball.MaterialIndex}")
    groups = ball.GetGroupList2()
    check(groups == line.GetGroupList2() == [1] and dest.file.Groups.FindIndex(1).Name == "Assembly Copy",
          f"group membership remapped to a NEW destination group ({groups})")
    check(not any(0 in (o.Attributes.GetGroupList2() or []) for o in dest.file.Objects),
          "the destination's same-named group gains no imported member")
    check(line.LinetypeSource == r3.ObjectLinetypeSource.LinetypeFromLayer and line.LinetypeIndex == -1,
          "an object linetype is reset to By Layer (and reported)")
    master = kernel.master_of(got["block solid"].Geometry)
    check(master is not None and occt.is_airtight(master)
          and math.isclose(occt.volume(master), 6 * 25.4 ** 3, rel_tol=1e-9),
          "an adopted recipe-less solid keeps its exact master, scaled, through Import")
    picture = next(o for o in dest.file.Objects
                   if isinstance(o.Geometry, r3.Brep) and o.Attributes.Name != "block solid")
    frame = bridge.picture_frame(picture.Geometry)
    check(frame is not None and Path(frame["image"]).read_bytes() == image,
          "the Picture's embedded image is carried with the object")
    check(math.isclose(frame["u"][0], 2 * 25.4), "the Picture frame scales with the geometry")
    for fragment in ("linetypes: 1 (the Undo snapshot cannot restore the linetype table yet",
                     "object linetypes (now By Layer): 1 ('mat ball (2)')",
                     "groups with no imported member: 1 ('Lonely')",
                     "materials no imported object or new layer uses: 1 ('Unused Paint')",
                     "embedded files: 1 ('unused.png')",
                     "layers holding no imported object: 1 ('Empty')",
                     "sublayer hierarchy",
                     "'Parts::Holes'",
                     "document user text entries: 1 ('source-key')",
                     "skipped 1 block instance(s)",
                     "definitions: 1 ('Bolt block'), 1 member object(s)",
                     "carried 1 group(s), 2 material(s), 1 Picture image(s)"):
        check(fragment in message, f"the message reports: {fragment}")
    after = {str(o.Attributes.Id) for o in dest.file.Objects}
    saved = directory / "merged.narwhal"
    check(narwhal_document.save_model(dest, saved), "merged document saves as .narwhal")
    check(stored_names(narwhal_document.load_model(saved))
          == sorted(["Existing", "mat ball", "mat ball", "", "", "block solid"]),
          "imported objects keep the source file's names in a save")
    check(ctx.undo_last() == "Import" and {str(o.Attributes.Id) for o in dest.file.Objects} == before
          and len(dest.file.Groups) == 1 and len(dest.file.Materials) == 3,
          "one Undo removes objects, groups and materials together")
    check(ctx.redo_last() == "Import" and {str(o.Attributes.Id) for o in dest.file.Objects} == after,
          "one Redo restores the imported objects")
    redone = {o.Attributes.Name: o.Attributes for o in dest.file.Objects}
    check(redone["mat ball"].GetGroupList2() == [1]
          and dest.file.Materials[redone["mat ball"].MaterialIndex].Name == "Red Steel",
          "Redo restores remapped groups and materials")


def main():
    with tempfile.TemporaryDirectory(prefix="import-3dm-resources-") as temporary:
        directory = Path(temporary)
        source, image = source_file(directory)
        test_save_keeps_file_names(directory, source)
        test_import(directory, source, image)
    print(f"3DM IMPORT RESOURCES PASSED ({checks} checks)")


if __name__ == "__main__":
    main()
