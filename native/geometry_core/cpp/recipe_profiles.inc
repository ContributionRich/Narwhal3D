// Native recipe replay: serialized profile curves and the solids built from them.
#include <BRepAlgoAPI_Section.hxx>
#include <BRepAlgoAPI_Common.hxx>
#include <BRep_Builder.hxx>
#include <ElSLib.hxx>
#include <TopoDS_Compound.hxx>
#include <gp_Pln.hxx>
#include <BRepLib.hxx>
// Native ports of occt_backend.wire_from_curve / wire_from_curves / make_extrusion(_ex) /
// make_prism / make_revolve / face_from_curve_loops (make_extrusion(_ex) and make_revolve are retired in Python). Included after recipe_adapter.inc.

#include <BRepAlgoAPI_Check.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <BRepBndLib.hxx>
#include <BRepBuilderAPI_FindPlane.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepBuilderAPI_Sewing.hxx>
#include <BRepCheck_Shell.hxx>
#include <BRepExtrema_DistShapeShape.hxx>
#include <BRepOffsetAPI_ThruSections.hxx>
#include <BRepOffsetAPI_MakeDraft.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <BRepPrimAPI_MakeRevol.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <Bnd_Box.hxx>
#include <Geom_Plane.hxx>
#include <GeomAbs_SurfaceType.hxx>
#include <GeomAbs_Shape.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeUpgrade_ShapeDivideContinuity.hxx>
#include <TColgp_Array1OfPnt.hxx>
#include <TopTools_ListOfShape.hxx>
#include <TopoDS_Compound.hxx>
#include <gp_Ax1.hxx>
#include <gp_Vec.hxx>

namespace {

double replay_volume(const TopoDS_Shape& shape) {
  GProp_GProps props;
  BRepGProp::VolumeProperties(shape, props, 1e-13);
  return props.Mass();
}

// occt_backend.is_airtight
bool replay_airtight(const TopoDS_Shape& shape) {
  if (!replay_valid(shape) || replay_count(shape, TopAbs_SOLID) != 1) {
    return false;
  }
  for (TopExp_Explorer shells(shape, TopAbs_SHELL); shells.More(); shells.Next()) {
    try {
      const TopoDS_Shell shell = TopoDS::Shell(shells.Current());
      if (!shell.Closed() && BRepCheck_Shell(shell).Closed() != BRepCheck_NoError) {
        return false;
      }
    } catch (...) {
      return false;
    }
  }
  return true;
}

// occt_backend.extrusion_kink_parameters: exact interior G1 breaks (1 degree),
// plus tangent-continuous interior span joints (mult >= max(1, degree - 1)) when
// split_at_tangents is true (extrusion_kinks == 2).
std::vector<double> replay_kink_parameters(const Handle(Geom_BSplineCurve)& curve,
                                           const bool split_at_tangents) {
  const double angle = M_PI / 180.0;
  const int degree = curve->Degree();
  const int min_tangent_mult = (degree > 1) ? (degree - 1) : 1;
  auto one_sided = [&](const double u, const int first, const int last, const bool left) {
    for (int order = 1; order <= degree; ++order) {
      gp_Vec tangent = curve->LocalDN(u, first, last, order);
      if (tangent.Magnitude() > 0.0) {
        if (left && order % 2 == 0) {
          tangent.Reverse();
        }
        return tangent;
      }
    }
    throw std::runtime_error("extrusion profile has an undefined tangent");
  };
  std::vector<double> out;
  for (int i = 2; i < curve->NbKnots(); ++i) {
    const double u = curve->Knot(i);
    if (!(curve->FirstParameter() < u && u < curve->LastParameter())) {
      continue;
    }
    const gp_Vec left = one_sided(u, i - 1, i, true);
    const gp_Vec right = one_sided(u, i, i + 1, false);
    const bool is_kink = left.Angle(right) >= angle;
    const bool is_tangent_joint =
        split_at_tangents && !is_kink && curve->Multiplicity(i) >= min_tangent_mult;
    if ((is_kink || is_tangent_joint) &&
        (out.empty() || std::abs(u - out.back()) > 1e-12)) {
      out.push_back(u);
    }
  }
  return out;
}

RecipeReplay& replay_of(void* const context) {
  return *static_cast<RecipeReplay*>(context);
}

TopoDS_Wire pop_wire(RecipeReplay& replay) {
  if (replay.wires.empty()) {
    throw std::invalid_argument("no profile wire");
  }
  const TopoDS_Wire wire = replay.wires.back();
  replay.wires.pop_back();
  return wire;
}

TopoDS_Shape pop_shape(RecipeReplay& replay) {
  if (replay.stack.empty()) {
    throw std::invalid_argument("no operand shape");
  }
  const TopoDS_Shape shape = replay.stack.back();
  replay.stack.pop_back();
  return shape;
}

TopoDS_Shape translated(const TopoDS_Shape& shape, const double* d, const double factor) {
  gp_Trsf t;
  t.SetTranslation(gp_Vec(factor * d[0], factor * d[1], factor * d[2]));
  return BRepBuilderAPI_Transform(shape, t, true).Shape();
}

}  // namespace

// circle: v = center(3), normal(3), radius
extern "C" std::int32_t narwhal_occt_adapter_replay_wire_circle(void* const context,
                                                                const double* const v) noexcept {
  if (v == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const gp_Ax2 ax(gp_Pnt(v[0], v[1], v[2]), gp_Dir(v[3], v[4], v[5]));
    const TopoDS_Edge edge = BRepBuilderAPI_MakeEdge(new Geom_Circle(ax, v[6])).Edge();
    replay.wires.push_back(BRepBuilderAPI_MakeWire(edge).Wire());
    return kOk;
  });
}

// arc: v = center(3), normal(3), xaxis(3), radius, start, end
extern "C" std::int32_t narwhal_occt_adapter_replay_wire_arc(void* const context,
                                                             const double* const v) noexcept {
  if (v == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const gp_Ax2 ax(gp_Pnt(v[0], v[1], v[2]), gp_Dir(v[3], v[4], v[5]), gp_Dir(v[6], v[7], v[8]));
    const Handle(Geom_Circle) circle = new Geom_Circle(ax, v[9]);
    const Handle(Geom_TrimmedCurve) trimmed = new Geom_TrimmedCurve(circle, v[10], v[11]);
    replay.wires.push_back(BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(trimmed).Edge()).Wire());
    return kOk;
  });
}

// polygon through `count` points (closing duplicate already removed by Rust).
extern "C" std::int32_t narwhal_occt_adapter_replay_wire_polygon(
    void* const context, const double* const points, const std::size_t count,
    const std::uint32_t closed) noexcept {
  if (points == nullptr || count == 0 || closed > 1) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    BRepBuilderAPI_MakePolygon poly;
    for (std::size_t i = 0; i < count; ++i) {
      poly.Add(gp_Pnt(points[3 * i], points[3 * i + 1], points[3 * i + 2]));
    }
    if (closed == 1) {
      poly.Close();
    }
    replay.wires.push_back(poly.Wire());
    return kOk;
  });
}

// Non-periodic rational B-spline from rhino3dm data (knot arrays already folded by Rust).
extern "C" std::int32_t narwhal_occt_adapter_replay_wire_bspline(
    void* const context, const double* const poles, const double* const weights,
    const std::size_t pole_count, const double* const knots, const std::int32_t* const mults,
    const std::size_t knot_count, const std::int32_t degree, const std::uint32_t kinks) noexcept {
  if (poles == nullptr || weights == nullptr || knots == nullptr || mults == nullptr ||
      pole_count == 0 || knot_count == 0 || kinks > 2) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    TColgp_Array1OfPnt pa(1, static_cast<int>(pole_count));
    TColStd_Array1OfReal wa(1, static_cast<int>(pole_count));
    for (std::size_t i = 0; i < pole_count; ++i) {
      pa.SetValue(static_cast<int>(i) + 1, gp_Pnt(poles[3 * i], poles[3 * i + 1], poles[3 * i + 2]));
      wa.SetValue(static_cast<int>(i) + 1, weights[i]);
    }
    TColStd_Array1OfReal ka(1, static_cast<int>(knot_count));
    TColStd_Array1OfInteger ma(1, static_cast<int>(knot_count));
    for (std::size_t i = 0; i < knot_count; ++i) {
      ka.SetValue(static_cast<int>(i) + 1, knots[i]);
      ma.SetValue(static_cast<int>(i) + 1, mults[i]);
    }
    const Handle(Geom_BSplineCurve) curve = new Geom_BSplineCurve(pa, wa, ka, ma, degree, false);
    if (kinks == 1 || kinks == 2) {
      std::vector<double> parameters{curve->FirstParameter()};
      const std::vector<double> breaks = replay_kink_parameters(curve, kinks == 2);
      parameters.insert(parameters.end(), breaks.begin(), breaks.end());
      parameters.push_back(curve->LastParameter());
      if (parameters.size() > 2) {
        BRepBuilderAPI_MakeWire maker;
        for (std::size_t i = 0; i + 1 < parameters.size(); ++i) {
          maker.Add(BRepBuilderAPI_MakeEdge(curve, parameters[i], parameters[i + 1]).Edge());
        }
        if (!maker.IsDone()) {
          return kKernelFailure;
        }
        replay.wires.push_back(maker.Wire());
        return kOk;
      }
    }
    replay.wires.push_back(BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(curve).Edge()).Wire());
    return kOk;
  });
}

