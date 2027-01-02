// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: ConnectSrf (#1694) where at least one of the two surfaces is curved. Included by
// connect_srf.inc, which keeps the planar pair.
//
// Each input is a SHEET: a surface with one direction that leaves it at the picked side
// (`s`, 0 on that side, above 0 past it) and one along that side (`w`). The surface itself is
// never approximated:
//   Smooth  a plane, cylinder, cone, sphere or torus is carried on as itself; an extruded
//           wall as itself along its direction, and along its profile by the last polynomial
//           (or rational) piece of the profile.
//   Line    the same wherever that is straight; past the end of a wall's profile (an arc
//           counts) the profile goes on along its tangent.
// The two carried-on surfaces are intersected in closed form: a line, circle, ellipse,
// parabola or hyperbola, or the profile of a wall sheared onto a plane (the same control
// points, weights and knots moved by one affine map). Any other crossing is refused: nothing
// is fitted. Of the stretches of such a curve that run from side to side of both sheets and
// share points, the one with the shortest way to the two picked sides, measured along the
// surfaces, is taken; it must lie wholly past, or wholly before, each picked side.
#include <ElSLib.hxx>
#include <ElCLib.hxx>
#include <BRepAlgoAPI_Splitter.hxx>
#include <GCPnts_AbscissaPoint.hxx>
#include <GeomConvert.hxx>
#include <GeomConvert_BSplineCurveToBezierCurve.hxx>
#include <GeomProjLib.hxx>
#include <Geom_Hyperbola.hxx>
#include <Geom_Parabola.hxx>
#include <Geom_SurfaceOfLinearExtrusion.hxx>
#include <ShapeAnalysis_ShapeTolerance.hxx>

namespace {
// How far a surface is carried on at most, times the size of both inputs together.
constexpr double kConnectReach = 10.0;
constexpr double kConnectTol = 1e-7;
constexpr int kConnectSamples = 2000;

struct ConnectSheet {
  bool planar = false;
  TopoDS_Face face;            // the input
  Handle(Geom_Surface) surface;  // carried on
  Handle(Geom_BSplineCurve) profile;  // of an extruded wall, else null
  bool profile_grows = false;  // carried on past the end of the profile
  int dir = 0;                 // the parameter of `s`: 0 U, 1 V
  double edge = 0, sign = 1;   // s = sign * (parameter - edge)
  double depth = 0;            // the input is s in -depth..0 (unused when planar)
  double w0 = 0, w1 = 0;
  double most = 0;             // the largest s the surface has
  gp_Pnt middle;               // of the picked side

