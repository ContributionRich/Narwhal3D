"""Export selected objects to CAD, mesh, and 2-D vector formats.

The Export command saves selected objects to a new file without changing the active
model. Save / Save As may also route a whole model here when given another supported
format's extension.

Formats, and how exact each is:

* **.3dm** -- the selected objects, their layers and the model units, in a new file.
  Geometry is duplicated with its user strings, which carry the build recipes,
  so a solid reopens as the same analytic solid.
* **.step / .stp** -- the analytic OCCT solids -- the master, or one rebuilt from the
  recipe (`STEPControl_AsIs`: a cylinder stays a
  CYLINDRICAL_SURFACE). Anything without a master, or tagged mesh-derived, is REFUSED
  by name (`kernel.require_analytic`) -- a STEP file is what a shop machines from.
  The export is unit-aware: the file declares the model's unit and holds its numbers
  (MEASURED: an inch box writes `CONVERSION_BASED_UNIT('INCH')` with coordinates 1.0).
* **.stl / .obj** -- an export mesh of each solid's exact shape, made by OCCT's
  `BRepMesh` at an explicit chord TOLERANCE (the most a triangle may stray from the
  surface) and ANGLE. The document keeps its exact solid
  (this mesh is an output, never the document geometry). Model units; STL/OBJ carry none.
* **.dxf** -- the curves: lines, circles and arcs EXACT as LINE / CIRCLE / ARC,
  polylines as POLYLINE; anything else as a POLYLINE within the tolerance, and the
  message NAMES it approximate. Written in the MODEL's units, which the header declares
  (`$INSUNITS` 1 for inches, 4 for millimetres...) -- MEASURED, the reference application does the same
  (fileio/autocad_dwg_dxf_import_export.htm). Nothing is rescaled.
* **.cdr / .ai / .pdf / .svg** -- a 2-D snapshot of
  the ACTIVE parallel viewport at 1:1 on a page the size of the drawing, through the
  same pipeline as Print (`print2d`; exact for polynomial curves, <= 0.001 mm for
  circles; silhouettes and perspective refused by name). A perspective viewport cannot
  preserve drawing scale and units. SVG and the page-size message use the document's
  paper unit (`print2d.paper_unit`); PDF/AI/CDR are physical sizes (points, CDR units).

Not built: the per-format options dialogs, .dwg, IGES; DXF of surfaces and solids.
"""
from __future__ import annotations

import math
import os

from . import commands
from . import filedialog
from . import print2d

TEXT = commands.TEXT
OBJECTS_MULTI = commands.OBJECTS_MULTI
opts = commands.opts

EXPORT_FILTERS = (("3DM Models", "*.3dm"), ("STEP", "*.step *.stp"),
                  ("STL (Stereolithography)", "*.stl"), ("Wavefront OBJ", "*.obj"),
                  ("AutoCAD DXF", "*.dxf"), ("CorelDRAW 2015/X7", "*.cdr"),
                  ("Adobe Illustrator", "*.ai"), ("PDF", "*.pdf"), ("SVG", "*.svg"))
FORMATS = (".3dm", ".step", ".stp", ".stl", ".obj", ".dxf", ".cdr", ".ai", ".pdf", ".svg")

#: The export mesh's maximum angle between adjacent triangle normals. Tolerance
#: is the maximum distance between the exact object and the polygon mesh and defaults to
#: the document's absolute tolerance; the angle defaults to this value.
DEFAULT_MESH_ANGLE_DEG = 15.0


def _app():
    from .state import app_state

    return app_state


def _export_3dm(model, objs, path):
    import rhino3dm as r3
    from . import kernel

    out = r3.File3dm()
    try:
        out.Settings.ModelUnitSystem = model.file.Settings.ModelUnitSystem
    except Exception:  # noqa: BLE001
        pass
    # every layer, in order, so each object's LayerIndex still points at its layer
    for i in range(len(model.file.Layers)):
        out.Layers.Add(model.file.Layers[i])
    for obj in objs:
        geom = obj.Geometry.Duplicate()
        kernel.embed_recipe(geom)      # the file leaves this process: carry exact bytes
        out.Objects.Add(geom, obj.Attributes)
    tmp = f"{path}.saving-{os.getpid()}.tmp"
    if not out.Write(tmp, 8):
        raise OSError("the 3dm writer reported failure")
    try:
        model.write_unit_fields(tmp)
    except (ValueError, RuntimeError) as exc:
        os.remove(tmp)
        raise OSError(f"the custom unit could not be written ({exc})") from exc
    os.replace(tmp, path)
    return f"Exported {len(objs)} object(s) to {path}"


