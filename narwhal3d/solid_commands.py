"""Solid and surface commands backed by exact geometry producers.

This module exposes edge fillets and chamfers, planar capping, sweeps, sub-object moves,
and additional analytic primitives. It registers its command classes in
``commands.COMMANDS`` when imported.

Every solid-producing command returns an analytic, airtight OCCT-backed result or reports
the kernel's refusal. These commands never substitute a faceted mesh operation for exact
solid geometry.
"""
import math
import types

import rhino3dm as r3

from . import (
    bridge, commands, curve_inputs, native_bevel_options, native_command,
    native_solid_constraints,
)
from . import options as opts
from .commands import OBJECTS, OBJECTS_MULTI, POINT, Command, _num

try:
    from . import kernel
except ImportError:  # pragma: no cover - kernel is a sibling package
    kernel = None


# ---------------------------------------------------------------------------
# shared helpers
# ---------------------------------------------------------------------------

def _replace(ctx, name, geom, base):
    """Swap the document object `name` for `geom` (added as `base`N on the same layer).

    The undo snapshot is taken BEFORE the input is removed. If the snapshot came after
    the removal, as it would if only `add_geometry` triggered it, undo could not bring
    the input back.
    """
    layer = commands._layer_index_of(ctx, name)
    note = getattr(ctx, "note_change", None)
    if callable(note):
        note(base)
    ob = ctx.object_by_name(name) if hasattr(ctx, "object_by_name") else None
    if ob is not None:
        commands._remove_object_from_scene(ob)
    oid = ctx.model.object_id_by_name(name)
    if oid is not None:
        ctx.model.remove_object(oid)
    _, display = ctx.add_geometry(geom, base, layer)
    return display


def _edge_at(operand, point, tol):
    """The stable id of the edge of exact solid `operand` that `point` lies on.

    The pick must be within `tol` of an edge (exact distance). A point on a face, off the
    solid, or at a vertex or seam (on two edges at once) raises ValueError, naming the
    problem. Acting on the wrong edge of a part is a silent, expensive mistake.
    """
    occt = bridge._occt()
    near = min((occt.distance_to_shape(e, point)
                for e in occt._unique_edges(operand)), default=math.inf)
    where = tuple(round(c, 4) for c in point)
    if near > tol:
        raise ValueError(f"the pick {where} is not on an edge of the solid "
                         f"({near:.4g} away)")
    return bridge._edgepick().pick(occt.edge_curves(operand), point)


def _exact_or_none(out, require_airtight=True):
    """`out` if it is an honest OCCT-backed solid (or valid exact surface when
    `require_airtight=False`), else None.

    Both bridge producers already check validity/airtightness. This repeats the check at
    the command boundary on purpose: if a producer ever regresses, the command must refuse
    rather than put an object in the document that only looks right.
    """
    if out is None or kernel is None:
        return out
    occt = bridge._occt()
    master = kernel.master_of(out)
    if master is None or occt is None:
        return None
    if require_airtight and not occt.is_airtight(master):
        return None
    if not require_airtight and not occt.is_valid(master):
        return None
    if kernel.honesty_problem(out):
        return None
    return out


# ---------------------------------------------------------------------------
# FilletEdge / ChamferEdge
# ---------------------------------------------------------------------------

def _bevel_revision(ctx):
    model = getattr(ctx, "model", None)
    fn = getattr(model, "object_registry_revision", None)
    if callable(fn):
        return int(fn()["revision"])
    return int(getattr(model, "_next_id", 1))


def _bevel_cplane(cmd, ctx):
    fn = getattr(cmd, "_active_cplane", None)
    if callable(fn):
        return fn(ctx)
    return types.SimpleNamespace(
        origin=(0.0, 0.0, 0.0), xaxis=(1.0, 0.0, 0.0),
        yaxis=(0.0, 1.0, 0.0), zaxis=(0.0, 0.0, 1.0),
    )


def _bevel_unit():
    return getattr(getattr(commands, "coords", None), "MODEL_UNIT", "Millimeters")