  double period(int d) const {
    if (profile.IsNull() && (d == 0 ? surface->IsUPeriodic() : surface->IsVPeriodic()))
      return d == 0 ? surface->UPeriod() : surface->VPeriod();
    return 0.0;
  }
  gp_Pnt2d uv(double s, double w) const {
    const double x = edge + sign * s;
    return dir == 0 ? gp_Pnt2d(x, w) : gp_Pnt2d(w, x);
  }
  gp_Pnt at(double s, double w) const {
    const gp_Pnt2d p = uv(s, w);
    return surface->Value(p.X(), p.Y());
  }
};

// A curve both surfaces hold exactly.
struct ConnectCurve {
  Handle(Geom_Curve) curve;
  double first = 0, last = 0;
  bool closed = false;
  // For a wall: its parameter along the profile is the curve's own (1), or the constant
  // `ruling` (2).
  int along = 0;
  double ruling = 0;
};

// The stretch of a curve between the two ends of the picked side.
struct ConnectArc {
  double t0 = 0, t1 = 0;  // where w is w0, w1
  double s0 = 0, s1 = 0;
  double low = 0, high = 0;  // of s
  double away = 0;
};

double connect_size(const TopoDS_Shape& s) {
  Bnd_Box box;
  BRepBndLib::AddOptimal(s, box, false, false);
  if (box.IsVoid()) throw Standard_Failure("connect: empty");
  return std::sqrt(box.SquareExtent());
}

// `p` as (s, w) of the sheet; `t` its parameter on `c`.
gp_Pnt2d connect_place(const ConnectSheet& f, const ConnectCurve& c, double t, const gp_Pnt& p) {
  double u = 0, v = 0;
  if (!f.profile.IsNull()) {
    const auto wall = Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(f.surface);
    u = c.along == 2 ? c.ruling : t;
    v = gp_Vec(f.profile->Value(std::clamp(u, f.profile->FirstParameter(),
                                           f.profile->LastParameter())), p)
            .Dot(gp_Vec(wall->Direction()));
  } else {
    GeomAdaptor_Surface a(f.surface);
    switch (a.GetType()) {
      case GeomAbs_Plane: ElSLib::Parameters(a.Plane(), p, u, v); break;
      case GeomAbs_Cylinder: ElSLib::Parameters(a.Cylinder(), p, u, v); break;
      case GeomAbs_Cone: ElSLib::Parameters(a.Cone(), p, u, v); break;
      case GeomAbs_Sphere: ElSLib::Parameters(a.Sphere(), p, u, v); break;
      case GeomAbs_Torus: ElSLib::Parameters(a.Torus(), p, u, v); break;
      default: throw ConnectSrfRefusal{1};
    }
  }
  const double x = f.dir == 0 ? u : v;
  double w = f.dir == 0 ? v : u;
  double s = f.sign * (x - f.edge);
  // Once round from the far side of the input, and half way round from its middle.
  if (const double turn = f.period(f.dir); turn > 0)
    s = ElCLib::InPeriod(s, -f.depth - 1e-9, -f.depth - 1e-9 + turn);
  if (const double turn = f.period(1 - f.dir); turn > 0) {
    const double mid = 0.5 * (f.w0 + f.w1);
    w = ElCLib::InPeriod(w, mid - 0.5 * turn, mid + 0.5 * turn);
  }
  return {s, w};
}

// `b`, clamped, with one Bezier piece more: its last piece carried on over `grow` times its
// own parameter length, or (`line`) the tangent over the length `grow`.
Handle(Geom_BSplineCurve) connect_longer(const Handle(Geom_BSplineCurve)& b, bool line,
                                         double grow) {
  const int p = b->Degree(), n = b->NbPoles();
  GeomConvert_BSplineCurveToBezierCurve pieces(b);
  const Handle(Geom_BezierCurve) last = pieces.Arc(pieces.NbArcs());
  std::vector<gp_XYZ> q;
  std::vector<double> h;
  for (int i = 1; i <= p + 1; ++i) {
    h.push_back(last->Weight(i));
    q.push_back(last->Pole(i).XYZ() * h.back());
  }
  const double span = b->Knot(b->NbKnots()) - b->Knot(b->NbKnots() - 1);
  double step = span * grow;
  std::vector<gp_XYZ> q2;
  std::vector<double> h2;
  if (line) {
    gp_Pnt end;
    gp_Vec tangent;
    last->D1(1.0, end, tangent);
    if (tangent.Magnitude() <= Precision::Confusion()) throw ConnectSrfRefusal{8};
    // The parameter keeps its speed.
    step = grow * span / tangent.Magnitude();
    tangent.Normalize();
    for (int i = 0; i <= p; ++i) {
      h2.push_back(h[p]);
      q2.push_back((end.XYZ() + tangent.XYZ() * (grow * i / p)) * h[p]);
    }
  } else {
    for (int level = 0; level <= p; ++level) {
      q2.push_back(q.back());
      h2.push_back(h.back());
      for (std::size_t i = 0; i + 1 < q.size(); ++i) {
        q[i] = q[i] * -grow + q[i + 1] * (1.0 + grow);
        h[i] = h[i] * -grow + h[i + 1] * (1.0 + grow);
      }
      q.pop_back();
      h.pop_back();
    }
  }
  for (const double w : h2)
    if (!(w > 0.0) || !std::isfinite(w)) return {};
  const double scale = b->Weight(n) / h2[0];
  NCollection_Array1<gp_Pnt> poles(1, n + p);
  NCollection_Array1<double> weights(1, n + p);
  for (int i = 1; i <= n; ++i) {
    poles(i) = b->Pole(i);
    weights(i) = b->Weight(i);
  }
  for (int i = 1; i <= p; ++i) {
    poles(n + i) = gp_Pnt(q2[i] / h2[i]);
    weights(n + i) = h2[i] * scale;
  }
  const int k = b->NbKnots();
  NCollection_Array1<double> knots(1, k + 1);
  NCollection_Array1<int> mults(1, k + 1);
  for (int i = 1; i <= k; ++i) {
    knots(i) = b->Knot(i);
    mults(i) = b->Multiplicity(i);
  }
  mults(k) = p;
  knots(k + 1) = knots(k) + step;
  mults(k + 1) = p + 1;
  return new Geom_BSplineCurve(poles, weights, knots, mults, p);
}

// The picked side of a planar face: a straight edge, and the plane square to it.
ConnectSheet connect_planar_sheet(const TopoDS_Face& face, const TopoDS_Edge& edge) {
  ConnectSheet f;
  f.planar = true;
  f.face = face;
  if (BRepAdaptor_Curve(edge).GetType() != GeomAbs_Line) throw ConnectSrfRefusal{3};
  TopoDS_Vertex v0, v1;
  TopExp::Vertices(edge, v0, v1);
  const gp_Pnt p0 = BRep_Tool::Pnt(v0), p1 = BRep_Tool::Pnt(v1);
  const gp_Vec along(p0, p1);
  if (along.Magnitude() <= Precision::Confusion()) throw ConnectSrfRefusal{3};
  f.middle = gp_Pnt((p0.XYZ() + p1.XYZ()) / 2.0);
  const gp_Dir normal = connect_plane(face).Axis().Direction();
  gp_Ax3 axes(p0, normal, gp_Dir(along));
  GProp_GProps props;
  BRepGProp::SurfaceProperties(face, props);
  f.sign = gp_Vec(f.middle, props.CentreOfMass()).Dot(gp_Vec(axes.YDirection())) > 0.0 ? -1 : 1;
  f.surface = new Geom_Plane(axes);
  f.dir = 1;
  f.w1 = along.Magnitude();
  f.depth = f.most = Precision::Infinite();
  return f;
}

// A curved face that is a whole untrimmed piece of its surface, at one of its four sides.
// `grow` is how far a profile is carried on. Null surface: it cannot be carried on that far.
ConnectSheet connect_curved_sheet(const TopoDS_Face& face, const TopoDS_Edge& picked, bool line,
                                  double grow, double reach) {
  ConnectSheet f;
  f.face = face;
  f.surface = BRep_Tool::Surface(face);
  if (auto t = Handle(Geom_RectangularTrimmedSurface)::DownCast(f.surface))
    f.surface = t->BasisSurface();
  const GeomAbs_SurfaceType type = GeomAdaptor_Surface(f.surface).GetType();
  const bool wall = type == GeomAbs_SurfaceOfExtrusion;
  if (!wall && type != GeomAbs_Cylinder && type != GeomAbs_Cone && type != GeomAbs_Sphere &&
      type != GeomAbs_Torus)
    throw ConnectSrfRefusal{1};
  double b[2][2];
  BRepTools::UVBounds(face, b[0][0], b[0][1], b[1][0], b[1][1]);
  int sides = 0, side = -1;
  for (TopExp_Explorer ex(face, TopAbs_EDGE); ex.More(); ex.Next()) {
    const TopoDS_Edge& e = TopoDS::Edge(ex.Current());
    if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, face)) throw ConnectSrfRefusal{8};
    double t0, t1;
    const Handle(Geom2d_Curve) c = BRep_Tool::CurveOnSurface(e, face, t0, t1);
    if (c.IsNull()) throw Standard_Failure("connect: edge without a parameter curve");
    int on = -1;
    for (int d = 0; d < 2; ++d)
      for (int end = 0; end < 2; ++end) {
        bool all = true;
        for (int i = 0; i <= 8; ++i) {
          const gp_Pnt2d q = c->Value(t0 + (t1 - t0) * i / 8);
          all = all && std::abs((d == 0 ? q.X() : q.Y()) - b[d][end]) <= kConnectTol;
        }
        if (all) on = 2 * d + end;
      }
    if (on < 0) throw ConnectSrfRefusal{9};
    ++sides;
    if (e.IsSame(picked)) side = on;
  }
  if (sides != 4) throw ConnectSrfRefusal{9};
  if (side < 0) throw ConnectSrfRefusal{6};
  f.dir = side / 2;
  const bool at_end = side % 2 == 1;
  f.sign = at_end ? 1 : -1;
  f.edge = b[f.dir][at_end ? 1 : 0];
  f.depth = b[f.dir][1] - b[f.dir][0];
  f.w0 = b[1 - f.dir][0];
  f.w1 = b[1 - f.dir][1];
  f.most = reach;
  const bool straight = f.dir == 1 && (wall || type == GeomAbs_Cylinder || type == GeomAbs_Cone);
  const bool as_wall = wall || (line && type == GeomAbs_Cylinder && !straight);
  if (line && !straight && !as_wall) throw ConnectSrfRefusal{11};
  if (as_wall) {
    Handle(Geom_Curve) basis;
    gp_Dir direction;
    if (wall) {
      const auto s = Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(f.surface);
      basis = s->BasisCurve();
      direction = s->Direction();
    } else {
      basis = f.surface->VIso(0.0);
      direction = Handle(Geom_CylindricalSurface)::DownCast(f.surface)->Axis().Direction();
    }
    f.profile = GeomConvert::CurveToBSplineCurve(
        new Geom_TrimmedCurve(basis, b[0][0], b[0][1]));
    f.profile->SetNotPeriodic();
    if (f.dir == 0 && !at_end) f.profile->Reverse();
    if (f.dir == 0) {
      f.edge = f.profile->LastParameter();
      f.depth = f.edge - f.profile->FirstParameter();
      f.sign = 1;
      f.profile_grows = true;
      f.profile = connect_longer(f.profile, line, line ? reach : grow);
      if (f.profile.IsNull()) {
        f.surface.Nullify();
        return f;
      }
      f.most = f.profile->LastParameter() - f.edge;
    } else {
      f.w0 = f.profile->FirstParameter();
      f.w1 = f.profile->LastParameter();
    }
    f.surface = new Geom_SurfaceOfLinearExtrusion(f.profile, direction);
  } else if (f.period(f.dir) > 0) {
    f.most = f.period(f.dir) - f.depth;
  } else if (type == GeomAbs_Cone) {
    const gp_Cone cone = GeomAdaptor_Surface(f.surface).Cone();
    const double apex = -cone.RefRadius() / std::sin(cone.SemiAngle());
    if (f.sign * (apex - f.edge) > 0) f.most = std::min(reach, f.sign * (apex - f.edge));
  }
  f.middle = f.at(0.0, 0.5 * (f.w0 + f.w1));
  return f;
}

