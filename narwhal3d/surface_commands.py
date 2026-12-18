"""Surface-creation commands that live outside ``commands.py``.

Same pattern as ``solid_commands``: every command here registers itself in
``commands.COMMANDS`` when this module is imported. All geometry comes from exact
``bridge`` producers; nothing here tessellates.
"""
import math

from . import bridge, commands
from . import options as opts
from .commands import DISTANCE, OBJECTS_MULTI, POINT, Command


class SrfPtCmd(Command):
    """`SrfPt` -- the command behavior: "Pick the first corner ... Pick the fourth
    corner. Or press Enter to create a triangular surface." Exact: four corners give
    the bilinear NURBS patch through them, three give the planar triangle
    (`bridge.make_srf_pt`)."""
    name = "SrfPt"
    description = "Create a surface from 3 or 4 corner points."
    steps = [("First corner of surface:", POINT), ("Second corner of surface:", POINT),
             ("Third corner of surface:", POINT),
             # MEASURED (research_preview_14 P56): the fourth prompt reads only "Fourth
             # corner of surface" -- Enter there still makes the triangle.
             ("Fourth corner of surface:", POINT)]

    def _feed(self, text, ctx):
        if self.step_index == 3 and not (text or "").strip():
            return self.execute(ctx)
        return super()._feed(text, ctx)

    def execute(self, ctx):
        try:
            geom = bridge.make_srf_pt(self.args[:4])
        except ValueError as e:
            return f"SrfPt: {e}. Nothing was created.", True
        _, display = ctx.add_geometry(geom, "Surface")
        corners = "triangular" if len(self.args) == 3 else "four-corner"
        return f"Created {display} ({corners} surface)", True


def _count_option(name, default, what):
    return opts.Option(name, opts.VALUE, default=default, value_kind="number",
                       help=f"The {what} of the cage in the {name[0]} direction.")


# Step kinds of the CageEdit stages after the captives (answered by Enter or an option).
_CONTROL, _COORDS, _PARAMS, _REGION = ("cage_control", "cage_coordinates",
                                       "cage_parameters", "cage_region")
_CAGE_KINDS = (_CONTROL, _COORDS, _PARAMS, _REGION)


