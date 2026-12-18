"""Create, rename, delete, and activate document layers.

``Layer`` plus a name creates a uniquely named layer. ``Rename`` accepts
``OldName->NewName``, while ``Current`` activates a named layer. ``Delete`` refuses the
last layer, the current layer, and any layer that still contains objects. Layer operations
are undoable because document snapshots include the layer table.

An omitted new-layer name uses the next available ``Layer NN`` name. New layers start with
a black display colour. The model's layer deletion route uses a write/read round trip to
work around rhino3dm's in-memory layer-table limitations.
"""
from __future__ import annotations

from . import commands
from . import options as opts

TEXT = commands.TEXT


def _app():
    from .state import app_state

    return app_state


def _names(model):
    return [i["name"] for i in model.layers()]


def new_layer(name=None):
    """Create a layer (a unique name), refresh the panel. Returns ``(ok, message)``."""
    app = _app()
    model = app.model
    names = {n.casefold() for n in _names(model)}
    if not name:
        k = 1
        while f"Layer {k:02d}".casefold() in names:
            k += 1
        name = f"Layer {k:02d}"
    if name.casefold() in names:
        return False, f"a layer named {name!r} already exists (names must be unique)"
    app.ctx.note_change("Layer")
    idx = model.add_layer(name, (0, 0, 0))
    app._rebuild_layers()
    return True, f"Created layer {name!r} (index {idx})"


def rename_layer(old, new):
    app = _app()
    model = app.model
    infos = {i["name"].casefold(): i for i in model.layers()}
    info = infos.get((old or "").strip().casefold())
    new = (new or "").strip()
    if info is None:
        return False, f"there is no layer named {old!r}"
    if not new:
        return False, "the new name is empty"
    if new.casefold() in infos and new.casefold() != old.strip().casefold():
        return False, f"a layer named {new!r} already exists (names must be unique)"
    app.ctx.note_change("Layer")
    model.file.Layers[info["index"]].Name = new
    app._rebuild_layers()
    return True, f"Renamed layer {info['name']!r} to {new!r}"


def delete_layer(name):
    app = _app()
    info = {i["name"].casefold(): i for i in app.model.layers()}.get(
        (name or "").strip().casefold())
    if info is None:
        return False, f"there is no layer named {name!r}"
    app.ctx.note_change("Layer")
    ok, msg = app.model.delete_layer(info["index"])
    app._rebuild_layers()
    try:
        app.ctx.rebuild_display()
    except Exception:  # noqa: BLE001 -- headless
        pass
    return ok, msg


class LayerCmd(commands.Command):
    name = "Layer"
    description = ("Create a layer (type a name, or Enter for the next 'Layer NN'); "
                   "Rename OldName->NewName; Current <name>.")
    steps = [("Name of the new layer (Enter for the next free name):", TEXT)]
    options = (
        opts.Option("Rename", opts.VALUE, value_kind="text",
                    help="OldName->NewName"),
        opts.Option("Current", opts.VALUE, value_kind="text",
                    help="Make this layer the current one."),
        opts.Option("Delete", opts.VALUE, value_kind="text",
                    help="Delete this layer (not the current one, nor one with "
                         "objects on it)."),
    )

    def _enter_default(self, ctx):
        return ""

    def on_option_set(self, option, value, ctx):
        app = _app()
        if option.name == "Rename":
            old, sep, new = str(value).partition("->")
            if not sep:
                return "Rename: type OldName->NewName", True
            return rename_layer(old, new)[1], True
        if option.name == "Delete":
            return delete_layer(str(value))[1], True
        if option.name == "Current":
            node = app.layers.find(str(value).strip())
            if node is None:
                return f"there is no layer named {value!r}", True
            app.ctx.note_change("Layer")    # the current layer is part of Undo
            app.set_current_layer(node)
            return f"{node.name} is the current layer", True
        return None

    def execute(self, ctx):
        return new_layer((self.args[0] or "").strip() or None)[1], True