using ConnectValue = std::function<double(double)>;
// Where `f` is 0 in first..last. A change over `jump` is no crossing but the way round.
std::vector<double> connect_roots(const ConnectValue& f, double first, double last, double jump) {
  std::vector<double> out;
  double t0 = first, f0 = f(first);
  for (int i = 1; i <= kConnectSamples; ++i) {
    const double t1 = first + (last - first) * i / kConnectSamples, f1 = f(t1);
    if (f0 == 0.0) {
      out.push_back(t0);
    } else if (f0 * f1 < 0.0 && std::abs(f1 - f0) < jump) {
      double a = t0, b = t1, fa = f0;
      for (int k = 0; k < 200; ++k) {
        const double m = 0.5 * (a + b);
        if (m <= a || m >= b) break;
        const double fm = f(m);
        if (fm == 0.0) { a = b = m; break; }
        if ((fm < 0.0) == (fa < 0.0)) { a = m; fa = fm; } else { b = m; }
      }
      out.push_back(0.5 * (a + b));
    }
    t0 = t1;
    f0 = f1;
  }
  if (f0 == 0.0) out.push_back(t0);
  return out;
}

void connect_add_line(std::vector<ConnectCurve>& out, const gp_Lin& l, const gp_Pnt& about,
                      double reach, double ruling = 0, int along = 0) {
  const double mid = ElCLib::Parameter(l, about);
  out.push_back({new Geom_Line(l), mid - reach, mid + reach, false, along, ruling});
}

