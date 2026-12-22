// Walked fillet/chamfer faces and edges back on their analytic surfaces and curves.
//
// Adapted from MitCad's `canonical_walked` (geometry/src/canonical.cpp, MIT licence,
// https://github.com/mitcad/Mitcad, commit 946268f51f7b6e47a353f7806323ef9e3675457b;
// THIRD_PARTY_NOTICES section 10). The fits (fit_line, fit_circle), the meridian test
// (revolution_on_axis), the cylinder along a straight direction (cylinder_along) and the
// walk tolerances (kWalked) follow MitCad. OURS: the exact-edge pass. MitCad keeps a
// tangent edge's walked curve and widens its tolerance; here every edge between two
// analytic surfaces that share an axis (or a direction) is rebuilt as the exact circle
// (or line) where their sections touch or cross, so a converted blend's edges come out
// at the confusion tolerance (1e-7) rather than at the walk's 1e-5..1e-4.
//
// Where OCCT has no analytic construction for a blend (a rounding between a coaxial
// cylinder and cone, say) it walks it and stores a B-spline within its approximation
// tolerance. A B-spline face the bevel made (not on an input face's surface) that lies
// within kWalked of a plane, cylinder, cone, sphere or torus about an axis beside it is
// put on that surface. Nothing here ever facets: the replacement is always analytic,
// and any doubt (an invalid or open result, a moved volume, a wider tolerance) returns
// the bevel's own result unchanged.

#include <BRep_TFace.hxx>

namespace canonical_walked_detail {

constexpr double kExact = 1e-7;
constexpr double kWalked[] = {1e-6, 1e-5, 1e-4};
constexpr double kWidest = 1e-4;

bool spline_surface(Handle(Geom_Surface) surface) {
  while (!surface.IsNull() && surface->IsKind(STANDARD_TYPE(Geom_RectangularTrimmedSurface))) {
    surface = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface)->BasisSurface();
  }
  return !surface.IsNull() && (surface->IsKind(STANDARD_TYPE(Geom_BSplineSurface)) ||
                               surface->IsKind(STANDARD_TYPE(Geom_BezierSurface)));
}

Handle(Geom_Surface) basis_of(const TopoDS_Face& face) {
  TopLoc_Location location;
  Handle(Geom_Surface) surface = BRep_Tool::Surface(face, location);
  while (!surface.IsNull() && surface->IsKind(STANDARD_TYPE(Geom_RectangularTrimmedSurface))) {
    surface = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface)->BasisSurface();
  }
  return surface;
}

bool elementary_face(const TopoDS_Face& face) {
  const Handle(Geom_Surface) surface = basis_of(face);
  return !surface.IsNull() && surface->IsKind(STANDARD_TYPE(Geom_ElementarySurface));
}

// MitCad fit_circle: algebraic fit, then Gauss-Newton on the distances.
bool fit_circle(const std::vector<double>& xs, const std::vector<double>& ys, double& a, double& b,
                double& r, double& farthest) {
  const std::size_t n = xs.size();
  if (n < 3) return false;
  double mx = 0.0, my = 0.0;
  for (std::size_t i = 0; i < n; ++i) {
    mx += xs[i];
    my += ys[i];
  }
  mx /= static_cast<double>(n);
  my /= static_cast<double>(n);
  const auto det = [](const double q[3][3]) {
    return q[0][0] * (q[1][1] * q[2][2] - q[1][2] * q[2][1]) -
           q[0][1] * (q[1][0] * q[2][2] - q[1][2] * q[2][0]) +
           q[0][2] * (q[1][0] * q[2][1] - q[1][1] * q[2][0]);
  };
  const auto solve3 = [&](const double m[3][3], const double v[3], double p[3]) {
    const double d = det(m);
    if (!(std::abs(d) > 1e-300)) return false;
    for (int k = 0; k < 3; ++k) {
      double q[3][3];
      for (int i = 0; i < 3; ++i)
        for (int j = 0; j < 3; ++j) q[i][j] = j == k ? v[i] : m[i][j];
      p[k] = det(q) / d;
    }
    return true;
  };
  double m[3][3] = {{0, 0, 0}, {0, 0, 0}, {0, 0, 0}};
  double v[3] = {0, 0, 0};
  for (std::size_t i = 0; i < n; ++i) {
    const double x = xs[i] - mx, y = ys[i] - my;
    const double row[3] = {x, y, 1.0};
    const double rhs = -(x * x + y * y);
    for (int j = 0; j < 3; ++j) {
      for (int k = 0; k < 3; ++k) m[j][k] += row[j] * row[k];
      v[j] += row[j] * rhs;
    }
  }
  double p[3] = {0, 0, 0};
  if (!solve3(m, v, p)) return false;
  double ca = -p[0] / 2.0, cb = -p[1] / 2.0;
  const double rr = ca * ca + cb * cb - p[2];
  if (!(rr > 0.0)) return false;
  double cr = std::sqrt(rr);
  for (int step = 0; step < 12; ++step) {
    double g[3][3] = {{0, 0, 0}, {0, 0, 0}, {0, 0, 0}};
    double h[3] = {0, 0, 0};
    for (std::size_t i = 0; i < n; ++i) {
      const double dx = xs[i] - mx - ca, dy = ys[i] - my - cb;
      const double d = std::hypot(dx, dy);
      if (!(d > 0.0)) return false;
      const double jac[3] = {-dx / d, -dy / d, -1.0};
      const double res = d - cr;
      for (int j = 0; j < 3; ++j) {
        for (int k = 0; k < 3; ++k) g[j][k] += jac[j] * jac[k];
        h[j] -= jac[j] * res;
      }
    }
    double delta[3] = {0, 0, 0};
    if (!solve3(g, h, delta)) break;
    ca += delta[0];
    cb += delta[1];
    cr += delta[2];
    if (std::abs(delta[0]) + std::abs(delta[1]) + std::abs(delta[2]) < 1e-15 * (1.0 + cr)) break;
  }
  farthest = 0.0;
  for (std::size_t i = 0; i < n; ++i) {
    farthest = std::max(farthest, std::abs(std::hypot(xs[i] - mx - ca, ys[i] - my - cb) - cr));
  }
  a = ca + mx;
  b = cb + my;
  r = cr;
  return cr > 0.0;
}

// MitCad fit_line: total least squares.
void fit_line(const std::vector<double>& xs, const std::vector<double>& ys, double& mx, double& my,
              double& dx, double& dy, double& farthest) {
  const std::size_t n = xs.size();
  mx = 0.0;
  my = 0.0;
  for (std::size_t i = 0; i < n; ++i) {
    mx += xs[i];
    my += ys[i];
  }
  mx /= static_cast<double>(std::max<std::size_t>(n, 1));
  my /= static_cast<double>(std::max<std::size_t>(n, 1));
  double sxx = 0.0, syy = 0.0, sxy = 0.0;
  for (std::size_t i = 0; i < n; ++i) {
    sxx += (xs[i] - mx) * (xs[i] - mx);
    syy += (ys[i] - my) * (ys[i] - my);
    sxy += (xs[i] - mx) * (ys[i] - my);
  }
  const double angle = 0.5 * std::atan2(2.0 * sxy, sxx - syy);
  dx = std::cos(angle);
  dy = std::sin(angle);
  farthest = 0.0;
  for (std::size_t i = 0; i < n; ++i) {
    farthest = std::max(farthest, std::abs(-(xs[i] - mx) * dy + (ys[i] - my) * dx));
  }
}

// Points of the face (a grid over its parameter bounds; identity location only).
std::vector<gp_Pnt> face_grid(const TopoDS_Face& face, const int grid) {
  double u0 = 0, u1 = 0, v0 = 0, v1 = 0;
  BRepTools::UVBounds(face, u0, u1, v0, v1);
  const BRepAdaptor_Surface own(face, false);
  std::vector<gp_Pnt> out;
  out.reserve(static_cast<std::size_t>((grid + 1) * (grid + 1)));
  for (int i = 0; i <= grid; ++i)
    for (int j = 0; j <= grid; ++j)
      out.push_back(own.Value(u0 + (u1 - u0) * i / grid, v0 + (v1 - v0) * j / grid));
  return out;
}

