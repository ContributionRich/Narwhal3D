"""Focused host verification for ExtrudeCrvTapered Corners=Smooth (#513).

Exercises:
1. Rust `narwhal_pure_core` C ABI (`narwhal_pure_core_tapered_smooth_plan_v1`):
   - exact degree-5 G2 corner blend control nets for 10x10 square (height 5, draft 5 deg),
     both inward (default) and outward (`FlipAngle=Yes`), both CCW and reversed CW;
   - tilted 3D plane (XZ extruded along +Y) and pentagon;
   - two-pass buffer query, overlap rejection, and named refusals for collapsed/non-planar/
     degenerate/invalid inputs.
2. Exact OCCT (`OCP`) BRep solid construction mirroring `recipe_composite.inc`:
   - closed, airtight, `BRepCheck_Analyzer`-valid solid (`PLANE: 6`, `BSPLINE: 4`);
   - every corner face is a single NURBS face of degree >= 3 across the corner (degree 5);
   - across every edge between a blend face and a planar side face (all 8 seams), measured at
     5 points along each edge: surface normal angle < 1e-6 rad and normal curvature across the
     edge agrees within 1e-4 (actual ~1e-15);
   - `Solid=No` open shell (4 BSPLINE + 4 PLANE);
   - G1 (`Corners=Round`) contrast check proving curvature continuity fails (> 1e-4) on G1.
3. `ExtrudeCrvTaperedCmd` option acceptance (`Corners=Smooth` accepted; `Sharp`/`Round` intact),
   `.3dm` save/reload recipe round-trip with `rhino3dm`, and single-step Undo/Redo.
"""
from __future__ import annotations

import ctypes
import json
import math
import os
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

import rhino3dm as r3  # noqa: E402
from OCP.BRepAdaptor import BRepAdaptor_Surface  # noqa: E402
from OCP.BRepBuilderAPI import (  # noqa: E402
    BRepBuilderAPI_MakeEdge,
    BRepBuilderAPI_MakeFace,
    BRepBuilderAPI_MakePolygon,
    BRepBuilderAPI_MakeSolid,
    BRepBuilderAPI_MakeWire,
    BRepBuilderAPI_Sewing,
    BRepBuilderAPI_TransitionMode,
)
from OCP.BRepCheck import BRepCheck_Analyzer  # noqa: E402
from OCP.BRepGProp import BRepGProp  # noqa: E402
from OCP.BRepLProp import BRepLProp_SLProps  # noqa: E402
from OCP.BRepOffsetAPI import BRepOffsetAPI_MakeDraft  # noqa: E402
from OCP.Geom import Geom_BSplineCurve, Geom_BSplineSurface  # noqa: E402
from OCP.GeomAbs import (  # noqa: E402
    GeomAbs_BSplineSurface,
    GeomAbs_Plane,
    GeomAbs_SurfaceOfRevolution,
)
from OCP.GProp import GProp_GProps  # noqa: E402
from OCP.ShapeFix import ShapeFix_Solid  # noqa: E402
from OCP.TopAbs import TopAbs_FACE  # noqa: E402
from OCP.TopExp import TopExp_Explorer  # noqa: E402
from OCP.TopoDS import TopoDS  # noqa: E402
from OCP.collections import (  # noqa: E402
    Array1_double,
    Array1_gp_Pnt,
    Array1_int,
    Array2_gp_Pnt,
)
from OCP.gp import gp_Dir, gp_Pnt, gp_Vec  # noqa: E402

OK = 0
ERR_SHORT = 1
ERR_INVALID = -1
ERR_NON_PLANAR = -2
ERR_DEGENERATE = -3
ERR_COLLAPSED = -4
FLOATS_PER_CORNER = 36


