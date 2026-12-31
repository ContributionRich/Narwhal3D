// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: exact solid edits on one master, by op.
//   1 Inset: planar face `index` gets an inner face, the exact planar offset of its outer
//     boundary inward by params[0] (BRepOffsetAPI_MakeOffset, sharp corners: the offset
//     of a straight edge is a straight edge, of an arc a concentric arc). params[1] Depth:
//     0 splits the face (ring + inner face), > 0 fuses the exact prism of the inner face
//     along the face's outward normal, < 0 cuts it. report[0] = the inner face's area.
//   2 SolidRepair: naked edges within params[0] of each other are sewn (BRepBuilderAPI_
//     Sewing: surfaces untouched, only edge tolerances grow); a closed result becomes a
//     solid. report[0] edges closed, report[1] naked edges left, report[2] 1 when solid.
//     Nothing to close writes no bytes (required = 0).
//   3 ReplaceEdge: edge `index` takes the exact 3-D curve of `extra` (one edge) when that
//     curve lies on every face of the edge within params[0] and its ends are the edge's
//     ends; each face's trim becomes the curve projected onto its surface (GeomProjLib,
//     exact for a plane), then BRepLib::SameParameter checks them within that tolerance.
//     report[0] = the curve's largest measured distance from the faces (65 points each),
//     report[1] = the new edge's length.
// Refused by reason (kPolicyRefused, *reason), never approximated:
//   1 the face is not planar            2 Inset distance too large for the face
//   3 Depth on an object that is not one closed solid
//   4 the face has holes                5 extra is not one curve
//   6 the curve's ends are not the edge's ends
//   7 the curve is farther than Tolerance from a face (report[0] the distance)
//   8 no such face / edge               9 the result is not a valid shape
//  10 ReplaceEdge on a seam edge (not implemented yet)
#include <BRepOffsetAPI_MakeOffset.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <BRepAlgoAPI_Fuse.hxx>
#include <BRepAlgoAPI_Cut.hxx>
#include <BRepGProp.hxx>
#include <GProp_GProps.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepAdaptor_Curve.hxx>
#include <BRepClass3d_SolidClassifier.hxx>
#include <GC_MakeArcOfCircle.hxx>