// The curves of a plane and an extruded wall.
std::vector<ConnectCurve> connect_plane_wall(const gp_Pln& plane, const ConnectSheet& f,
                                             double reach) {
  std::vector<ConnectCurve> out;
  const gp_Vec n(plane.Axis().Direction());
  const gp_Dir direction =
      Handle(Geom_SurfaceOfLinearExtrusion)::DownCast(f.surface)->Direction();
  const gp_Vec d(direction);
  const double den = n.Dot(d);
  const Handle(Geom_BSplineCurve)& c = f.profile;
  auto height = [&](const gp_Pnt& p) { return gp_Vec(p, plane.Location()).Dot(n); };
  if (std::abs(den) > 1e-9) {
    const auto sheared = Handle(Geom_BSplineCurve)::DownCast(c->Copy());
    for (int i = 1; i <= c->NbPoles(); ++i)
      sheared->SetPole(i, c->Pole(i).Translated(d * (height(c->Pole(i)) / den)));
    out.push_back({sheared, c->FirstParameter(), c->LastParameter(), false, 1, 0});
    return out;
  }
  for (const double u : connect_roots([&](double t) { return height(c->Value(t)); },
                                      c->FirstParameter(), c->LastParameter(),
                                      Precision::Infinite()))
    connect_add_line(out, gp_Lin(c->Value(u), direction), f.middle, reach, u, 2);
  return out;
}

// The curves two surfaces share, in closed form; refused when there is no closed form.
std::vector<ConnectCurve> connect_curves(const ConnectSheet& a, const ConnectSheet& b,
                                         double reach) {
  const GeomAdaptor_Surface sa(a.surface), sb(b.surface);
  if (!a.profile.IsNull() || !b.profile.IsNull()) {
    if (sa.GetType() == GeomAbs_Plane) return connect_plane_wall(sa.Plane(), b, reach);
    if (sb.GetType() == GeomAbs_Plane) return connect_plane_wall(sb.Plane(), a, reach);
    throw ConnectSrfRefusal{7};
  }
  // IntAna has each pair in one order.
  auto rank = [](const GeomAdaptor_Surface& s) { return static_cast<int>(s.GetType()); };
  if (rank(sa) > rank(sb)) return connect_curves(b, a, reach);
  const double ang = 1e-12, tol = kConnectTol;
  IntAna_QuadQuadGeo q;
  const auto ta = sa.GetType(), tb = sb.GetType();
  if (ta == GeomAbs_Plane) {
    if (tb == GeomAbs_Cylinder) q.Perform(sa.Plane(), sb.Cylinder(), ang, tol);
    else if (tb == GeomAbs_Cone) q.Perform(sa.Plane(), sb.Cone(), ang, tol);
    else if (tb == GeomAbs_Sphere) q.Perform(sa.Plane(), sb.Sphere());
    else q.Perform(sa.Plane(), sb.Torus(), tol);
  } else if (ta == GeomAbs_Cylinder) {
    if (tb == GeomAbs_Cylinder) q.Perform(sa.Cylinder(), sb.Cylinder(), tol);
    else if (tb == GeomAbs_Cone) q.Perform(sa.Cylinder(), sb.Cone(), tol);
    else if (tb == GeomAbs_Sphere) q.Perform(sa.Cylinder(), sb.Sphere(), tol);
    else q.Perform(sa.Cylinder(), sb.Torus(), tol);
  } else if (ta == GeomAbs_Cone) {
    if (tb == GeomAbs_Cone) q.Perform(sa.Cone(), sb.Cone(), tol);
    else if (tb == GeomAbs_Sphere) q.Perform(sb.Sphere(), sa.Cone(), tol);
    else q.Perform(sa.Cone(), sb.Torus(), tol);
  } else if (ta == GeomAbs_Sphere) {
    if (tb == GeomAbs_Sphere) q.Perform(sa.Sphere(), sb.Sphere(), tol);
    else q.Perform(sa.Sphere(), sb.Torus(), tol);
  } else {
    q.Perform(sa.Torus(), sb.Torus(), tol);
  }
  std::vector<ConnectCurve> out;
  if (!q.IsDone()) throw ConnectSrfRefusal{7};
  const gp_Pnt about((a.middle.XYZ() + b.middle.XYZ()) / 2.0);
  const double turn = 2.0 * M_PI;
  for (int i = 1; i <= q.NbSolutions(); ++i) switch (q.TypeInter()) {
      case IntAna_Line: connect_add_line(out, q.Line(i), about, reach); break;
      case IntAna_Circle: out.push_back({new Geom_Circle(q.Circle(i)), 0, turn, true}); break;
      case IntAna_Ellipse: out.push_back({new Geom_Ellipse(q.Ellipse(i)), 0, turn, true}); break;
      case IntAna_Parabola: {
        const gp_Parab p = q.Parabola(i);
        const double r = reach + p.Location().Distance(about);
        out.push_back({new Geom_Parabola(p), -r, r, false});
        break;
      }
      case IntAna_Hyperbola: {
        const gp_Hypr h = q.Hyperbola(i);
        const double r = std::asinh((reach + h.Location().Distance(about)) /
                                    std::min(h.MajorRadius(), h.MinorRadius()));
        out.push_back({new Geom_Hyperbola(h), -r, r, false});
        break;
      }
      case IntAna_Point: break;
      case IntAna_Same: throw ConnectSrfRefusal{2};
      default: throw ConnectSrfRefusal{7};
    }
  if (q.TypeInter() == IntAna_Same) throw ConnectSrfRefusal{2};
  if (q.TypeInter() != IntAna_Empty && q.TypeInter() != IntAna_Point && out.empty())
    throw ConnectSrfRefusal{7};
  return out;
}

gp_Pnt connect_value(const ConnectCurve& c, double t) { return c.curve->Value(t); }

