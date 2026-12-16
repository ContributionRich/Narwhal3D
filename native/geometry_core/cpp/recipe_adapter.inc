// Native recipe-tree replay (#234 A1). Included at the end of occt_adapter.cpp.
//
// Rust parses and validates the persisted recipe JSON and drives this executor in
// post-order. Each call pushes or combines exact OCCT shapes on a private stack. The
// operations mirror narwhal3d/kernel/occt_backend.py call-for-call (same OCCT 8.0.1
// binaries), so a replayed solid is the same exact geometry the Python kernel builds.
// No tessellation, no approximation, no silent fallback: any failure is reported.

#include <BOPAlgo_Options.hxx>
#include <BRepAlgoAPI_Common.hxx>
#include <BRepAlgoAPI_Cut.hxx>
#include <BRepBuilderAPI_GTransform.hxx>
#include <BRepLib.hxx>
#include <BRepPrimAPI_MakeSphere.hxx>
#include <BRepTools_ReShape.hxx>
#include <GeomConvert_SurfToAnaSurf.hxx>
#include <GeomLib_IsPlanarSurface.hxx>
#include <Geom_BSplineCurve.hxx>
#include <Geom_Plane.hxx>
#include <Geom_SurfaceOfLinearExtrusion.hxx>
#include <Geom_TrimmedCurve.hxx>
#include <OSD_Parallel.hxx>
#include <Precision.hxx>
#include <ShapeAlgo.hxx>
#include <ShapeBuild.hxx>
#include <ShapeFix_Shape.hxx>
#include <ShapeUpgrade_UnifySameDomain.hxx>
#include <TopoDS_Compound.hxx>
#include <TopoDS_Iterator.hxx>
#include <gp_Ax2.hxx>
#include <gp_Ax3.hxx>
#include <gp_GTrsf.hxx>
#include <gp_Mat.hxx>
#include <gp_Trsf.hxx>
#include <gp_XYZ.hxx>

namespace {

struct RecipeReplay {
  std::vector<TopoDS_Shape> stack;
  std::vector<TopoDS_Wire> wires;  // serialized profile curves, built before their consumer
  std::string serialized;
  bool beside_others = false;  // other replays run on other threads at the same time
  bool deferred = false;       // stopped at a step that may only run alone
};

std::size_t replay_count(const TopoDS_Shape& shape, const TopAbs_ShapeEnum kind) {
  NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> map;
  TopExp::MapShapes(shape, kind, map);
  return static_cast<std::size_t>(map.Extent());
}

bool replay_valid(const TopoDS_Shape& shape) {
  try {
    return BRepCheck_Analyzer(shape).IsValid();
  } catch (...) {
    return false;
  }
}

// occt_backend.unify: ShapeUpgrade_UnifySameDomain(shape, edges, faces, concat B-splines).
TopoDS_Shape replay_unify(const TopoDS_Shape& shape) {
  ShapeUpgrade_UnifySameDomain tool(shape, true, true, true);
  tool.Build();
  return tool.Shape();
}

// Whether replay_unify can reach GeomConvert_ApproxSurface, whose solver keeps its tables in
// process-wide storage. ShapeUpgrade_UnifySameDomain approximates only a surface that closes on
// itself without being periodic, is not already a B-spline, and carries at least two faces it
// merges. An extruded spline curve is never recognised as a cylinder there, so unless it is flat
// its faces merge only when they share one surface, as the pieces of a cut wall do. Any other
// such surface is assumed to qualify.
bool replay_unify_may_approximate(const TopoDS_Shape& shape) {
  NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  std::vector<const Geom_Surface*> walls;
  for (int index = 1; index <= faces.Extent(); ++index) {
    TopLoc_Location location;
    const Handle(Geom_Surface) stored =
        BRep_Tool::Surface(TopoDS::Face(faces.FindKey(index)), location);
    Handle(Geom_Surface) surface = stored;
    while (!surface.IsNull() && surface->IsKind(STANDARD_TYPE(Geom_RectangularTrimmedSurface))) {
      surface = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface)->BasisSurface();
    }
    if (surface.IsNull()) {
      return true;
    }
    if (surface->IsKind(STANDARD_TYPE(Geom_BSplineSurface)) ||
        ((!surface->IsUClosed() || surface->IsUPeriodic()) &&
         (!surface->IsVClosed() || surface->IsVPeriodic()))) {
      continue;
    }
    const Handle(Geom_SurfaceOfLinearExtrusion) wall =
        Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(surface);
    Handle(Geom_Curve) curve = wall.IsNull() ? Handle(Geom_Curve)() : wall->BasisCurve();
    while (!curve.IsNull() && curve->IsKind(STANDARD_TYPE(Geom_TrimmedCurve))) {
      curve = Handle(Geom_TrimmedCurve)::DownCast(curve)->BasisCurve();
    }
    if (curve.IsNull() || !curve->IsKind(STANDARD_TYPE(Geom_BSplineCurve)) ||
        GeomLib_IsPlanarSurface(surface, Precision::Confusion()).IsPlanar() ||
        std::find(walls.begin(), walls.end(), stored.get()) != walls.end()) {
      return true;
    }
    walls.push_back(stored.get());
  }
  return false;
}