class _EdgeBevelCmd(Command):
    """Two-phase reference-compatible lifecycle for exact edge fillets and chamfers.

    A viewport edge hit enters through :meth:`pick_edge`. The stable edge id is selection
    state; its interior world point locates the scalar selection handle. The first
    accepted edge binds the command to its owning solid, so subsequent picks cannot silently
    cross into another part.

    Enter closes edge selection and builds an exact cached candidate without editing the
    document. A second Enter commits that candidate. ``preview_geometry`` is deliberately a
    side-effect-free getter suitable for a draw callback; all OCCT work happens while handling
    picks, options, or Enter.

    OURS: ``TrimAndJoin=No`` leaves the input solid untouched and extracts the newly generated
    bevel/corner faces as trimmed to the corner intersections (rather than extending them to
    untrimmed surfaces).
    """
    SELECT_EDGES = "SELECT_EDGES"
    EDIT_HANDLES = "EDIT_HANDLES"

    chamfer = False
    verb = "fillet"
    past = "Filleted"
    size_option = "NextRadius"
    size_prompt = "Fillet radius"
    size_word = "radius"
    show_option = "ShowRadius"
    _native_command_id = None
    _native_effect = None
    _handle_input_options = tuple(
        opts.Option(name, opts.MODE, help="Not implemented yet.")
        for name in ("FromCurve", "FromTwoPoints"))
    _handle_cache_fields = ("_candidate", "_candidate_key", "_candidate_error",
                            "_sections", "_section_curves", "_section_lines", "_section_error")
    # One synthetic step keeps Command.begin() interactive, but object selection is never
    # consumed: this command begins with an edge-only viewport prompt.
    steps = [("Select edges:", POINT)]
    preselect_names = 0
    # OURS: single-set last edge selection shared across FilletEdge/ChamferEdge
    # (recorded on commit and on cancel) so PreviousEdgeSelection can recall it
    # on the same solid after Undo, TrimAndJoin=No, or cancel.
    _previous_selection = None

    def __init__(self):
        super().__init__()
        self.phase = self.SELECT_EDGES
        self._owner_name = None
        self._owner_geom = None
        self._owner_document = None
        self._owner_id = None
        self._handle_input = None
        self._operand = None
        self._edge_points = {}       # authoritative clicked edge id -> UI handle point
        self._affected_edges = set() # includes OCCT's automatic tangent-contour propagation
        self._picks = []             # compatibility mirrors; never authoritative
        self._edges = []
        self._candidate = None
        self._candidate_key = None
        self._candidate_error = None
        self._edge_radii = {}        # edge id -> (radius at anchor 0, radius at anchor 1)
        self._edge_endpoints = {}    # exact source anchors, retained across radius edits
        self._chain_open = False     # ChainEdges was entered; its sub-options are shown
        self._chain_continuity_kept = "Tangency"  # last ChainContinuity that was accepted
        self._last_chain = None      # what the most recent pick's chain added
        self._face_edges_mode = False  # OURS: FaceEdges sub-prompt awaiting a face pick
        self._edit_mode = False        # OURS: Edit sub-prompt awaiting a filleted/chamfered solid
        self._edit_target_name = None  # existing document object being edited in place
        self._sections = {}
        self._section_curves = ()
        self._section_lines = ()
        self._section_error = None
        self._native = None
        self._handed_off = False

    def _session(self, ctx):
        if self._native is None and not self._handed_off and self._native_command_id is not None:
            self._native = native_command.Session(
                self._native_command_id, _bevel_revision(ctx),
                _bevel_cplane(self, ctx), _bevel_unit(),
            )
        return self._native

    def _close_native(self):
        session, self._native = self._native, None
        if session is not None:
            session.close()

    def begin(self, ctx):
        self._session(ctx)
        return super().begin(ctx)

    @property
    def prompt(self):
        return "".join(text for text, _ in self.prompt_segments())

    def prompt_segments(self):
        """One source for command text and clickable option labels, including subprompts."""
        if self.handle_input_active():
            session = self._handle_input
            radius = session["pair"][session["id"][2] or 0]
            # MEASURED live grip/held-drag capture (2026-10-28): retain the initial default.
            base = f"Select new {self.verb} {self.size_word} <{radius:.3f}>"
            return opts.prompt_segments(base, self._handle_input_options, self.opt)
        if self.pending_option is not None:
            base = (f"{self.size_prompt} <{_num(self.opt[self.size_option])}>:"
                    if self.pending_option.name == self.size_option
                    else opts.value_prompt(self.pending_option))
            return opts.prompt_segments(base, ())
        if self.phase == self.SELECT_EDGES:
            if self._edit_mode:
                base = f"Select {self.past.lower()} object to edit:"
                return opts.prompt_segments(base, ())
            if self._face_edges_mode:
                base = f"Select face whose edges to {self.verb}. Press Enter when done:"
                visible = {self.show_option, self.size_option, "Preview"}
            else:
                base = f"Select edges to {self.verb}. Press Enter when done:"
                visible = {self.show_option, self.size_option, "ChainEdges", "FaceEdges",
                           "PreviousEdgeSelection", "Preview", "Edit"}
                if self._chain_open:
                    visible |= set(_CHAIN_SUBOPTIONS)
        else:
            noun = "chamfer distance" if self.chamfer else "fillet"
            base = f"Select {noun} handle to edit. Press Enter when done:"
            visible = {self.show_option, "Preview", "SelectEdges", "TrimAndJoin"}
        return opts.prompt_segments(base, tuple(o for o in self.options if o.name in visible), self.opt)

    def _owner_is_current(self, ctx):
        # Geometry wrappers are recreated by File3dm lookups; use document + object identity.
        model = ctx.model
        return (self._owner_name is not None and model.file is self._owner_document
                and model.object_id_by_name(self._owner_name) == self._owner_id
                and self._owner_id is not None)

    def begin_handle_input(self, handle_id, ctx):
        """Begin a UI-only subedit. Python coordinates existing parser/OCCT APIs, not math.

        Cache references are intentional: setters replace these caches, so Escape can
        restore their exact identities without rebuilding or touching document geometry.
        """
        if (self.handle_input_active() or self.pending_option is not None
                or self._handle_id_error(handle_id) or not self._owner_is_current(ctx)):
            return False
        self._handle_input = {
            "id": handle_id, "phase": self.phase,
            "pair": self._edge_radii[handle_id[1]],
            "cache": tuple(getattr(self, name) for name in self._handle_cache_fields),
        }
        return True

    def handle_input_active(self):
        return self._handle_input is not None

    def _handle_input_is_current(self, ctx):
        session = self._handle_input
        return (session is not None and self.phase == session["phase"]
                and not self._handle_id_error(session["id"]) and self._owner_is_current(ctx))

    def finish_handle_input(self):
        """Finish a click/drag adjustment, never the command or its undo record."""
        active = self.handle_input_active()
        self._handle_input = None
        return active

    def cancel_handle_input(self, ctx):
        """Escape restores just this adjustment, including a previously declined cache."""
        if not self.handle_input_active():
            return False
        session = self._handle_input
        current = self._handle_input_is_current(ctx)
        self.finish_handle_input()
        if not current:
            self._invalidate_candidate()
            self._clear_sections()
            return False
        self._edge_radii[session["id"][1]] = session["pair"]
        for name, value in zip(self._handle_cache_fields, session["cache"]):
            setattr(self, name, value)
        if self._native is not None:
            owner, edge_id, endpoint = session["id"]
            r0, r1 = session["pair"]
            if endpoint is None and r0 == r1:
                self._native_point(edge_id, 2.0, r0, owner, ctx)
            elif endpoint is None:
                self._native_point(edge_id, 5.0, r0, owner, ctx)
                self._native_point(edge_id, 6.0, r1, owner, ctx)
            else:
                self._native_point(edge_id, 3.0 if endpoint == 0 else 4.0,
                                   r0 if endpoint == 0 else r1, owner, ctx)
        return True

    def _native_point(self, edge_id, op_code, value, owner, ctx):
        return self._native.feed(
            native_command.INPUT_POINT, "", _bevel_revision(ctx),
            _bevel_cplane(self, ctx), _bevel_unit(), (owner,),
            (float(edge_id), float(op_code), float(value)),
        )

    def _solid(self, ctx):
        name = self._owner_name
        return name, (ctx.geom_by_name(name) if name else None)

    def _state_key(self):
        return (self._owner_name, tuple(self._edge_points.items()),
                tuple(self._edge_radii.items()), tuple(self._edge_endpoints.items()),
                bool(self.chamfer), bool(self.opt["TrimAndJoin"]),
                self._edit_target_name is not None)

    def _invalidate_candidate(self):
        self._candidate = None
        self._candidate_key = None
        self._candidate_error = None

    def _bevel_parameters(self):
        """Keep the legacy scalar route when all selected radii are equal."""
        pairs = list(self._edge_radii.values())
        size = pairs[0][0] if pairs else float(self.opt[self.size_option])
        if all(pair == (size, size) for pair in pairs):
            return size, {}
        return size, {"edge_radii": dict(self._edge_radii),
                      "edge_endpoints": dict(self._edge_endpoints)}

    def _sync_pick_mirrors(self):
        self._edges = list(self._edge_points)
        self._picks = list(self._edge_points.values())

    def _refresh_affected_edges(self):
        if self._owner_geom is None or not self._edge_points:
            self._affected_edges = set()
            return
        self._affected_edges = set(bridge.bevel_affected_edges_occt(
            self._owner_geom, self._bevel_parameters()[0], list(self._edge_points),
            chamfer=self.chamfer))

    def _bind_owner_solid(self, name, ctx):
        if self._edit_target_name is not None and name == self._edit_target_name:
            if not self._owner_is_current(ctx):
                raise LookupError("the source document object changed")
            return self._operand
        geom = ctx.geom_by_name(name) if name else None
        if not isinstance(geom, (r3.Brep, r3.Extrusion)):
            raise LookupError(f"{name!r} is not a polysurface")
        occt = bridge._occt()
        if occt is None:
            raise LookupError("this command needs the OCCT kernel, which is not installed")
        operand = bridge._occt_operand(geom)
        if operand is None:
            raise LookupError(
                f"{name} has no exact solid (no registered master and no rebuildable recipe), "
                f"so it cannot be {self.past.lower()} exactly")
        self._owner_name = name
        self._owner_document = ctx.model.file
        self._owner_id = ctx.model.object_id_by_name(name)
        self._owner_geom = geom
        self._operand = operand
        return operand

    def _bind_owner(self, name, edge_id, ctx):
        operand = self._bind_owner_solid(name, ctx)
        occt = bridge._occt()
        curves = occt.edge_curves(operand)
        valid = {int(curve.get("index", i + 1)) for i, curve in enumerate(curves)}
        if int(edge_id) not in valid:
            raise ValueError(f"edge {edge_id} does not exist on {name}")

    def edge_selection_keys(self):
        """Stable ``(object name, edge id)`` keys currently selected by the command."""
        if self._owner_name is None:
            return frozenset()
        shown = self._affected_edges or set(self._edge_points)
        return frozenset((self._owner_name, edge_id) for edge_id in shown)

    def handle_records(self):
        """Draw-safe records. OURS ids are (owner, edge_id, endpoint), never list indices.

        endpoint is None for the scalar selection handle (also closed edges/chamfers),
        or 0/1 in EDIT_HANDLES, ordered by the exact source anchors. `point` is the
        grip location; `anchor` remains the source endpoint, NOT the circle center.
        """
        if not self.opt[self.show_option]:
            return ()
        records = []
        for edge_id, point in self._edge_points.items():
            anchors = self._edge_endpoints[edge_id]
            ends = (0, 1) if (self.phase == self.EDIT_HANDLES and not self.chamfer
                              and anchors[0] != anchors[1]) else (None,)
            for endpoint in ends:
                radius = self._edge_radii[edge_id][endpoint or 0]
                anchor = anchors[endpoint] if endpoint is not None else point
                sections = self._sections.get(edge_id, ())
                section = sections[endpoint] if endpoint is not None and sections else {}
                grip = tuple(section.get("grip_point", anchor))
                records.append({"name": self._owner_name, "edge_id": edge_id,
                                "edge": edge_id, "point": grip, "size": radius,
                                "radius": radius, "kind": self.size_word,
                                "id": (self._owner_name, edge_id, endpoint),
                                "anchor": anchor, "grip_point": grip,
                                "endpoint": endpoint,
                                "circle_center": section.get("circle_center")})
        return tuple(records)

    def preview_section_curves(self):
        """Cached exact rhino3dm section arcs, even with Preview=No. Never builds."""
        return self._section_curves

    def preview_lines(self):
        """Cached display-only polylines: tuple of tuple-of-XYZ points. Never builds."""
        return self._section_lines

    def preview_section_error(self):
        """Why endpoint sections are unavailable; scalar solid fillets may still work."""
        return self._section_error

    def _clear_sections(self):
        self._sections = {}
        self._section_curves = ()
        self._section_lines = ()
        self._section_error = None

    def _refresh_sections(self):
        self._clear_sections()
        if self.chamfer or not self._edge_points:
            return
        try:
            sections = bridge.bevel_edge_sections_occt(
                self._owner_geom, self._bevel_parameters()[0], list(self._edge_points),
                edge_radii=dict(self._edge_radii), edge_endpoints=dict(self._edge_endpoints))
            if sections is None:
                self._section_error = bridge.last_occt_decline() or "section preview declined"
                return
            curves = tuple(bridge.curve_from_recipe(section["curve"])
                           for records in sections.values() for section in records)
            # Python is UI/OCCT orchestration only. Reuse the bridge's existing display
            # sampler; these polylines NEVER become document geometry or recipes.
            lines = tuple(tuple(bridge.sample_curve_xyz(curve)) for curve in curves)
            self._sections, self._section_curves, self._section_lines = sections, curves, lines
        except (ValueError, RuntimeError) as exc:
            self._section_error = str(exc)

    def _handle_id_error(self, handle_id):
        # Do not use handle_records for validation: ShowRadius=No may hide a hovered grip.
        if not isinstance(handle_id, tuple) or len(handle_id) != 3:
            return "invalid handle id"
        owner, edge_id, endpoint = handle_id
        if owner != self._owner_name or type(edge_id) is not int or edge_id not in self._edge_points:
            return "handle is not on a selected edge"
        anchors = self._edge_endpoints[edge_id]
        independent = self.phase == self.EDIT_HANDLES and not self.chamfer and anchors[0] != anchors[1]
        if (independent and (type(endpoint) is not int or endpoint not in (0, 1))
                or not independent and endpoint is not None):
            return "handle does not belong to the current phase"
        if self.phase not in (self.SELECT_EDGES, self.EDIT_HANDLES):
            return "handle does not belong to the current phase"
        return None

    def set_handle_radius(self, handle_id, value, ctx, *, preview_only=False):
        """Edit a stable handle; optionally simulate sections without building a solid.

        SELECT_EDGES sets that edge's scalar pair; EDIT_HANDLES sets only the named
        endpoint of an open fillet edge. Closed edges retain one scalar handle.
        The UI timer uses preview_only for live wires. Exact validation stays pending
        (no current candidate key) until release/typed acceptance or command execution.
        """
        error = self._handle_id_error(handle_id)
        if error:
            return f"{self.name}: {error}", False
        if not self._owner_is_current(ctx):
            self._invalidate_candidate()
            self._clear_sections()
            return f"{self.name}: the source document object changed", False
        if self.handle_input_active() and (
                not self._handle_input_is_current(ctx) or handle_id != self._handle_input["id"]):
            return f"{self.name}: finish the active handle input first", False
        _, edge_id, endpoint = handle_id
        independent = endpoint is not None
        self._invalidate_candidate()
        self._clear_sections()
        try:
            radius = float(value)
            if not math.isfinite(radius) or radius <= 0:
                raise ValueError("radius must be finite and positive")
        except (TypeError, ValueError, OverflowError):
            self._candidate_key = self._state_key()
            self._candidate_error = f"the {self.size_word} must be finite and positive"
            return f"{self.name}: {self._candidate_error}", False
        pair = list(self._edge_radii[edge_id])
        if independent:
            pair[endpoint] = radius
        else:
            pair = [radius, radius]
        if self._native is not None and not preview_only:
            op_code = 2.0 if endpoint is None else (3.0 if endpoint == 0 else 4.0)
            self._native_point(edge_id, op_code, radius, self._owner_name, ctx)
        self._edge_radii[edge_id] = tuple(pair)
        self._refresh_sections()
        if preview_only:
            self._candidate_error = "exact preview pending; release to validate"
            warning = (f"; section preview unavailable: {self._section_error}"
                       if self._section_error else "")
            return (f"{self.name}: {self.size_word} {_num(radius)} -- "
                    f"{self._candidate_error}{warning}"), False
        self._refresh_candidate(ctx)
        if self._candidate is None:
            return f"{self.name}: {self._candidate_error}. Nothing was changed.", False
        return f"{self.name}: {self.size_word} {_num(radius)}", False

    def preview_geometry(self):
        """The already-built exact preview, or None. This getter never calls OCCT."""
        if not self.opt["Preview"] or self._candidate_key != self._state_key():
            return None
        return self._candidate

    def _refresh_candidate(self, ctx):
        self._candidate = None
        self._candidate_key = self._state_key()
        self._candidate_error = None
        if self._owner_name is None or not self._edge_points:
            return None
        try:
            plan = native_bevel_options.plan_trim_and_join(
                bool(self.opt["TrimAndJoin"]),
                self._edit_target_name is not None,
                bool(self.chamfer),
                len(self._edge_points),
            )
            size, parameters = self._bevel_parameters()
            out = bridge.bevel_edges_occt(
                self._owner_geom, size, chamfer=self.chamfer,
                edge_indices=list(self._edge_points),
                trim_and_join=bool(self.opt["TrimAndJoin"]),
                **parameters)
            self._candidate = _exact_or_none(out, require_airtight=plan["require_airtight"])
        except (ValueError, RuntimeError) as e:
            self._candidate_error = str(e)
            return None
        if self._candidate is None:
            self._candidate_error = bridge.last_occt_decline() or "the kernel declined"
        return self._candidate

    def pick_face(self, name, face_id, point, ctx):
        """Viewport face pick for ``FaceEdges`` or ``Edit`` target selection.

        Returns ``None`` outside those sub-prompts so normal edge picking is untouched.
        """
        if not (self._face_edges_mode or self._edit_mode):
            return None
        if self.handle_input_active():
            return f"{self.name}: finish the active handle input first", False
        if self._edit_mode:
            if name is None:
                return f"{self.name}: no object under the cursor", False
            return self._begin_edit_target(name, ctx)
        if self.phase != self.SELECT_EDGES:
            return f"{self.name}: choose SelectEdges before changing edge selection", False
        if name is None or face_id is None:
            return f"{self.name}: there is no face of a solid under the cursor", False
        if type(face_id) is not int:
            return f"{self.name}: face id must be an integer", False
        if self._owner_name is not None and name != self._owner_name:
            return (f"{self.name}: face {face_id} belongs to {name}, but the first edge "
                    f"belongs to {self._owner_name}"), False
        try:
            self._bind_owner_solid(name, ctx)
            desc = bridge.bevel_face_edges_occt(self._owner_geom, face_id)
            plan = native_bevel_options.plan_face_edges(
                desc["face_edges"],
                desc["face_edge_flags"],
                desc["valid_edges"],
                list(self._edge_points),
            )
            added_ids = [eid for eid in plan["merged"] if eid not in self._edge_points]
            if added_ids:
                occt = bridge._occt()
                anchors = bridge.bevel_edge_endpoints_occt(self._owner_geom, added_ids)
                size = float(self.opt[self.size_option])
                for eid in added_ids:
                    self._edge_points[eid] = tuple(occt.edge_midpoint(self._operand, eid))
                    self._edge_endpoints.setdefault(
                        eid, tuple(tuple(p) for p in anchors[eid]))
                    self._edge_radii.setdefault(eid, (size, size))
        except (LookupError, ValueError, RuntimeError, kernel.KernelError) as e:
            return f"{self.name}: {e}. Nothing was changed.", isinstance(e, LookupError)
        # OURS: exit FaceEdges sub-prompt after one face pick so the user can add
        # individual edges or press Enter to proceed to EDIT_HANDLES.
        self._face_edges_mode = False
        self._last_chain = None
        self._sync_pick_mirrors()
        self._invalidate_candidate()
        self._refresh_sections()
        try:
            self._refresh_affected_edges()
        except Exception as e:  # noqa: BLE001
            return f"{self.name}: unable to inspect the exact bevel contour -- {e}", False
        if self.opt["Preview"] and self._edge_points:
            self._refresh_candidate(ctx)
        selected = len(self._edge_points)
        note = (f" (skipped {plan['skipped_seam']} seam/degenerate/tangent)"
                if plan["skipped_seam"] else "")
        warning = f"; {self._candidate_error}" if self._candidate_error else ""
        return (f"{selected} edge(s) selected from face {face_id} "
                f"(added {plan['added']}){note}{warning} -- press Enter when done"), False

    def _apply_previous_edge_selection(self, ctx):
        """OURS: Recall the previous committed FilletEdge/ChamferEdge selection via Rust."""
        prev = _EdgeBevelCmd._previous_selection
        if not prev or not prev.get("edges"):
            return f"{self.name}: no previous edge selection available", False
        if prev.get("document") is not ctx.model.file:
            return f"{self.name}: previous edge selection belongs to a different document", False
        target_name = prev["owner_name"]
        if ctx.model.object_id_by_name(target_name) != prev["owner_id"]:
            return (f"{self.name}: previous solid {target_name!r} is no longer present "
                    f"in the document"), False
        if self._owner_name is not None and self._owner_name != target_name:
            return (f"{self.name}: previous edge selection belongs to {target_name}, "
                    f"not {self._owner_name}"), False
        try:
            operand = self._bind_owner_solid(target_name, ctx)
            occt = bridge._occt()
            curves = occt.edge_curves(operand)
            valid = [int(curve.get("index", i + 1)) for i, curve in enumerate(curves)]
            plan = native_bevel_options.plan_previous_selection(
                prev["edges"], valid, list(self._edge_points)
            )
            if plan["restored"] == 0:
                return f"{self.name}: none of the previous edges exist on {target_name}", False
            added_ids = [eid for eid in plan["merged"] if eid not in self._edge_points]
            if added_ids:
                anchors = bridge.bevel_edge_endpoints_occt(self._owner_geom, added_ids)
                size = float(self.opt[self.size_option])
                for eid in added_ids:
                    self._edge_points[eid] = tuple(occt.edge_midpoint(self._operand, eid))
                    self._edge_endpoints.setdefault(
                        eid, tuple(tuple(p) for p in anchors[eid]))
                    self._edge_radii.setdefault(eid, (size, size))
        except (LookupError, ValueError, RuntimeError, kernel.KernelError) as e:
            return f"{self.name}: {e}. Nothing was changed.", isinstance(e, LookupError)
        self._last_chain = None
        self._sync_pick_mirrors()
        self._invalidate_candidate()
        self._refresh_sections()
        try:
            self._refresh_affected_edges()
        except Exception as e:  # noqa: BLE001
            return f"{self.name}: unable to inspect the exact bevel contour -- {e}", False
        if self.opt["Preview"] and self._edge_points:
            self._refresh_candidate(ctx)
        missing = (f"; {plan['missing']} edge(s) no longer exist"
                   if plan["missing"] else "")
        return (f"{len(self._edge_points)} edge(s) selected from previous selection "
                f"(added {plan['added']}){missing} -- press Enter when done"), False

    def _begin_edit_target(self, target_name, ctx):
        """OURS: Load a recipe-backed filleted/chamfered solid into EDIT_HANDLES."""
        geom = ctx.geom_by_name(target_name) if target_name else None
        if not isinstance(geom, (r3.Brep, r3.Extrusion)):
            return f"{self.name}: {target_name!r} is not a polysurface", False
        recipe = kernel.recipe_of(geom) if kernel is not None else None
        expected_kind = "chamfer" if self.chamfer else "fillet"
        error = native_bevel_options.validate_edit_recipe(expected_kind, recipe)
        if error is not None:
            return f"{self.name}: cannot edit {target_name}: {error}", False
        try:
            occt = bridge._occt()
            if occt is None:
                raise LookupError("this command needs the OCCT kernel, which is not installed")
            base_geom = bridge.solid_from_recipe_occt(recipe["a"])
            base_operand = bridge._occt_operand(base_geom)
            if base_operand is None:
                raise ValueError("could not rebuild the base solid from its recipe")
            curves = occt.edge_curves(base_operand)
            all_ids = [int(curve.get("index", i + 1)) for i, curve in enumerate(curves)]
            raw_edges = recipe.get("edges")
            if raw_edges is None:
                resolved_ids = all_ids
            else:
                targets = recipe.get("edge_targets")
                if not isinstance(targets, (list, tuple)) or len(targets) != len(raw_edges):
                    raise ValueError(
                        "recipe has no persisted edge_targets signatures to resolve safely"
                    )
                resolved_ids = occt.resolve_edge_targets(base_operand, raw_edges, targets)
            anchors = bridge.bevel_edge_endpoints_occt(base_operand_geom := base_geom, resolved_ids)
            base_size = float(recipe["size"])
            raw_radii = recipe.get("edge_radii")
            raw_endpoints = recipe.get("edge_endpoints")
            edge_points = {}
            edge_endpoints = {}
            edge_radii = {}
            for idx_pos, eid in enumerate(resolved_ids):
                edge_points[eid] = tuple(occt.edge_midpoint(base_operand, eid))
                if raw_endpoints is not None:
                    edge_endpoints[eid] = tuple(tuple(float(c) for c in p) for p in raw_endpoints[idx_pos])
                else:
                    edge_endpoints[eid] = tuple(tuple(p) for p in anchors[eid])
                if raw_radii is not None:
                    edge_radii[eid] = (float(raw_radii[idx_pos][0]), float(raw_radii[idx_pos][1]))
                else:
                    edge_radii[eid] = (base_size, base_size)
        except (LookupError, ValueError, RuntimeError, kernel.KernelError) as e:
            return f"{self.name}: cannot edit {target_name}: {e}", False

        self._owner_name = target_name
        self._owner_document = ctx.model.file
        self._owner_id = ctx.model.object_id_by_name(target_name)
        self._owner_geom = base_operand_geom
        self._operand = base_operand
        self._edit_target_name = target_name
        self._edit_mode = False
        self._face_edges_mode = False
        self._chain_open = False
        self._last_chain = None
        self._edge_points = edge_points
        self._edge_endpoints = edge_endpoints
        self._edge_radii = edge_radii
        self.opt[self.size_option] = base_size
        self.opt["TrimAndJoin"] = True
        self.phase = self.EDIT_HANDLES
        self._sync_pick_mirrors()
        self._invalidate_candidate()
        self._refresh_sections()
        try:
            self._refresh_affected_edges()
        except Exception as e:  # noqa: BLE001
            return f"{self.name}: unable to inspect the exact bevel contour -- {e}", False
        self._refresh_candidate(ctx)
        return (f"Editing {target_name} ({len(self._edge_points)} edge(s)); "
                f"edit {self.size_word} handles or press Enter to accept"), False

    def pick_edge(self, name, edge_id, interior_point, action, ctx):
        """Apply one viewport edge hit.

        Plain click and Shift+click add. Ctrl+click removes. Only the first accepted add binds
        the owner; every later action must name that same solid. ``edge_id`` remains the
        authoritative identity while ``interior_point`` locates its scalar selection handle.
        """
        if self._face_edges_mode:
            return None
        if self._edit_mode:
            return self._begin_edit_target(name, ctx)
        if self.handle_input_active():
            return f"{self.name}: finish the active handle input first", False
        if self.phase != self.SELECT_EDGES:
            return f"{self.name}: choose SelectEdges before changing edge selection", False
        mode = (action or "plain").strip().lower()
        if mode in ("control", "remove"):
            mode = "ctrl"
        if mode in ("add", "none", ""):
            mode = "plain"
        if mode not in ("plain", "shift", "ctrl"):
            return f"{self.name}: unsupported edge action {action!r}", False
        if self._owner_name is not None and name != self._owner_name:
            return (f"{self.name}: edge {edge_id} belongs to {name}, but the first edge "
                    f"belongs to {self._owner_name}"), False
        if type(edge_id) is not int:
            return f"{self.name}: edge id must be an integer", False
        if self._owner_name is not None and not self._owner_is_current(ctx):
            self._invalidate_candidate()
            self._clear_sections()
            self._close_native()
            return f"{self.name}: the source document object changed. Nothing was changed.", True
        if mode == "ctrl":
            if self._owner_name is None or edge_id not in self._edge_points:
                return "that edge is not selected", False
            if self._session(ctx) is not None and isinstance(name, str) and name and edge_id >= 1:
                self._native_point(edge_id, -1.0, 0.0, name, ctx)
            del self._edge_points[edge_id]
            del self._edge_radii[edge_id]
            del self._edge_endpoints[edge_id]
        else:
            try:
                # Validate every pick, not only the first one. Retain anchors for already
                # selected edges so a re-pick never reverses an edited endpoint law.
                self._bind_owner(name, edge_id, ctx)
                point = tuple(float(v) for v in interior_point)
                if len(point) != 3 or not all(math.isfinite(v) for v in point):
                    raise ValueError("edge pick must be a finite XYZ point")
                picks = self._chain_picks(edge_id, point, ctx)
            except (LookupError, ValueError, RuntimeError) as e:
                return f"{self.name}: {e}. Nothing was changed.", isinstance(e, LookupError)
            for picked, handle, anchors in picks:
                if self._session(ctx) is not None:
                    self._native_point(picked, 1.0, 0.0, name, ctx)
                self._edge_points[picked] = handle
                self._edge_endpoints.setdefault(picked, tuple(tuple(p) for p in anchors))
                size = float(self.opt[self.size_option])
                self._edge_radii.setdefault(picked, (size, size))
        self._sync_pick_mirrors()
        self._invalidate_candidate()
        self._refresh_sections()
        try:
            self._refresh_affected_edges()
        except Exception as e:  # noqa: BLE001
            return f"{self.name}: unable to inspect the exact bevel contour -- {e}", False
        if self.opt["Preview"] and self._edge_points:
            self._refresh_candidate(ctx)
        selected = len(self._edge_points)
        affected = len(self._affected_edges)
        extra = f"; {affected} tangent-contour edges will be affected" if affected > selected else ""
        warning = f"; endpoint sections unavailable: {self._section_error}" if self._section_error else ""
        if self._candidate_error:
            warning += f"; {self._candidate_error}"
        if self._last_chain is None:
            head = f"{selected} edge(s) selected"
        else:
            head = (f"{selected} edge(s) selected by chain (this pick added "
                    f"{self._last_chain['added']})")
            if self._last_chain["branches"]:
                head += f"; the chain stopped at {self._last_chain['branches']} branch(es)"
        return f"{head}{extra}{warning} -- press Enter when done", False

    def _chain_picks(self, edge_id, point, ctx):
        """Every edge one pick adds, as ``(edge id, handle point, endpoints)``.

        Without an open ChainEdges, or with AutoChain=No, that is the picked edge alone. With
        it, the picked edge's whole chain. The picked edge keeps the viewport point as its
        handle; each other edge's handle is its exact curve midpoint, because a chord midpoint
        lies off an arc.
        """
        from .kernel import KernelError

        self._last_chain = None
        occt = bridge._occt()
        if not (self._chain_open and self.opt["AutoChain"]):
            anchors = bridge.bevel_edge_endpoints_occt(self._owner_geom, [edge_id])[edge_id]
            return [(edge_id, point, anchors)]
        continuity, direction, angle, gap = self._chain_settings(ctx)
        report = {}
        try:
            ids = occt.edge_chain(self._operand, edge_id, continuity=continuity,
                                  angle_tolerance_deg=angle, gap_tolerance=gap,
                                  direction=direction, report=report)
            anchors = bridge.bevel_edge_endpoints_occt(self._owner_geom, ids)
            handles = {k: point if k == edge_id else tuple(occt.edge_midpoint(self._operand, k))
                       for k in ids}
        except (KernelError, RuntimeError) as e:
            raise ValueError(f"the chain could not be followed: {e}") from e
        self._last_chain = {"added": len(ids),
                            "branches": len(report.get("branch_points", ()))}
        return [(k, handles[k], anchors[k]) for k in ids]

    def _chain_settings(self, ctx):
        """Effective ``(continuity, direction, angle degrees, gap)``: an unset tolerance falls
        back to the document's."""
        angle, gap = self.opt["AngleTolerance"], self.opt["GapTolerance"]
        return (self.opt["ChainContinuity"], self.opt["Direction"],
                _document_angle_deg(ctx) if angle is None else float(angle),
                commands._document_tolerance(ctx) if gap is None else float(gap))

    def on_mode(self, name, ctx):
        if self.handle_input_active():
            return f"{self.name}: finish the active handle input first", False
        if name == "SelectEdges":
            self._face_edges_mode = False
            self._edit_mode = False
            self.phase = self.SELECT_EDGES
            return "Select more edges. Press Enter when done.", False
        if name == "ChainEdges":
            if self.phase != self.SELECT_EDGES:
                return f"{self.name}: choose SelectEdges first", False
            self._face_edges_mode = False
            self._edit_mode = False
            self._chain_open = True
            if self.opt["AngleTolerance"] is None:
                self.opt["AngleTolerance"] = _document_angle_deg(ctx)
            if self.opt["GapTolerance"] is None:
                self.opt["GapTolerance"] = commands._document_tolerance(ctx)
            return (f"{self.name}: AutoChain={'Yes' if self.opt['AutoChain'] else 'No'}, "
                    f"ChainContinuity={self.opt['ChainContinuity']}, "
                    f"Direction={self.opt['Direction']} -- pick an edge to add its chain"), False
        if name == "FaceEdges":
            if self.phase != self.SELECT_EDGES:
                return f"{self.name}: choose SelectEdges first", False
            self._face_edges_mode = True
            self._chain_open = False
            self._edit_mode = False
            return f"{self.name}: pick a face to select its edges", False
        if name == "PreviousEdgeSelection":
            if self.phase != self.SELECT_EDGES:
                return f"{self.name}: choose SelectEdges first", False
            self._face_edges_mode = False
            self._edit_mode = False
            return self._apply_previous_edge_selection(ctx)
        if name == "Edit":
            if self.phase != self.SELECT_EDGES:
                return f"{self.name}: choose SelectEdges first", False
            self._edit_mode = True
            self._face_edges_mode = False
            self._chain_open = False
            return f"{self.name}: select a {self.past.lower()} solid to edit", False
        return super().on_mode(name, ctx)

    def on_option_set(self, option, value, ctx):
        if option.name == "TrimAndJoin":
            if not value and self._edit_target_name is not None:
                try:
                    native_bevel_options.plan_trim_and_join(
                        False, True, bool(self.chamfer), max(len(self._edge_points), 1)
                    )
                except ValueError as exc:
                    self.opt["TrimAndJoin"] = True
                    return f"{self.name}: {exc}", False
            self._invalidate_candidate()
            if self.opt["Preview"] and self._edge_points:
                self._refresh_candidate(ctx)
            state = "Yes" if value else "No"
            return f"{self.name}: TrimAndJoin={state}", False
        if option.name == "ChainContinuity":
            if value == "Curvature":
                self.opt["ChainContinuity"] = self._chain_continuity_kept
                return (f"{self.name}: ChainContinuity=Curvature is not implemented yet -- "
                        f"kept {self._chain_continuity_kept}"), False
            self._chain_continuity_kept = value
        if option.name in ("AngleTolerance", "GapTolerance"):
            limit = 180.0 if option.name == "AngleTolerance" else math.inf
            if not (math.isfinite(float(value)) and 0.0 <= float(value) <= limit):
                self.opt[option.name] = None
                need = "between 0 and 180 degrees" if limit == 180.0 else "zero or positive"
                return (f"{self.name}: {option.name} must be {need} (got {_num(value)}); "
                        f"the document value is used"), False
        if option.name == self.size_option and (not math.isfinite(float(value)) or float(value) <= 0.0):
            self.opt[option.name] = option.default
            self._invalidate_candidate()
            self._clear_sections()
            self._candidate_key = self._state_key()
            self._candidate_error = f"the {self.size_word} must be positive and finite"
            return f"{self.name}: {self._candidate_error} (got {_num(value)})", False
        if option.name == self.size_option:
            # MEASURED filletedge.htm: NextRadius specifies the NEXT edge's radius.
            # Existing laws (and therefore the candidate key) do not change here.
            return f"{self.name}: next edge {self.size_word} {_num(value)}", False
        elif (option.name == "Preview" and value and self._edge_points
              and self._candidate_key != self._state_key()):
            self._refresh_candidate(ctx)
        return super().on_option_set(option, value, ctx)

    def _sync_from_native(self, reply, ctx):
        """Sync UI-mirror state (prompt_segments, Preview, TrimAndJoin, phase) from native reply."""
        prompt = reply.prompt or ""
        msg = reply.message or ""
        if prompt.startswith(f"{self.size_prompt} <"):
            self.pending_option = next(o for o in self.options if o.name == self.size_option)
        else:
            self.pending_option = None
        if prompt.startswith("Select edges to "):
            self.phase = self.SELECT_EDGES
        elif prompt.startswith("Select "):
            self.phase = self.EDIT_HANDLES
            if self._candidate_key != self._state_key():
                self._refresh_candidate(ctx)
        prefix = f"{self.name}: "
        if msg.startswith(prefix):
            tail = msg[len(prefix):]
            if tail.startswith(f"next edge {self.size_word} "):
                self.opt[self.size_option] = float(tail.rsplit(" ", 1)[-1])
            elif tail.startswith(f"the {self.size_word} must be positive and finite"):
                self.opt[self.size_option] = 1.0
                self._invalidate_candidate()
                self._clear_sections()
                self._candidate_key = self._state_key()
                self._candidate_error = f"the {self.size_word} must be positive and finite"
            elif "=" in tail:
                opt_name, opt_val = tail.split("=", 1)
                if opt_name in (self.show_option, "Preview", "TrimAndJoin") and opt_val in ("Yes", "No"):
                    val = opt_val == "Yes"
                    self.opt[opt_name] = val
                    if opt_name == "TrimAndJoin":
                        self._invalidate_candidate()
                    if self.opt["Preview"] and self._edge_points and self._candidate_key != self._state_key():
                        self._refresh_candidate(ctx)

    def _apply_native_effect(self, ctx, reply):
        """Execute the claimed native bevel effect inside one Undo boundary."""
        session = self._native
        try:
            if reply.effect_kind != self._native_effect:
                raise native_command.CommandError(f"unexpected effect {reply.effect_kind}")
            owner = session.effect_names(reply)[0]
            if not self._owner_is_current(ctx):
                self._invalidate_candidate()
                self._clear_sections()
                done = session.resolve(
                    reply, native_command.FAILED_OUTCOME, _bevel_revision(ctx),
                    "the source document object changed",
                )
                return done.message, True
            geom = ctx.geom_by_name(owner)
            if not isinstance(geom, (r3.Brep, r3.Extrusion)):
                done = session.resolve(
                    reply, native_command.FAILED_OUTCOME, _bevel_revision(ctx),
                    f"{owner!r} is not a polysurface",
                )
                return done.message, True
            if self._candidate_key != self._state_key():
                self._refresh_candidate(ctx)
            out = self._candidate
            if out is None:
                why = self._candidate_error or "the kernel declined"
                done = session.resolve(
                    reply, native_command.FAILED_OUTCOME, _bevel_revision(ctx), why,
                )
                return done.message, True
            try:
                plan = native_bevel_options.plan_trim_and_join(
                    bool(self.opt["TrimAndJoin"]),
                    self._edit_target_name is not None,
                    bool(self.chamfer),
                    len(self._edge_points),
                )
            except ValueError as exc:
                done = session.resolve(
                    reply, native_command.FAILED_OUTCOME, _bevel_revision(ctx), str(exc),
                )
                return done.message, True
            has_undo = hasattr(ctx, "undo") and callable(getattr(ctx, "begin_undo", None))
            owns = has_undo and not ctx.undo.recording
            baseline = ctx.model.snapshot() if has_undo and hasattr(ctx.model, "snapshot") else None
            rollback = ctx.model.rollback_scope() if has_undo and hasattr(ctx.model, "rollback_scope") else None
            if has_undo:
                ctx.begin_undo(self.name)
            try:
                if plan["keep_previous_selection"]:
                    self._record_previous_selection()
                if plan["replace_input"]:
                    display = _replace(ctx, owner, out, self.past)
                else:
                    layer = commands._layer_index_of(ctx, owner)
                    _, display = ctx.add_geometry(out, self.past, layer)
                done = session.resolve(
                    reply, native_command.APPLIED, _bevel_revision(ctx), display,
                )
                if has_undo:
                    ctx.end_undo()
            except BaseException:
                try:
                    if baseline is not None and callable(getattr(ctx, "_restore_document", None)):
                        ctx.model.validate_restore(baseline)
                        ctx._restore_document(baseline, rollback)
                finally:
                    if has_undo and ctx.undo.recording:
                        ctx.undo.abandon() if owns else ctx.end_undo()
                raise
            finally:
                if rollback is not None:
                    rollback.release()
            return done.message, True
        finally:
            self._close_native()

    def _feed(self, text, ctx):
        raw = (text or "").strip()
        if self.handle_input_active():
            if not self._handle_input_is_current(ctx):
                self.cancel_handle_input(ctx)
                return f"{self.name}: the handle or source document object changed", False
            session = self._handle_input
            try:
                radius = (commands.parse_number(raw) if raw
                          else session["pair"][session["id"][2] or 0])
                if not math.isfinite(radius) or radius <= 0:
                    raise ValueError("not finite and positive")
            except (ValueError, OverflowError):
                match = opts.match(raw, self._handle_input_options, self.opt)
                if match.status == opts.BRANCH:
                    return f"{self.name}: {match.option.name} is not implemented yet", False
                if match.status != opts.NONE:
                    return match.message, False
                # Keep the subprompt, but never leave a successful pre-typo candidate
                # available for a subsequent release/commit. Escape still has the snapshot.
                return self.set_handle_radius(session["id"], float("nan"), ctx)
            result = self.set_handle_radius(session["id"], radius, ctx)
            if self._candidate is not None:
                self.finish_handle_input()
            return result
        if self._owner_name is not None and not self._owner_is_current(ctx):
            self._invalidate_candidate()
            self._clear_sections()
            self._close_native()
            return f"{self.name}: the source document object changed. Nothing was changed.", True
        if self._session(ctx) is not None:
            kind = native_command.INPUT_TEXT if raw else native_command.INPUT_ENTER
            try:
                reply = self._native.feed(
                    kind, raw if raw else "", _bevel_revision(ctx),
                    _bevel_cplane(self, ctx), _bevel_unit(),
                )
            except native_command.Unsupported:
                self._close_native()
                self._handed_off = True
            else:
                if reply.transition == native_command.EFFECT:
                    return self._apply_native_effect(ctx, reply)
                if reply.transition == native_command.PROMPT:
                    self._sync_from_native(reply, ctx)
                    return reply.message, False
                self._close_native()
                return reply.message, True
        if self.pending_option is not None:
            return super()._feed(raw, ctx)
        if self._edit_mode:
            if raw:
                return self._begin_edit_target(raw, ctx)
            selected = list(ctx.selected_objects()) if hasattr(ctx, "selected_objects") else []
            if len(selected) == 1:
                target_name = getattr(selected[0], "name", selected[0])
                return self._begin_edit_target(target_name, ctx)
            self._edit_mode = False
            return f"{self.name}: edit cancelled; select edges to {self.verb}", False
        if raw:
            match = opts.match(raw, self.options, self.opt)
            if match.status != opts.NONE:
                return self._apply_option(match, ctx)
            return (f"{self.name}: select an edge in the viewport; whole-object and point "
                    f"input are not accepted"), False
        if self._face_edges_mode:
            self._face_edges_mode = False
            return f"{self.name}: returned to edge selection", False
        if self.phase == self.SELECT_EDGES:
            if not self._edge_points:
                return f"{self.name}: no edges selected", False
            self.phase = self.EDIT_HANDLES
            if self._candidate_key != self._state_key():
                self._refresh_candidate(ctx)
            return f"Edit {self.size_word} handles, then press Enter to accept", False
        return self.execute(ctx)

    def _record_previous_selection(self):
        """OURS: Record the single most recent non-empty edge selection (commit or cancel)."""
        if self._edge_points and self._owner_name is not None:
            _EdgeBevelCmd._previous_selection = {
                "document": self._owner_document,
                "owner_id": self._owner_id,
                "owner_name": self._owner_name,
                "edges": tuple(self._edge_points),
            }

    def on_cancel(self):
        """OURS: Preserve the selected edge set for PreviousEdgeSelection on cancel."""
        try:
            if self._edit_target_name is None:
                self._record_previous_selection()
        finally:
            self._close_native()

    def execute(self, ctx):
        if self.handle_input_active():
            return f"{self.name}: finish the active handle input first", False
        if not self._owner_is_current(ctx):
            self._invalidate_candidate()
            self._clear_sections()
            return f"{self.name}: the source document object changed. Nothing was changed.", True
        name, geom = self._solid(ctx)
        if not isinstance(geom, (r3.Brep, r3.Extrusion)):
            return f"{self.name}: {name!r} is not a polysurface", True
        if not self._edge_points:
            return f"{self.name}: no edges selected -- nothing changed", True
        if self._candidate_key != self._state_key():
            self._refresh_candidate(ctx)
        out = self._candidate
        sizes = {radius for pair in self._edge_radii.values() for radius in pair}
        size_text = (_num(min(sizes)) if len(sizes) == 1 else
                     f"{_num(min(sizes))}..{_num(max(sizes))}")
        if out is None:
            why = self._candidate_error or "the kernel declined"
            return (f"{self.name}: unable to {self.verb} {name} at {self.size_word} "
                    f"{size_text} -- {why}. Nothing was changed."), True
        try:
            plan = native_bevel_options.plan_trim_and_join(
                bool(self.opt["TrimAndJoin"]),
                self._edit_target_name is not None,
                bool(self.chamfer),
                len(self._edge_points),
            )
        except ValueError as exc:
            return f"{self.name}: {exc}. Nothing was changed.", True
        if plan["keep_previous_selection"]:
            self._record_previous_selection()
        if plan["replace_input"]:
            display = _replace(ctx, name, out, self.past)
        else:
            layer = commands._layer_index_of(ctx, name)
            _, display = ctx.add_geometry(out, self.past, layer)
        return (f"{self.past} {len(self._edge_points)} edge(s) of {name} at "
                f"{self.size_word} {size_text}: {display}"), True