// The stretches of `c` from one end of the sheet's picked side to the other.
std::vector<ConnectArc> connect_arcs(const ConnectSheet& f, const ConnectCurve& c, double reach) {
  auto place = [&](double t) { return connect_place(f, c, t, connect_value(c, t)); };
  const double across = f.period(1 - f.dir);
  const double jump = across > 0 ? 0.25 * across : Precision::Infinite();
  struct Hit { double t; int side; };
  std::vector<Hit> hits;
  for (int side = 0; side < 2; ++side)
    for (const double t : connect_roots(
             [&](double x) { return place(x).Y() - (side == 0 ? f.w0 : f.w1); }, c.first, c.last,
             jump))
      if (!c.closed || t < c.last - 1e-12) hits.push_back({t, side});
  std::sort(hits.begin(), hits.end(), [](const Hit& x, const Hit& y) { return x.t < y.t; });
  std::vector<ConnectArc> out;
  const std::size_t n = hits.size();
  for (std::size_t i = 0; i < n; ++i) {
    if (i + 1 == n && !c.closed) break;
    const Hit from = hits[i];
    Hit to = hits[(i + 1) % n];
    if (i + 1 == n) to.t += c.last - c.first;
    if (from.side == to.side || to.t - from.t < 1e-12) continue;
    ConnectArc arc;
    arc.low = Precision::Infinite();
    arc.high = -arc.low;
    bool good = true;
    gp_Pnt2d before = place(from.t);
    const gp_Pnt2d start = before;
    constexpr int kSteps = 256;
    const double turn = f.period(f.dir);
    for (int k = 0; k <= kSteps && good; ++k) {
      const double t = from.t + (to.t - from.t) * k / kSteps;
      const gp_Pnt p = connect_value(c, t);
      const gp_Pnt2d q = place(t);
      good = (k == 0 || k == kSteps || (q.Y() > f.w0 - 1e-9 && q.Y() < f.w1 + 1e-9)) &&
             (turn <= 0 || std::abs(q.X() - before.X()) < 0.25 * turn) &&
             q.X() > -f.depth + 1e-9 && q.X() <= f.most && p.Distance(f.middle) <= reach &&
             f.at(q.X(), q.Y()).Distance(p) <= kConnectTol;
      arc.low = std::min(arc.low, q.X());
      arc.high = std::max(arc.high, q.X());
      before = q;
    }
    if (!good) continue;
    const bool ahead = from.side == 0;
    arc.t0 = ahead ? from.t : to.t;
    arc.t1 = ahead ? to.t : from.t;
    arc.s0 = ahead ? start.X() : before.X();
    arc.s1 = ahead ? before.X() : start.X();
    // How far that is along the surface.
    const double mid = 0.5 * (f.w0 + f.w1), x0 = f.edge, x1 = f.edge + f.sign * 0.5 * (arc.s0 + arc.s1);
    const Handle(Geom_Curve) way = f.dir == 0 ? f.surface->VIso(mid) : f.surface->UIso(mid);
    arc.away = std::abs(x1 - x0) < 1e-12
                   ? 0.0
                   : GCPnts_AbscissaPoint::Length(GeomAdaptor_Curve(way), std::min(x0, x1),
                                                  std::max(x0, x1));
    out.push_back(arc);
  }
  return out;
}

// Whether the inside of one stretch runs over the other sheet too.
bool connect_shared(const ConnectCurve& c, const ConnectArc& a, const ConnectArc& b) {
  const double turn = c.closed ? c.last - c.first : 0.0;
  const double a0 = std::min(a.t0, a.t1), a1 = std::max(a.t0, a.t1);
  const double b0 = std::min(b.t0, b.t1), b1 = std::max(b.t0, b.t1);
  for (int k = c.closed ? -1 : 0; k <= (c.closed ? 1 : 0); ++k)
    if (std::min(a1, b1 + k * turn) - std::max(a0, b0 + k * turn) > 1e-9) return true;
  return false;
}

// The parameter curve of the trim on `f`, with the parameter of the curve.
Handle(Geom2d_Curve) connect_trim(const ConnectSheet& f, const ConnectCurve& c,
                                  const ConnectArc& arc) {
  const double t0 = std::min(arc.t0, arc.t1), t1 = std::max(arc.t0, arc.t1);
  auto place = [&](double t) {
    const gp_Pnt2d q = connect_place(f, c, t, connect_value(c, t));
    return f.uv(q.X(), q.Y());
  };
  auto off = [&](const Handle(Geom2d_Curve)& p) {
    double worst = 0;
    for (int k = 0; k <= 64; ++k) {
      const double t = t0 + (t1 - t0) * k / 64;
      const gp_Pnt2d q = p->Value(t);
      worst = std::max(worst, f.surface->Value(q.X(), q.Y()).Distance(connect_value(c, t)));
    }
    return worst;
  };
  // A straight one: rulings, circles round the axis, square cuts of a wall.
  const gp_Pnt2d p0 = place(t0), p1 = place(t1);
  const gp_Vec2d rate = gp_Vec2d(p0, p1) / (t1 - t0);
  if (std::abs(rate.Magnitude() - 1.0) < 1e-9) {
    const Handle(Geom2d_Curve) l =
        new Geom2d_Line(p0.Translated(rate.Normalized() * -t0), gp_Dir2d(rate));
    if (off(l) <= 1e-9) return l;
  }
  double tol = 1e-9;
  Handle(Geom2d_Curve) out = GeomProjLib::Curve2d(c.curve, t0, t1, f.surface, tol);
  if (out.IsNull()) throw Standard_Failure("connect: no parameter curve");
  out = Handle(Geom2d_Curve)::DownCast(out->Copy());
  out->Translate(gp_Vec2d(out->Value(0.5 * (t0 + t1)), place(0.5 * (t0 + t1))));
  if (off(out) > kConnectTol) throw Standard_Failure("connect: parameter curve");
  return out;
}

