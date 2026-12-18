"""Copies of grouped objects form NEW groups and keep their LAYERS -- Gumball Alt-copy,
the Copy command and Mirror (bugs #149, #150, #154); ExtractWireframe's OutputLayer (#153).

MEASURED (the reference CAD application's Copy help page): "If the selected objects are in a group,
a new group is created from the copied objects. The copied objects are not added to the
original group."

Bug report: "Alt-dragging a group has the copy no longer grouped." Both paths went
through `_duplicate_with_transform`, whose fresh attributes dropped every membership,
and nothing re-grouped the copies. `commands._group_copies` is now shared by both.

The fixture holds the inputs that can fail: a 2-member group, a SECOND group (so "one
new group for everything" fails), and an ungrouped object (so "group every copy" fails).
The suite then re-runs itself with `_group_copies` disabled and requires RED.

Layers (#149 Mirror, #154 gumball Alt-copy): the reference CAD application copies stay on their original's layer;
`_duplicate_with_transform` used to add every copy to the CURRENT layer. The fixture puts
the a-group on layer "LA" and the loose line on "LL" while "Default" stays current, so a
copy on the current layer fails. Re-run with `_source_layer_index` disabled: RED.

All attributes: the reference CAD application duplicates an object's attributes wholesale. a1 and the loose line
carry a colour, linetype, print colour/width, material and user text; every copy must
match its original's COMPLETE attributes (compared by Encode, Id/name/groups aside).
Array and ArrayPolar: one NEW group per array element.
"""
import os
import sys

import bpy
import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from narwhal3d import bridge, commands, gumball, ui  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

SHIFT = 5.0
# (base name, start point); the start x/y is unique, so a copy is matched to its
# original by where it lands.
LAYOUT = {"a1": (0.0, 0.0), "a2": (0.0, 3.0), "b1": (10.0, 0.0),
          "b2": (10.0, 3.0), "loose": (20.0, 0.0)}


def fresh():
    for ob in list(bpy.data.objects):
        bpy.data.objects.remove(ob, do_unlink=True)
    ui.app_state.set_model(NarwhalModel())
    ctx = ui.app_state.ctx
    current = ctx.model.current_layer_index
    la, ll = ctx.model.add_layer("LA"), ctx.model.add_layer("LL")
    assert len({current, la, ll}) == 3 and ctx.model.current_layer_index == current
    layer_of = {"a1": la, "a2": la, "loose": ll}
    names = {}
    for key, (x, y) in LAYOUT.items():
        _, names[key] = ctx.add_geometry(
            bridge.make_line((x, y, 0.0), (x + 1.0, y + 1.0, 0.0)), "Line",
            layer_of.get(key, current))
    material = r3.Material()
    material.Name = "Copied"
    material_index = ctx.model.file.Materials.Add(material)     # a REAL material table entry
    ctx.model.file.Linetypes.Add(r3.Linetype.Dashed)            # ...and a REAL linetype
    linetype_index = len(ctx.model.file.Linetypes) - 1
    for key, colour in (("a1", (200, 10, 20, 255)), ("loose", (5, 150, 60, 255))):
        a = ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(names[key])).Attributes
        a.ObjectColor, a.ColorSource = colour, r3.ObjectColorSource.ColorFromObject
        a.LinetypeIndex, a.LinetypeSource = linetype_index, r3.ObjectLinetypeSource.LinetypeFromObject
        a.PlotColor, a.PlotColorSource = colour, r3.ObjectPlotColorSource.PlotColorFromObject
        a.PlotWeight, a.PlotWeightSource = 0.35, r3.ObjectPlotWeightSource.PlotWeightFromObject
        a.MaterialIndex, a.MaterialSource = material_index, r3.ObjectMaterialSource.MaterialFromObject
        a.SetUserString("Part", key)
        assert signature(ctx, names[key]) != signature(ctx, names["b1"]), "fixture attributes set"
    for pair in (("a1", "a2"), ("b1", "b2")):
        ctx.select_by_names([names[k] for k in pair], already_expanded=True)
        message, done = commands.GroupCmd().begin(ctx)
        assert done and "Group" in message, message
    ctx.select_by_names([], already_expanded=True)
    ctx.undo.clear()
    return ctx, names


def doc_names(ctx):
    return {f.Attributes.Name for f in ctx.model.file.Objects}


