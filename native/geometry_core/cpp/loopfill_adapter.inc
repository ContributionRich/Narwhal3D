// LoopFill-style Patch (Phase 1 wiring): sample the loop sides (points, and for
// surface edges the neighbour normal / cross direction / normal curvature,
// following blender-nurbs `sample_side`) for the Rust solver in
// native/smart_patch/src/loopfill.rs, and build the solved net back into ONE
// trimmed B-spline face. Included after patch_adapter.inc, whose input
// gathering (curve wires + naked surface edges) this mirrors.

#include <BRepAdaptor_Curve2d.hxx>
#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_MakeWire.hxx>
#include <Geom2dAPI_Interpolate.hxx>
#include <GeomAPI_Interpolate.hxx>
#include <Geom_BSplineSurface.hxx>
#include <Bnd_Box.hxx>
#include <BRepBndLib.hxx>
#include <BRep_Builder.hxx>
#include <ShapeAnalysis_FreeBounds.hxx>
#include <ShapeFix_Face.hxx>
#include <TColgp_Array1OfPnt.hxx>
#include <TColgp_Array1OfPnt2d.hxx>
#include <TColgp_HArray1OfPnt.hxx>
#include <TColgp_HArray1OfPnt2d.hxx>

namespace {

struct LoopfillInput {
  TopoDS_Edge edge;
  TopoDS_Face support;  // non-null for a naked surface edge
};

// The loop inputs currently on the replay stack (peeked, or popped when
// `pop`): input-curve edges first, then each surface's naked edges, then
// the picked edges of the top `edge_count` stack shapes (indices into the
// shape's TopExp::MapShapes edge order, the host's exact edge ids).
std::vector<LoopfillInput> loopfill_inputs(RecipeReplay& replay, const std::size_t curve_count,
                                       const std::size_t surface_count,
                                       const std::size_t edge_count,
                                       const std::int32_t* const edge_indices, const bool pop) {
  if (replay.wires.size() < curve_count ||
      replay.stack.size() < surface_count + edge_count) {
    throw SurfaceRefusal{};
  }
  std::vector<LoopfillInput> inputs;
  const std::size_t wire0 = replay.wires.size() - curve_count;
  for (std::size_t i = wire0; i < replay.wires.size(); ++i) {
    for (TopExp_Explorer e(replay.wires[i], TopAbs_EDGE); e.More(); e.Next()) {
      if (!BRep_Tool::Degenerated(TopoDS::Edge(e.Current()))) {
        inputs.push_back({TopoDS::Edge(e.Current()), TopoDS_Face()});
      }
    }
  }
  const std::size_t stack0 = replay.stack.size() - surface_count - edge_count;
  for (std::size_t si = stack0; si < stack0 + surface_count; ++si) {
    const TopoDS_Shape& s = replay.stack[si];
    NCollection_IndexedDataMap<TopoDS_Shape, NCollection_List<TopoDS_Shape>,
                               TopTools_ShapeMapHasher>
        map;
    TopExp::MapShapesAndAncestors(s, TopAbs_EDGE, TopAbs_FACE, map);
    for (int i = 1; i <= map.Extent(); ++i) {
      const TopoDS_Edge e = TopoDS::Edge(map.FindKey(i));
      if (BRep_Tool::Degenerated(e) || map.FindFromIndex(i).Extent() != 1) continue;
      inputs.push_back({e, TopoDS::Face(map.FindFromIndex(i).First())});
    }
  }
  for (std::size_t ei = 0; ei < edge_count; ++ei) {
    const TopoDS_Shape& s = replay.stack[stack0 + surface_count + ei];
    const std::int32_t idx = edge_indices != nullptr ? edge_indices[ei] : -1;
    NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> emap;
    TopExp::MapShapes(s, TopAbs_EDGE, emap);
    if (idx < 0 || idx >= emap.Extent()) throw SurfaceRefusal{};
    const TopoDS_Edge e = TopoDS::Edge(emap.FindKey(idx + 1));
    TopoDS_Face support;
    NCollection_IndexedDataMap<TopoDS_Shape, NCollection_List<TopoDS_Shape>,
                               TopTools_ShapeMapHasher>
        amap;
    TopExp::MapShapesAndAncestors(s, TopAbs_EDGE, TopAbs_FACE, amap);
    if (amap.Extent() > idx && amap.FindFromIndex(idx + 1).Extent() >= 1) {
      support = TopoDS::Face(amap.FindFromIndex(idx + 1).First());
    }
    if (!BRep_Tool::Degenerated(e)) inputs.push_back({e, support});
  }
  if (pop) {
    replay.wires.resize(wire0);
    replay.stack.resize(stack0);
  }
  return inputs;
}

struct LoopfillDense {
  LoopfillInput in;
  std::vector<double> ts;       // dense parameter samples
  std::vector<gp_Pnt> points;   // curve points at ts
  std::vector<gp_Pnt2d> uvs;    // support-face parameters at ts (surface edges)
  std::vector<double> cum;      // chord-length cumulative (size = ts.size())
  double length = 0.0;
  double t_first = 0.0;
  double t_last = 1.0;
};

LoopfillDense loopfill_prepare(const LoopfillInput& in) {
  LoopfillDense d;
  d.in = in;
  const BRepAdaptor_Curve curve(in.edge);
  d.t_first = curve.FirstParameter();
  d.t_last = curve.LastParameter();
  const bool has_support = !in.support.IsNull();
  BRepAdaptor_Curve2d curve2d;
  if (has_support) curve2d.Initialize(in.edge, in.support);
  const int m = 321;
  d.ts.reserve(m);
  d.points.reserve(m);
  if (has_support) d.uvs.reserve(m);
  for (int i = 0; i < m; ++i) {
    const double t = d.t_first + (d.t_last - d.t_first) * i / (m - 1);
    d.ts.push_back(t);
    d.points.push_back(curve.Value(t));
    if (has_support) d.uvs.push_back(curve2d.Value(t));
  }
  d.cum.assign(m, 0.0);
  for (int i = 1; i < m; ++i) {
    d.cum[static_cast<std::size_t>(i)] =
        d.cum[static_cast<std::size_t>(i - 1)] + d.points[static_cast<std::size_t>(i - 1)].Distance(d.points[static_cast<std::size_t>(i)]);
  }
  d.length = d.cum.back();
  return d;
}

// Even-by-arc-length target samples of a prepared side: (t, point, uv) lists.
void loopfill_resample(const LoopfillDense& d, const int count, std::vector<double>& ts,
                     std::vector<gp_Pnt>& points, std::vector<gp_Pnt2d>& uvs) {
  ts.clear();
  points.clear();
  uvs.clear();
  const bool has_uv = !d.uvs.empty();
  std::size_t k = 0;
  for (int i = 0; i < count; ++i) {
    const double target = d.length * i / (count - 1);
    while (k + 1 < d.cum.size() && d.cum[k + 1] < target) ++k;
    double f = 0.0;
    if (k + 1 < d.cum.size()) {
      const double seg = d.cum[k + 1] - d.cum[k];
      if (seg > 0.0) f = (target - d.cum[k]) / seg;
    }
    f = std::clamp(f, 0.0, 1.0);
    const std::size_t k1 = std::min(k + 1, d.ts.size() - 1);
    ts.push_back(d.ts[k] + f * (d.ts[k1] - d.ts[k]));
    if (has_uv) {
      const gp_Pnt2d a = d.uvs[k];
      const gp_Pnt2d b = d.uvs[k1];
      uvs.emplace_back(a.X() + f * (b.X() - a.X()), a.Y() + f * (b.Y() - a.Y()));
      points.push_back(gp_Pnt());  // filled by the caller from the surface
    } else {
      points.push_back(gp_Pnt(d.points[k].XYZ() + (d.points[k1].XYZ() - d.points[k].XYZ()) * f));
    }
  }
}

}  // namespace

