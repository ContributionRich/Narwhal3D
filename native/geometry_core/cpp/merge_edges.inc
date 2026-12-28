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
#include <NCollection_DataMap.hxx>
#include <Precision.hxx>
#include <TopoDS_Iterator.hxx>
#include <algorithm>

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

// OURS: SplitEdge, the inverse of MergeEdge. One edge is divided at picked points: every piece
// is a copy of the edge (the same 3D curve and the same pcurves) with a shorter parameter
// range, and takes the place of the edge, in walking order, in every wire that has it (both
// uses of a seam). Surfaces, curves, the other edges and the face order are untouched.
namespace {
struct SplitEdgeRefusal {};

// What became of a picked point (`statuses`).
constexpr std::uint8_t kSplitPointUsed = 0;
constexpr std::uint8_t kSplitPointAtEnd = 1;
constexpr std::uint8_t kSplitPointOffEdge = 2;
constexpr std::uint8_t kSplitPointRepeated = 3;

// `shape` with `edge` replaced by `pieces` (given for the FORWARD edge) in every container.
// Shapes without the edge are returned as they are; `done` keeps shared sub-shapes shared.
TopoDS_Shape with_split_edge(const TopoDS_Shape& shape, const TopoDS_Edge& edge,
                             const std::vector<TopoDS_Edge>& pieces,
                             NCollection_DataMap<TopoDS_Shape, TopoDS_Shape,
                                                 TopTools_ShapeMapHasher>& done) {
  if (shape.ShapeType() == TopAbs_EDGE || shape.ShapeType() == TopAbs_VERTEX) return shape;
  if (done.IsBound(shape)) return done.Find(shape).Oriented(shape.Orientation());
  const TopoDS_Shape forward = shape.Oriented(TopAbs_FORWARD);
  std::vector<TopoDS_Shape> children;
  bool changed = false;
  for (TopoDS_Iterator it(forward); it.More(); it.Next()) {
    const TopoDS_Shape& child = it.Value();
    if (child.IsSame(edge)) {
      changed = true;
      const TopAbs_Orientation orientation = child.Orientation();
      for (std::size_t i = 0; i < pieces.size(); ++i) {
        const std::size_t k = orientation == TopAbs_REVERSED ? pieces.size() - 1 - i : i;
        children.push_back(pieces[k].Oriented(orientation));
      }
      continue;
    }
    children.push_back(with_split_edge(child, edge, pieces, done));
    changed = changed || !children.back().IsSame(child);
  }
  TopoDS_Shape result = forward;
  if (changed) {
    BRep_Builder builder;
    result = forward.EmptyCopied();
    if (shape.ShapeType() == TopAbs_FACE)
      builder.NaturalRestriction(TopoDS::Face(result),
                                 BRep_Tool::NaturalRestriction(TopoDS::Face(forward)));
    for (const TopoDS_Shape& child : children) builder.Add(result, child);
    result.Closed(shape.Closed());
  }
  done.Bind(shape, result);
  return result.Oriented(shape.Orientation());
}

TopoDS_Shape split_edge_candidate(const TopoDS_Shape& source, std::uint32_t index,
                                  const double* points, std::size_t count, double tolerance,
                                  std::uint8_t* statuses) {
  exact_shape_budget(source);
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(source, TopAbs_EDGE, edges);
  if (index >= static_cast<std::uint32_t>(edges.Extent())) throw SplitEdgeRefusal{};
  const TopoDS_Edge edge =
      TopoDS::Edge(edges(static_cast<int>(index) + 1).Oriented(TopAbs_FORWARD));
  // One range for the 3D curve and every pcurve is what lets a parameter divide them all.
  if (BRep_Tool::Degenerated(edge) || !BRep_Tool::IsGeometric(edge) ||
      !BRep_Tool::SameParameter(edge) || !BRep_Tool::SameRange(edge))
    throw SplitEdgeRefusal{};
  double first = 0.0, last = 0.0;
  const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
  TopoDS_Vertex start, end;
  TopExp::Vertices(edge, start, end);
  if (curve.IsNull() || start.IsNull() || end.IsNull()) throw SplitEdgeRefusal{};
  const double reach = std::max(tolerance, Precision::Confusion());
  std::vector<double> at;
  bool off = false;
  for (std::size_t i = 0; i < count; ++i) {
    const gp_Pnt point(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
    double best = first, distance = point.Distance(curve->Value(first));
    const auto nearer = [&](double t, double d) {
      if (d < distance) { best = t; distance = d; }
    };
    nearer(last, point.Distance(curve->Value(last)));
    const GeomAPI_ProjectPointOnCurve foot(point, curve, first, last);
    if (foot.NbPoints() > 0) nearer(foot.LowerDistanceParameter(), foot.LowerDistance());
    const gp_Pnt on = curve->Value(best);
    statuses[i] = kSplitPointUsed;
    if (distance > reach) {
      statuses[i] = kSplitPointOffEdge;
      off = true;
    } else if (on.Distance(BRep_Tool::Pnt(start)) <= reach ||
               on.Distance(BRep_Tool::Pnt(end)) <= reach) {
      statuses[i] = kSplitPointAtEnd;
    } else if (std::any_of(at.begin(), at.end(),
                           [&](double t) { return on.Distance(curve->Value(t)) <= reach; })) {
      statuses[i] = kSplitPointRepeated;
    } else {
      at.push_back(best);
    }
  }
  if (off || at.empty()) throw SplitEdgeRefusal{};
  std::sort(at.begin(), at.end());

  BRep_Builder builder;
  std::vector<TopoDS_Edge> pieces;
  TopoDS_Vertex from = start;
  double low = first;
  for (std::size_t i = 0; i <= at.size(); ++i) {
    const double high = i < at.size() ? at[i] : last;
    TopoDS_Vertex to = end;
    if (i < at.size())
      builder.MakeVertex(to, curve->Value(high),
                         std::max(BRep_Tool::Tolerance(edge), Precision::Confusion()));
    TopoDS_Edge piece = TopoDS::Edge(edge.EmptyCopied());
    builder.Add(piece, from.Oriented(TopAbs_FORWARD));
    builder.Add(piece, to.Oriented(TopAbs_REVERSED));
    builder.Range(piece, low, high);
    pieces.push_back(piece);
    from = to;
    low = high;
  }

  NCollection_DataMap<TopoDS_Shape, TopoDS_Shape, TopTools_ShapeMapHasher> done;
  const TopoDS_Shape result = with_split_edge(source, edge, pieces, done);
  BRepTools::Clean(result);
  TopTools_IndexedDataMapOfShapeListOfShape faces_before, faces_after;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, faces_before);
  TopExp::MapShapesAndUniqueAncestors(result, TopAbs_EDGE, TopAbs_FACE, faces_after);
  const int added = static_cast<int>(at.size());
  for (const TopoDS_Edge& piece : pieces) {
    if (!faces_after.Contains(piece) ||
        faces_after.FindFromKey(piece).Extent() != faces_before.FindFromKey(edge).Extent())
      throw SplitEdgeRefusal{};
  }
  if (count_sub(result, TopAbs_EDGE) != edges.Extent() + added ||
      count_sub(result, TopAbs_VERTEX) != count_sub(source, TopAbs_VERTEX) + added ||
      count_sub(result, TopAbs_FACE) != count_sub(source, TopAbs_FACE) ||
      !BRepCheck_Analyzer(result, true).IsValid())
    throw SplitEdgeRefusal{};
  return result;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_split_edge(
    const std::uint8_t* input, std::size_t length, std::uint32_t edge, const double* points,
    std::size_t count, double tolerance, std::uint32_t format, std::uint8_t* statuses,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || points == nullptr || count == 0 || statuses == nullptr ||
      required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  std::fill_n(statuses, count, kSplitPointUsed);
  try {
    const TopoDS_Shape split = split_edge_candidate(deserialize_shape(input, length), edge, points,
                                                    count, tolerance, statuses);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(split, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const SplitEdgeRefusal&) { return kPolicyRefused;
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

// Test support: how many edges of the wires of a BinTools shape do not start, as stored, where
// the edge before them ends (cyclic; 0: every wire is stored in walking order), or -1.
extern "C" std::int32_t narwhal_occt_adapter_wire_order_breaks(const std::uint8_t* input,
                                                              std::size_t length) noexcept {
  if (input == nullptr || length == 0) return -1;
  try {
    TopTools_IndexedMapOfShape wires;
    TopExp::MapShapes(deserialize_shape(input, length), TopAbs_WIRE, wires);
    std::int32_t breaks = 0;
    for (int i = 1; i <= wires.Extent(); ++i) {
      std::vector<TopoDS_Edge> edges;
      for (TopoDS_Iterator it(wires(i).Oriented(TopAbs_FORWARD)); it.More(); it.Next())
        edges.push_back(TopoDS::Edge(it.Value()));
      for (std::size_t k = 0; k < edges.size(); ++k) {
        const TopoDS_Edge& next = edges[(k + 1) % edges.size()];
        if (!TopExp::LastVertex(edges[k], true).IsSame(TopExp::FirstVertex(next, true))) ++breaks;
      }
    }
    return breaks;
  } catch (...) {
    return -1;
  }
}