def _export_step(model, objs, path):
    from . import kernel
    from .kernel import occt_backend as ob

    _mm, unit = print2d.model_unit_mm(model)
    step_unit = ob.STEP_UNITS.get(unit)
    if step_unit is None:
        raise ValueError(f"STEP export of a {unit} model is not implemented yet (STEP "
                         f"has no unit for it here) -- nothing was written")
    shapes, refused = [], []
    legacy_checked = False
    for obj in objs:
        geom = obj.Geometry
        name = obj.Attributes.Name or "?"
        try:
            cold = _cold_step_operand(geom, kernel, ob)
        except kernel.KernelError as e:
            refused.append(f"{name} ({e})")
            continue
        if cold is not None:
            shapes.append(cold)
            continue
        if not legacy_checked:
            legacy_checked = True
            if not ob.available():
                raise ValueError("STEP export needs the OCCT kernel (vendor/occt), which is "
                                 "not available")
        try:
            kernel.require_analytic(geom, "STEP export")
        except Exception as e:  # noqa: BLE001
            refused.append(f"{name} ({e})")
            continue
        # the master when there is one, else rebuilt from the RECIPE -- a primitive
        # (Box, Cylinder, ...) is an exact rhino3dm brep with a recipe and no master,
        # MEASURED; the booleans take operands the same way
        from . import bridge

        shape = bridge._occt_operand(geom)
        if shape is None:
            refused.append(f"{name} (no analytic solid behind it -- curves and "
                           f"plain surfaces are not exported to STEP yet)")
            continue
        shapes.append(shape)
    if refused:
        raise ValueError("STEP export REFUSED, nothing written: " + "; ".join(refused))
    if not shapes:
        raise ValueError("nothing to export")
    tmp = f"{path}.saving-{os.getpid()}.tmp.step"
    if any(type(shape) is bytes for shape in shapes):
        parts = [shape if type(shape) is bytes else ob.shape_to_bytes(shape, triangles=False)
                 for shape in shapes]
        data = parts[0] if len(parts) == 1 else ob.compound_bytes(parts)
        ob.export_step_bytes(data, tmp, unit=step_unit)
    else:
        ob.export_step(ob.compound(shapes), tmp, unit=step_unit)
    os.replace(tmp, path)
    return f"Exported {len(shapes)} solid(s) to {path} (analytic STEP, {unit})"


def _cold_step_operand(geom, kernel, ob):
    """Prove the cold producer's shape, not the display proxy or its tag alone."""
    if kernel.representation_of(geom) != kernel.ANALYTIC_MASTER:
        return None
    cold = kernel.cold_master_brep(geom)
    if cold is None:
        return None
    recipe = kernel.recipe_of(geom)
    if not recipe or recipe.get("kind") not in ("tube", "extrusion"):
        return None  # other master producers retain their existing export path
    ob.verify_step_master(cold[0], recipe)
    return cold[0]