def _not_built(names):
    return tuple(opts.Option(n, opts.MODE, help="Not implemented yet.") for n in names)


#: ChainEdges sub-options. They are offered only while ChainEdges is open.
_CHAIN_SUBOPTIONS = ("AutoChain", "ChainContinuity", "Direction", "AngleTolerance",
                     "GapTolerance")


def _chain_options():
    return (
        opts.Option("ChainEdges", opts.MODE,
                    help="Chain each picked edge through the edges connected to it."),
        opts.Option("AutoChain", opts.TOGGLE, default=True,
                    help="Yes: a picked edge adds its whole chain. No: single edges "
                         "(double-click chaining is not implemented yet)."),
        opts.Option("ChainContinuity", opts.ENUM, default="Tangency",
                    choices=("Position", "Tangency", "Curvature"),
                    help="Continuity required between chained edges. Curvature is not "
                         "implemented yet."),
        opts.Option("Direction", opts.ENUM, default="Both",
                    choices=("Forward", "Backward", "Both"),
                    help="Chain from the picked edge's last end, first end, or both."),
        opts.Option("AngleTolerance", opts.VALUE, value_kind="number",
                    help="Tangency: largest angle in degrees still counted as continuous. "
                         "Default: the document angle tolerance."),
        opts.Option("GapTolerance", opts.VALUE, value_kind="number",
                    help="Largest gap in model units that chaining bridges. Default: the "
                         "document absolute tolerance."),
    )