// occt_backend._aligned_plane: re-axe a recognised plane along the B-spline's u direction.
Handle(Geom_Surface) replay_aligned_plane(const Handle(Geom_Surface)& ana,
                                          const Handle(Geom_BSplineSurface)& bs) {
  const Handle(Geom_Plane) plane = Handle(Geom_Plane)::DownCast(ana);
  if (plane.IsNull()) {
    return ana;
  }
  try {
    double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
    bs->Bounds(u0, u1, v0, v1);
    gp_Pnt p;
    gp_Vec du;
    gp_Vec dv;
    bs->D1(u0, v0, p, du, dv);
    const gp_Dir n = plane->Pln().Axis().Direction();
    if (du.Magnitude() <= 0.0 || n.IsParallel(gp_Dir(du), 1e-9)) {
      return ana;
    }
    return new Geom_Plane(gp_Ax3(p, n, gp_Dir(du)));
  } catch (...) {
    return ana;
  }
}

// occt_backend._recognise_faces with ANALYTIC_RECOGNITION_TOL.
TopoDS_Shape replay_recognise_faces(const TopoDS_Shape& shape, const double tol) {
  BRepTools_ReShape reshape;
  std::size_t changed = 0;
  NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  for (int index = 1; index <= faces.Extent(); ++index) {
    const TopoDS_Face face = TopoDS::Face(faces.FindKey(index));
    try {
      const Handle(Geom_BSplineSurface) bs =
          Handle(Geom_BSplineSurface)::DownCast(BRep_Tool::Surface(face));
      if (bs.IsNull()) {
        continue;
      }
      Handle(Geom_Surface) ana;
      try {
        ana = GeomConvert_SurfToAnaSurf(bs).ConvertToAnalytical(tol);
      } catch (...) {
        ana.Nullify();
      }
      if (ana.IsNull() || ana == bs) {
        continue;
      }
      ana = replay_aligned_plane(ana, bs);
      const TopoDS_Wire outer = BRepTools::OuterWire(face);
      BRepBuilderAPI_MakeFace make(ana, outer, true);
      for (TopExp_Explorer wires(face, TopAbs_WIRE); wires.More(); wires.Next()) {
        const TopoDS_Wire wire = TopoDS::Wire(wires.Current());
        if (!wire.IsSame(outer)) {
          make.Add(wire);
        }
      }
      if (!make.IsDone()) {
        continue;
      }
      ShapeFix_Shape fix(make.Face());
      fix.Perform();
      TopoDS_Face rebuilt = TopoDS::Face(fix.Shape());
      if (!replay_valid(rebuilt)) {
        continue;
      }
      if (face.Orientation() == TopAbs_REVERSED) {
        rebuilt = TopoDS::Face(rebuilt.Reversed());
      }
      reshape.Replace(face, rebuilt);
      ++changed;
    } catch (...) {
      continue;
    }
  }
  if (changed == 0) {
    return shape;
  }
  ShapeFix_Shape fix(reshape.Apply(shape));
  fix.Perform();
  const TopoDS_Shape out = fix.Shape();
  if (replay_valid(out) &&
      replay_count(out, TopAbs_SOLID) == replay_count(shape, TopAbs_SOLID)) {
    return out;
  }
  return shape;
}

