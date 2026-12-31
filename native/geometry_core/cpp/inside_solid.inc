// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: which things lie completely inside one closed solid (SelVolumeObject). Each thing is
// decided on its own exact geometry, never on a display mesh:
//  1. every vertex must be in the solid or on its boundary (OCCT's exact point-in-solid);
//  2. a face or edge of it whose exact distance to the solid's boundary is above the
//     tolerance does not cross that boundary, so its vertices decide for all of it;
//  3. where one touches the boundary, the part of it outside the solid is computed (Boolean
//     cut with that tolerance) and must be empty.
// A solid that surrounds a void of the container is not inside it.
//
// A thing is a BinTools shape, loose points, a polyline or a set of triangles (a mesh's own
// triangles are its exact geometry). Answers: 0 not completely inside, 1 inside, 2 the
// kernel cannot tell (never guessed).
//
// Refused by reason: 1 the container is not one closed solid.
#include <BRepClass3d.hxx>
#include <BRepClass3d_SolidClassifier.hxx>
#include <numeric>
#include <set>

namespace {
constexpr std::uint8_t kPartShape = 0, kPartPoints = 1, kPartPolyline = 2, kPartTriangles = 3;

struct InsideRefusal {
  std::int32_t reason;
};

struct InsideContainer {
  TopoDS_Shape solid;
  std::vector<std::pair<TopoDS_Shape, Bnd_Box>> boundary;  // its faces, boxed
  std::vector<TopoDS_Shape> voids;
  Bnd_Box box;
  std::unique_ptr<BRepClass3d_SolidClassifier> where;
  double tolerance;

  InsideContainer(const TopoDS_Shape& shape, double tol) : tolerance(tol) {
    exact_shape_budget(shape, 4096);
    TopTools_IndexedMapOfShape solids, shells;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    if (!is_airtight(shape) || solids.Extent() != 1) throw InsideRefusal{1};
    solid = solids(1);
    where = std::make_unique<BRepClass3d_SolidClassifier>(solid);
    where->PerformInfinitePoint(1e-7);
    if (where->State() == TopAbs_IN) {  // stored inside out
      solid.Reverse();
      where = std::make_unique<BRepClass3d_SolidClassifier>(solid);
    }
    for (TopExp_Explorer ex(solid, TopAbs_FACE); ex.More(); ex.Next()) {
      Bnd_Box around;
      BRepBndLib::Add(ex.Current(), around);
      around.Enlarge(tolerance);
      boundary.emplace_back(ex.Current(), around);
    }
    const TopoDS_Shell outer = BRepClass3d::OuterShell(TopoDS::Solid(solid));
    TopExp::MapShapes(solid, TopAbs_SHELL, shells);
    for (int i = 1; i <= shells.Extent(); ++i)
      if (!shells(i).IsSame(outer)) voids.push_back(shells(i));
    BRepBndLib::Add(solid, box);
    box.Enlarge(tolerance);
  }

