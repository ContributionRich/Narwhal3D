// SPDX-License-Identifier: GPL-3.0-or-later
// Two exact surface queries (OURS), never answered from a display mesh:
//
// * wall thickness (ThicknessAnalysis): for each point on the boundary of one closed solid
//   and a direction into it, the distance along that ray to where it next meets the
//   solid's boundary (IntCurvesFace_ShapeIntersector on the exact faces); +inf where the
//   ray meets nothing. Refused by reason 1: not one closed solid.
// * the sphere tangent to three faces (SphereTangentToThreeSurfaces): each face is the one
//   of its shape nearest its pick point; the centre keeps `radius` from every face's
//   surface, on the side of it the other two picks lie on. Newton steps on the tangent
//   planes at the feet (the exact projection of the centre onto each surface). Refused by
//   reason 2: the tangent planes meet in no point (e.g. parallel faces), 3: no convergence
//   near the picks, 4: a tangent point lies off its trimmed face, 5: no face near a pick.
#include <IntCurvesFace_ShapeIntersector.hxx>
#include <gp_Lin.hxx>
#include <math_Gauss.hxx>
#include <math_Matrix.hxx>
#include <math_Vector.hxx>

namespace {
struct QueryRefusal {
  std::int32_t reason;
};

gp_Pnt query_point(const double* c) {
  if (!std::isfinite(c[0]) || !std::isfinite(c[1]) || !std::isfinite(c[2]))
    throw std::invalid_argument("not a point");
  return {c[0], c[1], c[2]};
}

// The face of `shape` nearest `pick`.
TopoDS_Face query_nearest_face(const TopoDS_Shape& shape, const gp_Pnt& pick) {
  const TopoDS_Shape at = BRepBuilderAPI_MakeVertex(pick).Vertex();
  TopoDS_Face best;
  double nearest = std::numeric_limits<double>::infinity();
  for (TopExp_Explorer ex(shape, TopAbs_FACE); ex.More(); ex.Next()) {
    BRepExtrema_DistShapeShape gap(at, ex.Current());
    if (gap.IsDone() && gap.Value() < nearest) {
      nearest = gap.Value();
      best = TopoDS::Face(ex.Current());
    }
  }
  if (best.IsNull()) throw QueryRefusal{5};
  return best;
}

// The foot of `p` on `face`'s (untrimmed) surface and the face's unit normal there.
std::pair<gp_Pnt, gp_Vec> query_foot(const TopoDS_Face& face, const gp_Pnt& p) {
  GeomAPI_ProjectPointOnSurf onto(p, BRep_Tool::Surface(face));
  if (!onto.IsDone() || onto.NbPoints() == 0) throw QueryRefusal{3};
  double u = 0, v = 0;
  onto.LowerDistanceParameters(u, v);
  gp_Pnt foot;
  gp_Vec normal;
  BRepGProp_Face(face).Normal(u, v, foot, normal);
  if (normal.Magnitude() <= 1e-300) throw QueryRefusal{3};
  return {onto.NearestPoint(), normal.Normalized()};
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_wall_thickness(
    const std::uint8_t* data, std::size_t length, const double* points, const double* directions,
    std::size_t count, double* out, std::int32_t* reason) noexcept {
  *reason = 0;
  try {
    const TopoDS_Shape shape = deserialize_shape(data, length);
    exact_shape_budget(shape, 4096);
    TopTools_IndexedMapOfShape solids;
    TopExp::MapShapes(shape, TopAbs_SOLID, solids);
    if (solids.Extent() != 1 || !is_airtight(shape)) throw QueryRefusal{1};
    Bnd_Box box;
    BRepBndLib::Add(shape, box);
    const double reach = 2.0 * std::sqrt(box.SquareExtent()) + 1.0;
    // A hit this near the start is the start's own face (the point lies on it).
    const double skip = std::max(1e-7, 1e-9 * reach);
    IntCurvesFace_ShapeIntersector hits;
    hits.Load(shape, Precision::Confusion());
    for (std::size_t i = 0; i < count; ++i) {
      const gp_Pnt p = query_point(points + 3 * i);
      const gp_Vec d(directions[3 * i], directions[3 * i + 1], directions[3 * i + 2]);
      if (!(d.Magnitude() > 1e-300) || !std::isfinite(d.Magnitude()))
        throw std::invalid_argument("not a direction");
      hits.PerformNearest(gp_Lin(p, gp_Dir(d)), skip, reach);
      out[i] = hits.IsDone() && hits.NbPnt() > 0 ? hits.WParameter(1)
                                                 : std::numeric_limits<double>::infinity();
    }
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const QueryRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Bounce: for each ray (point, direction) the nearest place past `skip` where it meets any
// exact face of `data` (no closed-solid requirement: open surfaces reflect too), as 7 f64s
// [distance, point xyz, unit surface normal xyz at the hit]; distance +inf (and zeros)
// where it meets nothing. The normal is the face's own (orientation applied).
extern "C" std::int32_t narwhal_occt_adapter_ray_hits(
    const std::uint8_t* data, std::size_t length, const double* points, const double* directions,
    std::size_t count, double skip, double* out) noexcept {
  try {
    const TopoDS_Shape shape = deserialize_shape(data, length);
    exact_shape_budget(shape, 4096);
    Bnd_Box box;
    BRepBndLib::Add(shape, box);
    if (box.IsVoid()) throw std::invalid_argument("no faces");
    IntCurvesFace_ShapeIntersector hits;
    hits.Load(shape, Precision::Confusion());
    for (std::size_t i = 0; i < count; ++i) {
      double* row = out + 7 * i;
      std::fill(row, row + 7, 0.0);
      row[0] = std::numeric_limits<double>::infinity();
      const gp_Pnt p = query_point(points + 3 * i);
      const gp_Vec d(directions[3 * i], directions[3 * i + 1], directions[3 * i + 2]);
      if (!(d.Magnitude() > 1e-300) || !std::isfinite(d.Magnitude()))
        throw std::invalid_argument("not a direction");
      double reach = 0.0;
      {
        double x0, y0, z0, x1, y1, z1;
        box.Get(x0, y0, z0, x1, y1, z1);
        const gp_Pnt lo(x0, y0, z0), hi(x1, y1, z1);
        reach = p.Distance(lo) + lo.Distance(hi) + 1.0;
      }
      hits.PerformNearest(gp_Lin(p, gp_Dir(d)), skip, reach);
      if (!hits.IsDone() || hits.NbPnt() == 0) continue;
      const TopoDS_Face& face = hits.Face(1);
      gp_Pnt at;
      gp_Vec normal;
      BRepGProp_Face(face).Normal(hits.UParameter(1), hits.VParameter(1), at, normal);
      if (normal.Magnitude() <= 1e-300) continue;
      normal.Normalize();
      const gp_Pnt hit = hits.Pnt(1);
      row[0] = hits.WParameter(1);
      row[1] = hit.X(); row[2] = hit.Y(); row[3] = hit.Z();
      row[4] = normal.X(); row[5] = normal.Y(); row[6] = normal.Z();
    }
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// `shapes[k]` is `lengths[k]` bytes for k = 0, 1, 2 (one after the other); `picks` 9 f64s.
// `out`: the centre, then the three tangent points (12 f64s).
extern "C" std::int32_t narwhal_occt_adapter_sphere_tangent(
    const std::uint8_t* shapes, const std::size_t* lengths, const double* picks, double radius,
    double* out, std::int32_t* reason) noexcept {
  *reason = 0;
  try {
    TopoDS_Face faces[3];
    gp_Pnt at[3];
    for (int k = 0; k < 3; shapes += lengths[k], ++k) {
      const TopoDS_Shape shape = deserialize_shape(shapes, lengths[k]);
      exact_shape_budget(shape, 4096);
      at[k] = query_point(picks + 3 * k);
      faces[k] = query_nearest_face(shape, at[k]);
    }
    // Side: each sphere lies where the other two picks are, seen from its own face.
    gp_Pnt foot[3];
    gp_Vec normal[3];
    double side[3];
    for (int k = 0; k < 3; ++k) {
      std::tie(foot[k], normal[k]) = query_foot(faces[k], at[k]);
      const gp_XYZ others = (at[(k + 1) % 3].XYZ() + at[(k + 2) % 3].XYZ()) / 2;
      const double s = normal[k].XYZ().Dot(others - foot[k].XYZ());
      if (std::abs(s) <= 1e-12 * (1 + others.Modulus())) throw QueryRefusal{2};
      side[k] = s > 0 ? 1.0 : -1.0;
    }
    double scale = radius;
    for (const gp_Pnt& p : at) scale = std::max(scale, p.XYZ().Modulus());
    gp_Pnt centre;
    bool converged = false;
    for (int step = 0; step < 100 && !converged; ++step) {
      // The point `radius` off all three tangent planes.
      math_Matrix a(1, 3, 1, 3);
      math_Vector b(1, 3);
      for (int k = 0; k < 3; ++k) {
        const gp_XYZ n = normal[k].XYZ() * side[k];
        a(k + 1, 1) = n.X();
        a(k + 1, 2) = n.Y();
        a(k + 1, 3) = n.Z();
        b(k + 1) = n.Dot(foot[k].XYZ()) + radius;
      }
      math_Gauss solve(a, 1e-12);
      if (!solve.IsDone()) throw QueryRefusal{2};
      math_Vector c(1, 3);
      solve.Solve(b, c);
      const gp_Pnt next(c(1), c(2), c(3));
      if (!std::isfinite(next.X()) || !std::isfinite(next.Y()) || !std::isfinite(next.Z()) ||
          next.Distance(at[0]) > 1e3 * (radius + scale))
        throw QueryRefusal{3};
      converged = step > 0 && next.Distance(centre) <= 1e-12 * scale;
      centre = next;
      for (int k = 0; k < 3; ++k) {
        std::tie(foot[k], normal[k]) = query_foot(faces[k], centre);
        // Keep each side: the normal may flip with the surface's own orientation only.
      }
    }
    if (!converged) throw QueryRefusal{3};
    const TopoDS_Shape middle = BRepBuilderAPI_MakeVertex(centre).Vertex();
    const double tolerance = 1e-7 * std::max(1.0, scale);
    for (int k = 0; k < 3; ++k) {
      if (std::abs(centre.Distance(foot[k]) - radius) > tolerance) throw QueryRefusal{3};
      BRepExtrema_DistShapeShape gap(middle, faces[k]);
      if (!gap.IsDone() || std::abs(gap.Value() - radius) > tolerance) throw QueryRefusal{4};
      out[3 + 3 * k] = foot[k].X();
      out[4 + 3 * k] = foot[k].Y();
      out[5 + 3 * k] = foot[k].Z();
    }
    out[0] = centre.X();
    out[1] = centre.Y();
    out[2] = centre.Z();
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const QueryRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}
