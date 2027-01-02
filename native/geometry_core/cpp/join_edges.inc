// SPDX-License-Identifier: GPL-3.0-or-later
// OURS: JoinEdge on exact OCCT shapes. Two picked naked edges become ONE shared edge, however
// far apart they are measured to be, without moving, refitting or re-approximating anything:
// the shared edge keeps the first edge's own 3-D curve and each face's own trim image, and its
// tolerance is raised until it covers the measured separation. Every other edge keeps its
// curve; only the end points of the pair are shared, with tolerances that cover both.
//
// The edges must correspond over their whole length: their ends pair up, and an end that lies
// beside the inside of the other edge is a partial overlap, refused. A pair farther apart than a
// quarter of the smallest neighbouring feature is refused too (join_check_feature_budget), and
// so is any result that is not a valid shape.
#include <BRepTools_ReShape.hxx>
#include <Geom_CylindricalSurface.hxx>
#include <Geom_Plane.hxx>
#include <GeomAPI_ProjectPointOnCurve.hxx>
#include <initializer_list>

namespace {
struct JoinEdgesRefusal {
  std::uint32_t reason;
};
// The reasons, as the Rust side names them.
constexpr std::uint32_t kJoinEdgesIndex = 1;       // no such edge, or the same edge twice
constexpr std::uint32_t kJoinEdgesNotNaked = 2;    // bounds two faces, or is a seam
constexpr std::uint32_t kJoinEdgesPartial = 3;     // the ends do not pair up
constexpr std::uint32_t kJoinEdgesTooFar = 4;      // the gap is as large as a neighbouring feature
constexpr std::uint32_t kJoinEdgesDirection = 5;   // one object whose faces disagree there
constexpr std::uint32_t kJoinEdgesUnsupported = 6; // not surfaces or polysurfaces
constexpr std::uint32_t kJoinEdgesInvalid = 7;     // the kernel gives no valid shape

struct JoinEdgesReport {
  double separation = 0.0;  // the largest distance between the two edges
  double tolerance = 0.0;   // the shared edge's tolerance in the result
  double naked = 0.0;       // naked edges left
  double closed = 0.0;      // 1: a closed solid
  double reason = 0.0;      // why it was refused (kJoinEdges...)
};

struct NakedEdge {
  TopoDS_Edge edge;  // as its face uses it
  TopoDS_Face face;
  Handle(Geom_Curve) curve;  // in place (any location applied)
  double first = 0.0, last = 0.0;
  gp_Pnt at(double t) const { return curve->Value(t); }
  double length() const {
    GProp_GProps p;
    BRepGProp::LinearProperties(edge, p);
    return p.Mass();
  }
};

NakedEdge naked_edge(const TopoDS_Shape& part, std::uint32_t index) {
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(part, TopAbs_EDGE, edges);
  if (index >= static_cast<std::uint32_t>(edges.Extent())) throw JoinEdgesRefusal{kJoinEdgesIndex};
  const TopoDS_Shape wanted = edges(static_cast<int>(index) + 1);
  NakedEdge out;
  int uses = 0;
  for (TopExp_Explorer f(part, TopAbs_FACE); f.More(); f.Next())
    for (TopExp_Explorer e(f.Current(), TopAbs_EDGE); e.More(); e.Next())
      if (e.Current().IsSame(wanted)) {
        ++uses;
        out.edge = TopoDS::Edge(e.Current());
        out.face = TopoDS::Face(f.Current());
      }
  if (uses != 1 || BRep_Tool::Degenerated(out.edge)) throw JoinEdgesRefusal{kJoinEdgesNotNaked};
  out.curve = BRep_Tool::Curve(out.edge, out.first, out.last);
  if (out.curve.IsNull() || Precision::IsInfinite(out.first) || Precision::IsInfinite(out.last))
    throw JoinEdgesRefusal{kJoinEdgesUnsupported};
  return out;
}

// The parameter of `e` nearest `p`, ends included.
double nearest_parameter(const NakedEdge& e, const gp_Pnt& p) {
  double best = e.first, distance = p.Distance(e.at(e.first));
  if (p.Distance(e.at(e.last)) < distance) {
    best = e.last;
    distance = p.Distance(e.at(e.last));
  }
  GeomAPI_ProjectPointOnCurve projection(p, e.curve, e.first, e.last);
  if (projection.NbPoints() > 0 && projection.LowerDistance() < distance)
    best = projection.LowerDistanceParameter();
  return best;
}
double distance_to(const NakedEdge& e, const gp_Pnt& p) { return p.Distance(e.at(nearest_parameter(e, p))); }

// The largest distance from a sample of either edge to the other edge (ends included).
double edge_separation(const NakedEdge& a, const NakedEdge& b) {
  constexpr int samples = 64;
  double worst = 0.0;
  for (int k = 0; k <= samples; ++k) {
    const double t = static_cast<double>(k) / samples;
    worst = std::max(worst, distance_to(b, a.at(a.first + (a.last - a.first) * t)));
    worst = std::max(worst, distance_to(a, b.at(b.first + (b.last - b.first) * t)));
  }
  return worst;
}

// Whether the ends pair up: beside `end`, the other edge must stop too. The nearest point of
// `other` may sit short of its end `mate` by no more than the gap there (or the tolerance).
bool end_pairs(const NakedEdge& other, const gp_Pnt& end, const gp_Pnt& mate, double tolerance) {
  const gp_Pnt nearest = other.at(nearest_parameter(other, end));
  return nearest.Distance(mate) <= std::max(tolerance, end.Distance(nearest)) * (1.0 + 1e-9);
}

// `trim` (over [first, last]) re-parametrized so that its image is unchanged and value i of
// `at` falls on the i-th of evenly spaced parameters of [lo, hi]: a B-spline cut at every
// `at` (full multiplicity) whose pieces are each mapped linearly.
Handle(Geom2d_BSplineCurve) recut_trim(const Handle(Geom2d_Curve)& trim, double first, double last,
                                       const std::vector<double>& at, double lo, double hi) {
  Handle(Geom2d_BSplineCurve) n = Geom2dConvert::CurveToBSplineCurve(
      new Geom2d_TrimmedCurve(trim, first, last), Convert_QuasiAngular);
  const int degree = n->Degree();
  for (std::size_t i = 1; i + 1 < at.size(); ++i)
    n->InsertKnot(at[i], degree, 1e-12 * std::max(1.0, std::abs(last - first)));
  const double step = (hi - lo) / static_cast<double>(at.size() - 1);
  TColStd_Array1OfReal knots(1, n->NbKnots());
  n->Knots(knots);
  std::size_t piece = 0;
  for (int k = 1; k <= knots.Length(); ++k) {
    const double u = knots(k);
    while (piece + 2 < at.size() && u >= at[piece + 1]) ++piece;
    const double part = (u - at[piece]) / (at[piece + 1] - at[piece]);
    knots(k) = lo + step * (static_cast<double>(piece) + part);
  }
  knots(1) = lo;
  knots(knots.Length()) = hi;
  n->SetKnots(knots);
  return n;
}

// The trim of `b` for the shared edge, on `a`'s parameters (reversed when the edges run
// opposite ways). An evenly mapped trim is used when it follows within `allowed`; else it is
// cut finer and finer. `deviation` is what is left between the shared curve and the trim.
Handle(Geom2d_Curve) matched_trim(const NakedEdge& a, const NakedEdge& b, bool opposite,
                                  double allowed, double& deviation) {
  double f = 0.0, l = 0.0;
  Handle(Geom2d_Curve) trim = BRep_Tool::CurveOnSurface(b.edge, b.face, f, l);
  if (trim.IsNull()) throw JoinEdgesRefusal{kJoinEdgesUnsupported};
  NakedEdge run = b;
  if (opposite) {
    trim = trim->Reversed();
    const double nf = trim->ReversedParameter(l), nl = trim->ReversedParameter(f);
    f = nf;
    l = nl;
    run.curve = b.curve->Reversed();
    run.first = b.curve->ReversedParameter(b.last);
    run.last = b.curve->ReversedParameter(b.first);
  }
  const Handle(Geom_Surface) surface = BRep_Tool::Surface(b.face);
  Handle(Geom2d_Curve) best;
  deviation = RealLast();
  for (int pieces = 1; pieces <= 256; pieces *= 2) {
    std::vector<double> at;
    for (int i = 0; i <= pieces; ++i) {
      const double t = static_cast<double>(i) / pieces;
      double s = i == 0 ? run.first : i == pieces ? run.last
          : nearest_parameter(run, a.at(a.first + (a.last - a.first) * t));
      at.push_back(f + (l - f) * (s - run.first) / (run.last - run.first));
      if (i > 0 && !(at[i] - at[i - 1] > 1e-9 * (l - f))) return best;  // folds back: no finer
    }
    const Handle(Geom2d_Curve) cut = recut_trim(trim, f, l, at, a.first, a.last);
    double worst = 0.0;
    for (int k = 0; k <= 512; ++k) {
      const double t = a.first + (a.last - a.first) * k / 512.0;
      const gp_Pnt2d uv = cut->Value(t);
      worst = std::max(worst, a.at(t).Distance(surface->Value(uv.X(), uv.Y())));
    }
    if (worst < deviation) {
      deviation = worst;
      best = cut;
    }
    if (deviation <= allowed) break;
  }
  return best;
}

// `face` (a private copy) on its own copy of its surface, so that a shared edge can carry one
// trim for it and another for a face on the very same surface object.
void own_surface(const TopoDS_Face& face) {
  TopLoc_Location location;
  const Handle(Geom_Surface) old = BRep_Tool::Surface(face, location);
  const Handle(Geom_Surface) copy = Handle(Geom_Surface)::DownCast(old->Copy());
  BRep_Builder builder;
  ShapeMap edges;
  TopExp::MapShapes(face, TopAbs_EDGE, edges);
  for (int i = 1; i <= edges.Extent(); ++i) {
    const TopoDS_Edge edge = TopoDS::Edge(edges(i).Oriented(TopAbs_FORWARD));
    double f, l;
    const Handle(Geom2d_Curve) c = BRep_Tool::CurveOnSurface(edge, old, location, f, l);
    if (c.IsNull()) continue;  // a plane's trim is its edge's projection
    if (BRep_Tool::IsClosed(edge, old, location)) {
      const Handle(Geom2d_Curve) d = BRep_Tool::CurveOnSurface(
          TopoDS::Edge(edge.Reversed()), old, location, f, l);
      builder.UpdateEdge(edge, c, d, copy, location, BRep_Tool::Tolerance(edge));
    } else {
      builder.UpdateEdge(edge, c, copy, location, BRep_Tool::Tolerance(edge));
    }
    builder.Range(edge, copy, location, f, l);
  }
  builder.UpdateFace(face, copy, location, BRep_Tool::Tolerance(face));
}

int naked_count(const TopoDS_Shape& shape) {
  std::map<int, int> uses;
  ShapeMap edges;
  TopExp::MapShapes(shape, TopAbs_EDGE, edges);
  for (TopExp_Explorer f(shape, TopAbs_FACE); f.More(); f.Next())
    for (TopExp_Explorer e(f.Current(), TopAbs_EDGE); e.More(); e.Next())
      if (!BRep_Tool::Degenerated(TopoDS::Edge(e.Current()))) ++uses[edges.FindIndex(e.Current())];
  int naked = 0;
  for (const auto& use : uses) naked += use.second == 1;
  return naked;
}

// The two end points `x` of the first edge and `y` of the second as one vertex, at x.
void share_vertex(BRepTools_ReShape& reshape, const TopoDS_Vertex& x, const TopoDS_Vertex& y) {
  if (x.IsSame(y)) return;
  const double reach = BRep_Tool::Pnt(x).Distance(BRep_Tool::Pnt(y));
  BRep_Builder().UpdateVertex(
      x, std::max(BRep_Tool::Tolerance(x), reach + BRep_Tool::Tolerance(y)) * (1.0 + 1e-9));
  reshape.Replace(y.Oriented(TopAbs_FORWARD), x.Oriented(TopAbs_FORWARD));
}

// The two shapes of `input` (or its one shape) with edge `a` of the first and edge `b` of the
// last joined.
TopoDS_Shape join_edges_candidate(const TopoDS_Shape& input, std::uint32_t a, std::uint32_t b,
                                  double tolerance, JoinEdgesReport& report) {
  exact_shape_budget(input, 4096);
  if (input.ShapeType() != TopAbs_COMPOUND) throw JoinEdgesRefusal{kJoinEdgesUnsupported};
  std::vector<TopoDS_Shape> parts;
  for (TopoDS_Iterator it(input); it.More(); it.Next()) {
    const auto kind = it.Value().ShapeType();
    if (kind != TopAbs_FACE && kind != TopAbs_SHELL && kind != TopAbs_SOLID)
      throw JoinEdgesRefusal{kJoinEdgesUnsupported};
    parts.push_back(BRepBuilderAPI_Copy(it.Value(), true, false).Shape());
  }
  if (parts.empty() || parts.size() > 2) throw JoinEdgesRefusal{kJoinEdgesUnsupported};
  const bool one = parts.size() == 1;
  if (one && a == b) throw JoinEdgesRefusal{kJoinEdgesIndex};
  const NakedEdge ea = naked_edge(parts.front(), a);
  NakedEdge eb = naked_edge(parts.back(), b);

  // Which end goes with which: the pairing with the smaller total distance. The two ends of
  // a closed edge are one point, so its direction is read just inside its start.
  const auto ends = [&](const gp_Pnt& f, const gp_Pnt& l) {
    return ea.at(ea.first).Distance(f) + ea.at(ea.last).Distance(l);
  };
  const gp_Pnt bf = eb.at(eb.first), bl = eb.at(eb.last);
  bool opposite = ends(bl, bf) < ends(bf, bl);
  const bool loop_a = BRep_Tool::IsClosed(ea.edge), loop_b = BRep_Tool::IsClosed(eb.edge);
  if (loop_a != loop_b) throw JoinEdgesRefusal{kJoinEdgesPartial};
  if (loop_a) {
    const gp_Pnt q = ea.at(ea.first + (ea.last - ea.first) * 0.25);
    opposite = q.Distance(eb.at(eb.first + (eb.last - eb.first) * 0.75)) <
               q.Distance(eb.at(eb.first + (eb.last - eb.first) * 0.25));
  }
  const gp_Pnt mf = opposite ? bl : bf, ml = opposite ? bf : bl;
  if (!end_pairs(eb, ea.at(ea.first), mf, tolerance) || !end_pairs(eb, ea.at(ea.last), ml, tolerance) ||
      !end_pairs(ea, mf, ea.at(ea.first), tolerance) || !end_pairs(ea, ml, ea.at(ea.last), tolerance))
    throw JoinEdgesRefusal{kJoinEdgesPartial};
  report.separation = edge_separation(ea, eb);
  try {
    join_check_feature_budget(ea.face, report.separation);
    join_check_feature_budget(eb.face, report.separation);
  } catch (const JoinRefusal&) {
    throw JoinEdgesRefusal{kJoinEdgesTooFar};
  }

  // The two faces must use the shared edge in opposite directions. Another object is turned
  // over as a whole; one object cannot be.
  const bool reversed_a = ea.edge.Orientation() == TopAbs_REVERSED;
  const bool reversed_b = (eb.edge.Orientation() == TopAbs_REVERSED) != opposite;
  const bool turn = reversed_a == reversed_b;
  if (turn && one) throw JoinEdgesRefusal{kJoinEdgesDirection};

  const bool same_face = ea.face.IsSame(eb.face);
  if (!same_face) {
    TopLoc_Location la, lb;
    if (BRep_Tool::Surface(ea.face, la) == BRep_Tool::Surface(eb.face, lb) && la == lb)
      own_surface(eb.face);
  }
  std::vector<TopoDS_Face> source;
  for (const auto& part : parts)
    for (TopExp_Explorer f(part, TopAbs_FACE); f.More(); f.Next())
      source.push_back(TopoDS::Face(BRepBuilderAPI_Copy(f.Current(), false, false).Shape()));

  double fa, la;
  const Handle(Geom2d_Curve) trim_a = BRep_Tool::CurveOnSurface(ea.edge, ea.face, fa, la);
  double deviation = 0.0;
  const Handle(Geom2d_Curve) trim_b =
      matched_trim(ea, eb, opposite, std::max(report.separation * (1.0 + 1e-6), 1e-7), deviation);
  if (trim_a.IsNull() || trim_b.IsNull()) throw JoinEdgesRefusal{kJoinEdgesUnsupported};
  report.tolerance = std::max({report.separation, deviation, BRep_Tool::Tolerance(ea.edge),
                               BRep_Tool::Tolerance(eb.edge)}) * (1.0 + 1e-6);

  BRep_Builder builder;
  Handle(BRepTools_ReShape) reshape = new BRepTools_ReShape();
  TopoDS_Vertex af, al, bfv, blv;
  TopExp::Vertices(TopoDS::Edge(ea.edge.Oriented(TopAbs_FORWARD)), af, al);
  TopExp::Vertices(TopoDS::Edge(eb.edge.Oriented(TopAbs_FORWARD)), bfv, blv);
  if (af.IsNull() || al.IsNull() || bfv.IsNull() || blv.IsNull())
    throw JoinEdgesRefusal{kJoinEdgesUnsupported};
  // Vertices first: the shared edge ends on the first edge's own vertices.
  share_vertex(*reshape, af, opposite ? blv : bfv);
  if (!loop_a) share_vertex(*reshape, al, opposite ? bfv : blv);
  for (const auto& v : {af, al}) builder.UpdateVertex(v, report.tolerance);

  TopLoc_Location at_a, at_b;
  const Handle(Geom_Surface) surface_a = BRep_Tool::Surface(ea.face, at_a);
  const Handle(Geom_Surface) surface_b = BRep_Tool::Surface(eb.face, at_b);
  TopoDS_Edge shared;
  builder.MakeEdge(shared, ea.curve, report.tolerance);
  builder.Range(shared, ea.first, ea.last);
  if (same_face) {
    // A seam: the first trim belongs to the forward use.
    if (reversed_a) builder.UpdateEdge(shared, trim_b, trim_a, surface_a, at_a, report.tolerance);
    else builder.UpdateEdge(shared, trim_a, trim_b, surface_a, at_a, report.tolerance);
  } else {
    builder.UpdateEdge(shared, trim_a, surface_a, at_a, report.tolerance);
    builder.UpdateEdge(shared, trim_b, surface_b, at_b, report.tolerance);
  }
  builder.Range(shared, ea.first, ea.last);
  builder.Add(shared, af.Oriented(TopAbs_FORWARD));
  builder.Add(shared, al.Oriented(TopAbs_REVERSED));
  builder.SameParameter(shared, true);
  builder.SameRange(shared, true);
  reshape->Replace(ea.edge.Oriented(TopAbs_FORWARD), shared);
  reshape->Replace(eb.edge.Oriented(TopAbs_FORWARD),
                   shared.Oriented(opposite ? TopAbs_REVERSED : TopAbs_FORWARD));

  TopoDS_Shell shell;
  builder.MakeShell(shell);
  std::vector<TopoDS_Face> faces;
  for (std::size_t p = 0; p < parts.size(); ++p)
    for (TopExp_Explorer f(parts[p], TopAbs_FACE); f.More(); f.Next()) {
      const TopoDS_Shape made = reshape->Apply(f.Current());
      if (made.IsNull() || made.ShapeType() != TopAbs_FACE) throw JoinEdgesRefusal{kJoinEdgesInvalid};
      faces.push_back(TopoDS::Face(made));
      builder.Add(shell, turn && p == 1 ? made.Reversed() : made);
    }
  // Nothing but the shared boundary may differ: every face keeps its surface and trim image.
  if (faces.size() != source.size()) throw JoinEdgesRefusal{kJoinEdgesInvalid};
  for (std::size_t i = 0; i < faces.size(); ++i) {
    TopLoc_Location x, y;
    if (BRep_Tool::Surface(faces[i], x) != BRep_Tool::Surface(source[i], y) || x != y ||
        !join_same_trims(source[i], faces[i]))
      throw JoinEdgesRefusal{kJoinEdgesInvalid};
  }
  // The two faces beside the shared edge run along it in opposite directions, so that their
  // normals agree (the shape check alone does not look at this in an open shell).
  int along = 0, against = 0;
  for (TopExp_Explorer f(shell, TopAbs_FACE); f.More(); f.Next())
    for (TopExp_Explorer e(f.Current(), TopAbs_EDGE); e.More(); e.Next())
      if (e.Current().IsSame(shared)) ++(e.Current().Orientation() == TopAbs_REVERSED ? against : along);
  if (along != 1 || against != 1) throw JoinEdgesRefusal{kJoinEdgesInvalid};
  const int naked = naked_count(shell);
  report.naked = naked;
  TopoDS_Shape result = shell;
  if (naked == 0) {
    shell.Closed(true);
    result = BRepBuilderAPI_MakeSolid(shell).Solid();
    if (shape_volume(result) < 0.0) result.Reverse();
    if (!is_airtight(result) || !BRepAlgoAPI_Check(result).IsValid())
      throw JoinEdgesRefusal{kJoinEdgesInvalid};
    report.closed = 1.0;
  }
  // An open result may have more pairs of edges that lie on each other and are not joined yet
  // (the other sides of a lid): that is no fault of its own.
  if (!BRepCheck_Analyzer(result, true).IsValid()) throw JoinEdgesRefusal{kJoinEdgesInvalid};
  return result;
}
}  // namespace