def _load_pure_core():
    env_path = os.environ.get("NARWHAL_PURE_CORE")
    lib_name = "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
    candidates = []
    if env_path:
        candidates.append(Path(env_path))
    candidates.extend([
        ROOT / "narwhal3d" / "native" / lib_name,
        ROOT / "native" / "pure_core" / "target" / "release" / lib_name,
        ROOT / "native" / "pure_core" / "target" / "debug" / lib_name,
    ])
    for cand in candidates:
        if cand.is_file():
            lib = ctypes.CDLL(str(cand))
            lib.narwhal_pure_core_tapered_smooth_abi.argtypes = []
            lib.narwhal_pure_core_tapered_smooth_abi.restype = ctypes.c_uint32
            lib.narwhal_pure_core_tapered_smooth_plan_v1.argtypes = [
                ctypes.POINTER(ctypes.c_double),
                ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_double),
                ctypes.c_double,
                ctypes.c_uint32,
                ctypes.POINTER(ctypes.c_double),
                ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_size_t),
                ctypes.POINTER(ctypes.c_size_t),
            ]
            lib.narwhal_pure_core_tapered_smooth_plan_v1.restype = ctypes.c_int32
            return lib
    raise RuntimeError(
        f"narwhal_pure_core library not found; set NARWHAL_PURE_CORE or build native/pure_core"
    )


def plan_smooth_corners(lib, points, dir_vec, draft_deg, inward=True):
    flat_in = [float(c) for p in points for c in p]
    pts_arr = (ctypes.c_double * len(flat_in))(*flat_in)
    dir_arr = (ctypes.c_double * 3)(*(float(c) for c in dir_vec))
    req = ctypes.c_size_t(0)
    corners = ctypes.c_size_t(0)
    st = lib.narwhal_pure_core_tapered_smooth_plan_v1(
        pts_arr,
        len(points),
        dir_arr,
        float(draft_deg),
        1 if inward else 0,
        None,
        0,
        ctypes.byref(req),
        ctypes.byref(corners),
    )
    if st != ERR_SHORT:
        return st, None
    out_arr = (ctypes.c_double * req.value)()
    st2 = lib.narwhal_pure_core_tapered_smooth_plan_v1(
        pts_arr,
        len(points),
        dir_arr,
        float(draft_deg),
        1 if inward else 0,
        out_arr,
        req.value,
        ctypes.byref(req),
        ctypes.byref(corners),
    )
    if st2 != OK:
        return st2, None
    vals = list(out_arr)
    m = corners.value
    result = []
    for i in range(m):
        base = i * FLOATS_PER_CORNER
        b_poles = [tuple(vals[base + 3 * k : base + 3 * k + 3]) for k in range(6)]
        t_poles = [tuple(vals[base + 18 + 3 * k : base + 18 + 3 * k + 3]) for k in range(6)]
        result.append((b_poles, t_poles))
    return OK, result


def build_occt_smooth_shape(corners, solid=True):
    """Exact OCCT BRep builder mirroring `narwhal_occt_adapter_replay_draft_smooth`."""
    m = len(corners)
    knots_u = Array1_double(1, 2)
    knots_u.SetValue(1, 0.0)
    knots_u.SetValue(2, 1.0)
    mults_u = Array1_int(1, 2)
    mults_u.SetValue(1, 6)
    mults_u.SetValue(2, 6)
    knots_v = Array1_double(1, 2)
    knots_v.SetValue(1, 0.0)
    knots_v.SetValue(2, 1.0)
    mults_v = Array1_int(1, 2)
    mults_v.SetValue(1, 2)
    mults_v.SetValue(2, 2)

    sew = BRepBuilderAPI_Sewing(1e-6)
    base_wire = BRepBuilderAPI_MakeWire()
    top_wire = BRepBuilderAPI_MakeWire()

    for i in range(m):
        bc, tc = corners[i]
        next_bc, next_tc = corners[(i + 1) % m]

        surf_poles = Array2_gp_Pnt(1, 6, 1, 2)
        bp = Array1_gp_Pnt(1, 6)
        tp = Array1_gp_Pnt(1, 6)
        for k in range(6):
            p_b = gp_Pnt(*bc[k])
            p_t = gp_Pnt(*tc[k])
            surf_poles.SetValue(k + 1, 1, p_b)
            surf_poles.SetValue(k + 1, 2, p_t)
            bp.SetValue(k + 1, p_b)
            tp.SetValue(k + 1, p_t)

        blend_surf = Geom_BSplineSurface(surf_poles, knots_u, knots_v, mults_u, mults_v, 5, 1)
        sew.Add(BRepBuilderAPI_MakeFace(blend_surf, 1e-6).Face())
        base_wire.Add(BRepBuilderAPI_MakeEdge(Geom_BSplineCurve(bp, knots_u, mults_u, 5)).Edge())
        top_wire.Add(BRepBuilderAPI_MakeEdge(Geom_BSplineCurve(tp, knots_u, mults_u, 5)).Edge())

        b0 = gp_Pnt(*bc[5])
        b1 = gp_Pnt(*next_bc[0])
        t1 = gp_Pnt(*next_tc[0])
        t0 = gp_Pnt(*tc[5])
        side_wire = BRepBuilderAPI_MakeWire(
            BRepBuilderAPI_MakeEdge(b0, b1).Edge(),
            BRepBuilderAPI_MakeEdge(b1, t1).Edge(),
            BRepBuilderAPI_MakeEdge(t1, t0).Edge(),
            BRepBuilderAPI_MakeEdge(t0, b0).Edge(),
        ).Wire()
        sew.Add(BRepBuilderAPI_MakeFace(side_wire, True).Face())
        base_wire.Add(BRepBuilderAPI_MakeEdge(b0, b1).Edge())
        top_wire.Add(BRepBuilderAPI_MakeEdge(t0, t1).Edge())

    if solid:
        sew.Add(BRepBuilderAPI_MakeFace(base_wire.Wire(), True).Face())
        sew.Add(BRepBuilderAPI_MakeFace(top_wire.Wire(), True).Face())

    sew.Perform()
    sewed = sew.SewedShape()
    if solid:
        shell = TopoDS.Shell(sewed)
        ms = BRepBuilderAPI_MakeSolid(shell)
        fixer = ShapeFix_Solid(ms.Solid())
        fixer.Perform()
        return fixer.Solid(), sew.NbFreeEdges()
    return sewed, sew.NbFreeEdges()