def _document_angle_deg(ctx):
    """The document's angle tolerance in degrees (the reference application's default is one degree)."""
    try:
        return math.degrees(float(ctx.model.file.Settings.ModelAngleToleranceRadians))
    except (AttributeError, TypeError, ValueError):
        return 1.0


def _edge_options(show_name, size_name, size_help):
    return (
        opts.Option(show_name, opts.TOGGLE, default=True,
                    help="Show size handles in the viewport."),
        opts.Option(size_name, opts.VALUE, default=1.0, value_kind="number", help=size_help),
    ) + _chain_options() + (
        opts.Option("FaceEdges", opts.MODE,
                    help="Select all non-seam edges of a picked face."),
        opts.Option("PreviousEdgeSelection", opts.MODE,
                    help="Reselect edges from the previous FilletEdge or ChamferEdge operation."),
        opts.Option("Preview", opts.TOGGLE, default=False,
                    help="Display the cached exact result while editing."),
        opts.Option("Edit", opts.MODE,
                    help="Edit an existing recipe-backed filleted or chamfered solid."),
        # OURS: TrimAndJoin=No leaves the input solid untouched and extracts the newly
        # generated bevel/corner faces as trimmed to corner intersections (rather than
        # extending them to untrimmed surfaces).
        opts.Option("TrimAndJoin", opts.TOGGLE, default=True,
                    help="Yes: trim and join into a solid. No: keep the input solid untouched "
                         "and add the generated bevel/corner faces (trimmed to corner "
                         "intersections, not extended to untrimmed surfaces)."),
    ) + _not_built(("History",)) + (
        opts.Option("SelectEdges", opts.MODE,
                    help="Return to edge selection after it has been closed."),
    )


class FilletEdgeCmd(_EdgeBevelCmd):
    __doc__ = _EdgeBevelCmd.__doc__
    name = "FilletEdge"
    description = "Round the picked edges of a solid with an exact rolling-ball fillet."
    _native_command_id = native_command.COMMAND_FILLET_EDGE
    _native_effect = native_command.EFFECT_FILLET_EDGES
    options = _edge_options("ShowRadius", "NextRadius",
                            "Specifies the radius for the next edge.")


class ChamferEdgeCmd(_EdgeBevelCmd):
    __doc__ = _EdgeBevelCmd.__doc__
    name = "ChamferEdge"
    description = "Bevel the picked edges of a solid with an exact flat chamfer."
    chamfer = True
    verb = "chamfer"
    past = "Chamfered"
    size_option = "NextChamferDistance"
    size_prompt = "Chamfer distance"
    size_word = "distance"
    show_option = "ShowChamferDistance"
    _native_command_id = native_command.COMMAND_CHAMFER_EDGE
    _native_effect = native_command.EFFECT_CHAMFER_EDGES
    options = _edge_options("ShowChamferDistance", "NextChamferDistance",
                            "Specifies the chamfer distance for the next edge.")


# ---------------------------------------------------------------------------
# Cap
# ---------------------------------------------------------------------------

def _count_msg(n, one, many):
    return one if n == 1 else many.replace("%d", str(n))


def _replace_cap(ctx, name, geom):
    """Stage the exact result before consumption; rollback only owned allocations."""
    from . import selection_state
    model, file = ctx.model, ctx.model.file
    source_id = model.object_id_by_name(name)
    source = file.Objects.FindId(source_id)
    witness = source.Geometry.Encode(), source.Attributes.Encode()
    display = ctx.object_by_name(name)
    display_mesh = display.data if display is not None else None
    rollback = kernel.master_rollback()       # the baseline's exact masters
    baseline = model.baseline(rollback)
    record = ctx.undo._open
    before = record.before if record is not None else None
    counter = ctx.counters.get("Capped", 0)
    created_before = selection_state.last_created(model)
    staged = None
    staged_display = staged_mesh = None

    def check():
        current = file.Objects.FindId(source_id)
        if (ctx.model is not model or model.file is not file or current is None
                or (current.Geometry.Encode(), current.Attributes.Encode()) != witness
                or ctx.object_by_name(name) != display
                or (display is not None and display.data != display_mesh)):
            raise RuntimeError("Cap input/document changed during publication; input kept")

    try:
        staged = commands.JoinCmd()._add_and_consume(
            ctx, [name], geom, True, check=check, base_name="Capped")
        staged_display = ctx.object_by_name(staged[1])
        staged_mesh = staged_display.data if staged_display is not None else None
        check()
        # Trigger fallible document hooks while the input still exists.
        model._will_change()
        check()
    except Exception:
        if staged is not None:
            if staged_display is not None:
                ctx._remove_publication_allocations({"objects": [staged_display],
                                                     "meshes": [staged_mesh] if staged_mesh is not None else []})
            file.Objects.Delete(staged[0])
            if ctx.counters.get("Capped") == counter + 1:
                if counter:
                    ctx.counters["Capped"] = counter
                else:
                    ctx.counters.pop("Capped", None)
            if staged[1] not in created_before:
                selection_state.remove_created(model, (staged[1],))
        if record is not None and ctx.undo._open is record:
            if before is not None:
                record.before = before
            elif model.file is file and not ctx._same_publication_document(baseline, model.snapshot()):
                record.before, record.name = baseline, "External change during Cap"
            else:
                record.before = None
        raise
    finally:
        rollback.release()
    if display is not None:
        commands._remove_object_from_scene(display)
    file.Objects.Delete(source_id)
    return staged[1]


class CapCmd(Command):
    """Fill planar openings with exact planar faces.

    ``bridge.cap_planar_holes_occt`` preserves existing surfaces and adds analytic plane
    faces. Objects without an exact master or recipe are refused with the kernel's reason;
    mesh capping is not implemented because it would replace surface geometry with facets.
    A successful result replaces the input object.
    """
    name = "Cap"
    description = "Close the planar holes of surfaces and polysurfaces with exact planar faces."
    steps = [("Select objects to cap:", OBJECTS_MULTI)]
    preselect_names = 1
    cancel_on_empty_set = True

    def execute(self, ctx):
        names = []
        for a in self.args:
            for n in (a if isinstance(a, (list, tuple)) else [a]):
                if n not in names:
                    names.append(n)
        occt = bridge._occt()
        capped, closed, unable, why = [], 0, 0, []
        for name in names:
            geom = ctx.geom_by_name(name)
            if isinstance(geom, r3.Mesh):
                unable += 1
                why.append(f"{name}: capping a mesh is not implemented yet")
                continue
            if not isinstance(geom, (r3.Brep, r3.Extrusion)):
                unable += 1
                why.append(f"{name}: not a surface or polysurface")
                continue
            operand = kernel.master_of(geom) if occt is not None and kernel is not None else None
            if operand is not None:
                was_closed = occt.is_airtight(operand)
            else:
                was_closed = bool(getattr(geom, "IsSolid", False))
            if was_closed:
                closed += 1
                continue
            out = _exact_or_none(bridge.cap_planar_holes_occt(geom, tolerance=commands._document_tolerance(ctx)))
            if out is None:
                unable += 1
                why.append(f"{name}: {bridge.last_occt_decline() or 'the result was not closed'}")
                continue
            try:
                capped.append(_replace_cap(ctx, name, out))
            except Exception as exc:
                unable += 1
                why.append(f"{name}: publication failed ({exc}); input kept")
        lines = []
        if capped:
            lines.append(f"Capped {len(capped)} object(s): {', '.join(capped)}")
        if unable:
            lines.append(_count_msg(unable, "Unable to cap one object",
                                    "Unable to cap %d objects")
                         + " (" + "; ".join(why) + ")")
        if closed:
            lines.append(_count_msg(
                closed, "Unable to cap one object that was closed prior to starting.",
                "Unable to cap %d objects that were closed prior to starting."))
        return " ".join(lines) or "Cap: nothing selected", True


# ---------------------------------------------------------------------------
# MoveFace / MoveEdge
# ---------------------------------------------------------------------------

