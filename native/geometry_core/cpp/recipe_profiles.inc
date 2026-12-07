// Native recipe replay: serialized profile curves and the solids built from them.
// Mirrors occt_backend.wire_from_curve / wire_from_curves / make_extrusion(_ex) /
// make_prism / make_revolve / face_from_curve_loops. Included after recipe_adapter.inc.

#include <BRepAlgoAPI_Check.hxx>
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepCheck_Shell.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <BRepPrimAPI_MakeRevol.hxx>
#include <ShapeFix_Face.hxx>
#include <TColgp_Array1OfPnt.hxx>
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

// occt_backend.extrusion_kink_parameters: exact interior G1 breaks (1 degree).
std::vector<double> replay_kink_parameters(const Handle(Geom_BSplineCurve)& curve) {
  const double angle = M_PI / 180.0;
  auto one_sided = [&](const double u, const int first, const int last, const bool left) {
    for (int order = 1; order <= curve->Degree(); ++order) {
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
    if (left.Angle(right) >= angle) {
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
      pole_count == 0 || knot_count == 0 || kinks > 1) {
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
    if (kinks == 1) {
      std::vector<double> parameters{curve->FirstParameter()};
      const std::vector<double> breaks = replay_kink_parameters(curve);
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

// mode 0: make_extrusion (face of the closed profile). mode 1: make_extrusion_ex without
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

// occt_backend.make_prism (ExtrudeSrf) of the top operand shape.
extern "C" std::int32_t narwhal_occt_adapter_replay_prism(
    void* const context, const double* const d, const std::uint32_t both,
    const std::uint32_t solid) noexcept {
  if (d == nullptr || both > 1 || solid > 1) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    TopoDS_Shape base = pop_shape(replay);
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
    TopoDS_Shape out = maker.Shape();
    const std::size_t solids = replay_count(out, TopAbs_SOLID);
    if (solid == 1 && solids > 0 && !BRepAlgoAPI_Check(out, true, true).IsValid()) {
      return kPolicyRefused;  // invalid or self-intersecting solid extrusion
    }
    if (solid == 1 && solids == 1 && replay_volume(out) < 0.0) {
      out = out.Reversed();
    }
    replay.stack.push_back(out);
    return kOk;
  });
}

// occt_backend.make_revolve. v = origin(3), axis(3), angle (degrees, validated by Rust).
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
extern "C" std::int32_t narwhal_occt_adapter_replay_planar_face(void* const context,
                                                                const std::size_t count) noexcept {
  if (count == 0) return kInvalidArgument;
  return replay_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < count) return kInvalidArgument;
    const std::size_t first = replay.wires.size() - count;
    BRepBuilderAPI_MakeFace make(replay.wires[first], true);
    if (!make.IsDone()) return kKernelFailure;
    for (std::size_t i = first + 1; i < replay.wires.size(); ++i) {
      make.Add(replay.wires[i]);
    }
    ShapeFix_Face fix(make.Face());
    fix.FixOrientation();
    fix.Perform();
    replay.wires.resize(first);
    replay.stack.push_back(fix.Face());
    return kOk;
  });
}