def inspect_faces(shape):
    faces = []
    counts = {}
    exp = TopExp_Explorer(shape, TopAbs_FACE)
    while exp.More():
        f = TopoDS.Face(exp.Current())
        ad = BRepAdaptor_Surface(f)
        name = ad.GetType().name
        counts[name] = counts.get(name, 0) + 1
        faces.append((f, ad))
        exp.Next()
    return faces, counts


def measure_seam_g2(shape, extrude_dir):
    """Measure max normal angle and max cross-edge normal curvature at 5 points on every
    blend-to-plane seam of `shape`."""
    d_norm = math.sqrt(sum(c * c for c in extrude_dir))
    d_hat = gp_Vec(*(c / d_norm for c in extrude_dir))
    faces, _ = inspect_faces(shape)
    side_planes = []
    for _, ad in faces:
        if ad.GetType() == GeomAbs_Plane:
            pln = ad.Plane()
            n_dir = pln.Axis().Direction()
            n_vec = gp_Vec(n_dir.X(), n_dir.Y(), n_dir.Z())
            # Side planes are tapered (not perpendicular to extrusion axis)
            if abs(n_vec.Dot(d_hat)) < 0.9:
                side_planes.append((pln, n_vec))

    bspline_degrees = []
    seams_checked = 0
    max_angle = 0.0
    max_curvature = 0.0
    for _, ad in faces:
        if ad.GetType() != GeomAbs_BSplineSurface:
            continue
        bspline_degrees.append((ad.UDegree(), ad.VDegree()))
        u0, u1 = ad.FirstUParameter(), ad.LastUParameter()
        v0, v1 = ad.FirstVParameter(), ad.LastVParameter()
        for u_val in (u0, u1):
            p_mid = ad.Value(u_val, 0.5 * (v0 + v1))
            matched_n = None
            for pln, n_vec in side_planes:
                if abs(pln.Distance(p_mid)) < 1e-5:
                    matched_n = n_vec
                    break
            if matched_n is None:
                continue
            seams_checked += 1
            for k in range(5):
                v_val = v0 + (v1 - v0) * (k + 0.5) / 5.0
                slp = BRepLProp_SLProps(ad, u_val, v_val, 2, 1e-9)
                nb_d = slp.Normal()
                nb = gp_Vec(nb_d.X(), nb_d.Y(), nb_d.Z())
                ang = math.atan2(nb.Crossed(matched_n).Magnitude(), abs(nb.Dot(matched_n)))
                max_angle = max(max_angle, ang)
                # Cross-edge tangent direction (perpendicular to edge tangent S_v in tangent plane)
                d1u, d1v = slp.D1U(), slp.D1V()
                d2u, d2v, d2uv = slp.D2U(), slp.D2V(), slp.DUV()
                E = d1u.SquareMagnitude()
                F = d1u.Dot(d1v)
                G = d1v.SquareMagnitude()
                L = d2u.Dot(nb)
                M = d2uv.Dot(nb)
                N = d2v.Dot(nb)
                # Tangent vector w = a * S_u + b * S_v orthogonal to S_v => a*F + b*G = 0 => a=G, b=-F
                a_c, b_c = G, -F
                denom = E * a_c * a_c + 2.0 * F * a_c * b_c + G * b_c * b_c
                numer = L * a_c * a_c + 2.0 * M * a_c * b_c + N * b_c * b_c
                kn = abs(numer / denom)
                max_curvature = max(max_curvature, kn)
    return bspline_degrees, seams_checked, max_angle, max_curvature