// occt_backend.wire_from_curves: the last `count` wires' edges, in order, as one wire.
extern "C" std::int32_t narwhal_occt_adapter_replay_wire_join(void* const context,
                                                              const std::size_t count) noexcept {
  if (count == 0) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < count) return kInvalidArgument;
    const std::size_t first = replay.wires.size() - count;
    BRepBuilderAPI_MakeWire maker;
    for (std::size_t i = first; i < replay.wires.size(); ++i) {
      for (TopExp_Explorer edges(replay.wires[i], TopAbs_EDGE); edges.More(); edges.Next()) {
        maker.Add(TopoDS::Edge(edges.Current()));
      }
    }
    if (!maker.IsDone()) {
      return kKernelFailure;
    }
    replay.wires.resize(first);
    replay.wires.push_back(maker.Wire());
    return kOk;
  });
}

// mode 0: plain extrusion (face of the closed profile). mode 1: extrusion with options, without
// draft (face when closed && solid, else the wire; `both` = BothSides).
extern "C" std::int32_t narwhal_occt_adapter_replay_extrusion(
    void* const context, const double* const d, const std::uint32_t mode,
    const std::uint32_t both, const std::uint32_t solid) noexcept {
  if (d == nullptr || mode > 1 || both > 1 || solid > 1) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire wire = pop_wire(replay);
    TopoDS_Shape out;
    if (mode == 0) {
      const TopoDS_Face face = BRepBuilderAPI_MakeFace(wire, true).Face();
      BRepPrimAPI_MakePrism builder(face, gp_Vec(d[0], d[1], d[2]));
      builder.Build();
      if (!builder.IsDone()) return kKernelFailure;
      out = builder.Shape();
    } else {
      TopoDS_Shape base = wire;
      if (wire.Closed() && solid == 1) {
        try {
          BRepBuilderAPI_MakeFace make(wire, true);
          if (make.IsDone()) base = make.Face();
        } catch (...) {
        }
      }
      double v[3] = {d[0], d[1], d[2]};
      if (both == 1) {
        base = translated(base, d, -1.0);
        for (double& x : v) x *= 2.0;
      }
      BRepPrimAPI_MakePrism builder(base, gp_Vec(v[0], v[1], v[2]));
      builder.Build();
      if (!builder.IsDone()) return kKernelFailure;
      out = builder.Shape();
    }
    replay.stack.push_back(out);
    return kOk;
  });
}

