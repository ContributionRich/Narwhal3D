// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: two exact operations on OCCT shapes.
//
// DraftAnglePoint: the point on a face where the draft angle to a pull direction (the angle
// asin(n . d) of the exact outward unit normal n, as DraftAngleAnalysis colours it) is a given
// angle. Newton steps on the exact surface from the foot of a point near it, with the normal
// from BRepAdaptor_Surface::D1 at every step; the answer lies ON the surface (it is S(u, v))
// and its angle is within 1e-10 degrees of the asked one, or the operation refuses.
//
// RemoveAllNakedMicroEdges: naked edges (used by one face only) shorter than a tolerance are
// taken out of their loops (ShapeFix_Wire::FixSmall), the neighbours' ends joined at one
// vertex whose tolerance covers the gap. Surfaces, the curves of every other edge and all
// shared edges stay as they are.
#include <ShapeBuild_ReShape.hxx>

namespace {
constexpr double kDraftNoFace = 1.0;     // no face
constexpr double kDraftNotReached = 2.0; // the angle is not reached near the point
constexpr double kDraftNoNormal = 3.0;   // no normal there (a pole or apex)

// Face `face`'s outward unit normal at (u, v); false where it is undefined.
bool outward_normal(const BRepAdaptor_Surface& surf, bool reversed, double u, double v, gp_Pnt& p,
                    gp_Vec& n) {
  gp_Vec du, dv;
  surf.D1(u, v, p, du, dv);
  const gp_Vec cross = du.Crossed(dv);
  const double size = std::max(du.Magnitude(), dv.Magnitude());
  if (!(cross.Magnitude() > 1e-9 * size * size && cross.Magnitude() > 1e-12)) return false;
  n = cross.Normalized();
  if (reversed) n.Reverse();
  return true;
}

// report = {x, y, z, face (0-based MapShapes order), angle reached (degrees), reason}
void draft_angle_point(const TopoDS_Shape& shape, const gp_Pnt& near, const gp_Dir& pull,
                       double angle, double* report) {
  exact_shape_budget(shape, 4096);
  ShapeMap faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  if (faces.Extent() == 0) {
    report[5] = kDraftNoFace;
    throw std::domain_error("no faces");
  }
  // The face nearest `near`, by the foot of the point on each face's surface, IN or ON it.
  int best = 0;
  double best_distance = RealLast(), bu = 0.0, bv = 0.0;
  for (int i = 1; i <= faces.Extent(); ++i) {
    const TopoDS_Face face = TopoDS::Face(faces(i));
    ShapeAnalysis_Surface locate(BRep_Tool::Surface(face));
    const gp_Pnt2d uv = locate.ValueOfUV(near, Precision::Confusion());
    const TopAbs_State state = IntTools_FClass2d(face, 1e-9).Perform(uv);
    if (state != TopAbs_IN && state != TopAbs_ON) continue;
    const double d = locate.Gap();
    if (d < best_distance) {
      best_distance = d;
      best = i;
      bu = uv.X();
      bv = uv.Y();
    }
  }
  if (best == 0) {
    report[5] = kDraftNotReached;
    throw std::domain_error("not on a face");
  }
  const TopoDS_Face face = TopoDS::Face(faces(best));
  const bool reversed = face.Orientation() == TopAbs_REVERSED;
  const BRepAdaptor_Surface surf(face);
  double u0, u1, v0, v1;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  const double target = std::sin(angle * M_PI / 180.0);
  const gp_Vec d(pull);
  const double hu = 1e-7 * std::max(1.0, u1 - u0), hv = 1e-7 * std::max(1.0, v1 - v0);
  const auto f = [&](double u, double v, bool& ok) {
    gp_Pnt p;
    gp_Vec n;
    ok = outward_normal(surf, reversed, u, v, p, n);
    return ok ? n.Dot(d) - target : 0.0;
  };
  double u = bu, v = bv;
  bool ok = false;
  double value = f(u, v, ok);
  if (!ok) {
    report[5] = kDraftNoNormal;
    throw std::domain_error("no normal");
  }
  for (int step = 0; step < 100 && std::abs(value) > 1e-14; ++step) {
    bool a = false, b = false, c = false, e = false;
    const double gu = (f(u + hu, v, a) - f(u - hu, v, b)) / (2.0 * hu);
    const double gv = (f(u, v + hv, c) - f(u, v - hv, e)) / (2.0 * hv);
    const double g2 = gu * gu + gv * gv;
    if (!(a && b && c && e) || !(g2 > 1e-24)) break;
    // The least-norm Newton step, halved until |f| falls and (u, v) stays in the bounds.
    double scale = 1.0, next = value, nu = u, nv = v;
    bool moved = false;
    for (int half = 0; half < 40; ++half, scale *= 0.5) {
      nu = std::clamp(u - scale * value * gu / g2, u0, u1);
      nv = std::clamp(v - scale * value * gv / g2, v0, v1);
      bool good = false;
      next = f(nu, nv, good);
      if (good && std::abs(next) < std::abs(value)) {
        moved = true;
        break;
      }
    }
    if (!moved) break;
    u = nu;
    v = nv;
    value = next;
  }
  gp_Pnt p;
  gp_Vec n;
  if (!outward_normal(surf, reversed, u, v, p, n)) {
    report[5] = kDraftNoNormal;
    throw std::domain_error("no normal");
  }
  const double reached = std::asin(std::clamp(n.Dot(d), -1.0, 1.0)) * 180.0 / M_PI;
  const TopAbs_State state = IntTools_FClass2d(face, 1e-9).Perform(gp_Pnt2d(u, v));
  if (std::abs(reached - angle) > 1e-10 || (state != TopAbs_IN && state != TopAbs_ON)) {
    report[4] = reached;
    report[5] = kDraftNotReached;
    throw std::domain_error("not reached");
  }
  report[0] = p.X();
  report[1] = p.Y();
  report[2] = p.Z();
  report[3] = static_cast<double>(best - 1);
  report[4] = reached;
}

constexpr double kMicroInvalid = 1.0;  // no valid shape with the edges removed
constexpr double kMicroNoFaces = 2.0;  // no faces

// report = {edges removed, naked micro edges left (their loop has no other edge, or
// ShapeFix would not take them out), reason}
TopoDS_Shape remove_naked_micro_edges(TopoDS_Shape shape, double tolerance, double* report) {
  exact_shape_budget(shape, 4096);
  ShapeMap all_faces;
  TopExp::MapShapes(shape, TopAbs_FACE, all_faces);
  if (all_faces.Extent() == 0) {
    report[2] = kMicroNoFaces;
    throw std::domain_error("no faces");
  }
  const auto micro = [&](const TopoDS_Edge& edge, const TopTools_IndexedDataMapOfShapeListOfShape& uses) {
    if (BRep_Tool::Degenerated(edge) || !uses.Contains(edge)) return false;
    if (uses.FindFromKey(edge).Extent() != 1) return false;  // shared, or a seam
    if (BRep_Tool::IsClosed(edge, TopoDS::Face(uses.FindFromKey(edge).First()))) return false;
    const BRepAdaptor_Curve c(edge);
    return GCPnts_AbscissaPoint::Length(c) < tolerance;
  };
  // Each pass takes one edge out and rebuilds the shape, so indices never go stale.
  for (int pass = 0; pass < 100000; ++pass) {
    TopTools_IndexedDataMapOfShapeListOfShape uses;
    TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_EDGE, TopAbs_FACE, uses);
    bool removed = false;
    double left = 0.0;
    for (TopExp_Explorer f(shape, TopAbs_FACE); f.More() && !removed; f.Next()) {
      const TopoDS_Face face = TopoDS::Face(f.Current());
      for (TopoDS_Iterator w(face); w.More() && !removed; w.Next()) {
        if (w.Value().ShapeType() != TopAbs_WIRE) continue;
        const TopoDS_Wire wire = TopoDS::Wire(w.Value());
        Handle(ShapeFix_Wire) fix = new ShapeFix_Wire(wire, face, tolerance);
        Handle(ShapeBuild_ReShape) context = new ShapeBuild_ReShape();
        fix->SetContext(context);
        fix->ModifyTopologyMode() = true;
        for (int k = fix->NbEdges(); k >= 1 && !removed; --k) {
          if (!micro(fix->WireData()->Edge(k), uses)) continue;
          if (fix->NbEdges() > 1 && fix->FixSmall(k, false, tolerance)) {
            context->Replace(wire, fix->Wire());
            shape = context->Apply(shape);
            removed = true;
          } else {
            left += 1.0;
          }
        }
      }
    }
    if (!removed) {
      report[1] = left;
      break;
    }
    report[0] += 1.0;
  }
  if (report[0] > 0.0 && !BRepCheck_Analyzer(shape, true).IsValid()) {
    report[2] = kMicroInvalid;
    throw std::domain_error("no valid shape");
  }
  return shape;
}
}  // namespace

