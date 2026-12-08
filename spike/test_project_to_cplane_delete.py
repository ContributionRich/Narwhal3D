#!/usr/bin/env python3
"""#114: ProjectToCPlane's delete question -- a toggle the user can click, not a Yes/No to type.

Run:
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_project_to_cplane_delete.py

OURS: the button behaviour (a click flips DeleteInput and shows it, nothing runs) is our
own design. The only measured facts are the prompt text "Delete input objects? <No>
( No  Yes ):" (research21 probe) and that Enter keeps the inputs by default, both pinned
by spike/test_research13_commands.py. The reference docs say only that you "choose to either
keep or delete the input objects" (reference ProjectToCPlane documentation).

Covered (headless, through a FakeCtx backed by a real NarwhalModel):
  * initial No and initial Yes prompts and bar labels;
  * a bare click (`DeleteInput`) toggles, stays on the question, and runs nothing;
  * clicks toggle back and forth; `DeleteInput=Yes/No` uses the standard option grammar;
  * Enter runs with the CURRENT value (Yes stays Yes, No stays No);
  * typed yes/no/y/n still confirm directly, as before;
  * invalid answers re-ask and change nothing;
  * one undo record per executed run, none for toggles alone;
  * the projection is still exact analytic geometry, not a mesh;
  * #196: Project OutputLayer (`Current` vs `Input` two-layer regression,
    `DeleteInput`, `TargetObject`/`View`/`Loose` refusals, and Rust ABI parity).
"""
import importlib.util
import os
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, relpath):
    path = os.path.join(ROOT, relpath)
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
project = _load("narwhal3d.project", "narwhal3d/project.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
picture = _load("narwhal3d.picture", "narwhal3d/picture.py")
native_metadata = _load("narwhal3d.native_metadata", "narwhal3d/native_metadata.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

PROMPT_NO = "Delete input objects? <No> ( No  Yes ):"
PROMPT_YES = "Delete input objects? <Yes> ( No  Yes ):"
LABEL_NO = "Delete input objects? <No>:"
LABEL_YES = "Delete input objects? <Yes>:"

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    if cond:
        print(f"  ok   {label}")
    else:
        print(f"  FAIL {label}")
        failures.append(label)


class FakeObj:
    def __init__(self, name):
        self.name = name


class FakeCtx:
    """An application-context stand-in: a real NarwhalModel, plus an undo recorder.

    The undo recorder mirrors the documented contract of `begin_undo`/`end_undo`/
    `note_change` (a record is kept only if something was captured). The real
    stack is exercised by the GUI suite, not here.
    """

    def __init__(self, plane):
        self.model = model.NarwhalModel()
        self._plane = plane
        self._selected = []
        self.added = []
        self.depth = 0
        self.frame = None
        self.kept = []

    def active_cplane(self):
        return self._plane

    def add_input(self, geom, name, layer_index=0):
        obj_id, _attrs = self.model.add_object(geom, name, layer_index)
        commands._assign_picture_material(self.model, obj_id, geom)
        self._selected.append(name)
        return name

    def selected_objects(self):
        return [FakeObj(n) for n in self._selected]

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == name.lower():
                return obj.Geometry
        return None

    def object_by_name(self, name):
        return None

    def begin_undo(self, name):
        self.depth += 1
        if self.depth == 1:
            self.frame = {"name": name, "captured": False}

    def end_undo(self):
        self.depth -= 1
        if self.depth == 0:
            if self.frame["captured"]:
                self.kept.append(self.frame["name"])
            self.frame = None

    def note_change(self, label=None):
        if self.frame is not None:
            self.frame["captured"] = True

    def add_geometry(self, geom, base_name, layer_index=None):
        display = f"{base_name}{len(self.added) + 1:02d}"
        obj_id, _attrs = self.model.add_object(geom, display, layer_index)
        commands._assign_picture_material(self.model, obj_id, geom)
        resolved = (self.model.current_layer_index
                    if layer_index is None else int(layer_index))
        self.added.append((geom, base_name, resolved, display))
        return obj_id, display


def make_ctx():
    ctx = FakeCtx(cplane.WORLD_TOP)
    ctx.add_input(bridge.make_line((0, 0, 5), (3, 2, 7)), "CurveA")
    return ctx


def fresh(ctx, opt=None):
    """A ProjectToCPlane with CurveA preselected, on the delete question."""
    c = type(commands.COMMANDS["projecttocplane"])()
    if opt is not None:
        c.opt["DeleteInput"] = opt
    c.begin(ctx)
    return c


def input_present(ctx):
    return ctx.model.object_id_by_name("CurveA") is not None


print("initial state (preselection puts the command on the delete question)")
ctx = make_ctx()
c = fresh(ctx)
check(c.step_index == 1, "preselection skips straight to the delete question")
check(c.prompt == PROMPT_NO, f"initial prompt is the measured No prompt ({c.prompt!r})")
check(c.steps[1][0] == LABEL_NO, f"the bar label starts at No ({c.steps[1][0]!r})")
check(c.opt["DeleteInput"] is False, "DeleteInput starts No")

ctx = make_ctx()
c = fresh(ctx, opt=True)
check(c.prompt == PROMPT_YES, f"an initial Yes shows <Yes> in the prompt ({c.prompt!r})")
check(c.steps[1][0] == LABEL_YES, f"an initial Yes shows <Yes> in the bar ({c.steps[1][0]!r})")

print("a bare click toggles and shows the state, and runs nothing")
ctx = make_ctx()
c = fresh(ctx)
msg, done = c.feed("DeleteInput", ctx)
check(done is False, f"a click does not finish the command ({msg!r})")
check(c.opt["DeleteInput"] is True, "a click on No turns DeleteInput Yes")
check(c.prompt == PROMPT_YES and c.steps[1][0] == LABEL_YES,
      f"the question now shows Yes ({c.prompt!r}, {c.steps[1][0]!r})")
check(ctx.added == [] and input_present(ctx), "a click executes nothing; the input is kept")
check(msg == "DeleteInput=Yes", f"the click reports the new state ({msg!r})")
msg, done = c.feed("DeleteInput", ctx)
check(done is False and c.opt["DeleteInput"] is False and c.prompt == PROMPT_NO,
      f"a second click toggles back to No and stays on the question ({msg!r})")
check(ctx.added == [] and input_present(ctx), "the second click also runs nothing")

print("DeleteInput=Yes / DeleteInput=No use the standard option grammar")
ctx = make_ctx()
c = fresh(ctx)
msg, done = c.feed("DeleteInput=Yes", ctx)
check(done is False and c.opt["DeleteInput"] is True and c.steps[1][0] == LABEL_YES,
      f"DeleteInput=Yes sets Yes without running ({msg!r})")
c.opt["DeleteInput"] = True
msg, done = c.feed("DeleteInput=No", ctx)
check(done is False and c.opt["DeleteInput"] is False and not ctx.added,
      f"DeleteInput=No sets No from Yes, without running ({msg!r})")
msg, done = c.feed("deleteinput=yes", ctx)
check(done is False and c.opt["DeleteInput"] is True,
      f"the option name is case-insensitive ({msg!r})")
check(ctx.added == [] and input_present(ctx), "option-grammar lines run nothing")

print("Enter runs with the CURRENT value")
ctx = make_ctx()
c = fresh(ctx)
c.feed("DeleteInput", ctx)
msg, done = c.feed("", ctx)
check(done is True and len(ctx.added) == 1 and not input_present(ctx) and "inputs deleted" in msg,
      f"click to Yes, then Enter: runs and deletes the input ({msg!r})")

ctx = make_ctx()
c = fresh(ctx)
msg, done = c.feed("", ctx)
check(done is True and len(ctx.added) == 1 and input_present(ctx) and "inputs kept" in msg,
      f"no click, Enter: runs and keeps the input, the measured default ({msg!r})")

ctx = make_ctx()
c = fresh(ctx)
c.feed("DeleteInput", ctx)
c.feed("DeleteInput", ctx)
msg, done = c.feed("", ctx)
check(done is True and input_present(ctx) and "inputs kept" in msg,
      f"click twice back to No, then Enter: keeps the input ({msg!r})")

ctx = make_ctx()
c = fresh(ctx, opt=True)
msg, done = c.feed("", ctx)
check(done is True and not input_present(ctx) and "inputs deleted" in msg,
      f"an initial Yes and Enter: deletes, it does not reset to No ({msg!r})")

print("typed yes/no still confirm directly")
for text, deleted in (("yes", True), ("Yes", True), ("y", True), ("no", False),
                      ("NO", False), ("n", False)):
    ctx = make_ctx()
    c = fresh(ctx)
    msg, done = c.feed(text, ctx)
    check(done is True and len(ctx.added) == 1 and (not input_present(ctx)) == deleted,
          f"typed {text!r} runs at once, deleting={deleted} ({msg!r})")

ctx = make_ctx()
c = fresh(ctx)
c.feed("DeleteInput=Yes", ctx)
msg, done = c.feed("yes", ctx)
check(done is True and not input_present(ctx),
      f"Yes typed after a click confirms it ({msg!r})")

print("invalid answers re-ask and change nothing")
ctx = make_ctx()
c = fresh(ctx)
msg, done = c.feed("maybe", ctx)
check(done is False and msg == "Please answer No or Yes" and c.opt["DeleteInput"] is False
      and ctx.added == [] and input_present(ctx), f"a non-answer re-asks ({msg!r})")
msg, done = c.feed("DeleteInput=maybe", ctx)
check(done is False and c.opt["DeleteInput"] is False and ctx.added == [] and input_present(ctx)
      and "Yes or No" in (msg or ""), f"DeleteInput=maybe is refused by name ({msg!r})")
c.feed("DeleteInput", ctx)
msg, done = c.feed("maybe", ctx)
check(done is False and c.opt["DeleteInput"] is True and ctx.added == [],
      "a bad word after a click keeps the clicked state")

print("one undo record per run; toggles alone record nothing")
ctx = make_ctx()
c = fresh(ctx)
c.feed("DeleteInput", ctx)
c.feed("DeleteInput", ctx)
c.feed("maybe", ctx)
check(ctx.kept == [], f"toggles and refusals leave no undo record ({ctx.kept})")
c.feed("DeleteInput", ctx)
c.feed("", ctx)
check(ctx.kept == ["ProjectToCPlane"], f"a click then Enter keeps exactly one record ({ctx.kept})")

print("the projection is exact analytic geometry")
ctx = make_ctx()
c = fresh(ctx)
c.feed("DeleteInput", ctx)
c.feed("", ctx)
geom = ctx.added[0][0] if ctx.added else None
check(isinstance(geom, r3.Curve) and not isinstance(geom, r3.Mesh),
      f"the projected curve is a NURBS/line curve, not a mesh ({type(geom).__name__})")
if isinstance(geom, r3.Curve):
    ends = (geom.PointAtStart, geom.PointAtEnd)
    check(all(abs(p.Z) < 1e-9 for p in ends), "its ends lie in the Top CPlane (z = 0)")


# --- #196: Project OutputLayer=Current vs Input two-layer regression ----------
def layer_index_by_name(ctx, name):
    for obj in ctx.model.file.Objects:
        if (obj.Attributes.Name or "").lower() == name.lower():
            return int(obj.Attributes.LayerIndex)
    return None


def make_two_layer_ctx(geom=None, name="CurveA"):
    ctx = FakeCtx(cplane.WORLD_TOP)
    layer_current = ctx.model.add_layer("CurrentTarget")
    layer_input = ctx.model.add_layer("InputSource")
    ctx.model.set_current_layer(layer_current)
    if geom is None:
        geom = bridge.make_line((1, 2, 5), (4, 6, 8))
    ctx.add_input(geom, name, layer_index=layer_input)
    return ctx, layer_current, layer_input


print("Project OutputLayer: two distinct layers (Current vs Input)")
ctx, layer_current, layer_input = make_two_layer_ctx()
check(layer_current == 1 and layer_input == 2 and layer_current != layer_input,
      "fixture uses two distinct non-zero layers (current=1, input=2)")
p = type(commands.COMMANDS["project"])()
msg, done = p.begin(ctx)
check(done is True and len(ctx.added) == 1,
      f"preselected Project executes with default OutputLayer=Current ({msg!r})")
if ctx.added:
    out_geom, _base, recorded_layer, display = ctx.added[0]
    doc_layer = layer_index_by_name(ctx, display)
    check(recorded_layer == layer_current and doc_layer == layer_current,
          f"OutputLayer=Current places output on current layer {layer_current} "
          f"(got recorded={recorded_layer}, doc={doc_layer})")
    check(layer_index_by_name(ctx, "CurveA") == layer_input,
          "input object stays on input layer when DeleteInput=No")
    check(isinstance(out_geom, r3.Curve) and not isinstance(out_geom, r3.Mesh)
          and abs(out_geom.PointAtStart.Z) < 1e-9 and abs(out_geom.PointAtEnd.Z) < 1e-9,
          "projected curve stays exact analytic curve on Top CPlane")
check(ctx.kept == ["Project"], f"Project records one undo step ({ctx.kept})")

ctx, layer_current, layer_input = make_two_layer_ctx()
ctx._selected = []  # drive interactively so OutputLayer=Input is set before object
p = type(commands.COMMANDS["project"])()
p.begin(ctx)
msg, done = p.feed("OutputLayer=Input", ctx)
check(done is False and p.opt["OutputLayer"] == "Input" and msg == "OutputLayer=Input",
      f"OutputLayer=Input is accepted at the prompt ({msg!r})")
check(ctx.kept == [] and ctx.added == [],
      "setting OutputLayer=Input does not execute or record undo")
msg, done = p.feed("CurveA", ctx)
check(done is True and len(ctx.added) == 1,
      f"OutputLayer=Input projects CurveA ({msg!r})")
if ctx.added:
    _g, _b, recorded_layer, display = ctx.added[0]
    doc_layer = layer_index_by_name(ctx, display)
    check(recorded_layer == layer_input and doc_layer == layer_input,
          f"OutputLayer=Input places output on input layer {layer_input} "
          f"(got recorded={recorded_layer}, doc={doc_layer})")
check(ctx.kept == ["Project"], f"interactive Project records one undo step ({ctx.kept})")

print("Project OutputLayer: bare option prompt accepts Input and Current")
ctx, layer_current, layer_input = make_two_layer_ctx()
ctx._selected = []
p = type(commands.COMMANDS["project"])()
p.begin(ctx)
msg, done = p.feed("OutputLayer", ctx)
check(done is False and p.pending_option is not None
      and "Current" in p.prompt and "Input" in p.prompt,
      f"bare OutputLayer prompts for value ({p.prompt!r})")
msg, done = p.feed("Input", ctx)
check(done is False and p.opt["OutputLayer"] == "Input" and msg == "OutputLayer=Input",
      f"answering Input sets OutputLayer=Input ({msg!r})")
msg, done = p.feed("OutputLayer", ctx)
msg, done = p.feed("Current", ctx)
check(done is False and p.opt["OutputLayer"] == "Current" and msg == "OutputLayer=Current",
      f"answering Current restores OutputLayer=Current ({msg!r})")

print("Project OutputLayer: preserves DeleteInput and one Undo across both modes")
for mode, want_layer_fn in (
    ("Current", lambda cur, inp: cur),
    ("Input", lambda cur, inp: inp),
):
    ctx, layer_current, layer_input = make_two_layer_ctx()
    p = type(commands.COMMANDS["project"])()
    p.opt["OutputLayer"] = mode
    p.opt["DeleteInput"] = True
    msg, done = p.begin(ctx)
    want = want_layer_fn(layer_current, layer_input)
    doc_layer = layer_index_by_name(ctx, ctx.added[0][3]) if ctx.added else None
    check(done is True and len(ctx.added) == 1
          and layer_index_by_name(ctx, "CurveA") is None
          and ctx.added[0][2] == want and doc_layer == want
          and ctx.kept == ["Project"],
          f"OutputLayer={mode} + DeleteInput=Yes deletes input, writes layer {want}, "
          f"records 1 undo ({msg!r})")

print("Project OutputLayer: point geometry obeys Current vs Input")
for mode, want_layer_fn in (
    ("Current", lambda cur, inp: cur),
    ("Input", lambda cur, inp: inp),
):
    ctx, layer_current, layer_input = make_two_layer_ctx(
        bridge.make_point((3.0, -4.0, 9.0)), name="PtA")
    p = type(commands.COMMANDS["project"])()
    p.opt["OutputLayer"] = mode
    msg, done = p.begin(ctx)
    want = want_layer_fn(layer_current, layer_input)
    pt = ctx.added[0][0] if ctx.added else None
    doc_layer = layer_index_by_name(ctx, ctx.added[0][3]) if ctx.added else None
    check(done is True and isinstance(pt, r3.Point)
          and abs(pt.Location.X - 3.0) < 1e-9
          and abs(pt.Location.Y - (-4.0)) < 1e-9
          and abs(pt.Location.Z) < 1e-9
          and doc_layer == want,
          f"Point with OutputLayer={mode} lands on layer {want} at (3,-4,0)")

print("Project OutputLayer: TargetObject without Loose, View without camera, and Loose step handling")
for opt_line, needle in (
    ("OutputLayer=TargetObject", "TargetObject"),
    ("Direction=View", "viewport camera"),
):
    ctx, _cur, layer_input = make_two_layer_ctx()
    ctx._selected = []
    p = type(commands.COMMANDS["project"])()
    p.begin(ctx)
    msg_opt, done_opt = p.feed(opt_line, ctx)
    check(done_opt is False and "not implemented yet" not in (msg_opt or ""),
          f"{opt_line} is accepted at on_option_set ({msg_opt!r})")
    msg_run, done_run = p.feed("CurveA", ctx)
    check(done_run is True and needle in (msg_run or "")
          and ctx.added == [] and layer_index_by_name(ctx, "CurveA") == layer_input
          and ctx.kept == [],
          f"{opt_line} refuses cleanly without target/camera, keeps input, and keeps no undo ({msg_run!r})")

ctx, _cur, layer_input = make_two_layer_ctx()
ctx._selected = []
p = type(commands.COMMANDS["project"])()
p.begin(ctx)
msg_loose, done_loose = p.feed("Loose=Yes", ctx)
check(done_loose is False and "not implemented yet" not in (msg_loose or "")
      and len(p.steps) == 2,
      f"Loose=Yes is accepted and adds target surface step ({msg_loose!r})")
msg_step1, done_step1 = p.feed("CurveA", ctx)
check(done_step1 is False and "Target surface:" in p.prompt
      and ctx.added == [] and ctx.kept == [],
      f"Loose=Yes prompts for Target surface after CurveA ({p.prompt!r})")

ctx, _cur, layer_input = make_two_layer_ctx(
    bridge.make_line((1, 2, 0), (1, 2, 5)), name="VerticalLine")
p = type(commands.COMMANDS["project"])()
p.opt["OutputLayer"] = "Input"
p.opt["DeleteInput"] = True
msg, done = p.begin(ctx)
check(done is True and "perpendicular" in msg
      and ctx.added == [] and layer_index_by_name(ctx, "VerticalLine") == layer_input
      and ctx.kept == [],
      f"perpendicular refusal preserves input and records no undo ({msg!r})")

print("native_metadata.resolve_project_output_layer: direct Rust contract")
check(native_metadata.resolve_project_output_layer("Current", 2) is None,
      "native resolve_project_output_layer('Current', 2) -> None")
check(native_metadata.resolve_project_output_layer("Input", 2) == 2,
      "native resolve_project_output_layer('Input', 2) -> 2")
try:
    native_metadata.resolve_project_output_layer("TargetObject", 2)
except ValueError as exc:
    check("TargetObject" in str(exc) and "not implemented yet" in str(exc),
          f"native refuses TargetObject explicitly ({exc})")
else:
    check(False, "native TargetObject unexpectedly succeeded")

saved_core = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = "/nonexistent/missing_narwhal_pure_core.so"
    native_metadata._load_project_output_layer.cache_clear()
    try:
        native_metadata.resolve_project_output_layer("Current", 2)
    except RuntimeError as exc:
        check("narwhal_pure_core_project_output_layer" in str(exc),
              f"missing native library raises RuntimeError without fallback ({exc})")
    else:
        check(False, "missing native library unexpectedly succeeded")
finally:
    if saved_core is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_core
    native_metadata._load_project_output_layer.cache_clear()

# Host glue is exercised against real SDK geometry and the Rust-owned Undo timeline.
class TransactionCtx(FakeCtx):
    def __init__(self):
        super().__init__(cplane.CPlane())
        self.undo = commands.undo.UndoStack()
        self.counters = {"Projection": 7}
        self.scene_names = set()
        self.fault = None

    def add_input(self, geom, name, layer_index=0):
        result = super().add_input(geom, name, layer_index)
        self.scene_names.add(name)
        return result

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, label=None):
        self.undo.capture(self.model.snapshot())

    def object_by_name(self, name):
        return types.SimpleNamespace(name=name) if name in self.scene_names else None

    def rebuild_display(self):
        self.scene_names = {o.Attributes.Name for o in self.model.file.Objects}

    def add_geometry(self, geom, base_name, layer_index=None):
        if self.fault == "before_insert":
            raise RuntimeError("injected before insertion")
        self.counters[base_name] += 1
        result = super().add_geometry(geom, base_name, layer_index)
        self.scene_names.add(result[1])
        if self.fault == "after_insert":
            raise RuntimeError("injected after insertion")
        return result


def exact_curve_record(curve):
    # SDK archive user-data copy counters change on Duplicate/restore. Compare
    # exact analytic data and user strings, not that incidental archive counter.
    nc = curve.ToNurbsCurve()
    return (type(curve).__name__, nc.Degree, nc.IsRational, nc.Dimension,
            (nc.Domain.T0, nc.Domain.T1), tuple(nc.Knots),
            tuple((p.X, p.Y, p.Z, p.W) for p in nc.Points),
            tuple(tuple(row) for row in (curve.GetUserStrings() or [])))


def transaction_fixture():
    ctx = TransactionCtx()
    source = "Actual source, not its display prefix"
    curve = r3.NurbsCurve.Create(False, 3, [
        r3.Point3d(1, 2, 9), r3.Point3d(2, 8, 12),
        r3.Point3d(4, -3, 7), r3.Point3d(5, 7, 11)])
    curve.SetUserString("Part", "source metadata")
    ctx.add_input(curve, source)
    oid = ctx.model.object_id_by_name(source)
    return ctx, source, oid, exact_curve_record(ctx.geom_by_name(source))


from unittest.mock import patch
for fault in ("before_insert", "after_insert", "after_scene_delete", "after_document_delete"):
    for scope in ("direct", "recorded", "caller"):
        ctx, source, oid, encoded = transaction_fixture()
        cmd = commands.ProjectCmd()
        cmd.args = [source]
        cmd.opt["DeleteInput"] = True
        ctx.fault = fault
        real_remove = ctx.model.remove_object

        def remove_scene(obj):
            ctx.scene_names.remove(obj.name)
            if fault == "after_scene_delete":
                raise RuntimeError("injected after scene deletion")

        def remove_document(object_id):
            result = real_remove(object_id)
            if fault == "after_document_delete":
                raise RuntimeError("injected after document deletion")
            return result

        if scope == "caller":
            ctx.begin_undo("Caller")
            ctx.note_change()
            prior = ctx.undo._open.before
            ctx.add_input(bridge.make_point((13, 17, 19)), "Caller-owned object")
        else:
            prior = None
        expected_names = set(ctx.scene_names)
        raised = False
        with patch.object(commands, "_remove_object_from_scene", remove_scene), patch.object(ctx.model, "remove_object", remove_document):
            try:
                if scope == "recorded":
                    cmd._recorded(ctx, lambda: cmd.execute(ctx))
                else:
                    cmd.execute(ctx)
            except RuntimeError:
                raised = True
        restored = ctx.model.file.Objects.FindId(oid)
        check(raised and restored is not None and restored.Attributes.Name == source
              and exact_curve_record(restored.Geometry) == encoded
              and ctx.model.object_count() == len(expected_names)
              and ctx.scene_names == expected_names and ctx.counters == {"Projection": 7},
              f"Project {scope} rollback preserves exact source UUID/name/geometry and scene after {fault}")
        check((ctx.undo.recording and ctx.undo._open.before is prior) if scope == "caller"
              else (not ctx.undo.recording and not ctx.undo.can_undo),
              f"Project {scope} failure preserves the Undo scope after {fault}")
        if scope == "caller":
            ctx.end_undo()
            record = ctx.undo.undo(ctx.model.snapshot())
            check(record.name == "Caller",
                  "failed Project does not abandon a caller-owned captured record")
            ctx.model.restore(record.before)
            check(ctx.model.object_count() == 1
                  and ctx.model.object_id_by_name("Caller-owned object") is None
                  and exact_curve_record(ctx.model.file.Objects.FindId(oid).Geometry) == encoded,
                  "caller Undo still reverses its earlier edit after failed Project")

for scope in ("direct", "recorded", "caller"):
    ctx, source, oid, encoded = transaction_fixture()
    cmd = commands.ProjectCmd()
    cmd.args = [source]
    cmd.opt["DeleteInput"] = True
    if scope == "caller":
        ctx.begin_undo("Caller")
    with patch.object(commands, "_remove_object_from_scene", lambda obj: ctx.scene_names.remove(obj.name)):
        if scope == "recorded":
            cmd._recorded(ctx, lambda: cmd.execute(ctx))
        else:
            cmd.execute(ctx)
    if scope == "caller":
        check(ctx.undo.recording, "successful Project retains caller Undo scope")
        ctx.end_undo()
    rec = ctx.undo.undo(ctx.model.snapshot())
    check(rec is not None and rec.name == ("Caller" if scope == "caller" else "Project"),
          f"successful Project {scope} records one native Undo step")
    if rec is not None:
        ctx.model.restore(rec.before)
        restored = ctx.model.file.Objects.FindId(oid)
        check(restored is not None and restored.Attributes.Name == source
              and exact_curve_record(restored.Geometry) == encoded and ctx.model.object_count() == 1
              and not ctx.undo.can_undo,
              f"Project {scope} Undo restores the exact named source in one step")
        redo = ctx.undo.redo(ctx.model.snapshot())
        ctx.model.restore(redo.after)
        check(ctx.model.file.Objects.FindId(oid) is None and ctx.model.object_count() == 1,
              f"Project {scope} Redo restores output and deletion together")

print()
print("=" * 60)
if failures:
    print(f"FAILED {len(failures)} of {checks} checks:")
    for label in failures:
        print("  -", label)
    sys.exit(1)
print(f"PROJECT-TO-CPLANE DELETE TESTS PASSED ({checks} checks)")