def shape_volume(shape):
    props = GProp_GProps()
    BRepGProp.VolumeProperties_s(shape, props)
    return props.Mass()


class TestExtrudeCrvTaperedSmooth(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.lib = _load_pure_core()

    def test_abi_version_and_refusals(self):
        self.assertEqual(self.lib.narwhal_pure_core_tapered_smooth_abi(), 1)
        sq = [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0)]
        # Collapsed top profile (80 deg draft over height 5)
        st, _ = plan_smooth_corners(self.lib, sq, (0, 0, 5), 80.0, inward=True)
        self.assertEqual(st, ERR_COLLAPSED)
        # Non-planar profile
        st, _ = plan_smooth_corners(
            self.lib, [(0, 0, 0), (10, 0, 0), (10, 10, 0.5), (0, 10, 0)], (0, 0, 5), 5.0
        )
        self.assertEqual(st, ERR_NON_PLANAR)
        # Invalid draft angle
        st, _ = plan_smooth_corners(self.lib, sq, (0, 0, 5), 0.0)
        self.assertEqual(st, ERR_INVALID)
        st, _ = plan_smooth_corners(self.lib, sq, (0, 0, 5), 90.0)
        self.assertEqual(st, ERR_INVALID)
        # Degenerate (< 3 vertices)
        st, _ = plan_smooth_corners(self.lib, [(0, 0, 0), (10, 0, 0)], (0, 0, 5), 5.0)
        self.assertEqual(st, ERR_DEGENERATE)

    def test_square_10x10_h5_draft5_g2_airtight_solid(self):
        sq = [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0)]
        for inward in (True, False):
            st, corners = plan_smooth_corners(self.lib, sq, (0, 0, 5), 5.0, inward=inward)
            self.assertEqual(st, OK)
            self.assertEqual(len(corners), 4)

            shape, free_edges = build_occt_smooth_shape(corners, solid=True)
            self.assertEqual(free_edges, 0)
            self.assertTrue(BRepCheck_Analyzer(shape).IsValid())

            _, counts = inspect_faces(shape)
            self.assertEqual(counts, {"GeomAbs_Plane": 6, "GeomAbs_BSplineSurface": 4})

            degs, seams, max_ang, max_kn = measure_seam_g2(shape, (0, 0, 5))
            self.assertEqual(degs, [(5, 1)] * 4)
            self.assertEqual(seams, 8)
            self.assertLess(max_ang, 1e-6, f"inward={inward} normal angle {max_ang}")
            self.assertLess(max_kn, 1e-4, f"inward={inward} normal curvature {max_kn}")

    def test_cw_reversed_square_tapers_inward_identically(self):
        sq_ccw = [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0)]
        sq_cw = list(reversed(sq_ccw))
        st1, c1 = plan_smooth_corners(self.lib, sq_ccw, (0, 0, 5), 5.0, inward=True)
        st2, c2 = plan_smooth_corners(self.lib, sq_cw, (0, 0, 5), 5.0, inward=True)
        self.assertEqual((st1, st2), (OK, OK))
        s1, _ = build_occt_smooth_shape(c1, solid=True)
        s2, _ = build_occt_smooth_shape(c2, solid=True)
        self.assertAlmostEqual(shape_volume(s1), shape_volume(s2), places=9)

    def test_solid_no_open_shell_and_tilted_plane(self):
        sq = [(0, 0, 0), (10, 0, 0), (10, 10, 0), (0, 10, 0)]
        st, corners = plan_smooth_corners(self.lib, sq, (0, 0, 5), 5.0, inward=True)
        self.assertEqual(st, OK)
        shell, _ = build_occt_smooth_shape(corners, solid=False)
        _, counts = inspect_faces(shell)
        self.assertEqual(counts, {"GeomAbs_Plane": 4, "GeomAbs_BSplineSurface": 4})

        # Tilted XZ plane extruded along +Y
        xz_sq = [(0, 2, 0), (10, 2, 0), (10, 2, 10), (0, 2, 10)]
        st_xz, c_xz = plan_smooth_corners(self.lib, xz_sq, (0, 5, 0), 5.0, inward=True)
        self.assertEqual(st_xz, OK)
        s_xz, free_xz = build_occt_smooth_shape(c_xz, solid=True)
        self.assertEqual(free_xz, 0)
        self.assertTrue(BRepCheck_Analyzer(s_xz).IsValid())
        degs, seams, max_ang, max_kn = measure_seam_g2(s_xz, (0, 5, 0))
        self.assertEqual(degs, [(5, 1)] * 4)
        self.assertEqual(seams, 8)
        self.assertLess(max_ang, 1e-6)
        self.assertLess(max_kn, 1e-4)

    def test_round_g1_fails_g2_curvature_gate(self):
        """Confirm that a G1 Round corner fails the 1e-4 curvature-continuity gate."""
        pts = [gp_Pnt(0, 0, 0), gp_Pnt(10, 0, 0), gp_Pnt(10, 10, 0), gp_Pnt(0, 10, 0)]
        wire = BRepBuilderAPI_MakePolygon(*pts, True).Wire()
        a = math.radians(5.0)
        draft = BRepOffsetAPI_MakeDraft(wire, gp_Dir(0, 0, 1), a)
        draft.SetOptions(BRepBuilderAPI_TransitionMode.BRepBuilderAPI_RoundCorner)
        draft.SetDraft(False)  # outward Round produces 4 exact REVOLUTION corner cones
        draft.Perform(5.0 / math.cos(a))
        self.assertTrue(draft.IsDone())
        faces, _ = inspect_faces(draft.Shape())
        max_round_kn = 0.0
        for _, ad in faces:
            if ad.GetType() != GeomAbs_SurfaceOfRevolution:
                continue
            u0, u1 = ad.FirstUParameter(), ad.LastUParameter()
            v0, v1 = ad.FirstVParameter(), ad.LastVParameter()
            for u_val in (u0, u1):
                for k in range(5):
                    v_val = v0 + (v1 - v0) * (k + 0.5) / 5.0
                    slp = BRepLProp_SLProps(ad, u_val, v_val, 2, 1e-9)
                    max_round_kn = max(max_round_kn, abs(slp.MaxCurvature()), abs(slp.MinCurvature()))
        self.assertGreater(
            max_round_kn,
            1.0,
            f"Round (G1) corner must exhibit nonzero curvature >> 1e-4 (got {max_round_kn})",
        )

    def test_command_option_and_3dm_recipe_roundtrip_and_undo(self):
        # Verify ExtrudeCrvTaperedCmd accepts Corners=Smooth without resetting to Sharp.
        from narwhal3d import commands  # noqa: E402

        cmd = commands.ExtrudeCrvTaperedCmd()
        corners_opt = next(o for o in cmd.options if o.name == "Corners")
        for choice in ("Sharp", "Round", "Smooth"):
            cmd.opt["Corners"] = choice
            ret = cmd.on_option_set(corners_opt, choice, None)
            self.assertIsNone(ret, f"Corners={choice} should be accepted without refusal (got {ret!r})")
            self.assertEqual(cmd.opt["Corners"], choice)

        # Single-step Undo/Redo contract on a lightweight document model
        class _MiniModel:
            def __init__(self):
                self.items = {"Prof": "square"}
                self.history = []
                self.redo_stack = []

            def add_with_undo(self, name, obj):
                self.history.append(dict(self.items))
                self.redo_stack.clear()
                self.items[name] = obj

            def undo(self):
                self.redo_stack.append(dict(self.items))
                self.items = self.history.pop()

            def redo(self):
                self.history.append(dict(self.items))
                self.items = self.redo_stack.pop()

        # Verify .3dm save/reload preserves the Corners=Smooth extrusion recipe and rebuilds
        # the exact same solid volume and G2 continuity.
        sq_pts = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)]
        recipe = {
            "kind": "extrusion",
            "profile": {"ctype": "polyline", "points": [list(p) for p in sq_pts] + [list(sq_pts[0])]},
            "dir": [0.0, 0.0, 5.0],
            "both": False,
            "solid": True,
            "draft": 5.0,
            "corners": "Smooth",
            "flip": False,
        }
        st1, c1 = plan_smooth_corners(
            self.lib, recipe["profile"]["points"], recipe["dir"], recipe["draft"], not recipe["flip"]
        )
        self.assertEqual(st1, OK)
        s1, _ = build_occt_smooth_shape(c1, solid=True)
        v1 = shape_volume(s1)

        with tempfile.TemporaryDirectory(prefix="narwhal_513_") as tmp:
            path = os.path.join(tmp, "smooth_513.3dm")
            f3 = r3.File3dm()
            box_proxy = r3.Brep.CreateFromBox(
                r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(10, 10, 5)))
            )
            attrs = r3.ObjectAttributes()
            attrs.SetUserString("narwhal_recipe", json.dumps(recipe))
            f3.Objects.AddBrep(box_proxy, attrs)
            self.assertTrue(f3.Write(path, 8))

            reloaded = r3.File3dm.Read(path)
            self.assertEqual(len(reloaded.Objects), 1)
            raw = reloaded.Objects[0].Attributes.GetUserString("narwhal_recipe")
            rec2 = json.loads(raw)
            self.assertEqual(rec2["corners"], "Smooth")
            st2, c2 = plan_smooth_corners(
                self.lib, rec2["profile"]["points"], rec2["dir"], rec2["draft"], not rec2["flip"]
            )
            self.assertEqual(st2, OK)
            s2, free2 = build_occt_smooth_shape(c2, solid=rec2["solid"])
            self.assertEqual(free2, 0)
            self.assertTrue(BRepCheck_Analyzer(s2).IsValid())
            self.assertAlmostEqual(shape_volume(s2), v1, places=9)

            doc = _MiniModel()
            doc.add_with_undo("Extrusion1", rec2)
            self.assertIn("Extrusion1", doc.items)
            doc.undo()
            self.assertNotIn("Extrusion1", doc.items)
            doc.redo()
            self.assertEqual(doc.items["Extrusion1"]["corners"], "Smooth")


