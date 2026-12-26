// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: MergeEdge on an exact OCCT master. Exactly the picked pair of adjacent edges is
// joined into one exact edge: ShapeUpgrade_UnifySameDomain runs with face unification off
// and every vertex KEPT except the one the pair shares, so no other edge can merge. The
// pair must share a vertex used by no other edge and bound the same faces; the joined edge
// lies on the same curve (UnifySameDomain only joins same-domain curves), so the faces'
// surfaces are untouched. Anything else -- kinked, different faces, not adjacent, or a
// result with not exactly one edge fewer -- is refused, never approximated.
#include <ShapeUpgrade_UnifySameDomain.hxx>
#include <BOPAlgo_Splitter.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepPrimAPI_MakeBox.hxx>
#include <BRepPrimAPI_MakeCylinder.hxx>

namespace {
struct MergeEdgesRefusal {};

int count_sub(const TopoDS_Shape& shape, TopAbs_ShapeEnum kind) {
  TopTools_IndexedMapOfShape map;
  TopExp::MapShapes(shape, kind, map);
  return map.Extent();
}

TopoDS_Shape merge_edges_candidate(const TopoDS_Shape& source, std::uint32_t a, std::uint32_t b) {
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(source, TopAbs_EDGE, edges);
  if (a == b || a >= static_cast<std::uint32_t>(edges.Extent()) ||
      b >= static_cast<std::uint32_t>(edges.Extent()))
    throw MergeEdgesRefusal{};
  const TopoDS_Edge ea = TopoDS::Edge(edges(static_cast<int>(a) + 1));
  const TopoDS_Edge eb = TopoDS::Edge(edges(static_cast<int>(b) + 1));
  TopTools_IndexedDataMapOfShapeListOfShape vertex_edges, edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_VERTEX, TopAbs_EDGE, vertex_edges);
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);
  // The pair's shared vertex that no other edge uses.
  TopoDS_Shape joint;
  for (TopExp_Explorer va(ea, TopAbs_VERTEX); va.More(); va.Next()) {
    for (TopExp_Explorer vb(eb, TopAbs_VERTEX); vb.More(); vb.Next()) {
      if (!va.Current().IsSame(vb.Current())) continue;
      const TopTools_ListOfShape& users = vertex_edges.FindFromKey(va.Current());
      if (users.Extent() == 2) joint = va.Current();
    }
  }
  if (joint.IsNull()) throw MergeEdgesRefusal{};  // not adjacent, or a third edge meets there
  // Same faces on both sides.
  const TopTools_ListOfShape& fa = edge_faces.FindFromKey(ea);
  const TopTools_ListOfShape& fb = edge_faces.FindFromKey(eb);
  if (fa.Extent() != fb.Extent()) throw MergeEdgesRefusal{};
  for (TopTools_ListIteratorOfListOfShape it(fa); it.More(); it.Next()) {
    bool found = false;
    for (TopTools_ListIteratorOfListOfShape jt(fb); jt.More(); jt.Next())
      found = found || it.Value().IsSame(jt.Value());
    if (!found) throw MergeEdgesRefusal{};
  }
  ShapeUpgrade_UnifySameDomain unify(source, true, false, false);
  for (int i = 1; i <= vertex_edges.Extent(); ++i)
    if (!vertex_edges.FindKey(i).IsSame(joint)) unify.KeepShape(vertex_edges.FindKey(i));
  unify.Build();
  const TopoDS_Shape result = unify.Shape();
  if (count_sub(result, TopAbs_EDGE) != edges.Extent() - 1 ||
      count_sub(result, TopAbs_FACE) != count_sub(source, TopAbs_FACE) ||
      !BRepCheck_Analyzer(result, true).IsValid())
    throw MergeEdgesRefusal{};  // kinked (nothing merged) or merged something else
  return result;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_merge_edges(
    const std::uint8_t* input, std::size_t length, std::uint32_t a, std::uint32_t b,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape merged = merge_edges_candidate(deserialize_shape(input, length), a, b);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(merged, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const MergeEdgesRefusal&) { return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support: exact inputs with one split edge, written as BinTools v3.
// kind 0: a 2x3x4 box whose (0,0,0)-(2,0,0) edge is split at x=0.5 (13 edges).
// kind 1: a 1x1 planar square face whose bottom side is split at x=0.5 (5 edges).
// kind 2: a cylinder r=3 h=5 whose top circle is split at a second vertex.
// kind 3: an L-shaped planar face: its corner is a kink (6 edges, nothing to merge).
// kind 4: a 1x1 square face with its bottom AND top sides split at x=0.5 (6 edges).
extern "C" std::int32_t narwhal_occt_adapter_merge_edges_fixture(std::uint32_t kind,
                                                                 std::uint8_t* output,
                                                                 std::size_t capacity,
                                                                 std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  try {
    TopoDS_Shape shape;
    if (kind == 0 || kind == 2) {
      TopoDS_Shape base;
      gp_Pnt at;
      if (kind == 0) {
        base = BRepPrimAPI_MakeBox(2.0, 3.0, 4.0).Shape();
        at = gp_Pnt(0.5, 0.0, 0.0);
      } else {
        base = BRepPrimAPI_MakeCylinder(3.0, 5.0).Shape();
        at = gp_Pnt(-3.0, 0.0, 5.0);
      }
      BOPAlgo_Splitter splitter;
      TopTools_ListOfShape objects, tools;
      objects.Append(base);
      tools.Append(BRepBuilderAPI_MakeVertex(at).Vertex());
      splitter.SetArguments(objects);
      splitter.SetTools(tools);
      splitter.Perform();
      if (splitter.HasErrors()) return kKernelFailure;
      TopExp_Explorer solid(splitter.Shape(), TopAbs_SOLID);
      if (!solid.More()) return kKernelFailure;
      shape = solid.Current();
    } else if (kind == 1 || kind == 3 || kind == 4) {
      BRepBuilderAPI_MakePolygon polygon;
      if (kind == 1) {
        for (const auto& p : {gp_Pnt(0, 0, 0), gp_Pnt(0.5, 0, 0), gp_Pnt(1, 0, 0),
                              gp_Pnt(1, 1, 0), gp_Pnt(0, 1, 0)})
          polygon.Add(p);
      } else if (kind == 4) {
        for (const auto& p : {gp_Pnt(0, 0, 0), gp_Pnt(0.5, 0, 0), gp_Pnt(1, 0, 0),
                              gp_Pnt(1, 1, 0), gp_Pnt(0.5, 1, 0), gp_Pnt(0, 1, 0)})
          polygon.Add(p);
      } else {
        for (const auto& p : {gp_Pnt(0, 0, 0), gp_Pnt(2, 0, 0), gp_Pnt(2, 1, 0),
                              gp_Pnt(1, 1, 0), gp_Pnt(1, 2, 0), gp_Pnt(0, 2, 0)})
          polygon.Add(p);
      }
      polygon.Close();
      shape = BRepBuilderAPI_MakeFace(polygon.Wire(), true).Face();
    } else {
      return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}

// Test support: the number of distinct edges of a BinTools shape, or -1.
extern "C" std::int32_t narwhal_occt_adapter_edge_count(const std::uint8_t* input,
                                                       std::size_t length) noexcept {
  if (input == nullptr || length == 0) return -1;
  try {
    return count_sub(deserialize_shape(input, length), TopAbs_EDGE);
  } catch (...) {
    return -1;
  }
}