def _export_meshes(model, objs, tolerance, angle_deg):
    """``([(name, vertices, triangles)], skipped)`` -- an EXPORT mesh per solid/surface
    from its exact OCCT shape at `tolerance` / `angle_deg`; a document Mesh as itself.
    Raises ValueError naming any brep with no exact shape (never a silent facet soup)."""
    import rhino3dm as r3

    from . import bridge
    from .kernel import occt_backend as ob

    if not tolerance > 0:
        raise ValueError("the export mesh tolerance must be greater than zero")
    meshes, refused, skipped = [], [], []
    for obj in objs:
        geom = obj.Geometry
        name = obj.Attributes.Name or "object"
        if isinstance(geom, r3.Mesh):
            verts = [(v.X, v.Y, v.Z) for v in geom.Vertices]
            tris = []
            for i in range(len(geom.Faces)):
                f = geom.Faces[i]
                tris.append((f[0], f[1], f[2]))
                if f[2] != f[3]:
                    tris.append((f[0], f[2], f[3]))
            meshes.append((name, verts, tris))
            continue
        if not isinstance(geom, (r3.Brep, r3.Extrusion)):
            skipped.append(name)
            continue
        shape = bridge._occt_operand(geom) if ob.available() else None
        if shape is None:
            refused.append(name)
            continue
        verts, tris = bridge._weld_tessellation(
            *ob.tessellate(shape, float(tolerance), math.radians(float(angle_deg))))
        meshes.append((name, verts, tris))
    if refused:
        raise ValueError("mesh export REFUSED, nothing written: no exact shape behind "
                         + ", ".join(refused))
    if not meshes:
        raise ValueError("nothing to export -- STL and OBJ hold meshes, and no solid, "
                         "surface or mesh was selected")
    return meshes, skipped


def _export_stl(model, objs, path, tolerance, angle_deg):
    from . import stl_writer

    meshes, skipped = _export_meshes(model, objs, tolerance, angle_deg)
    tris = [(v[a], v[b], v[c]) for _n, v, t in meshes for a, b, c in t]
    tmp = f"{path}.saving-{os.getpid()}.tmp"
    stl_writer.write_stl(tmp, tris, binary=True)
    os.replace(tmp, path)
    return _mesh_message("STL", path, len(meshes), len(tris), tolerance, angle_deg,
                         model, skipped)


def _export_obj(model, objs, path, tolerance, angle_deg):
    from . import obj_writer

    meshes, skipped = _export_meshes(model, objs, tolerance, angle_deg)
    tmp = f"{path}.saving-{os.getpid()}.tmp"
    obj_writer.write_obj(tmp, meshes)
    os.replace(tmp, path)
    return _mesh_message("OBJ", path, len(meshes), sum(len(t) for _n, _v, t in meshes),
                         tolerance, angle_deg, model, skipped)


def _mesh_message(kind, path, n, ntri, tolerance, angle_deg, model, skipped):
    _mm, unit = print2d.model_unit_mm(model)
    msg = (f"Exported {n} object(s) to {path} ({kind}, {ntri} triangles, mesh tolerance "
           f"{tolerance:g} {unit.lower()}, angle {angle_deg:g} deg; the model keeps its "
           f"exact geometry)")
    if skipped:
        msg += f". NOT written ({kind} holds meshes only): " + ", ".join(skipped)
    return msg


def _approx_points(curve, tol, t0, t1):
    """Points along `curve` from t0 to t1 whose chords stay within `tol` (checked at the
    quarter, half and three-quarter points of every chord), in Rust
    (`native_nearest.dxf_approx_points`). Raises `native_nearest.DxfApproxRefused` for a curve
    it refuses."""
    from . import native_nearest

    return native_nearest.dxf_approx_points(curve, tol, t0, t1)


