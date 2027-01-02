// Patch (#1587): a plate surface fitted through curves, points and naked surface edges
// (OCCT GeomPlate_BuildPlateSurface), approximated to ONE exact NURBS face and optionally
// trimmed to the closed boundary the input curves/edges form. Included after
// recipe_surfaces.inc. A plate fit is APPROXIMATE by nature: the measured deviations to
// every input are reported, never hidden.

#include <Adaptor3d_CurveOnSurface.hxx>
#include <BRepAdaptor_Curve2d.hxx>
#include <BRepFill_CurveConstraint.hxx>
#include <math_Gauss.hxx>
#include <math_Matrix.hxx>
#include <math_Vector.hxx>
#include <Extrema_ExtPC.hxx>
#include <GeomPlate_BuildPlateSurface.hxx>
#include <GeomPlate_CurveConstraint.hxx>
#include <GeomPlate_MakeApprox.hxx>
#include <GeomPlate_PointConstraint.hxx>
#include <GeomPlate_Surface.hxx>
#include <ShapeAnalysis_FreeBounds.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeFix_Wire.hxx>
#include <TColgp_Array2OfPnt.hxx>

namespace {

// Clamped uniform cubic knots on [0, 1] with `spans` spans (full vector).
std::vector<double> patch_uniform_knots(const std::uint32_t spans) {
  std::vector<double> k(4, 0.0);
  for (std::uint32_t i = 1; i < spans; ++i) k.push_back(static_cast<double>(i) / spans);
  k.insert(k.end(), 4, 1.0);
  return k;
}

// All n cubic basis functions at t (Cox-de Boor).
std::vector<double> patch_basis(const std::vector<double>& k, const int n, const double t) {
  const int p = 3;
  std::vector<double> b(k.size() - 1, 0.0);
  for (std::size_t i = 0; i + 1 < k.size(); ++i) {
    if ((t >= k[i] && t < k[i + 1]) || (t >= 1.0 && k[i] < 1.0 && k[i + 1] >= 1.0)) b[i] = 1.0;
  }
  for (int d = 1; d <= p; ++d) {
    for (std::size_t i = 0; i + d + 1 < k.size(); ++i) {
      double v = 0.0;
      if (k[i + d] > k[i]) v += (t - k[i]) / (k[i + d] - k[i]) * b[i];
      if (k[i + d + 1] > k[i + 1]) v += (k[i + d + 1] - t) / (k[i + d + 1] - k[i + 1]) * b[i + 1];
      b[i] = v;
    }
  }
  b.resize(static_cast<std::size_t>(n));
  return b;
}

// Least-squares poles c (n of them) minimising sum |sum_k B[s][k] c[k] - y[s]|^2, plus
// (stiffness > 1) a bending penalty on the poles' second differences: Stiffness, OURS
// mapping of the reference's "how much the best fit deforms" (1 = no penalty; the weight
// grows with stiffness - 1 relative to the fit's own scale, so very large values approach
// the straightest surface the boundary allows). The deviation is measured afterwards.
std::vector<gp_XYZ> patch_lsq(const std::vector<std::vector<double>>& basis,
                              const std::vector<gp_XYZ>& y, const int n,
                              const double stiffness) {
  math_Matrix a(1, n, 1, n, 0.0);
  math_Vector bx(1, n, 0.0), by(1, n, 0.0), bz(1, n, 0.0);
  for (std::size_t s = 0; s < basis.size(); ++s) {
    for (int i = 0; i < n; ++i) {
      const double wi = basis[s][static_cast<std::size_t>(i)];
      if (wi == 0.0) continue;
      bx(i + 1) += wi * y[s].X();
      by(i + 1) += wi * y[s].Y();
      bz(i + 1) += wi * y[s].Z();
      for (int j = 0; j < n; ++j) a(i + 1, j + 1) += wi * basis[s][static_cast<std::size_t>(j)];
    }
  }
  if (stiffness > 1.0 && n >= 3) {
    double trace = 0.0;
    for (int i = 1; i <= n; ++i) trace += a(i, i);
    const double lambda = 0.05 * (stiffness - 1.0) * trace / n;
    for (int i = 0; i + 2 < n; ++i) {
      const int idx[3] = {i + 1, i + 2, i + 3};
      const double d[3] = {1.0, -2.0, 1.0};
      for (int r = 0; r < 3; ++r) {
        for (int c = 0; c < 3; ++c) a(idx[r], idx[c]) += lambda * d[r] * d[c];
      }
    }
  }
  math_Gauss g(a);
  if (!g.IsDone()) throw SurfaceKernelFailure{};
  math_Vector x(1, n), yv(1, n), z(1, n);
  g.Solve(bx, x);
  g.Solve(by, yv);
  g.Solve(bz, z);
  std::vector<gp_XYZ> out(static_cast<std::size_t>(n));
  for (int i = 0; i < n; ++i) out[static_cast<std::size_t>(i)] = gp_XYZ(x(i + 1), yv(i + 1), z(i + 1));
  return out;
}

struct PatchInput {
  TopoDS_Edge edge;     // the 3D input (a curve's edge or a naked edge)
  TopoDS_Face support;  // non-null for a naked edge
};

// Whether two input edges run along the same curve, in either direction, within `tolerance`.
bool patch_same_edge(const TopoDS_Edge& a, const TopoDS_Edge& b, const double tolerance) {
  const BRepAdaptor_Curve ca(a), cb(b);
  const double a0 = ca.FirstParameter(), a1 = ca.LastParameter();
  const double b0 = cb.FirstParameter(), b1 = cb.LastParameter();
  const auto on = [&](const gp_Pnt& p, const gp_Pnt& q) { return p.Distance(q) <= tolerance; };
  const bool same = on(ca.Value(a0), cb.Value(b0)) && on(ca.Value(a1), cb.Value(b1));
  const bool turned = on(ca.Value(a0), cb.Value(b1)) && on(ca.Value(a1), cb.Value(b0));
  if (!same && !turned) return false;
  const int n = 16;
  for (int i = 1; i < n; ++i) {
    const gp_Pnt p = ca.Value(a0 + (a1 - a0) * i / n);
    const Extrema_ExtPC near(p, cb, b0, b1);
    double best = std::numeric_limits<double>::infinity();
    if (near.IsDone()) {
      for (int k = 1; k <= near.NbExt(); ++k) best = std::min(best, near.SquareDistance(k));
    }
    if (!(best <= tolerance * tolerance)) return false;
  }
  return true;
}

// Max distance from `n` samples of `edge` to `surface`.
double patch_curve_deviation(const TopoDS_Edge& edge, const Handle(Geom_Surface)& surface,
                             const int n) {
  const BRepAdaptor_Curve curve(edge);
  double worst = 0.0;
  for (int i = 0; i <= n; ++i) {
    const double t = curve.FirstParameter() +
                     (curve.LastParameter() - curve.FirstParameter()) * i / n;
    GeomAPI_ProjectPointOnSurf proj(curve.Value(t), surface);
    if (proj.NbPoints() == 0) return std::numeric_limits<double>::infinity();
    worst = std::max(worst, proj.LowerDistance());
  }
  return worst;
}

// Max angle (degrees) between the patch normal and the support face normal along a naked
// edge, ignoring the normals' sign (tangency, not orientation).
double patch_edge_angle(const PatchInput& in, const Handle(Geom_Surface)& surface, const int n) {
  const BRepAdaptor_Curve curve(in.edge);
  const BRepAdaptor_Surface support(in.support);
  const Handle(Geom_Surface) host = BRep_Tool::Surface(in.support);
  double worst = 0.0;
  for (int i = 1; i < n; ++i) {
    const double t = curve.FirstParameter() +
                     (curve.LastParameter() - curve.FirstParameter()) * i / n;
    const gp_Pnt p = curve.Value(t);
    GeomAPI_ProjectPointOnSurf a(p, surface);
    GeomAPI_ProjectPointOnSurf b(p, host);
    if (a.NbPoints() == 0 || b.NbPoints() == 0) continue;
    double ua, va, ub, vb;
    a.LowerDistanceParameters(ua, va);
    b.LowerDistanceParameters(ub, vb);
    gp_Pnt q;
    gp_Vec du, dv, eu, ev;
    surface->D1(ua, va, q, du, dv);
    host->D1(ub, vb, q, eu, ev);
    const gp_Vec na = du.Crossed(dv);
    const gp_Vec nb = eu.Crossed(ev);
    if (na.Magnitude() < 1e-12 || nb.Magnitude() < 1e-12) continue;
    double ang = na.Angle(nb);
    ang = std::min(ang, M_PI - ang);
    worst = std::max(worst, ang * 180.0 / M_PI);
  }
  return worst;
}

}  // namespace