// MitCad lies_on: every grid point within `within` of `surface`.
bool lies_on(const TopoDS_Face& face, const Handle(Geom_Surface)& surface, const double within) {
  for (const gp_Pnt& point : face_grid(face, 8)) {
    GeomAPI_ProjectPointOnSurf projection(point, surface);
    if (projection.NbPoints() == 0 || projection.LowerDistance() > within) return false;
  }
  return true;
}

// MitCad revolution_on_axis: a line or circle fitted in the axis's meridian.
Handle(Geom_Surface) revolution_on_axis(const TopoDS_Face& face, const gp_Ax1& axis,
                                        const double within, double& deviation) {
  const gp_Pnt origin = axis.Location();
  const gp_Vec along(axis.Direction());
  std::vector<double> rho, height;
  for (const gp_Pnt& point : face_grid(face, 12)) {
    const gp_Vec to(origin, point);
    const double h = to.Dot(along);
    rho.push_back((to - along * h).Magnitude());
    height.push_back(h);
  }
  double lx = 0, ly = 0, ldx = 0, ldy = 0, line_off = 0;
  fit_line(rho, height, lx, ly, ldx, ldy, line_off);
  double ca = 0, cb = 0, cr = 0, circle_off = 0;
  const bool circle = fit_circle(rho, height, ca, cb, cr, circle_off);
  Handle(Geom_Surface) out;
  double off = 0.0;
  constexpr double kFlat = 1e-12;
  if (line_off <= within && (!circle || line_off <= circle_off)) {
    off = line_off;
    if (std::abs(ldx) <= kFlat) {
      if (lx > within) {
        out = new Geom_CylindricalSurface(gp_Ax3(origin.Translated(along * ly), axis.Direction()), lx);
      }
    } else if (std::abs(ldy) <= kFlat) {
      out = new Geom_Plane(gp_Ax3(origin.Translated(along * ly), axis.Direction()));
    } else {
      gp_Dir direction = axis.Direction();
      double slope = ldx / ldy;
      if (slope < 0.0) {
        direction.Reverse();
        slope = -slope;
      }
      const double angle = std::atan(slope);
      if (angle > 1e-9 && angle < M_PI / 2.0 - 1e-9 && lx > 0.0) {
        out = new Geom_ConicalSurface(gp_Ax3(origin.Translated(along * ly), direction), angle, lx);
      }
    }
  } else if (circle && circle_off <= within && cr > within) {
    off = circle_off;
    const gp_Ax3 frame(origin.Translated(along * cb), axis.Direction());
    if (std::abs(ca) <= within) {
      out = new Geom_SphericalSurface(frame, cr);
    } else if (ca > cr + Precision::Confusion()) {
      out = new Geom_ToroidalSurface(frame, ca, cr);
    }
  }
  if (out.IsNull() || !lies_on(face, out, within)) return Handle(Geom_Surface)();
  deviation = off;
  return out;
}

// MitCad cylinder_along: a circle fitted to the face seen along `direction`.
Handle(Geom_Surface) cylinder_along(const TopoDS_Face& face, const gp_Dir& direction,
                                    const double within, double& deviation) {
  const gp_Ax3 frame(gp::Origin(), direction);
  const gp_Vec x(frame.XDirection()), y(frame.YDirection());
  std::vector<double> xs, ys;
  for (const gp_Pnt& point : face_grid(face, 12)) {
    const gp_Vec to(point.XYZ());
    xs.push_back(to.Dot(x));
    ys.push_back(to.Dot(y));
  }
  double lx = 0, ly = 0, ldx = 0, ldy = 0, line_off = 0;
  fit_line(xs, ys, lx, ly, ldx, ldy, line_off);
  double a = 0, b = 0, r = 0, off = 0;
  if (!(line_off > within) || !fit_circle(xs, ys, a, b, r, off) || off > within || !(r > within)) {
    return Handle(Geom_Surface)();
  }
  const gp_Pnt centre = gp::Origin().Translated(x * a + y * b);
  const Handle(Geom_Surface) out = new Geom_CylindricalSurface(gp_Ax3(centre, direction), r);
  if (!lies_on(face, out, within)) return Handle(Geom_Surface)();
  deviation = off;
  return out;
}

// The axes of the cylinders, cones and tori beside a face (each once).
void add_axes(const TopTools_ListOfShape& faces, const TopoDS_Shape& except, std::vector<gp_Ax1>& axes) {
  for (TopTools_ListOfShape::Iterator it(faces); it.More(); it.Next()) {
    if (it.Value().IsSame(except)) continue;
    const BRepAdaptor_Surface surface(TopoDS::Face(it.Value()), false);
    gp_Ax1 axis;
    switch (surface.GetType()) {
      case GeomAbs_Cylinder: axis = surface.Cylinder().Axis(); break;
      case GeomAbs_Cone: axis = surface.Cone().Axis(); break;
      case GeomAbs_Torus: axis = surface.Torus().Axis(); break;
      default: continue;
    }
    const bool known = std::any_of(axes.begin(), axes.end(), [&](const gp_Ax1& a) {
      return a.IsCoaxial(axis, 1e-9, Precision::Confusion()) ||
             a.IsCoaxial(axis.Reversed(), 1e-9, Precision::Confusion());
    });
    if (!known) axes.push_back(axis);
  }
}

// MitCad walked_face (open faces only; a ring closed on its seam is left as walked):
// the analytic surface the face lies on nearest, and the smallest kWalked step that
// holds it.
Handle(Geom_Surface) walked_surface(const TopoDS_Face& face, const std::vector<gp_Ax1>& axes,
                                    double& within) {
  std::vector<gp_Dir> directions;
  const auto add_direction = [&directions](const gp_Dir& direction) {
    if (std::none_of(directions.begin(), directions.end(),
                     [&](const gp_Dir& known) { return known.IsParallel(direction, 1e-9); })) {
      directions.push_back(direction);
    }
  };
  for (const gp_Ax1& axis : axes) add_direction(axis.Direction());
  for (TopExp_Explorer edges(face, TopAbs_EDGE); edges.More(); edges.Next()) {
    const TopoDS_Edge& edge = TopoDS::Edge(edges.Current());
    if (BRep_Tool::Degenerated(edge)) continue;
    const BRepAdaptor_Curve curve(edge);
    if (curve.GetType() == GeomAbs_Line) add_direction(curve.Line().Direction());
  }
  Handle(Geom_Surface) best;
  double nearest = kWidest;
  for (const gp_Ax1& axis : axes) {
    double deviation = 0.0;
    const Handle(Geom_Surface) revolved = revolution_on_axis(face, axis, kWidest, deviation);
    if (!revolved.IsNull() && deviation <= nearest) {
      best = revolved;
      nearest = deviation;
    }
  }
  for (const gp_Dir& direction : directions) {
    double deviation = 0.0;
    const Handle(Geom_Surface) along = cylinder_along(face, direction, kWidest, deviation);
    if (!along.IsNull() && deviation < nearest) {
      best = along;
      nearest = deviation;
    }
  }
  if (best.IsNull()) return best;
  within = kWidest;
  for (const double step : kWalked) {
    if (nearest <= step) {
      within = step;
      break;
    }
  }
  return best;
}

// ---- OURS: exact edges --------------------------------------------------------------

// A surface's section: in the meridian of an axis (rho, height) or across a direction
// (x, y). A line (point, direction) or a circle (centre, radius).
struct Section {
  bool line = true;
  gp_Pnt2d point;
  gp_Vec2d direction;
  double radius = 0.0;
};

struct Frame {
  bool meridian = true;  // else across `axis.Direction()`
  gp_Ax1 axis;
  gp_Ax3 across;         // across: XY of the section plane
};