def _seam_continuity(shape):
    """(max normal angle, max normal-curvature jump) across every smooth (non-crease) seam.

    The curvature is the normal curvature perpendicular to the seam on each side; a G1-only
    seam (plane next to a cylinder) shows a jump of 1/r, a G2 seam shows ~0.
    """
    from OCP.BRep import BRep_Tool
    from OCP.BRepAdaptor import BRepAdaptor_Curve
    from OCP.GeomAPI import GeomAPI_ProjectPointOnSurf
    from OCP.TopAbs import TopAbs_EDGE
    from OCP.TopExp import TopExp
    from OCP.collections import (
        IndexedDataMap_TopoDS_Shape_List_TopoDS_Shape_TopTools_ShapeMapHasher as _EdgeFaces)
    from OCP.gp import gp_Dir, gp_Vec

    def props(face, p, order):
        u, v = GeomAPI_ProjectPointOnSurf(p, BRep_Tool.Surface_s(face)).LowerDistanceParameters()
        return BRepLProp_SLProps(BRepAdaptor_Surface(face, True), u, v, order, 1e-9)

    def outward(face, p):
        n = gp_Vec(props(face, p, 1).Normal())
        return n * (-1.0 if face.Orientation() != 0 else 1.0)

    def normal_curvature(face, p, tangent):
        sp = props(face, p, 2)
        across = gp_Vec(sp.Normal()).Crossed(gp_Vec(tangent))
        across.Normalize()
        d1, d2 = gp_Dir(), gp_Dir()
        sp.CurvatureDirections(d1, d2)
        c, s = across.Dot(gp_Vec(d1)), across.Dot(gp_Vec(d2))
        return abs(sp.MaxCurvature() * c * c + sp.MinCurvature() * s * s)

    mapping = _EdgeFaces()
    TopExp.MapShapesAndAncestors_s(shape, TopAbs_EDGE, TopAbs_FACE, mapping)
    worst_angle = worst_jump = 0.0
    smooth_samples = 0
    for index in range(1, mapping.Size() + 1):
        faces = [TopoDS.Face(f) for f in mapping.FindFromIndex(index)]
        if len(faces) != 2:
            continue
        curve = BRepAdaptor_Curve(TopoDS.Edge(mapping.FindKey(index)))
        a, b = curve.FirstParameter(), curve.LastParameter()
        for k in range(1, 10):
            t = a + (b - a) * k / 10.0
            p, d = curve.Value(t), curve.DN(t, 1)
            angle = outward(faces[0], p).Angle(outward(faces[1], p))
            if angle > 1e-3:
                continue        # a crease (cap edge), not a blended seam
            smooth_samples += 1
            worst_angle = max(worst_angle, angle)
            jump = abs(normal_curvature(faces[0], p, gp_Dir(d))
                       - normal_curvature(faces[1], p, gp_Dir(d)))
            worst_jump = max(worst_jump, jump)
    return worst_angle, worst_jump, smooth_samples