namespace {

constexpr std::uint32_t kPlanarLoopValid = 0;
constexpr std::uint32_t kPlanarLoopHoleCrossesOuter = 1;
constexpr std::uint32_t kPlanarLoopHoleTouchesOuter = 2;
constexpr std::uint32_t kPlanarLoopHoleOutsideOuter = 3;
constexpr std::uint32_t kPlanarLoopHolesIntersect = 4;
constexpr std::uint32_t kPlanarLoopHoleInsideHole = 5;
constexpr std::uint32_t kPlanarLoopHoleNotCoplanar = 6;
constexpr std::uint32_t kPlanarLoopInvalid = 7;

double replay_plane_distance(const gp_Pln& plane, const gp_Pnt& p) {
  const gp_Pnt o = plane.Location();
  const gp_Dir n = plane.Axis().Direction();
  return std::abs((p.X() - o.X()) * n.X() + (p.Y() - o.Y()) * n.Y() + (p.Z() - o.Z()) * n.Z());
}

std::vector<gp_Pnt> replay_wire_sample_points(const TopoDS_Wire& wire) {
  std::vector<gp_Pnt> pts;
  for (TopExp_Explorer v(wire, TopAbs_VERTEX); v.More(); v.Next()) {
    pts.push_back(BRep_Tool::Pnt(TopoDS::Vertex(v.Current())));
  }
  for (TopExp_Explorer e(wire, TopAbs_EDGE); e.More(); e.Next()) {
    const BRepAdaptor_Curve curve(TopoDS::Edge(e.Current()));
    const double t0 = curve.FirstParameter();
    const double t1 = curve.LastParameter();
    if (std::isfinite(t0) && std::isfinite(t1) && t1 > t0) {
      pts.push_back(curve.Value(t0 + 0.25 * (t1 - t0)));
      pts.push_back(curve.Value(t0 + 0.50 * (t1 - t0)));
      pts.push_back(curve.Value(t0 + 0.75 * (t1 - t0)));
    }
  }
  return pts;
}

bool replay_wire_representative_point(const TopoDS_Wire& wire, gp_Pnt& out) {
  for (TopExp_Explorer v(wire, TopAbs_VERTEX); v.More(); v.Next()) {
    out = BRep_Tool::Pnt(TopoDS::Vertex(v.Current()));
    return true;
  }
  for (TopExp_Explorer e(wire, TopAbs_EDGE); e.More(); e.Next()) {
    const BRepAdaptor_Curve curve(TopoDS::Edge(e.Current()));
    const double t0 = curve.FirstParameter();
    const double t1 = curve.LastParameter();
    if (std::isfinite(t0) && std::isfinite(t1) && t1 > t0) {
      out = curve.Value(0.5 * (t0 + t1));
      return true;
    }
  }
  return false;
}

// Validate planar-face outer/hole wire relations (#495).
// Refuses holes that cross, touch, or lie outside the outer boundary, holes that
// intersect or touch each other, holes nested inside another hole, or off-plane holes.
// Returns kOk immediately when there are no holes (zero overhead on single-loop faces).
std::int32_t validate_planar_face_loops(const TopoDS_Wire& outer,
                                        const std::vector<TopoDS_Wire>& holes,
                                        std::uint32_t* const reason) {
  if (reason != nullptr) *reason = kPlanarLoopValid;
  if (holes.empty()) return kOk;

  auto refuse_loop = [&](const std::uint32_t code) -> std::int32_t {
    if (reason != nullptr) *reason = code;
    return kPolicyRefused;
  };

  BRepBuilderAPI_MakeFace outer_make(outer, true);
  if (!outer_make.IsDone()) return kKernelFailure;
  ShapeFix_Face outer_fix(outer_make.Face());
  outer_fix.FixOrientation();
  outer_fix.Perform();
  const TopoDS_Face outer_face = outer_fix.Face();
  const BRepAdaptor_Surface outer_surf(outer_face, false);
  if (outer_surf.GetType() != GeomAbs_Plane) {
    return refuse_loop(kPlanarLoopInvalid);
  }
  const gp_Pln plane = outer_surf.Plane();
  const double outer_tol = std::max(
      Precision::Confusion(),
      std::max(BRep_Tool::MaxTolerance(outer, TopAbs_VERTEX),
               BRep_Tool::MaxTolerance(outer, TopAbs_EDGE)));

  std::vector<gp_Pnt> hole_reps;
  hole_reps.reserve(holes.size());
  std::vector<double> hole_tols;
  hole_tols.reserve(holes.size());

  for (const TopoDS_Wire& hole : holes) {
    const double hole_tol = std::max(
        Precision::Confusion(),
        std::max(BRep_Tool::MaxTolerance(hole, TopAbs_VERTEX),
                 BRep_Tool::MaxTolerance(hole, TopAbs_EDGE)));
    const double tol = std::max(outer_tol, hole_tol);
    hole_tols.push_back(hole_tol);

    gp_Pnt rep;
    if (!replay_wire_representative_point(hole, rep)) {
      return refuse_loop(kPlanarLoopInvalid);
    }
    hole_reps.push_back(rep);

    const std::vector<gp_Pnt> samples = replay_wire_sample_points(hole);
    if (samples.empty()) {
      return refuse_loop(kPlanarLoopInvalid);
    }
    for (const gp_Pnt& pt : samples) {
      if (replay_plane_distance(plane, pt) > tol) {
        return refuse_loop(kPlanarLoopHoleNotCoplanar);
      }
    }

    BRepExtrema_DistShapeShape dist_outer(outer, hole);
    dist_outer.Perform();
    if (!dist_outer.IsDone() || dist_outer.NbSolution() <= 0 ||
        !std::isfinite(dist_outer.Value())) {
      return refuse_loop(kPlanarLoopInvalid);
    }
    if (dist_outer.Value() <= tol) {
      bool has_outside = false;
      for (const gp_Pnt& pt : samples) {
        BRepClass_FaceClassifier cls(outer_face, pt, tol);
        if (cls.State() == TopAbs_OUT) {
          has_outside = true;
          break;
        }
      }
      return refuse_loop(has_outside ? kPlanarLoopHoleCrossesOuter : kPlanarLoopHoleTouchesOuter);
    }

    BRepClass_FaceClassifier cls(outer_face, rep, tol);
    if (cls.State() != TopAbs_IN) {
      return refuse_loop(kPlanarLoopHoleOutsideOuter);
    }
  }

  if (holes.size() < 2) return kOk;

  std::vector<TopoDS_Face> hole_disks;
  hole_disks.reserve(holes.size());
  for (const TopoDS_Wire& hole : holes) {
    BRepBuilderAPI_MakeFace hole_make(plane, hole, true);
    if (!hole_make.IsDone()) {
      return refuse_loop(kPlanarLoopInvalid);
    }
    ShapeFix_Face hole_fix(hole_make.Face());
    hole_fix.FixOrientation();
    hole_fix.Perform();
    hole_disks.push_back(hole_fix.Face());
  }

  for (std::size_t i = 0; i < holes.size(); ++i) {
    for (std::size_t j = i + 1; j < holes.size(); ++j) {
      const double pair_tol = std::max(hole_tols[i], hole_tols[j]);
      BRepExtrema_DistShapeShape dist_holes(holes[i], holes[j]);
      dist_holes.Perform();
      if (!dist_holes.IsDone() || dist_holes.NbSolution() <= 0 ||
          !std::isfinite(dist_holes.Value())) {
        return refuse_loop(kPlanarLoopInvalid);
      }
      if (dist_holes.Value() <= pair_tol) {
        return refuse_loop(kPlanarLoopHolesIntersect);
      }
      BRepClass_FaceClassifier cls_ij(hole_disks[j], hole_reps[i], pair_tol);
      BRepClass_FaceClassifier cls_ji(hole_disks[i], hole_reps[j], pair_tol);
      if (cls_ij.State() == TopAbs_IN || cls_ji.State() == TopAbs_IN) {
        return refuse_loop(kPlanarLoopHoleInsideHole);
      }
      if (cls_ij.State() != TopAbs_OUT || cls_ji.State() != TopAbs_OUT) {
        return refuse_loop(kPlanarLoopHolesIntersect);
      }
    }
  }

  return kOk;
}

// True when `base` is exactly one planar face and `v` leaves its plane by far more than
// the shape's tolerance (OURS: 1e-6 absolute and 1e3 x the largest sub-shape tolerance).
bool replay_planar_prism_base(const TopoDS_Shape& base, const double* const v) {
  if (replay_count(base, TopAbs_FACE) != 1) return false;
  TopExp_Explorer faces(base, TopAbs_FACE);
  const TopoDS_Face face = TopoDS::Face(faces.Current());
  BRepAdaptor_Surface surface(face, false);
  if (surface.GetType() != GeomAbs_Plane) return false;
  const gp_Dir n = surface.Plane().Axis().Direction();
  const double height = std::abs(v[0] * n.X() + v[1] * n.Y() + v[2] * n.Z());
  const double tol = BRep_Tool::MaxTolerance(base, TopAbs_VERTEX);
  return std::isfinite(height) && height > 1e-6 && height > 1e3 * tol;
}

std::int32_t replay_make_prism_shape(TopoDS_Shape base, const double* const d,
                                     const std::uint32_t both, const std::uint32_t solid,
                                     const std::uint32_t split_at_tangents,
                                     TopoDS_Shape& out,
                                     std::uint32_t* const loop_reason) {
  if (loop_reason != nullptr) *loop_reason = kPlanarLoopValid;
  if (split_at_tangents == 1) {
    // OURS: split only C1/G1 boundary edges and pcurves while keeping each face's
    // underlying surface intact (avoiding interior walls on C1 NURBS surfaces).
    ShapeUpgrade_ShapeDivideContinuity divider(base);
    divider.SetBoundaryCriterion(GeomAbs_C2);
    divider.SetPCurveCriterion(GeomAbs_C2);
    divider.SetSurfaceCriterion(GeomAbs_C0);
    divider.Perform();
    base = divider.Result();
  }
  if (solid == 0) {
    TopoDS_Compound compound;
    BRep_Builder builder;
    builder.MakeCompound(compound);
    NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> faces;
    TopExp::MapShapes(base, TopAbs_FACE, faces);
    for (int i = 1; i <= faces.Extent(); ++i) {
      const TopoDS_Face face = TopoDS::Face(faces.FindKey(i));
      const TopoDS_Wire outer = BRepTools::OuterWire(face);
      builder.Add(compound, outer);
      for (TopExp_Explorer wires(face, TopAbs_WIRE); wires.More(); wires.Next()) {
        if (!wires.Current().IsSame(outer)) builder.Add(compound, wires.Current());
      }
    }
    base = compound;
  }
  double v[3] = {d[0], d[1], d[2]};
  if (both == 1) {
    base = translated(base, d, -1.0);
    for (double& x : v) x *= 2.0;
  }
  BRepPrimAPI_MakePrism maker(base, gp_Vec(v[0], v[1], v[2]));
  maker.Build();
  if (!maker.IsDone()) return kKernelFailure;
  out = maker.Shape();
  const std::size_t solids = replay_count(out, TopAbs_SOLID);
  if (solid == 1 && solids > 0) {
    // A single valid PLANAR face swept along a vector that leaves its plane is an
    // injective affine image of face x [0, 1], so the solid self-intersects exactly when
    // the face does. Checking the face (one plane, its edges, and any hole-loop relations)
    // replaces the pairwise side-face interference test, which costs ~1 s for a 193-edge
    // profile. Anything else -- several or curved faces, a near-in-plane vector -- keeps
    // the full check.
    bool valid = false;
    if (replay_planar_prism_base(base, v)) {
      TopExp_Explorer faces(base, TopAbs_FACE);
      const TopoDS_Face face = TopoDS::Face(faces.Current());
      const TopoDS_Wire outer = BRepTools::OuterWire(face);
      std::vector<TopoDS_Wire> holes;
      for (TopExp_Explorer wires(face, TopAbs_WIRE); wires.More(); wires.Next()) {
        const TopoDS_Wire wire = TopoDS::Wire(wires.Current());
        if (!wire.IsSame(outer)) holes.push_back(wire);
      }
      const std::int32_t loop_status =
          validate_planar_face_loops(outer, holes, loop_reason);
      if (loop_status != kOk) return loop_status;
      valid = BRepAlgoAPI_Check(base, true, true).IsValid() &&
              BRepCheck_Analyzer(out, true).IsValid();
    } else {
      valid = BRepAlgoAPI_Check(out, true, true).IsValid();
    }
    if (!valid) return kPolicyRefused;  // invalid or self-intersecting solid extrusion
  }
  if (solid == 1 && solids == 1 && replay_volume(out) < 0.0) {
    out = out.Reversed();
  }
  return kOk;
}

bool replay_tight_bbox(const TopoDS_Shape& shape, std::array<double, 3>& lo,
                       std::array<double, 3>& hi) {
  Bnd_Box box;
  box.SetGap(0.0);
  BRepBndLib::AddOptimal(shape, box, false, false);
  if (box.IsVoid() || box.IsOpen()) {
    return false;
  }
  const gp_Pnt a = box.CornerMin();
  const gp_Pnt b = box.CornerMax();
  lo = {a.X(), a.Y(), a.Z()};
  hi = {b.X(), b.Y(), b.Z()};
  for (int i = 0; i < 3; ++i) {
    if (!std::isfinite(lo[i]) || !std::isfinite(hi[i]) || lo[i] > hi[i]) {
      return false;
    }
  }
  return true;
}

std::pair<double, double> replay_project_box(const std::array<double, 3>& lo,
                                             const std::array<double, 3>& hi,
                                             const std::array<double, 3>& unit) {
  double t_lo = std::numeric_limits<double>::infinity();
  double t_hi = -std::numeric_limits<double>::infinity();
  for (double x : {lo[0], hi[0]}) {
    for (double y : {lo[1], hi[1]}) {
      for (double z : {lo[2], hi[2]}) {
        const double t = x * unit[0] + y * unit[1] + z * unit[2];
        if (t < t_lo) t_lo = t;
        if (t > t_hi) t_hi = t;
      }
    }
  }
  return {t_lo, t_hi};
}

double replay_box_diag(const std::array<double, 3>& lo, const std::array<double, 3>& hi) {
  const double dx = hi[0] - lo[0];
  const double dy = hi[1] - lo[1];
  const double dz = hi[2] - lo[2];
  return std::sqrt(dx * dx + dy * dy + dz * dz);
}

}  // namespace

// occt_backend.make_prism (ExtrudeSrf) of the top operand shape.
extern "C" std::int32_t narwhal_occt_adapter_replay_prism(
    void* const context, const double* const d, const std::uint32_t both,
    const std::uint32_t solid, const std::uint32_t split_at_tangents,
    std::uint32_t* const reason) noexcept {
  if (reason != nullptr) *reason = kPlanarLoopValid;
  if (d == nullptr || both > 1 || solid > 1 || split_at_tangents > 1) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    TopoDS_Shape base = pop_shape(replay);
    TopoDS_Shape out;
    const std::int32_t status =
        replay_make_prism_shape(base, d, both, solid, split_at_tangents, out, reason);
    if (status != kOk) return status;
    replay.stack.push_back(out);
    return kOk;
  });
}