gp_Pnt2d frame_point(const Frame& frame, const gp_Pnt& point) {
  const gp_Vec to(frame.axis.Location(), point);
  if (frame.meridian) {
    const gp_Vec up(frame.axis.Direction());
    const double h = to.Dot(up);
    return gp_Pnt2d((to - up * h).Magnitude(), h);
  }
  return gp_Pnt2d(to.Dot(gp_Vec(frame.across.XDirection())), to.Dot(gp_Vec(frame.across.YDirection())));
}

std::optional<Section> section_of(const Handle(Geom_Surface)& surface, const Frame& frame) {
  constexpr double kAngle = 1e-9;
  const gp_Lin axis_line(frame.axis);
  const gp_Dir z = frame.axis.Direction();
  const auto on_axis = [&](const gp_Ax1& other) {
    return other.Direction().IsParallel(z, kAngle) && axis_line.Distance(other.Location()) <= 1e-9;
  };
  const double h0 = 0.0;
  (void)h0;
  Section out;
  if (frame.meridian) {
    if (auto plane = Handle(Geom_Plane)::DownCast(surface)) {
      if (!plane->Axis().Direction().IsParallel(z, kAngle)) return std::nullopt;
      out.point = frame_point(frame, plane->Location());
      out.point.SetX(0.0);
      out.direction = gp_Vec2d(1.0, 0.0);
      return out;
    }
    if (auto cylinder = Handle(Geom_CylindricalSurface)::DownCast(surface)) {
      if (!on_axis(cylinder->Axis())) return std::nullopt;
      out.point = gp_Pnt2d(cylinder->Radius(), 0.0);
      out.direction = gp_Vec2d(0.0, 1.0);
      return out;
    }
    if (auto cone = Handle(Geom_ConicalSurface)::DownCast(surface)) {
      if (!on_axis(cone->Axis())) return std::nullopt;
      const double h = gp_Vec(frame.axis.Location(), cone->Location()).Dot(gp_Vec(z));
      const double sign = cone->Axis().Direction().Dot(z) > 0.0 ? 1.0 : -1.0;
      out.point = gp_Pnt2d(cone->RefRadius(), h);
      out.direction = gp_Vec2d(std::sin(cone->SemiAngle()), sign * std::cos(cone->SemiAngle()));
      return out;
    }
    if (auto sphere = Handle(Geom_SphericalSurface)::DownCast(surface)) {
      if (axis_line.Distance(sphere->Location()) > 1e-9) return std::nullopt;
      out.line = false;
      out.point = frame_point(frame, sphere->Location());
      out.point.SetX(0.0);
      out.radius = sphere->Radius();
      return out;
    }
    if (auto torus = Handle(Geom_ToroidalSurface)::DownCast(surface)) {
      if (!on_axis(torus->Axis())) return std::nullopt;
      out.line = false;
      out.point = gp_Pnt2d(torus->MajorRadius(),
                           gp_Vec(frame.axis.Location(), torus->Location()).Dot(gp_Vec(z)));
      out.radius = torus->MinorRadius();
      return out;
    }
    return std::nullopt;
  }
  if (auto plane = Handle(Geom_Plane)::DownCast(surface)) {
    const gp_Dir n = plane->Axis().Direction();
    if (std::abs(n.Dot(z)) > kAngle) return std::nullopt;
    out.point = frame_point(frame, plane->Location());
    const gp_Vec in = gp_Vec(n).Crossed(gp_Vec(z));
    out.direction = gp_Vec2d(in.Dot(gp_Vec(frame.across.XDirection())),
                             in.Dot(gp_Vec(frame.across.YDirection())));
    return out;
  }
  if (auto cylinder = Handle(Geom_CylindricalSurface)::DownCast(surface)) {
    if (!cylinder->Axis().Direction().IsParallel(z, kAngle)) return std::nullopt;
    out.line = false;
    out.point = frame_point(frame, cylinder->Location());
    out.radius = cylinder->Radius();
    return out;
  }
  return std::nullopt;
}

// Where two sections touch or cross: every candidate (crossings and, for a near
// tangency, the midpoint of the two nearest points).
std::vector<gp_Pnt2d> contacts(const Section& a, const Section& b) {
  std::vector<gp_Pnt2d> out;
  const auto nearest_on = [](const Section& s, const gp_Pnt2d& p) {
    if (s.line) {
      const gp_Vec2d d = s.direction.Normalized();
      const double t = gp_Vec2d(s.point, p).Dot(d);
      return gp_Pnt2d(s.point.XY() + d.XY() * t);
    }
    gp_Vec2d to(s.point, p);
    if (to.Magnitude() < 1e-300) return gp_Pnt2d(s.point.X() + s.radius, s.point.Y());
    return gp_Pnt2d(s.point.XY() + to.Normalized().XY() * s.radius);
  };
  if (a.line && b.line) {
    const gp_Vec2d da = a.direction.Normalized(), db = b.direction.Normalized();
    const double cross = da.Crossed(db);
    if (std::abs(cross) < 1e-12) return out;
    const double t = gp_Vec2d(a.point, b.point).Crossed(db) / cross;
    out.push_back(gp_Pnt2d(a.point.XY() + da.XY() * t));
    return out;
  }
  if (!a.line && !b.line) {
    gp_Vec2d between(a.point, b.point);
    const double d = between.Magnitude();
    if (d < 1e-12) return out;
    between.Normalize();
    const double x = (d * d + a.radius * a.radius - b.radius * b.radius) / (2.0 * d);
    const double hh = a.radius * a.radius - x * x;
    const gp_XY foot = a.point.XY() + between.XY() * x;
    const gp_XY normal(-between.Y(), between.X());
    if (hh > 0.0) {
      const double h = std::sqrt(hh);
      out.push_back(gp_Pnt2d(foot + normal * h));
      out.push_back(gp_Pnt2d(foot - normal * h));
    }
    // Tangent (or nearly): the midpoint of the two circles' nearest points.
    const gp_Pnt2d pa = nearest_on(a, b.point), pb = nearest_on(b, a.point);
    out.push_back(gp_Pnt2d((pa.XY() + pb.XY()) * 0.5));
    return out;
  }
  const Section& line = a.line ? a : b;
  const Section& circle = a.line ? b : a;
  const gp_Pnt2d foot = nearest_on(line, circle.point);
  const double distance = foot.Distance(circle.point);
  const gp_Vec2d d = line.direction.Normalized();
  if (distance < circle.radius) {
    const double h = std::sqrt(circle.radius * circle.radius - distance * distance);
    out.push_back(gp_Pnt2d(foot.XY() + d.XY() * h));
    out.push_back(gp_Pnt2d(foot.XY() - d.XY() * h));
  }
  const gp_Pnt2d on_circle = nearest_on(circle, foot);
  out.push_back(gp_Pnt2d((foot.XY() + on_circle.XY()) * 0.5));
  return out;
}

double section_distance(const Section& s, const gp_Pnt2d& p) {
  if (s.line) return std::abs(gp_Vec2d(s.point, p).Crossed(s.direction.Normalized()));
  return std::abs(p.Distance(s.point) - s.radius);
}

struct ExactEdge {
  Handle(Geom_Curve) curve;
  double first = 0.0;
  double last = 0.0;
};