namespace {
struct SolidEditRefusal {
  std::int32_t reason;
};

std::int32_t solid_edit_naked(const TopoDS_Shape& s) {
  TopTools_IndexedDataMapOfShapeListOfShape map;
  TopExp::MapShapesAndAncestors(s, TopAbs_EDGE, TopAbs_FACE, map);
  std::int32_t n = 0;
  for (int i = 1; i <= map.Extent(); ++i) {
    const TopoDS_Edge& e = TopoDS::Edge(map.FindKey(i));
    if (BRep_Tool::Degenerated(e)) continue;
    const TopTools_ListOfShape& faces = map.FindFromIndex(i);
    if (faces.Extent() != 1) continue;
    if (BRep_Tool::IsClosed(e, TopoDS::Face(faces.First()))) continue;  // a seam
    ++n;
  }
  return n;
}

double solid_edit_area(const TopoDS_Shape& f) {
  GProp_GProps p;
  BRepGProp::SurfaceProperties(f, p);
  return p.Mass();
}

bool solid_edit_one_solid(const TopoDS_Shape& s) {
  TopTools_IndexedMapOfShape solids;
  TopExp::MapShapes(s, TopAbs_SOLID, solids);
  return solids.Extent() == 1 && solid_edit_naked(s) == 0;
}

TopoDS_Shape solid_edit_only_solid(const TopoDS_Shape& s) {
  TopTools_IndexedMapOfShape solids;
  TopExp::MapShapes(s, TopAbs_SOLID, solids);
  if (solids.Extent() != 1) throw SolidEditRefusal{9};
  return solids(1);
}

TopoDS_Shape solid_edit_inset(const TopoDS_Shape& shape, std::uint32_t index, double distance,
                              double depth, double* report) {
  if (!(distance > 0.0) || !std::isfinite(distance) || !std::isfinite(depth))
    throw std::invalid_argument("inset distance");
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  if (index >= static_cast<std::uint32_t>(faces.Extent())) throw SolidEditRefusal{8};
  const TopoDS_Face face = TopoDS::Face(faces(static_cast<int>(index) + 1));
  BRepAdaptor_Surface surface(face, false);
  if (surface.GetType() != GeomAbs_Plane) throw SolidEditRefusal{1};
  TopTools_IndexedMapOfShape wires;
  TopExp::MapShapes(face, TopAbs_WIRE, wires);
  if (wires.Extent() != 1) throw SolidEditRefusal{4};
  if (depth != 0.0 && !solid_edit_one_solid(shape)) throw SolidEditRefusal{3};
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  TopoDS_Face forward = face;
  forward.Orientation(TopAbs_FORWARD);
  BRepOffsetAPI_MakeOffset offset(forward, GeomAbs_Intersection);
  try {
    offset.Perform(-distance);
  } catch (const Standard_Failure&) {
    throw SolidEditRefusal{2};
  }
  if (!offset.IsDone()) throw SolidEditRefusal{2};
  TopTools_IndexedMapOfShape inner_wires;
  TopExp::MapShapes(offset.Shape(), TopAbs_WIRE, inner_wires);
  if (inner_wires.Extent() != 1) throw SolidEditRefusal{2};
  const TopoDS_Wire inner = TopoDS::Wire(inner_wires(1));
  if (!BRep_Tool::IsClosed(inner)) throw SolidEditRefusal{2};
  const gp_Pln plane = surface.Plane();
  BRepBuilderAPI_MakeFace make(plane, inner, true);
  if (!make.IsDone()) throw SolidEditRefusal{2};
  TopoDS_Face inner_face = make.Face();
  const double area = solid_edit_area(inner_face);
  // The inner loop must be the true offset: every point of it `distance` from the outer
  // loop and inside the face. An offset past half the face folds over and fails here.
  BRepExtrema_DistShapeShape gap(inner, outer);
  const double tol = 1e-7 * std::max(1.0, distance);
  if (!(area > Precision::Confusion()) || !gap.IsDone() ||
      std::abs(gap.Value() - distance) > tol || area >= solid_edit_area(face))
    throw SolidEditRefusal{2};
  TopoDS_Shape out;
  if (depth == 0.0) {
    BRepAlgoAPI_Splitter split;
    TopTools_ListOfShape args, tools;
    args.Append(shape);
    tools.Append(inner_face);
    split.SetArguments(args);
    split.SetTools(tools);
    split.Build();
    if (!split.IsDone()) throw SolidEditRefusal{9};
    out = split.Shape();
    TopTools_IndexedMapOfShape solids;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    if (solids.Extent() == 1) out = solid_edit_only_solid(out);
  } else {
    gp_Vec n(plane.Axis().Direction());
    if (face.Orientation() == TopAbs_REVERSED) n.Reverse();
    const TopoDS_Shape prism = BRepPrimAPI_MakePrism(inner_face, n * depth).Shape();
    if (depth > 0.0) {
      BRepAlgoAPI_Fuse fuse(shape, prism);
      if (!fuse.IsDone()) throw SolidEditRefusal{9};
      out = solid_edit_only_solid(fuse.Shape());
    } else {
      BRepAlgoAPI_Cut cut(shape, prism);
      if (!cut.IsDone()) throw SolidEditRefusal{9};
      out = solid_edit_only_solid(cut.Shape());
    }
  }
  if (!BRepCheck_Analyzer(out, true).IsValid()) throw SolidEditRefusal{9};
  report[0] = area;
  return out;
}

TopoDS_Shape solid_edit_repair(const TopoDS_Shape& shape, double tolerance, double* report) {
  if (!(tolerance > 0.0) || !std::isfinite(tolerance)) throw std::invalid_argument("tolerance");
  const std::int32_t before = solid_edit_naked(shape);
  report[0] = 0.0;
  report[1] = before;
  report[2] = solid_edit_one_solid(shape) ? 1.0 : 0.0;
  if (before == 0) return TopoDS_Shape();
  BRepBuilderAPI_Sewing sew(tolerance, true, true, true, false);
  for (TopExp_Explorer ex(shape, TopAbs_FACE); ex.More(); ex.Next()) sew.Add(ex.Current());
  sew.Perform();
  TopoDS_Shape out = sew.SewedShape();
  if (out.IsNull()) return TopoDS_Shape();
  const std::int32_t after = solid_edit_naked(out);
  if (after >= before) return TopoDS_Shape();
  if (after == 0 && out.ShapeType() == TopAbs_SHELL) {
    BRepBuilderAPI_MakeSolid solid(TopoDS::Shell(out));
    if (solid.IsDone()) {
      TopoDS_Solid s = solid.Solid();
      BRepLib::OrientClosedSolid(s);
      out = s;
    }
  }
  if (!BRepCheck_Analyzer(out, true).IsValid()) throw SolidEditRefusal{9};
  report[0] = before - after;
  report[1] = after;
  report[2] = solid_edit_one_solid(out) ? 1.0 : 0.0;
  return out;
}

TopoDS_Shape solid_edit_replace_edge(const TopoDS_Shape& shape, std::uint32_t index,
                                     const TopoDS_Shape& curve, double tolerance,
                                     double* report) {
  if (!(tolerance > 0.0) || !std::isfinite(tolerance)) throw std::invalid_argument("tolerance");
  TopTools_IndexedDataMapOfShapeListOfShape map;
  TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, map);
  if (index >= static_cast<std::uint32_t>(map.Extent())) throw SolidEditRefusal{8};
  TopoDS_Edge edge = TopoDS::Edge(map.FindKey(static_cast<int>(index) + 1));
  const TopTools_ListOfShape& edge_faces = map.FindFromIndex(static_cast<int>(index) + 1);
  TopTools_IndexedMapOfShape curve_edges;
  TopExp::MapShapes(curve, TopAbs_EDGE, curve_edges);
  if (curve_edges.Extent() != 1) throw SolidEditRefusal{5};
  const TopoDS_Edge with = TopoDS::Edge(curve_edges(1));
  double f = 0.0, l = 0.0;
  Handle(Geom_Curve) c = BRep_Tool::Curve(with, f, l);
  if (c.IsNull()) throw SolidEditRefusal{5};
  c = Handle(Geom_Curve)::DownCast(c->Copy());
  if (with.Orientation() == TopAbs_REVERSED) {
    const double rf = c->ReversedParameter(l), rl = c->ReversedParameter(f);
    c->Reverse();
    f = rf;
    l = rl;
  }
  // The largest distance of the curve from each face of the edge, measured at 65 points.
  double worst = 0.0;
  for (TopTools_ListIteratorOfListOfShape it(edge_faces); it.More(); it.Next()) {
    const TopoDS_Face& face = TopoDS::Face(it.Value());
    for (int k = 0; k <= 64; ++k) {
      const gp_Pnt p = c->Value(f + (l - f) * k / 64.0);
      BRepExtrema_DistShapeShape d(BRepBuilderAPI_MakeVertex(p).Vertex(), face);
      if (!d.IsDone()) throw SolidEditRefusal{9};
      worst = std::max(worst, d.Value());
    }
  }
  report[0] = worst;
  if (worst > tolerance) throw SolidEditRefusal{7};
  TopoDS_Vertex v0, v1;
  TopExp::Vertices(edge, v0, v1);
  const gp_Pnt e0 = BRep_Tool::Pnt(v0), e1 = BRep_Tool::Pnt(v1);
  gp_Pnt c0 = c->Value(f), c1 = c->Value(l);
  if (c0.Distance(e1) <= tolerance && c1.Distance(e0) <= tolerance &&
      !(c0.Distance(e0) <= tolerance && c1.Distance(e1) <= tolerance)) {
    const double rf = c->ReversedParameter(l), rl = c->ReversedParameter(f);
    c->Reverse();
    f = rf;
    l = rl;
    c0 = c->Value(f);
    c1 = c->Value(l);
  }
  if (c0.Distance(e0) > tolerance || c1.Distance(e1) > tolerance) throw SolidEditRefusal{6};
  BRep_Builder b;
  TopLoc_Location loc;
  // The trims: the new curve projected onto each face's surface (exact for a plane).
  std::vector<std::pair<TopoDS_Face, Handle(Geom2d_Curve)>> trims;
  for (TopTools_ListIteratorOfListOfShape it(edge_faces); it.More(); it.Next()) {
    const TopoDS_Face& face = TopoDS::Face(it.Value());
    if (BRep_Tool::IsClosed(edge, face)) throw SolidEditRefusal{10};
    TopLoc_Location sl;
    const Handle(Geom_Surface) s = BRep_Tool::Surface(face, sl);
    Handle(Geom_Curve) local = Handle(Geom_Curve)::DownCast(c->Transformed(sl.Transformation().Inverted()));
    double reached = 0.0;
    Handle(Geom2d_Curve) pc = GeomProjLib::Curve2d(local, f, l, s, reached);
    if (pc.IsNull() || reached > tolerance) throw SolidEditRefusal{7};
    trims.emplace_back(face, pc);
  }
  for (const auto& [face, pc] : trims) b.UpdateEdge(edge, pc, face, tolerance);
  b.UpdateEdge(edge, c, loc, tolerance);
  b.Range(edge, f, l);
  b.SameParameter(edge, false);
  b.SameRange(edge, false);
  BRepLib::SameParameter(edge, tolerance);
  if (!BRep_Tool::SameParameter(edge)) throw SolidEditRefusal{9};
  if (!BRepCheck_Analyzer(shape, true).IsValid()) throw SolidEditRefusal{9};
  GProp_GProps p;
  BRepGProp::LinearProperties(edge, p);
  report[1] = p.Mass();
  return shape;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_solid_edit(
    const std::uint8_t* input, std::size_t length, std::uint32_t op, std::uint32_t index,
    const double* params, const std::uint8_t* extra, std::size_t extra_length,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required,
    double* report, std::int32_t* reason) noexcept {
  if (input == nullptr || length == 0 || params == nullptr || required == nullptr ||
      report == nullptr || reason == nullptr || (capacity != 0 && output == nullptr) ||
      (op == 3 && (extra == nullptr || extra_length == 0)))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  for (int i = 0; i < 4; ++i) report[i] = 0.0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    exact_shape_budget(shape);
    TopoDS_Shape out;
    switch (op) {
      case 1: out = solid_edit_inset(shape, index, params[0], params[1], report); break;
      case 2: out = solid_edit_repair(shape, params[0], report); break;
      case 3:
        out = solid_edit_replace_edge(shape, index, deserialize_shape(extra, extra_length),
                                      params[0], report);
        break;
      default: return kInvalidArgument;
    }
    if (out.IsNull()) return kOk;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const SolidEditRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support (BinTools v3): kind 0 the box 0..10 cubed; kind 1 that box's faces with the
// top face 1e-5 above the others (five sewn faces and the loose top: 8 naked edges); kind 2
// the square z = 0, x and y 0..2; kind 3 the 10-cube with a 2 x 2 square hole through the top
// face only (a face with a hole).
extern "C" std::int32_t narwhal_occt_adapter_solid_edit_fixture(std::uint32_t kind,
                                                               std::uint8_t* output,
                                                               std::size_t capacity,
                                                               std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  try {
    TopoDS_Shape shape;
    const TopoDS_Shape box = BRepPrimAPI_MakeBox(10.0, 10.0, 10.0).Shape();
    switch (kind) {
      case 0: shape = box; break;
      case 1: {
        BRepBuilderAPI_Sewing sew(1e-9);
        TopoDS_Shape top;
        for (TopExp_Explorer ex(box, TopAbs_FACE); ex.More(); ex.Next()) {
          Bnd_Box bb;
          BRepBndLib::Add(ex.Current(), bb);
          double x0, y0, z0, x1, y1, z1;
          bb.Get(x0, y0, z0, x1, y1, z1);
          if (z0 > 9.0) {
            gp_Trsf t;
            t.SetTranslation(gp_Vec(0, 0, 1e-5));
            top = BRepBuilderAPI_Transform(ex.Current(), t, true).Shape();
          } else {
            sew.Add(ex.Current());
          }
        }
        sew.Perform();
        BRep_Builder b;
        TopoDS_Compound c;
        b.MakeCompound(c);
        b.Add(c, sew.SewedShape());
        b.Add(c, top);
        shape = c;
        break;
      }
      case 2: shape = BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), 0.0, 2.0, 0.0, 2.0).Face(); break;
      case 3: {
        const TopoDS_Shape cutter =
            BRepPrimAPI_MakeBox(gp_Pnt(4, 4, 9), gp_Pnt(6, 6, 11)).Shape();
        shape = BRepAlgoAPI_Cut(box, cutter).Shape();
        break;
      }
      // Kind 4 the line (2,0,0)-(0,0,0), along fixture 2's y = 0 edge (reversed); kind 5
      // the line (0,0,1)-(2,0,1), one unit above it.
      case 4: shape = BRepBuilderAPI_MakeEdge(gp_Pnt(2, 0, 0), gp_Pnt(0, 0, 0)).Edge(); break;
      case 5: shape = BRepBuilderAPI_MakeEdge(gp_Pnt(0, 0, 1), gp_Pnt(2, 0, 1)).Edge(); break;
      // Kind 6 the arc (0,0,0) through (1,0.5,0) to (2,0,0), into the square of kind 2.
      case 6:
        shape = BRepBuilderAPI_MakeEdge(
                    GC_MakeArcOfCircle(gp_Pnt(0, 0, 0), gp_Pnt(1, 0.5, 0), gp_Pnt(2, 0, 0)).Value())
                    .Edge();
        break;
      default: return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