class CageEditCmd(Command):
    """`CageEdit` -- the command behavior: "Select the captive objects (objects to
    edit). Select or create a control object ... Edit the cage points of the control
    objects."

    MEASURED prompt order (BoundingBox): captives -> ``Select control object`` ->
    ``Coordinate system <World> ( CPlane World 3Point )`` -> ``Cage parameters
    ( XPointCount=4 YPointCount=4 ZPointCount=4 XDegree=3 YDegree=3 ZDegree=3 )`` ->
    ``Region to edit <Global> ( Global Local Other )``. Each later prompt accepts Enter.

    What is offered here is only what is implemented. Line, Rectangle and Box controllers
    are picked (OURS: Line is a true 1D, Rectangle a true 2D control object, Box a 3D cage
    from two base corners and a signed height along the CPlane normal) and then go to the
    cage parameters; they have no region prompt, because outside their cage our route
    leaves control points unchanged, which is not the reference's Global region.
    NOT implemented (and so not offered): picking an existing object as the control,
    ObjectPlane, the 3Point coordinate system, U/V naming for planar captives, Region
    Local/Other, and the Deformation (Accurate/Fast), PreserveStructure and Rigid options.
    Our route moves control points, which is structure-preserving and Fast-like.

    OURS: the coordinate system, point counts and degrees are sticky across runs.
    Frame construction, affine detection and deformation are Rust (`pure_core::cage`);
    trimmed surfaces, polysurfaces and solids are deformed through OCCT: exactly (master
    and recipe kept) when the cage move is affine, otherwise by mapping the control
    points of their exact NURBS form (approx, labelled; never faceted). The stage machine
    stays in this host command because CageEdit has no native command_core session
    route yet; the decisions it feeds are made in Rust."""
    name = "CageEdit"
    description = ("Limited cage edit (BoundingBox, Line, Rectangle, Box) that moves the "
                   "captives' control points.")
    LIMITATION = ("Limited mode: structure-preserving only; "
                  "Global/Local influence and refitting are not implemented yet.")
    steps = [("Select captive objects:", OBJECTS_MULTI)]
    preselect_names = 1
    cancel_on_empty_set = True
    _CONTROLLER_STEPS = {
        "BoundingBox": (),
        "Line": (("Start of line:", POINT), ("End of line:", POINT)),
        "Rectangle": (("First corner of rectangle:", POINT),
                      ("Other corner of rectangle:", POINT)),
        "Box": (("First corner of base:", POINT),
                ("Other corner of base:", POINT),
                ("Height:", DISTANCE)),
    }
    _CONTROLLER_AXES = {
        "BoundingBox": ("X", "Y", "Z"),
        "Line": ("X",),
        "Rectangle": ("X", "Y"),
        "Box": ("X", "Y", "Z"),
    }
    _MODE_MESSAGES = {
        "BoundingBox": "CageEdit: the cage is the captives' bounding box",
        "Line": "CageEdit: Line controller -- pick the start and end of the line",
        "Rectangle": "CageEdit: Rectangle controller -- pick two opposite corners",
        "Box": ("CageEdit: Box controller -- pick two base corners and a height "
                "(control points outside the box remain unchanged)"),
    }
    _CONTROLLERS = ("BoundingBox", "Line", "Rectangle", "Box")
    options = (
        opts.Option("BoundingBox", opts.MODE,
                    help="Use the captives' bounding box as the cage (the default)."),
        opts.Option("Line", opts.MODE,
                    help="Draw a 1D line control object spanning two picked points."),
        opts.Option("Rectangle", opts.MODE,
                    help="Draw a 2D rectangle control object from two opposite corners."),
        opts.Option("Box", opts.MODE,
                    help="Draw a 3D box control cage from two base corners and a height."),
        opts.Option("CPlane", opts.MODE,
                    help="Align the bounding-box cage to the active construction plane."),
        opts.Option("World", opts.MODE,
                    help="Align the bounding-box cage to the world axes (the default)."),
        opts.Option("Global", opts.MODE,
                    help="Every control point inside the cage follows it (the default)."),
        _count_option("XPointCount", 4, "number of cage points"),
        _count_option("YPointCount", 4, "number of cage points"),
        _count_option("ZPointCount", 4, "number of cage points"),
        _count_option("XDegree", 3, "degree"),
        _count_option("YDegree", 3, "degree"),
        _count_option("ZDegree", 3, "degree"),
    )
    #: OURS: values that persist across runs (set when a cage is created).
    _sticky = {}

    @classmethod
    def reset_sticky(cls):
        cls._sticky.clear()

    def __init__(self):
        super().__init__()
        self._controller = "BoundingBox"
        self._coordinates = type(self)._sticky.get("coordinates", "World")
        for key, value in type(self)._sticky.items():
            if key in self.opt:
                self.opt[key] = value
        self._rebuild_steps(control_step=True)

    # -- stages -------------------------------------------------------------------
    def _kind(self):
        if self.step_index < len(self.steps):
            return self.steps[self.step_index][1]
        return None

    def _rebuild_steps(self, control_step):
        tail = [("Cage parameters:", _PARAMS)]
        if self._controller == "BoundingBox":
            tail = [(f"Coordinate system <{self._coordinates}>:", _COORDS), *tail,
                    ("Region to edit <Global>:", _REGION)]
        # OURS: a controller typed at the captive prompt is the choice, so the control
        # prompt is skipped.
        head = [type(self).steps[0], *((("Select control object:", _CONTROL),)
                                       if control_step else ())]
        self.steps = [*head, *self._CONTROLLER_STEPS[self._controller], *tail]
        self._sync_options()

    def _sync_options(self):
        """The options this controller can use at all; `_visible_options` then lists the
        ones that apply at the current prompt."""
        names = set(self._CONTROLLERS) | self._param_names()
        if self._controller == "BoundingBox":
            names |= {"CPlane", "World", "Global"}
        self.options = tuple(o for o in type(self).options if o.name in names)

    def _param_names(self):
        axes = self._CONTROLLER_AXES[self._controller]
        return {f"{a}PointCount" for a in axes} | {f"{a}Degree" for a in axes}

    def _visible_options(self):
        kind = self._kind()
        if kind == _COORDS:
            names = {"CPlane", "World"}
        elif kind == _PARAMS:
            names = self._param_names()
        elif kind == _REGION:
            names = {"Global"}
        elif kind in (OBJECTS_MULTI, _CONTROL):
            names = set(self._CONTROLLERS) | (self._param_names() if kind == OBJECTS_MULTI
                                              else set())
        else:
            names = set()
        return tuple(o for o in self.options if o.name in names)

    def _advance(self, value, ctx):
        self.args.append(value)
        self.step_index += 1
        if self.step_index >= len(self.steps):
            return self.execute(ctx)
        return None, False

    def _feed(self, text, ctx):
        kind = self._kind()
        stripped = (text or "").strip()
        if kind in _CAGE_KINDS and getattr(self, "pending_option", None) is None:
            visible = self._visible_options()
            if stripped and opts.match(stripped, visible, self.opt).status == opts.NONE:
                names = " ".join(o.name for o in visible)
                return f"CageEdit: choose one of: {names}, or press Enter", False
            if not stripped:
                default = {_CONTROL: "BoundingBox", _COORDS: self._coordinates,
                           _PARAMS: "", _REGION: "Global"}[kind]
                if kind == _CONTROL:
                    return self.on_mode("BoundingBox", ctx)
                return self._advance(default, ctx)
        return super()._feed(text, ctx)

    def on_mode(self, name, ctx):
        kind = self._kind()
        if name in self._CONTROLLER_STEPS and kind in (OBJECTS_MULTI, _CONTROL, None):
            self._controller = name
            at_control = kind == _CONTROL
            if at_control:
                self.args = self.args[:1]
                self.step_index = 1
            self._rebuild_steps(control_step=at_control)
            if at_control:
                return self._advance(name, ctx)[0] or self._MODE_MESSAGES[name], False
            return self._MODE_MESSAGES[name], False
        if name in ("CPlane", "World") and kind == _COORDS:
            self._coordinates = name
            return self._advance(name, ctx)
        if name == "Global" and kind == _REGION:
            return self._advance(name, ctx)
        return super().on_mode(name, ctx)

    def active_modes(self):
        return {self._controller}

    def _picks(self):
        return [a for (_label, kind), a in zip(self.steps, self.args)
                if kind in (POINT, DISTANCE)]

    def axis_constraint(self, plane, resolve=None):
        if self._controller == "Box" and self._kind() == DISTANCE and plane is not None:
            base = self._last_point()
            if base is not None:
                return (base, tuple(float(c) for c in plane.zaxis))
        return None

    def _parse_distance(self, text, ctx):
        # OURS: Box height accepts either a typed signed number or a 3D point whose
        # signed projection onto the active CPlane normal from the first base corner
        # defines the box height.
        if self._controller == "Box" and self._kind() == DISTANCE:
            stripped = (text or "").strip()
            try:
                return commands.parse_number(stripped)
            except ValueError:
                pass
            plane = self._active_cplane(ctx)
            point = commands.parse_point(stripped, plane, self._last_point())
            base = self._picks()[0]
            z = plane.zaxis
            return sum((point[i] - base[i]) * z[i] for i in range(3))
        return super()._parse_distance(text, ctx)

    def execute(self, ctx):
        from . import cage

        names = list(self.args[0]) if self.args else []
        captives = []
        for name in names:
            oid = ctx.model.object_id_by_name(name)
            geom = ctx.geom_by_name(name)
            if oid is None or geom is None:
                return f"CageEdit: {name!r} is not in the document", True
            if cage.binding_of(geom) is not None:
                return f"CageEdit: {name!r} is itself a cage", True
            captives.append((oid, geom))
        if not captives:
            return "CageEdit: select the objects to edit", True
        axes = self._CONTROLLER_AXES.get(self._controller, ("X", "Y", "Z"))
        counts = [self.opt.get(f"{a}PointCount", 4) for a in axes]
        degrees = [self.opt.get(f"{a}Degree", 3) for a in axes]
        # Python validates command input before conversions/FFI allocation; the
        # deformation and frame validation remain in Rust. Limits are OURS (ABI).
        try:
            values = [float(v) for v in counts + degrees]
        except (TypeError, ValueError, OverflowError):
            return "CageEdit: PointCount and Degree must be finite whole numbers", True
        if any(not math.isfinite(v) or not v.is_integer() for v in values):
            return "CageEdit: PointCount and Degree must be finite whole numbers", True
        half = len(axes)
        counts, degrees = [int(v) for v in values[:half]], [int(v) for v in values[half:]]
        if any(n < 2 or n > 64 for n in counts):
            return "CageEdit: PointCount must be at least 2 and at most 64 (implementation limit)", True
        if any(d < 1 or d > 63 for d in degrees):
            return "CageEdit: Degree must be from 1 to 63 (implementation limit)", True
        picks = self._picks()
        plane = self._active_cplane(ctx)
        try:
            if self._controller == "BoundingBox":
                control = cage.make_cage(
                    captives, counts, degrees,
                    plane=plane if self._coordinates == "CPlane" else None)
            elif self._controller == "Line":
                control = cage.make_line_cage(
                    captives, picks[0], picks[1], count=counts[0], degree=degrees[0])
            elif self._controller == "Rectangle":
                control = cage.make_rectangle_cage(
                    captives, picks[0], picks[1], plane=plane, counts=counts, degrees=degrees)
            elif self._controller == "Box":
                control = cage.make_box_cage(
                    captives, picks[0], picks[1], picks[2],
                    plane=plane, counts=counts, degrees=degrees)
            else:
                return f"CageEdit: unknown controller {self._controller!r}. Nothing was created.", True
        except cage.CageError as e:
            return f"CageEdit: {e}. Nothing was created.", True
        _, display = ctx.add_geometry(control, "Cage")
        sticky = type(self)._sticky
        if self._controller == "BoundingBox":
            sticky["coordinates"] = self._coordinates
        for a, n, d in zip(axes, counts, degrees):
            sticky[f"{a}PointCount"], sticky[f"{a}Degree"] = n, d
        binding = cage.binding_of(control)
        shape = " x ".join(str(c) for c in binding["counts"])
        try:
            from . import ui
            ui.set_points_on([display], True)
        except Exception:  # noqa: BLE001 -- headless: the cage still exists
            pass
        box_note = (
            " Control points outside the box remain unchanged."
            if self._controller == "Box" else ""
        )
        return (f"Created {display} ({shape} cage points) around {len(captives)} "
                f"object(s); edit its points to deform them.{box_note} {self.LIMITATION}"), True


PROVIDED = (SrfPtCmd, CageEditCmd)
for _cls in PROVIDED:
    _inst = _cls()
    commands.COMMANDS[_inst.name.lower()] = _inst