// Stack in (pushed by Rust): `curve_count` wires (the input curves), then `surface_count`
// shapes whose naked edges are inputs, then (has_start) the starting surface on top.
// flags: bit 0 AdjustTangency (naked edges are G1 constraints), bit 1 AutomaticTrim,
// bit 2 PreserveEdges (the starting surface's boundary edges are G0 constraints; needs
// has_start). sample_spacing > 0: each input curve/edge is sampled every sample_spacing
// along its length, at least 8 points (MEASURED help: "The minimum is eight points per
// curve"), at most 2000 (OURS cap); <= 0 keeps the OURS default max(30, 4 * spans).
// report[0..8]: curve deviation, point deviation, edge angle (deg), spans u, spans v,
// trimmed (0/1), plate G0 error, constraint count, total curve sample points.
extern "C" std::int32_t narwhal_occt_adapter_replay_patch(
    void* const context, const std::size_t curve_count, const std::size_t surface_count,
    const std::uint32_t has_start, const double* const points, const std::size_t point_count,
    const std::uint32_t spans_u, const std::uint32_t spans_v, const std::uint32_t flags,
    const double tolerance, const double stiffness, const double sample_spacing,
    double* const report) noexcept {
  if (report == nullptr || (point_count != 0 && points == nullptr) ||
      spans_u > 100 || spans_v > 100 || !(tolerance > 0.0) ||
      !(stiffness >= 1.0) || !std::isfinite(stiffness) || !std::isfinite(sample_spacing) ||
      ((flags & 4U) != 0 && !has_start)) {
    return kInvalidArgument;
  }
  return surface_guard(context, [&](RecipeReplay& replay) {
    if (replay.wires.size() < curve_count ||
        replay.stack.size() < surface_count + (has_start ? 1 : 0)) {
      return kInvalidArgument;
    }
    const bool tangency = (flags & 1U) != 0;
    const bool trim = (flags & 2U) != 0;
    const bool preserve = (flags & 4U) != 0;
    Handle(Geom_Surface) start;
    std::vector<TopoDS_Edge> clamped;
    if (has_start) {
      const TopoDS_Shape s = pop_shape(replay);
      TopExp_Explorer f(s, TopAbs_FACE);
      if (!f.More()) throw SurfaceRefusal{};
      start = BRep_Tool::Surface(TopoDS::Face(f.Current()));
      if (preserve) {
        // OURS: "clamps the edges of the starting surface in place" (MEASURED help) as G0
        // curve constraints on the starting face's outer boundary.
        const TopoDS_Wire outer = BRepTools::OuterWire(TopoDS::Face(f.Current()));
        for (TopExp_Explorer e(outer, TopAbs_EDGE); e.More(); e.Next()) {
          if (!BRep_Tool::Degenerated(TopoDS::Edge(e.Current()))) {
            clamped.push_back(TopoDS::Edge(e.Current()));
          }
        }
      }
    }
    std::vector<PatchInput> inputs;
    std::vector<TopoDS_Shape> surfaces(replay.stack.end() - static_cast<std::ptrdiff_t>(surface_count),
                                       replay.stack.end());
    replay.stack.resize(replay.stack.size() - surface_count);
    std::vector<TopoDS_Wire> wires(replay.wires.end() - static_cast<std::ptrdiff_t>(curve_count),
                                   replay.wires.end());
    replay.wires.resize(replay.wires.size() - curve_count);
    for (const TopoDS_Wire& w : wires) {
      for (TopExp_Explorer e(w, TopAbs_EDGE); e.More(); e.Next()) {
        inputs.push_back({TopoDS::Edge(e.Current()), TopoDS_Face()});
      }
    }
    for (const TopoDS_Shape& s : surfaces) {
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
    // An input that lies on an earlier one asks for nothing new, and the plate solver fails
    // on such a pair or reads through a null pointer: each curve is given to it once.
    std::vector<PatchInput> once;
    for (const PatchInput& in : inputs) {
      const auto same = [&](const PatchInput& o) {
        return patch_same_edge(in.edge, o.edge, Precision::Confusion());
      };
      if (std::none_of(once.begin(), once.end(), same)) once.push_back(in);
    }
    inputs.swap(once);
    if (inputs.empty() && point_count < 3) throw SurfaceRefusal{};
    const int npt = static_cast<int>(std::max<std::uint32_t>(30, 4 * std::max(spans_u, spans_v)));
    GeomPlate_BuildPlateSurface plate(3, npt, 3, 1e-5, tolerance, 0.01, 0.1, false);
    if (!start.IsNull()) plate.LoadInitSurface(start);
    std::size_t samples = 0;
    const auto count = [&](const TopoDS_Edge& e) -> int {
      if (!(sample_spacing > 0.0)) return npt;
      BRepAdaptor_Curve c(e);
      const double len = GCPnts_AbscissaPoint::Length(c, 1.0e-9);
      const double n = std::ceil(len / sample_spacing) + 1.0;
      return static_cast<int>(std::clamp(n, 8.0, 2000.0));
    };
    for (const TopoDS_Edge& e : clamped) {
      const int n = count(e);
      samples += static_cast<std::size_t>(n);
      plate.Add(new GeomPlate_CurveConstraint(new BRepAdaptor_Curve(e), 0, n, tolerance));
    }
    for (const PatchInput& in : inputs) {
      const int n = count(in.edge);
      samples += static_cast<std::size_t>(n);
      if (!in.support.IsNull() && tangency) {
        Handle(BRepAdaptor_Surface) hs = new BRepAdaptor_Surface(in.support);
        Handle(BRepAdaptor_Curve2d) hc = new BRepAdaptor_Curve2d(in.edge, in.support);
        Handle(Adaptor3d_CurveOnSurface) cos = new Adaptor3d_CurveOnSurface(hc, hs);
        plate.Add(new BRepFill_CurveConstraint(cos, 1, n, tolerance));
      } else {
        Handle(BRepAdaptor_Curve) c = new BRepAdaptor_Curve(in.edge);
        plate.Add(new GeomPlate_CurveConstraint(c, 0, n, tolerance));
      }
    }
    for (std::size_t i = 0; i < point_count; ++i) {
      const gp_Pnt p(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
      plate.Add(new GeomPlate_PointConstraint(p, 0, tolerance));
    }
    plate.Perform();
    if (!plate.IsDone()) return kKernelFailure;
    const Handle(GeomPlate_Surface) ps = plate.Surface();
    const int approx_budget = (spans_u == 0 || spans_v == 0)
        ? 1 + 24 * 24
        : 1 + static_cast<int>(spans_u * spans_v);
    GeomPlate_MakeApprox approx(ps, tolerance, approx_budget, 8,
                                tolerance * 10.0, 0, GeomAbs_C1, 1.1);
    const Handle(Geom_BSplineSurface) fitted = approx.Surface();
    if (fitted.IsNull()) return kKernelFailure;
    double u0, u1, v0, v1;
    fitted->Bounds(u0, u1, v0, v1);
    // OURS: exactly spans_u x spans_v uniform cubic spans -- a least-squares fit of the
    // plate itself, sampled on a tensor grid over the approximation's domain (separable
    // normal equations: rows, then columns). spans 0 = auto: try a ladder of span counts
    // and keep the first refit whose measured deviation stays within tolerance (the
    // MakeFilling approximation-budget pattern), else the closest one.
    struct RefitOut {
      Handle(Geom_BSplineSurface) surface;
      double curve_dev;
      double point_dev;
      double edge_angle;
    };
    auto refit = [&](std::uint32_t su, std::uint32_t sv) -> RefitOut {
    const std::vector<double> ku = patch_uniform_knots(su);
    const std::vector<double> kv = patch_uniform_knots(sv);
    const int nu = static_cast<int>(su) + 3;
    const int nv = static_cast<int>(sv) + 3;
    const int mu = 4 * nu, mv = 4 * nv;
    std::vector<std::vector<double>> bu(mu), bv(mv);
    for (int i = 0; i < mu; ++i) bu[i] = patch_basis(ku, nu, static_cast<double>(i) / (mu - 1));
    for (int j = 0; j < mv; ++j) bv[j] = patch_basis(kv, nv, static_cast<double>(j) / (mv - 1));
    std::vector<std::vector<gp_XYZ>> q(mu, std::vector<gp_XYZ>(mv));
    for (int i = 0; i < mu; ++i) {
      for (int j = 0; j < mv; ++j) {
        q[i][j] = ps->Value(u0 + (u1 - u0) * i / (mu - 1), v0 + (v1 - v0) * j / (mv - 1)).XYZ();
      }
    }
    // Columns first: for each sample row i, fit nv poles along v.
    std::vector<std::vector<gp_XYZ>> r(mu);
    for (int i = 0; i < mu; ++i) r[i] = patch_lsq(bv, q[i], nv, stiffness);
    TColgp_Array2OfPnt poles(1, nu, 1, nv);
    for (int j = 0; j < nv; ++j) {
      std::vector<gp_XYZ> column(mu);
      for (int i = 0; i < mu; ++i) column[i] = r[i][j];
      const std::vector<gp_XYZ> c = patch_lsq(bu, column, nu, stiffness);
      for (int i = 0; i < nu; ++i) poles(i + 1, j + 1) = gp_Pnt(c[i]);
    }
    const auto knots = [](const std::uint32_t spans, NCollection_Array1<double>& k,
                          NCollection_Array1<int>& m) {
      for (std::uint32_t i = 0; i <= spans; ++i) {
        k(static_cast<int>(i) + 1) = static_cast<double>(i) / spans;
        m(static_cast<int>(i) + 1) = (i == 0 || i == spans) ? 4 : 1;
      }
    };
    NCollection_Array1<double> uk(1, static_cast<int>(su) + 1), vk(1, static_cast<int>(sv) + 1);
    NCollection_Array1<int> um(1, static_cast<int>(su) + 1), vm(1, static_cast<int>(sv) + 1);
    knots(su, uk, um);
    knots(sv, vk, vm);
    const Handle(Geom_BSplineSurface) surface = new Geom_BSplineSurface(poles, uk, vk, um, vm, 3, 3);
    double curve_dev = 0.0, edge_angle = 0.0, point_dev = 0.0;
    for (const PatchInput& in : inputs) {
      curve_dev = std::max(curve_dev, patch_curve_deviation(in.edge, surface, 4 * npt));
      if (!in.support.IsNull()) edge_angle = std::max(edge_angle, patch_edge_angle(in, surface, 4 * npt));
    }
    for (const TopoDS_Edge& e : clamped) {
      curve_dev = std::max(curve_dev, patch_curve_deviation(e, surface, 4 * npt));
    }
    for (std::size_t i = 0; i < point_count; ++i) {
      GeomAPI_ProjectPointOnSurf proj(gp_Pnt(points[3 * i], points[3 * i + 1], points[3 * i + 2]),
                                      surface);
      point_dev = std::max(point_dev, proj.NbPoints() ? proj.LowerDistance()
                                                      : std::numeric_limits<double>::infinity());
    }
      return {surface, curve_dev, point_dev, edge_angle};
    };
    std::vector<std::pair<std::uint32_t, std::uint32_t>> candidates;
    if (spans_u == 0 && spans_v == 0) {
      for (std::uint32_t n : {4u, 6u, 10u, 16u, 24u}) candidates.emplace_back(n, n);
    } else if (spans_u == 0) {
      for (std::uint32_t n : {4u, 6u, 10u, 16u, 24u}) candidates.emplace_back(n, spans_v);
    } else if (spans_v == 0) {
      for (std::uint32_t n : {4u, 6u, 10u, 16u, 24u}) candidates.emplace_back(spans_u, n);
    } else {
      candidates.emplace_back(spans_u, spans_v);
    }
    RefitOut best{};
    double best_score = std::numeric_limits<double>::infinity();
    for (const auto& cand : candidates) {
      RefitOut cur = refit(cand.first, cand.second);
      const double score = std::max(cur.curve_dev, cur.point_dev);
      if (score < best_score) {
        best = cur;
        best_score = score;
      }
      if (score <= tolerance) break;
    }
    const Handle(Geom_BSplineSurface) surface = best.surface;
    const double curve_dev = best.curve_dev;
    const double edge_angle = best.edge_angle;
    const double point_dev = best.point_dev;
    TopoDS_Face face = BRepBuilderAPI_MakeFace(surface, Precision::Confusion()).Face();
    bool trimmed = false;
    if (trim && !inputs.empty()) {
      Handle(NCollection_HSequence<TopoDS_Shape>) edges = new NCollection_HSequence<TopoDS_Shape>();
      for (const PatchInput& in : inputs) edges->Append(in.edge);
      Handle(NCollection_HSequence<TopoDS_Shape>) loops;
      ShapeAnalysis_FreeBounds::ConnectEdgesToWires(edges, tolerance, false, loops);
      TopoDS_Wire outer;
      double best = -1.0;
      for (int i = 1; i <= loops->Length(); ++i) {
        const TopoDS_Wire w = TopoDS::Wire(loops->Value(i));
        if (!BRep_Tool::IsClosed(w)) continue;
        Bnd_Box box;
        BRepBndLib::Add(w, box);
        const double size = box.IsVoid() ? 0.0 : box.SquareExtent();
        if (size > best) {
          best = size;
          outer = w;
        }
      }
      if (!outer.IsNull()) {
        BRepBuilderAPI_MakeFace mk(surface, outer, true);
        if (mk.IsDone()) {
          Handle(ShapeFix_Face) fix = new ShapeFix_Face(mk.Face());
          fix->SetPrecision(tolerance);
          fix->SetMaxTolerance(std::max(tolerance, 2.0 * curve_dev));
          fix->Perform();
          fix->FixOrientation();
          const TopoDS_Face candidate = fix->Face();
          if (BRepCheck_Analyzer(candidate, true).IsValid()) {
            face = candidate;
            trimmed = true;
          }
        }
      }
    }
    report[0] = curve_dev;
    report[1] = point_dev;
    report[2] = edge_angle;
    report[3] = static_cast<double>(surface->NbUKnots() - 1);
    report[4] = static_cast<double>(surface->NbVKnots() - 1);
    report[5] = trimmed ? 1.0 : 0.0;
    report[6] = plate.G0Error();
    report[7] = static_cast<double>(inputs.size() + clamped.size() + point_count);
    report[8] = static_cast<double>(samples);
    replay.stack.push_back(face);
    return kOk;
  });
}