  bool holds(const gp_Pnt& p) {
    where->Perform(p, tolerance);
    return where->State() == TopAbs_IN || where->State() == TopAbs_ON;
  }
};

gp_Pnt inside_point(const std::uint8_t* data, std::size_t index) {
  double c[3];
  std::memcpy(c, data + index * sizeof c, sizeof c);
  if (!std::isfinite(c[0]) || !std::isfinite(c[1]) || !std::isfinite(c[2]))
    throw std::invalid_argument("not a point");
  return {c[0], c[1], c[2]};
}

// Does any of `piece` lie outside the solid? Only asked where it touches the boundary.
bool inside_sticks_out(const InsideContainer& in, const TopoDS_Shape& piece) {
  TopTools_ListOfShape arguments, tools;
  arguments.Append(piece);
  tools.Append(in.solid);
  BRepAlgoAPI_Cut cut;
  cut.SetArguments(arguments);
  cut.SetTools(tools);
  cut.SetFuzzyValue(in.tolerance);
  cut.SetNonDestructive(true);
  cut.Build();
  if (!cut.IsDone() || cut.HasErrors()) throw Standard_Failure("inside: no answer");
  const TopoDS_Shape rest = cut.Shape();
  return !rest.IsNull() && (TopExp_Explorer(rest, TopAbs_EDGE).More() ||
                            TopExp_Explorer(rest, TopAbs_VERTEX).More());
}

bool inside_near(const InsideContainer& in, const Bnd_Box& around) {
  return std::any_of(in.boundary.begin(), in.boundary.end(),
                     [&](const auto& face) { return !around.IsOut(face.second); });
}

double inside_clearance(const InsideContainer& in, const gp_Pnt& p) {
  const TopoDS_Shape at = BRepBuilderAPI_MakeVertex(p).Vertex();
  double nearest = std::numeric_limits<double>::infinity();
  for (const auto& face : in.boundary) {
    BRepExtrema_DistShapeShape gap(at, face.first);
    if (!gap.IsDone()) throw Standard_Failure("inside: no distance");
    nearest = std::min(nearest, gap.Value());
  }
  return nearest;
}

// One face or edge whose vertices are in the solid: does it leave it in between?
bool inside_crosses(const InsideContainer& in, const TopoDS_Shape& piece) {
  Bnd_Box around;
  BRepBndLib::Add(piece, around);
  for (const auto& [face, beside] : in.boundary) {
    if (around.IsOut(beside)) continue;
    BRepExtrema_DistShapeShape gap(piece, face);
    if (!gap.IsDone()) throw Standard_Failure("inside: no distance");
    if (gap.Value() <= in.tolerance) return inside_sticks_out(in, piece);
  }
  return false;
}

bool inside_shape(InsideContainer& in, const TopoDS_Shape& shape) {
  exact_shape_budget(shape, 4096);
  Bnd_Box box;
  BRepBndLib::Add(shape, box);
  if (box.IsVoid() || box.IsOut(in.box)) return false;
  TopTools_IndexedMapOfShape vertices, solids;
  TopExp::MapShapes(shape, TopAbs_VERTEX, vertices);
  if (vertices.IsEmpty()) throw Standard_Failure("inside: a shape without vertices");
  for (int i = 1; i <= vertices.Extent(); ++i)
    if (!in.holds(BRep_Tool::Pnt(TopoDS::Vertex(vertices(i))))) return false;
  TopExp::MapShapes(shape, TopAbs_SOLID, solids);
  for (int i = 1; i <= solids.Extent(); ++i)
    for (const TopoDS_Shape& hollow : in.voids) {
      const TopExp_Explorer corner(hollow, TopAbs_VERTEX);
      BRepClass3d_SolidClassifier around(
          solids(i), BRep_Tool::Pnt(TopoDS::Vertex(corner.Current())), in.tolerance);
      if (around.State() == TopAbs_IN) return false;
    }
  // Its own skin, piece by piece: the inside of a solid is no crossing of anything.
  for (TopExp_Explorer ex(shape, TopAbs_FACE); ex.More(); ex.Next())
    if (inside_crosses(in, ex.Current())) return false;
  for (TopExp_Explorer ex(shape, TopAbs_EDGE, TopAbs_FACE); ex.More(); ex.Next())
    if (inside_crosses(in, ex.Current())) return false;
  return true;
}

bool inside_part(InsideContainer& in, std::uint8_t kind, const std::uint8_t* data,
                 std::size_t length) {
  if (kind == kPartShape) return inside_shape(in, deserialize_shape(data, length));
  const std::size_t count = length / (3 * sizeof(double));
  if (kind > kPartTriangles || count == 0 || length % (3 * sizeof(double)) != 0 ||
      (kind == kPartTriangles && count % 3 != 0))
    throw std::invalid_argument("not a part");
  std::set<std::array<double, 3>> seen;  // triangles share their corners
  for (std::size_t i = 0; i < count; ++i) {
    const gp_Pnt p = inside_point(data, i);
    if (seen.insert({p.X(), p.Y(), p.Z()}).second && !in.holds(p)) return false;
  }
  if (kind == kPartPoints) return true;
  const auto crosses = [&in](std::initializer_list<gp_Pnt> corners, const auto& piece) {
    Bnd_Box around;
    for (const gp_Pnt& p : corners) around.Add(p);
    return inside_near(in, around) && inside_crosses(in, piece());
  };
  const auto segment = [&](const gp_Pnt& a, const gp_Pnt& b) {
    if (a.Distance(b) <= Precision::Confusion()) return false;  // its ends are in
    return crosses({a, b}, [&] { return TopoDS_Shape(BRepBuilderAPI_MakeEdge(a, b).Edge()); });
  };
  if (kind == kPartPolyline) {
    for (std::size_t i = 1; i < count; ++i)
      if (segment(inside_point(data, i - 1), inside_point(data, i))) return false;
    return true;
  }
  const auto triangle = [&](std::size_t i) {
    const gp_Pnt a = inside_point(data, 3 * i), b = inside_point(data, 3 * i + 1),
                 c = inside_point(data, 3 * i + 2);
    const gp_Vec normal = gp_Vec(a, b).Crossed(gp_Vec(a, c));
    const double longest = std::max({a.Distance(b), b.Distance(c), c.Distance(a)});
    if (normal.Magnitude() <= Precision::Confusion() * longest)  // no area: its sides
      return segment(a, b) || segment(b, c) || segment(c, a);
    return crosses({a, b, c}, [&]() -> TopoDS_Shape {
      const TopoDS_Wire wire = BRepBuilderAPI_MakePolygon(a, b, c, true).Wire();
      BRepBuilderAPI_MakeFace face(gp_Pln(a, gp_Dir(normal)), wire, true);
      if (!face.IsDone()) throw Standard_Failure("inside: no triangle");
      return face.Face();
    });
  };
  // Large meshes: a ball around some triangles that is clear of the boundary clears them
  // all at once; else each half is looked at, down to single triangles.
  std::vector<std::size_t> order(count / 3);
  std::iota(order.begin(), order.end(), std::size_t{0});
  using Range = std::pair<std::size_t, std::size_t>;
  std::vector<Range> open{{0, order.size()}};
  while (!open.empty()) {
    const auto [from, to] = open.back();
    open.pop_back();
    if (to - from <= 8) {
      for (std::size_t k = from; k < to; ++k)
        if (triangle(order[k])) return false;
      continue;
    }
    Bnd_Box around;
    for (std::size_t k = from; k < to; ++k)
      for (std::size_t c = 0; c < 3; ++c) around.Add(inside_point(data, 3 * order[k] + c));
    if (!inside_near(in, around)) continue;
    const gp_Pnt low = around.CornerMin(), high = around.CornerMax();
    const gp_Pnt middle((low.XYZ() + high.XYZ()) / 2);
    if (inside_clearance(in, middle) > low.Distance(high) / 2 + in.tolerance) continue;
    const gp_XYZ size = high.XYZ() - low.XYZ();
    int axis = 1;
    for (int k = 2; k <= 3; ++k)
      if (size.Coord(k) > size.Coord(axis)) axis = k;
    const auto place = [&](std::size_t i) {
      return inside_point(data, 3 * i).Coord(axis) + inside_point(data, 3 * i + 1).Coord(axis) +
             inside_point(data, 3 * i + 2).Coord(axis);
    };
    const std::size_t half = from + (to - from) / 2;
    std::nth_element(order.begin() + from, order.begin() + half, order.begin() + to,
                     [&](std::size_t x, std::size_t y) { return place(x) < place(y); });
    open.push_back({from, half});
    open.push_back({half, to});
  }
  return true;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_inside_solid(
    const std::uint8_t* solid, std::size_t solid_length, const std::uint8_t* kinds,
    const std::size_t* lengths, std::size_t count, const std::uint8_t* data, double tolerance,
    std::uint8_t* out, std::int32_t* reason) noexcept {
  *reason = 0;
  try {
    InsideContainer in(deserialize_shape(solid, solid_length), tolerance);
    for (std::size_t i = 0; i < count; data += lengths[i], ++i) {
      try {
        out[i] = inside_part(in, kinds[i], data, lengths[i]) ? 1 : 0;
      } catch (const std::bad_alloc&) {
        throw;
      } catch (...) {
        out[i] = 2;
      }
    }
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const InsideRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