// The exact line or circle of an edge between two analytic surfaces, or none.
std::optional<ExactEdge> exact_edge(const TopoDS_Edge& edge, const Handle(Geom_Surface)& one,
                                    const Handle(Geom_Surface)& other, const double within) {
  if (BRep_Tool::Degenerated(edge)) return std::nullopt;
  const TopoDS_Edge forward = TopoDS::Edge(edge.Oriented(TopAbs_FORWARD));
  TopoDS_Vertex start, end;
  TopExp::Vertices(forward, start, end);
  double first = 0.0, last = 0.0;
  TopLoc_Location location;
  const Handle(Geom_Curve) old = BRep_Tool::Curve(forward, location, first, last);
  if (start.IsNull() || end.IsNull() || old.IsNull() || !(first < last) || !location.IsIdentity()) {
    return std::nullopt;
  }
  const double reach = 10.0 * within + BRep_Tool::Tolerance(forward);
  // Candidate frames: the axes of either surface, and for a sphere with a plane or a
  // sphere, the line through the centre square to the plane (through both centres).
  std::vector<Frame> frames;
  const auto add_axis = [&](const gp_Ax1& axis) {
    Frame meridian;
    meridian.axis = axis;
    frames.push_back(meridian);
    Frame across;
    across.meridian = false;
    across.axis = axis;
    across.across = gp_Ax3(axis.Location(), axis.Direction());
    frames.push_back(across);
  };
  Handle(Geom_SphericalSurface) sphere;
  Handle(Geom_Plane) plane;
  for (const Handle(Geom_Surface)& surface : {one, other}) {
    if (auto s = Handle(Geom_SphericalSurface)::DownCast(surface)) {
      if (!sphere.IsNull() && !s->Location().IsEqual(sphere->Location(), 1e-12)) {
        add_axis(gp_Ax1(sphere->Location(), gp_Dir(gp_Vec(sphere->Location(), s->Location()))));
      }
      sphere = s;
    } else if (auto p = Handle(Geom_Plane)::DownCast(surface)) {
      plane = p;
    } else if (auto e = Handle(Geom_ElementarySurface)::DownCast(surface)) {
      add_axis(e->Axis());
    }
  }
  if (!sphere.IsNull() && !plane.IsNull()) add_axis(gp_Ax1(sphere->Location(), plane->Axis().Direction()));
  constexpr int kSamples = 8;
  for (const Frame& frame : frames) {
    const std::optional<Section> a = section_of(one, frame);
    const std::optional<Section> b = section_of(other, frame);
    if (!a || !b) continue;
    const gp_Pnt2d middle = frame_point(frame, old->Value(0.5 * (first + last)));
    bool steady = true;
    for (int k = 0; k <= kSamples && steady; ++k) {
      steady = frame_point(frame, old->Value(first + (last - first) * k / kSamples)).Distance(middle) <= reach;
    }
    if (!steady) continue;
    std::optional<gp_Pnt2d> contact;
    for (const gp_Pnt2d& point : contacts(*a, *b)) {
      if (!contact || point.Distance(middle) < contact->Distance(middle)) contact = point;
    }
    if (!contact || contact->Distance(middle) > reach) continue;
    if (section_distance(*a, *contact) > kExact * 0.1 || section_distance(*b, *contact) > kExact * 0.1) {
      continue;
    }
    gp_Pnt point;
    gp_Vec tangent;
    old->D1(0.5 * (first + last), point, tangent);
    const gp_Pnt p_start = BRep_Tool::Pnt(start), p_end = BRep_Tool::Pnt(end);
    ExactEdge out;
    const gp_Vec up(frame.axis.Direction());
    if (frame.meridian) {
      if (contact->X() <= reach) continue;
      const gp_Pnt centre = frame.axis.Location().Translated(up * contact->Y());
      gp_Vec normal = up;
      if (normal.Crossed(gp_Vec(centre, point)).Dot(tangent) < 0.0) normal.Reverse();
      gp_Vec x(centre, p_start);
      x -= up * x.Dot(up);
      if (x.Magnitude() < 1e-9) continue;
      const gp_Circ circle(gp_Ax2(centre, gp_Dir(normal), gp_Dir(x)), contact->X());
      out.curve = new Geom_Circle(circle);
      out.first = 0.0;
      out.last = start.IsSame(end) ? 2.0 * M_PI : ElCLib::Parameter(circle, p_end);
      if (!(out.last > 1e-9)) continue;
    } else {
      const gp_Pnt base = frame.axis.Location()
                              .Translated(gp_Vec(frame.across.XDirection()) * contact->X() +
                                          gp_Vec(frame.across.YDirection()) * contact->Y());
      gp_Dir direction = frame.axis.Direction();
      if (gp_Vec(direction).Dot(tangent) < 0.0) direction.Reverse();
      const gp_Lin line(base, direction);
      const gp_Pnt origin = ElCLib::Value(ElCLib::Parameter(line, p_start), line);
      out.curve = new Geom_Line(origin, direction);
      out.first = 0.0;
      out.last = gp_Vec(origin, p_end).Dot(gp_Vec(direction));
      if (start.IsSame(end) || !(out.last > 1e-9)) continue;
    }
    if (out.curve->Value(out.first).Distance(p_start) > reach + BRep_Tool::Tolerance(start) ||
        out.curve->Value(out.last).Distance(p_end) > reach + BRep_Tool::Tolerance(end)) {
      continue;
    }
    GeomAPI_ProjectPointOnCurve back(out.curve->Value(0.5 * (out.first + out.last)), old, first, last);
    if (back.NbPoints() == 0 || back.LowerDistance() > reach) continue;
    return out;
  }
  return std::nullopt;
}

// A pcurve of `curve` on `surface`, shifted by whole periods so that its point at
// `at` lies within half a period of `reference`.
Handle(Geom2d_Curve) pcurve_on(const Handle(Geom_Curve)& curve, const double first, const double last,
                               const Handle(Geom_Surface)& surface, const gp_Pnt2d& reference,
                               const double at) {
  double reached = 0.0;
  Handle(Geom2d_Curve) out = GeomProjLib::Curve2d(curve, first, last, surface, reached);
  if (out.IsNull()) return out;
  gp_Pnt2d point = out->Value(at);
  gp_Vec2d shift(0.0, 0.0);
  if (surface->IsUPeriodic()) {
    const double period = surface->UPeriod();
    shift.SetX(std::round((reference.X() - point.X()) / period) * period);
  }
  if (surface->IsVPeriodic()) {
    const double period = surface->VPeriod();
    shift.SetY(std::round((reference.Y() - point.Y()) / period) * period);
  }
  if (shift.Magnitude() > 0.0) out->Translate(shift);
  return out;
}

// The largest distance between an edge's 3D curve and its pcurve on a face.
double edge_deviation(const TopoDS_Edge& edge, const TopoDS_Face& face) {
  double first = 0.0, last = 0.0;
  const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
  double f2 = 0.0, l2 = 0.0;
  const Handle(Geom2d_Curve) pcurve = BRep_Tool::CurveOnSurface(edge, face, f2, l2);
  const Handle(Geom_Surface) surface = BRep_Tool::Surface(face);
  if (curve.IsNull() || pcurve.IsNull() || surface.IsNull()) return 1.0;
  double worst = 0.0;
  constexpr int kSamples = 23;
  for (int k = 0; k <= kSamples; ++k) {
    const double t = first + (last - first) * k / kSamples;
    const gp_Pnt2d uv = pcurve->Value(t);
    worst = std::max(worst, curve->Value(t).Distance(surface->Value(uv.X(), uv.Y())));
  }
  return worst;
}

double shape_volume(const TopoDS_Shape& shape) {
  GProp_GProps props;
  BRepGProp::VolumeProperties(shape, props, 1e-9);
  return props.Mass();
}

double worst_edge_tolerance(const TopoDS_Shape& shape) {
  double worst = 0.0;
  for (TopExp_Explorer e(shape, TopAbs_EDGE); e.More(); e.Next()) {
    worst = std::max(worst, BRep_Tool::Tolerance(TopoDS::Edge(e.Current())));
  }
  return worst;
}

void set_edge_tolerance(const TopoDS_Edge& edge, const double tolerance) {
  Handle(BRep_TEdge)::DownCast(edge.TShape())->Tolerance(tolerance);
}

void set_vertex_tolerance(const TopoDS_Vertex& vertex, const double tolerance) {
  Handle(BRep_TVertex)::DownCast(vertex.TShape())->Tolerance(tolerance);
}