def _dxf_entities(curve, tol, k):
    """``(entities, exact)`` for one curve, coordinates scaled by `k`."""
    import rhino3dm as r3

    def P(p):
        return (p.X * k, p.Y * k, p.Z * k)

    if isinstance(curve, r3.PolyCurve):
        from . import native_nearest

        if curve.SegmentCount == 0:
            raise native_nearest.DxfApproxRefused("not written: empty PolyCurve")
        segs = curve.Explode()
        if not segs:
            raise native_nearest.DxfApproxRefused("not written: empty PolyCurve")
        out, exact = [], True
        for seg in segs:
            e, ex = _dxf_entities(seg, tol, k)
            out += e
            exact = exact and ex
        return out, exact
    if curve.IsLinear() and not curve.IsClosed:
        return [{"type": "LINE", "p0": P(curve.PointAtStart),
                 "p1": P(curve.PointAtEnd)}], True
    pl = curve.TryGetPolyline()
    if pl is not None and len(pl) >= 2:
        pts = [P(pl[i]) for i in range(len(pl))]
        closed = bool(curve.IsClosed)
        if closed and len(pts) > 2:
            pts = pts[:-1]
        return [{"type": "POLYLINE", "points": pts, "closed": closed}], True
    # R12 CIRCLE / ARC lie in the World XY plane here (no extrusion direction is
    # written), so only an arc whose plane IS horizontal travels exactly.
    if curve.IsCircle() or curve.IsArc():
        if curve.IsCircle():
            c = curve.TryGetCircle()
            plane, radius = c.Plane, c.Radius
        else:
            a = curve.TryGetArc()
            plane, radius = a.Plane, a.Radius
        z = plane.ZAxis
        if abs(abs(z.Z) - 1.0) < 1e-12:
            ctr = P(plane.Origin)
            if curve.IsCircle():
                return [{"type": "CIRCLE", "center": ctr, "radius": radius * k}], True
            s, e = curve.PointAtStart, curve.PointAtEnd
            a0 = math.degrees(math.atan2(s.Y - plane.Origin.Y, s.X - plane.Origin.X))
            a1 = math.degrees(math.atan2(e.Y - plane.Origin.Y, e.X - plane.Origin.X))
            if z.Z < 0:                    # clockwise seen from +Z: DXF runs CCW
                a0, a1 = a1, a0
            return [{"type": "ARC", "center": ctr, "radius": radius * k,
                     "start_deg": a0 % 360.0, "end_deg": a1 % 360.0}], True
    d = curve.Domain
    pts = [(x * k, y * k, zz * k) for x, y, zz in _approx_points(curve, tol, d.T0, d.T1)]
    closed = bool(curve.IsClosed)
    if closed and len(pts) > 2:
        pts = pts[:-1]
    return [{"type": "POLYLINE", "points": pts, "closed": closed}], False


def _export_dxf(model, objs, path, tolerance):
    import uuid
    import rhino3dm as r3

    from . import dxf_writer
    from . import native_dxf_export_plan
    from . import native_nearest

    _unit_mm, unit = print2d.model_unit_mm(model)
    tol = float(tolerance)
    items, entity_groups = [], []
    for obj in objs:
        geom = obj.Geometry
        name = obj.Attributes.Name or "object"
        obj_uuid = uuid.UUID(str(obj.Attributes.Id)).bytes
        if not isinstance(geom, r3.Curve):
            items.append((obj_uuid, native_dxf_export_plan.KIND_SKIPPED, False, 0,
                          name, "", (0, 0, 0), (0.0, 0.0, 0.0), ""))
            continue
        try:
            es, exact = _dxf_entities(geom, tol, 1.0)
        except native_nearest.DxfApproxRefused as exc:
            items.append((obj_uuid, native_dxf_export_plan.KIND_REFUSED, False, 0,
                          name, "", (0, 0, 0), (0.0, 0.0, 0.0), str(exc)))
            continue
        try:
            layer_record = model.file.Layers[int(obj.Attributes.LayerIndex)]
            layer = layer_record.Name or "0"
            layer_rgb = tuple(int(c) for c in layer_record.Color[:3])
        except Exception:  # noqa: BLE001
            layer = "0"
            layer_rgb = (0, 0, 0)
        rgb = print2d._rgb(model, obj, "DisplayColor")
        items.append((obj_uuid, native_dxf_export_plan.KIND_WRITTEN, bool(exact), len(es),
                      name, layer, layer_rgb, (float(rgb[0]), float(rgb[1]), float(rgb[2])), ""))
        entity_groups.append(es)
    plan = native_dxf_export_plan.plan_export(items, unit, tol, path)
    if not plan["exportable"]:
        raise ValueError(plan["message"])
    scale = plan["coord_scale"]
    entities = []
    for es, item_plan in zip(entity_groups, plan["item_plans"], strict=True):
        for e in es:
            if scale != 1.0:
                for key in ("p0", "p1", "center"):
                    if key in e:
                        e[key] = tuple(v * scale for v in e[key])
                if "radius" in e:
                    e["radius"] = e["radius"] * scale
                if "points" in e:
                    e["points"] = [tuple(v * scale for v in pt) for pt in e["points"]]
            e["layer"] = item_plan["layer"]
            e["true_color"] = item_plan["true_color"]
            entities.append(e)
    tmp = f"{path}.saving-{os.getpid()}.tmp"
    dxf_writer.write_dxf(tmp, entities, layers=plan["layers"], units=unit)
    os.replace(tmp, path)
    return plan["message"]