extern "C" std::int32_t narwhal_occt_adapter_join_edges(
    const std::uint8_t* input, std::size_t length, std::uint32_t a, std::uint32_t b,
    double tolerance, std::uint32_t format, double* report, std::uint8_t* output,
    std::size_t capacity, std::size_t* required) noexcept {
  if (input == nullptr || length == 0 || report == nullptr || required == nullptr ||
      (capacity != 0 && output == nullptr) || !(tolerance > 0.0) || !std::isfinite(tolerance))
    return kInvalidArgument;
  *required = 0;
  JoinEdgesReport info;
  const auto tell = [&] {
    report[0] = info.separation;
    report[1] = info.tolerance;
    report[2] = info.naked;
    report[3] = info.closed;
    report[4] = info.reason;
  };
  tell();
  try {
    const TopoDS_Shape joined =
        join_edges_candidate(deserialize_shape(input, length), a, b, tolerance, info);
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(joined, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    tell();
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const JoinEdgesRefusal& refusal) {
    info.reason = refusal.reason;
    tell();
    return kPolicyRefused;
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support: pairs to join, as a compound written as BinTools v3.
// kind 0: planar 1x1 squares z=0 with their long sides `gap` apart (x 0..1 and 1+gap..2+gap).
// kind 1: as 0, the second square turned over (its normal down).
// kind 2: as 0, the second square moved half way along the side (a partial overlap).
// kind 3: as 0, the second square's side twice as long.
// kind 4: a box 2x3x4 with its top face missing, and that top face `gap` above it.
// kind 5: a half cylinder wall r=2 h=3 and, `gap` below it, another as a B-spline surface.
// kind 6: one cylinder wall r=2 h=3 slit open by `gap` (one face, two naked straight edges).
// kind 7: ONE planar shell of three faces on one surface object, two of them with a slit
//         between them that opens from 0 to `gap`.
// kind 8: the half cylinder wall of kind 5 whose surface is a cut-out of the whole cylinder.
extern "C" std::int32_t narwhal_occt_adapter_join_edges_fixture(
    std::uint32_t kind, double gap, std::uint8_t* output, std::size_t capacity,
    std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr) || !std::isfinite(gap))
    return kInvalidArgument;
  *required = 0;
  try {
    BRep_Builder b;
    TopoDS_Compound root;
    b.MakeCompound(root);
    const gp_Pln floor(gp::XOY());
    const auto square = [&](double x0, double x1, double y0, double y1) {
      return BRepBuilderAPI_MakeFace(floor, x0, x1, y0, y1).Face();
    };
    const auto moved = [](const TopoDS_Shape& s, double x, double y, double z) {
      gp_Trsf t;
      t.SetTranslation(gp_Vec(x, y, z));
      return BRepBuilderAPI_Transform(s, t, true).Shape();
    };
    if (kind <= 3) {
      b.Add(root, square(0.0, 1.0, 0.0, 1.0));
      const double shift = kind == 2 ? 0.5 : 0.0, tall = kind == 3 ? 2.0 : 1.0;
      TopoDS_Shape second = square(1.0 + gap, 2.0 + gap, shift, shift + tall);
      if (kind == 1) second.Reverse();
      b.Add(root, second);
    } else if (kind == 4) {
      TopoDS_Shell open;
      b.MakeShell(open);
      TopoDS_Shape lid;
      for (TopExp_Explorer f(BRepPrimAPI_MakeBox(2.0, 3.0, 4.0).Shape(), TopAbs_FACE); f.More(); f.Next()) {
        double z0, z1, unused;
        Bnd_Box box;
        BRepBndLib::AddOptimal(f.Current(), box, false, false);
        box.Get(unused, unused, z0, unused, unused, z1);
        if (z0 > 3.9) lid = f.Current();
        else b.Add(open, f.Current());
      }
      b.Add(root, open);
      b.Add(root, moved(lid, 0.0, 0.0, gap));
    } else if (kind == 5 || kind == 6) {
      const double pi = std::acos(-1.0);
      Handle(Geom_Surface) wall = new Geom_CylindricalSurface(gp_Ax3(gp::XOY()), 2.0);
      if (kind == 6) {
        b.Add(root, BRepBuilderAPI_MakeFace(wall, gap / 4.0, 2.0 * pi - gap / 4.0, 0.0, 3.0, 1e-7).Face());
      } else {
        b.Add(root, BRepBuilderAPI_MakeFace(wall, 0.0, pi, 0.0, 3.0, 1e-7).Face());
        const Handle(Geom_Surface) spline = GeomConvert::SurfaceToBSplineSurface(
            new Geom_RectangularTrimmedSurface(wall, 0.0, pi, -3.0 - gap, -gap));
        b.Add(root, BRepBuilderAPI_MakeFace(spline, 1e-7).Face());
      }
    } else if (kind == 8) {
      // A file may keep a face's surface as a cut-out of the whole one.
      const double pi = std::acos(-1.0);
      const Handle(Geom_Surface) wall = new Geom_CylindricalSurface(gp_Ax3(gp::XOY()), 2.0);
      const TopoDS_Face face = BRepBuilderAPI_MakeFace(wall, 0.0, pi, 0.0, 3.0, 1e-7).Face();
      b.UpdateFace(face, new Geom_RectangularTrimmedSurface(wall, 0.0, pi, 0.0, 3.0),
                   TopLoc_Location(), 1e-7);
      b.Add(root, face);
    } else if (kind == 7) {
      const Handle(Geom_Surface) plane = new Geom_Plane(floor);
      const auto outline = [&](std::initializer_list<gp_Pnt> points) {
        BRepBuilderAPI_MakePolygon p;
        for (const auto& q : points) p.Add(q);
        p.Close();
        return BRepBuilderAPI_MakeFace(plane, p.Wire()).Face();
      };
      BRepBuilderAPI_Sewing sewing(1e-7);
      sewing.Add(outline({{0, 0, 0}, {1, 0, 0}, {1, 1, 0}, {0, 1, 0}}));
      sewing.Add(outline({{1, 0, 0}, {2, 0, 0}, {2, 1, 0}, {1.0 + gap, 1, 0}}));
      sewing.Add(outline({{0, -1, 0}, {2, -1, 0}, {2, 0, 0}, {1, 0, 0}, {0, 0, 0}}));
      sewing.Perform();
      b.Add(root, sewing.SewedShape());
    } else {
      return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(root, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) { return kKernelFailure; }
}