// ExtrudeSrfTapered (#1219): draft the outer wire of the top face operand along `d`
// by `angle` radians. sharp: 1 RightCorner, 0 RoundCorner; inward: the draft shrinks
// the profile; solid: cap a closed wire. Pushes the shell and reports whether its
// planar cap is still needed. reason: 0 none, 1 not one planar face, 2 hole wires,
// 3 open outer wire, 4 the draft collapses the profile.
extern "C" std::int32_t narwhal_occt_adapter_replay_draft_prism(
    void* const context, const double* const d, const double angle,
    const std::uint32_t sharp, const std::uint32_t inward, const std::uint32_t solid,
    std::uint32_t* const needs_cap, std::uint32_t* const reason) noexcept {
  if (reason != nullptr) *reason = 0;
  if (d == nullptr || needs_cap == nullptr || sharp > 1 || inward > 1 || solid > 1) {
    return kInvalidArgument;
  }
  *needs_cap = 0;
  const double half_pi = 0.5 * std::acos(-1.0);
  if (!std::isfinite(angle) || !(angle > 0.0) || angle >= half_pi) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    auto refuse_with = [&](const std::uint32_t code) -> std::int32_t {
      if (reason != nullptr) *reason = code;
      return kPolicyRefused;
    };
    const TopoDS_Shape base = pop_shape(replay);
    if (base.IsNull() || base.ShapeType() != TopAbs_FACE) return refuse_with(1);
    const TopoDS_Face face = TopoDS::Face(base);
    if (BRepAdaptor_Surface(face).GetType() != GeomAbs_Plane) {
      return refuse_with(1);  // only a planar face has a well-defined draft
    }
    std::size_t wires = 0;
    for (TopExp_Explorer explorer(face, TopAbs_WIRE); explorer.More(); explorer.Next()) ++wires;
    if (wires != 1) return refuse_with(2);  // hole wires are not drafted yet
    const TopoDS_Wire wire = BRepTools::OuterWire(face);
    if (wire.IsNull() || !wire.Closed()) return refuse_with(3);
    const double length = std::sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
    if (!std::isfinite(length) || length <= 1e-12) return kInvalidArgument;
    // A shrunken top collapses once the lateral growth reaches the profile's
    // inradius. The bbox centre projected onto the face plane is the reference;
    // for a concave profile this is conservative (it can refuse early, never
    // build a collapsed solid).
    if (inward == 1) {
      Bnd_Box box;
      BRepBndLib::AddOptimal(wire, box, false, false);
      if (box.IsVoid()) return kKernelFailure;
      Standard_Real xmin, ymin, zmin, xmax, ymax, zmax;
      box.Get(xmin, ymin, zmin, xmax, ymax, zmax);
      gp_Pnt center(0.5 * (xmin + xmax), 0.5 * (ymin + ymax), 0.5 * (zmin + zmax));
      const gp_Pln plane = BRepAdaptor_Surface(face).Plane();
      const gp_Dir normal = plane.Axis().Direction();
      const gp_Vec to_plane(plane.Location(), center);
      center.Translate(gp_Vec(normal) * -to_plane.Dot(gp_Vec(normal)));
      BRepExtrema_DistShapeShape distance(BRepBuilderAPI_MakeVertex(center).Vertex(), wire);
      if (!distance.Perform() || distance.NbSolution() < 1) return kKernelFailure;
      const double inradius = distance.Value();
      if (!std::isfinite(inradius) || inradius <= 0.0) return refuse_with(4);
      if (length * std::tan(angle) >= inradius - 1e-12) return refuse_with(4);
    }
    bool cap = false;
    if (solid == 1) {
      try {
        BRepBuilderAPI_MakeFace make(wire, true);
        cap = make.IsDone();
      } catch (...) {
        cap = false;
      }
    }
    BRepOffsetAPI_MakeDraft draft(wire, gp_Dir(d[0], d[1], d[2]), angle);
    draft.SetOptions(sharp == 1 ? BRepBuilderAPI_RightCorner : BRepBuilderAPI_RoundCorner);
    draft.SetDraft(inward == 1);
    draft.Perform(length / std::cos(angle));
    if (!draft.IsDone()) return kKernelFailure;
    replay.stack.push_back(draft.Shape());
    *needs_cap = cap ? 1 : 0;
    return kOk;
  });
}

constexpr std::uint32_t kBoundaryReasonNone = 0;
constexpr std::uint32_t kBoundaryReasonZeroDir = 1;
constexpr std::uint32_t kBoundaryReasonInvalidBbox = 2;
constexpr std::uint32_t kBoundaryReasonNotReached = 3;
constexpr std::uint32_t kBoundaryReasonNoSplit = 4;
constexpr std::uint32_t kBoundaryReasonNoAnchorTouch = 5;
constexpr std::uint32_t kBoundaryReasonAmbiguousSplit = 6;
constexpr std::uint32_t kBoundaryReasonNotAirtight = 7;

// ExtrudeCrv / ExtrudeSrf ToBoundary: build prism strictly along +dir over the
// forward span, split against the boundary shape via BRepAlgoAPI_Splitter, and
// keep the unique piece touching the source profile/surface.
// source_kind: 0 = curve (wire on replay.wires), 1 = shape (shape on replay.stack),
// 2 = a curved-path sweep (ExtrudeCrvAlongCrv ToBoundary): the profile wire on
// replay.wires is only the anchor and the already-built exact sweep (surface or capped
// solid) sits on replay.stack under the boundary; it is split as is, never re-prismed.
extern "C" std::int32_t narwhal_occt_adapter_replay_extrude_to_boundary(
    void* const context, const double* const d, const std::uint32_t source_kind,
    const std::uint32_t solid, const std::uint32_t split_at_tangents,
    std::uint32_t* const reason) noexcept {
  if (reason != nullptr) *reason = kBoundaryReasonNone;
  if (d == nullptr || source_kind > 2 || solid > 1 || split_at_tangents > 1) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    auto refuse_with = [&](const std::uint32_t code) -> std::int32_t {
      if (reason != nullptr) *reason = code;
      return kPolicyRefused;
    };
    const TopoDS_Shape boundary = pop_shape(replay);
    TopoDS_Wire source_wire;
    TopoDS_Shape source_shape;
    TopoDS_Shape anchor;
    TopoDS_Shape raw;
    if (source_kind == 2) {
      raw = pop_shape(replay);
      source_wire = pop_wire(replay);
      anchor = source_wire;
      if (raw.IsNull() || anchor.IsNull() || boundary.IsNull()) return kInvalidArgument;
    } else if (source_kind == 0) {
      source_wire = pop_wire(replay);
      anchor = source_wire;
    } else {
      source_shape = pop_shape(replay);
      anchor = source_shape;
    }

    if (source_kind != 2) {
    const double d_len = std::sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
    if (!std::isfinite(d_len) || d_len <= 1e-12) {
      return refuse_with(kBoundaryReasonZeroDir);
    }
    const std::array<double, 3> unit = {d[0] / d_len, d[1] / d_len, d[2] / d_len};

    std::array<double, 3> src_lo{}, src_hi{}, bnd_lo{}, bnd_hi{};
    if (!replay_tight_bbox(anchor, src_lo, src_hi) ||
        !replay_tight_bbox(boundary, bnd_lo, bnd_hi)) {
      return refuse_with(kBoundaryReasonInvalidBbox);
    }

    constexpr double kBoundaryEps = 1e-9;
    const double s_lo = replay_project_box(src_lo, src_hi, unit).first;
    const double b_hi = replay_project_box(bnd_lo, bnd_hi, unit).second;
    const double reach = b_hi - s_lo;
    if (!std::isfinite(reach) || reach <= kBoundaryEps) {
      return refuse_with(kBoundaryReasonNotReached);
    }
    const double diag =
        std::max(replay_box_diag(src_lo, src_hi), replay_box_diag(bnd_lo, bnd_hi));
    const double margin = std::max(1.0, 0.25 * std::max(reach, diag));
    const double over = reach + margin;
    if (!std::isfinite(over)) {
      return refuse_with(kBoundaryReasonInvalidBbox);
    }
    const double over_arr[3] = {
        unit[0] * over,
        unit[1] * over,
        unit[2] * over,
    };

    if (source_kind == 0) {
      TopoDS_Shape base = source_wire;
      if (source_wire.Closed() && solid == 1) {
        try {
          BRepBuilderAPI_MakeFace make(source_wire, true);
          if (make.IsDone()) base = make.Face();
        } catch (...) {
        }
      }
      BRepPrimAPI_MakePrism maker(base, gp_Vec(over_arr[0], over_arr[1], over_arr[2]));
      maker.Build();
      if (!maker.IsDone()) return kKernelFailure;
      raw = maker.Shape();
    } else {
      const std::int32_t status =
          replay_make_prism_shape(source_shape, over_arr, 0, solid, split_at_tangents, raw,
                                  nullptr);
      if (status != kOk) return status;
    }
    }  // source_kind != 2

    TopTools_ListOfShape args;
    TopTools_ListOfShape tools;
    args.Append(raw);
    tools.Append(boundary);
    BRepAlgoAPI_Splitter splitter;
    splitter.SetArguments(args);
    splitter.SetTools(tools);
    splitter.Build();
    if (!splitter.IsDone()) return kKernelFailure;
    const TopoDS_Shape split_shape = splitter.Shape();

    auto dist_to_anchor = [&](const TopoDS_Shape& piece) -> double {
      BRepExtrema_DistShapeShape ext(piece, anchor);
      ext.Perform();
      if (!ext.IsDone() || ext.NbSolution() <= 0 || !std::isfinite(ext.Value())) {
        return std::numeric_limits<double>::infinity();
      }
      return ext.Value();
    };

    constexpr double kTouchTol = 1e-4;
    if (solid == 1 && replay_count(raw, TopAbs_SOLID) >= 1) {
      NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> solids;
      TopExp::MapShapes(split_shape, TopAbs_SOLID, solids);
      if (solids.Extent() < 2) {
        return refuse_with(kBoundaryReasonNoSplit);
      }
      std::vector<TopoDS_Shape> touching;
      for (int i = 1; i <= solids.Extent(); ++i) {
        const TopoDS_Shape piece = solids.FindKey(i);
        if (dist_to_anchor(piece) <= kTouchTol) {
          touching.push_back(piece);
        }
      }
      if (touching.empty()) {
        return refuse_with(kBoundaryReasonNoAnchorTouch);
      }
      if (touching.size() > 1) {
        return refuse_with(kBoundaryReasonAmbiguousSplit);
      }
      TopoDS_Shape kept = touching[0];
      if (replay_volume(kept) < 0.0) {
        kept = kept.Reversed();
      }
      if (!replay_airtight(kept)) {
        return refuse_with(kBoundaryReasonNotAirtight);
      }
      replay.stack.push_back(kept);
      return kOk;
    }

    NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> split_faces;
    TopExp::MapShapes(split_shape, TopAbs_FACE, split_faces);
    const std::size_t raw_faces = replay_count(raw, TopAbs_FACE);
    if (static_cast<std::size_t>(split_faces.Extent()) <= raw_faces) {
      return refuse_with(kBoundaryReasonNoSplit);
    }
    std::vector<TopoDS_Shape> attached;
    for (int i = 1; i <= split_faces.Extent(); ++i) {
      const TopoDS_Shape face = split_faces.FindKey(i);
      if (dist_to_anchor(face) <= kTouchTol) {
        attached.push_back(face);
      }
    }
    if (attached.empty()) {
      return refuse_with(kBoundaryReasonNoAnchorTouch);
    }
    if (attached.size() > raw_faces) {
      return refuse_with(kBoundaryReasonAmbiguousSplit);
    }
    if (attached.size() == 1) {
      replay.stack.push_back(attached[0]);
      return kOk;
    }
    BRepBuilderAPI_Sewing sewing(1e-6);
    for (const TopoDS_Shape& face : attached) {
      sewing.Add(face);
    }
    sewing.Perform();
    const TopoDS_Shape sewed = sewing.SewedShape();
    if (sewed.IsNull()) {
      return kKernelFailure;
    }
    replay.stack.push_back(sewed);
    return kOk;
  });
}