def _export_2d(model, objs, path, hairline=False, cdr_version=15):
    import ctypes as C
    import time
    import uuid
    from . import native_abi, native_vector_export, print_commands

    view = print_commands._view()
    low = path.lower()
    if low.endswith(".cdr"):
        if view.perspective:
            raise ValueError("a 2-D export of a PERSPECTIVE view cannot preserve scale -- "
                             "export from Top, Front, Right or another parallel view")
        setup = print2d.PageSetup(size=print2d.DRAWING, area="Extents", scale=1.0,
                                  color="PrintColor")
        page = print2d.build_page(model, view, setup, objects=objs)
        if not page.strokes:
            raise ValueError("nothing in the export prints as curves")
        print2d.write(path, page, os.path.splitext(os.path.basename(path))[0],
                      hairline=hairline, cdr_version=cdr_version)
        w, h, abbr = page.size_in_unit()
        msg = (f"Exported {len(page.strokes)} curve(s) to {path} at 1:1 "
               f"({w:.{print2d.PAPER_DIGITS[page.unit] - 2}f} x "
               f"{h:.{print2d.PAPER_DIGITS[page.unit] - 2}f} {abbr})"
               " as native CorelDRAW v15 (2015/X7 compatible)")
        if page.notes:
            msg += ". NOTE: " + "; ".join(page.notes)
        return msg

    if not low.endswith((".pdf", ".ai", ".svg")):
        raise ValueError(f"{path!r}: 2-D export writes .pdf, .ai, .svg or .cdr")

    start_type = native_abi.struct(
        "NarwhalVectorExportJobStartV1",
        "abi_version record_size flags reserved0:u32 job_uuid:u8[16] request:VectorRequestV1",
        {"VectorRequestV1": native_vector_export.Request},
    )
    status_type = native_abi.struct(
        "NarwhalVectorExportJobStatusV1",
        "abi_version record_size job_state:u32 failure_code:i32 job_uuid:u8[16] "
        "format flags:u32 required_bytes written_bytes:u64",
    )
    binding = native_abi.Binding(
        native_vector_export.NativeVectorError,
        native_abi.pure_core(native_vector_export.NativeVectorError),
        {
            "narwhal_vector_export_job_start_v1": "i32: *Start *u64",
            "narwhal_vector_export_job_poll_v1": "i32: u64 u32 u32 *Status *u8 usize",
            "narwhal_vector_export_job_cancel_v1": "i32: u64",
            "narwhal_vector_export_job_release_v1": "i32: u64",
        },
        abi=(("narwhal_pure_core_abi_version", 1),),
        ns={"Start": start_type, "Status": status_type},
        unavailable="required vector native library missing or stale: {exc}",
        missing="required vector native job export missing or stale: {exc}",
    )
    binding()
    start_fn, poll_fn, cancel_fn, release_fn = binding.fns

    pending = getattr(_export_2d, "_pending_tokens", None)
    if pending is None:
        pending = []
        _export_2d._pending_tokens = pending

    def _release_token(token_value):
        if not token_value:
            return True
        for _ in range(500):
            if release_fn(token_value) != -7:
                return True
            time.sleep(0.001)
        if token_value not in pending:
            pending.append(token_value)
        return False

    for stale_tok in list(pending):
        if _release_token(stale_tok):
            pending.remove(stale_tok)

    is_pdf = low.endswith((".pdf", ".ai"))
    flags = (2 if low.endswith(".ai") else 0) | (1 if view.perspective else 0)
    if view.perspective:
        req, _keep = native_vector_export._pack([], 1.0, 1.0, "", None, is_pdf)
        spec = start_type(1, C.sizeof(start_type), flags, 0,
                          (C.c_ubyte * 16)(*uuid.uuid4().bytes), req)
        tok = C.c_uint64(0)
        rc = start_fn(C.byref(spec), C.byref(tok))
        if tok.value:
            _release_token(tok.value)
        if rc == -9:
            raise ValueError("a 2-D export of a PERSPECTIVE view cannot preserve scale -- "
                             "export from Top, Front, Right or another parallel view")
        raise native_vector_export.NativeVectorError(
            f"vector export job perspective check failed ({rc})"
        )

    setup = print2d.PageSetup(size=print2d.DRAWING, area="Extents", scale=1.0,
                              color="PrintColor")
    page = print2d.build_page(model, view, setup, objects=objs)
    if not page.strokes:
        raise ValueError("nothing in the export prints as curves")

    unit_name, abbr, unit_mm = print2d.paper_unit(page.unit)
    unit_spec = None if is_pdf else (abbr, unit_mm, print2d.PAPER_DIGITS[unit_name])
    title = os.path.splitext(os.path.basename(path))[0]
    req, _keep = native_vector_export._pack(
        page.strokes, page.width_mm, page.height_mm, title, unit_spec, is_pdf
    )
    spec = start_type(1, C.sizeof(start_type), flags, 0,
                      (C.c_ubyte * 16)(*uuid.uuid4().bytes), req)
    tok = C.c_uint64(0)
    rc = start_fn(C.byref(spec), C.byref(tok))
    if rc == -9:
        if tok.value:
            _release_token(tok.value)
        raise ValueError("a 2-D export of a PERSPECTIVE view cannot preserve scale -- "
                         "export from Top, Front, Right or another parallel view")
    if rc == -11:
        if tok.value:
            _release_token(tok.value)
        raise ValueError("nothing in the export prints as curves")
    if rc != 0 or not tok.value:
        if tok.value:
            _release_token(tok.value)
        if rc in (-2, -3, -4, -5, -10):
            raise native_vector_export.VectorInputError(f"vector export job refused ({rc})")
        raise native_vector_export.NativeVectorError(f"vector export job start failed ({rc})")

    body_failed = False
    try:
        status = status_type()
        for _ in range(60_000):
            rc = poll_fn(tok.value, 1, C.sizeof(status_type), C.byref(status), None, 0)
            if rc not in (0, -3):
                raise native_vector_export.NativeVectorError(
                    f"vector export job poll failed ({rc})"
                )
            if status.job_state != 0:
                break
            time.sleep(0.0005)
        if status.job_state == 0:
            cancel_fn(tok.value)
            raise native_vector_export.NativeVectorError("vector export job timed out")
        if status.job_state == 2:
            raise native_vector_export.NativeVectorError("vector export job was cancelled")
        if status.job_state == 3:
            raise native_vector_export.NativeVectorError(
                f"vector export job failed ({status.failure_code})"
            )
        n = int(status.required_bytes)
        if not 16 <= n <= 512 * 1024 * 1024:
            raise native_vector_export.NativeVectorError(
                f"vector export job returned invalid byte count ({n})"
            )
        out = bytearray(n)
        view_buf = (C.c_ubyte * n).from_buffer(out)
        rc = poll_fn(tok.value, 1, C.sizeof(status_type), C.byref(status), view_buf, n)
        if rc != 0 or int(status.written_bytes) != n:
            raise native_vector_export.NativeVectorError(
                f"vector export job result copy failed ({rc})"
            )
        with open(path, "wb") as stream:
            stream.write(out)
    except Exception:
        body_failed = True
        if tok.value:
            cancel_fn(tok.value)
        raise
    finally:
        if tok.value and not _release_token(tok.value) and not body_failed:
            raise native_vector_export.NativeVectorError(
                "vector export job remained BUSY during release"
            )

    w, h, abbr = page.size_in_unit()
    msg = (f"Exported {len(page.strokes)} curve(s) to {path} at 1:1 "
           f"({w:.{print2d.PAPER_DIGITS[page.unit] - 2}f} x "
           f"{h:.{print2d.PAPER_DIGITS[page.unit] - 2}f} {abbr})")
    if page.notes:
        msg += ". NOTE: " + "; ".join(page.notes)
    return msg