template <typename Operation>
std::int32_t replay_guard(void* const context, Operation&& operation) noexcept {
  if (context == nullptr) {
    return kInvalidArgument;
  }
  try {
    return operation(*static_cast<RecipeReplay*>(context));
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (const std::invalid_argument&) {
    return kMalformedBrep;
  } catch (const std::exception&) {
    return kUnexpectedFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

}  // namespace

extern "C" void* narwhal_occt_adapter_replay_new() noexcept {
  try {
    return new RecipeReplay();
  } catch (...) {
    return nullptr;
  }
}

extern "C" void narwhal_occt_adapter_replay_free(void* const context) noexcept {
  delete static_cast<RecipeReplay*>(context);
}

extern "C" void narwhal_occt_adapter_replay_set_beside_others(void* const context) noexcept {
  static_cast<RecipeReplay*>(context)->beside_others = true;
}

extern "C" std::int32_t narwhal_occt_adapter_replay_deferred(const void* const context) noexcept {
  return static_cast<const RecipeReplay*>(context)->deferred ? 1 : 0;
}

// Run the OCCT initialisers that set process-wide data on first use without a guard, so that
// replays on several threads only ever read it. (TRACED: every other first-use write during
// the audited operations is a guarded C++ static or happens under OCCT's own lock.)
extern "C" std::int32_t narwhal_occt_adapter_replay_warm() noexcept {
  try {
    ShapeAlgo::Init();
    const BOPAlgo_Options loads_the_boolean_messages;
    OSD_Parallel::NbLogicalProcessors();
    return ShapeBuild::PlaneXOY().IsNull() || BRepLib::Plane().IsNull() ? kKernelFailure : kOk;
  } catch (...) {
    return kKernelFailure;
  }
}

// kind: 1 box(dx,dy,dz) 2 cylinder(r,h) 3 sphere(r) 4 cone(r1,r2,h) 5 torus(R,r)
//       6 axis cylinder(ox,oy,oz, dx,dy,dz, r,h)
extern "C" std::int32_t narwhal_occt_adapter_replay_primitive(
    void* const context, const std::uint32_t kind, const double* const p,
    const std::size_t count) noexcept {
  static constexpr std::size_t kArity[] = {0, 3, 2, 1, 3, 2, 8};
  if (kind == 0 || kind > 6 || p == nullptr || count != kArity[kind]) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    TopoDS_Shape shape;
    switch (kind) {
      case 1: shape = BRepPrimAPI_MakeBox(p[0], p[1], p[2]).Shape(); break;
      case 2: shape = BRepPrimAPI_MakeCylinder(p[0], p[1]).Shape(); break;
      case 3: shape = BRepPrimAPI_MakeSphere(p[0]).Shape(); break;
      case 4: shape = BRepPrimAPI_MakeCone(p[0], p[1], p[2]).Shape(); break;
      case 5: shape = BRepPrimAPI_MakeTorus(p[0], p[1]).Shape(); break;
      default: {
        const gp_Ax2 axis(gp_Pnt(p[0], p[1], p[2]), gp_Dir(p[3], p[4], p[5]));
        shape = BRepPrimAPI_MakeCylinder(axis, p[6], p[7]).Shape();
      }
    }
    if (shape.IsNull()) {
      return kKernelFailure;
    }
    replay.stack.push_back(shape);
    return kOk;
  });
}

extern "C" std::int32_t narwhal_occt_adapter_replay_bytes(
    void* const context, const std::uint8_t* const input, const std::size_t length) noexcept {
  if (input == nullptr || length == 0) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    replay.stack.push_back(deserialize_shape(input, length));
    return kOk;
  });
}