def _retint(ob_name, layer_index):
    """Give a display object its NEW layer's material -- the same `narwhal_layer_<i>`
    material `_make_display_object` assigns (and ui.py keeps in its layer colour)."""
    try:
        import bpy
    except ImportError:
        return
    ob = bpy.data.objects.get(ob_name)
    if ob is None or ob.data is None or not hasattr(ob.data, "materials") \
            or ob.get("narwhal_picture"):
        return
    app = _app()
    layers = app.model.layers()
    if not (0 <= layer_index < len(layers)):
        return
    mat = bpy.data.materials.get(f"narwhal_layer_{layer_index}")
    if mat is None:
        r, g, b = (c / 255.0 for c in layers[layer_index]["color"][:3])
        mat = bpy.data.materials.new(f"narwhal_layer_{layer_index}")
        mat.use_nodes = True
        bsdf = mat.node_tree.nodes.get("Principled BSDF")
        if bsdf:
            bsdf.inputs["Base Color"].default_value = (r, g, b, 1.0)
    ob.data.materials.clear()
    ob.data.materials.append(mat)


def change_object_layer(names, layer_name):
    """Move the named objects onto `layer_name`. Returns ``(ok, message)``.

    The operation updates selected objects to the requested layer and is undoable because
    document snapshots include every object's attributes.
    """
    app = _app()
    info = {i["name"].casefold(): i for i in app.model.layers()}.get(
        (layer_name or "").strip().casefold())
    if info is None:
        return False, f"there is no layer named {layer_name!r}"
    wanted = {(n or "").casefold() for n in names if n}
    if not wanted:
        return False, "ChangeLayer: no objects selected"
    idx = int(info["index"])
    app.ctx.note_change("ChangeLayer")
    moved = []
    for fobj in app.model.file.Objects:
        name = fobj.Attributes.Name or ""
        if name.casefold() in wanted:
            fobj.Attributes.LayerIndex = idx
            moved.append(name)
            _retint(name, idx)
    if not moved:
        return False, "ChangeLayer: none of those objects is in the document"
    try:
        from . import ui
        ui.apply_layer_state()
        ui._tag_redraw_viewports()
    except Exception:  # noqa: BLE001 -- headless
        pass
    return True, (f"{len(moved)} object(s) changed to layer {info['name']!r}: "
                  f"{', '.join(sorted(moved))}")


class ChangeLayerCmd(commands.Command):
    """Move selected objects to a typed layer or a layer chosen from the panel menu."""
    name = "ChangeLayer"
    description = "Move the selected objects to another layer."
    steps = [("Select objects to change layer:", commands.OBJECTS_MULTI),
             ("Layer for objects:", TEXT)]
    preselect_names = 1
    cancel_on_empty_set = True

    #: set by the Layers panel's "Change Object Layer" (the layer is the row clicked, so
    #: only the objects are asked for)
    preset_layer = None

    def execute(self, ctx):
        names = self.args[0] if self.args else []
        if isinstance(names, str):
            names = [names]
        layer = self.preset_layer or (self.args[1] if len(self.args) > 1 else None)
        return change_object_layer(list(names), layer)[1], True