def groups_of(ctx, name):
    for f in ctx.model.file.Objects:
        if f.Attributes.Name == name:
            return frozenset(int(g) for g in (f.Attributes.GetGroupList2() or []))
    raise AssertionError(f"{name} is not in the document")


def signature(ctx, name):
    """The object's COMPLETE attributes, Id/name/groups aside (what a copy must keep):
    EVERY data property rhino3dm exposes on ObjectAttributes, plus its user text.
    (Not `Encode()`: MEASURED, the archive differs between an object and its copy only
    by openNURBS' user-data copy counter and the chunk CRC.)"""
    attrs, _holder = commands._full_attributes(ctx, name)
    assert attrs is not None, f"{name} is not in the document"
    fields = {}
    for field in dir(type(attrs)):
        if field.startswith("_") or field in ("Id", "Name", "GroupCount"):   # groups: below
            continue
        value = getattr(attrs, field)
        if callable(value):
            continue
        text = str(value)
        if " object at 0x" in text:         # a table wrapper (Decals, MeshModifiers)
            try:
                text = f"{type(value).__name__}[{len(value)}]"
            except TypeError:
                continue
        fields[field] = text
    assert {"ObjectColor", "LinetypeIndex", "PlotWeight", "MaterialIndex", "LayerIndex",
            "Mode"} <= set(fields), sorted(fields)
    fields["user text"] = str(sorted(map(tuple, attrs.GetUserStrings2() or [])))
    fields["display mode override"] = str(attrs.HasDisplayModeOverride(_NIL_VIEW))
    return fields


_NIL_VIEW = commands._NIL_ID


def layer_of(ctx, name):
    for f in ctx.model.file.Objects:
        if f.Attributes.Name == name:
            return int(f.Attributes.LayerIndex)
    raise AssertionError(f"{name} is not in the document")


def start_xy(ctx, name):
    bb = ctx.geom_by_name(name).GetBoundingBox()
    return round(bb.Min.X, 6), round(bb.Min.Y, 6)


def check_copy_set(ctx, names, original_groups, copies, dx, label, place=None):
    """`copies` are one copy set, offset by `dx` from the originals' start (or at
    `place(x, y)`, the expected start of a copy of the line starting at (x, y))."""
    place = place or (lambda kx, ky: (kx + dx, ky))
    by_key = {}
    for c in copies:
        x, y = start_xy(ctx, c)
        key = next(k for k, (kx, ky) in LAYOUT.items()
                   if abs(place(kx, ky)[0] - x) < 1e-6 and abs(place(kx, ky)[1] - y) < 1e-6)
        by_key[key] = c
    assert set(by_key) == set(LAYOUT), f"{label}: one copy per original {by_key}"
    for key in LAYOUT:
        assert layer_of(ctx, by_key[key]) == layer_of(ctx, names[key]), \
            (f"{label}: the copy of {key} stays on its original's layer "
             f"({layer_of(ctx, by_key[key])} != {layer_of(ctx, names[key])})")
        got, want = signature(ctx, by_key[key]), signature(ctx, names[key])
        assert got == want, (f"{label}: the copy of {key} keeps ALL its original's attributes "
                             f"{ {f: (got.get(f), want.get(f)) for f in want if got.get(f) != want.get(f)} }")
    old = set().union(*original_groups.values())
    for key in LAYOUT:
        assert groups_of(ctx, names[key]) == original_groups[key], \
            f"{label}: original {key} keeps exactly its own group"
    ga, gb = (groups_of(ctx, by_key["a1"]), groups_of(ctx, by_key["b1"]))
    assert len(ga) == 1 and groups_of(ctx, by_key["a2"]) == ga, \
        f"{label}: the a-copies share ONE group ({ga})"
    assert not ga & old, f"{label}: the a-copies' group is NEW, not the original"
    assert len(gb) == 1 and groups_of(ctx, by_key["b2"]) == gb, \
        f"{label}: the b-copies share ONE group"
    assert not gb & old and ga != gb, f"{label}: two groups copy to two NEW groups"
    assert groups_of(ctx, by_key["loose"]) == frozenset(), \
        f"{label}: an ungrouped original gives an ungrouped copy"
    assert set(ctx.expand_group_names([by_key["a1"]])) == {by_key["a1"], by_key["a2"]}, \
        f"{label}: selecting one copy selects its copied group, not the original"
    return ga | gb


