// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: control-point editing of a TRIMMED face. The face's underlying NURBS surface (a plane
// is first written as its exact degree-1 NURBS over the face's UV box, same parametrization)
// gets its control points moved; the knot vectors, and so the parameter domain, never change,
// so every trim keeps its exact 2D parameter-space curve (a circular hole stays the same exact
// circle in UV). The face is rebuilt on the new surface from those 2D curves; the 3D edge
// curves are recomputed from them within 1e-7 (as any trimmed NURBS face carries them). Never
// tessellated. A face whose trims cannot be rebuilt valid is refused with a reason.
#include <BRepLib.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <Geom_Plane.hxx>
namespace {
enum FacePointsReason : std::int32_t {
  kFpNotOneFace = 1,   // the master is not exactly one face
  kFpSurface = 2,      // not a NURBS or planar face (not implemented yet)
  kFpIndex = 3,        // a control-point index outside the surface
  kFpParameters = 4,   // the NURBS form would not keep the face's parametrization
  kFpTrim = 5,         // a trim has no 2D curve, or is a seam
  kFpInvalid = 6,      // the rebuilt face is not valid
};
struct FacePointsRefusal {
  std::int32_t reason;
};

TopoDS_Shape face_points_candidate(const TopoDS_Shape& source, const double* moves,
                                   std::size_t count) {
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(source, TopAbs_FACE, faces);
  if (faces.Extent() != 1) throw FacePointsRefusal{kFpNotOneFace};
  exact_shape_budget(source);
  const TopoDS_Face face = TopoDS::Face(faces(1));
  TopLoc_Location location;
  Handle(Geom_Surface) basis = BRep_Tool::Surface(face, location);
  if (auto trimmed = Handle(Geom_RectangularTrimmedSurface)::DownCast(basis))
    basis = trimmed->BasisSurface();
  double u0, u1, v0, v1;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  Handle(Geom_BSplineSurface) nurbs = Handle(Geom_BSplineSurface)::DownCast(basis);
  if (!nurbs.IsNull()) {
    nurbs = Handle(Geom_BSplineSurface)::DownCast(nurbs->Copy());
  } else if (basis->IsKind(STANDARD_TYPE(Geom_Plane))) {
    nurbs = GeomConvert::SurfaceToBSplineSurface(
        new Geom_RectangularTrimmedSurface(basis, u0, u1, v0, v1));
  } else {
    throw FacePointsRefusal{kFpSurface};
  }
  // The NURBS form must be the same surface with the same parametrization, or the 2D trims
  // would no longer describe the same face.
  double size = 1.0;
  for (int i = 0; i <= 4; ++i)
    for (int j = 0; j <= 4; ++j) {
      const double u = u0 + (u1 - u0) * i / 4.0, v = v0 + (v1 - v0) * j / 4.0;
      const gp_Pnt a = basis->Value(u, v), b = nurbs->Value(u, v);
      size = std::max(size, gp_Vec(a.XYZ()).Magnitude());
      if (a.Distance(b) > 1.0e-12 * size) throw FacePointsRefusal{kFpParameters};
    }
  nurbs->Transform(location.Transformation());  // world coordinates, parametrization kept
  for (std::size_t k = 0; k < count; ++k) {
    const double* m = moves + 5 * k;
    const int i = static_cast<int>(m[0]), j = static_cast<int>(m[1]);
    if (m[0] != i || m[1] != j || i < 0 || j < 0 || i >= nurbs->NbUPoles() ||
        j >= nurbs->NbVPoles())
      throw FacePointsRefusal{kFpIndex};
    nurbs->SetPole(i + 1, j + 1, nurbs->Pole(i + 1, j + 1).Translated(gp_Vec(m[2], m[3], m[4])));
  }
  BRep_Builder builder;
  TopoDS_Face out;
  builder.MakeFace(out, nurbs, Precision::Confusion());
  const TopoDS_Face forward = TopoDS::Face(face.Oriented(TopAbs_FORWARD));
  for (TopExp_Explorer w(forward, TopAbs_WIRE); w.More(); w.Next()) {
    BRepBuilderAPI_MakeWire wire;
    for (BRepTools_WireExplorer ex(TopoDS::Wire(w.Current()), forward); ex.More(); ex.Next()) {
      const TopoDS_Edge& edge = ex.Current();
      if (BRep_Tool::IsClosed(edge, forward)) throw FacePointsRefusal{kFpTrim};
      double first, last;
      const Handle(Geom2d_Curve) trim = BRep_Tool::CurveOnSurface(edge, forward, first, last);
      if (trim.IsNull()) throw FacePointsRefusal{kFpTrim};
      BRepBuilderAPI_MakeEdge rebuilt(trim, nurbs, first, last);
      if (!rebuilt.IsDone()) throw FacePointsRefusal{kFpTrim};
      TopoDS_Edge e = rebuilt.Edge();
      e.Orientation(edge.Orientation());
      wire.Add(e);
      if (!wire.IsDone()) throw FacePointsRefusal{kFpTrim};
    }
    // WireExplorer gives each edge oriented as the face uses it: the new wire is FORWARD.
    builder.Add(out, wire.Wire());
  }
  if (!BRepLib::BuildCurves3d(out, 1.0e-7)) throw FacePointsRefusal{kFpInvalid};
  if (!BRepCheck_Analyzer(out, true).IsValid()) throw FacePointsRefusal{kFpInvalid};
  out.Orientation(face.Orientation());
  if (source.ShapeType() == TopAbs_FACE) return out;
  TopoDS_Shell shell;
  builder.MakeShell(shell);
  builder.Add(shell, out);
  return shell;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_face_points(
    const std::uint8_t* input, std::size_t length, const double* moves, std::size_t count,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required,
    std::int32_t* reason) noexcept {
  if (input == nullptr || length == 0 || moves == nullptr || required == nullptr ||
      reason == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  try {
    const TopoDS_Shape out = face_points_candidate(deserialize_shape(input, length), moves, count);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const FacePointsRefusal& refusal) {
    *reason = refusal.reason;
    return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support: a 10 x 10 plane face on z = 0 with a circular hole (centre (5, 5), radius 2).
extern "C" std::int32_t narwhal_occt_adapter_holed_plane_fixture(std::uint8_t* output,
                                                                std::size_t capacity,
                                                                std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  try {
    BRepBuilderAPI_MakePolygon square(gp_Pnt(0, 0, 0), gp_Pnt(10, 0, 0), gp_Pnt(10, 10, 0),
                                      gp_Pnt(0, 10, 0), true);
    BRepBuilderAPI_MakeFace face(gp_Pln(), square.Wire());
    const TopoDS_Edge circle =
        BRepBuilderAPI_MakeEdge(gp_Circ(gp_Ax2(gp_Pnt(5, 5, 0), gp_Dir(0, 0, 1)), 2.0)).Edge();
    face.Add(TopoDS::Wire(BRepBuilderAPI_MakeWire(circle).Wire().Reversed()));
    if (!face.IsDone() || !BRepCheck_Analyzer(face.Face()).IsValid()) return kKernelFailure;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(face.Face(), stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) { return kUnexpectedFailure; }
}

// Test support: the one face's trims as exact numbers. out[0] surface type (GeomAbs), out[1]
// wire count, out[2] valid, out[3] number of trims that are exact 2D circles, out[4..7] the
// first such circle's centre (u, v) and radius.
extern "C" std::int32_t narwhal_occt_adapter_face_trims(const std::uint8_t* input,
                                                       std::size_t length,
                                                       double* out) noexcept {
  if (input == nullptr || length == 0 || out == nullptr) return kInvalidArgument;
  try {
    TopTools_IndexedMapOfShape faces;
    TopExp::MapShapes(deserialize_shape(input, length), TopAbs_FACE, faces);
    if (faces.Extent() != 1) return kPolicyRefused;
    const TopoDS_Face face = TopoDS::Face(faces(1));
    std::fill(out, out + 7, 0.0);
    out[0] = BRepAdaptor_Surface(face).GetType();
    for (TopExp_Explorer w(face, TopAbs_WIRE); w.More(); w.Next()) out[1] += 1.0;
    out[2] = BRepCheck_Analyzer(face, true).IsValid() ? 1.0 : 0.0;
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
      double f, l;
      Handle(Geom2d_Curve) c = BRep_Tool::CurveOnSurface(TopoDS::Edge(e.Current()), face, f, l);
      if (auto t = Handle(Geom2d_TrimmedCurve)::DownCast(c)) c = t->BasisCurve();
      if (auto circle = Handle(Geom2d_Circle)::DownCast(c)) {
        if (out[3] == 0.0) {
          out[4] = circle->Location().X();
          out[5] = circle->Location().Y();
          out[6] = circle->Radius();
        }
        out[3] += 1.0;
      }
    }
    return 0;
  } catch (...) { return kMalformedBrep; }
}
