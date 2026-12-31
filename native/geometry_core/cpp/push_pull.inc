// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: PushPull on one closed solid. Each picked PLANAR face is offset by `distance` along
// its outward normal and the faces around it are extended or trimmed on their own surfaces,
// so nothing is refit and no wall changes its slope (MoveFace instead carries the face's
// corners along, which tilts a slanted wall).
//
// One face at a time: the region between the face and its offset, bounded by the
// surrounding surfaces, is built as an exact solid and fused with (outward) or cut from
// (inward) the source. Each boundary loop gives one such solid; a hole's is cut from the
// outer one. A surrounding surface may be
//  * straight along the push: a plane or cylinder parallel to it, or an extrusion along it.
//    The offset edge is the edge itself moved, of any curve type (a prism);
//  * the face's own plane (a face split in two): the push leaves a straight step there;
//  * a slanted plane, when every edge of the loop is a line: the offset edge is the exact
//    line where that plane meets the offset plane.
// The exact volume must change by exactly the volume of that region, so a push that runs
// into, or through, another part of the solid is refused instead of merged. Afterwards the
// region's walls merge with the faces they continue; every other edge is kept.
//
// Refused by reason, never approximated:
//   1 the input is not one closed solid
//   2 no such face (or the same face twice)
//   3 a picked face is not planar (not implemented yet)
//   4 a surrounding surface can neither run straight nor be a slanted plane as above (not
//     implemented yet)
//   5 an edge of the face would shrink to nothing or turn round
//   6 the push runs into or through another part of the solid
//   7 the result is not one closed, valid solid
#include <ShapeUpgrade_UnifySameDomain.hxx>
#include <BRepTools_WireExplorer.hxx>

