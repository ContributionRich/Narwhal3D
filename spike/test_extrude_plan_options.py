#!/usr/bin/env python3
"""Isolated contracts for Rust extrude planning and ExtrudeCrv / ExtrudeSrf options.

Works identically with or without `rhino3dm` / `OCP` installed (safe for both
Windows pure-Python runs and Linux CI PURE_SUITES). Exercises the real Rust
`narwhal_pure_core` C ABI via `narwhal3d.native_extrude_plan` plus full command
option state machines for Direction, SetBasePoint, SplitAtTangents, and
ToBoundary (including toolbar macro `_ToBoundary=_Yes`).
"""
import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

try:
    import rhino3dm as _real_r3
    _HAVE_RHINO3DM = True
except ImportError:
    _real_r3 = None
    _HAVE_RHINO3DM = False

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def _load_direct(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


# Ensure narwhal3d package root exists without triggering Blender imports.
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
    sys.modules["narwhal3d"] = _pkg
else:
    _pkg = sys.modules["narwhal3d"]

native_extrude_plan = _load_direct(
    "narwhal3d.native_extrude_plan", "narwhal3d/native_extrude_plan.py"
)
setattr(_pkg, "native_extrude_plan", native_extrude_plan)

print("-- Rust native_extrude_plan C ABI --")
d_oblique = native_extrude_plan.direction_from_points((0, 0, 0), (1, 0, 1))
inv_sqrt2 = 1.0 / math.sqrt(2.0)
check(
    abs(d_oblique[0] - inv_sqrt2) < 1e-12
    and abs(d_oblique[1]) < 1e-12
    and abs(d_oblique[2] - inv_sqrt2) < 1e-12,
    f"direction_from_points normalizes (0,0,0)->(1,0,1) ({d_oblique})",
)
try:
    native_extrude_plan.direction_from_points((1, 2, 3), (1, 2, 3))
    coincide_refused = False
except ValueError as exc:
    coincide_refused = "coincide" in str(exc)
check(coincide_refused, "direction_from_points refuses coincident points")

dist_bp = native_extrude_plan.signed_distance_from_base((0, 0, 2), (9, -4, 7), (0, 0, 1))
check(abs(dist_bp - 5.0) < 1e-12, f"signed_distance_from_base measures +5 from z=2 ({dist_bp})")
dist_neg = native_extrude_plan.signed_distance_from_base((0, 0, 2), (0, 0, -1), (0, 0, 1))
check(abs(dist_neg + 3.0) < 1e-12, f"signed_distance_from_base preserves negative sign ({dist_neg})")


# ---------------------------------------------------------------------------
# Isolated ExtrudeCmd / ExtrudeSrfCmd wiring tests (works with or without rhino3dm)
# ---------------------------------------------------------------------------
class _Pt:
    def __init__(self, x, y, z):
        self.X, self.Y, self.Z = float(x), float(y), float(z)


class _Vert:
    def __init__(self, x, y, z):
        self.Location = _Pt(x, y, z)


class _StubCurve:
    def __init__(self, start=(0, 0, 0), closed=True, planar=True):
        self.PointAtStart = _Pt(*start)
        self.IsClosed = closed
        self._planar = planar

    def IsPlanar(self, tol=1e-7):
        return self._planar


class _StubBrep:
    def __init__(self, origin=(0, 0, 0)):
        self.Vertices = [_Vert(*origin)]


class _StubExtrusion:
    pass


def _run_command_wiring_tests():
    saved_sys = {}
    saved_pkg = {}
    _SENTINEL = object()

    def _install_stub(full_name, mod):
        saved_sys[full_name] = sys.modules.get(full_name, _SENTINEL)
        sys.modules[full_name] = mod
        if full_name.startswith("narwhal3d."):
            attr = full_name.split(".", 1)[1]
            saved_pkg[attr] = getattr(_pkg, attr, _SENTINEL)
            setattr(_pkg, attr, mod)

    calls = []
    stub_r3 = types.ModuleType("rhino3dm")
    stub_r3.Curve = _StubCurve
    stub_r3.Brep = _StubBrep
    stub_r3.Extrusion = _StubExtrusion
    stub_r3.Point3d = _Pt
    stub_r3.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
    stub_r3.ObjectType = types.SimpleNamespace(AnyObject=0)
    stub_r3.__getattr__ = lambda name: types.SimpleNamespace()

    stub_bridge = types.ModuleType("narwhal3d.bridge")
    stub_bridge._occt = lambda: None
    stub_bridge.profile_normal = lambda geom: (0.0, 0.0, 1.0)
    stub_bridge.planar_face_shape = lambda geom: None

    def _rec(name):
        def _fn(*args, **kwargs):
            calls.append((name, args, kwargs))
            return _StubBrep()
        return _fn

    stub_bridge.make_extrusion = _rec("make_extrusion")
    stub_bridge.extrude_curve = _rec("extrude_curve")
    stub_bridge.extrude_curve_to_boundary = _rec("extrude_curve_to_boundary")
    stub_bridge.make_extrude_srf = _rec("make_extrude_srf")
    stub_bridge.make_extrude_srf_to_boundary = _rec("make_extrude_srf_to_boundary")
    stub_bridge.make_planar_srf = lambda curves: [_StubBrep()]
    stub_bridge.LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight")
    stub_bridge.SWEEP_STYLES = ("Freeform", "Roadlike")
    stub_bridge.CURVE_EXTEND_TYPES = ("Line", "Arc", "Smooth", "Natural")
    stub_bridge.__getattr__ = lambda name: ("Default",) if name.isupper() else (lambda *a, **kw: None)

    stub_names = [
        "narwhal3d.curve_inputs",
        "narwhal3d.coil",
        "narwhal3d.conics",
        "narwhal3d.catenary",
        "narwhal3d.tween",
        "narwhal3d.handlecurve",
        "narwhal3d.nurbs_data",
        "narwhal3d.gumball",
        "narwhal3d.osnap",
        "narwhal3d.native_command",
        "narwhal3d.native_document_adapter",
        "narwhal3d.native_metadata",
        "narwhal3d.model",
        "narwhal3d.undo",
        "narwhal3d.divide",
        "narwhal3d.project",
        "narwhal3d.extend",
        "narwhal3d.trim",
        "narwhal3d.join",
        "narwhal3d.offset",
        "narwhal3d.fillet",
        "narwhal3d.rebuild",
        "narwhal3d.boolean",
        "narwhal3d.measure",
        "narwhal3d.analysis",
        "narwhal3d.nearest",
        "narwhal3d.text",
        "narwhal3d.export",
        "narwhal3d.importer",
        "narwhal3d.solid_commands",
        "narwhal3d.surface_commands",
        "narwhal3d.display_commands",
        "narwhal3d.import_commands",
        "narwhal3d.named_cplanes",
        "narwhal3d.isolate_state",
        "narwhal3d.selection_state",
        "narwhal3d.user_text",
        "narwhal3d.grid_settings",
        "narwhal3d.layer_states",
        "narwhal3d.alias_table",
        "narwhal3d.document_clipboard",
        "narwhal3d.kernel",
        "narwhal3d.kernel.occt_backend",
    ]

    try:
        # Bind rhino3dm stub regardless of _HAVE_RHINO3DM so commands.py uses deterministic types.
        _install_stub("rhino3dm", stub_r3)
        _install_stub("narwhal3d.bridge", stub_bridge)
        for nm in stub_names:
            m = types.ModuleType(nm)
            if nm == "narwhal3d.native_command":
                m.__getattr__ = lambda name: 0 if name.startswith("COMMAND_") else (lambda *a, **kw: None)
            elif nm == "narwhal3d.gumball":
                m.MODES = ("Move", "Rotate", "Scale")
                m.__getattr__ = lambda name: ("Default",) if name.isupper() else (lambda *a, **kw: None)
            else:
                m.__getattr__ = lambda name: ("Default",) if name.isupper() else (lambda *a, **kw: None)
            _install_stub(nm, m)

        # Load real cplane, coords, options, and commands.
        saved_sys["narwhal3d.cplane"] = sys.modules.get("narwhal3d.cplane", _SENTINEL)
        saved_pkg["cplane"] = getattr(_pkg, "cplane", _SENTINEL)
        cplane_mod = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
        setattr(_pkg, "cplane", cplane_mod)

        saved_sys["narwhal3d.coords"] = sys.modules.get("narwhal3d.coords", _SENTINEL)
        saved_pkg["coords"] = getattr(_pkg, "coords", _SENTINEL)
        coords_mod = _load_direct("narwhal3d.coords", "narwhal3d/coords.py")
        setattr(_pkg, "coords", coords_mod)

        saved_sys["narwhal3d.options"] = sys.modules.get("narwhal3d.options", _SENTINEL)
        saved_pkg["options"] = getattr(_pkg, "options", _SENTINEL)
        opts_mod = _load_direct("narwhal3d.options", "narwhal3d/options.py")
        setattr(_pkg, "options", opts_mod)

        saved_sys["narwhal3d.commands"] = sys.modules.get("narwhal3d.commands", _SENTINEL)
        saved_pkg["commands"] = getattr(_pkg, "commands", _SENTINEL)
        commands = _load_direct("narwhal3d.commands", "narwhal3d/commands.py")
        setattr(_pkg, "commands", commands)

        class _Ctx:
            def __init__(self, objs):
                self._objs = dict(objs)
                self.added = []
                self._undo_stack = []
                self._undo_open = False

            def begin_undo(self, label=""):
                self._undo_open = True
                self._undo_stack.append((label, dict(self._objs), list(self.added)))

            def end_undo(self):
                self._undo_open = False

            def undo_one(self):
                if not self._undo_stack:
                    return False
                _label, prev_objs, prev_added = self._undo_stack.pop()
                self._objs = prev_objs
                self.added = prev_added
                return True

            def geom_by_name(self, name):
                return self._objs.get(name)

            def add_geometry(self, geom, base_name, layer_index=None):
                nm = f"{base_name}_{len(self.added) + 1}"
                self._objs[nm] = geom
                self.added.append((nm, geom))
                return nm, nm

            def selected_objects(self):
                return []

            def active_cplane(self):
                return None

            def note_change(self, label=None):
                pass

        def _drive(cmd_cls, objs, lines):
            calls.clear()
            ctx = _Ctx(objs)
            ctx.begin_undo(cmd_cls.name)
            cmd = cmd_cls()
            msg, done = cmd.begin(ctx)
            for line in lines:
                if done:
                    break
                msg, done = cmd.feed(line, ctx)
            ctx.end_undo()
            return cmd, msg, done, ctx, list(calls)

        print("\n-- ExtrudeCrv command option wiring --")
        crv = _StubCurve(start=(0, 0, 0), closed=True, planar=True)
        bnd = _StubBrep(origin=(0, 0, 7))

        # 1. SetBasePoint shifts picked distance reference from (0,0,0) to (0,0,2)
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeCmd, {"Prof": crv}, ["Prof", "SetBasePoint", "0,0,2", "0,0,7"]
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "make_extrusion"
            and abs(rec[0][1][1] - 5.0) < 1e-12,
            f"ExtrudeCrv SetBasePoint (0,0,2) -> pick (0,0,7) yields h=5 ({rec}; {msg!r})",
        )

        # 2. SplitAtTangents=Yes routes through extrude_curve(..., split_at_tangents=True)
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeCmd, {"Prof": crv}, ["Prof", "SplitAtTangents=Yes", "4"]
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "extrude_curve"
            and rec[0][2].get("split_at_tangents") is True and rec[0][1][1] == 4.0,
            f"ExtrudeCrv SplitAtTangents=Yes forwards flag ({rec}; {msg!r})",
        )

        # 3. ToBoundary routes through extrude_curve_to_boundary
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeCmd, {"Prof": crv, "Wall": bnd}, ["Prof", "ToBoundary", "Wall"]
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "extrude_curve_to_boundary"
            and rec[0][1][1] is bnd,
            f"ExtrudeCrv ToBoundary routes to extrude_curve_to_boundary ({rec}; {msg!r})",
        )

        # 4. ToBoundary refuses BothSides=Yes without document change
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeCmd, {"Prof": crv, "Wall": bnd},
            ["Prof", "BothSides=Yes", "ToBoundary", "Wall"],
        )
        check(
            done and not ctx.added and "BothSides" in (msg or ""),
            f"ExtrudeCrv ToBoundary + BothSides=Yes refused cleanly ({msg!r})",
        )

        # 5. Toolbar macro _ToBoundary=_Yes works on ExtrudeCrv
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeCmd, {"Prof": crv, "Wall": bnd},
            ["Prof", "_ToBoundary=_Yes", "Wall"],
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "extrude_curve_to_boundary",
            f"ExtrudeCrv macro _ToBoundary=_Yes works ({rec}; {msg!r})",
        )

        print("\n-- ExtrudeSrf command option wiring --")
        srf = _StubBrep(origin=(0, 0, 0))

        # 6. ExtrudeSrf Direction (0,0,0)->(1,0,1), distance 4
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeSrfCmd, {"Srf": srf},
            ["Srf", "Direction", "0,0,0", "1,0,1", "Solid=Yes", "4"],
        )
        d_got = rec[0][2].get("direction") if rec else None
        check(
            done and len(rec) == 1 and rec[0][0] == "make_extrude_srf"
            and d_got is not None
            and abs(d_got[0] - inv_sqrt2) < 1e-12 and abs(d_got[2] - inv_sqrt2) < 1e-12
            and rec[0][2].get("solid") is True and rec[0][1][1] == 4.0,
            f"ExtrudeSrf Direction passes normalized oblique axis ({d_got}; {msg!r})",
        )

        # 7. ExtrudeSrf SetBasePoint (0,0,3) -> pick (0,0,8) gives d=5
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeSrfCmd, {"Srf": srf},
            ["Srf", "SetBasePoint", "0,0,3", "0,0,8"],
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "make_extrude_srf"
            and abs(rec[0][1][1] - 5.0) < 1e-12,
            f"ExtrudeSrf SetBasePoint measures distance from custom base ({rec}; {msg!r})",
        )

        # 8. ExtrudeSrf SplitAtTangents=Yes forwards flag
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeSrfCmd, {"Srf": srf},
            ["Srf", "SplitAtTangents=Yes", "3"],
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "make_extrude_srf"
            and rec[0][2].get("split_at_tangents") is True,
            f"ExtrudeSrf SplitAtTangents=Yes forwards flag ({rec}; {msg!r})",
        )

        # 9. ExtrudeSrf ToBoundary + toolbar macro _ToBoundary=_Yes
        cmd, msg, done, ctx, rec = _drive(
            commands.ExtrudeSrfCmd, {"Srf": srf, "Wall": bnd},
            ["Srf", "_ToBoundary=_Yes", "Wall"],
        )
        check(
            done and len(rec) == 1 and rec[0][0] == "make_extrude_srf_to_boundary"
            and rec[0][1][1] is bnd,
            f"ExtrudeSrf macro _ToBoundary=_Yes routes to make_extrude_srf_to_boundary ({rec}; {msg!r})",
        )

        # 10. ExtrudeSrf Direction + SetBasePoint combined axis_constraint
        cmd = commands.ExtrudeSrfCmd()
        ctx = _Ctx({"Srf": srf})
        cmd.begin(ctx)
        cmd.feed("Srf", ctx)
        cmd.feed("Direction", ctx)
        cmd.feed("0,0,0", ctx)
        cmd.feed("0,1,0", ctx)
        cmd.feed("SetBasePoint", ctx)
        cmd.feed("0,2,0", ctx)
        ax = cmd.axis_constraint(None, resolve=ctx.geom_by_name)
        check(
            ax == ((0.0, 2.0, 0.0), (0.0, 1.0, 0.0)),
            f"ExtrudeSrf Direction + SetBasePoint axis_constraint matches ({ax})",
        )

        # 11. B3 regression: mid-Direction SetBasePoint refused without corrupting steps/args
        for label, cls, obj_name, obj in (
            ("ExtrudeCrv", commands.ExtrudeCmd, "Prof", crv),
            ("ExtrudeSrf", commands.ExtrudeSrfCmd, "Srf", srf),
        ):
            calls.clear()
            ctx = _Ctx({obj_name: obj})
            cmd = cls()
            cmd.begin(ctx)
            cmd.feed(obj_name, ctx)
            cmd.feed("Direction", ctx)
            cmd.feed("0,0,0", ctx)
            msg_mid, done_mid = cmd.feed("SetBasePoint", ctx)
            check(
                not done_mid and "finish picking Direction" in (msg_mid or ""),
                f"{label} refuses SetBasePoint mid-Direction ({msg_mid!r})",
            )
            msg_d2, done_d2 = cmd.feed("1,0,1", ctx)
            msg_fin, done_fin = cmd.feed("4", ctx)
            d_fin = calls[0][2].get("direction") if calls else None
            check(
                done_fin and len(calls) == 1 and d_fin is not None
                and abs(d_fin[0] - inv_sqrt2) < 1e-12 and abs(d_fin[2] - inv_sqrt2) < 1e-12,
                f"{label} completes Direction cleanly after refused mid-Direction SetBasePoint ({d_fin}; {msg_fin!r})",
            )

        # 12. B3 regression: repeated pending SetBasePoint refused without duplicating steps
        for label, cls, obj_name, obj in (
            ("ExtrudeCrv", commands.ExtrudeCmd, "Prof", crv),
            ("ExtrudeSrf", commands.ExtrudeSrfCmd, "Srf", srf),
        ):
            ctx = _Ctx({obj_name: obj})
            cmd = cls()
            cmd.begin(ctx)
            cmd.feed(obj_name, ctx)
            cmd.feed("SetBasePoint", ctx)
            step_count = len(cmd.steps)
            msg_rep, done_rep = cmd.feed("SetBasePoint", ctx)
            check(
                not done_rep and "pick the base point first" in (msg_rep or "")
                and len(cmd.steps) == step_count,
                f"{label} refuses duplicate pending SetBasePoint ({msg_rep!r})",
            )

        # 13. B3 regression: pending SetBasePoint -> ToBoundary strips base-point step cleanly
        for label, cls, obj_name, obj, expected_fn in (
            ("ExtrudeCrv", commands.ExtrudeCmd, "Prof", crv, "extrude_curve_to_boundary"),
            ("ExtrudeSrf", commands.ExtrudeSrfCmd, "Srf", srf, "make_extrude_srf_to_boundary"),
        ):
            cmd, msg, done, ctx, rec = _drive(
                cls, {obj_name: obj, "Wall": bnd},
                [obj_name, "SetBasePoint", "ToBoundary", "Wall"],
            )
            check(
                done and len(rec) == 1 and rec[0][0] == expected_fn
                and len(ctx.added) == 1 and ctx.undo_one() and len(ctx.added) == 0,
                f"{label} SetBasePoint -> ToBoundary strips pending base step and reverts in 1 Undo ({rec}; {msg!r})",
            )
    finally:
        for full_name, old in saved_sys.items():
            if old is _SENTINEL:
                sys.modules.pop(full_name, None)
            else:
                sys.modules[full_name] = old
        for attr, old in saved_pkg.items():
            if old is _SENTINEL:
                if hasattr(_pkg, attr):
                    delattr(_pkg, attr)
            else:
                setattr(_pkg, attr, old)