// Sample the loop inputs on the replay stack into a flat double buffer:
// [input_count, total_samples] then per input [count, has_surface] followed
// by count records of 11 doubles: point (surface point for surface edges),
// normal, cross direction B, normal curvature in B, source parameter
// fraction. Returns 1 (writing nothing) when `capacity` doubles are too few
// (`*required` then holds the needed count), kOk when written.
extern "C" std::int32_t narwhal_occt_adapter_replay_loopfill_sample(
    void* const context, const std::size_t curve_count, const std::size_t surface_count,
    double* const out, const std::size_t capacity, std::size_t* const required,
    const std::size_t edge_count, const std::int32_t* const edge_indices) noexcept {
  if (out == nullptr || required == nullptr) return kInvalidArgument;
  return surface_guard(context, [&](RecipeReplay& replay) {
    const std::vector<LoopfillInput> inputs = loopfill_inputs(replay, curve_count, surface_count, edge_count, edge_indices, false);
    if (inputs.empty()) throw SurfaceRefusal{};
    std::vector<LoopfillDense> prepared;
    prepared.reserve(inputs.size());
    double total = 0.0;
    for (const LoopfillInput& in : inputs) {
      prepared.push_back(loopfill_prepare(in));
      total += prepared.back().length;
    }
    if (!(total > 0.0)) throw SurfaceRefusal{};
    std::vector<double> all;
    all.push_back(static_cast<double>(inputs.size()));
    std::size_t total_samples = 0;
    for (const LoopfillDense& d : prepared) {
      int count = static_cast<int>(std::round(160.0 * d.length / total));
      count = std::clamp(count, 10, 80);
      count |= 1;
      total_samples += static_cast<std::size_t>(count);
    }
    all.push_back(static_cast<double>(total_samples));
    for (const LoopfillDense& d : prepared) {
      int count = static_cast<int>(std::round(160.0 * d.length / total));
      count = std::clamp(count, 10, 80);
      count |= 1;
      const bool has_surface = !d.in.support.IsNull();
      all.push_back(static_cast<double>(count));
      all.push_back(has_surface ? 1.0 : 0.0);
      std::vector<double> ts;
      std::vector<gp_Pnt> points;
      std::vector<gp_Pnt2d> uvs;
      loopfill_resample(d, count, ts, points, uvs);
      const Handle(Geom_Surface) surf =
          has_surface ? BRep_Tool::Surface(d.in.support) : Handle(Geom_Surface)();
      const bool reversed = has_surface && d.in.support.Orientation() == TopAbs_REVERSED;
      std::vector<gp_Vec> normals(static_cast<std::size_t>(count));
      std::vector<gp_Vec> crosses(static_cast<std::size_t>(count));
      std::vector<double> curv(static_cast<std::size_t>(count), 0.0);
      for (int i = 0; i < count; ++i) {
        const std::size_t ii = static_cast<std::size_t>(i);
        if (!has_surface) continue;
        gp_Pnt p;
        gp_Vec su, sv, suu, suv, svv;
        surf->D2(uvs[ii].X(), uvs[ii].Y(), p, su, sv, suu, suv, svv);
        points[ii] = p;
        gp_Vec n = su.Crossed(sv);
        if (n.Magnitude() > 1e-300) {
          n.Normalize();
        } else {
          n = gp_Vec(0.0, 0.0, 1.0);
        }
        if (reversed) n.Reverse();
        normals[ii] = n;
        // Tangent along the edge from the resampled neighbours.
        gp_Vec along;
        if (count == 2) {
          along = gp_Vec(points[1].XYZ() - points[0].XYZ());
        } else if (i == 0) {
          along = gp_Vec(points[1].XYZ() - points[0].XYZ());
        } else if (i == count - 1) {
          along = gp_Vec(points[ii].XYZ() - points[ii - 1].XYZ());
        } else {
          along = gp_Vec(points[ii + 1].XYZ() - points[ii - 1].XYZ());
        }
        if (along.Magnitude() > 1e-300) along.Normalize();
        gp_Vec b = along.Crossed(n);  // away from the neighbour (into the patch)
        if (b.Magnitude() > 1e-300) b.Normalize();
        crosses[ii] = b;
        const double e = su.Dot(su), f = su.Dot(sv), g = sv.Dot(sv);
        const double pp = b.Dot(su), qq = b.Dot(sv);
        const double det = e * g - f * f;
        if (std::abs(det) > 1e-300) {
          const double a = (pp * g - qq * f) / det;
          const double bb = (qq * e - pp * f) / det;
          curv[ii] = a * a * suu.Dot(n) + 2.0 * a * bb * suv.Dot(n) + bb * bb * svv.Dot(n);
          if (reversed) curv[ii] = -curv[ii];
        }
      }
      for (int i = 0; i < count; ++i) {
        const std::size_t ii = static_cast<std::size_t>(i);
        const gp_Pnt& p = points[ii];
        all.push_back(p.X());
        all.push_back(p.Y());
        all.push_back(p.Z());
        const gp_Vec& n = normals[ii];
        all.push_back(n.X());
        all.push_back(n.Y());
        all.push_back(n.Z());
        const gp_Vec& b = crosses[ii];
        all.push_back(b.X());
        all.push_back(b.Y());
        all.push_back(b.Z());
        all.push_back(curv[ii]);
        const double range = d.t_last - d.t_first;
        all.push_back(range != 0.0 ? (ts[ii] - d.t_first) / range : 0.0);
      }
    }
    *required = all.size();
    if (all.size() > capacity) return 1;
    std::copy(all.begin(), all.end(), out);
    return kOk;
  });
}