namespace {
struct PushPullRefusal {
  std::int32_t reason;
};

double push_pull_volume(const TopoDS_Shape& shape) {
  GProp_GProps properties;
  span_safe_volume(shape, properties, 1e-10, false);
  return properties.Mass();
}

// One edge of the loop: its start, direction (lines only) and how its wall leaves the plane.
struct PushPullEdge {
  gp_Pnt start;
  gp_Vec along;   // unit, in loop direction
  gp_Vec square;  // unit, in the plane, square to `along`
  double slope;   // the wall runs along normal + slope * square; 0 is straight
  gp_Pln wall;
};

// Slope of the wall `other` beside `edge`; false when it is no surface handled here.
bool push_pull_straight(const TopoDS_Face& other, const gp_Dir& normal, bool& straight) {
  const BRepAdaptor_Surface s(other, false);
  constexpr double kAngle = 1e-9;
  switch (s.GetType()) {
    case GeomAbs_Plane: {
      const gp_Dir m = s.Plane().Axis().Direction();
      straight = m.IsNormal(normal, kAngle) || m.IsParallel(normal, kAngle);
      return true;
    }
    case GeomAbs_Cylinder:
      straight = true;
      return s.Cylinder().Axis().Direction().IsParallel(normal, kAngle);
    case GeomAbs_SurfaceOfExtrusion:
      straight = true;
      return s.Direction().IsParallel(normal, kAngle);
    default: return false;
  }
}

TopoDS_Face push_pull_polygon(const gp_Pln& plane, const std::vector<gp_Pnt>& points) {
  BRepBuilderAPI_MakePolygon wire;
  for (const gp_Pnt& p : points) wire.Add(p);
  wire.Close();
  if (!wire.IsDone()) throw PushPullRefusal{5};
  BRepBuilderAPI_MakeFace face(plane, wire.Wire(), true);
  if (!face.IsDone()) throw PushPullRefusal{5};
  return face.Face();
}

// The region between one loop of the face and its offset, as an outward solid.
TopoDS_Shape push_pull_region(const TopoDS_Face& face, const TopoDS_Wire& wire,
                              const gp_Pln& plane, const gp_Dir& normal, double distance,
                              const TopTools_IndexedDataMapOfShapeListOfShape& edge_faces) {
  const TopoDS_Face forward = TopoDS::Face(face.Oriented(TopAbs_FORWARD));
  std::vector<PushPullEdge> edges;
  bool all_straight = true, all_lines = true;
  for (BRepTools_WireExplorer ex(wire, forward); ex.More(); ex.Next()) {
    const TopoDS_Edge& edge = ex.Current();
    const auto& sides = edge_faces.FindFromKey(edge);
    if (sides.Extent() != 2) throw PushPullRefusal{4};
    const TopoDS_Face other =
        TopoDS::Face(sides.First().IsSame(face) ? sides.Last() : sides.First());
    bool straight = false;
    if (!push_pull_straight(other, normal, straight)) throw PushPullRefusal{4};
    all_straight = all_straight && straight;
    const BRepAdaptor_Curve curve(edge);
    if (curve.GetType() != GeomAbs_Line) {
      all_lines = false;
      continue;
    }
    PushPullEdge e;
    e.start = BRep_Tool::Pnt(ex.CurrentVertex());
    gp_Vec along(curve.Line().Direction());
    if (edge.Orientation() == TopAbs_REVERSED) along.Reverse();
    e.along = along;
    e.square = gp_Vec(normal).Crossed(along);
    e.slope = 0.0;
    if (straight) {
      e.wall = gp_Pln(e.start, gp_Dir(e.square));
    } else {
      const BRepAdaptor_Surface s(other, false);
      e.wall = s.Plane();
      const gp_Vec m(e.wall.Axis().Direction());
      const double lean = e.square.Dot(m);
      if (std::abs(lean) <= 1e-12) throw PushPullRefusal{4};
      e.slope = -gp_Vec(normal).Dot(m) / lean;
    }
    edges.push_back(e);
  }
  TopoDS_Shape region;
  if (all_straight) {
    BRepBuilderAPI_MakeFace disc(plane, wire, true);
    if (!disc.IsDone()) throw PushPullRefusal{7};
    region = BRepPrimAPI_MakePrism(disc.Face(), gp_Vec(normal) * distance, true).Shape();
  } else {
    if (!all_lines || edges.size() < 3) throw PushPullRefusal{4};
    const std::size_t n = edges.size();
    std::vector<gp_Pnt> base, moved;
    for (std::size_t i = 0; i < n; ++i) {
      const PushPullEdge& a = edges[(i + n - 1) % n];
      const PushPullEdge& b = edges[i];
      // The in-plane shift x per unit of push: x.a.square = a.slope, x.b.square = b.slope.
      const double c = a.square.Dot(b.square);
      const double det = 1.0 - c * c;
      gp_Vec shift;
      if (det <= 1e-12) {  // one straight side in two edges
        if (std::abs(a.slope - c * b.slope) > 1e-9) throw PushPullRefusal{4};
        shift = b.square * b.slope;
      } else {
        shift = a.square * ((a.slope - c * b.slope) / det) +
                b.square * ((b.slope - c * a.slope) / det);
      }
      base.push_back(b.start);
      moved.push_back(b.start.Translated((gp_Vec(normal) + shift) * distance));
    }
    BRepBuilderAPI_Sewing sew(1e-7);
    for (std::size_t i = 0; i < n; ++i) {
      const std::size_t j = (i + 1) % n;
      if (gp_Vec(moved[i], moved[j]).Dot(edges[i].along) <= 1e-6) throw PushPullRefusal{5};
      sew.Add(push_pull_polygon(edges[i].wall, {base[i], base[j], moved[j], moved[i]}));
    }
    sew.Add(push_pull_polygon(plane, base));
    sew.Add(push_pull_polygon(plane.Translated(gp_Vec(normal) * distance), moved));
    sew.Perform();
    const TopoDS_Shape shell = sew.SewedShape();
    if (shell.IsNull() || shell.ShapeType() != TopAbs_SHELL) throw PushPullRefusal{5};
    BRepBuilderAPI_MakeSolid solid(TopoDS::Shell(shell));
    if (!solid.IsDone()) throw PushPullRefusal{5};
    region = solid.Solid();
  }
  if (!is_airtight(region)) throw PushPullRefusal{5};
  if (push_pull_volume(region) < 0.0) region.Reverse();
  return region;
}

TopoDS_Shape push_pull_only_solid(const TopoDS_Shape& shape, std::int32_t reason) {
  TopTools_IndexedMapOfShape solids;
  TopExp::MapShapes(shape, TopAbs_SOLID, solids);
  if (solids.Extent() != 1) throw PushPullRefusal{reason};
  return solids(1);
}

// What `shape` became in one step (itself when the step did not touch it).
template <typename History>
TopTools_ListOfShape push_pull_images(History& history, const TopoDS_Shape& shape,
                                      bool removed) {
  TopTools_ListOfShape out;
  if (removed) return out;
  for (TopTools_ListIteratorOfListOfShape it(history.Modified(shape)); it.More(); it.Next())
    out.Append(it.Value());
  if (out.IsEmpty()) out.Append(shape);
  return out;
}

// `vertex` is where one of `places` is.
bool push_pull_at(const TopoDS_Vertex& vertex, const TopTools_IndexedMapOfShape& places) {
  const double tolerance = std::max(1e-7, BRep_Tool::Tolerance(vertex));
  for (int k = 1; k <= places.Extent(); ++k)
    if (BRep_Tool::Pnt(vertex).Distance(BRep_Tool::Pnt(TopoDS::Vertex(places(k)))) <= tolerance)
      return true;
  return false;
}

// One picked face pushed; `rest`, the faces still to push, follow the edit.
TopoDS_Shape push_pull_face(const TopoDS_Shape& source, const TopoDS_Face& face, double distance,
                            std::vector<TopoDS_Shape>& rest) {
  const BRepAdaptor_Surface surface(face, false);
  if (surface.GetType() != GeomAbs_Plane) throw PushPullRefusal{3};
  const gp_Pln plane = surface.Plane();
  gp_Dir normal = plane.Axis().Direction();
  if (!plane.Direct()) normal.Reverse();
  if (face.Orientation() == TopAbs_REVERSED) normal.Reverse();
  TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_EDGE, TopAbs_FACE, edge_faces);

  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  if (outer.IsNull()) throw PushPullRefusal{7};
  TopoDS_Shape region =
      push_pull_region(face, outer, plane, normal, distance, edge_faces);
  for (TopExp_Explorer ex(face, TopAbs_WIRE); ex.More(); ex.Next()) {
    if (ex.Current().IsSame(outer)) continue;
    const TopoDS_Shape hole = push_pull_region(face, TopoDS::Wire(ex.Current()), plane, normal,
                                               distance, edge_faces);
    BRepAlgoAPI_Cut cut(region, hole);
    if (!cut.IsDone() || cut.HasErrors()) throw PushPullRefusal{7};
    region = push_pull_only_solid(cut.Shape(), 5);
  }