def export_objects(model, objs, path, tolerance=None, angle_deg=None, hairline=False,
                   cdr_version=15):
    """Write `objs` to `path` by its extension. Returns ``(ok, message)``.

    `tolerance` (model units) and `angle_deg` drive the STL/OBJ export mesh and the DXF
    approximation; None = the document's absolute tolerance / `DEFAULT_MESH_ANGLE_DEG`."""
    path = os.path.abspath(os.path.expanduser((path or "").strip().strip('"')))
    ext = os.path.splitext(path)[1].lower()
    if ext not in FORMATS:
        return False, (f"exporting to {ext or 'a file with no extension'} is not "
                       f"implemented yet -- use " + ", ".join(FORMATS))
    if not os.path.isdir(os.path.dirname(path)):
        return False, f"the folder {os.path.dirname(path)!r} does not exist"
    if not objs:
        return False, "nothing to export"
    try:
        if ext == ".3dm":
            return True, _export_3dm(model, objs, path)
        if ext in (".step", ".stp"):
            return True, _export_step(model, objs, path)
        from . import units

        tol = float(tolerance) if tolerance else units.document_tolerance(model)
        ang = float(angle_deg) if angle_deg else DEFAULT_MESH_ANGLE_DEG
        if ext == ".stl":
            return True, _export_stl(model, objs, path, tol, ang)
        if ext == ".obj":
            return True, _export_obj(model, objs, path, tol, ang)
        if ext == ".dxf":
            return True, _export_dxf(model, objs, path, tol)
        return True, _export_2d(model, objs, path, hairline=hairline,
                                cdr_version=cdr_version)
    except ValueError as e:
        return False, str(e)
    except Exception as e:  # noqa: BLE001
        return False, f"could not export {path}: {e}"


