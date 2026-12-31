// SPDX-License-Identifier: GPL-3.0-or-later
//
// OURS: exact edits of polysurfaces with planar faces and straight edges (FoldFace,
// SolidPtOn) and RefitTrim's exact new trims. Everything is rebuilt by OCCT from exact
// points and planes; curved faces and edges are refused by reason, never approximated:
//   1 a curved face, 2 a curved edge, 3 a face that would not stay planar (and is not a
//   four-sided face), 4 the result is not a valid shape, 5 not one closed solid,
//   6 no such face, 7 the face is not trimmed (nothing to refit), 8 a trim cannot be
//   refit within the tolerance (report[1] the distance), 9 the wrong number of points.
#include <BRepBuilderAPI_MakePolygon.hxx>
#include <BRepTools_WireExplorer.hxx>
#include <ShapeBuild_Edge.hxx>
#include <ShapeFix_Edge.hxx>
#include <ShapeFix_Face.hxx>
#include <ShapeFix_Shell.hxx>
#include <Geom2d_Line.hxx>
#include <Geom2d_TrimmedCurve.hxx>
#include <GC_MakeCircle.hxx>

namespace {

struct PolyRefusal {
  std::int32_t reason;
};

struct PolyMaps {
  TopTools_IndexedMapOfShape vertices, edges, faces;
  explicit PolyMaps(const TopoDS_Shape& s) {
    TopExp::MapShapes(s, TopAbs_VERTEX, vertices);
    TopExp::MapShapes(s, TopAbs_EDGE, edges);
    TopExp::MapShapes(s, TopAbs_FACE, faces);
  }
};

void put_u32(std::string& o, std::uint32_t v) { o.append(reinterpret_cast<const char*>(&v), 4); }
void put_f64(std::string& o, double v) { o.append(reinterpret_cast<const char*>(&v), 8); }

// The loops of a face (outer first) as 0-based vertex indices in the face's own order.
std::vector<std::vector<int>> poly_loops(const TopoDS_Face& face, const PolyMaps& m) {
  std::vector<std::vector<int>> out;
  const TopoDS_Wire outer = BRepTools::OuterWire(face);
  std::vector<TopoDS_Wire> wires;
  if (!outer.IsNull()) wires.push_back(outer);
  for (TopExp_Explorer w(face, TopAbs_WIRE); w.More(); w.Next())
    if (!w.Current().IsSame(outer)) wires.push_back(TopoDS::Wire(w.Current()));
  for (const TopoDS_Wire& wire : wires) {
    std::vector<int> loop;
    for (BRepTools_WireExplorer e(wire, face); e.More(); e.Next())
      loop.push_back(m.vertices.FindIndex(e.CurrentVertex()) - 1);
    out.push_back(loop);
  }
  return out;
}

bool face_is_plane(const TopoDS_Face& f) {
  return BRepAdaptor_Surface(f, true).GetType() == GeomAbs_Plane;
}

bool edge_is_line(const TopoDS_Edge& e) {
  return BRep_Tool::Degenerated(e) || BRepAdaptor_Curve(e).GetType() == GeomAbs_Line;
}

// The polyhedron description: u32 nv, nv x (x, y, z); u32 ne, ne x (u32 a, u32 b, u32 straight);
// u32 nf, nf x (u32 planar, plane point, outward unit normal (6 f64), u32 loops,
// loops x (u32 n, n x u32 vertex)).
std::string poly_describe(const TopoDS_Shape& shape) {
  const PolyMaps m(shape);
  std::string o;
  put_u32(o, static_cast<std::uint32_t>(m.vertices.Extent()));
  for (int i = 1; i <= m.vertices.Extent(); ++i) {
    const gp_Pnt p = BRep_Tool::Pnt(TopoDS::Vertex(m.vertices(i)));
    put_f64(o, p.X()); put_f64(o, p.Y()); put_f64(o, p.Z());
  }
  put_u32(o, static_cast<std::uint32_t>(m.edges.Extent()));
  for (int i = 1; i <= m.edges.Extent(); ++i) {
    const TopoDS_Edge e = TopoDS::Edge(m.edges(i));
    TopoDS_Vertex a, b;
    TopExp::Vertices(e, a, b);
    put_u32(o, static_cast<std::uint32_t>(m.vertices.FindIndex(a) - 1));
    put_u32(o, static_cast<std::uint32_t>(m.vertices.FindIndex(b) - 1));
    put_u32(o, edge_is_line(e) ? 1u : 0u);
  }
  put_u32(o, static_cast<std::uint32_t>(m.faces.Extent()));
  for (int i = 1; i <= m.faces.Extent(); ++i) {
    const TopoDS_Face f = TopoDS::Face(m.faces(i));
    const bool planar = face_is_plane(f);
    put_u32(o, planar ? 1u : 0u);
    gp_Pnt p(0, 0, 0);
    gp_Dir n(0, 0, 1);
    if (planar) {
      const gp_Pln pl = BRepAdaptor_Surface(f, true).Plane();
      p = pl.Location();
      n = pl.Axis().Direction();
      if (f.Orientation() == TopAbs_REVERSED) n.Reverse();
    }
    for (double v : {p.X(), p.Y(), p.Z(), n.X(), n.Y(), n.Z()}) put_f64(o, v);
    const auto loops = poly_loops(f, m);
    put_u32(o, static_cast<std::uint32_t>(loops.size()));
    for (const auto& l : loops) {
      put_u32(o, static_cast<std::uint32_t>(l.size()));
      for (int v : l) put_u32(o, static_cast<std::uint32_t>(v));
    }
  }
  return o;
}

double poly_scale(const TopoDS_Shape& shape) {
  Bnd_Box box;
  BRepBndLib::Add(shape, box);
  if (box.IsVoid()) return 1.0;
  return std::max(1.0, std::sqrt(box.SquareExtent()));
}

TopoDS_Wire poly_wire(const std::vector<gp_Pnt>& pts) {
  BRepBuilderAPI_MakePolygon poly;
  for (const gp_Pnt& p : pts) poly.Add(p);
  poly.Close();
  if (!poly.IsDone()) throw PolyRefusal{4};
  return poly.Wire();
}

// The solid of `shape` with its vertices at `points` (3 per vertex, MapShapes order): every
// face rebuilt exactly from its corners -- a plane where they stay coplanar, else (four
// corners, `bilinear`) the exact bilinear surface through them. report: [faces changed,
// bilinear faces, volume].
TopoDS_Shape poly_rebuild(const TopoDS_Shape& shape, const double* points, std::size_t count,
                          bool bilinear, double* report) {
  const PolyMaps m(shape);
  if (count != static_cast<std::size_t>(3 * m.vertices.Extent())) throw PolyRefusal{9};
  int solids = 0;
  for (TopExp_Explorer s(shape, TopAbs_SOLID); s.More(); s.Next()) ++solids;
  if (solids != 1 || !inspect_shape(shape).airtight) throw PolyRefusal{5};
  const double scale = poly_scale(shape);
  const double flat = 1e-9 * scale;
  std::vector<gp_Pnt> at(m.vertices.Extent());
  std::vector<bool> moved(m.vertices.Extent());
  for (int i = 0; i < m.vertices.Extent(); ++i) {
    at[i] = gp_Pnt(points[3 * i], points[3 * i + 1], points[3 * i + 2]);
    if (!std::isfinite(points[3 * i]) || !std::isfinite(points[3 * i + 1]) || !std::isfinite(points[3 * i + 2]))
      throw PolyRefusal{4};
    moved[i] = at[i].Distance(BRep_Tool::Pnt(TopoDS::Vertex(m.vertices(i + 1)))) > 0.0;
  }
  for (int i = 1; i <= m.edges.Extent(); ++i)
    if (!edge_is_line(TopoDS::Edge(m.edges(i)))) throw PolyRefusal{2};
  BRepBuilderAPI_Sewing sew(1e-7 * scale);
  int changed = 0, ruled = 0;
  for (int i = 1; i <= m.faces.Extent(); ++i) {
    const TopoDS_Face f = TopoDS::Face(m.faces(i));
    if (!face_is_plane(f)) throw PolyRefusal{1};
    const auto loops = poly_loops(f, m);
    bool any = false;
    for (const auto& l : loops) for (int v : l) any = any || moved[v];
    if (!any) {
      sew.Add(f);
      continue;
    }
    ++changed;
    std::vector<std::vector<gp_Pnt>> pts;
    for (const auto& l : loops) {
      std::vector<gp_Pnt> q;
      for (int v : l) q.push_back(at[v]);
      pts.push_back(q);
    }
    // Newell's normal of the outer loop and the largest distance of any corner from its plane.
    gp_XYZ n(0, 0, 0), c(0, 0, 0);
    const auto& outer = pts.front();
    for (std::size_t k = 0; k < outer.size(); ++k) {
      const gp_XYZ a = outer[k].XYZ(), b = outer[(k + 1) % outer.size()].XYZ();
      n += gp_XYZ((a.Y() - b.Y()) * (a.Z() + b.Z()), (a.Z() - b.Z()) * (a.X() + b.X()),
                  (a.X() - b.X()) * (a.Y() + b.Y()));
      c += a;
    }
    if (n.Modulus() <= flat * flat || outer.size() < 3) throw PolyRefusal{4};
    c /= static_cast<double>(outer.size());
    const gp_Dir dir(n);
    double off = 0.0;
    for (const auto& l : pts) for (const gp_Pnt& p : l) off = std::max(off, std::abs((p.XYZ() - c).Dot(dir.XYZ())));
    TopoDS_Face made;
    if (off <= flat) {
      BRepBuilderAPI_MakeFace mf(gp_Pln(gp_Pnt(c), dir), poly_wire(outer), true);
      for (std::size_t k = 1; k < pts.size(); ++k) mf.Add(TopoDS::Wire(poly_wire(pts[k]).Reversed()));
      if (!mf.IsDone()) throw PolyRefusal{4};
      ShapeFix_Face fix(mf.Face());
      fix.Perform();
      made = fix.Face();
    } else if (bilinear && pts.size() == 1 && outer.size() == 4) {
      TColgp_Array2OfPnt poles(1, 2, 1, 2);
      poles(1, 1) = outer[0]; poles(2, 1) = outer[1]; poles(2, 2) = outer[2]; poles(1, 2) = outer[3];
      TColStd_Array1OfReal knots(1, 2);
      knots(1) = 0.0; knots(2) = 1.0;
      TColStd_Array1OfInteger mults(1, 2);
      mults(1) = 2; mults(2) = 2;
      Handle(Geom_BSplineSurface) s = new Geom_BSplineSurface(poles, knots, knots, mults, mults, 1, 1);
      BRepBuilderAPI_MakeFace mf(s, 0.0, 1.0, 0.0, 1.0, Precision::Confusion());
      if (!mf.IsDone()) throw PolyRefusal{4};
      made = mf.Face();
      ++ruled;
    } else {
      throw PolyRefusal{3};
    }
    sew.Add(made);
  }
  sew.Perform();
  if (sew.NbFreeEdges() != 0 || sew.NbMultipleEdges() != 0) throw PolyRefusal{5};
  TopoDS_Shell shell;
  int shells = 0;
  for (TopExp_Explorer s(sew.SewedShape(), TopAbs_SHELL); s.More(); s.Next()) {
    shell = TopoDS::Shell(s.Current());
    ++shells;
  }
  if (shells != 1) throw PolyRefusal{5};
  ShapeFix_Shell fixshell(shell);
  fixshell.Perform();
  shell = fixshell.Shell();
  BRepBuilderAPI_MakeSolid ms(shell);
  if (!ms.IsDone()) throw PolyRefusal{4};
  TopoDS_Solid solid = ms.Solid();
  BRepLib::OrientClosedSolid(solid);
  if (!BRepCheck_Analyzer(solid).IsValid()) throw PolyRefusal{4};
  const AdapterInspection got = inspect_shape(solid);
  if (!got.airtight) throw PolyRefusal{5};
  if (!(got.volume > 0.0)) throw PolyRefusal{4};
  report[0] = changed;
  report[1] = ruled;
  report[2] = got.volume;
  return solid;
}

// A closed solid built from planar polygon faces (FoldFace about an axis: the Rust side
// splits and folds the face, the topology changes). `params`: nv, nv x (x, y, z), nf, nf x
// (loops, loops x (n, n x vertex)), all as doubles; the outer loop first. Every face is the
// plane through its corners (refused when they are not coplanar). report: [faces, 0, volume].
TopoDS_Shape poly_build(const double* params, std::size_t count, double scale_hint, double* report) {
  std::size_t at = 0;
  const auto next = [&]() -> double {
    if (at >= count) throw PolyRefusal{4};
    return params[at++];
  };
  const auto index = [&](std::size_t limit) -> std::size_t {
    const double v = next();
    if (!(v >= 0.0) || v != std::floor(v) || v >= static_cast<double>(limit)) throw PolyRefusal{4};
    return static_cast<std::size_t>(v);
  };
  const std::size_t nv = index(1u << 24);
  std::vector<gp_Pnt> pts;
  for (std::size_t i = 0; i < nv; ++i) {
    const double x = next(), y = next(), z = next();
    if (!std::isfinite(x) || !std::isfinite(y) || !std::isfinite(z)) throw PolyRefusal{4};
    pts.emplace_back(x, y, z);
  }
  const std::size_t nf = index(1u << 20);
  const double flat = 1e-9 * std::max(1.0, scale_hint);
  BRepBuilderAPI_Sewing sew(1e-7 * std::max(1.0, scale_hint));
  for (std::size_t f = 0; f < nf; ++f) {
    const std::size_t nl = index(1u << 16);
    if (nl == 0) throw PolyRefusal{4};
    std::vector<std::vector<gp_Pnt>> loops;
    for (std::size_t l = 0; l < nl; ++l) {
      const std::size_t n = index(1u << 20);
      std::vector<gp_Pnt> q;
      for (std::size_t k = 0; k < n; ++k) q.push_back(pts[index(nv)]);
      if (q.size() < 3) throw PolyRefusal{4};
      loops.push_back(q);
    }
    gp_XYZ nrm(0, 0, 0), c(0, 0, 0);
    const auto& outer = loops.front();
    for (std::size_t k = 0; k < outer.size(); ++k) {
      const gp_XYZ a = outer[k].XYZ(), b = outer[(k + 1) % outer.size()].XYZ();
      nrm += gp_XYZ((a.Y() - b.Y()) * (a.Z() + b.Z()), (a.Z() - b.Z()) * (a.X() + b.X()),
                    (a.X() - b.X()) * (a.Y() + b.Y()));
      c += a;
    }
    if (nrm.Modulus() <= flat * flat) throw PolyRefusal{4};
    c /= static_cast<double>(outer.size());
    const gp_Dir dir(nrm);
    for (const auto& l : loops)
      for (const gp_Pnt& p : l)
        if (std::abs((p.XYZ() - c).Dot(dir.XYZ())) > flat) throw PolyRefusal{3};
    BRepBuilderAPI_MakeFace mf(gp_Pln(gp_Pnt(c), dir), poly_wire(outer), true);
    for (std::size_t k = 1; k < loops.size(); ++k) mf.Add(TopoDS::Wire(poly_wire(loops[k]).Reversed()));
    if (!mf.IsDone()) throw PolyRefusal{4};
    ShapeFix_Face fix(mf.Face());
    fix.Perform();
    sew.Add(fix.Face());
  }
  sew.Perform();
  if (sew.NbFreeEdges() != 0 || sew.NbMultipleEdges() != 0) throw PolyRefusal{5};
  TopoDS_Shell shell;
  int shells = 0;
  for (TopExp_Explorer s(sew.SewedShape(), TopAbs_SHELL); s.More(); s.Next()) {
    shell = TopoDS::Shell(s.Current());
    ++shells;
  }
  if (shells != 1) throw PolyRefusal{5};
  ShapeFix_Shell fixshell(shell);
  fixshell.Perform();
  shell = fixshell.Shell();
  BRepBuilderAPI_MakeSolid ms(shell);
  if (!ms.IsDone()) throw PolyRefusal{4};
  TopoDS_Solid solid = ms.Solid();
  BRepLib::OrientClosedSolid(solid);
  if (!BRepCheck_Analyzer(solid).IsValid()) throw PolyRefusal{4};
  const AdapterInspection got = inspect_shape(solid);
  if (!got.airtight) throw PolyRefusal{5};
  if (!(got.volume > 0.0)) throw PolyRefusal{4};
  report[0] = static_cast<double>(nf);
  report[1] = 0.0;
  report[2] = got.volume;
  return solid;
}

Handle(Geom2d_Curve) basis2d(Handle(Geom2d_Curve) c) {
  while (!c.IsNull() && c->IsKind(STANDARD_TYPE(Geom2d_TrimmedCurve)))
    c = Handle(Geom2d_TrimmedCurve)::DownCast(c)->BasisCurve();
  return c;
}

// True when the face is bounded only by its surface's own iso lines (nothing to refit).
bool face_untrimmed(const TopoDS_Face& f) {
  int wires = 0;
  for (TopExp_Explorer w(f, TopAbs_WIRE); w.More(); w.Next()) ++wires;
  if (wires != 1) return false;
  double u0, u1, v0, v1;
  BRepTools::UVBounds(f, u0, u1, v0, v1);
  const double eps = 1e-9 * std::max({1.0, u1 - u0, v1 - v0});
  for (TopExp_Explorer e(f, TopAbs_EDGE); e.More(); e.Next()) {
    const TopoDS_Edge edge = TopoDS::Edge(e.Current());
    if (BRep_Tool::Degenerated(edge)) continue;
    double a, b;
    const Handle(Geom2d_Line) l = Handle(Geom2d_Line)::DownCast(basis2d(BRep_Tool::CurveOnSurface(edge, f, a, b)));
    if (l.IsNull()) return false;
    const gp_Pnt2d p = l->Location();
    const gp_Dir2d d = l->Direction();
    if (std::abs(d.Y()) <= 1e-12) {
      if (std::abs(p.Y() - v0) > eps && std::abs(p.Y() - v1) > eps) return false;
    } else if (std::abs(d.X()) <= 1e-12) {
      if (std::abs(p.X() - u0) > eps && std::abs(p.X() - u1) > eps) return false;
    } else {
      return false;
    }
  }
  const Handle(Geom_Surface) s = BRep_Tool::Surface(f);
  double s0, s1, t0, t1;
  s->Bounds(s0, s1, t0, t1);
  const auto same = [&](double x, double y) { return Precision::IsInfinite(y) || std::abs(x - y) <= eps; };
  // An unbounded plane's face bounded by iso lines is its natural rectangle.
  return (Precision::IsInfinite(s0) && Precision::IsInfinite(s1)) ||
         (same(u0, s0) && same(u1, s1) && same(v0, t0) && same(v1, t1));
}

// The largest distance between an edge's 3-D curve and its trim on `f`, sampled.
double trim_deviation(const TopoDS_Edge& e, const TopoDS_Face& f) {
  BRepAdaptor_Curve c3(e);
  BRepAdaptor_Curve c2(e, f);
  double worst = 0.0;
  const int n = 64;
  for (int k = 0; k <= n; ++k) {
    const double t = c3.FirstParameter() + (c3.LastParameter() - c3.FirstParameter()) * k / n;
    worst = std::max(worst, c3.Value(t).Distance(c2.Value(t)));
  }
  return worst;
}

// RefitTrim: face `index` (0-based) of `shape` with every trim (not seams or degenerate
// edges) replaced by the projection of its exact 3-D edge onto the face's surface within
// `tolerance`. The surface is not touched. report: [trims refit, largest distance, area].
TopoDS_Shape poly_refit_trims(const TopoDS_Shape& source, std::uint32_t index, double tolerance,
                              double* report) {
  BRepBuilderAPI_Copy copy(source);
  const TopoDS_Shape shape = copy.Shape();
  TopTools_IndexedMapOfShape faces;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  if (index >= static_cast<std::uint32_t>(faces.Extent())) throw PolyRefusal{6};
  const TopoDS_Face f = TopoDS::Face(faces(static_cast<int>(index) + 1));
  if (face_untrimmed(f)) throw PolyRefusal{7};
  const bool closed = inspect_shape(shape).airtight;
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(f, TopAbs_EDGE, edges);
  int refit = 0;
  double worst = 0.0;
  for (int i = 1; i <= edges.Extent(); ++i) {
    const TopoDS_Edge e = TopoDS::Edge(edges(i));
    if (BRep_Tool::Degenerated(e) || BRep_Tool::IsClosed(e, f)) continue;
    ShapeBuild_Edge().RemovePCurve(e, f);
    ShapeFix_Edge fix;
    fix.FixAddPCurve(e, f, false, tolerance);
    double a = 0.0, b = 0.0;
    if (BRep_Tool::CurveOnSurface(e, f, a, b).IsNull()) throw PolyRefusal{8};
    fix.FixSameParameter(e, tolerance);
    const double d = trim_deviation(e, f);
    worst = std::max(worst, d);
    if (!(d <= tolerance)) {
      report[1] = d;
      throw PolyRefusal{8};
    }
    ++refit;
  }
  if (refit == 0) throw PolyRefusal{7};
  if (!BRepCheck_Analyzer(shape).IsValid()) throw PolyRefusal{4};
  if (closed && !inspect_shape(shape).airtight) throw PolyRefusal{4};
  GProp_GProps g;
  BRepGProp::SurfaceProperties(f, g);
  report[0] = refit;
  report[1] = worst;
  report[2] = g.Mass();
  return shape;
}

}  // namespace