class _MoveSubObjectCmd(Command):
    """Shared implementation of ``MoveFace`` and ``MoveEdge``.

    The solid is rebuilt exactly and replaced in place with the same name in one undo step.
    Moves that would bend unsupported faces are refused without changing the document.

    The solid is selected first and the sub-object is identified by a point on it. Face
    picks must be inside one face, while edge picks must lie on exactly one edge within
    document tolerance. One sub-object is moved per command run.
    """
    kind = "face"
    preselect_names = 1
    # MEASURED (research_preview_14 P45/P46): the first prompt picks the PART -- "Select
    # edges:" / "Select faces:". A selected edge/face (Ctrl+Shift pick, or one selected before
    # the command) answers it at once; picking the whole solid instead still works and asks
    # for a point on the part.
    accepts_subobjects = True

    def __init__(self):
        super().__init__()
        self._sub_id = None

    def _picked_parts(self, ctx):
        getter = getattr(ctx, "selected_subobjects", None)
        if not callable(getter):
            try:
                from . import ui
                getter = ui.selected_subobjects
            except Exception:  # noqa: BLE001
                getter = None
        try:
            keys = list(getter() or []) if callable(getter) else []
        except Exception:  # noqa: BLE001
            keys = []
        return [k for k in keys if str(k[1]).lower() == self.kind]

    def _take_part(self, ctx):
        """Answer the part prompt from a selected edge/face. (message, done) or None."""
        parts = self._picked_parts(ctx)
        if not parts:
            return None
        if len(parts) > 1:
            return (f"{self.name}: moving more than one {self.kind} at once is not "
                    f"implemented yet -- select one"), False
        name, _kind, index = parts[0]
        self.args = [name, None]
        self._sub_id = int(index)
        self.step_index = 2
        clearer = getattr(ctx, "clear_subobject_selection", None)
        try:
            if callable(clearer):
                clearer()
            else:
                from . import ui
                ui.clear_subobject_selection()
        except Exception:  # noqa: BLE001
            pass
        return None, False

    def begin(self, ctx):
        taken = self._take_part(ctx)
        if taken is not None:
            return taken
        return super().begin(ctx)

    def _solid(self, ctx):
        name = self.args[0] if self.args else None
        return name, (ctx.geom_by_name(name) if name else None)

    def _resolve(self, geom, point, ctx):
        raise NotImplementedError

    def pick_face(self, name, face_id, point, ctx):
        """A viewport click at MoveFace's face prompt: the face under the cursor, never
        the CPlane point behind it. None when this is not that prompt."""
        if self.kind != "face" or self.step_index != 1 or self.pending_option is not None:
            return None
        solid_name, geom = self._solid(ctx)
        if name is None:
            return f"{self.name}: there is no face of the solid under the cursor", False
        if name != solid_name:
            return f"{self.name}: that face belongs to {name}, not to {solid_name}", False
        if bridge._occt_operand(geom) is None:
            return (f"{self.name}: that object has no exact solid, so its faces cannot be "
                    f"moved. Nothing was changed."), True
        self._sub_id = int(face_id)
        # The viewport point is display-only and never stored; the exact face id is the target.
        self.args.append(None)
        self.step_index += 1
        return f"{self.kind} {self._sub_id} of {solid_name} selected", False

    def _feed(self, text, ctx):
        raw = (text or "").strip()
        if self.step_index == 0 and self.pending_option is None and not raw:
            taken = self._take_part(ctx)
            if taken is not None:
                return taken
        if self.step_index == 1 and self.pending_option is None and raw \
                and opts.match(raw, self.options, self.opt).status == opts.NONE:
            name, geom = self._solid(ctx)
            if not isinstance(geom, (r3.Brep, r3.Extrusion)):
                return f"{self.name}: {name!r} is not a polysurface", True
            try:
                point = self._parse(POINT, raw, ctx)
                self._sub_id = self._resolve(geom, point, ctx)
            except LookupError as e:
                return f"{self.name}: {e}. Nothing was changed.", True
            except ValueError as e:
                return f"{self.name}: {e}", False       # just this pick: stay
            self.args.append(point)
            self.step_index += 1
            return f"{self.kind} {self._sub_id} of {name} selected", False
        return super()._feed(text, ctx)

    def _constrain(self, vec, geom, ctx):
        """The move vector after the DirectionConstraint option, or ValueError."""
        return vec

    def _preview_parts(self, resolve):
        """``(wires, moved_points)`` for the live preview, built once per run: the solid's
        exact edges sampled to point lists, and the end points of the picked part's edges."""
        key = (self.args[0] if self.args else None, self._sub_id)
        cache = getattr(self, "_preview_cache", None)
        if cache is not None and cache[0] == key:
            return cache[1]
        result = ([], [])
        geom = resolve(key[0]) if (resolve and key[0]) else None
        occt = bridge._occt()
        if geom is not None and occt is not None and self._sub_id is not None:
            try:
                curves, _src = bridge.extract_wireframe(geom)
                wires = []
                for c in curves:
                    n = 2 if c.IsLinear() else 32
                    pts = bridge.sample_curve_xyz(c, n)
                    if pts and len(pts) >= 2:
                        wires.append(pts)
                shape = bridge._occt_operand(geom)
                parts = (occt.unique_faces(shape) if self.kind == "face"
                         else occt._unique_edges(shape))
                part = parts[int(self._sub_id) - 1]
                moved = []
                for d in occt.edge_curves(part):
                    c = bridge.curve_from_recipe(d)
                    for p in (c.PointAtStart, c.PointAtEnd):
                        moved.append((p.X, p.Y, p.Z))
                result = (wires, moved)
            except Exception:  # noqa: BLE001 -- a preview never breaks the command
                result = ([], [])
        self._preview_cache = (key, result)
        return result

    def preview_wires(self, resolve, cursor):
        """MEASURED (research_preview_14 P45 MoveEdge, P46 MoveFace): at "To point" the
        solid follows the cursor -- the picked part translated, its neighbours stretched.
        Display only and APPROXIMATE for curved neighbours: each edge touching the part is
        drawn with its displacement blended along it (exact for straight edges). The commit
        is the exact `bridge.move_subobject`."""
        if self.step_index != 3 or len(self.args) != 3:
            return []
        wires, moved = self._preview_parts(resolve)
        if not wires:
            return []
        a = self.args[2]
        vec = tuple(float(cursor[i]) - a[i] for i in range(3))
        try:
            geom = resolve(self.args[0])
            vec = self._constrain(vec, geom, None)
        except Exception:  # noqa: BLE001
            pass

        def is_moved(p):
            return any(math.dist(p, q) <= 1e-6 for q in moved)

        out = [[tuple(a), tuple(cursor)]]
        for w in wires:
            s, e = is_moved(w[0]), is_moved(w[-1])
            if not (s or e):
                out.append(w)
                continue
            n = len(w) - 1
            out.append([tuple(p[i] + vec[i] * ((1 - k / n) * s + (k / n) * e) for i in range(3))
                        for k, p in enumerate(w)])
        return out

    def _commit_move(self, ctx, name, geom, vec, *, delete_names=()):
        if max(abs(c) for c in vec) <= 0.0:
            return f"{self.name}: the move is zero -- nothing changed", True
        new = bridge.move_subobject(geom, self.kind, self._sub_id, vec)
        oid = ctx.model.object_id_by_name(name)
        note = getattr(ctx, "note_change", None)
        if callable(note):
            note(self.name)
        ctx.model.replace_geometry(oid, new)
        deleted = []
        remover = getattr(commands, "_remove_object_from_scene", None)
        for del_name in delete_names:
            if not del_name or del_name == name:
                continue
            ob = ctx.object_by_name(del_name) if hasattr(ctx, "object_by_name") else None
            if ob is not None and callable(remover):
                remover(ob)
            del_oid = ctx.model.object_id_by_name(del_name)
            if del_oid is not None and ctx.model.remove_object(del_oid):
                deleted.append(del_name)
        try:
            if not bridge.rebuild_object_mesh(name, new) and hasattr(ctx, "rebuild_display"):
                ctx.rebuild_display()
        except ImportError:
            pass                                       # headless: no display to update
        try:
            from . import ui

            ui.invalidate_snap_cache()
        except Exception:  # noqa: BLE001
            pass
        suffix = f" (deleted boundary {', '.join(deleted)})" if deleted else ""
        return (f"Moved {self.kind} {self._sub_id} of {name} by "
                f"{_num(vec[0])},{_num(vec[1])},{_num(vec[2])}{suffix}"), True

    def execute(self, ctx):
        name, geom = self._solid(ctx)
        if geom is None or self._sub_id is None or len(self.args) < 4:
            return f"{self.name}: nothing to move", True
        a, b = self.args[2], self.args[3]
        vec = tuple(b[i] - a[i] for i in range(3))
        from .kernel import KernelError
        try:
            vec = self._constrain(vec, geom, ctx)
            return self._commit_move(ctx, name, geom, vec)
        except (ValueError, KernelError, native_solid_constraints.NativeSolidConstraintsError) as e:
            return f"{self.name}: {e}. Nothing was changed.", True


class MoveFaceCmd(_MoveSubObjectCmd):
    __doc__ = _MoveSubObjectCmd.__doc__ + """
    DirectionConstraint: None ("The face can be moved any direction") and Normal
    ("the face can only be moved in the positive or normal direction") are both
    built; the default is None, as listed first.
    ToBoundary: OURS: supports parallel planar boundaries whose trimmed surface
    covers the translated face footprint, and translates the picked planar face
    along its outward normal to that boundary plane. Tilted/non-parallel and
    out-of-reach boundaries are refused by name without modifying the document.
    DeleteBoundary (default No): deletes the boundary object in the same Undo step.
    """
    name = "MoveFace"
    description = "Move a face of a solid; the surrounding faces follow, exactly."
    kind = "face"
    # MEASURED (research_preview_14 P46): after the face pick, "Point to move from", then
    # "To point"; a live deformed solid follows the cursor (not drawn here yet).
    steps = [("Select faces:", OBJECTS), ("Select a face:", POINT),
             ("Point to move from:", POINT), ("To point:", POINT)]
    options = (
        opts.Option("DirectionConstraint", opts.ENUM, choices=("None", "Normal"),
                    default="None", help="Restrict the move to the face normal."),
        opts.Option("ToBoundary", opts.MODE,
                    help="Move the selected face to a parallel planar boundary object or face."),
        opts.Option("DeleteBoundary", opts.TOGGLE, default=False,
                    help="Delete the boundary object after moving the face in ToBoundary mode."),
    )

    def __init__(self):
        super().__init__()
        self._to_boundary = False
        self._boundary_name = None
        self._boundary_face_id = None

    def on_mode(self, name, ctx):
        if name == "ToBoundary":
            if self._to_boundary:
                return f"{self.name}: ToBoundary mode is already active", False
            self._to_boundary = True
            self._boundary_name = None
            self._boundary_face_id = None
            self.steps = list(self.steps[:2]) + [("Select boundary object or face:", OBJECTS)]
            if self.step_index >= 2:
                self.args = list(self.args[:2])
                self.step_index = 2
            return f"{self.name}: ToBoundary mode -- select a planar boundary object or face", False
        return super().on_mode(name, ctx)

    def preview_wires(self, resolve, cursor):
        if self._to_boundary:
            return []
        return super().preview_wires(resolve, cursor)

    def _clear_picked_subobjects(self, ctx):
        clearer = getattr(ctx, "clear_subobject_selection", None)
        try:
            if callable(clearer):
                clearer()
            else:
                from . import ui
                ui.clear_subobject_selection()
        except Exception:  # noqa: BLE001
            pass

    def _accept_boundary_object(self, bname, ctx):
        bgeom = ctx.geom_by_name(bname)
        if bgeom is None:
            return f"{self.name}: no object named {bname!r}. Nothing was changed.", True
        if not isinstance(bgeom, (r3.Brep, r3.Extrusion)):
            return (f"{self.name}: boundary object {bname!r} is not a surface or "
                    f"polysurface. Nothing was changed."), True
        occt = bridge._occt()
        if occt is None:
            return f"{self.name}: moving a face requires the OCCT kernel", True
        bshape = bridge._occt_operand(bgeom)
        if bshape is not None:
            bfaces = occt.unique_faces(bshape)
            if not bfaces:
                return (f"{self.name}: boundary object {bname!r} has no faces. "
                        f"Nothing was changed."), True
            self._boundary_name = bname
            self.args.append(bname)
            self.step_index += 1
            if len(bfaces) == 1:
                self._boundary_face_id = 1
                return self.execute(ctx)
            self._boundary_face_id = None
            self.steps.append(("Select boundary face:", POINT))
            return f"Select a face on boundary object {bname}", False
        single = bridge.planar_face_shape(bgeom)
        if single is not None:
            self._boundary_name = bname
            self._boundary_face_id = 1
            self.args.append(bname)
            self.step_index += 1
            return self.execute(ctx)
        return (f"{self.name}: boundary object {bname!r} is not a planar surface or "
                f"exact solid. Nothing was changed."), True

    def pick_face(self, name, face_id, point, ctx):
        if self.step_index == 1:
            return super().pick_face(name, face_id, point, ctx)
        if not self._to_boundary or self.pending_option is not None:
            return None
        if self.step_index == 2:
            if name is None:
                return f"{self.name}: there is no boundary face under the cursor", False
            bgeom = ctx.geom_by_name(name)
            if bgeom is None or (bridge._occt_operand(bgeom) is None
                                 and bridge.planar_face_shape(bgeom) is None):
                return (f"{self.name}: that object has no exact solid or planar surface, "
                        f"so it cannot be used as a boundary. Nothing was changed."), True
            self._boundary_name = name
            self._boundary_face_id = int(face_id)
            self.args.append(name)
            self.step_index += 1
            return self._recorded(ctx, lambda: self.execute(ctx))
        if self.step_index == 3:
            if name is None:
                return f"{self.name}: there is no boundary face under the cursor", False
            if name != self._boundary_name:
                return (f"{self.name}: that face belongs to {name}, not to "
                        f"{self._boundary_name}"), False
            self._boundary_face_id = int(face_id)
            self.args.append(None)
            self.step_index += 1
            return self._recorded(ctx, lambda: self.execute(ctx))
        return None

    def _feed(self, text, ctx):
        raw = (text or "").strip()
        if (self._to_boundary and self.pending_option is None
                and self.step_index in (2, 3)
                and (not raw or opts.match(raw, self.options, self.opt).status == opts.NONE)):
            if self.step_index == 2:
                if not raw:
                    parts = self._picked_parts(ctx)
                    if len(parts) > 1:
                        return f"{self.name}: select one boundary face", False
                    if len(parts) == 1:
                        bname, _bkind, bface_id = parts[0]
                        self._clear_picked_subobjects(ctx)
                        self._boundary_name = bname
                        self._boundary_face_id = int(bface_id)
                        self.args.append(bname)
                        self.step_index += 1
                        return self.execute(ctx)
                    getter = getattr(ctx, "selected_objects", None)
                    try:
                        selected = list(getter()) if callable(getter) else []
                    except Exception:  # noqa: BLE001
                        selected = []
                    if not selected:
                        return "Nothing selected", False
                    raw = selected[0].name
                return self._accept_boundary_object(raw, ctx)
            if self.step_index == 3 and raw:
                bname = self._boundary_name
                bgeom = ctx.geom_by_name(bname)
                try:
                    point = self._parse(POINT, raw, ctx)
                    self._boundary_face_id = self._resolve(bgeom, point, ctx)
                except LookupError as e:
                    return f"{self.name}: {e}. Nothing was changed.", True
                except ValueError as e:
                    return f"{self.name}: {e}", False
                self.args.append(point)
                self.step_index += 1
                return self.execute(ctx)
        return super()._feed(text, ctx)

    def _resolve(self, geom, point, ctx):
        if bridge._occt_operand(geom) is None:
            raise LookupError(f"that object has no exact solid, so its faces cannot be moved")
        return bridge.faces_at_points(geom, [point])[0]

    def _constrain(self, vec, geom, ctx):
        if self.opt.get("DirectionConstraint") != "Normal":
            return vec
        occt = bridge._occt()
        face = occt.unique_faces(bridge._occt_operand(geom))[self._sub_id - 1]
        plane = occt.face_plane(face)
        if plane is None:
            raise ValueError("a curved face has no single normal")
        n = plane[3]
        d = sum(v * c for v, c in zip(vec, n))
        return tuple(c * d for c in n)

    @staticmethod
    def _face_anchor(occt, face, plane):
        centroid = getattr(occt, "surface_centroid", None)
        if callable(centroid):
            try:
                return tuple(float(c) for c in centroid(face))
            except Exception:  # noqa: BLE001
                pass
        return tuple(float(c) for c in plane[0])

    def _boundary_displacement(self, geom, ctx):
        occt = bridge._occt()
        shape = bridge._occt_operand(geom) if occt is not None else None
        if occt is None or shape is None:
            raise ValueError("that object has no exact solid, so its faces cannot be moved")
        faces = occt.unique_faces(shape)
        if not 1 <= int(self._sub_id) <= len(faces):
            raise ValueError(f"face {self._sub_id} is out of range")
        face = faces[int(self._sub_id) - 1]
        f_plane = occt.face_plane(face)

        bgeom = ctx.geom_by_name(self._boundary_name)
        if bgeom is None:
            raise ValueError(f"no object named {self._boundary_name!r}")
        bshape = bridge._occt_operand(bgeom)
        if bshape is not None:
            bfaces = occt.unique_faces(bshape)
            if not 1 <= int(self._boundary_face_id) <= len(bfaces):
                raise ValueError(f"boundary face {self._boundary_face_id} is out of range")
            bface = bfaces[int(self._boundary_face_id) - 1]
        elif int(self._boundary_face_id) == 1:
            bface = bridge.planar_face_shape(bgeom)
        else:
            bface = None
        b_plane = occt.face_plane(bface) if bface is not None else None

        f_origin = self._face_anchor(occt, face, f_plane) if f_plane is not None else (0.0, 0.0, 0.0)
        f_normal = tuple(float(c) for c in f_plane[3]) if f_plane is not None else (0.0, 0.0, 0.0)
        b_origin = self._face_anchor(occt, bface, b_plane) if b_plane is not None else (0.0, 0.0, 0.0)
        b_normal = tuple(float(c) for c in b_plane[3]) if b_plane is not None else (0.0, 0.0, 0.0)

        cover_fn = getattr(occt, "face_covers_translated_face", None)
        if not callable(cover_fn):
            raise ValueError("cannot verify trimmed boundary coverage without OCCT coverage support")
        vec = native_solid_constraints.move_face_to_boundary(
            f_origin,
            f_normal,
            b_origin,
            b_normal,
            face_planar=(f_plane is not None),
            boundary_planar=(b_plane is not None),
        )
        if not cover_fn(face, bface, vec):
            raise ValueError("the boundary surface does not reach the moved face footprint")
        return self._constrain(vec, geom, ctx)

    def execute(self, ctx):
        if not self._to_boundary:
            return super().execute(ctx)
        name, geom = self._solid(ctx)
        if (geom is None or self._sub_id is None
                or self._boundary_name is None or self._boundary_face_id is None):
            return f"{self.name}: nothing to move", True
        from .kernel import KernelError
        try:
            vec = self._boundary_displacement(geom, ctx)
            delete_names = (self._boundary_name,) if self.opt.get("DeleteBoundary") else ()
            return self._commit_move(ctx, name, geom, vec, delete_names=delete_names)
        except (ValueError, KernelError, native_solid_constraints.NativeSolidConstraintsError) as e:
            return f"{self.name}: {e}. Nothing was changed.", True


