// Document masters (native host): whole-shape rigid/similarity transform and the
// .narwhal schema-1 shape summary. Mirrors narwhal3d/kernel/occt_backend.py `transform`
// (similarity path), `face_types`, `tight_bbox`, `is_airtight` and
// `document_schema1_volume` so a natively written summary equals the app's.
// No Cap/Join exact budget here: the app measures and moves masters of any size up to its
// 256 MiB member limit (MEASURED: an owner document's master exceeds that budget). As every
// BinTools read here, untrusted input belongs behind the caller's process supervisor.
#include <Standard_Version.hxx>
#include <BRepCheck_Shell.hxx>
#include <BRepTools_WireExplorer.hxx>
#include <Geom2dConvert.hxx>
#include <GeomConvert.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <cstdio>
#include <BRepMesh_IncrementalMesh.hxx>
#include <IMeshTools_Parameters.hxx>
#include <Poly_Triangulation.hxx>
#include <Geom_SurfaceOfRevolution.hxx>
#include <TColStd_Array2OfReal.hxx>
#include <TopoDS_Compound.hxx>
#include <cstring>
#include <memory>
#include <map>
#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepBuilderAPI_MakeWire.hxx>
#include <BRepBuilderAPI_MakeVertex.hxx>
#include <ShapeFix_Edge.hxx>
#include <BSplCLib.hxx>
#include <BRepLib.hxx>
#include <TopoDS_Solid.hxx>
namespace {
// occt_backend.is_airtight: valid, exactly one solid, and every shell closed (the
// Closed() flag, else BRepCheck_Shell).
bool schema1_airtight(const TopoDS_Shape& shape) {
  if (!BRepCheck_Analyzer(shape).IsValid()) return false;
  int solids = 0;
  for (TopExp_Explorer e(shape, TopAbs_SOLID); e.More(); e.Next()) ++solids;
  if (solids != 1) return false;
  for (TopExp_Explorer e(shape, TopAbs_SHELL); e.More(); e.Next()) {
    const TopoDS_Shell shell = TopoDS::Shell(e.Current());
    if (!shell.Closed() && BRepCheck_Shell(shell).Closed() != BRepCheck_NoError) return false;
  }
  return true;
}
bool elementary(GeomAbs_SurfaceType t) {
  return t == GeomAbs_Plane || t == GeomAbs_Cylinder || t == GeomAbs_Cone || t == GeomAbs_Sphere ||
         t == GeomAbs_Torus;
}
// AddOptimal is tight only on elementary geometry: a planar face bounded by B-spline edges
// (an openNURBS box read as exact planes) comes out about 1e-7 wide of its true extents.
bool edges_elementary(const TopoDS_Shape& shape) {
  for (TopExp_Explorer e(shape, TopAbs_EDGE); e.More(); e.Next()) {
    const TopoDS_Edge& edge = TopoDS::Edge(e.Current());
    if (BRep_Tool::Degenerated(edge) || !BRep_Tool::IsGeometric(edge)) continue;
    const GeomAbs_CurveType t = BRepAdaptor_Curve(edge).GetType();
    if (t != GeomAbs_Line && t != GeomAbs_Circle && t != GeomAbs_Ellipse) return false;
  }
  return true;
}
}  // namespace

extern "C" const char* narwhal_occt_adapter_kernel_version() noexcept {
  return OCC_VERSION_COMPLETE;
}