// Build the solved net into one trimmed face on the replay stack (popping the
// sampled inputs): BSpline surface from the poles/knots, one interpolated
// edge per loop side through its (u, v) samples, wired and faced. `poles` is
// row-major i (u) by j (v); `side_uv` holds the loop-ordered (u, v) samples
// with `side_counts` per side; the knot vectors are the full clamped vectors
// (length nu+degree+1 / nv+degree+1).
extern "C" std::int32_t narwhal_occt_adapter_replay_loopfill_build(
    void* const context, const std::size_t curve_count, const std::size_t surface_count,
    const std::int32_t degree, const std::int32_t nu, const std::int32_t nv,
    const double* const poles, const double* const knots_u, const std::size_t knots_u_len,
    const double* const knots_v, const std::size_t knots_v_len, const double* const side_uv,
    const std::int32_t* const side_counts, const std::size_t side_count,
    const double tolerance, const std::size_t edge_count,
    const std::int32_t* const edge_indices) noexcept {
  if (poles == nullptr || knots_u == nullptr || knots_v == nullptr || side_uv == nullptr ||
      side_counts == nullptr || degree < 1 || nu <= degree || nv <= degree ||
      knots_u_len != static_cast<std::size_t>(nu + degree + 1) ||
      knots_v_len != static_cast<std::size_t>(nv + degree + 1) || side_count == 0 ||
      !(tolerance > 0.0)) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    const std::vector<LoopfillInput> inputs =
        loopfill_inputs(replay, curve_count, surface_count, edge_count, edge_indices, true);
    const auto distinct = [](const double* full, const std::size_t len,
                             NCollection_Array1<double>& k, NCollection_Array1<int>& m) {
      std::vector<double> vals;
      std::vector<int> mults;
      for (std::size_t i = 0; i < len; ++i) {
        if (!vals.empty() && vals.back() == full[i]) {
          ++mults.back();
        } else {
          vals.push_back(full[i]);
          mults.push_back(1);
        }
      }
      k = NCollection_Array1<double>(1, static_cast<int>(vals.size()));
      m = NCollection_Array1<int>(1, static_cast<int>(vals.size()));
      for (std::size_t i = 0; i < vals.size(); ++i) {
        k.SetValue(static_cast<int>(i) + 1, vals[i]);
        m.SetValue(static_cast<int>(i) + 1, mults[i]);
      }
    };
    NCollection_Array1<double> uk(1, 1), vk(1, 1);
    NCollection_Array1<int> um(1, 1), vm(1, 1);
    distinct(knots_u, knots_u_len, uk, um);
    distinct(knots_v, knots_v_len, vk, vm);
    TColgp_Array2OfPnt parr(1, nu, 1, nv);
    for (std::int32_t i = 0; i < nu; ++i) {
      for (std::int32_t j = 0; j < nv; ++j) {
        const std::size_t o = (static_cast<std::size_t>(i) * static_cast<std::size_t>(nv) +
                               static_cast<std::size_t>(j)) *
                              3;
        parr(i + 1, j + 1) = gp_Pnt(poles[o], poles[o + 1], poles[o + 2]);
      }
    }
    const Handle(Geom_BSplineSurface) surface =
        new Geom_BSplineSurface(parr, uk, vk, um, vm, degree, degree);
    // Trim with the loop's own 3D edges (the patch_adapter pattern): connect
    // them to wires and face the largest closed one on the new surface;
    // ShapeFix projects within `tolerance` (the caller inflates it past the
    // measured fit deviation). The (u, v) samples are not needed here.
    (void)side_uv;
    (void)side_counts;
    (void)side_count;
    Handle(NCollection_HSequence<TopoDS_Shape>) edges = new NCollection_HSequence<TopoDS_Shape>();
    for (const LoopfillInput& in : inputs) edges->Append(in.edge);
    Handle(NCollection_HSequence<TopoDS_Shape>) loops;
    ShapeAnalysis_FreeBounds::ConnectEdgesToWires(edges, tolerance, false, loops);
    TopoDS_Wire outer;
    double best = -1.0;
    for (int i = 1; i <= loops->Length(); ++i) {
      const TopoDS_Wire w = TopoDS::Wire(loops->Value(i));
      if (!BRep_Tool::IsClosed(w)) continue;
      Bnd_Box box;
      BRepBndLib::Add(w, box);
      const double extent = box.IsVoid() ? 0.0 : box.SquareExtent();
      if (extent > best) {
        best = extent;
        outer = w;
      }
    }
    if (outer.IsNull()) throw SurfaceRefusal{};
    BRepBuilderAPI_MakeFace mkface(surface, outer, Standard_True);
    if (!mkface.IsDone()) throw SurfaceRefusal{};
    Handle(ShapeFix_Face) fix = new ShapeFix_Face(mkface.Face());
    fix->SetPrecision(tolerance);
    fix->SetMaxTolerance(tolerance);
    fix->Perform();
    fix->FixOrientation();
    const TopoDS_Face face = fix->Face();
    if (!BRepCheck_Analyzer(face, true).IsValid()) throw SurfaceRefusal{};
    replay.stack.push_back(face);
    return kOk;
  });
}