// OURS: a walked blend's circle section made exactly tangent to the lines (planes,
// cylinders, cones) of the faces beside it that it nearly touches: its centre moved
// the least way onto their bisector (two lines) or off the one line, so that its edges
// there are exact. The surface unchanged where nothing beside it is that near.
Handle(Geom_Surface) tangent_to(const Handle(Geom_Surface)& surface,
                                const std::vector<Handle(Geom_Surface)>& beside, const double within,
                                const std::vector<double>& radii) {
  Frame frame;
  gp_Pnt2d centre;
  double radius = 0.0;
  if (auto torus = Handle(Geom_ToroidalSurface)::DownCast(surface)) {
    frame.axis = torus->Axis();
  } else if (auto sphere = Handle(Geom_SphericalSurface)::DownCast(surface)) {
    frame.axis = sphere->Axis();
  } else if (auto cylinder = Handle(Geom_CylindricalSurface)::DownCast(surface)) {
    frame.meridian = false;
    frame.axis = cylinder->Axis();
    frame.across = gp_Ax3(frame.axis.Location(), frame.axis.Direction());
  } else {
    return surface;
  }
  const std::optional<Section> own = section_of(surface, frame);
  if (!own || own->line) return surface;
  centre = own->point;
  radius = own->radius;
  std::vector<std::pair<gp_Pnt2d, gp_Vec2d>> lines;  // point, unit normal towards the centre
  for (const Handle(Geom_Surface)& other : beside) {
    const std::optional<Section> section = section_of(other, frame);
    if (!section || !section->line) continue;
    const gp_Vec2d d = section->direction.Normalized();
    gp_Vec2d n(-d.Y(), d.X());
    double distance = gp_Vec2d(section->point, centre).Dot(n);
    if (distance < 0.0) {
      n.Reverse();
      distance = -distance;
    }
    if (std::abs(distance - radius) > 10.0 * within) continue;
    const bool known = std::any_of(lines.begin(), lines.end(), [&](const auto& line) {
      return std::abs(line.second.Crossed(n)) < 1e-12 &&
             std::abs(gp_Vec2d(line.first, section->point).Dot(n)) < 1e-12;
    });
    if (!known) lines.emplace_back(section->point, n);
  }
  gp_Pnt2d snapped = centre;
  double snapped_radius = radius;
  if (lines.size() == 1) {
    const auto& [point, n] = lines[0];
    const double distance = gp_Vec2d(point, centre).Dot(n);
    snapped = gp_Pnt2d(centre.XY() + n.XY() * (radius - distance));
  } else if (lines.size() == 2) {
    const auto& [p1, n1] = lines[0];
    const auto& [p2, n2] = lines[1];
    // The bisector: dot(x - p1, n1) == dot(x - p2, n2).
    const gp_Vec2d m = n1 - n2;
    if (m.Magnitude() < 1e-12) return surface;  // parallel lines: a full round, left
    const double rhs = gp_Vec2d(p1.XY()).Dot(n1) - gp_Vec2d(p2.XY()).Dot(n2);
    const double t = (rhs - gp_Vec2d(centre.XY()).Dot(m)) / m.SquareMagnitude();
    snapped = gp_Pnt2d(centre.XY() + m.XY() * t);
    snapped_radius = gp_Vec2d(p1, snapped).Dot(n1);
    // The bevel's own radius where it asked for one this near: the centre where the
    // two lines' offsets by it cross.
    for (const double asked : radii) {
      if (!(std::abs(asked - snapped_radius) <= 10.0 * within)) continue;
      const double det = n1.X() * n2.Y() - n1.Y() * n2.X();
      if (std::abs(det) < 1e-12) break;
      const double r1 = asked + gp_Vec2d(p1.XY()).Dot(n1), r2 = asked + gp_Vec2d(p2.XY()).Dot(n2);
      snapped = gp_Pnt2d((r1 * n2.Y() - r2 * n1.Y()) / det, (n1.X() * r2 - n2.X() * r1) / det);
      snapped_radius = asked;
      break;
    }
  } else {
    return surface;
  }
  if (snapped.Distance(centre) > 10.0 * within || std::abs(snapped_radius - radius) > 10.0 * within ||
      !(snapped_radius > 0.0)) {
    return surface;
  }
  const gp_Ax3 position = Handle(Geom_ElementarySurface)::DownCast(surface)->Position();
  const gp_Vec up(position.Direction());
  if (frame.meridian) {
    const gp_Pnt location = frame.axis.Location().Translated(up * snapped.Y());
    const gp_Ax3 at(location, position.Direction(), position.XDirection());
    if (surface->IsKind(STANDARD_TYPE(Geom_SphericalSurface))) {
      if (std::abs(snapped.X()) > 1e-12) return surface;
      return new Geom_SphericalSurface(at, snapped_radius);
    }
    if (!(snapped.X() > snapped_radius)) return surface;
    return new Geom_ToroidalSurface(at, snapped.X(), snapped_radius);
  }
  const gp_Pnt location = frame.axis.Location().Translated(
      gp_Vec(frame.across.XDirection()) * snapped.X() + gp_Vec(frame.across.YDirection()) * snapped.Y());
  return new Geom_CylindricalSurface(gp_Ax3(location, position.Direction(), position.XDirection()),
                                     snapped_radius);
}

// OURS: a converted ring's seam as the new surface's iso line at u = 0 (a meridian
// circle of a torus or sphere, a line of a cylinder or cone), its two pcurves at
// u = 0 and one period on, each on the side of the period where the face lies
// beside it (read from the old surface, before it is replaced).
struct SeamPlan {
  TopoDS_Edge edge;
  TopoDS_Face face;
  Handle(Geom_Curve) curve;
  double first = 0.0;
  double last = 0.0;
  Handle(Geom2d_Curve) forward;
  Handle(Geom2d_Curve) reversed;
};