def run_layer_plan(cmd, ctx, chosen=(), picked=None, answers=(), options=0):
    """Gather the layer table and object rows, let Rust decide (`native_command.layer_plan`)
    and apply the plan. Host glue only: Rust cannot reach the rhino3dm document or the
    exact copy path. Nothing is written (and no Undo recorded) unless the plan changes.
    Returns ``(report, head)``; head ``retry`` means Rust asks for the last answer again."""
    from . import native_command
    file, mode = ctx.model.file, commands.r3.ObjectMode
    ids = {str(file.Layers[i].Id): i for i in range(len(file.Layers))}
    layers = [(L.Name or "", ids.get(str(L.ParentLayerId), -1), bool(L.Visible) + 2 * bool(L.Locked))
              for L in (file.Layers[i] for i in range(len(file.Layers)))]
    rows = [f for f in file.Objects if f.Attributes.Name]
    chosen, picked = {n.casefold() for n in chosen}, (picked or "").casefold()
    objects = [(int(f.Attributes.LayerIndex),
                (f.Attributes.Mode == mode.Hidden) + 2 * (f.Attributes.Mode == mode.Locked),
                (f.Attributes.Name.casefold() in chosen) + 2 * (f.Attributes.Name.casefold() == picked))
               for f in rows]
    head, records = native_command.layer_plan(cmd.op, options, ctx.model.current_layer_index,
                                            layers, objects, answers)
    ok = head == "ok"
    if ok and any(r[0] in "NMCVK" for r in records):
        ctx.note_change(cmd.name)       # the current layer is part of the Undo snapshot
        new = None
        for kind, *rest in records:
            layer = (new if rest[-1] == "-1" else int(rest[-1])) if kind in "MCK" else None
            if kind == "N":
                source = int(rest[0])
                new = ctx.model.add_layer(rest[1], tuple(file.Layers[source].Color) if source >= 0 else (0, 0, 0))
                if source >= 0:
                    src, dst = file.Layers[source], file.Layers[new]
                    for field in ("Visible", "Locked", "PlotColor", "PlotWeight", "LinetypeIndex",
                                  "ParentLayerId"):
                        setattr(dst, field, getattr(src, field))
            elif kind in "MC":
                name = rows[int(rest[0])].Attributes.Name
                if kind == "C":  # the exact copy path: masters and recipes are duplicated
                    name = commands._duplicate_with_transform(ctx, name, commands.r3.Transform.Identity(),
                                                              cmd.name)
                fobj = file.Objects.FindId(ctx.model.object_id_by_name(name)) if name else None
                if fobj is not None:
                    fobj.Attributes.LayerIndex = layer
                    _retint(name, layer)
            elif kind == "V":
                ctx.model.set_layer_visible(int(rest[0]), rest[1] == "1")
            elif kind == "K":
                ctx.model.set_current_layer(layer)
        _refresh_layers()
    selected = [rows[int(r[1])].Attributes.Name for r in records if r[0] == "S"]
    if ok and selected:
        ctx.select_by_names(selected)
    return records[-1][1], head


def _refresh_layers():
    try:
        _app()._rebuild_layers()
        from . import ui
        ui.apply_layer_state()
        ui._tag_redraw_viewports()
    except Exception:  # noqa: BLE001 -- headless
        pass


class _NativeLayerCmd(commands.Command):
    """A layer command decided by native/command_core/src/layer_commands.rs."""
    op = 0
    preselect_names = 1
    cancel_on_empty_set = True

    def inputs(self):
        """`run_layer_plan` keywords from the answers (default: the selected set)."""
        return {"chosen": self.args[0] if self.args else ()}

    def execute(self, ctx):
        report, head = run_layer_plan(self, ctx, **self.inputs())
        if head == "retry":             # a correctable last answer: ask it again
            self.args.pop()
            self.step_index -= 1
            return report, False
        return report, True


class ChangeToCurrentLayerCmd(_NativeLayerCmd):
    name, op = "ChangeToCurrentLayer", 1
    description = "Move the selected objects onto the current layer."
    steps = [("Select objects to change to the current layer:", commands.OBJECTS_MULTI)]


class SetLayerToObjectCmd(_NativeLayerCmd):
    name, op = "SetLayerToObject", 4
    description = "Make the layer of a picked object the current layer."
    steps = [("Select object on the layer to make current:", commands.OBJECTS)]

    def inputs(self):
        return {"picked": self.args[0]}


class OneLayerOffCmd(SetLayerToObjectCmd):
    name, op = "OneLayerOff", 6
    description = "Turn off the layer of a picked object."
    steps = [("Select object on the layer to turn off:", commands.OBJECTS)]


class MatchLayerCmd(_NativeLayerCmd):
    name, op = "MatchLayer", 3
    description = "Move the selected objects onto the layer of another object you pick."
    steps = [("Select objects to change layer:", commands.OBJECTS_MULTI),
             ("Select object on the target layer:", commands.OBJECTS)]

    def inputs(self):
        return {"chosen": self.args[0], "picked": self.args[1]}


class SelLayerNumberCmd(_NativeLayerCmd):
    name, op = "SelLayerNumber", 8
    description = "Select the objects on a layer by its layer table number (the first is 0)."
    steps = [("Layer number:", TEXT)]
    preselect_names, records_undo = 0, False     # selection is not a document change

    def inputs(self):
        return {"answers": [self.args[0]]}