// `near` and `pull` are 3 doubles each; `angle` in degrees (-90, 90); report[6] as above.
extern "C" std::int32_t narwhal_occt_adapter_draft_angle_point(
    const std::uint8_t* input, std::size_t length, const double* near, const double* pull,
    double angle, double* report) noexcept {
  if (input == nullptr || length == 0 || near == nullptr || pull == nullptr || report == nullptr ||
      !std::isfinite(angle) || !(std::abs(angle) < 90.0))
    return kInvalidArgument;
  std::fill(report, report + 6, 0.0);
  try {
    const gp_Vec dir(pull[0], pull[1], pull[2]);
    if (!(dir.Magnitude() > 1e-12)) return kInvalidArgument;
    const TopoDS_Shape shape = deserialize_shape(input, length);
    draft_angle_point(shape, gp_Pnt(near[0], near[1], near[2]), gp_Dir(dir), angle, report);
    return kOk;
  } catch (const std::domain_error&) { return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// `required` 0 with success: no edge was removed, the input stands as it is.
extern "C" std::int32_t narwhal_occt_adapter_remove_naked_micro_edges(
    const std::uint8_t* input, std::size_t length, double tolerance, std::uint32_t format,
    double* report, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || report == nullptr || required == nullptr ||
      (capacity != 0 && output == nullptr) || !(tolerance > 0.0) || !std::isfinite(tolerance))
    return kInvalidArgument;
  *required = 0;
  std::fill(report, report + 3, 0.0);
  try {
    const TopoDS_Shape shape =
        remove_naked_micro_edges(deserialize_shape(input, length), tolerance, report);
    if (report[0] == 0.0) return kOk;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::domain_error&) { return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support, BinTools v3. kind 0: the planar square 10x10 whose outer loop has a naked
// edge `size` long at its corner (0, 10): (0,0) (10,0) (10,10) (0,10) (0,10-size). kind 1:
// a cone of half-angle 5 degrees, its side from z=0 (r=3) up to z=4, with both caps. kind 2:
// a sphere r=2.
extern "C" std::int32_t narwhal_occt_adapter_kernel_cmds_fixture(
    std::uint32_t kind, double size, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr) || !std::isfinite(size))
    return kInvalidArgument;
  *required = 0;
  try {
    TopoDS_Shape root;
    if (kind == 0) {
      BRepBuilderAPI_MakePolygon polygon;
      polygon.Add(gp_Pnt(0, 0, 0));
      polygon.Add(gp_Pnt(10, 0, 0));
      polygon.Add(gp_Pnt(10, 10, 0));
      polygon.Add(gp_Pnt(0, 10, 0));
      if (size > 0.0) polygon.Add(gp_Pnt(0, 10 - size, 0));
      polygon.Close();
      root = BRepBuilderAPI_MakeFace(polygon.Wire(), true).Face();
    } else if (kind == 1) {
      const double r2 = 3.0 - 4.0 * std::tan(5.0 * M_PI / 180.0);
      root = BRepPrimAPI_MakeCone(3.0, r2, 4.0).Shape();
    } else if (kind == 2) {
      root = BRepPrimAPI_MakeSphere(2.0).Shape();
    } else {
      return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(root, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) { return kKernelFailure; }
}
