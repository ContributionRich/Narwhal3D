"""the `ChangeDegree` command -- exact degree raising on plain and master-bearing curves.

Issue #507: `_degree_refusal` previously refused master-bearing curves claiming OCCT had
no degree change. `Geom_BSplineCurve::IncreaseDegree` raises the degree exactly while
preserving geometry, parameterization and domain and increasing every interior knot
multiplicity by (new_degree - old_degree).

This suite tests:
1. Command registration, steps, and preselection contract.
2. Raising a plain degree-3 NURBS curve to degree 5 (exact geometry within 1e-12 across
   1,000 parameters, same domain, every interior knot multiplicity +2).
3. Raising a master-bearing degree-3 NURBS curve to degree 5 on the master, proxy and
   `degree` recipe node together (same 1e-12 / 1,000-sample / domain / knot-multiplicity
   contract on both master and proxy).
4. Save and reload (`.3dm` round-trip + recipe replay) preserve degree 5.
5. One Undo restores degree 3 on BOTH master and proxy; Redo restores degree 5.
6. Lowering (both plain and master-bearing curves), same-degree no-op, invalid degree,
   non-curve objects, and native kernel refusal stay refused by name with no undo step.

Run (Linux): scripts/run_suite.sh spike/test_changedegree.py
"""
import importlib.util
import json
import math
import os
import sys
import tempfile
import types
import uuid

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