def gumball_alt_copy():
    ctx, names = fresh()
    ctx.select_by_names([names["a1"], names["b1"], names["loose"]])
    assert set(ui.selection_names()) == set(names.values()), "clicking groups selects members"
    original = {k: groups_of(ctx, n) for k, n in names.items()}
    groups_before = len(ctx.model.file.Groups)
    before = doc_names(ctx)

    st = {"mode": gumball.ORIGIN, "moved_total": (SHIFT, 0.0, 0.0)}
    old_drag = ui._gumball_drag
    ui._gumball_drag = st
    ctx.begin_undo("Gumball Move")
    try:
        ui._gumball_defer(st, bridge.translation_xform((SHIFT, 0.0, 0.0)))
        message = ui._gumball_toggle_copy()
    finally:
        ctx.end_undo()
        ui._gumball_drag = old_drag
    assert message and "left 5 copy(ies)" in message, message
    copies = doc_names(ctx) - before
    new = check_copy_set(ctx, names, original, copies, 0.0, "gumball")
    assert len(ctx.model.file.Groups) == groups_before + 2, "exactly two new groups"
    for key, (x, y) in LAYOUT.items():
        assert start_xy(ctx, names[key]) == (x + SHIFT, y), "originals carried by the drag"

    assert ctx.undo.undo_names() == ["Gumball Move"], ctx.undo.undo_names()
    ctx.undo_last()
    assert doc_names(ctx) == before, "one Undo removes every copy"
    assert len(ctx.model.file.Groups) == groups_before, "...and the copies' groups"
    for key, (x, y) in LAYOUT.items():
        assert groups_of(ctx, names[key]) == original[key], "originals keep their groups"
        assert start_xy(ctx, names[key]) == (x, y), "originals back where they started"
    ctx.redo_last()
    assert doc_names(ctx) - before == copies, "Redo brings the copies back"
    assert check_copy_set(ctx, names, original, copies, 0.0, "gumball redo") == new
    print("PASS: gumball Alt-copy -> new groups, ungrouped stays ungrouped, one Undo")


def copy_command():
    ctx, names = fresh()
    ctx.select_by_names([names["a1"], names["b1"], names["loose"]])
    original = {k: groups_of(ctx, n) for k, n in names.items()}
    groups_before = len(ctx.model.file.Groups)
    before = doc_names(ctx)
    cmd = commands.CopyCmd()
    cmd.begin(ctx)
    cmd.feed("0,0,0", ctx)
    cmd.feed("100,0,0", ctx)
    cmd.feed("200,0,0", ctx)
    message, done = cmd.feed("", ctx)
    assert done and "Created 10 copy(ies)" in message, message
    made = doc_names(ctx) - before
    sets = [{c for c in made if abs(start_xy(ctx, c)[0] - dx) < 50.0 + 1e-6
             and start_xy(ctx, c)[0] >= dx} for dx in (100.0, 200.0)]
    g1 = check_copy_set(ctx, names, original, sets[0], 100.0, "Copy #1")
    g2 = check_copy_set(ctx, names, original, sets[1], 200.0, "Copy #2")
    assert not g1 & g2, "each copy set is its own new group"
    assert len(ctx.model.file.Groups) == groups_before + 4
    assert ctx.undo.undo_names() == ["Copy"], ctx.undo.undo_names()
    ctx.undo_last()
    assert doc_names(ctx) == before and len(ctx.model.file.Groups) == groups_before, \
        "one Undo removes the copies and their groups"
    print("PASS: Copy command -> each copy set forms its own new groups")


def mirror_command():
    """#149 + #150: Mirror (Copy=Yes) of grouped objects on several layers."""
    ctx, names = fresh()
    ctx.select_by_names([names["a1"], names["b1"], names["loose"]])
    original = {k: groups_of(ctx, n) for k, n in names.items()}
    groups_before = len(ctx.model.file.Groups)
    before = doc_names(ctx)
    cmd = commands.MirrorCmd()
    assert cmd._native is None and not cmd._native_enabled(), "the Python Mirror is under test"
    cmd.begin(ctx)
    cmd.feed("0,-10,0", ctx)
    message, done = cmd.feed("1,-10,0", ctx)     # the mirror plane y = -10
    assert done and "Mirrored 5 copy(ies)" in message, message
    copies = doc_names(ctx) - before
    # (x, y)-(x+1, y+1) mirrored in y = -10 starts (bbox min) at (x, -21 - y)
    check_copy_set(ctx, names, original, copies, 0.0, "Mirror",
                   place=lambda kx, ky: (kx, -21.0 - ky))
    assert len(ctx.model.file.Groups) == groups_before + 2, "exactly two new groups"
    assert ctx.undo.undo_names() == ["Mirror"], ctx.undo.undo_names()
    ctx.undo_last()
    assert doc_names(ctx) == before and len(ctx.model.file.Groups) == groups_before, \
        "one Undo removes the mirrored copies and their groups"
    print("PASS: Mirror -> copies keep their layers, grouped copies form new groups")