std::optional<SeamPlan> ring_seam(const TopoDS_Edge& seam, const TopoDS_Face& face,
                                  const Handle(Geom_Surface)& surface, const gp_Pnt2d& reference) {
  const TopoDS_Edge forward = TopoDS::Edge(seam.Oriented(TopAbs_FORWARD));
  TopoDS_Vertex start, end;
  TopExp::Vertices(forward, start, end);
  if (start.IsNull() || end.IsNull() || start.IsSame(end)) return std::nullopt;
  const Handle(Geom_Curve) iso = surface->UIso(0.0);
  const gp_Pnt p_start = BRep_Tool::Pnt(start), p_end = BRep_Tool::Pnt(end);
  GeomAPI_ProjectPointOnCurve a(p_start, iso), b(p_end, iso);
  if (a.NbPoints() == 0 || b.NbPoints() == 0) return std::nullopt;
  double first = a.LowerDistanceParameter(), last = b.LowerDistanceParameter();
  // On a closed iso (a torus's meridian) the way round the old seam goes.
  double f0 = 0.0, l0 = 0.0;
  const Handle(Geom_Curve) old = BRep_Tool::Curve(forward, f0, l0);
  if (old.IsNull()) return std::nullopt;
  const gp_Pnt old_middle = old->Value(0.5 * (f0 + l0));
  Handle(Geom_Curve) curve = iso;
  if (iso->IsPeriodic()) {
    const double period = iso->Period();
    while (last <= first) last += period;
    if (iso->Value(0.5 * (first + last)).Distance(old_middle) >
        iso->Value(0.5 * (first + last) + 0.5 * period).Distance(old_middle)) {
      last -= period;  // the other way round
    }
  }
  if (last < first) {
    curve = iso->Reversed();
    first = iso->ReversedParameter(first);
    last = iso->ReversedParameter(last);
  }
  if (!(last - first > 1e-9) || curve->Value(0.5 * (first + last)).Distance(old_middle) > 1e-2) {
    return std::nullopt;
  }
  double reached = 0.0;
  Handle(Geom2d_Curve) one = GeomProjLib::Curve2d(curve, first, last, surface, reached);
  if (one.IsNull()) return std::nullopt;
  const double period = surface->UPeriod();
  // At u = 0, and (on a torus) in the face's period of v.
  double shift_v = 0.0;
  if (surface->IsVPeriodic()) {
    const double v_period = surface->VPeriod();
    shift_v = std::round((reference.Y() - one->Value(0.5 * (first + last)).Y()) / v_period) * v_period;
  }
  one->Translate(gp_Vec2d(-period * std::round(one->Value(first).X() / period), shift_v));
  Handle(Geom2d_Curve) other = Handle(Geom2d_Curve)::DownCast(one->Translated(gp_Vec2d(period, 0.0)));
  // Which side the face lies on beside the forward pcurve (the old surface's).
  double c1f = 0.0, c1l = 0.0, c2f = 0.0, c2l = 0.0;
  // (Read on the face forward: CurveOnSurface swaps a seam's pcurves on a reversed face.)
  const TopoDS_Face forward_face = TopoDS::Face(face.Oriented(TopAbs_FORWARD));
  const Handle(Geom2d_Curve) c1 = BRep_Tool::CurveOnSurface(forward, forward_face, c1f, c1l);
  const Handle(Geom2d_Curve) c2 = BRep_Tool::CurveOnSurface(TopoDS::Edge(seam.Oriented(TopAbs_REVERSED)),
                                                            forward_face, c2f, c2l);
  if (c1.IsNull() || c2.IsNull()) return std::nullopt;
  const double mid = 0.5 * (c1f + c1l);
  const gp_Pnt2d uv1 = c1->Value(mid), uv2 = c2->Value(mid);
  const gp_Vec2d across(uv1, uv2);
  if (across.Magnitude() < 1e-12) return std::nullopt;
  const Handle(Geom_Surface) old_surface = BRep_Tool::Surface(face);
  const gp_Pnt inside = old_surface->Value(uv1.X() + 1e-3 * across.X(), uv1.Y() + 1e-3 * across.Y());
  GeomAPI_ProjectPointOnSurf onto(inside, surface);
  if (onto.NbPoints() == 0) return std::nullopt;
  double u = 0.0, v = 0.0;
  onto.LowerDistanceParameters(u, v);
  u -= period * std::floor(u / period);
  SeamPlan plan;
  plan.edge = seam;
  plan.face = face;
  plan.curve = curve;
  plan.first = first;
  plan.last = last;
  // The face just inside the forward pcurve lies at small u: that pcurve is at u = 0.
  const bool at_zero = u < 0.5 * period;
  plan.forward = at_zero ? one : other;
  plan.reversed = at_zero ? other : one;
  return plan;
}

// Whether there is anything to convert (before the deep copy convert makes): a
// B-spline face not on an input face's surface, or an edge wider than the confusion
// tolerance between two analytic faces.
bool has_candidates(const TopoDS_Shape& input, const TopoDS_Shape& built) {
  std::set<const Geom_Surface*> inputs;
  for (TopExp_Explorer f(input, TopAbs_FACE); f.More(); f.Next()) {
    inputs.insert(basis_of(TopoDS::Face(f.Current())).get());
  }
  for (TopExp_Explorer f(built, TopAbs_FACE); f.More(); f.Next()) {
    const TopoDS_Face face = TopoDS::Face(f.Current());
    if (spline_surface(BRep_Tool::Surface(face)) && inputs.count(basis_of(face).get()) == 0) return true;
  }
  TopTools_IndexedDataMapOfShapeListOfShape faces_of;
  TopExp::MapShapesAndUniqueAncestors(built, TopAbs_EDGE, TopAbs_FACE, faces_of);
  for (int i = 1; i <= faces_of.Extent(); ++i) {
    if (BRep_Tool::Tolerance(TopoDS::Edge(faces_of.FindKey(i))) <= kExact * 1.0001) continue;
    if (faces_of(i).Extent() == 2 && elementary_face(TopoDS::Face(faces_of(i).First())) &&
        elementary_face(TopoDS::Face(faces_of(i).Last()))) {
      return true;
    }
  }
  return false;
}