class _LayerByNameOrObject(_NativeLayerCmd):
    """The layer is typed at the last step, or named by an object through the pick option:
    ``Select=<name or id>`` names it at once (Enter then runs the command); a bare ``Select``
    turns the last prompt into an object pick, answered by a viewport click, the selection
    or a typed name, which runs the command."""
    pick_option = "Select"
    pick_prompt = "Select object on the layer:"
    _picked = None

    def begin(self, ctx):
        self._picked = None
        self.steps = type(self).steps          # undo an earlier run's pick prompt
        return super().begin(ctx)

    def _apply_option(self, m, ctx):
        if m.status == opts.NEEDS_VALUE and m.option.name == self.pick_option:
            self._picked = None
            self.steps = [*type(self).steps[:-1], (self.pick_prompt, commands.OBJECTS)]
            return f"{self.name}: pick an object on the layer", False
        return super()._apply_option(m, ctx)

    def on_option_set(self, option, value, ctx):
        if option.name != self.pick_option:
            return None
        self._picked = str(value).strip()
        return f"{self.name}: the layer of {self._picked} (press Enter)", False

    def _enter_default(self, ctx):
        return "" if self._picked else None

    def inputs(self):
        last = self.args[-1]
        picking = self.steps[-1][1] == commands.OBJECTS
        return {"chosen": self.args[0] if len(self.args) > 1 else (),
                "picked": last if picking else self._picked,
                "answers": [last] if last and not picking else [], "options": self.option_bits()}

    def option_bits(self):
        return 0


class OneLayerOnCmd(_LayerByNameOrObject):
    name, op = "OneLayerOn", 5
    description = "Turn one layer on and every other layer off; it becomes the current layer."
    steps = [("Layer to keep on:", TEXT)]
    preselect_names = 0
    pick_prompt = "Select object on the layer to keep on:"
    options = (opts.Option("Select", opts.VALUE, value_kind="text",
                           help="Pick an object (or name one); its layer is the one kept on."),)


class CopyToLayerCmd(_LayerByNameOrObject):
    name, op, pick_option = "CopyToLayer", 2, "SelectObject"
    pick_prompt = "Select object on the target layer:"
    description = "Copy the selected objects onto another layer, leaving the originals in place."
    steps = [("Select objects to copy to layer:", commands.OBJECTS_MULTI),
             ("Layer to copy objects to:", TEXT)]
    preselect_names = 1
    options = (opts.Option("SetCurrent", opts.TOGGLE, default=False,
                           help="Make the target layer current."),
               opts.Option("NewLayer", opts.TOGGLE, default=False,
                           help="The typed name is a new layer to create."),
               opts.Option("SelectObject", opts.VALUE, value_kind="text",
                           help="Pick an object (or name one); its layer is the target."))

    def option_bits(self):
        return bool(self.opt.get("SetCurrent")) + 2 * bool(self.opt.get("NewLayer"))


class DupLayerCmd(_NativeLayerCmd):
    name, op = "DupLayer", 7
    description = "Duplicate a layer with its settings and a copy of every object on it."
    steps = [("Layer to duplicate:", TEXT), ("Name of the new layer (Enter for the next free name):", TEXT)]
    preselect_names = 0
    options = (opts.Option("SetCurrent", opts.TOGGLE, default=False,
                           help="Make the new layer current."),)

    def _enter_default(self, ctx):
        return "" if len(self.args) == 1 else None

    def inputs(self):
        return {"answers": self.args[:2], "options": int(bool(self.opt.get("SetCurrent")))}


PROVIDED = (LayerCmd, ChangeLayerCmd, ChangeToCurrentLayerCmd, SetLayerToObjectCmd, OneLayerOffCmd,
            MatchLayerCmd, SelLayerNumberCmd, OneLayerOnCmd, CopyToLayerCmd, DupLayerCmd)
for _cls in PROVIDED:
    _inst = _cls()
    commands.COMMANDS[_inst.name.lower()] = _inst
