// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: EdgeContinuity on exact OCCT shapes. How two faces meet along an edge, or along two
// naked edges beside each other, measured on their own exact surfaces at evenly spaced
// parameters of the first edge. Nothing is changed.
//
// Beside an edge each surface has a direction that leads away from it into the face: across the
// edge, in the surface's tangent plane. Where the faces go over into each other smoothly the
// two are opposite. The curvature compared is each surface's normal curvature across the edge.
#include <Geom_CylindricalSurface.hxx>
#include <GeomAPI_ProjectPointOnCurve.hxx>

namespace {
struct EdgeContinuityRefusal {
  std::uint32_t reason;
};
// The reasons, as the Rust side names them.
constexpr std::uint32_t kEdgeContinuityIndex = 1;    // no such edge
constexpr std::uint32_t kEdgeContinuityFaces = 2;    // one edge: not between exactly two faces
constexpr std::uint32_t kEdgeContinuityNaked = 3;    // two edges: not both naked
constexpr std::uint32_t kEdgeContinuityNoCurve = 4;  // no exact curve or trim

// Doubles for each sample: the point on the first and on the other face, their distance, the
// angle in radians between the first face's direction and the other's continued, both normal
// curvatures, and 1 where the angle and the curvatures are defined.
constexpr int kEdgeContinuityValues = 11;

// One face's use of an edge.
struct EdgeSide {
  TopoDS_Edge edge;  // as the face, taken forward, uses it
  TopoDS_Face face;
  Handle(Geom_Surface) surface;  // in place
  Handle(Geom_Curve) curve;      // in place
  Handle(Geom2d_Curve) trim;
  double first = 0.0, last = 0.0;
};

struct EdgeSample {
  gp_Pnt point;
  gp_Vec along, normal, into;
  double curvature = 0.0;  // towards `normal`
  bool defined = false;
};

std::vector<EdgeSide> edge_sides(const TopoDS_Shape& part, std::uint32_t index) {
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(part, TopAbs_EDGE, edges);
  if (index >= static_cast<std::uint32_t>(edges.Extent()))
    throw EdgeContinuityRefusal{kEdgeContinuityIndex};
  const TopoDS_Shape wanted = edges(static_cast<int>(index) + 1);
  std::vector<EdgeSide> out;
  for (TopExp_Explorer f(part, TopAbs_FACE); f.More(); f.Next()) {
    const TopoDS_Face face = TopoDS::Face(f.Current().Oriented(TopAbs_FORWARD));
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
      if (!e.Current().IsSame(wanted)) continue;
      EdgeSide side;
      side.edge = TopoDS::Edge(e.Current());
      side.face = face;
      side.surface = BRep_Tool::Surface(face);
      side.curve = BRep_Tool::Curve(side.edge, side.first, side.last);
      double a = 0.0, b = 0.0;
      side.trim = BRep_Tool::CurveOnSurface(side.edge, face, a, b);
      if (BRep_Tool::Degenerated(side.edge) || side.surface.IsNull() || side.curve.IsNull() ||
          side.trim.IsNull() || Precision::IsInfinite(side.first) || Precision::IsInfinite(side.last))
        throw EdgeContinuityRefusal{kEdgeContinuityNoCurve};
      out.push_back(side);
    }
  }
  return out;
}