TopoDS_Shape convert(const TopoDS_Shape& input, const TopoDS_Shape& built,
                     const std::vector<double>& radii) {
  // A deep copy: the bevel's result shares the input's untouched edges and faces.
  BRepBuilderAPI_Copy copier(built, true, false);
  const TopoDS_Shape result = copier.Shape();
  TopTools_IndexedDataMapOfShapeListOfShape faces_of;
  TopExp::MapShapesAndUniqueAncestors(result, TopAbs_EDGE, TopAbs_FACE, faces_of);
  std::set<const Geom_Surface*> inputs;
  for (TopExp_Explorer f(input, TopAbs_FACE); f.More(); f.Next()) {
    inputs.insert(basis_of(TopoDS::Face(f.Current())).get());
  }
  // (Copied geometry: an input face's surface reached through the copy's origin.)
  std::set<const Geom_Surface*> copied_inputs;
  for (TopExp_Explorer f(built, TopAbs_FACE); f.More(); f.Next()) {
    const TopoDS_Face face = TopoDS::Face(f.Current());
    if (inputs.count(basis_of(face).get()) != 0) {
      copied_inputs.insert(basis_of(TopoDS::Face(copier.ModifiedShape(face))).get());
    }
  }

  // 1. Faces: walked B-splines that lie on an analytic surface.
  std::map<int, Handle(Geom_Surface)> new_surface;  // face index (result map) -> surface
  std::map<int, double> face_within;
  std::map<int, TopoDS_Edge> seams;  // a converted ring's seam
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(result, TopAbs_FACE, faces);
  for (int i = 1; i <= faces.Extent(); ++i) {
    const TopoDS_Face face = TopoDS::Face(faces(i));
    TopLoc_Location location;
    const Handle(Geom_Surface) own = BRep_Tool::Surface(face, location);
    if (own.IsNull() || !location.IsIdentity() || !spline_surface(own) ||
        copied_inputs.count(basis_of(face).get()) != 0) {
      continue;
    }
    // At most one seam (a ring all round an axis), no degenerated edge.
    bool simple = true;
    TopoDS_Edge seam;
    std::vector<gp_Ax1> axes;
    std::vector<Handle(Geom_Surface)> beside;
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
      const TopoDS_Edge& edge = TopoDS::Edge(e.Current());
      if (BRep_Tool::Degenerated(edge)) simple = false;
      if (BRep_Tool::IsClosed(edge, face)) {
        if (!seam.IsNull() && !seam.IsSame(edge)) simple = false;
        seam = edge;
      }
      const int index = faces_of.FindIndex(edge);
      if (index == 0) continue;
      add_axes(faces_of(index), face, axes);
      for (TopTools_ListOfShape::Iterator it(faces_of(index)); it.More(); it.Next()) {
        if (it.Value().IsSame(face) || !elementary_face(TopoDS::Face(it.Value()))) continue;
        TopLoc_Location at;
        BRep_Tool::Surface(TopoDS::Face(it.Value()), at);
        if (at.IsIdentity()) beside.push_back(basis_of(TopoDS::Face(it.Value())));
      }
    }
    if (!simple) continue;
    double within = kWidest;
    Handle(Geom_Surface) surface = walked_surface(face, axes, within);
    if (surface.IsNull()) continue;
    surface = tangent_to(surface, beside, within, radii);
    if (surface.IsNull() || !lies_on(face, surface, within)) continue;
    auto elementary = Handle(Geom_ElementarySurface)::DownCast(surface);
    if (!seam.IsNull()) {
      // A ring: the new surface's seam along the face's own (MitCad ring_placed).
      if (!surface->IsUPeriodic() || surface->IsKind(STANDARD_TYPE(Geom_Plane))) continue;
      double first = 0.0, last = 0.0;
      const Handle(Geom_Curve) curve = BRep_Tool::Curve(seam, first, last);
      if (curve.IsNull()) continue;
      const gp_Ax3 frame = elementary->Position();
      gp_Vec radial(frame.Location(), curve->Value(0.5 * (first + last)));
      const gp_Vec up(frame.Direction());
      radial -= up * radial.Dot(up);
      if (radial.Magnitude() < 1e-9) continue;
      elementary->SetPosition(gp_Ax3(frame.Location(), frame.Direction(), gp_Dir(radial)));
    }
    // Keep the face's side: the new surface's normal along the old one's.
    double u0 = 0, u1 = 0, v0 = 0, v1 = 0;
    BRepTools::UVBounds(face, u0, u1, v0, v1);
    gp_Pnt middle;
    gp_Vec du, dv;
    own->D1(0.5 * (u0 + u1), 0.5 * (v0 + v1), middle, du, dv);
    GeomAPI_ProjectPointOnSurf onto(middle, surface);
    if (onto.NbPoints() == 0) continue;
    double su = 0, sv = 0;
    onto.LowerDistanceParameters(su, sv);
    gp_Pnt p;
    gp_Vec nu, nv;
    surface->D1(su, sv, p, nu, nv);
    if (nu.Crossed(nv).Dot(du.Crossed(dv)) < 0.0) {
      gp_Ax3 frame = elementary->Position();
      frame.YReverse();
      elementary->SetPosition(frame);
    }
    if (!seam.IsNull()) seams[i] = seam;
    new_surface[i] = surface;
    face_within[i] = within;
  }

  // The surface each face will have.
  const auto surface_of = [&](const TopoDS_Face& face) -> Handle(Geom_Surface) {
    const int index = faces.FindIndex(face);
    const auto found = new_surface.find(index);
    if (found != new_surface.end()) return found->second;
    TopLoc_Location location;
    const Handle(Geom_Surface) surface = BRep_Tool::Surface(face, location);
    return location.IsIdentity() ? basis_of(face) : Handle(Geom_Surface)();
  };

  std::map<int, gp_Pnt2d> reference;  // a converted face's middle in its new parameters
  for (const auto& [index, surface] : new_surface) {
    const TopoDS_Face face = TopoDS::Face(faces(index));
    double u0 = 0, u1 = 0, v0 = 0, v1 = 0;
    BRepTools::UVBounds(face, u0, u1, v0, v1);
    const gp_Pnt middle = BRep_Tool::Surface(face)->Value(0.5 * (u0 + u1), 0.5 * (v0 + v1));
    GeomAPI_ProjectPointOnSurf onto(middle, surface);
    if (onto.NbPoints() == 0) continue;
    double su = 0, sv = 0;
    onto.LowerDistanceParameters(su, sv);
    reference[index] = gp_Pnt2d(su, sv);
  }
  const auto reference_of = [&](const int index) {
    const auto found = reference.find(index);
    return found != reference.end() ? found->second : gp_Pnt2d(0.0, 0.0);
  };
  // 2. Edges: those of a converted face, and every edge between two analytic faces
  // wider than the confusion tolerance.
  struct EdgePlan {
    TopoDS_Edge edge;
    std::optional<ExactEdge> exact;
  };
  std::vector<EdgePlan> plans;
  std::vector<SeamPlan> seam_plans;
  for (int i = 1; i <= faces_of.Extent(); ++i) {
    const TopoDS_Edge edge = TopoDS::Edge(faces_of.FindKey(i));
    const TopTools_ListOfShape& around = faces_of(i);
    if (BRep_Tool::Degenerated(edge)) continue;
    bool touched = false;
    bool analytic = around.Extent() == 2;
    bool seam = false;
    double within = kExact;
    for (TopTools_ListOfShape::Iterator it(around); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Value());
      const int index = faces.FindIndex(face);
      if (new_surface.count(index) != 0) {
        touched = true;
        within = std::max(within, face_within[index]);
      } else if (!elementary_face(face)) {
        analytic = false;
      }
      if (BRep_Tool::IsClosed(edge, face)) seam = true;
    }
    if (seam) {
      if (!touched) continue;
      const TopoDS_Face face = TopoDS::Face(around.First());
      const int index = faces.FindIndex(face);
      if (around.Extent() != 1 || seams.count(index) == 0 || !seams[index].IsSame(edge)) return built;
      std::optional<SeamPlan> plan = ring_seam(edge, face, new_surface[index], reference_of(index));
      if (!plan) return built;
      seam_plans.push_back(*plan);
      continue;
    }
    if (!touched && !(analytic && BRep_Tool::Tolerance(edge) > kExact * 1.0001)) continue;
    EdgePlan plan;
    plan.edge = edge;
    if (analytic) {
      plan.exact = exact_edge(edge, surface_of(TopoDS::Face(around.First())),
                              surface_of(TopoDS::Face(around.Last())), within);
    }
    if (!touched && !plan.exact) continue;
    plans.push_back(plan);
  }
  if (new_surface.empty() && plans.empty()) return built;
  for (const auto& [index, seam] : seams) {
    if (std::none_of(seam_plans.begin(), seam_plans.end(),
                     [&](const SeamPlan& plan) { return plan.edge.IsSame(seam); })) {
      return built;
    }
  }

  // 3. Rebuild: surfaces, then each planned edge's curve and pcurves.
  BRep_Builder builder;
  if (reference.size() != new_surface.size()) return built;
  // Old pcurves (on the old surfaces) are read before the faces change.
  struct PcurvePlan {
    TopoDS_Edge edge;
    TopoDS_Face face;
    Handle(Geom2d_Curve) pcurve;
  };
  std::vector<PcurvePlan> pcurves;
  std::vector<std::pair<TopoDS_Edge, ExactEdge>> curves;
  for (const EdgePlan& plan : plans) {
    double first = 0.0, last = 0.0;
    Handle(Geom_Curve) curve = BRep_Tool::Curve(plan.edge, first, last);
    if (plan.exact) {
      curve = plan.exact->curve;
      first = plan.exact->first;
      last = plan.exact->last;
      curves.emplace_back(plan.edge, *plan.exact);
    }
    if (curve.IsNull()) return built;
    const int index = faces_of.FindIndex(plan.edge);
    for (TopTools_ListOfShape::Iterator it(faces_of(index)); it.More(); it.Next()) {
      const TopoDS_Face face = TopoDS::Face(it.Value());
      const int face_index = faces.FindIndex(face);
      const bool changed = new_surface.count(face_index) != 0;
      if (!changed && !plan.exact) continue;  // its pcurve there stays
      const Handle(Geom_Surface) surface = surface_of(face);
      if (surface.IsNull()) return built;
      gp_Pnt2d ref;
      double at = first;
      if (changed) {
        ref = reference[face_index];
        at = 0.5 * (first + last);
      } else {
        // An unchanged face: the old pcurve's start, in the same period.
        double f2 = 0.0, l2 = 0.0;
        const TopoDS_Edge forward = TopoDS::Edge(plan.edge.Oriented(TopAbs_FORWARD));
        const Handle(Geom2d_Curve) old = BRep_Tool::CurveOnSurface(forward, face, f2, l2);
        if (old.IsNull()) return built;
        ref = old->Value(f2);
      }
      const Handle(Geom2d_Curve) pcurve = pcurve_on(curve, first, last, surface, ref, at);
      if (pcurve.IsNull()) return built;
      pcurves.push_back({plan.edge, face, pcurve});
    }
  }
  // Remove pcurves on surfaces being replaced, then replace them.
  for (const auto& [index, surface] : new_surface) {
    const TopoDS_Face face = TopoDS::Face(faces(index));
    const Handle(Geom_Surface) old = BRep_Tool::Surface(face);
    for (TopExp_Explorer e(face, TopAbs_EDGE); e.More(); e.Next()) {
      builder.UpdateEdge(TopoDS::Edge(e.Current()), Handle(Geom2d_Curve)(), old, TopLoc_Location(),
                         0.0);
    }
    builder.UpdateFace(face, surface, TopLoc_Location(), kExact);
    builder.NaturalRestriction(face, false);
  }
  for (const auto& [edge, exact] : curves) {
    builder.UpdateEdge(edge, exact.curve, kExact);
    builder.Range(edge, exact.first, exact.last);
  }
  for (const PcurvePlan& plan : pcurves) {
    builder.UpdateEdge(plan.edge, plan.pcurve, plan.face, kExact);
  }
  for (const SeamPlan& plan : seam_plans) {
    builder.UpdateEdge(plan.edge, plan.curve, kExact);
    builder.Range(plan.edge, plan.first, plan.last);
    builder.UpdateEdge(plan.edge, plan.forward, plan.reversed, plan.face, kExact);
    plans.push_back({plan.edge, std::nullopt});  // for the tolerances below
  }
  for (const PcurvePlan& plan : pcurves) {
    if (!BRep_Tool::SameRange(plan.edge)) builder.SameRange(plan.edge, false);
  }
  // Tolerances: each planned edge covers how far its curve lies from its faces.
  for (const EdgePlan& plan : plans) {
    BRepLib::SameParameter(plan.edge, kExact);
    const int index = faces_of.FindIndex(plan.edge);
    double worst = kExact;
    for (TopTools_ListOfShape::Iterator it(faces_of(index)); it.More(); it.Next()) {
      worst = std::max(worst, edge_deviation(plan.edge, TopoDS::Face(it.Value())));
    }
    set_edge_tolerance(plan.edge, worst);
  }
  // Vertices: cover how far they lie from the ends of their edges (only ever where
  // an edge changed; others keep theirs).
  TopTools_IndexedDataMapOfShapeListOfShape edges_of;
  TopExp::MapShapesAndUniqueAncestors(result, TopAbs_VERTEX, TopAbs_EDGE, edges_of);
  std::set<int> touched_vertices;
  for (const EdgePlan& plan : plans) {
    for (TopExp_Explorer v(plan.edge, TopAbs_VERTEX); v.More(); v.Next()) {
      touched_vertices.insert(edges_of.FindIndex(v.Current()));
    }
  }
  for (const int index : touched_vertices) {
    const TopoDS_Vertex vertex = TopoDS::Vertex(edges_of.FindKey(index));
    const gp_Pnt point = BRep_Tool::Pnt(vertex);
    double worst = kExact;
    for (TopTools_ListOfShape::Iterator it(edges_of(index)); it.More(); it.Next()) {
      const TopoDS_Edge edge = TopoDS::Edge(it.Value());
      if (BRep_Tool::Degenerated(edge)) {
        // A pole's degenerated edge: its tolerance covers how far its pcurve's
        // points lie from the vertex (MEASURED: the patched kernel leaves 1e-4 on a
        // sphere's pole where the exact points lie within 1e-15).
        double off = kExact;
        const int around = faces_of.FindIndex(edge);
        for (TopTools_ListOfShape::Iterator f(faces_of(around)); around != 0 && f.More(); f.Next()) {
          const TopoDS_Face face = TopoDS::Face(f.Value());
          double f2 = 0.0, l2 = 0.0;
          const Handle(Geom2d_Curve) pcurve = BRep_Tool::CurveOnSurface(edge, face, f2, l2);
          if (pcurve.IsNull()) {
            off = BRep_Tool::Tolerance(edge);
            break;
          }
          for (int k = 0; k <= 8; ++k) {
            const gp_Pnt2d uv = pcurve->Value(f2 + (l2 - f2) * k / 8);
            off = std::max(off, BRep_Tool::Surface(face)->Value(uv.X(), uv.Y()).Distance(point));
          }
        }
        if (off < BRep_Tool::Tolerance(edge)) set_edge_tolerance(edge, off);
        worst = std::max(worst, BRep_Tool::Tolerance(edge));
        continue;
      }
      worst = std::max(worst, BRep_Tool::Tolerance(edge));
      const double at = BRep_Tool::Parameter(vertex, edge);
      double first = 0.0, last = 0.0;
      const Handle(Geom_Curve) curve = BRep_Tool::Curve(edge, first, last);
      if (!curve.IsNull()) worst = std::max(worst, curve->Value(at).Distance(point));
      const int around = faces_of.FindIndex(edge);
      if (around == 0) continue;
      for (TopTools_ListOfShape::Iterator f(faces_of(around)); f.More(); f.Next()) {
        const TopoDS_Face face = TopoDS::Face(f.Value());
        double f2 = 0.0, l2 = 0.0;
        const Handle(Geom2d_Curve) pcurve = BRep_Tool::CurveOnSurface(edge, face, f2, l2);
        if (pcurve.IsNull()) continue;
        const gp_Pnt2d uv = pcurve->Value(at);
        worst = std::max(worst, BRep_Tool::Surface(face)->Value(uv.X(), uv.Y()).Distance(point));
      }
    }
    set_vertex_tolerance(vertex, worst * 1.0001);
  }
  // Faces: OURS. A face beside a rebuilt edge whose every edge is now exact needs no
  // wider tolerance than they have (a face's tolerance must not exceed its edges').
  // MEASURED: the patched kernel's corner fillet leaves 1e-4 on such a face, which
  // the local-move admission refuses at a 1e-3 scale (extent 0.034).
  std::set<int> touched_faces;
  TopTools_IndexedMapOfShape all_faces;
  TopExp::MapShapes(result, TopAbs_FACE, all_faces);
  for (const EdgePlan& plan : plans) {
    const int index = faces_of.FindIndex(plan.edge);
    for (TopTools_ListOfShape::Iterator it(faces_of(index)); it.More(); it.Next()) {
      touched_faces.insert(all_faces.FindIndex(it.Value()));
    }
  }
  for (const int index : touched_faces) {
    const TopoDS_Face face = TopoDS::Face(all_faces(index));
    if (BRep_Tool::Tolerance(face) <= kExact * 1.0001) continue;
    bool exact = true;
    for (TopExp_Explorer e(face, TopAbs_EDGE); exact && e.More(); e.Next()) {
      exact = BRep_Tool::Tolerance(TopoDS::Edge(e.Current())) <= kExact * 1.0001;
    }
    if (exact) Handle(BRep_TFace)::DownCast(face.TShape())->Tolerance(kExact);
  }
  return result;
}

}  // namespace canonical_walked_detail