constexpr std::uint32_t kCoveredReasonNone = 0;
constexpr std::uint32_t kCoveredReasonNotOneFace = 1;
constexpr std::uint32_t kCoveredReasonInvalidBbox = 2;
constexpr std::uint32_t kCoveredReasonNotReached = 3;
constexpr std::uint32_t kCoveredReasonInvalidPrism = 4;
constexpr std::uint32_t kCoveredReasonCutsSurface = 5;
constexpr std::uint32_t kCoveredReasonNotCovered = 6;
constexpr std::uint32_t kCoveredReasonHangingFace = 7;
constexpr std::uint32_t kCoveredReasonFoldsBack = 8;
constexpr std::uint32_t kCoveredReasonNotAirtight = 9;

// The span of a prism of `source` along `d` that ends past `boundary`: 0, or why not.
std::uint32_t covering_span(const TopoDS_Shape& source, const TopoDS_Shape& boundary,
                            const gp_Dir& along, gp_Vec& span) {
  const std::array<double, 3> unit = {along.X(), along.Y(), along.Z()};
  std::array<double, 3> src_lo{}, src_hi{}, bnd_lo{}, bnd_hi{};
  if (!replay_tight_bbox(source, src_lo, src_hi) ||
      !replay_tight_bbox(boundary, bnd_lo, bnd_hi)) {
    return kCoveredReasonInvalidBbox;
  }
  const double reach = replay_project_box(bnd_lo, bnd_hi, unit).second -
                       replay_project_box(src_lo, src_hi, unit).first;
  const double diag =
      std::max(replay_box_diag(src_lo, src_hi), replay_box_diag(bnd_lo, bnd_hi));
  if (!std::isfinite(reach) || reach <= 1e-9 * std::max(1.0, diag)) {
    return kCoveredReasonNotReached;
  }
  span = gp_Vec(along) * (reach + std::max(1.0, 0.25 * std::max(reach, diag)));
  return kCoveredReasonNone;
}

using CoveredMap = NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher>;

// Adds what the splitter made of `of` (itself when it was left whole) to `to`.
void add_split_images(BRepAlgoAPI_Splitter& splitter, const TopoDS_Shape& of, CoveredMap& to) {
  if (splitter.IsDeleted(of)) return;
  const TopTools_ListOfShape& images = splitter.Modified(of);
  if (images.IsEmpty()) to.Add(of);
  for (const TopoDS_Shape& image : images) to.Add(image);
}

// ExtrudeSrfToBoundary (`extrude_to_boundary` with source_kind "shape" and `covered`): the
// ONE face under the boundary on replay.stack is prismed along `d` past the boundary, the
// prism split by it, and the piece that holds the face kept. Unlike the older route, which
// keeps whatever piece lies near the profile, the piece is followed through the splitter's
// history, and it is refused when it still reaches the far end of the prism: then the
// boundary does not cover the extrusion. `solid` 0 keeps only the walls of that piece.
extern "C" std::int32_t narwhal_occt_adapter_replay_extrude_to_covering_boundary(
    void* const context, const double* const d, const std::uint32_t solid,
    std::uint32_t* const reason) noexcept {
  if (reason != nullptr) *reason = kCoveredReasonNone;
  if (d == nullptr || solid > 1) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    auto refuse_with = [&](const std::uint32_t code) -> std::int32_t {
      if (reason != nullptr) *reason = code;
      return kPolicyRefused;
    };
    const TopoDS_Shape boundary = pop_shape(replay);
    const TopoDS_Shape source = pop_shape(replay);
    if (source.IsNull() || boundary.IsNull()) return kInvalidArgument;
    if (replay_count(source, TopAbs_FACE) != 1) return refuse_with(kCoveredReasonNotOneFace);
    TopExp_Explorer only(source, TopAbs_FACE);
    const TopoDS_Face face = TopoDS::Face(only.Current());

    const gp_Dir along(d[0], d[1], d[2]);
    gp_Vec span;
    const std::uint32_t why = covering_span(face, boundary, along, span);
    if (why != kCoveredReasonNone) return refuse_with(why);
    const double v[3] = {span.X(), span.Y(), span.Z()};

    BRepPrimAPI_MakePrism maker(face, span);
    maker.Build();
    if (!maker.IsDone()) return kKernelFailure;
    const TopoDS_Shape raw = maker.Shape();
    // As replay_make_prism_shape: for a planar face its own check decides, which is cheaper.
    const bool valid = replay_count(raw, TopAbs_SOLID) == 1 &&
                       (replay_planar_prism_base(face, v)
                            ? BRepAlgoAPI_Check(face, true, true).IsValid() &&
                                  BRepCheck_Analyzer(raw, true).IsValid()
                            : BRepAlgoAPI_Check(raw, true, true).IsValid());
    if (!valid) return refuse_with(kCoveredReasonInvalidPrism);

    TopTools_ListOfShape args;
    TopTools_ListOfShape tools;
    args.Append(raw);
    tools.Append(boundary);
    BRepAlgoAPI_Splitter splitter;
    splitter.SetArguments(args);
    splitter.SetTools(tools);
    splitter.Build();
    if (!splitter.IsDone() || splitter.HasErrors()) return kKernelFailure;

    CoveredMap start, far_end, of_prism;
    add_split_images(splitter, maker.FirstShape(), start);
    add_split_images(splitter, maker.LastShape(), far_end);
    for (TopExp_Explorer e(raw, TopAbs_FACE); e.More(); e.Next()) {
      add_split_images(splitter, e.Current(), of_prism);
    }
    if (start.Extent() != 1) return refuse_with(kCoveredReasonCutsSurface);

    TopoDS_Shape kept;
    for (TopExp_Explorer e(splitter.Shape(), TopAbs_SOLID); e.More() && kept.IsNull();
         e.Next()) {
      for (TopExp_Explorer f(e.Current(), TopAbs_FACE); f.More(); f.Next()) {
        if (f.Current().IsSame(start.FindKey(1))) {
          kept = e.Current();
          break;
        }
      }
    }
    if (kept.IsNull()) return kKernelFailure;
    if (replay_volume(kept) < 0.0) kept = kept.Reversed();

    std::vector<TopoDS_Shape> walls;
    std::vector<TopoDS_Face> lid;
    for (TopExp_Explorer f(kept, TopAbs_FACE); f.More(); f.Next()) {
      const TopoDS_Shape& here = f.Current();
      if (far_end.Contains(here)) return refuse_with(kCoveredReasonNotCovered);
      if (here.Orientation() == TopAbs_INTERNAL || here.Orientation() == TopAbs_EXTERNAL) {
        return refuse_with(kCoveredReasonHangingFace);
      }
      if (!of_prism.Contains(here)) {
        lid.push_back(TopoDS::Face(here));
      } else if (!here.IsSame(start.FindKey(1))) {
        walls.push_back(here);
      }
    }
    // The boundary must be the FIRST thing met everywhere: a lid that faces back towards the
    // surface closes a pocket behind an overhang. OURS: sampled at 9 x 9 points per face.
    for (const TopoDS_Face& part : lid) {
      BRepGProp_Face surface(part);
      double u0 = 0.0, u1 = 0.0, v0 = 0.0, v1 = 0.0;
      surface.Bounds(u0, u1, v0, v1);
      BRepTopAdaptor_FClass2d inside(part, 1e-9);
      for (int i = 0; i < 81; ++i) {
        const double u = u0 + (u1 - u0) * (i % 9 + 0.5) / 9.0;
        const double w = v0 + (v1 - v0) * (i / 9 + 0.5) / 9.0;
        if (inside.Perform(gp_Pnt2d(u, w)) != TopAbs_IN) continue;
        gp_Pnt at;
        gp_Vec normal;
        surface.Normal(u, w, at, normal);
        if (normal.Dot(gp_Vec(along)) < -1e-6 * normal.Magnitude()) {
          return refuse_with(kCoveredReasonFoldsBack);
        }
      }
    }
    if (!replay_airtight(kept) || !BRepCheck_Analyzer(kept, true).IsValid()) {
      return refuse_with(kCoveredReasonNotAirtight);
    }
    if (solid == 1) {
      replay.stack.push_back(kept);
      return kOk;
    }
    if (walls.size() == 1) {
      replay.stack.push_back(walls[0]);
      return kOk;
    }
    BRepBuilderAPI_Sewing sewing(1e-6);
    for (const TopoDS_Shape& wall : walls) sewing.Add(wall);
    sewing.Perform();
    if (sewing.SewedShape().IsNull()) return kKernelFailure;
    replay.stack.push_back(sewing.SewedShape());
    return kOk;
  });
}