// op: 1 UNION (Fuse), 2 DIFFERENCE (Cut), 3 INTERSECTION (Common). Pops b then a.
extern "C" std::int32_t narwhal_occt_adapter_replay_boolean(
    void* const context, const std::uint32_t op, const std::uint32_t merge_coplanar) noexcept {
  if (op < 1 || op > 3 || merge_coplanar > 1) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.size() < 2) {
      return kInvalidArgument;
    }
    const TopoDS_Shape b = replay.stack.back();
    replay.stack.pop_back();
    const TopoDS_Shape a = replay.stack.back();
    replay.stack.pop_back();
    TopoDS_Shape result;
    bool done = false;
    if (op == 1) {
      BRepAlgoAPI_Fuse builder(a, b);
      builder.Build();
      done = builder.IsDone();
      if (done) result = builder.Shape();
    } else if (op == 2) {
      BRepAlgoAPI_Cut builder(a, b);
      builder.Build();
      done = builder.IsDone();
      if (done) result = builder.Shape();
    } else {
      BRepAlgoAPI_Common builder(a, b);
      builder.Build();
      done = builder.IsDone();
      if (done) result = builder.Shape();
    }
    if (!done || result.IsNull() || replay_count(result, TopAbs_SOLID) < 1) {
      return kKernelFailure;
    }
    if (merge_coplanar == 1 && replay.beside_others && replay_unify_may_approximate(result)) {
      replay.deferred = true;
      return kPolicyRefused;
    }
    if (merge_coplanar == 1) {
      // A unification failure must not lose the boolean: keep the exact raw result.
      try {
        const TopoDS_Shape unified = replay_unify(result);
        if (!unified.IsNull() && replay_valid(unified) &&
            replay_count(unified, TopAbs_SOLID) >= 1) {
          result = unified;
        }
      } catch (...) {
      }
    }
    replay.stack.push_back(result);
    return kOk;
  });
}

// Row-major affine 4x4 (validated by Rust). similarity: 1 = gp_Trsf, 0 = gp_GTrsf.
extern "C" std::int32_t narwhal_occt_adapter_replay_transform(
    void* const context, const double* const m, const std::uint32_t similarity,
    const std::uint32_t recognise, const double recognition_tolerance) noexcept {
  if (m == nullptr || similarity > 1 || recognise > 1) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.empty()) {
      return kInvalidArgument;
    }
    const TopoDS_Shape shape = replay.stack.back();
    TopoDS_Shape out;
    if (similarity == 1) {
      gp_Trsf trsf;
      trsf.SetValues(m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9], m[10], m[11]);
      BRepBuilderAPI_Transform builder(shape, trsf, true);
      builder.Build();
      if (!builder.IsDone()) {
        return kKernelFailure;
      }
      out = builder.Shape();
    } else {
      gp_GTrsf g;
      g.SetVectorialPart(gp_Mat(m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]));
      g.SetTranslationPart(gp_XYZ(m[3], m[7], m[11]));
      const TopoDS_Shape clean = BRepBuilderAPI_Copy(shape, true, false).Shape();
      BRepBuilderAPI_GTransform builder(clean, g, true);
      builder.Build();
      if (!builder.IsDone()) {
        return kKernelFailure;
      }
      out = builder.Shape();
      if (recognise == 1) {
        out = replay_recognise_faces(out, recognition_tolerance);
      }
    }
    if (out.IsNull()) {
      return kKernelFailure;
    }
    replay.stack.back() = out;
    return kOk;
  });
}

namespace {

TopoDS_Shape replay_reverse_edge(const TopoDS_Edge& edge) {
  if (BRep_Tool::Degenerated(edge)) {
    return TopoDS::Edge(edge.Reversed());
  }
  double first = 0.0;
  double last = 0.0;
  const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
  if (curve.IsNull()) {
    throw std::runtime_error("edge has no 3D curve");
  }
  if (edge.Orientation() == TopAbs_REVERSED) {
    BRepBuilderAPI_MakeEdge make(curve, first, last);
    if (!make.IsDone()) {
      throw std::runtime_error("could not rebuild reversed edge");
    }
    return make.Edge();
  }
  const Handle(Geom_Curve) reversed = curve->Reversed();
  const double rev_first = curve->ReversedParameter(last);
  const double rev_last = curve->ReversedParameter(first);
  BRepBuilderAPI_MakeEdge make(reversed, rev_first, rev_last);
  if (!make.IsDone()) {
    throw std::runtime_error("could not build reversed edge");
  }
  return make.Edge();
}

TopoDS_Shape replay_reverse_wire(const TopoDS_Wire& wire) {
  std::vector<TopoDS_Edge> edges;
  for (BRepTools_WireExplorer explorer(wire); explorer.More(); explorer.Next()) {
    edges.push_back(explorer.Current());
  }
  if (edges.empty()) {
    throw std::runtime_error("wire has no edges");
  }
  BRepBuilderAPI_MakeWire make;
  for (auto it = edges.rbegin(); it != edges.rend(); ++it) {
    make.Add(TopoDS::Edge(replay_reverse_edge(*it)));
    if (!make.IsDone()) {
      throw std::runtime_error("could not build reversed wire");
    }
  }
  return make.Wire();
}

constexpr std::uint32_t kReverseRefusalNone = 0;
constexpr std::uint32_t kReverseRefusalNullShape = 1;
constexpr std::uint32_t kReverseRefusalClosedSolid = 2;
constexpr std::uint32_t kReverseRefusalClosedShell = 3;
constexpr std::uint32_t kReverseRefusalEmptyCompound = 4;
constexpr std::uint32_t kReverseRefusalUnsupportedTopology = 5;

}  // namespace

