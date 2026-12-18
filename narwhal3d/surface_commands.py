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
                       help=f"The {what} of the cage in the {name[-1]} direction.")


class CageEditCmd(Command):
    """`CageEdit` -- the command behavior: "Select the captive objects (objects to
    edit). Select or create a control object ... Edit the cage points of the control
    objects." Supports BoundingBox (default), Line, Rectangle, and Box control objects
    with PointCount and Degree per direction (a flat direction gets one point). The
    cage's points are then edited with the normal control-point tools, and every captive
    follows. Frame construction and deformation are in Rust (`pure_core::cage`); captives
    keep their exact NURBS degree, knots and weights because only their control points
    move.

    MEASURED: the owned reference planar probe starts with 4 points / degree 3.
    OURS: BoundingBox uses a control-hull box; Line builds a true 1D (`nx x 1 x 1`)
    control object along the picked segment; Rectangle builds a true 2D (`nx x ny x 1`)
    control object from two opposite corners in the active CPlane; Box builds a 3D
    (`nx x ny x nz`) control cage from two base corners and signed height along the active
    CPlane normal. Displacement-form deformation preserves exact perpendicular /
    out-of-plane offsets of 3D captives for Line and Rectangle controllers; control points
    outside the active domain remain unchanged. This limited path still skips region
    stages and preserves structure only (not Global/Local extrapolation or refitting).
    Trimmed surfaces, polysurfaces and solids are deformed through OCCT: exactly (master
    and recipe kept) when the cage move is affine, otherwise by mapping the control
    points of their exact NURBS form (approx, labelled; never faceted)."""
    name = "CageEdit"
    description = ("Limited cage edit (BoundingBox, Line, Rectangle, Box), "
                   "preserving captive control-point structure.")
    LIMITATION = ("Limited mode: structure-preserving only; "
                  "Global/Local influence and refitting are not implemented yet.")
    steps = [("Select captive objects:", OBJECTS_MULTI)]
    preselect_names = 1
    cancel_on_empty_set = True
    # OURS: interactive pick steps appended after captive selection for each controller.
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
    options = (
        opts.Option("BoundingBox", opts.MODE,
                    help="Use the captives' bounding box as the cage (the default)."),
        opts.Option("Line", opts.MODE,
                    help="Draw a 1D line control object spanning two picked points."),
        opts.Option("Rectangle", opts.MODE,
                    help="Draw a 2D rectangle control object from two opposite corners."),
        opts.Option("Box", opts.MODE,
                    help="Draw a 3D box control cage from two base corners and a height."),
        _count_option("PointCountX", 4, "number of cage points"),
        _count_option("PointCountY", 4, "number of cage points"),
        _count_option("PointCountZ", 4, "number of cage points"),
        _count_option("DegreeX", 3, "degree"),
        _count_option("DegreeY", 3, "degree"),
        _count_option("DegreeZ", 3, "degree"),
    )

    def __init__(self):
        super().__init__()
        self._controller = "BoundingBox"
        self._sync_options()

    def _sync_options(self):
        axes = self._CONTROLLER_AXES[self._controller]
        allowed = set(self._CONTROLLER_STEPS) | {
            f"PointCount{a}" for a in axes
        } | {f"Degree{a}" for a in axes}
        self.options = tuple(o for o in type(self).options if o.name in allowed)

    def on_mode(self, name, ctx):
        if name in self._CONTROLLER_STEPS:
            self._controller = name
            self._sync_options()
            self.steps = [self.steps[0], *self._CONTROLLER_STEPS[name]]
            if self.step_index > 1:
                self.step_index = 1
                self.args = self.args[:1]
            if name == "BoundingBox" and self.step_index >= 1:
                return self.execute(ctx)
            return self._MODE_MESSAGES[name], False
        return super().on_mode(name, ctx)

    def active_modes(self):
        return {self._controller}

    def axis_constraint(self, plane, resolve=None):
        if self._controller == "Box" and len(self.args) == 3 and plane is not None:
            base = self._last_point()
            if base is not None:
                return (base, tuple(float(c) for c in plane.zaxis))
        return None

    def _parse_distance(self, text, ctx):
        # OURS: Box height accepts either a typed signed number or a 3D point whose
        # signed projection onto the active CPlane normal from the first base corner
        # defines the box height.
        if self._controller == "Box" and self.step_index == 3:
            stripped = (text or "").strip()
            try:
                return commands.parse_number(stripped)
            except ValueError:
                pass
            plane = self._active_cplane(ctx)
            point = commands.parse_point(stripped, plane, self._last_point())
            base = self.args[1]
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
        counts = [self.opt.get(f"PointCount{a}", 4) for a in axes]
        degrees = [self.opt.get(f"Degree{a}", 3) for a in axes]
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
        try:
            if self._controller == "BoundingBox":
                control = cage.make_cage(captives, counts, degrees)
            elif self._controller == "Line":
                control = cage.make_line_cage(
                    captives, self.args[1], self.args[2],
                    count=counts[0], degree=degrees[0])
            elif self._controller == "Rectangle":
                control = cage.make_rectangle_cage(
                    captives, self.args[1], self.args[2],
                    plane=self._active_cplane(ctx), counts=counts, degrees=degrees)
            elif self._controller == "Box":
                control = cage.make_box_cage(
                    captives, self.args[1], self.args[2], self.args[3],
                    plane=self._active_cplane(ctx), counts=counts, degrees=degrees)
            else:
                return f"CageEdit: unknown controller {self._controller!r}. Nothing was created.", True
        except cage.CageError as e:
            return f"CageEdit: {e}. Nothing was created.", True
        _, display = ctx.add_geometry(control, "Cage")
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
