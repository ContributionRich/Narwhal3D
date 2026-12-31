// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: RebuildEdges on exact OCCT shapes. An edge whose 3-D curve is farther than the
// tolerance from the places its faces' trims give on their surfaces gets a new 3-D curve from
// one of those trims. Surfaces, trims, topology and all other edges stay as they are.
//
// The new curve is exact where the trim has an exact image: any trim on a plane, and a straight
// trim along u or v (a line or circle stays one). Another trim is approximated, and counted as
// such. Where the trims of two faces are themselves apart no curve can be on both: the nearest
// one is taken when it is much better than the old one, and what stays off is reported.
#include <Adaptor3d_CurveOnSurface.hxx>
#include <GeomAdaptor_Surface.hxx>
#include <Geom2dAdaptor_Curve.hxx>
#include <Geom2d_Line.hxx>
#include <GeomLib.hxx>
#include <Geom_Circle.hxx>
#include <Geom_Line.hxx>
#include <BRep_TEdge.hxx>
#include <BRep_TVertex.hxx>

namespace {
constexpr double kRebuildEdgesInvalid = 1.0;      // no valid shape with the new curves
constexpr double kRebuildEdgesUnsupported = 2.0;  // no faces

struct RebuildEdgesReport {
  double rebuilt = 0.0;   // edges with a new curve
  double before = 0.0;    // the largest distance of those edges from their faces' trims
  double after = 0.0;     // and with the new curves
  double approx = 0.0;    // new curves that are approximations
  double left = 0.0;      // edges still farther off than the tolerance
  double worst = 0.0;     // the largest distance of those
  double reason = 0.0;    // why it was refused (kRebuildEdges...)
  double tolerance = 0.0; // the largest tolerance of the rebuilt edges and their ends
};

// One use of an edge by a face: the trim and its place.
struct EdgeTrim {
  Handle(Geom2d_Curve) curve;
  Handle(Geom_Surface) surface;  // in place (any location applied)
  double first = 0.0, last = 0.0;
  bool stored = false;  // else the edge's own projection onto a plane
  gp_Pnt at(double part) const {
    const gp_Pnt2d uv = curve->Value(first + (last - first) * part);
    return surface->Value(uv.X(), uv.Y());
  }
};

// The largest distance of `curve` over [first, last] from the trims, at the same parameters.
double off_trims(const Handle(Geom_Curve)& curve, double first, double last,
                 const std::vector<EdgeTrim>& trims) {
  constexpr int samples = 128;
  double worst = 0.0;
  for (int k = 0; k <= samples; ++k) {
    const double part = static_cast<double>(k) / samples;
    const gp_Pnt p = curve->Value(first + (last - first) * part);
    for (const auto& t : trims) worst = std::max(worst, p.Distance(t.at(part)));
  }
  return worst;
}

// `c` with the parameter t in place of `start` + `sign` t (sign 1 or -1); null where that
// needs another kind of curve.
Handle(Geom_Curve) shifted(Handle(Geom_Curve) c, double start, double sign) {
  while (const auto trimmed = Handle(Geom_TrimmedCurve)::DownCast(c)) c = trimmed->BasisCurve();
  if (const auto line = Handle(Geom_Line)::DownCast(c)) {
    gp_Dir d = line->Position().Direction();
    if (sign < 0.0) d.Reverse();
    return new Geom_Line(c->Value(start), d);
  }
  if (const auto circle = Handle(Geom_Circle)::DownCast(c)) {
    const gp_Pnt o = circle->Location();
    const gp_Dir x(gp_Vec(o, c->Value(start)));
    gp_Dir n = circle->Position().Direction();
    if (sign < 0.0) n.Reverse();
    return new Geom_Circle(gp_Ax2(o, n, x), circle->Radius());
  }
  if (const auto spline = Handle(Geom_BSplineCurve)::DownCast(c)) {
    const Handle(Geom_BSplineCurve) n = Handle(Geom_BSplineCurve)::DownCast(spline->Copy());
    double move = -start;
    if (sign < 0.0) {
      move = start - n->FirstParameter() - n->LastParameter();
      n->Reverse();
    }
    TColStd_Array1OfReal knots(1, n->NbKnots());
    n->Knots(knots);
    for (int k = 1; k <= knots.Length(); ++k) knots(k) += move;
    n->SetKnots(knots);
    return n;
  }
  return {};
}

// The exact image of a trim on its surface with the trim's own parameter, or null.
Handle(Geom_Curve) exact_image(const EdgeTrim& t) {
  Handle(Geom2d_Curve) trim = t.curve;
  while (const auto trimmed = Handle(Geom2d_TrimmedCurve)::DownCast(trim))
    trim = trimmed->BasisCurve();
  Handle(Geom_Surface) surface = t.surface;
  while (const auto part = Handle(Geom_RectangularTrimmedSurface)::DownCast(surface))
    surface = part->BasisSurface();
  if (const auto plane = Handle(Geom_Plane)::DownCast(surface))
    if (plane->Position().Direct()) return GeomLib::To3d(plane->Position().Ax2(), trim);
  if (const auto line = Handle(Geom2d_Line)::DownCast(trim)) {
    const gp_Pnt2d p = line->Location();
    const gp_Dir2d d = line->Direction();
    if (std::abs(d.Y()) < 1e-14) return shifted(surface->VIso(p.Y()), p.X(), d.X());
    if (std::abs(d.X()) < 1e-14) return shifted(surface->UIso(p.X()), p.Y(), d.Y());
  }
  return {};
}

Handle(Geom_Curve) approximate_image(const EdgeTrim& t, double tolerance) {
  Handle(Geom_Curve) made;
  double largest = 0.0, average = 0.0;
  Adaptor3d_CurveOnSurface on(new Geom2dAdaptor_Curve(t.curve, t.first, t.last),
                              new GeomAdaptor_Surface(t.surface));
  GeomLib::BuildCurve3d(std::clamp(0.5 * tolerance, 1e-7, 1e-6), on, t.first, t.last, made,
                        largest, average, GeomAbs_C1, 14, 100);
  return made;
}

// A vertex of a rebuilt edge: it stays when all its edges end there, else it goes to the
// middle of their ends. Its tolerance covers them and is no larger than that.
double settle_vertex(const TopoDS_Vertex& vertex, const TopTools_ListOfShape& edges) {
  std::vector<gp_Pnt> ends;
  double tolerance = Precision::Confusion();
  for (TopTools_ListIteratorOfListOfShape it(edges); it.More(); it.Next()) {
    const TopoDS_Edge edge = TopoDS::Edge(it.Value().Oriented(TopAbs_FORWARD));
    tolerance = std::max(tolerance, BRep_Tool::Tolerance(edge));
    double first, last;
    const Handle(Geom_Curve) c = BRep_Tool::Curve(edge, first, last);
    if (c.IsNull()) continue;
    for (TopExp_Explorer v(edge, TopAbs_VERTEX); v.More(); v.Next()) {
      if (!v.Current().IsSame(vertex)) continue;
      const auto way = v.Current().Orientation();
      ends.push_back(c->Value(way == TopAbs_FORWARD    ? first
                              : way == TopAbs_REVERSED ? last
                                                       : BRep_Tool::Parameter(vertex, edge)));
    }
  }
  gp_Pnt at = BRep_Tool::Pnt(vertex);
  const auto reach = [&] {
    double r = 0.0;
    for (const auto& p : ends) r = std::max(r, p.Distance(at));
    return r;
  };
  if (reach() > Precision::Confusion()) {
    gp_XYZ sum(0.0, 0.0, 0.0);
    for (const auto& p : ends) sum += p.XYZ();
    at = gp_Pnt(sum / static_cast<double>(ends.size()));
  }
  tolerance = std::max(tolerance, reach() * (1.0 + 1e-6));
  BRep_Builder().UpdateVertex(vertex, at, tolerance);
  Handle(BRep_TVertex)::DownCast(vertex.TShape())->Tolerance(tolerance);
  return tolerance;
}

// Rebuilds the edges of `shape` in place (a private copy).
void rebuild_edges(const TopoDS_Shape& shape, double tolerance, RebuildEdgesReport& report) {
  exact_shape_budget(shape, 4096);
  ShapeMap edges;
  TopExp::MapShapes(shape, TopAbs_EDGE, edges);
  std::vector<std::vector<EdgeTrim>> uses(static_cast<std::size_t>(edges.Extent()) + 1);
  int faces = 0;
  for (TopExp_Explorer f(shape, TopAbs_FACE); f.More(); f.Next(), ++faces)
    for (TopExp_Explorer e(f.Current(), TopAbs_EDGE); e.More(); e.Next()) {
      const TopoDS_Edge edge = TopoDS::Edge(e.Current());
      const TopoDS_Face face = TopoDS::Face(f.Current());
      EdgeTrim t;
      t.curve = BRep_Tool::CurveOnSurface(edge, face, t.first, t.last, &t.stored);
      t.surface = BRep_Tool::Surface(face);
      if (!t.curve.IsNull()) uses[static_cast<std::size_t>(edges.FindIndex(edge))].push_back(t);
    }
  if (faces == 0) {
    report.reason = kRebuildEdgesUnsupported;
    throw std::domain_error("no faces");
  }
  BRep_Builder builder;
  ShapeMap touched;
  for (int i = 1; i <= edges.Extent(); ++i) {
    const auto& trims = uses[static_cast<std::size_t>(i)];
    const TopoDS_Edge edge = TopoDS::Edge(edges(i).Oriented(TopAbs_FORWARD));
    if (trims.empty() || BRep_Tool::Degenerated(edge)) continue;
    double first, last;
    const Handle(Geom_Curve) old = BRep_Tool::Curve(edge, first, last);
    if (old.IsNull() || Precision::IsInfinite(first) || Precision::IsInfinite(last)) continue;
    const double before = off_trims(old, first, last, trims);
    if (before <= tolerance) continue;

    Handle(Geom_Curve) best;
    double after = RealLast();
    bool approximate = false;
    const auto take = [&](const Handle(Geom_Curve)& c, bool is_approximate) {
      if (c.IsNull()) return;
      const double off = off_trims(c, first, last, trims);
      if (!(off < after)) return;
      best = c;
      after = off;
      approximate = is_approximate;
    };
    const auto usable = [&](const EdgeTrim& t) {
      return t.stored && std::abs(t.first - first) + std::abs(t.last - last) < 1e-9;
    };
    for (const auto& t : trims)
      if (usable(t)) take(exact_image(t), false);
    if (after > tolerance)
      for (const auto& t : trims)
        if (usable(t)) take(approximate_image(t, tolerance), true);

    const bool better = after <= std::max(tolerance, 0.5 * before);
    if (!better) after = before;
    if (after > tolerance) {
      report.left += 1.0;
      report.worst = std::max(report.worst, after);
    }
    if (!better) continue;
    const double covers = std::max(Precision::Confusion(), after * (1.0 + 1e-6));
    builder.UpdateEdge(edge, best, TopLoc_Location(), covers);
    Handle(BRep_TEdge)::DownCast(edge.TShape())->Tolerance(covers);
    builder.SameParameter(edge, true);
    report.rebuilt += 1.0;
    report.before = std::max(report.before, before);
    report.after = std::max(report.after, after);
    report.approx += approximate ? 1.0 : 0.0;
    for (TopExp_Explorer v(edge, TopAbs_VERTEX); v.More(); v.Next()) touched.Add(v.Current());
  }
  if (report.rebuilt == 0.0) return;
  TopTools_IndexedDataMapOfShapeListOfShape around;
  TopExp::MapShapesAndUniqueAncestors(shape, TopAbs_VERTEX, TopAbs_EDGE, around);
  for (int i = 1; i <= touched.Extent(); ++i)
    report.tolerance = std::max(
        report.tolerance, settle_vertex(TopoDS::Vertex(touched(i)), around.FindFromKey(touched(i))));
  if (!BRepCheck_Analyzer(shape, true).IsValid()) {
    report.reason = kRebuildEdgesInvalid;
    throw std::domain_error("no valid shape");
  }
}
}  // namespace