// Reverse an open surface/polysurface (TopoDS_Shape::Reversed) or curve (Geom_Curve::Reversed).
// Closed solids, closed shells, and unsupported topologies are refused with kPolicyRefused
// and a named reason code in `*reason`.
extern "C" std::int32_t narwhal_occt_adapter_replay_reverse(
    void* const context, std::uint32_t* const reason) noexcept {
  if (reason != nullptr) {
    *reason = kReverseRefusalNone;
  }
  const auto refuse_with = [reason](const std::uint32_t code) {
    if (reason != nullptr) {
      *reason = code;
    }
    return kPolicyRefused;
  };
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.empty()) {
      return kInvalidArgument;
    }
    const TopoDS_Shape shape = replay.stack.back();
    if (shape.IsNull()) {
      return refuse_with(kReverseRefusalNullShape);
    }
    const TopAbs_ShapeEnum kind = shape.ShapeType();
    if (kind == TopAbs_SOLID || kind == TopAbs_COMPSOLID ||
        replay_count(shape, TopAbs_SOLID) > 0) {
      return refuse_with(kReverseRefusalClosedSolid);
    }
    TopoDS_Shape out;
    if (kind == TopAbs_EDGE) {
      out = replay_reverse_edge(TopoDS::Edge(shape));
    } else if (kind == TopAbs_WIRE) {
      out = replay_reverse_wire(TopoDS::Wire(shape));
    } else if (kind == TopAbs_FACE || kind == TopAbs_SHELL) {
      if (kind == TopAbs_SHELL && TopoDS::Shell(shape).Closed()) {
        return refuse_with(kReverseRefusalClosedShell);
      }
      out = shape.Reversed();
    } else if (kind == TopAbs_COMPOUND) {
      const std::size_t faces = replay_count(shape, TopAbs_FACE);
      const std::size_t edges = replay_count(shape, TopAbs_EDGE);
      if (faces > 0) {
        for (TopExp_Explorer exp(shape, TopAbs_SHELL); exp.More(); exp.Next()) {
          if (TopoDS::Shell(exp.Current()).Closed()) {
            return refuse_with(kReverseRefusalClosedShell);
          }
        }
        out = shape.Reversed();
      } else if (edges > 0) {
        BRep_Builder builder;
        TopoDS_Compound comp;
        builder.MakeCompound(comp);
        for (TopoDS_Iterator it(shape); it.More(); it.Next()) {
          const TopoDS_Shape child = it.Value();
          if (child.ShapeType() == TopAbs_EDGE) {
            builder.Add(comp, replay_reverse_edge(TopoDS::Edge(child)));
          } else if (child.ShapeType() == TopAbs_WIRE) {
            builder.Add(comp, replay_reverse_wire(TopoDS::Wire(child)));
          } else {
            return refuse_with(kReverseRefusalUnsupportedTopology);
          }
        }
        out = comp;
      } else {
        return refuse_with(kReverseRefusalEmptyCompound);
      }
    } else {
      return refuse_with(kReverseRefusalUnsupportedTopology);
    }
    if (out.IsNull()) {
      return kKernelFailure;
    }
    replay.stack.back() = out;
    return kOk;
  });
}

