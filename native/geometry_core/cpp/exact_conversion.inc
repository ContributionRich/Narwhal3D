// SPDX-License-Identifier: GPL-3.0-or-later
#include <BRepAlgoAPI_Common.hxx>
#include <BRepCheck_Shell.hxx>
#include <BRepBuilderAPI_Transform.hxx>
#include <BOPAlgo_PaveFiller.hxx>
#include <TopoDS_Iterator.hxx>
#include <BRepAdaptor_Curve2d.hxx>
#include <Geom2dAdaptor_Curve.hxx>
#include <Geom2dHatch_Hatcher.hxx>
#include <Geom2dHatch_Intersector.hxx>
#include <Geom2d_Line.hxx>
#include <Geom_SurfaceOfLinearExtrusion.hxx>
#include <HatchGen_Domain.hxx>
#include <TopoDS_Compound.hxx>
#include <BRepLib.hxx>
#include <GeomAPI_ProjectPointOnSurf.hxx>
#include <ShapeAnalysis_Surface.hxx>
#include <IntTools_FClass2d.hxx>
#include <HLRAlgo_Projector.hxx>
#include <HLRBRep_Algo.hxx>
#include <HLRBRep_HLRToShape.hxx>
#include <Geom2dConvert.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <array>
#include <cstring>
#include <list>
#include <memory>
#include <mutex>
#include <unordered_set>
#include <BRepBuilderAPI_NurbsConvert.hxx>
#include <BRepTools_NurbsConvertModification.hxx>
#include <Convert_ConeToBSplineSurface.hxx>
#include <Convert_CylinderToBSplineSurface.hxx>
#include <Convert_SphereToBSplineSurface.hxx>
#include <Convert_TorusToBSplineSurface.hxx>
#include <Geom_ConicalSurface.hxx>
#include <Geom_CylindricalSurface.hxx>
#include <Geom_SphericalSurface.hxx>
#include <Geom_ToroidalSurface.hxx>
namespace {
Handle(Geom_BSplineSurface) bounded_elementary_nurbs(const Convert_ElementarySurfaceToBSplineSurface& c) {
  return new Geom_BSplineSurface(c.Poles(),c.Weights(),c.UKnots(),c.VKnots(),
                                c.UMultiplicities(),c.VMultiplicities(),c.UDegree(),c.VDegree(),
                                c.IsUPeriodic(),c.IsVPeriodic());
}
class SeamSafeNurbsModification final : public BRepTools_NurbsConvertModification {
 public:
  bool NewSurface(const TopoDS_Face& face,Handle(Geom_Surface)& surface,TopLoc_Location& location,
                  double& tolerance,bool& reverse_wires,bool& reverse_face) override {
    const auto original=BRep_Tool::Surface(face,location);
    auto basis=original;
    while (!Handle(Geom_RectangularTrimmedSurface)::DownCast(basis).IsNull())
      basis=Handle(Geom_RectangularTrimmedSurface)::DownCast(basis)->BasisSurface();
    double u0,u1,v0,v1; BRepTools::UVBounds(face,u0,u1,v0,v1);
    // MEASURED OCCT 8.0.1 GeomConvert_1.cxx: a closed elementary U patch
    // uses a periodic rational surface followed by CheckAndSegment(U0,U1).
    // Rational U is NOT angle U. At a shifted seam that cuts the wrong 3-D
    // locus; subsequent pcurve projection moves the seam off the UV boundary.
    // Explicit bounded constructors anchor the rational control net at the
    // actual angular endpoints instead. No fitted map or trim/iso flag repair.
    if (u0!=0. && std::abs((u1-u0)-2.*M_PI)<=Precision::PConfusion()) {
      // Match stock NewSurface's fundamental-period bound for roundoff at 2pi.
      const double last=std::min(u1,u0+2.*M_PI);
      if (auto s=Handle(Geom_ConicalSurface)::DownCast(basis); !s.IsNull())
        surface=bounded_elementary_nurbs(Convert_ConeToBSplineSurface(s->Cone(),u0,last,v0,v1));
      else if (auto s=Handle(Geom_CylindricalSurface)::DownCast(basis); !s.IsNull())
        surface=bounded_elementary_nurbs(Convert_CylinderToBSplineSurface(s->Cylinder(),u0,last,v0,v1));
      else if (auto s=Handle(Geom_SphericalSurface)::DownCast(basis); !s.IsNull())
        surface=bounded_elementary_nurbs(Convert_SphereToBSplineSurface(s->Sphere(),u0,last,v0,v1));
      else if (auto s=Handle(Geom_ToroidalSurface)::DownCast(basis); !s.IsNull())
        surface=bounded_elementary_nurbs(Convert_TorusToBSplineSurface(s->Torus(),u0,last,v0,v1));
      else return BRepTools_NurbsConvertModification::NewSurface(face,surface,location,tolerance,reverse_wires,reverse_face);
      tolerance=BRep_Tool::Tolerance(face); reverse_wires=false; reverse_face=false;
      return true;
    }
    return BRepTools_NurbsConvertModification::NewSurface(face,surface,location,tolerance,reverse_wires,reverse_face);
  }
};
class SeamSafeNurbsConvert final : public BRepBuilderAPI_NurbsConvert {
 public:
  explicit SeamSafeNurbsConvert(const TopoDS_Shape& shape) {
    myModification=new SeamSafeNurbsModification();
    Perform(shape,true);
  }
};
}
extern "C" std::int32_t narwhal_occt_adapter_nurbs_convert_seam_safe(
    const std::uint8_t* input,std::size_t length,std::uint8_t* output,std::size_t capacity,std::size_t* required) noexcept {
  try {
    // Caller supplies a trusted live-shape serialization, or runs under a hard
    // decoder supervisor. Transport size is not a BinTools allocation bound.
    const auto source=deserialize_shape(input,length);
    const auto clean=BRepBuilderAPI_Copy(source,true,false).Shape();
    // No copied mesh/polygons: the base modification's private surface map is
    // used only for mesh UV updates, never this untriangulated conversion.
    BRepTools::Clean(clean);
    const auto result=SeamSafeNurbsConvert(clean).Shape();
    return copy_serialized(serialize_shape(result),output,capacity,required);
  } catch (const std::invalid_argument&) {return kMalformedBrep;
  } catch (const Standard_Failure&) {return kKernelFailure;
  } catch (...) {return kUnexpectedFailure;}
}