EdgeSample edge_sample(const EdgeSide& side, double t) {
  EdgeSample out;
  gp_Pnt on_curve;
  side.curve->D1(t, on_curve, out.along);
  if (side.edge.Orientation() == TopAbs_REVERSED) out.along.Reverse();
  const gp_Pnt2d uv = side.trim->Value(t);
  gp_Vec u, v, uu, vv, uuv;
  side.surface->D2(uv.X(), uv.Y(), out.point, u, v, uu, vv, uuv);
  out.normal = u.Crossed(v);
  const double size = u.Magnitude() * v.Magnitude();
  if (!(out.normal.Magnitude() > 1e-9 * size) || !(out.along.Magnitude() > 1e-300)) return out;
  out.normal.Normalize();
  out.along.Normalize();
  // A face lies on the left of its edges, seen against the surface's normal.
  out.into = out.normal.Crossed(out.along);
  if (!(out.into.Magnitude() > 1e-9)) return out;
  out.into.Normalize();
  const double e = u.Dot(u), f = u.Dot(v), g = v.Dot(v), p = out.into.Dot(u), q = out.into.Dot(v);
  const double d = e * g - f * f, a = (p * g - q * f) / d, b = (q * e - p * f) / d;
  out.curvature = a * a * uu.Dot(out.normal) + 2.0 * a * b * uuv.Dot(out.normal) +
                  b * b * vv.Dot(out.normal);
  out.defined = std::isfinite(out.curvature);
  return out;
}

// The parameter of the edge nearest `p`, ends included.
double nearest_on_edge(const EdgeSide& side, const gp_Pnt& p) {
  double best = side.first, distance = p.Distance(side.curve->Value(side.first));
  const double end = p.Distance(side.curve->Value(side.last));
  if (end < distance) {
    best = side.last;
    distance = end;
  }
  GeomAPI_ProjectPointOnCurve projection(p, side.curve, side.first, side.last);
  if (projection.NbPoints() > 0 && projection.LowerDistance() < distance)
    best = projection.LowerDistanceParameter();
  return best;
}

