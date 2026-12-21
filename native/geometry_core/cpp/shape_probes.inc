// Read-only exact-geometry probes and fixtures for the profile/sweep/extrusion host tests.
// They replace test-side Python OCCT bindings: each one reads the stock OCCT adaptor values
// the old tests read (surface type and analytic parameters, surface and curve evaluation,
// seam continuity) or builds the exact edge the old test built. None is used by production.
#include <BRepLProp_SLProps.hxx>
#include <Geom_OffsetSurface.hxx>
#include <Geom_SurfaceOfLinearExtrusion.hxx>
#include <Geom_SurfaceOfRevolution.hxx>
#include <gp_Cone.hxx>
#include <gp_Sphere.hxx>
#include <gp_Torus.hxx>

namespace {

constexpr std::size_t kFaceFactWidth = 16;
constexpr std::size_t kFaceEvalWidth = 14;
constexpr std::size_t kEdgeHeaderWidth = 9;

void put3(double* out, const gp_XYZ& v) { out[0] = v.X(); out[1] = v.Y(); out[2] = v.Z(); }

// The swept basis curve under trims/offsets, or null when the surface is not swept.
Handle(Geom_Curve) swept_basis_curve(const TopoDS_Face& face) {
  Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
  while (!surface.IsNull()) {
    if (auto trimmed = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface)) {
      surface = trimmed->BasisSurface();
    } else if (auto offset = Handle(Geom_OffsetSurface)::DownCast(surface)) {
      surface = offset->BasisSurface();
    } else {
      break;
    }
  }
  if (auto revolution = Handle(Geom_SurfaceOfRevolution)::DownCast(surface)) {
    return revolution->BasisCurve();
  }
  if (auto extrusion = Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(surface)) {
    return extrusion->BasisCurve();
  }
  return {};
}

TopoDS_Edge probe_edge_at(const TopoDS_Shape& shape, const std::uint32_t index) {
  ShapeMap edges;
  map_shapes(shape, TopAbs_EDGE, edges);
  if (index < 1 || static_cast<int>(index) > edges.Extent()) {
    throw std::invalid_argument("edge index out of range");
  }
  return TopoDS::Edge(edges.FindKey(static_cast<int>(index)));
}

TopoDS_Face probe_face_at(const TopoDS_Shape& shape, const std::uint32_t index) {
  ShapeMap faces;
  map_shapes(shape, TopAbs_FACE, faces);
  if (index < 1 || static_cast<int>(index) > faces.Extent()) {
    throw std::invalid_argument("face index out of range");
  }
  return TopoDS::Face(faces.FindKey(static_cast<int>(index)));
}

std::int32_t write_doubles(const std::vector<double>& values, double* out,
                           const std::size_t capacity, std::size_t* required) {
  *required = values.size();
  for (double value : values) {
    if (!std::isfinite(value)) return kKernelFailure;
  }
  if (capacity < values.size()) return kBufferTooSmall;
  std::copy(values.begin(), values.end(), out);
  return kOk;
}

}  // namespace

// Per unique face (map order): [GeomAbs surface type, u0, u1, v0, v1, u degree, v degree,
// p0..p8]. p: plane location+normal; cylinder radius+location+axis; cone reference radius,
// semi-angle, location, axis; sphere radius+centre; torus major, minor, location, axis;
// revolution basis curve type, basis circle radius (0 if none), axis location+direction.
extern "C" std::int32_t narwhal_occt_adapter_probe_face_facts(
    const std::uint8_t* data, const std::size_t length, double* out,
    const std::size_t capacity, std::size_t* required) noexcept {
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    std::vector<double> values;
    for (int i = 1; i <= faces.Extent(); ++i) {
      BRepAdaptor_Surface surface(TopoDS::Face(faces.FindKey(i)));
      double row[kFaceFactWidth] = {};
      const GeomAbs_SurfaceType type = surface.GetType();
      row[0] = static_cast<double>(type);
      row[1] = surface.FirstUParameter(); row[2] = surface.LastUParameter();
      row[3] = surface.FirstVParameter(); row[4] = surface.LastVParameter();
      double* p = row + 7;
      switch (type) {
        case GeomAbs_Plane: {
          const gp_Pln plane = surface.Plane();
          put3(p, plane.Location().XYZ()); put3(p + 3, plane.Axis().Direction().XYZ());
          break;
        }
        case GeomAbs_Cylinder: {
          const gp_Cylinder cylinder = surface.Cylinder();
          p[0] = cylinder.Radius(); put3(p + 1, cylinder.Location().XYZ());
          put3(p + 4, cylinder.Axis().Direction().XYZ());
          break;
        }
        case GeomAbs_Cone: {
          const gp_Cone cone = surface.Cone();
          p[0] = cone.RefRadius(); p[1] = cone.SemiAngle(); put3(p + 2, cone.Location().XYZ());
          put3(p + 5, cone.Axis().Direction().XYZ());
          break;
        }
        case GeomAbs_Sphere: {
          const gp_Sphere sphere = surface.Sphere();
          p[0] = sphere.Radius(); put3(p + 1, sphere.Location().XYZ());
          break;
        }
        case GeomAbs_Torus: {
          const gp_Torus torus = surface.Torus();
          p[0] = torus.MajorRadius(); p[1] = torus.MinorRadius();
          put3(p + 2, torus.Location().XYZ()); put3(p + 5, torus.Axis().Direction().XYZ());
          break;
        }
        case GeomAbs_SurfaceOfRevolution: {
          const auto basis = surface.BasisCurve();
          p[0] = static_cast<double>(basis->GetType());
          p[1] = basis->GetType() == GeomAbs_Circle ? basis->Circle().Radius() : 0.0;
          const gp_Ax1 axis = surface.AxeOfRevolution();
          put3(p + 2, axis.Location().XYZ()); put3(p + 5, axis.Direction().XYZ());
          break;
        }
        case GeomAbs_BSplineSurface:
        case GeomAbs_BezierSurface:
          row[5] = surface.UDegree(); row[6] = surface.VDegree();
          break;
        default:
          break;
      }
      values.insert(values.end(), row, row + kFaceFactWidth);
    }
    return write_doubles(values, out, capacity, required);
  } catch (const std::invalid_argument&) {
    return kMalformedBrep;
  } catch (...) {
    return kKernelFailure;
  }
}