_run_command_wiring_tests()


def _run_native_extrude_session_tests():
    """Exercise the real Rust command_core ExtrudeCrv session (#229) through ExtrudeCmd."""
    if not os.environ.get("NARWHAL_APPLICATION_CORE"):
        return
    print("\n-- ExtrudeCrv native command_core session (#229) --")
    saved_sys = {}
    saved_pkg = {}
    _SENTINEL = object()

    def _install_stub(full_name, mod):
        saved_sys[full_name] = sys.modules.get(full_name, _SENTINEL)
        sys.modules[full_name] = mod
        if full_name.startswith("narwhal3d."):
            attr = full_name.split(".", 1)[1]
            saved_pkg[attr] = getattr(_pkg, attr, _SENTINEL)
            setattr(_pkg, attr, mod)

    calls = []
    fail_with = [None]
    stub_r3 = types.ModuleType("rhino3dm")
    stub_r3.Curve = _StubCurve
    stub_r3.Brep = _StubBrep
    stub_r3.Extrusion = _StubExtrusion
    stub_r3.Point3d = _Pt
    stub_r3.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
    stub_r3.ObjectType = types.SimpleNamespace(AnyObject=0)
    stub_r3.__getattr__ = lambda name: types.SimpleNamespace()

    stub_bridge = types.ModuleType("narwhal3d.bridge")
    stub_bridge._occt = lambda: None
    stub_bridge.profile_normal = lambda geom: (0.0, 0.0, 1.0)
    stub_bridge.planar_face_shape = lambda geom: None

    def _rec(name):
        def _fn(*args, **kwargs):
            if fail_with[0] is not None:
                raise ValueError(fail_with[0])
            calls.append((name, args, kwargs))
            return _StubBrep()
        return _fn

    stub_bridge.make_extrusion = _rec("make_extrusion")
    stub_bridge.extrude_curve = _rec("extrude_curve")
    stub_bridge.extrude_curve_to_boundary = _rec("extrude_curve_to_boundary")
    stub_bridge.make_extrude_srf = _rec("make_extrude_srf")
    stub_bridge.make_extrude_srf_to_boundary = _rec("make_extrude_srf_to_boundary")
    stub_bridge.make_planar_srf = lambda curves: [_StubBrep()]
    stub_bridge.LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight")
    stub_bridge.SWEEP_STYLES = ("Freeform", "Roadlike")
    stub_bridge.CURVE_EXTEND_TYPES = ("Line", "Arc", "Smooth", "Natural")
    stub_bridge.__getattr__ = lambda name: ("Default",) if name.isupper() else (lambda *a, **kw: None)

    stub_names = [
        "narwhal3d.curve_inputs", "narwhal3d.coil", "narwhal3d.conics",
        "narwhal3d.catenary", "narwhal3d.tween", "narwhal3d.handlecurve",
        "narwhal3d.nurbs_data", "narwhal3d.gumball", "narwhal3d.osnap",
        "narwhal3d.native_document_adapter", "narwhal3d.native_metadata",
        "narwhal3d.model", "narwhal3d.undo", "narwhal3d.divide",
        "narwhal3d.project", "narwhal3d.extend", "narwhal3d.trim",
        "narwhal3d.join", "narwhal3d.offset", "narwhal3d.fillet",
        "narwhal3d.rebuild", "narwhal3d.boolean", "narwhal3d.measure",
        "narwhal3d.analysis", "narwhal3d.nearest", "narwhal3d.text",
        "narwhal3d.export", "narwhal3d.importer", "narwhal3d.solid_commands",
        "narwhal3d.surface_commands", "narwhal3d.display_commands",
        "narwhal3d.import_commands", "narwhal3d.named_cplanes",
        "narwhal3d.isolate_state", "narwhal3d.selection_state",
        "narwhal3d.user_text", "narwhal3d.grid_settings",
        "narwhal3d.layer_states", "narwhal3d.alias_table",
        "narwhal3d.document_clipboard", "narwhal3d.kernel",
        "narwhal3d.kernel.occt_backend",
    ]
    try:
        _install_stub("rhino3dm", stub_r3)
        _install_stub("narwhal3d.bridge", stub_bridge)
        for nm in stub_names:
            m = types.ModuleType(nm)
            if nm == "narwhal3d.gumball":
                m.MODES = ("Move", "Rotate", "Scale")
            if nm == "narwhal3d.kernel":
                m.KernelError = type("KernelError", (RuntimeError,), {})
            m.__getattr__ = lambda name: ("Default",) if name.isupper() else (lambda *a, **kw: None)
            _install_stub(nm, m)

        for mod_name, rel in (
            ("narwhal3d.native_document_session", "narwhal3d/native_document_session.py"),
            ("narwhal3d.native_command", "narwhal3d/native_command.py"),
            ("narwhal3d.cplane", "narwhal3d/cplane.py"),
            ("narwhal3d.coords", "narwhal3d/coords.py"),
            ("narwhal3d.options", "narwhal3d/options.py"),
            ("narwhal3d.commands", "narwhal3d/commands.py"),
        ):
            saved_sys[mod_name] = sys.modules.get(mod_name, _SENTINEL)
            attr = mod_name.split(".", 1)[1]
            saved_pkg[attr] = getattr(_pkg, attr, _SENTINEL)
            loaded = _load_direct(mod_name, rel)
            setattr(_pkg, attr, loaded)

        commands = sys.modules["narwhal3d.commands"]

        class _Undo:
            def __init__(self):
                self.recording = False
                self._open = None
                self.captured = False
                self.stack = []
                self.redo_stack = []

            def abandon(self):
                self.recording = False
                self._open = None

        class _Model:
            def __init__(self, objs):
                self.objs = dict(objs)
                self.rev = 1

            def object_registry_revision(self):
                return {"revision": self.rev, "owner": 1}

            def snapshot(self):
                return (dict(self.objs), self.rev)

            def validate_restore(self, snap):
                pass

            def object_id_by_name(self, name):
                return name if name in self.objs else None

            def remove_object(self, oid):
                if oid in self.objs:
                    del self.objs[oid]
                    self.rev += 1

        class _NativeCtx:
            def __init__(self, objs, selected=()):
                self.model = _Model(objs)
                self.undo = _Undo()
                self.counters = {}
                self.added = []
                self._selected = list(selected)

            def begin_undo(self, label=""):
                self.undo.recording = True
                self.undo.captured = False
                self.undo._open = types.SimpleNamespace(label=label, before=None)

            def note_change(self, label=None):
                rec = self.undo._open
                if self.undo.recording and rec is not None and rec.before is None:
                    rec.before = (dict(self.model.objs), list(self.added), self.model.rev)
                    self.undo.captured = True

            def end_undo(self):
                rec = self.undo._open
                self.undo.recording = False
                self.undo._open = None
                if rec is not None and rec.before is not None:
                    self.undo.stack.append((rec.label, rec.before, (dict(self.model.objs), list(self.added), self.model.rev)))
                    self.undo.redo_stack.clear()

            def undo_one(self):
                if not self.undo.stack:
                    return False
                label, before, after = self.undo.stack.pop()
                self.model.objs, self.added, self.model.rev = dict(before[0]), list(before[1]), before[2]
                self.undo.redo_stack.append((label, before, after))
                return True

            def redo_one(self):
                if not self.undo.redo_stack:
                    return False
                label, before, after = self.undo.redo_stack.pop()
                self.model.objs, self.added, self.model.rev = dict(after[0]), list(after[1]), after[2]
                self.undo.stack.append((label, before, after))
                return True

            def _restore_document(self, snap):
                self.model.objs, self.model.rev = dict(snap[0]), snap[1]

            def geom_by_name(self, name):
                return self.model.objs.get(name)

            def object_by_name(self, name):
                return None

            def add_geometry(self, geom, base_name, layer_index=None):
                self.note_change(base_name)
                nm = f"{base_name}_{len(self.added) + 1}"
                self.model.objs[nm] = geom
                self.model.rev += 1
                self.added.append((nm, geom))
                return nm, nm

            def selected_objects(self):
                return [types.SimpleNamespace(name=n) for n in self._selected]

            def active_cplane(self):
                return None

        crv = _StubCurve(start=(0, 0, 0), closed=True, planar=True)
        bnd = _StubBrep(origin=(0, 0, 7))

        # 1. Native session + options + single Undo/Redo (including DeleteInput=Yes)
        calls.clear()
        ctx = _NativeCtx({"Prof": crv}, selected=["Prof"])
        cmd = commands.ExtrudeCmd()
        cmd.begin(ctx)
        check(cmd._native is not None, "ExtrudeCmd opens a native command_core session")
        m_subd, d_subd = cmd.feed("Output=SubD", ctx)
        check(not d_subd and "Output=SubD is not implemented yet" in (m_subd or ""),
              f"native Output=SubD refused honestly ({m_subd!r})")
        cmd.feed("BothSides=Yes", ctx)
        cmd.feed("Solid=No", ctx)
        cmd.feed("DeleteInput=Yes", ctx)
        cmd.feed("SplitAtTangents=Yes", ctx)
        msg, done = cmd.feed("5", ctx)
        check(
            done and msg == "Created Extrusion_1 (h=5)" and "Prof" not in ctx.model.objs
            and len(ctx.undo.stack) == 1 and len(calls) == 1
            and calls[0][0] == "extrude_curve"
            and calls[0][2]["both"] is True and calls[0][2]["solid"] is False
            and calls[0][2]["split_at_tangents"] is True,
            f"native ExtrudeCrv executes with validated options in 1 Undo ({msg!r})",
        )
        check(ctx.undo_one() and "Prof" in ctx.model.objs and len(ctx.added) == 0,
              "single Undo restores deleted profile and removes extrusion")
        check(ctx.redo_one() and "Prof" not in ctx.model.objs and len(ctx.added) == 1,
              "single Redo re-applies extrusion")

        # 2. Failed-kernel atomicity: FAILED at base revision, zero document mutation, no Undo entry
        calls.clear()
        fail_with[0] = "noncoplanar curves"
        ctx_fail = _NativeCtx({"Prof": crv}, selected=["Prof"])
        rev_before = ctx_fail.model.rev
        cmd_fail = commands.ExtrudeCmd()
        cmd_fail.begin(ctx_fail)
        msg_fail, done_fail = cmd_fail.feed("5", ctx_fail)
        fail_with[0] = None
        check(
            done_fail and msg_fail == "Error: ExtrudeCrv: noncoplanar curves"
            and ctx_fail.model.rev == rev_before and not ctx_fail.added
            and len(ctx_fail.undo.stack) == 0,
            f"kernel refusal surfaces as FAILED with base revision and 0 Undo ({msg_fail!r})",
        )

        # 3. Cancel during preview (sticky=0, empty Enter) mutates nothing and leaves 0 Undo
        commands._StickyDistanceMixin._sticky_values.pop("ExtrudeCrv", None)
        ctx_can = _NativeCtx({"Prof": crv}, selected=["Prof"])
        cmd_can = commands.ExtrudeCmd()
        cmd_can.begin(ctx_can)
        msg_can, done_can = cmd_can.feed("", ctx_can)
        check(
            done_can and msg_can == "ExtrudeCrv cancelled"
            and not ctx_can.added and len(ctx_can.undo.stack) == 0,
            f"cancel during preview leaves 0 mutation and 0 Undo ({msg_can!r})",
        )

        # 4. Unported options return NC_UNSUPPORTED and replay into Python cleanly
        calls.clear()
        ctx_tb = _NativeCtx({"Prof": crv, "Wall": bnd})
        cmd_tb = commands.ExtrudeCmd()
        cmd_tb.begin(ctx_tb)
        cmd_tb.feed("Prof", ctx_tb)
        cmd_tb.feed("_ToBoundary=_Yes", ctx_tb)
        check(cmd_tb._native is None, "_ToBoundary=_Yes hands off from native session to Python")
        msg_tb, done_tb = cmd_tb.feed("Wall", ctx_tb)
        check(
            done_tb and len(calls) == 1 and calls[0][0] == "extrude_curve_to_boundary",
            f"replayed ToBoundary completes cleanly ({msg_tb!r})",
        )

        # 5. R1 regression: empty preselection -> BothSides=Yes -> viewport select -> Enter -> Direction
        #    with non-zero sticky distance must not replay Enter at step 1 or lose BothSides=Yes.
        calls.clear()
        commands._StickyDistanceMixin._sticky_values["ExtrudeCrv"] = 5.0
        ctx_dir = _NativeCtx({"Prof": crv}, selected=[])
        cmd_dir = commands.ExtrudeCmd()
        cmd_dir.begin(ctx_dir)
        cmd_dir.feed("BothSides=Yes", ctx_dir)
        ctx_dir._selected = ["Prof"]
        cmd_dir.feed("", ctx_dir)
        m_dir, d_dir = cmd_dir.feed("Direction", ctx_dir)
        check(
            not d_dir and cmd_dir._native is None and "pick the extrusion direction" in (m_dir or "")
            and len(calls) == 0,
            f"post-begin viewport selection + Direction handoff does not fire sticky distance ({m_dir!r})",
        )
        cmd_dir.feed("0,0,0", ctx_dir)
        cmd_dir.feed("1,0,1", ctx_dir)
        m_fin, d_fin = cmd_dir.feed("4", ctx_dir)
        d_vec = calls[0][2].get("direction") if calls else None
        check(
            d_fin and len(calls) == 1 and calls[0][0] == "extrude_curve"
            and calls[0][2].get("both") is True and calls[0][1][1] == 4.0
            and d_vec is not None and abs(d_vec[0] - inv_sqrt2) < 1e-12
            and abs(d_vec[2] - inv_sqrt2) < 1e-12,
            f"replayed Direction preserves BothSides=Yes and oblique axis ({calls}; {m_fin!r})",
        )
    finally:
        for full_name, old in saved_sys.items():
            if old is _SENTINEL:
                sys.modules.pop(full_name, None)
            else:
                sys.modules[full_name] = old
        for attr, old in saved_pkg.items():
            if old is _SENTINEL:
                if hasattr(_pkg, attr):
                    delattr(_pkg, attr)
            else:
                setattr(_pkg, attr, old)


_run_native_extrude_session_tests()

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for item in failures:
        print("FAIL:", item)
    sys.exit(1)
print("EXTRUDE PLAN + OPTIONS WIRING PASSED")