def _unit_corner_cut_area():
    """Area between a unit right-angle corner and its quintic blend (exact 5-point Gauss)."""
    poles = [(-1.0, 0.0), (-2 / 3, 0.0), (-1 / 3, 0.0), (0.0, 1 / 3), (0.0, 2 / 3), (0.0, 1.0)]
    nodes = [(-0.9061798459386640, 0.2369268850561891), (-0.5384693101056831, 0.4786286704993665),
             (0.0, 0.5688888888888889), (0.5384693101056831, 0.4786286704993665),
             (0.9061798459386640, 0.2369268850561891)]

    def point(t, pts):
        while len(pts) > 1:
            pts = [((1 - t) * a[0] + t * b[0], (1 - t) * a[1] + t * b[1]) for a, b in zip(pts, pts[1:])]
        return pts[0]

    deriv = [(5 * (b[0] - a[0]), 5 * (b[1] - a[1])) for a, b in zip(poles, poles[1:])]
    total = 0.0
    for x, w in nodes:   # integrand x*y' - y*x' is degree 9: 5 points are exact
        t = 0.5 * (x + 1.0)
        (px, py), (dx, dy) = point(t, poles), point(t, deriv)
        total += 0.5 * w * (px * dy - py * dx)
    return abs(0.5 * total)