// Stock BRepLProp_SLProps (order 2, 1e-9) on the face's restricted adaptor at absolute
// (u, v) pairs: per pair [point, normal (0 if undefined), D1U, D2U, max k, min k].
extern "C" std::int32_t narwhal_occt_adapter_probe_face_eval(
    const std::uint8_t* data, const std::size_t length, const std::uint32_t index,
    const double* uv, const std::size_t count, double* out, const std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    const TopoDS_Face face = probe_face_at(deserialize_shape(data, length), index);
    BRepAdaptor_Surface surface(face, true);
    std::vector<double> values;
    for (std::size_t i = 0; i < count; ++i) {
      BRepLProp_SLProps props(surface, uv[2 * i], uv[2 * i + 1], 2, 1e-9);
      double row[kFaceEvalWidth] = {};
      put3(row, props.Value().XYZ());
      const bool normal = props.IsNormalDefined();
      if (normal) put3(row + 3, props.Normal().XYZ());
      put3(row + 6, props.D1U().XYZ());
      put3(row + 9, props.D2U().XYZ());
      if (normal && props.IsCurvatureDefined()) {
        row[12] = props.MaxCurvature(); row[13] = props.MinCurvature();
      }
      values.insert(values.end(), row, row + kFaceEvalWidth);
    }
    return write_doubles(values, out, capacity, required);
  } catch (const std::invalid_argument&) {
    return kInvalidArgument;
  } catch (...) {
    return kKernelFailure;
  }
}

// One unique edge (1-based map order): [GeomAbs curve type (-1 without a 3D curve), first,
// last, degenerated, circle centre xyz, circle radius, knot count, knots..., then per
// absolute parameter point xyz and first derivative xyz].
extern "C" std::int32_t narwhal_occt_adapter_probe_edge(
    const std::uint8_t* data, const std::size_t length, const std::uint32_t index,
    const double* params, const std::size_t count, double* out, const std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    const TopoDS_Edge edge = probe_edge_at(deserialize_shape(data, length), index);
    std::vector<double> values(kEdgeHeaderWidth, 0.0);
    values[3] = BRep_Tool::Degenerated(edge) ? 1.0 : 0.0;
    if (!BRep_Tool::IsGeometric(edge)) {
      values[0] = -1.0;
      return count == 0 ? write_doubles(values, out, capacity, required) : kInvalidArgument;
    }
    BRepAdaptor_Curve curve(edge);
    values[0] = static_cast<double>(curve.GetType());
    values[1] = curve.FirstParameter(); values[2] = curve.LastParameter();
    if (curve.GetType() == GeomAbs_Circle) {
      put3(values.data() + 4, curve.Circle().Location().XYZ());
      values[7] = curve.Circle().Radius();
    }
    if (curve.GetType() == GeomAbs_BSplineCurve) {
      const auto spline = curve.BSpline();
      values[8] = spline->NbKnots();
      for (int k = 1; k <= spline->NbKnots(); ++k) values.push_back(spline->Knot(k));
    }
    for (std::size_t i = 0; i < count; ++i) {
      gp_Pnt point;
      gp_Vec d1;
      curve.D1(params[i], point, d1);
      values.insert(values.end(), {point.X(), point.Y(), point.Z(), d1.X(), d1.Y(), d1.Z()});
    }
    return write_doubles(values, out, capacity, required);
  } catch (const std::invalid_argument&) {
    return kInvalidArgument;
  } catch (...) {
    return kKernelFailure;
  }
}