// Metadata and edits share the same exact decoder. Operation 0 encodes without
// modifying the shape; 1 reverses, 2 composes, 3 replaces location, 4 inspects.
extern "C" std::int32_t narwhal_occt_adapter_shape_value(
    const std::uint8_t* data, std::size_t length, std::uint32_t operation,
    std::uint32_t format, std::uint32_t triangles, const double* matrix,
    double* metadata, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    if (format > BinTools_FormatVersion_CURRENT || operation > 4 || triangles > 1)
      return kInvalidArgument;
    auto shape = deserialize_shape(data, length);
    if (operation == 1) shape.Reverse();
    if (operation == 2 || operation == 3) {
      gp_Trsf transform;
      transform.SetValues(matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5],
                          matrix[6], matrix[7], matrix[8], matrix[9], matrix[10], matrix[11]);
      for (int i = 0; i < 12; ++i)
        if (std::abs(transform.Value(i / 4 + 1, i % 4 + 1) - matrix[i]) > 1e-12)
          return kPolicyRefused;
      if (transform.IsNegative() || std::abs(transform.ScaleFactor() - 1.) > 1e-12)
        return kPolicyRefused;
      const TopLoc_Location location(transform);
      if (operation == 2) shape.Move(location);
      else shape.Location(location);
    }
    metadata[0] = shape.ShapeType();
    metadata[1] = shape.Orientation();
    const auto placement = shape.Location().Transformation();
    for (int i = 0; i < 12; ++i) metadata[i + 2] = placement.Value(i / 4 + 1, i % 4 + 1);
    if (operation == 4) {
      // Validate the original representation without changing its historical bytes.
      *required = 0;
      return kOk;
    }
    const auto version = format == 0 ? BinTools_FormatVersion_CURRENT
                                     : static_cast<BinTools_FormatVersion>(format);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    if (format == 0 && triangles == 1) BinTools::Write(shape, stream);
    else BinTools::Write(shape, stream, triangles != 0, false, version);
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Match the legacy BinTools decode followed by triangle-free document encoding.
extern "C" std::int32_t narwhal_occt_adapter_reencode_document_master(
    const std::uint8_t* data, std::size_t length, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  try {
    if (format < 1 || format > BinTools_FormatVersion_CURRENT) return kInvalidArgument;
    const auto shape = deserialize_shape(data, length);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

namespace {

// The schema-1 tight bounds (the summary's [15..21)): BRepBndLib::AddOptimal without
// triangulation, then, unless every face and edge is elementary, occt_backend._exact_bounds'
// far-plane distances. Shared by the summary and the bounds-only call so the two can never differ.
void schema1_bounds(const TopoDS_Shape& shape, bool all_elementary, double* lo_out, double* hi_out) {
    Bnd_Box box;
    box.SetGap(0.0);
    BRepBndLib::AddOptimal(shape, box, false, false);
    const gp_Pnt a = box.CornerMin(), b = box.CornerMax();
    double lo[3] = {a.X(), a.Y(), a.Z()}, hi[3] = {b.X(), b.Y(), b.Z()};
    if (!all_elementary || !edges_elementary(shape)) {
      // occt_backend._exact_bounds (serial): distance to a far plane on each side.
      double span = 0.0;
      for (int ax = 0; ax < 3; ++ax) span = std::max(span, hi[ax] - lo[ax]);
      span += 1.0;
      const double mid[3] = {(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0};
      double out_lo[3] = {lo[0], lo[1], lo[2]}, out_hi[3] = {hi[0], hi[1], hi[2]};
      for (int ax = 0; ax < 3; ++ax) {
        for (const double sign : {-1.0, 1.0}) {
          const double base = (sign < 0 ? lo : hi)[ax] + sign * span;
          double origin[3] = {mid[0], mid[1], mid[2]};
          origin[ax] = base;
          double normal[3] = {0.0, 0.0, 0.0};
          normal[ax] = 1.0;
          const TopoDS_Face face = BRepBuilderAPI_MakeFace(
              gp_Pln(gp_Pnt(origin[0], origin[1], origin[2]), gp_Dir(normal[0], normal[1], normal[2])),
              -4 * span, 4 * span, -4 * span, 4 * span).Face();
          BRepExtrema_DistShapeShape ext(shape, face);
          if (!ext.IsDone()) ext.Perform();
          if (!ext.IsDone()) continue;
          if (sign < 0) out_lo[ax] = base + ext.Value();
          else out_hi[ax] = base - ext.Value();
        }
      }
      for (int ax = 0; ax < 3; ++ax) { lo[ax] = out_lo[ax]; hi[ax] = out_hi[ax]; }
    }
    for (int ax = 0; ax < 3; ++ax) { lo_out[ax] = lo[ax]; hi_out[ax] = hi[ax]; }
}

}  // namespace

// output (struct-free, 24 doubles): [0] shape_enum, [1] valid, [2] airtight, [3..15) face
// counts by GeomAbs_SurfaceType value 0..11, [15..21) bounds, [21] volume (NaN unless
// airtight), [22] face count, [23] reserved.
extern "C" std::int32_t narwhal_occt_adapter_shape_summary(
    const std::uint8_t* input, std::size_t length, double* output) noexcept {
  if (input == nullptr || length == 0 || output == nullptr) return kInvalidArgument;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    for (int i = 0; i < 24; ++i) output[i] = 0.0;
    output[0] = static_cast<double>(shape.ShapeType());
    output[1] = BRepCheck_Analyzer(shape).IsValid() ? 1.0 : 0.0;
    output[2] = schema1_airtight(shape) ? 1.0 : 0.0;
    bool all_elementary = true;
    int faces = 0;
    for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
      const GeomAbs_SurfaceType t = BRepAdaptor_Surface(TopoDS::Face(e.Current())).GetType();
      const int index = static_cast<int>(t);
      if (index < 0 || index > 11) return kPolicyRefused;
      output[3 + index] += 1.0;
      all_elementary = all_elementary && elementary(t);
      ++faces;
    }
    output[22] = faces;
    double lo[3], hi[3];
    schema1_bounds(shape, all_elementary, lo, hi);
    for (int ax = 0; ax < 3; ++ax) { output[15 + ax] = lo[ax]; output[18 + ax] = hi[ax]; }
    output[21] = std::numeric_limits<double>::quiet_NaN();
    if (output[2] != 0.0) {
      GProp_GProps properties;
      BRepGProp::VolumeProperties(shape, properties, 1e-13);   // document_schema1_volume
      output[21] = properties.Mass();
    }
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Bounds only (OURS, for placement): output (8 doubles) [0] valid (BRepCheck_Analyzer, as the
// summary's [1]), [1..7) the summary's tight bounds (lo, hi) -- bit-identical to
// narwhal_occt_adapter_shape_summary's [15..21) -- [7] the highest GeomAbs face type index
// (-1 without faces), so a caller refuses exactly the faces it would refuse to summarize;
// without airtightness or volume.
extern "C" std::int32_t narwhal_occt_adapter_shape_bounds(
    const std::uint8_t* input, std::size_t length, double* output) noexcept {
  if (input == nullptr || length == 0 || output == nullptr) return kInvalidArgument;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    for (int i = 0; i < 8; ++i) output[i] = 0.0;
    output[7] = -1.0;
    output[0] = BRepCheck_Analyzer(shape).IsValid() ? 1.0 : 0.0;
    bool all_elementary = true;
    for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
      const GeomAbs_SurfaceType t = BRepAdaptor_Surface(TopoDS::Face(e.Current())).GetType();
      const int index = static_cast<int>(t);
      if (index < 0 || index > 11) return kPolicyRefused;
      output[7] = std::max(output[7], static_cast<double>(index));
      all_elementary = all_elementary && elementary(t);
    }
    schema1_bounds(shape, all_elementary, output + 1, output + 4);
    return kOk;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// occt_backend.transform: a similarity through gp_Trsf + BRepBuilderAPI_Transform; any other
// affine map (non-uniform scale, shear) through gp_GTrsf + BRepBuilderAPI_GTransform on a
// copy without display polygons, which converts the faces to EXACT B-splines (a scaled
// cylinder becomes one elliptic B-spline face, never strips), then the app's face
// recognition at 1e-9 (a scaled box stays {PLANE: 6}). `similarity` is decided by the
// caller (occt_backend.is_similarity). BinTools written without triangles at `format`.
extern "C" std::int32_t narwhal_occt_adapter_transform_shape(
    const std::uint8_t* input, std::size_t length, const double* m, std::uint32_t similarity,
    std::uint32_t format, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || m == nullptr || required == nullptr || similarity > 1 ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    TopoDS_Shape out;
    if (similarity == 1) {
      gp_Trsf trsf;
      trsf.SetValues(m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9], m[10], m[11]);
      BRepBuilderAPI_Transform builder(shape, trsf, true);
      builder.Build();
      if (!builder.IsDone()) return kKernelFailure;
      out = builder.Shape();
    } else {
      gp_GTrsf g;
      g.SetVectorialPart(gp_Mat(m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]));
      g.SetTranslationPart(gp_XYZ(m[3], m[7], m[11]));
      const TopoDS_Shape clean = BRepBuilderAPI_Copy(shape, true, false).Shape();
      BRepBuilderAPI_GTransform builder(clean, g, true);
      builder.Build();
      if (!builder.IsDone()) return kKernelFailure;
      out = replay_recognise_faces(builder.Shape(), 1e-9);
      if (out.IsNull() || !BRepCheck_Analyzer(out).IsValid()) return kKernelFailure;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// openNURBS faces -> OCCT, exactly (native host: signed volume and orientation of trimmed
// breps). Input "NHF1" (little-endian), written by native/host_document from ON_Brep:
//   u32 faces; per face: u8 reversed, u8 kind (1 NURBS surface, 2 revolution, 3 plane), surface,
//   u32 loops; per loop: u32 trims; per trim: u8 singular, 2-D curve.
//   NURBS surface: u8 rational, u32 order_u, order_v, count_u, count_v, count_u*count_v*4
//     doubles (x, y, z, w; Euclidean, u-major), knots_u, knots_v (openNURBS layout:
//     count + order - 2 values, the end knots implied).
//   revolution: axis point (3), axis direction (3), 3-D profile curve. OCCT's parameters
//     are (angle, profile parameter); the host maps the trims into them exactly.
//   plane: origin O (3), a (3), b (3): the exact affine surface P(u, v) = O + u a + v b in
//     the trims' own parameters. Built as a Geom_Plane; the trims are mapped onto its
//     orthonormal (x, y) by the exact linear map (u, v) -> (u a + v b) . (X, Y).
//   A kind-1 surface of degree (1, 1) with 2 x 2 equal-weight control points whose twist
//     P00 - P10 - P01 + P11 is zero within 1e-12 of its size IS such an affine plane and
//     is read as one (OURS: the tolerance). Nothing curved is ever converted.
//   curve: u8 rational, u32 order, u32 count, count*(dim+1) doubles (Euclidean + w), knots.
// Each face is its surface bounded by wires built from the trim pcurves (the 3-D edges are
// not needed by the surface integrals); the result is a compound of faces in BinTools.
// Nothing is approximated: an inconsistent input is refused (kMalformedBrep).
namespace {
struct NhfReader {
  const std::uint8_t* p; std::size_t n, at = 0;
  void need(std::size_t k) { if (k > n - at) throw std::invalid_argument("NHF1 truncated"); }
  std::uint8_t u8() { need(1); return p[at++]; }
  std::uint32_t u32() { need(4); std::uint32_t v; std::memcpy(&v, p + at, 4); at += 4; return v; }
  double f64() {
    need(8); double v; std::memcpy(&v, p + at, 8); at += 8;
    if (!std::isfinite(v)) throw std::invalid_argument("NHF1 non-finite value");
    return v;
  }
  std::uint32_t count(std::uint32_t limit) {
    const std::uint32_t v = u32();
    if (v > limit) throw std::invalid_argument("NHF1 count exceeds its limit");
    return v;
  }
};
// openNURBS knots (count + order - 2) -> OCCT distinct knots + multiplicities.
void nhf_knots(NhfReader& r, int order, int count, TColStd_Array1OfReal*& knots,
               TColStd_Array1OfInteger*& mults) {
  std::vector<double> k(static_cast<std::size_t>(order + count - 2));
  for (double& v : k) v = r.f64();
  std::vector<double> distinct; std::vector<int> mult;
  for (std::size_t i = 0; i < k.size(); ++i) {
    if (i > 0 && k[i] < k[i - 1]) throw std::invalid_argument("NHF1 knots decrease");
    if (!distinct.empty() && k[i] == distinct.back()) ++mult.back();
    else { distinct.push_back(k[i]); mult.push_back(1); }
  }
  if (distinct.size() < 2) throw std::invalid_argument("NHF1 degenerate knots");
  ++mult.front(); ++mult.back();
  knots = new TColStd_Array1OfReal(1, static_cast<int>(distinct.size()));
  mults = new TColStd_Array1OfInteger(1, static_cast<int>(distinct.size()));
  for (std::size_t i = 0; i < distinct.size(); ++i) {
    knots->SetValue(static_cast<int>(i + 1), distinct[i]);
    mults->SetValue(static_cast<int>(i + 1), mult[i]);
  }
}
template <int Dim> Handle(Standard_Transient) nhf_curve(NhfReader& r) {
  const bool rational = r.u8() != 0;
  const int order = static_cast<int>(r.count(64)), count = static_cast<int>(r.count(100000));
  if (order < 2 || count < order) throw std::invalid_argument("NHF1 curve order/count");
  std::vector<double> c(static_cast<std::size_t>(count) * (Dim + 1));
  for (double& v : c) v = r.f64();
  TColStd_Array1OfReal* knots = nullptr; TColStd_Array1OfInteger* mults = nullptr;
  nhf_knots(r, order, count, knots, mults);
  std::unique_ptr<TColStd_Array1OfReal> k(knots); std::unique_ptr<TColStd_Array1OfInteger> m(mults);
  TColStd_Array1OfReal w(1, count);
  for (int i = 0; i < count; ++i) {
    w.SetValue(i + 1, c[i * (Dim + 1) + Dim]);
    if (!(w(i + 1) > 0.0)) throw std::invalid_argument("NHF1 weight not positive");
  }
  if constexpr (Dim == 2) {
    TColgp_Array1OfPnt2d poles(1, count);
    for (int i = 0; i < count; ++i) poles.SetValue(i + 1, gp_Pnt2d(c[i * 3], c[i * 3 + 1]));
    if (rational) return new Geom2d_BSplineCurve(poles, w, *k, *m, order - 1);
    return new Geom2d_BSplineCurve(poles, *k, *m, order - 1);
  } else {
    TColgp_Array1OfPnt poles(1, count);
    for (int i = 0; i < count; ++i) poles.SetValue(i + 1, gp_Pnt(c[i * 4], c[i * 4 + 1], c[i * 4 + 2]));
    if (rational) return new Geom_BSplineCurve(poles, w, *k, *m, order - 1);
    return new Geom_BSplineCurve(poles, *k, *m, order - 1);
  }
}
Handle(Geom_Surface) nhf_surface_of(NhfReader& r, std::uint8_t kind);
// A face's surface and the exact linear map of its trims' (u, v) into the surface's own
// parameters (identity except for a plane): (x, y) = (m[0] u + m[1] v, m[2] u + m[3] v).
struct NhfSurface {
  Handle(Geom_Surface) surface;
  bool mapped = false;
  double m[4] = {1.0, 0.0, 0.0, 1.0};
  Handle(Geom2d_BSplineCurve) trim(const Handle(Geom2d_BSplineCurve)& pc) const {
    if (!mapped) return pc;
    Handle(Geom2d_BSplineCurve) c = Handle(Geom2d_BSplineCurve)::DownCast(pc->Copy());
    for (int i = 1; i <= c->NbPoles(); ++i) {
      const gp_Pnt2d p = c->Pole(i);  // Euclidean poles: a linear map is exact for rationals
      c->SetPole(i, gp_Pnt2d(m[0] * p.X() + m[1] * p.Y(), m[2] * p.X() + m[3] * p.Y()));
    }
    return c;
  }
};
NhfSurface nhf_plane(const gp_XYZ& o, const gp_XYZ& a, const gp_XYZ& b) {
  const gp_XYZ n = a.Crossed(b);
  if (!(a.Modulus() > 0.0) || !(n.Modulus() > 1e-12 * a.Modulus() * b.Modulus()))
    throw std::invalid_argument("NHF1 degenerate plane");
  const gp_Dir x(a), z(n);
  const gp_Ax3 frame(gp_Pnt(o), z, x);
  const gp_XYZ y = frame.YDirection().XYZ();
  NhfSurface s;
  s.surface = new Geom_Plane(frame);
  s.mapped = true;
  s.m[0] = a.Dot(x.XYZ()); s.m[1] = b.Dot(x.XYZ());
  s.m[2] = a.Dot(y);       s.m[3] = b.Dot(y);
  return s;
}
NhfSurface nhf_surface(NhfReader& r, std::uint8_t kind) {
  if (kind == 3) {
    double v[9];
    for (double& x : v) x = r.f64();
    return nhf_plane(gp_XYZ(v[0], v[1], v[2]), gp_XYZ(v[3], v[4], v[5]), gp_XYZ(v[6], v[7], v[8]));
  }
  NhfSurface out;
  out.surface = nhf_surface_of(r, kind);
  // an exactly planar bilinear patch is its affine plane (see the format note above)
  const Handle(Geom_BSplineSurface) bs = Handle(Geom_BSplineSurface)::DownCast(out.surface);
  if (!bs.IsNull() && bs->UDegree() == 1 && bs->VDegree() == 1 && bs->NbUPoles() == 2 &&
      bs->NbVPoles() == 2) {
    bool equal = true;
    for (int i = 1; i <= 2; ++i)
      for (int j = 1; j <= 2; ++j) equal = equal && bs->Weight(i, j) == bs->Weight(1, 1);
    const gp_XYZ p00 = bs->Pole(1, 1).XYZ(), p10 = bs->Pole(2, 1).XYZ();
    const gp_XYZ p01 = bs->Pole(1, 2).XYZ(), p11 = bs->Pole(2, 2).XYZ();
    const gp_XYZ eu = p10 - p00, ev = p01 - p00;
    const double size = std::max(eu.Modulus(), ev.Modulus());
    if (equal && size > 0.0 && (p11 - p10 - p01 + p00).Modulus() <= 1e-12 * size) {
      const double u0 = bs->UKnot(1), u1 = bs->UKnot(2), v0 = bs->VKnot(1), v1 = bs->VKnot(2);
      const gp_XYZ a = eu / (u1 - u0), b = ev / (v1 - v0);
      return nhf_plane(p00 - a * u0 - b * v0, a, b);
    }
  }
  return out;
}
Handle(Geom_Surface) nhf_surface_of(NhfReader& r, std::uint8_t kind) {
  if (kind == 2) {
    // one read per statement: argument evaluation order is unspecified
    const double ox = r.f64(), oy = r.f64(), oz = r.f64();
    const double dx = r.f64(), dy = r.f64(), dz = r.f64();
    gp_Pnt o(ox, oy, oz);
    gp_Vec d(dx, dy, dz);
    if (d.Magnitude() == 0.0) throw std::invalid_argument("NHF1 revolution axis");
    Handle(Geom_Curve) profile = Handle(Geom_Curve)::DownCast(nhf_curve<3>(r));
    return new Geom_SurfaceOfRevolution(profile, gp_Ax1(o, gp_Dir(d)));
  }
  if (kind != 1) throw std::invalid_argument("NHF1 surface kind");
  const bool rational = r.u8() != 0;
  const int ou = static_cast<int>(r.count(64)), ov = static_cast<int>(r.count(64));
  const int nu = static_cast<int>(r.count(10000)), nv = static_cast<int>(r.count(10000));
  if (ou < 2 || ov < 2 || nu < ou || nv < ov || static_cast<std::size_t>(nu) * nv > 1000000)
    throw std::invalid_argument("NHF1 surface order/count");
  TColgp_Array2OfPnt poles(1, nu, 1, nv);
  TColStd_Array2OfReal w(1, nu, 1, nv);
  for (int i = 1; i <= nu; ++i)
    for (int j = 1; j <= nv; ++j) {
      const double x = r.f64(), y = r.f64(), z = r.f64(), wt = r.f64();
      if (!(wt > 0.0)) throw std::invalid_argument("NHF1 weight not positive");
      poles.SetValue(i, j, gp_Pnt(x, y, z)); w.SetValue(i, j, wt);
    }
  TColStd_Array1OfReal *ku = nullptr, *kv = nullptr; TColStd_Array1OfInteger *mu = nullptr, *mv = nullptr;
  nhf_knots(r, ou, nu, ku, mu);
  std::unique_ptr<TColStd_Array1OfReal> a(ku); std::unique_ptr<TColStd_Array1OfInteger> b(mu);
  nhf_knots(r, ov, nv, kv, mv);
  std::unique_ptr<TColStd_Array1OfReal> c(kv); std::unique_ptr<TColStd_Array1OfInteger> d(mv);
  if (rational) return new Geom_BSplineSurface(poles, w, *ku, *kv, *mu, *mv, ou - 1, ov - 1);
  return new Geom_BSplineSurface(poles, *ku, *kv, *mu, *mv, ou - 1, ov - 1);
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_faces_from_nurbs(
    const std::uint8_t* input, std::size_t length, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length < 8 || required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    if (std::memcmp(input, "NHF1", 4) != 0) return kMalformedBrep;
    NhfReader r{input, length, 4};
    BRep_Builder builder;
    TopoDS_Compound compound;
    builder.MakeCompound(compound);
    const std::uint32_t faces = r.count(100000);
    const double tol = Precision::Confusion();
    for (std::uint32_t fi = 0; fi < faces; ++fi) {
      const bool reversed = r.u8() != 0;
      const std::uint8_t kind = r.u8();
      const NhfSurface read = nhf_surface(r, kind);
      const Handle(Geom_Surface) surface = read.surface;
      TopoDS_Face face;
      builder.MakeFace(face, surface, tol);
      const std::uint32_t loops = r.count(100000);
      for (std::uint32_t li = 0; li < loops; ++li) {
        TopoDS_Wire wire;
        builder.MakeWire(wire);
        const std::uint32_t trims = r.count(100000);
        for (std::uint32_t ti = 0; ti < trims; ++ti) {
          const bool singular = r.u8() != 0;
          Handle(Geom2d_BSplineCurve) pc = read.trim(Handle(Geom2d_BSplineCurve)::DownCast(nhf_curve<2>(r)));
          const double t0 = pc->FirstParameter(), t1 = pc->LastParameter();
          TopoDS_Edge edge;
          builder.MakeEdge(edge);
          builder.UpdateEdge(edge, pc, face, tol);
          builder.Range(edge, face, t0, t1);
          if (singular) builder.Degenerated(edge, true);
          TopoDS_Vertex v0, v1;
          const gp_Pnt2d a = pc->Value(t0), z = pc->Value(t1);
          builder.MakeVertex(v0, surface->Value(a.X(), a.Y()), tol);
          builder.MakeVertex(v1, surface->Value(z.X(), z.Y()), tol);
          builder.Add(edge, v0.Oriented(TopAbs_FORWARD));
          builder.Add(edge, v1.Oriented(TopAbs_REVERSED));
          builder.Add(wire, edge);
        }
        builder.Add(face, wire);
      }
      if (reversed) face.Reverse();
      builder.Add(compound, face);
    }
    if (r.at != r.n) return kMalformedBrep;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(compound, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// An openNURBS brep with its topology ("NHF2", written by native/host_document) built
// EXACTLY as one OCCT shape for export. Layout: "NHF2"; u32 vertex count, xyz each; u32 edge
// count, each u32 v0, u32 v1, its exact 3-D NURBS curve (NHF1 curve layout) and f64 t0, t1;
// then the NHF1 face list where every trim, after its singular byte, carries i32 edge
// (-1: singular, then u32 vertex) and u8 reversed-against-the-edge. Faces share their
// edges (the brep's own 3-D edge curves, never fitted); a seam edge carries both pcurves.
// OURS (our rule, not measured): each pcurve's knots are mapped affinely onto its edge's range, then made same-parameter
// within `tolerance` (BRepLib; ShapeFix_Edge when BRepLib's approximation throws). Only
// pcurves may be refitted: an edge whose exact 3-D curve did not survive is refused, and
// surfaces are never touched. A closed shell becomes a solid with outward
// faces. Anything BRepCheck rejects is refused (kPolicyRefused), never repaired.
extern "C" std::int32_t narwhal_occt_adapter_brep_from_nhf2(
    const std::uint8_t* input, std::size_t length, double tolerance, std::uint32_t format,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length < 12 || required == nullptr || (capacity != 0 && output == nullptr) ||
      !(tolerance > 0.0) || !std::isfinite(tolerance))
    return kInvalidArgument;
  *required = 0;
  try {
    if (std::memcmp(input, "NHF2", 4) != 0) return kMalformedBrep;
    NhfReader r{input, length, 4};
    BRep_Builder builder;
    const double tol = Precision::Confusion();
    std::vector<TopoDS_Vertex> vertices(r.count(1000000));
    for (auto& v : vertices) {
      const double x = r.f64(), y = r.f64(), z = r.f64();
      builder.MakeVertex(v, gp_Pnt(x, y, z), tolerance);
    }
    std::vector<TopoDS_Edge> edges(r.count(1000000));
    std::vector<std::pair<double, double>> ranges(edges.size());
    for (std::size_t ei = 0; ei < edges.size(); ++ei) {
      TopoDS_Edge& e = edges[ei];
      const std::uint32_t a = r.u32(), b = r.u32();
      if (a >= vertices.size() || b >= vertices.size()) throw std::invalid_argument("NHF2 edge vertex");
      Handle(Geom_Curve) c = Handle(Geom_Curve)::DownCast(nhf_curve<3>(r));
      const double t0 = r.f64(), t1 = r.f64();
      if (!(t0 < t1)) throw std::invalid_argument("NHF2 edge domain");
      builder.MakeEdge(e, c, tolerance);
      builder.Range(e, t0, t1);
      ranges[ei] = {t0, t1};
      builder.Add(e, vertices[a].Oriented(TopAbs_FORWARD));
      builder.Add(e, vertices[b].Oriented(TopAbs_REVERSED));
    }
    TopoDS_Shell shell;
    builder.MakeShell(shell);
    const std::uint32_t faces = r.count(100000);
    if (faces == 0) throw std::invalid_argument("NHF2 no faces");
    struct Trim { std::int32_t edge; bool rev; Handle(Geom2d_BSplineCurve) pc; std::uint32_t vertex; };
    for (std::uint32_t fi = 0; fi < faces; ++fi) {
      const bool reversed = r.u8() != 0;
      const NhfSurface read = nhf_surface(r, r.u8());
      const Handle(Geom_Surface) surface = read.surface;
      TopoDS_Face face;
      builder.MakeFace(face, surface, tol);
      std::vector<std::vector<Trim>> loops(r.count(100000));
      std::map<std::int32_t, int> uses;
      for (auto& loop : loops) {
        loop.resize(r.count(100000));
        for (auto& t : loop) {
          r.u8();  // singular flag (the edge index below says it too)
          t.edge = static_cast<std::int32_t>(r.u32());
          t.vertex = 0;
          if (t.edge < 0) t.vertex = r.u32();
          else if (static_cast<std::size_t>(t.edge) >= edges.size()) throw std::invalid_argument("NHF2 trim edge");
          t.rev = r.u8() != 0;
          t.pc = read.trim(Handle(Geom2d_BSplineCurve)::DownCast(nhf_curve<2>(r)));
          if (t.edge >= 0) ++uses[t.edge];
        }
      }
      // pcurves follow their edge's direction: a trim reversed against its edge is reversed
      for (auto& loop : loops)
        for (auto& t : loop)
          if (t.rev) { t.pc = Handle(Geom2d_BSplineCurve)::DownCast(t.pc->Reversed()); }
      // the pcurve's knots mapped affinely onto its edge's range (same locus, same shape;
      // BRepLib::SameParameter below then verifies or corrects the parameter match)
      for (auto& loop : loops)
        for (auto& t : loop) {
          if (t.edge < 0) continue;
          const auto [t0, t1] = ranges[static_cast<std::size_t>(t.edge)];
          if (t.pc->FirstParameter() == t0 && t.pc->LastParameter() == t1) continue;
          TColStd_Array1OfReal knots(1, t.pc->NbKnots());
          t.pc->Knots(knots);
          BSplCLib::Reparametrize(t0, t1, knots);
          knots(knots.Lower()) = t0;  // exact ends: Reparametrize rounds
          knots(knots.Upper()) = t1;
          t.pc = Handle(Geom2d_BSplineCurve)::DownCast(t.pc->Copy());
          t.pc->SetKnots(knots);
        }
      std::map<std::int32_t, bool> seam_done;
      for (auto& loop : loops) {
        TopoDS_Wire wire;
        builder.MakeWire(wire);
        for (auto& t : loop) {
          if (t.edge < 0) {
            if (t.vertex >= vertices.size()) throw std::invalid_argument("NHF2 singular vertex");
            TopoDS_Edge d;
            builder.MakeEdge(d);
            builder.UpdateEdge(d, t.pc, face, tol);
            builder.Range(d, face, t.pc->FirstParameter(), t.pc->LastParameter());
            builder.Degenerated(d, true);
            builder.Add(d, vertices[t.vertex].Oriented(TopAbs_FORWARD));
            builder.Add(d, vertices[t.vertex].Oriented(TopAbs_REVERSED));
            builder.Add(wire, t.rev ? d.Reversed() : d);
            continue;
          }
          TopoDS_Edge& e = edges[static_cast<std::size_t>(t.edge)];
          if (uses[t.edge] == 2) {
            if (!seam_done[t.edge]) {
              Handle(Geom2d_BSplineCurve) fwd, rev;
              for (auto& l2 : loops) for (auto& u : l2) if (u.edge == t.edge) (u.rev ? rev : fwd) = u.pc;
              if (fwd.IsNull() || rev.IsNull()) throw std::invalid_argument("NHF2 seam orientation");
              if (fwd->FirstParameter() != rev->FirstParameter() || fwd->LastParameter() != rev->LastParameter())
                throw std::invalid_argument("NHF2 seam pcurves on different domains");
              builder.UpdateEdge(e, fwd, rev, face, tol);
              builder.Range(e, face, fwd->FirstParameter(), fwd->LastParameter());
              seam_done[t.edge] = true;
            }
          } else if (uses[t.edge] == 1) {
            builder.UpdateEdge(e, t.pc, face, tol);
            builder.Range(e, face, t.pc->FirstParameter(), t.pc->LastParameter());
          } else throw std::invalid_argument("NHF2 edge used more than twice by one face");
          builder.SameRange(e, true);
          builder.SameParameter(e, false);
          builder.Add(wire, t.rev ? e.Reversed() : e);
        }
        builder.Add(face, wire);
      }
      if (reversed) face.Reverse();
      builder.Add(shell, face);
    }
    if (r.at != r.n) return kMalformedBrep;
    // same-parameter per edge: BRepLib first; when its approximation throws, ShapeFix's
    // edge-only same-parameter (it refits that edge's pcurves, never a surface or 3-D curve)
    for (TopExp_Explorer ex(shell, TopAbs_EDGE); ex.More(); ex.Next()) {
      const TopoDS_Edge& e = TopoDS::Edge(ex.Current());
      if (BRep_Tool::Degenerated(e) || BRep_Tool::SameParameter(e)) continue;
      Standard_Real c0, c1;
      const Handle(Geom_Curve) exact = BRep_Tool::Curve(e, c0, c1);
      try { BRepLib::SameParameter(e, tolerance); }
      catch (const Standard_Failure&) {
        ShapeFix_Edge fix;
        fix.FixSameParameter(e, tolerance);
      }
      Standard_Real d0, d1;
      if (BRep_Tool::Curve(e, d0, d1) != exact || !BRep_Tool::SameParameter(e))
        return kPolicyRefused;  // the exact 3-D edge curve must survive untouched
    }
    BRepLib::UpdateTolerances(shell);
    TopoDS_Shape result = shell;
    if (BRep_Tool::IsClosed(shell)) {
      shell.Closed(true);
      TopoDS_Solid solid;
      builder.MakeSolid(solid);
      builder.Add(solid, shell);
      GProp_GProps props;
      BRepGProp::VolumeProperties(solid, props);
      if (props.Mass() < 0.0) solid.Reverse();
      result = solid;
    }
    if (!BRepCheck_Analyzer(result, true).IsValid()) return kPolicyRefused;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(result, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// A curve or points ("NHC1", written by native/host_document) as exact OCCT topology for
// export: kind 1 -> one edge on the curve's exact NURBS form, in a wire; kind 2 -> one
// vertex, or a compound of vertices. Malformed input is kMalformedBrep.
extern "C" std::int32_t narwhal_occt_adapter_wire_from_nhc(
    const std::uint8_t* input, std::size_t length, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length < 5 || required == nullptr || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    if (std::memcmp(input, "NHC1", 4) != 0) return kMalformedBrep;
    NhfReader r{input, length, 4};
    TopoDS_Shape result;
    const std::uint8_t kind = r.u8();
    if (kind == 1) {
      Handle(Geom_Curve) c = Handle(Geom_Curve)::DownCast(nhf_curve<3>(r));
      const double t0 = r.f64(), t1 = r.f64();
      if (!(t0 < t1)) throw std::invalid_argument("NHC1 curve domain");
      BRepBuilderAPI_MakeEdge edge(c, t0, t1);
      if (!edge.IsDone()) return kKernelFailure;
      BRepBuilderAPI_MakeWire wire(edge.Edge());
      if (!wire.IsDone()) return kKernelFailure;
      result = wire.Wire();
    } else if (kind == 2) {
      const std::uint32_t n = r.count(10000000);
      if (n == 0) throw std::invalid_argument("NHC1 no points");
      BRep_Builder builder;
      TopoDS_Compound compound;
      builder.MakeCompound(compound);
      for (std::uint32_t i = 0; i < n; ++i) {
        const double x = r.f64(), y = r.f64(), z = r.f64();
        TopoDS_Vertex v = BRepBuilderAPI_MakeVertex(gp_Pnt(x, y, z)).Vertex();
        if (n == 1) result = v;
        else builder.Add(compound, v);
      }
      if (n > 1) result = compound;
    } else throw std::invalid_argument("NHC1 kind");
    if (r.at != r.n) return kMalformedBrep;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(result, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// The DISPLAY proxy mesh the app writes next to a master, by the frozen schema-1 document
// proxy codecs (occt_backend.document_proxy_tessellation / _document_proxy_mesh), which the
// app's Open re-meshes to validate a triangulated proxy (document_proxy.matches_master):
//   codec 1: BRepMesh_IncrementalMesh(shape, 0.02, relative false, 0.3, parallel);
//   codec 2: codec 1 after meshing every linear-extrusion face first with Deflection 0.02,
//            Angle 0.3, ControlSurfaceDeflection off, DeflectionInterior 1.0,
//            AngleInterior 1.0 (the viewport's extrusion policy, bridge._triangulated_proxy);
//   codecs 3/4: codecs 1/2 at deflection 0.08 (the app's one retry when none came out).
// Output: u32 vertices, u32 triangles, vertices*3 doubles, triangles*3 u32 (0-based, a
// REVERSED face's winding flipped, faces in TopExp order) -- occt_backend._tessellate.
// Display only: the master is untouched apart from its cached triangulation, which the
// copy below keeps off the caller's bytes.
extern "C" std::int32_t narwhal_occt_adapter_document_proxy_mesh(
    const std::uint8_t* input, std::size_t length, std::uint32_t codec, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || codec < 1 || codec > 4 ||
      (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    const double deflection = (codec == 3 || codec == 4) ? 0.08 : 0.02;
    BRepTools::Clean(shape);
    if (codec == 2 || codec == 4) {
      IMeshTools_Parameters params;
      params.Deflection = deflection;
      params.Angle = 0.3;
      params.InParallel = true;
      params.ControlSurfaceDeflection = false;
      params.DeflectionInterior = deflection * 50.0;
      params.AngleInterior = 1.0;
      for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
        const TopoDS_Face& face = TopoDS::Face(e.Current());
        if (BRepAdaptor_Surface(face).GetType() == GeomAbs_SurfaceOfExtrusion)
          BRepMesh_IncrementalMesh(face, params);
      }
    }
    BRepMesh_IncrementalMesh(shape, deflection, false, 0.3, true);
    std::vector<double> vertices;
    std::vector<std::uint32_t> triangles;
    for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
      const TopoDS_Face& face = TopoDS::Face(e.Current());
      TopLoc_Location loc;
      const Handle(Poly_Triangulation) tri = BRep_Tool::Triangulation(face, loc);
      if (tri.IsNull()) continue;
      const std::size_t base = vertices.size() / 3;
      const gp_Trsf trsf = loc.Transformation();
      for (int i = 1; i <= tri->NbNodes(); ++i) {
        gp_Pnt p = tri->Node(i);
        if (!loc.IsIdentity()) p.Transform(trsf);
        vertices.push_back(p.X()); vertices.push_back(p.Y()); vertices.push_back(p.Z());
      }
      const bool flipped = face.Orientation() == TopAbs_REVERSED;
      for (int i = 1; i <= tri->NbTriangles(); ++i) {
        int a, b, c;
        tri->Triangle(i).Get(a, b, c);
        if (flipped) std::swap(a, c);
        for (int k : {a, b, c}) triangles.push_back(static_cast<std::uint32_t>(base + k - 1));
      }
    }
    BRepTools::Clean(shape);
    if (triangles.empty()) return kKernelFailure;
    std::string out;
    const std::uint32_t nv = static_cast<std::uint32_t>(vertices.size() / 3);
    const std::uint32_t nt = static_cast<std::uint32_t>(triangles.size() / 3);
    out.append(reinterpret_cast<const char*>(&nv), 4);
    out.append(reinterpret_cast<const char*>(&nt), 4);
    out.append(reinterpret_cast<const char*>(vertices.data()), vertices.size() * 8);
    out.append(reinterpret_cast<const char*>(triangles.data()), triangles.size() * 4);
    return copy_serialized(out, output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// occt_backend.brep_description: the shape as the brep_writer "ONBREP 1" text, after the
// seam-safe exact NURBS conversion (_nurbs_convert = nurbs_convert_seam_safe). Numbers are
// printed with 17 significant digits, which parse to the same doubles as the app's
// repr(float). Topology is shared: an edge used by two faces is one openNURBS edge with
// two trims. A seam appears twice in its face's loop. A degenerated edge becomes a
// SINGULAR trim at its vertex. Faces are explored FORWARD, with REVERSED kept as m_bRev.
// A trim along a REVERSED edge has rev3d set and its pcurve reversed.
// brep_description: the one implementation is exact_conversion.inc (merged from both
// branches; identical ABI).