// The untrimmed piece of a curved sheet from its far side to the curve, on ONE face.
TopoDS_Face connect_curved_face(const ConnectSheet& f, const ConnectCurve& c,
                                const ConnectArc& arc) {
  BRep_Builder make;
  auto vertex = [&](double s, double w) {
    TopoDS_Vertex v;
    make.MakeVertex(v, f.at(s, w), kConnectTol);
    return v;
  };
  const double n = -f.depth;
  const TopoDS_Vertex v00 = vertex(n, f.w0), v01 = vertex(n, f.w1), v1 = vertex(arc.s1, f.w1),
                      v0 = vertex(arc.s0, f.w0);
  // An edge from `a` at `ta` to `b` at `tb`.
  auto edge = [&](const Handle(Geom_Curve)& curve, const Handle(Geom2d_Curve)& flat, double ta,
                  double tb, const TopoDS_Vertex& a, const TopoDS_Vertex& b) {
    TopoDS_Edge e;
    make.MakeEdge(e, curve, kConnectTol);
    make.UpdateEdge(e, flat, f.surface, TopLoc_Location(), kConnectTol);
    make.Range(e, std::min(ta, tb), std::max(ta, tb));
    const bool up = ta < tb;
    make.Add(e, (up ? a : b).Oriented(TopAbs_FORWARD));
    make.Add(e, (up ? b : a).Oriented(TopAbs_REVERSED));
    return TopoDS::Edge(e.Oriented(up ? TopAbs_FORWARD : TopAbs_REVERSED));
  };
  // The side of the sheet at the fixed parameter `x` of direction `d`.
  auto side = [&](int d, double x, double ta, double tb, const TopoDS_Vertex& a,
                  const TopoDS_Vertex& b) {
    const Handle(Geom_Curve) curve = d == 0 ? f.surface->UIso(x) : f.surface->VIso(x);
    const Handle(Geom2d_Curve) flat =
        d == 0 ? new Geom2d_Line(gp_Pnt2d(x, 0), gp::DY2d())
               : new Geom2d_Line(gp_Pnt2d(0, x), gp::DX2d());
    return edge(curve, flat, ta, tb, a, b);
  };
  auto x = [&](double s) { return f.edge + f.sign * s; };
  std::vector<TopoDS_Edge> loop{
      side(f.dir, x(n), f.w0, f.w1, v00, v01),
      side(1 - f.dir, f.w1, x(n), x(arc.s1), v01, v1),
      edge(c.curve, connect_trim(f, c, arc), arc.t1, arc.t0, v1, v0),
      side(1 - f.dir, f.w0, x(arc.s0), x(n), v0, v00)};
  // Counter-clockwise in (U, V).
  const gp_Pnt2d a = f.uv(n, f.w0), b = f.uv(n, f.w1), q = f.uv(arc.s1, f.w1);
  const bool ccw = gp_Vec2d(a, b).Crossed(gp_Vec2d(b, q)) > 0;
  TopoDS_Wire wire;
  make.MakeWire(wire);
  if (ccw)
    for (const TopoDS_Edge& e : loop) make.Add(wire, e);
  else
    for (auto e = loop.rbegin(); e != loop.rend(); ++e) make.Add(wire, e->Reversed());
  wire.Closed(true);
  TopoDS_Face out;
  make.MakeFace(out, f.surface, kConnectTol);
  make.Add(out, wire);
  BRepLib::SameParameter(out, kConnectTol);
  // The same side is the front.
  auto normal = [](const TopoDS_Face& face, const gp_Pnt& p) {
    const Handle(Geom_Surface) s = BRep_Tool::Surface(face);
    const gp_Pnt2d q = ShapeAnalysis_Surface(s).ValueOfUV(p, kConnectTol);
    gp_Pnt at;
    gp_Vec du, dv;
    s->D1(q.X(), q.Y(), at, du, dv);
    const gp_Vec m = du.Crossed(dv);
    return face.Orientation() == TopAbs_REVERSED ? m.Reversed() : m;
  };
  const gp_Pnt inside = f.at(-0.5 * f.depth, 0.5 * (f.w0 + f.w1));
  if (normal(out, inside).Dot(normal(f.face, inside)) < 0) out.Reverse();
  return out;
}

// A planar face carried on square to its straight picked side to the curve, or cut back to it.
TopoDS_Face connect_planar_face(const ConnectSheet& f, const ConnectCurve& c,
                                const ConnectArc& arc) {
  const gp_Pln plane = connect_plane(f.face);
  const double t0 = std::min(arc.t0, arc.t1), t1 = std::max(arc.t0, arc.t1);
  TopoDS_Face out;
  if (arc.high > kConnectTol) {
    const gp_Pnt p0 = f.at(0, f.w0), p1 = f.at(0, f.w1);
    BRepBuilderAPI_MakeWire wire;
    wire.Add(BRepBuilderAPI_MakeEdge(p0, p1).Edge());
    if (arc.s1 > kConnectTol)
      wire.Add(BRepBuilderAPI_MakeEdge(p1, connect_value(c, arc.t1)).Edge());
    wire.Add(BRepBuilderAPI_MakeEdge(c.curve, t0, t1).Edge());
    if (arc.s0 > kConnectTol)
      wire.Add(BRepBuilderAPI_MakeEdge(connect_value(c, arc.t0), p0).Edge());
    if (!wire.IsDone()) throw Standard_Failure("connect: planar wire");
    BRepBuilderAPI_MakeFace piece(plane, wire.Wire(), true);
    if (!piece.IsDone()) throw Standard_Failure("connect: planar piece");
    BRepAlgoAPI_Fuse fuse(f.face, piece.Face());
    if (!fuse.IsDone()) throw Standard_Failure("connect: fuse");
    out = connect_only_face(fuse.Shape());
  } else {
    // The curve as far as it stays in the face, and a little further.
    BRepTopAdaptor_FClass2d in(f.face, kConnectTol);
    const double step = (c.last - c.first) / kConnectSamples;
    auto leave = [&](double t, double by) {
      for (int k = 0; k < kConnectSamples; ++k) {
        double u, v;
        ElSLib::Parameters(plane, connect_value(c, t), u, v);
        if (in.Perform(gp_Pnt2d(u, v)) == TopAbs_OUT) break;
        t += by;
      }
      return t;
    };
    const double mid = 0.5 * (t0 + t1), from = leave(mid, -step), to = leave(mid, step);
    if (to <= from || (c.closed && to - from >= c.last - c.first)) throw ConnectSrfRefusal{10};
    BRepAlgoAPI_Splitter split;
    NCollection_List<TopoDS_Shape> faces, tools;
    faces.Append(f.face);
    tools.Append(BRepBuilderAPI_MakeEdge(c.curve, from, to).Edge());
    split.SetArguments(faces);
    split.SetTools(tools);
    split.Build();
    if (!split.IsDone()) throw Standard_Failure("connect: split");
    int pieces = 0;
    for (TopExp_Explorer ex(split.Shape(), TopAbs_FACE); ex.More(); ex.Next()) {
      ++pieces;
      BRepExtrema_DistShapeShape near(BRepBuilderAPI_MakeVertex(f.middle).Vertex(), ex.Current());
      if (near.IsDone() && near.Value() > kConnectTol) out = TopoDS::Face(ex.Current());
    }
    if (pieces != 2 || out.IsNull()) throw ConnectSrfRefusal{10};
  }
  if (connect_plane(out).Axis().Direction().Dot(plane.Axis().Direction()) *
          (out.Orientation() == f.face.Orientation() ? 1 : -1) < 0)
    out.Reverse();
  return out;
}