def array_commands():
    """Array / ArrayPolar: each element is one copy set -> one NEW group per element."""
    for label, cmd_class, args, places in (
            ("Array", commands.ArrayLinearCmd, ["3", "1", "1", "100", ""],
             [lambda kx, ky: (kx + 100.0, ky), lambda kx, ky: (kx + 200.0, ky)]),
            # 2 items about (50, -50): (x, y)-(x+1, y+1) -> starts at (99 - x, -101 - y)
            ("ArrayPolar", commands.ArrayPolarCmd, [(50.0, -50.0, 0.0), 2, 360.0],
             [lambda kx, ky: (99.0 - kx, -101.0 - ky)])):
        ctx, names = fresh()
        ctx.select_by_names([names["a1"], names["b1"], names["loose"]])
        original = {k: groups_of(ctx, n) for k, n in names.items()}
        groups_before = len(ctx.model.file.Groups)
        before = doc_names(ctx)
        cmd = cmd_class()
        if cmd_class is commands.ArrayLinearCmd:
            # Array runs through its native session: the selection, then the typed answers.
            message, done = cmd.begin(ctx)
            for line in args:
                message, done = cmd.feed(line, ctx)
        else:
            cmd.args = [sorted(names.values())] + list(args)
            ctx.begin_undo(label)
            try:
                message, done = cmd.execute(ctx)
            finally:
                ctx.end_undo()
        assert done and f"Created {5 * len(places)} array element(s)" in message, message
        made = doc_names(ctx) - before
        seen = set()
        for n, place in enumerate(places):
            members = {c for c in made if any(
                abs(place(kx, ky)[0] - start_xy(ctx, c)[0]) < 1e-6
                and abs(place(kx, ky)[1] - start_xy(ctx, c)[1]) < 1e-6 for kx, ky in LAYOUT.values())}
            new = check_copy_set(ctx, names, original, members, 0.0, f"{label} #{n + 1}", place=place)
            assert not new & seen, f"{label}: each element is its own new group"
            seen |= new
        assert len(ctx.model.file.Groups) == groups_before + 2 * len(places), \
            f"{label}: two new groups per element"
        ctx.undo_last()
        assert doc_names(ctx) == before and len(ctx.model.file.Groups) == groups_before, \
            f"{label}: one Undo removes the elements and their groups"
    print("PASS: Array / ArrayPolar -> one new group per element, attributes kept")


def native_copy_layer():
    """The opt-in native copy effect writes only a name and ONE layer: it may claim only
    sources that share a layer and carry nothing else (no colour, user text, group...);
    every other set is copied by the Python path, never with attributes dropped."""
    ctx, names = fresh()
    la, current = layer_of(ctx, names["a1"]), ctx.model.current_layer_index
    assert la != current

    def plain(x, layer):
        return ctx.add_geometry(bridge.make_line((x, 50.0, 0.0), (x + 1.0, 51.0, 0.0)), "Line", layer)[1]
    p1, p2, p3 = plain(0.0, la), plain(5.0, la), plain(10.0, current)
    assert commands._native_copy_layer(ctx, [p1, p2]) == la, "native copies of LA objects go to LA"
    assert commands._native_copy_layer(ctx, [p3]) == current, "...and of current-layer objects there"
    assert commands._native_copy_layer(ctx, [p1, p3]) is None, \
        "sources on two layers are copied by the Python path"
    assert commands._native_copy_layer(ctx, [names["a2"]]) is None, \
        "a grouped source is copied by the Python path"
    assert commands._native_copy_layer(ctx, [names["loose"]]) is None, \
        "a coloured source is copied by the Python path"
    a = ctx.model.file.Objects.FindId(ctx.model.object_id_by_name(p2)).Attributes
    a.SetUserString("Part", "p2")
    assert commands._native_copy_layer(ctx, [p1, p2]) is None, \
        "a source with user text the native copy would drop is copied by the Python path"
    print("PASS: native copy claims only plain sources on one layer")