class MoveEdgeCmd(_MoveSubObjectCmd):
    __doc__ = _MoveSubObjectCmd.__doc__ + """
    DirectionConstraint: None, Vertical ("Restricts movement vertical to the
    construction plane"), FirstFaceNormal, SecondFaceNormal, and AverageFacesNormal.
    OURS: Adjacent faces of the picked edge are ordered deterministically by ascending
    ``unique_faces(shape)`` index (independent of viewport pick order).
    """
    name = "MoveEdge"
    description = "Move an edge of a solid; the faces on either side follow, exactly."
    kind = "edge"
    # MEASURED (research_preview_14 P45): "Point to move from", then "To point".
    steps = [("Select edges:", OBJECTS), ("Select an edge:", POINT),
             ("Point to move from:", POINT), ("To point:", POINT)]
    options = (
        opts.Option("DirectionConstraint", opts.ENUM,
                    choices=("None", "FirstFaceNormal", "SecondFaceNormal",
                             "AverageFacesNormal", "Vertical"),
                    default="None", help="Restrict the direction of the move."),
    )

    _FACE_NORMAL_MODES = ("FirstFaceNormal", "SecondFaceNormal", "AverageFacesNormal")

    def __init__(self):
        super().__init__()
        self._adjacent_face_ids = ()

    def _refresh_adjacent_face_ids(self, geom):
        self._adjacent_face_ids = ()
        if geom is None or self._sub_id is None:
            return
        occt = bridge._occt()
        shape = bridge._occt_operand(geom) if occt is not None else None
        idx_fn = getattr(occt, "edge_adjacent_face_indices", None) if occt is not None else None
        if shape is not None and callable(idx_fn):
            try:
                self._adjacent_face_ids = tuple(int(i) for i in idx_fn(shape, self._sub_id))
            except Exception:  # noqa: BLE001
                self._adjacent_face_ids = ()

    def _face_order_note(self):
        # OURS: First/Second face order follows ascending 1-based unique_faces index.
        if len(self._adjacent_face_ids) >= 2:
            return (f"first=face {self._adjacent_face_ids[0]}, "
                    f"second=face {self._adjacent_face_ids[1]}; ascending face index")
        if len(self._adjacent_face_ids) == 1:
            return f"first=face {self._adjacent_face_ids[0]}; ascending face index"
        return "first/second follow ascending face index"

    @property
    def prompt(self):
        if self.pending_option is not None:
            return super().prompt
        base = self.steps[self.step_index][0] if self.step_index < len(self.steps) else ""
        # OURS: Echo which face is "first" (ascending face index) once the edge is picked.
        if (self.step_index >= 2 and self._adjacent_face_ids
                and self.opt.get("DirectionConstraint") in self._FACE_NORMAL_MODES):
            first_tag = f" (first=face {self._adjacent_face_ids[0]})"
            base = f"{base[:-1]}{first_tag}:" if base.endswith(":") else f"{base}{first_tag}"
        return opts.format_prompt(base, self.options, self.opt)

    def on_option_set(self, option, value, ctx):
        if option.name == "DirectionConstraint" and value in self._FACE_NORMAL_MODES:
            _name, geom = self._solid(ctx)
            self._refresh_adjacent_face_ids(geom)
            return f"DirectionConstraint={value} ({self._face_order_note()})", False
        return super().on_option_set(option, value, ctx)

    def _resolve(self, geom, point, ctx):
        operand = bridge._occt_operand(geom)
        if operand is None:
            raise LookupError("that object has no exact solid, so its edges cannot be moved")
        edge_id = _edge_at(operand, point, commands._document_tolerance(ctx))
        self._sub_id = edge_id
        self._refresh_adjacent_face_ids(geom)
        return edge_id

    def pick_edge(self, name, edge_id, interior_point, action, ctx):
        """A plain viewport click on an edge at "Select edges" or "Select an edge": that
        edge, never the CPlane point behind it. The edge is identified from
        `interior_point` (a point on it) the same way as a typed pick. None declines the
        click: a later prompt, a pending option, or a Shift/Ctrl selection chord."""
        if (self.step_index not in (0, 1) or self.pending_option is not None
                or (action or "plain") != "plain"):
            return None
        solid_name = name if self.step_index == 0 else self.args[0]
        if name != solid_name:
            return f"{self.name}: that edge belongs to {name}, not to {solid_name}", False
        geom = ctx.geom_by_name(solid_name)
        if not isinstance(geom, (r3.Brep, r3.Extrusion)):
            return f"{self.name}: {solid_name!r} is not a polysurface", True
        point = tuple(float(c) for c in interior_point)
        try:
            self._sub_id = self._resolve(geom, point, ctx)
        except LookupError as e:
            return f"{self.name}: {e}. Nothing was changed.", True
        except ValueError as e:
            return f"{self.name}: {e}", False
        # The viewport point only identifies the edge and is never stored; the exact id is the target.
        self.args = [solid_name, None]
        self.step_index = 2
        return f"{self.kind} {self._sub_id} of {solid_name} selected", False

    def _constrain(self, vec, geom, ctx):
        mode = self.opt.get("DirectionConstraint")
        if mode == "Vertical":
            z = getattr(self._active_cplane(ctx), "zaxis", (0.0, 0.0, 1.0))
            z = tuple(float(c) for c in z)
            d = sum(v * c for v, c in zip(vec, z))
            return tuple(c * d for c in z)
        if mode in ("FirstFaceNormal", "SecondFaceNormal", "AverageFacesNormal"):
            if geom is None or self._sub_id is None:
                raise ValueError("no edge selected for DirectionConstraint")
            occt = bridge._occt()
            shape = bridge._occt_operand(geom) if occt is not None else None
            if occt is None or shape is None:
                raise ValueError("that object has no exact solid")
            planes = occt.edge_adjacent_face_planes(shape, self._sub_id)
            normals = [(tuple(float(c) for c in p[3]) if p is not None else None)
                       for p in planes]
            return native_solid_constraints.move_edge_constrain(mode, vec, normals)
        return vec


# ---------------------------------------------------------------------------
# Sweep1 / Sweep2
# ---------------------------------------------------------------------------

class _SweepCmd(Command):
    """Shared implementation of ``Sweep1`` and ``Sweep2``.

    One cross-section is swept along one or two rails to create a smooth OCCT-backed
    surface. Input curves are retained. Multiple cross-sections and unsupported options
    are refused by name without adding geometry.

    Rail selection is cleared before cross-section selection begins, preventing a rail
    from also being consumed as the section curve.
    """
    rails = 1
    preselect_names = 0     # rails and sections must be told apart; never guess from a set
    accepts_subobjects = True
    _refit_option_name = "RefitRail"

    def _refit_tolerance(self, ctx):
        if not bool(self.opt.get(self._refit_option_name, False)):
            return 0.0
        model = getattr(ctx, "model", None)
        tol = None
        if model is not None:
            attr = getattr(model, "absolute_tolerance", None)
            if callable(attr):
                tol = attr()
            elif attr is not None:
                tol = attr
            else:
                settings = getattr(getattr(model, "file", None), "Settings", None)
                tol = getattr(settings, "ModelAbsoluteTolerance", None)
        if tol is None:
            raise ValueError(
                f"{self._refit_option_name} requires the document's absolute tolerance"
            )
        return float(tol)

    @staticmethod
    def _selected_subobjects(ctx):
        getter = getattr(ctx, "selected_subobjects", None)
        if not callable(getter):
            try:
                from . import ui
                getter = ui.ordered_selected_subobjects
            except ImportError:
                getter = None
        try:
            return list(getter() or []) if callable(getter) else []
        except Exception:  # noqa: BLE001
            return []

    @staticmethod
    def _clear_subobjects(ctx):
        clearer = getattr(ctx, "clear_subobject_selection", None)
        if callable(clearer):
            try:
                clearer()
                return
            except Exception:  # noqa: BLE001
                pass
        try:
            from . import ui
            ui.clear_subobject_selection()
        except (ImportError, AttributeError):
            pass

    def _selection_refs(self, ctx):
        # Python only orchestrates the UI reference protocol; exact extraction belongs
        # to curve_inputs / OCCT. Preserve the getter's order, never sort by owner/id.
        selected = self._selected_subobjects(ctx)
        if selected:
            refs = [curve_inputs.reference_from_selection(item) for item in selected]
            for ref in refs:
                curve_inputs.resolve(ctx, ref)
            return list(dict.fromkeys(refs))
        getter = getattr(ctx, "selected_objects", None)
        return [obj.name for obj in (getter() or [])] if callable(getter) else []

    def _clear_selection(self, ctx):
        selector = getattr(ctx, "select_by_names", None)
        if callable(selector):
            selector([])
        self._clear_subobjects(ctx)

    def _feed_objects_step(self, text, ctx):
        try:
            refs = [text] if text else self._selection_refs(ctx)
        except curve_inputs.CurveInputError as exc:
            return f"{self.name}: {exc}", False
        if not refs:
            return "Nothing selected", False
        if len(refs) != 1:
            return f"{self.name}: select one curve, segment or surface edge for this rail", False
        self.args.append(refs[0])
        self.step_index += 1
        self._clear_selection(ctx)
        return None, False

    def _feed_objects_multi_step(self, text, ctx):
        if text:
            self._pending_multi.append(text)
            return f"{text} added -- press Enter when done", False
        try:
            # Explicit components beat stale whole-object selection, including the
            # selected parent. Typed names remain deliberate inputs, not UI mirrors.
            if self._selected_subobjects(ctx):
                refs = list(self._pending_multi) + self._selection_refs(ctx)
            else:
                refs = list(self._pending_multi) or self._selection_refs(ctx)
        except curve_inputs.CurveInputError as exc:
            return f"{self.name}: {exc}", False
        refs = list(dict.fromkeys(refs))
        if not refs:
            return "Nothing selected", False
        self._pending_multi = []
        self.args.append(refs)
        self.step_index += 1
        self._clear_selection(ctx)
        return self.execute(ctx)

    def _curves(self, ctx):
        """(rails, sections) as geometry, or a refusal string."""
        rail_names = list(self.args[:self.rails])
        section_names = [n for n in (self.args[self.rails] if len(self.args) > self.rails
                                     else []) if n not in rail_names]
        rails = []
        for i, ref in enumerate(rail_names):
            try:
                rails.append(curve_inputs.resolve(ctx, ref))
            except curve_inputs.CurveInputError as exc:
                which = ("Rail curve is not valid" if self.rails == 1 else
                         ("First", "Second")[i] + " rail curve is not valid")
                return f"{which} ({exc})"
        if not section_names:
            return "no cross-section curve was selected"
        if len(section_names) > 1:
            return (f"sweeping through {len(section_names)} cross-sections is not "
                    f"implemented yet -- one cross-section is")
        try:
            sec = curve_inputs.resolve(ctx, section_names[0])
        except curve_inputs.CurveInputError as exc:
            return f"Shape curve 1 is invalid ({exc})"
        return rails, sec

    def _build(self, rails, section, ctx=None):
        raise NotImplementedError

    def execute(self, ctx, *, resolved=None):
        got = self._curves(ctx) if resolved is None else resolved
        if isinstance(got, str):
            return f"{self.name}: {got}. Nothing was created.", True
        rails, section = got
        try:
            out = self._build(rails, section, ctx)
        except (ValueError, RuntimeError) as e:
            return f"{self.name} failed: {e}", True
        if not isinstance(out, r3.Brep) or len(out.Faces) == 0:
            return f"{self.name} failed: no surface was produced", True
        if kernel is not None:
            problem = kernel.honesty_problem(out)
            if problem or kernel.representation_of(out) == kernel.MESH_DERIVED:
                return f"{self.name} failed: {problem or 'the result is faceted'}", True
        _, display = ctx.add_geometry(out, "Sweep")
        return f"Created {display}", True


