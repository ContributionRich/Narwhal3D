// SPDX-License-Identifier: GPL-3.0-or-later
// Included in the existing adapter translation unit to reuse its BinTools boundary.
// Rust owns control-net construction, validation and the supported-domain policy.
#include <TColStd_Array2OfReal.hxx>

extern "C" std::int32_t narwhal_occt_adapter_sweep_parallel(
    const double* poles, double middle_weight, double tolerance,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  *required = 0;
  try {
    TColgp_Array2OfPnt points(1, 3, 1, 4);
    TColStd_Array2OfReal weights(1, 3, 1, 4);
    for (int u = 0; u < 3; ++u) {
      for (int v = 0; v < 4; ++v) {
        const double* p = poles + 3 * (4 * u + v);
        points.SetValue(u + 1, v + 1, gp_Pnt(p[0], p[1], p[2]));
        weights.SetValue(u + 1, v + 1, u == 1 ? middle_weight : 1.0);
      }
    }
    TColStd_Array1OfReal knots(1, 2);
    knots.SetValue(1, 0.0); knots.SetValue(2, 1.0);
    TColStd_Array1OfInteger um(1, 2), vm(1, 2);
    um.Init(3); vm.Init(4);
    Handle(Geom_BSplineSurface) surface = new Geom_BSplineSurface(
        points, weights, knots, knots, um, vm, 2, 3, false, false);
    BRepBuilderAPI_MakeFace maker(surface, tolerance);
    if (!maker.IsDone()) return kKernelFailure;
    const TopoDS_Face face = maker.Face();
    if (!BRepCheck_Analyzer(face, true).IsValid()) return kKernelFailure;
    return copy_serialized(serialize_shape(face), output, capacity, required);
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (const std::exception&) {
    return kUnexpectedFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Independent regression oracle for the fixed parallel Sweep1 inputs. Expected
// points use the literal rail polynomial and rational quarter-circle, not the
// producer's net, interpolator, reparameterization, or error report.
extern "C" int narwhal_occt_adapter_parallel_witness(
    const std::uint8_t* data, std::size_t length, std::uint32_t mode,
    const double* matrix, double* evidence) noexcept {
  try {
    const auto shape = deserialize_shape(data, length);
    ShapeMap faces, edges, solids;
    map_shapes(shape, TopAbs_FACE, faces);
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_SOLID, solids);
    if (faces.Extent() != 1 || edges.Extent() != 4 || solids.Extent() != 0 ||
        !BRepCheck_Analyzer(shape).IsValid()) return 1;
    const auto surface = Handle(Geom_BSplineSurface)::DownCast(
        BRep_Tool::Surface(TopoDS::Face(faces.FindKey(1))));
    const double w = std::sqrt(.5);
    if (surface.IsNull() || surface->UDegree() != 2 || surface->VDegree() != 3 ||
        surface->NbUKnots() != 2 || surface->NbVKnots() != 2 ||
        (!surface->IsURational() && !surface->IsVRational()) ||
        !(std::abs(surface->Weight(2, 1) - w) < 1e-14)) return 2;
    const auto rail = [](double t) { return gp_Pnt(6*t*t - 2*t*t*t, 3*t*t - 4*t*t*t, 9*t); };
    const auto place = [&](const gp_Pnt& p) {
      if (!matrix) return p;
      const auto row = [&](int i) {
        const auto* m = matrix + 4*i;
        return m[0]*p.X() + m[1]*p.Y() + m[2]*p.Z() + m[3];
      };
      return gp_Pnt(row(0), row(1), row(2));
    };
    std::fill_n(evidence, 5, 0.);
    if (mode == 1) return 0;  // Two-profile topology case.
    const auto check = [&](double t, double radius, double u, bool project) {
      const double a = (1-u)*(1-u), b = 2*w*u*(1-u), c = u*u;
      const gp_Pnt p = place(rail(t).Translated(gp_Vec((mode == 4 ? 1.2 : 1.)*radius*(b+c)/(a+b+c), radius*c/(a+b+c), 0.)));
      const double error = p.Distance(surface->Value(u,t));
      if (!std::isfinite(error)) return false;
      evidence[0] = std::max(evidence[0], error);
      if (project) {
        GeomAPI_ProjectPointOnSurf projection(p, surface);
        if (!projection.IsDone() || projection.NbPoints() == 0 || !std::isfinite(projection.LowerDistance())) return false;
        evidence[1] = std::max(evidence[1], projection.LowerDistance());
      }
      return true;
    };
    if (mode == 2) {
      for (double t : {0., .3, .7, 1.}) if (!check(t, 1.+t, .37, false)) return 3;
      return 0;
    }
    if (mode == 0 || mode == 4) {
      const std::array<double, 3> stations{0., .45, 1.}, radii{1., 1.7, .8};
      for (int j = 0; j < 3; ++j) for (int i = 0; i <= 128; ++i)
        if (!check(stations[j], radii[j], i/128., true)) return 3;
      for (int i = 0; i <= 256; ++i) {
        const double t = i/256.;
        const double error = place(rail(t)).Distance(surface->Value(0.,t));
        if (!std::isfinite(error)) return 3;
        evidence[2] = std::max(evidence[2], error);
      }
      return 0;
    }
    evidence[3] = std::numeric_limits<double>::infinity();
    const auto normal = [&](double u, double v) {
      gp_Pnt p;
      gp_Vec du, dv;
      surface->D1(u, v, p, du, dv);
      return du.Crossed(dv);
    };
    for (int i = 0; i <= 32; ++i) {
      const double u = i/32.;
      for (int j = 0; j <= 32; ++j) {
        const double jacobian = normal(u, j/32.).Magnitude();
        if (!std::isfinite(jacobian)) return 3;
        evidence[3] = std::min(evidence[3], jacobian);
      }
      const double jump = normal(u,.45-1e-8).Angle(normal(u,.45+1e-8));
      if (!std::isfinite(jump)) return 3;
      evidence[4] = std::max(evidence[4], jump);
    }
    return 0;
  } catch (...) { return 3; }
}