// The bevel's result with its walked faces and edges on their analytic surfaces and
// curves (above), or `result` itself where that cannot be done safely: the converted
// shape must check valid and airtight, keep its topology, move the volume by no more
// than its fits explain, and end with no edge wider than the bevel's own widest.
// `radii`: the constant radii the fillet asked for (none for a chamfer or a variable
// fillet); a fitted rounding that near one is put at exactly that radius.
TopoDS_Shape canonical_walked(const TopoDS_Shape& input, const TopoDS_Shape& result,
                              const std::vector<double>& radii = {}) {
  using namespace canonical_walked_detail;
  try {
    OCC_CATCH_SIGNALS
    if (!has_candidates(input, result)) return result;
    const TopoDS_Shape converted = convert(input, result, radii);
    if (converted.IsSame(result)) return result;
    if (!BRepCheck_Analyzer(converted, true).IsValid() || !is_airtight(converted)) return result;
    TopTools_IndexedMapOfShape before, after;
    TopExp::MapShapes(result, TopAbs_FACE, before);
    TopExp::MapShapes(converted, TopAbs_FACE, after);
    if (before.Extent() != after.Extent()) return result;
    if (worst_edge_tolerance(converted) > worst_edge_tolerance(result)) return result;
    const double v0 = shape_volume(result), v1 = shape_volume(converted);
    double walked_area = 0.0;  // the faces that were walked
    for (int i = 1; i <= before.Extent(); ++i) {
      if (!spline_surface(BRep_Tool::Surface(TopoDS::Face(before(i))))) continue;
      GProp_GProps area;
      BRepGProp::SurfaceProperties(before(i), area);
      walked_area += area.Mass();
    }
    if (std::abs(v1 - v0) > 2.0 * kWidest * walked_area + 1e-9) return result;
    return converted;
  } catch (...) {
    return result;
  }
}