// ExtrudeCrv ToBoundary (`extrude_to_boundary` with a curve source and `covered`): the wire
// on replay.wires is prismed along `d` past the boundary, the walls split by it, and the
// pieces kept that hang on the wire itself: from its edges across the joints between the
// walls, never across a cut. Refused like the routine above, also when a kept wall still
// reaches the far end. A closed planar curve is a face there and may give a solid; this one
// gives walls only.
extern "C" std::int32_t narwhal_occt_adapter_replay_extrude_curve_to_covering_boundary(
    void* const context, const double* const d, std::uint32_t* const reason) noexcept {
  if (reason != nullptr) *reason = kCoveredReasonNone;
  if (d == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    auto refuse_with = [&](const std::uint32_t code) -> std::int32_t {
      if (reason != nullptr) *reason = code;
      return kPolicyRefused;
    };
    const TopoDS_Shape boundary = pop_shape(replay);
    const TopoDS_Wire source = pop_wire(replay);
    if (source.IsNull() || boundary.IsNull()) return kInvalidArgument;
    const gp_Dir along(d[0], d[1], d[2]);
    gp_Vec span;
    const std::uint32_t why = covering_span(source, boundary, along, span);
    if (why != kCoveredReasonNone) return refuse_with(why);

    BRepPrimAPI_MakePrism maker(source, span);
    maker.Build();
    if (!maker.IsDone()) return kKernelFailure;
    const TopoDS_Shape raw = maker.Shape();
    // A curve along the direction gives walls without an area.
    bool valid = replay_count(raw, TopAbs_FACE) > 0 && BRepCheck_Analyzer(raw, true).IsValid();
    for (TopExp_Explorer f(raw, TopAbs_FACE); f.More() && valid; f.Next()) {
      GProp_GProps area;
      span_safe_surface(f.Current(), area);
      valid = std::abs(area.Mass()) > 1e-7 * span.Magnitude();
    }
    if (!valid) return refuse_with(kCoveredReasonInvalidPrism);

    TopTools_ListOfShape args;
    TopTools_ListOfShape tools;
    args.Append(raw);
    tools.Append(boundary);
    BRepAlgoAPI_Splitter splitter;
    splitter.SetArguments(args);
    splitter.SetTools(tools);
    splitter.Build();
    if (!splitter.IsDone() || splitter.HasErrors()) return kKernelFailure;

    CoveredMap start, far_end, of_prism;
    for (TopExp_Explorer e(source, TopAbs_EDGE); e.More(); e.Next()) {
      CoveredMap pieces;
      add_split_images(splitter, maker.FirstShape(e.Current()), pieces);
      if (pieces.Extent() != 1) return refuse_with(kCoveredReasonCutsSurface);
      start.Add(pieces.FindKey(1));
      add_split_images(splitter, maker.LastShape(e.Current()), far_end);
    }
    for (TopExp_Explorer e(raw, TopAbs_EDGE); e.More(); e.Next()) {
      add_split_images(splitter, e.Current(), of_prism);
    }

    TopTools_IndexedDataMapOfShapeListOfShape faces_at;
    TopExp::MapShapesAndAncestors(splitter.Shape(), TopAbs_EDGE, TopAbs_FACE, faces_at);
    CoveredMap kept;
    for (int i = 1; i <= start.Extent(); ++i) {
      if (!faces_at.Contains(start.FindKey(i))) return kKernelFailure;
      for (const TopoDS_Shape& wall : faces_at.FindFromKey(start.FindKey(i))) kept.Add(wall);
    }
    for (int i = 1; i <= kept.Extent(); ++i) {
      const TopoDS_Face wall =
          TopoDS::Face(kept.FindKey(i).Oriented(TopAbs_FORWARD));
      BRepAdaptor_Surface surface(wall);
      for (TopExp_Explorer e(wall, TopAbs_EDGE); e.More(); e.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(e.Current());
        if (far_end.Contains(edge)) return refuse_with(kCoveredReasonNotCovered);
        if (edge.Orientation() == TopAbs_INTERNAL || edge.Orientation() == TopAbs_EXTERNAL) {
          return refuse_with(kCoveredReasonHangingFace);
        }
        if (of_prism.Contains(edge)) {
          for (const TopoDS_Shape& next : faces_at.FindFromKey(edge)) kept.Add(next);
          continue;
        }
        // A cut: the wall must lie behind it. One that faces back towards the curve closes a
        // pocket behind an overhang. OURS: sampled at 9 points per edge.
        double t0 = 0.0, t1 = 0.0;
        const Handle(Geom2d_Curve) flat = BRep_Tool::CurveOnSurface(edge, wall, t0, t1);
        if (flat.IsNull()) return kKernelFailure;
        for (int k = 0; k < 9; ++k) {
          gp_Pnt2d uv;
          gp_Vec2d turn;
          flat->D1(t0 + (t1 - t0) * (k + 0.5) / 9.0, uv, turn);
          gp_Pnt at;
          gp_Vec du, dv;
          surface.D1(uv.X(), uv.Y(), at, du, dv);
          const gp_Vec tangent = du * turn.X() + dv * turn.Y();
          gp_Vec out = tangent.Crossed(du.Crossed(dv));
          if (edge.Orientation() == TopAbs_REVERSED) out.Reverse();
          if (out.Dot(gp_Vec(along)) < -1e-6 * out.Magnitude()) {
            return refuse_with(kCoveredReasonFoldsBack);
          }
        }
      }
    }
    if (kept.Extent() == 1) {
      replay.stack.push_back(kept.FindKey(1));
      return kOk;
    }
    BRepBuilderAPI_Sewing sewing(1e-6);
    for (int i = 1; i <= kept.Extent(); ++i) sewing.Add(kept.FindKey(i));
    sewing.Perform();
    if (sewing.SewedShape().IsNull()) return kKernelFailure;
    replay.stack.push_back(sewing.SewedShape());
    return kOk;
  });
}

// revolve (retired Python occt_backend.make_revolve). v = origin(3), axis(3), angle (degrees, validated by Rust).
extern "C" std::int32_t narwhal_occt_adapter_replay_revolve(void* const context,
                                                            const double* const v) noexcept {
  if (v == nullptr) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire wire = pop_wire(replay);
    const gp_Ax1 ax(gp_Pnt(v[0], v[1], v[2]), gp_Dir(v[3], v[4], v[5]));
    const bool full = std::abs(std::abs(v[6]) - 360.0) <= 1e-9;
    BRepPrimAPI_MakeRevol maker(wire, ax, full ? 2 * M_PI : v[6] * M_PI / 180.0, true);
    maker.Build();
    if (!maker.IsDone()) return kKernelFailure;
    TopoDS_Shape shape = maker.Shape();
    if (full && wire.Closed()) {
      std::vector<TopoDS_Shell> shells;
      for (TopExp_Explorer e(shape, TopAbs_SHELL); e.More(); e.Next()) {
        shells.push_back(TopoDS::Shell(e.Current()));
      }
      if (shells.size() == 1) {
        TopoDS_Solid solid = BRepBuilderAPI_MakeSolid(shells[0]).Solid();
        if (replay_volume(solid) < 0.0) solid.Reverse();
        if (replay_airtight(solid)) shape = solid;
      }
    }
    replay.stack.push_back(shape);
    return kOk;
  });
}

// occt_backend.face_from_curve_loops: the last `count` wires, outer first.
extern "C" std::int32_t narwhal_occt_adapter_replay_planar_face(
    void* const context, const std::size_t count, std::uint32_t* const reason) noexcept {
  if (reason != nullptr) *reason = kPlanarLoopValid;
  if (count == 0) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < count) return kInvalidArgument;
    const std::size_t first = replay.wires.size() - count;
    const TopoDS_Wire& outer = replay.wires[first];
    std::vector<TopoDS_Wire> holes;
    holes.reserve(count - 1);
    for (std::size_t i = first + 1; i < replay.wires.size(); ++i) {
      holes.push_back(replay.wires[i]);
    }
    const std::int32_t loop_status = validate_planar_face_loops(outer, holes, reason);
    if (loop_status != kOk) return loop_status;
    BRepBuilderAPI_MakeFace make(outer, true);
    if (!make.IsDone()) return kKernelFailure;
    for (const TopoDS_Wire& hole : holes) {
      make.Add(hole);
    }
    ShapeFix_Face fix(make.Face());
    fix.FixOrientation();
    fix.Perform();
    replay.wires.resize(first);
    replay.stack.push_back(fix.Face());
    return kOk;
  });
}