// [worst normal angle, worst normal-curvature jump, smooth samples] over every edge shared
// by two faces, 9 interior samples each; samples whose outward normals differ by more than
// 1e-3 rad are creases and skipped. The curvature is the normal curvature across the seam.
extern "C" std::int32_t narwhal_occt_adapter_probe_seam_continuity(
    const std::uint8_t* data, const std::size_t length, double* out) noexcept {
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    TopTools_IndexedDataMapOfShapeListOfShape mapping;
    TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, mapping);
    auto props = [](const TopoDS_Face& face, const gp_Pnt& p, int order) {
      GeomAPI_ProjectPointOnSurf projector(p, BRep_Tool::Surface(face));
      double u = 0.0, v = 0.0;
      projector.LowerDistanceParameters(u, v);
      return BRepLProp_SLProps(BRepAdaptor_Surface(face, true), u, v, order, 1e-9);
    };
    auto outward = [&](const TopoDS_Face& face, const gp_Pnt& p) {
      gp_Vec n(props(face, p, 1).Normal());
      return face.Orientation() != TopAbs_FORWARD ? n.Reversed() : n;
    };
    auto normal_curvature = [&](const TopoDS_Face& face, const gp_Pnt& p, const gp_Dir& t) {
      auto sp = props(face, p, 2);
      gp_Vec across = gp_Vec(sp.Normal()).Crossed(gp_Vec(t));
      across.Normalize();
      gp_Dir d1, d2;
      sp.CurvatureDirections(d1, d2);
      const double c = across.Dot(gp_Vec(d1)), s = across.Dot(gp_Vec(d2));
      return std::abs(sp.MaxCurvature() * c * c + sp.MinCurvature() * s * s);
    };
    double worst_angle = 0.0, worst_jump = 0.0, samples = 0.0;
    for (int i = 1; i <= mapping.Extent(); ++i) {
      const auto& list = mapping.FindFromIndex(i);
      if (list.Extent() != 2) continue;
      const TopoDS_Face f0 = TopoDS::Face(list.First()), f1 = TopoDS::Face(list.Last());
      BRepAdaptor_Curve curve(TopoDS::Edge(mapping.FindKey(i)));
      const double a = curve.FirstParameter(), b = curve.LastParameter();
      for (int k = 1; k < 10; ++k) {
        const double t = a + (b - a) * k / 10.0;
        const gp_Pnt p = curve.Value(t);
        const gp_Vec d = curve.DN(t, 1);
        const double angle = outward(f0, p).Angle(outward(f1, p));
        if (angle > 1e-3) continue;
        samples += 1.0;
        worst_angle = std::max(worst_angle, angle);
        worst_jump = std::max(worst_jump, std::abs(normal_curvature(f0, p, gp_Dir(d)) -
                                                   normal_curvature(f1, p, gp_Dir(d))));
      }
    }
    out[0] = worst_angle; out[1] = worst_jump; out[2] = samples;
    return kOk;
  } catch (const std::invalid_argument&) {
    return kMalformedBrep;
  } catch (...) {
    return kKernelFailure;
  }
}

// kind 0: the first edge's 3D curve as a new edge over [a, b] (a part of its range is a
// trim). kind 1: the swept basis curve of the first face (revolution or linear extrusion)
// as a new edge over its natural range; a non-swept face is refused.
extern "C" std::int32_t narwhal_occt_adapter_probe_edge_fixture(
    const std::uint32_t kind, const std::uint8_t* data, const std::size_t length,
    const double a, const double b, std::uint8_t* output, const std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    const TopoDS_Shape shape = deserialize_shape(data, length);
    TopoDS_Edge edge;
    if (kind == 0) {
      double low = 0.0, high = 0.0;
      const Handle(Geom_Curve) curve = BRep_Tool::Curve(probe_edge_at(shape, 1), low, high);
      if (curve.IsNull() || !(a < b) || a < curve->FirstParameter() - 1e-12 ||
          b > curve->LastParameter() + 1e-12) {
        return kInvalidArgument;
      }
      BRepBuilderAPI_MakeEdge make(curve, a, b);
      if (!make.IsDone()) return kKernelFailure;
      edge = make.Edge();
    } else if (kind == 1) {
      const Handle(Geom_Curve) basis = swept_basis_curve(probe_face_at(shape, 1));
      if (basis.IsNull()) return kPolicyRefused;
      BRepBuilderAPI_MakeEdge make(basis);
      if (!make.IsDone()) return kKernelFailure;
      edge = make.Edge();
    } else {
      return kInvalidArgument;
    }
    return copy_serialized(serialize_shape(edge), output, capacity, required);
  } catch (const std::invalid_argument&) {
    return kInvalidArgument;
  } catch (...) {
    return kKernelFailure;
  }
}