  const double before = push_pull_volume(source), change = push_pull_volume(region);
  std::unique_ptr<BRepAlgoAPI_BooleanOperation> edit;
  if (distance > 0.0)
    edit = std::make_unique<BRepAlgoAPI_Fuse>(source, region);
  else
    edit = std::make_unique<BRepAlgoAPI_Cut>(source, region);
  if (!edit->IsDone() || edit->HasErrors()) throw PushPullRefusal{7};
  TopoDS_Shape result = push_pull_only_solid(edit->Shape(), 6);
  const double expected = before + (distance > 0.0 ? change : -change);
  if (std::abs(push_pull_volume(result) - expected) > 1e-9 * (before + change))
    throw PushPullRefusal{6};

  // Where the pushed region's walls continue the solid's own, the two become one face; every
  // other edge stays.
  TopTools_IndexedMapOfShape walls, free_corners;
  const gp_Pln cap = plane.Translated(gp_Vec(normal) * distance);
  for (TopExp_Explorer ex(region, TopAbs_FACE); ex.More(); ex.Next()) {
    const TopoDS_Face& side = TopoDS::Face(ex.Current());
    gp_Pln p;
    if (face_edit_plane(side, p) && face_edit_same_plane(p, cap, 1e-7)) continue;
    const TopTools_ListOfShape now = push_pull_images(*edit, side, edit->IsDeleted(side));
    for (TopTools_ListIteratorOfListOfShape it(now); it.More(); it.Next()) walls.Add(it.Value());
  }
  TopTools_IndexedDataMapOfShapeListOfShape corner_edges;
  TopExp::MapShapesAndUniqueAncestors(source, TopAbs_VERTEX, TopAbs_EDGE, corner_edges);
  for (TopExp_Explorer ex(face, TopAbs_VERTEX); ex.More(); ex.Next())
    if (corner_edges.FindFromKey(ex.Current()).Extent() == 2) free_corners.Add(ex.Current());
  auto follow = [&](auto& history, auto&& gone) {
    for (TopoDS_Shape& f : rest) {
      const TopTools_ListOfShape now = push_pull_images(history, f, gone(f));
      if (now.Extent() != 1) throw PushPullRefusal{6};
      f = now.First();
    }
  };
  follow(*edit, [&](const TopoDS_Shape& f) { return edit->IsDeleted(f); });