class ExportCmd(commands.Command):
    name = "Export"
    description = ("Export the selected objects to a .3dm, .step, .stl, .obj, .dxf, .cdr, "
                   ".ai, .pdf or .svg file (the model itself is unchanged).")
    # Export-mesh and DXF approximation controls. Tolerance 0 uses the document's
    # absolute tolerance; Angle is in degrees.
    options = (
        opts.Option("Tolerance", opts.VALUE, default=0.0, value_kind="number",
                    help="export mesh tolerance (0 = the document's)"),
        opts.Option("Angle", opts.VALUE, default=DEFAULT_MESH_ANGLE_DEG,
                    value_kind="number", help="export mesh angle, degrees"),
        opts.Option("Hairline", opts.TOGGLE, default=False,
                    help="Write every CDR outline as CorelDRAW Hairline (0.003 inch)."),
        opts.Option("CDRVersion", opts.ENUM, default="15", choices=("15", "17"),
                    help="CDR 15 is the broad-compatible default; 17 is explicit opt-in."),
    )
    records_undo = False
    variable_points = False
    steps = [("Select objects to export:", OBJECTS_MULTI),
             ("Press Enter to choose the file, or type a file name:", TEXT)]
    preselect_names = 1
    cancel_on_empty_set = True

    def _enter_default(self, ctx):
        return "" if self.step_index == 1 else None

    def execute(self, ctx):
        names = self.args[0] if self.args else []
        target = self.args[1] if len(self.args) > 1 else ""
        model = ctx.model
        wanted = {str(n).lower() for n in (names or [])}
        objs = [o for o in model.file.Objects
                if (o.Attributes.Name or "").lower() in wanted]
        if not target:
            app = _app()
            start = os.path.join(filedialog.start_dir(app.doc_path),
                                 os.path.splitext(app.doc_title())[0] + ".3dm")
            status, target = filedialog.ask_save_path("Export", start, EXPORT_FILTERS)
            if status == filedialog.CANCEL:
                return "Export cancelled", True
            if status == filedialog.UNAVAILABLE:
                self.args = self.args[:1]
                self.step_index = 1
                return ("No file dialog is available (desktop portal) -- type the "
                        "file name (" + " ".join(FORMATS) + ")."), False
        ok, msg = export_objects(model, objs, target,
                                 tolerance=self.opt.get("Tolerance") or None,
                                 angle_deg=self.opt.get("Angle") or None,
                                 hairline=bool(self.opt.get("Hairline")),
                                 cdr_version=int(self.opt.get("CDRVersion") or 15))
        return msg, True


PROVIDED = (ExportCmd,)
for _cls in PROVIDED:
    _inst = _cls()
    commands.COMMANDS[_inst.name.lower()] = _inst