class Sweep1Cmd(_SweepCmd):
    """Sweep1 keeps the established single-section Freeform/Roadlike routes.

    Bounded multi-section Freeform accepts two to four whole curves in typed order
    or an individually accepted mouse sequence. Mouse input offers an explicit
    Align cross sections marker stage; typed entry keeps its established behavior.
    No component-generation or arbitrary profile/seam solver is available.
    """
    name = "Sweep1"
    description = "Sweep cross-section curves along one rail into a smooth surface."
    steps = [("Select rail:", OBJECTS),
             ("Select cross-section curves. Press Enter when done:", OBJECTS_MULTI)]
    options = (
        opts.Option("Freeform", opts.MODE,
                    help="The cross-section keeps its angle to the rail (the default)."),
        opts.Option("Roadlike", opts.MODE,
                    help="The cross-section rotates about a fixed axis."),
        opts.Option("RefitRail", opts.TOGGLE, default=False,
                    help="Refit the rail curve within the document's absolute tolerance."),
    ) + _not_built(("ChainEdges", "Point", "ClosedSweep", "ShapeBlending",
                    "UntrimmedMiters"))

    def __init__(self):
        super().__init__()
        self.style = "Freeform"
        self._accepted_sources = {}
        self._multi_source_errors = {}
        self._source_environment = None
        self._mouse_sequence = curve_inputs.PickSequence()
        self._pick_context_probe = None
        self._pick_context = None
        self._mouse_used = False
        self._legacy_component_mode = False
        self._aligning = False
        self._direction_cache = ()
        self._orientation_guides = ()
        self._section_reverse = None
        self._direction_error = None
        self._mixed_input_error = None
        self._alignment_selection_stamp = None

    def _capture_source(self, ctx, ref):
        # Keep the legacy component/single-section route unchanged. Components
        # cannot authorize the new branch without owner topology-generation checks.
        if ref in self._accepted_sources:
            return
        try:
            if isinstance(ref, curve_inputs.WholeCurvePick):
                owner = ctx.model.file.Objects.FindId(ref.object_id)
                curve = curve_inputs.resolve(ctx, ref)
            else:
                if not isinstance(ref, str):
                    raise ValueError("multi-section components are not implemented yet; use whole curves")
                owners = [o for o in ctx.model.file.Objects
                          if (o.Attributes.Name or "").lower() == ref.lower()]
                if len(owners) != 1:
                    raise ValueError(f"source {ref}: missing or ambiguous same-name owners")
                owner = owners[0]
                curve = curve_inputs.resolve(ctx, ref)
            if curve.IsClosed or curve.IsPeriodic:
                self._multi_source_errors[ref] = "multi-section closed/periodic sources are not implemented yet"
            self._accepted_sources[ref] = (str(owner.Attributes.Id), bridge._freeform_source_hash(curve))
        except Exception as exc:
            self._accepted_sources[ref] = str(exc)
        if self._source_environment is None:
            from .state import app_state
            model = ctx.model
            self._source_environment = (app_state, ctx, model, model.file,
                                        app_state.doc_path, model.path, self._source_settings(model))

    @staticmethod
    def _source_settings(model):
        settings = model.file.Settings
        return (settings.ModelUnitSystem, settings.ModelAbsoluteTolerance,
                settings.ModelRelativeTolerance, settings.ModelAngleToleranceRadians,
                model.current_layer_index)

    def begin_component_pick(self):
        # Preserve the existing exact single-section component route; it must not
        # participate in whole-curve chronology or claim multi-section authority.
        if self._mouse_used or self._aligning:
            return False
        self._legacy_component_mode = True
        return True

    def mouse_selection_active(self):
        return (not self._legacy_component_mode and self.step_index < 2
                and getattr(self, 'pending_option', None) is None)

    def begin_mouse_pick(self, ctx, pick, context_probe):
        # UI event orchestration only. Capture BEFORE selection callbacks can edit
        # or replace the source/document, never reconstruct identity at Enter.
        if self._pending_multi:
            self._mixed_input_error = "do not mix typed and mouse section entry; Esc and restart using one route"
            return
        self._mouse_used = True
        if self._pick_context_probe is None:
            self._pick_context_probe = context_probe
            self._pick_context = context_probe()
        if pick is not None:
            self._capture_source(ctx, pick)

    def invalidate_mouse_selection(self, reason="whole-object selection order is ambiguous; use individual picks or typed names"):
        if self._aligning:
            self._direction_error = reason
        elif self.mouse_selection_active() and not self._pending_multi:
            self._mouse_sequence.invalidate(reason)

    def observe_mouse_selection(self, ctx, pick, selected_ids, action, previous_stamp, batch=False):
        if self._pending_multi:
            return
        self._mouse_sequence.observe(pick, selected_ids, curve_inputs.selection_stamp(ctx.model),
                                     action, batch=batch, previous_stamp=previous_stamp)

    def _selection_refs(self, ctx):
        sequence = self._mouse_sequence
        if sequence.error:
            raise curve_inputs.CurveInputError(sequence.error)
        if sequence.stamp is not None:
            stamp = curve_inputs.selection_stamp(ctx.model)
            if stamp is not sequence.stamp:
                raise curve_inputs.CurveInputError("whole-object selection order is ambiguous; selection was replaced or restored")
            objects = ctx.selected_objects()
            if len(objects) > 4:
                raise curve_inputs.CurveInputError("bounded Freeform supports at most four selected sections")
            ids = [curve_inputs.display_object_id(ctx.model, obj.name) for obj in objects]
            return sequence.accepted(ids, stamp)
        return super()._selection_refs(ctx)

    def _clear_selection(self, ctx):
        super()._clear_selection(ctx)
        self._mouse_sequence = curve_inputs.PickSequence()

    def _feed_objects_step(self, text, ctx):
        if not text and self._mouse_used and self._selected_subobjects(ctx):
            return "Sweep1: interactive components are not implemented; use whole curves", False
        result = super()._feed_objects_step(text, ctx)
        if self.step_index == 1 and self.args:
            self._capture_source(ctx, self.args[0])
        return result

    def _feed_objects_multi_step(self, text, ctx):
        if not text and not self._pending_multi and (self._mouse_used or self._aligning) and self._selected_subobjects(ctx):
            return "Sweep1: interactive components are not implemented; use whole curves", False
        if self._mixed_input_error:
            return f"Sweep1: {self._mixed_input_error}", False
        if self._aligning:
            if text:
                return "Sweep1: click a direction marker to align sections; Enter to sweep or Esc to cancel", False
            return self.execute(ctx)
        if text:
            if self._mouse_sequence.picks:
                return "Sweep1: mouse sections are already accepted; use Enter or Esc before typed entry", False
            self._capture_source(ctx, text)
        elif not self._pending_multi and not self._selected_subobjects(ctx):
            try:
                refs = self._selection_refs(ctx)
            except curve_inputs.CurveInputError as exc:
                return f"Sweep1: {exc}", False
            if len(refs) > 1 and not all(isinstance(ref, curve_inputs.WholeCurvePick) for ref in refs):
                return ("Sweep1: whole-object selection order is ambiguous; type each "
                        "section name in traversal order, then press Enter"), False
            for ref in refs:
                self._capture_source(ctx, ref)
            if 2 <= len(refs) <= 4 and self.style == "Freeform" and all(
                    isinstance(ref, curve_inputs.WholeCurvePick) for ref in refs):
                return self._begin_alignment(ctx, refs)
        return super()._feed_objects_multi_step(text, ctx)

    def _begin_alignment(self, ctx, refs):
        # MEASURED Sweep1 help: Align cross sections allows direction reversal.
        # OURS: compact marker presentation, not a claim of reference dialog identity.
        # Python only snapshots exact curve endpoint/tangent API values for display.
        stack = getattr(ctx, 'undo', None)
        record = getattr(stack, '_open', None)
        previous = record.before if record is not None else None
        file = ctx.model.file
        with kernel.master_rollback() as rollback:   # the baseline's exact masters
            baseline = ctx.model.baseline(rollback)
            try:
                if record is None or not stack.enabled:
                    raise ValueError("bounded Freeform requires an active Undo record")
                _, curves = self._resolve_accepted_sources(ctx, (self.args[0], *refs))
                cache = []
                for curve in curves[1:]:
                    ends = []
                    for parameter, sign in ((curve.Domain.T0, 1.), (curve.Domain.T1, -1.)):
                        p, tangent = curve.PointAt(parameter), curve.TangentAt(parameter)
                        point = (p.X, p.Y, p.Z)
                        tip = (p.X + sign*tangent.X, p.Y + sign*tangent.Y, p.Z + sign*tangent.Z)
                        ends.append((point, tip))
                    cache.append(tuple(ends))
                self.args.append(list(refs))
                self.steps = list(self.steps) + [(
                    "Align cross sections: click direction markers. Enter to sweep:", OBJECTS_MULTI)]
                self.step_index = 2
                self._clear_selection(ctx)
                self._alignment_selection_stamp = curve_inputs.selection_stamp(ctx.model)
                self._resolve_accepted_sources(ctx, (self.args[0], *refs))
                self._direction_cache = tuple(cache)
                self._section_reverse = [False] * len(refs)
                self._aligning = True
                self._refresh_orientation_guides()
                return "Sweep1: Align cross sections -- click a marker to reverse its direction", False
            except Exception as exc:
                from .state import app_state
                return f"Sweep1: {exc}. Nothing was created.", app_state.active_command is self
            finally:
                # Selection callbacks may carry independent edits. Preserve the existing
                # rollback/history rules even though this new stage creates no geometry.
                ctx._settle_failed_publication(record, previous, file, baseline)

    def _refresh_orientation_guides(self):
        self._orientation_guides = tuple(
            (*ends[int(reverse)], str(i+1) + (' R' if reverse else ''))
            for i, (ends, reverse) in enumerate(zip(self._direction_cache, self._section_reverse)))

    def orientation_guides(self):
        return self._orientation_guides if self._aligning else ()

    def reverse_section(self, index, ctx):
        if not self._aligning or type(index) is not int or not 0 <= index < len(self._section_reverse):
            return "Sweep1: no supported section direction at this marker"
        try:
            self._resolve_accepted_sources(ctx, (self.args[0], *self.args[1]))
        except Exception as exc:
            return f"Sweep1: {exc}. Direction unchanged."
        self._section_reverse[index] = not self._section_reverse[index]
        self._refresh_orientation_guides()
        return f"Sweep1: section {index+1} direction {'reversed' if self._section_reverse[index] else 'original'}"

    def _resolve_accepted_sources(self, ctx, refs, require_freeform=True):
        from .state import app_state

        env = self._source_environment
        if env is None:
            raise ValueError("Freeform requires ordered source capture through the command")
        state, original_ctx, model, file, path, model_path, settings = env
        if (app_state is not state or state.ctx is not ctx or ctx is not original_ctx
                or state.model is not model or ctx.model is not model or model.file is not file
                or state.active_command is not self or state.doc_path != path or model.path != model_path):
            raise ValueError("stale or cancelled Freeform command/document")
        if self._alignment_selection_stamp is not None and curve_inputs.selection_stamp(model) is not self._alignment_selection_stamp:
            raise ValueError("selection changed or was restored during direction alignment")
        if self._direction_error:
            raise ValueError(self._direction_error)
        if self._pick_context_probe is not None and self._pick_context_probe() != self._pick_context:
            raise ValueError("stale Freeform pick CPlane/viewport changed")
        if self._source_settings(model) != settings or (require_freeform and self.style != "Freeform"):
            raise ValueError("Freeform units/tolerance/layer or frame style changed")
        ids, curves = [], []
        for ref in refs:
            if require_freeform and ref in self._multi_source_errors:
                raise ValueError(self._multi_source_errors[ref])
            accepted = self._accepted_sources.get(ref)
            if not isinstance(accepted, tuple):
                raise ValueError(accepted or "multi-section components are not implemented yet; use whole curves")
            oid, fingerprint = accepted
            owner = file.Objects.FindId(oid)
            if owner is None:
                raise ValueError("stale Freeform source UUID is missing")
            curve = owner.Geometry
            if bridge._freeform_source_hash(curve) != fingerprint:
                raise ValueError("stale Freeform source geometry changed after acceptance")
            ids.append(oid)
            curves.append(curve)
        if len(set(ids)) != len(ids):
            raise ValueError("Freeform requires distinct source UUIDs")
        return tuple(ids), curves

    def execute(self, ctx):
        sections = self.args[1] if len(self.args) > 1 else []
        if len(sections) <= 1:
            if self._mouse_used and len(sections) == 1:
                try:
                    _ids, curves = self._resolve_accepted_sources(
                        ctx, (self.args[0], *sections), require_freeform=False)
                except Exception as exc:
                    from .state import app_state
                    return f"Sweep1: {exc}. Nothing was created.", app_state.active_command is self
                # The builder must use the UUID/content we just validated, not
                # resolve a typed name again after a rename or name reuse.
                detached = [curve_inputs._detached(curve) for curve in curves]
                return super().execute(ctx, resolved=([detached[0]], detached[1]))
            return super().execute(ctx)
        if self.style != "Freeform" or not 2 <= len(sections) <= 4:
            return (f"Sweep1: {self.style} with {len(sections)} cross-sections is not implemented yet; "
                    "bounded Freeform supports two to four. Nothing was created."), True
        if bool(self.opt.get("RefitRail", False)):
            return ("Sweep1: RefitRail is not implemented yet "
                    "for multi-section Freeform sweeps. Nothing was created."), True
        refs = (self.args[0], *sections)
        for ref in refs:
            if not isinstance(ref, (str, curve_inputs.WholeCurvePick)):
                return "Sweep1: multi-section components are not implemented yet; use whole curves", True
            error = self._multi_source_errors.get(ref) or self._accepted_sources.get(ref)
            if isinstance(error, str):
                return f"Sweep1: {error}. Nothing was created.", True
        out = None
        master = None
        stack = getattr(ctx, "undo", None)
        record = getattr(stack, "_open", None)
        before = record.before if record is not None else None
        file = (self._source_environment[3] if self._source_environment is not None
                else ctx.model.file)
        baseline, rollback = before, None
        try:
            resolve = lambda: self._resolve_accepted_sources(ctx, refs)
            ids, curves = resolve()
            if stack is None or not stack.enabled or record is None:
                raise ValueError("bounded Freeform requires an active Undo record")
            rollback = kernel.master_rollback()     # the baseline's exact masters
            baseline = ctx.model.baseline(rollback)
            required = float(ctx.model.file.Settings.ModelAbsoluteTolerance)
            if not math.isfinite(required) or required < 1e-9:
                raise ValueError("Freeform document precision is tighter than supported [1e-9, 1e-3]")
            tolerance = min(1e-7, required)
            out = bridge.sweep1_freeform_from_sources(
                curves[0], curves[1:], source_ids=ids, resolve_sources=resolve, tolerance=tolerance,
                **({'reverse': list(self._section_reverse)} if self._section_reverse is not None else {}))
            master = kernel.master_of(out)
            resolve()
            _, display = ctx.add_geometry(out, "Sweep", publication_check=resolve)
            return f"Created {display}", True
        except Exception as exc:
            if out is not None:
                kernel.discard_master_binding(kernel.master_key_of(out), master)
            if baseline is not None:
                ctx._settle_failed_publication(record, before, file, baseline)
            from .state import app_state
            return (f"Sweep1 failed: {exc}. Nothing was created.",
                    app_state.active_command is self)
        finally:
            if rollback is not None:
                rollback.release()

    def on_mode(self, name, ctx):
        if name in ("Freeform", "Roadlike"):
            self.style = name
            return f"{self.name}: frame style {name}", False
        return super().on_mode(name, ctx)

    def active_modes(self):
        return {self.style}

    def _build(self, rails, section, ctx=None):
        from . import sweep

        return sweep.sweep1(
            rails[0],
            section,
            style=self.style,
            refit_tolerance=self._refit_tolerance(ctx),
        )


class Sweep2Cmd(_SweepCmd):
    __doc__ = _SweepCmd.__doc__ + """
    Sweep2: the section's START follows the first rail and its END the second. By default
    it scales in both height and width to span them; ``MaintainHeight=Yes`` scales width
    only. A section whose ends coincide (a closed curve) cannot span two rails, so it is
    refused.
    """
    name = "Sweep2"
    description = "Sweep a cross-section curve along two rails into a smooth surface."
    rails = 2
    _refit_option_name = "RefitRails"
    steps = [("Select first rail:", OBJECTS), ("Select second rail:", OBJECTS),
             ("Select cross-section curves. Press Enter when done:", OBJECTS_MULTI)]
    options = (
        opts.Option("MaintainHeight", opts.TOGGLE, default=False,
                    help="Scale the cross-section in width only, maintaining its height."),
        opts.Option("RefitRails", opts.TOGGLE, default=False,
                    help="Refit both rail curves within the document's absolute tolerance."),
    ) + _not_built(("ChainEdges", "Point", "ClosedSweep"))

    def _build(self, rails, section, ctx=None):
        from . import sweep

        return sweep.sweep2(
            rails[0],
            rails[1],
            section,
            maintain_height=bool(self.opt.get("MaintainHeight", False)),
            refit_tolerance=self._refit_tolerance(ctx),
        )