// op 0 describe (`params` unused; output is the description, not a shape); op 1 rebuild with
// planes only, op 2 rebuild allowing bilinear four-sided faces (`params`: 3 per vertex);
// op 3 RefitTrim of face `index` within params[0]; op 5 a solid from planar polygons
// (`poly_build`; `input` gives the scale). report[4].
extern "C" std::int32_t narwhal_occt_adapter_polyhedron_edit(
    const std::uint8_t* input, std::size_t length, std::uint32_t op, std::uint32_t index,
    const double* params, std::size_t param_count, std::uint32_t format, std::uint8_t* output,
    std::size_t capacity, std::size_t* required, double* report, std::int32_t* reason) noexcept {
  if (input == nullptr || length == 0 || required == nullptr || report == nullptr || reason == nullptr ||
      op > 5 || op == 4 || (param_count != 0 && params == nullptr) || (capacity != 0 && output == nullptr))
    return kInvalidArgument;
  *required = 0;
  *reason = 0;
  for (int k = 0; k < 4; ++k) report[k] = 0.0;
  try {
    const TopoDS_Shape shape = deserialize_shape(input, length);
    if (op == 0) return copy_serialized(poly_describe(shape), output, capacity, required);
    TopoDS_Shape out;
    if (op == 3) {
      if (param_count < 1 || !(params[0] > 0.0)) return kInvalidArgument;
      out = poly_refit_trims(shape, index, params[0], report);
    } else if (op == 5) {
      out = poly_build(params, param_count, poly_scale(shape), report);
    } else {
      out = poly_rebuild(shape, params, param_count, op == 2, report);
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(out, stream, false, false, static_cast<BinTools_FormatVersion>(format));
    if (!stream.good()) return kKernelFailure;
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (const ExactBudgetExceeded&) { return kLimitExceeded;
  } catch (const PolyRefusal& r) { *reason = r.reason; return kPolicyRefused;
  } catch (const std::invalid_argument&) { return kMalformedBrep;
  } catch (const Standard_Failure&) { return kKernelFailure;
  } catch (...) { return kUnexpectedFailure; }
}

// Test support (BinTools v3): kind 0 the box 0..10; 1 a cylinder r 2, h 4; 2 the disc r 2 on
// z = 0 (a plane trimmed by a circle); 3 the untrimmed square z = 0, x and y 0..2; 4 the
// square pyramid base 0..2, apex (1, 1, 2).
extern "C" std::int32_t narwhal_occt_adapter_polyhedron_fixture(std::uint32_t kind, std::uint8_t* output,
                                                               std::size_t capacity,
                                                               std::size_t* required) noexcept {
  if (required == nullptr || (capacity != 0 && output == nullptr)) return kInvalidArgument;
  *required = 0;
  try {
    TopoDS_Shape shape;
    switch (kind) {
      case 0: shape = BRepPrimAPI_MakeBox(10.0, 10.0, 10.0).Shape(); break;
      case 1: shape = BRepPrimAPI_MakeCylinder(2.0, 4.0).Shape(); break;
      case 2: {
        const gp_Circ circle(gp::XOY(), 2.0);
        const TopoDS_Wire w = BRepBuilderAPI_MakeWire(BRepBuilderAPI_MakeEdge(circle).Edge()).Wire();
        shape = BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), w, true).Face();
        break;
      }
      case 3: shape = BRepBuilderAPI_MakeFace(gp_Pln(gp::XOY()), 0.0, 2.0, 0.0, 2.0).Face(); break;
      case 4: {
        const gp_Pnt b[4] = {gp_Pnt(0, 0, 0), gp_Pnt(2, 0, 0), gp_Pnt(2, 2, 0), gp_Pnt(0, 2, 0)};
        const gp_Pnt apex(1, 1, 2);
        BRepBuilderAPI_Sewing sew(1e-7);
        sew.Add(BRepBuilderAPI_MakeFace(poly_wire({b[0], b[3], b[2], b[1]}), true).Face());
        for (int k = 0; k < 4; ++k)
          sew.Add(BRepBuilderAPI_MakeFace(poly_wire({b[k], b[(k + 1) % 4], apex}), true).Face());
        sew.Perform();
        TopExp_Explorer s(sew.SewedShape(), TopAbs_SHELL);
        if (!s.More()) return kKernelFailure;
        TopoDS_Solid solid = BRepBuilderAPI_MakeSolid(TopoDS::Shell(s.Current())).Solid();
        BRepLib::OrientClosedSolid(solid);
        shape = solid;
        break;
      }
      default: return kInvalidArgument;
    }
    std::ostringstream stream(std::ios::out | std::ios::binary);
    BinTools::Write(shape, stream, false, false, BinTools_FormatVersion_VERSION_3);
    return copy_serialized(stream.str(), output, capacity, required);
  } catch (...) {
    return kKernelFailure;
  }
}