// Test inspection: unit normal at the midpoint of the first face's UV parameter range
// (taking face orientation into account) and orientation sign (+1 forward, -1 reversed).
extern "C" std::int32_t narwhal_occt_adapter_inspect_face_mid_normal(
    const std::uint8_t* const input, const std::size_t length, double* const normal_xyz,
    std::int32_t* const orientation) noexcept {
  if (input == nullptr || length == 0 || normal_xyz == nullptr || orientation == nullptr) {
    return kInvalidArgument;
  }
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    TopExp_Explorer exp(shape, TopAbs_FACE);
    if (!exp.More()) {
      return kInvalidArgument;
    }
    const TopoDS_Face face = TopoDS::Face(exp.Current());
    double u0 = 0.0;
    double u1 = 0.0;
    double v0 = 0.0;
    double v1 = 0.0;
    BRepTools::UVBounds(face, u0, u1, v0, v1);
    gp_Pnt point;
    gp_Vec normal;
    BRepGProp_Face(face).Normal(0.5 * (u0 + u1), 0.5 * (v0 + v1), point, normal);
    if (normal.Magnitude() <= 1.0e-12) {
      return kKernelFailure;
    }
    normal.Normalize();
    normal_xyz[0] = normal.X();
    normal_xyz[1] = normal.Y();
    normal_xyz[2] = normal.Z();
    *orientation = face.Orientation() == TopAbs_REVERSED ? -1 : 1;
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Test inspection: oriented start and end points of the first edge ({sx, sy, sz, ex, ey, ez}).
extern "C" std::int32_t narwhal_occt_adapter_inspect_edge_endpoints(
    const std::uint8_t* const input, const std::size_t length, double* const endpoints_xyz) noexcept {
  if (input == nullptr || length == 0 || endpoints_xyz == nullptr) {
    return kInvalidArgument;
  }
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    TopExp_Explorer exp(shape, TopAbs_EDGE);
    if (!exp.More()) {
      return kInvalidArgument;
    }
    const TopoDS_Edge edge = TopoDS::Edge(exp.Current());
    const BRepAdaptor_Curve adaptor(edge);
    gp_Pnt p_start = adaptor.Value(adaptor.FirstParameter());
    gp_Pnt p_end = adaptor.Value(adaptor.LastParameter());
    if (edge.Orientation() == TopAbs_REVERSED) {
      const gp_Pnt tmp = p_start;
      p_start = p_end;
      p_end = tmp;
    }
    endpoints_xyz[0] = p_start.X();
    endpoints_xyz[1] = p_start.Y();
    endpoints_xyz[2] = p_start.Z();
    endpoints_xyz[3] = p_end.X();
    endpoints_xyz[4] = p_end.Y();
    endpoints_xyz[5] = p_end.Z();
    return kOk;
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Test fixtures for reverse contract tests: kind 0 = open edge, kind 1 = closed shell.
extern "C" std::int32_t narwhal_occt_adapter_make_reverse_fixture(
    const std::uint32_t kind, std::uint8_t* const output, const std::size_t capacity,
    std::size_t* const required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) {
    return kInvalidArgument;
  }
  *required = 0;
  try {
    TopoDS_Shape shape;
    if (kind == 0U) {
      BRepBuilderAPI_MakeEdge make(gp_Pnt(1.0, 2.0, 3.0), gp_Pnt(7.0, -4.0, 5.0));
      if (!make.IsDone()) {
        return kKernelFailure;
      }
      shape = make.Edge();
    } else if (kind == 1U) {
      const TopoDS_Shape box = BRepPrimAPI_MakeBox(2.0, 2.0, 2.0).Shape();
      TopExp_Explorer exp(box, TopAbs_SHELL);
      if (!exp.More()) {
        return kKernelFailure;
      }
      shape = TopoDS::Shell(exp.Current());
    } else {
      return kInvalidArgument;
    }
    return copy_serialized(serialize_shape(shape), output, capacity, required);
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

// Serialize the single remaining shape (cached, so a second call only copies).
extern "C" std::int32_t narwhal_occt_adapter_replay_finish(
    void* const context, std::uint8_t* const output, const std::size_t capacity,
    std::size_t* const required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) {
    return kInvalidArgument;
  }
  *required = 0;
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.size() != 1) {
      return kInvalidArgument;
    }
    if (replay.serialized.empty()) {
      replay.serialized = serialize_shape(replay.stack.back());
    }
    return copy_serialized(replay.serialized, output, capacity, required);
  });
}