# ---------------------------------------------------------------------------
# Torus, Ellipsoid, TruncatedCone, Tube, Pyramid
# ---------------------------------------------------------------------------

def _frame(plane):
    """(x, y, z) unit axes of the active CPlane (world XY when there is none)."""
    if plane is None:
        return (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)
    x = tuple(float(c) for c in plane.xaxis)
    y = tuple(float(c) for c in plane.yaxis)
    z = tuple(float(c) for c in getattr(plane, "zaxis", (
        x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0])))
    return x, y, z


def _dot(a, b):
    return sum(p * q for p, q in zip(a, b))


class _PrimitiveCmd(commands.HeightAxisMixin, Command):
    """Shared body of the primitives. Each builds an EXACT OCCT solid through its
    `bridge.make_*` (master + recipe), in the ACTIVE CPlane at the picked centre, with the
    height along the CPlane normal (`HeightAxisMixin` constrains a height click to that
    axis). The direction/size options the reference CAD application has beyond the default flow are declared and
    refused: "not implemented yet", nothing built."""

    base_name = ""
    not_built = ("Vertical", "AroundCurve", "2Point", "3Point", "Tangent", "FitPoints",
                 "Diameter", "DirectionConstraint")

    def _distance_base(self):
        return self.args[0] if self.args else None      # every size is from the centre

    def _make(self, ctx, plane):
        raise NotImplementedError

    def execute(self, ctx):
        plane = self._active_cplane(ctx)
        try:
            geom = self._make(ctx, plane)
        except ValueError as e:
            return f"{self.name}: {e}", True
        _, display = ctx.add_geometry(geom, self.base_name)
        return f"Created {display}", True


def _declared(names):
    return tuple(opts.Option(n, opts.MODE, help="Not implemented yet.") for n in names)


class TorusCmd(_PrimitiveCmd):
    """Draw a torus from its centre, major radius, and cross-section radius.

    A picked cross-section radius is from the base circle. ``FixInnerDimension``
    is declared but not implemented.
    """
    name = "Torus"
    base_name = "Torus"
    description = "Draw a torus: centre, radius, second radius."
    steps = [("Center of torus:", POINT), ("Radius:", commands.DISTANCE),
             ("Second radius:", commands.DISTANCE)]
    _height_step_index = -1                     # no height step
    options = _declared(_PrimitiveCmd.not_built + ("FixInnerDimension",))

    def _parse_distance(self, text, ctx):
        if len(self.args) != 2:
            return super()._parse_distance(text, ctx)
        try:
            return commands.parse_number((text or "").strip())
        except ValueError:
            pass
        c = self.args[0]
        p = commands.parse_point((text or "").strip(), self._active_cplane(ctx), c)
        _x, _y, z = _frame(self._active_cplane(ctx))
        v = tuple(p[i] - c[i] for i in range(3))
        h = _dot(v, z)
        rho = math.sqrt(max(0.0, _dot(v, v) - h * h))
        return math.hypot(rho - float(self.args[1]), h)

    def _make(self, ctx, plane):
        center, major, minor = self.args
        return bridge.make_torus(center, float(major), float(minor), plane)


class EllipsoidCmd(_PrimitiveCmd):
    """Draw an analytic ellipsoid from the half-length of each axis.

    The first picked axis sets a direction in the construction plane, the second is
    perpendicular to it in that plane, and the third follows the plane normal. Additional
    declared construction modes are not implemented.
    """
    name = "Ellipsoid"
    base_name = "Ellipsoid"
    description = "Draw an ellipsoid: centre, then the end of each of its three axes."
    steps = [("Ellipsoid center:", POINT), ("End of first axis:", POINT),
             ("End of second axis:", commands.DISTANCE),
             ("End of third axis:", commands.DISTANCE)]
    _height_step_index = -1
    options = _declared(("Corner", "Diameter", "FromFoci", "Vertical", "AroundCurve",
                         "MarkFoci"))

    def _make(self, ctx, plane):
        center, end1, b, c = self.args
        x0, _y0, z = _frame(plane)
        v = tuple(end1[i] - center[i] for i in range(3))
        v = tuple(v[i] - _dot(v, z) * z[i] for i in range(3))       # into the CPlane
        a = math.sqrt(_dot(v, v))
        if a <= 0.0:
            raise ValueError("the first axis has no length in the construction plane")
        x = tuple(c_ / a for c_ in v)
        y = (z[1] * x[2] - z[2] * x[1], z[2] * x[0] - z[0] * x[2], z[0] * x[1] - z[1] * x[0])
        frame = types.SimpleNamespace(xaxis=x, yaxis=y, zaxis=z)
        return bridge.make_ellipsoid(center, a, float(b), float(c), frame)


class TruncatedConeCmd(_PrimitiveCmd):
    """Draw a truncated cone from base circle, height, and end-circle radius.

    The end radius is from the end circle's centre. ``Solid=No`` builds the open truncated
    cone (the single conical lateral face, both openings left open); the alternate direction
    modes are declared but not implemented.
    """
    name = "TruncatedCone"
    base_name = "TruncatedCone"
    description = "Draw a truncated cone: base centre, base radius, height, end radius."
    # MEASURED (research_all_13 note 173): "Base of truncated cone", "Radius at base",
    # "Top of truncated cone" (a top point), "Radius at top".
    steps = [("Base of truncated cone:", POINT), ("Radius at base:", commands.DISTANCE),
             ("Top of truncated cone:", commands.DISTANCE),
             ("Radius at top:", commands.DISTANCE)]
    _height_step_index = 2
    options = (opts.Option("Solid", opts.TOGGLE, default=True,
                           help="Caps the top and bottom openings or leave them open."),
               ) + _declared(_PrimitiveCmd.not_built)

    def _distance_base(self):
        if len(self.args) == 3:                       # the END radius: from the end centre
            _x, _y, z = _frame(getattr(self, "_plane", None))
            c, h = self.args[0], float(self.args[2])
            return tuple(c[i] + h * z[i] for i in range(3))
        return super()._distance_base()

    def _parse_distance(self, text, ctx):
        self._plane = self._active_cplane(ctx)
        return super()._parse_distance(text, ctx)

    def _make(self, ctx, plane):
        center, r1, h, r2 = self.args
        return bridge.make_truncated_cone(center, float(r1), float(r2), float(h), plane,
                                          solid=bool(self.opt.get("Solid", True)))


class TubeCmd(_PrimitiveCmd):
    """Draw a tube from its base centre, two wall radii, and height.

    Either radius may describe the outer wall. ``WallThickness`` and ``BothSides`` are
    declared but not implemented.
    """
    name = "Tube"
    base_name = "Tube"
    description = "Draw a tube: base centre, radius, second radius, height."
    # MEASURED (research_all_13 note 174): the second wall is asked as "Radius" too.
    steps = [("Base of tube:", POINT), ("Radius:", commands.DISTANCE),
             ("Radius:", commands.DISTANCE), ("End of tube:", commands.DISTANCE)]
    _height_step_index = 3
    options = _declared(_PrimitiveCmd.not_built + ("WallThickness", "BothSides"))

    def _make(self, ctx, plane):
        center, r1, r2, h = self.args
        if abs(float(r1) - float(r2)) <= 0.0:
            raise ValueError("the two walls have the same radius -- a tube needs a wall")
        return bridge.make_tube(center, float(r1), float(r2), float(h), plane)


class PyramidCmd(_PrimitiveCmd):
    """Draw a pyramid from a base polygon and apex height.

    A picked corner rotates the polygon to place a corner there. ``NumSides``, ``Inscribed``,
    and ``Circumscribed`` are supported, and ``Solid=No`` builds the open pyramid (no base,
    MEASURED research_all_13 note 119); alternate directions and star bases are declared
    but not implemented. ``NumSides`` defaults to 5.
    """
    name = "Pyramid"
    base_name = "Pyramid"
    description = "Draw a pyramid: base centre, corner, apex height."
    steps = [("Center of inscribed pyramid:", POINT), ("Corner of pyramid:", commands.DISTANCE),
             ("End of pyramid:", commands.DISTANCE)]
    _height_step_index = 2
    options = (opts.Option("NumSides", opts.VALUE, default=5.0, value_kind="number",
                           help="Specifies the number of sides."),
               opts.Option("Inscribed", opts.MODE, help="Corners touch the circle."),
               opts.Option("Circumscribed", opts.MODE, help="Side midpoints touch it."),
               opts.Option("Solid", opts.TOGGLE, default=True,
                           help="Fills the base with a surface to form a closed solid."),
               ) + _declared(("DirectionConstraint", "Vertical", "AroundCurve", "Star"))

    def __init__(self):
        super().__init__()
        self.inscribed = True
        self._corner = None
        self._locked_radius = None

    def _feed(self, text, ctx):
        """The corner prompt's typed-radius LOCK.

        MEASURED (research_preview_14 P02): a number typed at "Corner of pyramid" does
        not advance -- the prompt stays, the base is drawn at that radius and turns with
        the cursor, and the next pick sets only the rotation. Enter then accepts the
        locked radius at the default rotation (DERIVED from Line's measured typed-length
        commit, research_all_13 #082 item 3).
        """
        raw = (text or "").strip()
        if self.step_index != 1 or self.pending_option is not None:
            return super()._feed(text, ctx)
        if raw and self.options and opts.match(raw, self.options, self.opt).status != opts.NONE:
            return super()._feed(text, ctx)
        try:
            value = commands.parse_number(raw) if raw else None
        except ValueError:
            value = None
        if value is not None:
            if value <= 0.0:
                return f"{self.name}: the radius must be positive", False
            self._locked_radius = float(value)
            return None, False
        if self._locked_radius is None:
            return super()._feed(text, ctx)
        if raw:
            try:
                self._corner = commands.parse_point(raw, self._active_cplane(ctx),
                                                    self.args[0])
            except ValueError as e:
                return str(e), False
        else:
            self._corner = None
        self.args.append(self._locked_radius)
        self.step_index += 1
        return None, False

    def on_mode(self, name, ctx):
        if name in ("Inscribed", "Circumscribed"):
            self.inscribed = name == "Inscribed"
            self.steps[0] = (f"Center of {name.lower()} pyramid:", POINT)
            return f"{self.name}: {name}", False
        return super().on_mode(name, ctx)

    def active_modes(self):
        return {"Inscribed" if self.inscribed else "Circumscribed"}

    def on_option_set(self, option, value, ctx):
        if option.name == "NumSides" and (float(value) < 3 or float(value) != int(value)):
            self.opt["NumSides"] = option.default
            return f"{self.name}: NumSides must be a whole number >= 3", False
        return super().on_option_set(option, value, ctx)

    def _parse_distance(self, text, ctx):
        if len(self.args) == 1:
            try:
                commands.parse_number((text or "").strip())
                self._corner = None
            except ValueError:
                self._corner = commands.parse_point((text or "").strip(),
                                                    self._active_cplane(ctx), self.args[0])
        return super()._parse_distance(text, ctx)

    def _rotated_frame(self, center, plane):
        x, y, z = _frame(plane)
        if self._corner is None:
            return plane
        v = tuple(self._corner[i] - center[i] for i in range(3))
        v = tuple(v[i] - _dot(v, z) * z[i] for i in range(3))
        n = math.sqrt(_dot(v, v))
        if n <= 0.0:
            return plane
        # rhino3dm's inscribed polygon has a corner on +x and its circumscribed one
        # a side midpoint on +x, so turning +x to the pick puts the
        # corner (or the midpoint) there in both modes.
        x = tuple(c / n for c in v)
        y = (z[1] * x[2] - z[2] * x[1], z[2] * x[0] - z[0] * x[2],
             z[0] * x[1] - z[1] * x[0])
        return types.SimpleNamespace(xaxis=x, yaxis=y, zaxis=z)

    def _make(self, ctx, plane):
        center, r, h = self.args
        frame = self._rotated_frame(center, plane)
        return bridge.make_pyramid(center, float(r), int(self.opt.get("NumSides", 5)),
                                   float(h), self.inscribed, frame,
                                   solid=bool(self.opt.get("Solid", True)))


class TruncatedPyramidCmd(PyramidCmd):
    """Draw a truncated pyramid (frustum) from a base polygon, height, and top radius.

    Reuses ``PyramidCmd``'s base-polygon steps, typed-radius lock, ``NumSides``,
    ``Inscribed``/``Circumscribed``, and ``Solid=No`` (open side band).
    OURS: the top polygon has the same side count, rotation, and Inscribed/Circumscribed
    rule as the base, centred on the axis at ``height``.
    ``DirectionConstraint``, ``Vertical``, ``AroundCurve``, and ``Star`` are declared
    and refuse by name.
    """
    name = "TruncatedPyramid"
    base_name = "TruncatedPyramid"
    description = "Draw a truncated pyramid: base centre, corner, height, top radius."
    steps = [("Center of inscribed truncated pyramid:", POINT),
             ("Corner of truncated pyramid:", commands.DISTANCE),
             ("End of truncated pyramid:", commands.DISTANCE),
             ("Radius at top:", commands.DISTANCE)]
    _height_step_index = 2
    options = (opts.Option("NumSides", opts.VALUE, default=5.0, value_kind="number",
                           help="Specifies the number of sides."),
               opts.Option("Inscribed", opts.MODE, help="Corners touch the circle."),
               opts.Option("Circumscribed", opts.MODE, help="Side midpoints touch it."),
               opts.Option("Solid", opts.TOGGLE, default=True,
                           help="Fills the base and top with faces to form a closed solid."),
               ) + _declared(("DirectionConstraint", "Vertical", "AroundCurve", "Star"))

    def __init__(self):
        super().__init__()
        self.steps = list(self.steps)

    def on_mode(self, name, ctx):
        if name in ("Inscribed", "Circumscribed"):
            self.inscribed = name == "Inscribed"
            self.steps[0] = (f"Center of {name.lower()} truncated pyramid:", POINT)
            return f"{self.name}: {name}", False
        return super().on_mode(name, ctx)

    def _distance_base(self):
        if len(self.args) == 3:                       # top radius: measured from top centre
            _x, _y, z = _frame(getattr(self, "_plane", None))
            c, h = self.args[0], float(self.args[2])
            return tuple(c[i] + h * z[i] for i in range(3))
        return super()._distance_base()

    def _parse_distance(self, text, ctx):
        self._plane = self._active_cplane(ctx)
        return super()._parse_distance(text, ctx)

    def _make(self, ctx, plane):
        center, r1, h, r2 = self.args
        frame = self._rotated_frame(center, plane)
        return bridge.make_truncated_pyramid(center, float(r1), float(r2),
                                             int(self.opt.get("NumSides", 5)),
                                             float(h), self.inscribed, frame,
                                             solid=bool(self.opt.get("Solid", True)))


PROVIDED = (FilletEdgeCmd, ChamferEdgeCmd, CapCmd, Sweep1Cmd, Sweep2Cmd, MoveFaceCmd,
            MoveEdgeCmd, TorusCmd, EllipsoidCmd, TruncatedConeCmd, TubeCmd, PyramidCmd,
            TruncatedPyramidCmd)
for _cls in PROVIDED:
    _inst = _cls()
    commands.COMMANDS[_inst.name.lower()] = _inst