extern "C" std::int32_t narwhal_occt_adapter_master_brep_kind(
    const std::uint8_t* input, std::size_t length, std::uint64_t max_faces,
    std::uint64_t max_edges, std::uint64_t max_vertices, std::uint32_t* kind) noexcept {
  try {
    const auto shape = deserialize_shape(input, length);
    if (!within_resource_caps(shape, max_faces, max_edges, max_vertices)) return kLimitExceeded;
    *kind = static_cast<std::uint32_t>(shape.ShapeType());
    return kOk;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Input is the output of the exact seam-safe converter. Read it once, as the old
// Python enumerator did. BRep_Tool's overloads apply face/edge locations.
extern "C" std::int32_t narwhal_occt_adapter_nurbs_control_points(
    const std::uint8_t* input, std::size_t length, double* output,
    std::size_t capacity, std::size_t* count) noexcept {
  try {
    const auto shape = deserialize_shape(input, length);
    std::vector<double> points;
    constexpr std::size_t max_values = (64 * 1024 * 1024) / sizeof(double);
    const auto append = [&](const gp_Pnt& point) {
      if (points.size() > max_values - 3) return false;
      points.insert(points.end(), {point.X(), point.Y(), point.Z()});
      return true;
    };
    ShapeMap faces, edges, vertices;
    map_shapes(shape, TopAbs_FACE, faces);
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_VERTEX, vertices);
    for (int i = 1; i <= faces.Extent(); ++i) {
      const auto surface = Handle(Geom_BSplineSurface)::DownCast(
          BRep_Tool::Surface(TopoDS::Face(faces.FindKey(i))));
      if (surface.IsNull()) return kKernelFailure;
      for (int u = 1; u <= surface->NbUPoles(); ++u)
        for (int v = 1; v <= surface->NbVPoles(); ++v)
          if (!append(surface->Pole(u, v))) return kLimitExceeded;
    }
    for (int i = 1; i <= edges.Extent(); ++i) {
      const auto edge = TopoDS::Edge(edges.FindKey(i));
      if (BRep_Tool::Degenerated(edge)) continue;
      double first = 0., last = 0.;
      const auto basis = BRep_Tool::Curve(edge, first, last);
      if (basis.IsNull()) continue;
      const auto curve = Handle(Geom_BSplineCurve)::DownCast(basis);
      if (curve.IsNull()) return kKernelFailure;
      for (int k = 1; k <= curve->NbPoles(); ++k)
        if (!append(curve->Pole(k))) return kLimitExceeded;
    }
    for (int i = 1; i <= vertices.Extent(); ++i)
      if (!append(BRep_Tool::Pnt(TopoDS::Vertex(vertices.FindKey(i))))) return kLimitExceeded;
    *count = points.size();
    if (capacity < points.size()) return kBufferTooSmall;
    if (!points.empty()) std::copy(points.begin(), points.end(), output);
    return kOk;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// One existing cage refinement pass on a private, seam-safe converted B-rep.
extern "C" std::int32_t narwhal_occt_adapter_cage_pole_map(
    const std::uint8_t* input, std::size_t length, int degree, int level,
    int (*map)(double*, std::size_t), int (*emit)(const std::uint8_t*, std::size_t),
    double* worst, char* detail, std::size_t detail_size) noexcept {
  const auto refusal = [&](const char* message) {
    if (detail_size != 0) {
      const auto n = std::min(detail_size - 1, std::strlen(message));
      std::memcpy(detail, message, n);
      detail[n] = '\0';
    }
    return kPolicyRefused;
  };
  try {
    auto work = deserialize_shape(input, length);
    ShapeMap faces, edges, vertices;
    map_shapes(work, TopAbs_FACE, faces);
    map_shapes(work, TopAbs_EDGE, edges);
    map_shapes(work, TopAbs_VERTEX, vertices);
    std::unordered_set<const Standard_Transient*> seen;
    const char* located = "cage deformation of a located sub-shape is not implemented yet";
    const auto apply = [&](std::size_t count, auto get, auto set) {
      if (count > (64 * 1024 * 1024) / (3 * sizeof(double))) return false;
      std::vector<double> points;
      points.reserve(3 * count);
      for (std::size_t k = 0; k < count; ++k) {
        const auto p = get(k);
        points.insert(points.end(), {p.X(), p.Y(), p.Z()});
      }
      if (map(points.data(), count) != 0) return false;
      for (std::size_t k = 0; k < count; ++k) {
        const double* row = &points[3*k];
        if (!std::isfinite(row[0]) || !std::isfinite(row[1]) || !std::isfinite(row[2]))
          return false;
        set(k, gp_Pnt(row[0], row[1], row[2]));
      }
      return true;
    };
    for (int i = 1; i <= faces.Extent(); ++i) {
      const auto face = TopoDS::Face(faces.FindKey(i));
      if (!face.Location().IsIdentity()) return refusal(located);
      auto surf = Handle(Geom_BSplineSurface)::DownCast(BRep_Tool::Surface(face));
      if (surf.IsNull()) return refusal(("face " + std::to_string(i) + " did not convert to an exact NURBS surface").c_str());
      if (!seen.insert(surf.get()).second) continue;
      if (surf->UDegree() < degree || surf->VDegree() < degree)
        surf->IncreaseDegree(std::max(degree, surf->UDegree()), std::max(degree, surf->VDegree()));
      for (int pass = 0; pass < level; ++pass) {
        std::vector<double> u, v;
        for (int k = 1; k <= surf->NbUKnots(); ++k) u.push_back(surf->UKnot(k));
        for (std::size_t k = 1; k < u.size(); ++k) surf->InsertUKnot(0.5*(u[k-1]+u[k]),1,0.,true);
        for (int k = 1; k <= surf->NbVKnots(); ++k) v.push_back(surf->VKnot(k));
        for (std::size_t k = 1; k < v.size(); ++k) surf->InsertVKnot(0.5*(v[k-1]+v[k]),1,0.,true);
      }
      const std::size_t nv = surf->NbVPoles();
      if (!apply(surf->NbUPoles()*nv,
                 [&](std::size_t k) { return surf->Pole(k/nv+1,k%nv+1); },
                 [&](std::size_t k, const gp_Pnt& p) { surf->SetPole(k/nv+1,k%nv+1,p); }))
        return refusal("the cage pole mapper refused the face");
    }
    BRep_Builder builder;
    for (int i = 1; i <= edges.Extent(); ++i) {
      const auto edge = TopoDS::Edge(edges.FindKey(i));
      if (BRep_Tool::Degenerated(edge)) continue;
      if (!edge.Location().IsIdentity()) return refusal(located);
      double first = 0., last = 0.;
      auto base = BRep_Tool::Curve(edge, first, last);
      if (base.IsNull()) continue;
      auto curve = Handle(Geom_BSplineCurve)::DownCast(base);
      if (curve.IsNull()) return refusal(("edge " + std::to_string(i) + " did not convert to an exact NURBS curve").c_str());
      if (!seen.insert(curve.get()).second) continue;
      if (curve->Degree() < degree) curve->IncreaseDegree(degree);
      for (int pass = 0; pass < level; ++pass) {
        std::vector<double> knots;
        for (int k = 1; k <= curve->NbKnots(); ++k) knots.push_back(curve->Knot(k));
        for (std::size_t k = 1; k < knots.size(); ++k) curve->InsertKnot(0.5*(knots[k-1]+knots[k]),1,0.,true);
      }
      if (!apply(curve->NbPoles(), [&](std::size_t k) { return curve->Pole(k+1); },
                 [&](std::size_t k, const gp_Pnt& p) { curve->SetPole(k+1,p); }))
        return refusal("the cage pole mapper refused the edge");
    }
    if (!apply(vertices.Extent(),
               [&](std::size_t k) { return BRep_Tool::Pnt(TopoDS::Vertex(vertices.FindKey(k+1))); },
               [&](std::size_t k, const gp_Pnt& p) {
                 const auto vertex = TopoDS::Vertex(vertices.FindKey(k+1));
                 builder.UpdateVertex(vertex,p,BRep_Tool::Tolerance(vertex));
               })) return refusal("the cage pole mapper refused the vertices");
    BRepLib::SameParameter(work,1e-7,true);
    BRepLib::UpdateTolerances(work,false);
    *worst = 0.;
    for (int i = 1; i <= edges.Extent(); ++i)
      *worst = std::max(*worst, BRep_Tool::Tolerance(TopoDS::Edge(edges.FindKey(i))));
    const auto bytes = serialize_shape(work);
    if (bytes.empty() || bytes.size() > 512 * 1024 * 1024) return kLimitExceeded;
    return emit(reinterpret_cast<const std::uint8_t*>(bytes.data()), bytes.size()) == 0
        ? kOk : kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure& error) { return refusal(error.GetMessageString() ? error.GetMessageString() : "OCCT cage deformation failed");
  } catch (...) { return kUnexpectedFailure; }
}

// Canonicalize only analysis cache flags, on a private decoded shape.
extern "C" std::int32_t narwhal_occt_adapter_document_cache_flags(
    const std::uint8_t* input, std::size_t length, std::uint32_t version,
    std::uint32_t expected_type, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  try {
    if (version > BinTools_FormatVersion_CURRENT || expected_type > TopAbs_SHAPE)
      return kInvalidArgument;
    auto shape = deserialize_shape(input, length);
    if (expected_type != TopAbs_SHAPE && shape.ShapeType() != expected_type)
      return kMalformedBrep;
    const auto clear = [](TopoDS_Shape part) {
      part.Checked(false);
      part.Modified(false);
    };
    clear(shape);
    for (int kind = TopAbs_COMPOUND; kind < TopAbs_SHAPE; ++kind) {
      ShapeMap parts;
      map_shapes(shape, static_cast<TopAbs_ShapeEnum>(kind), parts);
      for (int i = 1; i <= parts.Extent(); ++i) clear(parts.FindKey(i));
    }
    if (version == 0)
      return copy_serialized(serialize_shape(shape), output, capacity, required);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, static_cast<BinTools_FormatVersion>(version));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

extern "C" std::int32_t narwhal_occt_adapter_conversion_fixture(
    std::uint32_t kind,std::uint8_t* output,std::size_t capacity,std::size_t* required) noexcept {
  try {
    Handle(Geom_Surface) surface;
    double v0=0.,v1=3.;
    const gp_Ax3 axes(gp_Pnt(20.,-7.,2.),gp::DZ());
    if (kind==0) surface=new Geom_ConicalSurface(axes,.3,2.);
    else if (kind==1) surface=new Geom_CylindricalSurface(axes,2.);
    else if (kind==2) {surface=new Geom_SphericalSurface(axes,2.);v0=-.9;v1=.9;}
    else {surface=new Geom_ToroidalSurface(axes,4.,1.);v0=-.7;v1=.9;}
    const auto face=BRepBuilderAPI_MakeFace(surface,.37,.37+2.*M_PI,v0,v1,1e-7).Face();
    return copy_serialized(serialize_shape(face),output,capacity,required);
  } catch (...) {return kUnexpectedFailure;}
}
extern "C" std::int32_t narwhal_occt_adapter_conversion_corner_error(
    const std::uint8_t* input,std::size_t length,const std::uint8_t* converted,std::size_t converted_length,double* error) noexcept {
  try {
    const auto original=deserialize_shape(input,length), result=deserialize_shape(converted,converted_length);
    const auto old=TopoDS::Face(TopExp_Explorer(original,TopAbs_FACE).Current());
    const auto now=TopoDS::Face(TopExp_Explorer(result,TopAbs_FACE).Current());
    double u0,u1,v0,v1; BRepTools::UVBounds(old,u0,u1,v0,v1);
    const auto a=BRep_Tool::Surface(old),b=BRep_Tool::Surface(now);
    *error=0.;
    for (double u:{u0,u1}) for (double v:{v0,v1})
      *error=std::max(*error,a->Value(u,v).Distance(b->Value(u,v)));
    return kOk;
  } catch (...) {return kUnexpectedFailure;}
}

// occt_backend document correspondence: two non-destructive exact differences A-B and B-A.
// Normally they share one intersection filler; a result the checker rejects (other than an
// actually empty compound) is retried ONCE on seam-safe NURBS copies with independent
// intersections. That retry is another complete proof, never a waiver: no healing, fuzzy
// tolerance or meshing. mode 0 writes the two |volumes| (schema-1 epsilon 1e-13); mode 1
// writes *support = 1 when neither difference leaves a face, edge or vertex.
// *detail names a refusal: 1 invalid result after the retry, 2 NURBS conversion failed,
// 3 unrecognized open residual, 4 intersections failed, 5 Boolean failed.
// Test seams (flags): 1 = treat the shared pass as invalid, 2 = the checker rejects every
// shape. *retried reports whether the NURBS retry ran; *converted_count counts the faces of
// the retry's operand copies that are B-spline surfaces (proof the copies were converted).
namespace {
constexpr std::uint32_t kDiffForceSharedInvalid = 1U;
constexpr std::uint32_t kDiffCheckerRejects = 2U;
struct DiffRefused { std::int32_t detail; };
struct DiffInvalid {};

bool diff_valid(const TopoDS_Shape& s, std::uint32_t flags) {
  if ((flags & kDiffCheckerRejects) != 0U) return false;
  try { return BRepCheck_Analyzer(s).IsValid(); } catch (...) { return false; }
}
bool diff_empty(const TopoDS_Shape& s) {
  return s.IsNull() || (s.ShapeType() == TopAbs_COMPOUND && !TopoDS_Iterator(s).More());
}
int diff_faces(const TopoDS_Shape& s) {
  int n = 0;
  for (TopExp_Explorer e(s, TopAbs_FACE); e.More(); e.Next()) ++n;
  return n;
}
std::array<TopoDS_Shape, 2> diff_pair(const TopoDS_Shape& a, const TopoDS_Shape& b, bool shared,
                                      std::uint32_t flags) {
  BOPAlgo_PaveFiller filler;
  if (shared) {
    TopTools_ListOfShape arguments;
    arguments.Append(a);
    arguments.Append(b);
    filler.SetArguments(arguments);
    filler.SetNonDestructive(true);
    filler.SetRunParallel(true);
    filler.SetUseOBB(true);
    filler.Perform();
    if (filler.HasErrors()) throw DiffRefused{4};
  }
  std::array<TopoDS_Shape, 2> out;
  const TopoDS_Shape* sides[2][2] = {{&a, &b}, {&b, &a}};
  for (int k = 0; k < 2; ++k) {
    TopTools_ListOfShape sources, tools;
    sources.Append(*sides[k][0]);
    tools.Append(*sides[k][1]);
    std::unique_ptr<BRepAlgoAPI_Cut> builder =
        shared ? std::make_unique<BRepAlgoAPI_Cut>(filler) : std::make_unique<BRepAlgoAPI_Cut>();
    builder->SetArguments(sources);
    builder->SetTools(tools);
    builder->SetNonDestructive(true);
    builder->SetRunParallel(true);
    if (!shared) builder->SetUseOBB(true);
    builder->Build();
    if (!builder->IsDone()) throw DiffRefused{5};
    const TopoDS_Shape result = builder->Shape();
    if (!result.IsNull() && !diff_valid(result, flags) && !diff_empty(result)) throw DiffInvalid{};
    out[k] = result;
  }
  if (shared && (flags & kDiffForceSharedInvalid) != 0U) throw DiffInvalid{};
  return out;
}
TopoDS_Shape diff_nurbs(const TopoDS_Shape& source) {
  const auto clean = BRepBuilderAPI_Copy(source, true, false).Shape();
  BRepTools::Clean(clean);
  return SeamSafeNurbsConvert(clean).Shape();
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_document_differences(
    const std::uint8_t* a_data, std::size_t a_length, const std::uint8_t* b_data,
    std::size_t b_length, std::uint32_t mode, std::uint32_t flags, double* volumes,
    std::int32_t* support, std::int32_t* detail, std::int32_t* retried,
    std::int32_t* converted_count) noexcept {
  if (a_data == nullptr || b_data == nullptr || volumes == nullptr || support == nullptr ||
      detail == nullptr || retried == nullptr || converted_count == nullptr || mode > 1U || flags > 3U) {
    return kInvalidArgument;
  }
  *detail = 0;
  *retried = 0;
  *converted_count = 0;
  try {
    // Trusted live-shape serializations from the document worker, as for the converter.
    TopoDS_Shape a, b;
    try {
      a = deserialize_shape(a_data, a_length);
      b = deserialize_shape(b_data, b_length);
    } catch (...) {
      return kMalformedBrep;  // any decode failure is malformed input, not a kernel verdict
    }
    std::array<TopoDS_Shape, 2> results;
    try {
      results = diff_pair(a, b, true, flags);
    } catch (const DiffInvalid&) {
      *retried = 1;
      const TopoDS_Shape originals[2] = {a, b};
      TopoDS_Shape converted[2];
      for (int k = 0; k < 2; ++k) {
        converted[k] = diff_nurbs(originals[k]);
        const TopoDS_Shape& c = converted[k];
        if (c.IsNull() || !diff_valid(c, flags) || c.ShapeType() != originals[k].ShapeType() ||
            c.Orientation() != originals[k].Orientation() ||
            diff_faces(c) != diff_faces(originals[k])) {
          throw DiffRefused{2};
        }
        // Witness of the conversion itself: faces now on a B-spline surface.
        for (TopExp_Explorer e(c, TopAbs_FACE); e.More(); e.Next()) {
          TopLoc_Location location;
          if (!Handle(Geom_BSplineSurface)::DownCast(
                   BRep_Tool::Surface(TopoDS::Face(e.Current()), location)).IsNull()) {
            ++*converted_count;
          }
        }
      }
      try {
        results = diff_pair(converted[0], converted[1], false, flags);
      } catch (const DiffInvalid&) {
        throw DiffRefused{1};
      }
    }
    if (mode == 0U) {
      for (int k = 0; k < 2; ++k) {
        if (results[k].IsNull()) {
          volumes[k] = 0.0;
          continue;
        }
        GProp_GProps properties;
        BRepGProp::VolumeProperties(results[k], properties, 1e-13);
        volumes[k] = std::abs(properties.Mass());
      }
      return kOk;
    }
    *support = 1;
    for (const TopoDS_Shape& result : results) {
      if (result.IsNull()) continue;
      for (TopAbs_ShapeEnum kind : {TopAbs_FACE, TopAbs_EDGE, TopAbs_VERTEX}) {
        if (TopExp_Explorer(result, kind).More()) {
          *support = 0;
          return kOk;
        }
      }
      if (result.ShapeType() != TopAbs_COMPOUND || TopoDS_Iterator(result).More()) {
        throw DiffRefused{3};
      }
    }
    return kOk;
  } catch (const DiffRefused& refused) {
    *detail = refused.detail;
    return kPolicyRefused;
  } catch (const std::invalid_argument&) {
    return kMalformedBrep;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.face_covers_translated_face: does `boundary` cover `face` translated by
// (dx, dy, dz)? Exact OCCT common surface area (BRepAlgoAPI_Common + SurfaceProperties at
// epsilon 1e-12), so trimmed polygonal, holed and curved planar boundaries are exact.
// *covers = 1 iff the common area reaches the moved face's area within max(1e-6 * area, 1e-9).
extern "C" std::int32_t narwhal_occt_adapter_face_covers_translated(
    const std::uint8_t* face_data, std::size_t face_length, const std::uint8_t* boundary_data,
    std::size_t boundary_length, const double* vec, std::int32_t* covers) noexcept {
  if (face_data == nullptr || boundary_data == nullptr || vec == nullptr || covers == nullptr ||
      !std::isfinite(vec[0]) || !std::isfinite(vec[1]) || !std::isfinite(vec[2])) {
    return kInvalidArgument;
  }
  *covers = 0;
  TopoDS_Shape face, boundary;
  try {
    face = deserialize_shape(face_data, face_length);
    boundary = deserialize_shape(boundary_data, boundary_length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    gp_Trsf trsf;
    trsf.SetTranslation(gp_Vec(vec[0], vec[1], vec[2]));
    const TopoDS_Shape moved = BRepBuilderAPI_Transform(face, trsf, true).Shape();
    GProp_GProps face_props;
    span_safe_surface(moved, face_props, 1e-12);
    const double face_area = face_props.Mass();
    if (!std::isfinite(face_area) || face_area <= 1e-12) return kOk;
    TopTools_ListOfShape args, tools;
    args.Append(moved);
    tools.Append(boundary);
    BRepAlgoAPI_Common op;
    op.SetArguments(args);
    op.SetTools(tools);
    op.SetNonDestructive(true);
    op.Build();
    if (!op.IsDone()) return kOk;
    const TopoDS_Shape common = op.Shape();
    if (diff_empty(common)) return kOk;
    GProp_GProps common_props;
    span_safe_surface(common, common_props, 1e-12);
    const double common_area = common_props.Mass();
    const double tol = std::max(1e-6 * face_area, 1e-9);
    *covers = (std::isfinite(common_area) && common_area >= face_area - tol) ? 1 : 0;
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Surface type code of a face: plane, cylinder, cone, sphere, torus, bezier, bspline,
// revolution, extrusion, offset, other = 0..10 (shape facts and face summaries).
namespace {
std::size_t surface_type_code(const TopoDS_Face& face) {
  switch (BRepAdaptor_Surface(face).GetType()) {
    case GeomAbs_Plane: return 0;
    case GeomAbs_Cylinder: return 1;
    case GeomAbs_Cone: return 2;
    case GeomAbs_Sphere: return 3;
    case GeomAbs_Torus: return 4;
    case GeomAbs_BezierSurface: return 5;
    case GeomAbs_BSplineSurface: return 6;
    case GeomAbs_SurfaceOfRevolution: return 7;
    case GeomAbs_SurfaceOfExtrusion: return 8;
    case GeomAbs_OffsetSurface: return 9;
    default: return 10;
  }
}
}  // namespace

// occt_backend.face_summary_list: per face occurrence (TopExp_Explorer order),
// out[2i] = surface type code, out[2i + 1] = area at eps 1e-9, span-safe as
// narwhal_occt_adapter_surface_properties measures one face. A face whose area cannot be
// measured (over the resource caps, a kernel failure, a non-finite result) reads 0, as the
// Python loop recorded it. *required = face count; kBufferTooSmall when capacity < 2 * n.
extern "C" std::int32_t narwhal_occt_adapter_face_summaries(
    const std::uint8_t* data, std::size_t length, std::uint64_t max_faces,
    std::uint64_t max_edges, std::uint64_t max_vertices, double* out, std::size_t capacity,
    std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    std::vector<double> rows;
    for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Current());
      double area = 0.0;
      try {
        if (within_resource_caps(face, max_faces, max_edges, max_vertices)) {
          GProp_GProps properties;
          const double error = span_safe_surface(face, properties, 1e-9);
          const double mass = properties.Mass();
          if (std::isfinite(mass) && std::isfinite(error)) area = mass;
        }
      } catch (...) {
        area = 0.0;
      }
      rows.push_back(static_cast<double>(surface_type_code(face)));
      rows.push_back(area);
    }
    *required = rows.size() / 2;
    if (capacity < rows.size()) return kBufferTooSmall;
    if (!rows.empty()) std::memcpy(out, rows.data(), rows.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.is_valid / solid_count / face_count / is_airtight / face_types in one pass.
// out[0] valid (BRepCheck_Analyzer with geometry controls), out[1] solid occurrences
// (TopExp_Explorer, so a compound repeating a solid counts it twice), out[2] airtight
// (valid, exactly one solid, every shell closed by its flag or BRepCheck_Shell), out[3] face
// occurrences, out[4..15) face occurrences per GeomAbs surface type in the order plane,
// cylinder, cone, sphere, torus, bezier, bspline, revolution, extrusion, offset, other.
// Face types are counted whether or not the shape is valid: the audit must name a facet.
extern "C" std::int32_t narwhal_occt_adapter_shape_facts(const std::uint8_t* data,
                                                         std::size_t length,
                                                         std::uint64_t* out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    std::uint64_t facts[15] = {};
    bool valid = false;
    try {
      valid = BRepCheck_Analyzer(shape, true).IsValid();
    } catch (const Standard_Failure&) {
      valid = false;
    }
    facts[0] = valid ? 1U : 0U;
    for (TopExp_Explorer it(shape, TopAbs_SOLID); it.More(); it.Next()) ++facts[1];
    bool airtight = valid && facts[1] == 1U;
    for (TopExp_Explorer it(shape, TopAbs_SHELL); airtight && it.More(); it.Next()) {
      try {
        const TopoDS_Shell shell = TopoDS::Shell(it.Current());
        if (!shell.Closed() && BRepCheck_Shell(shell).Closed() != BRepCheck_NoError) {
          airtight = false;
        }
      } catch (const Standard_Failure&) {
        airtight = false;
      }
    }
    facts[2] = airtight ? 1U : 0U;
    for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
      ++facts[3];
      ++facts[4 + surface_type_code(TopoDS::Face(it.Current()))];
    }
    std::memcpy(out, facts, sizeof facts);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.mass_properties: area (and, when `solid`, volume) integrated at two explicit
// epsilons on `shape` with every non-elementary face replaced by its seam-safe NURBS
// conversion (an extrusion face is wrong by up to 8.5e-3 otherwise and does not converge).
// raw = {converted, area[eps0], cx, cy, cz, area[eps1], cx, cy, cz,
//        volume[eps0], cx, cy, cz, volume[eps1], cx, cy, cz}; the volume half is NaN unless
// `solid`. Rust turns the two integrations into values and convergence errors.
extern "C" std::int32_t narwhal_occt_adapter_mass_properties(
    const std::uint8_t* data, std::size_t length, std::uint32_t solid, const double* eps,
    double* raw) noexcept {
  if (data == nullptr || length == 0 || eps == nullptr || raw == nullptr || solid > 1U) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    BRepTools_ReShape reshape;
    std::uint32_t converted = 0;
    for (TopExp_Explorer it(shape, TopAbs_FACE); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Current());
      switch (BRepAdaptor_Surface(face).GetType()) {
        case GeomAbs_Plane: case GeomAbs_Cylinder: case GeomAbs_Sphere: case GeomAbs_Cone:
        case GeomAbs_Torus: continue;
        default: break;
      }
      reshape.Replace(face, diff_nurbs(face));
      ++converted;
    }
    const TopoDS_Shape measured = converted != 0U ? reshape.Apply(shape) : shape;
    const double nan = std::numeric_limits<double>::quiet_NaN();
    raw[0] = static_cast<double>(converted);
    for (int k = 0; k < 2; ++k) {
      GProp_GProps area;
      span_safe_surface(measured, area, eps[k]);
      const gp_Pnt ac = area.CentreOfMass();
      double* a = raw + 1 + 4 * k;
      a[0] = area.Mass(); a[1] = ac.X(); a[2] = ac.Y(); a[3] = ac.Z();
      double* v = raw + 9 + 4 * k;
      if (solid != 0U) {
        GProp_GProps volume;
        span_safe_volume(measured, volume, eps[k], false);
        const gp_Pnt vc = volume.CentreOfMass();
        v[0] = volume.Mass(); v[1] = vc.X(); v[2] = vc.Y(); v[3] = vc.Z();
      } else {
        v[0] = v[1] = v[2] = v[3] = nan;
      }
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.tight_bbox: bounds tight on the surfaces. AddOptimal without triangulation or
// shape tolerance (zero gap) is exact on elementary faces (MEASURED); when any face is not
// elementary each of the six sides is instead MEASURED as the exact distance from a plane
// placed a full span outside the first estimate. A side whose distance query fails keeps the
// estimate. `parallel` lets BRepExtrema use OCCT's (caller-bounded) thread pool.
// out = {xmin, ymin, zmin, xmax, ymax, zmax}.
extern "C" std::int32_t narwhal_occt_adapter_tight_bbox(const std::uint8_t* data,
                                                        std::size_t length,
                                                        std::uint32_t parallel,
                                                        double* out) noexcept {
  if (data == nullptr || length == 0 || out == nullptr || parallel > 1U) return kInvalidArgument;
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    Bnd_Box box;
    box.SetGap(0.0);
    BRepBndLib::AddOptimal(shape, box, false, false);
    if (box.IsVoid()) return kKernelFailure;
    const gp_Pnt a = box.CornerMin();
    const gp_Pnt b = box.CornerMax();
    double lo[3] = {a.X(), a.Y(), a.Z()};
    double hi[3] = {b.X(), b.Y(), b.Z()};
    bool elementary = true;
    for (TopExp_Explorer it(shape, TopAbs_FACE); elementary && it.More(); it.Next()) {
      switch (BRepAdaptor_Surface(TopoDS::Face(it.Current())).GetType()) {
        case GeomAbs_Plane: case GeomAbs_Cylinder: case GeomAbs_Cone: case GeomAbs_Sphere:
        case GeomAbs_Torus: break;
        default: elementary = false; break;
      }
    }
    double out_lo[3] = {lo[0], lo[1], lo[2]};
    double out_hi[3] = {hi[0], hi[1], hi[2]};
    if (!elementary) {
      const double span =
          std::max({hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]}) + 1.0;
      const double mid[3] = {(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0,
                             (lo[2] + hi[2]) / 2.0};
      BRepExtrema_DistShapeShape shared;
      if (parallel != 0U) {
        shared.SetMultiThread(true);
        shared.LoadS1(shape);
      }
      for (int ax = 0; ax < 3; ++ax) {
        for (const double sign : {-1.0, 1.0}) {
          const double base = (sign < 0 ? lo : hi)[ax] + sign * span;
          double origin[3] = {mid[0], mid[1], mid[2]};
          origin[ax] = base;
          double normal[3] = {0.0, 0.0, 0.0};
          normal[ax] = 1.0;
          const TopoDS_Face face =
              BRepBuilderAPI_MakeFace(gp_Pln(gp_Pnt(origin[0], origin[1], origin[2]),
                                             gp_Dir(normal[0], normal[1], normal[2])),
                                      -4 * span, 4 * span, -4 * span, 4 * span)
                  .Face();
          bool done = false;
          double value = 0.0;
          if (parallel != 0U) {
            shared.LoadS2(face);
            shared.Perform();
            done = shared.IsDone();
            if (done) value = shared.Value();
          } else {
            BRepExtrema_DistShapeShape ext(shape, face);
            if (!ext.IsDone()) ext.Perform();
            done = ext.IsDone();
            if (done) value = ext.Value();
          }
          if (!done) continue;
          if (sign < 0) {
            out_lo[ax] = base + value;
          } else {
            out_hi[ax] = base - value;
          }
        }
      }
    }
    for (int k = 0; k < 3; ++k) {
      out[k] = out_lo[k];
      out[3 + k] = out_hi[k];
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

namespace {
// The edge_curves records of every unique, non-degenerate edge of `shape` (see below).
std::vector<double> edge_curve_records(const TopoDS_Shape& shape) {
  ShapeMap edges;
  map_shapes(shape, TopAbs_EDGE, edges);
  std::vector<double> records;
  for (int index = 1; index <= edges.Extent(); ++index) {
    try {
      const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(index));
      if (BRep_Tool::Degenerated(edge)) continue;
      const BRepAdaptor_Curve adaptor(edge);
      double first = adaptor.FirstParameter();
      double last = adaptor.LastParameter();
      const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
      if (curve.IsNull()) continue;
      first = adaptor.FirstParameter();
      last = adaptor.LastParameter();
      const Handle(Geom_BSplineCurve) bs =
          GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, first, last));
      const int n = bs->NbPoles();
      std::vector<double> knots;
      for (int k = 1; k <= bs->NbKnots(); ++k) {
        for (int m = 0; m < bs->Multiplicity(k); ++m) knots.push_back(bs->Knot(k));
      }
      if (static_cast<int>(knots.size()) == n + bs->Degree() + 1) {
        knots.erase(knots.begin());
        knots.pop_back();
      }
      std::vector<double> record = {static_cast<double>(index),
                                    static_cast<double>(bs->Degree()),
                                    static_cast<double>(n),
                                    static_cast<double>(knots.size())};
      for (int i = 1; i <= n; ++i) {
        const gp_Pnt q = bs->Pole(i);
        record.insert(record.end(), {q.X(), q.Y(), q.Z()});
      }
      for (int i = 1; i <= n; ++i) record.push_back(bs->Weight(i));
      record.insert(record.end(), knots.begin(), knots.end());
      records.insert(records.end(), record.begin(), record.end());
    } catch (const Standard_Failure&) {
      continue;
    }
  }
  return records;
}
}  // namespace

// occt_backend.edge_curves: every unique, non-degenerate edge of `shape` trimmed to its own
// range and converted EXACTLY to a B-spline (GeomConvert; a circle stays rational degree 2).
// Records, as doubles: {map index, degree, pole count, flat knot count, poles xyz (euclidean),
// weights, flat clamped knots}. An edge without a 3-D curve or whose conversion throws is
// skipped, as before. `required` receives the double count; kBufferTooSmall if `capacity` is
// short.
extern "C" std::int32_t narwhal_occt_adapter_edge_curves(const std::uint8_t* data,
                                                         std::size_t length, double* out,
                                                         std::size_t capacity,
                                                         std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    const std::vector<double> records = edge_curve_records(shape);
    *required = records.size();
    if (capacity < records.size()) return kBufferTooSmall;
    if (!records.empty()) std::memcpy(out, records.data(), records.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.extrusion_crease_curves: exact snap-only crease isocurves of every
// linear-extrusion face whose B-spline basis curve has interior G1 breaks
// (occt_backend.extrusion_kink_parameters: one-degree angle between the one-sided tangents,
// the first nonzero derivative where D1 vanishes), hatched against the face's oriented trim
// pcurves -- holes and both seam occurrences included -- and skipping a crease that IS a
// trim edge (#158). Writes the edge_curves records of the crease edges, in face then
// parameter then domain order. kPolicyRefused: a profile with an undefined one-sided
// tangent; kKernelFailure: a crease the hatcher cannot clip or an unbounded domain.
namespace {
gp_Vec one_sided_tangent(const Handle(Geom_BSplineCurve)& curve, double u, int first, int last,
                         bool left_side, bool& defined) {
  for (int order = 1; order <= curve->Degree(); ++order) {
    gp_Vec tangent = curve->LocalDN(u, first, last, order);
    if (tangent.Magnitude() > 0.0) {
      if (left_side && order % 2 == 0) tangent.Reverse();
      defined = true;
      return tangent;
    }
  }
  defined = false;
  return gp_Vec();
}

// extrusion_kink_parameters(curve) at its default one-degree angle; false when a one-sided
// tangent is undefined.
bool extrusion_kinks(const Handle(Geom_Curve)& basis, std::vector<double>& out) {
  const Handle(Geom_BSplineCurve) curve = Handle(Geom_BSplineCurve)::DownCast(basis);
  if (curve.IsNull()) return true;
  const double angle = M_PI / 180.0;
  for (int i = 2; i < curve->NbKnots(); ++i) {
    const double u = curve->Knot(i);
    if (!(curve->FirstParameter() < u && u < curve->LastParameter())) continue;
    bool left_ok = false;
    bool right_ok = false;
    const gp_Vec left = one_sided_tangent(curve, u, i - 1, i, true, left_ok);
    if (!left_ok) return false;
    const gp_Vec right = one_sided_tangent(curve, u, i, i + 1, false, right_ok);
    if (!right_ok) return false;
    if (left.Angle(right) >= angle) out.push_back(u);
  }
  return true;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_extrusion_creases(const std::uint8_t* data,
                                                              std::size_t length, double* out,
                                                              std::size_t capacity,
                                                              std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    BRep_Builder builder;
    TopoDS_Compound creases;
    builder.MakeCompound(creases);
    for (int f = 1; f <= faces.Extent(); ++f) {
      const TopoDS_Face original = TopoDS::Face(faces.FindKey(f));
      const BRepAdaptor_Surface adaptor(original);
      const Handle(Geom_SurfaceOfLinearExtrusion) surface =
          Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(adaptor.Surface().Surface());
      if (surface.IsNull()) continue;
      double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
      BRepTools::UVBounds(original, u0, u1, v0, v1);
      std::vector<double> kinks;
      if (!extrusion_kinks(surface->BasisCurve(), kinks)) return kPolicyRefused;
      std::vector<double> parameters;
      for (const double u : kinks) {
        if (u0 < u && u < u1) parameters.push_back(u);
      }
      if (parameters.empty()) continue;
      // Orient a handle, not the master; keep wire orientation and both seam occurrences.
      const TopoDS_Face face = TopoDS::Face(original.Oriented(TopAbs_FORWARD));
      Geom2dHatch_Hatcher hatcher(Geom2dHatch_Intersector(1e-9, 1e-9), 1e-9, 1e-7);
      std::vector<std::pair<double, double>> boundary_isos;
      for (TopExp_Explorer it(face, TopAbs_EDGE); it.More(); it.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(it.Current());
        const BRepAdaptor_Curve2d pcurve(edge, face);
        hatcher.AddElement(pcurve, edge.Orientation());
        if (pcurve.GetType() == GeomAbs_Line && pcurve.Line().Direction().X() == 0.0) {
          boundary_isos.emplace_back(pcurve.Line().Location().X(),
                                     adaptor.UResolution(BRep_Tool::Tolerance(edge)));
        }
      }
      for (const double u : parameters) {
        bool on_trim = false;
        for (const auto& [x, tol] : boundary_isos) on_trim = on_trim || std::abs(u - x) <= tol;
        if (on_trim) continue;
        const int index = hatcher.AddHatching(
            Geom2dAdaptor_Curve(new Geom2d_Line(gp_Pnt2d(u, 0), gp_Dir2d(0, 1))));
        hatcher.Trim(index);
        hatcher.ComputeDomains(index);
        if (!hatcher.IsDone(index)) return kKernelFailure;
        const Handle(Geom_Curve) iso = Handle(Geom_Curve)::DownCast(
            surface->UIso(u)->Transformed(adaptor.Trsf()));
        for (int i = 1; i <= hatcher.NbDomains(index); ++i) {
          const HatchGen_Domain& domain = hatcher.Domain(index, i);
          if (!domain.HasFirstPoint() || !domain.HasSecondPoint()) return kKernelFailure;
          builder.Add(creases, BRepBuilderAPI_MakeEdge(iso, domain.FirstPoint().Parameter(),
                                                       domain.SecondPoint().Parameter())
                                   .Edge());
        }
      }
    }
    const std::vector<double> records = edge_curve_records(creases);
    *required = records.size();
    if (capacity < records.size()) return kBufferTooSmall;
    if (!records.empty()) std::memcpy(out, records.data(), records.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// ExtractWireframe's isocurves: on every non-planar face, `count` isocurves per direction
// at the fractions k/(count+1) of the face's UV bounds (the same parameters the display
// draws), each hatched against the face's oriented trim pcurves -- holes and both seam
// occurrences included -- and kept where it lies inside the face. The surface's OWN
// isocurve (Geom_Surface::UIso/VIso) trimmed to each inside domain, never a sampled
// polyline. Records as edge_curves writes them, in face, direction, parameter, domain
// order. kKernelFailure: a hatch the kernel cannot clip or an unbounded domain.
extern "C" std::int32_t narwhal_occt_adapter_wireframe_isocurves(
    const std::uint8_t* data, std::size_t length, std::uint32_t count, double* out,
    std::size_t capacity, std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || count == 0 || count > 16 || required == nullptr ||
      (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    BRep_Builder builder;
    TopoDS_Compound isos;
    builder.MakeCompound(isos);
    for (int f = 1; f <= faces.Extent(); ++f) {
      const TopoDS_Face original = TopoDS::Face(faces.FindKey(f));
      const BRepAdaptor_Surface adaptor(original);
      if (adaptor.GetType() == GeomAbs_Plane) continue;
      const Handle(Geom_Surface) surface = adaptor.Surface().Surface();
      if (surface.IsNull()) return kKernelFailure;
      double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
      BRepTools::UVBounds(original, u0, u1, v0, v1);
      if (!std::isfinite(u0 + u1 + v0 + v1)) return kKernelFailure;
      const TopoDS_Face face = TopoDS::Face(original.Oriented(TopAbs_FORWARD));
      for (int axis = 0; axis < 2; ++axis) {
        Geom2dHatch_Hatcher hatcher(Geom2dHatch_Intersector(1e-9, 1e-9), 1e-9, 1e-7);
        for (TopExp_Explorer it(face, TopAbs_EDGE); it.More(); it.Next()) {
          const TopoDS_Edge edge = TopoDS::Edge(it.Current());
          hatcher.AddElement(BRepAdaptor_Curve2d(edge, face), edge.Orientation());
        }
        for (std::uint32_t k = 1; k <= count; ++k) {
          const double fixed = axis == 0 ? u0 + (u1 - u0) * k / (count + 1)
                                         : v0 + (v1 - v0) * k / (count + 1);
          const Handle(Geom2d_Line) line =
              axis == 0 ? new Geom2d_Line(gp_Pnt2d(fixed, 0), gp_Dir2d(0, 1))
                        : new Geom2d_Line(gp_Pnt2d(0, fixed), gp_Dir2d(1, 0));
          const int index = hatcher.AddHatching(Geom2dAdaptor_Curve(line));
          hatcher.Trim(index);
          hatcher.ComputeDomains(index);
          if (!hatcher.IsDone(index)) return kKernelFailure;
          const Handle(Geom_Curve) iso = Handle(Geom_Curve)::DownCast(
              (axis == 0 ? surface->UIso(fixed) : surface->VIso(fixed))
                  ->Transformed(adaptor.Trsf()));
          if (iso.IsNull()) return kKernelFailure;
          for (int i = 1; i <= hatcher.NbDomains(index); ++i) {
            const HatchGen_Domain& domain = hatcher.Domain(index, i);
            if (!domain.HasFirstPoint() || !domain.HasSecondPoint()) return kKernelFailure;
            const double a = domain.FirstPoint().Parameter();
            const double b = domain.SecondPoint().Parameter();
            if (!(b - a > 1e-10)) continue;
            builder.Add(isos, BRepBuilderAPI_MakeEdge(iso, a, b).Edge());
          }
        }
      }
    }
    const std::vector<double> records = edge_curve_records(isos);
    *required = records.size();
    if (capacity < records.size()) return kBufferTooSmall;
    if (!records.empty()) std::memcpy(out, records.data(), records.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}


// occt_backend.visible_outlines: OCCT's EXACT hidden-line removal (HLRBRep_Algo) of every
// child of the caller's compound, hidden TOGETHER, seen along -normal with `xaxis` the
// screen's right (frame = normal xyz, xaxis xyz). Per child, in order: visible sharp edges,
// silhouette outlines and (when `tangent`) tangent edges, each edge in explorer order with
// its 3-D curve rebuilt on the projection plane, converted exactly to a B-spline, reversed
// when the edge is REVERSED and mapped affinely back to world. Seam lines are not returned.
// Records as edge_curves writes them with the child's 1-based position as the index.
extern "C" std::int32_t narwhal_occt_adapter_visible_outlines(
    const std::uint8_t* data, std::size_t length, const double* frame, std::uint32_t tangent,
    double* out, std::size_t capacity, std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || frame == nullptr || tangent > 1 || required == nullptr ||
      (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape packed;
  try {
    packed = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  if (packed.ShapeType() != TopAbs_COMPOUND) return kInvalidArgument;
  gp_Ax2 ax;
  try {
    ax = gp_Ax2(gp_Pnt(0, 0, 0), gp_Dir(frame[0], frame[1], frame[2]),
                gp_Dir(frame[3], frame[4], frame[5]));
  } catch (...) {
    return kInvalidArgument;
  }
  try {
    std::vector<TopoDS_Shape> shapes;
    for (TopoDS_Iterator it(packed); it.More(); it.Next()) shapes.push_back(it.Value());
    const gp_Dir X = ax.XDirection(), Y = ax.YDirection(), Z = ax.Direction();
    Handle(HLRBRep_Algo) algo = new HLRBRep_Algo();
    for (const TopoDS_Shape& shape : shapes) algo->Add(shape);
    algo->Projector(HLRAlgo_Projector(ax));
    algo->Update();
    algo->Hide();
    HLRBRep_HLRToShape hlr(algo);
    std::vector<double> records;
    for (std::size_t i = 0; i < shapes.size(); ++i) {
      std::vector<TopoDS_Shape> kinds = {hlr.VCompound(shapes[i]),
                                         hlr.OutLineVCompound(shapes[i])};
      if (tangent != 0) kinds.push_back(hlr.Rg1LineVCompound(shapes[i]));
      for (const TopoDS_Shape& comp : kinds) {
        if (comp.IsNull()) continue;
        // HLR edges are 2-D curves on the projection plane with no 3-D curve; on a plane
        // the 3-D curve is the pcurve mapped through it -- exact.
        BRepLib::BuildCurves3d(comp);
        for (TopExp_Explorer it(comp, TopAbs_EDGE); it.More(); it.Next()) {
          const TopoDS_Edge edge = TopoDS::Edge(it.Current());
          const BRepAdaptor_Curve adaptor(edge);
          const double first = adaptor.FirstParameter();
          const double last = adaptor.LastParameter();
          double f = first, l = last;
          const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, f, l);
          if (curve.IsNull()) return kKernelFailure;
          const Handle(Geom_BSplineCurve) bs =
              GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, first, last));
          if (edge.Orientation() == TopAbs_REVERSED) bs->Reverse();
          const int n = bs->NbPoles();
          std::vector<double> knots;
          for (int k = 1; k <= bs->NbKnots(); ++k) {
            for (int m = 0; m < bs->Multiplicity(k); ++m) knots.push_back(bs->Knot(k));
          }
          if (static_cast<int>(knots.size()) == n + bs->Degree() + 1) {
            knots.erase(knots.begin());
            knots.pop_back();
          }
          records.insert(records.end(), {static_cast<double>(i + 1),
                                         static_cast<double>(bs->Degree()),
                                         static_cast<double>(n),
                                         static_cast<double>(knots.size())});
          for (int p = 1; p <= n; ++p) {
            const gp_Pnt q = bs->Pole(p);
            const double a = q.X(), b = q.Y(), c = q.Z();
            records.insert(records.end(), {X.X() * a + Y.X() * b + Z.X() * c,
                                           X.Y() * a + Y.Y() * b + Z.Y() * c,
                                           X.Z() * a + Y.Z() * b + Z.Z() * c});
          }
          for (int p = 1; p <= n; ++p) records.push_back(bs->Weight(p));
          records.insert(records.end(), knots.begin(), knots.end());
        }
      }
    }
    *required = records.size();
    if (capacity < records.size()) return kBufferTooSmall;
    if (!records.empty()) std::memcpy(out, records.data(), records.size() * sizeof(double));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.brep_description: the brep_writer protocol text of `shape`, NURBS-converted
// seam-safely first (as _nurbs_convert, including its BinTools round trip). Every floating
// value is written as a placeholder -- byte 0x01 then its 16 hex IEEE bits -- which the Rust
// export replaces by the shortest round-trip text the protocol has always carried.
namespace {
void put_number(std::string& out, double value) {
  std::uint64_t bits = 0;
  std::memcpy(&bits, &value, sizeof bits);
  static const char* hex = "0123456789abcdef";
  out.push_back('\x01');
  for (int shift = 60; shift >= 0; shift -= 4) out.push_back(hex[(bits >> shift) & 0xF]);
}

template <typename Knot, typename Mult>
void put_flat_knots(std::string& out, int count, Knot knot, Mult mult) {
  std::vector<double> flat;
  for (int i = 1; i <= count; ++i) {
    for (int m = 0; m < mult(i); ++m) flat.push_back(knot(i));
  }
  for (std::size_t i = 1; i + 1 < flat.size(); ++i) {
    out.push_back(' ');
    put_number(out, flat[i]);
  }
}

template <typename Curve>
std::string curve_text(const Handle(Curve)& bs, int dim) {
  if (bs->IsPeriodic()) bs->SetNotPeriodic();
  const int n = bs->NbPoles();
  const bool rational = bs->IsRational();
  std::string out = std::to_string(dim) + (rational ? " 1 " : " 0 ") +
                    std::to_string(bs->Degree() + 1) + " " + std::to_string(n);
  for (int i = 1; i <= n; ++i) {
    const auto p = bs->Pole(i);
    const double w = rational ? bs->Weight(i) : 1.0;
    std::vector<double> coords = {p.X(), p.Y()};
    if constexpr (std::is_same_v<Curve, Geom_BSplineCurve>) coords.push_back(p.Z());
    for (const double c : coords) {
      out.push_back(' ');
      put_number(out, c * w);
    }
    if (rational) {
      out.push_back(' ');
      put_number(out, w);
    }
  }
  put_flat_knots(out, bs->NbKnots(), [&](int i) { return bs->Knot(i); },
                 [&](int i) { return bs->Multiplicity(i); });
  return out;
}

std::string surface_text(const Handle(Geom_BSplineSurface)& bs) {
  if (bs->IsUPeriodic()) bs->SetUNotPeriodic();
  if (bs->IsVPeriodic()) bs->SetVNotPeriodic();
  const int nu = bs->NbUPoles(), nv = bs->NbVPoles();
  const bool rational = bs->IsURational() || bs->IsVRational();
  std::string out = std::string(rational ? "1 " : "0 ") + std::to_string(bs->UDegree() + 1) +
                    " " + std::to_string(bs->VDegree() + 1) + " " + std::to_string(nu) + " " +
                    std::to_string(nv);
  for (int i = 1; i <= nu; ++i) {
    for (int j = 1; j <= nv; ++j) {
      const gp_Pnt p = bs->Pole(i, j);
      const double w = rational ? bs->Weight(i, j) : 1.0;
      for (const double c : {p.X() * w, p.Y() * w, p.Z() * w}) {
        out.push_back(' ');
        put_number(out, c);
      }
      if (rational) {
        out.push_back(' ');
        put_number(out, w);
      }
    }
  }
  put_flat_knots(out, bs->NbUKnots(), [&](int i) { return bs->UKnot(i); },
                 [&](int i) { return bs->UMultiplicity(i); });
  put_flat_knots(out, bs->NbVKnots(), [&](int i) { return bs->VKnot(i); },
                 [&](int i) { return bs->VMultiplicity(i); });
  return out;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_brep_description(const std::uint8_t* data,
                                                             std::size_t length,
                                                             std::uint8_t* output,
                                                             std::size_t capacity,
                                                             std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr ||
      (capacity != 0 && output == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape source;
  try {
    source = deserialize_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    TopoDS_Shape clean = BRepBuilderAPI_Copy(source, true, false).Shape();
    BRepTools::Clean(clean);
    const TopoDS_Shape converted = SeamSafeNurbsConvert(clean).Shape();
    const std::string bytes = serialize_shape(converted);
    const TopoDS_Shape s = deserialize_shape(reinterpret_cast<const std::uint8_t*>(bytes.data()),
                                             bytes.size());
    ShapeMap vmap, emap;
    map_shapes(s, TopAbs_VERTEX, vmap);
    map_shapes(s, TopAbs_EDGE, emap);
    double tol = 1e-7;
    std::vector<std::string> verts, edges, faces;
    for (int i = 1; i <= vmap.Extent(); ++i) {
      const TopoDS_Vertex v = TopoDS::Vertex(vmap.FindKey(i));
      const gp_Pnt p = BRep_Tool::Pnt(v);
      tol = std::max(tol, BRep_Tool::Tolerance(v));
      std::string line;
      put_number(line, p.X());
      line.push_back(' ');
      put_number(line, p.Y());
      line.push_back(' ');
      put_number(line, p.Z());
      verts.push_back(line);
    }
    std::vector<long> on_edge(static_cast<std::size_t>(emap.Extent()) + 1, -1);
    for (int i = 1; i <= emap.Extent(); ++i) {
      const TopoDS_Edge e = TopoDS::Edge(emap.FindKey(i));
      if (BRep_Tool::Degenerated(e)) continue;
      const TopoDS_Edge ef = TopoDS::Edge(e.Oriented(TopAbs_FORWARD));
      double first = 0.0, last = 0.0;
      BRep_Tool::Range(ef, first, last);
      double f = first, l = last;
      const Handle(Geom_Curve) curve = BRep_Tool::Curve(ef, f, l);
      if (curve.IsNull()) return kKernelFailure;
      const Handle(Geom_BSplineCurve) bs =
          GeomConvert::CurveToBSplineCurve(new Geom_TrimmedCurve(curve, first, last));
      const int v0 = vmap.FindIndex(TopExp::FirstVertex(ef)) - 1;
      const int v1 = vmap.FindIndex(TopExp::LastVertex(ef)) - 1;
      tol = std::max(tol, BRep_Tool::Tolerance(ef));
      on_edge[static_cast<std::size_t>(i)] = static_cast<long>(edges.size());
      edges.push_back(std::to_string(v0) + " " + std::to_string(v1) + " " + curve_text(bs, 3));
    }
    for (TopExp_Explorer exp(s, TopAbs_FACE); exp.More(); exp.Next()) {
      const TopoDS_Face face = TopoDS::Face(exp.Current());
      const int rev = face.Orientation() == TopAbs_REVERSED ? 1 : 0;
      const TopoDS_Face ff = TopoDS::Face(face.Oriented(TopAbs_FORWARD));
      const Handle(Geom_Surface) raw = BRep_Tool::Surface(ff);
      Handle(Geom_BSplineSurface) surf = Handle(Geom_BSplineSurface)::DownCast(raw);
      if (surf.IsNull()) surf = GeomConvert::SurfaceToBSplineSurface(raw);
      std::string text = std::to_string(rev) + "\n" + surface_text(surf);
      const TopoDS_Wire outer = BRepTools::OuterWire(ff);
      std::vector<TopoDS_Wire> wires = {outer};
      for (TopExp_Explorer w(ff, TopAbs_WIRE); w.More(); w.Next()) {
        const TopoDS_Wire wire = TopoDS::Wire(w.Current());
        if (!wire.IsSame(outer)) wires.push_back(wire);
      }
      text += "\n" + std::to_string(wires.size());
      for (std::size_t li = 0; li < wires.size(); ++li) {
        std::vector<std::string> trims;
        for (BRepTools_WireExplorer we(wires[li], ff); we.More(); we.Next()) {
          const TopoDS_Edge e = we.Current();
          double first = 0.0, last = 0.0;
          BRep_Tool::Range(e, first, last);
          double f = first, l = last;
          const Handle(Geom2d_Curve) c2 = BRep_Tool::CurveOnSurface(e, ff, f, l);
          if (c2.IsNull()) return kKernelFailure;
          const Handle(Geom2d_BSplineCurve) b2 =
              Geom2dConvert::CurveToBSplineCurve(new Geom2d_TrimmedCurve(c2, first, last));
          const bool reversed = e.Orientation() == TopAbs_REVERSED;
          if (reversed) b2->Reverse();
          if (BRep_Tool::Degenerated(e)) {
            const int vi = vmap.FindIndex(TopExp::FirstVertex(e)) - 1;
            trims.push_back("-1 0 " + std::to_string(vi) + " " + curve_text(b2, 2));
          } else {
            const int index = emap.FindIndex(e);
            if (index < 1 || on_edge[static_cast<std::size_t>(index)] < 0) return kKernelFailure;
            trims.push_back(std::to_string(on_edge[static_cast<std::size_t>(index)]) +
                            (reversed ? " 1 -1 " : " 0 -1 ") + curve_text(b2, 2));
          }
        }
        text += "\n" + std::string(li == 0 ? "1 " : "2 ") + std::to_string(trims.size());
        for (const std::string& trim : trims) text += "\n" + trim;
      }
      faces.push_back(text);
    }
    std::string out = "ONBREP 1\ntol ";
    put_number(out, std::max(tol, 1e-7));
    out += "\nvertices " + std::to_string(verts.size());
    for (const std::string& line : verts) out += "\n" + line;
    out += "\nedges " + std::to_string(edges.size());
    for (const std::string& line : edges) out += "\n" + line;
    out += "\nfaces " + std::to_string(faces.size());
    for (const std::string& line : faces) out += "\n" + line;
    out += "\n";
    return copy_serialized(out, output, capacity, required);
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.distance_to_shape / minimum_distance, batched so a caller ranking many points
// or sub-shapes deserializes the shape ONCE. Exact BRepExtrema distances; +inf where the
// query does not complete, as before.
namespace {
double point_distance(const TopoDS_Shape& shape, const double* p) {
  const TopoDS_Vertex v = BRepBuilderAPI_MakeVertex(gp_Pnt(p[0], p[1], p[2])).Vertex();
  BRepExtrema_DistShapeShape ext(v, shape);
  return ext.IsDone() ? ext.Value() : std::numeric_limits<double>::infinity();
}

// A few recently decoded distance targets, keyed by their EXACT bytes: repeated queries
// against one shape (picking, Trim, surface distance) skip BinTools decoding, which costs
// more than the query itself. A changed shape serializes to different bytes, so it is a
// different key and can never be served stale. Decoded shapes are only read. Each entry also
// keeps one point query whose target-side maps and bounding boxes OCCT reuses across
// LoadS1 + Perform (myIsInitS2), so a cached point distance skips re-boxing every face,
// edge and vertex; the answer is the same BRepExtrema computation.
struct DecodedDistanceShape {
  std::string bytes;
  TopoDS_Shape shape;
  std::mutex query_mutex;
  std::unique_ptr<BRepExtrema_DistShapeShape> query;  // built on first point query
};
using DecodedDistanceEntry = std::shared_ptr<DecodedDistanceShape>;
constexpr std::size_t kDecodedDistanceEntries = 64;
constexpr std::size_t kDecodedDistanceMaxBytes = 4u << 20;
std::mutex g_decoded_distance_mutex;
std::list<DecodedDistanceEntry> g_decoded_distance;  // most recently used first

DecodedDistanceEntry decoded_distance_entry(const std::uint8_t* data, std::size_t length) {
  {
    std::lock_guard<std::mutex> lock(g_decoded_distance_mutex);
    for (auto it = g_decoded_distance.begin(); it != g_decoded_distance.end(); ++it) {
      const std::string& key = (*it)->bytes;
      if (key.size() == length && std::memcmp(key.data(), data, length) == 0) {
        g_decoded_distance.splice(g_decoded_distance.begin(), g_decoded_distance, it);
        return g_decoded_distance.front();
      }
    }
  }
  auto entry = std::make_shared<DecodedDistanceShape>();
  entry->shape = deserialize_shape(data, length);
  if (length <= kDecodedDistanceMaxBytes) {
    entry->bytes.assign(reinterpret_cast<const char*>(data), length);
    std::lock_guard<std::mutex> lock(g_decoded_distance_mutex);
    g_decoded_distance.push_front(entry);
    while (g_decoded_distance.size() > kDecodedDistanceEntries) g_decoded_distance.pop_back();
  }
  return entry;
}

TopoDS_Shape decoded_distance_shape(const std::uint8_t* data, std::size_t length) {
  return decoded_distance_entry(data, length)->shape;
}

double cached_point_distance(DecodedDistanceShape& entry, const double* p) {
  const TopoDS_Vertex v = BRepBuilderAPI_MakeVertex(gp_Pnt(p[0], p[1], p[2])).Vertex();
  std::lock_guard<std::mutex> lock(entry.query_mutex);
  if (!entry.query) {
    entry.query = std::make_unique<BRepExtrema_DistShapeShape>();
    entry.query->LoadS2(entry.shape);
  }
  entry.query->LoadS1(v);
  return entry.query->Perform() ? entry.query->Value()
                                : std::numeric_limits<double>::infinity();
}
}  // namespace

// out[i] = distance from point i (xyz in points[3i..]) to `shape`.
extern "C" std::int32_t narwhal_occt_adapter_distances(const std::uint8_t* data,
                                                       std::size_t length,
                                                       const double* points, std::size_t count,
                                                       double* out) noexcept {
  if (data == nullptr || length == 0 || (count != 0 && (points == nullptr || out == nullptr))) {
    return kInvalidArgument;
  }
  DecodedDistanceEntry entry;
  try {
    entry = decoded_distance_entry(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    for (std::size_t i = 0; i < count; ++i) out[i] = cached_point_distance(*entry, points + 3 * i);
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// out[i * m + j] = distance from point i to the (j+1)-th unique face (kind 0) or edge (kind 1)
// of `shape`, in the unique-shape map order unique_faces / _unique_edges use; *required = m.
// kBufferTooSmall (with *required set) when `capacity` < count * m.
extern "C" std::int32_t narwhal_occt_adapter_subshape_distances(
    const std::uint8_t* data, std::size_t length, std::uint32_t kind, const double* points,
    std::size_t count, double* out, std::size_t capacity, std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || kind > 1 || required == nullptr ||
      (count != 0 && points == nullptr) || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap parts;
    map_shapes(shape, kind == 0 ? TopAbs_FACE : TopAbs_EDGE, parts);
    const std::size_t m = static_cast<std::size_t>(parts.Extent());
    *required = m;
    if (capacity < count * m) return kBufferTooSmall;
    for (std::size_t j = 0; j < m; ++j) {
      const TopoDS_Shape& part = parts.FindKey(static_cast<int>(j) + 1);
      for (std::size_t i = 0; i < count; ++i) out[i * m + j] = point_distance(part, points + 3 * i);
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// *out = exact minimum distance between two shapes (+inf when the query does not complete).
extern "C" std::int32_t narwhal_occt_adapter_minimum_distance(const std::uint8_t* a,
                                                              std::size_t a_length,
                                                              const std::uint8_t* b,
                                                              std::size_t b_length,
                                                              double* out) noexcept {
  if (a == nullptr || b == nullptr || a_length == 0 || b_length == 0 || out == nullptr) {
    return kInvalidArgument;
  }
  TopoDS_Shape left, right;
  try {
    left = decoded_distance_shape(a, a_length);
    right = decoded_distance_shape(b, b_length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    BRepExtrema_DistShapeShape query(left, right);
    query.Perform();
    *out = query.IsDone() ? query.Value() : std::numeric_limits<double>::infinity();
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.face_edge_descriptors: the edges of the face_index-th unique face of a copy of
// `shape` with BRepLib::EncodeRegularity applied at `angle` radians, in that face's
// TopExp_Explorer order.
// out[0] = unique face count, out[1] = unique edge count, then (edge id, flags) per edge with
// flags bit 0 = seam or degenerate, bit 1 = G1-or-better continuity between two distinct
// faces. *required = edge rows (0 when face_index is out of range; the header still says
// why); kBufferTooSmall when capacity < 2 + 2 * rows.
extern "C" std::int32_t narwhal_occt_adapter_face_edge_descriptors(
    const std::uint8_t* data, std::size_t length, std::uint32_t face_index, double angle,
    std::int64_t* out, std::size_t capacity, std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    const TopoDS_Shape copied = BRepBuilderAPI_Copy(shape, true).Shape();
    BRepLib::EncodeRegularity(copied, angle);
    ShapeMap faces, edges;
    map_shapes(copied, TopAbs_FACE, faces);
    map_shapes(copied, TopAbs_EDGE, edges);
    TopTools_IndexedDataMapOfShapeListOfShape ancestors;
    TopExp::MapShapesAndAncestors(copied, TopAbs_EDGE, TopAbs_FACE, ancestors);
    std::vector<std::int64_t> rows{faces.Extent(), edges.Extent()};
    if (face_index >= 1 && face_index <= static_cast<std::uint32_t>(faces.Extent())) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(static_cast<int>(face_index)));
      for (TopExp_Explorer it(face, TopAbs_EDGE); it.More(); it.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(it.Current());
        const int id = edges.FindIndex(edge);
        if (id < 1) continue;
        std::vector<TopoDS_Face> adjacent;
        if (ancestors.Contains(edge)) {
          for (const TopoDS_Shape& f : ancestors.FindFromKey(edge)) adjacent.push_back(TopoDS::Face(f));
        }
        bool seam = BRep_Tool::Degenerated(edge);
        for (const TopoDS_Face& f : adjacent) seam = seam || BRep_Tool::IsClosed(edge, f);
        std::vector<TopoDS_Face> distinct;
        for (const TopoDS_Face& f : adjacent) {
          bool seen = false;
          for (const TopoDS_Face& d : distinct) seen = seen || f.IsSame(d);
          if (!seen) distinct.push_back(f);
        }
        bool tangent = false;
        if (distinct.size() == 2) {
          switch (BRep_Tool::Continuity(edge, distinct[0], distinct[1])) {
            case GeomAbs_G1: case GeomAbs_G2: case GeomAbs_C1: case GeomAbs_C2:
            case GeomAbs_C3: case GeomAbs_CN: tangent = true; break;
            default: break;
          }
        }
        rows.push_back(id);
        rows.push_back((seam ? 1 : 0) | (tangent ? 2 : 0));
      }
    }
    *required = (rows.size() - 2) / 2;
    if (capacity < rows.size()) return kBufferTooSmall;
    std::memcpy(out, rows.data(), rows.size() * sizeof(std::int64_t));
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// The nearest face of `shape` to a point, the queries occt_backend made face by face through
// OCP: every unique face (unique_faces order) measured by its own BRepExtrema query from a
// vertex at `point`. *found = 0 when no face query completes. Modes:
//  0 nearest_face_radius: out = kind code, distance, foot[3], radius (NaN: none or a cone's
//    section, which is |foot - center|; +inf for a plane), center[3], axis[3], extras (0 none, 1 center + axis, 2 center only). Ties
//    within 1e-7 of the best prefer the first CURVED face.
//  1 nearest_face_frame: out = point[3], du[3], dv[3], normal[3] at ShapeAnalysis_Surface's
//    (u, v) of the foot on the first strictly nearest face; normal reversed on a REVERSED face.
//  2 closest_point_and_normal_on_shape: out = distance, foot[3], unit normal[3]; a strictly
//    nearer face replaces the best only if its foot projects onto the surface and its
//    normal is non-degenerate.
//  3 nearest_surface_frame: `out` as in mode 1, but at the closest point of the nearest
//    face's WHOLE surface, also outside its trims. Faces that share the nearest border tie
//    within 1e-7: of them the one whose whole surface is nearest wins (OURS).
//  4 evaluate_uv_pt: out = point[3] at (u, v), u, v, the underlying surface's domain u0, u1,
//    v0, v1 (the face's UV bounds where the surface is unbounded), distance, face index
//    (unique_faces order, 0-based), on the first strictly nearest face.
namespace {
struct FaceFoot {
  double distance;
  TopoDS_Face face;
  gp_Pnt foot;
  int index = 0;
};

// The closest point to `q` on the whole surface under a face, and its (u, v). A parameter
// without an end (plane, cylinder, cone, extrusion: all run at unit speed there) is cut to
// a range that is sure to hold it: it is no farther from `q` than the face's own foot.
// OURS: a cone is one cone, so the search stops at its apex.
bool whole_surface_foot(const FaceFoot& near, const TopoDS_Vertex& vertex,
                        const Handle(Geom_Surface)& surface, FaceFoot& found) {
  Standard_Real lo[2], hi[2], from[2], to[2];
  surface->Bounds(lo[0], hi[0], lo[1], hi[1]);
  BRepTools::UVBounds(near.face, from[0], to[0], from[1], to[1]);
  Bnd_Box box;
  BRepBndLib::Add(near.face, box);
  const double margin = 2.0 * near.distance + std::sqrt(box.SquareExtent()) + 1.0;
  const double middle = 0.5 * (from[1] + to[1]);
  for (int d = 0; d < 2; ++d) {
    if (Precision::IsInfinite(lo[d])) lo[d] = from[d] - margin;
    if (Precision::IsInfinite(hi[d])) hi[d] = to[d] + margin;
  }
  const GeomAdaptor_Surface adaptor(surface);
  if (adaptor.GetType() == GeomAbs_Cone) {
    const gp_Cone cone = adaptor.Cone();
    const double apex = -cone.RefRadius() / std::sin(cone.SemiAngle());
    if (middle > apex) {
      lo[1] = std::max(lo[1], apex);
    } else {
      hi[1] = std::min(hi[1], apex);
    }
  }
  BRepBuilderAPI_MakeFace whole(surface, lo[0], hi[0], lo[1], hi[1], 1e-7);
  if (!whole.IsDone()) return false;
  BRepExtrema_DistShapeShape ext(vertex, whole.Face());
  if (!ext.IsDone() || ext.NbSolution() < 1) return false;
  // The face's own foot is on the surface too.
  found = ext.Value() <= near.distance
              ? FaceFoot{ext.Value(), near.face, ext.PointOnShape2(1)}
              : near;
  return true;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_nearest_face(const std::uint8_t* data,
                                                          std::size_t length, std::uint32_t mode,
                                                          const double* point, double* out,
                                                          std::int32_t* found) noexcept {
  if (data == nullptr || length == 0 || mode > 4 || point == nullptr || out == nullptr ||
      found == nullptr) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    *found = 0;
    const TopoDS_Vertex vertex =
        BRepBuilderAPI_MakeVertex(gp_Pnt(point[0], point[1], point[2])).Vertex();
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    std::vector<FaceFoot> feet;
    for (int i = 1; i <= faces.Extent(); ++i) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(i));
      BRepExtrema_DistShapeShape ext(vertex, face);
      if (!ext.IsDone() || ext.NbSolution() < 1) continue;
      feet.push_back({ext.Value(), face, ext.PointOnShape2(1), i - 1});
    }
    if (mode == 4) {
      const FaceFoot* best = nullptr;
      for (const FaceFoot& f : feet) {
        if (best == nullptr || f.distance < best->distance) best = &f;
      }
      if (best == nullptr) return kOk;
      const Handle(Geom_Surface) surface = BRep_Tool::Surface(best->face);
      const double tol = std::max(BRep_Tool::Tolerance(best->face), 1e-7);
      const gp_Pnt2d uv = ShapeAnalysis_Surface(surface).ValueOfUV(best->foot, tol);
      double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
      surface->Bounds(u0, u1, v0, v1);
      if (Precision::IsInfinite(u0) || Precision::IsInfinite(u1) ||
          Precision::IsInfinite(v0) || Precision::IsInfinite(v1)) {
        BRepTools::UVBounds(best->face, u0, u1, v0, v1);
      }
      const gp_Pnt p = surface->Value(uv.X(), uv.Y());
      const double values[11] = {p.X(), p.Y(), p.Z(), uv.X(), uv.Y(), u0, u1, v0, v1,
                                 best->distance, static_cast<double>(best->index)};
      std::memcpy(out, values, sizeof(values));
      *found = 1;
      return kOk;
    }
    if (mode == 0) {
      if (feet.empty()) return kOk;
      double best = feet.front().distance;
      for (const FaceFoot& f : feet) best = std::min(best, f.distance);
      const FaceFoot* pick = nullptr;
      for (const FaceFoot& f : feet) {
        if (f.distance <= best + 1e-7 &&
            BRepAdaptor_Surface(f.face).GetType() != GeomAbs_Plane) {
          pick = &f;
          break;
        }
      }
      if (pick == nullptr) {
        for (const FaceFoot& f : feet) {
          if (f.distance <= best + 1e-7) {
            pick = &f;
            break;
          }
        }
      }
      const BRepAdaptor_Surface surf(pick->face);
      const gp_Pnt& q = pick->foot;
      std::fill(out, out + 13, 0.0);
      out[0] = static_cast<double>(surface_type_code(pick->face));
      out[1] = pick->distance;
      out[2] = q.X(); out[3] = q.Y(); out[4] = q.Z();
      out[5] = std::numeric_limits<double>::quiet_NaN();
      // The foot's projection onto an axis, computed as the Python glue did.
      auto on_axis = [&](const gp_Ax1& ax) {
        const gp_Pnt o = ax.Location();
        const gp_Dir u = ax.Direction();
        const double s = (q.X() - o.X()) * u.X() + (q.Y() - o.Y()) * u.Y() +
                         (q.Z() - o.Z()) * u.Z();
        out[6] = o.X() + s * u.X(); out[7] = o.Y() + s * u.Y(); out[8] = o.Z() + s * u.Z();
        out[9] = u.X(); out[10] = u.Y(); out[11] = u.Z();
        out[12] = 1;
      };
      switch (surf.GetType()) {
        case GeomAbs_Plane:
          out[5] = std::numeric_limits<double>::infinity();
          break;
        case GeomAbs_Cylinder:
          on_axis(surf.Cylinder().Axis());
          out[5] = surf.Cylinder().Radius();
          break;
        case GeomAbs_Cone: {
          // radius: the foot's distance from the axis, measured by the caller (NaN here)
          on_axis(surf.Cone().Axis());
          break;
        }
        case GeomAbs_Sphere: {
          const gp_Pnt c = surf.Sphere().Location();
          out[5] = surf.Sphere().Radius();
          out[6] = c.X(); out[7] = c.Y(); out[8] = c.Z();
          out[12] = 2;
          break;
        }
        default:
          break;
      }
      *found = 1;
      return kOk;
    }
    if (mode == 1 || mode == 3) {
      const FaceFoot* best = nullptr;
      for (const FaceFoot& f : feet) {
        if (best == nullptr || f.distance < best->distance) best = &f;
      }
      if (best == nullptr) return kOk;
      // BRep_Tool::Surface carries the face's placement, as BRepAdaptor_Surface does.
      const auto surface_of = [mode](const TopoDS_Face& face) {
        Handle(Geom_Surface) s = BRep_Tool::Surface(face);
        while (mode == 3 && s->IsKind(STANDARD_TYPE(Geom_RectangularTrimmedSurface))) {
          s = Handle(Geom_RectangularTrimmedSurface)::DownCast(s)->BasisSurface();
        }
        return s;
      };
      FaceFoot whole;
      if (mode == 3) {
        const double limit = best->distance + 1e-7;
        best = nullptr;
        for (const FaceFoot& f : feet) {
          FaceFoot foot;
          if (f.distance > limit) continue;
          if (!whole_surface_foot(f, vertex, surface_of(f.face), foot)) return kKernelFailure;
          if (best == nullptr || foot.distance < whole.distance) whole = foot;
          best = &whole;
        }
      }
      const Handle(Geom_Surface) surface = surface_of(best->face);
      const double tol = std::max(BRep_Tool::Tolerance(best->face), 1e-7);
      const gp_Pnt2d uv = ShapeAnalysis_Surface(surface).ValueOfUV(best->foot, tol);
      gp_Pnt p;
      gp_Vec du, dv;
      if (mode == 3) {
        surface->D1(uv.X(), uv.Y(), p, du, dv);
      } else {
        BRepAdaptor_Surface(best->face).D1(uv.X(), uv.Y(), p, du, dv);
      }
      gp_Vec n = du.Crossed(dv);
      if (best->face.Orientation() == TopAbs_REVERSED) n.Reverse();
      const double values[12] = {p.X(),  p.Y(),  p.Z(),  du.X(), du.Y(), du.Z(),
                                 dv.X(), dv.Y(), dv.Z(), n.X(),  n.Y(),  n.Z()};
      std::memcpy(out, values, sizeof(values));
      *found = 1;
      return kOk;
    }
    bool have = false;
    double best = 0.0;
    for (const FaceFoot& f : feet) {
      if (have && f.distance >= best) continue;
      const BRepAdaptor_Surface surf(f.face);
      const TopLoc_Location loc = f.face.Location();
      const gp_Pnt local =
          loc.IsIdentity() ? f.foot : f.foot.Transformed(loc.Transformation().Inverted());
      GeomAPI_ProjectPointOnSurf projection(local, surf.Surface().Surface());
      if (projection.NbPoints() < 1) continue;
      double u = 0.0, v = 0.0;
      projection.LowerDistanceParameters(u, v);
      gp_Pnt p;
      gp_Vec du, dv;
      surf.D1(u, v, p, du, dv);
      gp_Vec n = du.Crossed(dv);
      if (n.Magnitude() <= 1e-12) continue;
      n.Normalize();
      if (f.face.Orientation() == TopAbs_REVERSED) n.Reverse();
      have = true;
      best = f.distance;
      const double values[7] = {f.distance, f.foot.X(), f.foot.Y(), f.foot.Z(),
                                n.X(),      n.Y(),      n.Z()};
      std::memcpy(out, values, sizeof(values));
    }
    *found = have ? 1 : 0;
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.face_normal_samples (Dir): every unique face evaluated on its exact surface
// (BRepAdaptor_Surface::D1) at the grid u_fractions x v_fractions of its UV bounds. Samples
// outside the trims (IntTools_FClass2d at 1e-9, IN or ON kept) or with a degenerate normal
// are dropped; a REVERSED face's unit normal is reversed. out = face count F, then F row
// counts, then per row point[3], normal[3]. *required = 1 + F + 6 * rows (in f64s);
// kBufferTooSmall when capacity is less.
extern "C" std::int32_t narwhal_occt_adapter_face_normal_samples(
    const std::uint8_t* data, std::size_t length, const double* u_fractions, std::size_t nu,
    const double* v_fractions, std::size_t nv, double* out, std::size_t capacity,
    std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (nu != 0 && u_fractions == nullptr) ||
      (nv != 0 && v_fractions == nullptr) || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    std::vector<double> counts, rows;
    for (int i = 1; i <= faces.Extent(); ++i) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(i));
      double u0, u1, v0, v1;
      BRepTools::UVBounds(face, u0, u1, v0, v1);
      const BRepAdaptor_Surface surf(face);
      IntTools_FClass2d classifier(face, 1e-9);
      const bool reversed = face.Orientation() == TopAbs_REVERSED;
      std::size_t kept = 0;
      for (std::size_t a = 0; a < nu; ++a) {
        for (std::size_t b = 0; b < nv; ++b) {
          const double u = u0 + (u1 - u0) * u_fractions[a];
          const double v = v0 + (v1 - v0) * v_fractions[b];
          const TopAbs_State state = classifier.Perform(gp_Pnt2d(u, v));
          if (state != TopAbs_IN && state != TopAbs_ON) continue;
          gp_Pnt p;
          gp_Vec du, dv;
          surf.D1(u, v, p, du, dv);
          gp_Vec n = du.Crossed(dv);
          if (n.Magnitude() <= 1e-12) continue;
          n.Normalize();
          if (reversed) n.Reverse();
          rows.insert(rows.end(), {p.X(), p.Y(), p.Z(), n.X(), n.Y(), n.Z()});
          ++kept;
        }
      }
      counts.push_back(static_cast<double>(kept));
    }
    *required = 1 + counts.size() + rows.size();
    if (capacity < *required) return kBufferTooSmall;
    out[0] = static_cast<double>(counts.size());
    std::copy(counts.begin(), counts.end(), out + 1);
    std::copy(rows.begin(), rows.end(), out + 1 + counts.size());
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// DraftAngleAnalysis: the exact outward unit normal of face i < nf (TopExp::MapShapes order, as
// displayed) at each of its counts[i] points (the face's display vertices, on the surface):
// the point's (u, v) by ShapeAnalysis_Surface, then D1. At a pole or apex, where D1 is
// degenerate, (u, v) steps 1e-6 of the face's UV range toward its middle; a normal that is
// still undefined is written as (0, 0, 0). out holds 3 * points values.
extern "C" std::int32_t narwhal_occt_adapter_face_point_normals(
    const std::uint8_t* data, std::size_t length, const std::uint64_t* counts, std::size_t nf,
    const double* points, std::size_t n, double* out) noexcept {
  if (data == nullptr || length == 0 || counts == nullptr || nf == 0 || points == nullptr ||
      n == 0 || out == nullptr) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap faces;
    map_shapes(shape, TopAbs_FACE, faces);
    if (nf > static_cast<std::size_t>(faces.Extent())) return kInvalidArgument;
    std::size_t total = 0;
    for (std::size_t i = 0; i < nf; ++i) {
      if (counts[i] > n - total) return kInvalidArgument;
      total += static_cast<std::size_t>(counts[i]);
    }
    if (total != n) return kInvalidArgument;
    std::size_t at = 0;
    for (std::size_t i = 0; i < nf; ++i) {
      if (counts[i] == 0) continue;
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(static_cast<int>(i) + 1));
      double u0, u1, v0, v1;
      BRepTools::UVBounds(face, u0, u1, v0, v1);
      const BRepAdaptor_Surface surf(face);
      ShapeAnalysis_Surface locate(BRep_Tool::Surface(face));
      const bool reversed = face.Orientation() == TopAbs_REVERSED;
      for (std::uint64_t k = 0; k < counts[i]; ++k, ++at) {
        const gp_Pnt2d uv = locate.ValueOfUV(
            gp_Pnt(points[3 * at], points[3 * at + 1], points[3 * at + 2]),
            Precision::Confusion());
        double u = uv.X(), v = uv.Y();
        gp_Vec normal(0.0, 0.0, 0.0);
        for (int attempt = 0; attempt < 2; ++attempt) {
          gp_Pnt p;
          gp_Vec du, dv;
          surf.D1(u, v, p, du, dv);
          const gp_Vec cross = du.Crossed(dv);
          const double size = std::max(du.Magnitude(), dv.Magnitude());
          if (cross.Magnitude() > 1e-9 * size * size && cross.Magnitude() > 1e-12) {
            normal = cross.Normalized();
            break;
          }
          u += ((u0 + u1) / 2.0 - u) * 1e-6;
          v += ((v0 + v1) / 2.0 - v) * 1e-6;
        }
        if (reversed) normal.Reverse();
        out[3 * at] = normal.X();
        out[3 * at + 1] = normal.Y();
        out[3 * at + 2] = normal.Z();
      }
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// occt_backend.edge_chain's per-edge facts, in the unique-edge map order (edge k = row k-1):
// 15 values per edge = flags (1: seam or degenerate -- then the rest is zero), first and last
// vertex indices in the unique-vertex map (0 when absent), the curve's first and last points,
// and unit D1 tangents there ((0,0,0) when |D1| <= 1e-12). *required = edge count;
// kBufferTooSmall when capacity < 15 * count.
extern "C" std::int32_t narwhal_occt_adapter_edge_chain_records(
    const std::uint8_t* data, std::size_t length, double* out, std::size_t capacity,
    std::size_t* required) noexcept {
  if (data == nullptr || length == 0 || required == nullptr || (capacity != 0 && out == nullptr)) {
    return kInvalidArgument;
  }
  TopoDS_Shape shape;
  try {
    shape = decoded_distance_shape(data, length);
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    ShapeMap edges, vertices;
    map_shapes(shape, TopAbs_EDGE, edges);
    map_shapes(shape, TopAbs_VERTEX, vertices);
    TopTools_IndexedDataMapOfShapeListOfShape ancestors;
    TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, ancestors);
    const std::size_t count = static_cast<std::size_t>(edges.Extent());
    *required = count;
    if (capacity < 15 * count) return kBufferTooSmall;
    auto unit_tangent = [](const BRepAdaptor_Curve& curve, double u, double* t) {
      gp_Pnt p;
      gp_Vec d1;
      curve.D1(u, p, d1);
      const double n = d1.Magnitude();
      if (n <= 1e-12) {
        t[0] = t[1] = t[2] = 0.0;
      } else {
        t[0] = d1.X() / n;
        t[1] = d1.Y() / n;
        t[2] = d1.Z() / n;
      }
    };
    for (std::size_t k = 0; k < count; ++k) {
      double* row = out + 15 * k;
      std::fill(row, row + 15, 0.0);
      const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(static_cast<int>(k) + 1));
      bool seam = BRep_Tool::Degenerated(edge);
      if (!seam && ancestors.Contains(edge)) {
        for (const TopoDS_Shape& f : ancestors.FindFromKey(edge)) {
          if (BRep_Tool::IsClosed(edge, TopoDS::Face(f))) {
            seam = true;
            break;
          }
        }
      }
      if (seam) {
        row[0] = 1;
        continue;
      }
      const BRepAdaptor_Curve curve(edge);
      const double u0 = curve.FirstParameter(), u1 = curve.LastParameter();
      const TopoDS_Vertex v0 = TopExp::FirstVertex(edge, false);
      const TopoDS_Vertex v1 = TopExp::LastVertex(edge, false);
      row[1] = (!v0.IsNull() && vertices.Contains(v0)) ? vertices.FindIndex(v0) : 0;
      row[2] = (!v1.IsNull() && vertices.Contains(v1)) ? vertices.FindIndex(v1) : 0;
      const gp_Pnt p0 = curve.Value(u0), p1 = curve.Value(u1);
      row[3] = p0.X(); row[4] = p0.Y(); row[5] = p0.Z();
      row[6] = p1.X(); row[7] = p1.Y(); row[8] = p1.Z();
      unit_tangent(curve, u0, row + 9);
      unit_tangent(curve, u1, row + 12);
    }
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// One TopoDS_Compound holding `count` BinTools shapes, in order, as BinTools bytes (no
// triangulation). Each input is decoded on its own, so the parts share no sub-shapes.
extern "C" std::int32_t narwhal_occt_adapter_compound(
    const std::uint8_t* const* blobs, const std::size_t* lengths, const std::size_t count,
    std::uint8_t* output, const std::size_t capacity, std::size_t* required) noexcept {
  if (blobs == nullptr || lengths == nullptr || count == 0 || required == nullptr ||
      (capacity != 0 && output == nullptr)) {
    return kInvalidArgument;
  }
  *required = 0;
  TopoDS_Compound compound;
  BRep_Builder builder;
  builder.MakeCompound(compound);
  try {
    for (std::size_t i = 0; i < count; ++i) {
      if (blobs[i] == nullptr || lengths[i] == 0) return kInvalidArgument;
      builder.Add(compound, deserialize_shape(blobs[i], lengths[i]));
    }
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    return copy_serialized(serialize_shape(compound), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
