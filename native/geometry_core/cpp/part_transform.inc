// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: rotate or scale sub-object parts (faces, edges or vertices) of an exact OCCT solid by
// a similarity, rebuilt topology-locally. Every vertex of the chosen parts moves by the
// similarity; edges and faces that move with them are transformed exactly (a circle stays a
// circle, a plane a plane). Each face touching both moved and fixed geometry is re-solved
// exactly: a straight edge between a moved and a fixed vertex is the new line between them;
// a plane is the plane through its new boundary (refused when that boundary is no longer
// planar); a full cylinder or cone between two coaxial circles is the exact cylinder or cone
// through them. Untouched faces are kept as they are. Anything else is refused by reason,
// never approximated, never tessellated.
#include <BRepLib.hxx>
#include <map>
namespace {
enum PartReason : std::int32_t {
  kPartNotSolid = 1,      // the master is not exactly one solid
  kPartIndex = 2,         // empty, repeated or out-of-range part
  kPartCurvedEdge = 3,    // a curved edge joins a moved and a fixed vertex
  kPartNotPlanar = 4,     // an adjacent plane would no longer be planar
  kPartCurvedFace = 5,    // an adjacent curved face cannot be re-solved exactly
  kPartInvalid = 6,       // the rebuilt solid is not one valid closed solid
  kPartHoles = 7,         // an adjacent plane with inner loops (not implemented yet)
};
struct PartRefusal {
  std::int32_t reason;
};

TopoDS_Solid part_transform_candidate(const TopoDS_Shape& source, std::uint32_t kind,
                                      const std::uint32_t* picked, std::size_t count,
                                      const gp_Trsf& trsf) {
  TopoDS_Solid solid;
  int solids = 0;
  for (TopExp_Explorer ex(source, TopAbs_SOLID); ex.More(); ex.Next(), ++solids)
    solid = TopoDS::Solid(ex.Current());
  if (solids != 1) throw PartRefusal{kPartNotSolid};
  exact_shape_budget(solid);
  TopTools_IndexedMapOfShape faces, edges, vertices;
  TopExp::MapShapes(solid, TopAbs_FACE, faces);
  TopExp::MapShapes(solid, TopAbs_EDGE, edges);
  TopExp::MapShapes(solid, TopAbs_VERTEX, vertices);
  const TopTools_IndexedMapOfShape& chosen = kind == 1 ? faces : kind == 2 ? edges : vertices;
  std::set<int> parts, moved;
  for (std::size_t i = 0; i < count; ++i) {
    const int index = static_cast<int>(picked[i]) + 1;
    if (picked[i] >= static_cast<std::uint32_t>(chosen.Extent()) || !parts.insert(index).second)
      throw PartRefusal{kPartIndex};
    for (TopExp_Explorer ex(chosen(index), TopAbs_VERTEX); ex.More(); ex.Next())
      moved.insert(vertices.FindIndex(ex.Current()));
  }
  if (parts.empty()) throw PartRefusal{kPartIndex};

  // Edges: rigid (every vertex moved) or a new straight line between a moved and a fixed end.
  std::map<int, TopoDS_Edge> rebuilt;
  std::set<int> rigid;
  for (int e = 1; e <= edges.Extent(); ++e) {
    const TopoDS_Edge edge = TopoDS::Edge(edges(e));
    TopoDS_Vertex a, b;
    TopExp::Vertices(edge, a, b);
    const bool ma = moved.count(vertices.FindIndex(a)) != 0;
    const bool mb = moved.count(vertices.FindIndex(b)) != 0;
    if (!ma && !mb) continue;
    if (BRep_Tool::Degenerated(edge)) throw PartRefusal{kPartCurvedFace};
    if (ma && mb) {
      rebuilt[e] = TopoDS::Edge(BRepBuilderAPI_Transform(edge, trsf, true).Shape());
      rigid.insert(e);
      continue;
    }
    if (BRepAdaptor_Curve(edge).GetType() != GeomAbs_Line) throw PartRefusal{kPartCurvedEdge};
    gp_Pnt pa = BRep_Tool::Pnt(a), pb = BRep_Tool::Pnt(b);
    if (ma) pa.Transform(trsf);
    if (mb) pb.Transform(trsf);
    if (pa.Distance(pb) <= Precision::Confusion()) throw PartRefusal{kPartInvalid};
    rebuilt[e] = BRepBuilderAPI_MakeEdge(pa, pb).Edge();
  }

  BRepBuilderAPI_Sewing sewing(1.0e-6);
  for (int f = 1; f <= faces.Extent(); ++f) {
    const TopoDS_Face face = TopoDS::Face(faces(f));
    bool touched = false, all_rigid = true;
    for (TopExp_Explorer ex(face, TopAbs_EDGE); ex.More(); ex.Next()) {
      const int e = edges.FindIndex(ex.Current());
      touched = touched || rebuilt.count(e) != 0;
      all_rigid = all_rigid && rigid.count(e) != 0;
    }
    if ((kind == 1 && parts.count(f) != 0) || (touched && all_rigid)) {
      sewing.Add(BRepBuilderAPI_Transform(face, trsf, true).Shape());
      continue;
    }
    if (!touched) {
      sewing.Add(face);
      continue;
    }
    const BRepAdaptor_Surface surface(face, false);
    if (surface.GetType() == GeomAbs_Plane) {
      int wires = 0;
      for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next()) ++wires;
      if (wires != 1) throw PartRefusal{kPartHoles};
      BRepBuilderAPI_MakeWire wire;
      for (BRepTools_WireExplorer ex(BRepTools::OuterWire(face), face); ex.More(); ex.Next()) {
        const auto it = rebuilt.find(edges.FindIndex(ex.Current()));
        wire.Add(it != rebuilt.end() ? it->second : ex.Current());
        if (!wire.IsDone()) throw PartRefusal{kPartInvalid};
      }
      BRepBuilderAPI_MakeFace plane(wire.Wire(), true);
      if (!plane.IsDone()) throw PartRefusal{kPartNotPlanar};
      sewing.Add(plane.Face());
    } else if (surface.GetType() == GeomAbs_Cylinder || surface.GetType() == GeomAbs_Cone) {
      std::vector<gp_Circ> rims;
      for (TopExp_Explorer ex(face, TopAbs_EDGE); ex.More(); ex.Next()) {
        const TopoDS_Edge old = TopoDS::Edge(ex.Current());
        if (BRep_Tool::IsClosed(old, face)) continue;  // the seam: the new face has its own
        const auto it = rebuilt.find(edges.FindIndex(old));
        const TopoDS_Edge edge = it != rebuilt.end() ? it->second : old;
        TopoDS_Vertex a, b;
        TopExp::Vertices(edge, a, b);
        const BRepAdaptor_Curve curve(edge);
        if (curve.GetType() != GeomAbs_Circle || !a.IsSame(b)) throw PartRefusal{kPartCurvedFace};
        rims.push_back(curve.Circle());
      }
      if (rims.size() != 2) throw PartRefusal{kPartCurvedFace};
      gp_Dir axis = rims[0].Axis().Direction();
      const gp_Vec span(rims[0].Location(), rims[1].Location());
      const double height = span.Dot(gp_Vec(axis));
      if (!rims[0].Axis().IsParallel(rims[1].Axis(), 1.0e-12) ||
          span.Crossed(gp_Vec(axis)).Magnitude() > 1.0e-9 * (1.0 + span.Magnitude()) ||
          std::abs(height) <= Precision::Confusion())
        throw PartRefusal{kPartCurvedFace};  // not coaxial: no exact cylinder or cone
      if (height < 0.0) axis.Reverse();
      const gp_Ax2 frame(rims[0].Location(), axis, rims[0].XAxis().Direction());
      const double r0 = rims[0].Radius(), r1 = rims[1].Radius();
      const TopoDS_Shape side =
          std::abs(r0 - r1) <= 1.0e-12 * std::max(r0, r1)
              ? BRepPrimAPI_MakeCylinder(frame, r0, std::abs(height)).Shape()
              : BRepPrimAPI_MakeCone(frame, r0, r1, std::abs(height)).Shape();
      for (TopExp_Explorer ex(side, TopAbs_FACE); ex.More(); ex.Next())
        if (BRepAdaptor_Surface(TopoDS::Face(ex.Current())).GetType() != GeomAbs_Plane)
          sewing.Add(ex.Current());
    } else {
      throw PartRefusal{kPartCurvedFace};
    }
  }
  sewing.Perform();
  TopoDS_Shell shell;
  int shells = 0;
  for (TopExp_Explorer ex(sewing.SewedShape(), TopAbs_SHELL); ex.More(); ex.Next(), ++shells)
    shell = TopoDS::Shell(ex.Current());
  if (shells != 1 || !BRep_Tool::IsClosed(shell)) throw PartRefusal{kPartInvalid};
  BRepBuilderAPI_MakeSolid make(shell);
  if (!make.IsDone()) throw PartRefusal{kPartInvalid};
  TopoDS_Solid out = make.Solid();
  BRepLib::OrientClosedSolid(out);
  TopTools_IndexedMapOfShape out_faces;
  TopExp::MapShapes(out, TopAbs_FACE, out_faces);
  if (out_faces.Extent() != faces.Extent() || !BRepCheck_Analyzer(out, true).IsValid())
    throw PartRefusal{kPartInvalid};
  return out;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_part_transform(
    const std::uint8_t* input, std::size_t length, std::uint32_t kind, const std::uint32_t* picked,
    std::size_t count, const double* m, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required, std::int32_t* reason) noexcept {
  if (input == nullptr || length == 0 || picked == nullptr || m == nullptr || required == nullptr ||
      reason == nullptr || kind < 1 || kind > 3 || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  try {
    gp_Trsf trsf;
    trsf.SetValues(m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9], m[10], m[11]);
    const TopoDS_Solid solid =
        part_transform_candidate(deserialize_shape(input, length), kind, picked, count, trsf);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(solid, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const PartRefusal& refusal) {
    *reason = refusal.reason;
    return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