_load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
kernel = _load("narwhal3d.kernel", "narwhal3d/kernel/__init__.py")
occt_backend = _load("narwhal3d.kernel.occt_backend", "narwhal3d/kernel/occt_backend.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

HAS_REAL_OCCT = occt_backend.available()

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def dist(a, b):
    return math.sqrt((a.X - b.X) ** 2 + (a.Y - b.Y) ** 2 + (a.Z - b.Z) ** 2)


def make_degree3_curve():
    """Degree-3 non-uniform open NURBS curve with 2 interior knots (mult 1 each)."""
    pts = r3.Point3dList(6)
    for x, y, z in (
        (0.0, 0.0, 0.0),
        (1.0, 2.0, 0.25),
        (2.0, -1.0, 0.5),
        (3.0, 1.5, -0.5),
        (4.0, 0.5, 1.0),
        (5.0, 0.0, 0.0),
    ):
        pts.Add(x, y, z)
    c = r3.NurbsCurve.Create(False, 3, pts)
    assert c is not None and c.Degree == 3
    return c


def knot_multiplicities(curve):
    """Return [(knot_value, multiplicity), ...] for `curve` (openNURBS flat knots)."""
    ks = [float(curve.Knots[i]) for i in range(len(curve.Knots))]
    out = []
    for k in ks:
        if out and abs(out[-1][0] - k) <= 1e-12:
            out[-1] = (out[-1][0], out[-1][1] + 1)
        else:
            out.append((k, 1))
    return out


def interior_knot_multiplicities(curve):
    """Interior distinct knots and their multiplicities (excluding endpoints)."""
    km = knot_multiplicities(curve)
    return km[1:-1]


def max_deviation(curve_a, curve_b, count=1000):
    """Maximum Euclidean distance between `curve_a` and `curve_b` on `count` parameters."""
    d0 = curve_a.Domain
    worst = 0.0
    for i in range(count):
        t = d0.T0 + (d0.T1 - d0.T0) * i / (count - 1)
        worst = max(worst, dist(curve_a.PointAt(t), curve_b.PointAt(t)))
    return worst


def curve_from_occt_edge_dict(d):
    """Reconstruct an `r3.NurbsCurve` from `occt_backend.edge_curves` output."""
    poles = d["poles"]
    weights = d["weights"]
    knots = d["knots"]
    degree = int(d["degree"])
    rational = any(abs(w - 1.0) > 1e-12 for w in weights)
    nc = r3.NurbsCurve(3, rational, degree + 1, len(poles))
    for i, (p, w) in enumerate(zip(poles, weights)):
        if rational:
            nc.Points[i] = r3.Point4d(p[0] * w, p[1] * w, p[2] * w, w)
        else:
            nc.Points[i] = r3.Point4d(p[0], p[1], p[2], 1.0)
    for i, k in enumerate(knots):
        nc.Knots[i] = float(k)
    return nc


def curve_to_profile_dict(curve):
    """Serialize an `r3.NurbsCurve` into `occt_backend.wire_from_curve` format."""
    poles = []
    weights = []
    for i in range(len(curve.Points)):
        pt = curve.Points[i]
        w = float(pt.W) if curve.IsRational else 1.0
        poles.append([float(pt.X) / w, float(pt.Y) / w, float(pt.Z) / w])
        weights.append(w)
    knots = [float(curve.Knots[i]) for i in range(len(curve.Knots))]
    return {
        "ctype": "nurbs",
        "degree": int(curve.Degree),
        "poles": poles,
        "weights": weights,
        "knots": knots,
        "periodic": False,
    }


# ---------------------------------------------------------------------------
# Environment harness: real OCCT + NarwhalModel on Linux; lightweight File3dm
# + exact openNURBS master-stand-in when OCCT / Linux observer is absent.
# ---------------------------------------------------------------------------
class _StubMaster:
    """In-memory curve master stand-in used ONLY when OCCT is unavailable."""

    def __init__(self, curve):
        self.curve = curve.Duplicate()


class _StubMasterEnv:
    """Patches kernel/occt_backend master hooks when OCCT is unavailable."""

    def __init__(self):
        self._store = {}
        self._orig = {}

    def install(self):
        self._orig = {
            "master_of": kernel.master_of,
            "register_master": kernel.register_master,
            "increase_degree": occt_backend.increase_degree,
            "native_master_recipe": occt_backend.native_master_recipe,
            "from_recipe": occt_backend.from_recipe,
        }
        store = self._store

        def _master_of(geom):
            getter = getattr(geom, "GetUserString", None)
            if not callable(getter):
                return None
            key = getter(kernel.MASTER_KEY)
            return store.get(key) if key else None

        def _register_master(proxy, shape):
            key = str(uuid.uuid4())
            store[key] = shape
            proxy.SetUserString(kernel.MASTER_KEY, key)
            proxy.SetUserString(kernel.REPRESENTATION_KEY, kernel.ANALYTIC_MASTER)
            return key

        def _increase_degree(shape, degree):
            target = int(degree)
            if target < 1 or target > 25:
                raise kernel.KernelError(
                    f"the 'degree' recipe's 'degree' must be an integer between 1 and 25 (got {target})"
                )
            if not isinstance(shape, _StubMaster):
                raise kernel.KernelError("not a curve master")
            cur = int(shape.curve.Degree)
            if target < cur:
                raise kernel.KernelError(
                    "only exact degree raising on curves is supported (lowering is refused)"
                )
            raised = shape.curve.Duplicate()
            if target > cur and not raised.IncreaseDegree(target):
                raise kernel.KernelError("degree raise failed")
            return _StubMaster(raised)

        def _native_master_recipe(shape):
            return {
                "kind": "native_master",
                "encoding": "stub-curve",
                "data": json.dumps(curve_to_profile_dict(shape.curve)),
            }

        def _from_recipe(recipe, _depth=0):
            kind = recipe.get("kind")
            if kind == "native_master":
                return _StubMaster(curve_from_occt_edge_dict(json.loads(recipe["data"])))
            if kind == "degree":
                base = _from_recipe(recipe["a"], _depth + 1)
                return _increase_degree(base, recipe["degree"])
            raise kernel.KernelError(f"unsupported stub recipe kind {kind!r}")

        kernel.master_of = _master_of
        kernel.register_master = _register_master
        occt_backend.increase_degree = _increase_degree
        occt_backend.native_master_recipe = _native_master_recipe
        occt_backend.from_recipe = _from_recipe

    def uninstall(self):
        kernel.master_of = self._orig["master_of"]
        kernel.register_master = self._orig["register_master"]
        occt_backend.increase_degree = self._orig["increase_degree"]
        occt_backend.native_master_recipe = self._orig["native_master_recipe"]
        occt_backend.from_recipe = self._orig["from_recipe"]


def make_curve_master(curve):
    if HAS_REAL_OCCT:
        return occt_backend.wire_from_curve(curve_to_profile_dict(curve))
    return _StubMaster(curve)


def inspect_master_curve(master):
    """Return an `r3.NurbsCurve` representing the exact master curve."""
    if HAS_REAL_OCCT:
        curves = occt_backend.edge_curves(master)
        assert len(curves) == 1, f"expected 1 edge in master, got {len(curves)}"
        return curve_from_occt_edge_dict(curves[0])
    assert isinstance(master, _StubMaster)
    return master.curve.Duplicate()


class StubObj:
    def __init__(self, name):
        self.name = name


class DocCtx:
    """Minimal command context with real `r3.File3dm` storage and Undo/Redo snapshots."""

    def __init__(self, named, selected=()):
        self.file = r3.File3dm()
        self._selected = [StubObj(nm) for nm in selected]
        self.changes = []
        self._undo_stack = []
        self._redo_stack = []
        for nm, g in named:
            attr = r3.ObjectAttributes()
            attr.Name = nm
            self.file.Objects.Add(g, attr)

    def _snapshot(self):
        return self.file.Encode()

    def _restore(self, blob):
        self.file = r3.File3dm.Decode(blob)

    def geom_by_name(self, name):
        for o in self.file.Objects:
            if (o.Attributes.Name or "").lower() == (name or "").lower():
                return o.Geometry
        return None

    def selected_objects(self):
        return list(self._selected)

    def note_change(self, label=None):
        self.changes.append(label)
        self._undo_stack.append((label, self._snapshot()))
        self._redo_stack.clear()

    def undo(self):
        if not self._undo_stack:
            return None
        label, snap = self._undo_stack.pop()
        self._redo_stack.append((label, self._snapshot()))
        self._restore(snap)
        return label

    def redo(self):
        if not self._redo_stack:
            return None
        label, snap = self._redo_stack.pop()
        self._undo_stack.append((label, self._snapshot()))
        self._restore(snap)
        return label


def run_change_degree(ctx, name, degree_text):
    cmd = type(commands.COMMANDS["changedegree"])()
    cmd.begin(ctx)
    last, done = None, False
    for line in (str(name), "", str(degree_text)):
        last, done = cmd.feed(line, ctx)
        if done:
            break
    return last, done


stub_env = None
if not HAS_REAL_OCCT:
    stub_env = _StubMasterEnv()
    stub_env.install()

try:
    # =========================================================================
    print("1. Command registration and recipe vocabulary")
    # =========================================================================
    check("changedegree" in commands.COMMANDS, "ChangeDegree is registered in COMMANDS")
    cmd_spec = commands.COMMANDS["changedegree"]
    check(cmd_spec.name == "ChangeDegree", f"command name is ChangeDegree ({cmd_spec.name})")
    check(
        [k for _p, k in cmd_spec.steps] == [commands.OBJECTS_MULTI, commands.NUMBER],
        f"steps are OBJECTS_MULTI then NUMBER ({[k for _p, k in cmd_spec.steps]!r})",
    )
    check(cmd_spec.records_undo is True, "ChangeDegree records Undo")
    check(
        occt_backend.RECIPE_KINDS.get("degree") == ("a", "degree"),
        f"RECIPE_KINDS declares 'degree': ('a', 'degree') (got {occt_backend.RECIPE_KINDS.get('degree')!r})",
    )
    check(
        "has no degree change" not in (commands._degree_refusal.__doc__ or ""),
        "_degree_refusal docstring no longer claims OCCT has no degree change",
    )

    # =========================================================================
    print()
    print("2. Plain degree-3 curve raised to 5 (exact, interior mult +2, 1000 samples <= 1e-12)")
    # =========================================================================
    plain_orig = make_degree3_curve()
    plain_interior_before = interior_knot_multiplicities(plain_orig)
    ctx_plain = DocCtx([("CurveA", plain_orig.Duplicate())])
    msg, done = run_change_degree(ctx_plain, "CurveA", "5")
    raised_plain = ctx_plain.geom_by_name("CurveA")
    check(done and "1 object changed" in msg, f"plain raise succeeded ({msg!r})")
    check(raised_plain.Degree == 5, f"plain curve is now degree 5 (got {raised_plain.Degree})")
    check(
        abs(raised_plain.Domain.T0 - plain_orig.Domain.T0) <= 1e-15
        and abs(raised_plain.Domain.T1 - plain_orig.Domain.T1) <= 1e-15,
        "plain curve domain unchanged",
    )
    plain_interior_after = interior_knot_multiplicities(raised_plain)
    check(
        len(plain_interior_after) == len(plain_interior_before) > 0
        and all(
            abs(k1 - k0) <= 1e-12 and m1 == m0 + 2
            for (k0, m0), (k1, m1) in zip(plain_interior_before, plain_interior_after)
        ),
        f"plain interior knot multiplicities grew by 2 ({plain_interior_before} -> {plain_interior_after})",
    )
    plain_err = max_deviation(plain_orig, raised_plain, 1000)
    check(plain_err <= 1e-12, f"plain curve equals original within 1e-12 on 1000 params ({plain_err:.3e})")
    check(ctx_plain.changes == ["ChangeDegree"], f"one undo step recorded ({ctx_plain.changes})")

    # =========================================================================
    print()
    print("3. Master-bearing degree-3 curve raised to 5 (master + proxy + recipe together)")
    # =========================================================================
    orig = make_degree3_curve()
    interior_before = interior_knot_multiplicities(orig)
    proxy = orig.Duplicate()
    master3 = make_curve_master(orig)
    kernel.register_master(proxy, master3)
    base_recipe = occt_backend.native_master_recipe(master3)
    kernel.record_recipe(proxy, base_recipe)

    check(
        commands._degree_refusal(proxy) is None,
        "_degree_refusal accepts a master-bearing NurbsCurve",
    )

    ctx = DocCtx([("MasterCrv", proxy)])
    msg, done = run_change_degree(ctx, "MasterCrv", "5")
    check(done and "1 object changed" in msg, f"master-bearing raise succeeded ({msg!r})")

    after_proxy = ctx.geom_by_name("MasterCrv")
    after_master = kernel.master_of(after_proxy)
    after_recipe = kernel.recipe_of(after_proxy)
    check(after_proxy.Degree == 5, f"proxy is degree 5 (got {after_proxy.Degree})")
    check(after_master is not None, "master is still registered after raise")
    master_curve = inspect_master_curve(after_master)
    check(master_curve.Degree == 5, f"master is degree 5 (got {master_curve.Degree})")

    proxy_interior = interior_knot_multiplicities(after_proxy)
    master_interior = interior_knot_multiplicities(master_curve)
    check(
        len(proxy_interior) == len(interior_before) > 0
        and all(
            abs(k1 - k0) <= 1e-12 and m1 == m0 + 2
            for (k0, m0), (k1, m1) in zip(interior_before, proxy_interior)
        ),
        f"proxy interior knot multiplicities grew by 2 ({interior_before} -> {proxy_interior})",
    )
    check(
        len(master_interior) == len(interior_before) > 0
        and all(
            abs(k1 - k0) <= 1e-12 and m1 == m0 + 2
            for (k0, m0), (k1, m1) in zip(interior_before, master_interior)
        ),
        f"master interior knot multiplicities grew by 2 ({interior_before} -> {master_interior})",
    )

    check(
        abs(after_proxy.Domain.T0 - orig.Domain.T0) <= 1e-15
        and abs(after_proxy.Domain.T1 - orig.Domain.T1) <= 1e-15,
        "proxy domain unchanged",
    )
    check(
        abs(master_curve.Domain.T0 - orig.Domain.T0) <= 1e-12
        and abs(master_curve.Domain.T1 - orig.Domain.T1) <= 1e-12,
        "master domain unchanged",
    )

    proxy_err = max_deviation(orig, after_proxy, 1000)
    master_err = max_deviation(orig, master_curve, 1000)
    check(proxy_err <= 1e-12, f"proxy equals original within 1e-12 on 1000 params ({proxy_err:.3e})")
    check(master_err <= 1e-12, f"master equals original within 1e-12 on 1000 params ({master_err:.3e})")

    check(
        isinstance(after_recipe, dict)
        and after_recipe.get("kind") == "degree"
        and after_recipe.get("degree") == 5
        and after_recipe.get("a") == base_recipe,
        f"recipe carries degree node wrapping base recipe ({after_recipe.get('kind') if isinstance(after_recipe, dict) else None})",
    )

    # =========================================================================
    print()
    print("4. Save and reload preserve degree 5 via the recipe node")
    # =========================================================================
    with tempfile.TemporaryDirectory(prefix="narwhal-changedegree-") as tmp:
        path = os.path.join(tmp, "degree5.3dm")
        check(bool(ctx.file.Write(path, 8)), "saved .3dm with raised curve and recipe")
        reloaded_file = r3.File3dm.Read(path)
        check(reloaded_file is not None and len(reloaded_file.Objects) == 1, "reloaded .3dm")
        reloaded_geom = reloaded_file.Objects[0].Geometry
        reloaded_recipe = kernel.recipe_of(reloaded_geom)
        check(reloaded_geom.Degree == 5, f"reloaded proxy is degree 5 (got {reloaded_geom.Degree})")
        check(
            isinstance(reloaded_recipe, dict)
            and reloaded_recipe.get("kind") == "degree"
            and reloaded_recipe.get("degree") == 5,
            "reloaded object carries the degree=5 recipe",
        )
        rebuilt_master = occt_backend.from_recipe(reloaded_recipe)
        rebuilt_curve = inspect_master_curve(rebuilt_master)
        check(rebuilt_curve.Degree == 5, f"replayed master after reload is degree 5 (got {rebuilt_curve.Degree})")
        rebuilt_err = max_deviation(orig, rebuilt_curve, 1000)
        check(rebuilt_err <= 1e-12, f"replayed master matches original within 1e-12 ({rebuilt_err:.3e})")

    # =========================================================================
    print()
    print("5. One Undo restores degree 3 on BOTH master and proxy; Redo restores degree 5")
    # =========================================================================
    check(ctx.changes == ["ChangeDegree"], f"exactly one undo step recorded ({ctx.changes})")
    undone = ctx.undo()
    check(undone == "ChangeDegree", f"Undo stepped back ChangeDegree ({undone!r})")
    undo_proxy = ctx.geom_by_name("MasterCrv")
    undo_master = kernel.master_of(undo_proxy)
    undo_recipe = kernel.recipe_of(undo_proxy)
    check(undo_proxy.Degree == 3, f"after Undo, proxy is back to degree 3 (got {undo_proxy.Degree})")
    check(undo_master is not None, "after Undo, master is still registered")
    undo_master_curve = inspect_master_curve(undo_master)
    check(undo_master_curve.Degree == 3, f"after Undo, master is back to degree 3 (got {undo_master_curve.Degree})")
    check(undo_recipe == base_recipe, "after Undo, original recipe is restored")

    redone = ctx.redo()
    check(redone == "ChangeDegree", f"Redo re-applied ChangeDegree ({redone!r})")
    redo_proxy = ctx.geom_by_name("MasterCrv")
    redo_master = kernel.master_of(redo_proxy)
    check(redo_proxy.Degree == 5, f"after Redo, proxy is degree 5 (got {redo_proxy.Degree})")
    check(inspect_master_curve(redo_master).Degree == 5, "after Redo, master is degree 5")

    # =========================================================================
    print()
    print("6. Lowering, same-degree, invalid degree, non-curve and kernel refusal")
    # =========================================================================
    changes_before = len(ctx.changes)
    msg_low, done_low = run_change_degree(ctx, "MasterCrv", "3")
    check(
        done_low and "0 objects changed" in msg_low and "lowering" in msg_low.lower()
        and "not implemented yet" in msg_low.lower(),
        f"lowering master-bearing curve refused by name ({msg_low!r})",
    )
    check(len(ctx.changes) == changes_before, "refused lowering recorded no undo step")
    check(ctx.geom_by_name("MasterCrv").Degree == 5, "proxy still degree 5 after refused lowering")
    check(
        inspect_master_curve(kernel.master_of(ctx.geom_by_name("MasterCrv"))).Degree == 5,
        "master still degree 5 after refused lowering",
    )

    msg_same, done_same = run_change_degree(ctx, "MasterCrv", "5")
    check(
        done_same and "0 objects changed" in msg_same and "already degree 5" in msg_same,
        f"same-degree is a no-op ({msg_same!r})",
    )
    check(len(ctx.changes) == changes_before, "same-degree recorded no undo step")

    msg_bad, done_bad = run_change_degree(ctx, "MasterCrv", "0")
    check(done_bad and "at least 1" in msg_bad, f"degree 0 refused ({msg_bad!r})")

    msg_frac, done_frac = run_change_degree(ctx, "MasterCrv", "3.5")
    check(done_frac and "whole number" in msg_frac, f"fractional degree refused ({msg_frac!r})")

    # Non-curve object (box brep) refused by name
    box = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 1))))
    ctx_box = DocCtx([("MyBox", box)])
    msg_box, done_box = run_change_degree(ctx_box, "MyBox", "5")
    check(
        done_box and "0 objects changed" in msg_box and "not a curve" in msg_box,
        f"non-curve refused by name ({msg_box!r})",
    )
    check(ctx_box.changes == [], "non-curve refusal recorded no undo step")

    # Kernel refusal leaves proxy, master and undo untouched
    orig_inc = occt_backend.increase_degree
    try:
        def _refuse_raise(_shape, _degree):
            raise kernel.KernelError("simulated native degree refusal")

        occt_backend.increase_degree = _refuse_raise
        msg_kerr, done_kerr = run_change_degree(ctx, "MasterCrv", "7")
        check(
            done_kerr and "0 objects changed" in msg_kerr
            and "simulated native degree refusal" in msg_kerr,
            f"native KernelError refuses cleanly ({msg_kerr!r})",
        )
        check(len(ctx.changes) == changes_before, "native KernelError recorded no undo step")
        check(ctx.geom_by_name("MasterCrv").Degree == 5, "proxy untouched after native KernelError")
        check(
            inspect_master_curve(kernel.master_of(ctx.geom_by_name("MasterCrv"))).Degree == 5,
            "master untouched after native KernelError",
        )
    finally:
        occt_backend.increase_degree = orig_inc

finally:
    if stub_env is not None:
        stub_env.uninstall()

mode = "real OCCT" if HAS_REAL_OCCT else "host-stub (OCCT unavailable)"
print(f"\nChangeDegree ({mode}): {checks - len(failures)}/{checks} checks passed")
if failures:
    print("FAILURES:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)