// Build a solved Square net into one UNTRIMMED face on the replay stack
// (popping the sampled inputs): BSpline surface from the poles/knots, faced
// whole (the patch_adapter untrimmed path). Degrees may differ per
// direction; knot vectors are the full clamped vectors.
extern "C" std::int32_t narwhal_occt_adapter_replay_loopfill_build_untrimmed(
    void* const context, const std::size_t curve_count, const std::size_t surface_count,
    const std::int32_t degree_u, const std::int32_t degree_v, const std::int32_t nu,
    const std::int32_t nv, const double* const poles, const double* const knots_u,
    const std::size_t knots_u_len, const double* const knots_v,
    const std::size_t knots_v_len,
    const std::size_t edge_count, const std::int32_t* const edge_indices) noexcept {
  if (poles == nullptr || knots_u == nullptr || knots_v == nullptr || degree_u < 1 ||
      degree_v < 1 || nu <= degree_u || nv <= degree_v ||
      knots_u_len != static_cast<std::size_t>(nu + degree_u + 1) ||
      knots_v_len != static_cast<std::size_t>(nv + degree_v + 1)) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    (void)loopfill_inputs(replay, curve_count, surface_count, edge_count, edge_indices, true);
    const auto distinct = [](const double* full, const std::size_t len,
                             NCollection_Array1<double>& k, NCollection_Array1<int>& m) {
      std::vector<double> vals;
      std::vector<int> mults;
      for (std::size_t i = 0; i < len; ++i) {
        if (!vals.empty() && vals.back() == full[i]) {
          ++mults.back();
        } else {
          vals.push_back(full[i]);
          mults.push_back(1);
        }
      }
      k = NCollection_Array1<double>(1, static_cast<int>(vals.size()));
      m = NCollection_Array1<int>(1, static_cast<int>(vals.size()));
      for (std::size_t i = 0; i < vals.size(); ++i) {
        k.SetValue(static_cast<int>(i) + 1, vals[i]);
        m.SetValue(static_cast<int>(i) + 1, mults[i]);
      }
    };
    NCollection_Array1<double> uk(1, 1), vk(1, 1);
    NCollection_Array1<int> um(1, 1), vm(1, 1);
    distinct(knots_u, knots_u_len, uk, um);
    distinct(knots_v, knots_v_len, vk, vm);
    TColgp_Array2OfPnt parr(1, nu, 1, nv);
    for (std::int32_t i = 0; i < nu; ++i) {
      for (std::int32_t j = 0; j < nv; ++j) {
        const std::size_t o = (static_cast<std::size_t>(i) * static_cast<std::size_t>(nv) +
                               static_cast<std::size_t>(j)) *
                              3;
        parr(i + 1, j + 1) = gp_Pnt(poles[o], poles[o + 1], poles[o + 2]);
      }
    }
    const Handle(Geom_BSplineSurface) surface =
        new Geom_BSplineSurface(parr, uk, vk, um, vm, degree_u, degree_v);
    const TopoDS_Face face = BRepBuilderAPI_MakeFace(surface, Precision::Confusion()).Face();
    if (!BRepCheck_Analyzer(face, true).IsValid()) throw SurfaceRefusal{};
    replay.stack.push_back(face);
    return kOk;
  });
}