  ShapeUpgrade_UnifySameDomain faces(result, false, true, false);
  TopTools_IndexedDataMapOfShapeListOfShape sides;
  TopExp::MapShapesAndUniqueAncestors(result, TopAbs_EDGE, TopAbs_FACE, sides);
  for (int i = 1; i <= sides.Extent(); ++i) {
    const TopoDS_Edge& edge = TopoDS::Edge(sides.FindKey(i));
    const TopTools_ListOfShape& two = sides(i);
    bool keep = true;
    if (two.Extent() == 1) {
      keep = false;  // a seam (or a degenerate edge): its face's own business
    } else if (walls.Contains(two.First()) != walls.Contains(two.Last())) {
      keep = false;
    } else if (walls.Contains(two.First())) {
      // Two walls over one side that a corner of only two edges divides.
      for (TopExp_Explorer v(edge, TopAbs_VERTEX); v.More(); v.Next())
        if (push_pull_at(TopoDS::Vertex(v.Current()), free_corners)) keep = false;
    }
    if (keep) faces.KeepShape(edge);
  }
  faces.Build();
  result = faces.Shape();
  follow(*faces.History(), [&](const TopoDS_Shape& f) { return faces.History()->IsRemoved(f); });

  TopTools_IndexedMapOfShape corners;
  TopExp::MapShapes(region, TopAbs_VERTEX, corners);
  ShapeUpgrade_UnifySameDomain joined(result, true, false, false);
  TopTools_IndexedMapOfShape vertices;
  TopExp::MapShapes(result, TopAbs_VERTEX, vertices);
  for (int i = 1; i <= vertices.Extent(); ++i) {
    const TopoDS_Vertex v = TopoDS::Vertex(vertices(i));
    if (!push_pull_at(v, corners)) joined.KeepShape(v);
  }
  joined.Build();
  result = push_pull_only_solid(joined.Shape(), 7);
  follow(*joined.History(), [&](const TopoDS_Shape& f) { return joined.History()->IsRemoved(f); });

  if (!is_airtight(result) ||
      std::abs(push_pull_volume(result) - expected) > 1e-9 * (before + change))
    throw PushPullRefusal{7};
  // Two parts that only touch along an edge are no solid's boundary.
  TopTools_IndexedDataMapOfShapeListOfShape around;
  TopExp::MapShapesAndUniqueAncestors(result, TopAbs_EDGE, TopAbs_FACE, around);
  for (int i = 1; i <= around.Extent(); ++i)
    if (around(i).Extent() > 2) throw PushPullRefusal{6};
  return result;
}

TopoDS_Shape push_pull_candidate(const TopoDS_Shape& source, const std::uint32_t* picked,
                                 std::size_t count, double distance) {
  exact_shape_budget(source);
  if (!is_airtight(source)) throw PushPullRefusal{1};
  TopoDS_Shape shape = push_pull_only_solid(source, 1);
  if (push_pull_volume(shape) < 0.0) shape.Reverse();
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  std::vector<TopoDS_Shape> rest;
  for (std::size_t i = 0; i < count; ++i) {
    if (picked[i] >= static_cast<std::uint32_t>(faces.Extent())) throw PushPullRefusal{2};
    const TopoDS_Shape& face = faces(static_cast<int>(picked[i]) + 1);
    for (const TopoDS_Shape& f : rest)
      if (f.IsSame(face)) throw PushPullRefusal{2};
    rest.push_back(face);
  }
  while (!rest.empty()) {
    const TopoDS_Shape next = rest.front();
    rest.erase(rest.begin());
    // The face as the solid uses it, for its orientation.
    TopoDS_Face face;
    for (TopExp_Explorer ex(shape, TopAbs_FACE); ex.More() && face.IsNull(); ex.Next())
      if (ex.Current().IsSame(next)) face = TopoDS::Face(ex.Current());
    if (face.IsNull()) throw PushPullRefusal{6};
    shape = push_pull_face(shape, face, distance, rest);
  }
  return shape;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_push_pull(
    const std::uint8_t* input, std::size_t length, const std::uint32_t* faces, std::size_t count,
    double distance, std::uint32_t format, std::uint8_t* output, std::size_t capacity,
    std::size_t* required, std::int32_t* reason) noexcept {
  if (input == nullptr || length == 0 || faces == nullptr || count == 0 || required == nullptr ||
      reason == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  try {
    const TopoDS_Shape out =
        push_pull_candidate(deserialize_shape(input, length), faces, count, distance);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const PushPullRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