// Intersect InfinitePlane: the UNBOUNDED face on the plane of the operand's ONE planar face,
// built from its own gp_Pln (exact; a section against it is not limited by the face's trims).
// A non-planar face, or an operand that is not exactly one face, is refused.
extern "C" std::int32_t narwhal_occt_adapter_replay_infinite_plane(void* const context) noexcept {
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape shape = pop_shape(replay);
    TopoDS_Face face;
    std::size_t count = 0;
    for (TopExp_Explorer e(shape, TopAbs_FACE); e.More(); e.Next()) {
      if (count == 0 || !e.Current().IsSame(face)) {
        face = TopoDS::Face(e.Current());
        ++count;
      }
    }
    if (count != 1) return kPolicyRefused;
    const BRepAdaptor_Surface surf(face);
    if (surf.GetType() != GeomAbs_Plane) return kPolicyRefused;
    BRepBuilderAPI_MakeFace make(surf.Plane());
    if (!make.IsDone()) return kKernelFailure;
    replay.stack.push_back(make.Face());
    return kOk;
  });
}

// The clipping-plane section fill: pops a shape; pushes the exact planar face(s) where the
// plane (origin plane[0..3], normal plane[3..6]) cuts its solids -- BRepAlgoAPI_Common of
// each solid with a plane face larger than the shape's box. Display only (never recorded
// on an object). No solid, or a plane that misses every solid, is kPolicyRefused.
extern "C" std::int32_t narwhal_occt_adapter_replay_plane_section(
    void* const context, const double* const plane) noexcept {
  if (plane == nullptr) return kInvalidArgument;
  for (int k = 0; k < 6; ++k) {
    if (!std::isfinite(plane[k])) return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Shape shape = pop_shape(replay);
    if (shape.IsNull() || replay_count(shape, TopAbs_SOLID) < 1) return kPolicyRefused;
    const gp_Vec nv(plane[3], plane[4], plane[5]);
    if (nv.Magnitude() <= 1e-12) return kInvalidArgument;
    const gp_Pln pln(gp_Pnt(plane[0], plane[1], plane[2]), gp_Dir(nv));
    Bnd_Box box;
    BRepBndLib::Add(shape, box);
    if (box.IsVoid()) return kPolicyRefused;
    const double r = std::sqrt(box.SquareExtent()) + 1.0;
    // The plane face centred on the box centre's projection, r either way.
    double x0, y0, z0, x1, y1, z1;
    box.Get(x0, y0, z0, x1, y1, z1);
    double u = 0.0, v = 0.0;
    ElSLib::Parameters(pln, gp_Pnt((x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2), u, v);
    BRepBuilderAPI_MakeFace make(pln, u - r, u + r, v - r, v + r);
    if (!make.IsDone()) return kKernelFailure;
    const TopoDS_Face face = make.Face();
    BRep_Builder builder;
    TopoDS_Compound out;
    builder.MakeCompound(out);
    std::size_t faces = 0;
    for (TopExp_Explorer e(shape, TopAbs_SOLID); e.More(); e.Next()) {
      BRepAlgoAPI_Common common(e.Current(), face);
      common.Build();
      if (!common.IsDone()) return kKernelFailure;
      for (TopExp_Explorer f(common.Shape(), TopAbs_FACE); f.More(); f.Next()) {
        builder.Add(out, f.Current());
        ++faces;
      }
    }
    if (faces == 0) return kPolicyRefused;
    replay.stack.push_back(out);
    return kOk;
  });
}

// occt_backend.curve_shape_intersection. Pops the top shape and the top profile wire. Section of
// the shape and the wire; its vertices are the crossings, bounded by the faces' real trims.
// Points are de-duplicated in explorer order at distance `tol`; *edges counts section edges
// (the curve lying IN a face), which the caller must not silently drop. Two-pass: with
// `capacity` too small, writes *count and returns kBufferTooSmall, stack untouched.
extern "C" std::int32_t narwhal_occt_adapter_replay_section(
    void* const context, const double tol, double* const points, const std::size_t capacity,
    std::size_t* const count, std::uint64_t* const edges) noexcept {
  if (count == nullptr || edges == nullptr || !std::isfinite(tol) || tol < 0.0 ||
      (capacity != 0 && points == nullptr)) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.empty() || replay.wires.empty()) return kInvalidArgument;
    const TopoDS_Shape wire = replay.wires.back();
    const TopoDS_Shape shape = replay.stack.back();
    BRepAlgoAPI_Section section(shape, wire);
    section.Build();
    if (!section.IsDone()) return kKernelFailure;
    const TopoDS_Shape result = section.Shape();
    std::uint64_t n_edges = 0;
    for (TopExp_Explorer e(result, TopAbs_EDGE); e.More(); e.Next()) ++n_edges;
    std::vector<gp_Pnt> found;
    for (TopExp_Explorer e(result, TopAbs_VERTEX); e.More(); e.Next()) {
      const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(e.Current()));
      bool fresh = true;
      for (const gp_Pnt& o : found) {
        if (p.SquareDistance(o) <= tol * tol) {
          fresh = false;
          break;
        }
      }
      if (fresh) found.push_back(p);
    }
    *count = found.size();
    *edges = n_edges;
    if (capacity < found.size()) return kBufferTooSmall;
    for (std::size_t k = 0; k < found.size(); ++k) {
      points[3 * k] = found[k].X();
      points[3 * k + 1] = found[k].Y();
      points[3 * k + 2] = found[k].Z();
    }
    replay.wires.pop_back();
    replay.stack.pop_back();
    return kOk;
  });
}

// occt_backend.shape_section: the exact intersection curves of the top two stack shapes
// (a = second from top, b = top), via BRepAlgoAPI_Section(a, b) with PCurveOn1 and
// Approximation, then BRepLib::BuildCurves3d. Degenerated edges are skipped. Each other
// edge, in TopExp::MapShapes(EDGE) order, is written KEEPING ITS TYPE in walking direction:
//   line:  1, a xyz, b xyz                                                    (7 doubles)
//   arc:   2, centre xyz, normal xyz, x axis xyz, radius, start, end          (13 doubles)
//   nurbs: 3, degree, n poles, n knots, poles xyz..., weights..., knots...
// A circle's reversed edge flips the normal and negates the angle range; any other curve is
// converted to a B-spline (GeomConvert) and reversed with the edge. The flat knot vector
// drops its two end knots when it has n + degree + 1 entries. Two-pass: with `capacity` too
// small, writes *count and returns kBufferTooSmall, stack untouched.
extern "C" std::int32_t narwhal_occt_adapter_replay_shape_section(
    void* const context, double* const values, const std::size_t capacity,
    std::size_t* const count, std::uint64_t* const curves) noexcept {
  if (count == nullptr || curves == nullptr || (capacity != 0 && values == nullptr)) {
    return kInvalidArgument;
  }
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.stack.size() < 2) return kInvalidArgument;
    const TopoDS_Shape b = replay.stack.back();
    const TopoDS_Shape a = replay.stack[replay.stack.size() - 2];
    BRepAlgoAPI_Section section(a, b, Standard_False);
    section.ComputePCurveOn1(Standard_True);
    section.Approximation(Standard_True);
    section.Build();
    if (!section.IsDone()) return kKernelFailure;
    std::vector<double> out;
    std::uint64_t n_curves = 0;
    const TopoDS_Shape result = section.Shape();
    if (!result.IsNull()) {
      BRepLib::BuildCurves3d(result);
      NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> edges;
      TopExp::MapShapes(result, TopAbs_EDGE, edges);
      for (Standard_Integer i = 1; i <= edges.Extent(); ++i) {
        const TopoDS_Edge edge = TopoDS::Edge(edges.FindKey(i));
        if (BRep_Tool::Degenerated(edge)) continue;
        const BRepAdaptor_Curve curve(edge);
        double t0 = curve.FirstParameter();
        double t1 = curve.LastParameter();
        const bool rev = edge.Orientation() == TopAbs_REVERSED;
        const auto put = [&out](const gp_XYZ& v) {
          out.push_back(v.X());
          out.push_back(v.Y());
          out.push_back(v.Z());
        };
        const GeomAbs_CurveType kind = curve.GetType();
        if (kind == GeomAbs_Line) {
          const gp_Pnt p = curve.Value(t0);
          const gp_Pnt q = curve.Value(t1);
          out.push_back(1.0);
          put((rev ? q : p).XYZ());
          put((rev ? p : q).XYZ());
        } else if (kind == GeomAbs_Circle) {
          const gp_Circ c = curve.Circle();
          const gp_Ax2& ax = c.Position();
          gp_XYZ n = ax.Direction().XYZ();
          if (rev) {
            n.Reverse();
            const double s = t0;
            t0 = -t1;
            t1 = -s;
          }
          out.push_back(2.0);
          put(ax.Location().XYZ());
          put(n);
          put(ax.XDirection().XYZ());
          out.push_back(c.Radius());
          out.push_back(t0);
          out.push_back(t1);
        } else {
          Standard_Real first = 0.0;
          Standard_Real last = 0.0;
          const Handle(Geom_Curve) base = BRep_Tool::Curve(edge, first, last);
          if (base.IsNull()) return kKernelFailure;
          const Handle(Geom_BSplineCurve) bs = GeomConvert::CurveToBSplineCurve(
              new Geom_TrimmedCurve(base, t0, t1));
          if (bs.IsNull()) return kKernelFailure;
          if (rev) bs->Reverse();
          const Standard_Integer n = bs->NbPoles();
          std::vector<double> flat;
          for (Standard_Integer k = 1; k <= bs->NbKnots(); ++k) {
            for (Standard_Integer m = 0; m < bs->Multiplicity(k); ++m) flat.push_back(bs->Knot(k));
          }
          if (flat.size() == static_cast<std::size_t>(n + bs->Degree() + 1)) {
            flat.erase(flat.begin());
            flat.pop_back();
          }
          out.push_back(3.0);
          out.push_back(static_cast<double>(bs->Degree()));
          out.push_back(static_cast<double>(n));
          out.push_back(static_cast<double>(flat.size()));
          for (Standard_Integer k = 1; k <= n; ++k) put(bs->Pole(k).XYZ());
          for (Standard_Integer k = 1; k <= n; ++k) out.push_back(bs->Weight(k));
          out.insert(out.end(), flat.begin(), flat.end());
        }
        ++n_curves;
      }
    }
    *count = out.size();
    *curves = n_curves;
    if (capacity < out.size()) return kBufferTooSmall;
    std::copy(out.begin(), out.end(), values);
    replay.stack.pop_back();
    replay.stack.pop_back();
    return kOk;
  });
}

