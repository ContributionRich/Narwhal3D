"""Host integration suite for native `Arc` command family execution (#322).

Exercises:
1. Native `ArcCmd` execution through `native/command_core` (`NC_COMMAND_ARC`,
   `NC_EFFECT_CREATE_ARC`, `nc_session_preview_points`) for Center, StartPoint,
   ThroughPoint, Direction, and Midpoint flows.
2. Live rubber-band preview (`preview.segments("arc", ...)`) and preview cancel
   leaving the document unchanged.
3. Picked and typed input on a non-world active CPlane producing exact rational
   degree-2 NURBS arcs through `bridge.make_arc`.
4. Invalid input retry, collinearity refusal, and `Tangent` compatibility transfer
   (preserving `Radius` set before `Tangent`).
5. Single Undo/Redo record and exact `.3dm` save/reload round-trip (rational stays
   rational, exact center/radius/endpoints preserved).
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import tempfile
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
model_mod = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
_load("narwhal3d.native_preview", "narwhal3d/native_preview.py")
preview = _load("narwhal3d.preview", "narwhal3d/preview.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

checks = 0
failures: list[str] = []


def check(cond: bool, label: str) -> None:
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def near3(a, b, tol: float = 1e-9) -> bool:
    return a is not None and b is not None and math.dist(a, b) <= tol


def pt3(p) -> tuple[float, float, float]:
    return (float(p.X), float(p.Y), float(p.Z))


class _FallbackModel:
    """Minimal real-File3dm model when the Linux-only native_document_observer is absent."""

    def __init__(self):
        self.file = r3.File3dm()
        self._rev = 0
        self.current_layer_index = 0

    def object_registry_revision(self):
        return {"owner": 1, "revision": self._rev}

    def add_object(self, geom, name=None, layer_index=0, attributes=None):
        attr = attributes if attributes is not None else r3.ObjectAttributes()
        if name:
            attr.Name = name
        attr.LayerIndex = int(layer_index or 0)
        obj_id = self.file.Objects.Add(geom, attr)
        self._rev += 1
        return obj_id, attr

    def snapshot_bytes(self) -> bytes:
        with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tf:
            path = tf.name
        try:
            self.file.Write(path, 7)
            with open(path, "rb") as fh:
                return fh.read()
        finally:
            if os.path.exists(path):
                os.unlink(path)

    def restore_bytes(self, blob: bytes) -> None:
        with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tf:
            tf.write(blob)
            path = tf.name
        try:
            self.file = r3.File3dm.Read(path)
            self._rev += 1
        finally:
            if os.path.exists(path):
                os.unlink(path)


class _HostUndo:
    """Single-record Undo/Redo tracker backed by real .3dm snapshots."""

    def __init__(self, ctx):
        self._ctx = ctx
        self.recording = False
        self._open = None
        self.past: list[tuple[str, bytes, bytes]] = []
        self.future: list[tuple[str, bytes, bytes]] = []

    def begin(self, label: str) -> None:
        if not self.recording:
            self.recording = True
            self._open = {"label": label, "before": None}

    def note_change(self, _label: str | None = None) -> None:
        if self.recording and self._open is not None and self._open["before"] is None:
            self._open["before"] = self._ctx.snapshot_bytes()

    def end(self) -> None:
        if self.recording and self._open is not None:
            before = self._open["before"]
            label = self._open["label"]
            self.recording = False
            self._open = None
            if before is not None:
                after = self._ctx.snapshot_bytes()
                self.past.append((label, before, after))
                self.future.clear()

    def abandon(self) -> None:
        self.recording = False
        self._open = None

    def undo(self) -> bool:
        if not self.past:
            return False
        label, before, after = self.past.pop()
        self._ctx.restore_bytes(before)
        self.future.append((label, before, after))
        return True

    def redo(self) -> bool:
        if not self.future:
            return False
        label, before, after = self.future.pop()
        self._ctx.restore_bytes(after)
        self.past.append((label, before, after))
        return True


class HostCtx:
    def __init__(self, plane=None):
        try:
            self.model = model_mod.NarwhalModel()
            self._use_real_model = True
        except Exception:  # noqa: BLE001 -- Windows host lacks Linux-only observer
            self.model = _FallbackModel()
            self._use_real_model = False
        self.plane = plane or cplane.WORLD_TOP
        self.added: list = []
        self.selected: list[str] = []
        self.undo = _HostUndo(self)
        self._n = 0

    def snapshot_bytes(self) -> bytes:
        if self._use_real_model:
            with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tf:
                path = tf.name
            try:
                self.model.file.Write(path, 7)
                with open(path, "rb") as fh:
                    return fh.read()
            finally:
                if os.path.exists(path):
                    os.unlink(path)
        return self.model.snapshot_bytes()

    def restore_bytes(self, blob: bytes) -> None:
        if self._use_real_model:
            with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tf:
                tf.write(blob)
                path = tf.name
            try:
                self.model.file = r3.File3dm.Read(path)
            finally:
                if os.path.exists(path):
                    os.unlink(path)
        else:
            self.model.restore_bytes(blob)

    def begin_undo(self, label: str) -> None:
        self.undo.begin(label)

    def end_undo(self) -> None:
        self.undo.end()

    def note_change(self, label: str | None = None) -> None:
        self.undo.note_change(label)

    def add_geometry(self, geom, base_name: str, layer_index=None, attributes=None):
        self.note_change(base_name)
        self._n += 1
        name = f"{base_name}{self._n}"
        self.added.append(geom)
        self.model.add_object(geom, name, 0 if layer_index is None else layer_index,
                              attributes=attributes)
        return name, name

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return []

    def geom_by_name(self, name: str):
        for fobj in self.model.file.Objects:
            if (fobj.Attributes.Name or "").lower() == (name or "").lower():
                return fobj.Geometry
        return None

    def object_count(self) -> int:
        return len(self.model.file.Objects)

    def last_curve(self):
        objs = list(self.model.file.Objects)
        return objs[-1].Geometry if objs else None


def new_arc_cmd():
    return type(commands.COMMANDS["arc"])()


def check_exact_arc(crv, center, radius, start, mid, end, label: str) -> None:
    nc = crv.ToNurbsCurve() if crv is not None else None
    a = crv.TryGetArc(1e-7) if crv is not None else None
    t_mid = 0.5 * (crv.Domain.T0 + crv.Domain.T1) if crv is not None else 0.0
    ok = (
        crv is not None
        and nc is not None
        and nc.Degree == 2
        and nc.IsRational
        and not crv.IsClosed
        and a is not None
        and a.IsValid
        and near3(pt3(a.Center), center, 1e-7)
        and abs(a.Radius - radius) < 1e-7
        and near3(pt3(crv.PointAtStart), start, 1e-7)
        and near3(pt3(crv.PointAt(t_mid)), mid, 1e-7)
        and near3(pt3(crv.PointAtEnd), end, 1e-7)
    )
    check(ok, label)


# ---------------------------------------------------------------- 1. Center flow + preview cancel
print("-- 1. Native Arc Center flow, preview, cancel, Undo/Redo, .3dm reload --")
TOP = cplane.WORLD_TOP
ctx = HostCtx(TOP)

# 1a. Preview then cancel on Enter -> 0 objects, 0 Undo records.
c = new_arc_cmd()
c.begin(ctx)
check(c.prompt.startswith("Center of arc ("), f"initial prompt: {c.prompt!r}")
c.feed("1,1,0", ctx)
segs1 = preview.segments("arc", c.args, (4, 1, 0), TOP, cmd=c)
check(segs1 == [[(1.0, 1.0, 0.0), (4, 1, 0)]], "preview at step 1 shows radius line")
c.feed("4,1,0", ctx)
segs2 = preview.segments("arc", c.args, (1, 5, 0), TOP, cmd=c)
check(
    len(segs2) == 3 and all(abs(math.dist(p, (1, 1, 0)) - 3.0) < 1e-9 for p in segs2[0]),
    "preview at step 2 shows rubber arc + 2 construction lines",
)
msg, done = c.feed("", ctx)
check(
    done and msg == "Arc cancelled" and ctx.object_count() == 0 and len(ctx.undo.past) == 0,
    f"preview cancel leaves document and undo history unchanged ({msg!r})",
)

# 1b. Invalid angle retry (0, 360) then valid 90 -> exact rational arc + single Undo/Redo + .3dm.
c = new_arc_cmd()
c.begin(ctx)
c.feed("1,1,0", ctx)
c.feed("4,1,0", ctx)
msg0, done0 = c.feed("0", ctx)
msg360, done360 = c.feed("360", ctx)
check(
    not done0
    and not done360
    and "between -360 and 360" in (msg0 or "")
    and "between -360 and 360" in (msg360 or ""),
    "invalid angles 0 and 360 re-prompt without ending command",
)
msg, done = c.feed("90", ctx)
check(done and msg == "Created Arc1" and ctx.object_count() == 1, f"Center 90 created ({msg!r})")
r2 = 3.0 * math.sqrt(0.5)
check_exact_arc(
    ctx.last_curve(),
    (1.0, 1.0, 0.0),
    3.0,
    (4.0, 1.0, 0.0),
    (1.0 + r2, 1.0 + r2, 0.0),
    (1.0, 4.0, 0.0),
    "Center 90 produces exact rational degree-2 NURBS quarter arc",
)
check(len(ctx.undo.past) == 1, f"exactly one Undo record created ({len(ctx.undo.past)})")

# Undo removes the arc; Redo restores it exactly.
check(ctx.undo.undo() and ctx.object_count() == 0, "Undo removes created arc")
check(ctx.undo.redo() and ctx.object_count() == 1, "Redo restores created arc")
check_exact_arc(
    ctx.last_curve(),
    (1.0, 1.0, 0.0),
    3.0,
    (4.0, 1.0, 0.0),
    (1.0 + r2, 1.0 + r2, 0.0),
    (1.0, 4.0, 0.0),
    "Redo arc stays exact rational degree-2 NURBS",
)

# .3dm save/reload round-trip.
with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tf:
    save_path = tf.name
try:
    ctx.model.file.Write(save_path, 7)
    reloaded = r3.File3dm.Read(save_path)
    rcrv = reloaded.Objects[0].Geometry if len(reloaded.Objects) == 1 else None
    check_exact_arc(
        rcrv,
        (1.0, 1.0, 0.0),
        3.0,
        (4.0, 1.0, 0.0),
        (1.0 + r2, 1.0 + r2, 0.0),
        (1.0, 4.0, 0.0),
        ".3dm reload preserves exact rational degree-2 NURBS arc",
    )
finally:
    if os.path.exists(save_path):
        os.unlink(save_path)


# ---------------------------------------------------------------- 2. Non-world active CPlane
print("-- 2. Non-world active CPlane (typed and world-picked) --")
YZ = cplane.CPlane((10.0, 20.0, 30.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
ctx_yz = HostCtx(YZ)

# Typed CPlane coordinates: (0,0,0), (5,0,0), 90 -> arc in x=10 plane, radius 5.
c = new_arc_cmd()
c.begin(ctx_yz)
c.feed("0,0,0", ctx_yz)
c.feed("5,0,0", ctx_yz)
msg, done = c.feed("90", ctx_yz)
check(done and msg == "Created Arc1", f"non-world CPlane typed arc ({msg!r})")
r5 = 5.0 * math.sqrt(0.5)
check_exact_arc(
    ctx_yz.last_curve(),
    (10.0, 20.0, 30.0),
    5.0,
    (10.0, 25.0, 30.0),
    (10.0, 20.0 + r5, 30.0 + r5),
    (10.0, 20.0, 35.0),
    "non-world CPlane typed arc lies in shifted YZ plane",
)

# World-picked coordinates on the same non-world CPlane (180 deg, radius 4).
c = new_arc_cmd()
c.begin(ctx_yz)
c.feed("w10,20,30", ctx_yz)
c.feed("w10,24,30", ctx_yz)
msg, done = c.feed("w10,14,30", ctx_yz)
check(done and msg == "Created Arc2", f"non-world CPlane world-picked arc ({msg!r})")
check_exact_arc(
    ctx_yz.last_curve(),
    (10.0, 20.0, 30.0),
    4.0,
    (10.0, 24.0, 30.0),
    (10.0, 20.0, 34.0),
    (10.0, 16.0, 30.0),
    "non-world CPlane world-picked arc uses active CPlane normal",
)


# ---------------------------------------------------------------- 3. StartPoint/ThroughPoint, Direction, Midpoint
print("-- 3. StartPoint/ThroughPoint, Direction, Midpoint native flows --")
ctx3 = HostCtx(TOP)

# StartPoint + ThroughPoint + preview.
c = new_arc_cmd()
c.begin(ctx3)
c.feed("StartPoint", ctx3)
m_tp, d_tp = c.feed("ThroughPoint", ctx3)
check(not d_tp and "pick the end" in (m_tp or ""), f"ThroughPoint after StartPoint ({m_tp!r})")
c.feed("0,0,0", ctx3)
c.feed("2,0,0", ctx3)
segs_sp = preview.segments("arc", c.args, (1, 1, 0), TOP, cmd=c)
check(len(segs_sp) == 1 and len(segs_sp[0]) > 3, "StartPoint live preview builds arc through cursor")
msg, done = c.feed("1,1,0", ctx3)
check(done and msg == "Created Arc1", f"StartPoint created ({msg!r})")
check_exact_arc(
    ctx3.last_curve(),
    (1.0, 0.0, 0.0),
    1.0,
    (0.0, 0.0, 0.0),
    (1.0, 1.0, 0.0),
    (2.0, 0.0, 0.0),
    "StartPoint produces exact semicircle through (0,0,0), (1,1,0), (2,0,0)",
)

# Direction mode.
c = new_arc_cmd()
c.begin(ctx3)
c.feed("Direction", ctx3)
c.feed("0,0,0", ctx3)
c.feed("0,1,0", ctx3)
msg, done = c.feed("2,0,0", ctx3)
check(done and msg == "Created Arc2", f"Direction created ({msg!r})")
check_exact_arc(
    ctx3.last_curve(),
    (1.0, 0.0, 0.0),
    1.0,
    (0.0, 0.0, 0.0),
    (1.0, 1.0, 0.0),
    (2.0, 0.0, 0.0),
    "Direction produces exact tangent-start semicircle",
)

# Midpoint mode.
c = new_arc_cmd()
c.begin(ctx3)
c.feed("Midpoint", ctx3)
c.feed("0,1,0", ctx3)
c.feed("1,0,0", ctx3)
msg, done = c.feed("0.8660254037844386,0.5,0", ctx3)
check(done and msg == "Created Arc3", f"Midpoint created ({msg!r})")
check_exact_arc(
    ctx3.last_curve(),
    (0.0, 0.0, 0.0),
    1.0,
    (-1.0, 0.0, 0.0),
    (0.0, 1.0, 0.0),
    (1.0, 0.0, 0.0),
    "Midpoint produces exact symmetric semicircle",
)

# Collinear refusal leaves document unchanged.
before_n = ctx3.object_count()
c = new_arc_cmd()
c.begin(ctx3)
c.feed("StartPoint", ctx3)
c.feed("0,0,0", ctx3)
c.feed("4,0,0", ctx3)
msg, done = c.feed("2,0,0", ctx3)
check(
    done and "collinear" in (msg or "") and ctx3.object_count() == before_n,
    f"collinear StartPoint refuses cleanly with no document change ({msg!r})",
)


# BH-0004: Clockwise is consumed, not just confirmed. Centre (0,0), start (1,0),
# picked end (0,1): the clockwise way round is the 270-degree arc through (0,-1),
# whose angular midpoint is at -135 degrees. A typed 90 sweeps a clockwise quarter.
ctx_cw = HostCtx(TOP)
h = math.sqrt(0.5)
c = new_arc_cmd()
c.begin(ctx_cw)
m_cw, _ = c.feed("Clockwise", ctx_cw)
check(m_cw == "Clockwise=Yes", f"Clockwise confirmed ({m_cw!r})")
c.feed("0,0,0", ctx_cw)
c.feed("1,0,0", ctx_cw)
msg, done = c.feed("0,1,0", ctx_cw)
check(done and (msg or "").startswith("Created"), f"Clockwise arc created ({msg!r})")
check_exact_arc(ctx_cw.last_curve(), (0.0, 0.0, 0.0), 1.0, (1.0, 0.0, 0.0),
                (-h, -h, 0.0), (0.0, 1.0, 0.0),
                "Clockwise + picked end draws the 270-degree clockwise arc")
c = new_arc_cmd()
c.begin(ctx_cw)
c.feed("0,0,0", ctx_cw)
c.feed("1,0,0", ctx_cw)
c.feed("Clockwise", ctx_cw)
msg, done = c.feed("90", ctx_cw)
check_exact_arc(ctx_cw.last_curve(), (0.0, 0.0, 0.0), 1.0, (1.0, 0.0, 0.0),
                (h, -h, 0.0), (0.0, -1.0, 0.0),
                "Clockwise + typed 90 draws the clockwise quarter")
c = new_arc_cmd()
c.begin(ctx_cw)
m_def, d_def = c.feed("Deformable", ctx_cw)
check(not d_def and m_def == "Arc: the Deformable option is not implemented yet",
      f"Deformable refused by name ({m_def!r})")
c.on_cancel()


# ---------------------------------------------------------------- 4. Tangent compatibility transfer
print("-- 4. Tangent compatibility transfer (Radius set beforehand) --")
ctx_tan = HostCtx(TOP)
ctx_tan.add_geometry(bridge.make_line((0.0, 0.0, 0.0), (10.0, 0.0, 0.0)), "Line")
ctx_tan.add_geometry(bridge.make_line((0.0, 0.0, 0.0), (0.0, 10.0, 0.0)), "Line")
c = new_arc_cmd()
c.begin(ctx_tan)
c.feed("Radius=2", ctx_tan)
m_t, d_t = c.feed("Tangent", ctx_tan)
check(not d_t and m_t == "Arc: Tangent mode", f"Tangent transfer succeeded ({m_t!r})")
c.feed("5,0,0", ctx_tan)
msg, done = c.feed("0,5,0", ctx_tan)
check(done and "tangent to" in (msg or ""), f"Tangent compatibility built fillet arc ({msg!r})")
tan_crv = ctx_tan.last_curve()
tan_arc = tan_crv.TryGetArc(1e-6) if tan_crv is not None else None
check(
    tan_arc is not None and abs(tan_arc.Radius - 2.0) < 1e-6 and near3(pt3(tan_arc.Center), (2.0, 2.0, 0.0), 1e-6),
    "Tangent compatibility arc has exact radius 2 centered at (2,2,0)",
)

print(f"\nSUMMARY: {checks - len(failures)}/{checks} checks passed")
if failures:
    print("FAILURES:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)