def extract_wireframe():
    """#153: ExtractWireframe's OutputLayer -- Current (default) or Input."""
    ctx, _names = fresh()
    la = ctx.model.add_layer("Solid")
    current = ctx.model.current_layer_index
    _, box = ctx.add_geometry(bridge.make_box((0, 0, 0), (2, 3, 0), 4), "Box", la)
    for mode, want in ((None, current), ("Input", la)):
        ctx.undo.clear()
        before = doc_names(ctx)
        ctx.select_by_names([box], already_expanded=True)
        cmd = commands.ExtractWireframeCmd()
        if mode is not None:
            cmd.opt["OutputLayer"] = mode
        assert (cmd.opt.get("OutputLayer") or "Current") == (mode or "Current")
        cmd.args = [[box]]
        message, done = cmd.execute(ctx)
        made = doc_names(ctx) - before
        assert done and len(made) == 12 and "Extracted 12" in message, message
        layers = {layer_of(ctx, n) for n in made}
        assert layers == {want}, \
            f"ExtractWireframe OutputLayer={mode or 'Current'}: curves on {layers}, want {want}"
    print("PASS: ExtractWireframe -> current layer by default, input layer with Input")


def run():
    gumball_alt_copy()
    copy_command()
    mirror_command()
    array_commands()
    native_copy_layer()
    extract_wireframe()


run()

# RED check: with the regrouping disabled (the old behaviour) the suite must fail.
real = commands._group_copies
commands._group_copies = lambda ctx, pairs: 0
try:
    try:
        gumball_alt_copy()
    except AssertionError as error:
        assert "share ONE group" in str(error), error
        print("RED verified: gumball copies lose their group without _group_copies")
    else:
        raise AssertionError("mutation survived: gumball copies kept no group yet passed")
    try:
        copy_command()
    except AssertionError as error:
        assert "share ONE group" in str(error), error
        print("RED verified: Copy command copies lose their group without _group_copies")
    else:
        raise AssertionError("mutation survived: Copy copies kept no group yet passed")
    try:
        mirror_command()
    except AssertionError as error:
        assert "share ONE group" in str(error), error
        print("RED verified: mirrored copies lose their group without _group_copies")
    else:
        raise AssertionError("mutation survived: mirrored copies kept no group yet passed")
    try:
        array_commands()
    except AssertionError as error:
        assert "share ONE group" in str(error), error
        print("RED verified: array elements lose their group without _group_copies")
    else:
        raise AssertionError("mutation survived: array elements kept no group yet passed")
finally:
    commands._group_copies = real

# RED check: with fresh attributes (the old behaviour) copies land on the current layer
# with default colour etc., and every copy path must fail.
real_attributes = commands._source_attributes
commands._source_attributes = lambda ctx, name: (None, None)
try:
    for case in (gumball_alt_copy, copy_command, mirror_command, array_commands):
        try:
            case()
        except AssertionError as error:
            assert "stays on its original's layer" in str(error), error
            print(f"RED verified: {case.__name__} copies leave their layer without the fix")
        else:
            raise AssertionError(f"mutation survived: {case.__name__} ignored the layer")
finally:
    commands._source_attributes = real_attributes

# RED check: attributes copied field by field (layer only, as the first #149 fix did)
# must fail the complete-attributes comparison.
def layer_only(ctx, name):
    attrs, holder = real_attributes(ctx, name)
    if attrs is None:
        return attrs, holder
    fresh = r3.ObjectAttributes()
    fresh.LayerIndex = attrs.LayerIndex
    return fresh, holder


commands._source_attributes = layer_only
try:
    for case in (gumball_alt_copy, copy_command, mirror_command, array_commands):
        try:
            case()
        except AssertionError as error:
            assert "keeps ALL its original's attributes" in str(error), error
            print(f"RED verified: {case.__name__} copies drop attributes with a layer-only copy")
        else:
            raise AssertionError(f"mutation survived: {case.__name__} dropped attributes yet passed")
finally:
    commands._source_attributes = real_attributes
run()
print("PASS: group copy")