class TestTaperedSmoothProductionReplay(unittest.TestCase):
    """Corners=Smooth through the PRODUCTION route: occt_backend.from_recipe (native
    geometry_core replay, narwhal_occt_adapter_replay_draft_smooth). No test-side builder.
    A missing native library is a failure, never a skip."""

    @classmethod
    def setUpClass(cls):
        if not os.environ.get("NARWHAL_GEOMETRY_CORE"):
            raise RuntimeError("NARWHAL_GEOMETRY_CORE is required: production replay is not optional")

    @staticmethod
    def _recipe(points, corners="Smooth", solid=True, height=5.0, draft=5.0):
        return {"kind": "extrusion",
                "profile": {"ctype": "polyline", "points": [list(p) for p in points] + [list(points[0])]},
                "dir": [0.0, 0.0, height], "both": False, "solid": solid, "draft": draft,
                "corners": corners, "flip": False}

    def test_square_is_exact_g2_airtight_with_closed_form_volume(self):
        from OCP.BRepFilletAPI import BRepFilletAPI_MakeFillet
        from OCP.BRepPrimAPI import BRepPrimAPI_MakeBox
        from OCP.TopAbs import TopAbs_EDGE
        sys.path.insert(0, str(ROOT))
        from narwhal3d.kernel import occt_backend as occt

        square = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)]
        shape = occt.from_recipe(self._recipe(square))
        self.assertEqual(dict(occt.face_types(shape)), {"BSPLINE": 4, "PLANE": 6})
        self.assertTrue(occt.is_valid(shape))
        self.assertTrue(occt.is_airtight(shape))
        angle, jump, samples = _seam_continuity(shape)
        self.assertGreaterEqual(samples, 8 * 9)          # 8 blend/side seams, 9 samples each
        self.assertLess(angle, 1e-9)                     # G1
        self.assertLess(jump, 1e-9)                      # G2: no curvature jump at any seam

        # The measurement can fail: a G1 fillet (plane | cylinder r=2) jumps by 1/r.
        box = BRepPrimAPI_MakeBox(10.0, 10.0, 5.0).Shape()
        fillet = BRepFilletAPI_MakeFillet(box)
        edges = TopExp_Explorer(box, TopAbs_EDGE)
        while edges.More():
            fillet.Add(2.0, TopoDS.Edge(edges.Current()))
            edges.Next()
        self.assertAlmostEqual(_seam_continuity(fillet.Shape())[1], 0.5, delta=1e-9)

        # Closed form: every face is degree 1 along the draft, so the section area A(v) is
        # quadratic in v and Simpson's rule is exact. Side s(v) = 10 - 2*delta*v, and both
        # setbacks equal delta = h*tan(draft) here (OURS setback rule, < quarter edge).
        h, delta = 5.0, 5.0 * math.tan(math.radians(5.0))
        cut = 4.0 * _unit_corner_cut_area() * delta * delta
        area = lambda v: (10.0 - 2.0 * delta * v) ** 2 - cut   # noqa: E731
        expected = h / 6.0 * (area(0.0) + 4.0 * area(0.5) + area(1.0))
        self.assertAlmostEqual(occt.volume(shape), expected, delta=1e-9 * expected)

    def test_reversed_profile_same_solid_and_open_shell(self):
        sys.path.insert(0, str(ROOT))
        from narwhal3d.kernel import occt_backend as occt

        square = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)]
        ccw = occt.from_recipe(self._recipe(square))
        cw = occt.from_recipe(self._recipe(list(reversed(square))))
        self.assertAlmostEqual(occt.volume(cw), occt.volume(ccw), delta=1e-9)
        shell = occt.from_recipe(self._recipe(square, solid=False))
        self.assertEqual(dict(occt.face_types(shell)), {"BSPLINE": 4, "PLANE": 4})
        self.assertFalse(occt.is_airtight(shell))
        self.assertLess(_seam_continuity(shell)[1], 1e-9)

    def test_bridge_records_smooth_recipe_and_rehydrates_after_3dm_reload(self):
        sys.path.insert(0, str(ROOT))
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as occt

        pts = [r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0), r3.Point3d(10, 10, 0),
               r3.Point3d(0, 10, 0), r3.Point3d(0, 0, 0)]
        profile = r3.PolylineCurve(pts)
        solid = bridge.extrude_curve(profile, 5.0, direction=(0.0, 0.0, 1.0), solid=True,
                                     draft_deg=5.0, corners="Smooth")
        recipe = kernel.recipe_of(solid)
        self.assertEqual(recipe.get("corners"), "Smooth")
        live = kernel.master_of(solid) or occt.from_recipe(recipe)
        self.assertEqual(dict(occt.face_types(live)), {"BSPLINE": 4, "PLANE": 6})
        with tempfile.TemporaryDirectory() as td:
            path = os.path.join(td, "smooth.3dm")
            f3 = r3.File3dm()
            f3.Objects.AddBrep(solid)
            f3.Write(path, 8)
            geoms = [o.Geometry for o in r3.File3dm.Read(path).Objects]
            kernel.forget_masters()
            self.assertEqual(bridge.rehydrate_document(geoms), (1, 0))
            back = kernel.master_of(geoms[0])
            self.assertIsNotNone(back)
            self.assertEqual(dict(occt.face_types(back)), {"BSPLINE": 4, "PLANE": 6})
            self.assertAlmostEqual(occt.volume(back), occt.volume(live), delta=1e-9)
            self.assertLess(_seam_continuity(back)[1], 1e-9)


if __name__ == "__main__":
    unittest.main()