// occt_backend.split_face: the pieces of a face cut by tool wires lying in it, via
// BRepAlgoAPI_Splitter (exact). Output: a compound of the pieces in the splitter result's
// explorer order. A tool that separates nothing leaves the face whole (one piece).
extern "C" std::int32_t narwhal_occt_adapter_split_face(
    const std::uint8_t* face_data, std::size_t face_length,
    const std::uint8_t* const* tool_data, const std::size_t* tool_lengths, std::size_t tool_count,
    std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (face_data == nullptr || required == nullptr || (tool_count != 0 && (tool_data == nullptr || tool_lengths == nullptr))) {
    return kInvalidArgument;
  }
  TopoDS_Shape face;
  TopTools_ListOfShape args, tools;
  try {
    face = deserialize_shape(face_data, face_length);
    for (std::size_t k = 0; k < tool_count; ++k) {
      if (tool_data[k] == nullptr) return kInvalidArgument;
      tools.Append(deserialize_shape(tool_data[k], tool_lengths[k]));
    }
  } catch (...) {
    return kMalformedBrep;
  }
  try {
    args.Append(face);
    BRepAlgoAPI_Splitter splitter;
    splitter.SetArguments(args);
    splitter.SetTools(tools);
    splitter.Build();
    if (!splitter.IsDone()) return kKernelFailure;
    TopoDS_Compound pieces;
    BRep_Builder builder;
    builder.MakeCompound(pieces);
    for (TopExp_Explorer e(splitter.Shape(), TopAbs_FACE); e.More(); e.Next()) {
      builder.Add(pieces, e.Current());
    }
    return copy_serialized(serialize_shape(pieces), output, capacity, required);
  } catch (const Standard_Failure&) {
    return kKernelFailure;
  } catch (...) {
    return kUnexpectedFailure;
  }
}

namespace {

// Exact right circular cone when `wire` is a single full closed circle edge and `apex_pt`
// lies on the circle's axis (perpendicular distance <= 1e-7, height > 1e-6).
// Uses OCCT's native BRepPrimAPI_MakeCone so the lateral face is an exact Geom_ConicalSurface
// with canonical apex topology that survives booleans when a tool strictly contains the apex.
bool replay_try_right_circular_cone(const TopoDS_Wire& wire, const gp_Pnt& apex_pt,
                                    const bool make_solid, TopoDS_Shape& out) {
  if (!wire.Closed()) return false;
  TopoDS_Edge only_edge;
  std::size_t edge_count = 0;
  for (TopExp_Explorer e(wire, TopAbs_EDGE); e.More(); e.Next()) {
    const TopoDS_Edge edge = TopoDS::Edge(e.Current());
    if (BRep_Tool::Degenerated(edge)) continue;
    if (edge_count == 0) {
      only_edge = edge;
    } else if (!edge.IsSame(only_edge)) {
      return false;
    }
    ++edge_count;
  }
  if (edge_count != 1) return false;
  const BRepAdaptor_Curve curve(only_edge);
  if (curve.GetType() != GeomAbs_Circle) return false;
  const double span = std::abs(curve.LastParameter() - curve.FirstParameter());
  if (std::abs(span - 2.0 * M_PI) > 1e-7) return false;
  const gp_Circ circ = curve.Circle();
  const double radius = circ.Radius();
  if (!std::isfinite(radius) || radius <= 1e-9) return false;
  const gp_Pnt center = circ.Location();
  const gp_Vec to_apex(center, apex_pt);
  const double dist = to_apex.Magnitude();
  if (!std::isfinite(dist) || dist <= 1e-6) return false;
  const gp_Dir axis_dir = circ.Axis().Direction();
  const double axial = to_apex.Dot(gp_Vec(axis_dir));
  const double height = std::abs(axial);
  if (!std::isfinite(height) || height <= 1e-6) return false;
  const gp_Vec perp = to_apex - gp_Vec(axis_dir) * axial;
  if (perp.Magnitude() > 1e-7) return false;
  const gp_Dir cone_dir = (axial >= 0.0) ? axis_dir : axis_dir.Reversed();
  const gp_Ax2 ax(center, cone_dir);
  BRepPrimAPI_MakeCone cone(ax, radius, 0.0, height);
  cone.Build();
  if (!cone.IsDone()) return false;
  out = make_solid ? TopoDS_Shape(cone.Shape()) : TopoDS_Shape(cone.Cone().LateralFace());
  return true;
}

}  // namespace

// ExtrudeCrvToPoint: exact ruled extrusion of a profile wire to an apex vertex.
// Uses BRepPrimAPI_MakeCone for right circular cones (exact analytic CONE with canonical
// apex topology for booleans) and BRepOffsetAPI_ThruSections(isSolid, ruled=true) +
// ShapeFix_Shape/ShapeFix_Solid for general profiles. Caps only the profile when closed,
// planar, and solid == 1 (OURS: the apex is a vertex). Refuses when the apex lies in
// a planar profile's plane (reason = 1).
extern "C" std::int32_t narwhal_occt_adapter_replay_extrude_to_point(
    void* const context, const double* const apex, const std::uint32_t solid,
    std::uint32_t* const reason) noexcept {
  if (apex == nullptr || reason == nullptr || solid > 1) return kInvalidArgument;
  *reason = 0;
  return replay_guard(context, [&](RecipeReplay& replay) {
    const TopoDS_Wire wire = pop_wire(replay);
    const gp_Pnt apex_pt(apex[0], apex[1], apex[2]);
    {
      BRepBuilderAPI_FindPlane finder(wire);
      if (finder.Found()) {
        const Handle(Geom_Plane) plane = finder.Plane();
        if (!plane.IsNull() && plane->Pln().Distance(apex_pt) <= 1e-6) {
          *reason = 1;
          return kPolicyRefused;
        }
      }
    }
    bool make_solid = false;
    if (wire.Closed() && solid == 1) {
      try {
        BRepBuilderAPI_MakeFace make(wire, true);
        if (make.IsDone()) make_solid = true;
      } catch (...) {
        make_solid = false;
      }
    }
    TopoDS_Shape out;
    if (!replay_try_right_circular_cone(wire, apex_pt, make_solid, out)) {
      BRepOffsetAPI_ThruSections maker(make_solid, /*ruled=*/true);
      maker.AddWire(wire);
      maker.AddVertex(BRepBuilderAPI_MakeVertex(apex_pt).Vertex());
      maker.Build();
      if (!maker.IsDone()) return kKernelFailure;
      out = maker.Shape();
      ShapeFix_Shape fixer(out);
      fixer.Perform();
      const TopoDS_Shape fixed = fixer.Shape();
      if (!fixed.IsNull()) {
        out = fixed;
      }
      if (make_solid && replay_count(out, TopAbs_SOLID) == 1) {
        if (out.ShapeType() == TopAbs_SOLID) {
          ShapeFix_Solid solid_fix(TopoDS::Solid(out));
          solid_fix.Perform();
          const TopoDS_Shape fixed_solid = solid_fix.Solid();
          if (!fixed_solid.IsNull()) {
            out = fixed_solid;
          }
        }
        if (replay_volume(out) < 0.0) {
          out = out.Reversed();
        }
      }
    }
    if (!replay_valid(out)) {
      *reason = 2;
      return kPolicyRefused;
    }
    if (make_solid && !replay_airtight(out)) {
      *reason = 3;
      return kPolicyRefused;
    }
    replay.stack.push_back(out);
    return kOk;
  });
}

// occt_backend.wire_from_curve / wire_from_curves: the profile wire just built becomes the
// replay's result (moved from the wire stack to the shape stack).
extern "C" std::int32_t narwhal_occt_adapter_replay_promote_wire(void* const context) noexcept {
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() != 1 || !replay.stack.empty()) return kInvalidArgument;
    replay.stack.push_back(replay.wires.back());
    replay.wires.pop_back();
    return kOk;
  });
}