void edge_continuity(const TopoDS_Shape& input, std::uint32_t a, std::uint32_t b, bool shared,
                     int samples, double* out) {
  std::vector<TopoDS_Shape> parts;
  for (TopoDS_Iterator it(input); it.More(); it.Next()) parts.push_back(it.Value());
  if (parts.empty()) throw std::invalid_argument("no part");
  std::vector<EdgeSide> sides = edge_sides(parts.front(), a);
  if (shared) {
    if (sides.size() != 2) throw EdgeContinuityRefusal{kEdgeContinuityFaces};
  } else {
    const std::vector<EdgeSide> other = edge_sides(parts.back(), b);
    if (sides.size() != 1 || other.size() != 1) throw EdgeContinuityRefusal{kEdgeContinuityNaked};
    sides.push_back(other.front());
  }
  for (int k = 0; k < samples; ++k) {
    const double t = sides[0].first + (sides[0].last - sides[0].first) * k / (samples - 1);
    const EdgeSample x = edge_sample(sides[0], t);
    const EdgeSample y =
        edge_sample(sides[1], shared ? t : nearest_on_edge(sides[1], x.point));
    double* row = out + static_cast<std::size_t>(k) * kEdgeContinuityValues;
    const bool defined = x.defined && y.defined;
    double angle = 0.0, turned = y.curvature;
    if (defined) {
      angle = x.into.Angle(y.into.Reversed());
      // Faces that agree in their normals run along the edge in opposite directions.
      if (x.along.Dot(y.along) > 0.0) turned = -turned;
    }
    const double values[kEdgeContinuityValues] = {
        x.point.X(), x.point.Y(), x.point.Z(), y.point.X(), y.point.Y(), y.point.Z(),
        x.point.Distance(y.point), angle, defined ? x.curvature : 0.0, defined ? turned : 0.0,
        defined ? 1.0 : 0.0};
    for (int i = 0; i < kEdgeContinuityValues; ++i) {
      if (!std::isfinite(values[i])) throw EdgeContinuityRefusal{kEdgeContinuityNoCurve};
      row[i] = values[i];
    }
  }
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_edge_continuity(
    const std::uint8_t* input, std::size_t length, std::uint32_t a, std::uint32_t b,
    std::int32_t shared, std::uint32_t samples, double* output, std::uint32_t* reason) noexcept {
  if (input == nullptr || length == 0 || output == nullptr || reason == nullptr || samples < 2)
    return kInvalidArgument;
  *reason = 0;
  try {
    edge_continuity(deserialize_shape(input, length), a, b, shared != 0,
                    static_cast<int>(samples), output);
    return kOk;
  } catch (const EdgeContinuityRefusal& refusal) {
    *reason = refusal.reason;
    return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support: shapes to measure, as a compound written as BinTools v3. `size` as told.
// kind 0: a box 2x3x4.
// kind 1: that box with one edge rounded to radius `size`.
// kind 2: planar 1x1 squares that meet at x = 1, the second rising by `size` radians.
// kind 3: as 2, the second one turned over.
// kind 4: planar squares z=0, the second one `size` beside the first.
// kind 5: a cylinder r=`size` h=3 (its wall's seam).
// kind 6: cylinder walls r=2 and r=`size` that touch along x=2, y=0 with one tangent plane, their
//         axes on the same side.
// kind 7: as 6, the axes on opposite sides (an S).
extern "C" std::int32_t narwhal_occt_adapter_edge_continuity_fixture(
    std::uint32_t kind, double size, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr) || !std::isfinite(size))
    return kInvalidArgument;
  *required = 0;
  try {
    BRep_Builder b;
    TopoDS_Compound root;
    b.MakeCompound(root);
    const auto square = [](const gp_Pln& on, double x0, double x1) {
      return BRepBuilderAPI_MakeFace(on, x0, x1, 0.0, 1.0).Face();
    };
    const auto wall = [](double x, double radius, double from, double to) {
      Handle(Geom_Surface) s =
          new Geom_CylindricalSurface(gp_Ax3(gp_Pnt(x, 0, 0), gp::DZ(), gp::DX()), radius);
      return BRepBuilderAPI_MakeFace(s, from, to, 0.0, 3.0, 1e-7).Face();
    };
    const double pi = std::acos(-1.0);
    if (kind == 0) {
      b.Add(root, BRepPrimAPI_MakeBox(2.0, 3.0, 4.0).Shape());
    } else if (kind == 1) {
      const TopoDS_Shape box = BRepPrimAPI_MakeBox(2.0, 3.0, 4.0).Shape();
      BRepFilletAPI_MakeFillet round(box);
      TopTools_IndexedMapOfShape edges;
      TopExp::MapShapes(box, TopAbs_EDGE, edges);
      round.Add(size, TopoDS::Edge(edges(1)));
      b.Add(root, round.Shape());
    } else if (kind == 2 || kind == 3) {
      b.Add(root, square(gp_Pln(gp::XOY()), 0.0, 1.0));
      const gp_Dir along(std::cos(size), 0.0, std::sin(size));
      const gp_Dir up(-std::sin(size), 0.0, std::cos(size));
      TopoDS_Shape second = square(gp_Pln(gp_Ax3(gp_Pnt(1, 0, 0), up, along)), 0.0, 1.0);
      if (kind == 3) {
        // The same square on a plane with the opposite normal.
        const gp_Ax3 down(gp_Pnt(1, 1, 0), up.Reversed(), along);
        second = square(gp_Pln(down), 0.0, 1.0);
      }
      b.Add(root, second);
    } else if (kind == 4) {
      b.Add(root, square(gp_Pln(gp::XOY()), 0.0, 1.0));
      b.Add(root, square(gp_Pln(gp::XOY()), 1.0 + size, 2.0 + size));
    } else if (kind == 5) {
      b.Add(root, BRepPrimAPI_MakeCylinder(size, 3.0).Shape());
    } else if (kind == 6) {
      b.Add(root, wall(0.0, 2.0, 0.0, 1.0));
      b.Add(root, wall(2.0 - size, size, 2.0 * pi - 1.0, 2.0 * pi));
    } else if (kind == 7) {
      b.Add(root, wall(0.0, 2.0, 0.0, 1.0));
      b.Add(root, wall(2.0 + size, size, pi, pi + 1.0));
    } else {
      return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(root, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) { return kKernelFailure; }
}