TopoDS_Face connect_curved(const TopoDS_Face& fa, const TopoDS_Edge& ea, const TopoDS_Face& fb,
                           const TopoDS_Edge& eb, bool line, std::uint32_t which) {
  const double reach = kConnectReach * (connect_size(fa) + connect_size(fb));
  auto sheet = [&](const TopoDS_Face& face, const TopoDS_Edge& edge, double grow) {
    return BRepAdaptor_Surface(face, false).GetType() == GeomAbs_Plane
               ? connect_planar_sheet(face, edge)
               : connect_curved_sheet(face, edge, line, grow, reach);
  };
  // A profile's last piece is carried on further and further, so that no number is larger
  // than the crossing needs.
  for (double grow = 0.5; grow < 1e4; grow *= 2) {
    const ConnectSheet a = sheet(fa, ea, grow), b = sheet(fb, eb, grow);
    if (a.surface.IsNull() || b.surface.IsNull()) break;
    const std::vector<ConnectCurve> curves = connect_curves(a, b, reach);
    double best = Precision::Infinite();
    const ConnectCurve* curve = nullptr;
    ConnectArc arc_a, arc_b;
    for (const ConnectCurve& c : curves) {
      const auto arcs_b = connect_arcs(b, c, reach);
      for (const ConnectArc& x : connect_arcs(a, c, reach))
        for (const ConnectArc& y : arcs_b)
          if (x.away + y.away < best && connect_shared(c, x, y)) {
            best = x.away + y.away;
            curve = &c;
            arc_a = x;
            arc_b = y;
          }
    }
    if (curve != nullptr) {
      bool still = true;
      for (const ConnectArc* x : {&arc_a, &arc_b}) {
        if (x->low < -kConnectTol && x->high > kConnectTol) throw ConnectSrfRefusal{4};
        still = still && x->low >= -kConnectTol && x->high <= kConnectTol;
      }
      if (still) throw ConnectSrfRefusal{12};
      const ConnectSheet& f = which == 0 ? a : b;
      const ConnectArc& arc = which == 0 ? arc_a : arc_b;
      if (arc.low >= -kConnectTol && arc.high <= kConnectTol) return f.face;
      const TopoDS_Face out = f.planar ? connect_planar_face(f, *curve, arc)
                                       : connect_curved_face(f, *curve, arc);
      if (!BRepCheck_Analyzer(out, true).IsValid()) throw Standard_Failure("connect: invalid");
      return out;
    }
    // Nothing grows, or all of it is out of reach already.
    bool more = false;
    for (const ConnectSheet* f : {&a, &b})
      if (f->profile_grows && !line)
        more = more || GCPnts_AbscissaPoint::Length(GeomAdaptor_Curve(f->profile), f->edge,
                                                    f->edge + f->most) < reach;
    if (!more) break;
  }
  throw ConnectSrfRefusal{10};
}