// `required` 0 with success: no edge got a new curve, the input stands as it is.
extern "C" std::int32_t narwhal_occt_adapter_rebuild_edges(
    const std::uint8_t* input, std::size_t length, double tolerance, std::uint32_t format,
    double* report, std::uint8_t* output, std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || report == nullptr || required == nullptr ||
      (capacity != 0 && output == nullptr) || !(tolerance > 0.0) || !std::isfinite(tolerance))
    return kInvalidArgument;
  *required = 0;
  RebuildEdgesReport info;
  const auto tell = [&] {
    const double all[] = {info.rebuilt, info.before, info.after, info.approx,
                          info.left,    info.worst,  info.reason, info.tolerance};
    std::copy(std::begin(all), std::end(all), report);
  };
  tell();
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    rebuild_edges(shape, tolerance, info);
    tell();
    if (info.rebuilt == 0.0) return kOk;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const std::domain_error&) {
    tell();
    return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support: shapes with an edge `off` its faces, written as BinTools v3.
// kind 0: a box 2x3x4, its vertical edge at (2, 3) moved by `off` along x.
// kind 1: a cylinder r=2 h=3, its upper circle moved up by `off`.
// kind 2: a piece of a cylinder wall r=2, its slanted lower side (a helix) moved by `off`.
// kind 4: a planar disc r=2, its circle moved up by `off`.
// kind 5: a piece of the wall with sides along u and v, its upper side, whose trim runs against
//         u, moved up by `off`; kind 6: the same on a B-spline surface.
// kind 3: two planar squares that share an edge, whose trims in them are `off` apart.
extern "C" std::int32_t narwhal_occt_adapter_rebuild_edges_fixture(
    std::uint32_t kind, double off, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr) || !std::isfinite(off))
    return kInvalidArgument;
  *required = 0;
  try {
    BRep_Builder b;
    TopoDS_Shape root;
    // The first edge that `is` finds by its middle is moved by `by`.
    const auto drift = [&](const gp_Vec& by, const std::function<bool(const gp_Pnt&)>& is) {
      for (TopExp_Explorer e(root, TopAbs_EDGE); e.More(); e.Next()) {
        const TopoDS_Edge edge = TopoDS::Edge(e.Current());
        double f, l;
        const Handle(Geom_Curve) c = BRep_Tool::Curve(edge, f, l);
        if (c.IsNull() || !is(c->Value(0.5 * (f + l)))) continue;
        if (off == 0.0) return true;
        const double covers = std::abs(off) * 1.001;
        b.UpdateEdge(edge, Handle(Geom_Curve)::DownCast(c->Translated(by)), TopLoc_Location(), covers);
        // The ends go with it (a closed edge has only one).
        ShapeMap ends;
        TopExp::MapShapes(edge, TopAbs_VERTEX, ends);
        for (int k = 1; k <= ends.Extent(); ++k) {
          const TopoDS_Vertex v = TopoDS::Vertex(ends(k));
          b.UpdateVertex(v, BRep_Tool::Pnt(v).Translated(by), covers);
        }
        return true;
      }
      return false;
    };
    const auto close_to = [](double a, double c) { return std::abs(a - c) < 1e-6; };
    bool found = true;
    if (kind == 0) {
      root = BRepPrimAPI_MakeBox(2.0, 3.0, 4.0).Shape();
      found = drift(gp_Vec(off, 0, 0), [&](const gp_Pnt& p) { return close_to(p.X(), 2) && close_to(p.Y(), 3); });
    } else if (kind == 1) {
      root = BRepPrimAPI_MakeCylinder(2.0, 3.0).Shape();
      found = drift(gp_Vec(0, 0, off), [&](const gp_Pnt& p) { return close_to(p.Z(), 3); });
    } else if (kind == 4) {
      const gp_Circ rim(gp::XOY(), 2.0);
      root = BRepBuilderAPI_MakeFace(
          gp_Pln(gp::XOY()), BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(rim).Edge()).Wire()).Shape();
      for (TopExp_Explorer e(root, TopAbs_EDGE); e.More(); e.Next())
        BRepLib::BuildPCurveForEdgeOnPlane(TopoDS::Edge(e.Current()), TopoDS::Face(root));
      found = drift(gp_Vec(0, 0, off), [](const gp_Pnt&) { return true; });
    } else if (kind == 2 || kind == 5 || kind == 6) {
      Handle(Geom_Surface) wall = new Geom_CylindricalSurface(gp_Ax3(gp::XOY()), 2.0);
      if (kind == 6)
        wall = GeomConvert::SurfaceToBSplineSurface(
            new Geom_RectangularTrimmedSurface(wall, 0.0, 2.0, 0.0, 3.0));
      const gp_Pnt2d corners[] = {{0, 0}, {2, kind == 2 ? 1.0 : 0.0}, {2, 3}, {0, 3}};
      BRepBuilderAPI_MakeWire wire;
      for (int k = 0; k < 4; ++k) {
        const gp_Pnt2d p = corners[k], q = corners[(k + 1) % 4];
        wire.Add(BRepBuilderAPI_MakeEdge(new Geom2d_Line(p, gp_Dir2d(gp_Vec2d(p, q))), wall, 0.0,
                                         p.Distance(q)).Edge());
      }
      root = BRepBuilderAPI_MakeFace(wall, wire.Wire()).Shape();
      BRepLib::BuildCurves3d(root);
      found = kind == 2
          ? drift(gp_Vec(0, 0, -off), [&](const gp_Pnt& p) { return std::abs(p.Z() - 0.5) < 0.1; })
          : drift(gp_Vec(0, 0, off), [&](const gp_Pnt& p) { return close_to(p.Z(), 3); });
    } else if (kind == 3) {
      const gp_Pln floor(gp::XOY());
      BRepBuilderAPI_Sewing sewing(std::abs(off) * 2.0 + 1e-6);
      sewing.Add(BRepBuilderAPI_MakeFace(floor, 0.0, 1.0, 0.0, 1.0).Face());
      sewing.Add(BRepBuilderAPI_MakeFace(floor, 1.0 + off, 2.0 + off, 0.0, 1.0).Face());
      sewing.Perform();
      root = sewing.SewedShape();
    } else {
      return kInvalidArgument;
    }
    if (!found) return kKernelFailure;
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(root, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) { return kKernelFailure; }
}