// Test support: the inputs of the curved tests, by the fixture kinds 5 and up (kinds 0-4 are
// in connect_srf.inc). Walls and patches are quarters of their surface round Z.
TopoDS_Shape connect_curved_fixture(std::uint32_t kind) {
  const double quarter = M_PI_2;
  auto patch = [](const auto& s, double u0, double u1, double v0, double v1) {
    return BRepBuilderAPI_MakeFace(s, u0, u1, v0, v1).Face();
  };
  auto wall = [](const std::vector<gp_Pnt>& points) {
    NCollection_Array1<gp_Pnt> poles(1, 4);
    for (int i = 0; i < 4; ++i) poles(i + 1) = points[i];
    NCollection_Array1<double> knots(1, 2);
    knots(1) = 0;
    knots(2) = 1;
    NCollection_Array1<int> mults(1, 2);
    mults.Init(4);
    const Handle(Geom_Curve) c = new Geom_BSplineCurve(poles, knots, mults, 3);
    return BRepPrimAPI_MakePrism(BRepBuilderAPI_MakeEdge(c).Edge(), gp_Vec(0, 0, 2)).Shape();
  };
  const gp_Ax3 z(gp::Origin(), gp::DZ());
  switch (kind) {
    case 5: return patch(gp_Cylinder(z, 2), 0, quarter, 1, 3);
    case 6: return patch(gp_Pln(gp::XOY()), -1, 1, 0.5, 1.5);
    case 7: return wall({{0, 0, 1}, {1, 1, 1}, {2, -1, 1}, {3, 0, 1}});
    case 8: return patch(gp_Pln(gp::XOY()), 0.5, 2.5, -3, -2);
    case 9:
      return connect_polygon_face(gp_Pln(gp_Pnt(-1, 0, 0), gp::DX()),
                                  {{-1, 3, 1}, {-1, 5, 1}, {-1, 5, 3}, {-1, 3, 3}});
    case 10: return patch(gp_Sphere(z, 2), 0, quarter, -quarter / 2, 0);
    case 11: return patch(gp_Pln(gp_Pnt(0, 0, 1), gp::DZ()), -1, 0.5, 0.5, 1.5);
    case 12:
      return patch(gp_Pln(gp_Ax3(gp::Origin(), gp_Dir(-0.25, 0, 1), gp::DY())), 0.5, 1.5, -1, 1);
    case 13: return patch(gp_Cone(z, M_PI / 6, 2), 0, quarter, 1, 2);
    case 14:
      return patch(gp_Torus(z, 3, 1), 0, quarter, quarter / 2, 3 * quarter / 2);
    case 15: return patch(gp_Cylinder(z, 1), 0, quarter, 2, 3);
    case 16: return patch(gp_Cylinder(gp_Ax3(gp::Origin(), gp::DX()), 1), 0, quarter, 3, 4);
    case 17: return patch(gp_Cylinder(z, 2), 0, 4 * quarter, 1, 3);
    case 18: return patch(gp_Pln(gp_Pnt(0, 0, 200), gp::DZ()), -1, 1, 0.5, 1.5);
    case 19: return patch(gp_Pln(gp_Pnt(0, 0, 2), gp::DZ()), -1, 1, 0.5, 1.5);
    case 20: return patch(gp_Pln(gp_Pnt(0, 0, 2), gp::DZ()), -1, 3, 0.5, 1.5);
    case 21:
      return patch(gp_Pln(gp_Ax3(gp_Pnt(1, 0, 1), gp_Dir(-0.25, 0, 1), gp::DY())), 0.5, 1.5, 0,
                   1);
    case 22:
      return connect_polygon_face(gp_Pln(gp::Origin(), gp::DX()),
                                  {{0, 2, 1}, {0, 4, 1}, {0, 4, 3}, {0, 2, 3}});
    case 23: return patch(gp_Pln(gp_Pnt(0, 0, -5), gp::DZ()), -0.25, 0.25, 0.25, 0.5);
    case 24:
      return BRepBuilderAPI_MakeFace(
                 GeomConvert::SurfaceToBSplineSurface(new Geom_RectangularTrimmedSurface(
                     new Geom_CylindricalSurface(z, 2), 0.0, quarter, 1.0, 3.0)),
                 kConnectTol)
          .Face();
    case 25:
      return connect_polygon_face(gp_Pln(gp_Pnt(4, 0, 0), gp::DX()),
                                  {{4, 5, 1}, {4, 7, 1}, {4, 7, 3}, {4, 5, 3}});
    case 26:
      return connect_polygon_face(gp_Pln(gp_Pnt(-1, 0, 0), gp::DX()),
                                  {{-1, -7, 1}, {-1, -5, 1}, {-1, -5, 3}, {-1, -7, 3}});
    case 27: return patch(gp_Pln(gp::XOY()), -1.9, -1.2, -1.2, -0.5);
    default: throw Standard_Failure("connect: no such fixture");
  }
}
}  // namespace

// Test support: a result's area, its largest tolerance, its edges by kind (line; circle or
// ellipse; any other), the front normal and the point at the middle of its parameters, and
// the length of its edges.
extern "C" std::int32_t narwhal_occt_adapter_connect_srf_report(const std::uint8_t* input,
                                                               std::size_t length,
                                                               double* out) noexcept {
  try {
    const TopoDS_Face face = connect_single_face(deserialize_shape(input, length));
    GProp_GProps props;
    BRepGProp::SurfaceProperties(face, props, 1e-10);
    out[0] = props.Mass();
    out[1] = ShapeAnalysis_ShapeTolerance().Tolerance(face, 1);
    out[2] = out[3] = out[4] = out[11] = 0;
    NCollection_IndexedMap<TopoDS_Shape, TopTools_ShapeMapHasher> edges;
    TopExp::MapShapes(face, TopAbs_EDGE, edges);
    for (int i = 1; i <= edges.Extent(); ++i) {
      const BRepAdaptor_Curve curve(TopoDS::Edge(edges(i)));
      const auto t = curve.GetType();
      out[11] += GCPnts_AbscissaPoint::Length(curve, 1e-10);
      ++out[t == GeomAbs_Line ? 2 : t == GeomAbs_Circle || t == GeomAbs_Ellipse ? 3 : 4];
    }
    double u0, u1, v0, v1;
    BRepTools::UVBounds(face, u0, u1, v0, v1);
    gp_Pnt p;
    gp_Vec du, dv;
    BRepAdaptor_Surface(face, false).D1(0.5 * (u0 + u1), 0.5 * (v0 + v1), p, du, dv);
    gp_Vec n = du.Crossed(dv).Normalized();
    if (face.Orientation() == TopAbs_REVERSED) n.Reverse();
    for (int k = 0; k < 3; ++k) {
      out[5 + k] = n.Coord(k + 1);
      out[8 + k] = p.Coord(k + 1);
    }
    return kOk;
  } catch (...) {
    return kKernelFailure;
  }
}
